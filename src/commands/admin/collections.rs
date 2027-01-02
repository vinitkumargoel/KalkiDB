//! Collections as a whole: create, drop, dropDatabase and renameCollection.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::engine::exec::find_any;
use super::listing::colls;
use crate::types::show::json;
use crate::storage::index::Def;
use crate::storage::options::{self, Options, invalid};
use crate::commands::rights::On;
use crate::storage::search_defs;
use crate::storage::store::{Coll, Data};
use crate::commands::users;
use std::sync::Arc;
use super::index_rules::compare;
use super::views::{check_view, view_stages};

pub(super) fn need_coll(cx: &Cx, what: &str) -> Res<Arc<Coll>> {
    let ns = cx.ns()?;
    cx.srv.db.coll(&ns)?.map_or_else(|| err(NS_NOT_FOUND, format!("{what}{ns}")), Ok)
}
pub(super) fn create(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    users::may_create(cx, cx.arg.as_str().unwrap_or(""))?;
    let ns = cx.ns()?;
    let b = cx.body;
    options::fresh(b, &ns)?;
    let new = match Options::parse(b, &ns, view_stages) {
        // a collection that is there comes before what is wrong with the validator
        Err(e) if get(b, b"validator").is_some_and(|v| v.t == DOC) => {
            let mut rest = vec![];
            let d = rest.begin();
            iter(b).filter(|e| e.key != b"validator").for_each(|e| rest.el(&e));
            rest.end(d);
            let Some(c) = find_any(&cx.srv.db, &cx.run, &ns)?.filter(|c| !c.is_view() && cx.run.view.is_none() && Options::parse(&rest, &ns, view_stages).is_ok()) else { return Err(e) };
            let have = json(&El { t: DOC, key: b"", v: &c.options().to_doc() });
            return err(NAMESPACE_EXISTS, format!("namespace '{ns}' already exists, but with different options: {have}, requested: {{ validator: {} }}", json(&get(b, b"validator").unwrap())));
        }
        r => r?,
    };
    if ns == "local.oplog.rs" && new.capped.is_none() {
        return err(28838, "cannot create a non-capped oplog collection");
    }
    let db = &cx.srv.db;
    if let Some(v) = &new.view {
        if v.on.starts_with("system.buckets.") {
            return err(INVALID_NAMESPACE, format!("Cannot create view '{ns}' on an internal system.buckets collection"));
        }
    }
    let txn = cx.run.view.as_ref().and_then(|v| v.txn.clone());
    if let Some(c) = find_any(db, &cx.run, &ns)? {
        if txn.is_some() {
            return err(NAMESPACE_EXISTS, format!("Collection {ns} already exists."));
        }
        let have = c.options();
        let shown = |o: &Options| json(&El { t: DOC, key: b"", v: &o.to_doc() });
        let exists = |how: String| err(NAMESPACE_EXISTS, format!("namespace '{ns}' already exists, but {how}"));
        return match (&have.view, &new.view) {
            (Some(_), None) => exists("is a view".into()),
            (None, Some(_)) => exists(format!("is a collection{}", if have.series.is_some() { " rather than a view" } else { "" })),
            _ if have.series.is_none() && new.series.is_some() => exists("is not a timeseries collection".into()),
            (Some(a), Some(b)) if a.on != b.on => exists(format!("is a view on '{}.{}' rather than '{}.{}'", cx.db, a.on, cx.db, b.on)),
            (Some(a), Some(b)) if a.pipeline != b.pipeline => {
                let j = |p: &[u8]| json(&El { t: DOC, key: b"", v: p });
                exists(format!("with pipeline {} rather than {}", j(&a.pipeline), j(&b.pipeline)))
            }
            _ if have.to_doc() == new.to_doc() => Ok(()),
            _ => exists(format!("with different options: {}, requested: {}", shown(&have), shown(&new))),
        };
    }
    let _views = new.view.is_some().then(|| db.views.lock().unwrap_or_else(|e| e.into_inner()));
    // only of a new one: what is there already is said first
    if let Some(v) = &new.view {
        check_view(cx, &ns, v, new.rule)?;
    }
    if let Some(t) = txn {
        if new.view.is_some() || new.series.is_some() {
            return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Cannot create a {} in a multi-document transaction.", if new.view.is_some() { "view" } else { "time-series collection" }));
        }
        return t.make(db, &ns, new).map(|_| ());
    }
    let series = new.series.clone();
    let c = db.create(&ns, new)?;
    if let Some(d) = series.and_then(|s| s.index()) {
        let mut def = Def::parse(&d)?;
        def.rule = c.rule;
        c.build_index(&db.log, def, compare, &mut || Ok(()))?;
        db.save(&db.change_catalog())?;
    }
    Ok(())
}
/// The UUID that a command names, which the collection has to have at the moment when it is changed.
fn uuid_asked<'a>(cx: &Cx<'a>, key: &str) -> Option<&'a [u8]> {
    get(cx.body, key.as_bytes()).filter(|e| e.t == BIN && e.v.len() == 21).map(|e| &e.v[5..])
}
pub(super) fn drop_coll(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if ns == "local.oplog.rs" && cx.srv.db.log.replicated() {
        return err(5255000, "can't drop live oplog while replicating");
    }
    if users::SYSTEM.contains(&cx.arg.as_str().unwrap()) && (cx.db == "admin" || cx.srv.db.coll(&ns)?.is_some()) {
        return err(ILLEGAL_OPERATION, format!("cannot drop system collection {ns}"));
    }
    if cx.arg.as_str() == Some("system.profile") && cx.srv.profiles.of(cx.db).is_some_and(|p| p.records()) {
        return err(ILLEGAL_OPERATION, "turn off profiling before dropping system.profile collection");
    }
    let view = cx.srv.db.any(&ns)?.is_some_and(|c| c.is_view());
    if !view && get(cx.body, b"_only").is_some_and(|o| o.as_str() == Some("view")) {
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} is no view any more"));
    }
    if get(cx.body, b"_only").is_some_and(|o| o.as_str() == Some("none")) && cx.srv.db.any(&ns)?.is_some() {
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} is there again"));
    }
    if let Some(n) = cx.srv.db.drop_one(&ns, uuid_asked(cx, "collectionUUID"))? {
        let own = cx.arg.as_str() == Some("system.profile"); // MongoDB gives this one no index
        if !view {
            o.int("nIndexesWas", if own { 0 } else { n as i64 });
        }
        o.str("ns", &ns);
        search_defs::tidy(&cx.srv.db)?;
    }
    Ok(())
}
pub(super) fn drop_database(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "n!")])?;
    if cx.arg.whole() != 1 {
        return err(5255100, "Have to pass 1 as 'drop' parameter");
    }
    if cx.db == "admin" {
        return err(ILLEGAL_OPERATION, "Dropping the 'admin' database is prohibited.");
    }
    if let Some(all) = get(cx.body, b"_only") {
        // What was there when this was decided. It may come late: by then the name can belong to a database with other collections
        let listed = |c: &Coll| all.items().any(|e| opt_str(e.v, "name") == Some(c.name()) && (c.is_view() || get(e.v, b"uuid").is_some_and(|u| u.v.get(5..) == Some(&c.uuid[..]))));
        for c in colls(&cx.srv.db, cx.db)? {
            if !c.name().starts_with("system.") && !listed(&c) {
                return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("the database {} has got the collection {} since it was to be dropped", cx.db, c.name()));
            }
        }
    }
    cx.srv.db.drop_db(cx.db)?;
    cx.srv.profiles.forget(cx.db);
    search_defs::tidy(&cx.srv.db)?;
    Ok(())
}
pub(super) fn rename(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "s!"), ("to", "s!"), ("stayTemp", "b")])?;
    let over = get(cx.body, b"dropTarget");
    if let Some(e) = over.filter(|e| !matches!(e.t, BOOL | BIN)) {
        return err(TYPE, format!("BSON field 'renameCollection.dropTarget' is the wrong type '{}', expected types '[bool, binData]'", type_name(e.t)));
    }
    if over.is_some_and(|e| e.t == BIN && (e.v[4] != 4 || e.v.len() != 21)) {
        return err(INVALID_UUID, "uuid must be a 16-byte binary field with UUID (4) subtype");
    }
    let (from, to) = (cx.arg.as_str().unwrap_or(""), opt_str(cx.body, "to").unwrap_or(""));
    renamable(from, to)?;
    may_rename(cx)?;
    let of = |n: &str| n.split_once('.').map_or("", |x| x.0).to_string();
    if of(from) != of(to) && get(cx.body, b"_op").is_none() && (over.is_some_and(|e| e.t == BIN) || get(cx.body, b"collectionUUID").is_some_and(|e| e.t == BIN)) {
        return invalid("Cannot provide an expected collection UUID when renaming across databases");
    }
    cx.meant("collectionUUID", from)?;
    cx.meant("dropTarget", to)?;
    let over = opt_bool(cx.body, "dropTarget", false);
    let (own, other) = (uuid_asked(cx, "collectionUUID"), uuid_asked(cx, "dropTarget"));
    let fits = |c: &Coll, old: Option<(&Coll, &Data)>| own.is_none_or(|u| u == c.uuid) && other.is_none_or(|u| old.is_some_and(|o| o.0.uuid == u));
    if let (Some((fd, fc)), Some((td, tc))) = (from.split_once('.'), to.split_once('.'))
        && cx.srv.db.any(from)?.is_some()
        && (over || cx.srv.db.any(to)?.is_none())
    {
        crate::commands::spread::copied(cx.srv, &[(fd.into(), fc.into())], (td, tc), true)?;
    }
    cx.srv.db.rename_when(from, to, over, &|c, old| if fits(c, old) { Ok(()) } else { err(COLLECTION_UUID_MISMATCH, "Collection UUID does not match that specified") })?;
    if over { search_defs::tidy(&cx.srv.db) } else { Ok(()) }
}
/// Refuses names that a collection cannot be renamed from or to.
fn renamable(from: &str, to: &str) -> Res<()> {
    for (what, n) in [("source", from), ("target", to)] {
        let (db, name) = n.split_once('.').unwrap_or((n, ""));
        if n.contains('\0') {
            return err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters");
        }
        if db.len() > 63 {
            return err(INVALID_NAMESPACE, format!("db name must be at most 63 characters, found: {}", db.len()));
        }
        if name.starts_with('.') {
            return err(INVALID_NAMESPACE, format!("Collection names cannot start with '.': {name}"));
        }
        if !crate::storage::store::valid_db(db) || name.is_empty() {
            return err(INVALID_NAMESPACE, format!("Invalid {what} namespace: {}", if name.is_empty() { db } else { n }));
        }
    }
    let name = |n: &str| n.split_once('.').map_or(String::new(), |x| x.1.to_string());
    for own in ["system.js", "system.users", "system.roles", "system.version"] {
        if name(from) == own || name(to) == own {
            return err(ILLEGAL_OPERATION, format!("renaming {own} collection or renaming to {own} is not allowed"));
        }
    }
    let log = |n: &str| n.strip_prefix("local.oplog.").is_some_and(|r| !r.is_empty());
    if log(from) != log(to) {
        return err(ILLEGAL_OPERATION, "If either the source or target of a rename is an oplog name, both must be");
    }
    for (what, n) in [("source", from), ("target", to)] {
        if matches!(&name(n)[..], "system.profile" | "system.views") {
            return err(ILLEGAL_OPERATION, format!("error with {what} namespace: cannot write to {n}"));
        }
    }
    Ok(())
}
pub fn may_rename(cx: &mut Cx) -> Res<()> {
    let split = |n: &str| n.split_once('.').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
    let ((fd, fc), (td, tc)) = (split(cx.arg.as_str().unwrap_or("")), split(opt_str(cx.body, "to").unwrap_or("")));
    let replace = opt_bool(cx.body, "dropTarget", false);
    cx.untouched(&format!("{fd}.{fc}"))?;
    cx.untouched(&format!("{td}.{tc}"))?;
    if fd == td && cx.may(&On::Db(&fd), "renameCollectionSameDB") {
        // it must not turn a collection the user cannot read into one that they can
        if !cx.may(&On::Ns(&fd, &fc), "find") && cx.may(&On::Ns(&td, &tc), "find") {
            cx.need(On::Ns(&fd, &fc), "find")?;
        }
    } else {
        cx.need(On::Ns(&fd, &fc), "find")?;
        cx.need(On::Ns(&fd, &fc), "dropCollection")?;
        cx.need(On::Ns(&td, &tc), "insert")?;
        cx.need(On::Ns(&td, &tc), "createIndex")?;
    }
    if replace {
        cx.need(On::Ns(&td, &tc), "dropCollection")?;
    }
    Ok(())
}

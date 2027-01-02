//! What there is: listDatabases, listCollections and listIndexes, and the stages that list the catalog.
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Kind, open_cursor};
use crate::base::err::*;
use crate::base::cluster_part::{self, Part};
use crate::types::collation;
use crate::storage::options::Options;
use crate::language::query;
use crate::commands::rights::{self, On};
use crate::storage::store::{Coll, Db, id_key, id_spec};
use crate::commands::users;
use std::sync::Arc;
use super::collections::need_coll;
use super::sizes::{disk, id_index, index_sizes, view_stats};

pub fn colls(db: &Db, name: &str) -> Res<Vec<Arc<Coll>>> {
    let pre = format!("{name}.");
    Ok(db.catalog()?.colls.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).map(|(_, c)| c.clone()).collect())
}
/// The filter of what lists databases or collections.
fn listed(cx: &Cx) -> Res<query::M> {
    let f = get(cx.body, b"filter").filter(|f| f.t != NULL);
    if let Some(f) = f.filter(|f| f.t == DOC) {
        query::parse(f.v)?; // refuses what only a collection can answer
    }
    cx.filter(f)
}
pub(super) fn list_databases(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let asked = get(cx.body, b"authorizedDatabases").filter(|e| e.t != NULL).map(|e| e.truthy());
    let may = cx.may(&On::Cluster, "listDatabases");
    if asked == Some(false) && !may {
        return err(UNAUTHORIZED, "Insufficient permissions to list all databases");
    }
    let all = !cx.srv.auth || may && asked != Some(true);
    let filter = listed(cx)?;
    let name_only = opt_bool(cx.body, "nameOnly", false);
    let mut sizes: std::collections::BTreeMap<String, i64> = Default::default();
    // these are always there: for the users, the cluster's settings, and what this server alone knows
    sizes.extend(["admin", "config", "local"].map(|n| (n.to_string(), 0)));
    let list: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().cloned().collect();
    for c in list {
        let d = c.look()?;
        *sizes.entry(c.db_name().into()).or_default() += disk(&d) + index_sizes(&d).iter().map(|x| x.1).sum::<i64>();
    }
    let a = o.begin_el(ARRAY, b"databases");
    let (mut i, mut total) = (0, 0);
    for (n, s) in sizes {
        if !all && !rights::any_in(&cx.sess.privs, &n) {
            continue;
        }
        let mut x = vec![];
        let d = x.begin();
        x.str("name", &n);
        if !name_only {
            x.i64("sizeOnDisk", s);
            x.bool("empty", false);
        }
        x.end(d);
        if filter.check(&x)? {
            o.raw(DOC, &idx(i), &x);
            i += 1;
            total += s;
        }
    }
    o.end(a);
    if !name_only {
        o.i64("totalSize", total);
        o.i64("totalSizeMb", total >> 20);
    }
    Ok(())
}
/// Checks the right to list collections. True: only those that the user has some right on.
pub fn sees_own(cx: &mut Cx) -> Res<bool> {
    if cx.may(&On::Db(cx.db), "listCollections") {
        return cx.need(On::Db(cx.db), "listCollections").map(|_| false);
    }
    let own = opt_bool(cx.body, "nameOnly", false) && opt_bool(cx.body, "authorizedCollections", false) && rights::any_in(&cx.sess.privs, cx.db);
    if own {
        cx.notes(rights::Place::In(cx.db.into()), "");
        Ok(true)
    } else {
        cx.need(On::Db(cx.db), "listCollections").map(|_| false)
    }
}

/// So many collections are listed on a network thread, where others wait meanwhile.
const MANY: usize = 1000;
/// The only names that a filter of listCollections lets through, in order and each once. None: it does not say.
fn named(m: &query::M) -> Option<Vec<&str>> {
    use query::{Cmp, M, P};
    let mut names: Vec<&str> = m.conjuncts().iter().filter(|_| collation::current().is_none()).find_map(|m| match m {
        M::Path(p, P::Cmp(Cmp::Eq, v)) if p.s == "name" && v.t == STR => Some(vec![v.el().as_str()?]),
        M::Path(p, P::In(v, r)) if p.s == "name" && r.is_empty() && v.iter().all(|v| v.t == STR) => v.iter().map(|v| v.el().as_str()).collect(),
        _ => None,
    })?;
    names.sort_unstable();
    names.dedup();
    Some(names)
}
pub(super) fn list_collections(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let name_only = opt_bool(cx.body, "nameOnly", false);
    let own = sees_own(cx)?;
    let filter = listed(cx)?;
    if let Some(n) = get(opt_doc(cx.body, "filter"), b"name") {
        let null = |e: &El| e.as_str().is_some_and(|s| s.contains('\0'));
        if null(&n) || n.t == DOC && iter(n.v).any(|e| e.key == b"$eq" && null(&e) || e.key == b"$in" && e.items().any(|x| null(&x))) {
            return err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters");
        }
    }
    let all = match named(&filter) {
        Some(names) => {
            let cat = cx.srv.db.catalog()?;
            names.iter().filter_map(|n| cat.colls.get(&format!("{}.{n}", cx.db)).cloned()).collect()
        }
        None => {
            let pre = format!("{}.", cx.db);
            if cx.srv.db.catalog()?.colls.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).nth(MANY).is_some() {
                cx.run.heavy()?;
            }
            colls(&cx.srv.db, cx.db)?
        }
    };
    let mut v = vec![];
    for c in all {
        if own && !rights::any_on(&cx.sess.privs, &On::Ns(cx.db, c.name())) {
            continue;
        }
        let mut x = vec![];
        let d = x.begin();
        x.str("name", c.name());
        let kept = c.options();
        x.str("type", kept.kind());
        if !name_only {
            about_coll(&c, &mut x);
        }
        x.end(d);
        if filter.check(&x)? {
            v.push(x);
        }
    }
    {
        let cat = cx.srv.db.catalog()?;
        let names = users::system_names(cx, &cat);
        for n in names.into_iter().filter(|n| !own || rights::any_on(&cx.sess.privs, &On::Ns(cx.db, n))) {
            let mut x = vec![];
            let d = x.begin();
            x.str("name", n);
            x.str("type", "collection");
            if !name_only {
                let log = n == "oplog.rs";
                let kept = Options { capped: log.then(|| (cx.srv.db.oplog_size() as i64, 0)), ..Default::default() };
                let d = x.begin_el(DOC, b"options");
                kept.put(&mut x);
                if log {
                    x.bool("autoIndexId", false);
                }
                x.end(d);
                let i = x.begin_el(DOC, b"info");
                x.bool("readOnly", false);
                x.end(i);
                if !log {
                    x.doc("idIndex", &id_spec(None));
                }
            }
            x.end(d);
            if filter.check(&x)? {
                v.push(x);
            }
        }
    }
    let batch = opt_int(opt_doc(cx.body, "cursor"), "batchSize", i64::MAX) as usize;
    open_cursor(cx, Kind::List(v, 0), format!("{}.$cmd.listCollections", cx.db), batch, false, true, o)
}

pub(super) fn list_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let batch = opt_int(opt_doc(cx.body, "cursor"), "batchSize", i64::MAX) as usize;
    let wrap = opt_bool(cx.body, "includeIndexBuildInfo", false);
    if wrap && opt_bool(cx.body, "includeBuildUUIDs", false) {
        return err(INVALID_OPTIONS, "The includeBuildUUIDs flag and includeBuildIndexInfo flag cannot both be set to true");
    }
    if let Some(name) = cx.arg.as_str().filter(|n| cx.db == "admin" && users::SYSTEM.contains(n)) {
        let mut v = vec![id_spec(None)];
        v.extend(users::system_index(name));
        return open_cursor(cx, Kind::List(v, 0), format!("admin.{name}"), batch, false, true, o);
    }
    if view_stats(&cx.srv.db, &cx.ns()?, 1, &mut vec![])?.is_some() {
        return open_cursor(cx, Kind::List(vec![id_spec(None)], 0), cx.ns()?, batch, false, true, o);
    }
    let c = need_coll(cx, "ns does not exist: ")?;
    let kept = c.options();
    let mut v = match &kept.clustered {
        _ if c.series => vec![],
        None => vec![id_spec(c.rule)],
        Some(name) => {
            let mut o = vec![];
            let d = o.begin();
            o.i32("v", 2);
            o.doc("key", &id_key());
            o.str("name", name);
            o.bool("unique", true);
            if let Some(t) = kept.expire {
                o.int("expireAfterSeconds", t);
            }
            if let Some(c) = c.rule {
                o.doc("collation", &c.to_doc());
            }
            o.bool("clustered", true);
            o.end(d);
            vec![o]
        }
    };
    {
        let d = c.look()?;
        v.extend(d.ready().map(|i| i.def.to_doc()));
        if opt_bool(cx.body, "includeBuildUUIDs", false) {
            // those that are still being made, in the form that MongoDB has for that
            v.extend(d.indexes().filter(|i| !i.done()).map(|i| {
                doc(|o| {
                    o.doc("spec", &i.def.to_doc());
                    o.bin("buildUUID", 4, &c.uuid);
                })
            }));
            if cluster_part::part() == Part::Shard {
                // (moves look whether anything has changed since: also an index that is the same again)
                o.i64("_altered", c.altered() as i64);
            }
        }
    }
    if wrap {
        for x in &mut v {
            let mut o = vec![];
            let d = o.begin();
            o.doc("spec", x);
            o.end(d);
            *x = o;
        }
    }
    open_cursor(cx, Kind::List(v, 0), c.ns.clone(), batch, false, true, o)
}
pub(super) fn may_list_all(cx: &mut Cx) -> Res<()> {
    let all = cx.db == "admin";
    cx.need(if all { On::Cluster } else { On::Db(cx.db) }, if all { "listClusterCatalog" } else { "listCollections" })
}
/// The collections of this database, or of all when it is asked from admin.
pub(super) fn cluster_catalog(cx: &mut Cx, want: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let all = cx.db == "admin";
    may_list_all(cx)?;
    let list: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().filter(|c| all || c.db_name() == cx.db).cloned().collect();
    for c in list {
        let d = o.begin();
        o.str("ns", &c.ns);
        o.str("db", c.db_name());
        o.str("type", c.options().kind());
        about_coll(&c, o);
        o.bool("sharded", false);
        for k in ["balancingConfiguration", "tracked", "shards"] {
            match k {
                _ if !opt_bool(want, k, false) => {}
                "shards" => o.raw(ARRAY, b"shards", EMPTY),
                "tracked" => o.bool(k, false),
                _ => {} // only sharded collections have one
            }
        }
        o.end(d);
    }
    Ok(())
}
/// The options, properties and _id index of a collection.
fn about_coll(c: &Coll, x: &mut Vec<u8>) {
    let kept = c.options();
    x.doc("options", &kept.to_doc());
    let i = x.begin_el(DOC, b"info");
    x.bool("readOnly", c.is_view());
    if !c.is_view() {
        x.raw(BIN, b"uuid", &crate::storage::store::uuid(&c.uuid));
    }
    x.end(i);
    if kept.kind() == "collection" && kept.clustered.is_none() && c.name() != "system.profile" {
        x.doc("idIndex", &id_spec(c.rule));
    }
}
/// What the stage $listCatalog says about a collection.
pub fn catalog_doc(c: &Coll, shard: Option<&str>, o: &mut Vec<u8>) {
    let d = o.begin();
    o.str("db", c.db_name());
    o.str("name", c.name());
    o.str("type", c.options().kind());
    shard.iter().for_each(|s| o.str("shard", s));
    let md = o.begin_el(DOC, b"md");
    o.str("ns", &c.ns);
    let p = o.begin_el(DOC, b"options");
    o.raw(BIN, b"uuid", &crate::storage::store::uuid(&c.uuid));
    c.options().put(o);
    o.end(p);
    let list = o.begin_el(ARRAY, b"indexes");
    let data = c.read();
    let all = id_index(&data).then(|| (id_spec(c.rule), true)).into_iter().chain(data.idx.iter().map(|i| (i.def.to_doc(), i.done())));
    for (n, (spec, ready)) in all.enumerate() {
        let x = o.begin_el(DOC, &idx(n));
        o.doc("spec", &spec);
        o.bool("ready", ready);
        o.end(x);
    }
    o.end(list);
    o.end(md);
    o.str("ns", &c.ns);
    o.end(d);
}

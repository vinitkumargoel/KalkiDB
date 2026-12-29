//! createIndexes, dropIndexes and setIndexCommitQuorum.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::base::err::*;
use crate::engine::exec::check_live;
use crate::types::collation;
use crate::types::show::json;
use crate::storage::index::Def;
use crate::storage::oplog;
use crate::storage::options;
use crate::storage::store::{id_key, is_id_key};
use std::sync::atomic::Ordering::*;
use super::collections::need_coll;
use super::index_rules::{compare, fresh, late, series_index, well_formed};

/// Checks how many members have to be ready before an index build ends.
fn quorum(cx: &Cx, q: &El) -> Res<()> {
    match q.as_str() {
        Some("") => err(PARSE, "commitQuorum can't be an empty string"),
        Some(_) => Ok(()),
        None if !q.is_num() => err(TYPE, format!("BSON field '{}.commitQuorum' is the wrong type '{}', expected types '[long, decimal, int, string, double]'", cx.name, type_name(q.t))),
        None if !(0..=50).contains(&(q.as_f64() as i64)) => err(PARSE, "commitQuorum has to be a non-negative number and not greater than 50"),
        None => Ok(()),
    }
}
/// setIndexCommitQuorum: an index build ends within its own command here, so there is never one that waits for members.
pub(super) fn set_quorum(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    cx.fields(&[("indexNames", "a!")])?;
    let names: Vec<El> = get(cx.body, b"indexNames").iter().flat_map(|l| l.items()).collect();
    if let Some((i, e)) = names.iter().enumerate().find(|(_, e)| e.t != STR) {
        return err(TYPE, format!("BSON field 'setIndexCommitQuorum.indexNames.{i}' is the wrong type '{}', expected type 'string'", type_name(e.t)));
    }
    let Some(q) = get(cx.body, b"commitQuorum").filter(|q| !q.is_nullish()) else { return crate::base::err::missing("setIndexCommitQuorum.commitQuorum") };
    quorum(cx, &q)?;
    if cx.srv.db.coll(&ns)?.is_none() {
        return err(NS_NOT_FOUND, format!("Collection '{ns}' was not found."));
    }
    if names.is_empty() {
        return err(INDEX_NOT_FOUND, format!("Cannot set a new commit quorum on an index build in collection '{ns}' without providing any indexes."));
    }
    err(INDEX_NOT_FOUND, format!("Cannot find an index build on collection '{ns}' with the provided index names"))
}
pub(super) fn create_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"indexes").is_none() {
        return crate::base::err::missing("createIndexes.indexes");
    }
    let ns = cx.ns()?;
    if cx.arg.as_str() == Some("system.profile") {
        return err(INVALID_NAMESPACE, format!("cannot write to {ns}"));
    }
    if cx.arg.as_str().unwrap().starts_with("system.") && !crate::storage::store::valid_ns(&ns) {
        return err(INVALID_NAMESPACE, format!("Invalid system namespace: {ns}"));
    }
    let db = &cx.srv.db;
    let given: Vec<&[u8]> = cx.docs("indexes").or_else(|e| if e.code == INVALID_LENGTH { bad("Must specify at least one index to create") } else { Err(e) })?.0.collect();
    let lax = opt_bool(cx.body, "ignoreUnknownIndexOptions", false);
    let have = db.coll(&ns)?;
    if have.is_none() && opt_bool(cx.body, "_there", false) {
        return err(NS_NOT_FOUND, format!("ns does not exist: {ns}"));
    }
    // an index compares strings as its collection does, unless it says otherwise or is of the old version
    let old = |s: &[u8]| opt_int(s, "v", 2) == 1;
    let specs: Vec<Vec<u8>> = given
        .iter()
        .copied()
        .map(|s| match have.as_ref().and_then(|c| c.rule).filter(|_| get(s, b"collation").is_none() && !old(s)) {
            None => s.to_vec(),
            Some(r) => {
                let mut o = vec![];
                let d = o.begin();
                iter(s).for_each(|e| o.el(&e));
                o.doc("collation", &r.to_doc());
                o.end(d);
                o
            }
        })
        .collect();
    for (s, given) in specs.iter().zip(given) {
        crate::storage::spec::in_spec(s, well_formed(s, lax))?;
        if old(s) && get(s, b"collation").is_some() {
            let shown = json(&El { t: DOC, key: b"", v: s });
            return crate::storage::spec::in_spec(s, err(CANNOT_CREATE_INDEX, format!("Invalid index specification {shown}; cannot create an index with the 'collation' option and v=1")));
        }
        late(have.as_ref(), s)?;
        let d = match Def::parse(s) {
            Err(e) if e.code == BAD_VALUE && e.msg.starts_with("Field 'locale'") => {
                return bad(format!("failed to add collation information to index spec for index creation: {} :: caused by :: {}", crate::storage::spec::with_version(s), e.msg));
            }
            Err(e) if matches!(e.code, TYPE | CANNOT_CREATE_INDEX | BAD_VALUE) && !e.msg.starts_with("TTL indexes are single-field") => return crate::storage::spec::in_spec(s, Err(e)),
            d => d?,
        };
        if let Some(e) = get(s, b"storageEngine").filter(|e| e.t == DOC) {
            options::engine(e.v, false)?;
        }
        if let Some(t) = have.as_ref().and_then(|c| c.options().series.clone()) {
            series_index(&d, &t, get(given, b"collation").is_some())?;
            if matches!(&d.kind, crate::storage::spec::Kind::Geo(g) if matches!(**g, crate::storage::geokeys::Geo::Sphere(_))) && d.rule.is_some() && d.key.iter().any(|(p, _)| !t.is_meta(&p.s)) {
                return crate::storage::spec::in_spec(s, err(CANNOT_CREATE_INDEX, "Index type '2dsphere_bucket' does not support collation"));
            }
        }
        crate::storage::spec::check(s, &d)?;
        if get(s, b"clustered").is_some() {
            let on = have.as_ref().is_some_and(|c| c.options().clustered.is_some());
            if !on || !is_id_key(&d.key_doc) {
                return crate::storage::spec::in_spec(s, err(6243700, "Cannot create index with option 'clustered' that does not match an existing clustered index"));
            }
            if d.v != 2 {
                return crate::storage::spec::in_spec(s, err(6100908, "Cannot create an index with the same key pattern as the collection's clusteredIndex but a different 'v' field"));
            }
        }
        if is_id_key(&d.key_doc) && !collation::same(d.rule, have.as_ref().and_then(|c| c.rule)) {
            return bad("The _id index must have the same collation as the collection.");
        }
    }
    let txn = cx.run.view.as_ref().and_then(|v| v.txn.clone());
    if let Some(q) = get(cx.body, b"commitQuorum").filter(|q| !q.is_nullish()) {
        quorum(cx, &q)?;
        if cx.srv.repl.is_none() {
            return bad("Standalones can't specify commitQuorum");
        }
    }
    let new = specs.iter().map(|s| Def::parse(s)).collect::<Res<Vec<_>>>()?;
    if have.is_none() {
        fresh(None, &new)?; // so that no collection is made for them
    }
    let made = db.coll(&ns)?.is_none(); // also when this transaction made it before
    let c = cx.coll_or_new(&ns)?;
    let known = |s: &Vec<u8>| Def::parse(s).is_ok_and(|n| is_id_key(&n.key_doc) && !c.series || c.read().ready().any(|i| matches!(compare(&i.def, &n), Ok(true))));
    // a clash with what is there needs no waiting either
    for n in specs.iter().filter_map(|s| Def::parse(s).ok()) {
        c.read().ready().try_for_each(|i| compare(&i.def, &n).map(|_| ()))?;
    }
    if let Some(t) = &txn
        && !specs.iter().all(known)
        && (!t.made.lock().unwrap().contains_key(&ns) || t.over(c.id).is_some_and(|o| !o.docs.is_empty()))
    {
        return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Cannot create new indexes on {} collection {ns} in a multi-document transaction.", if t.made.lock().unwrap().contains_key(&ns) { "non-empty" } else { "existing" }));
    }
    // when all are there already there is nothing to wait for
    if txn.is_none() && !specs.iter().all(known) {
        drop(db.take(&c)?); // what open transactions have written was not checked against a new index
    }
    let kept = c.options();
    let own = (!c.series && kept.clustered.is_none()) as usize; // the index on _id
    let before = c.read().ready().count() + own;
    fresh(Some(&c), &new)?;
    let mut mine = vec![];
    let mut build = || {
        for s in &specs {
            let new = Def::parse(s)?;
            if is_id_key(&new.key_doc) && !c.series {
                continue;
            }
            if new.name == "_id_" {
                return err(INDEX_KEY_SPECS_CONFLICT, "The index name '_id_' is reserved for the _id index");
            }
            // stored later with the catalog, so it must survive being written and read
            if too_deep(&new.to_doc()) {
                return err(OVERFLOW, "the index specification is nested too deeply");
            }
            let name = new.name.clone();
            if c.read().ready().count() + own >= 64 && !c.read().ready().map(|i| compare(&i.def, &new)).collect::<Res<Vec<bool>>>()?.contains(&true) {
                return err(CANNOT_CREATE_INDEX, format!("add index fails, too many indexes for {ns} key:{}", json(&El { t: DOC, key: b"", v: &new.key_doc })));
            }
            if c.build_index(&db.log, new, compare, &mut || cx.run.tick(0))? {
                mine.push(name);
            }
        }
        if txn.is_none() {
            let defs = c.read_defs();
            defs.iter().filter(|d| opt_str(d, "name").is_some_and(|n| mine.iter().any(|m| m == n))).for_each(|d| oplog::indexed(&c, d));
        }
        // applications ask for their indexes at every start, and mostly they are all there
        if txn.is_some() || mine.is_empty() && db.has_filed(&c) { Ok(()) } else { db.save(&db.change_catalog()) }
    };
    if let Err(e) = build() {
        // all of them or none
        let mut d = c.write();
        d.idx.retain(|i| !mine.contains(&i.def.name));
        c.note(&d);
        drop(d);
        if txn.is_none() && !mine.is_empty() && !db.has_filed(&c) {
            // another command has told everyone of them meanwhile
            db.save(&db.change_catalog())?;
        }
        return Err(e);
    }
    let after = c.read().ready().count() + own;
    if txn.is_none() && after != before {
        c.altered.store(db.log.last().ts, Release);
    }
    o.int("numIndexesBefore", before as i64);
    o.int("numIndexesAfter", after as i64);
    if before != after || made {
        o.bool("createdCollectionAutomatically", made);
    }
    if cx.srv.repl.is_some() {
        match get(cx.body, b"commitQuorum").filter(|q| !q.is_nullish()) {
            Some(q) => o.el(&q),
            None => o.str("commitQuorum", "votingMembers"),
        }
    }
    if before == after {
        o.str("note", "all indexes already exist");
    } else if after < before + specs.len() {
        o.str("note", "index already exists");
    }
    Ok(())
}
pub(super) fn drop_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(which) = get(cx.body, b"index") else { return crate::base::err::missing("dropIndexes.index") };
    if !matches!(which.t, STR | DOC | ARRAY) {
        return err(TYPE, format!("BSON field 'dropIndexes.index' is the wrong type '{}', expected types '[string, object]'", type_name(which.t)));
    }
    if let Some(e) = which.items().find(|e| which.t == ARRAY && e.t != STR) {
        return err(TYPE, format!("BSON field 'dropIndexes.index.{}' is the wrong type '{}', expected type 'string'", String::from_utf8_lossy(e.key), type_name(e.t)));
    }
    let c = need_coll(cx, "ns not found ")?;
    drop(cx.srv.db.take(&c)?); // open transactions that wrote here end first
    // clustered and time series collections have no index on _id
    let (was, before) = ({ let d = c.read(); d.ready().count() + (d.clustered.is_none() && !d.loose) as usize }, c.read_defs());
    // in a list, "*" means all of them when it comes first, and nothing elsewhere
    let all = which.as_str() == Some("*") || which.t == ARRAY && iter(which.v).next().is_some_and(|e| e.as_str() == Some("*"));
    let mut d = cx.srv.db.take(&c)?;
    let mut gone = vec![];
    {
        check_live(&c)?;
        let one = [which];
        let list: Vec<El> = if which.t == ARRAY { iter(which.v).collect() } else { one.to_vec() };
        if all && !list.iter().any(|e| e.as_str() == Some("_id_")) {
            gone.extend(d.ready().map(|i| i.def.name.clone()));
        } else {
            for e in list {
                if let Some(name) = &d.clustered
                    && (e.as_str() == Some(name) || e.t == DOC && is_id_key(e.v))
                {
                    return err(5979800, "It is illegal to drop the clusteredIndex");
                }
                if e.as_str() == Some("_id_") || !c.series && e.t == DOC && e.same(&El { t: DOC, key: b"", v: &id_key() }) {
                    return err(INVALID_OPTIONS, "cannot drop _id index");
                }
                let same: Vec<&Def> = d.ready().map(|i| &i.def).filter(|i| if e.t == DOC { e.same(&El { t: DOC, key: b"", v: &i.key_doc }) } else { e.as_str() == Some(&i.name) }).collect();
                if same.len() > 1 {
                    let list: Vec<String> = same.iter().take(2).map(|i| json(&El { t: DOC, key: b"", v: &i.to_doc() })).collect();
                    return err(AMBIGUOUS_INDEX_KEY_PATTERN, format!("{} indexes found for key: {}, identify by name instead. Conflicting indexes: {}", same.len(), json(&e), list.join(", ")));
                }
                gone.extend(same.iter().map(|i| i.name.clone()));
            }
        }
    }
    // with their places, as they come back when the catalog can't be written
    let (mut out, mut i) = (vec![], 0);
    while i < d.idx.len() {
        if d.idx[i].done() && gone.contains(&d.idx[i].def.name) {
            out.push((i, d.idx.remove(i)));
        } else {
            i += 1;
        }
    }
    c.note(&d);
    let after = c.read_defs();
    before.iter().filter(|d| !after.contains(d)).for_each(|d| oplog::unindexed(&c, d));
    if before.len() == after.len() {
        o.int("nIndexesWas", was as i64);
        if all {
            o.str("msg", "non-_id indexes dropped for collection");
        }
        return Ok(());
    }
    let cat = cx.srv.db.change_catalog();
    if let Err(e) = cx.srv.db.save(&cat) {
        out.into_iter().rev().for_each(|(i, x)| d.idx.insert(i, x));
        c.note(&d);
        return Err(e);
    }
    drop(d);
    c.altered.store(cx.srv.db.log.last().ts, Release);
    o.int("nIndexesWas", was as i64);
    if all {
        o.str("msg", "non-_id indexes dropped for collection");
    }
    Ok(())
}

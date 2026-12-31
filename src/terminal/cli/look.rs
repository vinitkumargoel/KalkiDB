//! Operations that look around: which databases, collections, indexes and fields there are.
use crate::terminal::cli::output::{all, database, list, target, tell};
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::{Asked, Done, Fail, REFUSED, fail, usage};
use crate::types::bson::*;
use std::collections::{BTreeMap, HashSet};

pub(super) fn status(w: &mut Wire) -> Done<Option<Fail>> {
    let hello = w.call("admin", &doc(|o| o.i32("hello", 1)))?;
    let build = w.call("admin", &doc(|o| o.i32("buildInfo", 1)))?;
    let who = w.call("admin", &doc(|o| o.i32("connectionStatus", 1)))?;
    // not everybody may see this
    let server = w.call("admin", &doc(|o| o.i32("serverStatus", 1)));
    tell(|o| {
        o.str("address", w.address());
        get(&build, b"version").into_iter().for_each(|e| o.raw(e.t, b"protocolVersion", e.v));
        for k in ["setName", "isWritablePrimary", "secondary", "primary", "hosts", "readOnly"] {
            get(&hello, k.as_bytes()).into_iter().for_each(|e| o.el(&e));
        }
        // transactions and change streams need a replica set, or a router
        o.bool("transactions", get(&hello, b"setName").is_some() || opt_str(&hello, "msg") == Some("isdbgrid"));
        if let Some(a) = get(&who, b"authInfo") {
            ["authenticatedUsers", "authenticatedUserRoles"].iter().filter_map(|k| get(a.v, k.as_bytes())).for_each(|e| o.el(&e));
        }
        match &server {
            Ok(s) => ["uptime", "connections", "opcounters", "mem"].iter().filter_map(|k| get(s, k.as_bytes())).for_each(|e| o.el(&e)),
            Err(e) => o.str("serverStatus", &e.msg),
        }
    })
}
pub(super) fn databases(w: &mut Wire) -> Done<Option<Fail>> {
    let d = w.call("admin", &doc(|o| o.i32("listDatabases", 1)))?;
    tell(|o| get(&d, b"databases").into_iter().for_each(|e| o.el(&e)))
}
pub(super) fn collections(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let db = database(a, w)?;
    let mut v = all(
        w,
        &db,
        &doc(|o| {
            o.i32("listCollections", 1);
            o.bool("authorizedCollections", true);
            o.bool("nameOnly", true);
        }),
    )?;
    v.sort_by(|a, b| opt_str(a, "name").cmp(&opt_str(b, "name")));
    let mut out = vec![];
    for c in &v {
        let name = opt_str(c, "name").unwrap_or("");
        // (a view would have to be run for this)
        let n = if opt_str(c, "type") == Some("collection") { w.call(&db, &doc(|o| o.str("count", name))).ok() } else { None };
        out.push(doc(|o| {
            o.str("name", name);
            get(c, b"type").into_iter().for_each(|e| o.el(&e));
            n.iter().filter_map(|d| get(d, b"n")).for_each(|e| o.raw(e.t, b"documents", e.v));
        }));
    }
    tell(|o| {
        o.str("database", &db);
        list(o, "collections", out.into_iter());
    })
}
fn index_list(w: &mut Wire, db: &str, coll: &str) -> Done<Vec<Vec<u8>>> {
    all(w, db, &doc(|o| o.str("listIndexes", coll)))
}
pub(super) fn indexes(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let v = index_list(w, &db, &coll)?;
    tell(|o| list(o, "indexes", v.into_iter()))
}
/// What a field was found to be in the documents that were looked at
#[derive(Default)]
pub(super) struct Field {
    pub(super) docs: usize,
    pub(super) types: BTreeMap<&'static str, usize>,
}
/// Notes the fields of a document under their paths, as queries name them. Those in an array of documents count once for each document.
pub(super) fn note(d: &[u8], path: &str, depth: usize, seen: &mut HashSet<String>, all: &mut BTreeMap<String, Field>) {
    for e in iter(d) {
        let p = if path.is_empty() { e.text_key() } else { format!("{path}.{}", e.text_key()) };
        let f = all.entry(p.clone()).or_default();
        f.docs += seen.insert(p.clone()) as usize;
        *f.types.entry(type_name(e.t)).or_default() += 1;
        if depth > 1 && e.t == DOC {
            note(e.v, &p, depth - 1, seen, all);
        } else if depth > 1 && e.t == ARRAY {
            for x in iter(e.v).take(100).filter(|x| x.t == DOC) {
                note(x.v, &p, depth - 1, seen, all);
            }
        }
    }
}
pub(super) fn describe(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    /// Collections with a field for each user or day have any number of them.
    const FIELDS: usize = 300;
    const DEPTH: usize = 6;
    let (db, coll) = target(a, w, 0)?;
    let size = a.number::<i64>("--sample")?.unwrap_or(100);
    if !(1..=10_000).contains(&size) {
        return usage("--sample needs a number from 1 to 10000");
    }
    let info = all(
        w,
        &db,
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", &coll)));
        }),
    )?;
    let Some(info) = info.first() else { return Err(fail(REFUSED, "NamespaceNotFound", format!("there is no collection {db}.{coll}. kalkidb collections {db} lists those that there are"))) };
    let kind = opt_str(info, "type").unwrap_or("collection");
    let n = if kind == "view" { None } else { Some(w.call(&db, &doc(|o| o.str("count", &coll)))?) };
    let index = if kind == "view" { vec![] } else { index_list(w, &db, &coll)? };
    let docs = {
        let d = w.call(
            &db,
            &doc(|o| {
                o.str("aggregate", &coll);
                let p = o.begin_el(ARRAY, b"pipeline");
                o.doc("0", &doc(|o| o.doc("$sample", &doc(|o| o.i64("size", size)))));
                o.end(p);
                o.doc("cursor", &doc(|o| o.i64("batchSize", size)));
            }),
        )?;
        let c = get(&d, b"cursor").map_or(EMPTY, |c| c.v);
        get(c, b"firstBatch").into_iter().flat_map(|l| iter(l.v)).map(|e| e.v.to_vec()).collect::<Vec<_>>()
    };
    let mut fields = BTreeMap::new();
    docs.iter().for_each(|d| note(d, "", DEPTH, &mut HashSet::new(), &mut fields));
    tell(|o| {
        o.str("namespace", &format!("{db}.{coll}"));
        o.str("type", kind);
        n.iter().filter_map(|d| get(d, b"n")).for_each(|e| o.raw(e.t, b"documents", e.v));
        get(info, b"options").filter(|e| !is_empty(e.v)).into_iter().for_each(|e| o.el(&e));
        list(o, "indexes", index.into_iter());
        // `in`: how many of the documents that were looked at have the field
        o.int("sampled", docs.len() as i64);
        let more = fields.len().saturating_sub(FIELDS);
        list(
            o,
            "fields",
            fields.into_iter().take(FIELDS).map(|(p, f)| {
                doc(|o| {
                    o.str("path", &p);
                    o.int("in", f.docs as i64);
                    o.doc("types", &doc(|o| f.types.iter().for_each(|(t, n)| o.int(t, *n as i64))));
                })
            }),
        );
        if more > 0 {
            o.int("fieldsNotShown", more as i64);
        }
    })
}

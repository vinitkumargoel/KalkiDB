//! Operations that change documents.
use crate::terminal::cli::output::{copy, documents, hint, json, list, show, target};
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::{Asked, Done, Fail, IDS, PART, PART_BYTES, REFUSED, UNREACHABLE, fail, usage};
use crate::types::bson::*;
use std::collections::HashSet;

/// The first thing that went wrong in an answer that is otherwise well.
pub(super) fn wrong(d: &[u8]) -> Option<Fail> {
    if let Some(e) = get(d, b"writeErrors").and_then(|l| iter(l.v).next()) {
        return Some(Fail::told(e.v));
    }
    if let Some(e) = get(d, b"writeConcernError") {
        let mut f = Fail::told(e.v);
        f.msg = format!("{}. The change was made on this server, but it is not known whether enough others have it", f.msg);
        return Some(f);
    }
    // bulkWrite tells them in its cursor
    if opt_int(d, "nErrors", 0) > 0 {
        let l = get(d, b"cursor").and_then(|c| get(c.v, b"firstBatch"));
        return Some(l.and_then(|l| iter(l.v).find(|e| !opt_bool(e.v, "ok", true)).map(|e| Fail::told(e.v))).unwrap_or_else(|| fail(REFUSED, "WriteErrors", "some of the statements failed")));
    }
    None
}
pub(super) fn insert(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let docs = documents("the documents", a.need(1, "the documents")?)?;
    if docs.is_empty() {
        return usage("there are no documents to insert");
    }
    // the ids are made here, so that they can be told
    let mut ids = vec![];
    let docs: Vec<Vec<u8>> = docs
        .into_iter()
        .map(|d| match get(&d, b"_id") {
            Some(e) => {
                ids.push(V::of(e).owned());
                d
            }
            None => {
                let id = V::new(OID, &crate::types::bson::new_oid()).owned();
                let d = doc(|o| {
                    o.raw(id.t, b"_id", &id.b);
                    iter(&d).for_each(|e| o.el(&e));
                });
                ids.push(id);
                d
            }
        })
        .collect();
    let (mut at, mut n, mut errors, mut bad) = (0, 0, vec![], None);
    let mut missed = HashSet::new();
    // of a part whose answer was lost, nobody knows whether it is in
    let mut unknown = 0;
    let ordered = !a.has("--unordered");
    while at < docs.len() {
        let (mut to, mut bytes) = (at, 0);
        while to < docs.len() && to - at < PART && (to == at || bytes + docs[to].len() < PART_BYTES) {
            bytes += docs[to].len();
            to += 1;
        }
        let r = w.call(
            &db,
            &doc(|o| {
                o.str("insert", &coll);
                o.bool("ordered", ordered);
                list(o, "documents", docs[at..to].iter().cloned());
            }),
        );
        let d = match r {
            Ok(d) => d,
            // the parts before this one are in: that has to be told
            Err(f) if at == 0 => return Err(f),
            Err(f) => {
                if f.exit == UNREACHABLE {
                    unknown = to - at;
                }
                bad = Some(f);
                missed.extend(at..docs.len());
                break;
            }
        };
        n += opt_int(&d, "n", 0);
        for e in get(&d, b"writeErrors").into_iter().flat_map(|l| iter(l.v)) {
            let i = at + opt_int(e.v, "index", 0) as usize;
            missed.insert(i);
            errors.push(doc(|o| {
                o.int("index", i as i64);
                ["code", "errmsg"].iter().filter_map(|k| get(e.v, k.as_bytes())).for_each(|e| o.el(&e));
            }));
        }
        bad = bad.or_else(|| wrong(&d));
        if ordered && let Some(e) = errors.last() {
            missed.extend(opt_int(e, "index", 0) as usize..docs.len());
            break;
        }
        at = to;
    }
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.int("inserted", n);
        if unknown > 0 {
            o.int("unknown", unknown as i64);
        }
        if ids.len() <= IDS {
            let l = o.begin_el(ARRAY, b"insertedIds");
            ids.iter().enumerate().filter(|(i, _)| !missed.contains(i)).enumerate().for_each(|(i, (_, v))| o.raw(v.t, &idx(i), &v.b));
            o.end(l);
        }
        if !errors.is_empty() {
            list(o, "writeErrors", errors.into_iter());
        }
    }))?;
    Ok(bad)
}
/// Runs an update, and tells what became of it.
pub(super) fn change(a: &Asked, w: &mut Wire, new: &V, many: bool) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let f = json("the filter", a.need(1, "a filter")?, &[DOC])?;
    let (arrays, collation) = (a.json("--arrayFilters", &[ARRAY])?, a.json("--collation", &[DOC])?);
    let mut o = vec![];
    let d = o.begin();
    o.str("update", &coll);
    let l = o.begin_el(ARRAY, b"updates");
    let u = o.begin_el(DOC, b"0");
    o.doc("q", &f.b);
    o.raw(new.t, b"u", &new.b);
    o.bool("multi", many);
    o.bool("upsert", a.has("--upsert"));
    copy(&mut o, "arrayFilters", &arrays);
    copy(&mut o, "collation", &collation);
    hint(a, &mut o)?;
    o.end(u);
    o.end(l);
    o.end(d);
    let d = w.call(&db, &o)?;
    let bad = wrong(&d);
    let up: Vec<El> = get(&d, b"upserted").into_iter().flat_map(|l| iter(l.v)).collect();
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.int("matched", opt_int(&d, "n", 0) - up.len() as i64);
        o.int("modified", opt_int(&d, "nModified", 0));
        up.iter().filter_map(|e| get(e.v, b"_id")).for_each(|e| o.raw(e.t, b"upsertedId", e.v));
    }))?;
    Ok(bad)
}
pub(super) fn update(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let u = json("the update", a.need(2, "an update")?, &[DOC, ARRAY])?;
    if u.t == DOC && iter(&u.b).next().is_none_or(|e| !e.key.starts_with(b"$")) {
        return usage("the update has to begin with an operator, as in {\"$set\": {\"paid\": true}}. kalkidb replace puts another document in place of one");
    }
    change(a, w, &u, a.has("--many"))
}
pub(super) fn replace(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let u = json("the document", a.need(2, "a document")?, &[DOC])?;
    if iter(&u.b).any(|e| e.key.starts_with(b"$")) {
        return usage("the new document has a field that begins with $. kalkidb update takes operators such as $set");
    }
    change(a, w, &u, false)
}
pub(super) fn delete(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let f = json("the filter", a.need(1, "a filter")?, &[DOC])?;
    let collation = a.json("--collation", &[DOC])?;
    let mut o = vec![];
    let d = o.begin();
    o.str("delete", &coll);
    let l = o.begin_el(ARRAY, b"deletes");
    let u = o.begin_el(DOC, b"0");
    o.doc("q", &f.b);
    o.i32("limit", !a.has("--many") as i32);
    copy(&mut o, "collation", &collation);
    hint(a, &mut o)?;
    o.end(u);
    o.end(l);
    o.end(d);
    let d = w.call(&db, &o)?;
    let bad = wrong(&d);
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.int("deleted", opt_int(&d, "n", 0));
    }))?;
    Ok(bad)
}

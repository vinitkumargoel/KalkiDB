//! Operations on collections and indexes.
use crate::base::err::NS_NOT_FOUND;
use crate::terminal::cli::output::{all, json, list, show, target};
use crate::terminal::cli::wire::Wire;
use crate::terminal::cli::write::wrong;
use crate::terminal::cli::{Asked, Done, Fail, REFUSED, usage};
use crate::types::bson::*;

/// Runs a command whose answer has no more to say than that it is done.
pub(super) fn plain(w: &mut Wire, db: &str, body: &[u8]) -> Done<Option<Fail>> {
    let d = w.call(db, body)?;
    let bad = wrong(&d);
    show(&d)?;
    Ok(bad)
}
pub(super) fn simple(a: &Asked, w: &mut Wire, name: &str) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    // dropping what isn't there is no error for the server, but it may be a name that was mistyped
    let there = all(
        w,
        &db,
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", &coll)));
            o.bool("nameOnly", true);
            o.bool("authorizedCollections", true);
        }),
    )?;
    if there.is_empty() {
        return Err(Fail { exit: REFUSED, code: NS_NOT_FOUND, name: "NamespaceNotFound".into(), msg: format!("there is no collection {db}.{coll}"), reply: vec![], unsure: false });
    }
    plain(w, &db, &doc(|o| o.str(name, &coll)))
}
pub(super) fn drop_database(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let db = a.need(0, "a database")?;
    plain(w, db, &doc(|o| o.i32("dropDatabase", 1)))
}
pub(super) fn create(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let more = a.word(1).map(|s| json("the options", s, &[DOC])).transpose()?;
    plain(
        w,
        &db,
        &doc(|o| {
            o.str("create", &coll);
            more.iter().flat_map(|v| iter(&v.b)).for_each(|e| o.el(&e));
        }),
    )
}
pub(super) fn rename(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (from, to) = (target(a, w, 0)?, target(a, w, 1)?);
    plain(
        w,
        "admin",
        &doc(|o| {
            o.str("renameCollection", &format!("{}.{}", from.0, from.1));
            o.str("to", &format!("{}.{}", to.0, to.1));
        }),
    )
}
/// The name that drivers give to an index: its fields and directions.
pub(super) fn index_name(key: &[u8]) -> String {
    iter(key).map(|e| format!("{}_{}", e.text_key(), if e.t == STR { e.text().into_owned() } else { e.whole().to_string() })).collect::<Vec<_>>().join("_")
}
pub(super) fn create_index(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let key = json("the key", a.need(1, "a key")?, &[DOC])?;
    let more = a.word(2).map(|s| json("the options", s, &[DOC])).transpose()?;
    let named = more.as_ref().and_then(|v| opt_str(&v.b, "name")).map_or_else(|| index_name(&key.b), String::from);
    let d = w.call(
        &db,
        &doc(|o| {
            o.str("createIndexes", &coll);
            list(
                o,
                "indexes",
                std::iter::once(doc(|o| {
                    o.doc("key", &key.b);
                    o.str("name", &named);
                    more.iter().flat_map(|v| iter(&v.b)).filter(|e| e.key != b"name").for_each(|e| o.el(&e));
                })),
            );
        }),
    )?;
    let bad = wrong(&d);
    show(&doc(|o| {
        o.i32("ok", bad.is_none() as i32);
        o.str("name", &named);
        o.bool("created", opt_int(&d, "numIndexesAfter", 0) > opt_int(&d, "numIndexesBefore", 0) || opt_bool(&d, "createdCollectionAutomatically", false));
    }))?;
    Ok(bad)
}
pub(super) fn drop_index(a: &Asked, w: &mut Wire) -> Done<Option<Fail>> {
    let (db, coll) = target(a, w, 0)?;
    let which = a.need(1, "the name of an index")?;
    if which == "*" {
        return usage("this drops one index. For all of them: kalkidb run <database> '{\"dropIndexes\": \"<collection>\", \"index\": \"*\"}'");
    }
    plain(
        w,
        &db,
        &doc(|o| {
            o.str("dropIndexes", &coll);
            o.str("index", which);
        }),
    )
}

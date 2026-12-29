//! The addresses of MongoDB's Atlas Data API, which ended in September 2025, so that programs written for it only need another address
//! and key: POST .../endpoint/data/v1/action/findOne and eight more. Each becomes one command. mod.rs knows the rest.
use super::replies::{BAD, No, failed};
use super::runner::{Caller, Runner};
use crate::base::err::{BAD_VALUE, BSON_OBJECT_TOO_LARGE, COMMAND_NOT_FOUND, PARSE, UNAUTHORIZED};
use crate::doors::web_server::Answer;
use crate::language::ejson;
use crate::types::bson::doc;
use crate::types::bson::*;

pub const EJSON: &str = "application/ejson";
const ACTIONS: &[&str] = &["findOne", "find", "insertOne", "insertMany", "updateOne", "updateMany", "deleteOne", "deleteMany", "aggregate"];

/// The action that a path means. What stands before "/endpoint" was the name of an app, and means nothing here.
pub fn action(path: &str) -> Option<&str> {
    let (_, at) = path.split_once("/endpoint/data/")?;
    let (version, name) = at.split_once("/action/")?;
    matches!(version, "v1" | "beta").then_some(name)
}
/// An answer; `json`: in plain JSON, where ids and dates are text.
pub fn write(json: bool, d: Vec<u8>) -> Answer {
    let mut body = vec![];
    let done = if json { ejson::write_plain(&d, &mut body) } else { ejson::write_exact(&d, &mut body) };
    match done {
        Ok(()) => Answer { code: "200 OK", kind: if json { "application/json" } else { EJSON }, more: "Cache-Control: no-store\r\n".into(), body },
        Err(e) => refuse("500 Internal Server Error", e.code, &format!("The action ran, but its result can't be written as JSON: {}", e.msg)),
    }
}
/// An error in the form that the Data API had.
pub fn refuse(status: &'static str, code: i32, why: &str) -> Answer {
    let name = match status {
        s if s.starts_with("401") => "InvalidSession".into(),
        _ if code == PARSE => "InvalidParameter".into(),
        _ => crate::base::err::code_text(code).to_string(),
    };
    let d = doc(|o| {
        o.str("error", why);
        o.str("error_code", &name);
        o.str("link", "");
    });
    let mut body = vec![];
    let _ = ejson::write_document(&d, &mut body);
    Answer { code: status, kind: "application/json", more: "Cache-Control: no-store\r\n".into(), body }
}
/// The fields that an action takes, and of which types. The first are needed.
type Fields = &'static [(&'static str, &'static [u8])];
fn fields_of(name: &str) -> Fields {
    match name {
        "findOne" => &[("filter", &[DOC]), ("projection", &[DOC]), ("sort", &[DOC])],
        "find" => &[("filter", &[DOC]), ("projection", &[DOC]), ("sort", &[DOC]), ("limit", &[I32, I64, DOUBLE]), ("skip", &[I32, I64, DOUBLE])],
        "insertOne" => &[("document", &[DOC])],
        "insertMany" => &[("documents", &[ARRAY])],
        "updateOne" | "updateMany" => &[("filter", &[DOC]), ("update", &[DOC, ARRAY]), ("upsert", &[BOOL])],
        "aggregate" => &[("pipeline", &[ARRAY])],
        _ => &[("filter", &[DOC])],
    }
}
/// Is all there that the action needs, and nothing that it doesn't know?
fn check(name: &str, d: &[u8]) -> Result<(), No> {
    let fields = fields_of(name);
    for e in iter(d) {
        let known = match e.key {
            b"dataSource" | b"database" | b"collection" => e.t == STR,
            k => fields.iter().any(|(n, t)| n.as_bytes() == k && t.contains(&e.t)),
        };
        if !known {
            return Err(No::bad(format!(
                "The field \"{}\" is unknown, or has the wrong type. {name} takes: database, collection, {}.",
                String::from_utf8_lossy(e.key),
                fields.iter().map(|f| f.0).collect::<Vec<_>>().join(", ")
            )));
        }
    }
    // a find without a filter found everything. To delete or change everything, say so.
    let optional = |n: &str| name.starts_with("find") && n == "filter" || matches!(n, "projection" | "sort" | "limit" | "skip" | "upsert");
    if let Some(n) = ["database", "collection"].into_iter().chain(fields.iter().map(|f| f.0)).find(|n| !optional(n) && get(d, n.as_bytes()).is_none()) {
        return Err(No::bad(format!("\"{n}\" is missing.")));
    }
    if let Some(u) = get(d, b"update").filter(|u| u.t == DOC)
        && iter(u.v).next().is_none_or(|e| !e.key.starts_with(b"$"))
    {
        return Err(No::bad("The update has to begin with an operator such as $set."));
    }
    Ok(())
}
/// The documents to insert. Those without an _id get one, and `ids` gets all of them.
fn put_documents(d: &[u8], ids: &mut Vec<V>, o: &mut Vec<u8>) {
    let list = o.begin_el(ARRAY, b"documents");
    let all: Vec<El> = get(d, b"document").into_iter().chain(get(d, b"documents").into_iter().flat_map(|l| iter(l.v))).collect();
    for (i, x) in all.iter().enumerate() {
        let id = (x.t == DOC).then(|| get(x.v, b"_id").map_or_else(|| V::new(OID, &crate::types::bson::new_oid()), |e| V::new(e.t, e.v))).unwrap_or(V::null()).owned();
        if x.t != DOC || get(x.v, b"_id").is_some() {
            o.raw(x.t, &idx(i), x.v);
        } else {
            let at = o.begin_el(DOC, &idx(i));
            o.raw(id.t, b"_id", &id.b);
            iter(x.v).for_each(|e| o.el(&e));
            o.end(at);
        }
        ids.push(id);
    }
    o.end(list);
}
/// The command that an action becomes. `ids`: gets those of what it inserts.
fn command(name: &str, d: &[u8], ids: &mut Vec<V>) -> Vec<u8> {
    let coll = opt_str(d, "collection").unwrap_or("");
    doc(|o| {
        let copy = |o: &mut Vec<u8>, names: &[&str]| names.iter().filter_map(|n| get(d, n.as_bytes())).for_each(|e| o.el(&e));
        // a list with one statement
        let one = |o: &mut Vec<u8>, name: &str, f: &dyn Fn(&mut Vec<u8>)| {
            let list = o.begin_el(ARRAY, name.as_bytes());
            let at = o.begin_el(DOC, b"0");
            o.raw(DOC, b"q", get(d, b"filter").map_or(EMPTY, |e| e.v));
            f(o);
            o.end(at);
            o.end(list);
        };
        match name {
            "findOne" | "find" => {
                o.str("find", coll);
                copy(o, &["filter", "projection", "sort", "limit", "skip"]);
                if name == "findOne" {
                    o.i32("limit", 1);
                }
                o.i32("batchSize", i32::MAX);
            }
            "aggregate" => {
                o.str("aggregate", coll);
                copy(o, &["pipeline"]);
                o.doc("cursor", &doc(|o| o.i32("batchSize", i32::MAX)));
            }
            "insertOne" | "insertMany" => {
                o.str("insert", coll);
                put_documents(d, ids, o);
            }
            "updateOne" | "updateMany" => {
                o.str("update", coll);
                one(o, "updates", &|o| {
                    if let Some(u) = get(d, b"update") {
                        o.raw(u.t, b"u", u.v);
                    }
                    o.bool("multi", name == "updateMany");
                    copy(o, &["upsert"]);
                });
            }
            _ => {
                o.str("delete", coll);
                one(o, "deletes", &|o| o.i32("limit", (name == "deleteOne") as i32));
            }
        }
        o.str("$db", opt_str(d, "database").unwrap_or(""));
    })
}
/// What the action gives back, from the reply `r` to its command.
fn result(name: &str, r: &[u8], ids: Vec<V>) -> Vec<u8> {
    let batch = get_path(r, b"cursor.firstBatch");
    let count = |k: &str| opt_int(r, k, 0);
    doc(|o| match name {
        "findOne" => {
            let x = batch.and_then(|b| iter(b.v).next());
            o.raw(x.as_ref().map_or(NULL, |x| x.t), b"document", x.as_ref().map_or(&[], |x| x.v));
        }
        "find" | "aggregate" => o.raw(ARRAY, b"documents", batch.map_or(EMPTY, |b| b.v)),
        "insertOne" => o.raw(ids[0].t, b"insertedId", &ids[0].b),
        "insertMany" => o.raw(ARRAY, b"insertedIds", &V::array(ids).b),
        "updateOne" | "updateMany" => {
            let new = get(r, b"upserted").and_then(|l| iter(l.v).next()).and_then(|u| get(u.v, b"_id"));
            o.int("matchedCount", count("n") - new.is_some() as i64);
            o.int("modifiedCount", count("nModified"));
            if let Some(id) = new {
                o.raw(id.t, b"upsertedId", id.v);
            }
        }
        _ => o.int("deletedCount", count("n")),
    })
}
/// The result of an action, and whether it is to be plain JSON.
pub(super) fn answer(c: &Caller, run: &mut Runner, d: &[u8]) -> Result<(bool, Vec<u8>), No> {
    let name = action(&c.r.path).filter(|n| ACTIONS.contains(n)).ok_or_else(|| No::new("404 Not Found", COMMAND_NOT_FOUND, format!("There is no such action. There are: {}.", ACTIONS.join(", "))))?;
    check(name, d)?;
    let mut ids = vec![];
    let r = run.run(&command(name, d, &mut ids))?;
    let first = get(&r, b"writeErrors").and_then(|l| iter(l.v).next()).filter(|e| e.t == DOC);
    if failed(&r) || first.is_some() {
        let e = first.map_or(&r[..], |e| e.v);
        let code = opt_int(e, "code", 0) as i32;
        return Err(No::new(if code == UNAUTHORIZED { "403 Forbidden" } else { BAD }, if code == PARSE { BAD_VALUE } else { code }, opt_str(e, "errmsg").unwrap_or("The action failed.")));
    }
    if let Some(id) = get_path(&r, b"cursor.id").filter(|i| i.as_i64().unwrap_or(0) != 0) {
        let _ = run.run(&doc(|o| {
            o.str("killCursors", opt_str(d, "collection").unwrap_or(""));
            o.raw(ARRAY, b"cursors", &V::array([V::new(id.t, id.v)]).b);
            o.str("$db", opt_str(d, "database").unwrap_or(""));
        }));
        return Err(No::new(BAD, BSON_OBJECT_TOO_LARGE, "The result has more than 16 MB. Ask for less, with limit and skip."));
    }
    Ok((!c.r.accept.contains(EJSON), result(name, &r, ids)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths() {
        assert_eq!(action("/app/data-abc/endpoint/data/v1/action/findOne"), Some("findOne"));
        assert_eq!(action("/endpoint/data/beta/action/x"), Some("x"));
        assert!(["/v1/command", "/app/x/endpoint/data/v2/action/find", "/app/x/endpoint/data/v1/find"].iter().all(|p| action(p).is_none()));
    }
}

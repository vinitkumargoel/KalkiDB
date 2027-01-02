//! What agents change, and the trail of it. An agent's change is first written down in "admin.agentWrites", and then made at once or after
//! a person has approved it. "admin.agentChanges" keeps each changed document as it was before and after. Nobody can change either of the two
//! through the database, administrators included: see commands/trail.rs and Cx::may.
mod make;
mod review;
mod trail;

pub use review::manage;
#[cfg(not(feature = "embed"))]
pub use trail::keep_days;

use super::tools::{Call, guard, index_name, quoted_data, short, words};
use super::{Agent, Mode};
use crate::base::clock::dated;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::commands::cmd::Server;
use crate::commands::trail::WRITES;
use crate::types::bson::*;
use make::{Change, Made, end, make};
use std::time::{Duration, Instant};
use trail::{MAX_DOC, add, array, boot, list, stage, text, tidy};

/// How many changes of one agent can wait for a person.
const MOST_WAITING: i64 = 20;
/// What an agent can do to data. The order is that of Access::acts.
pub const ACTS: [&str; 5] = ["insert", "update", "delete", "create", "drop"];

/// Does something with an agent for a person, and writes that down. `settings`: also what it may do from now on.
pub(super) fn managed(srv: &Server, a: &Agent, by: &str, what: &str, settings: bool, f: impl FnOnce() -> Res<()>) -> Res<()> {
    let id = hex(&random_bytes::<8>());
    let e = doc(|o| {
        o.str("_id", &id);
        o.date("at", dated());
        o.str("agent", &a.key.id);
        o.str("label", &a.key.label);
        o.str("act", what);
        o.str("by", by);
        if settings {
            o.str("asked", &text(&doc(|o| a.put_settings(o))));
        }
        o.str("state", "running");
        o.date("began", dated());
        o.str("boot", boot());
    });
    add(srv, WRITES, vec![e])?;
    let r = f();
    end(srv, &id, &Made { why: r.as_ref().err().map(|e| Err { code: e.code, msg: e.msg.clone(), extra: vec![] }), ..Made::default() })?;
    r
}

// ---- what an agent wants ----

/// A change that has been checked and can be made.
struct Plan {
    /// Its place in ACTS.
    kind: usize,
    act: &'static str,
    db: String,
    coll: String,
    /// What to do, for `make`.
    run: Vec<u8>,
    /// The same for people, as JSON.
    asked: String,
    /// How many documents it is about.
    count: i64,
    /// Some of them, as JSON.
    sample: Vec<String>,
    /// What is changed, as `target` has it.
    on: Vec<u8>,
}
/// Which collection or view has this name, and which index: another one may have it when a person approves something.
pub(super) fn target(srv: &Server, db: &str, coll: &str, index: Option<&str>) -> Res<Vec<u8>> {
    let Some(found) = srv.db.any(&format!("{db}.{coll}"))? else { return Ok(EMPTY.to_vec()) };
    let spec = index.map(|name| found.look().map(|d| d.idx.iter().find(|i| i.def.name == name).map_or(EMPTY.to_vec(), |i| i.def.to_doc()))).transpose()?;
    Ok(doc(|o| {
        match &found.options().view {
            Some(v) => o.doc("view", &doc(|o| {
                o.str("on", &v.on);
                o.raw(ARRAY, b"pipeline", &v.pipeline);
            })),
            None => crate::storage::oplog::uuid(o, "uuid", &found.uuid),
        }
        if let (Some(name), Some(spec)) = (index, &spec) {
            o.str("index", name);
            o.doc("spec", spec);
        }
    }))
}
/// Where the agent wants to change something, and whether it has to ask.
fn place(c: &mut Call, kind: usize) -> Res<(String, String, Mode)> {
    let (db, coll, hide) = c.collection()?;
    let mode = c.agent.may_change(&db, &coll, kind);
    if mode == Mode::Off {
        let why = if hide.is_empty() { "The person who runs the database can allow it" } else { "It has fields that are hidden from you" };
        return err(UNAUTHORIZED, format!("You may not {} in {db}.{coll}. {why}", ["add documents", "change documents", "delete documents", "create anything", "drop anything"][kind]));
    }
    Ok((db, coll, mode))
}
/// The collection has to be there, and be one that can be written to.
fn there(c: &Call, db: &str, coll: &str) -> Res<[u8; 16]> {
    match c.srv.db.any(&format!("{db}.{coll}"))? {
        None => err(NS_NOT_FOUND, format!("There is no collection {db}.{coll}")),
        Some(x) if x.is_view() => bad(format!("{db}.{coll} is a view, which can't be changed")),
        Some(x) => Ok(x.uuid),
    }
}
/// The _ids of what a filter finds, if they are not too many.
fn found(c: &mut Call, db: &str, coll: &str, filter: &[u8]) -> Res<(Vec<V<'static>>, Vec<String>)> {
    if is_empty(filter) {
        return bad("filter can't be empty: say which documents are meant");
    }
    words(filter, false)?;
    if tells_who(filter) {
        // what is changed in the end would tell the agent about whoever approves it
        return bad("$$USER_ROLES can't be used to say which documents are meant");
    }
    let most = c.agent.writes();
    let stages = [doc(|o| o.doc("$match", filter)), doc(|o| o.i64("$limit", most + 1)), stage("$project", |o| o.i32("_id", 1))];
    guard(c, db, coll, &stages)?;
    let ids: Vec<V> = c.documents(db, Some(coll), &stages, most + 2)?.iter().filter_map(|d| get(d, b"_id").map(|i| V::of(i).owned())).collect();
    if ids.len() as i64 > most {
        return err(UNAUTHORIZED, format!("This filter finds more than {most} documents, which is the most that you may change with one call. Change them in smaller groups"));
    }
    let first = [stage("$match", |o| o.doc("_id", &doc(|o| o.raw(ARRAY, b"$in", &V::array(ids.iter().take(3).cloned()).b)))), doc(|o| o.i32("$limit", 3))];
    let sample = c.documents(db, Some(coll), &first, 4)?.iter().map(|d| short(&text(d), 2000)).collect();
    Ok((ids, sample))
}
pub fn insert(c: &mut Call) -> Res<String> {
    let (db, coll, mode) = place(c, 0)?;
    there(c, &db, &coll)?;
    let Some(all) = c.value("documents", ARRAY)? else { return bad("documents are needed") };
    let mut docs = vec![];
    for e in iter(&all) {
        if e.t != DOC {
            return bad("Each of the documents has to be an object");
        }
        docs.push(doc(|o| {
            // it gets its _id here, so that the trail knows it
            match get(e.v, b"_id") {
                Some(i) => o.el(&i),
                None => o.raw(OID, b"_id", &new_oid()),
            }
            iter(e.v).filter(|x| x.key != b"_id").for_each(|x| o.el(&x));
        }));
    }
    if docs.is_empty() || docs.len() as i64 > c.agent.writes() {
        return bad(format!("Give 1 to {} documents", c.agent.writes()));
    }
    let asked = format!("{{\"documents\":[{}]}}", docs.iter().map(|d| text(d)).collect::<Vec<_>>().join(","));
    let count = docs.len() as i64;
    settle(c, mode, Plan { kind: 0, act: "insert", db, coll, run: doc(|o| o.raw(ARRAY, b"docs", &array(docs))), asked, count, sample: vec![], on: EMPTY.to_vec() })
}
pub fn update(c: &mut Call) -> Res<String> {
    let (db, coll, mode) = place(c, 1)?;
    there(c, &db, &coll)?;
    let Some(filter) = c.value("filter", DOC)? else { return bad("filter is needed") };
    let list = c.is_list("update");
    let t = if list { ARRAY } else { DOC };
    let Some(change) = c.value("update", t)? else { return bad("update is needed") };
    let known = |e: El| e.t == DOC && iter(e.v).count() == 1 && iter(e.v).all(|s| matches!(s.key, b"$set" | b"$addFields" | b"$unset" | b"$project" | b"$replaceRoot" | b"$replaceWith"));
    if is_empty(&change) || !if list { iter(&change).all(known) } else { iter(&change).all(|e| e.key.starts_with(b"$")) } {
        return bad("update has to be made of operators such as {\"$set\": {...}}, or be a list of the stages $set, $unset and $replaceWith");
    }
    words(&change, false)?;
    if list && tells_who(&change) {
        // it would be the user and the roles of whoever approves it, for the agent to read
        return bad("$$USER_ROLES can't be used in a change");
    }
    let (ids, sample) = found(c, &db, &coll, &filter)?;
    let asked = text(&doc(|o| {
        o.doc("filter", &filter);
        o.raw(t, b"update", &change);
    }));
    let count = ids.len() as i64;
    let run = doc(|o| {
        o.doc("filter", &filter);
        o.raw(t, b"update", &change);
        o.raw(ARRAY, b"ids", &V::array(ids).b);
    });
    settle(c, mode, Plan { kind: 1, act: "update", db, coll, run, asked, count, sample, on: EMPTY.to_vec() })
}
/// Does a list of stages or a filter ask who runs it?
fn tells_who(v: &[u8]) -> bool {
    iter(v).any(|e| e.key == b"$$USER_ROLES" || e.as_str().is_some_and(|s| s == "$$USER_ROLES" || s.starts_with("$$USER_ROLES.")) || matches!(e.t, DOC | ARRAY) && tells_who(e.v))
}
pub fn delete(c: &mut Call) -> Res<String> {
    let (db, coll, mode) = place(c, 2)?;
    there(c, &db, &coll)?;
    let Some(filter) = c.value("filter", DOC)? else { return bad("filter is needed") };
    let (ids, sample) = found(c, &db, &coll, &filter)?;
    let count = ids.len() as i64;
    let asked = text(&doc(|o| o.doc("filter", &filter)));
    let run = doc(|o| {
        o.doc("filter", &filter);
        o.raw(ARRAY, b"ids", &V::array(ids).b);
    });
    settle(c, mode, Plan { kind: 2, act: "delete", db, coll, run, asked, count, sample, on: EMPTY.to_vec() })
}
/// A plan that is one command.
fn command(kind: usize, act: &'static str, db: String, coll: String, asked: &[u8], count: i64, f: impl FnOnce(&mut Vec<u8>)) -> Plan {
    let run = doc(|o| {
        o.doc(
            "command",
            &doc(|o| {
                f(o);
                o.str("$db", &db);
            }),
        )
    });
    Plan { kind, act, db, coll, run, asked: text(asked), count, sample: vec![], on: EMPTY.to_vec() }
}
pub fn create_collection(c: &mut Call) -> Res<String> {
    let (db, coll, mode) = place(c, 3)?;
    if coll.is_empty() || coll.starts_with('.') || coll.contains('$') || coll.len() > 190 {
        return bad("This is no name for a collection");
    }
    if c.srv.db.any(&format!("{db}.{coll}"))?.is_some() {
        return bad(format!("{db}.{coll} is there already"));
    }
    let name = coll.clone();
    settle(c, mode, command(3, "create collection", db, coll, EMPTY, 0, |o| o.str("create", &name)))
}
pub fn create_index(c: &mut Call) -> Res<String> {
    let (db, coll, mode) = place(c, 3)?;
    there(c, &db, &coll)?;
    let Some(key) = c.value("keys", DOC)?.filter(|k| !is_empty(k)) else { return bad("keys are needed") };
    let name = c.text("name")?.map_or_else(|| index_name(&key), str::to_string);
    let [unique, sparse] = ["unique", "sparse"].map(|k| c.arg(k).is_some_and(|e| e.truthy()));
    let index = doc(|o| {
        o.doc("key", &key);
        o.str("name", &name);
        for (k, on) in [("unique", unique), ("sparse", sparse)] {
            if on {
                o.bool(k, true);
            }
        }
    });
    let to = coll.clone();
    settle(
        c,
        mode,
        command(3, "create index", db, coll, &index.clone(), 0, |o| {
            o.str("createIndexes", &to);
            o.raw(ARRAY, b"indexes", &array([index]));
        }),
    )
}
pub fn drop_any(c: &mut Call) -> Res<String> {
    let (db, coll, mode) = place(c, 4)?;
    let to = coll.clone();
    let Some(found) = c.srv.db.any(&format!("{db}.{coll}"))? else { return err(NS_NOT_FOUND, format!("There is no collection {db}.{coll}")) };
    if let Some(index) = c.text("index")?.map(str::to_string) {
        if index == "_id_" || !found.look()?.idx.iter().any(|i| i.def.name == index) {
            return bad(format!("{db}.{coll} has no index \"{index}\" that can be dropped"));
        }
        let asked = doc(|o| o.str("index", &index));
        return settle(
            c,
            mode,
            command(4, "drop index", db, coll, &asked, 0, |o| {
                o.str("dropIndexes", &to);
                o.str("index", &index);
            }),
        );
    }
    let (count, uuid) = (if found.is_view() { 0 } else { found.look()?.ids.count as i64 }, (!found.is_view()).then_some(found.uuid));
    drop(found);
    settle(
        c,
        mode,
        command(4, "drop collection", db, coll, EMPTY, count, |o| {
            o.str("drop", &to);
            // another one that has the name by then stays
            if let Some(u) = uuid {
                crate::storage::oplog::uuid(o, "collectionUUID", &u);
            }
        }),
    )
}

// ---- now or later ----

impl Plan {
    /// What the trail says of it.
    fn entry(&self, c: &Call, id: &str, waits: bool) -> Vec<u8> {
        doc(|o| {
            o.str("_id", id);
            o.date("at", dated());
            o.str("agent", &c.agent.key.id);
            o.str("label", &c.agent.key.label);
            o.str("keyMark", &c.agent.key.mark());
            o.str("client", &c.client);
            o.str("from", &c.from);
            o.i32("kind", self.kind as i32);
            o.str("act", self.act);
            o.str("db", &self.db);
            o.str("coll", &self.coll);
            o.str("asked", &self.asked);
            o.i64("count", self.count);
            o.raw(ARRAY, b"sample", &V::array(self.sample.iter().map(|s| V::str(s))).b);
            o.raw(BIN, b"run", &[&(self.run.len() as u32).to_le_bytes()[..], &[0], &self.run].concat());
            o.str("state", if waits { "waiting" } else { "running" });
            o.str("boot", boot());
            o.date("began", dated());
            o.bool("approval", waits);
        })
    }
}
/// What a change in the trail was about when it was asked for.
fn target_of(d: &[u8]) -> Vec<u8> {
    get(d, b"run").filter(|r| r.t == BIN).map_or(vec![], |r| opt_doc(&r.v[5..], "on").to_vec())
}
/// The number of the same change, if it waits for a person already. An error if too many do.
fn waits_already(c: &Call, p: &Plan) -> Res<Option<String>> {
    let mine = doc(|o| {
        o.str("agent", &c.agent.key.id);
        o.str("state", "waiting");
    });
    let all = list(c.srv, WRITES, &mine, &["sample"], &doc(|o| o.i32("at", 1)), 0, MOST_WAITING)?;
    let same = |d: &&Vec<u8>| [("act", p.act), ("db", &p.db), ("coll", &p.coll)].iter().all(|(k, v)| opt_str(d, k) == Some(v)) && p.kind > 0 && opt_str(d, "asked") == Some(&p.asked) && target_of(d) == p.on;
    if let Some(d) = all.iter().find(same) {
        return Ok(Some(opt_str(d, "_id").unwrap_or("").into()));
    }
    if all.len() as i64 >= MOST_WAITING {
        return err(UNAUTHORIZED, format!("{MOST_WAITING} of your changes are waiting for approval already. Wait until a person has decided about them"));
    }
    Ok(None)
}
/// Makes the change, or leaves it to a person.
fn settle(c: &mut Call, mode: Mode, mut p: Plan) -> Res<String> {
    if p.count == 0 && matches!(p.kind, 1 | 2) {
        return Ok("The filter finds no document, so nothing was changed.".into());
    }
    let srv = c.srv;
    if p.act != "create collection" {
        let index = opt_str(opt_doc(&p.run, "command"), "index").map(str::to_string);
        p.on = target(srv, &p.db, &p.coll, index.as_deref())?;
        p.run = doc(|o| {
            iter(&p.run).for_each(|e| o.el(&e));
            o.doc("on", &p.on);
        });
    }
    tidy(srv)?;
    let id = hex(&random_bytes::<8>());
    let waits = mode == Mode::Ask;
    if waits && let Some(first) = waits_already(c, &p)? {
        return Ok(waiting(&first));
    }
    let entry = p.entry(c, &id, waits);
    if entry.len() > 2 * MAX_DOC {
        return bad("This is too large for one change. Make several smaller ones");
    }
    // whatever is made has been written down before
    add(srv, WRITES, vec![entry])?;
    c.write = Some(id.clone());
    if waits {
        c.asks = true;
        return Ok(waiting(&id));
    }
    let step = Duration::from_secs(c.agent.seconds() as u64);
    let until = Instant::now() + step;
    let (r, ended) = make(srv, &mut c.sess, &Change { id: &id, db: &p.db, coll: &p.coll, act: p.act, run: &p.run, until: Some(until), step });
    c.docs = r.done as usize;
    match r.trouble(ended) {
        None => Ok(said(p.act, &r)),
        Some(e) => {
            c.refusal = Some(r.why.as_ref().map_or_else(|| e.msg.clone(), |why| why.msg.clone()));
            err(if e.code == UNAUTHORIZED { UNAUTHORIZED } else { INTERNAL_ERROR }, e.msg)
        }
    }
}
fn waiting(id: &str) -> String {
    format!(
        "Nothing has been changed yet: a person has to approve this in the dashboard, on the page Agents. Its number is {id}. Tell the person you work for, and use check_approval with this number later. Don't send the change again."
    )
}
fn said(act: &str, r: &Made) -> String {
    let many = |n: i64| if n == 1 { "1 document was".to_string() } else { format!("{n} documents were") };
    let mut s = match act {
        "insert" => format!("{} added.", many(r.done)),
        "update" => format!("{} changed.", many(r.done)),
        "delete" => format!("{} deleted.", many(r.done)),
        _ => format!("Done: {act}."),
    };
    if r.skipped > 0 {
        s += &format!(" {} left as they were, because they no longer fit the filter, had these values already, or others kept changing them.", many(r.skipped));
    }
    s
}
/// Tells an agent what has become of a change.
pub fn check_approval(c: &mut Call) -> Res<String> {
    let Some(id) = c.text("number")?.map(str::to_string) else { return bad("number is needed") };
    tidy(c.srv)?;
    let q = doc(|o| {
        o.str("_id", &id);
        o.str("agent", &c.agent.key.id);
    });
    let all = list(c.srv, WRITES, &q, &["run", "asked", "sample"], EMPTY, 0, 1)?;
    let Some(d) = all.first() else { return bad("None of your changes has this number") };
    let why = opt_str(d, "why").unwrap_or("");
    let m = Made { done: opt_int(d, "done", 0), skipped: opt_int(d, "skipped", 0), why: None, unsure: false };
    Ok(match opt_str(d, "state").unwrap_or("") {
        "waiting" => "Still waiting for a person. Nothing has been changed yet.".into(),
        "running" => "Approved. The change is being made now.".into(),
        "done" => format!("Approved. {}", said(opt_str(d, "act").unwrap_or(""), &m)),
        "refused" if why.is_empty() => "Refused by a person. Nothing was changed. Don't ask for the same again.".into(),
        "refused" => quoted_data("Refused by a person. Nothing was changed. Don't ask for the same again. The reason:", why.as_bytes(), ""),
        "expired" => "Nobody has decided in 24 hours, so this was given up. Nothing was changed.".into(),
        "interrupted" if why == trail::UNTOUCHED => "The server stopped before this was begun. Nothing was changed.".into(),
        "interrupted" => "The server stopped while this change was being made, so some of it may be done. Read the documents to see.".into(),
        // (what the database says of an error can hold values of documents)
        _ => quoted_data(&format!("Approved, but it failed after {} document(s). The error:", m.done), why.as_bytes(), ""),
    })
}

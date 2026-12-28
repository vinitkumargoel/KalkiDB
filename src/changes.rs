//! What agents change, and the trail of it. An agent's change is first written down in "admin.agentWrites", and then made at once or after
//! a person has approved it. "admin.agentChanges" keeps each changed document as it was before and after. Nobody can change either of the two
//! through the database, administrators included: see Cx::may. Both are copied to the other members like any collection.
use crate::agents::{self, Agent, Mode, ask};
use crate::bson::*;
use crate::cmd::{Cx, Server, Session};
use crate::err::*;
use crate::exec::now_ms;
use crate::oplog::doc;
use crate::rights::On;
use crate::tools::{self, Call, index_name, json, quoted_data, short};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering::*};
use std::time::{Duration, Instant};

const WRITES: &str = "agentWrites";
const CHANGES: &str = "agentChanges";
/// How long a person has to approve something, and how many things of one agent can wait.
const WAITS: i64 = 24 * 3600 * 1000;
const MOST_WAITING: i64 = 20;
/// A changed document is kept twice in one entry, which must not outgrow what a document can be.
const MAX_DOC: usize = 7 << 20;
/// Documents that are read and changed together.
const CHUNK: usize = 50;
const HOUR: i64 = 3600 * 1000;
/// When entries that are too old were last looked for.
static CLEANED: AtomicI64 = AtomicI64::new(0);
/// How many days the trail goes back. 0: to its beginning.
pub static DAYS: AtomicI64 = AtomicI64::new(365);

/// Is this one of the collections that hold the trail?
pub fn is_trail(db: &str, coll: &str) -> bool {
    db == "admin" && matches!(coll, WRITES | CHANGES)
}
/// What an agent can do to data. The order is that of Access::acts.
pub const ACTS: [&str; 5] = ["insert", "update", "delete", "create", "drop"];

/// Tells this run of the server from the ones before.
fn boot() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| crate::hash::hex(&random_bytes::<8>()))
}
fn stage(k: &str, f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    doc(|o| o.doc(k, &doc(f)))
}
fn array(all: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    V::array(all.into_iter().map(|d| V::own(DOC, d))).b.into_owned()
}

// ---- the trail ----

/// Runs a command on the trail, as the server itself.
fn trail(srv: &Server, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    let r = ask(
        srv,
        &mut agents::own(srv),
        &doc(|o| {
            f(o);
            o.str("$db", "admin");
        }),
    );
    let r = r.map_err(|e| if e.code == NOT_PRIMARY { Err { msg: "This member of the replica set only copies. Connect to the primary to change something.".into(), ..e } } else { e })?;
    match write_error(&r) {
        Some(e) => Err(e),
        None => Ok(r),
    }
}
fn write_error(r: &[u8]) -> Option<Err> {
    let e = get(r, b"writeErrors").and_then(|e| e.items().next()).or(get(r, b"writeConcernError"))?;
    Some(Err { code: opt_int(e.v, "code", 1) as i32, msg: opt_str(e.v, "errmsg").unwrap_or("").into(), extra: vec![] })
}
/// `without`: fields that are not needed.
fn list(srv: &Server, coll: &str, filter: &[u8], without: &[&str], sort: &[u8], skip: i64, most: i64) -> Res<Vec<Vec<u8>>> {
    if srv.db.any(&format!("admin.{coll}"))?.is_none() {
        return Ok(vec![]);
    }
    let (mut all, mut id): (Vec<Vec<u8>>, i64) = (vec![], 0);
    loop {
        let r = trail(srv, |o| {
            if id == 0 {
                o.str("find", coll);
                o.doc("filter", filter);
                o.doc("projection", &doc(|o| without.iter().for_each(|k| o.i32(k, 0))));
                o.doc("sort", sort);
                o.i64("skip", skip);
                o.i64("limit", most);
                o.i64("batchSize", most + 1);
                o.doc("$readPreference", &doc(|o| o.str("mode", "secondaryPreferred")));
            } else {
                o.i64("getMore", id);
                o.str("collection", coll);
            }
        })?;
        let c = opt_doc(&r, "cursor");
        all.extend(iter(c).filter(|e| matches!(e.key, b"firstBatch" | b"nextBatch")).flat_map(|b| b.items().map(|d| d.v.to_vec()).collect::<Vec<_>>()));
        id = opt_int(c, "id", 0);
        if id == 0 {
            return Ok(all);
        }
    }
}
fn add(srv: &Server, coll: &str, all: Vec<Vec<u8>>) -> Res<()> {
    if srv.db.any(&format!("admin.{coll}"))?.is_none() {
        let keys: &[&[&str]] = if coll == WRITES { &[&["at"], &["agent", "at"], &["state", "at"]] } else { &[&["at"], &["write", "n"]] };
        trail(srv, |o| {
            o.str("createIndexes", coll);
            let index = |k: &&[&str]| {
                doc(|o| {
                    o.doc("key", &doc(|o| k.iter().for_each(|k| o.i32(k, 1))));
                    o.str("name", &k.join("_"));
                })
            };
            o.raw(ARRAY, b"indexes", &array(keys.iter().map(index)));
        })?;
    }
    let mut rest = all.into_iter().peekable();
    while rest.peek().is_some() {
        let (mut some, mut size) = (vec![], 0);
        while let Some(d) = rest.next_if(|d| some.is_empty() || size + d.len() < 2 * MAX_DOC) {
            size += d.len();
            some.push(d);
        }
        trail(srv, |o| {
            o.str("insert", coll);
            o.raw(ARRAY, b"documents", &array(some));
        })?;
    }
    Ok(())
}
/// Changes entries. How many were found.
fn set(srv: &Server, coll: &str, filter: &[u8], f: impl FnOnce(&mut Vec<u8>)) -> Res<i64> {
    if srv.db.any(&format!("admin.{coll}"))?.is_none() {
        return Ok(0);
    }
    let one = doc(|o| {
        o.doc("q", filter);
        o.doc("u", &stage("$set", f));
        o.bool("multi", true);
    });
    let r = trail(srv, |o| {
        o.str("update", coll);
        o.raw(ARRAY, b"updates", &array([one]));
    })?;
    Ok(opt_int(&r, "n", 0))
}
fn remove(srv: &Server, coll: &str, filter: &[u8]) -> Res<()> {
    let one = doc(|o| {
        o.doc("q", filter);
        o.i32("limit", 0);
    });
    trail(srv, |o| {
        o.str("delete", coll);
        o.raw(ARRAY, b"deletes", &array([one]));
    })
    .map(|_| ())
}
/// Ends what nobody has decided in time and what a stop of the server has interrupted, and forgets what is too old.
fn tidy(srv: &Server) -> Res<()> {
    // (only the primary of a replica set can, and it does this for all)
    if srv.repl.as_ref().is_some_and(|r| !r.primary()) || srv.db.any(&format!("admin.{WRITES}"))?.is_none() {
        return Ok(());
    }
    let now = now_ms();
    let open = doc(|o| o.doc("state", &doc(|o| o.raw(ARRAY, b"$in", &V::array(["waiting", "running"].map(V::str)).b))));
    for d in list(srv, WRITES, &open, &["run", "asked", "sample"], EMPTY, 0, 10_000)? {
        let time = |k: &str| get(&d, k.as_bytes()).filter(|e| e.t == DATE).map_or(0, |e| e.millis());
        let state = opt_str(&d, "state").unwrap_or("");
        let to = match state {
            "waiting" if time("at") <= now - WAITS => "expired",
            // (one of this run may have lost its end with the place as primary)
            "running" if opt_str(&d, "boot") != Some(boot()) || time("began") <= now - HOUR => "interrupted",
            _ => continue,
        };
        // only if nobody has decided meanwhile
        let same = doc(|o| {
            o.str("_id", opt_str(&d, "_id").unwrap_or(""));
            o.str("state", state);
        });
        set(srv, WRITES, &same, |o| {
            o.str("state", to);
            if to == "interrupted" {
                o.str("why", "The server stopped in the middle of this, so it may have been done in part.");
            }
        })?;
    }
    let days = DAYS.load(Relaxed);
    if days > 0 && now - CLEANED.load(Relaxed) >= HOUR {
        CLEANED.store(now, Relaxed);
        let old = doc(|o| o.doc("at", &doc(|o| o.date("$lt", now - days * 86_400_000))));
        remove(srv, CHANGES, &old).and(remove(srv, WRITES, &old))?;
    }
    Ok(())
}
/// Does something with an agent for a person, and writes that down. `settings`: also what it may do from now on.
pub fn managed(srv: &Server, a: &Agent, by: &str, what: &str, settings: bool, f: impl FnOnce() -> Res<()>) -> Res<()> {
    let id = crate::hash::hex(&random_bytes::<8>());
    let e = doc(|o| {
        o.str("_id", &id);
        o.date("at", now_ms());
        o.str("agent", &a.id);
        o.str("label", &a.label);
        o.str("act", what);
        o.str("by", by);
        if settings {
            o.str("asked", &text(&doc(|o| a.put_settings(o))));
        }
        o.str("state", "running");
        o.date("began", now_ms());
        o.str("boot", boot());
    });
    add(srv, WRITES, vec![e])?;
    let r = f();
    end(srv, &id, &Made { why: r.as_ref().err().map(|e| Err { code: e.code, msg: e.msg.clone(), extra: vec![] }), ..Made::default() })?;
    r
}
fn text(d: &[u8]) -> String {
    json(d).map_or(String::new(), |j| String::from_utf8_lossy(&j).into_owned())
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
}
/// Where the agent wants to change something, and whether it has to ask.
fn place(c: &mut Call, kind: usize) -> Res<(String, String, Mode)> {
    let (db, coll, hide) = c.collection()?;
    let mode = c.agent.may_change(&db, &coll, kind);
    if mode == Mode::Off {
        let why = if hide.is_empty() { "The person who runs the database can allow it" } else { "It has fields that are hidden from you" };
        return err(13, format!("You may not {} in {db}.{coll}. {why}", ["add documents", "change documents", "delete documents", "create anything", "drop anything"][kind]));
    }
    Ok((db, coll, mode))
}
/// The collection has to be there, and be one that can be written to.
fn there(c: &Call, db: &str, coll: &str) -> Res<[u8; 16]> {
    match c.srv.db.any(&format!("{db}.{coll}"))? {
        None => err(26, format!("There is no collection {db}.{coll}")),
        Some(x) if x.is_view() => bad(format!("{db}.{coll} is a view, which can't be changed")),
        Some(x) => Ok(x.uuid),
    }
}
/// The _ids of what a filter finds, if they are not too many.
fn found(c: &mut Call, db: &str, coll: &str, filter: &[u8]) -> Res<(Vec<V<'static>>, Vec<String>)> {
    if is_empty(filter) {
        return bad("filter can't be empty: say which documents are meant");
    }
    tools::words(filter, false)?;
    let most = c.agent.writes();
    let stages = [doc(|o| o.doc("$match", filter)), doc(|o| o.i64("$limit", most + 1)), stage("$project", |o| o.i32("_id", 1))];
    tools::guard(c, db, coll, &stages)?;
    let ids: Vec<V> = c.documents(db, Some(coll), &stages, most + 2)?.iter().filter_map(|d| get(d, b"_id").map(|i| V::of(i).owned())).collect();
    if ids.len() as i64 > most {
        return err(13, format!("This filter finds more than {most} documents, which is the most that you may change with one call. Change them in smaller groups"));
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
                None => o.raw(OID, b"_id", &crate::update::new_oid()),
            }
            iter(e.v).filter(|x| x.key != b"_id").for_each(|x| o.el(&x));
        }));
    }
    if docs.is_empty() || docs.len() as i64 > c.agent.writes() {
        return bad(format!("Give 1 to {} documents", c.agent.writes()));
    }
    let asked = format!("{{\"documents\":[{}]}}", docs.iter().map(|d| text(d)).collect::<Vec<_>>().join(","));
    let count = docs.len() as i64;
    settle(c, mode, Plan { kind: 0, act: "insert", db, coll, run: doc(|o| o.raw(ARRAY, b"docs", &array(docs))), asked, count, sample: vec![] })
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
    tools::words(&change, false)?;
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
    settle(c, mode, Plan { kind: 1, act: "update", db, coll, run, asked, count, sample })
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
    settle(c, mode, Plan { kind: 2, act: "delete", db, coll, run, asked, count, sample })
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
    Plan { kind, act, db, coll, run, asked: text(asked), count, sample: vec![] }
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
    let Some(found) = c.srv.db.any(&format!("{db}.{coll}"))? else { return err(26, format!("There is no collection {db}.{coll}")) };
    if let Some(index) = c.text("index")?.map(str::to_string) {
        if index == "_id_" || !found.read().idx.iter().any(|i| i.def.name == index) {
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
    let (count, uuid) = (if found.is_view() { 0 } else { found.read().ids.count as i64 }, (!found.is_view()).then_some(found.uuid));
    drop(found);
    settle(
        c,
        mode,
        command(4, "drop collection", db, coll, EMPTY, count, |o| {
            o.str("drop", &to);
            // another one that has the name by then stays
            if let Some(u) = uuid {
                crate::oplog::uuid(o, "collectionUUID", &u);
            }
        }),
    )
}

// ---- now or later ----

/// Makes the change, or leaves it to a person.
fn settle(c: &mut Call, mode: Mode, p: Plan) -> Res<String> {
    if p.count == 0 && matches!(p.kind, 1 | 2) {
        return Ok("The filter finds no document, so nothing was changed.".into());
    }
    let srv = c.srv;
    tidy(srv)?;
    let id = crate::hash::hex(&random_bytes::<8>());
    let waits = mode == Mode::Ask;
    let mine = |state: &str| {
        doc(|o| {
            o.str("agent", &c.agent.id);
            o.str("state", state);
        })
    };
    if waits {
        let all = list(srv, WRITES, &mine("waiting"), &["run", "sample"], &doc(|o| o.i32("at", 1)), 0, MOST_WAITING)?;
        let same = |d: &&Vec<u8>| [("act", p.act), ("db", &p.db), ("coll", &p.coll)].iter().all(|(k, v)| opt_str(d, k) == Some(v)) && p.kind > 0 && opt_str(d, "asked") == Some(&p.asked);
        if let Some(d) = all.iter().find(same) {
            return Ok(waiting(opt_str(d, "_id").unwrap_or("")));
        }
        if all.len() as i64 >= MOST_WAITING {
            return err(13, format!("{MOST_WAITING} of your changes are waiting for approval already. Wait until a person has decided about them"));
        }
    }
    let entry = doc(|o| {
        o.str("_id", &id);
        o.date("at", now_ms());
        o.str("agent", &c.agent.id);
        o.str("label", &c.agent.label);
        o.str("client", &c.client);
        o.str("from", &c.from);
        o.i32("kind", p.kind as i32);
        o.str("act", p.act);
        o.str("db", &p.db);
        o.str("coll", &p.coll);
        o.str("asked", &p.asked);
        o.i64("count", p.count);
        o.raw(ARRAY, b"sample", &V::array(p.sample.iter().map(|s| V::str(s))).b);
        o.raw(BIN, b"run", &[&(p.run.len() as u32).to_le_bytes()[..], &[0], &p.run].concat());
        o.str("state", if waits { "waiting" } else { "running" });
        o.str("boot", boot());
        o.date("began", now_ms());
        o.bool("approval", waits);
    });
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
    let until = Instant::now() + Duration::from_secs(c.agent.seconds() as u64);
    let r = make(srv, &mut c.sess, &id, &p.db, &p.coll, p.act, &p.run, Some(until));
    let ended = end(srv, &id, &r);
    c.docs = r.done as usize;
    ended?;
    match r.why {
        None => Ok(said(p.act, &r)),
        Some(why) => err(if why.code == 13 { 13 } else { 1 }, format!("{}. {} document(s) had been changed by then", why.msg.trim_end_matches('.'), r.done)),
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
#[derive(Default)]
struct Made {
    done: i64,
    skipped: i64,
    /// What stopped it.
    why: Option<Err>,
}
fn end(srv: &Server, id: &str, r: &Made) -> Res<()> {
    set(srv, WRITES, &doc(|o| o.str("_id", id)), |o| {
        o.str("state", if r.why.is_some() { "failed" } else { "done" });
        o.date("ended", now_ms());
        o.i64("done", r.done);
        o.i64("skipped", r.skipped);
        if let Some(e) = &r.why {
            o.str("why", &short(&e.msg, 1000));
        }
    })
    .map(|_| ())
}
/// Makes a change as this session's user, and keeps the documents from before and after.
fn make(srv: &Server, sess: &mut Session, id: &str, db: &str, coll: &str, act: &str, run: &[u8], until: Option<Instant>) -> Made {
    let mut m = Made::default();
    let r = match act {
        "insert" => make_new(srv, sess, id, db, coll, run, &mut m),
        "update" | "delete" => alter(srv, sess, id, db, coll, run, until, &mut m),
        _ => {
            let body = opt_doc(run, "command");
            let body = match until {
                Some(t) => doc(|o| {
                    iter(body).for_each(|e| o.el(&e));
                    o.i64("maxTimeMS", t.saturating_duration_since(Instant::now()).as_millis().max(1) as i64);
                }),
                None => body.to_vec(),
            };
            ask(srv, sess, &body).map(|_| ())
        }
    };
    m.why = r.err();
    m
}
fn change(id: &str, n: i64, before: Option<&[u8]>, after: Option<&[u8]>) -> Vec<u8> {
    doc(|o| {
        o.str("write", id);
        o.i64("n", n);
        o.date("at", now_ms());
        for (k, d) in [("before", before), ("after", after)] {
            if let Some(d) = d {
                o.doc(k, d);
            }
        }
    })
}
fn rows(id: &str, f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    doc(|o| {
        o.str("write", id);
        f(o);
    })
}
fn make_new(srv: &Server, sess: &mut Session, id: &str, db: &str, coll: &str, run: &[u8], m: &mut Made) -> Res<()> {
    let docs = get(run, b"docs").map_or(vec![], |d| d.items().map(|d| d.v.to_vec()).collect::<Vec<_>>());
    add(srv, CHANGES, docs.iter().enumerate().map(|(n, d)| change(id, n as i64, None, Some(d))).collect())?;
    let r = ask(
        srv,
        sess,
        &doc(|o| {
            o.str("insert", coll);
            o.raw(ARRAY, b"documents", &array(docs.iter().cloned()));
            o.str("$db", db);
        }),
    );
    m.done = match &r {
        Ok(r) => opt_int(r, "n", 0),
        // it may have been stopped on its way: they were added in their order
        Err(e) if e.code != 13 => {
            let ids = V::array(docs.iter().filter_map(|d| get(d, b"_id")).map(V::of));
            let these = doc(|o| o.doc("_id", &doc(|o| o.raw(ARRAY, b"$in", &ids.b))));
            count(srv, db, coll, &these)?
        }
        Err(_) => 0,
    };
    let done = m.done;
    remove(srv, CHANGES, &rows(id, |o| o.doc("n", &doc(|o| o.i64("$gte", done)))))?;
    write_error(&r?).map_or(Ok(()), Err)
}
/// How many documents there are of these, whoever asks.
fn count(srv: &Server, db: &str, coll: &str, filter: &[u8]) -> Res<i64> {
    let r = ask(
        srv,
        &mut agents::own(srv),
        &doc(|o| {
            o.str("count", coll);
            o.doc("query", filter);
            o.str("$db", db);
        }),
    )?;
    Ok(opt_int(&r, "n", 0))
}
/// Documents that have been changed since the trail was last told.
#[derive(Default)]
struct Batch {
    /// The term in which this member, as the primary, changes them.
    term: i64,
    done: i64,
    /// Entries of the trail, and what their documents are now.
    after: Vec<(i64, Vec<u8>)>,
    size: usize,
    /// Entries whose documents have not been changed.
    not: Vec<i64>,
}
/// Waits until these changes are safe, and only then says in the trail that they were made.
fn keep(srv: &Server, id: &str, b: &mut Batch, m: &mut Made) -> Res<()> {
    let b = std::mem::replace(b, Batch { term: b.term, ..Batch::default() });
    if b.done > 0 {
        crate::web::confirm(srv, b.term).map_err(|e| Err { msg: format!("{}, so {} more document(s) may have been changed", e.msg, b.done), ..e })?;
        m.done += b.done;
    }
    let mut r = Ok(vec![]);
    if !b.after.is_empty() {
        let each = b.after.iter().map(|(n, d)| {
            doc(|o| {
                o.doc("q", &rows(id, |o| o.i64("n", *n)));
                o.doc("u", &stage("$set", |o| o.doc("after", d)));
            })
        });
        r = trail(srv, |o| {
            o.str("update", CHANGES);
            o.raw(ARRAY, b"updates", &array(each));
            o.bool("ordered", false);
        });
    }
    if !b.not.is_empty() {
        let these = V::array(b.not.iter().map(|n| V::i64(*n)));
        remove(srv, CHANGES, &rows(id, |o| o.doc("n", &doc(|o| o.raw(ARRAY, b"$in", &these.b)))))?;
    }
    r.map(|_| ())
}
/// Changes or deletes the documents that were found when the agent asked, as far as they still fit.
fn alter(srv: &Server, sess: &mut Session, id: &str, db: &str, coll: &str, run: &[u8], until: Option<Instant>, m: &mut Made) -> Res<()> {
    let mut ids: std::collections::VecDeque<(V, u8)> = get(run, b"ids").map_or(Default::default(), |a| a.items().map(|i| (V::of(i).owned(), 0)).collect());
    let (filter, how) = (opt_doc(run, "filter"), get(run, b"update"));
    let mut n = 0;
    while !ids.is_empty() {
        let some: Vec<_> = ids.drain(..ids.len().min(CHUNK)).collect();
        let r = ask(
            srv,
            sess,
            &doc(|o| {
                o.str("find", coll);
                let these = stage("_id", |o| o.raw(ARRAY, b"$in", &V::array(some.iter().map(|i| i.0.clone())).b));
                o.doc("filter", &doc(|o| o.raw(ARRAY, b"$and", &array([filter.to_vec(), these]))));
                o.i64("batchSize", CHUNK as i64);
                o.bool("singleBatch", true);
                o.str("$db", db);
            }),
        )?;
        let now: Vec<Vec<u8>> = get_path(&r, b"cursor.firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect();
        if let Some(d) = now.iter().find(|d| d.len() > MAX_DOC) {
            return bad(format!("The document with the _id {} is too large to be kept in the trail of changes", get(d, b"_id").map_or(String::new(), |i| crate::expr::json(&i))));
        }
        // large ones may not all fit into one answer: the rest is asked for again
        let cut = now.iter().map(|d| d.len()).sum::<usize>() > MAX_DOC;
        let mut tries = vec![];
        for (i, t) in some {
            match now.iter().any(|d| get(d, b"_id").is_some_and(|x| x.same(&i.el()))) {
                true => tries.push((i, t)),
                false if cut && t < 100 => ids.push_back((i, t + 1)),
                false => m.skipped += 1,
            }
        }
        add(srv, CHANGES, now.iter().enumerate().map(|(i, d)| change(id, n + i as i64, Some(d), None)).collect())?;
        let mut made = Batch { term: srv.repl.as_ref().map_or(0, |r| r.term()), ..Batch::default() };
        // the documents that may have been changed, and what stopped it
        let (mut tried, mut stop) = (0, None);
        for (i, d) in now.iter().enumerate() {
            let at = n + i as i64;
            let me = get(d, b"_id").unwrap_or(El::MISSING);
            if until.is_some_and(|t| Instant::now() >= t) {
                stop = Some(Err { code: BAD_VALUE, msg: "The time for this call was over".into(), extra: vec![] });
                break;
            }
            // only if it is still what the trail says it was. All of them are waited for together, by `keep`.
            let r = ask(
                srv,
                sess,
                &doc(|o| {
                    o.str("findAndModify", coll);
                    o.doc(
                        "query",
                        &doc(|o| {
                            o.doc("_id", &doc(|o| o.raw(me.t, b"$eq", me.v)));
                            let same = V::array([V::str("$$ROOT"), V::own(DOC, doc(|o| o.doc("$literal", d)))]);
                            o.doc("$expr", &doc(|o| o.raw(ARRAY, b"$eq", &same.b)));
                        }),
                    );
                    match how {
                        Some(u) => {
                            o.raw(u.t, b"update", u.v);
                            o.bool("new", true);
                        }
                        None => o.bool("remove", true),
                    }
                    o.doc("writeConcern", &doc(|o| o.i32("w", 1)));
                    o.str("$db", db);
                }),
            );
            let r = match r {
                Ok(r) => r,
                Err(e) => {
                    // (what may have happened all the same stays in the trail)
                    tried = i + matches!(e.code, 64 | TIMEOUT) as usize;
                    stop = Some(e);
                    break;
                }
            };
            tried = i + 1;
            match get(&r, b"value").filter(|v| v.t == DOC) {
                // somebody else was faster
                None => {
                    made.not.push(at);
                    match tries.iter().find(|x| x.0.el().same(&me)) {
                        Some((i, t)) if *t < 20 => ids.push_back((i.clone(), t + 1)),
                        _ => m.skipped += 1,
                    }
                }
                Some(v) if how.is_some() && v.v == &d[..] => {
                    made.not.push(at);
                    m.skipped += 1;
                }
                Some(v) => {
                    made.done += 1;
                    if how.is_some() {
                        made.size += v.v.len();
                        made.after.push((at, v.v.to_vec()));
                    }
                }
            }
            stop = write_error(&r);
            if stop.is_none() && made.size > MAX_DOC {
                stop = keep(srv, id, &mut made, m).err();
            }
            if stop.is_some() {
                break;
            }
        }
        let kept = keep(srv, id, &mut made, m);
        if tried < now.len() {
            remove(srv, CHANGES, &rows(id, |o| o.doc("n", &doc(|o| o.i64("$gte", n + tried as i64)))))?;
        }
        kept?;
        stop.map_or(Ok(()), Err)?;
        n += now.len() as i64;
    }
    Ok(())
}
/// Tells an agent what has become of a change.
pub fn check_approval(c: &mut Call) -> Res<String> {
    let Some(id) = c.text("number")?.map(str::to_string) else { return bad("number is needed") };
    tidy(c.srv)?;
    let q = doc(|o| {
        o.str("_id", &id);
        o.str("agent", &c.agent.id);
    });
    let all = list(c.srv, WRITES, &q, &["run", "asked", "sample"], EMPTY, 0, 1)?;
    let Some(d) = all.first() else { return bad("None of your changes has this number") };
    let why = opt_str(d, "why").unwrap_or("");
    let m = Made { done: opt_int(d, "done", 0), skipped: opt_int(d, "skipped", 0), why: None };
    Ok(match opt_str(d, "state").unwrap_or("") {
        "waiting" => "Still waiting for a person. Nothing has been changed yet.".into(),
        "running" => "Approved. The change is being made now.".into(),
        "done" => format!("Approved. {}", said(opt_str(d, "act").unwrap_or(""), &m)),
        "refused" if why.is_empty() => "Refused by a person. Nothing was changed. Don't ask for the same again.".into(),
        "refused" => quoted_data("Refused by a person. Nothing was changed. Don't ask for the same again. The reason:", why.as_bytes(), ""),
        "expired" => "Nobody has decided in 24 hours, so this was given up. Nothing was changed.".into(),
        "interrupted" => "The server stopped while this change was being made, so some of it may be done. Read the documents to see.".into(),
        _ => format!("Approved, but it failed after {} document(s): {why}", m.done),
    })
}

// ---- the dashboard ----

/// The right that the user who approves a change needs for it.
fn right(act: &str) -> &'static str {
    match act {
        "insert" => "insert",
        "update" => "update",
        "delete" => "remove",
        "create collection" => "createCollection",
        "create index" => "createIndex",
        "drop index" => "dropIndex",
        _ => "dropCollection",
    }
}
/// Looks into the rights of whoever has signed in.
fn able(srv: &Server, sess: &mut Session, body: &[u8], f: impl FnOnce(&mut Cx) -> Res<bool>) -> Res<bool> {
    let stats = srv.thread_stats();
    let r = Cx::own(srv, sess, &stats, body, "admin", |cx| {
        cx.refresh()?;
        f(cx)
    });
    srv.retire(&stats);
    r
}
/// What the page wants to know of the trail, or decides. `by`: who has signed in.
pub fn manage(srv: &Server, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let id = opt_str(body, "write").unwrap_or("");
    let this = doc(|o| o.str("_id", id));
    let what = opt_str(body, "do").unwrap_or("");
    tidy(srv)?;
    match what {
        "writes" => {
            let q = doc(|o| {
                for k in ["agent", "state"] {
                    if let Some(v) = opt_str(body, k) {
                        o.str(k, v);
                    }
                }
            });
            // what was asked for may be long, and is shown one by one
            let all = list(srv, WRITES, &q, &["run", "boot", "asked", "sample"], &doc(|o| o.i32("at", -1)), 0, opt_int(body, "most", 100).clamp(1, 1000))?;
            o.raw(ARRAY, b"writes", &array(all));
            o.int("days", DAYS.load(Relaxed));
        }
        "write" => {
            let all = list(srv, WRITES, &this, &["run", "boot"], EMPTY, 0, 1)?;
            let Some(d) = all.first() else { return bad("The trail has no such change.") };
            // whoever may not read the collection doesn't get to read it here
            if let (Some(db), Some(coll)) = (opt_str(d, "db"), opt_str(d, "coll"))
                && !able(srv, sess, body, |cx| Ok(cx.may(&On::Ns(db, coll), "find")))?
            {
                o.doc("write", &doc(|o| iter(d).filter(|e| !matches!(e.key, b"asked" | b"sample")).for_each(|e| o.el(&e))));
                o.bool("closed", true);
                return Ok(());
            }
            o.doc("write", d);
            // as JSON, so that nothing gets lost on the way to a person
            let all = list(srv, CHANGES, &rows(id, |_| {}), &[], &doc(|o| o.i32("n", 1)), opt_int(body, "skip", 0).max(0), 21)?;
            let (mut some, mut size) = (vec![], 0);
            for d in all.iter().take(20) {
                size += d.len();
                if size > MAX_DOC && !some.is_empty() {
                    break;
                }
                some.push(doc(|o| {
                    for k in ["before", "after"] {
                        if let Some(x) = get(d, k.as_bytes()) {
                            o.str(k, &text(x.v));
                        }
                    }
                }));
            }
            o.bool("more", all.len() > some.len());
            o.raw(ARRAY, b"changes", &array(some));
        }
        "approve" | "refuse" => {
            let all = list(srv, WRITES, &this, &["sample"], EMPTY, 0, 1)?;
            let Some(d) = all.first() else { return bad("The trail has no such change.") };
            let of = |k: &str| opt_str(d, k).unwrap_or("").to_string();
            let (db, coll, act) = (of("db"), of("coll"), of("act"));
            let yes = what == "approve";
            if yes {
                let a = agents::agent(&*srv.db.catalog()?, &of("agent"))?;
                if a.stopped || a.expired() {
                    return bad("This agent has been stopped or its key has expired, so its changes can't be approved.");
                }
                if a.may_change(&db, &coll, opt_int(d, "kind", 9) as usize) == Mode::Off {
                    return bad("This agent may not do that any more. Change what it may do first.");
                }
            }
            // whoever approves something does it, so they need the right to, besides that to change agents. One of the two will do to refuse.
            let may = able(srv, sess, body, |cx| {
                let (agents, data) = (cx.may(&On::Db("$external"), "changeCustomData"), cx.may(&On::Ns(&db, &coll), right(&act)) && cx.may(&On::Ns(&db, &coll), "find"));
                Ok(if yes { agents && data } else { agents || data })
            })?;
            if !may {
                return err(13, format!("To decide about this, your own user needs the right to change users and to do the same in {db}.{coll}."));
            }
            // of several who decide at the same moment, one finds it waiting
            let still = doc(|o| {
                o.str("_id", id);
                o.str("state", "waiting");
            });
            let n = set(srv, WRITES, &still, |o| {
                o.str("state", if yes { "running" } else { "refused" });
                o.str("boot", boot());
                o.str("by", by);
                o.date("decided", now_ms());
                o.date("began", now_ms());
                if let Some(why) = opt_str(body, "why").filter(|w| !yes && !w.trim().is_empty()) {
                    o.str("why", &short(why.trim(), 500));
                }
            })?;
            if n != 1 {
                return bad("Somebody has decided about this already, or it has expired.");
            }
            if yes {
                let run = get(d, b"run").filter(|r| r.t == BIN).map_or(EMPTY, |r| &r.v[5..]);
                let r = make(srv, sess, id, &db, &coll, &act, run, None);
                end(srv, id, &r)?;
                o.i64("done", r.done);
                o.i64("skipped", r.skipped);
                if let Some(e) = r.why {
                    return bad(format!("It was approved, but failed after {} document(s): {}", r.done, e.msg));
                }
            }
        }
        _ => return bad("The page asks for something that this server doesn't know."),
    }
    Ok(())
}

//! Reading and writing the trail, as the server itself. Like any collections, its two are copied to the other members.
use crate::base::clock::careful;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::commands::cmd::Server;
use crate::commands::trail::{CHANGES, WRITES};
use crate::doors::agents::tools::json;
use crate::doors::run::{self, ask};
use crate::types::bson::*;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering::*};

/// How long a person has to approve something.
const WAITS: i64 = 24 * 3600 * 1000;
const HOUR: i64 = 3600 * 1000;
/// So long it may take until a decision is sure.
const DECIDED: i64 = 60 * 1000;
pub(super) const UNTOUCHED: &str = "The server stopped before this was begun, so nothing was changed.";
/// A changed document is kept twice in one entry, which must not outgrow what a document can be.
pub(super) const MAX_DOC: usize = 7 << 20;
/// When entries that are too old were last looked for, and how many days the trail goes back (0: to its beginning). Static, as they belong
/// to the server: only a server has doors, never the library, so there is one in a process.
static CLEANED: AtomicI64 = AtomicI64::new(0);
static DAYS: AtomicI64 = AtomicI64::new(365);

/// Sets how many days the trail goes back.
pub fn keep_days(n: i64) {
    DAYS.store(n, Relaxed);
}
pub(super) fn days() -> i64 {
    DAYS.load(Relaxed)
}
/// Tells this run of the server from the ones before.
pub(super) fn boot() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| hex(&random_bytes::<8>()))
}
pub(super) fn stage(k: &str, f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    doc(|o| o.doc(k, &doc(f)))
}
pub(super) fn array(all: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    V::array(all.into_iter().map(|d| V::own(DOC, d))).b.into_owned()
}

/// Runs a command on the trail, as the server itself.
fn trail(srv: &Server, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    let r = ask(
        srv,
        &mut run::own_session(srv),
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
/// May a write that ended with this error have been done all the same, or still be? What the members haven't confirmed is done here, and one that was cut off by a
/// stop, a time limit or the end of this member's time as primary can be.
pub(super) fn unsure(r: &Res<Vec<u8>>) -> bool {
    match r {
        Ok(r) => get(r, b"writeErrors").is_none() && get(r, b"writeConcernError").is_some(),
        Err(e) => matches!(e.code, WRITE_CONCERN_TIMEOUT | TIMEOUT | STEPPED_DOWN | SHUTDOWN_IN_PROGRESS | INTERRUPTED | INTERRUPTED_AT_SHUTDOWN | INTERRUPTED_DUE_TO_REPL_STATE_CHANGE),
    }
}
pub(super) fn write_error(r: &[u8]) -> Option<Err> {
    let e = get(r, b"writeErrors").and_then(|e| e.items().next()).or(get(r, b"writeConcernError"))?;
    Some(Err { code: opt_int(e.v, "code", 1) as i32, msg: opt_str(e.v, "errmsg").unwrap_or("").into(), extra: vec![] })
}
/// `without`: fields that are not needed.
pub(super) fn list(srv: &Server, coll: &str, filter: &[u8], without: &[&str], sort: &[u8], skip: i64, most: i64) -> Res<Vec<Vec<u8>>> {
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
pub(super) fn add(srv: &Server, coll: &str, all: Vec<Vec<u8>>) -> Res<()> {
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
pub(super) fn set(srv: &Server, coll: &str, filter: &[u8], f: impl FnOnce(&mut Vec<u8>)) -> Res<i64> {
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
pub(super) fn remove(srv: &Server, coll: &str, filter: &[u8]) -> Res<()> {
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
pub(super) fn tidy(srv: &Server) -> Res<()> {
    // (only the primary of a replica set can, and it does this for all)
    if srv.repl.as_ref().is_some_and(|r| !r.primary()) || srv.db.any(&format!("admin.{WRITES}"))?.is_none() {
        return Ok(());
    }
    // (what is forgotten here is gone for good, and one that is ahead for a moment must not do that)
    let now = careful();
    let open = doc(|o| o.doc("state", &doc(|o| o.raw(ARRAY, b"$in", &V::array(["waiting", "running"].map(V::str)).b))));
    for d in list(srv, WRITES, &open, &["run", "asked", "sample"], EMPTY, 0, 10_000)? {
        let time = |k: &str| get(&d, k.as_bytes()).filter(|e| e.t == DATE).map_or(0, |e| e.millis());
        let state = opt_str(&d, "state").unwrap_or("");
        let to = match state {
            "waiting" if time("at") <= now - WAITS => "expired",
            // (one of this run may have lost its end with the place as primary)
            // approved, but that was not sure before the member stopped being primary: nothing was done, and it waits for a person again
            "running" if !opt_bool(&d, "begun", true) && (opt_str(&d, "boot") != Some(boot()) || time("began") <= now - DECIDED) => "waiting",
            "running" if opt_str(&d, "boot") != Some(boot()) || time("began") <= now - HOUR => "interrupted",
            _ => continue,
        };
        // (the documents that a change is about are written down before the first of them is changed)
        let untouched = to == "interrupted" && matches!(opt_str(&d, "act"), Some("insert" | "update" | "delete")) && list(srv, CHANGES, &rows(opt_str(&d, "_id").unwrap_or(""), |_| {}), &["before", "after"], EMPTY, 0, 1)?.is_empty();
        // only if nobody has decided meanwhile
        let same = doc(|o| {
            o.str("_id", opt_str(&d, "_id").unwrap_or(""));
            o.str("state", state);
            get(&d, b"decided").iter().for_each(|e| o.el(e));
        });
        set(srv, WRITES, &same, |o| {
            o.str("state", to);
            if to == "interrupted" {
                o.str("why", if untouched { UNTOUCHED } else { "The server stopped in the middle of this, so it may have been done in part." });
            }
        })?;
    }
    let days = days();
    if days > 0 && now - CLEANED.load(Relaxed) >= HOUR {
        CLEANED.store(now, Relaxed);
        let old = doc(|o| o.doc("at", &doc(|o| o.date("$lt", now - days * 86_400_000))));
        remove(srv, CHANGES, &old).and(remove(srv, WRITES, &old))?;
    }
    Ok(())
}
/// Finds what the trail has of the documents of a change.
pub(super) fn rows(id: &str, f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    doc(|o| {
        o.str("write", id);
        f(o);
    })
}
/// A document as people read it.
pub(super) fn text(d: &[u8]) -> String {
    json(d).map_or(String::new(), |j| String::from_utf8_lossy(&j).into_owned())
}

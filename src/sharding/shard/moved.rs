//! Statements of retryable writes that gave a document a shard key of another shard: a repeat has to find that out.
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::commands::state;
use crate::types::bson::*;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Statements of retryable writes that gave a document a shard key of another shard, with the document before and after:
/// here nothing else tells of them, as each was carried out by a transaction of the router's own.
pub const MOVED_ON: &str = "config.movedStatements";

/// The note of a statement that moved a document to another shard.
fn moved_key(part: &[u8], num: i64, stmt: i32) -> String {
    format!("{}.{num}.{stmt}", crate::base::hash::hex(part))
}
/// Did an earlier copy of this statement move a document away from here? Gives that before and after.
pub fn moved_on(cx: &Cx, stmt: i32) -> Res<Option<Vec<u8>>> {
    if cluster_part::part() != Part::Shard || !cx.srv.db.coll(MOVED_ON)?.is_some_and(|c| c.look().is_ok_and(|d| d.ids.count > 0)) {
        return Ok(None);
    }
    let (Some(s), Some(n)) = (get(cx.body, b"lsid").filter(|s| s.t == DOC), get(cx.body, b"txnNumber").and_then(|n| n.as_i64())) else { return Ok(None) };
    state::one(&cx.srv.db, MOVED_ON, &moved_key(&crate::storage::txn::key(&cx.sess.users, s.v)?, n, stmt))
}
/// Notes, in the transaction that removes a document here, which statement that was for.
pub fn note_moved(cx: &mut Cx) -> Res<()> {
    let Some(m) = get(cx.body, b"_moved").filter(|m| m.t == DOC) else { return Ok(()) };
    let key = moved_key(&crate::storage::txn::key(&cx.sess.users, opt_doc(m.v, "lsid"))?, opt_int(m.v, "txnNumber", 0), opt_int(m.v, "stmt", 0) as i32);
    let d = doc(|o| {
        o.str("_id", &key);
        o.raw(DATE, b"at", &crate::base::clock::now_ms().to_le_bytes());
        for k in ["pre", "post"] {
            if let Some(e) = get(m.v, k.as_bytes()) {
                o.el(&e);
            }
        }
    });
    let mut bad = Ok(());
    crate::commands::cmd::insert_all(cx, MOVED_ON, &mut [(0, &d[..])].into_iter().peekable(), true, &mut |_, r| {
        bad = r;
        Ok(())
    })?;
    bad
}
/// The notes of statements that took documents of some ranges (`ours`) to another shard, for the shard that is about to get those ranges: it is the
/// one that a repeat asks from then on. `after`: only those noted since. `rid`: those from there on, so many bytes of them.
pub fn notes_of_moved(srv: &Server, after: u64, rid: usize, most: usize, ours: &dyn Fn(&[u8]) -> bool, o: &mut Vec<u8>) -> Res<()> {
    let db = &srv.db;
    let from = o.len();
    let a = o.begin_el(ARRAY, b"notes");
    let (mut n, mut next) = (0, None);
    if let Some(c) = db.coll(MOVED_ON)? {
        db.carefully(|| {
            let d = c.look()?;
            for r in d.ids.all().skip_while(|r| (*r as usize) < rid) {
                if o.len() - from > most {
                    next = Some(r);
                    break;
                }
                let Some(off) = d.ids.off(r) else { continue };
                let Some(x) = d.doc(&db.log, r) else { continue };
                // (one that says nothing of the document may be about any)
                if db.log.rec(off).stamp().is_none_or(|s| s.ts > after) && get(x, b"pre").filter(|p| p.t == DOC).is_none_or(|p| ours(p.v)) {
                    o.doc(&n.to_string(), x);
                    n += 1;
                }
            }
            Ok(())
        })?;
    }
    o.end(a);
    o.bool("more", next.is_some());
    o.i64("last", next.unwrap_or(0) as i64);
    Ok(())
}
/// Takes over such a note.
pub fn bring_note(srv: &Server, d: &[u8]) -> Res<()> {
    let Some(id) = opt_str(d, "_id") else { return Ok(()) };
    if state::one(&srv.db, MOVED_ON, id)?.is_some() { Ok(()) } else { state::keep(&srv.db, MOVED_ON, id, Some(d)) }
}
/// Has a statement of a retryable write been carried out here?
pub(super) fn carried_out(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let yes = match (get(cx.body, b"session").filter(|s| s.t == DOC), cx.arg.as_i64()) {
        (Some(s), Some(n)) => {
            let (k, num) = (crate::storage::txn::key(&cx.sess.users, s.v)?, opt_int(cx.body, "number", 0));
            cx.srv.db.sessions.has(&k, num, n as i32) || state::one(&cx.srv.db, MOVED_ON, &moved_key(&k, num, n as i32))?.is_some()
        }
        _ => false,
    };
    o.bool("yes", yes);
    Ok(())
}

/// When the notes of moved documents were looked at last, and since when each has been here: by what has passed, as sessions do it, and not by the
/// clock, which may leap.
pub(super) struct Notes {
    last: Instant,
    since: HashMap<String, Instant>,
}
impl Notes {
    pub(super) fn new() -> Notes {
        Notes { last: Instant::now(), since: HashMap::new() }
    }
}
/// Keeps the notes of moved documents as long as sessions last. Their collection is there before a transaction needs it.
pub(super) fn tend_moved(srv: &Server, notes: &mut Notes) -> Res<()> {
    if srv.db.coll(MOVED_ON)?.is_none() {
        srv.db.create(MOVED_ON, crate::storage::options::Options::default())?;
    }
    if notes.last.elapsed() < Duration::from_secs(60) {
        return Ok(());
    }
    notes.last = Instant::now();
    let mut still = HashMap::new();
    for d in state::rows(srv, MOVED_ON, vec![])? {
        let id = opt_str(&d, "_id").unwrap_or("");
        let since = notes.since.get(id).copied().unwrap_or(notes.last);
        if since.elapsed() > crate::storage::txn::IDLE {
            state::keep(&srv.db, MOVED_ON, id, None)?;
        } else {
            still.insert(id.to_string(), since);
        }
    }
    notes.since = still;
    Ok(())
}

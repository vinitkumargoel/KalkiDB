//! What a reply says beyond the command's own answer: errors and their labels, the write concern, and the cluster's times.
use crate::commands::transactions;
use crate::base::work;
use crate::base::cluster_part::Part;
use crate::base::err::*;
use crate::commands::{check, params};
use crate::commands::cmd::context::Cx;
use crate::commands::cmd::dispatch::{End, Numbered, Ran, Turn};
use crate::commands::cmd::instance::Server;
use crate::commands::session::{Concern, W};
use crate::commands::owed::{self, Owed};
use crate::storage::oplog;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};
/// The reply of a command that failed, in place of what it has written so far.
pub(super) fn failed(turn: &Turn, cx: &mut Cx, e: Err, o: &mut Vec<u8>) -> Err {
    // a command that got as far as running waits for its concern even so
    let short = match (&cx.write.concern, &cx.srv.repl) {
        (Some(c), Some(r)) if !check::unread(e.code, cx.name) => r.can_meet(&c.w).err().map(|w| doc_body(|o| c.put_error(&w, o))),
        _ => unwaited(turn, cx, &e),
    };
    let ns = cx.record.ns.take().unwrap_or_else(|| cx.arg.as_str().map_or_else(|| format!("{}.$cmd.{}", cx.db, cx.name), |c| format!("{}.{c}", cx.db)));
    let mut e = in_script(e, cx.name, &ns);
    let labels = labels(turn, cx, &e, short.is_some());
    if let Some(l) = &cx.fault.labels {
        put_given_labels(l, &mut e.extra);
        let has = |s: &str| iter(l).any(|x| x.as_str() == Some(s));
        let base = params::int("externalClientBaseBackoffMS");
        if base > 0 && has("SystemOverloadedError") && has("RetryableError") {
            e.extra.i64("baseBackoffMS", base);
        }
    } else if !labels.is_empty() && !(turn.part == Part::Router && get(&doc(|o| o.extend_from_slice(&e.extra)), b"errorLabels").is_some()) {
        e.extra.raw(ARRAY, b"errorLabels", &V::array(labels.into_iter().map(V::str)).b);
    }
    e.extra.extend(short.into_iter().flatten());
    if matches!(e.code, NOT_PRIMARY | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY | INTERRUPTED_DUE_TO_REPL_STATE_CHANGE | STEPPED_DOWN)
        && let Some(r) = &cx.srv.repl
    {
        r.put_topology(&mut e.extra);
    }
    o.truncate(turn.mark);
    write_error(&e, o);
    e
}
/// A write whose time ran out halfway leaves what it has done, and nobody waited until that was safe: the reply says so, unless its
/// client asked for no more than one member.
fn unwaited(turn: &Turn, cx: &Cx, e: &Err) -> Option<Vec<u8>> {
    let halfway = e.code == TIMEOUT && turn.replicated && turn.numbered != Numbered::InTxn && work::changes() != turn.changes;
    if !halfway || !cx.writes() || cx.write.concern.as_ref().is_some_and(|c| matches!(c.w, W::N(_))) {
        return None;
    }
    let late = Err { code: e.code, msg: "operation exceeded time limit".into(), extra: vec![] };
    Some(doc_body(|o| Concern { w: W::N(1), j: false, most: 0, from: "" }.put_error(&late, o)))
}
/// Elements that belong into some document.
fn doc_body(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut o = vec![];
    f(&mut o);
    o
}
/// The labels that a fail point gives, unless there are none.
fn put_given_labels(l: &[u8], o: &mut Vec<u8>) {
    if l.len() > EMPTY.len() {
        o.raw(ARRAY, b"errorLabels", l);
    }
}
/// What drivers go by when they decide whether to send a command, a transaction or a change stream again.
/// `unmet`: the write concern could not be met either.
fn labels(turn: &Turn, cx: &Cx, e: &Err, unmet: bool) -> Vec<&'static str> {
    let ends = cx.command.ends_txn();
    let transient = turn.numbered == Numbered::InTxn
        && if ends {
            transactions::transient(e.code) && !transactions::retriable(e.code) && (e.code != NO_SUCH_TRANSACTION || !unmet)
        } else {
            transactions::transient(e.code) || turn.part == Part::Router && crate::sharding::across::transient(e.code)
        };
    let mut l = vec![];
    if transient {
        l.push("TransientTransactionError");
    } else if transactions::retriable(e.code) && (turn.numbered == Numbered::Retryable || turn.numbered == Numbered::InTxn && ends) {
        l.push("RetryableWriteError");
        if turn.replicated && cx.srv.db.log.written() == turn.wrote && !cx.fault.hit {
            l.push("NoWritesPerformed");
        }
    } else if matches!(e.code, CHANGE_STREAM_FATAL_ERROR | CHANGE_STREAM_HISTORY_LOST | SHARD_REMOVED_ERROR) {
        l.push("NonResumableChangeStreamError");
    } else if (transactions::retriable(e.code) || matches!(e.code, STALE_CONFIG | STALE_EPOCH | RETRY_CHANGE_STREAM | FAILED_TO_SATISFY_READ_PREFERENCE | QUERY_PLAN_KILLED)) && cx.streams() {
        l.push("ResumableChangeStreamError");
    }
    if transactions::overloaded(e.code) {
        l.push("SystemOverloadedError");
    }
    l
}
/// Ends the reply of a command that did what it was asked to.
pub(super) fn succeeded(turn: &Turn, cx: &mut Cx, o: &mut Vec<u8>) -> End {
    let mut end = End::Done;
    let changes = cx.writes();
    if let Some(c) = cx.write.concern.as_ref().filter(|_| changes)
        && let Some(r) = &cx.srv.repl
        && let Err(e) = r.can_meet(&c.w).and_then(|_| if c.most < 0 && c.majority() { err(WRITE_CONCERN_TIMEOUT, "waiting for replication timed out") } else { Ok(()) })
    {
        end = End::Unmet;
        c.put_error(&e, o);
    }
    if let Some(w) = cx.fault.concern.take().filter(|_| changes) {
        o.doc("writeConcernError", &w);
        put_ok(cx, o);
        if let Some(l) = &cx.fault.labels {
            put_given_labels(l, o);
        } else if (turn.numbered == Numbered::Retryable || cx.command.ends_txn()) && transactions::retriable(opt_int(&w, "code", 0) as i32) {
            o.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
        }
    }
    put_ok(cx, o);
    end
}
fn put_ok(cx: &mut Cx, o: &mut Vec<u8>) {
    if !cx.reply.ok {
        o.f64("ok", 1.0);
        cx.reply.ok = true;
    }
}
/// Has the command changed something, so that its reply waits for others without being asked to? That the log has moved does not say
/// so of a command that only reads: others write to it too, and on a secondary it moves all the time. That it has not moved does not
/// say the opposite of a command for documents: there may have been nothing to change because of a write that can still be lost.
/// MongoDB waits then as well.
fn changed(turn: &Turn, cx: &Cx, now: u64) -> bool {
    cx.writes() && (now != turn.wrote || cx.command.is_retryable() && cx.srv.db.log.can_write())
}
/// What the reply has to wait for before it may leave: the disk (cx.reply.lsn), or other members.
pub(super) fn owes(turn: &Turn, cx: &mut Cx, end: &End) -> Res<Option<Box<Owed>>> {
    let log = &cx.srv.db.log;
    // (most commands name no level, and are not searched for it)
    let exact = cx.asks.concern.is_some() && opt_str(opt_doc(cx.body, "readConcern"), "level") == Some("linearizable");
    if turn.several {
        return owes_members(turn, cx, end, exact);
    }
    let writes = cx.writes();
    if exact || writes && cx.write.concern.as_ref().is_some_and(|c| c.j || c.majority()) {
        cx.reply.lsn = log.written();
    }
    if turn.replicated {
        let now = log.written();
        if now != turn.wrote && cx.srv.awaited() {
            // change streams tell of a write once it is safe
            log.ask_sync(now);
            cx.srv.repl.iter().for_each(|r| r.commit(cx.srv));
        }
        // a replica set's own default is to wait for a majority
        let wrote = turn.numbered != Numbered::InTxn && changed(turn, cx, now);
        if cx.write.concern.is_none() && (wrote || cx.name == "commitTransaction") {
            cx.reply.lsn = now;
        }
    }
    Ok(None)
}
/// The same in a set that has other members.
fn owes_members(turn: &Turn, cx: &mut Cx, end: &End, exact: bool) -> Res<Option<Box<Owed>>> {
    let (srv, log) = (cx.srv, &cx.srv.db.log);
    let r = srv.repl.as_ref().unwrap();
    let now = log.written();
    let ends = cx.command.ends_txn();
    let wrote = cx.writes() && cx.write.concern.is_some() || changed(turn, cx, now);
    let waits = exact || wrote && (ends || turn.numbered != Numbered::InTxn) || cx.name == "commitTransaction";
    if !waits || cx.write.afar || !matches!(end, End::Done) {
        return Ok(None);
    }
    let mut concern = if exact { None } else { cx.write.concern.take() }.unwrap_or_else(|| r.usual());
    if exact {
        // what was read is the newest if this member is still primary: a write that reaches a majority proves it
        concern.w = W::Mode("majority".into());
        concern.most = work::left().map_or(0, |d| d.as_millis().max(1) as i64);
        log.put(crate::storage::log::NOTE, 0, 0, &oplog::notice("linearizable read"))?;
    }
    let until = (concern.most > 0).then(|| Instant::now() + Duration::from_millis(concern.most as u64));
    cx.reply.lsn = if concern.j && !concern.majority() { now } else { 0 };
    let w = Owed { ts: log.last().ts, term: r.term(), concern, until, at: 0, doc: 0, whole: exact, retry: turn.numbered == Numbered::Retryable || ends, since: Instant::now(), tail: None };
    if matches!(r.settled(srv, &w), Some(Ok(()))) {
        return Ok(None);
    }
    log.ask_sync(log.written());
    Ok(Some(Box::new(w)))
}
/// Adds the times of the cluster, and says what the reply waits for.
pub(super) fn finish(turn: &Turn, cx: &mut Cx, mut owes: Option<Box<Owed>>, o: &mut Vec<u8>) -> Ran {
    if turn.replicated {
        put_times(cx.srv, o);
    }
    if turn.part == Part::Router {
        cx.srv.cluster().clock().put_times(o);
    }
    if turn.gone {
        cx.reply.lsn = 0; // it cannot have written anything, and the reply says so
    }
    if (cx.reply.lsn > 0 || owes.is_some()) && crate::commands::recent::watched() {
        // the reply is held back until the write is safe, by a thread that no longer has the command
        let ns = cx.record.ns.take().unwrap_or_else(|| cx.arg.as_str().map_or_else(|| format!("{}.$cmd", cx.db), |c| format!("{}.{c}", cx.db)));
        let tail = owed::Tail { name: cx.name.into(), ns, who: cx.sess.who.clone() };
        match &mut owes {
            Some(w) => w.tail = Some(tail),
            None => owed::set_tail(tail),
        }
    }
    match owes {
        Some(w) => Ran::Owes(cx.reply.lsn, w),
        None => Ran::Done(cx.reply.lsn),
    }
}
/// The cluster's time and that of the last write, which clients bring along to read what they wrote.
fn put_times(srv: &Server, o: &mut Vec<u8>) {
    let ts = srv.db.log.ts.load(Acquire);
    if ts == 0 {
        return;
    }
    let d = o.begin_el(DOC, b"$clusterTime");
    o.raw(TS, b"clusterTime", &ts.max(srv.db.log.clock()).to_le_bytes());
    let g = o.begin_el(DOC, b"signature");
    o.raw(BIN, b"hash", &[&[20, 0, 0, 0, 0][..], &[0; 20]].concat());
    o.i64("keyId", 0);
    o.end(g);
    o.end(d);
    o.raw(TS, b"operationTime", &ts.to_le_bytes());
}
pub fn write_error(e: &Err, o: &mut Vec<u8>) {
    crate::commands::diary::met(e, 0);
    o.f64("ok", 0.0);
    o.str("errmsg", &e.msg);
    if e.code == 0 {
        return; // MongoDB has none for a few
    }
    o.i32("code", e.code);
    o.str("codeName", &code_text(e.code));
    o.extend_from_slice(&e.extra);
}
/// Errors of scripts say which command ran them.
fn in_script(e: Err, name: &str, ns: &str) -> Err {
    if !crate::scripts::function::has_failed() || e.msg.contains("xecutor error during ") {
        return e;
    }
    match name {
        "getMore" => Err { msg: format!("Executor error during getMore :: caused by :: {}", e.msg), ..e },
        "find" => e.during("find", ns),
        "update" | "delete" => e.writing(name),
        "findAndModify" => e.writing(name),
        _ => Err { msg: format!("Executor error during {name} command on namespace: {ns} :: caused by :: {}", e.msg), ..e },
    }
}

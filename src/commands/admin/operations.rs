//! What runs just now: currentOp, $currentOp and killOp.
use crate::base::clock::now_ms;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, OpInfo, Who};
use crate::base::err::*;
use crate::storage::gate;
use crate::types::show::json;
use crate::language::query;
use crate::commands::rights::On;
use crate::commands::seen;
use crate::commands::waiting;
use crate::storage::txn;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use super::signin::put_users;

fn ops(cx: &Cx, all: bool) -> Vec<Arc<OpInfo>> {
    cx.srv.ops.those(|i| all || !cx.srv.auth || i.users == cx.sess.users)
}
/// The open transactions that wait for their client.
pub(super) fn idle_docs(cx: &Cx, all: bool, me: &str, o: &mut Vec<u8>) {
    let mine = txn::user_of(&cx.sess.users);
    for t in cx.srv.db.sessions.told().iter().filter(|t| !t.busy) {
        if !all && cx.srv.auth && t.key[16..] != mine[..] {
            continue;
        }
        let d = o.begin();
        o.str("type", "idleSession");
        o.str("host", me);
        o.str("desc", "inactive transaction");
        put_session(&t.key, o);
        put_transaction(t, o);
        o.bool("waitingForLock", false);
        o.bool("active", false);
        o.doc("locks", EMPTY);
        o.doc("lockStats", EMPTY);
        o.end(d);
    }
}
fn put_session(k: &txn::Key, o: &mut Vec<u8>) {
    let s = o.begin_el(DOC, b"lsid");
    o.bin("id", 4, &k[..16]);
    o.bin("uid", 0, &k[16..]);
    o.end(s);
}
/// What an open transaction is and how long it has been open.
fn put_transaction(x: &txn::Told, o: &mut Vec<u8>) {
    let t = o.begin_el(DOC, b"transaction");
    let p = o.begin_el(DOC, b"parameters");
    o.i64("txnNumber", x.num);
    o.i32("txnRetryCounter", 0);
    o.bool("autocommit", false);
    let r = o.begin_el(DOC, b"readConcern");
    let given = !x.about.level.is_empty();
    o.str("level", if given { x.about.level } else { "local" });
    o.str("provenance", if given { "clientSupplied" } else { "implicitDefault" });
    o.end(r);
    o.end(p);
    o.raw(TS, b"readTimestamp", &x.about.at.to_le_bytes());
    let began = now_ms() - x.open.as_millis() as i64;
    let at = |ms| crate::types::date_format::iso(ms, "+00:00").unwrap_or_default();
    o.str("startWallClockTime", &at(began));
    let (open, active) = (x.open.as_micros() as i64, x.active.min(x.open).as_micros() as i64);
    o.i64("timeOpenMicros", open);
    o.i64("timeActiveMicros", active);
    o.i64("timeInactiveMicros", open - active);
    o.str("expiryTime", &at(began + txn::LIFETIME.load(Relaxed) as i64 * 1000));
    o.end(t);
}
/// Starts the description of a connection, up to the time.
fn who_doc(id: i64, who: &Who, active: bool, start: i64, me: &str, o: &mut Vec<u8>) {
    o.str("type", "op");
    o.str("host", me);
    o.str("desc", &format!("conn{id}"));
    o.int("connectionId", id);
    o.str("client", &who.addr);
    if !who.app().is_empty() {
        o.str("appName", who.app());
    }
    if let Some(a) = who.about.get() {
        o.doc("clientMetadata", a);
    }
    o.bool("active", active);
    let at = crate::types::date_format::iso(start, "+00:00").unwrap_or_default();
    o.str("currentOpTime", &at);
    o.bool("isFromUserConnection", true);
    o.bool("isFromPriorityPortConnection", false);
    o.bool("threaded", true);
}
fn op_doc(i: &OpInfo, open: &[txn::Told], me: &str, o: &mut Vec<u8>) {
    let d = o.begin();
    let us = i.start.elapsed();
    who_doc(i.conn, &i.who, true, now_ms() - us.as_millis() as i64, me, o);
    if !i.users.is_empty() {
        put_users(o, "effectiveUsers", &i.users);
    }
    o.int("opid", i.id);
    let key = get(&i.command, b"lsid").filter(|s| s.t == DOC).and_then(|s| txn::key(&i.users, s.v).ok());
    if let Some(k) = &key {
        put_session(k, o);
    }
    o.i64("secs_running", us.as_secs() as i64);
    o.i64("microsecs_running", us.as_micros() as i64);
    o.str("op", i.kind);
    o.str("ns", &i.ns);
    o.bool("redacted", false);
    o.doc("command", &i.command);
    let cursor = i.cursor.lock().unwrap().clone();
    if matches!(i.kind, "query" | "getmore") || get(&i.command, b"aggregate").is_some() {
        o.str("queryFramework", "classic");
    }
    if !cursor.1.is_empty() {
        o.str("planSummary", &cursor.0);
        o.doc("cursor", &cursor.1);
    }
    let shape = seen::hash_of(&i.command, &i.ns);
    o.i32("numYields", 0);
    o.i32("numInterruptChecks", 0);
    o.bool("priorityLowered", false);
    o.bool("wasMarkedNonDeprioritizable", false);
    o.i64("totalTimeQueuedMicros", 0);
    o.i32("totalAdmissions", 0);
    o.bool("wasLoadShed", false);
    o.bool("wasDeprioritized", false);
    o.doc("queues", EMPTY);
    o.raw(NULL, b"currentQueue", &[]);
    if let Some(s) = shape {
        o.str("queryShapeHash", &s);
    }
    // (only a command that is part of it, not one that merely uses the session)
    let part = !opt_bool(&i.command, "autocommit", true);
    if let Some(t) = key.filter(|_| part).and_then(|k| open.iter().find(|t| t.busy && t.key == k)) {
        put_transaction(t, o);
    }
    o.doc("locks", EMPTY);
    let locked = waiting::put_now(&i.waits, o);
    o.bool("waitingForLock", locked);
    o.doc("lockStats", EMPTY);
    o.bool("waitingForFlowControl", false);
    o.doc("flowControlStats", EMPTY);
    if i.killed.load(Relaxed) {
        o.bool("killPending", true);
    }
    o.end(d);
}
pub(super) fn current_op(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let own = opt_bool(cx.body, "$ownOps", false);
    if !own {
        cx.need(On::Cluster, "inprog")?;
    }
    // everything that is not an option of its own is a test for the operations
    let mut f = vec![];
    let d = f.begin();
    iter(cx.body).skip(1).filter(|e| !crate::commands::cmd::generic(e.key) && !matches!(e.key, b"$ownOps" | b"$all" | b"$truncateOps")).for_each(|e| f.el(&e));
    f.end(d);
    let f = query::parse(&f)?;
    let all = running(cx, !own, !own && get(cx.body, b"$all").is_some_and(|a| a.truthy()));
    let a = o.begin_el(ARRAY, b"inprog");
    all.iter().filter(|x| f.matches(x)).enumerate().for_each(|(n, x)| o.raw(DOC, &idx(n), x));
    o.end(a);
    if gate::locked() {
        o.bool("fsyncLock", true);
        o.str("info", "use db.fsyncUnlock() to terminate the fsync write/snapshot lock");
    }
    Ok(())
}
/// Descriptions of what runs, and of connections that do nothing.
pub(super) fn running(cx: &Cx, all: bool, idle: bool) -> Vec<Vec<u8>> {
    let me = cx.srv.host();
    let ops = ops(cx, all);
    let open = if ops.iter().any(|i| !opt_bool(&i.command, "autocommit", true)) { cx.srv.db.sessions.told() } else { vec![] };
    let mut v = vec![];
    for i in &ops {
        let mut x = vec![];
        op_doc(i, &open, &me, &mut x);
        v.push(x);
    }
    if idle {
        for (id, who) in cx.srv.clients.those(|id| !ops.iter().any(|i| i.conn == id)) {
            if !all && cx.srv.auth && *who.users.lock().unwrap_or_else(|e| e.into_inner()) != cx.sess.users {
                continue;
            }
            let mut x = vec![];
            let d = x.begin();
            who_doc(id, &who, false, now_ms(), &me, &mut x);
            x.end(d);
            v.push(x);
        }
    }
    v
}
pub(super) fn kill_op(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let e = get(cx.body, b"op");
    let mut ids = vec![];
    for e in e.iter().flat_map(|e| if e.t == ARRAY { e.items().collect() } else { vec![*e] }) {
        if !e.is_num() {
            ids.clear();
            break;
        }
        let n = e.as_f64();
        if n.fract() != 0.0 {
            return bad(format!("Expected field \"op\" to have a value exactly representable as a 64-bit integer, but found op: {}", json(&e)));
        }
        if !(-2147483648.0..2147483648.0).contains(&n) {
            return err(26823, format!("invalid op : {n}. Op ID cannot be represented with 32 bits"));
        }
        ids.push(n as i64);
    }
    if ids.is_empty() {
        return err(12212701, "\"op\" field must be a number or an array of numbers");
    }
    for id in ids {
        let op = cx.srv.ops.get(id);
        if !op.as_ref().is_some_and(|i| !cx.sess.users.is_empty() && i.users == cx.sess.users) {
            cx.need(On::Cluster, "killop")?;
        }
        if let Some(i) = op {
            i.killed.store(true, Relaxed);
        }
    }
    o.str("info", "attempting to kill op");
    Ok(())
}

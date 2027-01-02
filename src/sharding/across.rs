//! Transactions as a router sees them. It opens one on each shard with the first statement that goes there, and in the end has
//! them all committed, or none.
use crate::types::bson::*;
use crate::commands::cmd::Cx;
use crate::commands::table;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::sharding::mesh::{self, Mesh};
use crate::types::bson::doc;
use crate::sharding::router::{self, again};
use crate::sharding::shard::put_majority;
use crate::commands::transactions;
use crate::storage::txn::Key;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A session nobody has used for this long is forgotten.
const IDLE: Duration = Duration::from_secs(30 * 60);
const LONG: Duration = Duration::from_secs(24 * 3600);

struct Shard {
    name: String,
    wrote: bool,
}
#[derive(Clone, Copy, PartialEq)]
enum State {
    Open,
    Committed,
    Aborted,
}
pub struct Txn {
    num: i64,
    state: State,
    /// The shards it has been to, in that order.
    shards: Vec<Shard>,
    /// What the first statement on each shard says about reading.
    concern: Vec<u8>,
    /// The cluster time when it began here.
    began: u64,
    used: Instant,
    /// Has it taken a document from one shard and given it to another?
    homed: bool,
    /// Those that only read have ended their part. After that the others may have committed.
    read: bool,
}
#[derive(Default)]
pub struct Txns(Mutex<HashMap<Key, Arc<Mutex<Txn>>>>);
impl Txns {
    pub fn expire(&self) {
        self.0.lock().unwrap().retain(|_, t| Arc::strong_count(t) > 1 || t.lock().unwrap().used.elapsed() < IDLE);
    }
    /// Ends what these users have open, who are no longer there. The shards are told as well.
    pub fn end_of(&self, m: &Mesh, users: &[Vec<u8>]) {
        let all: Vec<(Key, Arc<Mutex<Txn>>)> = self.0.lock().unwrap().iter().filter(|(k, _)| users.iter().any(|u| k[16..] == u[..])).map(|(k, t)| (*k, t.clone())).collect();
        for (k, t) in all {
            let (shards, num) = {
                let mut t = t.lock().unwrap();
                if t.state != State::Open {
                    continue;
                }
                t.state = State::Aborted;
                (names(&t), t.num)
            };
            let b = doc(|o| {
                o.i32("abortTransaction", 1);
                let s = o.begin_el(DOC, b"lsid");
                o.bin("id", 4, &k[..16]);
                o.bin("uid", 0, &k[16..]);
                o.end(s);
                o.i64("txnNumber", num);
                o.bool("autocommit", false);
                m.put_common(o, "admin");
            });
            tell_all(m, &shards, &b);
        }
    }
    /// Has this session's transaction given a document to another shard?
    pub fn homed(&self, session: &Key) -> bool {
        self.0.lock().unwrap().get(session).is_some_and(|t| t.lock().unwrap().homed)
    }
}
thread_local! {
    /// The transaction of the running command. Of the thread, because what goes to a shard is dressed for it far below the
    /// command. `enter` brings it and `leave` takes it away.
    static NOW: RefCell<Option<Arc<Mutex<Txn>>>> = const { RefCell::new(None) };
}
fn now() -> Option<Arc<Mutex<Txn>>> {
    NOW.with_borrow(Clone::clone)
}
/// Does the command that runs belong to a transaction?
pub fn on() -> bool {
    NOW.with_borrow(Option::is_some)
}
fn aborted<T>(num: i64) -> Res<T> {
    err(NO_SUCH_TRANSACTION, format!("Transaction with {{ txnNumber: {num} }} has been aborted."))
}

/// Finds the transaction a command belongs to, or begins it.
pub fn enter(cx: &mut Cx) -> Res<()> {
    NOW.set(None);
    let Some((key, num, true, start)) = transactions::asked(cx)? else { return Ok(()) };
    let ends = cx.command.ends_txn();
    let all = &cx.srv.cluster().txns.0;
    let there = all.lock().unwrap().get(&key).cloned();
    let was = there.as_ref().map_or(-1, |t| t.lock().unwrap().num);
    if num < was {
        return err(TRANSACTION_TOO_OLD, format!("txnNumber {num} is less than last txnNumber {was} seen in session {}", hex(&key[..16])));
    }
    if start {
        if num == was {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("txnNumber {num} for session {} already started", hex(&key[..16])));
        }
        if let Some(t) = there {
            let mut t = t.lock().unwrap();
            if t.state == State::Open {
                // it was given up
                t.state = State::Aborted;
                let old = names(&t);
                drop(t);
                abort(cx, &old, was);
            }
        }
        let rc = opt_doc(cx.body, "readConcern");
        let whole = opt_str(rc, "level") == Some("snapshot") && get(rc, b"atClusterTime").is_none();
        let now = cx.srv.cluster().time()?;
        let concern = doc(|o| {
            iter(rc).filter(|x| !(whole && x.key == b"afterClusterTime")).for_each(|x| o.el(&x));
            if whole {
                // the same moment on all shards
                o.raw(TS, b"atClusterTime", &now.to_le_bytes());
            }
        });
        let t = Arc::new(Mutex::new(Txn { num, state: State::Open, shards: vec![], concern, began: now, used: Instant::now(), homed: false, read: false }));
        all.lock().unwrap().insert(key, t.clone());
        NOW.set(Some(t));
        return transactions::fits(cx);
    }
    let Some(t) = there.filter(|_| num == was) else {
        if cx.name == "commitTransaction" {
            return Ok(()); // another router may have begun it
        }
        return err(NO_SUCH_TRANSACTION, format!("cannot continue txnId {was} for session {} with txnId {num}", hex(&key[..16])));
    };
    let state = {
        let mut t = t.lock().unwrap();
        t.used = Instant::now();
        t.state
    };
    match state {
        State::Aborted => return aborted(num),
        State::Committed if cx.name != "commitTransaction" => return err(TRANSACTION_COMMITTED, format!("Transaction with {{ txnNumber: {num} }} has been committed.")),
        _ => {}
    }
    NOW.set(Some(t));
    if ends { Ok(()) } else { transactions::fits(cx) }
}
fn names(t: &Txn) -> Vec<String> {
    t.shards.iter().map(|s| s.name.clone()).collect()
}
/// Ends the command's part in it. A statement that failed ends the transaction.
pub fn leave(cx: &Cx, failed: bool) {
    let Some(t) = NOW.take() else { return };
    if !failed || cx.command.ends_txn() {
        return;
    }
    let (old, num) = {
        let mut t = t.lock().unwrap();
        if t.state != State::Open {
            return;
        }
        t.state = State::Aborted;
        (names(&t), t.num)
    };
    abort(cx, &old, num);
}
fn put_session(cx: &Cx, o: &mut Vec<u8>, num: i64) {
    if let Some(s) = get(cx.body, b"lsid") {
        o.el(&s);
    }
    o.i64("txnNumber", num);
    o.bool("autocommit", false);
}
/// Ends it on these shards. One that cannot be reached ends it by itself after a while.
fn abort(cx: &Cx, shards: &[String], num: i64) {
    let b = doc(|o| {
        o.i32("abortTransaction", 1);
        put_session(cx, o, num);
        cx.srv.cluster().put_common(o, "admin");
    });
    tell_all(cx.srv.cluster(), shards, &b);
}
fn tell_all(m: &Mesh, shards: &[String], b: &[u8]) {
    let to: Vec<(&str, Vec<u8>)> = shards.iter().map(|s| (&s[..], b.to_vec())).collect();
    crate::base::work::aside(Duration::from_secs(5), || router::send_all(m, &to, false));
}

/// Ends the open transactions of sessions that are killed: here, and on the shards, which look for them by `pattern`.
pub fn kill(cx: &mut Cx, which: &dyn Fn(&Key) -> bool, pattern: &[u8]) -> Res<()> {
    cx.run.heavy()?;
    let m = cx.srv.cluster();
    // (not with the list locked: a statement of theirs may hold one of them for long)
    let mine: Vec<_> = m.txns.0.lock().unwrap().iter().filter(|(k, _)| which(k)).map(|(_, t)| t.clone()).collect();
    for t in mine {
        let mut t = t.lock().unwrap();
        if t.state == State::Open {
            t.state = State::Aborted;
        }
    }
    let b = doc(|o| {
        o.raw(ARRAY, b"killAllSessionsByPattern", pattern);
        m.put_common(o, "admin");
    });
    router::know_shards(m)?;
    let shards = m.shards();
    let to: Vec<(&str, Vec<u8>)> = shards.iter().map(|s| (&s[..], b.clone())).collect();
    router::send_all(m, &to, false).into_iter().try_for_each(|r| r.and_then(mesh::good).map(|_| ()))
}

/// A command on its way to a shard as that has to get it. True: it opens the transaction there. `more`: others get a part of it meanwhile, so
/// the transaction may be open there before this shard has looked where things are.
pub fn dress<'a>(shard: &str, body: &'a [u8], more: bool) -> (Cow<'a, [u8]>, bool) {
    let Some(t) = now().filter(|_| get(body, b"autocommit").is_some()) else { return (body.into(), false) };
    let mut t = t.lock().unwrap();
    let command = iter(body).next().and_then(|e| table::named(std::str::from_utf8(e.key).ok()?));
    let writes = command.is_some_and(|c| c.is_retryable() || matches!(c.name, "create" | "createIndexes"));
    let first = match t.shards.iter_mut().find(|s| s.name == shard) {
        Some(s) => {
            s.wrote |= writes;
            false
        }
        None => {
            t.shards.push(Shard { name: shard.into(), wrote: writes });
            true
        }
    };
    let d = doc(|o| {
        iter(body).filter(|e| !matches!(e.key, b"startTransaction" | b"readConcern")).for_each(|e| o.el(&e));
        if first {
            o.bool("startTransaction", true);
            if !is_empty(&t.concern) {
                o.doc("readConcern", &t.concern);
            }
        }
        // what it has read on one shard must not have come to another one since, where it might have changed again
        if t.began > 0 {
            o.raw(TS, b"_began", &t.began.to_le_bytes());
        }
        if more || !first || t.shards.len() > 1 {
            o.bool("_open", true);
        }
    });
    (d.into(), first)
}
/// The shard did not take the statement that was to open the transaction there: the router's idea of its place was wrong.
pub fn undo(shard: &str, code: i32) {
    if let Some(t) = now().filter(|_| again(code)) {
        t.lock().unwrap().shards.retain(|s| s.name != shard);
    }
}
/// Is this a statement of a transaction that has something open on a shard already?
pub fn begun() -> bool {
    now().is_some_and(|t| !t.lock().unwrap().shards.is_empty())
}
/// The running statement has given a document to another shard.
pub fn note_homed() {
    if let Some(t) = now() {
        t.lock().unwrap().homed = true;
    }
}
/// Where to ask later what became of it: empty when it has only read.
pub fn put_token(o: &mut Vec<u8>) {
    if let Some(t) = now() {
        let d = o.begin_el(DOC, b"recoveryToken");
        if let Some(s) = t.lock().unwrap().shards.iter().find(|s| s.wrote) {
            o.str("recoveryShardId", &s.name);
        }
        o.end(d);
    }
}

pub fn end(cx: &mut Cx, m: &Mesh, o: &mut Vec<u8>) -> Res<()> {
    let num = opt_int(cx.body, "txnNumber", 0);
    let Some(t) = now() else {
        let Some(token) = get(cx.body, b"recoveryToken").filter(|t| t.t == DOC) else {
            return err(50940, "Cannot recover the transaction decision without a recoveryToken");
        };
        let Some(at) = opt_str(token.v, "recoveryShardId") else {
            return err(NO_SUCH_TRANSACTION, "Recovery token is empty, meaning the transaction only performed reads and can be safely retried");
        };
        let at = at.to_string();
        if m.set(&at).is_err() {
            router::know_shards(m)?;
        }
        return ask(cx, m, &at, num, &[]);
    };
    let (readers, writers): (Vec<String>, Vec<String>) = {
        let t = t.lock().unwrap();
        let part = |w: bool| t.shards.iter().filter(|s| s.wrote == w).map(|s| s.name.clone()).collect();
        (part(false), part(true))
    };
    if cx.name == "abortTransaction" {
        t.lock().unwrap().state = State::Aborted;
        if readers.is_empty() && writers.is_empty() {
            return err(NO_SUCH_TRANSACTION, "no known command has been sent by this router for this transaction");
        }
        abort(cx, &[writers, readers].concat(), num);
        return Ok(());
    }
    // sent again, it leads to the same answer
    t.lock().unwrap().state = State::Committed;
    let over = |e: &Err| matches!(e.code, NO_SUCH_TRANSACTION | crate::base::err::WRITE_CONFLICT);
    let b = commit_command(cx, num);
    // sent again after that, it must not ask them once more: they may have forgotten it, and say so
    if !t.lock().unwrap().read
        && let Err(e) = end_reads(m, &b, &readers)
    {
        if over(&e) {
            t.lock().unwrap().state = State::Aborted;
            abort(cx, &[writers, readers].concat(), num);
        }
        return Err(e);
    }
    t.lock().unwrap().read = true;
    let r = commit(cx, m, num, b, &writers, o);
    if r.as_ref().is_err_and(over) {
        t.lock().unwrap().state = State::Aborted;
    }
    r
}
/// What ends a transaction on a shard that decides for itself.
fn commit_command(cx: &Cx, num: i64) -> Vec<u8> {
    doc(|o| {
        o.i32("commitTransaction", 1);
        put_session(cx, o, num);
        for k in ["writeConcern", "maxTimeMS", "comment"] {
            if let Some(e) = get(cx.body, k.as_bytes()) {
                o.el(&e);
            }
        }
        cx.srv.cluster().put_common(o, "admin");
    })
}
/// Ends it where it only read, which can fail without harm.
fn end_reads(m: &Mesh, b: &[u8], readers: &[String]) -> Res<()> {
    let to: Vec<(&str, Vec<u8>)> = readers.iter().map(|s| (&s[..], b.to_vec())).collect();
    router::send_all(m, &to, false).into_iter().try_for_each(|r| r.and_then(mesh::good).map(|_| ()))
}
fn commit(cx: &Cx, m: &Mesh, num: i64, b: Vec<u8>, writers: &[String], o: &mut Vec<u8>) -> Res<()> {
    match writers {
        [] => Ok(()),
        [one] => {
            let d = router::send_all(m, &[(one, b)], false).pop().unwrap().and_then(mesh::good)?;
            router::pass_on(&d, o);
            Ok(())
        }
        [first, ..] => ask(cx, m, first, num, writers),
    }
}
/// Has one shard see a transaction through on several, or say what became of it.
fn ask(cx: &Cx, m: &Mesh, at: &str, num: i64, shards: &[String]) -> Res<()> {
    let b = doc(|o| {
        o.i64("_commit", num);
        if let Some(s) = get(cx.body, b"lsid") {
            o.el(&El { key: b"session", ..s });
        }
        o.raw(ARRAY, b"shards", &V::array(shards.iter().map(|s| V::str(s))).b);
        mesh::put_left(o);
        put_majority(o);
        cx.srv.cluster().put_common(o, "admin");
    });
    m.set(at)?.ask(&b, crate::base::work::left().unwrap_or(LONG).min(Duration::from_secs(60))).map(|_| ())
}
/// Does the transaction have to be run again as a whole after this?
pub fn transient(code: i32) -> bool {
    again(code) || transactions::transient(code) || mesh::lost(code) || code == FAILED_TO_SATISFY_READ_PREFERENCE
}

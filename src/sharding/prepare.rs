//! Transactions that wrote on several shards. One of the shards sees them through: it asks all of them to promise that they
//! will commit. Who promises has written down what it takes, so that neither a crash nor another primary changes that. Once
//! all have promised, the shard in charge notes that the transaction is committed, and when; from then on it counts, whatever
//! happens. Without that note it does not: who has promised and hears nothing more asks, and the answer is no for good.
//!
//! The time is one that none of them has shown to anybody yet. Who wants to read at a time for which there is a promise waits
//! until it is known what became of it. So a transaction is there on all shards from one and the same moment on.
use crate::base::lock::Mutex;
use std::sync::MutexGuard;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Server};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::storage::log::{NOTE, Snap, in_term};
use crate::sharding::mesh;
use crate::storage::mvcc::{Change, Changes, Seen, View};
use crate::storage::oplog::{self, SessionPart, part_number, session_part};
use crate::sharding::shard::put_majority;
use crate::commands::state;
use crate::storage::store::{Coll, Db};
use crate::storage::txn::{self, Key, Kind, Open, PROMISED, Promise, agreed, piece, put_by};
use crate::commands::transactions;
use crate::base::clock::now_ms;
use crate::base::{report, work};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, Condvar};
use std::time::{Duration, Instant};

/// What a shard has decided about transactions it is in charge of. What it has promised is in `PROMISED`.
const DECIDED: &str = "config.decidedTransactions";
/// Bytes of a transaction's changes in one document.
const PIECE: usize = 12 << 20;
/// How long a promise stands before its shard asks what became of it.
const QUIET: Duration = Duration::from_secs(2);
const LONG: Duration = Duration::from_secs(20);
/// How long a client may ask what became of a transaction: as long as sessions last, and some more.
const KEPT: Duration = Duration::from_secs(40 * 60);

enum Run {
    Going,
    /// The answer was no, and will stay that.
    Refused(Instant),
}
/// The transactions that this shard is in charge of: which are being decided, and which it has refused.
#[derive(Default)]
pub struct Verdicts {
    runs: Mutex<HashMap<SessionPart, Run>>,
    ended: Condvar,
}
fn gone<T>(part: &SessionPart) -> Res<T> {
    err(NO_SUCH_TRANSACTION, format!("Transaction with {{ txnNumber: {} }} has been aborted.", part_number(part)))
}
/// The same about one that has been refused. Who asks for it late, when its session has gone on, hears that instead: it may have been committed long ago.
fn refused_for<T>(srv: &Server, part: &SessionPart) -> Res<T> {
    let was = srv.db.sessions.get(session(part)).lock().unwrap().num;
    if was > part_number(part) {
        return err(TRANSACTION_TOO_OLD, format!("Transaction number {} is too old: a newer one, {was}, has already started on this session.", part_number(part)));
    }
    gone(part)
}
fn session(part: &SessionPart) -> &Key {
    part.first_chunk().unwrap()
}
/// The transaction a command is about.
fn part_of(cx: &Cx) -> Res<SessionPart> {
    match cx.arg {
        El { t: BIN, v, .. } if v.len() == 61 => Ok(v[5..].try_into().unwrap()),
        _ => bad(format!("{} needs the session and number of a transaction", cx.name)),
    }
}
fn put_part(o: &mut Vec<u8>, name: &str, part: &SessionPart) {
    o.bin(name, 0, part);
}
// ---- the shard that promises ----

/// Has the open transaction of a session promise to commit. Gives the earliest time it can do that; 0: it has nothing to do.
pub fn prepare(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let part = part_of(cx)?;
    let (by, term) = (opt_str(cx.body, "by").unwrap_or("").to_string(), opt_int(cx.body, "term", 0));
    let Some(own) = cx.srv.db.log.writing() else { return err(NOT_PRIMARY, "not primary") };
    let db = &cx.srv.db;
    let state = db.sessions.get(session(&part));
    let open = loop {
        let mut s = state.lock().unwrap();
        if s.busy {
            drop(s);
            db.wait()?;
            continue;
        }
        if s.num != part_number(&part) {
            return gone(&part);
        }
        match std::mem::take(&mut s.kind) {
            Kind::Open(x) => {
                s.busy = true;
                break x;
            }
            k => {
                s.kind = k;
                match s.kind {
                    Kind::Prepared(_) => {
                        let newer = db.sessions.promises.term(&part).is_some_and(|t| t < term);
                        let Some(from) = db.sessions.promises.again(&part, term) else { return gone(&part) };
                        if newer {
                            // (busy instead of locked: it may wait)
                            s.busy = true;
                            drop(s);
                            let r = add(db, &part, |o| o.i64("term", term));
                            state.lock().unwrap().done();
                            db.one_ended();
                            r?;
                        }
                        o.raw(TS, b"at", &from.to_le_bytes());
                        return Ok(());
                    }
                    // told before, by a run that nobody saw the end of; or it only read
                    Kind::Committed(_) => {
                        o.raw(TS, b"at", &0u64.to_le_bytes());
                        return Ok(());
                    }
                    _ => return gone(&part),
                }
            }
        }
    };
    let r = promise(db, &part, &open, by, term);
    // (what ends a transaction may wait, which nobody does with the session locked)
    if r.is_err() {
        txn::abort(db, &open);
    }
    let mut s = state.lock().unwrap();
    let doomed = std::mem::take(&mut s.doomed);
    if doomed && r.as_ref().is_ok_and(|p| *p > 0) {
        drop(s);
        forget(db, &part);
        txn::let_go(db, &part, &open);
        s = state.lock().unwrap();
        s.doomed = false;
    }
    let r = match r {
        Ok(0) if db.log.writing() != Some(own) => {
            s.kind = Kind::Aborted;
            err(NOT_PRIMARY, "not primary any more")
        }
        Ok(0) => {
            s.kind = Kind::Committed(0);
            Ok(0)
        }
        Ok(_) if doomed => {
            s.kind = Kind::Aborted;
            gone(&part)
        }
        Ok(p) => {
            s.kind = Kind::Prepared(open);
            Ok(p)
        }
        Err(e) => {
            s.kind = Kind::Aborted;
            Err(e)
        }
    };
    s.done();
    drop(s);
    db.one_ended();
    o.raw(TS, b"at", &r?.to_le_bytes());
    Ok(())
}
fn promise(db: &Arc<Db>, part: &SessionPart, open: &Open, by: String, term: i64) -> Res<u64> {
    let c = open.view.txn.as_ref().unwrap();
    if !c.made.lock().unwrap().is_empty() {
        return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, "Cannot create new collections or indexes in a transaction that writes to several shards");
    }
    if c.ops.lock().unwrap().is_empty() {
        c.settle(db);
        db.sessions.committed.fetch_add(1, Relaxed);
        return Ok(0);
    }
    let colls = c.changed();
    let mut held: Vec<&Arc<Coll>> = vec![];
    let r = (|| {
        for x in &colls {
            let d = x.change()?;
            if x.is_dropped() || x.altered() > open.view.snap.ts || d.idx.iter().any(|i| !i.done()) {
                return err(WRITE_CONFLICT, format!("Caused by :: the indexes of {} have changed :: Please retry your operation or multi-document transaction.", x.ns));
            }
            x.promise();
            held.push(x);
        }
        let from = db.sessions.promises.make(&db.log, part, &by, term);
        let all = written(c, &colls);
        let n = all.len().div_ceil(PIECE).max(1);
        for (i, b) in all.chunks(PIECE).enumerate() {
            let d = doc(|o| {
                o.str("_id", &piece(part, i));
                put_part(o, "txn", part);
                o.raw(TS, b"from", &from.to_le_bytes());
                o.str("by", &by);
                o.i64("term", term);
                o.i32("pieces", n as i32);
                o.raw(BIN, b"changes", &[&(b.len() as u32).to_le_bytes()[..], &[0], b].concat());
            });
            state::keep(db, PROMISED, &piece(part, i), Some(&d))?;
        }
        Ok(db.sessions.promises.stands(&db.log, part))
    })();
    if r.is_err() {
        held.iter().for_each(|x| x.unpromise());
        db.sessions.promises.drop(part);
        forget(db, part);
    }
    r
}
/// Notes something more about a promise, in its first document.
fn add(db: &Db, part: &SessionPart, what: impl FnOnce(&mut Vec<u8>)) -> Res<()> {
    let id = piece(part, 0);
    let Some(d) = state::one(db, PROMISED, &id)? else { return err(NOT_PRIMARY, "the promise is not there any more") };
    let new = doc(|o| {
        iter(&d).filter(|e| !matches!(e.key, b"term" | b"at")).for_each(|e| o.el(&e));
        get(&d, b"at").iter().for_each(|e| o.el(e));
        what(o);
    });
    state::keep(db, PROMISED, &id, Some(&new))
}
/// A transaction's changes, for `reopen`.
fn written(c: &Changes, colls: &[Arc<Coll>]) -> Vec<u8> {
    let mut o = vec![];
    for op in c.ops.lock().unwrap().iter() {
        let ns = colls.iter().find(|c| c.id == op.coll).map_or("", |c| &c.ns);
        let d = o.begin();
        o.str("ns", ns);
        let (k, v) = match &op.kind {
            Change::Insert(d) => ("i", &d[..]),
            Change::Replace(d) => ("u", &d[..]),
            Change::Remove(d) => ("d", &d[..]),
        };
        o.doc(k, v);
        o.i64("flags", op.flags as i64);
        o.raw(BIN, b"extras", &[&(op.extras.len() as u32).to_le_bytes()[..], &[0], &op.extras].concat());
        o.end(d);
    }
    o
}
/// Drops what was written down for a transaction, which is over.
fn forget(db: &Db, part: &SessionPart) {
    for i in 0.. {
        let id = piece(part, i);
        match state::one(db, PROMISED, &id) {
            Ok(Some(_)) if state::keep(db, PROMISED, &id, None).is_ok() => {}
            _ => return, // the rest goes when someone looks for leftovers
        }
    }
}
/// Carries out what was decided: `at` is when the transaction commits, None: never.
pub fn decide(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let part = part_of(cx)?;
    if !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    let at = get(cx.body, b"at").filter(|e| e.t == TS).map(|e| rd64(e.v));
    let now = carry_out(cx.srv, &part, at, opt_int(cx.body, "term", i64::MAX))?;
    if at.is_some() && !now {
        // who asks forgets the transaction after this answer. So it has to be as certain here as if it had been done just now
        sure(cx.srv)?;
    }
    Ok(())
}
/// Ends the transaction if it is open and has promised nothing.
fn give_up(srv: &Server, part: &SessionPart) -> Res<()> {
    let db = &srv.db;
    let state = db.sessions.get(session(part));
    let mut s = state.lock().unwrap();
    if s.busy || s.num != part_number(part) || !matches!(s.kind, Kind::Open(_)) {
        return Ok(());
    }
    let Kind::Open(x) = std::mem::take(&mut s.kind) else { unreachable!() };
    s.busy = true;
    drop(s);
    txn::abort(db, &x);
    let mut s = state.lock().unwrap();
    s.kind = Kind::Aborted;
    s.doomed = false;
    s.done();
    drop(s);
    db.one_ended();
    Ok(())
}
/// Gives whether there was anything left to do.
fn carry_out(srv: &Server, part: &SessionPart, at: Option<u64>, term: i64) -> Res<bool> {
    let db = &srv.db;
    let state = db.sessions.get(session(part));
    let open = loop {
        let mut s = state.lock().unwrap();
        if s.busy {
            drop(s);
            db.wait()?;
            continue;
        }
        if at.is_some() && !matches!(s.kind, Kind::Prepared(_)) {
            // Is it done, or has this member only put the promise by because it is not primary any more? (It ceases to write before it does that)
            let done = s.num == part_number(part) && matches!(s.kind, Kind::Committed(_));
            if !done && state::one(db, PROMISED, &piece(part, 0))?.is_some() || !db.log.can_write() {
                return err(NOT_PRIMARY, "this member is not the one that keeps the promise");
            }
        }
        if s.num != part_number(part) {
            return Ok(false); // long over
        }
        match std::mem::take(&mut s.kind) {
            Kind::Prepared(x) => {
                // a primary that has been replaced may still try to take back what the new one goes on with
                if at.is_none() && db.sessions.promises.term(part).is_some_and(|t| t > term) {
                    s.kind = Kind::Prepared(x);
                    return err(NO_SUCH_TRANSACTION, "a newer primary is in charge of this transaction");
                }
                s.busy = true;
                break x;
            }
            Kind::Open(x) if at.is_none() => {
                s.busy = true;
                drop(s);
                txn::abort(db, &x);
                let mut s = state.lock().unwrap();
                s.kind = Kind::Aborted;
                s.doomed = false;
                s.done();
                drop(s);
                db.one_ended();
                return Ok(true);
            }
            k => {
                s.kind = k;
                return if at.is_some() && matches!(s.kind, Kind::Open(_) | Kind::Aborted) { err(NO_SUCH_TRANSACTION, "the transaction has not promised to commit") } else { Ok(false) };
            }
        }
    };
    let r = match at {
        Some(t) => {
            db.log.advance(t);
            let c = open.view.txn.as_ref().unwrap();
            let colls = c.changed();
            // (other members learn from this at which time it is there, and a later primary what was decided)
            let noted = || if agreed(db, part).is_some() { Ok(()) } else { add(db, part, |o| {
                db.sessions.promises.term(part).iter().for_each(|n| o.i64("term", *n));
                o.raw(TS, b"at", &t.to_le_bytes());
            }) };
            txn::reach(&db.log, t, "commit").and_then(|_| noted()).and_then(|_| c.commit(db, open.view.snap.ts, part, Some(t))).inspect(|_| {
                colls.iter().for_each(|x| x.unpromise());
                db.sessions.promises.drop(part);
                db.sessions.committed.fetch_add(1, Relaxed);
            })
        }
        None => {
            txn::let_go(db, part, &open);
            db.sessions.aborted.fetch_add(1, Relaxed);
            Ok(0)
        }
    };
    let mut s = state.lock().unwrap();
    s.doomed = false;
    let r = match r {
        Ok(ts) => {
            s.kind = if at.is_some() { Kind::Committed(ts) } else { Kind::Aborted };
            forget(db, part);
            Ok(true)
        }
        Err(e) if db.log.can_write() => {
            s.kind = Kind::Prepared(open);
            Err(e)
        }
        Err(e) => {
            txn::let_go(db, part, &open);
            s.kind = Kind::None;
            Err(e)
        }
    };
    s.done();
    drop(s);
    db.one_ended();
    r
}
/// Takes up the promises of the primary before this one. Nobody can write yet.
pub fn reopen(srv: &Server) -> Res<()> {
    let db = &srv.db;
    // what this member once refused, another may have allowed since
    srv.cluster().shard.verdicts.runs.lock().unwrap().retain(|_, r| matches!(r, Run::Going));
    // and that one had nothing to change here is known to this member alone: the others may have refused it meanwhile
    for (_, s) in db.sessions.pick(|s| !s.busy && matches!(s.kind, Kind::Committed(0))) {
        let mut s = s.lock().unwrap();
        if !s.busy && matches!(s.kind, Kind::Committed(0)) {
            s.kind = Kind::Aborted;
        }
    }
    if db.coll(PROMISED)?.is_none() {
        return Ok(());
    }
    let mut all: BTreeMap<SessionPart, Vec<Vec<u8>>> = BTreeMap::new();
    for d in state::rows(srv, PROMISED, vec![])? {
        if let Some(part) = get(&d, b"txn").and_then(|e| SessionPart::try_from(e.v.get(5..)?).ok()) {
            all.entry(part).or_default().push(d);
        }
    }
    // Somebody may be carrying out one of them, and gives it back when that is done. Whatever else runs has promised nothing, and may take long.
    for part in all.keys() {
        drop(idle(&db.sessions.get(session(part)), part)?);
    }
    put_by(db);
    for (part, mut docs) in all {
        docs.sort_by_key(|d| opt_str(d, "_id").and_then(|s| s.rsplit('.').next()).and_then(|s| s.parse::<u32>().ok()));
        let state = db.sessions.get(session(&part));
        let Some(mut s) = idle(&state, &part)? else { continue };
        // fewer than there were: the promise was never given, or it is over already
        let whole = docs.len() as i64 == opt_int(&docs[0], "pieces", 0);
        if !whole || s.num == part_number(&part) && matches!(s.kind, Kind::Committed(_)) {
            continue;
        }
        let Some(snap) = db.log.snapshot(None) else { continue };
        let changes: Vec<u8> = docs.iter().filter_map(|d| get(d, b"changes")).flat_map(|e| e.v[5..].to_vec()).collect();
        let open = again(srv, snap, &changes)?;
        let from = get(&docs[0], b"from").map_or(0, |e| rd64(e.v));
        let p = Promise { from, told: db.log.last().ts.max(from), by: opt_str(&docs[0], "by").unwrap_or("").into(), term: opt_int(&docs[0], "term", 0) };
        db.sessions.promises.take_up(&part, p);
        (s.num, s.kind) = (part_number(&part), Kind::Prepared(Box::new(open)));
        s.done();
    }
    Ok(())
}
/// Waits until nobody has the session in hand. Nothing can be written here at this time, so that is soon. None: it has gone on to something newer,
/// so that this transaction is over.
fn idle<'a>(state: &'a Mutex<txn::State>, part: &SessionPart) -> Res<Option<MutexGuard<'a, txn::State>>> {
    let end = Instant::now() + Duration::from_secs(2);
    loop {
        let s = state.lock().unwrap();
        if s.num > part_number(part) {
            return Ok(None);
        }
        if !s.busy {
            return Ok(Some(s));
        }
        drop(s);
        if Instant::now() > end {
            return err(LOCK_TIMEOUT, "a transaction that has promised to commit is still in use here");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
/// Makes the changes of a transaction once more, up to its promise. Nothing is left of them if that fails.
fn again(srv: &Server, snap: Snap, ops: &[u8]) -> Res<Open> {
    let c = Changes::new(srv.db.sessions.id());
    let names = redo(srv, &c, &snap, ops).inspect_err(|_| c.settle(&srv.db))?;
    c.changed().iter().for_each(|x| x.promise());
    let shard = &srv.cluster().shard;
    let keeps = names.iter().flat_map(|n| [shard.hold(n), shard.hold(n.split('.').next().unwrap())]).map(|p| Box::new(p) as _).collect();
    Ok(Open { view: View { snap, txn: Some(Arc::new(c)), told: false }, started: Instant::now(), level: String::new(), api: String::new(), _counts: None, keeps })
}
/// Gives the names of the collections.
fn redo<'a>(srv: &Server, c: &Changes, snap: &Snap, ops: &'a [u8]) -> Res<Vec<&'a str>> {
    let db = &srv.db;
    let mut names = vec![];
    for d in crate::pipeline::docs::docs(ops) {
        let ns = opt_str(d, "ns").unwrap_or("");
        let lost = || err(INTERNAL_ERROR, format!("a transaction that has promised to commit cannot be taken up again: {ns}"));
        let Some(x) = c.coll(db, ns, snap.ts)? else { return lost() };
        if !names.contains(&ns) {
            names.push(ns);
        }
        let mut data = x.change()?;
        let find = |data: &crate::storage::store::Data, id: &El| {
            let over = c.over(x.id);
            let seen = Seen { d: data, log: &db.log, ts: snap.ts, over: over.as_deref() };
            seen.find(id).and_then(|r| Some((r, seen.doc(r)?.to_vec())))
        };
        let new = get(d, b"i").or(get(d, b"u")).or(get(d, b"d")).unwrap_or(El::MISSING);
        let id = get(new.v, b"_id").unwrap_or(El::MISSING);
        match new.key {
            b"i" => _ = c.insert(&mut data, &db.log, &x, snap.ts, new.v)?,
            k => {
                let Some((rid, old)) = find(&data, &id) else { return lost() };
                if k == b"u" { c.replace(&mut data, &db.log, &x, snap.ts, rid, &old, new.v)? } else { c.remove(&mut data, &db.log, &x, snap.ts, rid, &old)? }
            }
        }
        drop(data);
        // the oplog is to say what it would have said
        if let Some(op) = c.ops.lock().unwrap().last_mut() {
            op.flags = opt_int(d, "flags", 0) as u32;
            op.extras = get(d, b"extras").map_or(vec![], |e| e.v[5..].to_vec());
        }
    }
    Ok(names)
}

// ---- the shard in charge ----

/// Commits a transaction on all the shards it wrote to. Without their names: says what became of it, which is nothing unless
/// it was decided before.
pub fn commit(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let srv = cx.srv;
    let Some(lsid) = get(cx.body, b"session").filter(|s| s.t == DOC) else { return bad("_commit needs a session") };
    let part = session_part(&txn::key(&cx.sess.users, lsid.v)?, cx.arg.as_i64().unwrap_or(0));
    let shards: Vec<String> = get(cx.body, b"shards").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect();
    let Some(run) = begin(srv, &part, shards.is_empty())? else { return Ok(()) };
    let (at, shards) = match &run.note {
        Some(d) => {
            sure(srv)?;
            if told(d).is_some() {
                return Ok(());
            }
            (get(d, b"at").map_or(0, |e| rd64(e.v)), to(d))
        }
        None => vote(srv, &run, &shards)?,
    };
    tell(srv, &part, at, &shards, None);
    Ok(())
}
/// When all shards had heard of it. Such a note stays for a while because nothing else here tells of the transaction.
fn told(d: &[u8]) -> Option<i64> {
    get(d, b"told").and_then(|t| t.as_i64())
}
fn to(d: &[u8]) -> Vec<String> {
    get(d, b"shards").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect()
}
/// The right to decide about a transaction. Only one thread has it at a time.
struct Charge<'a> {
    srv: &'a Server,
    part: SessionPart,
    /// The term in which it got the right. In another one it has to ask anew: another member may have decided in between.
    term: u32,
    /// It is committed: what the note says.
    note: Option<Vec<u8>>,
}
impl Drop for Charge<'_> {
    fn drop(&mut self) {
        let p = &self.srv.cluster().shard.verdicts;
        let mut r = p.runs.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(r.get(&self.part), Some(Run::Going)) {
            r.remove(&self.part);
        }
        r.retain(|_, x| !matches!(x, Run::Refused(t) if t.elapsed() > Duration::from_secs(600)));
        p.ended.notify_all();
    }
}
/// None: it is committed on all shards already. `refuse`: if nothing has been decided, the answer is no from now on.
fn begin<'a>(srv: &'a Server, part: &SessionPart, refuse: bool) -> Res<Option<Charge<'a>>> {
    let db = &srv.db;
    let Some(p) = srv.mesh.as_ref().map(|m| &m.shard.verdicts) else { return gone(part) };
    let mut runs = p.runs.lock().unwrap();
    loop {
        let Some(term) = db.log.writing() else { return err(NOT_PRIMARY, "not primary") };
        match runs.get(part) {
            Some(Run::Going) => {
                drop(p.ended.wait_timeout(runs, Duration::from_millis(50)).unwrap());
                work::look()?;
                runs = p.runs.lock().unwrap();
                continue;
            }
            Some(Run::Refused(_)) => {
                drop(runs);
                refused(srv, part, term)?;
                return refused_for(srv, part);
            }
            None => {}
        }
        let note = state::one(db, DECIDED, &hex(part))?;
        if note.is_none() {
            let state = db.sessions.get(session(part));
            let s = state.lock().unwrap();
            let here = s.num == part_number(part);
            if here && matches!(s.kind, Kind::Committed(1..)) {
                drop((s, runs));
                sure(srv)?;
                return Ok(None);
            }
            if refuse {
                // what runs may be its commit, and what has been promised to another shard is for that one to decide
                let promised = here && matches!(s.kind, Kind::Prepared(_)) && db.sessions.promises.by(part).is_some_and(|(by, _)| srv.cluster().shard.name(srv).is_ok_and(|me| me != by));
                if here && s.busy || promised {
                    drop((s, runs));
                    crate::base::waits::pause(Duration::from_millis(5));
                    work::look()?;
                    runs = p.runs.lock().unwrap();
                    continue;
                }
                if here && matches!(s.kind, Kind::Open(_) | Kind::Prepared(_)) {
                    // it ends before anybody is told so, and nothing can commit it in between
                    let own = matches!(s.kind, Kind::Prepared(_));
                    drop(s);
                    if own {
                        runs.insert(*part, Run::Refused(Instant::now()));
                        drop(runs);
                        refused(srv, part, term)?;
                        return gone(part);
                    }
                    drop(runs);
                    give_up(srv, part)?;
                    runs = p.runs.lock().unwrap();
                    continue;
                }
                drop(s);
                runs.insert(*part, Run::Refused(Instant::now()));
                drop(runs);
                refused(srv, part, term)?;
                return refused_for(srv, part);
            }
        }
        runs.insert(*part, Run::Going);
        return Ok(Some(Charge { srv, part: *part, term, note }));
    }
}
/// Takes back what this shard has promised of a transaction that it refused in this term, and returns once a majority knows. Nobody may
/// hear of a refusal before: the next primary would go on with the promise.
fn refused(srv: &Server, part: &SessionPart, term: u32) -> Res<()> {
    sure_in(srv, term)?;
    match carry_out(srv, part, None, term as i64) {
        // (also when nothing was left: another thread may have taken it back just now)
        Ok(_) => sure_in(srv, term),
        // (a newer primary goes on with it, and has the say)
        Err(e) if e.code == NO_SUCH_TRANSACTION => err(NOT_PRIMARY, "not primary any more"),
        Err(e) => Err(e),
    }
}
/// Waits until a majority has everything that this member has, which proves that it is still the one to decide.
fn sure(srv: &Server) -> Res<()> {
    let Some(term) = srv.db.log.writing() else { return err(NOT_PRIMARY, "not primary") };
    sure_in(srv, term)
}
/// The same for what was worked out in this term.
fn sure_in(srv: &Server, term: u32) -> Res<()> {
    let ts = in_term(term, || srv.db.log.put(NOTE, 0, 0, &oplog::notice("what is said of a transaction has to be certain")))?.ts;
    common(srv, ts, term)
}
fn common(srv: &Server, ts: u64, term: u32) -> Res<()> {
    srv.db.log.ask_sync(srv.db.log.written());
    let mut n = 0;
    loop {
        if srv.db.log.writing() != Some(term) {
            return err(NOT_PRIMARY, "not primary any more");
        }
        if srv.db.committed() >= ts {
            return Ok(());
        }
        work::look()?;
        n += 1;
        crate::base::waits::pause(Duration::from_micros(if n < 50 { 100 } else { 1000 }));
    }
}
/// Sends a command to several shards at once, and again to those whose primary changed meanwhile.
fn send(srv: &Server, shards: &[String], most: Duration, body: &[u8]) -> Vec<Res<Vec<u8>>> {
    let m = srv.cluster();
    let end = Instant::now() + most;
    let sent: Vec<_> = shards
        .iter()
        .map(|s| {
            let set = m.set(s).or_else(|_| m.shard.ask(srv, "admin", None, crate::sharding::shard::Ends::Nothing).and_then(|_| m.set(s)))?;
            let h = set.primary(end)?;
            Ok((set.clone(), set.send(&h, body, &[])))
        })
        .collect();
    sent.into_iter()
        .map(|s: Res<_>| {
            let (set, r) = s?;
            match r.and_then(|r| r.answer(most)).and_then(|d| mesh::safe(body, d)) {
                Err(e) if mesh::lost(e.code) || mesh::deposed(e.code) => set.ask(body, end.saturating_duration_since(Instant::now())),
                r => r,
            }
        })
        .collect()
}
/// Asks all shards for their promises, and notes what came of it. Gives the time of the commit, and the shards that have to hear of it: those which
/// had something to change.
fn vote(srv: &Server, run: &Charge, shards: &[String]) -> Res<(u64, Vec<String>)> {
    let (db, part) = (&srv.db, &run.part);
    let term = run.term;
    let me = srv.cluster().shard.name(srv)?;
    let ask = |name: &str| {
        doc(|o| {
            put_part(o, name, part);
            if name == "_prepare" {
                o.str("by", &me);
            }
            o.i64("term", term as i64);
            put_majority(o);
            srv.cluster().clock().put(o);
            o.str("$db", "admin");
        })
    };
    let mut at = 0;
    let mut no = None;
    // has this shard changed anything? If so, the transaction's own record says later that it was committed
    let mut own = false;
    let mut part_in = vec![];
    for (r, s) in send(srv, shards, LONG, &ask("_prepare")).into_iter().zip(shards) {
        match r {
            Ok(d) => {
                let from = get(&d, b"at").filter(|e| e.t == TS).map_or(0, |e| rd64(e.v));
                own |= from > 0 && *s == me;
                at = at.max(from);
                if from > 0 {
                    part_in.push(s.clone());
                }
            }
            Err(e) => _ = no.get_or_insert(e),
        }
    }
    if crate::base::clock::too_far(at) {
        // nobody would take it over, and the promises would stay
        no.get_or_insert(Err { code: CLUSTER_TIME_FAILS_RATE_LIMITER, msg: "the clock of a shard is too far ahead".into(), extra: vec![] });
    }
    if let Some(e) = no {
        // whoever asks from now on hears that it is not committed. (Not if another member may have decided meanwhile: a new term clears what was
        // refused under this lock)
        let mut runs = srv.cluster().shard.verdicts.runs.lock().unwrap();
        if db.log.writing() != Some(term) {
            return err(NOT_PRIMARY, "not primary any more");
        }
        runs.insert(*part, Run::Refused(Instant::now()));
        drop(runs);
        refused(srv, part, term)?;
        let others: Vec<String> = shards.iter().filter(|s| **s != me).cloned().collect();
        send(srv, &others, Duration::from_secs(5), &ask("_decide"));
        return if transactions::transient(e.code) { Err(e) } else { err(NO_SUCH_TRANSACTION, format!("Transaction was aborted :: caused by :: {}", e.msg)) };
    }
    if at == 0 {
        // nobody had anything to change. That is an answer about all of it
        let state = db.sessions.get(session(part));
        let mut s = state.lock().unwrap();
        if s.num == part_number(part) && matches!(s.kind, Kind::Committed(0)) {
            s.kind = Kind::Committed(db.log.last().ts.max(1));
        }
        return Ok((0, vec![]));
    }
    let d = doc(|o| {
        o.str("_id", &hex(part));
        put_part(o, "txn", part);
        o.raw(TS, b"at", &at.to_le_bytes());
        o.raw(ARRAY, b"shards", &V::array(part_in.iter().map(|s| V::str(s))).b);
        if !own {
            o.bool("stays", true);
        }
    });
    in_term(term, || state::keep(db, DECIDED, &hex(part), Some(&d)))?;
    // up to here it could still be no; if this fails, nobody can tell until a new primary has looked
    common(srv, db.log.last().ts, term)?;
    Ok((at, part_in))
}
/// Tells the shards that the transaction is committed. The note goes once all of them know.
/// `silent`: those that have not answered lately are left out, and the ones that don't now are added.
fn tell(srv: &Server, part: &SessionPart, at: u64, shards: &[String], silent: Option<&Silent>) -> bool {
    if at == 0 {
        return true;
    }
    let b = doc(|o| {
        put_part(o, "_decide", part);
        o.raw(TS, b"at", &at.to_le_bytes());
        put_majority(o);
        srv.cluster().clock().put(o);
        o.str("$db", "admin");
    });
    // (one that has been removed from the cluster has nothing of it any more)
    let asked: Vec<String> = shards.iter().filter(|s| silent.is_none_or(|x| !x.lock().unwrap().contains(*s))).cloned().collect();
    let mut all = asked.len() == shards.len();
    for (r, s) in send(srv, &asked, Duration::from_secs(10), &b).iter().zip(&asked) {
        let Err(e) = r else { continue };
        all &= e.code == SHARD_NOT_FOUND;
        if let Some(x) = silent.filter(|_| no_answer(e)) {
            x.lock().unwrap().insert(s.clone());
        }
    }
    // (one that can't be read now stays: it may have to)
    if all && let Ok(note) = state::one(&srv.db, DECIDED, &hex(part)) {
        let note = note.filter(|d| opt_bool(d, "stays", false)).map(|d| {
            doc(|o| {
                iter(&d).filter(|e| e.key != b"told").for_each(|e| o.el(&e));
                o.i64("told", now_ms());
            })
        });
        _ = state::keep(&srv.db, DECIDED, &hex(part), note.as_deref());
    }
    all
}
/// Answers a shard that has promised and heard nothing since.
pub fn outcome(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let part = part_of(cx)?;
    if !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    if cx.srv.mesh.as_ref().is_some_and(|m| matches!(m.shard.verdicts.runs.lock().unwrap().get(&part), Some(Run::Going))) {
        return Ok(()); // it will hear
    }
    match begin(cx.srv, &part, true) {
        Ok(Some(run)) => {
            sure(cx.srv)?;
            let at = run.note.as_ref().and_then(|d| get(d, b"at")).map_or(0, |e| rd64(e.v));
            o.raw(TS, b"at", &at.to_le_bytes());
            Ok(())
        }
        // (its note is gone, as all were said to know: one that asks all the same has to hear when)
        Ok(None) => {
            let state = cx.srv.db.sessions.get(session(&part));
            let s = state.lock().unwrap();
            if let Kind::Committed(ts @ 1..) = s.kind
                && s.num == part_number(&part)
            {
                o.raw(TS, b"at", &ts.to_le_bytes());
            }
            Ok(())
        }
        Err(e) if matches!(e.code, NO_SUCH_TRANSACTION | TRANSACTION_TOO_OLD) => {
            o.bool("aborted", true);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

// ---- what is left over ----

/// Shards that did not answer in this round.
type Silent = Mutex<HashSet<String>>;
/// Is this what comes of a shard that is not there, and not its answer?
fn no_answer(e: &Err) -> bool {
    // (the third: no member of it says that it is the primary)
    mesh::lost(e.code) || mesh::deposed(e.code) || matches!(e.code, EXCEEDED_TIME_LIMIT | FAILED_TO_SATISFY_READ_PREFERENCE)
}

/// Sees to promises nobody has come back to, and to notes that not all shards have heard of. Runs now and then.
pub fn tend(srv: &Server) -> Res<()> {
    let db = &srv.db;
    work::begin(false, None, vec![]);
    oplog::begin(None);
    let some = |ns: &str| -> Res<bool> { Ok(db.coll(ns)?.is_some_and(|c| c.look().is_ok_and(|d| d.ids.count > 0))) };
    // one that cannot be settled does not hold up the others
    let first = Mutex::new(Ok(()));
    let note = |r: Res<()>| {
        let mut f = first.lock().unwrap();
        if f.is_ok() {
            *f = r;
        }
    };
    let decided = if some(DECIDED)? { state::rows(srv, DECIDED, vec![])? } else { vec![] };
    let mut promised: BTreeMap<String, Vec<(txn::Key, txn::Shared)>> = BTreeMap::new();
    for (k, state) in db.sessions.pick(|s| !s.busy && matches!(s.kind, Kind::Prepared(_)) && s.used.elapsed() > QUIET) {
        let num = state.lock().unwrap().num;
        if let Some((by, _)) = db.sessions.promises.by(&session_part(&k, num)) {
            promised.entry(by).or_default().push((k, state));
        }
    }
    // one shard that is away holds up neither what others can say, nor each of its own once more
    std::thread::scope(|s| {
        for all in promised.values() {
            let note = &note;
            s.spawn(move || {
                work::begin(false, None, vec![]);
                oplog::begin(None);
                for (k, state) in all {
                    let r = tend_promised(srv, k, state);
                    let away = r.as_ref().is_err_and(no_answer);
                    note(r);
                    if away {
                        break;
                    }
                }
            });
        }
        let silent = Silent::default();
        for d in &decided {
            note(tend_decided(srv, d, &silent));
        }
    });
    tell_of_old(srv);
    note(tidy(srv, some(PROMISED)?));
    first.into_inner().unwrap()
}
/// Says in the log which promises nobody has come back to for long. Others wait for them, and nothing else points to the cause.
fn tell_of_old(srv: &Server) {
    const OLD: Duration = Duration::from_secs(60);
    const AGAIN: Duration = Duration::from_secs(600);
    /// Since when each has been seen, and when it was told of.
    static SEEN: Mutex<BTreeMap<SessionPart, (Instant, Option<Instant>)>> = Mutex::new(BTreeMap::new());
    let db = &srv.db;
    let open: Vec<SessionPart> = db.sessions.pick(|s| matches!(s.kind, Kind::Prepared(_))).iter().filter_map(|(k, s)| s.lock().ok().map(|s| session_part(k, s.num))).collect();
    let mut seen = SEEN.lock().unwrap();
    seen.retain(|p, _| open.contains(p));
    for p in open {
        let (since, told) = seen.entry(p).or_insert((Instant::now(), None));
        if since.elapsed() > OLD && told.is_none_or(|t| t.elapsed() > AGAIN) {
            *told = Some(Instant::now());
            let by = db.sessions.promises.by(&p).map_or_else(|| "the shard in charge".into(), |b| format!("the shard {}", b.0));
            report::say('W', "SHARDING", &format!("a transaction over several shards promised to commit here {} s ago, and {by} has not said yet what became of it. Other transactions wait for it", since.elapsed().as_secs()));
        }
    }
}
/// Tells the shards that have yet to hear of a decision, and removes the note of one that is long past.
fn tend_decided(srv: &Server, d: &[u8], silent: &Silent) -> Res<()> {
    let db = &srv.db;
    let Some(part) = get(d, b"txn").and_then(|e| e.v.get(5..)).and_then(|v| v.try_into().ok()) else { return Ok(()) };
    if srv.cluster().shard.verdicts.runs.lock().unwrap().contains_key(&part) {
        return Ok(());
    }
    if let Some(t) = told(d) {
        let newer = db.sessions.pick(|s| s.num > part_number(&part)).iter().any(|(k, _)| k == session(&part));
        // (the clock may have leapt just before this member started)
        if newer || now_ms() - t > KEPT.as_millis() as i64 && db.started.elapsed() > KEPT {
            state::keep(db, DECIDED, &hex(&part), None)?;
        }
        return Ok(());
    }
    if let Some(run) = begin(srv, &part, false)?
        && let Some(d) = &run.note
    {
        sure(srv)?;
        tell(srv, &part, get(d, b"at").map_or(0, |e| rd64(e.v)), &to(d), Some(silent));
    }
    Ok(())
}
/// Asks the shard in charge what has become of a transaction that has promised to commit here.
fn tend_promised(srv: &Server, k: &txn::Key, state: &Mutex<txn::State>) -> Res<()> {
    let db = &srv.db;
    let part = {
        let s = state.lock().unwrap();
        if s.busy || !matches!(s.kind, Kind::Prepared(_)) {
            return Ok(());
        }
        session_part(k, s.num)
    };
    // until the answer is here, or lost for good, this shard promises nothing again
    let Some((by, term)) = db.sessions.promises.by(&part) else { return Ok(()) };
    if let Some(t) = agreed(db, &part) {
        // (the primary before this one was about to carry it out)
        return carry_out(srv, &part, Some(t), term).map(|_| ());
    }
    let b = doc(|o| {
        put_part(o, "_outcome", &part);
        srv.cluster().clock().put(o);
        o.str("$db", "admin");
    });
    // (the promise stays where it is meanwhile: this member may have to put it by, and take it up again. What is decided then still holds)
    let d = send(srv, &[by], Duration::from_secs(5), &b).pop().unwrap_or_else(|| err(INTERNAL_ERROR, ""))?;
    if opt_bool(&d, "aborted", false) {
        carry_out(srv, &part, None, term)?;
    } else if let Some(t) = get(&d, b"at").filter(|e| e.t == TS).map(|e| rd64(e.v)).filter(|t| *t > 0) {
        carry_out(srv, &part, Some(t), term)?;
    }
    Ok(())
}
/// Removes what is left of promises that are over. `any`: are there some?
fn tidy(srv: &Server, any: bool) -> Res<()> {
    let db = &srv.db;
    if any {
        let rows = state::rows(srv, PROMISED, vec![])?;
        let part_of = |d: &[u8]| get(d, b"txn").and_then(|e| e.v.get(5..)).and_then(|v| SessionPart::try_from(v).ok());
        let mut count: BTreeMap<SessionPart, i64> = BTreeMap::new();
        rows.iter().filter_map(|d| part_of(d)).for_each(|p| *count.entry(p).or_default() += 1);
        for d in rows {
            let Some(part) = part_of(&d) else { continue };
            let state = db.sessions.get(session(&part));
            let s = state.lock().unwrap();
            let over = !s.busy && (s.num > part_number(&part) || s.num == part_number(&part) && matches!(s.kind, Kind::Committed(_) | Kind::Aborted));
            // What an abort cut short leaves behind. The count may be from while the promise was written, so look again: under
            // this lock and with the session not busy, nobody is writing.
            let pieces = opt_int(&d, "pieces", 0);
            let torn = || -> Res<bool> {
                if s.busy || matches!(s.kind, Kind::Prepared(_)) || count[&part] >= pieces {
                    return Ok(false);
                }
                for i in 0..pieces as usize {
                    if state::one(db, PROMISED, &piece(&part, i))?.is_none() {
                        return Ok(true);
                    }
                }
                Ok(false)
            };
            if over || torn()? {
                state::keep(db, PROMISED, opt_str(&d, "_id").unwrap_or(""), None)?;
            }
        }
    }
    Ok(())
}

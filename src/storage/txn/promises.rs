//! What transactions that wrote on several shards have promised here: to commit if they are told to. See sharding/prepare.rs.
use super::{Kind, Open};
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::lock::Mutex;
use crate::storage::log::{Log, Rec};
use crate::storage::oplog::{self, SESSION, SessionPart, TXN, session_part};
use crate::storage::store::Db;
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};

/// Where a shard writes down what it has promised, each as one document or several. In the first one is also the time of the commit, once that is
/// known.
pub const PROMISED: &str = "config.promisedTransactions";
pub fn piece(part: &SessionPart, i: usize) -> String {
    format!("{}.{i}", hex(part))
}

pub struct Promise {
    /// No earlier than this will the transaction commit.
    pub from: u64,
    /// Nor than this, which the shard in charge was told. The promise was in the log by then: so a member that has everything up to the time of
    /// the commit knows of the promise.
    pub told: u64,
    /// The shard in charge, and the term of its primary.
    pub by: String,
    pub term: i64,
}
#[derive(Default)]
pub struct Promises {
    open: Mutex<HashMap<SessionPart, Promise>>,
    n: AtomicUsize,
    /// When this member became primary. Before that it saw transactions at other times than their shards agreed on.
    since: AtomicU64,
    /// Held while records of another member are applied.
    pub copying: Mutex<()>,
}
impl Promises {
    /// Waits until it is known what came of everything promised for a time up to this one. A member that stops being primary meanwhile may not hear of
    /// that for long, where another one can answer.
    pub fn decided(&self, db: &Db, upto: u64) -> Res<()> {
        let began = db.log.can_write();
        loop {
            // (one that stops being primary puts its promises by after it has stopped to write)
            let first = db.log.can_write();
            let open = if first { self.n.load(Acquire) > 0 && self.open.lock().unwrap().values().any(|p| p.from <= upto) } else { noted(db, upto)? };
            if !open && db.log.can_write() == first {
                return Ok(());
            }
            if began && !db.log.can_write() {
                return err(NOT_PRIMARY, "not primary any more");
            }
            db.wait()?;
        }
    }
    pub fn none(&self) -> bool {
        self.n.load(Acquire) == 0
    }
    /// Refuses to read at times of which this member does not know enough.
    pub fn known(&self, at: Option<u64>) -> Res<()> {
        if at.is_some_and(|t| t < self.since.load(Acquire)) { err(SNAPSHOT_UNAVAILABLE, "Unable to read from a snapshot: this member was not primary at that time") } else { Ok(()) }
    }
    /// This member is primary from this time on.
    pub fn reigns(&self, ts: u64) {
        self.since.store(ts, Release);
    }
    /// Promises that a transaction will commit, and gives the earliest time for that.
    pub fn make(&self, log: &Log, part: &SessionPart, by: &str, term: i64) -> u64 {
        // whoever opened a snapshot before this has an earlier time, and whoever does it from now on sees this
        let mut o = self.open.lock().unwrap();
        let from = log.ahead();
        o.insert(*part, Promise { from, told: from, by: by.into(), term });
        self.n.store(o.len(), Release);
        from
    }
    /// The promise is in the log: gives the earliest time that the transaction may have.
    pub fn stands(&self, log: &Log, part: &SessionPart) -> u64 {
        let last = log.last().ts;
        self.open.lock().unwrap().get_mut(part).map_or(last, |p| {
            p.told = p.told.max(last);
            p.told
        })
    }
    /// The same promise, asked for by a primary of this term. Gives its time.
    pub fn again(&self, part: &SessionPart, term: i64) -> Option<u64> {
        let mut o = self.open.lock().unwrap();
        let p = o.get_mut(part)?;
        p.term = p.term.max(term);
        Some(p.told)
    }
    /// Takes over a promise of the primary before this one.
    pub fn take_up(&self, part: &SessionPart, p: Promise) {
        let mut o = self.open.lock().unwrap();
        o.insert(*part, p);
        self.n.store(o.len(), Release);
    }
    pub fn drop(&self, part: &SessionPart) {
        let mut o = self.open.lock().unwrap();
        o.remove(part);
        self.n.store(o.len(), Release);
    }
    /// The shard in charge, and the term of its primary.
    pub fn by(&self, part: &SessionPart) -> Option<(String, i64)> {
        self.open.lock().unwrap().get(part).map(|p| (p.by.clone(), p.term))
    }
    pub fn term(&self, part: &SessionPart) -> Option<i64> {
        self.open.lock().unwrap().get(part).map(|p| p.term)
    }
}
/// Is there a promise in the data of this member, which is not primary, for a time up to this one, and it is not known yet what came of it or that has
/// not been carried out here?
fn noted(db: &Db, upto: u64) -> Res<bool> {
    if part() != Part::Shard {
        return Ok(false);
    }
    let Some(c) = db.coll(PROMISED)? else { return Ok(false) };
    let d = c.look()?;
    let ts = |d: &[u8], k: &[u8]| get(d, k).filter(|e| e.t == TS).map(|e| rd64(e.v));
    let waits = |d: &[u8]| ts(d, b"from").is_some_and(|t| t <= upto) && ts(d, b"at").is_none_or(|t| t <= upto);
    Ok(d.ids.count > 0 && d.ids.all().filter_map(|rid| d.doc(&db.log, rid)).any(waits))
}
/// The time that all shards have agreed on for a transaction that has promised here to commit, once this member has heard of it.
pub fn agreed(db: &Db, part: &SessionPart) -> Option<u64> {
    let c = db.coll(PROMISED).ok()??;
    let d = c.look().ok()?;
    if d.ids.count == 0 {
        return None;
    }
    let rid = d.find_id(&db.log, &V::str(&piece(part, 0)).el())?;
    get(d.doc(&db.log, rid)?, b"at").filter(|e| e.t == TS).map(|e| rd64(e.v))
}
/// The same for the transaction that a record from another member belongs to. It is there from that time on, here as at the primary.
pub fn agreed_for(db: &Db, r: &Rec) -> Option<u64> {
    let flags = r.stamp().map(|s| s.flags).filter(|f| f & TXN != 0 && f & SESSION != 0 && part() == Part::Shard)?;
    agreed(db, oplog::parts(flags, r.extras()).session?.first_chunk()?)
}
/// Gives back what a transaction that had promised kept others from.
pub fn let_go(db: &Db, part: &SessionPart, o: &Open) {
    let c = o.view.txn.as_ref().unwrap();
    c.changed().iter().for_each(|x| x.unpromise());
    c.settle(db);
    db.sessions.promises.drop(part);
}
/// This member is not primary any more: the promises stay in the data, but what they keep others from is for the primary to say.
pub fn put_by(db: &Db) {
    for (k, s) in db.sessions.pick(|s| matches!(s.kind, Kind::Prepared(_))) {
        let mut g = s.lock().unwrap();
        if g.busy || !matches!(g.kind, Kind::Prepared(_)) {
            continue;
        }
        if let Kind::Prepared(o) = std::mem::take(&mut g.kind) {
            // (busy instead of locked: it may wait)
            g.busy = true;
            let part = session_part(&k, g.num);
            drop(g);
            let_go(db, &part, &o);
            s.lock().unwrap().done();
        }
    }
    db.one_ended();
}

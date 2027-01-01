//! What transactions that wrote on several shards have promised here: to commit if they are told to. See sharding/prepare.rs.
use super::{Kind, Open};
use crate::base::err::*;
use crate::base::lock::Mutex;
use crate::storage::log::Log;
use crate::storage::oplog::{SessionPart, session_part};
use crate::storage::store::Db;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};

pub struct Promise {
    /// No earlier than this will the transaction commit.
    pub from: u64,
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
    /// Waits until it is known what came of everything promised for a time up to this one.
    pub fn decided(&self, db: &Db, upto: u64) -> Res<()> {
        while self.n.load(Acquire) > 0 && self.open.lock().unwrap().values().any(|p| p.from <= upto) {
            db.wait()?;
        }
        Ok(())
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
        o.insert(*part, Promise { from, by: by.into(), term });
        self.n.store(o.len(), Release);
        from
    }
    /// The same promise, asked for by a primary of this term. Gives its time.
    pub fn again(&self, part: &SessionPart, term: i64) -> Option<u64> {
        let mut o = self.open.lock().unwrap();
        let p = o.get_mut(part)?;
        p.term = p.term.max(term);
        Some(p.from)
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

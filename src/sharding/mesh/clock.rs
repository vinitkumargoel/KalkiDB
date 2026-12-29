//! The cluster time: the newest moment that this server has heard of, and what goes along with commands and answers.
use crate::storage::store::Db;
use crate::types::bson::*;
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::*;

thread_local! {
    /// The newest moment that answers to the running command spoke of. The threads that wait for a member's state read answers
    /// as well, which are not the command's: so it belongs to the thread, and `listen` begins it anew with each command.
    static HEARD: Cell<u64> = const { Cell::new(0) };
}
/// Where a server keeps the newest cluster time it has heard of.
pub enum Clock {
    /// A member of a set has it in its log, whose next record is later.
    Log(Arc<Db>),
    /// A router has no log.
    Own(AtomicU64),
}
impl Clock {
    pub fn now(&self) -> u64 {
        match self {
            Clock::Log(db) => db.log.clock(),
            Clock::Own(t) => t.load(Relaxed),
        }
    }
    pub fn hear(&self, t: u64) {
        match self {
            Clock::Log(db) => db.log.advance(t),
            Clock::Own(own) => _ = own.fetch_max(t, Relaxed),
        }
    }
    /// Adds the time that the other side shall not be behind of.
    pub fn put(&self, o: &mut Vec<u8>) {
        let now = self.now();
        if now > 0 {
            let d = o.begin_el(DOC, b"$clusterTime");
            o.raw(TS, b"clusterTime", &now.to_le_bytes());
            let g = o.begin_el(DOC, b"signature");
            o.raw(BIN, b"hash", &[&[20, 0, 0, 0, 0][..], &[0; 20]].concat());
            o.i64("keyId", 0);
            o.end(g);
            o.end(d);
        }
    }
    /// Reads the times in an answer.
    pub(super) fn note(&self, d: &[u8]) {
        if let Some(t) = get(opt_doc(d, "$clusterTime"), b"clusterTime").filter(|e| e.t == TS) {
            self.hear(rd64(t.v));
        }
        if let Some(t) = get(d, b"operationTime").filter(|e| e.t == TS) {
            HEARD.set(HEARD.get().max(rd64(t.v)));
        }
    }
    /// Adds the times to a router's answer.
    pub fn put_times(&self, o: &mut Vec<u8>) {
        let (now, op) = (self.now(), listen());
        if now == 0 {
            return;
        }
        self.put(o);
        o.raw(TS, b"operationTime", &(if op == 0 { now } else { op }).to_le_bytes());
    }
}
/// Begins to listen for operation times. Returns what was heard so far.
pub fn listen() -> u64 {
    HEARD.replace(0)
}

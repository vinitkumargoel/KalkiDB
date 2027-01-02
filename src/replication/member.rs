//! What the members of a replica set tell each other: that they are alive, how far each has got, and whom they vote for.
//! Elections are those of Raft, with MongoDB's additions: dry runs, priorities, and a new primary that catches up first.
use crate::replication::role::Role;
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::time::{Duration, Instant};

pub const NEVER: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };

/// What is known of another member.
#[derive(Clone)]
pub struct Other {
    pub id: i64,
    pub host: String,
    /// The last sign of life, and since when there have been some.
    pub heard: Option<Instant>,
    pub since: Option<Instant>,
    /// The last answer to a heartbeat, and the last heartbeat of its own, by the wall clock.
    pub answered: i64,
    pub called: i64,
    /// The newest of this member's heartbeats that it has answered, as State counts them.
    pub told: u64,
    pub role: Role,
    pub term: i64,
    pub applied: Stamp,
    pub durable: Stamp,
    pub config: (i64, i64),
    pub elected: Option<(u64, i64)>,
    /// Where it copies from.
    pub source: String,
    pub ping: i64,
    pub message: String,
    /// What it says that it waits for.
    pub info: String,
    /// It knows records that tell only what is new in a document.
    pub small: bool,
    /// And those that say how to take a change back.
    pub undo: bool,
    /// And those that say of users and roles only which have changed.
    pub named: bool,
    /// Not to be copied from before that.
    pub avoid: Option<Instant>,
    /// Since when its machine has refused connections, as one does on which no server runs.
    pub refused: Option<Instant>,
    /// Since when it has not answered this member's own heartbeats, whether or not it sends some.
    pub silent: Option<Instant>,
    /// It says that it cannot reach this member, from which it hears. So its clients won't either.
    pub cut: bool,
    /// The process that answers at this address. What another one says in this member's name doesn't count: it may have been the member until the
    /// address was given to a new server, and nobody would find there what it has.
    pub process: Option<[u8; 12]>,
    /// The last other one that did, for which the address has been asked again. The member may have been restarted.
    pub doubt: Option<[u8; 12]>,
    /// Its data files are damaged.
    pub damaged: bool,
    /// Its disk has no room for new writes.
    pub full: bool,
}
impl Other {
    pub fn new(id: i64, host: &str) -> Other {
        Other {
            id,
            host: host.into(),
            heard: None,
            since: None,
            answered: 0,
            called: 0,
            told: 0,
            role: Role::Unknown,
            term: -1,
            applied: NEVER,
            durable: NEVER,
            config: (-2, -1),
            elected: None,
            source: String::new(),
            ping: 0,
            message: String::new(),
            info: String::new(),
            small: false,
            undo: false,
            named: false,
            avoid: None,
            refused: None,
            silent: None,
            cut: false,
            process: None,
            doubt: None,
            damaged: false,
            full: false,
        }
    }
    /// Does this come from the server at its address? (Older versions don't say who they are, and are believed)
    pub fn says(&self, process: Option<[u8; 12]>) -> bool {
        process.is_none() || process == self.process
    }
    pub fn up(&self, within: Duration) -> bool {
        self.heard.is_some_and(|t| t.elapsed() < within)
    }
}
/// Which of two places in the logs of different members is further on.
pub fn order(s: &Stamp) -> (u32, u64) {
    (s.term, s.ts)
}
pub fn put_stamp(o: &mut Vec<u8>, key: &str, s: &Stamp) {
    let d = o.begin_el(DOC, key.as_bytes());
    o.raw(TS, b"ts", &s.ts.to_le_bytes());
    o.i64("t", s.term as i64);
    o.date("w", s.wall);
    o.end(d);
}
pub fn get_stamp(d: &[u8], key: &str) -> Stamp {
    let d = opt_doc(d, key);
    let ts = get(d, b"ts").filter(|e| e.t == TS).map_or(0, |e| rd64(e.v));
    Stamp { ts, term: opt_int(d, "t", 0) as u32, wall: get(d, b"w").filter(|e| e.t == DATE).map_or(0, |e| rd64(e.v) as i64), flags: 0 }
}
/// Which process says this.
pub fn process(d: &[u8]) -> Option<[u8; 12]> {
    get(d, b"process").and_then(|e| e.v.try_into().ok())
}
pub fn random_ms(most: i64) -> Duration {
    Duration::from_millis(rd32(&random_bytes::<4>()) as u64 % most.max(1) as u64)
}

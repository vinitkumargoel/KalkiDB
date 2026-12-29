//! What the members of a replica set tell each other: that they are alive, how far each has got, and whom they vote for.
//! Elections are those of Raft, with MongoDB's additions: dry runs, priorities, and a new primary that catches up first.
pub use super::election::request_votes;
pub use super::heartbeat::heartbeat;
pub use super::progress::update_position;
use crate::base::err::*;
use crate::commands::session::Concern;
use crate::replication::role::Role;
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::time::{Duration, Instant};

const NEVER: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };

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
    /// It knows records that tell only what is new in a document.
    pub small: bool,
    /// Not to be copied from before that.
    pub avoid: Option<Instant>,
    /// Since when its machine has refused connections, as one does on which no server runs.
    pub refused: Option<Instant>,
    /// Its data files are damaged.
    pub damaged: bool,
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
            small: false,
            avoid: None,
            refused: None,
            damaged: false,
        }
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
pub fn random_ms(most: i64) -> Duration {
    Duration::from_millis(rd32(&random_bytes::<4>()) as u64 % most.max(1) as u64)
}

/// A reply that waits until its write has got as far as was asked.
pub struct Owed {
    pub ts: u64,
    pub term: i64,
    pub concern: Concern,
    pub until: Option<Instant>,
    /// Where the reply begins in the connection's output, and where its document does.
    pub at: usize,
    pub doc: usize,
    /// Without the wait the whole command has failed, as with linearizable reads.
    pub whole: bool,
    /// The driver may send the command again.
    pub retry: bool,
    /// Since when, and for which command.
    pub since: Instant,
    pub tail: Option<crate::base::waits::Tail>,
}
impl Owed {
    /// Changes the reply, the last one in `out`, to say that the wait has failed.
    pub fn fail(&self, e: &Err, out: &mut Vec<u8>) {
        if self.whole {
            out.truncate(self.doc + 4);
            crate::commands::cmd::write_error(e, out);
        } else {
            out.pop();
            self.concern.put_error(e, out);
            if self.retry && crate::storage::txn::retriable(e.code) {
                out.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
            }
        }
        out.end(self.doc);
        let n = (out.len() - self.at) as u32;
        out[self.at..self.at + 4].copy_from_slice(&n.to_le_bytes());
    }
}

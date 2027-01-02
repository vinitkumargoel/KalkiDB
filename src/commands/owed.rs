//! Replies that are held back until what they say is safe: on disk, or on other members of the replica set. The command is over by
//! then, and its thread works for others.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::waits::{self, Waited, Why};
use crate::commands::cmd::{Who, write_error};
use crate::commands::session::Concern;
use crate::commands::{diary, recent, transactions, waiting};
use crate::types::bson::*;
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Instant;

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
    pub tail: Option<Tail>,
}
impl Owed {
    /// The reply has been moved by so much, into another buffer or along with others.
    pub fn shift(&mut self, by: isize) {
        (self.at, self.doc) = (self.at.wrapping_add_signed(by), self.doc.wrapping_add_signed(by));
    }
    /// Is it the last one in `out`, and whole?
    pub fn is_last(&self, out: &[u8]) -> bool {
        let ends = |at: usize| out.get(at..).is_some_and(|b| b.len() > 4 && rd32(b) as usize == b.len());
        self.at < self.doc && ends(self.at) && ends(self.doc)
    }
    /// Changes the reply, the last one in `out`, to say that the wait has failed.
    pub fn fail(&self, e: &Err, out: &mut Vec<u8>) {
        if self.whole {
            out.truncate(self.doc + 4);
            write_error(e, out);
        } else {
            out.pop();
            self.concern.put_error(e, out);
            if self.retry && transactions::retriable(e.code) {
                out.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
            }
        }
        out.end(self.doc);
        let n = (out.len() - self.at) as u32;
        out[self.at..self.at + 4].copy_from_slice(&n.to_le_bytes());
    }
}

/// Which command it was whose reply waits.
pub struct Tail {
    pub name: String,
    pub ns: String,
    pub who: Arc<Who>,
}
thread_local! {
    /// From the end of a command to whoever holds its reply back, on the same thread: most replies need not wait, and would have to
    /// carry it for nothing.
    static TAIL: RefCell<Option<Tail>> = const { RefCell::new(None) };
}
/// Leaves word of the command for whoever holds its reply back.
pub fn set_tail(t: Tail) {
    TAIL.set(Some(t));
}
pub fn tail() -> Option<Tail> {
    TAIL.take()
}
/// Such a wait is over. `tell`: the command may go on the list of slow ones.
pub fn waited(why: Why, since: Instant, t: Option<&Tail>, tell: bool) {
    let took = waits::waited(why, since);
    let Some(t) = t.filter(|_| tell && recent::is_slow(took)) else { return };
    let mut o = vec![];
    let d = o.begin();
    o.str("op", "command");
    o.str("ns", &t.ns);
    let c = o.begin_el(DOC, b"command");
    o.str(&t.name, t.ns.split_once('.').map_or("", |n| n.1));
    o.end(c);
    o.i64("millis", took.as_millis() as i64);
    o.i64("micros", took.as_micros() as i64);
    waiting::put_waits(&mut o, Some(Waited { why: waits::name(why), micros: took.as_micros() as u64, by: None }).into_iter().filter(|w| w.micros > 0));
    o.date("ts", now_ms());
    o.str("client", t.who.addr.rsplit_once(':').map_or("", |x| x.0));
    o.end(d);
    diary::slow(&o, None, 0);
    recent::add(o.into());
}

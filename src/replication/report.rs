//! Reports of progress: a member tells the one it copies from how far it, and those that copy from it, have got.
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::network::peer::{Peer, good};
use crate::replication::member::put_stamp;
use crate::replication::repl::Repl;
use crate::replication::state::State;
use crate::types::bson::*;
use std::collections::VecDeque;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Reports that may be on their way at once.
const AHEAD: usize = 2;

/// The connection that reports go through.
struct Line {
    to: String,
    peer: Peer,
    /// Until when each report on its way has time to be answered.
    ends: VecDeque<Instant>,
}
impl Line {
    fn open(to: &str, most: Duration) -> Res<Line> {
        Ok(Line { to: to.into(), peer: Peer::dial(to, most)?, ends: VecDeque::new() })
    }
    fn send(&mut self, report: &[u8], most: Duration) -> Res<()> {
        self.ends.push_back(Instant::now() + most);
        self.peer.send(report, &[], most)
    }
    /// The term in the next answer. None: there is no answer yet, and nobody `waits` for one.
    fn answer(&mut self, waits: bool) -> Res<Option<i64>> {
        let (now, end) = (Instant::now(), self.ends[0]);
        if !waits && end > now && self.peer.quiet() {
            return Ok(None);
        }
        // it may have been here for long
        let d = self.peer.recv(end.max(now + Duration::from_millis(50)), &|| true).and_then(good)?;
        self.ends.pop_front();
        Ok(Some(opt_int(&d, "term", -1)))
    }
}
impl Repl {
    /// Reports for as long as the server runs. A second report may follow while the first is unanswered: what is applied goes out at once,
    /// and what is on disk needs not wait for the answer to that.
    pub(super) fn report(&self, srv: &Server) {
        let mut line: Option<Line> = None;
        let mut st = self.lock();
        let mut told = 0;
        while !srv.quit.load(Acquire) {
            // None: there is nothing new, or nobody to tell
            let to = st.copies.source.clone().filter(|_| st.role.whole() && st.me.is_some() && st.tell != told);
            if to.is_some() {
                line.take_if(|l| to.as_ref() != Some(&l.to));
            }
            let out = line.as_ref().map_or(0, |l| l.ends.len());
            if to.is_none() {
                // nobody waits for an answer, so it is only looked for when there is nothing else to do
                let (g, t) = self.told.wait_timeout(st, Duration::from_millis(if out > 0 { 10 } else { 1000 })).unwrap();
                st = g;
                if out == 0 || !t.timed_out() {
                    continue;
                }
            }
            let most = st.timeout();
            let report = to.as_ref().filter(|_| out < AHEAD).map(|to| {
                told = st.tell;
                positions(srv, &st, &self.process, to)
            });
            drop(st);
            let r = (|| {
                if let (Some(to), None) = (&to, &line) {
                    line = Some(Line::open(to, most)?);
                }
                let l = line.as_mut().unwrap();
                match &report {
                    Some(b) => l.send(b, most).map(|_| None),
                    None => l.answer(to.is_some()),
                }
            })();
            if r.is_err() {
                line = None;
                std::thread::sleep(Duration::from_millis(20));
            }
            st = self.lock();
            match r {
                Ok(t) => t.iter().for_each(|&t| st.see_term(self, srv, t)),
                Err(_) => told = told.wrapping_sub(1), // once more
            }
        }
    }
}
/// How far this member has got, and those it knows of, for the one at `to`.
fn positions(srv: &Server, st: &State, process: &[u8; 12], to: &str) -> Vec<u8> {
    let own = |i: usize| Some(i) == st.me;
    doc(|o| {
        o.i32("replSetUpdatePosition", 1);
        o.i64("term", st.kept.term);
        let a = o.begin_el(ARRAY, b"at");
        for (n, (i, x)) in st.others.iter().enumerate().filter(|(i, x)| own(*i) || x.host != to && x.applied.ts > 0).enumerate() {
            let (applied, durable) = if own(i) { (srv.db.log.last(), srv.db.log.durable()) } else { (x.applied, x.durable) };
            let d = o.begin_el(DOC, &idx(n));
            o.i64("id", x.id);
            o.str("host", &x.host);
            // (an address may lead to another machine by now, while the old one still runs)
            if let Some(p) = if own(i) { Some(process) } else { x.process.as_ref() } {
                o.raw(OID, b"process", p);
            }
            put_stamp(o, "applied", &applied);
            put_stamp(o, "durable", &durable);
            o.end(d);
        }
        o.end(a);
        o.str("$db", "admin");
    })
}

//! How far each member has got, what a majority has, and which writes that settles.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::commands::session::{Concern, W};
use crate::network::peer::Peer;
use crate::replication::commands::repl;
use crate::replication::member::{Other, Owed, get_stamp, order, put_stamp};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::types::bson::*;
use std::collections::VecDeque;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

impl Repl {
    /// The places of the members' logs that count in this term: on disk, or only applied. A place in an older term proves nothing.
    pub(super) fn reached(&self, srv: &Server, st: &State, disk: bool) -> Vec<u64> {
        let (Some((first, _)), term) = (st.elected, st.kept.term as u32) else { return vec![0; st.others.len()] };
        let own = if disk { srv.db.log.durable() } else { srv.db.log.last() };
        let at = |i: usize, x: &Other| {
            if Some(i) == st.me {
                own
            } else if disk {
                x.durable
            } else {
                x.applied
            }
        };
        st.others.iter().enumerate().map(|(i, x)| at(i, x)).map(|s| if s.term == term && s.ts >= first { s.ts } else { 0 }).collect()
    }
    /// Moves the commit point on when a majority has got further.
    pub fn advance(&self, srv: &Server, st: &State) {
        let Some(c) = st.kept.config.as_ref().filter(|_| st.role == Role::Primary && srv.db.log.can_write()) else { return };
        let at = self.reached(srv, st, c.journal);
        let mut v: Vec<u64> = c.members.iter().zip(at).filter(|(m, _)| m.vote() && !m.arbiter).map(|x| x.1).collect();
        v.sort_unstable_by(|a, b| b.cmp(a));
        if let Some(&ts) = v.get(c.write_majority() - 1) {
            self.committed(srv, ts);
        }
    }
    /// Everything up to ts is on a majority. Call `wrote` once no lock is held.
    pub fn committed(&self, srv: &Server, ts: u64) {
        if srv.db.committed.fetch_max(ts, SeqCst) < ts {
            // what a majority has stays readable while newer writes come in
            let mut base = self.base.lock().unwrap();
            if let Some(s) = srv.db.log.snapshot(Some(srv.db.committed.load(Acquire))) {
                *base = Some(s);
            }
        }
    }
    /// Has a write got as far as its concern asks? None: not yet.
    pub fn settled(&self, srv: &Server, w: &Owed) -> Option<Res<()>> {
        if w.concern.majority() && srv.db.committed.load(Acquire) >= w.ts {
            return Some(Ok(()));
        }
        let st = self.lock();
        if st.role != Role::Primary || st.kept.term != w.term {
            return Some(err(STEPPED_DOWN, "Primary stepped down while waiting for replication"));
        }
        let c = st.kept.config.as_ref()?;
        let at = self.reached(srv, &st, w.concern.j);
        let there = |i: usize| !c.members[i].arbiter && at[i] >= w.ts;
        let tags = |need: &[(String, i64)]| {
            need.iter().all(|(k, n)| {
                let mut v: Vec<&str> = (0..at.len()).filter(|&i| there(i)).flat_map(|i| c.members[i].tags.iter().filter(|t| t.0 == *k).map(|t| &t.1[..])).collect();
                v.sort_unstable();
                v.dedup();
                v.len() as i64 >= *n
            })
        };
        let done = match &w.concern.w {
            W::N(n) => (0..at.len()).filter(|&i| there(i)).count() as i64 >= *n,
            W::Mode(m) if m == "majority" => false,
            W::Mode(m) => c.modes.iter().find(|x| x.0 == *m).is_none_or(|x| tags(&x.1)),
            W::Tags(t) => tags(t),
        };
        done.then_some(Ok(()))
    }
    /// Tells the member this one copies from how far it, and those that copy from it, have got. A second report may follow while
    /// the first is unanswered: what is applied goes out at once, and what is on disk needs not wait for the answer to that.
    pub fn report(&self, srv: &Server) {
        // the connection, and until when each report on its way has time to be answered
        let mut conn: Option<(String, Peer, VecDeque<Instant>)> = None;
        let mut st = self.lock();
        let mut told = 0;
        while !srv.quit.load(Acquire) {
            let to = st.source.clone().filter(|_| st.whole() && st.me.is_some() && st.tell != told);
            if to.is_some() {
                conn.take_if(|c| to.as_ref() != Some(&c.0));
            }
            let out = conn.as_ref().map_or(0, |c| c.2.len());
            if to.is_none() {
                // nobody waits for an answer, so it is only looked for when there is nothing else to do
                let (g, t) = self.told.wait_timeout(st, Duration::from_millis(if out > 0 { 10 } else { 1000 })).unwrap();
                st = g;
                if out == 0 || !t.timed_out() {
                    continue;
                }
            }
            let most = st.timeout();
            let body = to.as_ref().filter(|_| out < 2).map(|to| {
                told = st.tell;
                doc(|o| {
                    o.i32("replSetUpdatePosition", 1);
                    o.i64("term", st.kept.term);
                    let a = o.begin_el(ARRAY, b"at");
                    for (n, (i, x)) in st.others.iter().enumerate().filter(|(i, x)| Some(*i) == st.me || x.host != *to && x.applied.ts > 0).enumerate() {
                        let own = Some(i) == st.me;
                        let d = o.begin_el(DOC, &idx(n));
                        o.i64("id", x.id);
                        put_stamp(o, "applied", &if own { srv.db.log.last() } else { x.applied });
                        put_stamp(o, "durable", &if own { srv.db.log.durable() } else { x.durable });
                        o.end(d);
                    }
                    o.end(a);
                    o.str("$db", "admin");
                })
            });
            drop(st);
            let mut go = || {
                if let (Some(to), None) = (&to, &conn) {
                    conn = Some((to.clone(), Peer::dial(to, most)?, VecDeque::new()));
                }
                let (_, peer, ends) = conn.as_mut().unwrap();
                if let Some(b) = &body {
                    ends.push_back(Instant::now() + most);
                    return peer.send(b, &[], most).map(|_| None);
                }
                let now = Instant::now();
                if to.is_none() && ends[0] > now && peer.quiet() {
                    return Ok(None);
                }
                // it may have been here for long
                let d = peer.recv(ends[0].max(now + Duration::from_millis(50)), &|| true).and_then(crate::network::peer::good)?;
                ends.pop_front();
                Ok(Some(opt_int(&d, "term", -1)))
            };
            let r: Res<Option<i64>> = go();
            if r.is_err() {
                conn = None;
                std::thread::sleep(Duration::from_millis(20));
            }
            st = self.lock();
            match r {
                Ok(t) => t.iter().for_each(|&t| st.see_term(self, srv, t)),
                Err(_) => told = told.wrapping_sub(1), // once more
            }
        }
    }
    /// There is something new to report.
    pub fn tell(&self, st: &mut State) {
        st.tell += 1;
        self.told.notify_all();
    }
    /// The log reached the disk: works out what is now safe on a majority.
    pub fn commit(&self, srv: &Server) {
        if self.several() {
            let mut st = self.lock();
            self.advance(srv, &st);
            self.tell(&mut st);
            drop(st);
            srv.wrote();
            return;
        }
        let safe = srv.db.log.safe_ts.load(Acquire);
        if srv.db.committed.fetch_max(safe, SeqCst) < safe {
            srv.wrote();
        }
    }
    /// How far a write has to get that says nothing about it. With an arbiter among few members a majority may be out of reach.
    pub fn usual(&self) -> Concern {
        let st = self.lock();
        let c = st.kept.config.as_ref();
        let few = c.is_some_and(|c| {
            let arbiters = c.members.iter().filter(|m| m.vote() && m.arbiter).count();
            arbiters > 0 && c.voters() - arbiters <= c.majority()
        });
        Concern { w: if few { W::N(1) } else { W::Mode("majority".into()) }, j: false, most: 0, from: crate::commands::session::IMPLICIT }
    }
    /// Could a write ever reach as many members as this asks for?
    pub fn can_meet(&self, w: &W) -> Res<()> {
        let st = self.lock();
        let Some(c) = &st.kept.config else { return Ok(()) };
        let data = c.members.iter().filter(|m| !m.arbiter);
        let short = || err(UNSATISFIABLE_WRITE_CONCERN, "Not enough data-bearing nodes");
        let values = |tag: &str| {
            let mut v: Vec<&str> = data.clone().flat_map(|m| m.tags.iter().filter(|t| t.0 == tag).map(|t| &t.1[..])).collect();
            v.sort();
            v.dedup();
            v.len() as i64
        };
        match w {
            W::N(n) if *n > data.clone().count() as i64 => short(),
            W::N(_) => Ok(()),
            W::Mode(m) if m == "majority" || c.modes.iter().any(|x| x.0 == *m) => Ok(()),
            W::Mode(m) => err(UNKNOWN_REPL_WRITE_CONCERN, format!("No write concern mode named '{m}' found in replica set configuration")),
            W::Tags(t) => {
                if let Some((k, _)) = t.iter().find(|t| values(&t.0) == 0) {
                    return err(NO_SUCH_KEY, format!("No replica set tag key {k} in config"));
                }
                if t.iter().any(|(k, n)| values(k) < *n) { short() } else { Ok(()) }
            }
        }
    }
}
pub fn update_position(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    st.see_term(r, cx.srv, opt_int(cx.body, "term", -1));
    o.i64("term", st.kept.term);
    if opt_int(cx.body, "term", -1) < st.kept.term {
        return Ok(()); // it was in an older term, whose places prove nothing in this one
    }
    for d in get(cx.body, b"at").iter().flat_map(|a| a.items()) {
        let id = opt_int(d.v, "id", -1);
        let Some(i) = st.others.iter().position(|x| x.id == id).filter(|i| Some(*i) != st.me) else { continue };
        let x = &mut st.others[i];
        for (now, new) in [(&mut x.applied, get_stamp(d.v, "applied")), (&mut x.durable, get_stamp(d.v, "durable"))] {
            if order(&new) > order(now) {
                *now = new;
            }
        }
    }
    r.advance(cx.srv, &st);
    r.tell(&mut st);
    drop(st);
    cx.srv.wrote();
    Ok(())
}

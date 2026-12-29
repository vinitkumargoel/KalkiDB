//! Elections are those of Raft, with MongoDB's additions: dry runs, priorities, and a new primary that catches up first.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::network::peer::Peer;
use crate::replication::commands::repl;
use crate::replication::member::{get_stamp, order, put_stamp};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::{Catching, State};
use crate::storage::log::{NOTE, Stamp};
use crate::storage::oplog;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long a vote may take at most, and how long to listen for more once enough have come.
pub(super) const VOTING: Duration = Duration::from_secs(5);
pub(super) const MORE: Duration = Duration::from_millis(30);
/// A member whose disk has been at the same write for so long does not vote: it could not tell before the vote is over.
pub(super) const UNHEARD: Duration = Duration::from_secs(2);

impl Repl {
    /// Asks everyone who may vote. Returns the votes for this member, its own included, and the furthest log seen.
    pub(super) fn ask(&self, srv: &Server, term: i64, dry: bool) -> (usize, Option<(usize, Stamp)>) {
        let start = Instant::now();
        let (mut open, rx, need, mut votes, most) = {
            let st = self.lock();
            let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return (0, None) };
            let body = doc(|o| {
                o.i32("replSetRequestVotes", 1);
                o.str("setName", &self.name);
                o.bool("dryRun", dry);
                o.i64("term", term);
                o.i64("candidateId", c.members[me].id);
                o.f64("priority", c.members[me].priority);
                if dry && st.fled {
                    o.bool("primaryEnded", true);
                }
                o.i64("configVersion", c.version);
                o.i64("configTerm", c.term);
                put_stamp(o, "lastApplied", &srv.db.log.last());
                o.str("$db", "admin");
            });
            let most = st.timeout().min(VOTING);
            let (tx, rx) = mpsc::channel();
            let mut open = vec![];
            // those without a vote are asked too: one of them may have writes the others lack
            for (i, m) in c.members.iter().enumerate().filter(|(i, _)| *i != me) {
                let (tx, host, body, counts) = (tx.clone(), m.host.clone(), body.clone(), m.vote());
                let t = std::thread::Builder::new().name("vote".into()).stack_size(256 << 10).spawn(move || {
                    let r = Peer::dial(&host, most).and_then(|mut p| p.call(&body, most));
                    _ = tx.send((i, counts, r));
                });
                if t.is_ok() {
                    open.push(i);
                }
            }
            (open, rx, c.majority(), (c.members[me].vote()) as usize, most)
        };
        let last = Instant::now() + most;
        let (mut enough, mut best) = (None, None::<(usize, Stamp)>);
        while !open.is_empty() {
            let now = Instant::now();
            let end = if votes >= need {
                *enough.get_or_insert(now + if dry { Duration::ZERO } else { MORE })
            } else if best.is_some() {
                // Those silent for so long that they count as gone get as much time again as the others took. Waiting for them to
                // the last would have two candidates that voted for themselves try again at the same moment, for ever.
                let st = self.lock();
                let gone = open.iter().filter_map(|&i| st.others.get(i)?.heard).max().map_or(now, |t| t + st.timeout());
                gone.max(now + (now - start).max(MORE))
            } else {
                last
            };
            let Ok((i, counts, r)) = rx.recv_timeout(end.min(last).saturating_duration_since(Instant::now())) else { break };
            open.retain(|x| *x != i);
            let Ok(d) = r else { continue };
            votes += (counts && opt_bool(&d, "voteGranted", false)) as usize;
            let far = get_stamp(&d, "applied");
            if best.is_none_or(|b| order(&far) > order(&b.1)) {
                best = Some((i, far));
            }
            let mut st = self.lock();
            if let Some(x) = st.others.get_mut(i) {
                (x.heard, x.since) = (Some(Instant::now()), x.since.or(Some(Instant::now())));
            }
            st.see_term(self, srv, opt_int(&d, "term", -1));
            if st.kept.term > term {
                return (0, None);
            }
        }
        (votes, best)
    }
    /// Stands for election. True: this member is primary now, though it may have to catch up before it takes writes.
    pub fn stand(&self, srv: &Server, dry: bool, why: &str) -> bool {
        let need = |st: &State| st.kept.config.as_ref().map_or(usize::MAX, |c| c.majority());
        let fit = |st: &State| st.role == Role::Secondary && !st.resting() && st.me.is_some_and(|me| st.kept.config.as_ref().unwrap().members[me].electable());
        let term = self.lock().kept.term;
        if dry && self.ask(srv, term, true).0 < need(&self.lock()) {
            return false;
        }
        {
            let mut st = self.lock();
            if !fit(&st) || st.kept.term != term {
                return false;
            }
            let me = st.me.unwrap();
            // on disk before anyone hears of it: this member must not vote for somebody else in this term
            let kept = self.update(&mut st, |k| {
                k.term += 1;
                k.vote = Some(k.config.as_ref().unwrap().members[me].id);
            });
            if let Err(e) = kept {
                eprintln!("replication: cannot stand for election: {}", e.msg);
                return false;
            }
        }
        eprintln!("replication: standing for election in term {}: {why}", term + 1);
        let (votes, best) = self.ask(srv, term + 1, false);
        let mut st = self.lock();
        if votes < need(&st) || !fit(&st) || st.kept.term != term + 1 {
            return false;
        }
        let me = st.me;
        (st.role, st.primary, st.frozen) = (Role::Primary, me, None);
        let ahead = best.filter(|b| order(&b.1) > order(&srv.db.log.last()));
        let wait = st.kept.config.as_ref().unwrap().catch_up;
        st.catching = ahead.filter(|_| wait != 0).map(|(from, to)| Catching { from, to, until: (wait > 0).then(|| Instant::now() + Duration::from_millis(wait as u64)) });
        // the thread that copies must have stopped, or go on with what is missing
        self.moves.fetch_add(1, AcqRel);
        if st.catching.is_none() {
            self.reign(srv, &mut st);
        }
        self.beat_now(&mut st);
        self.changed(srv);
        true
    }
    /// The elected member begins to take writes.
    pub fn reign(&self, srv: &Server, st: &mut State) {
        st.catching = None;
        let term = st.kept.term;
        let mut next = st.kept.clone();
        next.led = true;
        let c = next.config.as_mut().unwrap();
        if c.term != -1 || term == 1 {
            c.term = term;
        }
        let log = &srv.db.log;
        let r = self.keep(&next).and_then(|_| {
            st.kept = next;
            let reopen = self.reopen.get();
            let _still = reopen.map(|_| srv.db.sessions.promises.copying.lock().unwrap());
            reopen.map_or(Ok(()), |f| f(srv))?;
            log.allow(Some(term as u32));
            let p = log.put(NOTE, 0, 0, &oplog::notice("new primary"))?;
            if reopen.is_some() {
                srv.db.sessions.promises.reigns(p.ts);
            }
            Ok(p)
        });
        match r {
            Ok(p) => {
                st.elected = Some((p.ts, now_ms()));
                self.moves.fetch_add(1, AcqRel);
                self.sweep.store(true, Release);
                log.ask_sync(log.written());
                eprintln!("replication: primary in term {term}");
                self.beat_now(st);
                self.changed(srv);
            }
            Err(e) => {
                eprintln!("replication: could not become primary: {}", e.msg);
                self.step_down(srv, st);
                st.frozen = Some(Instant::now() + Duration::from_secs(1));
            }
        }
    }
    /// Stops being primary.
    pub fn step_down(&self, srv: &Server, st: &mut State) {
        srv.db.log.allow(None);
        (st.role, st.primary, st.elected, st.catching) = (Role::Secondary, None, None, None);
        st.hear_primary();
        eprintln!("replication: no longer primary");
        self.purge.store(true, Release);
        self.moves.fetch_add(1, AcqRel);
        self.beat_now(st);
        self.changed(srv);
    }
}
pub fn request_votes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let b = cx.body;
    let (term, who, dry) = (opt_int(b, "term", -1), opt_int(b, "candidateId", -1), opt_bool(b, "dryRun", false));
    let mut st = r.lock();
    let mine = cx.srv.db.log.last();
    let last = get_stamp(b, "lastApplied");
    let no = 'no: {
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else { break 'no "this member has no configuration yet".to_string() };
        if opt_str(b, "setName") != Some(&r.name) {
            break 'no "candidate's set name differs from ours".into();
        }
        if term < st.kept.term {
            break 'no format!("candidate's term ({term}) is lower than mine ({})", st.kept.term);
        }
        if c.newer_than(opt_int(b, "configVersion", -1), opt_int(b, "configTerm", -1)) {
            break 'no "candidate's config is older than mine".into();
        }
        if !matches!(st.role, Role::Arbiter | Role::Primary | Role::Secondary | Role::Recovering) {
            // it may have been part of a majority for something it no longer has
            break 'no format!("this member is still in state {}", st.role.name());
        }
        if st.role != Role::Arbiter && order(&last) < order(&mine) {
            break 'no "candidate's data is staler than mine".into();
        }
        if !dry && term == st.kept.term && st.kept.vote.is_some_and(|v| v != who) {
            break 'no format!("already voted for another candidate ({}) this term ({term})", st.kept.vote.unwrap());
        }
        if cx.srv.db.log.stuck() > UNHEARD {
            break 'no "this member's disk does not answer, so it cannot note its vote".into();
        }
        // the candidate has given up on the primary early; one that others can reach stays
        if opt_bool(b, "primaryEnded", false) && st.primary_up() && st.primary.is_none_or(|p| c.members[p].id != who && st.others[p].refused.is_none()) {
            break 'no "this member can still reach the primary".into();
        }
        if c.members[me].arbiter && st.primary.is_some_and(|p| st.primary_up() && c.members[p].id != who && c.members[p].priority >= get(b, b"priority").map_or(0.0, |p| p.as_f64())) {
            break 'no "can see a healthy primary of equal or greater priority".into();
        }
        String::new()
    };
    if opt_bool(b, "primaryEnded", false) {
        r.beat_now(&mut st); // to see for itself, before it is asked again
    }
    if !dry {
        st.see_term(r, cx.srv, term);
        if no.is_empty() {
            r.update(&mut st, |k| (k.term, k.vote) = (term, Some(who)))?; // on disk before the answer
            st.hear_primary(); // gives the winner time to say so
        }
    }
    o.i64("term", st.kept.term);
    o.bool("voteGranted", no.is_empty());
    o.str("reason", &no);
    // (whoever wins need not wait for what a dead disk holds)
    if st.whole() && cx.srv.db.log.stuck() <= UNHEARD {
        put_stamp(o, "applied", &mine);
    }
    Ok(())
}

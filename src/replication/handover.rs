//! How a primary hands over to another member: when it is told to, when it stops, and when its disk fails.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::network::peer::Peer;
use crate::replication::commands::{none, repl};
use crate::replication::member::{Other, order};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::types::bson::*;
use std::sync::MutexGuard;
use std::time::{Duration, Instant};

impl Repl {
    /// A member that could be the next primary and is at most so many seconds behind; 0: it has everything.
    pub(super) fn follower(&self, srv: &Server, st: &State, secs: u64) -> Option<usize> {
        let c = st.kept.config.as_ref()?;
        let last = srv.db.log.last();
        let level = |x: &Other| if secs == 0 { order(&x.applied) == order(&last) } else { x.applied.term == last.term && (x.applied.ts >> 32) + secs >= last.ts >> 32 };
        let fit = |i: &usize| Some(*i) != st.me && c.members[*i].electable() && st.others[*i].up(st.timeout()) && st.others[*i].role == Role::Secondary && level(&st.others[*i]);
        (0..c.members.len()).filter(fit).max_by(|a, b| c.members[*a].priority.total_cmp(&c.members[*b].priority))
    }
    /// The member that is to follow a primary whose disk no longer answers: the one that has got furthest.
    pub(super) fn successor(&self, srv: &Server, st: &State) -> Option<usize> {
        let c = st.kept.config.as_ref()?;
        let term = srv.db.log.last().term;
        let fit = |i: &usize| Some(*i) != st.me && c.members[*i].electable() && st.others[*i].up(st.timeout()) && st.others[*i].role == Role::Secondary && st.others[*i].applied.term == term;
        (0..c.members.len()).filter(fit).max_by_key(|&i| (st.others[i].applied.ts, (c.members[i].priority * 1000.0) as i64))
    }
    /// Holds the writes back for a moment, if a member is close behind, until it is level. None: it did not get there, and writes go on, or
    /// this member is no longer primary.
    pub(super) fn level<'a>(&'a self, srv: &Server, mut st: MutexGuard<'a, State>) -> (MutexGuard<'a, State>, Option<usize>) {
        if self.follower(srv, &st, 2).is_none() {
            return (st, None);
        }
        let term = st.kept.term;
        srv.db.log.allow(None);
        let brief = Instant::now() + Duration::from_millis(500);
        while st.kept.term == term && st.role == Role::Primary && self.follower(srv, &st, 0).is_none() && Instant::now() < brief {
            st = self.told.wait_timeout(st, Duration::from_millis(5)).unwrap().0;
        }
        if st.role != Role::Primary || st.kept.term != term {
            return (st, None);
        }
        let next = self.follower(srv, &st, 0);
        if next.is_none() {
            srv.db.log.allow(Some(term as u32));
        }
        (st, next)
    }
    /// A server that is told to stop hands over first, if it can do so soon.
    pub fn leave(&self, srv: &Server) {
        if !self.several() {
            return;
        }
        let end = Instant::now() + Duration::from_secs(5);
        let mut st = self.lock();
        if st.role != Role::Primary {
            return;
        }
        srv.db.log.allow(None);
        let mut next = None;
        while Instant::now() < end && st.role == Role::Primary {
            next = self.follower(srv, &st, 0);
            if next.is_some() || !st.others.iter().any(|x| x.up(st.timeout())) {
                break;
            }
            st = self.told.wait_timeout(st, Duration::from_millis(20)).unwrap().0;
        }
        self.step_down(srv, &mut st);
        st.frozen = Some(end + Duration::from_secs(600));
        hand_over(st, next);
        std::thread::sleep(Duration::from_millis(100));
    }
}
/// Asks a member to stand for election at once, so that the set need not wait until it misses its primary.
pub(super) fn hand_over(st: MutexGuard<State>, to: Option<usize>) {
    let Some(host) = to.map(|i| st.others[i].host.clone()) else { return };
    drop(st);
    let ask = doc(|o| {
        o.i32("replSetStepUp", 1);
        o.bool("skipDryRun", true);
        o.str("$db", "admin");
    });
    std::thread::spawn(move || Peer::dial(&host, Duration::from_secs(2)).and_then(|mut p| p.call(&ask, Duration::from_secs(5))));
}
/// So many seconds from now, which a client chose.
pub(super) fn after(secs: i64) -> Res<Instant> {
    const MOST: i64 = 100 * 365 * 86_400;
    if secs > MOST { bad(format!("{secs} seconds are too many: {MOST} at most")) } else { Ok(Instant::now() + Duration::from_secs(secs.max(0) as u64)) }
}
pub fn stepdown(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let force = opt_bool(cx.body, "force", false);
    let secs = match cx.arg.as_i64() {
        Some(0) => 60,
        Some(n) if n < 0 => return bad("stepdown period must be a positive integer"),
        n => n.unwrap_or(60),
    };
    let wait = match get(cx.body, b"secondaryCatchUpPeriodSecs").and_then(|e| e.as_i64()) {
        Some(n) if n < 0 => return bad("secondaryCatchUpPeriodSecs period must be a positive or absent"),
        Some(n) => n,
        None => {
            if force {
                0
            } else {
                10
            }
        }
    };
    if secs < wait {
        return bad("stepdown period must be longer than secondaryCatchUpPeriodSecs");
    }
    let until = after(secs)?;
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    if st.role != Role::Primary {
        return err(NOT_PRIMARY, format!("not primary so can't step down; current state is {}", st.role.name()));
    }
    let end = Instant::now() + Duration::from_secs(wait as u64);
    let next = loop {
        let term = st.kept.term;
        let next;
        (st, next) = r.level(cx.srv, st);
        if st.role != Role::Primary || st.kept.term != term {
            return err(STEPPED_DOWN, "While waiting for secondaries to catch up before stepping down, this node decided to step down for other reasons");
        }
        if next.is_some() {
            break next;
        }
        if Instant::now() >= end {
            if force {
                break None;
            }
            return err(EXCEEDED_TIME_LIMIT, "No electable secondaries caught up as of the end of the catch-up period. Please use the replSetStepDown command with the argument {force: true} to force node to step down.");
        }
        st = r.told.wait_timeout(st, Duration::from_millis(50)).unwrap().0;
        if st.role != Role::Primary {
            return err(STEPPED_DOWN, "While waiting for secondaries to catch up before stepping down, this node decided to step down for other reasons");
        }
        drop(st);
        crate::base::work::look()?;
        st = r.lock();
    };
    r.step_down(cx.srv, &mut st);
    st.frozen = Some(until);
    hand_over(st, next);
    Ok(())
}
pub fn stepup(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    if st.role == Role::Primary {
        return Ok(());
    }
    if st.role != Role::Secondary || st.resting() {
        return err(COMMAND_FAILED, "Election failed.");
    }
    st.frozen = None;
    drop(st);
    if !r.stand(cx.srv, !opt_bool(cx.body, "skipDryRun", false), "it was asked to") {
        return err(COMMAND_FAILED, "Election failed.");
    }
    // done when it takes writes
    if !r.wait_for(cx, |st| st.role != Role::Primary || st.catching.is_none())? || !cx.srv.db.log.can_write() {
        return err(COMMAND_FAILED, "Election failed.");
    }
    Ok(())
}

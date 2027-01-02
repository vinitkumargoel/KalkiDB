//! What a member does by itself: it looks at how things are, again and again, and does what is due.
use crate::commands::cmd::Server;
use crate::replication::config::Config;
use crate::replication::member::order;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

/// How long nothing else is due, unless there is news.
const NOW: Duration = Duration::ZERO;
const SECOND: Duration = Duration::from_secs(1);

/// Do so many members hear this one without being able to reach it that they could elect another without it?
fn cut_off(st: &State, c: &Config) -> bool {
    let limit = st.timeout();
    st.rest().filter(|(_, m, x)| m.vote() && x.up(limit) && x.cut).count() >= c.majority()
}

impl Repl {
    /// Runs for as long as the server does: finds this member in the configuration, and holds elections.
    pub fn run(&self, srv: &Arc<Server>) {
        self.commit(srv);
        for (name, f) in [("copy", Repl::follow as fn(&Repl, &Arc<Server>)), ("report", |r, s| r.report(s)), ("watch", |r, s| r.watch(s)), ("files", |r, s| r.fill(s))] {
            let srv = srv.clone();
            let t = std::thread::Builder::new().name(name.into()).stack_size(8 << 20).spawn(move || {
                let _vital = crate::base::threads::Vital("replication");
                f(srv.repl.as_ref().unwrap(), &srv)
            });
            t.expect("a thread for replication");
        }
        while !srv.quit.load(Acquire) {
            if self.purge.swap(false, AcqRel) {
                srv.db.sessions.kill(&srv.db, None);
            }
            if self.sweep.swap(false, AcqRel) {
                let srv = srv.clone();
                _ = std::thread::Builder::new().name("sweep".into()).spawn(move || crate::pipeline::stages::out::sweep(&srv.db));
            }
            let wait = self.look(srv);
            let st = self.lock();
            drop(self.news.wait_timeout(st, wait).unwrap());
        }
    }
    /// Does whatever is to be done now. Returns how long there will be nothing else, unless there is news.
    fn look(&self, srv: &Arc<Server>) -> Duration {
        let mut st = self.lock();
        crate::base::clock::watch(st.role != Role::Primary);
        // (it goes to the disk while others wait for the state)
        let well = st.health.stuck.is_none();
        if let Some(c) = st.offer.take_if(|_| well) {
            self.take_offer(srv, st, c);
            return NOW;
        }
        let Some(c) = st.kept.config.clone() else { return SECOND };
        let Some(me) = st.me else { return self.find_place(srv, st, c) };
        self.tend(srv, &mut st);
        let limit = st.timeout();
        srv.db.wait_for(st.rest().filter(|(_, m, x)| !m.arbiter && x.applied.ts > 0).map(|(.., x)| x.applied.ts).collect());
        self.limit.store(limit.as_millis() as u64, Relaxed);
        let there = st.rest().filter(|(_, m, x)| m.vote() && x.up(limit)).count();
        self.spare.store(there >= c.majority(), Relaxed);
        self.see_disk(srv, &mut st, limit);
        let mut st = match self.recover(srv, st) {
            Ok(st) => st,
            Err(wait) => return wait,
        };
        if st.role == Role::Primary {
            return self.look_as_primary(srv, &mut st, &c, me);
        }
        if st.role != Role::Secondary || st.resting() || !c.members[me].electable() {
            return SECOND;
        }
        if let Some(t) = st.election.still_frozen() {
            return t.min(SECOND);
        }
        // one that hears the others but can't be reached by them would be no use as primary
        if cut_off(&st, &c) {
            return SECOND;
        }
        if st.primary_up() { self.look_past_primary(srv, st, &c, me) } else { self.look_for_primary(srv, st, &c) }
    }
    /// Another member has a newer configuration.
    fn take_offer<'a>(&'a self, srv: &Server, mut st: MutexGuard<'a, State>, c: Config) {
        if st.kept.config.as_ref().is_some_and(|old| !c.newer(old)) {
            return;
        }
        let mut me = self.same_place(&st, &c);
        if me.is_none() {
            // (the addresses of the others are known, if it was a member. This must not take longer than it has to: nobody holds elections meanwhile)
            let old = st.kept.config.clone().filter(|_| st.me.is_some());
            let known: Vec<&str> = old.iter().flat_map(|o| &o.members).map(|m| &m.host[..]).collect();
            drop(st);
            me = self.find_me(&c, &known);
            st = self.lock();
        }
        if st.kept.config.as_ref().is_none_or(|old| c.newer(old))
            && let Err(e) = self.adopt(srv, &mut st, c, me)
        {
            eprintln!("replication: cannot store the new configuration: {}", e.msg);
        }
    }
    /// Looks for this member in the configuration that it has. One that is not in it goes on looking: it may only not have reached itself when it
    /// got it.
    fn find_place(&self, srv: &Server, st: MutexGuard<State>, c: Config) -> Duration {
        drop(st);
        let me = self.find_me(&c, &[]);
        let mut st = self.lock();
        if st.kept.config.as_ref() != Some(&c) || st.me.is_some() {
            return NOW;
        }
        if me.is_none() {
            if st.role != Role::Removed {
                eprintln!("replication: none of the members in the configuration is this server; trying again");
            }
            return Duration::from_secs(5);
        }
        self.join(srv, &mut st, me);
        NOW
    }
    /// A primary steps down when it does not see a majority, and takes writes once it has caught up.
    fn look_as_primary(&self, srv: &Server, st: &mut State, c: &Config, me: usize) -> Duration {
        let limit = st.timeout();
        let there = c.members[me].vote() as usize + st.rest().filter(|(_, m, x)| m.vote() && x.up(limit)).count();
        if there < c.majority() {
            eprintln!("replication: cannot see a majority of the members");
            self.step_down(srv, st);
            return NOW;
        }
        if cut_off(st, c) {
            eprintln!("replication: a majority of the members cannot reach this one, although it hears them");
            self.step_down(srv, st);
            return NOW;
        }
        if let Some(x) = &st.election.catching {
            if order(&srv.db.log.last()) >= order(&x.to) || x.until.is_some_and(|t| t <= Instant::now()) || !st.others[x.from].up(limit) {
                self.reign(srv, st);
            }
            return Duration::from_millis(20);
        }
        self.take_in(srv, st).unwrap_or(limit / 10)
    }
    /// There is a primary: this member takes over if it has a higher priority and is close behind.
    fn look_past_primary(&self, srv: &Server, mut st: MutexGuard<State>, c: &Config, me: usize) -> Duration {
        let (limit, first) = (st.timeout(), st.primary.unwrap());
        let own = c.members[me].priority;
        // (a member with a full disk would only have to hand over again)
        if own <= c.members[first].priority || st.health.full.is_some() {
            st.election.takeover = None;
            return Duration::from_millis(100).max(limit / 20);
        }
        let above = c.members.iter().filter(|m| m.priority > own).count() as u32;
        let due = st.election.takeover_due(limit, above);
        let (theirs, mine) = (st.others[first].applied, srv.db.log.last());
        if due && theirs.term == mine.term && (theirs.ts >> 32).saturating_sub(mine.ts >> 32) <= 2 {
            st.election.takeover = None;
            drop(st);
            self.stand(srv, true, "this member has a higher priority");
        }
        Duration::from_millis(100)
    }
    /// There is no primary: this member stands for election once it has waited long enough.
    fn look_for_primary(&self, srv: &Server, mut st: MutexGuard<State>, c: &Config) -> Duration {
        st.election.takeover = None;
        let (now, limit, alone) = (Instant::now(), st.timeout(), c.voters() == 1);
        // Whoever started the set becomes its first primary, as people expect: they go on there with creating a user. The others
        // give it time.
        let first = st.kept.term == 0 && st.election.starter;
        let due = st.election.heard + if first || alone { Duration::ZERO } else { st.election.patience };
        if due > now {
            return (due - now).min(SECOND);
        }
        st.election.heard = now;
        let fled = st.election.fled;
        drop(st);
        if self.stand(srv, true, "there is no primary") {
            return NOW;
        }
        let mut st = self.lock();
        if st.election.heard == now {
            // neither a primary nor a vote for somebody else came in between
            let answered = st.others.iter().any(|x| x.heard > Some(now));
            st.election.lost(limit, if answered { now.elapsed() } else { Duration::ZERO }, fled);
        }
        if alone { SECOND } else { st.election.patience.min(Duration::from_millis(if first { 50 } else { 200 })) }
    }
}

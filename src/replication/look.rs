//! What a member does by itself: it looks at how things are, again and again, and does what is due.
use crate::commands::cmd::Server;
use crate::replication::member::{order, random_ms};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

impl Repl {
    /// Runs for as long as the server does: finds this member in the configuration, and holds elections.
    pub fn run(&self, srv: &Arc<Server>) {
        self.commit(srv);
        for (name, f) in [("copy", Repl::follow as fn(&Repl, &Arc<Server>)), ("report", |r, s| r.report(s)), ("watch", |r, s| r.watch(s))] {
            let srv = srv.clone();
            let t = std::thread::Builder::new().name(name.into()).stack_size(8 << 20).spawn(move || {
                let _vital = crate::network::net::Vital("replication");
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
                _ = std::thread::Builder::new().name("sweep".into()).spawn(move || crate::pipeline::out::sweep(&srv.db));
            }
            let wait = self.look(srv);
            let st = self.lock();
            drop(self.news.wait_timeout(st, wait).unwrap());
        }
    }
    /// Does whatever is to be done now. Returns how long there will be nothing else, unless there is news.
    pub(super) fn look(&self, srv: &Arc<Server>) -> Duration {
        let mut st = self.lock();
        // (it goes to the disk while others wait for the state)
        let well = st.stuck.is_none();
        if let Some(c) = st.offer.take_if(|_| well) {
            if st.kept.config.as_ref().is_some_and(|old| !c.newer(old)) {
                return Duration::ZERO;
            }
            drop(st);
            let me = self.find_me(srv, &c);
            st = self.lock();
            if st.kept.config.as_ref().is_none_or(|old| c.newer(old))
                && let Err(e) = self.adopt(srv, &mut st, c, me)
            {
                eprintln!("replication: cannot store the new configuration: {}", e.msg);
            }
            return Duration::ZERO;
        }
        let Some(c) = st.kept.config.clone() else { return Duration::from_secs(1) };
        let Some(me) = st.me else {
            if st.role == Role::Removed {
                return Duration::from_secs(1);
            }
            drop(st);
            let me = self.find_me(srv, &c);
            st = self.lock();
            if st.kept.config.as_ref() != Some(&c) || st.me.is_some() {
                return Duration::ZERO;
            }
            if me.is_none() {
                eprintln!("replication: none of the members in the configuration is this server; trying again");
                return Duration::from_secs(5);
            }
            self.join(srv, &mut st, me);
            return Duration::ZERO;
        };
        self.tend(srv, &mut st);
        let now = Instant::now();
        let limit = st.timeout();
        srv.db.wait_for(c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| *i != me && !m.arbiter && x.applied.ts > 0).map(|(_, (_, x))| x.applied.ts).collect());
        self.limit.store(limit.as_millis() as u64, Relaxed);
        self.spare.store(c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| *i != me && m.vote() && x.up(limit)).count() >= c.majority(), Relaxed);
        self.see_disk(srv, &mut st, limit);
        st = match self.recover(srv, st) {
            Ok(st) => st,
            Err(wait) => return wait,
        };
        if st.role == Role::Primary {
            let there = c.members.iter().enumerate().filter(|(i, m)| m.vote() && (*i == me || st.others[*i].up(limit))).count();
            if there < c.majority() {
                eprintln!("replication: cannot see a majority of the members");
                self.step_down(srv, &mut st);
                return Duration::ZERO;
            }
            if let Some(x) = &st.catching {
                if order(&srv.db.log.last()) >= order(&x.to) || x.until.is_some_and(|t| t <= now) || !st.others[x.from].up(limit) {
                    self.reign(srv, &mut st);
                }
                return Duration::from_millis(20);
            }
            self.take_in(srv, &mut st);
            return limit / 10;
        }
        if st.role != Role::Secondary || st.resting() || !c.members[me].electable() {
            return Duration::from_secs(1);
        }
        if let Some(t) = st.frozen {
            if t > now {
                return (t - now).min(Duration::from_secs(1));
            }
            st.frozen = None;
        }
        if st.primary_up() {
            let than = c.members[st.primary.unwrap()].priority;
            if c.members[me].priority <= than {
                st.takeover = None;
                return Duration::from_millis(100).max(limit / 20);
            }
            // the further down in the order, the longer it waits
            let above = c.members.iter().filter(|m| m.priority > c.members[me].priority).count() as u32;
            let at = *st.takeover.get_or_insert_with(|| now + limit * (above + 1) + random_ms(limit.as_millis() as i64 / 10));
            let first = order(&st.others[st.primary.unwrap()].applied);
            let mine = srv.db.log.last();
            if at <= now && first.0 == mine.term && (first.1 >> 32).saturating_sub(mine.ts >> 32) <= 2 {
                st.takeover = None;
                drop(st);
                self.stand(srv, true, "this member has a higher priority");
            }
            return Duration::from_millis(100);
        }
        st.takeover = None;
        let fled = st.fled;
        // Whoever started the set becomes its first primary, as people expect: they go on there with creating a user. The others
        // give it time.
        let patience = if st.kept.term == 0 && st.starter || c.voters() == 1 { Duration::ZERO } else { st.patience };
        let due = st.heard + patience;
        if due > now {
            return (due - now).min(Duration::from_secs(1));
        }
        st.heard = now;
        let hurry = st.kept.term == 0 && st.starter;
        drop(st);
        if self.stand(srv, true, "there is no primary") {
            return Duration::ZERO;
        }
        st = self.lock();
        if st.heard == now {
            // Neither a primary nor a vote for somebody else came in between. If others are there, the random part begins when the
            // round is over and is long beside it: else the next round of two candidates would end like this one.
            let took = if st.others.iter().any(|x| x.heard > Some(now)) { now.elapsed() } else { Duration::ZERO };
            let random = (limit.min(Duration::from_millis(1500)) / 3).max((took * 2).min(limit / 2));
            st.patience = if fled { Duration::from_millis(100) + random_ms(200) } else { (limit / 4).min(Duration::from_secs(1)).max(took) + random_ms(random.as_millis() as i64) };
        }
        if c.voters() == 1 { Duration::from_secs(1) } else { st.patience.min(Duration::from_millis(if hurry { 50 } else { 200 })) }
    }
}

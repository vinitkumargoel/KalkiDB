//! A member whose disk hangs or whose files are damaged: it hands over, gets its data anew, or ends.
use crate::commands::cmd::Server;
use crate::network::peer::Peer;
use crate::replication::again::{again, make_way, start_over};
use crate::replication::handover::hand_over;
use crate::replication::member::{Other, order};
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::types::bson::*;
use std::path::Path;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

impl Repl {
    /// Ends the server if its disk hangs while a lock is held that everything here needs, as then it can neither hand over nor answer
    /// anybody. The others see at once that it has ended. Takes no lock itself.
    pub(super) fn watch(&self, srv: &Server) {
        const LEAST: Duration = Duration::from_secs(10);
        while !srv.quit.load(Acquire) {
            std::thread::sleep(Duration::from_millis(250));
            let slow = srv.db.log.blocked().max(crate::storage::log::ago(&self.keeping));
            if slow >= LEAST.max(Duration::from_millis(self.limit.load(Relaxed))) && self.spare.load(Relaxed) {
                say(format!("the disk has not finished a write for {} seconds, and nothing goes on without it. This server ends, so that another one takes over", slow.as_secs()));
                crate::commands::diary::line('F', "CONTROL", crate::commands::diary::id::FATAL, "The disk does not answer", crate::types::bson::EMPTY); // (not flushed: it may be the same disk)
                std::thread::sleep(Duration::from_millis(100));
                crate::base::sys::cut_all(true); // the process stays until the disk answers, and so would its connections
                crate::base::sys::end_now();
            }
        }
    }
    /// Notes whether the disk answers. A member whose disk does not is no good for reads or as primary, though it still talks to others.
    pub(super) fn see_disk(&self, srv: &Server, st: &mut State, limit: Duration) {
        let (now, slow) = (Instant::now(), srv.db.log.stuck());
        match st.stuck {
            None if slow >= limit => {
                st.stuck = Some(now);
                say(format!("the disk has not finished a write for {} seconds", slow.as_secs()));
                self.beat_now(st);
                self.changed(srv);
            }
            Some(_) if slow >= Duration::from_secs(1) => st.stuck = Some(now),
            Some(t) if now - t > limit => {
                st.stuck = None;
                say("the disk answers again".into());
                self.beat_now(st);
                self.changed(srv);
            }
            _ => {}
        }
    }
    /// What this member does about its own faults, when the others can do without it: it hands over, or gets its data anew. Err: how long to
    /// wait until the next look.
    pub(super) fn recover<'a>(&'a self, srv: &Arc<Server>, mut st: MutexGuard<'a, State>) -> Result<MutexGuard<'a, State>, Duration> {
        let reigns = st.role == Role::Primary && st.catching.is_none();
        if st.stuck.is_some() {
            let Some(next) = self.successor(srv, &st).filter(|_| reigns) else { return Ok(st) };
            say(format!("handing over to {}, as this server's disk does not answer", st.others[next].host));
            self.step_down(srv, &mut st);
            crate::base::sys::cut_all(false); // before the request to the next one, which would be cut too
            hand_over(st, Some(next));
            return Err(Duration::ZERO);
        }
        if !crate::commands::params::on("resyncAutomatically") {
            return Ok(st);
        }
        let hurt = srv.db.is_hurt();
        if hurt && reigns && self.spared(&st) {
            let next;
            (st, next) = self.level(srv, st);
            if next.is_some() {
                say("handing over, as this server's data files are damaged".into());
                self.step_down(srv, &mut st);
                hand_over(st, next);
                return Err(Duration::ZERO);
            }
        }
        // only from a set that is alive, and has everything that was ever confirmed
        let good = st.primary.is_some_and(|p| Some(p) != st.me && st.primary_up() && !st.others[p].damaged);
        if !good || st.role == Role::Primary {
            return Ok(st);
        }
        if hurt && st.role == Role::Secondary && self.spared(&st) {
            self.anew(srv, &mut st, true, "its data files are damaged");
        } else if st.role == Role::Recovering && !st.gone.is_empty() {
            let (c, limit, mine) = (st.kept.config.as_ref().unwrap(), st.timeout(), order(&srv.db.log.last()));
            // somebody else's log may go back further
            let hope = |(i, x): (usize, &Other)| {
                let use_it = Some(i) == st.primary || c.chaining && x.up(limit) && x.role == Role::Secondary && order(&x.applied) > mine;
                Some(i) != st.me && !c.members[i].arbiter && use_it && !st.gone.contains(&x.host)
            };
            if !st.others.iter().enumerate().any(hope) {
                let keep = st.apart;
                self.anew(srv, &mut st, keep, "it was away for longer than the others' logs go back");
            }
        }
        Ok(st)
    }
    /// Copies everything from the others again. What is here is moved aside if it is damaged, or if somebody may miss some of it: `keep`, or
    /// this member has been primary, and has writes that no other member got. Returns only if that is not possible.
    pub(super) fn anew(&self, srv: &Server, st: &mut State, keep: bool, why: &str) {
        let keep = keep || st.kept.led;
        if keep && !srv.db.log.fits_twice() {
            if !st.told {
                say(format!("{why}, so this server has to copy everything from the others. It would keep its old files, but the disk has no room for both: empty its folder and start it again"));
                st.told = true;
            }
            return;
        }
        match self.update(st, |k| (k.copying, k.copied, k.cut) = (if keep { 1 } else { 2 }, None, None)) {
            Ok(()) => start_over(srv, &format!("{why}, so this server copies everything from the others")),
            Err(e) => eprintln!("replication: {why}, but this server cannot start over: {}", e.msg),
        }
    }
    /// For a start whose data files are damaged: where the set is alive without this member, its files are moved aside, and it copies the data
    /// from the others. Returns why that is not possible.
    pub fn rescue(&self, dir: &Path) -> String {
        const WAIT: Duration = Duration::from_secs(60);
        let c = match self.config() {
            Some(c) if c.members.len() > 1 => c,
            _ => return "there is no other member to copy the data from".into(),
        };
        let ask = doc(|o| {
            o.i32("hello", 1);
            o.str("$db", "admin");
        });
        let leads = |h: &str| {
            let r = Peer::dial(h, Duration::from_secs(2)).and_then(|mut p| p.call(&ask, Duration::from_secs(2)));
            r.is_ok_and(|d| opt_bool(&d, "isWritablePrimary", false) && opt_str(&d, "setName") == Some(&self.name))
        };
        let end = Instant::now() + WAIT;
        loop {
            if let Some(m) = c.members.iter().find(|m| leads(&m.host)) {
                let mut st = self.lock();
                let r = self.update(&mut st, |k| (k.copying, k.copied, k.cut) = (1, None, None));
                return match r.and_then(|_| Ok(make_way(dir, 1)?)) {
                    Ok(()) => again(&format!("{} is primary, so this server copies the data from the set", m.host)),
                    Err(e) => format!("its files could not be moved aside: {}", e.msg),
                };
            }
            if Instant::now() > end || crate::base::stop::stopped() {
                return "no primary was found to copy the data from".into();
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    /// Would a majority be well without this member?
    pub(super) fn spared(&self, st: &State) -> bool {
        let Some(c) = &st.kept.config else { return false };
        let well = |i: usize, x: &Other| c.members[i].vote() && !c.members[i].arbiter && x.up(st.timeout()) && matches!(x.role, Role::Primary | Role::Secondary) && !x.damaged;
        st.others.iter().enumerate().filter(|(i, x)| Some(*i) != st.me && well(*i, x)).count() >= c.majority()
    }
}
/// Tells the operator. On a thread of its own: the log may be on the disk that does not answer.
pub(super) fn say(msg: String) {
    std::thread::spawn(move || crate::base::report::say('W', "REPL", &msg));
}

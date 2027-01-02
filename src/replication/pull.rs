//! How a member gets the records it lacks from another: it picks one to copy from, asks it again and again, and makes the changes.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::network::peer::Peer;
use crate::replication::member::{get_stamp, order, put_stamp};
use crate::replication::records::{Arrived, recs_of};
use crate::replication::repl::Repl;
use crate::replication::replay::Applier;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::storage::log::{Rec, Stamp};
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Bytes of records in one answer, about.
pub(super) const BATCH: usize = 4 << 20;
/// Milliseconds to another member from which on questions to it stay open, see `ask_for`. Test builds do it with all.
const FAR: i64 = if cfg!(feature = "tiny-segments") { 0 } else { 1 };

/// The member to copy from.
pub(super) struct Source {
    /// The id of the member that copies, which is this one.
    pub(super) id: i64,
    pub(super) host: String,
    /// What `Repl::moves` was when it was picked. Once that changes another may be better.
    pub(super) moves: u64,
}
/// A request for records.
pub(super) struct Ask {
    /// The member that asks.
    pub(super) me: i64,
    /// It has all records up to this one, and so many of the next group.
    pub(super) after: Stamp,
    pub(super) skip: usize,
    /// How long the other may wait for new ones.
    pub(super) wait: Duration,
    /// It is given up when `Repl::moves` is no longer this.
    pub(super) moves: Option<u64>,
}
impl Repl {
    /// Picks the member to copy from. None: there is nobody, or no need.
    fn source(&self, srv: &Server, st: &mut State) -> Option<Source> {
        let (c, me) = (st.kept.config.as_ref()?, st.me?);
        let catching = st.role == Role::Primary && st.election.catching.is_some();
        if c.members[me].arbiter || st.health.stuck.is_some() || !(catching || matches!(st.role, Role::Secondary | Role::Startup2 | Role::Recovering)) {
            return None;
        }
        let (mine, limit, now) = (order(&srv.db.log.last()), st.timeout(), Instant::now());
        let own = &c.members[me].host;
        let good = |i: usize, strict: bool| {
            let x = &st.others[i];
            let m = &c.members[i];
            i != me
                && !m.arbiter
                && x.up(limit)
                && matches!(x.role, Role::Primary | Role::Secondary)
                && x.avoid.is_none_or(|t| t <= now)
                && (x.role == Role::Primary && !catching || order(&x.applied) > mine && x.source != *own)
                && !(strict && (m.hidden && !c.members[me].hidden || m.delay > c.members[me].delay))
        };
        // after a first copy that failed another member is asked than before, as the fault may be with that one
        let other = st.role == Role::Startup2 && st.kept.tries % 2 == 1 && !catching;
        let other = other && (0..c.members.len()).any(|i| Some(i) != st.primary && good(i, true));
        let far = |strict: bool| (0..c.members.len()).filter(|&i| good(i, strict) && !(other && Some(i) == st.primary)).max_by_key(|&i| (order(&st.others[i].applied), -st.others[i].ping));
        let i = if catching {
            Some(st.election.catching.as_ref().unwrap().from).filter(|&i| good(i, false)).or_else(|| far(false))
        } else {
            let asked = st.copies.asked.as_ref().and_then(|h| c.members.iter().position(|m| m.host == *h)).filter(|&i| good(i, false));
            let first = st.primary.filter(|&p| p != me && !other && good(p, false));
            asked.or(first).or_else(|| if c.chaining || other || st.primary.is_none() { far(true).or_else(|| far(false)) } else { None })
        }?;
        Some(Source { id: c.members[me].id, host: c.members[i].host.clone(), moves: self.moves.load(Acquire) })
    }
    /// Copies from others for as long as the server runs.
    pub(super) fn follow(&self, srv: &Arc<Server>) {
        let mut said = String::new();
        while !srv.quit.load(Acquire) {
            let src = {
                let mut st = self.lock();
                let s = self.source(srv, &mut st);
                let host = s.as_ref().map(|s| s.host.clone());
                if st.copies.source != host {
                    st.copies.source = host;
                    self.tell(&mut st);
                }
                let Some(s) = s else {
                    drop(self.news.wait_timeout(st, Duration::from_millis(100)).unwrap());
                    continue;
                };
                s
            };
            let limit = self.lock().timeout();
            let r = Peer::dial(&src.host, limit).and_then(|mut p| {
                p.patient = true;
                self.stream(srv, &src, &mut p)
            });
            if let Err(e) = r {
                let msg = format!("copying from {}: {}", src.host, e.in_log());
                if said != msg {
                    eprintln!("replication: {msg}");
                    said = msg;
                }
                let mut st = self.lock();
                if e.code == HOST_UNREACHABLE && self.moves.load(Acquire) == src.moves {
                    self.beat_now(&mut st); // if it has ended, the heartbeats find out at once
                }
                if self.moves.load(Acquire) == src.moves
                    && let Some(x) = st.others.iter_mut().find(|x| x.host == src.host)
                {
                    x.avoid = Some(Instant::now() + Duration::from_millis(500));
                }
                drop(st);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
    /// Asks for records, and learns from the answer who is primary.
    pub(super) fn ask_for(&self, srv: &Server, p: &mut Peer, ask: &Ask) -> Res<Vec<u8>> {
        let (term, limit, far, set) = {
            let st = self.lock();
            let from = st.copies.source.as_ref().and_then(|h| st.others.iter().find(|x| x.host == *h));
            (st.kept.term, st.timeout(), from.is_some_and(|x| x.ping >= FAR), st.kept.config.as_ref().and_then(|c| c.id))
        };
        let body = doc(|o| {
            o.i32("_pullRecords", 1);
            o.i64("id", ask.me);
            o.i64("term", term);
            set.inspect(|id| o.raw(OID, b"setId", id));
            put_stamp(o, "after", &ask.after);
            o.i64("skip", ask.skip as i64);
            o.i64("known", srv.db.committed() as i64);
            o.i64("wait", ask.wait.as_millis() as i64);
            o.str("$db", "admin");
        });
        // A source a millisecond or more away goes on waiting for records after a mere word of the commit point: what it was asked
        // still holds, as no record has come since. Nearby that saves nothing, and more writes go together without it.
        let go = || ask.moves.is_none_or(|m| self.moves.load(Acquire) == m) && !srv.quit.load(Acquire);
        let d = if p.more || far && !ask.wait.is_zero() { p.call_more(&body, ask.wait + limit, &go) } else { p.call_while(&body, ask.wait + limit, &go) }?;
        let mut st = self.lock();
        st.see_term(self, srv, opt_int(&d, "term", -1));
        // a member that sees the primary is as good as the primary
        if opt_int(&d, "term", -1) == st.kept.term
            && let Some(id) = get(&d, b"primaryId").and_then(|e| e.as_i64())
            && let Some(i) = st.others.iter().position(|x| x.id == id).filter(|i| Some(*i) != st.me)
        {
            if st.primary != Some(i) {
                st.primary = Some(i);
                self.changed(srv);
            }
            st.hear_primary();
        }
        Ok(d)
    }
    /// Is a source still the one to copy from?
    fn stays_with(&self, srv: &Server, src: &Source) -> bool {
        self.moves.load(Acquire) == src.moves && !srv.quit.load(Acquire)
    }
    /// Copies from one member until there is a reason to look for another.
    fn stream(&self, srv: &Arc<Server>, src: &Source, p: &mut Peer) -> Res<()> {
        let db = &srv.db;
        if db.log.last().ts == 0 || self.lock().role == Role::Startup2 {
            return self.first_copy(srv, src, p);
        }
        // what a former primary has open ends now, or its claims would be in the way
        while db.sessions.open() {
            if !self.stays_with(srv, src) {
                return Ok(()); // not to go on: records applied now would run into those claims
            }
            db.sessions.kill(db, None);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut to = Applier::default();
        to.beside = Some(db.clone());
        let mut arrived = Arrived::default();
        while self.stays_with(srv, src) {
            let after = db.log.last();
            let wait = Duration::from_millis((self.lock().timeout().as_millis() as u64 / 2).min(2000));
            let d = self.ask_for(srv, p, &Ask { me: src.id, after, skip: arrived.skip, wait, moves: Some(src.moves) })?;
            match opt_str(&d, "verdict") {
                None => {}
                Some("differs") => return self.go_back(srv, src, p),
                Some("behind") => {
                    // the primary always knows better, whatever it has
                    let last = get_stamp(&d, "last");
                    if order(&last) < order(&after) {
                        return err(INTERNAL_ERROR, format!("it is behind this member, at {:?}", order(&last)));
                    }
                    // it has got further since, but whether from where this member is has not been looked at
                    continue;
                }
                Some("gone") => {
                    self.no_way(srv, &src.host, false);
                    return err(INTERNAL_ERROR, "its log does not go back as far as this member's end");
                }
                Some(_) => continue,
            }
            self.on_the_way(srv);
            if !arrived.take(recs_of(&d)?, |recs| self.apply(srv, src, &mut to, recs))? {
                return Ok(());
            }
            self.see_settings(srv, &mut to)?;
            // up to its own end this member now has the same records as the other
            self.committed(srv, (opt_int(&d, "safe", 0) as u64).min(db.log.last().ts));
            srv.wrote();
            let mut st = self.lock();
            if st.kept.copied.is_some_and(|c| c <= db.committed()) {
                self.update(&mut st, |k| k.copied = None)?;
            }
        }
        Ok(())
    }
    /// The log of this member's source goes on where its own ends.
    fn on_the_way(&self, srv: &Server) {
        let mut st = self.lock();
        (st.copies.gone, st.copies.apart) = (vec![], false);
        if st.role == Role::Recovering {
            st.role = Role::Secondary;
            self.changed(srv);
        }
    }
    /// Makes the changes of whole groups, each once its time has come. False: this member is to copy from another one now, or to stop.
    fn apply(&self, srv: &Server, src: &Source, to: &mut Applier, mut recs: &[Rec]) -> Res<bool> {
        while !recs.is_empty() {
            let (now, later) = recs.split_at(self.due(recs));
            if now.is_empty() {
                // a member that is to stay behind
                if !self.stays_with(srv, src) {
                    return Ok(false);
                }
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            {
                let _here = srv.db.sessions.promises.copying.lock().unwrap();
                let done = to.run(&srv.db, now);
                self.files.saw(srv, now); // (after an error too: some may have been applied)
                done?;
            }
            recs = later;
            self.applied(srv);
        }
        Ok(true)
    }
    /// Takes up settings and users that came with the last changes.
    fn see_settings(&self, srv: &Server, to: &mut Applier) -> Res<()> {
        if std::mem::take(&mut to.settings) {
            crate::commands::state::load(&srv.db)?;
        }
        if let Some(old) = to.users.take() {
            let now = srv.db.catalog()?.users.clone();
            crate::commands::users::gone(srv, &old, &now);
        }
        // (once there is a user, nobody gets in without one any more)
        if srv.auth && !srv.settled.load(Relaxed) && !srv.db.catalog()?.users.is_empty() {
            srv.settled.store(true, Relaxed);
        }
        Ok(())
    }
    /// How many of these records this member may have by now. Whole groups only.
    fn due(&self, recs: &[Rec]) -> usize {
        let mut st = self.lock();
        let delay = match (&st.kept.config, st.me) {
            (Some(c), Some(me)) => c.members[me].delay,
            _ => 0,
        };
        if delay == 0 {
            st.copies.waits = None;
            return recs.len();
        }
        // By the clocks, or if one of them is wrong by how long the primary has had it
        let (now, long) = (now_ms(), Duration::from_secs(delay as u64));
        let young = |r: &Rec| r.stamp().filter(|s| s.wall > now - delay * 1000 && !st.news.is_old(order(s), long));
        let n = recs.iter().position(|r| young(r).is_some()).unwrap_or(recs.len());
        st.copies.waits = recs.get(n).and_then(young).filter(|s| s.wall > now + 1000).map(|s| {
            format!("the next change is dated {} s ahead of this server's clock. It is taken over when the primary has had it for {delay} s", (s.wall - now) / 1000)
        });
        recs[..n].iter().rposition(|r| !r.part).map_or(0, |i| i + 1)
    }
    /// New records are in the log: has them put on disk, and tells everyone who waits.
    fn applied(&self, srv: &Server) {
        let log = &srv.db.log;
        log.ask_sync(log.written());
        let mut st = self.lock();
        self.tell(&mut st);
        if st.election.catching.is_some() {
            self.news.notify_all();
        }
        drop(st);
        srv.wrote();
    }

    /// The log of this member's source can't bring it up to date. `apart`: because this one has records that the other lacks. Once that is so with
    /// all others, recover() has everything copied again.
    pub(super) fn no_way(&self, srv: &Server, host: &str, apart: bool) {
        let mut st = self.lock();
        if st.role == Role::Secondary {
            st.role = Role::Recovering;
            self.changed(srv);
        }
        if !st.copies.gone.iter().any(|h| h == host) {
            st.copies.gone.push(host.into());
        }
        st.copies.apart |= apart;
        self.news.notify_all();
    }
}

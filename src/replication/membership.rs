//! Which configuration is in force, and how it changes: a set is started, members come and go.
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::network::peer::Peer;
use crate::replication::commands::{none, repl};
use crate::replication::config::{Config, MOST_ASKED, Member};
use crate::replication::kept::Copying;
use crate::replication::member::Other;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::storage::log::NOTE;
use crate::storage::oplog;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

impl Repl {
    /// Which member of a configuration is this process? Asks each of them.
    pub(super) fn find_me(&self, srv: &Server, c: &Config) -> Option<usize> {
        let ask = doc(|o| {
            o.i32("_isSelf", 1);
            o.str("$db", "admin");
        });
        let mine = |h: &str| {
            let mut p = Peer::dial(h, Duration::from_secs(5)).ok()?;
            let r = p.call(&ask, Duration::from_secs(5)).ok()?;
            (get(&r, b"id")?.v == self.process).then_some(())
        };
        // those with this server's port are the likely ones
        let port = format!(":{}", srv.port);
        let (a, b): (Vec<usize>, Vec<usize>) = (0..c.members.len()).partition(|&i| c.members[i].host.ends_with(&port));
        a.into_iter().chain(b).find(|&i| mine(&c.members[i].host).is_some())
    }
    /// Takes over a configuration in which this member has the given place, or none.
    pub(super) fn adopt(&self, srv: &Server, st: &mut State, c: Config, me: Option<usize>) -> Res<()> {
        let mut next = st.kept.clone();
        next.config = Some(c);
        self.keep(&next)?;
        let was = st.me;
        let host = |st: &State, i: Option<usize>| Some(st.kept.config.as_ref()?.members[i?].host.clone());
        let primary = host(st, st.primary);
        st.kept = next;
        let c = st.kept.config.as_ref().unwrap();
        st.primary = c.members.iter().position(|m| Some(&m.host) == primary.as_ref());
        if let Some(x) = &mut st.election.catching {
            x.until = Some(Instant::now()); // the places have changed
            x.from = 0;
        }
        let old = std::mem::take(&mut st.others);
        st.others = c.members.iter().map(|m| old.iter().find(|x| x.id == m.id && x.host == m.host).cloned().unwrap_or_else(|| Other::new(m.id, &m.host))).collect();
        self.several.store(c.members.len() > 1, Release);
        srv.db.log.alone.store(c.members.len() < 2, Relaxed);
        match me {
            Some(_) if was.is_some() => st.me = me,
            Some(_) => self.join(srv, st, me),
            None => {
                if st.role == Role::Primary {
                    self.step_down(srv, st);
                }
                eprintln!("replication: this server is no longer a member");
                (st.me, st.role, st.primary) = (None, Role::Removed, None);
            }
        }
        st.note_small(srv);
        if self.several() {
            self.base.lock().unwrap().get_or_insert_with(|| srv.db.log.snapshot(None).unwrap());
        } else {
            *self.base.lock().unwrap() = None;
        }
        if st.role == Role::Primary {
            st.primary = me;
        }
        self.moves.fetch_add(1, AcqRel);
        self.beat_now(st);
        self.changed(srv);
        Ok(())
    }
    /// This server has found itself in the configuration.
    pub(super) fn join(&self, srv: &Server, st: &mut State, me: Option<usize>) {
        let c = st.kept.config.as_ref().unwrap();
        st.me = me;
        st.role = if c.members[me.unwrap()].arbiter {
            Role::Arbiter
        } else if srv.db.log.last().ts == 0 || st.kept.copying != Copying::No {
            Role::Startup2
        } else {
            Role::Secondary
        };
        if st.others.is_empty() {
            st.others = c.members.iter().map(|m| Other::new(m.id, &m.host)).collect();
        }
        self.several.store(c.members.len() > 1, Release);
        srv.db.log.alone.store(c.members.len() < 2, Relaxed);
        if self.several() {
            self.base.lock().unwrap().get_or_insert_with(|| srv.db.log.snapshot(None).unwrap());
        }
        st.note_small(srv);
        st.hear_primary(); // if there is one, it has some time to say so
        eprintln!("replication: this is {}, state {}", st.others[me.unwrap()].host, st.role.name());
        self.beat_now(st);
        self.changed(srv);
    }
    /// Begins a set that has never been one.
    pub(super) fn found(&self, srv: &Server, st: &mut State, c: Config, me: usize) -> Res<()> {
        let log = &srv.db.log;
        log.allow(Some(st.kept.term as u32)); // 0, unless the data was restored from an older set
        let p = log.put(NOTE, 0, 0, &oplog::notice("initiating set"));
        log.allow(None);
        p?;
        log.sync(); // a member with a configuration but without a log would wait for a copy of the others' data
        st.election.starter = true;
        self.adopt(srv, st, c, Some(me))
    }
    /// For a database inside an application: makes it the primary of a set in which it is alone, which needs no thread that
    /// looks after it. A server that is started with the same name and MongoDB's port can go on with the data.
    #[cfg(feature = "embed")]
    pub fn alone(&self, srv: &Server) -> Res<()> {
        {
            let mut st = self.lock();
            match st.kept.config.as_ref().map(|c| c.members.len()) {
                None => {
                    let mut c = Config::parse(&doc(|o| {
                        o.str("_id", &self.name);
                        let m = doc(|o| {
                            o.i32("_id", 0);
                            o.str("host", "localhost:27017");
                        });
                        o.raw(ARRAY, b"members", &V::array([V::new(DOC, &m)]).b);
                    }))?;
                    (c.term, c.id) = (0, Some(crate::types::bson::new_oid()));
                    self.found(srv, &mut st, c, 0)?;
                }
                Some(1) => self.join(srv, &mut st, Some(0)),
                Some(n) => return err(INVALID_REPLICA_SET_CONFIG, format!("the data belongs to the replica set '{}' of {n} members; only a server can be one of several", self.name)),
            }
        }
        if !self.stand(srv, true, "it is alone") {
            return err(NOT_PRIMARY, format!("the configuration of the replica set '{}' does not let its only member be primary", self.name));
        }
        if !srv.db.log.can_write() {
            return err(NOT_PRIMARY, "the database could not begin to take commands: is its disk full?");
        }
        crate::pipeline::stages::out::sweep(&srv.db);
        Ok(())
    }
    /// Are all the members of a first configuration there, and without one of their own?
    fn quorum(&self, c: &Config, me: usize) -> Res<()> {
        let ask = doc(|o| {
            o.str("replSetHeartbeat", &self.name);
            o.bool("checkEmpty", true);
            o.str("$db", "admin");
        });
        let mut bad = vec![];
        std::thread::scope(|s| {
            let all: Vec<_> =
                c.members.iter().enumerate().filter(|(i, _)| *i != me).map(|(_, m)| (m, s.spawn(|| Peer::dial(&m.host, Duration::from_secs(10)).and_then(|mut p| p.call(&ask, Duration::from_secs(10)))))).collect();
            for (m, t) in all {
                match t.join().unwrap() {
                    Ok(d) if opt_int(&d, "v", -2) != -2 => bad.push(format!("{} failed with {} is already initialized", m.host, m.host)),
                    Ok(d) if opt_bool(&d, "data", false) => bad.push(format!("{} failed with '{}' has data already, cannot initiate set.", m.host, m.host)),
                    Ok(_) => {}
                    Err(e) => bad.push(format!("{} failed with {}", m.host, e.msg)),
                }
            }
        });
        if bad.is_empty() { Ok(()) } else { err(NODE_NOT_FOUND, format!("replSetInitiate quorum check failed because not all proposed set members responded affirmatively: {}", bad.join(", "))) }
    }
    /// Asks the servers that a configuration adds whether they belong to another set. One that does not answer may come later. Gives the
    /// hosts of those that did.
    fn meet(&self, c: &Config, old: &Config) -> Res<Vec<String>> {
        const MOST: Duration = Duration::from_secs(3);
        let ask = doc(|o| {
            o.str("replSetHeartbeat", &self.name);
            c.put_id(o);
            o.str("$db", "admin");
        });
        let new = c.members.iter().filter(|m| !old.members.iter().any(|x| x.host == m.host));
        let (bad, rest): (Vec<_>, Vec<_>) = std::thread::scope(|s| {
            let all: Vec<_> = new.map(|m| (m, s.spawn(|| Peer::dial(&m.host, MOST).and_then(|mut p| p.call(&ask, MOST))))).collect();
            let other = |r: &Res<Vec<u8>>| match r {
                Ok(d) => c.is_other(get(d, b"setId").map(|e| e.v)),
                Err(e) => matches!(e.code, INVALID_REPLICA_SET_CONFIG | INCONSISTENT_REPLICA_SET_NAMES),
            };
            all.into_iter().filter_map(|(m, t)| Some((m.host.clone(), t.join().ok()?))).partition(|(_, r)| other(r))
        });
        let names = |v: Vec<(String, Res<Vec<u8>>)>| v.into_iter().map(|x| x.0).collect::<Vec<_>>();
        if bad.is_empty() { Ok(names(rest.into_iter().filter(|x| x.1.is_ok()).collect())) } else { err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, format!("{} belongs to another replica set. Its data would be replaced: empty its data directory first if that is what you want", names(bad).join(", "))) }
    }
    /// Would a majority of those who vote in a new configuration be there? Without it the primary would have to step down at once, and nobody
    /// could be chosen. `met`: new hosts that have answered.
    fn majority_there(&self, st: &State, c: &Config, me: usize, met: &[String]) -> Res<()> {
        let limit = st.timeout();
        let up = |m: &Member| met.contains(&m.host) || st.others.iter().any(|x| x.host == m.host && x.up(limit));
        let there: Vec<&str> = c.members.iter().enumerate().filter(|(i, m)| m.vote() && (*i == me || up(m))).map(|(_, m)| &m.host[..]).collect();
        if there.len() >= c.majority() {
            return Ok(());
        }
        err(
            NODE_NOT_FOUND,
            format!("Quorum check failed because not enough voting nodes responded; required {} but only the following {} voting nodes responded: {}", c.majority(), there.len(), there.join(", ")),
        )
    }
    /// Puts a new configuration in force. A primary notes it in the log.
    fn change(&self, srv: &Server, st: &mut State, c: Config, me: usize) -> Res<()> {
        let version = c.version;
        self.adopt(srv, st, c, Some(me))?;
        if st.role == Role::Primary {
            let d = doc(|o| {
                o.str("msg", "Reconfig set");
                o.int("version", version);
            });
            srv.db.log.put(NOTE, 0, 0, &oplog::noop(&d))?;
        }
        Ok(())
    }
    /// Lets a new member's vote count, now that it has the data. One at a time, each once the change before is on a majority.
    pub(super) fn take_in(&self, srv: &Server, st: &mut State) {
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return };
        let limit = st.timeout();
        let ready = |i: usize| c.members[i].fresh && st.others[i].up(limit) && st.others[i].role == Role::Secondary && st.others[i].applied.ts > 0;
        let Some(i) = (0..c.members.len()).find(|&i| ready(i)).filter(|_| c.version < i32::MAX as i64 && self.spread(st) && self.has_all(srv, st)) else { return };
        let mut c = c.clone();
        c.members[i].fresh = false;
        (c.version, c.term) = (c.version + 1, st.kept.term);
        let host = c.members[i].host.clone();
        match self.change(srv, st, c, me) {
            Ok(()) => eprintln!("replication: {host} has the data now, so its vote counts"),
            Err(e) => eprintln!("replication: cannot store that the vote of {host} counts: {}", e.msg),
        }
    }
    /// Is the configuration in force on a majority?
    fn spread(&self, st: &State) -> bool {
        let Some(c) = &st.kept.config else { return true };
        let n = c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| m.vote() && (Some(*i) == st.me || x.config == (c.version, c.term))).count();
        n >= c.majority()
    }
}
pub fn initiate(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    if r.lock().kept.config.is_some() {
        return err(ALREADY_INITIALIZED, "already initialized");
    }
    let mut c = if cx.arg.t == DOC && !is_empty(cx.arg.v) {
        let c = Config::parse(cx.arg.v)?;
        if c.name != r.name {
            return err(INVALID_REPLICA_SET_CONFIG, format!("Rejecting initiate with a set name that differs from command line set name, initiate set name: {}, command line set name: {}", c.name, r.name));
        }
        c
    } else {
        let host = crate::base::sys::host_name();
        Config::parse(&doc(|o| {
            o.str("_id", &r.name);
            let m = doc(|o| {
                o.i32("_id", 0);
                o.str("host", &format!("{host}:{}", cx.srv.port));
            });
            o.raw(ARRAY, b"members", &V::array([V::new(DOC, &m)]).b);
        }))?
    };
    may_go_on(&c)?;
    c.term = 0;
    if c.id.is_none() {
        c.id = Some(crate::types::bson::new_oid());
    }
    let Some(me) = r.find_me(cx.srv, &c) else {
        return err(INVALID_REPLICA_SET_CONFIG, format!("No host described in new configuration with {{version: {}, term: {}}} for replica set {} maps to this node", c.version, c.term, c.name));
    };
    if !c.members[me].electable() {
        return err(
            INVALID_REPLICA_SET_CONFIG,
            format!("This node, {}, with _id MemberId({}) is not electable under the new configuration with {{version: {}, term: {}}} for replica set {}", c.members[me].host, c.members[me].id, c.version, c.term, c.name),
        );
    }
    r.quorum(&c, me)?;
    let mut st = r.lock();
    if st.kept.config.is_some() {
        return err(ALREADY_INITIALIZED, "already initialized");
    }
    r.found(cx.srv, &mut st, c, me)
}
/// Later changes, also those that the members make themselves, need higher versions.
fn may_go_on(c: &Config) -> Res<()> {
    if c.version > MOST_ASKED { err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, format!("the version of the configuration would be {}, but must be <= {MOST_ASKED}, so that changes can follow", c.version)) } else { Ok(()) }
}
pub fn get_config(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(e) = get(cx.body, b"commitmentStatus").filter(|e| e.t != BOOL && !e.is_num()) {
        return err(TYPE, format!("Expected boolean or number type for field \"commitmentStatus\", found {}", type_name(e.t)));
    }
    let st = repl(cx)?.lock();
    let Some(c) = &st.kept.config else { return none() };
    if opt_bool(cx.body, "commitmentStatus", false) && st.role != Role::Primary {
        return err(NOT_PRIMARY, "commitmentStatus is only supported on primary.");
    }
    o.doc("config", &c.shown());
    if opt_bool(cx.body, "commitmentStatus", false) {
        o.bool("commitmentStatus", true);
    }
    Ok(())
}
pub fn reconfig(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let force = opt_bool(cx.body, "force", false);
    let new = if cx.arg.t == DOC { Config::read(cx.arg.v).ok() } else { None };
    let sure = |st: &State| st.role != Role::Primary || r.has_all(cx.srv, st) || new.as_ref().is_some_and(|n| r.left_have_all(cx.srv, st, n));
    if !force && r.primary() && !r.wait_for(cx, |st| r.spread(st) && sure(st))? {
        return err(
            CURRENT_CONFIG_NOT_COMMITTED_YET,
            "Cannot run replSetReconfig because the current config is not majority committed, or a majority of its members does not have all writes that were confirmed before it.",
        );
    }
    let (old, term) = {
        let st = r.lock();
        let Some(old) = st.kept.config.clone() else { return none() };
        if !force && st.role != Role::Primary {
            return err(NOT_PRIMARY, format!("replSetReconfig should only be run on a writable PRIMARY. Current state {};", st.role.name()));
        }
        (old, st.kept.term)
    };
    if cx.arg.t != DOC {
        return err(TYPE, "no configuration specified");
    }
    let mut c = Config::read(cx.arg.v)?;
    c.check().map_err(|e| Err { code: NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, ..e })?;
    if c.name != r.name {
        return err(INVALID_REPLICA_SET_CONFIG, format!("Rejecting reconfig where new config set name differs from command line set name, new config set name: {}, old config set name: {}", c.name, r.name));
    }
    c.term = if force { -1 } else { term };
    if force {
        c.version = c.version.max(old.version) + 10_000 + (rd32(&random_bytes::<4>()) % 90_000) as i64;
    }
    may_go_on(&c)?;
    c.id = c.id.or(old.id);
    c.welcome(&old, force);
    c.may_follow(&old, force)?;
    let Some(me) = r.find_me(cx.srv, &c) else {
        return err(NODE_NOT_FOUND, format!("No host described in new configuration with {{version: {}, term: {}}} for replica set {} maps to this node", c.version, c.term, c.name));
    };
    let met = r.meet(&c, &old)?;
    let mut st = r.lock();
    if st.kept.config.as_ref() != Some(&old) || st.kept.term != term {
        return err(CONFIGURATION_IN_PROGRESS, "Cannot run replSetReconfig because the node is currently updating its configuration");
    }
    if !force {
        r.majority_there(&st, &c, me, &met)?;
    }
    let able = c.members[me].electable();
    r.change(cx.srv, &mut st, c, me)?;
    if st.role == Role::Primary {
        cx.reply.lsn = cx.srv.db.log.written();
        if !able {
            r.step_down(cx.srv, &mut st);
        }
    }
    drop(st);
    if !force && !r.wait_for(cx, |st| r.spread(st))? {
        return err(TIMEOUT, "Reconfig finished but failed to propagate to a majority");
    }
    Ok(())
}

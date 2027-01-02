//! Which configuration is in force, and how it changes: a set is started, members come and go.
use crate::base::cluster_part;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::commands::state;
use crate::network::peer::Peer;
use crate::replication::commands::{none, repl};
use crate::replication::config::{Config, Member, next_version};
use crate::replication::kept::Copying;
use crate::replication::member::Other;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::storage::log::NOTE;
use crate::storage::oplog;
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::atomic::Ordering::*;
use std::sync::mpsc;
use std::time::{Duration, Instant};

impl Repl {
    /// Which member of a configuration is this process? Asks those hosts that `known` does not name as somebody else's. None can also mean that
    /// it could not be reached by its own address at the moment.
    pub(super) fn find_me(&self, c: &Config, known: &[&str]) -> Option<usize> {
        let hosts: Vec<&str> = c.members.iter().map(|m| &m.host[..]).filter(|h| !known.contains(h)).collect();
        let host = ask_who(&hosts, Duration::from_secs(5)).find(|(_, id)| id.as_deref() == Some(&self.process[..]))?.0;
        c.members.iter().position(|m| m.host == host)
    }
    /// The place of this member in a configuration that has its address as the one in force does. Then there is nothing to ask: whoever can't
    /// reach itself for a moment stays a member.
    pub(super) fn same_place(&self, st: &State, c: &Config) -> Option<usize> {
        let own = &st.kept.config.as_ref()?.members[st.me?].host;
        c.members.iter().position(|m| m.host == *own)
    }
    /// Who is behind the addresses that a change brings in? Gives the place of this member, and the ids under which there is another server than
    /// before. A new name for a server that answers by the old one too is no other server.
    fn places(&self, c: &Config, old: &Config, me: Option<usize>) -> Res<(Option<usize>, Vec<i64>)> {
        let was = |m: &Member| old.members.iter().find(|o| o.id == m.id).filter(|o| o.host != m.host);
        let mut hosts: Vec<&str> = c.members.iter().map(|m| &m.host[..]).collect();
        if let Some(me) = me
            && hosts.iter().all(|h| old.members.iter().any(|o| o.host == *h))
        {
            return Ok((c.members.iter().position(|m| m.host == old.members[me].host), vec![]));
        }
        hosts.extend(c.members.iter().filter_map(was).map(|o| &o.host[..]));
        hosts.sort_unstable();
        hosts.dedup();
        let said: HashMap<String, Vec<u8>> = ask_who(&hosts, Duration::from_secs(3)).filter_map(|(h, id)| Some((h, id?))).collect();
        let of = |host: &str| if me.is_some_and(|i| old.members[i].host == host) { Some(&self.process[..]) } else { said.get(host).map(|id| &id[..]) };
        each_once(c, of)?;
        let others = c.members.iter().filter(|m| was(m).is_some_and(|o| of(&m.host).is_none_or(|id| id.is_empty() || Some(id) != of(&o.host)))).map(|m| m.id).collect();
        Ok((c.members.iter().position(|m| of(&m.host) == Some(&self.process[..])), others))
    }
    /// Takes over a configuration in which this member has the given place, or none.
    pub(super) fn adopt(&self, srv: &Server, st: &mut State, c: Config, me: Option<usize>) -> Res<()> {
        let mut next = st.kept.clone();
        if let Some(old) = &st.kept.config {
            let new = |h: &String| c.members.iter().any(|m| m.host == *h);
            next.strangers.retain(new);
            let added = c.members.iter().enumerate().filter(|(i, m)| Some(*i) != me && !next.strangers.contains(&m.host) && !old.members.iter().any(|o| o.host == m.host || o.id == m.id));
            let added: Vec<String> = added.map(|(_, m)| m.host.clone()).collect();
            next.strangers.extend(added);
        }
        next.forced |= c.term == -1;
        next.config = Some(c);
        self.keep(&next)?;
        // (whether it has data can't change but by taking it out and adding it again, of which it may not have heard)
        let arbiter = |st: &State, i: Option<usize>| Some(st.kept.config.as_ref()?.members.get(i?)?.arbiter);
        let was = arbiter(st, st.me);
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
            Some(_) if was.is_some() && was == arbiter(st, me) => st.me = me,
            Some(_) => {
                if st.role == Role::Primary {
                    self.step_down(srv, st);
                }
                self.join(srv, st, me);
            }
            None => {
                if st.role == Role::Primary {
                    self.step_down(srv, st);
                }
                if st.role != Role::Removed {
                    eprintln!("replication: this server is no longer a member");
                }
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
        let mut apart = vec![];
        let (bad, rest): (Vec<_>, Vec<_>) = std::thread::scope(|s| {
            let all: Vec<_> = new.map(|m| (m, s.spawn(|| Peer::dial(&m.host, MOST).and_then(|mut p| p.call(&ask, MOST))))).collect();
            let other = |r: &Res<Vec<u8>>| match r {
                Ok(d) => c.is_other(get(d, b"setId").map(|e| e.v)),
                Err(e) => matches!(e.code, INVALID_REPLICA_SET_CONFIG | INCONSISTENT_REPLICA_SET_NAMES),
            };
            all.into_iter().filter_map(|(m, t)| Some((m.host.clone(), t.join().ok()?))).partition(|(_, r)| other(r))
        });
        // all others would take over what it has, in which they may not even be
        for (host, r) in &rest {
            if let Ok(d) = r
                && let (v, t) = (opt_int(d, "v", -2), opt_int(d, "configTerm", -1))
                && v != -2
                && !c.newer_than(v, t)
            {
                apart.push(format!("{host} (version {v})"));
            }
        }
        if bad.is_empty() && !apart.is_empty() {
            return err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, format!("{} has been used apart from this set and has a configuration that is newer than this one (version {}). Empty its data directory first: it gets the data from the others", apart.join(", "), c.version));
        }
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
            return c.can_lead(|i, m| i == me || up(m));
        }
        err(
            NODE_NOT_FOUND,
            format!("Quorum check failed because not enough voting nodes responded; required {} but only the following {} voting nodes responded: {}", c.majority(), there.len(), there.join(", ")),
        )
    }
    /// Puts a new configuration in force. A primary notes it in the log. `others`: ids under which there is another server than before. `met`: new
    /// hosts that have just answered.
    fn change(&self, srv: &Server, st: &mut State, c: Config, me: usize, others: &[i64], met: &[String]) -> Res<()> {
        let version = c.version;
        let known = st.others.clone();
        self.adopt(srv, st, c, Some(me))?;
        // who has another name only, or has been heard a moment ago, is there: the primary must not take itself for alone until each has spoken
        for x in st.others.iter_mut().filter(|x| x.heard.is_none()) {
            if let Some(was) = known.iter().find(|o| o.id == x.id && o.host != x.host && !others.contains(&o.id)) {
                *x = Other { host: std::mem::take(&mut x.host), ..was.clone() };
            } else if met.contains(&x.host) {
                (x.heard, x.since) = (Some(Instant::now()), Some(Instant::now()));
            }
        }
        if st.role == Role::Primary {
            let d = doc(|o| {
                o.str("msg", "Reconfig set");
                o.int("version", version);
            });
            srv.db.log.put(NOTE, 0, 0, &oplog::noop(&d))?;
        }
        Ok(())
    }
    /// Lets a new member's vote count, now that it has the data. One at a time, each once the change before is on a majority. It has to have said
    /// itself that it knows the configuration and has all that was ever confirmed: where an arbiter votes, which compares nothing, it could be
    /// chosen at once. One that is close behind gets there while the commit point waits for it, as it would never do on a busy server. One with a
    /// delay can't be chosen, and never has the newest: it is enough that it is no further behind than it should be. Gives how soon to look again.
    pub(super) fn take_in(&self, srv: &Server, st: &mut State) -> Option<Duration> {
        const HOLD: Duration = Duration::from_secs(1);
        const REST: Duration = Duration::from_secs(5);
        /// Seconds that one with a delay may take to fetch and to tell, besides.
        const LATE: i64 = 2;
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return None };
        let limit = st.timeout();
        let sees = |x: &Other| x.up(limit) && x.role == Role::Secondary && x.config == (c.version, c.term) && x.applied.term as i64 == st.kept.term;
        // (so many seconds after it, and one for those that are not whole)
        let within = |x: &Other, s: i64| (x.applied.ts.max(1) >> 32) as i64 + s + 1 >= (srv.db.committed() >> 32) as i64;
        let fresh = |i: &usize| c.members[*i].fresh && sees(&st.others[*i]);
        let places = || (0..c.members.len()).filter(fresh);
        if c.version >= i32::MAX as i64 || places().next().is_none() || !self.spread(st) || !self.has_all(srv, st) {
            return None;
        }
        let Some(i) = places().find(|&i| self.has_committed(srv, st, i) || c.members[i].delay > 0 && within(&st.others[i], c.members[i].delay + LATE)) else {
            let now = Instant::now();
            return match st.hold {
                Some(t) if t > now => Some(Duration::from_millis(5)),
                Some(t) if t + REST > now => None,
                _ if places().any(|i| c.members[i].delay == 0 && within(&st.others[i], 0)) => {
                    st.hold = Some(now + HOLD);
                    Some(Duration::from_millis(5))
                }
                _ => None,
            };
        };
        st.hold = None;
        let mut c = c.clone();
        c.members[i].fresh = false;
        (c.version, c.term) = (c.version + 1, st.kept.term);
        let host = c.members[i].host.clone();
        match self.change(srv, st, c, me, &[], &[]) {
            Ok(()) => eprintln!("replication: {host} has the data now, so its vote counts"),
            Err(e) => eprintln!("replication: cannot store that the vote of {host} counts: {}", e.msg),
        }
        None
    }
    /// Has another configuration taken the place of this one, which did not reach a majority in time? One that came after it has all it has.
    fn undone(&self, st: &State, c: &Config) -> bool {
        let same = |now: &Config| {
            let all = |c: &Config| c.members.iter().map(|m| Member { fresh: false, ..m.clone() }).collect::<Vec<_>>();
            now.version >= c.version && (now.term == c.term || all(now) == all(c))
        };
        st.kept.config.as_ref().is_none_or(|now| !same(now))
    }
    /// Is the configuration in force on a majority?
    pub(super) fn spread(&self, st: &State) -> bool {
        let Some(c) = &st.kept.config else { return true };
        let n = c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| m.vote() && (Some(*i) == st.me || x.config == (c.version, c.term))).count();
        n >= c.majority()
    }
}
/// Refuses a configuration in which one server has two places. `of` gives the process at an address, and no bytes if it is in no set.
fn each_once<'a>(c: &Config, of: impl Fn(&str) -> Option<&'a [u8]>) -> Res<()> {
    for (i, a) in c.members.iter().enumerate() {
        if let Some(b) = c.members[i + 1..].iter().find(|b| of(&a.host).is_some_and(|id| !id.is_empty() && Some(id) == of(&b.host))) {
            return err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, format!("{} and {} are the same server, which can be only one member", a.host, b.host));
        }
    }
    Ok(())
}
/// Asks servers which process each one is, all at the same time, and gives the answers as they come: nothing if there was none, and no bytes if the
/// server is in no set.
fn ask_who(hosts: &[&str], most: Duration) -> impl Iterator<Item = (String, Option<Vec<u8>>)> + use<> {
    let (tx, rx) = mpsc::channel();
    for h in hosts {
        let (tx, host) = (tx.clone(), h.to_string());
        let ask = move || {
            let d = doc(|o| {
                o.i32("_isSelf", 1);
                o.str("$db", "admin");
            });
            let r = Peer::dial(&host, most).and_then(|mut p| p.call(&d, most)).ok();
            _ = tx.send((host, r.map(|r| get(&r, b"id").map_or(vec![], |e| e.v.to_vec()))));
        };
        _ = std::thread::Builder::new().name("who".into()).stack_size(2 << 20).spawn(ask);
    }
    rx.into_iter()
}
pub fn initiate(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    if r.lock().kept.config.is_some() {
        return err(ALREADY_INITIALIZED, "already initialized");
    }
    let mut c = if cx.arg.t == DOC && !is_empty(cx.arg.v) {
        let c = Config::parse(cx.arg.v)?;
        c.suits(cluster_part::part())?;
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
    c.version = next_version(c.version, 0, false)?;
    c.term = 0;
    if c.id.is_none() {
        c.id = Some(crate::types::bson::new_oid());
    }
    let hosts: Vec<&str> = c.members.iter().map(|m| &m.host[..]).collect();
    let said: HashMap<String, Vec<u8>> = ask_who(&hosts, Duration::from_secs(5)).filter_map(|(h, id)| Some((h, id?))).collect();
    each_once(&c, |h| said.get(h).map(|id| &id[..]))?;
    let Some(me) = c.members.iter().position(|m| said.get(&m.host).is_some_and(|id| id[..] == r.process)) else {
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
    c.suits(cluster_part::part())?;
    if c.name != r.name {
        return err(INVALID_REPLICA_SET_CONFIG, format!("Rejecting reconfig where new config set name differs from command line set name, new config set name: {}, old config set name: {}", c.name, r.name));
    }
    c.term = if force { -1 } else { term };
    c.version = next_version(c.version, old.version, force)?;
    c.id = c.id.or(old.id);
    let was = old_place(&r.lock(), &old);
    let (me, others) = r.places(&c, &old, was)?;
    c.welcome(&old, force, &others);
    c.may_follow(&old, force, &others)?;
    c.can_lead(|_, _| true)?;
    if !force && c.is_thin() && !old.is_thin() && !state::has_write_default() {
        return err(NEW_REPLICA_SET_CONFIGURATION_INCOMPATIBLE, "Reconfig attempted to install a config that would change the implicit default write concern: with this arbiter, writes would be confirmed by one member alone, and could be lost when it fails. Use the setDefaultRWConcern command to set a cluster-wide write concern and try the reconfig again.");
    }
    let Some(me) = me else {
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
    r.change(cx.srv, &mut st, c.clone(), me, &others, &met)?;
    if force && st.kept.unsure {
        r.update(&mut st, |k| k.unsure = false)?; // whoever forces it says that what is here has to do
    }
    if st.role == Role::Primary {
        cx.reply.lsn = cx.srv.db.log.written();
        if !able {
            r.step_down(cx.srv, &mut st);
        }
    }
    drop(st);
    if force {
        return Ok(());
    }
    let done = r.wait_for(cx, |st| r.undone(st, &c) || r.spread(st))?;
    if r.undone(&r.lock(), &c) {
        return err(CONFIGURATION_IN_PROGRESS, "The change did not stay: the other members did not take it over in time, and the configuration of another primary has taken its place. See replSetGetConfig for what is in force");
    }
    if done { Ok(()) } else { err(TIMEOUT, "Reconfig finished but failed to propagate to a majority") }
}
/// This member's place in the configuration that it has in force.
fn old_place(st: &State, c: &Config) -> Option<usize> {
    st.me.filter(|_| st.kept.config.as_ref() == Some(c))
}

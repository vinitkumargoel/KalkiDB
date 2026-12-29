//! The replSet commands, and the hand-over of a primary that steps down or stops.
use super::*;
use crate::types::bson::doc;

// ---- commands ----

pub(crate) fn repl<'a>(cx: &Cx<'a>) -> Res<&'a Arc<Repl>> {
    cx.srv.repl.as_ref().map_or_else(|| err(NO_REPLICATION_ENABLED, NONE), Ok)
}
pub fn is_self(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(r) = &cx.srv.repl {
        o.raw(OID, b"id", &r.process);
    }
    Ok(())
}
impl Repl {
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
        let Some(i) = (0..c.members.len()).find(|&i| ready(i)).filter(|_| self.spread(st)) else { return };
        let mut c = c.clone();
        c.members[i].fresh = false;
        (c.version, c.term) = (c.version + 1, st.kept.term);
        let host = c.members[i].host.clone();
        match self.change(srv, st, c, me) {
            Ok(()) => eprintln!("replication: {host} has the data now, so its vote counts"),
            Err(e) => eprintln!("replication: cannot store that the vote of {host} counts: {}", e.msg),
        }
    }
    /// Is the configuration in force, and everything written before it, on a majority?
    fn spread(&self, st: &State) -> bool {
        let Some(c) = &st.kept.config else { return true };
        let n = c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| m.vote() && (Some(*i) == st.me || x.config == (c.version, c.term))).count();
        n >= c.majority()
    }
    fn wait_for(&self, cx: &Cx, what: impl Fn(&State) -> bool) -> Res<bool> {
        let end = Instant::now() + Duration::from_secs(10);
        let mut st = self.lock();
        while !what(&st) {
            if Instant::now() > end || cx.srv.quit.load(Acquire) {
                return Ok(false);
            }
            st = self.news.wait_timeout(st, Duration::from_millis(20)).unwrap().0;
            drop(st);
            crate::base::work::look()?;
            st = self.lock();
        }
        Ok(true)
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
        let host = crate::commands::admin::host();
        Config::parse(&doc(|o| {
            o.str("_id", &r.name);
            let m = doc(|o| {
                o.i32("_id", 0);
                o.str("host", &format!("{host}:{}", cx.srv.port));
            });
            o.raw(ARRAY, b"members", &V::array([V::new(DOC, &m)]).b);
        }))?
    };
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
    if !force && r.primary() && !r.wait_for(cx, |st| r.spread(st))? {
        return err(CURRENT_CONFIG_NOT_COMMITTED_YET, "Cannot run replSetReconfig because the current config is not majority committed.");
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
    c.id = c.id.or(old.id);
    c.welcome(&old, force);
    c.may_follow(&old, force)?;
    let Some(me) = r.find_me(cx.srv, &c) else {
        return err(NODE_NOT_FOUND, format!("No host described in new configuration with {{version: {}, term: {}}} for replica set {} maps to this node", c.version, c.term, c.name));
    };
    let mut st = r.lock();
    if st.kept.config.as_ref() != Some(&old) || st.kept.term != term {
        return err(CONFIGURATION_IN_PROGRESS, "Cannot run replSetReconfig because the node is currently updating its configuration");
    }
    let able = c.members[me].electable();
    r.change(cx.srv, &mut st, c, me)?;
    if st.role == Role::Primary {
        cx.lsn = cx.srv.db.log.written();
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
/// appendOplogNote: a record that changes nothing, so that time goes on.
pub fn note(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let wrong = |k: &str, e: &El, want: &str| err(TYPE, format!("\"{k}\" had the wrong type. Expected {want}, found {}", crate::types::bson::type_name(e.t)));
    let most = match get(cx.body, b"maxClusterTime") {
        Some(e) if e.t != TS => return wrong("maxClusterTime", &e, "timestamp"),
        e => e.map(|e| u64::from_le_bytes(e.v.try_into().unwrap())),
    };
    let data = match get(cx.body, b"data") {
        Some(e) if e.t == DOC => e.v,
        Some(e) => return wrong("data", &e, "object"),
        None => return err(NO_SUCH_KEY, "Missing expected field \"data\""),
    };
    if cx.db != "admin" {
        return err(UNAUTHORIZED, "appendOplogNote may only be run against the admin database.");
    }
    let log = &cx.srv.db.log;
    if !log.replicated() {
        return err(NO_REPLICATION_ENABLED, "Must have replication set up to run \"appendOplogNote\"");
    }
    if let Some(m) = most.filter(|m| log.last().ts >= *m) {
        return err(
            STALE_CLUSTER_TIME,
            format!("Requested maxClusterTime {{ ts: Timestamp({}, {}) }} is less or equal to the last primary OpTime: {{ ts: Timestamp({}, {}) }}", m >> 32, m as u32, log.last().ts >> 32, log.last().ts as u32),
        );
    }
    log.put(NOTE, 0, 0, &oplog::noop(data))?;
    cx.lsn = log.written();
    Ok(())
}
pub fn status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let db: &Db = &cx.srv.db;
    let st = r.lock();
    let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return none() };
    let role = st.shown_role();
    let (last, disk) = (db.log.last(), db.log.durable());
    let safe = Stamp { ts: db.committed.load(Acquire), ..last };
    let id_of = |host: &str| c.members.iter().find(|m| m.host == host).map_or(-1, |m| m.id as i32);
    let source = st.source.clone().unwrap_or_default();
    o.str("set", &c.name);
    o.date("date", now_ms());
    o.i32("myState", role as i32);
    o.i64("term", st.kept.term);
    o.str("syncSourceHost", &source);
    o.i32("syncSourceId", id_of(&source));
    if c.members[me].delay > 0 {
        o.int("secondaryDelaySecs", c.members[me].delay);
    }
    o.i64("heartbeatIntervalMillis", c.heartbeat);
    o.int("majorityVoteCount", c.majority() as i64);
    o.int("writeMajorityCount", c.write_majority() as i64);
    o.int("votingMembersCount", c.voters() as i64);
    o.int("writableVotingMembersCount", c.members.iter().filter(|m| m.vote() && !m.arbiter).count() as i64);
    let d = o.begin_el(DOC, b"optimes");
    put_optime(o, "lastCommittedOpTime", &safe);
    o.date("lastCommittedWallTime", last.wall);
    put_optime(o, "readConcernMajorityOpTime", &safe);
    put_optime(o, "appliedOpTime", &last);
    put_optime(o, "durableOpTime", &disk);
    put_optime(o, "writtenOpTime", &last);
    for k in ["lastAppliedWallTime", "lastDurableWallTime", "lastWrittenWallTime"] {
        o.date(k, last.wall);
    }
    o.end(d);
    o.raw(TS, b"lastStableRecoveryTimestamp", &safe.ts.to_le_bytes());
    let a = o.begin_el(ARRAY, b"members");
    for (i, (m, x)) in c.members.iter().zip(&st.others).enumerate() {
        let own = i == me;
        // an arbiter's place is unknown, and so is that of a member that does not answer
        let (state, up) = if own {
            (role, true)
        } else if x.up(st.timeout()) {
            (x.role, true)
        } else {
            (Role::Down, false)
        };
        let (applied, durable) = if own { (last, disk) } else { (x.applied, x.durable) };
        let d = o.begin_el(DOC, &idx(i));
        o.int("_id", m.id);
        o.str("name", &m.host);
        o.f64("health", up as i32 as f64);
        o.i32("state", state as i32);
        o.str("stateStr", state.name());
        o.int("uptime", if own { db.started.elapsed().as_secs() as i64 } else { x.since.filter(|_| up).map_or(0, |t| t.elapsed().as_secs() as i64) });
        if !m.arbiter {
            put_optime(o, "optime", &applied);
            if !own {
                put_optime(o, "optimeDurable", &durable);
            }
            o.date("optimeDate", seconds(applied.ts));
            if !own {
                o.date("optimeDurableDate", seconds(durable.ts));
            }
            put_optime(o, "optimeWritten", &applied);
            o.date("optimeWrittenDate", seconds(applied.ts));
            for (k, w) in [("lastAppliedWallTime", applied.wall), ("lastDurableWallTime", durable.wall), ("lastWrittenWallTime", applied.wall)] {
                o.date(k, w);
            }
        }
        if !own {
            o.date("lastHeartbeat", x.answered);
            o.date("lastHeartbeatRecv", x.called);
            o.i64("pingMs", x.ping);
        }
        let from = if own { &source } else { &x.source };
        if !own {
            o.str("lastHeartbeatMessage", &x.message);
        }
        o.str("syncSourceHost", from);
        o.i32("syncSourceId", id_of(from));
        o.str("infoMessage", "");
        let elected = if own { st.elected } else { x.elected.filter(|_| x.role == Role::Primary) };
        if let Some((ts, at)) = elected {
            o.raw(TS, b"electionTime", &ts.to_le_bytes());
            o.date("electionDate", at);
        }
        let (v, t) = if own { (c.version, c.term) } else { x.config };
        o.int("configVersion", v);
        o.int("configTerm", t);
        if own {
            o.bool("self", true);
            o.str("lastHeartbeatMessage", "");
        }
        o.end(d);
    }
    o.end(a);
    Ok(())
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
impl Repl {
    /// A member that could be the next primary and is at most so many seconds behind; 0: it has everything.
    fn follower(&self, srv: &Server, st: &State, secs: u64) -> Option<usize> {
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
    /// Would a majority be well without this member?
    pub(super) fn spared(&self, st: &State) -> bool {
        let Some(c) = &st.kept.config else { return false };
        let well = |i: usize, x: &Other| c.members[i].vote() && !c.members[i].arbiter && x.up(st.timeout()) && matches!(x.role, Role::Primary | Role::Secondary) && !x.damaged;
        st.others.iter().enumerate().filter(|(i, x)| Some(*i) != st.me && well(*i, x)).count() >= c.majority()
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
/// So many seconds from now, which a client chose.
fn after(secs: i64) -> Res<Instant> {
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
pub fn freeze(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let secs = cx.arg.as_i64().unwrap_or(0);
    let until = if secs > 0 { Some(after(secs)?) } else { None };
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    if secs < 0 && st.role != Role::Primary {
        return bad("Freeze time must be non-negative");
    }
    if st.role == Role::Primary {
        return err(NOT_SECONDARY, "Cannot freeze node when primary or running for election, state: Primary");
    }
    if secs == 0 {
        o.str("info", "unfreezing");
    } else if secs == 1 {
        o.str("warning", "you really want to freeze for only 1 second?");
    }
    st.frozen = until;
    r.news.notify_all();
    Ok(())
}
pub fn maintenance(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    match (cx.arg.truthy(), st.role) {
        (_, Role::Primary) => return err(NOT_SECONDARY, "primaries can't modify maintenance mode"),
        (true, _) => st.maintenance += 1,
        (false, _) if st.maintenance == 0 => return err(OPERATION_FAILED, "already out of maintenance mode"),
        (false, _) => st.maintenance -= 1,
    }
    r.changed(cx.srv);
    Ok(())
}
pub fn sync_from(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    // as status() does: a server that has not found itself has no list of the others
    let (Some(c), Some(_)) = (&st.kept.config, st.me) else { return none() };
    let host = cx.arg.as_str().unwrap_or("");
    if host.is_empty() {
        return err(PARSE, "Cannot parse HostAndPort from empty string");
    }
    if st.role == Role::Primary {
        return err(NOT_SECONDARY, "primaries don't sync");
    }
    let host = crate::replication::config::host_port(host).map_or(host.to_string(), |(h, p)| format!("{h}:{p}"));
    match c.members.iter().position(|m| m.host == host) {
        None => err(NODE_NOT_FOUND, format!("Could not find member \"{host}\" in replica set")),
        i if i == st.me => err(INVALID_OPTIONS, "I cannot sync from myself"),
        Some(i) if c.members[i].arbiter => err(INVALID_OPTIONS, format!("Cannot sync from \"{host}\" because it is an arbiter")),
        Some(i) if !st.others[i].up(st.timeout()) => err(HOST_UNREACHABLE, format!("I cannot reach the requested member: {host}")),
        Some(i) => {
            if (st.others[i].applied.ts >> 32) + 10 < cx.srv.db.log.last().ts >> 32 {
                o.str("warning", &format!("requested member \"{host}\" is more than 10 seconds behind us"));
            }
            if let Some(s) = &st.source {
                o.str("prevSyncTarget", s);
            }
            st.asked = Some(host);
            r.moves.fetch_add(1, AcqRel);
            r.news.notify_all();
            Ok(())
        }
    }
}
pub fn abort_catch_up(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    if st.catching.is_none() {
        return err(ILLEGAL_OPERATION, "The node is not in catch-up mode.");
    }
    r.reign(cx.srv, &mut st);
    Ok(())
}
pub fn resize_oplog(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(r) = &cx.srv.repl else { return err(NS_NOT_FOUND, "oplog does not exist") };
    if let Some(e) = iter(cx.body).skip(1).find(|e| !matches!(e.key, b"size" | b"minRetentionHours") && !crate::commands::cmd::generic(e.key)) {
        return err(IDL_UNKNOWN_FIELD, format!("BSON field 'replSetResizeOplog.{}' is an unknown field.", String::from_utf8_lossy(e.key)));
    }
    let (size, hours) = (get(cx.body, b"size"), get(cx.body, b"minRetentionHours"));
    for (k, e) in [("size", size), ("minRetentionHours", hours)] {
        if let Some(e) = e.filter(|e| !e.is_num()) {
            return err(TYPE, format!("BSON field 'replSetResizeOplog.{k}' is the wrong type '{}', expected types '[long, int, decimal, double]'", type_name(e.t)));
        }
    }
    if let Some(s) = size.filter(|s| s.as_f64().is_nan() || s.as_f64() < 990.0) {
        return bad(format!("BSON field 'size' value must be >= 990, actual value '{}'", crate::types::show::json(&s)));
    }
    // megabytes, so 1 PB as in MongoDB; far more would be no bytes at all once shifted into them
    const MOST: i64 = 1 << 30;
    if let Some(s) = size.filter(|s| s.as_f64() > MOST as f64) {
        return bad(format!("BSON field 'size' value must be <= {MOST}, actual value '{}'", crate::types::show::json(&s)));
    }
    if let Some(h) = hours.filter(|h| h.as_f64() < 0.0) {
        return bad(format!("BSON field 'minRetentionHours' value must be >= 0, actual value '{}'", crate::types::show::json(&h)));
    }
    let mut st = r.lock();
    r.update(&mut st, |k| {
        k.size = size.map(|s| s.as_f64() as i64).or(k.size);
        k.hours = hours.map(|h| h.as_f64()).or(k.hours);
    })?;
    st.kept.limit(&cx.srv.db);
    Ok(())
}
pub fn rollback_id(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.int("rbid", repl(cx)?.lock().kept.rollbacks);
    Ok(())
}

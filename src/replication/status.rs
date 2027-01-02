//! What a member tells clients of its set: `hello`, `replSetGetStatus`, and what goes along with other replies.
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Cx, Server};
use crate::replication::commands::{none, repl};
use crate::replication::config::Config;
use crate::replication::repl::Repl;
use crate::replication::role::Role;
use crate::replication::state::State;
use crate::storage::log::Stamp;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;

impl Repl {
    /// The term and id of the election that made this member primary.
    pub fn put_election(&self, o: &mut Vec<u8>) {
        let st = self.lock();
        if st.role == Role::Primary {
            o.raw(OID, b"electionId", &election_id(st.kept.term));
        }
    }
    /// What the answer to a write says about the election and the newest optime.
    pub fn put_last(&self, srv: &Server, o: &mut Vec<u8>) {
        self.put_election(o);
        put_optime(o, "opTime", &srv.db.log.last());
    }
    pub fn put_topology(&self, o: &mut Vec<u8>) {
        let d = o.begin_el(DOC, b"topologyVersion");
        o.raw(OID, b"processId", &self.process);
        o.i64("counter", self.counter.load(Acquire) as i64);
        o.end(d);
    }
    /// The part of hello about the set.
    pub fn hello(&self, srv: &Server, old: bool, o: &mut Vec<u8>) {
        self.put_topology(o);
        let st = self.lock();
        let writable = st.role == Role::Primary && srv.db.log.can_write();
        let primary = if old { "ismaster" } else { "isWritablePrimary" };
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else {
            o.bool(primary, false);
            o.bool("secondary", false);
            o.str("info", if st.kept.config.is_some() { "Our replica set config is invalid or we are not a member of it" } else { "Does not have a valid replica set config" });
            o.bool("isreplicaset", true);
            return;
        };
        let list = |o: &mut Vec<u8>, key: &str, which: &dyn Fn(&crate::replication::config::Member) -> bool| {
            let all: Vec<V> = c.members.iter().filter(|m| !m.hidden && which(m)).map(|m| V::str(&m.host)).collect();
            if !all.is_empty() {
                o.raw(ARRAY, key.as_bytes(), &V::array(all).b);
            }
        };
        list(o, "hosts", &|m| !m.arbiter && m.priority > 0.0);
        list(o, "passives", &|m| !m.arbiter && m.priority == 0.0);
        list(o, "arbiters", &|m| m.arbiter);
        o.str("setName", &c.name);
        o.int("setVersion", c.version);
        o.bool(primary, writable);
        o.bool("secondary", st.role == Role::Secondary && st.health.stuck.is_none() || st.role == Role::Primary && !writable);
        if let Some(p) = st.primary {
            o.str("primary", &c.members[p].host);
        }
        let m = &c.members[me];
        if m.arbiter {
            o.bool("arbiterOnly", true);
        } else if m.priority == 0.0 {
            o.bool("passive", true);
        }
        if m.hidden {
            o.bool("hidden", true);
        }
        if !m.build_indexes {
            o.bool("buildIndexes", false);
        }
        if m.delay > 0 {
            o.int("secondaryDelaySecs", m.delay);
        }
        if !m.tags.is_empty() {
            let t = o.begin_el(DOC, b"tags");
            m.tags.iter().for_each(|(k, v)| o.str(k, v));
            o.end(t);
        }
        o.str("me", &m.host);
        if writable {
            o.raw(OID, b"electionId", &election_id(st.kept.term));
        }
        let (last, safe) = (srv.db.log.last(), srv.db.committed());
        let d = o.begin_el(DOC, b"lastWrite");
        put_optime(o, "opTime", &last);
        o.date("lastWriteDate", seconds(last.ts));
        put_optime(o, "majorityOpTime", &Stamp { ts: safe, ..last });
        o.date("majorityWriteDate", seconds(safe));
        o.end(d);
    }
}
fn put_optime(o: &mut Vec<u8>, key: &str, s: &Stamp) {
    let d = o.begin_el(DOC, key.as_bytes());
    o.raw(TS, b"ts", &s.ts.to_le_bytes());
    o.i64("t", term_of(s));
    o.end(d);
}
/// The term as MongoDB shows it: records from before the first election have none.
fn term_of(s: &Stamp) -> i64 {
    if s.term == 0 { -1 } else { s.term as i64 }
}
pub(super) fn seconds(ts: u64) -> i64 {
    (ts >> 32) as i64 * 1000
}
fn election_id(term: i64) -> [u8; 12] {
    let mut id = [0x7f, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0];
    id[4..].copy_from_slice(&term.to_be_bytes());
    id
}
pub fn status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let db: &Db = &cx.srv.db;
    let st = r.lock();
    let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return none() };
    let role = st.shown_role();
    let (last, disk) = (db.log.last(), db.log.durable());
    let safe = Stamp { ts: db.committed(), ..last };
    let source = st.copies.source.clone().unwrap_or_default();
    o.str("set", &c.name);
    o.date("date", now_ms());
    o.i32("myState", role as i32);
    o.i64("term", st.kept.term);
    o.str("syncSourceHost", &source);
    o.i32("syncSourceId", id_of(c, &source));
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
    let shown = Shown { st: &st, role, last, disk };
    for i in 0..c.members.len() {
        let d = o.begin_el(DOC, &idx(i));
        shown.put(db, c, i, i == me, o);
        o.end(d);
    }
    o.end(a);
    if r.several() && role.whole() {
        r.files.put(o);
    }
    Ok(())
}
/// The id of the member at this address; -1: there is none.
fn id_of(c: &Config, host: &str) -> i32 {
    c.members.iter().find(|m| m.host == host).map_or(-1, |m| m.id as i32)
}
/// What replSetGetStatus shows the members with.
struct Shown<'a> {
    st: &'a State,
    /// Of this member: its state, and where its log ends in memory and on disk.
    role: Role,
    last: Stamp,
    disk: Stamp,
}
impl Shown<'_> {
    /// One member, as this one sees it, or this one itself (`own`).
    fn put(&self, db: &Db, c: &Config, i: usize, own: bool, o: &mut Vec<u8>) {
        let (m, x) = (&c.members[i], &self.st.others[i]);
        let up = own || x.up(self.st.timeout());
        // an arbiter's place is unknown, and so is that of a member that does not answer
        let state = match (own, up) {
            (true, _) => self.role,
            (_, true) => x.role,
            _ => Role::Down,
        };
        let (applied, durable) = if own { (self.last, self.disk) } else { (x.applied, x.durable) };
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
            o.str("lastHeartbeatMessage", &x.message);
        }
        let from = if own { self.st.copies.source.as_deref().unwrap_or("") } else { &x.source };
        o.str("syncSourceHost", from);
        o.i32("syncSourceId", id_of(c, from));
        o.str("infoMessage", if own { self.st.copies.failed.as_deref().or(self.st.copies.waits.as_deref()).unwrap_or("") } else if up { &x.info } else { "" });
        let elected = if own { self.st.election.won } else { x.elected.filter(|_| x.role == Role::Primary) };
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
    }
}

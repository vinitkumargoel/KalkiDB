//! Replica sets: who the members are, which state this one is in, and the commands about it.
use crate::bson::*;
use crate::cmd::{Cx, Server};
use crate::config::{Config, INCOMPATIBLE, INVALID};
use crate::err::*;
use crate::exec::now_ms;
use crate::log::{NOTE, Stamp};
use crate::oplog;
use crate::peer::Peer;
use crate::session::W;
use crate::store::Db;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

static IN_A_SET: AtomicBool = AtomicBool::new(false);
/// Was this server started as a member of a replica set?
pub fn in_a_set() -> bool {
    IN_A_SET.load(Relaxed)
}
const NOT_READY: i32 = 13436;
const NOT_SECONDARY: i32 = 95;

/// A member's state, with MongoDB's numbers.
#[derive(Clone, Copy, PartialEq, Debug)]
#[repr(u8)]
pub enum Role {
    Startup = 0,
    Primary = 1,
    Secondary = 2,
    Recovering = 3,
    Startup2 = 5,
    Unknown = 6,
    Arbiter = 7,
    Down = 8,
    Rollback = 9,
    Removed = 10,
}
impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Startup => "STARTUP",
            Role::Primary => "PRIMARY",
            Role::Secondary => "SECONDARY",
            Role::Recovering => "RECOVERING",
            Role::Startup2 => "STARTUP2",
            Role::Unknown => "UNKNOWN",
            Role::Arbiter => "ARBITER",
            Role::Down => "(not reachable/healthy)",
            Role::Rollback => "ROLLBACK",
            Role::Removed => "REMOVED",
        }
    }
}
/// What must survive a restart. On disk before anyone is told.
#[derive(Default, Clone)]
struct Kept {
    config: Option<Config>,
    term: i64,
    /// The member voted for in that term.
    vote: Option<i64>,
    /// Counts rollbacks.
    rollbacks: i64,
    /// Everything newer than this optime has to go at the next start.
    cut: Option<u64>,
    /// What replSetResizeOplog has set: megabytes and hours.
    size: Option<i64>,
    hours: Option<f64>,
}
impl Kept {
    fn read(path: &Path) -> io::Result<Kept> {
        let b = match std::fs::read(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Kept { rollbacks: 1, ..Default::default() }),
            r => r?,
        };
        if b.len() < 13 || hash_bytes(7, &b[8..]) != rd64(&b) || validate(&b[8..], 0).is_err() {
            return Err(io::Error::other("replset: the file is damaged"));
        }
        let d = &b[8..];
        let config = match get(d, b"config") {
            Some(c) => Some(Config::parse(c.v).map_err(|e| io::Error::other(format!("replset: {}", e.msg)))?),
            None => None,
        };
        Ok(Kept { config, term: opt_int(d, "term", 0), vote: get(d, b"vote").and_then(|v| v.as_i64()), rollbacks: opt_int(d, "rollbacks", 1), cut: get(d, b"cut").and_then(|v| v.as_i64()).map(|c| c as u64), size: get(d, b"size").and_then(|v| v.as_i64()), hours: get(d, b"hours").map(|v| v.as_f64()) })
    }
    /// Sets how much of the oplog the database keeps.
    fn limit(&self, db: &Db) {
        self.size.iter().for_each(|&n| db.oplog.store((n as u64) << 20, Release));
        self.hours.iter().for_each(|&h| db.hours.store((h * 3600.0) as u64, Release));
    }
    fn write(&self, path: &Path) -> io::Result<()> {
        let d = oplog::doc(|o| {
            if let Some(c) = &self.config {
                o.doc("config", &c.to_doc());
            }
            o.i64("term", self.term);
            if let Some(v) = self.vote {
                o.i64("vote", v);
            }
            o.i64("rollbacks", self.rollbacks);
            if let Some(c) = self.cut {
                o.i64("cut", c as i64);
            }
            self.size.iter().for_each(|&n| o.i64("size", n));
            self.hours.iter().for_each(|&h| o.f64("hours", h));
        });
        crate::store::write_whole(path, &[&hash_bytes(7, &d).to_le_bytes(), &d])
    }
}
pub struct State {
    kept: Kept,
    /// This member's place in the configuration.
    me: Option<usize>,
    role: Role,
    /// Place of the member known to be primary.
    primary: Option<usize>,
    /// When this member became primary: the optime and the time.
    elected: Option<(u64, i64)>,
    /// Does not stand for election before that.
    frozen: Option<Instant>,
    maintenance: i32,
}
pub struct Repl {
    pub name: String,
    path: PathBuf,
    /// Tells this process from others, and from itself before a restart.
    pub process: [u8; 12],
    st: Mutex<State>,
    news: Condvar,
    /// Counts the changes of what hello shows.
    pub counter: AtomicU64,
}
pub const NONE: &str = "not running with --replSet";
fn none<T>() -> Res<T> {
    err(94, "no replset config has been received")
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
fn seconds(ts: u64) -> i64 {
    (ts >> 32) as i64 * 1000
}
fn election_id(term: i64) -> [u8; 12] {
    let mut id = [0x7f, 0xff, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0];
    id[4..].copy_from_slice(&term.to_be_bytes());
    id
}

impl Repl {
    /// Reads what this member knew when it stopped. The second part is what Db::open has to undo.
    pub fn load(dir: &str, name: &str) -> io::Result<(Repl, Option<u64>)> {
        IN_A_SET.store(true, Relaxed);
        let path = Path::new(dir).join("replset");
        let kept = Kept::read(&path)?;
        if let Some(c) = kept.config.as_ref().filter(|c| c.name != name) {
            return Err(io::Error::other(format!("this data belongs to the replica set '{}', not '{name}'", c.name)));
        }
        let cut = kept.cut;
        let st = State { kept, me: None, role: Role::Startup, primary: None, elected: None, frozen: None, maintenance: 0 };
        Ok((Repl { name: name.into(), path, process: random_bytes(), st: Mutex::new(st), news: Condvar::new(), counter: AtomicU64::new(0) }, cut))
    }
    /// Sets how much of the oplog the database keeps, if a command has.
    pub fn limit(&self, db: &Db) {
        self.lock().kept.limit(db);
    }
    /// The cut that load() asked for has been made.
    pub fn was_cut(&self) -> io::Result<()> {
        let mut st = self.st.lock().unwrap();
        st.kept.cut = None;
        st.kept.rollbacks += 1;
        st.kept.write(&self.path)
    }
    pub fn config(&self) -> Option<Config> {
        self.lock().kept.config.clone()
    }
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap()
    }
    /// Something hello shows has changed.
    fn changed(&self, srv: &Server) {
        self.counter.fetch_add(1, AcqRel);
        self.news.notify_all();
        srv.ring();
    }
    fn save(&self, st: &State) -> Res<()> {
        st.kept.write(&self.path).map_err(|e| e.into())
    }
    /// Which member of a configuration is this process? Asks each of them.
    fn find_me(&self, srv: &Server, c: &Config) -> Option<usize> {
        let ask = oplog::doc(|o| {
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
    /// Runs for as long as the server does: finds this member in the configuration, and holds elections.
    pub fn run(&self, srv: &Arc<Server>) {
        self.commit(srv);
        let mut st = self.lock();
        while !srv.quit.load(Acquire) {
            if let Some(c) = st.kept.config.clone()
                && st.me.is_none()
                && st.role != Role::Removed
            {
                drop(st);
                let me = self.find_me(srv, &c);
                st = self.lock();
                if st.kept.config.as_ref() != Some(&c) || st.me.is_some() {
                    continue;
                }
                match me {
                    Some(i) => self.join(srv, &mut st, i),
                    None => {
                        eprintln!("replication: none of the members in the configuration is this server; trying again");
                        st = self.news.wait_timeout(st, Duration::from_secs(5)).unwrap().0;
                        continue;
                    }
                }
            }
            let now = Instant::now();
            if st.role == Role::Secondary && st.maintenance == 0 && st.frozen.is_none_or(|t| t <= now) && self.alone(&st) {
                st.frozen = None;
                if let Err(e) = self.win(srv, &mut st) {
                    eprintln!("replication: could not become primary: {}", e.msg);
                    st.frozen = Some(now + Duration::from_secs(1));
                }
            }
            let wait = st.frozen.map_or(Duration::from_secs(1), |t| t.saturating_duration_since(Instant::now()).max(Duration::from_millis(5)).min(Duration::from_secs(1)));
            st = self.news.wait_timeout(st, wait).unwrap().0;
        }
    }
    /// This member's vote is all it takes.
    fn alone(&self, st: &State) -> bool {
        let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return false };
        c.voters() == 1 && c.members[me].votes > 0 && c.members[me].electable()
    }
    fn join(&self, srv: &Server, st: &mut State, me: usize) {
        st.me = Some(me);
        st.role = if st.kept.config.as_ref().unwrap().members[me].arbiter { Role::Arbiter } else { Role::Secondary };
        self.changed(srv);
    }
    /// Becomes primary in a new term.
    fn win(&self, srv: &Server, st: &mut State) -> Res<()> {
        let me = st.me.unwrap();
        let mut next = st.kept.clone();
        next.term += 1;
        let c = next.config.as_mut().unwrap();
        next.vote = Some(c.members[me].id);
        if c.term != -1 || next.term == 1 {
            c.term = next.term;
        }
        next.write(&self.path)?;
        st.kept = next;
        let term = st.kept.term;
        let log = &srv.db.log;
        log.allow(Some(term as u32));
        let p = match log.put(NOTE, 0, 0, &oplog::notice("new primary")) {
            Ok(p) => p,
            Err(e) => {
                log.allow(None);
                return Err(e);
            }
        };
        (st.role, st.primary, st.elected) = (Role::Primary, Some(me), Some((p.ts, now_ms())));
        log.ask_sync(log.written());
        eprintln!("replication: primary in term {term}");
        self.changed(srv);
        Ok(())
    }
    /// Stops being primary.
    fn step_down(&self, srv: &Server, st: &mut State) {
        srv.db.log.allow(None);
        (st.role, st.primary, st.elected) = (Role::Secondary, None, None);
        eprintln!("replication: no longer primary");
        srv.db.sessions.kill(&srv.db, None);
        self.changed(srv);
    }
    /// The log reached the disk: works out what is now safe on a majority.
    pub fn commit(&self, srv: &Server) {
        let safe = srv.db.log.safe_ts.load(Acquire);
        if srv.db.committed.fetch_max(safe, AcqRel) < safe {
            srv.ring();
        }
    }
    pub fn primary(&self) -> bool {
        self.lock().role == Role::Primary
    }
    /// The term and id of the election that made this member primary.
    pub fn put_election(&self, o: &mut Vec<u8>) {
        let st = self.lock();
        if st.role == Role::Primary {
            o.raw(OID, b"electionId", &election_id(st.kept.term));
        }
    }
    /// Could a write ever reach as many members as this asks for?
    pub fn can_meet(&self, w: &W) -> Res<()> {
        let st = self.lock();
        let Some(c) = &st.kept.config else { return Ok(()) };
        let data = c.members.iter().filter(|m| !m.arbiter);
        let short = || err(100, "Not enough data-bearing nodes");
        let values = |tag: &str| {
            let mut v: Vec<&str> = data.clone().flat_map(|m| m.tags.iter().filter(|t| t.0 == tag).map(|t| &t.1[..])).collect();
            v.sort();
            v.dedup();
            v.len() as i64
        };
        match w {
            W::N(n) if *n > data.clone().count() as i64 => short(),
            W::N(_) => Ok(()),
            W::Mode(m) if m == "majority" || c.modes.iter().any(|x| x.0 == *m) => Ok(()),
            W::Mode(m) => err(79, format!("No write concern mode named '{m}' found in replica set configuration")),
            W::Tags(t) => {
                if let Some((k, _)) = t.iter().find(|t| values(&t.0) == 0) {
                    return err(4, format!("No replica set tag key {k} in config"));
                }
                if t.iter().any(|(k, n)| values(k) < *n) { short() } else { Ok(()) }
            }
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
        let list = |o: &mut Vec<u8>, key: &str, which: &dyn Fn(&crate::config::Member) -> bool| {
            let all: Vec<V> = c.members.iter().filter(|m| !m.hidden && which(m)).map(|m| V::str(&m.host)).collect();
            if !all.is_empty() {
                o.raw(ARRAY, key.as_bytes(), &V::array(all).b);
            }
        };
        list(o, "hosts", &|m| m.electable());
        list(o, "passives", &|m| !m.arbiter && m.priority == 0.0);
        list(o, "arbiters", &|m| m.arbiter);
        o.str("setName", &c.name);
        o.int("setVersion", c.version);
        o.bool(primary, writable);
        o.bool("secondary", st.role == Role::Secondary || st.role == Role::Primary && !writable);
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
        let (last, safe) = (srv.db.log.last(), srv.db.committed.load(Acquire));
        let d = o.begin_el(DOC, b"lastWrite");
        put_optime(o, "opTime", &last);
        o.date("lastWriteDate", seconds(last.ts));
        put_optime(o, "majorityOpTime", &Stamp { ts: safe, ..last });
        o.date("majorityWriteDate", seconds(safe));
        o.end(d);
    }
}

// ---- what a command may do here ----

enum Access {
    Any,
    Read,
    Write,
}
fn access(name: &str) -> Access {
    match name {
        "insert" | "update" | "delete" | "findAndModify" | "findandmodify" | "bulkWrite" | "create" | "drop" | "dropDatabase" | "createIndexes" | "dropIndexes" | "deleteIndexes" | "collMod" | "renameCollection"
        | "convertToCapped" | "cloneCollectionAsCapped" | "applyOps" | "commitTransaction" | "abortTransaction" | "setDefaultRWConcern" | "setFeatureCompatibilityVersion" | "createUser" | "updateUser" | "dropUser"
        | "dropAllUsersFromDatabase" | "grantRolesToUser" | "revokeRolesFromUser" | "createRole" | "updateRole" | "dropRole" | "dropAllRolesFromDatabase" | "grantPrivilegesToRole" | "revokePrivilegesFromRole"
        | "grantRolesToRole" | "revokeRolesFromRole" => Access::Write,
        "find" | "aggregate" | "count" | "distinct" | "mapReduce" | "listCollections" | "listIndexes" | "listDatabases" | "collStats" | "collstats" | "dbStats" | "dbstats" | "dataSize" | "explain" | "usersInfo" | "rolesInfo"
        | "validate" | "dbHash" | "dbhash" | "planCacheListFilters" => Access::Read,
        _ => Access::Any,
    }
}
pub fn about_data(name: &str) -> bool {
    !matches!(access(name), Access::Any)
}
/// May this command run on this member, in the state it is in?
pub fn readable(cx: &Cx) -> Res<()> {
    let Some(r) = &cx.srv.repl else { return Ok(()) };
    let a = access(cx.name);
    if matches!(a, Access::Any) || cx.db == "local" || cx.srv.db.log.can_write() {
        return Ok(());
    }
    if matches!(a, Access::Write) {
        return err(NOT_PRIMARY, "not primary");
    }
    let mode = opt_str(opt_doc(cx.body, "$readPreference"), "mode");
    let st = r.lock();
    if st.maintenance > 0 {
        return err(NOT_READY, "node is recovering");
    }
    match st.role {
        Role::Secondary | Role::Primary if mode.is_some_and(|m| m != "primary") => Ok(()),
        Role::Secondary | Role::Primary => err(13435, "not primary and secondaryOk=false"),
        _ => err(NOT_READY, "node is not in primary or recovering state"),
    }
}

// ---- commands ----

fn repl<'a>(cx: &Cx<'a>) -> Res<&'a Arc<Repl>> {
    cx.srv.repl.as_ref().map_or_else(|| err(76, NONE), Ok)
}
pub fn is_self(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(r) = &cx.srv.repl {
        o.raw(OID, b"id", &r.process);
    }
    Ok(())
}
pub fn initiate(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    if r.lock().kept.config.is_some() {
        return err(23, "already initialized");
    }
    let mut c = if cx.arg.t == DOC && !is_empty(cx.arg.v) {
        let c = Config::parse(cx.arg.v)?;
        if c.name != r.name {
            return err(INVALID, format!("Rejecting initiate with a set name that differs from command line set name, initiate set name: {}, command line set name: {}", c.name, r.name));
        }
        c
    } else {
        let host = crate::admin::host();
        Config::parse(&oplog::doc(|o| {
            o.str("_id", &r.name);
            let m = oplog::doc(|o| {
                o.i32("_id", 0);
                o.str("host", &format!("{host}:{}", cx.srv.port));
            });
            o.raw(ARRAY, b"members", &V::array([V::new(DOC, &m)]).b);
        }))?
    };
    c.term = 0;
    if c.id.is_none() {
        c.id = Some(crate::update::new_oid());
    }
    let Some(me) = r.find_me(cx.srv, &c) else {
        return err(INVALID, format!("No host described in new configuration with {{version: {}, term: {}}} for replica set {} maps to this node", c.version, c.term, c.name));
    };
    if !c.members[me].electable() {
        return err(INVALID, format!("This node, {}, with _id MemberId({}) is not electable under the new configuration with {{version: {}, term: {}}} for replica set {}", c.members[me].host, c.members[me].id, c.version, c.term, c.name));
    }
    if c.members.len() > 1 {
        return err(115, "replica sets with more than one member are not supported yet");
    }
    let mut st = r.lock();
    if st.kept.config.is_some() {
        return err(23, "already initialized");
    }
    st.kept.config = Some(c);
    if let Err(e) = r.save(&st) {
        st.kept.config = None;
        return Err(e);
    }
    let log = &cx.srv.db.log;
    log.allow(Some(0));
    let p = log.put(NOTE, 0, 0, &oplog::notice("initiating set"));
    log.allow(None);
    p?;
    r.join(cx.srv, &mut st, me);
    Ok(())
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
    o.doc("config", &c.to_doc());
    if opt_bool(cx.body, "commitmentStatus", false) {
        o.bool("commitmentStatus", true);
    }
    Ok(())
}
pub fn reconfig(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let force = opt_bool(cx.body, "force", false);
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
    c.check().map_err(|e| Err { code: INCOMPATIBLE, ..e })?;
    if c.name != r.name {
        return err(INVALID, format!("Rejecting reconfig where new config set name differs from command line set name, new config set name: {}, old config set name: {}", c.name, r.name));
    }
    c.term = if force { -1 } else { term };
    if force {
        c.version = c.version.max(old.version) + 10_000 + (rd32(&random_bytes::<4>()) % 90_000) as i64;
    }
    c.id = c.id.or(old.id);
    c.may_follow(&old, force)?;
    if c.members.len() > 1 {
        return err(115, "replica sets with more than one member are not supported yet");
    }
    let Some(me) = r.find_me(cx.srv, &c) else {
        return err(74, format!("No host described in new configuration with {{version: {}, term: {}}} for replica set {} maps to this node", c.version, c.term, c.name));
    };
    let mut st = r.lock();
    if st.kept.config.as_ref() != Some(&old) || st.kept.term != term {
        return err(109, "Cannot run replSetReconfig because the node is currently updating its configuration");
    }
    let version = c.version;
    st.kept.config = Some(c);
    if let Err(e) = r.save(&st) {
        st.kept.config = Some(old);
        return Err(e);
    }
    st.me = Some(me);
    if st.primary.is_some() {
        st.primary = Some(me);
    }
    if st.role == Role::Primary {
        let d = oplog::doc(|o| {
            o.str("msg", "Reconfig set");
            o.int("version", version);
        });
        cx.srv.db.log.put(NOTE, 0, 0, &oplog::noop(&d))?;
        cx.lsn = cx.srv.db.log.written();
    }
    r.changed(cx.srv);
    Ok(())
}
pub fn status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let db: &Db = &cx.srv.db;
    let st = r.lock();
    let (Some(c), Some(me)) = (&st.kept.config, st.me) else { return none() };
    let role = if st.maintenance > 0 { Role::Recovering } else { st.role };
    let last = db.log.last();
    let safe = Stamp { ts: db.committed.load(Acquire), ..last };
    o.str("set", &c.name);
    o.date("date", now_ms());
    o.i32("myState", role as i32);
    o.i64("term", st.kept.term);
    o.str("syncSourceHost", "");
    o.i32("syncSourceId", -1);
    o.i64("heartbeatIntervalMillis", c.heartbeat);
    o.int("majorityVoteCount", c.majority() as i64);
    o.int("writeMajorityCount", c.write_majority() as i64);
    o.int("votingMembersCount", c.voters() as i64);
    o.int("writableVotingMembersCount", c.members.iter().filter(|m| m.votes > 0 && !m.arbiter).count() as i64);
    let d = o.begin_el(DOC, b"optimes");
    put_optime(o, "lastCommittedOpTime", &safe);
    o.date("lastCommittedWallTime", last.wall as i64);
    put_optime(o, "readConcernMajorityOpTime", &safe);
    put_optime(o, "appliedOpTime", &last);
    put_optime(o, "durableOpTime", &safe);
    put_optime(o, "writtenOpTime", &last);
    for k in ["lastAppliedWallTime", "lastDurableWallTime", "lastWrittenWallTime"] {
        o.date(k, last.wall as i64);
    }
    o.end(d);
    o.raw(TS, b"lastStableRecoveryTimestamp", &safe.ts.to_le_bytes());
    let a = o.begin_el(ARRAY, b"members");
    for (i, m) in c.members.iter().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        o.int("_id", m.id);
        o.str("name", &m.host);
        o.f64("health", 1.0);
        o.i32("state", role as i32);
        o.str("stateStr", role.name());
        o.int("uptime", db.started.elapsed().as_secs() as i64);
        put_optime(o, "optime", &last);
        o.date("optimeDate", seconds(last.ts));
        put_optime(o, "optimeWritten", &last);
        o.date("optimeWrittenDate", seconds(last.ts));
        for k in ["lastAppliedWallTime", "lastDurableWallTime", "lastWrittenWallTime"] {
            o.date(k, last.wall as i64);
        }
        o.str("syncSourceHost", "");
        o.i32("syncSourceId", -1);
        o.str("infoMessage", "");
        if let Some((ts, at)) = st.elected.filter(|_| i == me) {
            o.raw(TS, b"electionTime", &ts.to_le_bytes());
            o.date("electionDate", at);
        }
        o.int("configVersion", c.version);
        o.int("configTerm", c.term);
        if i == me {
            o.bool("self", true);
        }
        o.str("lastHeartbeatMessage", "");
        o.end(x);
    }
    o.end(a);
    Ok(())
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
        None => if force { 0 } else { 10 },
    };
    if secs < wait {
        return bad("stepdown period must be longer than secondaryCatchUpPeriodSecs");
    }
    let mut st = r.lock();
    if st.kept.config.is_none() {
        return none();
    }
    if st.role != Role::Primary {
        return err(NOT_PRIMARY, format!("not primary so can't step down; current state is {}", st.role.name()));
    }
    if !force {
        return err(262, "No electable secondaries caught up. Please use the replSetStepDown command with the argument {force: true} to force node to step down.");
    }
    st.frozen = Some(Instant::now() + Duration::from_secs(secs as u64));
    r.step_down(cx.srv, &mut st);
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
    if st.role != Role::Secondary || !r.alone(&st) || st.maintenance > 0 {
        return err(125, "Election failed.");
    }
    st.frozen = None;
    r.win(cx.srv, &mut st)
}
pub fn freeze(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let secs = cx.arg.as_i64().unwrap_or(0);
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
    st.frozen = (secs > 0).then(|| Instant::now() + Duration::from_secs(secs as u64));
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
        (false, _) if st.maintenance == 0 => return err(1, "already out of maintenance mode"),
        (false, _) => st.maintenance -= 1,
    }
    r.changed(cx.srv);
    Ok(())
}
pub fn sync_from(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let st = repl(cx)?.lock();
    let Some(c) = &st.kept.config else { return none() };
    let host = cx.arg.as_str().unwrap_or("");
    if host.is_empty() {
        return err(9, "Cannot parse HostAndPort from empty string");
    }
    if st.role == Role::Primary {
        return err(NOT_SECONDARY, "primaries don't sync");
    }
    let host = crate::config::host_port(host).map_or(host.to_string(), |(h, p)| format!("{h}:{p}"));
    match c.members.iter().position(|m| m.host == host) {
        None => err(74, format!("Could not find member \"{host}\" in replica set")),
        i if i == st.me => err(72, "I cannot sync from myself"),
        _ => err(115, "replSetSyncFrom is not supported yet"),
    }
}
pub fn abort_catch_up(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let st = repl(cx)?.lock();
    if st.kept.config.is_none() {
        return none();
    }
    err(20, "The node is not in catch-up mode.")
}
pub fn resize_oplog(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(r) = &cx.srv.repl else { return err(26, "oplog does not exist") };
    if let Some(e) = iter(cx.body).skip(1).find(|e| !matches!(e.key, b"size" | b"minRetentionHours") && !crate::cmd::generic(e.key)) {
        return err(40415, format!("BSON field 'replSetResizeOplog.{}' is an unknown field.", String::from_utf8_lossy(e.key)));
    }
    let (size, hours) = (get(cx.body, b"size"), get(cx.body, b"minRetentionHours"));
    for (k, e) in [("size", size), ("minRetentionHours", hours)] {
        if let Some(e) = e.filter(|e| !e.is_num()) {
            return err(TYPE, format!("BSON field 'replSetResizeOplog.{k}' is the wrong type '{}', expected types '[long, int, decimal, double]'", type_name(e.t)));
        }
    }
    if let Some(s) = size.filter(|s| s.as_f64() < 990.0) {
        return bad(format!("BSON field 'size' value must be >= 990, actual value '{}'", crate::expr::json(&s)));
    }
    if let Some(h) = hours.filter(|h| h.as_f64() < 0.0) {
        return bad(format!("BSON field 'minRetentionHours' value must be >= 0, actual value '{}'", crate::expr::json(&h)));
    }
    let mut st = r.lock();
    st.kept.size = size.map(|s| s.as_f64() as i64).or(st.kept.size);
    st.kept.hours = hours.map(|h| h.as_f64()).or(st.kept.hours);
    r.save(&st)?;
    st.kept.limit(&cx.srv.db);
    Ok(())
}
pub fn rollback_id(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.int("rbid", repl(cx)?.lock().kept.rollbacks);
    Ok(())
}

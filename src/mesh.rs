//! The servers of a sharded cluster as each of them sees the others: replica sets, which member of one is primary, and
//! connections that are kept for the next command.
use crate::bson::*;
use crate::cmd::Server;
use crate::err::*;
use crate::oplog::doc;
use crate::peer::{Peer, UNREACHABLE};
use crate::route::Route;
use crate::work;
use std::cell::Cell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// What this process is in its cluster.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    None,
    Router,
    Shard,
    Config,
}
static PART: AtomicU8 = AtomicU8::new(0);
pub fn part() -> Part {
    [Part::None, Part::Router, Part::Shard, Part::Config][PART.load(Relaxed) as usize]
}
pub fn be(p: Part) {
    PART.store(p as u8, Relaxed);
}

static SRV: OnceLock<Arc<Server>> = OnceLock::new();
/// This server, for those who are not given it. Only a server of a sharded cluster is known here.
pub fn srv() -> Option<&'static Server> {
    SRV.get().map(|s| &**s)
}
pub fn meet(s: &Arc<Server>) {
    let _ = SRV.set(s.clone());
}

thread_local! {
    /// The newest moment that answers to the running command spoke of.
    static HEARD: Cell<u64> = const { Cell::new(0) };
}
/// The newest cluster time this process has heard of, where it has no log to keep that.
static CLOCK: AtomicU64 = AtomicU64::new(0);
pub fn clock() -> u64 {
    match srv().filter(|_| part() != Part::Router) {
        Some(s) => s.db.log.clock(),
        None => CLOCK.load(Relaxed),
    }
}
/// The same for a moment that must not be long past. A router that has just started asks for it.
pub fn now() -> Res<u64> {
    if clock() == 0
        && let Some(m) = srv().and_then(|s| s.mesh.as_ref())
    {
        m.config()?.ask(
            &doc(|o| {
                o.i32("ping", 1);
                o.str("$db", "admin");
            }),
            PATIENCE,
        )?;
    }
    Ok(clock())
}
pub fn hear(t: u64) {
    match srv().filter(|_| part() != Part::Router) {
        Some(s) => s.db.log.advance(t),
        None => _ = CLOCK.fetch_max(t, Relaxed),
    }
}
/// Adds the time that the other side shall not be behind of.
pub fn put_clock(o: &mut Vec<u8>) {
    let now = clock();
    if now > 0 {
        let d = o.begin_el(DOC, b"$clusterTime");
        o.raw(TS, b"clusterTime", &now.to_le_bytes());
        let g = o.begin_el(DOC, b"signature");
        o.raw(BIN, b"hash", &[&[20, 0, 0, 0, 0][..], &[0; 20]].concat());
        o.i64("keyId", 0);
        o.end(g);
        o.end(d);
    }
}
/// Begins to listen for operation times. Returns what was heard so far.
pub fn listen() -> u64 {
    HEARD.replace(0)
}
fn note(d: &[u8]) {
    if let Some(t) = get(opt_doc(d, "$clusterTime"), b"clusterTime").filter(|e| e.t == TS) {
        hear(rd64(t.v));
    }
    if let Some(t) = get(d, b"operationTime").filter(|e| e.t == TS) {
        HEARD.set(HEARD.get().max(rd64(t.v)));
    }
}
/// Adds the times to a router's answer.
pub fn put_times(o: &mut Vec<u8>) {
    let (now, op) = (clock(), listen());
    if now == 0 {
        return;
    }
    put_clock(o);
    o.raw(TS, b"operationTime", &(if op == 0 { now } else { op }).to_le_bytes());
}

/// How long one that asks nothing special waits for a set to have a primary.
pub const PATIENCE: Duration = Duration::from_secs(20);
const IDLE: Duration = Duration::from_secs(300);

/// A replica set of the cluster.
pub struct Set {
    /// The shard's name; "config" for the config servers.
    pub id: String,
    /// The name of the replica set.
    pub name: String,
    hosts: Mutex<Vec<String>>,
    first: Mutex<Option<String>>,
    idle: Mutex<HashMap<String, Vec<(Peer, Instant)>>>,
    turn: AtomicUsize,
}
/// Did the connection fail, so that nobody knows what became of the command?
pub fn lost(code: i32) -> bool {
    matches!(code, UNREACHABLE | 7 | 89 | 9001)
}
/// Is it that the member asked is not, or no longer, primary?
pub fn deposed(code: i32) -> bool {
    matches!(code, NOT_PRIMARY | 13435 | 13436 | 11602 | 189 | 91 | 11600)
}
/// An answer that says it failed, as an error with all it says.
pub fn failure(d: &[u8]) -> Option<Err> {
    if get(d, b"ok").is_some_and(|k| k.truthy()) {
        return None;
    }
    let mut extra = vec![];
    for e in iter(d) {
        if !matches!(e.key, b"ok" | b"errmsg" | b"code" | b"codeName" | b"$clusterTime" | b"operationTime" | b"topologyVersion" | b"$configTime" | b"$topologyTime") {
            extra.el(&e);
        }
    }
    Some(Err { code: opt_int(d, "code", 8) as i32, msg: opt_str(d, "errmsg").unwrap_or("failed").into(), extra })
}
pub fn good(d: Vec<u8>) -> Res<Vec<u8>> {
    failure(&d).map_or(Ok(d), Err)
}
fn going() -> bool {
    work::look().is_ok() && !crate::stopped()
}

/// A command that is on its way to a member.
pub struct Sent {
    set: Arc<Set>,
    pub host: String,
    peer: Option<Peer>,
    /// It opens a transaction there.
    pub first: bool,
}
/// Wakes the commands that wait for news when an answer comes in.
fn pump() -> i32 {
    static POLL: std::sync::OnceLock<i32> = std::sync::OnceLock::new();
    *POLL.get_or_init(|| {
        // SAFETY: a new descriptor that nobody else has, and that stays open.
        let p = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        std::thread::spawn(move || {
            let mut evs = [libc::epoll_event { events: 0, u64: 0 }; 64];
            while !crate::stopped() {
                // SAFETY: `evs` has room for as many events as the call is told.
                if unsafe { libc::epoll_wait(p, evs.as_mut_ptr(), evs.len() as i32, 1000) } > 0 {
                    srv().iter().for_each(|s| s.ring());
                }
            }
        });
        p
    })
}
impl Sent {
    /// When the answer comes, commands that wait for news run again.
    pub fn watch(&self) {
        let Some(fd) = self.peer.as_ref().map(|p| p.fd()) else { return };
        let mut e = libc::epoll_event { events: (libc::EPOLLIN | libc::EPOLLRDHUP | libc::EPOLLONESHOT) as u32, u64: 0 };
        // SAFETY: both descriptors are open, and `e` lives through the calls. A connection used before is known already.
        unsafe {
            if libc::epoll_ctl(pump(), libc::EPOLL_CTL_MOD, fd, &mut e) != 0 {
                libc::epoll_ctl(pump(), libc::EPOLL_CTL_ADD, fd, &mut e);
            }
        }
    }
    /// Has something come in?
    pub fn ready(&mut self) -> bool {
        self.peer.as_mut().is_some_and(|p| !p.quiet())
    }
    /// Waits for the answer, which may say that the command failed. `most` counts from now.
    pub fn answer(mut self, most: Duration) -> Res<Vec<u8>> {
        let mut p = self.peer.take().unwrap();
        // who is given up loses the connection, which ends the work at the other side
        let d = match p.recv(Instant::now() + most, &going) {
            Ok(d) => d,
            Err(e) => {
                work::look()?;
                self.set.forget(&self.host);
                return err(e.code, format!("{} at {}", e.msg, self.host));
            }
        };
        note(&d);
        if self.first {
            crate::across::undo(&self.set.id, opt_int(&d, "code", 0) as i32);
        }
        if deposed(opt_int(&d, "code", 0) as i32) {
            self.set.forget(&self.host);
        }
        self.set.give(&self.host, p);
        Ok(d)
    }
}

/// Which member of a set a read may go to.
pub enum Prefer {
    Primary,
    PrimaryFirst,
    Secondary,
    SecondaryFirst,
    Any,
}
impl Prefer {
    pub fn of(body: &[u8]) -> Prefer {
        match opt_str(opt_doc(body, "$readPreference"), "mode") {
            Some("primaryPreferred") => Prefer::PrimaryFirst,
            Some("secondary") => Prefer::Secondary,
            Some("secondaryPreferred") => Prefer::SecondaryFirst,
            Some("nearest") => Prefer::Any,
            _ => Prefer::Primary,
        }
    }
}

/// The id of the set that a member uses to send itself commands. No shard can be called this.
pub const OWN: &str = "/self";

impl Set {
    /// `at`: name/host:port,host:port
    pub fn new(id: &str, at: &str) -> Res<Set> {
        let Some((name, hosts)) = at.split_once('/').filter(|(n, h)| !n.is_empty() && !h.is_empty()) else { return bad(format!("{at}: this has to be the name of a replica set, a slash and its members")) };
        let hosts = hosts.split(',').map(|h| crate::config::host_port(h).map(|_| h.to_string())).collect::<Res<Vec<_>>>()?;
        Ok(Set { id: id.into(), name: name.into(), hosts: Mutex::new(hosts), first: Mutex::new(None), idle: Mutex::default(), turn: AtomicUsize::new(0) })
    }
    pub fn at(&self) -> String {
        format!("{}/{}", self.name, self.hosts.lock().unwrap().join(","))
    }
    pub fn hosts(&self) -> Vec<String> {
        self.hosts.lock().unwrap().clone()
    }
    pub fn merge(&self, at: &str) {
        let mut h = self.hosts.lock().unwrap();
        for x in at.split_once('/').map_or("", |x| x.1).split(',').filter(|x| !x.is_empty()) {
            if !h.iter().any(|y| y == x) {
                h.push(x.into());
            }
        }
    }
    fn forget(&self, host: &str) {
        let mut f = self.first.lock().unwrap();
        if f.as_deref() == Some(host) {
            *f = None;
        }
    }
    fn take(&self, host: &str, most: Duration) -> Res<Peer> {
        loop {
            let p = self.idle.lock().unwrap().get_mut(host).and_then(|v| v.pop());
            match p {
                Some((mut p, at)) => {
                    if at.elapsed() < IDLE && p.quiet() {
                        return Ok(p);
                    }
                }
                None => return Peer::dial(host, most),
            }
        }
    }
    fn give(&self, host: &str, p: Peer) {
        let mut all = self.idle.lock().unwrap();
        if !all.contains_key(host) {
            all.insert(host.into(), vec![]);
        }
        let v = all.get_mut(host).unwrap();
        v.retain(|x| x.1.elapsed() < IDLE);
        v.push((p, Instant::now()));
    }
    fn hello(&self, host: &str, most: Duration) -> Res<Vec<u8>> {
        let mut p = self.take(host, most)?;
        let d = p.call(
            &doc(|o| {
                o.i32("hello", 1);
                o.str("$db", "admin");
            }),
            most,
        )?;
        note(&d);
        self.give(host, p);
        Ok(d)
    }
    /// Asks the members which of them is primary, and which others there are.
    fn look(&self, most: Duration) -> Res<Vec<(String, Vec<u8>)>> {
        let mut seen = vec![];
        let mut todo = self.hosts();
        let mut asked: Vec<String> = vec![];
        let mut last = Err { code: 133, msg: String::new(), extra: vec![] };
        while let Some(h) = (!todo.is_empty()).then(|| todo.remove(0)) {
            if asked.contains(&h) {
                continue;
            }
            asked.push(h.clone());
            match self.hello(&h, most) {
                Ok(d) => {
                    if opt_str(&d, "setName").is_some_and(|n| n != self.name) {
                        last = Err { code: 133, msg: format!("{h} belongs to the replica set {}", opt_str(&d, "setName").unwrap()), extra: vec![] };
                        continue;
                    }
                    let members: Vec<String> = ["hosts", "passives"].iter().flat_map(|k| get(&d, k.as_bytes())).flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect();
                    let first = opt_bool(&d, "isWritablePrimary", false) && opt_str(&d, "setName").is_some();
                    if let Some(p) = opt_str(&d, "primary").filter(|_| !first) {
                        todo.insert(0, p.into());
                    }
                    if first {
                        *self.hosts.lock().unwrap() = members.clone();
                        *self.first.lock().unwrap() = Some(h.clone());
                    }
                    todo.extend(members);
                    seen.push((h, d));
                    if first {
                        // it goes first, so that a caller finds it there
                        seen.rotate_right(1);
                        return Ok(seen);
                    }
                }
                Err(e) => last = e,
            }
        }
        if seen.is_empty() { Err(last) } else { Ok(seen) }
    }
    fn nobody<T>(&self, mode: &str) -> Res<T> {
        err(133, format!("Could not find host matching read preference {{ mode: \"{mode}\" }} for set {}", self.name))
    }
    pub fn primary(&self, until: Instant) -> Res<String> {
        loop {
            if let Some(h) = self.first.lock().unwrap().clone() {
                return Ok(h);
            }
            let _ = self.look(Duration::from_secs(2));
            if self.first.lock().unwrap().is_some() {
                continue;
            }
            work::look()?;
            if Instant::now() >= until || crate::stopped() {
                return self.nobody("primary");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// A member to read from.
    pub fn member(&self, p: &Prefer, until: Instant) -> Res<String> {
        if let Prefer::Primary = p {
            return self.primary(until);
        }
        if let Prefer::PrimaryFirst = p
            && let Ok(h) = self.primary(Instant::now())
        {
            return Ok(h);
        }
        loop {
            // every member is asked, so that nobody reads from one that is down or behind in copying
            let all: Vec<(String, bool)> = self
                .hosts()
                .into_iter()
                .filter_map(|h| self.hello(&h, Duration::from_secs(2)).ok().map(|d| (h, d)))
                .filter_map(|(h, d)| if opt_bool(&d, "secondary", false) { Some((h, false)) } else { opt_bool(&d, "isWritablePrimary", false).then_some((h, true)) })
                .collect();
            let some: Vec<&String> = all.iter().filter(|x| matches!(p, Prefer::Any) || !x.1).map(|x| &x.0).collect();
            if !some.is_empty() {
                return Ok(some[self.turn.fetch_add(1, Relaxed) % some.len()].clone());
            }
            if let (Prefer::SecondaryFirst | Prefer::PrimaryFirst, Some(h)) = (p, all.first()) {
                return Ok(h.0.clone());
            }
            work::look()?;
            if Instant::now() >= until || crate::stopped() {
                return self.nobody(if let Prefer::Secondary = p { "secondary" } else { "nearest" });
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    pub fn send(self: &Arc<Set>, host: &str, body: &[u8], seqs: &[(&str, &[u8])]) -> Res<Sent> {
        let fail = |e: Err| {
            self.forget(host);
            Err { msg: format!("{} at {host}", e.msg), ..e }
        };
        let mut p = self.take(host, Duration::from_secs(5)).map_err(fail)?;
        p.send(body, seqs, Duration::from_secs(60)).map_err(fail)?;
        Ok(Sent { set: self.clone(), host: host.into(), peer: Some(p), first: false })
    }
    /// Runs a command at the primary, and again when that changes meanwhile: only for commands that may run twice.
    pub fn ask(self: &Arc<Set>, body: &[u8], most: Duration) -> Res<Vec<u8>> {
        if self.id == OWN {
            // work that this member began ends when it is not primary any more
            let h = self.hosts().first().cloned().unwrap_or_default();
            return self.send(&h, body, &[])?.answer(most).and_then(good);
        }
        let end = Instant::now() + most;
        loop {
            let r = self.primary(end).and_then(|h| self.send(&h, body, &[])).and_then(|s| s.answer(end.saturating_duration_since(Instant::now()).max(Duration::from_millis(10)))).and_then(good);
            match r {
                Err(e) if (lost(e.code) || deposed(e.code)) && Instant::now() < end && !crate::stopped() => {
                    work::look()?;
                    std::thread::sleep(Duration::from_millis(30));
                }
                r => return r,
            }
        }
    }
}

/// What a member of a sharded cluster knows about it.
pub struct Mesh {
    pub part: Part,
    /// Where the config servers are, once that is known: a shard learns it when it is added.
    config: RwLock<Option<Arc<Set>>>,
    sets: RwLock<HashMap<String, Arc<Set>>>,
    /// A router's knowledge of namespaces.
    pub routes: RwLock<HashMap<String, Arc<Route>>>,
    pub shard: crate::shard::Shard,
    pub txns: crate::across::Txns,
}
impl Mesh {
    pub fn new(part: Part, config: Option<Set>) -> Mesh {
        be(part);
        Mesh { part, config: RwLock::new(config.map(Arc::new)), sets: RwLock::default(), routes: RwLock::default(), shard: Default::default(), txns: Default::default() }
    }
    pub fn config(&self) -> Res<Arc<Set>> {
        self.config.read().unwrap().clone().map_or_else(|| err(94, "this server has not been added to a sharded cluster yet"), Ok)
    }
    pub fn set_config(&self, at: &str) -> Res<()> {
        let mut c = self.config.write().unwrap();
        match &*c {
            Some(c) => c.merge(at),
            None => *c = Some(Arc::new(Set::new("config", at)?)),
        }
        Ok(())
    }
    /// Takes note of the shards there are.
    pub fn learn(&self, shards: &[(String, String)]) -> Res<()> {
        {
            let s = self.sets.read().unwrap();
            if s.len() == shards.len() && shards.iter().all(|(id, at)| s.get(id).is_some_and(|x| at.starts_with(&format!("{}/", x.name)))) {
                return Ok(());
            }
        }
        let mut s = self.sets.write().unwrap();
        s.retain(|k, _| shards.iter().any(|x| x.0 == *k));
        for (id, at) in shards {
            if !s.get(id).is_some_and(|x| at.starts_with(&format!("{}/", x.name))) {
                s.insert(id.clone(), Arc::new(Set::new(id, at)?));
            }
        }
        Ok(())
    }
    /// The names of the shards, in order.
    pub fn shards(&self) -> Vec<String> {
        let mut v: Vec<String> = self.sets.read().unwrap().keys().cloned().collect();
        v.sort();
        v
    }
    pub fn set(&self, id: &str) -> Res<Arc<Set>> {
        if id == "config" {
            return self.config();
        }
        self.sets.read().unwrap().get(id).cloned().map_or_else(|| err(70, format!("Shard {id} not found")), Ok)
    }
    pub fn forget(&self, ns: &str) {
        self.routes.write().unwrap().remove(ns);
    }
}

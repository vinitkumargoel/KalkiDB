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
use std::io::{PipeReader, PipeWriter, Read, Write as _};
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock, RwLock, mpsc};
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
/// How long the members of a set have to say how they are, all of them together.
const HELLO: Duration = Duration::from_secs(2);
/// How long a read that has a member to go to waits for the others, among which it would choose by turns.
const GRACE: Duration = Duration::from_millis(50);
/// How long no read asks a member that failed.
const AGAIN: Duration = Duration::from_secs(5);
/// The most threads that wait for one member of a set.
const ASKING: usize = 16;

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
    ill: Mutex<HashMap<String, Ill>>,
}
/// What speaks against a member of a set. That one is well is not noted: it may have frozen since, and a read would hang there.
#[derive(Default)]
struct Ill {
    /// Threads that wait for its answer.
    asking: usize,
    /// Reads went on without it, and one of these threads finds out whether it still answers in time.
    slow: bool,
    /// It did not. From this moment on it is asked again, by a thread that no read waits for.
    failed: Option<Instant>,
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
/// The documents of a cursor's answer.
pub fn batch(answer: &[u8]) -> impl Iterator<Item = &[u8]> {
    let c = opt_doc(answer, "cursor");
    get(c, b"nextBatch").or_else(|| get(c, b"firstBatch")).into_iter().flat_map(|a| a.items()).map(|e| e.v)
}
/// What a server's listCollections says of one collection.
pub fn listing(at: &Arc<Set>, ns: &str, most: Duration) -> Res<Option<Vec<u8>>> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let d = at.ask(
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", coll)));
            o.str("$db", db);
        }),
        most,
    )?;
    let one = batch(&d).next().map(<[u8]>::to_vec);
    Ok(one)
}
/// The time the running command has left, for the one it sends on.
pub fn put_left(o: &mut Vec<u8>) {
    if let Some(l) = work::left() {
        o.i64("maxTimeMS", (l.as_millis() as i64).max(1));
    }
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
#[derive(Clone, Copy, PartialEq)]
pub enum Prefer {
    Primary,
    PrimaryFirst,
    Secondary,
    SecondaryFirst,
    Any,
}
impl Prefer {
    fn name(self) -> &'static str {
        ["primary", "primaryPreferred", "secondary", "secondaryPreferred", "nearest"][self as usize]
    }
}

/// What a command's $readPreference asks of the member that it is read from.
#[derive(Clone)]
pub struct Want {
    how: Prefer,
    /// The array of tag sets, which are tried in order. Empty: any member.
    tags: Vec<u8>,
    /// How many milliseconds a secondary's last write may be older than the primary's. 0: any number.
    stale: i64,
}
impl Want {
    pub const PRIMARY: Want = Want { how: Prefer::Primary, tags: Vec::new(), stale: 0 };
    pub fn of(body: &[u8]) -> Want {
        let p = opt_doc(body, "$readPreference");
        let how = match opt_str(p, "mode") {
            Some("primaryPreferred") => Prefer::PrimaryFirst,
            Some("secondary") => Prefer::Secondary,
            Some("secondaryPreferred") => Prefer::SecondaryFirst,
            Some("nearest") => Prefer::Any,
            _ => return Want::PRIMARY,
        };
        let tags = get(p, b"tags").filter(|t| t.t == ARRAY && t.items().next().is_some()).map_or(vec![], |t| t.v.to_vec());
        Want { how, tags, stale: opt_int(p, "maxStalenessSeconds", 0).max(0).saturating_mul(1000) }
    }
    /// The first of the tag sets that a member with these tags fits. {} fits every member.
    fn rank(&self, tags: &[u8]) -> Option<usize> {
        if self.tags.is_empty() {
            return Some(0);
        }
        iter(&self.tags).position(|set| set.t == DOC && iter(set.v).all(|want| want.as_str().is_some_and(|v| get(tags, want.key).and_then(|t| t.as_str()) == Some(v))))
    }
}

/// The id of the set that a member uses to send itself commands. No shard can be called this.
pub const OWN: &str = "/self";

impl Set {
    /// `at`: name/host:port,host:port
    pub fn new(id: &str, at: &str) -> Res<Set> {
        let Some((name, hosts)) = at.split_once('/').filter(|(n, h)| !n.is_empty() && !h.is_empty()) else { return bad(format!("{at}: this has to be the name of a replica set, a slash and its members")) };
        let hosts = hosts.split(',').map(|h| crate::config::host_port(h).map(|_| h.to_string())).collect::<Res<Vec<_>>>()?;
        Ok(Set { id: id.into(), name: name.into(), hosts: Mutex::new(hosts), first: Mutex::new(None), idle: Mutex::default(), turn: AtomicUsize::new(0), ill: Mutex::default() })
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
        self.spare(host).map_or_else(|| Peer::dial(host, most), Ok)
    }
    /// A connection that is open already.
    fn spare(&self, host: &str) -> Option<Peer> {
        loop {
            let (mut p, at) = self.idle.lock().unwrap().get_mut(host).and_then(|v| v.pop())?;
            if at.elapsed() < IDLE && p.quiet() {
                return Some(p);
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
        let d = p.call(&hello(), most)?;
        note(&d);
        self.give(host, p);
        Ok(d)
    }
    /// Takes note of whether a member answered.
    fn answered(&self, host: &str, yes: bool) {
        let mut ill = self.ill.lock().unwrap();
        if yes {
            ill.get_mut(host).into_iter().for_each(|x| x.failed = None);
        } else {
            ill.entry(host.into()).or_default().failed = Some(Instant::now() + AGAIN);
            self.idle.lock().unwrap().remove(host);
        }
    }
    /// 0: nothing speaks against this member, 1: it is slow, 2: it failed. That is found out anew when it is time.
    fn ill(self: &Arc<Set>, host: &str) -> usize {
        let (level, again) = self.ill.lock().unwrap().get(host).map_or((0, false), |x| match x.failed {
            Some(t) => (2, x.asking == 0 && t <= Instant::now()),
            None => ((x.slow && x.asking > 0) as usize, false),
        });
        if again {
            self.apart(host, None, Instant::now() + HELLO, None);
        }
        level
    }
    /// A thread waits for a member's answer: to a question sent already, or to one on a new connection, since opening that blocks.
    /// Says whether there was room for one more.
    fn apart(self: &Arc<Set>, host: &str, p: Option<Peer>, end: Instant, tell: Option<News>) -> bool {
        {
            let mut ill = self.ill.lock().unwrap();
            let x = ill.entry(host.into()).or_default();
            if x.asking >= ASKING {
                return false;
            }
            x.asking += 1;
        }
        let done = |s: &Set, h: &str| s.ill.lock().unwrap().get_mut(h).into_iter().for_each(|x| (x.asking, x.slow) = (x.asking - 1, false));
        let (s, h) = (self.clone(), host.to_string());
        let work = move || {
            let r = match p {
                Some(p) => s.hear(&h, p, end),
                None => s.hello(&h, end.saturating_duration_since(Instant::now()).max(LEAST)),
            };
            s.answered(&h, r.is_ok());
            done(&s, &h);
            if let Some((tx, mut bell)) = tell {
                let _ = tx.send((h, r));
                let _ = bell.write(&[0]);
            }
        };
        std::thread::Builder::new().name("hello".into()).stack_size(1 << 20).spawn(work).map_err(|_| done(self, host)).is_ok()
    }
    /// The answer to a question that was sent.
    fn hear(&self, host: &str, mut p: Peer, end: Instant) -> Res<Vec<u8>> {
        let d = p.recv(end.max(Instant::now() + LEAST), &|| true)?;
        note(&d);
        self.give(host, p);
        Ok(d)
    }
    /// Takes note of a primary, which knows best who belongs to the set.
    fn leads(&self, host: &str, d: &[u8]) {
        *self.hosts.lock().unwrap() = members(d);
        *self.first.lock().unwrap() = Some(host.into());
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
                    let members = members(&d);
                    let first = opt_bool(&d, "isWritablePrimary", false) && opt_str(&d, "setName").is_some();
                    if let Some(p) = opt_str(&d, "primary").filter(|_| !first) {
                        todo.insert(0, p.into());
                    }
                    if first {
                        self.leads(&h, &d);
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
    fn nobody<T>(&self, how: Prefer, tags: &[u8]) -> Res<T> {
        let tags = if tags.is_empty() { String::new() } else { format!(", tags: {}", crate::expr::json(&V::new(ARRAY, tags).el())) };
        err(133, format!("Could not find host matching read preference {{ mode: \"{}\"{tags} }} for set {}", how.name(), self.name))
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
                return self.nobody(Prefer::Primary, &[]);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    /// Begins to look for a member to read from. Every member is asked, so that nobody reads from one that is down or behind in copying.
    pub fn choose(self: &Arc<Set>, want: Want) -> Choice {
        let how = want.how;
        let mut c = Choice { set: self.clone(), want, end: Instant::now(), open: vec![], asked: vec![], seen: vec![], news: None };
        if how != Prefer::Primary && c.known().is_none() {
            c.ask(self.hosts().into_iter().filter(|h| self.ill(h) == 0).collect());
        }
        c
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

/// The members of a set, as one of them names them.
fn members(d: &[u8]) -> Vec<String> {
    ["hosts", "passives"].iter().flat_map(|k| get(d, k.as_bytes())).flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect()
}
fn hello() -> Vec<u8> {
    doc(|o| {
        o.i32("hello", 1);
        o.str("$db", "admin");
    })
}
/// The time that is left at least, so that what has come in already is read.
const LEAST: Duration = Duration::from_millis(10);
/// Where threads put answers, and a pipe that wakes who waits for them.
type News = (mpsc::Sender<(String, Res<Vec<u8>>)>, PipeWriter);
/// A member that was asked how it is.
struct Open {
    host: String,
    /// Where its answer comes in, unless a thread waits for that.
    line: Option<Peer>,
    /// False as long as there are too many of these threads.
    sent: bool,
}
/// What a member that may be read from said of itself.
struct Seen {
    host: String,
    primary: bool,
    /// The first of the wanted tag sets that it fits.
    rank: Option<usize>,
    /// The date of the last write it has, in milliseconds.
    wrote: Option<i64>,
}
/// The search for a member to read from. All are asked at once.
pub struct Choice {
    pub set: Arc<Set>,
    want: Want,
    end: Instant,
    open: Vec<Open>,
    asked: Vec<String>,
    /// Who may be read from.
    seen: Vec<Seen>,
    news: Option<(mpsc::Receiver<(String, Res<Vec<u8>>)>, PipeReader, News)>,
}
impl Choice {
    /// The primary, for those who want it before all others.
    fn known(&self) -> Option<String> {
        self.set.first.lock().unwrap().clone().filter(|_| self.want.how == Prefer::PrimaryFirst)
    }
    fn ask(&mut self, hosts: Vec<String>) {
        self.end = Instant::now() + HELLO;
        for host in hosts {
            self.asked.push(host.clone());
            let mut o = Open { host, line: None, sent: false };
            self.put(&mut o);
            self.open.push(o);
        }
    }
    fn put(&mut self, o: &mut Open) {
        o.line = self.set.spare(&o.host).and_then(|mut p| p.send(&hello(), &[], HELLO).is_ok().then_some(p));
        o.sent = o.line.is_some() || self.news().is_some_and(|n| self.set.apart(&o.host, None, self.end, Some(n)));
    }
    fn news(&mut self) -> Option<News> {
        if self.news.is_none() {
            let ((tx, rx), (r, w)) = (mpsc::channel(), std::io::pipe().ok()?);
            self.news = Some((rx, r, (tx, w)));
        }
        let (tx, w) = &self.news.as_ref()?.2;
        Some((tx.clone(), w.try_clone().ok()?))
    }
    fn heard(&mut self, host: String, r: Res<Vec<u8>>) {
        let Ok(d) = r else { return };
        if opt_str(&d, "setName").is_some_and(|n| n != self.set.name) {
            return;
        }
        let first = opt_bool(&d, "isWritablePrimary", false);
        if first && !self.want.tags.is_empty() {
            // one that the tags ask for may be a member that this server was not told of
            let mut hosts = self.set.hosts.lock().unwrap();
            for h in members(&d) {
                if !hosts.contains(&h) {
                    hosts.push(h);
                }
            }
        }
        if self.want.how == Prefer::PrimaryFirst {
            if first && opt_str(&d, "setName").is_some() {
                self.set.leads(&host, &d);
            } else if let Some(p) = opt_str(&d, "primary").filter(|p| !self.asked.iter().any(|h| h == p) && self.set.ill(p) == 0) {
                self.ask(vec![p.into()]); // it may be one that this server was not told of
            }
        }
        if first || opt_bool(&d, "secondary", false) {
            let wrote = get(opt_doc(&d, "lastWrite"), b"lastWriteDate").filter(|e| e.t == DATE).map(|e| rd64(e.v) as i64);
            self.seen.push(Seen { host, primary: first, rank: self.want.rank(opt_doc(&d, "tags")), wrote });
        }
    }
    /// Those that it likes to read from, and those that it takes if there is none of these. Tags choose among secondaries,
    /// and with nearest among all; a secondary that is too far behind the primary, or else the newest one, is out.
    fn fit(&self) -> (Vec<&Seen>, Vec<&Seen>) {
        let primary = || self.seen.iter().filter(|x| x.primary).collect::<Vec<_>>();
        let newest = primary().first().map_or_else(|| self.seen.iter().filter_map(|x| x.wrote).max(), |p| p.wrote);
        let fresh = |x: &Seen| x.primary || self.want.stale == 0 || newest.zip(x.wrote).is_none_or(|(n, w)| n - w <= self.want.stale);
        let tagged = |all: bool| {
            let may = || self.seen.iter().filter(|x| (all || !x.primary) && x.rank.is_some() && fresh(x));
            let best = may().filter_map(|x| x.rank).min();
            may().filter(|x| x.rank == best).collect::<Vec<_>>()
        };
        match self.want.how {
            Prefer::Primary => (primary(), vec![]),
            Prefer::PrimaryFirst => (primary(), tagged(false)),
            Prefer::Secondary => (tagged(false), vec![]),
            Prefer::SecondaryFirst => (tagged(false), primary()),
            Prefer::Any => (tagged(true), vec![]),
        }
    }
    /// Is there one that no answer still to come would put aside? (The primary says how old is too old.)
    fn found(&self) -> bool {
        let top = |x: &&Seen| self.want.how == Prefer::PrimaryFirst || x.rank == Some(0) && (self.want.stale == 0 || self.seen.iter().any(|p| p.primary));
        self.fit().0.first().is_some_and(top)
    }
    /// Waits until everybody has answered, or for as long as it makes sense.
    fn wait(&mut self, last: bool) -> Res<()> {
        let mut since = None;
        while !self.open.is_empty() {
            let now = Instant::now();
            let found = self.found();
            if found && self.want.how == Prefer::PrimaryFirst {
                self.open.clear();
                break;
            }
            let until = if found { self.end.min(*since.get_or_insert(now) + GRACE) } else { self.end };
            // what others found out meanwhile is as good
            if !last {
                let ill = self.set.ill.lock().unwrap();
                self.open.retain(|o| !o.sent || ill.get(&o.host).is_none_or(|x| x.failed.is_none()));
            }
            let fds = self.open.iter().map(|o| o.line.as_ref().map_or(-1, |p| p.fd())).chain(self.news.as_ref().map(|n| n.1.as_raw_fd()));
            let mut fds: Vec<libc::pollfd> = fds.map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
            let most = if self.open.iter().any(|o| !o.sent) { 5 } else { 50 };
            let left = until.saturating_duration_since(now).as_micros().div_ceil(1000).min(most) as i32;
            // SAFETY: `fds` lives through the call, which is told its length. A negative descriptor is passed over.
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, left) };
            let rung = fds.get(self.open.len()).is_some_and(|f| f.revents != 0);
            for i in (0..self.open.len()).rev().filter(|i| fds[*i].revents != 0) {
                let o = self.open.swap_remove(i);
                let r = self.set.hear(&o.host, o.line.unwrap(), self.end);
                self.set.answered(&o.host, r.is_ok());
                self.heard(o.host, r);
            }
            if let Some((rx, bell, _)) = &mut self.news {
                if rung {
                    let _ = bell.read(&mut [0; 64]);
                }
                for (h, r) in rx.try_iter().collect::<Vec<_>>() {
                    if let Some(i) = self.open.iter().position(|o| o.host == h) {
                        self.open.swap_remove(i);
                        self.heard(h, r);
                    }
                }
            }
            for mut o in std::mem::take(&mut self.open) {
                if !o.sent {
                    self.put(&mut o);
                }
                self.open.push(o);
            }
            if !going() {
                work::look()?;
                break;
            }
            if left == 0 {
                for o in std::mem::take(&mut self.open).into_iter().filter(|o| o.sent) {
                    if until == self.end {
                        self.set.answered(&o.host, false);
                    } else {
                        if o.line.is_some() && self.set.ill(&o.host) == 0 {
                            self.set.apart(&o.host, o.line, self.end, None);
                        }
                        self.set.ill.lock().unwrap().get_mut(&o.host).into_iter().for_each(|x| x.slow = x.asking > 0);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn member(mut self, until: Instant) -> Res<String> {
        if self.want.how == Prefer::Primary {
            return self.set.primary(until);
        }
        loop {
            if let Some(h) = self.known() {
                return Ok(h);
            }
            // who is slow is asked before a read takes what it likes less, who failed only before it would fail
            for level in 0..3 {
                if level > 0 {
                    self.ask(self.set.hosts().into_iter().filter(|h| !self.asked.contains(h) && self.set.ill(h) <= level).collect());
                }
                self.wait(level == 2)?;
                let (mut may, other) = self.fit();
                if may.is_empty() && level > 0 {
                    may = other;
                }
                if !may.is_empty() {
                    may.sort_by(|a, b| a.host.cmp(&b.host));
                    return Ok(may[self.set.turn.fetch_add(1, Relaxed) % may.len()].host.clone());
                }
            }
            work::look()?;
            if Instant::now() >= until || crate::stopped() {
                return self.set.nobody(self.want.how, &self.want.tags);
            }
            std::thread::sleep(Duration::from_millis(50));
            self = self.set.choose(self.want);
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn batches() {
        let answer = |name: &str| {
            let item = doc(|o| o.i32("x", 1));
            let list = doc(|o| o.doc("0", &item));
            (doc(|o| o.doc("cursor", &doc(|c| c.raw(ARRAY, name.as_bytes(), &list)))), item)
        };
        for name in ["firstBatch", "nextBatch"] {
            let (a, item) = answer(name);
            assert_eq!(batch(&a).collect::<Vec<_>>(), [&item[..]]);
        }
        assert_eq!(batch(&doc(|o| o.i32("ok", 1))).count(), 0);
    }
}

//! Replica sets: who the members are, which state this one is in, and the commands about it.
use crate::lock::Mutex;
use crate::bson::*;
use crate::cmd::{Cx, Server};
use crate::config::{Config, INCOMPATIBLE, INVALID};
use crate::err::*;
use crate::exec::now_ms;
use crate::log::{NOTE, Snap, Stamp};
use crate::member::{Other, order, random_ms};
use crate::oplog;
use crate::own::own;
use crate::peer::{Peer, UNREACHABLE};
use crate::session::{Concern, W};
use crate::store::Db;
use std::io;
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, MutexGuard};
use std::time::{Duration, Instant};

/// Was this database opened as one of a member of a replica set?
pub fn in_a_set() -> bool {
    own().in_a_set.load(Relaxed)
}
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
    pub fn from(n: i64) -> Role {
        use Role::*;
        [Startup, Primary, Secondary, Recovering, Startup2, Arbiter, Down, Rollback, Removed].into_iter().find(|r| *r as i64 == n).unwrap_or(Unknown)
    }
    /// Does a member in this state have the whole of the set's data, up to some point?
    pub fn whole(self) -> bool {
        matches!(self, Role::Primary | Role::Secondary | Role::Recovering | Role::Rollback)
    }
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
pub struct Kept {
    pub config: Option<Config>,
    pub term: i64,
    /// The member voted for in that term.
    pub vote: Option<i64>,
    /// Counts rollbacks.
    rollbacks: i64,
    /// Everything newer than this optime has to go at the next start.
    pub cut: Option<u64>,
    /// The first copy has yet to begin (1), or is not finished (2): the data here is to go.
    pub copying: i64,
    /// Where the first copy ended, until a majority has everything up to there. The documents were copied as they were at
    /// some time before that, so this member can't go back to an earlier place.
    pub copied: Option<u64>,
    /// It has been primary since then, so what it has may be nowhere else.
    pub led: bool,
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
        if b.len() < 13 || hash_bytes(7, &b[8..]) != rd64(&b) || validate(&b[8..]).is_err() {
            return Err(io::Error::other("replset: the file is damaged"));
        }
        let d = &b[8..];
        let config = match get(d, b"config") {
            Some(c) => Some(Config::parse(c.v).map_err(|e| io::Error::other(format!("replset: {}", e.msg)))?),
            None => None,
        };
        Ok(Kept { config, term: opt_int(d, "term", 0), vote: get(d, b"vote").and_then(|v| v.as_i64()), rollbacks: opt_int(d, "rollbacks", 1), cut: get(d, b"cut").and_then(|v| v.as_i64()).map(|c| c as u64), size: get(d, b"size").and_then(|v| v.as_i64()), hours: get(d, b"hours").map(|v| v.as_f64()), copying: opt_int(d, "copying", 0), copied: get(d, b"copied").and_then(|v| v.as_i64()).map(|c| c as u64), led: opt_bool(d, "led", false) })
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
            if self.copying != 0 {
                o.i64("copying", self.copying);
            }
            if let Some(c) = self.copied {
                o.i64("copied", c as i64);
                o.bool("led", self.led);
            }
            self.size.iter().for_each(|&n| o.i64("size", n));
            self.hours.iter().for_each(|&h| o.f64("hours", h));
        });
        crate::store::write_whole(path, &[&hash_bytes(7, &d).to_le_bytes(), &d])
    }
}
pub struct State {
    pub kept: Kept,
    /// This member's place in the configuration.
    pub me: Option<usize>,
    pub role: Role,
    /// Place of the member known to be primary.
    pub primary: Option<usize>,
    /// When this member became primary: the optime and the time.
    pub elected: Option<(u64, i64)>,
    /// Does not stand for election before that.
    pub frozen: Option<Instant>,
    pub maintenance: i32,
    /// What is known of the members, by their places. This one has an entry too, which says nothing.
    pub others: Vec<Other>,
    /// The last sign of life from a primary, and how long this member does without one before it stands for election.
    pub heard: Instant,
    pub patience: Duration,
    /// The set was started here, by this very process.
    pub starter: bool,
    /// A newer configuration, from another member.
    pub offer: Option<Config>,
    /// Host of the member it copies from, and of the one that replSetSyncFrom has named.
    pub source: Option<String>,
    pub asked: Option<String>,
    /// Members that have a thread for heartbeats. `beat` changes when all are to go out at once, `tell` when there is progress to report.
    pub beats: Vec<(i64, String)>,
    pub beat: u64,
    pub tell: u64,
    /// This member is primary, but fetches what another one still has before it takes writes.
    pub catching: Option<Catching>,
    /// When it may take over from a primary of lower priority.
    takeover: Option<Instant>,
}
pub struct Catching {
    pub from: usize,
    pub to: Stamp,
    pub until: Option<Instant>,
}
pub struct Repl {
    pub name: String,
    path: PathBuf,
    /// Tells this process from others, and from itself before a restart.
    pub process: [u8; 12],
    st: Mutex<State>,
    pub news: Condvar,
    pub beats: Condvar,
    pub told: Condvar,
    /// Changes when the member to copy from may be another one.
    pub moves: AtomicU64,
    /// There are other members.
    several: AtomicBool,
    /// Transactions are to be ended, now that this member is no longer primary.
    purge: AtomicBool,
    /// It became primary, and may have to clear away what others left.
    sweep: AtomicBool,
    /// Keeps readable what a majority has.
    pub base: Mutex<Option<Snap>>,
    /// Where members that copy from this one will go on.
    pub marks: Mutex<HashMap<i64, crate::pull::Mark>>,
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
        own().in_a_set.store(true, Relaxed);
        crate::log::readable(Path::new(dir))?; // before make_way()
        let path = Path::new(dir).join("replset");
        let kept = Kept::read(&path)?;
        if let Some(c) = kept.config.as_ref().filter(|c| c.name != name) {
            return Err(io::Error::other(format!("this data belongs to the replica set '{}', not '{name}'", c.name)));
        }
        if kept.copying != 0 {
            crate::pull::make_way(Path::new(dir), kept.copying)?;
        }
        let cut = kept.cut;
        // from the start: what is on this disk alone says nothing about a majority
        let several = kept.config.as_ref().is_some_and(|c| c.members.len() > 1);
        let st = State {
            kept,
            me: None,
            role: Role::Startup,
            primary: None,
            elected: None,
            frozen: None,
            maintenance: 0,
            others: vec![],
            heard: Instant::now(),
            patience: Duration::from_secs(10),
            starter: false,
            offer: None,
            source: None,
            asked: None,
            beats: vec![],
            beat: 0,
            tell: 0,
            catching: None,
            takeover: None,
        };
        let r = Repl {
            name: name.into(),
            path,
            process: random_bytes(),
            st: Mutex::new(st),
            news: Condvar::new(),
            beats: Condvar::new(),
            told: Condvar::new(),
            moves: AtomicU64::new(0),
            several: AtomicBool::new(several),
            purge: AtomicBool::new(false),
            sweep: AtomicBool::new(false),
            base: Mutex::default(),
            marks: Mutex::default(),
            counter: AtomicU64::new(0),
        };
        Ok((r, cut))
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
    pub fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap()
    }
    /// Something hello shows has changed.
    pub fn changed(&self, srv: &Server) {
        self.counter.fetch_add(1, AcqRel);
        self.news.notify_all();
        srv.turned();
    }
    /// Changes what is kept: on disk first, then in memory. When it cannot be written nothing changes.
    pub fn update(&self, st: &mut State, change: impl FnOnce(&mut Kept)) -> Res<()> {
        let mut next = st.kept.clone();
        change(&mut next);
        self.keep(&next)?;
        st.kept = next;
        Ok(())
    }
    pub fn keep(&self, k: &Kept) -> Res<()> {
        k.write(&self.path).map_err(|e| e.into())
    }
    /// Are there other members?
    pub fn several(&self) -> bool {
        self.several.load(Acquire)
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
    /// Is what is in a directory half of a first copy from another member?
    pub fn half(dir: &Path) -> io::Result<bool> {
        Ok(Kept::read(&dir.join("replset"))?.copying != 0)
    }
    /// Writes what data that leaves its set takes along: the size of its oplog, and the term, as later records must not have an
    /// earlier one. It knows no other members, so replSetInitiate can make it the first member of a new set.
    pub fn alone_from_here(from: &Path, to: &Path, term: u32) -> io::Result<()> {
        let k = Kept::read(&from.join("replset"))?;
        Kept { config: None, term: k.term.max(term as i64), vote: None, cut: None, copying: 0, copied: None, led: false, ..k }.write(&to.join("replset"))
    }
    /// The optime behind which everything has to go when the data in a directory is opened.
    pub fn to_cut(dir: &Path) -> io::Result<Option<u64>> {
        Ok(Kept::read(&dir.join("replset"))?.cut)
    }
    /// The name of the replica set that the data in a directory belongs to.
    pub fn known(dir: &str) -> io::Result<Option<String>> {
        crate::log::readable(Path::new(dir))?;
        Ok(Kept::read(&Path::new(dir).join("replset"))?.config.map(|c| c.name))
    }
    /// For a database inside an application: makes it the primary of a set in which it is alone, which needs no thread that
    /// looks after it. A server that is started with the same name and MongoDB's port can go on with the data.
    pub fn alone(&self, srv: &Server) -> Res<()> {
        {
            let mut st = self.lock();
            match st.kept.config.as_ref().map(|c| c.members.len()) {
                None => {
                    let mut c = Config::parse(&oplog::doc(|o| {
                        o.str("_id", &self.name);
                        let m = oplog::doc(|o| {
                            o.i32("_id", 0);
                            o.str("host", "localhost:27017");
                        });
                        o.raw(ARRAY, b"members", &V::array([V::new(DOC, &m)]).b);
                    }))?;
                    (c.term, c.id) = (0, Some(crate::update::new_oid()));
                    self.found(srv, &mut st, c, 0)?;
                }
                Some(1) => self.join(srv, &mut st, Some(0)),
                Some(n) => return err(INVALID, format!("the data belongs to the replica set '{}' of {n} members; only a server can be one of several", self.name)),
            }
        }
        if !self.stand(srv, true, "it is alone") {
            return err(NOT_PRIMARY, format!("the configuration of the replica set '{}' does not let its only member be primary", self.name));
        }
        crate::out::sweep(&srv.db);
        Ok(())
    }
    /// Begins a set that has never been one.
    fn found(&self, srv: &Server, st: &mut State, c: Config, me: usize) -> Res<()> {
        let log = &srv.db.log;
        log.allow(Some(st.kept.term as u32)); // 0, unless the data was restored from an older set
        let p = log.put(NOTE, 0, 0, &oplog::notice("initiating set"));
        log.allow(None);
        p?;
        log.sync(); // a member with a configuration but without a log would wait for a copy of the others' data
        st.starter = true;
        self.adopt(srv, st, c, Some(me))
    }
    /// Runs for as long as the server does: finds this member in the configuration, and holds elections.
    pub fn run(&self, srv: &Arc<Server>) {
        self.commit(srv);
        for (name, f) in [("copy", Repl::follow as fn(&Repl, &Arc<Server>)), ("report", |r, s| r.report(s))] {
            let srv = srv.clone();
            let t = std::thread::Builder::new().name(name.into()).stack_size(8 << 20).spawn(move || {
                let _vital = crate::net::Vital("replication");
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
                _ = std::thread::Builder::new().name("sweep".into()).spawn(move || crate::out::sweep(&srv.db));
            }
            let wait = self.look(srv);
            let st = self.lock();
            drop(self.news.wait_timeout(st, wait).unwrap());
        }
    }
    /// Does whatever is to be done now. Returns how long there will be nothing else, unless there is news.
    fn look(&self, srv: &Arc<Server>) -> Duration {
        let mut st = self.lock();
        if let Some(c) = st.offer.take() {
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
        if st.role == Role::Primary {
            let there = c.members.iter().enumerate().filter(|(i, m)| m.votes > 0 && (*i == me || st.others[*i].up(limit))).count();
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
            return limit / 10;
        }
        if st.role != Role::Secondary || st.maintenance > 0 || !c.members[me].electable() {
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
            st.patience = (limit / 4).min(Duration::from_secs(1)).max(took) + random_ms(random.as_millis() as i64);
        }
        if c.voters() == 1 { Duration::from_secs(1) } else { st.patience.min(Duration::from_millis(if hurry { 50 } else { 200 })) }
    }
    /// Takes over a configuration in which this member has the given place, or none.
    fn adopt(&self, srv: &Server, st: &mut State, c: Config, me: Option<usize>) -> Res<()> {
        let mut next = st.kept.clone();
        next.config = Some(c);
        self.keep(&next)?;
        let was = st.me;
        let host = |st: &State, i: Option<usize>| Some(st.kept.config.as_ref()?.members[i?].host.clone());
        let primary = host(st, st.primary);
        st.kept = next;
        let c = st.kept.config.as_ref().unwrap();
        st.primary = c.members.iter().position(|m| Some(&m.host) == primary.as_ref());
        if let Some(x) = &mut st.catching {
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
    fn join(&self, srv: &Server, st: &mut State, me: Option<usize>) {
        let c = st.kept.config.as_ref().unwrap();
        st.me = me;
        st.role = if c.members[me.unwrap()].arbiter {
            Role::Arbiter
        } else if srv.db.log.last().ts == 0 || st.kept.copying != 0 {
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
        st.hear_primary(); // if there is one, it has some time to say so
        eprintln!("replication: this is {}, state {}", st.others[me.unwrap()].host, st.role.name());
        self.beat_now(st);
        self.changed(srv);
    }
    /// The elected member begins to take writes.
    pub fn reign(&self, srv: &Server, st: &mut State) {
        st.catching = None;
        let term = st.kept.term;
        let mut next = st.kept.clone();
        next.led = true;
        let c = next.config.as_mut().unwrap();
        if c.term != -1 || term == 1 {
            c.term = term;
        }
        let log = &srv.db.log;
        let r = self.keep(&next).and_then(|_| {
            st.kept = next;
            let shard = crate::mesh::part() == crate::mesh::Part::Shard;
            let _still = shard.then(|| srv.db.sessions.promises.copying.lock().unwrap());
            if shard {
                crate::prepare::reopen(srv)?;
            }
            log.allow(Some(term as u32));
            let p = log.put(NOTE, 0, 0, &oplog::notice("new primary"))?;
            if shard {
                srv.db.sessions.promises.reigns(p.ts);
            }
            Ok(p)
        });
        match r {
            Ok(p) => {
                st.elected = Some((p.ts, now_ms()));
                self.moves.fetch_add(1, AcqRel);
                self.sweep.store(true, Release);
                log.ask_sync(log.written());
                eprintln!("replication: primary in term {term}");
                self.beat_now(st);
                self.changed(srv);
            }
            Err(e) => {
                eprintln!("replication: could not become primary: {}", e.msg);
                self.step_down(srv, st);
                st.frozen = Some(Instant::now() + Duration::from_secs(1));
            }
        }
    }
    /// Stops being primary.
    pub fn step_down(&self, srv: &Server, st: &mut State) {
        srv.db.log.allow(None);
        (st.role, st.primary, st.elected, st.catching) = (Role::Secondary, None, None, None);
        st.hear_primary();
        eprintln!("replication: no longer primary");
        self.purge.store(true, Release);
        self.moves.fetch_add(1, AcqRel);
        self.beat_now(st);
        self.changed(srv);
    }
    /// The log reached the disk: works out what is now safe on a majority.
    pub fn commit(&self, srv: &Server) {
        if self.several() {
            let mut st = self.lock();
            self.advance(srv, &st);
            self.tell(&mut st);
            drop(st);
            srv.wrote();
            return;
        }
        let safe = srv.db.log.safe_ts.load(Acquire);
        if srv.db.committed.fetch_max(safe, SeqCst) < safe {
            srv.wrote();
        }
    }
    /// Where the primary is, when this member knows of one.
    pub fn primary_host(&self) -> Option<String> {
        let st = self.lock();
        Some(st.kept.config.as_ref()?.members.get(st.primary?)?.host.clone())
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
    /// How far a write has to get that says nothing about it. With an arbiter among few members a majority may be out of reach.
    pub fn usual(&self) -> Concern {
        let st = self.lock();
        let c = st.kept.config.as_ref();
        let few = c.is_some_and(|c| {
            let arbiters = c.members.iter().filter(|m| m.votes > 0 && m.arbiter).count();
            arbiters > 0 && c.voters() - arbiters <= c.majority()
        });
        Concern { w: if few { W::N(1) } else { W::Mode("majority".into()) }, j: false, most: 0, from: crate::session::IMPLICIT }
    }
    pub fn term(&self) -> i64 {
        self.lock().kept.term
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

pub(crate) fn repl<'a>(cx: &Cx<'a>) -> Res<&'a Arc<Repl>> {
    cx.srv.repl.as_ref().map_or_else(|| err(76, NONE), Ok)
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
        let ask = oplog::doc(|o| {
            o.str("replSetHeartbeat", &self.name);
            o.bool("checkEmpty", true);
            o.str("$db", "admin");
        });
        let mut bad = vec![];
        std::thread::scope(|s| {
            let all: Vec<_> = c.members.iter().enumerate().filter(|(i, _)| *i != me).map(|(_, m)| (m, s.spawn(|| Peer::dial(&m.host, Duration::from_secs(10)).and_then(|mut p| p.call(&ask, Duration::from_secs(10)))))).collect();
            for (m, t) in all {
                match t.join().unwrap() {
                    Ok(d) if opt_int(&d, "v", -2) != -2 => bad.push(format!("{} failed with {} is already initialized", m.host, m.host)),
                    Ok(d) if opt_bool(&d, "data", false) => bad.push(format!("{} failed with '{}' has data already, cannot initiate set.", m.host, m.host)),
                    Ok(_) => {}
                    Err(e) => bad.push(format!("{} failed with {}", m.host, e.msg)),
                }
            }
        });
        if bad.is_empty() { Ok(()) } else { err(74, format!("replSetInitiate quorum check failed because not all proposed set members responded affirmatively: {}", bad.join(", "))) }
    }
    /// Is the configuration in force, and everything written before it, on a majority?
    fn spread(&self, st: &State) -> bool {
        let Some(c) = &st.kept.config else { return true };
        let n = c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| m.votes > 0 && (Some(*i) == st.me || x.config == (c.version, c.term))).count();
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
            crate::work::look()?;
            st = self.lock();
        }
        Ok(true)
    }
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
    r.quorum(&c, me)?;
    let mut st = r.lock();
    if st.kept.config.is_some() {
        return err(23, "already initialized");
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
    o.doc("config", &c.to_doc());
    if opt_bool(cx.body, "commitmentStatus", false) {
        o.bool("commitmentStatus", true);
    }
    Ok(())
}
pub fn reconfig(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let r = repl(cx)?;
    let force = opt_bool(cx.body, "force", false);
    if !force && r.primary() && !r.wait_for(cx, |st| r.spread(st))? {
        return err(308, "Cannot run replSetReconfig because the current config is not majority committed.");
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
    let Some(me) = r.find_me(cx.srv, &c) else {
        return err(74, format!("No host described in new configuration with {{version: {}, term: {}}} for replica set {} maps to this node", c.version, c.term, c.name));
    };
    let mut st = r.lock();
    if st.kept.config.as_ref() != Some(&old) || st.kept.term != term {
        return err(109, "Cannot run replSetReconfig because the node is currently updating its configuration");
    }
    let version = c.version;
    let able = c.members[me].electable();
    r.adopt(cx.srv, &mut st, c, Some(me))?;
    if st.role == Role::Primary {
        let d = oplog::doc(|o| {
            o.str("msg", "Reconfig set");
            o.int("version", version);
        });
        cx.srv.db.log.put(NOTE, 0, 0, &oplog::noop(&d))?;
        cx.lsn = cx.srv.db.log.written();
        if !able {
            r.step_down(cx.srv, &mut st);
        }
    }
    drop(st);
    if !force && !r.wait_for(cx, |st| r.spread(st))? {
        return err(50, "Reconfig finished but failed to propagate to a majority");
    }
    Ok(())
}
/// appendOplogNote: a record that changes nothing, so that time goes on.
pub fn note(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let wrong = |k: &str, e: &El, want: &str| err(TYPE, format!("\"{k}\" had the wrong type. Expected {want}, found {}", crate::bson::type_name(e.t)));
    let most = match get(cx.body, b"maxClusterTime") {
        Some(e) if e.t != TS => return wrong("maxClusterTime", &e, "timestamp"),
        e => e.map(|e| u64::from_le_bytes(e.v.try_into().unwrap())),
    };
    let data = match get(cx.body, b"data") {
        Some(e) if e.t == DOC => e.v,
        Some(e) => return wrong("data", &e, "object"),
        None => return err(4, "Missing expected field \"data\""),
    };
    if cx.db != "admin" {
        return err(UNAUTHORIZED, "appendOplogNote may only be run against the admin database.");
    }
    let log = &cx.srv.db.log;
    if !log.replicated() {
        return err(76, "Must have replication set up to run \"appendOplogNote\"");
    }
    if let Some(m) = most.filter(|m| log.last().ts >= *m) {
        return err(209, format!("Requested maxClusterTime {{ ts: Timestamp({}, {}) }} is less or equal to the last primary OpTime: {{ ts: Timestamp({}, {}) }}", m >> 32, m as u32, log.last().ts >> 32, log.last().ts as u32));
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
    o.int("writableVotingMembersCount", c.members.iter().filter(|m| m.votes > 0 && !m.arbiter).count() as i64);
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
        let (state, up) = if own { (role, true) } else if x.up(st.timeout()) { (x.role, true) } else { (Role::Down, false) };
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
fn hand_over(st: MutexGuard<State>, to: Option<usize>) {
    let Some(host) = to.map(|i| st.others[i].host.clone()) else { return };
    drop(st);
    let ask = oplog::doc(|o| {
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
        None => if force { 0 } else { 10 },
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
        // close behind: hold the writes back for a moment, and it will be level
        if r.follower(cx.srv, &st, 2).is_some() {
            let term = st.kept.term;
            cx.srv.db.log.allow(None);
            let brief = Instant::now() + Duration::from_millis(500);
            while st.kept.term == term && st.role == Role::Primary && r.follower(cx.srv, &st, 0).is_none() && Instant::now() < brief {
                st = r.told.wait_timeout(st, Duration::from_millis(5)).unwrap().0;
            }
            if st.role != Role::Primary || st.kept.term != term {
                return err(STEPPED_DOWN, "While waiting for secondaries to catch up before stepping down, this node decided to step down for other reasons");
            }
            if let Some(i) = r.follower(cx.srv, &st, 0) {
                break Some(i);
            }
            cx.srv.db.log.allow(Some(term as u32));
        }
        if Instant::now() >= end {
            if force {
                break None;
            }
            return err(262, "No electable secondaries caught up as of the end of the catch-up period. Please use the replSetStepDown command with the argument {force: true} to force node to step down.");
        }
        st = r.told.wait_timeout(st, Duration::from_millis(50)).unwrap().0;
        if st.role != Role::Primary {
            return err(STEPPED_DOWN, "While waiting for secondaries to catch up before stepping down, this node decided to step down for other reasons");
        }
        drop(st);
        crate::work::look()?;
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
    if st.role != Role::Secondary || st.maintenance > 0 {
        return err(125, "Election failed.");
    }
    st.frozen = None;
    drop(st);
    if !r.stand(cx.srv, !opt_bool(cx.body, "skipDryRun", false), "it was asked to") {
        return err(125, "Election failed.");
    }
    // done when it takes writes
    if !r.wait_for(cx, |st| st.role != Role::Primary || st.catching.is_none())? || !cx.srv.db.log.can_write() {
        return err(125, "Election failed.");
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
        (false, _) if st.maintenance == 0 => return err(96, "already out of maintenance mode"),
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
        return err(9, "Cannot parse HostAndPort from empty string");
    }
    if st.role == Role::Primary {
        return err(NOT_SECONDARY, "primaries don't sync");
    }
    let host = crate::config::host_port(host).map_or(host.to_string(), |(h, p)| format!("{h}:{p}"));
    match c.members.iter().position(|m| m.host == host) {
        None => err(74, format!("Could not find member \"{host}\" in replica set")),
        i if i == st.me => err(72, "I cannot sync from myself"),
        Some(i) if c.members[i].arbiter => err(72, format!("Cannot sync from \"{host}\" because it is an arbiter")),
        Some(i) if !st.others[i].up(st.timeout()) => err(UNREACHABLE, format!("I cannot reach the requested member: {host}")),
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
        return err(20, "The node is not in catch-up mode.");
    }
    r.reign(cx.srv, &mut st);
    Ok(())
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
    if let Some(s) = size.filter(|s| s.as_f64().is_nan() || s.as_f64() < 990.0) {
        return bad(format!("BSON field 'size' value must be >= 990, actual value '{}'", crate::expr::json(&s)));
    }
    // megabytes, so 1 PB as in MongoDB; far more would be no bytes at all once shifted into them
    const MOST: i64 = 1 << 30;
    if let Some(s) = size.filter(|s| s.as_f64() > MOST as f64) {
        return bad(format!("BSON field 'size' value must be <= {MOST}, actual value '{}'", crate::expr::json(&s)));
    }
    if let Some(h) = hours.filter(|h| h.as_f64() < 0.0) {
        return bad(format!("BSON field 'minRetentionHours' value must be >= 0, actual value '{}'", crate::expr::json(&h)));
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

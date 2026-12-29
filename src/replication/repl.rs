//! Replica sets: who the members are, which state this one is in, and the commands about it.
use crate::base::clock::now_ms;
use crate::base::cluster_part::part;
use crate::base::err::*;
use crate::base::lock::Mutex;
use crate::base::own::own;
use crate::commands::cmd::{Cx, Server};
use crate::commands::session::{Concern, W};
use crate::network::peer::Peer;
use crate::replication::config::Config;
use crate::replication::member::{Other, order, random_ms};
use crate::storage::log::{NOTE, Snap, Stamp};
use crate::storage::oplog;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, MutexGuard, OnceLock};
use std::time::{Duration, Instant};
mod commands;
pub use commands::*;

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
        let Some(d) = crate::storage::store::sealed(&b) else { return Err(io::Error::other("replset: the file is damaged")) };
        let config = match get(d, b"config") {
            Some(c) => Some(Config::stored(c.v).map_err(|e| io::Error::other(format!("replset: {}", e.msg)))?),
            None => None,
        };
        Ok(Kept {
            config,
            term: opt_int(d, "term", 0),
            vote: get(d, b"vote").and_then(|v| v.as_i64()),
            rollbacks: opt_int(d, "rollbacks", 1),
            cut: get(d, b"cut").and_then(|v| v.as_i64()).map(|c| c as u64),
            size: get(d, b"size").and_then(|v| v.as_i64()),
            hours: get(d, b"hours").map(|v| v.as_f64()),
            copying: opt_int(d, "copying", 0),
            copied: get(d, b"copied").and_then(|v| v.as_i64()).map(|c| c as u64),
            led: opt_bool(d, "led", false),
        })
    }
    /// Sets how much of the oplog the database keeps.
    fn limit(&self, db: &Db) {
        self.size.iter().for_each(|&n| db.oplog.store((n as u64) << 20, Release));
        self.hours.iter().for_each(|&h| db.hours.store((h * 3600.0) as u64, Release));
    }
    fn write(&self, path: &Path) -> io::Result<()> {
        let d = doc(|o| {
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
        crate::storage::store::write_doc(path, &d)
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
    /// When the disk last did not answer for longer than the set does without a primary. None: it is well, and has been for a while.
    pub stuck: Option<Instant>,
    /// Members whose log no longer goes back to where this one is, and whether this one has records that no other has.
    pub gone: Vec<String>,
    pub apart: bool,
    /// The primary's machine answers, but no server does there: it has ended, and nobody need wait for a sign of life.
    pub fled: bool,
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
    /// It has said that there is no room to copy everything.
    told: bool,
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
    /// They could go on without this one, as far as is known.
    spare: AtomicBool,
    /// The election timeout in milliseconds.
    limit: AtomicU64,
    /// Since when what is kept is being written, by log::millis(). 0: it is not.
    keeping: AtomicU64,
    /// Transactions are to be ended, now that this member is no longer primary.
    purge: AtomicBool,
    /// It became primary, and may have to clear away what others left.
    sweep: AtomicBool,
    /// Keeps readable what a majority has.
    pub base: Mutex<Option<Snap>>,
    /// Where members that copy from this one will go on.
    pub marks: Mutex<HashMap<i64, crate::replication::pull::Mark>>,
    /// Counts the changes of what hello shows.
    pub counter: AtomicU64,
    /// Takes up what the primary before this one has promised to other shards. Only the start of a shard sets it, see `take_up_with`.
    reopen: OnceLock<fn(&Server) -> Res<()>>,
}
pub const NONE: &str = "not running with --replSet";
fn none<T>() -> Res<T> {
    err(NOT_YET_INITIALIZED, "no replset config has been received")
}
/// Tells the operator. On a thread of its own: the log may be on the disk that does not answer.
fn say(msg: String) {
    std::thread::spawn(move || crate::base::report::say('W', "REPL", &msg));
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
        crate::storage::log::readable(Path::new(dir))?; // before make_way()
        let path = Path::new(dir).join("replset");
        let kept = Kept::read(&path)?;
        kept.config.iter().try_for_each(|c| c.fits(part())).map_err(|e| io::Error::other(format!("replset: {}", e.msg)))?;
        if let Some(c) = kept.config.as_ref().filter(|c| c.name != name) {
            return Err(io::Error::other(format!("this data belongs to the replica set '{}', not '{name}'", c.name)));
        }
        if kept.copying != 0 {
            crate::replication::pull::make_way(Path::new(dir), kept.copying)?;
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
            stuck: None,
            gone: vec![],
            apart: false,
            fled: false,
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
            told: false,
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
            spare: AtomicBool::new(false),
            limit: AtomicU64::new(0),
            keeping: AtomicU64::new(0),
            purge: AtomicBool::new(false),
            sweep: AtomicBool::new(false),
            base: Mutex::default(),
            marks: Mutex::default(),
            counter: AtomicU64::new(0),
            reopen: OnceLock::new(),
        };
        Ok((r, cut))
    }
    /// For a shard: what it does as the new primary, before anybody can write.
    pub fn take_up_with(&self, reopen: fn(&Server) -> Res<()>) {
        _ = self.reopen.set(reopen);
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
        if st.stuck.is_some() {
            return err(NOT_READY, "this member's disk does not answer"); // whoever asks for the state would wait as well
        }
        let mut next = st.kept.clone();
        change(&mut next);
        self.keep(&next)?;
        st.kept = next;
        Ok(())
    }
    pub fn keep(&self, k: &Kept) -> Res<()> {
        self.keeping.store(crate::storage::log::millis(), Relaxed);
        let r = k.write(&self.path);
        self.keeping.store(0, Relaxed);
        r.map_err(|e| e.into())
    }
    /// Ends the server if its disk hangs while a lock is held that everything here needs, as then it can neither hand over nor answer
    /// anybody. The others see at once that it has ended. Takes no lock itself.
    fn watch(&self, srv: &Server) {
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
    /// Are there other members?
    pub fn several(&self) -> bool {
        self.several.load(Acquire)
    }
    /// Which member of a configuration is this process? Asks each of them.
    fn find_me(&self, srv: &Server, c: &Config) -> Option<usize> {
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
        crate::storage::log::readable(Path::new(dir))?;
        Ok(Kept::read(&Path::new(dir).join("replset"))?.config.map(|c| c.name))
    }
    /// For a database inside an application: makes it the primary of a set in which it is alone, which needs no thread that
    /// looks after it. A server that is started with the same name and MongoDB's port can go on with the data.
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
        crate::pipeline::out::sweep(&srv.db);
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
        for (name, f) in [("copy", Repl::follow as fn(&Repl, &Arc<Server>)), ("report", |r, s| r.report(s)), ("watch", |r, s| r.watch(s))] {
            let srv = srv.clone();
            let t = std::thread::Builder::new().name(name.into()).stack_size(8 << 20).spawn(move || {
                let _vital = crate::network::net::Vital("replication");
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
                _ = std::thread::Builder::new().name("sweep".into()).spawn(move || crate::pipeline::out::sweep(&srv.db));
            }
            let wait = self.look(srv);
            let st = self.lock();
            drop(self.news.wait_timeout(st, wait).unwrap());
        }
    }
    /// Does whatever is to be done now. Returns how long there will be nothing else, unless there is news.
    fn look(&self, srv: &Arc<Server>) -> Duration {
        let mut st = self.lock();
        // (it goes to the disk while others wait for the state)
        let well = st.stuck.is_none();
        if let Some(c) = st.offer.take_if(|_| well) {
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
        srv.db.wait_for(c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| *i != me && !m.arbiter && x.applied.ts > 0).map(|(_, (_, x))| x.applied.ts).collect());
        self.limit.store(limit.as_millis() as u64, Relaxed);
        self.spare.store(c.members.iter().zip(&st.others).enumerate().filter(|(i, (m, x))| *i != me && m.vote() && x.up(limit)).count() >= c.majority(), Relaxed);
        self.see_disk(srv, &mut st, limit);
        st = match self.recover(srv, st) {
            Ok(st) => st,
            Err(wait) => return wait,
        };
        if st.role == Role::Primary {
            let there = c.members.iter().enumerate().filter(|(i, m)| m.vote() && (*i == me || st.others[*i].up(limit))).count();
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
            self.take_in(srv, &mut st);
            return limit / 10;
        }
        if st.role != Role::Secondary || st.resting() || !c.members[me].electable() {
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
        let fled = st.fled;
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
            st.patience = if fled { Duration::from_millis(100) + random_ms(200) } else { (limit / 4).min(Duration::from_secs(1)).max(took) + random_ms(random.as_millis() as i64) };
        }
        if c.voters() == 1 { Duration::from_secs(1) } else { st.patience.min(Duration::from_millis(if hurry { 50 } else { 200 })) }
    }
    /// Notes whether the disk answers. A member whose disk does not is no good for reads or as primary, though it still talks to others.
    fn see_disk(&self, srv: &Server, st: &mut State, limit: Duration) {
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
    fn recover<'a>(&'a self, srv: &Arc<Server>, mut st: MutexGuard<'a, State>) -> Result<MutexGuard<'a, State>, Duration> {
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
    fn anew(&self, srv: &Server, st: &mut State, keep: bool, why: &str) {
        let keep = keep || st.kept.led;
        if keep && !srv.db.log.fits_twice() {
            if !st.told {
                say(format!("{why}, so this server has to copy everything from the others. It would keep its old files, but the disk has no room for both: empty its folder and start it again"));
                st.told = true;
            }
            return;
        }
        match self.update(st, |k| (k.copying, k.copied, k.cut) = (if keep { 1 } else { 2 }, None, None)) {
            Ok(()) => crate::replication::pull::start_over(srv, &format!("{why}, so this server copies everything from the others")),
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
                return match r.and_then(|_| Ok(crate::replication::pull::make_way(dir, 1)?)) {
                    Ok(()) => crate::replication::pull::again(&format!("{} is primary, so this server copies the data from the set", m.host)),
                    Err(e) => format!("its files could not be moved aside: {}", e.msg),
                };
            }
            if Instant::now() > end || crate::base::stop::stopped() {
                return "no primary was found to copy the data from".into();
            }
            std::thread::sleep(Duration::from_millis(500));
        }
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
            let reopen = self.reopen.get();
            let _still = reopen.map(|_| srv.db.sessions.promises.copying.lock().unwrap());
            reopen.map_or(Ok(()), |f| f(srv))?;
            log.allow(Some(term as u32));
            let p = log.put(NOTE, 0, 0, &oplog::notice("new primary"))?;
            if reopen.is_some() {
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
            let arbiters = c.members.iter().filter(|m| m.vote() && m.arbiter).count();
            arbiters > 0 && c.voters() - arbiters <= c.majority()
        });
        Concern { w: if few { W::N(1) } else { W::Mode("majority".into()) }, j: false, most: 0, from: crate::commands::session::IMPLICIT }
    }
    pub fn term(&self) -> i64 {
        self.lock().kept.term
    }
    /// Could a write ever reach as many members as this asks for?
    pub fn can_meet(&self, w: &W) -> Res<()> {
        let st = self.lock();
        let Some(c) = &st.kept.config else { return Ok(()) };
        let data = c.members.iter().filter(|m| !m.arbiter);
        let short = || err(UNSATISFIABLE_WRITE_CONCERN, "Not enough data-bearing nodes");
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
            W::Mode(m) => err(UNKNOWN_REPL_WRITE_CONCERN, format!("No write concern mode named '{m}' found in replica set configuration")),
            W::Tags(t) => {
                if let Some((k, _)) = t.iter().find(|t| values(&t.0) == 0) {
                    return err(NO_SUCH_KEY, format!("No replica set tag key {k} in config"));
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
        o.bool("secondary", st.role == Role::Secondary && st.stuck.is_none() || st.role == Role::Primary && !writable);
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
        "insert"
        | "update"
        | "delete"
        | "findAndModify"
        | "findandmodify"
        | "bulkWrite"
        | "create"
        | "drop"
        | "dropDatabase"
        | "createIndexes"
        | "dropIndexes"
        | "deleteIndexes"
        | "collMod"
        | "renameCollection"
        | "convertToCapped"
        | "cloneCollectionAsCapped"
        | "applyOps"
        | "commitTransaction"
        | "abortTransaction"
        | "setDefaultRWConcern"
        | "setFeatureCompatibilityVersion"
        | "createUser"
        | "updateUser"
        | "dropUser"
        | "dropAllUsersFromDatabase"
        | "grantRolesToUser"
        | "revokeRolesFromUser"
        | "createRole"
        | "updateRole"
        | "dropRole"
        | "dropAllRolesFromDatabase"
        | "grantPrivilegesToRole"
        | "revokePrivilegesFromRole"
        | "grantRolesToRole"
        | "revokeRolesFromRole" => Access::Write,
        "find"
        | "aggregate"
        | "count"
        | "distinct"
        | "mapReduce"
        | "listCollections"
        | "listIndexes"
        | "listDatabases"
        | "collStats"
        | "collstats"
        | "dbStats"
        | "dbstats"
        | "dataSize"
        | "explain"
        | "usersInfo"
        | "rolesInfo"
        | "validate"
        | "dbHash"
        | "dbhash"
        | "planCacheListFilters" => Access::Read,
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
    if st.resting() && st.role != Role::Primary {
        return err(NOT_READY, "node is recovering");
    }
    match st.role {
        Role::Secondary | Role::Primary if mode.is_some_and(|m| m != "primary") => Ok(()),
        Role::Secondary | Role::Primary => err(NOT_PRIMARY_NO_SECONDARY_OK, "not primary and secondaryOk=false"),
        _ => err(NOT_READY, "node is not in primary or recovering state"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The bytes of the file are a stored format: a checksum, then the document.
    #[test]
    fn the_replset_file_is_the_document_behind_its_checksum() {
        let dir = std::env::temp_dir().join(format!("replset-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("replset");
        let kept = Kept { term: 3, vote: Some(1), rollbacks: 2, cut: Some(7), size: Some(990), ..Default::default() };
        kept.write(&path).unwrap();
        let d = doc(|o| {
            for (k, v) in [("term", 3), ("vote", 1), ("rollbacks", 2), ("cut", 7), ("size", 990)] {
                o.i64(k, v);
            }
        });
        let by_hand = [&hash_bytes(7, &d).to_le_bytes()[..], &d].concat();
        assert_eq!(std::fs::read(&path).unwrap(), by_hand);
        let back = Kept::read(&path).unwrap();
        assert_eq!((back.term, back.vote, back.rollbacks, back.cut, back.size), (3, Some(1), 2, Some(7), Some(990)));
        std::fs::write(&path, &by_hand[..by_hand.len() - 1]).unwrap();
        assert!(Kept::read(&path).is_err_and(|e| e.to_string() == "replset: the file is damaged"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

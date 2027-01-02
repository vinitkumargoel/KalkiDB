//! A running server: its data, the set and the cluster it belongs to, its clients, and the commands and cursors they have open.
use crate::commands::admin::profile::Profiles;
use crate::base::{fail, report, waits, work};
use crate::base::events::{self, Event};
use crate::base::lock::Mutex;
use crate::commands::{params, proof, state};
use crate::commands::cmd::cursors::Cur;
use crate::commands::saving::Saving;
use crate::commands::status::{Counters, Stats};
use crate::engine::exec::{self, Run};
use crate::network::news::Book;
use crate::network::tls::Tls;
use crate::pipeline::env::Env;
use crate::replication::repl::Repl;
use crate::pipeline::elsewhere::Elsewhere;
use crate::sharding::mesh::Mesh;
use crate::storage::store::Db;
use crate::types::bson::*;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
/// A command running on a pool thread, for currentOp and killOp.
pub struct OpInfo {
    pub id: i64,
    pub conn: i64,
    pub who: Arc<Who>,
    pub users: Vec<(String, String)>,
    pub start: Instant,
    pub kind: &'static str,
    pub ns: String,
    pub command: Vec<u8>,
    pub killed: Arc<AtomicBool>,
    /// Is that so because its cursor was?
    pub cursor_killed: AtomicBool,
    /// What it waits for now.
    pub waits: Arc<waits::Now>,
    /// The plan and the description of the cursor it reads on with.
    pub cursor: Mutex<(String, Vec<u8>)>,
}
/// A client, as lists of connections show it.
#[derive(Default)]
pub struct Who {
    pub addr: String,
    /// What its driver says about itself. Clients of one program share this.
    pub about: OnceLock<Arc<[u8]>>,
    /// Who has signed in here, for those who may see only what is their own.
    pub users: std::sync::Mutex<Vec<(String, String)>>,
}
impl Who {
    /// The name that the program gave itself.
    pub fn app(&self) -> &str {
        self.about.get().and_then(|a| get_path(a, b"application.name")).and_then(|n| n.as_str()).unwrap_or("")
    }
}
/// One server. A process can have several: the library opens one for each database.
pub struct Server {
    pub db: Arc<Db>,
    /// The replica set this server is a member of.
    pub repl: Option<Arc<Repl>>,
    /// Commands that wait for any news.
    pub bell: Bell,
    /// What those wait for that need not hear of everything.
    pub news: Arc<Book>,
    pub auth: bool,
    pub port: u16,
    pub tls: Option<Tls>,
    /// There is or was a user since the start: the first one can no longer be made without signing in.
    pub settled: AtomicBool,
    pub cursors: Mutex<HashMap<i64, Box<Cur>>>,
    pub ops: Ops,
    pub counters: Counters,
    pub clients: Clients,
    /// It is about to stop.
    pub quit: AtomicBool,
    /// Expiry is to end, which it does before anything else.
    pub expired: Arc<AtomicBool>,
    /// What autoCompact asked for: megabytes to win and whether once only.
    pub compacting: Mutex<Option<(i64, bool)>>,
    /// The sharded cluster it belongs to.
    pub mesh: Option<Mesh>,
    /// What the profiler records.
    pub profiles: Profiles,
    /// What pipelines ask about collections that may not be here. Not set: all of them are here.
    pub elsewhere: OnceLock<Arc<dyn Elsewhere>>,
    /// What saves the data in another place, if the server was started with `--backupTo`.
    pub saving: OnceLock<Arc<dyn Saving>>,
    /// Who changed what. Not set: nothing is noted, as inside an application.
    pub history: OnceLock<crate::commands::history::History>,
}
impl Server {
    /// Where a pipeline runs.
    pub fn env<'a>(&'a self, run: &'a mut Run, db: &'a str) -> Env<'a> {
        Env::new(self, &self.db, self.elsewhere.get(), run, db)
    }
    /// This server's name and port, as replies give them.
    pub fn host(&self) -> String {
        format!("{}:{}", crate::base::sys::host_name(), self.port)
    }
    pub fn new(db: Arc<Db>, repl: Option<Arc<Repl>>, auth: bool, port: u16, tls: Option<Tls>, max_conns: i64, mesh: Option<Mesh>) -> Server {
        exec::set_rules(&state::OfServer);
        if auth {
            proof::begin();
        }
        let settled = AtomicBool::new(db.catalog().is_ok_and(|c| !c.users.is_empty()));
        Server {
            settled,
            db,
            repl,
            bell: Bell::default(),
            news: Arc::default(),
            auth,
            port,
            tls,
            cursors: Mutex::default(),
            ops: Ops::default(),
            counters: Counters::default(),
            clients: Clients::new(max_conns),
            quit: AtomicBool::new(false),
            expired: Arc::default(),
            compacting: Mutex::default(),
            mesh,
            profiles: Profiles::default(),
            elsewhere: OnceLock::new(),
            saving: OnceLock::new(),
            history: OnceLock::new(),
        }
    }
    /// Who reads the collections, if this server doesn't do that itself.
    pub fn reader(&self) -> Option<&Arc<dyn Elsewhere>> {
        self.elsewhere.get().filter(|e| e.reads())
    }
    /// Has the commands that wait for news look again.
    #[inline]
    pub fn ring(&self) {
        self.news.turn.fetch_add(1, SeqCst);
        if self.awaited() {
            self.bell.ring(false);
        }
    }
    /// The same after changes to documents, for those that they may concern. No lock on data may be held.
    #[inline]
    pub fn wrote(&self) {
        if self.bell.is_awaited() || self.news.waiting.load(SeqCst) > 0 && self.news.due(&self.db) {
            self.bell.ring(false);
        }
    }
    /// Does any command wait for news?
    pub fn awaited(&self) -> bool {
        self.bell.is_awaited() || self.news.waiting.load(SeqCst) > 0
    }
    /// The same when the replica set itself has changed.
    pub fn turned(&self) {
        self.bell.turn.fetch_add(1, SeqCst);
        self.news.turn.fetch_add(1, SeqCst);
        self.bell.ring(true);
    }
    /// Counters for a thread that begins.
    pub fn thread_stats(&self) -> Arc<Stats> {
        self.counters.enlist()
    }
    /// Keeps the counters of a thread that ends.
    pub fn retire(&self, s: &Arc<Stats>) {
        self.counters.retire(s);
    }
    /// Timed work until the server stops: cleaning the log, ending transactions and cursors that took too long.
    /// `expiry`: the thread that expires documents, if this one is to end it.
    pub fn chores(&self, expiry: Option<JoinHandle<()>>, stop: impl Fn()) {
        let mut said = (String::new(), Instant::now());
        let mut full: Option<Instant> = None;
        let mut warned = Instant::now();
        let mut more = false;
        loop {
            self.db.bring_in(|| self.quit.load(Acquire) || crate::base::stop::stopped() || fail::failed());
            for _ in 0..if more { 1 } else { 5 } {
                // Until a segment that is read has been checked, each read of it checks the document too: that is not to last long.
                let urgent = !crate::storage::gate::shut() && self.db.log.awaits_check();
                std::thread::park_timeout(Duration::from_millis(if more || urgent { 0 } else { 200 })); // whoever sets `quit` may wake it
                if fail::failed() {
                    return stop();
                }
                if self.quit.load(Acquire) || crate::base::stop::stopped() {
                    if let Some(t) = expiry {
                        self.expired.store(true, Release);
                        self.db.maker.stop();
                        self.db.builder.stop();
                        t.thread().unpark();
                        _ = t.join();
                    }
                    if !self.quit.load(Acquire) {
                        self.repl.iter().for_each(|r| r.leave(self));
                    }
                    self.quit.store(true, Release);
                    return stop();
                }
                if urgent {
                    if let Some(off) = self.db.log.check_some() {
                        self.db.found_hurt(off);
                    }
                }
            }
            crate::network::unread::tidy();
            crate::base::spare::tidy();
            self.db.log.tidy();
            crate::commands::recent::tick(self);
            crate::commands::diary::tick(self);
            crate::commands::admin::refused::tick();
            if warned.elapsed().as_secs() >= 86_400 {
                warned = Instant::now();
                self.tls.iter().for_each(|t| t.warn());
            }
            work::relief();
            work::shrunk();
            if let Ok(all) = self.db.catalog().map(|c| c.colls.values().cloned().collect::<Vec<_>>()) {
                all.iter().filter_map(|c| c.look().ok()).for_each(|d| d.cols.rest());
            }
            let (n, most) = work::indexed();
            if n > most / 10 * 9 && full.is_none_or(|t| t.elapsed().as_secs() >= 600) {
                full = Some(Instant::now());
                let then = if n < most { "at the limit, new documents will be refused" } else { "new documents are refused" };
                report::say('W', "STORAGE", &format!("the indexes take {} MB of memory, and the limit (--memoryLimit) is {} MB: {then}", n >> 20, most >> 20));
            }
            if crate::storage::gate::shut() {
                continue;
            }
            let r = self.db.tidy_for(Duration::from_secs(1));
            more = matches!(r, Ok(true));
            if let Err(e) = r {
                if said.0 != e.msg || said.1.elapsed().as_secs() >= 600 {
                    report::say('E', "STORAGE", &format!("cleaning up: {}", e.in_log()));
                    said = (e.msg, Instant::now());
                }
            }
            self.db.save_indexes(false);
            if !more && let Some(off) = self.db.log.check_some() {
                self.db.found_hurt(off);
            }
            if self.repl.is_some() {
                self.db.sessions.expire(&self.db);
            }
            let idle = params::int("cursorTimeoutMillis");
            if idle > 0 {
                let mut all = self.cursors.lock().unwrap();
                let n = all.len();
                // one without a time limit ends with its session
                let kept = |c: &Cur| c.keep && c.session.as_ref().is_none_or(|s| c.used.elapsed().as_millis() < crate::commands::seen::KEPT as u128 || crate::commands::seen::alive(s));
                all.retain(|_, c| kept(c) || !c.keep && (c.used.elapsed().as_millis() as i64) < idle);
                let gone = n - all.len();
                if gone > 1000 && all.capacity() > 4 * all.len() {
                    all.shrink_to_fit();
                }
                drop(all);
                events::note(Event::CursorTimeout, gone as u64);
                if gone > 1000 {
                    crate::base::work::trim();
                }
            }
        }
    }
}
/// Commands that wait for any news, and what wakes the threads that have them.
#[derive(Default)]
pub struct Bell {
    pub asleep: AtomicUsize,
    /// How often there was news of the replica set.
    pub turn: AtomicU64,
    wake: OnceLock<Box<dyn Fn(bool) + Send + Sync>>,
}
impl Bell {
    /// Says how to wake them; true: all threads, false: those that have such a command. Only the first one counts.
    pub fn set(&self, wake: impl Fn(bool) + Send + Sync + 'static) {
        _ = self.wake.set(Box::new(wake));
    }
    #[inline]
    fn ring(&self, all: bool) {
        if let Some(wake) = self.wake.get() {
            wake(all);
        }
    }
    #[inline]
    fn is_awaited(&self) -> bool {
        self.asleep.load(SeqCst) > 0
    }
}
/// The clients that are connected, and how many came.
pub struct Clients {
    now: AtomicI64,
    came: AtomicI64,
    refused: AtomicI64,
    /// So many at a time.
    pub most: i64,
    /// The open connections, by number.
    open: Mutex<BTreeMap<i64, Arc<Who>>>,
    /// What their programs say of themselves, once for all that say the same.
    abouts: Mutex<HashSet<Arc<[u8]>>>,
}
impl Clients {
    fn new(most: i64) -> Clients {
        Clients { now: AtomicI64::new(0), came: AtomicI64::new(0), refused: AtomicI64::new(0), most, open: Mutex::default(), abouts: Mutex::default() }
    }
    /// Counts one that comes in. False: there are as many as may be, and it has to be refused, unless another goes for it. The last few
    /// places are for `local` ones, so that whoever runs the server can still see to it.
    pub fn arrives(&self, local: bool) -> bool {
        self.now.fetch_add(1, Relaxed) < self.most - if local { 0 } else { (self.most / 10).min(5) }
    }
    /// Turns away one that has arrived.
    pub fn refuse(&self) {
        self.now.fetch_sub(1, Relaxed);
        self.refused.fetch_add(1, Relaxed);
    }
    /// Lists one that has arrived, and gives it a number.
    pub fn enter(&self, who: &Arc<Who>) -> i64 {
        let id = self.came.fetch_add(1, Relaxed) + 1;
        self.open.lock().unwrap().insert(id, who.clone());
        id
    }
    /// It has turned out who one of them is.
    pub fn known(&self, id: i64, who: &Arc<Who>) {
        self.open.lock().unwrap().insert(id, who.clone());
    }
    pub fn leave(&self, id: i64) {
        self.open.lock().unwrap().remove(&id);
        self.now.fetch_sub(1, Relaxed);
    }
    pub fn now(&self) -> i64 {
        self.now.load(Relaxed)
    }
    pub fn came(&self) -> i64 {
        self.came.load(Relaxed)
    }
    pub fn refused(&self) -> i64 {
        self.refused.load(Relaxed)
    }
    /// Those whose number `wanted` takes.
    pub fn those(&self, wanted: impl Fn(i64) -> bool) -> Vec<(i64, Arc<Who>)> {
        self.open.lock().unwrap().iter().filter(|(id, _)| wanted(**id)).map(|(id, w)| (*id, w.clone())).collect()
    }
    /// Keeps what a client says of itself.
    pub fn introduce(&self, who: &Who, about: &[u8]) {
        let mut all = self.abouts.lock().unwrap();
        let a = all.get(about).cloned().unwrap_or_else(|| {
            all.retain(|a| Arc::strong_count(a) > 1);
            let a: Arc<[u8]> = about.into();
            all.insert(a.clone());
            a
        });
        _ = who.about.set(a);
    }
}
/// The commands that run in the pool, by the numbers that currentOp shows.
#[derive(Default)]
pub struct Ops {
    last: AtomicI64,
    running: Mutex<BTreeMap<i64, Arc<OpInfo>>>,
}
impl Ops {
    /// Puts a command on the list, for as long as what this gives is kept.
    pub(super) fn enlist(&self, op: impl FnOnce(i64) -> OpInfo) -> Listed<'_> {
        let id = self.last.fetch_add(1, Relaxed) + 1;
        self.running.lock().unwrap().insert(id, Arc::new(op(id)));
        Listed(self, id)
    }
    /// The number that the next one gets.
    pub fn next(&self) -> i64 {
        self.last.load(Relaxed) + 1
    }
    pub fn count(&self) -> usize {
        self.running.lock().unwrap().len()
    }
    pub fn get(&self, id: i64) -> Option<Arc<OpInfo>> {
        self.running.lock().unwrap().get(&id).cloned()
    }
    pub fn find(&self, wanted: impl Fn(&OpInfo) -> bool) -> Option<Arc<OpInfo>> {
        self.running.lock().unwrap().values().find(|i| wanted(i)).cloned()
    }
    /// Nobody waits for any of them any more: the server stops. One that has a collection locked for long would keep it from that.
    pub fn end(&self) {
        self.running.lock().unwrap().values().for_each(|i| i.killed.store(true, Relaxed));
    }
    pub fn those(&self, wanted: impl Fn(&OpInfo) -> bool) -> Vec<Arc<OpInfo>> {
        self.running.lock().unwrap().values().filter(|i| wanted(i)).cloned().collect()
    }
}
/// Takes a command off the list of running ones, however it ends.
pub(super) struct Listed<'a>(&'a Ops, i64);
impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.0.running.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
        waits::hide();
    }
}

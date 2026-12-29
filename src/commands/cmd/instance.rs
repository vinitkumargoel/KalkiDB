//! A running server: its data, the set and the cluster it belongs to, its clients, and the commands and cursors they have open.
use crate::base::report;
use crate::base::events;
use crate::base::events::Event;
use crate::base::fail;
use crate::base::lock::Mutex;
use crate::commands::admin;
use crate::types::bson::*;
use crate::sharding::mesh::Mesh;
use crate::network::news::Book;
use crate::commands::params;
use crate::replication::repl::Repl;
use crate::commands::status::Stats;
use crate::storage::store::Db;
use crate::network::tls::Tls;
use crate::base::waits;
use crate::base::work;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use crate::commands::cmd::cursors::Cur;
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
    /// What it waits for now.
    pub waits: Arc<waits::Now>,
    /// The plan and the description of the cursor it reads on with.
    pub cursor: Mutex<(String, Vec<u8>)>,
}
/// A client, as lists of connections show it.
pub struct Who {
    pub addr: String,
    /// What its driver says about itself. Clients of one program share this.
    pub about: OnceLock<Arc<[u8]>>,
}
impl Who {
    /// The name that the program gave itself.
    pub fn app(&self) -> &str {
        self.about.get().and_then(|a| get_path(a, b"application.name")).and_then(|n| n.as_str()).unwrap_or("")
    }
}
pub struct Server {
    pub db: Arc<Db>,
    /// The replica set this server is a member of.
    pub repl: Option<Arc<Repl>>,
    /// Commands that wait for any news, and what wakes the threads that have them.
    pub asleep: AtomicUsize,
    pub bell: OnceLock<Box<dyn Fn(bool) + Send + Sync>>,
    /// What those wait for that need not hear of everything.
    pub news: Arc<Book>,
    /// How often there was news of the replica set.
    pub turn: AtomicU64,
    pub auth: bool,
    pub port: u16,
    pub tls: Option<Tls>,
    /// There is or was a user since the start: the first one can no longer be made without signing in.
    pub settled: AtomicBool,
    pub cursors: Mutex<HashMap<i64, Box<Cur>>>,
    pub ops: Mutex<BTreeMap<i64, Arc<OpInfo>>>,
    pub next_op: AtomicI64,
    pub stats: Mutex<Vec<Arc<Stats>>>,
    pub retired: Stats,
    pub conns: AtomicI64,
    /// The open connections, by number.
    pub clients: Mutex<BTreeMap<i64, Arc<Who>>>,
    pub(super) abouts: Mutex<HashSet<Arc<[u8]>>>,
    pub conns_made: AtomicI64,
    pub quit: AtomicBool,
    /// Expiry is to end, which it does before anything else.
    pub expired: Arc<AtomicBool>,
    /// Most clients at a time, and how many were turned away.
    pub max_conns: i64,
    pub refused: AtomicI64,
    /// What autoCompact asked for: megabytes to win and whether once only.
    pub compacting: Mutex<Option<(i64, bool)>>,
    /// The sharded cluster it belongs to.
    pub mesh: Option<Mesh>,
}
impl Server {
    /// This server's name and port, as replies give them.
    pub fn host(&self) -> String {
        format!("{}:{}", admin::host(), self.port)
    }
    pub fn new(db: Arc<Db>, repl: Option<Arc<Repl>>, auth: bool, port: u16, tls: Option<Tls>, max_conns: i64, mesh: Option<Mesh>) -> Server {
        let settled = AtomicBool::new(db.catalog().is_ok_and(|c| !c.users.is_empty()));
        Server {
            settled,
            db,
            repl,
            asleep: AtomicUsize::new(0),
            bell: OnceLock::new(),
            news: Arc::default(),
            turn: AtomicU64::new(0),
            auth,
            port,
            tls,
            cursors: Mutex::default(),
            ops: Mutex::default(),
            next_op: AtomicI64::new(1),
            stats: Mutex::default(),
            retired: Stats::default(),
            conns: AtomicI64::new(0),
            clients: Mutex::default(),
            abouts: Mutex::default(),
            conns_made: AtomicI64::new(0),
            quit: AtomicBool::new(false),
            expired: Arc::default(),
            max_conns,
            refused: AtomicI64::new(0),
            compacting: Mutex::default(),
            mesh,
        }
    }
    /// Has the commands that wait for news look again.
    #[inline]
    pub fn ring(&self) {
        self.news.turn.fetch_add(1, SeqCst);
        if self.awaited()
            && let Some(b) = self.bell.get()
        {
            b(false);
        }
    }
    /// The same after changes to documents, for those that they may concern. No lock on data may be held.
    #[inline]
    pub fn wrote(&self) {
        if (self.asleep.load(SeqCst) > 0 || self.news.waiting.load(SeqCst) > 0 && self.news.due(&self.db))
            && let Some(b) = self.bell.get()
        {
            b(false);
        }
    }
    /// Does any command wait for news?
    pub fn awaited(&self) -> bool {
        self.asleep.load(SeqCst) > 0 || self.news.waiting.load(SeqCst) > 0
    }
    /// The same when the replica set itself has changed.
    pub fn turned(&self) {
        self.turn.fetch_add(1, SeqCst);
        self.news.turn.fetch_add(1, SeqCst);
        if let Some(b) = self.bell.get() {
            b(true);
        }
    }
    pub fn thread_stats(&self) -> Arc<Stats> {
        let s = Arc::new(Stats::default());
        self.stats.lock().unwrap().push(s.clone());
        s
    }
    /// Puts a command on the list of running ones, for as long as what this gives is kept.
    pub(super) fn enlist(&self, op: impl FnOnce(i64) -> OpInfo) -> Listed<'_> {
        let id = self.next_op.fetch_add(1, Relaxed);
        self.ops.lock().unwrap().insert(id, Arc::new(op(id)));
        Listed(self, id)
    }
    /// Keeps what a client says of itself, once for all clients that say the same.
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
    /// Keeps the counters of a thread that ends.
    pub fn retire(&self, s: &Arc<Stats>) {
        let mut all = self.stats.lock().unwrap();
        all.retain(|x| !Arc::ptr_eq(x, s));
        self.retired.absorb(s);
    }
    /// Timed work until the server stops: cleaning the log, ending transactions and cursors that took too long.
    /// `expiry`: the thread that expires documents, if this one is to end it.
    pub fn chores(&self, expiry: Option<JoinHandle<()>>, stop: impl Fn()) {
        let mut said = (String::new(), Instant::now());
        let mut full: Option<Instant> = None;
        let mut more = false;
        loop {
            for _ in 0..if more { 1 } else { 5 } {
                std::thread::park_timeout(Duration::from_millis(if more { 0 } else { 200 })); // whoever sets `quit` may wake it
                if fail::failed() {
                    return stop();
                }
                if self.quit.load(Acquire) || crate::base::stop::stopped() {
                    if let Some(t) = expiry {
                        self.expired.store(true, Release);
                        self.db.maker.stop();
                        t.thread().unpark();
                        _ = t.join();
                    }
                    if !self.quit.load(Acquire) {
                        self.repl.iter().for_each(|r| r.leave(self));
                    }
                    self.quit.store(true, Release);
                    return stop();
                }
            }
            crate::network::unread::tidy();
            crate::base::spare::tidy();
            crate::commands::recent::tick(self);
            crate::commands::diary::tick(self);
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
                    report::say('E', "STORAGE", &format!("cleaning up: {}", e.msg));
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
                    crate::network::net::trim();
                }
            }
        }
    }
}
/// Takes a command off the list of running ones, however it ends.
pub(super) struct Listed<'a>(&'a Server, i64);
impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.0.ops.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
        waits::hide();
    }
}

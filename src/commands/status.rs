//! What the server counts. report.rs makes serverStatus of it.
use crate::base::events::{Event, note, note_kind};
use crate::commands::auth::WAYS;
use crate::types::bson::*;
use crate::commands::cmd::Server;
use crate::commands::server;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicU64, Ordering::*};

mod report;
pub use report::{BACKUP, conn_pool_stats, server_status};

pub const BYTES_IN: usize = 16; // what comes before keeps two threads off one cache line
pub const BYTES_OUT: usize = 17;
pub const REQUESTS: usize = 18;
/// insert, query, update, delete, getmore, command, aggregate
pub const OPS: usize = 19;
/// inserted, updated, deleted, returned
pub const DOCS: usize = 26;
pub const KEYS_SEEN: usize = 30;
pub const DOCS_SEEN: usize = 31;
pub const FAILED: usize = 32;
/// Microseconds of commands, reads and writes.
pub const TIME: usize = 33;
pub const TIMEOUTS: usize = 36;
pub const CURSORS: usize = 37;
pub const SCANS: usize = 39;
pub const SORTS: usize = 40;
/// Reads for each of LEVELS, outside of transactions and, IN_TXN further on, inside.
pub const LEVEL: usize = 41;
pub const IN_TXN: usize = 7;
const LEVELS: [&str; 14] = [
    "readConcernCounters/nonTransactionOps/none",
    "readConcernCounters/nonTransactionOps/local",
    "readConcernCounters/nonTransactionOps/majority",
    "readConcernCounters/nonTransactionOps/snapshot/withoutClusterTime",
    "readConcernCounters/nonTransactionOps/snapshot/withClusterTime",
    "readConcernCounters/nonTransactionOps/available",
    "readConcernCounters/nonTransactionOps/linearizable",
    "readConcernCounters/transactionOps/none",
    "readConcernCounters/transactionOps/local",
    "readConcernCounters/transactionOps/majority",
    "readConcernCounters/transactionOps/snapshot/withoutClusterTime",
    "readConcernCounters/transactionOps/snapshot/withClusterTime",
    "",
    "",
];
/// Which of the first seven a readConcern is. None: it names no level.
pub fn read_level(c: &[u8]) -> Option<usize> {
    Some(match opt_str(c, "level")? {
        "local" => 1,
        "majority" => 2,
        "snapshot" => 3 + get(c, b"atClusterTime").is_some() as usize,
        "available" => 5,
        _ => 6,
    })
}
/// All runs and the failed ones of each command.
const EACH: usize = 56;

/// The counters of one thread, which alone writes them.
pub struct Stats(Box<[AtomicU64]>);
impl Default for Stats {
    fn default() -> Stats {
        Stats((0..EACH + 2 * server::names().len() + 16).map(|_| AtomicU64::new(0)).collect())
    }
}
impl Stats {
    #[inline]
    pub fn add(&self, what: usize, n: u64) {
        let a = &self.0[what];
        a.store(a.load(Relaxed) + n, Relaxed); // one writer each
    }
    #[inline]
    pub fn get(&self, what: usize) -> u64 {
        self.0[what].load(Relaxed)
    }
    pub fn command(&self, place: Option<usize>, failed: bool) {
        let Some(i) = place else { return };
        self.add(EACH + 2 * i, 1);
        if failed {
            self.add(EACH + 2 * i + 1, 1);
            self.add(FAILED, 1);
        }
    }
    /// Takes over the counters of a thread that ends.
    pub fn absorb(&self, s: &Stats) {
        self.0.iter().zip(&s.0).for_each(|(a, b)| _ = a.fetch_add(b.load(Relaxed), Relaxed));
    }
}

/// The counters of all threads.
#[derive(Default)]
pub struct Counters {
    running: crate::base::lock::Mutex<Vec<Arc<Stats>>>,
    /// Those of the threads that have ended.
    ended: Stats,
}
impl Counters {
    /// New ones, for one thread.
    pub fn enlist(&self) -> Arc<Stats> {
        let s = Arc::new(Stats::default());
        self.running.lock().unwrap().push(s.clone());
        s
    }
    /// Keeps the counters of a thread that ends.
    pub fn retire(&self, s: &Arc<Stats>) {
        let mut all = self.running.lock().unwrap();
        all.retain(|x| !Arc::ptr_eq(x, s));
        self.ended.absorb(s);
    }
    /// For what counts for no thread.
    pub fn ended(&self) -> &Stats {
        &self.ended
    }
    pub fn threads(&self) -> usize {
        self.running.lock().unwrap().len()
    }
    /// One counter, of all threads together.
    pub fn total(&self, what: usize) -> u64 {
        let all = self.running.lock().unwrap(); // first: a thread that ends now moves its counts under this lock
        self.ended.get(what) + all.iter().map(|s| s.get(what)).sum::<u64>()
    }
}

/// The commands with updates.
const CHANGERS: [&str; 3] = ["update", "findAndModify", "bulkWrite"];
/// Notes an update of a command by its kind.
pub fn note_update(command: &str, pipeline: bool, filters: bool) {
    let i = CHANGERS.iter().position(|c| c.eq_ignore_ascii_case(command)).unwrap_or(0);
    for (k, _) in [pipeline, filters].iter().enumerate().filter(|x| *x.1) {
        note_kind(Event::Updates, 2 * i + k, 1);
    }
}
/// How long cursors were open: up to how many seconds, and the name of the counter.
const LIVES: [(u64, &str); 7] = [
    (1, "metrics/cursor/lifespan/lessThan1Second"),
    (5, "metrics/cursor/lifespan/lessThan5Seconds"),
    (15, "metrics/cursor/lifespan/lessThan15Seconds"),
    (30, "metrics/cursor/lifespan/lessThan30Seconds"),
    (60, "metrics/cursor/lifespan/lessThan1Minute"),
    (600, "metrics/cursor/lifespan/lessThan10Minutes"),
    (u64::MAX, "metrics/cursor/lifespan/greaterThanOrEqual10Minutes"),
];
pub fn cursor_ends(secs: u64, long: bool) {
    let i = LIVES.iter().position(|l| secs < l.0).unwrap_or(6);
    note_kind(Event::CursorLife, i, 1);
    note(Event::LongCursor, long as u64);
}
/// The versions of the API that programs asked for, by the name each gave itself: 1 for version 1, 2 for none.
/// As the events, these are counted for the whole process.
static APIS: Mutex<BTreeMap<Box<str>, u8>> = Mutex::new(BTreeMap::new());
/// See embed::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&APIS, BTreeMap::new());
}
pub fn note_api(app: &str, api: u8) {
    let mut all = APIS.lock().unwrap();
    // clients choose the names, so there is an end to them
    if let Some(a) = all.get_mut(app) {
        *a |= api;
    } else if all.len() < 100 {
        all.insert(app.into(), api);
    }
}
/// The versions each program asked for.
fn put_apis(o: &mut Vec<u8>) {
    for (app, a) in APIS.lock().unwrap().iter() {
        let said = [(1, "1"), (2, "default")].into_iter().filter(|s| a & s.0 != 0);
        o.raw(ARRAY, app.replace('\0', "").as_bytes(), &V::array(said.map(|s| V::str(s.1))).b);
    }
}

/// Notes a sign-in: how, whether it came along with hello, and what became of it (None: it has only begun).
pub fn signed_in(mech: &str, early: bool, ok: Option<bool>) {
    let Some(w) = WAYS.iter().position(|w| *w == mech) else { return };
    let at = 4 * w + if early { 0 } else { 2 };
    match ok {
        Some(true) => note_kind(Event::SignIn, at + 1, 1),
        Some(false) => {}
        None => note_kind(Event::SignIn, at, 1),
    };
}

/// The stages of pipelines, counted by use.
pub const STAGES: &[&str] = &[
    "$addFields", "$bucket", "$bucketAuto", "$changeStream", "$changeStreamSplitLargeEvent", "$collStats", "$count", "$currentOp", "$densify", "$documents", "$facet", "$fill", "$geoNear", "$graphLookup", "$group", "$indexStats", "$limit", "$listCachedAndActiveUsers",
    "$listCatalog", "$listClusterCatalog", "$listLocalSessions", "$listSampledQueries", "$listSearchIndexes", "$listSessions", "$lookup", "$match", "$merge", "$out", "$planCacheStats", "$project", "$querySettings", "$queryStats", "$redact", "$replaceRoot", "$replaceWith",
    "$sample", "$search", "$searchMeta", "$set", "$setWindowFields", "$shardedDataDistribution", "$skip", "$sort", "$sortByCount", "$unionWith", "$unset", "$unwind", "$vectorSearch",
];
/// How often each was used, for the whole process.
static USED: [AtomicU64; STAGES.len()] = [const { AtomicU64::new(0) }; STAGES.len()];
pub fn stage(name: &str) {
    if let Ok(i) = STAGES.binary_search(&name) {
        USED[i].fetch_add(1, Relaxed);
    }
}

/// One counter, of all threads together.
pub fn count(srv: &Server, what: usize) -> u64 {
    srv.counters.total(what)
}
/// How often these commands ran.
pub fn ran(srv: &Server, names: &[&str]) -> u64 {
    names.iter().filter_map(|c| server::place(c)).map(|i| count(srv, EACH + 2 * i)).sum()
}
pub const READS: &[&str] = &["find", "getMore", "aggregate", "count", "distinct"];
pub const WRITES: &[&str] = &["insert", "update", "delete", "findAndModify", "bulkWrite"];

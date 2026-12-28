//! What the server counts, and serverStatus.
use crate::admin;
use crate::bson::*;
use crate::cmd::{Cx, Server};
use crate::err::*;
use crate::exec::now_ms;
use crate::rights::On;
use crate::server;
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::*};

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
    pub fn command(&self, name: &str, failed: bool) {
        let Some(i) = server::hot(name) else { return };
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

/// Rare events, counted for all threads together.
#[derive(Clone, Copy)]
pub enum Event {
    TtlPass,
    /// A turn for each rule that has something left to delete.
    TtlRound,
    TtlDeleted,
    CursorTimeout,
    Duplicate,
    DefaultTimeout,
    Conflict,
    /// A command that ended because its client had left.
    Left,
    TtlTime,
    TtlKeysDeleted,
    TtlKeysSeen,
    TtlDocsSeen,
    /// Index builds, those that met a duplicate, and the keys sorted for them.
    Build,
    BuildFailed,
    KeysSorted,
    BytesSorted,
    /// Looks for transactions that took too long, and those ended for it.
    TxnPass,
    TxnExpired,
    /// Cursors that ended after more than one batch.
    LongCursor,
    /// Reads that took the default the administrator set, outside of transactions and inside.
    ReadDefault,
    TxnReadDefault,
    /// Seven more: cursors by how long they were open.
    CursorLife,
    MechsAsked,
    /// Six for each way to sign in, X509 first: speculative ones and others, each with all, then those that succeeded.
    SignIn = Event::CursorLife as isize + 7,
    /// Two for each command of CHANGERS: updates given as a pipeline, and those with arrayFilters.
    Updates = Event::SignIn as isize + 12,
    UnknownCommand = Event::Updates as isize + 6,
    Events,
}
static EVENTS: [AtomicU64; Event::Events as usize] = [const { AtomicU64::new(0) }; Event::Events as usize];
/// The commands with updates.
const CHANGERS: [&str; 3] = ["update", "findAndModify", "bulkWrite"];
/// Notes an update of a command by its kind.
pub fn note_update(command: &str, pipeline: bool, filters: bool) {
    let i = CHANGERS.iter().position(|c| c.eq_ignore_ascii_case(command)).unwrap_or(0);
    for (k, _) in [pipeline, filters].iter().enumerate().filter(|x| *x.1) {
        EVENTS[Event::Updates as usize + 2 * i + k].fetch_add(1, Relaxed);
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
    EVENTS[Event::CursorLife as usize + i].fetch_add(1, Relaxed);
    note(Event::LongCursor, long as u64);
}
/// The versions of the API that programs asked for, by the name each gave itself: 1 for version 1, 2 for none.
static APIS: Mutex<BTreeMap<Box<str>, u8>> = Mutex::new(BTreeMap::new());
/// See embed::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::embed::renew(&APIS, BTreeMap::new());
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
/// What waits at a port for the server to accept it.
fn waiting(port: u16) -> i64 {
    let end = format!(":{port:04X}");
    // The local address, the other end, the state (0A: listening), and the queues. The kernel lists those that listen before all
    // others, which can be many thousands.
    let queue = |l: String| {
        let f: Vec<&str> = l.split_ascii_whitespace().take(5).collect();
        (f.len() == 5 && f[3] == "0A").then(|| if f[1].ends_with(&end) { f[4].split_once(':').and_then(|q| i64::from_str_radix(q.1, 16).ok()).unwrap_or(0) } else { 0 })
    };
    let all = ["/proc/net/tcp", "/proc/net/tcp6"].into_iter().filter_map(|f| std::fs::File::open(f).ok());
    all.map(|f| BufReader::new(f).lines().skip(1).map_while(|l| queue(l.ok()?)).sum::<i64>()).sum()
}
pub fn note(e: Event, n: u64) {
    EVENTS[e as usize].fetch_add(n, Relaxed);
}
use crate::auth::WAYS;
/// Notes a sign-in: how, whether it came along with hello, and what became of it (None: it has only begun).
pub fn signed_in(mech: &str, early: bool, ok: Option<bool>) {
    let Some(w) = WAYS.iter().position(|w| *w == mech) else { return };
    let at = Event::SignIn as usize + 4 * w + if early { 0 } else { 2 };
    match ok {
        Some(true) => EVENTS[at + 1].fetch_add(1, Relaxed),
        Some(false) => 0,
        None => EVENTS[at].fetch_add(1, Relaxed),
    };
}

/// The stages of pipelines, counted by use.
pub const STAGES: &[&str] = &[
    "$addFields", "$bucket", "$bucketAuto", "$changeStream", "$changeStreamSplitLargeEvent", "$collStats", "$count", "$currentOp", "$densify", "$documents", "$facet", "$fill", "$geoNear", "$graphLookup", "$group", "$indexStats", "$limit", "$listCachedAndActiveUsers",
    "$listCatalog", "$listClusterCatalog", "$listLocalSessions", "$listSampledQueries", "$listSearchIndexes", "$listSessions", "$lookup", "$match", "$merge", "$out", "$planCacheStats", "$project", "$querySettings", "$queryStats", "$redact", "$replaceRoot", "$replaceWith",
    "$sample", "$search", "$searchMeta", "$set", "$setWindowFields", "$shardedDataDistribution", "$skip", "$sort", "$sortByCount", "$unionWith", "$unset", "$unwind", "$vectorSearch",
];
static USED: [AtomicU64; STAGES.len()] = [const { AtomicU64::new(0) }; STAGES.len()];
pub fn stage(name: &str) {
    if let Ok(i) = STAGES.binary_search(&name) {
        USED[i].fetch_add(1, Relaxed);
    }
}

/// The sections of the reply: names with the kind of value (i 32 bits, f a fraction, b, s, t a timestamp, x left to the code, o left out
/// without a value, else 64 bits), and { } around documents. A section after ? is only there when it is asked for. What is not filled in is 0: it cannot happen here, such as elections.
const SHAPE: &str = include_str!("status.txt");

/// Writes one section with the values found for paths such as "connections.current".
fn section(shape: &str, vals: &HashMap<&str, V>, o: &mut Vec<u8>) {
    let (mut path, mut open) = (String::new(), vec![]);
    for w in shape.split_ascii_whitespace() {
        if w == "}" {
            o.end(open.pop().unwrap_or(0));
            path.truncate(path.rfind('/').unwrap_or(0));
            continue;
        }
        let (name, kind) = w.split_once(':').unwrap_or((w.trim_end_matches('{'), ""));
        let was = path.len();
        if was > 0 {
            path.push('/');
        }
        path.push_str(name);
        // names in the file have no spaces
        let shown = if path.starts_with("wiredTiger/cache/") { name.replace('_', " ") } else { name.into() };
        if w.ends_with('{') {
            open.push(o.begin_el(DOC, shown.as_bytes()));
            continue;
        }
        let key = shown.as_bytes();
        match (vals.get(&path[..]), kind) {
            (Some(v), "i") => o.i32(&shown, v.el().as_i64().unwrap_or(0).clamp(0, i32::MAX as i64) as i32),
            (Some(v), "") => o.i64(&shown, v.el().as_i64().unwrap_or(0)),
            (Some(v), _) => o.raw(v.t, key, &v.b),
            (None, "o") => {}
            (None, "i") => o.i32(&shown, 0),
            (None, "f") => o.f64(&shown, 0.0),
            (None, "b") => o.bool(&shown, false),
            (None, "s") => o.str(&shown, ""),
            (None, "t") => o.raw(TS, key, &[0; 8]),
            (None, _) => o.i64(&shown, 0),
        }
        path.truncate(was);
    }
}
fn use_of_machine(v: &mut HashMap<&str, V<'static>>) {
    let r = crate::work::rusage();
    let us = |t: libc::timeval| t.tv_sec * 1_000_000 + t.tv_usec;
    v.insert("extra_info/note", V::str("fields vary by platform"));
    // how long something had to wait for the machine, as the kernel counts it
    for (file, some, full) in [
        ("memory", "extra_info/pressure/memory/some/totalMicros", "extra_info/pressure/memory/full/totalMicros"),
        ("cpu", "extra_info/pressure/cpu/some/totalMicros", "extra_info/pressure/cpu/full/totalMicros"),
        ("io", "extra_info/pressure/io/some/totalMicros", "extra_info/pressure/io/full/totalMicros"),
    ] {
        let text = std::fs::read_to_string(format!("/proc/pressure/{file}")).unwrap_or_default();
        for (l, k) in text.lines().zip([some, full]) {
            v.insert(k, V::f64(l.rsplit('=').next().and_then(|n| n.parse().ok()).unwrap_or(0.0)));
        }
    }
    for (k, n) in [
        ("extra_info/user_time_us", us(r.ru_utime)),
        ("extra_info/system_time_us", us(r.ru_stime)),
        ("extra_info/maximum_resident_set_kb", r.ru_maxrss),
        ("extra_info/input_blocks", r.ru_inblock),
        ("extra_info/output_blocks", r.ru_oublock),
        ("extra_info/page_reclaims", r.ru_minflt),
        ("extra_info/page_faults", r.ru_majflt),
        ("extra_info/voluntary_context_switches", r.ru_nvcsw),
        ("extra_info/involuntary_context_switches", r.ru_nivcsw),
        ("extra_info/threads", server::proc_kb("/proc/self/status", "Threads:")),
        ("wiredTiger/cache/pages_read_into_cache", r.ru_majflt),
    ] {
        v.insert(k, V::i64(n));
    }
}
fn catalog(srv: &Server, all: bool, v: &mut HashMap<&str, V<'static>>) -> Res<()> {
    const FEATURES: [(&str, &str); 9] = [
        ("indexStats/features/id/count", "indexStats/features/id/accesses"),
        ("indexStats/features/normal/count", "indexStats/features/normal/accesses"),
        ("indexStats/features/single/count", "indexStats/features/single/accesses"),
        ("indexStats/features/compound/count", "indexStats/features/compound/accesses"),
        ("indexStats/features/unique/count", "indexStats/features/unique/accesses"),
        ("indexStats/features/prepareUnique/count", "indexStats/features/prepareUnique/accesses"),
        ("indexStats/features/sparse/count", "indexStats/features/sparse/accesses"),
        ("indexStats/features/partial/count", "indexStats/features/partial/accesses"),
        ("indexStats/features/ttl/count", "indexStats/features/ttl/accesses"),
    ];
    let (mut colls, mut capped, mut own, mut prof) = (0, 0, 0, 0);
    let (mut sum, mut total) = ([(0i64, 0i64); 9], 0);
    let list: Vec<_> = srv.db.catalog()?.colls.values().cloned().collect();
    let (mut views, mut clustered, mut series) = (0, 0, 0);
    for c in &list {
        let (db, name) = c.ns.split_once('.').unwrap_or((&c.ns, ""));
        if c.is_view() {
            views += 1;
            continue;
        }
        clustered += c.options().clustered.is_some() as i64;
        if c.series {
            series += 1;
            continue;
        }
        *if crate::store::internal_db(db) { &mut own } else { &mut colls } += 1;
        capped += c.capped.is_some() as i64;
        prof += (name == "system.profile") as i64;
        total += 1;
        sum[0].0 += 1;
        if !all {
            continue;
        }
        for i in c.read().ready() {
            let d = &i.def;
            total += 1;
            let is = [false, true, d.key.len() == 1, d.key.len() > 1, d.unique, d.prepare, d.sparse, d.partial.is_some(), d.ttl.is_some()];
            for (s, _) in sum.iter_mut().zip(is).filter(|x| x.1) {
                s.0 += 1;
                s.1 += i.uses.load(Relaxed) as i64;
            }
        }
    }
    for (k, n) in [
        ("catalogStats/collections", colls),
        ("catalogStats/clustered", clustered),
        ("catalogStats/timeseries", series),
        ("catalogStats/views", views),
        ("catalogStats/capped", capped), ("catalogStats/internalCollections", own), ("catalogStats/systemProfile", prof), ("indexStats/count", total)] {
        v.insert(k, V::i64(n));
    }
    for ((c, a), s) in FEATURES.iter().zip(sum) {
        v.insert(c, V::i64(s.0));
        v.insert(a, V::i64(s.1));
    }
    Ok(())
}
/// One counter, of all threads together.
pub fn count(srv: &Server, what: usize) -> u64 {
    let all = srv.stats.lock().unwrap(); // first: a thread that ends now moves its counts to `retired` under this lock
    srv.retired.0[what].load(Relaxed) + all.iter().map(|s| s.0[what].load(Relaxed)).sum::<u64>()
}
/// How often these commands ran.
pub fn ran(srv: &Server, names: &[&str]) -> u64 {
    names.iter().filter_map(|c| server::place(c)).map(|i| count(srv, EACH + 2 * i)).sum()
}
pub fn server_status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let srv = cx.srv;
    let up = srv.db.started.elapsed();
    o.str("host", &srv.host());
    o.str("version", admin::VERSION);
    o.str("process", "mongod");
    o.i64("pid", std::process::id() as i64);
    o.f64("uptime", up.as_secs() as f64);
    o.i64("uptimeMillis", up.as_millis() as i64);
    o.i64("uptimeEstimate", up.as_secs() as i64);
    o.date("localTime", now_ms());

    let n = |what: usize| count(srv, what);
    let event = |e: Event| EVENTS[e as usize].load(Relaxed);
    let none = get(cx.body, b"none").is_some_and(|e| e.truthy());
    let wants = |name: &str| get(cx.body, name.as_bytes()).map_or(!none, |e| e.truthy());
    let mut v: HashMap<&str, V> = HashMap::new();
    let mut put = |k: &'static str, n: i64| _ = v.insert(k, V::i64(n));
    LEVELS.iter().enumerate().for_each(|(i, k)| put(k, n(LEVEL + i) as i64));
    put("readConcernCounters/nonTransactionOps/noneInfo/implicitDefault/local", n(LEVEL).saturating_sub(event(Event::ReadDefault)) as i64);
    put("readConcernCounters/transactionOps/noneInfo/implicitDefault/local", n(LEVEL + IN_TXN).saturating_sub(event(Event::TxnReadDefault)) as i64);
    // (told apart by the default in force now)
    put(match crate::state::read_default() { "majority" => "readConcernCounters/nonTransactionOps/noneInfo/CWRC/majority", "available" => "readConcernCounters/nonTransactionOps/noneInfo/CWRC/available", _ => "readConcernCounters/nonTransactionOps/noneInfo/CWRC/local" }, event(Event::ReadDefault) as i64);
    put(if crate::state::read_default() == "majority" { "readConcernCounters/transactionOps/noneInfo/CWRC/majority" } else { "readConcernCounters/transactionOps/noneInfo/CWRC/local" }, event(Event::TxnReadDefault) as i64);
    LIVES.iter().enumerate().for_each(|(i, l)| put(l.1, EVENTS[Event::CursorLife as usize + i].load(Relaxed) as i64));
    for (k, e) in [
        ("metrics/cursor/moreThanOneBatch", Event::LongCursor),
        ("metrics/operation/killedDueToClientDisconnect", Event::Left),
        ("metrics/operation/killedDueToDefaultMaxTimeMSExpired", Event::DefaultTimeout),
        ("metrics/operation/writeConflicts", Event::Conflict),
        ("metrics/ttl/durationMicros", Event::TtlTime),
        ("metrics/ttl/deletedKeys", Event::TtlKeysDeleted),
        ("metrics/ttl/examinedKeys", Event::TtlKeysSeen),
        ("metrics/ttl/examinedDocuments", Event::TtlDocsSeen),
        ("metrics/ttl/subPasses", Event::TtlRound),
        ("metrics/abortExpiredTransactions/passes", Event::TxnPass),
        ("metrics/abortExpiredTransactions/successfulKills", Event::TxnExpired),
        ("indexBuilds/total", Event::Build),
        ("indexBuilds/failedDueToDuplicateKeyError", Event::BuildFailed),
        ("indexBuilds/phases/scanCollection", Event::Build),
        ("indexBulkBuilder/count", Event::Build),
        ("indexBulkBuilder/numSorted", Event::KeysSorted),
        ("indexBulkBuilder/bytesSorted", Event::BytesSorted),
    ] {
        put(k, event(e) as i64);
    }
    put("indexBuilds/phases/commit", event(Event::Build).saturating_sub(event(Event::BuildFailed)) as i64);
    for k in ["metrics/queryExecutor/collectionScans/total", "metrics/queryExecutor/collectionScans/nonTailable"] {
        put(k, n(SCANS) as i64);
    }
    put("metrics/operation/scanAndOrder", n(SORTS) as i64);
    put("network/tcpFastOpen/kernelSetting", std::fs::read_to_string("/proc/sys/net/ipv4/tcp_fastopen").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0));

    let conns = srv.conns.load(Relaxed);
    let active = srv.ops.lock().unwrap().len() as i64;
    put("asserts/user", n(FAILED) as i64);
    put("connections/current", conns);
    put("connections/available", srv.max_conns - conns);
    put("connections/totalCreated", srv.conns_made.load(Relaxed));
    put("connections/rejected", srv.refused.load(Relaxed));
    put("connections/active", active);
    put("connections/threaded", conns);
    put("featureCompatibilityVersion/major", crate::admin::FCV_MAJOR.into());
    put("globalLock/totalTime", up.as_micros() as i64);
    put("globalLock/activeClients/total", active);
    put("network/bytesIn", n(BYTES_IN) as i64);
    put("network/bytesOut", n(BYTES_OUT) as i64);
    let mut packed = vec![];
    let d = packed.begin();
    let saved = crate::compress::stats(&mut packed);
    packed.end(d);
    put("network/physicalBytesIn", n(BYTES_IN) as i64 - saved[0]);
    put("network/physicalBytesOut", n(BYTES_OUT) as i64 - saved[1]);
    put("network/numRequests", n(REQUESTS) as i64);
    put("network/serviceExecutors/passthrough/threadsRunning", srv.stats.lock().unwrap().len() as i64);
    put("network/serviceExecutors/passthrough/clientsInTotal", conns);
    put("network/serviceExecutors/passthrough/clientsRunning", active);
    put("network/serviceExecutors/passthrough/clientsWaitingForData", conns - active);
    for (i, k) in ["opcounters/insert", "opcounters/query", "opcounters/update", "opcounters/delete", "opcounters/getmore", "opcounters/command", "opcounters/aggregate"].into_iter().enumerate() {
        put(k, n(OPS + i) as i64);
    }
    for (i, k) in ["metrics/document/inserted", "metrics/document/updated", "metrics/document/deleted", "metrics/document/returned"].into_iter().enumerate() {
        put(k, n(DOCS + i) as i64);
    }
    let (reads, writes) = (ran(srv, READS) as i64, ran(srv, WRITES) as i64);
    // no command waits for a ticket, so all of the time is working time
    for (k, n) in [
        ("opLatencies/commands/latency", n(TIME) as i64),
        ("opLatencies/commands/ops", n(REQUESTS) as i64 - reads - writes),
        ("opLatencies/reads/latency", n(TIME + 1) as i64),
        ("opLatencies/reads/ops", reads),
        ("opLatencies/writes/latency", n(TIME + 2) as i64),
        ("opLatencies/writes/ops", writes),
    ] {
        put(k, n);
        put(WORKING.iter().find(|w| w.ends_with(&k[11..])).unwrap(), n);
    }
    let tls = |i: usize| srv.tls.as_ref().map_or(0, |t| t.done[i].load(Relaxed) as i64);
    put("transportSecurity/1.2", tls(0));
    put("transportSecurity/1.3", tls(1));
    put("security/authentication/saslSupportedMechsReceived", event(Event::MechsAsked) as i64);
    let resident = server::proc_kb("/proc/self/status", "VmRSS:") >> 10;
    put("mem/bits", 64);
    put("mem/resident", resident);
    put("mem/virtual", server::proc_kb("/proc/self/status", "VmSize:") >> 10);
    // the memory this server holds, under the names monitoring tools look for
    put("wiredTiger/cache/bytes_currently_in_the_cache", server::proc_kb("/proc/self/status", "RssAnon:") << 10);
    put("wiredTiger/cache/maximum_bytes_configured", server::proc_kb("/proc/meminfo", "MemTotal:") << 10);
    put("wiredTiger/cache/tracked_dirty_bytes_in_the_cache", srv.db.log.written().saturating_sub(srv.db.log.synced()) as i64);
    let open = srv.cursors.lock().unwrap().values().map(|c| c.keep as i64).collect::<Vec<_>>();
    put("metrics/cursor/open/total", open.len() as i64);
    put("metrics/cursor/open/singleTarget", open.len() as i64);
    put("metrics/cursor/open/noTimeout", open.iter().sum());
    put("metrics/cursor/totalOpened", n(CURSORS) as i64);
    put("metrics/cursor/timedOut", event(Event::CursorTimeout) as i64);
    put("metrics/operation/killedDueToMaxTimeMSExpired", n(TIMEOUTS) as i64);
    put("metrics/operation/insertFailedDueToDuplicateKeyError", event(Event::Duplicate) as i64);
    put("metrics/queryExecutor/scanned", n(KEYS_SEEN) as i64);
    put("metrics/queryExecutor/scannedObjects", n(DOCS_SEEN) as i64);
    put("metrics/ttl/passes", event(Event::TtlPass) as i64);
    put("metrics/ttl/deletedDocuments", event(Event::TtlDeleted) as i64);
    let (used, live) = srv.db.log.usage(&[]);
    put("kalkidb/logBytes", used as i64);
    put("kalkidb/liveBytes", live as i64);
    put("kalkidb/segmentsCleaned", srv.db.cleaned.load(Relaxed) as i64);
    put("kalkidb/segmentsCompressed", srv.db.log.shrunk.load(Relaxed) as i64);
    put("kalkidb/flushes", srv.db.log.fsyncs.load(Relaxed) as i64);
    put("kalkidb/openCursors", open.len() as i64);
    let (sessions, open, idle) = srv.db.sessions.count();
    put("logicalSessionRecordCache/activeSessionsCount", crate::seen::sessions() as i64);
    put("logicalSessionRecordCache/sessionCatalogSize", sessions as i64);
    if srv.repl.is_some() {
        let s = &srv.db.sessions;
        put("transactions/currentOpen", open as i64);
        put("transactions/currentActive", (open - idle) as i64);
        put("transactions/currentInactive", idle as i64);
        put("transactions/totalAborted", s.aborted.load(Relaxed) as i64);
        put("transactions/totalCommitted", s.committed.load(Relaxed) as i64);
        put("transactions/totalStarted", s.started.load(Relaxed) as i64);
    }
    use_of_machine(&mut v);
    if wants("indexStats") || wants("catalogStats") {
        catalog(srv, wants("indexStats"), &mut v)?;
    }
    let mut ways = vec![];
    for (w, way) in WAYS.iter().enumerate() {
        for (i, k) in ["speculativeAuthenticate/total", "speculativeAuthenticate/successful", "authenticate/total", "authenticate/successful"].into_iter().enumerate() {
            ways.push((format!("security/authentication/mechanisms/{way}/ingress/{k}"), EVENTS[Event::SignIn as usize + 4 * w + i].load(Relaxed)));
        }
    }
    ways.iter().for_each(|(k, n)| _ = v.insert(k, V::i64(*n as i64)));
    v.insert("mem/supported", V::bool(true));
    v.insert("network/compression", V::new(DOC, &packed));
    if wants("network") {
        let mut x = vec![];
        let d = x.begin();
        x.i32(&srv.host(), waiting(srv.port) as i32);
        x.end(d);
        v.insert("network/listenerSocketBacklogQueueDepths", V::array([V::new(DOC, &x)]));
    }
    if wants("metrics") {
        let mut x = vec![];
        let d = x.begin();
        for (app, a) in APIS.lock().unwrap().iter() {
            let said = [(1, "1"), (2, "default")].into_iter().filter(|s| a & s.0 != 0);
            x.raw(ARRAY, app.replace('\0', "").as_bytes(), &V::array(said.map(|s| V::str(s.1))).b);
        }
        x.end(d);
        v.insert("metrics/apiVersions", V::new(DOC, &x));
    }
    v.insert("storageEngine/name", V::str("kalkidb"));
    v.insert("storageEngine/persistent", V::bool(true));
    for (k, n) in ["querySettings/count", "querySettings/size", "querySettings/rejectCount"].into_iter().zip(crate::state::count_settings()) {
        v.insert(k, V::i64(n));
    }
    if let Some((name, end)) = srv.tls.as_ref().map(|t| t.about()) {
        v.insert("security/SSLServerSubjectName", V::str(&name));
        v.insert("security/SSLServerCertificateExpirationDate", V::new(DATE, &end.to_le_bytes()));
    }
    let mut x = vec![];
    let d = x.begin();
    STAGES.iter().zip(&USED).for_each(|(s, n)| x.i64(s, n.load(Relaxed) as i64));
    x.end(d);
    v.insert("metrics/aggStageCounters", V::new(DOC, &x));
    let mut x = vec![];
    let d = x.begin();
    for (i, name) in server::names().iter().enumerate().filter(|(_, n)| crate::cmd::spec(n).is_some()) {
        let c = x.begin_el(DOC, name.as_bytes());
        let updates = CHANGERS.iter().position(|c| *c == &name[..]).map(|k| [0, 1].map(|j| EVENTS[Event::Updates as usize + 2 * k + j].load(Relaxed) as i64));
        if let Some([_, filters]) = updates {
            x.i64("arrayFilters", filters);
        }
        x.i64("failed", n(EACH + 2 * i + 1) as i64);
        if let Some([pipelines, _]) = updates {
            x.i64("pipeline", pipelines);
        }
        x.i64("total", n(EACH + 2 * i) as i64);
        x.end(c);
    }
    x.i64("<UNKNOWN>", EVENTS[Event::UnknownCommand as usize].load(Relaxed) as i64);
    x.end(d);
    v.insert("metrics/commands", V::new(DOC, &x));
    for (k, put) in [("kalkidb/waits", crate::waits::put_totals as fn(&mut Vec<u8>)), ("kalkidb/internalWork", crate::waits::put_work)] {
        let mut x = vec![];
        let d = x.begin();
        put(&mut x);
        x.end(d);
        v.insert(k, V::new(DOC, &x));
    }
    for l in SHAPE.lines() {
        let shape = l.trim_start_matches('?');
        let name = &shape[..shape.find('{').unwrap_or(0)];
        if wants(name) && (l == shape || get(cx.body, name.as_bytes()).is_some()) {
            section(shape, &v, o);
        }
    }
    // only when asked for: these show the values that others looked for, as the list of running operations does
    if get(cx.body, b"slowOperations").is_some_and(|e| e.truthy()) {
        cx.need(On::Cluster, "inprog")?;
        let d = o.begin_el(DOC, b"slowOperations");
        crate::recent::put_slow(o);
        o.end(d);
    }
    if srv.repl.is_some() && wants("defaultRWConcern") {
        o.doc("defaultRWConcern", &crate::state::concerns(cx));
    }
    if let Some(r) = srv.repl.as_ref().filter(|_| wants("repl")) {
        let d = o.begin_el(DOC, b"repl");
        r.hello(srv, false, o);
        o.end(d);
    }
    Ok(())
}
const WORKING: [&str; 6] = ["opWorkingTime/commands/latency", "opWorkingTime/commands/ops", "opWorkingTime/reads/latency", "opWorkingTime/reads/ops", "opWorkingTime/writes/latency", "opWorkingTime/writes/ops"];
pub const READS: &[&str] = &["find", "getMore", "aggregate", "count", "distinct"];
pub const WRITES: &[&str] = &["insert", "update", "delete", "findAndModify", "findandmodify", "bulkWrite"];

/// The connections to other servers, of which there are none.
pub fn conn_pool_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.i32("numClientConnections", 0);
    o.i32("numAScopedConnections", 0);
    ["InUse", "Available", "Leased", "Created", "Refreshing", "Refreshed", "WasNeverUsed", "WasUsedOnce", "ConnUsageTimeMillis", "RejectedRequests", "PendingRequests"].iter().for_each(|k| o.i32(&format!("total{k}"), 0));
    ["ConnectionAcquisitionRequests", "ConnectionAcquisitionWaitTimeMillis"].iter().for_each(|k| o.i64(&format!("total{k}"), 0));
    let d = o.begin_el(DOC, b"acquisitionWaitTimes");
    for i in -1..=20 {
        let name = match i {
            -1 => "(-inf, 0 ms)".into(),
            20 => "[1000 ms, inf)".into(),
            _ => format!("[{} ms, {} ms)", i * 50, i * 50 + 50),
        };
        let x = o.begin_el(DOC, name.as_bytes());
        o.i64("count", 0);
        o.end(x);
    }
    o.i64("totalCount", 0);
    o.end(d);
    o.doc("pools", EMPTY);
    o.doc("hosts", EMPTY);
    o.i32("numReplicaSetMonitorsCreated", 0);
    o.doc("replicaSets", EMPTY);
    _ = cx;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::{TcpListener, TcpStream};
    #[test]
    fn who_waits_at_a_port() {
        let [busy, l] = [0, 0].map(|_| TcpListener::bind("127.0.0.1:0").unwrap());
        let port = l.local_addr().unwrap().port();
        // connections that were accepted don't count, wherever the kernel lists them
        let _met: Vec<_> = [&busy, &l].iter().map(|l| (TcpStream::connect(l.local_addr().unwrap()).unwrap(), l.accept().unwrap())).collect();
        assert_eq!(super::waiting(port), 0);
        let _wait = [0, 0].map(|_| TcpStream::connect(("127.0.0.1", port)).unwrap());
        assert_eq!(super::waiting(port), 2);
    }
}

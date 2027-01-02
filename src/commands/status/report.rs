//! serverStatus and connPoolStats.
use crate::base::compress;
use crate::base::events::{self, Event};
use crate::base::sys;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::auth::WAYS;
use crate::commands::cmd::{Cx, Server};
use crate::commands::rights::On;
use crate::commands::{admin, recent, seen, server, state, waiting};
use crate::storage::{cols, store, vectors};
use crate::types::bson::*;
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::Ordering::*;
use super::{
    BYTES_IN, BYTES_OUT, CHANGERS, CURSORS, DOCS, DOCS_SEEN, EACH, FAILED, IN_TXN, KEYS_SEEN, LEVEL, LEVELS, LIVES, OPS, READS, REQUESTS, SCANS, SORTS, TIME, TIMEOUTS, WRITES, count, put_apis, ran,
};

/// The sections of the reply: names with the kind of value (i 32 bits, f a fraction, b, s, t a timestamp, x left to the code, o left out
/// without a value, else 64 bits), and { } around documents. A section after ? is only there when it is asked for. What is not filled in is 0: it cannot happen here, such as elections.
const SHAPE: &str = include_str!("sections.txt");

/// Values by their paths in the reply, such as "connections/current".
#[derive(Default)]
struct Values(HashMap<Cow<'static, str>, V<'static>>);
impl Values {
    fn put(&mut self, path: impl Into<Cow<'static, str>>, v: V<'static>) {
        self.0.insert(path.into(), v);
    }
    fn number(&mut self, path: impl Into<Cow<'static, str>>, n: i64) {
        self.put(path, V::i64(n));
    }
    fn count(&mut self, path: impl Into<Cow<'static, str>>, n: u64) {
        self.number(path, n as i64);
    }
}
/// A document of its own.
fn document(f: impl FnOnce(&mut Vec<u8>)) -> V<'static> {
    V::own(DOC, doc(f))
}

pub fn server_status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let srv = cx.srv;
    let body = cx.body;
    let none = get(body, b"none").is_some_and(|e| e.truthy());
    let wants = |name: &str| get(body, name.as_bytes()).map_or(!none, |e| e.truthy());
    put_about(srv, o);
    let mut v = Values::default();
    put_reads(srv, &mut v);
    put_events(&mut v);
    put_connections(srv, &mut v);
    put_operations(srv, &mut v);
    put_storage(srv, &mut v);
    put_cursors(srv, &mut v);
    put_sessions(srv, &mut v);
    put_security(srv, &mut v);
    put_machine(&mut v);
    if wants("indexStats") || wants("catalogStats") {
        put_catalog(srv, wants("indexStats"), &mut v)?;
    }
    if wants("files") {
        put_files(srv, &mut v);
    }
    if wants("network") {
        v.put("network/listenerSocketBacklogQueueDepths", V::array([document(|o| o.i32(&srv.host(), waiting(srv.port) as i32))]));
    }
    if wants("metrics") {
        v.put("metrics/apiVersions", document(put_apis));
    }
    for l in SHAPE.lines() {
        let shape = l.trim_start_matches('?');
        let name = &shape[..shape.find('{').unwrap_or(0)];
        if wants(name) && (l == shape || get(body, name.as_bytes()).is_some()) {
            section(shape, &v, o);
        }
    }
    // only when asked for: these show the values that others looked for, as the list of running operations does
    if get(body, b"slowOperations").is_some_and(|e| e.truthy()) {
        cx.need(On::Cluster, "inprog")?;
        let d = o.begin_el(DOC, b"slowOperations");
        recent::put_slow(o);
        o.end(d);
    }
    if srv.repl.is_some() && wants("defaultRWConcern") {
        o.doc("defaultRWConcern", &state::concerns(cx));
    }
    if let Some(r) = srv.repl.as_ref().filter(|_| wants("repl")) {
        let d = o.begin_el(DOC, b"repl");
        r.hello(srv, false, o);
        o.end(d);
    }
    Ok(())
}
/// What stands before the sections.
fn put_about(srv: &Server, o: &mut Vec<u8>) {
    let up = srv.db.started.elapsed();
    o.str("host", &srv.host());
    o.str("version", admin::VERSION);
    o.str("process", "mongod");
    o.i64("pid", std::process::id() as i64);
    o.f64("uptime", up.as_secs() as f64);
    o.i64("uptimeMillis", up.as_millis() as i64);
    o.i64("uptimeEstimate", up.as_secs() as i64);
    o.date("localTime", now_ms());
}
/// Which read concerns were asked for.
fn put_reads(srv: &Server, v: &mut Values) {
    let n = |what: usize| count(srv, what);
    let (usual, usual_in_txn) = (events::seen(Event::ReadDefault), events::seen(Event::TxnReadDefault));
    LEVELS.iter().enumerate().for_each(|(i, k)| v.count(*k, n(LEVEL + i)));
    v.count("readConcernCounters/nonTransactionOps/noneInfo/implicitDefault/local", n(LEVEL).saturating_sub(usual));
    v.count("readConcernCounters/transactionOps/noneInfo/implicitDefault/local", n(LEVEL + IN_TXN).saturating_sub(usual_in_txn));
    // (told apart by the default in force now)
    let now = state::read_default();
    let outside = match now {
        "majority" => "readConcernCounters/nonTransactionOps/noneInfo/CWRC/majority",
        "available" => "readConcernCounters/nonTransactionOps/noneInfo/CWRC/available",
        _ => "readConcernCounters/nonTransactionOps/noneInfo/CWRC/local",
    };
    v.count(outside, usual);
    v.count(if now == "majority" { "readConcernCounters/transactionOps/noneInfo/CWRC/majority" } else { "readConcernCounters/transactionOps/noneInfo/CWRC/local" }, usual_in_txn);
}
/// What is counted wherever it happens.
fn put_events(v: &mut Values) {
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
        ("security/authentication/saslSupportedMechsReceived", Event::MechsAsked),
        ("metrics/cursor/timedOut", Event::CursorTimeout),
        ("metrics/operation/insertFailedDueToDuplicateKeyError", Event::Duplicate),
        ("metrics/ttl/passes", Event::TtlPass),
        ("metrics/ttl/deletedDocuments", Event::TtlDeleted),
    ] {
        v.count(k, events::seen(e));
    }
    v.count("indexBuilds/phases/commit", events::seen(Event::Build).saturating_sub(events::seen(Event::BuildFailed)));
    v.put("metrics/aggStageCounters", document(|o| crate::pipeline::used::counts().for_each(|(s, n)| o.i64(s, n as i64))));
    v.put("kalkidb/waits", document(waiting::put_totals));
    v.put("kalkidb/internalWork", document(waiting::put_work));
}
/// What each way of compression made of the messages. Gives how much larger they were than what went over the network, in and out.
fn put_compression(o: &mut Vec<u8>) -> [i64; 2] {
    let mut saved = [0, 0];
    for c in compress::stats() {
        let k = o.begin_el(DOC, c.name.as_bytes());
        for (name, [from, to]) in [("compressor", c.packed), ("decompressor", c.unpacked)] {
            let d = o.begin_el(DOC, name.as_bytes());
            o.i64("bytesIn", from);
            o.i64("bytesOut", to);
            o.end(d);
        }
        o.end(k);
        saved[0] += c.unpacked[1] - c.unpacked[0];
        saved[1] += c.packed[0] - c.packed[1];
    }
    saved
}
fn put_connections(srv: &Server, v: &mut Values) {
    let n = |what: usize| count(srv, what) as i64;
    let conns = srv.clients.now();
    let active = srv.ops.count() as i64;
    let mut saved = [0; 2];
    v.put("network/compression", document(|o| saved = put_compression(o)));
    for (k, n) in [
        ("connections/current", conns),
        ("connections/available", srv.clients.most - conns),
        ("connections/totalCreated", srv.clients.came()),
        ("connections/rejected", srv.clients.refused()),
        ("connections/active", active),
        ("connections/threaded", conns),
        ("globalLock/totalTime", srv.db.started.elapsed().as_micros() as i64),
        ("globalLock/activeClients/total", active),
        ("network/bytesIn", n(BYTES_IN)),
        ("network/bytesOut", n(BYTES_OUT)),
        ("network/physicalBytesIn", n(BYTES_IN) - saved[0]),
        ("network/physicalBytesOut", n(BYTES_OUT) - saved[1]),
        ("network/numRequests", n(REQUESTS)),
        ("network/serviceExecutors/passthrough/threadsRunning", srv.counters.threads() as i64),
        ("network/serviceExecutors/passthrough/clientsInTotal", conns),
        ("network/serviceExecutors/passthrough/clientsRunning", active),
        ("network/serviceExecutors/passthrough/clientsWaitingForData", conns - active),
        ("network/tcpFastOpen/kernelSetting", std::fs::read_to_string("/proc/sys/net/ipv4/tcp_fastopen").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0)),
    ] {
        v.number(k, n);
    }
}
/// What commands did, and how long that took.
fn put_operations(srv: &Server, v: &mut Values) {
    let n = |what: usize| count(srv, what) as i64;
    for (i, k) in ["opcounters/insert", "opcounters/query", "opcounters/update", "opcounters/delete", "opcounters/getmore", "opcounters/command", "opcounters/aggregate"].into_iter().enumerate() {
        v.number(k, n(OPS + i));
    }
    for (i, k) in ["metrics/document/inserted", "metrics/document/updated", "metrics/document/deleted", "metrics/document/returned"].into_iter().enumerate() {
        v.number(k, n(DOCS + i));
    }
    let (reads, writes) = (ran(srv, READS) as i64, ran(srv, WRITES) as i64);
    // no command waits for a ticket, so all of the time is working time
    for (all, working, n) in [
        ("opLatencies/commands/latency", "opWorkingTime/commands/latency", n(TIME)),
        ("opLatencies/commands/ops", "opWorkingTime/commands/ops", n(REQUESTS) - reads - writes),
        ("opLatencies/reads/latency", "opWorkingTime/reads/latency", n(TIME + 1)),
        ("opLatencies/reads/ops", "opWorkingTime/reads/ops", reads),
        ("opLatencies/writes/latency", "opWorkingTime/writes/latency", n(TIME + 2)),
        ("opLatencies/writes/ops", "opWorkingTime/writes/ops", writes),
    ] {
        v.number(all, n);
        v.number(working, n);
    }
    for (k, n) in [
        ("asserts/user", n(FAILED)),
        ("metrics/operation/scanAndOrder", n(SORTS)),
        ("metrics/operation/killedDueToMaxTimeMSExpired", n(TIMEOUTS)),
        ("metrics/queryExecutor/scanned", n(KEYS_SEEN)),
        ("metrics/queryExecutor/scannedObjects", n(DOCS_SEEN)),
        ("metrics/queryExecutor/collectionScans/total", n(SCANS)),
        ("metrics/queryExecutor/collectionScans/nonTailable", n(SCANS)),
    ] {
        v.number(k, n);
    }
    for (k, n) in ["querySettings/count", "querySettings/size", "querySettings/rejectCount"].into_iter().zip(state::count_settings()) {
        v.number(k, n);
    }
    v.put("metrics/commands", document(|o| put_commands(srv, o)));
}
/// Every command with its runs and the failed ones.
fn put_commands(srv: &Server, o: &mut Vec<u8>) {
    for (i, name) in server::names().iter().enumerate().filter(|(_, n)| crate::commands::table::find(n).is_some()) {
        let c = o.begin_el(DOC, name.as_bytes());
        let updates = CHANGERS.iter().position(|c| c == name).map(|k| [0, 1].map(|j| events::seen_kind(Event::Updates, 2 * k + j) as i64));
        if let Some([_, filters]) = updates {
            o.i64("arrayFilters", filters);
        }
        o.i64("failed", count(srv, EACH + 2 * i + 1) as i64);
        if let Some([pipelines, _]) = updates {
            o.i64("pipeline", pipelines);
        }
        o.i64("total", count(srv, EACH + 2 * i) as i64);
        o.end(c);
    }
    o.i64("<UNKNOWN>", events::seen(Event::UnknownCommand) as i64);
}
fn put_storage(srv: &Server, v: &mut Values) {
    let log = &srv.db.log;
    let ((used, live), [before, now]) = (log.usage(&[]), log.packed());
    for (k, n) in [
        ("wiredTiger/cache/tracked_dirty_bytes_in_the_cache", log.written().saturating_sub(log.synced())),
        ("kalkidb/logBytes", used),
        ("kalkidb/liveBytes", live),
        ("kalkidb/segmentsCleaned", srv.db.cleaned()),
        ("kalkidb/changedPages", log.patched_pages()),
        ("kalkidb/resizedBytes", log.grown_bytes()),
        ("kalkidb/segmentsCompressed", log.shrunk.load(Relaxed)),
        ("kalkidb/bytesBeforeCompression", before),
        ("kalkidb/bytesCompressed", now),
        ("kalkidb/copyBytes", log.copied()[1]),
        ("kalkidb/flushes", log.fsyncs.load(Relaxed)),
        ("kalkidb/columnBytes", cols::used() as u64),
        ("kalkidb/vectorBytes", vectors::used()),
        ("kalkidb/vectorReads", vectors::READS.load(Relaxed)),
        ("kalkidb/vectorReadsInPart", vectors::PARTS.load(Relaxed)),
        ("kalkidb/columnReads", cols::READS.load(Relaxed)),
        ("kalkidb/columnRowsFromFiles", cols::SEEDED.load(Relaxed)),
    ] {
        v.count(k, n);
    }
    v.number("featureCompatibilityVersion/major", admin::FCV_MAJOR.into());
    v.put("storageEngine/name", V::str("kalkidb"));
    v.put("storageEngine/persistent", V::bool(true));
    if let Some(saving) = srv.saving.get() {
        v.put("kalkidb/backup", V::own(DOC, saving.shown()));
    }
}
fn put_files(srv: &Server, v: &mut Values) {
    let u = srv.db.blobs.usage();
    for (k, n) in [("files/blobs", u.blobs), ("files/bytes", u.live), ("files/volumes", u.volumes), ("files/volumeBytes", u.used), ("files/deadBytes", u.dead), ("files/damaged", u.damaged)] {
        v.count(k, n);
    }
    let n = |kind| events::seen_kind(Event::Files, kind);
    v.count("files/traffic/running", n(0).saturating_sub(n(1)));
    let sums = ["files/traffic/requests", "files/traffic/reads", "files/traffic/writes", "files/traffic/lists", "files/traffic/deletes", "files/traffic/refused", "files/traffic/failed", "files/traffic/bytesIn", "files/traffic/bytesOut"];
    sums.iter().enumerate().for_each(|(i, k)| v.count(*k, n(i + 1)));
}
fn put_cursors(srv: &Server, v: &mut Values) {
    let (open, kept) = {
        let all = srv.cursors.lock().unwrap();
        (all.len() as i64, all.values().filter(|c| c.keep).count() as i64)
    };
    for (k, n) in [("metrics/cursor/open/total", open), ("metrics/cursor/open/singleTarget", open), ("metrics/cursor/open/noTimeout", kept), ("kalkidb/openCursors", open)] {
        v.number(k, n);
    }
    v.count("metrics/cursor/totalOpened", count(srv, CURSORS));
    LIVES.iter().enumerate().for_each(|(i, l)| v.count(l.1, events::seen_kind(Event::CursorLife, i)));
}
fn put_sessions(srv: &Server, v: &mut Values) {
    let s = &srv.db.sessions;
    let (sessions, open, idle) = s.count();
    v.number("logicalSessionRecordCache/activeSessionsCount", seen::sessions() as i64);
    v.number("logicalSessionRecordCache/sessionCatalogSize", sessions as i64);
    if srv.repl.is_none() {
        return;
    }
    v.number("transactions/currentOpen", open as i64);
    v.number("transactions/currentActive", (open - idle) as i64);
    v.number("transactions/currentInactive", idle as i64);
    v.number("transactions/totalAborted", s.aborted.load(Relaxed) as i64);
    v.number("transactions/totalCommitted", s.committed.load(Relaxed) as i64);
    v.number("transactions/totalStarted", s.started.load(Relaxed) as i64);
}
/// Encrypted connections, and the ways clients signed in.
fn put_security(srv: &Server, v: &mut Values) {
    let done = |i: usize| srv.tls.as_ref().map_or(0, |t| t.done[i].load(Relaxed) as i64);
    v.number("transportSecurity/1.2", done(0));
    v.number("transportSecurity/1.3", done(1));
    if let Some((name, end)) = srv.tls.as_ref().map(|t| t.about()) {
        v.put("security/SSLServerSubjectName", V::str(&name));
        v.put("security/SSLServerCertificateExpirationDate", V::new(DATE, &end.to_le_bytes()));
    }
    for (w, way) in WAYS.iter().enumerate() {
        for (i, k) in ["speculativeAuthenticate/total", "speculativeAuthenticate/successful", "authenticate/total", "authenticate/successful"].into_iter().enumerate() {
            v.count(format!("security/authentication/mechanisms/{way}/ingress/{k}"), events::seen_kind(Event::SignIn, 4 * w + i));
        }
    }
}
/// What the process takes of the machine.
fn put_machine(v: &mut Values) {
    let r = sys::usage();
    v.put("extra_info/note", V::str("fields vary by platform"));
    // how long something had to wait for the machine, as the kernel counts it
    for (file, some, full) in [
        ("memory", "extra_info/pressure/memory/some/totalMicros", "extra_info/pressure/memory/full/totalMicros"),
        ("cpu", "extra_info/pressure/cpu/some/totalMicros", "extra_info/pressure/cpu/full/totalMicros"),
        ("io", "extra_info/pressure/io/some/totalMicros", "extra_info/pressure/io/full/totalMicros"),
    ] {
        let text = std::fs::read_to_string(format!("/proc/pressure/{file}")).unwrap_or_default();
        for (l, k) in text.lines().zip([some, full]) {
            v.put(k, V::f64(l.rsplit('=').next().and_then(|n| n.parse().ok()).unwrap_or(0.0)));
        }
    }
    for (k, n) in [
        ("extra_info/user_time_us", r.user),
        ("extra_info/system_time_us", r.system),
        ("extra_info/maximum_resident_set_kb", r.most),
        ("extra_info/input_blocks", r.read),
        ("extra_info/output_blocks", r.written),
        ("extra_info/page_reclaims", r.found),
        ("extra_info/page_faults", r.waited),
        ("extra_info/voluntary_context_switches", r.gave),
        ("extra_info/involuntary_context_switches", r.lost),
        ("extra_info/threads", sys::threads()),
        ("wiredTiger/cache/pages_read_into_cache", r.waited),
        ("mem/bits", 64),
        ("mem/resident", sys::resident_kb() >> 10),
        ("mem/virtual", sys::address_kb() >> 10),
        // the memory this server holds, under the names monitoring tools look for
        ("wiredTiger/cache/bytes_currently_in_the_cache", sys::own_kb() << 10),
        ("wiredTiger/cache/maximum_bytes_configured", sys::machine_kb() << 10),
    ] {
        v.number(k, n);
    }
    v.put("mem/supported", V::bool(true));
}
/// How many collections and indexes there are, of each kind. `all`: also of indexes, for which each collection has to be read.
fn put_catalog(srv: &Server, all: bool, v: &mut Values) -> Res<()> {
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
        *if store::internal_db(db) { &mut own } else { &mut colls } += 1;
        capped += c.capped.is_some() as i64;
        prof += (name == "system.profile") as i64;
        total += 1;
        sum[0].0 += 1;
        if !all {
            continue;
        }
        // (who watches the server wants an answer above all when something takes long)
        let Some(d) = c.peek() else { continue };
        for i in d.ready() {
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
        ("catalogStats/capped", capped),
        ("catalogStats/internalCollections", own),
        ("catalogStats/systemProfile", prof),
        ("indexStats/count", total),
    ] {
        v.number(k, n);
    }
    for ((c, a), s) in FEATURES.iter().zip(sum) {
        v.number(*c, s.0);
        v.number(*a, s.1);
    }
    Ok(())
}
/// What waits at a port for the server to accept it.
fn waiting(port: u16) -> i64 {
    let end = format!(":{port:04X}");
    let all = ["/proc/net/tcp", "/proc/net/tcp6"].map(|f| std::fs::read_to_string(f).unwrap_or_default()).concat();
    // the local address, the other end, the state (0A: listening), and the queues
    let queue = |l: &str| {
        let f: Vec<&str> = l.split_ascii_whitespace().take(5).collect();
        let listens = f.len() == 5 && f[1].ends_with(&end) && f[3] == "0A";
        listens.then(|| f[4].split_once(':').and_then(|q| i64::from_str_radix(q.1, 16).ok()))?
    };
    all.lines().filter_map(queue).sum()
}

/// Writes one section with the values found for paths such as "connections.current".
fn section(shape: &str, vals: &Values, o: &mut Vec<u8>) {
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
        match (vals.0.get(&path[..]), kind) {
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
/// The connections to other servers, of which there are none.
pub fn conn_pool_stats(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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
    Ok(())
}

//! What /metrics says, in the text form of Prometheus. Names end with their unit, times are in seconds and sizes in bytes, as its rules have it.
//! No name of a file, a key, a user or a database is in it: whoever collects numbers need not know them.
use crate::base::clock::now_ms;
use crate::base::sys;
use crate::types::bson::*;

/// Runs a command and gives its reply. None: this user may not run it.
type Ask<'a> = dyn FnMut(&[u8]) -> Option<Vec<u8>> + 'a;

/// A sample: its labels, as `kind="read"`, where it is in the reply, and by what it is divided.
type Sample = (&'static str, &'static str, f64);
/// Name, type and meaning of a family, and its samples.
type Family = (&'static str, &'static str, &'static str, &'static [Sample]);
const MICROS: f64 = 1e6;

/// Out of serverStatus. A path that isn't there leaves its sample out.
const OF_STATUS: &[Family] = &[
    ("kalkidb_uptime_seconds", "gauge", "How long the server has been running.", &[("", "uptimeMillis", 1e3)]),
    ("kalkidb_connections", "gauge", "Clients that are connected.", &[("", "connections.current", 1.0)]),
    ("kalkidb_connections_available", "gauge", "How many more clients may connect.", &[("", "connections.available", 1.0)]),
    ("kalkidb_connections_active", "gauge", "Commands that are running.", &[("", "connections.active", 1.0)]),
    ("kalkidb_connections_created_total", "counter", "Connections since the start.", &[("", "connections.totalCreated", 1.0)]),
    ("kalkidb_connections_rejected_total", "counter", "Connections that were turned away because there were too many.", &[("", "connections.rejected", 1.0)]),
    (
        "kalkidb_operations_total",
        "counter",
        "Operations by their kind.",
        &[
            ("type=\"insert\"", "opcounters.insert", 1.0),
            ("type=\"query\"", "opcounters.query", 1.0),
            ("type=\"update\"", "opcounters.update", 1.0),
            ("type=\"delete\"", "opcounters.delete", 1.0),
            ("type=\"getmore\"", "opcounters.getmore", 1.0),
            ("type=\"command\"", "opcounters.command", 1.0),
            ("type=\"aggregate\"", "opcounters.aggregate", 1.0),
        ],
    ),
    (
        "kalkidb_operation_seconds_total",
        "counter",
        "Time that operations took. Divided by kalkidb_operations_timed_total it is their mean.",
        &[("type=\"read\"", "opLatencies.reads.latency", MICROS), ("type=\"write\"", "opLatencies.writes.latency", MICROS), ("type=\"command\"", "opLatencies.commands.latency", MICROS)],
    ),
    (
        "kalkidb_operations_timed_total",
        "counter",
        "Operations whose time is in kalkidb_operation_seconds_total.",
        &[("type=\"read\"", "opLatencies.reads.ops", 1.0), ("type=\"write\"", "opLatencies.writes.ops", 1.0), ("type=\"command\"", "opLatencies.commands.ops", 1.0)],
    ),
    ("kalkidb_errors_total", "counter", "Commands that ended with an error.", &[("", "asserts.user", 1.0)]),
    (
        "kalkidb_documents_total",
        "counter",
        "Documents by what was done with them.",
        &[
            ("action=\"inserted\"", "metrics.document.inserted", 1.0),
            ("action=\"updated\"", "metrics.document.updated", 1.0),
            ("action=\"deleted\"", "metrics.document.deleted", 1.0),
            ("action=\"returned\"", "metrics.document.returned", 1.0),
            ("action=\"examined\"", "metrics.queryExecutor.scannedObjects", 1.0),
        ],
    ),
    ("kalkidb_index_keys_examined_total", "counter", "Keys of indexes that queries looked at.", &[("", "metrics.queryExecutor.scanned", 1.0)]),
    ("kalkidb_collection_scans_total", "counter", "Queries that read a whole collection.", &[("", "metrics.queryExecutor.collectionScans.total", 1.0)]),
    ("kalkidb_sorts_total", "counter", "Queries that sorted without an index.", &[("", "metrics.operation.scanAndOrder", 1.0)]),
    ("kalkidb_write_conflicts_total", "counter", "Writes that met another write of the same document.", &[("", "metrics.operation.writeConflicts", 1.0)]),
    ("kalkidb_expired_documents_total", "counter", "Documents deleted by a TTL index.", &[("", "metrics.ttl.deletedDocuments", 1.0)]),
    ("kalkidb_network_bytes_total", "counter", "Bytes from and to clients, before compression.", &[("direction=\"in\"", "network.bytesIn", 1.0), ("direction=\"out\"", "network.bytesOut", 1.0)]),
    ("kalkidb_requests_total", "counter", "Messages from clients.", &[("", "network.numRequests", 1.0)]),
    ("kalkidb_cursors_open", "gauge", "Cursors that are open.", &[("", "metrics.cursor.open.total", 1.0)]),
    ("kalkidb_cursors_timed_out_total", "counter", "Cursors that nobody asked for long enough.", &[("", "metrics.cursor.timedOut", 1.0)]),
    ("kalkidb_transactions_open", "gauge", "Transactions that are open.", &[("", "transactions.currentOpen", 1.0)]),
    ("kalkidb_transactions_total", "counter", "Transactions that have ended.", &[("result=\"committed\"", "transactions.totalCommitted", 1.0), ("result=\"aborted\"", "transactions.totalAborted", 1.0)]),
    ("kalkidb_storage_bytes", "gauge", "Size of the data files, and what of it is still in use.", &[("kind=\"files\"", "kalkidb.logBytes", 1.0), ("kind=\"live\"", "kalkidb.liveBytes", 1.0)]),
    ("kalkidb_flushes_total", "counter", "How often the data files were written to the disk for good.", &[("", "kalkidb.flushes", 1.0)]),
    ("kalkidb_column_memory_bytes", "gauge", "Memory for columns.", &[("", "kalkidb.columnBytes", 1.0)]),
    ("kalkidb_vector_memory_bytes", "gauge", "Memory for vector search indexes.", &[("", "kalkidb.vectorBytes", 1.0)]),
    ("kalkidb_blobs", "gauge", "Contents of stored files.", &[("", "files.blobs", 1.0)]),
    ("kalkidb_blob_bytes", "gauge", "Size of the volumes with stored files, and what of it is still in use.", &[("kind=\"files\"", "files.volumeBytes", 1.0), ("kind=\"live\"", "files.bytes", 1.0)]),
    ("kalkidb_blobs_damaged", "gauge", "Contents of stored files that can't be read any more.", &[("", "files.damaged", 1.0)]),
    ("kalkidb_file_requests_running", "gauge", "Requests for files that are running.", &[("", "files.traffic.running", 1.0)]),
    (
        "kalkidb_file_requests_total",
        "counter",
        "Requests for files, over S3 and SFTP, by their kind.",
        &[("type=\"read\"", "files.traffic.reads", 1.0), ("type=\"write\"", "files.traffic.writes", 1.0), ("type=\"list\"", "files.traffic.lists", 1.0), ("type=\"delete\"", "files.traffic.deletes", 1.0)],
    ),
    (
        "kalkidb_file_requests_unanswered_total",
        "counter",
        "Requests for files that were refused, or that the server could not answer.",
        &[("reason=\"refused\"", "files.traffic.refused", 1.0), ("reason=\"failed\"", "files.traffic.failed", 1.0)],
    ),
    ("kalkidb_file_traffic_bytes_total", "counter", "Bytes of stored files that came and went.", &[("direction=\"in\"", "files.traffic.bytesIn", 1.0), ("direction=\"out\"", "files.traffic.bytesOut", 1.0)]),
    ("kalkidb_backup_behind_seconds", "gauge", "How old the newest change is that the continuous backup has.", &[("", "kalkidb.backup.secondsBehind", 1.0)]),
    ("process_cpu_seconds_total", "counter", "Processor time.", &[("mode=\"user\"", "extra_info.user_time_us", MICROS), ("mode=\"system\"", "extra_info.system_time_us", MICROS)]),
];

struct Page(String);
impl Page {
    fn family(&mut self, name: &str, kind: &str, help: &str) {
        self.0.push_str(&format!("# HELP {name} {help}\n# TYPE {name} {kind}\n"));
    }
    fn sample(&mut self, name: &str, labels: &str, value: f64) {
        let labels = if labels.is_empty() { String::new() } else { format!("{{{labels}}}") };
        self.0.push_str(&format!("{name}{labels} {value}\n"));
    }
    fn gauge(&mut self, name: &str, help: &str, labels: &str, value: f64) {
        self.family(name, "gauge", help);
        self.sample(name, labels, value);
    }
}
/// The value of a label. A backslash, a quote and a line break would end it.
fn quoted(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}
fn number(d: &[u8], path: &str) -> Option<f64> {
    get_path(d, path.as_bytes()).filter(|e| e.is_num()).map(|e| e.as_f64())
}
fn command(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    doc(|o| {
        f(o);
        o.str("$db", "admin");
    })
}
/// The whole page. `disk` is the one that the data is on: how much of it is used, and its size. None: this user may not see how the server is doing. What it may not see beside that is left out.
pub(super) fn write(disk: (u64, u64), ask: &mut Ask) -> Option<String> {
    let status = ask(&command(|o| o.i32("serverStatus", 1)))?;
    let mut p = Page(String::with_capacity(16 << 10));
    p.gauge("kalkidb_info", "The version that is running.", &format!("version=\"{}\"", quoted(env!("CARGO_PKG_VERSION"))), 1.0);
    for (name, kind, help, samples) in OF_STATUS {
        let there: Vec<_> = samples.iter().filter_map(|(labels, path, by)| Some((labels, number(&status, path)? / by))).collect();
        if !there.is_empty() {
            p.family(name, kind, help);
            there.iter().for_each(|(labels, n)| p.sample(name, labels, *n));
        }
    }
    commands(&mut p, &status);
    if let Some(state) = get_path(&status, b"kalkidb.backup.state").and_then(|s| s.as_str()) {
        p.gauge("kalkidb_backup_ok", "1 while the continuous backup works, 0 when it needs someone to look.", "", (state != "failing") as i32 as f64);
    }
    if let Some(end) = get_path(&status, b"security.SSLServerCertificateExpirationDate").filter(|e| e.t == DATE) {
        p.gauge("kalkidb_certificate_expires_timestamp_seconds", "When the server's certificate ends.", "", end.millis() as f64 / 1000.0);
    }
    p.gauge("process_resident_memory_bytes", "Memory of the process, with the file cache that it has mapped.", "", ((sys::own_kb() + sys::file_kb()) * 1024) as f64);
    p.gauge("kalkidb_memory_bytes", "Memory of the server's own, without the file cache.", "", (sys::own_kb() * 1024) as f64);
    let (used, all) = disk;
    if all > 0 {
        p.gauge("kalkidb_disk_size_bytes", "Size of the disk that the data is on.", "", all as f64);
        p.gauge("kalkidb_disk_free_bytes", "Free space on it.", "", all.saturating_sub(used) as f64);
    }
    if get(&status, b"repl").is_some() {
        members(&mut p, ask);
    }
    Some(p.0)
}
/// The page of a member that has not had the newest data for a while.
pub(super) fn old() -> String {
    let mut p = Page(String::new());
    p.gauge("kalkidb_replica_data_old", OLD, "", 1.0);
    p.0
}
const OLD: &str = "1 while this member of the set has not had the newest data for a while. It may not know then who may see the other numbers, and leaves them out.";
/// Every command that has run at least once.
fn commands(p: &mut Page, status: &[u8]) {
    let all: Vec<_> = get_path(status, b"metrics.commands").iter().flat_map(|c| c.items()).filter(|c| c.t == DOC && opt_int(c.v, "total", 0) > 0).collect();
    for (name, help, field) in [("kalkidb_commands_total", "Commands by their name.", "total"), ("kalkidb_commands_failed_total", "Commands that ended with an error, by their name.", "failed")] {
        p.family(name, "counter", help);
        all.iter().for_each(|c| p.sample(name, &format!("command=\"{}\"", quoted(&String::from_utf8_lossy(c.key))), opt_int(c.v, field, 0) as f64));
    }
}
/// The replica set, as this member sees it.
fn members(p: &mut Page, ask: &mut Ask) {
    let Some(r) = ask(&command(|o| o.i32("replSetGetStatus", 1))) else { return };
    p.gauge("kalkidb_replica_data_old", OLD, "", 0.0);
    p.gauge("kalkidb_replica_primary", "1 if this member is primary.", "", (opt_int(&r, "myState", 0) == 1) as i32 as f64);
    let all: Vec<_> = get(&r, b"members").iter().flat_map(|m| m.items()).map(|m| m.v.to_vec()).collect();
    let written = |m: &[u8]| get(m, b"optimeDate").filter(|e| e.t == DATE).map(|e| e.millis());
    let newest = all.iter().filter_map(|m| written(m)).max().unwrap_or(now_ms());
    let of = |m: &[u8]| format!("member=\"{}\"", quoted(opt_str(m, "name").unwrap_or("")));
    p.family("kalkidb_replica_member_up", "gauge", "1 if this member of the set can be reached.");
    all.iter().for_each(|m| p.sample("kalkidb_replica_member_up", &of(m), number(m, "health").unwrap_or(0.0)));
    p.family("kalkidb_replica_lag_seconds", "gauge", "How far a member is behind the newest write that this one knows of.");
    for m in &all {
        // (an arbiter has no data)
        if let Some(t) = written(m).filter(|_| opt_int(m, "state", 0) != 7) {
            p.sample("kalkidb_replica_lag_seconds", &of(m), (newest - t) as f64 / 1000.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn families_are_whole() {
        let status = doc(|o| {
            o.i64("uptimeMillis", 1500);
            o.doc("opcounters", &doc(|o| o.i64("insert", 7)));
            o.doc(
                "metrics",
                &doc(|o| {
                    o.doc(
                        "commands",
                        &doc(|o| {
                            o.doc(
                                "find",
                                &doc(|o| {
                                    o.i64("failed", 1);
                                    o.i64("total", 3)
                                }),
                            );
                            o.doc(
                                "ping",
                                &doc(|o| {
                                    o.i64("failed", 0);
                                    o.i64("total", 0)
                                }),
                            );
                        }),
                    )
                }),
            );
        });
        let page = write((1, 4), &mut |b| get(b, b"serverStatus").map(|_| status.clone())).unwrap();
        assert!(page.contains("\nkalkidb_uptime_seconds 1.5\n") && page.contains("\nkalkidb_operations_total{type=\"insert\"} 7\n"));
        assert!(page.contains("\nkalkidb_commands_total{command=\"find\"} 3\n") && !page.contains("ping"));
        // each is announced once, and what has no sample isn't
        let names: Vec<_> = page.lines().filter_map(|l| l.strip_prefix("# TYPE ")).collect();
        assert!(names.iter().all(|n| names.iter().filter(|m| *m == n).count() == 1) && !page.contains("kalkidb_errors_total"));
        assert!(write((0, 0), &mut |_| None).is_none());
    }
    #[test]
    fn names_of_families_keep_the_rules() {
        for (name, kind, help, samples) in OF_STATUS {
            assert_eq!(name.ends_with("_total"), *kind == "counter", "{name}");
            assert!(help.ends_with('.') && !samples.is_empty());
        }
        assert_eq!(quoted("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    }
}

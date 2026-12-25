//! Commands around the data: collections, indexes, users and roles, statistics, the profiler and explain.
use crate::mvcc;
use crate::agg::Env;
use crate::auth::{self, On, Scram};
use crate::bson::*;
use crate::cmd::{Cx, Kind, Need, OpInfo, Spec, find_query, hint, op_kind, open_agg, open_cursor, shown};
use crate::err::*;
use crate::exec::{self, find_coll, Cursor, Query, Run, check_live, now_ms};
use crate::expr::json;
use crate::index::Def;
use crate::plan::{Access, Plan};
use crate::query::{self, M};
use crate::{repl, session, txn};
use crate::store::{Catalog, Coll, Data, Db, Profile, Role, User, id_key, put_roles};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering::*};
use std::time::Duration;

/// The MongoDB release whose behaviour clients may expect.
pub const VERSION: &str = "9.0.9";

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "hello" | "isMaster" | "ismaster" => Spec(hello, None, false),
        "ping" => Spec(nothing, None, false),
        "refreshSessions" => Spec(session::refresh, None, false),
        "startSession" => Spec(start_session, Signed, false),
        "endSessions" | "killSessions" => Spec(session::end, None, false),
        "killAllSessions" | "killAllSessionsByPattern" => Spec(session::end_all, Cluster("killAnySession"), false),
        "saslStart" => Spec(sasl_start, None, false),
        "saslContinue" => Spec(sasl_continue, None, false),
        "logout" => Spec(logout, Signed, false),
        "buildInfo" | "buildinfo" => Spec(build_info, Signed, false),
        "whatsmyuri" => Spec(whatsmyuri, None, false),
        "connectionStatus" => Spec(connection_status, None, false),
        "getParameter" => Spec(get_parameter, Cluster("getParameter"), false),
        "setParameter" => Spec(set_parameter, Cluster("setParameter"), false),
        "getCmdLineOpts" => Spec(cmd_line, Cluster("getCmdLineOpts"), false),
        "getLog" => Spec(get_log, Cluster("getLog"), false),
        "hostInfo" => Spec(host_info, Cluster("hostInfo"), false),
        "serverStatus" => Spec(server_status, Cluster("serverStatus"), true),
        "replSetGetStatus" => Spec(repl::status, Cluster("replSetGetStatus"), false),
        "replSetInitiate" => Spec(repl::initiate, Cluster("replSetConfigure"), true),
        "replSetReconfig" => Spec(repl::reconfig, Cluster("replSetConfigure"), true),
        "replSetGetConfig" => Spec(repl::get_config, Cluster("replSetGetConfig"), false),
        "replSetStepDown" => Spec(repl::stepdown, Cluster("replSetStateChange"), true),
        "replSetStepUp" => Spec(repl::stepup, Cluster("replSetStateChange"), true),
        "replSetFreeze" => Spec(repl::freeze, Cluster("replSetStateChange"), false),
        "replSetMaintenance" => Spec(repl::maintenance, Cluster("replSetStateChange"), false),
        "replSetSyncFrom" => Spec(repl::sync_from, Cluster("replSetStateChange"), false),
        "replSetAbortPrimaryCatchUp" => Spec(repl::abort_catch_up, Cluster("replSetStateChange"), false),
        "replSetResizeOplog" => Spec(repl::resize_oplog, Cluster("replSetResizeOplog"), false),
        "replSetGetRBID" => Spec(repl::rollback_id, Cluster("internal"), false),
        "_isSelf" => Spec(repl::is_self, None, false),
        "listDatabases" => Spec(list_databases, Signed, true),
        "listCollections" => Spec(list_collections, Signed, false),
        "listIndexes" => Spec(list_indexes, Ns("listIndexes"), false),
        "collStats" | "collstats" => Spec(coll_stats, Ns("collStats"), true),
        "dbStats" | "dbstats" => Spec(db_stats, Db("dbStats"), true),
        "dataSize" => Spec(data_size, Signed, true),
        "create" => Spec(create, Ns("createCollection"), true),
        "drop" => Spec(drop_coll, Ns("dropCollection"), true),
        "dropDatabase" => Spec(drop_database, Db("dropDatabase"), true),
        "createIndexes" => Spec(create_indexes, Ns("createIndex"), true),
        "dropIndexes" | "deleteIndexes" => Spec(drop_indexes, Ns("dropIndex"), true),
        "collMod" => Spec(coll_mod, Ns("collMod"), true),
        "renameCollection" => Spec(rename, Signed, true),
        "validate" => Spec(validate_coll, Ns("validate"), true),
        "compact" => Spec(compact, Ns("compact"), true),
        "fsync" => Spec(fsync, Cluster("fsync"), true),
        "profile" => Spec(set_profile, Signed, true),
        "currentOp" => Spec(current_op, Signed, true),
        "killOp" => Spec(kill_op, Signed, false),
        "createUser" => Spec(create_user, None, true),
        "updateUser" => Spec(update_user, Signed, true),
        "dropUser" => Spec(drop_user, Db("dropUser"), true),
        "dropAllUsersFromDatabase" => Spec(drop_users, Db("dropUser"), true),
        "grantRolesToUser" | "revokeRolesFromUser" => Spec(user_roles, Signed, true),
        "usersInfo" => Spec(users_info, Signed, true),
        "createRole" => Spec(create_role, Db("createRole"), true),
        "updateRole" => Spec(update_role, Signed, true),
        "dropRole" => Spec(drop_role, Db("dropRole"), true),
        "dropAllRolesFromDatabase" => Spec(drop_roles, Db("dropRole"), true),
        "grantPrivilegesToRole" | "revokePrivilegesFromRole" | "grantRolesToRole" | "revokeRolesFromRole" => Spec(role_parts, Signed, true),
        "rolesInfo" => Spec(roles_info, Signed, true),
        "shutdown" => Spec(shutdown, Cluster("shutdown"), true),
        _ => return Option::None,
    })
}
fn nothing(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    match cx.name {
        "abortTransaction" | "commitTransaction" => err(20, "Transaction numbers are only allowed on a replica set member or mongos"),
        _ => Ok(()),
    }
}

fn start_session(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mut id = random_bytes::<16>();
    id[6] = id[6] & 15 | 0x40;
    id[8] = id[8] & 63 | 0x80;
    let d = o.begin_el(DOC, b"id");
    o.raw(BIN, b"id", &[&[16, 0, 0, 0, 4][..], &id].concat());
    o.end(d);
    o.i32("timeoutMinutes", 30);
    Ok(())
}
// ---- connection and sign-in ----

fn hello(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let old = cx.name != "hello";
    if let Some(a) = get(cx.body, b"client").and_then(|c| get_path(c.v, b"application.name")).and_then(|n| n.as_str()) {
        cx.sess.app = a.chars().take(128).collect();
    }
    let (seen, most) = (get(cx.body, b"topologyVersion").filter(|e| e.t == DOC), get(cx.body, b"maxAwaitTimeMS").and_then(|e| e.as_i64()));
    match (seen, most) {
        (Some(_), None) => return err(31368, "A request with a 'topologyVersion' must include 'maxAwaitTimeMS'"),
        (None, Some(_)) => return err(31368, "A request with 'maxAwaitTimeMS' must include a 'topologyVersion'"),
        (Some(_), Some(m)) if m < 0 => return err(31373, "maxAwaitTimeMS must be a non-negative integer"),
        (Some(v), Some(m)) => {
            // tells of a change as soon as there is one
            if let Some(r) = &cx.srv.repl
                && get(v.v, b"processId").is_some_and(|p| p.v == r.process)
                && opt_int(v.v, "counter", -1) == r.counter.load(Acquire) as i64
                && let Some(wait) = cx.later(Duration::from_millis(m as u64))
            {
                return Err(wait);
            }
        }
        _ => {}
    }
    if opt_bool(cx.body, "helloOk", false) {
        o.bool("helloOk", true);
    }
    match &cx.srv.repl {
        Some(r) => r.hello(cx.srv, old, o),
        None => o.bool(if old { "ismaster" } else { "isWritablePrimary" }, true),
    }
    o.i32("maxBsonObjectSize", crate::store::MAX_DOC as i32);
    o.i32("maxMessageSizeBytes", crate::cmd::MAX_MSG as i32);
    o.i32("maxWriteBatchSize", 100_000);
    o.date("localTime", now_ms());
    o.i32("logicalSessionTimeoutMinutes", 30);
    o.int("connectionId", cx.sess.id);
    o.i32("minWireVersion", 0);
    o.i32("maxWireVersion", 29);
    o.bool("readOnly", false);
    if let Some(u) = opt_str(cx.body, "saslSupportedMechs") {
        // the same for every name, or it would tell which users exist
        if u.contains('.') {
            let a = o.begin_el(ARRAY, b"saslSupportedMechs");
            o.str("0", "SCRAM-SHA-256");
            o.end(a);
        }
    }
    // the first sign-in step may ride along
    let s = opt_doc(cx.body, "speculativeAuthenticate");
    if !is_empty(s) && opt_str(s, "mechanism") == Some("SCRAM-SHA-256") {
        let mark = o.len();
        let d = o.begin_el(DOC, b"speculativeAuthenticate");
        let db = opt_str(s, "db").unwrap_or("admin");
        match Scram::start(&*cx.srv.db.catalog()?, db, s, o) {
            Ok(x) => {
                cx.sess.scram = Some(x);
                o.end(d);
            }
            Err(_) => o.truncate(mark),
        }
    }
    Ok(())
}
fn sasl_start(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.sess.scram = Some(Scram::start(&*cx.srv.db.catalog()?, cx.db, cx.body, o)?);
    Ok(())
}
fn sasl_continue(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(mut s) = cx.sess.scram.take() else { return err(17, "No SASL session state found") };
    let again = s.ok;
    s.step(cx.body, o).inspect_err(|_| {
        // once a second at most: a guessing run must not fill the disk with these
        static LAST: AtomicI64 = AtomicI64::new(0);
        if LAST.swap(now_ms() / 1000, Relaxed) != now_ms() / 1000 {
            eprintln!("sign-in failed for {:?} from {}", s.who(), cx.sess.addr);
        }
    })?;
    if !again {
        let who = s.who();
        // one identity per database, the newest wins
        cx.sess.users.retain(|u| u.1 != who.1);
        cx.sess.users.push(who);
        cx.sess.ver = 0;
        cx.sess.scram = Some(s);
    }
    Ok(())
}
fn logout(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let db = cx.db;
    cx.sess.users.retain(|u| u.1 != db);
    cx.sess.ver = 0;
    Ok(())
}
fn whatsmyuri(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.str("you", &cx.sess.addr);
    Ok(())
}
fn put_users(o: &mut Vec<u8>, key: &str, users: &[(String, String)]) {
    let a = o.begin_el(ARRAY, key.as_bytes());
    for (i, (u, d)) in users.iter().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        o.str("user", u);
        o.str("db", d);
        o.end(x);
    }
    o.end(a);
}
fn connection_status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let show = opt_bool(cx.body, "showPrivileges", false);
    let cat = cx.srv.db.catalog()?;
    let roles: Vec<_> = cat.users.iter().filter(|u| cx.sess.users.iter().any(|x| x.0 == u.name && x.1 == u.db)).flat_map(|u| u.roles.clone()).collect();
    let d = o.begin_el(DOC, b"authInfo");
    put_users(o, "authenticatedUsers", &cx.sess.users);
    put_roles(o, "authenticatedUserRoles", &roles);
    if show {
        auth::put_privs(o, "authenticatedUserPrivileges", &auth::privileges(&cat, &roles));
    }
    o.end(d);
    Ok(())
}

// ---- the server ----

fn build_info(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.str("version", VERSION);
    o.str("gitVersion", concat!("sandpiperdb-", env!("CARGO_PKG_VERSION")));
    o.raw(ARRAY, b"versionArray", &V::array(VERSION.split('.').map(|x| V::i32(x.parse().unwrap_or(0))).chain([V::i32(0)])).b);
    o.raw(ARRAY, b"modules", EMPTY);
    o.str("allocator", "system");
    o.str("javascriptEngine", "none");
    o.i32("bits", 64);
    o.bool("debug", false);
    o.i32("maxBsonObjectSize", crate::store::MAX_DOC as i32);
    o.raw(ARRAY, b"storageEngines", &V::array([V::str("sandpiperdb")]).b);
    Ok(())
}
fn get_parameter(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mark = o.len();
    let all = cx.arg.as_str() == Some("*") || cx.arg.t == DOC && opt_bool(cx.arg.v, "allParameters", false);
    let want = |k: &str| all || get(cx.body, k.as_bytes()).is_some();
    if want("featureCompatibilityVersion") {
        let d = o.begin_el(DOC, b"featureCompatibilityVersion");
        o.str("version", "9.0");
        o.end(d);
    }
    if want("authenticationMechanisms") {
        o.raw(ARRAY, b"authenticationMechanisms", &V::array([V::str("SCRAM-SHA-256")]).b);
    }
    if want("ttlMonitorSleepSecs") {
        o.i32("ttlMonitorSleepSecs", cx.srv.ttl_secs.load(Relaxed) as i32);
    }
    if want("transactionLifetimeLimitSeconds") {
        o.int("transactionLifetimeLimitSeconds", txn::LIFETIME.load(Relaxed) as i64);
    }
    if want("maxTransactionLockRequestTimeoutMillis") {
        o.int("maxTransactionLockRequestTimeoutMillis", txn::LOCK_WAIT.load(Relaxed));
    }
    if want("minSnapshotHistoryWindowInSeconds") {
        o.int("minSnapshotHistoryWindowInSeconds", mvcc::WINDOW.load(Relaxed) as i64);
    }
    if want("localLogicalSessionTimeoutMinutes") {
        o.i32("localLogicalSessionTimeoutMinutes", 30);
    }
    if want("scramSHA256IterationCount") {
        o.i32("scramSHA256IterationCount", auth::ITERATIONS as i32);
    }
    if o.len() == mark { err(72, "no option found to get") } else { Ok(()) }
}
fn set_parameter(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(e) = iter(cx.body).skip(1).find(|e| matches!(e.key, b"transactionLifetimeLimitSeconds" | b"maxTransactionLockRequestTimeoutMillis" | b"minSnapshotHistoryWindowInSeconds")) {
        let name = String::from_utf8_lossy(e.key);
        let Some(n) = e.as_i64() else { return bad(format!("Failed validating {name}: Unable to coerce value to integral type")) };
        if name.starts_with("min") {
            if n < 0 {
                return bad(format!("Invalid value for parameter {name}: {n} is not greater than or equal to 0"));
            }
            o.int("was", mvcc::WINDOW.swap(n as u64, Relaxed) as i64);
        } else if name.starts_with("transaction") {
            if n < 1 {
                return bad(format!("Invalid value for parameter {name}: {n} is not greater than or equal to 1"));
            }
            o.int("was", txn::LIFETIME.swap(n as u64, Relaxed) as i64);
        } else {
            o.int("was", txn::LOCK_WAIT.swap(n, Relaxed));
        }
        return Ok(());
    }
    match get(cx.body, b"ttlMonitorSleepSecs").and_then(|t| t.as_i64()) {
        Some(t) if t > 0 => {
            o.i32("was", cx.srv.ttl_secs.swap(t as u64, Relaxed) as i32);
            Ok(())
        }
        _ => err(72, "attempted to set unrecognized parameter"),
    }
}
fn cmd_line(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.raw(ARRAY, b"argv", &V::array(std::env::args().map(|a| V::str(&a))).b);
    o.doc("parsed", EMPTY);
    Ok(())
}
fn get_log(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.arg.as_str() == Some("*") {
        o.raw(ARRAY, b"names", &V::array([V::str("global"), V::str("startupWarnings")]).b);
        return Ok(());
    }
    o.i32("totalLinesWritten", 0);
    o.raw(ARRAY, b"log", EMPTY);
    Ok(())
}
pub fn host() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map_or("localhost".into(), |s| s.trim().into())
}
fn proc_kb(file: &str, key: &str) -> i64 {
    let t = std::fs::read_to_string(file).unwrap_or_default();
    t.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}
fn host_info(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let d = o.begin_el(DOC, b"system");
    o.date("currentTime", now_ms());
    o.str("hostname", &host());
    o.i32("cpuAddrSize", 64);
    o.int("memSizeMB", proc_kb("/proc/meminfo", "MemTotal:") >> 10);
    o.int("numCores", std::thread::available_parallelism().map_or(1, |n| n.get()) as i64);
    o.str("cpuArch", std::env::consts::ARCH);
    o.end(d);
    let d = o.begin_el(DOC, b"os");
    o.str("type", "Linux");
    o.str("name", "Linux");
    o.end(d);
    o.doc("extra", EMPTY);
    Ok(())
}
fn server_status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let srv = cx.srv;
    let up = srv.db.started.elapsed();
    o.str("host", &format!("{}:{}", host(), srv.port));
    o.str("version", VERSION);
    o.str("process", "mongod");
    o.i64("pid", std::process::id() as i64);
    o.f64("uptime", up.as_secs() as f64);
    o.i64("uptimeMillis", up.as_millis() as i64);
    o.i64("uptimeEstimate", up.as_secs() as i64);
    o.date("localTime", now_ms());
    let d = o.begin_el(DOC, b"connections");
    let n = srv.conns.load(Relaxed);
    o.int("current", n);
    o.int("available", srv.max_conns - n);
    o.int("rejected", srv.refused.load(Relaxed));
    o.int("totalCreated", srv.conns_made.load(Relaxed));
    o.int("active", srv.ops.lock().unwrap().len() as i64);
    o.end(d);
    let (mut net, mut ops) = ([0u64; 3], [0u64; 6]);
    for s in srv.stats.lock().unwrap().iter().map(|s| &**s).chain([&srv.retired]) {
        for (a, b) in net.iter_mut().zip([&s.bytes_in, &s.bytes_out, &s.requests]) {
            *a += b.load(Relaxed);
        }
        ops.iter_mut().zip(&s.ops).for_each(|(a, b)| *a += b.load(Relaxed));
    }
    let d = o.begin_el(DOC, b"network");
    for (k, v) in ["bytesIn", "bytesOut", "numRequests"].iter().zip(net) {
        o.i64(k, v as i64);
    }
    o.end(d);
    let d = o.begin_el(DOC, b"opcounters");
    for (k, v) in ["insert", "query", "update", "delete", "getmore", "command"].iter().zip(ops) {
        o.i64(k, v as i64);
    }
    o.end(d);
    if let Some(r) = &srv.repl {
        let s = &srv.db.sessions;
        let (_, open, idle) = s.count();
        let d = o.begin_el(DOC, b"transactions");
        for (k, n) in [("currentActive", open - idle), ("currentInactive", idle), ("currentOpen", open)] {
            o.i64(k, n as i64);
        }
        for (k, n) in [("totalAborted", &s.aborted), ("totalCommitted", &s.committed), ("totalStarted", &s.started)] {
            o.i64(k, n.load(Relaxed) as i64);
        }
        for k in ["totalPrepared", "totalPreparedThenCommitted", "totalPreparedThenAborted", "currentPrepared"] {
            o.i64(k, 0); // only shards prepare
        }
        o.end(d);
        let d = o.begin_el(DOC, b"repl");
        r.hello(srv, false, o);
        o.end(d);
    }
    let d = o.begin_el(DOC, b"mem");
    o.i32("bits", 64);
    o.int("resident", proc_kb("/proc/self/status", "VmRSS:") >> 10);
    o.int("virtual", proc_kb("/proc/self/status", "VmSize:") >> 10);
    o.bool("supported", true);
    o.end(d);
    let d = o.begin_el(DOC, b"storageEngine");
    o.str("name", "sandpiperdb");
    o.bool("supportsCommittedReads", false);
    o.bool("persistent", true);
    o.end(d);
    // the memory this server holds, under the names monitoring tools look for
    let used = proc_kb("/proc/self/status", "RssAnon:") << 10;
    let d = o.begin_el(DOC, b"wiredTiger");
    let c = o.begin_el(DOC, b"cache");
    o.i64("bytes currently in the cache", used);
    o.i64("maximum bytes configured", proc_kb("/proc/meminfo", "MemTotal:") << 10);
    o.i64("tracked dirty bytes in the cache", srv.db.log.written().saturating_sub(srv.db.log.synced()) as i64);
    o.i64("pages read into cache", major_faults());
    o.i64("pages evicted by application threads", 0);
    o.end(c);
    o.end(d);
    let d = o.begin_el(DOC, b"sandpiperdb");
    let (used, live) = srv.db.log.usage();
    o.i64("logBytes", used as i64);
    o.i64("liveBytes", live as i64);
    o.i64("segmentsCleaned", srv.db.cleaned.load(Relaxed) as i64);
    o.i64("flushes", srv.db.log.fsyncs.load(Relaxed) as i64);
    o.int("openCursors", srv.cursors.lock().unwrap().len() as i64);
    o.end(d);
    Ok(())
}
/// Pages of the data files that had to come from disk.
fn major_faults() -> i64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    s.rsplit(") ").next().and_then(|s| s.split(' ').nth(9)?.parse().ok()).unwrap_or(0)
}
fn shutdown(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.srv.quit.store(true, Release);
    Ok(())
}
fn fsync(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if opt_bool(cx.body, "lock", false) {
        return err(115, "fsync with lock is not supported");
    }
    cx.srv.db.log.sync();
    o.i32("numFiles", 1);
    Ok(())
}

// ---- listings and statistics ----

fn colls(db: &Db, name: &str) -> Res<Vec<Arc<Coll>>> {
    let pre = format!("{name}.");
    Ok(db.catalog()?.colls.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).map(|(_, c)| c.clone()).collect())
}
/// Bytes on disk: documents with their record headers.
fn disk(d: &Data) -> i64 {
    (d.bytes + d.ids.count as u64 * 28) as i64
}
fn index_sizes(d: &Data) -> Vec<(String, i64)> {
    let id = d.ids.mem() + d.by_id.as_ref().map_or(0, |i| i.tree.mem());
    let mut v = vec![("_id_".to_string(), if d.ids.count == 0 { 0 } else { id as i64 })];
    v.extend(d.ready().map(|i| (i.def.name.clone(), i.tree.mem() as i64)));
    v
}
fn put_num(o: &mut Vec<u8>, k: &str, n: i64, scale: i64) {
    o.int(k, n / scale.max(1));
}
fn stats_of(c: &Coll, scale: i64, o: &mut Vec<u8>) {
    let d = c.read();
    o.str("ns", &c.ns);
    put_num(o, "size", d.bytes as i64, scale);
    o.int("count", d.ids.count as i64);
    if d.ids.count > 0 {
        o.int("avgObjSize", (d.bytes / d.ids.count as u64) as i64);
    }
    o.i32("numOrphanDocs", 0);
    put_num(o, "storageSize", disk(&d), scale);
    o.i32("freeStorageSize", 0);
    o.bool("capped", c.capped.is_some());
    if let Some((s, m)) = c.capped {
        o.int("maxSize", s);
        o.int("max", m);
    }
    let sizes = index_sizes(&d);
    let total: i64 = sizes.iter().map(|x| x.1).sum();
    o.int("nindexes", sizes.len() as i64);
    o.raw(ARRAY, b"indexBuilds", &V::array(d.idx.iter().filter(|i| !i.done()).map(|i| V::str(&i.def.name))).b);
    put_num(o, "totalIndexSize", total, scale);
    let x = o.begin_el(DOC, b"indexSizes");
    sizes.iter().for_each(|(n, s)| put_num(o, n, *s, scale));
    o.end(x);
    put_num(o, "totalSize", total + disk(&d), scale);
    o.int("scaleFactor", scale);
}
fn coll_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    let scale = opt_int(cx.body, "scale", 1);
    match cx.srv.db.coll(&ns)? {
        Some(c) => stats_of(&c, scale, o),
        None => {
            o.str("ns", &ns);
            for k in ["size", "count", "numOrphanDocs", "storageSize", "totalSize", "nindexes", "totalIndexSize"] {
                o.i32(k, 0);
            }
            o.doc("indexSizes", EMPTY);
            o.int("scaleFactor", scale);
        }
    }
    Ok(())
}
fn data_size(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    let (d, c) = ns.split_once('.').unwrap_or((ns, ""));
    if let Some(k) = ["min", "max", "keyPattern"].iter().find(|k| get(cx.body, k.as_bytes()).is_some_and(|e| !is_empty(e.v))) {
        return err(115, format!("dataSize option '{k}' is not supported"));
    }
    cx.need(On::Ns(d, c), "find")?;
    let (size, n) = cx.srv.db.coll(ns)?.map_or((0, 0), |c| {
        let d = c.read();
        (d.bytes, d.ids.count)
    });
    o.i64("size", size as i64);
    o.i64("numObjects", n as i64);
    Ok(())
}
fn db_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let scale = opt_int(cx.body, "scale", 1).max(1);
    let (mut n, mut objs, mut data, mut store, mut idxs, mut isize) = (0, 0, 0, 0, 0, 0);
    for c in colls(&cx.srv.db, cx.db)? {
        let d = c.read();
        n += 1;
        objs += d.ids.count as i64;
        data += d.bytes as i64;
        store += disk(&d);
        let s = index_sizes(&d);
        idxs += s.len() as i64;
        isize += s.iter().map(|x| x.1).sum::<i64>();
    }
    o.str("db", cx.db);
    o.int("collections", n);
    o.i32("views", 0);
    o.int("objects", objs);
    o.f64("avgObjSize", if objs > 0 { data as f64 / objs as f64 } else { 0.0 });
    o.f64("dataSize", (data / scale) as f64);
    o.f64("storageSize", (store / scale) as f64);
    o.int("indexes", idxs);
    o.f64("indexSize", (isize / scale) as f64);
    o.f64("totalSize", ((store + isize) / scale) as f64);
    o.int("scaleFactor", scale);
    let (used, total) = cx.srv.db.disk_space();
    o.f64("fsUsedSize", (used / scale as u64) as f64);
    o.f64("fsTotalSize", (total / scale as u64) as f64);
    Ok(())
}
fn list_databases(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let all = cx.may(&On::Cluster, "listDatabases");
    let filter = cx.filter(get(cx.body, b"filter"))?;
    let name_only = opt_bool(cx.body, "nameOnly", false);
    let mut sizes: std::collections::BTreeMap<String, i64> = Default::default();
    let list: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().cloned().collect();
    for c in list {
        let d = c.read();
        *sizes.entry(c.db_name().into()).or_default() += disk(&d) + index_sizes(&d).iter().map(|x| x.1).sum::<i64>();
    }
    let a = o.begin_el(ARRAY, b"databases");
    let (mut i, mut total) = (0, 0);
    for (n, s) in sizes {
        if !all && !cx.may(&On::Db(&n), "find") && !cx.sess.privs.iter().any(|p| p.db.as_ref() == Some(&n)) {
            continue;
        }
        let mut x = vec![];
        let d = x.begin();
        x.str("name", &n);
        if !name_only {
            x.i64("sizeOnDisk", s);
            x.bool("empty", false);
        }
        x.end(d);
        if filter.matches(&x) {
            o.raw(DOC, &idx(i), &x);
            i += 1;
            total += s;
        }
    }
    o.end(a);
    if !name_only {
        o.i64("totalSize", total);
        o.i64("totalSizeMb", total >> 20);
    }
    Ok(())
}
fn list_collections(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let name_only = opt_bool(cx.body, "nameOnly", false);
    let mut own = false;
    if !cx.may(&On::Db(cx.db), "listCollections") {
        own = name_only && opt_bool(cx.body, "authorizedCollections", false);
        if !own {
            cx.need(On::Db(cx.db), "listCollections")?;
        }
    }
    let filter = cx.filter(get(cx.body, b"filter"))?;
    let mut v = vec![];
    for c in colls(&cx.srv.db, cx.db)? {
        if own && !cx.may(&On::Ns(cx.db, c.name()), "find") {
            continue;
        }
        let mut x = vec![];
        let d = x.begin();
        x.str("name", c.name());
        x.str("type", "collection");
        if !name_only {
            let p = x.begin_el(DOC, b"options");
            if let Some((s, m)) = c.capped {
                x.bool("capped", true);
                x.int("size", s);
                if m > 0 {
                    x.int("max", m);
                }
            }
            x.end(p);
            let i = x.begin_el(DOC, b"info");
            x.bool("readOnly", false);
            x.raw(BIN, b"uuid", &[&[16, 0, 0, 0, 4][..], &c.uuid].concat());
            x.end(i);
            x.doc("idIndex", &id_spec());
        }
        x.end(d);
        if filter.matches(&x) {
            v.push(x);
        }
    }
    let batch = opt_int(opt_doc(cx.body, "cursor"), "batchSize", i64::MAX) as usize;
    open_cursor(cx, Kind::List(v, 0), format!("{}.$cmd.listCollections", cx.db), batch, false, true, o)
}
fn id_spec() -> Vec<u8> {
    let mut o = Vec::new();
    let d = o.begin();
    o.i32("v", 2);
    o.doc("key", &id_key());
    o.str("name", "_id_");
    o.end(d);
    o
}
fn need_coll(cx: &Cx, what: &str) -> Res<Arc<Coll>> {
    let ns = cx.ns()?;
    cx.srv.db.coll(&ns)?.map_or_else(|| err(NS_NOT_FOUND, format!("{what}{ns}")), Ok)
}
fn list_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let c = need_coll(cx, "ns does not exist: ")?;
    let mut v = vec![id_spec()];
    v.extend(c.look()?.ready().map(|i| i.def.to_doc()));
    let batch = opt_int(opt_doc(cx.body, "cursor"), "batchSize", i64::MAX) as usize;
    open_cursor(cx, Kind::List(v, 0), c.ns.clone(), batch, false, true, o)
}
/// The documents of $collStats, $indexStats and $currentOp.
pub fn source(cx: &mut Cx, name: &str, e: &El, from: Option<&str>) -> Res<Vec<u8>> {
    let mut o = vec![];
    let me = format!("{}:{}", host(), cx.srv.port);
    let coll = || -> Res<Arc<Coll>> {
        let ns = format!("{}.{}", cx.db, from.unwrap_or(""));
        cx.srv.db.coll(&ns)?.map_or_else(|| err(NS_NOT_FOUND, format!("Collection [{ns}] not found.")), Ok)
    };
    match name {
        "$collStats" => {
            let c = coll()?;
            let d = o.begin();
            o.str("ns", &c.ns);
            o.str("host", &me);
            o.date("localTime", now_ms());
            if get(e.v, b"storageStats").is_some() {
                let x = o.begin_el(DOC, b"storageStats");
                stats_of(&c, opt_int(opt_doc(e.v, "storageStats"), "scale", 1), &mut o);
                o.end(x);
            }
            if get(e.v, b"count").is_some() {
                o.int("count", c.look()?.ids.count as i64);
            }
            o.end(d);
        }
        "$indexStats" => {
            let Ok(c) = coll() else { return Ok(o) };
            let d = c.read();
            let mut one = |name: &str, key: &[u8], ops: u64, since: i64, spec: &[u8]| {
                let x = o.begin();
                o.str("name", name);
                o.doc("key", key);
                o.str("host", &me);
                let a = o.begin_el(DOC, b"accesses");
                o.i64("ops", ops as i64);
                o.date("since", since);
                o.end(a);
                o.doc("spec", spec);
                o.end(x);
            };
            let start = now_ms() - cx.srv.db.started.elapsed().as_millis() as i64;
            one("_id_", &id_key(), d.by_id.as_ref().map_or(0, |i| i.uses.load(Relaxed)), start, &id_spec());
            for i in d.ready() {
                one(&i.def.name, &i.def.key_doc, i.uses.load(Relaxed), i.since, &i.def.to_doc());
            }
        }
        "$currentOp" => {
            let all = opt_bool(e.v, "allUsers", false);
            if all || cx.srv.auth && cx.sess.users.is_empty() {
                cx.need(On::Cluster, "inprog")?;
            }
            for i in ops(cx, all) {
                op_doc(&i, &me, &mut o);
            }
            if opt_bool(e.v, "idleSessions", true) {
                idle_docs(cx, all, &me, &mut o);
            }
        }
        _ => {}
    }
    Ok(o)
}
fn ops(cx: &Cx, all: bool) -> Vec<Arc<OpInfo>> {
    cx.srv.ops.lock().unwrap().values().filter(|i| all || !cx.srv.auth || i.users == cx.sess.users).cloned().collect()
}
/// The open transactions that wait for their client.
fn idle_docs(cx: &Cx, all: bool, me: &str, o: &mut Vec<u8>) {
    let mine = txn::user_of(&cx.sess.users);
    for (k, num, since) in cx.srv.db.sessions.idle() {
        if !all && cx.srv.auth && k[16..] != mine[..] {
            continue;
        }
        let d = o.begin();
        o.str("type", "idleSession");
        o.str("host", me);
        o.str("desc", "inactive transaction");
        let s = o.begin_el(DOC, b"lsid");
        o.raw(BIN, b"id", &[&[16, 0, 0, 0, 4][..], &k[..16]].concat());
        o.raw(BIN, b"uid", &[&[32, 0, 0, 0, 0][..], &k[16..]].concat());
        o.end(s);
        let t = o.begin_el(DOC, b"transaction");
        let p = o.begin_el(DOC, b"parameters");
        o.i64("txnNumber", num);
        o.i32("txnRetryCounter", 0);
        o.bool("autocommit", false);
        o.end(p);
        o.i64("timeOpenMicros", since.elapsed().as_micros() as i64);
        o.end(t);
        o.bool("waitingForLock", false);
        o.bool("active", false);
        o.end(d);
    }
}
fn op_doc(i: &OpInfo, me: &str, o: &mut Vec<u8>) {
    let d = o.begin();
    o.str("type", "op");
    o.str("host", me);
    o.str("desc", &format!("conn{}", i.conn));
    o.int("connectionId", i.conn);
    o.str("client", &i.addr);
    if !i.app.is_empty() {
        o.str("appName", &i.app);
    }
    o.bool("active", true);
    let us = i.start.elapsed();
    let at = crate::date::Zone::get("UTC").and_then(|z| crate::date::format("%Y-%m-%dT%H:%M:%S.%L+00:00", now_ms() - us.as_millis() as i64, &z)).unwrap_or_default();
    o.str("currentOpTime", &at);
    if !i.users.is_empty() {
        put_users(o, "effectiveUsers", &i.users);
    }
    o.int("opid", i.id);
    o.i64("secs_running", us.as_secs() as i64);
    o.i64("microsecs_running", us.as_micros() as i64);
    o.str("op", i.kind);
    o.str("ns", &i.ns);
    o.doc("command", &i.command);
    o.i32("numYields", 0);
    o.bool("waitingForLock", false);
    if i.killed.load(Relaxed) {
        o.bool("killPending", true);
    }
    o.end(d);
}
fn current_op(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let own = opt_bool(cx.body, "$ownOps", false);
    if !own {
        cx.need(On::Cluster, "inprog")?;
    }
    let me = format!("{}:{}", host(), cx.srv.port);
    // everything that is not an option of its own is a test for the operations
    let mut f = vec![];
    let d = f.begin();
    iter(cx.body).skip(1).filter(|e| !crate::cmd::generic(e.key) && !matches!(e.key, b"$ownOps" | b"$all" | b"$truncateOps")).for_each(|e| f.el(&e));
    f.end(d);
    let f = query::parse(&f)?;
    let a = o.begin_el(ARRAY, b"inprog");
    let mut n = 0;
    for i in ops(cx, !own) {
        let mut x = vec![];
        op_doc(&i, &me, &mut x);
        if f.matches(&x) {
            o.raw(DOC, &idx(n), &x);
            n += 1;
        }
    }
    o.end(a);
    Ok(())
}
fn kill_op(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(id) = get(cx.body, b"op").and_then(|e| e.as_i64()) else { return err(PARSE, "Did not provide \"op\" field") };
    let op = cx.srv.ops.lock().unwrap().get(&id).cloned();
    if !op.as_ref().is_some_and(|i| !cx.sess.users.is_empty() && i.users == cx.sess.users) {
        cx.need(On::Cluster, "killop")?;
    }
    if let Some(i) = op {
        i.killed.store(true, Relaxed);
    }
    o.str("info", "attempting to kill op");
    Ok(())
}
fn validate_coll(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let c = need_coll(cx, "Collection '")?;
    let db = &cx.srv.db;
    let d = c.read();
    let mut errors = vec![];
    for rid in 0..d.ids.loc.len() as u32 {
        let Some(doc) = d.doc(&db.log, rid) else { continue };
        let ok = validate(doc, 0).is_some_and(|v| v.len() == doc.len()) && get(doc, b"_id").is_some_and(|id| d.find_id(&db.log, &id) == Some(rid));
        if !ok {
            errors.push(V::str(&format!("record {rid} is damaged or cannot be found by its _id")));
        }
    }
    let mut keys = vec![("_id_".to_string(), d.ids.count)];
    for i in d.ready() {
        // every key an index should have, and no others
        let (mut n, mut b) = (0, vec![]);
        for rid in 0..d.ids.loc.len() as u32 {
            let Some(doc) = d.doc(&db.log, rid) else { continue };
            for mut k in i.keys(doc)?.v {
                k.extend_from_slice(&rid.to_be_bytes());
                n += 1;
                if !i.tree.read(i.tree.seek(&k), &mut b) || b != k {
                    errors.push(V::str(&format!("index {} misses a key of record {rid}", i.def.name)));
                }
            }
        }
        if n != i.tree.len {
            errors.push(V::str(&format!("index {} has {} keys, expected {n}", i.def.name, i.tree.len)));
        }
        keys.push((i.def.name.clone(), n));
    }
    o.str("ns", &c.ns);
    o.bool("valid", errors.is_empty());
    o.int("nInvalidDocuments", 0);
    o.int("nrecords", d.ids.count as i64);
    o.int("nIndexes", keys.len() as i64);
    let k = o.begin_el(DOC, b"keysPerIndex");
    keys.iter().for_each(|(n, c)| o.int(n, *c as i64));
    o.end(k);
    o.raw(ARRAY, b"warnings", EMPTY);
    errors.truncate(100);
    o.raw(ARRAY, b"errors", &V::array(errors).b);
    Ok(())
}
fn compact(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    need_coll(cx, "collection does not exist: ")?;
    let before = cx.srv.db.log.usage().0;
    cx.srv.db.tidy()?;
    o.i64("bytesFreed", before.saturating_sub(cx.srv.db.log.usage().0) as i64);
    Ok(())
}

// ---- collections and indexes ----

fn create(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    let b = cx.body;
    for k in ["viewOn", "timeseries", "clusteredIndex", "encryptedFields", "expireAfterSeconds", "changeStreamPreAndPostImages"] {
        if get(b, k.as_bytes()).is_some_and(|e| !(e.t == DOC && !iter(e.v).any(|x| x.truthy()))) {
            return err(115, format!("create option '{k}' is not supported"));
        }
    }
    if get(b, b"validator").is_some_and(|v| v.t == DOC && !is_empty(v.v)) {
        return err(115, "document validation is not supported");
    }
    let capped = if opt_bool(b, "capped", false) {
        match get(b, b"size").and_then(|s| s.as_i64()) {
            Some(s) if s > 0 => Some((s.max(4096), opt_int(b, "max", 0))),
            _ => return err(72, "the 'size' field is required when 'capped' is true"),
        }
    } else {
        None
    };
    if cx.run.view.is_some() {
        if find_coll(&cx.srv.db, &cx.run, &ns)?.is_some() {
            return err(48, format!("Collection {ns} already exists."));
        }
        return cx.run.view.as_ref().unwrap().txn.as_ref().unwrap().make(&cx.srv.db, &ns, capped).map(|_| ());
    }
    if cx.srv.db.coll(&ns)?.is_some_and(|c| c.capped != capped) {
        return err(48, format!("namespace {ns} already exists, but with different options"));
    }
    cx.srv.db.create(&ns, capped).map(|_| ())
}
fn drop_coll(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if cx.arg.as_str() == Some("system.profile") && cx.srv.db.profiles.read().unwrap().get(cx.db).is_some_and(|p| p.level > 0) {
        return err(20, "turn off profiling before dropping system.profile collection");
    }
    if let Some(n) = cx.srv.db.drop_coll(&ns)? {
        o.int("nIndexesWas", n as i64);
        o.str("ns", &ns);
    }
    Ok(())
}
fn drop_database(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.srv.db.drop_db(cx.db)? {
        o.str("dropped", cx.db);
    }
    Ok(())
}
fn rename(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (Some(from), Some(to)) = (cx.arg.as_str(), opt_str(cx.body, "to")) else { return err(PARSE, "renameCollection needs a source and 'to'") };
    let split = |n: &str| n.split_once('.').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
    let ((fd, fc), (td, tc)) = (split(from), split(to));
    let replace = opt_bool(cx.body, "dropTarget", false);
    if fd == td && cx.may(&On::Db(&fd), "renameCollectionSameDB") {
        // it must not turn a collection the user cannot read into one that they can
        if !cx.may(&On::Ns(&fd, &fc), "find") && cx.may(&On::Ns(&td, &tc), "find") {
            cx.need(On::Ns(&fd, &fc), "find")?;
        }
    } else {
        cx.need(On::Ns(&fd, &fc), "find")?;
        cx.need(On::Ns(&fd, &fc), "dropCollection")?;
        cx.need(On::Ns(&td, &tc), "insert")?;
        cx.need(On::Ns(&td, &tc), "createIndex")?;
    }
    if replace {
        cx.need(On::Ns(&td, &tc), "dropCollection")?;
    }
    if tc.is_empty() || tc.contains('$') {
        return err(73, format!("Invalid target namespace: {to}"));
    }
    cx.srv.db.rename(from, to, replace)
}
/// Is there already an index like this one? Some(true): the very same; an error: one that clashes.
fn compare(have: &Def, new: &Def) -> Res<bool> {
    let ident = |d: &Def| (d.key_doc.clone(), d.partial.as_ref().map(|p| p.0.clone()), d.unique, d.sparse);
    let (same, opts) = (ident(have) == ident(new), have.ttl == new.ttl);
    let show = |d: &Def| json(&El { t: DOC, key: b"", v: &d.to_doc() });
    let both = || format!("Requested index: {}, existing index: {}", show(new), show(have));
    if have.name == new.name {
        if !same {
            return err(
                86,
                format!("An existing index has the same name as the requested index. When index names are not specified, they are auto generated and can cause conflicts. Please refer to our documentation. {}", both()),
            );
        }
        if !opts {
            return err(85, format!("An equivalent index already exists with the same name but different options. {}", both()));
        }
        return Ok(true);
    }
    if same {
        return err(85, if opts { format!("Index already exists with a different name: {}", have.name) } else { format!("An equivalent index already exists with a different name and options. {}", both()) });
    }
    Ok(false)
}
/// What an index specification may hold. Options for kinds of index there are none of here have no effect in MongoDB either.
const INDEX_OPTIONS: &[&str] = &[
    "key", "name", "unique", "sparse", "partialFilterExpression", "expireAfterSeconds", "hidden", "v", "ns", "background", "storageEngine", "weights", "default_language", "language_override", "textIndexVersion",
    "2dsphereIndexVersion", "bits", "min", "max", "bucketSize", "collation", "wildcardProjection", "prepareUnique", "dropDups", "clustered", "originalSpec", "coarsestIndexedLevel", "finestIndexedLevel",
];
fn create_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if cx.arg.as_str().unwrap().starts_with("system.") {
        return err(73, format!("cannot create an index on {ns}"));
    }
    let db = &cx.srv.db;
    let specs: Vec<&[u8]> = cx.docs("indexes").or_else(|e| if e.code == 16 { bad("Must specify at least one index to create") } else { Err(e) })?.0.collect();
    let lax = opt_bool(cx.body, "ignoreUnknownIndexOptions", false);
    for s in &specs {
        if let Some(e) = iter(s).find(|e| !lax && !INDEX_OPTIONS.contains(&&String::from_utf8_lossy(e.key)[..])) {
            return err(197, format!("The field '{}' is not valid for an index specification", String::from_utf8_lossy(e.key)));
        }
        if opt_str(s, "name").is_none() {
            return err(PARSE, "The 'name' field is a required property of an index specification");
        }
        Def::parse(s)?;
    }
    let own = cx.run.view.as_ref().and_then(|v| v.txn.clone());
    let made = own.is_some() || db.coll(&ns)?.is_none();
    let c = cx.coll_or_new(&ns)?;
    if let Some(t) = &own
        && (!t.made.lock().unwrap().contains_key(&ns) || t.over(c.id).is_some_and(|o| !o.docs.is_empty()))
    {
        return err(263, format!("Cannot create new indexes on existing collection {ns} in a multi-document transaction."));
    }
    if own.is_none() {
        drop(db.take(&c)?); // what open transactions have written was not checked against a new index
    }
    let had: Vec<String> = c.read().ready().map(|i| i.def.name.clone()).collect();
    let before = had.len() + 1;
    for s in specs {
        let new = Def::parse(s)?;
        if new.key_doc == id_key() {
            continue;
        }
        if new.name == "_id_" {
            return err(86, "The index name '_id_' is reserved for the _id index");
        }
        // stored later with the catalog, so it must survive being written and read
        if too_deep(&new.to_doc()) {
            return err(15, "the index specification is nested too deeply");
        }
        c.build_index(&db.log, new, compare, &mut || cx.run.tick(0))?;
    }
    let saved = if own.is_some() { Ok(()) } else { db.save(&db.change_catalog()) };
    if let Err(e) = saved {
        let mut d = c.write();
        d.idx.retain(|i| !i.done() || had.contains(&i.def.name));
        c.note(&d);
        return Err(e);
    }
    let after = c.read().ready().count() + 1;
    if own.is_none() && after != before {
        c.altered.store(db.log.last().ts, Release);
    }
    o.int("numIndexesBefore", before as i64);
    o.int("numIndexesAfter", after as i64);
    o.bool("createdCollectionAutomatically", made);
    if before != after && cx.srv.repl.is_some() {
        o.str("commitQuorum", "votingMembers");
    }
    if before == after {
        o.str("note", "all indexes already exist");
    }
    Ok(())
}
fn find_index(d: &Data, e: &El) -> Option<String> {
    match e.t {
        DOC => d.ready().find(|i| i.def.key_doc == e.v).map(|i| i.def.name.clone()),
        _ => d.ready().find(|i| Some(&i.def.name[..]) == e.as_str()).map(|i| i.def.name.clone()),
    }
}
fn drop_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let c = need_coll(cx, "ns not found ")?;
    let Some(which) = get(cx.body, b"index") else { return err(40414, "BSON field 'dropIndexes.index' is missing but a required field") };
    drop(cx.srv.db.take(&c)?); // open transactions that wrote here end first
    let was;
    {
        let mut d = c.write();
        check_live(&c)?;
        was = d.ready().count() + 1;
        let one = [which];
        let list: Vec<El> = if which.t == ARRAY { iter(which.v).collect() } else { one.to_vec() };
        if which.as_str() == Some("*") {
            d.idx.retain(|i| !i.done());
        } else {
            let mut gone = vec![];
            for e in list {
                if e.as_str() == Some("_id_") || e.t == DOC && e.v == id_key() {
                    return err(72, "cannot drop _id index");
                }
                match find_index(&d, &e) {
                    Some(n) => gone.push(n),
                    None if e.t == DOC => return err(27, format!("can't find index with key: {}", json(&e))),
                    None => {}
                }
            }
            d.idx.retain(|i| !gone.contains(&i.def.name));
        }
        c.note(&d);
    }
    let cat = cx.srv.db.change_catalog();
    cx.srv.db.save(&cat)?;
    c.altered.store(cx.srv.db.log.last().ts, Release);
    o.int("nIndexesWas", was as i64);
    Ok(())
}
fn coll_mod(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let c = need_coll(cx, "ns does not exist: ")?;
    for k in ["validator", "viewOn", "timeseries", "cappedSize", "cappedMax", "expireAfterSeconds", "changeStreamPreAndPostImages", "dryRun"] {
        if get(cx.body, k.as_bytes()).is_some_and(|e| if e.t == DOC { iter(e.v).any(|x| x.truthy()) } else { e.truthy() }) {
            return err(115, format!("collMod option '{k}' is not supported"));
        }
    }
    let Some(i) = get(cx.body, b"index").filter(|i| i.t == DOC) else { return Ok(()) };
    for e in iter(i.v) {
        match e.key {
            b"name" | b"keyPattern" | b"hidden" | b"expireAfterSeconds" => {}
            b"unique" | b"prepareUnique" | b"forceNonUnique" => return err(115, format!("changing an index's '{}' is not supported", String::from_utf8_lossy(e.key))),
            k => return err(40415, format!("BSON field 'collMod.index.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    {
        let mut d = c.write();
        check_live(&c)?;
        let by = match (get(i.v, b"name"), get(i.v, b"keyPattern")) {
            (Some(n), None) => n,
            (None, Some(k)) => k,
            _ => return err(72, "Must specify either index name or key pattern"),
        };
        let Some(n) = find_index(&d, &by) else {
            return err(27, format!("cannot find index {} for ns {}", if by.t == DOC { json(&by) } else { by.as_str().unwrap_or("").into() }, c.ns));
        };
        let ix = d.idx.iter_mut().find(|i| i.def.name == n).unwrap();
        if let Some(t) = get(i.v, b"expireAfterSeconds") {
            if !t.is_num() || t.as_f64() < 0.0 || t.as_f64() > i32::MAX as f64 {
                return err(72, "TTL index 'expireAfterSeconds' option must be numeric and within an acceptable range");
            }
            if ix.def.key.len() > 1 {
                return err(72, "TTL indexes are single-field indexes, compound indexes do not support TTL");
            }
            let new = t.as_f64() as i64;
            if let Some(old) = ix.def.ttl.replace(new) {
                o.i64("expireAfterSeconds_old", old);
            }
            o.i64("expireAfterSeconds_new", new);
        }
        if let Some(h) = get(i.v, b"hidden") {
            o.bool("hidden_old", ix.def.hidden);
            ix.def.hidden = h.truthy();
            o.bool("hidden_new", ix.def.hidden);
        }
        c.note(&d);
    }
    let cat = cx.srv.db.change_catalog();
    cx.srv.db.save(&cat)
}

// ---- users and roles ----

/// Refused rather than passed over: whoever sets this relies on it.
fn no_restrictions(cx: &Cx) -> Res<()> {
    match get(cx.body, b"authenticationRestrictions") {
        Some(a) if a.t != ARRAY || !is_empty(a.v) => err(115, "'authenticationRestrictions' is not supported"),
        _ => Ok(()),
    }
}
fn password(cx: &Cx) -> Res<Option<(Vec<u8>, Vec<u8>, Vec<u8>)>> {
    if let Some(m) = get(cx.body, b"mechanisms")
        && !m.items().any(|m| m.as_str() == Some("SCRAM-SHA-256"))
    {
        return bad("only the SCRAM-SHA-256 mechanism is supported");
    }
    match get(cx.body, b"pwd") {
        None => Ok(None),
        Some(p) => match p.as_str() {
            Some("") | None => bad("Password must be a non-empty string"),
            Some(_) if !opt_bool(cx.body, "digestPassword", true) => bad("Use of SCRAM-SHA-256 requires undigested passwords"),
            Some(p) => Ok(Some(auth::secrets(p))),
        },
    }
}
/// Changes users or roles and stores that. All or nothing.
fn accounts(cx: &Cx, f: impl FnOnce(&mut Catalog) -> Res<()>) -> Res<()> {
    let mut cat = cx.srv.db.change_catalog();
    let old = (cat.users.clone(), cat.roles.clone());
    let r = f(&mut cat).and_then(|_| cx.srv.db.save(&cat));
    if r.is_err() {
        (cat.users, cat.roles) = old;
    }
    r
}
/// The roles a command names. Handing them out or taking them away needs that right on the database of each.
fn roles_of(cx: &mut Cx, act: &str) -> Res<Option<Vec<(String, String)>>> {
    let Some(r) = get(cx.body, b"roles") else { return Ok(None) };
    if r.t != ARRAY {
        return err(TYPE, format!("BSON field '{}.roles' is the wrong type '{}', expected type 'array'", cx.name, type_name(r.t)));
    }
    let list = auth::role_list(None, Some(r), cx.db)?;
    for (_, db) in &list {
        // "" would ask for the right on every database, which is not what a missing name means
        cx.need(On::Db(if db.is_empty() { "admin" } else { db }), act)?;
    }
    Ok(Some(list))
}
fn known(cat: &Catalog, list: &[(String, String)]) -> Res<()> {
    match list.iter().find(|r| !auth::role_exists(cat, r)) {
        Some(r) => err(31, format!("Could not find role: {}@{}", r.0, r.1)),
        None => Ok(()),
    }
}
fn named(cx: &Cx) -> Res<String> {
    match cx.arg.as_str() {
        Some(n) if !n.is_empty() => Ok(n.into()),
        _ => bad(format!("{} needs a name", cx.name)),
    }
}
fn create_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    no_restrictions(cx)?;
    let name = named(cx)?;
    // the first user may be made from this machine without signing in
    let first = cx.srv.auth && cx.sess.users.is_empty() && cx.sess.local && cx.db == "admin" && cx.srv.db.catalog()?.users.is_empty();
    if !first {
        cx.need(On::Db(cx.db), "createUser")?;
    }
    let Some((salt, stored, server)) = password(cx)? else { return bad("Must provide a 'pwd' field for all user documents, except those with '$external' as the user's source db") };
    if get(cx.body, b"roles").is_none() {
        return bad("\"createUser\" command requires a \"roles\" array");
    }
    let roles = if first { auth::role_list(None, get(cx.body, b"roles"), cx.db)? } else { roles_of(cx, "grantRole")?.unwrap_or_default() };
    accounts(cx, |cat| {
        if first && !cat.users.is_empty() {
            return err(UNAUTHORIZED, "Command createUser requires authentication"); // someone else was first
        }
        if cat.users.iter().any(|u| u.db == cx.db && u.name == name) {
            return err(51003, format!("User \"{name}@{}\" already exists", cx.db));
        }
        known(cat, &roles)?;
        cat.users.push(User { db: cx.db.into(), name, salt, iter: auth::ITERATIONS, stored, server, roles, custom: opt_doc(cx.body, "customData").to_vec() });
        Ok(())
    })
}
fn no_user<T>(name: &str, db: &str) -> Res<T> {
    err(11, format!("User '{name}@{db}' not found"))
}
fn update_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    no_restrictions(cx)?;
    let name = named(cx)?;
    let own = cx.sess.users.iter().any(|u| u.0 == name && u.1 == cx.db);
    if get(cx.body, b"pwd").is_some() && !(own && cx.may(&On::Db(cx.db), "changeOwnPassword")) {
        cx.need(On::Db(cx.db), "changePassword")?;
    }
    if get(cx.body, b"roles").is_some() {
        cx.need(On::Db(""), "revokeRole")?; // a new list takes away whatever it leaves out
    }
    let roles = roles_of(cx, "grantRole")?;
    if get(cx.body, b"customData").is_some() {
        cx.need(On::Db(cx.db), "changeCustomData")?;
    }
    let pw = password(cx)?;
    accounts(cx, |cat| {
        known(cat, roles.as_deref().unwrap_or_default())?;
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name) else { return no_user(&name, cx.db) };
        if let Some((a, b, c)) = pw {
            (u.salt, u.stored, u.server, u.iter) = (a, b, c, auth::ITERATIONS);
        }
        if let Some(r) = roles {
            u.roles = r;
        }
        if let Some(d) = get(cx.body, b"customData").filter(|d| d.t == DOC) {
            u.custom = d.v.to_vec();
        }
        Ok(())
    })
}
fn drop_user(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    accounts(cx, |cat| {
        let Some(i) = cat.users.iter().position(|u| u.db == cx.db && u.name == name) else { return no_user(&name, cx.db) };
        cat.users.remove(i);
        Ok(())
    })
}
fn drop_users(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mut n = 0;
    accounts(cx, |cat| {
        n = cat.users.len();
        cat.users.retain(|u| u.db != cx.db);
        n -= cat.users.len();
        Ok(())
    })?;
    o.int("n", n as i64);
    Ok(())
}
fn user_roles(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    let add = cx.name.starts_with("grant");
    let Some(list) = roles_of(cx, if add { "grantRole" } else { "revokeRole" })? else { return bad(format!("\"{}\" command requires a \"roles\" array", cx.name)) };
    accounts(cx, |cat| {
        known(cat, &list)?;
        let Some(u) = cat.users.iter_mut().find(|u| u.db == cx.db && u.name == name) else { return no_user(&name, cx.db) };
        change_roles(&mut u.roles, list, add);
        Ok(())
    })
}
fn change_roles(have: &mut Vec<(String, String)>, list: Vec<(String, String)>, add: bool) {
    have.retain(|r| !list.contains(r));
    if add {
        have.extend(list);
    }
}
fn users_info(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let secrets = opt_bool(cx.body, "showCredentials", false);
    for (name, db) in auth::asked(&cx.arg, cx.db, "user") {
        let db = db.unwrap_or_default();
        if secrets || !cx.sess.users.iter().any(|u| u.0 == name && u.1 == db) {
            cx.need(On::Db(&db), "viewUser")?;
        }
    }
    auth::users_info(&*cx.srv.db.catalog()?, &cx.arg, cx.db, cx.body, o);
    Ok(())
}
fn roles_info(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    for (_, db) in auth::asked(&cx.arg, cx.db, "role") {
        cx.need(On::Db(&db.unwrap_or_default()), "viewRole")?;
    }
    auth::roles_info(&*cx.srv.db.catalog()?, &cx.arg, cx.db, cx.body, o);
    Ok(())
}
fn priv_docs(cx: &mut Cx, act: &str) -> Res<Option<Vec<Vec<u8>>>> {
    let Some(p) = get(cx.body, b"privileges").filter(|p| p.t == ARRAY) else { return Ok(None) };
    let v: Vec<Vec<u8>> = iter(p.v).map(|x| x.v.to_vec()).collect();
    for p in &v {
        let p = auth::parse_priv(p)?;
        if cx.db != "admin" && (p.cluster || p.db.as_deref() != Some(cx.db)) {
            return bad(format!("Roles on the '{}' database cannot be granted privileges that target other databases or the cluster", cx.db));
        }
        cx.need(On::Db(p.db.as_deref().filter(|_| !p.cluster).unwrap_or("admin")), act)?;
    }
    Ok(Some(v))
}
/// The roles a role is given: outside admin only those of its own database.
fn sub_roles(cx: &mut Cx, act: &str) -> Res<Option<Vec<(String, String)>>> {
    let list = roles_of(cx, act)?;
    if cx.db != "admin" && list.iter().flatten().any(|r| r.1 != cx.db) {
        return bad(format!("Roles on the '{}' database cannot be granted roles from other databases", cx.db));
    }
    Ok(list)
}
fn create_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    no_restrictions(cx)?;
    let name = named(cx)?;
    let Some(privileges) = priv_docs(cx, "grantRole")? else { return bad("\"createRole\" command requires a \"privileges\" array") };
    let roles = sub_roles(cx, "grantRole")?.unwrap_or_default();
    accounts(cx, |cat| {
        let role = (name.clone(), cx.db.to_string());
        if auth::role_exists(cat, &role) && !cat.roles.iter().any(|r| r.name == role.0 && r.db == role.1) {
            return bad("Cannot create roles with the same name as a built-in role");
        }
        if auth::role_exists(cat, &role) {
            return err(51002, format!("Role \"{name}@{}\" already exists", cx.db));
        }
        known(cat, &roles)?;
        cat.roles.push(Role { db: cx.db.into(), name, privileges, roles });
        Ok(())
    })
}
fn no_role<T>(name: &str, db: &str) -> Res<T> {
    err(31, format!("Role '{name}@{db}' not found"))
}
fn update_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    no_restrictions(cx)?;
    let name = named(cx)?;
    cx.need(On::Db(""), "revokeRole")?;
    let (p, roles) = (priv_docs(cx, "grantRole")?, sub_roles(cx, "grantRole")?);
    accounts(cx, |cat| {
        known(cat, roles.as_deref().unwrap_or_default())?;
        let Some(r) = cat.roles.iter_mut().find(|u| u.db == cx.db && u.name == name) else { return no_role(&name, cx.db) };
        if let Some(p) = p {
            r.privileges = p;
        }
        if let Some(x) = roles {
            r.roles = x;
        }
        Ok(())
    })
}
fn role_parts(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    let add = cx.name.starts_with("grant");
    let act = if add { "grantRole" } else { "revokeRole" };
    let (p, list) = (priv_docs(cx, act)?, sub_roles(cx, act)?.unwrap_or_default());
    accounts(cx, |cat| {
        known(cat, &list)?;
        let Some(r) = cat.roles.iter_mut().find(|u| u.db == cx.db && u.name == name) else { return no_role(&name, cx.db) };
        for p in p.iter().flatten() {
            let new = auth::parse_priv(p)?;
            let mut acts = if add { new.acts } else { 0 };
            // one entry for each resource, with all of its actions
            r.privileges.retain(|x| match auth::parse_priv(x) {
                Ok(x) if (&x.db, &x.coll, x.cluster) == (&new.db, &new.coll, new.cluster) => {
                    acts |= if add { x.acts } else { x.acts & !new.acts };
                    false
                }
                _ => true,
            });
            if acts != 0 {
                r.privileges.push(auth::priv_doc(opt_doc(p, "resource"), acts));
            }
        }
        change_roles(&mut r.roles, list, add);
        Ok(())
    })
}
fn drop_role(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = named(cx)?;
    accounts(cx, |cat| {
        let Some(i) = cat.roles.iter().position(|u| u.db == cx.db && u.name == name) else { return no_role(&name, cx.db) };
        cat.roles.remove(i);
        let gone = (name, cx.db.to_string());
        cat.users.iter_mut().for_each(|u| u.roles.retain(|r| *r != gone));
        cat.roles.iter_mut().for_each(|u| u.roles.retain(|r| *r != gone));
        Ok(())
    })
}
fn drop_roles(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mut n = 0;
    accounts(cx, |cat| {
        let gone: Vec<_> = cat.roles.extract_if(.., |r| r.db == cx.db).map(|r| (r.name, r.db)).collect();
        cat.users.iter_mut().for_each(|u| u.roles.retain(|r| !gone.contains(r)));
        cat.roles.iter_mut().for_each(|u| u.roles.retain(|r| !gone.contains(r)));
        n = gone.len();
        Ok(())
    })?;
    o.int("n", n as i64);
    Ok(())
}

// ---- profiler ----

fn set_profile(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let level = cx.arg.as_i64().unwrap_or(-1);
    let asked = |k: &str| get(cx.body, k.as_bytes()).is_some();
    let steers = asked("slowms") || asked("sampleRate");
    let fresh = Profile { level: 0, slow_ms: 100, sample: 1.0, filter: None };
    let was;
    if steers || asked("filter") || (0..=2).contains(&level) {
        cx.need(On::Db(cx.db), "enableProfiler")?;
        if steers {
            cx.need(On::Cluster, "enableProfiler")?; // these also steer the server's own slow query log
        }
        let filter = match get(cx.body, b"filter") {
            Some(f) if f.t == DOC => Some(Some((f.v.to_vec(), query::parse(f.v)?))),
            Some(f) if f.as_str() == Some("unset") => Some(None),
            Some(_) => return bad("Expected an object, or the string 'unset'."),
            None => None,
        };
        let sample = get(cx.body, b"sampleRate").filter(|s| s.is_num()).map(|s| s.as_f64());
        if sample.is_some_and(|s| !(0.0..=1.0).contains(&s)) {
            return bad("'sampleRate' must be between 0.0 and 1.0 inclusive");
        }
        // made here, because a command being recorded may run on a thread that must not make it
        let ns = format!("{}.system.profile", cx.db);
        if level > 0 && cx.srv.db.coll(&ns)?.is_none() {
            cx.srv.db.create(&ns, Some((1 << 20, 0)))?;
        }
        let mut all = cx.srv.db.profiles.write().unwrap();
        let p = all.entry(cx.db.into()).or_insert(fresh);
        was = p.clone();
        p.filter = filter.unwrap_or(p.filter.take());
        p.slow_ms = opt_int(cx.body, "slowms", p.slow_ms);
        p.sample = sample.unwrap_or(p.sample);
        if (0..=2).contains(&level) {
            p.level = level as i32;
        }
        let on = all.values().any(|p| p.level > 0);
        cx.srv.db.profiling.store(on, Relaxed);
    } else {
        if !cx.may(&On::Db(cx.db), "enableProfiler") {
            cx.need(On::Ns(cx.db, "system.profile"), "find")?;
        }
        was = cx.srv.db.profiles.read().unwrap().get(cx.db).cloned().unwrap_or(fresh);
    }
    o.i32("was", was.level);
    o.int("slowms", was.slow_ms);
    o.i32("slowinprogms", 5000);
    o.f64("sampleRate", was.sample);
    if let Some((f, _)) = &was.filter {
        o.doc("filter", f);
        o.str("note", "When a filter expression is set, slowms and sampleRate are not used for profiling and slow-query log lines.");
    }
    Ok(())
}
/// Records a finished command when its database's profiler wants it.
pub fn profile(cx: &mut Cx, took: Duration, len: usize, failed: Option<&Err>) {
    let Some(p) = cx.srv.db.profiles.read().unwrap().get(cx.db).cloned() else { return };
    let ms = took.as_millis() as i64;
    if p.level == 0 || cx.name == "profile" || cx.arg.as_str() == Some("system.profile") || p.level == 1 && p.filter.is_none() && (ms < p.slow_ms || p.sample < 1.0 && crate::expr::random() >= p.sample) {
        return;
    }
    let mut o = vec![];
    let d = o.begin();
    o.raw(OID, b"_id", &crate::update::new_oid());
    o.str("op", op_kind(cx.name));
    o.str("ns", &cx.ns.clone().unwrap_or_else(|| cx.arg.as_str().map_or_else(|| format!("{}.$cmd", cx.db), |c| format!("{}.{c}", cx.db))));
    let c = cx.command.as_deref().unwrap_or(cx.body);
    o.doc("command", &shown(cx.name, c));
    o.int("keysExamined", cx.run.keys as i64);
    o.int("docsExamined", cx.run.docs as i64);
    o.int("nreturned", cx.nret);
    o.int("responseLength", len as i64);
    o.str("protocol", "op_msg");
    o.int("millis", ms);
    if !cx.run.plan.is_empty() {
        o.str("planSummary", &cx.run.plan);
    }
    if let Some(e) = failed {
        o.bool("ok", false);
        o.str("errMsg", &e.msg);
        o.i32("errCode", e.code);
    }
    o.date("ts", now_ms());
    o.str("client", cx.sess.addr.rsplit_once(':').map_or("", |x| x.0));
    if !cx.sess.app.is_empty() {
        o.str("appName", &cx.sess.app);
    }
    put_users(&mut o, "allUsers", &cx.sess.users);
    o.str("user", &cx.sess.users.first().map_or(String::new(), |u| format!("{}@{}", u.0, u.1)));
    o.end(d);
    if p.filter.as_ref().is_some_and(|(_, m)| !m.matches(&o)) {
        return;
    }
    let ns = format!("{}.system.profile", cx.db);
    let db = &cx.srv.db;
    // Losing a profile entry must not fail the command it describes.
    let _ = db.coll(&ns).and_then(|c| c.map_or(Ok(0), |c| c.write().insert(&db.log, &c, &o)));
}

// ---- explain ----

pub fn explain(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.arg.t != DOC {
        return err(TYPE, "explain command requires a nested object");
    }
    let run = opt_str(cx.body, "verbosity").unwrap_or("allPlansExecution") != "queryPlanner";
    explain_of(cx, cx.arg.v, run, o)
}
/// Explains `b`, running it when `run` is set (writes are never carried out).
pub fn explain_of(cx: &mut Cx, b: &[u8], run: bool, o: &mut Vec<u8>) -> Res<()> {
    let Some(first) = iter(b).next() else { return bad("nothing to explain") };
    let name = query::key_str(first.key)?;
    crate::cmd::known(name, b)?;
    get(b, b"collation").map_or(Ok(()), |c| crate::cmd::simple(&c))?;
    let coll = first.as_str().unwrap_or("");
    let ns = format!("{}.{coll}", cx.db);
    cx.need(On::Ns(cx.db, coll), "find")?;
    let start = std::time::Instant::now();
    let mut n = 0;
    let (mut proj, mut q) = (None, Query::default());
    let mut agg = None;
    match name {
        "find" => (q, proj) = find_query(cx, b)?,
        "count" | "distinct" => {
            q.filter = cx.filter(get(b, b"query"))?;
            q.hint = hint(b);
            q.fields = Some(opt_str(b, "key").map(str::to_string).into_iter().collect());
        }
        "findAndModify" | "findandmodify" => {
            q.filter = cx.filter(get(b, b"query"))?;
            q.sort = crate::cmd::sort(b, "sort")?;
        }
        "update" | "delete" => {
            let k = if name == "update" { "updates" } else { "deletes" };
            let s = match get(b, k.as_bytes()) {
                Some(e) if e.t == ARRAY => e.items().next().map(|e| e.v.to_vec()),
                _ => cx.docs(k)?.0.next().map(<[u8]>::to_vec),
            };
            let s = s.unwrap_or(EMPTY.to_vec());
            q.filter = cx.filter(get(&s, b"q"))?;
            q.hint = hint(&s);
        }
        "aggregate" => {
            let (mut a, _) = open_agg(cx, b)?;
            let stages: Vec<Vec<u8>> = get(b, b"pipeline").iter().flat_map(|p| p.items()).map(|s| s.v.to_vec()).collect();
            let info = a.cursor.as_ref().map(|c| (c.q.filter.clone(), c.q.sort.clone(), c.q.limit, c.q.skip, a.covered, c.q.fields.is_some()));
            if run {
                let mut env = Env { db: &cx.srv.db, run: &mut cx.run, dbname: cx.db };
                while a.next(&mut env, 1000)?.is_some() {
                    a.took();
                    n += 1;
                }
            }
            agg = Some((stages, info));
        }
        _ => return err(59, format!("Explain failed due to unknown command: {name}")),
    }
    let c = cx.srv.db.coll(&ns)?;
    let mut shape = Shape { sort: q.sort.clone(), limit: q.limit, skip: q.skip, proj: proj.as_ref().map(|p| p.covered_fields().is_some()), unproject: false };
    if let Some((_, info)) = &agg {
        if let Some((_, sort, limit, skip, _, fields)) = info {
            shape = Shape { sort: sort.clone(), limit: *limit, skip: *skip, proj: fields.then_some(true), unproject: true };
        }
    } else if let Some(c) = &c {
        let mut r = Run { deadline: cx.run.deadline, killed: cx.run.killed.clone(), ..Default::default() };
        let mut cu = Cursor::open(&cx.srv.db, c.clone(), q, &mut r)?;
        if run {
            cu.each(&cx.srv.db, &mut r, &mut |_, _| {
                n += 1;
                Ok(true)
            })?;
        }
        (cx.run.docs, cx.run.keys, cx.run.plan_detail) = (r.docs, r.keys, r.plan_detail);
    }
    let plan = cx.run.plan_detail.clone();
    let body = |o: &mut Vec<u8>, cx: &Cx| {
        let p = o.begin_el(DOC, b"queryPlanner");
        o.str("namespace", &ns);
        o.bool("indexFilterSet", false);
        let w = winning(plan.as_ref(), &shape, c.as_deref(), None);
        o.doc("winningPlan", &w);
        o.raw(ARRAY, b"rejectedPlans", EMPTY);
        o.end(p);
        if run {
            let p = o.begin_el(DOC, b"executionStats");
            o.bool("executionSuccess", true);
            o.int("nReturned", n);
            o.int("executionTimeMillis", start.elapsed().as_millis() as i64);
            o.int("totalKeysExamined", cx.run.keys as i64);
            o.int("totalDocsExamined", cx.run.docs as i64);
            o.doc("executionStages", &winning(plan.as_ref(), &shape, c.as_deref(), Some((n, &cx.run))));
            o.end(p);
        }
    };
    o.str("explainVersion", "1");
    match &agg {
        Some((stages, Some(_))) if stages.iter().any(|s| iter(s).next().is_some_and(|e| !matches!(e.key, b"$match" | b"$sort" | b"$limit" | b"$skip"))) => {
            let a = o.begin_el(ARRAY, b"stages");
            let x = o.begin_el(DOC, b"0");
            let y = o.begin_el(DOC, b"$cursor");
            body(o, cx);
            o.end(y);
            o.end(x);
            let rest = stages.iter().skip_while(|s| iter(s).next().is_some_and(|e| matches!(e.key, b"$match" | b"$sort" | b"$limit" | b"$skip")));
            rest.enumerate().for_each(|(i, s)| o.raw(DOC, &idx(i + 1), s));
            o.end(a);
        }
        _ => body(o, cx),
    }
    o.doc("command", b);
    let d = o.begin_el(DOC, b"serverInfo");
    o.str("host", &host());
    o.i32("port", cx.srv.port as i32);
    o.str("version", VERSION);
    o.end(d);
    Ok(())
}
struct Shape {
    sort: crate::expr::SortSpec,
    limit: i64,
    skip: i64,
    /// Some(simple inclusion?)
    proj: Option<bool>,
    unproject: bool,
}
/// The plan as nested stages, outermost first, the way MongoDB names them.
fn winning(p: Option<&Plan>, s: &Shape, c: Option<&Coll>, ran: Option<(i64, &Run)>) -> Vec<u8> {
    let Some(p) = p else {
        let mut o = vec![];
        let d = o.begin();
        o.str("stage", "EOF");
        o.end(d);
        return o;
    };
    let mut stages: Vec<Vec<u8>> = vec![];
    let mut add = |name: &str, f: &mut dyn FnMut(&mut Vec<u8>)| {
        let mut o = vec![];
        let d = o.begin();
        o.str("stage", name);
        if let Some((n, _)) = ran {
            o.int("nReturned", n);
        }
        f(&mut o);
        o.end(d);
        stages.push(o);
    };
    let covered = matches!(p.access, Access::Index { covered: true, .. });
    if s.limit > 0 {
        add("LIMIT", &mut |o| o.int("limitAmount", s.limit));
    }
    if s.skip > 0 {
        add("SKIP", &mut |o| o.int("skipAmount", s.skip));
    }
    match s.proj {
        _ if covered => add("PROJECTION_COVERED", &mut |_| {}),
        Some(simple) if !s.unproject => add(if simple { "PROJECTION_SIMPLE" } else { "PROJECTION_DEFAULT" }, &mut |_| {}),
        _ => {}
    }
    if !p.sorted {
        add("SORT", &mut |o| {
            let d = o.begin_el(DOC, b"sortPattern");
            s.sort.iter().for_each(|(p, d)| o.i32(&p.s, if *d { -1 } else { 1 }));
            o.end(d);
        });
    }
    let leaf = |a: &Access| -> (bool, Vec<u8>) {
        let mut o = vec![];
        let d = o.begin();
        let mut fetch = true;
        match a {
            Access::Ids(v) if v.len() == 1 => {
                o.str("stage", "IDHACK");
                fetch = false;
            }
            Access::Ids(_) => {
                o.str("stage", "IXSCAN");
                o.doc("keyPattern", &id_key());
                o.str("indexName", "_id_");
            }
            Access::Scan { back } => {
                o.str("stage", "COLLSCAN");
                o.str("direction", if *back { "backward" } else { "forward" });
                fetch = false;
            }
            Access::Index { name, back, key_doc, .. } => {
                o.str("stage", "IXSCAN");
                o.doc("keyPattern", key_doc);
                o.str("indexName", name);
                if let Some(c) = c
                    && let Some(i) = c.read().idx.iter().find(|i| i.def.name == *name)
                {
                    o.bool("isMultiKey", i.multikey);
                    o.bool("isUnique", i.def.unique);
                    o.bool("isSparse", i.def.sparse);
                    o.bool("isPartial", i.def.partial.is_some());
                }
                o.i32("indexVersion", 2);
                o.str("direction", if *back { "backward" } else { "forward" });
                fetch = !covered;
            }
            Access::Or(_) => o.str("stage", "OR"),
        }
        if let Some((_, r)) = ran {
            o.int("keysExamined", r.keys as i64);
            o.int("docsExamined", r.docs as i64);
        }
        if let Access::Or(v) = a {
            let x = o.begin_el(ARRAY, b"inputStages");
            for (i, b) in v.iter().enumerate() {
                let mut e = vec![];
                let y = e.begin();
                e.str("stage", "IXSCAN");
                match b {
                    Access::Index { name, key_doc, .. } => {
                        e.doc("keyPattern", key_doc);
                        e.str("indexName", name);
                    }
                    _ => {
                        e.doc("keyPattern", &id_key());
                        e.str("indexName", "_id_");
                    }
                }
                e.end(y);
                o.raw(DOC, &idx(i), &e);
            }
            o.end(x);
        }
        o.end(d);
        (fetch, o)
    };
    let (fetch, mut inner) = leaf(&p.access);
    if fetch {
        add("FETCH", &mut |_| {});
    }
    while let Some(mut outer) = stages.pop() {
        outer.pop(); // the end mark
        outer.raw(DOC, b"inputStage", &inner);
        outer.end(0);
        inner = outer;
    }
    inner
}

// ---- in the background ----

/// Deletes documents whose TTL index says they are over.
pub fn expire(db: &Db) {
    crate::expr::set_now(now_ms());
    let Ok(cat) = db.catalog() else { return };
    let all: Vec<Arc<Coll>> = cat.colls.values().cloned().collect();
    drop(cat);
    for c in all {
        crate::work::begin(false, None, vec![]);
        let due: Vec<(String, i64, Vec<M>)> = c.read().ready().filter_map(|i| Some((i.def.key[0].0.s.clone(), i.def.ttl?, i.def.partial.iter().map(|p| p.1.clone()).collect()))).collect();
        for (field, secs, mut f) in due {
            let mut run = Run::default();
            f.push(M::Path(query::Path::new(&field), query::P::Cmp(query::Cmp::Lte, V::date(now_ms() - secs * 1000))));
            let q = Query { filter: M::And(f), ..Default::default() };
            if let Err(e) = exec::change_many(db, &c, q, &mut run, &mut |d, rid, old| d.remove(rid, old))
                && e.code != exec::MOVED
            {
                eprintln!("ttl: {}: {}", c.ns, e.msg);
            }
        }
    }
}

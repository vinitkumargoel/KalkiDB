//! Commands around the data: collections, indexes, users and roles, statistics, the profiler and explain.
use crate::auth::{self, Scram, X509};
use crate::bson::*;
use crate::check;
use crate::cmd::{Cx, Kind, Need, OpInfo, Spec, Who, op_kind, open_cursor, shown};
use crate::err::*;
use crate::exec::{find_any, check_live, now_ms};
use crate::gate;
use crate::{collation, compress};
use crate::expr::json;
use crate::index::Def;
use crate::oplog;
use crate::options::{self, Check, Options, View, invalid};
use crate::query;
use crate::rights::{self, On};
use crate::seen;
use crate::server::say;
use crate::state;
use crate::status::{self, Event};
use crate::store::{Coll, Data, Db, Profile, id_key, is_id_key, put_roles};
use crate::users;
use crate::waits;
use crate::{member, pull, repl, session, txn};
use std::sync::{Arc, LazyLock};
use std::sync::atomic::{AtomicI64, Ordering::*};
use std::time::Duration;

/// The MongoDB release whose behaviour clients may expect.
pub const VERSION: &str = "9.0.9";

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "hello" | "isMaster" | "ismaster" => Spec(hello, None, false),
        "ping" => Spec(nothing, None, false),
        "refreshSessions" => Spec(session::refresh, Signed, false),
        "startSession" => Spec(start_session, Signed, false),
        "endSessions" | "killSessions" => Spec(session::end, Signed, false),
        "killAllSessions" | "killAllSessionsByPattern" => Spec(session::end_all, Cluster("killAnySession"), false),
        "saslStart" => Spec(sasl_start, None, false),
        "saslContinue" => Spec(sasl_continue, None, false),
        "authenticate" => Spec(authenticate, None, false),
        "rotateCertificates" => Spec(rotate_certificates, Cluster("rotateCertificates"), true),
        "logout" => Spec(logout, Signed, false),
        "whatsmyuri" => Spec(whatsmyuri, Signed, false),
        "connectionStatus" => Spec(connection_status, None, false),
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
        "replSetHeartbeat" => Spec(member::heartbeat, Cluster("internal"), false),
        "replSetRequestVotes" => Spec(member::request_votes, Cluster("internal"), false),
        "replSetUpdatePosition" => Spec(member::update_position, Cluster("internal"), false),
        "_pullRecords" => Spec(pull::pull, Cluster("internal"), false),
        "_commonRecord" => Spec(pull::common, Cluster("internal"), true),
        "_copyData" => Spec(pull::copy, Cluster("internal"), true),
        "appendOplogNote" => Spec(repl::note, Cluster("appendOplogNote"), true),
        "_isSelf" => Spec(repl::is_self, None, false),
        "listDatabases" => Spec(list_databases, Signed, true),
        "listCollections" => Spec(list_collections, Signed, false),
        "listIndexes" => Spec(list_indexes, Ns("listIndexes"), false),
        "collStats" | "collstats" => Spec(coll_stats, Ns("collStats"), true),
        "dbStats" | "dbstats" => Spec(db_stats, Db("dbStats"), true),
        "create" => Spec(create, Signed, true),
        "drop" => Spec(drop_coll, Ns("dropCollection"), true),
        "dropDatabase" => Spec(drop_database, Db("dropDatabase"), true),
        "createIndexes" => Spec(create_indexes, Ns("createIndex"), true),
        "dropIndexes" | "deleteIndexes" => Spec(drop_indexes, Ns("dropIndex"), true),
        "collMod" => Spec(coll_mod, Ns("collMod"), true),
        "renameCollection" => Spec(rename, Signed, true),
        "validate" => Spec(crate::upkeep::validate_coll, Ns("validate"), true),
        "setIndexCommitQuorum" => Spec(set_quorum, Ns("createIndex"), true),
        "compact" => Spec(compact, Ns("compact"), true),
        "fsync" => Spec(fsync, Cluster("fsync"), true),
        "createBackup" => Spec(crate::backup::create, Cluster("fsync"), true),
        "fsyncUnlock" => Spec(fsync_unlock, Cluster("unlock"), false),
        "profile" => Spec(set_profile, Signed, true),
        "currentOp" => Spec(current_op, Signed, true),
        "killOp" => Spec(kill_op, Signed, false),
        _ => return Option::None,
    })
}
fn nothing(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    match cx.name {
        "abortTransaction" | "commitTransaction" => err(20, crate::server::no_set("Transaction numbers are only allowed on a replica set member or mongos")),
        _ => Ok(()),
    }
}

fn start_session(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let mut id = random_bytes::<16>();
    id[6] = id[6] & 15 | 0x40;
    id[8] = id[8] & 63 | 0x80;
    let d = o.begin_el(DOC, b"id");
    o.raw(BIN, b"id", &[&[16, 0, 0, 0, 4][..], &id].concat());
    o.end(d);
    o.i32("timeoutMinutes", 30);
    seen::note(cx, &id);
    Ok(())
}
// ---- connection and sign-in ----

/// What tells a server without a replica set from others.
static ALONE: LazyLock<[u8; 12]> = LazyLock::new(random_bytes);

fn hello(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let met = cx.sess.met;
    greet(cx, o).inspect_err(|e| {
        // it will run again on another thread, which must not take it for the second one
        if e.code == OFFLOAD {
            cx.sess.met = met;
        }
    })
}
fn greet(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let old = cx.name != "hello";
    let client = get(cx.body, b"client");
    if client.is_some() && cx.sess.met && !cx.waited() {
        return err(186, "The client metadata document may only be sent in the first hello");
    }
    check::hello(cx.name, cx.body)?;
    // first: having to wait for it starts the command over
    let cat = if [&b"saslSupportedMechs"[..], b"speculativeAuthenticate"].iter().any(|k| get(cx.body, k).is_some()) { Some(cx.srv.db.catalog()?) } else { None };
    if let Some(c) = client {
        cx.srv.introduce(&cx.sess.who, c.v);
    }
    cx.sess.met = true;
    let (seen, most) = (get(cx.body, b"topologyVersion").filter(|e| e.t == DOC), get(cx.body, b"maxAwaitTimeMS").and_then(|e| e.as_i64()));
    if cx.sess.exhaust && most.is_none() {
        return err(51756, "An isMaster or hello request with exhaust must specify 'maxAwaitTimeMS'");
    }
    match (seen, most) {
        (Some(_), None) => return err(31368, "A request with a 'topologyVersion' must include 'maxAwaitTimeMS'"),
        (None, Some(_)) => return err(31368, "A request with 'maxAwaitTimeMS' must include a 'topologyVersion'"),
        (Some(v), Some(m)) => {
            // tells of a change as soon as there is one
            let (process, now) = cx.srv.repl.as_ref().map_or((*ALONE, 0), |r| (r.process, r.counter.load(Acquire) as i64));
            if get(v.v, b"processId").is_some_and(|p| p.v == process) {
                let seen = opt_int(v.v, "counter", -1);
                if seen > now {
                    return err(31382, format!("Received a topology version with counter: {seen} which is greater than the server topology version counter: {now}"));
                }
                if seen == now && let Some(wait) = cx.later(Duration::from_millis(m as u64)) {
                    return Err(wait);
                }
            }
        }
        _ => {}
    }
    // without the field a client hears again what was agreed on
    if let Some(c) = get(cx.body, b"compression").filter(|c| !c.is_nullish()) {
        cx.sess.packs = compress::common(c.items().filter_map(|x| x.as_str()));
    }
    let common = cx.sess.packs.clone();
    if !common.is_empty() {
        o.raw(ARRAY, b"compression", &V::array(common.into_iter().map(V::str)).b);
    }
    if get(cx.body, b"helloOk").is_some_and(|e| !e.is_nullish()) {
        o.bool("helloOk", true);
    }
    match &cx.srv.repl {
        Some(r) => r.hello(cx.srv, old, o),
        None => {
            o.bool(if old { "ismaster" } else { "isWritablePrimary" }, true);
            if crate::router::on() {
                o.str("msg", "isdbgrid");
            }
            let d = o.begin_el(DOC, b"topologyVersion");
            o.raw(OID, b"processId", &*ALONE);
            o.i64("counter", 0);
            o.end(d);
        }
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
    if let Some(u) = get(cx.body, b"saslSupportedMechs") {
        status::note(Event::MechsAsked, 1);
        let name = match u.t {
            STR => u.as_str().unwrap_or("").to_string(),
            DOC if opt_str(u.v, "user").is_none() => return bad("UserName must contain a field named: user"),
            DOC => format!("{}.{}", opt_str(u.v, "db").unwrap_or(""), opt_str(u.v, "user").unwrap_or("")),
            t => return err(TYPE, format!("BSON field '{}.saslSupportedMechs' is the wrong type '{}', expected types '[string, object]'", cx.name, type_name(t))),
        };
        let m = auth::mechs(cat.as_ref().unwrap(), &name)?;
        o.raw(ARRAY, b"saslSupportedMechs", &V::array(m.into_iter().map(V::str)).b);
    }
    // the first sign-in step may ride along; when it fails the client goes the long way
    if let Some(s) = get(cx.body, b"speculativeAuthenticate").filter(|s| s.t != NULL) {
        if s.t != DOC {
            return err(TYPE, format!("BSON field '{}.speculativeAuthenticate' is the wrong type '{}', expected type 'object'", cx.name, type_name(s.t)));
        }
        let s = s.v;
        match iter(s).next().map(|e| e.key) {
            None => return bad(format!("{}.speculativeAuthenticate must be a non-empty Object", cx.name)),
            Some(b"saslStart" | b"authenticate") => {}
            Some(k) => return err(51769, format!("Unknown speculativeAuthenticate command '{}'", String::from_utf8_lossy(k))),
        }
        let mark = o.len();
        let mech = opt_str(s, "mechanism").unwrap_or("");
        status::signed_in(mech, true, Option::None);
        let d = o.begin_el(DOC, b"speculativeAuthenticate");
        let cat = cat.as_ref().unwrap();
        let r = if get(s, b"saslStart").is_some() && mech == X509 {
            auth::certificate_step(cat, cx.sess, opt_str(s, "db").unwrap_or(""), s, o)
        } else if get(s, b"saslStart").is_some() {
            Scram::start(cat, opt_str(s, "db").unwrap_or(""), s, o).map(|x| cx.sess.scram = Some(x))
        } else if get(s, b"authenticate").is_some() && opt_str(s, "mechanism") == Some(auth::X509) {
            auth::certificate(cat, cx.sess, "$external", opt_str(s, "user")).map(|n| put_certified(&n, o))
        } else {
            auth::auth_failed()
        };
        match r {
            Ok(()) => {
                o.end(d);
                if mech == X509 {
                    status::signed_in(mech, true, Some(true));
                }
                if let Some(s) = &mut cx.sess.scram {
                    s.early = true;
                }
            }
            Err(_) => o.truncate(mark),
        }
    }
    Ok(())
}
fn put_certified(name: &str, o: &mut Vec<u8>) {
    o.str("dbname", "$external");
    o.str("user", name);
}
fn authenticate(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("mechanism", "s!"), ("user", "s")])?;
    if opt_str(cx.body, "mechanism") != Some(X509) {
        return auth::auth_failed();
    }
    status::signed_in(X509, false, Option::None);
    let n = auth::certificate(&*cx.srv.db.catalog()?, cx.sess, cx.db, opt_str(cx.body, "user")).inspect_err(|e| failed(cx.sess.cert.as_ref().map_or("no certificate", |c| &c.name), &cx.sess.who.addr, e))?;
    status::signed_in(X509, false, Some(true));
    put_certified(&n, o);
    Ok(())
}
/// Notes a failed sign-in, once a second at most: a guessing run must not fill the disk with these.
fn failed(who: &str, addr: &str, e: &Err) {
    static LAST: AtomicI64 = AtomicI64::new(0);
    if LAST.swap(now_ms() / 1000, Relaxed) != now_ms() / 1000 {
        say('I', "ACCESS", &format!("sign-in failed for {who:?} from {addr}: {}", e.msg));
    }
}
fn sasl_start(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.sess.scram = None;
    status::signed_in(opt_str(cx.body, "mechanism").unwrap_or(""), false, Option::None);
    if opt_str(cx.body, "mechanism") == Some(X509) {
        auth::certificate_step(&*cx.srv.db.catalog()?, cx.sess, cx.db, cx.body, o)?;
        status::signed_in(X509, false, Some(true));
        return Ok(());
    }
    cx.sess.scram = Some(Scram::start(&*cx.srv.db.catalog()?, cx.db, cx.body, o)?);
    Ok(())
}
fn sasl_continue(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let cat = cx.srv.db.catalog()?; // first: having to wait for it starts the command over
    let Some(mut s) = cx.sess.scram.take() else { return err(17, "No SASL session state found") };
    if s.who().1 != cx.db {
        return auth::auth_failed(); // it belongs to another database
    }
    let done = s.step(cx.body, o).and_then(|done| if done { auth::signed_in(&cat, cx.sess, s.who()).map(|_| true) } else { Ok(false) });
    if matches!(done, Ok(true)) {
        status::signed_in(s.mech.name(), s.early, Some(true));
    }
    if !done.inspect_err(|e| failed(&format!("{}@{}", s.who().0, s.who().1), &cx.sess.who.addr, e))? {
        cx.sess.scram = Some(s);
    }
    Ok(())
}
fn logout(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let cat = cx.srv.db.catalog()?;
    if cx.db == "$external" && cx.sess.ids == [auth::BY_CERT] {
        cx.sess.ids.clear();
    }
    let gone: Vec<_> = cat.users.iter().filter(|u| u.db == cx.db).map(|u| u.id).collect();
    cx.sess.ids.retain(|id| !gone.contains(id));
    cx.sess.users.retain(|u| u.1 != cx.db);
    cx.sess.ver = 0;
    Ok(())
}
fn rotate_certificates(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("message", "s")])?;
    crate::tls::rotate(cx.srv)
}
fn whatsmyuri(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.str("you", &cx.sess.who.addr);
    Ok(())
}
pub fn put_users(o: &mut Vec<u8>, key: &str, users: &[(String, String)]) {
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
    let show = users::flag(cx, "showPrivileges", false)?;
    let cat = cx.srv.db.catalog()?;
    let given = cx.roles()?;
    let roles = rights::closure(&cat, &given);
    let d = o.begin_el(DOC, b"authInfo");
    put_users(o, "authenticatedUsers", &cx.sess.users);
    put_roles(o, "authenticatedUserRoles", &roles);
    if show {
        rights::put(o, "authenticatedUserPrivileges", &rights::privileges(&cat, &given));
    }
    o.end(d);
    // a name for this connection
    static BASE: std::sync::LazyLock<u128> = std::sync::LazyLock::new(|| u128::from_le_bytes(random_bytes()));
    let mut id = (*BASE ^ cx.sess.id as u128).to_le_bytes();
    id[6] = id[6] & 0x0F | 0x40;
    id[8] = id[8] & 0x3F | 0x80;
    o.raw(BIN, b"uuid", &[&[16, 0, 0, 0, 4][..], &id].concat());
    Ok(())
}

// ---- the server ----

pub fn host() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname").map_or("localhost".into(), |s| s.trim().into())
}
fn fsync(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(e) = get(cx.body, b"lock").filter(|e| !e.is_nullish() && e.t != BOOL && !e.is_num()) {
        return err(TYPE, format!("BSON field 'fsync.lock' is the wrong type '{}', expected types '[int, decimal, double, bool, long]'", type_name(e.t)));
    }
    let most = get(cx.body, b"fsyncLockAcquisitionTimeoutMillis").filter(|e| !e.is_nullish());
    if let Some(e) = most.filter(|e| e.t != I32) {
        return err(TYPE, format!("BSON field 'fsync.fsyncLockAcquisitionTimeoutMillis' is the wrong type '{}', expected type 'int'", type_name(e.t)));
    }
    if !get(cx.body, b"lock").is_some_and(|e| e.truthy()) {
        cx.srv.db.log.sync();
        o.i32("numFiles", 1);
        return Ok(());
    }
    let most = most.and_then(|e| e.as_i64()).unwrap_or(90_000);
    let n = gate::close(&cx.srv.db, (most > 0).then(|| Duration::from_millis(most as u64)))?;
    state::hold(true);
    cx.srv.db.log.sync();
    if n == 1 {
        crate::server::say('I', "COMMAND", "fsync: locked against writes");
    }
    o.str("info", "now locked against writes, use db.fsyncUnlock() to unlock");
    o.i64("lockCount", n as i64);
    o.str("seeAlso", "http://dochub.mongodb.org/core/fsynccommand");
    Ok(())
}
fn fsync_unlock(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(n) = gate::open() else { return err(20, "fsyncUnlock called when not locked") };
    if n == 0 {
        state::hold(false);
        crate::server::say('I', "COMMAND", "fsync: unlocked");
        cx.srv.ring();
    }
    o.str("info", "fsyncUnlock completed");
    o.i64("lockCount", n as i64);
    Ok(())
}

// ---- listings and statistics ----

pub fn colls(db: &Db, name: &str) -> Res<Vec<Arc<Coll>>> {
    let pre = format!("{name}.");
    Ok(db.catalog()?.colls.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).map(|(_, c)| c.clone()).collect())
}
/// Bytes on disk: documents with their record headers.
fn disk(d: &Data) -> i64 {
    (d.bytes + d.ids.count as u64 * 28) as i64
}
/// Clustered and time series collections are stored by their _id, or not looked up by it: they have no index _id_.
fn id_index(d: &Data) -> bool {
    d.clustered.is_none() && !d.loose
}
fn index_sizes(d: &Data) -> Vec<(String, i64)> {
    let id = d.ids.mem() + d.by_id.as_ref().map_or(0, |i| i.tree.mem());
    let mut v = vec![];
    if id_index(d) {
        v.push(("_id_".to_string(), if d.ids.count == 0 { 0 } else { id as i64 }));
    }
    v.extend(d.ready().map(|i| (i.def.name.clone(), i.tree.mem() as i64)));
    v
}
fn put_num(o: &mut Vec<u8>, k: &str, n: i64, scale: i64) {
    o.int(k, n / scale.max(1));
}
pub fn stats_of(c: &Coll, scale: i64, o: &mut Vec<u8>) {
    let d = c.read();
    o.str("ns", &c.ns);
    put_num(o, "size", d.bytes as i64, scale);
    if c.options().series.is_some() {
        let t = o.begin_el(DOC, b"timeseries");
        o.str("bucketsNs", &c.ns);
        o.end(t);
    } else {
        o.int("count", d.ids.count as i64);
    }
    if d.ids.count > 0 {
        o.int("avgObjSize", (d.bytes / d.ids.count as u64) as i64);
    }
    o.i32("numOrphanDocs", 0);
    put_num(o, "storageSize", disk(&d), scale);
    o.i32("freeStorageSize", 0);
    o.bool("capped", c.capped.is_some());
    if let Some((s, m)) = c.capped {
        put_num(o, "maxSize", s, scale);
        o.int("max", m);
    }
    let sizes = index_sizes(&d);
    let total: i64 = sizes.iter().map(|x| x.1).sum();
    // MongoDB counts the clustered index, which has no size of its own, except in time series
    o.int("nindexes", sizes.len() as i64 + (d.clustered.is_some() && !d.loose) as i64);
    o.raw(ARRAY, b"indexBuilds", &V::array(d.idx.iter().filter(|i| !i.done()).map(|i| V::str(&i.def.name))).b);
    put_num(o, "totalIndexSize", total, scale);
    let x = o.begin_el(DOC, b"indexSizes");
    sizes.iter().for_each(|(n, s)| put_num(o, n, *s, scale));
    o.end(x);
    put_num(o, "totalSize", total + disk(&d), scale);
    o.int("scaleFactor", scale);
}
/// The size of the oplog, which is the log that the data itself is in.
pub fn log_stats(db: &Db, scale: i64, o: &mut Vec<u8>) {
    let ((used, _), n) = (db.log.usage(&[]), db.log.entries());
    o.int("size", used as i64 / scale);
    o.int("count", n);
    o.int("avgObjSize", used as i64 / n.max(1));
    o.i32("numOrphanDocs", 0);
    o.int("storageSize", used as i64 / scale);
    o.i32("freeStorageSize", 0);
    o.bool("capped", true);
    o.i32("max", 0);
    o.int("maxSize", db.oplog.load(Relaxed) as i64 / scale);
    o.i32("nindexes", 0);
    o.doc("indexDetails", EMPTY);
    o.raw(ARRAY, b"indexBuilds", EMPTY);
    o.i32("totalIndexSize", 0);
    o.doc("indexSizes", EMPTY);
    o.int("totalSize", used as i64 / scale);
    o.int("scaleFactor", scale);
}
/// The same for system.views, whose documents come from the catalog. Their number, or None where there are no views.
pub fn view_stats(db: &Db, ns: &str, scale: i64, o: &mut Vec<u8>) -> Res<Option<i64>> {
    let Some(of) = ns.strip_suffix(".system.views") else { return Ok(None) };
    let all = users::views(&*db.catalog()?, of);
    let (n, size) = (all.len() as i64, all.iter().map(|d| d.len() as i64).sum::<i64>());
    if n == 0 {
        return Ok(None);
    }
    put_num(o, "size", size, scale);
    o.int("count", n);
    o.int("avgObjSize", size / n);
    o.i32("numOrphanDocs", 0);
    put_num(o, "storageSize", size, scale);
    o.i32("freeStorageSize", 0);
    o.bool("capped", false);
    o.i32("nindexes", 1);
    o.raw(ARRAY, b"indexBuilds", EMPTY);
    o.i32("totalIndexSize", 0);
    let x = o.begin_el(DOC, b"indexSizes");
    o.i32("_id_", 0);
    o.end(x);
    put_num(o, "totalSize", size, scale);
    o.int("scaleFactor", scale);
    Ok(Some(n))
}
/// What sizes are divided by.
pub fn scale(d: &[u8]) -> i64 {
    get(d, b"scale").filter(El::is_num).map_or(1, |s| s.whole().min(i32::MAX as i64))
}
fn coll_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    cx.fields(&[("scale", "n")])?;
    let scale = get(cx.body, b"scale").filter(|s| !s.is_nullish()).map_or(1, |s| s.as_f64().min(if cx.name == "collStats" { i32::MAX as f64 } else { f64::MAX }) as i64);
    if scale < 1 {
        return bad(format!("BSON field 'scale' value must be >= 1, actual value '{scale}'"));
    }
    match cx.srv.db.coll(&ns)? {
        Some(c) => stats_of(&c, scale, o),
        None if ns == "local.oplog.rs" && cx.srv.db.log.replicated() => {
            o.str("ns", &ns);
            log_stats(&cx.srv.db, scale, o);
        }
        None => {
            o.str("ns", &ns);
            if view_stats(&cx.srv.db, &ns, scale, o)?.is_some() {
                return Ok(());
            }
            for k in ["size", "count", "numOrphanDocs", "storageSize", "totalSize", "nindexes", "totalIndexSize"] {
                o.i32(k, 0);
            }
            o.doc("indexDetails", EMPTY);
            o.doc("indexSizes", EMPTY);
            o.int("scaleFactor", scale);
        }
    }
    Ok(())
}
fn db_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("scale", "n"), ("freeStorage", "f")])?;
    let scale = get(cx.body, b"scale").filter(|s| !s.is_nullish()).map_or(1, |s| s.as_f64().min(if cx.name == "collStats" { i32::MAX as f64 } else { f64::MAX }) as i64);
    if !(1..=1 << 50).contains(&scale) {
        return bad("Scale factor must be greater than zero and less than or equal to 2^50");
    }
    let free = opt_bool(cx.body, "freeStorage", false);
    let size = |n: i64| n as f64 / scale as f64;
    let (mut n, mut objs, mut data, mut store, mut idxs, mut isize) = (0, 0, 0, 0, 0, 0);
    let views = users::views(&*cx.srv.db.catalog()?, cx.db);
    objs += views.len() as i64;
    data += views.iter().map(|v| v.len() as i64).sum::<i64>();
    for c in colls(&cx.srv.db, cx.db)?.into_iter().filter(|c| !c.is_view()) {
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
    o.i64("collections", n);
    o.i64("views", views.len() as i64);
    o.i64("objects", objs);
    o.f64("avgObjSize", if objs > 0 { data as f64 / objs as f64 } else { 0.0 });
    o.f64("dataSize", size(data));
    o.f64("storageSize", size(store));
    if free {
        o.f64("freeStorageSize", 0.0);
    }
    o.i64("indexes", idxs);
    o.f64("indexSize", size(isize));
    if free {
        o.f64("indexFreeStorageSize", 0.0);
    }
    o.f64("totalSize", size(store + isize));
    if free {
        o.f64("totalFreeStorageSize", 0.0);
    }
    o.i64("scaleFactor", scale);
    // a database that is not there takes none of the disk
    let (used, total) = if n == 0 { (0, 0) } else { cx.srv.db.disk_space() };
    o.f64("fsUsedSize", size(used as i64));
    o.f64("fsTotalSize", size(total as i64));
    Ok(())
}
/// The filter of what lists databases or collections.
fn listed(cx: &Cx) -> Res<query::M> {
    let f = get(cx.body, b"filter").filter(|f| f.t != NULL);
    if let Some(f) = f.filter(|f| f.t == DOC) {
        query::parse(f.v)?; // refuses what only a collection can answer
    }
    cx.filter(f)
}
fn list_databases(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let asked = get(cx.body, b"authorizedDatabases").filter(|e| e.t != NULL).map(|e| e.truthy());
    let may = cx.may(&On::Cluster, "listDatabases");
    if asked == Some(false) && !may {
        return err(UNAUTHORIZED, "Insufficient permissions to list all databases");
    }
    let all = !cx.srv.auth || may && asked != Some(true);
    let filter = listed(cx)?;
    let name_only = opt_bool(cx.body, "nameOnly", false);
    let mut sizes: std::collections::BTreeMap<String, i64> = Default::default();
    // these are always there: for the users, the cluster's settings, and what this server alone knows
    sizes.extend(["admin", "config", "local"].map(|n| (n.to_string(), 0)));
    let list: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().cloned().collect();
    for c in list {
        let d = c.read();
        *sizes.entry(c.db_name().into()).or_default() += disk(&d) + index_sizes(&d).iter().map(|x| x.1).sum::<i64>();
    }
    let a = o.begin_el(ARRAY, b"databases");
    let (mut i, mut total) = (0, 0);
    for (n, s) in sizes {
        if !all && !rights::any_in(&cx.sess.privs, &n) {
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
        if filter.check(&x)? {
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
/// Checks the right to list collections. True: only those that the user has some right on.
pub fn sees_own(cx: &mut Cx) -> Res<bool> {
    if cx.may(&On::Db(cx.db), "listCollections") {
        return Ok(false);
    }
    let own = opt_bool(cx.body, "nameOnly", false) && opt_bool(cx.body, "authorizedCollections", false) && rights::any_in(&cx.sess.privs, cx.db);
    if own { Ok(true) } else { cx.need(On::Db(cx.db), "listCollections").map(|_| false) }
}
/// So many collections are listed on a network thread, where others wait meanwhile.
const MANY: usize = 1000;
/// The only names that a filter of listCollections lets through, in order and each once. None: it does not say.
fn named(m: &query::M) -> Option<Vec<&str>> {
    use query::{Cmp, M, P};
    let mut names: Vec<&str> = m.conjuncts().iter().filter(|_| collation::current().is_none()).find_map(|m| match m {
        M::Path(p, P::Cmp(Cmp::Eq, v)) if p.s == "name" && v.t == STR => Some(vec![v.el().as_str()?]),
        M::Path(p, P::In(v, r)) if p.s == "name" && r.is_empty() && v.iter().all(|v| v.t == STR) => v.iter().map(|v| v.el().as_str()).collect(),
        _ => None,
    })?;
    names.sort_unstable();
    names.dedup();
    Some(names)
}
fn list_collections(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let name_only = opt_bool(cx.body, "nameOnly", false);
    let own = sees_own(cx)?;
    let filter = listed(cx)?;
    if let Some(n) = get(opt_doc(cx.body, "filter"), b"name") {
        let null = |e: &El| e.as_str().is_some_and(|s| s.contains('\0'));
        if null(&n) || n.t == DOC && iter(n.v).any(|e| e.key == b"$eq" && null(&e) || e.key == b"$in" && e.items().any(|x| null(&x))) {
            return err(73, "namespaces cannot have embedded null characters");
        }
    }
    let all = match named(&filter) {
        Some(names) => {
            let cat = cx.srv.db.catalog()?;
            names.iter().filter_map(|n| cat.colls.get(&format!("{}.{n}", cx.db)).cloned()).collect()
        }
        None => {
            let pre = format!("{}.", cx.db);
            if cx.srv.db.catalog()?.colls.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).nth(MANY).is_some() {
                cx.run.heavy()?;
            }
            colls(&cx.srv.db, cx.db)?
        }
    };
    let mut v = vec![];
    for c in all {
        if own && !rights::any_on(&cx.sess.privs, &On::Ns(cx.db, c.name())) {
            continue;
        }
        let mut x = vec![];
        let d = x.begin();
        x.str("name", c.name());
        let kept = c.options();
        x.str("type", kept.kind());
        if !name_only {
            about_coll(&c, &mut x);
        }
        x.end(d);
        if filter.check(&x)? {
            v.push(x);
        }
    }
    {
        let cat = cx.srv.db.catalog()?;
        let names = users::system_names(cx, &cat);
        for n in names.into_iter().filter(|n| !own || rights::any_on(&cx.sess.privs, &On::Ns(cx.db, n))) {
            let mut x = vec![];
            let d = x.begin();
            x.str("name", n);
            x.str("type", "collection");
            if !name_only {
                let log = n == "oplog.rs";
                let kept = Options { capped: log.then(|| (cx.srv.db.oplog.load(Relaxed) as i64, 0)), ..Default::default() };
                let d = x.begin_el(DOC, b"options");
                kept.put(&mut x);
                if log {
                    x.bool("autoIndexId", false);
                }
                x.end(d);
                let i = x.begin_el(DOC, b"info");
                x.bool("readOnly", false);
                x.end(i);
                if !log {
                    x.doc("idIndex", &id_spec(None));
                }
            }
            x.end(d);
            if filter.check(&x)? {
                v.push(x);
            }
        }
    }
    let batch = opt_int(opt_doc(cx.body, "cursor"), "batchSize", i64::MAX) as usize;
    open_cursor(cx, Kind::List(v, 0), format!("{}.$cmd.listCollections", cx.db), batch, false, true, o)
}
pub fn id_spec(rule: collation::Rule) -> Vec<u8> {
    let mut o = Vec::new();
    let d = o.begin();
    o.i32("v", 2);
    o.doc("key", &id_key());
    o.str("name", "_id_");
    if let Some(c) = rule {
        o.doc("collation", &c.to_doc());
    }
    o.end(d);
    o
}
fn need_coll(cx: &Cx, what: &str) -> Res<Arc<Coll>> {
    let ns = cx.ns()?;
    cx.srv.db.coll(&ns)?.map_or_else(|| err(NS_NOT_FOUND, format!("{what}{ns}")), Ok)
}
fn list_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let batch = opt_int(opt_doc(cx.body, "cursor"), "batchSize", i64::MAX) as usize;
    let wrap = opt_bool(cx.body, "includeIndexBuildInfo", false);
    if wrap && opt_bool(cx.body, "includeBuildUUIDs", false) {
        return err(72, "The includeBuildUUIDs flag and includeBuildIndexInfo flag cannot both be set to true");
    }
    if let Some(name) = cx.arg.as_str().filter(|n| cx.db == "admin" && users::SYSTEM.contains(n)) {
        let mut v = vec![id_spec(None)];
        v.extend(users::system_index(name));
        return open_cursor(cx, Kind::List(v, 0), format!("admin.{name}"), batch, false, true, o);
    }
    if view_stats(&cx.srv.db, &cx.ns()?, 1, &mut vec![])?.is_some() {
        return open_cursor(cx, Kind::List(vec![id_spec(None)], 0), cx.ns()?, batch, false, true, o);
    }
    let c = need_coll(cx, "ns does not exist: ")?;
    let kept = c.options();
    let mut v = match &kept.clustered {
        _ if c.series => vec![],
        None => vec![id_spec(c.rule)],
        Some(name) => {
            let mut o = vec![];
            let d = o.begin();
            o.i32("v", 2);
            o.doc("key", &id_key());
            o.str("name", name);
            o.bool("unique", true);
            if let Some(t) = kept.expire {
                o.int("expireAfterSeconds", t);
            }
            if let Some(c) = c.rule {
                o.doc("collation", &c.to_doc());
            }
            o.bool("clustered", true);
            o.end(d);
            vec![o]
        }
    };
    v.extend(c.look()?.ready().map(|i| i.def.to_doc()));
    if wrap {
        for x in &mut v {
            let mut o = vec![];
            let d = o.begin();
            o.doc("spec", x);
            o.end(d);
            *x = o;
        }
    }
    open_cursor(cx, Kind::List(v, 0), c.ns.clone(), batch, false, true, o)
}
/// The documents of $collStats, $indexStats and $currentOp.
pub fn source(cx: &mut Cx, name: &str, e: &El) -> Res<Vec<u8>> {
    let mut o = vec![];
    match name {
        "$querySettings" => state::list_settings(opt_bool(e.v, "showDebugQueryShape", false), &mut o),
        "$currentOp" => {
            let all = opt_bool(e.v, "allUsers", false);
            if all || cx.srv.auth && cx.sess.users.is_empty() && !users::nobody(cx) {
                cx.need(On::Cluster, "inprog")?;
            }
            if crate::work::movable() {
                return err(OFFLOAD, ""); // only what runs in the pool is listed, and this is to be
            }
            running(cx, all, opt_bool(e.v, "idleConnections", false)).iter().for_each(|d| o.extend_from_slice(d));
            if opt_bool(e.v, "idleSessions", true) {
                idle_docs(cx, all, &cx.srv.host(), &mut o);
            }
            if opt_bool(e.v, "idleCursors", false) {
                let me = cx.srv.host();
                for (id, c) in cx.srv.cursors.lock().unwrap().iter().filter(|(_, c)| all || !cx.srv.auth || c.owner == cx.sess.users) {
                    o.extend_from_slice(&c.idle(*id, &me));
                }
            }
        }
        "$listLocalSessions" | "$listSessions" => o = seen::list_sessions(cx, e.v),
        "$queryStats" => o = seen::list_queries(e.v),
        "$listClusterCatalog" => cluster_catalog(cx, e.v, &mut o)?,
        "$listCatalog" => {
            for c in cx.srv.db.catalog()?.colls.values() {
                catalog_doc(c, &mut o);
            }
        }
        _ => {}
    }
    Ok(o)
}
/// The collections of this database, or of all when it is asked from admin.
fn cluster_catalog(cx: &mut Cx, want: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let all = cx.db == "admin";
    cx.need(if all { On::Cluster } else { On::Db(cx.db) }, if all { "listDatabases" } else { "listCollections" })?;
    let list: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().filter(|c| all || c.db_name() == cx.db).cloned().collect();
    for c in list {
        let d = o.begin();
        o.str("ns", &c.ns);
        o.str("db", c.db_name());
        o.str("type", c.options().kind());
        about_coll(&c, o);
        o.bool("sharded", false);
        for k in ["balancingConfiguration", "tracked", "shards"] {
            match k {
                _ if !opt_bool(want, k, false) => {}
                "shards" => o.raw(ARRAY, b"shards", EMPTY),
                "tracked" => o.bool(k, false),
                _ => {} // only sharded collections have one
            }
        }
        o.end(d);
    }
    Ok(())
}
/// The options, properties and _id index of a collection.
fn about_coll(c: &Coll, x: &mut Vec<u8>) {
    let kept = c.options();
    x.doc("options", &kept.to_doc());
    let i = x.begin_el(DOC, b"info");
    x.bool("readOnly", c.is_view());
    if !c.is_view() {
        x.raw(BIN, b"uuid", &uuid(c));
    }
    x.end(i);
    if kept.kind() == "collection" && kept.clustered.is_none() && c.name() != "system.profile" {
        x.doc("idIndex", &id_spec(c.rule));
    }
}
fn uuid(c: &Coll) -> Vec<u8> {
    [&[16, 0, 0, 0, 4][..], &c.uuid].concat()
}
/// What the stage $listCatalog says about a collection.
pub fn catalog_doc(c: &Coll, o: &mut Vec<u8>) {
    let d = o.begin();
    o.str("db", c.db_name());
    o.str("name", c.name());
    o.str("type", c.options().kind());
    let md = o.begin_el(DOC, b"md");
    o.str("ns", &c.ns);
    let p = o.begin_el(DOC, b"options");
    o.raw(BIN, b"uuid", &uuid(c));
    c.options().put(o);
    o.end(p);
    let list = o.begin_el(ARRAY, b"indexes");
    let data = c.read();
    let all = id_index(&data).then(|| (id_spec(c.rule), true)).into_iter().chain(data.idx.iter().map(|i| (i.def.to_doc(), i.done())));
    for (n, (spec, ready)) in all.enumerate() {
        let x = o.begin_el(DOC, &idx(n));
        o.doc("spec", &spec);
        o.bool("ready", ready);
        o.end(x);
    }
    o.end(list);
    o.end(md);
    o.str("ns", &c.ns);
    o.end(d);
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
/// Starts the description of a connection, up to the time.
fn who_doc(id: i64, who: &Who, active: bool, start: i64, me: &str, o: &mut Vec<u8>) {
    o.str("type", "op");
    o.str("host", me);
    o.str("desc", &format!("conn{id}"));
    o.int("connectionId", id);
    o.str("client", &who.addr);
    if !who.app().is_empty() {
        o.str("appName", who.app());
    }
    if let Some(a) = who.about.get() {
        o.doc("clientMetadata", a);
    }
    o.bool("active", active);
    let at = crate::date_format::iso(start, "+00:00").unwrap_or_default();
    o.str("currentOpTime", &at);
    o.bool("isFromUserConnection", true);
    o.bool("isFromPriorityPortConnection", false);
    o.bool("threaded", true);
}
fn op_doc(i: &OpInfo, me: &str, o: &mut Vec<u8>) {
    let d = o.begin();
    let us = i.start.elapsed();
    who_doc(i.conn, &i.who, true, now_ms() - us.as_millis() as i64, me, o);
    if !i.users.is_empty() {
        put_users(o, "effectiveUsers", &i.users);
    }
    o.int("opid", i.id);
    if let Some(s) = get(&i.command, b"lsid").filter(|s| s.t == DOC) {
        o.doc("lsid", s.v);
    }
    o.i64("secs_running", us.as_secs() as i64);
    o.i64("microsecs_running", us.as_micros() as i64);
    o.str("op", i.kind);
    o.str("ns", &i.ns);
    o.bool("redacted", false);
    o.doc("command", &i.command);
    let cursor = i.cursor.lock().unwrap().clone();
    if matches!(i.kind, "query" | "getmore") || get(&i.command, b"aggregate").is_some() {
        o.str("queryFramework", "classic");
    }
    if !cursor.1.is_empty() {
        o.str("planSummary", &cursor.0);
        o.doc("cursor", &cursor.1);
    }
    let shape = seen::hash_of(&i.command, &i.ns);
    o.i32("numYields", 0);
    o.i32("numInterruptChecks", 0);
    o.bool("priorityLowered", false);
    o.bool("wasMarkedNonDeprioritizable", false);
    o.i64("totalTimeQueuedMicros", 0);
    o.i32("totalAdmissions", 0);
    o.bool("wasLoadShed", false);
    o.bool("wasDeprioritized", false);
    o.doc("queues", EMPTY);
    o.raw(NULL, b"currentQueue", &[]);
    if let Some(s) = shape {
        o.str("queryShapeHash", &s);
    }
    o.doc("locks", EMPTY);
    let locked = waits::put_now(&i.waits, o);
    o.bool("waitingForLock", locked);
    o.doc("lockStats", EMPTY);
    o.bool("waitingForFlowControl", false);
    o.doc("flowControlStats", EMPTY);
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
    // everything that is not an option of its own is a test for the operations
    let mut f = vec![];
    let d = f.begin();
    iter(cx.body).skip(1).filter(|e| !crate::cmd::generic(e.key) && !matches!(e.key, b"$ownOps" | b"$all" | b"$truncateOps")).for_each(|e| f.el(&e));
    f.end(d);
    let f = query::parse(&f)?;
    let all = running(cx, !own, !own && get(cx.body, b"$all").is_some_and(|a| a.truthy()));
    let a = o.begin_el(ARRAY, b"inprog");
    all.iter().filter(|x| f.matches(x)).enumerate().for_each(|(n, x)| o.raw(DOC, &idx(n), x));
    o.end(a);
    if gate::locked() {
        o.bool("fsyncLock", true);
        o.str("info", "use db.fsyncUnlock() to terminate the fsync write/snapshot lock");
    }
    Ok(())
}
/// Descriptions of what runs, and of connections that do nothing.
fn running(cx: &Cx, all: bool, idle: bool) -> Vec<Vec<u8>> {
    let me = cx.srv.host();
    let ops = ops(cx, all);
    let mut v = vec![];
    for i in &ops {
        let mut x = vec![];
        op_doc(i, &me, &mut x);
        v.push(x);
    }
    if idle {
        let clients: Vec<_> = cx.srv.clients.lock().unwrap().iter().filter(|(id, _)| !ops.iter().any(|i| i.conn == **id)).map(|(id, w)| (*id, w.clone())).collect();
        for (id, who) in clients {
            let mut x = vec![];
            let d = x.begin();
            who_doc(id, &who, false, now_ms(), &me, &mut x);
            x.end(d);
            v.push(x);
        }
    }
    v
}
fn kill_op(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let e = get(cx.body, b"op");
    let mut ids = vec![];
    for e in e.iter().flat_map(|e| if e.t == ARRAY { e.items().collect() } else { vec![*e] }) {
        if !e.is_num() {
            ids.clear();
            break;
        }
        let n = e.as_f64();
        if n.fract() != 0.0 {
            return bad(format!("Expected field \"op\" to have a value exactly representable as a 64-bit integer, but found op: {}", json(&e)));
        }
        if !(-2147483648.0..2147483648.0).contains(&n) {
            return err(26823, format!("invalid op : {n}. Op ID cannot be represented with 32 bits"));
        }
        ids.push(n as i64);
    }
    if ids.is_empty() {
        return err(12212701, "\"op\" field must be a number or an array of numbers");
    }
    for id in ids {
        let op = cx.srv.ops.lock().unwrap().get(&id).cloned();
        if !op.as_ref().is_some_and(|i| !cx.sess.users.is_empty() && i.users == cx.sess.users) {
            cx.need(On::Cluster, "killop")?;
        }
        if let Some(i) = op {
            i.killed.store(true, Relaxed);
        }
    }
    o.str("info", "attempting to kill op");
    Ok(())
}
/// Checks how many members have to be ready before an index build ends.
fn quorum(cx: &Cx, q: &El) -> Res<()> {
    match q.as_str() {
        Some("") => err(PARSE, "commitQuorum can't be an empty string"),
        Some(_) => Ok(()),
        None if !q.is_num() => err(TYPE, format!("BSON field '{}.commitQuorum' is the wrong type '{}', expected types '[long, decimal, int, string, double]'", cx.name, type_name(q.t))),
        None if !(0..=50).contains(&(q.as_f64() as i64)) => err(PARSE, "commitQuorum has to be a non-negative number and not greater than 50"),
        None => Ok(()),
    }
}
/// setIndexCommitQuorum: an index build ends within its own command here, so there is never one that waits for members.
fn set_quorum(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    cx.fields(&[("indexNames", "a!")])?;
    let names: Vec<El> = get(cx.body, b"indexNames").iter().flat_map(|l| l.items()).collect();
    if let Some((i, e)) = names.iter().enumerate().find(|(_, e)| e.t != STR) {
        return err(TYPE, format!("BSON field 'setIndexCommitQuorum.indexNames.{i}' is the wrong type '{}', expected type 'string'", type_name(e.t)));
    }
    let Some(q) = get(cx.body, b"commitQuorum").filter(|q| !q.is_nullish()) else { return err(40414, "BSON field 'setIndexCommitQuorum.commitQuorum' is missing but a required field") };
    quorum(cx, &q)?;
    if cx.srv.db.coll(&ns)?.is_none() {
        return err(NS_NOT_FOUND, format!("Collection '{ns}' was not found."));
    }
    if names.is_empty() {
        return err(27, format!("Cannot set a new commit quorum on an index build in collection '{ns}' without providing any indexes."));
    }
    err(27, format!("Cannot find an index build on collection '{ns}' with the provided index names"))
}
fn compact(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("force", "b"), ("dryRun", "b"), ("freeSpaceTargetMB", "n")])?;
    if get(cx.body, b"freeSpaceTargetMB").is_some_and(|t| t.is_num() && t.whole() < 1) {
        return bad(format!("BSON field 'freeSpaceTargetMB' value must be >= 1, actual value '{}'", opt_int(cx.body, "freeSpaceTargetMB", 0)));
    }
    if cx.srv.db.coll(&cx.ns()?)?.is_none() {
        return err(NS_NOT_FOUND, "collection does not exist");
    }
    if opt_bool(cx.body, "dryRun", false) {
        o.int("estimatedBytesFreed", 0);
        return Ok(());
    }
    let before = cx.srv.db.log.usage(&[]).0;
    cx.srv.db.tidy()?;
    o.int("bytesFreed", before.saturating_sub(cx.srv.db.log.usage(&[]).0) as i64);
    Ok(())
}

// ---- collections and indexes ----

fn create(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    users::may_create(cx, cx.arg.as_str().unwrap_or(""))?;
    let ns = cx.ns()?;
    let b = cx.body;
    options::fresh(b, &ns)?;
    let new = match Options::parse(b, &ns) {
        // a collection that is there comes before what is wrong with the validator
        Err(e) if get(b, b"validator").is_some_and(|v| v.t == DOC) => {
            let mut rest = vec![];
            let d = rest.begin();
            iter(b).filter(|e| e.key != b"validator").for_each(|e| rest.el(&e));
            rest.end(d);
            let Some(c) = find_any(&cx.srv.db, &cx.run, &ns)?.filter(|c| !c.is_view() && cx.run.view.is_none() && Options::parse(&rest, &ns).is_ok()) else { return Err(e) };
            let have = json(&El { t: DOC, key: b"", v: &c.options().to_doc() });
            return err(48, format!("namespace '{ns}' already exists, but with different options: {have}, requested: {{ validator: {} }}", json(&get(b, b"validator").unwrap())));
        }
        r => r?,
    };
    if ns == "local.oplog.rs" && new.capped.is_none() {
        return err(28838, "cannot create a non-capped oplog collection");
    }
    let db = &cx.srv.db;
    if let Some(v) = &new.view {
        if v.on.starts_with("system.buckets.") {
            return err(73, format!("Cannot create view '{ns}' on an internal system.buckets collection"));
        }
        check_view(cx, &ns, v, new.rule)?;
    }
    let txn = cx.run.view.as_ref().and_then(|v| v.txn.clone());
    if let Some(c) = find_any(db, &cx.run, &ns)? {
        if txn.is_some() {
            return err(48, format!("Collection {ns} already exists."));
        }
        let have = c.options();
        let shown = |o: &Options| json(&El { t: DOC, key: b"", v: &o.to_doc() });
        let exists = |how: String| err(48, format!("namespace '{ns}' already exists, but {how}"));
        return match (&have.view, &new.view) {
            (Some(_), None) => exists("is a view".into()),
            (None, Some(_)) => exists(format!("is a collection{}", if have.series.is_some() { " rather than a view" } else { "" })),
            _ if have.series.is_none() && new.series.is_some() => exists("is not a timeseries collection".into()),
            (Some(a), Some(b)) if a.on != b.on => exists(format!("is a view on '{}.{}' rather than '{}.{}'", cx.db, a.on, cx.db, b.on)),
            (Some(a), Some(b)) if a.pipeline != b.pipeline => {
                let j = |p: &[u8]| json(&El { t: DOC, key: b"", v: p });
                exists(format!("with pipeline {} rather than {}", j(&a.pipeline), j(&b.pipeline)))
            }
            _ if have.to_doc() == new.to_doc() => Ok(()),
            _ => exists(format!("with different options: {}, requested: {}", shown(&have), shown(&new))),
        };
    }
    if let Some(t) = txn {
        if new.view.is_some() || new.series.is_some() {
            return err(263, format!("Cannot create a {} in a multi-document transaction.", if new.view.is_some() { "view" } else { "time-series collection" }));
        }
        return t.make(db, &ns, new).map(|_| ());
    }
    let series = new.series.clone();
    let c = db.create(&ns, new)?;
    if let Some(d) = series.and_then(|s| s.index()) {
        let mut def = Def::parse(&d)?;
        def.rule = c.rule;
        c.build_index(&db.log, def, compare, &mut || Ok(()))?;
        db.save(&db.change_catalog())?;
    }
    Ok(())
}
/// The views of the database, with what each reads.
fn readers(cx: &Cx) -> Res<Vec<(String, collation::Rule, Vec<String>)>> {
    let views: Vec<Arc<Coll>> = cx.srv.db.catalog()?.colls.values().filter(|c| c.is_view() && c.db_name() == cx.db).cloned().collect();
    let mut out = vec![];
    for c in views {
        let options = c.options();
        let v = options.view.as_ref().unwrap();
        let read = crate::cmd::reads(cx.db, &v.on, &El { t: ARRAY, key: b"", v: &v.pipeline })?;
        let on = std::iter::once(v.on.clone()).chain(read.into_iter().map(|r| r.1)).map(|n| format!("{}.{n}", cx.db)).collect();
        out.push((c.ns.clone(), c.rule, on));
    }
    Ok(out)
}
/// Refuses a view that would lead back to itself or sort strings another way than what it is on.
fn check_view(cx: &Cx, ns: &str, v: &View, rule: collation::Rule) -> Res<()> {
    /// Follows everything a view reads, depth first.
    fn follow(cx: &Cx, ns: &str, v: &View, rule: collation::Rule, path: &mut Vec<String>, seen: &mut Vec<String>, most: usize) -> Res<()> {
        let read = crate::cmd::reads(cx.db, &v.on, &El { t: ARRAY, key: b"", v: &v.pipeline })?;
        let on: Vec<String> = std::iter::once(v.on.clone()).chain(read.into_iter().map(|r| r.1).filter(|c| *c != v.on)).collect();
        for n in &on {
            let next = format!("{}.{n}", cx.db);
            if next != ns && cx.srv.db.any(&next)?.is_some_and(|c| c.is_view() && !collation::same(c.rule, rule)) {
                return err(167, format!("View {ns} has conflicting collation with view {next}"));
            }
        }
        for n in on {
            let next = format!("{}.{n}", cx.db);
            path.push(next.clone());
            if next == ns {
                return err(5, format!("View cycle detected: {}", path.join(" => ")));
            }
            if path.len() > most {
                return err(165, "View depth limit exceeded; maximum depth is 20");
            }
            if !seen.contains(&next)
                && let Some(c) = cx.srv.db.any(&next)?.filter(|c| c.is_view())
            {
                follow(cx, ns, c.options().view.as_ref().unwrap(), rule, path, seen, most)?;
                seen.push(next);
            }
            path.pop();
        }
        Ok(())
    }
    let mut above = 0;
    let all = readers(cx)?;
    let mut level = vec![ns.to_string()];
    // the views that read this one, and those that read them
    while above < 21 {
        let next: Vec<&(String, collation::Rule, Vec<String>)> = all.iter().filter(|r| r.0 != ns && r.2.iter().any(|on| level.contains(on))).collect();
        if let Some(r) = next.iter().find(|r| !collation::same(r.1, rule)) {
            return err(167, format!("View {ns} has a collation that does not match the collation of view {}", r.0));
        }
        if next.is_empty() {
            break;
        }
        above += 1;
        level = next.into_iter().map(|r| r.0.clone()).collect();
    }
    follow(cx, ns, v, rule, &mut vec![ns.to_string(), ns.to_string()], &mut vec![], 22 - above)
}
fn drop_coll(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if ns == "local.oplog.rs" && cx.srv.db.log.replicated() {
        return err(5255000, "can't drop live oplog while replicating");
    }
    if users::SYSTEM.contains(&cx.arg.as_str().unwrap()) && (cx.db == "admin" || cx.srv.db.coll(&ns)?.is_some()) {
        return err(20, format!("cannot drop system collection {ns}"));
    }
    if cx.arg.as_str() == Some("system.profile") && cx.srv.db.profiles.read().unwrap().get(cx.db).is_some_and(|p| p.level > 0) {
        return err(20, "turn off profiling before dropping system.profile collection");
    }
    if let Some(n) = cx.srv.db.drop_coll(&ns)? {
        let own = cx.arg.as_str() == Some("system.profile"); // MongoDB gives this one no index
        if n > 0 {
            o.int("nIndexesWas", if own { 0 } else { n as i64 });
        }
        o.str("ns", &ns);
    }
    Ok(())
}
fn drop_database(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "n!")])?;
    if cx.arg.whole() != 1 {
        return err(5255100, "Have to pass 1 as 'drop' parameter");
    }
    if cx.db == "admin" {
        return err(20, "Dropping the 'admin' database is prohibited.");
    }
    cx.srv.db.drop_db(cx.db)?;
    cx.srv.db.profiles.write().unwrap().remove(cx.db);
    Ok(())
}
fn rename(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "s!"), ("to", "s!"), ("stayTemp", "b")])?;
    let over = get(cx.body, b"dropTarget");
    if let Some(e) = over.filter(|e| !matches!(e.t, BOOL | BIN)) {
        return err(TYPE, format!("BSON field 'renameCollection.dropTarget' is the wrong type '{}', expected types '[bool, binData]'", type_name(e.t)));
    }
    if over.is_some_and(|e| e.t == BIN && (e.v[4] != 4 || e.v.len() != 21)) {
        return err(207, "uuid must be a 16-byte binary field with UUID (4) subtype");
    }
    let (from, to) = (cx.arg.as_str().unwrap_or(""), opt_str(cx.body, "to").unwrap_or(""));
    renamable(from, to)?;
    may_rename(cx)?;
    let of = |n: &str| n.split_once('.').map_or("", |x| x.0).to_string();
    if of(from) != of(to) && (over.is_some_and(|e| e.t == BIN) || get(cx.body, b"collectionUUID").is_some_and(|e| e.t == BIN)) {
        return invalid("Cannot provide an expected collection UUID when renaming across databases");
    }
    cx.meant("collectionUUID", from)?;
    cx.meant("dropTarget", to)?;
    cx.srv.db.rename(from, to, opt_bool(cx.body, "dropTarget", false))
}
/// Refuses names that a collection cannot be renamed from or to.
fn renamable(from: &str, to: &str) -> Res<()> {
    for (what, n) in [("source", from), ("target", to)] {
        let (db, name) = n.split_once('.').unwrap_or((n, ""));
        if n.contains('\0') {
            return err(73, "namespaces cannot have embedded null characters");
        }
        if db.len() > 63 {
            return err(73, format!("db name must be at most 63 characters, found: {}", db.len()));
        }
        if name.starts_with('.') {
            return err(73, format!("Collection names cannot start with '.': {name}"));
        }
        if !crate::store::valid_db(db) || name.is_empty() {
            return err(73, format!("Invalid {what} namespace: {}", if name.is_empty() { db } else { n }));
        }
    }
    let name = |n: &str| n.split_once('.').map_or(String::new(), |x| x.1.to_string());
    for own in ["system.js", "system.users"] {
        if name(from) == own || name(to) == own {
            return err(20, format!("renaming {own} collection or renaming to {own} is not allowed"));
        }
    }
    let log = |n: &str| n.strip_prefix("local.oplog.").is_some_and(|r| !r.is_empty());
    if log(from) != log(to) {
        return err(20, "If either the source or target of a rename is an oplog name, both must be");
    }
    for (what, n) in [("source", from), ("target", to)] {
        if matches!(&name(n)[..], "system.profile" | "system.views") {
            return err(20, format!("error with {what} namespace: cannot write to {n}"));
        }
    }
    Ok(())
}
pub fn may_rename(cx: &mut Cx) -> Res<()> {
    let split = |n: &str| n.split_once('.').map(|(a, b)| (a.to_string(), b.to_string())).unwrap_or_default();
    let ((fd, fc), (td, tc)) = (split(cx.arg.as_str().unwrap_or("")), split(opt_str(cx.body, "to").unwrap_or("")));
    let replace = opt_bool(cx.body, "dropTarget", false);
    cx.untouched(&format!("{fd}.{fc}"))?;
    cx.untouched(&format!("{td}.{tc}"))?;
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
    Ok(())
}
/// Refuses the kinds of index a time series does not take.
fn series_index(d: &Def, t: &options::Series, collated: bool) -> Res<()> {
    if is_id_key(&d.key_doc) && d.name == "_id_" {
        return bad("The index name '_id_' is reserved for the _id index, which must have key pattern {_id: 1}, found key: { control.min._id: 1, control.max._id: 1 }");
    }
    if matches!(d.kind, crate::spec::Kind::Text(_)) {
        return invalid("Text indexes are not supported on time-series collections");
    }
    if d.key.iter().any(|(p, _)| p.s.ends_with("$**") && !t.is_meta(&p.s)) {
        return err(7246201, format!("Error in specification {} :: caused by :: Index Key can contain only one wildcard index field", json(&El { t: DOC, key: b"", v: &d.to_doc() })));
    }
    if d.unique {
        return invalid("Unique indexes are not supported on time-series collections");
    }
    if d.sparse && d.key[0].0.s != t.time && d.key.iter().any(|(p, _)| !t.is_meta(&p.s)) {
        return invalid("Sparse indexes are not supported on time-series measurements");
    }
    if d.partial.is_some() && collated {
        return err(85, "On a time-series collection, partialFilterExpression and collation arguments are incompatible");
    }
    let mut f = vec![];
    let on_meta = d.partial.as_ref().is_some_and(|(_, m)| crate::plan::filter_fields(m, &mut f) && f.iter().all(|f| t.is_meta(f)));
    if d.ttl.is_some() && on_meta && d.key[0].0.s != t.time {
        return invalid("TTL indexes on non-time fields are not supported on time-series collections");
    }
    if d.ttl.is_some() && !on_meta {
        return invalid("TTL indexes on time-series collections require a partialFilterExpression on the metaField");
    }
    for e in iter(&d.key_doc).filter(|e| matches!(e.as_str(), Some("hashed" | "2d"))) {
        if !t.is_meta(&String::from_utf8_lossy(e.key)) {
            let k = json(&El { t: DOC, key: b"", v: &d.key_doc });
            return err(
                67,
                format!(
                    "BadValue: Invalid index spec for time-series collection: {k}. Indexes on {}: {}",
                    if e.key == t.time.as_bytes() { "the time field must be ascending or descending (numbers only)" } else { "measurement fields must be ascending or descending (numbers only), or '2dsphere'" },
                    crate::stage::shown_field(&e)
                ),
            );
        }
    }
    Ok(())
}
/// Is there already an index like this one? Some(true): the very same; an error: one that clashes.
fn compare(have: &Def, new: &Def) -> Res<bool> {
    let ident = |d: &Def| (d.shape(), d.partial.as_ref().map(|p| crate::explain::normal(&p.0)), d.unique, d.sparse, d.rule.map(|r| r as *const _));
    let words = |d: &Def| {
        let mut o = vec![];
        if let crate::spec::Kind::Text(t) = &d.kind {
            // the version makes no difference here
            let mut all = vec![];
            let at = all.begin();
            t.spec.write(&mut all);
            all.end(at);
            iter(&all).filter(|e| e.key != b"textIndexVersion").for_each(|e| o.el(&e));
        }
        if let crate::spec::Kind::Geo(g) = &d.kind {
            let mut all = vec![];
            let at = all.begin();
            crate::geokeys::write(g, &mut all);
            all.end(at);
            iter(&all).filter(|e| e.key != b"2dsphereIndexVersion").for_each(|e| o.el(&e));
        }
        o
    };
    let (same, opts) = (ident(have) == ident(new), (have.ttl, have.hidden, have.prepare, words(have)) == (new.ttl, new.hidden, new.prepare, words(new)));
    let show = |d: &Def| {
        // these come before the key in MongoDB's messages
        let (doc, mut o) = (d.to_doc(), vec![]);
        let first = |e: &El| matches!(e.key, b"v" | b"unique" | b"hidden");
        let s = o.begin();
        iter(&doc).filter(first).for_each(|e| o.el(&e));
        iter(&doc).filter(|e| !first(e)).for_each(|e| o.el(&e));
        o.end(s);
        json(&El { t: DOC, key: b"", v: &o })
    };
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
    if matches!((&have.kind, &new.kind), (crate::spec::Kind::Text(_), crate::spec::Kind::Text(_))) {
        return err(67, format!("only one text index per collection allowed, found existing text index \"{}\"", have.name));
    }
    Ok(false)
}
/// Refuses to make an index unique, with the _ids of the documents that share keys, if there are any.
fn clashes(log: &crate::log::Log, d: &Data, index: &str) -> Res<()> {
    const MOST: usize = 8 << 20;
    let mut all: Vec<V> = vec![];
    let mut size = 0;
    d.idx.iter().find(|i| i.def.name == index).unwrap().repeats(|rids| {
        let ids: Vec<V> = rids.iter().filter_map(|r| Some(V::of(get(d.doc(log, *r)?, b"_id")?).owned())).collect();
        size += ids.iter().map(|v| v.b.len() + 8).sum::<usize>();
        let mut o = vec![];
        let at = o.begin();
        o.raw(ARRAY, b"ids", &V::array(ids).b);
        o.end(at);
        if size <= MOST {
            all.push(V { t: DOC, b: o.into() });
        }
        Ok(size <= MOST)
    })?;
    if all.is_empty() && size == 0 {
        return Ok(());
    }
    let what = if size > MOST { "Too many conflicting documents were detected. Please resolve them and rerun collMod." } else { "Please resolve conflicting documents before running collMod again." };
    let mut extra = vec![];
    extra.raw(ARRAY, b"violations", &V::array(all).b);
    Err(Err { code: 359, msg: format!("Cannot convert the index to unique. {what}"), extra })
}
/// Looks at the parts of a new index's specification that need no reading of its key.
fn well_formed(s: &[u8], lax: bool) -> Res<()> {
    if let Some(e) = iter(s).find(|e| !lax && !INDEX_OPTIONS.contains(&&String::from_utf8_lossy(e.key)[..])) {
        return err(197, format!("The field '{}' is not valid for an index specification. Specification: {}", String::from_utf8_lossy(e.key), json(&El { t: DOC, key: b"", v: s })));
    }
    for e in iter(s) {
        match e.key {
            b"key" if e.t != DOC => return err(TYPE, format!("The field 'key' must be an object, but got {}", type_name(e.t))),
            b"name" if e.t != STR => return err(TYPE, format!("The field 'name' must be a string, but got {}", type_name(e.t))),
            b"unique" | b"sparse" | b"background" | b"prepareUnique" | b"dropDups" if !e.is_num() && e.t != BOOL => {
                let o = String::from_utf8_lossy(e.key);
                return err(TYPE, format!("The field '{o} has value {o}: {}, which is not convertible to bool", json(&e)));
            }
            _ => {}
        }
    }
    let there = |k: &str| if get(s, k.as_bytes()).is_some() { Ok(()) } else { err(PARSE, format!("The '{k}' field is a required property of an index specification")) };
    there("key")?;
    if let Err(e) = there("name") {
        // what is wrong with the key comes first
        return Def::parse(s).map_or_else(|k| Err(if k.code == 67 && !k.msg.ends_with("must all be adjacent") { k } else { e.clone() }), |_| Err(e.clone()));
    }
    if get(s, b"collation").is_some_and(|c| c.t == DOC && is_empty(c.v)) {
        return bad("The field 'collation' cannot be an empty object.");
    }
    Ok(())
}
/// What an index specification may hold. Options for kinds of index there are none of here have no effect in MongoDB either.
const INDEX_OPTIONS: &[&str] = &[
    "key", "name", "unique", "sparse", "partialFilterExpression", "expireAfterSeconds", "hidden", "v", "ns", "background", "storageEngine", "weights", "default_language", "language_override", "textIndexVersion",
    "2dsphereIndexVersion", "bits", "min", "max", "bucketSize", "collation", "wildcardProjection", "prepareUnique", "dropDups", "clustered", "originalSpec", "coarsestIndexedLevel", "finestIndexedLevel",
];
/// Words what went wrong while an index was built. On a collection that the command makes, there is only the reason.
fn unbuilt(c: Option<&Arc<Coll>>, e: Err) -> Err {
    let Some(c) = c else { return e };
    let id = |u: &[u8; 16]| {
        let h = format!("{:032x}", u128::from_be_bytes(*u));
        [&h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]].join("-")
    };
    let build = id(&random_bytes());
    let none = if c.read().bytes == 0 { format!("index build on empty collection failed: {build} :: caused by :: ") } else { String::new() };
    Err { msg: format!("Index build failed: {build}: Collection {} ( {} ) :: caused by :: {none}{}", c.ns, id(&c.uuid), e.msg), ..e }
}
/// Refuses options that MongoDB looks at last, so that a clash with an index there is comes before them.
fn late(c: Option<&Arc<Coll>>, s: &[u8]) -> Res<()> {
    let clash = |n: &Def| c.map_or(Ok(()), |c| c.read().ready().try_for_each(|i| compare(&i.def, n).map(|_| ())));
    let e = match Def::parse(s) {
        Err(e) if e.code == 67 && e.msg.contains("TTL index 'expireAfterSeconds'") => {
            // it is compared as if it were the longest time
            let mut o = vec![];
            let d = o.begin();
            iter(s).for_each(|e| if e.key == b"expireAfterSeconds" { o.i32("expireAfterSeconds", i32::MAX) } else { o.el(&e) });
            o.end(d);
            clash(&Def::parse(&o)?)?;
            e
        }
        Ok(d) => {
            let crate::spec::Kind::Geo(g) = &d.kind else { return Ok(()) };
            let Err(e) = crate::geokeys::check(g, s, opt_doc(s, "key")) else { return Ok(()) };
            clash(&d)?;
            unbuilt(c, e)
        }
        _ => return Ok(()),
    };
    Err(e)
}
/// Which of the new indexes must be built? Refuses those that clash with one there is, or with each other.
fn fresh<'d>(c: Option<&Arc<Coll>>, new: &'d [Def]) -> Res<Vec<&'d Def>> {
    let text = |d: &Def| matches!(d.kind, crate::spec::Kind::Text(_));
    let one = |have: &Def, n: &Def| if text(have) && text(n) { err(67, format!("only one text index per collection allowed, found existing text index \"{}\"", have.name)) } else { Ok(()) };
    let mut fresh: Vec<&Def> = vec![];
    for n in new.iter().filter(|n| c.is_some_and(|c| c.series) || !is_id_key(&n.key_doc)) {
        if let Some(c) = c {
            let d = c.read();
            if d.ready().map(|i| compare(&i.def, n)).collect::<Res<Vec<bool>>>()?.contains(&true) {
                continue;
            }
            d.ready().try_for_each(|i| one(&i.def, n))?;
        }
        for f in &fresh {
            let same = match compare(f, n) {
                Ok(false) => one(f, n),
                Ok(true) if c.is_some_and(|c| c.read().bytes > 0) => err(96, "Cannot build two identical indexes. Try again without duplicate indexes."),
                Ok(true) => err(68, format!("Identical index already exists: {}", f.name)),
                Err(e) => Err(e),
            };
            same.map_err(|e| unbuilt(c, e))?;
        }
        fresh.push(n);
    }
    Ok(fresh)
}
fn create_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"indexes").is_none() {
        return err(40414, "BSON field 'createIndexes.indexes' is missing but a required field");
    }
    let ns = cx.ns()?;
    if cx.arg.as_str() == Some("system.profile") {
        return err(73, format!("cannot write to {ns}"));
    }
    if cx.arg.as_str().unwrap().starts_with("system.") && !crate::store::valid_ns(&ns) {
        return err(73, format!("Invalid system namespace: {ns}"));
    }
    let db = &cx.srv.db;
    let given: Vec<&[u8]> = cx.docs("indexes").or_else(|e| if e.code == 16 { bad("Must specify at least one index to create") } else { Err(e) })?.0.collect();
    let lax = opt_bool(cx.body, "ignoreUnknownIndexOptions", false);
    let have = db.coll(&ns)?;
    if have.is_none() && opt_bool(cx.body, "_there", false) {
        return err(NS_NOT_FOUND, format!("ns does not exist: {ns}"));
    }
    // an index compares strings as its collection does, unless it says otherwise or is of the old version
    let old = |s: &[u8]| opt_int(s, "v", 2) == 1;
    let specs: Vec<Vec<u8>> = given
        .iter()
        .copied()
        .map(|s| match have.as_ref().and_then(|c| c.rule).filter(|_| get(s, b"collation").is_none() && !old(s)) {
            None => s.to_vec(),
            Some(r) => {
                let mut o = vec![];
                let d = o.begin();
                iter(s).for_each(|e| o.el(&e));
                o.doc("collation", &r.to_doc());
                o.end(d);
                o
            }
        })
        .collect();
    for (s, given) in specs.iter().zip(given) {
        crate::spec::in_spec(s, well_formed(s, lax))?;
        if old(s) && get(s, b"collation").is_some() {
            let shown = json(&El { t: DOC, key: b"", v: s });
            return crate::spec::in_spec(s, err(67, format!("Invalid index specification {shown}; cannot create an index with the 'collation' option and v=1")));
        }
        late(have.as_ref(), s)?;
        let d = match Def::parse(s) {
            Err(e) if e.code == 2 && e.msg.starts_with("Field 'locale'") => {
                return bad(format!("failed to add collation information to index spec for index creation: {} :: caused by :: {}", crate::spec::with_version(s), e.msg));
            }
            Err(e) if matches!(e.code, 14 | 67 | 2) && !e.msg.starts_with("TTL indexes are single-field") => return crate::spec::in_spec(s, Err(e)),
            d => d?,
        };
        if let Some(e) = get(s, b"storageEngine").filter(|e| e.t == DOC) {
            options::engine(e.v, false)?;
        }
        if let Some(t) = have.as_ref().and_then(|c| c.options().series.clone()) {
            series_index(&d, &t, get(given, b"collation").is_some())?;
            if matches!(&d.kind, crate::spec::Kind::Geo(g) if matches!(**g, crate::geokeys::Geo::Sphere(_))) && d.rule.is_some() && d.key.iter().any(|(p, _)| !t.is_meta(&p.s)) {
                return crate::spec::in_spec(s, err(67, "Index type '2dsphere_bucket' does not support collation"));
            }
        }
        crate::spec::check(s, &d)?;
        if get(s, b"clustered").is_some() {
            let on = have.as_ref().is_some_and(|c| c.options().clustered.is_some());
            if !on || !is_id_key(&d.key_doc) {
                return crate::spec::in_spec(s, err(6243700, "Cannot create index with option 'clustered' that does not match an existing clustered index"));
            }
            if d.v != 2 {
                return crate::spec::in_spec(s, err(6100908, "Cannot create an index with the same key pattern as the collection's clusteredIndex but a different 'v' field"));
            }
        }
        if is_id_key(&d.key_doc) && !collation::same(d.rule, have.as_ref().and_then(|c| c.rule)) {
            return bad("The _id index must have the same collation as the collection.");
        }
    }
    let txn = cx.run.view.as_ref().and_then(|v| v.txn.clone());
    if let Some(q) = get(cx.body, b"commitQuorum").filter(|q| !q.is_nullish()) {
        quorum(cx, &q)?;
        if cx.srv.repl.is_none() {
            return bad("Standalones can't specify commitQuorum");
        }
    }
    let new = specs.iter().map(|s| Def::parse(s)).collect::<Res<Vec<_>>>()?;
    if have.is_none() {
        fresh(None, &new)?; // so that no collection is made for them
    }
    let made = db.coll(&ns)?.is_none(); // also when this transaction made it before
    let c = cx.coll_or_new(&ns)?;
    let known = |s: &Vec<u8>| Def::parse(s).is_ok_and(|n| is_id_key(&n.key_doc) && !c.series || c.read().ready().any(|i| matches!(compare(&i.def, &n), Ok(true))));
    // a clash with what is there needs no waiting either
    for n in specs.iter().filter_map(|s| Def::parse(s).ok()) {
        c.read().ready().try_for_each(|i| compare(&i.def, &n).map(|_| ()))?;
    }
    if let Some(t) = &txn
        && !specs.iter().all(known)
        && (!t.made.lock().unwrap().contains_key(&ns) || t.over(c.id).is_some_and(|o| !o.docs.is_empty()))
    {
        return err(263, format!("Cannot create new indexes on {} collection {ns} in a multi-document transaction.", if t.made.lock().unwrap().contains_key(&ns) { "non-empty" } else { "existing" }));
    }
    // when all are there already there is nothing to wait for
    if txn.is_none() && !specs.iter().all(known) {
        drop(db.take(&c)?); // what open transactions have written was not checked against a new index
    }
    let kept = c.options();
    let own = (!c.series && kept.clustered.is_none()) as usize; // the index on _id
    let before = c.read().ready().count() + own;
    fresh(Some(&c), &new)?;
    let mut mine = vec![];
    let mut build = || {
        for s in &specs {
            let new = Def::parse(s)?;
            if is_id_key(&new.key_doc) && !c.series {
                continue;
            }
            if new.name == "_id_" {
                return err(86, "The index name '_id_' is reserved for the _id index");
            }
            // stored later with the catalog, so it must survive being written and read
            if too_deep(&new.to_doc()) {
                return err(15, "the index specification is nested too deeply");
            }
            let name = new.name.clone();
            if c.read().ready().count() + own >= 64 && !c.read().ready().map(|i| compare(&i.def, &new)).collect::<Res<Vec<bool>>>()?.contains(&true) {
                return err(67, format!("add index fails, too many indexes for {ns} key:{}", json(&El { t: DOC, key: b"", v: &new.key_doc })));
            }
            if c.build_index(&db.log, new, compare, &mut || cx.run.tick(0))? {
                mine.push(name);
            }
        }
        if txn.is_none() {
            let defs = c.read_defs();
            defs.iter().filter(|d| opt_str(d, "name").is_some_and(|n| mine.iter().any(|m| m == n))).for_each(|d| oplog::indexed(&c, d));
        }
        // applications ask for their indexes at every start, and mostly they are all there
        if txn.is_some() || mine.is_empty() && db.has_filed(&c) { Ok(()) } else { db.save(&db.change_catalog()) }
    };
    if let Err(e) = build() {
        // all of them or none
        let mut d = c.write();
        d.idx.retain(|i| !mine.contains(&i.def.name));
        c.note(&d);
        return Err(e);
    }
    let after = c.read().ready().count() + own;
    if txn.is_none() && after != before {
        c.altered.store(db.log.last().ts, Release);
    }
    o.int("numIndexesBefore", before as i64);
    o.int("numIndexesAfter", after as i64);
    if before != after || made {
        o.bool("createdCollectionAutomatically", made);
    }
    if cx.srv.repl.is_some() {
        match get(cx.body, b"commitQuorum").filter(|q| !q.is_nullish()) {
            Some(q) => o.el(&q),
            None => o.str("commitQuorum", "votingMembers"),
        }
    }
    if before == after {
        o.str("note", "all indexes already exist");
    } else if after < before + specs.len() {
        o.str("note", "index already exists");
    }
    Ok(())
}
fn find_index(d: &Data, e: &El) -> Option<String> {
    match e.t {
        DOC => d.ready().find(|i| i.def.keyed(e.v)).map(|i| i.def.name.clone()),
        _ => d.ready().find(|i| Some(&i.def.name[..]) == e.as_str()).map(|i| i.def.name.clone()),
    }
}
fn drop_indexes(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(which) = get(cx.body, b"index") else { return err(40414, "BSON field 'dropIndexes.index' is missing but a required field") };
    if !matches!(which.t, STR | DOC | ARRAY) {
        return err(TYPE, format!("BSON field 'dropIndexes.index' is the wrong type '{}', expected types '[string, object]'", type_name(which.t)));
    }
    if let Some(e) = which.items().find(|e| which.t == ARRAY && e.t != STR) {
        return err(TYPE, format!("BSON field 'dropIndexes.index.{}' is the wrong type '{}', expected type 'string'", String::from_utf8_lossy(e.key), type_name(e.t)));
    }
    let c = need_coll(cx, "ns not found ")?;
    drop(cx.srv.db.take(&c)?); // open transactions that wrote here end first
    // clustered and time series collections have no index on _id
    let (was, before) = ({ let d = c.read(); d.ready().count() + (d.clustered.is_none() && !d.loose) as usize }, c.read_defs());
    // in a list, "*" means all of them when it comes first, and nothing elsewhere
    let all = which.as_str() == Some("*") || which.t == ARRAY && iter(which.v).next().is_some_and(|e| e.as_str() == Some("*"));
    let mut d = cx.srv.db.take(&c)?;
    let mut gone = vec![];
    {
        check_live(&c)?;
        let one = [which];
        let list: Vec<El> = if which.t == ARRAY { iter(which.v).collect() } else { one.to_vec() };
        if all && !list.iter().any(|e| e.as_str() == Some("_id_")) {
            gone.extend(d.ready().map(|i| i.def.name.clone()));
        } else {
            for e in list {
                if let Some(name) = &d.clustered
                    && (e.as_str() == Some(name) || e.t == DOC && is_id_key(e.v))
                {
                    return err(5979800, "It is illegal to drop the clusteredIndex");
                }
                if e.as_str() == Some("_id_") || !c.series && e.t == DOC && e.same(&El { t: DOC, key: b"", v: &id_key() }) {
                    return err(72, "cannot drop _id index");
                }
                let same: Vec<&Def> = d.ready().map(|i| &i.def).filter(|i| if e.t == DOC { e.same(&El { t: DOC, key: b"", v: &i.key_doc }) } else { e.as_str() == Some(&i.name) }).collect();
                if same.len() > 1 {
                    let list: Vec<String> = same.iter().take(2).map(|i| json(&El { t: DOC, key: b"", v: &i.to_doc() })).collect();
                    return err(181, format!("{} indexes found for key: {}, identify by name instead. Conflicting indexes: {}", same.len(), json(&e), list.join(", ")));
                }
                gone.extend(same.iter().map(|i| i.name.clone()));
            }
        }
    }
    // with their places, as they come back when the catalog can't be written
    let (mut out, mut i) = (vec![], 0);
    while i < d.idx.len() {
        if d.idx[i].done() && gone.contains(&d.idx[i].def.name) {
            out.push((i, d.idx.remove(i)));
        } else {
            i += 1;
        }
    }
    c.note(&d);
    let after = c.read_defs();
    before.iter().filter(|d| !after.contains(d)).for_each(|d| oplog::unindexed(&c, d));
    if before.len() == after.len() {
        o.int("nIndexesWas", was as i64);
        if all {
            o.str("msg", "non-_id indexes dropped for collection");
        }
        return Ok(());
    }
    let cat = cx.srv.db.change_catalog();
    if let Err(e) = cx.srv.db.save(&cat) {
        out.into_iter().rev().for_each(|(i, x)| d.idx.insert(i, x));
        c.note(&d);
        return Err(e);
    }
    drop(d);
    c.altered.store(cx.srv.db.log.last().ts, Release);
    o.int("nIndexesWas", was as i64);
    if all {
        o.str("msg", "non-_id indexes dropped for collection");
    }
    Ok(())
}
/// What a collection's options were, as the oplog has it.
fn old_options(c: &Coll) -> Vec<u8> {
    oplog::doc(|o| {
        let d = o.begin_el(DOC, b"collectionOptions_old");
        oplog::uuid(o, "uuid", &c.uuid);
        c.options().put(o);
        o.end(d);
    })
}
/// collMod's cappedSize and cappedMax, once they are found right.
struct Limits {
    size: Option<i64>,
    max: Option<i64>,
    /// Both as they will be.
    new: (i64, i64),
}
fn limits(cx: &Cx, c: &Coll) -> Res<Option<Limits>> {
    let [size, max] = ["cappedSize", "cappedMax"].map(|k| get(cx.body, k.as_bytes()).filter(|e| e.is_num()).map(|e| e.whole()));
    if size.or(max).is_none() {
        return Ok(None);
    }
    if let Some(m) = max.filter(|m| *m >= 1 << 31) {
        return bad(format!("BSON field 'cappedMax' value must be < 2147483648, actual value '{m}'"));
    }
    if let Some(s) = size.filter(|s| !(1..=1 << 50).contains(s)) {
        return bad(if s < 1 { format!("BSON field 'cappedSize' value must be >= 1, actual value '{s}'") } else { format!("BSON field 'cappedSize' value must be <= 1125899906842624, actual value '{s}'") });
    }
    if c.series {
        return Ok(None); // MongoDB takes it and does nothing with it
    }
    let Some((s, m)) = c.capped else { return err(72, "Collection must be capped.") };
    Ok(Some(Limits { size, max, new: (size.unwrap_or(s), max.map_or(m, |m| if m <= 0 { i32::MAX as i64 } else { m })) }))
}
fn coll_mod(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.srv.auth && get(cx.body, b"viewOn").is_some() != get(cx.body, b"pipeline").is_some() {
        return err(72, "Must specify both 'viewOn' and 'pipeline' when modifying a view and auth is enabled");
    }
    users::may_show(cx, cx.arg.as_str().unwrap_or(""))?;
    let (ns, b) = (cx.ns()?, cx.body);
    let c = cx.srv.db.any(&ns)?;
    if get(b, b"validator").is_some_and(|e| e.t == DOC && !is_empty(e.v)) {
        options::no_check(&ns, c.as_ref().map(|c| &c.uuid))?;
    }
    if ns == "local.oplog.rs" && c.is_none() && cx.srv.db.log.replicated() {
        if ["cappedSize", "cappedMax"].iter().any(|k| get(b, k.as_bytes()).is_some_and(|e| e.is_num())) {
            return err(72, "Cannot resize the oplog using this command. Use the 'replSetResizeOplog' command instead.");
        }
        return Ok(()); // its options are not kept
    }
    let Some(c) = c else { return err(NS_NOT_FOUND, format!("namespace does not exist: {ns}")) };
    let have = c.options();
    let kind = have.kind();
    for e in iter(b).skip(1).filter(|e| e.t != NULL || e.key == b"expireAfterSeconds") {
        let k = String::from_utf8_lossy(e.key);
        match &k[..] {
            "viewOn" | "pipeline" if kind != "view" => return invalid(format!("option only supported on a view: {k}")),
            "timeseries" if kind != "timeseries" => return invalid(format!("option only supported on a time-series collection: {k}")),
            "index" | "validator" | "validationLevel" | "validationAction" | "expireAfterSeconds" | "changeStreamPreAndPostImages" | "cappedSize" | "cappedMax" if kind == "view" => {
                return invalid(format!("option not supported on a view: {k}"));
            }
            "validator" | "validationLevel" | "validationAction" | "changeStreamPreAndPostImages" if kind == "timeseries" => return invalid(format!("option not supported on a time-series collection: {k}")),
            "expireAfterSeconds" if e.t != STR && !e.is_num() => return err(TYPE, format!("BSON field 'collMod.expireAfterSeconds' is the wrong type '{}', expected types '[string, long]'", type_name(e.t))),
            "expireAfterSeconds" if kind == "collection" && have.clustered.is_none() => return invalid("'expireAfterSeconds' option is only supported on collections clustered by _id"),
            _ => {}
        }
    }
    cx.fields(&[("index", "o"), ("dryRun", "f"), ("cappedSize", "n"), ("cappedMax", "n")])?;
    let dry = opt_bool(b, "dryRun", false);
    if dry {
        let index = opt_doc(b, "index");
        if is_empty(index) {
            return err(72, "dry run mode requires an valid index modification.");
        }
        if !opt_bool(index, "unique", false) {
            return err(72, "dry run mode requires an index modification with unique: true.");
        }
        let one = |d: &[u8], known: &[&[u8]]| iter(d).skip(1).all(|e| known.contains(&e.key) || crate::cmd::generic(e.key) || e.t == NULL);
        if !one(b, &[b"index", b"dryRun"]) || iter(index).any(|e| !matches!(e.key, b"name" | b"keyPattern" | b"unique") && e.t != NULL) {
            return err(72, "unique: true cannot be combined with any other modification in dry run mode.");
        }
    }
    const OPTIONS: [&str; 8] = ["validator", "validationLevel", "validationAction", "changeStreamPreAndPostImages", "timeseries", "expireAfterSeconds", "viewOn", "pipeline"];
    // everything that can be refused comes before the first change
    let new = OPTIONS.iter().any(|k| get(b, k.as_bytes()).is_some_and(|e| e.t != NULL)).then(|| changed(cx, &ns, &c)).transpose()?;
    let limits = if c.is_view() { None } else { limits(cx, &c)? };
    let index = match get(b, b"index").filter(|i| i.t == DOC && !c.is_view()) {
        Some(i) => index_change(cx, &c, &i)?,
        None => None,
    };
    if dry {
        return Ok(());
    }
    drop(cx.srv.db.take(&c)?); // what open transactions have written followed the old options
    let mut old = old_options(&c);
    if let Some((_, did)) = &index {
        old.truncate(old.len() - 1);
        let x = old.begin_el(DOC, b"indexOptions_old");
        for e in iter(did).filter(|e| e.key.ends_with(b"_old")) {
            old.raw(e.t, e.key.strip_suffix(b"_old").unwrap(), e.v);
        }
        old.end(x);
        old.end(0);
    }
    oplog::altered(&c, "collMod", old, |o| {
        if let Some(l) = &limits {
            l.size.inspect(|s| o.i64("cappedSize", *s));
            l.max.inspect(|m| o.i64("cappedMax", *m));
        }
        if let Some((name, did)) = &index {
            let d = o.begin_el(DOC, b"index");
            o.str("name", name);
            for e in iter(did) {
                e.key.strip_suffix(b"_new").inspect(|k| o.raw(e.t, k, e.v));
            }
            o.end(d);
        }
        OPTIONS.iter().filter_map(|k| get(b, k.as_bytes())).filter(|e| e.t != NULL).for_each(|e| o.el(&e));
    });
    let mut c = c;
    let options = new.is_some();
    if let Some(new) = new {
        cx.srv.db.alter(&c, |o| {
            *o = new;
            Ok(())
        })?;
        c.altered.store(cx.srv.db.log.last().ts, Release);
    }
    if let Some(l) = &limits {
        cx.srv.db.limit(&c, l.new, true)?;
        let Some(now) = cx.srv.db.coll(&c.ns)? else { return Ok(()) };
        c = now;
    }
    if let Some((name, did)) = &index {
        change_index(cx, &c, name, did)?;
        o.extend_from_slice(&did[4..did.len() - 1]);
    } else if !options && limits.is_none() {
        // change streams tell of it all the same
        if cx.srv.db.log.replicated() || !cx.srv.db.has_filed(&c) {
            cx.srv.db.save(&cx.srv.db.change_catalog())?;
        }
    }
    Ok(())
}
/// The options that collMod leaves a collection with.
fn changed(cx: &mut Cx, ns: &str, c: &Coll) -> Res<Options> {
    const C: &str = "collMod";
    let (b, have) = (cx.body, c.options());
    let opt = |k: &str| get(b, k.as_bytes()).filter(|e| e.t != NULL);
    let mut new = (*have).clone();
    if let Some(e) = opt("validator") {
        if e.t != DOC {
            return options::wrong(C, "validator", &e, "object");
        }
        new.check = Check::parse(e.v, c.rule).map_err(|e| Err { msg: format!("Parsing of collection validator failed :: caused by :: {}", e.msg), ..e })?;
    }
    if let Some(e) = opt("validationLevel") {
        new.level = Some(options::level(C, &e)?);
    }
    if let Some(e) = opt("validationAction") {
        new.action = Some(options::action(C, &e)?);
    }
    if ["validator", "validationLevel", "validationAction"].iter().any(|k| opt(k).is_some()) {
        new.level.get_or_insert(options::Level::Strict);
        new.action.get_or_insert(options::Action::Error);
        new.veiled().map_err(|e| e.inside(if opt("validator").is_some() { "Parsing of collection validator failed" } else { "Failed to set validation options :: caused by :: Parsing of collection validator failed" }))?;
    }
    if let Some(e) = opt("changeStreamPreAndPostImages") {
        new.images = options::images(C, &e, &c.ns)?;
    }
    if let Some(e) = opt("expireAfterSeconds") {
        new.expire = options::expiry(&e, "clusteredIndex::expireAfterSeconds")?;
        new.expire.map_or(Ok(()), options::recent)?;
    }
    if let Some(e) = opt("timeseries") {
        if e.t != DOC {
            return options::wrong(C, "timeseries", &e, "object");
        }
        new.series = Some(have.series.as_ref().unwrap().change(e.v)?);
    }
    if let Some(v) = &mut new.view {
        if let Some(e) = opt("viewOn") {
            v.on = options::view_on(C, &e)?;
            if v.on.starts_with("system.buckets.") {
                return err(73, format!("Cannot modify view '{ns}' to point to an internal system.buckets collection"));
            }
        }
        v.pipeline = opt("pipeline").map_or(Ok(EMPTY.to_vec()), |e| options::pipeline(C, &e, &ns))?;
        check_view(cx, &ns, v, c.rule)?;
    }
    Ok(new)
}
/// Which index collMod changes and how: the old and the new values, as the command tells them. None: it leaves them all as they are.
fn index_change(cx: &mut Cx, c: &Coll, i: &El) -> Res<Option<(String, Vec<u8>)>> {
    for e in iter(i.v) {
        match e.key {
            _ if e.t == NULL && matches!(e.key, b"name" | b"keyPattern" | b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds") => {}
            b"name" if e.t != STR => return options::wrong("collMod.index", "name", &e, "string"),
            b"keyPattern" if e.t != DOC => return options::wrong("collMod.index", "keyPattern", &e, "object"),
            b"name" | b"keyPattern" => {}
            b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds" if e.is_num() || e.t == BOOL && e.key != b"expireAfterSeconds" => {}
            k @ (b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds") => {
                return err(TYPE, format!("BSON field 'collMod.index.{}' is the wrong type '{}', expected types '[long, int, bool, double, decimal]'", String::from_utf8_lossy(k), type_name(e.t)));
            }
            k => return err(40415, format!("BSON field 'collMod.index.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    let d = cx.srv.db.take(c)?;
    check_live(c)?;
    let part = |k: &str| get(i.v, k.as_bytes()).filter(|e| e.t != NULL);
    if c.series && part("expireAfterSeconds").is_some() {
        return err(72, "TTL indexes are not supported for time-series collections. Please refer to the documentation and use the top-level 'expireAfterSeconds' option instead");
    }
    let by = match (part("name"), part("keyPattern")) {
        (Some(n), None) => n,
        (None, Some(k)) => k,
        (Some(_), _) => return err(72, "Cannot specify both key pattern and name."),
        _ => return err(72, "Must specify either index name or key pattern."),
    };
    let changes = ["expireAfterSeconds", "hidden", "unique", "prepareUnique", "forceNonUnique"];
    if !changes.iter().any(|k| part(k).is_some()) {
        return err(72, "no expireAfterSeconds, hidden, unique, or prepareUnique field");
    }
    if by.as_str() == Some("_id_") || !c.series && by.t == DOC && is_id_key(by.v) {
        if c.options().clustered.is_some() {
            if part("hidden").is_some() {
                return err(6011800, "The 'hidden' option is not supported for a clusteredIndex");
            }
            return err(27, format!("cannot find index {} for ns {}", if by.t == DOC { json(&by) } else { "_id_".into() }, c.ns));
        }
        if part("expireAfterSeconds").is_some() {
            return err(72, "the _id field does not support TTL indexes");
        }
        return if part("hidden").is_some() { bad("can't hide _id index") } else { Ok(None) };
    }
    let alike: Vec<String> = d.idx.iter().filter(|x| by.t == DOC && x.def.keyed(by.v)).map(|x| json(&El { t: DOC, key: b"", v: &x.def.to_doc() })).collect();
    if alike.len() > 1 {
        return err(181, format!("index keyPattern {} matches {} indexes, must use index name. Conflicting indexes:{}", json(&by), alike.len(), alike.join(", ")));
    }
    let Some(n) = find_index(&d, &by) else {
        return err(27, format!("cannot find index {} for ns {}", if by.t == DOC { json(&by) } else { by.as_str().unwrap_or("").into() }, c.ns));
    };
    let ix = d.idx.iter().find(|i| i.def.name == n).unwrap();
    // everything that can be refused comes before the first change
    if c.series && part("prepareUnique").is_some() {
        return err(72, "cannot set 'prepareUnique' for indexes of a time-series collection.");
    }
    if let (crate::spec::Kind::Wild(_), Some(k)) = (&ix.def.kind, ["unique", "expireAfterSeconds"].iter().find(|k| part(k).is_some())) {
        return err(67, format!("Index type 'wildcard' does not support the '{k}' option"));
    }
    let ttl = part("expireAfterSeconds").map(|t| t.whole());
    if ttl.is_some_and(|t| t < 0) {
        return err(72, "TTL index 'expireAfterSeconds' option cannot be less than 0");
    }
    if part("prepareUnique").is_some_and(|p| p.truthy() && !ix.def.prepare) && ["expireAfterSeconds", "hidden", "unique"].iter().any(|k| part(k).is_some()) && !part("unique").is_some_and(|u| u.truthy()) {
        return err(72, "prepareUnique cannot be combined with any other modification.");
    }
    if part("forceNonUnique").is_some() {
        if part("unique").is_some() {
            return err(72, "collMod does not support 'unique' and 'forceNonUnique' options at the same time");
        }
        if !part("forceNonUnique").unwrap().truthy() {
            return bad("'forceNonUnique: false' is not supported");
        }
    }
    if let Some(u) = part("unique") {
        if !u.truthy() {
            return bad("Cannot make index non-unique");
        }
        if !ix.def.unique && !ix.def.prepare {
            return err(72, "Cannot make index unique with 'prepareUnique=false'. Run collMod to set it first.");
        }
        if !ix.def.unique {
            clashes(&cx.srv.db.log, &d, &n)?;
        }
    }
    if ttl.is_some() && ix.def.key.len() > 1 {
        return err(72, "TTL indexes are single-field indexes, compound indexes do not support TTL");
    }
    let did = oplog::doc(|o| {
        if let Some(t) = ttl {
            ix.def.ttl.inspect(|old| o.i64("expireAfterSeconds_old", *old));
            o.i64("expireAfterSeconds_new", t.min(i32::MAX as i64));
        }
        let mut switch = |k: &str, now: bool| {
            if let Some(new) = part(k).map(|e| e.truthy()).filter(|n| *n != now) {
                o.bool(&format!("{k}_old"), now);
                o.bool(&format!("{k}_new"), new);
            }
        };
        switch("hidden", ix.def.hidden);
        if !ix.def.unique && part("forceNonUnique").is_none() {
            switch("prepareUnique", ix.def.prepare);
        }
        if opt_bool(i.v, "unique", false) && !ix.def.unique {
            o.bool("unique_new", true);
        }
        if opt_bool(i.v, "forceNonUnique", false) && ix.def.unique {
            o.bool("forceNonUnique_new", true);
        }
    });
    Ok((!is_empty(&did)).then_some((n, did)))
}
fn change_index(cx: &Cx, c: &Coll, name: &str, did: &[u8]) -> Res<()> {
    let mut d = cx.srv.db.take(c)?;
    let was;
    {
        check_live(c)?;
        let Some(ix) = d.idx.iter_mut().find(|i| i.def.name == name) else { return err(27, format!("cannot find index {name} for ns {}", c.ns)) };
        was = (ix.def.ttl, ix.def.hidden, ix.def.prepare, ix.def.unique);
        for e in iter(did) {
            match e.key {
                b"expireAfterSeconds_new" => ix.def.ttl = Some(e.whole()),
                b"hidden_new" => {
                    ix.def.hidden = e.truthy();
                    // what is told of its use begins anew
                    ix.uses.store(0, Relaxed);
                    ix.since = now_ms();
                }
                b"prepareUnique_new" => ix.def.prepare = e.truthy(),
                b"unique_new" => (ix.def.unique, ix.def.prepare) = (true, false),
                b"forceNonUnique_new" => ix.def.unique = false,
                _ => {}
            }
        }
        c.note(&d);
    }
    let cat = cx.srv.db.change_catalog();
    if let Err(e) = cx.srv.db.save(&cat) {
        d.idx.iter_mut().filter(|i| i.def.name == name).for_each(|i| (i.def.ttl, i.def.hidden, i.def.prepare, i.def.unique) = was);
        c.note(&d);
        return Err(e);
    }
    drop(d);
    c.altered.store(cx.srv.db.log.last().ts, Release);
    Ok(())
}

// ---- profiler ----

fn set_profile(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("profile", "n!"), ("slowms", "n"), ("sampleRate", "n")])?;
    let level = cx.arg.whole();
    let asked = |k: &str| cx.has(k);
    let slow = asked("slowms");
    let steers = slow || asked("sampleRate");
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
        if (1..=2).contains(&level) && cx.srv.db.coll(&ns)?.is_none() {
            cx.srv.db.create(&ns, Options { capped: Some((1 << 20, 0)), ..Default::default() })?;
        }
        let mut all = cx.srv.db.profiles.write().unwrap();
        let p = all.entry(cx.db.into()).or_insert(fresh);
        was = p.clone();
        p.filter = filter.unwrap_or(p.filter.take());
        p.slow_ms = opt_int(cx.body, "slowms", p.slow_ms);
        if slow {
            crate::recent::limit(p.slow_ms.clamp(0, 3_600_000)); // as in MongoDB, this one is for all databases
        }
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
    o.i64("slowinprogms", 5000);
    o.f64("sampleRate", was.sample);
    if let Some((f, _)) = &was.filter {
        o.doc("filter", &crate::explain::normal(f));
    }
    if was.filter.is_some() || get(cx.body, b"filter").is_some_and(|f| f.t == DOC) {
        o.str("note", "When a filter expression is set, slowms and sampleRate are not used for profiling and slow-query log lines.");
    }
    Ok(())
}
/// The plan of a command in MongoDB's words, which has several for finding one document by its _id.
fn summary(cx: &Cx) -> String {
    let b = cx.body;
    let filter = match cx.name {
        "find" => opt_doc(b, "filter"),
        "aggregate" => get(b, b"pipeline").and_then(|p| p.items().next()).and_then(|s| get(s.v, b"$match")).map_or(EMPTY, |m| m.v),
        "update" | "delete" => opt_doc(cx.command.as_deref().unwrap_or(EMPTY), "q"),
        _ => opt_doc(b, "query"),
    };
    if cx.name == "count" && is_empty(filter) && cx.run.plan.is_empty() {
        return "RECORD_STORE_FAST_COUNT".into();
    }
    if cx.run.plan != "IDHACK" {
        return cx.run.plan.clone();
    }
    if iter(filter).any(|e| e.key != b"_id" || e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$"))) {
        return "IXSCAN { _id: 1 }".into();
    }
    let does = match cx.name {
        "update" | "delete" | "findAndModify" | "findandmodify" if cx.did[0] > cx.told.map_or(0, |t| t[2]) => return "IDHACK".into(),
        "delete" => ",EXPRESS_DELETE",
        "findAndModify" | "findandmodify" if opt_bool(b, "remove", false) => ",EXPRESS_DELETE",
        "update" | "findAndModify" | "findandmodify" => ",EXPRESS_UPDATE",
        _ => "",
    };
    format!("EXPRESS_IXSCAN {{ _id: 1 }}{does}")
}
/// One statement of an update or delete as the profiler shows it.
fn stated(cx: &Cx, s: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    let mut some = |names: &[&str]| names.iter().filter_map(|n| get(s, n.as_bytes())).for_each(|e| o.el(&e));
    // a name of an index is told as a document
    let hint = |o: &mut Vec<u8>| match get(s, b"hint") {
        Some(h) if h.t == STR => o.doc("hint", &crate::explain::doc_of("$hint", h.t, h.v)),
        Some(h) => o.el(&h),
        None => {}
    };
    if cx.name == "update" {
        some(&["q", "u", "c", "arrayFilters"]);
        hint(&mut o);
        o.bool("multi", opt_bool(s, "multi", false));
        o.bool("upsert", opt_bool(s, "upsert", false));
        ["collation", "sort"].iter().filter_map(|n| get(s, n.as_bytes())).for_each(|e| o.el(&e));
    } else {
        some(&["q", "limit"]);
        hint(&mut o);
        get(s, b"collation").iter().for_each(|e| o.el(e));
    }
    if let Some(e) = get(cx.body, b"comment") {
        o.el(&e);
    }
    o.end(d);
    o
}
/// The collection that an explained command is about.
fn explained<'a>(cx: &Cx<'a>) -> Option<&'a str> {
    if cx.name == "explain" { iter(cx.arg.v).next().and_then(|e| e.as_str()) } else { None }
}
/// Records one statement of an update or delete command, which has an entry of its own.
pub fn profile_part(cx: &mut Cx, s: &[u8], took: Duration, failed: Option<&Err>) {
    cx.command = Some(stated(cx, s));
    let told = cx.told.unwrap_or_default();
    cx.told = Some(told);
    profile(cx, took, 0, failed);
    cx.told = Some([cx.run.keys as i64, cx.run.docs as i64, cx.did[0], cx.did[1], cx.did[2], cx.nmod]);
    cx.command = None;
}
/// Commands that look for documents. Only these have counts of what they looked at.
const SEEKS: [&str; 11] = ["find", "aggregate", "getMore", "count", "distinct", "findAndModify", "findandmodify", "update", "delete", "mapReduce", "mapreduce"];
/// Commands that MongoDB's profiler passes over, as they use no database.
const PASSED: [&str; 14] = ["profile", "ping", "listCollections", "listDatabases", "hello", "isMaster", "ismaster", "buildInfo", "buildinfo", "serverStatus", "endSessions", "killOp", "currentOp", "whatsmyuri"];
/// Records a finished command when its database's profiler wants it.
pub fn profile(cx: &mut Cx, took: Duration, len: usize, failed: Option<&Err>) {
    let op = if cx.run.stored.is_some() { "insert" } else { op_kind(cx.name) };
    note_entry(cx, op, took, len, failed);
}
/// Records one operation of a bulkWrite, given as it was sent: `s` is the statement of the command it stands for.
pub fn profile_bulk(cx: &mut Cx, ns: &str, name: &str, op: &[u8], s: &[u8], took: Duration, failed: Option<&Err>, did: [i64; 3], nmod: i64, seen: [u64; 2]) {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let coll = V::str(coll);
    let _ = cx.within(db, name, coll.el(), s, |x| {
        (x.did, x.nmod, x.told) = (did, nmod, Some([seen[0] as i64, seen[1] as i64, 0, 0, 0, 0]));
        x.command = Some(op.to_vec());
        note_entry(x, "bulkWrite", took, 0, failed);
        Ok(())
    });
}
fn note_entry(cx: &mut Cx, op: &str, took: Duration, len: usize, failed: Option<&Err>) {
    let part = matches!(cx.name, "update" | "delete");
    // of a change stream it tells the batches alone
    if PASSED.contains(&cx.name) || part && cx.command.is_none() || cx.name == "aggregate" && cx.streams() {
        return;
    }
    let Some(p) = cx.srv.db.profiles.read().unwrap().get(cx.db).cloned() else { return };
    let ms = took.as_millis() as i64;
    if p.level == 0 || cx.arg.as_str() == Some("system.profile") || p.level == 1 && p.filter.is_none() && (ms < p.slow_ms || p.sample < 1.0 && crate::expr::random() >= p.sample) {
        return;
    }
    let o = entry(cx, op, took, len, failed, true);
    if p.filter.as_ref().is_some_and(|(_, m)| !m.matches(&o)) {
        return;
    }
    let ns = format!("{}.system.profile", cx.db);
    let db = &cx.srv.db;
    // Losing a profile entry must not fail the command it describes.
    crate::work::pin(); // the command is over: it cannot move to the pool any more
    let _ = db.coll(&ns).and_then(|c| c.map_or(Ok(0), |c| c.write().insert(&db.log, &c, &o)));
    crate::work::keys(); // the entry's own don't count for the next statement
}
/// What the profiler says of a finished command.
pub fn record(cx: &mut Cx, took: Duration, len: usize, failed: Option<&Err>) -> Vec<u8> {
    entry(cx, op_kind(cx.name), took, len, failed, false)
}
/// `part`: it may be one statement of several, which tells of its own waits only.
fn entry(cx: &mut Cx, op: &str, took: Duration, len: usize, failed: Option<&Err>, part: bool) -> Vec<u8> {
    let keyed = crate::work::keys();
    let was = cx.told.unwrap_or_default();
    let (keys, docs, nmod) = (cx.run.keys as i64 - was[0], cx.run.docs as i64 - was[1], cx.nmod - was[5]);
    let did = [cx.did[0] - was[2], cx.did[1] - was[3], cx.did[2] - was[4]];
    let ms = took.as_millis() as i64;
    let mut o = vec![];
    let d = o.begin();
    o.raw(OID, b"_id", &crate::update::new_oid());
    o.str("op", op);
    let about = || match (cx.arg.as_str().or(explained(cx)), cx.name) {
        (Some(c), _) => format!("{}.{c}", cx.db),
        (None, "dbStats") => cx.db.to_string(),
        (None, "aggregate") => format!("{}.$cmd.aggregate", cx.db),
        _ => format!("{}.$cmd", cx.db),
    };
    o.str("ns", &cx.ns.clone().unwrap_or_else(about));
    o.bool("isFromPriorityPortConnection", false);
    let c = cx.command.as_deref().unwrap_or(cx.body);
    let mut c = shown(cx.name, c);
    let origin = cx.cursor.1.as_deref();
    // getMore goes by the comment of its cursor, explain by that of the command it explains
    let from = if explained(cx).is_some() { Some(cx.arg.v) } else { origin };
    if let Some(e) = from.and_then(|x| get(x, b"comment")).filter(|_| get(&c, b"comment").is_none()) {
        c = oplog::doc(|o| {
            iter(&c).for_each(|x| o.el(&x));
            o.el(&e);
        });
    }
    o.doc("command", &c);
    if let Some(x) = origin {
        o.doc("originatingCommand", x);
    }
    if cx.cursor.0 != 0 {
        o.i64("cursorid", cx.cursor.0);
    }
    o.int("opid", cx.srv.next_op.load(Relaxed));
    // what was wrong from the start looked at nothing
    let seeks = SEEKS.contains(&cx.name) && !(failed.is_some() && cx.run.plan.is_empty() && docs == 0);
    if seeks {
        o.int("keysExamined", keys);
        o.int("docsExamined", docs);
    }
    if cx.run.sorts > 0 {
        o.bool("hasSortStage", true);
    }
    if cx.run.spills > 0 {
        o.bool("usedDisk", true);
    }
    if let Some(n) = cx.run.stored {
        o.int("ninserted", n);
    }
    // MongoDB runs these as an aggregate on the collection under the view
    let viewed = matches!(cx.name, "find" | "count" | "distinct") && cx.ns().ok().and_then(|ns| cx.srv.db.any(&ns).ok().flatten()).is_some_and(|c| c.is_view());
    if seeks && matches!(cx.name, "find" | "getMore") && !viewed {
        o.i32("nBatches", 1);
    }
    if seeks && (viewed || matches!(cx.name, "find" | "getMore" | "aggregate")) && !cx.open {
        o.bool("cursorExhausted", true);
    }
    let given = !matches!(cx.name, "insert" | "delete" | "update");
    if given {
        o.i32("numYield", 0);
    }
    let modifies = matches!(cx.name, "findAndModify" | "findandmodify");
    let removes = modifies && opt_bool(cx.body, "remove", false);
    match cx.name {
        "insert" => o.int("ninserted", did[0]),
        _ if cx.name == "delete" || removes => o.int("ndeleted", did[2]),
        _ if cx.name == "update" || modifies => {
            o.int("nMatched", did[1]);
            o.int("nModified", nmod);
            o.i32("nUpserted", did[0] as i32);
        }
        _ => {}
    }
    let new = matches!(cx.name, "insert" | "update") || modifies && !removes;
    if new && did[0] + nmod > 0 || cx.run.stored > Some(0) {
        o.int("keysInserted", keyed[0]);
    }
    if new && nmod > 0 || did[2] > 0 {
        o.int("keysDeleted", keyed[1]);
    }
    if seeks && given && !matches!(cx.name, "mapReduce" | "mapreduce") {
        o.int("nreturned", cx.nret);
    }
    if seeks && !matches!(&cx.run.plan[..], "" | "IDHACK" | "EOF") {
        // getMore goes by the command that opened its cursor
        let body = origin.unwrap_or(cx.body);
        let name = if origin.is_some() { iter(body).next().map_or("", |e| std::str::from_utf8(e.key).unwrap_or("")) } else { cx.name };
        let filter = match name {
            "find" => opt_doc(body, "filter"),
            "aggregate" => get(body, b"pipeline").and_then(|p| p.items().next()).and_then(|s| get(s.v, b"$match")).filter(|m| m.t == DOC).map_or(EMPTY, |m| m.v),
            "update" | "delete" => opt_doc(&c, "q"),
            _ => opt_doc(body, "query"),
        };
        let sort = get(body, b"sort").filter(|e| e.t == DOC).and_then(|e| crate::expr::parse_sort(&e).ok()).unwrap_or_default();
        let coll = iter(body).next().and_then(|e| e.as_str().map(str::to_string)).and_then(|n| cx.srv.db.coll(&format!("{}.{n}", cx.db)).ok().flatten());
        if let Ok(m) = query::parse_filter(filter) {
            let (shape, key) = crate::explain::hashes(&m, &sort, None, coll.as_deref());
            o.str("planCacheShapeHash", &shape);
            o.str("queryHash", &shape);
            o.str("planCacheKey", &key);
        }
    }
    if !given {
        o.i32("numYield", 0);
    }
    if matches!(cx.name, "find" | "aggregate" | "count" | "distinct") {
        o.str("queryShapeHash", &seen::shape_hash(cx));
    }
    o.str("planRanker", "none");
    if seeks && matches!(cx.name, "find" | "getMore" | "aggregate" | "distinct" | "mapReduce" | "mapreduce") {
        o.str("queryFramework", "classic");
    }
    if len > 0 {
        o.int("responseLength", len as i64);
        o.str("protocol", "op_msg");
    }
    o.int("millis", ms);
    o.int("micros", took.as_micros() as i64);
    waits::put(&mut o, part);
    let plan = summary(cx);
    if !plan.is_empty() {
        o.str("planSummary", &plan);
    }
    if let Some(e) = failed {
        o.f64("ok", 0.0);
        o.str("errMsg", &e.msg);
        o.str("errName", crate::err::code_name(e.code));
        o.i32("errCode", e.code);
    }
    o.date("ts", now_ms());
    o.str("client", cx.sess.who.addr.rsplit_once(':').map_or("", |x| x.0));
    if !cx.sess.who.app().is_empty() {
        o.str("appName", cx.sess.who.app());
    }
    put_users(&mut o, "allUsers", &cx.sess.users);
    o.str("user", &cx.sess.users.first().map_or(String::new(), |u| format!("{}@{}", u.0, u.1)));
    o.end(d);
    o
}

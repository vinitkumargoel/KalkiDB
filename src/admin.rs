//! Commands around the data: collections, indexes, users and roles, statistics, the profiler and explain.
use crate::agg::Env;
use crate::auth::{self, Scram, X509};
use crate::bson::*;
use crate::check;
use crate::cmd::{Cx, Kind, Need, OpInfo, Spec, Who, find_query, hint, op_kind, open_agg, open_cursor, shown};
use crate::{collation, compress};
use crate::err::*;
use crate::gate;
use crate::exec::{self, find_any, Cursor, Query, Run, check_live, now_ms};
use crate::expr::json;
use crate::index::Def;
use crate::oplog;
use crate::options::{self, Check, Options, View, invalid};
use crate::plan::{Access, Plan};
use crate::query::{self, M};
use crate::rights::{self, On};
use crate::server::say;
use crate::state;
use crate::status::{self, Event};
use crate::store::{Coll, Data, Db, Profile, id_key, put_roles};
use crate::users;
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
        "compact" => Spec(compact, Ns("compact"), true),
        "fsync" => Spec(fsync, Cluster("fsync"), true),
        "fsyncUnlock" => Spec(fsync_unlock, Cluster("unlock"), false),
        "profile" => Spec(set_profile, Signed, true),
        "currentOp" => Spec(current_op, Signed, true),
        "killOp" => Spec(kill_op, Signed, false),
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

/// What tells a server without a replica set from others.
static ALONE: LazyLock<[u8; 12]> = LazyLock::new(random_bytes);

fn hello(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let old = cx.name != "hello";
    check::hello(cx.name, cx.body)?;
    if let Some(c) = get(cx.body, b"client") {
        if cx.sess.met && !cx.waited() {
            return err(186, "The client metadata document may only be sent in the first hello");
        }
        cx.srv.introduce(&cx.sess.who, c.v);
    }
    cx.sess.met = true;
    let (seen, most) = (get(cx.body, b"topologyVersion").filter(|e| e.t == DOC), get(cx.body, b"maxAwaitTimeMS").and_then(|e| e.as_i64()));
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
    let common = get(cx.body, b"compression").map_or(vec![], |c| compress::common(c.items().filter_map(|x| x.as_str())));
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
        let m = auth::mechs(&*cx.srv.db.catalog()?, &name)?;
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
        let cat = cx.srv.db.catalog()?;
        let r = if get(s, b"saslStart").is_some() && mech == X509 {
            auth::certificate_step(&cat, cx.sess, opt_str(s, "db").unwrap_or(""), s, o)
        } else if get(s, b"saslStart").is_some() {
            Scram::start(&cat, opt_str(s, "db").unwrap_or(""), s, o).map(|x| cx.sess.scram = Some(x))
        } else if get(s, b"authenticate").is_some() && opt_str(s, "mechanism") == Some(auth::X509) {
            auth::certificate(&cat, cx.sess, "$external", opt_str(s, "user")).map(|n| put_certified(&n, o))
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
    if let Some(e) = most.filter(|e| !e.is_num()) {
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
        put_num(o, "maxSize", s, scale);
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
    cx.fields(&[("scale", "n")])?;
    let scale = get(cx.body, b"scale").map_or(1, |s| s.as_f64() as i64);
    if scale < 1 {
        return bad(format!("BSON field 'scale' value must be >= 1, actual value '{scale}'"));
    }
    match cx.srv.db.coll(&ns)? {
        Some(c) => stats_of(&c, scale, o),
        None if ns == "local.oplog.rs" && cx.srv.db.log.replicated() => {
            let db = &cx.srv.db;
            let ((used, _), n) = (db.log.usage(), db.log.entries());
            o.str("ns", &ns);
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
            o.i32("totalIndexSize", 0);
            o.int("totalSize", used as i64 / scale);
            o.doc("indexSizes", EMPTY);
            o.int("scaleFactor", scale);
        }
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
fn db_stats(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("scale", "n"), ("freeStorage", "n")])?;
    let scale = get(cx.body, b"scale").map_or(1, |s| s.as_f64() as i64);
    if !(1..=1 << 50).contains(&scale) {
        return bad("Scale factor must be greater than zero and less than or equal to 2^50");
    }
    let free = opt_int(cx.body, "freeStorage", 0) != 0;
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
    if n == 0 {
        return Ok(());
    }
    let (used, total) = cx.srv.db.disk_space();
    o.f64("fsUsedSize", size(used as i64));
    o.f64("fsTotalSize", size(total as i64));
    Ok(())
}
fn list_databases(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let asked = get(cx.body, b"authorizedDatabases").filter(|e| e.t != NULL).map(|e| e.truthy());
    let may = cx.may(&On::Cluster, "listDatabases");
    if asked == Some(false) && !may {
        return err(UNAUTHORIZED, "Insufficient permissions to list all databases");
    }
    let all = !cx.srv.auth || may && asked != Some(true);
    let filter = cx.filter(get(cx.body, b"filter"))?;
    let name_only = opt_bool(cx.body, "nameOnly", false);
    let mut sizes: std::collections::BTreeMap<String, i64> = Default::default();
    sizes.insert("admin".into(), 0); // it always holds the users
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
        own = name_only && opt_bool(cx.body, "authorizedCollections", false) && rights::any_in(&cx.sess.privs, cx.db);
        if !own {
            cx.need(On::Db(cx.db), "listCollections")?;
        }
    }
    let filter = cx.filter(get(cx.body, b"filter").filter(|f| f.t != NULL))?;
    let mut v = vec![];
    for c in colls(&cx.srv.db, cx.db)? {
        if own && !rights::any_on(&cx.sess.privs, &On::Ns(cx.db, c.name())) {
            continue;
        }
        let mut x = vec![];
        let d = x.begin();
        x.str("name", c.name());
        let kept = c.options();
        x.str("type", kept.kind());
        if !name_only {
            x.doc("options", &kept.to_doc());
            let i = x.begin_el(DOC, b"info");
            x.bool("readOnly", c.is_view());
            if !c.is_view() {
                x.raw(BIN, b"uuid", &[&[16, 0, 0, 0, 4][..], &c.uuid].concat());
            }
            x.end(i);
            if kept.kind() == "collection" && kept.clustered.is_none() {
                x.doc("idIndex", &id_spec(c.rule));
            }
        }
        x.end(d);
        if filter.matches(&x) {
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
            if filter.matches(&x) {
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
pub fn source(cx: &mut Cx, name: &str, e: &El, from: Option<&str>) -> Res<Vec<u8>> {
    let mut o = vec![];
    let me = cx.srv.host();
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
            one("_id_", &id_key(), d.by_id.as_ref().map_or(0, |i| i.uses.load(Relaxed)), start, &id_spec(c.rule));
            for i in d.ready() {
                one(&i.def.name, &i.def.key_doc, i.uses.load(Relaxed), i.since, &i.def.to_doc());
            }
        }
        "$querySettings" => state::list_settings(&mut o),
        "$currentOp" => {
            let all = opt_bool(e.v, "allUsers", false);
            if all || cx.srv.auth && cx.sess.users.is_empty() && !users::nobody(cx) {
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
    let at = crate::date::Zone::get("UTC").and_then(|z| crate::date::format("%Y-%m-%dT%H:%M:%S.%L+00:00", start, &z)).unwrap_or_default();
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
    if matches!(i.kind, "query" | "getmore") || get(&i.command, b"aggregate").is_some() {
        o.str("queryFramework", "classic");
    }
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
    o.doc("locks", EMPTY);
    o.bool("waitingForLock", false);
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
    let me = cx.srv.host();
    // everything that is not an option of its own is a test for the operations
    let mut f = vec![];
    let d = f.begin();
    iter(cx.body).skip(1).filter(|e| !crate::cmd::generic(e.key) && !matches!(e.key, b"$ownOps" | b"$all" | b"$truncateOps")).for_each(|e| f.el(&e));
    f.end(d);
    let f = query::parse(&f)?;
    let ops = ops(cx, !own);
    let mut all = vec![];
    for i in &ops {
        let mut x = vec![];
        op_doc(i, &me, &mut x);
        all.push(x);
    }
    if !own && get(cx.body, b"$all").is_some_and(|a| a.truthy()) {
        let clients: Vec<_> = cx.srv.clients.lock().unwrap().iter().filter(|(id, _)| !ops.iter().any(|i| i.conn == **id)).map(|(id, w)| (*id, w.clone())).collect();
        for (id, who) in clients {
            let mut x = vec![];
            let d = x.begin();
            who_doc(id, &who, false, now_ms(), &me, &mut x);
            x.end(d);
            all.push(x);
        }
    }
    let a = o.begin_el(ARRAY, b"inprog");
    all.iter().filter(|x| f.matches(x)).enumerate().for_each(|(n, x)| o.raw(DOC, &idx(n), x));
    o.end(a);
    if gate::locked() {
        o.bool("fsyncLock", true);
        o.str("info", "use db.fsyncUnlock() to terminate the fsync write/snapshot lock");
    }
    Ok(())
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
        if !(-2147483648.0..4294967296.0).contains(&n) {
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
fn compact(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("force", "f"), ("dryRun", "f"), ("freeSpaceTargetMB", "n")])?;
    if get(cx.body, b"freeSpaceTargetMB").is_some_and(|t| t.is_num() && t.as_f64() < 1.0) {
        return bad(format!("BSON field 'freeSpaceTargetMB' value must be >= 1, actual value '{}'", opt_int(cx.body, "freeSpaceTargetMB", 0)));
    }
    need_coll(cx, "collection does not exist: ")?;
    let before = cx.srv.db.log.usage().0;
    cx.srv.db.tidy()?;
    o.i64("bytesFreed", before.saturating_sub(cx.srv.db.log.usage().0) as i64);
    Ok(())
}

// ---- collections and indexes ----

fn create(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    users::may_create(cx, cx.arg.as_str().unwrap_or(""))?;
    let ns = cx.ns()?;
    let b = cx.body;
    let new = Options::parse(b, &ns)?;
    let db = &cx.srv.db;
    if let Some(v) = &new.view {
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
            (None, Some(_)) => exists("is a collection".into()),
            (Some(a), Some(b)) if a.on != b.on => exists(format!("is a view on {}.{} rather than {}.{}", cx.db, a.on, cx.db, b.on)),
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
    if let Some(s) = series.filter(|s| s.meta.is_some()) {
        // the index MongoDB gives them
        let mut d = vec![];
        let a = d.begin();
        let k = d.begin_el(DOC, b"key");
        d.i32(s.meta.as_deref().unwrap(), 1);
        d.i32(&s.time, 1);
        d.end(k);
        d.str("name", &format!("{}_1_{}_1", s.meta.as_deref().unwrap(), s.time));
        d.end(a);
        c.build_index(&db.log, Def::parse(&d)?, compare, &mut || Ok(()))?;
        db.save(&db.change_catalog())?;
    }
    Ok(())
}
/// Refuses a view that would lead back to itself or sort strings another way than what it is on.
fn check_view(cx: &Cx, ns: &str, v: &View, rule: collation::Rule) -> Res<()> {
    /// Follows everything a view reads, depth first.
    fn follow(cx: &Cx, ns: &str, v: &View, rule: collation::Rule, path: &mut Vec<String>, seen: &mut Vec<String>) -> Res<()> {
        let mut on = vec![v.on.clone()];
        crate::cmd::others(&El { t: ARRAY, key: b"", v: &v.pipeline }, &mut on);
        for n in on {
            let next = format!("{}.{n}", cx.db);
            path.push(next.clone());
            if next == ns {
                return err(5, format!("View cycle detected: {}", path.join(" => ")));
            }
            if path.len() > 22 {
                return err(165, format!("View depth limit exceeded; maximum depth is 20: {}", path.join(" => ")));
            }
            if !seen.contains(&next)
                && let Some(c) = cx.srv.db.any(&next)?.filter(|c| c.is_view())
            {
                if !collation::same(c.rule, rule) {
                    return err(167, format!("View {ns} has conflicting collation with view {next}"));
                }
                follow(cx, ns, c.options().view.as_ref().unwrap(), rule, path, seen)?;
                seen.push(next);
            }
            path.pop();
        }
        Ok(())
    }
    follow(cx, ns, v, rule, &mut vec![ns.to_string(), ns.to_string()], &mut vec![])
}
fn drop_coll(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if ns == "local.oplog.rs" && cx.srv.db.log.replicated() {
        return err(5255000, "can't drop live oplog while replicating");
    }
    if cx.db == "admin" && users::SYSTEM.contains(&cx.arg.as_str().unwrap()) {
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
    if cx.arg.as_i64() != Some(1) {
        return err(5255100, "Have to pass 1 as 'drop' parameter");
    }
    if cx.db == "admin" {
        return err(20, "Dropping the 'admin' database is prohibited.");
    }
    cx.srv.db.drop_db(cx.db).map(|_| ())
}
fn rename(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[(cx.name, "s!"), ("to", "s!"), ("stayTemp", "b")])?;
    if get(cx.body, b"dropTarget").is_some_and(|e| !matches!(e.t, BOOL | BIN | NULL)) {
        return err(TYPE, "BSON field 'renameCollection.dropTarget' is the wrong type, expected types '[bool, binData]'");
    }
    let (from, to) = (cx.arg.as_str().unwrap_or(""), opt_str(cx.body, "to").unwrap_or(""));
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
    cx.srv.db.rename(from, to, replace)
}
/// Refuses the kinds of index a time series does not take.
fn series_index(d: &Def, t: &options::Series) -> Res<()> {
    if d.key_doc == id_key() {
        return bad("The index name '_id_' is reserved for the _id index, which must have key pattern {_id: 1}, found key: { control.min._id: 1, control.max._id: 1 }");
    }
    if d.unique {
        return invalid("Unique indexes are not supported on time-series collections");
    }
    let meta = d.key.iter().all(|(p, _)| t.is_meta(&p.s));
    if d.sparse && !meta {
        return invalid("Sparse indexes are not supported on time-series measurements");
    }
    let mut f = vec![];
    let on_meta = d.partial.as_ref().is_some_and(|(_, m)| crate::plan::filter_fields(m, &mut f) && f.iter().all(|f| t.is_meta(f)));
    if d.ttl.is_some() && (!on_meta || d.key[0].0.s != t.time) {
        return invalid("TTL indexes on time-series collections require a partialFilterExpression on the metaField");
    }
    for e in iter(&d.key_doc).filter(|e| e.as_str() == Some("hashed")) {
        if !t.is_meta(&String::from_utf8_lossy(e.key)) {
            let k = json(&El { t: DOC, key: b"", v: &d.key_doc });
            return err(
                67,
                format!(
                    "BadValue: Invalid index spec for time-series collection: {k}. Indexes on measurement fields must be ascending or descending (numbers only), or '2dsphere': {}: \"hashed\"",
                    String::from_utf8_lossy(e.key)
                ),
            );
        }
    }
    Ok(())
}
/// Is there already an index like this one? Some(true): the very same; an error: one that clashes.
fn compare(have: &Def, new: &Def) -> Res<bool> {
    let ident = |d: &Def| (d.shape(), d.partial.as_ref().map(|p| p.0.clone()), d.unique, d.sparse, d.rule.map(|r| r as *const _));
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
    let have = db.coll(&ns)?;
    // an index compares strings as its collection does, unless it says otherwise
    let specs: Vec<Vec<u8>> = specs
        .into_iter()
        .map(|s| match have.as_ref().and_then(|c| c.rule).filter(|_| get(s, b"collation").is_none()) {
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
    for s in &specs {
        if let Some(e) = iter(s).find(|e| !lax && !INDEX_OPTIONS.contains(&&String::from_utf8_lossy(e.key)[..])) {
            return err(197, format!("The field '{}' is not valid for an index specification", String::from_utf8_lossy(e.key)));
        }
        for k in ["key", "name"] {
            match (k, get(s, k.as_bytes())) {
                (_, None) => return err(PARSE, format!("The '{k}' field is a required property of an index specification")),
                ("key", Some(e)) if e.t != DOC => return err(TYPE, format!("The field 'key' must be an object, but got {}", type_name(e.t))),
                ("name", Some(e)) if e.t != STR => return err(TYPE, format!("The field 'name' must be a string, but got {}", type_name(e.t))),
                _ => {}
            }
        }
        if get(s, b"collation").is_some_and(|c| c.t == DOC && is_empty(c.v)) {
            return bad("The field 'collation' cannot be an empty object.");
        }
        let d = Def::parse(s)?;
        crate::spec::check(s, &d)?;
        if d.key_doc == id_key() && !collation::same(d.rule, have.as_ref().and_then(|c| c.rule)) {
            return bad("The _id index must have the same collation as the collection.");
        }
        if let Some(t) = have.as_ref().and_then(|c| c.options().series.clone()) {
            series_index(&d, &t)?;
        }
    }
    let txn = cx.run.view.as_ref().and_then(|v| v.txn.clone());
    if let Some(q) = get(cx.body, b"commitQuorum").filter(|q| q.t != NULL) {
        match (q.as_str(), q.is_num()) {
            (Some(""), _) => return err(PARSE, "commitQuorum can't be an empty string"),
            (Some(_), _) => {}
            (_, true) if !(0..=50).contains(&(q.as_f64() as i64)) => return err(PARSE, "commitQuorum has to be a non-negative number and not greater than 50"),
            (_, true) => {}
            _ => return err(TYPE, format!("BSON field 'createIndexes.commitQuorum' is the wrong type '{}', expected types '[long, decimal, int, string, double]'", type_name(q.t))),
        }
        if cx.srv.repl.is_none() {
            return bad("Standalones can't specify commitQuorum");
        }
    }
    let made = txn.is_some() || db.coll(&ns)?.is_none();
    let c = cx.coll_or_new(&ns)?;
    if let Some(t) = &txn
        && (!t.made.lock().unwrap().contains_key(&ns) || t.over(c.id).is_some_and(|o| !o.docs.is_empty()))
    {
        return err(263, format!("Cannot create new indexes on existing collection {ns} in a multi-document transaction."));
    }
    if txn.is_none() {
        drop(db.take(&c)?); // what open transactions have written was not checked against a new index
    }
    let kept = c.options();
    let own = (!c.series && kept.clustered.is_none()) as usize; // the index on _id
    let before = c.read().ready().count() + own;
    let mut mine = vec![];
    let mut build = || {
        for s in &specs {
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
        if txn.is_some() { Ok(()) } else { db.save(&db.change_catalog()) }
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
    if before != after && cx.srv.repl.is_some() {
        o.str("commitQuorum", "votingMembers");
    }
    if before == after {
        o.str("note", "all indexes already exist");
    } else if after - before < specs.len() {
        o.str("note", "index already exists");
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
    if !matches!(which.t, STR | DOC | ARRAY) || which.items().any(|e| which.t == ARRAY && e.t != STR) {
        return err(TYPE, format!("BSON field 'dropIndexes.index' is the wrong type '{}', expected types '[string, object]'", type_name(which.t)));
    }
    drop(cx.srv.db.take(&c)?); // open transactions that wrote here end first
    let (was, before) = (c.read().ready().count() + 1, c.read_defs());
    let all = which.as_str() == Some("*") || which.t == ARRAY && iter(which.v).any(|e| e.as_str() == Some("*"));
    {
        let mut d = c.write();
        check_live(&c)?;
        let one = [which];
        let list: Vec<El> = if which.t == ARRAY { iter(which.v).collect() } else { one.to_vec() };
        if all {
            d.idx.retain(|i| !i.done());
        } else {
            let mut gone = vec![];
            for e in list {
                if let Some(name) = &d.clustered
                    && (e.as_str() == Some(name) || e.t == DOC && e.v == id_key())
                {
                    return err(5979800, "It is illegal to drop the clusteredIndex");
                }
                if e.as_str() == Some("_id_") || e.t == DOC && e.same(&El { t: DOC, key: b"", v: &id_key() }) {
                    return err(72, "cannot drop _id index");
                }
                let same: Vec<&Def> = d.ready().map(|i| &i.def).filter(|i| if e.t == DOC { e.same(&El { t: DOC, key: b"", v: &i.key_doc }) } else { e.as_str() == Some(&i.name) }).collect();
                if same.len() > 1 {
                    let list: Vec<String> = same.iter().map(|i| json(&El { t: DOC, key: b"", v: &i.to_doc() })).collect();
                    return err(181, format!("{} indexes found for key: {}, identify by name instead. Conflicting indexes: {}", same.len(), json(&e), list.join(", ")));
                }
                gone.extend(same.iter().map(|i| i.name.clone()));
            }
            d.idx.retain(|i| !gone.contains(&i.def.name));
        }
        c.note(&d);
    }
    let after = c.read_defs();
    before.iter().filter(|d| !after.contains(d)).for_each(|d| oplog::unindexed(&c, d));
    if before.len() == after.len() {
        o.int("nIndexesWas", was as i64);
        return Ok(());
    }
    let cat = cx.srv.db.change_catalog();
    cx.srv.db.save(&cat)?;
    c.altered.store(cx.srv.db.log.last().ts, Release);
    o.int("nIndexesWas", was as i64);
    if all {
        o.str("msg", "non-_id indexes dropped for collection");
    }
    Ok(())
}
/// collMod's cappedSize and cappedMax.
/// What a collection's options were, as the oplog has it.
fn old_options(c: &Coll) -> Vec<u8> {
    oplog::doc(|o| {
        let d = o.begin_el(DOC, b"collectionOptions_old");
        oplog::uuid(o, "uuid", &c.uuid);
        c.options().put(o);
        o.end(d);
    })
}
fn relimit(cx: &Cx, c: &Coll) -> Res<()> {
    let [size, max] = ["cappedSize", "cappedMax"].map(|k| get(cx.body, k.as_bytes()).filter(|e| e.is_num()).map(|e| e.as_f64() as i64));
    if size.or(max).is_none() {
        return Ok(());
    }
    if let Some(s) = size.filter(|s| !(1..=1 << 50).contains(s)) {
        return bad(if s < 1 { format!("BSON field 'cappedSize' value must be >= 1, actual value '{s}'") } else { format!("BSON field 'cappedSize' value must be <= 1125899906842624, actual value '{s}'") });
    }
    let Some((s, m)) = c.capped else { return err(72, "Collection must be capped.") };
    let m = max.map_or(m, |m| if m <= 0 { i32::MAX as i64 } else { m });
    let asked = |o: &mut Vec<u8>| {
        o.int("cappedSize", size.unwrap_or(s));
        o.int("cappedMax", m);
    };
    oplog::altered(c, "collMod", old_options(c), asked);
    cx.srv.db.limit(c, (size.unwrap_or(s), m), true)
}
fn coll_mod(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.srv.auth && get(cx.body, b"viewOn").is_some() != get(cx.body, b"pipeline").is_some() {
        return err(72, "Must specify both 'viewOn' and 'pipeline' when modifying a view and auth is enabled");
    }
    users::may_show(cx, cx.arg.as_str().unwrap_or(""))?;
    let (ns, b) = (cx.ns()?, cx.body);
    let Some(c) = cx.srv.db.any(&ns)? else { return err(NS_NOT_FOUND, format!("namespace does not exist: {ns}")) };
    let have = c.options();
    let kind = have.kind();
    for e in iter(b).skip(1).filter(|e| e.t != NULL) {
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
    if dry && get(opt_doc(b, "index"), b"unique").is_none() {
        return err(72, "dry run mode requires an valid index modification.");
    }
    const C: &str = "collMod";
    let opt = |k: &str| get(b, k.as_bytes()).filter(|e| e.t != NULL);
    const OPTIONS: [&str; 8] = ["validator", "validationLevel", "validationAction", "changeStreamPreAndPostImages", "timeseries", "expireAfterSeconds", "viewOn", "pipeline"];
    if OPTIONS.iter().any(|k| opt(k).is_some()) {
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
        }
        if let Some(e) = opt("changeStreamPreAndPostImages") {
            new.images = options::images(C, &e)?;
        }
        if let Some(e) = opt("expireAfterSeconds") {
            new.expire = options::expiry(&e, "clusteredIndex::expireAfterSeconds")?;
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
            }
            v.pipeline = opt("pipeline").map_or(Ok(EMPTY.to_vec()), |e| options::pipeline(C, &e, &ns))?;
            check_view(cx, &ns, v, c.rule)?;
        }
        drop(cx.srv.db.take(&c)?); // what open transactions have written followed the old options
        oplog::altered(&c, "collMod", old_options(&c), |o| iter(b).skip(1).filter(|e| OPTIONS.iter().any(|k| k.as_bytes() == e.key)).for_each(|e| o.el(&e)));
        cx.srv.db.alter(&c, |o| {
            *o = new;
            Ok(())
        })?;
        c.altered.store(cx.srv.db.log.last().ts, Release);
    }
    if c.is_view() {
        return Ok(());
    }
    relimit(cx, &c)?;
    let Some(c) = cx.srv.db.coll(&c.ns)? else { return Ok(()) };
    let Some(i) = get(cx.body, b"index").filter(|i| i.t == DOC) else { return Ok(()) };
    for e in iter(i.v) {
        match e.key {
            b"name" | b"keyPattern" => {}
            b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds" if e.is_num() || e.t == BOOL && e.key != b"expireAfterSeconds" => {}
            k @ (b"hidden" | b"unique" | b"prepareUnique" | b"forceNonUnique" | b"expireAfterSeconds") => {
                return err(TYPE, format!("BSON field 'collMod.index.{}' is the wrong type '{}', expected types '[long, int, bool, double, decimal]'", String::from_utf8_lossy(k), type_name(e.t)));
            }
            k => return err(40415, format!("BSON field 'collMod.index.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    let mark;
    {
        let mut d = c.write();
        check_live(&c)?;
        let by = match (get(i.v, b"name"), get(i.v, b"keyPattern")) {
            (Some(n), None) => n,
            (None, Some(k)) => k,
            (Some(_), _) => return err(72, "Cannot specify both key pattern and name."),
            _ => return err(72, "Must specify either index name or key pattern"),
        };
        mark = o.len();
        let changes = ["expireAfterSeconds", "hidden", "unique", "prepareUnique", "forceNonUnique"];
        if !changes.iter().any(|k| get(i.v, k.as_bytes()).is_some()) {
            return err(72, "no expireAfterSeconds, hidden, unique, or prepareUnique field");
        }
        if by.as_str() == Some("_id_") || by.t == DOC && by.v == id_key() {
            if get(i.v, b"expireAfterSeconds").is_some() {
                return err(72, "the _id field does not support TTL indexes");
            }
            return if opt_bool(i.v, "hidden", false) { bad("can't hide _id index") } else { Ok(()) };
        }
        let Some(n) = find_index(&d, &by) else {
            return err(27, format!("cannot find index {} for ns {}", if by.t == DOC { json(&by) } else { by.as_str().unwrap_or("").into() }, c.ns));
        };
        let ix = d.idx.iter_mut().find(|i| i.def.name == n).unwrap();
        // everything that can be refused comes before the first change
        if let Some(u) = get(i.v, b"unique") {
            if !u.truthy() {
                return bad("Cannot make index non-unique");
            }
            if !ix.def.unique && !ix.def.prepare {
                return err(72, "Cannot make index unique with 'prepareUnique=false'. Run collMod to set it first.");
            }
            if !ix.def.unique && ix.repeats() {
                return err(359, "Cannot convert the index to unique. Please resolve conflicting documents before running collMod again.");
            }
        }
        if dry {
            return Ok(());
        }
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
        let mut switch = |k: &str, now: &mut bool| {
            if let Some(new) = get(i.v, k.as_bytes()).map(|e| e.truthy()).filter(|n| n != now) {
                o.bool(&format!("{k}_old"), *now);
                o.bool(&format!("{k}_new"), new);
                *now = new;
            }
        };
        switch("hidden", &mut ix.def.hidden);
        if !ix.def.unique {
            switch("prepareUnique", &mut ix.def.prepare);
        }
        if opt_bool(i.v, "unique", false) && !ix.def.unique {
            (ix.def.unique, ix.def.prepare) = (true, false);
            o.bool("unique_new", true);
        }
        if opt_bool(i.v, "forceNonUnique", false) && ix.def.unique {
            ix.def.unique = false;
            o.bool("forceNonUnique_new", true);
        }
        c.note(&d);
    }
    let mut old = old_options(&c);
    old.truncate(old.len() - 1);
    let x = old.begin_el(DOC, b"indexOptions_old");
    for e in iter(&oplog::doc(|x| x.extend_from_slice(&o[mark..]))).filter(|e| e.key.ends_with(b"_old")) {
        old.raw(e.t, e.key.strip_suffix(b"_old").unwrap(), e.v);
    }
    old.end(x);
    old.end(0);
    oplog::altered(&c, "collMod", old, |o| o.el(&i));
    let cat = cx.srv.db.change_catalog();
    cx.srv.db.save(&cat)?;
    c.altered.store(cx.srv.db.log.last().ts, Release);
    Ok(())
}

// ---- profiler ----

fn set_profile(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("profile", "n"), ("slowms", "n"), ("sampleRate", "n")])?;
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
            cx.srv.db.create(&ns, Options { capped: Some((1 << 20, 0)), ..Default::default() })?;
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
    o.i64("slowinprogms", 5000);
    o.f64("sampleRate", was.sample);
    if let Some((f, _)) = &was.filter {
        o.doc("filter", f);
    }
    if was.filter.is_some() || get(cx.body, b"filter").is_some_and(|f| f.t == DOC) {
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
    o.bool("isFromPriorityPortConnection", false);
    let c = cx.command.as_deref().unwrap_or(cx.body);
    o.doc("command", &shown(cx.name, c));
    o.int("opid", cx.srv.next_op.load(Relaxed));
    if matches!(cx.name, "find" | "getMore") {
        o.i32("nBatches", 1);
        o.bool("cursorExhausted", !cx.open);
    }
    if cx.name != "insert" {
        o.int("keysExamined", cx.run.keys as i64);
        o.int("docsExamined", cx.run.docs as i64);
    }
    match cx.name {
        "insert" => o.int("ninserted", cx.did[0]),
        "delete" => o.int("ndeleted", cx.did[2]),
        "update" => {
            o.int("nMatched", cx.did[1]);
            o.int("nModified", cx.nmod);
            o.i32("nUpserted", cx.did[0] as i32);
        }
        _ => o.int("nreturned", cx.nret),
    }
    o.i32("numYield", 0);
    o.int("responseLength", len as i64);
    o.str("protocol", "op_msg");
    o.int("millis", ms);
    o.int("micros", took.as_micros() as i64);
    if !cx.run.plan.is_empty() {
        o.str("planSummary", &cx.run.plan);
    }
    if let Some(e) = failed {
        o.bool("ok", false);
        o.str("errMsg", &e.msg);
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
    let b = cx.arg.v;
    if iter(b).next().is_some_and(|e| e.key == b"bulkWrite") {
        if cx.db != "admin" {
            return err(UNAUTHORIZED, "bulkWrite may only be run against the admin database.");
        }
        crate::cmd::known("bulkWrite", b)?;
        let (db, one) = crate::bulk::to_explain(b)?;
        return explain_in(cx, &db, &one, b, run, o);
    }
    explain_of(cx, b, run, o)
}
/// Explains `b`, running it when `run` is set (writes are never carried out).
pub fn explain_of(cx: &mut Cx, b: &[u8], run: bool, o: &mut Vec<u8>) -> Res<()> {
    let db = cx.db;
    explain_in(cx, db, b, b, run, o)
}
/// The same in any database. `command`: what the client asked to have explained.
fn explain_in(cx: &mut Cx, db: &str, b: &[u8], command: &[u8], run: bool, o: &mut Vec<u8>) -> Res<()> {
    let Some(first) = iter(b).next() else { return bad("nothing to explain") };
    let name = query::key_str(first.key)?;
    crate::cmd::known(name, b)?;
    let coll = first.as_str().unwrap_or("");
    let ns = format!("{db}.{coll}");
    let acts: &[&str] = match name {
        "update" => &["update"],
        "delete" => &["remove"],
        "findAndModify" | "findandmodify" if opt_bool(b, "remove", false) => &["find", "remove"],
        "findAndModify" | "findandmodify" => &["find", "update"],
        _ => &["find"],
    };
    for a in acts {
        cx.need(On::Ns(db, coll), a)?;
    }
    cx.run.settings = state::settings_for(name, b, cx.db);
    let start = std::time::Instant::now();
    let mut n = 0;
    let c = cx.srv.db.any(&ns)?;
    crate::cmd::collate(name, b, c.as_deref())?;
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
            crate::cmd::collate(name, &s, c.as_deref())?;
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
    let mut shape = Shape { sort: q.sort.clone(), limit: q.limit, skip: q.skip, proj: proj.as_ref().map(|p| p.covered_fields().is_some()), unproject: false };
    if let Some((_, info)) = &agg {
        if let Some((_, sort, limit, skip, _, fields)) = info {
            shape = Shape { sort: sort.clone(), limit: *limit, skip: *skip, proj: fields.then_some(true), unproject: true };
        }
    } else if let Some(c) = &c {
        let mut r = Run { deadline: cx.run.deadline, killed: cx.run.killed.clone(), settings: cx.run.settings.clone(), ..Default::default() };
        let mut cu = Cursor::open(&cx.srv.db, c.clone(), q, &mut r)?;
        if run {
            cu.each(&cx.srv.db, &mut r, &mut |_, _| {
                n += 1;
                Ok(true)
            })?;
        }
        (cx.run.docs, cx.run.keys, cx.run.plan_detail, cx.run.filtered) = (r.docs, r.keys, r.plan_detail, r.filtered);
    }
    let plan = cx.run.plan_detail.clone();
    let body = |o: &mut Vec<u8>, cx: &Cx| {
        let p = o.begin_el(DOC, b"queryPlanner");
        o.str("namespace", &ns);
        o.bool("indexFilterSet", cx.run.filtered);
        if let Some(s) = &cx.run.settings {
            o.doc("querySettings", &s.doc());
        }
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
    o.doc("command", command);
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
    let clustered = c.is_some_and(|c| c.options().clustered.is_some());
    let leaf = |a: &Access| -> (bool, Vec<u8>) {
        let mut o = vec![];
        let d = o.begin();
        let mut fetch = true;
        match a {
            Access::Index { name, back, ranges, .. } if clustered && name == "_id_" => {
                let all = matches!(&ranges[..], [(lo, _)] if lo.is_empty());
                o.str("stage", if all { "COLLSCAN" } else { "CLUSTERED_IXSCAN" });
                o.str("direction", if *back { "backward" } else { "forward" });
                fetch = false;
            }
            Access::Ids(v) if clustered => {
                o.str("stage", if v.len() == 1 { "EXPRESS_CLUSTERED_IXSCAN" } else { "CLUSTERED_IXSCAN" });
                fetch = false;
            }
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
    status::note(Event::TtlPass, 1);
    let start = std::time::Instant::now();
    crate::expr::set_now(now_ms());
    let Ok(cat) = db.catalog() else { return };
    let all: Vec<Arc<Coll>> = cat.colls.values().cloned().collect();
    drop(cat);
    for c in all.into_iter().filter(|c| !state::blocked(&c.ns)) {
        crate::work::begin(false, None, vec![]);
        let due: Vec<(String, i64, Vec<M>)> = c.read().ready().filter_map(|i| Some((i.def.key[0].0.s.clone(), i.def.ttl?, i.def.partial.iter().map(|p| p.1.clone()).collect()))).collect();
        let kept = c.options();
        let own = kept.expire.map(|t| (kept.series.as_ref().map_or("_id".to_string(), |s| s.time.clone()), t, vec![]));
        for (field, secs, mut f) in due.into_iter().chain(own) {
            let mut run = Run::default();
            f.push(M::Path(query::Path::new(&field), query::P::Cmp(query::Cmp::Lte, V::date(now_ms() - secs * 1000))));
            let q = Query { filter: M::And(f), ..Default::default() };
            let gone = exec::change_many(db, &c, q, &mut run, &mut |d, rid, old| {
                let keys = |d: &exec::Target| d.d.ready().map(|i| i.tree.len).sum::<usize>();
                let was = keys(d);
                d.remove(rid, old)?;
                status::note(Event::TtlDeleted, 1);
                status::note(Event::TtlKeysDeleted, (was - keys(d)) as u64 + 1); // and the _id
                Ok(())
            });
            status::note(Event::TtlKeysSeen, run.keys);
            status::note(Event::TtlDocsSeen, run.docs);
            if let Err(e) = gone.or_else(|e| if e.code == exec::MOVED { Ok(()) } else { Err(e) }) {
                say('W', "INDEX", &format!("ttl: {}: {}", c.ns, e.msg));
            }
        }
    }
    status::note(Event::TtlTime, start.elapsed().as_micros() as u64);
}

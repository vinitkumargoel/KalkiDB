//! The router of a sharded cluster (--configdb): it keeps no data. Each command goes to the shards that have what it is about,
//! and their answers become one.
use crate::base::cluster_part;
use crate::base::cluster_part::Part;
use crate::pipeline::agg::{self, Agg, Env, Stage};
use crate::types::bson::*;
use crate::commands::cmd::{self, Cx, Kind, Run1};
use crate::base::err::*;
use crate::language::expr::{self, SortSpec};
use crate::commands::follow::{Step, Tap};
use crate::sharding::mesh::{self, Choice, Mesh, Set, Want};
use crate::types::bson::doc;
use crate::language::geo::Near;
use crate::language::query::{M, Path};
use crate::language::sort_key::{self, sort_key};
use crate::sharding::route::{Key, Route, Table};
use crate::sharding::shard;
use crate::sharding::shard::{put_majority, shards_in};
use crate::pipeline::stage::{self, At};
use crate::language::update::Update;
use crate::{sharding::across, sharding::cluster, types::collation, sharding::permit, language::meta, commands::rights, base::work};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod catalog;
mod pipeline;
mod write;
use pipeline::*;
use write::*;
pub use pipeline::{far, other};
pub use write::{Act, write};

const LONG: Duration = Duration::from_secs(24 * 3600);
/// Bytes of statements in one message to a shard.
const MOST: usize = 30 << 20;
const STALE_DB: i32 = 249;

/// Commands that a router answers by itself.
fn own(name: &str) -> bool {
    matches!(
        name,
        "hello"
            | "isMaster"
            | "ismaster"
            | "ping"
            | "buildInfo"
            | "buildinfo"
            | "getParameter"
            | "setParameter"
            | "connectionStatus"
            | "startSession"
            | "endSessions"
            | "refreshSessions"
            | "killSessions"
            | "killAllSessions"
            | "killAllSessionsByPattern"
            | "whatsmyuri"
            | "getLog"
            | "hostInfo"
            | "getCmdLineOpts"
            | "listCommands"
            | "logout"
            | "saslStart"
            | "saslContinue"
            | "authenticate"
            | "currentOp"
            | "killOp"
            | "serverStatus"
            | "features"
            | "shutdown"
            | "logRotate"
            | "connPoolStats"
            | "killCursors"
            | "getMore"
            | "rotateCertificates"
            | "dropConnections"
            | "bulkWrite"
            | "analyzeShardKey"
            | "configureQueryAnalyzer"
    )
}
pub fn on() -> bool {
    cluster_part::part() == Part::Router
}
/// Runs a command that came to a router.
pub fn run(cx: &mut Cx, local: Run1, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"autocommit").is_some() {
        cx.run.heavy()?;
    }
    permit::check(cx)?;
    cx.hears()?;
    across::enter(cx)?;
    let ends = matches!(cx.name, "commitTransaction" | "abortTransaction");
    let r = if ends { across::end(cx, cx.srv.mesh.as_ref().unwrap(), o) } else { go(cx, local, o) };
    if r.is_ok() && get(cx.body, b"autocommit").is_some() {
        across::put_token(o);
    }
    across::leave(cx, matches!(&r, Err(e) if !matches!(e.code, OFFLOAD | LATER)) || cx.failed);
    r
}
fn go(cx: &mut Cx, local: Run1, o: &mut Vec<u8>) -> Res<()> {
    if cx.name == "getMore" || cx.name == "bulkWrite" {
        cx.run.heavy()?;
        if cx.name == "bulkWrite" {
            keep_options(cx); // a getMore has its cursor's
        }
        return local(cx, o);
    }
    if own(cx.name) {
        return local(cx, o);
    }
    cx.run.heavy()?;
    keep_options(cx);
    let start = o.len();
    let mut tries = 0;
    loop {
        match far_off(cx, local, o) {
            // the time was chosen here, so any newer one will do as well
            Err(e) if matches!(e.code, crate::base::err::SNAPSHOT_TOO_OLD | SNAPSHOT_UNAVAILABLE) && tries < 20 && moment().is_some() && get(opt_doc(cx.body, "readConcern"), b"atClusterTime").is_none() => {
                std::thread::sleep(Duration::from_millis(tries));
                tries += 1;
                o.truncate(start);
                keep_options(cx);
            }
            r => return r,
        }
    }
}
fn far_off(cx: &mut Cx, local: Run1, o: &mut Vec<u8>) -> Res<()> {
    let mut r = R { m: cx.srv.mesh.as_ref().unwrap(), cx };
    match r.cx.name {
        "find" => r.find(local, o),
        "count" => r.count(o),
        "distinct" => r.distinct(o),
        "aggregate" => r.aggregate(local, o),
        // the shards give the documents, and the scripts run here
        "mapReduce" | "mapreduce" => local(r.cx, o),
        "insert" | "update" | "delete" => r.write_command(o),
        "findAndModify" | "findandmodify" => r.modify(o),
        "create" => r.create(o),
        "drop" => r.drop(o),
        "dropDatabase" => r.drop_database(),
        "createIndexes" => r.create_indexes(o),
        "dropIndexes" | "deleteIndexes" => r.drop_indexes(o),
        "collMod" => r.everywhere(o, false, |_, _, _| Ok(())),
        "listIndexes" | "dataSize" | "planCacheListFilters" => r.at_seat(o),
        "validate" => r.validate(o),
        "collStats" | "collstats" => r.coll_stats(o),
        "dbStats" | "dbstats" => r.db_stats(o),
        "listCollections" => r.list_collections(o),
        "listDatabases" => r.list_databases(o),
        "convertToCapped" | "cloneCollectionAsCapped" => r.at_seat(o),
        "renameCollection" => r.rename(),
        "explain" => r.explain(o),
        "isdbgrid" => {
            o.i32("isdbgrid", 1);
            o.str("hostname", &crate::base::sys::host_name());
            Ok(())
        }
        "flushRouterConfig" => {
            r.m.routes.write().unwrap().clear();
            o.bool("flushed", true);
            Ok(())
        }
        "netstat" => Ok(()),
        "getShardVersion" => r.version(o),
        "replSetGetStatus" => err(0, "replSetGetStatus is not supported through mongos"),
        "replSetGetConfig" | "replSetInitiate" | "replSetReconfig" | "replSetStepDown" | "applyOps" | "top" | "profile" | "fsync" | "fsyncUnlock" | "createBackup" | "compact" | "reIndex" => {
            err(COMMAND_NOT_SUPPORTED, format!("{} is not supported through a router: send it to the shard", r.cx.name))
        }
        n if cluster::theirs(n) || to_config(n) => r.ask_config(o),
        n => err(COMMAND_NOT_FOUND, format!("no such cmd: {n}")),
    }
}
/// Commands about users and settings of the cluster, which the config servers keep.
fn to_config(n: &str) -> bool {
    matches!(
        n,
        "createUser"
            | "updateUser"
            | "dropUser"
            | "dropAllUsersFromDatabase"
            | "grantRolesToUser"
            | "revokeRolesFromUser"
            | "usersInfo"
            | "createRole"
            | "updateRole"
            | "dropRole"
            | "dropAllRolesFromDatabase"
            | "grantRolesToRole"
            | "revokeRolesFromRole"
            | "grantPrivilegesToRole"
            | "revokePrivilegesFromRole"
            | "rolesInfo"
            | "getDefaultRWConcern"
            | "setDefaultRWConcern"
            | "getClusterParameter"
            | "setClusterParameter"
    )
}

thread_local! {
    /// What the running command says of its session and of how it reads, for commands that it leads to.
    static OPTIONS: RefCell<Vec<u8>> = const { RefCell::new(vec![]) };
}
fn keep_options(cx: &Cx) {
    let mut o = vec![];
    for e in iter(cx.body) {
        match e.key {
            b"lsid" | b"txnNumber" | b"autocommit" | b"$readPreference" | b"comment" => o.el(&e),
            b"writeConcern" if cx.name == "aggregate" => o.el(&e),
            b"readConcern" if e.t == DOC => {
                let at = opt_str(e.v, "level") == Some("snapshot") && get(e.v, b"atClusterTime").is_none() && get(cx.body, b"autocommit").is_none();
                let d = o.begin_el(DOC, b"readConcern");
                iter(e.v).filter(|x| !(at && x.key == b"afterClusterTime")).for_each(|x| o.el(&x));
                if at && mesh::now().is_ok_and(|t| t > 0) {
                    // the same moment on all shards
                    o.raw(TS, b"atClusterTime", &mesh::clock().to_le_bytes());
                }
                o.end(d);
            }
            _ => {}
        }
    }
    OPTIONS.set(o);
}
/// A later batch goes by what the cursor's own command said. Only a comment may be new.
pub fn resume(of: &[u8], b: &[u8]) {
    let new = get(b, b"comment");
    let mut o = vec![];
    elements(of).filter(|e| new.is_none() || e.key != b"comment").chain(new).for_each(|e| o.el(&e));
    OPTIONS.set(o);
}
pub fn options() -> Vec<u8> {
    OPTIONS.with_borrow(Clone::clone)
}
/// The time that a command outside a transaction reads at.
pub fn moment() -> Option<u64> {
    let o = OPTIONS.with_borrow(|o| if o.is_empty() { vec![] } else { doc(|d| d.extend_from_slice(o)) });
    get(opt_doc(&o, "readConcern"), b"atClusterTime").filter(|e| e.t == TS && get(&o, b"autocommit").is_none()).map(|e| rd64(e.v))
}
pub fn set_options(o: Vec<u8>) {
    OPTIONS.set(o);
}
pub fn put_common(o: &mut Vec<u8>, db: &str) {
    mesh::put_clock(o);
    o.str("$db", db);
}

// ---- several shards' cursors as one ----

fn put_asks(o: &mut Vec<u8>, asks: u8) {
    if asks & !HERE != 0 {
        o.i32("_asks", (asks & !HERE) as i32);
    }
}
/// How the documents of several shards are put in one order.
#[derive(Default)]
struct By {
    sort: SortSpec,
    /// By how far they are from a place, instead.
    near: Option<Near>,
    /// What the shards have to tell of each document for `$meta`, and here the values it is sorted by.
    asks: u8,
}
/// Only a router knows the final order.
const HERE: u8 = meta::SORT;
impl From<SortSpec> for By {
    fn from(sort: SortSpec) -> By {
        By { sort, near: None, asks: 0 }
    }
}
impl By {
    fn is_empty(&self) -> bool {
        self.sort.is_empty() && self.near.is_none()
    }
    fn tagged(&self) -> bool {
        self.asks & !HERE != 0
    }
    /// Runs `f` on a document as the client is to see it, while what is known of it is at hand.
    fn see<T>(&self, d: &[u8], f: impl FnOnce(&[u8]) -> Res<T>) -> Res<T> {
        if self.asks == 0 {
            return f(d);
        }
        let (d, mut m) = if self.tagged() { meta::untag(d) } else { (d.to_vec(), vec![]) };
        if self.asks & meta::SORT != 0 && !self.sort.is_empty() {
            let known = m.clone();
            if m.is_empty() {
                m.extend_from_slice(EMPTY);
            }
            m.pop();
            meta::with(known, || meta::sort_values(&d, &self.sort, &mut m))?;
            m.end(0);
        }
        meta::with(m, || f(&d))
    }
    fn key(&self, d: &[u8], k: &mut Vec<u8>) -> Res<()> {
        match &self.near {
            Some(n) => encode(&V::f64(n.closest(d).map_or(f64::INFINITY, |x| x.0)).el(), k),
            None => sort_key(d, &self.sort, k)?,
        }
        Ok(())
    }
}
struct Arm {
    set: Arc<Set>,
    host: String,
    id: i64,
    buf: Vec<u8>,
    /// How many documents came in the last batch.
    n: usize,
    pos: usize,
    key: Vec<u8>,
}
pub struct Merge {
    arms: Vec<Arm>,
    db: String,
    coll: String,
    sort: By,
    skip: i64,
    /// Documents still to give; -1: no limit.
    left: i64,
    /// The first arm to look at next, where the order does not matter.
    turn: usize,
    /// It goes on when all has been given.
    tail: bool,
    /// The collation that the shards say they go by.
    rule: collation::Rule,
}
/// Cursors at shards that nobody will ask any more.
static DEAD: Mutex<Vec<(Arc<Set>, String, String, String, i64)>> = Mutex::new(vec![]);
impl Drop for Merge {
    fn drop(&mut self) {
        let mut d = DEAD.lock().unwrap_or_else(|e| e.into_inner());
        d.extend(self.arms.iter().filter(|a| a.id != 0).map(|a| (a.set.clone(), a.host.clone(), self.db.clone(), self.coll.clone(), a.id)));
    }
}
pub fn let_go(set: &Arc<Set>, host: &str, db: &str, coll: &str, id: i64) {
    DEAD.lock().unwrap_or_else(|e| e.into_inner()).push((set.clone(), host.into(), db.into(), coll.into(), id));
}
/// What a router does by itself, for as long as it runs: it ends cursors that were given up.
pub fn chores() {
    let mut n = 0u64;
    while !crate::base::stop::stopped() {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(m) = mesh::srv().and_then(|s| s.mesh.as_ref()) {
            m.txns.expire();
            n += 1;
            if n % 10 == 0 {
                mesh::srv().iter().for_each(|s| permit::tend(s));
            }
        }
        for (set, host, db, coll, id) in std::mem::take(&mut *DEAD.lock().unwrap()) {
            work::begin(false, None, vec![]);
            let d = doc(|o| {
                o.str("killCursors", &coll);
                o.raw(ARRAY, b"cursors", &V::array([V::i64(id)]).b);
                o.str("$db", &db);
            });
            let _ = set.send(&host, &d, &[]).and_then(|s| s.answer(Duration::from_secs(5)));
        }
    }
}
impl Arm {
    fn head(&self) -> Option<&[u8]> {
        self.buf.get(self.pos..).filter(|b| !b.is_empty()).map(|b| &b[..rd32(b) as usize])
    }
    fn load(&mut self, d: &[u8], sort: &By) -> Res<()> {
        let c = opt_doc(d, "cursor");
        if opt_bool(d, "_varies", false) {
            work::vary();
        }
        self.id = opt_int(c, "id", 0);
        self.buf.clear();
        (self.n, self.pos) = (0, 0);
        for x in mesh::batch(d) {
            self.buf.extend_from_slice(x);
            self.n += 1;
        }
        // not the room that larger batches before it took
        self.buf.shrink_to(2 * self.buf.len());
        self.rekey(sort)
    }
    fn rekey(&mut self, sort: &By) -> Res<()> {
        if !sort.is_empty() {
            let mut k = std::mem::take(&mut self.key);
            k.clear();
            if let Some(d) = self.head() {
                sort.see(d, |d| sort.key(d, &mut k))?;
            }
            self.key = k;
        }
        Ok(())
    }
}
impl Merge {
    /// Gives documents to `f` until it says stop. False: all have been given.
    pub fn each(&mut self, n: usize, wait: Option<i64>, f: &mut dyn FnMut(&[u8]) -> Res<bool>) -> Res<bool> {
        let mut asked = false;
        loop {
            if self.left == 0 {
                self.arms.iter_mut().for_each(|a| (a.buf.clear(), a.pos = 0).0);
                return Ok(false);
            }
            let sorted = !self.sort.is_empty();
            let empty = |a: &Arm| a.head().is_none() && a.id != 0;
            if if sorted { self.arms.iter().any(empty) } else { self.arms.iter().all(|a| a.head().is_none()) && self.arms.iter().any(empty) } {
                if self.tail && asked {
                    return Ok(true);
                }
                asked = true;
                self.fetch(n, wait)?;
                continue;
            }
            let i = if sorted {
                self.arms.iter().enumerate().filter(|a| a.1.head().is_some()).min_by(|a, b| a.1.key.cmp(&b.1.key)).map(|x| x.0)
            } else {
                let k = self.arms.len();
                (0..k).map(|i| (i + self.turn) % k).find(|&i| self.arms[i].head().is_some())
            };
            let Some(i) = i else { return Ok(false) };
            self.turn = i;
            let a = &mut self.arms[i];
            let mut go = true;
            let size = a.head().unwrap().len();
            if self.skip > 0 {
                self.skip -= 1;
            } else {
                go = self.sort.see(a.head().unwrap(), |d| f(d))?;
                if self.left > 0 {
                    self.left -= 1;
                }
            }
            a.pos += size;
            a.rekey(&self.sort)?;
            if !go {
                return Ok(self.left != 0 && self.arms.iter().any(|a| a.id != 0 || a.head().is_some()));
            }
        }
    }
    /// Asks those that have nothing left here for their next batches, all at once.
    fn fetch(&mut self, n: usize, wait: Option<i64>) -> Res<()> {
        // what is skipped comes in larger batches, as far as they stay small
        const ROOM: usize = 256 << 10;
        let share = self.skip as usize / self.arms.iter().filter(|a| a.id != 0).count().max(1);
        let body = |a: &Arm| {
            let n = n.max(n.saturating_add(share).min(ROOM * a.n / a.buf.len().max(1)));
            doc(|o| {
                o.i64("getMore", a.id);
                o.str("collection", &self.coll);
                if n < 100_000 {
                    o.i64("batchSize", n as i64);
                }
                if let Some(w) = wait.filter(|_| self.tail) {
                    o.i64("maxTimeMS", w);
                }
                for e in elements(&options()) {
                    if matches!(e.key, b"lsid" | b"txnNumber" | b"autocommit" | b"comment") {
                        o.el(&e);
                    }
                }
                put_common(o, &self.db);
            })
        };
        let sent: Vec<(usize, Res<mesh::Sent>)> = self.arms.iter().enumerate().filter(|(_, a)| a.id != 0 && a.head().is_none()).map(|(i, a)| (i, a.set.send(&a.host, &body(a), &[]))).collect();
        for (i, s) in sent {
            let d = match s.and_then(|s| s.answer(LONG)).and_then(mesh::good) {
                Ok(d) => d,
                Err(e) => {
                    self.arms[i].id = 0;
                    return Err(e);
                }
            };
            self.arms[i].load(&d, &self.sort)?;
        }
        Ok(())
    }
    /// Are its documents followed by what is known of them?
    pub fn tagged(&self) -> bool {
        self.sort.asks != 0
    }
    /// For a pipeline that goes on here.
    pub fn fill(&mut self, out: &mut Vec<u8>) -> Res<Step> {
        let mut n = 0;
        let tagged = self.tagged();
        let more = self.each(100_000, None, &mut |d| {
            out.extend_from_slice(d);
            if tagged {
                meta::keep_apart(out);
            }
            n += 1;
            Ok(n < 256 && out.len() < 1 << 20)
        })?;
        Ok(if !more {
            Step::End
        } else if n == 0 {
            Step::Dry
        } else {
            Step::More
        })
    }
    pub fn tails(&self) -> bool {
        self.tail
    }
}
// ---- finding the shards ----

struct R<'a, 'b> {
    m: &'a Mesh,
    cx: &'b mut Cx<'a>,
}
pub fn again(code: i32) -> bool {
    matches!(code, STALE_CONFIG | STALE_DB)
}
/// The place of a namespace, as this router knows it.
fn route(m: &Mesh, ns: &str) -> Res<Arc<Route>> {
    if let Some(r) = m.routes.read().unwrap().get(ns) {
        return Ok(r.clone());
    }
    let d = m.config()?.ask(
        &doc(|o| {
            o.str("_routing", ns);
            if across::begun() {
                o.bool("now", true);
            }
            put_majority(o);
            o.str("$db", "admin");
        }),
        mesh::PATIENCE,
    )?;
    m.learn(&shards_in(&d))?;
    let mut r = Route::read(ns, &d)?;
    if let Some(t) = r.table.as_mut().filter(|t| opt_str(opt_doc(&t.doc, "defaultCollation"), "locale") == Some("simple")) {
        // the config servers once kept what shardCollection was told, not what the collection has
        t.rule = rule_at(m, t.owners()[0], ns)?;
    }
    let r = Arc::new(r);
    if r.home.is_some() {
        m.routes.write().unwrap().insert(ns.into(), r.clone());
    }
    Ok(r)
}
/// Asks a shard for the collation of a collection or view.
fn rule_at(m: &Mesh, shard: &str, ns: &str) -> Res<collation::Rule> {
    let one = mesh::listing(&m.set(shard)?, ns, mesh::PATIENCE)?;
    collation::in_options(one.as_ref().map_or(EMPTY, |d| opt_doc(opt_doc(d, "options"), "collation")))
}
/// Where a collection is, or was at the time that the command reads at.
fn placed(m: &Mesh, ns: &str) -> Res<Arc<Route>> {
    let r = route(m, ns)?;
    match moment() {
        Some(t) if r.sharded().is_some_and(|x| x.newer(t)) => Ok(Arc::new(r.at_time(t)?)),
        _ => Ok(r),
    }
}
/// Runs `f` again when the router's knowledge was out of date, or, where that does no harm, when a shard got a new primary.
fn repeat<T>(m: &Mesh, ns: &[&str], safe: bool, mut f: impl FnMut() -> Res<T>) -> Res<T> {
    let end = Instant::now() + mesh::PATIENCE;
    let mut tries = 0;
    loop {
        match f() {
            Err(e) if again(e.code) && Instant::now() < end => {
                ns.iter().for_each(|n| m.forget(n));
                if let Some(n) = opt_str(&doc(|o| o.extend_from_slice(&e.extra)), "ns") {
                    m.forget(n);
                }
            }
            Err(e) if safe && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => {}
            r => return r,
        }
        work::look()?;
        tries += 1;
        if tries > 1 {
            std::thread::sleep(Duration::from_millis(5 * tries.min(20)));
        }
    }
}
/// Copies a command's fields without some of them.
fn copy(o: &mut Vec<u8>, body: &[u8], without: &[&str]) {
    for e in iter(body) {
        if !matches!(e.key, b"$db" | b"$clusterTime" | b"shardVersion" | b"databaseVersion" | b"maxTimeMS" | b"readConcern" | b"_for") && !without.iter().any(|w| w.as_bytes() == e.key) {
            o.el(&e);
        }
    }
    if let Some(c) = options_of("readConcern") {
        o.raw(DOC, b"readConcern", &c);
    }
    if !without.contains(&"maxTimeMS") {
        mesh::put_left(o);
    }
}
pub fn options_of(k: &str) -> Option<Vec<u8>> {
    OPTIONS.with_borrow(|v| elements(v).find(|e| e.key == k.as_bytes()).map(|e| e.v.to_vec()))
}
/// Puts a shard's answer into the router's, without what is about that one server.
pub fn pass_on(d: &[u8], o: &mut Vec<u8>) {
    for e in iter(d) {
        if !matches!(e.key, b"ok" | b"$clusterTime" | b"operationTime" | b"electionId" | b"opTime" | b"lastCommittedOpTime" | b"$configTime" | b"$topologyTime" | b"commitQuorum" | b"recoveryToken") {
            o.el(&e);
        }
    }
}

impl<'a> R<'a, '_> {
    fn in_txn(&self) -> bool {
        get(self.cx.body, b"autocommit").is_some()
    }
    fn route(&self, ns: &str) -> Res<Arc<Route>> {
        placed(self.m, ns)
    }
    /// Where a collection is, or is going to be: its database is made if there is none, or none any more.
    fn made(&self, ns: &str) -> Res<Arc<Route>> {
        have_db(self.m, ns)?;
        self.route(ns)
    }
    /// The command as it goes to a shard.
    fn body(&self, r: &Route, without: &[&str], f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        doc(|o| {
            copy(o, self.cx.body, without);
            f(o);
            r.stamp(o);
            put_common(o, self.cx.db);
        })
    }
    /// Sends commands to several shards at once and gives their answers, in the same order.
    fn all(&self, to: &[(&str, Vec<u8>)], reads: bool) -> Vec<Res<Vec<u8>>> {
        send_all(self.m, to, reads)
    }
    fn all_good(&self, to: &[(&str, Vec<u8>)], reads: bool) -> Res<Vec<Vec<u8>>> {
        self.all(to, reads).into_iter().map(|r| r.and_then(mesh::good)).collect()
    }
    fn one(&self, to: &str, body: Vec<u8>, reads: bool) -> Res<Vec<u8>> {
        self.all(&[(to, body)], reads).pop().unwrap().and_then(mesh::good)
    }
}
pub fn send_all(m: &Mesh, to: &[(&str, Vec<u8>)], reads: bool) -> Vec<Res<Vec<u8>>> {
    answers(start_all(m, to, reads))
}
/// What was sent to several shards at once. One that is dropped unanswered loses its connection, which ends the work there.
type Asked = Vec<Res<mesh::Sent>>;
fn answers(sent: Asked) -> Vec<Res<Vec<u8>>> {
    sent.into_iter().map(|s| s.and_then(|s| s.answer(LONG))).collect()
}
/// The members of all these shards are asked at once which of them may be read from.
fn start_all(m: &Mesh, to: &[(&str, Vec<u8>)], reads: bool) -> Asked {
    let all: Vec<Res<Choice>> = to.iter().map(|(s, b)| choose(m, s, b, reads)).collect();
    all.into_iter().zip(to).map(|(c, (s, b))| start_at(c?, s, b, &[])).collect()
}
fn choose(m: &Mesh, shard: &str, body: &[u8], reads: bool) -> Res<Choice> {
    Ok(m.set(shard)?.choose(if reads && get(body, b"autocommit").is_none() { Want::of(body) } else { Want::PRIMARY }))
}
fn start(m: &Mesh, shard: &str, body: &[u8], seqs: &[(&str, &[u8])], reads: bool) -> Res<mesh::Sent> {
    start_at(choose(m, shard, body, reads)?, shard, body, seqs)
}
fn start_at(c: Choice, shard: &str, body: &[u8], seqs: &[(&str, &[u8])]) -> Res<mesh::Sent> {
    let set = c.set.clone();
    let host = c.member(Instant::now() + mesh::PATIENCE)?;
    let (body, first) = across::dress(shard, body);
    let mut s = set.send(&host, &body, seqs)?;
    s.first = first;
    Ok(s)
}
/// The shard key of a collection.
pub fn shard_key(ns: &str) -> Res<Option<Vec<u8>>> {
    Ok(route(mesh::srv().unwrap().mesh.as_ref().unwrap(), ns)?.sharded().map(|t| t.key.doc.clone()))
}
/// The collation of a sharded collection. None: it is not sharded.
pub fn rule_of(ns: &str) -> Res<Option<collation::Rule>> {
    Ok(route(mesh::srv().unwrap().mesh.as_ref().unwrap(), ns)?.sharded().map(|t| t.rule))
}
/// Runs a command at one of the shards that have a collection, for what need not be exact.
pub fn at_first(ns: &str, body: &[u8]) -> Res<Vec<u8>> {
    let m = mesh::srv().unwrap().mesh.as_ref().unwrap();
    let r = route(m, ns)?;
    m.set(r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]))?.ask(body, LONG)
}
/// Runs a command as if a client had sent it, for one that takes several. Gives the whole answer.
pub fn command(db: &str, body: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    static STATS: std::sync::OnceLock<crate::commands::status::Stats> = std::sync::OnceLock::new();
    let b = doc(|o| {
        body(o);
        o.str("$db", db);
    });
    let never: Run1 = |cx, _| err(COMMAND_NOT_FOUND, format!("{} cannot run here", cx.name));
    let (kept, rule) = (options(), collation::current());
    collation::set(None);
    let mut sess = crate::sharding::afar::session();
    let mut out = vec![];
    let at = out.begin();
    let r = Cx::own(mesh::srv().unwrap(), &mut sess, STATS.get_or_init(Default::default), &b, db, |cx| go(cx, never, &mut out));
    set_options(kept);
    collation::set(rule);
    r?;
    out.end(at);
    Ok(out)
}
/// Learns which shards there are.
pub fn know_shards(m: &Mesh) -> Res<()> {
    route(m, "admin").map(|_| ())
}
/// Opens a cursor at each of these shards.
fn open(m: &Mesh, to: &[(&str, Vec<u8>)], sort: impl Into<By>, skip: i64, limit: i64, tail: bool) -> Res<Merge> {
    let mut g = Merge { arms: vec![], db: String::new(), coll: String::new(), sort: sort.into(), skip, left: if limit > 0 { limit } else { -1 }, turn: 0, tail, rule: None };
    let sent: Vec<(Arc<Set>, Res<mesh::Sent>)> = to.iter().map(|(s, _)| m.set(s)).collect::<Res<Vec<_>>>()?.into_iter().zip(start_all(m, to, true)).collect();
    let mut bad = None;
    for (set, s) in sent {
        let host = s.as_ref().map_or(String::new(), |s| s.host.clone());
        match s.and_then(|s| s.answer(LONG)).and_then(mesh::good) {
            Ok(d) => {
                let c = opt_doc(&d, "cursor");
                if let Some((db, coll)) = opt_str(c, "ns").and_then(|n| n.split_once('.')) {
                    (g.db, g.coll) = (db.into(), coll.into());
                }
                let mut a = Arm { set, host, id: 0, buf: vec![], n: 0, pos: 0, key: vec![] };
                a.load(&d, &g.sort)?;
                g.arms.push(a);
                g.rule = collation::in_options(opt_doc(&d, "_rule"))?;
            }
            Err(e) => _ = bad.get_or_insert(e),
        }
    }
    // the others' cursors end with `g`
    bad.map_or(Ok(g), Err)
}

// ---- reading ----

impl<'a> R<'a, '_> {
    fn find(&mut self, local: Run1, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let r = self.route(&ns)?;
        if r.home.is_none() {
            return local(self.cx, o);
        }
        let batch = opt_int(b, "batchSize", 101).max(0) as usize;
        let single = opt_bool(b, "singleBatch", false);
        let safe = !self.in_txn();
        let (g, proj, met) = repeat(self.m, &[&ns], safe, || {
            let r = self.route(&ns)?;
            self.collate(b, &r)?;
            let (q, proj) = cmd::find_query(self.cx, b)?;
            cmd::known("find", b)?;
            let to: Vec<String> = match r.sharded() {
                None => vec![r.seat().into()],
                Some(t) => t.aim(&q.filter).iter().map(|s| s.to_string()).collect(),
            };
            if let [one] = &to[..] {
                let g = open(self.m, &[(one, self.body(&r, &[], |_| ()))], vec![], 0, 0, opt_bool(b, "tailable", false))?;
                return Ok((g, None, M::True));
            }
            // sorting may need fields that the client does not want to see
            let near = q.filter.near().filter(|_| q.sort.is_empty()).cloned();
            let asks = if proj.is_some() || q.sort.iter().any(|s| s.0.s.starts_with('\0')) { q.asks } else { 0 };
            let late = (!q.sort.is_empty() || near.is_some() || asks != 0) && proj.is_some();
            if q.sort.iter().any(|s| s.0.s.starts_with('$')) {
                return err(NOT_IMPLEMENTED, "this sort is not supported over several shards");
            }
            let mut without = vec!["skip", "limit", "singleBatch"];
            if late {
                without.push("projection");
            }
            let body = self.body(&r, &without, |o| {
                if q.limit > 0 {
                    o.i64("limit", q.limit.saturating_add(q.skip));
                }
                put_asks(o, asks);
                if late
                    && q.filter.near().is_none()
                    && asks == 0
                    && let Some(p) = proj.as_ref().and_then(|p| p.all_deps()).and_then(|v| only(v, &q.sort))
                {
                    o.doc("projection", &p);
                }
            });
            let to: Vec<(&str, Vec<u8>)> = to.iter().map(|s| (&s[..], body.clone())).collect();
            // a positional projection goes by what the filter met, also here
            let met = if late && proj.as_ref().is_some_and(|p| p.positional()) { q.filter.clone() } else { M::True };
            let g = open(self.m, &to, By { sort: q.sort.clone(), near, asks }, q.skip, q.limit, false)?;
            Ok((g, if late { proj.clone() } else { None }, met))
        })
        .map_or_else(|e| if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD { Ok((None, None, M::True)) } else { Err(e) }, |(g, p, m)| Ok((Some(g), p, m)))?;
        let Some(g) = g else {
            // a view whose documents are on several shards
            let p = crate::commands::users::stages(b)?;
            let c = self.cx.arg.as_str().unwrap().to_string();
            let rest = doc(|o| {
                for k in ["collation", "let"] {
                    if let Some(e) = get(b, k.as_bytes()) {
                        o.el(&e);
                    }
                }
            });
            let stages: Vec<Vec<u8>> = iter(&p.b).map(|e| e.v.to_vec()).collect();
            let a = far(self.cx.srv, self.cx.db, &c, stages, &rest, &[], 0)?;
            return cmd::open_cursor(self.cx, Kind::Agg(Box::new(a)), ns, batch, single, false, o);
        };
        cmd::open_cursor(self.cx, Kind::Far(Box::new(g), proj, met), ns, batch, single, false, o)
    }
    /// From here on this compares as the command, or else the collection, says.
    fn collate(&self, b: &[u8], r: &Route) -> Res<()> {
        collation::set(cmd::collation(self.cx.name, b)?.unwrap_or(r.rule()));
        Ok(())
    }
    /// The command's filter, read by that collation.
    fn filter(&self, b: &[u8], r: &Route) -> Res<M> {
        self.collate(b, r)?;
        self.cx.filter(get(b, b"query").filter(|q| !q.is_nullish()))
    }
    fn count(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let (skip, limit) = (opt_int(b, "skip", 0), opt_int(b, "limit", 0).abs());
        let n = repeat(self.m, &[&ns], !self.in_txn(), || {
            let r = self.route(&ns)?;
            let m = self.filter(b, &r)?;
            if r.home.is_none() {
                return Ok(0);
            }
            let to: Vec<&str> = match r.sharded() {
                None => vec![r.seat()],
                Some(t) => t.aim(&m),
            };
            if to.len() == 1 {
                return Ok(opt_int(&self.one(to[0], self.body(&r, &[], |_| ()), true)?, "n", 0));
            }
            let body = self.body(&r, &["skip", "limit"], |o| {
                if limit > 0 {
                    o.i64("limit", limit.saturating_add(skip));
                }
            });
            let to: Vec<_> = to.into_iter().map(|s| (s, body.clone())).collect();
            let n: i64 = self.all_good(&to, true)?.iter().map(|d| opt_int(d, "n", 0)).sum();
            let n = (n - skip).max(0);
            Ok(if limit > 0 { n.min(limit) } else { n })
        });
        let n = match n {
            Err(e) if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD => {
                let mut p = vec![doc(|o| o.doc("$match", opt_doc(b, "query")))];
                if skip > 0 {
                    p.push(doc(|o| o.i64("$skip", skip)));
                }
                if limit > 0 {
                    p.push(doc(|o| o.i64("$limit", limit)));
                }
                p.push(doc(|o| o.str("$count", "n")));
                let c = self.cx.arg.as_str().unwrap().to_string();
                let d = all_of(self.cx, &c, p, b)?;
                d.first().map_or(0, |d| opt_int(d, "n", 0))
            }
            r => r?,
        };
        o.int("n", n);
        Ok(())
    }
    fn distinct(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let Some(key) = opt_str(b, "key") else { return err(IDL_FAILED_TO_PARSE, "BSON field 'distinct.key' is missing but a required field") };
        let r = repeat(self.m, &[&ns], !self.in_txn(), || {
            let r = self.route(&ns)?;
            let m = self.filter(b, &r)?;
            if r.home.is_none() {
                return Ok(V::array([]));
            }
            let to: Vec<&str> = match r.sharded() {
                None => vec![r.seat()],
                Some(_) if moment().is_some() => return err(INVALID_OPTIONS, "Cannot run 'distinct' on a sharded collection with readConcern level 'snapshot'"),
                Some(t) => t.aim(&m),
            };
            let body = self.body(&r, &[], |_| ());
            let to: Vec<_> = to.into_iter().map(|s| (s, body.clone())).collect();
            let all = self.all_good(&to, true)?;
            let mut v: Vec<V> = all.iter().filter_map(|d| get(d, b"values")).flat_map(|a| a.items()).map(|e| V::new(e.t, e.v)).collect();
            if all.len() > 1 {
                v.sort_by(|a, b| a.el().cmp(&b.el()));
                v.dedup_by(|a, b| a.el().same(&b.el()));
            }
            Ok(V::array(v))
        });
        let v = match r {
            Err(e) if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD => {
                let p = vec![doc(|o| o.doc("$match", opt_doc(b, "query"))), doc(|o| o.doc("$project", &doc(|o| o.i32(key, 1))))];
                let c = self.cx.arg.as_str().unwrap().to_string();
                let path = crate::language::query::Path::new(key);
                let mut v: Vec<V> = vec![];
                for d in all_of(self.cx, &c, p, b)? {
                    sort_key::values(&El { t: DOC, key: b"", v: &d }, &path.segs, &mut |x| {
                        if x.t != MISSING && x.t != UNDEF {
                            v.push(V::new(x.t, x.v));
                        }
                    });
                }
                v.sort_by(|a, b| a.el().cmp(&b.el()));
                v.dedup_by(|a, b| a.el().same(&b.el()));
                V::array(v)
            }
            r => r?,
        };
        o.raw(ARRAY, b"values", &v.b);
        if let Some(t) = moment() {
            o.raw(TS, b"atClusterTime", &t.to_le_bytes());
        }
        Ok(())
    }
    fn changes(&mut self, p: &El, e: &El, batch: usize, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        let at = At { db: self.cx.db, coll: self.cx.arg.as_str() };
        // it does not take on the collation of its collection
        collation::set(cmd::collation(self.cx.name, b)?.flatten());
        let mut stages = stage::parse(p, &at)?;
        let vars = self.cx.vars(b)?;
        agg::bind(&mut stages, &vars);
        if let Some(l) = opt_str(opt_doc(b, "readConcern"), "level").filter(|l| *l != "majority") {
            return err(
                INVALID_OPTIONS,
                format!(
                    "Command aggregate does not support {{ readConcern: {{ level: \"{l}\", provenance: \"clientSupplied\" }} }} :: caused by :: Aggregation stage $changeStream cannot run with a readConcern other than 'majority'. Current readConcern: {l}"
                ),
            );
        }
        crate::commands::follow::check_stages(p)?;
        stages.remove(0);
        let options = doc(|o| iter(b).filter(|e| matches!(e.key, b"let" | b"collation" | b"$readPreference" | b"comment")).for_each(|e| o.el(&e)));
        let list: Vec<Vec<u8>> = p.items().skip(1).map(|e| e.v.to_vec()).collect();
        let a = crate::sharding::flow::Flow::open(self.cx.srv, at.db, at.coll, e, &list, stages, &options)?;
        cmd::open_cursor(self.cx, Kind::Agg(Box::new(a)), at.ns(), batch, false, false, o)
    }
    fn aggregate(&mut self, local: Run1, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        if opt_bool(b, "explain", false) {
            return self.explain(o);
        }
        let Some(c) = get(b, b"cursor").filter(|c| c.t == DOC) else { return local(self.cx, o) };
        let batch = opt_int(c.v, "batchSize", 101).max(0) as usize;
        cmd::exact_out(b)?;
        if let Some(p) = get(b, b"pipeline").filter(|p| p.t == ARRAY)
            && let Some(e) = p.items().next().and_then(|s| get(s.v, b"$changeStream"))
        {
            return self.changes(&p, &e, batch, o);
        }
        let (Some(coll), Some(p)) = (self.cx.arg.as_str(), get(b, b"pipeline").filter(|p| p.t == ARRAY)) else { return local(self.cx, o) };
        let ns = self.cx.ns()?;
        // what is wrong with it is said here, of the names of the stages first
        let vars = self.cx.vars(b);
        let read = stage::parse(&p, &At { db: self.cx.db, coll: Some(coll) });
        let vars = if matches!(&read, Err(e) if matches!(e.code, 40323 | 40324)) { vec![] } else { vars? };
        let mut stages = read?;
        collation::set(cmd::collation(self.cx.name, b)?.flatten());
        if matches!(stages.first(), Some(Stage::Source(n, _)) if !matches!(&n[..], "$changeStream" | "$collStats" | "$indexStats")) {
            return local(self.cx, o);
        }
        let list: Vec<Vec<u8>> = p.items().map(|e| e.v.to_vec()).collect();
        let rest = doc(|o| {
            for e in iter(b).skip(1) {
                if !matches!(
                    e.key,
                    b"writeConcern"
                        | b"pipeline"
                        | b"cursor"
                        | b"lsid"
                        | b"txnNumber"
                        | b"autocommit"
                        | b"startTransaction"
                        | b"readConcern"
                        | b"$readPreference"
                        | b"$db"
                        | b"$clusterTime"
                        | b"maxTimeMS"
                        | b"comment"
                        | b"explain"
                ) {
                    o.el(&e);
                }
            }
        });
        if let Some(Stage::Step(s)) = stages.last_mut()
            && s.stores()
        {
            s.open(&mut Env::new(self.cx.srv, &mut self.cx.run, self.cx.db))?;
        }
        let a = far(self.cx.srv, self.cx.db, coll, list, &rest, &vars, 0)?;
        cmd::open_cursor(self.cx, Kind::Agg(Box::new(a)), ns, batch, false, false, o)
    }
}
/// All that a pipeline on a collection of this command's database gives.
fn all_of(cx: &mut Cx, coll: &str, p: Vec<Vec<u8>>, body: &[u8]) -> Res<Vec<Vec<u8>>> {
    let rest = doc(|o| {
        for k in ["collation", "let"] {
            if let Some(e) = get(body, k.as_bytes()) {
                o.el(&e);
            }
        }
    });
    let mut a = far(cx.srv, cx.db, coll, p, &rest, &[], 0)?;
    let mut o = vec![];
    a.all(&mut Env::new(cx.srv, &mut cx.run, cx.db), &mut o)?;
    let mut v = vec![];
    agg::each_doc(&o, |_, d| v.push(d.to_vec()));
    Ok(v)
}

/// Commands that only a router knows.
pub fn spec(name: &str) -> Option<crate::commands::cmd::Spec> {
    use crate::commands::cmd::{Need, Spec};
    fn never(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
        err(COMMAND_NOT_FOUND, format!("no such command: '{}'", cx.name))
    }
    if !on() {
        return None;
    }
    let need = match name {
        "isdbgrid" | "netstat" => Need::None,
        "flushRouterConfig" => Need::Cluster("flushRouterConfig"),
        "getShardVersion" => Need::Cluster("getShardVersion"),
        n if cluster::theirs(n) => Need::None, // the config servers check
        _ => return None,
    };
    Some(Spec(never, need, true))
}

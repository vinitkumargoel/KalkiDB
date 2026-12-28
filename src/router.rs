//! The router of a sharded cluster (--configdb): it keeps no data. Each command goes to the shards that have what it is about,
//! and their answers become one.
use crate::agg::{self, Agg, Env, Stage};
use crate::bson::*;
use crate::cmd::{self, Cx, Kind, Run1};
use crate::err::*;
use crate::exec::{self, sort_key};
use crate::expr::{self, SortSpec};
use crate::follow::{Step, Tap};
use crate::mesh::{self, Choice, Mesh, Part, Set, Want};
use crate::mvcc::CONFLICT;
use crate::oplog::doc;
use crate::geo::Near;
use crate::query::{M, Path};
use crate::route::{Key, Route, STALE, Table};
use crate::shard::MOVES;
use crate::shard::{put_majority, shards_in};
use crate::stage::{self, At};
use crate::update::Update;
use crate::{across, cluster, collation, guard, meta, rights, work};
use std::cell::RefCell;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(24 * 3600);
/// Bytes of statements in one message to a shard.
const MOST: usize = 30 << 20;
const STALE_DB: i32 = 249;
/// A view's shard says so when it does not have all that the view stands for.
pub const ELSEWHERE: i32 = 169;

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
    mesh::part() == Part::Router
}
/// Runs a command that came to a router.
pub fn run(cx: &mut Cx, local: Run1, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"autocommit").is_some() {
        cx.run.heavy()?;
    }
    guard::check(cx)?;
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
            Err(e) if matches!(e.code, crate::txn::SNAPSHOT_GONE | 246) && tries < 20 && moment().is_some() && get(opt_doc(cx.body, "readConcern"), b"atClusterTime").is_none() => {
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
        "dropDatabase" => r.drop_database(o),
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
        "renameCollection" => r.rename(o),
        "explain" => r.explain(o),
        "isdbgrid" => {
            o.i32("isdbgrid", 1);
            o.str("hostname", &crate::admin::host());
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
            err(115, format!("{} is not supported through a router: send it to the shard", r.cx.name))
        }
        n if cluster::theirs(n) || to_config(n) => r.ask_config(o),
        n => err(59, format!("no such cmd: {n}")),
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
    while !crate::stopped() {
        std::thread::sleep(Duration::from_millis(100));
        if let Some(m) = mesh::srv().and_then(|s| s.mesh.as_ref()) {
            m.txns.expire();
            n += 1;
            if n % 10 == 0 {
                mesh::srv().iter().for_each(|s| guard::tend(s));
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
        for e in get(c, b"nextBatch").or_else(|| get(c, b"firstBatch")).iter().flat_map(|a| a.items()) {
            self.buf.extend_from_slice(e.v);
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
    matches!(code, STALE | STALE_DB)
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
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let d = m.set(shard)?.ask(
        &doc(|o| {
            o.i32("listCollections", 1);
            o.doc("filter", &doc(|o| o.str("name", coll)));
            o.str("$db", db);
        }),
        mesh::PATIENCE,
    )?;
    let one = get(opt_doc(&d, "cursor"), b"firstBatch").and_then(|a| a.items().next());
    collation::in_options(one.map_or(EMPTY, |e| opt_doc(opt_doc(e.v, "options"), "collation")))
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
    if !without.contains(&"maxTimeMS")
        && let Some(l) = work::left()
    {
        o.i64("maxTimeMS", (l.as_millis() as i64).max(1));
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
    static STATS: std::sync::OnceLock<crate::status::Stats> = std::sync::OnceLock::new();
    let b = doc(|o| {
        body(o);
        o.str("$db", db);
    });
    let never: Run1 = |cx, _| err(59, format!("{} cannot run here", cx.name));
    let (kept, rule) = (options(), collation::current());
    collation::set(None);
    let mut sess = crate::afar::session();
    let mut out = begun();
    let r = Cx::own(mesh::srv().unwrap(), &mut sess, STATS.get_or_init(Default::default), &b, db, |cx| go(cx, never, &mut out));
    set_options(kept);
    collation::set(rule);
    r?;
    out.push(0);
    let n = out.len() as u32;
    out[..4].copy_from_slice(&n.to_le_bytes());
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
                return err(238, "this sort is not supported over several shards");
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
        .map_or_else(|e| if e.code == ELSEWHERE { Ok((None, None, M::True)) } else { Err(e) }, |(g, p, m)| Ok((Some(g), p, m)))?;
        let Some(g) = g else {
            // a view whose documents are on several shards
            let p = crate::users::stages(b)?;
            let (c, vars) = (self.cx.arg.as_str().unwrap().to_string(), get(b, b"let").map_or(vec![], |l| l.v.to_vec()));
            let rest = doc(|o| {
                for k in ["collation", "let"] {
                    if let Some(e) = get(b, k.as_bytes()) {
                        o.el(&e);
                    }
                }
            });
            let stages: Vec<Vec<u8>> = iter(&p.b).map(|e| e.v.to_vec()).collect();
            let _ = vars;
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
            Err(e) if e.code == ELSEWHERE => {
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
        let Some(key) = opt_str(b, "key") else { return err(40414, "BSON field 'distinct.key' is missing but a required field") };
        let r = repeat(self.m, &[&ns], !self.in_txn(), || {
            let r = self.route(&ns)?;
            let m = self.filter(b, &r)?;
            if r.home.is_none() {
                return Ok(V::array([]));
            }
            let to: Vec<&str> = match r.sharded() {
                None => vec![r.seat()],
                Some(_) if moment().is_some() => return err(72, "Cannot run 'distinct' on a sharded collection with readConcern level 'snapshot'"),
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
            Err(e) if e.code == ELSEWHERE => {
                let p = vec![doc(|o| o.doc("$match", opt_doc(b, "query"))), doc(|o| o.doc("$project", &doc(|o| o.i32(key, 1))))];
                let c = self.cx.arg.as_str().unwrap().to_string();
                let path = crate::query::Path::new(key);
                let mut v: Vec<V> = vec![];
                for d in all_of(self.cx, &c, p, b)? {
                    exec::values(&El { t: DOC, key: b"", v: &d }, &path.segs, &mut |x| {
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
                72,
                format!(
                    "Command aggregate does not support {{ readConcern: {{ level: \"{l}\", provenance: \"clientSupplied\" }} }} :: caused by :: Aggregation stage $changeStream cannot run with a readConcern other than 'majority'. Current readConcern: {l}"
                ),
            );
        }
        crate::follow::check_stages(p)?;
        stages.remove(0);
        let options = doc(|o| iter(b).filter(|e| matches!(e.key, b"let" | b"collation" | b"$readPreference" | b"comment")).for_each(|e| o.el(&e)));
        let list: Vec<Vec<u8>> = p.items().skip(1).map(|e| e.v.to_vec()).collect();
        let a = crate::flow::Flow::open(self.cx.srv, at.db, at.coll, e, &list, stages, &options)?;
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

// ---- pipelines ----

fn stage_of(s: &[u8]) -> (&str, El<'_>) {
    iter(s).next().map_or(("", El::MISSING), |e| (std::str::from_utf8(e.key).unwrap_or(""), e))
}
fn parsed(db: &str, coll: &str, all: &[Vec<u8>]) -> Res<Vec<Stage>> {
    // the whole was checked before it was cut, so a part may ask for anything
    meta::knowing(!0, || stage::parse_rest(&V::array(all.iter().map(|s| V::new(DOC, s))).el(), &At { db, coll: Some(coll) }))
}
/// What these stages ask for with `$meta`.
fn wants(db: &str, coll: &str, p: &[Vec<u8>]) -> Res<u8> {
    if !p.iter().any(|s| s.windows(5).any(|w| w == b"$meta")) {
        return Ok(0);
    }
    let p = V::array(p.iter().map(|s| V::new(DOC, s)));
    meta::asking(|| meta::knowing(!0, || stage::parse_in(&p.el(), &At { db, coll: Some(coll) }, stage::In::Top))).map(|x| x.1)
}
/// Stages that look at one document at a time and read nothing else.
fn alone(name: &str) -> bool {
    matches!(name, "$match" | "$project" | "$addFields" | "$set" | "$unset" | "$replaceRoot" | "$replaceWith" | "$unwind" | "$redact")
}
/// How many documents these stages need at most, in the order that they run in: there a limit already stands before the stages
/// that give one document for each.
fn most(v: &[Stage]) -> Option<i64> {
    let mut skip = 0i64;
    for s in v {
        match s {
            Stage::Skip(n) => skip = skip.saturating_add(*n),
            Stage::Limit(n) => return Some(n.saturating_add(skip)),
            _ => return None,
        }
    }
    None
}
/// How a pipeline is divided: what the shards do, how their results are ordered, and what is left to do here.
type Split = (Vec<Vec<u8>>, SortSpec, Vec<Stage>);
fn split(db: &str, coll: &str, p: &[Vec<u8>]) -> Res<Split> {
    let mut i = 0;
    while i < p.len() && alone(stage_of(&p[i]).0) {
        i += 1;
    }
    let mut there = p[..i].to_vec();
    let Some(s) = p.get(i) else { return Ok((there, vec![], vec![])) };
    let (name, arg) = stage_of(s);
    match name {
        "$sort" => {
            there.push(s.clone());
            let Some(Stage::Sort(sort)) = parsed(db, coll, &p[i..=i])?.pop() else { return Ok((there, vec![], vec![])) };
            if sort.iter().any(|s| s.0.s.starts_with('$')) {
                there.truncate(i);
                return Ok((there, vec![], parsed(db, coll, &p[i..])?));
            }
            Ok((there, sort, parsed(db, coll, &p[i + 1..])?))
        }
        "$geoNear" => {
            let by = |f: &str| vec![(Path::new(f), false)];
            match opt_str(arg.v, "distanceField") {
                Some(f) => {
                    there.push(s.clone());
                    Ok((there, by(f), parsed(db, coll, &p[i + 1..])?))
                }
                None => {
                    // it is told for the order alone
                    let f = "how far away this is";
                    there.push(doc(|o| {
                        let g = o.begin_el(DOC, b"$geoNear");
                        iter(arg.v).for_each(|e| o.el(&e));
                        o.str("distanceField", f);
                        o.end(g);
                    }));
                    let mut here = vec![doc(|o| o.str("$unset", f))];
                    here.extend_from_slice(&p[i + 1..]);
                    Ok((there, by(f), parsed(db, coll, &here)?))
                }
            }
        }
        "$limit" | "$skip" | "$sample" => {
            if name == "$sample" {
                there.push(s.clone());
            }
            Ok((there, vec![], parsed(db, coll, &p[i..])?))
        }
        "$count" => {
            there.push(s.clone());
            let f = arg.as_str().unwrap_or("");
            let mut here = vec![
                doc(|o| {
                    let g = o.begin_el(DOC, b"$group");
                    o.raw(NULL, b"_id", b"");
                    let s = o.begin_el(DOC, f.as_bytes());
                    o.str("$sum", &format!("${f}"));
                    o.end(s);
                    o.end(g);
                }),
                doc(|o| o.doc("$project", &doc(|o| o.i32("_id", 0)))),
            ];
            here.extend_from_slice(&p[i + 1..]);
            Ok((there, vec![], parsed(db, coll, &here)?))
        }
        "$group" | "$sortByCount" => match halves(name, &arg) {
            Some((a, b)) => {
                there.push(a);
                let mut here = b;
                here.extend_from_slice(&p[i + 1..]);
                Ok((there, vec![], parsed(db, coll, &here)?))
            }
            None => Ok((there, vec![], parsed(db, coll, &p[i..])?)),
        },
        _ => Ok((there, vec![], parsed(db, coll, &p[i..])?)),
    }
}
/// An inclusion of the whole fields in which these paths and those of a sort begin.
fn only(v: Vec<String>, sort: &SortSpec) -> Option<Vec<u8>> {
    let mut v: Vec<&str> = v.iter().chain(sort.iter().map(|s| &s.0.s)).map(|p| p.split('.').next().unwrap_or_default()).collect();
    v.push("_id"); // without any field it would be an exclusion
    v.sort();
    v.dedup();
    // what a sort by $meta is called
    (!v.iter().any(|n| n.starts_with(['\0', '$']))).then(|| doc(|o| v.iter().for_each(|n| o.i32(n, 1))))
}
/// A $project of the fields that a $group, $bucketAuto or $facet of such here reads, or a $project that nothing but $skip and
/// $limit stand before, where the shards would send whole documents. Of any other stage the order of the fields could show.
fn needed(there: &[Vec<u8>], sort: &SortSpec, here: &[Stage]) -> Option<Vec<u8>> {
    if there.last().is_some_and(|s| matches!(stage_of(s).0, "$group" | "$count")) {
        return None;
    }
    // documents show the order of their fields, which stays only where nothing has computed any
    let stored = there.iter().all(|s| matches!(stage_of(s).0, "$match" | "$sort" | "$limit"));
    let v = match here.iter().find(|s| !matches!(s, Stage::Skip(_) | Stage::Limit(_)))? {
        Stage::Project(p) if stored => p.all_deps()?,
        // whole documents were sent for the others behind a $skip or $limit
        _ if matches!(here[0], Stage::Skip(_) | Stage::Limit(_)) => return None,
        Stage::Group(..) => crate::optimize::wanted(here)?,
        Stage::Facet(f) => {
            let shows = |v: &[Stage]| match v.iter().find(|s| !matches!(s, Stage::Match(_) | Stage::Sort(_) | Stage::Limit(_) | Stage::Skip(_))) {
                Some(Stage::Project(p)) if p.includes() => !stored,
                _ => v
                    .iter()
                    .find_map(|s| match s {
                        Stage::Group(..) | Stage::Count(_) => Some(false),
                        Stage::Project(p) if p.includes() => Some(true),
                        _ => None,
                    })
                    .unwrap_or(true),
            };
            if f.iter().any(|x| shows(&x.1)) {
                return None;
            }
            f.iter().map(|x| crate::optimize::wanted(&x.1)).collect::<Option<Vec<_>>>()?.concat()
        }
        Stage::Step(s) => {
            let mut v = vec![];
            s.deps(&mut v).then_some(())?;
            v.iter().map(|p| p.split('.').next().unwrap_or_default().to_string()).collect()
        }
        _ => return None,
    };
    only(v, sort).map(|p| doc(|o| o.doc("$project", &p)))
}
/// A $group as one that each shard does and one that puts their groups together.
fn halves(name: &str, arg: &El) -> Option<(Vec<u8>, Vec<Vec<u8>>)> {
    let one = |o: &mut Vec<u8>, f: &str, op: &str, e: &El| {
        let d = o.begin_el(DOC, f.as_bytes());
        o.raw(e.t, op.as_bytes(), e.v);
        o.end(d);
    };
    if name == "$sortByCount" {
        let first = doc(|o| {
            let g = o.begin_el(DOC, b"$group");
            o.raw(arg.t, b"_id", arg.v);
            one(o, "count", "$sum", &V::i32(1).el());
            o.end(g);
        });
        let second = doc(|o| {
            let g = o.begin_el(DOC, b"$group");
            o.str("_id", "$_id");
            one(o, "count", "$sum", &V::str("$count").el());
            o.end(g);
        });
        return Some((first, vec![second, doc(|o| o.doc("$sort", &doc(|o| o.i32("count", -1))))]));
    }
    if arg.t != DOC {
        return None;
    }
    let (mut a, mut b, mut c) = (vec![], vec![], vec![]);
    let mut again = false;
    for e in iter(arg.v) {
        let f = std::str::from_utf8(e.key).ok()?;
        if f == "_id" {
            a.el(&e);
            b.str("_id", "$_id");
            continue;
        }
        let x = e.items().next().filter(|_| e.t == DOC)?;
        let path = |s: &str| V::str(&format!("${f}{s}"));
        match x.key {
            b"$sum" if x.t != ARRAY => {
                a.el(&e);
                one(&mut b, f, "$sum", &path("").el());
                c.i32(f, 1);
            }
            b"$count" => {
                a.el(&e);
                one(&mut b, f, "$sum", &path("").el());
                c.i32(f, 1);
            }
            b"$min" | b"$max" if x.t != ARRAY => {
                a.el(&e);
                one(&mut b, f, std::str::from_utf8(x.key).ok()?, &path("").el());
                c.i32(f, 1);
            }
            b"$avg" if x.t != ARRAY => {
                again = true;
                let (s, n) = (format!("{f}__s"), format!("{f}__n"));
                one(&mut a, &s, "$sum", &x);
                let counts = doc(|o| {
                    let l = o.begin_el(ARRAY, b"$cond");
                    one(o, "0", "$isNumber", &x);
                    o.i32("1", 1);
                    o.i32("2", 0);
                    o.end(l);
                });
                one(&mut a, &n, "$sum", &El { t: DOC, key: b"", v: &counts });
                one(&mut b, &s, "$sum", &path("__s").el());
                one(&mut b, &n, "$sum", &path("__n").el());
                let d = c.begin_el(DOC, f.as_bytes());
                let l = c.begin_el(ARRAY, b"$cond");
                c.str("0", &format!("${n}"));
                let q = c.begin_el(DOC, b"1");
                c.raw(ARRAY, b"$divide", &V::array([V::str(&format!("${s}")), V::str(&format!("${n}"))]).b);
                c.end(q);
                c.raw(NULL, b"2", b"");
                c.end(l);
                c.end(d);
            }
            _ => return None,
        }
    }
    let wrap = |k: &str, v: &[u8]| {
        doc(|o| {
            let d = o.begin_el(DOC, k.as_bytes());
            o.extend_from_slice(v);
            o.end(d);
        })
    };
    let mut here = vec![wrap("$group", &b)];
    if again {
        here.push(wrap("$project", &c));
    }
    Some((wrap("$group", &a), here))
}
/// A pipeline on a collection of the cluster, or on a view. `rest`: the command's other fields; `vars`: variables that the
/// stages may use.
pub fn far(srv: &cmd::Server, db: &str, coll: &str, mut p: Vec<Vec<u8>>, rest: &[u8], vars: &[(String, V<'static>)], asks: u8) -> Res<Agg> {
    let m = srv.mesh.as_ref().unwrap();
    let safe = options_of("autocommit").is_none();
    let named = coll.to_string();
    let mut rest = std::borrow::Cow::Borrowed(rest);
    let mut coll = coll.to_string();
    let mut depth = 0;
    // what is written goes to its own place
    let mut apart = p.last().is_some_and(|s| matches!(stage_of(s).0, "$out" | "$merge"));
    loop {
        let ns = format!("{db}.{coll}");
        let raw = V::array(p.iter().map(|s| V::new(DOC, s)));
        let mut names = vec![];
        crate::shard::others(&raw.el(), &mut names);
        let others: Vec<String> = names.iter().map(|n| format!("{db}.{n}")).collect();
        let mut all: Vec<&str> = others.iter().map(|s| &s[..]).collect();
        all.push(&ns);
        let go = || once(m, db, &coll, &named, &ns, &others, &p, &rest, vars, asks, apart);
        // the stages are read here once more, and may use the variables of a $lookup
        let r = repeat(m, &all, safe, || crate::expr::giving(vars.iter().map(|v| &v.0[..]), go));
        match r {
            Err(e) if e.code == ELSEWHERE => {
                depth += 1;
                if depth > 20 {
                    return err(165, "View depth too deep or view cycle detected; maximum depth is 20");
                }
                let d = doc(|o| o.extend_from_slice(&e.extra));
                match get(&d, b"resolvedView").filter(|v| v.t == DOC) {
                    Some(v) => {
                        coll = opt_str(v.v, "ns").and_then(|n| n.split_once('.')).map_or("", |x| x.1).into();
                        if let Some(c) = get(v.v, b"collation").filter(|c| c.t == DOC) {
                            // the view's, whatever the collection behind it has
                            rest = doc(|o| iter(&rest).filter(|e| e.key != c.key).chain([c]).for_each(|e| o.el(&e))).into();
                        }
                        let mut all: Vec<Vec<u8>> = get(v.v, b"pipeline").iter().flat_map(|a| a.items()).map(|e| e.v.to_vec()).collect();
                        if all.iter().any(|s| agg::fickle(s)) {
                            work::vary();
                        }
                        all.append(&mut p);
                        p = all;
                    }
                    None => apart = true,
                }
            }
            r => return r,
        }
    }
}
#[allow(clippy::too_many_arguments)]
fn once(m: &Mesh, db: &str, at: &str, coll: &str, ns: &str, others: &[String], p: &[Vec<u8>], rest: &[u8], vars: &[(String, V<'static>)], asks: u8, apart: bool) -> Res<Agg> {
    let r = placed(m, ns)?;
    let named = cmd::collation("aggregate", rest)?;
    collation::set(named.unwrap_or(r.rule()));
    if r.home.is_none() {
        let mut s = parsed(db, coll, p)?;
        agg::bind(&mut s, vars);
        return Ok(Agg::over(vec![], s));
    }
    let lets = |o: &mut Vec<u8>| {
        copy_rest(o, rest, vars);
        for e in OPTIONS.with_borrow(|v| elements(v).filter(|e| e.key != b"writeConcern").map(|e| (e.t, e.key.to_vec(), e.v.to_vec())).collect::<Vec<_>>()) {
            o.raw(e.0, &e.1, &e.2);
        }
        if let Some(l) = work::left() {
            o.i64("maxTimeMS", (l.as_millis() as i64).max(1));
        }
    };
    let asks = asks | wants(db, coll, p)?;
    let body = |p: &[Vec<u8>]| {
        doc(|o| {
            o.str("aggregate", at);
            o.raw(ARRAY, b"pipeline", &V::array(p.iter().map(|s| V::new(DOC, s))).b);
            o.doc("cursor", EMPTY);
            put_asks(o, asks);
            lets(o);
            r.stamp(o);
            put_common(o, db);
        })
    };
    let to: Vec<String> = match r.sharded() {
        None => vec![r.seat().into()],
        Some(t) => {
            let mut f = vec![];
            for s in p {
                match stage_of(s) {
                    ("$match", e) if e.t == DOC => f.push(crate::query::parse_filter(e.v)?),
                    _ => break,
                }
            }
            let mut f = M::And(f);
            f.bind(vars);
            t.aim(&f).iter().map(|s| s.to_string()).collect()
        }
    };
    // one shard may have all that it takes
    if to.len() == 1 && !apart {
        let mut all = true;
        for n in others {
            let x = placed(m, n)?;
            all &= x.home.is_none() || x.sharded().is_none() && x.seat() == to[0] && r.table.is_none() && x.table.is_none();
        }
        if all {
            let g = open(m, &[(&to[0], body(p))], By { asks: asks & !HERE, ..By::default() }, 0, 0, false)?;
            return Ok(Agg::follow(Tap::Far(Box::new(g)), vec![])?.leading(true));
        }
    }
    let cut = || -> Res<Split> {
        let (there, sort, mut here) = if stage_of(p.first().map_or(EMPTY, |s| s)).0.ends_with("Stats") { (p[..1].to_vec(), vec![], parsed(db, coll, &p[1..])?) } else { split(db, coll, p)? };
        agg::bind(&mut here, vars);
        Ok((there, sort, here))
    };
    let (mut there, sort, mut here) = cut()?;
    let unknown = named.is_none() && r.sharded().is_none();
    if let Some(Stage::Step(s)) = here.first_mut()
        && there.is_empty()
        && s.source()
    {
        // it reads what it needs by itself
        if unknown {
            collation::set(rule_at(m, r.seat(), ns)?);
            here = cut()?.2;
        }
        if let Some(Stage::Step(s)) = here.first_mut() {
            s.place(ns);
        }
        return Ok(Agg::over(vec![], here).leading(true));
    }
    there.extend(most(&here).map(|n| doc(|o| o.i64("$limit", n))));
    // an index alone, which has null for missing fields, answers for no sharded collection
    if r.sharded().is_some() {
        there.extend(needed(&there, &sort, &here));
    }
    let b = body(&there);
    let g = open(m, &to.iter().map(|s| (&s[..], b.clone())).collect::<Vec<_>>(), By { sort, near: None, asks }, 0, 0, false)?;
    if unknown && !collation::same(g.rule, collation::current()) {
        // the shard has said what the collection's own is, so what is left to do is read again by that
        collation::set(g.rule);
        here = cut()?.2;
    }
    // MongoDB has a shard do the last half of these, which orders the fields of the answer in another way
    let lead = p.iter().any(|s| matches!(stage_of(s).0, "$out" | "$merge" | "$unionWith"));
    Ok(Agg::follow(Tap::Far(Box::new(g)), here)?.leading(lead))
}
/// The options of an aggregate, with variables as constants.
fn copy_rest(o: &mut Vec<u8>, rest: &[u8], vars: &[(String, V<'static>)]) {
    for e in iter(rest).filter(|e| e.key != b"let" || vars.is_empty()) {
        o.el(&e);
    }
    if !vars.is_empty() {
        let l = o.begin_el(DOC, b"let");
        for e in get(rest, b"let").iter().flat_map(|l| l.items()).filter(|e| !vars.iter().any(|v| v.0.as_bytes() == e.key)) {
            o.el(&e);
        }
        for (n, v) in vars {
            if v.t == MISSING {
                o.str(n, "$$REMOVE");
                continue;
            }
            let d = o.begin_el(DOC, n.as_bytes());
            o.raw(v.t, b"$literal", &v.b);
            o.end(d);
        }
        o.end(l);
    }
}
/// What a stage such as $lookup reads of another collection: by the collation of the pipeline, not that one's own.
pub fn other(db: &str, coll: &str, p: Vec<Vec<u8>>, vars: &[(String, V<'static>)], asks: u8) -> Res<Agg> {
    let rest = doc(|o| o.doc("collation", &collation::spelled(collation::current())));
    far(mesh::srv().unwrap(), db, coll, p, &rest, vars, asks)
}

// ---- writing ----

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Insert,
    Update,
    Delete,
}
impl Act {
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Act::Insert => ("insert", "documents"),
            Act::Update => ("update", "updates"),
            Act::Delete => ("delete", "deletes"),
        }
    }
}
/// What became of the statements of a write.
#[derive(Default)]
pub struct Outcome {
    pub n: i64,
    pub modified: i64,
    pub made: Vec<(usize, V<'static>)>,
    pub errors: Vec<(usize, Err)>,
    pub concern: Option<Vec<u8>>,
    retried: Vec<i32>,
}
/// Where a statement has to go.
enum Goal {
    One(String),
    /// Documents on all of these.
    Each(Vec<String>),
    /// One document that may be on any of them.
    Search(Vec<String>),
    Fail(Err),
}
fn goal(t: &Table, act: Act, s: &[u8], m: impl Fn(&[u8]) -> Res<M>) -> Goal {
    let find = || -> Res<Goal> {
        if act == Act::Insert {
            return Ok(Goal::One(t.at(&t.key.of(s)?).shard.to_string()));
        }
        let m = m(s)?;
        let many = if act == Act::Update { opt_bool(s, "multi", false) } else { opt_int(s, "limit", 0) != 1 };
        let to: Vec<String> = t.aim(&m).iter().map(|s| s.to_string()).collect();
        let up = act == Act::Update && opt_bool(s, "upsert", false);
        if up && many && !t.pinned(&m) {
            return err(61, "An upsert on a sharded collection must contain the shard key and have the simple collation when {multi: true}");
        }
        Ok(if to.len() == 1 && (!up || t.pinned(&m)) {
            Goal::One(to.into_iter().next().unwrap())
        } else if many {
            Goal::Each(to)
        } else {
            Goal::Search(to)
        })
    };
    find().unwrap_or_else(Goal::Fail)
}
impl<'a> R<'a, '_> {
    fn write_command(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let act = match self.cx.name {
            "insert" => Act::Insert,
            "update" => Act::Update,
            _ => Act::Delete,
        };
        let (docs, n) = self.cx.docs(act.names().1)?;
        self.cx.check_stmts(n)?;
        let mut all = vec![];
        for d in docs {
            if act != Act::Insert {
                crate::cmd::statement(self.cx.name, d)?;
            }
            all.push(d);
        }
        let mut r = write(self.cx, &ns, act, &all, 0, false)?;
        // a shard that went away has ended the transaction, not only this statement: drivers begin again when the command says so
        if self.in_txn() {
            if let Some(i) = r.errors.iter().position(|e| crate::across::transient(e.1.code)) {
                return Err(r.errors.swap_remove(i).1);
            }
        }
        self.cx.parts = n as u64;
        self.cx.did = match act {
            Act::Insert => [r.n, 0, 0],
            Act::Update => [r.made.len() as i64, r.n - r.made.len() as i64, 0],
            Act::Delete => [0, 0, r.n],
        };
        let quiet = self.cx.silent();
        if act == Act::Update {
            o.int("nModified", if quiet { 0 } else { r.modified });
        }
        o.int("n", if quiet { 0 } else { r.n });
        if !r.made.is_empty() && !quiet {
            let a = o.begin_el(ARRAY, b"upserted");
            for (i, (at, id)) in r.made.iter().enumerate() {
                let d = o.begin_el(DOC, &idx(i));
                o.i32("index", *at as i32);
                o.raw(id.t, b"_id", &id.b);
                o.end(d);
            }
            o.end(a);
        }
        self.cx.failed |= !r.errors.is_empty();
        if !r.errors.is_empty() && !quiet {
            let a = o.begin_el(ARRAY, b"writeErrors");
            for (i, (at, e)) in r.errors.iter().enumerate() {
                let d = o.begin_el(DOC, &idx(i));
                o.i32("index", *at as i32);
                o.i32("code", e.code);
                o.extend_from_slice(&e.extra);
                o.str("errmsg", &e.msg);
                o.end(d);
            }
            o.end(a);
        }
        self.finish(&r, o);
        Ok(())
    }
    fn finish(&self, r: &Outcome, o: &mut Vec<u8>) {
        if let Some(c) = &r.concern {
            o.doc("writeConcernError", c);
        }
        if !r.retried.is_empty() {
            o.raw(ARRAY, b"retriedStmtIds", &V::array(r.retried.iter().map(|n| V::i32(*n))).b);
        }
    }
}
/// Fields of a write command that say how all of its statements are carried out.
fn put_how(cx: &Cx, name: &str, o: &mut Vec<u8>) {
    for e in iter(cx.body) {
        // an insert, which a bulkWrite or an upsert can lead to, has no variables
        if e.key == b"let" && name != "insert" || matches!(e.key, b"bypassDocumentValidation" | b"bypassEmptyTsReplacement" | b"writeConcern" | b"lsid" | b"txnNumber" | b"autocommit" | b"startTransaction" | b"comment" | b"readConcern") {
            o.el(&e);
        }
    }
    if let Some(l) = work::left() {
        o.i64("maxTimeMS", (l.as_millis() as i64).max(1));
    }
}
/// Makes sure that a database has its place before something is written to it.
fn have_db(m: &Mesh, ns: &str) -> Res<()> {
    if route(m, ns)?.home.is_some() {
        return Ok(());
    }
    let db = ns.split('.').next().unwrap();
    m.config()?
        .ask(
            &doc(|o| {
                o.str("_createDatabase", db);
                put_majority(o);
                o.str("$db", "admin");
            }),
            mesh::PATIENCE,
        )
        .map(|_| ())
}
/// Carries out statements, of which the first is number `from` in its command. `each`: none of them is for many documents, and
/// what fails as a whole fails for each of them, so that what else was done still counts.
pub fn write(cx: &mut Cx, ns: &str, act: Act, all: &[&[u8]], from: usize, each: bool) -> Res<Outcome> {
    let m = cx.srv.mesh.as_ref().unwrap();
    let each = each && !across::on(); // a transaction ends with it instead
    let ordered = cx.ordered();
    let mut out = Outcome::default();
    let mut todo: std::collections::VecDeque<(usize, std::borrow::Cow<[u8]>)> = Default::default();
    for (i, d) in all.iter().enumerate() {
        let mut buf = vec![];
        if act == Act::Insert && get(d, b"_id").is_none() {
            let r = cmd::ready(d, false, &mut buf);
            match r {
                Ok(_) => {}
                Err(e) => {
                    out.errors.push((from + i, e));
                    if ordered {
                        break;
                    }
                    continue;
                }
            }
            todo.push_back((i, buf.into()));
        } else {
            todo.push_back((i, (*d).into()));
        }
    }
    let makes = act == Act::Insert || all.iter().any(|s| opt_bool(s, "upsert", false));
    if makes && !each {
        have_db(m, ns)?;
    }
    let retry = get(cx.body, b"txnNumber").is_some() && get(cx.body, b"autocommit").is_none();
    let filter = |cx: &Cx, r: &Route, s: &[u8]| -> Res<M> {
        collation::set(cmd::collation(act.names().0, s)?.unwrap_or(r.rule()));
        let mut f = cx.filter(get(s, b"q"))?;
        if f.has_expr() {
            f.bind(&cx.vars(cx.body)?);
        }
        Ok(f)
    };
    let end = Instant::now() + mesh::PATIENCE;
    // which shards have done a statement for many documents already
    let mut done: std::collections::HashMap<usize, Vec<String>> = Default::default();
    while !todo.is_empty() {
        work::look()?;
        let r = route(m, ns).and_then(|r| match r.home {
            None if makes && Instant::now() > end => err(26, format!("the database of {ns} is dropped again and again")),
            None if makes => have_db(m, ns).map(|_| r), // it was dropped since this command began
            _ => Ok(r),
        });
        let r = match r {
            Err(e) if each && !cmd::ends_all(&e) => {
                out.errors.extend(todo.iter().take(if ordered { 1 } else { usize::MAX }).map(|t| (from + t.0, e.clone())));
                break;
            }
            r => r?,
        };
        if r.home.is_none() {
            if !makes {
                break; // there is nothing to change
            }
            continue;
        }
        let aim = |s: &[u8]| match r.sharded() {
            None => Goal::One(r.seat().into()),
            Some(t) => goal(t, act, s, |s| filter(cx, &r, s)),
        };
        let mut lots: Vec<(String, Vec<usize>)> = vec![];
        let mut searches = vec![];
        let mut gone = vec![];
        let mut put = |s: String, k: usize| match lots.iter_mut().find(|l| l.0 == s) {
            Some(l) => l.1.push(k),
            None => lots.push((s, vec![k])),
        };
        let mut last: Option<String> = None;
        let mut size = 0;
        for (k, (i, d)) in todo.iter().enumerate() {
            // a client may fill its message to the last byte, and what is added here must fit as well: the rest goes next time
            size += d.len();
            if k > 0 && size > MOST {
                break;
            }
            let g = aim(d);
            if ordered {
                // what goes to one shard goes there together, up to the first that does not
                match (&last, &g) {
                    (None, Goal::One(s)) => last = Some(s.clone()),
                    (Some(a), Goal::One(b)) if a == b => {}
                    (None, _) => {}
                    _ => break,
                }
            }
            match g {
                Goal::One(s) => put(s, k),
                Goal::Each(v) => {
                    let had = done.get(i);
                    let left: Vec<String> = v.into_iter().filter(|s| !had.is_some_and(|h| h.contains(s))).collect();
                    if left.is_empty() {
                        gone.push(k);
                    }
                    left.into_iter().for_each(|s| put(s, k));
                }
                Goal::Search(v) => searches.push((k, v)),
                Goal::Fail(e) => {
                    out.errors.push((from + i, e));
                    gone.push(k);
                }
            }
            if ordered && last.is_none() {
                break;
            }
        }
        // each shard gets its lot
        let mut sent = vec![];
        for (s, ks) in &lots {
            let docs: Vec<u8> = ks.iter().flat_map(|&k| todo[k].1.iter().copied()).collect();
            let body = doc(|o| {
                o.str(act.names().0, ns.split_once('.').map_or("", |x| x.1));
                o.bool("ordered", ordered);
                put_how(cx, act.names().0, o);
                if get(cx.body, b"txnNumber").is_some() {
                    o.raw(ARRAY, b"stmtIds", &V::array(ks.iter().map(|&k| V::i32(cx.stmt(from + todo[k].0)))).b);
                }
                r.stamp(o);
                put_common(o, ns.split('.').next().unwrap());
            });
            sent.push(start(m, s, &body, &[(act.names().1, &docs)], false));
        }
        let mut stale = false;
        for ((s, ks), r) in lots.iter().zip(sent) {
            let d = match r.and_then(|r| r.answer(LONG)).and_then(mesh::good) {
                Err(e) if again(e.code) && Instant::now() < end => {
                    stale = true;
                    continue;
                }
                Err(e) if retry && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => {
                    stale = true;
                    continue;
                }
                // a transaction is over when a shard is gone, whichever statement met it: the client has to be told so
                Err(e) if mesh::lost(e.code) && (across::on() || !each && sent_nothing(&lots, &out)) => return Err(labelled(e, retry)),
                Err(e) if mesh::lost(e.code) || each && !cmd::ends_all(&e) => {
                    for &k in ks {
                        out.errors.push((from + todo[k].0, e.clone()));
                        gone.push(k);
                        if ordered {
                            break;
                        }
                    }
                    continue;
                }
                Err(e) => return Err(e),
                Ok(d) => d,
            };
            out.n += opt_int(&d, "n", 0);
            out.modified += opt_int(&d, "nModified", 0);
            for e in get(&d, b"upserted").iter().flat_map(|a| a.items()) {
                let id = get(e.v, b"_id").unwrap_or(El::MISSING);
                out.made.push((from + todo[ks[opt_int(e.v, "index", 0) as usize]].0, V::new(id.t, id.v)));
            }
            let mut first = None;
            for e in get(&d, b"writeErrors").iter().flat_map(|a| a.items()) {
                let at = opt_int(e.v, "index", 0) as usize;
                first.get_or_insert(at);
                let mut extra = vec![];
                iter(e.v).filter(|x| !matches!(x.key, b"index" | b"code" | b"errmsg")).for_each(|x| extra.el(&x));
                out.errors.push((from + todo[ks[at]].0, Err { code: opt_int(e.v, "code", 8) as i32, msg: opt_str(e.v, "errmsg").unwrap_or("").into(), extra }));
            }
            if let Some(c) = get(&d, b"writeConcernError").filter(|c| c.t == DOC) {
                out.concern.get_or_insert(c.v.to_vec());
            }
            out.retried.extend(get(&d, b"retriedStmtIds").iter().flat_map(|a| a.items()).filter_map(|e| e.as_i64()).map(|n| n as i32));
            for (j, &k) in ks.iter().enumerate() {
                if ordered && first.is_some_and(|f| j > f) {
                    break;
                }
                done.entry(todo[k].0).or_default().push(s.clone());
                gone.push(k);
            }
        }
        for (k, shards) in searches {
            let (i, d) = &todo[k];
            match one_of(cx, m, ns, act, d, from + i, &r, &shards, &mut out) {
                Ok(()) => gone.push(k),
                Err(e) if again(e.code) && Instant::now() < end => stale = true,
                Err(e) if retry && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => stale = true,
                Err(e) if cmd::ends_all(&e) || !each && (mesh::lost(e.code) || across::on() && across::transient(e.code)) => return Err(labelled(e, retry)),
                Err(e) => {
                    out.errors.push((from + i, e));
                    gone.push(k);
                }
            }
        }
        while let Some(p) = out.errors.iter().position(|e| e.1.code == MOVES) {
            let (at, e) = out.errors.remove(p);
            if all.len() > 1 {
                out.errors.push((at, Err { code: 72, msg: e.msg, extra: vec![] }));
                continue;
            }
            match re_home(cx, m, ns, retry.then(|| cx.stmt(at)), act.names().0, all[0], &e) {
                Ok(_) => (out.n, out.modified) = (1, 1),
                Err(e) if again(e.code) && !across::on() && Instant::now() < end => {
                    stale = true;
                    gone.clear();
                    done.clear();
                }
                Err(e) if cmd::ends_all(&e) || mesh::lost(e.code) || across::on() && across::transient(e.code) => return Err(labelled(e, retry)),
                Err(e) => out.errors.push((at, e)),
            }
        }
        let many = |d: &[u8]| act != Act::Insert && if act == Act::Update { opt_bool(d, "multi", false) } else { opt_int(d, "limit", 0) != 1 };
        if stale {
            m.forget(ns);
            if across::on() && todo.iter().any(|(i, d)| many(d) && done.contains_key(i)) {
                // what has moved to a shard that is done would be skipped, and that shard cannot tell it from what it has changed
                return err(crate::mvcc::CONFLICT, format!("{ns} moved between shards during the statement. Please retry the transaction."));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        gone.sort_unstable();
        gone.dedup();
        // unless something has to be sent again, those that are done are the first ones
        if !stale && gone.last().is_none_or(|k| k + 1 == gone.len()) {
            todo.drain(..gone.len());
            if ordered && !out.errors.is_empty() {
                break;
            }
            continue;
        }
        // a statement for many documents stays until every shard it is for has done it
        let r = if each { r } else { route(m, ns)? };
        let open: Vec<bool> = (0..todo.len())
            .map(|k| {
                if gone.binary_search(&k).is_err() {
                    return true;
                }
                let (i, d) = &todo[k];
                stale
                    && many(d)
                    && r.sharded().is_some_and(|t| if let Goal::Each(v) = goal(t, act, d, |s| filter(cx, &r, s)) { v.iter().any(|s| !done.get(i).is_some_and(|h| h.contains(s))) } else { false })
                    && !out.errors.iter().any(|e| e.0 == from + i)
            })
            .collect();
        let mut it = open.iter();
        todo.retain(|_| *it.next().unwrap());
        if ordered && !out.errors.is_empty() {
            break;
        }
    }
    out.errors.sort_by_key(|e| e.0);
    for mut same in std::mem::take(&mut out.errors).into_iter().fold(vec![], |mut v: Vec<Vec<(usize, Err)>>, e| {
        match v.last_mut() {
            Some(l) if l[0].0 == e.0 => l.push(e),
            _ => v.push(vec![e]),
        }
        v
    }) {
        out.errors.push(if same.iter().all(|e| e.1.code == same[0].1.code) { same.swap_remove(0) } else { together(same) });
    }
    out.made.sort_by_key(|e| e.0);
    Ok(out)
}
/// The errors of several shards about one statement, as one.
fn together(all: Vec<(usize, Err)>) -> (usize, Err) {
    let why: Vec<V> = all
        .iter()
        .map(|(i, e)| {
            V::own(
                DOC,
                doc(|o| {
                    o.i32("index", *i as i32);
                    o.i32("code", e.code);
                    o.str("errmsg", &e.msg);
                    o.extend_from_slice(&e.extra);
                }),
            )
        })
        .collect();
    let mut extra = vec![];
    let i = extra.begin_el(DOC, b"errInfo");
    extra.raw(ARRAY, b"causedBy", &V::array(why).b);
    extra.end(i);
    let msg = all.iter().map(|e| &e.1.msg[..]).collect::<Vec<_>>().join(" :: and :: ");
    (all[0].0, Err { code: 65, msg, extra })
}
/// Gives a document that an update moves out of its shard its new place. In a transaction, that removes it on one shard and
/// adds it on the other. A retryable write, whose statement has the number `stmt`, gets a transaction of its own. Gives that one's answer.
fn re_home(cx: &mut Cx, m: &Mesh, ns: &str, stmt: Option<i32>, name: &str, s: &[u8], e: &Err) -> Res<Vec<u8>> {
    let e = doc(|o| o.extend_from_slice(&e.extra));
    let (pre, post) = (opt_doc(&e, "preImage"), opt_doc(&e, "postImage"));
    let (db, coll) = ns.split_once('.').unwrap();
    if across::on() {
        let r = route(m, ns)?;
        let Some(t) = r.sharded() else { return err(STALE, format!("the routing information for {ns} is out of date")) };
        let send = |to: &str, name: &str, list: &str, d: &[u8], more: &dyn Fn(&mut Vec<u8>)| {
            let b = doc(|o| {
                o.str(name, coll);
                iter(cx.body).filter(|e| matches!(e.key, b"lsid" | b"txnNumber" | b"autocommit" | b"startTransaction" | b"comment" | b"bypassDocumentValidation")).for_each(|e| o.el(&e));
                more(o);
                r.stamp(o);
                put_common(o, db);
            });
            let d = start(m, to, &b, &[(list, d)], false)?.answer(LONG).and_then(mesh::good)?;
            crate::shard::no_write_error(d.clone()).map(|_| d)
        };
        let gone = doc(|o| {
            o.doc("q", &t.key.names(pre));
            o.i32("limit", 1);
        });
        let d = send(&t.at(&t.key.of(pre)?).shard, "delete", "deletes", &gone, &|o| {
            if let Some(f) = get(cx.body, b"_for").filter(|f| f.t == DOC) {
                let x = o.begin_el(DOC, b"_moved");
                iter(f.v).for_each(|e| o.el(&e));
                o.doc("pre", pre);
                o.doc("post", post);
                o.end(x);
            }
        })?;
        if opt_int(&d, "n", 0) != 1 {
            return err(CONFLICT, "the document was changed by somebody else while it moved to another shard");
        }
        send(&t.at(&t.key.of(post)?).shard, "insert", "documents", post, &|_| ()).map_err(|e| if e.code == DUP { e.inside("Failed to update document's shard key value") } else { e })?;
        HOMED.set(true);
        return Ok(vec![]);
    }
    let Some(stmt) = stmt else { return err(20, "Must run update to shard key field in a multi-statement transaction or with retryWrites: true.") };
    let kept = options();
    let (mut turn, end) = (0, Instant::now() + mesh::PATIENCE);
    let r = loop {
        turn += 1;
        match own_txn(cx, db, name, coll, s, stmt) {
            // whoever sent the write knows of no transaction, so it is begun again here
            Err(e) if Instant::now() < end && across::transient(e.code) && !mesh::lost(e.code) => {
                work::look()?;
                std::thread::sleep(Duration::from_millis((turn * 3).min(50)));
            }
            r => break r,
        }
    };
    set_options(kept);
    r
}
thread_local! {
    /// Did the statement that has just run give a document to another shard?
    static HOMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Runs a statement of a retryable write in a transaction of the router's own.
fn own_txn(cx: &mut Cx, db: &str, name: &str, coll: &str, s: &[u8], stmt: i32) -> Res<Vec<u8>> {
    let mut id = random_bytes::<16>();
    (id[6], id[8]) = (id[6] & 15 | 64, id[8] & 63 | 128);
    let put_session = |o: &mut Vec<u8>| {
        let l = o.begin_el(DOC, b"lsid");
        o.raw(BIN, b"id", &[&[16, 0, 0, 0, 4][..], &id].concat());
        o.end(l);
        o.i64("txnNumber", 1);
        o.bool("autocommit", false);
    };
    let b = doc(|o| {
        o.str(name, coll);
        if name == "update" {
            o.raw(ARRAY, b"updates", &V::array([V::new(DOC, s)]).b);
        }
        for e in iter(cx.body).skip(1) {
            let how = matches!(e.key, b"let" | b"comment" | b"bypassDocumentValidation");
            let own = !matches!(e.key, b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"stmtId" | b"stmtIds" | b"maxTimeMS") && !e.key.starts_with(b"$");
            if how || own && name != "update" {
                o.el(&e);
            }
        }
        put_session(o);
        o.bool("startTransaction", true);
        let f = o.begin_el(DOC, b"_for");
        for k in ["lsid", "txnNumber"] {
            if let Some(e) = get(cx.body, k.as_bytes()) {
                o.el(&e);
            }
        }
        o.i32("stmt", stmt);
        o.end(f);
        o.str("$db", db);
    });
    let never: Run1 = |cx, _| err(59, format!("{} cannot run here", cx.name));
    HOMED.set(false);
    let mut out = begun();
    let arg = iter(&b).next().unwrap();
    let r = cx.within(db, name, arg, &b, |x| run(x, never, &mut out));
    out.push(0);
    let n = out.len() as u32;
    out[..4].copy_from_slice(&n.to_le_bytes());
    let r = r.and_then(|_| crate::shard::no_write_error(out.clone()));
    let homed = HOMED.replace(false);
    let end = |cx: &mut Cx, name: &str| {
        let b = doc(|o| {
            o.i32(name, 1);
            put_session(o);
            if name == "commitTransaction" {
                match get(cx.body, b"writeConcern") {
                    Some(w) => o.el(&w),
                    None => put_majority(o),
                }
            }
            o.str("$db", "admin");
        });
        let arg = iter(&b).next().unwrap();
        cx.within("admin", name, arg, &b, |x| run(x, never, &mut vec![]))
    };
    if r.is_err() || !homed {
        let _ = end(cx, "abortTransaction");
        r?;
        // it is no longer the document that it was
        return err(STALE, "the document has changed");
    }
    end(cx, "commitTransaction")?;
    Ok(out)
}
/// The beginning of a document whose length is still to come.
fn begun() -> Vec<u8> {
    vec![0; 4]
}
fn sent_nothing(lots: &[(String, Vec<usize>)], out: &Outcome) -> bool {
    lots.len() == 1 && out.n == 0 && out.errors.is_empty()
}
/// Says that the client may send the command again.
fn labelled(mut e: Err, retry: bool) -> Err {
    if retry && get(&doc(|o| o.extend_from_slice(&e.extra)), b"errorLabels").is_none() {
        e.extra.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
    }
    e
}
/// A filter that also names one document.
fn and_this(q: &[u8], key: &Key, d: &[u8]) -> Vec<u8> {
    doc(|o| {
        let a = o.begin_el(ARRAY, b"$and");
        o.doc("0", q);
        let x = o.begin_el(DOC, b"1");
        if let Some(id) = get(d, b"_id") {
            o.el(&id);
        }
        for ((p, _), e) in key.fields.iter().zip(key.values(d).unwrap_or_default()) {
            if p.s != "_id" {
                let y = o.begin_el(DOC, p.s.as_bytes());
                o.raw(if e.t == MISSING { NULL } else { e.t }, b"$eq", e.v);
                o.end(y);
            }
        }
        o.end(x);
        o.end(a);
    })
}
/// Does the shard need the sort as well to find that document again? A collation may take its _id for that of another one.
fn keep_sort() -> bool {
    collation::current().is_some()
}
/// Has a shard carried out this statement before? Then it is asked again. `meanwhile` runs while the shards think about it.
fn did_before(cx: &Cx, m: &Mesh, shards: &[&str], stmt: i32, meanwhile: impl FnOnce()) -> Res<Option<String>> {
    if get(cx.body, b"txnNumber").is_none() || get(cx.body, b"autocommit").is_some() {
        return Ok(None);
    }
    let b = doc(|o| {
        o.i32("_carriedOut", stmt);
        for k in ["lsid", "txnNumber"] {
            if let Some(e) = get(cx.body, k.as_bytes()) {
                o.el(&El { key: if k == "lsid" { b"session" } else { b"number" }, ..e });
            }
        }
        put_common(o, "admin");
    });
    let sent: Asked = shards.iter().map(|s| start(m, s, &b, &[], false)).collect();
    // a shard that cannot be reached is not waited for twice
    if sent.iter().all(Res::is_ok) {
        meanwhile();
    }
    for (s, r) in shards.iter().zip(answers(sent)) {
        if opt_bool(&r.and_then(mesh::good)?, "yes", false) {
            return Ok(Some(s.to_string()));
        }
    }
    Ok(None)
}
/// Asks the shards for the document that a statement for one of them is about.
fn seek(cx: &Cx, m: &Mesh, r: &Route, ns: &str, shards: &[String], q: &[u8], how: &[u8]) -> Asked {
    let (db, coll) = ns.split_once('.').unwrap();
    let b = doc(|o| {
        o.str("find", coll);
        o.doc("filter", q);
        o.i32("limit", 1);
        for e in iter(how).filter(|e| matches!(e.key, b"sort" | b"collation" | b"hint")) {
            o.el(&e);
        }
        for e in iter(cx.body).filter(|e| matches!(e.key, b"let" | b"lsid" | b"comment") || get(cx.body, b"autocommit").is_some() && matches!(e.key, b"txnNumber" | b"autocommit" | b"startTransaction" | b"readConcern")) {
            o.el(&e);
        }
        r.stamp(o);
        put_common(o, db);
    });
    shards.iter().map(|s| start(m, s, &b, &[], false)).collect()
}
/// The first of the documents they found, and its shard. None: there is none.
fn found(shards: &[String], how: &[u8], sent: Asked) -> Res<Option<(String, Vec<u8>)>> {
    let sort = cmd::sort(how, "sort")?;
    let mut best: Option<(Vec<u8>, String, Vec<u8>)> = None;
    for (s, d) in shards.iter().zip(answers(sent)) {
        let d = mesh::good(d?)?;
        if let Some(x) = get(opt_doc(&d, "cursor"), b"firstBatch").and_then(|a| a.items().next()) {
            let mut k = vec![];
            sort_key(x.v, &sort, &mut k)?;
            if best.as_ref().is_none_or(|b| k < b.0) {
                best = Some((k, s.clone(), x.v.to_vec()));
            }
        }
    }
    Ok(best.map(|b| (b.1, b.2)))
}
/// An update or delete of one document whose shard is not known from its filter.
#[allow(clippy::too_many_arguments)]
fn one_of(cx: &Cx, m: &Mesh, ns: &str, act: Act, s: &[u8], i: usize, r: &Route, shards: &[String], out: &mut Outcome) -> Res<()> {
    let t = r.sharded().unwrap();
    let (db, coll) = ns.split_once('.').unwrap();
    let send = |to: &str, name: &str, list: &str, stmt: &[u8]| {
        let b = doc(|o| {
            o.str(name, coll);
            put_how(cx, name, o);
            if get(cx.body, b"txnNumber").is_some() {
                o.raw(ARRAY, b"stmtIds", &V::array([V::i32(cx.stmt(i))]).b);
            }
            r.stamp(o);
            put_common(o, db);
        });
        let d = start(m, to, &b, &[(list, stmt)], false)?.answer(LONG).and_then(mesh::good)?;
        match get(&d, b"writeErrors").and_then(|a| a.items().next()) {
            Some(e) => {
                let mut extra = vec![];
                iter(e.v).filter(|x| !matches!(x.key, b"index" | b"code" | b"errmsg")).for_each(|x| extra.el(&x));
                Err(Err { code: opt_int(e.v, "code", 8) as i32, msg: opt_str(e.v, "errmsg").unwrap_or("").into(), extra })
            }
            None => Ok(d),
        }
    };
    let mut take = |d: &[u8]| {
        out.n += opt_int(d, "n", 0);
        out.modified += opt_int(d, "nModified", 0);
        if let Some(e) = get(d, b"upserted").and_then(|a| a.items().next()).and_then(|e| get(e.v, b"_id")) {
            out.made.push((i, V::new(e.t, e.v)));
        }
        if let Some(c) = get(d, b"writeConcernError").filter(|c| c.t == DOC) {
            out.concern.get_or_insert(c.v.to_vec());
        }
        out.retried.extend(get(d, b"retriedStmtIds").iter().flat_map(|a| a.items()).filter_map(|e| e.as_i64()).map(|n| n as i32));
    };
    let (name, list) = act.names();
    let q = opt_doc(s, "q");
    // the statements behind it have been read already
    collation::set(cmd::collation(name, s)?.unwrap_or(r.rule()));
    let (search, mut early) = (|| seek(cx, m, r, ns, shards, q, s), None);
    if let Some(at) = did_before(cx, m, &t.owners(), cx.stmt(i), || early = Some(search()))? {
        drop(early);
        take(&send(&at, name, list, s)?);
        return Ok(());
    }
    let up = act == Act::Update && opt_bool(s, "upsert", false);
    let new = if up { cmd::supplied(cx, s, b"c")? } else { None };
    loop {
        work::look()?;
        let Some((at, d)) = found(shards, s, early.take().unwrap_or_else(search))? else {
            if !up {
                return Ok(());
            }
            // the document that comes of it says where it goes
            let new = made_of(cx, s, new.as_ref())?;
            let at = t.at(&t.key.of(&new)?).shard.to_string();
            let d = send(&at, "insert", "documents", &new)?;
            if opt_int(&d, "n", 0) == 1 {
                let id = get(&new, b"_id").unwrap();
                out.n += 1;
                out.made.push((i, V::new(id.t, id.v)));
                if let Some(c) = get(&d, b"writeConcernError").filter(|c| c.t == DOC) {
                    out.concern.get_or_insert(c.v.to_vec());
                }
            }
            return Ok(());
        };
        let this = doc(|o| {
            o.doc("q", &and_this(q, &t.key, &d));
            iter(s).filter(|e| !matches!(e.key, b"q" | b"upsert") && (e.key != b"sort" || keep_sort()) && !(up && e.key == b"upsertSupplied")).for_each(|e| o.el(&e));
        });
        let d = send(&at, name, list, &this)?;
        if opt_int(&d, "n", 0) > 0 {
            take(&d);
            return Ok(());
        }
        // someone else changed it first
    }
}
/// The document that an upsert makes, of the one that came along if there is one.
fn made_of(cx: &Cx, s: &[u8], new: Option<&Update>) -> Res<Vec<u8>> {
    let own: Vec<_> = get(s, b"c").iter().flat_map(|c| c.items()).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect();
    let mut u = expr::giving(own.iter().map(|n| &n[..]), || Update::parse(&get(s, b"u").or_else(|| get(s, b"update")).unwrap_or(El::MISSING), get(s, b"arrayFilters")))?;
    let mut vars = cx.vars(cx.body)?;
    for e in get(s, b"c").iter().flat_map(|c| c.items()) {
        vars.push((crate::query::key_str(e.key)?.to_string(), V::new(e.t, e.v)));
    }
    u.bind(&vars);
    let mut f = cx.filter(get(s, b"q").or_else(|| get(s, b"query")))?;
    f.bind(&vars);
    new.unwrap_or(&u).upsert(&f)
}
impl<'a> R<'a, '_> {
    fn modify(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let b = self.cx.body;
        let up = opt_bool(b, "upsert", false);
        if up {
            have_db(self.m, &ns)?;
        }
        let retry = get(b, b"txnNumber").is_some() && !self.in_txn();
        let q = opt_doc(b, "query");
        let d = repeat(self.m, &[&ns], retry, || {
            let r = if up { self.made(&ns)? } else { self.route(&ns)? };
            let m = self.filter(b, &r)?;
            if r.home.is_none() {
                return Ok(doc(|o| {
                    let l = o.begin_el(DOC, b"lastErrorObject");
                    o.i32("n", 0);
                    if !opt_bool(b, "remove", false) {
                        o.bool("updatedExisting", false);
                    }
                    o.end(l);
                    o.raw(NULL, b"value", b"");
                }));
            }
            let Some(t) = r.sharded() else { return self.one(r.seat(), self.body(&r, &[], |_| ()), false) };
            let to: Vec<String> = t.aim(&m).iter().map(|s| s.to_string()).collect();
            if to.len() == 1 && (!up || t.pinned(&m)) {
                return self.one(&to[0], self.body(&r, &[], |_| ()), false);
            }
            let (search, mut early) = (|| seek(self.cx, self.m, &r, &ns, &to, q, b), None);
            if let Some(at) = did_before(self.cx, self.m, &t.owners(), self.cx.stmt(0), || early = Some(search()))? {
                drop(early);
                return self.one(&at, self.body(&r, &[], |_| ()), false);
            }
            loop {
                work::look()?;
                let Some((at, d)) = found(&to, b, early.take().unwrap_or_else(search))? else {
                    if !up {
                        // it says so in the usual words, but where several were asked, a remove speaks of updates too
                        let a = self.one(&to[0], self.body(&r, &[], |_| ()), false)?;
                        let last = opt_doc(&a, "lastErrorObject");
                        if opt_int(last, "n", 1) > 0 || get(last, b"updatedExisting").is_some() {
                            return Ok(a);
                        }
                        return Ok(doc(|o| {
                            for e in iter(&a) {
                                if e.key != b"lastErrorObject" {
                                    o.el(&e);
                                    continue;
                                }
                                let l = o.begin_el(DOC, e.key);
                                iter(last).for_each(|x| o.el(&x));
                                o.bool("updatedExisting", false);
                                o.end(l);
                            }
                        }));
                    }
                    let new = made_of(self.cx, b, None)?;
                    let at = t.at(&t.key.of(&new)?).shard.to_string();
                    let id = get(&new, b"_id").unwrap();
                    // by its _id, so that it is this document that the shard makes
                    let whole = doc(|o| o.raw(id.t, b"_id", id.v));
                    return self.one(
                        &at,
                        self.body(&r, &["query", "sort", "update", "arrayFilters", "collation", "hint"], |o| {
                            o.doc("query", &whole);
                            o.doc("update", &new);
                            if r.rule().is_some() {
                                o.doc("collation", &collation::spelled(None));
                            }
                        }),
                        false,
                    );
                };
                let body = self.body(&r, if keep_sort() { &["query", "upsert"] } else { &["query", "upsert", "sort"] }, |o| o.doc("query", &and_this(q, &t.key, &d)));
                let a = self.one(&at, body, false)?;
                if opt_int(opt_doc(&a, "lastErrorObject"), "n", 0) > 0 {
                    return Ok(a);
                }
            }
        })
        .or_else(|e| {
            if e.code != MOVES {
                return Err(e);
            }
            let d = re_home(self.cx, self.m, &ns, retry.then(|| self.cx.stmt(0)), "findAndModify", EMPTY, &e)?;
            if !across::on() {
                return Ok(d);
            }
            let proj = match get(b, b"fields") {
                Some(p) if p.t == DOC && !is_empty(p.v) => Some(crate::project::Proj::parse(p.v, true)?),
                _ => None,
            };
            let m = self.filter(b, &*self.route(&ns)?)?;
            let mut a = begun();
            let images = doc(|o| {
                let x = doc(|o| o.extend_from_slice(&e.extra));
                o.doc("pre", opt_doc(&x, "preImage"));
                o.doc("post", opt_doc(&x, "postImage"));
            });
            self.cx.put_modified(&images, opt_bool(b, "new", false), &proj, &m, &mut a)?;
            a.push(0);
            let n = a.len() as u32;
            a[..4].copy_from_slice(&n.to_le_bytes());
            Ok(a)
        })
        .map_err(|e| if mesh::lost(e.code) { labelled(e, retry) } else { e })?;
        pass_on(&d, o);
        Ok(())
    }
}

// ---- collections, indexes and what is known of them ----

impl<'a> R<'a, '_> {
    fn ask_config(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        if let Some(l) = cluster::options(self.cx.name) {
            if self.cx.db != "admin" && self.cx.name != "checkMetadataConsistency" {
                return err(13, format!("{} may only be run against the admin database.", self.cx.name));
            }
            if let Some(e) = iter(b).skip(1).find(|e| !cmd::generic(e.key) && !l.iter().any(|x| x.as_bytes() == e.key)) {
                return err(40415, format!("BSON field '{}.{}' is an unknown field.", self.cx.name, String::from_utf8_lossy(e.key)));
            }
        }
        let body = doc(|o| {
            copy(o, b, &["lsid", "txnNumber", "$readPreference"]);
            guard::put_user(self.cx, o);
            put_common(o, self.cx.db);
        });
        let set = self.m.config()?;
        let end = Instant::now() + mesh::PATIENCE;
        let d = loop {
            // sent again only if it never left
            match set.primary(end).and_then(|h| set.send(&h, &body, &[])) {
                Ok(s) => break s.answer(LONG).and_then(mesh::good)?,
                Err(e) if mesh::lost(e.code) && Instant::now() < end => std::thread::sleep(Duration::from_millis(30)),
                Err(e) => return Err(e),
            }
        };
        if self.cx.srv.auth && to_config(self.cx.name) {
            guard::learn(self.cx.srv)?;
        }
        // the router has seen what it changed
        if let Some(n) = self.cx.arg.as_str() {
            self.m.forget(n);
            let pre = format!("{n}.");
            self.m.routes.write().unwrap().retain(|k, _| !k.starts_with(&pre));
        }
        pass_on(&d, o);
        Ok(())
    }
    /// Has the config servers do something that a client's command comes down to.
    fn config(&self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let d = doc(|o| {
            f(o);
            put_majority(o);
            o.str("$db", "admin");
        });
        let set = self.m.config()?;
        let end = Instant::now() + mesh::PATIENCE;
        set.send(&set.primary(end)?, &d, &[])?.answer(LONG).and_then(mesh::good)
    }
    /// Sends the command to one shard that has the collection.
    fn at_seat(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = match self.cx.arg.as_str() {
            Some(n) if self.cx.name == "dataSize" => n.to_string(),
            _ => self.cx.ns()?,
        };
        let name = self.cx.name;
        if name == "listIndexes" {
            return self.list_indexes(&ns, o);
        }
        let d = repeat(self.m, &[&ns], name != "convertToCapped", || {
            let r = self.route(&ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("Database {} doesn't exist", self.cx.db));
            }
            if r.sharded().is_some() && name.contains("apped") {
                return err(20, "can't convert a sharded collection to a capped one");
            }
            let at = r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]);
            self.one(at, self.body(&r, &[], |_| ()), true)
        })?;
        if get(&d, b"cursor").is_some_and(|c| c.t == DOC && opt_int(c.v, "id", 0) != 0) {
            // all of it at once is easier than a cursor there
            return err(1, "the list is too long for one batch");
        }
        pass_on(&d, o);
        Ok(())
    }
    /// The list may come in several batches, so it is a cursor here over one there.
    fn list_indexes(&mut self, ns: &str, o: &mut Vec<u8>) -> Res<()> {
        let g = repeat(self.m, &[ns], true, || {
            let r = self.route(ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("ns does not exist: {ns}"));
            }
            let at = r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]);
            open(self.m, &[(at, self.body(&r, &[], |_| ()))], vec![], 0, 0, false)
        })?;
        let n = get(opt_doc(self.cx.body, "cursor"), b"batchSize").and_then(|e| e.as_i64()).map_or(usize::MAX, |n| n.max(0) as usize);
        cmd::open_cursor(self.cx, Kind::Far(Box::new(g), None, M::True), ns.to_string(), n, false, false, o)
    }
    fn create(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let d = repeat(self.m, &[&ns], true, || {
            let r = self.made(&ns)?;
            self.one(r.table.as_ref().map_or(r.seat(), |t| t.owners()[0]), self.body(&r, &[], |_| ()), false)
        })?;
        pass_on(&d, o);
        Ok(())
    }
    fn drop(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let d = repeat(self.m, &[&ns], false, || {
            let r = self.route(&ns)?;
            if r.home.is_none() {
                return Ok(EMPTY.to_vec());
            }
            if r.table.is_some() {
                self.config(|o| o.str("_drop", &ns))?;
                self.m.forget(&ns);
                return Ok(EMPTY.to_vec());
            }
            self.one(r.seat(), self.body(&r, &[], |_| ()), false)
        })?;
        pass_on(&d, o);
        Ok(())
    }
    fn drop_database(&mut self, o: &mut Vec<u8>) -> Res<()> {
        self.cx.fields(&[(self.cx.name, "n!")])?;
        if matches!(self.cx.db, "admin" | "config") {
            return err(20, format!("Cannot drop '{}' database", self.cx.db));
        }
        let db = self.cx.db.to_string();
        self.config(|o| o.str("_dropDatabase", &db))?;
        let pre = format!("{db}.");
        self.m.routes.write().unwrap().retain(|k, _| *k != db && !k.starts_with(&pre));
        let _ = o;
        Ok(())
    }
    fn rename(&mut self, _: &mut Vec<u8>) -> Res<()> {
        self.cx.fields(&[(self.cx.name, "s!"), ("to", "s!")])?;
        let (from, to) = (self.cx.arg.as_str().unwrap_or("").to_string(), opt_str(self.cx.body, "to").unwrap_or("").to_string());
        let replace = opt_bool(self.cx.body, "dropTarget", false);
        if let Some((db, _)) = to.split_once('.')
            && db != from.split('.').next().unwrap()
        {
            have_db(self.m, &to)?;
        }
        self.config(|o| {
            o.str("_rename", &from);
            o.str("to", &to);
            o.bool("dropTarget", replace);
        })?;
        self.m.forget(&from);
        self.m.forget(&to);
        Ok(())
    }
    /// Sends the command to every shard that has the collection. `raw`: and shows what each of them said. `check`: what a sharded
    /// collection does not allow, looked at again whenever this router learns anew where the collection is.
    fn everywhere(&mut self, o: &mut Vec<u8>, whole: bool, check: impl Fn(&Self, &Route, &Table) -> Res<()>) -> Res<()> {
        let ns = self.cx.ns()?;
        let makes = self.cx.name == "createIndexes";
        let d = repeat(self.m, &[&ns], true, || {
            let r = if makes { self.made(&ns)? } else { self.route(&ns)? };
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("ns does not exist: {ns}"));
            }
            if let Some(t) = r.sharded() {
                check(self, &r, t)?;
            }
            if r.table.is_none() {
                return Ok(vec![(r.seat().to_string(), self.one(r.seat(), self.body(&r, &[], |_| ()), false)?)]);
            }
            // also those that have no chunk of it now, but may get one that is on its way
            let body = self.body(&r, &[], |o| o.bool("_there", true));
            let shards = self.m.shards();
            let to: Vec<_> = shards.iter().map(|s| (&s[..], body.clone())).collect();
            let (mut all, mut without) = (vec![], vec![]);
            for (s, d) in shards.iter().zip(self.all(&to, false)) {
                match d.and_then(mesh::good) {
                    Err(e) if e.code == NS_NOT_FOUND && !r.table.as_ref().unwrap().owners().contains(&&s[..]) => without.push(&s[..]),
                    d => all.push((s.clone(), d?)),
                }
            }
            // The first chunk may have been on its way to one of those: moving::make() has made the collection there since then, perhaps
            // with the indexes from before this change. Whoever begins to only now finds the change on the others.
            let to: Vec<_> = without.iter().map(|s| (*s, body.clone())).collect();
            for (s, d) in without.iter().zip(self.all(&to, false)) {
                match d.and_then(mesh::good) {
                    Err(e) if matches!(e.code, NS_NOT_FOUND | 27) => {} // no such index: the change was there before it
                    d => all.push((s.to_string(), d?)),
                }
            }
            Ok(all)
        })?;
        if d.len() == 1 && self.route(&ns)?.table.is_none() {
            pass_on(&d[0].1, o);
            return Ok(());
        }
        if whole && let Some((_, d)) = d.first() {
            pass_on(d, o);
            if let Some(q) = get(d, b"commitQuorum") {
                o.el(&q);
            }
        }
        let x = o.begin_el(DOC, b"raw");
        for (s, d) in &d {
            let at = self.m.set(s)?.at();
            let y = o.begin_el(DOC, at.as_bytes());
            pass_on(d, o);
            o.f64("ok", 1.0);
            o.end(y);
        }
        o.end(x);
        Ok(())
    }
    fn create_indexes(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        have_db(self.m, &ns)?;
        self.everywhere(o, true, |me, _, t| {
            let (docs, _) = me.cx.docs("indexes")?;
            for s in docs {
                let k = opt_doc(s, "key");
                if (opt_bool(s, "unique", false) || opt_bool(s, "prepareUnique", false)) && !cluster::prefixes(&t.key.doc, k) {
                    let j = |d: &[u8]| expr::json(&El { t: DOC, key: b"", v: d });
                    return err(67, format!("cannot create index with 'unique' or 'prepareUnique' option over {} with shard key pattern {}", j(k), j(&t.key.doc)));
                }
            }
            Ok(())
        })
    }
    fn drop_indexes(&mut self, o: &mut Vec<u8>) -> Res<()> {
        self.everywhere(o, false, |me, r, t| {
            let bare = doc(|o| {
                o.str("listIndexes", me.cx.arg.as_str().unwrap_or(""));
                r.stamp(o);
                put_common(o, me.cx.db);
            });
            // to take a failure for an empty list would let anything pass
            let list = match me.one(t.owners()[0], bare, false) {
                Err(e) if e.code == NS_NOT_FOUND => vec![],
                r => r?,
            };
            let all: Vec<Vec<u8>> = get(opt_doc(&list, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()).map(|e| e.v.to_vec()).collect();
            let which = get(me.cx.body, b"index").unwrap_or(El::MISSING);
            let named = |i: &[u8], e: &El| match e.t {
                DOC => opt_doc(i, "key") == e.v,
                _ => opt_str(i, "name") == e.as_str(),
            };
            let goes = |i: &[u8]| opt_str(i, "name") != Some("_id_") && (named(i, &which) || which.t == ARRAY && which.items().any(|e| named(i, &e)));
            let serves = |i: &&Vec<u8>| cluster::serves(i, &t.key.doc);
            let only_id = iter(&t.key.doc).count() == 1 && get(&t.key.doc, b"_id").is_some_and(|e| e.t != STR);
            if which.as_str() != Some("*") && !only_id && all.iter().filter(serves).any(|i| goes(i)) && !all.iter().filter(serves).any(|i| !goes(i)) {
                return err(370, "Cannot drop the only compatible index for this collection's shard key");
            }
            Ok(())
        })
    }
    fn list_collections(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let db = self.cx.db.to_string();
        let r = self.route(&db)?;
        if r.home.is_none() {
            return cmd::open_cursor(self.cx, Kind::List(vec![], 0), format!("{db}.$cmd.listCollections"), 0, true, false, o);
        }
        let own = self.cx.srv.auth && crate::admin::sees_own(self.cx)?;
        let mut g = repeat(self.m, &[&db], true, || {
            let r = self.route(&db)?;
            open(self.m, &[(r.seat(), self.body(&r, &[], |_| ()))], vec![], 0, 0, false)
        })?;
        let n = get(opt_doc(self.cx.body, "cursor"), b"batchSize").and_then(|e| e.as_i64()).map_or(usize::MAX, |n| n.max(0) as usize);
        let kind = if own {
            let mut v = vec![];
            g.each(usize::MAX, None, &mut |d| {
                if rights::any_on(&self.cx.sess.privs, &rights::On::Ns(&db, opt_str(d, "name").unwrap_or(""))) {
                    v.push(d.to_vec());
                }
                Ok(true)
            })?;
            Kind::List(v, 0)
        } else {
            Kind::Far(Box::new(g), None, M::True)
        };
        cmd::open_cursor(self.cx, kind, format!("{db}.$cmd.listCollections"), n, false, false, o)
    }
    fn list_databases(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        let asked = get(b, b"authorizedDatabases").filter(|e| e.t != NULL).map(|e| e.truthy());
        let may = self.cx.may(&rights::On::Cluster, "listDatabases");
        if asked == Some(false) && !may {
            return err(UNAUTHORIZED, "Insufficient permissions to list all databases");
        }
        let everything = !self.cx.srv.auth || may && asked != Some(true);
        // every shard knows some; the filter is for the whole
        let ask = doc(|o| {
            o.i32("listDatabases", 1);
            put_common(o, "admin");
        });
        self.route("config")?;
        let mut shards = self.m.shards();
        shards.push("config".into());
        let to: Vec<_> = shards.iter().map(|s| (&s[..], ask.clone())).collect();
        let mut all: std::collections::BTreeMap<String, (i64, bool, Vec<u8>)> = Default::default();
        for (s, d) in shards.iter().zip(repeat(self.m, &[], true, || self.all_good(&to, true))?) {
            for e in get(&d, b"databases").iter().flat_map(|a| a.items()) {
                let n = opt_str(e.v, "name").unwrap_or("");
                if n == "local" || matches!(n, "admin" | "config") != (s == "config") {
                    continue;
                }
                let x = all.entry(n.into()).or_insert((0, true, vec![]));
                x.0 += opt_int(e.v, "sizeOnDisk", 0);
                x.1 &= opt_bool(e.v, "empty", false);
                x.2.i64(s, opt_int(e.v, "sizeOnDisk", 0));
            }
        }
        let f = crate::query::parse(opt_doc(b, "filter"))?;
        let names = opt_bool(b, "nameOnly", false);
        let mut total = 0;
        let a = o.begin_el(ARRAY, b"databases");
        let mut i = 0;
        for (n, (size, empty, per)) in &all {
            let d = doc(|o| {
                o.str("name", n);
                if !names {
                    o.i64("sizeOnDisk", *size);
                    o.bool("empty", *empty);
                    let s = o.begin_el(DOC, b"shards");
                    o.extend_from_slice(per);
                    o.end(s);
                }
            });
            if f.matches(&d) && (everything || rights::any_in(&self.cx.sess.privs, n)) {
                o.raw(DOC, &idx(i), &d);
                total += size;
                i += 1;
            }
        }
        o.end(a);
        if !names {
            o.i64("totalSize", total);
            o.i64("totalSizeMb", total >> 20);
        }
        Ok(())
    }
    fn coll_stats(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let (r, all) = self.of_owners(&ns)?;
        o.bool("sharded", r.sharded().is_some());
        if all.len() == 1 {
            pass_on(&all[0].1, o);
        } else {
            o.str("ns", &ns);
            for k in ["count", "size", "storageSize", "totalIndexSize", "totalSize", "freeStorageSize", "numOrphanDocs"] {
                o.int(k, all.iter().map(|d| opt_int(&d.1, k, 0)).sum());
            }
            let (n, size) = (all.iter().map(|d| opt_int(&d.1, "count", 0)).sum::<i64>(), all.iter().map(|d| opt_int(&d.1, "size", 0)).sum::<i64>());
            o.int("avgObjSize", if n > 0 { size / n } else { 0 });
            o.int("nindexes", all.iter().map(|d| opt_int(&d.1, "nindexes", 0)).max().unwrap_or(0));
        }
        if let Some(t) = r.sharded() {
            o.int("nchunks", t.chunks.len() as i64);
        }
        let s = o.begin_el(DOC, b"shards");
        for (n, d) in &all {
            let x = o.begin_el(DOC, n.as_bytes());
            pass_on(d, o);
            o.end(x);
        }
        o.end(s);
        Ok(())
    }
    /// What each shard that has a part of a collection answers to the command.
    fn of_owners(&self, ns: &str) -> Res<(Arc<Route>, Vec<(String, Vec<u8>)>)> {
        repeat(self.m, &[ns], true, || {
            let r = self.route(ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("Database [{}] not found.", self.cx.db));
            }
            let to: Vec<&str> = r.table.as_ref().map_or_else(|| vec![r.seat()], |t| t.owners());
            let body = self.body(&r, &[], |_| ());
            let all = self.all_good(&to.iter().map(|s| (*s, body.clone())).collect::<Vec<_>>(), true)?;
            Ok((r.clone(), to.iter().map(|s| s.to_string()).zip(all).collect()))
        })
    }
    fn validate(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let (_, all) = self.of_owners(&ns)?;
        o.bool("valid", all.iter().all(|d| opt_bool(&d.1, "valid", false)));
        let s = o.begin_el(DOC, b"raw");
        for (n, d) in &all {
            let x = o.begin_el(DOC, self.m.set(n)?.at().as_bytes());
            pass_on(d, o);
            o.end(x);
        }
        o.end(s);
        Ok(())
    }
    fn db_stats(&mut self, o: &mut Vec<u8>) -> Res<()> {
        self.route(self.cx.db)?;
        let shards = self.m.shards();
        let body = doc(|o| {
            copy(o, self.cx.body, &[]);
            put_common(o, self.cx.db);
        });
        let all = repeat(self.m, &[], true, || self.all_good(&shards.iter().map(|s| (&s[..], body.clone())).collect::<Vec<_>>(), true))?;
        let r = o.begin_el(DOC, b"raw");
        for (n, d) in shards.iter().zip(&all) {
            let x = o.begin_el(DOC, self.m.set(n)?.at().as_bytes());
            pass_on(d, o);
            o.end(x);
        }
        o.end(r);
        o.str("db", self.cx.db);
        for k in [
            "collections",
            "views",
            "objects",
            "avgObjSize",
            "dataSize",
            "storageSize",
            "totalFreeStorageSize",
            "indexes",
            "indexSize",
            "indexFreeStorageSize",
            "indexTotalSize",
            "totalSize",
            "scaleFactor",
            "fsUsedSize",
            "fsTotalSize",
        ] {
            if all.iter().any(|d| get(d, k.as_bytes()).is_some()) {
                let sum: f64 = all.iter().map(|d| get(d, k.as_bytes()).map_or(0.0, |e| e.as_f64())).sum();
                let n: f64 = all.iter().map(|d| get(d, b"objects").map_or(0.0, |e| e.as_f64())).sum();
                let size: f64 = all.iter().map(|d| get(d, b"dataSize").map_or(0.0, |e| e.as_f64())).sum();
                match k {
                    "avgObjSize" => o.f64(k, if n > 0.0 { size / n } else { 0.0 }),
                    "scaleFactor" => o.int(k, opt_int(&all[0], k, 1)),
                    _ => o.f64(k, sum),
                }
            }
        }
        Ok(())
    }
    fn version(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.arg.as_str().unwrap_or("").to_string();
        self.m.forget(&ns);
        let r = self.route(&ns)?;
        let Some(t) = &r.table else { return err(118, format!("Collection {ns} is not sharded.")) };
        o.raw(TS, b"version", &t.chunks.iter().map(|c| c.at).max().unwrap_or(0).to_le_bytes());
        o.raw(OID, b"versionEpoch", &t.epoch);
        Ok(())
    }
    fn explain(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let b = self.cx.body;
        let inner = if self.cx.name == "aggregate" { b.to_vec() } else { opt_doc(b, "explain").to_vec() };
        let Some(first) = iter(&inner).next() else { return bad("explain needs a command") };
        let ns = format!("{}.{}", self.cx.db, first.as_str().unwrap_or(""));
        let how = ["updates", "deletes"].iter().find_map(|k| get(&inner, k.as_bytes())).and_then(|a| a.items().next()).map_or(inner.clone(), |s| s.v.to_vec());
        let q = ["filter", "query"].iter().find_map(|k| get(&inner, k.as_bytes())).filter(|e| e.t == DOC).map(|e| e.v.to_vec());
        let q = q.or_else(|| ["updates", "deletes"].iter().find_map(|k| get(&inner, k.as_bytes())).and_then(|a| a.items().next()).map(|s| opt_doc(s.v, "q").to_vec()));
        let q = q.or_else(|| get(&inner, b"pipeline").and_then(|a| a.items().next()).and_then(|s| get(s.v, b"$match")).filter(|e| e.t == DOC).map(|e| e.v.to_vec()));
        let (names, all) = repeat(self.m, &[&ns], true, || {
            let r = self.route(&ns)?;
            if r.home.is_none() {
                return err(NS_NOT_FOUND, format!("Database {} does not exist", self.cx.db));
            }
            self.collate(&how, &r)?;
            let m = crate::query::parse_filter(q.as_deref().unwrap_or(EMPTY))?;
            let to: Vec<String> = r.sharded().map_or_else(|| vec![r.seat().to_string()], |t| t.aim(&m).iter().map(|s| s.to_string()).collect());
            let body = self.body(&r, &[], |_| ());
            let all = self.all_good(&to.iter().map(|s| (&s[..], body.clone())).collect::<Vec<_>>(), true)?;
            Ok((to, all))
        })?;
        if first.key == b"aggregate" && all.len() > 1 {
            let s = o.begin_el(DOC, b"shards");
            for (n, d) in names.iter().zip(&all) {
                let x = o.begin_el(DOC, n.as_bytes());
                pass_on(d, o);
                o.end(x);
            }
            o.end(s);
            return Ok(());
        }
        let put = |o: &mut Vec<u8>, k: &str, part: &str| {
            let a = o.begin_el(ARRAY, k.as_bytes());
            for (i, (n, d)) in names.iter().zip(&all).enumerate() {
                let x = o.begin_el(DOC, &idx(i));
                o.str("shardName", n);
                iter(opt_doc(d, part)).for_each(|e| o.el(&e));
                o.end(x);
            }
            o.end(a);
        };
        let stage = if all.len() == 1 { "SINGLE_SHARD" } else { "SHARD_MERGE" };
        let p = o.begin_el(DOC, b"queryPlanner");
        o.i32("mongosPlannerVersion", 1);
        let w = o.begin_el(DOC, b"winningPlan");
        o.str("stage", stage);
        put(o, "shards", "queryPlanner");
        o.end(w);
        o.end(p);
        if get(&all[0], b"executionStats").is_some() {
            let e = o.begin_el(DOC, b"executionStats");
            for k in ["nReturned", "executionTimeMillis", "totalKeysExamined", "totalDocsExamined"] {
                let v = all.iter().map(|d| opt_int(opt_doc(d, "executionStats"), k, 0));
                o.int(k, if k == "executionTimeMillis" { v.max().unwrap_or(0) } else { v.sum() });
            }
            let x = o.begin_el(DOC, b"executionStages");
            o.str("stage", stage);
            put(o, "shards", "executionStats");
            o.end(x);
            o.end(e);
        }
        for k in ["serverInfo", "serverParameters", "command"] {
            if let Some(e) = get(&all[0], k.as_bytes()) {
                o.el(&e);
            }
        }
        Ok(())
    }
}
/// Commands that only a router knows.
pub fn spec(name: &str) -> Option<crate::cmd::Spec> {
    use crate::cmd::{Need, Spec};
    fn never(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
        err(59, format!("no such command: '{}'", cx.name))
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

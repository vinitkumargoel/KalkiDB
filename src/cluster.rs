//! The config servers' side of a sharded cluster: which shards there are, where databases and collections live, and every
//! change to that. Their primary alone makes changes, one at a time for each namespace, in the same steps: it notes the change,
//! tells the shards that have the data, has the data copied while writes go on, has writes and then reads held back, and
//! commits. Who takes over after a failure undoes a change that was not committed simply by asking (see `routing`).
use crate::agg;
use crate::bson::*;
use crate::cmd::{Cx, Need, Server, Spec};
use crate::err::*;
use crate::expr::json;
use crate::mesh::{self, Mesh, Part, Set};
use crate::moving;
use crate::mvcc::CONFLICT;
use crate::oplog::{self, doc};
use crate::query;
use crate::route::{Key, Route, STALE, Table};
use crate::shard::{self, put_majority};
use crate::{state, work};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(3600);
const SHORT: Duration = Duration::from_secs(20);

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    if mesh::part() != Part::Config {
        return Option::None;
    }
    Some(match name {
        "_users" => Spec(crate::guard::users_of, Cluster("internal"), false),
        "_pace" => Spec(crate::follow::pace, Cluster("internal"), false),
        "_routing" => Spec(routing, Cluster("internal"), false),
        "_createDatabase" => Spec(create_database, Cluster("internal"), true),
        "_drop" => Spec(drop_collection, Cluster("internal"), true),
        "_dropDatabase" => Spec(drop_database, Cluster("internal"), true),
        "_rename" => Spec(rename, Cluster("internal"), true),
        "addShard" => Spec(add_shard, Cluster("addShard"), true),
        "removeShard" => Spec(remove_shard, Cluster("removeShard"), true),
        "listShards" => Spec(list_shards, Cluster("listShards"), true),
        "getShardMap" => Spec(shard_map, Cluster("getShardMap"), true),
        "enableSharding" => Spec(enable_sharding, Of("enableSharding"), true),
        "shardCollection" => Spec(shard_collection, Of("enableSharding"), true),
        "refineCollectionShardKey" => Spec(refine, Of("refineCollectionShardKey"), true),
        "split" => Spec(split, Of("splitChunk"), true),
        "mergeChunks" => Spec(merge, Of("splitChunk"), true),
        "moveChunk" | "moveRange" => Spec(move_chunk, Of("moveChunk"), true),
        "movePrimary" => Spec(move_primary, Of("moveChunk"), true),
        "reshardCollection" => Spec(reshard, Of("reshardCollection"), true),
        "unshardCollection" => Spec(unshard, Of("unshardCollection"), true),
        "moveCollection" => Spec(move_collection, Of("moveCollection"), true),
        "addShardToZone" => Spec(add_zone, Cluster("enableSharding"), true),
        "removeShardFromZone" => Spec(remove_zone, Cluster("enableSharding"), true),
        "updateZoneKeyRange" => Spec(zone_range, Cluster("enableSharding"), true),
        "balancerStart" | "balancerStop" => Spec(crate::balance::switch, Cluster("enableSharding"), true),
        "configureCollectionBalancing" => Spec(crate::balance::configure, Of("enableSharding"), true),
        "checkMetadataConsistency" => Spec(check, Cluster("checkMetadataConsistency"), true),
        "clearJumboFlag" => Spec(crate::balance::clear_flag, Of("clearJumboFlag"), true),
        "mergeAllChunksOnShard" => Spec(crate::balance::merge_all, Of("splitChunk"), true),
        "balancerStatus" => Spec(crate::balance::status, Cluster("enableSharding"), true),
        "balancerCollectionStatus" => Spec(crate::balance::compliant, Of("enableSharding"), true),
        _ => return Option::None,
    })
}
/// What the commands take besides their first field. The router checks the same.
pub fn options(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "addShard" => &["name", "maxSize"],
        "removeShard" | "listShards" | "getShardMap" | "balancerCollectionStatus" | "balancerStatus" | "flushRouterConfig" | "isdbgrid" | "netstat" => &[],
        "enableSharding" => &["primaryShard"],
        "shardCollection" => &["key", "unique", "numInitialChunks", "presplitHashedZones", "collation", "timeseries", "implicitlyCreateIndex", "enforceUniquenessCheck", "dataShard", "unsplittable"],
        "refineCollectionShardKey" => &["key", "enforceUniquenessCheck"],
        "split" => &["find", "bounds", "middle"],
        "mergeChunks" => &["bounds"],
        "moveChunk" => &["find", "bounds", "to", "forceJumbo", "secondaryThrottle", "_secondaryThrottle", "waitForDelete", "_waitForDelete", "maxChunkSizeBytes"],
        "moveRange" => &["min", "max", "toShard", "forceJumbo", "secondaryThrottle", "waitForDelete"],
        "movePrimary" => &["to"],
        "reshardCollection" => {
            &["key", "unique", "numInitialChunks", "zones", "collation", "forceRedistribution", "presetReshardedChunks", "reshardingUUID", "shardDistribution", "relaxed", "demoMode", "implicitlyCreateIndex"]
        }
        "unshardCollection" | "moveCollection" => &["toShard"],
        "addShardToZone" | "removeShardFromZone" => &["zone"],
        "configureCollectionBalancing" => &["chunkSize", "defragmentCollection", "enableAutoMerger", "enableBalancing"],
        "checkMetadataConsistency" => &["cursor", "checkIndexes"],
        "clearJumboFlag" => &["find", "bounds", "middle"],
        "mergeAllChunksOnShard" => &["shard", "maxNumberOfChunksToMerge", "maxTimeProcessingChunksMS"],
        "updateZoneKeyRange" => &["min", "max", "zone"],
        "balancerStart" | "balancerStop" => &["maxTimeMS"],
        _ => return None,
    })
}
/// Commands about the cluster that a router hands on to the config servers.
pub fn theirs(name: &str) -> bool {
    options(name).is_some() && !matches!(name, "flushRouterConfig" | "isdbgrid" | "netstat")
}

// ---- one change at a time ----

/// What is held, and by how many that share it. 0: by one alone.
static BUSY: Mutex<Option<HashMap<String, usize>>> = Mutex::new(None);
static IDLE: Condvar = Condvar::new();
/// The right to change a namespace.
pub struct Hold(String);
impl Hold {
    /// What was decided about the namespace before has been carried out by then: until that, a shard may have the old
    /// collection under the name, and a copy of that would lose what the others have.
    pub fn new(ns: &str) -> Res<Hold> {
        let one = Hold::get(ns, false)?;
        finish(|d| waits_for(d, ns) || !ns.contains('.') && opt_str(d, "ns").is_some_and(|n| n.split('.').next() == Some(ns)))?;
        Ok(one)
    }
    /// Keeps a database where it is while one of its collections changes. Others may do the same. Comes before the hold on
    /// the collection.
    pub fn share(ns: &str) -> Res<Hold> {
        let db = ns.split('.').next().unwrap();
        let one = Hold::get(db, true)?;
        finish(|d| waits_for(d, db))?;
        Ok(one)
    }
    fn get(ns: &str, share: bool) -> Res<Hold> {
        let mut b = BUSY.lock().unwrap();
        loop {
            let all = b.get_or_insert_default();
            match all.get_mut(ns) {
                None => _ = all.insert(ns.into(), share as usize),
                Some(n) if share && *n > 0 => *n += 1,
                Some(_) => {
                    drop(IDLE.wait_timeout(b, Duration::from_millis(50)).unwrap());
                    work::look()?;
                    b = BUSY.lock().unwrap();
                    continue;
                }
            }
            return Ok(Hold(ns.into()));
        }
    }
}
impl Drop for Hold {
    fn drop(&mut self) {
        let mut b = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        let all = b.get_or_insert_default();
        match all.get_mut(&self.0) {
            Some(n) if *n > 1 => *n -= 1,
            _ => _ = all.remove(&self.0),
        }
        drop(b);
        IDLE.notify_all();
    }
}

fn waits_for(d: &[u8], ns: &str) -> bool {
    get(d, b"wait").iter().flat_map(|a| a.items()).any(|e| e.as_str() == Some(ns))
}
/// Carries out what has been decided, as far as it is still to be done.
fn finish(which: impl Fn(&[u8]) -> bool) -> Res<()> {
    let srv = mesh::srv().unwrap();
    for d in rows(srv, "ddl", EMPTY)?.iter().filter(|d| which(d)) {
        carry_out(&Boss::new(srv)?, d)?;
    }
    Ok(())
}

/// A write to one of the collections about the cluster.
pub struct Edit(&'static str, bool, Vec<u8>);
pub fn set(coll: &'static str, q: &[u8], u: &[u8]) -> Edit {
    Edit(
        coll,
        false,
        doc(|o| {
            o.doc("q", q);
            o.doc("u", u);
            o.bool("upsert", true);
        }),
    )
}
/// Changes all that match.
pub fn alter(coll: &'static str, q: &[u8], u: &[u8]) -> Edit {
    Edit(
        coll,
        false,
        doc(|o| {
            o.doc("q", q);
            o.doc("u", u);
            o.bool("multi", true);
        }),
    )
}
fn unset(coll: &'static str, q: &[u8]) -> Edit {
    Edit(
        coll,
        true,
        doc(|o| {
            o.doc("q", q);
            o.i32("limit", 0);
        }),
    )
}
pub fn with_id(id: &str) -> Vec<u8> {
    doc(|o| o.str("_id", id))
}
fn of_uuid(u: &[u8]) -> Vec<u8> {
    doc(|o| o.raw(BIN, b"uuid", u))
}
fn new_uuid() -> Vec<u8> {
    let mut u: [u8; 16] = random_bytes();
    u[6] = u[6] & 0x0F | 0x40;
    u[8] = u[8] & 0x3F | 0x80;
    [&[16, 0, 0, 0, 4][..], &u].concat()
}
fn name_of(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
/// A cluster time that nobody has had yet: whatever began before this is told apart from what comes after it.
fn now_ts(srv: &Server) -> u64 {
    srv.db.log.tick().max(1 << 32)
}

/// The primary of the config servers at work.
pub struct Boss<'a> {
    srv: &'a Server,
    m: &'a Mesh,
    own: Arc<Set>,
}
impl<'a> Boss<'a> {
    pub fn new(srv: &'a Server) -> Res<Boss<'a>> {
        if !srv.db.log.can_write() {
            return err(NOT_PRIMARY, "not primary");
        }
        let b = Boss { srv, m: srv.mesh.as_ref().unwrap(), own: shard::own_set(srv)? };
        b.m.learn(&b.shards()?)?;
        Ok(b)
    }
    fn run(&self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let d = doc(|o| {
            f(o);
            put_majority(o);
            o.str("$db", "config");
        });
        self.own.ask(&d, SHORT).and_then(|d| shard::no_write_error(d.clone()).map(|_| d))
    }
    pub fn write(&self, w: &Edit) -> Res<i64> {
        self.run(|o| w.put(o)).map(|d| opt_int(&d, "n", 0))
    }
    pub fn rows(&self, coll: &str, filter: &[u8]) -> Res<Vec<Vec<u8>>> {
        rows(self.srv, coll, filter)
    }
    pub fn one(&self, coll: &str, id: &str) -> Res<Option<Vec<u8>>> {
        state::one(&self.srv.db, &format!("config.{coll}"), id)
    }
    fn shards(&self) -> Res<Vec<(String, String)>> {
        Ok(self.rows("shards", EMPTY)?.iter().map(|d| (opt_str(d, "_id").unwrap_or("").to_string(), opt_str(d, "host").unwrap_or("").to_string())).collect())
    }
    pub fn route(&self, ns: &str) -> Res<Route> {
        Route::read(ns, &doc(|o| put_routing(self.srv, ns, o).unwrap_or(())))
    }
    pub fn sharded(&self, ns: &str) -> Res<Table> {
        self.route(ns)?.table.filter(|t| !t.whole).map_or_else(|| err(118, format!("Command not supported on unsharded collection {ns}")), Ok)
    }
    /// Asks a shard's primary.
    pub fn ask(&self, id: &str, body: &[u8], most: Duration) -> Res<Vec<u8>> {
        self.m.set(id)?.ask(body, most)
    }
    /// Notes a change and tells the shards that have the data.
    fn begin(&'a self, ns: &str, from: Vec<String>) -> Res<Op<'a>> {
        let id = name_of(&random_bytes::<12>());
        let d = doc(|o| {
            o.str("_id", ns);
            o.str("id", &id);
            o.i64("term", self.srv.repl.as_ref().map_or(0, |r| r.term()));
            o.raw(ARRAY, b"from", &V::array(from.iter().map(|s| V::str(s))).b);
            o.bool("ok", true);
        });
        self.write(&set("pending", &with_id(ns), &d))?;
        let op = Op { boss: self, id, ns: ns.into(), from, committed: false };
        let told = op.tell(|o| o.bool("tell", true))?;
        // a question from a later primary than the one that was told ends the change
        let terms: Vec<(String, i64)> = op.from.iter().zip(&told).map(|(s, d)| (crate::txn::hex(s.as_bytes()), opt_int(d, "term", 0))).collect();
        let still = doc(|o| {
            o.str("_id", ns);
            o.str("id", &op.id);
            o.bool("ok", true);
            for (s, t) in &terms {
                let x = o.begin_el(DOC, format!("seen.{s}").as_bytes());
                o.doc("$not", &doc(|o| o.i64("$gt", *t)));
                o.end(x);
            }
        });
        let n = self.write(&alter(
            "pending",
            &still,
            &doc(|o| {
                let x = o.begin_el(DOC, b"$set");
                terms.iter().for_each(|(s, t)| o.i64(&format!("told.{s}"), *t));
                o.end(x);
            }),
        ))?;
        if n != 1 && !terms.is_empty() {
            return err(117, format!("a shard that has {ns} got a new primary"));
        }
        Ok(op)
    }
    /// Carries out several writes as one, if `guard` still stands.
    fn commit(&self, guard: Option<(&str, &str)>, writes: &[Edit]) -> Res<()> {
        let mut n = 0;
        loop {
            // others may change the same collections of config, or be the first to make them
            match self.try_commit(guard, writes) {
                Err(e) if e.code == CONFLICT && n < 200 => std::thread::sleep(Duration::from_millis(5)),
                r => return r,
            }
            n += 1;
        }
    }
    fn try_commit(&self, guard: Option<(&str, &str)>, writes: &[Edit]) -> Res<()> {
        let (lsid, mut first) = (new_uuid(), true);
        let mut say = |f: &dyn Fn(&mut Vec<u8>), end: bool| {
            let d = doc(|o| {
                f(o);
                let s = o.begin_el(DOC, b"lsid");
                o.raw(BIN, b"id", &lsid);
                o.end(s);
                o.i64("txnNumber", 1);
                o.bool("autocommit", false);
                if std::mem::take(&mut first) {
                    o.bool("startTransaction", true);
                }
                if end {
                    put_majority(o);
                }
                o.str("$db", if end { "admin" } else { "config" });
            });
            self.own.ask(&d, SHORT).and_then(|d| shard::no_write_error(d.clone()).map(|_| d))
        };
        if let Some((ns, id)) = guard {
            let q = doc(|o| {
                o.str("_id", ns);
                o.str("id", id);
                o.bool("ok", true);
            });
            let d = say(&|o| unset("pending", &q).put(o), false)?;
            if opt_int(&d, "n", 0) != 1 {
                let _ = say(&|o| o.i32("abortTransaction", 1), true);
                return err(117, format!("the change of {ns} was ended by a shard that has a new primary"));
            }
        }
        for w in writes {
            if let Err(e) = say(&|o| w.put(o), false) {
                let _ = say(&|o| o.i32("abortTransaction", 1), true);
                return Err(e);
            }
        }
        say(&|o| o.i32("commitTransaction", 1), true).map(|_| ())
    }
}
impl Edit {
    fn put(&self, o: &mut Vec<u8>) {
        o.str(if self.1 { "delete" } else { "update" }, self.0);
        o.raw(ARRAY, if self.1 { b"deletes" } else { b"updates" }, &V::array([V::new(DOC, &self.2)]).b);
    }
}
fn rows(srv: &Server, coll: &str, filter: &[u8]) -> Res<Vec<Vec<u8>>> {
    state::rows(srv, &format!("config.{coll}"), vec![agg::Stage::Match(query::parse(filter)?)])
}

/// A change of a namespace that is going on.
struct Op<'a> {
    boss: &'a Boss<'a>,
    id: String,
    ns: String,
    from: Vec<String>,
    committed: bool,
}
impl Op<'_> {
    fn tell(&self, f: impl Fn(&mut Vec<u8>)) -> Res<Vec<Vec<u8>>> {
        let one = |s: &String| {
            let d = doc(|o| {
                o.str("_block", &self.ns);
                o.str("id", &self.id);
                f(o);
                o.str("$db", "admin");
            });
            self.boss.ask(s, &d, SHORT)
        };
        self.from.iter().map(one).collect()
    }
    /// Holds writes back. Gives the optime of each shard's last one. Has to be repeated while it is to last.
    fn stop_writes(&self) -> Res<Vec<u64>> {
        Ok(self.tell(|_| ())?.iter().map(|d| get(d, b"operationTime").map_or(1, |t| rd64(t.v))).collect())
    }
    /// Lets nobody read or write until the change is through. A time taken after this is later than any that somebody may be
    /// reading at where the data was.
    fn still(&self) -> Res<()> {
        self.stop_writes()?;
        self.tell(|o| o.bool("reads", true)).map(|_| ())
    }
    /// Commits, with nobody reading or writing meanwhile. `v`: the version that the shards which gave something away had last.
    fn commit(mut self, writes: &[Edit], v: Option<u64>) -> Res<()> {
        self.still()?;
        self.boss.commit(Some((&self.ns, &self.id)), writes)?;
        self.committed = true;
        self.end(v);
        Ok(())
    }
    fn end(&self, v: Option<u64>) {
        for s in &self.from {
            let d = doc(|o| {
                o.str("_unblock", &self.ns);
                o.str("id", &self.id);
                if let Some(v) = v {
                    o.i64("v", v as i64);
                    put_majority(o);
                }
                o.str("$db", "admin");
            });
            // should it not hear of it, it asks by itself after some seconds
            let _ = self.boss.ask(s, &d, Duration::from_secs(5));
        }
    }
    /// Has data copied and followed until it can change hands. Writes are held back at the end.
    /// `held`: writes are held back already, and stay so while this goes on.
    fn fetch(&self, all: &[Fetch], held: bool) -> Res<()> {
        let r = self.fetch_all(all, held);
        if r.is_err() {
            for t in all {
                let d = doc(|o| {
                    o.str("_taken", &t.id(self));
                    o.bool("stop", true);
                    o.str("$db", "admin");
                });
                let _ = self.boss.ask(&t.to, &d, Duration::from_secs(5));
            }
        }
        r
    }
    fn fetch_all(&self, all: &[Fetch], held: bool) -> Res<()> {
        let shards = self.boss.shards()?;
        for t in all {
            let d = doc(|o| {
                o.str("_take", &t.ns);
                o.str("id", &t.id(self));
                o.str("op", &self.id);
                o.str("from", &t.from);
                if let Some(n) = &t.into {
                    o.str("into", n);
                    // the others that this copy is put together from
                    o.raw(ARRAY, b"donors", &V::array(all.iter().filter(|x| x.to == t.to && x.into == t.into).map(|x| V::str(&x.from))).b);
                }
                o.raw(BIN, b"uuid", &t.uuid);
                o.doc("_range", &t.range);
                put_shards(o, &shards);
                o.str("$db", "admin");
            });
            self.boss.ask(&t.to, &d, SHORT)?;
        }
        let wait = |t: &Fetch, upto: u64, done: &str| -> Res<bool> {
            let d = doc(|o| {
                o.str("_taken", &t.id(self));
                if upto > 0 {
                    o.i64("upto", upto as i64);
                    put_majority(o);
                }
                o.i32("most", 500);
                o.str("$db", "admin");
            });
            Ok(opt_bool(&self.boss.ask(&t.to, &d, SHORT)?, done, false))
        };
        for t in all {
            while !wait(t, 0, "steady")? {
                if held {
                    self.stop_writes()?;
                }
                work::look()?;
            }
        }
        let last = self.stop_writes()?;
        let mut left: Vec<&Fetch> = all.iter().collect();
        let from = Instant::now();
        while !left.is_empty() {
            let mut rest = vec![];
            for t in left {
                let upto = self.from.iter().position(|s| *s == t.from).map_or(1, |i| last[i]);
                if !wait(t, upto, "done")? {
                    rest.push(t);
                }
            }
            left = rest;
            if !left.is_empty() {
                if from.elapsed() > Duration::from_secs(60) {
                    return err(TIMEOUT, "the last changes did not come over in time");
                }
                self.stop_writes()?;
                work::look()?;
            }
        }
        Ok(())
    }
    /// Has a shard remember that the documents of a range stop being its own with this change.
    fn mark(&self, at: &str, ns: &str, uuid: &[u8], min: &[u8], max: &[u8], now: bool) -> Res<String> {
        let id = format!("{}/{ns}", self.id);
        let d = doc(|o| {
            o.str("_id", &id);
            o.str("op", &self.id);
            o.str("nss", ns);
            o.raw(BIN, b"uuid", uuid);
            o.doc("min", min);
            o.doc("max", max);
            o.bool("pending", true);
            o.str("whenToClean", if now { "now" } else { "delayed" });
        });
        let s = self.boss.m.set(at)?;
        moving::put(&s, "config", shard::RANGES.split_once('.').unwrap().1, &d, true).map(|_| id)
    }
}
impl Drop for Op<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let q = doc(|o| {
                o.str("_id", &self.ns);
                o.str("id", &self.id);
            });
            let _ = self.boss.write(&unset("pending", &q));
            self.end(None);
        }
    }
}
/// Data that one shard fetches from another.
struct Fetch {
    ns: String,
    into: Option<String>,
    from: String,
    to: String,
    uuid: Vec<u8>,
    range: Vec<u8>,
}
impl Fetch {
    fn id(&self, op: &Op) -> String {
        format!("{}/{}{}", op.id, self.ns, if self.into.is_some() { format!("/{}", self.from) } else { String::new() })
    }
}
fn range(key: &[u8], all: &[(&[u8], &[u8])], own: bool) -> Vec<u8> {
    doc(|o| {
        o.doc("key", key);
        let a = o.begin_el(ARRAY, b"ranges");
        for (i, (min, max)) in all.iter().enumerate() {
            let x = o.begin_el(DOC, &idx(i));
            o.doc("min", min);
            o.doc("max", max);
            o.end(x);
        }
        o.end(a);
        o.bool("own", own);
    })
}
fn put_shards(o: &mut Vec<u8>, all: &[(String, String)]) {
    let a = o.begin_el(ARRAY, b"shards");
    for (i, (id, host)) in all.iter().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        o.str("_id", id);
        o.str("host", host);
        o.end(x);
    }
    o.end(a);
}

// ---- where things are ----

fn put_routing(srv: &Server, ns: &str, o: &mut Vec<u8>) -> Res<()> {
    let name = ns.split('.').next().unwrap();
    match name {
        // what the config servers keep for the cluster
        "config" | "admin" => {
            let d = o.begin_el(DOC, b"db");
            o.str("_id", name);
            o.str("primary", "config");
            o.end(d);
        }
        _ => {
            if let Some(d) = state::one(&srv.db, "config.databases", name)? {
                o.doc("db", &d);
            }
        }
    }
    let coll = || state::one(&srv.db, "config.collections", ns);
    let mut now = if ns.contains('.') { coll()? } else { None };
    while let Some(c) = now {
        let uuid = get(&c, b"uuid").map_or(vec![], |u| u.v.to_vec());
        let all = rows(srv, "chunks", &of_uuid(&uuid))?;
        now = coll()?;
        if now.as_ref() != Some(&c) {
            continue; // they may not belong together
        }
        o.doc("coll", &c);
        let a = o.begin_el(ARRAY, b"chunks");
        for (i, d) in all.iter().enumerate() {
            let x = o.begin_el(DOC, &idx(i));
            for k in ["min", "max", "shard", "lastmod", "onCurrentShardSince"] {
                if let Some(e) = get(d, k.as_bytes()) {
                    o.el(&e);
                }
            }
            // where it was before matters as long as someone may read what there was then
            if get(d, b"onCurrentShardSince").is_some_and(|t| rd64(t.v) >> 32 > (crate::exec::now_ms() / 1000 - 600) as u64)
                && let Some(h) = get(d, b"history").filter(|h| h.items().count() > 1)
            {
                o.el(&h);
            }
            o.end(x);
        }
        o.end(a);
        break;
    }
    Ok(())
}
/// Tells routers and shards where a namespace is. `by`: the primary of a shard asks, and ends with that a change of the
/// namespace that it had a part in but does not know of, because only an earlier primary was told.
fn routing(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    let srv = cx.srv;
    if !srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    if rows(srv, "ddl", &doc(|o| o.str("wait", ns)))?.first().is_some() {
        // what was decided about it has yet to be carried out
        if opt_bool(cx.body, "now", false) {
            return err(272, format!("{ns} is being changed, and that may have to wait for this very transaction"));
        }
        cx.run.heavy()?;
        let end = Instant::now() + SHORT;
        while rows(srv, "ddl", &doc(|o| o.str("wait", ns)))?.first().is_some() {
            if Instant::now() > end {
                return err(STALE, format!("{ns} is being changed"));
            }
            work::look()?;
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let pending = |n: &str| state::one(&srv.db, "config.pending", n);
    if let Some(by) = opt_str(cx.body, "by") {
        let known = opt_str(cx.body, "known");
        for n in [ns, ns.split('.').next().unwrap()] {
            let Some(p) = pending(n)? else { continue };
            let id = opt_str(&p, "id").unwrap_or("");
            let mine = get(&p, b"from").iter().flat_map(|a| a.items()).any(|s| s.as_str() == Some(by));
            if mine && known != Some(id) && opt_bool(&p, "ok", false) && n == ns {
                let (term, at) = (opt_int(cx.body, "term", 0), crate::txn::hex(by.as_bytes()));
                let told = get(opt_doc(&p, "told"), at.as_bytes()).and_then(|t| t.as_i64());
                // the primary that was told may have sent this question before that
                if !opt_bool(cx.body, "any", false) && told == Some(term) {
                    continue;
                }
                cx.run.heavy()?;
                let b = Boss::new(srv)?;
                b.write(&alter(
                    "pending",
                    &doc(|o| {
                        o.str("_id", n);
                        o.str("id", id);
                    }),
                    &doc(|o| match told {
                        // nobody has been told yet: whoever will be must not be one before this
                        None if !opt_bool(cx.body, "any", false) => {
                            let s = o.begin_el(DOC, b"$max");
                            o.i64(&format!("seen.{at}"), term);
                            o.end(s);
                        }
                        _ => {
                            let s = o.begin_el(DOC, b"$set");
                            o.bool("ok", false);
                            o.end(s);
                        }
                    }),
                ))?;
            }
        }
    }
    if opt_bool(cx.body, "sure", false) {
        // that this reaches a majority proves that no other primary has decided something else
        srv.db.log.put(crate::log::NOTE, 0, 0, &oplog::notice("who asks for a place has to know the newest"))?;
    }
    // looked for first: without a change going on, what follows is how that left things. The other way round the cleaning
    // of a shard would take an old place for the new one
    let term = srv.repl.as_ref().map_or(0, |r| r.term());
    for n in [ns, ns.split('.').next().unwrap()] {
        if let Some(p) = pending(n)?.filter(|p| opt_bool(p, "ok", false) && opt_int(p, "term", 0) == term) {
            o.str("pending", opt_str(&p, "id").unwrap_or(""));
            break;
        }
    }
    put_routing(srv, ns, o)?;
    let shards: Vec<_> = rows(srv, "shards", EMPTY)?.iter().map(|d| (opt_str(d, "_id").unwrap_or("").to_string(), opt_str(d, "host").unwrap_or("").to_string())).collect();
    put_shards(o, &shards);
    Ok(())
}
fn shard_doc(boss: &Boss, id: &str) -> Res<Vec<u8>> {
    boss.one("shards", id)?.map_or_else(|| err(70, format!("Shard {id} not found")), Ok)
}

// ---- shards ----

fn add_shard(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(at) = cx.arg.as_str() else { return err(TYPE, format!("BSON field 'addShard.addShard' is the wrong type '{}', expected type 'string'", type_name(cx.arg.t))) };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new("config.shards")?;
    let new = Set::new("", at)?;
    let id = opt_str(cx.body, "name").unwrap_or(&new.name).to_string();
    if id == "config" {
        return bad("use of shard replica set with name 'config' is not allowed");
    }
    let set1 = Arc::new(Set::new(&id, at)?);
    let hello = doc(|o| {
        o.i32("hello", 1);
        o.str("$db", "admin");
    });
    let most = work::left().unwrap_or(SHORT);
    let h = set1.ask(&hello, most).map_err(|e| Err { code: if e.code == 133 { work::look().err().map_or(133, |e| e.code) } else { e.code }, ..e })?;
    if let Some(h) = get(&h, b"hosts") {
        set1.merge(&format!("{}/{}", set1.name, h.items().filter_map(|e| e.as_str()).collect::<Vec<_>>().join(",")));
    }
    for (have, host) in boss.shards()? {
        if have == id || host.split('/').next() == Some(&set1.name) {
            if have == id && host.split('/').next() == Some(&set1.name) {
                o.str("shardAdded", &id);
                return Ok(());
            }
            return err(20, format!("a shard named {have} with the replica set {} exists already", host.split('/').next().unwrap_or("")));
        }
    }
    let list = set1.ask(
        &doc(|o| {
            o.i32("listDatabases", 1);
            o.bool("nameOnly", true);
            o.str("$db", "admin");
        }),
        SHORT,
    )?;
    let names: Vec<String> = get(&list, b"databases").iter().flat_map(|a| a.items()).filter_map(|e| opt_str(e.v, "name").map(str::to_string)).filter(|n| !matches!(&n[..], "admin" | "local" | "config")).collect();
    for n in &names {
        if let Some(d) = boss.one("databases", n)? {
            return err(20, format!("can't add shard '{at}' because a local database '{n}' exists in another {}", opt_str(&d, "primary").unwrap_or("")));
        }
    }
    let config = cx.srv.repl.as_ref().and_then(|r| r.config().map(|c| format!("{}/{}", r.name, c.members.iter().map(|m| m.host.clone()).collect::<Vec<_>>().join(",")))).unwrap_or_default();
    set1.ask(
        &doc(|o| {
            o.str("_beShard", &id);
            o.str("config", &config);
            put_majority(o);
            o.str("$db", "admin");
        }),
        SHORT,
    )
    .map_err(|e| if e.code == 59 { Err { code: 20, msg: format!("{at} was not started with --shardsvr"), extra: vec![] } } else { e })?;
    let mut w = vec![set(
        "shards",
        &with_id(&id),
        &doc(|o| {
            o.str("_id", &id);
            o.str("host", &set1.at());
            o.i32("state", 1);
            o.raw(TS, b"topologyTime", &now_ts(cx.srv).to_le_bytes());
        }),
    )];
    w.extend(names.iter().map(|n| set("databases", &with_id(n), &database(cx.srv, n, &id, 1, &new_uuid()))));
    boss.commit(None, &w)?;
    o.str("shardAdded", &id);
    Ok(())
}
fn remove_shard(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(id) = cx.arg.as_str() else { return err(TYPE, "removeShard needs the name of a shard") };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new("config.shards")?;
    let Ok(d) = shard_doc(&boss, id) else {
        // as if it had been removed already
        o.str("msg", "removeshard completed successfully");
        o.str("state", "completed");
        o.str("shard", id);
        return Ok(());
    };
    let chunks = boss.rows("chunks", &doc(|o| o.str("shard", id)))?.len() as i64;
    let dbs = boss.rows("databases", &doc(|o| o.str("primary", id)))?;
    if !opt_bool(&d, "draining", false) {
        // those that are draining already take nothing, so they do not count
        if !usable(&boss)?.iter().any(|s| s != id) {
            return err(20, "Operation not allowed because it would remove the last shard");
        }
        let u = doc(|o| {
            let s = o.begin_el(DOC, b"$set");
            o.bool("draining", true);
            o.end(s);
        });
        boss.write(&alter("shards", &with_id(id), &u))?;
        o.str("msg", "draining started successfully");
        o.str("state", "started");
        o.str("shard", id);
    } else if chunks > 0 || !dbs.is_empty() {
        o.str("msg", "draining ongoing");
        o.str("state", "ongoing");
        let r = o.begin_el(DOC, b"remaining");
        o.i64("chunks", chunks);
        o.i64("dbs", dbs.len() as i64);
        o.i64("jumboChunks", 0);
        o.end(r);
    } else {
        boss.write(&unset("shards", &with_id(id)))?;
        o.str("msg", "removeshard completed successfully");
        o.str("state", "completed");
        o.str("shard", id);
        return Ok(());
    }
    o.str("note", "you need to call moveCollection for collectionsToMove and afterwards movePrimary for the dbsToMove");
    o.raw(ARRAY, b"dbsToMove", &V::array(dbs.iter().filter_map(|d| opt_str(d, "_id")).map(V::str)).b);
    Ok(())
}
fn list_shards(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let all = rows(cx.srv, "shards", EMPTY)?;
    o.raw(ARRAY, b"shards", &V::array(all.iter().map(|d| V::new(DOC, d))).b);
    Ok(())
}
fn shard_map(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let boss = Boss::new(cx.srv)?;
    let mut all = boss.shards()?;
    all.push(("config".into(), boss.own.at()));
    let m = o.begin_el(DOC, b"map");
    all.iter().for_each(|(id, at)| o.str(id, at));
    o.end(m);
    let h = o.begin_el(DOC, b"hosts");
    for (id, at) in &all {
        at.split('/').nth(1).unwrap_or("").split(',').for_each(|x| o.str(x, id));
    }
    o.end(h);
    let c = o.begin_el(DOC, b"connStrings");
    all.iter().for_each(|(id, at)| o.str(at, id));
    o.end(c);
    Ok(())
}

// ---- databases ----

fn database(srv: &Server, name: &str, primary: &str, ver: i64, uuid: &[u8]) -> Vec<u8> {
    doc(|o| {
        o.str("_id", name);
        o.str("primary", primary);
        let v = o.begin_el(DOC, b"version");
        o.raw(BIN, b"uuid", uuid);
        o.raw(TS, b"timestamp", &now_ts(srv).to_le_bytes());
        o.i32("lastMod", ver as i32);
        o.end(v);
    })
}
/// The database's document, after making one if there is none.
fn have_db(boss: &Boss, name: &str, primary: Option<&str>) -> Res<Vec<u8>> {
    if !crate::store::valid_db(name) || name.is_empty() {
        return err(73, format!("Invalid database name: '{name}'"));
    }
    if matches!(name, "admin" | "local") {
        return err(72, format!("Cannot manually create or shard {name} db"));
    }
    if name == "config" {
        return Ok(database(boss.srv, name, "config", 1, &[]));
    }
    let shards = boss.shards()?;
    if let Some(p) = primary
        && !shards.iter().any(|s| s.0 == p)
    {
        return err(70, format!("Shard {p} not found"));
    }
    let end = Instant::now() + SHORT / 2;
    let _one = loop {
        // one that is there needs no waiting for the end of a long change
        if let Some(d) = boss.one("databases", name)? {
            return match primary {
                Some(p) if opt_str(&d, "primary") != Some(p) => err(48, format!("Database {name} could not be created :: caused by :: database already exists with options {}", json(&El { t: DOC, key: b"", v: &d }))),
                _ => Ok(d),
            };
        }
        let one = Hold::get(name, false)?;
        // While the last database of this name is still being dropped, that would take what is written to a new one.
        if boss.one("databases", name)?.is_none() && boss.rows("ddl", &doc(|o| o.str("wait", name)))?.is_empty() {
            break one;
        }
        drop(one);
        if Instant::now() > end {
            return err(215, format!("Database {name} is being dropped, and a shard could not be reached for that yet"));
        }
        work::look()?;
        std::thread::sleep(Duration::from_millis(50));
    };
    let all = boss.rows("databases", EMPTY)?;
    if let Some(d) = all.iter().find_map(|d| opt_str(d, "_id").filter(|n| n.eq_ignore_ascii_case(name))) {
        return err(13297, format!("db already exists with different case already have: [{d}] trying to create [{name}]"));
    }
    let docs = boss.rows("shards", EMPTY)?;
    let load = |s: &str| all.iter().filter(|d| opt_str(d, "primary") == Some(s)).count();
    let p = primary.map(str::to_string).or_else(|| docs.iter().filter(|d| !opt_bool(d, "draining", false)).filter_map(|d| opt_str(d, "_id")).min_by_key(|s| load(s)).map(str::to_string));
    let Some(p) = p else { return err(70, "Database cannot be created because no shards were found") };
    let d = database(boss.srv, name, &p, 1, &new_uuid());
    boss.write(&set("databases", &with_id(name), &d))?;
    Ok(d)
}
fn create_database(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let boss = Boss::new(cx.srv)?;
    have_db(&boss, cx.arg.as_str().unwrap_or(""), None).map(|_| ())
}
fn enable_sharding(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(name) = cx.arg.as_str() else { return err(TYPE, format!("BSON field 'enableSharding.enableSharding' is the wrong type '{}', expected type 'string'", type_name(cx.arg.t))) };
    let boss = Boss::new(cx.srv)?;
    have_db(&boss, name, opt_str(cx.body, "primaryShard")).map(|_| ())
}

// ---- collections ----

fn listed(boss: &Boss, at: &str, ns: &str) -> Res<Option<Vec<u8>>> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let d = boss.ask(
        at,
        &doc(|o| {
            o.i32("listCollections", 1);
            let f = o.begin_el(DOC, b"filter");
            o.str("name", coll);
            o.end(f);
            o.str("$db", db);
        }),
        SHORT,
    )?;
    Ok(get(opt_doc(&d, "cursor"), b"firstBatch").and_then(|a| a.items().next()).map(|e| e.v.to_vec()))
}
fn indexes(boss: &Boss, at: &str, ns: &str) -> Res<Vec<Vec<u8>>> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let d = boss.ask(
        at,
        &doc(|o| {
            o.str("listIndexes", coll);
            let c = o.begin_el(DOC, b"cursor");
            o.i32("batchSize", 1000);
            o.end(c);
            o.str("$db", db);
        }),
        SHORT,
    )?;
    Ok(get(opt_doc(&d, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()).map(|e| e.v.to_vec()).collect())
}
/// Can this index find the documents of a range of the shard key?
pub fn serves(ix: &[u8], key: &[u8]) -> bool {
    let k = opt_doc(ix, "key");
    iter(key).count() <= iter(k).count()
        && iter(key).zip(iter(k)).all(|(a, b)| a.key == b.key && (a.t == STR && a.v == b.v || a.is_num() && b.is_num() && b.as_f64().abs() == 1.0))
        && get(ix, b"partialFilterExpression").is_none()
        && !opt_bool(ix, "sparse", false)
        && get(ix, b"collation").is_none()
}
fn check_ns(ns: &str) -> Res<()> {
    if ns.split_once('.').is_none_or(|(d, c)| d.is_empty() || c.is_empty()) { err(73, format!("Invalid namespace specified '{ns}'")) } else { Ok(()) }
}
pub fn check_key(k: &[u8]) -> Res<()> {
    let shown = || json(&El { t: DOC, key: b"", v: k });
    if is_empty(k) {
        return bad("Shard key is empty");
    }
    let mut hashed = false;
    for e in iter(k) {
        let name = String::from_utf8_lossy(e.key);
        if name.is_empty() || name.split('.').any(|s| s.is_empty() || s.starts_with('$')) {
            return bad(format!("Shard key {} contains an invalid field name. Failed to parse field {name}", shown()));
        }
        if e.as_str() == Some("hashed") {
            if hashed {
                return bad(format!("Shard key {} can contain at most one 'hashed' field. Failed to parse field {name}", shown()));
            }
            hashed = true;
        } else if !e.is_num() || e.as_f64() != 1.0 {
            return bad(format!("Shard key {} is invalid. Non-hashed fields must be set to a value of 1 (ascending). Failed to parse field {name}", shown()));
        }
    }
    Ok(())
}
fn collection(srv: &Server, ns: &str, uuid: &[u8], key: &[u8], unique: bool, whole: bool, collation: &[u8]) -> Vec<u8> {
    doc(|o| {
        o.str("_id", ns);
        o.raw(OID, b"lastmodEpoch", &random_bytes::<12>());
        o.date("lastmod", crate::exec::now_ms());
        o.raw(TS, b"timestamp", &now_ts(srv).to_le_bytes());
        o.raw(BIN, b"uuid", uuid);
        o.doc("key", key);
        if !is_empty(collation) {
            o.doc("defaultCollation", collation);
        }
        o.bool("unique", unique);
        if whole {
            o.bool("unsplittable", true);
        }
        o.bool("noBalance", false);
    })
}
fn chunk(srv: &Server, uuid: &[u8], min: &[u8], max: &[u8], at: &str, ver: (u64, u64)) -> Vec<u8> {
    let now = now_ts(srv).to_le_bytes();
    doc(|o| {
        o.raw(OID, b"_id", &crate::update::new_oid());
        o.raw(BIN, b"uuid", uuid);
        o.doc("min", min);
        o.doc("max", max);
        o.str("shard", at);
        o.raw(TS, b"lastmod", &(ver.0 << 32 | ver.1).to_le_bytes());
        o.raw(TS, b"onCurrentShardSince", &now);
        let h = o.begin_el(ARRAY, b"history");
        let x = o.begin_el(DOC, b"0");
        o.raw(TS, b"validAfter", &now);
        o.str("shard", at);
        o.end(x);
        o.end(h);
    })
}
fn put_chunk(c: &[u8]) -> Edit {
    let id = get(c, b"_id").unwrap();
    set("chunks", &doc(|o| o.raw(id.t, b"_id", id.v)), c)
}
/// Ranges that split the hashes into `n` parts of the same size.
fn hashed_parts(key: &Key, n: usize) -> Vec<(Vec<u8>, Vec<u8>)> {
    // for one part it does not fit, and is not used either
    let step = ((i64::MAX as u64 / n as u64) as i64).saturating_mul(2);
    let mut at = vec![];
    let mut x = if n % 2 == 0 { step } else { step / 2 };
    if n % 2 == 0 {
        at.push(0);
    }
    for _ in 0..(n - 1) / 2 {
        at.extend([x, -x]);
        x = x.saturating_add(step);
    }
    at.sort();
    // the fields before the hashed one start from the bottom
    let bound = |h: i64| doc(|o| key.fields.iter().for_each(|(p, hashed)| if *hashed { o.i64(&p.s, h) } else { o.raw(MINKEY, p.s.as_bytes(), b"") }));
    let mut out = vec![];
    let mut min = key.end(false);
    for h in at {
        let b = bound(h);
        out.push((std::mem::replace(&mut min, b.clone()), b));
    }
    out.push((min, key.end(true)));
    out
}
fn shard_collection(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let b = cx.body;
    let Some(ns) = cx.arg.as_str() else { return err(TYPE, format!("BSON field 'shardCollection.shardCollection' is the wrong type '{}', expected type 'string'", type_name(cx.arg.t))) };
    check_ns(ns)?;
    cx.fields(&[("key", "o!"), ("unique", "b"), ("numInitialChunks", "n"), ("collation", "o")])?;
    let k = opt_doc(b, "key");
    check_key(k)?;
    let key = Key::parse(k);
    let unique = opt_bool(b, "unique", false);
    if key.hashed() && unique {
        return err(72, "Hashed shard keys cannot be declared unique. It's possible to ensure uniqueness on the hashed field by declaring an additional (non-hashed) unique index on the field.");
    }
    if get(b, b"timeseries").is_some() {
        return err(238, "time-series collections cannot be sharded by this server");
    }
    let (dbname, coll) = ns.split_once('.').unwrap();
    if matches!(dbname, "admin" | "local") || dbname == "config" || coll.starts_with("system.") {
        return err(20, format!("Special collection '{ns}' can't be registered in the sharding catalog"));
    }
    let count = opt_int(b, "numInitialChunks", 0);
    let boss = Boss::new(cx.srv)?;
    have_db(&boss, dbname, None)?;
    let _locks = (Hold::share(ns)?, Hold::new(ns)?);
    let Some(db) = boss.one("databases", dbname)? else { return err(26, format!("Database {dbname} was dropped meanwhile")) };
    let route = boss.route(ns)?;
    if let Some(t) = route.sharded() {
        if t.key.doc == k && t.unique == unique {
            o.str("collectionsharded", ns);
            return Ok(());
        }
        return err(23, format!("sharding already enabled for collection {ns} with options {}", json(&El { t: DOC, key: b"", v: &t.doc })));
    }
    if route.table.is_some() {
        return err(20, format!("{ns} was moved away from its database's primary shard: use reshardCollection"));
    }
    // zones may have been given before there was a key: they have to go with it, and are written down in full
    let mut zones = vec![];
    for d in boss.rows("tags", &doc(|o| o.str("ns", ns)))? {
        let (min, max) = (opt_doc(&d, "min"), opt_doc(&d, "max"));
        let full = (filled(&key, min), filled(&key, max));
        if ![&full.0, &full.1].iter().all(|b| iter(b).map(|e| e.key).eq(iter(k).map(|e| e.key))) {
            let j = |d: &[u8]| json(&El { t: DOC, key: b"", v: d });
            return err(61, format!("the zone range {} -->> {} of {ns} does not go with the shard key {}: its fields have to be the first ones of the key", j(min), j(max), j(k)));
        }
        if full.0 != min || full.1 != max {
            let id = get(&d, b"_id").unwrap();
            let u = doc(|o| {
                o.doc("$set", &doc(|o| {
                    o.doc("min", &full.0);
                    o.doc("max", &full.1);
                }))
            });
            zones.push(alter("tags", &doc(|o| o.raw(id.t, b"_id", id.v)), &u));
        }
    }
    let home = opt_str(&db, "primary").unwrap_or("").to_string();
    let have = listed(&boss, &home, ns)?;
    if let Some(h) = &have {
        if opt_str(h, "type") == Some("view") {
            return err(166, format!("Namespace {ns} is a view, not a collection"));
        }
        let opts = opt_doc(h, "options");
        if opt_bool(opts, "capped", false) {
            return err(72, "can't shard a capped collection");
        }
        if opt_str(h, "type") == Some("timeseries") {
            return err(238, "time-series collections cannot be sharded by this server");
        }
        if get(opts, b"collation").is_some() && opt_str(opt_doc(b, "collation"), "locale") != Some("simple") {
            return bad("The default collation of collection to be sharded must be simple; pass collation: {locale: 'simple'} to say that this is known");
        }
    }
    let ask = |body: &[u8]| boss.ask(&home, body, LONG);
    let empty = match &have {
        None => true,
        Some(_) => {
            let d = ask(&doc(|o| {
                o.str("find", coll);
                o.i32("limit", 1);
                o.str("$db", dbname);
            }))?;
            get(opt_doc(&d, "cursor"), b"firstBatch").is_none_or(|a| a.items().next().is_none())
        }
    };
    if count > 0 && !(key.hashed() && empty) {
        return err(72, if key.hashed() { "numInitialChunks is not supported when the collection is not empty." } else { "numInitialChunks is only supported when the shard key is hashed." });
    }
    let ix = if have.is_some() { indexes(&boss, &home, ns)? } else { vec![] };
    check_unique(ns, &ix, k)?;
    let fit = ix.iter().find(|i| serves(i, k));
    if unique
        && fit.is_some_and(|i| iter(opt_doc(i, "key")).count() != iter(k).count() || !(opt_bool(i, "unique", false) || opt_str(i, "name") == Some("_id_")))
        && !ix.iter().any(|i| opt_bool(i, "unique", false) && opt_doc(i, "key") == k)
    {
        return err(72, format!("can't shard collection {ns}, index {} is not unique, but the shard key is to be", json(&El { t: DOC, key: b"", v: opt_doc(fit.unwrap(), "key") })));
    }
    if fit.is_none() {
        if !empty && !(iter(k).count() == 1 && iter(k).next().unwrap().key == b"_id" && !key.hashed()) {
            return err(72, "Please create an index that starts with the proposed shard key before sharding the collection. ");
        }
        if have.is_none() {
            ask(&doc(|o| {
                o.str("create", coll);
                put_majority(o);
                o.str("$db", dbname);
            }))?;
        }
        if !(iter(k).count() == 1 && iter(k).next().unwrap().key == b"_id" && !key.hashed()) {
            let name = iter(k).map(|e| format!("{}_{}", String::from_utf8_lossy(e.key), if e.t == STR { "hashed" } else { "1" })).collect::<Vec<_>>().join("_");
            ask(&doc(|o| {
                o.str("createIndexes", coll);
                let a = o.begin_el(ARRAY, b"indexes");
                let x = o.begin_el(DOC, b"0");
                o.doc("key", k);
                o.str("name", &name);
                if unique {
                    o.bool("unique", true);
                }
                if have.as_ref().is_some_and(|h| get(opt_doc(h, "options"), b"collation").is_some()) {
                    o.doc("collation", &doc(|o| o.str("locale", "simple")));
                }
                o.end(x);
                o.end(a);
                put_majority(o);
                o.str("$db", dbname);
            }))?;
        }
    }
    let Some(now) = listed(&boss, &home, ns)? else { return err(117, format!("{ns} was dropped meanwhile")) };
    let uuid = get(opt_doc(&now, "info"), b"uuid").map_or(vec![], |u| u.v.to_vec());
    let shards: Vec<String> = usable(&boss)?;
    let op = boss.begin(ns, vec![home.clone()])?;
    let parts = if key.hashed() && empty && key.fields[0].1 { hashed_parts(&key, shards.len().clamp(1, 8192)) } else { vec![(key.end(false), key.end(true))] };
    let n = parts.len();
    let at = |i: usize| if n == 1 { home.clone() } else { shards[i * shards.len() / n].clone() };
    if n > 1 {
        op.stop_writes()?;
        // it was empty a moment ago
        let d = ask(&doc(|o| {
            o.str("find", coll);
            o.i32("limit", 1);
            o.str("$db", dbname);
        }))?;
        if get(opt_doc(&d, "cursor"), b"firstBatch").is_some_and(|a| a.items().next().is_some()) {
            return err(117, format!("{ns} is no longer empty"));
        }
        for s in shards.iter().filter(|s| **s != home) {
            moving::make(&boss.m.set(&home)?, &boss.m.set(s)?, ns, ns, &uuid)?;
        }
    }
    let mut w = vec![set("collections", &with_id(ns), &collection(cx.srv, ns, &uuid, k, unique, false, opt_doc(opt_doc(&now, "options"), "collation")))];
    w.extend(parts.iter().enumerate().map(|(i, (min, max))| put_chunk(&chunk(cx.srv, &uuid, min, max, &at(i), (1, i as u64)))));
    w.extend(zones);
    op.commit(&w, None)?;
    o.str("collectionsharded", ns);
    Ok(())
}
/// A bound of a range, which may leave out the last fields of the shard key.
fn filled(key: &Key, d: &[u8]) -> Vec<u8> {
    doc(|o| {
        iter(d).for_each(|e| o.el(&e));
        key.fields.iter().skip(iter(d).count()).for_each(|(p, _)| o.raw(MINKEY, p.s.as_bytes(), b""));
    })
}
/// Does the index key begin with the fields of the shard key, in any order, so that it can be unique on each shard alone?
pub fn prefixes(shard_key: &[u8], index: &[u8]) -> bool {
    let n = iter(shard_key).count();
    iter(index).count() == 1 && iter(index).next().unwrap().key == b"_id" || iter(index).count() >= n && iter(shard_key).all(|e| e.t != STR && iter(index).take(n).any(|i| i.key == e.key))
}
/// A unique index goes on holding over several shards only if the shard key is a prefix of it, so that equal keys meet on one shard.
fn check_unique(ns: &str, ix: &[Vec<u8>], k: &[u8]) -> Res<()> {
    let unique = |i: &[u8]| opt_bool(i, "unique", false) || opt_bool(i, "prepareUnique", false);
    for i in ix.iter().filter(|i| unique(i) && !prefixes(k, opt_doc(i, "key"))) {
        return err(
            72,
            format!(
                "can't shard collection '{ns}' with unique index on {} and proposed shard key {}. Uniqueness can't be maintained unless shard key is a prefix",
                json(&El { t: DOC, key: b"", v: opt_doc(i, "key") }),
                json(&El { t: DOC, key: b"", v: k })
            ),
        );
    }
    Ok(())
}
fn usable(boss: &Boss) -> Res<Vec<String>> {
    Ok(boss.rows("shards", EMPTY)?.iter().filter(|d| !opt_bool(d, "draining", false)).filter_map(|d| opt_str(d, "_id").map(str::to_string)).collect())
}
fn refine(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    cx.fields(&[("key", "o!")])?;
    let k = opt_doc(cx.body, "key");
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(ns)?;
    let t = boss.sharded(ns)?;
    if t.key.doc == k {
        return Ok(());
    }
    check_key(k)?;
    if !k[4..].starts_with(&t.key.doc[4..t.key.doc.len() - 1]) {
        let j = |d: &[u8]| json(&El { t: DOC, key: b"", v: d });
        return err(72, format!("refineCollectionShardKey shard key {} does not extend the current shard key {}", j(k), j(&t.key.doc)));
    }
    let owners: Vec<String> = t.owners().iter().map(|s| s.to_string()).collect();
    let ix = indexes(&boss, &owners[0], ns)?;
    check_unique(ns, &ix, k)?;
    if !ix.iter().any(|i| serves(i, k)) {
        return err(72, "Please create an index that starts with the proposed shard key before sharding the collection. ");
    }
    let key = Key::parse(k);
    let wide = |d: &[u8], max: bool| {
        let end = max && iter(d).all(|e| e.t == MAXKEY);
        doc(|o| {
            iter(d).for_each(|e| o.el(&e));
            key.fields.iter().skip(iter(d).count()).for_each(|(p, _)| o.raw(if end { MAXKEY } else { MINKEY }, p.s.as_bytes(), b""));
        })
    };
    let op = boss.begin(ns, owners)?;
    let mut w = vec![alter(
        "collections",
        &with_id(ns),
        &doc(|o| {
            let s = o.begin_el(DOC, b"$set");
            o.doc("key", k);
            o.raw(OID, b"lastmodEpoch", &random_bytes::<12>());
            o.raw(TS, b"timestamp", &now_ts(cx.srv).to_le_bytes());
            o.end(s);
        }),
    )];
    for (coll, q) in [("chunks", of_uuid(&t.uuid)), ("tags", doc(|o| o.str("ns", ns)))] {
        for c in boss.rows(coll, &q)? {
            let id = get(&c, b"_id").unwrap();
            w.push(alter(
                coll,
                &doc(|o| o.raw(id.t, b"_id", id.v)),
                &doc(|o| {
                    let s = o.begin_el(DOC, b"$set");
                    o.doc("min", &wide(opt_doc(&c, "min"), true));
                    o.doc("max", &wide(opt_doc(&c, "max"), true));
                    o.end(s);
                }),
            ));
        }
    }
    op.commit(&w, None)
}

// ---- chunks ----

/// The chunk that a command names by a document or by its bounds.
pub fn named<'t>(t: &'t Table, b: &[u8], ns: &str) -> Res<&'t crate::route::Chunk> {
    if let Some(f) = get(b, b"find").filter(|e| e.t == DOC) {
        let m = query::parse(f.v)?;
        if !t.pinned(&m) {
            return bad(format!("no shard key found in chunk query {}", json(&f)));
        }
        let r = t.key.ranges(&m).unwrap_or_default();
        return r.first().map_or_else(|| bad("no shard key found"), |r| Ok(t.at(&r.0)));
    }
    if let Some(a) = get(b, b"bounds").filter(|e| e.t == ARRAY) {
        let v: Vec<El> = a.items().collect();
        if v.len() != 2 {
            return bad("bounds has to be an array of two documents");
        }
        let lo = t.key.bound(v[0].v);
        let c = t.at(&lo);
        return if c.lo == lo && t.key.bound(&c.max) == t.key.bound(v[1].v) { Ok(c) } else { bad(format!("no chunk of {ns} with these bounds")) };
    }
    bad("need to specify find, bounds or middle")
}
fn fits(t: &Table, d: &[u8]) -> Res<()> {
    if iter(d).map(|e| e.key).eq(iter(&t.key.doc).map(|e| e.key)) {
        Ok(())
    } else {
        bad(format!("{} does not have the fields of the shard key {}", json(&El { t: DOC, key: b"", v: d }), json(&El { t: DOC, key: b"", v: &t.key.doc })))
    }
}
/// The document of a chunk, with other bounds and a new version.
fn cut(boss: &Boss, t: &Table, c: &crate::route::Chunk, f: impl Fn(&El, &mut Vec<u8>) -> bool) -> Res<Vec<u8>> {
    let q = doc(|o| {
        o.raw(BIN, b"uuid", &t.uuid);
        o.doc("min", &c.min);
    });
    let Some(d) = boss.rows("chunks", &q)?.into_iter().next() else { return err(STALE, "the chunk is gone") };
    Ok(doc(|o| {
        for e in iter(&d) {
            if !f(&e, o) {
                o.el(&e);
            }
        }
    }))
}
fn split(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(ns)?;
    let t = boss.sharded(ns)?;
    let (c, mid) = match get(cx.body, b"middle") {
        Some(m) if m.t == DOC => {
            fits(&t, m.v)?;
            let c = t.at(&t.key.bound(m.v));
            (c, m.v.to_vec())
        }
        _ => {
            let c = named(&t, cx.body, ns)?;
            let Some(m) = middle(&boss, &t, ns, c, None)? else { return err(87, "unable to find median in chunk because chunk is indivisible.") };
            (c, m)
        }
    };
    let at = t.key.bound(&mid);
    if at == c.lo {
        return bad(format!("new split key {} is a boundary key of existing chunk [{},{})", json(&El { t: DOC, key: b"", v: &mid }), json(&El { t: DOC, key: b"", v: &c.min }), json(&El { t: DOC, key: b"", v: &c.max })));
    }
    divide(&boss, &t, c, &[mid])
}
/// The bound in the middle of a chunk's documents, or behind the first `after`: none, when it has hardly more.
pub fn middle(boss: &Boss, t: &Table, ns: &str, c: &crate::route::Chunk, after: Option<i64>) -> Res<Option<Vec<u8>>> {
    let (db, coll) = ns.split_once('.').unwrap();
    let ask = |f: &dyn Fn(&mut Vec<u8>)| {
        boss.ask(
            &c.shard,
            &doc(|o| {
                f(o);
                shard::put_range(o, &t.key, &c.min, &c.max);
                o.str("$db", db);
            }),
            LONG,
        )
    };
    let first = |d: Vec<u8>| get(opt_doc(&d, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()).map(|d| t.key.bound_of(d.v)).collect::<Res<Vec<_>>>();
    let n = opt_int(&ask(&|o| o.str("count", coll))?, "n", 0);
    if n < 2 || after.is_some_and(|k| n <= k + k / 3) {
        return Ok(None);
    }
    let after = after.unwrap_or(n / 2);
    let fields = |o: &mut Vec<u8>, name: &str| {
        let p = o.begin_el(DOC, name.as_bytes());
        t.key.fields.iter().for_each(|(p, _)| o.i32(&p.s, 1));
        o.end(p);
    };
    if t.key.hashed() {
        // no index tells the order of the hashes from the documents, but some of them will do
        let mut some = first(ask(&|o| {
            o.str("aggregate", coll);
            let p = o.begin_el(ARRAY, b"pipeline");
            let x = o.begin_el(DOC, b"0");
            o.doc("$sample", &doc(|o| o.i32("size", 2000)));
            o.end(x);
            let x = o.begin_el(DOC, b"1");
            fields(o, "$project");
            o.end(x);
            o.end(p);
            o.doc("cursor", &doc(|o| o.i32("batchSize", 2000)));
        })?)?;
        some.sort_by_cached_key(|m| t.key.bound(m));
        let half = (some.len() as i64 * after / n) as usize;
        return Ok(some.get(half..).and_then(|x| x.iter().find(|m| **m != some[0])).cloned());
    }
    let at = |skip: i64, limit: i64| {
        first(ask(&|o| {
            o.str("find", coll);
            fields(o, "projection");
            o.doc("sort", &t.key.doc);
            o.i64("skip", skip);
            o.i64("limit", limit);
            o.i64("batchSize", limit);
            o.bool("allowDiskUse", true);
        })?)
    };
    // the first key from the middle on that is not the lowest
    let Some(low) = at(0, 1)?.pop() else { return Ok(None) };
    let (mut skip, mut limit) = (after, 1);
    loop {
        let some = at(skip, limit)?;
        if some.is_empty() {
            return Ok(None);
        }
        if let Some(m) = some.into_iter().find(|m| *m != low) {
            return Ok(Some(m));
        }
        (skip, limit) = (skip + limit, 10_000);
    }
}
/// Splits a chunk at some points.
pub fn divide(boss: &Boss, t: &Table, c: &crate::route::Chunk, at: &[Vec<u8>]) -> Res<()> {
    let newest = t.chunks.iter().map(|c| c.at).max().unwrap();
    let ends: Vec<&[u8]> = std::iter::once(&c.min[..]).chain(at.iter().map(|x| &x[..])).chain([&c.max[..]]).collect();
    if ends.windows(2).any(|p| t.key.bound(p[0]) >= t.key.bound(p[1])) {
        return err(PARSE, "the points to split a chunk at have to ascend");
    }
    let mut w = vec![];
    for (i, p) in ends.windows(2).enumerate() {
        w.push(put_chunk(&cut(boss, t, c, |e, o| {
            match e.key {
                b"_id" if i > 0 => o.raw(OID, b"_id", &random_bytes::<12>()),
                b"min" => o.doc("min", p[0]),
                b"max" => o.doc("max", p[1]),
                b"lastmod" => o.raw(TS, b"lastmod", &(newest + 1 + i as u64).to_le_bytes()),
                _ => return false,
            }
            true
        })?));
    }
    boss.commit(None, &w)
}
fn merge(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(ns)?;
    let t = boss.sharded(ns)?;
    let v: Vec<El> = get(cx.body, b"bounds").iter().flat_map(|a| a.items()).collect();
    if v.len() != 2 {
        return bad("bounds has to be an array of two documents");
    }
    let (lo, hi) = (t.key.bound(v[0].v), t.key.bound(v[1].v));
    let some: Vec<_> = t.chunks.iter().filter(|c| c.lo >= lo && c.lo < hi).collect();
    if some.is_empty() || some[0].lo != lo || t.key.bound(&some.last().unwrap().max) != hi {
        return err(20, format!("could not merge chunks, collection {ns} does not contain chunks with these bounds"));
    }
    if some.iter().any(|c| c.shard != some[0].shard) {
        return err(20, format!("could not merge chunks, collection {ns} has chunks between these bounds on more than one shard"));
    }
    if some.len() == 1 {
        return Ok(());
    }
    join(&boss, &t, &some)
}
/// Makes neighbours on one shard one chunk.
pub fn join(boss: &Boss, t: &Table, some: &[&crate::route::Chunk]) -> Res<()> {
    let newest = t.chunks.iter().map(|c| c.at).max().unwrap();
    let since = some.iter().map(|c| c.since).max().unwrap().to_le_bytes();
    let mut w = vec![put_chunk(&cut(boss, t, some[0], |e, o| {
        match e.key {
            b"max" => o.doc("max", &some.last().unwrap().max),
            // only from then on, all of it was here
            b"onCurrentShardSince" => o.raw(TS, b"onCurrentShardSince", &since),
            b"history" => {
                let h = o.begin_el(ARRAY, b"history");
                let x = o.begin_el(DOC, b"0");
                o.raw(TS, b"validAfter", &since);
                o.str("shard", &some[0].shard);
                o.end(x);
                o.end(h);
            }
            b"lastmod" => o.raw(TS, b"lastmod", &(newest + 1).to_le_bytes()),
            _ => return false,
        }
        true
    })?)];
    for c in &some[1..] {
        w.push(unset(
            "chunks",
            &doc(|o| {
                o.raw(BIN, b"uuid", &t.uuid);
                o.doc("min", &c.min);
            }),
        ));
    }
    boss.commit(None, &w)
}
fn move_chunk(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let start = Instant::now();
    let boss = Boss::new(cx.srv)?;
    let one = Hold::new(ns)?;
    let t = boss.sharded(ns)?;
    let to = opt_str(cx.body, if cx.name == "moveRange" { "toShard" } else { "to" });
    let Some(to) = to else { return err(40414, format!("BSON field '{}.to' is missing but a required field", cx.name)) };
    if !boss.shards()?.iter().any(|s| s.0 == to) {
        return err(70, format!("Could not find destination shard :: caused by :: Shard {to} not found"));
    }
    let t = if cx.name == "moveRange" {
        // the range becomes a chunk of its own first
        let (min, max) = (get(cx.body, b"min").filter(|e| e.t == DOC), get(cx.body, b"max").filter(|e| e.t == DOC));
        if min.is_none() && max.is_none() {
            return bad("moveRange needs min, max or both");
        }
        for e in [&min, &max].into_iter().flatten() {
            fits(&t, e.v)?;
        }
        // one swapped argument would commit a table of chunks that nobody can read
        if let (Some(a), Some(b)) = (&min, &max)
            && t.key.bound(a.v) >= t.key.bound(b.v)
        {
            return err(PARSE, "min: has to be less than max");
        }
        let c = match (&min, &max) {
            (Some(m), _) => t.at(&t.key.bound(m.v)),
            (_, Some(m)) => &t.chunks[t.chunks.partition_point(|c| c.lo < t.key.bound(m.v)).max(1) - 1],
            _ => unreachable!(),
        };
        let mut at: Vec<Vec<u8>> = [min, max].into_iter().flatten().map(|e| e.v.to_vec()).filter(|m| t.key.bound(m) > c.lo && t.key.bound(m) < t.key.bound(&c.max)).collect();
        at.dedup();
        if !at.is_empty() {
            divide(&boss, &t, c, &at)?;
        }
        boss.sharded(ns)?
    } else {
        t
    };
    let c = if cx.name == "moveRange" {
        match get(cx.body, b"min") {
            Some(m) => t.at(&t.key.bound(m.v)),
            None => &t.chunks[t.chunks.partition_point(|c| c.lo < t.key.bound(opt_doc(cx.body, "max"))).max(1) - 1],
        }
    } else {
        named(&t, cx.body, ns)?
    };
    let from = c.shard.to_string();
    let now = opt_bool(cx.body, "waitForDelete", false) || opt_bool(cx.body, "_waitForDelete", false);
    let min = t.key.bound(&c.min);
    let end = Instant::now() + mesh::PATIENCE;
    let mut r = give(&boss, &t, ns, c, to, now);
    while let Err(e) = &r
        && (mesh::lost(e.code) || mesh::deposed(e.code) || e.code == 117 || e.code == 125 && e.msg.starts_with(moving::AWAY))
        && cx.srv.db.log.can_write()
        && Instant::now() < end
    {
        // a shard died, and most come back or have another primary soon; should the chunk have moved after all, it stays there
        std::thread::sleep(Duration::from_millis(200));
        work::look()?;
        let t = boss.sharded(ns)?;
        r = give(&boss, &t, ns, t.at(&min), to, now);
    }
    let mark = r?;
    drop(one);
    if now && !mark.is_empty() {
        let q = doc(|o| {
            o.str("count", "rangeDeletions");
            o.doc("query", &with_id(&mark));
            o.str("$db", "config");
        });
        while opt_int(&boss.ask(&from, &q, SHORT)?, "n", 0) > 0 {
            work::look()?;
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    o.i32("millis", start.elapsed().as_millis() as i32);
    Ok(())
}
/// Moves a chunk to another shard.
/// Moves a chunk. `now`: what stays behind goes at once. Gives the id of the mark for that.
pub fn give(boss: &Boss, t: &Table, ns: &str, c: &crate::route::Chunk, to: &str, now: bool) -> Res<String> {
    let from = c.shard.to_string();
    if from == to {
        return Ok(String::new());
    }
    let op = boss.begin(ns, vec![from.clone()])?;
    let mark = op.mark(&from, ns, &t.uuid, &c.min, &c.max, now)?;
    let f = Fetch { ns: ns.into(), into: None, from: from.clone(), to: to.into(), uuid: t.uuid.clone(), range: range(&t.key.doc, &[(&c.min, &c.max)], true) };
    op.fetch(&[f], false)?;
    let v = t.version + 1;
    op.still()?;
    let now = now_ts(boss.srv).to_le_bytes();
    let new = cut(boss, t, c, |e, o| {
        match e.key {
            b"shard" => o.str("shard", to),
            b"lastmod" => o.raw(TS, b"lastmod", &(v << 32).to_le_bytes()),
            b"onCurrentShardSince" => o.raw(TS, b"onCurrentShardSince", &now),
            b"history" => {
                let h = o.begin_el(ARRAY, b"history");
                let x = o.begin_el(DOC, b"0");
                o.raw(TS, b"validAfter", &now);
                o.str("shard", to);
                o.end(x);
                e.items().take(9).enumerate().for_each(|(i, e)| o.raw(e.t, &idx(i + 1), e.v));
                o.end(h);
            }
            _ => return false,
        }
        true
    })?;
    op.commit(&[put_chunk(&new)], Some(v)).map(|_| mark)
}

// ---- collections as a whole ----

/// Things that have been decided, and are now done on the shards, by whoever is primary.
fn carry_out(boss: &Boss, d: &[u8]) -> Res<()> {
    let text = |k: &str| opt_str(d, k).unwrap_or("");
    // by one at a time, and not again: the names may belong to other collections by then
    let _one = Hold::get(&format!("/{}", text("_id")), false)?;
    if boss.one("ddl", text("_id"))?.is_none() {
        return Ok(());
    }
    let uuid = get(d, b"uuid").map_or(vec![], |u| u.v.to_vec());
    let db = text("ns").split('.').next().unwrap();
    let shards: Vec<String> = get(d, b"shards").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect();
    let id_at = |s: &str, ns: &str| -> Res<Vec<u8>> { Ok(listed(boss, s, ns)?.map_or(vec![], |d| get(opt_doc(&d, "info"), b"uuid").map_or(vec![], |u| u.v.to_vec()))) };
    let quiet = |s: &str, o: &mut Vec<u8>| o.bool("_quiet", s != text("shown"));
    let drop = |s: &str, ns: &str| {
        let (db, coll) = ns.split_once('.').unwrap();
        boss.ask(
            s,
            &doc(|o| {
                o.str("drop", coll);
                quiet(s, o);
                put_majority(o);
                o.str("$db", db);
            }),
            SHORT,
        )
    };
    let rename = |s: &str, from: &str, to: &str| {
        boss.ask(
            s,
            &doc(|o| {
                o.str("renameCollection", from);
                o.str("to", to);
                o.bool("dropTarget", true);
                quiet(s, o);
                put_majority(o);
                o.str("$db", "admin");
            }),
            SHORT,
        )
    };
    let copy = text("do") == "drop" && text("ns").contains(".system.resharding.");
    for s in &shards {
        if copy {
            let d = doc(|o| {
                o.str("_taken", "");
                o.str("into", text("ns"));
                o.str("$db", "admin");
            });
            boss.ask(s, &d, SHORT)?;
        }
        match text("do") {
            "drop" if copy && !id_at(s, text("ns"))?.is_empty() => _ = drop(s, text("ns"))?,
            "drop" if id_at(s, text("ns"))? == uuid => _ = drop(s, text("ns"))?,
            // the collection of this id gets the name
            "name" => {
                if id_at(s, text("from"))? == uuid {
                    rename(s, text("from"), text("ns"))?;
                } else {
                    let have = id_at(s, text("ns"))?;
                    if !have.is_empty() && have != uuid {
                        drop(s, text("ns"))?;
                    }
                }
            }
            "dropDatabase" => {
                boss.ask(
                    s,
                    &doc(|o| {
                        o.i32("dropDatabase", 1);
                        quiet(s, o);
                        put_majority(o);
                        o.str("$db", db);
                    }),
                    SHORT,
                )?;
            }
            _ => {}
        }
    }
    boss.write(&unset("ddl", &with_id(text("_id")))).map(|_| ())
}
/// A decision, for `carry_out`. `wait`: who asks where this is waits until all is done.
#[allow(clippy::too_many_arguments)]
/// `shown`: the shard whose change is the one that change streams tell of.
fn decision(id: &str, what: &str, ns: &str, from: &str, uuid: &[u8], shards: &[String], wait: &[&str], shown: &str) -> Vec<u8> {
    doc(|o| {
        o.str("shown", shown);
        o.str("_id", id);
        o.str("do", what);
        o.str("ns", ns);
        o.str("from", from);
        o.raw(BIN, b"uuid", uuid);
        o.raw(ARRAY, b"shards", &V::array(shards.iter().map(|s| V::str(s))).b);
        o.raw(ARRAY, b"wait", &V::array(wait.iter().map(|s| V::str(s))).b);
    })
}
fn all_shards(boss: &Boss) -> Res<Vec<String>> {
    Ok(boss.shards()?.into_iter().map(|s| s.0).collect())
}
/// Commits what has to be done on all shards afterwards, and does it.
fn decide(op: Op, boss: &Boss, mut w: Vec<Edit>, d: Vec<u8>) -> Res<()> {
    w.push(set("ddl", &with_id(opt_str(&d, "_id").unwrap()), &d));
    op.commit(&w, None)?;
    // should this fail, the thread for such things goes on with it
    carry_out(boss, &d)
}
fn forget(t: &Table, ns: &str) -> Vec<Edit> {
    vec![unset("collections", &with_id(ns)), unset("chunks", &of_uuid(&t.uuid)), unset("tags", &doc(|o| o.str("ns", ns)))]
}
fn drop_collection(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(ns)?;
    let Some(t) = boss.route(ns)?.table else { return err(STALE, format!("{ns} is not sharded")) };
    let op = boss.begin(ns, t.owners().iter().map(|s| s.to_string()).collect())?;
    let d = decision(&op.id, "drop", ns, "", &t.uuid, &all_shards(&boss)?, &[ns], t.owners()[0]);
    decide(op, &boss, forget(&t, ns), d)
}
fn drop_database(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let name = cx.arg.as_str().unwrap_or("");
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(name)?;
    let Some(db) = boss.one("databases", name)? else { return Ok(()) };
    let pre = format!("{name}.");
    for c in boss.rows("collections", EMPTY)? {
        let ns = opt_str(&c, "_id").unwrap_or("").to_string();
        if !ns.starts_with(&pre) {
            continue;
        }
        let _two = Hold::new(&ns)?;
        let Some(t) = boss.route(&ns)?.table else { continue };
        let op = boss.begin(&ns, t.owners().iter().map(|s| s.to_string()).collect())?;
        let d = decision(&op.id, "drop", &ns, "", &t.uuid, &all_shards(&boss)?, &[&ns], t.owners()[0]);
        decide(op, &boss, forget(&t, &ns), d)?;
    }
    let op = boss.begin(name, vec![opt_str(&db, "primary").unwrap_or("").into()])?;
    let d = decision(&op.id, "dropDatabase", name, "", &[0, 0, 0, 0, 4], &all_shards(&boss)?, &[name], opt_str(&db, "primary").unwrap_or(""));
    decide(op, &boss, vec![unset("databases", &with_id(name))], d)
}
fn rename(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (from, to) = (cx.arg.as_str().unwrap_or(""), opt_str(cx.body, "to").unwrap_or(""));
    check_ns(from)?;
    check_ns(to)?;
    if from == to {
        return err(20, "Can't rename a collection to itself");
    }
    let boss = Boss::new(cx.srv)?;
    // always in the same order, so that two of them do not wait for each other
    let (a, b) = if from < to { (from, to) } else { (to, from) };
    let _dbs = (Hold::share(a)?, Hold::share(b)?);
    let _locks = (Hold::new(a)?, Hold::new(b)?);
    let (rf, rt) = (boss.route(from)?, boss.route(to)?);
    if from.split('.').next() != to.split('.').next() {
        let home = |r: &Route| r.home.as_ref().map(|h| h.primary.clone());
        if rf.table.is_some() || rt.table.is_some() || rt.home.is_some() && home(&rf) != home(&rt) {
            return err(20, "Source and destination collections must be on same shard");
        }
    }
    let seat = rf.seat().to_string();
    let Some(have) = listed(&boss, &seat, from)? else { return err(NS_NOT_FOUND, format!("Source collection {from} does not exist")) };
    if opt_str(&have, "type") == Some("view") {
        return err(166, format!("Namespace {from} is a view, not a collection"));
    }
    let uuid = get(opt_doc(&have, "info"), b"uuid").map_or(vec![], |u| u.v.to_vec());
    if (rt.table.is_some() || rt.home.is_some() && listed(&boss, rt.seat(), to)?.is_some()) && !opt_bool(cx.body, "dropTarget", false) {
        return err(48, format!("Target collection {to} exists"));
    }
    let owners = |r: &Route| r.table.as_ref().map_or_else(|| vec![r.seat().to_string()], |t| t.owners().iter().map(|s| s.to_string()).collect());
    let target = boss.begin(to, if rt.home.is_some() { owners(&rt) } else { vec![] })?;
    target.stop_writes()?;
    target.tell(|o| o.bool("reads", true))?;
    let op = boss.begin(from, owners(&rf))?;
    let mut w = vec![];
    if let Some(t) = &rt.table {
        w.extend(forget(t, to));
    }
    if let Some(t) = &rf.table {
        w.push(unset("collections", &with_id(from)));
        let d = doc(|o| {
            iter(&t.doc).for_each(|e| match e.key {
                b"_id" => o.str("_id", to),
                b"lastmodEpoch" => o.raw(OID, b"lastmodEpoch", &random_bytes::<12>()),
                _ => o.el(&e),
            })
        });
        w.push(set("collections", &with_id(to), &d));
        w.push(alter(
            "tags",
            &doc(|o| o.str("ns", from)),
            &doc(|o| {
                let s = o.begin_el(DOC, b"$set");
                o.str("ns", to);
                o.end(s);
            }),
        ));
    }
    let d = decision(&op.id, "name", to, from, &uuid, &all_shards(&boss)?, &[from, to], owners(&rf).first().map_or("", |s| s));
    decide(op, &boss, w, d)
}
fn move_primary(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(name) = cx.arg.as_str() else { return err(TYPE, "movePrimary needs the name of a database") };
    let Some(to) = opt_str(cx.body, "to") else { return err(40414, "BSON field 'movePrimary.to' is missing but a required field") };
    if matches!(name, "admin" | "config" | "local") {
        return err(72, format!("Can't move primary for {name} database"));
    }
    let boss = Boss::new(cx.srv)?;
    if !boss.shards()?.iter().any(|s| s.0 == to) {
        return err(70, format!("requested primary shard {to} does not exist :: caused by :: Shard {to} not found"));
    }
    let _one = Hold::new(name)?;
    let Some(db) = boss.one("databases", name)? else { return err(26, format!("Database {name} not found")) };
    let from = opt_str(&db, "primary").unwrap_or("").to_string();
    if from == to {
        return Ok(());
    }
    let op = boss.begin(name, vec![from.clone()])?;
    let (mut moved, mut views) = (vec![], vec![]);
    if let Err(e) = bring(&op, &boss, name, &from, to, &mut moved, &mut views).and_then(|_| op.still()) {
        leave(&op, &boss, name, to, &moved, &views);
        return Err(e);
    }
    let v = opt_doc(&db, "version");
    let next = opt_int(v, "lastMod", 1) + 1;
    let new = database(cx.srv, name, to, next, get(v, b"uuid").map_or(&[], |u| u.v));
    op.commit(&[set("databases", &with_id(name), &new)], Some(next as u64))?;
    for coll in &views {
        let _ = boss.ask(
            &from,
            &doc(|o| {
                o.str("drop", coll);
                put_majority(o);
                o.str("$db", name);
            }),
            SHORT,
        );
    }
    Ok(())
}
/// A collection or view that goes with its database: what it is called, what it is, and which one and how, so that a change shows.
#[derive(PartialEq)]
struct Entry {
    name: String,
    kind: String,
    uuid: Vec<u8>,
    options: Vec<u8>,
}
/// What the primary has of a database that has to come along: sharded collections have places of their own.
fn entries(boss: &Boss, at: &str, db: &str) -> Res<Vec<Entry>> {
    let list = boss.ask(
        at,
        &doc(|o| {
            o.i32("listCollections", 1);
            let c = o.begin_el(DOC, b"cursor");
            o.i32("batchSize", 100_000);
            o.end(c);
            o.str("$db", db);
        }),
        SHORT,
    )?;
    let mut out = vec![];
    for e in get(opt_doc(&list, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()) {
        let name = opt_str(e.v, "name").unwrap_or("");
        if name == "system.views" || name == "system.profile" || boss.one("collections", &format!("{db}.{name}"))?.is_some() {
            continue;
        }
        let uuid = get(opt_doc(e.v, "info"), b"uuid").map_or(vec![], |u| u.v.to_vec());
        out.push(Entry { name: name.into(), kind: opt_str(e.v, "type").unwrap_or("").into(), uuid, options: opt_doc(e.v, "options").to_vec() });
    }
    Ok(out)
}
/// How often movePrimary goes after collections that were made while it copied, before it gives up.
const ROUNDS: usize = 4;
/// Copies a database's collections and views to another shard. What is made meanwhile comes in another round; anything that
/// is dropped or changed ends the move. `moved` and `views` say what may be at `to` by now. Writes are held back at the end.
fn bring(op: &Op, boss: &Boss, db: &str, from: &str, to: &str, moved: &mut Vec<Entry>, views: &mut Vec<String>) -> Res<()> {
    let whole = doc(|o| o.i32("_id", 1));
    let key = Key::parse(&whole);
    let mut new = entries(boss, from, db)?;
    for round in 1.. {
        let mut fetch = vec![];
        for e in &new {
            if e.kind == "view" {
                boss.ask(
                    to,
                    &doc(|o| {
                        o.str("create", &e.name);
                        iter(&e.options).for_each(|e| o.el(&e));
                        put_majority(o);
                        o.str("$db", db);
                    }),
                    SHORT,
                )?;
                views.push(e.name.clone());
                continue;
            }
            if e.kind == "timeseries" {
                // their documents need no _id by which to follow them
                op.stop_writes()?;
            }
            let ns = format!("{db}.{}", e.name);
            op.mark(from, &ns, &e.uuid, &key.end(false), &key.end(true), false)?;
            fetch.push(Fetch { ns, into: None, from: from.into(), to: to.into(), uuid: e.uuid.clone(), range: range(&whole, &[(&key.end(false), &key.end(true))], false) });
        }
        moved.append(&mut new);
        // after the first round writes are held, and have to go on being while more is copied
        op.fetch(&fetch, round > 1)?;
        // the hold runs out, and what was made before it began is only seen by looking again
        op.stop_writes()?;
        let now = entries(boss, from, db)?;
        if moved.iter().any(|e| !now.contains(e)) {
            return err(117, format!("a collection of {db} was dropped or changed while the database was copied"));
        }
        new = now.into_iter().filter(|e| !moved.contains(e)).collect();
        if new.is_empty() {
            break;
        }
        if round == ROUNDS {
            return err(117, format!("collections kept being made in {db} while it was copied"));
        }
    }
    Ok(())
}
/// Takes away what a movePrimary that gave up has put on the new shard. Only for one that has certainly not been committed.
fn leave(op: &Op, boss: &Boss, db: &str, to: &str, moved: &[Entry], views: &[String]) {
    // that this is written shows that this is still the primary and the change still its own: after another one, the names
    // at `to` may be the real ones
    let q = doc(|o| {
        o.str("_id", &op.ns);
        o.str("id", &op.id);
    });
    if !matches!(boss.write(&alter("pending", &q, &doc(|o| o.doc("$set", &doc(|o| o.bool("leaving", true)))))), Ok(1)) {
        return;
    }
    let drop = |coll: &str| {
        let d = doc(|o| {
            o.str("drop", coll);
            o.bool("_quiet", true);
            put_majority(o);
            o.str("$db", db);
        });
        if let Err(e) = boss.ask(to, &d, SHORT) {
            crate::server::say('W', "SHARDING", &format!("removing what was copied of {db}.{coll} from {to}: {}", e.msg));
        }
    };
    views.iter().for_each(|v| drop(v));
    for e in moved.iter().filter(|e| e.kind != "view") {
        // a copy that is still being filled would bring it back
        let d = doc(|o| {
            o.str("_taken", "");
            o.str("into", &format!("{db}.{}", e.name));
            o.str("$db", "admin");
        });
        let _ = boss.ask(to, &d, SHORT);
        // only the one that came from here: another of the name is not this move's to remove
        if listed(boss, to, &format!("{db}.{}", e.name)).ok().flatten().is_some_and(|d| get(opt_doc(&d, "info"), b"uuid").is_some_and(|u| u.v == e.uuid)) {
            drop(&e.name);
        }
    }
}
/// Gives a collection another shard key, or another place, through a copy that takes its name at the end.
fn redo(boss: &Boss, ns: &str, k: &[u8], whole: bool, places: &dyn Fn(&Key) -> Res<Vec<(Vec<u8>, Vec<u8>, String)>>) -> Res<()> {
    let r = boss.route(ns)?;
    let donors: Vec<String> = r.table.as_ref().map_or_else(|| vec![r.seat().to_string()], |t| t.owners().iter().map(|s| s.to_string()).collect());
    let key = Key::parse(k);
    let op = boss.begin(ns, donors.clone())?;
    let had = listed(boss, &donors[0], ns)?.unwrap_or(EMPTY.to_vec());
    let db = ns.split('.').next().unwrap();
    let uuid = new_uuid();
    let into = format!("{db}.system.resharding.{}", crate::txn::hex(&uuid[5..]));
    let parts = places(&key)?;
    let mut to: Vec<&str> = parts.iter().map(|p| &p.2[..]).collect();
    to.sort_unstable();
    to.dedup();
    // whatever becomes of this, the copy does not stay
    let id = format!("{}/copy", op.id);
    let undo = decision(&id, "drop", &into, "", &uuid, &to.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &[], "");
    boss.write(&set("ddl", &with_id(&id), &undo))?;
    let work = || -> Res<()> {
        let mut all = vec![];
        for s in &to {
            let mine: Vec<(&[u8], &[u8])> = parts.iter().filter(|p| p.2 == **s).map(|p| (&p.0[..], &p.1[..])).collect();
            for d in &donors {
                all.push(Fetch { ns: ns.into(), into: Some(into.clone()), from: d.clone(), to: s.to_string(), uuid: uuid.clone(), range: range(k, &mine, true) });
            }
        }
        op.fetch(&all, false)
    };
    if let Err(e) = work() {
        drop(op);
        std::thread::sleep(Duration::from_millis(100));
        let _ = carry_out(boss, &undo);
        return Err(e);
    }
    op.still()?;
    let mut w = vec![];
    if let Some(t) = &r.table {
        w.extend(forget(t, ns));
    }
    let home = r.home.as_ref().map_or("", |h| &h.primary);
    if !(whole && parts[0].2 == home) {
        w.push(set("collections", &with_id(ns), &collection(boss.srv, ns, &uuid, k, false, whole, opt_doc(opt_doc(&had, "options"), "collation"))));
        w.extend(parts.iter().enumerate().map(|(i, p)| put_chunk(&chunk(boss.srv, &uuid, &p.0, &p.1, &p.2, (1, i as u64)))));
    }
    w.push(unset("ddl", &with_id(&id)));
    let d = decision(&op.id, "name", ns, &into, &uuid, &all_shards(boss)?, &[ns], "");
    decide(op, boss, w, d)
}
/// How many chunks resharding may be told to begin with.
const MOST_CHUNKS: i64 = 10_000;
fn reshard(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    cx.fields(&[("key", "o!"), ("numInitialChunks", "n"), ("unique", "b")])?;
    let k = opt_doc(cx.body, "key");
    check_key(k)?;
    // the index made for the new key is not unique, so neither may the key be
    if opt_bool(cx.body, "unique", false) {
        return bad("The unique field must be false");
    }
    for o in ["zones", "presetReshardedChunks", "shardDistribution"] {
        if get(cx.body, o.as_bytes()).is_some() {
            return err(238, format!("reshardCollection does not support {o}"));
        }
    }
    let chunks = match get(cx.body, b"numInitialChunks").filter(|e| !e.is_nullish()) {
        None => None,
        Some(e) => match e.as_i64() {
            Some(n) if (1..=MOST_CHUNKS).contains(&n) => Some(n as usize),
            _ => return bad(format!("numInitialChunks must be a whole number from 1 to {MOST_CHUNKS}, not {}", json(&e))),
        },
    };
    let boss = Boss::new(cx.srv)?;
    let _locks = (Hold::share(ns)?, Hold::new(ns)?);
    let t = boss.sharded(ns)?;
    if t.key.doc == k && !opt_bool(cx.body, "forceRedistribution", false) {
        return Ok(());
    }
    let shards = usable(&boss)?;
    if shards.is_empty() {
        return err(20, "there is no shard to put the collection on: all of them are draining");
    }
    let seat = t.owners()[0].to_string();
    let ix = indexes(&boss, &seat, ns)?;
    check_unique(ns, &ix, k)?;
    if !ix.iter().any(|i| serves(i, k)) {
        // it needs one, as in MongoDB, which makes it itself
        let name = iter(k).map(|e| format!("{}_{}", String::from_utf8_lossy(e.key), if e.t == STR { "hashed" } else { "1" })).collect::<Vec<_>>().join("_");
        for s in t.owners() {
            boss.ask(
                s,
                &doc(|o| {
                    o.str("createIndexes", ns.split_once('.').unwrap().1);
                    let a = o.begin_el(ARRAY, b"indexes");
                    let x = o.begin_el(DOC, b"0");
                    o.doc("key", k);
                    o.str("name", &name);
                    o.doc("collation", &doc(|o| o.str("locale", "simple"))); // whatever the collection has
                    o.end(x);
                    o.end(a);
                    put_majority(o);
                    o.str("$db", ns.split('.').next().unwrap());
                }),
                LONG,
            )?;
        }
    }
    let owners: Vec<String> = t.owners().iter().map(|s| s.to_string()).collect();
    redo(&boss, ns, k, false, &|key| {
        let n = chunks.unwrap_or(shards.len());
        let parts = if key.hashed() && key.fields[0].1 { hashed_parts(key, n) } else { sampled(&boss, ns, &owners, key, n)? };
        let c = parts.len();
        Ok(parts.into_iter().enumerate().map(|(i, (a, b))| (a, b, shards[i * shards.len() / c].clone())).collect())
    })
}
/// Ranges with about as many documents each.
fn sampled(boss: &Boss, ns: &str, owners: &[String], key: &Key, n: usize) -> Res<Vec<(Vec<u8>, Vec<u8>)>> {
    let (db, coll) = ns.split_once('.').unwrap();
    let mut seen = vec![];
    for s in owners {
        let d = boss.ask(
            s,
            &doc(|o| {
                o.str("aggregate", coll);
                let p = o.begin_el(ARRAY, b"pipeline");
                let x = o.begin_el(DOC, b"0");
                o.doc("$sample", &doc(|o| o.i64("size", (n * 100).min(20_000) as i64)));
                o.end(x);
                let x = o.begin_el(DOC, b"1");
                let y = o.begin_el(DOC, b"$project");
                key.fields.iter().for_each(|(p, _)| o.i32(&p.s, 1));
                o.end(y);
                o.end(x);
                o.end(p);
                o.doc("cursor", &doc(|o| o.i32("batchSize", 100_000)));
                o.str("$db", db);
            }),
            LONG,
        )?;
        for e in get(opt_doc(&d, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()) {
            seen.push(key.bound_of(e.v)?);
        }
    }
    seen.sort_by_key(|b| key.bound(b));
    let mut at: Vec<Vec<u8>> = (1..n).filter_map(|i| seen.get(i * seen.len() / n).cloned()).collect();
    at.dedup();
    at.retain(|b| key.bound(b) != key.bound(&key.end(false)));
    let mut min = key.end(false);
    let mut out: Vec<_> = at.into_iter().map(|b| (std::mem::replace(&mut min, b.clone()), b)).collect();
    out.push((min, key.end(true)));
    Ok(out)
}
fn whole(cx: &mut Cx, to: Option<&str>, sharded: bool) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _locks = (Hold::share(ns)?, Hold::new(ns)?);
    let r = boss.route(ns)?;
    let Some(home) = &r.home else { return err(26, format!("Database {} not found", ns.split('.').next().unwrap())) };
    if sharded != r.sharded().is_some() {
        return if sharded { err(118, format!("Namespace must be sharded to perform an unshardCollection command: {ns}")) } else { err(72, format!("{ns} is sharded: use unshardCollection or moveRange")) };
    }
    let to = to.unwrap_or(&home.primary).to_string();
    if !boss.shards()?.iter().any(|s| s.0 == to) {
        return err(70, format!("Shard {to} not found"));
    }
    match listed(&boss, r.seat(), ns)? {
        None => return err(NS_NOT_FOUND, format!("Collection {ns} does not exist")),
        Some(d) if opt_str(&d, "type") != Some("collection") => return err(166, format!("{ns} is not a collection of documents that can be moved")),
        _ => {}
    }
    if !sharded && r.seat() == to {
        return Ok(());
    }
    redo(&boss, ns, &doc(|o| o.i32("_id", 1)), true, &|key| Ok(vec![(key.end(false), key.end(true), to.clone())]))
}
fn unshard(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let to = opt_str(cx.body, "toShard").map(str::to_string);
    whole(cx, to.as_deref(), true)
}
fn move_collection(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(to) = opt_str(cx.body, "toShard").map(str::to_string) else { return err(40414, "BSON field 'moveCollection.toShard' is missing but a required field") };
    whole(cx, Some(&to), false)
}

// ---- zones and the balancer ----

fn add_zone(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    zone_of(cx, "$addToSet")
}
fn remove_zone(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    zone_of(cx, "$pull")
}
fn zone_of(cx: &mut Cx, how: &str) -> Res<()> {
    let (Some(id), Some(zone)) = (cx.arg.as_str(), opt_str(cx.body, "zone")) else { return err(40414, format!("BSON field '{}.zone' is missing but a required field", cx.name)) };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new("config.shards")?;
    let d = boss.one("shards", id)?;
    let Some(d) = d else { return err(70, format!("shard {id} does not exist")) };
    if how == "$pull" {
        let used = |d: &[u8]| get(d, b"tags").iter().flat_map(|a| a.items()).any(|t| t.as_str() == Some(zone));
        let others = boss.rows("shards", EMPTY)?.iter().any(|x| opt_str(x, "_id") != Some(id) && used(x));
        if used(&d) && !others && !boss.rows("tags", &doc(|o| o.str("tag", zone)))?.is_empty() {
            return err(29, "this is the only shard of the zone, which still has ranges");
        }
    }
    let u = doc(|o| {
        let s = o.begin_el(DOC, how.as_bytes());
        o.str("tags", zone);
        o.end(s);
    });
    boss.write(&alter("shards", &with_id(id), &u)).map(|_| ())
}
fn zone_range(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    cx.fields(&[("min", "o!"), ("max", "o!")])?;
    let zone = get(cx.body, b"zone");
    let Some(zone) = zone else { return err(4, "missing expected field \"zone\"") };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(ns)?;
    let r = boss.route(ns)?;
    let (min, max) = (opt_doc(cx.body, "min"), opt_doc(cx.body, "max"));
    let (key, min, max) = match r.sharded() {
        None => (Key::parse(&doc(|o| iter(min).for_each(|e| o.i32(&String::from_utf8_lossy(e.key), 1)))), min.to_vec(), max.to_vec()),
        Some(t) => {
            let (min, max) = (filled(&t.key, min), filled(&t.key, max));
            fits(t, &min).and(fits(t, &max)).map_err(|e| Err { code: 61, ..e })?;
            (t.key.clone(), min, max)
        }
    };
    let (lo, hi) = (key.bound(&min), key.bound(&max));
    if lo >= hi {
        return err(PARSE, "min: has to be less than max");
    }
    let have = boss.rows("tags", &doc(|o| o.str("ns", ns)))?;
    let this = |d: &Vec<u8>| key.bound(opt_doc(d, "min")) == lo && key.bound(opt_doc(d, "max")) == hi;
    let j = |a: &[u8], b: &[u8]| format!("{} -->> {} ", json(&El { t: DOC, key: b"", v: a }), json(&El { t: DOC, key: b"", v: b }));
    let old = have.iter().find(|d| this(d));
    let q = |d: &Vec<u8>| {
        let id = get(d, b"_id").unwrap();
        doc(|o| o.raw(id.t, b"_id", id.v))
    };
    let Some(zone) = zone.as_str() else {
        return match old {
            Some(d) => boss.write(&unset("tags", &q(d))).map(|_| ()),
            None => Ok(()),
        };
    };
    if boss.rows("shards", &doc(|o| o.str("tags", zone)))?.is_empty() {
        return err(177, format!("zone {zone} does not exist"));
    }
    if let Some(d) = old.filter(|d| opt_str(d, "tag") == Some(zone)) {
        let _ = d;
        return Ok(());
    }
    if let Some(d) = have.iter().find(|d| key.bound(opt_doc(d, "min")) < hi && key.bound(opt_doc(d, "max")) > lo) {
        return err(178, format!("Zone range: {} on  {zone} is overlapping with existing: {} on  {}", j(&min, &max), j(opt_doc(d, "min"), opt_doc(d, "max")), opt_str(d, "tag").unwrap_or("")));
    }
    let id = crate::update::new_oid();
    boss.write(&set(
        "tags",
        &doc(|o| o.raw(OID, b"_id", &id)),
        &doc(|o| {
            o.raw(OID, b"_id", &id);
            o.str("ns", ns);
            o.doc("min", &min);
            o.doc("max", &max);
            o.str("tag", zone);
        }),
    ))
    .map(|_| ())
}

/// checkMetadataConsistency: does what the config servers say agree with what the shards have?
pub fn check(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let boss = Boss::new(cx.srv)?;
    let one = cx.arg.as_str().map(|c| format!("{}.{c}", cx.db));
    let within = |ns: &str| match &one {
        Some(n) => ns == n,
        None => cx.db == "admin" || ns.split('.').next() == Some(cx.db),
    };
    let mut found: Vec<Vec<u8>> = vec![];
    let mut say = |kind: &str, text: String, ns: &str, shard: &str| {
        found.push(doc(|o| {
            o.str("type", kind);
            o.str("description", &text);
            let d = o.begin_el(DOC, b"details");
            o.str("namespace", ns);
            if !shard.is_empty() {
                o.str("shard", shard);
            }
            o.end(d);
        }));
    };
    let shards = boss.shards()?;
    // sharded collections: their chunks cover everything, and the shards that have some have the collection
    for c in boss.rows("collections", EMPTY)? {
        let ns = opt_str(&c, "_id").unwrap_or("");
        if !within(ns) {
            continue;
        }
        let _one = Hold::new(ns)?;
        let t = match boss.route(ns) {
            Ok(Route { table: Some(t), .. }) => t,
            Ok(_) => continue, // dropped meanwhile
            Err(e) => {
                say("RoutingTableRangeGap", format!("the chunks do not cover the whole shard key: {}", e.msg), ns, "");
                continue;
            }
        };
        for s in t.owners() {
            if !shards.iter().any(|x| x.0 == *s) {
                say("CorruptedChunkShardKey", "a chunk is on a shard that is not part of the cluster".into(), ns, s);
                continue;
            }
            match listed(&boss, s, ns)? {
                None => say("MissingLocalCollection", "a shard that owns chunks does not have the collection".into(), ns, s),
                Some(d) if get(opt_doc(&d, "info"), b"uuid").is_none_or(|u| u.v != t.uuid) => say("CollectionUUIDMismatch", "the shard's collection of this name has another UUID".into(), ns, s),
                Some(_) => {
                    if !t.whole && !indexes(&boss, s, ns)?.iter().any(|i| serves(i, &t.key.doc)) {
                        say("MissingShardKeyIndex", "the shard has no index that begins with the shard key".into(), ns, s);
                    }
                }
            }
        }
        let mut z: Vec<(Vec<u8>, Vec<u8>)> = boss.rows("tags", &doc(|o| o.str("ns", ns)))?.iter().map(|d| (t.key.bound(opt_doc(d, "min")), t.key.bound(opt_doc(d, "max")))).collect();
        z.sort();
        if z.windows(2).any(|w| w[0].1 > w[1].0) {
            say("ZonesRangeOverlap", "ranges of zones overlap".into(), ns, "");
        }
    }
    // unsharded ones are at the database's primary
    for d in boss.rows("databases", EMPTY)? {
        let name = opt_str(&d, "_id").unwrap_or("");
        if !(cx.db == "admin" || cx.db == name) {
            continue;
        }
        let home = opt_str(&d, "primary").unwrap_or("");
        if !shards.iter().any(|s| s.0 == home) {
            say("MisplacedDatabase", "the database's primary shard is not part of the cluster".into(), name, home);
        }
        for (s, _) in shards.iter().filter(|s| s.0 != home) {
            let l = boss.ask(
                s,
                &doc(|o| {
                    o.i32("listCollections", 1);
                    o.bool("nameOnly", true);
                    o.str("$db", name);
                }),
                SHORT,
            )?;
            for e in get(opt_doc(&l, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()) {
                let ns = format!("{name}.{}", opt_str(e.v, "name").unwrap_or(""));
                // a shard may keep an empty sharded collection; views and internal collections do not count
                if !within(&ns) || opt_str(e.v, "type") == Some("view") || ns.contains(".system.") || ns.contains(".tmp.agg_out.") {
                    continue;
                }
                let _one = Hold::new(&ns)?;
                if boss.route(&ns)?.table.is_none() && listed(&boss, s, &ns)?.is_some() {
                    say("MisplacedCollection", "an unsharded collection is at a shard that is not the database's primary".into(), &ns, s);
                }
            }
        }
    }
    let c = o.begin_el(DOC, b"cursor");
    o.i64("id", 0);
    o.str("ns", &one.unwrap_or_else(|| format!("{}.$cmd.aggregate", cx.db)));
    o.raw(ARRAY, b"firstBatch", &V::array(found.iter().map(|d| V::new(DOC, d))).b);
    o.end(c);
    Ok(())
}

/// What the primary does by itself, for as long as the server runs: it carries out decisions that a failure interrupted.
pub fn run(srv: &Arc<Server>) {
    while !crate::stopped() {
        std::thread::sleep(Duration::from_millis(300));
        if !srv.db.log.can_write() {
            continue;
        }
        work::begin(false, None, vec![]);
        for d in rows(srv, "ddl", EMPTY).unwrap_or_default() {
            let names: Vec<String> = get(&d, b"wait").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).chain(opt_str(&d, "ns").map(str::to_string)).collect();
            {
                // whoever decided it may be at it; a copy bears the name of what it is a copy of
                let b = BUSY.lock().unwrap();
                let own = opt_str(&d, "ns").and_then(|n| n.split_once(".system.resharding.")).map(|x| format!("{}.", x.0));
                if b.as_ref().is_some_and(|b| b.keys().any(|h| names.contains(h) || own.as_ref().is_some_and(|o| h.starts_with(o)))) {
                    continue;
                }
            }
            if let Err(e) = Boss::new(srv).and_then(|b| carry_out(&b, &d)) {
                crate::server::say('W', "SHARDING", &format!("carrying out {}: {}", opt_str(&d, "do").unwrap_or(""), e.msg));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_hashes_split_into_any_number_of_parts() {
        let key = Key::parse(&doc(|o| o.str("x", "hashed")));
        for n in [1, 2, 3, 8] {
            let parts = hashed_parts(&key, n);
            assert_eq!(parts.len(), n);
            assert_eq!((&parts[0].0, &parts[n - 1].1), (&key.end(false), &key.end(true)));
            assert!(parts.windows(2).all(|w| w[0].1 == w[1].0 && key.bound(&w[0].0) < key.bound(&w[1].0)));
        }
    }
}

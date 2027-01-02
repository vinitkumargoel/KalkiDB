//! The config servers' side of a sharded cluster: which shards there are, where databases and collections live, and every
//! change to that. Their primary alone makes changes, one at a time for each namespace, in the same steps: it notes the change,
//! tells the shards that have the data, has the data copied while writes go on, has writes and then reads held back, and
//! commits. Who takes over after a failure undoes a change that was not committed simply by asking (see `routing`).
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::work;
use crate::commands::cmd::{Cx, Server};
use crate::commands::table::{AtRouter, CONFIG, Command, Handler, Need, WRITES, row};
use crate::commands::state;
use crate::language::query;
use crate::pipeline::stage::Stage;
use crate::sharding::balance;
use crate::sharding::mesh::{self, Mesh, Set};
use crate::sharding::moving;
use crate::sharding::route::{Route, Table};
use crate::sharding::shard::{self, put_majority};
use crate::storage::oplog;
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};

mod chunks;
mod collections;
mod moves;
mod shards;
mod zones;
pub use chunks::{divide, give, join, middle, named};
pub use collections::{check_key, holds, listed_uuid, serves};
use chunks::{merge, move_chunk, split};
use collections::{refine, shard_collection};
use moves::{carry_out, drop_collection, drop_database, move_collection, move_primary, rename, reshard, unshard};
pub use shards::{follow_members, tell_members};
use shards::{add_shard, at, create_database, enable_sharding, list_shards, remove_shard, shard_map};
use zones::{add_zone, check, remove_zone, zone_range};

const LONG: Duration = Duration::from_secs(3600);
const SHORT: Duration = Duration::from_secs(20);
/// How often a shard is told that writes are still to be held back, which lasts for some seconds.
const HOLDS: Duration = Duration::from_secs(2);

/// A command about the cluster, which routers hand on to the config servers. All take a write
/// concern, as most of them change what those servers keep.
const fn of_cluster(name: &'static str, run: Handler, need: Need, options: &'static [&'static str]) -> Command {
    row(name, run, need).pooled().options(options).with(WRITES).only_at(CONFIG).router(AtRouter::AsksConfig)
}
/// One that only other servers of the cluster send.
const fn for_members(name: &'static str, run: Handler) -> Command {
    row(name, run, Need::Cluster("internal")).with(WRITES).only_at(CONFIG)
}
/// What config servers have beside the commands of every server.
pub const COMMANDS: &[Command] = &[
    for_members("_users", super::permit::users_of),
    for_members("_shardAt", at).options(&["host", "setId", "forced"]),
    for_members("_routing", routing),
    for_members("_going", going).pooled(),
    for_members("_createDatabase", create_database).pooled(),
    for_members("_drop", drop_collection).pooled(),
    for_members("_dropDatabase", drop_database).pooled(),
    for_members("_rename", rename).pooled(),
    of_cluster("addShard", add_shard, Need::Cluster("addShard"), &["name", "maxSize"]),
    of_cluster("removeShard", remove_shard, Need::Cluster("removeShard"), &["lost"]),
    of_cluster("listShards", list_shards, Need::Cluster("listShards"), &["filter"]),
    of_cluster("getShardMap", shard_map, Need::Cluster("getShardMap"), &[]),
    of_cluster("enableSharding", enable_sharding, Need::Of("enableSharding"), &["primaryShard"]),
    of_cluster("shardCollection", shard_collection, Need::Of("enableSharding"), &["key", "unique", "numInitialChunks", "presplitHashedZones", "collation", "timeseries", "implicitlyCreateIndex", "enforceUniquenessCheck", "dataShard", "unsplittable"]),
    of_cluster("refineCollectionShardKey", refine, Need::Of("refineCollectionShardKey"), &["key", "enforceUniquenessCheck"]),
    of_cluster("split", split, Need::Of("splitChunk"), &["find", "bounds", "middle"]),
    of_cluster("mergeChunks", merge, Need::Of("splitChunk"), &["bounds"]),
    of_cluster("moveChunk", move_chunk, Need::Of("moveChunk"), &["find", "bounds", "to", "forceJumbo", "secondaryThrottle", "_secondaryThrottle", "waitForDelete", "_waitForDelete", "maxChunkSizeBytes"]),
    of_cluster("moveRange", move_chunk, Need::Of("moveChunk"), &["min", "max", "toShard", "forceJumbo", "secondaryThrottle", "waitForDelete"]),
    of_cluster("movePrimary", move_primary, Need::Of("moveChunk"), &["to"]),
    of_cluster("reshardCollection", reshard, Need::Of("reshardCollection"), &["key", "unique", "numInitialChunks", "zones", "collation", "forceRedistribution", "presetReshardedChunks", "reshardingUUID", "shardDistribution", "relaxed", "demoMode", "implicitlyCreateIndex"]),
    of_cluster("unshardCollection", unshard, Need::Of("unshardCollection"), &["toShard"]),
    of_cluster("moveCollection", move_collection, Need::Of("moveCollection"), &["toShard"]),
    of_cluster("addShardToZone", add_zone, Need::Cluster("enableSharding"), &["zone"]),
    of_cluster("removeShardFromZone", remove_zone, Need::Cluster("enableSharding"), &["zone"]),
    of_cluster("updateZoneKeyRange", zone_range, Need::Cluster("enableSharding"), &["min", "max", "zone"]),
    of_cluster("balancerStart", balance::switch, Need::Cluster("enableSharding"), &["maxTimeMS"]),
    of_cluster("balancerStop", balance::switch, Need::Cluster("enableSharding"), &["maxTimeMS"]),
    of_cluster("configureCollectionBalancing", balance::configure, Need::Of("enableSharding"), &["chunkSize", "defragmentCollection", "enableAutoMerger", "enableBalancing"]),
    of_cluster("checkMetadataConsistency", check, Need::Cluster("checkMetadataConsistency"), &["cursor", "checkIndexes"]),
    of_cluster("clearJumboFlag", balance::clear_flag, Need::Of("clearJumboFlag"), &["find", "bounds", "middle"]),
    of_cluster("mergeAllChunksOnShard", balance::merge_all, Need::Of("splitChunk"), &["shard", "maxNumberOfChunksToMerge", "maxTimeProcessingChunksMS"]),
    of_cluster("balancerStatus", balance::status, Need::Cluster("enableSharding"), &[]),
    of_cluster("balancerCollectionStatus", balance::compliant, Need::Of("enableSharding"), &[]),
];

// ---- one change at a time ----

/// What is held, and by how many that share it. 0: by one alone.
#[derive(Default)]
pub struct Holds {
    busy: Mutex<HashMap<String, usize>>,
    idle: Condvar,
}
/// The right to change a namespace.
pub struct Hold<'a>(&'a Holds, String);
impl<'a> Hold<'a> {
    /// What was decided about the namespace before has been carried out by then: until that, a shard may have the old
    /// collection under the name, and a copy of that would lose what the others have.
    pub fn new(srv: &'a Server, ns: &str) -> Res<Hold<'a>> {
        let one = Hold::get(srv, ns, false)?;
        finish(srv, |d| waits_for(d, ns) || !ns.contains('.') && opt_str(d, "ns").is_some_and(|n| n.split('.').next() == Some(ns)))?;
        Ok(one)
    }
    /// Keeps a database where it is while one of its collections changes. Others may do the same. Comes before the hold on
    /// the collection.
    pub fn share(srv: &'a Server, ns: &str) -> Res<Hold<'a>> {
        let db = ns.split('.').next().unwrap();
        let one = Hold::get(srv, db, true)?;
        finish(srv, |d| waits_for(d, db))?;
        Ok(one)
    }
    fn get(srv: &'a Server, ns: &str, share: bool) -> Res<Hold<'a>> {
        let holds = &srv.cluster().holds;
        let mut all = holds.busy.lock().unwrap();
        loop {
            match all.get_mut(ns) {
                None => _ = all.insert(ns.into(), share as usize),
                Some(n) if share && *n > 0 => *n += 1,
                Some(_) => {
                    drop(holds.idle.wait_timeout(all, Duration::from_millis(50)).unwrap());
                    work::look()?;
                    all = holds.busy.lock().unwrap();
                    continue;
                }
            }
            return Ok(Hold(holds, ns.into()));
        }
    }
}
impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let mut all = self.0.busy.lock().unwrap_or_else(|e| e.into_inner());
        match all.get_mut(&self.1) {
            Some(n) if *n > 1 => *n -= 1,
            _ => _ = all.remove(&self.1),
        }
        drop(all);
        self.0.idle.notify_all();
    }
}

fn waits_for(d: &[u8], ns: &str) -> bool {
    get(d, b"wait").iter().flat_map(|a| a.items()).any(|e| e.as_str() == Some(ns))
}
/// Carries out what has been decided, as far as it is still to be done.
fn finish(srv: &Server, which: impl Fn(&[u8]) -> bool) -> Res<()> {
    for d in rows(srv, "ddl", EMPTY)?.iter().filter(|d| which(d)) {
        carry_out(&Boss::new(srv)?, d)?;
    }
    Ok(())
}

/// A write to one of the collections about the cluster. The last: how many documents it has to find, or nothing is changed.
pub struct Edit(&'static str, bool, Vec<u8>, Option<i64>);
pub fn set(coll: &'static str, q: &[u8], u: &[u8]) -> Edit {
    Edit(
        coll,
        false,
        doc(|o| {
            o.doc("q", q);
            o.doc("u", u);
            o.bool("upsert", true);
        }),
        None,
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
        None,
    )
}
/// The same with a pipeline of one stage, which may name what the document has.
fn each_by(coll: &'static str, q: &[u8], stage: &[u8]) -> Edit {
    Edit(
        coll,
        false,
        doc(|o| {
            o.doc("q", q);
            o.raw(ARRAY, b"u", &V::array([V::new(DOC, stage)]).b);
            o.bool("multi", true);
        }),
        None,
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
        None,
    )
}
pub fn with_id(id: &str) -> Vec<u8> {
    doc(|o| o.str("_id", id))
}
fn of_uuid(u: &[u8]) -> Vec<u8> {
    doc(|o| o.raw(BIN, b"uuid", u))
}
/// A cluster time that nobody has had yet: whatever began before this is told apart from what comes after it.
fn now_ts(srv: &Server) -> u64 {
    srv.db.log.tick().max(1 << 32)
}

fn term_of(srv: &Server) -> i64 {
    srv.repl.as_ref().map_or(0, |r| r.term())
}
/// The primary of the config servers at work.
pub struct Boss<'a> {
    pub srv: &'a Server,
    /// The term in which it is that. What it decides counts in this one only: another may have been primary in between, and have decided otherwise.
    term: i64,
    m: &'a Mesh,
    own: Arc<Set>,
}
impl<'a> Boss<'a> {
    pub fn new(srv: &'a Server) -> Res<Boss<'a>> {
        if !srv.db.log.can_write() {
            return err(NOT_PRIMARY, "not primary");
        }
        let b = Boss { srv, term: term_of(srv), m: srv.cluster(), own: shard::own_set(srv)? };
        b.m.learn(&b.shards()?)?;
        Ok(b)
    }
    fn run(&self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let d = doc(|o| {
            f(o);
            o.i64("_term", self.term);
            put_majority(o);
            o.str("$db", "config");
        });
        self.own.ask(&d, SHORT).and_then(|d| mesh::no_write_error(d.clone()).map(|_| d))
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
        shard_hosts(self.srv)
    }
    pub fn route(&self, ns: &str) -> Res<Route> {
        // (what can't be read is no collection without a shard key)
        let mut read = Ok(());
        let d = doc(|o| read = put_routing(self.srv, ns, o));
        read.and_then(|_| Route::read(ns, &d))
    }
    pub fn sharded(&self, ns: &str) -> Res<Table> {
        self.route(ns)?.table.filter(|t| !t.whole).map_or_else(|| err(NAMESPACE_NOT_SHARDED, format!("Command not supported on unsharded collection {ns}")), Ok)
    }
    /// The same with fields that shards of older versions don't know: those do without.
    pub fn ask_with(&self, id: &str, body: impl Fn(&mut Vec<u8>), more: impl Fn(&mut Vec<u8>), most: Duration) -> Res<Vec<u8>> {
        let all = doc(|o| {
            body(o);
            more(o);
        });
        match self.ask(id, &all, most) {
            Err(e) if e.code == IDL_UNKNOWN_FIELD => self.ask(id, &doc(body), most),
            r => r,
        }
    }
    /// Asks a shard's primary.
    pub fn ask(&self, id: &str, body: &[u8], most: Duration) -> Res<Vec<u8>> {
        self.m.set(id)?.ask(body, most)
    }
    /// Asks a shard's primary to do its part of a change, or of a decision. It does so only as long as that still stands.
    pub fn order(&self, op: &str, id: &str, body: impl Fn(&mut Vec<u8>), more: impl Fn(&mut Vec<u8>), most: Duration) -> Res<Vec<u8>> {
        let more = |o: &mut Vec<u8>| {
            o.str("_op", op);
            more(o);
        };
        self.ask_with(id, body, more, most)
    }
    /// Notes a change and tells the shards that have the data.
    fn begin(&'a self, ns: &str, from: Vec<String>) -> Res<Op<'a>> {
        let id = hex(&random_bytes::<12>());
        let d = doc(|o| {
            o.str("_id", ns);
            o.str("id", &id);
            o.i64("term", self.term);
            o.raw(ARRAY, b"from", &V::array(from.iter().map(|s| V::str(s))).b);
            o.bool("ok", true);
        });
        self.write(&set("pending", &with_id(ns), &d))?;
        let op = Op { boss: self, id, ns: ns.into(), from, committed: false, top: AtomicBool::new(true) };
        let told = op.tell(|o| o.bool("tell", true))?;
        // a question from a later primary than the one that was told ends the change
        let terms: Vec<(String, i64)> = op.from.iter().zip(&told).map(|(s, d)| (hex(s.as_bytes()), opt_int(d, "term", 0))).collect();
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
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("a shard that has {ns} got a new primary"));
        }
        Ok(op)
    }
    /// Carries out several writes as one, if `guard` still stands.
    fn commit(&self, guard: Option<(&str, &str)>, writes: &[Edit]) -> Res<()> {
        let mut n = 0;
        loop {
            // others may change the same collections of config, or be the first to make them
            match self.try_commit(guard, writes) {
                Err(e) if e.code == WRITE_CONFLICT && n < 200 => crate::base::waits::pause(Duration::from_millis(5)),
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
                o.bin("id", 4, &lsid);
                o.end(s);
                o.i64("txnNumber", 1);
                o.bool("autocommit", false);
                o.i64("_term", self.term);
                if std::mem::take(&mut first) {
                    o.bool("startTransaction", true);
                }
                if end {
                    put_majority(o);
                }
                o.str("$db", if end { "admin" } else { "config" });
            });
            self.own.ask(&d, SHORT).and_then(|d| mesh::no_write_error(d.clone()).map(|_| d))
        };
        if let Some((ns, id)) = guard {
            let q = doc(|o| {
                o.str("_id", ns);
                o.str("id", id);
                o.i64("term", self.term);
                o.bool("ok", true);
            });
            let d = say(&|o| unset("pending", &q).put(o), false)?;
            if opt_int(&d, "n", 0) != 1 {
                let _ = say(&|o| o.i32("abortTransaction", 1), true);
                return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("the change of {ns} was ended by a shard that has a new primary"));
            }
        }
        // Whatever comes to a shard is written together with a note of that, as is the removal of a shard: of two that go on at the
        // same time only one is committed, whoever is primary meanwhile.
        let mut to: Vec<&str> = writes.iter().filter(|w| w.3 != Some(0)).filter_map(Edit::to).filter(|s| *s != "config").collect();
        to.sort_unstable();
        to.dedup();
        let mut notes = vec![];
        for s in &to {
            notes.push(arrival(self.srv, s));
            notes.push(alter("shards", &with_id(s), &doc(|o| o.doc("$set", &doc(|o| o.i32("state", 1))))).must(1));
        }
        for w in writes.iter().chain(&notes) {
            let r = say(&|o| w.put(o), false).and_then(|d| match w.3 {
                Some(n) if n != opt_int(&d, "n", 0) => err(if w.0 == "shards" { SHARD_NOT_FOUND } else { CONFLICTING_OPERATION_IN_PROGRESS }, if w.0 == "shards" { "the shard that this was going to has been removed from the cluster".into() } else { format!("config.{} has changed meanwhile", w.0) }),
                _ => Ok(()),
            });
            if let Err(e) = r {
                // (two that are the first to write the note)
                let e = if e.code == DUP && w.0 == ARRIVALS { Err { code: WRITE_CONFLICT, ..e } } else { e };
                let _ = say(&|o| o.i32("abortTransaction", 1), true);
                return Err(e);
            }
        }
        say(&|o| o.i32("commitTransaction", 1), true).map(|_| ())
    }
}
/// Where it is noted that something came to a shard.
const ARRIVALS: &str = "arrivals";
fn arrival(srv: &Server, shard: &str) -> Edit {
    set(ARRIVALS, &with_id(shard), &doc(|o| o.doc("$set", &doc(|o| o.raw(TS, b"at", &now_ts(srv).to_le_bytes())))))
}
impl Edit {
    fn must(self, n: i64) -> Edit {
        Edit(self.0, self.1, self.2, Some(n))
    }
    /// The shard that this puts a chunk or a database on.
    fn to(&self) -> Option<&str> {
        let k = match self.0 {
            "chunks" => "shard",
            "databases" => "primary",
            _ => return None,
        };
        let u = opt_doc(&self.2, "u");
        opt_str(u, k).or_else(|| opt_str(opt_doc(u, "$set"), k)).filter(|_| !self.1)
    }
    fn put(&self, o: &mut Vec<u8>) {
        o.str(if self.1 { "delete" } else { "update" }, self.0);
        o.raw(ARRAY, if self.1 { b"deletes" } else { b"updates" }, &V::array([V::new(DOC, &self.2)]).b);
    }
}
fn rows(srv: &Server, coll: &str, filter: &[u8]) -> Res<Vec<Vec<u8>>> {
    state::rows(srv, &format!("config.{coll}"), vec![Stage::Match(query::parse(filter)?)])
}

/// A change of a namespace that is going on.
struct Op<'a> {
    boss: &'a Boss<'a>,
    id: String,
    ns: String,
    from: Vec<String>,
    committed: bool,
    /// Everything that was fetched had the documents at the very top with it (`Phase::top`).
    top: AtomicBool,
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
        Ok(self.tell(|_| ())?.iter().map(|d| get(d, b"operationTime").filter(|t| t.t == TS).map_or(1, |t| rd64(t.v))).collect())
    }
    /// Lets nobody read or write until the change is through. A time taken after this is later than any that somebody may be
    /// reading at where the data was.
    fn still(&self) -> Res<()> {
        self.stop_writes()?;
        self.tell(|o| o.bool("reads", true)).map(|_| ())
    }
    /// Commits, with nobody reading or writing meanwhile. `v`: the version that the shards which gave something away had last, and of what.
    fn commit(mut self, writes: &[Edit], v: Option<(u64, V)>) -> Res<()> {
        // a shard may have kept this waiting for longer than who asked has waited
        work::look()?;
        self.still()?;
        work::look()?;
        self.boss.commit(Some((&self.ns, &self.id)), writes)?;
        self.committed = true;
        self.end(v);
        Ok(())
    }
    fn end(&self, v: Option<(u64, V)>) {
        for s in &self.from {
            let body = |o: &mut Vec<u8>| {
                o.str("_unblock", &self.ns);
                o.str("id", &self.id);
                if let Some((v, _)) = &v {
                    o.i64("v", *v as i64);
                    put_majority(o);
                }
                o.str("$db", "admin");
            };
            // should it not hear of it, it asks by itself after some seconds
            let r = self.boss.ask_with(s, body, |o| v.iter().for_each(|(_, of)| o.raw(of.t, b"e", &of.b)), Duration::from_secs(5));
            if let Err(e) = r
                && !mesh::lost(e.code)
                && !mesh::deposed(e.code)
            {
                crate::base::report::say('W', "SHARDING", &format!("the shard {s} was not told that the change of {} is through, and finds out after some seconds: {}", self.ns, e.in_log()));
            }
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
            let d = self.boss.ask(&t.to, &d, SHORT)?;
            if opt_bool(&d, "done", false) && !opt_bool(&d, shard::TOP, false) {
                self.top.store(false, Relaxed);
            }
            Ok(opt_bool(&d, done, false))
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
        // All of them hear at once what is the last change: one after another, each would begin to wait for it when the one before is done
        let upto = |t: &Fetch| self.from.iter().position(|s| *s == t.from).map_or(1, |i| last[i]);
        for t in all {
            let d = doc(|o| {
                o.str("_taken", &t.id(self));
                o.i64("upto", upto(t) as i64);
                o.i32("most", 0);
                o.str("$db", "admin");
            });
            self.boss.ask(&t.to, &d, SHORT)?;
        }
        let mut left: Vec<&Fetch> = all.iter().collect();
        let (from, mut said) = (Instant::now(), Instant::now());
        while !left.is_empty() {
            let mut rest = vec![];
            for t in left {
                if !wait(t, upto(t), "done")? {
                    rest.push(t);
                }
                if said.elapsed() > HOLDS {
                    self.stop_writes()?;
                    said = Instant::now();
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
    fn mark(&self, at: &str, ns: &str, uuid: &[u8], min: &[u8], max: &[u8], now: bool, top: bool) -> Res<String> {
        let id = format!("{}/{ns}", self.id);
        let d = doc(|o| {
            o.str("_id", &id);
            o.str("op", &self.id);
            o.str("nss", ns);
            o.raw(BIN, b"uuid", uuid);
            o.doc("min", min);
            o.doc("max", max);
            o.bool("pending", true);
            o.bool(shard::TOP, top);
            o.str("whenToClean", if now { "now" } else { "delayed" });
        });
        let s = self.boss.m.set(at)?;
        moving::put(&s, "config", shard::RANGES.split_once('.').unwrap().1, &d, true, None).map(|_| id)
    }
}
impl Drop for Op<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let undo = || {
            let q = doc(|o| {
                o.str("_id", &self.ns);
                o.str("id", &self.id);
            });
            let _ = self.boss.write(&unset("pending", &q));
            self.end(None);
        };
        if work::look().is_ok() {
            return undo();
        }
        // in a thread of its own, as nothing that a command asks is sent once it has been ended
        std::thread::scope(|s| _ = std::thread::Builder::new().spawn_scoped(s, undo).map(|t| t.join()));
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
/// Each shard's name and where it is.
fn shard_hosts(srv: &Server) -> Res<Vec<(String, String)>> {
    // anyone who may change the database config can put something else there, which must not hold up what concerns the real ones
    let known = |d: &Vec<u8>| Some((opt_str(d, "_id").filter(|i| !i.is_empty())?.to_string(), opt_str(d, "host").filter(|h| Set::read(h).is_ok())?.to_string()));
    let all = rows(srv, "shards", EMPTY)?;
    let good: Vec<_> = all.iter().filter_map(known).collect();
    if good.len() < all.len() {
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| crate::base::report::say('W', "SHARDING", &format!("{} documents in config.shards are no shards: they are passed over", all.len() - good.len())));
    }
    Ok(good)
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
            if get(d, b"onCurrentShardSince").is_some_and(|t| rd64(t.v) >> 32 > (crate::base::clock::now_ms() / 1000 - 600) as u64)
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
            return err(MIGRATION_CONFLICT, format!("{ns} is being changed, and that may have to wait for this very transaction"));
        }
        cx.run.heavy()?;
        let end = Instant::now() + SHORT;
        while rows(srv, "ddl", &doc(|o| o.str("wait", ns)))?.first().is_some() {
            if Instant::now() > end {
                return err(STALE_CONFIG, format!("{ns} is being changed"));
            }
            work::look()?;
            crate::base::waits::pause(Duration::from_millis(20));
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
                let (term, at) = (opt_int(cx.body, "term", 0), hex(by.as_bytes()));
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
        srv.db.log.put(crate::storage::log::NOTE, 0, 0, &oplog::notice("who asks for a place has to know the newest"))?;
    }
    // looked for first: without a change going on, what follows is how that left things. The other way round the cleaning
    // of a shard would take an old place for the new one
    let term = term_of(srv);
    for n in [ns, ns.split('.').next().unwrap()] {
        if let Some(p) = pending(n)?.filter(|p| opt_bool(p, "ok", false) && opt_int(p, "term", 0) == term) {
            o.str("pending", opt_str(&p, "id").unwrap_or(""));
            break;
        }
    }
    put_routing(srv, ns, o)?;
    put_shards(o, &shard_hosts(srv)?);
    Ok(())
}
/// Tells a shard whether a change that it is asked to have a part in is still going on, or has been decided and is being carried out.
fn going(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let srv = cx.srv;
    let id = cx.arg.as_str().unwrap_or("");
    if !srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    // (that this reaches a majority proves that no other primary has decided something else)
    srv.db.log.put(crate::storage::log::NOTE, 0, 0, &oplog::notice("who carries out a change has to know whether it still stands"))?;
    let q = doc(|o| {
        o.str("id", id);
        o.i64("term", term_of(srv));
        o.bool("ok", true);
    });
    let yes = !rows(srv, "pending", &q)?.is_empty() || state::one(&srv.db, "config.ddl", id)?.is_some();
    o.bool("going", yes);
    Ok(())
}
fn shard_doc(boss: &Boss, id: &str) -> Res<Vec<u8>> {
    boss.one("shards", id)?.map_or_else(|| err(SHARD_NOT_FOUND, format!("Shard {id} not found")), Ok)
}
/// Refuses a shard that is no part of the cluster, or not for long any more, as the place for something.
fn may_take(boss: &Boss, id: &str) -> Res<()> {
    if opt_bool(&shard_doc(boss, id)?, "draining", false) {
        return err(ILLEGAL_OPERATION, format!("the shard {id} is being removed from the cluster, so nothing can be put on it. addShard keeps it"));
    }
    Ok(())
}

/// What the primary does by itself, for as long as the server runs: it carries out decisions that a failure interrupted.
pub fn run(srv: &Arc<Server>) {
    while !crate::base::stop::stopped() {
        crate::base::waits::pause(Duration::from_millis(300));
        if !srv.db.log.can_write() {
            continue;
        }
        work::begin(false, None, vec![]);
        for d in rows(srv, "ddl", EMPTY).unwrap_or_default() {
            let names: Vec<String> = get(&d, b"wait").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).chain(opt_str(&d, "ns").map(str::to_string)).collect();
            {
                // whoever decided it may be at it; a copy bears the name of what it is a copy of
                let all = srv.cluster().holds.busy.lock().unwrap();
                let own = opt_str(&d, "ns").and_then(|n| n.split_once(".system.resharding.")).map(|x| format!("{}.", x.0));
                if all.keys().any(|h| names.contains(h) || own.as_ref().is_some_and(|o| h.starts_with(o))) {
                    continue;
                }
            }
            if let Err(e) = Boss::new(srv).and_then(|b| carry_out(&b, &d))
                && !mesh::deposed(e.code)
            {
                crate::base::report::say('W', "SHARDING", &format!("carrying out {}: {}", opt_str(&d, "do").unwrap_or(""), e.in_log()));
            }
        }
    }
}

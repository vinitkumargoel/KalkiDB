//! The balancer of a sharded cluster, at the primary of its config servers. It moves parts of collections off shards that are to
//! be removed, to the shards of their zones, and from the shard that has the most of a collection to the one that has the least.
use crate::types::bson::*;
use crate::sharding::cluster::{Boss, Hold, alter, divide, give, join, middle, named, set, with_id};
use crate::commands::cmd::{Cx, Server};
use crate::base::err::*;
use crate::sharding::mesh;
use crate::types::bson::doc;
use crate::sharding::route::{Chunk, Table};
use crate::sharding::shard;
use crate::{commands::state, base::work};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::time::Duration;

const MB: i64 = 1 << 20;
const SOON: Duration = Duration::from_secs(1);
const SHORT: Duration = Duration::from_secs(20);
/// After a round that found nothing to do.
const LATER: Duration = Duration::from_secs(10);

/// What the balancer of this server is at.
#[derive(Default)]
pub struct Balancer {
    busy: AtomicBool,
    rounds: AtomicI64,
    /// How many documents moves have left behind at shards, by the mark of each; they are there until the shard has cleaned up.
    left: Mutex<HashMap<String, i64>>,
}

/// Why a part of a collection should be elsewhere.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    Draining,
    Zone,
    Size,
}
struct Shards {
    id: String,
    draining: bool,
    zones: Vec<String>,
}
/// A range of the shard key that belongs to a zone, with its bounds as keys.
struct Range {
    lo: Vec<u8>,
    hi: Vec<u8>,
    min: Vec<u8>,
    max: Vec<u8>,
    zone: String,
}

fn shards(boss: &Boss) -> Res<Vec<Shards>> {
    let all = boss.rows("shards", EMPTY)?;
    Ok(all.iter().map(|d| Shards { id: opt_str(d, "_id").unwrap_or("").into(), draining: opt_bool(d, "draining", false), zones: get(d, b"tags").iter().flat_map(|a| a.items()).filter_map(|t| t.as_str().map(str::to_string)).collect() }).collect())
}
fn ranges(boss: &Boss, t: &Table, ns: &str) -> Res<Vec<Range>> {
    let all = boss.rows("tags", &doc(|o| o.str("ns", ns)))?;
    Ok(all.iter().map(|d| (opt_doc(d, "min").to_vec(), opt_doc(d, "max").to_vec(), opt_str(d, "tag").unwrap_or("").to_string())).map(|(min, max, zone)| Range { lo: t.key.bound(&min), hi: t.key.bound(&max), min, max, zone }).collect())
}
fn zone_of<'r>(r: &'r [Range], c: &Chunk) -> Option<&'r str> {
    r.iter().find(|r| r.lo <= c.lo && c.lo < r.hi).map(|r| &r.zone[..])
}
fn chunk_size(boss: &Boss, t: &Table) -> Res<i64> {
    let own = opt_int(&t.doc, "maxChunkSizeBytes", 0);
    if own > 0 {
        return Ok(own);
    }
    let set = boss.one("settings", "chunksize")?.map_or(0, |d| opt_int(&d, "value", 0)).clamp(0, 1024);
    Ok(if set > 0 { set * MB } else { 128 * MB })
}
/// How many documents of the collection belong to a shard, and their usual size.
fn size_at(boss: &Boss, t: &Table, ns: &str, at: &str) -> Res<(i64, i64)> {
    let (db, coll) = ns.split_once('.').unwrap();
    let d = boss.ask(
        at,
        &doc(|o| {
            o.str("collStats", coll);
            o.str("$db", db);
        }),
        SHORT,
    )?;
    let (mut n, size) = (opt_int(&d, "count", 0), opt_int(&d, "avgObjSize", 0).max(1));
    let marks = boss.ask(
        at,
        &doc(|o| {
            o.str("find", "rangeDeletions");
            o.doc("filter", &doc(|o| o.raw(BIN, b"uuid", &t.uuid)));
            o.i32("batchSize", 10_000);
            o.str("$db", "config");
        }),
        SHORT,
    )?;
    let left = &boss.srv.cluster().balancer.left;
    for m in mesh::batch(&marks) {
        let id = format!("{at} {}", opt_str(m, "_id").unwrap_or(""));
        let known = left.lock().unwrap().get(&id).copied();
        n -= match known {
            Some(n) => n,
            None => {
                let d = boss.ask(
                    at,
                    &doc(|o| {
                        o.str("count", coll);
                        shard::put_range(o, &t.key, opt_doc(m, "min"), opt_doc(m, "max"));
                        o.str("$db", db);
                    }),
                    Duration::from_secs(600),
                )?;
                let n = opt_int(&d, "n", 0);
                let mut l = left.lock().unwrap();
                if l.len() > 100_000 {
                    l.clear();
                }
                l.insert(id, n);
                n
            }
        };
    }
    Ok((n.max(0), size))
}
struct Plan {
    why: Why,
    /// The chunk's place in the table.
    chunk: usize,
    to: String,
}
/// What should move first, if anything. `size`: how much moves at once.
fn plan(boss: &Boss, t: &Table, ns: &str, all: &[Shards], zones: &[Range], size: i64) -> Res<Option<Plan>> {
    let find = |id: &str| all.iter().find(|s| s.id == id);
    // One that is down gives nothing and takes nothing. That is no reason for the others to wait.
    let down: Vec<&str> = all.iter().filter(|s| boss.srv.cluster().set(&s.id).and_then(|x| x.primary(std::time::Instant::now())).is_err()).map(|s| &s.id[..]).collect();
    let up = |s: &str| !down.contains(&s);
    let may = |s: &Shards, z: Option<&str>| !s.draining && z.is_none_or(|z| s.zones.iter().any(|x| x == z));
    let wrong = t.chunks.iter().enumerate().filter_map(|(i, c)| {
        let (s, z) = (find(&c.shard)?, zone_of(zones, c));
        // where no shard may have it, it stays
        if !up(&s.id) || may(s, z) || !all.iter().any(|x| up(&x.id) && may(x, z)) { None } else { Some((if s.draining { Why::Draining } else { Why::Zone }, i, z)) }
    });
    let wrong = wrong.min_by_key(|w| w.0 as u8);
    let mut have = vec![];
    for s in all.iter().filter(|s| up(&s.id) && (wrong.is_none() || !s.draining)) {
        let (n, one) = if t.chunks.iter().any(|c| *c.shard == s.id) { size_at(boss, t, ns, &s.id)? } else { (0, 1) };
        have.push((s, n * one));
    }
    if let Some((why, chunk, z)) = wrong {
        let to = have.iter().filter(|x| may(x.0, z)).min_by_key(|x| x.1).unwrap();
        return Ok(Some(Plan { why, chunk, to: to.0.id.clone() }));
    }
    // the zones one after the other, and what is in none
    let mut names: Vec<Option<&str>> = zones.iter().map(|z| Some(&z.zone[..])).collect();
    names.push(None);
    names.sort();
    names.dedup();
    let mut best: Option<(i64, Plan)> = None;
    for z in names {
        let some: Vec<_> = have.iter().filter(|x| may(x.0, z)).collect();
        let Some(to) = some.iter().min_by_key(|x| x.1) else { continue };
        for from in &some {
            let gap = from.1 - to.1;
            if gap < 3 * size || best.as_ref().is_some_and(|b| b.0 >= gap) {
                continue;
            }
            if let Some(chunk) = t.chunks.iter().position(|c| *c.shard == from.0.id && zone_of(zones, c) == z) {
                best = Some((gap, Plan { why: Why::Size, chunk, to: to.0.id.clone() }));
            }
        }
    }
    Ok(best.map(|b| b.1))
}
/// Looks at one collection. True: something has been moved.
fn tend(boss: &Boss, ns: &str, all: &[Shards]) -> Res<bool> {
    let _one = Hold::new(boss.srv, ns)?;
    let Some(t) = boss.route(ns)?.table.filter(|t| !t.whole) else { return Ok(false) };
    let zones = ranges(boss, &t, ns)?;
    for r in &zones {
        // a zone begins and ends where a chunk does
        for (at, m) in [(&r.lo, &r.min), (&r.hi, &r.max)] {
            let c = t.at(at);
            if c.lo != *at && *at < t.key.bound(&c.max) {
                divide(boss, &t, c, &[m.clone()])?;
                return Ok(true);
            }
        }
    }
    let size = chunk_size(boss, &t)?;
    let Some(p) = plan(boss, &t, ns, all, &zones, size)? else { return Ok(false) };
    let c = &t.chunks[p.chunk];
    let (_, one) = size_at(boss, &t, ns, &c.shard)?;
    let min = c.lo.clone();
    if let Some(m) = middle(boss, &t, ns, c, Some((size / one).max(1)))? {
        divide(boss, &t, c, &[m])?;
        let t = boss.sharded(ns)?;
        give(boss, &t, ns, t.at(&min), &p.to, false)?;
    } else {
        give(boss, &t, ns, c, &p.to, false)?;
    }
    Ok(true)
}
fn mode(srv: &Server) -> Res<String> {
    Ok(state::one(&srv.db, "config.settings", "balancer")?.map_or("full".into(), |d| if opt_bool(&d, "stopped", false) { "off".into() } else { opt_str(&d, "mode").unwrap_or("full").into() }))
}
/// Is it the time of day at which the balancer may work?
fn open(srv: &Server) -> Res<bool> {
    if mode(srv)? != "full" {
        return Ok(false);
    }
    let Some(d) = state::one(&srv.db, "config.settings", "balancer")? else { return Ok(true) };
    let w = opt_doc(&d, "activeWindow");
    let at = |k: &str| opt_str(w, k).and_then(|s| s.split_once(':')).and_then(|(h, m)| Some(h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?));
    let (Some(a), Some(b)) = (at("start"), at("stop")) else { return Ok(true) };
    let now = crate::base::clock::now_ms() / 60_000 % 1440;
    Ok(if a <= b { a <= now && now < b } else { now >= a || now < b })
}
fn round(srv: &Arc<Server>) -> Res<bool> {
    let boss = Boss::new(srv)?;
    let all = shards(&boss)?;
    if all.len() < 2 {
        return Ok(false);
    }
    let mut did = false;
    for d in boss.rows("collections", EMPTY)? {
        if !srv.db.log.can_write() || crate::base::stop::stopped() || !open(srv)? {
            break;
        }
        let ns = opt_str(&d, "_id").unwrap_or("");
        if opt_bool(&d, "noBalance", false) || opt_bool(&d, "unsplittable", false) || ns.starts_with("config.") {
            continue;
        }
        match tend(&boss, ns, &all) {
            Ok(x) => did |= x,
            Err(e) => crate::base::report::say('W', "SHARDING", &format!("balancing {ns}: {}", e.in_log())),
        }
    }
    Ok(did)
}
/// For as long as the server runs.
pub fn run(srv: &Arc<Server>) {
    let me = &srv.cluster().balancer;
    let mut wait = SOON;
    while !crate::base::stop::stopped() {
        let until = std::time::Instant::now() + wait;
        while std::time::Instant::now() < until && !crate::base::stop::stopped() {
            crate::base::waits::pause(Duration::from_millis(200));
        }
        wait = SOON;
        work::begin(false, None, vec![]);
        if !srv.db.log.can_write() || !open(srv).unwrap_or(false) {
            continue;
        }
        me.busy.store(true, SeqCst);
        // whoever stops it now sees that it is at work
        let r = if open(srv).unwrap_or(false) { round(srv) } else { Ok(false) };
        me.busy.store(false, SeqCst);
        me.rounds.fetch_add(1, Relaxed);
        if !matches!(r, Ok(true)) {
            wait = LATER;
        }
    }
}

// ---- commands ----

pub fn switch(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let boss = Boss::new(cx.srv)?;
    let on = cx.name == "balancerStart";
    let put = |f: &dyn Fn(&mut Vec<u8>)| doc(|o| o.doc("$set", &doc(f)));
    boss.write(&set(
        "settings",
        &with_id("balancer"),
        &put(&|o| {
            o.str("mode", if on { "full" } else { "off" });
            o.bool("stopped", !on);
        }),
    ))?;
    boss.write(&set("settings", &with_id("automerge"), &put(&|o| o.bool("enabled", on))))?;
    while !on && cx.srv.cluster().balancer.busy.load(SeqCst) {
        work::look()?;
        crate::base::waits::pause(Duration::from_millis(20));
    }
    Ok(())
}
pub fn status(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let b = &cx.srv.cluster().balancer;
    o.str("mode", &mode(cx.srv)?);
    o.bool("inBalancerRound", b.busy.load(Relaxed));
    o.i64("numBalancerRounds", b.rounds.load(Relaxed));
    o.i64("term", cx.srv.repl.as_ref().map_or(0, |r| r.term()) as i64);
    Ok(())
}
pub fn compliant(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    let boss = Boss::new(cx.srv)?;
    let Some(t) = boss.route(ns)?.table.filter(|t| !t.whole) else { return err(NAMESPACE_NOT_SHARDED, format!("Collection unsharded or undefined :: {ns}")) };
    let size = chunk_size(&boss, &t)?;
    let zones = ranges(&boss, &t, ns)?;
    let split = zones.iter().any(|r| [&r.lo, &r.hi].iter().any(|at| t.at(at).lo != **at && **at < t.key.bound(&t.at(at).max)));
    let why = plan(&boss, &t, ns, &shards(&boss)?, &zones, size)?.map(|p| p.why).or(split.then_some(Why::Zone));
    // what no other shard may have stays there, and is no less in the way
    let goes: Vec<String> = shards(&boss)?.into_iter().filter(|s| s.draining).map(|s| s.id).collect();
    let why = why.or(t.chunks.iter().any(|c| goes.iter().any(|g| *c.shard == **g)).then_some(Why::Draining));
    o.f64("chunkSize", size as f64 / MB as f64);
    o.bool("balancerCompliant", why.is_none());
    if let Some(w) = why {
        o.str("firstComplianceViolation", ["draining", "zoneViolation", "chunksImbalance"][w as usize]);
    }
    Ok(())
}
/// configureCollectionBalancing
pub fn configure(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    cx.fields(&[("chunkSize", "n"), ("defragmentCollection", "b"), ("enableAutoMerger", "b"), ("enableBalancing", "b")])?;
    if opt_bool(cx.body, "defragmentCollection", false) {
        return err(NOT_IMPLEMENTED, "defragmentCollection is not supported: this server's storage does not depend on how many chunks there are");
    }
    let boss = Boss::new(cx.srv)?;
    if boss.route(ns)?.table.is_none_or(|t| t.whole) {
        return err(NAMESPACE_NOT_SHARDED, format!("Expected to match one doc for query {{ _id: \"{ns}\" }}"));
    }
    let size = get(cx.body, b"chunkSize").map(|_| opt_int(cx.body, "chunkSize", 0));
    if let Some(n) = size.filter(|n| *n != 0 && !(1..=1024).contains(n)) {
        return err(INVALID_OPTIONS, format!("Chunk size '{n}' out of range [1MB, 1GB]"));
    }
    let (on, merge) = (get(cx.body, b"enableBalancing"), get(cx.body, b"enableAutoMerger"));
    let sets = doc(|o| {
        if let Some(n) = size.filter(|n| *n > 0) {
            o.i64("maxChunkSizeBytes", n * MB);
        }
        on.iter().for_each(|e| o.bool("noBalance", !e.truthy()));
        merge.iter().for_each(|e| o.bool("enableAutoMerge", e.truthy()));
    });
    let u = doc(|o| {
        if !is_empty(&sets) {
            o.doc("$set", &sets);
        }
        if size == Some(0) {
            o.doc("$unset", &doc(|o| o.i32("maxChunkSizeBytes", 1)));
        }
    });
    if is_empty(&u) {
        return Ok(());
    }
    boss.write(&alter("collections", &with_id(ns), &u)).map(|_| ())
}
/// This server never marks a chunk as one that cannot move.
pub fn clear_flag(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    let boss = Boss::new(cx.srv)?;
    named(&boss.sharded(ns)?, cx.body).map(|_| ())
}
/// mergeAllChunksOnShard: neighbours become one, if a read of the past cannot tell them apart any more.
pub fn merge_all(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    const PAST: u64 = 300;
    let ns = cx.arg.as_str().unwrap_or("");
    let Some(at) = opt_str(cx.body, "shard") else { return err(IDL_FAILED_TO_PARSE, "BSON field 'mergeAllChunksOnShard.shard' is missing but a required field") };
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, ns)?;
    let t = boss.sharded(ns)?;
    let zones = ranges(&boss, &t, ns)?;
    let old = (crate::base::clock::now_ms() as u64 / 1000).saturating_sub(PAST);
    let good = |c: &Chunk| *c.shard == *at && c.since >> 32 < old;
    for run in t.chunks.chunk_by(|a, b| good(a) && good(b) && zone_of(&zones, a) == zone_of(&zones, b)).filter(|r| r.len() > 1) {
        // each time with what the last one left
        let t = boss.sharded(ns)?;
        let some: Vec<&Chunk> = t.chunks.iter().filter(|c| c.lo >= run[0].lo && c.lo <= run.last().unwrap().lo).collect();
        join(&boss, &t, &some)?;
    }
    Ok(())
}

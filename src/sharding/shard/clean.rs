//! Removes what moves have left behind.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{Cx, Server};
use crate::commands::{params, state};
use crate::sharding::mesh::{self, Set, no_write_error};
use crate::sharding::route::Key;
use crate::storage::oplog;
use crate::types::bson::*;
use super::moved::tend_moved;
use super::{Ends, RANGES, TOP, of, put_majority, ranges};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Does what is left over from moves, for as long as the server runs.
pub fn run(srv: &Arc<Server>) {
    let mut since: HashMap<String, Instant> = HashMap::new();
    let mut old = Instant::now();
    let mut temps = Temps::default();
    while !crate::base::stop::stopped() {
        srv.db.window.go_along(&srv.db.log);
        crate::base::waits::pause(Duration::from_millis(500));
        if !srv.db.log.can_write() {
            since.clear();
            temps = Temps::default();
            continue;
        }
        if let Err(e) = temps.tend(srv)
            && !mesh::lost(e.code)
            && !mesh::deposed(e.code)
        {
            crate::base::report::say('W', "SHARDING", &format!("removing what an $out left: {}", e.in_log()));
        }
        if let Err(e) = crate::sharding::prepare::tend(srv)
            && !mesh::lost(e.code)
            && !mesh::deposed(e.code)
        {
            crate::base::report::say('W', "SHARDING", &format!("transactions over several shards: {}", e.in_log()));
        }
        if let Err(e) = tend_moved(srv, &mut old)
            && !mesh::deposed(e.code)
        {
            crate::base::report::say('W', "SHARDING", &format!("records of moved documents: {}", e.in_log()));
        }
        let Ok(all) = ranges(srv, "") else { continue };
        for d in all {
            if let Err(e) = clean(srv, &d, &mut since)
                && !mesh::lost(e.code)
                && !mesh::deposed(e.code)
            {
                crate::base::report::say('W', "SHARDING", &format!("cleaning up after a move: {}", e.in_log()));
            }
        }
    }
}

/// Collections that a router made for an $out to fill. They stay when the router ends in the middle of that.
#[derive(Default)]
struct Temps {
    looked: Option<Instant>,
    /// How many documents each had, and since when.
    known: HashMap<String, (usize, Instant)>,
}
impl Temps {
    /// For how long nothing has come to one that nobody fills any more.
    const IDLE: Duration = Duration::from_secs(if cfg!(feature = "tiny-segments") { 30 } else { 3600 });
    fn tend(&mut self, srv: &Server) -> Res<()> {
        if self.looked.is_some_and(|t| t.elapsed() < Temps::IDLE / 10) {
            return Ok(());
        }
        self.looked = Some(Instant::now());
        let now: Vec<(String, usize)> = srv.db.colls().iter().filter(|c| crate::pipeline::stages::out::filled(&c.ns, true)).filter_map(|c| Some((c.ns.to_string(), c.look().ok()?.ids.count as usize))).collect();
        self.known.retain(|k, x| now.iter().any(|(n, count)| n == k && *count == x.0));
        for (ns, n) in now {
            let (_, since) = *self.known.entry(ns.clone()).or_insert((n, Instant::now()));
            if since.elapsed() < Temps::IDLE {
                continue;
            }
            // it may be about to take the place of another one
            work::begin(false, None, vec![]);
            let named = doc(|o| {
                o.str("find", "ddl");
                o.doc("filter", &doc(|o| o.str("from", &ns)));
                o.i32("limit", 1);
                o.str("$db", "config");
            });
            if mesh::batch(&srv.cluster().config()?.ask(&named, mesh::PATIENCE)?).next().is_none() {
                srv.db.drop_coll(&ns)?;
            }
        }
        Ok(())
    }
}

fn clean(srv: &Arc<Server>, d: &[u8], since: &mut HashMap<String, Instant>) -> Res<()> {
    let m = srv.cluster();
    let id = opt_str(d, "_id").unwrap_or("");
    let name = || -> Res<Option<String>> { Ok(srv.db.catalog()?.colls.values().find(|c| of(d, &c.uuid)).map(|c| c.ns.to_string())) };
    let found = name()?;
    let ns = found.as_deref().or(opt_str(d, "nss")).unwrap_or("");
    let uuid = get(d, b"uuid").map_or(EMPTY, |u| u.v);
    let _one = m.shard.cleaning.lock().unwrap();
    // it may have gone while this waited
    if state::one(&srv.db, RANGES, id)?.is_none() {
        return Ok(());
    }
    work::begin(false, None, vec![]);
    let (r, pending) = m.shard.ask(srv, ns, None, Ends::Nothing)?;
    // documents that are on their way here belong to nobody yet
    if pending.is_some() {
        return Ok(());
    }
    // it has got another name while that was asked for
    if name()? != found {
        return Ok(());
    }
    // whoever fetches these has been given up
    let take = m.shard.takes.lock().unwrap().get(id).cloned();
    if take.is_some_and(|t| !t.over()) {
        return Ok(());
    }
    let me = m.shard.name(srv)?;
    let t = r.table.as_ref().filter(|t| get(d, b"uuid").is_some_and(|u| u.v == t.uuid));
    let Some(t) = t else {
        // it may have become a collection without a shard key, and all of it is here
        let home = r.table.is_none() && r.home.as_ref().is_some_and(|h| h.primary == me);
        // the collection was dropped; what is left here of it goes as well
        if !home
            && let Some(c) = srv.db.coll(ns)?
            && get(d, b"uuid").is_some_and(|u| u.v[5..] == c.uuid)
        {
            // queries that began before the move may still read it
            if m.shard.in_use_anywhere(srv, ns, uuid, &[], &[])? {
                return Ok(());
            }
            // it lives on elsewhere, or its end has been told of
            oplog::hidden(true);
            let r = srv.db.drop_coll(ns);
            oplog::hidden(false);
            r?;
        }
        return state::keep(&srv.db, RANGES, id, None);
    };
    let (lo, hi) = (t.key.bound(opt_doc(d, "min")), t.key.below(opt_doc(d, "max")));
    let foreign: Vec<&crate::sharding::route::Chunk> = t.chunks.iter().filter(|c| *c.shard != *me && c.lo < hi && t.key.below(&c.max) > lo).collect();
    if !foreign.is_empty() {
        // queries that began before the move may still read these
        let from = *since.entry(id.into()).or_insert_with(Instant::now);
        if opt_str(d, "whenToClean") != Some("now") && (from.elapsed().as_secs() as i64) < params::int("orphanCleanupDelaySecs") {
            return Ok(());
        }
        for c in &foreign {
            if m.shard.in_use_anywhere(srv, ns, uuid, &c.lo, &t.key.below(&c.max))? {
                return Ok(());
            }
        }
        let own = own_set(srv)?;
        // What an earlier version moved away lacks the documents at the very top, which then are only here. They stay, and are found
        // again when the last chunk comes back
        let top = opt_bool(d, TOP, false);
        for c in foreign {
            let min = if c.lo > lo { &c.min[..] } else { opt_doc(d, "min") };
            let max = if t.key.below(&c.max) < hi { &c.max[..] } else { opt_doc(d, "max") };
            if !top && t.key.is_top(max) {
                let n = at_top(&own, ns, &t.key, min, max)?;
                if n > 0 {
                    crate::base::report::say('W', "SHARDING", &format!("{n} documents of {ns} with a MaxKey as their whole shard key were not moved by an earlier version. They stay here, and are found again once moveChunk has brought the last chunk back to {me}"));
                }
                delete_below(&own, ns, &t.key, min, max)?;
            } else {
                delete_range(&own, ns, &t.key, min, max)?;
            }
        }
    }
    since.remove(id);
    m.shard.slot(ns).cleaned.fetch_max(srv.db.log.clock(), AcqRel);
    m.shard.stale(ns);
    state::keep(&srv.db, RANGES, id, None)
}
/// Removes what moves have left here of documents with one of these _ids, which are somewhere else now and come back, perhaps with another
/// shard key. Nothing goes that is this shard's, is on its way here, or may still be read. Says whether any went.
pub fn clear(srv: &Server, ns: &str, ids: &[V]) -> Res<bool> {
    let m = srv.cluster();
    let Some(c) = srv.db.coll(ns)? else { return Ok(false) };
    if ranges(srv, ns)?.next().is_none() {
        return Ok(false);
    }
    let _one = m.shard.cleaning.lock().unwrap();
    let (r, me) = (m.shard.ask(srv, ns, None, Ends::Nothing)?.0, m.shard.name(srv)?);
    let Some(t) = r.sharded() else { return Ok(false) };
    let uuid = &binary(4, &c.uuid)[..];
    let coming: Vec<_> = m.shard.takes.lock().unwrap().values().filter(|t| t.fills(ns)).cloned().collect();
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let (own, mut any) = (own_set(srv)?, false);
    for id in ids {
        let q = doc(|o| o.raw(id.t, b"_id", &id.b));
        let d = own.ask(
            &doc(|o| {
                o.str("find", coll);
                o.doc("filter", &q);
                o.i32("limit", 1);
                o.str("$db", db);
            }),
            Duration::from_secs(60),
        )?;
        let Some(k) = mesh::batch(&d).next().filter(|d| !coming.iter().any(|t| t.brings(d))).and_then(|d| t.key.of(d).ok()) else { continue };
        let at = t.at(&k);
        if *at.shard == *me || m.shard.in_use_anywhere(srv, ns, uuid, &at.lo, &t.key.below(&at.max))? {
            continue;
        }
        delete_in(&own, ns, &t.key, &at.min, &at.max, &q)?;
        any = true;
    }
    Ok(any)
}
/// The same, for a router that brings a document here.
pub(super) fn clear_for(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ids: Vec<V> = get(cx.body, b"ids").iter().flat_map(|a| a.items()).map(|e| V::own(e.t, e.v.to_vec())).collect();
    o.bool("yes", clear(cx.srv, cx.arg.as_str().unwrap_or(""), &ids)?);
    Ok(())
}
/// How many documents of the collection are here that belong to other shards, whether or not they are yet to come or to go.
pub fn orphans(srv: &Server, ns: &str) -> Res<i64> {
    let some: Vec<Vec<u8>> = super::place::apart(|| ranges(srv, ns).map(Iterator::collect))?;
    let Some((db, coll)) = ns.split_once('.').filter(|_| !some.is_empty()) else { return Ok(0) };
    work::pool()?;
    let m = srv.cluster();
    let (r, me) = (m.shard.known(srv, ns)?, m.shard.name(srv)?);
    let Some(t) = r.sharded() else { return Ok(0) };
    let mut all: Vec<(Vec<u8>, Vec<u8>)> = vec![];
    for d in &some {
        let (lo, hi) = (t.key.bound(opt_doc(d, "min")), t.key.below(opt_doc(d, "max")));
        for c in t.chunks.iter().filter(|c| *c.shard != *me && c.lo < hi && t.key.below(&c.max) > lo) {
            let min = if c.lo > lo { &c.min[..] } else { opt_doc(d, "min") };
            let max = if t.key.below(&c.max) < hi { &c.max[..] } else { opt_doc(d, "max") };
            all.push((min.to_vec(), max.to_vec()));
        }
    }
    if all.is_empty() {
        return Ok(0);
    }
    let body = doc(|o| {
        o.str("count", coll);
        put_ranges(o, &t.key, &all);
        o.str("$db", db);
    });
    Ok(opt_int(&own_set(srv)?.ask(&body, Duration::from_secs(3600))?, "n", 0))
}
/// This very server, for commands it sends itself.
pub fn own_set(srv: &Server) -> Res<Arc<Set>> {
    let host = srv.repl.as_ref().and_then(|r| r.own_host());
    let host = host.unwrap_or_else(|| format!("127.0.0.1:{}", srv.port));
    srv.cluster().another(mesh::OWN, &format!("{}/{host}", srv.repl.as_ref().map_or("none", |r| &r.name)))
}
pub fn put_range(o: &mut Vec<u8>, key: &Key, min: &[u8], max: &[u8]) {
    put_ranges(o, key, &[(min.to_vec(), max.to_vec())]);
}
fn put_ranges(o: &mut Vec<u8>, key: &Key, all: &[(Vec<u8>, Vec<u8>)]) {
    let r = o.begin_el(DOC, b"_range");
    o.doc("key", &key.doc);
    let a = o.begin_el(ARRAY, b"ranges");
    for (i, (min, max)) in all.iter().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        o.doc("min", min);
        o.doc("max", max);
        o.end(x);
    }
    o.end(a);
    o.end(r);
}
pub fn delete_range(own: &Arc<Set>, ns: &str, key: &Key, min: &[u8], max: &[u8]) -> Res<()> {
    delete_in(own, ns, key, min, max, EMPTY)
}
/// The same without the documents that have a MaxKey in each field of the key.
pub fn delete_below(own: &Arc<Set>, ns: &str, key: &Key, min: &[u8], max: &[u8]) -> Res<()> {
    delete_in(own, ns, key, min, max, &doc(|o| o.raw(ARRAY, b"$nor", &V::array([V::own(DOC, key.at_top())]).b)))
}
/// How many of those there are in this range, which ends at the top.
pub fn at_top(own: &Arc<Set>, ns: &str, key: &Key, min: &[u8], max: &[u8]) -> Res<i64> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let body = doc(|o| {
        o.str("count", coll);
        o.doc("query", &key.at_top());
        put_range(o, key, min, max);
        o.str("$db", db);
    });
    Ok(opt_int(&own.ask(&body, Duration::from_secs(3600)).and_then(mesh::good)?, "n", 0))
}
/// Deletes those that match, without a word to change streams.
fn delete_in(own: &Arc<Set>, ns: &str, key: &Key, min: &[u8], max: &[u8], q: &[u8]) -> Res<()> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    own.ask(
        &doc(|o| {
            o.str("delete", coll);
            let a = o.begin_el(ARRAY, b"deletes");
            let d = o.begin_el(DOC, b"0");
            o.doc("q", q);
            o.i32("limit", 0);
            o.end(d);
            o.end(a);
            put_range(o, key, min, max);
            o.bool("_quiet", true);
            put_majority(o);
            o.str("$db", db);
        }),
        Duration::from_secs(3600),
    )
    .and_then(no_write_error)
}

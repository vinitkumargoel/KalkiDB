//! Splitting, merging and moving chunks.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::Cx;
use crate::language::query;
use crate::sharding::route::Table;
use crate::sharding::{mesh, moving, shard};
use crate::types::bson::*;
use crate::types::show::json;
use super::collections::{check_ns, put_chunk};
use super::{Boss, Fetch, Hold, LONG, SHORT, may_take, now_ts, range, unset, with_id};
use std::time::{Duration, Instant};

// ---- chunks ----

/// The chunk that a command names by a document or by its bounds.
pub fn named<'t>(t: &'t Table, b: &[u8]) -> Res<&'t crate::sharding::route::Chunk> {
    if let Some(f) = get(b, b"find").filter(|e| e.t == DOC) {
        let m = query::parse(f.v)?;
        if !t.pinned(&m) || t.key.fields.iter().any(|(p, _)| get_path(f.v, p.s.as_bytes()).is_some_and(|e| e.t == ARRAY)) {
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
        return if c.lo == lo && t.key.bound(&c.max) == t.key.bound(v[1].v) { Ok(c) } else { err(656452, format!("no chunk found with the shard key bounds [{},{})", json(&v[0]), json(&v[1]))) };
    }
    bad("need to specify find, bounds or middle")
}
/// Checks how a command names a chunk: in one way only.
fn one_way(b: &[u8], code: i32, find: &str) -> Res<()> {
    let has = |k: &str| get(b, k.as_bytes()).is_some_and(|e| matches!(e.t, DOC | ARRAY) && !is_empty(e.v));
    match (has("find"), has("bounds"), has("middle")) {
        (true, true, _) => err(code, format!("cannot specify bounds and {find} at the same time")),
        (true, _, true) => err(code, "cannot specify find and middle together"),
        (_, true, true) => err(code, "cannot specify bounds and middle together"),
        (false, false, false) if find == "query" => err(code, "need to specify query or bounds"),
        (false, false, false) => err(code, "need to specify find/bounds or middle"),
        _ => Ok(()),
    }
}
pub(super) fn fits(t: &Table, d: &[u8]) -> Res<()> {
    if iter(d).map(|e| e.key).eq(iter(&t.key.doc).map(|e| e.key)) {
        Ok(())
    } else {
        bad(format!("{} does not have the fields of the shard key {}", json(&El { t: DOC, key: b"", v: d }), json(&El { t: DOC, key: b"", v: &t.key.doc })))
    }
}
/// The document of a chunk, with other bounds and a new version.
pub(super) fn cut(boss: &Boss, t: &Table, c: &crate::sharding::route::Chunk, f: impl Fn(&El, &mut Vec<u8>) -> bool) -> Res<Vec<u8>> {
    let q = doc(|o| {
        o.raw(BIN, b"uuid", &t.uuid);
        o.doc("min", &c.min);
    });
    let Some(d) = boss.rows("chunks", &q)?.into_iter().next() else { return err(STALE_CONFIG, "the chunk is gone") };
    Ok(doc(|o| {
        for e in iter(&d) {
            if !f(&e, o) {
                o.el(&e);
            }
        }
    }))
}
pub(super) fn split(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, ns)?;
    let t = boss.sharded(ns)?;
    one_way(cx.body, 0, "find")?;
    let (c, mid) = match get(cx.body, b"middle") {
        Some(m) if m.t == DOC => {
            if fits(&t, m.v).is_err() || iter(m.v).any(|e| e.t == ARRAY) {
                return err(0, format!("new split key {} is not valid for shard key pattern {}", json(&m), json(&El { t: DOC, key: b"", v: &t.key.doc })));
            }
            let c = t.at(&t.key.bound(m.v));
            (c, m.v.to_vec())
        }
        _ => {
            let c = named(&t, cx.body).map_err(|e| if e.code == BAD_VALUE { Err { code: 0, ..e } } else { e })?;
            let Some(m) = middle(&boss, &t, ns, c, None)? else { return err(CANNOT_SPLIT, "unable to find median in chunk because chunk is indivisible.") };
            (c, m)
        }
    };
    let at = t.key.bound(&mid);
    if at == c.lo {
        return Ok(()); // it is split there already
    }
    divide(&boss, &t, c, &[mid])
}
/// The bound in the middle of a chunk's documents, or behind the first `after`: none, when it has hardly more.
pub fn middle(boss: &Boss, t: &Table, ns: &str, c: &crate::sharding::route::Chunk, after: Option<i64>) -> Res<Option<Vec<u8>>> {
    // nothing is above the highest bound, so what has it as its key stays with what comes before
    Ok(half(boss, t, ns, c, after)?.filter(|m| t.key.bound(m) != t.key.bound(&t.key.end(true))))
}
fn half(boss: &Boss, t: &Table, ns: &str, c: &crate::sharding::route::Chunk, after: Option<i64>) -> Res<Option<Vec<u8>>> {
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
    let first = |d: Vec<u8>| mesh::batch(&d).map(|d| t.key.bound_of(d)).collect::<Res<Vec<_>>>();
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
pub fn divide(boss: &Boss, t: &Table, c: &crate::sharding::route::Chunk, at: &[Vec<u8>]) -> Res<()> {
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
pub(super) fn merge(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let boss = Boss::new(cx.srv)?;
    let _one = Hold::new(cx.srv, ns)?;
    let t = boss.sharded(ns)?;
    let v: Vec<El> = get(cx.body, b"bounds").iter().flat_map(|a| a.items()).collect();
    if v.len() != 2 {
        return bad("bounds has to be an array of two documents");
    }
    let (lo, hi) = (t.key.bound(v[0].v), t.key.bound(v[1].v));
    let some: Vec<_> = t.chunks.iter().filter(|c| c.lo >= lo && c.lo < hi).collect();
    if some.is_empty() || some[0].lo != lo || t.key.bound(&some.last().unwrap().max) != hi {
        return err(ILLEGAL_OPERATION, format!("could not merge chunks, collection {ns} does not contain chunks with these bounds"));
    }
    if some.iter().any(|c| c.shard != some[0].shard) {
        return err(ILLEGAL_OPERATION, format!("could not merge chunks, collection {ns} has chunks between these bounds on more than one shard"));
    }
    if some.len() == 1 {
        return Ok(());
    }
    join(&boss, &t, &some)
}
/// Makes neighbours on one shard one chunk.
pub fn join(boss: &Boss, t: &Table, some: &[&crate::sharding::route::Chunk]) -> Res<()> {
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
pub(super) fn move_chunk(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.arg.as_str().unwrap_or("");
    check_ns(ns)?;
    let start = Instant::now();
    let boss = Boss::new(cx.srv)?;
    let one = Hold::new(cx.srv, ns)?;
    let t = boss.sharded(ns)?;
    let to = opt_str(cx.body, if cx.name == "moveRange" { "toShard" } else { "to" });
    let Some(to) = to else { return err(IDL_FAILED_TO_PARSE, format!("BSON field '{}.to' is missing but a required field", cx.name)) };
    may_take(&boss, to).map_err(|e| if e.code == SHARD_NOT_FOUND { Err { msg: format!("Could not find destination shard :: caused by :: {}", e.msg), ..e } } else { e })?;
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
        if let (Some(a), Some(b)) = (&min, &max)
            && t.key.bound(b.v) > t.key.bound(&c.max)
        {
            return err(11089203, format!("Range with bounds [{}, {}) is not contained within a single chunk.", json(a), json(b)));
        }
        if *c.shard == *to {
            o.i32("millis", start.elapsed().as_millis() as i32);
            return Ok(());
        }
        let mut at: Vec<Vec<u8>> = [min, max].into_iter().flatten().map(|e| e.v.to_vec()).filter(|m| t.key.bound(m) > c.lo && t.key.bound(m) < t.key.bound(&c.max)).collect();
        at.dedup();
        if !at.is_empty() {
            divide(&boss, &t, c, &at)?;
        }
        boss.sharded(ns)?
    } else {
        one_way(cx.body, INVALID_OPTIONS, "query")?;
        t
    };
    let c = if cx.name == "moveRange" {
        match get(cx.body, b"min") {
            Some(m) => t.at(&t.key.bound(m.v)),
            None => &t.chunks[t.chunks.partition_point(|c| c.lo < t.key.bound(opt_doc(cx.body, "max"))).max(1) - 1],
        }
    } else {
        named(&t, cx.body)?
    };
    let from = c.shard.to_string();
    let now = opt_bool(cx.body, "waitForDelete", false) || opt_bool(cx.body, "_waitForDelete", false);
    let min = t.key.bound(&c.min);
    let end = Instant::now() + mesh::PATIENCE;
    let mut r = give(&boss, &t, ns, c, to, now);
    while let Err(e) = &r
        && (mesh::lost(e.code) || mesh::deposed(e.code) || e.code == CONFLICTING_OPERATION_IN_PROGRESS || e.code == COMMAND_FAILED && e.msg.starts_with(moving::AWAY))
        && cx.srv.db.log.can_write()
        && Instant::now() < end
    {
        // a shard died, and most come back or have another primary soon; should the chunk have moved after all, it stays there
        crate::base::waits::pause(Duration::from_millis(200));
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
            crate::base::waits::pause(Duration::from_millis(50));
        }
    }
    o.i32("millis", start.elapsed().as_millis() as i32);
    Ok(())
}
/// Moves a chunk to another shard. `now`: what stays behind goes at once. Gives the id of the mark for that.
pub fn give(boss: &Boss, t: &Table, ns: &str, c: &crate::sharding::route::Chunk, to: &str, now: bool) -> Res<String> {
    let from = c.shard.to_string();
    if from == to {
        return Ok(String::new());
    }
    let op = boss.begin(ns, vec![from.clone()])?;
    let mark = op.mark(&from, ns, &t.uuid, &c.min, &c.max, now, false)?;
    let f = Fetch { ns: ns.into(), into: None, from: from.clone(), to: to.into(), uuid: t.uuid.clone(), range: range(&t.key.doc, &[(&c.min, &c.max)], true) };
    op.fetch(&[f], false)?;
    if op.top.load(std::sync::atomic::Ordering::Relaxed) && t.key.is_top(&c.max) {
        // the documents at the very top have come over as well, so they can go here
        op.mark(&from, ns, &t.uuid, &c.min, &c.max, now, true)?;
    }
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
    op.commit(&[put_chunk(&new)], Some((v, V::new(OID, &t.epoch)))).map(|_| mark)
}

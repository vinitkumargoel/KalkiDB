//! `$vectorSearch`. The bits kept of all vectors tell which documents may be among the nearest, and only these are compared. Without
//! them, for `exact`, and with a filter, all documents are.
use super::{Best, Hit, scan};
use crate::base::crew::{self, Crew, Slice};
use crate::base::err::*;
use crate::base::work::{self, Mem};
use crate::engine::exec::{Cursor, Limits, Run};
use crate::pipeline::{env::Env, shared::{SHARED, SLICE}, stage::Sink};
use crate::search::{def::VectorDef, text, vector};
use crate::storage::search_defs::Info;
use crate::storage::store::{Coll, Data};
use crate::storage::vectors::{self, Lowest, Ready, Spec};
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};

/// The most results, and candidates.
const MOST_CANDIDATES: i64 = 10_000;

pub(super) struct Nearest {
    pub(super) index: String,
    path: String,
    query: Vec<u8>,
    limit: usize,
    /// Are the nearest wanted for sure? Otherwise one may be passed over now and then.
    exact: bool,
    filter: Option<Vec<u8>>,
}
impl Nearest {
    pub(super) fn parse(a: &[u8]) -> Res<Nearest> {
        if let Some(x) = iter(a).find(|x| ![&b"index"[..], b"path", b"queryVector", b"numCandidates", b"limit", b"filter", b"exact"].contains(&x.key)) {
            return bad(format!("$vectorSearch: '{}' is not supported", String::from_utf8_lossy(x.key)));
        }
        let text = |k: &str| opt_str(a, k).map_or_else(|| bad(format!("$vectorSearch needs '{k}', a string")), |s| Ok(s.to_string()));
        let exact = opt_bool(a, "exact", false);
        let limit = opt_int(a, "limit", 0);
        if !(1..=MOST_CANDIDATES).contains(&limit) {
            return bad(format!("$vectorSearch: 'limit' must be from 1 to {MOST_CANDIDATES}"));
        }
        // how many have to be compared shows on the way, so this only has to make sense
        match get(a, b"numCandidates") {
            Some(n) if !exact && (!n.is_num() || !(limit..=MOST_CANDIDATES).contains(&n.whole())) => return bad(format!("$vectorSearch: 'numCandidates' must be from 'limit' to {MOST_CANDIDATES}")),
            None if !exact => return bad("$vectorSearch needs 'numCandidates', or exact: true"),
            _ => {}
        }
        let Some(q) = get(a, b"queryVector") else { return bad("$vectorSearch needs 'queryVector'") };
        let query = doc(|o| o.raw(q.t, b"v", q.v));
        let filter = match get(a, b"filter") {
            None => None,
            Some(f) if f.t == DOC => Some(f.v.to_vec()),
            Some(_) => return bad("$vectorSearch: 'filter' must be a document"),
        };
        Ok(Nearest { index: text("index")?, path: text("path")?, query, limit: limit as usize, exact, filter })
    }
    pub(super) fn run(&self, env: &mut Env, c: &Arc<Coll>, coll: &str, index: &Info, mem: &mut Mem, sink: &mut Sink) -> Res<()> {
        let def = VectorDef::parse(&index.definition)?;
        let Some(&(_, dims, similarity)) = def.vectors.iter().find(|v| v.0 == self.path) else {
            return bad(format!("$vectorSearch: '{}' is not a vector field of the index '{}'", self.path, self.index));
        };
        let q = vector::query(&get(&self.query, b"v").unwrap_or(El::MISSING), dims, similarity)?;
        let filter = self.filter.as_deref().filter(|f| !is_empty(f));
        if let Some(f) = filter {
            allowed(f, &def.filters)?;
        }
        let near = Near { asked: vector::Asked::new(q, similarity), path: &self.path, dims };
        let mut best = Best::new(self.limit, vec![]);
        let whole = filter.is_none();
        if !(whole && !self.exact && near.by_bits(env, c, &mut best, mem)? || whole && near.shared(env, c, &mut best, mem)?) {
            let (mut at, mut v) = (0, vec![]);
            scan(env, coll, filter, &mut |d| {
                near.each(d, &mut v, &mut |score| {
                    // only what may still be among the best is worth a copy
                    if score > best.floor {
                        best.add(score, at, d, None, mem)?;
                        at += 1;
                    }
                    Ok(())
                })
            })?;
        }
        best.give("vectorSearchScore", env, mem, sink)
    }
}
/// What documents are compared with.
struct Near<'a> {
    asked: vector::Asked,
    path: &'a str,
    dims: usize,
}
impl Near<'_> {
    /// Gives the score of each vector in a document.
    fn each(&self, d: &[u8], v: &mut Vec<f64>, f: &mut dyn FnMut(f64) -> Res<()>) -> Res<()> {
        work::spend(1 + self.dims / 64)?;
        for x in text::values_of(d, self.path) {
            if vector::read(&x, self.dims, v)
                && let Some(score) = self.asked.score(v)
            {
                f(score)?;
            }
        }
        Ok(())
    }
    /// Compares all documents of a large collection, with several threads. False: that is for one to do, and nothing has been read.
    fn shared(&self, env: &mut Env, c: &Arc<Coll>, best: &mut Best, mem: &mut Mem) -> Res<bool> {
        let mut cu = Cursor::over_all(c.clone());
        let Some(places) = cu.places(env.run)?.filter(|n| *n >= SHARED && env.run.view.is_none()) else { return Ok(false) };
        env.run.heavy()?;
        if !env.run.pooled() || work::movable() {
            return Ok(false);
        }
        env.run.count.scans += 1;
        note(env, "COLLSCAN");
        let (db, cursor, stop) = (env.db, cu.again(), Arc::new(AtomicBool::new(false)));
        let (deadline, flags) = (env.run.limits.deadline, env.run.limits.killed.iter().chain(&env.run.limits.gone).cloned().collect::<Vec<_>>());
        // the score that a hit has to reach by now: another one with the same may come before it
        let floor = AtomicU64::new(f64::NEG_INFINITY.to_bits());
        let reader = || {
            let (mut cu, mut v) = (cursor.again(), vec![]);
            let mut run = Run { limits: Limits { deadline, killed: Some(stop.clone()), ..Limits::default() }, ..Run::default() };
            let (most, floor) = (best.most, &floor);
            move |n: usize| -> Slice<(Vec<Hit>, u64)> {
                match cu.only(n * SLICE, (n + 1) * SLICE) {
                    Ok(true) => {}
                    Ok(false) => return Slice::End,
                    Err(_) => return Slice::Odd,
                }
                let (mut some, mut mem, before) = (Best::new(most, vec![]), Mem::default(), run.count.docs);
                let least = f64::from_bits(floor.load(Relaxed));
                let r = cu.each(db, &mut run, &mut |rid, d| {
                    let mut i = (rid as u64) << 16;
                    self.each(d, &mut v, &mut |score| {
                        if score > some.floor && score >= least {
                            some.add(score, i, d, None, &mut mem)?;
                        }
                        i += 1;
                        Ok(())
                    })?;
                    Ok(true)
                });
                match r.and_then(|_| some.cut(&mut mem)) {
                    Ok(()) => Slice::Done((some.hits, run.count.docs - before)),
                    Err(_) => Slice::Odd,
                }
            }
        };
        let own = crate::base::own::own();
        let helper = || {
            crate::base::own::enter(own);
            work::begin(false, deadline, flags.iter().chain([&stop]).cloned().collect());
            Box::new(reader()) as Box<dyn FnMut(usize) -> Slice<(Vec<Hit>, u64)>>
        };
        let (mut mine, mut v, mut all) = (reader(), vec![], Best::new(best.most, vec![]));
        let mut take = |n: usize, some: Option<(Vec<Hit>, u64)>| {
            match some {
                Some((hits, docs)) => {
                    env.run.count.docs += docs;
                    env.run.tick(0)?;
                    hits.into_iter().filter(|h| h.score > all.floor).collect::<Vec<_>>().into_iter().try_for_each(|h| all.take(h, mem))?;
                }
                // what went wrong there does so here, or not
                None if cu.only(n * SLICE, (n + 1) * SLICE)? => cu.each(db, env.run, &mut |rid, d| {
                    let mut i = (rid as u64) << 16;
                    self.each(d, &mut v, &mut |score| {
                        if score > all.floor {
                            all.add(score, i, d, None, mem)?;
                        }
                        i += 1;
                        Ok(())
                    })?;
                    Ok(true)
                })?,
                None => {}
            }
            floor.store(all.floor.to_bits(), Relaxed);
            Ok(true)
        };
        crew::run(&mut Crew::new(places / SLICE - 1), &stop, &helper, &mut mine, &mut take)?;
        drop((take, mine));
        *best = all;
        Ok(true)
    }
    /// Has the bits kept of all vectors (storage/vectors.rs) tell which documents may be the ones, and compares only these. False: there
    /// are none that would do, and all documents have to be compared.
    fn by_bits(&self, env: &mut Env, c: &Arc<Coll>, best: &mut Best, mem: &mut Mem) -> Res<bool> {
        let spec = Spec { path: self.path.into(), dims: self.dims, similarity: self.asked.similarity };
        let now = |run: &Run, d: &Data| run.view.as_ref().is_none_or(|v| v.is_now(c, d));
        let mut tries = 0;
        let search = loop {
            let d = c.look()?;
            if !now(env.run, &d) || tries > 64 {
                return Ok(false);
            }
            if !d.vectors.has(&spec) {
                return Ok(false);
            }
            if vectors::long(d.ids.len()) && !env.run.pooled() {
                drop(d);
                env.run.heavy()?;
                continue;
            }
            // what has changed is looked at first, and mostly that is all under this lock
            match d.vectors.search(&d, &spec, &self.asked.v) {
                Ready::Soon if d.vectors.follow(&d, &env.db.log, &mut env.run.limits.cold, tries % 4 == 3) => {
                    if let Ready::Yes(s) = d.vectors.search(&d, &spec, &self.asked.v) {
                        break s;
                    }
                }
                Ready::Soon => {}
                Ready::Yes(s) => break s,
                Ready::No => return Ok(false),
            }
            drop(d);
            tries += 1;
            env.run.tick(vectors::STEP as i64)?;
        };
        let Some(list) = candidates(env.run, c, &search, best.most, &now)? else { return Ok(false) };
        note(env, "VECTOR_SEARCH");
        self.compare(env, c, &list, best, mem, &now)
    }
    /// Compares the documents that may be among the nearest, the most promising first, until no other can be. False: too many have
    /// changed meanwhile.
    fn compare(&self, env: &mut Env, c: &Coll, list: &[(f32, u32)], best: &mut Best, mem: &mut Mem, now: &dyn Fn(&Run, &Data) -> bool) -> Res<bool> {
        const SOME: usize = 64;
        let (mut lowest, mut limit, mut v, mut gone) = (Lowest::new(best.most), f32::INFINITY, vec![], false);
        let (mut at, mut tries, similarity) = (0, 0, self.asked.similarity);
        while at < list.len() && list[at].0 <= limit {
            let some = &list[at..list.len().min(at + SOME)];
            let d = c.look()?;
            if !now(env.run, &d) {
                best.empty(mem)?;
                return Ok(false);
            }
            if tries < 3 && d.lacks(&env.db.log, some.iter().map(|x| x.1), &mut env.run.limits.cold) {
                drop(d);
                tries += 1;
                env.run.tick(0)?;
                continue;
            }
            some.iter().filter_map(|x| d.ids.off(x.1)).for_each(|off| env.db.log.soon(off));
            for (least, rid) in some {
                if *least > limit {
                    break;
                }
                let mut i = (*rid as u64) << 16;
                let first = i;
                if let Some(doc) = d.doc(&env.db.log, *rid) {
                    env.run.count.docs += 1;
                    self.each(doc, &mut v, &mut |score| {
                        i += 1;
                        limit = lowest.add(vectors::cost(score, similarity));
                        // (they don't come in the order of the records, which decides between equals)
                        if score >= best.floor { best.add(score, i, doc, None, mem) } else { Ok(()) }
                    })?;
                }
                gone |= i == first;
            }
            drop(d);
            (at, tries) = (at + some.len(), 0);
            env.run.tick(some.len() as i64)?;
        }
        // a snapshot may have become one of the past since the bits were looked at
        let past = env.run.view.is_some() && !now(env.run, &*c.look()?);
        if past || gone && lowest.limit() == f32::INFINITY {
            best.empty(mem)?;
            return Ok(false);
        }
        vectors::READS.fetch_add(1, Relaxed);
        Ok(true)
    }
}
/// What the profiler shows as the plan.
fn note(env: &mut Env, plan: &str) {
    if env.run.planned.summary.is_empty() {
        env.run.planned.summary = plan.into();
    }
}
/// The records that may be among the nearest, the most promising first. None: the bits are not there any more.
fn candidates(run: &mut Run, c: &Coll, s: &vectors::Search, most: usize, now: &(dyn Fn(&Run, &Data) -> bool + Sync)) -> Res<Option<Vec<(f32, u32)>>> {
    let (next, stop, limit) = (AtomicUsize::new(0), AtomicBool::new(false), AtomicU32::new(f32::INFINITY.to_bits()));
    let pieces = s.rows.div_ceil(vectors::REGION);
    // Looks at one piece after the other. `go` is asked under each lock whether they still hold.
    let work = |go: &mut dyn FnMut(Option<&Data>) -> Res<bool>| -> Res<Option<Near>> {
        let mut near = Near::new(most);
        while !stop.load(Relaxed) && go(None)? {
            let n = next.fetch_add(1, Relaxed);
            if n >= pieces {
                return Ok(Some(near));
            }
            let d = c.look()?;
            if !go(Some(&d))? || !d.vectors.look(s, n * vectors::REGION..s.rows.min((n + 1) * vectors::REGION), &mut near, &limit) {
                stop.store(true, Relaxed);
            }
        }
        Ok(None)
    };
    use vectors::Near;
    let mut own = || {
        let r = work(&mut |d| match d {
            Some(d) => Ok(now(run, d)),
            None => run.tick(0).map(|_| true),
        });
        // the others need not go on then
        if r.is_err() {
            stop.store(true, Relaxed);
        }
        r
    };
    // fewer are done before others would have begun
    let crew = Crew::new(if pieces < 4 { 0 } else { pieces - 1 });
    let all = if crew.helpers() == 0 { vec![own()] } else { crew::beside(crew.helpers(), &|_| work(&mut |_| Ok(true)), own) };
    drop(crew);
    Ok(all.into_iter().collect::<Res<Option<Vec<Near>>>>()?.map(Near::merge))
}
/// A filter of a `$vectorSearch` may only look at the fields its index has for that, in a few ways.
fn allowed(filter: &[u8], fields: &[String]) -> Res<()> {
    for e in iter(filter) {
        match e.key {
            b"$and" | b"$or" | b"$nor" => e.items().filter(|x| x.t == DOC).try_for_each(|x| allowed(x.v, fields))?,
            k => {
                let k = String::from_utf8_lossy(k);
                if !fields.iter().any(|f| *f == k) {
                    return bad(format!("$vectorSearch: the path '{k}' needs to be indexed as a filter field"));
                }
                if e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$")) {
                    let ok = |x: El| matches!(x.key, b"$eq" | b"$ne" | b"$gt" | b"$gte" | b"$lt" | b"$lte" | b"$in" | b"$nin" | b"$exists" | b"$not");
                    if !iter(e.v).all(ok) {
                        return bad(format!("$vectorSearch: only $eq, $ne, $gt, $gte, $lt, $lte, $in, $nin, $exists and $not may filter '{k}'"));
                    }
                }
            }
        }
    }
    Ok(())
}

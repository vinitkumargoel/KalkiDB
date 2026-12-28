//! Runs queries: cursors over a plan, and the writes that start from a query.
use crate::bson::*;
use crate::btree::Pos;
use crate::collation;
use crate::cols::{self, Pick, Reads};
use crate::err::*;
use crate::expr;
use crate::geo::Near;
use crate::geokeys::Geo;
use crate::index::{Index, NO_RID};
use crate::join::Join;
use crate::meta;
use crate::log::{self, Asked, Log};
use crate::plan::{self, Access, Choice, Plan, Want};
use crate::project::Proj;
use crate::query::{M, Path};
use crate::runs::{Runs, SORT_MEM};
use crate::search::{self, Hits};
use crate::mvcc::{Overlay, Seen, View, WAIT};
use crate::spec::Kind;
use crate::state::{self, Setting};
use crate::store::{Coll, Data, Db, Step};
use crate::waits::{self, Why};
use crate::work;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::Instant;

/// A random part of a collection that is being read.
struct Lot {
    /// So many documents are still to come. Some that were drawn may be removed before they are read: then others are.
    lacks: i64,
    drawn: HashSet<u32>,
}
impl Lot {
    /// Places to look at under one lock.
    const MOST: usize = 20_000;
    /// Draws records that were not drawn yet. None: that takes too long, as there are few documents or many unused places.
    fn draw(&mut self, d: &Data) -> Option<Vec<u32>> {
        let (n, places) = (d.ids.count, d.ids.len());
        let want = (self.lacks as usize).saturating_add(self.lacks as usize / 64 + 2);
        if n < 100 || want.saturating_mul(places) / n > Self::MOST {
            return None;
        }
        let mut picked = vec![];
        // Unused places are drawn again. It takes about places / n draws for each document, wherever those places are.
        for _ in 0..2 * want * places / n + 100 {
            let rid = d.ids.at((crate::expr::random_u64() % places as u64) as i64);
            if d.ids.off(rid).is_some() && self.drawn.insert(rid) {
                picked.push(rid);
                if picked.len() == want {
                    picked.sort_unstable();
                    return Some(picked);
                }
            }
        }
        picked.iter().for_each(|r| _ = self.drawn.remove(r));
        None
    }
    /// All records that were not drawn yet, for a collection that has become too small to draw from.
    fn rest(&mut self, d: &Data) -> Option<Vec<u32>> {
        if d.ids.len() > Self::MOST {
            return None;
        }
        let l: Vec<u32> = (0..d.ids.len()).map(|p| d.ids.at(p as i64)).filter(|r| d.ids.off(*r).is_some() && self.drawn.insert(*r)).collect();
        (!l.is_empty()).then_some(l)
    }
}
/// Limits and counters of the command being run.
pub struct Run {
    pub deadline: Option<Instant>,
    /// Documents a network thread may look at before the command moves to the pool.
    pub budget: i64,
    /// Validators have no say in what this command stores.
    pub unchecked: bool,
    /// A write has happened: the command can no longer start over elsewhere.
    /// Documents changed so far. Once there are any, the command cannot start over.
    pub changes: u64,
    pub killed: Option<Arc<AtomicBool>>,
    /// Set when the client has left. Only reading stops for that.
    pub gone: Option<Arc<AtomicBool>>,
    pub docs: u64,
    pub keys: u64,
    /// Plans that go through a whole collection, and sorts that had to see everything first.
    pub scans: u64,
    pub sorts: u64,
    /// How many documents $out or $merge added, once one of them has written any.
    pub stored: Option<i64>,
    /// Times a sort was too large for memory and wrote what it had to disk, and whether it may.
    pub spills: u64,
    pub on_disk: bool,
    pub plan: String,
    pub plan_detail: Option<Plan>,
    /// A snapshot to read, instead of the newest versions.
    pub view: Option<View>,
    /// Query settings that hold for the command.
    pub settings: Option<Arc<Setting>>,
    /// Did an index filter decide on the plan?
    pub filtered: bool,
    /// It is the first of its kind that several indexes could serve.
    pub new: Option<u64>,
    /// How well the document being given matches a $text.
    pub score: Option<f64>,
    /// Why the command may not write, if it may not.
    pub blocked: Option<Box<str>>,
    /// The collections that pipelines read, while a $lookup wants to know.
    pub reads: Option<Vec<crate::join::Read>>,
    /// Documents that were not in memory. tick() waits for them, or moves the command from a network thread to one that can.
    pub cold: log::Want,
    /// The command may yet start over for what its search finds, and notes the index it used only when it will not.
    pub trying: bool,
    /// An explain asks: the plan it shows is the one that the hint leads to.
    pub explains: bool,
    /// The collection whose documents have been counted for its columns, see `cols::prepare`.
    pub columned: Option<u32>,
}
impl Default for Run {
    fn default() -> Run {
        Run { deadline: None, budget: i64::MAX, unchecked: false, changes: 0, killed: None, gone: None, docs: 0, keys: 0, scans: 0, sorts: 0, stored: None, spills: 0, on_disk: true, plan: String::new(), plan_detail: None, view: None, settings: None, filtered: false, new: None, score: None, blocked: None, reads: None, cold: vec![], trying: false, explains: false, columned: None }
    }
}
impl Run {
    pub fn tick(&mut self, looked: i64) -> Res<()> {
        if !self.cold.is_empty() {
            self.fetch()?;
        }
        self.budget -= looked;
        if self.budget < 0 && self.changes == 0 {
            return err(OFFLOAD, "");
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return err(TIMEOUT, "operation exceeded time limit");
        }
        if self.killed.iter().chain(&self.gone).any(|k| k.load(Relaxed)) {
            return err(INTERRUPTED, "operation was interrupted");
        }
        Ok(())
    }
    #[cold]
    fn fetch(&mut self) -> Res<()> {
        if self.changes == 0 && work::movable() {
            log::ask(&mut self.cold);
            log::miss(&self.cold);
            self.cold.clear();
            return err(OFFLOAD, "");
        }
        let _wait = waits::wait(Why::Read, 0, false);
        log::fetch(&mut self.cold);
        Ok(())
    }
    /// Is this already a pool thread? Its budget starts at the largest number and never gets near zero.
    pub fn pooled(&self) -> bool {
        self.budget > i64::MAX / 2
    }
    /// Is there no other thread for it: because it is with the pool already, or has written something?
    pub fn stays(&self) -> bool {
        self.pooled() || self.changes != 0
    }
    /// For work that is always too long for a network thread.
    pub fn heavy(&mut self) -> Res<()> {
        self.tick(if self.pooled() { 0 } else { self.budget + 1 })
    }
    /// May the command write to this collection?
    pub fn free(&self, ns: &str) -> Res<()> {
        match &self.blocked {
            Some(why) if state::blocked(ns) => err(371, &**why),
            _ => Ok(()),
        }
    }
    fn saw(&mut self, p: &Plan) {
        if self.plan.is_empty() || self.plan == "IDHACK" {
            self.plan = p.access.summary();
        }
        self.plan_detail = Some(p.clone());
    }
}

pub struct Query {
    pub filter: M,
    pub sort: Vec<(Path, bool)>,
    pub skip: i64,
    pub limit: i64,            // 0: none
    pub hint: Option<Vec<u8>>, // {"": hint}
    /// Fields read by the caller, for index-only answers.
    pub fields: Option<Vec<String>>,
    /// The projection, while there are index filters.
    pub proj: Option<Vec<u8>>,
    /// Answers from an index alone show missing fields as null, as MongoDB's do.
    pub nulls: bool,
    /// Gives the index keys that were met in place of the documents.
    pub keys: bool,
    /// find's min and max; either may be empty.
    pub bounds: Option<Box<[Vec<u8>; 2]>>,
    /// What `$meta` wants to know of each document.
    pub asks: u8,
}
impl Query {
    /// Does it leave all to the server: which documents, in what order and how to find them?
    pub fn any_order(&self) -> bool {
        matches!(self.filter, M::True) && self.sort.is_empty() && self.hint.is_none() && self.bounds.is_none()
    }
}
impl Query {
    fn sorts_by_id(&self) -> bool {
        matches!(&self.sort[..], [(p, _)] if p.s == "_id")
    }
}
impl Default for Query {
    fn default() -> Query {
        Query { filter: M::True, sort: vec![], skip: 0, limit: 0, hint: None, fields: None, proj: None, nulls: false, keys: false, bounds: None, asks: 0 }
    }
}

/// Where a plan has got to.
#[derive(Default)]
struct At {
    n: usize,     // range, id or branch
    key: Vec<u8>, // last key read in it
    rid: u32,     // record of a scan: the next one in a snapshot, else the last one
    begun: bool,
    span: Option<plan::Range>, // the keys being read, where an index is read in hops
    again: bool,  // the key is one before the next one, which is still to be read
    born: u64,    // the index read so far: another of the same name has other keys
}
impl At {
    /// The key is that of this record, which was not given yet: makes it the one before.
    fn before(&mut self, rid: u32, back: bool) {
        let n = self.key.len() - 4;
        self.key[n..].copy_from_slice(&if back { rid + 1 } else { rid - 1 }.to_be_bytes());
        (self.begun, self.again) = (true, true);
    }
}
/// Reading a snapshot: records given so far, and at the end those whose newest version is not the one to see.
#[derive(Default)]
struct Past {
    given: Vec<u64>,
    rest: Option<std::vec::IntoIter<u32>>,
    /// Those of them that a walk through indexes has come by.
    met: HashSet<u32>,
    /// Seen::span() when a scan began, as record ids: it looks at every changed record, and places move in a capped collection.
    span: (u32, u32),
}
impl Past {
    fn give(&mut self, rid: u32) {
        let i = rid as usize / 64;
        if i >= self.given.len() {
            self.given.resize(i + 1, 0);
        }
        self.given[i] |= 1 << (rid % 64);
    }
    fn gave(&self, rid: u32) -> bool {
        self.given.get(rid as usize / 64).is_some_and(|w| w >> (rid % 64) & 1 != 0)
    }
}
pub struct Scan {
    past: Past,
    access: Vec<Access>,
    branch: usize,
    at: At,
    /// Documents already given, when a plan can meet one twice.
    seen: Option<HashSet<u32>>,
    done: bool,
    /// At the end, wait there for more; dry says that it does.
    tail: bool,
    dry: bool,
    nulls: bool,
    keys: bool,
    /// The fields that whoever gets the documents reads, when no others need to be in them.
    fields: Option<Vec<String>>,
    /// Is it a scan in place of the index on _id?
    by_id: bool,
    /// Will the documents be put in another order?
    sorts: bool,
    /// Where a scan of the whole collection ends, if not with the collection.
    end: usize,
    /// The index was asked for by name, maybe with min and max: documents that it leaves out are not to be found.
    named: bool,
    bounded: bool,
    /// What a $text has found.
    hits: Option<Box<Hits>>,
    asked: Asked,
    leap: Option<Leap>,
    pass: Pass,
    /// So many documents with the best text scores are all that is wanted. 0: there is no telling.
    best: usize,
    /// Entries to look at under one lock.
    most: i64,
    /// How many documents to ask for when one is not in memory. More each time, as it is not known how many will be wanted.
    ahead: usize,
    /// How often that has been done for the next one.
    tries: u8,
    /// The fields whose columns tell which documents can't match, in a scan that has them.
    picks: Option<Vec<String>>,
    picked: Picked,
    /// Where it was before these.
    before: At,
}
/// So often a document is asked for before it is read from the disk with the collection locked, should it leave memory again at once.
pub const TRIES: u8 = 3;
/// The most documents to ask for at once.
pub const MANY: usize = 64;
const CHUNK: i64 = 512;
/// For whoever wants only the first document of each group in an index, or the first and the last: those between are passed
/// over. Meeting some of them all the same does no harm.
struct Leap {
    /// How many of the index's fields tell the groups apart.
    fields: usize,
    last: bool,
    /// Groups that were long enough for it, and those that weren't.
    won: u32,
    lost: u32,
}
impl Leap {
    /// So many keys of a group are gone through one by one, which is faster than looking for its end.
    const FEW: usize = 8;
    /// The part of a key that all of its group have. None: it can't be told.
    fn group(&self, i: &Index, key: &[u8]) -> Option<usize> {
        let mut at = 0;
        for (_, desc) in &i.def.key[..self.fields] {
            at += encoded_len(&key[at..], *desc)?;
        }
        Some(at)
    }
    /// With few long groups it only costs time.
    fn pays(&self) -> bool {
        self.lost < 64 + self.won
    }
}

/// For keys that can't match by what a plan's `seek` says: whether they are looked for, to be passed over. As most often there are none,
/// that begins only after some documents in a row that did not match.
struct Pass {
    on: bool,
    missed: u32,
    /// So many it takes: more each time that it was in vain.
    after: u32,
}
impl Default for Pass {
    fn default() -> Pass {
        Pass { on: false, missed: 0, after: Pass::FEW }
    }
}
impl Pass {
    const FEW: u32 = 16;
    /// Notes whether a document matched.
    #[inline]
    fn met(&mut self, hit: bool) {
        self.missed = if hit { 0 } else { self.missed + 1 };
        self.on |= self.missed >= self.after;
    }
    /// Most keys can match, though the documents may not.
    fn stop(&mut self) {
        *self = Pass { on: false, missed: 0, after: (self.after * 2).min(1024) };
    }
}
/// The records that can be among the first of a sort.
struct Narrow {
    /// Each with where its document was.
    list: Vec<(u32, u64)>,
    /// For each part of the collection where its records end in the list, and whether these are all that match there.
    ends: Vec<(usize, bool)>,
}
impl Narrow {
    /// Some may have been written meanwhile, so that they come later now, or don't match. But as long as a part has `top` others,
    /// none of its records that are not in the list can be among the first.
    fn holds(&self, d: &Data, top: usize) -> bool {
        let mut from = 0;
        self.ends.iter().all(|(to, all)| {
            let part = &self.list[std::mem::replace(&mut from, *to)..*to];
            *all || part.iter().filter(|(rid, off)| d.ids.off(*rid) == Some(*off)).take(top).count() == top
        })
    }
}
/// Records that the columns say may match, up to where the scan has got.
#[derive(Default)]
struct Picked {
    /// Each with the number of documents up to it.
    list: Vec<(u32, u32)>,
    /// How many of them were looked at, and how many documents have been passed until then.
    at: usize,
    passed: u32,
    /// All documents in this part.
    docs: u32,
    /// How often the next part is twice as long: whoever wants few documents should not have to wait for a long one.
    more: u8,
    /// What is known of the filter.
    told: cols::Told,
}
impl Picked {
    fn pass(&mut self, docs: u32, run: &mut Run) {
        run.docs += (docs - self.passed) as u64;
        self.passed = docs;
    }
}
impl Scan {
    /// Forgets which records the columns have named, before the client is waited for: that may take long, and there may be many such cursors.
    fn settle(&mut self) {
        if self.picked.at < self.picked.list.len() {
            self.at = match self.picked.at.checked_sub(1) {
                Some(n) => At { begun: true, rid: self.picked.list[n].0, ..At::default() },
                None => std::mem::take(&mut self.before),
            };
        }
        // what is known of the filter stays
        let told = std::mem::take(&mut self.picked.told);
        self.picked = Picked { told, ..Picked::default() };
    }
    fn new(a: Access, q: &Query) -> Scan {
        let seen = match &a {
            Access::Or(_) | Access::Index { dedup: true, .. } => Some(HashSet::new()),
            _ => None,
        };
        let access = if let Access::Or(v) = a { v } else { vec![a] };
        let fields = q.fields.as_ref().filter(|_| q.nulls && !q.keys && q.asks == 0).map(|f| f.iter().chain(q.sort.iter().map(|s| &s.0.s)).cloned().collect());
        Scan { past: Past::default(), access, fields, branch: 0, at: At::default(), seen, done: false, tail: false, dry: false, nulls: q.nulls, keys: q.keys, by_id: q.hint.is_none() && q.sorts_by_id(), sorts: !q.sort.is_empty(), end: usize::MAX, named: q.hint.is_some(), bounded: q.bounds.is_some(), hits: None, asked: Asked::default(), most: CHUNK, ahead: if q.limit > 0 { q.limit.saturating_add(q.skip).min(4) as usize } else { 4 }, tries: 0, picks: None, picked: Picked::default(), before: At::default(), leap: None, pass: Pass::default(), best: if q.limit > 0 && q.sort.first().is_some_and(|s| s.0.s == "\0textScore") { q.limit.saturating_add(q.skip) as usize } else { 0 } }
    }
    /// Is the first of these records not in memory? Then the next ones are asked for with it, and the scan has to let go of its lock.
    fn lacks(ahead: &mut usize, tries: &mut u8, d: &Data, log: &Log, rids: impl Iterator<Item = u32>, run: &mut Run) -> bool {
        if *tries >= TRIES || !d.lacks(log, rids.take(*ahead), &mut run.cold) {
            *tries = 0;
            return false;
        }
        *ahead = (*ahead * 2).min(MANY);
        *tries += 1;
        true
    }
    /// The filter for documents found before: a $text need not be evaluated again as long as nothing has changed.
    fn again<'a>(&'a self, d: &Data, run: &Run, m: &'a M) -> &'a M {
        match (&self.access[..], &self.hits) {
            ([Access::Text(s)], Some(h)) if run.view.is_none() && h.current(d) => &s.rest,
            _ => m,
        }
    }
    /// Looks at up to CHUNK entries under one lock, passing each match on until f says stop.
    fn step(&mut self, c: &Coll, d: &Data, log: &Log, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let Some(v) = run.view.clone() else { return self.walk(d, log, m, None, run, f) };
        let over = v.txn.as_ref().and_then(|t| t.over(c.id));
        let seen = Seen { d, log, ts: v.snap.ts, over: over.as_deref() };
        if let [Access::Ids(_) | Access::Scan { .. } | Access::Records(_)] = &self.access[..] {
            return self.walk_seen(&seen, m, run, f);
        }
        if self.past.rest.is_none() {
            let by_index = self.access.iter().all(|a| matches!(a, Access::Index { .. }));
            let mut past = std::mem::take(&mut self.past);
            let mut met = std::mem::take(&mut past.met);
            let aside = (by_index && seen.any()).then_some((&seen, &mut met));
            let r = self.walk(d, log, m, aside, run, &mut |rid, doc, run| {
                // looked at below, as it was
                if seen.differs(rid) {
                    return Ok(true);
                }
                past.give(rid);
                f(rid, doc, run)
            });
            self.past = Past { met, ..past };
            if !r? {
                return Ok(false);
            }
            if !std::mem::take(&mut self.done) {
                return Ok(true);
            }
            // where the walk goes by the keys of each version, it has missed only those whose keys are others now
            let known = |a: &Access| if let Access::Index { name, .. } = a { d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name && i.from <= seen.ts) } else { None };
            let met = std::mem::take(&mut self.past.met);
            self.past.rest = Some(if let Some(by) = self.access.iter().map(known).collect::<Option<Vec<_>>>() {
                let v = seen.others_than(met);
                debug_assert!(by.iter().all(|i| seen.missed(i, &v).is_none()), "a snapshot would lack a document, which has other keys by now");
                v
            } else {
                seen.others()
            }.into_iter());
        }
        for _ in 0..CHUNK {
            let Some(rid) = self.past.rest.as_mut().unwrap().next() else {
                self.done = true;
                return Ok(true);
            };
            if self.past.gave(rid) {
                continue;
            }
            if let Some(doc) = seen.doc(rid) {
                run.docs += 1;
                if m.check(doc)? && (!self.named || self.leads(d, rid, doc)) {
                    run.score = self.access.iter().find_map(|a| if let Access::Text(s) = a { s.find.score(doc) } else { None });
                    if let Some(h) = &mut self.hits {
                        h.note(rid, run.score);
                    }
                    let doc = like_key(d, &self.access, self.nulls, doc);
                    if !f(rid, &doc, run)? {
                        return Ok(false);
                    }
                }
                work::check()?;
            }
        }
        Ok(true)
    }
    /// Would the index lead to this version of a document? Not if a sparse or partial one leaves it out, or its keys are not between
    /// min and max.
    fn leads(&self, d: &Data, rid: u32, doc: &[u8]) -> bool {
        self.access.iter().any(|a| {
            let Access::Index { name, ranges, .. } = a else { return true };
            let Some(i) = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name) else { return true };
            let Ok(mut k) = i.keys(doc) else { return true };
            // what the filter says of the keys has been checked, and an array may meet it with several of them
            !k.v.is_empty() && !self.bounded || k.v.iter_mut().any(|k| {
                k.extend_from_slice(&rid.to_be_bytes());
                ranges.iter().any(|(lo, hi)| lo <= k && *k < *hi)
            })
        })
    }
    /// step() for documents by _id and whole collections, where each record's version can be picked on the way.
    fn walk_seen(&mut self, seen: &Seen, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let at = &mut self.at;
        let ids = &seen.d.ids;
        if !at.begun && matches!(self.access[0], Access::Scan { .. }) {
            let (start, end) = seen.span();
            // what this view sees was all there or remembered by now, so later steps need not look again
            self.past.span = (ids.at(start), ids.at(end));
        }
        let (start, end) = (ids.from_start(self.past.span.0), ids.from_start(self.past.span.1));
        // the transaction's own new documents come after all others
        const NEW: u32 = crate::mvcc::FIRST_NEW;
        let own = |from: u32, to: u32| seen.over.into_iter().flat_map(move |o| o.docs.range(from.max(NEW)..to.max(NEW))).map(|(r, _)| *r);
        for _ in 0..CHUNK {
            let rid = match &self.access[0] {
                Access::Ids(v) => {
                    let Some(id) = v.get(at.n) else {
                        self.done = true;
                        return Ok(true);
                    };
                    if self.tries < TRIES && seen.d.lacks_id(seen.log, &id.el(), &mut run.cold) {
                        self.tries += 1;
                        return Ok(true);
                    }
                    self.tries = 0;
                    at.n += 1;
                    run.keys += 1;
                    seen.find(&id.el())
                }
                Access::Records(v) => {
                    let Some(rid) = v.get(at.n) else {
                        self.done = true;
                        return Ok(true);
                    };
                    if Scan::lacks(&mut self.ahead, &mut self.tries, seen.d, seen.log, v[at.n..].iter().copied(), run) {
                        return Ok(true);
                    }
                    at.n += 1;
                    Some(*rid)
                }
                Access::Scan { back } => {
                    if !at.begun {
                        (at.begun, at.rid) = (true, if *back { u32::MAX } else { self.past.span.0 });
                    }
                    // rid is where to go on: the next one, or going back one past it
                    let place = ids.from_start(at.rid);
                    let next = if *back {
                        own(NEW, at.rid).next_back().or_else(|| (place.min(end) > start).then(|| ids.at(place.min(end) - 1)))
                    } else if place < end {
                        Some(ids.at(place.max(start)))
                    } else {
                        own(at.rid, u32::MAX).next()
                    };
                    let Some(rid) = next else {
                        self.done = true;
                        return Ok(true);
                    };
                    if ids.off(rid).is_some_and(|off| self.asked.lacks(seen.log, off, &mut run.cold)) {
                        return Ok(true);
                    }
                    at.rid = if *back {
                        rid
                    } else if rid >= NEW || ids.from_start(rid) + 1 == end {
                        // after the last of the others come its own
                        (rid + 1).max(NEW)
                    } else {
                        ids.at(ids.from_start(rid) + 1)
                    };
                    Some(rid)
                }
                _ => unreachable!(),
            };
            let Some((rid, doc)) = rid.and_then(|r| Some((r, seen.doc(r)?))) else { continue };
            run.docs += 1;
            if m.check(doc)? && !f(rid, doc, run)? {
                return Ok(false);
            }
            work::check()?;
        }
        Ok(true)
    }
    /// Records that `aside` sees in another version are not looked at when an index leads to them, only noted there.
    fn walk(&mut self, d: &Data, log: &Log, m: &M, mut aside: Option<(&Seen, &mut HashSet<u32>)>, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let exact = m.has_expr(); // expressions can fail, and then the query does
        // costly filters and stages look at fewer documents per lock
        let mut left = self.most;
        let (nulls, keys, by_id) = (self.nulls, self.keys, self.by_id);
        let per = 1 + m.weight() as i64 / 64;
        let (from, mut paid) = (work::done(), 0);
        let mut buf = Vec::new();
        let mut fake = Vec::new();
        while left > 0 {
            let Some(a) = self.access.get(self.branch) else {
                self.done = true;
                return Ok(true);
            };
            if let Access::Text(s) = a {
                let hits = self.hits.get_or_insert_default();
                let (seen, sorts) = (&mut self.seen, self.sorts || self.access.len() > 1);
                let best = if self.access.len() == 1 && run.view.is_none() { self.best } else { 0 };
                let go = hits.step(s, d, log, sorts, best, run, &mut |rid, doc, run| if seen.as_mut().is_some_and(|s| !s.insert(rid)) { Ok(true) } else { f(rid, if keys { EMPTY } else { doc }, run) })?;
                run.score = None;
                self.branch += hits.done as usize;
                return Ok(go);
            }
            let at = &mut self.at;
            let tested = std::cell::Cell::new(false); // by its key
            let given = std::cell::Cell::new(false);
            let mut give = |rid: u32, doc: &[u8], run: &mut Run, seen: &mut Option<HashSet<u32>>, by: Option<(&Index, &[u8])>| -> Res<bool> {
                let hit = tested.get() || if exact { m.check(doc)? } else { m.matches(doc) };
                work::check()?;
                if !hit || seen.as_mut().is_some_and(|s| !s.insert(rid)) {
                    return Ok(true);
                }
                given.set(true);
                if keys {
                    return f(rid, &by.map_or_else(|| if by_id { only_id(doc) } else { EMPTY.to_vec() }, |(i, k)| i.def.values_of(doc, k).unwrap_or(EMPTY.to_vec())), run);
                }
                f(rid, doc, run)
            };
            let units = (work::done() - from) / 4000;
            left -= units - paid;
            paid = units;
            match a {
                Access::Ids(v) => {
                    let Some(id) = v.get(at.n) else {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    };
                    let e = id.el();
                    if self.tries < TRIES && d.lacks_id(log, &e, &mut run.cold) {
                        for id in v[at.n + 1..].iter().take(self.ahead) {
                            d.lacks_id(log, &id.el(), &mut run.cold);
                        }
                        (self.ahead, self.tries) = ((self.ahead * 2).min(MANY), self.tries + 1);
                        return Ok(true);
                    }
                    self.tries = 0;
                    at.n += 1;
                    left -= per;
                    run.keys += 1;
                    if let Some(rid) = d.find_id(log, &e) {
                        run.docs += 1;
                        let doc = d.doc(log, rid).unwrap();
                        if keys {
                            if m.matches(doc) && !f(rid, &only_id(doc), run)? {
                                return Ok(false);
                            }
                        } else if !give(rid, doc, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Records(v) => {
                    let Some(rid) = v.get(at.n) else {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    };
                    if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, v[at.n..].iter().copied(), run) {
                        return Ok(true);
                    }
                    at.n += 1;
                    left -= per;
                    if let Some(o) = v.get(at.n + 8).and_then(|r| d.ids.off(*r)) {
                        log.soon(o);
                    }
                    if let Some(doc) = d.doc(log, *rid) {
                        run.docs += 1;
                        if !give(*rid, doc, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Scan { back } if !d.ids.up && !self.tail && (self.picks.is_some() || self.picked.at < self.picked.list.len()) => {
                    // at.rid is the last record of the part that was looked at in the columns
                    let p = &mut self.picked;
                    if let Some(&(rid, docs)) = p.list.get(p.at) {
                        if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, p.list[p.at..].iter().map(|x| x.0), run) {
                            return Ok(true);
                        }
                        p.at += 1;
                        left -= per;
                        if let Some(o) = p.list.get(p.at + 8).and_then(|r| d.ids.off(r.0)) {
                            log.soon(o);
                        }
                        p.pass(docs, run);
                        if let Some(doc) = d.doc(log, rid) && !give(rid, doc, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                        continue;
                    }
                    // those after the last that may match
                    p.pass(p.docs, run);
                    let (ids, end) = (&d.ids, d.ids.len().min(self.end));
                    let rest = match (at.begun, *back) {
                        (false, true) => 0..end,
                        (true, true) => 0..ids.place(at.rid).min(end),
                        (false, false) => 0..end,
                        (true, false) => (ids.place(at.rid) + 1).min(end)..end,
                    };
                    if rest.is_empty() {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    }
                    let most = (cols::REGION / 64 << p.more).min(cols::REGION);
                    p.more = (p.more + 1).min(6);
                    let part = if *back { rest.end.saturating_sub(most).max(rest.start)..rest.end } else { rest.start..rest.end.min(rest.start + most) };
                    let names: Vec<&str> = self.picks.iter().flatten().map(|p| &p[..]).collect();
                    let view = d.cols.view(d, log, &names);
                    let Some(pick) = view.as_ref().map(|s| Pick::new(s, d, log, m, &mut p.told)).transpose()?.flatten().filter(|p| p.rows() >= part.end) else {
                        if view.is_some() && p.told.more {
                            return Ok(true);
                        }
                        self.picks = None;
                        continue;
                    };
                    p.list.clear();
                    (p.at, p.passed, p.docs) = (0, 0, 0);
                    p.docs = pick.maybe(part.start, part.end, &mut p.list)?;
                    if *back {
                        p.list.reverse();
                        p.list.iter_mut().for_each(|x| x.1 = p.docs - x.1 + 1);
                    }
                    self.before = std::mem::take(at);
                    (at.begun, at.rid) = (true, ids.at(if *back { part.start } else { part.end - 1 } as i64));
                    left -= CHUNK / 4;
                }
                Access::Scan { back } if !d.ids.up && !self.tail => {
                    // at.rid is the record looked at last
                    const AHEAD: usize = 8;
                    let (ids, end) = (&d.ids, d.ids.len().min(self.end) as i64);
                    let step = if *back { -1 } else { 1 };
                    let mut place = if at.begun { ids.place(at.rid) as i64 + step } else if *back { end - 1 } else { 0 };
                    let just = m.just();
                    let mut offs = [0; 64 + AHEAD];
                    loop {
                        let rest = if *back { place + 1 } else { end - place }.max(0) as usize;
                        if rest == 0 {
                            self.branch += 1;
                            *at = At::default();
                            break;
                        }
                        let known = rest.min(offs.len());
                        let mut rid = ids.at(place);
                        ids.offs(place as usize, *back, &mut offs[..known]);
                        for i in 0..rest.min(64) {
                            if left <= 0 {
                                return Ok(true);
                            }
                            let off = offs[i];
                            if i + AHEAD < known && offs[i + AHEAD] != 0 {
                                log.near(offs[i + AHEAD], 4);
                            }
                            if off != 0 && self.asked.lacks(log, off, &mut run.cold) {
                                return Ok(true);
                            }
                            (at.begun, at.rid) = (true, rid);
                            rid = rid.wrapping_add_signed(step as i32);
                            if off == 0 {
                                left -= (i % 16 == 0) as i64;
                                continue;
                            }
                            left -= per;
                            run.docs += 1;
                            let doc = log.rec(off).data;
                            if just.is_some_and(|j| j.test(doc) == Some(false)) {
                                continue;
                            }
                            if !give(at.rid, doc, run, &mut self.seen, None)? {
                                return Ok(false);
                            }
                            let units = (work::done() - from) / 4000;
                            left -= units - paid;
                            paid = units;
                        }
                        place += step * rest.min(64) as i64;
                    }
                }
                Access::Scan { back } => {
                    // at.rid is the record looked at last
                    let ids = &d.ids;
                    if at.begun && ids.up && ids.off(at.rid).is_none() {
                        return err(136, format!("CollectionScan died due to position in capped collection being deleted. Last seen record id: RecordId({})", at.rid as i64 + 1));
                    }
                    let (mut place, end) = (if at.begun { ids.place(at.rid) as i64 } else if *back { ids.len() as i64 } else { -1 }, ids.len() as i64);
                    loop {
                        place += if *back { -1 } else { 1 };
                        if place < 0 || place >= end {
                            if self.tail {
                                self.dry = true;
                                return Ok(true);
                            }
                            self.branch += 1;
                            *at = At::default();
                            break;
                        }
                        if left <= 0 {
                            return Ok(true);
                        }
                        let rid = ids.at(place);
                        let off = ids.off(rid);
                        if off.is_some_and(|off| self.asked.lacks(log, off, &mut run.cold)) {
                            return Ok(true);
                        }
                        if !ids.up || off.is_some() {
                            (at.begun, at.rid) = (true, rid);
                        }
                        let Some(off) = off else {
                            // In a capped collection the position is always a document's. A pause amid what was removed would
                            // begin there again, for ever if this took long enough.
                            left -= (!ids.up && rid % 16 == 0) as i64;
                            continue;
                        };
                        let units = (work::done() - from) / 4000;
                        left -= per + units - paid;
                        paid = units;
                        if let Some(o) = ids.off(if *back { rid.wrapping_sub(8) } else { rid.saturating_add(8) }) {
                            log.soon(o);
                        }
                        run.docs += 1;
                        if !give(rid, log.rec(off).data, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Index { name, ranges, skip, back, covered, on_key, seek, .. } => {
                    let ix = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name && i.done() && (at.born == 0 || at.born == i.born));
                    let Some(ix) = ix else {
                        return err(KILLED, format!("query plan killed :: index '{name}' dropped"));
                    };
                    at.born = ix.born;
                    if *skip > 0 && !at.begun {
                        at.span = ix.hop(*skip, ranges, at.span.as_ref(), *back);
                        if at.span.as_ref().is_some_and(|(lo, hi)| lo >= hi) {
                            run.keys += 1;
                            left -= 1;
                            continue;
                        }
                    }
                    let Some((lo, hi)) = (if *skip > 0 {
                        at.span.as_ref()
                    } else if *back { ranges.len().checked_sub(at.n + 1).map(|i| &ranges[i]) } else { ranges.get(at.n) }) else {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    };
                    let t = &ix.tree;
                    if !std::mem::take(&mut at.again) && at.begun && !d.loose && d.by_id.as_deref().is_some_and(|i| std::ptr::eq(i, ix)) {
                        // The document may have been deleted and stored again since the last batch, under another record id.
                        // Nobody wants to see it twice.
                        let n = at.key.len() - 4;
                        at.key[n..].fill(if *back { 0 } else { 255 });
                    }
                    let mut p = match (at.begun, *back) {
                        (false, false) => t.seek(lo),
                        (false, true) => t.seek_back(hi),
                        (true, false) => {
                            at.key.push(0); // just past the last key
                            t.seek(&at.key)
                        }
                        (true, true) => t.seek_back(&at.key),
                    };
                    at.begun = true;
                    let step = |p| if *back { t.prev(p) } else { t.next(p) };
                    // the last of a group is known without looking only where the filter leaves none out
                    let mut leap = self.leap.as_mut().filter(|l| l.pays() && !ix.multikey && !ix.cut && (!l.last || matches!(m, M::True) || ix.implies(m, lo, hi)));
                    let mut then = None;
                    // not when arrays or cut keys have come since that the plan did not know of
                    let seek = seek.as_ref().filter(|s| leap.is_none() && !ix.cut && s.iter().flatten().all(|t| ix.single(t.0)));
                    let pass = &mut self.pass;
                    pass.on &= seek.is_some();
                    if !*covered && on_key.is_none() && !keys && leap.is_none() && !pass.on {
                        // only the documents count: the keys in between need not be read
                        let empty = lo >= hi;
                        let stop = if *back { t.seek_back(lo) } else { t.seek(hi) };
                        let just = if ix.implies(m, lo, hi) { &M::True } else { m };
                        const AHEAD: usize = 16;
                        const HALF: usize = AHEAD / 2;
                        // documents lie all over memory: entries that come soon are asked for at one end of this ring, and
                        // their documents halfway through it
                        let (mut ring, mut next, mut n) = ([(p, NO_RID, 0); AHEAD], p, 0);
                        let mut end = usize::MAX;
                        let mut i = 0;
                        loop {
                            while n < i + AHEAD && end == usize::MAX {
                                if next == stop || next == Pos::END || empty {
                                    end = n;
                                    break;
                                }
                                let rid = t.rid_at(next);
                                d.ids.soon(rid);
                                ring[n % AHEAD] = (next, rid, 0);
                                next = step(next);
                                n += 1;
                                if n > HALF {
                                    let r = &mut ring[(n - 1 - HALF) % AHEAD];
                                    r.2 = d.ids.off(r.1).unwrap();
                                    log.soon(r.2);
                                }
                            }
                            if i == end {
                                at.n += 1;
                                at.begun = false;
                                left -= 1;
                                break;
                            }
                            let (here, rid, off) = ring[i % AHEAD];
                            if let Some((seen, met)) = &mut aside
                                && seen.differs(rid)
                            {
                                met.insert(rid);
                                i += 1;
                                run.keys += 1;
                                left -= per;
                                if left <= 0 {
                                    t.read(here, &mut at.key);
                                    return Ok(true);
                                }
                                continue;
                            }
                            let off = if off == 0 { d.ids.off(rid).unwrap() } else { off };
                            if rid > 0 && self.tries < TRIES && !log.there(off) {
                                let next = std::iter::successors(Some(here), |p| Some(step(*p)).filter(|p| *p != stop && *p != Pos::END));
                                if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, next.map(|p| t.rid_at(p)), run) {
                                    t.read(here, &mut at.key);
                                    at.before(rid, *back);
                                    return Ok(true);
                                }
                            }
                            self.tries = 0;
                            i += 1;
                            run.keys += 1;
                            run.docs += 1;
                            let doc = log.rec(off).data;
                            let hit = if exact { just.check(doc)? } else { just.matches(doc) };
                            work::check()?;
                            let go = !hit || self.seen.as_mut().is_some_and(|s| !s.insert(rid)) || f(rid, doc, run)?;
                            let units = (work::done() - from) / 4000;
                            left -= per + units - paid;
                            paid = units;
                            if !go || left <= 0 {
                                t.read(here, &mut at.key);
                                return Ok(go);
                            }
                            if seek.is_some() {
                                pass.met(hit);
                                if pass.on {
                                    t.read(here, &mut at.key);
                                    break;
                                }
                            }
                        }
                        continue;
                    }
                    // documents lie all over memory: have the next few on their way while looking at this one
                    const AHEAD: usize = 16;
                    let (mut ahead, mut coming, mut turn) = (p, [NO_RID; AHEAD], 0);
                    let mut look = |n: usize, from: Option<Pos>| {
                        ahead = from.unwrap_or(ahead);
                        for _ in 0..n {
                            let rid = t.rid(ahead).unwrap_or(NO_RID);
                            d.ids.soon(rid);
                            coming[turn % AHEAD] = rid;
                            turn += 1;
                            if let Some(off) = d.ids.off(coming[(turn + AHEAD / 2) % AHEAD]) {
                                log.soon(off);
                            }
                            if rid != NO_RID {
                                ahead = step(ahead);
                            }
                        }
                    };
                    let near = !*covered && leap.is_none();
                    if near && !pass.on {
                        look(AHEAD - 1, None);
                    }
                    // Keys that can't match: where the next one that can may be, how many of them came before that place, and how
                    // many in a row. Only after a few is it looked for, which takes about as long as reading those. `passed`: how many
                    // more keys could match than could not.
                    const FEW: usize = 8;
                    let (mut to, mut before, mut row, mut passed) = (vec![], 0, FEW, 0);
                    let parts = self.fields.as_ref().filter(|_| *covered).and_then(|f| Parts::new(ix, m, f, lo, hi));
                    loop {
                        if near && (!pass.on || row < FEW) {
                            look(1, None);
                        }
                        if !t.read(p, &mut buf) || (if *back { buf < *lo } else { buf >= *hi }) {
                            at.n += 1;
                            at.begun = false;
                            left -= 1;
                            break;
                        }
                        let rid = u32::from_be_bytes(buf[buf.len() - 4..].try_into().unwrap());
                        run.keys += 1;
                        let units = (work::done() - from) / 4000;
                        left -= per + units - paid;
                        paid = units;
                        if let Some(ways) = seek.filter(|_| pass.on) {
                            let short = before > 0 && if *back { buf >= to } else { buf < to };
                            if short || !ix.can(ways, &buf[..buf.len() - 4], *back, &mut to) {
                                (before, row, passed) = (if short { before + 1 } else { 1 }, row + 1, u32::saturating_sub(passed, 1));
                                work::check()?;
                                if left <= 0 {
                                    std::mem::swap(&mut at.key, &mut buf);
                                    return Ok(true);
                                }
                                p = match before >= FEW {
                                    true if *back && to <= buf => t.seek_back(&to),
                                    true if !*back && to > buf => t.seek(&to),
                                    _ => step(p),
                                };
                                if before >= FEW {
                                    (before, passed, pass.after) = (0, 0, Pass::FEW);
                                }
                                continue;
                            }
                            if near && row >= FEW {
                                look(AHEAD, Some(p));
                            }
                            (before, row, passed) = (0, 0, passed + 1);
                        }
                        // a key that cannot match was the key in the snapshot too, or the record is among those that got other keys
                        if let Some((seen, met)) = &mut aside
                            && seen.differs(rid)
                        {
                            met.insert(rid);
                            if left <= 0 {
                                std::mem::swap(&mut at.key, &mut buf);
                                return Ok(true);
                            }
                            p = step(p);
                            continue;
                        }
                        let (mut go, mut untold) = (true, false);
                        let read = parts.as_ref().map_or(Entry::Unknown, |p| p.read(ix, &buf[..buf.len() - 4], &mut || d.doc(log, rid).unwrap(), &mut fake));
                        if read == Entry::Out {
                            work::check()?;
                        } else if read == Entry::In {
                            tested.set(parts.as_ref().is_some_and(|p| p.tested));
                            go = give(rid, &fake, run, &mut self.seen, None)?;
                            tested.set(false);
                        } else if *covered && nulls && matches!(ix.def.kind, crate::spec::Kind::Plain) {
                            fake.clear();
                            // MongoDB can take all of it from the key, so this does not count as looking at the document
                            let made = from_key(ix, &buf[..buf.len() - 4], &mut || d.doc(log, rid).unwrap(), &mut fake);
                            go = give(rid, if made { &fake } else { d.doc(log, rid).unwrap() }, run, &mut self.seen, None)?;
                        } else if *covered || on_key.is_some() {
                            fake.clear();
                            let s = fake.begin();
                            let (mut o, mut told) = (0, true);
                            for (n, (path, desc)) in ix.def.key.iter().enumerate() {
                                let from = fake.len();
                                let Some((used, missing)) = ix.readable(n, nulls).and_then(|(num, missing)| Some((decode(&buf[o..], *desc, num, path.s.as_bytes(), &mut fake)?, missing))) else {
                                    // a value keys cannot give back arrived after planning: the document has it
                                    told = false;
                                    break;
                                };
                                o += used;
                                if missing && !nulls && fake[from] == NULL {
                                    fake.truncate(from);
                                }
                            }
                            fake.end(s);
                            untold = !told;
                            if *covered && untold {
                                fake.clear();
                                fake.extend_from_slice(d.doc(log, rid).unwrap());
                            }
                            if *covered {
                                go = give(rid, &fake, run, &mut self.seen, None)?;
                            }
                        }
                        if !*covered && on_key.as_ref().is_none_or(|m| untold || m.matches(&fake)) {
                            if rid > 0 && self.tries < TRIES && !log.there(d.ids.off(rid).unwrap()) && {
                                // of those that follow, the keys may rule out some, and some are passed over
                                let mut key = vec![];
                                let can = |p: &Pos| seek.is_none_or(|w| t.read(*p, &mut key) && ix.can(w, &key[..key.len() - 4], *back, &mut to));
                                let next = std::iter::successors(Some(p), |p| Some(step(*p)).filter(|p| *p != Pos::END && on_key.is_none() && near)).skip(1).take(if seek.is_some() { 4 * MANY } else { usize::MAX }).filter(can).map_while(|p| t.rid(p));
                                Scan::lacks(&mut self.ahead, &mut self.tries, d, log, [rid].into_iter().chain(next), run)
                            } {
                                run.keys -= 1;
                                std::mem::swap(&mut at.key, &mut buf);
                                at.before(rid, *back);
                                return Ok(true);
                            }
                            self.tries = 0;
                            run.docs += 1;
                            go = give(rid, d.doc(log, rid).unwrap(), run, &mut self.seen, Some((ix, &buf[..buf.len() - 4])))?;
                        }
                        if !go || left <= 0 {
                            std::mem::swap(&mut at.key, &mut buf);
                            return Ok(go);
                        }
                        let (here, met) = (p, given.replace(false));
                        if let Some(next) = then.take() {
                            p = next; // that was the last of a group
                            continue;
                        }
                        if pass.on && passed >= Pass::FEW {
                            pass.stop();
                            if near && on_key.is_none() && !keys {
                                std::mem::swap(&mut at.key, &mut buf);
                                break;
                            }
                        } else if !pass.on && seek.is_some() {
                            pass.met(met);
                            passed = 0;
                        }
                        p = step(p);
                        let Some(l) = leap.as_mut().filter(|_| met) else { continue };
                        let Some(n) = l.group(ix, &buf[..buf.len() - 4]) else { continue };
                        let (mut end, mut few) = (here, 0);
                        while few < Leap::FEW && t.read(p, &mut fake) && fake.starts_with(&buf[..n]) && if *back { fake >= *lo } else { fake < *hi } {
                            (end, p, few) = (p, step(p), few + 1);
                        }
                        run.keys += few as u64;
                        left -= few as i64;
                        if few < Leap::FEW {
                            l.lost += 1;
                        } else {
                            l.won += 1;
                            if *back {
                                let edge = lo.as_slice().max(&buf[..n]);
                                (end, p) = (t.seek(edge), t.seek_back(edge));
                            } else {
                                let edge = plan::after(&buf[..n]).min(hi.clone());
                                (end, p) = (t.seek_back(&edge), t.seek(&edge));
                            }
                        }
                        if l.last && end != here {
                            then = Some(std::mem::replace(&mut p, end));
                        } else if !l.pays() {
                            // on from here in the way that is faster for all
                            t.read(end, &mut at.key);
                            break;
                        }
                    }
                }
                Access::Text(_) | Access::Or(_) => unreachable!(),
            }
        }
        Ok(true)
    }
}

/// What a query that an index covers needs of the index's keys, so that the rest of them need not be read.
struct Parts {
    /// For each field, up to the last that matters: is it in the documents, and what the filter asks of it.
    fields: Vec<(bool, Vec<Vec<plan::Range>>)>,
    /// These are all that the filter asks.
    tested: bool,
    nested: bool,
}
#[derive(PartialEq)]
enum Entry {
    /// The filter leaves it out.
    Out,
    In,
    /// It has to be read as a whole.
    Unknown,
}
impl Parts {
    /// For the keys from lo up to hi. `read` are the fields that are read besides the filter's.
    fn new(ix: &Index, m: &M, read: &[String], lo: &[u8], hi: &[u8]) -> Option<Parts> {
        if ix.multikey || ix.cut || ix.def.rule.is_some() || collation::current().is_some() || !matches!(ix.def.kind, crate::spec::Kind::Plain) {
            return None;
        }
        let mut need = read.to_vec();
        let tests = plan::tests(ix, m, lo, hi);
        if tests.is_none() && !plan::filter_fields(m, &mut need) {
            return None;
        }
        // the first of the fields inside another decides where that one stands
        let top = |p: &str| p.split('.').next().unwrap_or("").to_string();
        let mut fields: Vec<_> = ix.def.key.iter().map(|(p, _)| (need.iter().any(|n| top(n) == top(&p.s)), vec![])).collect();
        let tested = tests.is_some();
        for (n, r) in tests.into_iter().flatten() {
            fields[n].1.push(r);
        }
        let last = fields.iter().rposition(|(shown, t)| *shown || !t.is_empty()).map_or(0, |n| n + 1);
        fields.truncate(last);
        let nested = fields.iter().zip(&ix.def.key).any(|(f, (p, _))| f.0 && p.segs.len() > 1);
        Some(Parts { fields, tested, nested })
    }
    /// Makes the document of a key, with null for missing fields.
    #[inline]
    fn read<'a>(&self, ix: &Index, key: &[u8], doc: &mut dyn FnMut() -> &'a [u8], o: &mut Vec<u8>) -> Entry {
        o.clear();
        let s = o.begin();
        let (mut at, mut whole) = (0, true);
        for (n, ((shown, tests), (path, desc))) in self.fields.iter().zip(&ix.def.key).enumerate() {
            let rest = &key[at..];
            if !tests.iter().all(|t| t.iter().any(|(lo, hi)| rest >= &lo[..] && rest < &hi[..])) {
                return Entry::Out;
            }
            let used = match ix.readable(n, true) {
                Some((num, _)) if *shown => decode(rest, *desc, num, path.s.as_bytes(), o),
                _ => {
                    whole &= !shown;
                    encoded_len(rest, *desc)
                }
            };
            let Some(used) = used else { return Entry::Unknown };
            at += used;
        }
        if !whole {
            if self.nested {
                return Entry::Unknown;
            }
            // numbers of several types look alike in keys
            let d = doc();
            o.truncate(s + 4);
            for (_, (path, _)) in self.fields.iter().zip(&ix.def.key).filter(|x| x.0.0) {
                let name = path.s.as_bytes();
                let e = get(d, name).unwrap_or(El { t: NULL, key: name, v: &[] });
                o.raw(e.t, name, e.v);
            }
        }
        o.end(s);
        if self.nested {
            nest(s, o);
        }
        Entry::In
    }
}
/// Puts the values of a document whose names are paths where those lead.
fn nest(s: usize, o: &mut Vec<u8>) {
    let flat = o.split_off(s);
    let paths: Vec<(Vec<&[u8]>, El)> = iter(&flat).map(|e| (e.key.split(|b| *b == b'.').collect(), e)).collect();
    gather(&paths, 0, o);
}
/// What a covered query shows of a document that it had to read in an older version: the same as of the others.
fn like_key<'a>(d: &Data, access: &[Access], nulls: bool, doc: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
    let ix = access.iter().find_map(|a| match a {
        Access::Index { name, covered: true, .. } if nulls => d.idx.iter().find(|i| i.def.name == *name && matches!(i.def.kind, crate::spec::Kind::Plain)),
        _ => None,
    });
    let mut o = vec![];
    if let Some(ix) = ix
        && let Ok(k) = ix.keys(doc)
        && let [key] = &k.v[..]
        && !k.multikey
        && from_key(ix, key, &mut || doc, &mut o)
    {
        return o.into();
    }
    doc.into()
}
/// The document that a key makes up, where missing fields are null and paths are put back into documents. Its fields are in
/// the order of the index, as in MongoDB.
fn from_key<'a>(ix: &Index, key: &[u8], doc: &mut dyn FnMut() -> &'a [u8], o: &mut Vec<u8>) -> bool {
    let s = o.begin();
    let (mut at, mut nested) = (0, false);
    for (n, (path, desc)) in ix.def.key.iter().enumerate() {
        nested |= path.segs.len() > 1;
        match ix.readable(n, true).and_then(|(num, _)| decode(&key[at..], *desc, num, path.s.as_bytes(), o)) {
            Some(used) => at += used,
            None => {
                // not all values can be had from keys
                let Some(v) = ix.def.values_of(doc(), key) else { return false };
                o.truncate(s + 4);
                for (e, (path, _)) in iter(&v).zip(&ix.def.key) {
                    if e.t == MISSING { o.raw(NULL, path.s.as_bytes(), &[]) } else { o.raw(e.t, path.s.as_bytes(), e.v) }
                }
                nested |= ix.def.key.iter().any(|(p, _)| p.segs.len() > 1);
                break;
            }
        }
    }
    o.end(s);
    if nested {
        nest(s, o);
    }
    true
}
/// A document of the values at these paths, of which the first `depth` names are the same.
fn gather(paths: &[(Vec<&[u8]>, El)], depth: usize, o: &mut Vec<u8>) {
    let d = o.begin();
    for (n, (p, e)) in paths.iter().enumerate() {
        if paths[..n].iter().any(|(q, _)| q[depth] == p[depth]) {
            continue;
        }
        if p.len() == depth + 1 {
            o.raw(e.t, p[depth], e.v);
        } else {
            let sub: Vec<_> = paths[n..].iter().filter(|(q, _)| q[depth] == p[depth] && q.len() > depth + 1).cloned().collect();
            let mut inner = vec![];
            gather(&sub, depth + 1, &mut inner);
            o.raw(DOC, p[depth], &inner);
        }
    }
    o.end(d);
}
/// {_id: ..} of a document.
fn only_id(doc: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    get(doc, b"_id").iter().for_each(|e| o.el(e));
    o.end(at);
    o
}
/// What `$meta` can say of a document a query found.
fn told(q: &Query, met: Option<(&Data, &[Access])>, score: Option<f64>, rid: u32, doc: &[u8]) -> Res<Vec<u8>> {
    use crate::meta::{GEO, RECORD, SORT};
    let mut o = vec![];
    let at = o.begin();
    if let Some(s) = score {
        o.f64("textScore", s);
        o.f64("score", s);
    }
    if q.asks & GEO != 0
        && let Some((d, place)) = q.filter.near().and_then(|n| n.closest(doc))
    {
        o.f64("geoNearDistance", d);
        o.raw(place.t, b"geoNearPoint", place.v);
    }
    if let Some((d, a)) = met {
        // collections are kept in the order of _id, where MongoDB reads its index
        let by_id = matches!((a, &q.sort[..]), ([Access::Scan { .. }], [(p, _)]) if p.s == "_id");
        let key = match a {
            [Access::Ids(_)] => vec![],
            _ if by_id => only_id(doc),
            _ => key_met(d, q, a, doc),
        };
        if key.len() > EMPTY.len() {
            o.doc("indexKey", &key);
        }
    }
    if q.asks & RECORD != 0 {
        o.i64("recordId", rid as i64 + 1);
    }
    if q.asks & SORT != 0 && !q.sort.is_empty() {
        let mut key = vec![];
        let mut known = o.clone();
        known.end(at);
        crate::meta::with(known, || crate::meta::sort_values(doc, &q.sort, &mut key))?;
        o.extend_from_slice(&key);
    }
    o.end(at);
    Ok(o)
}
/// The key by which a plan meets a document.
fn key_met(d: &Data, q: &Query, a: &[Access], doc: &[u8]) -> Vec<u8> {
    a.iter()
        .find_map(|a| match a {
            Access::Ids(_) => Some(only_id(doc)),
            Access::Index { name, ranges, skip, .. } => {
                let i = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name)?;
                let k = i.keys(doc).ok()?.v.into_iter().find(|k| {
                    // here without a record id at its end
                    let from = if *skip > 0 { i.first_fields(&[&k[..], &[0; 4]].concat(), *skip).unwrap_or(0) } else { 0 };
                    ranges.iter().any(|(lo, hi)| k[from..] >= lo[..] && k[from..] < hi[..])
                })?;
                i.def.values_of(doc, &k)
            }
            _ => None,
        })
        // a scan that was chosen over a range of ids
        .unwrap_or_else(|| if q.hint.is_none() && (by_id(&q.filter) || q.sorts_by_id()) { only_id(doc) } else { EMPTY.to_vec() })
}
/// Is this a collection of the server itself, which notablescan leaves alone?
fn ours(ns: &str) -> bool {
    matches!(ns.split('.').next(), Some("admin" | "config" | "local"))
}
/// Does the filter ask for something of _id, which always has an index?
fn by_id(m: &M) -> bool {
    match m {
        M::Path(p, _) => p.s == "_id",
        M::And(v) => v.iter().any(by_id),
        _ => false,
    }
}
/// Notes for $indexStats which indexes a plan reads.
fn used(d: &Data, a: &Access) {
    match a {
        Access::Index { name, .. } => {
            if let Some(i) = d.idx.iter().find(|i| i.def.name == *name) {
                i.uses.fetch_add(1, Relaxed);
            }
        }
        Access::Text(s) => {
            if let Some(i) = d.idx.iter().find(|i| i.def.name == s.name) {
                i.uses.fetch_add(1, Relaxed);
            }
        }
        Access::Or(v) => v.iter().for_each(|a| used(d, a)),
        _ => {}
    }
}
fn make_plan(db: &Db, c: &Coll, q: &Query, run: &mut Run) -> Res<Plan> {
    let mut only = state::allowed(c, q, run);
    loop {
        let d = c.look()?;
        let hint = q.hint.as_ref().and_then(|h| get(h, b""));
        let w = Want { filter: &q.filter, sort: &q.sort, limit: if q.limit > 0 { q.limit.saturating_add(q.skip) } else { 0 }, hint: hint.as_ref(), fields: q.fields.as_deref(), only: only.as_ref().map(|o| &o.0[..]), nulls: q.nulls, bounds: q.bounds.as_deref(), scored: q.asks & meta::TEXT != 0, skips: true, leads: run.view.is_none() && !q.keys && q.asks == 0 };
        match plan::choose(&d, &w)? {
            // settings that no plan can follow are passed over
            Choice::Ready(p) if matches!(p.access, Access::Scan { .. }) && only.as_ref().is_some_and(|o| o.1 && !o.0.iter().any(|v| get(&v.b, b"$natural").is_some())) => only = None,
            Choice::Ready(p) => {
                if crate::params::NO_SCAN.load(Relaxed) && matches!(p.access, Access::Scan { .. }) && !matches!(&q.filter, M::True) && !by_id(&q.filter) && !ours(&c.ns) {
                    let why = if hint.is_some() { "could not force a collection scan :: caused by :: not allowed to output a collection scan because 'notablescan' is enabled" } else { "No indexed plans available, and running with 'notablescan' 2" };
                    return err(291, format!("error processing query: ns={} planner returned error :: caused by :: {why}", c.ns));
                }
                run.scans += matches!(p.access, Access::Scan { .. }) as u64;
                run.saw(&p);
                if p.rivals && run.new.is_none() {
                    run.new = crate::seen::is_new(c, q);
                }
                if p.other.is_none() && !run.trying {
                    used(&d, &p.access);
                }
                return Ok(p);
            }
            Choice::NeedById => {
                drop(d);
                run.heavy()?;
                c.need_by_id(&db.log, &mut || run.tick(0))?;
            }
        }
    }
}
/// Would an index give what this query finds in that order?
pub fn in_order(c: &Coll, q: &Query, by: &[(Path, bool)], run: &mut Run) -> Res<bool> {
    let only = state::allowed(c, q, run);
    let hint = q.hint.as_ref().and_then(|h| get(h, b""));
    let w = Want { filter: &q.filter, sort: by, limit: 0, hint: hint.as_ref(), fields: None, only: only.as_ref().map(|o| &o.0[..]), nulls: q.nulls, bounds: None, scored: q.asks & meta::TEXT != 0, skips: false, leads: false };
    Ok(match plan::choose(&*c.look()?, &w)? {
        Choice::Ready(p) => p.sorted,
        Choice::NeedById => by[0].0.s == "_id",
    })
}
/// Reads a $text for the text index the collection has.
fn aim(c: &Coll, m: &mut M) -> Res<()> {
    if m.has_text() { search::aim(&*c.look()?, m) } else { Ok(()) }
}
/// The bytes a sort compares.
pub fn sort_key(doc: &[u8], sort: &[(Path, bool)], o: &mut Vec<u8>) -> Res<()> {
    let root = El { t: DOC, key: b"", v: doc };
    // an item an array gives by its place is compared whole, as in an index
    if let [(p, _)] = sort
        && p.segs.iter().skip(1).any(|s| crate::query::seg_index(s).is_some())
    {
        let k = crate::index::sort_keys(doc, sort)?;
        o.extend_from_slice(k.iter().min().map_or(&[][..], |k| k));
        return Ok(());
    }
    if sort.len() > 1 {
        let (mut one, mut n) = (None, 0);
        let numbered = sort.iter().any(|(p, _)| p.segs.iter().skip(1).any(|s| crate::query::seg_index(s).is_some()));
        for (p, _) in sort {
            if let Some(a) = first_array(root, &p.segs) {
                n += 1;
                if one.replace(a).is_some_and(|b| a != b) && !numbered {
                    return bad("cannot sort with keys that are parallel arrays");
                }
            }
        }
        if n > 1 || n == 1 && numbered {
            // fields inside one array are compared item by item, together
            let k = match crate::index::sort_keys(doc, sort) {
                Err(e) if e.code == 171 => return bad("cannot sort with keys that are parallel arrays"),
                k => k?,
            };
            o.extend_from_slice(k.iter().min().map_or(&[][..], |k| k));
            return Ok(());
        }
    }
    for (p, desc) in sort {
        if let Some(v) = p.segs.first().and_then(|s| crate::meta::sorted_by(s)) {
            encode_dir(&v.el(), *desc, o);
            continue;
        }
        // arrays sort by their lowest item, or highest when descending
        let mut best: Option<Vec<u8>> = None;
        let mut add = |e: &El| {
            let mut k = vec![];
            encode(e, &mut k);
            if best.as_ref().is_none_or(|b| if *desc { k > *b } else { k < *b }) {
                best = Some(k);
            }
        };
        if let [s] = &p.segs[..] {
            match get(doc, s) {
                Some(e) if e.t == ARRAY => {
                    if is_empty(e.v) {
                        add(&El { t: UNDEF, key: b"", v: b"" });
                    }
                    iter(e.v).for_each(|x| add(&x));
                }
                Some(e) => {
                    encode_dir(&e, *desc, o);
                    continue;
                }
                None => add(&El::MISSING),
            }
        } else {
            at_path(&root, &p.segs, false, &mut add);
        }
        let k = best.unwrap_or(vec![5]);
        o.extend(k.iter().map(|b| if *desc { !b } else { *b }));
    }
    Ok(())
}
/// The value a document sorts by at one path: of an array the lowest item, or the highest when descending.
pub fn sort_value(doc: &[u8], (p, desc): &(Path, bool)) -> V<'static> {
    let mut best: Option<V<'static>> = None;
    at_path(&El { t: DOC, key: b"", v: doc }, &p.segs, false, &mut |e| {
        let e = if e.t == MISSING { &El { t: NULL, key: b"", v: b"" } } else { e };
        if best.as_ref().is_none_or(|b| if *desc { e.cmp(&b.el()).is_gt() } else { e.cmp(&b.el()).is_lt() }) {
            best = Some(V::of(*e).owned());
        }
    });
    best.unwrap_or_else(V::null)
}
/// Does any of these paths run into an array?
pub fn over_array(doc: &[u8], sort: &[(Path, bool)]) -> bool {
    sort.iter().any(|(p, _)| first_array(El { t: DOC, key: b"", v: doc }, &p.segs).is_some())
}
/// The array a path runs into first, by address.
fn first_array(mut e: El, segs: &[Box<[u8]>]) -> Option<*const u8> {
    for s in segs {
        if e.t != DOC {
            break;
        }
        e = get(e.v, s)?;
    }
    (e.t == ARRAY).then_some(e.v.as_ptr())
}
/// Values at a path the way index keys see them, except that an array found at a position in another is opened as well,
/// and that an empty one has none.
pub fn values(v: &El, segs: &[Box<[u8]>], f: &mut dyn FnMut(&El)) {
    at_path(v, segs, true, f)
}
fn at_path(v: &El, segs: &[Box<[u8]>], open: bool, f: &mut dyn FnMut(&El)) {
    match (segs.split_first(), v.t) {
        (None, ARRAY) => {
            if is_empty(v.v) && !open {
                f(&El { t: UNDEF, key: b"", v: b"" });
            }
            iter(v.v).for_each(|x| f(&x))
        }
        (None, _) => f(v),
        (Some((s, rest)), DOC) => match get(v.v, s) {
            Some(e) => at_path(&e, rest, open, f),
            None => f(&El::MISSING),
        },
        (Some((s, rest)), ARRAY) => {
            if let Some(e) = crate::query::seg_index(s).and_then(|i| iter(v.v).nth(i)) {
                if rest.is_empty() && !open {
                    return f(&e); // it counts as one value
                }
                return at_path(&e, rest, open, f);
            }
            let mut any = false;
            for x in iter(v.v) {
                any = true;
                if x.t == DOC { at_path(&x, segs, open, f) } else { f(&El::MISSING) }
            }
            if !any {
                f(&El::MISSING);
            }
        }
        _ => f(&El::MISSING),
    }
}

/// The search of a $near: a circle around its centre that grows, of which each step reads only what is new. What lies
/// farther out than the circle, though in a cell that it touches, waits for a later step.
struct Rings {
    near: Near,
    /// What else is asked of a document.
    rest: M,
    /// What the keys begin with before the place.
    before: Vec<Vec<u8>>,
    access: Access,
    /// The part of the index that is being read.
    scan: Option<Scan>,
    seen: Option<HashSet<u32>>,
    /// Ranges of keys that have been read, in order.
    read: Vec<plan::Range>,
    /// Everything as near as this has been found; less than 0 at first.
    far: f64,
    /// How many the last ring had.
    gave: usize,
    wait: Vec<(f64, u32)>,
    /// The state of the collection all of this was found in, while there was only one.
    ver: Option<Option<u64>>,
}
impl Rings {
    fn new(q: &Query, before: Vec<Vec<u8>>, access: Access) -> Option<Box<Rings>> {
        let near = q.filter.near()?.clone();
        let mut rest = q.filter.without_near();
        rest.quick_first();
        Some(Box::new(Rings { near, rest, before, access, scan: None, seen: None, read: vec![], far: -1.0, gave: 0, wait: vec![], ver: None }))
    }
    /// The first circle: about as wide as the smallest cell around the centre with enough keys.
    fn first(&self, i: &Index, g: &Geo, want: i64) -> Option<f64> {
        let c = g.centre(&self.near)?;
        let (mut b, mut best) = (vec![], None::<f64>);
        for before in self.before.iter().take(20) {
            for back in [false, true] {
                let at = [&before[..], &c].concat();
                let mut p = if back { i.tree.seek_back(&at) } else { i.tree.seek(&at) };
                let mut n = 0;
                while i.tree.read(p, &mut b) && b.starts_with(before) && b.get(before.len()) == c.first() {
                    n += 1;
                    if n == want {
                        let far = g.apart(&self.near, &c, &b[before.len()..])?;
                        best = Some(best.map_or(far, |b| b.min(far)));
                        break;
                    }
                    p = if back { i.tree.prev(p) } else { i.tree.next(p) };
                }
            }
        }
        best
    }
    /// Begins the next ring.
    fn widen(&mut self, d: &Data, q: &Query) -> Res<()> {
        let Access::Index { name, .. } = &self.access else { return Ok(()) };
        let gone = || err(KILLED, "query plan killed :: index dropped");
        let Some(i) = d.ready().find(|i| i.def.name == *name) else { return gone() };
        let Kind::Geo(g) = &i.def.kind else { return gone() };
        let far = if self.far < 0.0 {
            let want = if q.limit > 0 { q.limit.saturating_add(q.skip).clamp(8, 200) } else { 50 };
            self.first(i, g, want).unwrap_or(f64::MAX).max(self.near.min * 1.1)
        } else {
            self.far * if self.gave == 0 { 4.0 } else { 2.0 }
        };
        self.far = far.min(self.near.max);
        if self.near.circle(self.far).is_none() {
            self.far = f64::INFINITY; // what `near.max` may be: a smaller number never ends
        }
        let mut all: Vec<plan::Range> = vec![];
        for [lo, hi] in g.around(&self.near, self.far).unwrap_or_default() {
            all.extend(self.before.iter().map(|b| ([&b[..], &lo].concat(), plan::after(&[&b[..], &hi].concat()))));
        }
        all.sort();
        let fresh = without(&all, &self.read);
        self.read = merged(std::mem::take(&mut self.read), all);
        let mut access = self.access.clone();
        if let Access::Index { ranges, .. } = &mut access {
            *ranges = fresh;
        }
        let mut scan = Scan::new(access, q);
        if self.seen.is_some() {
            scan.seen = self.seen.take();
        }
        self.scan = Some(scan);
        Ok(())
    }
    /// Reads on. Gives the records of a ring, nearest first, once it has been read; None: there are no more rings.
    fn more(&mut self, c: &Coll, d: &Data, log: &Log, q: &Query, run: &mut Run) -> Res<Option<Vec<u32>>> {
        if self.scan.is_none() {
            if self.far >= self.near.max {
                return Ok(None);
            }
            self.widen(d, q)?;
        }
        let Some(scan) = &mut self.scan else { return Ok(None) };
        self.ver = Some(self.ver.map_or(Some(d.ver), |v| v.filter(|v| *v == d.ver)));
        let (near, wait) = (&self.near, &mut self.wait);
        scan.step(c, d, log, &self.rest, run, &mut |rid, doc, _| {
            wait.extend(near.wanted(doc).map(|x| (x, rid)));
            Ok(true)
        })?;
        if !scan.done {
            return Ok(Some(vec![]));
        }
        self.seen = scan.seen.take();
        self.scan = None;
        let far = self.far;
        let mut ring: Vec<(f64, u32)> = self.wait.extract_if(.., |x| x.0 <= far).collect();
        ring.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.gave = ring.len();
        Ok(Some(ring.into_iter().map(|x| x.1).collect()))
    }
}
/// What of these sorted ranges is not in those.
fn without(a: &[plan::Range], b: &[plan::Range]) -> Vec<plan::Range> {
    let mut o = vec![];
    for (lo, hi) in a {
        let mut lo = lo.clone();
        for (x, y) in b.iter().filter(|(x, y)| *y > lo && x < hi).collect::<Vec<_>>() {
            if *x > lo {
                o.push((lo, x.clone()));
            }
            lo = y.clone();
        }
        if lo < *hi {
            o.push((lo, hi.clone()));
        }
    }
    o
}
fn merged(mut a: Vec<plan::Range>, b: Vec<plan::Range>) -> Vec<plan::Range> {
    a.extend(b);
    a.sort();
    let mut o: Vec<plan::Range> = vec![];
    for r in a {
        match o.last_mut() {
            Some(l) if r.0 <= l.1 => l.1 = r.1.max(std::mem::take(&mut l.1)),
            _ => o.push(r),
        }
    }
    o
}

/// An open query. Holds no lock between batches.
pub struct Cursor {
    pub c: Arc<Coll>,
    pub q: Query,
    pub plan: Plan,
    /// The query's filter with quick tests first, where that is another order.
    quick: Option<M>,
    scan: Scan,
    /// A $near that has not looked at all of its index yet.
    rings: Option<Box<Rings>>,
    /// Set after a sort: records in order.
    list: Option<std::vec::IntoIter<u32>>,
    /// After those of the list the scan goes on.
    more: bool,
    /// The collection's state while it was sorted: until it changes, the records are known to match.
    ver: Option<u64>,
    pub skip: i64,
    pub left: i64, // -1: no limit
    /// Whoever shows the documents is to add their record ids.
    pub rids: bool,
    pub done: bool,
    /// How many documents the collection had when it was last read from, and their bytes.
    pub size: (usize, usize),
    /// It has looked whether columns can help.
    /// Documents it has looked at, for how many of these it has asked for columns, and with how many it asks again.
    seen: u64,
    told: u64,
    next: u64,
    /// Between batches the client has had to ask for more.
    resumed: bool,
    /// It gives a random part of the collection.
    lot: Option<Box<Lot>>,
}

impl Cursor {
    pub fn open(db: &Db, c: Arc<Coll>, q: Query, run: &mut Run) -> Res<Cursor> {
        Cursor::joined(db, c, q, run, None)
    }
    /// Gives all documents in the order of a scan. No plan is made for it.
    pub fn whole(c: Arc<Coll>) -> Cursor {
        let (q, access) = (Query::default(), Access::Scan { back: false });
        let plan = Plan::new(access.clone(), true);
        Cursor { quick: None, scan: Scan::new(access, &q), rids: false, skip: 0, left: -1, c, q, plan, rings: None, list: None, more: false, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None }
    }
    /// Gives k random documents and maybe some more, each as likely as any other. None: all have to be read for that, or as good
    /// as all. Not in a snapshot, whose documents need not be those of now.
    pub fn some(c: &Arc<Coll>, k: usize, run: &mut Run) -> Res<Option<Cursor>> {
        if run.view.is_some() || k.saturating_mul(20) >= c.look()?.ids.count {
            return Ok(None);
        }
        let mut lot = Lot { lacks: k as i64, drawn: Default::default() };
        let Some(rids) = lot.draw(&*c.look()?) else { return Ok(None) };
        let mut cu = Cursor::whole(c.clone());
        cu.scan = Scan::new(Access::Records(rids), &cu.q);
        cu.lot = Some(Box::new(lot));
        run.saw(&cu.plan);
        Ok(Some(cu))
    }
    /// The query of a $lookup, which may know already where to look in place of a scan.
    pub fn joined(db: &Db, c: Arc<Coll>, mut q: Query, run: &mut Run, join: Option<&mut Join>) -> Res<Cursor> {
        aim(&c, &mut q.filter)?;
        let mut plan = make_plan(db, &c, &q, run)?;
        let only = join.map(|j| j.pick(db, &c, &q, &plan, run)).transpose()?.flatten();
        let mut scan = Scan::new(plan.access.clone(), &q);
        if let Some(v) = only {
            if !matches!(plan.access, Access::Scan { .. }) {
                plan = Plan { access: Access::Scan { back: false }, sorted: false, lead: None, ..plan };
            }
            (plan.other, scan) = (None, Scan::new(Access::Records(v), &q));
        }
        // not for documents by _id, which are few
        let quick = (!matches!(plan.access, Access::Ids(_)) && q.filter.waits()).then(|| {
            let mut m = q.filter.clone();
            m.quick_first();
            m
        });
        let mut cu = Cursor { quick, scan, rids: false, skip: q.skip, left: if q.limit > 0 { q.limit } else { -1 }, c, q, plan, rings: None, list: None, more: false, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None };
        if let Some(other) = cu.plan.other.take() {
            cu.attempt(db, run, *other)?;
            if cu.list.is_some() {
                return Ok(cu);
            }
        }
        if cu.q.sort.is_empty() && run.view.is_some() && cu.q.filter.near().is_some() {
            cu.sort(db, run, None)?;
        } else if let Some(v) = &run.view {
            cu.order_seen(db, &v.clone(), run)?;
        } else if cu.plan.near.as_ref().is_some_and(|v| !v.is_empty()) {
            cu.rings = Rings::new(&cu.q, cu.plan.near.take().unwrap(), cu.plan.access.clone());
            cu.list = Some(vec![].into_iter());
        } else if !cu.plan.sorted || cu.q.sort.is_empty() && cu.q.filter.near().is_some() {
            let lead = cu.plan.lead.filter(|_| cu.q.limit > 0 && !cu.tells());
            if let (Some((_, down)), [Access::Index { back, .. }]) = (lead, &mut cu.scan.access[..]) {
                *back = down;
            }
            cu.sort(db, run, lead.map(|l| l.0))?;
        }
        Ok(cu)
    }
    /// Looks for the first documents along the index that gives the order, and takes the other way if they do not come soon.
    #[cold]
    fn attempt(&mut self, db: &Db, run: &mut Run, (other, most, lead): plan::Other) -> Res<()> {
        let c = self.c.clone();
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) } else { plan::FIRST } as usize;
        let (keys, docs, budget, first) = (run.keys, run.docs, run.budget, self.plan.access.clone());
        let (mut list, mut go, mut same) = (vec![], true, true);
        while go && !self.scan.done && run.keys - keys < most as u64 {
            let d = c.look()?;
            if let Some(v) = &run.view {
                let over = v.txn.as_ref().and_then(|t| t.over(c.id));
                if self.q.limit <= 0 || (Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }).any() {
                    break; // the index need not keep to the order of the snapshot, so all of it would be read
                }
            }
            same &= self.ver.replace(d.ver).is_none_or(|v| v == d.ver);
            let looked = run.docs + run.keys;
            self.scan.most = CHUNK.min((most as u64 + keys - run.keys) as i64);
            go = self.scan.step(&c, &d, &db.log, self.quick.as_ref().unwrap_or(&self.q.filter), run, &mut |rid, _, _| {
                list.push(rid);
                Ok(list.len() < top)
            })?;
            drop(d);
            run.tick((run.docs + run.keys - looked) as i64)?;
        }
        if !same || run.view.is_some() {
            self.ver = None;
        }
        let found = !go || self.scan.done;
        let covered = matches!(first, Access::Index { covered: true, .. });
        if found && !covered && !self.q.keys {
            self.list = Some(list.into_iter());
            (self.more, self.scan.most) = (!self.scan.done && run.view.is_none(), CHUNK);
        } else {
            // what was read in vain, or is read again for its keys, is not part of the plan
            (run.keys, run.docs, run.budget, self.ver) = (keys, docs, budget, None);
            if !found {
                (self.plan.access, self.plan.sorted, self.plan.lead, self.plan.trimmed) = (other, false, lead, false);
                if run.plan == first.summary() {
                    run.plan.clear();
                }
            }
            self.scan = Scan::new(self.plan.access.clone(), &self.q);
        }
        run.saw(&self.plan);
        used(&*c.look()?, &self.plan.access);
        Ok(())
    }
    /// How many places there are to look at, if it is going to read a whole collection in the order of the records and nothing
    /// else: then parts of it can be read at the same time, see `only`.
    pub fn places(&self, run: &Run) -> Res<Option<usize>> {
        let Cursor { scan, list, rings, skip, left, rids, .. } = self;
        let plain = matches!(scan.access[..], [Access::Scan { back: false }]) && list.is_none() && rings.is_none() && !scan.tail && !scan.keys && !scan.sorts;
        let fresh = !scan.at.begun && !matches!(scan.access[..], [Access::Records(_)]) && scan.branch == 0 && !scan.done && !self.done;
        let all = *skip == 0 && *left == -1 && !rids && !self.tells();
        if plain && fresh && all && run.view.is_none() && self.c.capped.is_none() { Ok(Some(self.c.look()?.ids.len())) } else { Ok(None) }
    }
    /// Does it find all that is asked for in the keys of an index, where a missing field is null?
    pub fn fills(&self) -> bool {
        self.q.nulls && matches!(self.scan.access[..], [Access::Index { covered: true, .. }])
    }
    /// Is it about to follow an index for so large a part of the collection that reading columns from end to end is less work?
    pub fn broad(&self, run: &Run) -> Res<bool> {
        let Cursor { scan, q, .. } = self;
        let [Access::Index { name, ranges, skip: 0, .. }] = &scan.access[..] else { return Ok(false) };
        /// A key that is followed costs as much as so many rows of a few columns.
        const ROWS: usize = 32;
        let asked = q.hint.is_some() || q.bounds.is_some() || !q.sort.is_empty() || scan.keys || self.rids || self.skip != 0 || self.left != -1 || self.tells();
        let begun = self.done || self.list.is_some() || self.rings.is_some() || scan.done || scan.leap.is_some() || scan.branch > 0 || scan.at.n > 0 || scan.at.begun;
        if asked || begun || run.view.is_some() || self.c.capped.is_some() || self.gone(run) {
            return Ok(false);
        }
        let d = self.c.look()?;
        let enough = d.ids.len() / ROWS;
        let Some(ix) = d.idx.iter().find(|i| i.def.name == *name).filter(|_| enough > cols::LEAST / ROWS) else { return Ok(false) };
        let mut n = 0;
        for (lo, hi) in ranges {
            if n < enough {
                n += ix.tree.count_on(lo, hi, enough - n).0;
            }
        }
        Ok(n >= enough)
    }
    /// Another one that finds the same, for another thread.
    pub fn again(&self) -> Cursor {
        let q = Query { filter: self.q.filter.clone(), ..Query::default() };
        Cursor { quick: self.quick.clone(), scan: Scan::new(Access::Scan { back: false }, &q), rids: false, skip: 0, left: -1, c: self.c.clone(), q, plan: self.plan.clone(), rings: None, list: None, more: false, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None }
    }
    /// Has it read these places next, and then end. False: the collection ends before them.
    pub fn only(&mut self, from: usize, to: usize) -> Res<bool> {
        if from >= self.c.look()?.ids.len() {
            return Ok(false);
        }
        let at = if from == 0 { At::default() } else { At { begun: true, rid: from as u32 - 1, ..At::default() } };
        (self.scan.at, self.scan.end, self.scan.branch, self.scan.done, self.done) = (at, to, 0, false, false);
        self.scan.picked.list.clear();
        self.scan.settle();
        Ok(true)
    }
    /// Stays open at the end, for the documents that come later. An empty collection has no end to wait at.
    pub fn follow(&mut self) -> Res<()> {
        let ids = &self.c.look()?.ids;
        if self.c.capped.is_none() {
            return bad(format!("error processing query: ns={} tailable cursor requested on non capped collection", self.c.ns));
        }
        self.scan.tail = ids.count > 0;
        Ok(())
    }
    pub fn follows(&self) -> bool {
        self.scan.tail
    }
    /// The collection and the version of its data that a cursor which waits for more has come to.
    pub fn stands(&self) -> Option<(Arc<Coll>, u64)> {
        self.scan.tail.then(|| Some((self.c.clone(), self.c.version()?))).flatten()
    }
    /// An index gives a snapshot in order only as long as no record differs from its newest version.
    fn order_seen(&mut self, db: &Db, v: &View, run: &mut Run) -> Res<()> {
        let c = self.c.clone();
        let Some(Access::Index { name, back, .. }) = self.scan.access.first().filter(|_| self.scan.access.len() == 1) else {
            return if self.plan.sorted && (self.q.sort.is_empty() || matches!(self.scan.access[..], [Access::Scan { .. } | Access::Records(_)])) { Ok(()) } else { self.sort(db, run, None) };
        };
        let d = c.look()?;
        let over = v.txn.as_ref().and_then(|t| t.over(c.id));
        let clean = !Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.any();
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) } else { i64::MAX };
        if self.q.sort.is_empty() && clean {
            return Ok(()); // no order was asked for, and until others write it is that of the index
        }
        if self.plan.sorted && clean && top <= 1000 {
            // the few that are asked for, all under this one lock
            let mut list = vec![];
            let Cursor { scan, q, quick, .. } = self;
            let m = quick.as_ref().unwrap_or(&q.filter);
            let mut go = true;
            while go && !scan.done {
                go = scan.walk(&d, &db.log, m, None, run, &mut |rid, _, _| {
                    list.push(rid);
                    Ok((list.len() as i64) < top)
                })?;
                run.tick(CHUNK)?;
            }
            self.list = Some(list.into_iter());
            return Ok(());
        }
        let asked = self.q.sort.clone();
        if asked.is_empty()
            && let Some(i) = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name)
        {
            self.q.sort = i.def.key.iter().map(|(p, desc)| (p.clone(), *desc != *back)).collect();
        }
        drop(d);
        let r = self.sort(db, run, None);
        self.q.sort = asked;
        r
    }
    fn gone(&self, run: &Run) -> bool {
        // a snapshot from before the drop goes on
        self.c.drop.load(Acquire) && run.view.as_ref().is_none_or(|v| v.snap.ts >= self.c.gone.load(Acquire))
    }
    /// Asks for nothing but the first document for each value of a field, or the first and the last, of those that follow one
    /// another in the index. It may give more. Only where it leaves out no error, and no document in place of another.
    pub fn leap(&mut self, path: &str, last: bool, run: &mut Run) -> Res<()> {
        let Cursor { q, scan, .. } = self;
        let [Access::Index { name, dedup: false, .. }] = &scan.access[..] else { return Ok(()) };
        if run.view.is_some() || self.list.is_some() || self.skip > 0 || self.left >= 0 || scan.keys || q.asks != 0 || q.filter.has_expr() || !plan::filter_fields(&q.filter, &mut vec![]) {
            return Ok(());
        }
        let d = self.c.look()?;
        let numbered = |p: &Path| p.segs.iter().any(|s| crate::query::seg_index(s).is_some());
        let Some(i) = d.ready().find(|i| i.def.name == *name) else { return Ok(()) };
        let Some(n) = i.def.key.iter().position(|(p, _)| p.s == path && !numbered(p)) else { return Ok(()) };
        if matches!(i.def.kind, Kind::Plain) && i.def.rule.is_none() && !i.multikey && !i.cut {
            scan.leap = Some(Leap { fields: n + 1, last, won: 0, lost: 0 });
            run.plan = run.plan.replacen("IXSCAN", "DISTINCT_SCAN", 1);
        }
        Ok(())
    }
    pub fn leaps(&self) -> bool {
        self.scan.leap.is_some()
    }
    /// Has columns made for the fields of its filter, if it is worth it, and uses them.
    pub fn aid(&mut self, db: &Db, run: &mut Run, reads: Reads) -> Res<()> {
        if self.scan.picks.is_some() || !self.scans(run) || cols::blind(&self.q.filter) {
            return Ok(());
        }
        let mut names = vec![];
        cols::fields(&self.q.filter, &mut names);
        if matches!(reads, Reads::All) && !run.pooled() && self.c.look()?.ids.len() > cols::QUICK {
            run.heavy()?;
        }
        if cols::prepare(&self.c, &db.log, &names, false, reads, run)? {
            self.scan.picks = Some(names);
        }
        Ok(())
    }
    /// Is it about to read a whole collection, with nothing but its filter to go by?
    fn scans(&self, run: &Run) -> bool {
        let Cursor { scan, list, rings, .. } = self;
        matches!(scan.access[..], [Access::Scan { .. }]) && scan.branch == 0 && !scan.done && !self.done && list.is_none() && rings.is_none() && !scan.tail && run.view.is_none() && self.c.capped.is_none()
    }
    /// How many documents it will give, when columns can tell. None: nothing has been read yet.
    pub fn reckon(&self, db: &Db, run: &mut Run) -> Res<Option<i64>> {
        if matches!(self.q.filter, M::True) || cols::parted(&self.q.filter) || self.places(run)?.is_none() || self.gone(run) {
            return Ok(None);
        }
        let mut names = vec![];
        cols::fields(&self.q.filter, &mut names);
        if !cols::prepare(&self.c, &db.log, &names, false, Reads::All, run)? {
            return Ok(None);
        }
        let (mut n, looked) = (0, run.docs);
        self.over_columns(db, run, &names, &mut |p, part, run| {
            let (some, docs) = p.count(part.start, part.end)?;
            n += some;
            run.docs += docs;
            Ok(true)
        })
        .map(|done| {
            if done {
                return Some(n as i64);
            }
            run.docs = looked;
            None
        })
    }
    /// Lets `f` look at the columns of these fields with its filter, part after part, each under another lock. False: they can't be
    /// used, or `f` said so.
    pub fn over_columns(&self, db: &Db, run: &mut Run, names: &[String], f: &mut dyn FnMut(&Pick, std::ops::Range<usize>, &mut Run) -> Res<bool>) -> Res<bool> {
        let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
        if !run.pooled() && self.c.look()?.ids.len() > cols::QUICK {
            run.heavy()?;
        }
        const LONG: std::time::Duration = cols::BRIEF;
        let (mut from, mut waits, mut part, mut told) = (0, 0, cols::PART / 4, cols::Told::default());
        loop {
            let d = self.c.look()?;
            if self.gone(run) {
                return Ok(false);
            }
            let Some(s) = d.cols.view(&d, &db.log, &names) else { return Ok(false) };
            let Some(p) = Pick::new(&s, &d, &db.log, &self.q.filter, &mut told)? else {
                if !told.more {
                    return Ok(false);
                }
                drop(s);
                drop(d);
                run.tick(1)?;
                continue;
            };
            let (to, began) = ((from + part).min(p.rows()), Instant::now());
            let Some(unsure) = p.unsure(from, to) else { return Ok(false) };
            // a wait for the disk is for when no lock is held
            if waits < TRIES && d.lacks(&db.log, unsure.iter().copied(), &mut run.cold) {
                waits += 1;
                drop(p);
                drop(s);
                drop(d);
                run.tick(1)?;
                continue;
            }
            waits = 0;
            if !f(&p, from..to, run)? {
                return Ok(false);
            }
            let done = to >= p.rows();
            drop(p);
            drop(s);
            drop(d);
            if done {
                return Ok(true);
            }
            from = to;
            part = match began.elapsed() {
                // shorter parts only take longer in all, unless it is the rows that take so long
                t if t > LONG => (part / 2).max(if t > LONG * 5 { cols::PART / 8 } else { cols::PART.min(part) }),
                t if t < LONG / 4 => (part * 2).min(cols::REGION),
                _ => part,
            };
            run.tick(0)?;
        }
    }
    /// Gives each value that a field has in the documents it would give at least once. False: the columns can't tell, but may
    /// have given some of them.
    pub fn different(&self, db: &Db, run: &mut Run, path: &str, f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<bool> {
        let mut names = vec![path.to_string()];
        cols::fields(&self.q.filter, &mut names);
        if cols::parted(&self.q.filter) || self.places(run)?.is_none() || !cols::prepare(&self.c, &db.log, &names, true, Reads::All, run)? {
            return Ok(false);
        }
        let looked = run.docs;
        let done = self.over_columns(db, run, &names, &mut |p, part, run| {
            let docs = cols::values(p, part, path, f)?;
            run.docs += docs.unwrap_or(0);
            Ok(docs.is_some())
        })?;
        if !done {
            run.docs = looked;
        }
        Ok(done)
    }
    /// Before a sort: the records that can be among the first `top`, if columns tell which these are.
    fn narrow(&self, db: &Db, run: &mut Run, top: usize) -> Res<Option<Narrow>> {
        let [(first, down), rest @ ..] = &self.q.sort[..] else { return Ok(None) };
        let fresh = self.scans(run) && !self.scan.at.begun && matches!(self.scan.access[..], [Access::Scan { back: false }]) && !self.scan.keys;
        let n = self.c.look()?.ids.len();
        // with two arrays among the other fields there may be an error to report
        let unsure = rest.iter().filter(|(p, _)| p.s != "_id").count() > 1;
        // what is by chance must be asked once
        let chance = self.q.filter.any(&|m| matches!(m, M::Sample(_) | M::Where(_)) || matches!(m, M::Expr(e) if !crate::gather::steady(e)));
        if !fresh || unsure || chance || cols::parted(&self.q.filter) || top > n / 8 || self.tells() || self.q.filter.near().is_some() {
            return Ok(None);
        }
        let mut names = vec![first.s.clone()];
        cols::fields(&self.q.filter, &mut names);
        if !cols::prepare(&self.c, &db.log, &names, true, Reads::All, run)? {
            return Ok(None);
        }
        // a few more, as some may be written before they are read
        let (mut found, looked, most) = (Narrow { list: vec![], ends: vec![] }, run.docs, top + top / 4 + 8);
        let done = self.over_columns(db, run, &names, &mut |p, part, run| {
            let Some((list, docs)) = cols::first(p, part, &first.s, *down, most, !rest.is_empty())? else { return Ok(false) };
            run.docs += docs - list.len() as u64;
            let all = list.len() < most;
            found.list.extend(list.into_iter().filter_map(|r| Some((r, p.off(r)?))));
            found.ends.push((found.list.len(), all));
            // each part gives as many
            Ok(found.list.len() <= n / 8)
        })?;
        if !done {
            run.docs = looked;
        }
        Ok(done.then_some(found))
    }
    /// The records of the documents it will give, when an index can tell these by its keys alone: up to `most` from where `at` says,
    /// under the lock of `d`. False: it can't. At the end `at` is None.
    pub fn records(&self, d: &Data, run: &mut Run, at: &mut Option<(usize, Vec<u8>)>, most: usize, out: &mut Vec<u32>) -> bool {
        let Cursor { scan, q, .. } = self;
        let [Access::Index { name, ranges, skip: 0, back: false, dedup: false, covered: false, .. }] = &scan.access[..] else { return false };
        let fresh = self.skip == 0 && self.left == -1 && !self.rids && !self.tells() && !self.done && self.list.is_none() && self.rings.is_none() && !scan.done && scan.leap.is_none() && scan.seen.is_none() && scan.branch == 0 && scan.at.n == 0 && !scan.at.begun && !scan.keys;
        let Some(ix) = d.idx.iter().find(|i| i.def.name == *name).filter(|_| fresh && run.view.is_none() && !self.gone(run)) else { return false };
        while let Some((r, key)) = at {
            let Some((lo, hi)) = ranges.get(*r) else {
                *at = None;
                break;
            };
            if !ix.tells(&q.filter, lo, hi) {
                return false;
            }
            if let Some(next) = ix.tree.rids(if key.is_empty() { lo } else { key }, hi, most, out) {
                *key = next;
                run.keys += out.len() as u64;
                return true;
            }
            (*r, *key) = (*r + 1, vec![]);
        }
        run.keys += out.len() as u64;
        true
    }
    /// How many documents it will give, when an index can tell that by whole leaves: where every key in its ranges is that of a
    /// match. None when it takes a look at each, and then nothing has been read yet.
    pub fn tally(&self, run: &mut Run) -> Res<Option<i64>> {
        const STEP: usize = 1 << 18; // about 0.1 ms, as writers wait meanwhile
        let Cursor { scan, q, left, .. } = self;
        let [Access::Index { name, ranges, skip: 0, dedup: false, .. }] = &scan.access[..] else { return Ok(None) };
        if run.view.is_some() || self.done || self.list.is_some() || self.rings.is_some() || scan.leap.is_some() || scan.seen.is_some() || scan.done || scan.branch > 0 || scan.at.n > 0 || scan.at.begun {
            return Ok(None);
        }
        let skip = self.skip.max(0) as usize;
        let want = if *left < 0 { usize::MAX } else { skip.saturating_add(*left as usize) };
        let mut n = 0;
        for (lo, hi) in ranges {
            let mut from = Some(lo.clone());
            while let Some(key) = from.take().filter(|_| n < want) {
                let d = self.c.look()?;
                // each time, as others may have written since: an array, say
                let ix = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name);
                let Some(ix) = ix.filter(|i| !self.gone(run) && i.tells(&q.filter, lo, hi)) else { return Ok(None) };
                let (some, next) = ix.tree.count_on(&key, hi, STEP.min(want - n));
                drop(d);
                n += some;
                if next.is_some() {
                    run.tick(some as i64 / 64)?;
                }
                from = next;
            }
        }
        let n = n.min(want);
        run.keys += n as u64;
        Ok(Some(n.saturating_sub(skip) as i64))
    }
    /// Does `$meta` have anything to give for the documents this finds?
    pub fn tells(&self) -> bool {
        self.q.asks != 0 || self.q.filter.has_text()
    }
    /// sort() where each range of an index has its documents in order: leaves a range as soon as the rest of it comes too late.
    /// False: it is not so, and nothing was read.
    fn sort_legs(&mut self, db: &Db, run: &mut Run) -> Res<bool> {
        let top = self.q.limit.saturating_add(self.q.skip);
        if self.q.limit <= 0 || top > plan::TRY {
            return Ok(false);
        }
        let Cursor { scan, q, quick, c, ver, .. } = self;
        let m = quick.as_ref().unwrap_or(&q.filter);
        // the first ones so far, the last of them on top; equal ones by their record, as sort() has them
        let mut first: std::collections::BinaryHeap<(Box<[u8]>, u32)> = Default::default();
        let (mut k, mut same, mut begun) = (vec![], true, false);
        let keys = std::mem::take(&mut scan.keys);
        while !scan.done {
            let d = c.look()?;
            let [Access::Index { name, ranges, skip: 0, back, dedup: false, .. }] = &mut scan.access[..] else { break };
            let ix = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name && i.done());
            if !begun {
                let Some(b) = ix.and_then(|i| plan::legs(i, ranges, &q.sort)) else { break };
                (*back, begun) = (b, true);
            }
            // an array or a long key may have come since: then all is read
            let orderly = ix.is_some_and(|i| !i.multikey && !i.cut);
            same &= ver.replace(d.ver).is_none_or(|v| v == d.ver);
            let looked = run.docs + run.keys;
            loop {
                let more = scan.step(c, &d, &db.log, m, run, &mut |rid, doc, _| {
                    k.clear();
                    sort_key(doc, &q.sort, &mut k)?;
                    let last = first.peek().filter(|_| first.len() as i64 == top);
                    if last.is_some_and(|l| k[..] > l.0[..]) {
                        return Ok(!orderly);
                    }
                    // (a document that was changed meanwhile can be met again in another range)
                    if last.is_some_and(|l| (&k[..], rid) >= (&l.0[..], l.1)) || !same && first.iter().any(|x| x.1 == rid) {
                        return Ok(true);
                    }
                    if last.is_some() {
                        first.pop();
                    }
                    first.push((k[..].into(), rid));
                    Ok(true)
                })?;
                if more {
                    break;
                }
                // on to the next range
                (scan.at.n, scan.at.begun, scan.ahead) = (scan.at.n + 1, false, 4);
                if (run.docs + run.keys - looked) as i64 >= CHUNK {
                    break;
                }
            }
            drop(d);
            run.tick((run.docs + run.keys - looked) as i64)?;
        }
        scan.keys = keys;
        if begun {
            if !same {
                *ver = None;
            }
            run.sorts += 1;
            self.list = Some(first.into_sorted_vec().into_iter().map(|x| x.1).collect::<Vec<_>>().into_iter());
        }
        Ok(begun)
    }
    /// With `lead`, documents come in the order of that many of the first fields, so that not all need to be looked at.
    fn sort(&mut self, db: &Db, run: &mut Run, lead: Option<usize>) -> Res<()> {
        if lead.is_none() && self.sort_legs(db, run)? {
            return Ok(());
        }
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) as usize } else { usize::MAX };
        for _ in 0..3 {
            let some = if lead.is_none() && top < 100_000 { self.narrow(db, run, top)? } else { None };
            let Some(some) = some else { break };
            let all = std::mem::replace(&mut self.scan.access, vec![Access::Records(some.list.iter().map(|x| x.0).collect())]);
            self.sort_all(db, run, None)?;
            let Scan { access, at, branch, done, seen, .. } = &mut self.scan;
            (*access, *at, *branch, *seen) = (all, At::default(), 0, None);
            if some.holds(&*self.c.look()?, top) {
                return Ok(());
            }
            (*done, self.list) = (false, None);
            run.sorts -= 1;
        }
        self.sort_all(db, run, lead)
    }
    fn sort_all(&mut self, db: &Db, run: &mut Run, lead: Option<usize>) -> Res<()> {
        let tell = self.tells() && self.q.sort.iter().any(|(p, _)| p.s.starts_with('\0'));
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) as usize } else { usize::MAX };
        let mut v: Vec<(Box<[u8]>, u32)> = vec![];
        let (mut mem, mut k, mut held) = (0, vec![], crate::work::Mem::default());
        let mut worst: Option<Box<[u8]>> = None;
        let room = |v: &Vec<(Box<[u8]>, u32)>| v.capacity() * std::mem::size_of::<(Box<[u8]>, u32)>();
        // what does not fit in memory goes to disk, sorted
        let (most, mut runs) = (crate::runs::share(), None);
        let spill = |runs: &mut Option<Runs>, v: &mut Vec<(Box<[u8]>, u32)>, size: usize| {
            v.sort_unstable();
            Runs::add(runs, &db.log, size, v.iter().map(|(k, rid)| (&k[..], *rid as u64, &[][..])))?;
            *v = vec![];
            Ok::<_, Err>(())
        };
        self.aid(db, run, Reads::All)?;
        self.next = u64::MAX;
        let Cursor { scan, q, quick, c, ver, .. } = self;
        let m = quick.as_ref().unwrap_or(&q.filter);
        let near = if q.sort.is_empty() { q.filter.near() } else { None };
        if run.on_disk {
            held.share();
        }
        let mut same = true;
        let keys = std::mem::take(&mut scan.keys); // the order is that of the documents
        let (mut met, mut edge, mut go) = (0, None, true);
        while go && !scan.done {
            let d = c.look()?;
            same &= ver.replace(d.ver).is_none_or(|v| v == d.ver);
            let looked = run.docs + run.keys;
            go = scan.step(c, &d, &db.log, m, run, &mut |rid, doc, run| {
                k.clear();
                met += 1;
                if let Some(n) = lead.filter(|_| met >= top) {
                    // those after the last one wanted can only come before it while these fields are the same
                    sort_key(doc, &q.sort[..n], &mut k)?;
                    if edge.get_or_insert_with(|| k.clone()) != &k {
                        return Ok(false);
                    }
                    k.clear();
                }
                match near {
                    Some(n) => n.sort_key(doc, &mut k),
                    None if tell => crate::meta::with(told(q, None, run.score, rid, doc)?, || sort_key(doc, &q.sort, &mut k))?,
                    None => sort_key(doc, &q.sort, &mut k)?,
                }
                if worst.as_ref().is_some_and(|w| k[..] > w[..]) {
                    return Ok(true);
                }
                mem += k.len() + 40;
                v.push((k[..].into(), rid));
                if top < 100_000 && v.len() > top * 2 + 256 {
                    v.select_nth_unstable(top);
                    v.truncate(top + 1);
                    worst = v.iter().max().map(|x| x.0.clone());
                    mem = v.iter().map(|x| x.0.len() + 40).sum();
                }
                if v.len() % 1024 == 0 {
                    held.set(mem.max(room(&v)))?;
                }
                if mem > SORT_MEM && !run.on_disk && near.is_none() {
                    return err(292, "Sort exceeded memory limit of 104857600 bytes, but did not opt in to external sorting.");
                }
                Ok(true)
            })?;
            drop(d);
            if run.on_disk {
                held.set(mem.max(room(&v)))?;
                if held.full(most) {
                    run.heavy()?;
                    spill(&mut runs, &mut v, mem)?;
                    mem = 0;
                    held.set(0)?;
                }
            }
            run.tick((run.docs + run.keys - looked) as i64)?;
        }
        scan.keys = keys;
        if !same {
            *ver = None;
        }
        run.sorts += 1;
        let list = if runs.is_some() {
            spill(&mut runs, &mut v, mem)?;
            drop(v);
            let (runs, mut list) = (runs.unwrap(), vec![]);
            run.spills += runs.count();
            // the list takes far less than the indexes do, so it must not fail either
            held = crate::work::Mem::default();
            held.share();
            runs.merge(&mut |rid, _| {
                list.push(rid as u32);
                if list.len() % 65536 == 0 {
                    held.set(list.len() * 4)?;
                }
                Ok(list.len() < top)
            })?;
            list
        } else {
            held.settle();
            v.sort_unstable();
            v.truncate(top);
            v.into_iter().map(|x| x.1).collect()
        };
        self.list = Some(list.into_iter());
        Ok(())
    }
    /// Is to stay open until the client asks for more.
    pub fn rest(&mut self) {
        self.resumed = true;
        self.scan.settle();
    }
    /// Gives matching documents to f until it says stop or the query ends (then `done` is set).
    pub fn each(&mut self, db: &Db, run: &mut Run, f: &mut dyn FnMut(u32, &[u8]) -> Res<bool>) -> Res<()> {
        let mut go = true;
        let tell = self.tells();
        let mut before = run.docs;
        while go && !self.done && self.left != 0 {
            // many queries find what they want at once
            self.seen += run.docs - std::mem::replace(&mut before, run.docs);
            if self.seen >= self.next {
                let docs = (self.seen - std::mem::replace(&mut self.told, self.seen)) as usize;
                self.next = self.seen + self.seen / 8;
                self.aid(db, run, Reads::More { docs, make: !self.resumed })?;
            }
            if self.gone(run) {
                if let Some(now) = db.catalog()?.colls.values().find(|c| c.uuid == self.c.uuid && c.ns != self.c.ns && c.db_name() == self.c.db_name()) {
                    return err(KILLED, format!("collection renamed from '{}' to '{}'. UUID {}", self.c.ns, now.ns, crate::options::shown_uuid(&now.uuid)));
                }
                return err(KILLED, format!("collection dropped. UUID {}", crate::options::shown_uuid(&self.c.uuid)));
            }
            let looked = run.docs + run.keys;
            let c = self.c.clone();
            let d = c.look()?;
            let Cursor { skip, left, q, quick, scan, list, ver, size, .. } = self;
            let m = quick.as_ref().unwrap_or(&q.filter);
            *size = (d.ids.count, d.bytes as usize);
            let same = *ver == Some(d.ver);
            let index = (q.asks & crate::meta::INDEX != 0 && q.filter.near().is_none()).then(|| scan.access.clone());
            let (q, met) = (&*q, index.as_ref().map(|a| (&*d, &a[..])));
            let most = if *left > 0 { left.saturating_add(*skip).min(MANY as i64) as usize } else { MANY };
            // `shown`: what the caller gets of the document
            let mut take = |rid: u32, doc: &[u8], shown: &[u8], run: &mut Run| -> Res<bool> {
                if *skip > 0 {
                    *skip -= 1;
                    return Ok(true);
                }
                if *left > 0 {
                    *left -= 1;
                }
                if let Some(l) = &mut self.lot {
                    l.lacks -= 1;
                }
                let more = if tell { crate::meta::with(told(q, met, run.score, rid, doc)?, || f(rid, shown))? } else { f(rid, shown)? };
                Ok(more && *left != 0)
            };
            if let Some(l) = list {
                let mut n = 0;
                let view = run.view.clone();
                let over = view.as_ref().and_then(|v| v.txn.as_ref()?.over(c.id));
                let doc_of = |rid| match &view {
                    None => d.doc(&db.log, rid),
                    Some(v) => Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.doc(rid),
                };
                loop {
                    scan.ahead = MANY;
                    if view.is_none() && Scan::lacks(&mut scan.ahead, &mut scan.tries, &d, &db.log, l.as_slice().iter().copied().take(most), run) {
                        break;
                    }
                    let Some(rid) = l.next() else {
                        if std::mem::take(&mut self.more) {
                            *list = None;
                            break;
                        }
                        let Some(r) = &mut self.rings else {
                            self.done = true;
                            break;
                        };
                        match r.more(&c, &d, &db.log, q, run)? {
                            None => self.rings = None,
                            Some(v) => {
                                *l = v.into_iter();
                                *ver = r.ver.flatten();
                            }
                        }
                        break;
                    };
                    if let Some(doc) = doc_of(rid) {
                        work::spend(1)?;
                        let met = if q.keys { key_met(&d, q, &scan.access, doc) } else { vec![] };
                        run.score = scan.hits.as_ref().and_then(|h| h.score(rid));
                        let shown = if q.keys { met.into() } else { like_key(&d, &scan.access, q.nulls, doc) };
                        if (same || matches(scan.again(&d, run, m), doc)?) && !take(rid, doc, &shown, run)? {
                            go = false;
                            break;
                        }
                    }
                    n += 1;
                    if n > CHUNK {
                        break;
                    }
                }
            } else {
                scan.dry = false;
                go = scan.step(&c, &d, &db.log, m, run, &mut |rid, doc, run| take(rid, doc, doc, run))? && !scan.dry;
                if go && scan.done {
                    self.done = true;
                    // too many were removed before their turn
                    if let Some(lot) = self.lot.as_mut().filter(|l| l.lacks > 0)
                        && let Some(more) = lot.draw(&d).or_else(|| lot.rest(&d))
                    {
                        self.done = false;
                        *scan = Scan::new(Access::Records(more), q);
                    }
                }
            }
            if self.left == 0 {
                self.done = !self.scan.tail; // that cursor stays, though it gives nothing more
                go = false;
            }
            drop(d);
            if !self.done {
                run.tick((run.docs + run.keys - looked) as i64)?;
            }
        }
        Ok(())
    }
}
/// The projected document (or the whole one) appended to o.
pub fn emit(doc: &[u8], p: &Option<Proj>, m: &M, o: &mut Vec<u8>) -> Res<()> {
    match p {
        None => o.extend_from_slice(doc),
        Some(p) => p.apply(doc, m, o)?,
    }
    Ok(())
}

/// Finds a collection for a command, which in a transaction may be one that others do not see yet.
pub fn find_coll(db: &Db, run: &Run, ns: &str) -> Res<Option<Arc<Coll>>> {
    match &run.view {
        None => db.coll(ns),
        Some(_) => find_any(db, run, ns)?.map(|c| db.no_view(c)).transpose(),
    }
}
/// The same, but it may be a view.
pub fn find_any(db: &Db, run: &Run, ns: &str) -> Res<Option<Arc<Coll>>> {
    match &run.view {
        None => db.any(ns),
        Some(View { txn: Some(t), snap, .. }) => t.coll(db, ns, snap.ts),
        Some(v) => db.coll_at(ns, v.snap.ts),
    }
}
/// How many documents there are.
pub fn total(db: &Db, c: &Coll, run: &Run) -> Res<i64> {
    let d = c.look()?;
    let Some(v) = &run.view else { return Ok(d.ids.count as i64) };
    let over = v.txn.as_ref().and_then(|t| t.over(c.id));
    Ok(Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.count())
}
/// A collection's data on its way to be changed: for good, or as part of a transaction.
pub struct Target<'a> {
    pub d: &'a mut Data,
    pub db: &'a Db,
    pub c: &'a Coll,
    view: Option<&'a View>,
}
impl<'a> Target<'a> {
    pub fn new(d: &'a mut Data, db: &'a Db, c: &'a Coll, view: Option<&'a View>) -> Target<'a> {
        Target { d, db, c, view: view.filter(|v| v.txn.is_some()) }
    }
    /// May a transaction write here at all?
    fn open(&self) -> Res<()> {
        if self.view.is_some() && self.c.capped.is_some() {
            return err(263, format!("Collection '{}' is a capped collection. Writes in transactions are not allowed on capped collections.", self.c.ns));
        }
        if self.view.is_some() && self.c.series {
            return err(263, format!("Cannot write to a time-series collection in a multi-document transaction: {}", self.c.ns));
        }
        if self.view.is_some_and(|v| self.c.drop.load(Acquire) || self.c.altered.load(Acquire) > v.snap.ts) {
            return err(crate::mvcc::CONFLICT, format!("Caused by :: Unable to write to collection '{}' due to catalog changes; please retry the operation :: Please retry your operation or multi-document transaction.", self.c.ns));
        }
        Ok(())
    }
    pub fn insert(&mut self, doc: &[u8]) -> Res<u32> {
        self.open()?;
        if self.view.is_some() {
            work::grow()?; // nothing can be refused any more when it commits
        }
        match self.view {
            None => self.d.insert(&self.db.log, self.c, doc),
            Some(v) => v.txn.as_ref().unwrap().insert(self.d, &self.db.log, self.c, v.snap.ts, doc),
        }
    }
    pub fn replace(&mut self, rid: u32, old: &[u8], doc: &[u8]) -> Res<()> {
        self.open()?;
        match self.view {
            None => self.d.replace(&self.db.log, self.c, rid, doc),
            Some(v) => v.txn.as_ref().unwrap().replace(self.d, &self.db.log, self.c, v.snap.ts, rid, old, doc),
        }
    }
    pub fn remove(&mut self, rid: u32, old: &[u8]) -> Res<()> {
        self.open()?;
        match self.view {
            None => self.d.remove(&self.db.log, self.c, rid),
            Some(v) => v.txn.as_ref().unwrap().remove(self.d, &self.db.log, self.c, v.snap.ts, rid, old),
        }
    }
}
/// How many documents a query finds that asks for all of them. None: they have to be counted, as the index that its hint names may
/// leave some out.
pub fn whole(db: &Db, c: &Coll, q: &Query, run: &Run) -> Res<Option<i64>> {
    if !matches!(q.filter, M::True) {
        return Ok(None);
    }
    let Some(h) = &q.hint else { return total(db, c, run).map(Some) };
    if run.view.is_some() || run.explains {
        return Ok(None);
    }
    let d = c.look()?;
    Ok(get(h, b"").is_some_and(|h| d.hint_holds_all(&h)).then_some(d.ids.count as i64))
}
pub fn count(db: &Db, c: &Arc<Coll>, q: Query, run: &mut Run) -> Res<i64> {
    if let Some(n) = whole(db, c, &q, run)? {
        let n = (n - q.skip).max(0);
        return Ok(if q.limit > 0 { n.min(q.limit) } else { n });
    }
    let mut n = 0;
    let mut cu = Cursor::open(db, c.clone(), Query { fields: Some(vec![]), ..q }, run)?;
    if let Some(n) = cu.tally(run)? {
        return Ok(n);
    }
    if let Some(n) = cu.reckon(db, run)? {
        return Ok(n);
    }
    cu.each(db, run, &mut |_, _| {
        n += 1;
        Ok(true)
    })?;
    Ok(n)
}

/// Finds the first match in order and changes it, all under one write lock.
/// `f` gets the locked data, the record and its document.
pub fn change_one<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    if q.filter.has_text() && !q.filter.aimed() {
        let mut filter = q.filter.clone();
        aim(c, &mut filter)?;
        return change_one(db, c, &Query { filter, sort: q.sort.clone(), skip: q.skip, limit: q.limit, hint: q.hint.clone(), asks: q.asks, ..Default::default() }, run, f);
    }
    if let Some(v) = run.view.clone() {
        return change_seen(db, c, q, run, &v, f);
    }
    let mut tries = 0;
    // Straight to one document: the common case.
    while let Some(id) = single_id(&q.filter).filter(|_| q.hint.is_none() && q.asks == 0) {
        let mut d = c.change()?;
        if d.loose || !collation::same(d.rule, collation::current()) {
            drop(d);
            break;
        }
        run.plan.clear();
        run.plan.push_str("IDHACK");
        check_live(c)?;
        if tries < TRIES && d.lacks_id(&db.log, &id, &mut run.cold) {
            // others need not wait for the disk
            tries += 1;
            drop(d);
            run.tick(0)?;
            continue;
        }
        let Some(rid) = d.find_id(&db.log, &id) else { return Ok(None) };
        run.keys += 1;
        run.docs += 1;
        let doc = d.doc(&db.log, rid).unwrap();
        if !matches!(q.filter, M::Path(..)) && !matches(&q.filter, doc)? {
            return Ok(None);
        }
        run.free(&c.ns)?;
        let r = f(&mut Target::new(&mut d, db, c, None), rid, doc);
        if matches!(&r, Err(e) if e.code == WAIT) {
            drop(d);
            db.wait()?;
            tries = TRIES; // it has just been read
            continue;
        }
        run.changes += 1;
        return r.map(Some);
    }
    change_first(db, c, q, run, f)
}
fn change_first<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    loop {
        let q2 = Query { filter: q.filter.clone(), sort: q.sort.clone(), skip: q.skip, limit: 1, hint: q.hint.clone(), asks: q.asks, ..Default::default() };
        let (mut hit, mut what) = (NO_RID, vec![]);
        let found = Cursor::open(db, c.clone(), q2, run).and_then(|mut cu| {
            cu.each(db, run, &mut |rid, _| {
                (hit, what) = (rid, meta::now());
                Ok(false)
            })
        });
        match found {
            Err(e) if e.code == KILLED => {
                plan_again(c, run, e)?;
                continue;
            }
            r => r?,
        };
        if hit == NO_RID {
            return Ok(None);
        }
        let mut d = c.change()?;
        check_live(c)?;
        // someone may have changed it between the locks: look again then
        let found = match d.doc(&db.log, hit) {
            Some(doc) if matches(&q.filter, doc)? => Some(doc),
            _ => None,
        };
        let Some(doc) = found else {
            drop(d);
            run.tick(1)?;
            continue;
        };
        run.free(&c.ns)?;
        let r = meta::with(what, || f(&mut Target::new(&mut d, db, c, None), hit, doc));
        if matches!(&r, Err(e) if e.code == WAIT) {
            drop(d);
            db.wait()?;
            continue;
        }
        run.changes += 1;
        return r.map(Some);
    }
}
/// A document as a view has it.
fn doc_in(db: &Db, c: &Coll, d: &Data, v: &View, rid: u32) -> Option<Vec<u8>> {
    let over: Option<Arc<Overlay>> = v.txn.as_ref().and_then(|t| t.over(c.id));
    Seen { d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.doc(rid).map(<[u8]>::to_vec)
}
/// change_one() inside a transaction, where nobody else can change what it sees.
fn change_seen<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, v: &View, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    let q2 = Query { filter: q.filter.clone(), sort: q.sort.clone(), skip: q.skip, limit: 1, hint: q.hint.clone(), asks: q.asks, ..Default::default() };
    let (mut hit, mut what) = (NO_RID, vec![]);
    Cursor::open(db, c.clone(), q2, run)?.each(db, run, &mut |rid, _| {
        (hit, what) = (rid, meta::now());
        Ok(false)
    })?;
    if hit == NO_RID {
        return Ok(None);
    }
    let mut d = c.change()?;
    let Some(doc) = doc_in(db, c, &d, v, hit) else { return Ok(None) };
    run.free(&c.ns)?;
    let r = meta::with(what, || f(&mut Target::new(&mut d, db, c, Some(v)), hit, &doc))?;
    run.changes += 1;
    Ok(Some(r))
}
pub fn matches(m: &M, doc: &[u8]) -> Res<bool> {
    if m.has_expr() {
        return m.check(doc);
    }
    let hit = m.matches(doc);
    work::check().map(|_| hit)
}
/// Refuses a collection that was dropped or renamed after it was looked up. Call with its lock held.
pub fn check_live(c: &Coll) -> Res<()> {
    if c.drop.load(Acquire) { err(MOVED, "the collection was dropped") } else { Ok(()) }
}
/// After a plan has lost its index a write makes another one, unless the collection itself is gone.
fn plan_again(c: &Coll, run: &Run, e: Err) -> Res<()> {
    match c.drop.load(Acquire) {
        true if run.view.is_none() => check_live(c),
        true => Err(e),
        false => Ok(()),
    }
}
/// The command should look its collection up again.
pub const MOVED: i32 = -2;
/// An index or collection a query was using is gone.
pub const KILLED: i32 = 175;

/// The one _id a filter asks for.
pub fn single_id(m: &M) -> Option<El<'_>> {
    use crate::query::{Cmp, P};
    if m.has_text() {
        return None;
    }
    m.conjuncts().iter().find_map(|m| match m {
        M::Path(p, P::Cmp(Cmp::Eq, v)) if p.s == "_id" && !matches!(v.t, ARRAY | REGEX) => Some(v.el()),
        _ => None,
    })
}
/// Before a long change locks the collection for its next records: has them in memory, so that nobody has to wait for the disk
/// too. The first `ready` are known to be.
pub fn warm(db: &Db, c: &Coll, rids: &[u32], ready: &mut usize, run: &mut Run) -> Res<()> {
    if *ready >= rids.len().min(80) {
        return Ok(());
    }
    let d = c.look()?;
    let mut size = 0;
    let next = rids[*ready..].iter().take(1024).take_while(|_| {
        size += d.usual();
        size < 4 << 20 || size == d.usual()
    });
    let n = next.fold(0, |n, r| {
        d.lacks(&db.log, [*r].into_iter(), &mut run.cold);
        n + 1
    });
    drop(d);
    *ready += n;
    run.tick(0)
}
/// Collections with more documents than this are not searched on a network thread for all that match, unless `find_few` can do it.
const LARGE: usize = 2000;
/// How many documents, bytes of them, and keys of theirs a command may change there on a network thread, all with the collection
/// locked once: what takes about as long as moving to the pool. It does not wait there for the lock either.
pub const FEW: usize = 10;
const FEW_BYTES: usize = 16 << 10;
const FEW_KEYS: usize = 50;
/// Documents and keys that it may look at for that.
const FEW_LOOKED: i64 = 200;
/// Before the first change: the records that match, and whether they are few enough for a network thread. If they may not be, the
/// command moves to the pool, and has changed nothing yet.
fn find_many(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, few: usize) -> Res<(Vec<u32>, bool)> {
    // (when documents may have left memory, all but the first to change would be waited for right here, however small the collection)
    let small = run.pooled() || single_id(&q.filter).is_some() && !c.series || !db.log.is_cold() && c.look()?.ids.count <= LARGE;
    if !small {
        if run.changes == 0 && run.view.is_none() && !work::claims() {
            run.trying = true;
            work::hurry();
            let r = find_few(db, c, q, run, few);
            run.trying = false;
            if let Some(v) = r? {
                return Ok((v, true));
            }
        }
        run.heavy()?;
    }
    Ok((list(db, c, q, run)?, false))
}
/// The records that match, if an index or their _ids lead to them soon and they are few.
fn find_few(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, few: usize) -> Res<Option<Vec<u32>>> {
    if q.filter.has_text() || q.filter.near().is_some() {
        return Ok(None);
    }
    let few = {
        let d = c.look()?;
        // the keys of texts and shapes take long to make
        if !d.idx.iter().all(|i| matches!(i.def.kind, Kind::Plain | Kind::Hashed)) {
            return Ok(None);
        }
        few.min(FEW_KEYS / (d.idx.len() + 1)).max(1)
    };
    let q = Query { filter: q.filter.clone(), hint: q.hint.clone(), ..Default::default() };
    let mut cu = Cursor::open(db, c.clone(), q, run)?;
    let short = match &cu.plan.access {
        Access::Ids(v) => v.len() <= FEW,
        Access::Index { ranges, skip: 0, .. } => ranges.len() <= FEW,
        _ => false,
    };
    if !short {
        return Ok(None);
    }
    let (mut rids, mut size, mut fits) = (vec![], 0, true);
    let budget = std::mem::replace(&mut run.budget, FEW_LOOKED);
    cu.scan.most = FEW_LOOKED / 2;
    let r = cu.each(db, run, &mut |rid, doc| {
        rids.push(rid);
        size += doc.len();
        fits = rids.len() <= few && size <= FEW_BYTES;
        Ok(fits)
    });
    run.budget = budget;
    match r {
        Err(e) if e.code == KILLED => return Ok(None), // the pool makes another plan
        r => r?,
    }
    if fits && rids.is_empty() {
        used(&*c.look()?, &cu.plan.access);
    }
    Ok(fits.then_some(rids))
}
/// Changes every match, a group of records per lock. `few`: how many of them a network thread may change in a large collection.
pub fn change_many(db: &Db, c: &Arc<Coll>, mut q: Query, run: &mut Run, few: usize, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<()>) -> Res<()> {
    aim(c, &mut q.filter)?;
    let filter = q.filter.clone();
    // the full list first, so that documents an update moves in an index are not met again
    let (rids, quick) = find_many(db, c, &q, run, few)?;
    let (mut left, mut ready) = (&rids[..], 0);
    let view = run.view.clone();
    while !left.is_empty() {
        warm(db, c, left, &mut ready, run)?;
        let mut d = c.change()?;
        if view.is_none() {
            check_live(c)?;
        }
        if quick {
            used(&d, &run.plan_detail.as_ref().unwrap().access);
        }
        let (mut n, start, mut wait, mut step, mut size) = (0, work::done(), false, Step::new(), 0);
        // (a network thread shall not have to wait for the lock again)
        while n < left.len().min(64) && (quick || work::done() - start < 100_000 && !step.over(size)) {
            let rid = left[n];
            n += 1;
            if let Some(v) = &view {
                let Some(doc) = doc_in(db, c, &d, v, rid) else { continue };
                size = doc.len();
                run.free(&c.ns)?;
                f(&mut Target::new(&mut d, db, c, Some(v)), rid, &doc)?;
                run.changes += 1;
                continue;
            }
            let Some(doc) = d.doc(&db.log, rid) else { continue };
            size = doc.len();
            if !matches(&filter, doc)? {
                continue;
            }
            run.free(&c.ns)?;
            match f(&mut Target::new(&mut d, db, c, None), rid, doc) {
                Err(e) if e.code == WAIT => {
                    (n, wait) = (n - 1, true);
                    break;
                }
                r => r?,
            }
            run.changes += 1;
        }
        drop(d);
        left = &left[n..];
        ready = ready.saturating_sub(n);
        if wait {
            db.wait()?;
        }
        run.tick(0)?;
        if !left.is_empty() {
            c.give_way();
        }
    }
    Ok(())
}
/// The records that match, in no order.
pub fn list(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run) -> Res<Vec<u32>> {
    let mut rids = vec![];
    loop {
        let q2 = Query { filter: q.filter.clone(), sort: vec![], hint: q.hint.clone(), ..Default::default() };
        let mut cu = Cursor::open(db, c.clone(), q2, run)?;
        match cu.each(db, run, &mut |rid, _| {
            rids.push(rid);
            Ok(true)
        }) {
            Err(e) if e.code == KILLED => {
                plan_again(c, run, e)?;
                rids.clear();
                continue;
            }
            r => r?,
        }
        // a small collection is read through, but others shall see the changes in the order in which MongoDB makes them
        if db.log.replicated() && q.hint.is_none() && run.plan.starts_with("COLLSCAN") && plan::along_id(&q.filter) {
            let d = c.look()?;
            let key = |x: &[u8]| get(x, b"_id").map(|e| crate::mvcc::id_key_of(&e));
            rids.sort_by_cached_key(|r| match &run.view {
                Some(v) => doc_in(db, c, &d, v, *r).and_then(|x| key(&x)),
                None => d.doc(&db.log, *r).and_then(key),
            });
        }
        return Ok(rids);
    }
}
/// Removes every match, on a member of a replica set. The oplog shows ten at a time as one entry, the last of them first, as in MongoDB.
pub fn remove_many(db: &Db, c: &Arc<Coll>, mut q: Query, run: &mut Run, n: &mut i64) -> Res<()> {
    aim(c, &mut q.filter)?;
    let filter = q.filter.clone();
    let (rids, quick) = find_many(db, c, &q, run, FEW)?;
    let (mut left, mut ready) = (&rids[..], 0);
    while !left.is_empty() {
        warm(db, c, left, &mut ready, run)?;
        let had = left.len();
        let mut d = c.change()?;
        check_live(c)?;
        if quick {
            used(&d, &run.plan_detail.as_ref().unwrap().access);
        }
        let (start, mut wait, mut step) = (work::done(), false, Step::new());
        for _ in 0..8 {
            let (mut at, mut some) = (0, vec![]);
            while at < left.len() && some.len() < 10 {
                let rid = left[at];
                at += 1;
                if let Some(doc) = d.doc(&db.log, rid)
                    && matches(&filter, doc)?
                {
                    some.push(rid);
                }
            }
            if !some.is_empty() {
                run.free(&c.ns)?;
                some.reverse();
                match d.remove_together(&db.log, c, &some) {
                    Err(e) if e.code == WAIT => {
                        wait = true;
                        break;
                    }
                    r => r?,
                }
                *n += some.len() as i64;
                run.changes += some.len() as u64;
            }
            left = &left[at..];
            if work::done() - start > 100_000 || step.over(usize::MAX) {
                break;
            }
        }
        drop(d);
        ready = ready.saturating_sub(had - left.len());
        if wait {
            db.wait()?;
        }
        run.tick(0)?;
        if !left.is_empty() {
            c.give_way();
        }
    }
    Ok(())
}
/// Is there a match? Asked with the write lock held, before an upsert inserts.
pub fn exists_locked(db: &Db, c: &Coll, d: &Data, q: &Query, run: &mut Run) -> Res<bool> {
    let mut own;
    let mut m = &q.filter;
    if m.has_text() {
        own = m.clone();
        search::aim(d, &mut own)?;
        m = &own;
    }
    // through the same index: one with gaps would otherwise see less than this does, and the upsert would never end
    let hint = q.hint.as_ref().and_then(|h| get(h, b""));
    let only = state::allowed(c, q, run);
    let w = Want { filter: m, sort: &[], limit: 1, hint: hint.as_ref(), fields: None, only: only.as_ref().map(|o| &o.0[..]), nulls: false, bounds: None, scored: false, skips: true, leads: false };
    let p = match plan::choose(d, &w)? {
        Choice::Ready(p) => p,
        Choice::NeedById => Plan { access: Access::Scan { back: false }, sorted: true, near: None, rivals: false, lead: None, other: None, trimmed: false },
    };
    let mut s = Scan::new(p.access, &Query { hint: q.hint.clone(), ..Query::default() });
    let mut hit = false;
    while !s.done && !hit {
        s.step(c, d, &db.log, m, run, &mut |_, _, _| {
            hit = true;
            Ok(false)
        })?;
    }
    Ok(hit)
}
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
pub fn begin(run: &mut Run, body: &[u8]) {
    collation::set(None);
    expr::set_now(now_ms());
    // a getMore says with it how long it may wait for news, which is no limit for its work
    let ms = if iter(body).next().is_some_and(|e| e.key == b"getMore") { 0 } else { opt_int(body, "maxTimeMS", 0) };
    limit(run, ms);
}
/// Gives the command this long from now on, if ms is not 0.
pub fn limit(run: &mut Run, ms: i64) {
    if ms > 0 {
        run.deadline = Some(work::came() + std::time::Duration::from_millis(ms.min(i32::MAX as i64) as u64));
    }
    work::begin(!run.pooled(), run.deadline, run.killed.iter().chain(&run.gone).cloned().collect());
    work::capped();
}

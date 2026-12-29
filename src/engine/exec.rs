//! Runs queries: cursors over a plan, and the writes that start from a query.
use crate::base::clock::now_ms;
use crate::types::bson::*;
use crate::storage::btree::Pos;
use crate::types::collation;
use crate::storage::cols::{self, Pick, Reads};
use crate::base::err::*;
use crate::language::expr;
use crate::language::geo::Near;
use crate::storage::geokeys::Geo;
use crate::storage::index::{Index, NO_RID};
use crate::engine::join::Join;
use crate::language::meta;
use crate::storage::log::{self, Asked, Log};
use crate::engine::plan::{self, Access, Choice, Plan, Want};
use crate::language::project::Proj;
use crate::language::query::{M, Path};
use crate::base::runs::{Runs, SORT_MEM};
use crate::engine::search::{self, Hits};
use crate::storage::mvcc::{Overlay, Seen, View};
use crate::storage::spec::Kind;
use crate::commands::state::{self, Setting};
use crate::storage::store::{Coll, Data, Db, Step, internal_db};
use crate::base::waits::{self, Why};
use crate::base::work;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::Instant;

mod scan;
mod writes;
use scan::{At, CHUNK, Leap, like_key};
pub use scan::{MANY, Scan, TRIES};
pub use writes::{FEW, Target, change_many, change_one, exists_locked, list, remove_many, warm};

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
            let rid = d.ids.at((crate::base::chance::random_u64() % places as u64) as i64);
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
            *all || part.iter().filter(|(rid, off)| d.version(*rid) == Some(*off)).take(top).count() == top
        })
    }
}
/// Limits and counters of the command being run.
pub struct Run {
    pub deadline: Option<Instant>,
    /// Documents a network thread may look at before the command moves to the pool.
    pub budget: i64,
    /// Validators have no say in what this command stores.
    pub unchecked: bool,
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
    pub reads: Option<Vec<crate::engine::join::Read>>,
    /// Documents that were not in memory. tick() waits for them, or moves the command from a network thread to one that can.
    pub cold: log::Want,
    /// The command may yet start over for what its search finds, and notes the index it used only when it will not.
    pub trying: bool,
    /// An explain asks: the plan it shows is the one that the hint leads to.
    pub explains: bool,
    pub columns: cols::Asking,
}
impl Default for Run {
    fn default() -> Run {
        Run { deadline: None, budget: i64::MAX, unchecked: false, changes: 0, killed: None, gone: None, docs: 0, keys: 0, scans: 0, sorts: 0, stored: None, spills: 0, on_disk: true, plan: String::new(), plan_detail: None, view: None, settings: None, filtered: false, new: None, score: None, blocked: None, reads: None, cold: vec![], trying: false, explains: false, columns: cols::Asking::default() }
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
            Some(why) if state::blocked(ns) => err(USER_WRITES_BLOCKED, &**why),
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
impl cols::Caller for Run {
    fn tick(&mut self, looked: i64) -> Res<()> {
        self.tick(looked)
    }
    fn heavy(&mut self) -> Res<()> {
        self.heavy()
    }
    fn stays(&self) -> bool {
        self.stays()
    }
    fn reads_old(&self) -> bool {
        self.view.is_some()
    }
    fn docs(&self) -> u64 {
        self.docs
    }
    fn cold(&mut self) -> &mut log::Want {
        &mut self.cold
    }
    fn asking(&self) -> &cols::Asking {
        &self.columns
    }
    fn asking_mut(&mut self) -> &mut cols::Asking {
        &mut self.columns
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

/// {_id: ..} of a document.
fn only_id(doc: &[u8]) -> Vec<u8> {
    get(doc, b"_id").map_or_else(|| EMPTY.to_vec(), |e| crate::storage::mvcc::only_id(&e))
}
/// What `$meta` can say of a document a query found.
fn told(q: &Query, met: Option<(&Data, &[Access])>, score: Option<f64>, rid: u32, doc: &[u8]) -> Res<Vec<u8>> {
    use crate::language::meta::{GEO, RECORD, SORT};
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
        crate::language::meta::with(known, || crate::language::meta::sort_values(doc, &q.sort, &mut key))?;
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
                let i = d.index(name)?;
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
    ns.split('.').next().is_some_and(internal_db)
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
            if let Some(i) = d.index(name) {
                i.uses.fetch_add(1, Relaxed);
            }
        }
        Access::Text(s) => {
            if let Some(i) = d.idx.iter().find(|i| i.def.name == s.name) {
                i.uses.fetch_add(1, Relaxed);
            }
        }
        Access::Or(v) => v.iter().for_each(|a| used(d, a)),
        Access::Ids(_) => {
            if let Some(i) = &d.by_id {
                i.uses.fetch_add(1, Relaxed);
            }
        }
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
                if crate::commands::params::NO_SCAN.load(Relaxed) && matches!(p.access, Access::Scan { .. }) && !matches!(&q.filter, M::True) && !by_id(&q.filter) && !ours(&c.ns) {
                    let why = if hint.is_some() { "could not force a collection scan :: caused by :: not allowed to output a collection scan because 'notablescan' is enabled" } else { "No indexed plans available, and running with 'notablescan' 2" };
                    return err(NO_QUERY_EXECUTION_PLANS, format!("error processing query: ns={} planner returned error :: caused by :: {why}", c.ns));
                }
                run.scans += matches!(p.access, Access::Scan { .. }) as u64;
                run.saw(&p);
                if p.rivals && run.new.is_none() {
                    run.new = crate::commands::seen::is_new(c, q);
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
        && p.placed()
    {
        let k = crate::storage::index::sort_keys(doc, sort)?;
        o.extend_from_slice(k.iter().min().map_or(&[][..], |k| k));
        return Ok(());
    }
    if sort.len() > 1 {
        let (mut one, mut n) = (None, 0);
        let numbered = sort.iter().any(|(p, _)| p.placed());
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
            let k = match crate::storage::index::sort_keys(doc, sort) {
                Err(e) if e.code == CANNOT_INDEX_PARALLEL_ARRAYS => return bad("cannot sort with keys that are parallel arrays"),
                k => k?,
            };
            o.extend_from_slice(k.iter().min().map_or(&[][..], |k| k));
            return Ok(());
        }
    }
    for (p, desc) in sort {
        if let Some(v) = p.segs.first().and_then(|s| crate::language::meta::sorted_by(s)) {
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
            if let Some(e) = crate::language::query::seg_index(s).and_then(|i| iter(v.v).nth(i)) {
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
        let gone = || err(QUERY_PLAN_KILLED, "query plan killed :: index dropped");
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
    quick: Option<Box<M>>,
    scan: Scan,
    /// A $near that has not looked at all of its index yet.
    rings: Option<Box<Rings>>,
    /// Set after a sort: records in order.
    list: Option<std::vec::IntoIter<u32>>,
    /// After those of the list the scan goes on.
    more: bool,
    /// What reads the rest in less time, once so many more keys of the index that gives the order have been looked at.
    rest: Option<Box<(Access, i64)>>,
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
/// Each query makes one, and glibc tidies all the memory freed before when it is asked for 1 KiB or more: that took a tenth of the time of
/// a short query. What few cursors need belongs in boxes of its own.
const _: () = assert!(size_of::<Cursor>() <= 960);

impl Cursor {
    pub fn open(db: &Db, c: Arc<Coll>, q: Query, run: &mut Run) -> Res<Cursor> {
        Cursor::joined(db, c, q, run, None)
    }
    /// Gives all documents in the order of a scan. No plan is made for it.
    pub fn whole(c: Arc<Coll>) -> Cursor {
        let (q, access) = (Query::default(), Access::Scan { back: false });
        let plan = Plan::new(access.clone(), true);
        Cursor { quick: None, scan: Scan::new(access, &q), rids: false, skip: 0, left: -1, c, q, plan, rings: None, list: None, more: false, rest: None, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None }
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
            Box::new(m)
        });
        let mut cu = Cursor { quick, scan, rids: false, skip: q.skip, left: if q.limit > 0 { q.limit } else { -1 }, c, q, plan, rings: None, list: None, more: false, rest: None, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None };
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
            go = self.scan.step(&c, &d, &db.log, self.quick.as_deref().unwrap_or(&self.q.filter), run, &mut |rid, _, _| {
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
            // Whoever wants all of them does not need the whole index either. (An expression may fail on documents that only the index
            // comes by, and an index that stands in for documents shows missing fields in another way.)
            let bare = |a: &Access| !matches!(a, Access::Index { covered: true, .. });
            let same = bare(&other) && if let Access::Or(v) = &other { v.iter().all(bare) } else { true };
            if self.more && self.q.limit <= 0 && run.on_disk && same && !self.tells() && !self.q.filter.may_fail() && self.exact(&first)? {
                self.rest = Some(Box::new((other, most as i64 - (run.keys - keys) as i64)));
            }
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
    /// Does this index have one key at most for each document, with nothing cut off, so that keys alone tell the order?
    fn exact(&self, a: &Access) -> Res<bool> {
        let Access::Index { name, skip: 0, .. } = a else { return Ok(false) };
        let d = self.c.look()?;
        Ok(d.index(name).is_some_and(|i| !i.multikey && !i.cut && matches!(i.def.kind, crate::storage::spec::Kind::Plain)))
    }
    /// Has followed the index that gives the order for long enough: finds what is left in the other way and sorts it, by the keys
    /// that it has in that index. So the rest comes in the order in which the index would have given it.
    #[cold]
    fn sort_rest(&mut self, db: &Db, run: &mut Run, other: Access) -> Res<()> {
        let [first @ Access::Index { name, back, .. }] = &self.scan.access[..] else { return Ok(()) };
        let (name, back, at) = (name.clone(), *back, &self.scan.at);
        // between two ranges there is no key to go on from, and what has changed since the index was read may need more care
        if self.scan.done || !at.begun || at.key.len() < 4 || !self.exact(first)? {
            return Ok(());
        }
        let mut from = at.key.clone();
        {
            let d = self.c.look()?;
            if d.index(&name).is_none_or(|i| i.born != at.born) {
                return Ok(());
            }
            if !at.again && !d.loose && d.by_id.as_deref().is_some_and(|i| i.def.name == name) {
                // see Scan::walk: a document that was stored again has another record id
                let n = from.len() - 4;
                from[n..].fill(if back { 0 } else { 255 });
            }
        }
        if run.plan == first.summary() {
            run.plan.clear();
        }
        (self.plan.access, self.plan.sorted, self.plan.lead, self.plan.trimmed) = (other, false, None, false);
        (self.scan, self.ver, self.more) = (Scan::new(self.plan.access.clone(), &self.q), None, false);
        run.saw(&self.plan);
        used(&*self.c.look()?, &self.plan.access);
        self.sort_all(db, run, None, Some((&name, back, &from)))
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
    /// Is it about to follow an index for so large a part of the collection that reading columns from end to end is less work? `names` are
    /// the fields whose values are wanted.
    pub fn broad(&self, run: &mut Run, names: &[String]) -> Res<bool> {
        let Cursor { scan, q, .. } = self;
        let [Access::Index { name, ranges, skip: 0, .. }] = &scan.access[..] else { return Ok(false) };
        /// A key that is followed costs as much as so many rows of a few columns.
        const ROWS: usize = 32;
        /// The same when the columns need not be made, and the index would be read key by key: it can't just tell the records.
        const MADE: usize = 128;
        let asked = q.hint.is_some() || q.bounds.is_some() || !q.sort.is_empty() || scan.keys || self.rids || self.skip != 0 || self.left != -1 || self.tells();
        let begun = self.done || self.list.is_some() || self.rings.is_some() || scan.done || scan.leap.is_some() || scan.branch > 0 || scan.at.n > 0 || scan.at.begun;
        if asked || begun || run.view.is_some() || self.c.capped.is_some() || self.gone(run) {
            return Ok(false);
        }
        let d = self.c.look()?;
        let mut all = names.to_vec();
        cols::fields(&q.filter, &mut all);
        let made = !self.records(&d, run, &mut Some((0, vec![])), 0, &mut vec![]) && d.cols.at_hand(&d, &q.filter, &all, names.len());
        let enough = d.ids.len() / if made { MADE } else { ROWS };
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
        Cursor { quick: self.quick.clone(), scan: Scan::new(Access::Scan { back: false }, &q), rids: false, skip: 0, left: -1, c: self.c.clone(), q, plan: self.plan.clone(), rings: None, list: None, more: false, rest: None, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None }
    }
    /// How many keys lie where it is going to read, when it goes by one index.
    pub fn span(&self, run: &mut Run) -> Res<Option<u64>> {
        const STEP: usize = 1 << 18; // as in tally()
        let [Access::Index { name, ranges, .. }] = &self.scan.access[..] else { return Ok(None) };
        let mut n = 0;
        for (lo, hi) in ranges {
            let mut from = Some(lo.clone());
            while let Some(key) = from.take() {
                let d = self.c.look()?;
                let Some(ix) = d.index(name).filter(|_| !self.gone(run)) else { return Ok(None) };
                let (some, next) = ix.tree.count_on(&key, hi, STEP);
                drop(d);
                n += some as u64;
                if next.is_some() {
                    run.tick(some as i64 / 64)?;
                }
                from = next;
            }
        }
        Ok(Some(n))
    }
    /// Another one like this one, which has read nothing yet. For one that broad() is true for, or that places() counts.
    pub fn anew(&self) -> Cursor {
        let mut c = self.again();
        c.q.nulls = self.q.nulls;
        c.scan = Scan::new(self.scan.access[0].clone(), &c.q);
        c
    }
    /// Has it read these places next, and then end. False: the collection ends before them.
    pub fn only(&mut self, from: usize, to: usize) -> Res<bool> {
        if from >= self.c.look()?.ids.len() {
            return Ok(false);
        }
        let at = if from == 0 { At::default() } else { At { begun: true, rid: from as u32 - 1, ..At::default() } };
        (self.scan.at, self.scan.end, self.scan.branch, self.scan.done, self.done) = (at, to, 0, false, false);
        if let Some(c) = &mut self.scan.cols {
            c.picked.list.clear();
        }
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
            let m = quick.as_deref().unwrap_or(&q.filter);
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
            && let Some(i) = d.index(name)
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
        let Some(i) = d.ready().find(|i| i.def.name == *name) else { return Ok(()) };
        let Some(n) = i.def.key.iter().position(|(p, _)| p.s == path && !p.numbered()) else { return Ok(()) };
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
        if self.scan.cols.as_ref().is_some_and(|c| c.picks.is_some()) || !self.scans(run) || cols::blind(&self.q.filter) {
            return Ok(());
        }
        let mut names = vec![];
        cols::fields(&self.q.filter, &mut names);
        if matches!(reads, Reads::All) && !run.pooled() && self.c.look()?.ids.len() > cols::QUICK {
            run.heavy()?;
        }
        if cols::prepare(&self.c, db, &names, 0, reads, run)? {
            self.scan.cols.get_or_insert_default().picks = Some(names);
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
        if matches!(self.q.filter, M::True) || cols::parted(&self.q.filter) || cols::fickle(&self.q.filter) || self.places(run)?.is_none() || self.gone(run) {
            return Ok(None);
        }
        let mut names = vec![];
        cols::fields(&self.q.filter, &mut names);
        if !cols::prepare(&self.c, db, &names, 0, Reads::All, run)? {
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
        if cols::parted(&self.q.filter) || cols::fickle(&self.q.filter) || self.places(run)?.is_none() || !cols::prepare(&self.c, db, &names, 1, Reads::All, run)? {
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
        if !fresh || unsure || cols::fickle(&self.q.filter) || cols::parted(&self.q.filter) || top > n / 8 || self.tells() || self.q.filter.near().is_some() {
            return Ok(None);
        }
        let mut names = vec![first.s.clone()];
        cols::fields(&self.q.filter, &mut names);
        if !cols::prepare(&self.c, db, &names, 1, Reads::All, run)? {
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
        let [Access::Index { name, ranges, skip: 0, dedup, .. }] = &scan.access[..] else { return Ok(None) };
        if run.view.is_some() || self.done || self.list.is_some() || self.rings.is_some() || scan.leap.is_some() || scan.done || scan.branch > 0 || scan.at.n > 0 || scan.at.begun {
            return Ok(None);
        }
        let skip = self.skip.max(0) as usize;
        let want = if *left < 0 { usize::MAX } else { skip.saturating_add(*left as usize) };
        if *dedup {
            let Some(n) = self.tally_once(name, ranges, want, run)? else { return Ok(None) };
            return Ok(Some(n.saturating_sub(skip) as i64));
        }
        let mut n = 0;
        for (lo, hi) in ranges {
            let mut from = Some(lo.clone());
            while let Some(key) = from.take().filter(|_| n < want) {
                let d = self.c.look()?;
                // each time, as others may have written since: an array, say
                let ix = d.index(name);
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
    /// tally() where arrays may lead to a document by several keys: the record ids in the keys tell which are the same. Stops at `want`.
    fn tally_once(&self, name: &str, ranges: &[plan::Range], want: usize, run: &mut Run) -> Res<Option<usize>> {
        const STEP: usize = 1 << 14; // here each key is read
        // the first `once` are in order, each there once
        let (mut rids, mut once, mut keys) = (vec![], 0, 0);
        let settle = |rids: &mut Vec<u32>| {
            // (not sort_unstable: keys of the same value come in the order of their records, and it makes use of such runs)
            rids.sort();
            rids.dedup();
            rids.len()
        };
        for (lo, hi) in ranges {
            let mut from = Some(lo.clone());
            while let Some(key) = from.take().filter(|_| once < want) {
                let d = self.c.look()?;
                let Some(ix) = d.index(name).filter(|i| !self.gone(run) && i.leads(&self.q.filter, lo, hi)) else { return Ok(None) };
                let had = rids.len();
                from = ix.tree.rids(&key, hi, had + STEP.min((want - once).max(1024)), &mut rids);
                drop(d);
                let some = rids.len() - had;
                keys += some as u64;
                // now and then, so that documents with very many keys don't fill the memory
                if rids.len() >= want || rids.len() > 2 * once + 16 * STEP {
                    once = settle(&mut rids);
                }
                if from.is_some() {
                    run.tick(some as i64 / 16)?;
                }
            }
        }
        run.keys += keys;
        Ok(Some(settle(&mut rids).min(want)))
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
        let m = quick.as_deref().unwrap_or(&q.filter);
        // the first ones so far, the last of them on top; equal ones by their record, as sort() has them
        let mut first: std::collections::BinaryHeap<(Box<[u8]>, u32)> = Default::default();
        let (mut k, mut same, mut begun) = (vec![], true, false);
        let keys = std::mem::take(&mut scan.keys);
        while !scan.done {
            let d = c.look()?;
            let [Access::Index { name, ranges, skip: 0, back, dedup: false, .. }] = &mut scan.access[..] else { break };
            let ix = d.index(name).filter(|i| i.done());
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
        if lead.is_none() && top < 100_000 && self.sort_by_columns(db, run, top)? {
            return Ok(());
        }
        self.sort_all(db, run, lead, None)
    }
    /// The same where columns tell which documents come first. False: they can't.
    fn sort_by_columns(&mut self, db: &Db, run: &mut Run, top: usize) -> Res<bool> {
        for _ in 0..3 {
            let Some(some) = self.narrow(db, run, top)? else { break };
            let all = std::mem::replace(&mut self.scan.access, vec![Access::Records(some.list.iter().map(|x| x.0).collect())]);
            self.sort_all(db, run, None, None)?;
            let Scan { access, at, branch, done, seen, .. } = &mut self.scan;
            (*access, *at, *branch, *seen) = (all, At::default(), 0, None);
            if some.holds(&*self.c.look()?, top) {
                return Ok(true);
            }
            (*done, self.list) = (false, None);
            run.sorts -= 1;
        }
        Ok(false)
    }
    /// `along`: the order is that of the keys in this index, backwards or not, and only those that come after this one count.
    fn sort_all(&mut self, db: &Db, run: &mut Run, lead: Option<usize>, along: Option<(&str, bool, &[u8])>) -> Res<()> {
        let tell = self.tells() && self.q.sort.iter().any(|(p, _)| p.s.starts_with('\0'));
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) as usize } else { usize::MAX };
        let mut v: Vec<(Box<[u8]>, u32)> = vec![];
        let (mut mem, mut k, mut held) = (0, vec![], crate::base::work::Mem::default());
        let mut worst: Option<Box<[u8]>> = None;
        let room = |v: &Vec<(Box<[u8]>, u32)>| v.capacity() * std::mem::size_of::<(Box<[u8]>, u32)>();
        // what does not fit in memory goes to disk, sorted
        let (most, mut runs) = (crate::base::runs::share(), None);
        let spill = |runs: &mut Option<Runs>, v: &mut Vec<(Box<[u8]>, u32)>, size: usize| {
            v.sort_unstable();
            Runs::add(runs, &db.log, size, v.iter().map(|(k, rid)| (&k[..], *rid as u64, &[][..])))?;
            *v = vec![];
            Ok::<_, Err>(())
        };
        // columns that are still being made may tell sooner than the documents do
        let mut wish = match run.columns.wish.take() {
            Some(w) if lead.is_none() && along.is_none() => {
                let mut o = self.again();
                (o.q.sort, o.q.limit, o.q.skip) = (self.q.sort.clone(), self.q.limit, self.q.skip);
                Some((w, o, run.docs, run.keys, self.c.look()?.ids.len() as u64))
            }
            _ => None,
        };
        self.aid(db, run, Reads::All)?;
        self.next = u64::MAX;
        let Cursor { scan, q, quick, c, ver, .. } = self;
        let m = quick.as_deref().unwrap_or(&q.filter);
        let near = if q.sort.is_empty() { q.filter.near() } else { None };
        if run.on_disk {
            held.share();
        }
        let mut same = true;
        let keys = std::mem::take(&mut scan.keys); // the order is that of the documents
        let (mut met, mut edge, mut go) = (0, None, true);
        while go && !scan.done {
            if let Some((w, other, docs, keys, all)) = wish.as_mut().filter(|w| w.0.rings()) {
                let early = cols::early(run.docs - *docs, *all);
                if early {
                    w.wait(run.docs - *docs, *all, run)?;
                    if !w.came(&*c.look()?) {
                        continue;
                    }
                }
                let was = (run.docs, run.keys);
                if early {
                    (run.docs, run.keys) = (*docs, *keys);
                    if other.sort_by_columns(db, run, top)? {
                        (self.list, self.ver) = (other.list.take(), other.ver);
                        scan.done = true;
                        return Ok(());
                    }
                    (run.docs, run.keys) = was;
                }
                wish = None;
            }
            let d = c.look()?;
            same &= ver.replace(d.ver).is_none_or(|v| v == d.ver);
            let looked = run.docs + run.keys;
            let along = match along {
                None => None,
                Some((name, back, from)) => match d.index(name).filter(|i| i.done() && !i.multikey && !i.cut) {
                    None => return err(QUERY_PLAN_KILLED, format!("query plan killed :: index '{name}' dropped")),
                    Some(i) => Some((i, back, from)),
                },
            };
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
                if let Some((i, back, from)) = along {
                    let Some(key) = i.keys(doc)?.v.pop() else { return Ok(true) };
                    k.extend_from_slice(&key);
                    k.extend_from_slice(&rid.to_be_bytes());
                    if if back { k[..] >= *from } else { k[..] <= *from } {
                        return Ok(true);
                    }
                    if back {
                        k.iter_mut().for_each(|b| *b = !*b);
                    }
                }
                match near {
                    _ if along.is_some() => {}
                    Some(n) => n.sort_key(doc, &mut k),
                    None if tell => crate::language::meta::with(told(q, None, run.score, rid, doc)?, || sort_key(doc, &q.sort, &mut k))?,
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
                    return err(QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED, "Sort exceeded memory limit of 104857600 bytes, but did not opt in to external sorting.");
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
            held = crate::base::work::Mem::default();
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
            if self.list.is_none()
                && let Some(r) = self.rest.take_if(|r| r.1 <= 0)
            {
                self.sort_rest(db, run, r.0)?;
            }
            // many queries find what they want at once
            self.seen += run.docs - std::mem::replace(&mut before, run.docs);
            if self.seen >= self.next {
                let docs = (self.seen - std::mem::replace(&mut self.told, self.seen)) as usize;
                self.next = self.seen + self.seen / 8;
                self.aid(db, run, Reads::More { docs, make: !self.resumed })?;
                // where there is no processor to spare, it may be quicker to let the columns be finished first
                if run.pooled() && run.changes == 0 && let Some(mut w) = run.columns.wish.take_if(|w| w.from < run.docs) {
                    let n = self.c.look()?.ids.len() as u64;
                    let done = run.docs - w.from;
                    w.wait(done, n.saturating_sub(self.seen) + done, run)?;
                    run.columns.wish = Some(w);
                    self.aid(db, run, Reads::More { docs: 0, make: !self.resumed })?;
                }
            }
            if self.gone(run) {
                if let Some(now) = db.catalog()?.colls.values().find(|c| c.uuid == self.c.uuid && c.ns != self.c.ns && c.db_name() == self.c.db_name()) {
                    return err(QUERY_PLAN_KILLED, format!("collection renamed from '{}' to '{}'. UUID {}", self.c.ns, now.ns, crate::storage::options::shown_uuid(&now.uuid)));
                }
                return err(QUERY_PLAN_KILLED, format!("collection dropped. UUID {}", crate::storage::options::shown_uuid(&self.c.uuid)));
            }
            let mut looked = run.docs + run.keys;
            let c = self.c.clone();
            let d = c.look()?;
            if self.skip > 0 && self.list.is_none() && run.view.is_none() && let Some((keys, cost)) = self.scan.pass_over(&d, &self.q.filter, &mut self.skip) {
                drop(d);
                run.keys += keys;
                looked += keys - cost;
                run.tick((run.docs + run.keys - looked) as i64)?;
                continue;
            }
            let Cursor { skip, left, q, quick, scan, list, ver, size, .. } = self;
            let m = quick.as_deref().unwrap_or(&q.filter);
            *size = (d.ids.count, d.bytes as usize);
            let same = *ver == Some(d.ver);
            let index = (q.asks & crate::language::meta::INDEX != 0 && q.filter.near().is_none()).then(|| scan.access.clone());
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
                let more = if tell { crate::language::meta::with(told(q, met, run.score, rid, doc)?, || f(rid, shown))? } else { f(rid, shown)? };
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
                let keys = run.keys;
                go = scan.step(&c, &d, &db.log, m, run, &mut |rid, doc, run| take(rid, doc, doc, run))? && !scan.dry;
                self.rest.iter_mut().for_each(|r| r.1 -= (run.keys - keys) as i64);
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
#[inline]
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

/// The one _id a filter asks for.
pub fn single_id(m: &M) -> Option<El<'_>> {
    use crate::language::query::{Cmp, P};
    if m.has_text() {
        return None;
    }
    m.conjuncts().iter().find_map(|m| match m {
        M::Path(p, P::Cmp(Cmp::Eq, v)) if p.s == "_id" && !matches!(v.t, ARRAY | REGEX) => Some(v.el()),
        _ => None,
    })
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

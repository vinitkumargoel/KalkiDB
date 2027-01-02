//! The walk through a collection or its indexes that a cursor reads by, and the documents that keys alone can make up.
mod collection;
mod columns;
mod covered;
mod index;
mod place;
mod skip;
mod snapshot;

use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::document::only_id;
use crate::engine::exec::query::Query;
use crate::engine::exec::run::Run;
use crate::engine::plan::Access;
use crate::engine::search::Hits;
use crate::language::query::M;
use crate::storage::btree::Pos;
use crate::storage::index::Index;
use crate::storage::log::{Asked, Log};
use crate::storage::mvcc::Seen;
use crate::storage::spec::Kind;
use crate::storage::store::Data;
use crate::types::bson::*;
use columns::ByColumns;
use place::place;
use skip::Pass;
use snapshot::Past;
use std::collections::HashSet;
use std::ops::ControlFlow::{self, Break, Continue};
pub(super) use covered::like_key;
pub(super) use place::At;
pub(super) use skip::Leap;

pub struct Scan {
    /// What reading a snapshot needs. Few cursors do.
    past: Option<Box<Past>>,
    pub(super) access: Vec<Access>,
    pub(super) branch: usize,
    pub(super) at: At,
    /// Documents already given, when a plan can meet one twice.
    pub(super) seen: Option<HashSet<u32>>,
    pub(super) done: bool,
    /// At the end, wait there for more; dry says that it does.
    pub(super) tail: bool,
    pub(super) dry: bool,
    nulls: bool,
    pub(super) keys: bool,
    /// The fields that whoever gets the documents reads, when no others need to be in them.
    fields: Option<Vec<String>>,
    /// Is it a scan in place of the index on _id?
    by_id: bool,
    /// Will the documents be put in another order?
    pub(super) sorts: bool,
    /// Where a scan of the whole collection ends, if not with the collection.
    pub(super) end: usize,
    /// The index was asked for by name, maybe with min and max: documents that it leaves out are not to be found.
    named: bool,
    bounded: bool,
    /// What a $text has found.
    pub(super) hits: Option<Box<Hits>>,
    asked: Asked,
    pub(super) leap: Option<Leap>,
    pass: Pass,
    /// So many documents with the best text scores are all that is wanted. 0: there is no telling.
    best: usize,
    /// Entries to look at under one lock.
    pub(super) most: i64,
    /// How many documents to ask for when one is not in memory. More each time, as it is not known how many will be wanted.
    pub(super) ahead: usize,
    /// How often that has been done for the next one.
    pub(super) tries: u8,
    /// Comes back to its caller after each branch.
    pub(super) pauses: bool,
    /// What a scan that has columns needs.
    pub(super) cols: Option<Box<ByColumns>>,
}
/// So often a document is asked for before it is read from the disk with the collection locked, should it leave memory again at once.
pub const TRIES: u8 = 3;
/// The most documents to ask for at once.
pub const MANY: usize = 64;
pub(super) const CHUNK: i64 = 512;
impl Scan {
    pub(super) fn new(a: Access, q: &Query) -> Scan {
        let seen = match &a {
            Access::Or(_) | Access::Index { dedup: true, .. } => Some(HashSet::new()),
            _ => None,
        };
        let access = if let Access::Or(v) = a { v } else { vec![a] };
        let fields = q.fields.as_ref().filter(|_| q.nulls && !q.keys && q.asks == 0).map(|f| f.iter().chain(q.sort.iter().map(|s| &s.0.s)).cloned().collect());
        Scan { past: None, access, fields, branch: 0, at: At::default(), seen, done: false, tail: false, dry: false, nulls: q.nulls, keys: q.keys, by_id: q.hint.is_none() && q.sorts_by_id(), sorts: !q.sort.is_empty(), end: usize::MAX, named: q.hint.is_some(), bounded: q.bounds.is_some(), hits: None, asked: Asked::default(), most: CHUNK, ahead: if q.limit > 0 { q.limit.saturating_add(q.skip).min(4) as usize } else { 4 }, tries: 0, pauses: false, cols: None, leap: None, pass: Pass::default(), best: if q.limit > 0 && q.sort.first().is_some_and(|s| s.0.s == "\0textScore") { q.limit.saturating_add(q.skip) as usize } else { 0 } }
    }
    /// Whoever gets the documents only counts them: where the keys tell which match, no document needs to be made of a key.
    pub(super) fn only_counts(&mut self) {
        self.fields = Some(vec![]);
    }
    /// Is the first of these records not in memory? Then the next ones are asked for with it, and the scan has to let go of its lock.
    pub(super) fn lacks(ahead: &mut usize, tries: &mut u8, d: &Data, log: &Log, rids: impl Iterator<Item = u32>, run: &mut Run) -> bool {
        if *tries >= TRIES || !d.lacks(log, rids.take(*ahead), &mut run.limits.cold) {
            *tries = 0;
            return false;
        }
        *ahead = (*ahead * 2).min(MANY);
        *tries += 1;
        true
    }
    /// The filter for documents found before: a $text need not be evaluated again as long as nothing has changed.
    pub(super) fn again<'a>(&'a self, d: &Data, run: &Run, m: &'a M) -> &'a M {
        match (&self.access[..], &self.hits) {
            ([Access::Text(s)], Some(h)) if run.view.is_none() && h.current(d) => &s.rest,
            _ => m,
        }
    }
    /// Goes past documents that are to be skipped by the keys of an index alone, where each key there is that of a match. Gives how
    /// many keys it has passed and as how many looks at a document that counts. None: the next one has to be looked at.
    pub(super) fn pass_over(&mut self, d: &Data, m: &M, skip: &mut i64) -> Option<(u64, u64)> {
        const STEP: i64 = 1 << 18; // about 0.1 ms, as writers wait meanwhile
        let ([Access::Index { name, ranges, skip: 0, back, .. }], at) = (&self.access[..], &mut self.at) else { return None };
        if self.leap.is_some() || self.branch > 0 || at.again {
            return None;
        }
        let ix = d.index(name).filter(|i| i.done() && (at.born == 0 || at.born == i.born) && matches!(i.def.kind, Kind::Plain))?;
        let (lo, hi) = if *back { ranges.get(ranges.len().checked_sub(at.n + 1)?) } else { ranges.get(at.n) }?;
        let known = matches!(m, M::True) || if self.seen.is_some() { ix.leads(m, lo, hi) } else { ix.tells(m, lo, hi) };
        if !known {
            return None;
        }
        let t = &ix.tree;
        at.born = ix.born;
        let (mut n, mut last, mut cost) = (0, Pos::END, 0);
        if lo < hi {
            let mut p = place(d, ix, (lo, hi), *back, at.begun, &mut at.key, &mut at.again);
            let end = if *back { t.seek_back(lo) } else { t.seek(hi) };
            if let Some(seen) = &mut self.seen {
                // a document that was met before doesn't count again
                while p != end && p != Pos::END && *skip > 0 && n < STEP as usize / 32 {
                    *skip -= seen.insert(t.rid_at(p)) as i64;
                    (n, last) = (n + 1, p);
                    p = if *back { t.prev(p) } else { t.next(p) };
                }
                cost = n / 8;
            } else {
                (n, last) = t.pass(p, end, *back, STEP.min(*skip) as usize);
                *skip -= n as i64;
                cost = n / 64;
            }
        }
        at.begun = n > 0 && t.read(last, &mut at.key);
        // else that was the end of the range
        at.n += !at.begun as usize;
        Some((n as u64, cost as u64))
    }
    /// The branch being read has no more.
    fn next_branch(&mut self) {
        self.branch += 1;
        self.at = At::default();
    }
    /// Records that `aside` sees in another version are not looked at when an index leads to them, only noted there.
    pub(super) fn walk(&mut self, d: &Data, log: &Log, m: &M, aside: Option<(&Seen, &mut HashSet<u32>)>, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let mut w = Walk { d, log, m, beyond: None, exact: m.has_expr(), keys: self.keys, by_id: self.by_id, left: self.most, per: 1 + m.weight() as i64 / 64, from: work::done(), paid: 0, aside, run, f };
        let (mut buf, mut made, first) = (vec![], vec![], self.branch);
        while w.left > 0 && !(self.pauses && self.branch != first) {
            let Some(a) = self.access.get(self.branch) else {
                self.done = true;
                return Ok(true);
            };
            w.weigh();
            let go = match a {
                Access::Text(_) => self.walk_text(&mut w)?,
                Access::Ids(_) => self.walk_ids(&mut w)?,
                Access::Records(_) => self.walk_records(&mut w)?,
                Access::Scan { .. } if d.ids.up || self.tail => self.walk_capped(&mut w)?,
                Access::Scan { .. } if self.cols.as_ref().is_some_and(|c| c.helps()) => self.walk_columns(&mut w)?,
                Access::Scan { .. } => self.walk_all(&mut w)?,
                Access::Index { .. } => self.walk_index(&mut w, &mut buf, &mut made)?,
                Access::Or(_) => unreachable!(),
            };
            if let Break(more) = go {
                return Ok(more);
            }
        }
        Ok(true)
    }
    fn walk_text(&mut self, w: &mut Walk) -> Res<Go> {
        let Some(Access::Text(s)) = self.access.get(self.branch) else { return Ok(Continue(())) };
        let hits = self.hits.get_or_insert_default();
        let (seen, keys, f) = (&mut self.seen, w.keys, &mut *w.f);
        let sorts = self.sorts || self.access.len() > 1;
        let best = if self.access.len() == 1 && w.run.view.is_none() { self.best } else { 0 };
        let go = hits.step(s, w.d, w.log, sorts, best, w.run, &mut |rid, doc, run| if seen.as_mut().is_some_and(|s| !s.insert(rid)) { Ok(true) } else { f(rid, if keys { EMPTY } else { doc }, run) })?;
        w.run.score = None;
        self.branch += hits.done as usize;
        Ok(Break(go))
    }
    /// Looks at the document of the next _id.
    fn walk_ids(&mut self, w: &mut Walk) -> Res<Go> {
        let Some(Access::Ids(v)) = self.access.get(self.branch) else { return Ok(Continue(())) };
        let Some(id) = v.get(self.at.n) else {
            self.next_branch();
            return Ok(Continue(()));
        };
        let (d, log, e) = (w.d, w.log, id.el());
        if self.tries < TRIES && d.lacks_id(log, &e, &mut w.run.limits.cold) {
            for id in v[self.at.n + 1..].iter().take(self.ahead) {
                d.lacks_id(log, &id.el(), &mut w.run.limits.cold);
            }
            (self.ahead, self.tries) = ((self.ahead * 2).min(MANY), self.tries + 1);
            return Ok(Break(true));
        }
        self.tries = 0;
        self.at.n += 1;
        w.left -= w.per;
        w.run.count.keys += 1;
        let Some(rid) = d.find_id(log, &e) else { return Ok(Continue(())) };
        w.run.count.docs += 1;
        let doc = d.doc(log, rid).unwrap();
        let go = if w.keys { !w.m.matches(doc) || (w.f)(rid, &only_id(doc), w.run)? } else { w.give(rid, doc, &mut self.seen)? };
        Ok(if go { Continue(()) } else { Break(false) })
    }
    /// Looks at the next of the records that a plan names.
    fn walk_records(&mut self, w: &mut Walk) -> Res<Go> {
        let Some(Access::Records(v)) = self.access.get(self.branch) else { return Ok(Continue(())) };
        let Some(rid) = v.get(self.at.n) else {
            self.next_branch();
            return Ok(Continue(()));
        };
        let (d, log) = (w.d, w.log);
        if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, v[self.at.n..].iter().copied(), w.run) {
            return Ok(Break(true));
        }
        self.at.n += 1;
        w.left -= w.per;
        if let Some(o) = v.get(self.at.n + 8).and_then(|r| d.ids.off(*r)) {
            log.soon(o);
        }
        let Some(doc) = d.doc(log, *rid) else { return Ok(Continue(())) };
        w.run.count.docs += 1;
        Ok(if w.give(*rid, doc, &mut self.seen)? { Continue(()) } else { Break(false) })
    }
}
/// What comes after a part of a walk: more of it, or the end for now, with what walk() is to say.
type Go = ControlFlow<bool>;
/// What a walk needs all along, under one lock.
struct Walk<'a> {
    d: &'a Data,
    log: &'a Log,
    m: &'a M,
    /// The same without what the index that is being read promises, for documents made of its keys.
    beyond: Option<M>,
    /// The filter has expressions. These can fail, and then the query does.
    exact: bool,
    keys: bool,
    by_id: bool,
    /// So many entries may still be looked at. Costly filters and stages look at fewer documents per lock.
    left: i64,
    /// What each document counts for that.
    per: i64,
    /// The work that had been done when it began, and how much of what came since has been taken off `left`.
    from: i64,
    paid: i64,
    /// See Scan::walk().
    aside: Option<(&'a Seen<'a>, &'a mut HashSet<u32>)>,
    run: &'a mut Run,
    f: &'a mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>,
}
impl Walk<'_> {
    /// Takes the work done since the last time off what is left.
    #[inline(always)]
    fn weigh(&mut self) {
        let units = (work::done() - self.from) / 4000;
        self.left -= units - self.paid;
        self.paid = units;
    }
    /// The same after a document or key was looked at.
    #[inline(always)]
    fn looked(&mut self) {
        self.left -= self.per;
        self.weigh();
    }
    /// Is the newest version of this record not the one to see? Then it is noted.
    #[inline(always)]
    fn aside(&mut self, rid: u32) -> bool {
        match &mut self.aside {
            Some((seen, met)) if seen.differs(rid) => {
                met.insert(rid);
                true
            }
            _ => false,
        }
    }
    /// Passes a document on if it matches, which it is known to if it was `tested`, and was not given before. None: it was not passed on.
    /// Else whether to go on. `by`: the index that led to it, and the key.
    #[inline(always)]
    fn offer(&mut self, rid: u32, doc: &[u8], seen: &mut Option<HashSet<u32>>, tested: bool, by: Option<(&Index, &[u8])>) -> Res<Option<bool>> {
        let m = self.beyond.as_ref().unwrap_or(self.m);
        let hit = tested || if self.exact { m.check(doc)? } else { m.matches(doc) };
        work::check()?;
        if !hit || seen.as_mut().is_some_and(|s| !s.insert(rid)) {
            return Ok(None);
        }
        if !self.keys {
            return (self.f)(rid, doc, self.run).map(Some);
        }
        let key = match by {
            Some((i, k)) => i.def.values_of(doc, k).unwrap_or(EMPTY.to_vec()),
            None if self.by_id => only_id(doc),
            None => EMPTY.to_vec(),
        };
        (self.f)(rid, &key, self.run).map(Some)
    }
    /// The same for a document that no index led to. True: go on.
    #[inline(always)]
    fn give(&mut self, rid: u32, doc: &[u8], seen: &mut Option<HashSet<u32>>) -> Res<bool> {
        Ok(self.offer(rid, doc, seen, false, None)?.unwrap_or(true))
    }
}

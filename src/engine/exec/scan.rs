//! The walk through a collection or its indexes that a cursor reads by, and the documents that keys alone can make up.
mod columns;
mod covered;
mod place;
mod skip;
mod snapshot;

use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::document::only_id;
use crate::engine::exec::query::Query;
use crate::engine::exec::run::Run;
use crate::engine::plan::{self, Access};
use crate::engine::search::Hits;
use crate::language::query::M;
use crate::storage::btree::Pos;
use crate::storage::cols::{self, Pick};
use crate::storage::index::{Index, NO_RID};
use crate::storage::log::{Asked, Log};
use crate::storage::mvcc::Seen;
use crate::storage::spec::Kind;
use crate::storage::store::Data;
use crate::types::bson::*;
use columns::ByColumns;
use covered::{Entry, Parts, from_key};
use place::place;
use skip::Pass;
use snapshot::Past;
use std::collections::HashSet;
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
        Scan { past: None, access, fields, branch: 0, at: At::default(), seen, done: false, tail: false, dry: false, nulls: q.nulls, keys: q.keys, by_id: q.hint.is_none() && q.sorts_by_id(), sorts: !q.sort.is_empty(), end: usize::MAX, named: q.hint.is_some(), bounded: q.bounds.is_some(), hits: None, asked: Asked::default(), most: CHUNK, ahead: if q.limit > 0 { q.limit.saturating_add(q.skip).min(4) as usize } else { 4 }, tries: 0, cols: None, leap: None, pass: Pass::default(), best: if q.limit > 0 && q.sort.first().is_some_and(|s| s.0.s == "\0textScore") { q.limit.saturating_add(q.skip) as usize } else { 0 } }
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
    /// Records that `aside` sees in another version are not looked at when an index leads to them, only noted there.
    pub(super) fn walk(&mut self, d: &Data, log: &Log, m: &M, mut aside: Option<(&Seen, &mut HashSet<u32>)>, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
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
                    if self.tries < TRIES && d.lacks_id(log, &e, &mut run.limits.cold) {
                        for id in v[at.n + 1..].iter().take(self.ahead) {
                            d.lacks_id(log, &id.el(), &mut run.limits.cold);
                        }
                        (self.ahead, self.tries) = ((self.ahead * 2).min(MANY), self.tries + 1);
                        return Ok(true);
                    }
                    self.tries = 0;
                    at.n += 1;
                    left -= per;
                    run.count.keys += 1;
                    if let Some(rid) = d.find_id(log, &e) {
                        run.count.docs += 1;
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
                        run.count.docs += 1;
                        if !give(*rid, doc, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Scan { back } if !d.ids.up && !self.tail && self.cols.as_ref().is_some_and(|c| c.helps()) => {
                    // at.rid is the last record of the part that was looked at in the columns
                    let by = &mut **self.cols.as_mut().unwrap();
                    let p = &mut by.picked;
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
                    let names: Vec<&str> = by.picks.iter().flatten().map(|p| &p[..]).collect();
                    let view = d.cols.view(d, log, &names);
                    let Some(pick) = view.as_ref().map(|s| Pick::new(s, d, log, m, &mut p.told)).transpose()?.flatten().filter(|p| p.rows() >= part.end) else {
                        if view.is_some() && p.told.more {
                            return Ok(true);
                        }
                        by.picks = None;
                        continue;
                    };
                    p.list.clear();
                    (p.at, p.passed, p.docs) = (0, 0, 0);
                    p.docs = pick.maybe(part.start, part.end, &mut p.list)?;
                    if *back {
                        p.list.reverse();
                        p.list.iter_mut().for_each(|x| x.1 = p.docs - x.1 + 1);
                    }
                    by.before = std::mem::take(at);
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
                            if off != 0 && self.asked.lacks(log, off, &mut run.limits.cold) {
                                return Ok(true);
                            }
                            (at.begun, at.rid) = (true, rid);
                            rid = rid.wrapping_add_signed(step as i32);
                            if off == 0 {
                                left -= (i % 16 == 0) as i64;
                                continue;
                            }
                            left -= per;
                            run.count.docs += 1;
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
                        return err(CAPPED_POSITION_LOST, format!("CollectionScan died due to position in capped collection being deleted. Last seen record id: RecordId({})", at.rid as i64 + 1));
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
                        if off.is_some_and(|off| self.asked.lacks(log, off, &mut run.limits.cold)) {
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
                        run.count.docs += 1;
                        if !give(rid, log.rec(off).data, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Index { name, ranges, skip, back, covered, on_key, seek, .. } => {
                    let ix = d.index(name).filter(|i| i.done() && (at.born == 0 || at.born == i.born));
                    let Some(ix) = ix else {
                        return err(QUERY_PLAN_KILLED, format!("query plan killed :: index '{name}' dropped"));
                    };
                    at.born = ix.born;
                    if *skip > 0 && !at.begun {
                        at.span = ix.hop(*skip, ranges, at.span.as_ref(), *back);
                        if at.span.as_ref().is_some_and(|(lo, hi)| lo >= hi) {
                            run.count.keys += 1;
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
                    let mut p = place(d, ix, (lo, hi), *back, at.begun, &mut at.key, &mut at.again);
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
                                run.count.keys += 1;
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
                            run.count.keys += 1;
                            run.count.docs += 1;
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
                        run.count.keys += 1;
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
                        } else if *covered && nulls && matches!(ix.def.kind, crate::storage::spec::Kind::Plain) {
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
                                run.count.keys -= 1;
                                std::mem::swap(&mut at.key, &mut buf);
                                at.before(rid, *back);
                                return Ok(true);
                            }
                            self.tries = 0;
                            run.count.docs += 1;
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
                        run.count.keys += few as u64;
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

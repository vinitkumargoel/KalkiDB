//! Reading a collection as it was at a moment, or as a transaction sees it.
use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::{CHUNK, Scan, TRIES, like_key};
use crate::engine::plan::Access;
use crate::language::query::M;
use crate::storage::log::Log;
use crate::storage::mvcc::Seen;
use crate::storage::store::{Coll, Data};
use std::collections::HashSet;

/// Reading a snapshot: records given so far, and at the end those whose newest version is not the one to see.
#[derive(Default)]
pub(super) struct Past {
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
impl Scan {
    /// Looks at up to CHUNK entries under one lock, passing each match on until f says stop.
    pub(in crate::engine::exec) fn step(&mut self, c: &Coll, d: &Data, log: &Log, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let Some(v) = run.view.clone() else { return self.walk(d, log, m, None, run, f) };
        let over = v.txn.as_ref().and_then(|t| t.over(c.id));
        let seen = Seen { d, log, ts: v.snap.ts, over: over.as_deref() };
        if let [Access::Ids(_) | Access::Scan { .. } | Access::Records(_)] = &self.access[..] {
            return self.walk_seen(&seen, m, run, f);
        }
        let at = self.past.get_or_insert_default();
        if at.rest.is_none() {
            let by_index = self.access.iter().all(|a| matches!(a, Access::Index { .. }));
            let mut past = std::mem::take(&mut **at);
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
            let at = self.past.insert(Box::new(Past { met, ..past }));
            if !r? {
                return Ok(false);
            }
            if !std::mem::take(&mut self.done) {
                return Ok(true);
            }
            // where the walk goes by the keys of each version, it has missed only those whose keys are others now
            let known = |a: &Access| if let Access::Index { name, .. } = a { d.index(name).filter(|i| i.from <= seen.ts) } else { None };
            let met = std::mem::take(&mut at.met);
            at.rest = Some(if let Some(by) = self.access.iter().map(known).collect::<Option<Vec<_>>>() {
                let v = seen.others_than(met);
                debug_assert!(by.iter().all(|i| seen.missed(i, &v).is_none()), "a snapshot would lack a document, which has other keys by now");
                v
            } else {
                seen.others()
            }.into_iter());
        }
        for _ in 0..CHUNK {
            let past = self.past.as_mut().unwrap();
            let Some(rid) = past.rest.as_mut().unwrap().next() else {
                self.done = true;
                return Ok(true);
            };
            if past.gave(rid) {
                continue;
            }
            if let Some(doc) = seen.doc(rid) {
                run.count.docs += 1;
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
            let Some(i) = d.index(name) else { return true };
            let Ok(mut k) = i.keys(doc) else { return true };
            // what the filter says of the keys has been checked, and an array may meet it with several of them
            !k.v.is_empty() && !self.bounded || k.v.iter_mut().any(|k| {
                k.extend_from_slice(&rid.to_be_bytes());
                ranges.iter().any(|(lo, hi)| lo <= k && *k < *hi)
            })
        })
    }
    /// step() for whoever waits at the end of a capped collection for more, which a later snapshot will show.
    fn walk_to_wait(&mut self, seen: &Seen, back: bool, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let (at, ids) = (&mut self.at, &seen.d.ids);
        // at.rid is the record looked at last, as in walk_capped()
        if at.begun && ids.off(at.rid).is_none() {
            return err(CAPPED_POSITION_LOST, format!("CollectionScan died due to position in capped collection being deleted. Last seen record id: RecordId({})", at.rid as i64 + 1));
        }
        let end = ids.len() as i64;
        let mut place = if at.begun { ids.place(at.rid) as i64 } else if back { end } else { -1 };
        for _ in 0..CHUNK {
            place += if back { -1 } else { 1 };
            if place < 0 || place >= end {
                self.dry = true;
                return Ok(true);
            }
            let rid = ids.at(place);
            if ids.off(rid).is_none() {
                continue;
            }
            let doc = seen.doc(rid);
            if doc.is_none() && !back {
                self.dry = true; // it is too new, and so is all behind it
                return Ok(true);
            }
            (at.begun, at.rid) = (true, rid);
            let Some(doc) = doc else { continue };
            run.count.docs += 1;
            if m.check(doc)? && !f(rid, doc, run)? {
                return Ok(false);
            }
            work::check()?;
        }
        Ok(true)
    }
    /// step() for documents by _id and whole collections, where each record's version can be picked on the way.
    fn walk_seen(&mut self, seen: &Seen, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        if self.tail
            && let Access::Scan { back } = self.access[0]
        {
            return self.walk_to_wait(seen, back, m, run, f);
        }
        let at = &mut self.at;
        let ids = &seen.d.ids;
        if !at.begun && matches!(self.access[0], Access::Scan { .. }) {
            let (start, end) = seen.span();
            // what this view sees was all there or remembered by now, so later steps need not look again
            self.past.get_or_insert_default().span = (ids.at(start), ids.at(end));
        }
        let span = self.past.as_ref().map_or((0, 0), |p| p.span);
        let (start, end) = (ids.from_start(span.0), ids.from_start(span.1));
        // the transaction's own new documents come after all others
        const NEW: u32 = crate::storage::mvcc::FIRST_NEW;
        let own = |from: u32, to: u32| seen.over.into_iter().flat_map(move |o| o.docs.range(from.max(NEW)..to.max(NEW))).map(|(r, _)| *r);
        for _ in 0..CHUNK {
            let rid = match &self.access[0] {
                Access::Ids(v) => {
                    let Some(id) = v.get(at.n) else {
                        self.done = true;
                        return Ok(true);
                    };
                    if self.tries < TRIES && seen.d.lacks_id(seen.log, &id.el(), &mut run.limits.cold) {
                        self.tries += 1;
                        return Ok(true);
                    }
                    self.tries = 0;
                    at.n += 1;
                    run.count.keys += 1;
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
                        (at.begun, at.rid) = (true, if *back { u32::MAX } else { span.0 });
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
                    if ids.off(rid).is_some_and(|off| self.asked.lacks(seen.log, off, &mut run.limits.cold)) {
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
            run.count.docs += 1;
            if m.check(doc)? && !f(rid, doc, run)? {
                return Ok(false);
            }
            work::check()?;
        }
        Ok(true)
    }
}

//! Counting what a query finds, by the keys of an index where they are enough.
use crate::base::err::*;
use crate::engine::exec::cursor::Cursor;
use crate::engine::exec::query::Query;
use crate::engine::exec::run::Run;
use crate::engine::plan::Access;
use crate::language::query::M;
use crate::storage::cols;
use crate::storage::mvcc::Seen;
use crate::storage::store::{Coll, Data, Db};
use crate::types::bson::*;
use std::sync::Arc;

/// How many documents there are.
pub fn total(db: &Db, c: &Coll, run: &Run) -> Res<i64> {
    let d = c.look()?;
    let Some(v) = &run.view else { return Ok(d.ids.count as i64) };
    let over = v.txn.as_ref().and_then(|t| t.over(c.id));
    Ok(Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.count())
}
/// How many documents a query finds that asks for all of them. None: they have to be counted, as the index that its hint names may
/// leave some out.
pub fn count_unfiltered(db: &Db, c: &Coll, q: &Query, run: &Run) -> Res<Option<i64>> {
    if !matches!(q.filter, M::True) {
        return Ok(None);
    }
    let Some(h) = &q.hint else { return total(db, c, run).map(Some) };
    if run.view.is_some() || run.planned.explains {
        return Ok(None);
    }
    let d = c.look()?;
    Ok(get(h, b"").is_some_and(|h| d.hint_holds_all(&h)).then_some(d.ids.count as i64))
}
pub fn count(db: &Db, c: &Arc<Coll>, q: Query, run: &mut Run) -> Res<i64> {
    if let Some(n) = count_unfiltered(db, c, &q, run)? {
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
    if cu.later.is_none() {
        cu.scan.only_counts();
    }
    cu.each(db, run, &mut |_, _| {
        n += 1;
        Ok(true)
    })?;
    Ok(n)
}
impl Cursor {
    /// Is it about to follow an index for so large a part of the collection that reading columns from end to end is less work? `names` are
    /// the fields whose values are wanted.
    pub fn broad(&self, run: &mut Run, names: &[String]) -> Res<bool> {
        let Cursor { scan, q, .. } = self;
        let [Access::Index { name, ranges, skip: 0, .. }] = &scan.access[..] else { return Ok(false) };
        /// A key that is followed costs as much as so many rows of a few columns.
        const ROWS: usize = 32;
        /// The same when the columns need not be made, and the index would be read key by key: it can't just tell the records.
        const MADE: usize = 128;
        let asked = self.later.is_some() || q.hint.is_some() || q.bounds.is_some() || !q.sort.is_empty() || scan.keys || self.rids || self.skip != 0 || self.left != -1 || self.tells();
        let begun = self.done || self.order.list.is_some() || self.order.rings.is_some() || scan.done || scan.leap.is_some() || scan.branch > 0 || scan.at.n > 0 || scan.at.begun;
        if asked || begun || self.c.capped.is_some() {
            return Ok(false);
        }
        let d = self.c.look()?;
        if self.outdated(&d, run) {
            return Ok(false);
        }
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
    /// How many keys lie where it is going to read, when it goes by one index.
    pub fn span(&self, run: &mut Run) -> Res<Option<u64>> {
        const STEP: usize = 1 << 18; // as in tally()
        let [Access::Index { name, ranges, .. }] = &self.scan.access[..] else { return Ok(None) };
        let mut n = 0;
        for (lo, hi) in ranges {
            let mut from = Some(lo.clone());
            while let Some(key) = from.take() {
                let d = self.c.look()?;
                let Some(ix) = d.index(name).filter(|_| !self.outdated(&d, run)) else { return Ok(None) };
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
    /// The records of the documents it will give, when an index can tell these by its keys alone: up to `most` from where `at` says,
    /// under the lock of `d`. False: it can't. At the end `at` is None.
    pub fn records(&self, d: &Data, run: &mut Run, at: &mut Option<(usize, Vec<u8>)>, most: usize, out: &mut Vec<u32>) -> bool {
        let Cursor { scan, q, .. } = self;
        let [Access::Index { name, ranges, skip: 0, back: false, dedup: false, covered: false, .. }] = &scan.access[..] else { return false };
        let fresh = self.later.is_none() && self.skip == 0 && self.left == -1 && !self.rids && !self.tells() && !self.done && self.order.list.is_none() && self.order.rings.is_none() && !scan.done && scan.leap.is_none() && scan.seen.is_none() && scan.branch == 0 && scan.at.n == 0 && !scan.at.begun && !scan.keys;
        let Some(ix) = d.idx.iter().find(|i| i.def.name == *name).filter(|_| fresh && !self.outdated(d, run)) else { return false };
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
                run.count.keys += out.len() as u64;
                return true;
            }
            (*r, *key) = (*r + 1, vec![]);
        }
        run.count.keys += out.len() as u64;
        true
    }
    /// How many documents it will give, when an index can tell that by whole leaves: where every key in its ranges is that of a
    /// match. None when it takes a look at each, and then nothing has been read yet.
    pub fn tally(&self, run: &mut Run) -> Res<Option<i64>> {
        const STEP: usize = 1 << 18; // about 0.1 ms, as writers wait meanwhile
        let Cursor { scan, q, left, .. } = self;
        let [Access::Index { name, ranges, skip: 0, dedup, .. }] = &scan.access[..] else { return Ok(None) };
        if self.later.is_some() || self.done || self.order.list.is_some() || self.order.rings.is_some() || scan.leap.is_some() || scan.done || scan.branch > 0 || scan.at.n > 0 || scan.at.begun {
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
                let Some(ix) = ix.filter(|i| !self.outdated(&d, run) && i.tells(&q.filter, lo, hi)) else { return Ok(None) };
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
        run.count.keys += n as u64;
        Ok(Some(n.saturating_sub(skip) as i64))
    }
    /// tally() where arrays may lead to a document by several keys: the record ids in the keys tell which are the same. Stops at `want`.
    fn tally_once(&self, name: &str, ranges: &[crate::storage::index::bounds::Range], want: usize, run: &mut Run) -> Res<Option<usize>> {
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
                let Some(ix) = d.index(name).filter(|i| !self.outdated(&d, run) && i.leads(&self.q.filter, lo, hi)) else { return Ok(None) };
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
        run.count.keys += keys;
        Ok(Some(settle(&mut rids).min(want)))
    }
}

//! The newest document of each group, out of an index that has the groups in order and the documents of each the other way round:
//! {$sort: {u: 1, at: -1}} and {$group: {_id: "$u", last: {$first: ..}}} with an index on {u: 1, at: 1}.
use crate::bson::*;
use crate::collation;
use crate::err::*;
use crate::exec::{Cursor, Query, Run, Scan};
use crate::index::Index;
use crate::plan::{self, Access, Plan};
use crate::query::{Cmp, M, P, Path, seg_index};
use crate::spec::Kind;
use crate::store::{Coll, Db};
use std::sync::atomic::Ordering;

type By = [(Path, bool)];
pub struct Newest {
    name: String,
    /// The number of that index: another may get its name.
    born: u64,
    /// The keys to read from here on, and where they end.
    next: Vec<u8>,
    lo: Vec<u8>,
    hi: Vec<u8>,
    /// How many of the index's fields tell the groups apart.
    fields: usize,
    /// Is it the last one of a group in the index that comes first, or the first one?
    far: bool,
    /// Any document of a group has to show its value as the others do: numbers of several types would not.
    alike: bool,
    /// Groups of a few documents, and longer ones. With mostly those a scan by several threads is faster, though a sort is not.
    short: u32,
    long: u32,
    ahead: usize,
    tries: u8,
    access: Access,
}
/// May its keys be read in the place of documents? As long as no array and no long value has come.
fn plain(i: &Index) -> bool {
    matches!(i.def.kind, Kind::Plain) && i.def.rule.is_none() && !i.def.sparse && i.def.partial.is_none() && !i.def.hidden && !i.multikey && !i.cut
}
impl Newest {
    /// For the first document, in the order `by`, of each value of its first field. Of equal ones that is the one with the lowest
    /// record id. `alike`: the documents come from a scan now, else from a sort. None: no index can tell.
    pub fn of(c: &Coll, q: &Query, by: &By, alike: bool, run: &mut Run) -> Res<Option<Newest>> {
        let all = if matches!(q.filter, M::True) { &[] } else { q.filter.conjuncts() };
        let free = run.view.is_none() && run.settings.is_none() && collation::current().is_none() && q.hint.is_none() && q.bounds.is_none() && q.asks == 0 && !q.keys && (q.skip, q.limit) == (0, 0);
        if !free || by.len() < 2 || all.len() > 16 || by[0].1 || by.iter().any(|(p, _)| p.segs.iter().any(|s| seg_index(s).is_some())) || crate::state::allowed(c, q, run).is_some() {
            return Ok(None);
        }
        let d = c.look()?;
        let same = |k: &By, back: bool| k.iter().zip(by).all(|(a, b)| a.0.s == b.0.s && (a.1 == b.1) != back);
        // an index with this very order says which one of equal documents is the first
        if d.clustered.is_some() || !alike && d.ready().any(|i| i.def.key.windows(by.len()).any(|k| same(k, false) || same(k, true))) {
            return Ok(None);
        }
        for i in d.ready().filter(|i| plain(i) && i.def.key.len() == all.len() + by.len()) {
            let (first, rest) = i.def.key.split_at(all.len());
            let tail = |back: bool| rest[1..].iter().zip(&by[1..]).all(|(a, b)| a.0.s == b.0.s && (a.1 == b.1) != back);
            let far = tail(true);
            if rest[0].0.s != by[0].0.s || rest[0].1 || !far && !tail(false) {
                continue;
            }
            let mut lo = vec![];
            for (p, desc) in first {
                let Some(v) = all.iter().find_map(|m| if let M::Path(q, P::Cmp(Cmp::Eq, v)) = m { (q == p).then_some(v) } else { None }) else { break };
                encode_dir(&v.el(), *desc, &mut lo);
            }
            let hi = if lo.is_empty() { vec![255; 8] } else { plan::after(&lo) };
            if !all.is_empty() && !i.implies(&q.filter, &lo, &hi) {
                continue;
            }
            let access = Access::Index { name: i.def.name.clone(), ranges: vec![(lo.clone(), hi.clone())], skip: 0, back: false, dedup: false, covered: false, on_key: None, seek: None, key_doc: i.def.key_doc.clone() };
            return Ok(Some(Newest { name: i.def.name.clone(), born: i.born, next: lo.clone(), lo, hi, fields: all.len() + 1, far, alike, short: 0, long: 0, ahead: 4, tries: 0, access }));
        }
        Ok(None)
    }
    /// Adds the documents of some more groups to `out`. False: those were the last. None: what has been written since keeps the
    /// index from telling, so all has to be done in another way.
    pub fn more(&mut self, db: &Db, c: &Coll, q: &Query, run: &mut Run, out: &mut Vec<u8>) -> Res<Option<bool>> {
        /// So many keys of a group are gone through one by one, which is faster than looking for its end.
        const FEW: usize = 8;
        let (looked, start) = (run.keys + run.docs, out.len());
        let d = c.look()?;
        let Some(i) = d.ready().find(|i| i.born == self.born) else { return Ok(None) };
        if c.drop.load(Ordering::Acquire) || !plain(i) || !matches!(q.filter, M::True) && !i.implies(&q.filter, &self.lo, &self.hi) || self.alike && i.readable(self.fields - 1, true).is_none() {
            return Ok(None);
        }
        let (t, mut key, mut last, mut more) = (&i.tree, vec![], vec![], true);
        while run.keys + run.docs - looked < 512 && out.len() - start < 1 << 20 {
            let mut at = t.seek(&self.next);
            if !t.read(at, &mut key) || key >= self.hi {
                more = false;
                break;
            }
            run.keys += 1;
            // a document, say, has no end in a key
            let Some(n) = i.first_fields(&key, self.fields) else { return Ok(None) };
            if self.far || self.alike {
                last.clone_from(&key);
                let (mut p, mut few, mut next) = (t.next(at), 0, vec![]);
                while few < FEW && t.read(p, &mut next) && next.starts_with(&key[..n]) && next < self.hi {
                    std::mem::swap(&mut last, &mut next);
                    (p, few) = (t.next(p), few + 1);
                }
                run.keys += few as u64;
                *(if few < FEW { &mut self.short } else { &mut self.long }) += 1;
                if self.alike && self.short > 64 + self.long {
                    return Ok(None);
                }
                if few == FEW && self.far {
                    t.read(t.seek_back(&plan::after(&key[..n]).min(self.hi.clone())), &mut last);
                }
                if few > 0 && self.far {
                    // of those with equal fields the first
                    at = t.seek(&last[..last.len() - 4]);
                }
            }
            let rid = t.rid_at(at);
            if Scan::lacks(&mut self.ahead, &mut self.tries, &d, &db.log, [rid].into_iter(), run) {
                break;
            }
            run.docs += 1;
            out.extend_from_slice(d.doc(&db.log, rid).unwrap());
            self.next = plan::after(&key[..n]);
        }
        drop(d);
        run.tick((run.keys + run.docs - looked) as i64)?;
        Ok(Some(more))
    }
    /// A cursor that has given all.
    pub fn done(self, c: std::sync::Arc<Coll>, q: Query, run: &mut Run) -> Res<Cursor> {
        if let Some(i) = c.look()?.ready().find(|i| i.def.name == self.name) {
            i.uses.fetch_add(1, Ordering::Relaxed);
        }
        run.plan = self.access.summary().replacen("IXSCAN", "DISTINCT_SCAN", 1);
        let plan = Plan::new(self.access, true);
        run.plan_detail = Some(plan.clone());
        Ok(Cursor::spent(c, q, plan))
    }
}

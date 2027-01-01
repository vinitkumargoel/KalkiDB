//! distinct answered by an index: of all the keys that begin with the same value only the first is looked at.
//!
//! Which way is taken shows in the answer, in MongoDB as here. The keys of an index say null for a document without the field, and
//! undefined for an empty array, and hold the items of an array inside of an array as one: documents give neither null nor undefined there.
//! So `leap` decides by what MongoDB goes by, and by nothing that only we know: whether there is a snapshot, or whether some
//! keys are cut short, may change how the keys are read, but not whether they are.
use crate::types::bson::*;
use crate::base::err::*;
use crate::engine::exec::Run;
use crate::storage::index::{Index, KEPT, MAX_KEY, bounds};
use crate::engine::plan::{self, Access, Plan, Range};
use crate::language::query::{M, P};
use crate::storage::spec::Kind;
use crate::storage::mvcc::Seen;
use crate::storage::store::{Coll, Data, Db};
use crate::types::collation;
use std::collections::HashSet;

pub struct Leap {
    name: String,
    /// The number of that index: another may get its name.
    born: u64,
    ranges: Vec<Range>,
    /// Which of the index's fields is asked for.
    n: usize,
    /// The ranges hold nothing else than what is looked for.
    exact: bool,
}

/// All that a distinct reads, for the planner. With a collation of its own, or of the collection, it does not say so: then it gives the
/// first of the values that are the same by it, and an index has these in another order than the documents.
pub fn fields(key: &str) -> Option<Vec<String>> {
    collation::current().is_none().then(|| vec![key.into()])
}
/// Are the values to be read this way? What `plan` says about the filter still holds then. `bare`: the command came without any filter,
/// not with one that is always true. `hinted`: it says itself which way to go.
pub fn leap(db: &Db, c: &Coll, plan: &Plan, (filter, hinted): (&M, bool), bare: bool, key: &str, run: &mut Run) -> Res<Option<(Leap, Plan)>> {
    // measurements lie in buckets, and an index on those tells no single values
    if c.series || key == "_id" {
        return Ok(None);
    }
    let d = c.look()?;
    let whole = matches!(filter, M::True);
    if whole && (!bare || collation::current().is_some()) {
        return Ok(None);
    }
    // a clustered collection is scanned along its _ids
    let scans = match &plan.access {
        Access::Scan { .. } => true,
        Access::Index { name, .. } => d.clustered.is_some() && name == "_id_",
        _ => false,
    };
    let free = !hinted && run.settings.is_none() && !run.planned.filtered;
    let found = if whole {
        // MongoDB reads arrays through an index too, but then only without a filter
        let numbered = |i: &Index| i.def.key.iter().any(|(p, _)| p.numbered());
        let fits = |i: &&Index| matches!(i.def.kind, Kind::Plain) && i.def.rule.is_none() && i.done() && !numbered(i) && i.def.key[0].0.s == key;
        let good = |i: &&Index| fits(i) && !i.def.hidden && i.def.partial.is_none();
        let i = match &plan.access {
            _ if free => d.idx.iter().filter(good).min_by_key(|i| i.def.key.len()),
            Access::Index { name, skip: 0, back: false, .. } => d.idx.iter().find(|i| i.def.name == *name).filter(fits),
            _ => None,
        };
        i.map(|i| (i, vec![(vec![], vec![255; 8])]))
    } else {
        let found = plan::telling(&d, filter, key, &plan.access, free);
        found.filter(|(i, _)| !arrays(i, db, c, &d, run))
    };
    let Some((i, ranges)) = found else { return Ok(None) };
    let Some(n) = i.def.key.iter().position(|(p, _)| p.s == key) else { return Ok(None) };
    // (of NaN a key's place does not say which conditions it meets)
    let first = |m: &M| matches!(m, M::Path(p, t) if p.s == i.def.key[0].0.s && !matches!(t, P::Cmp(_, v) if bounds::is_nan(&v.el())));
    let l = Leap { name: i.def.name.clone(), born: i.born, ranges: ranges.clone(), n, exact: filter.conjuncts().iter().all(first) };
    let access = Access::Index { name: l.name.clone(), ranges, skip: 0, back: false, dedup: false, covered: true, on_key: None, seek: None, key_doc: i.def.key_doc.clone() };
    run.planned.summary = access.summary().replacen("IXSCAN", "DISTINCT_SCAN", 1);
    let p = Plan::new(access, true);
    run.planned.detail = Some(p.clone());
    if scans {
        run.count.scans = run.count.scans.saturating_sub(1);
        i.uses.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    Ok(Some((l, p)))
}

/// Does a key begin with NaN?
fn is_nan(key: &[u8], desc: bool) -> bool {
    key.starts_with(if desc { &[!10, 255, 255, 255, 255, 255, 255, 255, 255] } else { &[10, 0, 0, 0, 0, 0, 0, 0, 0] })
}
/// May the documents that this snapshot sees have arrays in the index, although those there are now have none?
fn arrays(i: &Index, db: &Db, c: &Coll, d: &Data, run: &Run) -> bool {
    let Some(v) = run.view.as_ref().filter(|v| !v.is_now(c, d)) else { return false };
    let over = v.txn.as_ref().and_then(|t| t.over(c.id));
    let seen = Seen { d, log: &db.log, ts: v.snap.ts, over: over.as_deref() };
    let left = if i.from <= v.snap.ts { seen.others_than(HashSet::new()) } else { seen.others() };
    left.into_iter().filter_map(|r| seen.doc(r)).any(|doc| i.keys(doc).is_ok_and(|k| k.multikey))
}
impl Leap {
    /// How much of `key` belongs to the fields up to the one asked for, whose value goes to `o`.
    /// `doc` gives the document when the key alone does not tell.
    fn read<'a>(&self, i: &Index, key: &[u8], o: &mut Vec<u8>, doc: &mut dyn FnMut() -> &'a [u8]) -> Option<usize> {
        // one that was cut short is a hash at its end
        let whole = !i.cut || key.len() < MAX_KEY;
        let from_key = |o: &mut Vec<u8>| {
            let mut at = 0;
            for (_, desc) in &i.def.key[..self.n] {
                at += encoded_len(&key[at..], *desc)?;
            }
            o.clear();
            Some(at + decode(&key[at..], i.def.key[self.n].1, i.readable(self.n, true)?.0, b"", o)?)
        };
        if whole && let Some(at) = from_key(o) {
            return Some(at);
        }
        let vals = i.def.values_of(doc(), key)?;
        let mut part = vec![];
        // the index's keys are made without the collation that the command may have
        collation::under(i.def.rule, || {
            for (e, (_, desc)) in iter(&vals).zip(&i.def.key).take(self.n + 1) {
                encode_dir(&e, *desc, &mut part);
                o.clear();
                o.raw(e.t, b"", e.v);
            }
        });
        // where it was cut before the end of the value, only the same key says the same
        if key.starts_with(&part) { Some(part.len()) } else { (!whole).then_some(key.len()) }
    }
    /// Passes the value in `val` on. An array inside of an array counts as its items.
    fn give(val: &[u8], f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<bool> {
        let e = El { t: val[0], key: b"", v: &val[2..] };
        if e.t != ARRAY {
            return f(&e);
        }
        for e in iter(e.v) {
            if !f(&e)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Gives each value at least once, until `f` says stop.
    pub fn walk(&self, db: &Db, c: &Coll, m: &M, run: &mut Run, f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<()> {
        let view = run.view.clone();
        let over = view.as_ref().and_then(|v| v.txn.as_ref()?.over(c.id));
        let (mut r, mut met) = (0, HashSet::new());
        let mut at = self.ranges.first().map_or(vec![], |r| r.0.clone());
        while r < self.ranges.len() {
            let looked = run.count.keys + run.count.docs;
            {
                let d = c.look()?;
                let seen = view.as_ref().map(|v| Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() });
                if !self.some(db, &d, m, run, (&mut r, &mut at), seen.as_ref().map(|s| (s, &mut met)), f)? {
                    return Ok(());
                }
            }
            run.tick((run.count.keys + run.count.docs - looked) as i64)?;
        }
        // then those of which this snapshot sees another version than the index, whatever keys they had
        let Some(v) = view else { return Ok(()) };
        let mut rest: Option<std::vec::IntoIter<u32>> = None;
        loop {
            let looked = run.count.docs;
            {
                let d = c.look()?;
                let i = self.index(&d)?;
                let seen = Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() };
                let rest = rest.get_or_insert_with(|| {
                    let left = if i.from <= v.snap.ts { seen.others_than(std::mem::take(&mut met)) } else { seen.others() };
                    debug_assert!(seen.missed(i, &left).is_none(), "distinct would lack a document, which has other keys by now");
                    left.into_iter()
                });
                for rid in rest.take(512) {
                    let Some(doc) = seen.doc(rid) else { continue };
                    run.count.docs += 1;
                    if m.check(doc)? && !self.of_doc(i, rid, doc, f)? {
                        return Ok(());
                    }
                }
                if rest.as_slice().is_empty() {
                    return Ok(());
                }
            }
            run.tick((run.count.docs - looked) as i64)?;
        }
    }
    fn index<'a>(&self, d: &'a Data) -> Res<&'a Index> {
        d.ready().find(|i| i.born == self.born).ok_or(()).or_else(|_| err(QUERY_PLAN_KILLED, format!("query plan killed :: index '{}' dropped", self.name)))
    }
    /// The values that the index would lead to in this version of a document.
    fn of_doc(&self, i: &Index, rid: u32, doc: &[u8], f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<bool> {
        let mut val = vec![];
        for mut k in i.keys(doc)?.v {
            let n = k.len();
            k.extend_from_slice(&rid.to_be_bytes());
            if !self.ranges.iter().any(|(lo, hi)| *lo <= k && k < *hi) {
                continue;
            }
            // the document is always at hand, and the index may have seen no such type yet
            let Some(vals) = i.def.values_of(doc, &k[..n]) else { continue };
            let Some(e) = iter(&vals).nth(self.n) else { continue };
            val.clear();
            val.raw(if e.t == MISSING { NULL } else { e.t }, b"", e.v);
            if !Self::give(&val, f)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// `aside`: a snapshot, and where to note the records it sees in another version, which are left out here.
    #[allow(clippy::too_many_arguments)]
    fn some(&self, db: &Db, d: &Data, m: &M, run: &mut Run, (r, at): (&mut usize, &mut Vec<u8>), mut aside: Option<(&Seen, &mut HashSet<u32>)>, f: &mut dyn FnMut(&El) -> Res<bool>) -> Res<bool> {
        let i = self.index(d)?;
        let t = &i.tree;
        let (mut key, mut next, mut val) = (vec![], vec![], vec![]);
        let mut p = t.seek(at);
        let mut more = t.read(p, &mut key);
        for _ in 0..512 {
            if !more || key >= self.ranges[*r].1 {
                *r += 1;
                let Some((lo, _)) = self.ranges.get(*r) else { return Ok(true) };
                if more && key >= *lo {
                    continue;
                }
                p = t.seek(lo);
                more = t.read(p, &mut key);
                continue;
            }
            run.count.keys += 1;
            let rid = key.len() - 4;
            let mut doc = None;
            let id = u32::from_be_bytes(key[rid..].try_into().unwrap());
            let mut docs = 0;
            let mut fetch = || {
                *doc.get_or_insert_with(|| {
                    docs = 1;
                    d.doc(&db.log, id).unwrap_or(EMPTY)
                })
            };
            let old = aside.as_mut().is_some_and(|(seen, met)| {
                let old = seen.differs(id);
                if old {
                    met.insert(id);
                }
                old
            });
            // a long key may lie in a range whose values it has not, and NaN lies in front of all numbers but is less than none
            let sure = self.exact && !(i.cut && rid >= KEPT) && !is_nan(&key, i.def.key[0].1);
            let same = if !old && (sure || m.matches(fetch())) { Some(self.read(i, &key[..rid], &mut val, &mut fetch).map_or_else(|| err(QUERY_PLAN_KILLED, "query plan killed :: a key that its document does not have"), Ok)?) } else { None };
            run.count.docs += docs;
            if same.is_some() && !Self::give(&val, f)? {
                return Ok(false);
            }
            p = t.next(p);
            more = t.read(p, &mut next);
            if let Some(n) = same.filter(|n| more && next.starts_with(&key[..*n])) {
                key.truncate(n);
                p = t.seek(&plan::after(&key));
                more = t.read(p, &mut next);
            }
            std::mem::swap(&mut key, &mut next);
        }
        if more {
            *at = key;
        } else {
            *r = self.ranges.len();
        }
        Ok(true)
    }
}

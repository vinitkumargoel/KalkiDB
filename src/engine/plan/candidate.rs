//! The ways in which one index can serve a query.
use crate::storage::index::bounds::{Iv, Range, after, both, bounds, loose, needs, without_arrays};
use crate::engine::plan::conditions::{Pred, implies, wordy};
use crate::engine::plan::geo::{geo_candidate, places};
use crate::engine::plan::wild::wild_candidates;
use crate::language::query::{M, P, Path};
use crate::storage::geokeys::is_place;
use crate::storage::index::{Index, KEPT, MAX_KEY};
use crate::storage::spec::Kind;
use crate::types::bson::*;
use crate::types::collation;
use std::cmp::Ordering;

pub(super) struct Cand<'a> {
    pub(super) i: &'a Index,
    /// The pattern of the keys it walks, where that is not the index's own.
    pub(super) key_doc: Option<Vec<u8>>,
    pub(super) dedup: bool,
    pub(super) ranges: Vec<Range>,
    pub(super) bound: usize,
    pub(super) sorted: Option<bool>, // Some(backwards)
    /// As in Plan.
    pub(super) lead: Option<(usize, bool)>,
    /// What the filter says about each field of the keys.
    pub(super) fields: Vec<Option<Vec<Iv>>>,
    /// As in Plan. None: it cannot answer a $near.
    pub(super) near: Option<Vec<Vec<u8>>>,
    /// Nothing but a loose condition on its first field speaks for it.
    pub(super) loose: bool,
    /// As in Access.
    pub(super) skip: usize,
}
pub(super) const MAX_RANGES: usize = 5000;
/// The same where one list of values makes them all, which are then no more than the client sent.
const MAX_VALUES: usize = 100_000;

/// The ways an index can serve a query.
pub(super) fn candidates<'a>(i: &'a Index, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Vec<Cand<'a>> {
    match &i.def.kind {
        Kind::Plain | Kind::Hashed => candidate(i, &i.def.key, None, 0, all, ps, sort).into_iter().collect(),
        Kind::Wild(w) => wild_candidates(i, w, all, ps, sort),
        Kind::Text(_) => vec![],
        Kind::Geo(g) => geo_candidate(i, g, all, ps, sort).into_iter().collect(),
    }
}
/// The keys of an index as a query sees them.
struct Keys<'a, 'q> {
    i: &'a Index,
    key: &'q [(Path, bool)],
    /// See candidate().
    wild: Option<(Vec<Iv>, bool)>,
    /// Which field of a wildcard index's keys holds the path.
    on_path: Option<usize>,
    multikey: bool,
}
/// What a filter says about the fields of the keys.
struct Said {
    fields: Vec<Option<Vec<Iv>>>,
    /// Only a loose condition speaks for the first one.
    loose: bool,
}
/// Where the keys that can match lie.
struct Spans {
    ranges: Vec<Range>,
    /// So many of the first fields narrow them.
    bound: usize,
    /// Which fields are fixed to one value.
    single: Vec<bool>,
    near: Option<Vec<Vec<u8>>>,
}
/// Two conditions are met by one key when they stand in one $elemMatch and there is no array behind its own.
fn one_key(a: Option<(*const M, usize)>, b: Option<(*const M, usize)>, arrays: u64) -> bool {
    match (a, b) {
        _ if arrays == 0 => true,
        (Some(a), Some(b)) => a == b && arrays >> a.1.min(63) <= 1,
        _ => false,
    }
}
/// May a partial index lack documents that meet all of this? Every way to use an index has to ask.
pub(super) fn lacks(i: &Index, all: &[M]) -> bool {
    i.def.partial.as_ref().is_some_and(|(_, m)| !implies(all, m) || !collation::same(i.def.rule, collation::current()) && wordy(m))
}
/// `wild`: the paths to look under in a wildcard index, and whether arrays are on them. They stand in for the first field
/// of `key` named $_path. `skip`: as in Access.
pub(super) fn candidate<'a>(i: &'a Index, key: &[(Path, bool)], wild: Option<(Vec<Iv>, bool)>, skip: usize, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Option<Cand<'a>> {
    let same = collation::same(i.def.rule, collation::current());
    if lacks(i, all) {
        return None;
    }
    let on_path = wild.as_ref().and_then(|_| key.iter().position(|(p, _)| p.s == "$_path"));
    let k = Keys { i, key, on_path, multikey: wild.as_ref().map_or(i.multikey, |w| w.1), wild };
    let Said { fields, loose } = k.said(all, ps);
    if i.def.sparse && !matches!(i.def.kind, Kind::Geo(_)) && !k.has_one(all, ps) {
        return None;
    }
    let Some(s) = k.spans(&fields, skip, all, ps) else {
        return Some(Cand { i, key_doc: None, dedup: false, ranges: vec![], bound: 99, sorted: Some(false), lead: None, fields, near: None, loose: false, skip: 0 });
    };
    let (sorted, lead) = if !i.cut && same && (!k.multikey || k.sorts_arrays(&fields, sort)) { k.order(&s.single, sort) } else { (None, None) };
    Some(Cand { i, key_doc: None, dedup: i.multikey, ranges: s.ranges, bound: s.bound, sorted, lead, fields, near: s.near, loose, skip })
}
impl Keys<'_, '_> {
    /// About how many keys have a first field like that.
    fn keys(&self, iv: &[Iv]) -> usize {
        const SOME: usize = 64;
        let tree = &self.i.tree;
        iv.iter().take(SOME).map(|x| x.range(self.key[0].1)).map(|(lo, hi)| if tree.count(&lo, &hi, SOME) < SOME { tree.count(&lo, &hi, SOME) } else { tree.guess(&lo, &hi).max(SOME) }).sum()
    }
    /// Which steps of the path of the nth field have arrays on them, a bit for each.
    fn arrays(&self, n: usize) -> u64 {
        match self.wild {
            Some(_) if self.multikey && self.on_path.is_some_and(|p| n == p + 1) => u64::MAX,
            Some(_) => 0,
            None => self.i.arrays.get(n).copied().unwrap_or(0),
        }
    }
    /// Those that two fields share.
    fn shared(&self, a: usize, b: usize) -> u64 {
        let steps = self.key[a].0.segs.iter().zip(&self.key[b].0.segs).take_while(|(a, b)| a == b).count();
        self.arrays(a) & self.arrays(b) & ((2u64 << steps.min(62)) - 1)
    }
    fn said(&self, all: &[M], ps: &[Pred]) -> Said {
        let i = self.i;
        let mut fields: Vec<Option<Vec<Iv>>> = vec![];
        let mut elems = vec![];
        let mut weak = false;
        for (n, (path, _)) in self.key.iter().enumerate() {
            if self.on_path == Some(n) {
                fields.push(self.wild.as_ref().map(|w| w.0.clone()));
                elems.push(None);
                continue;
            }
            if let Kind::Geo(g) = &i.def.kind {
                let place = iter(&i.def.key_doc).nth(n).is_some_and(|e| is_place(&e));
                if place || g.flat() {
                    fields.push(if place { places(g, path, all, ps) } else { None });
                    elems.push(None);
                    continue;
                }
            }
            // on an array that two fields share, different items may meet their conditions
            let apart = |elem| (0..n).any(|k| fields[k].is_some() && !one_key(elems[k], elem, self.shared(k, n)));
            let mut iv: Option<(Vec<Iv>, _)> = None;
            let numbered = path.numbered();
            // a list that is itself an item, taken by its place, is one key as a whole
            let whole = path.segs.len() > 1 && path.segs.last().is_some_and(|s| crate::language::query::seg_index(s).is_some());
            for p in ps.iter().filter(|p| p.path == path.s) {
                if whole && p.elem.is_some_and(|e| e.1 == path.segs.len()) {
                    continue;
                }
                // "0" may be an item's place or a field that the items lack, and an index has only one of the two
                if numbered && p.p.test(&El::MISSING) {
                    continue;
                }
                // an array found at a place in another has one key, not one for each item
                if numbered && p.elem.is_some_and(|(_, at)| at == path.segs.len()) {
                    continue;
                }
                let Some(mut b) = bounds(p.p, i.def.rule) else { continue };
                if self.arrays(n) == 0 {
                    b = without_arrays(p.p, b);
                }
                if apart(p.elem) {
                    continue;
                }
                iv = Some(match iv {
                    None => (b, p.elem),
                    Some((a, e)) if one_key(e, p.elem, self.arrays(n)) => (both(a, &b), e.or(p.elem)),
                    // of two that say as much the one that fewer keys meet, which only the first field tells quickly
                    Some((a, _)) if points(&b).cmp(&points(&a)).then_with(|| if n == 0 { self.keys(&b).cmp(&self.keys(&a)) } else { Ordering::Equal }).is_le() => (b, p.elem),
                    Some(a) => a,
                });
            }
            // of a wildcard index, only the keys that numbers have: the others are of values below this one too
            let part = |m: &&M| self.wild.is_none() || matches!(m, M::Path(_, P::Mod(..)));
            if (self.wild.is_none() && matches!(i.def.kind, Kind::Plain) || self.on_path.is_some_and(|p| n == p + 1)) && !numbered && (iv.is_none() || self.arrays(n) == 0) {
                for b in all.iter().filter(part).filter_map(|m| loose(m, &path.s, i, self.multikey)) {
                    if apart(None) {
                        break;
                    }
                    weak |= n == 0 && iv.is_none();
                    iv = Some(match iv {
                        None => (b, None),
                        Some((a, e)) if self.arrays(n) == 0 => (both(a, &b), e),
                        Some(a) => a,
                    });
                }
            }
            let (f, e) = iv.unzip();
            fields.push(f);
            elems.push(e.flatten());
        }
        Said { fields, loose: weak }
    }
    /// Is a document that matches sure to have one of the fields? A sparse index leaves out those with none.
    fn has_one(&self, all: &[M], ps: &[Pred]) -> bool {
        self.key.iter().any(|(p, _)| all.iter().any(|m| needs(m).is_some_and(|q| q.s == p.s)) || ps.iter().any(|x| x.path == p.s && !x.p.test(&El::MISSING)))
    }
    /// None: no key can match.
    fn spans(&self, fields: &[Option<Vec<Iv>>], skip: usize, all: &[M], ps: &[Pred]) -> Option<Spans> {
        let (i, key) = (self.i, self.key);
        if fields.iter().flatten().any(Vec::is_empty) {
            return None; // whichever field it is
        }
        let mut pre: Vec<Vec<u8>> = vec![vec![]];
        let mut single = vec![false; skip]; // fields fixed to one value
        let mut cut = false;
        // no key is longer than this, so longer bounds only cost memory
        let clip = |(mut lo, mut hi): Range| {
            lo.truncate(MAX_KEY);
            if hi.len() > MAX_KEY {
                hi.truncate(MAX_KEY);
                hi = after(&hi);
            }
            (lo, hi)
        };
        let mut bound = skip;
        let mut ranges: Option<Vec<Range>> = None;
        let mut near = None;
        let around = if matches!(i.def.kind, Kind::Geo(_)) { all.iter().find_map(M::near).map(|n| &n.path) } else { None };
        for ((path, desc), iv) in key.iter().zip(fields).skip(skip) {
            if around == Some(path) && !cut && near.is_none() {
                near = Some(pre.clone());
            }
            let Some(iv) = iv else { break };
            if cut {
                break; // nothing after a key's cut can narrow it
            }
            bound += 1;
            if iv.iter().all(Iv::is_point) && (pre.len() * iv.len() <= MAX_RANGES || pre.len() == 1 && self.wild.is_none() && apart(i, &pre[0], iv, *desc)) {
                single.push(iv.len() == 1);
                pre = pre
                    .iter()
                    .flat_map(|p| {
                        iv.iter()
                            .map(|x| {
                                let mut k = p.clone();
                                k.extend(x.lo.0.iter().take(MAX_KEY).map(|b| if *desc { !b } else { *b }));
                                if k.len() > KEPT {
                                    k.truncate(KEPT); // long keys are cut in the index
                                    cut = true;
                                }
                                k
                            })
                            .collect::<Vec<_>>()
                    })
                    .collect();
                continue;
            }
            if pre.len() * iv.len() > MAX_RANGES {
                // too many: cover them with one range
                let lo = iv.iter().map(|x| clip(x.range(*desc)).0).min().unwrap();
                let hi = iv.iter().map(|x| clip(x.range(*desc)).1).max().unwrap();
                ranges = Some(pre.iter().map(|p| ([&p[..], &lo].concat(), [&p[..], &hi].concat())).collect());
            } else {
                ranges = Some(
                    pre.iter()
                        .flat_map(|p| {
                            iv.iter()
                                .map(|x| {
                                    let (a, b) = clip(x.range(*desc));
                                    ([&p[..], &a].concat(), [&p[..], &b].concat())
                                })
                                .collect::<Vec<_>>()
                        })
                        .collect(),
                );
            }
            break;
        }
        if near.is_none() && key.iter().any(|k| Some(&k.0) == around) && key.first().is_some_and(|k| Some(&k.0) == around || ps.iter().any(|p| p.path == k.0.s)) {
            near = Some(vec![]);
        }
        let mut ranges = ranges.unwrap_or_else(|| {
            pre.into_iter()
                .map(|p| {
                    let hi = if p.is_empty() { vec![255; 8] } else { after(&p) };
                    (p, hi)
                })
                .collect()
        });
        if i.cut {
            for r in &mut ranges {
                if r.0.len() > KEPT {
                    r.0.truncate(KEPT);
                }
                if r.1.len() > KEPT {
                    r.1.truncate(KEPT);
                    r.1 = after(&r.1);
                }
            }
        }
        ranges.sort();
        ranges.dedup();
        Some(Spans { ranges: merge(ranges), bound, single, near })
    }
    /// The first key met of a document with arrays must be the one it is sorted by, so no key of it may be left out.
    fn sorts_arrays(&self, fields: &[Option<Vec<Iv>>], sort: &[(Path, bool)]) -> bool {
        let sort_on = |p: &Path| sort.iter().any(|(q, _)| q.s == p.s);
        let all_kept = |n: usize| fields[n].is_none() && (0..self.key.len()).all(|k| fields[k].is_none() || self.shared(k, n) == 0);
        matches!(self.i.def.kind, Kind::Plain) && self.key.iter().enumerate().filter(|(n, (p, _))| self.arrays(*n) != 0 && sort_on(p)).all(|(n, _)| all_kept(n))
    }
    /// Does walking the index give the wanted order, and if not all of it, how much? As `sorted` and `lead` of a candidate.
    #[allow(clippy::type_complexity)]
    fn order(&self, single: &[bool], sort: &[(Path, bool)]) -> (Option<bool>, Option<(usize, bool)>) {
        let key = self.key;
        let fixed = |n: usize| single.get(n) == Some(&true);
        let mut back = None;
        let mut n = 0;
        let mut gives = |(p, desc): &(Path, bool)| {
            if key.iter().enumerate().any(|(k, (q, _))| q.s == p.s && fixed(k)) {
                return true;
            }
            while n < key.len() && fixed(n) {
                n += 1;
            }
            let Some((q, d)) = key.get(n) else { return false };
            n += 1;
            q.s == p.s && *back.get_or_insert(d != desc) == (d != desc)
        };
        match sort.iter().position(|s| !gives(s)) {
            None => (Some(back.unwrap_or(false)), None),
            Some(n) => (None, back.filter(|_| n > 0 && !self.multikey && matches!(self.i.def.kind, Kind::Plain)).map(|b| (n, b))),
        }
    }
}
/// Do so many values lie so far apart in the index that looking each up is faster than reading all between them?
fn apart(i: &Index, before: &[u8], iv: &[Iv], desc: bool) -> bool {
    let ends = |x: &Iv| x.range(desc);
    let (Some(lo), Some(hi)) = (iv.iter().map(|x| ends(x).0).min(), iv.iter().map(|x| ends(x).1).max()) else { return false };
    // (to find a value takes about as long as to read and test three keys)
    let most = iv.len() * 3;
    iv.len() <= MAX_VALUES && matches!(i.def.kind, Kind::Plain) && i.tree.count(&[before, &lo].concat(), &[before, &hi].concat(), most) == most
}
fn points(v: &[Iv]) -> usize {
    v.iter()
        .map(|x| {
            if x.is_point() {
                1
            } else if x.lo.0.len() > 1 && x.hi.0.len() > 1 {
                100
            } else {
                1000
            }
        })
        .sum()
}
/// Sorted ranges, those that overlap as one. Those that only touch stay apart: no key is read twice as they are half-open.
pub(super) fn merge(ranges: Vec<Range>) -> Vec<Range> {
    let mut merged: Vec<Range> = vec![];
    for r in ranges {
        match merged.last_mut() {
            Some(l) if r.0 < l.1 => l.1 = r.1.max(std::mem::take(&mut l.1)),
            _ => merged.push(r),
        }
    }
    merged
}

//! How much there is to read in ranges of keys.
use crate::storage::index::bounds::{Range, after};
use crate::engine::plan::candidate::Cand;
use crate::engine::plan::choose::TRY;
use crate::engine::plan::{Access, Want};
use crate::language::query::{M, Path};
use crate::storage::index::Index;
use crate::storage::spec::Kind;
use crate::storage::store::Data;
use crate::types::bson::*;
use crate::types::collation;

/// How many keys to count at most before a sort is chosen or avoided.
pub(super) const LOOK: usize = 5_000;
/// How many keys to count one by one before their number is only estimated.
pub(super) const COUNT: usize = 1000;

/// Keys in the ranges, counted up to a limit.
pub(super) fn count(i: &Index, r: &[Range], max: usize) -> usize {
    let mut n = 0;
    for (lo, hi) in r {
        // finding a range costs something too
        n += i.tree.count(lo, hi, max - n) + 1;
        if n >= max {
            return max;
        }
    }
    n
}
/// The most ranges to look for the first documents of a sort in, one by one.
const MOST: usize = 1000;
/// Do the keys of each range alone come in the order of a sort, as where several values of the first fields are asked for and the
/// sort is by the next? The first documents of each range then have the first of all among them. Some(true): read backwards.
/// None also where it is not certain. Other fields may have arrays: a document can then be met several times, each at its place.
pub fn legs(i: &Index, ranges: &[Range], sort: &[(Path, bool)]) -> Option<bool> {
    let key = &i.def.key;
    if sort.is_empty() || !(1..=MOST).contains(&ranges.len()) || !orderly(i, sort) || !collation::same(i.def.rule, collation::current()) || key.iter().any(|(p, _)| p.numbered()) {
        return None;
    }
    // so many of the first fields have but one value in each range
    let mut n = key.len();
    for (lo, hi) in ranges {
        let mut at = 0;
        let one = |(_, desc): &&(Path, bool)| {
            let Some(len) = encoded_len(&lo[at..], *desc) else { return false };
            at += len;
            // (a bound may be no more than the beginning of a value)
            lo.get(..at).is_some_and(|k| *hi <= after(k))
        };
        n = key[..n].iter().take_while(one).count();
    }
    let (mut next, mut back) = (key[n..].iter(), None);
    let rest = sort.iter().filter(|(p, _)| !key[..n].iter().any(|(q, _)| q.s == p.s));
    let fits = rest.into_iter().all(|(p, desc)| next.next().is_some_and(|(q, d)| q.s == p.s && *back.get_or_insert(d != desc) == (d != desc)));
    fits.then(|| back.unwrap_or(false))
}
/// Does an index have the values that documents are sorted by whole, and one of them at most for each document?
pub fn orderly(i: &Index, sort: &[(Path, bool)]) -> bool {
    matches!(i.def.kind, Kind::Plain) && !i.cut && i.def.key.iter().enumerate().all(|(n, (p, _))| i.single(n) || !sort.iter().any(|(q, _)| q.s == p.s))
}
/// legs() for each branch of an $or, or the one index that is read: which of them to read backwards, and None for those that have another
/// order, of which all has to be read. None for all together: no branch is better off.
pub fn all_legs(d: &Data, a: &[Access], sort: &[(Path, bool)]) -> Option<Vec<Option<bool>>> {
    if a.iter().any(|a| !matches!(a, Access::Index { .. } | Access::Ids(_))) {
        return None; // (what $meta tells of a text is not known here)
    }
    let mut n = 0;
    let one = |a: &Access| match a {
        Access::Index { name, ranges, skip: 0, .. } if !ranges.is_empty() => {
            let back = legs(d.index(name).filter(|i| i.done())?, ranges, sort)?;
            n += ranges.len();
            Some(back)
        }
        _ => None,
    };
    let back: Vec<_> = a.iter().map(one).collect();
    (n <= MOST && back.iter().any(Option::is_some)).then_some(back)
}
/// About how many keys the ranges hold.
pub(super) fn size(i: &Index, r: &[Range]) -> usize {
    let n = count(i, r, COUNT);
    if n < COUNT {
        return n;
    }
    // of very many ranges some tell enough about the others
    let step = r.len().div_ceil(64);
    let (some, n) = r.iter().step_by(step).fold((0, 0), |(k, n), (lo, hi)| (k + 1, n + i.tree.guess(lo, hi) + 1));
    (n * r.len() / some).max(COUNT)
}
/// The same for a whole plan.
pub(super) fn reads(d: &Data, a: &Access) -> usize {
    match a {
        Access::Ids(v) => v.len(),
        Access::Index { name, ranges, .. } => d.ready().chain(d.by_id.as_deref()).find(|i| i.def.name == *name).map_or(0, |i| size(i, ranges)),
        Access::Or(v) => v.iter().map(|a| reads(d, a)).sum(),
        Access::Records(v) => v.len(),
        Access::Scan { .. } | Access::Text(_) => d.ids.count as usize,
    }
}
/// How many of the `keys` that are in the wanted order come before enough of the `hits` have been met, if those lie evenly among them.
pub(super) fn walk(keys: usize, hits: usize, limit: i64) -> usize {
    if keys as i64 / 4 <= limit {
        return keys;
    }
    ((limit as f64 * (keys as f64 / hits.max(1) as f64).max(4.0)) as usize).clamp(8, keys)
}
/// Without a filter: does the index, which gives the order but for the last fields of the sort, have few keys up to the last
/// document wanted, with all those that are equal to it in the first fields? These are read one by one, all over the log.
pub(super) fn leads(d: &Data, c: &Cand, w: &Want) -> bool {
    let (Some((n, back)), t, all) = (c.lead, &c.i.tree, d.ids.count) else { return false };
    if !matches!(w.filter, M::True) || !(1..=TRY).contains(&w.limit) || all < 1000 || t.len != all {
        return false;
    }
    let mut key = vec![];
    let mut p = if back { t.seek_back(&[255; 8]) } else { t.seek(&[]) };
    for _ in 1..w.limit {
        p = if back { t.prev(p) } else { t.next(p) };
    }
    if !t.read(p, &mut key) {
        return false;
    }
    let Some(len) = c.i.first_fields(&key, n) else { return false };
    key.truncate(len);
    let most = (all / 10).min(10_000);
    t.count(&key, &after(&key), most) + (w.limit as usize) < most
}

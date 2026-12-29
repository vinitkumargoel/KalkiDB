//! Using an index whose first fields have no condition, by hopping from one of their values to the next.
use crate::engine::plan::{NO_SCAN, Want};
use crate::storage::index::bounds::after;
use crate::engine::plan::candidate::{Cand, candidate};
use crate::engine::plan::conditions::{Pred, mentioned};
use crate::engine::plan::reach::covers;
use crate::language::query::M;
use crate::storage::index::Index;
use crate::storage::spec::Kind;
use crate::storage::store::Data;
use std::sync::atomic::Ordering::Relaxed;

/// Looks for an index whose first fields have no condition but a later one has. Between the keys of one value of the first fields
/// and those of the next it can hop, which pays off when these fields have few values. They are counted here, as nothing
/// else tells how many there are. `best` is what would be read otherwise: all of an index, or None for all documents.
pub(super) fn skipping<'a>(d: &'a Data, w: &Want, all: &[M], ps: &[Pred], best: Option<&Cand>, may: &dyn Fn(&Index) -> bool) -> Option<Cand<'a>> {
    // What things take, where reading the next document of a scan takes 1: to find the keys of another value, and to get a
    // document by a key. Measured with 200,000 documents of 200 bytes.
    const HOP: usize = 64;
    const GET: usize = 4;
    // It has to be so many times better, as all of this is only an estimate, and counting may take so small a part of what it
    // could save, because it is in vain when there are many values.
    const BETTER: usize = 2;
    const PART: usize = 16;
    let rows = best.map_or(d.ids.count as usize, |b| b.i.tree.len);
    // in a small collection there is little to win, and with this setting a query without a proper index is to fail
    if rows < 1000 || best.is_none() && NO_SCAN.load(Relaxed) {
        return None;
    }
    let sorts = !w.sort.is_empty();
    // what an expression says of the first field narrows little, and would stand in the way
    let firm: Vec<M> = if all.iter().any(|m| matches!(m, M::Span(..))) { all.iter().filter(|m| !matches!(m, M::Span(..))).cloned().collect() } else { vec![] };
    let all = if firm.is_empty() { all } else { &firm[..] };
    // these are read in their own order, on which some rely, and capped ones may be followed at their end
    if best.is_none() && !sorts && (d.ids.up || d.clustered.is_some()) {
        return None;
    }
    let limit = w.limit.max(0) as usize;
    let stops = |sorted: bool| limit > 0 && (!sorts || sorted);
    // of all the work, what is done until there are enough of so many matches
    let part = |cost: usize, keys: usize, stops: bool| if stops && keys > limit { (cost as u128 * limit as u128 / keys as u128) as usize } else { cost };
    let scan_stops = stops(best.is_some_and(|b| b.sorted.is_some()));
    let mut hops = (rows / (PART * HOP)).min(1000);
    let mut found: Option<(usize, Cand)> = None;
    for i in d.ready().filter(|i| matches!(i.def.kind, Kind::Plain) && !i.cut && may(i)) {
        if !i.def.key.iter().skip(1).any(|(q, _)| mentioned(all, ps, &q.s)) {
            continue;
        }
        let Some(skip) = candidate(i, &i.def.key, None, 0, all, ps, w.sort).and_then(|c| c.fields.iter().position(Option::is_some)).filter(|n| *n > 0) else { continue };
        let Some(c) = candidate(i, &i.def.key, None, skip, all, ps, w.sort).filter(|c| !c.ranges.is_empty()) else { continue };
        let own_stops = stops(c.sorted.is_some());
        let get = if covers(i, w) { 1 } else { GET };
        // with more keys than this it isn't better, unless it alone can stop early
        let mut most = rows / (get * BETTER);
        if scan_stops {
            most = most.min(rows.saturating_mul(limit) / (HOP * BETTER) + limit);
        }
        let (mut keys, mut n, mut firsts) = (0, 0, 0);
        let (mut key, mut from) = (vec![], vec![]);
        let fits = loop {
            if !i.tree.read(i.tree.seek(&from), &mut key) {
                break true;
            }
            let Some(len) = i.first_fields(&key, skip).filter(|_| hops >= c.ranges.len()) else { break false };
            (hops, n, firsts) = (hops - c.ranges.len(), n + c.ranges.len(), firsts + 1);
            key.truncate(len);
            for (lo, hi) in &c.ranges {
                keys += i.tree.count(&[&key[..], lo].concat(), &[&key[..], hi].concat(), most - keys);
            }
            if keys >= most && (scan_stops || !own_stops) || scan_stops && n * HOP * PART / 2 > part(rows, keys, true) {
                break false;
            }
            from = after(&key);
            // when the first values have hardly any keys, there are too many of them
            const FIRST: usize = 16;
            let few = FIRST * PART * HOP / 4;
            if firsts == FIRST && rows > few && i.tree.count(&[], &from, few) < few {
                break false;
            }
        };
        let cost = part(n * HOP + keys * get, keys, own_stops);
        if fits && cost * BETTER <= part(rows, keys, scan_stops) && found.as_ref().is_none_or(|f| cost < f.0) {
            found = Some((cost, c));
        }
    }
    found.map(|f| f.1)
}

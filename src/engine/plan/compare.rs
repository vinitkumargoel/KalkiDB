//! What the candidates cost, and which of them costs least.
use crate::engine::plan::candidate::Cand;
use crate::engine::plan::choose::{FIRST, TRY, Task};
use crate::engine::plan::reach::{covers, met, on_keys};
use crate::engine::plan::size::{COUNT, count, legs, size, walk};
use std::cmp::Reverse;

/// A candidate with what it costs.
struct Weighed<'a> {
    cand: Cand<'a>,
    /// About how many keys it leads to.
    keys: usize,
    /// The smallest is best: first the cost, then what tells apart those that cost the same.
    rank: (usize, bool, usize, Reverse<usize>, usize),
}
impl Task<'_> {
    /// Will the first documents of each range do, see Cursor::sort_legs? Not counted on where another index has far fewer keys: it may
    /// be that hardly any of these ranges' documents are among those, and then all n of them are read.
    fn gives_firsts(&self, c: &Cand, n: usize, hits: usize, early: bool) -> bool {
        early && n / 4 <= hits && c.sorted.is_none() && c.bound > 0 && (1..=TRY).contains(&self.w.limit) && legs(c.i, &c.ranges, self.w.sort).is_some()
    }
    /// Which of at least two is best, and which to take instead once so many keys were looked at, see Plan::other. `shows`, `early`: see
    /// among().
    pub(super) fn compare<'a>(&self, c: Vec<Cand<'a>>, shows: bool, early: bool) -> (Option<Cand<'a>>, Option<(Cand<'a>, usize)>) {
        let (w, sorts) = (self.w, self.sorts);
        let limit = if w.limit > 0 { w.limit } else { FIRST };
        let keys = |c: &Cand| match (shows, c.bound == 0) {
            (true, true) => COUNT,
            (true, false) => count(c.i, &c.ranges, COUNT),
            (false, true) => c.i.tree.len,
            // later fields may let it pass over most of them, which only counts where all are read
            (false, false) if sorts && c.sorted.is_some() || w.limit > 0 && !sorts => size(c.i, &c.ranges),
            (false, false) => met(c, self.all, size(c.i, &c.ranges)),
        };
        let c: Vec<(usize, Cand)> = c.into_iter().map(|c| (keys(&c), c)).collect();
        // no more than this can match
        let hits = if shows { usize::MAX } else { c.iter().map(|c| c.0).min().unwrap_or(0) };
        let given = c.iter().any(|c| c.1.sorted.is_some());
        const FEW: usize = 8;
        let weigh = |(n, c): (usize, Cand<'a>)| {
            let unsorted = sorts && c.sorted.is_none();
            // all of an index counts as many keys even if it has few
            let least = |few: usize| if c.bound == 0 { few } else { 0 };
            let est = match () {
                // The more ranges have been read, the fewer of the next are looked at. But all that are equal to the last one
                // wanted are, so where an index gives the order it goes first.
                _ if !given && self.gives_firsts(&c, n, hits, early) => n.min(c.ranges.len() + 4 * w.limit as usize * (n / hits.max(1)).max(1)),
                _ if !sorts || unsorted => n.max(least(COUNT)),
                _ if w.limit > 0 => walk(n, hits, w.limit).max(least(w.limit.saturating_mul(4).clamp(8, COUNT as i64) as usize)),
                _ => n.min(COUNT).max(least(COUNT)), // gives its first documents at once, and they may be all that is read
            };
            let mut cost = est.saturating_mul(4).saturating_add(if unsorted { est } else { 0 });
            if w.fields.is_some_and(|f| f.is_empty()) && !unsorted && c.skip == 0 && c.ranges.len() <= FEW && c.ranges.iter().all(|(lo, hi)| c.i.tells(w.filter, lo, hi)) {
                cost /= 32; // they only have to be counted, and that goes by whole leaves
            } else if covers(c.i, w) {
                cost /= 2;
            } else if c.bound > 0 && on_keys(&c, self.all).is_some() {
                cost -= cost / 4; // some of the documents need not be read
            }
            Weighed { rank: (cost, unsorted, n, Reverse(c.bound), c.i.def.key.len()), keys: n, cand: c }
        };
        let mut c: Vec<Weighed> = c.into_iter().map(weigh).collect();
        c.sort_by(|a, b| a.rank.cmp(&b.rank));
        // the matches may all be near one end of the order, which only trying tells
        let least = |sorted: bool| c.iter().position(|c| c.cand.sorted.is_some() == sorted);
        if let (true, Some(a), Some(b)) = (early && w.limit <= TRY, least(true), least(false))
            && (w.limit > 0 || a < b)
            && c[b].keys as i64 / 2 >= limit
            && c[a].keys / 4 > c[b].keys
        {
            let keys = c[a].keys;
            let Weighed { cand: x, keys: n, .. } = c.swap_remove(b);
            // it takes at least twice as long to read a document and sort it as to pass one by on the way
            let way = walk(keys, hits, limit);
            let most = if self.gives_firsts(&x, n, hits, early) {
                n.min(way * 3 / 2)
            } else if way < n * 2 {
                (n * 2).max(way * 3 / 2)
            } else {
                n
            };
            let best = c.into_iter().filter(|c| c.cand.sorted.is_some()).min_by(|a, b| a.rank.cmp(&b.rank)).map(|c| c.cand);
            return (best, Some((x, most.max(64)))); // so few cost nothing
        }
        (c.into_iter().next().map(|c| c.cand), None)
    }
}

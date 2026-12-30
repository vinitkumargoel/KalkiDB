//! The search of a `$near`: ring after ring around its centre.
use crate::base::err::*;
use crate::engine::exec::query::Query;
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::Scan;
use crate::engine::plan::{self, Access};
use crate::language::geo::Near;
use crate::language::query::M;
use crate::storage::geokeys::Geo;
use crate::storage::index::Index;
use crate::storage::log::Log;
use crate::storage::spec::Kind;
use crate::storage::store::{Coll, Data};
use std::collections::HashSet;

/// The search of a $near: a circle around its centre that grows, of which each step reads only what is new. What lies
/// farther out than the circle, though in a cell that it touches, waits for a later step.
pub(super) struct Rings {
    near: Near,
    /// What else is asked of a document.
    rest: M,
    /// What the keys begin with before the place.
    before: Vec<Vec<u8>>,
    access: Access,
    /// The part of the index that is being read.
    scan: Option<Scan>,
    seen: Option<HashSet<u32>>,
    /// Ranges of keys that have been read, in order.
    read: Vec<crate::storage::index::bounds::Range>,
    /// Everything as near as this has been found; less than 0 at first.
    far: f64,
    /// How many the last ring had.
    gave: usize,
    wait: Vec<(f64, u32)>,
    /// The state of the collection all of this was found in, while there was only one.
    pub(super) ver: Option<Option<u64>>,
}
impl Rings {
    pub(super) fn new(q: &Query, before: Vec<Vec<u8>>, access: Access) -> Option<Box<Rings>> {
        let near = q.filter.near()?.clone();
        let mut rest = q.filter.without_near();
        rest.quick_first();
        Some(Box::new(Rings { near, rest, before, access, scan: None, seen: None, read: vec![], far: -1.0, gave: 0, wait: vec![], ver: None }))
    }
    /// The first circle: about as wide as the smallest cell around the centre with enough keys.
    fn first(&self, i: &Index, g: &Geo, want: i64) -> Option<f64> {
        let c = g.centre(&self.near)?;
        let (mut b, mut best) = (vec![], None::<f64>);
        for before in self.before.iter().take(20) {
            for back in [false, true] {
                let at = [&before[..], &c].concat();
                let mut p = if back { i.tree.seek_back(&at) } else { i.tree.seek(&at) };
                let mut n = 0;
                while i.tree.read(p, &mut b) && b.starts_with(before) && b.get(before.len()) == c.first() {
                    n += 1;
                    if n == want {
                        let far = g.apart(&self.near, &c, &b[before.len()..])?;
                        best = Some(best.map_or(far, |b| b.min(far)));
                        break;
                    }
                    p = if back { i.tree.prev(p) } else { i.tree.next(p) };
                }
            }
        }
        best
    }
    /// Begins the next ring.
    fn widen(&mut self, d: &Data, q: &Query) -> Res<()> {
        let Access::Index { name, .. } = &self.access else { return Ok(()) };
        let gone = || err(QUERY_PLAN_KILLED, "query plan killed :: index dropped");
        let Some(i) = d.ready().find(|i| i.def.name == *name) else { return gone() };
        let Kind::Geo(g) = &i.def.kind else { return gone() };
        let far = if self.far < 0.0 {
            let want = if q.limit > 0 { q.limit.saturating_add(q.skip).clamp(8, 200) } else { 50 };
            self.first(i, g, want).unwrap_or(f64::MAX).max(self.near.min * 1.1)
        } else {
            self.far * if self.gave == 0 { 4.0 } else { 2.0 }
        };
        self.far = far.min(self.near.max);
        if self.near.circle(self.far).is_none() {
            self.far = f64::INFINITY; // what `near.max` may be: a smaller number never ends
        }
        let mut all: Vec<crate::storage::index::bounds::Range> = vec![];
        for [lo, hi] in g.around(&self.near, self.far).unwrap_or_default() {
            all.extend(self.before.iter().map(|b| ([&b[..], &lo].concat(), plan::after(&[&b[..], &hi].concat()))));
        }
        all.sort();
        let fresh = without(&all, &self.read);
        self.read = merged(std::mem::take(&mut self.read), all);
        let mut access = self.access.clone();
        if let Access::Index { ranges, .. } = &mut access {
            *ranges = fresh;
        }
        let mut scan = Scan::new(access, q);
        if self.seen.is_some() {
            scan.seen = self.seen.take();
        }
        self.scan = Some(scan);
        Ok(())
    }
    /// Reads on. Gives the records of a ring, nearest first, once it has been read; None: there are no more rings.
    pub(super) fn more(&mut self, c: &Coll, d: &Data, log: &Log, q: &Query, run: &mut Run) -> Res<Option<Vec<u32>>> {
        if self.scan.is_none() {
            if self.far >= self.near.max {
                return Ok(None);
            }
            self.widen(d, q)?;
        }
        let Some(scan) = &mut self.scan else { return Ok(None) };
        self.ver = Some(self.ver.map_or(Some(d.ver), |v| v.filter(|v| *v == d.ver)));
        let (near, wait) = (&self.near, &mut self.wait);
        scan.step(c, d, log, &self.rest, run, &mut |rid, doc, _| {
            wait.extend(near.wanted(doc).map(|x| (x, rid)));
            Ok(true)
        })?;
        if !scan.done {
            return Ok(Some(vec![]));
        }
        self.seen = scan.seen.take();
        self.scan = None;
        let far = self.far;
        let mut ring: Vec<(f64, u32)> = self.wait.extract_if(.., |x| x.0 <= far).collect();
        ring.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        self.gave = ring.len();
        Ok(Some(ring.into_iter().map(|x| x.1).collect()))
    }
}
/// What of these sorted ranges is not in those.
fn without(a: &[crate::storage::index::bounds::Range], b: &[crate::storage::index::bounds::Range]) -> Vec<crate::storage::index::bounds::Range> {
    let mut o = vec![];
    for (lo, hi) in a {
        let mut lo = lo.clone();
        for (x, y) in b.iter().filter(|(x, y)| *y > lo && x < hi).collect::<Vec<_>>() {
            if *x > lo {
                o.push((lo, x.clone()));
            }
            lo = y.clone();
        }
        if lo < *hi {
            o.push((lo, hi.clone()));
        }
    }
    o
}
fn merged(mut a: Vec<crate::storage::index::bounds::Range>, b: Vec<crate::storage::index::bounds::Range>) -> Vec<crate::storage::index::bounds::Range> {
    a.extend(b);
    a.sort();
    let mut o: Vec<crate::storage::index::bounds::Range> = vec![];
    for r in a {
        match o.last_mut() {
            Some(l) if r.0 <= l.1 => l.1 = r.1.max(std::mem::take(&mut l.1)),
            _ => o.push(r),
        }
    }
    o
}

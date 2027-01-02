//! An $or whose branches each use an index.
use crate::base::err::*;
use crate::base::work;
use crate::engine::plan::candidate::{Cand, MAX_RANGES};
use crate::engine::plan::choose::{TRY, Task, choose, ready};
use crate::engine::plan::reach::WAYS;
use crate::engine::plan::size::{all_legs, reads, size, walk};
use crate::engine::plan::{Access, Choice, NO_SCAN, Other, Plan, Want};
use crate::language::expr::Ex;
use crate::language::query::M;
use crate::types::bson::*;
use std::sync::atomic::Ordering::Relaxed;

impl Task<'_> {
    /// The way through an $or that is better than `best`, the best single index: the shortest, if there are several. None: there is none,
    /// but one may be what to do if that index takes long, and then it is put in `other`. `most`: only one that reads fewer keys than
    /// this is wanted.
    pub(super) fn either(&self, best: Option<&Cand>, mut most: Option<usize>, early: bool, other: &mut Option<Other>) -> Res<Option<Choice>> {
        let (d, w, all, text, sorts) = (self.d, self.w, self.all, self.text, self.sorts);
        let mut found = None;
        let ors = all.iter().filter(|m| matches!(m, M::Or(_))).count();
        for m in all {
            let M::Or(v) = m else { continue };
            if text && !m.has_text() {
                continue;
            }
            if v.len() > 1000 || w.filter.weight() > 5000 {
                continue; // planning would cost more than it saves
            }
            let access = match self.branches(m, v)? {
                Some(Choice::Ready(p)) => p.access,
                Some(Choice::NeedById) => return Ok(Some(Choice::NeedById)),
                None => continue,
            };
            // where each branch gives the order, no more than the first ones of each are read
            let short = self.firsts(&access, best, early);
            // the order may be had for less than reading all that match; but expressions fail on some documents, so that those aren't to be looked at
            if let Some(b) = best.filter(|b| early && w.limit > 0 && b.sorted.is_some() && !w.filter.may_fail()) {
                let (n, keys) = (reads(d, &access), if b.bound > 0 { size(b.i, &b.ranges) } else { b.i.tree.len });
                let most = n / 4;
                if short.is_some_and(|s| s < walk(keys, n, w.limit)) {
                    return ready(access, false).map(Some);
                }
                if w.limit <= TRY && n as i64 / 4 > w.limit && keys / 4 > n {
                    if other.as_ref().is_none_or(|o| o.after > most) {
                        *other = Some(Other { access, after: most, lead: None });
                    }
                    break;
                }
                if keys / 4 <= n && walk(keys, n, w.limit) < n {
                    break;
                }
            }
            // alternatives out of an expression can overlap, or be met by most documents, each of which is then looked at several times
            if !text && self.hinted.is_none() && w.only.is_none() && d.ids.count > 1000 && w.filter.has_expr() && !NO_SCAN.load(Relaxed) {
                let most = d.ids.count as usize / if w.limit == 0 || sorts { 3 } else { 1 };
                if reads(d, &access) > most {
                    continue;
                }
            }
            if most.is_none() && ors == 1 {
                return ready(access, !sorts).map(Some);
            }
            let n = short.unwrap_or_else(|| reads(d, &access));
            if most.is_none_or(|most| n < most) {
                (most, found) = (Some(n), Some(access));
            }
        }
        found.map(|a| ready(a, !sorts)).transpose()
    }
    /// How many keys Cursor::sort_legs will look at, as gives_firsts() has it. None: it can't be used.
    fn firsts(&self, a: &Access, best: Option<&Cand>, early: bool) -> Option<usize> {
        let (d, w) = (self.d, self.w);
        let Access::Or(v) = a else { return None };
        if !early || !(1..=TRY).contains(&w.limit) {
            return None;
        }
        // of a branch that has another order all is read
        let few = |(a, back): (&Access, Option<bool>)| match a {
            Access::Index { ranges, .. } if back.is_some() => ranges.len(),
            a => reads(d, a),
        };
        let legs: usize = all_legs(d, v, w.sort).map(|b| v.iter().zip(b).map(few).sum())?;
        let n = reads(d, a);
        let hits = best.filter(|b| b.bound > 0).map_or(n, |b| size(b.i, &b.ranges).min(n));
        (n / 4 <= hits).then(|| n.min(legs + 4 * w.limit as usize * (n / hits.max(1)).max(1)))
    }
    /// A plan for each branch `v` of the $or `m`. None: one of them has no index.
    fn branches(&self, m: &M, v: &[M]) -> Res<Option<Choice>> {
        let (d, w, all, text) = (self.d, self.w, self.all, self.text);
        // where each may give the order, that counts when it chooses
        let sorts = self.sorts && !text && !self.near && (1..=TRY).contains(&w.limit);
        let mut subs = vec![];
        let size = |a: &Access| match a {
            Access::Index { ranges, .. } => ranges.len().min(MAX_RANGES), // more come from one list
            Access::Ids(v) => v.len(),
            _ => 0,
        };
        let rest = || all.iter().filter(|x| matches!(x, M::Or(_)) && !std::ptr::eq(*x, m)).cloned();
        for b in v {
            work::spend(1000)?;
            let had = subs.len();
            if subs.iter().map(size).sum::<usize>() > 4 * MAX_RANGES {
                return Ok(None);
            }
            // the other conditions narrow each branch too
            let mut f: Vec<M> = b.conjuncts().to_vec();
            // an expression may be long, and no index is chosen by it, only by what it implies: that it is there is enough
            let brief = |x: &M| if matches!(x, M::Expr(_)) && !text { M::Expr(Box::new(Ex::Const(V::bool(true)))) } else { x.clone() };
            f.extend(all.iter().filter(|x| !matches!(x, M::Or(_))).map(brief));
            let f = M::And(f).tidy();
            let plan = |sorts: bool| choose(d, &Want { filter: &f, sort: if sorts { w.sort } else { &[] }, limit: if sorts { w.limit } else { 0 }, hint: w.hint, fields: None, only: w.only, nulls: false, bounds: None, scored: w.scored, skips: false, must: text, leads: false, at: w.at });
            let mut choice = plan(sorts)?;
            if sorts {
                // not one that has to go through all of an index for it, or through far more than others
                let fits = matches!(&choice, Choice::Ready(p) if p.other.is_none() && match &p.access {
                    Access::Or(v) => all_legs(d, v, w.sort).is_some(),
                    a @ Access::Index { ranges, .. } => !ranges.iter().any(|r| r.0.is_empty()) && all_legs(d, std::slice::from_ref(a), w.sort).is_some(),
                    _ => false,
                });
                if !fits {
                    // all that it finds is read, and no more than the first ones of the others all the same
                    choice = plan(false)?;
                }
            }
            match choice {
                Choice::NeedById => return Ok(Some(Choice::NeedById)),
                Choice::Ready(p) if matches!(p.access, Access::Scan { .. }) => return Ok(None),
                // it finds nothing beside the other conditions
                Choice::Ready(p) if matches!(&p.access, Access::Ids(v) if v.is_empty()) || matches!(&p.access, Access::Index { ranges, .. } if ranges.is_empty()) => {}
                Choice::Ready(Plan { access: Access::Or(v), .. }) => subs.extend(v),
                Choice::Ready(Plan { access: Access::Text(mut s), .. }) => {
                    s.rest = M::And(std::iter::once(s.rest).chain(rest()).collect());
                    subs.push(Access::Text(s));
                }
                Choice::Ready(p) => subs.push(p.access),
            }
            // each of them has the whole filter's lists of values in it: for very many that would take a lot of memory
            subs.iter_mut().skip(had.max(WAYS)).for_each(|a| if let Access::Index { seek, .. } = a { *seek = None });
        }
        ready(Access::Or(subs), !self.sorts).map(Some)
    }
}

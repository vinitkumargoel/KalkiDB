//! Weighs the ways to answer a query against one another.
use crate::base::err::*;
use crate::base::work;
use crate::storage::index::bounds::{Iv, alone, bounds, worded};
use crate::engine::plan::candidate::{Cand, candidate, candidates};
use crate::engine::plan::conditions::{Pred, preds};
use crate::engine::plan::geo::not_natural;
use crate::engine::plan::hint::Hint;
use crate::engine::plan::hop::skipping;
use crate::engine::plan::reach::{between, covers, reach};
use crate::engine::plan::size::{LOOK, count, leads, size};
use crate::engine::plan::trim::trim;
use crate::engine::plan::wild::numbered;
use crate::engine::plan::{Access, Choice, NO_SCAN, Other, Plan, Want};
use crate::engine::search;
use crate::language::query::{Cmp, M, P};
use crate::storage::index::Index;
use crate::storage::spec::Kind;
use crate::storage::store::{Data, id_key};
use crate::types::bson::*;
use crate::types::collation;
use std::sync::atomic::Ordering::Relaxed;

/// The highest limit for which an index that gives the order is tried out: its first matches are held until there are enough.
pub const TRY: i64 = 1000;
/// How many documents to look for where there is no limit: those of a first batch.
pub const FIRST: i64 = 101;

const NO_NEAR: &str = "error enumerating plans for query: planner returned error :: caused by :: unable to find index for $geoNear query";

/// A query as the planner sees it.
pub(super) struct Task<'a> {
    pub(super) d: &'a Data,
    pub(super) w: &'a Want<'a>,
    /// The conditions that all have to be met.
    pub(super) all: &'a [M],
    /// There is a $text in the filter.
    pub(super) text: bool,
    /// There is a $near in it.
    pub(super) near: bool,
    pub(super) sorts: bool,
    /// The index that the hint names.
    pub(super) hinted: Option<String>,
}
pub fn choose(d: &Data, w: &Want) -> Res<Choice> {
    if w.filter.near().is_some() {
        not_natural(w)?;
    }
    let c = pick(d, w)?;
    work::check()?;
    // a clustered collection is read along its _ids
    if d.clustered.is_some()
        && let Choice::Ready(Plan { access: Access::Scan { back }, sorted, .. }) = c
    {
        if !d.by_id.as_ref().is_some_and(|i| i.done()) {
            return Ok(Choice::NeedById);
        }
        let access = Access::Index { name: "_id_".into(), ranges: vec![(vec![], vec![255; 8])], skip: 0, back, dedup: false, covered: false, on_key: None, seek: None, key_doc: id_key() };
        return Ok(Choice::Ready(Plan::new(access, sorted)));
    }
    Ok(c)
}
pub(super) fn ready(access: Access, sorted: bool) -> Res<Choice> {
    Ok(Choice::Ready(Plan::new(access, sorted)))
}
/// A plan that uses this index and finds nothing.
fn nothing(i: &Index, key_doc: Option<Vec<u8>>) -> Res<Choice> {
    ready(Access::Index { name: i.def.name.clone(), ranges: vec![], skip: 0, back: false, dedup: false, covered: false, on_key: None, seek: None, key_doc: key_doc.unwrap_or_else(|| i.def.key_doc.clone()) }, true)
}
/// First the ways that the filter, hint or sort leaves no choice of, then all that indexes offer, and of these the one that costs least.
fn pick(d: &Data, w: &Want) -> Res<Choice> {
    let all = w.filter.conjuncts();
    let mut t = Task { d, w, all, text: w.filter.has_text(), near: w.filter.near().is_some(), sorts: !w.sort.is_empty(), hinted: None };
    let natural = w.sort.first().filter(|s| s.0.s == "$natural").map(|s| s.1);
    let never = all.iter().any(|m| matches!(m, M::False));
    if t.text && !never && let Some(c) = t.by_text(natural.is_some())? {
        return Ok(c);
    }
    if (matches!(w.filter, M::False) || never) && w.hint.is_none() {
        return ready(Access::Ids(vec![]), true);
    }
    if let Some(back) = w.only.and_then(|o| o.iter().filter(|v| v.t == DOC).find_map(|v| get(&v.b, b"$natural"))) {
        return ready(Access::Scan { back: back.as_i64().is_some_and(|n| n < 0) }, !t.sorts);
    }
    if let Some(h) = w.hint.filter(|_| w.only.is_none()) {
        match t.find_hint(h, natural)? {
            Hint::Index(name) => t.hinted = Some(name),
            Hint::Scan { back } => return ready(Access::Scan { back }, !t.sorts || natural.is_some()),
        }
    }
    if let Some(b) = w.bounds {
        return between(d, w, t.hinted.as_deref(), b);
    }
    if let Some(back) = natural {
        return ready(Access::Scan { back }, true);
    }
    let mut ps = vec![];
    preds(all, &mut ps);
    if let Some(c) = t.by_ids(&ps)? {
        return Ok(c);
    }
    if t.lacks_by_id(&ps) {
        return Ok(Choice::NeedById);
    }
    if ps.iter().any(|p| p.path.ends_with('.')) && d.ready().any(|i| matches!(i.def.kind, Kind::Wild(_)) && !i.def.hidden) {
        return err(40353, "FieldPath must not end with a '.'.");
    }
    let wild = d.ready().find_map(|i| match &i.def.kind {
        Kind::Wild(w) if t.hinted.as_ref() == Some(&i.def.name) => Some((i, &**w)),
        _ => None,
    });
    // what a $nin of several values implies MongoDB doesn't use a wildcard index for either
    let mut told: Vec<M> = vec![];
    if let Some((i, _)) = wild {
        only_wild(&mut ps);
        told = all.iter().filter(|m| !matches!(m, M::Not(m) if matches!(alone(m), Some((_, P::In(v, r))) if v.len() + r.len() > 1))).cloned().collect();
        if all.iter().any(|m| matches!(m, M::False)) {
            return nothing(i, None);
        }
    }
    let mut c: Vec<Cand> = d.ready().chain(d.by_id.as_deref().filter(|i| i.done())).filter(|i| t.may_use(i)).flat_map(|i| candidates(i, if wild.is_some() { &told } else { all }, &ps, w.sort)).collect();
    if let Some(x) = c.iter().find(|c| c.ranges.is_empty()) {
        // (but there has to be an index for a $near all the same)
        if let Some(near) = w.filter.near().filter(|n| !n.free) && !d.ready().any(|i| matches!(i.def.kind, Kind::Geo(_)) && i.def.key.iter().any(|(p, _)| *p == near.path)) {
            return err(NO_QUERY_EXECUTION_PLANS, NO_NEAR);
        }
        return nothing(x.i, x.key_doc.clone());
    }
    t.drop_broad(&mut c);
    if let (Some((i, x)), true) = (wild, c.is_empty()) {
        c.extend(numbered(i, x, &told, &ps));
    }
    let either = wild.is_some() && c.is_empty() && all.iter().any(|m| matches!(m, M::Or(_)));
    t.drop_idle(&mut c, wild.is_some(), either)?;
    if t.near {
        t.only_near(&mut c)?;
        if c.is_empty() {
            return ready(Access::Scan { back: false }, false);
        }
    }
    if let Some(wider) = t.in_order(&c, &ps) {
        c = wider;
    }
    t.among(c, &ps, either)
}
/// Takes out the conditions that MongoDB does not use a wildcard index for, so that it refuses the hint.
fn only_wild(ps: &mut Vec<Pred>) {
    let whole = |v: &V| matches!(v.t, DOC | ARRAY) && !is_empty(&v.b);
    ps.retain(|p| !match p.p {
        P::Cmp(Cmp::Gt | Cmp::Gte | Cmp::Lt, v) if v.t == DOC => true,
        P::Cmp(_, v) => whole(v),
        P::In(v, _) => v.iter().any(whole),
        P::Size(_) | P::Bits(..) => true,
        _ => false,
    });
}
impl<'a> Task<'a> {
    /// The plan for a $text that is not in an $or. None: it is in one.
    fn by_text(&self, natural: bool) -> Res<Option<Choice>> {
        let (d, w, all) = (self.d, self.w, self.all);
        if natural {
            return bad("text expression not allowed with $natural sort order");
        }
        if w.hint.is_some() {
            return bad("text and hint not allowed in same query");
        }
        if let Some(M::Text(f)) = all.iter().find(|m| matches!(m, M::Text(_))) {
            return match search::plan(d, f, all, w.scored) {
                Some(s) => ready(Access::Text(Box::new(s)), !self.sorts).map(Some),
                None => err(NO_QUERY_EXECUTION_PLANS, "error enumerating plans for query: planner returned error :: caused by :: failed to use text index to satisfy $text query (if text index is compound, are equality predicates given for all prefix fields?)"),
            };
        }
        Ok(None)
    }
    /// Straight to the documents, where the filter says which _ids they have.
    fn by_ids(&self, ps: &[Pred]) -> Res<Option<Choice>> {
        let (d, w) = (self.d, self.w);
        let free = self.hinted.as_deref().is_none_or(|h| h == "_id_") && !self.text && !self.near && (w.only.is_none() || self.all.len() == 1 || self.allowed("_id_", &id_key()));
        if !free || d.loose {
            return Ok(None);
        }
        let same = collation::same(d.rule, collation::current());
        let ids = ps.iter().filter(|p| p.path == "_id" && p.elem.is_none()).find_map(|p| match p.p {
            P::Cmp(Cmp::Eq, v) if v.t != REGEX && v.t != ARRAY && (same || !worded(v)) => Some(vec![v.clone()]),
            P::In(v, r) if r.is_empty() && !v.iter().any(|v| v.t == ARRAY || v.t == REGEX || !same && worded(v)) => Some(v.clone()),
            _ => None,
        });
        let Some(mut v) = ids else { return Ok(None) };
        // each once, and in _id order, which a sort may want
        v.sort_by(|a, b| a.el().cmp(&b.el()));
        v.dedup_by(|a, b| a.el().same(&b.el()));
        let mut sorted = w.sort.is_empty() || v.len() <= 1;
        if let Some((p, desc)) = w.sort.first()
            && p.s == "_id"
        {
            sorted = true;
            if *desc {
                v.reverse();
            }
        }
        ready(Access::Ids(v), sorted).map(Some)
    }
    /// Does _id order or a range of _ids call for the index on _id, which is only built on first need, and is it not there yet?
    fn lacks_by_id(&self, ps: &[Pred]) -> bool {
        let (d, w, hinted) = (self.d, self.w, &self.hinted);
        let wanted = hinted.as_deref() == Some("_id_") || ps.iter().any(|p| p.path == "_id" && bounds(p.p, d.rule).is_some()) || w.sort.first().is_some_and(|s| s.0.s == "_id");
        wanted && self.allowed("_id_", &id_key()) && !work::crowded() && !d.by_id.as_ref().is_some_and(|i| i.done()) && (d.ids.count > 200 || hinted.is_some())
    }
    /// Takes out those that lead to so many documents that reading the collection is faster.
    fn drop_broad(&self, c: &mut Vec<Cand>) {
        let (d, w, hinted, sorts) = (self.d, self.w, &self.hinted, self.sorts);
        if w.must {
            return;
        }
        if hinted.is_none() && c.iter().any(|c| c.loose) {
            // reading most of an index and then the documents takes longer than reading just those, unless there are few
            const FEW: usize = 1100;
            const PART: usize = 10;
            // and beside an index that a value or a range speaks for, it has to have far fewer keys than that one
            let firm = c.iter().filter(|c| !c.loose && c.bound > 0).map(|c| size(c.i, &c.ranges)).min();
            let max = if w.limit > 0 && !sorts { (w.limit as usize).saturating_mul(8).clamp(8, FEW) } else { FEW };
            // the scan stops early where there is a limit, but so does the index, and after fewer documents
            let worth = |c: &Cand| firm.map_or_else(|| d.ids.count <= 100 || count(c.i, &c.ranges, max) < max || size(c.i, &c.ranges) < d.ids.count as usize / PART, |n| count(c.i, &c.ranges, n.div_ceil(2).max(1)) < n.div_ceil(2));
            c.retain(|c| !c.loose || sorts && c.sorted.is_some() || w.fields.is_some() && covers(c.i, w) || worth(c));
        }
        if hinted.is_none() && w.only.is_none() && (w.limit == 0 || sorts) && d.ids.count > 1000 && w.filter.has_expr() && !NO_SCAN.load(Relaxed) {
            // null and lists that an expression implies are often met by most documents (deletedAt: null), which a scan gives in half the time
            const PART: usize = 3;
            // (but what is asked of later fields may leave few documents to look at)
            let broad = |c: &Cand| c.bound == 1 && c.fields.iter().skip(1).all(Option::is_none) && matches!(c.fields.first(), Some(Some(v)) if v.iter().all(Iv::is_point) && !matches!(&v[..], [x] if x.lo.0 != [5]));
            c.retain(|c| !broad(c) || sorts && (c.sorted.is_some() || w.limit > 0 && c.lead.is_some()) || size(c.i, &c.ranges) < d.ids.count as usize / PART);
        }
    }
    /// Takes out those that spare nothing. `either`: an $or may still use the hinted wildcard index.
    fn drop_idle(&self, c: &mut Vec<Cand<'a>>, wild: bool, either: bool) -> Res<()> {
        let (d, w, hinted, sorts) = (self.d, self.w, &self.hinted, self.sorts);
        if hinted.is_none() || either {
            c.retain(|c| c.bound > 0 || c.near.is_some() || sorts && c.sorted.is_some() || w.fields.is_some() && covers(c.i, w) || w.leads && leads(d, c, w));
        } else if c.is_empty() && d.ready().any(|i| Some(&i.def.name) == hinted.as_ref() && !matches!(i.def.kind, Kind::Plain | Kind::Hashed | Kind::Text(_) | Kind::Geo(_))) {
            let why = if wild { "$hint: refusing to build whole-index solution, because it's a wildcard index" } else { "No query solutions" };
            return err(NO_QUERY_EXECUTION_PLANS, format!("error enumerating plans for query: planner returned error :: caused by :: {why}"));
        } else if c.is_empty() {
            // the hinted index exists but may leave rows out: read all of it, as MongoDB does
            if let Some(i) = d.ready().find(|i| Some(&i.def.name) == hinted.as_ref()) {
                c.push(Cand { i, key_doc: None, dedup: true, ranges: vec![(vec![], vec![255; 8])], bound: 0, sorted: None, lead: None, fields: vec![], near: None, loose: false, skip: 0 });
            }
        }
        Ok(())
    }
    /// Leaves those that can answer the $near. None are left where the collection may be read for it.
    fn only_near(&self, c: &mut Vec<Cand>) -> Res<()> {
        c.retain(|c| c.near.is_some());
        let Some(n) = self.w.filter.near() else { return Ok(()) };
        match c.first().map(|c| &c.i.def.kind) {
            Some(Kind::Geo(g)) => g.holds(n),
            None if !n.free => err(NO_QUERY_EXECUTION_PLANS, NO_NEAR),
            _ => Ok(()),
        }
    }
    /// Candidates that give the order, where reading more keys for that costs less than sorting.
    fn in_order(&self, c: &[Cand<'a>], ps: &[Pred]) -> Option<Vec<Cand<'a>>> {
        let (w, all) = (self.w, self.all);
        // an index on arrays gives the order only when all of it is read, which may still be less than sorting what matches
        if !(self.sorts && w.limit > 0 && !self.near && c.iter().any(|c| c.i.multikey) && c.iter().all(|c| c.sorted.is_none() && c.bound > 0)) {
            return None;
        }
        let hits = c.iter().map(|c| count(c.i, &c.ranges, LOOK)).min().unwrap_or(0) as f64;
        let more: Vec<Cand> = c
            .iter()
            .filter(|c| c.i.multikey && matches!(c.i.def.kind, Kind::Plain))
            .filter_map(|c| {
                let sort_on = |p: &Pred| w.sort.iter().any(|(q, _)| q.s == p.path);
                let less: Vec<Pred> = ps.iter().filter(|p| !sort_on(p)).cloned().collect();
                let wide = candidate(c.i, &c.i.def.key, None, 0, all, &less, w.sort).filter(|x| x.sorted.is_some())?;
                let keys = if wide.bound == 0 { c.i.tree.len } else { count(c.i, &wide.ranges, LOOK) };
                (keys as f64 * w.limit as f64 / hits < hits / 2.0).then_some(wide)
            })
            .collect();
        Some(more).filter(|m| !m.is_empty())
    }
    /// The plan that costs least, with one of the candidates, an $or or neither.
    fn among(&self, mut c: Vec<Cand<'a>>, ps: &[Pred], either: bool) -> Res<Choice> {
        let (w, all, sorts) = (self.w, self.all, self.sorts);
        let rivals = self.hinted.is_none() && c.len() > 1;
        // where null stands for what is missing, the plan shows in the answer, and is left as it was
        let shows = w.nulls && c.iter().any(|c| covers(c.i, w) && (0..c.i.def.key.len()).any(|n| c.i.readable(n, true).is_none_or(|r| r.1)));
        // may less than all that matches be read for the first ones in order?
        let early = sorts && !self.near && !shows;
        let (best, other) = match c.len() {
            _ if self.text => (None, None),
            _ if self.near => (c.into_iter().max_by_key(|c| c.bound), None),
            0 | 1 => (c.pop(), None),
            _ => self.compare(c, shows, early),
        };
        let mut other = other.map(|(c, n)| {
            let lead = c.lead;
            Other { access: reach(c, w, all), after: n, lead }
        });
        // An $or whose branches can each use an index is one more way, which has to be far shorter than one that leads to some of
        // the keys of an index. (One that a range out of an expression speaks for may well lead to nearly all.)
        let most = best.as_ref().filter(|b| b.bound > 0 && all.iter().any(|m| matches!(m, M::Or(_)))).map(|b| match size(b.i, &b.ranges) {
            n if b.loose && (!sorts || b.sorted.is_none()) && all.iter().any(|m| matches!(m, M::Span(..))) => n,
            n if covers(b.i, w) => n / 4,
            n => n / 2,
        });
        // to plan the branches takes about as long as to look at so many documents
        const FEW: usize = 50;
        let worth = most.is_none_or(|n| n > FEW) && !((shows || self.near) && most.is_some());
        if (worth && self.hinted.is_none() || either)
            && let Some(c) = self.either(best.as_ref(), most, early, &mut other)?
        {
            return Ok(c);
        }
        if self.text {
            return err(NO_QUERY_EXECUTION_PLANS, "error processing query: planner returned error :: caused by :: Failed to produce a solution for TEXT under OR - other non-TEXT clauses under OR have to be indexed as well.");
        }
        self.finish(ps, best, other, rivals)
    }
    /// The plan for the best candidate, or for reading the collection if there is none and no index can be read by skipping either.
    fn finish(&self, ps: &[Pred], best: Option<Cand<'a>>, other: Option<Other>, rivals: bool) -> Res<Choice> {
        let (d, w, all, sorts, near) = (self.d, self.w, self.all, self.sorts, self.near);
        // (a range out of an expression that leaves most of an index counts for nothing here)
        let vain = |b: &Cand| b.loose && self.hinted.is_none() && all.iter().any(|m| matches!(m, M::Span(..))) && size(b.i, &b.ranges) > b.i.tree.len / 2;
        let free = best.as_ref().is_none_or(|b| b.bound == 0 || vain(b)) && other.is_none();
        let hopping = if w.skips && !near && free { skipping(d, w, all, ps, best.as_ref(), &|i| self.may_use(i)) } else { None };
        let Some(mut b) = hopping.or(best) else { return ready(Access::Scan { back: false }, !sorts) };
        let mut trimmed = false;
        if sorts
            && !near
            && !w.filter.has_expr()
            && w.filter.weight() <= 1000
            && (b.sorted.is_some() || b.lead.is_some())
            && let Some((_, _, ranges)) = trim(&b, all)
        {
            (b.ranges, trimmed) = (ranges, b.bound == 0);
        }
        let sorted = !sorts || b.sorted.is_some();
        let near = b.near.clone().filter(|_| near && !sorts);
        let lead = b.lead;
        Ok(Choice::Ready(Plan { access: reach(b, w, all), sorted, near, rivals, lead, other: other.map(Box::new), trimmed }))
    }
}

//! Weighs the ways to answer a query against one another.
use crate::base::err::*;
use crate::base::work;
use crate::engine::plan::bounds::{Iv, alone, bounds, worded};
use crate::engine::plan::candidate::{Cand, MAX_RANGES, candidate, candidates};
use crate::engine::plan::conditions::{Pred, preds};
use crate::engine::plan::geo::not_natural;
use crate::engine::plan::hop::skipping;
use crate::engine::plan::reach::{WAYS, between, covers, reach};
use crate::engine::plan::size::{COUNT, LOOK, count, leads, legs, reads, size, walk};
use crate::engine::plan::trim::trim;
use crate::engine::plan::wild::numbered;
use crate::engine::plan::{Access, Choice, NO_SCAN, Plan, Want};
use crate::engine::search;
use crate::language::expr::Ex;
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

/// Do the indexes an administrator allows include this one?
fn allows(list: &[V], name: &str, key: &[u8]) -> bool {
    list.iter().any(|v| v.el().as_str() == Some(name) || v.t == DOC && v.el().same(&El { t: DOC, key: b"", v: key }))
}
pub fn choose(d: &Data, w: &Want) -> Res<Choice> {
    if w.filter.near().is_some() {
        not_natural(w)?;
    }
    let c = pick(d, w)?;
    crate::base::work::check()?;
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
fn pick(d: &Data, w: &Want) -> Res<Choice> {
    let ready = |access, sorted| Ok(Choice::Ready(Plan::new(access, sorted)));
    let all = w.filter.conjuncts();
    let natural = w.sort.first().filter(|s| s.0.s == "$natural").map(|s| s.1);
    let text = w.filter.has_text();
    if text {
        if natural.is_some() {
            return bad("text expression not allowed with $natural sort order");
        }
        if w.hint.is_some() {
            return bad("text and hint not allowed in same query");
        }
        if let Some(M::Text(f)) = all.iter().find(|m| matches!(m, M::Text(_))) {
            return match search::plan(d, f, all, w.scored) {
                Some(s) => ready(Access::Text(Box::new(s)), w.sort.is_empty()),
                None => err(NO_QUERY_EXECUTION_PLANS, "error enumerating plans for query: planner returned error :: caused by :: failed to use text index to satisfy $text query (if text index is compound, are equality predicates given for all prefix fields?)"),
            };
        }
    }
    if matches!(w.filter, M::False) && w.hint.is_none() {
        return ready(Access::Ids(vec![]), true);
    }
    let mut ps = vec![];
    preds(all, &mut ps);
    let by_id = |ps: &[Pred]| -> Option<Access> {
        let same = collation::same(d.rule, collation::current());
        ps.iter().filter(|p| p.path == "_id" && p.elem.is_none() && !d.loose).find_map(|p| match p.p {
            P::Cmp(Cmp::Eq, v) if v.t != REGEX && v.t != ARRAY && (same || !worded(v)) => Some(Access::Ids(vec![v.clone()])),
            P::In(v, r) if r.is_empty() && !v.iter().any(|v| v.t == ARRAY || v.t == REGEX || !same && worded(v)) => Some(Access::Ids(v.clone())),
            _ => None,
        })
    };
    let mut hinted = None;
    let may = |name: &str, key: &[u8]| w.only.is_none_or(|o| allows(o, name, key));
    if let Some(back) = w.only.and_then(|o| o.iter().filter(|v| v.t == DOC).find_map(|v| get(&v.b, b"$natural"))) {
        return ready(Access::Scan { back: back.as_i64().is_some_and(|n| n < 0) }, w.sort.is_empty());
    }
    if let Some(h) = w.hint.filter(|_| w.only.is_none()) {
        if w.bounds.is_some() && h.t == DOC && get(h.v, b"$natural").is_some() {
            return err(NO_QUERY_EXECUTION_PLANS, "error enumerating plans for query: planner returned error :: caused by :: min and max are incompatible with $natural");
        }
        let named = |i: &&Index| !i.def.hidden && El { t: DOC, key: b"", v: &i.def.key_doc }.same(h);
        if h.t == DOC
            && let (Some(a), Some(b)) = (d.ready().find(named), d.ready().filter(named).nth(1))
        {
            let show = |i: &Index| format!("kp: {}{} name: '({}, )' io: {}", crate::storage::spec::shown(&i.def.key_doc), if i.def.sparse { " sparse" } else { "" }, i.def.name, crate::storage::spec::shown(&i.def.to_doc()));
            return err(INDEX_NOT_FOUND, format!("error enumerating plans for query: planner returned error :: caused by :: Hint matched multiple indexes, must hint by index name. Matched: {} and {}", show(a), show(b)));
        }
        let found = match (h.t, h.as_str()) {
            (DOC, _) if get(h.v, b"$natural").is_some() => return ready(Access::Scan { back: natural.unwrap_or(opt_int(h.v, "$natural", 1) < 0) }, w.sort.is_empty() || natural.is_some()),
            (DOC, _) if !d.loose && El::same(h, &El { t: DOC, key: b"", v: &id_key() }) => "_id_".to_string(),
            (_, Some(s)) if d.clustered.is_some() => (if d.clustered.as_deref() == Some(s) {
                "_id_"
            } else if d.ready().any(|i| i.def.name == s && !i.def.hidden) {
                s
            } else {
                ""
            })
            .to_string(),
            (DOC, _) => d.ready().find(|i| El { t: DOC, key: b"", v: &i.def.key_doc }.same(h) && !i.def.hidden).map_or(String::new(), |i| i.def.name.clone()),
            (_, Some(s)) if s == "_id_" && !d.loose || d.ready().any(|i| i.def.name == s && !i.def.hidden) => s.to_string(),
            _ => String::new(),
        };
        if found.is_empty() {
            return bad("error processing query: planner returned error :: caused by :: hint provided does not correspond to an existing index");
        }
        hinted = Some(found);
    }
    if let Some(b) = w.bounds {
        return between(d, w, hinted.as_deref(), b);
    }
    if let Some(back) = natural {
        return ready(Access::Scan { back }, true);
    }
    if hinted.as_deref().is_none_or(|h| h == "_id_")
        && !text
        && w.filter.near().is_none()
        && (w.only.is_none() || all.len() == 1 || may("_id_", &crate::storage::store::id_key()))
        && let Some(Access::Ids(mut v)) = by_id(&ps)
    {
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
        return ready(Access::Ids(v), sorted);
    }
    // _id order or ranges use an index built on first need
    let wants_id = hinted.as_deref() == Some("_id_") || ps.iter().any(|p| p.path == "_id" && bounds(p.p, d.rule).is_some()) || w.sort.first().is_some_and(|s| s.0.s == "_id");
    if wants_id && (w.only.is_none() || may("_id_", &crate::storage::store::id_key())) && !crate::base::work::crowded() && !d.by_id.as_ref().is_some_and(|i| i.done()) && (d.ids.count > 200 || hinted.is_some()) {
        return Ok(Choice::NeedById);
    }
    let wild = d.ready().find_map(|i| match &i.def.kind {
        Kind::Wild(w) if hinted.as_ref() == Some(&i.def.name) => Some((i, &**w)),
        _ => None,
    });
    if ps.iter().any(|p| p.path.ends_with('.')) && d.ready().any(|i| matches!(i.def.kind, Kind::Wild(_)) && !i.def.hidden) {
        return err(40353, "FieldPath must not end with a '.'.");
    }
    if wild.is_some() {
        // MongoDB does not use the index for these, and so refuses the hint
        let whole = |v: &V| matches!(v.t, DOC | ARRAY) && !is_empty(&v.b);
        ps.retain(|p| !match p.p {
            P::Cmp(Cmp::Gt | Cmp::Gte | Cmp::Lt, v) if v.t == DOC => true,
            P::Cmp(_, v) => whole(v),
            P::In(v, _) => v.iter().any(whole),
            P::Size(_) | P::Bits(..) => true,
            _ => false,
        });
        // what is not null is there
        let null = |p: &P| matches!(p, P::Cmp(Cmp::Eq, v) if v.t == NULL) || matches!(p, P::In(v, r) if r.is_empty() && v.len() == 1 && v[0].t == NULL);
        ps.extend(all.iter().filter_map(|m| match m {
            M::Not(m) => alone(m).filter(|(_, p)| null(p)).map(|(p, _)| Pred { path: p.s.clone(), p: &P::Exists, elem: None }),
            _ => None,
        }));
        if let (true, Some((i, _))) = (all.iter().any(|m| matches!(m, M::False)), wild) {
            return ready(Access::Index { name: i.def.name.clone(), ranges: vec![], skip: 0, back: false, dedup: false, covered: false, on_key: None, seek: None, key_doc: i.def.key_doc.clone() }, true);
        }
    }
    let mut c: Vec<Cand> = d.ready().chain(d.by_id.as_deref().filter(|i| i.done())).filter(|i| hinted.as_ref().map_or(!i.def.hidden, |h| *h == i.def.name) && may(&i.def.name, &i.def.key_doc)).flat_map(|i| candidates(i, all, &ps, w.sort)).collect();
    if let Some(x) = c.iter().find(|c| c.ranges.is_empty()) {
        return ready(Access::Index { name: x.i.def.name.clone(), ranges: vec![], skip: 0, back: false, dedup: false, covered: false, on_key: None, seek: None, key_doc: x.key_doc.clone().unwrap_or_else(|| x.i.def.key_doc.clone()) }, true);
    }
    let sorts = !w.sort.is_empty();
    if hinted.is_none() && c.iter().any(|c| c.loose) {
        // reading most of an index and then the documents takes longer than reading just those, unless there are few
        const FEW: usize = 1100;
        const PART: usize = 10;
        let firm = c.iter().any(|c| !c.loose && c.bound > 0);
        let max = if w.limit > 0 && !sorts { (w.limit as usize).saturating_mul(8).clamp(8, FEW) } else { FEW };
        // the scan stops early where there is a limit, but so does the index, and after fewer documents
        let worth = |c: &Cand| !firm && (d.ids.count <= 100 || count(c.i, &c.ranges, max) < max || size(c.i, &c.ranges) < d.ids.count as usize / PART);
        c.retain(|c| !c.loose || sorts && c.sorted.is_some() || w.fields.is_some() && covers(c.i, w) || worth(c));
    }
    if hinted.is_none() && w.only.is_none() && (w.limit == 0 || sorts) && d.ids.count > 1000 && w.filter.has_expr() && !NO_SCAN.load(Relaxed) {
        // null and lists that an expression implies are often met by most documents (deletedAt: null), which a scan gives in half the time
        const PART: usize = 3;
        // (but what is asked of later fields may leave few documents to look at)
        let broad = |c: &Cand| c.bound == 1 && c.fields.iter().skip(1).all(Option::is_none) && matches!(c.fields.first(), Some(Some(v)) if v.iter().all(Iv::is_point) && !matches!(&v[..], [x] if x.lo.0 != [5]));
        c.retain(|c| !broad(c) || sorts && (c.sorted.is_some() || w.limit > 0 && c.lead.is_some()) || size(c.i, &c.ranges) < d.ids.count as usize / PART);
    }
    if let (Some((i, x)), true) = (wild, c.is_empty()) {
        c.extend(numbered(i, x, &ps));
    }
    let either = wild.is_some() && c.is_empty() && all.iter().any(|m| matches!(m, M::Or(_)));
    if hinted.is_none() || either {
        c.retain(|c| c.bound > 0 || c.near.is_some() || sorts && c.sorted.is_some() || w.fields.is_some() && covers(c.i, w) || w.leads && leads(d, c, w));
    } else if c.is_empty() && d.ready().any(|i| Some(&i.def.name) == hinted.as_ref() && !matches!(i.def.kind, Kind::Plain | Kind::Hashed | Kind::Text(_) | Kind::Geo(_))) {
        let why = if wild.is_some() { "$hint: refusing to build whole-index solution, because it's a wildcard index" } else { "No query solutions" };
        return err(NO_QUERY_EXECUTION_PLANS, format!("error enumerating plans for query: planner returned error :: caused by :: {why}"));
    } else if c.is_empty() {
        // the hinted index exists but may leave rows out: read all of it, as MongoDB does
        if let Some(i) = d.ready().find(|i| Some(&i.def.name) == hinted.as_ref()) {
            c.push(Cand { i, key_doc: None, dedup: true, ranges: vec![(vec![], vec![255; 8])], bound: 0, sorted: None, lead: None, fields: vec![], near: None, loose: false, skip: 0 });
        }
    }
    let near = w.filter.near().is_some();
    if near {
        c.retain(|c| c.near.is_some());
        if c.is_empty() && w.filter.near().is_some_and(|n| n.free) {
            return ready(Access::Scan { back: false }, false);
        }
        if c.is_empty() {
            return err(NO_QUERY_EXECUTION_PLANS, "error enumerating plans for query: planner returned error :: caused by :: unable to find index for $geoNear query");
        }
        if let Some(n) = w.filter.near()
            && let Kind::Geo(g) = &c[0].i.def.kind
        {
            g.holds(n)?;
        }
    }
    // An index on arrays gives the order only when all of it is read, which may still be less than sorting what matches.
    if sorts && w.limit > 0 && !near && c.iter().any(|c| c.i.multikey) && c.iter().all(|c| c.sorted.is_none() && c.bound > 0) {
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
        if !more.is_empty() {
            c = more;
        }
    }
    let rivals = hinted.is_none() && c.len() > 1;
    // where null stands for what is missing, the plan shows in the answer, and is left as it was
    let shows = w.nulls && c.iter().any(|c| covers(c.i, w) && (0..c.i.def.key.len()).any(|n| c.i.readable(n, true).is_none_or(|r| r.1)));
    let early = sorts && !near && !shows;
    let limit = if w.limit > 0 { w.limit } else { FIRST };
    let mut other: Option<(Cand, usize)> = None;
    // Will the first documents of each range do, see Cursor::sort_legs? Not counted on where another index has far fewer keys: it may be
    // that hardly any of these ranges' documents are among those, and then all n of them are read.
    let firsts = |c: &Cand, n: usize, hits: usize| early && n / 4 <= hits && c.sorted.is_none() && c.bound > 0 && (1..=TRY).contains(&w.limit) && legs(c.i, &c.ranges, w.sort).is_some();
    let best = match c.len() {
        _ if text => None,
        _ if near => c.into_iter().max_by_key(|c| c.bound),
        0 => None,
        1 => c.pop(),
        _ => {
            let keys = |c: &Cand| match (shows, c.bound == 0) {
                (true, true) => COUNT,
                (true, false) => count(c.i, &c.ranges, COUNT),
                (false, true) => c.i.tree.len,
                (false, false) => size(c.i, &c.ranges),
            };
            let c: Vec<(usize, Cand)> = c.into_iter().map(|c| (keys(&c), c)).collect();
            let hits = if shows { usize::MAX } else { c.iter().map(|c| c.0).min().unwrap_or(0) };
            let given = c.iter().any(|c| c.1.sorted.is_some());
            let mut c: Vec<_> = c
                .into_iter()
                .map(|(n, c)| {
                    let unsorted = sorts && c.sorted.is_none();
                    // all of an index counts as many keys even if it has few
                    let least = |few: usize| if c.bound == 0 { few } else { 0 };
                    let est = match () {
                        // The more ranges have been read, the fewer of the next are looked at. But all that are equal to the last one
                        // wanted are, so where an index gives the order it goes first.
                        _ if !given && firsts(&c, n, hits) => n.min(c.ranges.len() + 4 * w.limit as usize * (n / hits.max(1)).max(1)),
                        _ if !sorts || unsorted => n.max(least(COUNT)),
                        _ if w.limit > 0 => walk(n, hits, w.limit).max(least(w.limit.saturating_mul(4).clamp(8, COUNT as i64) as usize)),
                        _ => n.min(COUNT).max(least(COUNT)), // gives its first documents at once, and they may be all that is read
                    };
                    let mut cost = est.saturating_mul(4).saturating_add(if unsorted { est } else { 0 });
                    if covers(c.i, w) {
                        cost /= 2;
                    }
                    ((cost, unsorted, n, std::cmp::Reverse(c.bound), c.i.def.key.len()), n, c)
                })
                .collect();
            c.sort_by(|a, b| a.0.cmp(&b.0));
            // the matches may all be near one end of the order, which only trying tells
            let least = |sorted: bool| c.iter().position(|c| c.2.sorted.is_some() == sorted);
            if let (true, Some(a), Some(b)) = (early && w.limit <= TRY, least(true), least(false))
                && (w.limit > 0 || a < b)
                && c[b].1 as i64 / 2 >= limit
                && c[a].1 / 4 > c[b].1
            {
                let keys = c[a].1;
                let (_, n, x) = c.swap_remove(b);
                // it takes at least twice as long to read a document and sort it as to pass one by on the way
                let way = walk(keys, hits, limit);
                let most = if firsts(&x, n, hits) {
                    n.min(way * 3 / 2)
                } else if way < n * 2 {
                    (n * 2).max(way * 3 / 2)
                } else {
                    n
                };
                other = Some((x, most.max(64))); // so few cost nothing
                c.into_iter().filter(|c| c.2.sorted.is_some()).min_by(|a, b| a.0.cmp(&b.0)).map(|c| c.2)
            } else {
                c.into_iter().next().map(|c| c.2)
            }
        }
    };
    let mut other = other.map(|(c, n)| {
        let lead = c.lead;
        (reach(c, w, all), n, lead)
    });
    // an $or whose branches can each use an index
    // or where only a range out of an expression speaks for another index, if they need fewer documents
    let weak = best.as_ref().filter(|b| b.loose && (!sorts || b.sorted.is_none()) && hinted.is_none() && all.iter().any(|m| matches!(m, M::Span(..)))).map(|b| size(b.i, &b.ranges));
    if (weak.is_some() || best.as_ref().is_none_or(|b| b.bound == 0)) && (hinted.is_none() || either) {
        for m in all {
            let M::Or(v) = m else { continue };
            if text && !m.has_text() {
                continue;
            }
            if v.len() > 1000 || w.filter.weight() > 5000 {
                continue; // planning would cost more than it saves
            }
            let (mut subs, mut found) = (vec![], 0);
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
                    break;
                }
                // the other conditions narrow each branch too
                let mut f: Vec<M> = b.conjuncts().to_vec();
                // an expression may be long, and no index is chosen by it, only by what it implies: that it is there is enough
                let brief = |x: &M| if matches!(x, M::Expr(_)) && !text { M::Expr(Box::new(Ex::Const(V::bool(true)))) } else { x.clone() };
                f.extend(all.iter().filter(|x| !matches!(x, M::Or(_))).map(brief));
                match choose(d, &Want { filter: &M::And(f), sort: &[], limit: 0, hint: w.hint, fields: None, only: w.only, nulls: false, bounds: None, scored: w.scored, skips: false, leads: false })? {
                    Choice::NeedById => return Ok(Choice::NeedById),
                    Choice::Ready(p) if matches!(p.access, Access::Scan { .. }) => break,
                    Choice::Ready(Plan { access: Access::Or(v), .. }) => {
                        subs.extend(v);
                        found += 1;
                    }
                    Choice::Ready(Plan { access: Access::Text(mut s), .. }) => {
                        s.rest = M::And(std::iter::once(s.rest).chain(rest()).collect());
                        subs.push(Access::Text(s));
                        found += 1;
                    }
                    Choice::Ready(p) => {
                        subs.push(p.access);
                        found += 1;
                    }
                }
                // each of them has the whole filter's lists of values in it: for very many that would take a lot of memory
                subs.iter_mut().skip(had.max(WAYS)).for_each(|a| if let Access::Index { seek, .. } = a { *seek = None });
            }
            if found == v.len() {
                let access = Access::Or(subs);
                // the order may be had for less than reading all that match; but expressions fail on some documents, so that those aren't to be looked at
                if let Some(b) = best.as_ref().filter(|b| early && w.limit > 0 && b.sorted.is_some() && !w.filter.may_fail()) {
                    let (n, keys) = (reads(d, &access), b.i.tree.len);
                    let most = n / 4;
                    if w.limit <= TRY && n as i64 / 4 > w.limit && keys / 4 > n {
                        if other.as_ref().is_none_or(|o| o.1 > most) {
                            other = Some((access, most, None));
                        }
                        break;
                    }
                    if keys / 4 <= n && walk(keys, n, w.limit) < n {
                        break;
                    }
                }
                // alternatives out of an expression can overlap, or be met by most documents, each of which is then looked at several times
                if !text && hinted.is_none() && w.only.is_none() && d.ids.count > 1000 && w.filter.has_expr() && !NO_SCAN.load(Relaxed) {
                    let most = d.ids.count as usize / if w.limit == 0 || sorts { 3 } else { 1 };
                    if reads(d, &access) > most {
                        continue;
                    }
                }
                if weak.is_some_and(|n| reads(d, &access) >= n) {
                    continue;
                }
                return ready(access, !sorts);
            }
        }
    }
    if text {
        return err(NO_QUERY_EXECUTION_PLANS, "error processing query: planner returned error :: caused by :: Failed to produce a solution for TEXT under OR - other non-TEXT clauses under OR have to be indexed as well.");
    }
    // (a range out of an expression that leaves most of an index counts for nothing here)
    let vain = |b: &Cand| b.loose && hinted.is_none() && all.iter().any(|m| matches!(m, M::Span(..))) && size(b.i, &b.ranges) > b.i.tree.len / 2;
    let free = best.as_ref().is_none_or(|b| b.bound == 0 || vain(b)) && other.is_none();
    let hopping = if w.skips && !near && free { skipping(d, w, all, &ps, best.as_ref(), &|i| hinted.as_ref().map_or(!i.def.hidden, |h| *h == i.def.name) && may(&i.def.name, &i.def.key_doc)) } else { None };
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

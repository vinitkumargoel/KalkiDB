//! From the index that was chosen to how its documents are reached.
use crate::base::err::*;
use crate::storage::index::bounds::{Iv, Range, Seek, Test};
use crate::engine::plan::candidate::{Cand, candidate, merge};
use crate::engine::plan::conditions::{filter_fields, mentions, null, preds};
use crate::engine::plan::size::{COUNT, count};
use crate::engine::plan::{Access, Choice, Plan, Want};
use crate::language::query::{M, P};
use crate::storage::index::{Index, MAX_KEY, cut_key};
use crate::storage::spec::Kind;
use crate::storage::store::Data;
use crate::types::bson::*;
use crate::types::collation;

/// More alternatives than this in an $or aren't looked for in the keys.
pub(super) const WAYS: usize = 8;
/// What a filter asks of the fields that did not narrow the ranges, because one before them may have many values. Only of those without
/// arrays: when one key of a document fails, all do, so that passing over them does not change which of its keys is met first.
fn seeks(b: &Cand, all: &[M]) -> Option<Box<Seek>> {
    // with fewer keys than this, reading them all takes no longer than finding out
    const MANY: usize = 256;
    // these would take longer to go through than they save, and memory
    const VALUES: usize = 100;
    fn long(m: &M) -> bool {
        match m {
            M::And(v) | M::Or(v) => v.iter().any(long),
            M::Not(m) | M::Path(_, P::Elem(m)) => long(m),
            M::Path(_, P::In(v, _)) => v.len() > VALUES,
            _ => false,
        }
    }
    let (i, key) = (b.i, &b.i.def.key);
    if b.skip > 0 || b.key_doc.is_some() || !matches!(i.def.kind, Kind::Plain) || i.cut || key.len() < 2 {
        return None;
    }
    let tests = |fields: &[Option<Vec<Iv>>], from: usize| -> Vec<Test> {
        let of = |(n, iv): (usize, &Option<Vec<Iv>>)| {
            let mut r: Vec<Range> = iv.as_ref().filter(|v| v.len() <= VALUES)?.iter().map(|x| x.range(key[n].1)).collect();
            r.sort();
            Some((n, merge(r)))
        };
        fields.iter().enumerate().skip(from).filter(|(n, _)| i.single(*n)).filter_map(of).collect()
    };
    let one = tests(&b.fields, b.bound);
    let mut parts = vec![];
    flat(all, &mut parts);
    let light = all.iter().map(M::weight).sum::<usize>() <= VALUES && !all.iter().any(long);
    let or = parts.iter().position(|m| matches!(m, M::Or(v) if v.len() > 1 && v.len() <= WAYS && light && key.iter().skip(b.bound.max(1) - 1).any(|(p, _)| mentions(m, &p.s))));
    if one.is_empty() && or.is_none() || count(i, &b.ranges, MANY) < MANY {
        return None;
    }
    let ways = or.and_then(|at| {
        let M::Or(v) = parts[at] else { return None };
        let rest = || parts.iter().enumerate().filter(|(n, _)| *n != at).map(|x| *x.1);
        let way = |m: &M| {
            let mut own = vec![];
            flat(std::slice::from_ref(m), &mut own);
            let all: Vec<M> = rest().cloned().chain(own.into_iter().cloned()).collect();
            let mut ps = vec![];
            preds(&all, &mut ps);
            // the last field of the ranges may be narrower here
            Some(tests(&candidate(i, key, None, 0, &all, &ps, &[])?.fields, b.bound.max(1) - 1)).filter(|t| !t.is_empty())
        };
        v.iter().map(way).collect::<Option<Seek>>()
    });
    ways.or_else(|| (!one.is_empty()).then(|| vec![one])).map(Box::new)
}
/// About how many of the `n` keys in its ranges are looked at, where those that later fields rule out are passed over. That is tried out
/// from the first on, up to a place where some were passed over: what lies between two such places tells more than a part of it. Among
/// many in a row that it can't pass over it takes longer and longer steps, or the first value with many of them would stand for all.
pub(super) fn met(c: &Cand, all: &[M], n: usize) -> usize {
    const MOST: usize = 256;
    /// So many in a row are looked at one by one.
    const ROW: usize = 16;
    if n < COUNT {
        return n;
    }
    let Some(ways) = seeks(c, all) else { return n };
    let t = &c.i.tree;
    let (mut tries, mut looked, mut passed, mut key, mut to) = (0, 0, 0, vec![], vec![]);
    for (lo, hi) in &c.ranges {
        // how many had been looked at when some were last passed over, and where it went on
        let mut whole = None;
        let (mut p, end, mut row, mut step) = (t.seek(lo), t.seek(hi), 0, 1);
        while t.read(p, &mut key) && key < *hi {
            if tries >= MOST {
                let (at, to) = whole.as_ref().filter(|w: &&(usize, Vec<u8>)| w.0 >= MOST / 4).map_or((looked, &key), |w| (w.0, &w.1));
                passed += t.guess(lo, to);
                return (n as u128 * at as u128 / passed.max(at) as u128) as usize;
            }
            tries += 1;
            if c.i.can(&ways, &key[..key.len() - 4], false, &mut to) {
                row += step;
                step = if row < ROW { 1 } else { row / 4 };
                let (n, last) = t.pass(p, end, false, step);
                looked += n;
                p = t.next(last);
            } else {
                // (those that it could pass over began somewhere in the last step)
                looked = looked + 1 - step / 2;
                whole = Some((looked, to.clone()));
                (p, row, step) = (t.seek(&to), 0, 1);
            }
        }
        passed += t.guess(lo, hi);
    }
    looked.min(n)
}
/// Which of the conditions a key can tell, before its document is looked at, beyond what the ranges do. Those on fields after the ones
/// that make the ranges, and those that ranges never settle, such as most regular expressions.
pub(super) fn on_keys(b: &Cand, all: &[M]) -> Option<Box<M>> {
    let (i, key) = (b.i, &b.i.def.key);
    if b.key_doc.is_some() || i.cut || i.def.rule.is_some() || !matches!(i.def.kind, Kind::Plain | Kind::Hashed) || i.def.overlaps() {
        return None;
    }
    let field = |f: &String| key.iter().position(|(p, _)| p.s == *f && !p.numbered());
    let tells = |m: &&M| {
        let mut f = vec![];
        if !filter_fields(m, &mut f) || matches!(m, M::True) {
            return false;
        }
        // (nothing is known of the items of an array but the one in the key)
        let Some(at) = f.iter().map(|f| field(f).filter(|n| i.single(*n))).collect::<Option<Vec<_>>>() else { return false };
        let loose = m.any(&|m| matches!(m, M::Path(_, P::Regex(..) | P::Mod(..) | P::Bits(..))));
        at.iter().any(|n| loose || *n >= b.bound.max(1))
    };
    let mut parts = vec![];
    flat(all, &mut parts);
    let v: Vec<M> = parts.into_iter().filter(tells).cloned().collect();
    (!v.is_empty()).then(|| {
        let mut m = Box::new(M::And(v));
        m.quick_first();
        m
    })
}
fn flat<'a>(all: &'a [M], out: &mut Vec<&'a M>) {
    for m in all {
        if let M::And(v) = m { flat(v, out) } else { out.push(m) }
    }
}
/// How the documents are reached through an index.
pub(super) fn reach(b: Cand, w: &Want, all: &[M]) -> Access {
    let covered = covers(b.i, w);
    let on_key = if covered { None } else { on_keys(&b, all) };
    let seek = seeks(&b, all);
    Access::Index { name: b.i.def.name.clone(), dedup: b.dedup, ranges: b.ranges, skip: b.skip, back: !w.sort.is_empty() && b.sorted == Some(true), covered, on_key, seek, key_doc: b.key_doc.unwrap_or_else(|| b.i.def.key_doc.clone()) }
}
pub(super) fn covers(i: &Index, w: &Want) -> bool {
    let Some(f) = w.fields else { return false };
    if i.multikey || !matches!(i.def.kind, Kind::Plain | Kind::Hashed) || i.def.overlaps() {
        return false;
    }
    let mut need = f.to_vec();
    let rest = i.beyond(w.filter);
    let filter = rest.as_ref().unwrap_or(w.filter);
    if !filter_fields(filter, &mut need) {
        return false;
    }
    need.extend(w.sort.iter().map(|s| s.0.s.clone()));
    // such a key does not say whether its value is an array's item or a field of that name
    if i.def.key.iter().any(|(p, _)| p.numbered() && need.contains(&p.s)) {
        return false;
    }
    // For find it is the plan alone that decides, as a missing field then shows as null.
    // What a key can't give back is taken from its document, also when it was cut short: that must not change what is shown.
    if w.nulls && matches!(i.def.kind, Kind::Plain) {
        // without a condition on the first field the filter is left to the documents
        let bound = matches!(w.filter, M::True) || rest.is_some() || i.def.key.first().is_some_and(|(p, _)| mentions(w.filter, &p.s));
        return bound && i.def.rule.is_none() && !null(filter) && need.iter().all(|f| i.def.key.iter().any(|(p, _)| p.s == *f));
    }
    !i.cut && need.iter().all(|f| i.def.key.iter().enumerate().any(|(n, (p, _))| p.s == *f && p.segs.len() == 1 && i.readable(n, w.nulls).is_some())) && (0..i.def.key.len()).all(|n| i.readable(n, w.nulls).is_some())
}
/// The part of an index between find's min and max.
pub(super) fn between(d: &Data, w: &Want, hint: Option<&str>, b: &[Vec<u8>; 2]) -> Res<Choice> {
    let why = "error enumerating plans for query: planner returned error :: caused by :: ";
    let Some(name) = hint else { return err(NO_QUERY_EXECUTION_PLANS, format!("{why}When using min()/max() a hint of which index to use must be provided")) };
    let Some(i) = d.ready().chain(d.by_id.as_deref().filter(|i| i.done())).find(|i| i.def.name == name) else { return Ok(Choice::NeedById) };
    if !matches!(i.def.kind, Kind::Plain | Kind::Hashed | Kind::Geo(_)) || b.iter().any(|b| !is_empty(b) && !iter(b).map(|e| e.key).eq(iter(&i.def.key_doc).map(|e| e.key))) {
        return err(51174, format!("{why}The index chosen is not compatible with min/max"));
    }
    if !collation::same(i.def.rule, collation::current()) && b.iter().flat_map(|b| iter(b)).any(|e| matches!(e.t, STR | DOC | ARRAY)) {
        return err(51174, format!("{why}The index chosen is not compatible with min/max"));
    }
    let key = |b: &[u8]| {
        let mut k = vec![];
        collation::under(i.def.rule, || iter(b).zip(&i.def.key).for_each(|(e, (_, desc))| encode_dir(&e, *desc, &mut k)));
        if k.len() > MAX_KEY {
            cut_key(&mut k);
        }
        k
    };
    let (lo, hi) = (key(&b[0]), if is_empty(&b[1]) { vec![255; 8] } else { key(&b[1]) });
    if lo >= hi {
        return err(51175, format!("{why}The value provided for min() does not come before the value provided for max() in the hinted index"));
    }
    // between two of an array's keys the first one met need not be its lowest
    let sorted = candidate(i, &i.def.key, None, 0, &[], &[], w.sort).and_then(|c| c.sorted).filter(|_| !i.multikey);
    let access = Access::Index { name: name.into(), ranges: vec![(lo, hi)], skip: 0, back: sorted == Some(true) && !w.sort.is_empty(), dedup: i.multikey, covered: covers(i, w), on_key: None, seek: None, key_doc: i.def.key_doc.clone() };
    Ok(Choice::Ready(Plan::new(access, w.sort.is_empty() || sorted.is_some())))
}

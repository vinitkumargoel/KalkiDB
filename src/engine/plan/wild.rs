//! Wildcard indexes: one way for each path that a filter names.
use crate::storage::index::bounds::{Iv, alone, bounds, needs_if};
use crate::engine::plan::candidate::{Cand, candidate, lacks, merge};
use crate::engine::plan::conditions::Pred;
use crate::language::query::{Cmp, M, P, Path};
use crate::storage::index::Index;
use crate::storage::spec::{Cover, Wild, wild_path};
use crate::types::bson::*;

/// One way for each path with a condition, as if there were an index on just that path.
pub(super) fn wild_candidates<'a>(i: &'a Index, w: &Wild, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Vec<Cand<'a>> {
    let mut out: Vec<Cand> = vec![];
    if lacks(i, all) {
        return out;
    }
    let (before, after) = (&i.def.key[..w.at], &i.def.key[w.at + 1..]);
    let has_array = |path: &str| i.paths.iter().any(|a| path == &**a || path.strip_prefix(&**a).is_some_and(|r| r.starts_with('.')));
    let mut tried: Vec<&str> = vec![];
    // documents have no key of their own, only what is in them has, unless there is nothing; an array would be looked for by its first item
    let inner = |v: &V| v.t == DOC && !is_empty(&v.b) || v.t == ARRAY && iter(&v.b).next().is_some_and(|x| x.t == DOC);
    let whole = |p: &P| match p {
        P::Cmp(Cmp::Eq, v) => inner(v),
        P::Cmp(_, v) => v.t == DOC,
        P::In(v, _) => v.iter().any(inner),
        P::Type(t) => t.contains(&DOC),
        _ => false,
    };
    // What is asked for with $ne: null is there, and has a key where no array is on the path: an empty one has none at the path below.
    // As in MongoDB, a document in which every name has a dot is not found, neither by this nor by $exists.
    static THERE: P = P::Exists;
    let there = all.iter().filter(|m| matches!(m, M::Not(m) if alone(m).is_some())).filter_map(|m| needs_if(m, |p| !has_array(&p.s))).map(|p| Pred { path: p.s.clone(), p: &THERE, elem: None });
    let ps = &ps.iter().cloned().chain(there).collect::<Vec<_>>()[..];
    for p in ps {
        if tried.contains(&&p.path[..]) || i.def.key.iter().any(|(q, _)| q.s == p.path) || w.has(&p.path) != Cover::Full {
            continue;
        }
        let path = Path::new(&p.path);
        // in an array, a number is an item's place, which the keys do not tell
        let numbered = path.segs.iter().position(|s| crate::language::query::seg_index(s).is_some());
        if numbered.is_some_and(|n| n > 0 && has_array(&p.path.split('.').take(n).collect::<Vec<_>>().join("."))) {
            if w.at == 0 && i.def.key.len() == 1 && let Some(c) = placed(i, p, &path) {
                tried.push(&p.path);
                out.push(c);
            }
            continue;
        }
        tried.push(&p.path);
        // what is asked of the items of an array is not asked of what is missing
        let deep = path.segs.len();
        let inside = |x: &Pred| x.elem.is_some_and(|e| e.1 == deep);
        let mine = || ps.iter().filter(|x| x.path == p.path && (!x.p.test(&El::MISSING) || inside(x)) && has_key(x.p));
        let point = |s: &[u8]| {
            let mut k = vec![];
            wild_path(Some(s), &mut k);
            k
        };
        let exact = Iv { lo: (point(p.path.as_bytes()), true), hi: (point(p.path.as_bytes()), true) };
        let paths = if mine().any(|x| !whole(x.p) && (matches!(x.p, P::Mod(..) | P::Bits(..)) || bounds(x.p, i.def.rule).is_some())) {
            vec![exact]
        } else if mine().any(|x| whole(x.p) || matches!(x.p, P::Exists | P::Elem(_) | P::Type(_))) {
            // the value may be a document, whose keys are at the paths below
            let mut below = point(format!("{}.", p.path).as_bytes());
            below.pop();
            vec![exact, Iv { lo: (below.clone(), true), hi: (below, true) }]
        } else {
            continue;
        };
        let one = paths.len() == 1;
        let mut key = before.to_vec();
        key.push((Path::new("$_path"), false));
        key.push((path, i.def.key[w.at].1));
        key.extend_from_slice(after);
        let arrays = has_array(&p.path);
        // an item without the field has no key either, not even null
        let missed = |x: &Pred| arrays && x.p.test(&El::MISSING) && !inside(x);
        let ps: Vec<Pred> = ps.iter().filter(|x| x.path != p.path || !whole(x.p) && !missed(x)).cloned().collect();
        if let Some(mut c) = candidate(i, &key, Some((paths, arrays)), 0, all, &ps, sort) {
            if c.bound <= w.at && !c.ranges.is_empty() {
                continue; // a field before the path is free, so the path narrows nothing
            }
            c.dedup = arrays || !one;
            c.key_doc = Some(pattern(&key));
            out.push(c);
        }
    }
    // the fields before the wildcard alone, when the condition on one rules out documents that have no keys
    if ps.iter().any(|p| before.iter().any(|(q, _)| q.s == p.path) && !p.p.test(&El::MISSING))
        && let Some(mut c) = candidate(i, before, None, 0, all, ps, &[])
        && c.bound > 0
    {
        c.dedup = true;
        c.sorted = sort.is_empty().then_some(false);
        out.push(c);
    }
    out
}
/// One way for a path with places in arrays. The keys of an item have the path without its place, so that they lead to documents that have
/// the value at any place, or, where the number may be a name, with it. An array in an array is one key as a whole.
fn placed<'a>(i: &'a Index, p: &Pred, path: &Path) -> Option<Cand<'a>> {
    const PLACES: usize = 3;
    let place = |s: &str| crate::language::query::seg_index(s.as_bytes()).is_some();
    if i.cut || p.p.test(&El::MISSING) || p.elem.is_some() || p.path.split('.').filter(|s| place(s)).count() > PLACES {
        return None;
    }
    // a document has no key of its own
    let whole = |v: &V| matches!(v.t, DOC | ARRAY);
    if matches!(p.p, P::Cmp(_, v) if whole(v)) || matches!(p.p, P::In(v, _) if v.iter().any(whole)) || matches!(p.p, P::Type(t) if t.contains(&DOC)) {
        return None;
    }
    let values = bounds(p.p, i.def.rule)?;
    let list = [Iv::class(class(ARRAY))];
    let desc = i.def.key[0].1;
    let mut ranges = vec![];
    let mut add = |path: &str, values: &[Iv]| {
        let mut k = vec![];
        wild_path(Some(path.as_bytes()), &mut k);
        ranges.extend(values.iter().map(|x| x.range(desc)).map(|(lo, hi)| ([&k[..], &lo].concat(), [&k[..], &hi].concat())));
    };
    let mut paths = vec![String::new()];
    let last = path.segs.len() - 1;
    for (n, s) in p.path.split('.').enumerate() {
        let more: Vec<String> = paths.iter().map(|p| if n == 0 { s.into() } else { format!("{p}.{s}") }).collect();
        if n == 0 || !place(s) {
            paths.clear();
        }
        paths.extend(more);
        paths.iter().for_each(|p| add(p, &list));
        if n == last {
            paths.iter().for_each(|p| add(p, &values));
        }
    }
    ranges.sort();
    let key = [(Path::new("$_path"), false), (Path::new(&p.path), desc)];
    Some(Cand { i, key_doc: Some(pattern(&key)), dedup: true, ranges: merge(ranges), bound: 2, sorted: None, lead: None, fields: vec![], near: None, loose: false, skip: 0 })
}
/// Does each value that meets this have a key? A name with a dot in it has none, so a document may have none at all. (Those that
/// $exists and $type leave out for that MongoDB leaves out too.)
fn has_key(p: &P) -> bool {
    fn keyed(t: u8, v: &[u8]) -> bool {
        !matches!(t, DOC | ARRAY) || is_empty(v) || iter(v).any(|e| (t == ARRAY || !e.key.contains(&b'.')) && keyed(e.t, e.v))
    }
    match p {
        P::Cmp(Cmp::Eq, v) => keyed(v.t, &v.b),
        P::Cmp(_, v) => !matches!(v.t, DOC | ARRAY),
        P::In(v, _) => v.iter().all(|v| keyed(v.t, &v.b)),
        P::Size(_) => false,
        _ => true,
    }
}
/// For a hint: a path with numbers in it, which in arrays are places that the keys do not hold. All that is under the
/// path without such numbers is then looked at.
pub(super) fn numbered<'a>(i: &'a Index, w: &Wild, all: &[M], ps: &[Pred]) -> Option<Cand<'a>> {
    if w.at > 0 || lacks(i, all) {
        return None;
    }
    let number = |s: &str| crate::language::query::seg_index(s.as_bytes()).is_some();
    let p = ps.iter().find(|p| {
        let s: Vec<&str> = p.path.split('.').collect();
        s[1..].iter().any(|s| number(s)) && !s.windows(2).any(|w| number(w[0]) && number(w[1])) && w.has(&p.path) == Cover::Full && !p.p.test(&El::MISSING)
    })?;
    let mut paths = vec![String::new()];
    for (n, s) in p.path.split('.').enumerate() {
        let more: Vec<String> = paths.iter().map(|p| if n == 0 { s.into() } else { format!("{p}.{s}") }).collect();
        if n == 0 || !number(s) {
            paths.clear();
        }
        paths.extend(more);
    }
    let mut ranges = vec![];
    for p in &paths {
        for (p, below) in [(p.clone(), false), (format!("{p}."), true)] {
            let mut k = vec![];
            wild_path(Some(p.as_bytes()), &mut k);
            if below {
                k.pop();
            }
            ranges.push(Iv { lo: (k.clone(), true), hi: (k, true) }.range(false));
        }
    }
    ranges.sort();
    let key = [(Path::new("$_path"), false), (Path::new(&p.path), i.def.key[w.at].1)];
    Some(Cand { i, key_doc: Some(pattern(&key)), dedup: true, ranges, bound: 1, sorted: None, lead: None, fields: vec![], near: None, loose: false, skip: 0 })
}
fn pattern(key: &[(Path, bool)]) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    key.iter().for_each(|(p, desc)| o.i32(&p.s, if *desc { -1 } else { 1 }));
    o.end(at);
    o
}

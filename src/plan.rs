//! Chooses how a query reaches its documents: by _id, through an index, or by reading the collection.
use crate::bson::*;
use crate::collation::{self, Rule};
use crate::err::*;
use crate::index::*;
use crate::query::{Cmp, M, P, Path};
use crate::spec::{Cover, Kind, Wild, wild_path};
use crate::store::{Data, id_key};
use crate::work;

/// Half-open range of index keys.
pub type Range = (Vec<u8>, Vec<u8>);

#[derive(Clone, Debug)]
pub enum Access {
    /// Straight to these _ids.
    Ids(Vec<V<'static>>),
    Scan {
        back: bool,
    },
    Index {
        name: String,
        ranges: Vec<Range>,
        back: bool,
        /// Give each document once although several of its keys may match.
        dedup: bool,
        /// Everything needed is in the keys.
        covered: bool,
        /// Conditions that can be checked on the key, sparing the document.
        on_key: Option<Box<M>>,
        key_doc: Vec<u8>,
    },
    /// One plan per $or branch.
    Or(Vec<Access>),
}
#[derive(Debug, Clone)]
pub struct Plan {
    pub access: Access,
    /// Documents come out in the order asked for.
    pub sorted: bool,
}
pub enum Choice {
    Ready(Plan),
    /// The ordered _id index has to be built first.
    NeedById,
}

/// One bound in encoded form: every key starting with these bytes is on it.
#[derive(Clone, Debug)]
struct Iv {
    lo: (Vec<u8>, bool),
    hi: (Vec<u8>, bool),
}
fn after(p: &[u8]) -> Vec<u8> {
    let mut v = p.to_vec();
    while let Some(b) = v.pop() {
        if b < 255 {
            v.push(b + 1);
            return v;
        }
    }
    vec![255; 8]
}
impl Iv {
    fn point(v: &El) -> Iv {
        let mut k = vec![];
        encode(v, &mut k);
        Iv { lo: (k.clone(), true), hi: (k, true) }
    }
    fn class(c: u8) -> Iv {
        Iv { lo: (vec![c], true), hi: (vec![c], true) }
    }
    fn is_point(&self) -> bool {
        self.lo.0 == self.hi.0 && self.lo.0.len() > 1 || self.lo.0 == [5] && self.hi.0 == [5]
    }
    fn range(&self, desc: bool) -> Range {
        let inv = |k: &[u8]| k.iter().map(|b| !b).collect::<Vec<u8>>();
        let at = |k: &[u8], past: bool| if past { after(k) } else { k.to_vec() };
        if desc { (at(&inv(&self.hi.0), !self.hi.1), at(&inv(&self.lo.0), self.lo.1)) } else { (at(&self.lo.0, !self.lo.1), at(&self.hi.0, self.hi.1)) }
    }
}

/// Does how it compares depend on a collation?
pub fn worded(v: &V) -> bool {
    matches!(v.t, STR | SYMBOL) || matches!(v.t, DOC | ARRAY)
}
/// Index ranges for one test, or None when it does not narrow the index. `rule` is the index's collation.
fn bounds(p: &P, rule: Rule) -> Option<Vec<Iv>> {
    let same = collation::same(rule, collation::current());
    Some(match p {
        P::Cmp(c, v) => {
            let e = v.el();
            if matches!(v.t, ARRAY | MINKEY | MAXKEY | UNDEF | REGEX) || !same && worded(v) {
                return None;
            }
            if *c == Cmp::Eq {
                return Some(vec![Iv::point(&e)]);
            }
            if v.t == NULL {
                return if matches!(c, Cmp::Gte | Cmp::Lte) { Some(vec![Iv::class(5)]) } else { Some(vec![]) };
            }
            let (k, all) = (Iv::point(&e).lo.0, Iv::class(class(v.t)));
            vec![match c {
                Cmp::Gt => Iv { lo: (k, false), hi: all.hi },
                Cmp::Gte => Iv { lo: (k, true), hi: all.hi },
                Cmp::Lt => Iv { lo: all.lo, hi: (k, false) },
                _ => Iv { lo: all.lo, hi: (k, true) },
            }]
        }
        P::In(v, r) => {
            if !r.is_empty() || v.iter().any(|v| matches!(v.t, ARRAY | MINKEY | MAXKEY | UNDEF | REGEX) || !same && worded(v)) {
                return None;
            }
            v.iter().map(|v| Iv::point(&v.el())).collect()
        }
        P::Regex(r, _) => match &r.prefix {
            Some(s) if rule.is_none() => {
                let mut k = collation::under(None, || Iv::point(&V::str(s).el())).lo.0;
                k.truncate(k.len() - 2);
                vec![Iv { lo: (k.clone(), true), hi: (k, true) }]
            }
            _ => vec![Iv::class(15)],
        },
        P::Type(t) => {
            if t.iter().any(|t| matches!(*t, ARRAY | NULL | UNDEF)) {
                return None;
            }
            let mut c: Vec<u8> = t.iter().map(|t| class(*t)).collect();
            c.sort();
            c.dedup();
            c.into_iter().map(Iv::class).collect()
        }
        _ => return None,
    })
}
fn both(a: Vec<Iv>, b: &[Iv]) -> Vec<Iv> {
    // as half-open byte ranges, which compare exactly
    let mut out = vec![];
    for x in &a {
        for y in b {
            let ((xl, xh), (yl, yh)) = (x.range(false), y.range(false));
            let lo = if xl >= yl { &x.lo } else { &y.lo };
            let hi = if xh <= yh { &x.hi } else { &y.hi };
            if xl.max(yl) < xh.min(yh) {
                out.push(Iv { lo: lo.clone(), hi: hi.clone() });
            }
        }
    }
    out
}

/// Does a filter compare strings?
fn wordy(m: &M) -> bool {
    match m {
        M::And(v) | M::Or(v) => v.iter().any(wordy),
        M::Not(m) => wordy(m),
        M::Path(_, P::Cmp(_, v)) => worded(v),
        M::Path(_, P::In(v, _)) => v.iter().any(worded),
        M::Path(_, P::Elem(m)) => wordy(m),
        M::Expr(_) => true,
        _ => false,
    }
}
/// Does `m` (a condition every result meets) guarantee `want`?
fn implies(all: &[M], want: &M) -> bool {
    match want {
        M::True => true,
        M::And(v) => v.iter().all(|w| implies(all, w)),
        M::Or(v) => v.iter().any(|w| implies(all, w)),
        M::Path(p, wp) => all.iter().any(|m| match m {
            M::And(v) => implies(v, want),
            M::Or(v) => !v.is_empty() && v.iter().all(|b| implies(b.conjuncts(), want)),
            M::Path(q, hp) if p.s == q.s => {
                let plain = |v: &V| !matches!(v.t, NULL | MISSING | UNDEF | ARRAY | REGEX);
                match (hp, wp) {
                    (P::Cmp(Cmp::Eq, h), _) if plain(h) => wp.test(&h.el()),
                    (P::In(h, r), _) if r.is_empty() && !h.is_empty() => h.iter().all(|h| plain(h) && wp.test(&h.el())),
                    (P::Exists, P::Exists) => true,
                    (P::Cmp(_, h), P::Exists) => plain(h) && !matches!(h.t, MINKEY | MAXKEY),
                    (P::Regex(..) | P::Size(_) | P::Elem(_) | P::Mod(..) | P::Type(_) | P::Geo(..), P::Exists) => true,
                    (P::Type(a), P::Type(b)) => a.iter().all(|t| b.contains(t)),
                    (P::Cmp(_, h), P::Type(b)) => plain(h) && class(h.t) != 10 && b.contains(&h.t),
                    (P::Regex(..), P::Type(b)) => b.contains(&STR),
                    // a narrower range on the same side
                    (P::Cmp(a, h), P::Cmp(b, w)) if plain(h) && class(h.t) == class(w.t) => {
                        let o = h.el().cmp(&w.el());
                        match (a, b) {
                            (Cmp::Gt, Cmp::Gt | Cmp::Gte) | (Cmp::Gte, Cmp::Gte) => o.is_ge(),
                            (Cmp::Gte, Cmp::Gt) => o.is_gt(),
                            (Cmp::Lt, Cmp::Lt | Cmp::Lte) | (Cmp::Lte, Cmp::Lte) => o.is_le(),
                            (Cmp::Lte, Cmp::Lt) => o.is_lt(),
                            _ => false,
                        }
                    }
                    _ => false,
                }
            }
            _ => false,
        }),
        M::Not(_) => all.iter().any(|m| format!("{m:?}") == format!("{want:?}")),
        _ => false,
    }
}

/// A condition on a path.
#[derive(Clone)]
struct Pred<'a> {
    path: String,
    p: &'a P,
    /// The $elemMatch it stands in, if any, and how many steps lead to that one's array.
    elem: Option<(*const M, usize)>,
}
/// Every simple path condition, looking into nested $and and $elemMatch.
fn preds<'a>(m: &'a [M], out: &mut Vec<Pred<'a>>) {
    for m in m {
        match m {
            M::And(v) => preds(v, out),
            M::Or(v) if v.len() == 1 => preds(&v[..1], out),
            M::Path(p, P::Elem(inner)) => {
                let mut sub = vec![];
                preds(inner.conjuncts(), &mut sub);
                for x in sub {
                    let path = if x.path.is_empty() { p.s.clone() } else { format!("{}.{}", p.s, x.path) };
                    if !(x.path.is_empty() && matches!(x.p, P::Type(_))) {
                        out.push(Pred { path, p: x.p, elem: Some(x.elem.map_or((m, p.segs.len()), |(m, d)| (m, d + p.segs.len()))) });
                    }
                }
            }
            M::Path(p, x) => out.push(Pred { path: p.s.clone(), p: x, elem: None }),
            _ => {}
        }
    }
}
/// Fields a filter reads and whether an index key can answer it: keys do not tell null from missing.
pub fn filter_fields(m: &M, out: &mut Vec<String>) -> bool {
    match m {
        M::True | M::False => true,
        M::And(v) | M::Or(v) => v.iter().all(|m| filter_fields(m, out)),
        M::Not(m) => filter_fields(m, out),
        M::Path(p, x) => {
            out.push(p.s.clone());
            !matches!(x, P::Exists | P::Elem(_) | P::Size(_) | P::Geo(..)) && !matches!(x, P::Type(t) if t.contains(&NULL))
        }
        M::Expr(_) | M::Where(_) | M::Sample(_) | M::Near(_) | M::Schema(_) => false,
    }
}

struct Cand<'a> {
    i: &'a Index,
    /// The pattern of the keys it walks, where that is not the index's own.
    key_doc: Option<Vec<u8>>,
    dedup: bool,
    ranges: Vec<Range>,
    bound: usize,
    sorted: Option<bool>, // Some(backwards)
}
const MAX_RANGES: usize = 5000;

/// The ways an index can serve a query.
fn candidates<'a>(i: &'a Index, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Vec<Cand<'a>> {
    match &i.def.kind {
        Kind::Plain | Kind::Hashed => candidate(i, &i.def.key, None, all, ps, sort).into_iter().collect(),
        Kind::Wild(w) => wild_candidates(i, w, all, ps, sort),
        Kind::Text(_) => vec![],
    }
}
/// One way for each path with a condition, as if there were an index on just that path.
fn wild_candidates<'a>(i: &'a Index, w: &Wild, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Vec<Cand<'a>> {
    let mut out: Vec<Cand> = vec![];
    let (before, after) = (&i.def.key[..w.at], &i.def.key[w.at + 1..]);
    let has_array = |path: &str| i.paths.iter().any(|a| path == &**a || path.strip_prefix(&**a).is_some_and(|r| r.starts_with('.')));
    let mut tried: Vec<&str> = vec![];
    // documents have no key of their own, only what is in them has
    let whole = |p: &P| match p {
        P::Cmp(_, v) => v.t == DOC,
        P::In(v, _) => v.iter().any(|v| v.t == DOC),
        P::Type(t) => t.contains(&DOC),
        _ => false,
    };
    for p in ps {
        if tried.contains(&&p.path[..]) || i.def.key.iter().any(|(q, _)| q.s == p.path) || w.has(&p.path) != Cover::Full {
            continue;
        }
        let path = Path::new(&p.path);
        // in an array, a number is an item's place, which the keys do not tell
        let numbered = path.segs.iter().position(|s| crate::query::seg_index(s).is_some());
        if numbered.is_some_and(|n| n > 0 && has_array(&p.path.split('.').take(n).collect::<Vec<_>>().join("."))) {
            continue;
        }
        tried.push(&p.path);
        let mine = || ps.iter().filter(|x| x.path == p.path && !x.p.test(&El::MISSING));
        let point = |s: &[u8]| {
            let mut k = vec![];
            wild_path(Some(s), &mut k);
            k
        };
        let exact = Iv { lo: (point(p.path.as_bytes()), true), hi: (point(p.path.as_bytes()), true) };
        let paths = if mine().any(|x| !whole(x.p) && bounds(x.p, i.def.rule).is_some()) {
            vec![exact]
        } else if mine().any(|x| whole(x.p) || matches!(x.p, P::Exists | P::Size(_) | P::Elem(_) | P::Mod(..) | P::Bits(..) | P::Type(_))) {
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
        let ps: Vec<Pred> = ps.iter().filter(|x| x.path != p.path || !whole(x.p)).cloned().collect();
        if let Some(mut c) = candidate(i, &key, Some((paths, arrays)), all, &ps, sort) {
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
        && let Some(mut c) = candidate(i, before, None, all, ps, &[])
        && c.bound > 0
    {
        c.dedup = true;
        c.sorted = sort.is_empty().then_some(false);
        out.push(c);
    }
    out
}
fn pattern(key: &[(Path, bool)]) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    key.iter().for_each(|(p, desc)| o.i32(&p.s, if *desc { -1 } else { 1 }));
    o.end(at);
    o
}
/// `wild`: the paths to look under in a wildcard index, and whether arrays are on them. They stand in for the first field
/// of `key` named $_path.
fn candidate<'a>(i: &'a Index, key: &[(Path, bool)], wild: Option<(Vec<Iv>, bool)>, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Option<Cand<'a>> {
    let on_path = wild.as_ref().and_then(|_| key.iter().position(|(p, _)| p.s == "$_path"));
    let multikey = wild.as_ref().map_or(i.multikey, |w| w.1);
    let same = collation::same(i.def.rule, collation::current());
    if i.def.partial.as_ref().is_some_and(|(_, m)| !implies(all, m) || !same && wordy(m)) {
        return None;
    }
    let arrays = |n: usize| if wild.is_some() { if multikey && on_path.is_some_and(|p| n == p + 1) { u64::MAX } else { 0 } } else { i.arrays.get(n).copied().unwrap_or(0) };
    // Two conditions are met by one key when they stand in one $elemMatch and there is no array behind its own.
    let one = |a: Option<(*const M, usize)>, b: Option<(*const M, usize)>, arrays: u64| match (a, b) {
        _ if arrays == 0 => true,
        (Some(a), Some(b)) => a == b && arrays >> a.1.min(63) <= 1,
        _ => false,
    };
    let mut fields: Vec<Option<Vec<Iv>>> = vec![];
    let mut elems = vec![];
    for (n, (path, _)) in key.iter().enumerate() {
        if on_path == Some(n) {
            fields.push(wild.as_ref().map(|w| w.0.clone()));
            elems.push(None);
            continue;
        }
        // On an array that two fields share, different items may meet their conditions.
        let shared = |elem| {
            key[..n].iter().enumerate().any(|(k, (q, _))| {
                let steps = q.segs.iter().zip(&path.segs).take_while(|(a, b)| a == b).count();
                let both = arrays(k) & arrays(n) & ((2u64 << steps.min(62)) - 1);
                fields[k].is_some() && !one(elems[k], elem, both)
            })
        };
        let mut iv: Option<(Vec<Iv>, _)> = None;
        let numbered = path.segs.iter().any(|s| crate::query::seg_index(s).is_some());
        // a list that is itself an item, taken by its place, is one key as a whole
        let whole = path.segs.len() > 1 && path.segs.last().is_some_and(|s| crate::query::seg_index(s).is_some());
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
            let Some(b) = bounds(p.p, i.def.rule) else { continue };
            if shared(p.elem) {
                continue;
            }
            iv = Some(match iv {
                None => (b, p.elem),
                Some((a, e)) if one(e, p.elem, arrays(n)) => (both(a, &b), e.or(p.elem)),
                Some((a, _)) if points(&b) < points(&a) => (b, p.elem),
                Some(a) => a,
            });
        }
        let (f, e) = iv.unzip();
        fields.push(f);
        elems.push(e.flatten());
    }
    if i.def.sparse {
        // rows missing every field are not in the index
        let has = key.iter().any(|(p, _)| {
            ps.iter().any(|x| {
                x.path == p.s && {
                    let m = M::Path(p.clone(), x.p.clone());
                    implies(std::slice::from_ref(&m), &M::Path(p.clone(), P::Exists))
                }
            })
        });
        if !has {
            return None;
        }
    }
    let mut pre: Vec<Vec<u8>> = vec![vec![]];
    let mut single = vec![]; // fields fixed to one value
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
    let mut bound = 0;
    let mut ranges: Option<Vec<Range>> = None;
    for ((_, desc), iv) in key.iter().zip(&fields) {
        let Some(iv) = iv else { break };
        if cut {
            break; // nothing after a key's cut can narrow it
        }
        bound += 1;
        if iv.is_empty() {
            return Some(Cand { i, key_doc: None, dedup: false, ranges: vec![], bound: 99, sorted: Some(false) });
        }
        if iv.iter().all(Iv::is_point) && pre.len() * iv.len() <= MAX_RANGES {
            single.push(iv.len() == 1);
            pre = pre
                .iter()
                .flat_map(|p| {
                    iv.iter()
                        .map(|x| {
                            let mut k = p.clone();
                            k.extend(x.lo.0.iter().take(MAX_KEY).map(|b| if *desc { !b } else { *b }));
                            if k.len() > MAX_KEY - 16 {
                                k.truncate(MAX_KEY - 16); // long keys are cut in the index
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
            if r.0.len() > MAX_KEY - 16 {
                r.0.truncate(MAX_KEY - 16);
            }
            if r.1.len() > MAX_KEY - 16 {
                r.1.truncate(MAX_KEY - 16);
                r.1 = after(&r.1);
            }
        }
    }
    ranges.sort();
    ranges.dedup();
    // merge ranges that touch, so that no key is read twice
    let mut merged: Vec<Range> = vec![];
    for r in ranges {
        match merged.last_mut() {
            Some(l) if r.0 < l.1 => l.1 = r.1.max(std::mem::take(&mut l.1)),
            _ => merged.push(r),
        }
    }
    // Does walking the index give the wanted order?
    let fixed = |n: usize| single.get(n) == Some(&true);
    let mut sorted = None;
    if !multikey && !i.cut && same {
        let mut back = None;
        let mut n = 0;
        let ok = sort.iter().all(|(p, desc)| {
            if key.iter().enumerate().any(|(k, (q, _))| q.s == p.s && fixed(k)) {
                return true;
            }
            while n < key.len() && fixed(n) {
                n += 1;
            }
            let Some((q, d)) = key.get(n) else { return false };
            n += 1;
            q.s == p.s && *back.get_or_insert(d != desc) == (d != desc)
        });
        if ok {
            sorted = Some(back.unwrap_or(false));
        }
    }
    Some(Cand { i, key_doc: None, dedup: i.multikey, ranges: merged, bound, sorted })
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
/// Keys in the ranges, counted up to a limit.
fn count(i: &Index, r: &[Range], max: usize) -> usize {
    let mut n = 0;
    let mut b = Vec::new();
    for (lo, hi) in r {
        let mut p = i.tree.seek(lo);
        while n < max && i.tree.read(p, &mut b) && b < *hi {
            n += 1;
            p = i.tree.next(p);
        }
        n += 1;
        if n >= max {
            return max;
        }
    }
    n
}

pub struct Want<'a> {
    pub filter: &'a M,
    pub sort: &'a [(Path, bool)],
    pub limit: i64,
    pub hint: Option<&'a El<'a>>,
    /// Fields the caller reads besides the filter's, when it can say.
    pub fields: Option<&'a [String]>,
    /// The only indexes an administrator allows. The hint does not count then.
    pub only: Option<&'a [V<'static>]>,
    /// Missing fields may be answered as null.
    pub nulls: bool,
    /// min and max of the hinted index.
    pub bounds: Option<&'a [Vec<u8>; 2]>,
}

/// GEO INDEX HOOK: the one place that asks for the index a $near needs. Documents are still read one by one and sorted;
/// a plan through the index can replace that in `choose`.
///
/// Names the index that can answer it: a "2dsphere" on the path for distances on the sphere, a "2d" whose first field is
/// the path for legacy centres.
pub fn geo_index<'a>(d: &'a Data, n: &crate::geo::Near) -> Option<&'a Index> {
    let is = |i: &&Index, kind: &str, first: bool| iter(&i.def.key_doc).take(if first { 1 } else { usize::MAX }).any(|e| e.key == n.path.s.as_bytes() && e.as_str() == Some(kind));
    d.ready().filter(|i| !i.def.hidden).find(|i| n.spherical && is(i, "2dsphere", false) || n.legacy && is(i, "2d", true))
}
/// GEO INDEX HOOK: the field a $geoNear without a key means, that of the only 2d index, or else of the only 2dsphere one.
pub fn geo_field(d: &Data, ns: &str) -> Res<Path> {
    for kind in ["2d", "2dsphere"] {
        let mut v = d.ready().filter(|i| !i.def.hidden).filter_map(|i| iter(&i.def.key_doc).find(|e| e.as_str() == Some(kind)));
        if let Some(e) = v.next() {
            if v.next().is_some() {
                return err(27, format!("There is more than one {kind} index on {ns}; unsure which to use for $geoNear"));
            }
            return Ok(Path::new(&String::from_utf8_lossy(e.key)));
        }
    }
    err(27, "$geoNear requires a 2d or 2dsphere index, but none were found")
}
fn need_geo_index(d: &Data, n: &crate::geo::Near, w: &Want) -> Res<()> {
    let natural = |e: &El| e.t == DOC && get(e.v, b"$natural").is_some();
    if w.hint.is_some_and(natural) {
        return bad("geoNear expression not allowed with $natural hint");
    }
    if w.sort.first().is_some_and(|s| s.0.s == "$natural") {
        return bad("geoNear expression not allowed with $natural sort order");
    }
    let found = geo_index(d, n);
    if found.is_none() || w.hint.is_some_and(|h| found.is_some_and(|i| !names(h, i))) {
        return err(291, "error processing query: planner returned error :: caused by :: unable to find index for $geoNear query");
    }
    Ok(())
}
/// Does the hint mean this index?
fn names(h: &El, i: &Index) -> bool {
    h.as_str() == Some(&i.def.name) || h.t == DOC && El { t: DOC, key: b"", v: &i.def.key_doc }.same(h)
}

pub fn choose(d: &Data, w: &Want) -> Res<Choice> {
    if let Some(n) = w.filter.near() {
        need_geo_index(d, n, w)?;
    }
    let c = pick(d, w)?;
    // a clustered collection is read along its _ids
    if d.clustered.is_some()
        && let Choice::Ready(Plan { access: Access::Scan { back }, sorted }) = c
    {
        if !d.by_id.as_ref().is_some_and(|i| i.done()) {
            return Ok(Choice::NeedById);
        }
        let access = Access::Index { name: "_id_".into(), ranges: vec![(vec![], vec![255; 8])], back, dedup: false, covered: false, on_key: None, key_doc: id_key() };
        return Ok(Choice::Ready(Plan { access, sorted }));
    }
    Ok(c)
}
fn pick(d: &Data, w: &Want) -> Res<Choice> {
    let ready = |access, sorted| Ok(Choice::Ready(Plan { access, sorted }));
    let all = w.filter.conjuncts();
    let natural = w.sort.first().filter(|s| s.0.s == "$natural").map(|s| s.1);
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
    let may = |name: &str, key: &[u8]| w.only.is_none_or(|o| crate::state::allows(o, name, key));
    if let Some(back) = w.only.and_then(|o| o.iter().filter(|v| v.t == DOC).find_map(|v| get(&v.b, b"$natural"))) {
        return ready(Access::Scan { back: back.as_i64().is_some_and(|n| n < 0) }, w.sort.is_empty());
    }
    if let Some(h) = w.hint.filter(|_| w.only.is_none()) {
        if w.bounds.is_some() && h.t == DOC && get(h.v, b"$natural").is_some() {
            return err(291, "error enumerating plans for query: planner returned error :: caused by :: min and max are incompatible with $natural");
        }
        let found = match (h.t, h.as_str()) {
            (DOC, _) if natural.is_some_and(|b| get(h.v, b"$natural").is_some_and(|n| n.as_f64() < 0.0) != b) && get(h.v, b"$natural").is_some() => return bad("the hint and the sort ask for different $natural orders"),
            (DOC, _) if get(h.v, b"$natural").is_some() => return ready(Access::Scan { back: natural.unwrap_or(opt_int(h.v, "$natural", 1) < 0) }, w.sort.is_empty() || natural.is_some()),
            (DOC, _) if El::same(h, &El { t: DOC, key: b"", v: &id_key() }) => "_id_".to_string(),
            (_, Some(s)) if d.clustered.is_some() => (if d.clustered.as_deref() == Some(s) {
                "_id_"
            } else if d.ready().any(|i| i.def.name == s && !i.def.hidden) {
                s
            } else {
                ""
            })
            .to_string(),
            (DOC, _) => d.ready().find(|i| El { t: DOC, key: b"", v: &i.def.key_doc }.same(h) && !i.def.hidden).map_or(String::new(), |i| i.def.name.clone()),
            (_, Some(s)) if s == "_id_" || d.ready().any(|i| i.def.name == s && !i.def.hidden) => s.to_string(),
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
        && (w.only.is_none() || all.len() == 1 || may("_id_", &crate::store::id_key()))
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
    if wants_id && (w.only.is_none() || may("_id_", &crate::store::id_key())) && !d.by_id.as_ref().is_some_and(|i| i.done()) && (d.ids.count > 200 || hinted.is_some()) {
        return Ok(Choice::NeedById);
    }
    let mut c: Vec<Cand> = d.ready().chain(d.by_id.as_deref().filter(|i| i.done())).filter(|i| hinted.as_ref().map_or(!i.def.hidden, |h| *h == i.def.name) && may(&i.def.name, &i.def.key_doc)).flat_map(|i| candidates(i, all, &ps, w.sort)).collect();
    if let Some(x) = c.iter().find(|c| c.ranges.is_empty()) {
        return ready(Access::Index { name: x.i.def.name.clone(), ranges: vec![], back: false, dedup: false, covered: false, on_key: None, key_doc: x.key_doc.clone().unwrap_or_else(|| x.i.def.key_doc.clone()) }, true);
    }
    let sorts = !w.sort.is_empty();
    if hinted.is_none() {
        c.retain(|c| c.bound > 0 || sorts && c.sorted.is_some() || w.fields.is_some() && covers(c.i, w));
    } else if c.is_empty() && d.ready().any(|i| Some(&i.def.name) == hinted.as_ref() && !matches!(i.def.kind, Kind::Plain | Kind::Hashed)) {
        return err(291, "error enumerating plans for query: planner returned error :: caused by :: No query solutions");
    } else if c.is_empty() {
        // the hinted index exists but may leave rows out: read all of it, as MongoDB does
        if let Some(i) = d.ready().find(|i| Some(&i.def.name) == hinted.as_ref()) {
            c.push(Cand { i, key_doc: None, dedup: true, ranges: vec![(vec![], vec![255; 8])], bound: 0, sorted: None });
        }
    }
    let best = match c.len() {
        0 => None,
        1 => c.pop(),
        _ => {
            const MAX: usize = 1000;
            c.into_iter()
                .map(|c| {
                    let mut est = if c.bound == 0 { MAX } else { count(c.i, &c.ranges, MAX) };
                    if w.limit > 0 && c.sorted.is_some() && est as i64 / 4 > w.limit && sorts {
                        est = w.limit.saturating_mul(4).max(8) as usize; // stops early
                    }
                    let mut cost = est * 4 + if sorts && c.sorted.is_none() { est } else { 0 };
                    if covers(c.i, w) {
                        cost /= 2;
                    }
                    ((cost, sorts && c.sorted.is_none(), std::cmp::Reverse(c.bound), c.i.def.key.len()), c)
                })
                .min_by(|a, b| a.0.cmp(&b.0))
                .map(|x| x.1)
        }
    };
    // an $or whose branches can each use an index
    if best.as_ref().is_none_or(|b| b.bound == 0) && hinted.is_none() {
        for m in all {
            let M::Or(v) = m else { continue };
            if v.len() > 1000 || w.filter.weight() > 5000 {
                continue; // planning would cost more than it saves
            }
            let (mut subs, mut found) = (vec![], 0);
            let size = |a: &Access| match a {
                Access::Index { ranges, .. } => ranges.len(),
                Access::Ids(v) => v.len(),
                _ => 0,
            };
            for b in v {
                work::spend(1000)?;
                if subs.iter().map(size).sum::<usize>() > 4 * MAX_RANGES {
                    break;
                }
                // the other conditions narrow each branch too
                let mut f: Vec<M> = b.conjuncts().to_vec();
                f.extend(all.iter().filter(|x| !matches!(x, M::Or(_))).cloned());
                match choose(d, &Want { filter: &M::And(f), sort: &[], limit: 0, hint: None, fields: None, only: w.only, nulls: false, bounds: None })? {
                    Choice::NeedById => return Ok(Choice::NeedById),
                    Choice::Ready(p) if matches!(p.access, Access::Scan { .. }) => break,
                    Choice::Ready(Plan { access: Access::Or(v), .. }) => {
                        subs.extend(v);
                        found += 1;
                    }
                    Choice::Ready(p) => {
                        subs.push(p.access);
                        found += 1;
                    }
                }
            }
            if found == v.len() {
                return ready(Access::Or(subs), !sorts);
            }
        }
    }
    let Some(b) = best else { return ready(Access::Scan { back: false }, !sorts) };
    let covered = covers(b.i, w);
    let on_key = if covered || b.i.multikey || b.i.cut || !matches!(b.i.def.kind, Kind::Plain | Kind::Hashed) {
        None
    } else {
        let later: Vec<&(Path, bool)> = b.i.def.key.iter().skip(b.bound.max(1) - 1).collect();
        let v: Vec<M> = all
            .iter()
            .filter(|m| {
                let mut f = vec![];
                filter_fields(m, &mut f) && f.iter().all(|f| later.iter().any(|(p, _)| p.s == *f && p.segs.len() == 1)) && f.iter().any(|f| later.iter().skip(1).any(|(p, _)| p.s == *f))
            })
            .cloned()
            .collect();
        (!v.is_empty() && (0..b.i.def.key.len()).all(|n| b.i.readable(n, w.nulls).is_some())).then(|| Box::new(M::And(v)))
    };
    let sorted = !sorts || b.sorted.is_some();
    ready(Access::Index { name: b.i.def.name.clone(), dedup: b.dedup, ranges: b.ranges, back: sorts && b.sorted == Some(true), covered, on_key, key_doc: b.key_doc.unwrap_or_else(|| b.i.def.key_doc.clone()) }, sorted)
}
/// The part of an index between find's min and max.
fn between(d: &Data, w: &Want, hint: Option<&str>, b: &[Vec<u8>; 2]) -> Res<Choice> {
    let why = "error enumerating plans for query: planner returned error :: caused by :: ";
    let Some(name) = hint else { return err(291, format!("{why}When using min()/max() a hint of which index to use must be provided")) };
    let Some(i) = d.ready().chain(d.by_id.as_deref().filter(|i| i.done())).find(|i| i.def.name == name) else { return Ok(Choice::NeedById) };
    if !matches!(i.def.kind, Kind::Plain | Kind::Hashed) || b.iter().any(|b| !is_empty(b) && !iter(b).map(|e| e.key).eq(iter(&i.def.key_doc).map(|e| e.key))) {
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
    let sorted = candidate(i, &i.def.key, None, &[], &[], w.sort).and_then(|c| c.sorted);
    let access = Access::Index { name: name.into(), ranges: vec![(lo, hi)], back: sorted == Some(true) && !w.sort.is_empty(), dedup: i.multikey, covered: covers(i, w), on_key: None, key_doc: i.def.key_doc.clone() };
    Ok(Choice::Ready(Plan { access, sorted: w.sort.is_empty() || sorted.is_some() }))
}
fn covers(i: &Index, w: &Want) -> bool {
    let Some(f) = w.fields else { return false };
    if i.multikey || i.cut || !matches!(i.def.kind, Kind::Plain | Kind::Hashed) {
        return false;
    }
    let mut need = f.to_vec();
    if !filter_fields(w.filter, &mut need) {
        return false;
    }
    need.extend(w.sort.iter().map(|s| s.0.s.clone()));
    need.iter().all(|f| i.def.key.iter().enumerate().any(|(n, (p, _))| p.s == *f && p.segs.len() == 1 && i.readable(n, w.nulls).is_some())) && (0..i.def.key.len()).all(|n| i.readable(n, w.nulls).is_some())
}

impl Access {
    /// "IXSCAN { a: 1 }", as the profiler and logs name plans.
    pub fn summary(&self) -> String {
        match self {
            Access::Ids(v) if v.len() == 1 => "IDHACK".into(),
            Access::Ids(_) => "IXSCAN { _id: 1 }".into(),
            Access::Scan { .. } => "COLLSCAN".into(),
            Access::Index { key_doc, .. } => format!("IXSCAN {}", crate::expr::json(&El { t: DOC, key: b"", v: key_doc })),
            Access::Or(v) => v.iter().map(Access::summary).collect::<Vec<_>>().join(", "),
        }
    }
}

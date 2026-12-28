//! Chooses how a query reaches its documents: by _id, through an index, or by reading the collection.
use crate::bson::*;
use crate::collation::{self, Rule};
use crate::err::*;
use crate::expr::Ex;
use crate::index::*;
use crate::query::{Cmp, M, P, Path};
use crate::regex::Regex;
use crate::geokeys::{Geo, is_place};
use crate::search::{self, Search};
use crate::spec::{Cover, Kind, Wild, wild_path};
use crate::store::{Data, id_key};
use crate::work;
use std::collections::HashMap;

/// Half-open range of index keys.
pub type Range = (Vec<u8>, Vec<u8>);

#[derive(Clone, Debug)]
pub enum Access {
    /// Straight to these _ids.
    Ids(Vec<V<'static>>),
    Scan {
        back: bool,
    },
    /// In place of a scan: the only records that can match, in its order. No plan has this, see `Join`.
    Records(Vec<u32>),
    Index {
        name: String,
        ranges: Vec<Range>,
        /// So many of the first fields have no condition: the ranges are those of what follows them in a key, and are read for
        /// each of their values.
        skip: usize,
        back: bool,
        /// Give each document once although several of its keys may match.
        dedup: bool,
        /// Everything needed is in the keys.
        covered: bool,
        /// Conditions that can be checked on the key, sparing the document.
        on_key: Option<Box<M>>,
        /// What the fields after those that make the ranges have to be, so that keys that can't match are passed over.
        seek: Option<Box<Seek>>,
        key_doc: Vec<u8>,
    },
    /// The documents a $text finds.
    Text(Box<Search>),
    /// One plan per $or branch.
    Or(Vec<Access>),
}
/// Ways to match, of which a key has to meet one: that of a filter, or one for each branch of its $or.
pub type Seek = Vec<Vec<Test>>;
#[derive(Debug, Clone)]
pub struct Plan {
    pub access: Access,
    /// Documents come out in the order asked for.
    pub sorted: bool,
    /// For a $near: what the keys begin with before the place, when it can look at the index ring by ring; else empty.
    pub near: Option<Vec<Vec<u8>>>,
    /// Several indexes could have served.
    pub rivals: bool,
    /// The index gives at least this many of the first sort fields in order, read backwards or not.
    pub lead: Option<(usize, bool)>,
    /// What to do instead when the matches are not among the first keys of the index that gives the order.
    pub other: Option<Box<Other>>,
    /// It would go through a whole index if the branches of an $or did not say where in it to begin or end.
    pub trimmed: bool,
}
/// Another way to the documents, how many keys to look at before taking it, which is no more than takes about as long, and its `lead`.
pub type Other = (Access, usize, Option<(usize, bool)>);
impl Plan {
    pub fn new(access: Access, sorted: bool) -> Plan {
        Plan { access, sorted, near: None, rivals: false, lead: None, other: None, trimmed: false }
    }
    /// Does it go through the whole collection, at most in the order of a sort?
    pub fn whole(&self, q: &crate::exec::Query) -> bool {
        match &self.access {
            Access::Scan { .. } => true,
            Access::Index { skip: 0, .. } if self.trimmed => true,
            Access::Index { ranges, skip: 0, .. } => !q.sort.is_empty() && matches!(&ranges[..], [(lo, _)] if lo.is_empty()),
            _ => false,
        }
    }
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
pub fn after(p: &[u8]) -> Vec<u8> {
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
            if matches!(v.t, UNDEF | REGEX) || !same && worded(v) {
                return None;
            }
            if matches!(v.t, MINKEY | MAXKEY) {
                // these compare with values of every type
                let below = matches!(c, Cmp::Lt | Cmp::Lte) == (v.t == MINKEY);
                let own = vec![Iv::point(&e)];
                return Some(if *c == Cmp::Eq || below { own } else if matches!(c, Cmp::Gt | Cmp::Lt) { others(own) } else { others(vec![]) });
            }
            if *c == Cmp::Eq {
                return Some(equal(v));
            }
            if v.t == ARRAY {
                return None;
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
            if v.iter().any(|v| matches!(v.t, MINKEY | MAXKEY | UNDEF) || !same && worded(v)) {
                return None;
            }
            v.iter().flat_map(equal).chain(r.iter().map(|r| begins(r, rule))).collect()
        }
        // strings, and expressions stored as values, which match themselves
        P::Regex(r, v) => vec![
            begins(r, rule),
            Iv::point(&v.el()),
        ],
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
/// Index ranges for conditions that seldom narrow an index much, or cannot tell: that a field is there, a rest after division, that
/// another condition isn't met, and what an expression compares.
fn loose(m: &M, path: &str, i: &Index, arrays: bool) -> Option<Vec<Iv>> {
    match m {
        M::Path(p, P::Exists) if p.s == path => Some(others(vec![])),
        M::Path(p, P::Mod(..)) if p.s == path => Some(vec![Iv::class(10)]),
        // the keys are the values then, but for a missing field, which has the key of null: both come before all that is asked for here
        M::Span(p, c, v) if p.s == path && !arrays && !i.cut && (!worded(v) || collation::same(i.def.rule, collation::current())) => {
            let (k, all) = (Iv::point(&v.el()).lo.0, others(vec![]).remove(0));
            Some(vec![match c {
                Cmp::Gt => Iv { lo: (k, false), hi: all.hi },
                Cmp::Gte => Iv { lo: (k, true), hi: all.hi },
                Cmp::Lt => Iv { lo: all.lo, hi: (k, false) },
                Cmp::Lte => Iv { lo: all.lo, hi: (k, true) },
                Cmp::Eq => return None,
            }])
        }
        M::Not(m) if !i.cut => {
            let (p, x) = alone(m)?;
            // the keys left out must be those of this very value
            let own = |v: &V| !matches!(v.t, ARRAY | REGEX | MINKEY | MAXKEY) && !(arrays && v.t == NULL);
            let exact = match x {
                P::Cmp(_, v) => own(v),
                P::In(v, r) => r.is_empty() && v.iter().all(own),
                _ => false,
            };
            if p.s != path || !exact { None } else { denied(x, i.def.rule).filter(|b| b.len() < 1000) }
        }
        _ => None,
    }
}
/// Index ranges for what a condition refuses.
fn denied(x: &P, rule: Rule) -> Option<Vec<Iv>> {
    let mut b = bounds(x, rule)?;
    if let (P::Cmp(op, v), [x]) = (x, &mut b[..])
        && class(v.t) == 10
    {
        // NaN isn't less or more than anything, only equal to itself
        if is_nan(&v.el()) {
            b = if matches!(op, Cmp::Lte | Cmp::Gte) { vec![Iv::point(&v.el())] } else { vec![] };
        } else if matches!(op, Cmp::Lt | Cmp::Lte) {
            x.lo = least().lo;
        }
    }
    Some(others(b))
}
fn is_nan(e: &El) -> bool {
    e.is_num() && e.as_f64().is_nan()
}
/// The number that no other but NaN comes before.
fn least() -> Iv {
    Iv::point(&V::f64(f64::NEG_INFINITY).el())
}
/// The condition on a path that a filter comes down to.
fn alone(m: &M) -> Option<(&Path, &P)> {
    match m {
        M::Path(p, x) => Some((p, x)),
        M::And(v) | M::Or(v) if v.len() == 1 => alone(&v[0]),
        _ => None,
    }
}
/// All keys but those in `v`.
fn others(mut v: Vec<Iv>) -> Vec<Iv> {
    v.sort_by_cached_key(|x| x.range(false));
    let mut out = vec![];
    let mut from = Iv::class(class(MINKEY)).lo;
    let end = Iv::class(class(MAXKEY)).hi;
    for to in v.iter().map(|x| ((x.lo.0.clone(), !x.lo.1), Some((x.hi.0.clone(), !x.hi.1)))).chain([(end, None)]) {
        let gap = Iv { lo: from, hi: to.0 };
        let (a, b) = gap.range(false);
        if a < b {
            out.push(gap);
        }
        let Some(next) = to.1 else { break };
        from = next;
    }
    out
}
/// The keys of a value. Those of an array are of its items, of which the first will do, or of the whole when it is in another.
fn equal(v: &V) -> Vec<Iv> {
    let mut o = vec![Iv::point(&v.el())];
    if v.t == ARRAY {
        o.push(Iv::point(&iter(&v.b).next().unwrap_or(El { t: UNDEF, key: b"", v: b"" })));
    }
    o
}
/// A field of an index and the ranges, from the field's place in a key on, of which one has to hold the key.
pub type Test = (usize, Vec<Range>);
/// What a filter asks of the keys from lo up to hi, for an index without arrays, or None when it takes more than keys to tell.
/// What all of those keys meet is left out.
pub fn tests(i: &Index, m: &M, lo: &[u8], hi: &[u8]) -> Option<Vec<Test>> {
    let plain = |v: &V| matches!(v.t, I32 | I64 | DOUBLE | STR | OID | DATE | BOOL) && !is_nan(&v.el());
    let mut all: Vec<(usize, Vec<Iv>)> = vec![];
    for m in m.conjuncts() {
        let (not, m) = if let M::Not(m) = m { (true, &**m) } else { (false, m) };
        let (p, x) = if let M::Path(p, x) = m { (p, x) } else { alone(m).filter(|_| not)? };
        let known = match x {
            P::Cmp(_, v) => plain(v),
            P::In(v, r) => r.is_empty() && v.len() <= 8 && v.iter().all(plain),
            _ => false,
        };
        let n = i.def.key.iter().position(|k| k.0.s == p.s)?;
        if !known || !i.simple(n) {
            return None;
        }
        let mut b = if not { denied(x, None)? } else { bounds(x, None)? };
        if let (false, P::Cmp(Cmp::Lt | Cmp::Lte, v)) = (not, x)
            && class(v.t) == 10
        {
            b[0].lo = least().lo; // NaN isn't less than anything
        }
        all.push((n, b));
    }
    all.sort_by_key(|x| x.0);
    let mut out: Vec<Test> = vec![];
    // what the keys begin with for certain
    let (mut before, mut fixed) = (vec![], 0);
    for (n, b) in all {
        let desc = i.def.key[n].1;
        let r: Vec<Range> = b.iter().map(|x| x.range(desc)).collect();
        if n <= fixed && r.iter().any(|(a, z)| n == fixed && *lo >= *[&before[..], a].concat() && *hi <= *[&before[..], z].concat()) {
            if let [x] = &b[..]
                && x.is_point()
            {
                before.extend_from_slice(&r[0].0);
                fixed += 1;
            }
            continue;
        }
        out.push((n, r));
    }
    Some(out)
}
/// The strings an expression can match.
fn begins(r: &Regex, rule: Rule) -> Iv {
    match &r.prefix {
        Some(s) if rule.is_none() => {
            let k = prefix(s);
            Iv { hi: (after(&k), false), lo: (k, true) }
        }
        _ => Iv::class(15),
    }
}
/// What the keys of the strings that begin with `s` begin with.
fn prefix(s: &str) -> Vec<u8> {
    let mut k = collation::under(None, || Iv::point(&V::str(s).el())).lo.0;
    k.truncate(k.len() - 2);
    k
}
/// What lies both in one of `a` and in one of `b`.
fn both(a: Vec<Iv>, b: &[Iv]) -> Vec<Iv> {
    // as half-open byte ranges, which compare exactly
    let mut ys: Vec<(Range, &Iv)> = b.iter().map(|y| (y.range(false), y)).collect();
    ys.sort_unstable_by(|p, q| p.0.cmp(&q.0));
    ys.dedup_by(|p, q| p.0 == q.0);
    // the farthest end of each and those before it: it only goes up, so the first one that can meet a range is found quickly
    let mut far: Vec<&Vec<u8>> = Vec::with_capacity(ys.len());
    for ((_, hi), _) in &ys {
        far.push(far.last().map_or(hi, |f| hi.max(f)));
    }
    let mut out = vec![];
    for x in &a {
        let (xl, xh) = x.range(false);
        let (from, to) = (far.partition_point(|f| **f <= xl), ys.partition_point(|y| y.0.0 < xh));
        // when that stops the command, whoever asked for a plan finds out
        if !crate::work::more(16 + 4 * to.saturating_sub(from)) {
            return a;
        }
        for ((yl, yh), y) in ys.get(from..to).unwrap_or_default() {
            let lo = if xl >= *yl { &x.lo } else { &y.lo };
            let hi = if xh <= *yh { &x.hi } else { &y.hi };
            if (&xl).max(yl) < (&xh).min(yh) {
                out.push(Iv { lo: lo.clone(), hi: hi.clone() });
            }
        }
    }
    out
}

/// Does a filter compare strings?
fn wordy(m: &M) -> bool {
    match m {
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(wordy),
        M::Not(m) => wordy(m),
        M::Path(_, P::Cmp(_, v)) => worded(v),
        M::Path(_, P::In(v, _)) => v.iter().any(worded),
        M::Path(_, P::Elem(m)) => wordy(m),
        M::Expr(_) => true,
        _ => false,
    }
}
/// Does `m` (a condition every result meets) guarantee `want`?
pub fn implies(all: &[M], want: &M) -> bool {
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
static NOTHING: P = P::Cmp(Cmp::Eq, V::null());
/// Every simple path condition, looking into nested $and and $elemMatch.
/// Would an index on _id be used for this, if there were one?
pub fn along_id(m: &M) -> bool {
    let mut ps = vec![];
    preds(m.conjuncts(), &mut ps);
    ps.iter().any(|p| p.path == "_id" && bounds(p.p, None).is_some())
}
fn preds<'a>(m: &'a [M], out: &mut Vec<Pred<'a>>) {
    for m in m {
        match m {
            M::And(v) => preds(v, out),
            M::Or(v) if v.len() == 1 => preds(&v[..1], out),
            // a place in an array gives the item there as one value, so its own items have no keys
            // no index has a field without a name, and inside $elemMatch it is not the item itself
            M::Path(p, _) if p.s.is_empty() && !p.segs.is_empty() => {}
            M::Path(p, P::Elem(_)) if p.segs.last().is_some_and(|s| crate::query::seg_index(s).is_some()) => {}
            M::Path(p, P::Elem(inner)) => {
                let mut sub = vec![];
                preds(inner.conjuncts(), &mut sub);
                // nor have those of an array in an array
                for x in sub.into_iter().filter(|x| !x.path.is_empty() || x.elem.is_none()) {
                    let path = if x.path.is_empty() { p.s.clone() } else { format!("{}.{}", p.s, x.path) };
                    if !(x.path.is_empty() && matches!(x.p, P::Type(_))) {
                        out.push(Pred { path, p: x.p, elem: Some(x.elem.map_or((m, p.segs.len()), |(m, d)| (m, d + p.segs.len()))) });
                    }
                }
            }
            M::Path(p, x) => out.push(Pred { path: p.s.clone(), p: x, elem: None }),
            // the key of a missing field is that of null
            M::Not(m) if let Some((p, P::Exists)) = alone(m) => out.push(Pred { path: p.s.clone(), p: &NOTHING, elem: None }),
            _ => {}
        }
    }
}
/// Fields a filter reads and whether an index key can answer it: keys do not tell null from missing.
pub fn filter_fields(m: &M, out: &mut Vec<String>) -> bool {
    match m {
        M::True | M::False => true,
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().fold(true, |all, m| filter_fields(m, out) && all),
        M::Not(m) => filter_fields(m, out),
        M::Path(p, x) => {
            out.push(p.s.clone());
            !matches!(x, P::Exists | P::Elem(_) | P::Size(_) | P::Geo(..)) && !matches!(x, P::Type(t) if t.contains(&NULL))
        }
        M::Near(n) => {
            out.push(n.path.s.clone());
            false
        }
        M::Expr(_) | M::Where(_) | M::Sample(_) | M::Schema(_) | M::Text(_) | M::Part(_) | M::Span(..) => false,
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
    /// As in Plan.
    lead: Option<(usize, bool)>,
    /// What the filter says about each field of the keys.
    fields: Vec<Option<Vec<Iv>>>,
    /// As in Plan. None: it cannot answer a $near.
    near: Option<Vec<Vec<u8>>>,
    /// Nothing but a loose condition on its first field speaks for it.
    loose: bool,
    /// As in Access.
    skip: usize,
}
const MAX_RANGES: usize = 5000;
/// The same where one list of values makes them all, which are then no more than the client sent.
const MAX_VALUES: usize = 100_000;
/// How many keys to count at most before a sort is chosen or avoided.
const LOOK: usize = 5_000;
/// How many keys to count one by one before their number is only estimated.
const COUNT: usize = 1000;
/// The highest limit for which an index that gives the order is tried out: its first matches are held until there are enough.
pub const TRY: i64 = 1000;
/// How many documents to look for where there is no limit: those of a first batch.
pub const FIRST: i64 = 101;

/// The ways an index can serve a query.
fn candidates<'a>(i: &'a Index, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Vec<Cand<'a>> {
    match &i.def.kind {
        Kind::Plain | Kind::Hashed => candidate(i, &i.def.key, None, 0, all, ps, sort).into_iter().collect(),
        Kind::Wild(w) => wild_candidates(i, w, all, ps, sort),
        Kind::Text(_) => vec![],
        Kind::Geo(g) => geo_candidate(i, g, all, ps, sort).into_iter().collect(),
    }
}
fn geo_candidate<'a>(i: &'a Index, g: &Geo, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Option<Cand<'a>> {
    let place = |p: &str| iter(&i.def.key_doc).any(|e| e.key == p.as_bytes() && is_place(&e));
    // documents without any place are not in the index, so there must be a condition on one
    if !i.def.key.iter().any(|(p, _)| place(&p.s) && places(g, p, all, ps).is_some()) {
        return None;
    }
    // nor does the order of the cells mean anything
    let mut c = candidate(i, &i.def.key, None, 0, all, ps, if sort.iter().any(|(p, _)| place(&p.s)) { &[] } else { sort })?;
    if sort.iter().any(|(p, _)| place(&p.s)) || g.flat() {
        c.sorted = sort.is_empty().then_some(false);
    }
    Some(c)
}
/// The keys that a place can have which meets the conditions on it.
fn places(g: &Geo, path: &Path, all: &[M], ps: &[Pred]) -> Option<Vec<Iv>> {
    let iv = |v: Vec<[Vec<u8>; 2]>| v.into_iter().map(|[a, b]| Iv { lo: (a, true), hi: (b, true) }).collect();
    if let Some(v) = all.iter().find_map(M::near).filter(|n| n.path == *path).and_then(|n| g.around(n, n.max)) {
        return Some(iv(v));
    }
    ps.iter().filter(|p| p.path == path.s).find_map(|p| if let P::Geo(s, within) = p.p { g.cover(s, *within) } else { None }).map(iv)
}
/// One way for each path with a condition, as if there were an index on just that path.
fn wild_candidates<'a>(i: &'a Index, w: &Wild, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Vec<Cand<'a>> {
    let mut out: Vec<Cand> = vec![];
    let (before, after) = (&i.def.key[..w.at], &i.def.key[w.at + 1..]);
    let has_array = |path: &str| i.paths.iter().any(|a| path == &**a || path.strip_prefix(&**a).is_some_and(|r| r.starts_with('.')));
    let mut tried: Vec<&str> = vec![];
    // documents have no key of their own, only what is in them has; an array would be looked for by its first item
    let inner = |v: &V| v.t == DOC || v.t == ARRAY && iter(&v.b).next().is_some_and(|x| x.t == DOC);
    let whole = |p: &P| match p {
        P::Cmp(Cmp::Eq, v) => inner(v),
        P::Cmp(_, v) => v.t == DOC,
        P::In(v, _) => v.iter().any(inner),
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
        // what is asked of the items of an array is not asked of what is missing
        let deep = path.segs.len();
        let inside = |x: &Pred| x.elem.is_some_and(|e| e.1 == deep);
        let mine = || ps.iter().filter(|x| x.path == p.path && (!x.p.test(&El::MISSING) || inside(x)));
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
/// For a hint: a path with numbers in it, which in arrays are places that the keys do not hold. All that is under the
/// path without such numbers is then looked at.
fn numbered<'a>(i: &'a Index, w: &Wild, ps: &[Pred]) -> Option<Cand<'a>> {
    if w.at > 0 {
        return None;
    }
    let number = |s: &str| crate::query::seg_index(s.as_bytes()).is_some();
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
/// `wild`: the paths to look under in a wildcard index, and whether arrays are on them. They stand in for the first field
/// of `key` named $_path. `skip`: as in Access.
fn candidate<'a>(i: &'a Index, key: &[(Path, bool)], wild: Option<(Vec<Iv>, bool)>, skip: usize, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Option<Cand<'a>> {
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
    let mut weak = false;
    for (n, (path, _)) in key.iter().enumerate() {
        if on_path == Some(n) {
            fields.push(wild.as_ref().map(|w| w.0.clone()));
            elems.push(None);
            continue;
        }
        if let Kind::Geo(g) = &i.def.kind {
            let place = iter(&i.def.key_doc).nth(n).is_some_and(|e| is_place(&e));
            if place || g.flat() {
                fields.push(if place { places(g, path, all, ps) } else { None });
                elems.push(None);
                continue;
            }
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
                Some((a, _)) if points(&b) <= points(&a) => (b, p.elem),
                Some(a) => a,
            });
        }
        if wild.is_none() && matches!(i.def.kind, Kind::Plain) && !numbered && (iv.is_none() || arrays(n) == 0) {
            for b in all.iter().filter_map(|m| loose(m, &path.s, i, multikey)) {
                if shared(None) {
                    break;
                }
                weak |= n == 0 && iv.is_none();
                iv = Some(match iv {
                    None => (b, None),
                    Some((a, e)) if arrays(n) == 0 => (both(a, &b), e),
                    Some(a) => a,
                });
            }
        }
        let (f, e) = iv.unzip();
        fields.push(f);
        elems.push(e.flatten());
    }
    if i.def.sparse && !matches!(i.def.kind, Kind::Geo(_)) {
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
    let mut single = vec![false; skip]; // fields fixed to one value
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
    let mut bound = skip;
    let mut ranges: Option<Vec<Range>> = None;
    let mut near = None;
    let around = if matches!(i.def.kind, Kind::Geo(_)) { all.iter().find_map(M::near).map(|n| &n.path) } else { None };
    for ((path, desc), iv) in key.iter().zip(&fields).skip(skip) {
        if around == Some(path) && !cut && near.is_none() {
            near = Some(pre.clone());
        }
        let Some(iv) = iv else { break };
        if cut {
            break; // nothing after a key's cut can narrow it
        }
        bound += 1;
        if iv.is_empty() {
            return Some(Cand { i, key_doc: None, dedup: false, ranges: vec![], bound: 99, sorted: Some(false), lead: None, fields, near: None, loose: false, skip: 0 });
        }
        if iv.iter().all(Iv::is_point) && (pre.len() * iv.len() <= MAX_RANGES || pre.len() == 1 && wild.is_none() && apart(i, &pre[0], iv, *desc)) {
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
    if near.is_none() && key.iter().any(|k| Some(&k.0) == around) && key.first().is_some_and(|k| Some(&k.0) == around || ps.iter().any(|p| p.path == k.0.s)) {
        near = Some(vec![]);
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
    let merged = merge(ranges);
    // Does walking the index give the wanted order?
    let fixed = |n: usize| single.get(n) == Some(&true);
    let mut sorted = None;
    let mut lead = None;
    // The first key met of a document with arrays must be the one it is sorted by, so no key of it may be left out.
    let whole = || {
        let sort_on = |p: &Path| sort.iter().any(|(q, _)| q.s == p.s);
        matches!(i.def.kind, Kind::Plain)
            && key.iter().enumerate().filter(|(n, (p, _))| arrays(*n) != 0 && sort_on(p)).all(|(n, (p, _))| {
                fields[n].is_none()
                    && key.iter().enumerate().all(|(k, (q, _))| {
                        let steps = q.segs.iter().zip(&p.segs).take_while(|(a, b)| a == b).count();
                        fields[k].is_none() || arrays(k) & arrays(n) & ((2u64 << steps.min(62)) - 1) == 0
                    })
            })
    };
    if !i.cut && same && (!multikey || whole()) {
        let mut back = None;
        let mut n = 0;
        let mut gives = |(p, desc): &(Path, bool)| {
            if key.iter().enumerate().any(|(k, (q, _))| q.s == p.s && fixed(k)) {
                return true;
            }
            while n < key.len() && fixed(n) {
                n += 1;
            }
            let Some((q, d)) = key.get(n) else { return false };
            n += 1;
            q.s == p.s && *back.get_or_insert(d != desc) == (d != desc)
        };
        match sort.iter().position(|s| !gives(s)) {
            None => sorted = Some(back.unwrap_or(false)),
            Some(n) => lead = back.filter(|_| n > 0 && !multikey && matches!(i.def.kind, Kind::Plain)).map(|b| (n, b)),
        }
    }
    Some(Cand { i, key_doc: None, dedup: i.multikey, ranges: merged, bound, sorted, lead, fields, near, loose: weak, skip })
}
/// Do so many values lie so far apart in the index that looking each up is faster than reading all between them?
fn apart(i: &Index, before: &[u8], iv: &[Iv], desc: bool) -> bool {
    let ends = |x: &Iv| x.range(desc);
    let (Some(lo), Some(hi)) = (iv.iter().map(|x| ends(x).0).min(), iv.iter().map(|x| ends(x).1).max()) else { return false };
    let most = iv.len() * 10;
    iv.len() <= MAX_VALUES && matches!(i.def.kind, Kind::Plain) && i.tree.count(&[before, &lo].concat(), &[before, &hi].concat(), most) == most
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
    for (lo, hi) in r {
        // finding a range costs something too
        n += i.tree.count(lo, hi, max - n) + 1;
        if n >= max {
            return max;
        }
    }
    n
}

/// Do the keys of each range alone come in the order of a sort, as where several values of the first fields are asked for and the
/// sort is by the next? The first documents of each range then have the first of all among them. Some(true): read backwards.
/// None also where it is not certain.
pub fn legs(i: &Index, ranges: &[Range], sort: &[(Path, bool)]) -> Option<bool> {
    const MOST: usize = 1000;
    let key = &i.def.key;
    let numbered = |p: &Path| p.segs.iter().any(|s| crate::query::seg_index(s).is_some());
    if sort.is_empty() || !(2..=MOST).contains(&ranges.len()) || !matches!(i.def.kind, Kind::Plain) || i.multikey || i.cut || !collation::same(i.def.rule, collation::current()) || key.iter().any(|(p, _)| numbered(p)) {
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
    let fits = n > 0 && rest.into_iter().all(|(p, desc)| next.next().is_some_and(|(q, d)| q.s == p.s && *back.get_or_insert(d != desc) == (d != desc)));
    fits.then(|| back.unwrap_or(false))
}
/// About how many keys the ranges hold.
fn size(i: &Index, r: &[Range]) -> usize {
    let n = count(i, r, COUNT);
    if n < COUNT {
        return n;
    }
    // of very many ranges some tell enough about the others
    let step = r.len().div_ceil(64);
    let (some, n) = r.iter().step_by(step).fold((0, 0), |(k, n), (lo, hi)| (k + 1, n + i.tree.guess(lo, hi) + 1));
    (n * r.len() / some).max(COUNT)
}
/// What it takes, in documents of a scan, to read `keys` keys (see size) in so many ranges: to find a range takes about a quarter of what
/// reading a document does.
fn effort(keys: usize, ranges: usize) -> usize {
    keys.saturating_sub(ranges - ranges / 4)
}
/// The same as size() for a whole plan.
fn reads(d: &Data, a: &Access) -> usize {
    match a {
        Access::Ids(v) => v.len(),
        Access::Index { name, ranges, .. } => d.ready().chain(d.by_id.as_deref()).find(|i| i.def.name == *name).map_or(0, |i| size(i, ranges)),
        Access::Or(v) => v.iter().map(|a| reads(d, a)).sum(),
        Access::Records(v) => v.len(),
        Access::Scan { .. } | Access::Text(_) => d.ids.count as usize,
    }
}
/// How many of the `keys` that are in the wanted order come before enough of the `hits` have been met, if those lie evenly among them.
fn walk(keys: usize, hits: usize, limit: i64) -> usize {
    if keys as i64 / 4 <= limit {
        return keys;
    }
    ((limit as f64 * (keys as f64 / hits.max(1) as f64).max(4.0)) as usize).clamp(8, keys)
}
/// Looks for an index whose first fields have no condition but a later one has. Between the keys of one value of the first fields
/// and those of the next it can hop, which pays off when these fields have few values. They are counted here, as nothing
/// else tells how many there are. `best` is what would be read otherwise: all of an index, or None for all documents.
fn skipping<'a>(d: &'a Data, w: &Want, all: &[M], ps: &[Pred], best: Option<&Cand>, may: &dyn Fn(&Index) -> bool) -> Option<Cand<'a>> {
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
    if rows < 1000 || best.is_none() && crate::params::NO_SCAN.load(std::sync::atomic::Ordering::Relaxed) {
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
/// Without a filter: does the index, which gives the order but for the last fields of the sort, have few keys up to the last
/// document wanted, with all those that are equal to it in the first fields? These are read one by one, all over the log.
fn leads(d: &Data, c: &Cand, w: &Want) -> bool {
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
/// Is there any condition that might narrow this field of an index?
fn mentioned(all: &[M], ps: &[Pred], path: &str) -> bool {
    ps.iter().any(|p| p.path == path) || all.iter().any(|m| mentions(m, path))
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
    /// The caller wants to know the scores of a `$text`.
    pub scored: bool,
    /// An index may be used although its first fields have no condition.
    pub skips: bool,
    /// An index may be read just until the first of the sort's fields change, see `Plan::lead`.
    pub leads: bool,
}

/// The field a $geoNear without a key means, that of the only 2d index, or else of the only 2dsphere one.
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
fn not_natural(w: &Want) -> Res<()> {
    let natural = |e: &El| e.t == DOC && get(e.v, b"$natural").is_some();
    if w.hint.is_some_and(natural) {
        return bad("geoNear expression not allowed with $natural hint");
    }
    if w.sort.first().is_some_and(|s| s.0.s == "$natural") {
        return bad("geoNear expression not allowed with $natural sort order");
    }
    Ok(())
}

pub fn choose(d: &Data, w: &Want) -> Res<Choice> {
    if w.filter.near().is_some() {
        not_natural(w)?;
    }
    let c = pick(d, w)?;
    crate::work::check()?;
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
                None => err(291, "error enumerating plans for query: planner returned error :: caused by :: failed to use text index to satisfy $text query (if text index is compound, are equality predicates given for all prefix fields?)"),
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
    let may = |name: &str, key: &[u8]| w.only.is_none_or(|o| crate::state::allows(o, name, key));
    if let Some(back) = w.only.and_then(|o| o.iter().filter(|v| v.t == DOC).find_map(|v| get(&v.b, b"$natural"))) {
        return ready(Access::Scan { back: back.as_i64().is_some_and(|n| n < 0) }, w.sort.is_empty());
    }
    if let Some(h) = w.hint.filter(|_| w.only.is_none()) {
        if w.bounds.is_some() && h.t == DOC && get(h.v, b"$natural").is_some() {
            return err(291, "error enumerating plans for query: planner returned error :: caused by :: min and max are incompatible with $natural");
        }
        let named = |i: &&Index| !i.def.hidden && El { t: DOC, key: b"", v: &i.def.key_doc }.same(h);
        if h.t == DOC
            && let (Some(a), Some(b)) = (d.ready().find(named), d.ready().filter(named).nth(1))
        {
            let show = |i: &Index| format!("kp: {}{} name: '({}, )' io: {}", crate::spec::shown(&i.def.key_doc), if i.def.sparse { " sparse" } else { "" }, i.def.name, crate::spec::shown(&i.def.to_doc()));
            return err(27, format!("error enumerating plans for query: planner returned error :: caused by :: Hint matched multiple indexes, must hint by index name. Matched: {} and {}", show(a), show(b)));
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
    if wants_id && (w.only.is_none() || may("_id_", &crate::store::id_key())) && !crate::work::crowded() && !d.by_id.as_ref().is_some_and(|i| i.done()) && (d.ids.count > 200 || hinted.is_some()) {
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
    let expr = w.filter.has_expr();
    if hinted.is_none() && w.only.is_none() && (w.limit == 0 || sorts) && d.ids.count > 1000 && expr && !crate::params::NO_SCAN.load(std::sync::atomic::Ordering::Relaxed) {
        // null and lists that an expression implies are often met by most documents (deletedAt: null), which a scan gives in half the time
        const PART: usize = 3;
        // (but what is asked of later fields may leave few documents to look at)
        let broad = |c: &Cand| c.bound == 1 && c.fields.iter().skip(1).all(Option::is_none) && matches!(c.fields.first(), Some(Some(v)) if v.iter().all(Iv::is_point) && !matches!(&v[..], [x] if x.lo.0 != [5]));
        // where another index would have to do it, it is no scan that this makes way for
        if !c.iter().any(|c| !c.loose && c.bound > 0 && !broad(c)) {
            c.retain(|c| !broad(c) || sorts && (c.sorted.is_some() || w.limit > 0 && c.lead.is_some()) || effort(size(c.i, &c.ranges), c.ranges.len()) < d.ids.count as usize / PART);
        }
    }
    if hinted.is_none() && c.iter().any(|c| c.loose) {
        // reading most of an index and then the documents takes longer than reading just those, unless there are few
        const FEW: usize = 1100;
        const PART: usize = 10;
        // (what an expression implies may leave so many documents that a loose condition can do better)
        const MANY: usize = 500;
        let firm = c.iter().any(|c| !c.loose && c.bound > 0 && !(expr && size(c.i, &c.ranges) >= MANY));
        let max = if w.limit > 0 && !sorts { (w.limit as usize).saturating_mul(8).clamp(8, FEW) } else { FEW };
        // the scan stops early where there is a limit, but so does the index, and after fewer documents
        let worth = |c: &Cand| !firm && (d.ids.count <= 100 || count(c.i, &c.ranges, max) < max || size(c.i, &c.ranges) < d.ids.count as usize / PART);
        c.retain(|c| !c.loose || sorts && c.sorted.is_some() || w.fields.is_some() && covers(c.i, w) || worth(c));
    }
    if let (Some((i, x)), true) = (wild, c.is_empty()) {
        c.extend(numbered(i, x, &ps));
    }
    let either = wild.is_some() && c.is_empty() && all.iter().any(|m| matches!(m, M::Or(_)));
    if hinted.is_none() || either {
        c.retain(|c| c.bound > 0 || c.near.is_some() || sorts && c.sorted.is_some() || w.fields.is_some() && covers(c.i, w) || w.leads && leads(d, c, w));
    } else if c.is_empty() && d.ready().any(|i| Some(&i.def.name) == hinted.as_ref() && !matches!(i.def.kind, Kind::Plain | Kind::Hashed | Kind::Text(_) | Kind::Geo(_))) {
        let why = if wild.is_some() { "$hint: refusing to build whole-index solution, because it's a wildcard index" } else { "No query solutions" };
        return err(291, format!("error enumerating plans for query: planner returned error :: caused by :: {why}"));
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
            return err(291, "error enumerating plans for query: planner returned error :: caused by :: unable to find index for $geoNear query");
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
    // or where only what an expression implies speaks for another index, if they need fewer documents
    const SOME: usize = 200;
    let ored = expr && hinted.is_none() && all.iter().any(|m| matches!(m, M::Or(_)));
    let weak = best.as_ref().filter(|b| ored && b.bound > 0 && (!sorts || b.sorted.is_none())).map(|b| (b, size(b.i, &b.ranges)));
    let weak = weak.filter(|(b, n)| *n > SOME || b.loose && all.iter().any(|m| matches!(m, M::Span(..)))).map(|x| x.1);
    let mut refused = None;
    if (weak.is_some() || best.as_ref().is_none_or(|b| b.bound == 0)) && (hinted.is_none() || either) {
        for m in all {
            let M::Or(v) = m else { continue };
            if text && !m.has_text() {
                continue;
            }
            // planning a branch takes about as long as reading so many documents, and one more for each value of the lists beside the $or
            const EACH: usize = 8;
            let each = || EACH + all.iter().map(|m| if let M::Path(_, P::In(v, _)) = m { v.len() } else { 0 }).sum::<usize>();
            if v.len() > 1000 || w.filter.weight() > 5000 || weak.is_some_and(|n| v.len() * each() > n) {
                continue; // planning would cost more than it saves
            }
            let (mut subs, mut found) = (vec![], 0);
            // Alternatives out of an expression can overlap, or be met by most documents, each of which is then looked at several times.
            // With more to read than this the $or is of no use, and the rest of it is not planned.
            let guarded = !text && hinted.is_none() && w.only.is_none() && expr && !crate::params::NO_SCAN.load(std::sync::atomic::Ordering::Relaxed);
            let all_of_it = d.ids.count as usize / if d.ids.count > 1000 && (w.limit == 0 || sorts) { 3 } else { 1 };
            let most = if guarded { all_of_it } else { usize::MAX }.min(weak.map_or(usize::MAX, |n| n.saturating_sub(1)));
            let mut total = 0;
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
                let plan = choose(d, &Want { filter: &M::And(f), sort: &[], limit: 0, hint: w.hint, fields: None, only: w.only, nulls: false, bounds: None, scored: w.scored, skips: false, leads: false });
                // the index hinted at may not do for this $or, but for another one
                if either && plan.as_ref().is_err_and(|e| e.code == 291) {
                    refused = refused.or(plan.err());
                    break;
                }
                match plan? {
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
                if most < usize::MAX {
                    total += subs[had..].iter().map(|a| effort(reads(d, a), if let Access::Index { ranges, .. } = a { ranges.len() } else { 0 })).sum::<usize>();
                    if total > most && best.as_ref().is_none_or(|b| b.sorted.is_none()) {
                        break;
                    }
                }
            }
            if found == v.len() {
                if v.len() > WAYS {
                    drop_contained(&mut subs);
                }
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
                if total > most {
                    continue;
                }
                return ready(access, !sorts);
            }
        }
    }
    if let Some(e) = refused {
        return Err(e);
    }
    if text {
        return err(291, "error processing query: planner returned error :: caused by :: Failed to produce a solution for TEXT under OR - other non-TEXT clauses under OR have to be indexed as well.");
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
/// Leaves out the branches of an $or whose keys others read anyway, as of {a: 1, b: {$gt: 5}} beside {a: 1, b: {$gt: 3}}: the whole filter is
/// tested on every document, so nothing is lost. Not where conditions are tested on the keys, which are those of one branch.
fn drop_contained(v: &mut Vec<Access>) {
    let mut all: Vec<(&str, &[u8], &Range, usize)> = vec![];
    for (n, a) in v.iter().enumerate() {
        if let Access::Index { name, ranges, skip: 0, on_key: None, seek: None, key_doc, .. } = a {
            all.extend(ranges.iter().map(|r| (&name[..], &key_doc[..], r, n)));
        }
    }
    // of those that begin at the same key the longest comes first, so that one that lies in any other lies in the one that reaches farthest
    all.sort_unstable_by(|a, b| (a.0, a.1, &a.2.0, &b.2.1, a.3).cmp(&(b.0, b.1, &b.2.0, &a.2.1, b.3)));
    let mut needed: Vec<bool> = v.iter().map(|a| !matches!(a, Access::Index { skip: 0, on_key: None, seek: None, ranges, .. } if !ranges.is_empty())).collect();
    let mut far: Option<(&str, &[u8], &Range, usize)> = None;
    for x in all {
        if far.is_none_or(|f| (f.0, f.1) != (x.0, x.1) || x.2.1 > f.2.1) {
            needed[x.3] = true;
            far = Some(x);
        }
    }
    let mut needed = needed.into_iter();
    v.retain(|_| needed.next().unwrap());
}
/// Where the matches lie in an index that is read for its order, when each branch of an $or says something of the next field of
/// its keys, as in the usual way to ask for the next page: {$or: [{a: {$gt: x}}, {a: x, _id: {$gt: y}}]}. Gives that field, what
/// all branches together allow it to be, and the ranges. This only leaves out keys that no match has, so it changes no choice
/// between plans. Not for fields with arrays, whose items may meet different branches.
fn trim(c: &Cand, all: &[M]) -> Option<(usize, Vec<Iv>, Vec<Range>)> {
    let i = c.i;
    if !matches!(i.def.kind, Kind::Plain) || i.cut || c.skip > 0 || c.ranges.is_empty() || !all.iter().any(|m| matches!(m, M::Or(_))) {
        return None;
    }
    let mut before = vec![];
    let mut n = 0;
    while let Some([x]) = c.fields.get(n)?.as_deref()
        && x.is_point()
    {
        before.extend(x.range(i.def.key[n].1).0);
        n += 1;
    }
    let (path, desc) = i.def.key.get(n)?;
    if c.bound > n + 1 || before.len() > MAX_KEY / 2 || i.arrays.get(n).is_some_and(|a| *a != 0) || path.segs.iter().any(|s| crate::query::seg_index(s).is_some()) {
        return None;
    }
    let few = |p: &Pred| !matches!(p.p, P::In(v, _) if v.len() > 100);
    let branch = |m: &M| {
        let mut ps = vec![];
        preds(m.conjuncts(), &mut ps);
        ps.iter().filter(|p| p.path == path.s && p.elem.is_none() && few(p)).filter_map(|p| bounds(p.p, i.def.rule)).reduce(|a, b| both(a, &b))
    };
    // A page is asked for with a few branches, and to look at very many would take longer than it may save. One $or will do: what
    // several allow together can be as many ranges as there are ways to take one branch of each.
    let ors = all.iter().filter_map(|m| if let M::Or(v) = m { Some(v) } else { None }).filter(|v| v.len() <= 100);
    let mut allowed = ors.filter_map(|v| {
        let mut iv = vec![];
        for b in v {
            iv.extend(branch(b)?);
            if iv.len() > 1000 {
                return None;
            }
        }
        Some(iv)
    });
    let allowed = allowed.next()?;
    let iv = match &c.fields[n] {
        Some(own) if own.len() * allowed.len() > 1000 => return None,
        Some(own) => both(own.clone(), &allowed),
        None => allowed,
    };
    if iv.is_empty() {
        return None;
    }
    let mut ranges: Vec<Range> = vec![];
    let mut each: Vec<Range> = iv.iter().map(|x| x.range(*desc)).collect();
    each.sort();
    for (lo, hi) in each {
        if lo.len().max(hi.len()) > MAX_KEY / 2 {
            return None; // longer ones would have to be cut as the keys are
        }
        let (lo, hi) = ([&before[..], &lo].concat(), [&before[..], &hi].concat());
        match ranges.last_mut() {
            Some(l) if lo <= l.1 => l.1 = hi.max(std::mem::take(&mut l.1)),
            _ => ranges.push((lo, hi)),
        }
    }
    Some((n, iv, ranges))
}
/// More alternatives than this in an $or aren't looked for in the keys.
const WAYS: usize = 8;
/// What a filter asks of the fields that did not narrow the ranges, because one before them may have many values. Only of those without
/// arrays: when one key of a document fails, all do, so that passing over them does not change which of its keys is met first.
fn seeks(b: &Cand, all: &[M]) -> Option<Box<Seek>> {
    // with fewer keys than this, reading them all takes no longer than finding out
    const MANY: usize = 256;
    // these would take longer to go through than they save, and memory
    const VALUES: usize = 100;
    fn flat<'a>(all: &'a [M], out: &mut Vec<&'a M>) {
        for m in all {
            if let M::And(v) = m { flat(v, out) } else { out.push(m) }
        }
    }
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
/// Sorted ranges, those that touch as one, so that no key is read twice.
fn merge(ranges: Vec<Range>) -> Vec<Range> {
    let mut merged: Vec<Range> = vec![];
    for r in ranges {
        match merged.last_mut() {
            Some(l) if r.0 < l.1 => l.1 = r.1.max(std::mem::take(&mut l.1)),
            _ => merged.push(r),
        }
    }
    merged
}
/// How the documents are reached through an index.
fn reach(b: Cand, w: &Want, all: &[M]) -> Access {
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
        (!v.is_empty() && (0..b.i.def.key.len()).all(|n| b.i.readable(n, w.nulls).is_some())).then(|| {
            let mut m = Box::new(M::And(v));
            m.quick_first();
            m
        })
    };
    let seek = seeks(&b, all);
    Access::Index { name: b.i.def.name.clone(), dedup: b.dedup, ranges: b.ranges, skip: b.skip, back: !w.sort.is_empty() && b.sorted == Some(true), covered, on_key, seek, key_doc: b.key_doc.unwrap_or_else(|| b.i.def.key_doc.clone()) }
}
/// The part of an index between find's min and max.
fn between(d: &Data, w: &Want, hint: Option<&str>, b: &[Vec<u8>; 2]) -> Res<Choice> {
    let why = "error enumerating plans for query: planner returned error :: caused by :: ";
    let Some(name) = hint else { return err(291, format!("{why}When using min()/max() a hint of which index to use must be provided")) };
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
fn mentions(m: &M, path: &str) -> bool {
    match m {
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(|m| mentions(m, path)),
        M::Not(m) => mentions(m, path),
        M::Path(p, _) => p.s == path,
        _ => false,
    }
}
/// Does a filter look for null? The documents have to tell that from a missing field.
fn null(m: &M) -> bool {
    match m {
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(null),
        M::Path(_, P::Cmp(_, v)) => v.t == NULL,
        M::Path(_, P::In(v, _)) => v.iter().any(|v| v.t == NULL),
        _ => false,
    }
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
    // For find it is the plan alone that decides, as a missing field then shows as null.
    // What a key can't give back is taken from its document.
    if w.nulls && matches!(i.def.kind, Kind::Plain) {
        // without a condition on the first field the filter is left to the documents
        let bound = matches!(w.filter, M::True) || i.def.key.first().is_some_and(|(p, _)| mentions(w.filter, &p.s));
        return bound && i.def.rule.is_none() && !null(w.filter) && need.iter().all(|f| i.def.key.iter().any(|(p, _)| p.s == *f));
    }
    need.iter().all(|f| i.def.key.iter().enumerate().any(|(n, (p, _))| p.s == *f && p.segs.len() == 1 && i.readable(n, w.nulls).is_some())) && (0..i.def.key.len()).all(|n| i.readable(n, w.nulls).is_some())
}

/// The bounds of an index scan, for explain.
pub struct Shown {
    fields: Vec<(String, bool, Option<Vec<Iv>>)>,
    /// The values the bounds were made of.
    values: HashMap<Vec<u8>, V<'static>>,
    rule: Rule,
    sparse: bool,
    multikey: bool,
    /// The fields that hold places in a geo index, and how many bits a coordinate has in a 2d one.
    cells: Option<(Vec<String>, Option<u32>)>,
    pub ranges: Vec<Range>,
}
/// Works out again how `filter` narrows the keys that `key_doc` describes. `skip` and `read`, its ranges: as in Access.
pub fn shown(i: &Index, filter: &M, key_doc: &[u8], skip: usize, read: &[Range]) -> Shown {
    fn values(m: &M, rule: Rule, out: &mut HashMap<Vec<u8>, V<'static>>) {
        let mut add = |v: &V| {
            let mut one = |e: &El| collation::under(rule, || out.insert(Iv::point(e).lo.0, V::new(e.t, e.v)));
            one(&v.el());
            if v.t == ARRAY {
                one(&iter(&v.b).next().unwrap_or(El { t: UNDEF, key: b"", v: b"" }));
            }
        };
        match m {
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter().for_each(|m| values(m, rule, out)),
            M::Not(m) | M::Path(_, P::Elem(m)) => values(m, rule, out),
            M::Path(_, P::Cmp(_, v)) | M::Span(_, _, v) => add(v),
            M::Path(_, P::In(v, r)) => {
                v.iter().for_each(add);
                r.iter().for_each(|r| begin(r, out));
            }
            M::Path(_, P::Regex(r, v)) => {
                add(v);
                begin(r, out);
            }
            _ => {}
        }
    }
    fn begin(r: &Regex, out: &mut HashMap<Vec<u8>, V<'static>>) {
        if let Some(s) = &r.prefix {
            let last = String::from_utf8_lossy(&after(s.as_bytes())).into_owned();
            out.insert(after(&prefix(s)), V::str(&last));
            out.insert(prefix(s), V::str(s));
        }
    }
    let mut out = Shown { fields: vec![], values: HashMap::new(), rule: i.def.rule, sparse: i.def.sparse, multikey: i.multikey, cells: None, ranges: vec![] };
    if let Kind::Geo(g) = &i.def.kind {
        out.cells = Some((iter(&i.def.key_doc).filter(is_place).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect(), g.bits()));
    }
    values(filter, i.def.rule, &mut out.values);
    out.values.insert(least().lo.0, V::f64(f64::NEG_INFINITY));
    let mut ps = vec![];
    preds(filter.conjuncts(), &mut ps);
    let mut c = candidates(i, filter.conjuncts(), &ps, &[]).into_iter().find(|c| c.key_doc.as_deref().unwrap_or(&i.def.key_doc) == key_doc);
    if let Some(c) = &mut c
        && c.ranges != read
        && let Some((n, iv, ranges)) = trim(c, filter.conjuncts()).filter(|t| t.2 == read)
    {
        (c.fields[n], c.ranges) = (Some(iv), ranges);
    }
    // without a condition on the first field the whole index is read, unless it is skipped
    let mut fields = c.as_mut().map_or(vec![], |c| std::mem::take(&mut c.fields));
    fields = if fields.get(skip).is_some_and(Option::is_some) { fields } else { vec![] };
    let mut fields = fields.into_iter();
    out.ranges = c.map_or(vec![], |c| c.ranges);
    out.fields = iter(key_doc).map(|e| (String::from_utf8_lossy(e.key).into_owned(), e.is_num() && e.as_f64() < 0.0, fields.next().flatten())).collect();
    out
}
/// The ends of an interval, and whether they belong to it.
type Ends = (V<'static>, bool, V<'static>, bool);
impl Shown {
    /// The paths under which a wildcard index is read, which stand there as they are.
    fn path(iv: &Iv) -> Ends {
        let k = iv.lo.0.get(1..).unwrap_or(&[]);
        let text = |k: &[u8]| V::str(&String::from_utf8_lossy(k));
        match k.strip_suffix(b"\0") {
            Some(k) => (text(k), true, text(k), true),
            None => (text(k), true, text(&after(k)), false),
        }
    }
    fn cell(iv: &Iv, bits: Option<u32>) -> Ends {
        let one = |k: &[u8], end: u64| match k.get(1..9) {
            None => V::new(if end == 0 { MINKEY } else { MAXKEY }, &[]),
            Some(k) => crate::geokeys::cell_value(u64::from_be_bytes(k.try_into().unwrap()) ^ 1 << 63, bits, end),
        };
        (one(&iv.lo.0, 0), true, one(&iv.hi.0, u64::MAX), true)
    }
    fn ends(&self, iv: &Iv) -> Option<Ends> {
        let oid = |b: u8| V::new(OID, &[b; 12]);
        let of = |c: u8| match c {
            1 => (V::new(MINKEY, &[]), V::new(MINKEY, &[]), true),
            5 => (V::null(), V::null(), true),
            10 => (V::f64(f64::NEG_INFINITY), V::f64(f64::INFINITY), true),
            15 => (V::str(""), V::new(DOC, EMPTY), false),
            20 => (V::new(DOC, EMPTY), V::new(ARRAY, EMPTY), false),
            25 => (V::new(ARRAY, EMPTY), V::new(BIN, &[0; 5]), false),
            30 => (V::new(BIN, &[0; 5]), oid(0), false),
            35 => (oid(0), oid(255), true),
            40 => (V::bool(false), V::bool(true), true),
            45 => (V::date(i64::MIN), V::date(i64::MAX), true),
            47 => (V::new(TS, &[0; 8]), V::new(TS, &[255; 8]), true),
            _ => (V::new(MINKEY, &[]), V::new(MAXKEY, &[]), true),
        };
        let known = |k: &[u8]| self.values.get(k).map_or(V::missing(), |v| V::new(v.t, &v.b));
        let (mut lo, lo_in) = match iv.lo.0[..] {
            [c] if iv.lo.1 => (of(c).0, true),
            [c] => (of(c).1, !of(c).2),
            _ => (known(&iv.lo.0), iv.lo.1),
        };
        let (hi, hi_in) = if iv.hi.0.len() == 1 {
            let (first, last, whole) = of(iv.hi.0[0]);
            if iv.hi.1 { (last, whole) } else { (first, false) }
        } else {
            (known(&iv.hi.0), iv.hi.1)
        };
        if iv.lo.0 == [10] && iv.hi.0 == [10] {
            lo = V::f64(f64::NAN);
        }
        let nan = |v: &V| v.t == DOUBLE && v.el().as_f64().is_nan();
        if nan(&hi) || nan(&lo) && lo_in && iv.lo.0.len() > 1 {
            return (if nan(&hi) { hi_in } else { lo_in }).then(|| (V::f64(f64::NAN), true, V::f64(f64::NAN), true));
        }
        if nan(&lo) && !lo_in || lo.el().same(&hi.el()) && !(lo_in && hi_in) {
            return None;
        }
        Some((lo, lo_in, hi, hi_in))
    }
    /// The intervals of each field, in the order of the scan.
    fn intervals(&self, back: bool) -> Vec<(&str, Vec<Ends>)> {
        let one = |(name, desc, iv): &(String, bool, Option<Vec<Iv>>)| {
            let mut v: Vec<Ends> = match iv {
                None => vec![(V::new(MINKEY, &[]), true, V::new(MAXKEY, &[]), true)],
                Some(iv) => {
                    let mut iv = iv.clone();
                    iv.sort_by(|a, b| a.range(false).cmp(&b.range(false)));
                    iv.dedup_by(|a, b| a.range(false) == b.range(false));
                    iv.iter().filter_map(|x| if name == "$_path" { Some(Shown::path(x)) } else if let Some((_, bits)) = self.cells.as_ref().filter(|c| c.0.contains(name)) { Some(Shown::cell(x, *bits)) } else { self.ends(x) }).collect()
                }
            };
            if *desc != back {
                v.reverse();
                v = v.into_iter().map(|(a, x, b, y)| (b, y, a, x)).collect();
            }
            v
        };
        self.fields.iter().map(|f| (&f.0[..], one(f))).collect()
    }
    pub fn bounds(&self, back: bool) -> Vec<u8> {
        let text = |v: &V| match v.t {
            STR if self.rule.is_some() => {
                let mut k = vec![];
                self.rule.unwrap().key(&v.el().text(), &mut k);
                format!("CollationKey(0x{})", crate::hash::hex(&k))
            }
            STR | SYMBOL => format!("\"{}\"", v.el().text()),
            DOUBLE if !v.el().as_f64().is_finite() => format!("{}", v.el().as_f64()).to_lowercase(),
            TS => format!("Timestamp({}, {})", rd32(&v.b[4..]), rd32(&v.b)),
            CODE => String::from_utf8_lossy(v.el().str_bytes()).into_owned(),
            BIN => format!("BinData({}, {})", v.b[4], crate::hash::hex(&v.b[5..]).to_uppercase()),
            _ => crate::expr::json(&v.el()),
        };
        let mut o = vec![];
        let d = o.begin();
        for (path, v) in self.intervals(back) {
            let all = v.iter().map(|(a, x, b, y)| V::str(&format!("{}{}, {}{}", if *x { '[' } else { '(' }, text(a), text(b), if *y { ']' } else { ')' })));
            o.raw(ARRAY, path.as_bytes(), &V::array(all).b);
        }
        o.end(d);
        o
    }
    /// The first and last key, when all keys between them count.
    pub fn ends_of_all(&self) -> Option<[(Vec<u8>, bool); 2]> {
        let mut out = [(vec![], true), (vec![], true)];
        let at = [out[0].0.begin(), out[1].0.begin()];
        let mut open = false;
        for (path, v) in self.intervals(false) {
            let [(a, x, b, y)] = &v[..] else { return None };
            let full = matches!((a.t, b.t), (MINKEY, MAXKEY) | (MAXKEY, MINKEY));
            if open && !full {
                return None;
            }
            open |= !a.el().same(&b.el());
            out[0].0.raw(a.t, path.as_bytes(), &a.b);
            out[1].0.raw(b.t, path.as_bytes(), &b.b);
            out[0].1 &= x;
            out[1].1 &= y;
        }
        for (o, at) in out.iter_mut().zip(at) {
            o.0.end(at);
        }
        Some(out)
    }
    /// Do the bounds alone see to this condition?
    pub fn sure(&self, m: &M) -> bool {
        let own = |path: &Path| self.fields.iter().find(|f| f.0 == path.s).and_then(|f| f.2.as_ref());
        let (p, x, not) = match m {
            M::Path(p, P::Exists) => return self.sparse && own(p).is_some(),
            M::Path(p, x) => (p, x, false),
            M::Not(m) if !self.multikey => match alone(m) {
                Some((p, x)) => (p, x, true),
                None => return false,
            },
            _ => return false,
        };
        let plain = |v: &V| !matches!(v.t, ARRAY | MINKEY | MAXKEY) && (not || v.t != NULL);
        if !match x {
            P::Cmp(_, v) => plain(v),
            P::In(v, r) => r.is_empty() && v.iter().all(plain),
            P::Regex(r, _) => !not && r.only_prefix && self.rule.is_none(),
            _ => false,
        } {
            return false;
        }
        let (Some(iv), Some(b)) = (own(p), if not { denied(x, self.rule) } else { bounds(x, self.rule) }) else { return false };
        let mut allowed: Vec<Range> = b.iter().map(|w| w.range(false)).collect();
        allowed.sort();
        // each with the furthest end so far
        for i in 1..allowed.len() {
            if allowed[i].1 < allowed[i - 1].1 {
                allowed[i].1 = allowed[i - 1].1.clone();
            }
        }
        let within = |v: &Iv| {
            let (lo, hi) = v.range(false);
            let n = allowed.partition_point(|r| r.0 <= lo);
            n > 0 && hi <= allowed[n - 1].1
        };
        iv.iter().all(within)
    }
}

/// The key of an index in text. The shell sends its numbers as doubles, but they read as whole ones.
fn key_text(key: &[u8]) -> String {
    let part = |e: El| {
        let v = if e.t == DOUBLE && e.as_f64().fract() == 0.0 { (e.as_f64() as i64).to_string() } else { crate::expr::json(&e) };
        format!("{}: {v}", String::from_utf8_lossy(e.key))
    };
    format!("{{ {} }}", iter(key).map(part).collect::<Vec<_>>().join(", "))
}
impl Access {
    /// "IXSCAN { a: 1 }", as the profiler and logs name plans.
    pub fn summary(&self) -> String {
        match self {
            Access::Ids(v) if v.len() == 1 => "IDHACK".into(),
            Access::Ids(_) => "IXSCAN { _id: 1 }".into(),
            Access::Scan { .. } | Access::Records(_) => "COLLSCAN".into(),
            Access::Index { key_doc, .. } => format!("IXSCAN {}", key_text(key_doc)),
            Access::Text(s) => format!("IXSCAN {}", key_text(&s.key_doc)),
            Access::Or(v) => v.iter().map(Access::summary).collect::<Vec<_>>().join(", "),
        }
    }
}
/// The only values a filter allows a path to have. None: it says nothing of the kind.
pub fn values_of(m: &M, path: &str) -> Option<Vec<V<'static>>> {
    let mut ps = vec![];
    preds(m.conjuncts(), &mut ps);
    ps.iter().filter(|p| p.path == path && p.elem.is_none()).find_map(|p| match p.p {
        P::Cmp(Cmp::Eq, v) => Some(vec![v.clone().owned()]),
        P::In(v, r) if r.is_empty() => Some(v.iter().map(|v| v.clone().owned()).collect()),
        _ => None,
    })
}
/// The ranges, as keys, in which a filter allows a path's value to be, where that is no array.
pub fn ranges_of(m: &M, path: &str) -> Option<Vec<Range>> {
    let mut ps = vec![];
    preds(m.conjuncts(), &mut ps);
    let all = ps.iter().filter(|p| p.path == path && p.elem.is_none()).filter_map(|p| bounds(p.p, None)).reduce(|a, b| both(a, &b))?;
    Some(all.iter().map(|i| i.range(false)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is left of an $or reads every key that all of it read, and nothing that is left could go too.
    #[test]
    fn branches_that_others_contain_are_left_out() {
        let mut n = 7u64;
        let mut some = |max: u64| {
            n = n.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (n >> 33) % max
        };
        let mut fewer = 0;
        for _ in 0..5000 {
            let mut v: Vec<Access> = vec![];
            for _ in 0..1 + some(6) {
                let mut ranges: Vec<Range> = (0..some(3)).map(|_| (some(9) as u8, some(5) as u8)).map(|(a, n)| (vec![a], vec![a + n, 1])).collect();
                ranges.sort();
                let on_key = (some(8) == 0).then(|| Box::new(M::True));
                v.push(Access::Index { name: ["x", "y"][some(2) as usize].into(), ranges: merge(ranges), skip: (some(8) == 0) as usize, back: false, dedup: false, covered: false, on_key, seek: None, key_doc: vec![] });
            }
            v.push(Access::Ids(vec![]));
            // the keys of plain branches, and the others as they are
            let keys = |v: &[Access]| {
                let (mut all, mut rest) = (std::collections::BTreeSet::new(), vec![]);
                for a in v {
                    match a {
                        Access::Index { name, ranges, skip: 0, on_key: None, .. } if !ranges.is_empty() => all.extend((0..20u8).filter(|k| ranges.iter().any(|(lo, hi)| *lo <= vec![*k] && vec![*k] < *hi)).map(|k| (name.clone(), k))),
                        a => rest.push(format!("{a:?}")),
                    }
                }
                (all, rest)
            };
            let had = v.clone();
            drop_contained(&mut v);
            assert_eq!(keys(&v), keys(&had), "{had:?}");
            fewer += (v.len() < had.len()) as usize;
        }
        assert!(fewer > 500, "{fewer}");
    }
}

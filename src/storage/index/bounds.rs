//! Which keys of an index can belong to documents that meet a condition.
use super::Index;
use crate::language::query::{Cmp, M, P, Path};
use crate::regexes::Regex;
use crate::types::bson::*;
use crate::types::collation::{self, Rule};

/// Half-open range of index keys.
pub type Range = (Vec<u8>, Vec<u8>);
/// Ways to match, of which a key has to meet one: that of a filter, or one for each branch of its $or.
pub type Seek = Vec<Vec<Test>>;

/// One bound in encoded form: every key starting with these bytes is on it.
#[derive(Clone, Debug)]
pub struct Iv {
    pub lo: (Vec<u8>, bool),
    pub hi: (Vec<u8>, bool),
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
    pub fn point(v: &El) -> Iv {
        let mut k = vec![];
        encode(v, &mut k);
        Iv { lo: (k.clone(), true), hi: (k, true) }
    }
    /// All values that sort like those of a type.
    pub fn class(c: u8) -> Iv {
        Iv { lo: (vec![c], true), hi: (vec![c], true) }
    }
    pub fn is_point(&self) -> bool {
        self.lo.0 == self.hi.0 && self.lo.0.len() > 1 || self.lo.0 == [5] && self.hi.0 == [5]
    }
    pub fn range(&self, desc: bool) -> Range {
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
pub fn bounds(p: &P, rule: Rule) -> Option<Vec<Iv>> {
    let same = collation::same(rule, collation::current());
    Some(match p {
        P::Cmp(c, v) => {
            let e = v.el();
            if matches!(v.t, UNDEF | REGEX) || !same && worded(v) {
                return None;
            }
            if matches!(v.t, MINKEY | MAXKEY) {
                // these compare with values of every type, also with arrays as a whole, whose keys are only those of their items: an
                // array that holds nothing but MinKey is itself more than MinKey
                let below = matches!(c, Cmp::Lt | Cmp::Lte) == (v.t == MINKEY);
                return Some(if *c == Cmp::Eq || below { vec![Iv::point(&e)] } else { others(vec![]) });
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
            if v.iter().any(|v| v.t == UNDEF || !same && worded(v)) {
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
            if t.iter().any(|t| matches!(*t, ARRAY | UNDEF)) {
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
/// Those of a field that no document has an array in or above: a value more than MinKey, or less than MaxKey, never has its key then.
pub fn without_arrays(p: &P, b: Vec<Iv>) -> Vec<Iv> {
    match p {
        P::Cmp(Cmp::Gt, v) if v.t == MINKEY => others(vec![Iv::point(&v.el())]),
        P::Cmp(Cmp::Lt, v) if v.t == MAXKEY => others(vec![Iv::point(&v.el())]),
        _ => b,
    }
}
/// Index ranges for conditions that seldom narrow an index much, or cannot tell: that a field is there, a rest after division, that
/// another condition isn't met, and what an expression compares.
pub fn loose(m: &M, path: &str, i: &Index, arrays: bool) -> Option<Vec<Iv>> {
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
        whole @ M::Not(m) => {
            let Some((p, x)) = alone(m) else { return needs(whole).filter(|p| p.s == path).map(|_| others(vec![])) };
            // the keys left out must be those of this very value
            let own = |v: &V| !matches!(v.t, ARRAY | REGEX | MINKEY | MAXKEY) && !(arrays && v.t == NULL);
            let exact = match x {
                P::Cmp(_, v) => own(v),
                P::In(v, r) => r.is_empty() && v.iter().all(own),
                _ => false,
            };
            if p.s != path {
                return None;
            }
            // where the keys can't tell, they are at least those of documents with the field
            let there = || needs(whole).map(|_| others(vec![]));
            if exact { denied(x, i.def.rule).filter(|b| b.len() < 1000) } else { there() }
        }
        _ => None,
    }
}
/// Index ranges for what a condition refuses.
pub fn denied(x: &P, rule: Rule) -> Option<Vec<Iv>> {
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
pub fn is_nan(e: &El) -> bool {
    e.is_num() && e.as_f64().is_nan()
}
/// The number that no other but NaN comes before.
pub fn least() -> Iv {
    Iv::point(&V::f64(f64::NEG_INFINITY).el())
}
/// The condition on a path that a filter comes down to.
pub fn alone(m: &M) -> Option<(&Path, &P)> {
    match m {
        M::Path(p, x) => Some((p, x)),
        M::And(v) | M::Or(v) if v.len() == 1 => alone(&v[0]),
        _ => None,
    }
}
/// The field that a condition can't be met without: each document that it finds has it. Whoever asks whether an index holds all
/// that a filter finds, or may look only among documents with a field, asks here, so that all of them know the same.
pub fn needs(m: &M) -> Option<&Path> {
    needs_if(m, |p| p.segs.len() == 1)
}
/// The same for one who knows better about which paths no array stands before.
pub fn needs_if(m: &M, clear: impl Fn(&Path) -> bool) -> Option<&Path> {
    match m {
        // one of the values at the path meets it, and that is none that is missing
        M::Path(p, x) => (!x.test(&El::MISSING)).then_some(p),
        M::And(v) | M::Or(v) if v.len() == 1 => needs_if(&v[0], clear),
        M::Not(m) => match &**m {
            M::And(v) | M::Or(v) if v.len() == 1 && matches!(v[0], M::Not(_)) => twice(&v[0], clear),
            M::Not(_) => twice(m, clear),
            // Not one of them meets it, which a missing one would. But behind an array that is empty there are no values at all,
            // so this only goes where no array can be, as for a field of the document itself.
            m => alone(m).filter(|(p, x)| clear(p) && x.test(&El::MISSING)).map(|x| x.0),
        },
        _ => None,
    }
}
/// What a refusal needs that is itself refused.
fn twice(not: &M, clear: impl Fn(&Path) -> bool) -> Option<&Path> {
    if let M::Not(m) = not { needs_if(m, clear) } else { None }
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
pub fn prefix(s: &str) -> Vec<u8> {
    let mut k = collation::under(None, || Iv::point(&V::str(s).el())).lo.0;
    k.truncate(k.len() - 2);
    k
}
/// What lies both in one of `a` and in one of `b`.
pub fn both(a: Vec<Iv>, b: &[Iv]) -> Vec<Iv> {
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
        if !crate::base::work::more(16 + 4 * to.saturating_sub(from)) {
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

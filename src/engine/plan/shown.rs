//! A plan as explain and the profiler show it.
use crate::engine::plan::Access;
use crate::storage::index::bounds::{Iv, Range, after, alone, bounds, denied, least, prefix};
use crate::engine::plan::candidate::candidates;
use crate::engine::plan::conditions::preds;
use crate::engine::plan::trim::trim;
use crate::language::query::{M, P, Path};
use crate::regexes::Regex;
use crate::storage::geokeys::is_place;
use crate::storage::index::Index;
use crate::storage::spec::Kind;
use crate::types::bson::*;
use crate::types::collation::{self, Rule};
use std::collections::HashMap;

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
            Some(k) => crate::storage::geokeys::cell_value(u64::from_be_bytes(k.try_into().unwrap()) ^ 1 << 63, bits, end),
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
                format!("CollationKey(0x{})", crate::base::hash::hex(&k))
            }
            STR | SYMBOL => format!("\"{}\"", v.el().text()),
            DOUBLE if !v.el().as_f64().is_finite() => format!("{}", v.el().as_f64()).to_lowercase(),
            TS => format!("Timestamp({}, {})", rd32(&v.b[4..]), rd32(&v.b)),
            CODE => String::from_utf8_lossy(v.el().str_bytes()).into_owned(),
            BIN => format!("BinData({}, {})", v.b[4], crate::base::hash::hex(&v.b[5..]).to_uppercase()),
            _ => crate::types::show::json(&v.el()),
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
            // (a sparse index on more fields has a null for one that is missing, if another is there)
            M::Path(p, P::Exists) => return self.sparse && self.fields.len() == 1 && own(p).is_some(),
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
        let v = if e.t == DOUBLE && e.as_f64().fract() == 0.0 { (e.as_f64() as i64).to_string() } else { crate::types::show::json(&e) };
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

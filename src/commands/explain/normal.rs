//! A filter in the form MongoDB brings it into before planning, which it also shows and tells indexes apart by.
use crate::language::query::{self, M};
use crate::types::bson::*;
use std::cmp::Ordering;
use std::collections::HashMap;

/// A filter in the form MongoDB brings it into before planning.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Part {
    And(Vec<Part>),
    Or(Vec<Part>),
    Nor(Vec<Part>),
    Not(Box<Part>),
    /// A test on a field: its rank among tests, its name and value.
    Test(String, u8, &'static str, u8, Vec<u8>),
    /// $elemMatch: on documents, or on values.
    Elem(String, bool, Box<Part>),
    /// Anything that stands for itself, with its rank.
    Whole(u8, Vec<u8>),
}
/// Where the tests stand among each other.
const TESTS: [&str; 19] = ["$size", "$eq", "$lte", "$lt", "$gt", "$gte", "$regex", "$mod", "$exists", "$in", "$bitsAllSet", "$bitsAllClear", "$bitsAnySet", "$bitsAnyClear", "$not", "$nor", "$type", "$geoIntersects", "$geoWithin"];
const FIRST: u8 = 4;
const NEAR: u8 = FIRST + 20;
pub(super) const TEXT: u8 = FIRST + 40;
const HINT: u8 = FIRST + 26;

fn test(path: &str, op: &str, t: u8, v: &[u8]) -> Part {
    let i = TESTS.iter().position(|x| *x == op).unwrap_or(TESTS.len() - 1);
    Part::Test(path.into(), i as u8 + FIRST, TESTS[i], t, v.to_vec())
}
impl Part {
    pub(super) fn rank(&self) -> u8 {
        match self {
            Part::And(_) => 0,
            Part::Or(_) => 1,
            Part::Elem(_, true, _) => 2,
            Part::Elem(..) => 3,
            Part::Test(_, r, ..) | Part::Whole(r, _) => *r,
            Part::Not(_) => FIRST + 14,
            Part::Nor(_) => FIRST + 15,
        }
    }
    pub(super) fn path(&self) -> &str {
        match self {
            Part::Test(p, ..) | Part::Elem(p, ..) => p,
            Part::Not(p) => p.path(),
            _ => "",
        }
    }
    fn order(&self, o: &Part) -> Ordering {
        self.rank().cmp(&o.rank()).then_with(|| self.path().cmp(o.path())).then_with(|| match (self, o) {
            (Part::Test(_, _, _, t, v), Part::Test(_, _, _, u, w)) => El { t: *t, key: b"", v }.cmp(&El { t: *u, key: b"", v: w }),
            _ => Ordering::Equal,
        })
    }
    /// Brings a list into order, with parts of the same kind taken into it.
    pub(super) fn list(v: Vec<Part>, and: bool) -> Part {
        let mut all = vec![];
        for p in v {
            match p {
                Part::And(v) if and => all.extend(v),
                Part::Or(v) if !and => all.extend(v),
                p => all.push(p),
            }
        }
        let never = |p: &Part| p.nothing();
        if and && all.iter().any(never) {
            return Part::never();
        }
        if !and {
            all.retain(|p| !never(p));
            all = Part::gather(all);
        }
        all.sort_by(Part::order);
        all.dedup();
        match all.len() {
            1 => all.pop().unwrap(),
            0 if !and => Part::never(),
            _ if and => Part::And(all),
            _ => Part::Or(all),
        }
    }
    /// Is it known that no document meets this?
    fn nothing(&self) -> bool {
        matches!(self, Part::Whole(_, d) if get(d, b"$alwaysFalse").is_some())
    }
    pub(super) fn never() -> Part {
        Part::Whole(FIRST + 30, doc_of("$alwaysFalse", I32, &1i32.to_le_bytes()))
    }
    /// Does it ask for null? Keys do not tell that from a missing field.
    pub(super) fn null(&self) -> bool {
        matches!(self, Part::Test(_, _, _, t, v) if *t == NULL || *t == ARRAY && iter(v).any(|e| e.t == NULL))
    }
    pub(super) fn always(&self) -> bool {
        matches!(self, Part::And(v) if v.is_empty())
    }
    /// Turns the equalities with one field in an $or into an $in.
    fn gather(all: Vec<Part>) -> Vec<Part> {
        let eq = |p: &Part| match p {
            Part::Test(path, _, op @ ("$eq" | "$regex"), t, _) => (*op == "$regex" || *t != ARRAY).then(|| path.clone()),
            _ => None,
        };
        // gathered in one pass, as there may be very many fields; each $in stands where its field came first
        let mut same: HashMap<String, Vec<V>> = HashMap::new();
        for p in &all {
            if let (Some(path), Part::Test(_, _, _, t, v)) = (eq(p), p) {
                same.entry(path).or_default().push(V::new(*t, v));
            }
        }
        let mut out: Vec<Part> = vec![];
        for p in &all {
            let Some(path) = eq(p) else {
                out.push(p.clone());
                continue;
            };
            if let Some(same) = same.remove(&path) {
                out.push(if same.len() > 1 { Part::among(&path, same.iter().map(|v| v.el())) } else { p.clone() });
            }
        }
        out
    }
    fn among<'a>(path: &str, items: impl Iterator<Item = El<'a>>) -> Part {
        let mut v: Vec<El> = items.collect();
        v.sort_by(|a, b| a.cmp(b));
        v.dedup_by(|a, b| a.same(b));
        match &v[..] {
            [] => Part::never(),
            [x] if x.t == REGEX => test(path, "$regex", REGEX, x.v),
            [x] => test(path, "$eq", x.t, x.v),
            _ => test(path, "$in", ARRAY, &V::array(v.iter().map(|e| V::new(e.t, e.v))).b),
        }
    }
    fn not(p: Part) -> Part {
        match p {
            Part::Test(..) | Part::Elem(..) => Part::Not(Box::new(p)),
            p if p.nothing() => Part::And(vec![]),
            p if p.always() => Part::never(),
            p => Part::Nor(vec![p]),
        }
    }
    pub(super) fn read(f: &[u8]) -> Part {
        let mut v = vec![];
        for e in iter(f) {
            let list = || e.items().map(|x| Part::read(x.v)).collect::<Vec<_>>();
            let name = String::from_utf8_lossy(e.key);
            match e.key {
                b"$and" => v.extend(list()),
                b"$or" => v.push(Part::list(list(), false)),
                b"$nor" => {
                    let mut all = list();
                    all.retain(|p| !p.nothing());
                    v.push(if all.is_empty() {
                        Part::And(vec![])
                    } else if all.iter().any(Part::always) {
                        Part::never()
                    } else if all.len() == 1 { Part::not(all.pop().unwrap()) } else { Part::Nor(all) });
                }
                b"$comment" | b"$alwaysTrue" => {}
                b"$expr" => Part::expr(&e, &mut v),
                b"$text" => {
                    v.push(Part::Whole(TEXT, doc_of("$text", e.t, e.v)));
                }
                b"$sampleRate" => {
                    let mut o = vec![];
                    let d = o.begin();
                    let (x, l) = (o.begin_el(DOC, b"$expr"), o.begin_el(ARRAY, b"$lt"));
                    o.raw(DOC, b"0", &doc_of("$rand", DOC, EMPTY));
                    o.raw(DOC, b"1", &doc_of("$const", e.t, e.v));
                    [l, x, d].into_iter().for_each(|a| o.end(a));
                    v.push(Part::Whole(FIRST + 25, o));
                }
                k if k.starts_with(b"$") => v.push(Part::Whole(FIRST + 30, doc_of(&name, e.t, e.v))),
                _ => Part::field(&name, &e, &mut v),
            }
        }
        Part::list(v, true)
    }
    fn field(path: &str, e: &El, v: &mut Vec<Part>) {
        if !query::is_ops(e) {
            return v.push(test(path, if e.t == REGEX { "$regex" } else { "$eq" }, e.t, e.v));
        }
        if iter(e.v).any(|x| matches!(x.key, b"$near" | b"$nearSphere")) {
            return v.push(Part::Whole(NEAR, doc_of(path, e.t, e.v)));
        }
        for x in iter(e.v) {
            let k = String::from_utf8_lossy(x.key);
            let part = match &k[..] {
                "$ne" => Part::not(test(path, "$eq", x.t, x.v)),
                "$in" => Part::among(path, x.items()),
                "$nin" => Part::not(Part::among(path, x.items())),
                "$exists" => {
                    let is = test(path, "$exists", BOOL, &[1]);
                    if x.truthy() { is } else { Part::not(is) }
                }
                "$type" => {
                    let one = |i: El| match i.as_str() {
                        Some("number") => V::str("number"),
                        Some(s) => type_code(s).map_or(V::str(s), |c| V::int(if c == MINKEY { -1 } else { c as i64 })),
                        None => V::new(i.t, i.v),
                    };
                    let all: Vec<V> = if x.t == ARRAY { x.items().map(one).collect() } else { vec![one(x)] };
                    test(path, "$type", ARRAY, &V::array(all.into_iter()).b)
                }
                "$regex" => {
                    let o = opt_str(e.v, "$options").unwrap_or("");
                    let src = if x.t == REGEX { x.v.to_vec() } else { [x.str_bytes(), b"\0", o.as_bytes(), b"\0"].concat() };
                    test(path, "$regex", REGEX, &src)
                }
                "$options" | "$comment" => continue,
                "$not" => {
                    let mut inner = vec![];
                    Part::field(path, &x, &mut inner);
                    Part::not(Part::list(inner, true))
                }
                "$all" => {
                    if is_empty(x.v) {
                        v.push(Part::never());
                    }
                    for i in x.items() {
                        if i.t == DOC && iter(i.v).next().is_some_and(|y| y.key == b"$elemMatch") { Part::field(path, &i, v) } else { v.push(test(path, if i.t == REGEX { "$regex" } else { "$eq" }, i.t, i.v)) }
                    }
                    continue;
                }
                "$elemMatch" => {
                    let object = !matches!(iter(x.v).next(), Some(f) if f.key.starts_with(b"$") && !matches!(f.key, b"$and" | b"$or" | b"$nor" | b"$expr"));
                    let inner = if object {
                        Part::read(x.v)
                    } else {
                        let mut inner = vec![];
                        Part::field("", &x, &mut inner);
                        Part::list(inner, true)
                    };
                    if inner.nothing() { inner } else { Part::Elem(path.into(), object, Box::new(inner)) }
                }
                "$bitsAllSet" | "$bitsAllClear" | "$bitsAnySet" | "$bitsAnyClear" => {
                    let bits: Vec<V> = match x.t {
                        ARRAY => x.items().map(|b| V::int(b.as_i64().unwrap_or(0))).collect(),
                        BIN => x.v[5..].iter().enumerate().flat_map(|(i, b)| (0..8).filter(move |k| b >> k & 1 == 1).map(move |k| V::int(i as i64 * 8 + k))).collect(),
                        _ => (0..64).filter(|b| x.as_i64().unwrap_or(0) >> b & 1 == 1).map(V::int).collect(),
                    };
                    test(path, &k, ARRAY, &V::array(bits.into_iter()).b)
                }
                op if TESTS.contains(&op) => test(path, op, x.t, x.v),
                _ => Part::Whole(FIRST + 20, doc_of(path, DOC, &doc_of(&k, x.t, x.v))),
            };
            v.push(part);
        }
    }
    /// An $expr, and what it says about single fields.
    fn expr(e: &El, v: &mut Vec<Part>) {
        fn write(e: &El, key: &[u8], o: &mut Vec<u8>) {
            match e.t {
                STR if e.str_bytes().starts_with(b"$") => o.raw(STR, key, e.v),
                ARRAY => {
                    let a = o.begin_el(ARRAY, key);
                    e.items().for_each(|x| write(&x, x.key, o));
                    o.end(a);
                }
                DOC => {
                    let literal = get(e.v, b"$literal").or_else(|| get(e.v, b"$const"));
                    let d = o.begin_el(DOC, key);
                    match literal {
                        Some(x) => o.raw(x.t, b"$const", x.v),
                        None => iter(e.v).for_each(|x| write(&x, x.key, o)),
                    }
                    o.end(d);
                }
                _ => o.doc(std::str::from_utf8(key).unwrap_or(""), &doc_of("$const", e.t, e.v)),
            }
        }
        if let Ok(crate::language::expr::Ex::Const(c)) = crate::language::expr::parse(e) {
            if !c.el().truthy() {
                v.push(Part::never());
            }
            return;
        }
        let mut o = vec![];
        let d = o.begin();
        write(e, b"$expr", &mut o);
        o.end(d);
        v.push(Part::Whole(FIRST + 25, o));
        let Some(x) = iter(e.v).next().filter(|x| e.t == DOC && x.t == ARRAY) else { return };
        let (Some(name), args) = (["Eq", "Gt", "Gte", "Lt", "Lte"].iter().find(|n| x.key.strip_prefix(b"$") == Some(n.to_lowercase().as_bytes())), x.items().collect::<Vec<_>>()) else { return };
        if let [a, b] = &args[..]
            && let Some(path) = a.as_str().and_then(|s| s.strip_prefix('$')).filter(|s| !s.starts_with('$'))
            && !matches!(b.t, STR | DOC | ARRAY | NULL)
        {
            v.push(Part::Whole(HINT, doc_of(path, DOC, &doc_of(&format!("$_internalExpr{name}"), b.t, b.v))));
        }
    }
    /// The operators of a test on `path`, without the path.
    fn ops(&self, o: &mut Vec<u8>) {
        match self {
            Part::Test(_, _, "$regex", _, v) => {
                let end = nul(v).unwrap_or(0);
                o.str("$regex", &String::from_utf8_lossy(&v[..end]));
                if v.len() > end + 2 {
                    o.str("$options", &String::from_utf8_lossy(&v[end + 1..v.len() - 1]));
                }
            }
            Part::Test(_, _, op, t, v) => o.raw(*t, op.as_bytes(), v),
            Part::Elem(_, true, p) => o.doc("$elemMatch", &p.doc()),
            Part::Elem(_, false, p) => {
                let d = o.begin_el(DOC, b"$elemMatch");
                p.ops(o);
                o.end(d);
            }
            Part::Not(p) => {
                let d = o.begin_el(DOC, b"$not");
                p.ops(o);
                o.end(d);
            }
            Part::And(v) => v.iter().for_each(|p| p.ops(o)),
            p => p.write(o),
        }
    }
    fn write(&self, o: &mut Vec<u8>) {
        let mut list = |name: &str, v: &[Part]| {
            let a = o.begin_el(ARRAY, name.as_bytes());
            v.iter().enumerate().for_each(|(i, p)| o.raw(DOC, &idx(i), &p.doc()));
            o.end(a);
        };
        match self {
            Part::And(v) if v.is_empty() => {}
            Part::And(v) => list("$and", v),
            Part::Or(v) => list("$or", v),
            Part::Nor(v) => list("$nor", v),
            Part::Whole(_, d) => iter(d).for_each(|e| o.el(&e)),
            p => {
                let d = o.begin_el(DOC, p.path().as_bytes());
                p.ops(o);
                o.end(d);
            }
        }
    }
    pub(super) fn doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        self.write(&mut o);
        o.end(d);
        o
    }
    /// Without what only serves to find an index.
    pub(super) fn plain(&self) -> Part {
        self.left(&|_| false)
    }
    /// What is left to test when an index has seen to the rest.
    pub(super) fn left(&self, sure: &dyn Fn(&M) -> bool) -> Part {
        // what an $expr says about fields only serves to find an index
        let hint = |p: &Part| matches!(p, Part::Whole(HINT, _));
        let keep = |p: &&Part| !hint(p) && !(matches!(p, Part::Test(..) | Part::Not(_)) && query::parse(&p.doc()).is_ok_and(|m| sure(&m)));
        match self {
            Part::And(v) => Part::list(v.iter().filter(keep).cloned().collect(), true),
            p => Part::list([p].into_iter().filter(keep).cloned().collect(), true),
        }
    }
}

pub(super) const NONE: Part = Part::And(vec![]);
impl Default for Part {
    fn default() -> Part {
        NONE
    }
}
impl Part {
    /// The parts that must all hold.
    pub(super) fn each(&self) -> Vec<Part> {
        match self {
            Part::And(v) => v.clone(),
            p => vec![p.clone()],
        }
    }
    /// Shows a $text the way the index read it.
    pub(super) fn fill(&mut self, q: &crate::language::text::Query) {
        match self {
            Part::And(v) | Part::Or(v) => v.iter_mut().for_each(|p| p.fill(q)),
            Part::Whole(TEXT, d) => {
                d.clear();
                let at = d.begin();
                q.write(d);
                d.end(at);
            }
            _ => {}
        }
    }
}
/// A filter as MongoDB writes it down.
pub fn normal(f: &[u8]) -> Vec<u8> {
    Part::read(f).doc()
}

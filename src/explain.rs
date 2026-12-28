//! explain: how a command would be carried out, in the words MongoDB uses.
use crate::meta;
use crate::admin::{VERSION, host};
use crate::agg::Env;
use crate::bson::*;
use crate::cmd::{Cx, find_query, hint, natural, open_agg};
use crate::err::*;
use crate::exec::{Cursor, Query, Run, find_any};
use crate::expr::SortSpec;
use crate::geo::Near;
use crate::plan::{self, Access, Plan, Shown};
use crate::query::{self, M};
use crate::rights::On;
use crate::state;
use crate::store::{Coll, id_key};
use std::cmp::Ordering;

// ---- filters ----

/// A filter in the form MongoDB brings it into before planning.
#[derive(Clone, Debug, PartialEq)]
enum Part {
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
const TEXT: u8 = FIRST + 40;
const HINT: u8 = FIRST + 26;

pub fn doc_of(name: &str, t: u8, v: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.raw(t, name.as_bytes(), v);
    o.end(d);
    o
}
fn test(path: &str, op: &str, t: u8, v: &[u8]) -> Part {
    let i = TESTS.iter().position(|x| *x == op).unwrap_or(TESTS.len() - 1);
    Part::Test(path.into(), i as u8 + FIRST, TESTS[i], t, v.to_vec())
}
impl Part {
    fn rank(&self) -> u8 {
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
    fn path(&self) -> &str {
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
    fn list(v: Vec<Part>, and: bool) -> Part {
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
    fn never() -> Part {
        Part::Whole(FIRST + 30, doc_of("$alwaysFalse", I32, &1i32.to_le_bytes()))
    }
    /// Does it ask for null? Keys do not tell that from a missing field.
    fn null(&self) -> bool {
        matches!(self, Part::Test(_, _, _, t, v) if *t == NULL || *t == ARRAY && iter(v).any(|e| e.t == NULL))
    }
    fn always(&self) -> bool {
        matches!(self, Part::And(v) if v.is_empty())
    }
    /// Turns the equalities with one field in an $or into an $in.
    fn gather(all: Vec<Part>) -> Vec<Part> {
        let eq = |p: &Part| match p {
            Part::Test(path, _, op @ ("$eq" | "$regex"), t, _) => (*op == "$regex" || *t != ARRAY).then(|| path.clone()),
            _ => None,
        };
        let mut out: Vec<Part> = vec![];
        let mut done: Vec<String> = vec![];
        for p in &all {
            let Some(path) = eq(p) else {
                out.push(p.clone());
                continue;
            };
            if done.contains(&path) {
                continue;
            }
            let same: Vec<V> = all.iter().filter(|x| eq(x).as_ref() == Some(&path)).filter_map(|x| if let Part::Test(_, _, _, t, v) = x { Some(V::new(*t, v)) } else { None }).collect();
            out.push(if same.len() > 1 { Part::among(&path, same.iter().map(|v| v.el())) } else { p.clone() });
            done.push(path);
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
    fn read(f: &[u8]) -> Part {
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
        if let Ok(crate::expr::Ex::Const(c)) = crate::expr::parse(e) {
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
    fn doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        self.write(&mut o);
        o.end(d);
        o
    }
    /// Without what only serves to find an index.
    fn plain(&self) -> Part {
        self.left(&|_| false)
    }
    /// What is left to test when an index has seen to the rest.
    fn left(&self, sure: &dyn Fn(&M) -> bool) -> Part {
        // what an $expr says about fields only serves to find an index
        let hint = |p: &Part| matches!(p, Part::Whole(HINT, _));
        let keep = |p: &&Part| !hint(p) && !(matches!(p, Part::Test(..) | Part::Not(_)) && query::parse(&p.doc()).is_ok_and(|m| sure(&m)));
        match self {
            Part::And(v) => Part::list(v.iter().filter(keep).cloned().collect(), true),
            p => Part::list([p].into_iter().filter(keep).cloned().collect(), true),
        }
    }
}

// ---- stages ----

/// Longer bounds are left out.
const MAX_SHOWN: usize = 10 << 20;
/// Does the answer tell of this error? Else the command itself fails, or starts over on another thread.
fn told(e: &Err) -> bool {
    e.code > 0 && !matches!(e.code, INTERRUPTED | NOT_PRIMARY)
}
/// What the command does with the documents that a plan finds.
struct Shape {
    name: &'static str,
    filter: Part,
    sort: SortSpec,
    limit: i64,
    skip: i64,
    /// The projection as it was given, and whether it only names whole fields.
    proj: Option<(Vec<u8>, bool)>,
    /// The fields that the stages after an aggregate's plan read, if that is known.
    needs: Option<Vec<u8>>,
    /// find's returnKey.
    keys: bool,
    /// find's min or max.
    bounded: bool,
    hinted: bool,
    /// Only the first key of each value is looked at.
    leaps: bool,
    /// It changes a document and answers with it.
    gives: bool,
    /// What stopped the run, and whether that was in the projection.
    failed: Option<(Err, bool)>,
}
/// What the run came to: documents given, and its counters.
type Ran<'a> = Option<(i64, &'a Run)>;

struct Tree<'a> {
    s: &'a Shape,
    c: &'a Coll,
    ran: Ran<'a>,
}
impl Tree<'_> {
    /// A stage. `given`: documents or keys it passes on, `seen`: how many it looks at.
    fn stage(&self, name: &str, filter: &Part, (given, seen): (i64, i64), more: &mut dyn FnMut(&mut Vec<u8>), input: Option<Vec<u8>>) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        o.str("stage", name);
        if !filter.always() {
            o.doc("filter", &filter.doc());
        }
        if self.ran.is_some() {
            let works = match (name, &input) {
                // it takes its input whole, and then gives it out
                ("SORT", Some(i)) => opt_int(i, "works", 0) + given + 1,
                ("COUNT", Some(i)) => opt_int(i, "works", 0),
                ("COUNT_SCAN", _) => seen,
                _ => given.max(seen) + 1,
            };
            o.int("nReturned", given);
            o.int("executionTimeMillisEstimate", 0);
            for (k, n) in [("works", works), ("advanced", given), ("needTime", (works - given - 1).max(0)), ("needYield", 0), ("saveState", 0), ("restoreState", 0)] {
                o.int(k, n);
            }
            let failed = self.s.failed.as_ref().is_some_and(|(_, late)| !late || name.starts_with("PROJECTION"));
            if failed {
                o.bool("failed", true);
            }
            o.int("isEOF", self.s.failed.is_none() as i64);
        }
        more(&mut o);
        if let Some(i) = input {
            o.doc("inputStage", &i);
        }
        o.end(d);
        o
    }
    fn counts(&self) -> (i64, i64, i64) {
        self.ran.map_or((0, 0, 0), |(n, r)| (n, r.keys as i64, r.docs as i64))
    }
    fn plain(&self, name: &str, more: &mut dyn FnMut(&mut Vec<u8>), input: Vec<u8>) -> Vec<u8> {
        let n = self.counts().0;
        self.stage(name, &NONE, (n, n), more, Some(input))
    }
    fn index(&self, o: &mut Vec<u8>, name: &str, key: &[u8]) {
        o.str("nss", &self.c.ns);
        o.doc("keyPattern", key);
        o.str("indexName", name);
        let d = self.c.read();
        let i = d.idx.iter().find(|i| i.def.name == name);
        o.bool("isMultiKey", i.is_some_and(|i| i.multikey));
        if let Some(i) = i.filter(|i| match &i.def.kind {
            crate::spec::Kind::Plain | crate::spec::Kind::Wild(_) => true,
            crate::spec::Kind::Geo(g) => !g.flat(),
            _ => false,
        }) {
            let p = o.begin_el(DOC, b"multiKeyPaths");
            for (n, e) in iter(key).enumerate() {
                let path = String::from_utf8_lossy(e.key).into_owned();
                let steps: Vec<&str> = path.split('.').collect();
                let bits = i.arrays.get(n).copied().unwrap_or(0);
                let wild = |s: &str| i.paths.iter().any(|p| **p == *s);
                let at = (1..=steps.len()).map(|k| (k, steps[..k].join("."))).filter(|(k, s)| if i.paths.is_empty() { bits >> k.min(&63) & 1 != 0 } else { wild(s) });
                o.raw(ARRAY, e.key, &V::array(at.map(|(_, s)| V::str(&s))).b);
            }
            o.end(p);
        }
        o.bool("isUnique", i.map_or(name == "_id_", |i| i.def.unique));
        o.bool("isSparse", i.is_some_and(|i| i.def.sparse));
        o.bool("isPartial", i.is_some_and(|i| i.def.partial.is_some()));
        o.i32("indexVersion", 2);
    }
    fn scan(&self, name: &str, key: &[u8], back: bool, bounds: &[u8], filter: &Part) -> Vec<u8> {
        let (_, keys, _) = self.counts();
        let mut more = |o: &mut Vec<u8>| {
            self.index(o, name, key);
            if self.s.leaps {
                o.bool("isShardFiltering", false);
                o.bool("isFetching", false);
            }
            o.str("direction", if back { "backward" } else { "forward" });
            if bounds.len() > MAX_SHOWN {
                o.str("warning", "index bounds omitted due to BSON size limit for explain");
            } else {
                o.doc("indexBounds", bounds);
            }
            if self.ran.is_some() && self.s.leaps {
                [("keysExamined", keys), ("docsExamined", 0), ("chunkSkips", 0), ("orphanChunkSkips", 0)].iter().for_each(|(k, n)| o.int(k, *n));
            } else if self.ran.is_some() {
                for (k, n) in [("keysExamined", keys), ("seeks", 1), ("dupsTested", 0), ("dupsDropped", 0)] {
                    o.int(k, n);
                }
            }
        };
        self.stage(if self.s.leaps { "DISTINCT_SCAN" } else { "IXSCAN" }, filter, (keys, keys), &mut more, None)
    }
    fn fetch(&self, filter: &Part, input: Vec<u8>) -> Vec<u8> {
        let (n, _, docs) = self.counts();
        let mut more = |o: &mut Vec<u8>| {
            o.str("nss", &self.c.ns);
            if self.ran.is_some() {
                o.int("docsExamined", docs);
                o.int("alreadyHasObj", 0);
            }
        };
        self.stage("FETCH", filter, (n, docs), &mut more, Some(input))
    }
    fn shown(&self, name: &str, key: &[u8], skip: usize, ranges: &[plan::Range], filter: &Part) -> Option<Shown> {
        let d = self.c.read();
        let i = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == name)?;
        Some(plan::shown(i, &query::parse_filter(&filter.plain().doc()).unwrap_or(M::True).with_expr_hints(), key, skip, ranges))
    }
    fn ids(&self, v: &[V], filter: &Part) -> (Vec<u8>, Part) {
        let all = V::array(v.iter().map(|v| {
            let t = crate::expr::json(&v.el());
            V::str(&format!("[{t}, {t}]"))
        }));
        let left = filter.left(&|m| matches!(m, M::Path(p, _) if p.s == "_id") && v.iter().all(|v| m.matches(&doc_of("_id", v.t, &v.b))));
        (self.scan("_id_", &id_key(), false, &doc_of("_id", ARRAY, &all.b), &NONE), left)
    }
    /// The stages that find the documents.
    fn access(&self, a: &Access, filter: &Part, covered: bool) -> Vec<u8> {
        let (n, _, docs) = self.counts();
        let n_given = n;
        let clustered = self.c.options().clustered.is_some();
        let direct = |name: &str, back: bool| {
            let mut more = |o: &mut Vec<u8>| {
                o.str("nss", &self.c.ns);
                o.str("direction", if back { "backward" } else { "forward" });
                if self.ran.is_some() {
                    o.int("docsExamined", docs);
                    o.int("seeks", 0);
                }
            };
            self.stage(name, &filter.plain(), (n, docs), &mut more, None)
        };
        match a {
            Access::Index { name, back, ranges, .. } if clustered && name == "_id_" => direct(if matches!(&ranges[..], [(lo, _)] if lo.is_empty()) { "COLLSCAN" } else { "CLUSTERED_IXSCAN" }, *back),
            Access::Ids(v) if clustered => direct(if v.len() == 1 { "EXPRESS_CLUSTERED_IXSCAN" } else { "CLUSTERED_IXSCAN" }, false),
            Access::Scan { back } => direct("COLLSCAN", *back),
            Access::Records(_) => direct("COLLSCAN", false),
            Access::Ids(v) => {
                let (scan, left) = self.ids(v, filter);
                self.fetch(&left, scan)
            }
            Access::Index { name, back, key_doc, skip, ranges, .. } => {
                let shown = self.shown(name, key_doc, *skip, ranges, filter);
                let bounds = if self.s.bounded { EMPTY.to_vec() } else { shown.as_ref().map_or(EMPTY.to_vec(), |s| s.bounds(*back)) };
                let left = filter.left(&|m| shown.as_ref().is_some_and(|s| s.sure(m)));
                let near = |p: &Part| query::parse_filter(&p.doc()).ok().and_then(|m| m.near().cloned());
                if let Some(n) = left.each().iter().find_map(near) {
                    let rest = Part::list(left.each().into_iter().filter(|p| near(p).is_none()).collect(), true);
                    let input = self.fetch(&NONE, self.scan(name, key_doc, false, &bounds, &NONE));
                    let mut more = |o: &mut Vec<u8>| {
                        o.str("nss", &self.c.ns);
                        o.doc("keyPattern", key_doc);
                        o.str("indexName", name);
                        o.i32("indexVersion", 2);
                        if self.ran.is_some() {
                            let mut one = vec![];
                            let d = one.begin();
                            one.f64("minDistance", n.min);
                            one.f64("maxDistance", n.max);
                            one.bool("maxInclusive", true);
                            one.int("nBuffered", docs);
                            one.int("nReturned", n_given);
                            one.end(d);
                            o.raw(ARRAY, b"searchIntervals", &V::array([V::own(DOC, one)]).b);
                            o.bool("usedDisk", false);
                            o.int("spills", 0);
                        }
                    };
                    let flat = iter(key_doc).any(|e| e.as_str() == Some("2d"));
                    let x = self.stage(if flat { "GEO_NEAR_2D" } else { "GEO_NEAR_2DSPHERE" }, &NONE, (n_given, docs), &mut more, self.ran.is_some().then_some(input));
                    return if rest.always() { x } else { self.fetch(&rest, x) };
                }
                if covered {
                    return self.scan(name, key_doc, *back, &bounds, &left);
                }
                // what the key can answer is tested on the key
                let on_key = |p: &Part| {
                    let (mut f, d) = (vec![], self.c.read());
                    let Some(i) = d.idx.iter().find(|i| i.def.name == *name).filter(|i| !i.multikey && matches!(i.def.kind, crate::spec::Kind::Plain)) else { return false };
                    query::parse(&p.doc()).is_ok_and(|m| plan::filter_fields(&m, &mut f)) && f.iter().all(|f| i.def.key.iter().any(|(p, _)| p.s == *f)) && !p.null()
                };
                let (key, rest): (Vec<Part>, Vec<Part>) = left.each().into_iter().partition(on_key);
                self.fetch(&Part::list(rest, true), self.scan(name, key_doc, *back, &bounds, &Part::list(key, true)))
            }
            Access::Text(t) => {
                let left = Part::list(filter.each().into_iter().filter(|p| p.rank() != TEXT).collect(), true);
                let terms = t.find.query().map_or(0, |q| q.lookup.len());
                let scan = || self.scan(&t.name, &t.key_doc, true, EMPTY, &NONE);
                let none = || self.stage("EOF", &NONE, (0, 0), &mut |o| o.str("type", "predicateEvalsToFalse"), None);
                let input = if terms < 2 && !t.scored {
                    self.fetch(&NONE, if terms == 0 { none() } else { scan() })
                } else {
                    let mut more = |o: &mut Vec<u8>| {
                        if self.ran.is_some() {
                            o.int(if t.scored { "docsExamined" } else { "dupsTested" }, docs);
                            if !t.scored {
                                o.int("dupsDropped", 0);
                            }
                        }
                        match terms {
                            0 => o.raw(DOC, b"inputStage", &none()),
                            1 => o.raw(DOC, b"inputStage", &scan()),
                            _ => o.raw(ARRAY, b"inputStages", &V::array((0..terms).map(|_| V::own(DOC, scan()))).b),
                        }
                    };
                    if t.scored {
                        self.stage("TEXT_OR", &NONE, (docs, docs), &mut more, None)
                    } else {
                        self.fetch(&NONE, self.stage("OR", &NONE, (docs, docs), &mut more, None))
                    }
                };
                let mut more = |o: &mut Vec<u8>| {
                    o.str("nss", &self.c.ns);
                    o.doc("indexPrefix", &t.prefix);
                    o.str("indexName", &t.name);
                    if let Some(q) = t.find.query() {
                        o.doc("parsedTextQuery", &q.explain());
                    }
                    o.i32("textIndexVersion", t.find.version());
                    if self.ran.is_some() {
                        o.int("docsRejected", 0);
                    }
                };
                let found = self.stage("TEXT_MATCH", &NONE, (n, docs), &mut more, Some(input));
                if left.always() { found } else { self.fetch(&left, found) }
            }
            Access::Or(v) => {
                let all = filter.each();
                let Some(branches) = all.iter().find_map(|p| if let Part::Or(b) = p { Some(b.clone()) } else { None }) else { return direct("OR", false) };
                let rest: Vec<Part> = all.iter().filter(|p| !matches!(p, Part::Or(_))).cloned().collect();
                let mut free = branches;
                let list = v.iter().map(|a| {
                    let whole = |b: &Part| Part::list([b.clone()].into_iter().chain(rest.iter().cloned()).collect(), true);
                    let fits = |b: &Part| match a {
                        Access::Index { name, key_doc, ranges, .. } => self.shown(name, key_doc, 0, ranges, &whole(b)).is_some_and(|s| s.ranges == *ranges),
                        Access::Ids(v) => {
                            let ids = |m: &M| v.iter().all(|v| m.matches(&doc_of("_id", v.t, &v.b)));
                            b.each().iter().any(|p| p.path() == "_id" && query::parse(&p.doc()).is_ok_and(|m| ids(&m)))
                        }
                        Access::Text(_) => b.each().iter().any(|p| p.rank() == TEXT),
                        _ => false,
                    };
                    let at = free.iter().position(fits);
                    let own = at.map_or(NONE, |i| free.remove(i));
                    // conditions of the whole are left to the stage above
                    let full = self.access(a, &own, false);
                    let inner = get(&full, b"inputStage").filter(|_| get(&full, b"stage").is_some_and(|s| s.as_str() == Some("FETCH")) && get(&full, b"filter").is_none());
                    V::own(DOC, inner.map_or(full.clone(), |i| i.v.to_vec()))
                });
                let list = V::array(list.collect::<Vec<_>>());
                let mut more = |o: &mut Vec<u8>| {
                    if self.ran.is_some() {
                        o.int("dupsTested", docs);
                        o.int("dupsDropped", 0);
                    }
                    o.raw(ARRAY, b"inputStages", &list.b);
                };
                let or = self.stage("OR", &NONE, (docs, docs), &mut more, None);
                self.fetch(&Part::list(rest.clone(), true), or)
            }
        }
    }
    /// The whole plan, outermost stage first.
    fn plan(&self, p: &Plan) -> Vec<u8> {
        let s = self.s;
        let (n, keys, docs) = self.counts();
        let covered = matches!(p.access, Access::Index { covered: true, .. });
        // the short way for one key
        let only = |path: &str| matches!(&s.filter, Part::Test(p, _, "$eq", t, _) if p == path && !matches!(*t, NULL | ARRAY));
        let writes = matches!(s.name, "UPDATE" | "DELETE" | "BATCHED_DELETE");
        let express = match &p.access {
            _ if s.hinted || s.skip > 0 || s.keys || s.bounded || !matches!(s.name, "" | "UPDATE" | "DELETE") => None,
            Access::Ids(v) if v.len() == 1 && only("_id") && self.c.options().clustered.is_none() => Some(("_id_", id_key())),
            Access::Index { name, key_doc, .. } if s.name.is_empty() && s.limit == 1 && s.sort.is_empty() && iter(key_doc).next().is_some_and(|e| only(&String::from_utf8_lossy(e.key))) => Some((&name[..], key_doc.clone())),
            _ => None,
        };
        if let Some((name, key)) = express {
            let mut o = vec![];
            let d = o.begin();
            o.str("stage", match s.name {
                "" => "EXPRESS_IXSCAN",
                "UPDATE" => "EXPRESS_UPDATE",
                _ => "EXPRESS_DELETE",
            });
            o.doc("keyPattern", &key);
            o.str("indexName", name);
            if let Some((doc, _)) = &s.proj {
                o.doc("projection", doc);
                o.bool("projectionCovered", covered);
            }
            if self.ran.is_some() {
                for (k, x) in [("nReturned", if writes && !s.gives { 0 } else { n }), ("executionTimeMillisEstimate", 0), ("keysExamined", keys), ("docsExamined", docs)] {
                    o.int(k, x);
                }
                if writes {
                    o.int("nWouldModify", if s.name == "UPDATE" { n } else { 0 });
                    o.int("nWouldDelete", if s.name == "UPDATE" { 0 } else { n });
                }
            }
            o.end(d);
            return o;
        }
        let whole = matches!(s.filter, Part::Or(_));
        let mut x = match &p.access {
            Access::Ids(v) if v.len() == 1 && only("_id") && (s.name == "COUNT" || s.keys) => self.stage(
                "IDHACK",
                &NONE,
                (n, docs),
                &mut |o| {
                    if self.ran.is_some() {
                        o.int("keysExamined", keys);
                        o.int("docsExamined", docs);
                    }
                },
                None,
            ),
            Access::Index { name, key_doc, back, skip, ranges, .. } if covered && s.name == "COUNT" => {
                let shown = self.shown(name, key_doc, *skip, ranges, &s.filter);
                let left = s.filter.left(&|m| shown.as_ref().is_some_and(|s| s.sure(m)) || matches!(m, M::Path(_, query::P::Cmp(query::Cmp::Eq, v)) if v.t == NULL));
                match shown.as_ref().and_then(Shown::ends_of_all).filter(|_| left.always()) {
                    Some([(a, x), (b, y)]) => {
                        let mut more = |o: &mut Vec<u8>| {
                            if self.ran.is_some() {
                                o.int("keysExamined", keys);
                            }
                            self.index(o, name, key_doc);
                            let d = o.begin_el(DOC, b"indexBounds");
                            o.doc("startKey", &a);
                            o.bool("startKeyInclusive", x);
                            o.doc("endKey", &b);
                            o.bool("endKeyInclusive", y);
                            o.end(d);
                        };
                        self.stage("COUNT_SCAN", &NONE, (n, keys), &mut more, None)
                    }
                    None => self.scan(name, key_doc, *back, &shown.map_or(EMPTY.to_vec(), |s| s.bounds(*back)), &left),
                }
            }
            a => self.access(a, &s.filter, covered),
        };
        if s.keys && get(&x, b"stage").is_some_and(|s| s.as_str() == Some("FETCH")) && get(&x, b"filter").is_none() {
            x = get(&x, b"inputStage").map_or(x.clone(), |i| i.v.to_vec());
        }
        if !p.sorted {
            let mut more = |o: &mut Vec<u8>| {
                let d = o.begin_el(DOC, b"sortPattern");
                s.sort.iter().enumerate().for_each(|(i, (p, d))| match p.s.strip_prefix('\0') {
                    Some(meta) => {
                        let d = o.begin_el(DOC, format!("$computed{i}").as_bytes());
                        o.str("$meta", meta);
                        o.end(d);
                    }
                    None => o.i32(&p.s, if *d { -1 } else { 1 }),
                });
                o.end(d);
                o.i32("memLimit", 100 << 20);
                if s.limit > 0 || writes {
                    o.int("limitAmount", s.limit.max(1).saturating_add(s.skip));
                }
                o.str("type", if writes || s.sort.iter().any(|(p, _)| p.s.starts_with('\0')) { "default" } else { "simple" });
                if let Some((_, r)) = self.ran {
                    o.bool("usedDisk", r.spills > 0);
                    o.int("spills", r.spills as i64);
                }
            };
            x = self.plain("SORT", &mut more, x);
        }
        if s.skip > 0 && s.name != "COUNT" {
            x = self.plain("SKIP", &mut |o| o.int("skipAmount", s.skip), x);
        }
        if s.keys {
            x = self.plain("RETURN_KEY", &mut |_| {}, x);
        }
        if writes {
            let (_, _, docs) = self.counts();
            let more = &mut |o: &mut Vec<u8>| {
                if self.ran.is_some() {
                    match s.name {
                        "UPDATE" => [("nMatched", n), ("nWouldModify", n), ("nWouldUpsert", 0)].iter().for_each(|(k, n)| o.int(k, *n)),
                        _ => o.int("nWouldDelete", n),
                    }
                }
            };
            x = self.stage(s.name, &NONE, (if s.gives { n } else { 0 }, docs), more, Some(x));
        }
        if let Some((doc, simple)) = s.proj.as_ref().filter(|_| s.name != "COUNT") {
            let name = if covered && !(s.leaps && iter(doc).any(|e| e.key.contains(&b'.'))) {
                "PROJECTION_COVERED"
            } else if *simple && !writes {
                "PROJECTION_SIMPLE"
            } else {
                "PROJECTION_DEFAULT"
            };
            x = self.plain(name, &mut |o| o.doc("transformBy", doc), x);
        }
        if s.limit > 0 && p.sorted && s.name != "COUNT" {
            x = self.plain("LIMIT", &mut |o| o.int("limitAmount", s.limit), x);
        }
        if whole {
            x = self.plain("SUBPLAN", &mut |_| {}, x);
        }
        if s.name == "COUNT" { self.counted(n, Some(x), "COUNT") } else { x }
    }
    fn counted(&self, n: i64, input: Option<Vec<u8>>, name: &str) -> Vec<u8> {
        let mut more = |o: &mut Vec<u8>| {
            if self.ran.is_some() {
                o.int("nCounted", n);
                o.int("nSkipped", self.s.skip.min(n));
            }
        };
        self.stage(name, &NONE, (0, if input.is_some() { self.counts().2 } else { 0 }), &mut more, input)
    }
}
const NONE: Part = Part::And(vec![]);
impl Part {
    /// The parts that must all hold.
    fn each(&self) -> Vec<Part> {
        match self {
            Part::And(v) => v.clone(),
            p => vec![p.clone()],
        }
    }
    /// Shows a $text the way the index read it.
    fn fill(&mut self, q: &crate::text::Query) {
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
fn text_of(a: &Access) -> Option<&crate::text::Query> {
    match a {
        Access::Text(t) => t.find.query(),
        Access::Or(v) => v.iter().find_map(text_of),
        _ => None,
    }
}

// ---- the command ----

pub fn explain(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if cx.arg.is_nullish() {
        return err(40414, "BSON field 'explain.explain' is missing but a required field");
    }
    if cx.arg.t != DOC {
        return err(TYPE, format!("BSON field 'explain.explain' is the wrong type '{}', expected type 'object'", type_name(cx.arg.t)));
    }
    let run = match get(cx.body, b"verbosity").filter(|e| !e.is_nullish()) {
        None => true,
        Some(e) => match e.as_str() {
            None => return err(TYPE, format!("BSON field 'explain.verbosity' is the wrong type '{}', expected type 'string'", type_name(e.t))),
            Some("queryPlanner") => false,
            Some("executionStats" | "allPlansExecution") => true,
            Some(v) => return bad(format!("Enumeration value '{v}' for field 'explain.verbosity' is not a valid value.")),
        },
    };
    let b = cx.arg.v;
    let name = iter(b).next().map_or(b"" as &[u8], |e| e.key);
    if !matches!(name, b"find" | b"count" | b"distinct" | b"aggregate" | b"update" | b"delete" | b"findAndModify" | b"findandmodify" | b"mapReduce" | b"mapreduce" | b"bulkWrite") {
        let name = String::from_utf8_lossy(name);
        if crate::cmd::options(&name).is_none() {
            return err(59, format!("Explain failed due to unknown command: {name}"));
        }
        return err(20, format!("Cannot explain cmd: {name}"));
    }
    if let Some(e) = get(b, b"$db") {
        if name != b"bulkWrite" && e.as_str() != Some(cx.db) {
            return err(73, format!("Mismatched $db in explain command. Expected {} but got {}", cx.db, e.as_str().unwrap_or("")));
        }
        return err(40413, format!("BSON field '{}.$db' is a duplicate field", String::from_utf8_lossy(name)));
    }
    if get(b, b"writeConcern").is_some() && name == b"aggregate" {
        return err(9, "Aggregation explain does not support the 'writeConcern' option");
    }
    if get(b, b"explain").is_some() && name == b"aggregate" {
        return err(9, "The 'explain' option is illegal when an explain verbosity is also provided");
    }
    if iter(b).next().is_some_and(|e| e.key == b"bulkWrite") {
        if cx.db != "admin" {
            return err(UNAUTHORIZED, "bulkWrite may only be run against the admin database.");
        }
        crate::cmd::known("bulkWrite", b)?;
        let (db, one) = crate::bulk::to_explain(b)?;
        return explain_in(cx, &db, &one, b, run, false, o);
    }
    explain_of(cx, b, run, o)
}
/// A filter as MongoDB writes it down.
pub fn normal(f: &[u8]) -> Vec<u8> {
    Part::read(f).doc()
}
/// Explains `b`, running it when `run` is set (writes are never carried out).
pub fn explain_of(cx: &mut Cx, b: &[u8], run: bool, o: &mut Vec<u8>) -> Res<()> {
    let db = cx.db;
    explain_in(cx, db, b, b, run, false, o)
}
/// The plan of a query, for a command that has checked the rights.
/// What marks a query's shape, and that with the indexes there are: explain's and the profiler's queryHash and planCacheKey.
pub fn hashes(filter: &M, sort: &SortSpec, needs: Option<&[u8]>, c: Option<&Coll>) -> (String, String) {
    let hash = |s: &str| format!("{:08X}", crate::hash::crc32c(s.as_bytes()));
    let rule = crate::collation::current().map_or(EMPTY.to_vec(), |r| r.to_doc());
    let shape = state::query_shape(filter, sort, needs, &rule);
    let indexes = c.map_or(String::new(), |c| c.read().idx.iter().map(|i| &i.def.name[..]).collect::<Vec<_>>().join(","));
    (hash(&shape), hash(&format!("{shape} {indexes}")))
}
pub fn plan_of(cx: &mut Cx, b: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let db = cx.db;
    explain_in(cx, db, b, b, false, true, o)
}
/// The stages that a plan can take over from the start of a pipeline.
fn planned(s: &[u8]) -> bool {
    iter(s).next().is_some_and(|e| matches!(e.key, b"$match" | b"$sort" | b"$limit" | b"$skip"))
}
/// The rights to have this command explained.
pub fn may(cx: &mut Cx, db: &str, coll: &str, name: &str, b: &[u8]) -> Res<()> {
    let acts: &[&str] = match name {
        "update" => &["update"],
        "delete" => &["remove"],
        "findAndModify" | "findandmodify" if opt_bool(b, "remove", false) => &["find", "remove"],
        "findAndModify" | "findandmodify" => &["find", "update"],
        _ => &["find"],
    };
    for a in acts {
        cx.need(On::Ns(db, coll), a)?;
    }
    Ok(())
}
/// The same in any database. `command`: what the client asked to have explained.
fn explain_in(cx: &mut Cx, db: &str, b: &[u8], command: &[u8], run: bool, allowed: bool, o: &mut Vec<u8>) -> Res<()> {
    let Some(first) = iter(b).next() else { return err(59, "Explain failed due to unknown command: ") };
    let name = query::key_str(first.key)?;
    crate::cmd::known(name, b)?;
    let coll = match first.as_str() {
        Some("") => return err(73, format!("Invalid namespace specified: {db}")),
        Some(c) => c,
        None if name == "aggregate" => "",
        None if first.t == BIN && first.v.len() == 21 && first.v[4] == 4 => return err(73, "Providing collection UUID for explain is forbidden"),
        None => return err(73, format!("Collection name has invalid type {}", type_name(first.t))),
    };
    let mut ns = format!("{db}.{coll}");
    if !allowed {
        may(cx, db, coll, name, b)?;
    }
    cx.run.settings = state::settings_for(name, b, cx.db);
    cx.run.explains = true;
    let start = std::time::Instant::now();
    let mut c = cx.srv.db.any(&ns)?;
    crate::cmd::collate(name, b, c.as_deref())?;
    let doc = |b: &[u8], k: &str| get(b, k.as_bytes()).filter(|e| e.t == DOC).map_or(EMPTY.to_vec(), |e| e.v.to_vec());
    let mut s = Shape { name: "", filter: NONE, sort: vec![], limit: 0, skip: 0, proj: None, needs: None, keys: false, bounded: false, hinted: false, leaps: false, gives: false, failed: None };
    let mut q = Query::default();
    // a query of a view is one of what the view reads
    let view = c.as_ref().is_some_and(|c| c.is_view());
    let mut body = b.to_vec();
    if view && matches!(name, "find" | "count" | "distinct") {
        let mut f = vec![];
        let d = f.begin();
        iter(b).for_each(|e| f.raw(e.t, if e.key == b"query" { b"filter" } else { e.key }, e.v));
        f.end(d);
        body.clear();
        let d = body.begin();
        body.str("aggregate", coll);
        body.raw(ARRAY, b"pipeline", &crate::users::stages(&f)?.b);
        get(b, b"collation").iter().for_each(|e| body.el(e));
        body.end(d);
    }
    let mut filter;
    let mut shown = None;
    let (mut n, mut rest) = (0, vec![]);
    let mut counted = None;
    let mut input = "$cursor";
    match if view { "aggregate" } else { name } {
        "find" => {
            let proj;
            (q, proj) = find_query(cx, b)?;
            shown = proj.clone();
            filter = doc(b, "filter");
            let given = doc(b, "projection");
            let whole = |e: El| !e.key.contains(&b'.') && matches!(e.t, BOOL | I32 | I64 | DOUBLE | DEC);
            s.proj = proj.map(|_| (given.clone(), iter(&given).all(whole)));
            if opt_bool(b, "showRecordId", false) && !q.keys {
                let mut o = vec![];
                let d = o.begin();
                iter(&given).for_each(|e| o.el(&e));
                o.doc("$recordId", &doc_of("$meta", STR, &V::str("recordId").b));
                o.end(d);
                s.proj = Some((o, false));
                s.hinted = true;
            }
        }
        "count" | "distinct" => {
            q.filter = cx.filter(get(b, b"query").filter(|q| !q.is_nullish()))?;
            q.hint = hint(b)?;
            q.fields = Some(opt_str(b, "key").map(str::to_string).into_iter().collect());
            filter = doc(b, "query");
            if name == "count" {
                s.name = "COUNT";
                (q.skip, q.limit) = (opt_int(b, "skip", 0), opt_int(b, "limit", 0).abs());
            }
        }
        "findAndModify" | "findandmodify" => {
            q.filter = cx.filter(get(b, b"query").filter(|q| !q.is_nullish()))?;
            crate::cmd::modification(cx, b)?;
            if c.is_none() && crate::admin::colls(&cx.srv.db, db)?.is_empty() {
                return err(26, format!("database {db} does not exist"));
            }
            (q.sort, q.hint) = (meta::knowing(meta::of_filter(&q.filter), || crate::cmd::sort(b, "sort"))?, hint(b)?);
            natural(&q.sort, b)?;
            filter = doc(b, "query");
            s.gives = true;
            s.name = if opt_bool(b, "remove", false) { "DELETE" } else { "UPDATE" };
            let fields = doc(b, "fields");
            s.proj = (!is_empty(&fields)).then_some((fields, false));
            q.limit = 1;
        }
        "update" | "delete" => {
            let k = if name == "update" { "updates" } else { "deletes" };
            let mut all: Vec<Vec<u8>> = match get(b, k.as_bytes()) {
                Some(e) if e.t == ARRAY => {
                    if let Some(x) = e.items().find(|x| x.t != DOC) {
                        return err(TYPE, format!("BSON field '{name}.{k}.{}' is the wrong type '{}', expected type 'object'", String::from_utf8_lossy(x.key), type_name(x.t)));
                    }
                    e.items().map(|e| e.v.to_vec()).collect()
                }
                _ => cx.docs(k)?.0.map(<[u8]>::to_vec).collect(),
            };
            crate::cmd::explained(cx, name, &all)?;
            let one = all.remove(0);
            crate::cmd::collate(name, &one, c.as_deref())?;
            q.filter = cx.filter(get(&one, b"q"))?;
            (q.sort, q.hint) = (meta::knowing(meta::of_filter(&q.filter), || crate::cmd::sort(&one, "sort"))?, hint(&one)?);
            filter = doc(&one, "q");
            let many = if name == "update" { opt_bool(&one, "multi", false) } else { opt_int(&one, "limit", 0) == 0 };
            q.limit = !many as i64;
            s.name = match (name, many) {
                ("update", _) => "UPDATE",
                (_, true) => "BATCHED_DELETE",
                _ => "DELETE",
            };
        }
        "aggregate" | "mapReduce" | "mapreduce" => {
            let reduces = matches!(name, "mapReduce" | "mapreduce");
            let (mut a, mut stages) = if !reduces {
                (open_agg(cx, &body)?.0, get(&body, b"pipeline").iter().flat_map(|p| p.items()).map(|s| s.v.to_vec()).collect::<Vec<_>>())
            } else {
                let job = crate::mapreduce::open(cx, &body, &iter(&body).next().unwrap_or(El::MISSING), true)?;
                (job.agg, job.stages)
            };
            while let Some(v) = c.as_ref().filter(|c| c.is_view()).and_then(|c| c.options().view.clone()) {
                stages.splice(..0, iter(&v.pipeline).map(|s| s.v.to_vec()));
                ns = format!("{db}.{}", v.on);
                c = find_any(&cx.srv.db, &cx.run, &ns)?;
            }
            let all: Vec<Part> = stages.iter().map_while(|s| iter(s).next().filter(|e| e.key == b"$match").map(|e| Part::read(e.v))).collect();
            s.filter = Part::list(all, true);
            filter = s.filter.doc();
            counted = a.counted;
            if let Some(cu) = &a.cursor {
                s.leaps = cu.leaps();
                (s.sort, s.limit, s.skip) = (cu.q.sort.clone(), cu.q.limit, cu.q.skip);
                s.hinted = cu.q.hint.is_some();
                s.needs = cu.q.fields.as_ref().filter(|f| !f.is_empty()).map(|f| crate::oplog::doc(|o| {
                    f.iter().for_each(|f| o.i32(f, 1));
                    if !f.iter().any(|f| f == "_id") {
                        o.i32("_id", 0);
                    }
                }));
                if a.covered {
                    let mut o = vec![];
                    let d = o.begin();
                    let fields = cu.q.fields.clone().unwrap_or_default();
                    fields.iter().for_each(|f| o.i32(f, 1));
                    if !fields.iter().any(|f| f == "_id") {
                        o.i32("_id", 0);
                    }
                    o.end(d);
                    s.proj = Some((o, true));
                }
                if let Some((g, n)) = stages.first().and_then(|s| get(s, b"$geoNear")).zip(cu.q.filter.near()) {
                    s.filter = near_filter(g.v, n);
                    filter = s.filter.doc();
                    rest = stages.split_off(1);
                    s.limit = 0;
                    input = "$geoNearCursor";
                } else if stages.iter().any(|s| !planned(s)) {
                    rest = stages.iter().skip_while(|s| planned(s)).cloned().collect();
                    // the first projection is part of the plan when only filters come before it
                    let first = rest.first().and_then(|r| iter(r).next()).filter(|p| matches!((p.key, p.t), (b"$project", DOC) | (b"$unset", STR | ARRAY)));
                    let lead = stages.len() - rest.len();
                    if let Some(p) = first.filter(|_| !reduces && stages[..lead].iter().all(|s| get(s, b"$match").is_some())) {
                        let spec = if p.t == DOC {
                            p.v.to_vec()
                        } else {
                            crate::oplog::doc(|o| if p.t == STR { o.i32(p.as_str().unwrap_or(""), 0) } else { p.items().filter_map(|x| x.as_str()).for_each(|k| o.i32(k, 0)) })
                        };
                        let whole = iter(&spec).all(|e| !e.key.contains(&b'.') && matches!(e.t, BOOL | I32 | I64 | DOUBLE | DEC));
                        rest.remove(0);
                        s.proj = Some((spec, whole));
                        // without other stages it is all one plan
                    } else if reduces {
                        s.proj = Some((iter(&rest.remove(0)).next().map_or(vec![], |p| p.v.to_vec()), false));
                    }
                }
            }
            if a.moved {
                // the plan has them
                let first = |s: &Vec<u8>| planned(s) && get(s, b"$match").is_none();
                let i = rest.iter().take_while(|s| !first(s)).count();
                let n = rest[i..].iter().take_while(|s| first(s)).count();
                rest.drain(i..i + n);
            }
            if run && crate::stage::stores(b).is_none() {
                let mut env = Env::new(cx.srv, &mut cx.run, cx.db);
                loop {
                    match a.next(&mut env, 1000) {
                        Ok(None) => break,
                        Ok(Some(_)) => {
                            a.took();
                            n += 1;
                        }
                        Err(e) if told(&e) => {
                            s.failed = Some((e, false));
                            break;
                        }
                        Err(e) => return Err(e),
                    }
                }
            }
        }
        _ => return err(59, format!("Explain failed due to unknown command: {name}")),
    }
    let quick = counted.is_some() || s.name == "COUNT" && matches!(q.filter, M::True) && q.hint.is_none();
    if !matches!(name, "aggregate" | "mapReduce" | "mapreduce") && !view {
        s.filter = Part::read(&filter);
        (s.sort, s.keys, s.bounded) = (q.sort.clone(), q.keys, q.bounds.is_some());
        s.hinted |= q.hint.is_some();
        if matches!(name, "find" | "count") {
            (s.limit, s.skip) = (q.limit, q.skip);
        }
        crate::search::absent(&q.filter, c.as_ref(), &ns)?;
        if let Some(c) = &c {
            let mut r = Run { deadline: cx.run.deadline, killed: cx.run.killed.clone(), settings: cx.run.settings.clone(), ..Default::default() };
            if quick {
                n = c.look()?.ids.count as i64;
            } else {
                let filter = q.filter.clone();
                let mut cu = Cursor::open(&cx.srv.db, c.clone(), q, &mut r)?;
                let mut late = false;
                let key = opt_str(b, "key").unwrap_or("");
                let leap = if name == "distinct" { crate::distinct::leap(c, &cu.plan, &cu.q.filter, key, &mut r)? } else { None };
                s.leaps = leap.is_some();
                let done = if let Some((l, _)) = leap.filter(|_| run) {
                    l.walk(&cx.srv.db, c, &cu.q.filter, &mut r, &mut |_| {
                        n += 1;
                        Ok(true)
                    })
                } else if run && !s.leaps {
                    let mut room = vec![];
                    cu.each(&cx.srv.db, &mut r, &mut |_, doc| {
                        if let Some(p) = &shown {
                            room.clear();
                            late = true;
                            p.apply(doc, &filter, &mut room)?;
                            late = false;
                        }
                        n += 1;
                        Ok(true)
                    })
                } else {
                    Ok(())
                };
                match done {
                    Err(e) if told(&e) => s.failed = Some((e, late)),
                    r => r?,
                }
                if let (true, "count", Access::Index { covered: true, ranges, .. }) = (run, name, &cu.plan.access) {
                    r.keys += ranges.len() as u64; // the key after each range
                }
            }
            (cx.run.docs, cx.run.keys, cx.run.spills, cx.run.plan_detail, cx.run.filtered) = (r.docs, r.keys, r.spills, r.plan_detail, r.filtered);
        }
    }
    let plan = cx.run.plan_detail.clone();
    if name == "distinct" && s.proj.is_none() && matches!(&plan, Some(Plan { access: Access::Index { covered: true, .. }, .. })) {
        let key = opt_str(b, "key").unwrap_or("");
        let mut o = vec![];
        let d = o.begin();
        if key != "_id" {
            o.i32("_id", 0);
        }
        o.i32(key, 1);
        o.end(d);
        s.proj = Some((o, true));
    }
    if let Some(t) = plan.as_ref().and_then(|p| text_of(&p.access)) {
        s.filter.fill(t);
    }
    let tree = |ran: Ran| {
        let (Some(c), true) = (&c, (plan.is_some() || quick) && s.filter != Part::never()) else {
            let mut o = vec![];
            let d = o.begin();
            o.str("stage", "EOF");
            o.str("type", if c.is_none() { "nonExistentNamespace" } else { "predicateEvalsToFalse" });
            o.end(d);
            if s.name.is_empty() || c.is_none() && s.name != "COUNT" {
                return o;
            }
            let mut all = vec![];
            let d = all.begin();
            all.str("stage", s.name);
            all.doc("inputStage", &o);
            all.end(d);
            return all;
        };
        let t = Tree { s: &s, c, ran };
        plan.as_ref().map_or_else(|| t.counted(counted.unwrap_or(n), None, "RECORD_STORE_FAST_COUNT"), |p| t.plan(p))
    };
    let show = |o: &mut Vec<u8>, cx: &Cx| {
        let p = o.begin_el(DOC, b"queryPlanner");
        let w = tree(None);
        let stage = opt_str(&w, "stage").unwrap_or("");
        o.str("namespace", &ns);
        if !quick && !matches!(stage, "EXPRESS_UPDATE" | "EXPRESS_DELETE") && !(c.is_none() && !s.name.is_empty()) {
            o.doc("parsedQuery", &s.filter.doc());
        }
        // a count that reads no documents is not planned
        let planned = stage != "RECORD_STORE_FAST_COUNT";
        if planned {
            o.bool("indexFilterSet", cx.run.filtered);
        }
        let needs = s.needs.as_deref().or(s.proj.as_ref().map(|p| &p.0[..]));
        if planned {
            let (shape, key) = hashes(&query::parse_filter(&filter).unwrap_or(M::True), &s.sort, needs, c.as_deref());
            o.str("queryHash", &shape);
            o.str("planCacheShapeHash", &shape);
            o.str("planCacheKey", &key);
        }
        o.int("optimizationTimeMillis", 0);
        for k in ["maxIndexedOrSolutionsReached", "maxIndexedAndSolutionsReached", "maxScansToExplodeReached", "prunedSimilarIndexes"] {
            o.bool(k, false);
        }
        if let Some(s) = &cx.run.settings {
            o.doc("querySettings", &s.doc());
        }
        let first = |w: &[u8]| {
            let mut o = vec![];
            let d = o.begin();
            o.bool("isCached", false);
            iter(w).for_each(|e| o.el(&e));
            o.end(d);
            o
        };
        o.doc("winningPlan", &first(&w));
        o.raw(ARRAY, b"rejectedPlans", EMPTY);
        o.end(p);
        if run {
            let p = o.begin_el(DOC, b"executionStats");
            let given = if s.name.is_empty() || s.gives { n } else { 0 };
            let took = start.elapsed();
            o.bool("executionSuccess", s.failed.is_none());
            if let Some((e, _)) = &s.failed {
                o.str("errorMessage", &e.msg);
                o.i32("errorCode", e.code);
            }
            o.int("nReturned", given);
            o.int("executionTimeMillis", took.as_millis() as i64);
            o.int("executionTimeMicros", took.as_micros() as i64);
            o.int("totalKeysExamined", cx.run.keys as i64);
            o.int("totalDocsExamined", cx.run.docs as i64);
            if s.failed.is_some() {
                o.bool("failed", true);
            }
            o.doc("executionStages", &first(&tree(Some((n, &cx.run)))));
            if opt_str(cx.body, "verbosity").is_none_or(|v| v == "allPlansExecution") {
                o.raw(ARRAY, b"allPlansExecution", EMPTY);
            }
            o.end(p);
        }
    };
    o.str("explainVersion", "1");
    if rest.is_empty() && input == "$cursor" {
        show(o, cx);
    } else {
        let a = o.begin_el(ARRAY, b"stages");
        let x = o.begin_el(DOC, b"0");
        let y = o.begin_el(DOC, input.as_bytes());
        show(o, cx);
        o.end(y);
        o.end(x);
        rest.iter().enumerate().for_each(|(i, s)| o.raw(DOC, &idx(i + 1), s));
        o.end(a);
    }
    if !coll.is_empty() || name == "aggregate" {
        crate::seen::hash_of(b, &format!("{db}.{coll}")).iter().for_each(|h| o.str("queryShapeHash", h));
    }
    if o.len() + command.len() > crate::store::MAX_DOC {
        o.str("warning", "'command' has been omitted due to BSON size limit");
    } else {
        let d = o.begin_el(DOC, b"command");
        iter(command).for_each(|e| o.el(&e));
        if get(command, b"$db").is_none() {
            o.str("$db", cx.db);
        }
        o.end(d);
    }
    let d = o.begin_el(DOC, b"serverInfo");
    o.str("host", &host());
    o.i32("port", cx.srv.port as i32);
    o.str("version", VERSION);
    o.str("gitVersion", crate::server::BUILD);
    o.end(d);
    // the settings that say how a query runs
    let d = o.begin_el(DOC, b"serverParameters");
    for k in ["internalQueryFacetMaxOutputDocSizeBytes", "internalLookupStageIntermediateDocumentMaxSizeBytes", "internalQueryProhibitBlockingMergeOnMongoS", "internalQueryFrameworkControl", "internalQueryPlannerIgnoreIndexWithCollationForRegex"] {
        crate::params::put(cx, k, o);
    }
    o.end(d);
    Ok(())
}
/// The filter a $geoNear stage stands for.
fn near_filter(g: &[u8], n: &Near) -> Part {
    let mut o = vec![];
    let all = o.begin();
    let d = o.begin_el(DOC, n.path.s.as_bytes());
    if let Some(e) = get(g, b"near") {
        o.raw(e.t, if n.legacy && n.spherical { b"$nearSphere" } else { b"$near" }, e.v);
    }
    for k in ["minDistance", "maxDistance"] {
        if let Some(x) = get(g, k.as_bytes()).and_then(|e| e.is_num().then(|| e.as_f64())) {
            o.f64(&format!("${k}"), x);
        }
    }
    o.end(d);
    o.end(all);
    let query = get(g, b"query").filter(|e| e.t == DOC).map(|e| Part::read(e.v));
    Part::list(query.into_iter().chain([Part::read(&o)]).collect(), true)
}

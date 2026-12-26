//! Aggregation pipelines. Documents are pushed through the stages one at a time.
use crate::bson::*;
use crate::dec::Dec;
use crate::err::*;
use crate::exec::{Cursor, Query, Run, sort_key, values};
use crate::follow::{Tap, Token};
use crate::expr::{self, Ctx, Ex, SortSpec};
use crate::project::Proj;
use crate::query::{self, Cmp, M, P, Path, key_str};
use crate::search::absent;
use crate::store::{Db, MAX_DOC};
use crate::work::{self, Mem};
use std::cmp::Ordering;
use std::collections::HashMap;

#[derive(Clone)]
pub struct AccDef {
    name: String,
    op: &'static str,
    arg: Ex,
    n: Option<Ex>,
    sort: SortSpec,
}
#[derive(Clone)]
pub enum Key {
    Ex(Ex),
    Bucket(Ex, Vec<V<'static>>, Option<V<'static>>),
}
#[derive(Clone)]
pub struct Lookup {
    from: String,
    local: Option<Path>,
    foreign: Option<Path>,
    lets: Vec<(String, Ex)>,
    pipe: Vec<Stage>,
    to: Path,
    far: Far,
}
/// At a router: a pipeline as it was given, for the shards, and the values of variables around it.
type Far = Option<Box<(Vec<Vec<u8>>, Vec<(String, V<'static>)>)>>;
fn far(p: Option<El>) -> Far {
    let p = p.filter(|_| crate::router::on());
    if !crate::router::on() || p.as_ref().and_then(|p| p.items().next()).is_some_and(|s| get(s.v, b"$documents").is_some()) {
        return None;
    }
    Some(Box::new((p.iter().flat_map(|p| p.items()).map(|s| s.v.to_vec()).collect(), vec![])))
}
#[derive(Clone)]
pub struct Win {
    to: Path,
    acc: AccDef,
    /// Rows relative to the current one; None is unbounded.
    lo: Option<f64>,
    hi: Option<f64>,
    range: Option<i64>, // bounds are values of the sort field, in this unit
    shift: Option<(i64, Ex)>,
}
#[derive(Clone)]
pub enum Stage {
    Match(M),
    Project(Proj),
    Group(Key, Vec<AccDef>),
    Sort(SortSpec),
    Limit(i64),
    Skip(i64),
    Count(String),
    Unwind {
        path: Path,
        index: Option<Path>,
        keep: bool,
    },
    Root(Ex),
    Lookup(Box<Lookup>),
    Facet(Vec<(String, Vec<Stage>)>),
    Window {
        by: Ex,
        sort: SortSpec,
        out: Vec<Win>,
    },
    Sample(usize),
    Union(String, Vec<Stage>, Far),
    /// $changeStreamSplitLargeEvent; how many parts of the first event the client has already.
    Split(u32),
    /// A first stage that makes its own documents: name and argument.
    Source(String, Vec<u8>),
}

const MAX_STAGES: usize = 1000;
const ACCS: &[&str] =
    &["$sum", "$avg", "$min", "$max", "$first", "$last", "$push", "$addToSet", "$stdDevPop", "$stdDevSamp", "$mergeObjects", "$count", "$firstN", "$lastN", "$minN", "$maxN", "$top", "$bottom", "$topN", "$bottomN"];

fn acc(name: &str, e: &El) -> Res<AccDef> {
    let one = if e.t == DOC { iter(e.v).next() } else { None };
    let Some(a) = one else { return err(40234, format!("The field '{name}' must be an accumulator object")) };
    if iter(e.v).count() != 1 {
        return err(40238, format!("The field '{name}' must specify one accumulator"));
    }
    let k = key_str(a.key)?;
    let Some(op) = ACCS.iter().find(|x| **x == k) else { return err(15952, format!("unknown group operator '{k}'")) };
    let mut d = AccDef { name: name.into(), op, arg: Ex::Const(V::null()), n: None, sort: vec![] };
    let part = |f: &str| match get(a.v, f.as_bytes()) {
        Some(x) if a.t == DOC => expr::parse(&x),
        _ => err(5787900, format!("Missing value for '{f}' in {k}")),
    };
    match *op {
        "$count" => {
            if a.t != DOC || !is_empty(a.v) {
                return err(15955, "$count takes no arguments, i.e. $count:{}");
            }
            d.op = "$sum";
            d.arg = Ex::Const(V::i32(1));
        }
        "$firstN" | "$lastN" | "$minN" | "$maxN" => {
            d.arg = part("input")?;
            d.n = Some(part("n")?);
        }
        "$top" | "$bottom" | "$topN" | "$bottomN" => {
            d.arg = part("output")?;
            if op.ends_with('N') {
                d.n = Some(part("n")?);
            }
            d.sort = match get(a.v, b"sortBy") {
                Some(s) => expr::parse_sort(&s)?,
                None => return err(5788005, format!("Missing value for 'sortBy' in {k}")),
            };
        }
        _ => {
            if a.t == ARRAY && iter(a.v).count() != 1 {
                return err(40237, format!("The {k} accumulator is a unary operator"));
            }
            d.arg = expr::parse(&if a.t == ARRAY { iter(a.v).next().unwrap() } else { a })?;
        }
    }
    Ok(d)
}
fn accs(d: &[u8], skip: &[u8]) -> Res<Vec<AccDef>> {
    iter(d)
        .filter(|e| e.key != skip)
        .map(|e| {
            let n = key_str(e.key)?;
            if n.contains('.') {
                return err(40235, format!("The field name '{n}' cannot contain '.'"));
            }
            if n.starts_with('$') {
                return err(40236, format!("The field name '{n}' cannot be an operator name"));
            }
            acc(n, &e)
        })
        .collect()
}

pub fn parse(p: &El) -> Res<Vec<Stage>> {
    if p.t != ARRAY {
        return err(TYPE, "'pipeline' option must be specified as an array");
    }
    let mut v = vec![];
    for (i, s) in iter(p.v).enumerate() {
        let one = if s.t == DOC { iter(s.v).next() } else { return err(TYPE, "Each element of the 'pipeline' array must be an object") };
        let Some(e) = one.filter(|_| iter(s.v).count() == 1) else { return err(40323, "A pipeline stage specification object must contain exactly one field.") };
        stage(key_str(e.key)?, &e, i, &mut v)?;
    }
    // each stage calls the next, so their number is also a depth
    if count(&v) > MAX_STAGES {
        return err(7749501, format!("Pipeline length must be no longer than {MAX_STAGES} stages."));
    }
    Ok(v)
}
fn count(v: &[Stage]) -> usize {
    v.iter()
        .map(|s| match s {
            Stage::Lookup(l) => 1 + count(&l.pipe),
            Stage::Union(_, p, _) => 1 + count(p),
            Stage::Facet(f) => 1 + f.iter().map(|x| count(&x.1)).sum::<usize>(),
            _ => 1,
        })
        .sum()
}
/// A path a stage writes to.
fn place(p: &str) -> Res<Path> {
    Ok(Path { segs: expr::path_segs(p)?, s: p.into() })
}
fn want_doc<'a>(name: &str, e: &El<'a>) -> Res<&'a [u8]> {
    if e.t == DOC { Ok(e.v) } else { err(PARSE, format!("{name} specification must be an object, got {}", type_name(e.t))) }
}
fn field_path(name: &str, e: Option<El>) -> Res<Path> {
    match e.and_then(|e| e.as_str()).and_then(|s| s.strip_prefix('$')) {
        Some(s) if !s.is_empty() && !s.starts_with('$') => place(s),
        _ => err(28818, format!("path option to {name} stage should be prefixed with a '$'")),
    }
}
fn sub(e: Option<El>, inside: &str) -> Res<Vec<Stage>> {
    let v = e.map_or(Ok(vec![]), |p| parse(&p))?;
    if v.iter().any(|s| matches!(s, Stage::Split(_)) || matches!(s, Stage::Facet(_)) && inside == "$facet" || matches!(s, Stage::Source(n, _) if n != "$documents")) {
        return err(40600, format!("a stage is not allowed to be used within a {inside} stage"));
    }
    Ok(v)
}
fn stage(name: &str, e: &El, at: usize, v: &mut Vec<Stage>) -> Res<()> {
    crate::status::stage(name);
    let s = match name {
        "$match" => {
            let m = query::parse_find(if e.t == DOC { e.v } else { return err(15959, "the match filter must be an expression in an object") })?;
            if at > 0 && m.has_text() {
                return err(17313, "$match with $text is only allowed as the first pipeline stage");
            }
            Stage::Match(m)
        }
        "$project" => Stage::Project(Proj::parse(if e.t == DOC { e.v } else { return err(15969, "$project specification must be an object") }, false)?),
        "$addFields" | "$set" => Stage::Project(Proj::add_fields(e)?),
        "$unset" => Stage::Project(Proj::unset(e)?),
        "$group" => {
            let d = want_doc(name, e)?;
            let Some(id) = get(d, b"_id") else { return err(15955, "a group specification must include an _id") };
            Stage::Group(Key::Ex(expr::parse(&id)?), accs(d, b"_id")?)
        }
        "$sort" => {
            if e.t != DOC {
                return err(15973, "the $sort key specification must be an object");
            }
            if is_empty(e.v) {
                return err(15976, "$sort stage must have at least one sort key");
            }
            Stage::Sort(expr::parse_sort(e)?)
        }
        "$limit" | "$skip" => {
            let Some(n) = e.as_i64().filter(|_| e.is_num()) else { return err(5107201, format!("invalid argument to {name} stage: Expected a number in: {name}: {}", expr::json(e))) };
            if n < 0 {
                return err(5107201, format!("invalid argument to {name} stage: Expected a non-negative number in: {name}: {n}"));
            }
            if n == 0 && name == "$limit" {
                return err(15958, "the limit must be positive");
            }
            if name == "$limit" { Stage::Limit(n) } else { Stage::Skip(n) }
        }
        "$count" => match e.as_str() {
            Some(s) if !s.is_empty() && !s.starts_with('$') && !s.contains(['.', '\0']) => Stage::Count(s.into()),
            _ => return err(40156, "the count field must be a non-empty string that does not start with '$' or contain '.'"),
        },
        "$unwind" => match e.t {
            STR => Stage::Unwind { path: field_path(name, Some(*e))?, index: None, keep: false },
            DOC => Stage::Unwind { path: field_path(name, get(e.v, b"path"))?, index: opt_str(e.v, "includeArrayIndex").map(place).transpose()?, keep: opt_bool(e.v, "preserveNullAndEmptyArrays", false) },
            _ => return err(15981, format!("expected either a string or an object as specification for $unwind stage, got {}", type_name(e.t))),
        },
        "$replaceRoot" => match get(want_doc(name, e)?, b"newRoot") {
            Some(r) => Stage::Root(expr::parse(&r)?),
            None => return err(40414, "BSON field '$replaceRoot.newRoot' is missing but a required field"),
        },
        "$replaceWith" => Stage::Root(expr::parse(e)?),
        "$sortByCount" => {
            let count = AccDef { name: "count".into(), op: "$sum", arg: Ex::Const(V::i32(1)), n: None, sort: vec![] };
            v.push(Stage::Group(Key::Ex(expr::parse(e)?), vec![count]));
            Stage::Sort(vec![(Path::new("count"), true)])
        }
        "$bucket" => {
            let d = want_doc(name, e)?;
            let (Some(by), Some(b)) = (get(d, b"groupBy"), get(d, b"boundaries").filter(|b| b.t == ARRAY)) else { return err(40198, "$bucket requires 'groupBy' and 'boundaries' to be specified.") };
            let bounds: Vec<V> = iter(b.v).map(|x| V::new(x.t, x.v)).collect();
            if bounds.len() < 2 {
                return err(40192, "The $bucket 'boundaries' field must have at least 2 values");
            }
            if bounds.windows(2).any(|w| w[0].el().cmp(&w[1].el()).is_ge()) {
                return err(40194, "The 'boundaries' option to $bucket must be sorted in ascending order");
            }
            let out = match get(d, b"output") {
                Some(o) if o.t == DOC => accs(o.v, b"")?,
                _ => vec![AccDef { name: "count".into(), op: "$sum", arg: Ex::Const(V::i32(1)), n: None, sort: vec![] }],
            };
            v.push(Stage::Group(Key::Bucket(expr::parse(&by)?, bounds, get(d, b"default").map(|x| V::new(x.t, x.v))), out));
            Stage::Sort(vec![(Path::new("_id"), false)])
        }
        "$lookup" => {
            let d = want_doc(name, e)?;
            let Some(to) = opt_str(d, "as") else { return err(PARSE, "must specify 'as' field for a $lookup") };
            let path = |k| opt_str(d, k).map(Path::new);
            let (local, foreign) = (path("localField"), path("foreignField"));
            let pipe = get(d, b"pipeline");
            if local.is_some() != foreign.is_some() || local.is_none() && pipe.is_none() {
                return err(PARSE, "$lookup requires either 'pipeline' or both 'localField' and 'foreignField' to be specified");
            }
            let mut lets = vec![];
            for x in get(d, b"let").iter().flat_map(|l| l.items()) {
                lets.push((key_str(x.key)?.to_string(), expr::parse(&x)?));
            }
            let (pipe, to) = (sub(pipe, "$lookup")?, place(to)?);
            Stage::Lookup(Box::new(Lookup { from: other(name, get(d, b"from"), &pipe)?, local, foreign, lets, pipe, to, far: far(get(d, b"pipeline")) }))
        }
        "$facet" => {
            let d = want_doc(name, e)?;
            if is_empty(d) {
                return err(40169, "the $facet specification must be a non-empty object");
            }
            let parts = iter(d).map(|x| Ok((key_str(x.key)?.to_string(), sub(Some(x), name)?))).collect::<Res<Vec<_>>>()?;
            if parts.iter().any(|(_, p)| matches!(p.first(), Some(Stage::Match(m)) if m.has_text())) {
                return err(40218, "query requires text score metadata, but it is not available");
            }
            Stage::Facet(parts)
        }
        "$setWindowFields" => {
            let d = want_doc(name, e)?;
            let sort = get(d, b"sortBy").map_or(Ok(vec![]), |s| expr::parse_sort(&s))?;
            let by = get(d, b"partitionBy").map_or(Ok(Ex::Const(V::null())), |x| expr::parse(&x))?;
            let Some(o) = get(d, b"output").filter(|o| o.t == DOC) else { return err(PARSE, "$setWindowFields requires an 'output' object") };
            let out = iter(o.v).map(|x| window(&x, &sort)).collect::<Res<_>>()?;
            Stage::Window { by, sort, out }
        }
        "$sample" => match get(want_doc(name, e)?, b"size").filter(|s| s.is_num()) {
            Some(n) if n.as_f64() > 0.0 => Stage::Sample(n.as_i64().unwrap_or(1) as usize),
            _ => return err(28747, "size argument to $sample must be a positive integer"),
        },
        "$unionWith" => match e.t {
            STR => Stage::Union(e.as_str().unwrap_or("").into(), vec![], far(None)),
            _ => {
                let d = want_doc(name, e)?;
                let pipe = sub(get(d, b"pipeline"), name)?;
                Stage::Union(other(name, get(d, b"coll"), &pipe)?, pipe, far(get(d, b"pipeline")))
            }
        },
        "$changeStreamSplitLargeEvent" => {
            if e.t != DOC || !is_empty(e.v) {
                return err(7182800, "$changeStreamSplitLargeEvent spec should be an empty object");
            }
            Stage::Split(0)
        }
        "$changeStream" | "$collStats" | "$indexStats" | "$currentOp" | "$documents" | "$listLocalSessions" | "$listSessions" | "$querySettings" => {
            if at != 0 {
                return err(40602, format!("{name} is only valid as the first stage in a pipeline."));
            }
            Stage::Source(name.into(), {
                let mut o = Vec::new();
                let d = o.begin();
                o.raw(e.t, b"", e.v);
                o.end(d);
                o
            })
        }
        _ => return err(40324, format!("Unrecognized pipeline stage name: '{name}'")),
    };
    v.push(s);
    Ok(())
}
/// The other collection a stage names. It may only be missing when the pipeline brings its own documents.
fn other(stage: &str, e: Option<El>, pipe: &[Stage]) -> Res<String> {
    match e {
        Some(e) if e.as_str().is_some_and(|s| !s.is_empty()) => Ok(e.as_str().unwrap_or("").into()),
        None if matches!(pipe.first(), Some(Stage::Source(..))) => Ok(String::new()),
        _ => err(PARSE, format!("{stage} must name the other collection of this database with a string")),
    }
}
fn window(e: &El, sort: &SortSpec) -> Res<Win> {
    let to = place(key_str(e.key)?)?;
    let d = want_doc("window function", e)?;
    let win = get(d, b"window");
    let Some(f) = iter(d).find(|x| x.key != b"window") else { return err(PARSE, format!("Expected a $-prefixed window function for {}", to.s)) };
    let k = key_str(f.key)?;
    let mut w = Win { to, acc: AccDef { name: String::new(), op: "$sum", arg: Ex::Const(V::null()), n: None, sort: vec![] }, lo: None, hi: None, range: None, shift: None };
    if let Some(op) = ["$rank", "$denseRank", "$documentNumber"].iter().find(|n| **n == k) {
        if sort.len() != 1 {
            return err(5371602, format!("{k} must be specified with a top level sortBy expression with exactly one element"));
        }
        w.acc.op = op;
        return Ok(w);
    }
    if k == "$shift" {
        let Some(o) = get(f.v, b"output") else { return err(PARSE, "$shift requires an 'output' expression.") };
        let def = get(f.v, b"default").map_or(Ok(Ex::Const(V::null())), |x| expr::parse(&x))?;
        w.acc.arg = expr::parse(&o)?;
        w.shift = Some((opt_int(f.v, "by", 0), def));
        return Ok(w);
    }
    let mut one = Vec::new();
    let a = one.begin();
    one.el(&f);
    one.end(a);
    w.acc = acc("w", &El { t: DOC, key: b"", v: &one })?;
    if let Some(x) = win {
        let docs = get(x.v, b"documents");
        let Some(b) = docs.or(get(x.v, b"range")).filter(|b| b.t == ARRAY && iter(b.v).count() == 2) else { return err(PARSE, "Window bounds must be a 2-element array") };
        let mut b = iter(b.v).map(|b| match b.as_str() {
            Some("unbounded") => Ok(None),
            Some("current") => Ok(Some(0.0)),
            _ if b.is_num() => Ok(Some(b.as_f64())),
            _ => err(PARSE, "Window bounds must be 'unbounded', 'current' or a number"),
        });
        w.lo = b.next().unwrap()?;
        w.hi = b.next().unwrap()?;
        if docs.is_none() {
            if sort.len() != 1 {
                return err(5339902, "Range-based bounds require sortBy a single field");
            }
            w.range = Some(match opt_str(x.v, "unit") {
                None => 1,
                Some("millisecond") => 1,
                Some("second") => 1000,
                Some("minute") => 60_000,
                Some("hour") => 3_600_000,
                Some("day") => 86_400_000,
                Some("week") => 604_800_000,
                Some(u) => return bad(format!("window unit '{u}' is not supported")),
            });
        }
    }
    Ok(w)
}

// ---- accumulators ----

enum St {
    /// Whole numbers, doubles and decimals are summed apart.
    Num { i: i64, f: f64, err: f64, dec: Option<Dec>, kind: u8, n: u64 },
    One(Option<V<'static>>),
    List(Vec<V<'static>>),
    Set(Vec<V<'static>>, HashMap<u64, u32>),
    Dev(Vec<f64>),
    Doc(Vec<u8>),
    Top(Vec<(Vec<u8>, V<'static>)>, u64),
}
impl AccDef {
    fn start(&self) -> St {
        match self.op {
            "$sum" | "$avg" => St::Num { i: 0, f: 0.0, err: 0.0, dec: None, kind: I32, n: 0 },
            "$min" | "$max" | "$first" | "$last" => St::One(None),
            "$addToSet" => St::Set(vec![], HashMap::new()),
            "$stdDevPop" | "$stdDevSamp" => St::Dev(vec![]),
            "$mergeObjects" => St::Doc(EMPTY.to_vec()),
            "$top" | "$bottom" | "$topN" | "$bottomN" => St::Top(vec![], 0),
            _ => St::List(vec![]),
        }
    }
    fn limit(&self) -> Res<usize> {
        let Some(n) = &self.n else { return Ok(1) };
        let v = n.run(EMPTY)?;
        match v.el().as_i64() {
            Some(n) if n > 0 => Ok(n as usize),
            _ => err(5787908, format!("'n' must be greater than 0, found {}", expr::json(&v.el()))),
        }
    }
    /// Takes in one document. Gives how much more memory that holds.
    fn add(&self, s: &mut St, c: &Ctx, doc: &[u8]) -> Res<isize> {
        if let St::One(Some(_)) = s
            && self.op == "$first"
        {
            return Ok(0);
        }
        let v = self.arg.eval(c)?;
        self.value(s, v, doc)
    }
    fn value(&self, s: &mut St, v: V, doc: &[u8]) -> Res<isize> {
        const EACH: isize = 64;
        let size = |v: &V| v.b.len() as isize + EACH;
        let mut grew = 0;
        match s {
            St::Num { i, f, err, dec, kind, n } => {
                let e = v.el();
                match e.t {
                    I32 | I64 => {
                        let x = e.as_i64().unwrap();
                        match i.checked_add(x) {
                            Some(r) => *i = r,
                            None => {
                                *f += *i as f64 + x as f64;
                                *i = 0;
                                *kind = DOUBLE;
                            }
                        }
                        if e.t == I64 && *kind == I32 {
                            *kind = I64;
                        }
                    }
                    DEC => *dec = Some(dec.unwrap_or(Dec::int(0)).add(e.as_dec())),
                    DOUBLE => {
                        // compensated, so that long sums keep their last digits
                        let x = e.as_f64();
                        let t = *f + x;
                        if t.is_finite() {
                            *err += if f.abs() >= x.abs() { (*f - t) + x } else { (x - t) + *f };
                        }
                        *f = t;
                        *kind = DOUBLE;
                    }
                    _ => return Ok(0),
                }
                *n += 1;
            }
            St::One(o) => {
                let better = match (self.op, &*o) {
                    ("$min" | "$max", _) if v.is_nullish() => false,
                    ("$min", Some(x)) => v.el().cmp(&x.el()) == Ordering::Less,
                    ("$max", Some(x)) => v.el().cmp(&x.el()) == Ordering::Greater,
                    ("$first", Some(_)) => false,
                    _ => true,
                };
                if better {
                    grew = size(&v) - o.as_ref().map_or(0, size);
                    *o = Some(v.owned());
                }
            }
            St::Set(l, h) => {
                if v.t != MISSING {
                    let k = v.el().hash();
                    let seen = match h.get(&k) {
                        // two values with one hash are next to impossible, but must not be taken for one
                        Some(&i) => l[i as usize].el().same(&v.el()) || l.iter().any(|x| x.el().same(&v.el())),
                        None => false,
                    };
                    if !seen {
                        h.insert(k, l.len() as u32);
                        grew = size(&v);
                        l.push(v.owned());
                    }
                }
            }
            St::Dev(l) => {
                if v.el().is_num() {
                    l.push(v.el().as_f64());
                    grew = 8;
                }
            }
            St::Doc(d) => match v.t {
                DOC => {
                    work::spend((d.len() + v.b.len()) / 64)?;
                    let new = expr::merge(d, &v.b);
                    work::room(new.len())?;
                    grew = new.len() as isize - d.len() as isize;
                    *d = new;
                }
                NULL | MISSING | UNDEF => {}
                _ => return err(40400, format!("$mergeObjects requires object inputs, but input {} is of type {}", expr::json(&v.el()), type_name(v.t))),
            },
            St::Top(l, seq) => {
                let mut k = vec![];
                sort_key(doc, &self.sort, &mut k)?;
                *seq += 1;
                k.extend_from_slice(&seq.to_be_bytes());
                let n = self.limit()?;
                let at = l.partition_point(|x| x.0 < k);
                work::spend(l.len() / 8)?;
                let held = |x: &(Vec<u8>, V)| x.0.len() as isize + size(&x.1);
                let v = if v.t == MISSING { V::null() } else { v.owned() };
                if self.op.starts_with("$top") {
                    if at < n {
                        l.insert(at, (k, v));
                        grew = held(&l[at]) - l.get(n).map_or(0, held);
                        l.truncate(n);
                    }
                } else if at > 0 || l.len() < n {
                    l.insert(at, (k, v));
                    grew = held(&l[at]);
                    if l.len() > n {
                        grew -= held(&l[0]);
                        l.remove(0);
                    }
                }
            }
            St::List(l) => {
                let v = if v.t != MISSING {
                    v.owned()
                } else if self.op == "$push" {
                    return Ok(0);
                } else {
                    V::null()
                };
                grew = size(&v);
                match self.op {
                    "$push" => l.push(v),
                    "$firstN" => {
                        if l.len() < self.limit()? {
                            l.push(v);
                        } else {
                            grew = 0;
                        }
                    }
                    "$lastN" => {
                        if l.len() == self.limit()? {
                            work::spend(l.len() / 8)?;
                            grew -= size(&l[0]);
                            l.remove(0);
                        }
                        l.push(v);
                    }
                    _ => {
                        if v.is_nullish() {
                            return Ok(0);
                        }
                        work::spend(l.len() / 8)?;
                        let min = self.op == "$minN";
                        let at = l.partition_point(|x| (x.el().cmp(&v.el()) == Ordering::Greater) != min || x.el().same(&v.el()));
                        l.insert(at, v);
                        let n = self.limit()?;
                        grew -= l.get(n).map_or(0, size);
                        l.truncate(n);
                    }
                }
            }
        }
        Ok(grew)
    }
    fn finish(&self, s: &St) -> V<'static> {
        match s {
            St::Num { i, f, err, dec, kind, n } => {
                let total = *f + *err + *i as f64;
                if let Some(d) = dec {
                    let mut d = d.add(Dec::int(*i));
                    if *kind == DOUBLE {
                        d = d.add(Dec::from_f64_full(*f)).add(Dec::from_f64_full(*err));
                    }
                    return V::dec(if self.op == "$avg" { d.div(Dec::int(*n as i64)) } else { d });
                }
                match (self.op, *kind) {
                    ("$avg", _) if *n == 0 => V::null(),
                    ("$avg", _) => V::f64(total / *n as f64),
                    (_, DOUBLE) => V::f64(total),
                    (_, I64) => V::i64(*i),
                    _ => V::int(*i),
                }
            }
            St::One(v) => v.clone().filter(|v| v.t != MISSING).unwrap_or(V::null()),
            St::List(l) | St::Set(l, _) => V::array(l.iter().map(|v| V::of(v.el()))),
            St::Dev(l) => expr::std_dev(l, self.op == "$stdDevSamp").map_or(V::null(), V::f64),
            St::Doc(d) => V::new(DOC, d),
            St::Top(l, _) if self.n.is_some() => V::array(l.iter().map(|v| V::of(v.1.el()))),
            St::Top(l, _) => l.first().map_or(V::null(), |v| v.1.clone()),
        }
    }
}

// ---- running ----

#[derive(Default)]
struct Hash64(u64);
impl std::hash::Hasher for Hash64 {
    fn write(&mut self, _: &[u8]) {}
    fn write_u64(&mut self, x: u64) {
        self.0 = x;
    }
    fn finish(&self) -> u64 {
        self.0
    }
}
type ByHash = HashMap<u64, u32, std::hash::BuildHasherDefault<Hash64>>;
#[derive(Default)]
struct Groups {
    find: ByHash,
    list: Vec<(V<'static>, u32, Vec<St>)>, // id, next with the same hash, accumulators
}
enum Work {
    None,
    Left(i64),
    Groups(Groups),
    /// Sort: key, number, document; `top` to keep, 0 for all.
    Sort {
        v: Vec<(Vec<u8>, u64, Vec<u8>)>,
        n: u64,
        top: usize,
    },
    Docs(Vec<Vec<u8>>, u64),
    Facet(Vec<Pipe>),
}
struct Op {
    s: Stage,
    w: Work,
    buf: Vec<u8>,
    mem: Mem,
}
/// Finished documents.
#[derive(Default)]
struct Out {
    buf: Vec<u8>,
    n: usize,
    mem: Mem,
}

#[derive(Default)]
struct Pipe {
    ops: Vec<Op>,
    out: Out,
    closed: bool,
}
pub struct Env<'a> {
    pub db: &'a Db,
    pub run: &'a mut Run,
    pub dbname: &'a str,
}
/// Looks at a document a stage made: later stages and clients must be able to handle it.
fn made(doc: &[u8]) -> Res<()> {
    work::spend(doc.len() / 64 + 1)?;
    work::room(doc.len())?;
    if too_deep(doc) {
        return err(15, "a document made by the pipeline is nested too deeply");
    }
    Ok(())
}

impl Pipe {
    fn new(stages: Vec<Stage>) -> Pipe {
        let mut ops: Vec<Op> = vec![];
        let mut it = stages.into_iter().peekable();
        while let Some(s) = it.next() {
            let w = match &s {
                Stage::Limit(n) | Stage::Skip(n) => Work::Left(*n),
                Stage::Count(_) => Work::Left(0),
                Stage::Group(..) => Work::Groups(Groups::default()),
                Stage::Sort(_) => Work::Sort { v: vec![], n: 0, top: if let Some(Stage::Limit(n)) = it.peek() { *n as usize } else { 0 } },
                Stage::Window { .. } | Stage::Sample(_) => Work::Docs(vec![], 0),
                Stage::Facet(f) => Work::Facet(f.iter().map(|x| Pipe::new(x.1.clone())).collect()),
                _ => Work::None,
            };
            ops.push(Op { s, w, buf: vec![], mem: Mem::default() });
        }
        Pipe { ops, ..Default::default() }
    }
    fn feed(&mut self, doc: &[u8], env: &mut Option<Env>) -> Res<bool> {
        if !self.closed && !feed(&mut self.ops, doc, &mut self.out, env)? {
            self.closed = true;
        }
        Ok(!self.closed)
    }
    fn finish(&mut self, env: &mut Option<Env>) -> Res<()> {
        for i in 0..self.ops.len() {
            let (a, rest) = self.ops.split_at_mut(i + 1);
            a[i].flush(&mut |d, env| feed(rest, d, &mut self.out, env), env)?;
            a[i].mem.set(0)?;
        }
        self.closed = true;
        Ok(())
    }
}
/// Pushes one document into the stages. False: no more are wanted.
fn feed(ops: &mut [Op], doc: &[u8], out: &mut Out, env: &mut Option<Env>) -> Res<bool> {
    let Some((op, rest)) = ops.split_first_mut() else {
        if doc.len() > MAX_DOC + 16384 {
            return err(10334, format!("BSONObj size: {} is invalid. Size must be between 0 and 16793600(16MB)", doc.len()));
        }
        out.mem.grow(doc.len() as isize)?;
        out.buf.extend_from_slice(doc);
        out.n += 1;
        return Ok(true);
    };
    let Op { s, w, buf, mem } = op;
    work::spend(1)?;
    match (s, w) {
        (Stage::Match(m), _) => {
            let hit = if m.has_expr() { m.check(doc)? } else { m.matches(doc) };
            if hit { feed(rest, doc, out, env) } else { Ok(true) }
        }
        (Stage::Split(skip), _) => {
            if doc.len() <= MAX_DOC {
                return feed(rest, doc, out, env);
            }
            for part in crate::follow::split(doc, std::mem::take(skip))? {
                if !feed(rest, &part, out, env)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Stage::Project(p), _) => {
            buf.clear();
            p.apply(doc, &M::True, buf)?;
            feed(rest, buf, out, env)
        }
        (Stage::Root(e), _) => {
            let v = e.eval(&Ctx::new(doc))?;
            if v.t != DOC {
                return err(40228, format!("'newRoot' expression must evaluate to an object, but resulting value was: {}", if v.t == MISSING { "MISSING".into() } else { expr::json(&v.el()) }));
            }
            made(&v.b)?;
            feed(rest, &v.b, out, env)
        }
        (Stage::Skip(_), Work::Left(left)) => {
            if *left > 0 {
                *left -= 1;
                return Ok(true);
            }
            feed(rest, doc, out, env)
        }
        (Stage::Limit(_), Work::Left(left)) => {
            if *left == 0 {
                return Ok(false);
            }
            *left -= 1;
            let more = *left > 0;
            Ok(feed(rest, doc, out, env)? && more)
        }
        (Stage::Count(_), Work::Left(k)) => {
            *k += 1;
            Ok(true)
        }
        (Stage::Group(key, accs), Work::Groups(g)) => {
            let c = Ctx::new(doc);
            let id = match key {
                Key::Ex(e) => e.eval(&c)?,
                Key::Bucket(e, bounds, default) => {
                    let v = e.eval(&c)?;
                    let k = bounds.partition_point(|b| b.el().cmp(&v.el()).is_le());
                    match default {
                        _ if v.t != MISSING && k > 0 && k < bounds.len() => V::of(bounds[k - 1].el()),
                        Some(d) => V::of(d.el()),
                        None => return err(40066, "$switch could not find a matching branch for an input, and no default was specified."),
                    }
                }
            };
            let id = if id.t == MISSING { V::null() } else { id };
            let (had, size) = (g.list.len(), id.b.len());
            let i = g.slot(id, accs);
            let mut grew = if g.list.len() > had { size + 100 + accs.len() * std::mem::size_of::<St>() } else { 0 } as isize;
            for (a, s) in accs.iter().zip(&mut g.list[i].2) {
                grew += a.add(s, &c, doc)?;
            }
            mem.grow(grew)?;
            Ok(true)
        }
        (Stage::Sort(spec), Work::Sort { v, n, top }) => {
            let mut k = vec![];
            sort_key(doc, spec, &mut k)?;
            *n += 1;
            mem.grow((k.len() + doc.len() + 80) as isize)?;
            v.push((k, *n, doc.to_vec()));
            if *top > 0 && v.len() >= top.saturating_mul(2).saturating_add(64) {
                v.select_nth_unstable(*top - 1);
                v.truncate(*top);
                mem.set(v.iter().map(|x| x.0.len() + x.2.len() + 80).sum())?;
            }
            Ok(true)
        }
        (Stage::Unwind { path, index, keep }, _) => {
            let v = get_path(doc, path.s.as_bytes());
            let mut give = |x: Option<El>, i: Option<i64>, buf: &mut Vec<u8>| {
                buf.clear();
                set_path(doc, &path.segs, x.as_ref(), buf);
                if let Some(p) = index {
                    let mut b = Vec::new();
                    set_path(buf, &p.segs, Some(&i.map_or(V::null(), V::i64).el()), &mut b);
                    *buf = b;
                    made(buf)?;
                }
                work::spend(buf.len() / 64)?;
                feed(rest, buf, out, env)
            };
            match v {
                Some(a) if a.t == ARRAY && !is_empty(a.v) => {
                    for (i, x) in iter(a.v).enumerate() {
                        if !give(Some(x), Some(i as i64), buf)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                }
                Some(a) if a.t == ARRAY => {
                    if *keep {
                        give(None, None, buf)
                    } else {
                        Ok(true)
                    }
                }
                Some(a) if !a.is_nullish() => give(Some(a), None, buf),
                a => {
                    if *keep {
                        give(a, None, buf)
                    } else {
                        Ok(true)
                    }
                }
            }
        }
        (Stage::Lookup(l), _) => {
            let found = l.find(doc, env.as_mut().unwrap())?;
            buf.clear();
            set_path(doc, &l.to.segs, Some(&found.el()), buf);
            made(buf)?;
            feed(rest, buf, out, env)
        }
        (Stage::Facet(_), Work::Facet(p)) => {
            let mut more = false;
            for p in p {
                more |= p.feed(doc, env)?;
            }
            Ok(more)
        }
        (Stage::Window { .. }, Work::Docs(v, _)) => {
            mem.grow(doc.len() as isize + 64)?;
            v.push(doc.to_vec());
            Ok(true)
        }
        (Stage::Sample(k), Work::Docs(v, seen)) => {
            *seen += 1;
            if v.len() < *k {
                mem.grow(doc.len() as isize + 24)?;
                v.push(doc.to_vec());
            } else {
                let i = expr::random_u64() % *seen;
                if let Some(x) = v.get_mut(i as usize) {
                    mem.grow(doc.len() as isize - x.len() as isize)?;
                    *x = doc.to_vec();
                }
            }
            Ok(true)
        }
        _ => feed(rest, doc, out, env),
    }
}
impl Groups {
    fn slot(&mut self, id: V, accs: &[AccDef]) -> usize {
        let h = id.el().hash();
        let new = self.list.len() as u32;
        let next = match self.find.entry(h) {
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(new);
                u32::MAX
            }
            std::collections::hash_map::Entry::Occupied(mut e) => {
                let mut i = *e.get();
                while i != u32::MAX {
                    if self.list[i as usize].0.el().same(&id.el()) {
                        return i as usize;
                    }
                    i = self.list[i as usize].1;
                }
                e.insert(new)
            }
        };
        self.list.push((id.owned(), next, accs.iter().map(AccDef::start).collect()));
        new as usize
    }
}
type Sink<'s> = dyn FnMut(&[u8], &mut Option<Env>) -> Res<bool> + 's;
impl Op {
    /// At the end of the input: gives out what a stage was holding.
    fn flush(&mut self, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let buf = &mut self.buf;
        match (&self.s, std::mem::replace(&mut self.w, Work::None)) {
            (Stage::Count(f), Work::Left(n)) if n > 0 => {
                buf.clear();
                let d = buf.begin();
                buf.int(f, n);
                buf.end(d);
                sink(buf, env)?;
            }
            (Stage::Group(_, accs), Work::Groups(g)) => {
                for (id, _, st) in g.list {
                    buf.clear();
                    let d = buf.begin();
                    buf.raw(id.t, b"_id", &id.b);
                    for (a, s) in accs.iter().zip(&st) {
                        let v = a.finish(s);
                        buf.raw(v.t, a.name.as_bytes(), &v.b);
                        work::room(buf.len())?;
                    }
                    buf.end(d);
                    made(buf)?;
                    if !sink(buf, env)? {
                        break;
                    }
                }
            }
            (Stage::Sort(_), Work::Sort { mut v, top, .. }) => {
                if let Some(e) = env {
                    e.run.sorts += 1;
                }
                v.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
                if top > 0 {
                    v.truncate(top);
                }
                for x in v {
                    if !sink(&x.2, env)? {
                        break;
                    }
                }
            }
            (Stage::Facet(names), Work::Facet(mut p)) => {
                buf.clear();
                let d = buf.begin();
                for ((name, _), p) in names.iter().zip(&mut p) {
                    p.finish(env)?;
                    let a = buf.begin_el(ARRAY, name.as_bytes());
                    each_doc(&p.out.buf, |i, d| buf.raw(DOC, &idx(i), d));
                    buf.end(a);
                    p.out = Out::default();
                    work::room(buf.len())?;
                }
                buf.end(d);
                made(buf)?;
                sink(buf, env)?;
            }
            (Stage::Window { by, sort, out }, Work::Docs(docs, _)) => windows(docs, by, sort, out, sink, env)?,
            (Stage::Sample(_), Work::Docs(mut v, _)) => {
                for i in (1..v.len()).rev() {
                    v.swap(i, (expr::random_u64() % (i as u64 + 1)) as usize);
                }
                for x in v {
                    if !sink(&x, env)? {
                        break;
                    }
                }
            }
            (Stage::Union(from, pipe, far), _) => {
                let _deep = Deep::enter()?;
                let e = env.as_mut().unwrap();
                let mut docs = vec![];
                let mut a = match far {
                    Some(f) => crate::router::other(e.dbname, from, f.0.clone(), &f.1)?,
                    None => Agg::open(e, Some(from), pipe.clone(), None, &mut |_, _| err(40602, "not a source"))?,
                };
                a.all(e, &mut docs)?; // `a` keeps them accounted for
                let mut o = 0;
                while o < docs.len() {
                    let n = rd32(&docs[o..]) as usize;
                    if !sink(&docs[o..o + n], env)? {
                        break;
                    }
                    o += n;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
pub fn each_doc(mut d: &[u8], mut f: impl FnMut(usize, &[u8])) {
    let mut i = 0;
    while !d.is_empty() {
        let n = rd32(d) as usize;
        f(i, &d[..n]);
        d = &d[n..];
        i += 1;
    }
}
/// Copies doc into o with the field at a path set, or taken out.
pub fn set_path(doc: &[u8], segs: &[Box<[u8]>], v: Option<&El>, o: &mut Vec<u8>) {
    let d = o.begin();
    let mut done = false;
    for e in iter(doc) {
        if *e.key != *segs[0] {
            o.el(&e);
            continue;
        }
        done = true;
        if segs.len() == 1 {
            if let Some(v) = v {
                o.raw(v.t, e.key, v.v);
            }
        } else {
            o.raw(DOC, e.key, &[]);
            set_path(if e.t == DOC { e.v } else { EMPTY }, &segs[1..], v, o);
        }
    }
    if !done && let Some(v) = v {
        if segs.len() == 1 {
            o.raw(v.t, &segs[0], v.v);
        } else {
            o.raw(DOC, &segs[0], &[]);
            set_path(EMPTY, &segs[1..], Some(v), o);
        }
    }
    o.end(d);
}

fn windows(docs: Vec<Vec<u8>>, by: &Ex, sort: &SortSpec, out: &[Win], sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
    let mut mem = Mem::default();
    let mut rows: Vec<(Vec<u8>, Vec<u8>, usize)> = vec![];
    for (i, d) in docs.iter().enumerate() {
        let (mut p, mut k) = (vec![], vec![]);
        let v = by.eval(&Ctx::new(d))?;
        encode(&if v.t == MISSING { El { t: NULL, key: b"", v: b"" } } else { v.el() }, &mut p);
        sort_key(d, sort, &mut k)?;
        work::spend(d.len() / 64 + 1)?;
        mem.grow((p.len() + k.len() + 80) as isize)?;
        rows.push((p, k, i));
    }
    rows.sort();
    let mut from = 0;
    while from < rows.len() {
        let len = rows[from..].iter().take_while(|r| r.0 == rows[from].0).count();
        let part = &rows[from..from + len];
        from += len;
        let doc = |i: usize| &docs[part[i].2][..];
        let mut cols: Vec<Vec<V>> = vec![];
        let mut kept = Mem::default();
        for w in out {
            let mut col = vec![];
            let at: Vec<f64> = match w.range {
                Some(unit) => (0..len).map(|i| get_path(doc(i), sort[0].0.s.as_bytes()).map_or(f64::NAN, |e| if e.t == DATE { e.millis() as f64 } else { e.as_f64() } / unit as f64)).collect(),
                None => vec![],
            };
            let (mut a, mut b, mut st) = (0, 0, w.acc.start());
            let (mut rank, mut dense) = (0, 0);
            for i in 0..len {
                work::spend(1)?;
                if i == 0 || part[i].1 != part[i - 1].1 {
                    rank = i as i64 + 1;
                    dense += 1;
                }
                match w.acc.op {
                    "$documentNumber" => col.push(V::int(i as i64 + 1)),
                    "$rank" => col.push(V::int(rank)),
                    "$denseRank" => col.push(V::int(dense)),
                    _ => {}
                }
                if w.acc.op.ends_with("ank") || w.acc.op == "$documentNumber" {
                    continue;
                }
                if let Some((by, default)) = &w.shift {
                    let j = (i as i64).saturating_add(*by);
                    let v = if (0..len as i64).contains(&j) { w.acc.arg.run(doc(j as usize))? } else { default.run(EMPTY)? };
                    kept.grow(v.b.len() as isize + 32)?;
                    col.push(if v.t == MISSING { V::null() } else { v });
                    continue;
                }
                // rows [lo, hi) of the window
                let (lo, hi) = if w.range.is_some() {
                    let down = if sort[0].1 { -1.0 } else { 1.0 };
                    let x = at[i] * down;
                    (w.lo.map_or(0, |l| at.partition_point(|y| y * down < x + l)), w.hi.map_or(len, |h| at.partition_point(|y| y * down <= x + h)))
                } else {
                    let lim = |x: f64| (i as f64 + x).clamp(0.0, len as f64) as usize;
                    (w.lo.map_or(0, lim), w.hi.map_or(len, |h| lim(h + 1.0)))
                };
                if lo != a || hi < b {
                    (a, b, st) = (lo, lo, w.acc.start());
                }
                while b < hi {
                    let d = doc(b);
                    w.acc.add(&mut st, &Ctx::new(d), d)?;
                    work::spend(1)?;
                    b += 1;
                }
                let v = w.acc.finish(&st);
                work::spend(v.b.len() / 16)?;
                work::room(v.b.len())?;
                kept.grow(v.b.len() as isize + 32)?;
                col.push(v);
            }
            cols.push(col);
        }
        for i in 0..len {
            let mut d = doc(i).to_vec();
            for (w, c) in out.iter().zip(&cols) {
                let mut o = vec![];
                set_path(&d, &w.to.segs, Some(&c[i].el()), &mut o);
                d = o;
            }
            made(&d)?;
            if !sink(&d, env)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Counts the pipelines that wait for one another on this thread: views may hold more of them than their text shows.
struct Deep;
thread_local! {
    static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
impl Deep {
    fn enter() -> Res<Deep> {
        if DEPTH.get() >= 20 {
            return err(232, "Maximum number of nested sub-pipelines exceeded. Limit is 20");
        }
        DEPTH.set(DEPTH.get() + 1);
        Ok(Deep)
    }
}
impl Drop for Deep {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get() - 1);
    }
}
impl Lookup {
    fn find(&self, doc: &[u8], env: &mut Env) -> Res<V<'static>> {
        work::spend(200)?;
        let _deep = Deep::enter()?;
        if let Some(f) = &self.far {
            return self.find_far(f, doc, env);
        }
        let mut pipe = self.pipe.clone();
        if !self.lets.is_empty() {
            let vars = self.lets.iter().map(|(n, e)| Ok((n.clone(), e.run(doc)?))).collect::<Res<Vec<_>>>()?;
            pipe.iter_mut().for_each(|s| s.bind(&vars));
        }
        if let (Some(l), Some(f)) = (&self.local, &self.foreign) {
            let mut v = vec![];
            values(&El { t: DOC, key: b"", v: doc }, &l.segs, &mut |x| match x.t {
                MISSING | UNDEF => {}
                _ => v.push(V::new(x.t, x.v)),
            });
            if v.is_empty() {
                v.push(V::null()); // nothing there finds what has nothing or null
            }
            let p = if v.len() == 1 && v[0].t != REGEX { P::Cmp(Cmp::Eq, v.pop().unwrap()) } else { P::In(v, vec![]) };
            pipe.insert(0, Stage::Match(M::Path(f.clone(), p)));
        }
        let a = Agg::open(env, Some(&self.from), pipe, None, &mut |_, _| err(40602, "not a source"))?;
        self.list(a, env)
    }
    /// The same at a router, which has the shards look.
    fn find_far(&self, f: &(Vec<Vec<u8>>, Vec<(String, V<'static>)>), doc: &[u8], env: &mut Env) -> Res<V<'static>> {
        let mut vars = f.1.clone();
        for (n, e) in &self.lets {
            vars.push((n.clone(), e.run(doc)?));
        }
        let mut pipe = f.0.clone();
        if let (Some(l), Some(f)) = (&self.local, &self.foreign) {
            let mut v = vec![];
            values(&El { t: DOC, key: b"", v: doc }, &l.segs, &mut |x| match x.t {
                MISSING | UNDEF => {}
                _ => v.push(V::new(x.t, x.v)),
            });
            if v.is_empty() {
                v.push(V::null());
            }
            let eq = |x: &V| crate::oplog::doc(|o| o.doc(&f.s, &crate::oplog::doc(|o| o.raw(x.t, b"$eq", &x.b))));
            let m = match &v[..] {
                [x] => eq(x),
                // a regular expression among them stands for itself
                v if v.iter().any(|x| x.t == REGEX) => crate::oplog::doc(|o| o.raw(ARRAY, b"$or", &V::array(v.iter().map(|x| V::own(DOC, eq(x)))).b)),
                v => crate::oplog::doc(|o| o.doc(&f.s, &crate::oplog::doc(|o| o.raw(ARRAY, b"$in", &V::array(v.iter().map(|x| V::new(x.t, &x.b))).b)))),
            };
            pipe.insert(0, crate::oplog::doc(|o| o.doc("$match", &m)));
        }
        let a = crate::router::other(env.dbname, &self.from, pipe, &vars)?;
        self.list(a, env)
    }
    fn list(&self, mut a: Agg, env: &mut Env) -> Res<V<'static>> {
        let mut o = vec![];
        a.all(env, &mut o)?;
        let mut arr = Vec::with_capacity(o.len() + 16);
        let d = arr.begin();
        each_doc(&o, |i, x| arr.raw(DOC, &idx(i), x));
        arr.end(d);
        if arr.len() > 16 << 20 {
            return err(4568, format!("Total size of documents in {} matching pipeline's $lookup stage exceeds 16777216 bytes", self.from));
        }
        Ok(V::own(ARRAY, arr))
    }
}
impl Stage {
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        let accs = |a: &mut Vec<AccDef>| {
            a.iter_mut().for_each(|a| {
                a.arg.bind(vars);
                if let Some(n) = &mut a.n {
                    n.bind(vars);
                }
            })
        };
        match self {
            Stage::Match(m) => m.bind(vars),
            Stage::Project(p) => p.bind(vars),
            Stage::Group(k, a) => {
                match k {
                    Key::Ex(e) | Key::Bucket(e, ..) => e.bind(vars),
                }
                accs(a);
            }
            Stage::Root(e) => e.bind(vars),
            Stage::Lookup(l) => {
                l.lets.iter_mut().for_each(|x| x.1.bind(vars));
                // names the inner stage defines itself hide the outer ones
                let left: Vec<_> = vars.iter().filter(|v| !l.lets.iter().any(|x| x.0 == v.0)).cloned().collect();
                l.pipe.iter_mut().for_each(|s| s.bind(&left));
                l.far.iter_mut().for_each(|f| f.1.extend(left.iter().cloned()));
            }
            Stage::Facet(f) => f.iter_mut().for_each(|x| x.1.iter_mut().for_each(|s| s.bind(vars))),
            Stage::Union(_, p, far) => {
                p.iter_mut().for_each(|s| s.bind(vars));
                far.iter_mut().for_each(|f| f.1.extend(vars.iter().cloned()));
            }
            Stage::Window { by, out, .. } => {
                by.bind(vars);
                out.iter_mut().for_each(|w| w.acc.arg.bind(vars));
            }
            _ => {}
        }
    }
    fn needs_db(&self) -> bool {
        match self {
            Stage::Lookup(_) | Stage::Union(..) => true,
            Stage::Facet(f) => f.iter().any(|x| x.1.iter().any(Stage::needs_db)),
            _ => false,
        }
    }
    /// Must no lock be held on the collection being read? Either because others are read too, or because one document
    /// can lead to very much work.
    fn aside(&self) -> bool {
        self.needs_db() || matches!(self, Stage::Unwind { .. } | Stage::Facet(_))
    }
}
/// Fields the pipeline reads from the documents it is given; None when it may need them whole.
fn deps(v: &[Stage]) -> Option<Vec<String>> {
    let mut o = vec![];
    for s in v {
        match s {
            Stage::Limit(_) | Stage::Skip(_) => {}
            Stage::Count(_) => return Some(o),
            Stage::Match(m) => {
                if !crate::plan::filter_fields(m, &mut o) {
                    return None;
                }
            }
            Stage::Sort(s) => o.extend(s.iter().map(|x| x.0.s.clone())),
            Stage::Project(p) => return p.deps(&mut o).then_some(o),
            Stage::Group(k, a) => {
                let ok = match k {
                    Key::Ex(e) | Key::Bucket(e, ..) => e.deps(&mut o),
                };
                o.extend(a.iter().flat_map(|a| a.sort.iter().map(|s| s.0.s.clone())));
                return (ok && a.iter().all(|a| a.arg.deps(&mut o))).then_some(o);
            }
            _ => return None,
        }
    }
    None
}

/// A pipeline being run.
pub struct Agg {
    pub cursor: Option<Cursor>,
    /// Where the documents come from when that is the log.
    tap: Option<Tap>,
    /// The log had no more to give for now.
    pub dry: bool,
    /// The point in the change stream that the client has reached.
    token: Option<Token>,
    input: Vec<u8>, // documents from a source stage
    pipe: Pipe,
    aside: bool,
    pub covered: bool,
    pos: usize,
    given: usize,
    done: bool,
}
type Source<'s> = dyn FnMut(&str, &El) -> Res<Vec<u8>> + 's;

/// How many documents to get ready: every one.
const ALL: usize = usize::MAX;
impl Agg {
    /// Runs stages over what comes out of the log.
    pub fn follow(tap: Tap, mut stages: Vec<Stage>) -> Agg {
        let token = tap.token();
        if let (Some(t), Some(Stage::Split(n))) = (&token, stages.last_mut()) {
            *n = t.fragment;
        }
        Agg { cursor: None, token, tap: Some(tap), dry: false, input: vec![], aside: false, pipe: Pipe::new(stages), covered: false, pos: 0, given: 0, done: false }
    }
    /// Runs stages over documents that follow one another.
    pub fn over(input: Vec<u8>, stages: Vec<Stage>) -> Agg {
        Agg { cursor: None, token: None, tap: None, dry: false, input, aside: false, pipe: Pipe::new(stages), covered: false, pos: 0, given: 0, done: false }
    }
    /// Does it go on for ever? With the lookups of a change stream, a batch takes longer.
    pub fn tails(&self) -> bool {
        self.tap.as_ref().is_some_and(Tap::waits)
    }
    pub fn token(&self) -> Option<Token> {
        self.token
    }
    pub fn invalidated(&self) -> bool {
        matches!(&self.tap, Some(Tap::Stream(s)) if s.ended)
    }
    /// `from`: the collection's name, or None for a pipeline on the whole database.
    pub fn open(env: &mut Env, from: Option<&str>, mut stages: Vec<Stage>, hint: Option<Vec<u8>>, source: &mut Source) -> Res<Agg> {
        let mut a = Agg { cursor: None, tap: None, dry: false, token: None, input: vec![], pipe: Pipe::default(), aside: stages.iter().any(Stage::aside), covered: false, pos: 0, given: 0, done: false };
        if let Some(Stage::Source(n, e)) = stages.first() {
            a.input = if n == "$documents" {
                let v = expr::parse(&get(e, b"").unwrap())?.run(EMPTY)?;
                if v.t != ARRAY {
                    return err(5858203, "$documents requires an array of documents");
                }
                iter(&v.b).filter(|x| x.t == DOC).flat_map(|x| x.v.to_vec()).collect()
            } else {
                source(n, &get(e, b"").unwrap())?
            };
            stages.remove(0);
            a.pipe = Pipe::new(stages);
            return Ok(a);
        }
        let find = |env: &Env, n: &str| {
            let ns = format!("{}.{n}", env.dbname);
            crate::shard::all_here(&ns)?;
            crate::exec::find_any(env.db, env.run, &ns)
        };
        let mut coll = from.map(|n| find(env, n)).transpose()?.flatten();
        if let (Some(Stage::Match(m)), Some(n)) = (stages.first(), from) {
            absent(m, coll.as_ref().filter(|c| !c.is_view()), &format!("{}.{n}", env.dbname))?;
        }
        let mut depth = 0;
        while let Some(v) = coll.as_ref().filter(|c| c.is_view()).and_then(|c| c.options().view.clone()) {
            // what the view shows, then what is asked of it
            depth += 1;
            if depth > 20 {
                return err(165, "View depth too deep or view cycle detected; maximum depth is 20");
            }
            let p = El { t: ARRAY, key: b"", v: &v.pipeline };
            crate::shard::reads(env.dbname, &p)?;
            let mut all = parse(&p)?;
            all.append(&mut stages);
            stages = all;
            a.aside = stages.iter().any(Stage::aside);
            coll = find(env, &v.on)?;
        }
        // What the query engine can do itself: filter, order, skip and limit.
        let mut q = Query { hint, ..Default::default() };
        let mut f = vec![];
        while let Some(Stage::Match(_)) = stages.first() {
            let Stage::Match(m) = stages.remove(0) else { unreachable!() };
            match m {
                M::And(v) => f.extend(v),
                M::True => {}
                m => f.push(m),
            }
        }
        q.filter = if f.is_empty() { M::True } else { M::And(f) };
        let Some(c) = coll else {
            if from.is_none() {
                return err(73, "{aggregate: 1} is not valid for this pipeline; a collection name is needed");
            }
            a.pipe = Pipe::new(stages);
            return Ok(a);
        };
        // counting everything needs no documents
        if matches!(q.filter, M::True)
            && q.hint.is_none()
            && let Some(Stage::Group(Key::Ex(Ex::Const(id)), acc)) = stages.first()
            && acc.iter().all(|a| a.op == "$sum" && matches!(&a.arg, Ex::Const(v) if v.el().is_int()))
        {
            let n = crate::exec::total(env.db, &c, env.run)?;
            let id = id.clone();
            let mut d = vec![];
            if n > 0 {
                let x = d.begin();
                d.raw(id.t, b"_id", &id.b);
                for a in acc {
                    if let Ex::Const(v) = &a.arg {
                        let v = expr::multiply(&V::int(n).el(), &v.el());
                        d.raw(v.t, a.name.as_bytes(), &v.b);
                    }
                }
                d.end(x);
            }
            stages.remove(0);
            a.input = d;
            a.pipe = Pipe::new(stages);
            return Ok(a);
        }
        if let Some(Stage::Sort(s)) = stages.first() {
            q.sort = s.clone();
            stages.remove(0);
        }
        loop {
            match stages.first() {
                Some(Stage::Skip(n)) if q.limit == 0 => q.skip = q.skip.saturating_add(*n),
                Some(Stage::Limit(n)) => q.limit = if q.limit == 0 { *n } else { q.limit.min(*n) },
                _ => break,
            }
            stages.remove(0);
        }
        // Equalities on computed constants inside $expr can use an index too.
        q.filter = q.filter.with_expr_hints();
        q.fields = deps(&stages);
        a.pipe = Pipe::new(stages);
        let cu = Cursor::open(env.db, c, q, env.run)?;
        a.covered = matches!(cu.plan.access, crate::plan::Access::Index { covered: true, .. });
        a.cursor = Some(cu);
        Ok(a)
    }
    /// Reads input until at least `want` more documents are ready or all is read.
    fn fill(&mut self, env: &mut Env, want: usize) -> Res<()> {
        let Agg { cursor, tap, pipe, aside, input, .. } = self;
        let target = pipe.out.n.saturating_add(want);
        // a batch is 16 MB at most, so there is no point in holding much more
        let more = move |o: &Out| o.n < target && (want == ALL || o.buf.len() < MAX_DOC);
        let mut end = true;
        if !input.is_empty() {
            let docs = std::mem::take(input);
            let mut o = 0;
            let mut e = Some(Env { db: env.db, run: env.run, dbname: env.dbname });
            while o < docs.len() {
                let n = rd32(&docs[o..]) as usize;
                if !pipe.feed(&docs[o..o + n], &mut e)? {
                    break;
                }
                o += n;
            }
        }
        if let Some(tap) = tap {
            end = pipe.closed;
            while !end && more(&pipe.out) {
                let mut part = vec![];
                let step = tap.fill(env, &mut part)?;
                let mut o = 0;
                let mut e = Some(Env { db: env.db, run: env.run, dbname: env.dbname });
                while o < part.len() && !pipe.closed {
                    let n = rd32(&part[o..]) as usize;
                    pipe.feed(&part[o..o + n], &mut e)?;
                    o += n;
                }
                match step {
                    crate::follow::Step::More => end = pipe.closed,
                    crate::follow::Step::End => end = true,
                    crate::follow::Step::Dry => {
                        self.dry = true;
                        break;
                    }
                }
            }
        }
        if let Some(cu) = cursor {
            if *aside {
                // other collections are read with no lock held on this one
                while !cu.done && !pipe.closed && more(&pipe.out) {
                    let mut part = vec![];
                    let mut n = 0;
                    cu.each(env.db, env.run, &mut |_, d| {
                        part.extend_from_slice(d);
                        n += 1;
                        Ok(n < 256 && part.len() < 1 << 20)
                    })?;
                    let mut o = 0;
                    while o < part.len() {
                        let n = rd32(&part[o..]) as usize;
                        let mut e = Some(Env { db: env.db, run: env.run, dbname: env.dbname });
                        if !pipe.feed(&part[o..o + n], &mut e)? {
                            break;
                        }
                        o += n;
                    }
                }
            } else {
                cu.each(env.db, env.run, &mut |_, d| Ok(pipe.feed(d, &mut None)? && more(&pipe.out)))?;
            }
            end = cu.done || pipe.closed;
        }
        if end {
            let mut e = Some(Env { db: env.db, run: env.run, dbname: env.dbname });
            pipe.finish(&mut e)?;
            self.done = true;
            self.cursor = None;
        }
        Ok(())
    }
    /// The next result, or None at the end.
    pub fn next(&mut self, env: &mut Env, ahead: usize) -> Res<Option<&[u8]>> {
        self.dry = false;
        while self.pos >= self.pipe.out.buf.len() {
            if self.done || self.dry {
                self.token = self.tap.as_ref().and_then(Tap::token);
                return Ok(None);
            }
            self.pipe.out.buf.clear();
            self.pipe.out.mem.set(0)?;
            self.pos = 0;
            self.fill(env, ahead.max(1))?;
        }
        let d = &self.pipe.out.buf[self.pos..];
        let d = &d[..rd32(d) as usize];
        if self.token.is_some() {
            let Some(t) = Token::of(d) else {
                return err(280, "Encountered an event whose _id field, which contains the resume token, was modified by the pipeline. Modifying the _id field of an event makes it impossible to resume the stream from that point. Only transformations that retain the unmodified _id field are allowed.");
            };
            self.token = Some(t);
        }
        Ok(Some(d))
    }
    /// Moves past what next() gave.
    pub fn took(&mut self) {
        self.pos += rd32(&self.pipe.out.buf[self.pos..]) as usize;
        self.given += 1;
    }
    pub fn all(&mut self, env: &mut Env, o: &mut Vec<u8>) -> Res<()> {
        while !self.done {
            self.fill(env, ALL)?;
        }
        *o = std::mem::take(&mut self.pipe.out.buf);
        Ok(())
    }
    /// True when nothing is left to give.
    pub fn finished(&self) -> bool {
        self.done && self.pos >= self.pipe.out.buf.len()
    }
}

// ---- update pipelines ----

/// Is each stage of this pipeline one stage, and one that exists?
fn update_stages(u: &El) -> Res<()> {
    for s in iter(u.v).filter(|s| s.t == DOC) {
        let mut it = s.items();
        match (it.next(), it.next()) {
            (Some(e), None) if crate::status::STAGES.binary_search(&&*String::from_utf8_lossy(e.key)).is_ok() => {}
            (Some(e), None) => return err(40324, format!("Unrecognized pipeline stage name: '{}'", String::from_utf8_lossy(e.key))),
            _ => return err(40323, "A pipeline stage specification object must contain exactly one field."),
        }
    }
    Ok(())
}
pub fn parse_update(u: &El) -> Res<Vec<Stage>> {
    update_stages(u)?;
    for s in iter(u.v) {
        let k = iter(s.v).next().map_or(&b""[..], |e| e.key);
        if s.t == DOC && !matches!(k, b"$set" | b"$addFields" | b"$unset" | b"$project" | b"$replaceRoot" | b"$replaceWith") {
            return err(72, format!("{} is not allowed to be used within an update", String::from_utf8_lossy(k)));
        }
    }
    parse(u)
}
/// `lost`: the pipeline left the _id out, which counts as a change although it stays.
pub fn apply_update(p: &[Stage], old: &[u8], lost: &mut bool) -> Res<Vec<u8>> {
    let mut d = old.to_vec();
    for s in p {
        let mut o = Vec::with_capacity(d.len() + 64);
        match s {
            Stage::Project(p) => p.apply(&d, &M::True, &mut o)?,
            Stage::Root(e) => {
                let v = e.run(&d)?;
                if v.t != DOC {
                    return err(40228, format!("'newRoot' expression must evaluate to an object, but resulting value was: {}", expr::json(&v.el())));
                }
                made(&v.b)?;
                o = v.b.into_owned();
            }
            _ => {}
        }
        d = o;
    }
    if let (Some(id), None) = (get(old, b"_id"), get(&d, b"_id")) {
        *lost = true;
        let mut o = Vec::with_capacity(d.len() + 24);
        let a = o.begin();
        o.el(&id);
        iter(&d).for_each(|e| o.el(&e));
        o.end(a);
        d = o;
    }
    Ok(d)
}
pub fn bind(stages: &mut [Stage], vars: &[(String, V<'static>)]) {
    stages.iter_mut().for_each(|s| s.bind(vars));
}

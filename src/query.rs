//! Filter documents compiled to a tree, and matching them against stored documents.
use crate::bson::*;
use crate::collation;
use crate::dec::Dec;
use crate::err::*;
use crate::expr::{self, Ex};
use crate::geo::{self, Near};
use crate::js::Func;
use crate::logic::Rel;
use crate::regex::Regex;
use crate::search::Find;
use crate::schema::{self, Schema};
use crate::work;
use std::cell::Cell;
use std::cmp::Ordering;
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cmp {
    Eq,
    Gt,
    Gte,
    Lt,
    Lte,
}
/// A test on one value.
#[derive(Debug, Clone)]
pub enum P {
    Cmp(Cmp, V<'static>),
    In(Vec<V<'static>>, Vec<Regex>),
    Exists,
    Type(Vec<u8>),
    Size(i64),
    Mod(i64, i64),
    Regex(Box<Regex>, V<'static>),
    /// $elemMatch: the filter runs on each array item.
    Elem(Box<M>),
    Bits(Box<Bits>),
    /// $geoWithin (true) or $geoIntersects.
    Geo(Box<geo::Shape>, bool),
}
#[derive(Debug, Clone)]
pub enum M {
    True,
    False,
    And(Vec<M>),
    Or(Vec<M>),
    /// Exactly one of them holds.
    Xor(Vec<M>),
    Not(Box<M>),
    Path(Path, P),
    Expr(Box<Ex>),
    /// That a value compares so in an expression, where all types have one order and an array is one value. It only tells an index
    /// without arrays where to look: every document meets it, and the $expr that it is from decides.
    Span(Path, Cmp, V<'static>),
    Sample(f64),
    /// $text, answered through the collection's text index.
    Text(std::sync::Arc<Find>),
    /// The part of a sharded collection that a command may see.
    Part(crate::shard::Piece),
    Schema(Box<Schema>),
    Where(Func),
    /// Only where a query can also order by distance.
    Near(Box<Near>),
}
#[derive(Debug, Clone, PartialEq)]
pub struct Path {
    pub s: String,
    pub segs: Vec<Box<[u8]>>,
}
impl Path {
    pub fn new(s: &str) -> Path {
        let s = s.split('\0').next().unwrap(); // names end at a NUL byte
        Path { s: s.into(), segs: s.split('.').map(|x| x.as_bytes().into()).collect() }
    }
    /// Calls f with every value the path reaches in a document.
    pub fn visit(&self, doc: &[u8], f: &mut dyn FnMut(&El)) {
        walk(&El { t: DOC, key: b"", v: doc }, &self.segs, None, &mut |e, _, _| {
            f(e);
            false
        });
    }
    pub fn this() -> Path {
        Path { s: String::new(), segs: vec![] }
    }
}
pub fn key_str(k: &[u8]) -> Res<&str> {
    std::str::from_utf8(k).or_else(|_| bad("field names must be valid UTF-8"))
}

thread_local! {
    /// May the filter being read have a $where? If not, why.
    static WHERE: Cell<Option<&'static str>> = const { Cell::new(Some(NO_WHERE)) };
}
/// How many names a path in a filter may have.
const MAX_PARTS: usize = 180;
pub const NO_WHERE: &str = "$where is not allowed in this context";
fn with_where<T>(why: Option<&'static str>, f: impl FnOnce() -> T) -> T {
    let old = WHERE.replace(why);
    let r = f();
    WHERE.set(old);
    r
}
fn where_of(e: &El) -> Res<Func> {
    if let Some(why) = WHERE.get() {
        return bad(why);
    }
    match e.t {
        STR | CODE if e.str_bytes().is_empty() => bad("code for $where cannot be empty"),
        STR | CODE => Func::predicate(key_str(e.str_bytes())?),
        CODEWS => err(4649201, "$where no longer supports deprecated BSON type CodeWScope"),
        _ => bad("$where got bad type"),
    }
}
pub fn no_where(e: &El) -> Res<()> {
    if e.t == DOC && get(e.v, b"$where").is_some() { bad(NO_WHERE) } else { Ok(()) }
}
/// The filter of a command that reads or changes one collection: the only kind that may have a $where.
pub fn parse_filter(f: &[u8]) -> Res<M> {
    with_where(None, || parse_query(f))
}
/// A filter for a place that cannot order documents by distance, and so takes no $near.
pub fn parse(f: &[u8]) -> Res<M> {
    let m = unordered(level(f, true)?)?;
    if m.has_text() { bad("$text is not allowed in this context") } else { Ok(m) }
}
pub fn unordered(m: M) -> Res<M> {
    orderless(&m).map(|_| m)
}
pub fn orderless(m: &M) -> Res<()> {
    if m.has_near() {
        return err(
            5626500,
            "$geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
        );
    }
    Ok(())
}
/// Refuses a $near.
pub fn unordered_too(m: &M) -> Res<()> {
    if m.has_near() { unordered(m.clone()).map(|_| ()) } else { Ok(()) }
}
/// The filter of a $match, which takes a $text.
pub fn parse_match(f: &[u8]) -> Res<M> {
    unordered(one_order(level(f, true)?, false)?)
}
/// The filter of a query, which may have one $near or one $text.
pub fn parse_query(f: &[u8]) -> Res<M> {
    one_order(level(f, true)?, true)
}
fn one_order(m: M, near: bool) -> Res<M> {
    /// Counts the $near that every result must meet; any other is an error.
    fn nears(m: &M) -> Res<usize> {
        match m {
            M::Near(_) => Ok(1),
            M::And(v) => v.iter().map(nears).sum(),
            M::Or(v) if v.len() == 1 => nears(&v[0]),
            m if m.has_near() => bad("geo $near must be top-level expr"),
            _ => Ok(0),
        }
    }
    if m.texts() > 1 {
        return bad("Too many text expressions");
    }
    if near && m.has_text() && m.has_near() {
        return bad("text and geoNear not allowed in same query");
    }
    if near && nears(&m)? > 1 { bad("Too many geoNear expressions") } else { Ok(m) }
}
/// Operators that stand where a field name could; $expr and others only work on whole documents.
const PLAIN: [&str; 12] = ["$and", "$or", "$nor", "$_internalSchemaXor", "$expr", "$comment", "$sampleRate", "$alwaysTrue", "$alwaysFalse", "$jsonSchema", "$where", "$text"];
fn level(f: &[u8], top: bool) -> Res<M> {
    let mut v = vec![];
    for e in iter(f) {
        let k = key_str(e.key)?;
        if !k.starts_with('$') || matches!(k, "$ref" | "$id" | "$db") {
            let path = Path::new(k);
            if path.segs.len() > MAX_PARTS {
                return err(5729100, "FieldPath is too long");
            }
            field(path, &e, &mut v)?;
            continue;
        }
        match k {
            "$expr" | "$sampleRate" | "$where" | "$text" if !top => return bad(format!("{k} can only be applied to the top-level document")),
            "$and" => v.extend(list(&e, top)?),
            "$or" => v.push(one_of(list(&e, top)?)),
            "$nor" => {
                let all = M::Or(list(&e, top)?);
                if all.has_text() {
                    return bad("text expression not allowed in nor");
                }
                v.push(M::Not(Box::new(all)));
            }
            // Mongoose passes it on
            "$_internalSchemaXor" => {
                let mut all = list(&e, top)?;
                v.push(if all.len() == 1 { all.remove(0) } else { M::Xor(all) });
            }
            "$expr" => v.push(M::Expr(Box::new(expr::folding("Failed to optimize expression", || expr::parse(&e))?))),
            "$comment" => {}
            "$sampleRate" => match e.as_f64() {
                _ if !e.is_num() => return bad("argument to $sampleRate must be a numeric type"),
                r if (0.0..=1.0).contains(&r) => v.push(M::Sample(r)),
                _ => return bad("numeric argument to $sampleRate must be in [0, 1]"),
            },
            "$alwaysTrue" | "$alwaysFalse" => {
                if whole(&e).or_else(|m| err(PARSE, m))? != 1 {
                    return err(PARSE, format!("{k} must be an integer value of 1"));
                }
                if k == "$alwaysFalse" {
                    v.push(M::False);
                }
            }
            "$jsonSchema" if e.t == DOC => v.push(M::Schema(Box::new(collation::under(None, || schema::parse(e.v, true))?))),
            "$jsonSchema" => return err(TYPE, "$jsonSchema must be an object"),
            "$where" => v.push(M::Where(where_of(&e)?)),
            "$text" => v.push(M::Text(std::sync::Arc::new(Find::parse(&e)?))),
            "$not" => return bad("unknown top level operator: $not. If you are trying to negate an entire expression, use $nor."),
            _ => return bad(format!("unknown top level operator: {k}. If you have a field name that starts with a '$' symbol, consider using $getField or $setField.")),
        }
    }
    Ok(match v.len() {
        0 => M::True,
        1 => v.pop().unwrap(),
        _ => M::And(v),
    })
}
/// An $or, which is an $in when it only lists values of one field.
fn one_of(v: Vec<M>) -> M {
    let value = |m: &M| match m {
        M::Path(_, P::Cmp(Cmp::Eq, v)) => v.t != ARRAY,
        M::Path(_, P::Regex(..)) => true,
        _ => false,
    };
    let same = |m: &M| matches!((m, &v[0]), (M::Path(p, _), M::Path(q, _)) if p == q);
    if v.len() < 2 || !v.iter().all(|m| value(m) && same(m)) {
        return M::Or(v);
    }
    let (mut vals, mut res, mut path) = (vec![], vec![], None);
    for m in v {
        match m {
            M::Path(p, P::Cmp(_, v)) => {
                vals.push(v);
                path = Some(p);
            }
            M::Path(p, P::Regex(r, v)) => {
                res.push(*r);
                vals.push(v);
                path = Some(p);
            }
            _ => {}
        }
    }
    M::Path(path.unwrap(), among(vals, res))
}
/// One of these values. They have to be in order, because many are searched by halves.
pub fn among(mut vals: Vec<V<'static>>, res: Vec<Regex>) -> P {
    vals.sort_by(|a, b| a.el().cmp(&b.el()));
    vals.dedup_by(|a, b| a.el().same(&b.el()));
    P::In(vals, res)
}
fn list(e: &El, top: bool) -> Res<Vec<M>> {
    let k = key_str(e.key)?;
    if e.t != ARRAY {
        return bad(format!("{k} argument must be an array"));
    }
    if is_empty(e.v) {
        return bad(format!("{k} argument must be a non-empty array"));
    }
    iter(e.v).map(|x| if x.t == DOC { level(x.v, top) } else { bad(format!("{k} argument's entries must be objects")) }).collect()
}
/// What a condition on a path can begin with.
const OPS: [&[u8]; 24] = [
    b"$eq",
    b"$lt",
    b"$lte",
    b"$gt",
    b"$gte",
    b"$ne",
    b"$in",
    b"$nin",
    b"$exists",
    b"$mod",
    b"$type",
    b"$size",
    b"$all",
    b"$elemMatch",
    b"$regex",
    b"$options",
    b"$bitsAllSet",
    b"$bitsAllClear",
    b"$bitsAnySet",
    b"$bitsAnyClear",
    b"$geoWithin",
    b"$geoIntersects",
    b"$near",
    b"$nearSphere",
];
/// Whether a document holds operators. One with $ref and $id is a reference, so a value.
pub fn is_ops(e: &El) -> bool {
    dollar(e) && !(get(e.v, b"$ref").is_some() && get(e.v, b"$id").is_some())
}
fn dollar(e: &El) -> bool {
    e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$"))
}
/// Where part of a reference is enough to be a value.
fn is_ops_loose(e: &El) -> bool {
    dollar(e) && !iter(e.v).any(|x| matches!(x.key, b"$ref" | b"$id" | b"$db"))
}
/// A regular expression, and the value itself.
pub fn regex_of(e: &El) -> Res<(Regex, V<'static>)> {
    let i = nul(e.v).unwrap();
    let (p, o) = (&e.v[..i], &e.v[i + 1..e.v.len() - 1]);
    let (p, o) = (key_str(p)?, key_str(o)?);
    if let Some(c) = o.chars().find(|c| !"imsux".contains(*c)) {
        return err(51108, format!(" invalid flag in regex options: {c}"));
    }
    let r = Regex::new(p, o).or_else(|m| err(51091, format!("Regular expression is invalid: {m}")))?;
    Ok((r, V::new(REGEX, e.v)))
}
/// The path holds the value, or something that matches it when it is a regular expression.
fn value(path: Path, e: &El, v: &mut Vec<M>) -> Res<()> {
    let p = if e.t == REGEX {
        let (r, val) = regex_of(e)?;
        P::Regex(Box::new(r), val)
    } else if e.t == UNDEF {
        return bad("cannot compare to undefined");
    } else {
        P::Cmp(Cmp::Eq, V::new(e.t, e.v))
    };
    v.push(M::Path(path, p));
    Ok(())
}
fn field(path: Path, e: &El, v: &mut Vec<M>) -> Res<()> {
    if !is_ops(e) {
        return value(path, e, v);
    }
    for x in iter(e.v) {
        let k = key_str(x.key)?;
        let cmp = |c| P::Cmp(c, V::new(x.t, x.v));
        let not = |p| M::Not(Box::new(M::Path(path.clone(), p)));
        let p = match k {
            "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte" if x.t == UNDEF => return bad("cannot compare to undefined"),
            "$eq" => cmp(Cmp::Eq),
            "$gt" | "$gte" | "$lt" | "$lte" => {
                if x.t == REGEX {
                    return bad(format!("Can't have RegEx as arg to non-equality predicate over field '{}'.", path.s));
                }
                cmp(match k {
                    "$gt" => Cmp::Gt,
                    "$gte" => Cmp::Gte,
                    "$lt" => Cmp::Lt,
                    _ => Cmp::Lte,
                })
            }
            "$ne" => {
                if x.t == REGEX {
                    return bad("Can't have regex as arg to $ne.");
                }
                v.push(not(cmp(Cmp::Eq)));
                continue;
            }
            "$in" | "$nin" => {
                if x.t != ARRAY {
                    return bad(format!("{k} needs an array"));
                }
                if x.v.len() > 1 << 16 {
                    // the values, and what the plans make of them
                    work::keep(x.v.len() * 24);
                    work::check()?;
                }
                let (mut vals, mut res) = (vec![], vec![]);
                for i in iter(x.v) {
                    if i.t == REGEX {
                        let (r, val) = regex_of(&i)?;
                        res.push(r);
                        vals.push(val);
                    } else if is_ops(&i) {
                        return bad("cannot nest $ under $in");
                    } else if i.t == UNDEF {
                        return bad("Cannot insert undefined into InListData");
                    } else {
                        vals.push(V::new(i.t, i.v));
                    }
                }
                let p = among(vals, res);
                if k == "$nin" {
                    v.push(not(p));
                    continue;
                }
                p
            }
            "$exists" => {
                if !x.truthy() {
                    v.push(not(P::Exists));
                    continue;
                }
                P::Exists
            }
            "$type" => {
                let mut ts = vec![];
                let items: Vec<El> = if x.t == ARRAY { iter(x.v).collect() } else { vec![x] };
                for i in &items {
                    match i.as_str() {
                        Some("number") => ts.extend([DOUBLE, I32, I64, DEC]),
                        Some(s) => ts.push(type_code(s).map_or_else(|| bad(format!("Unknown type name alias: {s}")), Ok)?),
                        None if !i.is_num() => return err(TYPE, "type must be represented as a number or a string"),
                        None => match i.as_i64() {
                            Some(-1) => ts.push(MINKEY),
                            Some(n @ (1..=19 | 127)) => ts.push(n as u8),
                            Some(0) => return bad("Invalid numerical type code: 0. Instead use {$exists:false}."),
                            _ => return bad(format!("Invalid numerical type code: {}", expr::general(i.as_f64(), 6))),
                        },
                    }
                }
                if ts.is_empty() {
                    return err(PARSE, format!("{} must match at least one type", path.s));
                }
                P::Type(ts)
            }
            "$size" => P::Size(count(&x).or_else(|m| bad(format!("Failed to parse $size. {m}")))?),
            "$mod" => {
                if x.t != ARRAY {
                    return bad("malformed mod, needs to be an array");
                }
                let mut v = [0; 2];
                let mut it = iter(x.v);
                for (n, w) in v.iter_mut().zip(["divisor", "remainder"]) {
                    let Some(e) = it.next() else { return bad("malformed mod, not enough elements") };
                    if !e.is_num() {
                        return bad(format!("malformed mod, {w} not a number"));
                    }
                    *n = truncated(&e).or_else(|m| bad(format!("malformed mod, {w} value is invalid :: caused by :: {m}")))?;
                }
                if it.next().is_some() {
                    return bad("malformed mod, too many elements");
                }
                let [d, r] = v;
                if d == 0 {
                    return bad("divisor cannot be 0");
                }
                P::Mod(d, r)
            }
            "$regex" => {
                let o = match get(e.v, b"$options") {
                    None => "",
                    Some(o) if o.t == STR => key_str(o.str_bytes())?,
                    _ => return bad("$options has to be a string"),
                };
                match x.t {
                    REGEX if get(e.v, b"$options").is_some() && x.v[x.v.len() - 2] != 0 => {
                        let first = iter(e.v).find(|x| matches!(x.key, b"$regex" | b"$options")).is_some_and(|x| x.key == b"$options");
                        return err(if first { 51074 } else { 51075 }, "options set in both $regex and $options");
                    }
                    REGEX if o.is_empty() => {
                        let (r, val) = regex_of(&x)?;
                        P::Regex(Box::new(r), val)
                    }
                    REGEX | STR => {
                        let src = if x.t == STR { x.str_bytes() } else { &x.v[..nul(x.v).unwrap()] };
                        let b = [src, b"\0", o.as_bytes(), b"\0"].concat();
                        if src.contains(&0) {
                            return bad("Regular expression cannot contain an embedded null byte");
                        }
                        let (r, val) = regex_of(&El { t: REGEX, key: b"", v: &b })?;
                        P::Regex(Box::new(r), val)
                    }
                    _ => return bad("$regex has to be a string"),
                }
            }
            "$options" => {
                if get(e.v, b"$regex").is_none() {
                    return bad("$options needs a $regex");
                }
                continue;
            }
            "$not" => {
                let mut inner = vec![];
                match x.t {
                    REGEX => field(path.clone(), &x, &mut inner)?,
                    DOC => match iter(x.v).next() {
                        None => return bad("$not argument must be a non-empty object"),
                        Some(y) if !dollar(&x) || matches!(y.key, b"$ref" | b"$id" | b"$db") => return bad(format!("unknown operator: {}", key_str(y.key)?)),
                        _ => field(path.clone(), &x, &mut inner)?,
                    },
                    _ => return bad("$not argument must be a regex or an object"),
                }
                v.push(M::Not(Box::new(M::And(inner))));
                continue;
            }
            "$all" => {
                if x.t != ARRAY {
                    return bad("$all needs an array");
                }
                if is_empty(x.v) {
                    v.push(M::False);
                }
                let deep = |i: &El| i.t == DOC && iter(i.v).next().is_some_and(|y| y.key == b"$elemMatch");
                let first = iter(x.v).next().is_some_and(|i| deep(&i));
                for i in iter(x.v) {
                    if first && !deep(&i) {
                        return bad("$all/$elemMatch has to be consistent");
                    }
                    if !first && is_ops_loose(&i) && iter(i.v).next().is_some_and(|y| OPS.contains(&y.key)) {
                        return bad("no $ expressions in $all");
                    }
                    match iter(i.v).next() {
                        Some(m) if first && m.t == DOC => v.push(M::Path(path.clone(), P::Elem(Box::new(elem(&m)?)))),
                        Some(_) if first => return bad("$elemMatch needs an Object"),
                        _ => value(path.clone(), &i, v)?,
                    }
                }
                continue;
            }
            "$elemMatch" => {
                if x.t != DOC {
                    return bad("$elemMatch needs an Object");
                }
                P::Elem(Box::new(elem(&x)?))
            }
            "$bitsAllSet" | "$bitsAllClear" | "$bitsAnySet" | "$bitsAnyClear" => P::Bits(Box::new(Bits { mask: Bits::mask(&path.s, &x)?, set: k.ends_with("Set"), all: k.starts_with("$bitsAll") })),
            "$geoWithin" | "$within" | "$geoIntersects" => {
                // alone among a field's operators
                let mut ops = iter(e.v);
                let other = if ops.next().is_some_and(|f| f.key == x.key) { ops.next() } else { Some(x) };
                let p = P::Geo(Box::new(geo::query(&x, k != "$geoIntersects")?), k != "$geoIntersects");
                if let Some(o) = other {
                    return bad(format!("can't parse extra field: {}: {}", key_str(o.key)?, expr::json(&o)));
                }
                p
            }
            "$near" | "$nearSphere" | "$geoNear" => {
                v.push(M::Near(Box::new(Near::parse(path, e)?)));
                return Ok(());
            }
            "$where" => return bad("$where cannot be applied to a field"),
            _ => return bad(format!("unknown operator: {k}")),
        };
        v.push(M::Path(path.clone(), p));
    }
    Ok(())
}

/// A decimal that is a whole number of 64 bits.
fn dec_whole(e: &El) -> Option<i64> {
    Dec::read(e.v).to_i64().filter(|x| x.1).map(|x| x.0)
}
/// A whole number that fits 64 bits, or why it is not one.
pub fn whole(e: &El) -> Result<i64, String> {
    let shown = || format!("{}: {}", String::from_utf8_lossy(e.key), expr::json(e));
    let d = e.as_f64();
    match e.t {
        I32 | I64 => Ok(e.as_i64().unwrap_or(0)),
        DOUBLE if d.is_nan() => Err(format!("Expected an integer, but found NaN in: {}", shown())),
        DEC => dec_whole(e).ok_or_else(|| format!("Cannot represent as a 64-bit integer: {}", shown())),
        DOUBLE if truncated(e).is_err() => Err(format!("Cannot represent as a 64-bit integer: {}", shown())),
        DOUBLE if d.fract() != 0.0 => Err(format!("Expected an integer: {}", shown())),
        DOUBLE => Ok(d as i64),
        _ => Err(format!("Expected a number in: {}", shown())),
    }
}
/// A whole number from 0 to the largest of 32 bits.
fn count(e: &El) -> Result<i64, String> {
    let n = whole(e)?;
    if i32::try_from(n).is_err() {
        return Err(format!("Cannot represent {}: {} in an int", String::from_utf8_lossy(e.key), expr::json(e)));
    }
    natural(e, n)
}
fn natural(e: &El, n: i64) -> Result<i64, String> {
    if n < 0 { Err(format!("Expected a non-negative number in: {}: {}", String::from_utf8_lossy(e.key), expr::json(e))) } else { Ok(n) }
}
fn truncated(e: &El) -> Result<i64, &'static str> {
    if e.is_int() {
        return Ok(e.as_i64().unwrap_or(0));
    }
    let d = e.as_f64();
    match d {
        _ if !d.is_finite() => Err("Unable to coerce NaN/Inf to integral type"),
        -9223372036854775808.0..9223372036854775808.0 => Ok(d as i64),
        _ => Err("Out of bounds coercing to integral value"),
    }
}

/// A test of bits, in words of 64 (their numbers, and what matters in each).
#[derive(Debug, Clone)]
pub struct Bits {
    mask: Vec<(u32, u64)>,
    pub set: bool,
    pub all: bool,
}
impl Bits {
    fn mask(path: &str, x: &El) -> Res<Vec<(u32, u64)>> {
        let mut m: Vec<(u32, u64)> = match x.t {
            ARRAY => {
                let pos = |b: El| count(&b).or_else(|m| bad(format!("Failed to parse bit position. {m}")));
                iter(x.v).map(|b| pos(b).map(|p| (p as u32 / 64, 1 << (p % 64)))).collect::<Res<_>>()?
            }
            BIN => x.v[5..].chunks(8).enumerate().map(|(i, c)| (i as u32, word(c))).collect(),
            _ if x.is_num() => vec![(0, whole(x).and_then(|n| natural(x, n)).or_else(|m| err(PARSE, m))? as u64)],
            _ => return bad(format!("{} takes an Array, a number, or a BinData but received: {}: {}", if path.is_empty() { "(None)" } else { path }, key_str(x.key)?, expr::json(x))),
        };
        m.sort_unstable();
        m.dedup_by(|b, a| {
            let same = a.0 == b.0;
            a.1 |= if same { b.1 } else { 0 };
            same
        });
        m.retain(|w| w.1 != 0);
        Ok(m)
    }
    fn test(&self, e: &El) -> bool {
        let int = match e.t {
            I32 | I64 | DOUBLE => match truncated(e) {
                Ok(i) if e.is_int() || i as f64 == e.as_f64() => i,
                _ => return false,
            },
            BIN => 0,
            DEC => match dec_whole(e) {
                Some(i) => i,
                None => return false,
            },
            _ => return false,
        };
        let ok = |&(i, want): &(u32, u64)| {
            let have = match (e.t, i) {
                (BIN, _) => e.v[5..].get(i as usize * 8..).map_or(0, |p| word(&p[..p.len().min(8)])),
                (_, 0) => int as u64,
                _ => (int >> 63) as u64, // the sign goes on for ever
            };
            let hit = if self.set { have } else { !have } & want;
            if self.all { hit == want } else { hit != 0 }
        };
        work::more(self.mask.len() / 16) && if self.all { self.mask.iter().all(ok) } else { self.mask.iter().any(ok) }
    }
}
fn word(p: &[u8]) -> u64 {
    p.iter().rev().fold(0, |w, &b| w << 8 | b as u64)
}

/// What $elemMatch asks of an item.
pub fn elem(x: &El) -> Res<M> {
    if iter(x.v).next().is_some_and(|f| is_ops_loose(x) && !PLAIN.iter().any(|p| p.as_bytes() == f.key)) {
        let mut inner = vec![];
        field(Path::this(), x, &mut inner)?;
        return Ok(M::And(inner));
    }
    Ok(M::And(vec![M::Path(Path::this(), P::Type(vec![DOC, ARRAY])), level(x.v, false)?]))
}

/// The same in a projection, where less is allowed.
pub fn elem_shown(x: &El) -> Res<M> {
    if iter(x.v).any(|f| f.key == b"$where") {
        return bad(NO_WHERE);
    }
    if iter(x.v).any(|f| f.key == b"$jsonSchema") {
        return err(224, "$jsonSchema is not allowed in this context");
    }
    unordered(elem(x)?)
}

pub fn seg_index(s: &[u8]) -> Option<usize> {
    if s.is_empty() || s.len() > 9 || s.len() > 1 && s[0] == b'0' || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

type Visit<'a> = dyn FnMut(&El, bool, Option<usize>) -> bool + 'a;
/// Calls f with every value the path reaches in v, following arrays, until one returns true. f also learns whether a
/// value that is an array stands for its items too, and the place in the outermost array whose items it went
/// through (not one that the path numbers).
fn walk(v: &El, segs: &[Box<[u8]>], at: Option<usize>, f: &mut Visit) -> bool {
    let Some((s, rest)) = segs.split_first() else { return f(v, true, at) };
    // a number in the path can mean an item or a field, so arrays in arrays can be walked in very many ways
    if !work::more(1) {
        return true;
    }
    if v.t == DOC {
        return match get(v.v, s) {
            None => f(&El::MISSING, false, at),
            Some(e) => walk(&e, rest, at, f),
        };
    }
    if v.t != ARRAY {
        return f(&El::MISSING, false, at);
    }
    if s.is_empty() && rest.is_empty() {
        return f(v, true, at);
    }
    let n = seg_index(s);
    for (i, x) in iter(v.v).enumerate() {
        if n == Some(i) && if rest.is_empty() { f(&x, false, at) } else { matches!(x.t, DOC | ARRAY) && walk(&x, rest, at, f) } {
            return true;
        }
        if x.t == DOC && walk(&x, segs, at.or(Some(i)), f) {
            return true;
        }
    }
    false
}

#[inline]
pub fn cmp_ok(c: Cmp, have: &El, want: &El) -> bool {
    let is = |o: Ordering| match c {
        Cmp::Eq => o == Ordering::Equal,
        Cmp::Gt => o == Ordering::Greater,
        Cmp::Gte => o != Ordering::Less,
        Cmp::Lt => o == Ordering::Less,
        Cmp::Lte => o != Ordering::Greater,
    };
    // the common cases first
    if have.t == want.t {
        match have.t {
            I32 => return is((rd32(have.v) as i32).cmp(&(rd32(want.v) as i32))),
            STR if c == Cmp::Eq => return have.same(want),
            _ => {}
        }
    }
    let (hc, wc) = (class(have.t), class(want.t));
    if wc == 1 || wc == 127 {
        let have = if have.t == MISSING { El { t: NULL, ..*have } } else { *have };
        return is(have.cmp(want));
    }
    if want.t == NULL {
        return matches!(have.t, NULL | MISSING) && !matches!(c, Cmp::Gt | Cmp::Lt);
    }
    if hc != wc {
        return false;
    }
    if hc == 10 {
        let nan = |e: &El| !e.is_int() && e.as_f64().is_nan();
        let (a, b) = (nan(have), nan(want));
        if a || b {
            return a && b && !matches!(c, Cmp::Gt | Cmp::Lt);
        }
    }
    if c == Cmp::Eq { have.same(want) } else { is(have.cmp(want)) }
}

impl P {
    /// Tests one value, not looking inside arrays.
    #[inline]
    fn one(&self, e: &El) -> bool {
        match self {
            P::Cmp(c, v) => cmp_ok(*c, e, &v.el()),
            P::In(vals, res) => {
                let hit = if e.is_nullish() {
                    e.t != UNDEF && vals.iter().any(|v| v.t == NULL)
                } else if vals.len() < 8 {
                    vals.iter().any(|v| v.el().same(e))
                } else {
                    vals.binary_search_by(|v| v.el().cmp(e)).is_ok()
                };
                hit || !res.is_empty() && e.as_str().is_some_and(|s| res.iter().any(|r| r.is_match(s)))
            }
            P::Exists => e.t != MISSING,
            P::Type(ts) => ts.contains(&e.t) && e.t != MISSING,
            P::Size(n) => e.t == ARRAY && iter(e.v).count() as i64 == *n,
            P::Mod(d, r) => {
                let i = if e.t == DEC { e.as_dec().to_i64().map(|x| x.0) } else { truncated(e).ok().filter(|_| e.is_num()) };
                i.is_some_and(|i| i.checked_rem(*d).unwrap_or(0) == *r)
            }
            P::Regex(r, val) => match e.t {
                STR | SYMBOL => e.as_str().is_some_and(|s| r.is_match(s)),
                REGEX => e.v == &val.b[..],
                _ => false,
            },
            P::Elem(m) => e.t == ARRAY && iter(e.v).any(|x| work::more(1) && m.matches_item(&x)),
            P::Bits(b) => b.test(e),
            P::Geo(s, within) => matches!(e.t, DOC | ARRAY) && work::more(4) && geo::stored(e, !s.flat()).is_some_and(|o| if *within { s.holds(&o) } else { s.meets(&o) }),
        }
    }
    fn expands(&self) -> bool {
        !matches!(self, P::Exists | P::Size(_) | P::Elem(_))
    }
    #[inline]
    pub fn test(&self, e: &El) -> bool {
        // what most filters ask, answered without the calls that follow
        if let P::Cmp(Cmp::Eq, v) = self
            && e.t == v.t
            && matches!(e.t, STR | I32 | OID | DATE)
            && (e.t != STR || crate::collation::current().is_none())
        {
            return same_bytes(e.v, &v.b);
        }
        self.one(e) || e.t == ARRAY && self.expands() && iter(e.v).any(|x| work::more(1) && self.one(&x))
    }
}
/// Does a document meet each of these? Expressions come last, so that one that fails is only reported when the other parts leave it to
/// decide.
fn cheap_first<'a>(v: &'a [M], doc: &'a [u8]) -> impl Iterator<Item = Res<bool>> + 'a {
    v.iter().filter(|m| !m.has_expr()).map(|m| Ok(m.matches(doc))).chain(v.iter().filter(|m| m.has_expr()).map(|m| m.check(doc)))
}
/// A filter for one value of one field, the kind that is worth a shortcut in long scans: a number, string, id or date.
#[derive(Clone, Copy)]
pub struct Just<'a> {
    key: &'a [u8],
    t: u8,
    v: &'a [u8],
}
impl Just<'_> {
    /// Does the document match? None: only the whole filter can tell.
    #[inline(always)]
    pub fn test(&self, doc: &[u8]) -> Option<bool> {
        match get(doc, self.key) {
            Some(e) if e.t == self.t => Some(same_bytes(e.v, self.v)),
            None => Some(false),
            Some(e) if self.t == I32 => match e.t {
                DOUBLE => Some(f64::from_le_bytes(e.v.try_into().ok()?) == i32::from_le_bytes(self.v.try_into().ok()?) as f64),
                I64 => Some(i64::from_le_bytes(e.v.try_into().ok()?) == i32::from_le_bytes(self.v.try_into().ok()?) as i64),
                STR | OID | DATE | BOOL | DOC | NULL => Some(false),
                _ => None,
            },
            Some(e) => matches!(e.t, I32 | I64 | DOUBLE | STR | OID | DATE | BOOL | DOC | NULL).then_some(false),
        }
    }
}
impl M {
    /// The filter as a plain comparison, if that is all it is.
    pub fn just(&self) -> Option<Just<'_>> {
        let M::Path(p, P::Cmp(Cmp::Eq, v)) = self else { return None };
        let [key] = &p.segs[..] else { return None };
        (matches!(v.t, STR | I32 | OID | DATE) && (v.t != STR || crate::collation::current().is_none())).then(|| Just { key, t: v.t, v: &v.b })
    }
    /// Matches a whole document.
    #[inline]
    pub fn matches(&self, doc: &[u8]) -> bool {
        self.test(&El { t: DOC, key: b"", v: doc })
    }
    fn test(&self, root: &El) -> bool {
        match self {
            M::True => true,
            M::False => false,
            M::And(v) => v.iter().all(|m| work::more(1 + root.v.len() / 1024) && m.test(root)),
            M::Or(v) => v.iter().any(|m| work::more(1 + root.v.len() / 1024) && m.test(root)),
            M::Xor(v) => v.iter().filter(|m| work::more(1 + root.v.len() / 1024) && m.test(root)).take(2).count() == 1,
            M::Not(m) => !m.test(root),
            M::Path(p, pred) => match &p.segs[..] {
                [] => pred.one(root),
                [s] if root.t == DOC => pred.test(&get(root.v, s).unwrap_or(El::MISSING)),
                segs => walk(root, segs, None, &mut |e, items, _| if items { pred.test(e) } else { pred.one(e) }),
            },
            M::Expr(e) => root.t == DOC && e.eval(&expr::Ctx::new(root.v)).is_ok_and(|v| expr::truthy(&v.el())),
            M::Sample(r) => expr::random() < *r,
            M::Span(..) => true,
            M::Text(f) => root.t == DOC && f.score(root.v).is_some(),
            M::Part(p) => p.matches(root.v),
            // a schema follows no collation
            M::Schema(s) => collation::under(None, || s.test(root)),
            M::Where(f) => root.t == DOC && f.test(root.v).is_ok_and(|b| b),
            M::Near(n) => n.wanted(root.v).is_some(),
        }
    }
    /// Tests an array's item. A filter on fields reads an item that is an array as if it were a document.
    pub fn matches_item(&self, x: &El) -> bool {
        let fields = matches!(self, M::And(v) if matches!(&v[..], [M::Path(p, P::Type(_)), _] if p.segs.is_empty()));
        if x.t == ARRAY && fields { self.test(&El { t: DOC, ..*x }) } else { self.test(x) }
    }
    /// Runs $expr parts once so that a failing expression is reported instead of read as "no match".
    pub fn check(&self, doc: &[u8]) -> Res<bool> {
        match self {
            M::Expr(e) => e.eval(&expr::Ctx::new(doc)).map(|v| expr::truthy(&v.el())),
            M::Where(f) => f.test(doc),
            M::And(v) => {
                for hit in cheap_first(v, doc) {
                    if !hit? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            M::Or(v) => {
                for hit in cheap_first(v, doc) {
                    if hit? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            M::Xor(v) => {
                let mut one = false;
                for hit in cheap_first(v, doc) {
                    if hit? && std::mem::replace(&mut one, true) {
                        return Ok(false);
                    }
                }
                Ok(one)
            }
            M::Not(m) => Ok(!m.check(doc)?),
            m => Ok(m.matches(doc)),
        }
    }
    pub fn has_expr(&self) -> bool {
        // asked for each document
        match self {
            M::Expr(_) => return true,
            M::Path(_, P::Cmp(..) | P::In(..)) | M::Span(..) => return false,
            M::Or(v) if matches!(v.first(), Some(M::Span(..))) => return false, // see either()
            _ => {}
        }
        self.any(&|m| matches!(m, M::Expr(_) | M::Where(_)))
    }
    fn texts(&self) -> usize {
        match self {
            M::Text(_) => 1,
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter().map(M::texts).sum(),
            _ => 0,
        }
    }
    /// Has its $text been read for an index?
    pub fn aimed(&self) -> bool {
        match self {
            M::Text(f) => f.query().is_some(),
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(M::aimed),
            _ => false,
        }
    }
    pub fn has_text(&self) -> bool {
        match self {
            M::Text(_) => true,
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(M::has_text),
            _ => false,
        }
    }
    /// A filter an upsert cannot start from.
    pub fn computes(&self) -> bool {
        match self {
            M::Expr(_) => true,
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(M::computes),
            M::Not(m) => m.computes(),
            _ => false,
        }
    }
    /// Gives every $where these global variables.
    pub fn stock(&mut self, scope: &[u8]) {
        match self {
            M::Where(f) => f.stock(scope),
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter_mut().for_each(|m| m.stock(scope)),
            M::Not(m) => m.stock(scope),
            _ => {}
        }
    }
    /// Is there a $where in it?
    pub fn scripts(&self) -> bool {
        match self {
            M::Where(_) => true,
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(M::scripts),
            M::Not(m) => m.scripts(),
            _ => false,
        }
    }
    fn has_near(&self) -> bool {
        self.any(&|m| matches!(m, M::Near(_)))
    }
    /// Is there a condition like this anywhere in it?
    pub fn any(&self, is: &dyn Fn(&M) -> bool) -> bool {
        is(self)
            || match self {
                M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(|m| m.any(is)),
                M::Not(m) | M::Path(_, P::Elem(m)) => m.any(is),
                _ => false,
            }
    }
    /// The rest of a query with a $near.
    pub fn without_near(&self) -> M {
        match self {
            M::Near(_) => M::True,
            M::And(v) => M::And(v.iter().filter(|m| !matches!(m, M::Near(_))).map(M::without_near).collect()),
            M::Or(v) if v.len() == 1 => v[0].without_near(),
            m => m.clone(),
        }
    }
    /// The $near of a query, which orders its results.
    pub fn near(&self) -> Option<&Near> {
        match self {
            M::Near(n) => Some(n),
            M::And(v) => v.iter().find_map(M::near),
            M::Or(v) if v.len() == 1 => v[0].near(),
            _ => None,
        }
    }
    /// The same without the parts whose answer is known before any document is seen.
    pub fn tidy(self) -> M {
        match self {
            M::And(v) => {
                let v: Vec<M> = v.into_iter().map(M::tidy).filter(|m| !matches!(m, M::True)).collect();
                match () {
                    _ if v.iter().any(|m| matches!(m, M::False)) => M::False,
                    _ if v.is_empty() => M::True,
                    _ => M::And(v),
                }
            }
            M::Or(v) => {
                let v: Vec<M> = v.into_iter().map(M::tidy).filter(|m| !matches!(m, M::False)).collect();
                if v.is_empty() { M::False } else { M::Or(v) }
            }
            M::Not(m) => match m.tidy() {
                M::True => M::False,
                M::False => M::True,
                m => M::Not(Box::new(m)),
            },
            M::Path(p, P::Elem(m)) => match m.tidy() {
                M::False => M::False,
                m => M::Path(p, P::Elem(Box::new(m))),
            },
            M::Path(_, P::In(v, r)) if v.is_empty() && r.is_empty() => M::False,
            M::Expr(e) if matches!(&*e, Ex::Const(_)) => {
                let Ex::Const(v) = &*e else { unreachable!() };
                if v.el().truthy() { M::True } else { M::False }
            }
            m => m,
        }
    }
    /// The same with other names for the fields it reads; None if one of them has none.
    pub fn renamed(&self, f: &dyn Fn(&str) -> Option<String>) -> Option<M> {
        let each = |v: &[M]| v.iter().map(|m| m.renamed(f)).collect::<Option<Vec<_>>>();
        Some(match self {
            M::True => M::True,
            M::False => M::False,
            M::And(v) => M::And(each(v)?),
            M::Or(v) => M::Or(each(v)?),
            M::Xor(v) => M::Xor(each(v)?),
            M::Not(m) => M::Not(Box::new(m.renamed(f)?)),
            M::Path(p, x) => M::Path(Path::new(&f(&p.s)?), x.clone()),
            M::Expr(e) => M::Expr(Box::new(e.renamed(f)?)),
            M::Span(p, c, v) => M::Span(Path::new(&f(&p.s)?), *c, v.clone()),
            _ => return None,
        })
    }
    /// Roughly how many tests this makes on a document.
    pub fn weight(&self) -> usize {
        match self {
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter().fold(1, |n, m| m.weight().saturating_add(n)),
            M::Not(m) => m.weight(),
            M::Schema(s) => s.weight(),
            M::Where(_) => 100,
            M::Path(_, P::Elem(m)) => m.weight().saturating_mul(4),
            M::Path(_, P::In(v, r)) => 1 + v.len().min(8) + r.len(),
            M::Text(_) => 100,
            _ => 1,
        }
    }
    /// Does it take long to test: a regular expression, geometry or a look at each item of an array? None: whether this runs
    /// can be noticed, so nothing changes places with it.
    fn slow(&self) -> Option<bool> {
        let any = |v: &[M]| v.iter().try_fold(false, |any, m| Some(m.slow()? || any));
        match self {
            M::True | M::False | M::Span(..) => Some(false),
            M::And(v) | M::Or(v) => Some(any(v)? || self.weight() > 16),
            M::Not(m) => m.slow(),
            M::Path(_, P::Regex(r, _)) => Some(!r.only_prefix),
            M::Path(_, P::In(_, r)) => Some(!r.is_empty()),
            M::Path(_, p) => Some(matches!(p, P::Elem(_) | P::Geo(..))),
            _ => None,
        }
    }
    /// Does a quick test wait for a slow one that it could come before?
    pub fn waits(&self) -> bool {
        match self {
            M::And(v) | M::Or(v) => {
                let mut slow = false;
                let late = v.iter().any(|m| match m.slow() {
                    Some(false) => slow,
                    s => {
                        slow = s.is_some();
                        false
                    }
                });
                late || v.iter().any(M::waits)
            }
            M::Not(m) => m.waits(),
            _ => false,
        }
    }
    /// Is it a long $or that with_expr_hints() made? It has told the planner what it knows, and to test it on each document as well as the
    /// expression beside it, which decides, takes twice as long. A short one is worth it, as it is quick to turn documents down.
    fn hint(&self) -> bool {
        // (only an expression gives a Span)
        matches!(self, M::Or(_)) && self.any(&|m| matches!(m, M::Span(..))) && self.weight() > 16
    }
    pub fn hinted(&self) -> bool {
        matches!(self, M::And(v) if v.iter().any(M::hint))
    }
    pub fn drop_hints(&mut self) {
        if let M::And(v) = self {
            v.retain(|m| !m.hint());
        }
    }
    /// Puts quick tests before slow ones, which leaves the answer as it is. Not for a filter that position() or the planner
    /// reads, because they go by the order too, and not inside $elemMatch, where matches_item() does.
    pub fn quick_first(&mut self) {
        match self {
            M::And(v) | M::Or(v) => {
                v.iter_mut().for_each(M::quick_first);
                v.chunk_by_mut(|a, b| a.slow().is_some() && b.slow().is_some()).for_each(|r| r.sort_by_cached_key(M::slow));
            }
            M::Not(m) => m.quick_first(),
            _ => {}
        }
    }
    /// The parts that must all hold.
    pub fn conjuncts(&self) -> &[M] {
        match self {
            M::True => &[],
            M::And(v) => v,
            m => std::slice::from_ref(m),
        }
    }
    /// Tests a document as mongod does when a positional operator needs the place of the array item that matched: the
    /// last one that any condition found, of conditions in mongod's order.
    pub fn position(&self, doc: &[u8]) -> Option<usize> {
        let mut at = None;
        self.locate(&El { t: DOC, key: b"", v: doc }, &mut at);
        at
    }
    fn locate(&self, root: &El, at: &mut Option<usize>) -> bool {
        fn sorted(v: &[M]) -> Vec<&M> {
            let mut v: Vec<&M> = v.iter().collect();
            v.sort_by(|a, b| a.rank().cmp(&b.rank()));
            v
        }
        match self {
            M::And(v) => sorted(v).iter().all(|m| m.locate(root, at)),
            // of alternatives, only those that amount to an $in on one path tell where
            M::Or(v) if v.len() == 1 => v[0].locate(root, at),
            M::Or(v) => match &v[0] {
                M::Path(p, P::Cmp(Cmp::Eq, _)) if v.iter().all(|m| matches!(m, M::Path(q, P::Cmp(Cmp::Eq, _)) if q == p)) => {
                    let vals = v.iter().filter_map(|m| if let M::Path(_, P::Cmp(_, v)) = m { Some(v.clone()) } else { None }).collect();
                    M::Path(p.clone(), among(vals, vec![])).locate(root, at)
                }
                _ => self.test(root),
            },
            M::Path(p, pred) => walk(root, &p.segs, None, &mut |e, items, outer| {
                let inner = match pred {
                    P::Elem(m) if e.t == ARRAY => iter(e.v).position(|x| m.matches_item(&x)),
                    P::Exists if items && e.t == ARRAY && !is_empty(e.v) => Some(0),
                    _ if items && e.t == ARRAY && pred.expands() => iter(e.v).position(|x| pred.one(&x)),
                    _ => None,
                };
                let hit = inner.is_some() || pred.one(e);
                if hit {
                    *at = outer.or(inner).or(*at);
                }
                hit
            }),
            _ => self.test(root),
        }
    }
    /// Mongod's order of the conditions in a list.
    fn rank(&self) -> (u8, &str) {
        match self {
            M::And(_) => (0, ""),
            M::Or(_) => (1, ""),
            M::Path(p, pred) => {
                let n = match pred {
                    P::Elem(_) => 2,
                    P::Size(_) => 4,
                    P::Cmp(Cmp::Eq, _) => 5,
                    P::Cmp(Cmp::Lte, _) => 6,
                    P::Cmp(Cmp::Lt, _) => 7,
                    P::Cmp(Cmp::Gt, _) => 8,
                    P::Cmp(Cmp::Gte, _) => 9,
                    P::Regex(..) => 10,
                    P::Mod(..) => 11,
                    P::Exists => 12,
                    P::In(v, r) if v.len() == 1 && r.is_empty() => 5,
                    P::In(..) => 13,
                    P::Bits(_) => 14,
                    P::Geo(..) => 15,
                    P::Type(_) => 20,
                };
                (n, &p.s)
            }
            _ => (19, ""),
        }
    }
}
/// What $pull takes: a value, a condition on the items (true: also on the items of those that are arrays), or one on
/// the fields of those that are documents.
pub fn item(e: &El) -> Res<(M, bool)> {
    if e.t == DOC && !iter(e.v).next().is_some_and(|f| OPS.contains(&f.key)) {
        plain(e)?;
        return Ok((M::And(vec![M::Path(Path::this(), P::Type(vec![DOC])), level(e.v, true)?]), false));
    }
    if e.t == UNDEF {
        // a filter can't look for one
        return Ok((M::Path(Path::this(), P::Cmp(Cmp::Eq, V::new(e.t, e.v))), false));
    }
    let mut v = vec![];
    field(Path::this(), e, &mut v)?;
    Ok((unordered(M::And(v))?, e.t == DOC || e.t == REGEX))
}
/// Refuses what cannot be asked about a part of a document.
pub fn plain(f: &El) -> Res<()> {
    for e in iter(f.v) {
        match e.key {
            b"$expr" | b"$jsonSchema" => return err(224, format!("{} is not allowed in this context", key_str(e.key)?)),
            b"$where" | b"$text" => return bad(format!("{} is not allowed in this context", key_str(e.key)?)),
            b"$and" | b"$or" | b"$nor" | b"$_internalSchemaXor" => iter(e.v).try_for_each(|x| plain(&x))?,
            _ => {}
        }
    }
    Ok(())
}
impl M {
    /// Tests an array's item for $pull.
    pub fn takes(&self, e: &El, items: bool) -> bool {
        match self {
            M::And(v) if items => v.iter().all(|m| m.takes(e, true)),
            M::Or(v) if items => v.iter().any(|m| m.takes(e, true)),
            M::Xor(v) if items => v.iter().filter(|m| m.takes(e, true)).take(2).count() == 1,
            M::Not(m) if items => !m.takes(e, true),
            M::Path(p, pred) if items && p.segs.is_empty() => pred.test(e),
            m => m.test(e),
        }
    }
    /// Can it be seen from the filter alone that no document matches?
    pub fn never(&self) -> bool {
        match self {
            M::False => true,
            M::And(v) => v.iter().any(M::never),
            M::Or(v) => !v.is_empty() && v.iter().all(M::never),
            M::Path(_, P::In(v, r)) => v.is_empty() && r.is_empty(),
            M::Not(m) => m.always(),
            _ => false,
        }
    }
    /// Can it be seen that every document matches?
    fn always(&self) -> bool {
        match self {
            M::True => true,
            M::And(v) => v.iter().all(M::always),
            M::Or(v) => v.iter().any(M::always),
            M::Not(m) => m.never(),
            _ => false,
        }
    }
    /// Fields with a fixed value, which an upsert starts from.
    pub fn equalities(&self, out: &mut Vec<(String, V<'static>)>) {
        for m in self.conjuncts() {
            match m {
                M::Path(p, P::Cmp(Cmp::Eq, v)) => out.push((p.s.clone(), v.clone())),
                M::Path(p, P::In(v, r)) if v.len() == 1 && r.is_empty() => out.push((p.s.clone(), v[0].clone())),
                M::And(_) => m.equalities(out),
                M::Or(v) if v.len() == 1 => v[0].equalities(out),
                _ => {}
            }
        }
    }
}
impl M {
    /// Replaces variables inside $expr with fixed values.
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        match self {
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter_mut().for_each(|m| m.bind(vars)),
            M::Not(m) => m.bind(vars),
            M::Expr(e) => e.bind(vars),
            _ => {}
        }
    }
    /// Can looking at a document fail, so that it may matter which are looked at?
    pub fn may_fail(&self) -> bool {
        self.any(&|m| matches!(m, M::Expr(e) if !e.sure()) || matches!(m, M::Where(_)))
    }
    /// Adds plain conditions that $expr parts imply, so that an index can find candidates.
    pub fn with_expr_hints(self) -> M {
        if !self.has_expr() {
            return self;
        }
        let sure = !self.may_fail();
        let mut v = match self {
            M::And(v) => v,
            m => vec![m],
        };
        let mut more = vec![];
        // a plan for each of very many alternatives would cost more than it saves
        let mut left = 500;
        for m in &v {
            let M::Expr(e) = m else { continue };
            let all = match implied(e, sure) {
                Some(M::And(x)) => x,
                x => Vec::from_iter(x),
            };
            more.extend(all.into_iter().filter(|m| {
                let n = if let M::Or(_) = m { m.weight() } else { 0 };
                let fits = n <= left;
                left -= if fits { n } else { 0 };
                fits
            }));
        }
        // and what is beside an $or is looked at again for each of its alternatives, long lists too
        let beside: usize = more.iter().chain(&v).map(|m| if let M::Path(_, P::In(v, _)) = m { v.len() } else { 0 }).sum();
        more.retain(|m| !matches!(m, M::Or(b) if b.len() * beside > 500_000));
        more.append(&mut v);
        M::And(more)
    }
}
/// A plain condition that every document meets for which the expression is true. Others may meet it too: it says nothing of items
/// of arrays, or of null and a missing field, which an expression tells apart. `sure`: the filter cannot fail. If it can, the choice
/// between several indexes and the order asked for isn't free (see `pick`), so then there are no alternatives here.
fn implied(e: &Ex, sure: bool) -> Option<M> {
    let whole = |p: &[Box<[u8]>]| Path::new(&p.iter().map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join("."));
    let plain = |v: &V| !matches!(v.t, MISSING | UNDEF | ARRAY | REGEX);
    match e {
        Ex::And(v) => {
            let mut all = vec![];
            for m in v.iter().filter_map(|x| implied(x, sure)) {
                if let M::And(mut x) = m { all.append(&mut x) } else { all.push(m) }
            }
            if all.len() < 2 { all.pop() } else { Some(M::And(all)) }
        }
        Ex::Or(v) => either(v.iter().map(|x| implied(x, sure)), sure),
        Ex::Compare(Rel::Eq, a) => match &a[..] {
            [Ex::Path(None, p), Ex::Const(c)] | [Ex::Const(c), Ex::Path(None, p)] if !p.is_empty() && plain(c) => Some(M::Path(whole(p), P::Cmp(Cmp::Eq, c.clone()))),
            _ => None,
        },
        Ex::Compare(r, a) => {
            let (p, c, back) = match &a[..] {
                [Ex::Path(None, p), Ex::Const(c)] => (p, c, false),
                [Ex::Const(c), Ex::Path(None, p)] => (p, c, true),
                _ => return None,
            };
            let op = match (r, back) {
                (Rel::Gt, false) | (Rel::Lt, true) => Cmp::Gt,
                (Rel::Gte, false) | (Rel::Lte, true) => Cmp::Gte,
                (Rel::Lt, false) | (Rel::Gt, true) => Cmp::Lt,
                (Rel::Lte, false) | (Rel::Gte, true) => Cmp::Lte,
                _ => return None,
            };
            // values whose keys are known to be in the order of the values
            let known = matches!(c.t, I32 | I64 | DOUBLE | STR | OID | DATE | BOOL) && !(c.t == DOUBLE && c.el().as_f64().is_nan());
            (!p.is_empty() && known).then(|| M::Span(whole(p), op, c.clone()))
        }
        Ex::Call(f) if f.name() == "$in" => {
            let [Ex::Path(None, p), Ex::Const(c)] = &f.args[..] else { return None };
            if p.is_empty() || c.t != ARRAY {
                return None;
            }
            let v: Vec<V> = iter(&c.b).map(|x| V::new(x.t, x.v)).collect();
            v.iter().all(plain).then(|| M::Path(whole(p), among(v, vec![])))
        }
        _ => None,
    }
}
/// One of these conditions, if there is one for each alternative. The values asked of one path become a single list.
fn either(all: impl Iterator<Item = Option<M>>, sure: bool) -> Option<M> {
    let (mut out, mut at) = (vec![], HashMap::new());
    for m in all {
        let m = m?;
        for m in if let M::Or(v) = m { v } else { vec![m] } {
            let (p, mut v) = match m {
                M::Path(p, P::Cmp(Cmp::Eq, v)) => (p, vec![v]),
                M::Path(p, P::In(v, _)) => (p, v),
                m => {
                    out.push(m);
                    continue;
                }
            };
            let n = *at.entry(p.s.clone()).or_insert(out.len());
            match out.get_mut(n) {
                Some(M::Path(_, P::In(all, _))) => all.append(&mut v),
                _ => out.push(M::Path(p, P::In(v, vec![]))),
            }
        }
    }
    for m in &mut out {
        if let M::Path(_, P::In(v, _)) = m {
            let P::In(all, _) = among(std::mem::take(v), vec![]) else { unreachable!() };
            *v = all;
        }
    }
    // these hold for every document, so where no index is used the others need not be tested
    out.sort_by_key(|m| !matches!(m, M::Span(..)));
    match out.len() {
        0 | 1 => out.pop(),
        // of more, no plan is made
        2..=1000 if sure => Some(M::Or(out)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(path: &str, p: P) -> M {
        M::Path(Path::new(path), p)
    }
    fn is(path: &str) -> M {
        at(path, P::Cmp(Cmp::Eq, V::null()))
    }
    fn regex(path: &str, r: &str) -> M {
        at(path, P::Regex(Box::new(Regex::new(r, "").unwrap()), V::null()))
    }
    /// The paths in order, with the parts of lists in brackets.
    fn told(m: &M) -> String {
        match m {
            M::And(v) | M::Or(v) => format!("[{}]", v.iter().map(told).collect::<Vec<_>>().join(" ")),
            M::Not(m) => format!("!{}", told(m)),
            M::Path(p, P::Elem(m)) => format!("{}{}", p.s, told(m)),
            M::Path(p, _) => p.s.clone(),
            M::Expr(_) => "$expr".into(),
            M::Span(p, ..) => format!("<{}>", p.s),
            _ => "?".into(),
        }
    }
    #[test]
    fn quick_tests_come_first() {
        let expr = || M::Expr(Box::new(Ex::Const(V::null())));
        let elem = |v| at("e", P::Elem(Box::new(M::And(v))));
        for (m, want) in [
            (vec![regex("r", "a.*b"), is("a"), is("b")], "[a b r]"),
            (vec![is("a"), regex("r", "a.*b"), is("b"), regex("q", "x")], "[a b r q]"),
            // a look at how a text begins is quick
            (vec![regex("r", "a.*b"), regex("q", "^ab")], "[q r]"),
            (vec![at("r", P::In(vec![], vec![Regex::new("a", "").unwrap()])), at("i", P::In(vec![V::null()], vec![]))], "[i r]"),
            // nothing passes an expression, wherever it is
            (vec![regex("r", "a.*b"), expr(), is("a"), regex("q", "x"), is("b")], "[r $expr a b q]"),
            (vec![regex("r", "a.*b"), M::Not(Box::new(M::Or(vec![is("x"), expr()]))), is("a")], "[r ![x $expr] a]"),
            // lists in lists, but not what $elemMatch asks of an item
            (vec![M::Or(vec![regex("r", "a.*b"), is("a")]), is("b")], "[b [a r]]"),
            (vec![M::Not(Box::new(M::Or(vec![regex("r", "a.*b"), is("a")]))), is("b")], "[b ![a r]]"),
            (vec![elem(vec![regex("r", "a.*b"), is("a")]), is("b")], "[b e[r a]]"),
        ] {
            let mut m = M::And(m);
            let was = told(&m);
            assert!(m.waits() == (was != want), "{was}");
            m.quick_first();
            assert_eq!(told(&m), want);
            assert!(!m.waits(), "{want}");
        }
    }
    fn own(t: u8, fields: &[(&str, &V)]) -> V<'static> {
        let mut o = vec![];
        let d = o.begin();
        fields.iter().for_each(|(k, v)| if v.t != MISSING { o.raw(v.t, k.as_bytes(), &v.b) });
        o.end(d);
        V::own(t, o)
    }
    fn hinted(e: &Ex) -> (M, String) {
        let m = M::Expr(Box::new(e.clone())).with_expr_hints();
        let M::And(v) = &m else { unreachable!() };
        let told = v.iter().map(|m| told(m)).collect::<Vec<_>>().join(" ");
        (m, told)
    }
    /// Whatever an expression is true for, the conditions it gives for indexes have to find.
    #[test]
    fn conditions_from_an_expression_find_all_that_it_does() {
        let mut all = vec![V::missing(), V::null(), V::bool(true), V::bool(false), V::new(MINKEY, &[]), V::new(MAXKEY, &[]), V::new(UNDEF, &[]), V::new(OID, &[1; 12]), V::new(TS, &[1; 8]), V::date(1), V::date(-1)];
        all.extend([V::i32(0), V::i32(1), V::i64(1), V::i64((1 << 53) + 1), V::f64(1.0), V::f64(-0.0), V::f64(9007199254740992.0), V::f64(f64::NAN), V::f64(f64::INFINITY)]);
        all.extend(["1", "1.00", "NaN", "9007199254740993"].map(|s| V::dec(Dec::parse(s).unwrap())));
        all.extend(["", "a", "A", "\u{e1}", "b"].map(V::str));
        all.extend([V::new(SYMBOL, &V::str("a").b), V::new(CODE, &V::str("a").b), V::new(REGEX, b"^a\0\0"), V::new(DOC, EMPTY), V::new(ARRAY, EMPTY)]);
        for v in all.clone() {
            all.extend([own(DOC, &[("x", &v)]), own(ARRAY, &[("0", &v)]), own(ARRAY, &[("0", &V::i32(7)), ("1", &v)]), own(ARRAY, &[("0", &own(DOC, &[("x", &v)]))])]);
        }
        let docs: Vec<V> = all.iter().map(|v| own(DOC, &[("a", v), ("b", &V::i32(1))])).collect();
        let mut simple = vec![];
        let d = simple.begin();
        simple.str("locale", "en");
        simple.i32("strength", 1);
        simple.end(d);
        let mut hits = 0;
        for rule in [None, collation::read(&simple).unwrap()] {
            collation::under(rule, || {
                for path in ["a", "a.x", "a.0"] {
                    let at = |p: &str| Ex::Path(None, Path::new(p).segs);
                    let is = |p: &str, v: &V| Ex::Compare(Rel::Eq, Box::new([at(p), Ex::Const(v.clone().owned())]));
                    let few = [V::null(), V::i32(1), V::str("a"), V::date(1)];
                    for v in &all {
                        let mut tries = vec![is(path, v), Ex::Or(vec![is(path, v), is("b", &V::i32(2))]), Ex::Or(vec![Ex::And(vec![is(path, v), is("b", &V::i32(1))]), is("c", &V::null())])];
                        tries.extend(few.iter().map(|w| Ex::Or(vec![is(path, v), is(path, w)])));
                        for e in tries {
                            let (m, _) = hinted(&e);
                            for d in &docs {
                                let want = expr::truthy(&e.run(&d.b).unwrap().el());
                                assert_eq!(m.matches(&d.b), want, "{e:?} of {d:?}");
                                hits += want as usize;
                            }
                        }
                    }
                }
            });
        }
        assert!(hits > 5000);
    }
    /// The expression decides, so a long $or that it gave the planner need not be tested on each document. One that the client sent stays.
    #[test]
    fn long_hints_are_not_tested() {
        let at = |p: &str| Ex::Path(None, Path::new(p).segs);
        let pair = |i| Ex::And(vec![Ex::Compare(Rel::Eq, Box::new([at("a"), Ex::Const(V::i32(i))])), Ex::Compare(Rel::Gt, Box::new([at("b"), Ex::Const(V::i32(i))]))]);
        for (n, left) in [(3, 2), (30, 1)] {
            let (mut m, _) = hinted(&Ex::Or((0..n).map(pair).collect()));
            assert_eq!((m.conjuncts().len(), m.hinted()), (2, left == 1));
            m.drop_hints();
            assert_eq!(m.conjuncts().len(), left);
            assert!(m.has_expr());
        }
        let own = M::Or((0..30).map(|i| M::Path(Path::new("a"), P::Cmp(Cmp::Gt, V::i32(i)))).collect());
        let mut m = M::And(vec![own, M::Expr(Box::new(pair(1)))]);
        assert!(!m.hinted());
        m.drop_hints();
        assert_eq!(m.conjuncts().len(), 2);
    }
    #[test]
    fn an_expression_gives_few_and_sure_conditions() {
        let of = |s: &str| {
            let d = crate::ejson::read_document(s.as_bytes()).unwrap();
            hinted(&expr::parse(&El { t: DOC, key: b"", v: &d }).unwrap()).1
        };
        let p = |f: &str, v: &str| format!(r#"{{"$and":[{{"$eq":["${f}",{{"$literal":{v}}}]}},{{"$ne":["${f}","$$REMOVE"]}}]}}"#);
        for (e, want) in [
            (p("a", "1"), "a $expr"),
            (p("a", "null"), "a $expr"),
            (p("a", "[1]"), "$expr"),
            // what Prisma makes of `in`, and an OR of two of them
            (r#"{"$and":[{"$or":[{"$eq":["$a",{"$literal":1}]},{"$eq":["$a",{"$literal":null}]}]},{"$ne":["$a","$$REMOVE"]}]}"#.into(), "a $expr"),
            (format!(r#"{{"$or":[{},{},{}]}}"#, p("a", "1"), p("b", "1"), p("a", "2")), "[a b] $expr"),
            // each alternative must say something
            (format!(r#"{{"$or":[{},{{"$ne":["$b",1]}}]}}"#, p("a", "1")), "$expr"),
            // Prisma's gte with lt, and the page after a document in the order of two fields
            (r#"{"$and":[{"$and":[{"$gte":["$a",{"$literal":1}]},{"$ne":["$a","$$REMOVE"]}]},{"$lt":["$a",{"$literal":2}]}]}"#.into(), "<a> <a> $expr"),
            (r#"{"$or":[{"$and":[{"$eq":["$a",1]},{"$gte":["$b",2]}]},{"$and":[{"$gt":["$a",1]}]}]}"#.into(), "[<a> [a <b>]] $expr"),
            (r#"{"$gt":["$a",null]}"#.into(), "$expr"),
            (format!(r#"{{"$or":[{},{{"$eq":["$b","$$REMOVE"]}}]}}"#, p("a", "1")), "$expr"),
            (format!(r#"{{"$or":[{},{{"$eq":["$b","$a"]}}]}}"#, p("a", "1")), "$expr"),
            // where a document can make it fail, the choice of indexes stays as it was
            (format!(r#"{{"$and":[{{"$or":[{},{}]}},{{"$divide":[1,"$c"]}}]}}"#, p("a", "1"), p("b", "1")), "$expr"),
            (format!(r#"{{"$and":[{{"$or":[{},{}]}},{{"$divide":[1,"$c"]}}]}}"#, p("a", "1"), p("a", "2")), "a $expr"),
        ] {
            assert_eq!(of(&e), want, "{e}");
        }
        // beside a long list an $or of many would be planned for longer than it saves
        let or = |n: usize, f: &dyn Fn(usize) -> String| format!(r#"{{"$or":[{}]}}"#, (0..n).map(f).collect::<Vec<_>>().join(","));
        let both = |n| of(&format!(r#"{{"$and":[{},{}]}}"#, or(100, &|i| format!(r#"{{"$eq":["$f{i}",1]}}"#)), or(n, &|i| format!(r#"{{"$eq":["$a",{i}]}}"#))));
        assert!(both(5000).starts_with("[f0 f1") && both(5001) == "a $expr");
    }
}

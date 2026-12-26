//! Aggregation expressions: parsing and evaluation.
use crate::bson::*;
use crate::date::{self, Zone};
use crate::dec::{Dec, Round};
use crate::err::*;
use crate::query::key_str;
use crate::regex::Regex;
use crate::work;
use std::cell::Cell;
use std::cmp::Ordering;

#[derive(Debug, Clone)]
pub enum Ex {
    Const(V<'static>),
    /// A path from the document ($a.b) or from a variable ($$v.a).
    Path(Option<String>, Vec<Box<[u8]>>),
    Now,
    Obj(Vec<(Box<[u8]>, Ex)>),
    Arr(Vec<Ex>),
    And(Vec<Ex>),
    Or(Vec<Ex>),
    Cond(Box<[Ex; 3]>),
    IfNull(Vec<Ex>),
    Switch(Vec<(Ex, Ex)>, Option<Box<Ex>>),
    Let(Vec<(String, Ex)>, Box<Ex>),
    Map(Box<Ex>, String, Box<Ex>),
    Filter(Box<Ex>, String, Box<Ex>, Option<Box<Ex>>),
    Reduce(Box<[Ex; 3]>),
    Fn(&'static str, Vec<Ex>),
    /// Operators whose arguments have names.
    Named(&'static str, Vec<(&'static str, Ex)>),
    SortArray(Box<Ex>, SortSpec),
    Js(Box<crate::js_use::Call>),
}
/// Sort keys: path, descending. An empty path sorts whole values.
pub type SortSpec = Vec<(crate::query::Path, bool)>;

/// Variables one operator defines, and those around it.
pub struct Scope<'a> {
    vars: &'a [(&'a str, V<'a>)],
    up: Option<&'a Scope<'a>>,
}
#[derive(Clone, Copy)]
pub struct Ctx<'a> {
    root: &'a [u8],
    vars: Option<&'a Scope<'a>>,
}
impl<'a> Ctx<'a> {
    pub fn new(root: &'a [u8]) -> Ctx<'a> {
        Ctx { root, vars: None }
    }
    fn with(&self, s: &'a Scope<'a>) -> Ctx<'a> {
        Ctx { root: self.root, vars: Some(s) }
    }
}

thread_local! {
    static NOW: Cell<i64> = const { Cell::new(0) };
    static RND: Cell<u64> = const { Cell::new(0) };
    /// Is this for $redact, where $$ROOT is another document than $$CURRENT, and which has variables of its own?
    static APART: Cell<bool> = const { Cell::new(false) };
}
/// Parses expressions for `run_within`.
pub fn apart<T>(f: impl FnOnce() -> T) -> T {
    let was = APART.replace(true);
    let t = f();
    APART.set(was);
    t
}
/// Fixes $$NOW for the command that is starting.
pub fn set_now(ms: i64) {
    NOW.set(ms);
}
/// The bytes of a timestamp for this moment, each one later than the last.
pub fn stamp() -> [u8; 8] {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let new = |last: u64| (last + 1).max((now() as u64 / 1000) << 32 | 1);
    let order = std::sync::atomic::Ordering::Relaxed;
    let mut last = LAST.load(order);
    while let Err(l) = LAST.compare_exchange_weak(last, new(last), order, order) {
        last = l;
    }
    new(last).to_le_bytes()
}
pub fn now() -> i64 {
    NOW.get()
}
pub fn random_u64() -> u64 {
    let mut x = RND.get();
    if x == 0 {
        // SAFETY: fills our own 8 bytes.
        unsafe { libc::getrandom((&raw mut x).cast(), 8, 0) };
        x |= 1;
    }
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    RND.set(x);
    x.wrapping_mul(0x2545F4914F6CDD1D)
}
pub fn random() -> f64 {
    (random_u64() >> 11) as f64 / (1u64 << 53) as f64
}
pub fn truthy(e: &El) -> bool {
    e.truthy()
}

/// name, fewest and most arguments
const FNS: &[(&str, usize, usize)] = &[
    ("$add", 0, 999),
    ("$subtract", 2, 2),
    ("$multiply", 0, 999),
    ("$divide", 2, 2),
    ("$mod", 2, 2),
    ("$abs", 1, 1),
    ("$ceil", 1, 1),
    ("$floor", 1, 1),
    ("$round", 1, 2),
    ("$trunc", 1, 2),
    ("$sqrt", 1, 1),
    ("$pow", 2, 2),
    ("$exp", 1, 1),
    ("$ln", 1, 1),
    ("$log", 2, 2),
    ("$log10", 1, 1),
    ("$min", 0, 999),
    ("$max", 0, 999),
    ("$avg", 0, 999),
    ("$sum", 0, 999),
    ("$stdDevPop", 0, 999),
    ("$stdDevSamp", 0, 999),
    ("$concat", 0, 999),
    ("$toLower", 1, 1),
    ("$toUpper", 1, 1),
    ("$substr", 3, 3),
    ("$substrBytes", 3, 3),
    ("$substrCP", 3, 3),
    ("$strLenCP", 1, 1),
    ("$strLenBytes", 1, 1),
    ("$split", 2, 2),
    ("$indexOfCP", 2, 4),
    ("$indexOfBytes", 2, 4),
    ("$strcasecmp", 2, 2),
    ("$toString", 1, 1),
    ("$toInt", 1, 1),
    ("$toLong", 1, 1),
    ("$toDouble", 1, 1),
    ("$toBool", 1, 1),
    ("$toDate", 1, 1),
    ("$toObjectId", 1, 1),
    ("$toDecimal", 1, 1),
    ("$type", 1, 1),
    ("$isNumber", 1, 1),
    ("$size", 1, 1),
    ("$arrayElemAt", 2, 2),
    ("$slice", 2, 3),
    ("$concatArrays", 0, 999),
    ("$in", 2, 2),
    ("$isArray", 1, 1),
    ("$range", 2, 3),
    ("$reverseArray", 1, 1),
    ("$indexOfArray", 2, 4),
    ("$arrayToObject", 1, 1),
    ("$objectToArray", 1, 1),
    ("$first", 1, 1),
    ("$last", 1, 1),
    ("$setUnion", 0, 999),
    ("$setIntersection", 0, 999),
    ("$setDifference", 2, 2),
    ("$setEquals", 2, 999),
    ("$setIsSubset", 2, 2),
    ("$anyElementTrue", 1, 1),
    ("$allElementsTrue", 1, 1),
    ("$mergeObjects", 0, 999),
    ("$binarySize", 1, 1),
    ("$bsonSize", 1, 1),
    ("$rand", 0, 0),
    ("$not", 1, 1),
    ("$cmp", 2, 2),
    ("$eq", 2, 2),
    ("$ne", 2, 2),
    ("$gt", 2, 2),
    ("$gte", 2, 2),
    ("$lt", 2, 2),
    ("$lte", 2, 2),
    ("$bitAnd", 0, 999),
    ("$bitOr", 0, 999),
    ("$bitXor", 0, 999),
    ("$bitNot", 1, 1),
    ("$tsSecond", 1, 1),
    ("$tsIncrement", 1, 1),
];
const DATE_PARTS: &[&str] = &["$year", "$month", "$dayOfMonth", "$hour", "$minute", "$second", "$millisecond", "$dayOfWeek", "$dayOfYear", "$week", "$isoWeek", "$isoWeekYear", "$isoDayOfWeek"];
/// name, argument names; those after "|" are optional
const NAMED: &[(&str, &[&str])] = &[
    ("$dateToString", &["date", "|", "format", "timezone", "onNull"]),
    ("$dateFromString", &["dateString", "|", "format", "timezone", "onError", "onNull"]),
    ("$dateTrunc", &["date", "unit", "|", "binSize", "timezone", "startOfWeek"]),
    ("$dateAdd", &["startDate", "unit", "amount", "|", "timezone"]),
    ("$dateSubtract", &["startDate", "unit", "amount", "|", "timezone"]),
    ("$dateDiff", &["startDate", "endDate", "unit", "|", "timezone", "startOfWeek"]),
    ("$dateToParts", &["date", "|", "timezone", "iso8601"]),
    ("$dateFromParts", &["|", "year", "month", "day", "hour", "minute", "second", "millisecond", "timezone", "isoWeekYear", "isoWeek", "isoDayOfWeek"]),
    ("$regexMatch", &["input", "regex", "|", "options"]),
    ("$regexFind", &["input", "regex", "|", "options"]),
    ("$regexFindAll", &["input", "regex", "|", "options"]),
    ("$trim", &["input", "|", "chars"]),
    ("$ltrim", &["input", "|", "chars"]),
    ("$rtrim", &["input", "|", "chars"]),
    ("$replaceOne", &["input", "find", "replacement"]),
    ("$replaceAll", &["input", "find", "replacement"]),
    ("$convert", &["input", "to", "|", "onError", "onNull", "format", "base", "byteOrder"]),
    ("$zip", &["inputs", "|", "useLongestLength", "defaults"]),
    ("$firstN", &["input", "n"]),
    ("$lastN", &["input", "n"]),
    ("$minN", &["input", "n"]),
    ("$maxN", &["input", "n"]),
    ("$getField", &["field", "|", "input"]),
    ("$setField", &["field", "input", "value"]),
    ("$unsetField", &["field", "input"]),
];

pub fn path_segs(p: &str) -> Res<Vec<Box<[u8]>>> {
    if p.is_empty() || p.split('.').any(str::is_empty) {
        return err(40353, "FieldPath must not end with a '.' or contain empty parts.");
    }
    if p.contains('\0') {
        return err(16411, "FieldPath field names may not contain '\\0'.");
    }
    if p.split('.').count() > 200 {
        return err(15, "FieldPath is too deep");
    }
    if let Some(s) = p.split('.').find(|s| s.starts_with('$')) {
        return err(16410, format!("FieldPath field names may not start with '$'. Consider using $getField or $setField: {s}"));
    }
    Ok(p.split('.').map(|s| s.as_bytes().into()).collect())
}

pub fn parse(e: &El) -> Res<Ex> {
    match e.t {
        STR => {
            let s = key_str(e.str_bytes())?;
            if let Some(v) = s.strip_prefix("$$") {
                let (name, rest) = v.split_once('.').unwrap_or((v, ""));
                let segs = if rest.is_empty() { vec![] } else { path_segs(rest)? };
                return Ok(match name {
                    "ROOT" if APART.get() => Ex::Path(Some(name.into()), segs),
                    "ROOT" | "CURRENT" => Ex::Path(None, segs),
                    "NOW" if segs.is_empty() => Ex::Now,
                    "NOW" => Ex::Const(V::missing()),
                    "CLUSTER_TIME" => return err(10071200, "system variable $$CLUSTER_TIME is not available in standalone mode"),
                    "SEARCH_META" => return err(6347902, "Can't access $$SEARCH_META without a $search stage earlier in the pipeline"),
                    "REMOVE" => Ex::Const(V::missing()),
                    "DESCEND" | "PRUNE" | "KEEP" if APART.get() => Ex::Const(resolve_v(V::str(&name.to_lowercase()), &segs)),
                    "" => return err(PARSE, "empty variable names are not allowed"),
                    _ => Ex::Path(Some(name.into()), segs),
                });
            }
            if let Some(p) = s.strip_prefix('$') {
                return Ok(Ex::Path(None, path_segs(p)?));
            }
            Ok(Ex::Const(V::new(e.t, e.v)))
        }
        ARRAY => {
            let v = iter(e.v).map(|x| parse(&x)).collect::<Res<Vec<_>>>()?;
            // taken as it is only if the parts mean themselves: {$literal: ..} does not
            Ok(if v.iter().zip(iter(e.v)).all(|(x, e)| matches!(x, Ex::Const(c) if c.t == e.t && *c.b == *e.v)) { Ex::Const(V::new(e.t, e.v)) } else { Ex::Arr(v) })
        }
        DOC => {
            let mut it = iter(e.v);
            let Some(first) = it.next() else { return Ok(Ex::Const(V::new(DOC, EMPTY))) };
            if first.key.starts_with(b"$") {
                if it.next().is_some() {
                    return err(15983, format!("An object representing an expression must have exactly one field: {}", json(e)));
                }
                return parse_op(key_str(first.key)?, &first);
            }
            let mut o = vec![];
            for x in iter(e.v) {
                if x.key.starts_with(b"$") {
                    return err(16410, "FieldPath field names may not start with '$'.");
                }
                o.push((x.key.into(), parse(&x)?));
            }
            Ok(Ex::Obj(o))
        }
        _ => Ok(Ex::Const(V::new(e.t, e.v))),
    }
}
fn args(op: &str, e: &El, min: usize, max: usize) -> Res<Vec<Ex>> {
    let v = if e.t == ARRAY {
        iter(e.v).map(|x| parse(&x)).collect::<Res<Vec<_>>>()?
    } else if e.t == DOC && is_empty(e.v) && max == 0 {
        vec![]
    } else {
        vec![parse(e)?]
    };
    if v.len() < min || v.len() > max {
        let want = if min == max { format!("exactly {min}") } else { format!("at least {min} arguments, and at most {max}") };
        return err(16020, format!("Expression {op} takes {want} arguments. {} were passed in.", v.len()));
    }
    Ok(v)
}
/// Reads an operator's named arguments, refusing unknown and missing ones.
fn named(op: &str, e: &El, names: &'static [&'static str]) -> Res<Vec<(&'static str, Ex)>> {
    if e.t != DOC {
        return err(PARSE, format!("{op} only supports an object as its argument"));
    }
    let mut v = vec![];
    for x in iter(e.v) {
        let k = key_str(x.key)?;
        let Some(n) = names.iter().find(|n| **n == k && k != "|") else { return err(PARSE, format!("Unrecognized argument to {op}: {k}")) };
        v.push((*n, parse(&x)?));
    }
    for n in names.iter().take_while(|n| **n != "|") {
        if !v.iter().any(|(k, _)| k == n) {
            return err(PARSE, format!("Missing '{n}' parameter to {op}"));
        }
    }
    Ok(v)
}
fn need(op: &str, d: &El, name: &str) -> Res<Ex> {
    match get(d.v, name.as_bytes()) {
        Some(x) if d.t == DOC => parse(&x),
        _ => err(PARSE, format!("Missing '{name}' parameter to {op}")),
    }
}
fn var_name(d: &El, default: &str) -> Res<String> {
    match get(d.v, b"as") {
        None => Ok(default.into()),
        Some(x) => match x.as_str() {
            Some(s) if s.starts_with(|c: char| c.is_ascii_lowercase() || !c.is_ascii()) => Ok(s.into()),
            _ => err(PARSE, "variable names must start with a lowercase letter"),
        },
    }
}
pub fn parse_sort(e: &El) -> Res<SortSpec> {
    let dir = |x: &El| match x.as_i64() {
        Some(1) => Ok(false),
        Some(-1) => Ok(true),
        _ => bad("$sort key ordering must be 1 (for ascending) or -1 (for descending)"),
    };
    if e.t != DOC {
        return Ok(vec![(crate::query::Path { s: String::new(), segs: vec![] }, dir(e)?)]);
    }
    iter(e.v).map(|x| Ok((crate::query::Path::new(key_str(x.key)?), dir(&x)?))).collect()
}
fn parse_op(op: &str, e: &El) -> Res<Ex> {
    if let Some(&(n, min, max)) = FNS.iter().find(|f| f.0 == op) {
        return Ok(Ex::Fn(n, args(op, e, min, max)?));
    }
    if let Some(n) = DATE_PARTS.iter().find(|n| **n == op) {
        let one = if e.t == ARRAY { iter(e.v).next().unwrap_or(El::MISSING) } else { *e };
        if one.t == DOC && get(one.v, b"date").is_some() {
            return Ok(Ex::Named(n, named(op, &one, &["date", "|", "timezone"])?));
        }
        return Ok(Ex::Named(n, vec![("date", args(op, e, 1, 1)?.pop().unwrap())]));
    }
    if let Some((n, names)) = NAMED.iter().find(|n| n.0 == op) {
        if *n == "$getField" && !(e.t == DOC && get(e.v, b"field").is_some()) {
            return Ok(Ex::Named(n, vec![("field", parse(e)?)]));
        }
        return Ok(Ex::Named(n, named(op, e, names)?));
    }
    Ok(match op {
        "$literal" | "$const" => Ex::Const(V::new(e.t, e.v)),
        "$and" => Ex::And(args(op, e, 0, 999)?),
        "$or" => Ex::Or(args(op, e, 0, 999)?),
        "$ifNull" => Ex::IfNull(args(op, e, 2, 999)?),
        "$cond" => {
            let v = if e.t == DOC {
                if let Some(x) = iter(e.v).find(|x| !matches!(x.key, b"if" | b"then" | b"else")) {
                    return err(17083, format!("Unrecognized parameter to $cond: {}", String::from_utf8_lossy(x.key)));
                }
                [need(op, e, "if")?, need(op, e, "then")?, need(op, e, "else")?]
            } else {
                args(op, e, 3, 3)?.try_into().unwrap()
            };
            Ex::Cond(Box::new(v))
        }
        "$switch" => {
            let b = if e.t == DOC { get(e.v, b"branches").filter(|b| b.t == ARRAY) } else { None };
            let Some(b) = b else { return err(40060, "$switch expected an array for 'branches'") };
            let br = iter(b.v).map(|x| Ok((need(op, &x, "case")?, need(op, &x, "then")?))).collect::<Res<Vec<_>>>()?;
            let d = get(e.v, b"default").map(|d| parse(&d).map(Box::new)).transpose()?;
            if br.is_empty() {
                return err(40068, "$switch requires at least one branch");
            }
            Ex::Switch(br, d)
        }
        "$let" => {
            let Some(vars) = get(e.v, b"vars").filter(|v| v.t == DOC && e.t == DOC) else { return err(16876, "Missing 'vars' parameter to $let") };
            let v = iter(vars.v).map(|x| Ok((key_str(x.key)?.to_string(), parse(&x)?))).collect::<Res<Vec<_>>>()?;
            Ex::Let(v, Box::new(need(op, e, "in")?))
        }
        "$map" => Ex::Map(Box::new(need(op, e, "input")?), var_name(e, "this")?, Box::new(need(op, e, "in")?)),
        "$filter" => {
            let limit = get(e.v, b"limit").map(|l| parse(&l).map(Box::new)).transpose()?;
            Ex::Filter(Box::new(need(op, e, "input")?), var_name(e, "this")?, Box::new(need(op, e, "cond")?), limit)
        }
        "$reduce" => Ex::Reduce(Box::new([need(op, e, "input")?, need(op, e, "initialValue")?, need(op, e, "in")?])),
        "$sortArray" => match get(e.v, b"sortBy") {
            Some(s) if e.t == DOC => Ex::SortArray(Box::new(need(op, e, "input")?), parse_sort(&s)?),
            _ => return err(2942502, "$sortArray requires 'sortBy' to be specified"),
        },
        "$function" => Ex::Js(Box::new(crate::js_use::Call::function(e)?)),
        "$meta" => return crate::meta::parse(e),
        _ => return err(168, format!("Unrecognized expression '{op}'")),
    })
}

/// Resolves a path the way expressions do: arrays map over their documents.
fn resolve<'a>(e: El<'a>, segs: &[Box<[u8]>]) -> V<'a> {
    let Some((s, rest)) = segs.split_first() else { return V::of(e) };
    match e.t {
        DOC => get(e.v, s).map_or(V::missing(), |x| resolve(x, rest)),
        ARRAY => V::array(iter(e.v).filter_map(|x| {
            let v = resolve(x, segs);
            (v.t != MISSING && !(x.t == ARRAY && is_empty(&v.b))).then_some(v)
        })),
        _ => V::missing(),
    }
}
fn resolve_v<'a>(v: V<'a>, segs: &[Box<[u8]>]) -> V<'a> {
    match v.b {
        _ if segs.is_empty() => v,
        std::borrow::Cow::Borrowed(b) => resolve(El { t: v.t, key: b"", v: b }, segs),
        _ => resolve(v.el(), segs).owned(),
    }
}

fn type_err<T>(op: &str, what: &str, e: &El) -> Res<T> {
    err(TYPE, format!("{op} {what}, not {}", type_name(e.t)))
}
/// Adds two numbers, widening int to long to double to decimal as needed.
pub fn add(a: &El, b: &El) -> V<'static> {
    arith(a, b, i64::checked_add, |x, y| x + y, Dec::add)
}
pub fn subtract(a: &El, b: &El) -> V<'static> {
    arith(a, b, i64::checked_sub, |x, y| x - y, Dec::sub)
}
pub fn multiply(a: &El, b: &El) -> V<'static> {
    arith(a, b, i64::checked_mul, |x, y| x * y, Dec::mul)
}
fn arith(a: &El, b: &El, i: fn(i64, i64) -> Option<i64>, f: fn(f64, f64) -> f64, d: fn(Dec, Dec) -> Dec) -> V<'static> {
    if a.t == DEC || b.t == DEC {
        return V::dec(d(a.as_dec(), b.as_dec()));
    }
    if a.is_int() && b.is_int() {
        let r = i(a.as_i64().unwrap(), b.as_i64().unwrap());
        return match r {
            Some(r) if a.t == I32 && b.t == I32 => V::int(r),
            Some(r) => V::i64(r),
            None => V::f64(f(a.as_f64(), b.as_f64())),
        };
    }
    V::f64(f(a.as_f64(), b.as_f64()))
}
fn fmt_f64(d: f64) -> String {
    if d.is_nan() {
        return "NaN".into();
    }
    if d.is_infinite() {
        return if d > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    let a = d.abs();
    if a != 0.0 && !(1e-4..1e16).contains(&a) {
        let s = format!("{d:e}");
        let (m, e) = s.split_once('e').unwrap();
        return if let Some(e) = e.strip_prefix('-') { format!("{m}e-{e:0>2}") } else { format!("{m}e+{e:0>2}") };
    }
    format!("{d}")
}
/// Decimal128 as text, exactly.
pub fn dec_string(v: &[u8]) -> String {
    let bits = u128::from_le_bytes(v[..16].try_into().unwrap());
    let sign = if bits >> 127 == 1 { "-" } else { "" };
    match (bits >> 122) & 31 {
        31 => return "NaN".into(),
        30 => return format!("{sign}Infinity"),
        _ => {}
    }
    let (exp, coef) = if bits >> 125 & 3 == 3 { ((bits >> 111) as i32 & 0x3FFF, 0) } else { ((bits >> 113) as i32 & 0x3FFF, bits & ((1 << 113) - 1)) };
    let exp = exp - 6176;
    let digits = coef.to_string();
    let adj = exp + digits.len() as i32 - 1;
    if exp > 0 || adj < -6 {
        let (h, t) = digits.split_at(1);
        return format!("{sign}{h}{}{t}E{adj:+}", if t.is_empty() { "" } else { "." });
    }
    if exp == 0 {
        return format!("{sign}{digits}");
    }
    let p = (-exp) as usize;
    let d = format!("{digits:0>w$}", w = p + 1);
    let (a, b) = d.split_at(d.len() - p);
    format!("{sign}{a}.{b}")
}
pub fn to_string(e: &El) -> Option<String> {
    Some(match e.t {
        STR | SYMBOL => String::from_utf8_lossy(e.str_bytes()).into_owned(),
        I32 | I64 => e.as_i64().unwrap().to_string(),
        DOUBLE => fmt_f64(e.as_f64()),
        DEC => dec_string(e.v),
        BOOL => (e.v[0] != 0).to_string(),
        OID => e.v.iter().map(|b| format!("{b:02x}")).collect(),
        DATE => date::format("%Y-%m-%dT%H:%M:%S.%LZ", e.millis(), &Zone::Fixed(0)).ok()?,
        _ => return None,
    })
}
/// Text for messages and explain, close to the shell's. Long values are cut.
pub fn json(e: &El) -> String {
    let mut o = String::new();
    write_json(e, &mut o);
    if o.len() > MAX_TEXT {
        let end = (0..=MAX_TEXT).rev().find(|&i| o.is_char_boundary(i)).unwrap_or(0);
        o.truncate(end);
        o.push_str("...");
    }
    o
}
const MAX_TEXT: usize = 2000;
fn short_f64(d: f64) -> String {
    let s = general(d, 16);
    if s.bytes().all(|b| b.is_ascii_digit() || b == b'-') { s + ".0" } else { s }
}
/// A double as C's "%.*g" writes it.
pub fn general(d: f64, digits: usize) -> String {
    if !d.is_finite() {
        return if d.is_nan() {
            "nan"
        } else if d > 0.0 {
            "inf"
        } else {
            "-inf"
        }
        .into();
    }
    let s = format!("{d:.*e}", digits - 1);
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    let trim = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if !(-4..digits as i32).contains(&e) {
        return format!("{}e{}{:02}", trim(m), if e < 0 { '-' } else { '+' }, e.abs());
    }
    let s = format!("{d:.*}", (digits as i32 - 1 - e) as usize);
    trim(&s)
}
fn write_json(e: &El, o: &mut String) {
    let head = |p: &[u8]| String::from_utf8_lossy(&p[..p.len().min(MAX_TEXT)]).into_owned();
    let list = |open: &str, close: &str, names: bool, o: &mut String| {
        o.push_str(open);
        for (i, x) in iter(e.v).enumerate() {
            if o.len() > MAX_TEXT {
                break;
            }
            o.push_str(if i > 0 { ", " } else { " " });
            if names {
                o.push_str(&head(x.key));
                o.push_str(": ");
            }
            write_json(&x, o);
        }
        o.push_str(if is_empty(e.v) { "" } else { " " });
        o.push_str(close);
    };
    // like BSONElement::toString, which shortens long values
    let cut = |p: &[u8], max: usize, n: usize| {
        if p.len() <= max {
            return head(p);
        }
        let n = (0..=n).rev().find(|&i| p[i] & 0xC0 != 0x80).unwrap_or(0);
        head(&p[..n]) + "..."
    };
    let s = match e.t {
        STR => format!("\"{}\"", cut(e.str_bytes(), 159, 150)),
        DOC => return list("{", "}", true, o),
        ARRAY => return list("[", "]", false, o),
        OID => format!("ObjectId('{}')", to_string(e).unwrap()),
        DATE => format!("new Date({})", e.millis()),
        DOUBLE => short_f64(e.as_f64()),
        NULL | MISSING => "null".into(),
        REGEX => {
            let i = nul(e.v).unwrap_or(0);
            format!("/{}/{}", head(&e.v[..i]), head(&e.v[i + 1..e.v.len() - 1]))
        }
        BIN if e.v[4] == 4 && e.v.len() == 21 => {
            let h: String = e.v[5..].iter().map(|b| format!("{b:02x}")).collect();
            format!("UUID(\"{}-{}-{}-{}-{}\")", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
        }
        BIN => {
            let (n, dots) = if e.v.len() > 5 + 80 { (70, "...") } else { (80, "") };
            format!("BinData({}, {}{dots})", e.v[4], e.v[5..].iter().take(n).map(|b| format!("{b:02X}")).collect::<String>())
        }
        CODE => cut(e.str_bytes(), 79, 70),
        TS => format!("Timestamp({}, {})", rd64(e.v) >> 32, rd64(e.v) as u32),
        CODEWS => {
            let n = 8 + rd32(&e.v[4..]) as usize;
            o.push_str("CodeWScope( ");
            o.push_str(&head(&e.v[8..n - 1]));
            o.push_str(", ");
            write_json(&El { t: DOC, key: b"", v: &e.v[n..] }, o);
            " )".into()
        }
        MINKEY => "MinKey".into(),
        MAXKEY => "MaxKey".into(),
        _ => to_string(e).unwrap_or_else(|| type_name(e.t).into()),
    };
    o.push_str(&s);
}
fn trunc_i64(d: f64) -> Option<i64> {
    (d.is_finite() && (-9223372036854775808.0..9223372036854775808.0).contains(&d)).then_some(d as i64)
}
/// The whole part of a number.
fn cut_i64(e: &El) -> Option<i64> {
    match e.t {
        I32 | I64 => e.as_i64(),
        DEC => e.as_dec().to_i64().map(|x| x.0),
        _ => trunc_i64(e.as_f64()),
    }
}
/// A number of milliseconds, rounded; as far as it goes when there are too many.
fn whole(e: &El) -> i64 {
    match e.t {
        I32 | I64 => e.as_i64().unwrap(),
        DEC => e.as_dec().round(0, Round::Even).to_i64().map_or(e.as_f64() as i64, |x| x.0),
        _ => e.as_f64().round() as i64,
    }
}
pub fn convert(e: &El, to: u8) -> Res<V<'static>> {
    let fail = || err(241, format!("Unsupported conversion from {} to {} in $convert with no onError value", type_name(e.t), type_name(to)));
    let parse_fail = || err(241, format!("Failed to parse number '{}' in $convert with no onError value", e.as_str().unwrap_or("")));
    let over = || err(241, "Conversion would overflow target type in $convert with no onError value");
    if e.t == to {
        return Ok(V::new(e.t, e.v));
    }
    Ok(match to {
        STR => match to_string(e) {
            Some(s) => V::str(&s),
            None => return fail(),
        },
        BOOL => V::bool(if e.is_num() || e.t == BOOL { truthy(e) } else { true }),
        I32 | I64 => {
            let i = match e.t {
                I32 | I64 => e.as_i64().unwrap(),
                DOUBLE | DEC => match cut_i64(e) {
                    Some(i) => i,
                    None => return over(),
                },
                BOOL => e.v[0] as i64,
                DATE if to == I64 => e.millis(),
                STR => match e.as_str().and_then(|s| s.parse::<i64>().ok()) {
                    Some(i) => i,
                    None => return parse_fail(),
                },
                _ => return fail(),
            };
            if to == I64 {
                V::i64(i)
            } else {
                match i32::try_from(i) {
                    Ok(i) => V::i32(i),
                    Err(_) => return over(),
                }
            }
        }
        DOUBLE => match e.t {
            STR => match e.as_str().filter(|s| !s.is_empty() && !s.contains(char::is_whitespace)).and_then(|s| s.parse::<f64>().ok()) {
                Some(d) => V::f64(d),
                None => return parse_fail(),
            },
            BOOL => V::f64(e.v[0] as f64),
            DATE => V::f64(e.millis() as f64),
            DEC => {
                let (d, x) = (e.as_dec(), e.as_f64());
                if matches!(d, Dec::Num { .. }) && (x.is_infinite() || x == 0.0 && !d.is_zero()) {
                    return over();
                }
                V::f64(x)
            }
            _ if e.is_num() => V::f64(e.as_f64()),
            _ => return fail(),
        },
        DEC => {
            V::dec(match e.t {
                STR => match e.as_str().and_then(Dec::parse) {
                    Some(d) => d,
                    None => return parse_fail(),
                },
                I32 | I64 | DOUBLE => e.as_dec(),
                BOOL => Dec::int(e.v[0] as i64),
                DATE => Dec::int(e.millis()),
                _ => return fail(),
            })
        }
        DATE => match e.t {
            I64 | DOUBLE | DEC => match cut_i64(e) {
                Some(i) => V::date(i),
                None => return over(),
            },
            STR => match e.as_str().and_then(|s| date::read(s, None, &Zone::Fixed(0))) {
                Some(d) => V::date(d),
                None => return err(241, format!("Error parsing date string '{}'", e.as_str().unwrap_or(""))),
            },
            OID => V::date(u32::from_be_bytes(e.v[..4].try_into().unwrap()) as i64 * 1000),
            TS => V::date((rd64(e.v) >> 32) as i64 * 1000),
            _ => return fail(),
        },
        OID => {
            let s = e.as_str().unwrap_or("");
            if e.t != STR {
                return fail();
            }
            let b: Option<Vec<u8>> = (s.len() == 24 && s.is_ascii()).then(|| (0..12).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect()).flatten();
            match b {
                Some(b) => V::own(OID, b),
                None => return err(241, format!("Failed to parse objectId '{s}' in $convert with no onError value: Invalid string length for parsing to OID, expected 24 but found {}", s.len())),
            }
        }
        _ => return fail(),
    })
}
fn as_date(e: &El) -> Option<i64> {
    match e.t {
        DATE => Some(e.millis()),
        OID => Some(u32::from_be_bytes(e.v[..4].try_into().unwrap()) as i64 * 1000),
        TS => Some((rd64(e.v) >> 32) as i64 * 1000),
        _ => None,
    }
}
/// The values themselves, or the items when there is a single array argument.
fn flat<'x>(a: &'x [V]) -> Vec<El<'x>> {
    if a.len() == 1 && a[0].t == ARRAY { iter(&a[0].b).collect() } else { a.iter().map(V::el).collect() }
}
fn sum<'x>(it: impl Iterator<Item = El<'x>>) -> V<'static> {
    let (dec, rest): (Vec<El>, Vec<El>) = it.filter(|e| e.is_num()).partition(|e| e.t == DEC);
    let s = rest.iter().fold(V::i32(0), |s, e| add(&s.el(), e));
    if dec.is_empty() {
        return s;
    }
    let s = if s.t == DOUBLE { Dec::from_f64_full(s.el().as_f64()) } else { s.el().as_dec() };
    V::dec(dec.iter().fold(s, |s, e| s.add(e.as_dec())))
}
pub fn std_dev(v: &[f64], sample: bool) -> Option<f64> {
    let n = v.len() as f64;
    if v.is_empty() || sample && v.len() < 2 {
        return None;
    }
    let m = v.iter().sum::<f64>() / n;
    Some((v.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / if sample { n - 1.0 } else { n }).sqrt())
}
fn sorted_set<'x>(v: &'x V) -> Vec<El<'x>> {
    let mut s: Vec<El> = iter(&v.b).collect();
    s.sort_by(|a, b| a.cmp(b));
    s.dedup_by(|a, b| a.same(b));
    s
}
fn own(e: El) -> V {
    V::of(e)
}
/// Orders whole values by a sort spec.
pub fn cmp_spec(a: &El, b: &El, spec: &SortSpec) -> Ordering {
    for (p, desc) in spec {
        let o = if p.segs.is_empty() {
            a.cmp(b)
        } else {
            let null = |v: V<'static>| if v.t == MISSING { V::null() } else { v };
            null(resolve(*a, &p.segs).owned()).el().cmp(&null(resolve(*b, &p.segs).owned()).el())
        };
        if o != Ordering::Equal {
            return if *desc { o.reverse() } else { o };
        }
    }
    Ordering::Equal
}
fn round(e: &El, places: i64, truncate: bool) -> V<'static> {
    if e.is_int() {
        let i = e.as_i64().unwrap();
        if places >= 0 {
            return V::new(e.t, e.v);
        }
        let p = 10i64.checked_pow(-places as u32).unwrap_or(i64::MAX);
        let mut q = i / p;
        let r = (i % p).abs();
        if !truncate && (r * 2 > p || r * 2 == p && q % 2 != 0) {
            q += i.signum();
        }
        return if e.t == I32 { V::int(q * p) } else { V::i64(q * p) };
    }
    if e.t == DEC {
        return V::dec(e.as_dec().round(places as i32, if truncate { Round::Zero } else { Round::Even }));
    }
    let d = e.as_f64();
    if places == 0 {
        return V::f64(if truncate { d.trunc() } else { d.round_ties_even() });
    }
    if places > 0 {
        if truncate {
            let s = format!("{d:.*}", places as usize + 17);
            let cut = s.find('.').map_or(s.len(), |i| (i + 1 + places as usize).min(s.len()));
            return V::f64(s[..cut].parse().unwrap_or(d));
        }
        return V::f64(format!("{d:.*}", places as usize).parse().unwrap_or(d));
    }
    let p = 10f64.powi(-places as i32);
    V::f64(if truncate { (d / p).trunc() } else { (d / p).round_ties_even() } * p)
}
fn index_arg(op: &str, a: &[V], i: usize, default: usize) -> Res<usize> {
    match a.get(i).map(V::el) {
        None => Ok(default),
        Some(e) => match e.as_i64() {
            Some(n) if n >= 0 => Ok(n as usize),
            _ => err(40096, format!("{op} requires an integral non-negative index")),
        },
    }
}

const EMPTY_ARRAY: V<'static> = V { t: ARRAY, b: std::borrow::Cow::Borrowed(EMPTY) };
/// An array of computed values, within the limits on work and size.
fn arr_of<'x>(items: impl IntoIterator<Item = V<'x>>) -> Res<V<'static>> {
    let mut o = Vec::new();
    let at = o.begin();
    for (i, v) in items.into_iter().enumerate() {
        work::spend(4 + v.b.len() / 64)?;
        work::room(o.len() + v.b.len())?;
        o.raw(if v.t == MISSING { NULL } else { v.t }, &idx(i), &v.b);
    }
    o.end(at);
    Ok(V::own(ARRAY, o))
}
/// Evaluates a list, keeping an eye on the size of all of it.
fn eval_all<'a>(v: &'a [Ex], c: &Ctx<'a>) -> Res<Vec<V<'a>>> {
    let mut size = 0;
    let mut o = Vec::with_capacity(v.len());
    for x in v {
        let v = x.eval(c)?;
        if let std::borrow::Cow::Owned(b) = &v.b {
            size += b.len();
            work::room(size)?;
        }
        o.push(v);
    }
    Ok(o)
}

fn call(op: &'static str, a: Vec<V<'_>>) -> Res<V<'static>> {
    // most operators look at all of their arguments
    work::spend(a.iter().map(|x| x.b.len() / 16 + 1).sum())?;
    let e = |i: usize| a[i].el();
    let null0 = || a[0].is_nullish();
    let any_null = || a.iter().any(V::is_nullish);
    // exact for decimals where `d` is given; the others are worked out as doubles
    let num1 = |f: fn(f64) -> f64, d: Option<fn(Dec) -> Dec>| -> Res<V<'static>> {
        if a[0].is_nullish() {
            return Ok(V::null());
        }
        if !a[0].el().is_num() {
            return type_err(op, "only supports numeric types", &a[0].el());
        }
        let x = a[0].el();
        Ok(match d {
            Some(d) if x.t == DEC => V::dec(d(x.as_dec())),
            _ if x.t == DEC => V::dec(Dec::from_f64(f(x.as_f64()))),
            _ => V::f64(f(x.as_f64())),
        })
    };
    let float = |x: f64| if a.iter().any(|x| x.t == DEC) { V::dec(Dec::from_f64(x)) } else { V::f64(x) };
    let arr = |i: usize| -> Res<El<'_>> { if a[i].t == ARRAY { Ok(a[i].el()) } else { err(17124, format!("The argument to {op} must be an array, but was of type: {}", type_name(a[i].t))) } };
    let string = |i: usize| -> Res<&str> { a[i].el().as_str().map_or_else(|| err(34471, format!("{op} requires a string argument, found: {}", type_name(a[i].t))), |s| Ok(unsafe { &*(s as *const str) })) };
    Ok(match op {
        "$eq" => V::bool(e(0).cmp(&e(1)) == Ordering::Equal),
        "$ne" => V::bool(e(0).cmp(&e(1)) != Ordering::Equal),
        "$gt" => V::bool(e(0).cmp(&e(1)) == Ordering::Greater),
        "$gte" => V::bool(e(0).cmp(&e(1)) != Ordering::Less),
        "$lt" => V::bool(e(0).cmp(&e(1)) == Ordering::Less),
        "$lte" => V::bool(e(0).cmp(&e(1)) != Ordering::Greater),
        "$cmp" => V::i32(e(0).cmp(&e(1)) as i32),
        "$not" => V::bool(!truthy(&e(0))),
        "$add" => {
            let mut s = V::i32(0);
            let mut date = None;
            for x in &a {
                let x = x.el();
                if x.is_nullish() {
                    return Ok(V::null());
                }
                if x.t == DATE {
                    if date.replace(x.millis()).is_some() {
                        return err(16612, "only one date allowed in an $add expression");
                    }
                } else if x.is_num() {
                    s = add(&s.el(), &x);
                } else {
                    return type_err("$add", "only supports numeric or date types", &x);
                }
            }
            match date {
                Some(d) => V::date(d.saturating_add(whole(&s.el()))),
                None => s,
            }
        }
        "$subtract" => {
            if any_null() {
                return Ok(V::null());
            }
            let (x, y) = (e(0), e(1));
            match (x.t, y.t) {
                (DATE, DATE) => V::i64(x.millis().wrapping_sub(y.millis())),
                (DATE, _) if y.is_num() => V::date(x.millis().saturating_sub(whole(&y))),
                _ if x.is_num() && y.is_num() => arith(&x, &y, i64::checked_sub, |x, y| x - y, Dec::sub),
                _ => return err(TYPE, format!("can't $subtract {} from {}", type_name(y.t), type_name(x.t))),
            }
        }
        "$multiply" => {
            if any_null() {
                return Ok(V::null());
            }
            if let Some(x) = a.iter().find(|x| !x.el().is_num()) {
                return type_err(op, "only supports numeric types", &x.el());
            }
            a.iter().fold(V::i32(1), |s, x| multiply(&s.el(), &x.el()))
        }
        "$divide" => {
            if any_null() {
                return Ok(V::null());
            }
            if !e(0).is_num() || !e(1).is_num() {
                return err(TYPE, format!("$divide only supports numeric types, not {} and {}", type_name(a[0].t), type_name(a[1].t)));
            }
            if e(1).as_f64() == 0.0 && (e(1).t != DEC || e(1).as_dec().is_zero()) {
                return bad("can't $divide by zero");
            }
            if a.iter().any(|x| x.t == DEC) { V::dec(e(0).as_dec().div(e(1).as_dec())) } else { V::f64(e(0).as_f64() / e(1).as_f64()) }
        }
        "$mod" => {
            if any_null() {
                return Ok(V::null());
            }
            if !e(0).is_num() || !e(1).is_num() {
                return err(TYPE, format!("$mod only supports numeric types, not {} and {}", type_name(a[0].t), type_name(a[1].t)));
            }
            if e(1).as_f64() == 0.0 && (e(1).t != DEC || e(1).as_dec().is_zero()) {
                return if a.iter().any(|x| x.t == DEC) { err(5733415, "can't $mod by zero") } else { bad("can't $mod by zero") };
            }
            arith(&e(0), &e(1), i64::checked_rem, |x, y| x % y, Dec::rem)
        }
        "$abs" if e(0).is_int() => {
            let i = e(0).as_i64().unwrap();
            if i == i64::MIN {
                return err(28680, "can't take $abs of long long min");
            }
            if a[0].t == I32 { V::int(i.abs()) } else { V::i64(i.abs()) }
        }
        "$abs" => num1(f64::abs, Some(Dec::abs))?,
        "$ceil" | "$floor" if e(0).is_int() => a.into_iter().next().unwrap().owned(),
        "$ceil" => num1(f64::ceil, Some(|x| x.round(0, Round::Up)))?,
        "$floor" => num1(f64::floor, Some(|x| x.round(0, Round::Down)))?,
        "$sqrt" => {
            if e(0).is_num() && (e(0).as_f64() < 0.0 || e(0).t == DEC && e(0).as_dec().is_neg()) {
                return err(28714, "$sqrt's argument must be greater than or equal to 0");
            }
            num1(f64::sqrt, Some(Dec::sqrt))?
        }
        "$exp" => num1(f64::exp, None)?,
        "$ln" | "$log10" => {
            if e(0).is_num() && e(0).as_f64() <= 0.0 {
                return err(28766, format!("{op}'s argument must be a positive number"));
            }
            num1(if op == "$ln" { f64::ln } else { f64::log10 }, None)?
        }
        "$log" => {
            if any_null() {
                return Ok(V::null());
            }
            let (x, b) = (e(0).as_f64(), e(1).as_f64());
            if !(x > 0.0 && b > 0.0 && b != 1.0) {
                return err(28758, "$log's arguments must be positive numbers and the base not 1");
            }
            float(x.ln() / b.ln())
        }
        "$pow" => {
            if any_null() {
                return Ok(V::null());
            }
            if !e(0).is_num() || !e(1).is_num() {
                return err(28762, format!("$pow's base must be numeric, not {}", type_name(a[0].t)));
            }
            let (x, y) = (e(0).as_f64(), e(1).as_f64());
            if x == 0.0 && y < 0.0 {
                return err(28764, "$pow cannot take a base of 0 and a negative exponent");
            }
            if e(0).is_int() && e(1).is_int() && y >= 0.0 {
                if let Some(r) = e(0).as_i64().unwrap().checked_pow(y.min(1e6) as u32) {
                    return Ok(if a[0].t == I32 && a[1].t == I32 { V::int(r) } else { V::i64(r) });
                }
            }
            float(x.powf(y))
        }
        "$round" | "$trunc" => {
            if any_null() {
                return Ok(V::null());
            }
            if !e(0).is_num() {
                return type_err(op, "only supports numeric types", &e(0));
            }
            let p = match a.get(1).map(|p| p.el().as_i64()) {
                None => 0,
                Some(Some(p @ -20..=100)) => p,
                _ => return err(51083, format!("cannot apply {op} with precision value outside [-20, 100]")),
            };
            round(&e(0), p, op == "$trunc")
        }
        "$min" | "$max" => {
            let v = flat(&a);
            let it = v.into_iter().filter(|x| !x.is_nullish());
            let r = if op == "$min" { it.reduce(|x, y| if y.cmp(&x).is_lt() { y } else { x }) } else { it.reduce(|x, y| if y.cmp(&x).is_gt() { y } else { x }) };
            r.map_or(V::null(), |r| own(r).owned())
        }
        "$sum" => sum(flat(&a).into_iter()),
        "$avg" => {
            let v = flat(&a);
            if v.iter().any(|x| x.t == DEC) {
                let n = v.iter().filter(|x| x.is_num()).count();
                return Ok(V::dec(sum(v.into_iter()).el().as_dec().div(Dec::int(n as i64))));
            }
            let v: Vec<f64> = v.iter().filter(|x| x.is_num()).map(El::as_f64).collect();
            if v.is_empty() { V::null() } else { V::f64(v.iter().sum::<f64>() / v.len() as f64) }
        }
        "$stdDevPop" | "$stdDevSamp" => {
            let v: Vec<f64> = flat(&a).iter().filter(|x| x.is_num()).map(El::as_f64).collect();
            std_dev(&v, op == "$stdDevSamp").map_or(V::null(), V::f64)
        }
        "$concat" => {
            let mut s = Vec::new();
            for x in &a {
                if x.is_nullish() {
                    return Ok(V::null());
                }
                if x.t != STR {
                    return err(16702, format!("$concat only supports strings, not {}", type_name(x.t)));
                }
                work::room(s.len() + x.b.len())?;
                work::spend(x.b.len() / 64)?;
                s.extend_from_slice(x.el().str_bytes());
            }
            V::str_bytes(&s)
        }
        "$toLower" | "$toUpper" => {
            let s = if null0() { String::new() } else { to_string(&e(0)).map_or_else(|| err(16007, format!("can't convert from BSON type {} to String", type_name(a[0].t))), Ok)? };
            V::str(&if op == "$toLower" { s.to_ascii_lowercase() } else { s.to_ascii_uppercase() })
        }
        "$strcasecmp" => {
            let s = |i: usize| to_string(&e(i)).unwrap_or_default().to_ascii_uppercase();
            V::i32(s(0).cmp(&s(1)) as i32)
        }
        "$substr" | "$substrBytes" | "$substrCP" => {
            let s = if null0() { String::new() } else { to_string(&e(0)).unwrap_or_default() };
            let (Some(st), Some(n)) = (e(1).as_i64(), e(2).as_i64()) else {
                return err(34450, format!("{op}: starting index and length must be integers"));
            };
            if op == "$substrCP" {
                if st < 0 || n < 0 {
                    return err(34455, "$substrCP: indexes must be non-negative");
                }
                V::str(&s.chars().skip(st as usize).take(n as usize).collect::<String>())
            } else {
                if st < 0 {
                    return err(50752, format!("{op}: starting index must be non-negative (got: {st})"));
                }
                let st = (st as usize).min(s.len());
                let end = if n < 0 { s.len() } else { (st + n as usize).min(s.len()) };
                match s.get(st..end) {
                    Some(x) => V::str(x),
                    None => return err(28656, format!("{op}: Invalid range, starting index is in the middle of a UTF-8 character.")),
                }
            }
        }
        "$strLenCP" => V::i32(string(0)?.chars().count() as i32),
        "$strLenBytes" => V::i32(string(0)?.len() as i32),
        "$split" => {
            if any_null() {
                return Ok(V::null());
            }
            let (s, by) = (string(0)?, string(1)?);
            if by.is_empty() {
                return err(40087, "$split requires a non-empty separator");
            }
            arr_of(s.split(by).map(V::str))?
        }
        "$indexOfCP" | "$indexOfBytes" => {
            if null0() {
                return Ok(V::null());
            }
            let (s, t) = (string(0)?, string(1)?);
            let cp = op == "$indexOfCP";
            let len = if cp { s.chars().count() } else { s.len() };
            let (from, to) = (index_arg(op, &a, 2, 0)?, index_arg(op, &a, 3, usize::MAX)?.min(len));
            if from > to {
                return Ok(V::i32(-1));
            }
            let byte = |i: usize| if cp { s.char_indices().nth(i).map_or(s.len(), |x| x.0) } else { i };
            let (b0, b1) = (byte(from), byte(to));
            match s.get(b0..b1).and_then(|x| x.find(t)) {
                Some(p) => V::i32(if cp { s[..b0 + p].chars().count() } else { b0 + p } as i32),
                None => V::i32(-1),
            }
        }
        "$toString" | "$toInt" | "$toLong" | "$toDouble" | "$toBool" | "$toDate" | "$toObjectId" | "$toDecimal" => {
            if null0() {
                return Ok(V::null());
            }
            convert(
                &e(0),
                match op {
                    "$toString" => STR,
                    "$toInt" => I32,
                    "$toLong" => I64,
                    "$toDouble" => DOUBLE,
                    "$toBool" => BOOL,
                    "$toDate" => DATE,
                    "$toObjectId" => OID,
                    _ => DEC,
                },
            )?
        }
        "$type" => V::str(type_name(a[0].t)),
        "$isNumber" => V::bool(e(0).is_num()),
        "$isArray" => V::bool(a[0].t == ARRAY),
        "$size" => V::i32(iter(arr(0)?.v).count() as i32),
        "$arrayElemAt" => {
            if any_null() {
                return Ok(V::null());
            }
            let v: Vec<El> = arr(0)?.items().collect();
            let Some(i) = e(1).as_i64() else { return err(28690, "$arrayElemAt's second argument must be a numeric value representable as a 32-bit integer") };
            let i = if i < 0 { i + v.len() as i64 } else { i };
            usize::try_from(i).ok().and_then(|i| v.get(i)).map_or(V::missing(), |x| own(*x).owned())
        }
        "$first" | "$last" => {
            if null0() {
                return Ok(V::null());
            }
            let mut it = arr(0)?.items();
            if op == "$first" { it.next() } else { it.last() }.map_or(V::missing(), |x| own(x).owned())
        }
        "$slice" => {
            if any_null() {
                return Ok(V::null());
            }
            let v: Vec<El> = arr(0)?.items().collect();
            let ints: Option<Vec<i64>> = a[1..].iter().map(|x| x.el().as_i64()).collect();
            let Some(n) = ints else { return err(28725, "Second argument to $slice must be a numeric value representable as a 32-bit integer") };
            let len = v.len() as i64;
            let (st, cnt) = if n.len() == 1 {
                if n[0] < 0 { ((len + n[0]).max(0), len) } else { (0, n[0]) }
            } else {
                if n[1] <= 0 {
                    return err(28729, format!("Third argument to $slice must be positive: {}", n[1]));
                }
                (if n[0] < 0 { (len + n[0]).max(0) } else { n[0].min(len) }, n[1])
            };
            arr_of(v.into_iter().skip(st as usize).take(cnt as usize).map(own))?
        }
        "$concatArrays" => {
            if any_null() {
                return Ok(V::null());
            }
            for i in 0..a.len() {
                if a[i].t != ARRAY {
                    return err(28664, format!("$concatArrays only supports arrays, not {}", type_name(a[i].t)));
                }
            }
            arr_of(a.iter().flat_map(|x| iter(&x.b)).map(own))?
        }
        "$in" => {
            if a[1].t != ARRAY {
                return err(40081, format!("$in requires an array as a second argument, found: {}", type_name(a[1].t)));
            }
            V::bool(iter(&a[1].b).any(|x| x.cmp(&e(0)) == Ordering::Equal))
        }
        "$range" => {
            let v: Option<Vec<i64>> = a.iter().map(|x| x.el().as_i64()).collect();
            let Some(v) = v else { return err(34443, "$range requires numeric arguments") };
            let step = v.get(2).copied().unwrap_or(1);
            if step == 0 {
                return err(34449, "$range requires a non-zero step value");
            }
            let n = ((v[1] - v[0]) as f64 / step as f64).ceil().max(0.0);
            if n > 1e6 {
                return err(292, "$range would produce too large an array");
            }
            arr_of((0..n as i64).map(|i| V::int(v[0] + i * step)))?
        }
        "$reverseArray" => {
            if null0() {
                return Ok(V::null());
            }
            let v: Vec<El> = arr(0)?.items().collect();
            arr_of(v.into_iter().rev().map(own))?
        }
        "$indexOfArray" => {
            if null0() {
                return Ok(V::null());
            }
            let (from, to) = (index_arg(op, &a, 2, 0)?, index_arg(op, &a, 3, usize::MAX)?);
            let hit = arr(0)?.items().enumerate().find(|(i, x)| *i >= from && *i < to && x.cmp(&e(1)) == Ordering::Equal);
            V::i32(hit.map_or(-1, |x| x.0 as i32))
        }
        "$objectToArray" => {
            if null0() {
                return Ok(V::null());
            }
            if a[0].t != DOC {
                return err(40390, format!("$objectToArray requires a document input, found: {}", type_name(a[0].t)));
            }
            arr_of(iter(&a[0].b).map(|x| {
                let mut o = Vec::new();
                let d = o.begin();
                o.raw(STR, b"k", &V::str_bytes(x.key).b);
                o.raw(x.t, b"v", x.v);
                o.end(d);
                V::own(DOC, o)
            }))?
        }
        "$arrayToObject" => {
            if null0() {
                return Ok(V::null());
            }
            let mut m: Vec<(&[u8], El)> = vec![];
            let mut at: std::collections::HashMap<&[u8], usize> = Default::default();
            for x in arr(0)?.items() {
                let kv = if x.t == ARRAY {
                    let p: Vec<El> = iter(x.v).collect();
                    (p.len() == 2).then(|| (p[0], p[1]))
                } else if x.t == DOC && iter(x.v).count() == 2 {
                    get(x.v, b"k").zip(get(x.v, b"v"))
                } else {
                    None
                };
                let Some((k, v)) = kv.filter(|kv| kv.0.t == STR) else {
                    return err(40392, "$arrayToObject requires an array of key-value pairs, with keys of type string");
                };
                let k = k.str_bytes();
                if k.contains(&0) {
                    return err(4940400, "Key field cannot contain an embedded null byte");
                }
                match at.entry(k) {
                    std::collections::hash_map::Entry::Occupied(i) => m[*i.get()].1 = v,
                    std::collections::hash_map::Entry::Vacant(e) => {
                        e.insert(m.len());
                        m.push((k, v));
                    }
                }
            }
            let mut o = Vec::new();
            let d = o.begin();
            m.iter().for_each(|(k, v)| o.raw(v.t, k, v.v));
            o.end(d);
            V::own(DOC, o)
        }
        "$mergeObjects" => {
            let mut o = EMPTY.to_vec();
            for x in flat(&a) {
                if x.is_nullish() {
                    continue;
                }
                if x.t != DOC {
                    return err(40400, format!("$mergeObjects requires object inputs, but input {} is of type {}", json(&x), type_name(x.t)));
                }
                work::room(o.len() + x.v.len())?;
                work::spend((o.len() + x.v.len()) / 16)?;
                o = merge(&o, x.v);
            }
            V::own(DOC, o)
        }
        "$setUnion" | "$setIntersection" | "$setDifference" | "$setEquals" | "$setIsSubset" => {
            if any_null() && !matches!(op, "$setEquals" | "$setIsSubset") {
                return Ok(V::null());
            }
            for x in &a {
                if x.t != ARRAY {
                    return err(17043, format!("All operands of {op} must be arrays. One argument is of type: {}", type_name(x.t)));
                }
            }
            work::room(a.iter().map(|x| x.b.len()).sum())?;
            let sets: Vec<Vec<El>> = a.iter().map(sorted_set).collect();
            let has = |s: &[El], x: &El| s.binary_search_by(|y| y.cmp(x)).is_ok();
            match op {
                "$setUnion" => {
                    let mut v: Vec<El> = sets.into_iter().flatten().collect();
                    v.sort_by(|x, y| x.cmp(y));
                    v.dedup_by(|x, y| x.same(y));
                    arr_of(v.into_iter().map(own))?
                }
                "$setIntersection" => match sets.split_last() {
                    None => EMPTY_ARRAY,
                    Some((f, r)) => arr_of(f.iter().filter(|x| r.iter().all(|s| has(s, x))).map(|x| own(*x)))?,
                },
                "$setDifference" => {
                    // in the order of the first array, each value once
                    let mut first = vec![true; sets[0].len()];
                    let mut seen: Vec<El> = vec![];
                    for x in iter(&a[0].b) {
                        let at = sets[0].binary_search_by(|y| y.cmp(&x)).unwrap();
                        if std::mem::take(&mut first[at]) && !has(&sets[1], &x) {
                            seen.push(x);
                        }
                    }
                    arr_of(seen.into_iter().map(own))?
                }
                "$setIsSubset" => V::bool(sets[0].iter().all(|x| has(&sets[1], x))),
                _ => V::bool(sets.windows(2).all(|w| w[0].len() == w[1].len() && w[0].iter().zip(&w[1]).all(|(x, y)| x.same(y)))),
            }
        }
        "$anyElementTrue" | "$allElementsTrue" => {
            if a[0].t != ARRAY {
                return err(17041, format!("{op}'s argument must be an array, but is {}", type_name(a[0].t)));
            }
            V::bool(if op == "$anyElementTrue" { iter(&a[0].b).any(|x| truthy(&x)) } else { iter(&a[0].b).all(|x| truthy(&x)) })
        }
        "$binarySize" => match a[0].t {
            BIN => V::i32(rd32(&a[0].b) as i32),
            STR => V::i32(a[0].b.len() as i32 - 5),
            _ if null0() => V::null(),
            t => return err(51276, format!("$binarySize requires a string or BinData argument, found: {}", type_name(t))),
        },
        "$bsonSize" => match a[0].t {
            DOC => V::i32(a[0].b.len() as i32),
            _ if null0() => V::null(),
            t => return err(31393, format!("$bsonSize requires a document input, found: {}", type_name(t))),
        },
        "$rand" => V::f64(random()),
        "$meta" => crate::meta::value(a[0].el().as_str().unwrap_or(""))?,
        "$bitAnd" | "$bitOr" | "$bitXor" | "$bitNot" => {
            if any_null() {
                return Ok(V::null());
            }
            if let Some(x) = a.iter().find(|x| !x.el().is_int()) {
                return type_err(op, "only supports int and long operands", &x.el());
            }
            let long = a.iter().any(|x| x.t == I64);
            let it = a.iter().map(|x| x.el().as_i64().unwrap());
            let r = match op {
                "$bitAnd" => it.fold(-1, |x, y| x & y),
                "$bitOr" => it.fold(0, |x, y| x | y),
                "$bitXor" => it.fold(0, |x, y| x ^ y),
                _ => !e(0).as_i64().unwrap(),
            };
            if long { V::i64(r) } else { V::i32(r as i32) }
        }
        "$tsSecond" | "$tsIncrement" => {
            if a[0].t != TS {
                return if null0() { Ok(V::null()) } else { type_err(op, "requires a timestamp", &e(0)) };
            }
            let t = rd64(&a[0].b);
            V::i64(if op == "$tsSecond" { t >> 32 } else { t & 0xFFFF_FFFF } as i64)
        }
        _ => return err(1, format!("{op} has no implementation")),
    })
}
/// b's fields over a's, keeping a's order.
pub fn merge(a: &[u8], b: &[u8]) -> Vec<u8> {
    use std::collections::HashMap;
    let mut o = Vec::with_capacity(a.len() + b.len());
    let d = o.begin();
    // looking up every field from the start is only fast in small documents
    let table = |d| -> Option<HashMap<&[u8], El>> {
        let big = iter(a).nth(32).is_some() && iter(b).nth(8).is_some();
        big.then(|| {
            let mut m = HashMap::new();
            iter(d).for_each(|x| {
                m.entry(x.key).or_insert(x);
            });
            m
        })
    };
    let (ta, tb) = (table(a), table(b));
    for x in iter(a) {
        let y = tb.as_ref().map_or_else(|| get(b, x.key), |t| t.get(x.key).copied()).unwrap_or(x);
        o.raw(y.t, x.key, y.v);
    }
    for y in iter(b) {
        if ta.as_ref().map_or_else(|| get(a, y.key).is_none(), |t| !t.contains_key(y.key)) {
            o.el(&y);
        }
    }
    o.end(d);
    o
}

struct Args<'x, 'a>(&'static str, &'x [(&'static str, Ex)], &'x Ctx<'a>);
impl<'x, 'a: 'x> Args<'x, 'a> {
    fn opt(&self, n: &str) -> Res<Option<V<'x>>> {
        self.1.iter().find(|x| x.0 == n).map(|x| x.1.eval(self.2)).transpose()
    }
    fn get(&self, n: &str) -> Res<V<'x>> {
        Ok(self.opt(n)?.unwrap_or(V::missing()))
    }
    fn text(&self, n: &str, default: &str) -> Res<Option<String>> {
        match self.opt(n)? {
            None => Ok(Some(default.into())),
            Some(v) if v.is_nullish() => Ok(None),
            Some(v) => v.el().as_str().map_or_else(|| err(40517, format!("{} requires '{n}' to be a string, found: {}", self.0, type_name(v.t))), |s| Ok(Some(s.into()))),
        }
    }
    fn zone(&self) -> Res<Option<std::sync::Arc<Zone>>> {
        self.text("timezone", "UTC")?.map(|z| Zone::get(&z)).transpose()
    }
    fn int(&self, n: &str, default: i64) -> Res<Option<i64>> {
        match self.opt(n)? {
            None => Ok(Some(default)),
            Some(v) if v.is_nullish() => Ok(None),
            Some(v) => v.el().as_i64().map_or_else(|| err(5166400, format!("{} requires '{n}' to be an integer", self.0)), |i| Ok(Some(i))),
        }
    }
    fn date(&self, n: &str) -> Res<Option<i64>> {
        let v = self.get(n)?;
        if v.is_nullish() {
            return Ok(None);
        }
        as_date(&v.el()).map_or_else(|| err(16006, format!("can't convert from BSON type {} to Date", type_name(v.t))), |d| Ok(Some(d)))
    }
}
fn call_named(op: &'static str, args: &[(&'static str, Ex)], c: &Ctx) -> Res<V<'static>> {
    let a = Args(op, args, c);
    const NULL: V<'static> = V::null();
    if DATE_PARTS.contains(&op) {
        let (Some(d), Some(z)) = (a.date("date")?, a.zone()?) else { return Ok(NULL) };
        let p = date::parts(d + z.offset(d));
        return Ok(match op {
            "$isoWeekYear" => V::i64(p.iso_week().0),
            _ => V::i32(match op {
                "$year" => p.y,
                "$month" => p.mo,
                "$dayOfMonth" => p.d,
                "$hour" => p.h,
                "$minute" => p.mi,
                "$second" => p.s,
                "$millisecond" => p.ms,
                "$dayOfWeek" => p.wd + 1,
                "$dayOfYear" => p.yd,
                "$week" => p.week(),
                "$isoWeek" => p.iso_week().1,
                _ => (p.wd + 6) % 7 + 1,
            } as i32),
        });
    }
    Ok(match op {
        "$dateToString" => {
            let Some(d) = a.date("date")? else { return Ok(a.opt("onNull")?.unwrap_or(NULL).owned()) };
            let Some(z) = a.zone()? else { return Ok(NULL) };
            let default = if matches!(*z, Zone::Fixed(0)) { "%Y-%m-%dT%H:%M:%S.%LZ" } else { "%Y-%m-%dT%H:%M:%S.%L" };
            let Some(f) = a.text("format", default)? else { return Ok(NULL) };
            V::str(&date::format(&f, d, &z)?)
        }
        "$dateFromString" => {
            let v = a.get("dateString")?;
            if v.is_nullish() {
                return Ok(a.opt("onNull")?.unwrap_or(NULL).owned());
            }
            let Some(z) = a.zone()? else { return Ok(NULL) };
            let f = a.text("format", "")?.filter(|f| !f.is_empty());
            match v.el().as_str().and_then(|s| date::read(s, f.as_deref(), &z)) {
                Some(d) => V::date(d),
                None => match a.opt("onError")? {
                    Some(v) => v.owned(),
                    None => return err(241, format!("Error parsing date string {}", json(&v.el()))),
                },
            }
        }
        "$dateTrunc" => {
            let (Some(d), Some(u), Some(z), Some(b), Some(w)) = (a.date("date")?, a.text("unit", "")?, a.zone()?, a.int("binSize", 1)?, a.text("startOfWeek", "sunday")?) else { return Ok(NULL) };
            if b <= 0 {
                return err(5439018, "$dateTrunc requires 'binSize' to be greater than 0");
            }
            V::date(date::trunc(d, &u, b, &z, &w)?)
        }
        "$dateAdd" | "$dateSubtract" => {
            let (Some(d), Some(u), Some(z), Some(n)) = (a.date("startDate")?, a.text("unit", "")?, a.zone()?, a.int("amount", 0)?) else { return Ok(NULL) };
            V::date(date::add(d, &u, if op == "$dateAdd" { n } else { n.saturating_neg() }, &z)?)
        }
        "$dateDiff" => {
            let (Some(x), Some(y), Some(u), Some(z), Some(w)) = (a.date("startDate")?, a.date("endDate")?, a.text("unit", "")?, a.zone()?, a.text("startOfWeek", "sunday")?) else { return Ok(NULL) };
            V::i64(date::diff(x, y, &u, &z, &w)?)
        }
        "$dateToParts" => {
            let (Some(d), Some(z)) = (a.date("date")?, a.zone()?) else { return Ok(NULL) };
            let p = date::parts(d + z.offset(d));
            let mut o = Vec::new();
            let at = o.begin();
            if truthy(&a.get("iso8601")?.el()) {
                o.i32("isoWeekYear", p.iso_week().0 as i32);
                o.i32("isoWeek", p.iso_week().1 as i32);
                o.i32("isoDayOfWeek", ((p.wd + 6) % 7 + 1) as i32);
            } else {
                o.i32("year", p.y as i32);
                o.i32("month", p.mo as i32);
                o.i32("day", p.d as i32);
            }
            for (k, v) in [("hour", p.h), ("minute", p.mi), ("second", p.s), ("millisecond", p.ms)] {
                o.i32(k, v as i32);
            }
            o.end(at);
            V::own(DOC, o)
        }
        "$dateFromParts" => {
            let Some(z) = a.zone()? else { return Ok(NULL) };
            let g = |n, d| a.int(n, d);
            let (Some(h), Some(mi), Some(s), Some(ms)) = (g("hour", 0)?, g("minute", 0)?, g("second", 0)?, g("millisecond", 0)?) else { return Ok(NULL) };
            let day = if a.opt("isoWeekYear")?.is_some() {
                let (Some(y), Some(w), Some(d)) = (g("isoWeekYear", 1970)?, g("isoWeek", 1)?, g("isoDayOfWeek", 1)?) else { return Ok(NULL) };
                let jan4 = date::days(y, 1, 4);
                jan4 - (jan4 + 3).rem_euclid(7) + (w - 1) * 7 + d - 1
            } else {
                let (Some(y), Some(m), Some(d)) = (g("year", 1970)?, g("month", 1)?, g("day", 1)?) else { return Ok(NULL) };
                date::days(y, m, 1) + d - 1
            };
            V::date(z.to_utc(day * date::DAY + h * 3_600_000 + mi * 60_000 + s * 1000 + ms))
        }
        "$regexMatch" | "$regexFind" | "$regexFindAll" => {
            let (input, re) = (a.get("input")?, a.get("regex")?);
            let none = || match op {
                "$regexMatch" => V::bool(false),
                "$regexFind" => NULL,
                _ => EMPTY_ARRAY,
            };
            if input.is_nullish() || re.is_nullish() {
                return Ok(none());
            }
            let Some(s) = input.el().as_str() else { return err(51104, format!("{op} needs 'input' to be of type string")) };
            let mut opts = a.text("options", "")?.unwrap_or_default();
            let pat = if re.t == REGEX {
                let i = nul(&re.b).unwrap();
                opts += std::str::from_utf8(&re.b[i + 1..re.b.len() - 1]).unwrap_or("");
                String::from_utf8_lossy(&re.b[..i]).into_owned()
            } else {
                re.el().as_str().map_or_else(|| err(51105, format!("{op} needs 'regex' to be of type string or regex")), |s| Ok(s.to_string()))?
            };
            let r = compiled(&pat, &opts)?;
            if op == "$regexMatch" {
                return Ok(V::bool(r.is_match(s)));
            }
            let mut counted = (0, 0); // bytes, and the characters in them
            let mut doc = |m: &[Option<(usize, usize)>]| -> Res<V<'static>> {
                let (st, en) = m[0].unwrap();
                counted = (st, counted.1 + s[counted.0..st].chars().count());
                let mut o = Vec::new();
                let d = o.begin();
                o.str("match", &s[st..en]);
                o.i32("idx", counted.1 as i32);
                o.raw(ARRAY, b"captures", &arr_of(m[1..].iter().map(|c| c.map_or(V::null(), |(x, y)| V::str(&s[x..y]))))?.b);
                o.end(d);
                Ok(V::own(DOC, o))
            };
            if op == "$regexFind" {
                return r.find(s, 0).map_or(Ok(NULL), |m| doc(&m));
            }
            let (mut v, mut at, mut size) = (vec![], 0, 0);
            while at <= s.len()
                && let Some(m) = r.find(s, at)
            {
                let (st, en) = m[0].unwrap();
                let d = doc(&m)?;
                size += d.b.len();
                work::room(size)?;
                v.push(d);
                at = if en > st { en } else { en + s[en..].chars().next().map_or(1, char::len_utf8) };
            }
            work::check()?;
            arr_of(v)?
        }
        "$trim" | "$ltrim" | "$rtrim" => {
            let v = a.get("input")?;
            let Some(ch) = a.text("chars", " \t\n\r\x0B\x0C\0\u{A0}\u{1680}\u{2000}\u{2001}\u{2002}\u{2003}\u{2004}\u{2005}\u{2006}\u{2007}\u{2008}\u{2009}\u{200A}")? else { return Ok(NULL) };
            if v.is_nullish() {
                return Ok(NULL);
            }
            work::spend(v.b.len() * ch.len() / 64)?;
            let Some(mut s) = v.el().as_str() else { return err(50699, format!("{op} requires its input to be a string, got {}", type_name(v.t))) };
            if op != "$rtrim" {
                s = s.trim_start_matches(|c| ch.contains(c));
            }
            if op != "$ltrim" {
                s = s.trim_end_matches(|c| ch.contains(c));
            }
            V::str(s)
        }
        "$replaceOne" | "$replaceAll" => {
            let v = [a.get("input")?, a.get("find")?, a.get("replacement")?];
            for x in &v {
                if !x.is_nullish() && x.t != STR {
                    return err(51746, format!("{op} requires that its arguments be strings, found: {}", type_name(x.t)));
                }
            }
            if v.iter().any(V::is_nullish) {
                return Ok(NULL);
            }
            let s: Vec<&str> = v.iter().map(|x| x.el().as_str().unwrap_or("")).map(|s| unsafe { &*(s as *const str) }).collect();
            let hits = if s[2].len() <= s[1].len() { 0 } else { s[0].matches(s[1]).count() };
            work::room(s[0].len() + if op == "$replaceOne" { s[2].len() } else { hits.saturating_mul(s[2].len()) })?;
            work::spend(s[0].len() / 16)?;
            V::str(&if op == "$replaceOne" { s[0].replacen(s[1], s[2], 1) } else { s[0].replace(s[1], s[2]) })
        }
        "$convert" => {
            let (v, to) = (a.get("input")?, a.get("to")?);
            if v.is_nullish() {
                return Ok(a.opt("onNull")?.unwrap_or(NULL).owned());
            }
            if to.is_nullish() {
                return Ok(NULL);
            }
            let name = if to.t == DOC { get(&to.b, b"type").map(|t| V::of(t).owned()).unwrap_or(V::missing()) } else { to.owned() };
            let t = match name.el().as_str() {
                Some(s) => type_code(s),
                None => name.el().as_i64().and_then(|i| u8::try_from(if i == -1 { 255 } else { i }).ok()),
            };
            let Some(t) = t else { return bad(format!("Unknown type name: {}", json(&name.el()))) };
            match convert(&v.el(), t) {
                Err(e) => match a.opt("onError")? {
                    Some(v) => v.owned(),
                    None => return Err(e),
                },
                Ok(v) => v,
            }
        }
        "$zip" => {
            let v = a.get("inputs")?;
            let longest = truthy(&a.get("useLongestLength")?.el());
            let defaults = a.get("defaults")?;
            if v.t != ARRAY {
                return if v.is_nullish() { Ok(NULL) } else { err(34461, "inputs must be an array of expressions") };
            }
            let mut cols: Vec<Vec<El>> = vec![];
            for x in iter(&v.b) {
                if x.is_nullish() {
                    return Ok(NULL);
                }
                if x.t != ARRAY {
                    return err(34468, format!("$zip found a non-array expression in input: {}", json(&x)));
                }
                cols.push(iter(x.v).collect());
            }
            let n = cols.iter().map(Vec::len);
            let n = if longest { n.max() } else { n.min() }.unwrap_or(0);
            let df: Vec<El> = defaults.el().items().collect();
            let (mut rows, mut size) = (vec![], 0);
            for i in 0..n {
                let row = arr_of(cols.iter().enumerate().map(|(k, c)| c.get(i).or(df.get(k)).map_or(V::null(), |x| own(*x))))?;
                size += row.b.len();
                work::room(size)?;
                rows.push(row);
            }
            arr_of(rows)?
        }
        "$firstN" | "$lastN" | "$minN" | "$maxN" => {
            let v = a.get("input")?;
            let Some(n) = a.int("n", 0)?.filter(|n| *n > 0) else { return err(5787908, format!("'n' must be greater than 0 for {op}")) };
            if v.t != ARRAY {
                return err(5788200, format!("{op}: input must be an array"));
            }
            let mut x: Vec<El> = iter(&v.b).collect();
            let n = n as usize;
            match op {
                "$firstN" => x.truncate(n),
                "$lastN" => drop(x.drain(..x.len().saturating_sub(n))),
                _ => {
                    x.retain(|e| !e.is_nullish());
                    x.sort_by(|p, q| if op == "$minN" { p.cmp(q) } else { q.cmp(p) });
                    x.truncate(n);
                }
            }
            arr_of(x.into_iter().map(own))?
        }
        "$getField" | "$setField" | "$unsetField" => {
            let f = a.get("field")?;
            let Some(f) = f.el().as_str().map(str::to_string) else { return err(3041704, format!("{op} requires 'field' to evaluate to type String")) };
            let input = match a.opt("input")? {
                Some(i) => i,
                None => V { t: DOC, b: std::borrow::Cow::Borrowed(c.root) },
            };
            if f.contains('\0') && op == "$setField" {
                return err(5654600, format!("{op} requires a field name without NUL bytes"));
            }
            if input.t != DOC {
                return Ok(if op == "$getField" { V::missing() } else { NULL });
            }
            if op == "$getField" {
                return Ok(get(&input.b, f.as_bytes()).map_or(V::missing(), |x| V::of(x).owned()));
            }
            let v = if op == "$setField" { a.get("value")? } else { V::missing() };
            let mut o = Vec::new();
            let d = o.begin();
            let mut done = v.t == MISSING;
            for x in iter(&input.b) {
                if x.key != f.as_bytes() {
                    o.el(&x);
                } else if !done {
                    o.raw(v.t, x.key, &v.b);
                    done = true;
                }
            }
            if !done {
                o.raw(v.t, f.as_bytes(), &v.b);
            }
            o.end(d);
            V::own(DOC, o)
        }
        _ => return err(1, format!("{op} has no implementation")),
    })
}
/// The last few patterns, so that an expression over many documents compiles its pattern once.
fn compiled(pat: &str, opts: &str) -> Res<std::rc::Rc<Regex>> {
    use std::rc::Rc;
    type Kept = (String, String, Rc<Regex>);
    thread_local!(static LAST: std::cell::RefCell<Vec<Kept>> = const { std::cell::RefCell::new(vec![]) });
    LAST.with_borrow_mut(|l| {
        if let Some(x) = l.iter().find(|x| x.0 == pat && x.1 == opts) {
            return Ok(x.2.clone());
        }
        let r = Rc::new(Regex::new(pat, opts).or_else(|m| err(51111, format!("Invalid Regex: {m}")))?);
        if l.len() >= 8 {
            l.remove(0);
        }
        l.push((pat.into(), opts.into(), r.clone()));
        Ok(r)
    })
}

impl Ex {
    pub fn eval<'a>(&'a self, c: &Ctx<'a>) -> Res<V<'a>> {
        Ok(match self {
            Ex::Const(v) => V { t: v.t, b: std::borrow::Cow::Borrowed(&v.b) },
            Ex::Path(None, segs) => match &segs[..] {
                [s] => get(c.root, s).map_or(V::missing(), V::of),
                _ => resolve(El { t: DOC, key: b"", v: c.root }, segs),
            },
            Ex::Path(Some(name), segs) => {
                let mut s = c.vars;
                loop {
                    match s {
                        // borrows from the scope, which outlives this evaluation
                        Some(x) => match x.vars.iter().rev().find(|v| v.0 == name) {
                            Some((_, v)) => break resolve(El { t: v.t, key: b"", v: &v.b }, segs),
                            None => s = x.up,
                        },
                        None => return err(17276, format!("Use of undefined variable: {name}")),
                    }
                }
            }
            Ex::Now => V::date(now()),
            Ex::Obj(f) => {
                let mut o = Vec::new();
                let d = o.begin();
                for (k, x) in f {
                    let v = x.eval(c)?;
                    if v.t != MISSING {
                        work::room(o.len() + v.b.len())?;
                        o.raw(v.t, k, &v.b);
                    }
                }
                o.end(d);
                V::own(DOC, o)
            }
            Ex::Arr(v) => arr_of(eval_all(v, c)?)?,
            Ex::And(v) => {
                for x in v {
                    if !truthy(&x.eval(c)?.el()) {
                        return Ok(V::bool(false));
                    }
                }
                V::bool(true)
            }
            Ex::Or(v) => {
                for x in v {
                    if truthy(&x.eval(c)?.el()) {
                        return Ok(V::bool(true));
                    }
                }
                V::bool(false)
            }
            Ex::Cond(v) => {
                if truthy(&v[0].eval(c)?.el()) {
                    v[1].eval(c)?
                } else {
                    v[2].eval(c)?
                }
            }
            Ex::IfNull(v) => {
                let (last, rest) = v.split_last().unwrap();
                for x in rest {
                    let r = x.eval(c)?;
                    if !r.is_nullish() {
                        return Ok(r);
                    }
                }
                last.eval(c)?
            }
            Ex::Switch(b, d) => {
                for (when, then) in b {
                    if truthy(&when.eval(c)?.el()) {
                        return then.eval(c);
                    }
                }
                match d {
                    Some(d) => d.eval(c)?,
                    None => return err(40066, "$switch could not find a matching branch for an input, and no default was specified."),
                }
            }
            Ex::Let(vars, body) => {
                let vals = vars.iter().map(|(n, x)| Ok((&n[..], x.eval(c)?))).collect::<Res<Vec<_>>>()?;
                body.eval(&c.with(&Scope { vars: &vals, up: c.vars }))?.owned()
            }
            Ex::Map(input, name, body) => {
                let v = input.eval(c)?;
                if v.is_nullish() {
                    return Ok(V::null());
                }
                if v.t != ARRAY {
                    return err(16883, format!("input to $map must be an array not {}", type_name(v.t)));
                }
                let (mut out, mut size) = (vec![], 0);
                for x in iter(&v.b) {
                    work::spend(20)?;
                    let y = body.eval(&c.with(&Scope { vars: &[(name, V::of(x))], up: c.vars }))?.owned();
                    size += y.b.len();
                    work::room(size)?;
                    out.push(y);
                }
                arr_of(out)?
            }
            Ex::Filter(input, name, cond, limit) => {
                let v = input.eval(c)?;
                if v.is_nullish() {
                    return Ok(V::null());
                }
                if v.t != ARRAY {
                    return err(28651, format!("input to $filter must be an array not {}", type_name(v.t)));
                }
                let max = match limit {
                    Some(l) => l.eval(c)?.el().as_i64().unwrap_or(i64::MAX),
                    None => i64::MAX,
                };
                let mut out = vec![];
                for x in iter(&v.b) {
                    if out.len() as i64 >= max {
                        break;
                    }
                    work::spend(20)?;
                    if truthy(&cond.eval(&c.with(&Scope { vars: &[(name, V::of(x))], up: c.vars }))?.el()) {
                        out.push(V::of(x));
                    }
                }
                arr_of(out)?
            }
            Ex::Reduce(p) => {
                let v = p[0].eval(c)?;
                if v.is_nullish() {
                    return Ok(V::null());
                }
                if v.t != ARRAY {
                    return err(40080, format!("$reduce requires that 'input' be an array, found: {}", json(&v.el())));
                }
                let mut acc = p[1].eval(c)?.owned();
                for x in iter(&v.b) {
                    work::spend(20 + acc.b.len() / 64)?;
                    let next = p[2].eval(&c.with(&Scope { vars: &[("value", V::of(acc.el())), ("this", V::of(x))], up: c.vars }))?.owned();
                    if matches!(next.t, DOC | ARRAY) && too_deep(&next.b) {
                        return err(15, "$reduce built a value that is nested too deeply");
                    }
                    acc = next;
                }
                acc
            }
            Ex::SortArray(input, spec) => {
                let v = input.eval(c)?;
                if v.is_nullish() {
                    return Ok(V::null());
                }
                if v.t != ARRAY {
                    return err(2942504, format!("The input argument to $sortArray must be an array, but was of type: {}", type_name(v.t)));
                }
                let mut x: Vec<El> = iter(&v.b).collect();
                x.sort_by(|a, b| cmp_spec(a, b, spec));
                arr_of(x.into_iter().map(own))?
            }
            Ex::Fn(op, a) => {
                // comparisons of borrowed values skip the argument list
                if let [x, y] = &a[..] {
                    let hit = |o: fn(Ordering) -> bool| -> Res<V<'a>> { Ok(V::bool(o(x.eval(c)?.el().cmp(&y.eval(c)?.el())))) };
                    match *op {
                        "$eq" => return hit(Ordering::is_eq),
                        "$gte" => return hit(Ordering::is_ge),
                        "$lt" => return hit(Ordering::is_lt),
                        _ => {}
                    }
                }
                call(op, eval_all(a, c)?)?
            }
            Ex::Named(op, a) => call_named(op, a, c)?,
            Ex::Js(f) => f.eval(c)?,
        })
    }
    /// Evaluates against a document, with variables from outside (a $lookup's let).
    pub fn run(&self, doc: &[u8]) -> Res<V<'static>> {
        Ok(self.eval(&Ctx::new(doc))?.owned())
    }
    /// Runs on a document inside another one, which is $$ROOT.
    pub fn run_within(&self, doc: &[u8], root: &[u8]) -> Res<V<'static>> {
        self.run_with(doc, &[("ROOT", V::of(El { t: DOC, key: b"", v: root }))])
    }
    /// Runs with variables that have these values.
    pub fn run_with(&self, doc: &[u8], vars: &[(&str, V)]) -> Res<V<'static>> {
        let within = Scope { vars, up: None };
        Ok(self.eval(&Ctx { root: doc, vars: Some(&within) })?.owned())
    }
    /// Replaces variables with fixed values, before a sub-pipeline runs.
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        let each = |v: &mut Vec<Ex>| v.iter_mut().for_each(|x| x.bind(vars));
        match self {
            Ex::Path(Some(n), segs) => {
                if let Some((_, v)) = vars.iter().find(|v| v.0 == *n) {
                    *self = Ex::Const(resolve_v(v.clone(), segs));
                }
            }
            Ex::Const(_) | Ex::Path(..) | Ex::Now => {}
            Ex::Obj(f) => f.iter_mut().for_each(|x| x.1.bind(vars)),
            Ex::Arr(v) | Ex::And(v) | Ex::Or(v) | Ex::IfNull(v) | Ex::Fn(_, v) => each(v),
            Ex::Cond(v) | Ex::Reduce(v) => v.iter_mut().for_each(|x| x.bind(vars)),
            Ex::Switch(b, d) => {
                b.iter_mut().for_each(|x| {
                    x.0.bind(vars);
                    x.1.bind(vars);
                });
                if let Some(d) = d {
                    d.bind(vars);
                }
            }
            Ex::Let(v, b) => {
                v.iter_mut().for_each(|x| x.1.bind(vars));
                b.bind(vars);
            }
            Ex::Map(a, _, b) => {
                a.bind(vars);
                b.bind(vars);
            }
            Ex::Filter(a, _, b, l) => {
                a.bind(vars);
                b.bind(vars);
                if let Some(l) = l {
                    l.bind(vars);
                }
            }
            Ex::Named(_, v) => v.iter_mut().for_each(|x| x.1.bind(vars)),
            Ex::SortArray(a, _) => a.bind(vars),
            Ex::Js(f) => f.bind(vars),
        }
    }
    /// Fields of the document this reads; None when it needs the whole document.
    pub fn deps(&self, out: &mut Vec<String>) -> bool {
        match self {
            Ex::Path(None, s) if s.is_empty() => false,
            Ex::Path(None, s) => {
                out.push(s.iter().map(|x| String::from_utf8_lossy(x).into_owned()).collect::<Vec<_>>().join("."));
                true
            }
            Ex::Fn("$meta", _) => false,
            Ex::Const(_) | Ex::Path(..) | Ex::Now => true,
            Ex::Obj(f) => f.iter().all(|x| x.1.deps(out)),
            Ex::Arr(v) | Ex::And(v) | Ex::Or(v) | Ex::IfNull(v) | Ex::Fn(_, v) => v.iter().all(|x| x.deps(out)),
            Ex::Cond(v) | Ex::Reduce(v) => v.iter().all(|x| x.deps(out)),
            Ex::Switch(b, d) => b.iter().all(|x| x.0.deps(out) && x.1.deps(out)) && d.as_ref().is_none_or(|d| d.deps(out)),
            Ex::Let(v, b) => v.iter().all(|x| x.1.deps(out)) && b.deps(out),
            Ex::Map(a, _, b) => a.deps(out) && b.deps(out),
            Ex::Filter(a, _, b, l) => a.deps(out) && b.deps(out) && l.as_ref().is_none_or(|l| l.deps(out)),
            Ex::Named("$getField", _) => false,
            Ex::Named(_, v) => v.iter().all(|x| x.1.deps(out)),
            Ex::SortArray(a, _) => a.deps(out),
            Ex::Js(f) => f.deps(out),
        }
    }
}

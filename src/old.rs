//! Operators that still have to move to the files of their kind.
use crate::bson::*;
use crate::date::{self, Zone};
use crate::dec::{Dec, Round};
use crate::err::*;
use crate::expr::{Ctx, Ex, merge};
use crate::num::{add, arith, multiply};
use crate::ops::{Call, EMPTY_ARRAY, MANY, Op, Wrong, array, fault, list, named};
use crate::regex::Regex;
use crate::show::{json, to_string};
use crate::work;
use std::cmp::Ordering;

pub const OPS: &[Op] = &[
    Op::list("$add", 0, MANY, plain),
    Op::list("$subtract", 2, 2, plain),
    Op::list("$multiply", 0, MANY, plain),
    Op::list("$divide", 2, 2, plain),
    Op::list("$mod", 2, 2, plain),
    Op::list("$abs", 1, 1, plain),
    Op::list("$ceil", 1, 1, plain),
    Op::list("$floor", 1, 1, plain),
    Op::list("$round", 1, 2, plain),
    Op::list("$trunc", 1, 2, plain),
    Op::list("$sqrt", 1, 1, plain),
    Op::list("$pow", 2, 2, plain),
    Op::list("$exp", 1, 1, plain),
    Op::list("$ln", 1, 1, plain),
    Op::list("$log", 2, 2, plain),
    Op::list("$log10", 1, 1, plain),
    Op::list("$min", 0, MANY, plain),
    Op::list("$max", 0, MANY, plain),
    Op::list("$avg", 0, MANY, plain),
    Op::list("$sum", 0, MANY, plain),
    Op::list("$stdDevPop", 0, MANY, plain),
    Op::list("$stdDevSamp", 0, MANY, plain),
    Op::list("$concat", 0, MANY, plain),
    Op::list("$toLower", 1, 1, plain),
    Op::list("$toUpper", 1, 1, plain),
    Op::list("$substr", 3, 3, plain),
    Op::list("$substrBytes", 3, 3, plain),
    Op::list("$substrCP", 3, 3, plain),
    Op::list("$strLenCP", 1, 1, plain),
    Op::list("$strLenBytes", 1, 1, plain),
    Op::list("$split", 2, 2, plain),
    Op::list("$indexOfCP", 2, 4, plain),
    Op::list("$indexOfBytes", 2, 4, plain),
    Op::list("$strcasecmp", 2, 2, plain),
    Op::list("$toString", 1, 1, plain),
    Op::list("$toInt", 1, 1, plain),
    Op::list("$toLong", 1, 1, plain),
    Op::list("$toDouble", 1, 1, plain),
    Op::list("$toBool", 1, 1, plain),
    Op::list("$toDate", 1, 1, plain),
    Op::list("$toObjectId", 1, 1, plain),
    Op::list("$toDecimal", 1, 1, plain),
    Op::list("$type", 1, 1, plain),
    Op::list("$isNumber", 1, 1, plain),
    Op::list("$size", 1, 1, plain),
    Op::list("$arrayElemAt", 2, 2, plain),
    Op::list("$slice", 2, 3, plain),
    Op::list("$concatArrays", 0, MANY, plain),
    Op::list("$in", 2, 2, plain),
    Op::list("$isArray", 1, 1, plain),
    Op::list("$range", 2, 3, plain),
    Op::list("$reverseArray", 1, 1, plain),
    Op::list("$indexOfArray", 2, 4, plain),
    Op::list("$arrayToObject", 1, 1, plain),
    Op::list("$objectToArray", 1, 1, plain),
    Op::list("$first", 1, 1, plain),
    Op::list("$last", 1, 1, plain),
    Op::list("$setUnion", 0, MANY, plain),
    Op::list("$setIntersection", 0, MANY, plain),
    Op::list("$setDifference", 2, 2, plain),
    Op::list("$setEquals", 2, MANY, plain),
    Op::list("$setIsSubset", 2, 2, plain),
    Op::list("$anyElementTrue", 1, 1, plain),
    Op::list("$allElementsTrue", 1, 1, plain),
    Op::list("$mergeObjects", 0, MANY, plain),
    Op::list("$binarySize", 1, 1, plain),
    Op::list("$bsonSize", 1, 1, plain),
    Op::list("$bitAnd", 0, MANY, plain),
    Op::list("$bitOr", 0, MANY, plain),
    Op::list("$bitXor", 0, MANY, plain),
    Op::list("$bitNot", 1, 1, plain),
    Op::list("$tsSecond", 1, 1, plain),
    Op::list("$tsIncrement", 1, 1, plain),
    Op::own("$rand", |o, _| Ok(Ex::Call(Box::new(Call::new(o, vec![])))), plain).impure(),
    Op::lazy("$year", read_part, call_named),
    Op::lazy("$month", read_part, call_named),
    Op::lazy("$dayOfMonth", read_part, call_named),
    Op::lazy("$hour", read_part, call_named),
    Op::lazy("$minute", read_part, call_named),
    Op::lazy("$second", read_part, call_named),
    Op::lazy("$millisecond", read_part, call_named),
    Op::lazy("$dayOfWeek", read_part, call_named),
    Op::lazy("$dayOfYear", read_part, call_named),
    Op::lazy("$week", read_part, call_named),
    Op::lazy("$isoWeek", read_part, call_named),
    Op::lazy("$isoWeekYear", read_part, call_named),
    Op::lazy("$isoDayOfWeek", read_part, call_named),
    Op::lazy("$dateToString", read_named, call_named),
    Op::lazy("$dateFromString", read_named, call_named),
    Op::lazy("$dateTrunc", read_named, call_named),
    Op::lazy("$dateAdd", read_named, call_named),
    Op::lazy("$dateSubtract", read_named, call_named),
    Op::lazy("$dateDiff", read_named, call_named),
    Op::lazy("$dateToParts", read_named, call_named),
    Op::lazy("$dateFromParts", read_named, call_named),
    Op::lazy("$regexMatch", read_named, call_named),
    Op::lazy("$regexFind", read_named, call_named),
    Op::lazy("$regexFindAll", read_named, call_named),
    Op::lazy("$trim", read_named, call_named),
    Op::lazy("$ltrim", read_named, call_named),
    Op::lazy("$rtrim", read_named, call_named),
    Op::lazy("$replaceOne", read_named, call_named),
    Op::lazy("$replaceAll", read_named, call_named),
    Op::lazy("$convert", read_named, call_named),
    Op::lazy("$zip", read_named, call_named),
    Op::lazy("$firstN", read_named, call_named),
    Op::lazy("$lastN", read_named, call_named),
    Op::lazy("$minN", read_named, call_named),
    Op::lazy("$maxN", read_named, call_named),
    Op::lazy("$getField", read_named, call_named),
    Op::lazy("$setField", read_named, call_named),
    Op::lazy("$unsetField", read_named, call_named),
];

fn plain<'a>(c: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    call(c.name(), a)
}
fn wrong(name: &'static str, w: Wrong) -> Err {
    fault(
        PARSE,
        match w {
            Wrong::Shape(_) => format!("{name} only supports an object as its argument"),
            Wrong::Unknown(k) => format!("Unrecognized argument to {name}: {k}"),
            Wrong::Missing(k) => format!("Missing '{k}' parameter to {name}"),
        },
    )
}
fn read_part(op: &'static Op, e: &El) -> Res<Ex> {
    let one = if e.t == ARRAY { iter(e.v).next().unwrap_or(El::MISSING) } else { *e };
    if one.t == DOC && get(one.v, b"date").is_some() {
        return Ok(named(op, &one, PART, wrong)?.fold());
    }
    Ok(Call::new(op, list(op.name, e, 1, 1)?).fold())
}
const PART: &[&str] = &["date", "|", "timezone"];
fn read_named(op: &'static Op, e: &El) -> Res<Ex> {
    if op.name == "$getField" && !(e.t == DOC && get(e.v, b"field").is_some()) {
        return Ok(Ex::Call(Box::new(Call::new(op, vec![crate::expr::parse(e)?, Ex::Path(None, vec![])]))));
    }
    let mut c = named(op, e, names(op.name), wrong)?;
    if op.name == "$getField" && !c.has(1) {
        c = Call::new(op, vec![c.args.swap_remove(0), Ex::Path(None, vec![])]);
    }
    Ok(c.fold())
}
fn names(op: &str) -> &'static [&'static str] {
    NAMED.iter().find(|n| n.0 == op).map_or(PART, |n| n.1)
}
fn position(op: &str, name: &str) -> Option<usize> {
    names(op).iter().filter(|n| **n != "|").position(|n| *n == name)
}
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

fn type_err<T>(op: &str, what: &str, e: &El) -> Res<T> {
    err(TYPE, format!("{op} {what}, not {}", type_name(e.t)))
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
        BOOL => V::bool(if e.is_num() || e.t == BOOL { e.truthy() } else { true }),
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
        DEC => V::dec(match e.t {
            STR => match e.as_str().and_then(Dec::parse) {
                Some(d) => d,
                None => return parse_fail(),
            },
            I32 | I64 | DOUBLE => e.as_dec(),
            BOOL => Dec::int(e.v[0] as i64),
            DATE => Dec::int(e.millis()),
            _ => return fail(),
        }),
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

fn call(op: &'static str, a: &[V]) -> Res<V<'static>> {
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
        "$add" => {
            let mut s = V::i32(0);
            let mut date = None;
            for x in a {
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
        "$ceil" | "$floor" if e(0).is_int() => a[0].clone().owned(),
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
            let v = flat(a);
            let it = v.into_iter().filter(|x| !x.is_nullish());
            let r = if op == "$min" { it.reduce(|x, y| if y.cmp(&x).is_lt() { y } else { x }) } else { it.reduce(|x, y| if y.cmp(&x).is_gt() { y } else { x }) };
            r.map_or(V::null(), |r| own(r).owned())
        }
        "$sum" => sum(flat(a).into_iter()),
        "$avg" => {
            let v = flat(a);
            if v.iter().any(|x| x.t == DEC) {
                let n = v.iter().filter(|x| x.is_num()).count();
                return Ok(V::dec(sum(v.into_iter()).el().as_dec().div(Dec::int(n as i64))));
            }
            let v: Vec<f64> = v.iter().filter(|x| x.is_num()).map(El::as_f64).collect();
            if v.is_empty() { V::null() } else { V::f64(v.iter().sum::<f64>() / v.len() as f64) }
        }
        "$stdDevPop" | "$stdDevSamp" => {
            let v: Vec<f64> = flat(a).iter().filter(|x| x.is_num()).map(El::as_f64).collect();
            std_dev(&v, op == "$stdDevSamp").map_or(V::null(), V::f64)
        }
        "$concat" => {
            let mut s = Vec::new();
            for x in a {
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
            array(s.split(by).map(V::str))?
        }
        "$indexOfCP" | "$indexOfBytes" => {
            if null0() {
                return Ok(V::null());
            }
            let (s, t) = (string(0)?, string(1)?);
            let cp = op == "$indexOfCP";
            let len = if cp { s.chars().count() } else { s.len() };
            let (from, to) = (index_arg(op, a, 2, 0)?, index_arg(op, a, 3, usize::MAX)?.min(len));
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
            array(v.into_iter().skip(st as usize).take(cnt as usize).map(own))?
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
            array(a.iter().flat_map(|x| iter(&x.b)).map(own))?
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
            array((0..n as i64).map(|i| V::int(v[0] + i * step)))?
        }
        "$reverseArray" => {
            if null0() {
                return Ok(V::null());
            }
            let v: Vec<El> = arr(0)?.items().collect();
            array(v.into_iter().rev().map(own))?
        }
        "$indexOfArray" => {
            if null0() {
                return Ok(V::null());
            }
            let (from, to) = (index_arg(op, a, 2, 0)?, index_arg(op, a, 3, usize::MAX)?);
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
            array(iter(&a[0].b).map(|x| {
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
            for x in flat(a) {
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
            for x in a {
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
                    array(v.into_iter().map(own))?
                }
                "$setIntersection" => match sets.split_last() {
                    None => EMPTY_ARRAY,
                    Some((f, r)) => array(f.iter().filter(|x| r.iter().all(|s| has(s, x))).map(|x| own(*x)))?,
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
                    array(seen.into_iter().map(own))?
                }
                "$setIsSubset" => V::bool(sets[0].iter().all(|x| has(&sets[1], x))),
                _ => V::bool(sets.windows(2).all(|w| w[0].len() == w[1].len() && w[0].iter().zip(&w[1]).all(|(x, y)| x.same(y)))),
            }
        }
        "$anyElementTrue" | "$allElementsTrue" => {
            if a[0].t != ARRAY {
                return err(17041, format!("{op}'s argument must be an array, but is {}", type_name(a[0].t)));
            }
            V::bool(if op == "$anyElementTrue" { iter(&a[0].b).any(|x| El::truthy(&x)) } else { iter(&a[0].b).all(|x| El::truthy(&x)) })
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
        "$rand" => V::f64(crate::expr::random()),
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
struct Args<'x, 'a>(&'static str, &'x Call, &'x Ctx<'a>);
impl<'x, 'a: 'x> Args<'x, 'a> {
    fn opt(&self, n: &str) -> Res<Option<V<'x>>> {
        position(self.0, n).filter(|i| self.1.has(*i)).map(|i| self.1.args[i].eval(self.2)).transpose()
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
fn call_named<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let op = f.name();
    let a = Args(op, f, c);
    const NULL: V<'static> = V::null();
    if f.op.name != "$dateToParts" && names(op).len() == PART.len() && names(op) == PART {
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
            if El::truthy(&a.get("iso8601")?.el()) {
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
                o.raw(ARRAY, b"captures", &array(m[1..].iter().map(|c| c.map_or(V::null(), |(x, y)| V::str(&s[x..y]))))?.b);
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
            array(v)?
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
            let longest = El::truthy(&a.get("useLongestLength")?.el());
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
                let row = array(cols.iter().enumerate().map(|(k, c)| c.get(i).or(df.get(k)).map_or(V::null(), |x| own(*x))))?;
                size += row.b.len();
                work::room(size)?;
                rows.push(row);
            }
            array(rows)?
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
            array(x.into_iter().map(own))?
        }
        "$getField" | "$setField" | "$unsetField" => {
            let f = a.get("field")?;
            let Some(f) = f.el().as_str().map(str::to_string) else { return err(3041704, format!("{op} requires 'field' to evaluate to type String")) };
            let input = match a.opt("input")? {
                Some(i) => i,
                None => V::null(),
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

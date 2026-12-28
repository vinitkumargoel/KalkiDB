//! Dates and MongoDB's own types for scripts, with the functions its shell and server share.
use crate::bson::*;
use crate::date;
use crate::expr;
use crate::js::{to_bson, value_of};
use crate::js_lib::*;
use crate::js_num;
use crate::js_parse::Text;
use crate::js_text::{Buf, quote, trimmed};
use crate::js_vm::{Val::*, *};
use crate::zone::Zone;

// ---- dates ----

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAY: f64 = 86_400_000.0;

fn clip(t: f64) -> f64 {
    if t.abs() <= 8.64e15 { t.trunc() + 0.0 } else { f64::NAN }
}
/// A time from its parts: year, month (from 0), day, hours, minutes, seconds, milliseconds. Each may be out of range.
fn time(p: [f64; 7]) -> f64 {
    if p.iter().any(|x| !x.is_finite()) || p[0].abs() > 400_000.0 || p[1].abs() > 5e6 {
        return f64::NAN;
    }
    let p = p.map(f64::trunc);
    let y = p[0] + (p[1] / 12.0).floor();
    let day = date::days(y as i64, p[1].rem_euclid(12.0) as i64 + 1, 1) as f64 + p[2] - 1.0;
    day * DAY + p[3] * 3_600_000.0 + p[4] * 60_000.0 + p[5] * 1000.0 + p[6]
}
fn parts(t: f64) -> [f64; 7] {
    let p = date::Local::new(t as i64, &Zone::Utc);
    let (y, m, d) = date::civil(p.day);
    [y, m - 1, d, p.hour(), p.minute(), p.second(), p.ms as i64].map(|x| x as f64)
}
/// 0 is Sunday.
fn day_of_week(t: f64) -> i64 {
    date::Local::new(t as i64, &Zone::Utc).weekday()
}
fn date_of(js: &mut Js, this: Val, name: &str) -> R<f64> {
    if let Obj(o) = this
        && let Kind::Date(d) = js.o(o).kind
    {
        return Ok(d);
    }
    let s = match this {
        Obj(o) => js.class_name(o),
        v => js.type_of(v),
    };
    js.type_error(format!("Date.prototype.{name} called on incompatible {s}"))
}
fn date(js: &mut Js, t: f64) -> R<Val> {
    let p = js.proto(Class::Date)?;
    Ok(Obj(js.make(Kind::Date(clip(t)), p)?))
}
fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}
fn year(y: f64) -> f64 {
    let y = y.trunc();
    if (0.0..=99.0).contains(&y) { 1900.0 + y } else { y }
}
fn from_parts(js: &mut Js, a: &Args) -> R<f64> {
    let mut p = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (i, x) in p.iter_mut().enumerate().take(a.1) {
        *x = js.to_number(a.at(js, i))?;
    }
    p[0] = year(p[0]);
    Ok(clip(time(p)))
}
pub fn new_date(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    if this != Hole {
        return js.str(&show(now()));
    }
    let t = match a.1 {
        0 => now(),
        1 => match a.at(js, 0) {
            Obj(o) if matches!(js.o(o).kind, Kind::Date(_)) => date_of(js, Obj(o), "getTime")?,
            v => match js.primitive(v, "default")? {
                Str(s) => read(&js.string(s)),
                v => js.to_number(v)?,
            },
        },
        _ => from_parts(js, a)?,
    };
    date(js, t)
}
/// Reads a date: the ISO form, or what people have written since the seventies.
pub fn read(s: &str) -> f64 {
    let s = trimmed(s);
    iso(s).unwrap_or_else(|| loose(s).unwrap_or(f64::NAN))
}
fn iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let num = |from: usize, n: usize| -> Option<f64> { b.get(from..from + n).filter(|d| d.iter().all(u8::is_ascii_digit)).and_then(|d| std::str::from_utf8(d).ok()?.parse().ok()) };
    let (mut y, mut i) = match b.first()? {
        c @ (b'+' | b'-') => (num(1, 6)? * if *c == b'-' { -1.0 } else { 1.0 }, 7),
        _ => (num(0, 4)?, 4),
    };
    y += 0.0;
    let mut p = [y, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (k, top) in [(1, 12.0), (2, 31.0)] {
        if b.get(i) == Some(&b'-') {
            let v = num(i + 1, 2)?;
            if v < 1.0 || v > top {
                return None;
            }
            p[k] = if k == 1 { v - 1.0 } else { v };
            i += 3;
        }
    }
    let mut zone = 0.0;
    if matches!(b.get(i), Some(b'T' | b't' | b' ')) {
        (p[3], p[4]) = (num(i + 1, 2)?, num(i + 4, 2)?);
        if b[i + 3] != b':' {
            return None;
        }
        i += 6;
        if b.get(i) == Some(&b':') {
            p[5] = num(i + 1, 2)?;
            i += 3;
            if matches!(b.get(i), Some(b'.' | b',')) {
                let n = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
                let f: f64 = format!("0.{}", &s[i + 1..i + 1 + n]).parse().ok()?;
                p[6] = (f * 1000.0 + 1e-9).floor();
                i += n + 1;
            }
        }
        if p[3] > 24.0 || p[4] > 59.0 || p[5] > 59.0 || p[3] == 24.0 && p[4] + p[5] + p[6] > 0.0 {
            return None;
        }
        match b.get(i) {
            Some(b'Z' | b'z') => i += 1,
            Some(c @ (b'+' | b'-')) => {
                let h = num(i + 1, 2)?;
                let colon = (b.get(i + 3) == Some(&b':')) as usize;
                let m = num(i + 3 + colon, 2)?;
                zone = (h * 60.0 + m) * 60_000.0 * if *c == b'-' { -1.0 } else { 1.0 };
                i += 5 + colon;
            }
            _ => {}
        }
    }
    (i == b.len()).then(|| clip(time(p) - zone))
}
fn loose(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let (mut nums, mut month, mut t, mut zone, mut pm): (Vec<(f64, usize)>, Option<f64>, Option<[f64; 4]>, f64, Option<bool>) = (vec![], None, None, 0.0, None);
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'(' {
            let mut depth = 0;
            while i < b.len() {
                depth += (b[i] == b'(') as i32 - (b[i] == b')') as i32;
                i += 1;
                if depth == 0 {
                    break;
                }
            }
        } else if c.is_ascii_digit() || matches!(c, b'+' | b'-') && t.is_some() && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            let sign = !c.is_ascii_digit();
            let from = i + sign as usize;
            let mut e = from;
            while b.get(e).is_some_and(u8::is_ascii_digit) {
                e += 1;
            }
            let n: f64 = s[from..e].parse().ok()?;
            if sign {
                // an offset: hours, or hours and minutes
                let (h, m) = if b.get(e) == Some(&b':') {
                    let m: f64 = s.get(e + 1..e + 3)?.parse().ok()?;
                    e += 3;
                    (n, m)
                } else if e - from <= 2 {
                    (n, 0.0)
                } else {
                    ((n / 100.0).floor(), n % 100.0)
                };
                zone = (h * 60.0 + m) * 60_000.0 * if c == b'-' { -1.0 } else { 1.0 };
            } else if b.get(e) == Some(&b':') && t.is_none() {
                let mut v = [n, 0.0, 0.0, 0.0];
                let mut k = 1;
                while k < 3 && b.get(e) == Some(&b':') {
                    let from = e + 1;
                    e = from;
                    while b.get(e).is_some_and(u8::is_ascii_digit) {
                        e += 1;
                    }
                    v[k] = s[from..e].parse().ok()?;
                    k += 1;
                }
                if b.get(e) == Some(&b'.') {
                    let from = e;
                    e += 1;
                    while b.get(e).is_some_and(u8::is_ascii_digit) {
                        e += 1;
                    }
                    v[3] = (s[from..e].parse::<f64>().ok()? * 1000.0).floor();
                }
                t = Some(v);
            } else {
                nums.push((n, e - from));
            }
            i = e;
        } else if c.is_ascii_alphabetic() {
            let mut e = i;
            while b.get(e).is_some_and(u8::is_ascii_alphabetic) {
                e += 1;
            }
            let w = s[i..e].to_ascii_lowercase();
            let is = |list: &[&str]| list.iter().position(|x| w.len() >= 3 && w.starts_with(&x.to_ascii_lowercase()));
            if let Some(m) = is(&MONTHS) {
                month = Some(m as f64);
            } else if w == "am" || w == "pm" {
                pm = Some(w == "pm");
            } else if is(&DAYS).is_none() && !matches!(&w[..], "gmt" | "utc" | "ut" | "z" | "t") {
                let zones = ["est", "edt", "cst", "cdt", "mst", "mdt", "pst", "pdt"];
                zone = [-5.0, -4.0, -6.0, -5.0, -7.0, -6.0, -8.0, -7.0][zones.iter().position(|z| *z == w)?] * 3_600_000.0;
            }
            i = e;
        } else {
            i += 1;
        }
    }
    let n = |i: usize| nums.get(i).copied();
    let (y, m, d) = match (month, nums.len()) {
        (Some(m), 1) => (2001.0, m, n(0)?.0),
        (Some(m), 2) => {
            // the day is what can be one
            let (a, b) = (n(0)?, n(1)?);
            if a.1 > 2 || a.0 > 31.0 { (a.0, m, b.0) } else { (short_year(b), m, a.0) }
        }
        (None, 1) if t.is_none() => {
            let v = n(0)?;
            match v.0 {
                1.0..=12.0 => (2001.0, v.0 - 1.0, 1.0),
                13.0..=31.0 => return None,
                _ => (short_year(v), 0.0, 1.0),
            }
        }
        (None, 3) => {
            let (a, b, c) = (n(0)?, n(1)?, n(2)?);
            if a.1 > 2 { (a.0, b.0 - 1.0, c.0) } else { (short_year(c), a.0 - 1.0, b.0) }
        }
        _ => return None,
    };
    if !(0.0..12.0).contains(&m) || !(1.0..=31.0).contains(&d) {
        return None;
    }
    let mut t = t.unwrap_or([0.0; 4]);
    match pm {
        Some(_) if !(1.0..=12.0).contains(&t[0]) => return None,
        Some(p) => t[0] = t[0] % 12.0 + if p { 12.0 } else { 0.0 },
        None => {}
    }
    if t[0] > 24.0 || t[1] > 59.0 || t[2] > 59.0 {
        return None;
    }
    Some(clip(time([y, m, d, t[0], t[1], t[2], t[3]]) - zone))
}
fn short_year(y: (f64, usize)) -> f64 {
    if y.1 > 2 {
        y.0
    } else if y.0 < 50.0 {
        2000.0 + y.0
    } else {
        1900.0 + y.0
    }
}
fn year_text(y: f64) -> String {
    if y < 0.0 { format!("-{:04}", -y) } else { format!("{y:04}") }
}
fn day_text(t: f64) -> String {
    let p = parts(t);
    let w = day_of_week(t) as usize;
    format!("{} {} {:02} {}", DAYS[w], MONTHS[p[1] as usize], p[2], year_text(p[0]))
}
fn clock(t: f64) -> String {
    let p = parts(t);
    format!("{:02}:{:02}:{:02}", p[3], p[4], p[5])
}
fn show(t: f64) -> String {
    if t.is_nan() { "Invalid Date".into() } else { format!("{} {} GMT+0000 (UTC)", day_text(t), clock(t)) }
}
pub fn iso_text(t: f64) -> String {
    let p = parts(t);
    let y = if (0.0..10000.0).contains(&p[0]) { format!("{:04}", p[0]) } else { format!("{}{:06}", if p[0] < 0.0 { "-" } else { "+" }, p[0].abs()) };
    format!("{y}-{:02}-{:02}T{}.{:03}Z", p[1] + 1.0, p[2], clock(t), p[6])
}
fn part_of(js: &mut Js, this: Val, name: &str, i: usize) -> R<Val> {
    let t = date_of(js, this, name)?;
    Ok(Num(if t.is_nan() { t } else { parts(t)[i] }))
}
/// Sets some parts from the one given on, for as many arguments as there are.
fn set(js: &mut Js, this: Val, a: &Args, name: &str, from: usize, most: usize) -> R<Val> {
    let t = date_of(js, this, name)?;
    let mut p = if t.is_nan() { [if from == 0 { 0.0 } else { f64::NAN }, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0] } else { parts(t) };
    for i in 0..a.1.clamp(1, most) {
        p[from + i] = js.to_number(a.at(js, i))?;
    }
    put(js, this, time(p))
}
fn put(js: &mut Js, this: Val, t: f64) -> R<Val> {
    let Obj(o) = this else { return Ok(Undef) };
    js.o_mut(o).kind = Kind::Date(clip(t));
    Ok(Num(clip(t)))
}
fn text(js: &mut Js, this: Val, name: &str, f: fn(f64) -> String) -> R<Val> {
    let t = date_of(js, this, name)?;
    js.str(&if t.is_nan() { "Invalid Date".into() } else { f(t) })
}
macro_rules! part {
    ($n:expr, $i:expr) => {
        f($n, 0, |js, this, _| part_of(js, this, $n, $i))
    };
}
macro_rules! setter {
    ($n:expr, $i:expr, $m:expr) => {
        f($n, $m, |js, this, a| set(js, this, a, $n, $i, $m))
    };
}
macro_rules! text {
    ($n:expr, $f:expr) => {
        f($n, 0, |js, this, _| text(js, this, $n, $f))
    };
}
fn weekday(js: &mut Js, this: Val) -> R<Val> {
    let t = date_of(js, this, "getDay")?;
    Ok(Num(if t.is_nan() { t } else { day_of_week(t) as f64 }))
}
pub static DATE_PROTO: &[Spec] = &[
    f("getTime", 0, |js, this, _| date_of(js, this, "getTime").map(Num)),
    f("valueOf", 0, |js, this, _| date_of(js, this, "valueOf").map(Num)),
    f("getTimezoneOffset", 0, |js, this, _| date_of(js, this, "getTimezoneOffset").map(|t| Num(t - t))),
    f("getYear", 0, |js, this, _| {
        let t = date_of(js, this, "getYear")?;
        Ok(Num(if t.is_nan() { t } else { parts(t)[0] - 1900.0 }))
    }),
    part!("getFullYear", 0),
    part!("getUTCFullYear", 0),
    part!("getMonth", 1),
    part!("getUTCMonth", 1),
    part!("getDate", 2),
    part!("getUTCDate", 2),
    part!("getHours", 3),
    part!("getUTCHours", 3),
    part!("getMinutes", 4),
    part!("getUTCMinutes", 4),
    part!("getSeconds", 5),
    part!("getUTCSeconds", 5),
    part!("getMilliseconds", 6),
    part!("getUTCMilliseconds", 6),
    f("getDay", 0, |js, this, _| weekday(js, this)),
    f("getUTCDay", 0, |js, this, _| weekday(js, this)),
    setter!("setFullYear", 0, 3),
    setter!("setUTCFullYear", 0, 3),
    setter!("setMonth", 1, 2),
    setter!("setUTCMonth", 1, 2),
    setter!("setDate", 2, 1),
    setter!("setUTCDate", 2, 1),
    setter!("setHours", 3, 4),
    setter!("setUTCHours", 3, 4),
    setter!("setMinutes", 4, 3),
    setter!("setUTCMinutes", 4, 3),
    setter!("setSeconds", 5, 2),
    setter!("setUTCSeconds", 5, 2),
    setter!("setMilliseconds", 6, 1),
    setter!("setUTCMilliseconds", 6, 1),
    f("setTime", 1, |js, this, a| {
        date_of(js, this, "setTime")?;
        let t = js.to_number(a.at(js, 0))?;
        put(js, this, t)
    }),
    f("setYear", 1, |js, this, a| {
        let t = date_of(js, this, "setYear")?;
        let mut p = parts(if t.is_nan() { 0.0 } else { t });
        p[0] = year(js.to_number(a.at(js, 0))?);
        put(js, this, time(p))
    }),
    text!("toString", show),
    text!("toDateString", day_text),
    text!("toTimeString", |t| format!("{} GMT+0000 (UTC)", clock(t))),
    text!("toUTCString", utc_text),
    text!("toGMTString", utc_text),
    text!("toLocaleString", |t| {
        let p = parts(t);
        format!("{} {} {:2} {} {}", DAYS[day_of_week(t) as usize], MONTHS[p[1] as usize], p[2], clock(t), p[0])
    }),
    text!("toLocaleDateString", |t| {
        let p = parts(t);
        format!("{:02}/{:02}/{}", p[1] + 1.0, p[2], p[0])
    }),
    text!("toLocaleTimeString", clock),
    f("toISOString", 0, |js, this, _| {
        let t = date_of(js, this, "toISOString")?;
        if t.is_nan() { js.range_error("invalid date") } else { js.str(&iso_text(t)) }
    }),
    f("toJSON", 1, |js, this, _| {
        let t = date_of(js, this, "toJSON")?;
        if t.is_nan() { Ok(Null) } else { js.str(&iso_text(t)) }
    }),
    f("tojson", 0, |js, this, _| {
        let t = date_of(js, this, "getTime")?;
        js.str(&shell_date(t))
    }),
];
fn utc_text(t: f64) -> String {
    let p = parts(t);
    format!("{}, {:02} {} {} {} GMT", DAYS[day_of_week(t) as usize], p[2], MONTHS[p[1] as usize], year_text(p[0]), clock(t))
}
fn shell_date(t: f64) -> String {
    if t.is_nan() { "ISODate(\"0NaN-NaN-NaNTNaN:NaN:NaNZ\")".into() } else { format!("ISODate(\"{}\")", iso_text(t).replace(".000", "")) }
}
pub static DATE_STATICS: &[Spec] = &[
    f("now", 0, |_, _, _| Ok(Num(now()))),
    f("parse", 1, |js, _, a| {
        let s = js.display(a.at(js, 0))?;
        Ok(Num(read(&s)))
    }),
    f("UTC", 7, |js, _, a| from_parts(js, a).map(Num)),
    js("timeFunc", "function(f,n=1,...a){const s=Date.now();for(let i=0;i<n;i++)f(...a);return Date.now()-s}"),
];
/// Reads what ISODate accepts: dashes, colons and everything after the day may be missing.
fn shell_iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    let two = |i: &mut usize, n: usize| -> Option<f64> {
        let d = b.get(*i..*i + n).filter(|d| d.iter().all(u8::is_ascii_digit))?;
        *i += n;
        std::str::from_utf8(d).ok()?.parse().ok()
    };
    let skip = |i: &mut usize, c: u8| {
        let y = b.get(*i) == Some(&c);
        *i += y as usize;
        y
    };
    let mut p = [two(&mut i, 4)?, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    skip(&mut i, b'-');
    p[1] = two(&mut i, 2)? - 1.0;
    skip(&mut i, b'-');
    p[2] = two(&mut i, 2)?;
    let mut zone = 0.0;
    if i < b.len() {
        if !skip(&mut i, b'T') && !skip(&mut i, b' ') {
            return None;
        }
        p[3] = two(&mut i, 2)?;
        for k in [4, 5] {
            let at = i;
            skip(&mut i, b':');
            match two(&mut i, 2) {
                Some(v) => p[k] = v,
                None => {
                    i = at;
                    break;
                }
            }
        }
        if b.get(i) == Some(&b'.') {
            let n = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            p[6] = (s[i..i + 1 + n].parse::<f64>().ok()? * 1000.0).round();
            i += n + 1;
        }
        if !skip(&mut i, b'Z') && i < b.len() {
            let sign = if skip(&mut i, b'+') {
                -1.0
            } else if skip(&mut i, b'-') {
                1.0
            } else {
                return None;
            };
            zone = two(&mut i, 2)? * 60.0;
            skip(&mut i, b':');
            if i < b.len() {
                zone += two(&mut i, 2)?;
            }
            zone *= sign * 60_000.0;
        }
    }
    Some(time(p) + zone).filter(|t| i == b.len() && (-62167219200000.0..=253402300799999.0).contains(t))
}
pub fn iso_date(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let v = a.at(js, 0);
    if !js.truthy(v) {
        return date(js, now());
    }
    let s = js.display(v)?;
    match shell_iso(&s) {
        Some(t) => date(js, t),
        None => js.throw(Class::Error, format!("invalid ISO date: {s}")),
    }
}

// ---- MongoDB's types ----

pub static BSON_PROTO: &[Spec] = &[];

/// The type and bytes behind a value of MongoDB's.
fn inside(js: &mut Js, this: Val, t: u8, what: &str) -> R<Box<[u8]>> {
    if let Obj(o) = this
        && let Kind::Mongo(k, b) = &js.o(o).kind
        && *k == t
    {
        return Ok(b.clone());
    }
    js.type_error(format!("{what} called on incompatible object"))
}
fn shown(js: &mut Js, this: Val, _: &Args) -> R<Val> {
    let t = shell_text(js, this)?;
    js.str(&t)
}
/// How the shell writes a value of these types.
pub fn shell_text(js: &mut Js, v: Val) -> R<String> {
    let Obj(o) = v else { return js.display(v) };
    let Kind::Mongo(t, b) = &js.o(o).kind else { return Ok("[object Object]".into()) };
    let b = b.clone();
    Ok(match *t {
        I32 => format!("NumberInt({})", rd32(&b) as i32),
        I64 => {
            let n = rd64(&b) as i64;
            if n.unsigned_abs() < 1 << 31 { format!("NumberLong({n})") } else { format!("NumberLong(\"{n}\")") }
        }
        DEC => format!("NumberDecimal(\"{}\")", expr::dec_string(&b)),
        OID => format!("ObjectId(\"{}\")", hex(&b)),
        TS => format!("Timestamp({}, {})", rd64(&b) >> 32, rd32(&b)),
        BIN if b[4] == 4 && b.len() == 21 => {
            let h = hex(&b[5..]);
            format!("UUID(\"{}-{}-{}-{}-{}\")", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
        }
        BIN => format!("BinData({},\"{}\")", b[4], crate::auth::base64(&b[5..])),
        DBPTR => format!("DBPointer(\"{}\", ObjectId(\"{}\"))", String::from_utf8_lossy(&b[4..b.len() - 13]), hex(&b[b.len() - 12..])),
        _ => "[object Object]".into(),
    })
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 > 0 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect()
}
/// {name: text}, as JSON has these types.
fn tagged(js: &mut Js, list: &[(&str, &str)]) -> R<Val> {
    let o = js.plain()?;
    for (k, v) in list {
        let (k, v) = (js.key_from(k), js.str(v)?);
        js.define(o, k, v, DATA)?;
    }
    Ok(Obj(o))
}
/// Call it only when `this` is of the type whose text is cut apart here.
fn json_text(js: &mut Js, this: Val, tag: &str) -> R<Val> {
    let t = shell_text(js, this)?;
    let from = t.find('(').map_or(0, |i| i + 1);
    let t = t[from..t.len() - 1].trim_matches('"').to_string();
    tagged(js, &[(tag, &t)])
}

pub fn new_long(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let n = match a.1 {
        0 => 0,
        1 => match a.at(js, 0) {
            Str(s) => match js.string(s).parse::<i64>() {
                Ok(n) => n,
                Err(_) => return js.mongo_error(2, "could not convert string to long long"),
            },
            Obj(o) if matches!(js.o(o).kind, Kind::Mongo(I64, _)) => rd64(&inside(js, Obj(o), I64, "")?) as i64,
            v => {
                let mut d = js.to_number(v)?;
                if d.is_nan() && !matches!(v, Num(_)) {
                    d = 0.0;
                }
                if d.fract() != 0.0 || !(-9223372036854775808.0..9223372036854775808.0).contains(&d) {
                    return js.mongo_error(2, "number passed to NumberLong must be representable as an int64_t");
                }
                d as i64
            }
        },
        3 => {
            for (i, n) in ["floatApprox", "top", "bottom"].iter().enumerate() {
                if !matches!(a.at(js, i), Num(_)) {
                    return js.mongo_error(2, format!("{n} must be a number"));
                }
            }
            let (top, bottom) = (js.to_number(a.at(js, 1))?, js.to_number(a.at(js, 2))?);
            ((js_num::int32(top) as u32 as u64) << 32 | js_num::int32(bottom) as u32 as u64) as i64
        }
        _ => return js.mongo_error(2, "NumberLong needs 0, 1 or 3 arguments"),
    };
    js.mongo(I64, Box::new(n.to_le_bytes()), Class::NumberLong)
}
pub fn new_int(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 > 1 {
        return js.mongo_error(2, "NumberInt takes 0 or 1 arguments");
    }
    let n = if a.1 == 0 { 0 } else { js_num::int32(js.to_number(a.at(js, 0))?) };
    js.mongo(I32, Box::new(n.to_le_bytes()), Class::NumberInt)
}
pub fn new_dec(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 > 1 {
        return js.mongo_error(2, "NumberDecimal takes 0 or 1 arguments");
    }
    let s = match a.at(js, 0) {
        _ if a.1 == 0 => "0".into(),
        Num(d) if d == 0.0 => (if d.is_sign_negative() { "-0" } else { "0" }).into(),
        Num(d) => js_num::to_precision(d, 15).replace('e', "E"),
        Obj(o) => match &js.o(o).kind {
            Kind::Mongo(DEC, b) => {
                let b = b.clone();
                return js.mongo(DEC, b, Class::NumberDecimal);
            }
            Kind::Mongo(I64, b) => (rd64(b) as i64).to_string(),
            Kind::Mongo(I32, b) => (rd32(b) as i32).to_string(),
            _ => return js.mongo_error(2, "Unable to write Decimal128 value."),
        },
        v @ Str(_) => js.display(v)?,
        _ => return js.mongo_error(2, "Unable to write Decimal128 value."),
    };
    match crate::dec::Dec::parse(&s).map(crate::dec::Dec::bytes) {
        Some(b) => js.mongo(DEC, Box::new(b), Class::NumberDecimal),
        None => js.mongo_error(2, "Input is not a valid Decimal128 value."),
    }
}
pub fn new_oid(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let b: Box<[u8]> = if a.1 == 0 {
        Box::new(crate::update::new_oid())
    } else {
        let s = js.display(a.at(js, 0))?;
        if s.len() != 24 {
            return js.mongo_error(10448, "invalid object id: length");
        }
        match unhex(&s) {
            Some(b) => b.into(),
            None => return js.mongo_error(10430, "invalid object id: not hex"),
        }
    };
    js.mongo(OID, b, Class::ObjectId)
}
fn bin(js: &mut Js, sub: u8, d: &[u8]) -> R<Val> {
    let mut b = (d.len() as u32).to_le_bytes().to_vec();
    b.push(sub);
    b.extend_from_slice(d);
    js.mongo(BIN, b.into(), Class::BinData)
}
pub fn new_bin(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 2 {
        return js.mongo_error(2, "BinData takes 2 arguments -- BinData(subtype,data)");
    }
    let t = a.at(js, 0);
    let sub = match t {
        Num(d) if (0.0..=255.0).contains(&d) => d as u8,
        _ => return js.mongo_error(2, "BinData subtype must be a Number between 0 and 255 inclusive"),
    };
    let s = js.display(a.at(js, 1))?;
    match crate::auth::unbase64(&s).filter(|_| s.len() % 4 == 0) {
        Some(b) => bin(js, sub, &b),
        None => js.mongo_error(10270, "invalid base64"),
    }
}
pub fn uuid(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 == 0 {
        let mut b = random_bytes::<16>();
        b[6] = b[6] & 15 | 0x40;
        b[8] = b[8] & 63 | 0x80;
        return bin(js, 4, &b);
    }
    let s = js.display(a.at(js, 0))?;
    match unhex(&s.replace('-', "")).filter(|b| b.len() == 16) {
        // the server's engine writes them in the older subtype
        Some(b) => bin(js, 3, &b),
        None => js.mongo_error(207, format!("Invalid UUID string: {s}")),
    }
}
pub fn hex_data(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 2 {
        return js.mongo_error(2, "HexData needs 2 arguments");
    }
    let (t, s) = (js.to_number(a.at(js, 0))?, js.display(a.at(js, 1))?);
    match unhex(&s) {
        Some(b) => bin(js, t as u8, &b),
        None => js.mongo_error(2, "HexData string must be hexadecimal and of even length"),
    }
}
pub fn md5_data(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let s = js.display(a.at(js, 0))?;
    if s.len() != 32 {
        return js.mongo_error(2, "MD5 string must have 32 characters");
    }
    match unhex(&s) {
        Some(b) => bin(js, 5, &b),
        None => js.mongo_error(2, "MD5 string must be hexadecimal"),
    }
}
pub fn hex_md5(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    // MongoDB's reads it like text without looking at its type
    let s = match a.at(js, 0) {
        Undef => return js.type_error("can't access property \"length\", s is undefined"),
        Null => return js.type_error("can't access property \"length\", s is null"),
        v @ Str(_) => js.display(v)?,
        v => {
            let n = js.get(v, key::LENGTH)?;
            if matches!(n, Num(n) if n > 0.0) {
                return js.type_error("s.charCodeAt is not a function");
            }
            String::new()
        }
    };
    js.work(s.len() / 4)?;
    js.str(&hex(&md5(s.as_bytes())))
}
pub fn md5(p: &[u8]) -> [u8; 16] {
    const S: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];
    let mut h = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut m = p.to_vec();
    m.push(0x80);
    m.resize((m.len() + 8).next_multiple_of(64) - 8, 0);
    m.extend_from_slice(&(p.len() as u64 * 8).to_le_bytes());
    for c in m.chunks(64) {
        let [mut a, mut b, mut c2, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => (b & c2 | !b & d, i),
                1 => (d & b | !d & c2, (5 * i + 1) % 16),
                2 => (b ^ c2 ^ d, (3 * i + 5) % 16),
                _ => (c2 ^ (b | !d), 7 * i % 16),
            };
            let k = (((i + 1) as f64).sin().abs() * 4294967296.0) as u32;
            let x = a.wrapping_add(f).wrapping_add(k).wrapping_add(rd32(&c[g * 4..]));
            (a, d, c2) = (d, c2, b);
            b = b.wrapping_add(x.rotate_left(S[i / 16][i % 4]));
        }
        for (x, y) in h.iter_mut().zip([a, b, c2, d]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut o = [0; 16];
    h.iter().enumerate().for_each(|(i, x)| o[i * 4..i * 4 + 4].copy_from_slice(&x.to_le_bytes()));
    o
}
pub fn new_ts(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let mut v = [0u32; 2];
    match a.1 {
        0 => {}
        2 => {
            for (i, name) in ["time (seconds)", "increment"].iter().enumerate() {
                let x = a.at(js, i);
                let d = js.to_number(x)?;
                if d.is_nan() || !matches!(x, Num(_)) {
                    return js.mongo_error(2, format!("Timestamp {name} must be a number"));
                }
                if !(0.0..=4294967295.0).contains(&d) {
                    return js.mongo_error(2, format!("Timestamp {name} must be non-negative and not greater than 4294967295, got {}", js_num::show(d)));
                }
                v[i] = d as u32;
            }
        }
        _ => return js.mongo_error(2, "Timestamp needs 0 or 2 arguments"),
    }
    js.mongo(TS, Box::new(((v[0] as u64) << 32 | v[1] as u64).to_le_bytes()), Class::Timestamp)
}
pub fn new_ref(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if !(2..=3).contains(&a.1) {
        return js.mongo_error(2, "DBRef needs 2 or 3 arguments");
    }
    if !matches!(a.at(js, 0), Str(_)) {
        return js.mongo_error(2, "DBRef 1st parameter must be a string");
    }
    if a.1 == 3 && !matches!(a.at(js, 2), Str(_)) {
        return js.mongo_error(2, "DBRef 3rd parameter must be a string");
    }
    let p = js.proto(Class::DbRef)?;
    let o = js.make(Kind::Plain, p)?;
    js.o_mut(o).flags |= DBREF;
    for (i, k) in [key::REF, key::ID, key::DB].into_iter().enumerate().take(a.1) {
        js.define(o, k, a.at(js, i), DATA)?;
    }
    Ok(Obj(o))
}
pub fn new_pointer(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 2 {
        return js.mongo_error(2, "DBPointer needs 2 arguments");
    }
    if !matches!(a.at(js, 0), Str(_)) {
        return js.mongo_error(2, "DBPointer 1st parameter must be a string");
    }
    let id = a.at(js, 1);
    if !matches!(id, Obj(o) if matches!(js.o(o).kind, Kind::Mongo(OID, _))) {
        return js.mongo_error(2, "DBPointer 2nd parameter must be an ObjectId");
    }
    let id = inside(js, id, OID, "")?;
    let ns = js.display(a.at(js, 0))?;
    let mut b = V::str(&ns).b.into_owned();
    b.extend_from_slice(&id);
    js.mongo(DBPTR, b.into(), Class::DbPointer)
}
pub fn new_code(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 > 2 {
        return js.mongo_error(2, "Code needs 0, 1 or 2 arguments");
    }
    let c = if a.1 == 0 { String::new() } else { js.display(a.at(js, 0))? };
    let p = js.proto(Class::Code)?;
    let o = js.make(Kind::Plain, p)?;
    let c = js.str(&c)?;
    js.define(o, key::CODE, c, DATA)?;
    if a.1 == 2 {
        js.define(o, key::SCOPE, a.at(js, 1), DATA)?;
    }
    Ok(Obj(o))
}
fn int_of(js: &mut Js, this: Val) -> R<i64> {
    Ok(match this {
        Obj(o) => match &js.o(o).kind {
            Kind::Mongo(I64, b) => rd64(b) as i64,
            Kind::Mongo(I32, b) => rd32(b) as i32 as i64,
            _ => return js.type_error("not a NumberLong or NumberInt"),
        },
        _ => return js.type_error("not a NumberLong or NumberInt"),
    })
}
pub static LONG_PROTO: &[Spec] = &[
    f("toNumber", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("valueOf", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("toString", 0, shown),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| {
        int_of(js, this)?;
        json_text(js, this, "$numberLong")
    }),
    f("compare", 1, |js, this, a| {
        let (x, y) = (int_of(js, this)?, int_of(js, a.at(js, 0))?);
        Ok(Num(x.cmp(&y) as i32 as f64))
    }),
    getter("floatApprox", |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    getter("top", |js, this, _| int_of(js, this).map(|n| Num((n >> 32) as f64))),
    getter("bottom", |js, this, _| int_of(js, this).map(|n| Num(n as u32 as f64))),
    getter("exactValueString", |js, this, _| {
        let n = int_of(js, this)?;
        js.str(&n.to_string())
    }),
];
pub static INT_PROTO: &[Spec] = &[
    f("toNumber", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("valueOf", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("toString", 0, shown),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
];
pub static DEC_PROTO: &[Spec] = &[f("toString", 0, shown), f("tojson", 0, shown), f("toJSON", 0, |js, this, _| inside(js, this, DEC, "NumberDecimal method").and_then(|_| json_text(js, this, "$numberDecimal"))), js("equals", "function(o){return numberDecimalsEqual(this,o)}")];
fn oid_text(js: &mut Js, this: Val) -> R<Val> {
    let b = inside(js, this, OID, "ObjectId method")?;
    js.str(&hex(&b))
}
pub static OID_PROTO: &[Spec] = &[
    f("toString", 0, shown),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| inside(js, this, OID, "ObjectId method").and_then(|_| json_text(js, this, "$oid"))),
    f("valueOf", 0, |js, this, _| oid_text(js, this)),
    getter("str", |js, this, _| oid_text(js, this)),
    w("isObjectId", What::Bool(true)),
    f("getTimestamp", 0, |js, this, _| {
        let b = inside(js, this, OID, "ObjectId method")?;
        date(js, u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64 * 1000.0)
    }),
    js("equals", "function(o){return this.str==o.str}"),
];
pub static OID_STATICS: &[Spec] = &[js(
    "fromDate",
    "function(d){if(!d)throw Error('date missing or undefined');if(!(d instanceof Date))throw Error('Cannot create ObjectId from '+typeof d+': '+tojson(d));return ObjectId(Math.floor(d.getTime()/1000).toString(16).pad(8,false,'0')+'0000000000000000')}",
)];
pub static BIN_PROTO: &[Spec] = &[
    f("toString", 0, shown),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| {
        let b = inside(js, this, BIN, "BinData method")?;
        tagged(js, &[("$binary", &crate::auth::base64(&b[5..])), ("$type", &hex(&b[4..5]))])
    }),
    f("base64", 0, |js, this, _| {
        let b = inside(js, this, BIN, "BinData method")?;
        js.str(&crate::auth::base64(&b[5..]))
    }),
    f("hex", 0, |js, this, _| {
        let b = inside(js, this, BIN, "BinData method")?;
        js.str(&hex(&b[5..]))
    }),
    f("subtype", 0, |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?[4] as f64))),
    f("length", 0, |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?.len() as f64 - 5.0))),
    getter("len", |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?.len() as f64 - 5.0))),
    getter("type", |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?[4] as f64))),
];
fn ts_part(js: &mut Js, this: Val, i: usize) -> R<Val> {
    let b = inside(js, this, TS, "Timestamp method")?;
    Ok(Num(rd32(&b[i..]) as f64))
}
pub static TS_PROTO: &[Spec] = &[
    f("toString", 0, shown),
    f("tojson", 0, shown),
    f("toStringIncomparable", 0, shown),
    f("toJSON", 0, |js, this, _| {
        let (t, i) = (ts_part(js, this, 4)?, ts_part(js, this, 0)?);
        let (o, x) = (js.plain()?, js.plain()?);
        js.define(x, key::T, t, DATA)?;
        js.define(x, key::I, i, DATA)?;
        let k = js.key_from("$timestamp");
        js.define(o, k, Obj(x), DATA)?;
        Ok(Obj(o))
    }),
    f("getTime", 0, |js, this, _| ts_part(js, this, 4)),
    f("getInc", 0, |js, this, _| ts_part(js, this, 0)),
];
pub static KEY_PROTO: &[Spec] = &[];
fn key_json(js: &mut Js, name: &str) -> R<Val> {
    let o = js.plain()?;
    let k = js.key_from(name);
    js.define(o, k, Num(1.0), DATA)?;
    Ok(Obj(o))
}
pub static MINKEY_STATICS: &[Spec] = &[f("toString", 0, |js, _, _| js.str("[object MinKey]")), f("tojson", 0, |js, _, _| js.str("{ \"$minKey\" : 1 }")), f("toJSON", 0, |js, _, _| key_json(js, "$minKey"))];
pub static MAXKEY_STATICS: &[Spec] = &[f("toString", 0, |js, _, _| js.str("[object MaxKey]")), f("tojson", 0, |js, _, _| js.str("{ \"$maxKey\" : 1 }")), f("toJSON", 0, |js, _, _| key_json(js, "$maxKey"))];
const REF_TEXT: &str = "function(){return 'DBRef('+tojson(this.$ref)+', '+tojson(this.$id)+(this.$db===undefined?'':', '+tojson(this.$db))+')'}";
pub static REF_PROTO: &[Spec] = &[
    js("toString", REF_TEXT),
    js("tojson", REF_TEXT),
    js("getDb", "function(){return this.$db||undefined}"),
    js("getCollection", "function(){return this.$ref}"),
    js("getRef", "function(){return this.$ref}"),
    js("getId", "function(){return this.$id}"),
];
pub static POINTER_PROTO: &[Spec] = &[
    f("toString", 0, shown),
    f("tojson", 0, shown),
    f("getCollection", 0, |js, this, _| {
        let b = inside(js, this, DBPTR, "DBPointer method")?;
        js.str(&String::from_utf8_lossy(&b[4..b.len() - 13]))
    }),
    f("getId", 0, |js, this, _| {
        let b = inside(js, this, DBPTR, "DBPointer method")?;
        js.mongo(OID, b[b.len() - 12..].into(), Class::ObjectId)
    }),
    js("toJSON", "function(){return {ns:this.getCollection(),id:this.getId()}}"),
];
pub static CODE_PROTO: &[Spec] = &[f("toString", 0, |js, this, _| {
    let (c, s) = (js.get(this, key::CODE)?, js.get(this, key::SCOPE)?);
    let c = js.display(c)?;
    let s = if s == Undef { "{}".into() } else { expr::json(&to_bson(js, s)?.el()) };
    js.str(&format!("Code({{\"code\":\"{c}\",\"scope\":{s}\"}})"))
})];

// ---- functions on documents ----

pub fn bson_size(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 1 {
        return js.mongo_error(2, "bsonsize needs 1 argument");
    }
    match a.at(js, 0) {
        Null => Ok(Num(0.0)),
        v @ Obj(_) => to_bson(js, v).map(|v| Num(v.b.len() as f64)),
        _ => js.mongo_error(2, "argument to bsonsize has to be an object"),
    }
}
fn two(js: &mut Js, a: &Args, name: &str) -> R<(V<'static>, V<'static>)> {
    if a.1 != 2 {
        return js.mongo_error(2, format!("{name} needs 2 arguments"));
    }
    Ok((to_bson(js, a.at(js, 0))?, to_bson(js, a.at(js, 1))?))
}
/// How far two values are from each other, as MongoDB's comparison of BSON counts it.
fn distance(a: &El, b: &El) -> f64 {
    let class = |t: u8| match t {
        MINKEY => -1,
        UNDEF => 0,
        NULL => 5,
        DOUBLE | I32 | I64 | DEC => 10,
        STR | SYMBOL => 15,
        DOC => 20,
        ARRAY => 25,
        BIN => 30,
        OID => 35,
        BOOL => 40,
        DATE => 45,
        TS => 47,
        REGEX => 50,
        DBPTR => 55,
        CODE => 60,
        CODEWS => 65,
        _ => 127,
    };
    if class(a.t) != class(b.t) {
        return (class(a.t) - class(b.t)) as f64;
    }
    let bytes = |p: &[u8], q: &[u8]| p.iter().zip(q).find(|(p, q)| p != q).map_or(0.0, |(p, q)| *p as f64 - *q as f64);
    match a.t {
        DOC | ARRAY => {
            let (mut p, mut q) = (iter(a.v), iter(b.v));
            loop {
                let d = match (p.next(), q.next()) {
                    (None, None) => return 0.0,
                    (Some(_), None) => return 1.0,
                    (None, Some(_)) => return -1.0,
                    (Some(x), Some(y)) if class(x.t) == class(y.t) && x.key != y.key => return x.key.cmp(y.key) as i32 as f64,
                    (Some(x), Some(y)) => distance(&x, &y),
                };
                if d != 0.0 {
                    return d;
                }
            }
        }
        STR | SYMBOL => {
            // one that goes on is compared with the end of the other
            let end = |e: &El| [e.str_bytes(), &[0]].concat();
            bytes(&end(a), &end(b))
        }
        OID => bytes(a.v, b.v),
        _ => a.cmp(b) as i32 as f64,
    }
}
pub fn compare(js: &mut Js, a: &Args, any_order: bool) -> R<Val> {
    let (x, y) = two(js, a, if any_order { "bsonUnorderedFieldsCompare" } else { "bsonWoCompare" })?;
    fn ordered(v: &El) -> V<'static> {
        if v.t != DOC && v.t != ARRAY {
            return V::new(v.t, v.v);
        }
        let mut f: Vec<_> = iter(v.v).collect();
        if v.t == DOC {
            f.sort_by(|a, b| a.key.cmp(b.key));
        }
        let mut o = vec![];
        let at = o.begin();
        f.iter().for_each(|e| {
            let x = ordered(e);
            o.raw(x.t, e.key, &x.b);
        });
        o.end(at);
        V::own(v.t, o)
    }
    let (x, y) = if any_order { (ordered(&x.el()), ordered(&y.el())) } else { (x, y) };
    let (mut p, mut q) = (x.el(), y.el());
    for (i, e) in [&mut p, &mut q].into_iter().enumerate() {
        if a.at(js, i) == Undef {
            e.t = UNDEF;
        }
    }
    Ok(Num(distance(&p, &q)))
}
pub fn binary_equal(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let (x, y) = two(js, a, "bsonBinaryEqual")?;
    Ok(Bool(x.t == y.t && x.b == y.b))
}
pub fn to_base64(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let v = to_bson(js, a.at(js, 0))?;
    js.str(&crate::auth::base64(&v.b))
}
/// new Function(names.., body)
pub fn function(js: &mut Js, a: &Args) -> R<Val> {
    let mut v = (0..a.1).map(|i| js.display(a.at(js, i))).collect::<R<Vec<_>>>()?;
    let body = v.pop().unwrap_or_default();
    value_of(js, &format!("(function anonymous({}\n) {{\n{body}\n}})", v.join(",")))
}

// ---- tojson ----

struct Look {
    indent: String,
    /// Nothing said, on one line, or not.
    nolint: Option<bool>,
    sort: bool,
}
pub fn tojson(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    to_text(js, a, false)
}
/// Array.tojson: it never puts a short array on one line.
pub fn array_tojson(js: &mut Js, a: &Args) -> R<Val> {
    to_text(js, a, true)
}
fn to_text(js: &mut Js, a: &Args, array: bool) -> R<Val> {
    let i = a.at(js, 1);
    let indent = if js.truthy(i) { js.display(i)? } else { String::new() };
    let n = a.at(js, 2);
    let nolint = if matches!(n, Undef | Null) { None } else { Some(js.truthy(n)) };
    let depth = if a.at(js, 3) == Undef { 0.0 } else { js.to_int(a.at(js, 3))? };
    let look = Look { indent, nolint, sort: js.truthy(a.at(js, 4)) };
    let mut o = Buf::default();
    let depth = depth.clamp(0.0, 1000.0) as usize;
    match a.at(js, 0) {
        Obj(id) if array => inner(js, id, &look, depth, &mut o)?,
        v => write(js, v, &look, depth, &mut o)?,
    }
    js.text(o.done()).map(Str)
}
fn write(js: &mut Js, v: Val, look: &Look, depth: usize, o: &mut Buf) -> R<()> {
    js.work(4)?;
    o.check(js)?;
    let Obj(id) = v else {
        match v {
            Str(s) => quote(js.flat(s), o),
            Sym(_) => return js.throw(Class::Error, "tojson can't handle type symbol"),
            Big(_) => return js.throw(Class::Error, "tojson can't handle type bigint"),
            v => o.str(&js.display(v)?),
        }
        return Ok(());
    };
    let own = js.get(v, key::TOJSON)?;
    if js.callable(v) && !(js.callable(own) && matches!(js.o(id).kind, Kind::Native(_, Some(Class::MinKey | Class::MaxKey)))) {
        o.str(&js.fn_text(id));
        return Ok(());
    }
    let mut b = Buf::default();
    if js.callable(own) && !matches!(own, Obj(f) if matches!(&js.o(f).kind, Kind::Native(s, _) if s.name == "tojson" && s.argc == 1)) {
        let i = js.str(&look.indent)?;
        let r = js.call(own, v, &[i, look.nolint.map_or(Undef, Bool), Num(depth as f64), Bool(look.sort)])?;
        let s = js.to_string(r)?;
        b.text(js.flat(s));
    } else {
        inner(js, id, look, depth, &mut b)?;
    }
    let t = b.done();
    if look.nolint != Some(false) && t.len() < 80 && look.indent.is_empty() {
        // short enough for one line
        let mut from = 0;
        for i in 0..t.len() {
            if matches!(t.at(i), 9 | 10 | 13) {
                o.part(&t, from, i);
                if i == 0 || !matches!(t.at(i - 1), 9 | 10 | 13) {
                    o.ascii(b" ");
                }
                from = i + 1;
            }
        }
        o.part(&t, from, t.len());
    } else {
        o.text(&t);
    }
    Ok(())
}
fn inner(js: &mut Js, id: Id, look: &Look, depth: usize, o: &mut Buf) -> R<()> {
    let v = Obj(id);
    let list: Option<Vec<Val>> = match &js.o(id).kind {
        Kind::Map(t) | Kind::Set(t) => {
            let map = matches!(js.o(id).kind, Kind::Map(_));
            let e: Vec<_> = t.list.iter().filter(|e| e.0 != Hole).copied().collect();
            let items = e.into_iter().map(|(k, v)| if map { js.array(vec![k, v]) } else { Ok(v) }).collect::<R<Vec<_>>>()?;
            o.ascii(if map { b"new Map(" } else { b"new Set(" });
            let a = js.array(items)?;
            let Obj(a) = a else { unreachable!() };
            inner(js, a, look, depth, o)?;
            o.ascii(b")");
            return Ok(());
        }
        Kind::Array(_) => Some(items(js, id)?),
        Kind::Error(_) => {
            let (n, m) = (js.get(v, key::NAME)?, js.get(v, key::MESSAGE)?);
            o.str(&format!("new {}(", js.display(n)?));
            let m = js.to_string(m)?;
            quote(js.flat(m), o);
            o.ascii(b")");
            return Ok(());
        }
        _ => None,
    };
    if list.is_none() {
        // a class may know how to write its objects
        let c = js.get(v, key::CONSTRUCTOR)?;
        if let Obj(_) = c {
            let f = js.get(c, key::TOJSON)?;
            if js.callable(f) && matches!(f, Obj(f) if matches!(js.o(f).kind, Kind::Func(_))) {
                let i = js.str(&look.indent)?;
                let r = js.call(f, c, &[v, i, look.nolint.map_or(Undef, Bool), Num(depth as f64), Bool(look.sort)])?;
                let s = js.to_string(r)?;
                o.text(js.flat(s));
                return Ok(());
            }
        }
        let s = js.get(v, key::TO_STRING)?;
        if !js.callable(s) {
            o.ascii(b"[Object]");
            return Ok(());
        }
    }
    if depth > 100 {
        o.ascii(if list.is_some() { b"[Array]" } else { b"[Object]" });
        return Ok(());
    }
    let one_line = look.nolint == Some(true);
    let indent = if one_line {
        String::new()
    } else if look.indent.is_empty() {
        "\t".into()
    } else {
        look.indent.clone()
    };
    js.vm.fits((depth + 2) * indent.len())?;
    let pad = indent.repeat(depth);
    let below = Look { indent: indent.clone(), nolint: look.nolint, sort: look.sort };
    let gap: &[u8] = if one_line { b" " } else { b"\n" };
    let (open, close): (&[u8], &[u8]) = if list.is_some() { (b"[", b"]") } else { (b"{", b"}") };
    o.ascii(open);
    let mark = js.vm.temp.len();
    let mut any = false;
    let mut add = |js: &mut Js, k: Option<Text>, x: Val| {
        o.ascii(if any { b"," } else { b"" });
        any = true;
        o.ascii(gap);
        o.str(&pad);
        o.str(&indent);
        if let Some(k) = k {
            o.ascii(b"\"");
            o.text(&k);
            o.ascii(b"\" : ");
        }
        let held = o.bytes() + pad.len() + 2 * indent.len();
        js.holding(held, |js| write(js, x, &below, depth + 1, o))?;
        js.vm.temp.truncate(mark);
        Ok::<(), Stop>(())
    };
    match list {
        Some(l) => l.into_iter().try_for_each(|x| add(js, None, x))?,
        None => {
            let mut keys = js.all_keys(v)?;
            if look.sort {
                keys.sort_by_key(|k| js.key_str(*k));
            }
            for k in keys {
                let x = js.get(v, k)?;
                if !matches!(x, Undef | Null) {
                    add(js, Some(js.name_of(k)), x)?;
                }
            }
        }
    }
    if any {
        o.ascii(gap);
        o.str(&pad);
    } else {
        o.ascii(b" ");
    }
    o.ascii(close);
    Ok(())
}

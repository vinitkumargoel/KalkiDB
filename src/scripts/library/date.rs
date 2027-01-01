//! Dates for scripts.
use crate::base::clock;
use crate::scripts::library::string::trimmed;
use crate::scripts::library::{Class, Spec, f, js};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, Kind};
use crate::scripts::vm::{Js, R};
use crate::types::date;
use crate::types::zone::Zone;

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const DAY: f64 = 86_400_000.0;

fn clip(t: f64) -> f64 {
    if t.abs() <= 8.64e15 { t.trunc() + 0.0 } else { f64::NAN }
}
/// A time from its parts: year, month (from 0), day, hours, minutes, seconds, milliseconds. Each may be out of range.
pub(super) fn time(p: [f64; 7]) -> f64 {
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
    let (y, m, d) = clock::civil(p.day);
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
pub(super) fn make_date(js: &mut Js, t: f64) -> R<Val> {
    let p = js.proto(Class::Date)?;
    Ok(Obj(js.make(Kind::Date(clip(t)), p)?))
}
fn now() -> f64 {
    crate::base::clock::now_ms() as f64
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
                Str(s) => read(&js.string(s)?),
                v => js.to_number(v)?,
            },
        },
        _ => from_parts(js, a)?,
    };
    make_date(js, t)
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
/// A number of a written date, and how many digits it was written with.
#[derive(Clone, Copy)]
struct Written {
    value: f64,
    digits: usize,
}
impl Written {
    /// As a year: two digits mean one from 1950 to 2049.
    fn year(self) -> f64 {
        match self.value {
            y if self.digits > 2 => y,
            y if y < 50.0 => 2000.0 + y,
            y => 1900.0 + y,
        }
    }
}
/// The parts of a date that isn't in the ISO form, in whatever order they come.
#[derive(Default)]
struct Loose {
    nums: Vec<Written>,
    /// The month, when it is given by name.
    month: Option<f64>,
    /// Hours, minutes, seconds and milliseconds.
    clock: Option<[f64; 4]>,
    /// How far the zone is ahead of UTC, in milliseconds.
    zone: f64,
    pm: Option<bool>,
}
/// The first place from `i` on that holds no digit.
fn digits(b: &[u8], i: usize) -> usize {
    i + b[i..].iter().take_while(|c| c.is_ascii_digit()).count()
}
fn loose(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut d = Loose::default();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'(' {
            i = after_comment(b, i);
        } else if c.is_ascii_digit() {
            i = d.number(s, i)?;
            // (no date has so many numbers)
            if d.nums.len() > 8 {
                return None;
            }
        } else if matches!(c, b'+' | b'-') && d.clock.is_some() && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            i = d.offset(s, i)?;
        } else if c.is_ascii_alphabetic() {
            let e = i + b[i..].iter().take_while(|c| c.is_ascii_alphabetic()).count();
            d.word(&s[i..e].to_ascii_lowercase())?;
            i = e;
        } else {
            i += 1;
        }
    }
    d.time()
}
/// The end of what stands in brackets, which may hold more of them.
fn after_comment(b: &[u8], mut i: usize) -> usize {
    let mut depth = 0;
    while i < b.len() {
        depth += (b[i] == b'(') as i32 - (b[i] == b')') as i32;
        i += 1;
        if depth == 0 {
            break;
        }
    }
    i
}
impl Loose {
    /// Reads a number at `i`, or a time of day. All of these give the place after what they read.
    fn number(&mut self, s: &str, i: usize) -> Option<usize> {
        let b = s.as_bytes();
        let mut e = digits(b, i);
        let n: f64 = s[i..e].parse().ok()?;
        if b.get(e) != Some(&b':') || self.clock.is_some() {
            self.nums.push(Written { value: n, digits: e - i });
            return Some(e);
        }
        let mut v = [n, 0.0, 0.0, 0.0];
        let mut k = 1;
        while k < 3 && b.get(e) == Some(&b':') {
            let from = e + 1;
            e = digits(b, from);
            v[k] = s[from..e].parse().ok()?;
            k += 1;
        }
        if b.get(e) == Some(&b'.') {
            let from = e;
            e = digits(b, from + 1);
            v[3] = (s[from..e].parse::<f64>().ok()? * 1000.0).floor();
        }
        self.clock = Some(v);
        Some(e)
    }
    /// Reads an offset at `i`: a sign, then hours, or hours and minutes.
    fn offset(&mut self, s: &str, i: usize) -> Option<usize> {
        let b = s.as_bytes();
        let from = i + 1;
        let mut e = digits(b, from);
        let n: f64 = s[from..e].parse().ok()?;
        let (h, m) = if b.get(e) == Some(&b':') {
            let m: f64 = s.get(e + 1..e + 3)?.parse().ok()?;
            e += 3;
            (n, m)
        } else if e - from <= 2 {
            (n, 0.0)
        } else {
            ((n / 100.0).floor(), n % 100.0)
        };
        self.zone = (h * 60.0 + m) * 60_000.0 * if b[i] == b'-' { -1.0 } else { 1.0 };
        Some(e)
    }
    /// Takes a word in small letters: a month, a day, which says nothing new, half of the day or a zone.
    fn word(&mut self, w: &str) -> Option<()> {
        let is = |list: &[&str]| list.iter().position(|x| w.len() >= 3 && w.starts_with(&x.to_ascii_lowercase()));
        if let Some(m) = is(&MONTHS) {
            self.month = Some(m as f64);
        } else if w == "am" || w == "pm" {
            self.pm = Some(w == "pm");
        } else if is(&DAYS).is_none() && !matches!(w, "gmt" | "utc" | "ut" | "z" | "t") {
            let zones = ["est", "edt", "cst", "cdt", "mst", "mdt", "pst", "pdt"];
            self.zone = [-5.0, -4.0, -6.0, -5.0, -7.0, -6.0, -8.0, -7.0][zones.iter().position(|z| *z == w)?] * 3_600_000.0;
        }
        Some(())
    }
    /// The year, the month (from 0) and the day.
    fn day(&self) -> Option<(f64, f64, f64)> {
        Some(match (self.month, &self.nums[..]) {
            (Some(m), [d]) => (2001.0, m, d.value),
            // the day is what can be one
            (Some(m), [a, b]) if a.digits > 2 || a.value > 31.0 => (a.value, m, b.value),
            (Some(m), [a, b]) => (b.year(), m, a.value),
            (None, [n]) if self.clock.is_none() => match n.value {
                1.0..=12.0 => (2001.0, n.value - 1.0, 1.0),
                13.0..=31.0 => return None,
                _ => (n.year(), 0.0, 1.0),
            },
            (None, [a, b, c]) if a.digits > 2 => (a.value, b.value - 1.0, c.value),
            (None, [a, b, c]) => (c.year(), a.value - 1.0, b.value),
            _ => return None,
        })
    }
    fn time(self) -> Option<f64> {
        let (y, m, d) = self.day()?;
        if !(0.0..12.0).contains(&m) || !(1.0..=31.0).contains(&d) {
            return None;
        }
        let mut t = self.clock.unwrap_or([0.0; 4]);
        match self.pm {
            Some(_) if !(1.0..=12.0).contains(&t[0]) => return None,
            Some(p) => t[0] = t[0] % 12.0 + if p { 12.0 } else { 0.0 },
            None => {}
        }
        if t[0] > 24.0 || t[1] > 59.0 || t[2] > 59.0 {
            return None;
        }
        Some(clip(time([y, m, d, t[0], t[1], t[2], t[3]]) - self.zone))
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
        return make_date(js, now());
    }
    let s = js.display(v)?;
    match shell_iso(&s) {
        Some(t) => make_date(js, t),
        None => js.throw(Class::Error, format!("invalid ISO date: {s}")),
    }
}

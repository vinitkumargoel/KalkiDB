//! Operators on dates.
use crate::base::clock::civil;
use crate::language::acc::show;
use crate::types::bson::*;
use crate::types::date::{self, Local, Unit};
use crate::types::date_format::{Format, READ, WRITE};
use crate::language::date_slots::{no_name_is_utc, settle};
use crate::types::date_text;
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex, failed};
use crate::language::ops::{Call, Op, Wrong, fault, list, named};
use crate::types::show::json;
use crate::types::zone::Zone;

pub const OPS: &[Op] = &[
    Op::lazy("$year", read_part, |f, c| part(f, c, |t| civil(t.day).0)),
    Op::lazy("$month", read_part, |f, c| part(f, c, |t| civil(t.day).1)),
    Op::lazy("$dayOfMonth", read_part, |f, c| part(f, c, |t| civil(t.day).2)),
    Op::lazy("$hour", read_part, |f, c| part(f, c, Local::hour)),
    Op::lazy("$minute", read_part, |f, c| part(f, c, Local::minute)),
    Op::lazy("$second", read_part, |f, c| part(f, c, Local::second)),
    Op::lazy("$millisecond", read_part, |f, c| part(f, c, |t| t.ms as i64)),
    Op::lazy("$dayOfWeek", read_part, |f, c| part(f, c, |t| t.weekday() + 1)),
    Op::lazy("$dayOfYear", read_part, |f, c| part(f, c, Local::year_day)),
    Op::lazy("$week", read_part, |f, c| part(f, c, Local::week)),
    Op::lazy("$isoWeek", read_part, |f, c| part(f, c, |t| t.iso_week().1)),
    Op::lazy("$isoDayOfWeek", read_part, |f, c| part(f, c, Local::iso_weekday)),
    Op::lazy("$isoWeekYear", read_part, |f, c| settle(f, c, local(f, c).map(|t| t.map_or(V::null(), |t| V::i64(t.iso_week().0))))),
    Op::lazy("$dateToString", |o, e| read(o, e, &["date", "|", "format", "timezone", "onNull"]), |f, c| settle(f, c, to_string(f, c))),
    Op::lazy("$dateFromString", |o, e| read(o, e, &["dateString", "|", "format", "timezone", "onError", "onNull"]), |f, c| settle(f, c, from_string(f, c))),
    Op::lazy("$dateToParts", |o, e| read(o, e, &["date", "|", "timezone", "iso8601"]), |f, c| settle(f, c, to_parts(f, c))),
    Op::lazy("$dateFromParts", read_from_parts, |f, c| settle(f, c, from_parts(f, c))),
    Op::lazy("$dateAdd", |o, e| read(o, e, &["startDate", "unit", "amount", "|", "timezone"]), |f, c| settle(f, c, add(f, c, false))),
    Op::lazy("$dateSubtract", |o, e| read(o, e, &["startDate", "unit", "amount", "|", "timezone"]), |f, c| settle(f, c, add(f, c, true))),
    Op::lazy("$dateDiff", |o, e| read(o, e, &["startDate", "endDate", "unit", "|", "timezone", "startOfWeek"]), |f, c| settle(f, c, diff(f, c))),
    Op::lazy("$dateTrunc", |o, e| read(o, e, &["date", "unit", "|", "timezone", "startOfWeek", "binSize"]), |f, c| settle(f, c, trunc(f, c))),
];

// ---- reading arguments ----

/// Codes of the errors for: no object, an unknown name, and each argument there must be.
const CODES: &[(&str, i32, i32, &[(&str, i32)])] = &[
    ("$dateToString", 18629, 18534, &[("date", 18628)]),
    ("$dateFromString", 40540, 40541, &[("dateString", 40542)]),
    ("$dateToParts", 40524, 40520, &[("date", 40522)]),
    ("$dateFromParts", 40519, 40518, &[]),
    ("$dateAdd", 5166400, 5166401, &[]),
    ("$dateSubtract", 5166400, 5166401, &[]),
    ("$dateDiff", 5166301, 5166302, &[("startDate", 5166303), ("endDate", 5166304), ("unit", 5166305)]),
    ("$dateTrunc", 5439007, 5439008, &[("date", 5439009), ("unit", 5439010)]),
];
fn wrong(op: &'static str, w: Wrong) -> Err {
    let (_, shape, unknown, missing) = CODES.iter().find(|c| c.0 == op).unwrap_or(&CODES[0]);
    let adds = matches!(op, "$dateAdd" | "$dateSubtract");
    match w {
        Wrong::Shape(e) if op == "$dateFromString" => fault(*shape, format!("{op} only supports an object as an argument, found: {}", type_name(e.t))),
        Wrong::Shape(_) if adds => fault(*shape, format!("{op} expects an object as its argument")),
        Wrong::Shape(_) => fault(*shape, format!("{op} only supports an object as its argument")),
        Wrong::Unknown(k) => {
            let more = match op {
                "$dateAdd" | "$dateSubtract" => ". Expected arguments are startDate, unit, amount, and optionally timezone.",
                "$dateTrunc" => ". Expected arguments are date, unit, and optionally, binSize, timezone, startOfWeek",
                _ => "",
            };
            fault(*unknown, format!("Unrecognized argument to {op}: {k}{more}"))
        }
        Wrong::Missing(_) if adds => fault(5166402, format!("{op} requires startDate, unit, and amount to be present")),
        Wrong::Missing(k) => fault(missing.iter().find(|m| m.0 == k).map_or(PARSE, |m| m.1), format!("Missing '{k}' parameter to {op}")),
    }
}

/// What constant arguments say. The others are none here and are worked out for each document.
#[derive(Default)]
struct Fixed {
    zone: Option<Zone>,
    unit: Option<Unit>,
    /// The first day of the week.
    monday: Option<i64>,
    format: Option<Format>,
    bin: Option<i64>,
}
/// The positions of these arguments for each operator, out of reach where there are none.
struct Places {
    unit: usize,
    monday: usize,
    zone: usize,
    format: usize,
}
const NONE: usize = 9999;
fn places(op: &str) -> Places {
    let p = Places { unit: NONE, monday: NONE, zone: 1, format: NONE };
    match op {
        "$dateToString" | "$dateFromString" => Places { zone: 2, format: 1, ..p },
        "$dateFromParts" => Places { zone: 0, ..p },
        "$dateAdd" | "$dateSubtract" => Places { unit: 1, zone: 3, ..p },
        "$dateDiff" => Places { unit: 2, monday: 4, zone: 3, ..p },
        "$dateTrunc" => Places { unit: 1, monday: 3, zone: 2, ..p },
        _ => p,
    }
}
/// Reads the constant arguments. An error in one matters even if there is no document, but not one in a format.
fn fix(c: Call) -> Ex {
    if c.args.iter().all(|a| a.constant().is_some()) {
        return c.fold();
    }
    let p = places(c.name());
    let given = |i: usize| c.constant(i).filter(|v| !v.is_nullish());
    let note = |e: Err| failed(e);
    let fixed = Fixed {
        unit: given(p.unit).and_then(|v| unit(c.name(), &v).map_err(note).ok()),
        monday: if p.monday == NONE || !c.has(p.monday) { Some(SUNDAY) } else { given(p.monday).and_then(|v| monday(c.name(), &v).map_err(note).ok()) },
        zone: if c.has(p.zone) { given(p.zone).and_then(|v| zone(c.name(), &v).map_err(note).ok()) } else { Some(Zone::Utc) },
        format: given(p.format).and_then(|v| format(c.name(), &v).ok()),
        bin: if c.name() == "$dateTrunc" && c.has(4) { given(4).and_then(|v| bin(c.name(), &v).map_err(note).ok()) } else { None },
    };
    c.keep(|| fixed);
    Ex::Call(Box::new(c))
}
fn read(op: &'static Op, e: &El, names: &[&'static str]) -> Res<Ex> {
    Ok(fix(named(op, e, names, wrong)?))
}
/// These take a date, or an object with a date and a time zone.
fn read_part(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t == DOC && iter(e.v).next().is_none_or(|x| !x.key.starts_with(b"$")) {
        let wrong = |op: &'static str, w: Wrong| match w {
            Wrong::Unknown(k) => fault(40535, format!("unrecognized option to {op}: \"{k}\"")),
            _ => fault(40539, format!("missing 'date' argument to {op}, provided: {op}: ")),
        };
        return named(op, e, &["date", "|", "timezone"], wrong).map(fix).map_err(|mut x| {
            if x.code == 40539 {
                x.msg += &json(e);
            }
            x
        });
    }
    if e.t == ARRAY && iter(e.v).count() != 1 {
        return err(40536, format!("{} accepts exactly one argument if given an array, but was given {}", op.name, iter(e.v).count()));
    }
    Ok(fix(Call::new(op, list(op.name, e, 1, 1)?)))
}

// ---- values of arguments ----

/// A time zone, unit, day or format for the current document. None is for null.
type Given<T> = Res<Option<T>>;
struct Args<'x, 'a> {
    f: &'a Call,
    c: &'x Ctx<'a>,
    fixed: &'a Fixed,
}
impl<'a> Args<'_, 'a> {
    fn new<'x>(f: &'a Call, c: &'x Ctx<'a>) -> Args<'x, 'a> {
        Args { f, c, fixed: f.keep(Fixed::default) }
    }
    fn value(&self, i: usize) -> Res<V<'a>> {
        self.f.args[i].eval(self.c)
    }
    fn of<T>(&self, i: usize, read: fn(&str, &El) -> Res<T>) -> Given<T> {
        let v = self.value(i)?;
        if v.is_nullish() { Ok(None) } else { read(self.f.name(), &v.el()).map(Some) }
    }
    #[inline]
    fn zone(&self, i: usize) -> Given<Zone> {
        match self.fixed.zone {
            None if self.f.has(i) => {
                let v = self.value(i).map_err(|e| named_zone(self.f.name(), e))?;
                match v.is_nullish() {
                    true => Ok(None),
                    _ if no_name_is_utc(self.f, &v.el()) => Ok(Some(Zone::Utc)),
                    _ => zone(self.f.name(), &v.el()).map(Some),
                }
            }
            None => Ok(Some(Zone::Utc)),
            z => Ok(z),
        }
    }
    #[inline]
    fn unit(&self, i: usize) -> Given<Unit> {
        if self.fixed.unit.is_some() { Ok(self.fixed.unit) } else { self.of(i, unit) }
    }
    fn monday(&self, i: usize) -> Given<i64> {
        match self.fixed.monday {
            None if self.f.has(i) => self.of(i, monday),
            None => Ok(Some(SUNDAY)),
            d => Ok(d),
        }
    }
}
fn zone(op: &str, v: &El) -> Res<Zone> {
    let zone = match v.as_str().filter(|_| v.t == STR) {
        Some(s) => Zone::get(s),
        None => err(40517, format!("timezone must evaluate to a string, found {}", type_name(v.t))),
    };
    zone.map_err(|e| named_zone(op, e))
}
/// Some operators say which argument an error is in.
fn named_zone(op: &str, e: Err) -> Err {
    if matches!(op, "$dateDiff" | "$dateTrunc") { e.inside(&format!("{op} parameter 'timezone' value parsing failed")) } else { e }
}
fn unit(op: &str, v: &El) -> Res<Unit> {
    match v.as_str().filter(|_| v.t == STR) {
        None => err(5439013, format!("{op} requires 'unit' to be a string, but got {}", type_name(v.t))),
        Some(s) => Unit::parse(s).map_err(|e| e.inside(&format!("{op} parameter 'unit' value parsing failed"))),
    }
}
fn bin(op: &str, v: &El) -> Res<i64> {
    match v.as_i64() {
        Some(n) if n > 0 => Ok(n),
        Some(n) => err(5439018, format!("{op} requires 'binSize' to be greater than 0, but got value {n}")),
        None => err(5439017, format!("{op} requires 'binSize' to be a 64-bit integer, but got value '{}' of type {}", show(v), type_name(v.t))),
    }
}
const SUNDAY: i64 = 6;
fn monday(op: &str, v: &El) -> Res<i64> {
    let Some(s) = v.as_str().filter(|_| v.t == STR) else { return err(5439015, format!("{op} requires 'startOfWeek' to be a string, but got {}", type_name(v.t))) };
    let days = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
    let day = days.iter().position(|d| s.eq_ignore_ascii_case(d) || s.eq_ignore_ascii_case(&d[..3]));
    day.map_or_else(|| err(5439016, format!("{op} parameter 'startOfWeek' value cannot be recognized as a day of a week: {s}")), |d| Ok(d as i64))
}
fn format(op: &str, v: &El) -> Res<Format> {
    let (code, letters) = if op == "$dateToString" { (18533, WRITE) } else { (40684, READ) };
    match v.as_str().filter(|_| v.t == STR) {
        Some(s) => Format::parse(s, letters),
        None => err(code, format!("{op} requires that 'format' be a string, found: {} with value {}", type_name(v.t), show(v))),
    }
}
/// Looks at the value of one argument by itself.
pub fn check(op: &str, i: usize, v: &El) -> Res<()> {
    let p = places(op);
    match (op, i) {
        _ if i == p.zone => zone(op, v).map(drop),
        _ if i == p.unit => unit(op, v).map(drop),
        _ if i == p.monday => monday(op, v).map(drop),
        _ if i == p.format => format(op, v).map(drop),
        ("$dateTrunc", 4) => bin(op, v).map(drop),
        ("$dateAdd" | "$dateSubtract", 2) => amount(op, v).map(drop),
        ("$dateToParts", 2) => iso8601(v).map(drop),
        ("$dateAdd" | "$dateSubtract", _) => start(op, v).map(drop),
        ("$dateDiff" | "$dateTrunc", _) => time(op, if op == "$dateTrunc" { "date" } else { ["startDate", "endDate"][i] }, v).map(drop),
        ("$dateFromParts", _) => whole(PARTS[i + 1], v).map(drop),
        _ => must_date(v).map(drop),
    }
}
/// What counts as a date.
pub fn to_date(e: &El) -> Option<i64> {
    match e.t {
        DATE => Some(e.millis()),
        OID => Some(i32::from_be_bytes([e.v[0], e.v[1], e.v[2], e.v[3]]) as i64 * 1000),
        TS => Some((rd64(e.v) >> 32) as i64 * 1000),
        _ => None,
    }
}
fn must_date(e: &El) -> Res<i64> {
    to_date(e).map_or_else(|| err(16006, format!("can't convert from BSON type {} to Date", type_name(e.t))), Ok)
}

// ---- parts of dates ----

#[inline]
fn local<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<Option<Local>> {
    let a = Args::new(f, c);
    let v = a.value(0)?;
    if v.is_nullish() {
        return Ok(None);
    }
    let ms = must_date(&v.el())?;
    Ok(a.zone(1)?.map(|z| Local::new(ms, &z)))
}
#[inline]
fn part<'a>(f: &'a Call, c: &Ctx<'a>, get: fn(&Local) -> i64) -> Res<V<'a>> {
    settle(f, c, local(f, c).map(|t| t.map_or(V::null(), |t| V::i32(get(&t) as i32))))
}
fn iso8601(v: &El) -> Res<bool> {
    if v.t == BOOL { Ok(v.truthy()) } else { err(40521, format!("iso8601 must evaluate to a bool, found {}", type_name(v.t))) }
}
fn to_parts<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let a = Args::new(f, c);
    let v = a.value(0)?;
    let Some(z) = a.zone(1)? else { return Ok(V::null()) };
    let iso = match a.value(2)? {
        _ if !f.has(2) => Some(false),
        x if x.is_nullish() => None,
        x => Some(iso8601(&x.el())?),
    };
    let (Some(iso), false) = (iso, v.is_nullish()) else { return Ok(V::null()) };
    let t = Local::new(must_date(&v.el())?, &z);
    let mut o = Vec::with_capacity(128);
    let at = o.begin();
    let day = if iso {
        let (y, w) = t.iso_week();
        [("isoWeekYear", y), ("isoWeek", w), ("isoDayOfWeek", t.iso_weekday())]
    } else {
        let (y, m, d) = civil(t.day);
        [("year", y), ("month", m), ("day", d)]
    };
    for (k, n) in day.into_iter().chain([("hour", t.hour()), ("minute", t.minute()), ("second", t.second()), ("millisecond", t.ms as i64)]) {
        o.i32(k, n as i32);
    }
    o.end(at);
    Ok(V::own(DOC, o))
}

// ---- dates from parts ----

const PARTS: &[&str] = &["|", "timezone", "year", "month", "day", "isoWeekYear", "isoWeek", "isoDayOfWeek", "hour", "minute", "second", "millisecond"];
fn read_from_parts(op: &'static Op, e: &El) -> Res<Ex> {
    let c = named(op, e, PARTS, wrong)?;
    let any = |r: std::ops::RangeInclusive<usize>| r.into_iter().any(|i| c.has(i));
    match (c.has(1), c.has(4)) {
        (false, false) => err(40516, format!("{} requires either 'year' or 'isoWeekYear' to be present", op.name)),
        (true, _) if any(4..=6) => err(40489, format!("{} does not allow mixing natural dates with ISO dates", op.name)),
        (_, true) if any(1..=3) => err(40525, format!("{} does not allow mixing ISO dates with natural dates", op.name)),
        _ => Ok(fix(c)),
    }
}
fn whole(name: &str, v: &El) -> Res<i64> {
    v.as_i64().map_or_else(|| err(40515, format!("'{name}' must evaluate to an integer, found {} with value {}", type_name(v.t), show(v))), Ok)
}
fn from_parts<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let a = Args::new(f, c);
    let first = if f.has(4) { 4 } else { 1 };
    let mut p = [1, 1, 1, 0, 0, 0, 0];
    let mut z = Zone::Utc;
    // the time comes first, then the zone
    for at in [3, 4, 5, 6, 0, 1, 2] {
        let i = if at < 3 { first + at } else { at + 4 };
        if at == 0 {
            match a.zone(0)? {
                Some(zone) => z = zone,
                None => return Ok(V::null()),
            }
        }
        if !f.has(i) {
            continue;
        }
        let v = a.value(i)?;
        if v.is_nullish() {
            return Ok(V::null());
        }
        p[at] = whole(PARTS[i + 1], &v.el())?;
    }
    for (n, i) in p[1..5].iter().zip([first + 1, first + 2, 7, 8]) {
        if i16::try_from(*n).is_err() {
            return err(31034, format!("'{}' must evaluate to a value in the range [-32768, 32767]; value {n} is not in range", PARTS[i + 1]));
        }
    }
    if !(1..=9999).contains(&p[0]) {
        return err(if first == 4 { 31095 } else { 40523 }, format!("'{}' must evaluate to an integer in the range 1 to 9999, found {}", PARTS[first + 1], p[0]));
    }
    let [y, m, d, h, min, s, ms] = p;
    let day = if first == 4 { date::iso_year(y) + (m - 1) * 7 } else { date::days(y, m, 1) } + d - 1;
    // MongoDB counts in millionths
    let local = (day * 86_400 + h * 3600 + min * 60).checked_add(s).filter(|_| ms.checked_mul(1000).is_some());
    let ms = local.and_then(|s| z.to_utc_late(s).checked_mul(1000)?.checked_add(ms));
    ms.map_or_else(|| err(DURATION_OVERFLOW, "Overflow casting from a lower-precision duration to a higher-precision duration"), |ms| Ok(V::date(ms)))
}

// ---- text ----

fn to_string<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let a = Args::new(f, c);
    let given = if f.has(1) && a.fixed.format.is_none() { a.of(1, format)? } else { None };
    let zone = a.zone(2)?;
    let v = a.value(0)?;
    if v.is_nullish() {
        return if f.has(3) { a.value(3) } else { Ok(V::null()) };
    }
    let Some(z) = zone else { return Ok(V::null()) };
    let format = match (&a.fixed.format, &given) {
        (Some(f), _) | (_, Some(f)) => f,
        _ if f.has(1) => return Ok(V::null()),
        _ => Format::usual(&z),
    };
    let t = Local::new(must_date(&v.el())?, &z);
    let mut o = Vec::with_capacity(40);
    o.extend_from_slice(&[0; 4]);
    format.write(&t, &mut o)?;
    Ok(text(o))
}
/// Makes a string of what stands after 4 bytes for its length.
pub fn text(mut o: Vec<u8>) -> V<'static> {
    crate::language::ops::end_text(0, &mut o);
    V::own(STR, o)
}
fn from_string<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let a = Args::new(f, c);
    let given = if f.has(1) && a.fixed.format.is_none() { a.of(1, format)? } else { None };
    let zone = a.zone(2)?;
    let v = a.value(0)?;
    if v.is_nullish() {
        return if f.has(4) { a.value(4) } else { Ok(V::null()) };
    }
    if v.t != STR {
        if f.has(3) {
            return a.value(3);
        }
        return err(CONVERSION_FAILURE, format!("$dateFromString requires that 'dateString' be a string, found: {} with value {}", type_name(v.t), show(&v.el())));
    }
    let format = a.fixed.format.as_ref().or(given.as_ref());
    let Some(z) = zone.filter(|_| format.is_some() || !f.has(1)) else { return Ok(V::null()) };
    match date_text::read(v.el().str_bytes(), format, &z) {
        Ok(ms) => Ok(V::date(ms)),
        Err(e) if e.code == CONVERSION_FAILURE && f.has(3) => a.value(3),
        Err(e) => Err(e),
    }
}

// ---- arithmetic ----

fn start(op: &str, v: &El) -> Res<i64> {
    to_date(v).map_or_else(|| err(5166403, format!("{op} requires startDate to be convertible to a date")), Ok)
}
fn amount(op: &str, v: &El) -> Res<i64> {
    v.as_i64().map_or_else(|| err(5166405, format!("{op} expects integer amount of time units")), Ok)
}
fn add<'a>(f: &'a Call, c: &Ctx<'a>, less: bool) -> Res<V<'a>> {
    let a = Args::new(f, c);
    let from = a.value(0)?;
    if from.is_nullish() {
        return Ok(V::null());
    }
    let Some(unit) = a.unit(1)? else { return Ok(V::null()) };
    let many = a.value(2)?;
    if many.is_nullish() {
        return Ok(V::null());
    }
    let Some(z) = a.zone(3)? else { return Ok(V::null()) };
    let ms = start(f.name(), &from.el())?;
    let mut n = amount(f.name(), &many.el())?;
    if less {
        n = match n.checked_neg() {
            Some(n) => n,
            None => return err(6045000, format!("invalid {} 'amount' parameter value: {n}", f.name())),
        };
    }
    Ok(V::date(date::add(ms, unit, n, &z)?))
}
/// A date for $dateDiff and $dateTrunc.
fn time(op: &str, name: &str, v: &El) -> Res<i64> {
    to_date(v).map_or_else(|| err(5166307, format!("{op} requires '{name}' to be a date, but got {}", type_name(v.t))), Ok)
}
fn diff<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let a = Args::new(f, c);
    let (from, to) = (a.value(0)?, a.value(1)?);
    if from.is_nullish() || to.is_nullish() {
        return Ok(V::null());
    }
    let Some(unit) = a.unit(2)? else { return Ok(V::null()) };
    let monday = if unit == Unit::Week { a.monday(4)? } else { Some(SUNDAY) };
    let Some(monday) = monday else { return Ok(V::null()) };
    let Some(z) = a.zone(3)? else { return Ok(V::null()) };
    let (x, y) = (time("$dateDiff", "startDate", &from.el())?, time("$dateDiff", "endDate", &to.el())?);
    Ok(V::i64(date::diff(x, y, unit, &z, monday)?))
}
/// The milliseconds of the unit in which a $dateDiff counts, if it is one that begins at the same moments everywhere and nothing else is asked for.
pub fn span(f: &Call) -> Option<i64> {
    if f.name() != "$dateDiff" || f.has(3) || f.has(4) {
        return None;
    }
    let v = f.constant(2).filter(|v| v.t == STR)?;
    Some(match v.as_str()? {
        "millisecond" => 1,
        "second" => 1000,
        "minute" => 60_000,
        "hour" => 3_600_000,
        "day" => 86_400_000,
        _ => return None,
    })
}
fn trunc<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let a = Args::new(f, c);
    let v = a.value(0)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    let size = match a.fixed.bin {
        None if f.has(4) => a.of(4, bin)?,
        None => Some(1),
        n => n,
    };
    let Some(size) = size else { return Ok(V::null()) };
    let Some(unit) = a.unit(1)? else { return Ok(V::null()) };
    let monday = if unit == Unit::Week { a.monday(3)? } else { Some(SUNDAY) };
    let Some(monday) = monday else { return Ok(V::null()) };
    let Some(z) = a.zone(2)? else { return Ok(V::null()) };
    Ok(V::date(date::trunc(time("$dateTrunc", "date", &v.el())?, unit, size, &z, monday)?))
}

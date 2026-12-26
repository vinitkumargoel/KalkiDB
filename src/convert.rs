//! Values as values of another type, the way $convert and its short forms do it.
use crate::bson::*;
use crate::convert_bin::{self, Format};
use crate::date_format::put_iso;
use crate::date_ops::{text, to_date};
use crate::date_text;
use crate::dec::Dec;
use crate::err::*;
use crate::json_text;
use crate::show::{dec_string, general, put_f64, put_int};
use crate::zone::Zone;
use std::io::Write as _;

/// The type to convert to, and how.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct How {
    pub to: u8,
    /// The subtype of binary data.
    pub sub: u8,
    pub base: Option<u32>,
    pub format: Option<Format>,
    /// Do bytes of numbers start with the highest one?
    pub big: bool,
}
impl How {
    pub const fn to(to: u8) -> How {
        How { to, sub: 0, base: None, format: None, big: false }
    }
}

/// MongoDB says this for its short forms too.
pub const NO_ERROR: &str = "in $convert with no onError value";
/// The code of values that cannot be converted, which are what onError is for.
pub const FAILED: i32 = 241;
pub fn failed<T>(msg: impl Into<String>) -> Res<T> {
    err(FAILED, msg)
}
/// The value as another type. It is neither null nor missing.
#[inline]
pub fn convert<'a>(v: V<'a>, how: &How) -> Res<V<'a>> {
    let e = v.el();
    Ok(match (how.to, v.t) {
        (BOOL, _) => V::bool(!e.is_num() && v.t != BOOL || e.truthy()),
        (STR | DOUBLE | OID | DATE | I32 | I64 | DEC, t) if t == how.to => return Ok(v),
        (STR, _) => string(&e, how)?,
        (I32 | I64, _) => {
            let i = long(&e, how)?;
            if how.to == I64 {
                V::i64(i)
            } else {
                V::i32(i32::try_from(i).or_else(|_| overflow(&if v.t == DEC { dec_string(e.v) } else { String::new() }))?)
            }
        }
        (DOUBLE, _) => V::f64(double(&e, how)?),
        (DEC, STR) if how.base.is_none() => V::dec(read_dec(e.str_bytes())?),
        (DEC, DOUBLE) => V::dec(decimal(e.as_f64())),
        (DEC, I32 | I64 | BOOL | DATE | STR) => V::dec(Dec::int(long(&e, how)?)),
        (DATE, STR) => V::date(date_text::read(e.str_bytes(), None, &Zone::Utc)?),
        (DATE, I64 | DOUBLE | DEC) => V::date(long(&e, how)?),
        (DATE, _) => V::date(to_date(&e).map_or_else(|| unsupported(v.t, DATE), Ok)?),
        (OID, STR) => V::new(OID, &object_id(e.str_bytes())?),
        (BIN, _) => convert_bin::make(&e, how)?,
        (ARRAY, BIN) => convert_bin::array(&e, how.big)?,
        (ARRAY | DOC, STR) => json_text::read(e.str_bytes(), how.to)?,
        (to, t) => return unsupported(t, to),
    })
}
/// A double as a decimal of 15 digits.
fn decimal(d: f64) -> Dec {
    if !d.is_finite() || d.fract() == 0.0 {
        return Dec::from_f64(d);
    }
    // d.dddddddddddddde-x, straight from the stack
    let mut text = [0u8; 32];
    let mut rest = &mut text[..];
    if write!(rest, "{:.14e}", d.abs()).is_err() {
        return Dec::from_f64(d);
    }
    let left = rest.len();
    let text = &text[..32 - left];
    let digits = |b: &[u8]| b.iter().filter(|c| c.is_ascii_digit()).fold(0, |n, c| n * 10 + (c - b'0') as u64);
    let exp = digits(&text[17..]) as i32;
    Dec::Num { neg: d < 0.0, coef: digits(&text[..16]) as u128, exp: if text[17] == b'-' { -exp } else { exp } - 14 }
}
pub fn unsupported<T>(from: u8, to: u8) -> Res<T> {
    failed(format!("Unsupported conversion from {} to {} {NO_ERROR}", type_name(from), type_name(to)))
}
fn overflow<T>(what: &str) -> Res<T> {
    failed(format!("Conversion would overflow target type {NO_ERROR}: {what}"))
}
fn string(e: &El, how: &How) -> Res<V<'static>> {
    if e.t == BIN && how.format.is_none() {
        return convert_bin::no_format(e.t, STR);
    }
    let mut o = Vec::with_capacity(32);
    o.extend_from_slice(&[0; 4]);
    match (e.t, how.base) {
        (BIN, _) => convert_bin::put_text(e, how.format.unwrap_or(Format::Auto), &mut o)?,
        (I32 | I64, base) => put_int(e.as_i64().unwrap_or(0), base.unwrap_or(10), &mut o),
        (DOUBLE | DEC, Some(base)) => match e.as_i64().and_then(|i| i32::try_from(i).ok()) {
            Some(i) => put_int(i as i64, base, &mut o),
            None => return failed(format!("Base conversion is not supported for non-integers {NO_ERROR}: ")),
        },
        _ => put_text(e, &mut o)?,
    }
    Ok(text(o))
}
/// A value of any type as text.
pub fn put_text(e: &El, o: &mut Vec<u8>) -> Res<()> {
    match e.t {
        STR | SYMBOL | CODE => o.extend_from_slice(e.str_bytes()),
        I32 | I64 => put_int(e.as_i64().unwrap_or(0), 10, o),
        DOUBLE => put_f64(e.as_f64(), o),
        DATE => put_iso(e.millis(), o)?,
        OID => convert_bin::put_hex(e.v, b"0123456789abcdef", o),
        BIN => convert_bin::put_text(e, Format::Auto, o)?,
        ARRAY | DOC => json_text::write(e, o)?,
        REGEX => {
            let i = nul(e.v).unwrap_or(0);
            for part in [b"/", &e.v[..i], b"/", &e.v[i + 1..e.v.len() - 1]] {
                o.extend_from_slice(part);
            }
        }
        CODEWS => {
            let n = 8 + rd32(&e.v[4..]) as usize;
            for part in [b"CodeWScope(\"", &e.v[8..n - 1], b"\", ", crate::show::json(&El { t: DOC, key: b"", v: &e.v[n..] }).as_bytes(), b")"] {
                o.extend_from_slice(part);
            }
        }
        DBPTR => {
            let n = e.v.len() - 12;
            for part in [b"DBRef(\"", &e.v[4..n - 1], b"\", "] {
                o.extend_from_slice(part);
            }
            convert_bin::put_hex(&e.v[n..], b"0123456789abcdef", o);
            o.push(b')');
        }
        _ => o.extend_from_slice(crate::show::json(e).as_bytes()),
    }
    Ok(())
}

// ---- numbers ----

fn long(e: &El, how: &How) -> Res<i64> {
    let nan = || failed(format!("Attempt to convert NaN value to integer type {NO_ERROR}"));
    let infinite = || failed(format!("Attempt to convert infinity value to integer type {NO_ERROR}"));
    match e.t {
        I32 | I64 => Ok(e.as_i64().unwrap_or(0)),
        BOOL => Ok(e.v[0] as i64),
        DATE if how.to != I32 => Ok(e.millis()),
        DOUBLE => {
            let d = e.as_f64();
            let fits = if how.to == I32 { (-2147483648.0..=2147483647.0).contains(&d) } else { (-9223372036854775808.0..9223372036854775808.0).contains(&d) };
            match d {
                _ if fits => Ok(d as i64),
                _ if d.is_nan() => nan(),
                _ if d.is_infinite() => infinite(),
                _ => overflow(&general(d, 6)),
            }
        }
        DEC => match (e.as_dec(), e.as_dec().to_i64()) {
            (_, Some((i, _))) => Ok(i),
            (Dec::Nan, _) => nan(),
            (Dec::Inf(_), _) => infinite(),
            _ => overflow(&dec_string(e.v)),
        },
        STR => {
            let s = e.str_bytes();
            let i = no_hex(s).and_then(|()| read_int(s, how.base.unwrap_or(10)).or_else(|why| unread(s, why)))?;
            // MongoDB reads a long first only if there is a base
            if how.to == I32 && how.base.is_none() && i32::try_from(i).is_err() { unread(s, "Overflow") } else { Ok(i) }
        }
        BIN if how.to != DATE && how.to != DEC => convert_bin::long(e, how),
        _ => unsupported(e.t, how.to),
    }
}
fn double(e: &El, how: &How) -> Res<f64> {
    match e.t {
        STR if how.base.is_none() => {
            let s = e.str_bytes();
            no_hex(s)?;
            read_f64(s).or_else(|why| unread(s, why))
        }
        DEC => {
            let d = e.as_f64();
            // no double below the normal ones is exact with so few digits
            let lost = d.is_infinite() || d.abs() < f64::MIN_POSITIVE;
            if lost && !e.as_dec().is_zero() && !matches!(e.as_dec(), Dec::Inf(_)) { overflow(&dec_string(e.v)) } else { Ok(d) }
        }
        BIN => convert_bin::double(e, how.big),
        _ => Ok(long(e, how)? as f64),
    }
}

// ---- reading numbers ----

fn unread<T>(s: &[u8], why: &str) -> Res<T> {
    failed(format!("Failed to parse number '{}' {NO_ERROR}: {why}", String::from_utf8_lossy(s)))
}
fn no_hex(s: &[u8]) -> Res<()> {
    if s.starts_with(b"0x") || s.starts_with(b"0X") { failed(format!("Illegal hexadecimal input {NO_ERROR}: {}", String::from_utf8_lossy(s))) } else { Ok(()) }
}
/// A number, or why there is none.
pub type Read<T> = Result<T, &'static str>;
fn read_int(s: &[u8], base: u32) -> Read<i64> {
    let (neg, digits) = match s {
        [b'-', d @ ..] => (true, d),
        [b'+', d @ ..] => (false, d),
        d => (false, d),
    };
    // the caller has refused this at the start, so here it stands after a sign
    let digits = if base == 16 { digits.strip_prefix(b"0x").or(digits.strip_prefix(b"0X")).unwrap_or(digits) } else { digits };
    if digits.is_empty() {
        return Err("No digits");
    }
    let mut n = 0i64;
    for c in digits {
        let Some(d) = (*c as char).to_digit(base) else { return Err("Did not consume whole string.") };
        // the lowest long has no opposite
        let next = n.checked_mul(base as i64).and_then(|n| if neg { n.checked_sub(d as i64) } else { n.checked_add(d as i64) });
        n = next.ok_or("Overflow")?;
    }
    Ok(n)
}
pub fn read_f64(s: &[u8]) -> Read<f64> {
    if s.is_empty() {
        return Err("Empty string");
    }
    if s[0].is_ascii_whitespace() || s[0] == 0x0B {
        return Err("Leading whitespace");
    }
    let t = s.strip_prefix(b"+").unwrap_or(s);
    if t.starts_with(b"+") {
        return Err("Invalid number");
    }
    let (neg, t) = t.strip_prefix(b"-").map_or((false, t), |t| (true, t));
    let (d, n) = match t.first() {
        Some(b'i' | b'I' | b'n' | b'N') => named_f64(t)?,
        Some(b'0') if t.len() > 1 && t[1] | 0x20 == b'x' => hex_f64(&t[2..]).map_or((0.0, 1), |(d, n)| (d, n + 2)),
        _ => decimal_f64(t)?,
    };
    if d.is_infinite() && t[0].is_ascii_digit() {
        return Err("Out of range");
    }
    if n < t.len() {
        return Err("Did not consume whole string");
    }
    Ok(if neg { -d } else { d })
}
/// A number that starts this text, and where it ends.
fn decimal_f64(t: &[u8]) -> Read<(f64, usize)> {
    let digits = |from: usize| t[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let whole = digits(0);
    let part = if t.get(whole) == Some(&b'.') { digits(whole + 1) } else { 0 };
    if whole + part == 0 {
        return Err("Invalid number");
    }
    let mut n = whole + if t.get(whole) == Some(&b'.') { part + 1 } else { 0 };
    let mantissa = &t[..n];
    if matches!(t.get(n), Some(b'e' | b'E')) {
        let sign = matches!(t.get(n + 1), Some(b'+' | b'-')) as usize;
        let e = digits(n + 1 + sign);
        n += if e > 0 { 1 + sign + e } else { 0 };
    }
    let d = std::str::from_utf8(&t[..n]).ok().and_then(|s| s.parse::<f64>().ok()).ok_or("Invalid number")?;
    let lost = d == 0.0 && mantissa.iter().any(|c| (b'1'..=b'9').contains(c));
    if d.is_infinite() || lost { Err("Out of range") } else { Ok((d, n)) }
}
fn named_f64(t: &[u8]) -> Read<(f64, usize)> {
    let is = |name: &str| t.get(..name.len()).is_some_and(|t| t.eq_ignore_ascii_case(name.as_bytes()));
    if is("infinity") {
        return Ok((f64::INFINITY, 8));
    }
    if is("inf") {
        return Ok((f64::INFINITY, 3));
    }
    if !is("nan") {
        return Err("Invalid number");
    }
    // C takes any word in brackets after it
    let word = t[3..].strip_prefix(b"(").map_or(0, |w| w.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_').count() + 1);
    Ok((f64::NAN, if word > 0 && t.get(3 + word) == Some(&b')') { word + 4 } else { 3 }))
}
/// The digits after 0x, which C's reader takes when there is a sign before them.
fn hex_f64(t: &[u8]) -> Option<(f64, usize)> {
    let (mut m, mut e, mut n, mut some, mut point) = (0u64, 0i32, 0, false, false);
    for c in t {
        match (*c as char).to_digit(16) {
            Some(d) => {
                some = true;
                if m >> 60 == 0 {
                    m = m << 4 | d as u64;
                    e -= 4 * point as i32;
                } else {
                    // what no longer fits only matters for rounding
                    m |= (d > 0) as u64;
                    e += 4 * !point as i32;
                }
            }
            None if *c == b'.' && !point => point = true,
            None => break,
        }
        n += 1;
    }
    if let Some(p) = t.get(n).filter(|c| **c | 0x20 == b'p').and(t.get(n + 1..)) {
        let len = p.iter().skip(1).take_while(|c| c.is_ascii_digit()).count() + p.first().is_some_and(|c| c.is_ascii_digit() || matches!(c, b'+' | b'-')) as usize;
        if let Some(by) = std::str::from_utf8(&p[..len]).ok().and_then(|s| s.parse::<i32>().ok()) {
            e = e.saturating_add(by);
            n += 1 + len;
        }
    }
    let (half, rest) = (e.clamp(-4000, 4000) / 2, e.clamp(-4000, 4000) - e.clamp(-4000, 4000) / 2);
    if m == 0 {
        return some.then_some((0.0, n));
    }
    some.then(|| (m as f64 * 2f64.powi(half) * 2f64.powi(rest), n))
}
pub fn read_dec(s: &[u8]) -> Res<Dec> {
    no_hex(s)?;
    if s.is_empty() {
        return unread(s, "Empty string");
    }
    let Some((t, e)) = std::str::from_utf8(s).ok().map(|t| (t, t.split_once(['e', 'E']))) else { return unread(s, "Failed to parse string to decimal") };
    let (m, e) = e.unwrap_or((t, "0"));
    let digits = |m: &str| m.bytes().any(|c| c.is_ascii_digit());
    let zero = !m.bytes().any(|c| (b'1'..=b'9').contains(&c));
    let exp = e.strip_prefix(['+', '-']).unwrap_or(e);
    if exp.is_empty() || !exp.bytes().all(|c| c.is_ascii_digit()) {
        return unread(s, "Failed to parse string to decimal");
    }
    // an exponent with too many digits for a number is as good as one that is only far too large
    let e = e.parse::<i32>().unwrap_or(if e.starts_with('-') { -1_000_000 } else { 1_000_000 }).clamp(-1_000_000, 1_000_000);
    let d = if exp.len() < 7 && m.len() <= 34 { Dec::parse(t) } else { Dec::parse(&format!("{}e{e}", cut(m))) };
    let Some(d) = d else { return unread(s, "Failed to parse string to decimal") };
    if !digits(m) || zero {
        return Ok(d);
    }
    if matches!(d, Dec::Inf(_)) {
        return unread(s, "Conversion from string to decimal would overflow");
    }
    if e < -6000 && loses(m, e) { unread(s, "Conversion from string to decimal would underflow") } else { Ok(d) }
}
/// The same digits with zeros after the first 34 that count: MongoDB does not round here.
fn cut(m: &str) -> String {
    let mut left = 34;
    let digit = |c: char| match c {
        '0' if left == 34 => '0',
        '0'..='9' if left == 0 => '0',
        '0'..='9' => {
            left -= 1;
            c
        }
        c => c,
    };
    m.chars().map(digit).collect()
}
/// Is this number so small that not all of its digits can be kept?
fn loses(m: &str, e: i32) -> bool {
    let digits = || m.bytes().filter(u8::is_ascii_digit);
    let below = m.split_once('.').map_or(0, |(_, b)| b.len()) as i32;
    let last = e - below + digits().rev().take_while(|c| *c == b'0').count() as i32;
    let first = e - below + digits().skip_while(|c| *c == b'0').count() as i32 - 1;
    last < -6176 && first < -6143
}
fn object_id(s: &[u8]) -> Res<[u8; 12]> {
    let wrong = |why: String| failed(format!("Failed to parse objectId '{}' {NO_ERROR}: {why}", String::from_utf8_lossy(s)));
    if s.len() != 24 {
        return wrong(format!("Invalid string length for parsing to OID, expected 24 but found {}", s.len()));
    }
    let mut o = [0; 12];
    match convert_bin::unhex(s, &mut o) {
        Ok(()) => Ok(o),
        Err(c) => wrong(format!("Invalid character found in hex string: {}", String::from_utf8_lossy(&[c]))),
    }
}

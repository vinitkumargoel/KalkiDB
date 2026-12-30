//! Values as text: for $toString, for messages and for explain.
use crate::types::bson::*;
use crate::types::convert_bin::{put_hex, put_uuid};
use crate::types::date_format::iso;
use crate::types::dec::Dec;
use std::fmt::Write as _;
use std::io::Write as _;

pub fn fmt_f64(d: f64) -> String {
    let mut o = Vec::new();
    put_f64(d, &mut o);
    String::from_utf8(o).unwrap_or_default()
}
/// Writes the shortest text that is read as the same double.
pub fn put_f64(d: f64, o: &mut Vec<u8>) {
    let a = d.abs();
    if a < 1e15 && a == a.trunc() {
        if d.is_sign_negative() {
            o.push(b'-');
        }
        return put_int(a as i64, 10, o);
    }
    if !d.is_finite() {
        return o.extend_from_slice(if d.is_nan() { b"NaN" } else if d > 0.0 { b"Infinity" } else { b"-Infinity" });
    }
    let start = o.len();
    // writing to a vector cannot fail
    if (1e-4..1e16).contains(&a) {
        let _ = write!(o, "{d}");
        let part = o[start..].iter().rev().position(|c| *c == b'.').unwrap_or(0);
        return even(a, part as i32, o.last_mut());
    }
    let _ = write!(o, "{d:e}");
    let e = o.iter().rposition(|c| *c == b'e').unwrap_or(0);
    let exp = String::from_utf8_lossy(&o[e + 1..]).parse::<i32>().unwrap_or(0);
    let part = o[start..e].iter().rev().position(|c| *c == b'.').unwrap_or(0);
    even(a, part as i32 - exp, o.get_mut(e - 1));
    put_exponent(o);
}
/// Of two texts that are as short and as near, Rust takes the higher one and MongoDB the one with an even last digit.
/// `places` is how many digits there are after the point; it is negative if the last ones before it are missing.
fn even(a: f64, places: i32, last: Option<&mut u8>) {
    let Some(last) = last.filter(|c| **c % 2 == 1) else { return };
    let bits = a.to_bits();
    let zeros = (bits & ((1 << 52) - 1) | 1 << 52).trailing_zeros() as i32;
    // the number is an odd one times two to this
    let power = (bits >> 52) as i32 - 1075 + zeros;
    // a half of the last digit has one place more, and so one more power of two below it
    // below a power of two doubles are closer together, so that the lower text may be another one's
    if power != -places - 1 || 10f64.powi(-places) > a - f64::from_bits(bits - 1) {
        return;
    }
    let half = match 10u128.checked_pow(places.unsigned_abs()) {
        _ if places >= 0 => true,
        Some(unit) if a < 1e38 => a as u128 % unit == unit / 2,
        _ => false,
    };
    *last -= half as u8;
}
/// 1.5e-07: at least two digits, and always a sign.
fn put_exponent(o: &mut Vec<u8>) {
    let e = o.iter().rposition(|c| *c == b'e').unwrap_or(0) + 1;
    if o[e] != b'-' {
        o.insert(e, b'+');
    }
    if o.len() == e + 2 {
        o.insert(e + 1, b'0');
    }
}
/// Writes an integer in a base up to 16.
pub fn put_int(i: i64, base: u32, o: &mut Vec<u8>) {
    let (mut b, mut at) = ([0; 65], 65);
    let mut n = i.unsigned_abs();
    loop {
        at -= 1;
        // a division by a known number is much faster
        let digit = if base == 10 { n % 10 } else { n % base as u64 };
        n = if base == 10 { n / 10 } else { n / base as u64 };
        b[at] = b"0123456789ABCDEF"[digit as usize];
        if n == 0 {
            break;
        }
    }
    if i < 0 {
        at -= 1;
        b[at] = b'-';
    }
    o.extend_from_slice(&b[at..]);
}
/// Decimal128 as text, exactly.
pub fn dec_string(v: &[u8]) -> String {
    let (sign, coef, exp) = match Dec::read(v) {
        Dec::Nan => return "NaN".into(),
        Dec::Inf(neg) => return if neg { "-Infinity".into() } else { "Infinity".into() },
        Dec::Num { neg, coef, exp } => (if neg { "-" } else { "" }, coef, exp),
    };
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
        OID => crate::base::hash::hex(e.v),
        DATE => iso(e.millis(), "Z")?,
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
    let mut s = String::with_capacity(32);
    _ = write!(s, "{d:.*e}", digits - 1);
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    let trim = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if !(-4..digits as i32).contains(&e) {
        return format!("{}e{}{:02}", trim(m), if e < 0 { '-' } else { '+' }, e.abs());
    }
    // the same digits with the point elsewhere
    let mut o = String::with_capacity(32);
    if d.is_sign_negative() {
        o.push('-');
    }
    if e < 0 {
        o.push_str(&"0.0000"[..(1 - e) as usize]);
    }
    for (i, c) in m.chars().filter(char::is_ascii_digit).enumerate() {
        if i as i32 == e + 1 && e >= 0 {
            o.push('.');
        }
        o.push(c);
    }
    trim(&o)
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
            let mut u = Vec::with_capacity(36);
            put_uuid(e.v[5..].try_into().unwrap(), &mut u);
            format!("UUID(\"{}\")", String::from_utf8_lossy(&u))
        }
        BIN => {
            let (n, dots) = if e.v.len() > 5 + 80 { (70, "...") } else { (80, "") };
            let mut h = vec![];
            put_hex(&e.v[5..e.v.len().min(5 + n)], b"0123456789ABCDEF", &mut h);
            format!("BinData({}, {}{dots})", e.v[4], String::from_utf8_lossy(&h))
        }
        CODE => cut(e.str_bytes(), 79, 70),
        TS => format!("Timestamp({}, {})", rd64(e.v) >> 32, rd64(e.v) as u32),
        CODEWS => {
            let (code, scope) = code_of(e);
            o.push_str("CodeWScope( ");
            o.push_str(&head(code));
            o.push_str(", ");
            write_json(&scope, o);
            ")".into()
        }
        MINKEY => "MinKey".into(),
        MAXKEY => "MaxKey".into(),
        _ => to_string(e).unwrap_or_else(|| type_name(e.t).into()),
    };
    o.push_str(&s);
}

/// A computed value as errors show it.
pub fn computed(e: &El) -> String {
    let list = |names: bool, open: &str, close: &str| {
        let one = |x: El| if names { format!("{}: {}", String::from_utf8_lossy(x.key), computed(&x)) } else { computed(&x) };
        format!("{open}{}{close}", e.items().map(one).collect::<Vec<_>>().join(", "))
    };
    match e.t {
        MISSING => "MISSING".into(),
        DOC => list(true, "{", "}"),
        ARRAY => list(false, "[", "]"),
        STR => format!("\"{}\"", String::from_utf8_lossy(e.str_bytes())),
        DOUBLE => general(e.as_f64(), 6),
        DATE | OID => to_string(e).unwrap_or("illegal date".into()),
        BIN => format!("BinData({}, \"{}\")", e.v[4], e.v[5..].iter().map(|b| format!("{b:02X}")).collect::<String>()),
        CODE => format!("Code(\"{}\")", String::from_utf8_lossy(e.str_bytes())),
        _ => json(e),
    }
}

#[cfg(test)]
mod tests {
    use super::dec_string;
    #[test]
    fn a_decimal_reads_as_it_counts() {
        // more than 34 digits count as zero, in comparisons and so in text
        let large = (6176u128 << 113 | (10u128.pow(34) + 5)).to_le_bytes();
        assert_eq!(dec_string(&large), "0");
        let negative = (1u128 << 127 | 6174u128 << 113 | 10u128.pow(34)).to_le_bytes();
        assert_eq!(dec_string(&negative), "-0.00");
    }
    #[test]
    fn decimals_print_as_before() {
        for text in ["0", "-0", "1", "-1.50", "0.000001234", "1E-7", "1E+3", "-1.23E+40", "9.999999999999999999999999999999999E+6144", "1E-6176", "NaN", "Infinity", "-Infinity", "9999999999999999999999999999999999"] {
            assert_eq!(dec_string(&crate::types::dec::Dec::parse(text).unwrap().bytes()), text);
        }
    }
}

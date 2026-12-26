//! Values as text: for $toString, for messages and for explain.
use crate::bson::*;
use crate::date::{self, Zone};
use std::fmt::Write as _;

pub fn fmt_f64(d: f64) -> String {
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

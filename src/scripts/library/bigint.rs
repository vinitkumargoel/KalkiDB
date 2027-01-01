//! BigInt for scripts.
use crate::scripts::library::Class;
use crate::scripts::number_text;
use crate::scripts::parse::lex;
use crate::scripts::vm::value::Args;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::{Js, R};

/// A whole number written like 12, 0x1f or 12n.
pub fn read_big(s: &str) -> Option<i128> {
    let s = s.trim_matches(lex::space);
    let (neg, t) = match s.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let base = match t.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 10,
    };
    let digits = if base == 10 { t } else { &t[2..] };
    if digits.is_empty() {
        return s.is_empty().then_some(0);
    }
    if digits.starts_with(['+', '-']) {
        return None;
    }
    i128::from_str_radix(digits, base).ok().map(|n| if neg { -n } else { n })
}
pub(super) fn to_big(js: &mut Js, v: Val) -> R<Val> {
    match js.primitive(v, "number")? {
        v @ Big(_) => Ok(v),
        Num(d) if d.fract() != 0.0 || !d.is_finite() => js.range_error(format!("{} can't be converted to BigInt because it isn't an integer", number_text::show(d))),
        Num(d) => js.new_big(Some(d as i128).filter(|_| d.abs() < 1.7e38)),
        Bool(b) => js.new_big(Some(b as i128)),
        Str(s) => {
            let t = js.string(s)?;
            match read_big(&t) {
                Some(n) => js.new_big(Some(n)),
                None => js.throw(Class::SyntaxError, "invalid BigInt syntax"),
            }
        }
        v => {
            let s = js.show(v);
            js.type_error(format!("can't convert {s} to BigInt"))
        }
    }
}
pub(super) fn bits(js: &mut Js, a: &Args) -> R<(u32, i128)> {
    let n = js.to_int(a.at(js, 0))?;
    let v = a.at(js, 1);
    if let Num(d) = v {
        return js.type_error(format!("can't convert {} to BigInt", number_text::show(d)));
    }
    let Big(b) = to_big(js, v)? else { unreachable!() };
    Ok((n.clamp(0.0, 1e6) as u32, js.big(b)))
}
pub(super) fn big_radix(n: i128, r: u32) -> String {
    let (mut u, mut o) = (n.unsigned_abs(), vec![]);
    while u > 0 || o.is_empty() {
        o.push(char::from_digit((u % r as u128) as u32, r).unwrap());
        u /= r as u128;
    }
    if n < 0 {
        o.push('-');
    }
    o.iter().rev().collect()
}

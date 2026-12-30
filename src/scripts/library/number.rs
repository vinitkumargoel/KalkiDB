//! Numbers and Math for scripts.
use crate::scripts::library::{Class, Spec, What, c, f, js, unbox, w};
use crate::scripts::number_text;
use crate::scripts::parse::lex;
use crate::scripts::vm::value::Args;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::{Js, R};

// ---- numbers ----

pub(super) fn digits(js: &mut Js, a: &Args, from: f64) -> R<Option<usize>> {
    let v = a.at(js, 0);
    if v == Undef {
        return Ok(None);
    }
    let d = js.to_int(v)?;
    if d < from || d > 100.0 {
        return js.range_error(format!("precision {} out of range", number_text::show(d)));
    }
    Ok(Some(d as usize))
}
pub(super) fn number_of(js: &mut Js, this: Val, name: &str) -> R<f64> {
    if let Num(d) = this {
        return Ok(d);
    }
    let Num(d) = unbox(js, this, "Number", name)? else { unreachable!() };
    Ok(d)
}
pub(super) static NUMBER_PROTO: &[Spec] = &[
    c("constructor", Class::Number),
    f("toString", 1, |js, this, a| {
        let d = number_of(js, this, "toString")?;
        let r = radix(js, a)?;
        if r == 10 { js.to_string(Num(d)).map(Str) } else { js.str(&number_text::to_radix(d, r)) }
    }),
    f("toLocaleString", 0, |js, this, _| {
        let d = number_of(js, this, "toLocaleString")?;
        js.to_string(Num(d)).map(Str)
    }),
    f("valueOf", 0, |js, this, _| number_of(js, this, "valueOf").map(Num)),
    f("toFixed", 1, |js, this, a| {
        let d = number_of(js, this, "toFixed")?;
        let p = digits(js, a, 0.0)?.unwrap_or(0);
        js.str(&number_text::to_fixed(d, p))
    }),
    f("toExponential", 1, |js, this, a| {
        let d = number_of(js, this, "toExponential")?;
        let p = digits(js, a, 0.0)?;
        js.str(&number_text::to_exponential(d, p))
    }),
    f("toPrecision", 1, |js, this, a| {
        let d = number_of(js, this, "toPrecision")?;
        if !d.is_finite() {
            return js.to_string(Num(d)).map(Str);
        }
        match digits(js, a, 1.0)? {
            Some(p) => js.str(&number_text::to_precision(d, p)),
            None => js.to_string(Num(d)).map(Str),
        }
    }),
    js("zeroPad", "function(n){return (''+this).pad(n,false,'0')}"),
    js("toPercentStr", "function(){return (this*100).toFixed(2)+'%'}"),
];
pub(super) fn whole(v: Val, safe: bool) -> bool {
    matches!(v, Num(d) if d.is_finite() && d.fract() == 0.0 && (!safe || d.abs() <= 9007199254740991.0))
}
pub(super) fn parse_float(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if let Num(d) = a.at(js, 0) {
        return Ok(Num(d + 0.0)); // reads back as itself, but for -0
    }
    let s = js.display(a.at(js, 0))?;
    Ok(Num(number_text::prefix(s.trim_start_matches(lex::space)).map_or(f64::NAN, |x| x.0)))
}
pub(super) fn parse_int(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let s = js.display(a.at(js, 0))?;
    let r = number_text::int32(js.to_number(a.at(js, 1))?);
    let s = s.trim_start_matches(lex::space);
    let (neg, mut s) = match s.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let mut base = if r == 0 { 10 } else { r };
    if matches!(r, 0 | 16)
        && let Some(t) = s.strip_prefix("0x").or(s.strip_prefix("0X"))
    {
        (s, base) = (t, 16);
    }
    if !(2..=36).contains(&base) {
        return Ok(Num(f64::NAN));
    }
    let n = s.chars().take_while(|c| c.is_digit(base as u32)).count();
    if n == 0 {
        return Ok(Num(f64::NAN));
    }
    let d = if base == 10 { s[..n].parse().unwrap_or(f64::NAN) } else { lex::radix(&s[..n], base as u32) };
    Ok(Num(if neg { -d } else { d }))
}
pub(super) static NUMBER_STATICS: &[Spec] = &[
    w("MAX_SAFE_INTEGER", What::Num(9007199254740991.0)),
    w("MIN_SAFE_INTEGER", What::Num(-9007199254740991.0)),
    w("MAX_VALUE", What::Num(f64::MAX)),
    w("MIN_VALUE", What::Num(5e-324)),
    w("EPSILON", What::Num(f64::EPSILON)),
    w("POSITIVE_INFINITY", What::Num(f64::INFINITY)),
    w("NEGATIVE_INFINITY", What::Num(f64::NEG_INFINITY)),
    w("NaN", What::Num(f64::NAN)),
    f("isInteger", 1, |js, _, a| Ok(Bool(whole(a.at(js, 0), false)))),
    f("isSafeInteger", 1, |js, _, a| Ok(Bool(whole(a.at(js, 0), true)))),
    f("isFinite", 1, |js, _, a| Ok(Bool(matches!(a.at(js, 0), Num(d) if d.is_finite())))),
    f("isNaN", 1, |js, _, a| Ok(Bool(matches!(a.at(js, 0), Num(d) if d.is_nan())))),
    f("parseFloat", 1, parse_float),
    f("parseInt", 2, parse_int),
];

// ---- Math ----

macro_rules! math {
    ($n:expr, |$x:ident| $e:expr) => {
        f($n, 1, |js, _, a| {
            let $x = js.to_number(a.at(js, 0))?;
            Ok(Num($e))
        })
    };
}
pub(super) fn fold(js: &mut Js, a: &Args, start: f64, f: fn(f64, f64) -> f64) -> R<Val> {
    let mut r = start;
    for i in 0..a.1 {
        let d = js.to_number(a.at(js, i))?;
        r = if d.is_nan() || r.is_nan() { f64::NAN } else { f(r, d) };
    }
    Ok(Num(r))
}
pub(super) static MATH: &[Spec] = &[
    w("E", What::Num(std::f64::consts::E)),
    w("LN10", What::Num(std::f64::consts::LN_10)),
    w("LN2", What::Num(std::f64::consts::LN_2)),
    w("LOG10E", What::Num(std::f64::consts::LOG10_E)),
    w("LOG2E", What::Num(std::f64::consts::LOG2_E)),
    w("PI", What::Num(std::f64::consts::PI)),
    w("SQRT1_2", What::Num(std::f64::consts::FRAC_1_SQRT_2)),
    w("SQRT2", What::Num(std::f64::consts::SQRT_2)),
    w("@@toStringTag", What::Str("Math")),
    math!("abs", |x| x.abs()),
    math!("ceil", |x| x.ceil()),
    math!("floor", |x| x.floor()),
    // halves go up, also below zero
    math!("round", |x| if x.fract().abs() == 0.5 { x.ceil() } else { x.round() }),
    math!("trunc", |x| x.trunc()),
    math!("sign", |x| if x == 0.0 || x.is_nan() { x } else { x.signum() }),
    math!("sqrt", |x| x.sqrt()),
    math!("cbrt", |x| x.cbrt()),
    math!("exp", |x| x.exp()),
    math!("expm1", |x| x.exp_m1()),
    math!("log", |x| x.ln()),
    math!("log2", |x| x.log2()),
    math!("log10", |x| x.log10()),
    math!("log1p", |x| x.ln_1p()),
    math!("sin", |x| x.sin()),
    math!("cos", |x| x.cos()),
    math!("tan", |x| x.tan()),
    math!("asin", |x| x.asin()),
    math!("acos", |x| x.acos()),
    math!("atan", |x| x.atan()),
    math!("sinh", |x| x.sinh()),
    math!("cosh", |x| x.cosh()),
    math!("tanh", |x| x.tanh()),
    math!("asinh", |x| if x == 0.0 { x } else { x.asinh() }),
    math!("acosh", |x| x.acosh()),
    math!("atanh", |x| x.atanh()),
    math!("fround", |x| x as f32 as f64),
    math!("clz32", |x| (number_text::int32(x) as u32).leading_zeros() as f64),
    f("atan2", 2, |js, _, a| Ok(Num(js.to_number(a.at(js, 0))?.atan2(js.to_number(a.at(js, 1))?)))),
    f("pow", 2, |js, _, a| Ok(Num(pow(js.to_number(a.at(js, 0))?, js.to_number(a.at(js, 1))?)))),
    f("imul", 2, |js, _, a| Ok(Num(number_text::int32(js.to_number(a.at(js, 0))?).wrapping_mul(number_text::int32(js.to_number(a.at(js, 1))?)) as f64))),
    f("hypot", 2, |js, _, a| {
        let mut v = vec![];
        for i in 0..a.1 {
            v.push(js.to_number(a.at(js, i))?);
        }
        Ok(Num(if v.iter().any(|d| d.is_infinite()) { f64::INFINITY } else { v.into_iter().fold(0.0, f64::hypot) }))
    }),
    f("max", 2, |js, _, a| fold(js, a, f64::NEG_INFINITY, |x, y| if x > y || x == y && x.is_sign_positive() { x } else { y })),
    f("min", 2, |js, _, a| fold(js, a, f64::INFINITY, |x, y| if x < y || x == y && x.is_sign_negative() { x } else { y })),
    f("random", 0, |js, _, _| {
        // xorshift; its start comes from the clock
        let mut x = js.vm.random;
        if x == 0 {
            x = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
        }
        for _ in 0..2 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
        }
        js.vm.random = x;
        Ok(Num((x >> 11) as f64 / (1u64 << 53) as f64))
    }),
];
pub fn pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || x.abs() == 1.0 && y.is_infinite() { f64::NAN } else { x.powf(y) }
}
pub(super) fn radix(js: &mut Js, a: &Args) -> R<u32> {
    let r = match a.at(js, 0) {
        Undef => 10.0,
        v => js.to_int(v)?,
    };
    if !(2.0..=36.0).contains(&r) {
        return js.range_error("radix must be an integer at least 2 and no greater than 36");
    }
    Ok(r as u32)
}

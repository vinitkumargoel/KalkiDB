//! Operators that turn one number into another, and logarithms.
use crate::bson::*;
use crate::dec::{Dec, Round};
use crate::dec_math as dm;
use crate::err::*;
use crate::expr::{Ex, parse};
use crate::ops::{Call, Op};
use crate::quad::{self, Quad};
use crate::show::general;

/// The nearest double, as the C library of MongoDB 9.0.9 finds it: those of Rust and older ones miss some last digits.
fn nearest(x: f64, f: fn(Quad) -> Quad) -> f64 {
    // the functions are x - x^3 / 6 and the like near 0, and the logarithm of 0 or an infinity elsewhere
    if x.abs() < 1e-9 || !x.is_finite() { x } else { f(Quad::from_f64(x)).f64() }
}
fn acosh(x: f64) -> f64 {
    if x == 1.0 { 0.0 } else { nearest(x, Quad::acosh) }
}
fn atanh(x: f64) -> f64 {
    let half = |x: Quad| quad::ONE.add(x).div(quad::ONE.sub(x)).ln().half();
    if x.abs() == 1.0 { x * f64::INFINITY } else { nearest(x, half) }
}

pub const OPS: &[Op] = &[
    Op::list("$abs", 1, 1, abs),
    Op::list("$ceil", 1, 1, |c, a| whole(c, a, f64::ceil, Round::Up)),
    Op::list("$floor", 1, 1, |c, a| whole(c, a, f64::floor, Round::Down)),
    Op::list("$sqrt", 1, 1, sqrt),
    Op::list("$exp", 1, 1, |c, a| real(c, a, f64::exp, dm::exp)),
    Op::list("$ln", 1, 1, |c, a| logarithm(c, a, 28766, f64::ln, dm::ln)),
    Op::list("$log10", 1, 1, |c, a| logarithm(c, a, 28761, f64::log10, dm::log10)),
    Op::list("$log", 2, 2, log),
    Op::list("$sin", 1, 1, |c, a| within(c, a, MANY, f64::sin, dm::sin)),
    Op::list("$cos", 1, 1, |c, a| within(c, a, MANY, f64::cos, dm::cos)),
    Op::list("$tan", 1, 1, |c, a| within(c, a, MANY, f64::tan, dm::tan)),
    Op::list("$asin", 1, 1, |c, a| within(c, a, ONE, f64::asin, dm::asin)),
    Op::list("$acos", 1, 1, |c, a| within(c, a, ONE, f64::acos, dm::acos)),
    Op::list("$atan", 1, 1, |c, a| real(c, a, f64::atan, dm::atan)),
    Op::list("$sinh", 1, 1, |c, a| real(c, a, f64::sinh, dm::sinh)),
    Op::list("$cosh", 1, 1, |c, a| real(c, a, f64::cosh, dm::cosh)),
    Op::list("$tanh", 1, 1, |c, a| real(c, a, f64::tanh, dm::tanh)),
    Op::list("$asinh", 1, 1, |c, a| real(c, a, |x| nearest(x, Quad::asinh), dm::asinh)),
    Op::list("$acosh", 1, 1, |c, a| within(c, a, (1.0, f64::INFINITY, "[1,inf]"), acosh, dm::acosh)),
    Op::list("$atanh", 1, 1, |c, a| within(c, a, ONE, atanh, dm::atanh)),
    Op::lazy("$atan2", |o, e| crate::arith::read(o, e, 2, 2), atan2),
    Op::list("$degreesToRadians", 1, 1, |c, a| real(c, a, f64::to_radians, |x| x.mul(Dec::Num { neg: false, coef: 1745329251994329576923690768488613, exp: -35 }))),
    Op::list("$radiansToDegrees", 1, 1, |c, a| real(c, a, |x| x * (180.0 / std::f64::consts::PI), |x| x.mul(Dec::Num { neg: false, coef: 5729577951308232087679815481410517, exp: -32 }))),
    Op::own("$sigmoid", read_sigmoid, sigmoid),
    Op::list("$bitNot", 1, 1, bit_not),
    Op::list("$isNumber", 1, 1, |_, a| Ok(V::bool(a[0].el().is_num()))),
];

/// The argument if it is a number, None if it is null.
#[inline]
fn number<'x>(c: &Call, a: &'x [V]) -> Res<Option<El<'x>>> {
    let x = a[0].el();
    match x.t {
        DOUBLE | I32 | I64 | DEC => Ok(Some(x)),
        NULL | MISSING | UNDEF => Ok(None),
        t => err(28765, format!("{} only supports numeric types, not {}", c.name(), type_name(t))),
    }
}
/// A function of any number.
fn real<'a>(c: &Call, a: &[V<'a>], f: fn(f64) -> f64, d: fn(Dec) -> Dec) -> Res<V<'a>> {
    Ok(number(c, a)?.map_or(V::null(), |x| if x.t == DEC { V::dec(d(x.as_dec())) } else { V::f64(f(x.as_f64())) }))
}
type Range = (f64, f64, &'static str);
const ONE: Range = (-1.0, 1.0, "[-1,1]");
const MANY: Range = (-f64::MAX, f64::MAX, "(-inf,inf)");
/// A function of the numbers in a range.
fn within<'a>(c: &Call, a: &[V<'a>], (low, high, text): Range, f: fn(f64) -> f64, d: fn(Dec) -> Dec) -> Res<V<'a>> {
    let Some(x) = number(c, a)? else { return Ok(V::null()) };
    let inside = match x.t {
        DEC => {
            let x = x.as_dec();
            x == Dec::Nan || text == MANY.2 && !matches!(x, Dec::Inf(_)) || x.cmp_f64(low).is_ge() && x.cmp_f64(high).is_le()
        }
        _ => {
            let x = x.as_f64();
            x.is_nan() || (low..=high).contains(&x)
        }
    };
    if !inside {
        let shown = if x.t == DEC { crate::expr::dec_string(x.v) } else { general(x.as_f64(), 6) };
        return err(50989, format!("cannot apply {} to {shown}, value must be in {text}", c.name()));
    }
    real(c, a, f, d)
}

fn abs<'a>(c: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let Some(x) = number(c, a)? else { return Ok(V::null()) };
    if !x.is_int() {
        return real(c, a, f64::abs, Dec::abs);
    }
    match x.as_i64().and_then(i64::checked_abs) {
        Some(i) if x.t == I32 => Ok(V::int(i)),
        Some(i) => Ok(V::i64(i)),
        None => err(28680, "can't take $abs of long long min"),
    }
}
fn whole<'a>(c: &Call, a: &mut [V<'a>], f: fn(f64) -> f64, how: Round) -> Res<V<'a>> {
    match number(c, a)? {
        Some(x) if x.is_int() => Ok(std::mem::replace(&mut a[0], V::null())),
        // MongoDB asks for a result with exponent 0, which one with more than 34 digits can't have
        Some(x) if x.t == DEC => Ok(V::dec(match x.as_dec().round(0, how) {
            d if d.abs().order(Dec::int(10i64.pow(17)).mul(Dec::int(10i64.pow(17)))).is_ge() => Dec::Nan,
            d => d,
        })),
        _ => real(c, a, f, |x| x),
    }
}
fn sqrt<'a>(c: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let Some(x) = number(c, a)? else { return Ok(V::null()) };
    if if x.t == DEC { x.as_dec().is_neg() } else { x.as_f64() < 0.0 } {
        return err(28714, "$sqrt's argument must be greater than or equal to 0");
    }
    real(c, a, f64::sqrt, Dec::sqrt)
}

/// A number that a logarithm can be taken of, or NaN.
fn positive(x: &El, code: i32, what: &str) -> Res<bool> {
    let nan = if x.t == DEC { x.as_dec() == Dec::Nan } else { x.as_f64().is_nan() };
    let good = nan || if x.t == DEC { !x.as_dec().is_neg() && !x.as_dec().is_zero() } else { x.as_f64() > 0.0 };
    if good { Ok(!nan) } else { err(code, format!("{what}, but is {}", general(x.as_f64(), 6))) }
}
fn logarithm<'a>(c: &Call, a: &[V<'a>], code: i32, f: fn(f64) -> f64, d: fn(Dec) -> Dec) -> Res<V<'a>> {
    let Some(x) = number(c, a)? else { return Ok(V::null()) };
    if !positive(&x, code, &format!("{}'s argument must be a positive number", c.name()))? {
        return Ok(V::f64(f64::NAN));
    }
    real(c, a, f, d)
}
fn log<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let (x, base) = (a[0].el(), a[1].el());
    if x.is_nullish() || base.is_nullish() {
        return Ok(V::null());
    }
    if !x.is_num() {
        return err(28756, format!("$log's argument must be numeric, not {}", type_name(x.t)));
    }
    if !base.is_num() {
        return err(28757, format!("$log's base must be numeric, not {}", type_name(base.t)));
    }
    if x.t == DEC || base.t == DEC {
        let (x, base, zero) = (x.as_dec(), base.as_dec(), Dec::int(0));
        if x.order(zero).is_gt() && base.order(zero).is_gt() && !base.order(Dec::int(1)).is_eq() && x != Dec::Nan && base != Dec::Nan {
            return Ok(V::dec(dm::ln(x).div(dm::ln(base))));
        }
    }
    // decimals that are too small for a double are zeros here
    let (x, base) = (x.as_f64(), base.as_f64());
    if x <= 0.0 {
        return err(28758, format!("$log's argument must be a positive number, but is {}", general(x, 6)));
    }
    if base <= 0.0 || base == 1.0 {
        return err(28759, format!("$log's base must be a positive number not equal to 1, but is {}", general(base, 6)));
    }
    Ok(V::f64(x.ln() / base.ln()))
}
fn atan2<'a>(f: &'a Call, c: &crate::expr::Ctx<'a>) -> Res<V<'a>> {
    let wrong = |code: i32, v: &V| err(code, format!("$atan2 only supports numeric types, not {}", type_name(v.t)));
    let y = f.args[0].eval(c)?;
    if y.is_nullish() {
        return Ok(V::null());
    }
    if !y.el().is_num() {
        return wrong(51044, &y);
    }
    let x = f.args[1].eval(c)?;
    if x.is_nullish() {
        return Ok(V::null());
    }
    if !x.el().is_num() {
        return wrong(51045, &x);
    }
    let (y, x) = (y.el(), x.el());
    Ok(if x.t == DEC || y.t == DEC { V::dec(dm::atan2(y.as_dec(), x.as_dec())) } else { V::f64(y.as_f64().atan2(x.as_f64())) })
}

fn read_sigmoid(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t == ARRAY || e.t == STR && !e.str_bytes().starts_with(b"$") {
        return err(TYPE, format!("$sigmoid only supports numeric types, not {}", type_name(e.t)));
    }
    Ok(Call::new(op, vec![parse(e)?]).fold())
}
/// 1 / (1 + e^-x), which MongoDB puts together from other operators: the error is that of the innermost.
fn sigmoid<'a>(c: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let t = a[0].t;
    if !matches!(t, NULL | MISSING | UNDEF | DOUBLE | I32 | I64 | DEC) {
        return err(TYPE, format!("$multiply only supports numeric types, not {}", type_name(t)));
    }
    real(c, a, |x| 1.0 / (1.0 + (-x).exp()), |x| Dec::int(1).div(Dec::int(1).add(dm::exp(x.mul(Dec::int(-1))))))
}
fn bit_not<'a>(c: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let Some(x) = number(c, a)? else { return Ok(V::null()) };
    match (x.t, x.as_i64()) {
        (I32, Some(i)) => Ok(V::i32(!i as i32)),
        (I64, Some(i)) => Ok(V::i64(!i)),
        _ => err(TYPE, format!("$bitNot only supports int and long, not: {}.", type_name(x.t))),
    }
}

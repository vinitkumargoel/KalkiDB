//! Arithmetic operators, rounding, and operators on bits.
use crate::types::show::computed;
use crate::language::acc::in_range;
use crate::types::bson::*;
use crate::types::dec::{Dec, Round};
use crate::base::err::*;
use crate::language::expr::{self, Ctx, Ex};
use crate::types::num::{add, arith, multiply};
use crate::language::ops::{Call, MANY, Op, list};
use crate::base::work;

pub const OPS: &[Op] = &[
    Op::lazy("$add", read_ordered, run_add),
    Op::list("$subtract", 2, 2, subtract),
    Op::lazy("$multiply", read_ordered, run_multiply),
    Op::list("$divide", 2, 2, divide),
    Op::list("$mod", 2, 2, remainder),
    Op::list("$pow", 2, 2, pow),
    Op::lazy("$round", |o, e| read(o, e, 1, 2), |f, c| round(f, c, false)),
    Op::lazy("$trunc", |o, e| read(o, e, 1, 2), |f, c| round(f, c, true)),
    Op::lazy("$bitAnd", read_mixed, |f, c| bits(f, c, -1, |x, y| x & y)),
    Op::lazy("$bitOr", read_mixed, |f, c| bits(f, c, 0, |x, y| x | y)),
    Op::lazy("$bitXor", read_mixed, |f, c| bits(f, c, 0, |x, y| x ^ y)),
];

pub fn read(op: &'static Op, e: &El, min: usize, max: usize) -> Res<Ex> {
    Ok(Call::new(op, list(op.name, e, min, max)?).fold())
}
/// For operators whose result may depend on the order of the arguments: constants at the front become one.
fn read_ordered(op: &'static Op, e: &El) -> Res<Ex> {
    let mut v = list(op.name, e, 0, MANY)?;
    let n = v.iter().take_while(|x| x.constant().is_some()).count();
    if n > 1 && n < v.len() {
        let rest = v.split_off(n);
        v = vec![Call::new(op, v).fold()];
        v.extend(rest);
    }
    Ok(Call::new(op, v).fold())
}
/// For operators that don't care about the order: what is inside another call of the same one joins the others, and all
/// constants become one at the end.
///
/// Not in an update: which of two equal values it stores depends on the order, and there MongoDB leaves that as it is written.
pub fn read_mixed(op: &'static Op, e: &El) -> Res<Ex> {
    let v = list(op.name, e, 0, MANY)?;
    if expr::updates() {
        return Ok(Call::new(op, v).fold());
    }
    // a single argument of these is a list of values if it is an array
    let lists = !op.name.starts_with("$bit");
    let one = lists && v.len() == 1;
    let (mut rest, mut fixed) = (vec![], vec![]);
    let mut sort = |x: Ex| if x.constant().is_some() { fixed.push(x) } else { rest.push(x) };
    for x in v {
        match x {
            Ex::Call(c) if c.name() == op.name && !one && !(lists && c.args.len() == 1) => c.args.into_iter().for_each(&mut sort),
            x => sort(x),
        }
    }
    if fixed.len() > 1 && !rest.is_empty() {
        fixed = vec![Call::new(op, fixed).fold()];
    }
    rest.extend(fixed);
    Ok(Call::new(op, rest).fold())
}

fn wrong_type<T>(op: &str, what: &str, t: u8) -> Res<T> {
    err(TYPE, format!("{op} only supports {what} types, not {}", type_name(t)))
}
/// The date so many milliseconds after another one.
fn later(date: i64, by: &El, back: bool) -> Res<V<'static>> {
    let ms = match by.t {
        I32 | I64 => by.as_i64(),
        DEC => by.as_dec().round(0, Round::Even).to_i64().map(|x| x.0),
        _ => Some(by.as_f64().round()).filter(|d| (-9223372036854775808.0..9223372036854775808.0).contains(d)).map(|d| d as i64),
    };
    match ms.and_then(|ms| if back { date.checked_sub(ms) } else { date.checked_add(ms) }) {
        Some(d) => Ok(V::date(d)),
        None => err(OVERFLOW, "date overflow"),
    }
}

fn run_add<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    work::spend(f.args.len())?;
    let mut sum = V::i32(0);
    for x in &f.args {
        let v = x.eval(c)?;
        sum = match (sum.t, v.t) {
            (DATE, DATE) => return err(16612, "only one date allowed in an $add expression"),
            (_, DATE) => later(v.el().millis(), &sum.el(), false)?,
            (DATE, I32 | I64 | DOUBLE | DEC) => later(sum.el().millis(), &v.el(), false)?,
            (_, I32 | I64 | DOUBLE | DEC) => add(&sum.el(), &v.el()),
            (_, NULL | MISSING | UNDEF) => return Ok(V::null()),
            (_, t) => return wrong_type(f.name(), "numeric or date", t),
        };
    }
    Ok(sum)
}
fn subtract<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let (x, y) = (a[0].el(), a[1].el());
    Ok(match (x.t, y.t) {
        _ if x.is_num() && y.is_num() => crate::types::num::subtract(&x, &y),
        _ if x.is_nullish() || y.is_nullish() => V::null(),
        (DATE, DATE) => match x.millis().checked_sub(y.millis()) {
            Some(d) => V::i64(d),
            None => return err(OVERFLOW, "date overflow"),
        },
        (DATE, _) if y.is_num() => later(x.millis(), &y, true)?,
        _ => return err(TYPE, format!("can't $subtract {} from {}", type_name(y.t), if x.t == DATE { "Date" } else { type_name(x.t) })),
    })
}
fn run_multiply<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    work::spend(f.args.len())?;
    // MongoDB multiplies as doubles all along and takes that once it needs one, which shows in the sign of zero
    let (mut product, mut double) = (V::i32(1), 1.0);
    for x in &f.args {
        let v = x.eval(c)?;
        product = match v.t {
            I32 | I64 | DOUBLE | DEC => {
                let next = multiply(&product.el(), &v.el());
                double *= if v.t == DEC { 1.0 } else { v.el().as_f64() };
                if next.t == DOUBLE { V::f64(double) } else { next }
            }
            NULL | MISSING | UNDEF => return Ok(V::null()),
            t => return wrong_type(f.name(), "numeric", t),
        };
    }
    Ok(product)
}
fn is_zero(e: &El) -> bool {
    !e.truthy()
}
/// Two numbers, or None if one of them is null.
fn both<'x>(op: &str, code: i32, a: &'x [V]) -> Res<Option<(El<'x>, El<'x>)>> {
    let (x, y) = (a[0].el(), a[1].el());
    if x.is_num() && y.is_num() {
        return Ok(Some((x, y)));
    }
    if x.is_nullish() || y.is_nullish() {
        return Ok(None);
    }
    err(code, format!("{op} only supports numeric types, not {} and {}", type_name(x.t), type_name(y.t)))
}
fn divide<'a>(f: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let Some((x, y)) = both(f.name(), TYPE, a)? else { return Ok(V::null()) };
    if is_zero(&y) {
        return bad("can't $divide by zero");
    }
    Ok(if x.t == DEC || y.t == DEC { V::dec(x.as_dec().div(y.as_dec())) } else { V::f64(x.as_f64() / y.as_f64()) })
}
fn remainder<'a>(f: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let Some((x, y)) = both(f.name(), 16611, a)? else { return Ok(V::null()) };
    if is_zero(&y) {
        return err(if x.t == DEC || y.t == DEC { 5733415 } else { 16610 }, "can't $mod by zero");
    }
    // the only division of longs that overflows leaves nothing
    Ok(arith(&x, &y, |x, y| Some(x.wrapping_rem(y)), |x, y| x % y, Dec::rem))
}
fn pow<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let (x, y) = (a[0].el(), a[1].el());
    if x.is_nullish() || y.is_nullish() {
        return Ok(V::null());
    }
    if !x.is_num() {
        return err(28762, format!("$pow's base must be numeric, not {}", type_name(x.t)));
    }
    if !y.is_num() {
        return err(28763, format!("$pow's exponent must be numeric, not {}", type_name(y.t)));
    }
    // a negative zero is below zero only for decimals
    let decimal = x.t == DEC || y.t == DEC;
    let below = if decimal { matches!(y.as_dec(), Dec::Num { neg: true, .. } | Dec::Inf(true)) } else { y.as_f64() < 0.0 };
    if below && is_zero(&x) {
        return err(28764, "$pow cannot take a base of 0 and a negative exponent");
    }
    if decimal {
        // MongoDB adds a zero with the least exponent, which fills the result up to 34 digits
        let tiny = Dec::Num { neg: false, coef: 0, exp: crate::types::dec::EMIN };
        return Ok(V::dec(crate::types::dec_math::pow(x.as_dec(), y.as_dec()).add(tiny)));
    }
    if x.is_int() && y.is_int() {
        let (base, n) = (x.as_i64().unwrap_or(0), y.as_i64().unwrap_or(0));
        let r = match base {
            1 => Some(1),
            -1 => Some(if n % 2 == 0 { 1 } else { -1 }),
            0 => Some((n == 0) as i64),
            _ => u32::try_from(n).ok().and_then(|n| base.checked_pow(n)),
        };
        if let Some(r) = r {
            return Ok(if x.t == I32 && y.t == I32 { V::int(r) } else { V::i64(r) });
        }
    }
    Ok(V::f64(x.as_f64().powf(y.as_f64())))
}

fn bits<'a>(f: &'a Call, c: &Ctx<'a>, start: i64, with: fn(i64, i64) -> i64) -> Res<V<'a>> {
    work::spend(f.args.len())?;
    let (mut r, mut long) = (start, false);
    for x in &f.args {
        let v = x.eval(c)?;
        match v.t {
            I32 | I64 => r = with(r, v.el().as_i64().unwrap_or(0)),
            NULL | MISSING | UNDEF => return Ok(V::null()),
            _ => return err(TYPE, format!("{} only supports int and long operands.", f.name())),
        }
        long |= v.t == I64;
    }
    Ok(if long { V::i64(r) } else { V::i32(r as i32) })
}

// ---- rounding ----

fn round<'a>(f: &'a Call, c: &Ctx<'a>, cut: bool) -> Res<V<'a>> {
    work::spend(1)?;
    let (op, v) = (f.name(), f.args[0].eval(c)?);
    let x = v.el();
    if x.is_nullish() {
        return Ok(V::null());
    }
    if !x.is_num() {
        return err(51081, format!("{op} only supports numeric types, not {}", type_name(x.t)));
    }
    let places = match f.args.get(1) {
        None => 0,
        Some(p) => {
            let p = p.eval(c)?;
            if p.is_nullish() {
                return Ok(V::null());
            }
            digits(op, &p.el())?
        }
    };
    match x.t {
        DOUBLE => Ok(V::f64(round_f64(x.as_f64(), places, cut))),
        DEC => Ok(V::dec(round_dec(x.as_dec(), places, cut))),
        _ if places >= 0 => Ok(v),
        _ => {
            let Some(r) = round_int(x.as_i64().unwrap_or(0), places, cut) else {
                return err(51080, format!("invalid conversion from Decimal128 result in {op} resulting from arguments: [{}, {places}]", computed(&x)));
            };
            // below the range of an int MongoDB wraps around
            Ok(if x.t == I64 || r > i32::MAX as i64 { V::i64(r) } else { V::i32(r as i32) })
        }
    }
}
/// The number of digits to round to.
fn digits(op: &str, p: &El) -> Res<i32> {
    if !p.is_num() {
        return err(16004, format!("can't convert from BSON type {} to long", type_name(p.t)));
    }
    in_range(p)?;
    match p.as_i64().and_then(|p| i32::try_from(p).ok()) {
        Some(p @ -20..=100) => Ok(p),
        Some(p) => err(51083, format!("cannot apply {op} with precision value {p} value must be in [-20, 100]")),
        None => err(51082, format!("precision argument to  {op} must be a integral value")),
    }
}
fn round_dec(x: Dec, places: i32, cut: bool) -> Dec {
    x.round(places, if cut { Round::Zero } else { Round::Even })
}
fn round_int(x: i64, places: i32, cut: bool) -> Option<i64> {
    let p = 10i128.pow(places.unsigned_abs());
    let (mut q, r) = (x as i128 / p, (x as i128 % p).abs());
    if !cut && (r * 2 > p || r * 2 == p && q % 2 != 0) {
        q += x.signum() as i128;
    }
    i64::try_from(q * p).ok()
}
fn round_f64(x: f64, places: i32, cut: bool) -> f64 {
    if places == 0 {
        return if cut { x.trunc() } else { x.round_ties_even() };
    }
    if (1..=15).contains(&places) {
        let p = 10f64.powi(places);
        let t = x * p;
        if t.abs() < (1u64 << 52) as f64 {
            // what the multiplication lost decides when it seems to be a whole number, or half of one
            let lost = x.mul_add(p, -t);
            let n = if cut {
                let n = t.trunc();
                if n == t && lost != 0.0 && (lost < 0.0) != x.is_sign_negative() { n - 1f64.copysign(x) } else { n }
            } else {
                let half = (t - t.trunc()).abs() == 0.5;
                if half && lost != 0.0 {
                    if (lost < 0.0) == x.is_sign_negative() { t.trunc() + 1f64.copysign(x) } else { t.trunc() }
                } else {
                    t.round_ties_even()
                }
            };
            return n.copysign(x) / p;
        }
    }
    round_dec(Dec::from_f64_full(x), places, cut).to_f64()
}

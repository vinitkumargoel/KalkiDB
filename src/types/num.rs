//! Arithmetic.
use crate::types::bson::*;
use crate::types::dec::Dec;

/// Adds two numbers, widening int to long to double to decimal as needed.
pub fn add(a: &El, b: &El) -> V<'static> {
    arith(a, b, i64::checked_add, |x, y| x + y, Dec::add)
}
pub fn subtract(a: &El, b: &El) -> V<'static> {
    arith(a, b, i64::checked_sub, |x, y| x - y, Dec::sub)
}
pub fn multiply(a: &El, b: &El) -> V<'static> {
    arith(a, b, i64::checked_mul, |x, y| x * y, Dec::mul)
}
pub fn arith(a: &El, b: &El, i: fn(i64, i64) -> Option<i64>, f: fn(f64, f64) -> f64, d: fn(Dec, Dec) -> Dec) -> V<'static> {
    if a.t == DEC || b.t == DEC {
        return V::dec(d(a.as_dec(), b.as_dec()));
    }
    if a.is_int() && b.is_int() {
        let r = i(a.as_i64().unwrap(), b.as_i64().unwrap());
        return match r {
            Some(r) if a.t == I32 && b.t == I32 => V::int(r),
            Some(r) => V::i64(r),
            None => V::f64(f(a.as_f64(), b.as_f64())),
        };
    }
    V::f64(f(a.as_f64(), b.as_f64()))
}

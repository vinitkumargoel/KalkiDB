//! The functions of calculus on numbers with 192 binary digits.
//!
//! Each takes a step to a value from a table that is at most 1/512 away, and the rest with a short series. The tables are
//! made when they are first used, by a longer series.
use crate::types::quad::*;
use std::sync::LazyLock;

/// A number from 0 to 1: 0.m
type Fraction = [u64; 3];
type Pair = (Quad, Quad);
/// Tables have a value for every 256th up to 1.
const STEPS: usize = 256;

/// 1/3, 1/5, 1/7 ..
static ODD: LazyLock<[Fraction; 10]> = LazyLock::new(|| std::array::from_fn(|i| fraction(ONE.div(Quad::int(2 * i as i64 + 3)))));
/// 1/2!, 1/3!, 1/4! ..
static FACTORIALS: LazyLock<[Fraction; 14]> = LazyLock::new(|| {
    let mut f = ONE;
    std::array::from_fn(|i| {
        f = f.div(Quad::int(i as i64 + 2));
        fraction(f)
    })
});
/// Every second of them, from 1/2! and from 1/3!
static EVEN: LazyLock<[Fraction; 6]> = LazyLock::new(|| std::array::from_fn(|i| FACTORIALS[2 * i]));
static UNEVEN: LazyLock<[Fraction; 6]> = LazyLock::new(|| std::array::from_fn(|i| FACTORIALS[2 * i + 1]));
/// 2^(i/256)
static POWERS: LazyLock<[Quad; STEPS]> = LazyLock::new(|| std::array::from_fn(|i| long(step(i).mul(LN2), ONE, |i| i)));
/// A number near one divided by each 256th from 3/4 to 3/2, and the logarithm of the 256th that belongs to it.
static LOGS: LazyLock<[Pair; 193]> = LazyLock::new(|| {
    std::array::from_fn(|i| {
        let by = Quad::from_f64((262144.0 / (192 + i) as f64).round() / 1024.0);
        (by, by.ln_slowly().neg())
    })
});
static ANGLES: LazyLock<[Quad; STEPS + 1]> = LazyLock::new(|| {
    // the angle whose tangent is i/256, from the one before
    let (mut sum, mut last) = (ZERO, ZERO);
    std::array::from_fn(|i| {
        sum = sum.add(small_atan(step(i).sub(last).div(ONE.add(step(i).mul(last)))));
        last = step(i);
        sum
    })
});
static CIRCLE: LazyLock<[Pair; STEPS + 1]> = LazyLock::new(|| pairs(true));
static HYPERBOLA: LazyLock<[Pair; STEPS + 1]> = LazyLock::new(|| pairs(false));

fn step(i: usize) -> Quad {
    let x = Quad::int(i as i64);
    if i == 0 { ZERO } else { Quad { e: x.e - 8, ..x } }
}
/// The sine and cosine of each 256th, or the hyperbolic ones.
fn pairs(circle: bool) -> [Pair; STEPS + 1] {
    std::array::from_fn(|i| {
        let x = step(i);
        let square = x.mul(x).signed(circle);
        (long(square, x, |i| 2 * i * (2 * i + 1)), long(square, ONE, |i| 2 * i * (2 * i - 1)))
    })
}
/// A sum of which each term is the one before times x over the next `d`.
fn long(x: Quad, first: Quad, d: impl Fn(i64) -> i64) -> Quad {
    let (mut term, mut sum, mut i) = (first, first, 1);
    loop {
        term = term.mul(x).div(Quad::int(d(i)));
        if term.below(sum.e - 192) {
            return sum;
        }
        sum = sum.add(term);
        i += 1;
    }
}
/// For a number from 0 to 1.
fn fraction(x: Quad) -> Fraction {
    if x.below(-192) { [0; 3] } else { down(x.m, -x.e as u32) }
}
fn wide(x: &Fraction) -> u128 {
    (x[2] as u128) << 64 | x[1] as u128
}
/// The first 128 bits of a product, the last ones a little too low.
fn high(x: u128, y: u128) -> u128 {
    let (x1, x0, y1, y0) = (x >> 64, x as u64 as u128, y >> 64, y as u64 as u128);
    x1 * y1 + (x1 * y0 >> 64) + (x0 * y1 >> 64)
}
/// a + b z + c z^2 .., or a - b z + c z^2 .. for numbers that get smaller. The last `short` count so little that two words
/// are enough for them.
#[inline]
fn series<const N: usize>(z: Quad, c: &[Fraction; N], short: usize, turns: bool) -> Quad {
    let z = fraction(z);
    let (z2, mut two) = (wide(&z), 0u128);
    let (first, last) = c.split_at(N - short);
    for k in last.iter().rev() {
        let more = high(z2, two);
        two = if turns { wide(k).wrapping_sub(more) } else { wide(k).wrapping_add(more) };
    }
    let mut sum = [0, two as u64, (two >> 64) as u64];
    for k in first.iter().rev() {
        let more = top(&z, &sum);
        sum = if turns { minus(*k, more) } else { plus(*k, more).0 };
    }
    Quad::of(false, 0, sum)
}
/// For numbers up to 1/256.
fn small_atan(x: Quad) -> Quad {
    let z = x.mul(x);
    x.sub(x.mul(z).mul(series(z, &ODD, 8, true)))
}
/// The sine and cosine of a number up to 1, or the hyperbolic ones.
#[inline(always)]
fn pair(x: Quad, circle: bool) -> Pair {
    let i = if x.below(-9) { 0 } else { ((x.abs().f64() * STEPS as f64 + 0.5) as usize).min(STEPS) };
    let r = x.abs().sub(step(i));
    let z = r.mul(r);
    let c = z.mul(series(z, &EVEN, 4, circle)).signed(circle);
    let s = r.mul(z).mul(series(z, &UNEVEN, 4, circle)).signed(circle);
    let (s, c) = (r.add(s), ONE.add(c));
    let (s, c) = if i == 0 {
        (s, c)
    } else {
        let (s0, c0) = if circle { CIRCLE[i] } else { HYPERBOLA[i] };
        (s0.mul(c).add(c0.mul(s)), c0.mul(c).add(s0.mul(s).signed(circle)))
    };
    (s.signed(x.neg), c)
}

impl Quad {
    pub fn exp(self) -> Quad {
        if self.below(-190) {
            return ONE.add(self);
        }
        // x = n ln(2) / 256 + r
        let ln = |n: i64| if n == 0 { ZERO } else { LN2.mul(step(n.unsigned_abs() as usize)).signed(n < 0) };
        let mut n = (self.f64() * STEPS as f64 / std::f64::consts::LN_2).floor() as i64;
        let mut r = self.sub(ln(n));
        if r.neg {
            n = n.saturating_sub(1);
            r = self.sub(ln(n));
        }
        let x = ONE.add(r).add(r.mul(r).mul(series(r, &FACTORIALS, 11, false)));
        let x = x.mul(POWERS[(n & 255) as usize]);
        Quad { e: x.e + (n >> 8) as i32, ..x }
    }
    /// The logarithm of 1 + x, exact for the smallest x too.
    pub fn ln_1p(self) -> Quad {
        if !self.below(-7) {
            return ONE.add(self).ln();
        }
        // 2 (s + s^3/3 + s^5/5 ..)
        let s = self.div(self.add(ONE.twice()));
        let z = s.mul(s);
        s.add(s.mul(z).mul(series(z, &ODD, 8, false))).twice()
    }
    /// The logarithm of a number above zero.
    pub fn ln(self) -> Quad {
        if self.neg || self.is_zero() {
            return Quad::from_f64(self.f64().ln()); // not a number, and out of reach of all others
        }
        let (k, m) = self.about_one();
        // times a number that brings it next to 1
        let (by, l) = &LOGS[((m.f64() - 0.75) * 256.0 + 0.5) as usize];
        let l = m.mul(*by).sub(ONE).ln_1p().add(*l);
        if k == 0 { l } else { LN2.mul(Quad::int(k as i64)).add(l) }
    }
    /// The same from a guess, to make the table with.
    fn ln_slowly(self) -> Quad {
        let (k, m) = self.about_one();
        let y = Quad::from_f64(m.f64().ln());
        let t = m.mul(y.neg().exp()).sub(ONE);
        LN2.mul(Quad::int(k as i64)).add(y).add(t.sub(t.mul(t).half()))
    }
    /// It is the second, which is between 3/4 and 3/2, times 2 to the power of the first.
    fn about_one(self) -> (i32, Quad) {
        let k = if self.m[2] >> 62 == 3 { self.e } else { self.e - 1 };
        (k, Quad { e: self.e - k, ..self })
    }
    /// This one and the next two are for numbers up to 1.
    pub fn sin(self) -> Quad {
        pair(self, true).0
    }
    pub fn cos(self) -> Quad {
        pair(self, true).1
    }
    pub fn tan(self) -> Quad {
        let (s, c) = pair(self, true);
        s.div(c)
    }
    /// The hyperbolic sine and cosine.
    pub fn sinh_cosh(self) -> (Quad, Quad) {
        if self.below(0) {
            return pair(self, false);
        }
        let e = self.abs().exp();
        let i = ONE.div(e);
        (e.sub(i).half().signed(self.neg), e.add(i).half())
    }
    pub fn tanh(self) -> Quad {
        if self.e > 7 {
            return ONE.signed(self.neg);
        }
        let (s, c) = self.sinh_cosh();
        s.div(c)
    }
    pub fn atan(self) -> Quad {
        let x = self.abs();
        let turned = x.size(&ONE).is_gt();
        let i = if x.below(-9) || x.e > 64 { 0 } else { (if turned { 1.0 / x.f64() } else { x.f64() } * STEPS as f64 + 0.5) as usize };
        let c = step(i);
        let r = match (turned, i) {
            (false, 0) => small_atan(x),
            (false, _) => ANGLES[i].add(small_atan(x.sub(c).div(ONE.add(x.mul(c))))),
            (true, _) => HALF_PI.sub(ANGLES[i].add(small_atan(ONE.sub(x.mul(c)).div(x.add(c))))),
        };
        r.signed(self.neg)
    }
    pub fn asin(self) -> Quad {
        if self.below(-60) {
            return self.add(self.mul(self).mul(self).mul(Quad::from_f64(1.0 / 6.0)));
        }
        if self.abs().f64() > 0.8 {
            let rest = ONE.sub(self.mul(self));
            return if rest.is_zero() { HALF_PI.signed(self.neg) } else { self.div(rest.sqrt()).atan() };
        }
        // a correction of what the C library finds
        let y = Quad::from_f64(self.f64().asin());
        let (s, c) = pair(y, true);
        let d = self.sub(s).div(c);
        y.add(d).add(d.mul(d).mul(Quad::from_f64(s.f64() / c.f64() / 2.0)))
    }
    pub fn acos(self) -> Quad {
        HALF_PI.sub(self.asin())
    }
    pub fn asinh(self) -> Quad {
        if self.below(-60) {
            return self.sub(self.mul(self).mul(self).mul(Quad::from_f64(1.0 / 6.0)));
        }
        if self.e > 200 {
            return self.abs().twice().ln().signed(self.neg);
        }
        let y = Quad::from_f64(self.f64().asinh());
        let (s, c) = y.sinh_cosh();
        let d = self.sub(s).div(c);
        y.add(d).sub(d.mul(d).mul(Quad::from_f64(s.f64() / c.f64() / 2.0)))
    }
    /// For numbers from 1.
    pub fn acosh(self) -> Quad {
        self.add(self.mul(self).sub(ONE).sqrt()).ln()
    }
}

/// The double that is nearest to a result, as the C library of MongoDB 9.0.9 finds it: those of Rust and older ones miss
/// some last digits. Each corrects a guess by what is missing to its argument.
pub fn asinh(x: f64) -> f64 {
    if x.abs() < 1e-9 || !x.is_finite() {
        return x;
    }
    let y = x.asinh();
    let (s, c) = Quad::from_f64(y).sinh_cosh();
    y + Quad::from_f64(x).sub(s).f64() / c.f64()
}
/// For numbers from 1.
pub fn acosh(x: f64) -> f64 {
    if x == 1.0 || !x.is_finite() {
        return x - 1.0;
    }
    let t = x - 1.0;
    let y = if x > 1e9 { x.ln() + std::f64::consts::LN_2 } else { (t + (t * (t + 2.0)).sqrt()).ln_1p() };
    let (s, c) = Quad::from_f64(y).sinh_cosh();
    y + Quad::from_f64(x).sub(c).f64() / s.f64()
}
/// For numbers from -1 to 1.
pub fn atanh(x: f64) -> f64 {
    if x.abs() == 1.0 {
        return x * f64::INFINITY;
    }
    if x.abs() < 1e-9 || x.is_nan() {
        return x;
    }
    let y = x.atanh();
    let (s, c) = Quad::from_f64(y).sinh_cosh();
    y + Quad::from_f64(x).mul(c).sub(s).f64() / ((1.0 - x) * (1.0 + x)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How many binary digits two numbers have in common.
    fn same(a: Quad, b: Quad) -> i32 {
        let d = a.sub(b);
        if d.is_zero() { 192 } else { a.e - d.e }
    }
    #[test]
    fn functions_undo_each_other() {
        for x in [1e-30, 1e-12, 0.003, 0.1, 0.5, 0.75, 0.99] {
            let x = Quad::from_f64(x);
            assert!(same(x.exp().ln(), x) > 60 && same(x.exp().ln(), x) > 160 + x.e);
            assert!(same(x.sinh_cosh().0.asinh(), x) > 145);
            assert!(same(x.tan().atan(), x) > 145);
            assert!(same(x.sin().asin(), x) > 145);
            assert!(same(x.sin().mul(x.sin()).add(x.cos().mul(x.cos())), ONE) > 150);
            assert!(same(x.exp().mul(x.neg().exp()), ONE) > 150);
            assert!(same(ONE.div(x).atan().add(x.atan()), HALF_PI) > 150);
        }
        assert!(same(Quad::from_f64(800.5).ln().exp(), Quad::from_f64(800.5)) > 150);
    }
    #[test]
    fn known_values() {
        assert!(same(Quad::int(2).ln(), LN2) > 150);
        assert!(same(Quad::int(10).ln(), LN10) > 150);
        assert!(same(ONE.atan().twice(), HALF_PI) > 150);
        assert!(same(HALF.asin(), HALF_PI.div(Quad::int(3))) > 150);
    }
}

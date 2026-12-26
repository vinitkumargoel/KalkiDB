//! Numbers with 192 binary digits and the functions of calculus on them.
//!
//! MongoDB's library for Decimal128 works these functions out on numbers with 113 binary digits, each rounded from a more
//! exact result. `Quad::near` does that rounding; all else here is exact enough that nothing can be seen of its errors.
use std::cmp::Ordering;

/// 0.m * 2^e, least significant word first. The highest bit of m is set, except in zero.
#[derive(Clone, Copy, Debug)]
pub struct Quad {
    pub neg: bool,
    pub e: i32,
    pub m: [u64; 3],
}

const fn positive(e: i32, m: [u64; 3]) -> Quad {
    Quad { neg: false, e, m }
}
pub const ZERO: Quad = positive(0, [0; 3]);
pub const HALF: Quad = positive(0, [0, 0, 1 << 63]);
pub const ONE: Quad = positive(1, [0, 0, 1 << 63]);
pub const LN2: Quad = positive(0, [0x40f343267298b62d, 0xc9e3b39803f2f6af, 0xb17217f7d1cf79ab]);
pub const LN10: Quad = positive(2, [0xe28fecf9da5df90e, 0xea56d62b82d30a28, 0x935d8dddaaa8ac16]);
pub const HALF_PI: Quad = positive(1, [0x29024e088a67cc74, 0xc4c6628b80dc1cd1, 0xc90fdaa22168c234]);

/// Moves the bits of a number up, by less than all of them.
fn up<const N: usize>(m: [u64; N], n: u32) -> [u64; N] {
    let (words, bits) = ((n / 64) as usize, n % 64);
    std::array::from_fn(|i| {
        let at = |i: Option<usize>| i.map_or(0, |i| m[i]);
        let (high, low) = (at(i.checked_sub(words)), at(i.checked_sub(words + 1)));
        if bits == 0 { high } else { high << bits | low >> (64 - bits) }
    })
}
fn down<const N: usize>(m: [u64; N], n: u32) -> [u64; N] {
    let (words, bits) = ((n / 64) as usize, n % 64);
    std::array::from_fn(|i| {
        let at = |i: usize| m.get(i).copied().unwrap_or(0);
        if bits == 0 { at(i + words) } else { at(i + words) >> bits | at(i + words + 1) << (64 - bits) }
    })
}
/// The bits of a sum, and whether one more is needed.
fn plus<const N: usize>(a: [u64; N], b: [u64; N]) -> ([u64; N], bool) {
    let mut c = false;
    let r = std::array::from_fn(|i| {
        let (s, x) = a[i].overflowing_add(b[i]);
        let (s, y) = s.overflowing_add(c as u64);
        c = x || y;
        s
    });
    (r, c)
}
fn minus<const N: usize>(a: [u64; N], b: [u64; N]) -> [u64; N] {
    let mut c = false;
    std::array::from_fn(|i| {
        let (s, x) = a[i].overflowing_sub(b[i]);
        let (s, y) = s.overflowing_sub(c as u64);
        c = x || y;
        s
    })
}

impl Quad {
    /// A number from its bits, of which the highest stands for 2^(e-1).
    pub fn of<const N: usize>(neg: bool, e: i32, m: [u64; N]) -> Quad {
        let Some(top) = m.iter().rposition(|w| *w != 0) else { return Quad { neg, ..ZERO } };
        let zeros = (N - 1 - top) as u32 * 64 + m[top].leading_zeros();
        let m = if zeros == 0 { m } else { up(m, zeros) };
        Quad { neg, e: e - zeros as i32, m: [m[N - 3], m[N - 2], m[N - 1]] }
    }
    pub fn whole(neg: bool, x: u128) -> Quad {
        Quad::of(neg, 192, [x as u64, (x >> 64) as u64, 0])
    }
    pub fn int(x: i64) -> Quad {
        Quad::whole(x < 0, x.unsigned_abs() as u128)
    }
    /// A number that is not tiny.
    pub fn from_f64(x: f64) -> Quad {
        if x == 0.0 {
            return ZERO;
        }
        let bits = x.to_bits();
        Quad::of(x < 0.0, (bits >> 52 & 2047) as i32 - 1011, [0, 0, 1 << 52 | bits & ((1 << 52) - 1)])
    }
    /// The first digits, times 2^-e.
    fn lead(&self) -> f64 {
        let rest = self.m[0] | self.m[1] != 0;
        let x = (self.m[2] | rest as u64) as f64 / 18446744073709551616.0;
        if self.neg { -x } else { x }
    }
    pub fn f64(&self) -> f64 {
        self.lead() * 2f64.powi(self.e)
    }
    pub fn is_zero(&self) -> bool {
        self.m[2] == 0
    }
    pub fn abs(self) -> Quad {
        Quad { neg: false, ..self }
    }
    pub fn neg(self) -> Quad {
        Quad { neg: !self.neg, ..self }
    }
    pub fn signed(self, neg: bool) -> Quad {
        Quad { neg: self.neg != neg, ..self }
    }
    /// Orders by size, whatever the signs are.
    pub fn size(&self, o: &Quad) -> Ordering {
        match (self.is_zero(), o.is_zero()) {
            (false, false) => self.e.cmp(&o.e).then_with(|| self.m.iter().rev().cmp(o.m.iter().rev())),
            (a, b) => b.cmp(&a),
        }
    }
    /// Is it smaller than 2^e?
    fn below(&self, e: i32) -> bool {
        self.is_zero() || self.e <= e
    }
    /// Rounded to n digits, halves to even.
    pub fn round(self, n: u32) -> Quad {
        let (r, one) = (self.cut(n), up([1, 0, 0], 192 - n));
        let odd = (0..3).any(|i| self.m[i] & one[i] != 0);
        match minus(self.m, r.m).iter().rev().cmp(up([1, 0, 0], 191 - n).iter().rev()) {
            Ordering::Less => r,
            Ordering::Equal if !odd => r,
            _ => match plus(r.m, one) {
                (_, true) => Quad { e: r.e + 1, m: ONE.m, ..r },
                (m, _) => Quad { m, ..r },
            },
        }
    }
    /// The first n digits.
    pub fn cut(self, n: u32) -> Quad {
        let mask = up([u64::MAX; 3], 192 - n);
        Quad { m: std::array::from_fn(|i| self.m[i] & mask[i]), ..self }
    }
    /// The number with 113 digits that is next to this one; of two, the larger, as in Intel's library.
    pub fn near(self) -> Quad {
        let r = self.cut(113);
        if self.m[1] & 1 << 14 == 0 {
            return r;
        }
        match plus(r.m, [0, 1 << 15, 0]) {
            (_, true) => Quad { e: r.e + 1, m: ONE.m, ..r },
            (m, _) => Quad { m, ..r },
        }
    }
    pub fn twice(self) -> Quad {
        Quad { e: self.e + 1, ..self }
    }
    pub fn half(self) -> Quad {
        Quad { e: self.e - 1, ..self }
    }
    pub fn add(self, o: Quad) -> Quad {
        let (a, b) = if self.size(&o).is_lt() { (o, self) } else { (self, o) };
        let gap = a.e.wrapping_sub(b.e);
        if b.is_zero() || gap > 250 {
            return a;
        }
        let wide = |x: Quad| [0, x.m[0], x.m[1], x.m[2]];
        let b4 = down(wide(b), gap as u32);
        if a.neg != b.neg {
            let r = Quad::of(a.neg, a.e, minus(wide(a), b4));
            return if r.is_zero() { ZERO } else { r };
        }
        match plus(wide(a), b4) {
            (m, false) => Quad { m: [m[1], m[2], m[3]], ..a },
            (m, true) => {
                let m = down(m, 1);
                Quad { m: [m[1], m[2], m[3] | 1 << 63], e: a.e + 1, ..a }
            }
        }
    }
    pub fn sub(self, o: Quad) -> Quad {
        self.add(o.neg())
    }
    pub fn mul(self, o: Quad) -> Quad {
        if self.is_zero() || o.is_zero() {
            return Quad { neg: self.neg != o.neg, ..ZERO };
        }
        let mut p = [0u64; 6];
        for (i, a) in self.m.iter().enumerate() {
            let mut c = 0u128;
            for (k, b) in o.m.iter().enumerate() {
                c += p[i + k] as u128 + *a as u128 * *b as u128;
                p[i + k] = c as u64;
                c >>= 64;
            }
            p[i + 3] = c as u64;
        }
        let e = self.e + o.e;
        let shift = p[5].leading_zeros(); // at most 1
        let m = if shift == 0 { [p[3], p[4], p[5]] } else { [p[3] << 1 | p[2] >> 63, p[4] << 1 | p[3] >> 63, p[5] << 1 | p[4] >> 63] };
        Quad { neg: self.neg != o.neg, e: e - shift as i32, m }
    }
    /// Divides by a small number.
    fn over(self, k: u64) -> Quad {
        let (mut q, mut r) = ([0u64; 4], 0u128);
        for i in (0..4).rev() {
            let x = r << 64 | if i > 0 { self.m[i - 1] as u128 } else { 0 };
            q[i] = (x / k as u128) as u64;
            r = x % k as u128;
        }
        Quad::of(self.neg, self.e, q)
    }
    /// Divides by a number that is not zero.
    pub fn div(self, o: Quad) -> Quad {
        let mut r = Quad::from_f64(1.0 / Quad { e: 0, ..o }.lead());
        let b = Quad { e: 0, ..o };
        for _ in 0..2 {
            r = r.add(r.mul(ONE.sub(b.mul(r)))); // twice the digits
        }
        let q = self.mul(r);
        let q = q.add(r.mul(self.sub(q.mul(b))));
        Quad { e: q.e - o.e, ..q }
    }
    pub fn sqrt(self) -> Quad {
        if self.is_zero() {
            return self;
        }
        let e = self.e.div_euclid(2);
        let a = Quad { e: self.e - 2 * e, ..self };
        let mut r = Quad::from_f64(1.0 / a.f64().sqrt());
        for _ in 0..2 {
            r = r.add(r.mul(ONE.sub(a.mul(r).mul(r))).half());
        }
        let s = a.mul(r);
        let s = s.add(r.mul(a.sub(s.mul(s))).half());
        Quad { e: s.e + e, ..s }
    }

    // ---- functions ----

    /// A sum of which each term is the one before times this number over the next `d`.
    fn series(self, first: Quad, d: impl Fn(u64) -> u64) -> Quad {
        let (mut term, mut sum, mut i) = (first, first, 1);
        loop {
            term = term.mul(self).over(d(i));
            if term.is_zero() || term.e < sum.e - 192 {
                return sum;
            }
            sum = sum.add(term);
            i += 1;
        }
    }
    pub fn exp(self) -> Quad {
        const HALVES: i32 = 8;
        if self.is_zero() {
            return ONE;
        }
        let k = if self.e < 0 { 0 } else { (self.f64() / std::f64::consts::LN_2).round() as i64 };
        let mut r = self.sub(LN2.mul(Quad::int(k)));
        r.e -= HALVES;
        let mut x = r.series(ONE, |i| i);
        for _ in 0..HALVES {
            x = x.mul(x);
        }
        Quad { e: x.e + k as i32, ..x }
    }
    /// The logarithm of 1 + x, exact for the smallest x too.
    pub fn ln_1p(self) -> Quad {
        if !self.below(-8) {
            return ONE.add(self).ln();
        }
        // 2 (s + s^3/3 + s^5/5 ..)
        let s = self.div(self.add(ONE.twice()));
        s.powers(s.mul(s)).twice()
    }
    /// The number + x/3 + x^2/5 .. times itself
    fn powers(self, x: Quad) -> Quad {
        let (mut power, mut sum, mut i) = (self, self, 3);
        loop {
            power = power.mul(x);
            if power.is_zero() || power.e < sum.e - 192 {
                return sum;
            }
            sum = sum.add(power.over(i));
            i += 2;
        }
    }
    /// The logarithm of a number above zero.
    pub fn ln(self) -> Quad {
        // between 3/4 and 3/2
        let k = if self.m[2] >> 62 == 3 { self.e } else { self.e - 1 };
        let m = Quad { e: self.e - k, ..self };
        let d = m.sub(ONE);
        let l = if d.below(-8) {
            d.ln_1p()
        } else {
            let y = Quad::from_f64(m.f64().ln());
            let t = m.mul(y.neg().exp()).sub(ONE);
            let t2 = t.mul(t);
            y.add(t).sub(t2.half()).add(t2.mul(t).over(3))
        };
        if k == 0 { l } else { LN2.mul(Quad::int(k as i64)).add(l) }
    }
    /// For numbers up to 2 or so, as are all others here.
    pub fn sin(self) -> Quad {
        self.mul(self).neg().series(self, |i| 2 * i * (2 * i + 1))
    }
    pub fn cos(self) -> Quad {
        self.mul(self).neg().series(ONE, |i| 2 * i * (2 * i - 1))
    }
    pub fn tan(self) -> Quad {
        self.sin().div(self.cos())
    }
    pub fn sinh(self) -> Quad {
        self.mul(self).series(self, |i| 2 * i * (2 * i + 1))
    }
    pub fn cosh(self) -> Quad {
        self.mul(self).series(ONE, |i| 2 * i * (2 * i - 1))
    }
    /// This one and the next are for all numbers.
    pub fn tanh(self) -> Quad {
        if self.below(0) {
            return self.sinh().div(self.cosh());
        }
        if self.e > 7 {
            return ONE.signed(self.neg);
        }
        let t = self.abs().twice().neg().exp();
        ONE.sub(t).div(ONE.add(t)).signed(self.neg)
    }
    pub fn atan(self) -> Quad {
        let x = self.abs();
        let r = if x.size(&ONE).is_gt() {
            HALF_PI.sub(ONE.div(x).atan())
        } else if x.below(-8) {
            x.powers(x.mul(x).neg())
        } else {
            let y = Quad::from_f64(x.f64().atan());
            let (s, c) = (y.sin(), y.cos());
            let d = x.mul(c).sub(s).div(c.add(x.mul(s)));
            y.add(d).sub(d.mul(d).mul(d).over(3))
        };
        r.signed(self.neg)
    }
    pub fn asin(self) -> Quad {
        let rest = ONE.sub(self.mul(self));
        if rest.is_zero() { HALF_PI.signed(self.neg) } else { self.div(rest.sqrt()).atan() }
    }
    pub fn acos(self) -> Quad {
        HALF_PI.sub(self.asin())
    }
    pub fn asinh(self) -> Quad {
        // x + sqrt(x^2 + 1) - 1, without losing the digits of a small x
        let (x, sq) = (self.abs(), self.mul(self));
        x.add(sq.div(ONE.add(ONE.add(sq).sqrt()))).ln_1p().signed(self.neg)
    }
    /// For numbers from 1.
    pub fn acosh(self) -> Quad {
        self.add(self.mul(self).sub(ONE).sqrt()).ln()
    }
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
        for x in [1e-12, 0.003, 0.1, 0.5, 0.75, 1.0, 1.37] {
            let x = Quad::from_f64(x);
            assert!(same(x.exp().ln(), x) > 140);
            assert!(same(x.sinh().asinh(), x) > 140);
            assert!(same(x.tan().atan(), x) > 170);
            assert!(same(x.sqrt().mul(x.sqrt()), x) > 180);
            assert!(same(x.sin().mul(x.sin()).add(x.cos().mul(x.cos())), ONE) > 180);
            assert!(same(ONE.div(x).mul(x), ONE) > 180);
        }
    }
    #[test]
    fn constants() {
        assert!(same(Quad::int(2).ln(), LN2) > 180);
        assert!(same(Quad::int(10).ln(), LN10) > 180);
        assert!(same(ONE.atan().twice(), HALF_PI) > 180);
    }
    #[test]
    fn rounds() {
        let tie = ONE.add(Quad { e: -112, ..ONE }); // 1 + 2^-113
        assert_eq!(tie.near().size(&ONE), Ordering::Greater);
        assert_eq!(tie.round(113).size(&ONE), Ordering::Equal);
        let below = Quad { m: [u64::MAX; 3], ..ONE };
        assert_eq!(below.near().size(&Quad { e: 2, ..ONE }), Ordering::Equal);
    }
}

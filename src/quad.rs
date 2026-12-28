//! Numbers with 192 binary digits ; what can be worked out with them is in `quad_fn`.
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
/// 1 / LN10
pub const LOG10_E: Quad = positive(-1, [0x3ee3460245c9a202, 0x355baaafad33dc32, 0xde5bd8a937287195]);
pub const HALF_PI: Quad = positive(1, [0x29024e088a67cc74, 0xc4c6628b80dc1cd1, 0xc90fdaa22168c234]);

/// The first 192 bits of a product of fractions, and the next 64.
#[inline]
pub fn product(x: &[u64; 3], y: &[u64; 3]) -> ([u64; 3], u64) {
    let mut p = [0u64; 6];
    for i in 0..3 {
        let mut c = 0u128;
        for k in 0..3 {
            c += p[i + k] as u128 + x[i] as u128 * y[k] as u128;
            p[i + k] = c as u64;
            c >>= 64;
        }
        p[i + 3] = c as u64;
    }
    ([p[3], p[4], p[5]], p[2])
}
/// The first 192 bits of a product, a few of the last too low.
#[inline]
pub fn top(x: &[u64; 3], y: &[u64; 3]) -> [u64; 3] {
    let full = |i: usize, k: usize| x[i] as u128 * y[k] as u128;
    let (a, b, c) = (full(1, 2), full(2, 1), full(2, 2));
    let low = (a as u64 as u128) + (b as u64 as u128) + (full(0, 2) >> 64) + (full(1, 1) >> 64) + (full(2, 0) >> 64);
    let middle = (low >> 64) + (a >> 64) + (b >> 64) + (c as u64 as u128);
    [low as u64, middle as u64, ((c >> 64) + (middle >> 64)) as u64]
}
/// Moves the bits of a number up, by less than all of them.
#[inline]
fn up<const N: usize>(m: [u64; N], n: u32) -> [u64; N] {
    let (words, bits) = ((n / 64) as usize, n % 64);
    std::array::from_fn(|i| {
        let at = |i: Option<usize>| i.map_or(0, |i| m[i]);
        let (high, low) = (at(i.checked_sub(words)), at(i.checked_sub(words + 1)));
        high << bits | low >> 1 >> (63 - bits)
    })
}
#[inline]
pub fn down<const N: usize>(m: [u64; N], n: u32) -> [u64; N] {
    let (words, bits) = ((n / 64) as usize, n % 64);
    std::array::from_fn(|i| {
        let at = |i: usize| m.get(i).copied().unwrap_or(0);
        at(i + words) >> bits | at(i + words + 1) << 1 << (63 - bits)
    })
}
/// Multiplies a number, least significant word first. Gives what doesn't fit.
#[inline]
pub fn times(m: &mut [u64], k: u64) -> u64 {
    let mut c = 0u128;
    for w in m {
        c += *w as u128 * k as u128;
        *w = c as u64;
        c >>= 64;
    }
    c as u64
}
/// Divides a number and gives the remainder.
#[inline]
pub fn over(m: &mut [u64], k: u64) -> u64 {
    let mut r = 0u128;
    for w in m.iter_mut().rev() {
        let x = r << 64 | *w as u128;
        *w = (x / k as u128) as u64;
        r = x % k as u128;
    }
    r as u64
}
/// The bits of a sum, and whether one more is needed.
#[inline]
pub fn plus<const N: usize>(a: [u64; N], b: [u64; N]) -> ([u64; N], bool) {
    let mut c = false;
    let r = std::array::from_fn(|i| {
        let (s, x) = a[i].overflowing_add(b[i]);
        let (s, y) = s.overflowing_add(c as u64);
        c = x || y;
        s
    });
    (r, c)
}
#[inline]
pub fn minus<const N: usize>(a: [u64; N], b: [u64; N]) -> [u64; N] {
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
    #[inline]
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
        // the power of two from its bits, unless it is one of the extremes
        let power = if self.e.abs() < 1000 { f64::from_bits(((1023 + self.e) as u64) << 52) } else { 2f64.powi(self.e) };
        self.lead() * power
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
    pub fn below(&self, e: i32) -> bool {
        self.is_zero() || self.e <= e
    }
    /// Rounded to n digits, halves to even.
    pub fn round(self, n: u32) -> Quad {
        let r = self.cut(n);
        let bit = |i: u32| (self.m.get((i / 64) as usize).copied().unwrap_or(0), 1u64 << (i % 64));
        let (word, half) = bit(191 - n);
        if word & half == 0 {
            return r;
        }
        let (last, one) = bit(192 - n);
        let more = word & (half - 1) != 0 || self.m[..((191 - n) / 64) as usize].iter().any(|w| *w != 0);
        if !more && last & one == 0 {
            return r;
        }
        match plus(r.m, up([1, 0, 0], 192 - n)) {
            (_, true) => Quad { e: r.e + 1, m: ONE.m, ..r },
            (m, _) => Quad { m, ..r },
        }
    }
    /// The first n digits.
    #[inline]
    pub fn cut(self, n: u32) -> Quad {
        let mask = up([u64::MAX; 3], 192 - n);
        Quad { m: std::array::from_fn(|i| self.m[i] & mask[i]), ..self }
    }
    /// The number with 113 digits that is next to this one; of two, the larger, as in Intel's library.
    #[inline]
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
    #[inline]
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
    #[inline]
    pub fn sub(self, o: Quad) -> Quad {
        self.add(o.neg())
    }
    #[inline]
    pub fn mul(self, o: Quad) -> Quad {
        if self.is_zero() || o.is_zero() {
            return Quad { neg: self.neg != o.neg, ..ZERO };
        }
        let (p, rest) = product(&self.m, &o.m);
        let e = self.e + o.e;
        let shift = p[2].leading_zeros(); // at most 1
        let m = if shift == 0 { p } else { [p[0] << 1 | rest >> 63, p[1] << 1 | p[0] >> 63, p[2] << 1 | p[1] >> 63] };
        Quad { neg: self.neg != o.neg, e: e - shift as i32, m }
    }
    /// Divides by a number that is not zero.
    pub fn div(self, o: Quad) -> Quad {
        if self.is_zero() {
            return self;
        }
        // as on paper, with words for digits, of a number that is the smaller of the two
        let (a, b) = (self.m, o.m);
        let halve = a.iter().rev().cmp(b.iter().rev()).is_ge();
        let first = if halve { a[0] << 63 } else { 0 };
        let mut rest = if halve { down(a, 1) } else { a };
        let digits = [0, 1, 2].map(|i| {
            let next = if i == 0 { first } else { 0 };
            let high = (rest[2] as u128) << 64 | rest[1] as u128;
            // never too low, and at most two too high
            let mut q = (high / b[2] as u128).min(u64::MAX as u128) as u64;
            let mut left = [next, rest[0], rest[1], rest[2]];
            let (mut borrow, mut carry) = (false, 0u128);
            for k in 0..4 {
                carry += if k < 3 { b[k] as u128 * q as u128 } else { 0 };
                let (r, x) = left[k].overflowing_sub(carry as u64);
                let (r, y) = r.overflowing_sub(borrow as u64);
                (left[k], borrow) = (r, x || y);
                carry >>= 64;
            }
            while borrow {
                q -= 1;
                let (r, more) = plus(left, [b[0], b[1], b[2], 0]);
                (left, borrow) = (r, !more);
            }
            rest = [left[0], left[1], left[2]];
            q
        });
        Quad::of(self.neg != o.neg, self.e - o.e + halve as i32, [digits[2], digits[1], digits[0]])
    }
    pub fn sqrt(self) -> Quad {
        if self.is_zero() {
            return self;
        }
        let e = self.e.div_euclid(2);
        let a = Quad { e: self.e - 2 * e, ..self };
        let mut r = Quad::from_f64(1.0 / a.f64().sqrt());
        r = r.add(r.mul(ONE.sub(a.mul(r).mul(r))).half());
        // that has 100 digits, and this step doubles them
        let s = a.mul(r);
        let s = s.add(r.mul(a.sub(s.mul(s))).half());
        Quad { e: s.e + e, ..s }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds() {
        let tie = ONE.add(Quad { e: -112, ..ONE }); // 1 + 2^-113
        assert_eq!(tie.near().size(&ONE), Ordering::Greater);
        assert_eq!(tie.round(113).size(&ONE), Ordering::Equal);
        let below = Quad { m: [u64::MAX; 3], ..ONE };
        assert_eq!(below.near().size(&Quad { e: 2, ..ONE }), Ordering::Equal);
    }
    #[test]
    fn divides_and_takes_roots() {
        for x in [3e-9, 0.7, 1.0, 5.0, 1e30] {
            let x = Quad::from_f64(x);
            let close = |a: Quad, b: Quad| a.sub(b).below(b.e - 180);
            assert!(close(ONE.div(x).mul(x), ONE));
            assert!(close(x.sqrt().mul(x.sqrt()), x));
        }
    }
}

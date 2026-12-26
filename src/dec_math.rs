//! The functions of calculus on Decimal128 values.
//!
//! MongoDB uses Intel's library for them. That one turns a decimal into a number with 113 binary digits, works out the
//! function to as many digits and turns the result back, so that the last of the 34 decimal digits is often not the best
//! one. To give the same digits, each function here takes the same steps with the same roundings: `near` is where a step of
//! that library ends. What the steps are made of is in `quad` and `quad_fn`.
use crate::dec::Dec::{self, *};
use crate::dec::Round;
use crate::quad::{self, HALF, HALF_PI, LN2, LN10, LOG10_E, ONE, Quad};
use std::cmp::Ordering;
use std::sync::{LazyLock, OnceLock};

const EMIN: i32 = -6176;
const EMAX: i32 = 6111;
const fn num(coef: u128, exp: i32) -> Dec {
    Num { neg: false, coef, exp }
}
const TOP: u128 = 10u128.pow(34);
const PI: Dec = num(3141592653589793238462643383279503, -33);
const PI_1_2: Dec = num(1570796326794896619231321691639751, -33);
const PI_1_4: Dec = num(785398163397448309615660845819876, -33);
const PI_3_4: Dec = num(2356194490192344928846982537459627, -33);
/// e^11000 and e^-11000: larger exponents don't fit in the numbers the library works with.
const EXP_11000: Dec = num(1735005819277738509638425077349642, 4744);
const EXP_M11000: Dec = num(5763669429168183696272822960961269, -4811);
const EXP2_11000: Dec = num(2137727301617594663994741880109512, 3278);
const EXP2_M11000: Dec = num(4677865129211340627076550713009785, -3345);
const TINY: Dec = num(1, -40);

fn with_sign(x: Dec, neg: bool) -> Dec {
    match x {
        Num { coef, exp, .. } => Num { neg, coef, exp },
        Inf(_) => Inf(neg),
        Nan => Nan,
    }
}
/// The same as Dec::order, but the numbers here mostly are of very different sizes: then their lengths are enough.
fn order(x: Dec, y: Dec) -> Ordering {
    if let (Num { neg: a, coef: cx @ 1.., exp: ex }, Num { neg: b, coef: cy @ 1.., exp: ey }) = (x, y)
        && a == b
    {
        // this many digits, or one more
        let place = |c: u128, exp: i32| exp + ((128 - c.leading_zeros() as i32) * 1233 >> 12);
        let (px, py) = (place(cx, ex), place(cy, ey));
        if (px - py).abs() > 1 {
            return if a { py.cmp(&px) } else { px.cmp(&py) };
        }
    }
    x.order(y)
}
fn negative(x: Dec) -> bool {
    matches!(x, Inf(true) | Num { neg: true, .. })
}

// ---- from decimal to binary and back ----

fn power(n: u32) -> Quad {
    match n {
        0..=38 => Quad::whole(false, 10u128.pow(n)),
        _ => {
            let half = power(n / 2);
            let square = half.mul(half);
            if n % 2 == 1 { square.mul(Quad::int(10)) } else { square }
        }
    }
}
/// The powers of ten that most numbers need, and one divided by each.
static TENS: LazyLock<[(Quad, Quad); 80]> = LazyLock::new(|| std::array::from_fn(|n| (power(n as u32), ONE.div(power(n as u32)))));
fn scaled(x: Quad, exp: i32) -> Quad {
    let tens = TENS.get(exp.unsigned_abs() as usize);
    match exp {
        0 => x,
        1.. => x.mul(tens.map_or_else(|| power(exp as u32), |t| t.0)),
        // what is exact stays exact
        _ => tens.map_or_else(|| x.div(power(exp.unsigned_abs())), |t| x.mul(t.1)).round(184),
    }
}
/// All digits of a finite number.
fn exact(x: Dec) -> Quad {
    let Num { neg, coef, exp } = x else { return quad::ZERO };
    scaled(Quad::whole(neg, coef), exp)
}
fn near(x: Dec) -> Quad {
    exact(x).round(113)
}
/// Orders by size as Intel's library does, which takes the last 64 of 128 digits for a number with a sign.
fn size(x: &Quad, y: &Quad) -> Ordering {
    let last = x.m[1].wrapping_sub(y.m[1]) as i64;
    if x.is_zero() || y.is_zero() { x.size(y) } else { x.e.cmp(&y.e).then(x.m[2].cmp(&y.m[2])).then(last.cmp(&0)) }
}
/// The first 113 digits, and what is left.
fn two_parts(x: Dec) -> (Quad, Quad) {
    let x = exact(x);
    let high = x.cut(113);
    (high, x.sub(high).cut(113))
}
/// A number with at most 113 digits as a decimal: exact with few digits if it can be, otherwise with 34.
fn dec(x: Quad) -> Dec {
    if x.is_zero() {
        return Num { neg: x.neg, coef: 0, exp: 0 };
    }
    let zeros = x.m[0].trailing_zeros().min(64) + if x.m[0] == 0 { x.m[1].trailing_zeros() } else { 0 } + if x.m[..2] == [0; 2] { x.m[2].trailing_zeros() } else { 0 };
    // x = odd * 2^-places
    let places = 192 - zeros as i32 - x.e;
    let odd = shifted(&x, zeros);
    let few = match places {
        -113..=0 if x.e <= 113 => Some((odd << -places, 0)),
        1..=48 => 5u128.checked_pow(places as u32).and_then(|p| odd.checked_mul(p)).map(|c| (c, -places)),
        _ => None,
    };
    if let Some((coef, exp)) = few.filter(|f| f.0 < TOP) {
        return Num { neg: x.neg, coef, exp };
    }
    // the exponent of the first digit, from its logarithm; this can be one too high
    let first = (x.e as f64 * std::f64::consts::LOG10_2 + (x.m[2] as f64 / 2f64.powi(64)).log10() + 1e-9).floor() as i32;
    let mut exp = first - 33;
    let mut c = scaled(x.abs(), -exp);
    if c.size(&power(33)).is_lt() {
        (c, exp) = (c.mul(Quad::int(10)), exp - 1);
    }
    let c = c.round(c.e as u32);
    let coef = shifted(&c, 192 - c.e as u32);
    let (coef, exp) = if coef >= TOP { (coef / 10, exp + 1) } else { (coef, exp) };
    Num { neg: x.neg, coef, exp }
}
/// The square root, the exact one if it has few digits.
pub fn sqrt(x: Dec) -> Dec {
    let Num { neg: false, coef: coef @ 1.., exp } = x else { return x.sqrt() };
    let (c, exp) = if exp % 2 == 0 { (coef, exp / 2) } else { (coef * 10, (exp - 1) / 2) };
    let r = Quad::whole(false, c).sqrt();
    let whole = shifted(&r.round(r.e as u32), 192 - r.e as u32);
    if whole * whole == c {
        return Num { neg: false, coef: whole, exp };
    }
    let Num { coef, exp: less, .. } = dec(r) else { return Nan };
    Num { neg: false, coef, exp: exp + less }
}
/// The digits without the last n, of which 128 at most are left.
fn shifted(x: &Quad, n: u32) -> u128 {
    let high = (x.m[2] as u128) << 64 | x.m[1] as u128;
    if n >= 64 { high >> (n - 64) } else { high << (64 - n) | (x.m[0] >> n) as u128 }
}

/// x * y + z, rounded once.
fn fma(x: Dec, y: Dec, z: Dec) -> Dec {
    let (Num { neg: a, coef: cx, exp: ex }, Num { neg: b, coef: cy, exp: ey }, Num { neg: nz, coef: cz, exp: ez }) = (x, y, z) else {
        return x.mul(y).add(z);
    };
    let (np, ep) = (a != b, ex + ey);
    let mut p = Big::product(cx, cy);
    let mut q = Big::of(cz);
    if p.is_zero() || q.is_zero() {
        let low = ep.min(ez);
        if p.is_zero() && q.is_zero() {
            return Num { neg: np && nz, coef: 0, exp: low.clamp(EMIN, EMAX) };
        }
        let (n, neg, exp) = if p.is_zero() { (q, nz, ez) } else { (p, np, ep) };
        // zeros go to the end until the exponent is as low as that of the zero
        let more = ((exp - low) as u32).min(34u32.saturating_sub(n.digits()));
        return fit(neg, n.ten(more), exp - more as i32, false);
    }
    // the one with the higher exponent gets more digits
    let gap = ep.abs_diff(ez);
    let swap = ep < ez;
    if swap {
        (p, q) = (q, p);
    }
    let ((np, ep), (nq, eq)) = if swap { ((nz, ez), (np, ep)) } else { ((np, ep), (nz, ez)) };
    let (dp, dq) = (p.digits(), q.digits());
    if dp + gap > dq + 40 {
        // the other one is so small that only its sign matters
        let up = 74u32.saturating_sub(dp);
        let p = p.ten(up);
        return fit(np, if np == nq { p } else { p.minus(&Big::of(1)) }, ep - up as i32, true);
    }
    let p = p.ten(gap);
    if np == nq {
        return fit(np, p.plus(&q), eq, false);
    }
    match p.cmp(&q) {
        Ordering::Equal => num(0, eq.clamp(EMIN, EMAX)),
        Ordering::Greater => fit(np, p.minus(&q), eq, false),
        Ordering::Less => fit(nq, q.minus(&p), eq, false),
    }
}
/// The nearest decimal; `more` says that a little is missing.
fn fit(neg: bool, c: Big, exp: i32, more: bool) -> Dec {
    let cut = (c.digits() as i32 - 34).max(EMIN - exp).max(0) as u32;
    if cut > c.digits() {
        return Num { neg, coef: 0, exp: EMIN };
    }
    let (q, first, rest) = c.without(cut);
    let up = first > 5 || first == 5 && (rest || more || q & 1 == 1);
    let (coef, exp) = (q + up as u128, exp + cut as i32);
    let (coef, exp) = if coef == TOP { (TOP / 10, exp + 1) } else { (coef, exp) };
    // the smaller exponent and the check for the highest come with a multiplication
    if exp > EMAX { num(1, exp - EMAX).mul(Num { neg, coef, exp: EMAX }) } else { Num { neg, coef, exp } }
}

/// A whole number of up to 384 bits.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Big([u64; 6]);
impl Big {
    fn of(x: u128) -> Big {
        Big([x as u64, (x >> 64) as u64, 0, 0, 0, 0])
    }
    fn product(x: u128, y: u128) -> Big {
        let mut o = Big::of(x);
        times(&mut o.0, y as u64);
        let mut high = Big::of(x);
        times(&mut high.0, (y >> 64) as u64);
        high.0.rotate_right(1);
        o.plus(&high)
    }
    fn is_zero(&self) -> bool {
        self.0 == [0; 6]
    }
    fn plus(&self, o: &Big) -> Big {
        let mut c = 0u128;
        Big(std::array::from_fn(|i| {
            c += self.0[i] as u128 + o.0[i] as u128;
            let r = c as u64;
            c >>= 64;
            r
        }))
    }
    fn minus(&self, o: &Big) -> Big {
        let mut b = false;
        Big(std::array::from_fn(|i| {
            let (r, x) = self.0[i].overflowing_sub(o.0[i]);
            let (r, y) = r.overflowing_sub(b as u64);
            b = x || y;
            r
        }))
    }
    fn cmp(&self, o: &Big) -> Ordering {
        self.0.iter().rev().cmp(o.0.iter().rev())
    }
    fn ten(mut self, mut n: u32) -> Big {
        while n > 0 {
            times(&mut self.0, 10u64.pow(n.min(19)));
            n -= n.min(19);
        }
        self
    }
    fn digits(mut self) -> u32 {
        let mut n = 0;
        while self.0[2..] != [0; 4] {
            over(&mut self.0, 10u64.pow(19));
            n += 19;
        }
        n + ((self.0[1] as u128) << 64 | self.0[0] as u128).checked_ilog10().map_or(0, |d| d + 1)
    }
    /// All but the last n digits, the first of those, and whether the others are more than zeros.
    fn without(mut self, n: u32) -> (u128, u64, bool) {
        let (mut left, mut first, mut rest) = (n, 0, false);
        while left > 0 {
            let k = if left > 1 { (left - 1).min(19) } else { 1 };
            rest |= first != 0;
            first = over(&mut self.0, 10u64.pow(k));
            left -= k;
        }
        ((self.0[1] as u128) << 64 | self.0[0] as u128, first, rest)
    }
}
/// Multiplies a number, least significant word first. Gives what doesn't fit.
fn times(m: &mut [u64], k: u64) -> u64 {
    let mut c = 0u128;
    for w in m {
        c += *w as u128 * k as u128;
        *w = c as u64;
        c >>= 64;
    }
    c as u64
}
/// Divides a number and gives the remainder.
fn over(m: &mut [u64], k: u64) -> u64 {
    let mut r = 0u128;
    for w in m.iter_mut().rev() {
        let x = r << 64 | *w as u128;
        *w = (x / k as u128) as u64;
        r = x % k as u128;
    }
    r as u64
}

// ---- exponents and logarithms ----

/// e^x for a number of binary digits in two parts.
fn exp_quad(high: Quad, low: Quad) -> Quad {
    let r = high.exp().near();
    r.add(r.mul(low).near()).near()
}
pub fn exp(x: Dec) -> Dec {
    match x {
        Nan => Nan,
        Inf(neg) => if neg { num(0, 0) } else { x },
        _ if x.is_zero() => num(1, 0),
        _ if order(x, num(15000, 0)).is_gt() => Inf(false),
        _ if order(x, num(15000, 0).neg()).is_lt() => num(0, EMIN),
        _ => {
            let (high, low) = two_parts(x);
            let far = Quad::int(11000);
            if size(&high, &far).is_le() {
                return dec(exp_quad(high, low));
            }
            let (high, factor) = if high.neg { (high.add(far), EXP_M11000) } else { (high.sub(far), EXP_11000) };
            dec(exp_quad(high.near(), low)).mul(factor)
        }
    }
}
/// 2^x
fn exp2(x: Dec) -> Dec {
    let far = num(25000, 0);
    match x {
        Nan => Nan,
        Inf(neg) => if neg { num(0, 0) } else { x },
        _ if x.is_zero() => num(1, 0),
        _ if order(x, far).is_gt() => Inf(false),
        _ if order(x, far.neg()).is_lt() => num(0, EMIN),
        _ => {
            let (high, low) = two_parts(x);
            let raised = |high: Quad| {
                let r = high.mul(LN2).exp().near();
                dec(r.add(r.mul(LN2.near()).near().mul(low).near()).near())
            };
            let far = Quad::int(11000);
            if size(&high, &far).is_le() {
                return raised(high);
            }
            if high.neg { raised(high.add(far).near()).mul(EXP2_M11000) } else { raised(high.sub(far).near()).mul(EXP2_11000) }
        }
    }
}
/// 10^x, or 0 if x is 0, as Intel's library has it.
fn exp10(x: Dec) -> Dec {
    let size = x.abs();
    match x {
        Nan => Nan,
        Inf(neg) => if neg { num(0, 0) } else { x },
        _ if x.is_zero() => num(0, 0),
        _ if order(size, num(6400, 0)).is_gt() => if negative(x) { num(0, EMIN) } else { Inf(false) },
        _ => {
            let whole = with_sign(size.round(0, Round::Even), negative(x));
            let r = dec(near(x.sub(whole)).mul(LN10).exp().near());
            let k = whole.to_f64() as i32;
            r.mul(num(1, k / 2)).mul(num(1, k - k / 2))
        }
    }
}
/// The logarithm in binary digits, and how many times ln(10) is missing.
fn ln_quad(x: Dec) -> (Quad, i64) {
    const FAR: i32 = 4464;
    if order(x, num(1, FAR)).is_gt() {
        return (near(x.mul(num(1, -FAR))).ln().near(), FAR as i64);
    }
    if order(x, num(1, -FAR)).is_lt() {
        return (near(x.mul(num(1, FAR))).ln().near(), -FAR as i64);
    }
    let q = near(x);
    let (mut l, e) = (q.ln().near(), q.sub(ONE).near());
    if size(&e, &HALF).is_lt() {
        // near 1 the digits lost on the way to binary count
        let d = e.sub(near(x.sub(num(1, 0)))).near();
        l = l.sub(d.div(q).near()).near();
    }
    (l, 0)
}
/// The logarithm of a number above zero.
pub fn ln(x: Dec) -> Dec {
    let Num { .. } = x else { return x };
    let (l, tens) = ln_quad(x);
    dec(if tens == 0 { l } else { l.add(LN10.mul(Quad::int(tens)).near()).near() })
}
pub fn log10(x: Dec) -> Dec {
    let Num { .. } = x else { return x };
    let (l, tens) = ln_quad(x);
    let l = l.mul(LOG10_E.near()).near();
    dec(if tens == 0 { l } else { l.add(Quad::int(tens)).near() })
}

/// x^y, for any two numbers. MongoDB has the library's own functions for 10 and 2.
pub fn pow(x: Dec, y: Dec) -> Dec {
    let one = num(1, 0);
    if order(x, num(10, 0)).is_eq() {
        return exp10(y);
    }
    if order(x, num(2, 0)).is_eq() {
        return exp2(y);
    }
    if y.is_zero() || order(x, one).is_eq() {
        return one;
    }
    if x == Nan || y == Nan {
        return Nan;
    }
    let big = if negative(y) { order(x.abs(), one).is_lt() } else { order(x.abs(), one).is_gt() };
    if let Inf(_) = y {
        return match order(x.abs(), one) {
            Ordering::Equal => one,
            _ if big => Inf(false),
            _ => num(0, 0),
        };
    }
    let whole = y.round(0, Round::Even);
    let is_whole = order(whole, y).is_eq();
    let odd = is_whole && matches!(whole, Num { coef, exp: 0, .. } if coef & 1 == 1);
    if matches!(x, Inf(_)) || x.is_zero() {
        return with_sign(if big { Inf(false) } else { num(0, 0) }, odd && negative(x));
    }
    if negative(x) && !is_whole {
        return Nan;
    }
    let (high, low) = ln_two(x.abs());
    let l = y.mul(high);
    let low = fma(y, low, fma(y, high, l.neg()));
    let r = exp(l);
    match r {
        // these stay above zero whatever x is
        Inf(_) => r,
        _ if r.is_zero() => num(0, EMIN),
        _ => with_sign(fma(r, low, r), odd && negative(x)),
    }
}
/// The logarithm with 28 places, and 19 more in a second number.
fn ln_two(x: Dec) -> (Dec, Dec) {
    let l = exact(x).ln();
    let cut = |x: Quad| if x.e <= 0 { (0, x) } else { (shifted(&x, 192 - x.e as u32), x.sub(x.cut(x.e as u32))) };
    let (high, rest) = cut(l.abs().mul(power(28)));
    if high < 1 << 65 {
        // near 1, by the first terms of the series; the second number has the wrong sign there
        let t = x.sub(num(1, 0));
        let t2 = t.mul(t);
        let t3 = t.mul(t2);
        let rest = num(5, -1).neg().mul(t2).add(num(3333333333333333333333333333333333, -34).mul(t3)).add(num(25, -2).neg().mul(t.mul(t3)));
        let high = t.add(rest);
        return (high, high.sub(t).sub(rest));
    }
    let (low, _) = cut(rest.mul(power(19)));
    (Num { neg: l.neg, coef: high, exp: -28 }, Num { neg: l.neg, coef: low, exp: -47 })
}

// ---- angles ----

/// The digits of 1 / 2pi behind the point, the last word first.
fn turns(words: usize) -> Vec<u64> {
    // pi = 16 atan(1/5) - 4 atan(1/239)
    let atan = |k: u64| {
        let mut power = vec![0; words + 1];
        power[words] = 1;
        over(&mut power, k);
        let (mut sum, mut i) = (power.clone(), 3);
        while power.iter().any(|w| *w != 0) {
            over(&mut power, k * k);
            let mut term = power.clone();
            over(&mut term, i);
            if i % 4 == 3 { take(&mut sum, &term, 1) } else { sum = joined(&sum, &term) };
            i += 2;
        }
        sum
    };
    let mut pi = atan(5);
    times(&mut pi, 4);
    take(&mut pi, &atan(239), 1);
    // pi / 4 in the words after the point, and 1 / 8 divided by it
    let by = &pi[..words];
    let mut left = vec![0; words + 1];
    left[words - 1] = 1 << 61;
    let mut o: Vec<u64> = (0..words)
        .map(|_| {
            left.rotate_right(1);
            left[0] = 0;
            let top = (left[words] as u128) << 64 | left[words - 1] as u128;
            // never too high, and at most a few too low
            let mut q = (top / (by[words - 1] as u128 + 1)).min(u64::MAX as u128) as u64;
            take(&mut left, by, q);
            while left[words] != 0 || left[..words].iter().rev().cmp(by.iter().rev()).is_ge() {
                take(&mut left, by, 1);
                q += 1;
            }
            q
        })
        .collect();
    o.reverse();
    o
}
/// Subtracts k times a number.
fn take(a: &mut [u64], b: &[u64], k: u64) {
    let (mut c, mut borrow) = (0u128, false);
    for (i, w) in a.iter_mut().enumerate() {
        c += b.get(i).copied().unwrap_or(0) as u128 * k as u128;
        let (r, x) = w.overflowing_sub(c as u64);
        let (r, y) = r.overflowing_sub(borrow as u64);
        (*w, borrow) = (r, x || y);
        c >>= 64;
    }
}
fn joined(a: &[u64], b: &[u64]) -> Vec<u64> {
    let mut c = 0u128;
    a.iter()
        .zip(b)
        .map(|(a, b)| {
            c += *a as u128 + *b as u128;
            let r = c as u64;
            c >>= 64;
            r
        })
        .collect()
}
/// 10^exp / 2pi without its whole part: 384 bits behind the point.
fn modulus(exp: i32) -> [u64; 6] {
    static FEW: OnceLock<Vec<u64>> = OnceLock::new();
    static ALL: OnceLock<Vec<u64>> = OnceLock::new();
    const NEAR: i32 = 64;
    let words = |exp: i32| 9 + exp.max(0) as usize * 10 / 3 / 64; // bits enough for that many digits before the point
    let t = if exp <= NEAR { FEW.get_or_init(|| turns(words(NEAR))) } else { ALL.get_or_init(|| turns(words(EMAX))) };
    let mut m = t[t.len() - words(exp)..].to_vec();
    let (mut left, mut from) = (exp.unsigned_abs(), 0);
    while left > 0 {
        let k = left.min(19);
        if exp < 0 {
            over(&mut m, 10u64.pow(k));
        } else {
            times(&mut m[from..], 10u64.pow(k)); // whole turns don't count
            from = (from + 1).min(m.len() - 9); // and neither do digits that far behind
        }
        left -= k;
    }
    std::array::from_fn(|i| m[m.len() - 6 + i])
}
/// Takes whole quarters of a turn from an angle that isn't small: how many, and what is left.
fn quarters(neg: bool, coef: u128, exp: i32) -> (u64, Quad) {
    let m = modulus(exp);
    let mut p = m;
    times(&mut p, coef as u64);
    let mut high = m;
    times(&mut high, (coef >> 64) as u64);
    high.rotate_right(1);
    high[0] = 0;
    let mut p = Big(p).plus(&Big(high)).0;
    let mut k = p[5] >> 62;
    for i in (1..6).rev() {
        p[i] = p[i] << 2 | p[i - 1] >> 62;
    }
    // the nearest quarter
    let past = p[5] >> 63 == 1;
    if past {
        k += 1;
        p.iter_mut().for_each(|w| *w = !*w);
    }
    if neg {
        k = k.wrapping_neg();
    }
    let part = Quad::of(neg != past, 0, [p[2], p[3], p[4], p[5]]);
    (k & 3, part.cut(113).mul(HALF_PI.near()).near())
}
#[derive(Clone, Copy, PartialEq)]
enum Turn {
    Sin,
    Cos,
    Tan,
}
fn turn(x: Dec, f: Turn) -> Dec {
    let Num { neg, coef, exp } = x else { return Nan };
    if f == Turn::Sin && coef == 0 {
        return x;
    }
    let exp = if coef == 0 { -53 } else { exp };
    if exp < -52 {
        return match f {
            Turn::Sin => fma(x, TINY.neg(), x),
            Turn::Cos => num(TOP / 10, -33),
            Turn::Tan => fma(x, TINY, x),
        };
    }
    let (k, q) = if exp < -35 { (0, near(x)) } else { quarters(neg, coef, exp) };
    let r = match f {
        Turn::Tan if k % 2 == 1 => ONE.neg().div(q.tan().near()),
        Turn::Tan => q.tan(),
        _ => {
            // a cosine is a sine that is a quarter ahead
            let k = if f == Turn::Cos { k + 1 } else { k };
            if k % 2 == 1 { q.cos() } else { q.sin() }.signed(k & 2 != 0)
        }
    };
    dec(r.near())
}
pub fn sin(x: Dec) -> Dec {
    turn(x, Turn::Sin)
}
pub fn cos(x: Dec) -> Dec {
    turn(x, Turn::Cos)
}
pub fn tan(x: Dec) -> Dec {
    turn(x, Turn::Tan)
}

/// Is a number too small to be worked with in binary digits?
fn tiny(q: &Quad) -> bool {
    size(q, &KNOWN.0).is_lt()
}
/// TINY and 0.7
static KNOWN: LazyLock<(Quad, Quad)> = LazyLock::new(|| (near(TINY), near(num(7, -1))));
/// sqrt(1 - x^2) for a number near 1 or -1.
fn beside(x: Dec) -> Quad {
    near(fma(x, x, num(1, 0).neg())).neg().sqrt().near()
}
/// For numbers from -1 to 1, like the next one.
pub fn asin(x: Dec) -> Dec {
    let Num { neg, .. } = x else { return Nan };
    let q = near(x);
    if tiny(&q) {
        return fma(x, TINY, x);
    }
    dec(if size(&q, &KNOWN.1).is_le() { q.asin().near() } else { beside(x).acos().near().signed(neg) })
}
pub fn acos(x: Dec) -> Dec {
    let Num { neg, .. } = x else { return Nan };
    let q = near(x);
    if tiny(&q) {
        return PI_1_2;
    }
    if size(&q, &KNOWN.1).is_le() {
        return dec(q.acos().near());
    }
    if !neg && size(&q, &ONE).is_ge() {
        return num(0, EMIN);
    }
    let r = beside(x).asin().near();
    dec(if neg { HALF_PI.twice().near().sub(r).near() } else { r })
}
pub fn atan(x: Dec) -> Dec {
    match x {
        Nan => Nan,
        Inf(neg) => dec(HALF_PI.near()).mul(with_sign(num(1, 0), neg)),
        _ if x.is_zero() => x,
        _ => {
            let q = near(x);
            if tiny(&q) { fma(x, TINY, x) } else { dec(q.atan().near()) }
        }
    }
}
/// The angle of the point (x, y).
pub fn atan2(y: Dec, x: Dec) -> Dec {
    let (neg, left) = (negative(y), negative(x));
    let along = if left { PI } else { num(0, EMIN) };
    let r = match (y, x) {
        (Nan, _) | (_, Nan) => return Nan,
        (Inf(_), Inf(_)) => if left { PI_3_4 } else { PI_1_4 },
        (Inf(_), _) => PI_1_2,
        (_, Inf(_)) => along,
        _ if y.is_zero() => along,
        _ if x.is_zero() => PI_1_2,
        _ => {
            let z = y.div(x);
            if order(z.abs(), num(1, 36)).is_gt() {
                PI_1_2
            } else if order(z.abs(), num(1, -36)).is_lt() {
                if !left {
                    return z;
                }
                PI
            } else {
                let r = dec(near(z.abs()).atan().near());
                if left { PI.sub(r) } else { r }
            }
        }
    };
    with_sign(r, neg)
}

// ---- hyperbolic functions ----

pub fn sinh(x: Dec) -> Dec {
    hyperbolic(x, true)
}
pub fn cosh(x: Dec) -> Dec {
    hyperbolic(x, false)
}
fn hyperbolic(x: Dec, sine: bool) -> Dec {
    let neg = sine && negative(x);
    let Num { .. } = x else { return if x == Nan { Nan } else { Inf(neg) } };
    let (q, half, one) = (near(x), num(5, -1), num(1, 0));
    if size(&q, &KNOWN.0).is_le() {
        return if sine { fma(x, TINY, x) } else { one.add(TINY) };
    }
    if size(&q, &ONE).is_le() {
        return {
            let (s, c) = q.sinh_cosh();
            dec(if sine { s } else { c }.near())
        };
    }
    let x = x.abs();
    if size(&q, &Quad::int(64)).is_le() {
        let e = exp(x);
        let other = one.div(e).mul(if sine { half.neg() } else { half });
        return with_sign(fma(e, half, other), neg);
    }
    // the exponent in a whole part and the rest
    let shift = num(1099999999999999968955791700918272, 0);
    let whole = x.add(shift).sub(shift);
    let (n, m) = (near(whole), near(x.sub(whole)));
    let far = Quad::int(11000);
    let over = size(&n, &far).is_gt();
    let n = if over { n.sub(far).near() } else { n };
    if size(&n, &far).is_gt() {
        return Inf(neg);
    }
    let r = dec(n.exp().near().mul(m.exp().near()).near().half());
    with_sign(if over { r.mul(EXP_11000) } else { r }, neg)
}
pub fn tanh(x: Dec) -> Dec {
    match x {
        Nan => Nan,
        Inf(neg) => Num { neg, coef: 1, exp: 0 },
        _ if x.is_zero() => x,
        _ => {
            let q = near(x);
            if tiny(&q) { fma(x, TINY, x) } else { dec(q.tanh().near()) }
        }
    }
}
/// ln(2x) for a number with a large exponent.
fn ln_twice(coef: u128, exp: i32) -> Dec {
    let tens = LN10.near().mul(Quad::int(exp as i64)).near();
    dec(tens.add(near(num(coef, 0)).twice().ln().near()).near())
}
pub fn asinh(x: Dec) -> Dec {
    match x {
        Num { neg, coef: 0, .. } => Num { neg, coef: 0, exp: EMIN },
        Num { neg, coef, exp } if exp > 34 => with_sign(ln_twice(coef, exp), neg),
        Num { neg, .. } => {
            let q = near(x);
            // there are no smaller numbers with 113 digits, and those near them have fewer
            const LEAST: i32 = -16494;
            let q = match (q.e - LEAST).clamp(-1, 113) {
                -1 => Quad { neg, ..quad::ZERO },
                0 => if q.m == ONE.m { Quad { neg, ..quad::ZERO } } else { Quad { neg, e: LEAST + 1, ..ONE } },
                n => exact(x).round(n as u32),
            };
            dec(if q.is_zero() { q } else { q.asinh().near() })
        }
        _ => x,
    }
}
/// For numbers from 1.
pub fn acosh(x: Dec) -> Dec {
    match x {
        Num { .. } if order(x, num(103125, -5)).is_lt() => dec(near(fma(x, x, num(1, 0).neg()).sqrt()).asinh().near()),
        Num { coef, exp, .. } if exp > 34 => ln_twice(coef, exp),
        Num { .. } => dec(near(x).acosh().near()),
        _ => x,
    }
}
/// Only numbers from -1 to 1 have one.
pub fn atanh(x: Dec) -> Dec {
    let Num { neg, coef, exp } = x else { return Nan };
    if coef == 0 {
        return Num { neg, coef, exp: EMIN };
    }
    if exp <= -51 {
        return x;
    }
    let (x, one) = (x.abs(), num(1, 0));
    let rest = one.sub(x);
    if rest.is_zero() {
        return Inf(neg);
    }
    if matches!(rest, Num { neg: true, .. }) {
        return Nan;
    }
    let y = x.div(rest);
    with_sign(dec(near(y.add(y)).ln_1p().near().half()), neg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Dec {
        Dec::parse(s).unwrap()
    }
    fn text(x: Dec) -> String {
        crate::expr::dec_string(&x.bytes())
    }
    /// The answers are those of MongoDB 9.0.9.
    #[test]
    fn as_in_mongodb() {
        let cases: [(fn(Dec) -> Dec, &str, &str); 12] = [
            (exp, "1.000000000000000000073", "2.718281828459045235558722044830173"),
            (sinh, "1.000000000000000000073", "1.175201193643801456995026736937113"), // compared with 1 wrongly
            (cosh, "1.000000000000000000056", "1.543080634815243778543716887601115"),
            (acos, "-0.87851", "2.643530569919093750857613060898262"), // two numbers are equally near
            (log10, "0.8", "-0.09691001300805641435878331582652093"),
            (log10, "1000", "3"),
            (ln, "1E-6176", "-14220.76553433122614449511522413063"),
            (tan, "0", "0E-40"),
            (asinh, "0", "0E-6176"),
            (cos, "0", "1.000000000000000000000000000000000"),
            (ln, "NaN", "NaN"),
            (exp, "-Infinity", "0"),
        ];
        for (f, x, r) in cases {
            assert_eq!(text(f(d(x))), r, "of {x}");
        }
    }
    #[test]
    fn powers() {
        let p = |x, y| text(pow(d(x), d(y)));
        assert_eq!(p("3", "2"), "9.000000000000000000000000000000001");
        assert_eq!(p("10", "2"), "1E+2"); // 10 and 2 have functions of their own
        assert_eq!(p("10", "0"), "0");
        assert_eq!(p("2", "0"), "1");
        assert_eq!(p("2", "-0.5"), "0.7071067811865475244008443621048490");
        assert_eq!(p("-3", "9223372036854775807"), "Infinity");
        assert_eq!(p("-2.5", "0.5"), "NaN");
    }
    /// Any number has to give an answer, also the ones with the largest and smallest exponents.
    #[test]
    fn limits() {
        let all: [fn(Dec) -> Dec; 17] = [exp, ln, log10, sin, cos, tan, asin, acos, atan, sinh, cosh, tanh, asinh, acosh, atanh, exp2, exp10];
        for x in ["0", "-0", "1E-6176", "9.999999999999999999999999999999999E+6144", "-9.999999999999999999999999999999999E+6144", "0.9999999999999999999999999999999999", "-1", "Infinity", "NaN"] {
            for f in all {
                f(d(x));
            }
            for y in ["0", "1E-6176", "-9E+6144", "9E+6144", "3", "-Infinity"] {
                pow(d(x), d(y));
                atan2(d(x), d(y));
            }
        }
    }
}
#[cfg(test)]
mod timing {
    use super::*;
    #[test]
    fn timing() {
        let v: Vec<Dec> = (0..1000u128).map(|i| num(1_000_000_000_123 + i * 48_123_456_777, -12)).collect();
        let small: Vec<Dec> = (0..1000u128).map(|i| num(1_123 + i * 998_456_777, -12)).collect();
        let q: Vec<Quad> = v.iter().map(|x| near(*x)).collect();
        let s: Vec<Quad> = small.iter().map(|x| near(*x)).collect();
        fn t<T: Copy, R>(name: &str, v: &[T], f: impl Fn(T) -> R) {
            for x in v { std::hint::black_box(f(*x)); }
            let t = std::time::Instant::now();
            for _ in 0..50 { for x in v { std::hint::black_box(f(std::hint::black_box(*x))); } }
            println!("{name:10} {:6.0} ns", t.elapsed().as_nanos() as f64 / 50.0 / v.len() as f64);
        }
        t("near", &v, near); t("exact", &v, exact);
        t("order far", &v, |x| x.order(num(1, 4464))); t("order", &v, |x| x.order(num(15000, 0))); t("cmp_f64", &small, |x| x.cmp_f64(1.0)); t("two_parts", &v, two_parts); t("ln_quad", &v, ln_quad); t("fma", &small, |x| fma(x, x, num(1, 0).neg())); t("dmul", &v, |x| x.mul(num(1234567, -5))); t("dadd", &v, |x| x.add(num(1234567, -5))); t("ddiv", &v, |x| num(1, 0).div(x)); t("beside", &small, beside); t("ln_two", &v, ln_two); t("quarters", &small, |x| { let Num { neg, coef, exp } = x else { panic!() }; quarters(neg, coef, exp) });
        for x in [1.5, 3.0] { let y = num((x * 10.0) as u128, -1); t("pow", &v, |x| pow(x, y)); }
        let r: Vec<Quad> = q.iter().map(|x| x.ln().near()).collect();
        t("dec", &r, dec);
        t("mul", &q, |x| x.mul(LN2)); t("add", &q, |x| x.add(LN2)); t("sub", &q, |x| x.sub(LN2)); t("div", &q, |x| LN2.div(x)); t("round", &q, |x| x.round(113)); t("sqrt", &q, |x| x.sqrt());t("size", &q, |x| x.size(&LN2));
        t("Qexp", &s, |x| x.exp()); t("Qln", &q, |x| x.ln()); t("Qpair", &s, |x| x.sin());  t("Qatan", &s, |x| x.atan()); t("Qasin", &s, |x| x.asin()); t("Qtanh", &s, |x| x.tanh());
        for (n, f) in [("exp", exp as fn(Dec) -> Dec), ("sin", sin), ("cosh", cosh), ("tanh", tanh), ("tan", tan), ("atan", atan), ("asin", asin), ("acos", acos), ("asinh", asinh), ("atanh", atanh)] { t(n, &small, f); }
        for (n, f) in [("ln", ln as fn(Dec) -> Dec), ("log10", log10), ("sqrt", sqrt), ("acosh", acosh)] { t(n, &v, f); }
    }
}

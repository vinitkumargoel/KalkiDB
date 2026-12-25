//! Decimal128: exact arithmetic to 34 digits, rounding halves to even, as IEEE 754 asks.
use std::cmp::Ordering;

const DIGITS: u32 = 34;
const BIAS: i32 = 6176;
const EMIN: i32 = -BIAS;
const EMAX: i32 = 6111;

/// coef * 10^exp, or something that is not a finite number.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Dec {
    Nan,
    Inf(bool),
    Num { neg: bool, coef: u128, exp: i32 },
}
use Dec::*;

/// An unsigned number of 256 bits, least significant word first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Wide([u64; 4]);
impl Wide {
    fn of(x: u128) -> Wide {
        Wide([x as u64, (x >> 64) as u64, 0, 0])
    }
    fn low(self) -> u128 {
        debug_assert!(self.0[2] == 0 && self.0[3] == 0);
        self.0[0] as u128 | (self.0[1] as u128) << 64
    }
    fn is_zero(&self) -> bool {
        self.0 == [0; 4]
    }
    fn times(self, k: u64) -> Wide {
        let mut c = 0u128;
        let r = Wide(self.0.map(|w| {
            c += w as u128 * k as u128;
            let r = c as u64;
            c >>= 64;
            r
        }));
        debug_assert!(c == 0, "too large for 256 bits");
        r
    }
    /// Divides by k; the remainder comes second.
    fn over(self, k: u64) -> (Wide, u64) {
        let (mut q, mut r) = ([0; 4], 0u128);
        for i in (0..4).rev() {
            let x = r << 64 | self.0[i] as u128;
            q[i] = (x / k as u128) as u64;
            r = x % k as u128;
        }
        (Wide(q), r as u64)
    }
    fn add(self, o: Wide) -> Wide {
        let mut c = 0u128;
        Wide(std::array::from_fn(|i| {
            c += self.0[i] as u128 + o.0[i] as u128;
            let r = c as u64;
            c >>= 64;
            r
        }))
    }
    fn sub(self, o: Wide) -> Wide {
        let mut borrow = false;
        Wide(std::array::from_fn(|i| {
            let (a, x) = self.0[i].overflowing_sub(o.0[i]);
            let (b, y) = a.overflowing_sub(borrow as u64);
            borrow = x || y;
            b
        }))
    }
    fn mul(a: u128, b: u128) -> Wide {
        let high = Wide::of(a).times((b >> 64) as u64).0;
        Wide::of(a).times(b as u64).add(Wide([0, high[0], high[1], high[2]]))
    }
    fn ten(mut self, mut n: u32) -> Wide {
        while n > 0 {
            let k = n.min(19);
            self = self.times(10u64.pow(k));
            n -= k;
        }
        self
    }
    fn cmp(&self, o: &Wide) -> Ordering {
        self.0.iter().rev().cmp(o.0.iter().rev())
    }
    fn bit(&self, i: usize) -> bool {
        self.0[i / 64] >> (i % 64) & 1 == 1
    }
    fn double(self, low: bool) -> Wide {
        let mut r = self.add(self);
        r.0[0] |= low as u64;
        r
    }
    /// Quotient and remainder by a nonzero number below 2^127.
    fn div(self, d: u128) -> (Wide, u128) {
        let (d, mut q, mut r) = (Wide::of(d), Wide([0; 4]), Wide([0; 4]));
        for i in (0..256).rev() {
            r = r.double(self.bit(i));
            let one = r.cmp(&d) != Ordering::Less;
            if one {
                r = r.sub(d);
            }
            q = q.double(one);
        }
        (q, r.low())
    }
    fn digits(mut self) -> u32 {
        let mut n = 0;
        while self.0[2] != 0 || self.0[3] != 0 {
            self = self.over(10u64.pow(19)).0;
            n += 19;
        }
        n + self.low().checked_ilog10().map_or(0, |d| d + 1)
    }
}

/// The nearest value that fits, from an exact one; `more` says that a little was left out.
fn fit(neg: bool, mut c: Wide, mut exp: i32, mut more: bool) -> Dec {
    let mut cut = (c.digits() as i32 - DIGITS as i32).max(EMIN.saturating_sub(exp)).max(0);
    if cut > 90 {
        (c, more, exp, cut) = (Wide([0; 4]), false, EMIN, 0); // far below the smallest
    }
    if cut > 0 {
        exp += cut;
        for _ in 1..cut {
            let (q, r) = c.over(10);
            c = q;
            more |= r != 0;
        }
        let (q, r) = c.over(10);
        c = q;
        if r > 5 || r == 5 && (more || c.0[0] & 1 == 1) {
            c = c.add(Wide::of(1));
        }
        if c.digits() > DIGITS {
            (c, exp) = (c.over(10).0, exp + 1);
        }
    }
    let mut coef = c.low();
    if coef == 0 {
        exp = exp.clamp(EMIN, EMAX);
    }
    while exp > EMAX {
        if coef >= 10u128.pow(DIGITS - 1) {
            return Inf(neg);
        }
        (coef, exp) = (coef * 10, exp - 1);
    }
    Num { neg, coef, exp }
}
/// Drops zeros at the end while the exponent is below what the operation prefers.
fn trim(mut c: Wide, mut exp: i32, want: i32) -> (Wide, i32) {
    while exp < want && !c.is_zero() {
        let (q, r) = c.over(10);
        if r != 0 {
            break;
        }
        (c, exp) = (q, exp + 1);
    }
    (c, if c.is_zero() { want } else { exp })
}

impl Dec {
    pub fn read(v: &[u8]) -> Dec {
        let bits = u128::from_le_bytes(v[..16].try_into().unwrap());
        let neg = bits >> 127 == 1;
        match bits >> 122 & 31 {
            31 => return Nan,
            30 => return Inf(neg),
            _ => {}
        }
        // the second form only spells coefficients that are too large, which count as zero
        if bits >> 125 & 3 == 3 {
            return Num { neg, coef: 0, exp: (bits >> 111) as i32 & 0x3FFF };
        }
        let coef = bits & ((1 << 113) - 1);
        Num { neg, coef: if coef < 10u128.pow(DIGITS) { coef } else { 0 }, exp: ((bits >> 113) as i32 & 0x3FFF) - BIAS }
    }
    pub fn bytes(self) -> [u8; 16] {
        match self {
            Nan => 31u128 << 122,
            Inf(neg) => (neg as u128) << 127 | 30 << 122,
            Num { neg, coef, exp } => (neg as u128) << 127 | ((exp + BIAS) as u128) << 113 | coef,
        }
        .to_le_bytes()
    }
    pub fn int(i: i64) -> Dec {
        Num { neg: i < 0, coef: i.unsigned_abs() as u128, exp: 0 }
    }
    /// The first 15 digits of a double, which is what MongoDB takes.
    pub fn from_f64(d: f64) -> Dec {
        if d.is_nan() {
            return Nan;
        }
        if d.is_infinite() {
            return Inf(d < 0.0);
        }
        if d == 0.0 {
            return Num { neg: d.is_sign_negative(), coef: 0, exp: 0 };
        }
        Dec::parse(&format!("{d:.14e}")).unwrap_or(Nan)
    }
    /// A double to 34 digits, which is how sums take it in.
    pub fn from_f64_full(d: f64) -> Dec {
        if d == 0.0 || !d.is_finite() { Dec::from_f64(d) } else { Dec::parse(&format!("{d:.50e}")).map_or(Nan, |x| x.trim()) }
    }
    fn trim(self) -> Dec {
        let Num { neg, coef, exp } = self else { return self };
        let (c, exp) = trim(Wide::of(coef), exp, 0);
        Num { neg, coef: c.low(), exp }
    }
    pub fn parse(s: &str) -> Option<Dec> {
        let neg = s.starts_with('-');
        let t = s.strip_prefix(['+', '-']).unwrap_or(s);
        if t.eq_ignore_ascii_case("nan") {
            return Some(Nan);
        }
        if t.eq_ignore_ascii_case("infinity") || t.eq_ignore_ascii_case("inf") {
            return Some(Inf(neg));
        }
        let (m, e) = t.split_once(['e', 'E']).unwrap_or((t, "0"));
        let (a, b) = m.split_once('.').unwrap_or((m, ""));
        let mut e = e.parse::<i32>().ok()?.clamp(-1_000_000, 1_000_000).checked_sub(i32::try_from(b.len()).ok()?)?;
        if a.len() + b.len() == 0 || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()) {
            return None;
        }
        let (mut c, mut n, mut more) = (Wide::of(0), 0, false);
        for d in a.bytes().chain(b.bytes()).map(|c| c - b'0').skip_while(|d| *d == 0) {
            if n < 60 {
                c = c.times(10).add(Wide::of(d as u128));
                n += 1;
            } else {
                more |= d != 0;
                e = e.checked_add(1)?;
            }
        }
        Some(fit(neg, c, e, more))
    }
    pub fn to_f64(self) -> f64 {
        match self {
            Nan => f64::NAN,
            Inf(neg) => [f64::INFINITY, f64::NEG_INFINITY][neg as usize],
            Num { neg, coef, exp } => {
                let d: f64 = format!("{coef}e{exp}").parse().unwrap_or(0.0);
                if neg { -d } else { d }
            }
        }
    }
    /// The whole part as an integer, and whether that was all of it.
    pub fn to_i64(self) -> Option<(i64, bool)> {
        let Num { neg, coef, exp } = self else { return None };
        let (c, exact) = match exp {
            _ if coef == 0 => (0, true),
            1.. => (coef.checked_mul(10u128.checked_pow(exp as u32)?)?, true),
            -38..=0 => (coef / 10u128.pow(-exp as u32), coef % 10u128.pow(-exp as u32) == 0),
            _ => (0, false),
        };
        let i = i128::try_from(c).ok()?;
        Some((i64::try_from(if neg { -i } else { i }).ok()?, exact))
    }
    pub fn neg(self) -> Dec {
        match self {
            Nan => Nan,
            Inf(n) => Inf(!n),
            Num { neg, coef, exp } => Num { neg: !neg, coef, exp },
        }
    }
    pub fn is_neg(self) -> bool {
        matches!(self, Inf(true) | Num { neg: true, coef: 1.., .. })
    }
    pub fn abs(self) -> Dec {
        match self {
            Inf(_) => Inf(false),
            Num { coef, exp, .. } => Num { neg: false, coef, exp },
            Nan => Nan,
        }
    }
    pub fn is_zero(self) -> bool {
        matches!(self, Num { coef: 0, .. })
    }
    pub fn add(self, o: Dec) -> Dec {
        let (a, b) = match (self, o) {
            (Nan, _) | (_, Nan) => return Nan,
            (Inf(x), Inf(y)) => return if x == y { self } else { Nan },
            (Inf(_), _) => return self,
            (_, Inf(_)) => return o,
            // the one with the higher exponent first
            (Num { exp: x, .. }, Num { exp: y, .. }) => if x >= y { (self, o) } else { (o, self) },
        };
        let (Num { neg: na, coef: ca, exp: ea }, Num { neg: nb, coef: cb, exp: eb }) = (a, b) else { return Nan };
        if ca == 0 {
            return if cb == 0 { Num { neg: na && nb, coef: 0, exp: eb } } else { b };
        }
        let gap = (ea - eb) as u32;
        let up = gap.min(40);
        let x = Wide::of(ca).ten(up);
        // what lies more than 40 digits below only matters for rounding
        let low = gap - up;
        let y = if low >= DIGITS + 5 { 0 } else { cb / 10u128.pow(low.min(38)) };
        let more = cb != 0 && (low >= DIGITS + 5 || !cb.is_multiple_of(10u128.pow(low.min(38))));
        let y = Wide::of(y);
        let exp = ea - up as i32;
        if na == nb {
            return fit(na, x.add(y), exp, more);
        }
        match x.cmp(&y) {
            Ordering::Equal => Num { neg: false, coef: 0, exp },
            Ordering::Less => fit(nb, y.sub(x), exp, more),
            Ordering::Greater => fit(na, if more { x.sub(y).sub(Wide::of(1)) } else { x.sub(y) }, exp, more),
        }
    }
    pub fn sub(self, o: Dec) -> Dec {
        self.add(o.neg())
    }
    pub fn mul(self, o: Dec) -> Dec {
        match (self, o) {
            (Nan, _) | (_, Nan) => Nan,
            (Num { neg: a, coef: x, exp: p }, Num { neg: b, coef: y, exp: q }) => fit(a != b, Wide::mul(x, y), p + q, false),
            _ if self.is_zero() || o.is_zero() => Nan,
            _ => Inf(self.is_neg() != o.is_neg()),
        }
    }
    pub fn div(self, o: Dec) -> Dec {
        match (self, o) {
            (Nan, _) | (_, Nan) | (Inf(_), Inf(_)) => Nan,
            (Inf(a), Num { neg, .. }) => Inf(a != neg),
            (Num { neg, .. }, Inf(b)) => Num { neg: neg != b, coef: 0, exp: EMIN },
            (Num { coef: 0, .. }, Num { coef: 0, .. }) => Nan,
            (Num { neg, .. }, Num { neg: n, coef: 0, .. }) => Inf(neg != n),
            (Num { neg: a, coef: x, exp: p }, Num { neg: b, coef: y, exp: q }) => {
                let k = (DIGITS + 2 + Wide::of(y).digits()).saturating_sub(Wide::of(x).digits());
                let (r, rest) = Wide::of(x).ten(k).div(y);
                let exp = p - q - k as i32;
                let (r, exp) = if rest == 0 { trim(r, exp, p - q) } else { (r, exp) };
                fit(a != b, r, exp, rest != 0)
            }
        }
    }
    /// What is left of a whole division, with the sign of the first number.
    pub fn rem(self, o: Dec) -> Dec {
        match (self, o) {
            (Num { .. }, Inf(_)) => self,
            (Num { neg, coef: x, exp: p }, Num { coef: y @ 1.., exp: q, .. }) => {
                let exp = p.min(q);
                if q - p >= DIGITS as i32 {
                    return self; // far smaller than the divisor
                }
                if q > p {
                    let (x, y) = (Wide::of(x), Wide::of(y).ten((q - p) as u32));
                    return match x.cmp(&y) {
                        Ordering::Less => self,
                        _ => Num { neg, coef: x.div(y.low()).1, exp },
                    };
                }
                let mut r = x % y;
                for _ in 0..(p - q) / 19 {
                    r = Wide::of(r).times(10u64.pow(19)).div(y).1;
                }
                r = Wide::of(r).ten(((p - q) % 19) as u32).div(y).1;
                Num { neg, coef: r, exp }
            }
            _ => Nan,
        }
    }
    /// Rounds to a number of digits after the point (before it when negative).
    pub fn round(self, places: i32, how: Round) -> Dec {
        let Num { neg, coef, exp } = self else { return self };
        let drop = -places - exp;
        if drop <= 0 {
            // zeros are added as long as there is room for them
            let k = if coef == 0 { -drop } else { (-drop).min((DIGITS - Wide::of(coef).digits()) as i32) };
            return Num { neg, coef: if coef == 0 { 0 } else { coef * 10u128.pow(k as u32) }, exp: exp - k };
        }
        let (q, r, half) = match 10u128.checked_pow(drop as u32) {
            Some(k) => (coef / k, coef % k, k / 2),
            None => (0, coef, u128::MAX),
        };
        let up = match how {
            Round::Even => r > half || r == half && q % 2 == 1,
            Round::Zero => false,
            Round::Down => neg && r > 0,
            Round::Up => !neg && r > 0,
        };
        Num { neg, coef: q + up as u128, exp: (-places).clamp(EMIN, EMAX) }
    }
    pub fn sqrt(self) -> Dec {
        match self {
            Inf(false) | Num { coef: 0, .. } => match self {
                Num { neg, coef, exp } => Num { neg, coef, exp: exp.div_euclid(2) },
                x => x,
            },
            Num { neg: false, coef, exp } => {
                // an even exponent, and digits enough for 35 in the root
                let mut k = 2 * (DIGITS + 1) - Wide::of(coef).digits();
                k += (exp - k as i32).rem_euclid(2) as u32;
                let x = Wide::of(coef).ten(k);
                let (mut lo, mut hi) = (0u128, 10u128.pow(36));
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    if Wide::mul(mid, mid).cmp(&x) == Ordering::Greater { hi = mid } else { lo = mid }
                }
                let exact = Wide::mul(lo, lo) == x;
                let e = (exp - k as i32) / 2;
                let (c, e) = if exact { trim(Wide::of(lo), e, exp.div_euclid(2)) } else { (Wide::of(lo), e) };
                fit(false, c, e, !exact)
            }
            _ => Nan,
        }
    }
    /// The first digits as if there were always 34, and the exponent that goes with them.
    fn full(self) -> (i32, u128) {
        let Num { coef, exp, .. } = self else { return (0, 0) };
        let k = DIGITS - Wide::of(coef).digits().min(DIGITS);
        (exp - k as i32, coef * 10u128.pow(k))
    }
    /// Compares with a finite double, exactly.
    fn cmp_f64(self, d: f64) -> Ordering {
        let near = self.to_f64();
        if near != d {
            return near.partial_cmp(&d).unwrap_or(Ordering::Equal);
        }
        if self.is_zero() || d == 0.0 {
            return if self.is_zero() { Ordering::Equal } else if self.is_neg() { Ordering::Less } else { Ordering::Greater };
        }
        // all digits a double can have
        let s = format!("{:.770e}", d.abs());
        let (m, e) = s.split_once('e').unwrap();
        let (exp, coef) = self.full();
        let mine = coef.to_string();
        let theirs = m.bytes().filter(|b| *b != b'.');
        let o = (exp + DIGITS as i32 - 1).cmp(&e.parse().unwrap()).then_with(|| mine.bytes().chain(std::iter::repeat(b'0')).zip(theirs).map(|(a, b)| a.cmp(&b)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal));
        if self.is_neg() { o.reverse() } else { o }
    }
    /// For index keys: the largest double not above this number, and the digits when there is something left over.
    pub fn split(self) -> (f64, Option<[u8; 18]>) {
        let near = self.to_f64();
        if !matches!(self, Num { .. }) {
            return (near, None);
        }
        let o = if near.is_infinite() { if near > 0.0 { Ordering::Less } else { Ordering::Greater } } else { self.cmp_f64(near) };
        if o == Ordering::Equal {
            return (near, None);
        }
        let floor = if o == Ordering::Less { near.next_down() } else { near };
        let (exp, coef) = self.full();
        let mut b = [0; 18];
        b[..2].copy_from_slice(&((exp + 10_000) as u16).to_be_bytes());
        b[2..].copy_from_slice(&coef.to_be_bytes());
        if self.is_neg() {
            b.iter_mut().for_each(|x| *x = !*x);
        }
        (floor, Some(b))
    }
}
#[derive(Clone, Copy)]
pub enum Round {
    Even,
    Zero,
    Down,
    Up,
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
    #[test]
    fn arithmetic() {
        for (a, op, b, want) in [
            ("0.1", '+', "0.2", "0.3"),
            ("12345678901234567890.12", '+', "0.01", "12345678901234567890.13"),
            ("1E+40", '-', "1", "1.000000000000000000000000000000000E+40"),
            ("1E+6111", '-', "1E-6176", "1.000000000000000000000000000000000E+6111"),
            ("9.999999999999999999999999999999999E+6144", '+', "9E+6144", "Infinity"),
            ("1.50", '-', "1.5", "0.00"),
            ("9999999999999999999999999999999999", '+', "1", "1.000000000000000000000000000000000E+34"),
            ("9999999999999999999999999999999999", '*', "9999999999999999999999999999999999", "9.999999999999999999999999999999998E+67"),
            ("3", '/', "7", "0.4285714285714285714285714285714286"),
            ("10.00", '/', "2", "5.00"),
            ("1", '/', "8", "0.125"),
            ("-10.5", '%', "0.4", "-0.1"),
            ("1E+100", '%', "7", "4"),
            ("5", '%', "1E+60", "5"),
            ("1E-6176", '/', "10", "0E-6176"),
        ] {
            let (x, y) = (d(a), d(b));
            let r = match op {
                '+' => x.add(y),
                '-' => x.sub(y),
                '*' => x.mul(y),
                '/' => x.div(y),
                _ => x.rem(y),
            };
            assert_eq!(text(r), want, "{a} {op} {b}");
        }
        assert_eq!(text(d("2").sqrt()), "1.414213562373095048801688724209698");
        assert_eq!(text(d("4.00").sqrt()), "2.0");
        assert_eq!(text(d("2.5").round(0, Round::Even)), "2");
        assert_eq!(text(d("1234").round(-2, Round::Even)), "1.2E+3");
        assert_eq!(text(d("-1.5").round(0, Round::Down)), "-2");
        assert_eq!(text(Dec::from_f64(0.1)), "0.100000000000000");
        assert_eq!(d("9223372036854775807.5").to_i64(), Some((i64::MAX, false)));
    }
    #[test]
    fn order_against_doubles() {
        assert_eq!(d("0.1").cmp_f64(0.1), Ordering::Less);
        assert_eq!(d("0.5").cmp_f64(0.5), Ordering::Equal);
        assert_eq!(d("0.1000000000000000055511151231257828").cmp_f64(0.1), Ordering::Greater);
        assert_eq!(d("-0.1").cmp_f64(-0.1), Ordering::Greater);
        assert_eq!(d("1E-6000").cmp_f64(0.0), Ordering::Greater);
        assert_eq!(d("9007199254740993").cmp_f64(9007199254740992.0), Ordering::Greater);
    }
}

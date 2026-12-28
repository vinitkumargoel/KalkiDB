//! Decimal128: exact arithmetic to 34 digits, rounding halves to even, as IEEE 754 asks.
use std::cmp::Ordering;
use std::io::Write as _;

/// The digits of a coefficient, what is added to an exponent as it is stored, and the least and most of an exponent.
pub(crate) const DIGITS: u32 = 34;
const BIAS: i32 = 6176;
pub(crate) const EMIN: i32 = -BIAS;
pub(crate) const EMAX: i32 = 6111;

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
    /// Quotient and remainder by a nonzero number below 2^127: long division with 64-bit digits.
    fn div(self, d: u128) -> (Wide, u128) {
        if d >> 64 == 0 {
            let (q, r) = self.over(d as u64);
            return (q, r as u128);
        }
        let n = self.0;
        let shift = d.leading_zeros(); // at least 1
        let d = d << shift;
        let (hi, lo) = (d >> 64, d as u64 as u128);
        // the number, moved along with the divisor, needs one digit more
        let mut u: [u64; 5] = std::array::from_fn(|i| {
            let low = if i > 0 { n[i - 1] >> (64 - shift) } else { 0 };
            if i < 4 { n[i] << shift | low } else { low }
        });
        let mut q = [0u64; 4];
        for j in (0..3).rev() {
            let top = (u[j + 2] as u128) << 64 | u[j + 1] as u128;
            // a guess from the first digits is at most two too high
            let (mut g, mut rest) = if u[j + 2] as u128 >= hi { (u64::MAX as u128, top - u64::MAX as u128 * hi) } else { (top / hi, top % hi) };
            while rest >> 64 == 0 && g * lo > (rest << 64 | u[j] as u128) {
                g -= 1;
                rest += hi;
            }
            let part = Wide::mul(d, g).0;
            let mut borrow = false;
            for i in 0..3 {
                let (a, x) = u[j + i].overflowing_sub(part[i]);
                let (b, y) = a.overflowing_sub(borrow as u64);
                (u[j + i], borrow) = (b, x || y);
            }
            debug_assert!(!borrow);
            q[j] = g as u64;
        }
        (Wide(q), ((u[1] as u128) << 64 | u[0] as u128) >> shift)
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
    if !more && c.0[2] | c.0[3] == 0 && c.low() < 10u128.pow(DIGITS) && (EMIN..=EMAX).contains(&exp) {
        return Num { neg, coef: c.low(), exp };
    }
    let mut cut = (c.digits() as i32 - DIGITS as i32).max(EMIN.saturating_sub(exp)).max(0);
    if cut > 90 {
        (c, more, exp, cut) = (Wide([0; 4]), false, EMIN, 0); // far below the smallest
    }
    if cut > 0 {
        exp += cut;
        let mut left = cut as u32 - 1;
        while left > 0 {
            let k = left.min(19);
            let (q, r) = c.over(10u64.pow(k));
            c = q;
            more |= r != 0;
            left -= k;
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
    for k in [16, 16, 8, 4, 2, 1] {
        if exp + k <= want && !c.is_zero() {
            let (q, r) = c.over(10u64.pow(k as u32));
            if r == 0 {
                (c, exp) = (q, exp + k);
            }
        }
    }
    (c, if c.is_zero() { want } else { exp })
}

/// How a coefficient with its power of ten compares with a positive double, when both fit in 256 bits as whole numbers.
fn cmp_exact(coef: u128, exp: i32, d: f64) -> Option<Ordering> {
    let e = (d.to_bits() >> 52) as i32 - 1075;
    let m = d.to_bits() & ((1 << 52) - 1) | 1 << 52;
    let bits = |tens: i32| tens.max(0) * 10 / 3 + 1;
    if !(-1074..2047 - 1075).contains(&e) || 114 + bits(exp) + (-e).max(0) > 255 || 53 + bits(-exp) + e.max(0) > 255 {
        return None;
    }
    let twos = |mut w: Wide, mut n: i32| {
        while n > 0 {
            w = w.times(1 << n.min(62));
            n -= 62;
        }
        w
    };
    let a = twos(Wide::of(coef).ten(exp.max(0) as u32), -e);
    let b = twos(Wide::of(m as u128).ten((-exp).max(0) as u32), e);
    Some(a.cmp(&b))
}
impl Dec {
    /// Order as the database has it: NaN before all others.
    pub fn order(self, o: Dec) -> Ordering {
        let rank = |x: Dec| match x {
            Nan => 0,
            Inf(true) => 1,
            Num { .. } => 2,
            Inf(false) => 3,
        };
        let (Num { neg: na, coef: ca, exp: ea }, Num { neg: nb, coef: cb, exp: eb }) = (self, o) else { return rank(self).cmp(&rank(o)) };
        let sign = |neg: bool, c: u128| if c == 0 { 0 } else if neg { -1 } else { 1 };
        let (sa, sb) = (sign(na, ca), sign(nb, cb));
        if sa != sb || sa == 0 {
            return sa.cmp(&sb);
        }
        let size = if ea == eb {
            ca.cmp(&cb)
        } else {
            // with the first digit in the same place, the rest can be lined up in 34 digits
            let ((xa, a), (xb, b)) = (self.full(), o.full());
            xa.cmp(&xb).then(a.cmp(&b))
        };
        if sa < 0 { size.reverse() } else { size }
    }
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
            return Num { neg, coef: 0, exp: ((bits >> 111) as i32 & 0x3FFF) - BIAS };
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
        let a = d.abs();
        if a < 1e15 && a.trunc() == a {
            // whole numbers need no digits worked out
            let up = 14 - (a as u64).ilog10();
            return Num { neg: d < 0.0, coef: (a as u64 * 10u64.pow(up)) as u128, exp: -(up as i32) };
        }
        // d.dddddddddddddde-x, straight from the stack
        let mut text = [0u8; 32];
        let mut rest = &mut text[..];
        if write!(rest, "{a:.14e}").is_err() {
            return Nan;
        }
        let left = rest.len();
        let text = &text[..32 - left];
        let digits = |b: &[u8]| b.iter().filter(|c| c.is_ascii_digit()).fold(0, |n, c| n * 10 + (c - b'0') as u64);
        let exp = digits(&text[17..]) as i32;
        Num { neg: d < 0.0, coef: digits(&text[..16]) as u128, exp: if text[17] == b'-' { -exp } else { exp } - 14 }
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
                const TENS: [f64; 23] = [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22];
                let d = match exp {
                    // both parts are exact, so one operation rounds once
                    0..=22 if coef < 1 << 53 => coef as f64 * TENS[exp as usize],
                    -22..0 if coef < 1 << 53 => coef as f64 / TENS[-exp as usize],
                    _ => format!("{coef}e{exp}").parse().unwrap_or(0.0),
                };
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
    pub fn cmp_f64(self, d: f64) -> Ordering {
        if matches!(self, Nan) || d.is_nan() {
            return d.is_nan().cmp(&matches!(self, Nan)); // NaN comes first
        }
        let near = self.to_f64();
        if near != d {
            return near.partial_cmp(&d).unwrap_or(Ordering::Equal);
        }
        if d.is_infinite() {
            // a number too large for a double is still below infinity
            let o = if matches!(self, Inf(_)) { Ordering::Equal } else { Ordering::Less };
            return if d < 0.0 { o.reverse() } else { o };
        }
        if self.is_zero() || d == 0.0 {
            return if self.is_zero() { Ordering::Equal } else if self.is_neg() { Ordering::Less } else { Ordering::Greater };
        }
        if let Num { neg, coef, exp } = self
            && let Some(o) = cmp_exact(coef, exp, d.abs())
        {
            return if neg { o.reverse() } else { o };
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
    fn the_second_form_keeps_its_exponent() {
        // it only spells coefficients that are too large, so it is a zero, with the exponent that it says
        for exp in [0, -4097, 6111, -6176] {
            let bytes = (3u128 << 125 | ((exp + 6176) as u128) << 111).to_le_bytes();
            assert_eq!(Dec::read(&bytes), Dec::Num { neg: false, coef: 0, exp }, "{exp}");
            assert_eq!(Dec::read(&Dec::read(&bytes).bytes()), Dec::read(&bytes), "{exp}");
        }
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
    fn long_division() {
        let mut x = 7u64;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // digits of all zeros and all ones are where a guess goes wrong
            [x, 0, u64::MAX, x >> 40, 1][(x >> 59) as usize % 5]
        };
        for _ in 0..200_000 {
            let n = Wide([next(), next(), next(), next()]);
            let d = ((next() >> 1) as u128) << 64 | next() as u128;
            if d == 0 {
                continue;
            }
            let (q, r) = n.div(d);
            assert!(r < d);
            // q * d + r == n, digit by digit
            let mut sum = [r as u64, (r >> 64) as u64, 0, 0, 0, 0];
            for (i, a) in q.0.iter().enumerate() {
                let mut c = 0u128;
                for (k, b) in [d as u64, (d >> 64) as u64, 0].iter().enumerate().filter(|(k, _)| i + k < 6) {
                    c += sum[i + k] as u128 + *a as u128 * *b as u128;
                    sum[i + k] = c as u64;
                    c >>= 64;
                }
                (i + 3..6).for_each(|k| {
                    c += sum[k] as u128;
                    sum[k] = c as u64;
                    c >>= 64;
                });
            }
            assert_eq!((&sum[..4], sum[4], sum[5]), (&n.0[..], 0, 0), "{:?} / {d}", n.0);
        }
    }
    #[test]
    fn exact_order() {
        let slow = |x: Dec, d: f64| {
            let s = format!("{:.770e}", d);
            let (m, e) = s.split_once('e').unwrap();
            let (exp, coef) = x.full();
            let theirs = m.bytes().filter(|b| *b != b'.');
            (exp + DIGITS as i32 - 1).cmp(&e.parse().unwrap()).then_with(|| coef.to_string().bytes().chain(std::iter::repeat(b'0')).zip(theirs).map(|(a, b)| a.cmp(&b)).find(|o| o.is_ne()).unwrap_or(Ordering::Equal))
        };
        let (mut x, mut seen) = (99u64, 0);
        for i in 0..100_000 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let exp = (x >> 50) as i32 % 45 - 35;
            let coef = (x as u128 * x.rotate_left(17) as u128 >> (x >> 57)) % 10u128.pow(DIGITS) + 1;
            let n = Num { neg: false, coef, exp };
            let near = n.to_f64();
            for d in [near, near.next_up(), near.next_down(), coef as f64, (i + 1) as f64] {
                if let Some(o) = cmp_exact(coef, exp, d) {
                    assert_eq!(o, slow(n, d), "{coef}E{exp} {d:e}");
                    seen += 1;
                }
            }
            let y = Num { neg: false, coef: coef / 10, exp: exp + 1 };
            assert_eq!(n.order(y), n.sub(y).coef_sign());
        }
        assert!(seen > 300_000);
    }
    impl Dec {
        fn coef_sign(self) -> Ordering {
            if self.is_zero() { Ordering::Equal } else if self.is_neg() { Ordering::Less } else { Ordering::Greater }
        }
    }
    #[test]
    fn order_against_doubles() {
        assert_eq!(d("0.1").cmp_f64(0.1), Ordering::Less);
        assert_eq!(d("0.5").cmp_f64(0.5), Ordering::Equal);
        assert_eq!(d("0.1000000000000000055511151231257828").cmp_f64(0.1), Ordering::Greater);
        assert_eq!(d("-0.1").cmp_f64(-0.1), Ordering::Greater);
        assert_eq!(d("1E-6000").cmp_f64(0.0), Ordering::Greater);
        assert_eq!(d("1E+6000").cmp_f64(f64::INFINITY), Ordering::Less);
        assert_eq!(d("-1E+6000").cmp_f64(f64::NEG_INFINITY), Ordering::Greater);
        assert_eq!(d("Infinity").cmp_f64(f64::INFINITY), Ordering::Equal);
        assert_eq!(d("NaN").cmp_f64(f64::NEG_INFINITY), Ordering::Less);
        assert_eq!(d("9007199254740993").cmp_f64(9007199254740992.0), Ordering::Greater);
    }
    #[test]
    fn doubles_convert_as_by_reading_their_text() {
        let mut x = 0x9e3779b97f4a7c15u64;
        for i in 0..100_000u64 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // all kinds of bits, and numbers as people write them
            for f in [f64::from_bits(x), (x % 1_000_000_000) as f64 / [1.0, 10.0, 1000.0, 1e9][i as usize % 4]] {
                if f != 0.0 && f.is_finite() {
                    assert_eq!(Dec::from_f64(f), Dec::parse(&format!("{f:.14e}")).unwrap(), "{f:e}");
                    assert_eq!(Dec::from_f64(-f), Dec::parse(&format!("{:.14e}", -f)).unwrap(), "{f:e}");
                }
            }
        }
    }
}

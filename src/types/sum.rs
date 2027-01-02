//! Sums and deviations with the digits MongoDB gives: doubles are added up with what each addition loses kept aside.
use crate::types::bson::*;
use crate::types::dec::{Dec, Round};
use crate::types::num::multiply;
use crate::types::pack::{self, Unpack};

const TWO32: i64 = 1 << 32;
const TWO53: u64 = 1 << 53;

/// a + b, and what rounding lost of it.
fn two(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let c = s - a;
    (s, (a - (s - c)) + (b - c))
}
/// A double to 34 digits: those of its exact value. Zeros at the end are kept when there would be more digits.
fn full(d: f64) -> Dec {
    let t = format!("{d:.60e}");
    match t.split_once('e') {
        Some((m, _)) if d.is_finite() && m.bytes().filter(u8::is_ascii_digit).skip(34).any(|c| c != b'0') => Dec::parse(&t).unwrap_or(Dec::from_f64(d)),
        _ => Dec::from_f64_full(d),
    }
}
/// A sum of doubles in two parts.
#[derive(Clone, Copy)]
struct Double {
    sum: f64,
    rest: f64,
    /// The simple sum, for when infinities have made the others NaN.
    plain: f64,
}
impl Double {
    const ZERO: Double = Double { sum: -0.0, rest: -0.0, plain: -0.0 };
    #[inline]
    fn add(&mut self, x: f64) {
        self.plain += x;
        // not exact when the rest is larger than x, but the last digit of a sum depends on it
        let y = x + self.rest;
        let rest = self.rest - (y - x);
        let (sum, lost) = two(self.sum, y);
        (self.sum, self.rest) = (sum, rest + lost);
    }
    /// A long may have more digits than a double: it goes in as two.
    fn add_i64(&mut self, x: i64) {
        let high = x / TWO32 * TWO32;
        self.add((x - high) as f64);
        self.add(high as f64);
    }
    fn get(&self) -> f64 {
        if self.sum.is_nan() { self.plain } else { self.sum }
    }
    fn dec(&self) -> Dec {
        if self.rest.is_nan() { full(self.plain) } else { full(self.sum).add(full(self.rest)) }
    }
    /// The value of a sum of whole numbers, when it fits.
    fn whole(&self) -> Option<i64> {
        let x = (self.sum as i128).saturating_add(self.rest as i128);
        i64::try_from(x).ok().filter(|_| self.sum.is_finite())
    }
}

/// A sum of numbers of any type. Its type is the widest of theirs.
#[derive(Clone)]
pub struct Sum {
    /// Whole numbers, for as long as a double could hold each step exactly.
    int: i64,
    all: Double,
    dec: Option<Box<Dec>>,
    pub n: u64,
    kind: u8,
    /// `all` is in use.
    wide: bool,
}
impl Sum {
    pub const ZERO: Sum = Sum { int: 0, all: Double::ZERO, dec: None, n: 0, kind: I32, wide: false };
    fn widen(&mut self) {
        if !self.wide {
            self.wide = true;
            if self.n > 0 {
                self.all = Double { sum: self.int as f64, rest: 0.0, plain: self.int as f64 };
            }
        }
    }
    /// Adds a number; false for any other value.
    #[inline]
    pub fn add(&mut self, e: &El) -> bool {
        match e.t {
            I32 | I64 => {
                self.add_whole(if e.t == I32 { rd32(e.v) as i32 as i64 } else { rd64(e.v) as i64 }, e.t == I64);
                return true;
            }
            DOUBLE => {
                self.add_f64(e.as_f64());
                return true;
            }
            DEC => {
                self.dec = Some(Box::new(self.dec.as_deref().copied().unwrap_or(Dec::int(0)).add(Dec::read(e.v))));
                self.kind = DEC;
            }
            _ => return false,
        }
        self.n += 1;
        true
    }
    /// Adds an int or a long.
    #[inline]
    pub fn add_whole(&mut self, x: i64, long: bool) {
        if long && self.kind == I32 {
            self.kind = I64;
        }
        let r = self.int.wrapping_add(x);
        if !self.wide && r.unsigned_abs() <= TWO53 && x.unsigned_abs() <= TWO53 {
            self.int = r;
        } else {
            self.widen();
            if long { self.all.add_i64(x) } else { self.all.add(x as f64) }
        }
        self.n += 1;
    }
    /// The same number so many times.
    pub fn add_times(&mut self, x: i64, long: bool, n: u64) {
        let all = x as i128 * n as i128;
        if n > 0 && !self.wide && self.int as i128 * all >= 0 && (self.int as i128 + all).unsigned_abs() <= TWO53 as u128 && x.unsigned_abs() <= TWO53 {
            self.int += all as i64;
            self.n += n;
            if long && self.kind == I32 {
                self.kind = I64;
            }
            return;
        }
        (0..n).for_each(|_| self.add_whole(x, long));
    }
    #[inline]
    pub fn add_f64(&mut self, x: f64) {
        self.widen();
        self.all.add(x);
        if self.kind != DEC {
            self.kind = DOUBLE;
        }
        self.n += 1;
    }
    /// That of so many doubles, when it is known what adding them up gives.
    pub fn of(sum: f64, n: u64) -> Sum {
        Sum { all: Double { sum, rest: 0.0, plain: sum }, n, kind: DOUBLE, wide: true, ..Sum::ZERO }
    }
    /// Does it hold whole numbers only, and so small a sum that a `Few` can come on top?
    pub fn exact(&self) -> bool {
        !self.wide && self.dec.is_none() && self.int.unsigned_abs() <= Few::MOST
    }
    /// Adds what others have added up. It gives what adding the numbers one by one does, if the sum is `exact`.
    pub fn join(&mut self, f: &Few) {
        debug_assert!(self.exact());
        self.int += f.sum;
        self.n += f.n;
        if f.long && self.kind == I32 {
            self.kind = I64;
        }
    }
    /// Adds `coef` * 10^`exp`, which is what `n` decimals add up to whose least exponent is `exp`. It gives what adding them one by one does,
    /// as no digit is lost on the way. False: that is not sure, and nothing has happened. No partial sum may be over 2^62 in units of the
    /// least of them.
    pub fn join_decs(&mut self, coef: i64, exp: i32, n: u64) -> bool {
        const DIGITS: u32 = 33;
        let had = self.dec.as_deref().copied().unwrap_or(Dec::int(0));
        let Dec::Num { coef: c, exp: e, .. } = had else { return false };
        let up = (e - exp).max(0) as u32;
        let fits = exp - e <= 0 || exp - e < DIGITS as i32 - 19;
        if !fits || up > DIGITS || c >= 10u128.pow(DIGITS - up) {
            return false;
        }
        self.dec = Some(Box::new(had.add(Dec::Num { neg: coef < 0, coef: coef.unsigned_abs() as u128, exp })));
        self.kind = DEC;
        self.n += n;
        true
    }
    /// Memory next to the value itself.
    pub fn held(&self) -> usize {
        self.dec.is_some() as usize * std::mem::size_of::<Dec>()
    }
    pub fn save(&self, o: &mut Vec<u8>) {
        o.extend_from_slice(&[self.kind, self.wide as u8]);
        pack::num(o, self.int as u64);
        pack::num(o, self.n);
        [self.all.sum, self.all.rest, self.all.plain].iter().for_each(|x| pack::float(o, *x));
        pack::bytes(o, self.dec.as_ref().map(|d| d.bytes()).as_ref().map_or(&[], |b| &b[..]));
    }
    pub fn load(r: &mut Unpack) -> Sum {
        let (kind, wide, int, n) = (r.byte(), r.byte() != 0, r.num() as i64, r.num());
        let all = Double { sum: r.float(), rest: r.float(), plain: r.float() };
        let dec = Some(r.bytes()).filter(|b| !b.is_empty()).map(|b| Box::new(Dec::read(b)));
        Sum { int, all, dec, n, kind, wide }
    }
    /// The sum of a part of the numbers, for `read` in another process.
    pub fn bytes(&self) -> Vec<u8> {
        let mut o = vec![];
        self.save(&mut o);
        o
    }
    /// None: these bytes are not from there.
    pub fn read(b: &[u8]) -> Option<Sum> {
        const SIZE: usize = 2 + 2 * 8 + 3 * 8 + 4;
        let fits = (b.len() == SIZE || b.len() == SIZE + 16) && matches!(b[0], I32 | I64 | DOUBLE | DEC) && rd32(&b[SIZE - 4..]) as usize == b.len() - SIZE;
        fits.then(|| Sum::load(&mut Unpack(b)))
    }
    /// Adds the sum of other numbers, with what was kept aside of it.
    pub fn add_sum(&mut self, o: &Sum) {
        if o.n == 0 {
            return;
        }
        let r = self.int.saturating_add(o.int);
        if !self.wide && !o.wide && r.unsigned_abs() <= TWO53 {
            self.int = r;
        } else {
            self.widen();
            let all = if o.wide { o.all } else { Double { sum: o.int as f64, rest: 0.0, plain: o.int as f64 } };
            let plain = self.all.plain + all.plain;
            self.all.add(all.sum);
            self.all.add(all.rest);
            self.all.plain = plain;
        }
        if let Some(d) = o.dec.as_deref() {
            self.dec = Some(Box::new(self.dec.as_deref().copied().unwrap_or(Dec::int(0)).add(*d)));
        }
        let wider = |k: u8| [I32, I64, DOUBLE, DEC].iter().position(|x| *x == k);
        if wider(o.kind) > wider(self.kind) {
            self.kind = o.kind;
        }
        // (what another server says of its part may be anything)
        self.n = self.n.saturating_add(o.n);
    }
    fn dec(&self) -> Dec {
        self.dec.as_deref().copied().unwrap_or(Dec::int(0)).add(if self.wide { self.all.dec() } else { Dec::int(self.int) })
    }
    fn whole(&self) -> Option<i64> {
        if self.wide { self.all.whole() } else { Some(self.int) }
    }
    pub fn f64(&self) -> f64 {
        match self.kind {
            DEC => self.dec().to_f64(),
            _ if self.wide => self.all.get() + 0.0, // never a negative zero
            _ => self.int as f64,
        }
    }
    pub fn total(&self) -> V<'static> {
        match (self.kind, self.whole()) {
            (DEC, _) => V::dec(self.dec()),
            (I32, Some(i)) => V::int(i),
            (I64, Some(i)) => V::i64(i),
            _ => V::f64(self.f64()),
        }
    }
    /// `whole`: a sum of whole numbers is rounded once more before the division, as one of MongoDB's two engines does.
    pub fn mean(&self, whole: bool) -> V<'static> {
        match (self.kind, self.whole()) {
            _ if self.n == 0 => V::null(),
            (DEC, _) => V::dec(self.dec().div(Dec::int(self.n as i64))),
            (I32 | I64, Some(i)) if whole => V::f64(i as f64 / self.n as f64),
            _ => V::f64(self.f64() / self.n as f64),
        }
    }
}

/// A sum of some whole numbers, whose order does not matter: however they are added up, no step is too large for a double.
#[derive(Default)]
pub struct Few {
    sum: i64,
    /// Of the numbers without their signs.
    size: u64,
    n: u64,
    long: bool,
}
impl Few {
    const MOST: u64 = TWO53 / 2;
    /// So many numbers whose sum is known.
    pub fn of(sum: i64, n: u64, long: bool) -> Few {
        Few { sum, size: sum.unsigned_abs(), n, long }
    }
    /// Adds a number, and passes over other values. False: it takes a `Sum`, which has to see all numbers one by one.
    #[inline]
    pub fn add(&mut self, e: &El) -> bool {
        let x = match e.t {
            I32 => rd32(e.v) as i32 as i64,
            I64 => rd64(e.v) as i64,
            _ => return !e.is_num(),
        };
        self.size = self.size.saturating_add(x.unsigned_abs());
        if self.size > Few::MOST {
            return false;
        }
        self.sum += x;
        self.n += 1;
        self.long |= e.t == I64;
        true
    }
}

/// A sum that numbers can also leave.
#[derive(Clone)]
pub struct Moving {
    sum: Sum,
    /// How many of the numbers are not finite: NaN, infinity and minus infinity.
    odd: [i64; 3],
    /// How many there are by type. $covariance adds and removes different values, so that these can be below zero.
    doubles: i64,
    decs: i64,
}
impl Moving {
    pub const ZERO: Moving = Moving { sum: Sum::ZERO, odd: [0; 3], doubles: 0, decs: 0 };
    /// Takes in a number, or takes it out again. False for any other value.
    pub fn change(&mut self, e: &El, add: bool) -> bool {
        if !e.is_num() {
            return false;
        }
        let count = |n: &mut i64| *n += if add { 1 } else { -1 };
        match e.t {
            DOUBLE => count(&mut self.doubles),
            DEC => count(&mut self.decs),
            _ => {}
        }
        let d = e.as_f64();
        let finite = if e.t == DEC { matches!(Dec::read(e.v), Dec::Num { .. }) } else { d.is_finite() };
        if !finite {
            count(&mut self.odd[if d.is_nan() { 0 } else { 1 + (d < 0.0) as usize }]);
        } else if add {
            self.sum.add(e);
        } else {
            if e.t == I64 && e.as_i64() == Some(i64::MIN) {
                self.sum.add(&V::i64(i64::MAX).el()); // its opposite takes two steps
                self.sum.add(&V::i64(1).el());
            } else {
                self.sum.add(&multiply(e, &V::i32(-1).el()).el());
            }
        }
        true
    }
    /// Is there a number that is not finite?
    pub fn odd(&self) -> bool {
        self.odd.iter().any(|n| *n > 0)
    }
    /// The sum, in the narrowest type its numbers allow.
    pub fn total(&self) -> V<'static> {
        let [nan, high, low] = self.odd;
        if self.odd() {
            let d = if nan > 0 || high > 0 && low > 0 {
                f64::NAN
            } else if high > 0 {
                f64::INFINITY
            } else {
                f64::NEG_INFINITY
            };
            return if self.decs != 0 { V::dec(Dec::from_f64(d)) } else { V::f64(d) };
        }
        let mut v = self.any();
        let d = v.el().as_f64();
        if self.decs == 0 && self.doubles == 0 && v.t == DOUBLE && self.sum.kind != DEC && (-9223372036854775808.0..9223372036854775808.0).contains(&d) {
            v = V::i64(d.round() as i64); // only whole numbers are left
        }
        if v.t == I64 { V::int(v.el().as_i64().unwrap_or(0)) } else { v }
    }
    /// The sum in the widest type there ever was, but not in decimals when they are gone.
    fn any(&self) -> V<'static> {
        if self.decs != 0 || self.sum.kind != DEC {
            return self.sum.total();
        }
        let d = self.sum.dec();
        let whole = if self.doubles == 0 { d.round(0, Round::Even).to_i64() } else { None };
        whole.map_or(V::f64(d.to_f64()), |x| V::i64(x.0))
    }
    pub fn mean(&self, n: u64) -> V<'static> {
        let v = self.total();
        match v.t {
            _ if n == 0 => V::null(),
            DEC => V::dec(v.el().as_dec().div(Dec::int(n as i64))),
            _ => V::f64(v.el().as_f64() / n as f64),
        }
    }
    #[cfg(test)]
    pub fn f64(&self) -> f64 {
        self.total().el().as_f64()
    }
}

/// Mean and squared distances from it, kept up number by number.
#[derive(Clone, Copy, Default)]
pub struct Spread {
    n: u64,
    mean: f64,
    sq: f64,
}
impl Spread {
    pub fn save(&self, o: &mut Vec<u8>) {
        pack::num(o, self.n);
        pack::float(o, self.mean);
        pack::float(o, self.sq);
    }
    pub fn load(r: &mut Unpack) -> Spread {
        Spread { n: r.num(), mean: r.float(), sq: r.float() }
    }
    pub fn add(&mut self, x: f64) {
        self.n += 1;
        let d = x - self.mean;
        if d != 0.0 {
            self.mean += d / self.n as f64;
            self.sq += d * (x - self.mean);
        }
    }
    pub fn deviation(&self, sample: bool) -> V<'static> {
        match self.n.saturating_sub(sample as u64) {
            0 => V::null(),
            n => V::f64((self.sq / n as f64).sqrt()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(l: &[V]) -> V<'static> {
        let mut s = Sum::ZERO;
        l.iter().for_each(|v| _ = s.add(&v.el()));
        s.total()
    }
    #[test]
    fn nothing_is_lost_in_a_sum() {
        assert_eq!(sum(&[V::f64(0.1), V::f64(0.2), V::f64(0.3)]).el().as_f64(), 0.6);
        assert_eq!(sum(&[V::f64(1e16), V::f64(1.0), V::f64(1.0), V::f64(-1e16)]).el().as_f64(), 2.0);
        let v = sum(&[V::i64(1 << 62), V::i32(1), V::i64(-(1 << 62))]);
        assert_eq!((v.t, v.el().as_i64()), (I64, Some(1)));
        assert_eq!(sum(&[V::i64(i64::MAX), V::i32(1)]).t, DOUBLE);
    }
    #[test]
    fn sums_of_parts_lose_nothing() {
        let dec = |s: &str| V::dec(Dec::parse(s).unwrap());
        let lists = [
            vec![V::f64(1e17), V::f64(1.0), V::f64(-1e17), V::f64(0.5)],
            vec![V::i64(1 << 62), V::i64(1 << 62), V::i64(-(1 << 62)), V::i64(-(1 << 62))],
            vec![V::i32(1), V::i64(2), V::str("x"), V::i32(4)],
            vec![V::i32(1), V::f64(f64::INFINITY), V::i32(3), V::f64(2.0)],
            vec![V::i32(7), V::f64(0.25), dec("0.1"), V::i64(i64::MAX)],
            vec![V::str("x"), V::null(), V::i32(5), V::i32(6)],
        ];
        for l in lists {
            let (mut whole, mut parts) = (Sum::ZERO, Sum::ZERO);
            l.iter().for_each(|v| _ = whole.add(&v.el()));
            for part in l.chunks(2) {
                let mut s = Sum::ZERO;
                part.iter().for_each(|v| _ = s.add(&v.el()));
                parts.add_sum(&Sum::read(&s.bytes()).unwrap());
            }
            let same = |a: V, b: V| assert_eq!((a.t, a.b.to_vec()), (b.t, b.b.to_vec()));
            same(whole.total(), parts.total());
            same(whole.mean(false), parts.mean(false));
        }
        assert!(Sum::read(&[]).is_none() && Sum::read(&[1; 46]).is_none());
    }
    #[test]
    fn decimals_add_up_the_same_in_parts() {
        let texts = ["0", "-0", "0E+5", "0E-7", "1.5", "1.50", "-1.500", "2E+3", "-7.25", "1E-9", "99999.99"];
        let starts = ["0", "12.345", "9999999999999999999999999999999999", "1E+30", "1E-40", "NaN", "Infinity"];
        for round in 0..2000usize {
            let l: Vec<Dec> = (0..round % 9 + 1).map(|i| Dec::parse(texts[(round * 13 + i * i * 7 + round / 11) % texts.len()]).unwrap()).collect();
            let mut one = Sum::ZERO;
            if round % 3 > 0 {
                one.add(&V::dec(Dec::parse(starts[round / 3 % starts.len()]).unwrap()).el());
            }
            let mut all = one.clone();
            l.iter().for_each(|d| _ = one.add(&V::dec(*d).el()));
            let parts = l.iter().map(|d| if let Dec::Num { neg, coef, exp } = *d { (if neg { -(coef as i64) } else { coef as i64 }, exp) } else { (0, 0) });
            let parts: Vec<(i64, i32)> = parts.collect();
            let exp = parts.iter().map(|p| p.1).min().unwrap();
            let sum = parts.iter().map(|p| p.0 * 10i64.pow((p.1 - exp) as u32)).sum();
            if all.join_decs(sum, exp, l.len() as u64) {
                assert_eq!((all.total().b, all.n), (one.total().b, one.n), "{l:?}");
            } else {
                assert!(round % 3 > 0, "{l:?}");
            }
        }
    }
    #[test]
    fn what_leaves_a_sum_leaves_no_trace() {
        let mut s = Moving::ZERO;
        for (v, add) in [(V::i32(4), true), (V::f64(f64::NAN), true), (V::f64(0.1), true), (V::f64(0.1), false)] {
            s.change(&v.el(), add);
        }
        assert!(s.total().el().as_f64().is_nan());
        s.change(&V::f64(f64::NAN).el(), false);
        assert_eq!((s.total().t, s.f64()), (I32, 4.0));
    }
}

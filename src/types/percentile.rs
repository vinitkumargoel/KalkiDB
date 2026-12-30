//! $median and $percentile. Up to a few thousand values they are values of the input; beyond that a t-digest, which holds
//! groups of neighbouring values, small at both ends and larger in the middle, gives an estimate.
//!
//! The digest has the sizes and the arithmetic of MongoDB's, so that the estimates are the same.

use crate::types::pack::{self, Unpack};

/// The middle of the scale: about twice as many groups are kept at most.
const HALF: f64 = 1000.0;
/// Values that wait before they are merged into the groups.
const WAIT: usize = 6000;

/// Position in sorted values that a fraction from 0 to 1 stands for.
pub fn rank(n: usize, p: f64) -> usize {
    match p {
        _ if p <= 0.0 => 0,
        _ if p >= 1.0 => n - 1,
        _ => ((p * n as f64).ceil() as usize).saturating_sub(1),
    }
}
/// The exact percentiles, each one of the values; None without any. NaN counts for nothing.
pub fn percentile(mut v: Vec<f64>, ps: &[f64]) -> Option<Vec<f64>> {
    v.retain(|x| !x.is_nan());
    crate::base::heap::sort(&mut v, &|a: &f64, b: &f64| a < b);
    (!v.is_empty()).then(|| ps.iter().map(|&p| v[rank(v.len(), p)]).collect())
}

/// Values next to each other: how many, and their mean.
#[derive(Clone, Copy)]
struct Near {
    n: f64,
    mean: f64,
}
#[derive(Clone)]
pub struct Digest {
    groups: Vec<Near>,
    waiting: Vec<f64>,
    n: usize,
    /// Infinite values are only counted.
    low: usize,
    high: usize,
    min: f64,
    max: f64,
}
/// Sorts numbers that are not NaN.
fn order(v: &mut [f64]) {
    // of two zeros either may come first, and the digits of what is made of them depend on it
    if v.iter().any(|x| x.to_bits() == (-0.0f64).to_bits()) {
        return crate::base::heap::sort(v, &|a: &f64, b: &f64| a < b);
    }
    v.sort_unstable_by(f64::total_cmp);
}
/// Where a group that begins after a share q of all values has to end.
fn limit(q: f64) -> f64 {
    let k = 1.0 + if q <= 0.5 { HALF * (2.0 * q).sqrt() } else { 2.0 * HALF - HALF * (2.0 * (1.0 - q)).sqrt() };
    let square = |x: f64| x / HALF * (x / HALF) / 2.0;
    match k {
        _ if k >= 2.0 * HALF => 1.0,
        _ if k <= HALF => square(k),
        _ => 1.0 - square(2.0 * HALF - k),
    }
}
impl Default for Digest {
    /// The extremes start as in MongoDB, which is why the 1.0 of a group without a number above zero is a tiny one.
    fn default() -> Digest {
        Digest { groups: vec![], waiting: vec![], n: 0, low: 0, high: 0, min: f64::MAX, max: f64::MIN_POSITIVE }
    }
}
impl Digest {
    /// Memory for its values, as `add` counts it.
    pub fn held(&self) -> usize {
        self.groups.len() * 16 + self.waiting.len() * 8
    }
    pub fn save(&self, o: &mut Vec<u8>) {
        [self.n, self.low, self.high, self.groups.len(), self.waiting.len()].iter().for_each(|n| pack::num(o, *n as u64));
        [self.min, self.max].iter().for_each(|x| pack::float(o, *x));
        self.groups.iter().for_each(|g| [g.n, g.mean].iter().for_each(|x| pack::float(o, *x)));
        self.waiting.iter().for_each(|x| pack::float(o, *x));
    }
    pub fn load(r: &mut Unpack) -> Digest {
        let [n, low, high, groups, waiting] = std::array::from_fn(|_| r.num() as usize);
        let (min, max) = (r.float(), r.float());
        let groups = (0..groups).map(|_| Near { n: r.float(), mean: r.float() }).collect();
        Digest { groups, waiting: (0..waiting).map(|_| r.float()).collect(), n, low, high, min, max }
    }
    /// Takes in a value. Gives how much more memory that holds.
    pub fn add(&mut self, x: f64) -> isize {
        match x {
            _ if x.is_nan() => return 0,
            f64::NEG_INFINITY => self.low += 1,
            f64::INFINITY => self.high += 1,
            _ => {
                self.waiting.push(x);
                if self.waiting.len() == WAIT {
                    let had = self.groups.len();
                    self.merge();
                    return (self.groups.len() as isize - had as isize) * 16 - 8 * (WAIT as isize - 1);
                }
                return 8;
            }
        }
        0
    }
    fn merge(&mut self) {
        order(&mut self.waiting);
        let (Some(&min), Some(&max)) = (self.waiting.first(), self.waiting.last()) else { return };
        // of two zeros the first stays
        self.min = if min < self.min { min } else { self.min };
        self.max = if max > self.max { max } else { self.max };
        self.n += self.waiting.len();
        let all = self.n as f64;
        let (mut old, mut new) = (std::mem::take(&mut self.groups).into_iter().peekable(), self.waiting.drain(..).peekable());
        let mut next = || match (old.peek(), new.peek()) {
            (Some(g), Some(x)) if *x >= g.mean => old.next(),
            (Some(_), None) => old.next(),
            _ => new.next().map(|x| Near { n: 1.0, mean: x }),
        };
        let Some(mut last) = next() else { return };
        let (mut before, mut end) = (0.0, all * limit(0.0));
        while let Some(x) = next() {
            if before + last.n + x.n <= end {
                last.n += x.n;
                last.mean += (x.mean - last.mean) * x.n / last.n;
            } else {
                before += last.n;
                end = all * limit(before / all);
                self.groups.push(std::mem::replace(&mut last, x));
            }
        }
        self.groups.push(last);
    }
    /// The value at a position among the finite ones: inside a group, a point between its mean and the next one's.
    fn at(&self, rank: usize) -> f64 {
        let between = |a: &Near, b: &Near, part: f64| a.mean + (b.mean - a.mean) * part;
        let mut before = 0;
        for (i, g) in self.groups.iter().enumerate() {
            if rank < before + g.n as usize {
                let (place, half) = ((rank - before + 1) as f64, g.n / 2.0);
                return match (self.groups.get(i.wrapping_sub(1)), self.groups.get(i + 1)) {
                    (Some(p), _) if place < half => {
                        let gap = (g.n + p.n) / 2.0;
                        between(p, g, (gap - (half - place)) / gap)
                    }
                    (_, Some(x)) if place - 1.0 > half => between(g, x, (place - half) / ((g.n + x.n) / 2.0)),
                    _ => g.mean,
                };
            }
            before += g.n as usize;
        }
        self.max
    }
    pub fn percentiles(&mut self, ps: &[f64]) -> Option<Vec<f64>> {
        self.merge();
        let n = self.n + self.low + self.high;
        let one = |p: f64| {
            let r = rank(n, p);
            match p {
                _ if p >= 1.0 => {
                    if self.high > 0 {
                        f64::INFINITY
                    } else {
                        self.max
                    }
                }
                _ if r < self.low => f64::NEG_INFINITY,
                _ if p <= 0.0 => self.min,
                _ if r >= n - self.high => f64::INFINITY,
                _ => self.at(r - self.low),
            }
        };
        (n > 0).then(|| ps.iter().map(|&p| one(p)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_percentile_is_one_of_the_numbers() {
        let v: Vec<f64> = (1..=10).rev().map(f64::from).collect();
        assert_eq!(percentile(v, &[0.0, 0.1, 0.5, 0.91, 1.0]), Some(vec![1.0, 1.0, 5.0, 10.0, 10.0]));
        assert_eq!(percentile(vec![], &[0.5]), None);
    }
    /// Zeros of both signs come in the order that MongoDB's sort gives them.
    #[test]
    fn numbers_come_in_the_same_order_either_way() {
        for round in 0..200 {
            let one = |i: usize| ((i * 7919 + round * 31) % 97) as f64 - 48.0;
            let mut v: Vec<f64> = (0..round * 7).map(|i| if one(i) == 0.0 && round % 2 == 0 { -0.0 } else { one(i) * 0.1 }).collect();
            let mut w = v.clone();
            order(&mut v);
            crate::base::heap::sort(&mut w, &|a: &f64, b: &f64| a < b);
            assert!(v.iter().zip(&w).all(|(a, b)| a.to_bits() == b.to_bits()));
        }
    }
    #[test]
    fn a_digest_is_near_the_exact_answer() {
        let mut d = Digest::default();
        (0..100_000).for_each(|i| _ = d.add((i * 7919 % 100_000) as f64));
        let got = d.percentiles(&[0.01, 0.5, 0.99]).unwrap_or_default();
        for (g, w) in got.iter().zip([1_000.0, 50_000.0, 99_000.0]) {
            assert!((g - w).abs() < 1_000.0, "{g} is far from {w}");
        }
        assert_eq!(got.len(), 3);
    }
}

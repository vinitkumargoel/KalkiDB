//! $asinh, $acosh and $atanh of doubles, to the nearest double.
//!
//! Each is a logarithm, taken here as the sum of two doubles with about 66 right digits. Only when these leave open which
//! double is nearest, about once in a thousand times, the much slower functions of quad_fn decide.
use crate::types::quad::{LN2, Quad};
use crate::types::quad_fn as slow;
use std::sync::LazyLock;

/// A number as a double and what is missing to it.
type Two = (f64, f64);

/// The logarithms of 3/4 to 3/2 in steps of 1/256, and of 2.
static LOGS: LazyLock<([Two; 193], Two)> = LazyLock::new(|| (std::array::from_fn(|i| if i == 64 { (0.0, 0.0) } else { two(Quad::from_f64(1.0 / middle(i)).ln().neg()) }), two(LN2)));

fn middle(i: usize) -> f64 {
    0.75 + i as f64 / 256.0
}
fn two(x: Quad) -> Two {
    let h = x.f64();
    (h, x.sub(Quad::from_f64(h)).f64())
}
fn add(a: f64, b: f64) -> Two {
    let s = a + b;
    let t = s - a;
    (s, (a - (s - t)) + (b - t))
}
fn mul(a: f64, b: f64) -> Two {
    let split = |x: f64| {
        let t = 134217729.0 * x;
        let h = t - (t - x);
        (h, x - h)
    };
    let (p, (ah, al), (bh, bl)) = (a * b, split(a), split(b));
    (p, ((ah * bh - p) + ah * bl + al * bh) + al * bl)
}
/// The logarithm of a number from 1.
fn ln((h, l): Two) -> Two {
    let (logs, ln2) = &*LOGS;
    // 2^k times a number from 3/4 to 3/2, and that is 1 + r times one of the table
    let mut k = (h.to_bits() >> 52) as i64 - 1023;
    if h.to_bits() >> 51 & 1 == 1 {
        k += 1;
    }
    let scale = f64::from_bits(((1023 - k) as u64) << 52);
    let (h, l) = (h * scale, l * scale);
    let i = ((h - 0.75) * 256.0 + 0.5) as usize;
    let c = 1.0 / middle(i);
    let (p, e) = mul(h, c);
    let (r, s) = add(p - 1.0, e + l * c);
    let (q, f) = mul(r, r);
    let rest = 1.0 / 3.0 + r * (-1.0 / 4.0 + r * (1.0 / 5.0 + r * (-1.0 / 6.0 + r * (1.0 / 7.0 + r * (-1.0 / 8.0 + r / 9.0)))));
    let (a, a1) = if k == 0 { logs[i] } else { mul(k as f64, ln2.0) };
    let (a, a2) = if k == 0 { (a, 0.0) } else { add(a, logs[i].0) };
    let more = if k == 0 { 0.0 } else { k as f64 * ln2.1 + logs[i].1 };
    let (a, a3) = add(a, r);
    let (a, a4) = add(a, -0.5 * q);
    add(a, a4 + a3 + a2 + (a1 + more + s - 0.5 * f - r * s + r * q * rest))
}
/// The double nearest to it, if that is certain.
fn nearest((h, l): Two) -> Option<f64> {
    let e = h * f64::from_bits((1023 - 64) << 52);
    (h + (l - e) == h + (l + e)).then_some(h + l)
}
/// The square root of x^2 + a, plus x. For numbers up to 1e100.
fn with_root(x: f64, a: f64) -> Two {
    let (p, e) = mul(x, x);
    let (h, l) = add(p, a);
    let (h, l) = add(h, l + e);
    let s = h.sqrt();
    let (q, f) = mul(s, s);
    let (s, t) = add(s, ((h - q) - f + l) / (2.0 * s));
    let (h, l) = add(s, x);
    add(h, l + t)
}
pub fn asinh(x: f64) -> f64 {
    let a = x.abs();
    let y = if a > 1e-9 && a < 1e100 { nearest(ln(with_root(a, 1.0))) } else { None };
    y.map_or_else(|| slow::asinh(x), |y| y.copysign(x))
}
/// For numbers from 1.
pub fn acosh(x: f64) -> f64 {
    let y = if x > 1.0 && x < 1e100 { nearest(ln(with_root(x, -1.0))) } else { None };
    y.unwrap_or_else(|| slow::acosh(x))
}
/// For numbers from -1 to 1.
pub fn atanh(x: f64) -> f64 {
    let a = x.abs();
    if !(a > 1e-9 && a < 1.0) {
        return slow::atanh(x);
    }
    // half the logarithm of (1 + x) / (1 - x)
    let ((n, n1), (d, d1)) = (add(1.0, a), add(1.0, -a));
    let q = n / d;
    let (p, e) = mul(q, d);
    let (h, l) = ln(add(q, ((n - p) - e + n1 - q * d1) / d));
    nearest((h / 2.0, l / 2.0)).map_or_else(|| slow::atanh(x), |y| y.copysign(x))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_near_as_the_slow_ones() {
        let (mut seed, mut open) = (7u64, 0);
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for i in 0..40_000 {
            // of all sizes: the small ones and those next to 1 are the hard ones
            let (u, size) = (next(), 2f64.powi(-(i % 30)));
            let (small, big) = (u * size, 1.0 + u * 2f64.powi(i % 60 - 30));
            for (fast, slow, x) in [(asinh as fn(f64) -> f64, slow::asinh as fn(f64) -> f64, small), (asinh, slow::asinh, -big), (acosh, slow::acosh, big), (atanh, slow::atanh, small), (atanh, slow::atanh, 1.0 - size * (1.0 - u))] {
                assert_eq!(fast(x), slow(x), "{x:?}");
            }
            open += (nearest(ln(with_root(small, 1.0))).is_none() && small > 1e-9) as i32;
        }
        assert!(open < 400, "{open} of 40000 not certain");
    }
}

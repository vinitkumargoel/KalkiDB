//! std::sort of the C++ library that MongoDB is built with. It doesn't keep the order of equal items, and which order they end
//! up in shows in what $push with $sort stores, so the steps here are the library's own.
use std::cmp::Ordering;

/// Up to this many items are left for the last pass.
const FEW: usize = 16;

pub fn sort<T: Copy>(v: &mut [T], cmp: impl Fn(&T, &T) -> Ordering) {
    let less = |a: &T, b: &T| cmp(a, b) == Ordering::Less;
    if v.len() > 1 {
        split(v, 2 * v.len().ilog2(), &less);
        insert(v, &less);
    }
}
/// Puts items in rough order: each part of up to FEW items holds the right ones.
fn split<T: Copy>(mut v: &mut [T], mut depth: u32, less: &impl Fn(&T, &T) -> bool) {
    while v.len() > FEW {
        if depth == 0 {
            return heap(v, less);
        }
        depth -= 1;
        let n = v.len();
        median(v, 1, n / 2, n - 1, less);
        let (mut i, mut j) = (1, n);
        // the bounds only matter for an order that contradicts itself
        let cut = loop {
            while i < n && less(&v[i], &v[0]) {
                i += 1;
            }
            j -= 1;
            while j > 0 && less(&v[0], &v[j]) {
                j -= 1;
            }
            if i >= j {
                break i;
            }
            v.swap(i, j);
            i += 1;
        };
        let (a, b) = v.split_at_mut(cut);
        split(b, depth, less);
        v = a;
    }
}
/// Swaps the middle one of three items to the front.
fn median<T>(v: &mut [T], a: usize, b: usize, c: usize, less: &impl Fn(&T, &T) -> bool) {
    let mid = if less(&v[a], &v[b]) {
        if less(&v[b], &v[c]) {
            b
        } else if less(&v[a], &v[c]) {
            c
        } else {
            a
        }
    } else if less(&v[a], &v[c]) {
        a
    } else if less(&v[b], &v[c]) {
        c
    } else {
        b
    };
    v.swap(0, mid);
}
fn insert<T: Copy>(v: &mut [T], less: &impl Fn(&T, &T) -> bool) {
    for i in 1..v.len() {
        let x = v[i];
        let mut j = i;
        if i < FEW && less(&x, &v[0]) {
            j = 0;
        } else {
            while j > 0 && less(&x, &v[j - 1]) {
                j -= 1;
            }
        }
        v.copy_within(j..i, j + 1);
        v[j] = x;
    }
}
/// For an order that splits badly.
fn heap<T: Copy>(v: &mut [T], less: &impl Fn(&T, &T) -> bool) {
    /// Moves a hole down to a leaf, then `x` up from there.
    fn sift<T: Copy>(v: &mut [T], top: usize, x: T, less: &impl Fn(&T, &T) -> bool) {
        let (n, mut hole) = (v.len(), top);
        let mut child = hole;
        while child < (n - 1) / 2 {
            child = 2 * (child + 1);
            if less(&v[child], &v[child - 1]) {
                child -= 1;
            }
            v[hole] = v[child];
            hole = child;
        }
        if n % 2 == 0 && child == (n - 2) / 2 {
            child = 2 * child + 1;
            v[hole] = v[child];
            hole = child;
        }
        while hole > top && less(&v[(hole - 1) / 2], &x) {
            v[hole] = v[(hole - 1) / 2];
            hole = (hole - 1) / 2;
        }
        v[hole] = x;
    }
    for i in (0..v.len() / 2).rev() {
        sift(v, i, v[i], less);
    }
    for i in (1..v.len()).rev() {
        let x = v[i];
        v[i] = v[0];
        sift(&mut v[..i], 0, x, less);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_every_shape_of_input() {
        for n in 0..200usize {
            for shape in 0..6 {
                let key = |i: usize| match shape {
                    0 => i,
                    1 => n - i,
                    2 => i % 3,
                    3 => 7,
                    4 => i * 7919 % 101,
                    _ => if i % 2 == 0 { i } else { n / 2 + i }, // the median is never in the middle
                };
                let mut v: Vec<(usize, usize)> = (0..n).map(|i| (key(i), i)).collect();
                let mut want = v.clone();
                sort(&mut v, |a, b| a.0.cmp(&b.0));
                assert!(v.windows(2).all(|w| w[0].0 <= w[1].0), "{shape} {n}");
                let mut h = want.clone();
                heap(&mut h, &|a, b| a.0 < b.0);
                assert!(h.windows(2).all(|w| w[0].0 <= w[1].0), "{shape} {n}");
                v.sort();
                want.sort();
                assert_eq!(v, want);
            }
        }
    }
}

//! Heaps and an unstable sort that leave equal items in the same order as those of the GNU C++ library, which MongoDB is
//! built with. Which of several equal documents $topN gives, and in what order, depends on it.

/// Is the first item smaller?
pub trait Less<T>: Fn(&T, &T) -> bool {}
impl<T, F: Fn(&T, &T) -> bool> Less<T> for F {}

/// Moves the item at `hole` up, not above `top`, past smaller ones.
fn up<T>(v: &mut [T], mut hole: usize, top: usize, less: &impl Less<T>) {
    while hole > top && less(&v[(hole - 1) / 2], &v[hole]) {
        v.swap(hole, (hole - 1) / 2);
        hole = (hole - 1) / 2;
    }
}
/// Moves the item at `hole` all the way down and then up to its place.
fn down<T>(v: &mut [T], mut hole: usize, less: &impl Less<T>) {
    let (top, n) = (hole, v.len());
    while 2 * hole + 2 < n {
        let right = 2 * hole + 2;
        let c = if less(&v[right], &v[right - 1]) { right - 1 } else { right };
        v.swap(hole, c);
        hole = c;
    }
    if 2 * hole + 2 == n {
        v.swap(hole, n - 1);
        hole = n - 1;
    }
    up(v, hole, top, less);
}
/// Adds an item to a heap whose largest is first.
pub fn push<T>(v: &mut Vec<T>, x: T, less: &impl Less<T>) {
    v.push(x);
    let last = v.len() - 1;
    up(v, last, 0, less);
}
/// Takes the first item out and puts x in. The heap must not be empty.
pub fn replace<T>(v: &mut Vec<T>, x: T, less: &impl Less<T>) -> T {
    pop(v, less);
    let last = v.len() - 1;
    let old = std::mem::replace(&mut v[last], x);
    up(v, last, 0, less);
    old
}
/// Moves the first item to the end, and the rest is a heap.
fn pop<T>(v: &mut [T], less: &impl Less<T>) {
    let last = v.len() - 1;
    v.swap(0, last);
    if last > 1 {
        down(&mut v[..last], 0, less);
    }
}
/// Makes a heap a sorted list.
pub fn unheap<T>(v: &mut [T], less: &impl Less<T>) {
    for n in (2..=v.len()).rev() {
        pop(&mut v[..n], less);
    }
}

/// Puts the n smallest items first, in order.
pub fn partial<T>(v: &mut [T], n: usize, less: &impl Less<T>) {
    for i in (0..n / 2).rev() {
        down(&mut v[..n], i, less);
    }
    for i in n..v.len() {
        if n > 0 && less(&v[i], &v[0]) {
            v.swap(0, i);
            down(&mut v[..n], 0, less);
        }
    }
    unheap(&mut v[..n], less);
}

/// Parts up to this long are left to an insertion sort.
const SMALL: usize = 16;
pub fn sort<T>(v: &mut [T], less: &impl Less<T>) {
    if v.len() < 2 {
        return;
    }
    split(v, 2 * v.len().ilog2(), less);
    for i in 1..v.len() {
        // in the first part, an item smaller than all before it goes straight to the front: the same place
        let mut j = i;
        while j > 0 && less(&v[j], &v[j - 1]) {
            v.swap(j, j - 1);
            j -= 1;
        }
    }
}
/// Quicksort down to small parts; a heap sort when it goes too deep.
fn split<T>(mut v: &mut [T], mut depth: u32, less: &impl Less<T>) {
    while v.len() > SMALL {
        if depth == 0 {
            for i in (0..=(v.len() - 2) / 2).rev() {
                down(v, i, less);
            }
            return unheap(v, less);
        }
        depth -= 1;
        let (a, b, c) = (1, v.len() / 2, v.len() - 1);
        let m = match less(&v[a], &v[b]) {
            true if less(&v[b], &v[c]) => b,
            true if less(&v[a], &v[c]) => c,
            true => a,
            false if less(&v[a], &v[c]) => a,
            false if less(&v[b], &v[c]) => c,
            false => b,
        };
        v.swap(0, m);
        let (mut i, mut j) = (1, v.len() - 1);
        loop {
            while less(&v[i], &v[0]) {
                i += 1;
            }
            while less(&v[0], &v[j]) {
                j -= 1;
            }
            if i >= j {
                break;
            }
            v.swap(i, j);
            (i, j) = (i + 1, j - 1);
        }
        let (left, right) = v.split_at_mut(i);
        split(right, depth, less);
        v = left;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sorts() {
        let less = |a: &(u32, u32), b: &(u32, u32)| a.0 < b.0;
        let mut x = 7u32;
        for n in 0..200 {
            let v: Vec<(u32, u32)> = (0..n)
                .map(|i| {
                    x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (x >> 16 & 31, i)
                })
                .collect();
            let (mut a, mut h) = (v.clone(), vec![]);
            sort(&mut a, &less);
            assert!(a.is_sorted_by_key(|x| x.0));
            v.into_iter().for_each(|x| push(&mut h, x, &less));
            unheap(&mut h, &less);
            assert!(h.is_sorted_by_key(|x| x.0));
        }
    }
    /// What MongoDB answers for {$topN: {n: 20, sortBy: {v: 1}, output: "$_id"}} over ten documents.
    #[test]
    fn ties() {
        let v = [1, 1, 1, 1, 0, 0, 0, 2, -1, 2];
        let (mut h, less) = (vec![], |a: &(i32, usize), b: &(i32, usize)| a.0 < b.0);
        v.into_iter().zip(0..).for_each(|x| push(&mut h, x, &less));
        sort(&mut h, &less);
        assert_eq!(h.iter().map(|x| x.1).collect::<Vec<_>>(), [8, 5, 6, 4, 2, 1, 0, 3, 7, 9]);
    }
}

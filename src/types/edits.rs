//! Changes to a document as bytes to put in the place of others, and what two documents differ in.
use crate::types::bson::{ARRAY, DOC, iter};

/// `new` goes in the place of the `out` bytes at `at`.
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    pub at: u32,
    pub out: u32,
    pub new: Vec<u8>,
}
impl Edit {
    /// By how much the document gets longer.
    pub fn grows(&self) -> i64 {
        self.new.len() as i64 - self.out as i64
    }
}
/// Makes the edits, which are in order and apart. What is behind them moves once.
pub fn apply(d: &mut Vec<u8>, edits: &[Edit]) {
    if edits.iter().all(|e| e.grows() == 0) {
        edits.iter().for_each(|e| d[e.at as usize..][..e.new.len()].copy_from_slice(&e.new));
        return;
    }
    let (was, by) = (d.len(), edits.iter().map(Edit::grows).sum::<i64>());
    // first what moves to the front, from the front on, then the rest from the back on
    let (mut end, mut shift) = (was, by);
    if by > 0 {
        d.resize((was as i64 + by) as usize, 0);
    }
    if edits.iter().scan(0, |s, e| { *s += e.grows(); Some(*s) }).all(|s| s >= 0) {
        for e in edits.iter().rev() {
            let from = (e.at + e.out) as usize;
            d.copy_within(from..end, (from as i64 + shift) as usize);
            shift -= e.grows();
            let at = (e.at as i64 + shift) as usize;
            d[at..at + e.new.len()].copy_from_slice(&e.new);
            end = e.at as usize;
        }
    } else {
        d.truncate(was);
        let mut o = Vec::with_capacity((was as i64 + by.max(0)) as usize + was / 16);
        let mut from = 0;
        for e in edits {
            o.extend_from_slice(&d[from..e.at as usize]);
            o.extend_from_slice(&e.new);
            from = (e.at + e.out) as usize;
        }
        o.extend_from_slice(&d[from..]);
        *d = o;
    }
    d.truncate((was as i64 + by) as usize);
}

/// More places than this are not worth listing.
const PLACES: usize = 64;

/// How many bytes both begin with.
fn alike(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let mut i = 0;
    while i + 4096 <= n && a[i..i + 4096] == b[i..i + 4096] {
        i += 4096;
    }
    while i + 32 <= n && a[i..i + 32] == b[i..i + 32] {
        i += 32;
    }
    while i < n && a[i] == b[i] {
        i += 1;
    }
    i
}
/// How many bytes both end with, `most` at the most.
fn alike_behind(a: &[u8], b: &[u8], most: usize) -> usize {
    let (x, y) = (a.len(), b.len());
    let mut i = 0;
    while i + 4096 <= most && a[x - i - 4096..x - i] == b[y - i - 4096..y - i] {
        i += 4096;
    }
    while i + 32 <= most && a[x - i - 32..x - i] == b[y - i - 32..y - i] {
        i += 32;
    }
    while i < most && a[x - i - 1] == b[y - i - 1] {
        i += 1;
    }
    i
}
/// What makes the new document of the old one. None: it is more than `most` bytes, or in too many places.
pub fn between(old: &[u8], new: &[u8], most: usize) -> Option<Vec<Edit>> {
    let mut o = vec![];
    let mut left = most;
    differ(old, new, 0, &mut o, &mut left)?;
    Some(o)
}
/// Notes an edit, if there is room for it.
fn note(o: &mut Vec<Edit>, left: &mut usize, at: usize, out: usize, new: &[u8]) -> Option<()> {
    *left = left.checked_sub(new.len() + 12)?;
    o.push(Edit { at: at as u32, out: out as u32, new: new.to_vec() });
    (o.len() <= PLACES).then_some(())
}
/// The same for two documents or arrays, of which the old one begins at `at` in the whole.
fn differ(old: &[u8], new: &[u8], at: usize, o: &mut Vec<Edit>, left: &mut usize) -> Option<()> {
    if old[..4] != new[..4] {
        note(o, left, at, 4, &new[..4])?;
    }
    // where a value ends
    let end = |d: &[u8], v: &[u8]| v.as_ptr() as usize + v.len() - d.as_ptr() as usize;
    // one edit from here on, up to what both end with
    let rest = |o: &mut Vec<Edit>, left: &mut usize, i: usize, k: usize| {
        let (x, y) = (&old[i..], &new[k..]);
        let n = alike_behind(x, y, x.len().min(y.len()));
        note(o, left, at + i, x.len() - n, &y[..y.len() - n])
    };
    let (mut i, mut k) = (4, 4); // up to here both are done with, at the beginning of an element
    let (mut a, mut b) = (iter(old), iter(new));
    loop {
        let same = alike(&old[i..], &new[k..]);
        if same == old.len() - i && same == new.len() - k {
            return Some(());
        }
        // goes on to the element with the first difference
        let (e, f) = loop {
            let (Some(e), Some(f)) = (a.next(), b.next()) else { return rest(o, left, i + same, k + same) };
            if end(old, e.v) > i + same {
                break (e, f);
            }
        };
        if e.key != f.key {
            return rest(o, left, i + same, k + same);
        }
        let (oe, ne) = (end(old, e.v), end(new, f.v));
        if e.t == f.t && matches!(e.t, DOC | ARRAY) {
            differ(e.v, f.v, at + oe - e.v.len(), o, left)?;
        } else {
            // of a long text only what is new in it
            let (x, y) = (&old[i + same..oe], &new[k + same..ne]);
            let n = alike_behind(x, y, x.len().min(y.len()));
            note(o, left, at + i + same, x.len() - n, &y[..y.len() - n])?;
        }
        (i, k) = (oe, ne);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::bson::Write;

    /// Documents that differ here and there: the edits make one of the other, and edits upon edits do, too.
    #[test]
    fn edits_make_the_new_document() {
        let mut seed = 7u64;
        let mut r = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        fn doc(r: &mut dyn FnMut(u64) -> u64, deep: u64, o: &mut Vec<u8>) {
            let all = o.begin();
            for i in 0..r(9) {
                if r(8) == 0 {
                    continue;
                }
                let key = format!("k{i}");
                match r(6) {
                    0 if deep > 0 => {
                        o.raw(if r(2) == 0 { DOC } else { ARRAY }, key.as_bytes(), &[]);
                        doc(r, deep - 1, o);
                    }
                    1 | 2 => o.str(&key, &"ab".repeat(r(40) as usize)),
                    _ => o.i32(&key, r(3) as i32),
                }
            }
            o.end(all);
        }
        let mut found = 0;
        for _ in 0..20_000 {
            let (mut a, mut b) = (vec![], vec![]);
            doc(&mut r, 3, &mut a);
            doc(&mut r, 3, &mut b);
            let Some(e) = between(&a, &b, 100_000) else { continue };
            found += 1;
            assert!(e.windows(2).all(|w| w[0].at + w[0].out <= w[1].at), "{e:?}");
            let mut c = a.clone();
            apply(&mut c, &e);
            assert!(c == b, "{a:?}\n{b:?}\n{c:?}\n{e:?}");
        }
        assert!(found > 19_000);
        let (mut a, mut b) = (vec![], vec![]);
        for (d, n) in [(&mut a, 99), (&mut b, 100)] {
            let all = d.begin();
            d.str("text", &"x".repeat(50_000));
            d.raw(ARRAY, b"l", &[]);
            let l = d.begin();
            (0..n).for_each(|i| d.i32(&i.to_string(), i));
            d.end(l);
            d.i32("end", 1);
            d.end(all);
        }
        let e = between(&a, &b, 1000).unwrap();
        assert!(e.len() == 3 && e.iter().map(|e| e.new.len()).sum::<usize>() < 20, "{e:?}");
    }
}

//! Makes what is saved of indexes (saved.rs) small. A piece is a few dozen kilobytes as they lie in memory, and is read alone. What
//! compresses is not the bytes in their order but the same byte of all entries: so entries are taken apart, and where they are numbers
//! in order only the steps between them are kept. Whoever packs a piece unpacks it once and compares, so a piece of another shape
//! than this expects costs space and nothing else.
use crate::types::bson::rd32;
use crate::storage::squeeze::{restore, squeeze};

/// What a piece holds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// Nodes of an index one after the other: u8 is it a leaf, u32 the one before, u32 the next, u32 length of the prefix, u32 number
    /// of entries, the prefix, for each entry the u16 where it ends, and the entries, which end in four bytes of a big-endian number.
    Nodes,
    /// `skip` bytes, and then blocks of so many bytes, each with numbers of so many bytes (little-endian) in ascending order, and zeros or anything behind them.
    /// 0: the width of each block is found out.
    Sorted { skip: usize, block: usize, width: usize },
    /// Chunks of places in the log: u64 what they count from, u32 length, u8 width, u16, and as many bytes: little-endian numbers of this
    /// width, 0 for none and else 1 more than how far it is, and 8 zeros.
    Places,
    /// Anything.
    Other,
}
const RAW: u8 = 0;
const WHOLE: u8 = 1;
const APART: u8 = 2;

fn var(o: &mut Vec<u8>, mut v: u64) {
    while v >= 128 {
        o.push(v as u8 | 128);
        v >>= 7;
    }
    o.push(v as u8);
}
struct In<'a, T = u8>(&'a [T]);
impl<'a, T> In<'a, T> {
    #[inline(always)]
    fn take(&mut self, n: usize) -> Option<&'a [T]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
}
impl<'a> In<'a> {
    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn var(&mut self) -> Option<u64> {
        let mut v = 0;
        for i in 0..10 {
            let b = self.byte()?;
            v |= ((b & 127) as u64) << (7 * i);
            if b < 128 {
                return Some(v);
            }
        }
        None
    }
    fn size(&mut self) -> Option<usize> {
        self.var().map(|n| n as usize).filter(|n| *n <= MOST)
    }
    /// What put() has written.
    fn stream(&mut self) -> Option<Vec<u8>> {
        let (n, z) = (self.size()?, self.size()?);
        if z == 0 {
            return self.take(n).map(<[u8]>::to_vec);
        }
        let mut o = vec![];
        restore(None, self.take(z)?, n, &mut o).then_some(o)
    }
}
/// No piece is larger, nor anything in it.
const MOST: usize = 64 << 20;
/// Bytes that are hard to press are left as they are: they are read faster then.
fn put(o: &mut Vec<u8>, b: &[u8]) {
    let mut z = vec![];
    if b.len() > 16 {
        squeeze(None, b, &mut z);
    }
    let better = !z.is_empty() && z.len() < b.len() / 32 * 31;
    var(o, b.len() as u64);
    var(o, if better { z.len() as u64 } else { 0 });
    o.extend_from_slice(if better { &z } else { b });
}
/// Numbers, byte by byte: the lowest of all of them first.
fn put_nums(o: &mut Vec<u8>, v: &[u64]) {
    let width = (64 - v.iter().fold(0, |a, b| a | b).leading_zeros()).div_ceil(8);
    var(o, v.len() as u64);
    o.push(width as u8);
    for k in 0..width {
        let plane: Vec<u8> = v.iter().map(|x| (x >> (8 * k)) as u8).collect();
        put(o, &plane);
    }
}
fn nums(d: &mut In) -> Option<Vec<u64>> {
    let (n, width) = (d.size()?, d.byte()?);
    let mut v = vec![0u64; if width > 8 { return None } else { n }];
    for k in 0..width {
        let p = d.stream().filter(|p| p.len() == n)?;
        v.iter_mut().zip(&p).for_each(|(x, b)| *x |= (*b as u64) << (8 * k));
    }
    Some(v)
}
fn zig(v: u64) -> u64 {
    (v << 1) ^ ((v as i64 >> 63) as u64)
}
fn zag(v: u64) -> u64 {
    (v >> 1) ^ (v & 1).wrapping_neg()
}
/// Little- and big-endian numbers of up to 8 bytes.
#[inline(always)]
fn le(b: &[u8]) -> u64 {
    let mut w = [0; 8];
    w[..b.len()].copy_from_slice(b);
    u64::from_le_bytes(w)
}
#[inline(always)]
fn be(b: &[u8]) -> u64 {
    let mut w = [0; 8];
    w[8 - b.len()..].copy_from_slice(b);
    u64::from_be_bytes(w)
}

// ---- nodes ----

/// Entries that all have the same length lie in a table. What repeats in it is found column by column.
#[derive(Default)]
struct Table {
    /// Length of an entry.
    width: usize,
    cells: Vec<u8>,
}
impl Table {
    fn put(&self, o: &mut Vec<u8>) {
        let (w, n) = (self.width, self.cells.len() / self.width);
        let mut plain = vec![0];
        for k in 0..w {
            let column: Vec<u8> = self.cells.iter().skip(k).step_by(w).copied().collect();
            put(&mut plain, &column);
        }
        // the record id, and the up to 8 bytes before it, as numbers
        let (key, high) = (w - 4, (w - 4).saturating_sub(8));
        let mut steps = vec![1];
        for k in 0..high {
            let column: Vec<u8> = self.cells.iter().skip(k).step_by(w).copied().collect();
            put(&mut steps, &column);
        }
        let (mut a, mut b) = (Vec::with_capacity(n), Vec::with_capacity(n));
        let mut before = (0u64, 0u64);
        for e in self.cells.chunks_exact(w) {
            let (x, y) = (be(&e[high..key]), be(&e[key..]));
            a.push(zig(x.wrapping_sub(before.0)));
            b.push(zig(y.wrapping_sub(before.1)));
            before = (x, y);
        }
        put_nums(&mut steps, &a);
        put_nums(&mut steps, &b);
        o.extend_from_slice(if steps.len() < plain.len() { &steps } else { &plain });
    }
    fn get(d: &mut In, w: usize, n: usize) -> Option<Vec<u8>> {
        if w < 4 || w.checked_mul(n)? > MOST {
            return None;
        }
        let steps = d.byte()? != 0;
        let mut cells = vec![0; w * n];
        let (key, high) = (w - 4, (w - 4).saturating_sub(8));
        for k in 0..if steps { high } else { w } {
            let c = d.stream().filter(|c| c.len() == n)?;
            cells.iter_mut().skip(k).step_by(w).zip(&c).for_each(|(x, b)| *x = *b);
        }
        if steps {
            let (a, b) = (nums(d)?, nums(d)?);
            if a.len() != n || b.len() != n {
                return None;
            }
            let mut at = (0u64, 0u64);
            for ((e, a), b) in cells.chunks_exact_mut(w).zip(&a).zip(&b) {
                at = (at.0.wrapping_add(zag(*a)), at.1.wrapping_add(zag(*b)));
                e[high..key].copy_from_slice(&at.0.to_be_bytes()[8 - (key - high)..]);
                e[key..].copy_from_slice(&at.1.to_be_bytes()[4..]);
            }
        }
        Some(cells)
    }
}
fn nodes(b: &[u8]) -> Option<Vec<u8>> {
    let mut d = In(b);
    // the links are numbers near those of the node before
    let (mut heads, mut links, mut prefixes) = (vec![], vec![], vec![]);
    let mut before = [0u64; 2];
    let mut tables: Vec<Table> = vec![];
    // entries of any length: how much is as in the one before, how much more there is, and that
    let (mut same, mut more, mut rest, mut ids) = (vec![], vec![], vec![], vec![]);
    let mut n = 0;
    while !d.0.is_empty() {
        n += 1;
        let h = d.take(17)?;
        let (prefix, count) = (rd32(&h[9..]) as usize, rd32(&h[13..]) as usize);
        for (k, b) in before.iter_mut().enumerate() {
            let x = rd32(&h[1 + 4 * k..]) as u64;
            links.push(zig(x.wrapping_sub(*b)));
            *b = x;
        }
        prefixes.extend_from_slice(d.take(prefix)?);
        let ends = d.take(count.checked_mul(2)?)?;
        let end = |i: usize| le(&ends[2 * i..2 * i + 2]) as usize;
        let data = d.take(if count > 0 { end(count - 1) } else { 0 })?;
        let width = if count > 0 { end(0) } else { 0 };
        let even = width >= 4 && (0..count).all(|i| end(i) == (i + 1) * width);
        [h[0] as u64, prefix as u64, count as u64, if even { width as u64 } else { 0 }].into_iter().for_each(|x| var(&mut heads, x));
        if even {
            match tables.iter_mut().find(|t| t.width == width) {
                Some(t) => t.cells.extend_from_slice(data),
                None => tables.push(Table { width, cells: data.to_vec() }),
            }
            continue;
        }
        let (mut from, mut last) = (0, &[][..]);
        for i in 0..count {
            let e = data.get(from..end(i))?;
            from = end(i);
            let (k, id) = e.split_at_checked(e.len().checked_sub(4)?)?;
            let s = k.iter().zip(last).take_while(|(a, b)| a == b).count();
            same.push(s as u64);
            more.push((k.len() - s) as u64);
            rest.extend_from_slice(&k[s..]);
            ids.push(be(id));
            last = k;
        }
    }
    let mut o = vec![];
    var(&mut o, n);
    put(&mut o, &heads);
    put_nums(&mut o, &links);
    put(&mut o, &prefixes);
    var(&mut o, tables.len() as u64);
    for t in &tables {
        var(&mut o, t.width as u64);
        var(&mut o, (t.cells.len() / t.width) as u64);
        t.put(&mut o);
    }
    put_nums(&mut o, &same);
    put_nums(&mut o, &more);
    put(&mut o, &rest);
    put_nums(&mut o, &ids);
    Some(o)
}
fn nodes_back(d: &mut In, o: &mut Vec<u8>) -> Option<()> {
    let n = d.size()?;
    let (heads, links, prefixes) = (d.stream()?, nums(d)?, d.stream()?);
    let mut tables = vec![];
    for _ in 0..d.size()? {
        let (w, n) = (d.size()?, d.size()?);
        tables.push((w, Table::get(d, w, n)?, 0usize));
    }
    let (same, more, rest, ids) = (nums(d)?, nums(d)?, d.stream()?, nums(d)?);
    let (mut heads, mut prefixes, mut rest) = (In(&heads), In(&prefixes), In(&rest));
    let mut odd = same.iter().zip(&more).zip(&ids);
    let mut before = [0u64; 2];
    for i in 0..n {
        let [leaf, prefix, count, width] = [heads.var()?, heads.var()?, heads.var()?, heads.var()?].map(|x| x as usize);
        o.push(leaf as u8);
        for (k, b) in before.iter_mut().enumerate() {
            *b = b.wrapping_add(zag(*links.get(2 * i + k)?));
            o.extend_from_slice(&(*b as u32).to_le_bytes());
        }
        o.extend_from_slice(&(prefix as u32).to_le_bytes());
        o.extend_from_slice(&(count as u32).to_le_bytes());
        o.extend_from_slice(prefixes.take(prefix)?);
        let ends = o.len();
        if width > 0 {
            (1..=count).for_each(|i| o.extend_from_slice(&((i * width) as u16).to_le_bytes()));
            let t = tables.iter_mut().find(|t| t.0 == width)?;
            o.extend_from_slice(t.1.get(t.2..t.2.checked_add(width.checked_mul(count)?)?)?);
            t.2 += width * count;
            continue;
        }
        o.resize(ends + 2 * count, 0);
        let (start, mut last) = (o.len(), o.len());
        for i in 0..count {
            let ((s, m), id) = odd.next()?;
            let (s, at) = (*s as usize, o.len());
            if last.checked_add(s)? > at {
                return None;
            }
            o.extend_from_within(last..last + s);
            o.extend_from_slice(rest.take(*m as usize)?);
            o.extend_from_slice(&(*id as u32).to_be_bytes());
            last = at;
            let end = (o.len() - start) as u16;
            o[ends + 2 * i..ends + 2 * i + 2].copy_from_slice(&end.to_le_bytes());
        }
    }
    Some(())
}

// ---- numbers ----

/// How many numbers at the start of a block are in order. (equal ones may be the zeros behind the last)
fn in_order(b: &[u8], w: usize) -> usize {
    let mut last = None;
    b.chunks_exact(w).map(le).take_while(|x| last.replace(*x).is_none_or(|l| l < *x)).count()
}
fn sorted(b: &[u8], block: usize, width: usize) -> Vec<u8> {
    let (mut heads, mut firsts, mut steps, mut rest) = (vec![], vec![], vec![], vec![]);
    for b in b.chunks(block) {
        let ws = if width == 0 { 3..=8 } else { width..=width };
        // the width at which the most bytes are in order
        let (w, n) = ws.map(|w| (w, in_order(b, w))).max_by_key(|(w, n)| w * n).unwrap();
        heads.push(w as u8);
        var(&mut heads, n as u64);
        let mut last = None;
        for x in b[..w * n].chunks_exact(w).map(le) {
            match last {
                None => firsts.push(x),
                Some(l) => steps.push(x - l),
            }
            last = Some(x);
        }
        rest.extend_from_slice(&b[w * n..]);
    }
    let mut o = vec![];
    var(&mut o, b.len() as u64);
    var(&mut o, block as u64);
    put(&mut o, &heads);
    put_nums(&mut o, &firsts);
    put_nums(&mut o, &steps);
    put(&mut o, &rest);
    o
}
fn sorted_back(d: &mut In, o: &mut Vec<u8>) -> Option<()> {
    let (len, block) = (d.size()?, d.size()?);
    let (heads, firsts, steps, rest) = (d.stream()?, nums(d)?, nums(d)?, d.stream()?);
    let (mut heads, mut firsts, mut steps, mut rest) = (In(&heads), firsts.iter(), steps.iter(), In(&rest));
    let mut left = len;
    while left > 0 {
        let size = left.min(block);
        let (w, n) = (heads.byte()? as usize, heads.size()?);
        if w > 8 || n * w > size || size == 0 {
            return None;
        }
        let mut x = 0u64;
        for i in 0..n {
            x = if i == 0 { *firsts.next()? } else { x.wrapping_add(*steps.next()?) };
            o.extend_from_slice(&x.to_le_bytes()[..w]);
        }
        o.extend_from_slice(rest.take(size - n * w)?);
        left -= size;
    }
    Some(())
}
fn places(b: &[u8]) -> Option<Vec<u8>> {
    let mut d = In(b);
    let (mut heads, mut bases, mut steps) = (vec![], vec![], vec![]);
    let (mut n, mut last) = (0, 0u64);
    while !d.0.is_empty() {
        n += 1;
        let base = le(d.take(8)?);
        let (len, h) = (rd32(d.take(4)?) as usize, d.take(3)?);
        bases.push(base);
        heads.extend_from_slice(h);
        let (at, w) = (d.take(len)?, h[0] as usize);
        if len == 0 && w == 0 {
            var(&mut heads, 0);
            continue;
        }
        let (at, pad) = at.split_at_checked(len.checked_sub(8)?)?;
        if !(1..=8).contains(&w) || at.len() % w != 0 || pad != [0; 8] {
            return None;
        }
        var(&mut heads, (at.len() / w) as u64 + 1);
        for x in at.chunks_exact(w).map(le) {
            steps.push(if x == 0 { 0 } else { zig((base.wrapping_add(x)).wrapping_sub(std::mem::replace(&mut last, base.wrapping_add(x)))) + 1 });
        }
    }
    let mut o = vec![];
    var(&mut o, n);
    put(&mut o, &heads);
    put_nums(&mut o, &bases);
    put_nums(&mut o, &steps);
    Some(o)
}
fn places_back(d: &mut In, o: &mut Vec<u8>) -> Option<()> {
    let n = d.size()?;
    let (heads, bases, steps) = (d.stream()?, nums(d)?, nums(d)?);
    let (mut heads, mut steps, mut last) = (In(&heads), In(&steps), 0u64);
    for i in 0..n {
        let base = *bases.get(i)?;
        let h = heads.take(3)?;
        let (w, room) = (h[0] as usize, heads.size()?);
        let len = if room == 0 { 0 } else { (room - 1) * w + 8 };
        o.extend_from_slice(&base.to_le_bytes());
        o.extend_from_slice(&(len as u32).to_le_bytes());
        o.extend_from_slice(h);
        if room == 0 {
            continue;
        }
        if w > 8 {
            return None;
        }
        for s in steps.take(room - 1)? {
            let mut x = 0;
            if *s != 0 {
                last = last.wrapping_add(zag(s - 1));
                x = last.wrapping_sub(base);
            }
            o.extend_from_slice(&x.to_le_bytes()[..w]);
        }
        o.extend_from_slice(&[0; 8]);
    }
    Some(())
}

// ---- both ways ----

/// Appends a piece in a smaller form, or as it is.
pub fn pack(kind: Kind, b: &[u8], out: &mut Vec<u8>) {
    let apart = match kind {
        Kind::Nodes => nodes(b),
        Kind::Sorted { skip, block, width } => (block > 0 && width <= 8 && b.len() >= skip).then(|| {
            let mut o = vec![];
            put(&mut o, &b[..skip]);
            o.extend(sorted(&b[skip..], block, width));
            o
        }),
        Kind::Places => places(b),
        Kind::Other => None,
    };
    let at = out.len();
    if let Some(z) = apart.filter(|z| z.len() < b.len()) {
        out.push(APART);
        out.push(match kind {
            Kind::Nodes => 0,
            Kind::Sorted { .. } => 1,
            _ => 2,
        });
        out.extend_from_slice(&z);
        let mut back = Vec::with_capacity(b.len());
        if unpack(&out[at..], &mut back).is_some() && back == b {
            return;
        }
        out.truncate(at);
    }
    let mut z = vec![];
    squeeze(None, b, &mut z);
    if z.len() + 5 < b.len() {
        out.push(WHOLE);
        var(out, b.len() as u64);
        out.extend_from_slice(&z);
    } else {
        out.push(RAW);
        out.extend_from_slice(b);
    }
}
/// Appends what pack() was given. None: this is not what pack() made.
pub fn unpack(z: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let mut d = In(z);
    match d.byte()? {
        RAW => out.extend_from_slice(d.0),
        WHOLE => {
            let n = d.size()?;
            return restore(None, d.0, n, out).then_some(());
        }
        APART => {
            return match d.byte()? {
                0 => nodes_back(&mut d, out),
                1 => {
                    out.extend_from_slice(&d.stream()?);
                    sorted_back(&mut d, out)
                }
                2 => places_back(&mut d, out),
                _ => None,
            };
        }
        _ => return None,
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Rnd(u64);
    impl Rnd {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }
    }
    fn node(o: &mut Vec<u8>, leaf: bool, links: [u32; 2], prefix: &[u8], keys: &[Vec<u8>]) {
        o.push(leaf as u8);
        links.iter().for_each(|l| o.extend_from_slice(&l.to_le_bytes()));
        o.extend_from_slice(&(prefix.len() as u32).to_le_bytes());
        o.extend_from_slice(&(keys.len() as u32).to_le_bytes());
        o.extend_from_slice(prefix);
        let mut end = 0;
        for k in keys {
            end += k.len() as u16;
            o.extend_from_slice(&end.to_le_bytes());
        }
        keys.iter().for_each(|k| o.extend_from_slice(k));
    }
    fn back(kind: Kind, b: &[u8]) -> usize {
        let (mut z, mut o) = (b"z".to_vec(), b"o".to_vec());
        pack(kind, b, &mut z);
        assert!(unpack(&z[1..], &mut o).is_some() && o[1..] == *b, "{kind:?}");
        z.len() - 1
    }
    /// Keys as an index on a group and a date has them, and strings of all lengths.
    #[test]
    fn pieces_come_back() {
        let mut r = Rnd(1);
        let (mut even, mut odd) = (vec![], vec![]);
        for i in 0..16u32 {
            let mut at = 1_700_000_000_000 + (i as u64 * 200_000);
            let keys: Vec<Vec<u8>> = (0..200)
                .map(|_| {
                    let step = r.next(2000) as u64;
                    at += step;
                    [&at.to_be_bytes()[..], &((at - 1_700_000_000_000) as u32).to_be_bytes()].concat()
                })
                .collect();
            node(&mut even, true, [i.wrapping_sub(1), i + 1], b"group", &keys);
            let mut keys: Vec<Vec<u8>> = (0..r.next(200)).map(|_| [&b"abcdefghijklmnop"[..r.next(16)], &r.next(1 << 20).to_be_bytes()[4..]].concat()).collect();
            keys.sort();
            node(&mut odd, i % 5 > 0, [i.wrapping_sub(1), u32::MAX], &b"prefix"[..r.next(6)], &keys);
        }
        assert!(back(Kind::Nodes, &even) < even.len() / 4);
        assert!(back(Kind::Nodes, &odd) < odd.len() / 2);
        let mut slab = vec![];
        for _ in 0..256 {
            let (n, mut x) = (if r.next(9) == 0 { r.next(52) } else { 51 }, 0u64);
            let mut b = vec![];
            for _ in 0..n {
                x += 1 + r.next(1 << 31) as u64;
                b.extend_from_slice(&x.to_le_bytes()[..5]);
            }
            b.resize(256, 0);
            slab.extend(b);
        }
        assert!(back(Kind::Sorted { skip: 0, block: 256, width: 0 }, &slab) < slab.len() / 10 * 9);
        let mut chunks = vec![];
        for c in 0..32u64 {
            let (w, n) = (3 + (c as usize) % 2, [0, 96, 256][(c as usize).min(2)]);
            chunks.extend_from_slice(&((c * 256 * 40) >> 20 << 20).to_le_bytes());
            chunks.extend_from_slice(&(if n == 0 { 0 } else { n * w + 8 } as u32).to_le_bytes());
            chunks.extend_from_slice(&[if n == 0 { 0 } else { w as u8 }, n as u8, (n >> 8) as u8]);
            (0..n as u64).for_each(|i| chunks.extend_from_slice(&if i % 50 == 7 { 0 } else { ((c * 256 + i) * 40 & 0xF_FFFF) + 1 }.to_le_bytes()[..w]));
            chunks.extend_from_slice(if n == 0 { &[] } else { &[0; 8] });
        }
        assert!(back(Kind::Places, &chunks) < 1500);
        // and what is something else
        for n in [0, 1, 7, 300, 70_000] {
            let b: Vec<u8> = (0..n).map(|_| r.next(256) as u8).collect();
            for k in [Kind::Nodes, Kind::Sorted { skip: 0, block: 256, width: 0 }, Kind::Sorted { skip: 9, block: 100, width: 6 }, Kind::Places, Kind::Other] {
                assert!(back(k, &b) <= n + 1);
            }
        }
    }
    /// A checksum tells of damage before. Still it must not panic.
    #[test]
    fn damage_does_no_harm() {
        let mut r = Rnd(9);
        let mut b = vec![];
        for i in 0..8u32 {
            let keys: Vec<Vec<u8>> = (0..50u32).map(|k| [&b"key"[..(k * i) as usize % 3], &k.to_be_bytes(), &k.to_be_bytes()].concat()).collect();
            node(&mut b, true, [i, i], b"p", &keys);
        }
        for kind in [Kind::Nodes, Kind::Sorted { skip: 0, block: 256, width: 0 }, Kind::Places] {
            let mut z = vec![];
            pack(kind, &b, &mut z);
            for _ in 0..3000 {
                let mut z = z.clone();
                for _ in 0..=r.next(3) {
                    let at = r.next(z.len());
                    z[at] = r.next(256) as u8;
                }
                z.truncate(if r.next(5) == 0 { r.next(z.len()) } else { z.len() });
                _ = unpack(&z, &mut vec![]);
            }
        }
    }
}

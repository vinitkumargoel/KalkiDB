//! The values of a field next to each other, and how shred.rs writes them down since version 0.1.71. A block has some dozens of such streams, most of
//! them short, so zstd by itself learns little about any of them. What they have in common is taken out first:
//!
//! - Numbers are kept as how far they are from the least of them, or as the steps between them, with as many bits as the largest needs. Where
//!   some are much more frequent than others, they go to zstd byte by byte instead.
//! - Texts that come again and again are kept once, and then a number for each.
//! - Texts of the same shape, such as UUIDs, telephone numbers and dates, are kept as that shape and the digits in it.
//! - Numbers in texts ("Main Street 12") are kept as numbers, and the texts without them.
//!
//! Short streams of a kind share one frame, because each frame costs some bytes and tables of its own.
use crate::storage::squeeze::{Dict, Writer, restore, squeeze};
use crate::types::bson::{hash_bytes, rd64};

pub fn zig(v: u64) -> u64 {
    (v << 1) ^ ((v as i64 >> 63) as u64)
}
pub fn zag(v: u64) -> u64 {
    (v >> 1) ^ (v & 1).wrapping_neg()
}
pub fn var(o: &mut Vec<u8>, mut v: u64) {
    while v >= 128 {
        o.push(v as u8 | 128);
        v >>= 7;
    }
    o.push(v as u8);
}
pub struct In<'a>(pub &'a [u8]);
impl<'a> In<'a> {
    pub fn var(&mut self) -> Option<usize> {
        let mut v = 0u64;
        for i in 0..10 {
            let b = self.byte()?;
            v |= ((b & 127) as u64) << (7 * i);
            if b < 128 {
                return Some(v as usize);
            }
        }
        None
    }
    pub fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    #[inline(always)]
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
}

/// Streams shorter than this share a frame with others of their pool.
pub const SMALL: usize = 200;
/// The largest a stream may claim to be, against damaged files: no block is larger.
pub const MOST: usize = 128 << 20;
/// Pools: texts, bytes of numbers that are nearly random, and those of which some are frequent.
const POOLS: usize = 3;
const TEXT: usize = 0;
const LOW: usize = 1;
const FEW: usize = 2;

// How numbers are written: with the bits they need, or these.
/// The steps between them. Beside the others.
const STEPS: u8 = 1;
/// Byte by byte: first the lowest of all of them, and so on.
const PLANES: u8 = 2;
/// Several in a byte, for zstd to find the frequent ones.
const DENSE: u8 = 4;
/// More bits can't be read in one go.
const WIDEST: usize = 56;

// How texts are written.
const PLAIN: u8 = 0;
const LIST: u8 = 1;
const SHAPE: u8 = 2;
const FRAMES: u8 = 3;
/// In a shape: a digit, and a hexadecimal one. In a frame DIGIT is a whole number.
const DIGIT: u8 = 1;
const HEX: u8 = 2;
/// So many numbers in a text get streams of their own.
const SLOTS: usize = 6;
/// A number of so many digits fits into 64 bits.
const DIGITS: usize = 17;

/// For doubles that are no decimal numbers with few digits. Else it is how many digits they have behind the point.
const WIDE: u8 = 255;
/// Beside that: some are -0, which is no whole number. A temperature around zero that is rounded often is.
const MINUS: u8 = 8;
const TENS: [f64; 5] = [1.0, 10.0, 100.0, 1000.0, 10000.0];

/// About how many bytes zstd makes of these.
fn estimate(b: impl Iterator<Item = u8>) -> usize {
    let mut times = [0u32; 256];
    let mut n = 0u32;
    b.for_each(|x| {
        times[x as usize] += 1;
        n += 1;
    });
    let (mut bits, mut kinds) = (0f32, 0);
    let all = (n as f32).log2();
    for &x in times.iter().filter(|x| **x > 0) {
        kinds += 1;
        // (no code is shorter than a bit)
        bits += x as f32 * (all - (x as f32).log2()).max(1.0);
    }
    // each kind of byte also takes a place in the table
    if kinds == 1 { 3 } else { bits as usize / 8 + 3 * kinds.min(40) / 8 }
}
fn put_bits(v: &[u64], width: usize, out: &mut Vec<u8>) {
    let (mut acc, mut n) = (0u128, 0);
    for &x in v {
        acc |= (x as u128) << n;
        n += width;
        if n >= 64 {
            out.extend_from_slice(&(acc as u64).to_le_bytes());
            acc >>= 64;
            n -= 64;
        }
    }
    out.extend_from_slice(&(acc as u64).to_le_bytes()[..n.div_ceil(8)]);
}
/// `n` numbers of no more than WIDEST bits, which b is long enough for.
fn get_bits(b: &[u8], width: usize, n: usize, out: &mut Vec<u64>) {
    let mask = (1u64 << width) - 1;
    out.extend((0..n).map(|i| {
        let at = i * width;
        let rest = &b[at / 8..];
        let word = match rest.first_chunk::<8>() {
            Some(w) => u64::from_le_bytes(*w),
            None => rest.iter().rev().fold(0, |a, x| a << 8 | *x as u64),
        };
        word >> (at % 8) & mask
    }));
}
/// A way to write numbers, and about how many bytes that takes.
#[derive(Clone, Copy)]
struct Plan {
    size: usize,
    how: u8,
    width: usize,
}
fn plan(v: &[u64]) -> Plan {
    let width = 64 - v.iter().fold(0, |a, b| a | b).leading_zeros() as usize;
    let mut best = Plan { size: if width > WIDEST { usize::MAX } else { (v.len() * width).div_ceil(8) }, how: 0, width };
    if width == 0 {
        return best;
    }
    let mut or = |size, how| {
        if size < best.size {
            best = Plan { size, how, width };
        }
    };
    or((0..width.div_ceil(8)).map(|k| estimate(v.iter().map(|x| (x >> (8 * k)) as u8))).sum(), PLANES);
    if width <= 4 {
        let bits = width.next_power_of_two();
        or(estimate(v.chunks(8 / bits).map(|c| c.iter().fold(0, |a, x| a << bits | *x as u8))), DENSE);
    }
    best
}
/// Where the numbers in a shape are.
fn numbers(shape: &[u8]) -> Vec<(usize, usize)> {
    let (mut all, mut at) = (vec![], 0);
    while at < shape.len() {
        let n = shape[at..].iter().take(DIGITS).take_while(|c| **c == DIGIT).count();
        if n > 0 {
            all.push((at, at + n));
        }
        at += n.max(1);
    }
    all
}

pub struct Out<'a> {
    with: Option<&'a Writer>,
    /// What says how to read the rest: compressed at the end.
    pub index: Vec<u8>,
    pools: [Vec<u8>; POOLS],
    big: Vec<u8>,
    tmp: Vec<u8>,
}
impl<'a> Out<'a> {
    pub fn new(with: Option<&'a Writer>) -> Self {
        Out { with, index: vec![], pools: Default::default(), big: vec![], tmp: vec![] }
    }
    pub fn count(&mut self, n: usize) {
        var(&mut self.index, n as u64);
    }
    /// What this block mostly has in common with others: how it is to be read, its names and its short texts.
    pub fn common(&self) -> impl Iterator<Item = &[u8]> {
        [&self.index[..], &self.pools[TEXT]].into_iter()
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.pooled(b, TEXT);
    }
    /// Size, and for those that are not among the small ones the size when compressed: 1 when it is not compressed.
    fn pooled(&mut self, b: &[u8], pool: usize) {
        self.count(b.len());
        if b.len() < SMALL {
            return self.pools[pool].extend_from_slice(b);
        }
        self.tmp.clear();
        squeeze(self.with, b, &mut self.tmp);
        let better = self.tmp.len() < b.len() / 64 * 63;
        self.count(if better { self.tmp.len() } else { 1 });
        self.big.extend_from_slice(if better { &self.tmp } else { b });
    }
    /// Numbers. How many there are is not written down.
    pub fn nums(&mut self, v: &[u64]) {
        let Some(&first) = v.first() else { return };
        let least = |v: &[u64]| v.iter().map(|x| *x as i64).min().unwrap_or(0) as u64;
        let (min, mut steps) = (least(v), v.windows(2).map(|w| w[1].wrapping_sub(w[0])).collect::<Vec<u64>>());
        let min_step = least(&steps);
        let mut plain = v.to_vec();
        plain.iter_mut().for_each(|x| *x = x.wrapping_sub(min));
        steps.iter_mut().for_each(|x| *x = x.wrapping_sub(min_step));
        let (a, b) = (plan(&plain), plan(&steps));
        // (the first one costs something too)
        let by_step = b.size.saturating_add(2) < a.size;
        let (p, v, min) = if by_step { (b, steps, min_step) } else { (a, plain, min) };
        self.index.extend_from_slice(&[p.how | by_step as u8, p.width as u8]);
        if by_step {
            var(&mut self.index, zig(first));
        }
        var(&mut self.index, zig(min));
        match p.how {
            _ if p.width == 0 => {}
            PLANES => {
                let n = p.width.div_ceil(8);
                for k in 0..n {
                    let plane: Vec<u8> = v.iter().map(|x| (x >> (8 * k)) as u8).collect();
                    self.pooled(&plane, if k + 1 == n { FEW } else { LOW });
                }
            }
            DENSE => {
                let mut b = vec![];
                put_bits(&v, p.width.next_power_of_two(), &mut b);
                self.pooled(&b, FEW);
            }
            _ => put_bits(&v, p.width, &mut self.big),
        }
    }
    /// Doubles. Most are decimal numbers with few digits: as whole numbers they are small.
    pub fn doubles(&mut self, v: &[u64]) {
        let whole = |x: u64, p: f64| {
            let n = (f64::from_bits(x) * p).round();
            (n.abs() < 9e15 && (n / p).to_bits() == x).then_some(n as i64 as u64)
        };
        // (it becomes 0 here)
        let minus = |x: &u64| *x == (-0f64).to_bits();
        let mut e = 0;
        let fits = v.iter().all(|&x| {
            while e < TENS.len() && whole(x, TENS[e]).is_none() {
                e += 1;
            }
            e < TENS.len()
        });
        // (what fits with fewer digits need not fit with more)
        if let Some(n) = fits.then(|| v.iter().map(|&x| whole(x, TENS[e])).collect::<Option<Vec<u64>>>()).flatten() {
            let some = v.iter().any(minus);
            self.index.push(e as u8 | if some { MINUS } else { 0 });
            self.nums(&n);
            if some {
                self.flags(&v.iter().map(|x| minus(x) as u8).collect::<Vec<_>>());
            }
            return;
        }
        self.index.push(WIDE);
        for k in 0..8 {
            let plane: Vec<u8> = v.iter().map(|x| (x >> (8 * k)) as u8).collect();
            self.pooled(&plane, LOW);
        }
    }
    /// Zeros and ones, of which most are zeros: how far it is from one to the next.
    pub fn flags(&mut self, b: &[u8]) {
        let mut last = 0;
        let gaps: Vec<u64> = b.iter().enumerate().filter(|(_, x)| **x != 0).map(|(i, _)| (i - std::mem::replace(&mut last, i)) as u64).collect();
        self.count(b.len());
        self.count(gaps.len());
        self.nums(&gaps);
    }
    /// Decimal numbers of 128 bits: the digits, and where the point is.
    pub fn decimals(&mut self, b: &[u8]) {
        self.count(b.len() / 16);
        for half in [0, 8] {
            self.nums(&b.chunks_exact(16).map(|c| rd64(&c[half..])).collect::<Vec<_>>());
        }
    }
    /// Texts that each end in a zero and have none within.
    pub fn texts(&mut self, b: &[u8]) {
        if !self.list(b) && !self.shape(b) && !self.frames(b) {
            self.index.push(PLAIN);
            self.bytes(b);
        }
    }
    /// The different ones, in their order, and for each text which of them it is. False: too few come again.
    fn list(&mut self, b: &[u8]) -> bool {
        // places in the list, by hash
        let mut find = vec![u32::MAX; 256];
        let (mut list, mut ids, mut size): (Vec<(&[u8], u64)>, Vec<u64>, usize) = (vec![], vec![], 0);
        for t in b.split_inclusive(|x| *x == 0) {
            let hash = hash_bytes(8, t);
            let mut at = hash as usize & (find.len() - 1);
            let id = loop {
                match find[at] {
                    u32::MAX => {
                        find[at] = list.len() as u32;
                        list.push((t, hash));
                        size += t.len();
                        if size > b.len() / 2 {
                            return false;
                        }
                        break list.len() - 1;
                    }
                    i if list[i as usize] == (t, hash) => break i as usize,
                    _ => at = (at + 1) & (find.len() - 1),
                }
            };
            ids.push(id as u64);
            if list.len() * 2 > find.len() {
                find = vec![u32::MAX; find.len() * 4];
                for (i, (_, hash)) in list.iter().enumerate() {
                    let mut at = *hash as usize & (find.len() - 1);
                    while find[at] != u32::MAX {
                        at = (at + 1) & (find.len() - 1);
                    }
                    find[at] = i as u32;
                }
            }
        }
        if ids.len() < 3 {
            return false;
        }
        // in this order the list is the same in many blocks, and then the dictionary has it
        let mut order: Vec<usize> = (0..list.len()).collect();
        order.sort_unstable_by_key(|i| list[*i].0);
        let mut place = vec![0; list.len()];
        order.iter().enumerate().for_each(|(new, old)| place[*old] = new as u64);
        ids.iter_mut().for_each(|i| *i = place[*i as usize]);
        self.index.push(LIST);
        self.bytes(&order.iter().flat_map(|i| list[*i].0).copied().collect::<Vec<u8>>());
        self.count(ids.len());
        self.nums(&ids);
        true
    }
    /// All have the same length, and where they differ there are digits.
    fn shape(&mut self, b: &[u8]) -> bool {
        let len = b.iter().position(|x| *x == 0).map_or(0, |i| i + 1);
        let n = b.len() / len.max(1);
        if !(4..200).contains(&len) || n < 8 || n * len != b.len() || b.chunks_exact(len).any(|t| t[len - 1] != 0) {
            return false;
        }
        let mut shape = b[..len].to_vec();
        for (k, s) in shape.iter_mut().enumerate().take(len - 1) {
            let column = || b.iter().skip(k).step_by(len);
            if column().all(|c| *c == *s) {
                if *s <= HEX {
                    return false; // it looks like a mark
                }
            } else if column().all(u8::is_ascii_digit) {
                *s = DIGIT;
            } else if column().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
                *s = HEX;
            } else {
                return false;
            }
        }
        let hex = shape.contains(&HEX);
        if hex {
            shape.iter_mut().filter(|s| **s == DIGIT).for_each(|s| *s = HEX);
        }
        self.index.push(SHAPE);
        self.bytes(&shape);
        self.count(n);
        if hex {
            let value = |c: u8| if c <= b'9' { c - b'0' } else { c - b'a' + 10 };
            let digits: Vec<u8> = b.iter().zip(shape.iter().cycle()).filter(|(_, s)| **s == HEX).map(|(c, _)| value(*c)).collect();
            let pairs: Vec<u8> = digits.chunks(2).map(|p| p[0] << 4 | p.get(1).unwrap_or(&0)).collect();
            self.pooled(&pairs, LOW);
        } else {
            for (from, to) in numbers(&shape) {
                let v: Vec<u64> = b.chunks_exact(len).map(|t| t[from..to].iter().fold(0, |a, c| a * 10 + (c - b'0') as u64)).collect();
                self.nums(&v);
            }
        }
        true
    }
    /// The texts without their numbers, and those. False: there are hardly any, or so many that these are no words and numbers.
    fn frames(&mut self, b: &[u8]) -> bool {
        // the long ones have little to gain, and it is found out fast
        let look = &b[..b.len().min(1000)];
        if look.iter().filter(|c| c.is_ascii_digit()).count() * 12 < look.len() || b.contains(&DIGIT) {
            return false;
        }
        let mut frames = Vec::with_capacity(b.len());
        let mut nums: [Vec<u64>; SLOTS] = Default::default();
        let (mut at, mut slot, mut n, mut digits) = (0, 0, 0, 0);
        while let Some(&c) = b.get(at) {
            if !c.is_ascii_digit() {
                if c == 0 {
                    (slot, n) = (0, n + 1);
                }
                frames.push(c);
                at += 1;
                continue;
            }
            let len = b[at..].iter().take_while(|c| c.is_ascii_digit()).count();
            let t = &b[at..at + len];
            if slot < SLOTS && len <= DIGITS && (c != b'0' || len == 1) {
                nums[slot].push(t.iter().fold(0, |a, c| a * 10 + (c - b'0') as u64));
                frames.push(DIGIT);
                slot += 1;
                digits += len;
            } else {
                frames.extend_from_slice(t);
            }
            at += len;
        }
        let all: usize = nums.iter().map(Vec::len).sum();
        if n < 8 || digits * 12 < b.len() || digits * 2 < all * 3 || all > n * SLOTS * 3 / 4 {
            return false;
        }
        self.index.push(FRAMES);
        if !self.list(&frames) {
            self.index.push(PLAIN);
            self.bytes(&frames);
        }
        nums.iter().for_each(|v| self.nums(v));
        true
    }
    pub fn end(self, out: &mut Vec<u8>) {
        for b in std::iter::once(&self.index).chain(&self.pools) {
            let mut z = vec![];
            if !b.is_empty() {
                squeeze(self.with, b, &mut z);
            }
            let better = z.len() < b.len();
            var(out, b.len() as u64);
            var(out, if better { z.len() as u64 } else { 0 });
            out.extend_from_slice(if better { &z } else { b });
        }
        out.extend_from_slice(&self.big);
    }
}

/// What Out::end() has written, but for the big streams.
pub struct Parts {
    index: Vec<u8>,
    pools: [Vec<u8>; POOLS],
}
impl Parts {
    pub fn read(with: Option<&Dict>, d: &mut In) -> Option<Parts> {
        let mut one = || {
            let (n, z) = (d.var().filter(|n| *n < MOST)?, d.var()?);
            let mut b = vec![];
            if z == 0 {
                b.extend_from_slice(d.take(n)?);
            } else if !restore(with, d.take(z)?, n, &mut b) {
                return None;
            }
            Some(b)
        };
        Some(Parts { index: one()?, pools: [one()?, one()?, one()?] })
    }
}
/// Reads the streams in the order in which they were written. Everything is checked, as a damaged file must do no harm.
pub struct Back<'a> {
    with: Option<&'a Dict>,
    index: In<'a>,
    pools: [In<'a>; POOLS],
    big: In<'a>,
    tmp: Vec<u8>,
}
impl<'a> Back<'a> {
    pub fn new(with: Option<&'a Dict>, parts: &'a Parts, big: In<'a>) -> Self {
        Back { with, index: In(&parts.index), pools: parts.pools.each_ref().map(|p| In(p)), big, tmp: vec![] }
    }
    pub fn count(&mut self) -> Option<usize> {
        self.index.var().filter(|n| *n < MOST)
    }
    pub fn bytes(&mut self, out: &mut Vec<u8>) -> Option<()> {
        self.pooled(TEXT, out)
    }
    fn pooled(&mut self, pool: usize, out: &mut Vec<u8>) -> Option<()> {
        let n = self.count()?;
        if n < SMALL {
            out.extend_from_slice(self.pools[pool].take(n)?);
            return Some(());
        }
        match self.index.var()? {
            1 => out.extend_from_slice(self.big.take(n)?),
            z => return restore(self.with, self.big.take(z)?, n, out).then_some(()),
        }
        Some(())
    }
    /// The next byte of each number.
    fn plane(&mut self, pool: usize, k: usize, out: &mut [u64]) -> Option<()> {
        let mut b = std::mem::take(&mut self.tmp);
        b.clear();
        self.pooled(pool, &mut b)?;
        if b.len() != out.len() {
            return None;
        }
        out.iter_mut().zip(&b).for_each(|(o, b)| *o |= (*b as u64) << (8 * k));
        self.tmp = b;
        Some(())
    }
    /// `n` numbers.
    pub fn nums(&mut self, n: usize, out: &mut Vec<u64>) -> Option<()> {
        out.clear();
        if n == 0 || n >= MOST {
            return (n == 0).then_some(());
        }
        let (how, width) = (self.index.byte()?, self.index.byte()? as usize);
        let by_step = how & STEPS != 0;
        let first = if by_step { zag(self.index.var()? as u64) } else { 0 };
        let min = zag(self.index.var()? as u64);
        let n = n - by_step as usize;
        match how & !STEPS {
            _ if width == 0 => out.resize(n, 0),
            PLANES if width <= 64 => {
                out.resize(n, 0);
                let all = width.div_ceil(8);
                for k in 0..all {
                    self.plane(if k + 1 == all { FEW } else { LOW }, k, out)?;
                }
            }
            DENSE if width <= 4 => {
                let (mut b, bits) = (std::mem::take(&mut self.tmp), width.next_power_of_two());
                b.clear();
                self.pooled(FEW, &mut b)?;
                if b.len() != (n * bits).div_ceil(8) {
                    return None;
                }
                get_bits(&b, bits, n, out);
                self.tmp = b;
            }
            0 if width <= WIDEST => get_bits(self.big.take((n * width).div_ceil(8))?, width, n, out),
            _ => return None,
        }
        if by_step {
            let mut at = first;
            out.iter_mut().for_each(|x| {
                let next = at.wrapping_add(*x).wrapping_add(min);
                *x = std::mem::replace(&mut at, next);
            });
            out.push(at);
        } else {
            out.iter_mut().for_each(|x| *x = x.wrapping_add(min));
        }
        Some(())
    }
    pub fn doubles(&mut self, n: usize, out: &mut Vec<u64>) -> Option<()> {
        let e = self.index.byte()?;
        if e == WIDE {
            out.clear();
            out.resize(n, 0);
            return (0..8).try_for_each(|k| self.plane(LOW, k, out));
        }
        let p = *TENS.get((e & !MINUS) as usize)?;
        self.nums(n, out)?;
        out.iter_mut().for_each(|x| *x = (*x as i64 as f64 / p).to_bits());
        if e & MINUS != 0 {
            let mut minus = vec![];
            self.flags(&mut minus)?;
            out.iter_mut().zip(&minus).filter(|(_, m)| **m != 0).for_each(|(x, _)| *x = (-0f64).to_bits());
        }
        Some(())
    }
    pub fn flags(&mut self, out: &mut Vec<u8>) -> Option<()> {
        let (all, n) = (self.count()?, self.count()?);
        let mut gaps = vec![];
        self.nums(n, &mut gaps)?;
        out.resize(all, 0);
        let mut at = 0usize;
        for g in gaps {
            at = at.checked_add(g as usize)?;
            *out.get_mut(at)? = 1;
        }
        Some(())
    }
    pub fn decimals(&mut self, out: &mut Vec<u8>) -> Option<()> {
        let n = self.count()?;
        let (mut a, mut b) = (vec![], vec![]);
        self.nums(n, &mut a)?;
        self.nums(n, &mut b)?;
        a.iter().zip(&b).flat_map(|(a, b)| [a, b]).for_each(|x| out.extend_from_slice(&x.to_le_bytes()));
        Some(())
    }
    pub fn texts(&mut self, out: &mut Vec<u8>) -> Option<()> {
        match self.index.byte()? {
            FRAMES => self.frames(out),
            how => self.simple(how, out),
        }
    }
    fn simple(&mut self, how: u8, out: &mut Vec<u8>) -> Option<()> {
        match how {
            PLAIN => self.bytes(out),
            LIST => {
                let (mut list, mut ids) = (vec![], vec![]);
                self.bytes(&mut list)?;
                let n = self.count()?;
                self.nums(n, &mut ids)?;
                let list: Vec<&[u8]> = list.split_inclusive(|x| *x == 0).collect();
                for i in ids {
                    out.extend_from_slice(list.get(i as usize).filter(|_| out.len() < MOST)?);
                }
                Some(())
            }
            SHAPE => self.shape(out),
            _ => None,
        }
    }
    fn shape(&mut self, out: &mut Vec<u8>) -> Option<()> {
        let mut shape = vec![];
        self.bytes(&mut shape)?;
        let (n, len, start) = (self.count()?, shape.len(), out.len());
        if len == 0 || n * len >= MOST {
            return None;
        }
        (0..n).for_each(|_| out.extend_from_slice(&shape));
        let texts = out[start..].chunks_exact_mut(len);
        if shape.contains(&HEX) {
            let mut b = vec![];
            self.pooled(LOW, &mut b)?;
            let mut digits = b.iter().flat_map(|b| [b >> 4, b & 15]);
            let places: Vec<usize> = (0..len).filter(|k| shape[*k] == HEX).collect();
            for t in texts {
                for &k in &places {
                    t[k] = b"0123456789abcdef"[digits.next()? as usize];
                }
            }
            return Some(());
        }
        let mut v = vec![];
        for (from, to) in numbers(&shape) {
            self.nums(n, &mut v)?;
            for (t, x) in out[start..].chunks_exact_mut(len).zip(&v) {
                let mut x = *x;
                t[from..to].iter_mut().rev().for_each(|c| {
                    *c = b'0' + (x % 10) as u8;
                    x /= 10;
                });
            }
        }
        Some(())
    }
    fn frames(&mut self, out: &mut Vec<u8>) -> Option<()> {
        let mut frames = vec![];
        let how = self.index.byte()?;
        self.simple(how, &mut frames)?;
        let (mut per, mut slot) = ([0; SLOTS], 0);
        for c in frames.iter().filter(|c| **c <= DIGIT) {
            if *c == DIGIT {
                *per.get_mut(slot)? += 1;
            }
            slot = if *c == DIGIT { slot + 1 } else { 0 };
        }
        let mut nums: [Vec<u64>; SLOTS] = Default::default();
        for (v, n) in nums.iter_mut().zip(per) {
            self.nums(n, v)?;
        }
        let mut next = nums.each_ref().map(|v| v.iter());
        for t in frames.split_inclusive(|c| *c == 0) {
            let mut slot = 0;
            for part in t.split_inclusive(|c| *c == DIGIT) {
                let (last, text) = part.split_last()?;
                out.extend_from_slice(text);
                if *last != DIGIT {
                    out.push(*last);
                    continue;
                }
                let (mut x, mut b, mut at) = (*next[slot].next()?, [0; 20], 20);
                slot += 1;
                loop {
                    at -= 1;
                    b[at] = b'0' + (x % 10) as u8;
                    x /= 10;
                    if x == 0 {
                        break;
                    }
                }
                out.extend_from_slice(&b[at..]);
            }
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Writes streams, reads them again, and tells how many bytes they took.
    fn there_and_back(texts: &[Vec<u8>], nums: &[Vec<u64>]) -> usize {
        let mut o = Out::new(None);
        texts.iter().for_each(|t| o.texts(t));
        nums.iter().for_each(|v| {
            o.nums(v);
            o.doubles(v);
        });
        let mut z = vec![];
        o.end(&mut z);
        let mut d = In(&z);
        let parts = Parts::read(None, &mut d).unwrap();
        let mut b = Back::new(None, &parts, d);
        for t in texts {
            let mut out = vec![];
            b.texts(&mut out).unwrap();
            assert!(out == *t, "{} became {}", String::from_utf8_lossy(t), String::from_utf8_lossy(&out));
        }
        for v in nums {
            let mut out = vec![];
            b.nums(v.len(), &mut out).unwrap();
            assert_eq!(out, *v);
            b.doubles(v.len(), &mut out).unwrap();
            assert_eq!(out, *v);
        }
        assert!(b.index.0.is_empty() && b.big.0.is_empty() && b.pools.iter().all(|p| p.0.is_empty()), "something is left");
        z.len()
    }
    fn random(i: u64) -> u64 {
        let x = (i + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (x ^ x >> 29).wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ x >> 32
    }
    #[test]
    fn numbers_come_back() {
        let of = |n: u64, f: &dyn Fn(u64) -> u64| (0..n).map(f).collect::<Vec<u64>>();
        for n in [0, 1, 2, 3, 7, 8, 9, 64, 199, 200, 201, 1000] {
            let mut all = vec![of(n, &|_| 5), of(n, &|i| i), of(n, &|i| 0u64.wrapping_sub(i * 1000)), of(n, &|i| (i * i) << 20), of(n, &|i| [0, u64::MAX, 1 << 63, i64::MAX as u64][i as usize % 4])];
            all.extend((0..=64).map(|w| of(n, &|i| random(i).checked_shr(64 - w).unwrap_or(0))));
            all.extend((0..=64).map(|w| of(n, &|i| if i % 9 == 0 { random(i).checked_shr(64 - w).unwrap_or(0) } else { 1 })));
            all.push(of(n, &|i| (random(i) % 10_000) as f64 as u64));
            all.push(of(n, &|i| ((random(i) % 10_000) as f64 / 100.0).to_bits()));
            all.push(of(n, &|i| [0.0f64, -0.0, 0.01, -0.01, 2.0][random(i) as usize % 5].to_bits()));
            all.push(of(n, &|i| [f64::NAN, -0.0, 0.1, f64::INFINITY, 1e300][i as usize % 5].to_bits()));
            there_and_back(&[], &all);
        }
    }
    #[test]
    fn texts_come_back() {
        let of = |n: u64, f: &dyn Fn(u64) -> String| (0..n).flat_map(|i| [f(i).as_bytes(), &[0]].concat()).collect::<Vec<u8>>();
        for n in [0, 1, 2, 3, 8, 9, 100, 1000] {
            let all = [
                of(n, &|_| String::new()),
                of(n, &|i| ["paid", "sent", "", "lost"][random(i) as usize % 4].into()),
                of(n, &|i| format!("{:016x}-{:04x}", random(i), i)),
                of(n, &|i| format!("{:015x}", random(i) >> 4)), // an odd number of digits
                of(n, &|i| format!("+91 {:010}", random(i) % 10_000_000_000)),
                of(n, &|i| format!("{:039}", random(i) as u128 * random(i + 1) as u128)),
                of(n, &|i| format!("Main Street {}", random(i) % 200)),
                of(n, &|i| format!("{}.{}.{}.{}", random(i) % 256, i % 256, random(i) >> 56, 0)),
                // numbers that would not come back as they were, too long ones, and too many
                of(n, &|i| format!("{:03}/{}/{}", i % 200, random(i), random(i) as u128 * 1000)),
                of(n, &|i| (0..i % 12).map(|k| format!("{k}{i},")).collect()),
                // what looks like our marks
                of(n, &|i| format!("\u{1}{}", random(i) % 1000)),
                of(n, &|i| format!("\u{2}\u{1}{:05}", random(i) % 1000)),
                of(n, &|i| format!("größer als {} – {}", i, random(i) % 10)),
                of(n, &|i| "ab1".repeat(random(i) as usize % 99)),
            ];
            there_and_back(&all, &[]);
        }
    }
    /// What each kind of stream is for.
    #[test]
    fn what_repeats_goes() {
        let of = |f: &dyn Fn(u64) -> String| vec![(0..1000).flat_map(|i| [f(i).as_bytes(), &[0]].concat()).collect::<Vec<u8>>()];
        for (what, size, most) in [
            ("two bits for one of four", there_and_back(&of(&|i| ["delivered", "cancelled", "returned", "paid"][random(i) as usize % 4].into()), &[]), 330),
            ("16 bytes for a UUID", there_and_back(&of(&|i| format!("{:08x}-{:016x}-{:08x}", random(i) >> 32, random(i + 5000), random(i + 9000) >> 32)), &[]), 16_100),
            ("34 bits for ten digits", there_and_back(&of(&|i| format!("+91{:010}", random(i) % 10_000_000_000)), &[]), 4_400),
            ("four bytes for an address", there_and_back(&of(&|i| format!("{}.{}.{}.{}", random(i) % 256, random(i) >> 56, random(i) >> 20 & 255, random(i) >> 30 & 255)), &[]), 4_150),
        ] {
            assert!(size < most, "{what}: {size}");
        }
    }
}

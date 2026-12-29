//! Snappy, zlib and zstd for compressed messages (OP_COMPRESSED), each message on its own.
//! `expand` reads what strangers send: every length and distance is checked, and all output goes through `Win`.
use crate::bson::{DOC, Write};
use std::cell::RefCell;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};

pub const SNAPPY: u8 = 1;
pub const ZLIB: u8 = 2;
pub const ZSTD: u8 = 3;
/// The kind of message that holds another one, and how much it puts before that: its kind, its size and the compressor.
pub const OP: u32 = 2012;
pub const HEAD: usize = 9;

const NAMES: [&str; 4] = ["noop", "snappy", "zlib", "zstd"];
/// Those in use, a bit for each.
static IN_USE: AtomicU8 = AtomicU8::new(1 << SNAPPY | 1 << ZLIB | 1 << ZSTD);
/// Bytes before and after, for expanding and for compressing with each.
static BYTES: [[[AtomicU64; 2]; 2]; 4] = [const { [const { [const { AtomicU64::new(0) }; 2] }; 2] }; 4];

/// Sets those to use, a list of names or "disabled". False: there is one we don't know.
pub fn choose(names: &str) -> bool {
    if names == "disabled" {
        IN_USE.store(0, Relaxed);
        return true;
    }
    let all: Option<Vec<usize>> = names.split(',').map(|n| NAMES[1..].iter().position(|x| *x == n.trim()).map(|i| i + 1)).collect();
    all.map(|a| IN_USE.store(a.iter().fold(0, |b, i| b | 1 << i), Relaxed)).is_some()
}
pub fn takes(kind: u8) -> bool {
    kind < 8 && IN_USE.load(Relaxed) & 1 << kind != 0
}
/// Of the compressors a client offers, those we use too.
pub fn common<'a>(offered: impl Iterator<Item = &'a str>) -> Vec<&'static str> {
    offered.filter_map(|n| NAMES.iter().position(|x| *x == n).filter(|i| takes(*i as u8)).map(|i| NAMES[i])).collect()
}
pub fn count(kind: u8, packed: bool, before: usize, after: usize) {
    let [a, b] = &BYTES[kind as usize][packed as usize];
    a.fetch_add(before as u64, Relaxed);
    b.fetch_add(after as u64, Relaxed);
}
/// The counters, for serverStatus; and how much larger the messages were than what went over the network, in and out.
pub fn stats(o: &mut Vec<u8>) -> [i64; 2] {
    let mut saved = [0, 0];
    for kind in [SNAPPY, ZSTD, ZLIB].into_iter().filter(|k| takes(*k)) {
        let k = o.begin_el(DOC, NAMES[kind as usize].as_bytes());
        for (i, name) in [(1, "compressor"), (0, "decompressor")] {
            let [a, b] = [0, 1].map(|j| BYTES[kind as usize][i][j].load(Relaxed) as i64);
            let d = o.begin_el(DOC, name.as_bytes());
            o.i64("bytesIn", a);
            o.i64("bytesOut", b);
            o.end(d);
            saved[i] += if i == 0 { b - a } else { a - b };
        }
        o.end(k);
    }
    saved
}

/// Tables for compressing. The vectors stay empty until a client turns compression on.
struct Pack {
    seen: Vec<u32>,
    base: u32,
    seqs: Vec<Seq>,
    lits: Vec<u8>,
    plain: Vec<Enc>,
}
thread_local! {
    static PACK: RefCell<Pack> = const { RefCell::new(Pack { seen: vec![], base: 1, seqs: vec![], lits: vec![], plain: vec![] }) };
    static INFLATE: RefCell<Option<Box<Inflate>>> = const { RefCell::new(None) };
    static UNZSTD: RefCell<Option<Box<Unzstd>>> = const { RefCell::new(None) };
}

/// Appends data to out in compressed form. An unknown kind is copied, as kind 0 (noop) asks for.
pub fn compress(kind: u8, data: &[u8], out: &mut Vec<u8>) {
    PACK.with_borrow_mut(|s| match kind {
        SNAPPY => snappy(s, data, out),
        ZLIB => deflate(s, data, out),
        ZSTD => zstd(s, data, out),
        _ => out.extend_from_slice(data),
    })
}
/// Appends the size bytes that data stands for to out. False, with out as it was, when that is not what data holds.
pub fn expand(kind: u8, data: &[u8], size: usize, out: &mut Vec<u8>) -> bool {
    // The most a byte can stand for: a tiny message that claims to be huge is refused before memory is set aside.
    let most = match kind {
        0 => 1,
        SNAPPY => 22,
        ZLIB => 1032,
        ZSTD => 1 << 15,
        _ => return false,
    };
    if size > data.len().saturating_mul(most) {
        return false;
    }
    let Some(mut w) = Win::new(out, size) else { return false };
    let done = match kind {
        SNAPPY => unsnappy(data, &mut w),
        ZLIB => INFLATE.with_borrow_mut(|t| inflate(t.get_or_insert_with(Default::default), data, &mut w)),
        ZSTD => UNZSTD.with_borrow_mut(|t| t.get_or_insert_with(Default::default).run(data, &mut w)),
        _ => w.lit(data, 0, data.len()),
    };
    done.is_some() && w.finish()
}

#[inline(always)]
fn ld32(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(d[i..i + 4].try_into().unwrap())
}
#[inline(always)]
fn ld64(d: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(d[i..i + 8].try_into().unwrap())
}
/// The 8 bytes at i, with zeros for those past the end.
fn ld_end(d: &[u8], i: usize) -> u64 {
    let d = d.get(i..).unwrap_or(&[]);
    d.iter().take(8).enumerate().fold(0, |v, (k, &b)| v | (b as u64) << (8 * k))
}

// ---- output of expand ----

/// Short copies write whole words, so they may run this far past their end.
const SLACK: usize = 32;
/// Room for exactly `size` bytes behind the end of a vector, which grows only once all of them are there.
struct Win<'a> {
    out: &'a mut Vec<u8>,
    p: *mut u8,
    n: usize,
    size: usize,
    /// Matches reach no further back than this: a zstd frame can't see the one before.
    from: usize,
    /// Blocks with tables that may still come. Building tables takes longer than reading a tiny block, so a message
    /// of nothing but such blocks would keep a thread busy for many seconds. Encoders make far larger ones.
    blocks: usize,
}
impl<'a> Win<'a> {
    fn new(out: &'a mut Vec<u8>, size: usize) -> Option<Win<'a>> {
        out.try_reserve_exact(size.checked_add(SLACK)?).ok()?;
        // SAFETY: the end of the vector's contents is within its buffer.
        let p = unsafe { out.as_mut_ptr().add(out.len()) };
        Some(Win { out, p, n: 0, size, from: 0, blocks: 1000 + size / 100 })
    }
    fn block(&mut self) -> Option<()> {
        self.blocks = self.blocks.checked_sub(1)?;
        Some(())
    }
    fn finish(self) -> bool {
        if self.n == self.size {
            // SAFETY: size bytes behind the old end were reserved, and each was written before n passed it.
            unsafe { self.out.set_len(self.out.len() + self.n) }
        }
        self.n == self.size
    }
    /// What was written since `from`.
    fn done(&self) -> &[u8] {
        // SAFETY: the first n bytes are written, and from <= n.
        unsafe { std::slice::from_raw_parts(self.p.add(self.from), self.n - self.from) }
    }
    fn room(&self) -> usize {
        self.size - self.n
    }
    #[inline(always)]
    fn byte(&mut self, b: u8) -> Option<()> {
        if self.n >= self.size {
            return None;
        }
        // SAFETY: n < size, all of which is reserved.
        unsafe { *self.p.add(self.n) = b };
        self.n += 1;
        Some(())
    }
    fn fill(&mut self, b: u8, len: usize) -> Option<()> {
        if len > self.room() {
            return None;
        }
        // SAFETY: len bytes from n on are within size.
        unsafe { self.p.add(self.n).write_bytes(b, len) };
        self.n += len;
        Some(())
    }
    /// Appends src[at..at + len].
    #[inline(always)]
    fn lit(&mut self, src: &[u8], at: usize, len: usize) -> Option<()> {
        if at > src.len() || len > src.len() - at || len > self.room() {
            return None;
        }
        // SAFETY: src holds len bytes at `at` (16 for the short copy), and the target has room for len + SLACK.
        unsafe {
            let (s, t) = (src.as_ptr().add(at), self.p.add(self.n));
            if len <= 16 && src.len() - at >= 16 {
                std::ptr::copy_nonoverlapping(s, t, 16);
            } else {
                std::ptr::copy_nonoverlapping(s, t, len);
            }
        }
        self.n += len;
        Some(())
    }
    /// Appends len bytes that start dist back. They may overlap what is being written.
    #[inline(always)]
    fn copy(&mut self, dist: usize, len: usize) -> Option<()> {
        if dist.wrapping_sub(1) >= self.n - self.from || len > self.room() {
            return None;
        }
        // SAFETY: the source starts within what is written. Steps are no longer than the distance to their source, so
        // they read only finished bytes, and end less than a step (at most 16) past len, which SLACK allows for.
        unsafe {
            let t = self.p.add(self.n);
            if dist >= 16 {
                let mut k = 0;
                while k < len {
                    std::ptr::copy_nonoverlapping(t.add(k).sub(dist), t.add(k), 16);
                    k += 16;
                }
            } else if dist == 1 {
                t.write_bytes(*t.sub(1), len);
            } else {
                // repeat the pattern bytewise until whole words can be copied from a multiple of dist
                let far = dist * 8usize.div_ceil(dist);
                let mut k = 0;
                while k < len.min(far - dist) {
                    *t.add(k) = *t.add(k).sub(dist);
                    k += 1;
                }
                while k < len {
                    std::ptr::copy_nonoverlapping(t.add(k).sub(far), t.add(k), 8);
                    k += 8;
                }
            }
        }
        self.n += len;
        Some(())
    }
}

// ---- finding matches ----

/// Bytes per block. Fits a stored zlib block and the u16 fields of Seq.
const BLOCK: usize = 65535;
/// ll literals, then a copy of ml bytes from off back.
#[derive(Clone, Copy)]
struct Seq {
    off: u32,
    ll: u16,
    ml: u16,
}
/// Marks where 5-byte strings were last seen. Positions keep growing from message to message, so
/// old marks read as "never seen" and the table needs no clearing.
struct Finder<'a> {
    seen: &'a mut [u32],
    bits: u32,
    base: u32,
    /// Farthest match the format can say.
    far: usize,
}
impl<'a> Finder<'a> {
    fn new(seen: &'a mut Vec<u32>, base: &mut u32, len: usize, max_bits: u32, far: usize) -> Self {
        let bits = (len.max(1).ilog2() + 1).clamp(8, max_bits);
        if seen.len() < 1 << bits {
            seen.reserve_exact((1 << bits) - seen.len());
            seen.resize(1 << bits, 0);
        }
        if *base as usize + len > u32::MAX as usize {
            seen.fill(0);
            *base = 1;
        }
        let f = Finder { seen, bits, base: *base, far };
        *base += len as u32;
        f
    }
    /// Calls f(first literal, literals, match length, distance) for the matches in d[from..to]; returns where the literals
    /// after the last one start. With REP the last distance, rep, is tried first: zstd writes it in few bits.
    #[inline(always)]
    fn run<const REP: bool>(&mut self, d: &[u8], from: usize, to: usize, mut rep: usize, mut f: impl FnMut(usize, usize, usize, usize)) -> usize {
        assert!(from <= to && to <= d.len() && self.seen.len() >= 1 << self.bits && self.bits < 32);
        let (mut i, mut lit) = (from, from);
        let (shift, base, seen) = (64 - self.bits, self.base, self.seen.as_mut_ptr());
        // SAFETY (of all that follow): a hash has self.bits bits, and seen as many places. Bytes are read at i, at i - 1 or i + 1
        // while i + 9 <= to, and at places before those.
        let slot = |v: u64| unsafe { &mut *seen.add(((v << 24).wrapping_mul(0x9E37_79B1_85EB_CA87) >> shift) as usize) };
        let at32 = |k: usize| unsafe { d.as_ptr().add(k).cast::<u32>().read_unaligned() };
        let at64 = |k: usize| unsafe { d.as_ptr().add(k).cast::<u64>().read_unaligned() };
        let at128 = |k: usize| unsafe { d.as_ptr().add(k).cast::<u128>().read_unaligned() };
        while i + 9 <= to {
            let v = at64(i);
            let s = slot(v);
            let mut c = s.wrapping_sub(base) as usize;
            *s = base + i as u32;
            // how many bytes before i belong to the match as well
            let mut k = 0;
            if REP && rep.wrapping_sub(1) < i && at32(i + 1 - rep) == (v >> 8) as u32 {
                i += 1;
                c = i - rep;
            } else if c < i && i - c <= self.far && at32(c) == v as u32 {
                if c >= 8 {
                    k = ((at64(i - 8) ^ at64(c - 8)).leading_zeros() as usize / 8).min(i - lit);
                }
                while (k >= 8 || c < 8) && k < c.min(i - lit) && d[i - k - 1] == d[c - k - 1] {
                    k += 1;
                }
            } else {
                // look less closely the longer nothing is found
                i += 1 + ((i - lit) >> 6);
                continue;
            }
            // Where to go on is what everything after this waits for. So it comes first, without what lies before i, and with
            // 16 bytes in one go: few matches are longer, and whether they are longer than 8 can't be foreseen.
            let mut n = 16;
            if i + 16 <= to {
                let x = at128(i) ^ at128(c);
                if x != 0 {
                    n = x.trailing_zeros() as usize / 8;
                } else {
                    n += same(d, c + 16, i + 16, to);
                }
            } else {
                n = 4 + same(d, c + 4, i + 4, to);
            }
            rep = i - c;
            f(lit, i - k - lit, n + k, rep);
            let start = i;
            i += n;
            lit = i;
            if i + 9 <= to {
                for k in [start + 2, i - 2] {
                    *slot(at64(k)) = base + k as u32;
                }
            }
        }
        lit
    }
}
/// How many bytes from a and b on are the same, with b < end.
#[inline(always)]
fn same(d: &[u8], a: usize, b: usize, end: usize) -> usize {
    let mut n = 0;
    while b + n + 8 <= end {
        let x = ld64(d, a + n) ^ ld64(d, b + n);
        if x != 0 {
            return n + x.trailing_zeros() as usize / 8;
        }
        n += 8;
    }
    while b + n < end && d[a + n] == d[b + n] {
        n += 1;
    }
    n
}

/// Appends d[at..at + n]. Copying a fixed 16 bytes and dropping some is cheaper than a call for a few.
#[inline(always)]
fn push(out: &mut Vec<u8>, d: &[u8], at: usize, n: usize) {
    if n <= 16 && at + 16 <= d.len() {
        let end = out.len() + n;
        out.extend_from_slice(&d[at..at + 16]);
        out.truncate(end);
    } else {
        out.extend_from_slice(&d[at..at + n]);
    }
}

// ---- snappy ----

fn snappy(s: &mut Pack, d: &[u8], out: &mut Vec<u8>) {
    let mut n = d.len();
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7;
    }
    out.push(n as u8);
    let mut m = Finder::new(&mut s.seen, &mut s.base, d.len(), 14, 65535);
    let lit = |out: &mut Vec<u8>, at: usize, n: usize| {
        if n == 0 {
            return;
        }
        let v = n - 1;
        if v < 60 {
            out.push((v << 2) as u8);
        } else {
            let k = v.ilog2() as usize / 8;
            out.push(((60 + k) << 2) as u8);
            out.extend_from_slice(&(v as u32).to_le_bytes()[..=k]);
        }
        push(out, d, at, n);
    };
    let rest = m.run::<false>(d, 0, d.len(), 0, |at, ll, mut ml, off| {
        lit(out, at, ll);
        while ml > 0 {
            if (4..12).contains(&ml) && off < 2048 {
                return out.extend_from_slice(&[(off >> 8 << 5 | (ml - 4) << 2 | 1) as u8, off as u8]);
            }
            // leave at least 4 for the last piece, which may then take the short form
            let k = if ml > 64 && ml < 68 { 60 } else { ml.min(64) };
            out.extend_from_slice(&[((k - 1) << 2 | 2) as u8, off as u8, (off >> 8) as u8]);
            ml -= k;
        }
    });
    lit(out, rest, d.len() - rest);
}
fn unsnappy(d: &[u8], w: &mut Win) -> Option<()> {
    let (mut size, mut i) = (0u64, 0);
    loop {
        let b = *d.get(i)?;
        size |= ((b & 127) as u64) << (7 * i);
        i += 1;
        if b < 128 {
            break;
        }
        if i == 5 {
            return None;
        }
    }
    if size != w.size as u64 {
        return None;
    }
    while i < d.len() {
        let (tag, v) = (d[i] as usize, if i + 5 <= d.len() { ld32(d, i + 1) as usize } else { ld_end(d, i + 1) as u32 as usize });
        i += 1;
        let (off, len, k) = match tag & 3 {
            0 => {
                let mut n = tag >> 2;
                if n >= 60 {
                    let k = n - 59;
                    n = v & (u32::MAX >> (32 - 8 * k)) as usize;
                    i += k;
                }
                w.lit(d, i, n + 1)?;
                i += n + 1;
                continue;
            }
            1 => (tag >> 5 << 8 | v & 255, 4 + (tag >> 2 & 7), 1),
            2 => (v & 0xFFFF, 1 + (tag >> 2), 2),
            _ => (v, 1 + (tag >> 2), 4),
        };
        i += k;
        if i > d.len() {
            return None;
        }
        w.copy(off, len)?;
    }
    Some(())
}

// ---- bits, first one lowest: zlib reads them forward, zstd from the end back ----

struct Bits<'a> {
    out: &'a mut Vec<u8>,
    acc: u64,
    n: u32,
}
impl<'a> Bits<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Bits { out, acc: 0, n: 0 }
    }
    /// Adds the k bits of v. At most 56 before each flush.
    #[inline(always)]
    fn add(&mut self, v: u32, k: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += k;
    }
    #[inline(always)]
    fn flush(&mut self) {
        self.out.reserve(8);
        // Always a whole word, of which only the full bytes count: how many there are is hard to predict for a branch.
        // SAFETY: there is room for 8 bytes, and at most 7 of those just written become part of the vector.
        unsafe {
            let at = self.out.len();
            self.out.as_mut_ptr().add(at).cast::<[u8; 8]>().write(self.acc.to_le_bytes());
            self.out.set_len(at + ((self.n / 8) & 7) as usize);
        }
        self.acc >>= self.n & 56;
        self.n &= 7;
    }
    #[inline(always)]
    fn put(&mut self, v: u32, k: u32) {
        self.add(v, k);
        self.flush();
    }
    /// Writes what is left, filled up with zeros to a whole byte.
    fn end(&mut self) {
        self.out.extend_from_slice(&self.acc.to_le_bytes()[..self.n.div_ceil(8) as usize]);
        (self.acc, self.n) = (0, 0);
    }
}
/// Lengths of a Huffman code for these counts, none over max. The sum of the counts must be under 2^23.
fn huffman(count: &[u32], max: usize, lens: &mut [u8]) {
    lens.fill(0);
    let mut leaf = [0u32; 288];
    let mut n = 0;
    for (s, &c) in count.iter().enumerate().filter(|(_, c)| **c > 0) {
        leaf[n] = c << 9 | s as u32;
        n += 1;
    }
    let leaf = &mut leaf[..n];
    if n < 2 {
        return leaf.iter().for_each(|&s| lens[(s & 511) as usize] = 1);
    }
    leaf.sort_unstable();
    // Join the two lightest again and again. Joined nodes come out in order of weight, so two queues do.
    let (mut node, mut up) = ([0u32; 288], [0u16; 576]);
    let (mut a, mut b) = (0, 0);
    for k in 0..n - 1 {
        for _ in 0..2 {
            let take_leaf = b == k || a < n && leaf[a] >> 9 <= node[b];
            node[k] += if take_leaf { leaf[a] >> 9 } else { node[b] };
            up[if take_leaf { a } else { n + b }] = (n + k) as u16;
            if take_leaf { a += 1 } else { b += 1 }
        }
    }
    let (mut depth, mut per) = ([0u8; 576], [0u32; 32]);
    for k in (0..2 * n - 2).rev() {
        depth[k] = depth[up[k] as usize] + 1;
        if k < n {
            per[(depth[k] as usize).min(max)] += 1;
        }
    }
    // Codes cut to max take too much room: make space by moving shorter codes down, one unit at a time.
    let mut room: u32 = (1..=max).map(|l| per[l] << (max - l)).sum();
    while room > 1 << max {
        let l = (1..max).rev().find(|&l| per[l] > 0).unwrap();
        per[max] -= 1;
        per[l] -= 1;
        per[l + 1] += 2;
        room -= 1;
    }
    let mut k = 0;
    for l in (1..=max).rev() {
        for _ in 0..per[l] {
            lens[(leaf[k] & 511) as usize] = l as u8;
            k += 1;
        }
    }
}

// ---- zlib ----

/// zlib writes lengths and distances as a code, for the highest bit and the m after it, and extra bits: (code, extra bits).
#[inline(always)]
fn split(v: u32, m: u32) -> (usize, u32) {
    if v < 2 << m {
        return (v as usize, 0);
    }
    let x = v.ilog2() - m;
    (((x << m) + (v >> x)) as usize, x)
}
/// The first value of a code and its extra bits.
fn unsplit(code: u32, m: u32) -> (u32, u32) {
    if code < 2 << m {
        return (code, 0);
    }
    let x = (code >> m) - 1;
    (((1 << m) + (code & ((1 << m) - 1))) << x, x)
}
/// The code of a match length, from 257, and its extra bits.
#[inline(always)]
fn len_code(ml: u32) -> (usize, u32) {
    if ml == 258 {
        return (285, 0);
    }
    let (c, x) = split(ml - 3, 2);
    (257 + c, x)
}

/// Order in which the lengths of the code for code lengths are sent.
const ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
/// Lengths of the fixed codes: 288 for literals and match lengths, then 30 for distances.
fn fixed() -> [u8; 318] {
    std::array::from_fn(|s| [8, 9, 7, 8, 5][[144, 256, 280, 288].iter().filter(|&&e| s >= e).count()])
}
/// (bits, length) of each symbol, for a code with these lengths.
fn codes<const N: usize>(lens: &[u8]) -> [(u16, u8); N] {
    let (mut next, mut out) = ([0u32; 17], [(0, 0); N]);
    // next[l] starts as the number of codes one shorter, and becomes the first code of length l
    lens.iter().for_each(|&l| next[l as usize + 1] += (l > 0) as u32);
    for l in 1..17 {
        next[l] = (next[l] + next[l - 1]) << 1;
    }
    for (o, &l) in out.iter_mut().zip(lens).filter(|(_, l)| **l > 0) {
        let c = &mut next[l as usize];
        *o = (((*c as u16).reverse_bits()) >> (16 - l), l);
        *c += 1;
    }
    out
}
fn deflate(s: &mut Pack, d: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&[0x78, 1]);
    let mut m = Finder::new(&mut s.seen, &mut s.base, d.len(), 15, 32768);
    let mut b = Bits::new(out);
    let mut from = 0;
    loop {
        let to = d.len().min(from + BLOCK);
        s.seqs.clear();
        let (mut lits, mut dists) = ([0u32; 286], [0u32; 30]);
        let rest = m.run::<false>(d, from, to, 0, |at, mut ll, mut ml, off| {
            d[at..at + ll].iter().for_each(|&b| lits[b as usize] += 1);
            while ml > 0 {
                let k = if ml > 258 && ml < 261 { 255 } else { ml.min(258) };
                s.seqs.push(Seq { off: off as u32, ll: ll as u16, ml: k as u16 });
                lits[len_code(k as u32).0] += 1;
                dists[split(off as u32 - 1, 1).0] += 1;
                (ll, ml) = (0, ml - k);
            }
        });
        d[rest..to].iter().for_each(|&b| lits[b as usize] += 1);
        lits[256] = 1;
        deflate_block(&mut b, &d[from..to], &s.seqs, &lits, &dists, to == d.len());
        from = to;
        if to == d.len() {
            break;
        }
    }
    b.end();
    out.extend_from_slice(&adler(d).to_be_bytes());
}
fn deflate_block(b: &mut Bits, d: &[u8], seqs: &[Seq], lits: &[u32; 286], dists: &[u32; 30], last: bool) {
    let mut lens = [0u8; 316];
    huffman(lits, 15, &mut lens[..286]);
    let nl = 257.max(286 - lens[..286].iter().rev().take_while(|l| **l == 0).count());
    let mut dl = [0u8; 30];
    huffman(dists, 15, &mut dl);
    let nd = 1.max(30 - dl.iter().rev().take_while(|l| **l == 0).count());
    lens[nl..nl + nd].copy_from_slice(&dl[..nd]);
    // the lengths themselves, with runs written short: (symbol, extra value, extra bits)
    let (mut runs, mut count) = (Vec::with_capacity(nl + nd), [0u32; 19]);
    let mut rest = &lens[..nl + nd];
    while let Some(&l) = rest.first() {
        let n = rest.iter().take_while(|x| **x == l).count();
        let (r, k) = match (l, n) {
            (0, 11..) => ((18, n.min(138) as u32 - 11, 7), n.min(138)),
            (0, 3..) => ((17, n as u32 - 3, 3), n),
            (1.., 4..) => {
                runs.push((l, 0, 0));
                count[l as usize] += 1;
                ((16, n.min(7) as u32 - 4, 2), n.min(7))
            }
            _ => ((l, 0, 0), 1),
        };
        runs.push(r);
        count[r.0 as usize] += 1;
        rest = &rest[k..];
    }
    let mut cl = [0u8; 19];
    huffman(&count, 7, &mut cl);
    let nc = 4.max(19 - ORDER.iter().rev().take_while(|&&o| cl[o] == 0).count());

    let fix = fixed();
    let size = |l: &[u8], dl: &[u8]| -> u32 { lits.iter().zip(l).map(|(c, &l)| c * l as u32).sum::<u32>() + dists.iter().zip(dl).map(|(c, &l)| c * l as u32).sum::<u32>() };
    let own = 14 + 3 * nc as u32 + runs.iter().map(|r| cl[r.0 as usize] as u32 + r.2).sum::<u32>() + size(&lens[..nl], &dl);
    let (plain, extra) = (size(&fix[..286], &fix[288..]), seqs.iter().map(|s| len_code(s.ml as u32).1 + split(s.off - 1, 1).1).sum::<u32>());
    if own.min(plain) + extra >= d.len() as u32 * 8 + 32 {
        b.put(last as u32, 3);
        b.end();
        let n = d.len() as u16;
        b.out.extend_from_slice(&n.to_le_bytes());
        b.out.extend_from_slice(&(!n).to_le_bytes());
        return b.out.extend_from_slice(d);
    }
    let (lc, dc) = if own < plain {
        b.put(last as u32 | 2 << 1 | (nl as u32 - 257) << 3 | (nd as u32 - 1) << 8 | (nc as u32 - 4) << 13, 17);
        ORDER[..nc].iter().for_each(|&o| b.put(cl[o] as u32, 3));
        let cc = codes::<19>(&cl);
        for (s, v, x) in runs {
            let (c, n) = cc[s as usize];
            b.put(c as u32 | v << n, n as u32 + x);
        }
        (codes::<286>(&lens[..nl]), codes::<30>(&dl))
    } else {
        b.put(last as u32 | 1 << 1, 3);
        (codes::<286>(&fix[..288]), codes::<30>(&fix[288..]))
    };
    let literals = |b: &mut Bits, l: &[u8]| {
        for p in l.chunks(3) {
            p.iter().for_each(|&x| b.add(lc[x as usize].0 as u32, lc[x as usize].1 as u32));
            b.flush();
        }
    };
    let mut at = 0;
    for s in seqs {
        literals(b, &d[at..at + s.ll as usize]);
        at += (s.ll + s.ml) as usize;
        let (k, x) = len_code(s.ml as u32);
        let (c, n) = lc[k];
        b.add(c as u32 | ((s.ml as u32 - 3) & ((1 << x) - 1)) << n, n as u32 + x);
        let (k, x) = split(s.off - 1, 1);
        let (c, n) = dc[k];
        b.put(c as u32 | ((s.off - 1) & ((1 << x) - 1)) << n, n as u32 + x);
    }
    literals(b, &d[at..]);
    b.put(lc[256].0 as u32, lc[256].1 as u32);
}
fn adler(d: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 bytes are the most that can't overflow; the inner sums are laid out for vector code
    for part in d.chunks(5552) {
        let words = part.chunks_exact(16);
        let rest = words.remainder();
        for w in words {
            b += 16 * a + w.iter().zip(0u32..).map(|(&x, i)| x as u32 * (16 - i)).sum::<u32>();
            a += w.iter().map(|&x| x as u32).sum::<u32>();
        }
        for &x in rest {
            a += x as u32;
            b += a;
        }
        (a, b) = (a % 65521, b % 65521);
    }
    b << 16 | a
}

/// What a zlib code stands for, in one word: code length (4 bits), extra bits (4), kind (8), value (16). 0 means no such code.
struct Huff {
    fast: [u32; 2048],
    bits: u32,
    per: [u16; 16],
    syms: [u16; 288],
}
const LITERAL: u32 = 1 << 8;
const END: u32 = 2 << 8;
const BAD: u32 = 3 << 8;
fn word((v, x): (u32, u32), least: u32) -> u32 {
    (v + least) << 16 | x << 4
}
fn lit_word(s: u32) -> u32 {
    match s {
        0..256 => LITERAL | s << 16,
        256 => END,
        257..285 => word(unsplit(s - 257, 2), 3),
        285 => 258 << 16,
        _ => BAD,
    }
}
fn dist_word(s: u32) -> u32 {
    if s < 30 { word(unsplit(s, 1), 1) } else { BAD }
}
impl Huff {
    fn new(bits: u32) -> Huff {
        Huff { fast: [0; 2048], bits, per: [0; 16], syms: [0; 288] }
    }
    fn build(&mut self, lens: &[u8], word: impl Fn(u32) -> u32) -> Option<()> {
        self.per = [0; 16];
        lens.iter().for_each(|&l| self.per[l as usize] += 1);
        let used = lens.len() - self.per[0] as usize;
        self.per[0] = 0;
        let (mut at, mut left) = ([0u16; 17], 1i32);
        for l in 1..16 {
            at[l + 1] = at[l] + self.per[l];
            left = left * 2 - self.per[l] as i32;
            if left < 0 {
                return None;
            }
        }
        // only a code of no or one symbol may leave bit patterns unused
        if left > 0 && used > 0 && (used > 1 || self.per[1] != 1) {
            return None;
        }
        for (s, &l) in lens.iter().enumerate().filter(|(_, l)| **l > 0) {
            self.syms[at[l as usize] as usize] = s as u16;
            at[l as usize] += 1;
        }
        let size = 1 << self.bits;
        self.fast[..size].fill(0);
        let (mut code, mut k) = (0u32, 0);
        for l in 1..=self.bits {
            for _ in 0..self.per[l as usize] {
                let e = word(self.syms[k] as u32) | l;
                self.fast[..size].iter_mut().skip((code.reverse_bits() >> (32 - l)) as usize).step_by(1 << l).for_each(|x| *x = e);
                (code, k) = (code + 1, k + 1);
            }
            code <<= 1;
        }
        Some(())
    }
    /// The word for the code that the bits start with.
    #[inline(always)]
    fn find(&self, acc: u64, word: impl Fn(u32) -> u32) -> Option<u32> {
        let e = self.fast[acc as usize & ((1 << self.bits) - 1) & 2047];
        if e != 0 { Some(e) } else { self.find_long(acc, word) }
    }
    /// Codes too long for the table are rare: walk through the lengths.
    #[cold]
    fn find_long(&self, mut acc: u64, word: impl Fn(u32) -> u32) -> Option<u32> {
        let (mut code, mut first, mut at) = (0i32, 0i32, 0i32);
        for l in 1..16 {
            code |= (acc & 1) as i32;
            acc >>= 1;
            let n = self.per[l] as i32;
            if code - first < n {
                return Some(word(self.syms[(at + code - first) as usize] as u32) | l as u32);
            }
            at += n;
            first = (first + n) << 1;
            code <<= 1;
        }
        None
    }
}
/// Tables for reading zlib. `fixed`: they hold the fixed codes now, so small messages need not build them again.
struct Inflate {
    lit: Huff,
    dist: Huff,
    fixed: bool,
}
impl Default for Inflate {
    fn default() -> Self {
        Inflate { lit: Huff::new(11), dist: Huff::new(9), fixed: false }
    }
}
struct In<'a> {
    d: &'a [u8],
    at: usize,
    acc: u64,
    n: u32,
    /// Zero bytes made up after the end. Fine to look at, not to use.
    pad: u32,
}
impl In<'_> {
    /// Brings at least 56 bits in.
    #[inline(always)]
    fn fill(&mut self) {
        if self.at + 8 <= self.d.len() {
            self.acc |= ld64(self.d, self.at) << self.n;
            self.at += (63 - self.n as usize) >> 3;
            self.n |= 56;
            return;
        }
        while self.n < 56 {
            match self.d.get(self.at) {
                Some(&b) => {
                    self.acc |= (b as u64) << self.n;
                    self.at += 1;
                }
                None => self.pad += 1,
            }
            self.n += 8;
        }
    }
    #[inline(always)]
    fn get(&mut self, k: u32) -> usize {
        let v = self.acc & ((1 << k) - 1);
        self.acc >>= k;
        self.n -= k;
        v as usize
    }
    /// Goes on with whole bytes: returns where the first unread one is.
    fn align(&mut self) -> Option<usize> {
        let at = (self.at + self.pad as usize).checked_sub(self.n as usize / 8).filter(|a| *a <= self.d.len())?;
        (self.at, self.acc, self.n, self.pad) = (at, 0, 0, 0);
        Some(at)
    }
}
fn inflate(t: &mut Inflate, d: &[u8], w: &mut Win) -> Option<()> {
    let head = u16::from_be_bytes(*d.first_chunk()?);
    // deflate with a window of up to 32 KB, no preset dictionary
    if head >> 8 & 15 != 8 || head >> 12 > 7 || head % 31 != 0 || head & 32 != 0 {
        return None;
    }
    let mut b = In { d, at: 2, acc: 0, n: 0, pad: 0 };
    loop {
        b.fill();
        if b.pad * 8 > b.n {
            return None;
        }
        let last = b.get(1);
        match b.get(2) {
            0 => {
                let at = b.align()?;
                let n = d.get(at..at + 4)?;
                let (len, not) = (u16::from_le_bytes([n[0], n[1]]), u16::from_le_bytes([n[2], n[3]]));
                if len != !not {
                    return None;
                }
                w.lit(d, at + 4, len as usize)?;
                b.at = at + 4 + len as usize;
            }
            1 => {
                if !t.fixed {
                    let l = fixed();
                    t.lit.build(&l[..288], lit_word)?;
                    // 30 and 31 are never used but take part in the code
                    t.dist.build(&[5; 32], dist_word)?;
                    t.fixed = true;
                }
                inflate_block(t, &mut b, w)?;
            }
            2 => {
                w.block()?;
                t.fixed = false;
                let (nl, nd, nc) = (257 + b.get(5), 1 + b.get(5), 4 + b.get(4));
                if nl > 286 || nd > 30 {
                    return None;
                }
                let mut cl = [0u8; 19];
                for &o in &ORDER[..nc] {
                    b.fill();
                    cl[o] = b.get(3) as u8;
                }
                t.dist.build(&cl, |s| s << 16)?;
                let (mut lens, mut i) = ([0u8; 316], 0);
                while i < nl + nd {
                    b.fill();
                    let e = t.dist.find(b.acc, |s| s << 16)?;
                    b.get(e & 15);
                    let (l, n) = match e >> 16 {
                        16 => (lens[i.checked_sub(1)?], 3 + b.get(2)),
                        17 => (0, 3 + b.get(3)),
                        18 => (0, 11 + b.get(7)),
                        l => (l as u8, 1),
                    };
                    if i + n > nl + nd {
                        return None;
                    }
                    lens[i..i + n].fill(l);
                    i += n;
                }
                if lens[256] == 0 {
                    return None;
                }
                t.lit.build(&lens[..nl], lit_word)?;
                t.dist.build(&lens[nl..nl + nd], dist_word)?;
                inflate_block(t, &mut b, w)?;
            }
            _ => return None,
        }
        if last == 1 {
            break;
        }
    }
    let at = b.align()?;
    (d[at..] == adler(w.done()).to_be_bytes()).then_some(())
}
fn inflate_block(t: &Inflate, b: &mut In, w: &mut Win) -> Option<()> {
    loop {
        b.fill();
        let mut e = t.lit.find(b.acc, lit_word)?;
        // 56 bits hold three literals, or one length and distance (48)
        for left in [1, 0] {
            if e & 0xF00 != LITERAL {
                break;
            }
            b.get(e & 15);
            w.byte((e >> 16) as u8)?;
            if left == 0 {
                b.fill();
            }
            e = t.lit.find(b.acc, lit_word)?;
        }
        b.fill();
        b.get(e & 15);
        match e & 0xF00 {
            LITERAL => w.byte((e >> 16) as u8)?,
            END => return Some(()),
            BAD => return None,
            _ => {
                let len = (e >> 16) as usize + b.get(e >> 4 & 15);
                let e = t.dist.find(b.acc, dist_word)?;
                b.get(e & 15);
                if e & 0xF00 != 0 {
                    return None;
                }
                let dist = (e >> 16) as usize + b.get(e >> 4 & 15);
                w.copy(dist, len)?;
            }
        }
    }
}

// ---- zstd: what both directions share ----

const MAGIC: u32 = 0xFD2F_B528;
/// Largest number of symbols in an FSE table: the 53 codes of match lengths.
const SYMS: usize = 53;
/// Extra bits of the codes for literal lengths and match lengths, and the first value of each code.
const LL_X: [u8; 36] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const ML_X: [u8; 53] = {
    let (mut x, end) = ([0; 53], [1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]);
    let mut i = 0;
    while i < 21 {
        x[32 + i] = end[i];
        i += 1;
    }
    x
};
const LL_V: [u32; 36] = firsts(&LL_X, 0);
const ML_V: [u32; 53] = firsts(&ML_X, 3);
const fn firsts<const N: usize>(x: &[u8; N], mut v: u32) -> [u32; N] {
    let (mut out, mut i) = ([0; N], 0);
    while i < N {
        out[i] = v;
        v += 1 << x[i];
        i += 1;
    }
    out
}
/// Codes of the short lengths; those of longer ones follow from the highest bit.
const LL_C: [u8; 64] = codes_of(&LL_V, 0);
const ML_C: [u8; 128] = codes_of(&ML_V, 3);
const fn codes_of<const N: usize, const M: usize>(first: &[u32; M], least: u32) -> [u8; N] {
    let (mut out, mut i, mut c) = ([0; N], 0, 0);
    while i < N {
        while c + 1 < M && first[c + 1] <= i as u32 + least {
            c += 1;
        }
        out[i] = c as u8;
        i += 1;
    }
    out
}
/// The predefined distributions for literal lengths, offsets and match lengths, with the log2 of their sum.
const PLAIN: [(&[i16], u32); 3] = [
    (&[4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1], 6),
    (&[1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1], 5),
    (&[1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1, -1, -1], 6),
];
/// Most log2 of the table size that each of the three may have.
const MAX_LOG: [u32; 3] = [9, 8, 9];
/// Which symbol each state of an FSE table stands for. norm adds up to 1 << log, with -1 counting as 1.
fn spread(norm: &[i16], log: u32) -> [u8; 512] {
    let (size, mut out) = (1usize << log, [0; 512]);
    let mut high = size;
    for (s, _) in norm.iter().enumerate().filter(|(_, n)| **n == -1) {
        high -= 1;
        out[high] = s as u8;
    }
    let mut at = 0;
    for (s, &n) in norm.iter().enumerate() {
        for _ in 0..n.max(0) {
            out[at] = s as u8;
            loop {
                at = (at + (size >> 1) + (size >> 3) + 3) & (size - 1);
                if at < high {
                    break;
                }
            }
        }
    }
    out
}

// ---- zstd: reading ----

/// A state of an FSE table: its symbol as first value and extra bits, and the way to the next state.
#[derive(Clone, Copy, Default)]
struct Cell {
    v: u32,
    next: u16,
    nb: u8,
    x: u8,
}
struct Fse {
    cells: [Cell; 512],
    log: u32,
}
impl Fse {
    fn build(&mut self, norm: &[i16], log: u32, value: impl Fn(usize) -> (u32, u8)) {
        let mut seen: [u16; SYMS] = std::array::from_fn(|s| norm.get(s).map_or(0, |n| n.unsigned_abs()));
        for (c, &s) in self.cells[..1 << log].iter_mut().zip(&spread(norm, log)) {
            let n = &mut seen[s as usize];
            let nb = log - n.ilog2();
            let (v, x) = value(s as usize);
            *c = Cell { v, x, nb: nb as u8, next: (*n << nb) - (1 << log) };
            *n += 1;
        }
        self.log = log;
    }
}
/// Reads a distribution of up to max symbols: (norm, log, bytes read).
fn read_norm(d: &[u8], max_log: u32, max: usize) -> Option<([i16; SYMS], u32, usize)> {
    let (mut norm, mut s) = ([0i16; SYMS], 0);
    let log = (*d.first()? & 15) as u32 + 5;
    if log > max_log {
        return None;
    }
    let (mut at, mut left) = (4, 1i32 << log);
    let look = |at: usize| (ld_end(d, at / 8) >> (at % 8)) as i32;
    while left > 0 {
        if s >= max {
            return None;
        }
        // values up to left + 1 are possible: the smaller ones take a bit less
        let bits = (left + 1).ilog2() + 1;
        let (half, short) = ((1 << (bits - 1)) - 1, (1 << bits) - 2 - left);
        let mut v = look(at) & ((1 << bits) - 1);
        at += bits as usize;
        if v & half < short {
            v &= half;
            at -= 1;
        } else if v > half {
            v -= short;
        }
        norm[s] = v as i16 - 1;
        left -= (v - 1).abs();
        s += 1;
        while v == 1 {
            // further symbols that don't occur; 3 means that more follow
            let n = look(at) & 3;
            at += 2;
            s += n as usize;
            if n < 3 {
                break;
            }
            if s > max {
                return None;
            }
        }
    }
    let used = at.div_ceil(8);
    (left == 0 && s <= max && used <= d.len()).then_some((norm, log, used))
}
/// Reads bits from the end of d to its start.
struct Back<'a> {
    d: &'a [u8],
    at: usize,
    acc: u64,
    /// Bits of acc already read. Over 64 means that more was read than there is.
    used: u32,
}
impl<'a> Back<'a> {
    fn new(d: &'a [u8]) -> Option<Back<'a>> {
        // the highest bit set in the last byte marks the end
        let mark = d.last().filter(|b| **b > 0)?.leading_zeros() + 1;
        let at = d.len().saturating_sub(8);
        Some(Back { d, at, acc: ld_end(d, at), used: mark + 8 * 8usize.saturating_sub(d.len()) as u32 })
    }
    /// Makes 57 bits ready, or all that is left.
    #[inline(always)]
    fn fill(&mut self) {
        let k = (self.used as usize / 8).min(self.at);
        if k > 0 {
            self.at -= k;
            self.used -= 8 * k as u32;
            self.acc = ld64(self.d, self.at);
        }
    }
    #[inline(always)]
    fn get(&mut self, k: u32) -> usize {
        let v = self.peek(self.used, k);
        self.used += k;
        v
    }
    /// The k bits that follow when `used` are read.
    #[inline(always)]
    fn peek(&self, used: u32, k: u32) -> usize {
        ((self.acc << (used & 63)) >> 1 >> (63 - k)) as usize
    }
    fn done(&self) -> Option<()> {
        (self.at == 0 && self.used == 64).then_some(())
    }
}
/// The next n bytes (at most 8) as a number.
fn take(d: &mut &[u8], n: usize) -> Option<u64> {
    let (a, b) = d.split_at_checked(n)?;
    *d = b;
    Some(ld_end(a, 0))
}
/// The distance an offset value stands for: 1 to 3 pick one of the last three distances, which are brought up to date.
#[inline(always)]
fn distance(reps: &mut [usize; 3], v: usize, ll: usize) -> usize {
    // looked up instead of decided, as nobody can foresee which it is
    let [a, b, c] = *reps;
    let k = std::hint::select_unpredictable(v > 3, 4, v.wrapping_sub(1) + (ll == 0) as usize);
    let off = [a, b, c, a - 1, v.wrapping_sub(3)][k.min(4)];
    *reps = [off, std::hint::select_unpredictable(k > 0, a, b), std::hint::select_unpredictable(k > 1, b, c)];
    off
}
/// Tables of the last blocks, which later blocks of a frame may use again.
struct Unzstd {
    fse: [Fse; 3],
    /// The table can be repeated in this frame.
    set: [bool; 3],
    /// The table holds the predefined distribution, whichever message that was for.
    plain: [bool; 3],
    /// Huffman code, by the next 11 bits, however long its longest code is: length and, from bit 8, symbol.
    huff: [u16; 2048],
    /// There is one.
    has_huff: bool,
    weights: Fse,
    lits: Vec<u8>,
}
impl Default for Unzstd {
    fn default() -> Self {
        let fse = || Fse { cells: [Cell::default(); 512], log: 0 };
        Unzstd { fse: [fse(), fse(), fse()], set: [false; 3], plain: [false; 3], huff: [0; 2048], has_huff: false, weights: fse(), lits: vec![] }
    }
}
impl Unzstd {
    fn run(&mut self, mut d: &[u8], w: &mut Win) -> Option<()> {
        while !d.is_empty() {
            let magic = u32::from_le_bytes(*d.first_chunk()?);
            d = &d[4..];
            if magic & !15 == 0x184D_2A50 {
                let n = u32::from_le_bytes(*d.first_chunk()?) as usize;
                d = d[4..].get(n..)?;
            } else if magic == MAGIC {
                d = self.frame(d, w)?;
            } else {
                return None;
            }
        }
        Some(())
    }
    /// Reads a frame after its magic number and returns what follows it.
    fn frame<'a>(&mut self, mut d: &'a [u8], w: &mut Win) -> Option<&'a [u8]> {
        let flags = take(&mut d, 1)? as usize;
        let single = flags >> 5 & 1;
        // The window size is of no interest: matches may reach all of the frame, which is no larger than we expect.
        take(&mut d, 1 - single)?;
        let dict = take(&mut d, [0, 1, 2, 4][flags & 3])?;
        let n = [single, 2, 4, 8][flags >> 6];
        let size = take(&mut d, n)? + if n == 2 { 256 } else { 0 };
        if flags & 8 != 0 || dict != 0 || n > 0 && size > w.room() as u64 {
            return None;
        }
        w.from = w.n;
        (self.set, self.has_huff) = ([false; 3], false);
        let mut reps = [1, 4, 8];
        loop {
            let head = take(&mut d, 3)? as usize;
            let len = head >> 3;
            match head >> 1 & 3 {
                0 => {
                    let (a, b) = d.split_at_checked(len)?;
                    w.lit(a, 0, len)?;
                    d = b;
                }
                1 => {
                    w.fill(*d.first()?, len)?;
                    d = &d[1..];
                }
                2 => {
                    let (a, b) = d.split_at_checked(len)?;
                    self.block(a, w, &mut reps)?;
                    d = b;
                }
                _ => return None,
            }
            if head & 1 == 1 {
                break;
            }
        }
        if n > 0 && size != w.done().len() as u64 || flags & 4 != 0 && take(&mut d, 4)? != crate::hash::xxh64(w.done()) & 0xFFFF_FFFF {
            return None;
        }
        Some(d)
    }
    /// Reads a compressed block: literals, then the sequences that place them among matches.
    fn block(&mut self, d: &[u8], w: &mut Win, reps: &mut [usize; 3]) -> Option<()> {
        w.block()?;
        let (used, start, len) = self.literals(d, w.room())?;
        let (lits, mut at) = if let Some(at) = start { (&d[..used], at) } else { (&self.lits[..], 0) };
        let end = at + len;
        let mut d = &d[used..];
        let n = match take(&mut d, 1)? as usize {
            n @ 0..128 => n,
            255 => take(&mut d, 2)? as usize + 0x7F00,
            n => (n - 128) << 8 | take(&mut d, 1)? as usize,
        };
        if n == 0 {
            return if d.is_empty() { w.lit(lits, at, len) } else { None };
        }
        let modes = take(&mut d, 1)?;
        if modes & 3 != 0 {
            return None;
        }
        for t in 0..3 {
            let value = |s: usize| match t {
                0 => (LL_V[s], LL_X[s]),
                1 => (1 << s, s as u8),
                _ => (ML_V[s], ML_X[s]),
            };
            let (max, f) = ([LL_V.len(), 32, ML_V.len()][t], &mut self.fse[t]);
            let mode = modes >> (6 - 2 * t) & 3;
            match mode {
                0 if self.plain[t] => {}
                0 => f.build(PLAIN[t].0, PLAIN[t].1, value),
                1 => {
                    let (v, x) = value(take(&mut d, 1).filter(|s| *s < max as u64)? as usize);
                    f.cells[0] = Cell { v, x, next: 0, nb: 0 };
                    f.log = 0;
                }
                2 => {
                    let (norm, log, used) = read_norm(d, MAX_LOG[t], max)?;
                    f.build(&norm, log, value);
                    d = &d[used..];
                }
                _ if self.set[t] => continue,
                _ => return None,
            }
            (self.plain[t], self.set[t]) = (mode == 0, true);
        }
        let mut b = Back::new(d)?;
        at = place(&self.fse, &mut b, n, lits, at, end, w, reps)?;
        b.done()?;
        w.lit(lits, at, end - at)
    }
    /// Reads the literals of a block. Returns the bytes used and the number of literals, which are
    /// in d at the start given, or else in self.lits.
    fn literals(&mut self, d: &[u8], room: usize) -> Option<(usize, Option<usize>, usize)> {
        let (b, form) = (ld_end(d, 0) as usize, *d.first()? >> 2 & 3);
        if b & 2 == 0 {
            let (h, len) = match form {
                1 => (2, b >> 4 & 0xFFF),
                3 => (3, b >> 4 & 0xF_FFFF),
                _ => (1, b >> 3 & 31),
            };
            if len > room {
                return None;
            }
            if b & 1 == 0 {
                return (h + len <= d.len()).then_some((h + len, Some(h), len));
            }
            let x = *d.get(h)?;
            self.space(len)?.fill(x);
            return Some((h + 1, None, len));
        }
        let (h, k) = [(3, 10), (3, 10), (4, 14), (5, 18)][form as usize];
        let (len, packed) = (b >> 4 & ((1 << k) - 1), b >> (4 + k) & ((1 << k) - 1));
        let mut s = d.get(h..h + packed)?;
        if len == 0 || len > room {
            return None;
        }
        if b & 1 == 0 {
            s = &s[self.tree(s)?..];
        }
        if !self.has_huff {
            return None;
        }
        let huff = self.huff;
        let out = self.space(len)?;
        if form == 0 {
            unhuff([Back::new(s)?], [out], &huff)?;
        } else {
            let (jump, mut s) = s.split_at_checked(6)?;
            let mut part = |i: usize| {
                let (a, b) = s.split_at_checked(ld_end(jump, 2 * i) as u16 as usize)?;
                s = b;
                Back::new(a)
            };
            let (b0, b1, b2) = (part(0)?, part(1)?, part(2)?);
            let each = len.div_ceil(4);
            let (o0, out) = out.split_at_mut_checked(each)?;
            let (o1, out) = out.split_at_mut_checked(each)?;
            let (o2, o3) = out.split_at_mut_checked(each)?;
            unhuff([b0, b1, b2, Back::new(s)?], [o0, o1, o2, o3], &huff)?;
        }
        Some((h + packed, None, len))
    }
    /// The first n bytes of self.lits, and some more behind them for short copies.
    fn space(&mut self, n: usize) -> Option<&mut [u8]> {
        if n > 128 << 10 {
            return None;
        }
        if self.lits.len() < n + SLACK {
            self.lits.resize(n + SLACK, 0);
        }
        Some(&mut self.lits[..n])
    }
    /// Reads the description of a Huffman code and returns its size. Each symbol up to the last but
    /// one has a weight: how many bits its code is shorter than the longest, plus 1, or 0 if unused.
    fn tree(&mut self, d: &[u8]) -> Option<usize> {
        let (h, mut weight, mut n) = (*d.first()? as usize, [0u8; 256], 0);
        let used = if h >= 128 {
            n = h - 127;
            let d = d.get(1..1 + n.div_ceil(2))?;
            (0..n).for_each(|i| weight[i] = if i % 2 == 0 { d[i / 2] >> 4 } else { d[i / 2] & 15 });
            1 + d.len()
        } else {
            let d = d.get(1..1 + h)?;
            let (norm, log, used) = read_norm(d, 6, 12)?;
            self.weights.build(&norm, log, |s| (s as u32, 0));
            let mut b = Back::new(&d[used..])?;
            // two states take turns until one finds too few bits left; then the other has the last symbol
            let mut state = [b.get(log), b.get(log)];
            loop {
                let c = self.weights.cells[state[n & 1] & 511];
                *weight[..255].get_mut(n)? = c.v as u8;
                n += 1;
                b.fill();
                state[(n - 1) & 1] = c.next as usize + b.get(c.nb as u32);
                if b.used > 64 {
                    *weight[..255].get_mut(n)? = self.weights.cells[state[n & 1] & 511].v as u8;
                    n += 1;
                    break;
                }
            }
            1 + h
        };
        // the last weight is what brings the sum to a power of two
        let sum: u32 = weight[..n].iter().map(|w| 1 << w >> 1).sum();
        let log = sum.checked_ilog2()? + 1;
        let rest = (1 << log) - sum;
        if log > 11 || !rest.is_power_of_two() {
            return None;
        }
        weight[n] = rest.ilog2() as u8 + 1;
        let mut at = [0usize; 14];
        weight[..=n].iter().for_each(|&w| at[w as usize + 1] += 1 << w >> 1);
        (1..14).for_each(|w| at[w] += at[w - 1]);
        for (s, &w) in weight[..=n].iter().enumerate().filter(|(_, w)| **w > 0) {
            let (at, n) = (&mut at[w as usize], 1 << (w - 1));
            let wide = 11 - log;
            self.huff[*at << wide..(*at + n) << wide].fill((s as u16) << 8 | (log as u16 + 1 - w as u16));
            *at += n;
        }
        self.has_huff = true;
        Some(used)
    }
}
/// Most work here is shifts by a changing number of bits, which processors since about 2013 do in one step instead of three. The
/// two loops that do the most are there twice, built from the same source with and without that.
#[cfg(target_arch = "x86_64")]
fn can_shift() -> bool {
    #[cfg(test)]
    if tests::PLAIN_SHIFTS.get() {
        return false;
    }
    is_x86_feature_detected!("bmi1") && is_x86_feature_detected!("bmi2")
}
/// Reads n sequences: literals from lits[at..end], each time followed by a match. Returns where the literals left start.
#[allow(clippy::too_many_arguments)]
fn place(fse: &[Fse; 3], from: &mut Back, n: usize, lits: &[u8], at: usize, end: usize, w: &mut Win, reps: &mut [usize; 3]) -> Option<usize> {
    #[cfg(target_arch = "x86_64")]
    if can_shift() {
        // SAFETY: the processor has what the function is built for.
        return unsafe { place_shift(fse, from, n, lits, at, end, w, reps) };
    }
    place_with(fse, from, n, lits, at, end, w, reps)
}
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn place_with(fse: &[Fse; 3], from: &mut Back, n: usize, lits: &[u8], mut at: usize, end: usize, w: &mut Win, reps: &mut [usize; 3]) -> Option<usize> {
    let [lt, ot, mt] = fse;
    // Copies of its own, which can stay in registers.
    let (mut b, mut r) = (Back { ..*from }, *reps);
    let (mut l, mut o, mut m) = (b.get(lt.log), b.get(ot.log), b.get(mt.log));
    for left in (0..n).rev() {
        let (lc, oc, mc) = (lt.cells[l & 511], ot.cells[o & 511], mt.cells[m & 511]);
        b.fill();
        let (v, ml, ll);
        let extra = oc.x as u32 + mc.x as u32 + lc.x as u32;
        if extra <= 30 && left > 0 {
            // All six come from the bits that are there, each from its own place: none has to wait for the one before.
            let (p0, p1) = (b.used, b.used + oc.x as u32);
            let p2 = b.used + extra;
            let (p3, p4) = (p2 + lc.nb as u32, p2 + (lc.nb as u32 + mc.nb as u32));
            v = oc.v as usize + b.peek(p0, oc.x as u32);
            ml = mc.v as usize + b.peek(p1, mc.x as u32);
            ll = lc.v as usize + b.peek(p2 - lc.x as u32, lc.x as u32);
            l = lc.next as usize + b.peek(p2, lc.nb as u32);
            m = mc.next as usize + b.peek(p3, mc.nb as u32);
            o = oc.next as usize + b.peek(p4, oc.nb as u32);
            b.used = p4 + oc.nb as u32;
        } else {
            v = oc.v as usize + b.get(oc.x as u32);
            ml = mc.v as usize + b.get(mc.x as u32);
            b.fill(); // the states take up to 26 of the 57 bits
            ll = lc.v as usize + b.get(lc.x as u32);
            if left > 0 {
                l = lc.next as usize + b.get(lc.nb as u32);
                m = mc.next as usize + b.get(mc.nb as u32);
                o = oc.next as usize + b.get(oc.nb as u32);
            }
        }
        if ll > end - at {
            return None;
        }
        let dist = distance(&mut r, v, ll);
        // Nearly all are like this: few literals, and a match that doesn't overlap itself within 16 bytes. All is checked at once.
        if (ll <= 16) & (at + 16 <= lits.len()) & (dist >= 16) & (dist <= w.n - w.from + ll) & (ll + ml <= w.size - w.n) {
            // SAFETY: lits holds 16 bytes at `at`, the match starts within what is written, 16 bytes or more before its copy, and
            // the target has room for ll + ml + SLACK.
            unsafe {
                std::ptr::copy_nonoverlapping(lits.as_ptr().add(at), w.p.add(w.n), 16);
                let t = w.p.add(w.n + ll);
                std::ptr::copy_nonoverlapping(t.sub(dist), t, 16);
                let mut k = 16;
                while k < ml {
                    std::ptr::copy_nonoverlapping(t.add(k).sub(dist), t.add(k), 16);
                    k += 16;
                }
            }
            w.n += ll + ml;
        } else {
            w.lit(lits, at, ll)?;
            w.copy(dist, ml)?;
        }
        at += ll;
    }
    (*from, *reps) = (b, r);
    Some(at)
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi1,bmi2")]
#[allow(clippy::too_many_arguments)]
fn place_shift(fse: &[Fse; 3], from: &mut Back, n: usize, lits: &[u8], at: usize, end: usize, w: &mut Win, reps: &mut [usize; 3]) -> Option<usize> {
    place_with(fse, from, n, lits, at, end, w, reps)
}
fn unhuff<const N: usize>(b: [Back; N], out: [&mut [u8]; N], huff: &[u16; 2048]) -> Option<()> {
    #[cfg(target_arch = "x86_64")]
    if can_shift() {
        // SAFETY: the processor has what the function is built for.
        return unsafe { unhuff_shift(b, out, huff) };
    }
    unhuff_with(b, out, huff)
}
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "bmi1,bmi2")]
fn unhuff_shift<const N: usize>(b: [Back; N], out: [&mut [u8]; N], huff: &[u16; 2048]) -> Option<()> {
    unhuff_with(b, out, huff)
}
/// Reads N Huffman streams side by side, which keeps more of the processor busy than one after the other.
#[inline(always)]
fn unhuff_with<const N: usize>(mut b: [Back; N], mut out: [&mut [u8]; N], huff: &[u16; 2048]) -> Option<()> {
    let rounds = out.iter().map(|o| o.len()).min()? / 5;
    let to = out.each_mut().map(|o| o.as_mut_ptr());
    for r in 0..rounds {
        // the bits that come next, from the highest on
        let mut next: [u64; N] = std::array::from_fn(|s| {
            b[s].fill();
            b[s].acc << (b[s].used & 63)
        });
        for k in 0..5 {
            for s in 0..N {
                let e = huff[(next[s] >> 53) as usize];
                next[s] <<= e & 63;
                b[s].used += (e & 255) as u32;
                // SAFETY: each output holds 5 bytes for each round.
                unsafe { *to[s].add(r * 5 + k) = (e >> 8) as u8 };
            }
        }
    }
    for (b, out) in b.iter_mut().zip(out) {
        for x in &mut out[rounds * 5..] {
            b.fill();
            let e = huff[(b.acc << (b.used & 63) >> 53) as usize];
            b.used += (e & 255) as u32;
            *x = (e >> 8) as u8;
        }
        b.done()?;
    }
    Some(())
}
// ---- zstd: writing ----

/// Turns symbols into bits, last symbol first, for an FSE table.
struct Enc {
    next: [u16; 512],
    /// For each symbol: where its states start in next, and a number that gives the bits to write when added to the state.
    sym: [(i32, u32); SYMS],
    log: u32,
}
impl Enc {
    fn new(norm: &[i16], log: u32) -> Enc {
        let mut e = Enc { next: [0; 512], sym: [(0, 0); SYMS], log };
        let (size, mut at, mut sum) = (1usize << log, [0usize; SYMS], 0);
        for (s, n) in norm.iter().map(|n| n.unsigned_abs() as u32).enumerate().filter(|(_, n)| *n > 0) {
            let most = log - if n > 1 { (n - 1).ilog2() } else { 0 };
            at[s] = sum;
            e.sym[s] = (sum as i32 - n as i32, (most << 16).wrapping_sub(n << most));
            sum += n as usize;
        }
        for (i, &s) in spread(norm, log)[..size].iter().enumerate() {
            e.next[at[s as usize]] = (size + i) as u16;
            at[s as usize] += 1;
        }
        e
    }
    /// The state that says s without having written anything.
    fn first(&self, s: usize) -> u32 {
        let (at, bits) = self.sym[s];
        let nb = bits.wrapping_add(1 << 15) >> 16;
        self.next[(((nb << 16).wrapping_sub(bits) >> nb) as i32 + at) as usize] as u32
    }
    #[inline(always)]
    fn put(&self, b: &mut Bits, state: &mut u32, s: usize) {
        let (at, bits) = self.sym[s];
        let nb = state.wrapping_add(bits) >> 16;
        b.add(*state & ((1 << nb) - 1), nb);
        *state = self.next[((*state >> nb) as i32 + at) as usize & 511] as u32;
    }
    fn last(&self, b: &mut Bits, state: u32) {
        b.put(state & ((1 << self.log) - 1), self.log);
    }
}
/// Scales counts to a sum of 1 << log, keeping at least 1 for what occurs.
fn scale(count: &[u32], total: u32, max_log: u32) -> ([i16; SYMS], u32) {
    let last = count.iter().rposition(|c| *c > 0).unwrap_or(0) as u32;
    let least = (total.ilog2() + 1).min(last.max(1).ilog2() + 2);
    let log = ((total - 1).max(1).ilog2().saturating_sub(2)).max(least).clamp(5, max_log);
    let (mut norm, mut left) = ([0i16; SYMS], 1i32 << log);
    for (n, &c) in norm.iter_mut().zip(count).filter(|(_, c)| **c > 0) {
        *n = ((c << log) + total / 2).checked_div(total).unwrap().max(1) as i16;
        left -= *n as i32;
    }
    // rounding is made up for where it matters least: by the most frequent
    while left != 0 {
        let top = norm.iter_mut().max().unwrap();
        let k = if left > 0 { left } else { -1 };
        *top += k as i16;
        left -= k;
    }
    (norm, log)
}
fn write_norm(b: &mut Bits, norm: &[i16], log: u32) {
    b.put(log - 5, 4);
    let (mut left, mut s) = (1i32 << log, 0);
    while left > 0 {
        let n = norm[s] as i32;
        let bits = (left + 1).ilog2() + 1;
        let (half, short) = ((1 << (bits - 1)) - 1, (1 << bits) - 2 - left);
        let v = n + 1;
        if v < short {
            b.put(v as u32, bits - 1);
        } else {
            b.put((if v > half { v + short } else { v }) as u32, bits);
        }
        left -= n.abs();
        s += 1;
        if n == 0 {
            let mut more = norm[s..].iter().take_while(|n| **n == 0).count();
            s += more;
            while more >= 3 {
                b.put(3, 2);
                more -= 3;
            }
            b.put(more as u32, 2);
        }
    }
}
/// Splits d[from..to] into matches and the literals between them, and returns the last distance. A function by itself, so that
/// its loop has all registers to itself.
#[inline(never)]
fn seek(m: &mut Finder, d: &[u8], from: usize, to: usize, mut rep: usize, seqs: &mut Vec<Seq>, lits: &mut Vec<u8>) -> usize {
    seqs.clear();
    lits.clear();
    // no match is shorter than 4 bytes, and push() writes up to 16
    seqs.reserve((to - from) / 4 + 1);
    lits.reserve(to - from + 16);
    let rest = m.run::<true>(d, from, to, rep, |at, ll, ml, off| {
        push(lits, d, at, ll);
        seqs.push(Seq { off: off as u32, ll: ll as u16, ml: ml as u16 });
        rep = off;
    });
    lits.extend_from_slice(&d[rest..to]);
    rep
}
fn zstd(s: &mut Pack, d: &[u8], out: &mut Vec<u8>) {
    if s.plain.is_empty() {
        s.plain = PLAIN.iter().map(|(n, log)| Enc::new(n, *log)).collect();
    }
    out.extend_from_slice(&MAGIC.to_le_bytes());
    // one segment: the size stands for the window as well
    let n = d.len();
    match n {
        0..256 => out.extend_from_slice(&[0x20, n as u8]),
        256..65792 => out.extend_from_slice(&[0x60, (n - 256) as u8, ((n - 256) >> 8) as u8]),
        _ => {
            out.push(0xA0);
            out.extend_from_slice(&(n as u32).to_le_bytes());
        }
    }
    let mut m = Finder::new(&mut s.seen, &mut s.base, n, 17, usize::MAX);
    let (mut from, mut reps, mut rep) = (0, [1, 4, 8], 0);
    loop {
        let to = n.min(from + BLOCK);
        rep = seek(&mut m, d, from, to, rep, &mut s.seqs, &mut s.lits);
        let (head, old) = (out.len(), reps);
        out.extend_from_slice(&[0; 3]);
        write_literals(&s.lits, out);
        write_seqs(&mut s.seqs, &mut reps, &s.plain, out);
        let mut size = out.len() - head - 3;
        let mut kind = 2;
        if size >= to - from {
            out.truncate(head + 3);
            out.extend_from_slice(&d[from..to]);
            (size, kind, reps) = (to - from, 0, old);
        }
        let h = (size << 3 | kind << 1 | (to == n) as usize) as u32;
        out[head..head + 3].copy_from_slice(&h.to_le_bytes()[..3]);
        from = to;
        if to == n {
            break;
        }
    }
}
fn write_literals(l: &[u8], out: &mut Vec<u8>) {
    let n = l.len();
    let head = out.len();
    if n >= 64 && write_huffman(l, out).is_some() {
        return;
    }
    out.truncate(head);
    let same = n > 3 && l.iter().all(|b| *b == l[0]);
    let kind = same as u32;
    match n {
        0..32 => out.push((kind | (n as u32) << 3) as u8),
        32..4096 => out.extend_from_slice(&(kind | 1 << 2 | (n as u32) << 4).to_le_bytes()[..2]),
        _ => out.extend_from_slice(&(kind | 3 << 2 | (n as u32) << 4).to_le_bytes()[..3]),
    }
    out.extend_from_slice(if same { &l[..1] } else { l });
}
/// None when it doesn't pay: the caller then drops what was written.
fn write_huffman(l: &[u8], out: &mut Vec<u8>) -> Option<()> {
    let (n, head) = (l.len(), out.len());
    let mut count = [0u32; 256];
    l.iter().for_each(|&b| count[b as usize] += 1);
    let mut lens = [0u8; 256];
    huffman(&count, 11, &mut lens);
    let bits: u32 = count.iter().zip(&lens).map(|(c, &l)| c * l as u32).sum();
    let log = *lens.iter().max()? as u32;
    if bits as usize / 8 + 16 > n - n / 32 || log < 2 && count.contains(&(n as u32)) {
        return None;
    }
    let (h, k, form) = match n {
        0..256 => (3, 10, 0),
        256..1024 => (3, 10, 1),
        1024..16384 => (4, 14, 2),
        _ => (5, 18, 3),
    };
    out.resize(head + h, 0);
    write_tree(&lens, log, out)?;
    // codes count up from the longest, by symbol within a length
    let (mut code, mut at) = ([(0u16, 0u8); 256], 0);
    for l in (1..=log).rev() {
        for s in (0..256).filter(|&s| lens[s] as u32 == l) {
            code[s] = ((at >> (log - l)) as u16, l as u8);
            at += 1 << (log - l);
        }
    }
    let jump = out.len();
    if form > 0 {
        out.extend_from_slice(&[0; 6]);
    }
    for (i, part) in l.chunks(if form > 0 { n.div_ceil(4) } else { n }).enumerate() {
        let start = out.len();
        let mut b = Bits::new(out);
        for p in part.rchunks(5) {
            p.iter().rev().for_each(|&x| b.add(code[x as usize].0 as u32, code[x as usize].1 as u32));
            b.flush();
        }
        b.put(1, 1);
        b.end();
        let size = (out.len() - start) as u16;
        if i < 3 && form > 0 {
            out[jump + 2 * i..jump + 2 * i + 2].copy_from_slice(&size.to_le_bytes());
        }
    }
    let packed = out.len() - head - h;
    let v = 2 | form << 2 | (n as u64) << 4 | (packed as u64) << (4 + k);
    out[head..head + h].copy_from_slice(&v.to_le_bytes()[..h]);
    (packed + h < n).then_some(())
}
fn write_tree(lens: &[u8; 256], log: u32, out: &mut Vec<u8>) -> Option<()> {
    let n = lens.iter().rposition(|l| *l > 0)?;
    let weight = lens.map(|l| if l > 0 { log as u8 + 1 - l } else { 0 });
    let (weight, head) = (&weight[..n], out.len());
    let mut count = [0u32; 12];
    weight.iter().for_each(|&w| count[w as usize] += 1);
    if n > 2 && !count.contains(&(n as u32)) {
        let (norm, log) = scale(&count, n as u32, 6);
        out.push(0);
        let mut b = Bits::new(out);
        write_norm(&mut b, &norm, log);
        b.end();
        let (e, mut state) = (Enc::new(&norm, log), [0; 2]);
        for (i, &w) in weight.iter().enumerate().rev() {
            if i + 2 >= n {
                state[i & 1] = e.first(w as usize);
            } else {
                e.put(&mut b, &mut state[i & 1], w as usize);
                b.flush();
            }
        }
        e.last(&mut b, state[1]);
        e.last(&mut b, state[0]);
        b.put(1, 1);
        b.end();
        let size = out.len() - head - 1;
        if size < 128 && (size < n.div_ceil(2) || n > 128) {
            out[head] = size as u8;
            return Some(());
        }
        out.truncate(head);
    }
    if n > 128 {
        return None;
    }
    out.push(127 + n as u8);
    out.extend(weight.chunks(2).map(|p| p[0] << 4 | p.get(1).unwrap_or(&0)));
    Some(())
}
fn ll_code(v: u32) -> usize {
    if v < 64 { LL_C[v as usize] as usize } else { v.ilog2() as usize + 19 }
}
fn ml_code(ml: u32) -> usize {
    if ml < 131 { ML_C[ml as usize - 3] as usize } else { (ml - 3).ilog2() as usize + 36 }
}
/// Writes the sequences. Their offsets become offset values on the way.
fn write_seqs(seqs: &mut [Seq], reps: &mut [usize; 3], plain: &[Enc], out: &mut Vec<u8>) {
    let n = seqs.len();
    match n {
        0..128 => out.push(n as u8),
        128..0x7F00 => out.extend_from_slice(&[(n >> 8) as u8 + 128, n as u8]),
        _ => out.extend_from_slice(&[255, (n - 0x7F00) as u8, ((n - 0x7F00) >> 8) as u8]),
    }
    if n == 0 {
        return;
    }
    let mut count = [[0u32; SYMS]; 3];
    for s in seqs.iter_mut() {
        // the opposite of distance(), with nothing to jump over: which of the last distances it is can't be foreseen
        let (ll, off, [a, b, c]) = (s.ll as usize, s.off as usize, *reps);
        let near = if ll > 0 { [a, b, c] } else { [b, c, a - 1] };
        let mut v = off + 3;
        for k in [2, 1, 0] {
            v = std::hint::select_unpredictable(near[k] == off, k + 1, v);
        }
        let first = ll > 0 && off == a;
        *reps = [off, std::hint::select_unpredictable(first, b, a), std::hint::select_unpredictable(first | (off == b), c, b)];
        s.off = v as u32;
        count[0][ll_code(ll as u32)] += 1;
        count[1][s.off.ilog2() as usize] += 1;
        count[2][ml_code(s.ml as u32)] += 1;
    }
    let modes = out.len();
    out.push(0);
    let own: [Option<Enc>; 3] = std::array::from_fn(|t| {
        let (enc, mode) = pick_table(&count[t], n as u32, t, out)?;
        out[modes] |= mode << (6 - 2 * t);
        Some(enc)
    });
    let [lt, ot, mt] = std::array::from_fn(|t| own[t].as_ref().unwrap_or(&plain[t]));
    let mut b = Bits::new(out);
    let mut states = None;
    for s in seqs.iter().rev() {
        let (ll, ml) = (s.ll as u32, s.ml as u32);
        let (lc, oc, mc) = (ll_code(ll), s.off.ilog2(), ml_code(ml));
        if let Some((l, o, m)) = &mut states {
            ot.put(&mut b, o, oc as usize);
            mt.put(&mut b, m, mc);
            lt.put(&mut b, l, lc);
        } else {
            states = Some((lt.first(lc), ot.first(oc as usize), mt.first(mc)));
        }
        b.add(ll - LL_V[lc], LL_X[lc] as u32);
        b.flush(); // 26 bits of states and 16 here, then up to 16 and 26
        b.add(ml - ML_V[mc], ML_X[mc] as u32);
        b.put(s.off - (1 << oc), oc);
    }
    if let Some((l, o, m)) = states {
        mt.last(&mut b, m);
        ot.last(&mut b, o);
        lt.last(&mut b, l);
    }
    b.put(1, 1);
    b.end();
}
/// Writes a table made for these counts when that is shorter than using the predefined one.
fn pick_table(count: &[u32; SYMS], total: u32, t: usize, out: &mut Vec<u8>) -> Option<(Enc, u8)> {
    let cost = |norm: &[i16], log: u32| -> f32 { count.iter().zip(norm).filter(|(c, _)| **c > 0).map(|(&c, n)| c as f32 * (log as f32 - (n.unsigned_abs() as f32).log2())).sum() };
    let plain = cost(PLAIN[t].0, PLAIN[t].1);
    if let Some(s) = count.iter().position(|c| *c == total) {
        if plain <= 8.0 {
            return None;
        }
        out.push(s as u8);
        return Some((Enc::new(&std::array::from_fn::<_, SYMS, _>(|i| (i == s) as i16), 0), 1));
    }
    if total < 16 {
        return None;
    }
    let head = out.len();
    let (norm, log) = scale(count, total, MAX_LOG[t]);
    let mut b = Bits::new(out);
    write_norm(&mut b, &norm, log);
    b.end();
    if cost(&norm, log) + 8.0 * (out.len() - head) as f32 >= plain {
        out.truncate(head);
        return None;
    }
    Some((Enc::new(&norm, log), 2))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell as Flag;
    thread_local! {
        /// Read as a processor without the faster shifts does.
        pub static PLAIN_SHIFTS: Flag<bool> = const { Flag::new(false) };
    }
    /// A zstd frame of one raw block that carries its checksum.
    #[test]
    fn a_frame_with_a_checksum_is_checked() {
        for text in [b"hello".as_slice(), &[7; 200]] {
            let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x24, text.len() as u8];
            frame.extend_from_slice(&((text.len() as u32) << 3 | 1).to_le_bytes()[..3]);
            frame.extend_from_slice(text);
            frame.extend_from_slice(&(crate::hash::xxh64(text) as u32).to_le_bytes());
            let mut out = vec![];
            assert!(expand(3, &frame, text.len(), &mut out) && out == text);
            *frame.last_mut().unwrap() ^= 1;
            assert!(!expand(3, &frame, text.len(), &mut vec![]));
        }
    }
    use std::time::{Duration, Instant};
    /// Repeatable random numbers.
    struct Rnd(u32);
    impl Rnd {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(1103515245).wrapping_add(12345) & 0x7FFF_FFFF;
            (self.0 >> 8) as usize % n
        }
        fn bytes(&mut self, n: usize, kinds: usize) -> Vec<u8> {
            (0..n).map(|_| self.next(kinds) as u8).collect()
        }
    }
    const WORDS: [&str; 16] = ["name", "city", "score", "tags", "order", "alpha", "beta", "gamma", "true", "null", "Berlin", "Paris", "2024", "item", "price", "9.99"];
    /// The same bytes that the script which made the vectors below fed to the reference implementations.
    fn text(n: usize, seed: u32) -> Vec<u8> {
        let (mut r, mut o) = (Rnd(seed), vec![]);
        while o.len() < n {
            r.next(1);
            let x = r.0 as usize;
            o.extend_from_slice(WORDS[x >> 16 & 15].as_bytes());
            o.extend_from_slice(if x >> 20 & 1 == 1 { b"\": " } else { b", " });
            if x >> 21 & 7 == 0 {
                o.push((x >> 8) as u8);
            }
        }
        o.truncate(n);
        o
    }
    /// Documents with ids, numbers and words, as a driver would send them.
    fn docs(n: usize, r: &mut Rnd) -> Vec<u8> {
        let mut o = vec![];
        while o.len() < n {
            let start = o.len();
            o.extend_from_slice(b"\0\0\0\0\x07_id\0\x65\x53\xf1\x00abcde");
            o.extend_from_slice(&(start as u32).to_be_bytes()[1..]);
            o.extend_from_slice(b"\x01score\0");
            o.extend_from_slice(&(r.next(1 << 23) as f64 / 7.0).to_le_bytes());
            o.extend_from_slice(b"\x10n\0");
            o.extend_from_slice(&(r.next(1000) as u32).to_le_bytes());
            let about = text(r.next(60) + 5, r.0);
            o.extend_from_slice(b"\x02about\0");
            o.extend_from_slice(&(about.len() as u32 + 1).to_le_bytes());
            o.extend_from_slice(&about);
            o.extend_from_slice(&[0, 0]);
            let len = (o.len() - start) as u32;
            o[start..start + 4].copy_from_slice(&len.to_le_bytes());
        }
        o.truncate(n);
        o
    }
    fn samples() -> Vec<Vec<u8>> {
        let mut r = Rnd(1);
        let mut v = vec![];
        for n in [0, 1, 2, 3, 5, 8, 9, 15, 17, 63, 64, 100, 255, 256, 300, 1023, 1024, 5000, 16384, 65534, 65535, 65536, 65791, 65792, 131070, 400_000] {
            v.push(vec![0; n]);
            v.push(docs(n, &mut r));
            v.push(r.bytes(n, 256));
            v.push(r.bytes(n, 2 + n % 5));
            // repeats at every short distance, and noise between runs
            v.push((0..n).map(|i| (i % (1 + n % 40)) as u8).collect());
            let mut mix = vec![];
            while mix.len() < n {
                let (k, b) = (r.next(700), r.next(256) as u8);
                mix.resize(mix.len() + k, b);
                let k = r.next(90);
                mix.extend(r.bytes(k, 256));
            }
            mix.truncate(n);
            v.push(mix);
        }
        v
    }
    #[test]
    fn compress_round_trip() {
        for d in samples() {
            for kind in 0..=3 {
                let (mut c, mut out) = (b"head".to_vec(), b"kept".to_vec());
                compress(kind, &d, &mut c);
                assert_eq!(&c[..4], b"head");
                let c = &c[4..];
                assert!(c.len() <= d.len() + d.len() / 2000 + 20, "{kind}: {} became {}", d.len(), c.len());
                assert!(expand(kind, c, d.len(), &mut out), "{kind}: {}", d.len());
                assert!(&out[..4] == b"kept" && out[4..] == d);
                PLAIN_SHIFTS.set(true);
                out.truncate(4);
                assert!(expand(kind, c, d.len(), &mut out) && out[4..] == d);
                PLAIN_SHIFTS.set(false);
                // any other size is wrong
                assert!(!expand(kind, c, d.len() + 1, &mut out) && !d.len().checked_sub(1).is_some_and(|n| expand(kind, c, n, &mut out)));
                assert_eq!(out.len(), 4 + d.len());
            }
        }
    }
    #[test]
    fn compress_saves_space() {
        let d = docs(1 << 20, &mut Rnd(3));
        for (kind, least) in [(SNAPPY, 1.9), (ZLIB, 2.6), (ZSTD, 2.6)] {
            let mut c = vec![];
            compress(kind, &d, &mut c);
            assert!(d.len() as f64 / c.len() as f64 > least, "{kind}: {}", c.len());
        }
    }
    /// Made by the C libraries: python-snappy, zlib and zstandard.
    #[test]
    fn compress_known() {
        let text = text(600, 6);
        let mut r = Rnd(5);
        let noise: Vec<u8> = (0..450)
            .map(|_| {
                r.next(1);
                b"eeeettaaoinsrhd "[(r.0 >> 16 & 15) as usize]
            })
            .collect();
        let known: [(u8, &[u8], &str); 7] = [
            (
                SNAPPY,
                &text,
                "d80430626574612c2050617269732c20010dd8223a20323032342c2073636f7265223a206e756c6c2c206974656d2c2063697479223a2067616d6d61223a206f726465722c20616c7068013828392e3939223a20707269630139006f011e0c223a20270d5e0518102c20747275011e106e616d652c0d5d0cbe746167197f011a017805210172002c097115a0117000321109110801b904223a09ce04223a3e90000074011f002c159705e0042c20017b04223a110e3067616d6d612c204265726c696e361d001593099900a1057515cf1132008921050db13922293e3111092c0c223a203409de21120d33291204223a0d2431782d42014735a0016904223a053d0107254221ac0c223a207509ea091400a5015f11e21d5a00422501151104223a256c0d4b1130118115b309fd007411cb0d850d072867616d6d612c2032303234",
            ),
            (
                ZLIB,
                &text,
                "78da6551c10dc2300c5c25e2c3c742a8eaa73c3b012ba4252a915a5aa5e983111883076b301b766ca7143e71ec9c7d774ee3a20573b6c1cf601a4c7627531c8b12ccdc8ec161765bfa1e8c8f6e00d3fa78c7526787818063b8b800c6f6d395d2ea505518a6e05ba7af18f7323dd5c1c4b0a4b176c08487bfa3ed567a7ac900620426cc00e52bf4920b281c43e2fbd713d997ca4afe500e52af9910d52ef4feb67d5c35a7f39948b31ded781029fc6e88b7a7cc8cc54bc9ee6844a6a68d7ccde34ed92025f97fc49df0f306a5796104d75e8250133ab9de16f022bfbbdd080bc818361fd58a8890201688fd034785b8a4",
            ),
            (ZLIB, &text[..60], "78014a4a2d49d45108482cca2cd65148027294ac148c0c8c4c74148a93f38b00000000ffff4b05f2f24a73727414324b5273751492334b2a8142e989b9b9408500351a128e"),
            (ZLIB, &text[..60], "7801013c00c3ff626574612c2050617269732c2062657461223a20323032342c2073636f7265223a206e756c6c2c206974656d2c2063697479223a2067616d6d61223a351a128e"),
            (
                ZSTD,
                &text,
                "28b52ffd0468e40400a2861514b03d0cc3902d06a9a04a585903fdcd44d9667422554efcd20b8d401170e92e1e5d1beb17e111784de2fb089c334ebc73bdc0cf614be9828f00d7b2bda04fcb1773eefa083c6c5b7e610a298fc08b2cf1522f967e2c1c28101081714c7d1030d28ad7370e0100bb588550c01f8e696810b69d9b34440579528481c6cd2f4880eed5d5d0856e20a004c488e6751b42258149521e8c2cc1852fac020060a1892c3475a542743230323428b8b00f208660842e73465a42c470ca0df2f10422be199e245d025d2037c7d32b06b82d3ec070db680056e77e1cd38ac48aa1304c8ee6692f084a8b92948e2b4865c7a1198bb03701000026747cd0",
            ),
            (
                ZSTD,
                &noise,
                "28b52ffd0448ac04008612230bd0e7aa0087780b800225041e001e001f00f09c50cf9a983f146bd8e07619d3be413fccf290c01dce544cca2ebb35104f0ac9e459d24a0f80cd2d0ebc8abdf1f19e7e19c114829579cf16dbfe2893309422795bda977cb9d0d2460a4204053da2e9ab509a70757390f5c99d3107001f450914eca5cdea1723088acc72d20c0a005da78b13bbcfadecfe410c0100cf0048010c020063490fd117f2e31d4340e9a528ede26582ab9243c00ef8fa6713281b0731e9262af0e4c0d73edc8c57c2ddb7f32c28898d9c721355a6bfc34adfe7f7cdfe9404000100006d839841",
            ),
            (ZSTD, &[7; 1000], "28b52ffd60e8024d00001007070100e32b8005"),
        ];
        for (kind, want, hex) in known {
            let c: Vec<u8> = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap()).collect();
            let mut out = vec![];
            assert!(expand(kind, &c, want.len(), &mut out) && out == want, "{hex}");
            for n in 0..c.len() {
                assert!(!expand(kind, &c[..n], want.len(), &mut out), "cut to {n}: {hex}");
            }
            if kind == ZSTD {
                // a frame to skip, then the same frame twice
                let two = [b"\x5A\x2A\x4D\x18\x02\0\0\0ab", &c[..], &c[..]].concat();
                out.clear();
                assert!(expand(kind, &two, 2 * want.len(), &mut out) && out == [want, want].concat());
            }
        }
    }
    #[test]
    fn compress_claims() {
        let mut out = vec![];
        // sizes that the data can't have, windows of terabytes, and content sizes to match: refused without the memory
        for (kind, d) in [(SNAPPY, &b"\xff\xff\xff\xff\x07\0a"[..]), (ZLIB, b"\x78\x01\x03\0\0\0\0\x01"), (ZSTD, b"\x28\xb5\x2f\xfd\xc0\xff\xff\xff\xff\xff\xff\xff\xff\xff\x01\0\0")] {
            assert!(!expand(kind, d, i32::MAX as usize, &mut out) && !expand(kind, d, usize::MAX, &mut out) && !expand(kind, d, 1, &mut out));
        }
        assert_eq!(out.capacity().max(100), 100);
        // the largest window there is, on a frame of one byte, costs nothing
        assert!(expand(ZSTD, b"\x28\xb5\x2f\xfd\0\xff\x09\0\0a", 1, &mut out) && out == b"a");
        assert!(out.capacity() < 100);
    }
    /// Tiny blocks, each with tables of its own to build, are only read up to a number that takes no time.
    #[test]
    fn compress_tiny_blocks() {
        // 5 bytes in 20: a literal and a match of 4
        let block = [0x8C, 0, 0, 8, 65, 1, 0xA8, 0x24, 0xE0, 0x7F, 0x23, 0xF0, 0x1F, 0x24, 0xE0, 0x7F, 0x52, 0x0F, 0x10, 0x0C];
        let frame = |n: usize| [b"\x28\xb5\x2f\xfd\0\x70\x20\0\0abcd", &block.repeat(n)[..], &[1, 0, 0]].concat();
        let mut out = vec![];
        assert!(expand(ZSTD, &frame(1000), 5004, &mut out));
        assert!(!expand(ZSTD, &frame(1_000_000), 5_000_004, &mut out));
    }
    #[test]
    fn compress_damaged() {
        let (mut r, mut good) = (Rnd(9), 0);
        let start = Instant::now();
        let small: Vec<_> = samples().into_iter().filter(|d| (10..20_000).contains(&d.len())).collect();
        let packed: Vec<_> = small
            .iter()
            .flat_map(|d| (1..=3).map(move |k| (k, d)))
            .map(|(k, d)| {
                (k, d, {
                    let mut c = vec![];
                    compress(k, d, &mut c);
                    c
                })
            })
            .collect();
        let mut out = b"kept".to_vec();
        while start.elapsed() < Duration::from_secs(5) {
            let (kind, d, c) = &packed[r.next(packed.len())];
            let mut c = c.clone();
            for _ in 0..=r.next(4) {
                // most damage goes near the start, where the tables are
                let near = if r.next(2) == 0 { c.len().min(60) } else { c.len() };
                let (at, b) = (r.next(near), r.next(256) as u8);
                match r.next(6) {
                    0 => c.truncate(at.max(1)),
                    1 => drop(c.remove(at)),
                    2 => c.insert(at, b),
                    3 => c[at] = b,
                    _ => c[at] ^= 1 << (b & 7),
                }
                if c.is_empty() {
                    c.push(b);
                }
            }
            let size = if r.next(4) == 0 { r.next(d.len() * 2) } else { d.len() };
            let ok = expand(*kind, &c, size, &mut out);
            assert!(out.starts_with(b"kept") && out.len() == if ok { 4 + size } else { 4 });
            out.truncate(4);
            good += ok as usize;
        }
        assert!(good > 0);
    }
}

//! Makes a block of a data file small: takes the documents apart and puts the values of each field next to each other, where they
//! compress far better than between names and other values. What can be worked out again, such as names, lengths and checksums, is
//! left out. Whoever packs a block unpacks it once and compares every byte, so what this can't express is found then, and stored as
//! it is. See log/packed.rs for the files.
//!
//! A block is a part of a segment and need not begin or end with a record. Its content: how many bytes in front belong to a record
//! that began before (`lead`), whole records, and how many at the end are of one that goes on (`trail`).
//!
//! Every element of a document belongs to a node: its parent's node, its type and its name. The elements of an array have no
//! names, as those are 0, 1, 2... A node has a stream with its values. Another stream says which node comes after which. The one that
//! came last time is a 0 there, so documents with the same fields cost next to nothing.
use crate::base::compress::{ZSTD, expand};
use crate::storage::squeeze::{Dict, Writer, restore, squeeze};
use crate::types::bson::{hash_bytes, rd32, rd64};
use std::collections::HashMap;

/// How the bytes of a block are stored: as they are, compressed in one piece, or taken apart.
const RAW: u8 = 0;
const WHOLE: u8 = 1;
const APART: u8 = 2;
/// Up to version 0.1.1 blocks were WHOLE or APART. Since then they are written as these: the same, but what zstd makes comes without
/// its first bytes, which are always the same, and may refer to the dictionary of the file.
const WHOLE_2: u8 = 3;
const APART_2: u8 = 4;
/// How to read what zstd made: None: as in the older blocks.
type With<'a> = Option<Option<&'a Dict>>;
fn read(with: With, z: &[u8], n: usize, out: &mut Vec<u8>) -> bool {
    match with {
        Some(d) => restore(d, z, n, out),
        None => expand(ZSTD, z, n, out),
    }
}
/// A block with more nodes than this is not worth taking apart.
const NODES: usize = 4000;
const DEPTH: usize = 60;
/// Sizes of a record's header and of the stamp behind a replicated document, as in log.rs.
const RHDR: usize = 16;
const STAMP: usize = 24;
/// Kinds of streams: bytes (0), numbers, numbers with a fixed point, and 16 random bits or more next to each other.
const INTS: u8 = 1;
const POINT: u8 = 2;
const WIDE: u8 = 3;
/// Beside a node's type: its values are kept with their lengths, as bytes.
const ODD: u8 = 0x80;
const NONE: u32 = u32::MAX;

/// The checksum of a record, see log.rs. It is worked out again from the record without it.
pub type Sum = fn(&[u8]) -> Option<u32>;

struct Node {
    parent: u32,
    kind: u8,
    name: Vec<u8>,
    bytes: Vec<u8>,
    nums: Vec<u64>,
    /// The node that came after this one last time, and the first one inside. NONE: the document or array ended.
    next: [u32; 2],
}
impl Node {
    fn new(parent: u32, kind: u8, name: &[u8]) -> Node {
        Node { parent, kind, name: name.to_vec(), bytes: vec![], nums: vec![], next: [NONE; 2] }
    }
}
/// Everything about records that is not in their documents.
#[derive(Default)]
struct Heads {
    kinds: Vec<u8>,
    colls: Vec<u64>,
    rids: Vec<u64>,
    /// Of records without a document, or with one that is not taken apart: length and content.
    lens: Vec<u64>,
    plain: Vec<u8>,
    /// Of replicated ones: length and content of what lies between document and stamp, and the stamp.
    extra: Vec<u64>,
    extras: Vec<u8>,
    stamps: [Vec<u64>; 4],
}
/// Bits beside a record's four bits of kind: its document is taken apart.
const DOC: u8 = 0x10;

fn zig(v: u64) -> u64 {
    (v << 1) ^ ((v as i64 >> 63) as u64)
}
fn zag(v: u64) -> u64 {
    (v >> 1) ^ (v & 1).wrapping_neg()
}
fn var(o: &mut Vec<u8>, mut v: u64) {
    while v >= 128 {
        o.push(v as u8 | 128);
        v >>= 7;
    }
    o.push(v as u8);
}
struct In<'a>(&'a [u8]);
impl<'a> In<'a> {
    fn var(&mut self) -> Option<usize> {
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
    fn byte(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    #[inline(always)]
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
}

// ---- streams ----

/// Streams shorter than this share one frame, because each frame costs some bytes and tables of its own.
const SMALL: usize = 200;
struct Out<'a> {
    with: Option<&'a Writer>,
    /// What says how to read the rest: compressed at the end.
    index: Vec<u8>,
    small: Vec<u8>,
    big: Vec<u8>,
    tmp: Vec<u8>,
}
impl<'a> Out<'a> {
    fn new(with: Option<&'a Writer>) -> Self {
        Out { with, index: vec![], small: vec![], big: vec![], tmp: vec![] }
    }
    /// Size, and size when compressed: 0 when it lies among the small ones, and 1 when it is not compressed.
    fn bytes(&mut self, b: &[u8]) {
        var(&mut self.index, b.len() as u64);
        if b.len() < SMALL {
            return self.small.extend_from_slice(b);
        }
        self.tmp.clear();
        squeeze(self.with, b, &mut self.tmp);
        let better = self.tmp.len() < b.len() / 64 * 63;
        var(&mut self.index, if better { self.tmp.len() as u64 } else { 1 });
        self.big.extend_from_slice(if better { &self.tmp } else { b });
    }
    fn ints(&mut self, v: &[u64]) {
        self.index.push(INTS);
        self.nums(v);
    }
    /// Numbers, or the differences from one to the next if those are smaller, byte by byte: first the lowest of all of them, and so on.
    fn nums(&mut self, v: &[u64]) {
        let size = |x: u64| 64 - zig(x).leading_zeros() as u64;
        let (mut plain, mut steps, mut before) = (0, 0, 0u64);
        for &x in v {
            plain += size(x);
            steps += size(x.wrapping_sub(before));
            before = x;
        }
        let by_step = steps < plain;
        before = 0;
        let z: Vec<u64> = v.iter().map(|&x| zig(if by_step { x.wrapping_sub(std::mem::replace(&mut before, x)) } else { x })).collect();
        let width = (64 - z.iter().fold(0, |a, b| a | b).leading_zeros()).div_ceil(8) as usize;
        self.index.push(width as u8 | (by_step as u8) << 4);
        for k in 0..width {
            let plane: Vec<u8> = z.iter().map(|x| (x >> (8 * k)) as u8).collect();
            self.bytes(&plane);
        }
    }
    /// Doubles. Most are decimal numbers with few digits: as whole numbers they are small.
    fn doubles(&mut self, v: &[u64]) {
        const TENS: [f64; 5] = [1.0, 10.0, 100.0, 1000.0, 10000.0];
        let whole = |x: u64, p: f64| {
            let n = (f64::from_bits(x) * p).round();
            (n.abs() < 9e15 && (n / p).to_bits() == x).then_some(n as i64 as u64)
        };
        let mut e = 0;
        let fits = v.iter().all(|&x| {
            while e < TENS.len() && whole(x, TENS[e]).is_none() {
                e += 1;
            }
            e < TENS.len()
        });
        // (what fits with fewer digits need not fit with more)
        if let Some(n) = fits.then(|| v.iter().map(|&x| whole(x, TENS[e])).collect::<Option<Vec<u64>>>()).flatten() {
            self.index.extend_from_slice(&[POINT, e as u8]);
            return self.nums(&n);
        }
        self.index.push(WIDE);
        self.planes(&v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>(), 8);
    }
    fn planes(&mut self, b: &[u8], width: usize) {
        for k in 0..width {
            let plane: Vec<u8> = b.iter().skip(k).step_by(width).copied().collect();
            self.bytes(&plane);
        }
    }
    fn end(self, out: &mut Vec<u8>) {
        let part = |b: &[u8], out: &mut Vec<u8>| {
            let mut z = vec![];
            squeeze(self.with, b, &mut z);
            var(out, b.len() as u64);
            var(out, z.len() as u64);
            out.extend_from_slice(&z);
        };
        part(&self.index, out);
        part(&self.small, out);
        out.extend_from_slice(&self.big);
    }
}
/// The largest a stream may claim to be, against damaged files: no block is larger.
const MOST: usize = 128 << 20;
struct Back<'a> {
    with: With<'a>,
    index: In<'a>,
    small: In<'a>,
    big: In<'a>,
}
fn part(with: With, d: &mut In, out: &mut Vec<u8>) -> Option<()> {
    let (n, z) = (d.var()?, d.var()?);
    let z = d.take(z)?;
    (n < MOST && read(with, z, n, out)).then_some(())
}
impl Back<'_> {
    fn bytes(&mut self, out: &mut Vec<u8>) -> Option<()> {
        let n = self.index.var()?;
        if n < SMALL {
            out.extend_from_slice(self.small.take(n)?);
            return Some(());
        }
        match self.index.var()? {
            1 => out.extend_from_slice(self.big.take(n)?),
            z => {
                let z = self.big.take(z)?;
                if n > MOST || !read(self.with, z, n, out) {
                    return None;
                }
            }
        }
        Some(())
    }
    /// `n` numbers of any kind.
    fn nums(&mut self, n: usize, tmp: &mut Vec<u8>, out: &mut Vec<u64>) -> Option<()> {
        out.clear();
        let kind = self.index.byte()?;
        if kind == WIDE {
            return self.planes(n, 8, tmp, out);
        }
        const TENS: [f64; 5] = [1.0, 10.0, 100.0, 1000.0, 10000.0];
        let p = if kind == POINT { Some(*TENS.get(self.index.byte()? as usize)?) } else { None };
        let how = self.index.byte()?;
        self.planes(n, (how & 15) as usize, tmp, out)?;
        if how >> 4 != 0 {
            let mut at = 0u64;
            out.iter_mut().for_each(|x| {
                at = at.wrapping_add(zag(*x));
                *x = at;
            });
        } else {
            out.iter_mut().for_each(|x| *x = zag(*x));
        }
        if let Some(p) = p {
            out.iter_mut().for_each(|x| *x = (*x as i64 as f64 / p).to_bits());
        }
        Some(())
    }
    fn planes(&mut self, n: usize, width: usize, tmp: &mut Vec<u8>, out: &mut Vec<u64>) -> Option<()> {
        if n > MOST || width > 8 {
            return None;
        }
        out.resize(n, 0);
        for k in 0..width {
            tmp.clear();
            self.bytes(tmp)?;
            if tmp.len() != n {
                return None;
            }
            out.iter_mut().zip(tmp.iter()).for_each(|(o, &b)| *o |= (b as u64) << (8 * k));
        }
        Some(())
    }
}

// ---- taking documents apart ----

#[derive(Default)]
struct Apart {
    nodes: Vec<Node>,
    find: HashMap<(u32, u8, Vec<u8>), u32>,
    /// For each element whether it is the node that came last time, and the nodes that are not.
    same: Vec<u8>,
    other: Vec<u64>,
}
/// The bytes a value of this type takes, for those with a fixed size.
fn fixed(t: u8) -> Option<usize> {
    Some(match t {
        1 | 9 | 17 | 18 => 8,
        16 => 4,
        8 => 1,
        7 => 12,
        19 => 16,
        6 | 10 | 127 | 255 => 0,
        _ => return None,
    })
}
/// The bytes of a value, at the start of d.
fn size(t: u8, d: &[u8]) -> Option<usize> {
    let len = || d.get(..4).map(|b| rd32(b) as usize);
    let text = |d: &[u8]| d.iter().position(|b| *b == 0).map(|n| n + 1);
    let n = match t {
        2 | 13 | 14 => len()?.checked_add(4)?,
        5 => len()?.checked_add(5)?,
        3 | 4 | 15 => len()?,
        12 => len()?.checked_add(16)?,
        11 => {
            let a = text(d)?;
            a + text(&d[a..])?
        }
        _ => fixed(t)?,
    };
    (n <= d.len()).then_some(n)
}
impl Apart {
    fn node(&mut self, parent: u32, kind: u8, name: &[u8]) -> Option<u32> {
        // (a map with owned keys: looked at only where the guess below is wrong)
        let n = self.nodes.len() as u32;
        let id = *self.find.entry((parent, kind, name.to_vec())).or_insert(n);
        if id == n {
            if self.nodes.len() == NODES {
                return None;
            }
            self.nodes.push(Node::new(parent, kind, name));
        }
        Some(id)
    }
    fn step(&mut self, last: u32, inside: bool, id: u32) {
        let next = &mut self.nodes[last as usize].next[inside as usize];
        self.same.push((*next != id) as u8);
        if *next != id {
            *next = id;
            self.other.push(id as u64 + 1 & 0xFFFF_FFFF);
        }
    }
    /// Is this a document as it should be, that can be put together again from its parts? It is looked at before anything is noted.
    fn sound(d: &[u8], depth: usize) -> bool {
        if d.len() < 5 || rd32(d) as usize != d.len() || d[d.len() - 1] != 0 || depth > DEPTH {
            return false;
        }
        let mut d = &d[4..d.len() - 1];
        while let Some(&t) = d.first() {
            if t & ODD != 0 && t != 255 {
                return false;
            }
            let Some(n) = d[1..].iter().position(|b| *b == 0) else { return false };
            d = &d[n + 2..];
            let Some(n) = size(t, d) else { return false };
            if matches!(t, 3 | 4) && !Self::sound(&d[..n], depth + 1) {
                return false;
            }
            d = &d[n..];
        }
        true
    }
    /// None: there are too many nodes.
    fn doc(&mut self, d: &[u8], parent: u32) -> Option<()> {
        let array = self.nodes[parent as usize].kind == 4;
        let mut d = &d[4..d.len() - 1];
        let (mut last, mut inside) = (parent, true);
        while let Some(&t) = d.first() {
            let n = d[1..].iter().position(|b| *b == 0)?;
            let name = if array { &[][..] } else { &d[1..=n] };
            d = &d[n + 2..];
            let (v, rest) = d.split_at(size(t, d)?);
            d = rest;
            let odd = match t {
                2 | 13 | 14 => v.len() < 5 || v[4..].iter().position(|b| *b == 0) != Some(v.len() - 5),
                4 => !numbered(v),
                3 => false,
                _ => fixed(t).is_none(),
            };
            // 255 (MinKey) and 127 have no value and are never odd
            let kind = if odd { t | ODD } else { t };
            let guess = self.nodes[last as usize].next[inside as usize];
            let id = match self.nodes.get(guess as usize) {
                Some(g) if g.parent == parent && g.kind == kind && g.name == name => guess,
                _ => self.node(parent, kind, name)?,
            };
            self.step(last, inside, id);
            (last, inside) = (id, false);
            let node = &mut self.nodes[id as usize];
            match kind {
                1 | 9 | 17 | 18 => node.nums.push(rd64(v)),
                16 => node.nums.push(rd32(v) as i32 as i64 as u64),
                7 | 8 | 19 => node.bytes.extend_from_slice(v),
                2 | 13 | 14 => node.bytes.extend_from_slice(&v[4..]),
                3 | 4 => self.doc(v, id)?,
                6 | 10 | 127 | 255 => {}
                _ => {
                    node.nums.push(v.len() as u64);
                    node.bytes.extend_from_slice(v);
                }
            }
        }
        self.step(last, inside, NONE);
        Some(())
    }
}
/// Do the elements of this array have the names they should have?
fn numbered(d: &[u8]) -> bool {
    let (mut d, mut i) = (&d[4..d.len() - 1], 0usize);
    let mut name = Vec::new();
    while let Some(&t) = d.first() {
        name.clear();
        digits(i, &mut name);
        if !d[1..].starts_with(&name) {
            return false;
        }
        d = &d[1 + name.len()..];
        let Some(n) = size(t, d) else { return false };
        d = &d[n..];
        i += 1;
    }
    true
}
/// The number as text, and a zero byte.
#[inline(always)]
fn digits(i: usize, o: &mut Vec<u8>) {
    if i < 10 {
        o.extend_from_slice(&[b'0' + i as u8, 0]);
    } else {
        o.extend_from_slice(i.to_string().as_bytes());
        o.push(0);
    }
}

/// Where the records in a block are taken apart. None: something in it does not allow it.
fn apart(d: &[u8], lead: usize, with: Option<&Writer>) -> Option<Vec<u8>> {
    let mut a = Apart { nodes: vec![Node::new(NONE, 0, b"")], ..Default::default() };
    let mut h = Heads::default();
    let mut at = lead;
    while at + RHDR <= d.len() {
        let head = rd32(&d[at..]);
        let n = (head & 0xFFF_FFFF) as usize;
        let end = at + RHDR + n.next_multiple_of(8);
        if head == 0 || end > d.len() {
            break;
        }
        let data = &d[at + RHDR..at + RHDR + n];
        let kind = (head >> 28) as u8;
        h.colls.push(rd32(&d[at + 4..]) as u64);
        h.rids.push(rd32(&d[at + 8..]) as u64);
        let op = kind & 4 != 0;
        let len = if n >= 5 { rd32(data) as usize } else { 0 };
        let fits = len >= 5 && if op { len + STAMP <= n } else { len == n };
        if fits && Apart::sound(&data[..len], 0) {
            h.kinds.push(kind | DOC);
            a.doc(&data[..len], 0)?;
            if op {
                let (extras, s) = data[len..].split_at(n - len - STAMP);
                h.extra.push(extras.len() as u64);
                h.extras.extend_from_slice(extras);
                for (to, v) in h.stamps.iter_mut().zip([rd64(s), rd64(&s[8..]), rd32(&s[16..]) as u64, rd32(&s[20..]) as u64]) {
                    to.push(v);
                }
            }
        } else {
            h.kinds.push(kind);
            h.lens.push(n as u64);
            h.plain.extend_from_slice(data);
        }
        at = end;
    }
    let mut out = vec![APART_2];
    for n in [d.len(), lead, at, h.kinds.len(), h.lens.len(), h.extra.len(), a.nodes.len(), a.other.len()] {
        var(&mut out, n as u64);
    }
    let mut o = Out::new(with);
    // (what belongs to records that lie in other blocks too)
    o.bytes(&d[..lead]);
    o.bytes(&d[at..]);
    o.bytes(&h.kinds);
    o.bytes(&h.plain);
    o.bytes(&h.extras);
    for v in [&h.colls, &h.rids, &h.lens, &h.extra].into_iter().chain(&h.stamps) {
        o.ints(v);
    }
    o.bytes(&a.same);
    o.ints(&a.other);
    let mut names = vec![];
    a.nodes.iter().skip(1).for_each(|n| {
        var(&mut names, n.parent as u64);
        names.push(n.kind);
        names.extend_from_slice(&n.name);
        names.push(0);
    });
    o.bytes(&names);
    for n in &a.nodes[1..] {
        match n.kind {
            1 => {
                var(&mut o.index, n.nums.len() as u64);
                o.doubles(&n.nums);
            }
            9 | 16 | 17 | 18 => {
                var(&mut o.index, n.nums.len() as u64);
                o.ints(&n.nums);
            }
            7 => {
                // seconds, five random bytes that a process keeps, and a counter
                var(&mut o.index, (n.bytes.len() / 12) as u64);
                let all = || n.bytes.chunks_exact(12);
                o.ints(&all().map(|b| u32::from_be_bytes(b[..4].try_into().unwrap()) as u64).collect::<Vec<_>>());
                o.ints(&all().map(|b| u32::from_be_bytes([0, b[9], b[10], b[11]]) as u64).collect::<Vec<_>>());
                o.bytes(&all().flat_map(|b| &b[4..9]).copied().collect::<Vec<u8>>());
            }
            2 | 8 | 13 | 14 | 19 => o.bytes(&n.bytes),
            3 | 4 | 6 | 10 | 127 | 255 => {}
            _ => {
                var(&mut o.index, n.nums.len() as u64);
                o.ints(&n.nums);
                o.bytes(&n.bytes);
            }
        }
    }
    o.end(&mut out);
    Some(out)
}

/// Adds what a dictionary for blocks like this one is made of: the texts in it, field by field. Without many, all of it.
pub fn texts(d: &[u8], lead: usize, out: &mut Vec<u8>) {
    let mut a = Apart { nodes: vec![Node::new(NONE, 0, b"")], ..Default::default() };
    let (mut at, was) = (lead, out.len());
    while at + RHDR <= d.len() {
        let head = rd32(&d[at..]);
        let n = (head & 0xFFF_FFFF) as usize;
        let end = at + RHDR + n.next_multiple_of(8);
        if head == 0 || end > d.len() {
            break;
        }
        let data = &d[at + RHDR..at + RHDR + n];
        let len = if n >= 5 { rd32(data) as usize } else { 0 };
        if let Some(doc) = data.get(..len).filter(|d| Apart::sound(d, 0))
            && a.doc(doc, 0).is_none()
        {
            break;
        }
        at = end;
    }
    a.nodes.iter().filter(|n| matches!(n.kind, 2 | 13 | 14) && n.bytes.len() >= SMALL).for_each(|n| out.extend_from_slice(&n.bytes));
    if out.len() - was < d.len() / 50 {
        out.extend_from_slice(d);
    }
}

/// How to begin with a block: what was best for the one before.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Way {
    /// Not known: try both.
    #[default]
    Both,
    Apart,
    Whole,
}
/// Makes a block small. `lead`: where the first record in it begins. The result can be unpacked, and says what it was before.
pub fn pack(d: &[u8], lead: usize, way: &mut Way, sum: Sum, with: Option<&Writer>) -> Vec<u8> {
    let dict = with.map(|w| &*w.dict);
    let mut best: Option<Vec<u8>> = None;
    let mut back = vec![];
    if *way != Way::Whole {
        best = apart(d, lead, with).filter(|z| unpack(z, sum, dict, &mut back).is_some() && back == d);
    }
    let was = best.as_ref().map_or(usize::MAX, |b| b.len());
    if *way != Way::Apart || best.is_none() {
        let mut z = vec![WHOLE_2];
        var(&mut z, d.len() as u64);
        squeeze(with, d, &mut z);
        back.clear();
        if z.len() < was && unpack(&z, sum, dict, &mut back).is_some() && back == d {
            best = Some(z);
        }
    }
    let best = best.filter(|b| b.len() < d.len()).unwrap_or_else(|| [&[RAW], d].concat());
    *way = if best[0] == APART_2 { Way::Apart } else { Way::Whole };
    best
}

struct Column {
    parent: u32,
    kind: u8,
    /// Where its name lies among the names, with the zero behind it.
    name: (usize, usize),
    next: [u32; 2],
    bytes: Vec<u8>,
    nums: Vec<u64>,
    at: usize,
    num: usize,
}
impl Column {
    #[inline(always)]
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let b = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(b)
    }
    #[inline(always)]
    fn num(&mut self) -> Option<u64> {
        let v = *self.nums.get(self.num)?;
        self.num += 1;
        Some(v)
    }
}
struct Together<'a> {
    cols: Vec<Column>,
    names: &'a [u8],
    same: std::slice::Iter<'a, u8>,
    other: std::slice::Iter<'a, u64>,
}
impl Together<'_> {
    fn doc(&mut self, parent: u32, depth: usize, out: &mut Vec<u8>) -> Option<()> {
        if depth > DEPTH + 1 {
            return None;
        }
        let start = out.len();
        out.extend_from_slice(&[0; 4]);
        let array = self.cols[parent as usize].kind == 4;
        let (mut last, mut inside, mut i) = (parent as usize, 1, 0);
        loop {
            if *self.same.next()? != 0 {
                self.cols[last].next[inside] = (*self.other.next()? as u32).wrapping_sub(1);
            }
            let id = self.cols[last].next[inside];
            if id == NONE {
                break;
            }
            (last, inside) = (id as usize, 0);
            let c = self.cols.get_mut(last).filter(|c| c.parent == parent)?;
            out.push(if c.kind == 255 { 255 } else { c.kind & !ODD });
            if array {
                digits(i, out);
                i += 1;
            } else {
                out.extend_from_slice(&self.names[c.name.0..c.name.1]);
            }
            match c.kind {
                1 | 9 | 17 | 18 => out.extend_from_slice(&c.num()?.to_le_bytes()),
                16 => out.extend_from_slice(&(c.num()? as u32).to_le_bytes()),
                7 => out.extend_from_slice(c.take(12)?),
                8 => out.extend_from_slice(c.take(1)?),
                19 => out.extend_from_slice(c.take(16)?),
                2 | 13 | 14 => {
                    let rest = c.bytes.get(c.at..)?;
                    let n = end_of_text(rest)? + 1;
                    out.extend_from_slice(&(n as u32).to_le_bytes());
                    out.extend_from_slice(&rest[..n]);
                    c.at += n;
                }
                3 | 4 => self.doc(id, depth + 1, out)?,
                6 | 10 | 127 | 255 => {}
                _ => {
                    let n = c.num()? as usize;
                    out.extend_from_slice(c.take(n)?);
                }
            }
        }
        out.push(0);
        let n = (out.len() - start) as u32;
        out[start..start + 4].copy_from_slice(&n.to_le_bytes());
        Some(())
    }
}
/// Where the first zero is, eight bytes at a time.
#[inline(always)]
fn end_of_text(d: &[u8]) -> Option<usize> {
    let mut words = d.chunks_exact(8);
    let mut at = 0;
    for w in &mut words {
        let v = rd64(w);
        let z = v.wrapping_sub(0x0101_0101_0101_0101) & !v & 0x8080_8080_8080_8080;
        if z != 0 {
            return Some(at + z.trailing_zeros() as usize / 8);
        }
        at += 8;
    }
    words.remainder().iter().position(|b| *b == 0).map(|n| at + n)
}

/// Appends what pack() was given to `out`. None: this is not what pack() made.
pub fn unpack(z: &[u8], sum: Sum, dict: Option<&Dict>, out: &mut Vec<u8>) -> Option<()> {
    unpack_to(z, sum, dict, usize::MAX, out)
}
/// The same, but it may end once there are `enough` bytes and the record that they end in. That one and those before it then lack their
/// checksums.
pub fn unpack_to(z: &[u8], sum: Sum, dict: Option<&Dict>, enough: usize, out: &mut Vec<u8>) -> Option<()> {
    let mut d = In(z);
    let how = d.byte()?;
    let with = (how >= WHOLE_2).then_some(dict);
    match how {
        RAW => {
            out.extend_from_slice(d.0);
            return Some(());
        }
        WHOLE | WHOLE_2 => {
            let n = d.var()?;
            return (n < MOST && read(with, d.0, n, out)).then_some(());
        }
        APART | APART_2 => {}
        _ => return None,
    }
    let mut head = [0; 8];
    for h in &mut head {
        *h = d.var().filter(|n| *n < MOST)?;
    }
    let [size, lead, end, records, plains, ops, nodes, others] = head;
    let (mut index, mut small) = (vec![], vec![]);
    part(with, &mut d, &mut index)?;
    part(with, &mut d, &mut small)?;
    let mut b = Back { with, index: In(&index), small: In(&small), big: d };
    let mut five: [Vec<u8>; 5] = Default::default();
    for v in &mut five {
        b.bytes(v)?;
    }
    let [first, last, kinds, plain, extras] = five;
    let mut tmp = vec![];
    let mut nums: [Vec<u64>; 8] = Default::default();
    for (v, n) in nums.iter_mut().zip([records, records, plains, ops, ops, ops, ops, ops]) {
        b.nums(n, &mut tmp, v)?;
    }
    let [colls, rids, lens, extra, ts, wall, term, flags] = nums;
    let (mut same, mut other, mut names) = (vec![], vec![], vec![]);
    b.bytes(&mut same)?;
    b.nums(others, &mut tmp, &mut other)?;
    b.bytes(&mut names)?;
    let cols = columns(&mut b, &names, nodes, &mut tmp)?;
    if kinds.len() != records || first.len() != lead {
        return None;
    }
    let start = out.len();
    out.reserve(size + 64);
    out.extend_from_slice(&first);
    let mut t = Together { cols, names: &names, same: same.iter(), other: other.iter() };
    let (mut plain, mut extras, mut lens, mut op) = (In(&plain), In(&extras), lens.iter(), 0);
    for i in 0..records {
        let at = out.len();
        out.extend_from_slice(&[0; RHDR]);
        let kind = kinds[i];
        if kind & DOC != 0 {
            t.doc(0, 0, out)?;
            if kind & 4 != 0 {
                out.extend_from_slice(extras.take(*extra.get(op)? as usize)?);
                out.extend_from_slice(&ts.get(op)?.to_le_bytes());
                out.extend_from_slice(&wall[op].to_le_bytes());
                out.extend_from_slice(&(term[op] as u32).to_le_bytes());
                out.extend_from_slice(&(flags[op] as u32).to_le_bytes());
                op += 1;
            }
        } else {
            out.extend_from_slice(plain.take(*lens.next()? as usize)?);
        }
        let n = out.len() - at - RHDR;
        let head = &mut out[at..at + RHDR];
        head[..4].copy_from_slice(&(n as u32 | (kind as u32 & 15) << 28).to_le_bytes());
        head[4..8].copy_from_slice(&(colls[i] as u32).to_le_bytes());
        head[8..12].copy_from_slice(&(rids[i] as u32).to_le_bytes());
        if enough == usize::MAX {
            let s = sum(&out[at..])?;
            out[at + 12..at + 16].copy_from_slice(&s.to_le_bytes());
        }
        out.resize(at + RHDR + n.next_multiple_of(8), 0);
        if out.len() - start > size {
            return None;
        }
        if out.len() - start >= enough {
            return Some(());
        }
    }
    if out.len() - start != end {
        return None;
    }
    out.extend_from_slice(&last);
    (out.len() - start == size).then_some(())
}
/// The tree of fields that the documents had, by their names, and each one's values.
fn columns(b: &mut Back, names: &[u8], nodes: usize, tmp: &mut Vec<u8>) -> Option<Vec<Column>> {
    let column = |parent, kind, name| Column { parent, kind, name, next: [NONE; 2], bytes: vec![], nums: vec![], at: 0, num: 0 };
    let mut cols = vec![column(NONE, 0, (0, 0))];
    let mut n = In(names);
    for _ in 1..nodes {
        let (parent, kind) = (n.var()? as u32, n.byte()?);
        let at = names.len() - n.0.len();
        let len = n.0.iter().position(|b| *b == 0)? + 1;
        n.take(len)?;
        let mut c = column(parent, kind, (at, at + len));
        match kind {
            1 | 9 | 16 | 17 | 18 => {
                let n = b.index.var()?;
                b.nums(n, tmp, &mut c.nums)?;
            }
            7 => {
                let n = b.index.var()?;
                let (mut secs, mut count, mut five) = (vec![], vec![], vec![]);
                b.nums(n, tmp, &mut secs)?;
                b.nums(n, tmp, &mut count)?;
                b.bytes(&mut five)?;
                c.bytes.reserve(12 * n);
                for ((s, k), f) in secs.iter().zip(&count).zip(five.chunks_exact(5)) {
                    c.bytes.extend_from_slice(&(*s as u32).to_be_bytes());
                    c.bytes.extend_from_slice(f);
                    c.bytes.extend_from_slice(&(*k as u32).to_be_bytes()[1..]);
                }
            }
            2 | 8 | 13 | 14 | 19 => b.bytes(&mut c.bytes)?,
            3 | 4 | 6 | 10 | 127 | 255 => {}
            _ => {
                let n = b.index.var()?;
                b.nums(n, tmp, &mut c.nums)?;
                b.bytes(&mut c.bytes)?;
            }
        }
        cols.push(c);
    }
    Some(cols)
}
/// What says whether a packed block is as it was written.
pub fn seal(z: &[u8]) -> u64 {
    hash_bytes(5, z)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::bson::{ARRAY, DOC, Write};
    struct Rnd(u64);
    impl Rnd {
        fn next(&mut self, n: usize) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) as usize % n
        }
        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.next(256) as u8).collect()
        }
    }
    /// Values of every type, also such as no driver would send.
    fn fill(o: &mut Vec<u8>, r: &mut Rnd, depth: usize, array: bool) {
        for i in 0..r.next(9) {
            // now and then an array has other names than it should
            let name = if array && r.next(60) > 0 { i.to_string() } else { format!("f{}", r.next(12)) };
            let k = name.as_bytes();
            let text = |r: &mut Rnd| {
                let mut s = "word ".repeat(r.next(4)).into_bytes();
                if r.next(20) == 0 {
                    s.push(0); // a zero within
                }
                s.extend_from_slice(b"x\0");
                [&(s.len() as u32).to_le_bytes()[..], &s].concat()
            };
            match r.next(15) {
                0 => o.raw(1, k, &(r.next(100000) as f64 / 100.0).to_le_bytes()),
                1 => o.raw(1, k, &r.bytes(8)),
                2 => o.raw(18, k, &(r.next(1 << 30) as i64 - 1000).to_le_bytes()),
                3 => o.raw(16, k, &(r.next(3000) as i32 - 1500).to_le_bytes()),
                4 => o.raw(7, k, &[&(0x6500_0000 + r.next(99) as u32).to_be_bytes()[..], b"abcde", &r.bytes(3)].concat()),
                5 => o.raw(8, k, &[r.next(2) as u8]),
                6 => o.raw([6, 10, 127, 255][r.next(4)], k, &[]),
                7 => o.raw(19, k, &r.bytes(16)),
                8 => o.raw([9, 17][r.next(2)], k, &(1 << 40 | r.next(1 << 30) as u64).to_le_bytes()),
                9 => {
                    let n = r.next(40);
                    o.raw(5, k, &[&(n as u32).to_le_bytes()[..], &[0], &r.bytes(n)].concat());
                }
                10 => o.raw(11, k, b"^a.*\0i\0"),
                11 if depth < 4 => {
                    let at = o.begin_el(DOC, k);
                    fill(o, r, depth + 1, false);
                    o.end(at);
                }
                12 if depth < 4 => {
                    let at = o.begin_el(ARRAY, k);
                    fill(o, r, depth + 1, true);
                    o.end(at);
                }
                _ => {
                    let s = text(r);
                    o.raw([2, 2, 2, 13, 14][r.next(5)], k, &s);
                }
            }
        }
    }
    fn sum(r: &[u8]) -> Option<u32> {
        let n = (rd32(r.get(..RHDR)?) & 0xFFF_FFFF) as usize;
        Some(hash_bytes(rd64(&r[4..]) << 32 | rd32(r) as u64, r.get(RHDR..RHDR + n)?) as u32)
    }
    /// Records as in a segment, and where each begins.
    fn records(size: usize, r: &mut Rnd) -> (Vec<u8>, Vec<usize>) {
        let (mut o, mut at) = (vec![], vec![]);
        while o.len() < size {
            let mut d = vec![];
            let kind = [1, 1, 1, 1, 1, 5, 5, 13, 2, 3][r.next(10)];
            if kind != 2 {
                let all = d.begin();
                fill(&mut d, r, 0, false);
                d.end(all);
            }
            if kind & 4 != 0 {
                let n = r.next(3) * 5;
                d.extend(r.bytes(n));
                d.extend_from_slice(&(7 << 32 | at.len() as u64).to_le_bytes());
                d.extend_from_slice(&[r.bytes(2), vec![0; 14]].concat());
            }
            if r.next(50) == 0 {
                d = r.bytes(33); // no document at all
            }
            let head = [d.len() as u32 | kind << 28, r.next(3) as u32, at.len() as u32, 0];
            at.push(o.len());
            let from = o.len();
            head.iter().for_each(|h| o.extend_from_slice(&h.to_le_bytes()));
            o.extend_from_slice(&d);
            // a few have a wrong checksum
            let s = sum(&o[from..]).unwrap() ^ (r.next(2000) == 0) as u32;
            o[from + 12..from + 16].copy_from_slice(&s.to_le_bytes());
            o.resize(o.len().next_multiple_of(8), 0);
        }
        (o, at)
    }
    #[test]
    fn blocks_come_back() {
        let mut r = Rnd(1);
        for round in 0..60 {
            let (d, starts) = records([3000, 60_000, 400_000][round % 3], &mut r);
            let size = [64, 1000, 32 << 10, 256 << 10][round % 4];
            let mut way = Way::Both;
            let dict = Writer::train(&d);
            let with = dict.as_ref().filter(|_| round % 2 == 0);
            for (i, block) in d.chunks(size).enumerate() {
                let next = starts[starts.partition_point(|s| *s < i * size)..].first().map_or(block.len(), |s| s - i * size);
                let z = pack(block, next.min(block.len()), &mut way, sum, with);
                let mut out = b"kept".to_vec();
                assert!(unpack(&z, sum, with.map(|w| &*w.dict), &mut out).is_some() && out[4..] == *block && z.len() <= block.len() + 1, "round {round}, block {i}");
            }
        }
    }
    /// The same fields again and again have to cost next to nothing.
    #[test]
    fn names_and_checksums_go() {
        let (mut o, mut r) = (vec![], Rnd(3));
        for i in 0..3000u32 {
            let mut d = vec![];
            let all = d.begin();
            d.i32("aFieldWithALongName", r.next(200) as i32);
            d.i64("anotherFieldWithALongName", i as i64 * 1000);
            d.end(all);
            let at = o.len();
            [d.len() as u32 | 1 << 28, 9, i, 0].iter().for_each(|h| o.extend_from_slice(&h.to_le_bytes()));
            o.extend_from_slice(&d);
            let s = sum(&o[at..]).unwrap();
            o[at + 12..at + 16].copy_from_slice(&s.to_le_bytes());
            o.resize(o.len().next_multiple_of(8), 0);
        }
        let z = pack(&o, 0, &mut Way::Both, sum, None);
        assert!(z.len() < 4000, "{} became {}", o.len(), z.len());
    }
    /// The hash tells of damage before this is asked. Still it must not panic, or go on forever.
    #[test]
    fn damage_does_no_harm() {
        let mut r = Rnd(5);
        let (d, _) = records(20_000, &mut r);
        let z = pack(&d, 0, &mut Way::Both, sum, None);
        for _ in 0..3000 {
            let mut z = z.clone();
            for _ in 0..=r.next(3) {
                let at = r.next(z.len());
                z[at] = r.next(256) as u8;
            }
            z.truncate(if r.next(5) == 0 { r.next(z.len()) } else { z.len() });
            _ = unpack(&z, sum, None, &mut vec![]);
        }
    }
}

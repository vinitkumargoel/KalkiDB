//! Makes a block of a data file small: takes the documents apart and puts the values of each field next to each other, where they
//! compress far better than between names and other values. What can be worked out again, such as names, lengths and checksums, is
//! left out. Whoever packs a block unpacks it once and compares every byte, so what this can't express is found then, and stored as
//! it is. See log/packed.rs for the files.
//!
//! A block is a part of a segment and need not begin or end with a record. Its content: how many bytes in front belong to a record
//! that began before (`lead`), whole records, and how many at the end are of one that goes on (`trail`).
//!
//! Every element of a document belongs to a node: its parent's node, its type and its name. The elements of an array have no
//! names, as those are 0, 1, 2... A node has a stream with its values (streams.rs). Another stream says which node comes after which. The one that
//! came last time is a 0 there, so documents with the same fields cost next to nothing.
use crate::base::compress::{ZSTD, expand};
use crate::storage::squeeze::{Dict, Writer, restore, squeeze};
use crate::storage::streams::{Back, In, MOST, Out, Parts, SMALL, var, zag};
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
/// Since version 0.1.72 what is taken apart is written as streams.rs has it.
const APART_3: u8 = 5;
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
/// Kinds of streams up to APART_2, beside numbers: those with a fixed point, and 16 random bits or more next to each other.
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

// ---- streams up to APART_2 ----

struct Old<'a> {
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
impl Old<'_> {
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
fn apart<'a>(d: &[u8], lead: usize, with: Option<&'a Writer>) -> Option<(Vec<u8>, Out<'a>)> {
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
    let mut out = vec![APART_3];
    for n in [d.len(), lead, at, h.kinds.len(), h.lens.len(), h.extra.len(), a.nodes.len(), a.other.len()] {
        var(&mut out, n as u64);
    }
    let mut o = Out::new(with);
    // (what belongs to records that lie in other blocks too)
    o.bytes(&d[..lead]);
    o.bytes(&d[at..]);
    o.nums(&h.kinds.iter().map(|k| *k as u64).collect::<Vec<_>>());
    o.bytes(&h.plain);
    o.bytes(&h.extras);
    for v in [&h.colls, &h.rids, &h.lens, &h.extra].into_iter().chain(&h.stamps) {
        o.nums(v);
    }
    o.flags(&a.same);
    o.nums(&a.other);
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
                o.count(n.nums.len());
                o.doubles(&n.nums);
            }
            9 | 16 | 17 | 18 => {
                o.count(n.nums.len());
                o.nums(&n.nums);
            }
            7 => {
                // seconds, five random bytes that a process keeps, and a counter
                o.count(n.bytes.len() / 12);
                for part in [0..4, 4..9, 9..12] {
                    let one = |b: &[u8]| b[part.clone()].iter().fold(0, |a, x| a << 8 | *x as u64);
                    o.nums(&n.bytes.chunks_exact(12).map(one).collect::<Vec<_>>());
                }
            }
            8 => {
                o.count(n.bytes.len());
                o.nums(&n.bytes.iter().map(|b| *b as u64).collect::<Vec<_>>());
            }
            2 | 13 | 14 => o.texts(&n.bytes),
            19 => o.decimals(&n.bytes),
            3 | 4 | 6 | 10 | 127 | 255 => {}
            _ => {
                o.count(n.nums.len());
                o.nums(&n.nums);
                o.bytes(&n.bytes);
            }
        }
    }
    Some((out, o))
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

/// Adds what this block has in common with others, for the dictionary: how it is to be read, the names and short texts in it, and the
/// beginning of a record.
pub fn common(d: &[u8], lead: usize, out: &mut Vec<u8>) {
    if let Some((_, o)) = apart(d, lead, None) {
        o.common().for_each(|b| out.extend_from_slice(&b[..b.len().min(COMMON)]));
        let rest = &d[lead..];
        out.extend_from_slice(&rest[..rest.len().min(COMMON / 4)]);
    }
}
/// No more than this of anything.
const COMMON: usize = 3000;

/// How to begin with a block: what was best for the one before.
#[derive(Clone, Copy, PartialEq, Default)]
pub enum Way {
    /// Not known: try both.
    #[default]
    Both,
    Apart,
    /// For so many more blocks. Then both are tried again: a single odd value may have spoiled one block, and those after it are as they were.
    Whole(u8),
}
/// Makes a block small. `lead`: where the first record in it begins. The result can be unpacked, and says what it was before.
pub fn pack(d: &[u8], lead: usize, way: &mut Way, sum: Sum, with: Option<&Writer>) -> Vec<u8> {
    let dict = with.map(|w| &*w.dict);
    let mut best: Option<Vec<u8>> = None;
    let mut back = vec![];
    let was_apart = *way == Way::Apart;
    if !matches!(way, Way::Whole(_)) {
        let z = apart(d, lead, with).map(|(mut z, o)| {
            o.end(&mut z);
            z
        });
        best = z.filter(|z| unpack(z, sum, dict, &mut back).is_some() && back == d);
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
    *way = match *way {
        _ if best[0] == APART_3 => Way::Apart,
        Way::Whole(n @ 1..) => Way::Whole(n - 1),
        Way::Whole(0) => Way::Both,
        _ if was_apart => Way::Both,
        _ => Way::Whole(15),
    };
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
    fn new(parent: u32, kind: u8, name: (usize, usize)) -> Column {
        Column { parent, kind, name, next: [NONE; 2], bytes: vec![], nums: vec![], at: 0, num: 0 }
    }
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
        APART | APART_2 | APART_3 => {}
        _ => return None,
    }
    let mut head = [0; 8];
    for h in &mut head {
        *h = d.var().filter(|n| *n < MOST)?;
    }
    let [size, lead, end, records, ..] = head;
    let Content { first, last, kinds, plain, extras, nums, same, other, names, cols } = if how == APART_3 { content(dict, d, &head)? } else { content_2(with, d, &head)? };
    let [colls, rids, lens, extra, ts, wall, term, flags] = nums;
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
/// Everything in a block that was taken apart.
struct Content {
    first: Vec<u8>,
    last: Vec<u8>,
    kinds: Vec<u8>,
    plain: Vec<u8>,
    extras: Vec<u8>,
    nums: [Vec<u64>; 8],
    same: Vec<u8>,
    other: Vec<u64>,
    names: Vec<u8>,
    cols: Vec<Column>,
}
/// How many there are of each of its numbers.
fn counts(head: &[usize; 8]) -> [usize; 8] {
    let [_, _, _, records, plains, ops, ..] = *head;
    [records, records, plains, ops, ops, ops, ops, ops]
}
fn content(dict: Option<&Dict>, mut d: In, head: &[usize; 8]) -> Option<Content> {
    let parts = Parts::read(dict, &mut d)?;
    let mut b = Back::new(dict, &parts, d);
    let [mut first, mut last, mut plain, mut extras, mut same, mut names]: [Vec<u8>; 6] = Default::default();
    let (mut kinds, mut other) = (vec![], vec![]);
    b.bytes(&mut first)?;
    b.bytes(&mut last)?;
    b.nums(head[3], &mut kinds)?;
    b.bytes(&mut plain)?;
    b.bytes(&mut extras)?;
    let mut nums: [Vec<u64>; 8] = Default::default();
    for (v, n) in nums.iter_mut().zip(counts(head)) {
        b.nums(n, v)?;
    }
    b.flags(&mut same)?;
    b.nums(head[7], &mut other)?;
    b.bytes(&mut names)?;
    let cols = columns(&mut b, &names, head[6])?;
    Some(Content { first, last, kinds: kinds.iter().map(|k| *k as u8).collect(), plain, extras, nums, same, other, names, cols })
}
/// The tree of fields that the documents had, by their names, and each one's values.
fn columns(b: &mut Back, names: &[u8], nodes: usize) -> Option<Vec<Column>> {
    let mut cols = vec![Column::new(NONE, 0, (0, 0))];
    let mut n = In(names);
    for _ in 1..nodes {
        let (parent, kind) = (n.var()? as u32, n.byte()?);
        let at = names.len() - n.0.len();
        let len = n.0.iter().position(|b| *b == 0)? + 1;
        n.take(len)?;
        let mut c = Column::new(parent, kind, (at, at + len));
        match kind {
            1 => {
                let n = b.count()?;
                b.doubles(n, &mut c.nums)?;
            }
            9 | 16 | 17 | 18 => {
                let n = b.count()?;
                b.nums(n, &mut c.nums)?;
            }
            7 => {
                let n = b.count()?;
                let mut parts: [Vec<u64>; 3] = Default::default();
                for p in &mut parts {
                    b.nums(n, p)?;
                }
                let [secs, five, count] = parts;
                c.bytes.reserve(12 * n);
                for ((s, f), k) in secs.iter().zip(&five).zip(&count) {
                    c.bytes.extend_from_slice(&s.to_be_bytes()[4..]);
                    c.bytes.extend_from_slice(&f.to_be_bytes()[3..]);
                    c.bytes.extend_from_slice(&k.to_be_bytes()[5..]);
                }
            }
            8 => {
                let (n, mut v) = (b.count()?, vec![]);
                b.nums(n, &mut v)?;
                c.bytes.extend(v.iter().map(|x| *x as u8));
            }
            2 | 13 | 14 => b.texts(&mut c.bytes)?,
            19 => b.decimals(&mut c.bytes)?,
            3 | 4 | 6 | 10 | 127 | 255 => {}
            _ => {
                let n = b.count()?;
                b.nums(n, &mut c.nums)?;
                b.bytes(&mut c.bytes)?;
            }
        }
        cols.push(c);
    }
    Some(cols)
}
/// The same, up to APART_2.
fn content_2(with: With, mut d: In, head: &[usize; 8]) -> Option<Content> {
    let (mut index, mut small, mut tmp) = (vec![], vec![], vec![]);
    part(with, &mut d, &mut index)?;
    part(with, &mut d, &mut small)?;
    let mut b = Old { with, index: In(&index), small: In(&small), big: d };
    let mut five: [Vec<u8>; 5] = Default::default();
    for v in &mut five {
        b.bytes(v)?;
    }
    let [first, last, kinds, plain, extras] = five;
    let mut nums: [Vec<u64>; 8] = Default::default();
    for (v, n) in nums.iter_mut().zip(counts(head)) {
        b.nums(n, &mut tmp, v)?;
    }
    let (mut same, mut other, mut names) = (vec![], vec![], vec![]);
    b.bytes(&mut same)?;
    b.nums(head[7], &mut tmp, &mut other)?;
    b.bytes(&mut names)?;
    let cols = columns_2(&mut b, &names, head[6], &mut tmp)?;
    Some(Content { first, last, kinds, plain, extras, nums, same, other, names, cols })
}
/// The same, up to APART_2.
fn columns_2(b: &mut Old, names: &[u8], nodes: usize, tmp: &mut Vec<u8>) -> Option<Vec<Column>> {
    let mut cols = vec![Column::new(NONE, 0, (0, 0))];
    let mut n = In(names);
    for _ in 1..nodes {
        let (parent, kind) = (n.var()? as u32, n.byte()?);
        let at = names.len() - n.0.len();
        let len = n.0.iter().position(|b| *b == 0)? + 1;
        n.take(len)?;
        let mut c = Column::new(parent, kind, (at, at + len));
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
            let dict = Writer::train(&d, &d[..500]);
            let with = dict.as_ref().filter(|_| round % 2 == 0);
            for (i, block) in d.chunks(size).enumerate() {
                let next = starts[starts.partition_point(|s| *s < i * size)..].first().map_or(block.len(), |s| s - i * size);
                let z = pack(block, next.min(block.len()), &mut way, sum, with);
                let mut out = b"kept".to_vec();
                assert!(unpack(&z, sum, with.map(|w| &*w.dict), &mut out).is_some() && out[4..] == *block && z.len() <= block.len() + 1, "round {round}, block {i}");
            }
        }
    }
    /// A block that can't be taken apart must not keep those after it from it.
    #[test]
    fn one_odd_block_does_no_harm() {
        let (mut o, mut r) = (vec![], Rnd(9));
        for i in 0..300u32 {
            let mut d = vec![];
            let all = d.begin();
            d.i32("aFieldWithALongName", r.next(200) as i32);
            d.end(all);
            let at = o.len();
            [d.len() as u32 | 1 << 28, 9, i, 0].iter().for_each(|h| o.extend_from_slice(&h.to_le_bytes()));
            o.extend_from_slice(&d);
            let s = sum(&o[at..]).unwrap();
            o[at + 12..at + 16].copy_from_slice(&s.to_le_bytes());
            o.resize(o.len().next_multiple_of(8), 0);
        }
        let mut odd = o.clone();
        odd[12] ^= 1; // a wrong checksum
        let mut way = Way::Both;
        let kinds: Vec<u8> = [&o, &odd, &o, &odd, &odd].into_iter().chain(std::iter::repeat_n(&o, 18)).map(|b| pack(b, 0, &mut way, sum, None)[0]).collect();
        assert_eq!(kinds[..5], [APART_3, WHOLE_2, APART_3, WHOLE_2, WHOLE_2]);
        assert_eq!(kinds[22], APART_3, "{kinds:?}");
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

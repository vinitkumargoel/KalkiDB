//! The fields of a full segment's documents in a small file of their own, so that columns (cols/) can be made without reading the
//! documents. That only matters when these don't fit in memory, and only then the files are made.
//!
//! There is one for a segment: "<slot>.fld". Records in a full segment never change, so neither does this file. What may change is
//! whether a record is still the newest of its document: whoever reads the file asks for each one whether the document is where it says.
//! The files hold nothing that the segments don't. Nobody waits for them to be on disk, and one that is missing, damaged or belongs
//! to other records only means that the documents are read.
//!
//! File: MAGIC, u64 sequence number, u64 length and u64 chain of the segment, the key of hashes, u32 sizes of the directory, u64 hash of
//! all before, u64 hash of the directory, the directory (compressed), and the streams. For each collection with enough records it
//! has their ids and places, and for each field a stream with a type for each record, and values or numbers of values.
use crate::base::{fail, sys};
use crate::base::sys::{FileExt, private};
use crate::types::bson::{hash_bytes, rd32, rd64};
use std::io;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use super::{Log, PUT, SEG, SLOTS, SegInfo};
use super::memory::{PIECE, fetch, in_memory};
use std::sync::atomic::Ordering::*;
use super::patch::LEAST as LEAST_PATCHED;
use crate::types::bson::{ARRAY, BOOL, DATE, DOC, DOUBLE, El, I32, I64, MISSING, NULL, hash_key, hash_secret, iter};
use crate::base::compress::{ZSTD, compress, expand};

const MAGIC: &[u8; 8] = b"KALKFLD1";
const HEAD: usize = 80;
const TINY: bool = cfg!(feature = "tiny-segments");
/// Collections with fewer records in a segment are left out.
const LEAST: usize = if TINY { 8 } else { 1024 };
/// The most fields of a collection that are looked at.
const FIELDS: usize = 64;
/// Values of another kind than numbers are numbered, up to so many different ones and bytes of them.
const MOST: usize = if TINY { 60 } else { 60_000 };
const ROOM: usize = 4 << 20;
/// Longer values are not kept, and a field of longer ones on average not as hashes either.
const LONG: usize = 1 << 10;
const WORDY: usize = 48;
/// All streams together may take one part in so many of what the segment does.
const SHARE: u64 = 10;

/// How a field is kept.
const SKIPPED: u8 = 0;
const VALUES: u8 = 1;
const HASHES: u8 = 2;

#[derive(Clone, Copy, Default, Debug)]
struct Chunk {
    at: u64,
    len: u32,
    hash: u64,
}
struct Kept {
    path: Vec<u8>,
    kind: u8,
    /// Arrays were met at this path, so nothing is known of what lies inside.
    arrays: bool,
    at: Chunk,
}
struct Part {
    coll: u32,
    rows: usize,
    /// All paths of up to two names are listed.
    whole: bool,
    places: Chunk,
    fields: Vec<Kept>,
}
/// What the file of a segment has.
pub struct Strip {
    pub slot: usize,
    pub seq: u64,
    chain: u64,
    file: File,
    parts: Vec<Part>,
}
/// The values of one field, or what stands for them.
pub enum Vals {
    /// No document has it.
    None,
    Hashes(Vec<u32>),
    Some { types: Vec<u8>, nums: Vec<u64>, codes: Vec<u16>, dict: Vec<(u8, Box<[u8]>)> },
}

// ---- streams ----

fn put(o: &mut Vec<u8>, b: &[u8]) {
    let at = o.len();
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(&[0; 4]);
    compress(ZSTD, b, o);
    let n = (o.len() - at - 8) as u32;
    o[at + 4..at + 8].copy_from_slice(&n.to_le_bytes());
}
fn take(b: &mut &[u8]) -> Option<Vec<u8>> {
    let (h, rest) = b.split_at_checked(8)?;
    let (z, rest) = rest.split_at_checked(rd32(&h[4..]) as usize)?;
    let mut o = vec![];
    let size = rd32(h) as usize;
    (size <= 1 << 28 && expand(ZSTD, z, size, &mut o)).then_some(())?;
    *b = rest;
    Some(o)
}
fn zig(v: u64) -> u64 {
    (v << 1) ^ ((v as i64 >> 63) as u64)
}
fn zag(v: u64) -> u64 {
    (v >> 1) ^ (v & 1).wrapping_neg()
}
/// Numbers, or the steps from one to the next if these are smaller: first the lowest byte of all, then the next one, and so on.
fn put_nums(o: &mut Vec<u8>, v: &[u64], steps: bool) {
    let mut last = 0;
    let to: Vec<u64> = if steps { v.iter().map(|x| zig(x.wrapping_sub(std::mem::replace(&mut last, *x)))).collect() } else { vec![] };
    let less = steps && to.iter().skip(1).fold(0, |a, x| a | x) < v.iter().fold(0, |a, x| a | x);
    let v = if less { &to } else { v };
    let width = 8 - v.iter().fold(0, |a, x| a | x).leading_zeros() as usize / 8;
    let mut b = Vec::with_capacity(2 + v.len() * width);
    b.extend_from_slice(&[less as u8, width as u8]);
    (0..width).for_each(|w| b.extend(v.iter().map(|x| (x >> (8 * w)) as u8)));
    put(o, &b);
}
fn take_nums(b: &mut &[u8], n: usize) -> Option<Vec<u64>> {
    let b = take(b)?;
    let (less, width) = (*b.first()? != 0, *b.get(1)? as usize);
    if width > 8 || b.len() != 2 + n * width {
        return None;
    }
    let mut v = vec![0u64; n];
    for w in 0..width {
        for (x, y) in v.iter_mut().zip(&b[2 + w * n..]) {
            *x |= (*y as u64) << (8 * w);
        }
    }
    if less {
        let mut last = 0u64;
        v.iter_mut().for_each(|x| {
            last = last.wrapping_add(zag(*x));
            *x = last;
        });
    }
    Some(v)
}

// ---- making them ----

fn number(e: &El) -> Option<u64> {
    match e.t {
        I32 => Some(rd32(e.v) as i32 as i64 as u64),
        I64 | DOUBLE | DATE => Some(rd64(e.v)),
        BOOL => Some(e.v[0] as u64),
        NULL | MISSING => Some(0),
        _ => None,
    }
}
struct Field {
    path: Vec<u8>,
    types: Vec<u8>,
    nums: Vec<u64>,
    codes: Vec<u16>,
    dict: Vec<(u8, Box<[u8]>)>,
    find: HashMap<u64, u16, std::hash::BuildHasherDefault<crate::base::hash::Hash64>>,
    hashes: Option<Vec<u32>>,
    /// Bytes of the different values, and of all.
    bytes: usize,
    all: usize,
    rows: usize,
    skipped: bool,
    arrays: bool,
    /// Where the fields inside begin: tried first for the next document.
    next: Vec<usize>,
}
impl Field {
    fn new(path: Vec<u8>) -> Field {
        let skipped = path == b"_id";
        Field { path, types: vec![], nums: vec![], codes: vec![], dict: vec![], find: HashMap::default(), hashes: None, bytes: 0, all: 0, rows: 0, skipped, arrays: false, next: vec![] }
    }
    fn skip(&mut self) {
        *self = Field { rows: self.rows, skipped: true, arrays: self.arrays, next: std::mem::take(&mut self.next), ..Field::new(std::mem::take(&mut self.path)) };
    }
    fn put(&mut self, e: &El) {
        self.rows += 1;
        if self.skipped {
            return;
        }
        if let Some(h) = &mut self.hashes {
            h.push(crate::storage::cols::hash32(e));
            self.all += e.v.len();
            return;
        }
        if let Some(x) = number(e) {
            self.types.push(e.t);
            if !matches!(e.t, NULL | MISSING) {
                self.nums.push(x);
            }
            return;
        }
        // to compare whole documents and arrays is rare, and other values are too long
        if matches!(e.t, DOC | ARRAY) || e.v.len() > LONG {
            return self.skip();
        }
        self.all += e.v.len();
        let h = hash_secret(e.t as u64, e.v);
        let c = match self.find.get(&h) {
            Some(c) if self.dict[*c as usize].0 == e.t && *self.dict[*c as usize].1 == *e.v => *c,
            Some(_) => return self.skip(),
            None if self.dict.len() < MOST && self.bytes < ROOM => {
                let c = self.dict.len() as u16;
                self.dict.push((e.t, e.v.into()));
                self.find.insert(h, c);
                self.bytes += e.v.len() + 16;
                c
            }
            // a column can't number so many either, and keeps hashes
            None if self.dict.len() >= MOST && self.all / self.codes.len() <= WORDY => {
                self.hash();
                self.hashes.as_mut().unwrap().push(crate::storage::cols::hash32(e));
                return;
            }
            None => return self.skip(),
        };
        self.types.push(e.t);
        self.codes.push(c);
    }
    fn hash(&mut self) {
        let mut h = Vec::with_capacity(self.types.len() * 2);
        let v = Vals::Some { types: std::mem::take(&mut self.types), nums: std::mem::take(&mut self.nums), codes: std::mem::take(&mut self.codes), dict: std::mem::take(&mut self.dict) };
        v.each(&mut |_, e| h.push(crate::storage::cols::hash32(e)));
        self.find = HashMap::default();
        self.hashes = Some(h);
    }
    /// None of the documents before this one had it.
    fn fill(&mut self, rows: usize) {
        while self.rows < rows {
            self.put(&El::MISSING);
        }
    }
    fn stream(&self) -> Option<(u8, Vec<u8>)> {
        let mut o = vec![];
        if let Some(h) = &self.hashes {
            if self.all / h.len().max(1) > WORDY {
                return None;
            }
            h.iter().for_each(|x| o.extend_from_slice(&x.to_le_bytes()));
            return Some((HASHES, o));
        }
        if self.skipped {
            return None;
        }
        put(&mut o, &self.types);
        put_nums(&mut o, &self.nums, !self.types.contains(&DOUBLE));
        put_nums(&mut o, &self.codes.iter().map(|c| *c as u64).collect::<Vec<_>>(), false);
        let mut d = Vec::with_capacity(self.bytes);
        for (t, v) in &self.dict {
            d.push(*t);
            d.extend_from_slice(&(v.len() as u16).to_le_bytes());
            d.extend_from_slice(v);
        }
        put(&mut o, &d);
        Some((VALUES, o))
    }
}
/// The records of one collection in a segment.
struct Making {
    coll: u32,
    rids: Vec<u64>,
    places: Vec<u64>,
    fields: Vec<Field>,
    next: Vec<usize>,
    whole: bool,
}
impl Making {
    /// The field with this path. They come in the same order in most documents: `next` has the one that was `k`th before.
    fn field(&mut self, inside: Option<usize>, k: usize, name: &[u8]) -> Option<usize> {
        let base = inside.map_or(0, |i| self.fields[i].path.len() + 1);
        let next = inside.map_or(&self.next, |i| &self.fields[i].next);
        let same = |f: &Field| f.path.len() == base + name.len() && &f.path[base..] == name && inside.is_none_or(|i| f.path[..base - 1] == self.fields[i].path[..] && f.path[base - 1] == b'.');
        let at = match next.get(k) {
            Some(&i) if same(&self.fields[i]) => return Some(i),
            _ => self.fields.iter().position(same),
        };
        let at = match at {
            Some(i) => i,
            None if self.fields.len() >= FIELDS => {
                self.whole = false;
                return None;
            }
            None => {
                let mut path = inside.map_or(vec![], |i| [&self.fields[i].path[..], b"."].concat());
                path.extend_from_slice(name);
                self.fields.push(Field::new(path));
                self.fields.len() - 1
            }
        };
        let next = match inside {
            Some(i) => &mut self.fields[i].next,
            None => &mut self.next,
        };
        if next.len() <= k {
            next.resize(k + 1, at);
        }
        next[k] = at;
        Some(at)
    }
    fn add(&mut self, rid: u32, pos: u64, doc: &[u8]) {
        let row = self.rids.len();
        self.rids.push(rid as u64);
        self.places.push(pos / 8);
        for (k, e) in iter(doc).enumerate() {
            // no path leads to a name with a dot
            if e.key.contains(&b'.') {
                continue;
            }
            let Some(i) = self.field(None, k, e.key) else { continue };
            let f = &mut self.fields[i];
            f.fill(row);
            // only the first of a name counts
            if f.rows > row {
                continue;
            }
            f.put(&e);
            f.arrays |= e.t == ARRAY;
            if e.t != DOC {
                continue;
            }
            for (k, e) in iter(e.v).enumerate().filter(|(_, e)| !e.key.contains(&b'.')) {
                let Some(j) = self.field(Some(i), k, e.key) else { continue };
                let f = &mut self.fields[j];
                f.fill(row);
                if f.rows == row {
                    f.put(&e);
                    f.arrays |= e.t == ARRAY;
                }
            }
        }
    }
}

// ---- reading them ----

impl Vals {
    /// Calls f with each row and what its document has there.
    pub fn each(&self, f: &mut dyn FnMut(usize, &El)) {
        let Vals::Some { types, nums, codes, dict } = self else { return };
        let (mut n, mut c) = (0, 0);
        for (i, &t) in types.iter().enumerate() {
            let b;
            let v: &[u8] = match t {
                NULL | MISSING => &[],
                I32 | I64 | DOUBLE | DATE | BOOL => {
                    b = nums[n].to_le_bytes();
                    n += 1;
                    &b[..match t {
                        I32 => 4,
                        BOOL => 1,
                        _ => 8,
                    }]
                }
                _ => {
                    c += 1;
                    &dict[codes[c - 1] as usize].1
                }
            };
            f(i, &El { t, key: b"", v });
        }
    }
    fn read(b: &[u8], kind: u8, rows: usize) -> Option<Vals> {
        if kind == HASHES {
            return (b.len() == rows * 4).then(|| Vals::Hashes(b.chunks_exact(4).map(rd32).collect()));
        }
        let mut b = b;
        let types = take(&mut b)?;
        let fixed = types.iter().filter(|t| matches!(**t, I32 | I64 | DOUBLE | DATE | BOOL)).count();
        let empty = types.iter().filter(|t| matches!(**t, NULL | MISSING)).count();
        let nums = take_nums(&mut b, fixed)?;
        let codes: Vec<u16> = take_nums(&mut b, types.len().checked_sub(fixed + empty)?)?.into_iter().map(|c| c as u16).collect();
        let (d, mut dict) = (take(&mut b)?, vec![]);
        let mut d = &d[..];
        while let Some((h, rest)) = d.split_at_checked(3) {
            let (v, rest) = rest.split_at_checked(u16::from_le_bytes([h[1], h[2]]) as usize)?;
            dict.push((h[0], v.into()));
            d = rest;
        }
        (types.len() == rows && codes.iter().all(|c| (*c as usize) < dict.len())).then_some(Vals::Some { types, nums, codes, dict })
    }
}
impl Strip {
    fn part(&self, coll: u32) -> Option<&Part> {
        self.parts.iter().find(|p| p.coll == coll)
    }
    /// How many records of a collection it has.
    pub fn rows(&self, coll: u32) -> usize {
        self.part(coll).map_or(0, |p| p.rows)
    }
    /// Does it know what the documents of a collection have at this path?
    pub fn knows(&self, coll: u32, path: &str) -> bool {
        self.part(coll).is_some_and(|p| p.of(path.as_bytes()).is_some())
    }
    fn chunk(&self, c: &Chunk) -> Option<Vec<u8>> {
        let mut b = vec![0; c.len as usize];
        self.file.read_exact_at(&mut b, c.at).ok()?;
        (hash_bytes(7, &b) == c.hash).then_some(b)
    }
    /// The ids of a collection's records here, and their offsets in the log.
    pub fn places(&self, coll: u32) -> Option<Vec<(u32, u64)>> {
        let p = self.part(coll)?;
        let b = self.chunk(&p.places)?;
        let mut b = &b[..];
        let (rids, at) = (take_nums(&mut b, p.rows)?, take_nums(&mut b, p.rows)?);
        Some(rids.iter().zip(&at).map(|(r, a)| (*r as u32, self.slot as u64 * SEG + a * 8)).collect())
    }
    /// What they have at a path, in the same order.
    pub fn vals(&self, coll: u32, path: &str) -> Option<Vals> {
        let p = self.part(coll)?;
        match p.of(path.as_bytes())? {
            None => Some(Vals::None),
            Some(k) => Vals::read(&self.chunk(&k.at)?, k.kind, p.rows),
        }
    }
    fn open(path: &Path, slot: usize, seg: &SegInfo) -> Option<Strip> {
        let file = File::open(path).ok()?;
        let mut h = [0; HEAD];
        file.read_exact_at(&mut h, 0).ok()?;
        let seq = rd64(&h[8..]);
        let key = hash_key(None);
        let same = &h[..8] == MAGIC && hash_bytes(8, &h[..64]) == rd64(&h[64..]) && seq == seg.seq.load(Acquire) && rd64(&h[16..]) == seg.used.load(Acquire) as u64 && rd64(&h[24..]) == seg.chain.load(Relaxed);
        if !same || (0..3).any(|i| rd64(&h[32 + 8 * i..]) != key[i]) {
            return None;
        }
        let (size, len) = (rd32(&h[56..]) as usize, rd32(&h[60..]) as usize);
        let mut z = vec![0; len.min(1 << 24)];
        file.read_exact_at(&mut z, HEAD as u64).ok()?;
        let mut b = vec![];
        if hash_bytes(9, &z) != rd64(&h[72..]) || size > 1 << 24 || !expand(ZSTD, &z, size, &mut b) {
            return None;
        }
        Some(Strip { slot, seq, chain: rd64(&h[24..]), file, parts: parts(&b)? })
    }
}
impl Part {
    /// How a path is kept. Some(None): no document has it. None: there is no telling.
    fn of(&self, path: &[u8]) -> Option<Option<&Kept>> {
        let find = |p: &[u8]| self.fields.iter().find(|f| f.path == p);
        let top = path.iter().position(|c| *c == b'.');
        if let Some(n) = top
            && find(&path[..n]).is_some_and(|f| f.arrays)
        {
            return None;
        }
        match find(path) {
            Some(f) => (f.kind != SKIPPED).then_some(Some(f)),
            None if !self.whole => None,
            // what lies deeper is not listed
            None => top.is_none_or(|n| !path[n + 1..].contains(&b'.')).then_some(None),
        }
    }
}
fn parts(b: &[u8]) -> Option<Vec<Part>> {
    let mut b = b;
    let mut cut = |n: usize| {
        let (a, rest) = b.split_at_checked(n)?;
        b = rest;
        Some(a)
    };
    let chunk = |b: &[u8]| Chunk { at: rd64(b), len: rd32(&b[8..]), hash: rd64(&b[12..]) };
    let mut all = vec![];
    for _ in 0..rd32(cut(4)?) {
        let h = cut(13)?;
        let (coll, rows, n, whole) = (rd32(h), rd32(&h[4..]) as usize, rd32(&h[8..]), h[12] != 0);
        let places = chunk(cut(20)?);
        let mut fields = vec![];
        for _ in 0..n {
            let h = cut(26)?;
            let path = cut(rd32(h) as usize)?.to_vec();
            fields.push(Kept { path, kind: h[4], arrays: h[5] != 0, at: chunk(&h[6..]) });
        }
        all.push(Part { coll, rows, whole, places, fields });
    }
    Some(all)
}

impl Log {
    fn strip_path(&self, slot: usize) -> PathBuf {
        self.dir.join(format!("{slot:05}.fld"))
    }
    /// The files of all segments that have one, and how many bytes these segments have beside those of all.
    pub fn strips(&self) -> (Vec<Arc<Strip>>, u64, u64) {
        self.find_strips();
        let known = self.strips.lock().unwrap();
        let (mut all, mut with, mut of) = (vec![], 0, 0);
        for (slot, s) in self.segs.iter().enumerate() {
            let (seq, used) = (s.seq.load(Acquire), s.used.load(Relaxed) as u64);
            if seq == 0 {
                continue;
            }
            of += used;
            if let Some(x) = known.get(&slot).filter(|x| x.seq == seq) {
                with += used;
                all.push(x.clone());
            }
        }
        all.sort_unstable_by_key(|s| s.seq);
        (all, with, of)
    }
    /// Is this still the segment that the slot has? Ask with a collection locked: its documents stay where they are then.
    pub fn is_at(&self, s: &Strip) -> bool {
        let seg = &self.segs[s.slot];
        seg.seq.load(Acquire) == s.seq && seg.chain.load(Relaxed) == s.chain
    }
    pub(super) fn drop_strip(&self, slot: usize) {
        if self.strips.lock().unwrap().remove(&slot).is_some() {
            _ = std::fs::remove_file(self.strip_path(slot));
        }
    }
    /// Looks for the files that are there, once, and deletes those of no use. That reads a little of each, so hold no lock at first.
    pub fn find_strips(&self) {
        self.stripped.call_once(|| self.look_for_strips());
    }
    fn look_for_strips(&self) {
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            let Some(n) = name.strip_suffix(".new").unwrap_or(&name).strip_suffix(".fld") else { continue };
            let strip = n.parse().ok().filter(|s| *s < SLOTS && !name.ends_with(".new")).and_then(|slot| Strip::open(&e.path(), slot, &self.segs[slot]));
            match strip {
                Some(s) => _ = self.strips.lock().unwrap().insert(s.slot, Arc::new(s)),
                None => _ = std::fs::remove_file(e.path()),
            }
        }
    }
    /// Makes the files of full segments until the server stops, once the data has outgrown memory.
    pub fn strip_loop(&self) {
        // all that serve clients come first
        sys::patient(19);
        self.find_strips();
        let pause = || std::thread::sleep(Duration::from_millis(if TINY { 20 } else { 500 }));
        let mut vain = HashSet::new();
        while !self.stop.load(Relaxed) && !fail::failed() && !self.gone() {
            let next = if self.is_wide() || TINY { self.next_strip(&vain) } else { None };
            let Some((slot, seq)) = next else {
                pause();
                continue;
            };
            // compressing helps more, and needs the same cores
            if self.packing.load(Relaxed) && !TINY {
                pause();
                continue;
            }
            // what has left memory is read only while nobody else waits for the disk
            let there = in_memory(self.addr(slot as u64 * SEG + SEG / 4) as usize, 1 << 16) && in_memory(self.addr(slot as u64 * SEG + SEG / 2) as usize, 1 << 16);
            if !there && self.is_cold() && !TINY && !self.packs.keeps(slot) {
                pause();
                continue;
            }
            match self.make_strip(slot, seq, there) {
                Ok(true) => {}
                // not again before the next start
                _ => _ = vain.insert(seq),
            }
        }
    }
    /// The oldest segment that is full, on disk and mostly in use, and has no such file.
    fn next_strip(&self, vain: &HashSet<u64>) -> Option<(usize, u64)> {
        let sure = self.listed.lock().unwrap().0;
        let has = self.strips.lock().unwrap();
        let all = self.segs.iter().enumerate().map(|(i, s)| (i, s.seq.load(Acquire), s));
        let full = all.filter(|(i, seq, s)| *seq != 0 && *seq < sure && !vain.contains(seq) && s.live.load(Relaxed) > s.used.load(Relaxed) / 2 && has.get(i).is_none_or(|x| x.seq != *seq));
        full.min_by_key(|x| x.1).map(|x| (x.0, x.1))
    }
    /// False: it can't be made, or the server ends. True as well when the segment was cleaned away meanwhile and needs none.
    fn make_strip(&self, slot: usize, seq: u64, there: bool) -> io::Result<bool> {
        let (end, chain) = (self.end(slot), self.segs[slot].chain.load(Relaxed));
        let mut all = match self.take_apart(slot, seq, there, end) {
            Ok(all) => all,
            Err(done) => return Ok(done),
        };
        let kept = smallest(&mut all, (end - Log::first(slot)) / SHARE);
        let (dir, data) = lay_out(&all, &kept);
        let Some(head) = heading(&dir, seq, self.segs[slot].used.load(Acquire) as u64, chain) else { return Ok(false) };
        let (to, new) = (self.strip_path(slot), self.strip_path(slot).with_extension("fld.new"));
        let mut file = private(&new)?;
        file.write_all(&head)?;
        file.write_all(&data)?;
        drop(file);
        let _still = self.reading.read().unwrap();
        if self.segs[slot].seq.load(Acquire) != seq {
            _ = std::fs::remove_file(&new);
            return Ok(true);
        }
        sys::replace(&new, &to)?;
        let Some(s) = Strip::open(&to, slot, &self.segs[slot]) else { return Ok(false) };
        self.strips.lock().unwrap().insert(slot, Arc::new(s));
        Ok(true)
    }
    /// The fields of a segment's documents, for each collection that has enough of them there. Otherwise what make_strip() returns.
    fn take_apart(&self, slot: usize, seq: u64, there: bool, end: u64) -> Result<Vec<Making>, bool> {
        let mut all: HashMap<u32, Making> = HashMap::new();
        let mut few: HashMap<u32, usize> = HashMap::new();
        let mut copy = vec![];
        // which collections have enough records is seen first: the others' need not be taken apart
        for pass in 0..2 {
            let mut off = Log::first(slot);
            while off < end {
                if self.stop.load(Relaxed) || self.gone() {
                    return Err(false);
                }
                let to = (off / PIECE + 1) * PIECE;
                if !there && pass == 0 {
                    fetch(&mut vec![self.part(off, to.min(end) - off)]);
                }
                let _still = self.reading.read().unwrap();
                if self.segs[slot].seq.load(Acquire) != seq {
                    return Err(true); // cleaned away
                }
                while off < end && off < to {
                    // (one that is damaged ends it)
                    let Some(r) = self.step(off) else { return Err(false) };
                    if r.kind & 3 == PUT {
                        if pass == 0 {
                            *few.entry(r.coll).or_default() += 1;
                        } else if few[&r.coll] >= LEAST {
                            if self.is_hurt(off) {
                                return Err(false); // the documents are read, and whoever does so hears of it
                            }
                            let m = all.entry(r.coll).or_insert_with(|| Making { coll: r.coll, rids: vec![], places: vec![], fields: vec![], next: vec![], whole: true });
                            // A large document may just get a patch, which goes over it in memory. The file has it as it was written, or not at all:
                            // a power cut may take the patch away again. (none gets one in a replica set)
                            if r.data.len() < LEAST_PATCHED || self.replicated() {
                                m.add(r.rid, off % SEG, r.data);
                            } else {
                                copy.clear();
                                copy.extend_from_slice(r.data);
                                if self.as_written(off, &r, &copy) {
                                    m.add(r.rid, off % SEG, &copy);
                                }
                            }
                        }
                    }
                    off += r.size;
                }
            }
        }
        let mut all: Vec<Making> = all.into_values().collect();
        all.sort_unstable_by_key(|m| m.coll);
        Ok(all)
    }
}
/// The streams to keep, by the places of their collection and field: the smallest, up to so many bytes together.
fn smallest(all: &mut [Making], mut left: u64) -> HashMap<(usize, usize), (u8, Vec<u8>)> {
    let mut streams = vec![];
    for (k, m) in all.iter_mut().enumerate() {
        let rows = m.rids.len();
        for (i, f) in m.fields.iter_mut().enumerate() {
            f.fill(rows);
            if let Some((kind, b)) = f.stream() {
                streams.push((b.len(), k, i, kind, b));
            }
        }
    }
    streams.sort_unstable_by_key(|s| (s.0, s.1, s.2));
    let mut kept = HashMap::new();
    for (n, k, i, kind, b) in streams {
        left = left.saturating_sub(n as u64);
        if left > 0 {
            kept.insert((k, i), (kind, b));
        }
    }
    kept
}
/// The directory and the streams one after the other. Places are counted from the first of them.
fn lay_out(all: &[Making], kept: &HashMap<(usize, usize), (u8, Vec<u8>)>) -> (Vec<Part>, Vec<u8>) {
    let mut data = vec![];
    let mut chunk = |b: &[u8]| {
        let c = Chunk { at: data.len() as u64, len: b.len() as u32, hash: hash_bytes(7, b) };
        data.extend_from_slice(b);
        c
    };
    let mut dir = vec![];
    for (k, m) in all.iter().enumerate() {
        let mut b = vec![];
        put_nums(&mut b, &m.rids, true);
        put_nums(&mut b, &m.places, true);
        let places = chunk(&b);
        let fields = m.fields.iter().enumerate().map(|(i, f)| match kept.get(&(k, i)) {
            Some((kind, b)) => Kept { path: f.path.clone(), kind: *kind, arrays: f.arrays, at: chunk(b) },
            None => Kept { path: f.path.clone(), kind: SKIPPED, arrays: f.arrays, at: Chunk::default() },
        });
        let fields = fields.collect();
        dir.push(Part { coll: m.coll, rows: m.rids.len(), whole: m.whole, places, fields });
    }
    (dir, data)
}
/// What comes before the streams, in whole blocks. None: the directory takes more room compressed than it does otherwise.
fn heading(dir: &[Part], seq: u64, used: u64, chain: u64) -> Option<Vec<u8>> {
    let plain = |shift: u64| {
        let mut d = (dir.len() as u32).to_le_bytes().to_vec();
        let put = |d: &mut Vec<u8>, c: &Chunk| {
            d.extend_from_slice(&(c.at + shift).to_le_bytes());
            d.extend_from_slice(&c.len.to_le_bytes());
            d.extend_from_slice(&c.hash.to_le_bytes());
        };
        for p in dir {
            [p.coll, p.rows as u32, p.fields.len() as u32].iter().for_each(|x| d.extend_from_slice(&x.to_le_bytes()));
            d.push(p.whole as u8);
            put(&mut d, &p.places);
            for f in &p.fields {
                d.extend_from_slice(&(f.path.len() as u32).to_le_bytes());
                d.extend_from_slice(&[f.kind, f.arrays as u8]);
                put(&mut d, &f.at);
                d.extend_from_slice(&f.path);
            }
        }
        d
    };
    // room for the directory in whole blocks
    let start = (HEAD + plain(0).len() + 1024).next_multiple_of(4096);
    let d = plain(start as u64);
    let mut z = vec![];
    compress(ZSTD, &d, &mut z);
    if HEAD + z.len() > start {
        return None;
    }
    let mut o = MAGIC.to_vec();
    [seq, used, chain].iter().chain(hash_key(None)).for_each(|x| o.extend_from_slice(&x.to_le_bytes()));
    [d.len() as u32, z.len() as u32].iter().for_each(|x| o.extend_from_slice(&x.to_le_bytes()));
    let sum = hash_bytes(8, &o);
    o.extend_from_slice(&sum.to_le_bytes());
    o.extend_from_slice(&hash_bytes(9, &z).to_le_bytes());
    o.extend_from_slice(&z);
    o.resize(start, 0);
    Some(o)
}

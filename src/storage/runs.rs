//! Sorts and groups that outgrow their share of memory: sorted runs go to a file without a name in the data folder and are
//! merged in the end. The system removes the file when the command ends, however it ends.
use crate::base::err::*;
use crate::storage::log::Log;
use crate::base::sys::{self, FileExt, OpenOptionsExt};
use crate::base::work;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What a sort may hold in memory. In crash tests little, so that they sort on disk as well.
pub const SORT_MEM: usize = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 100 << 20 };
/// The same on a machine with little memory. While other large commands run it may be less: see `Mem::full`.
pub fn share() -> usize {
    SORT_MEM.min(work::machine() as usize / 8)
}
/// What a $group may hold in memory, and stages whose results depend on many documents. It is more: they lose more time on disk than a sort does.
pub fn group_share() -> usize {
    const MOST: usize = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 400 << 20 };
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| MOST.min(work::machine() as usize / 8))
}
/// Memory for reading all runs back.
const READ: usize = 16 << 20;
/// In front of each item: the length of its key, the length of its document, its number.
const HEAD: usize = 16;
fn head(key: &[u8], n: u64, doc: &[u8]) -> [u8; HEAD] {
    let mut h = [0; HEAD];
    h[..4].copy_from_slice(&(key.len() as u32).to_le_bytes());
    h[4..8].copy_from_slice(&(doc.len() as u32).to_le_bytes());
    h[8..].copy_from_slice(&n.to_le_bytes());
    h
}
/// The two lengths there.
fn lens(h: &[u8]) -> (usize, usize) {
    let n = |at: usize| u32::from_le_bytes(h[at..at + 4].try_into().unwrap()) as usize;
    (n(0), n(4))
}

/// What a $sort holds in memory, or a $group before it goes to disk. Keys and documents share a few large blocks: millions of small ones take more room, and
/// the allocator puts them together again in one go some time after they are freed, which may be while a lock is held.
#[derive(Default)]
pub struct Items {
    blocks: Vec<Vec<u8>>,
    list: Vec<Item>,
    bytes: usize,
}
#[derive(Clone, Copy)]
struct Item {
    /// The first bytes of the key, which decide most comparisons.
    first: u64,
    n: u64,
    block: u32,
    at: u32,
    key: u32,
    doc: u32,
}
impl Item {
    fn key<'a>(&self, blocks: &'a [Vec<u8>]) -> &'a [u8] {
        &blocks[self.block as usize][self.at as usize..][..self.key as usize]
    }
    fn doc<'a>(&self, blocks: &'a [Vec<u8>]) -> &'a [u8] {
        &blocks[self.block as usize][(self.at + self.key) as usize..][..self.doc as usize]
    }
    fn cmp(&self, o: &Item, blocks: &[Vec<u8>]) -> std::cmp::Ordering {
        self.first.cmp(&o.first).then_with(|| self.key(blocks).cmp(o.key(blocks))).then(self.n.cmp(&o.n))
    }
}
/// What an item takes besides its bytes while the list has twice the room it needs.
const LISTED: usize = 2 * std::mem::size_of::<Item>();
const BLOCK: usize = 1 << 20;
impl Items {
    pub fn len(&self) -> usize {
        self.list.len()
    }
    /// Memory in use.
    pub fn size(&self) -> usize {
        self.bytes + self.list.len() * LISTED
    }
    /// Adds an item. `more` may write something after the document.
    pub fn push(&mut self, key: &[u8], n: u64, doc: &[u8], more: impl FnOnce(&mut Vec<u8>)) {
        let need = key.len() + doc.len();
        if self.blocks.last().is_none_or(|b| b.capacity() - b.len() < need) {
            let room = self.blocks.last().map_or(4096, |b| (b.capacity() * 2).min(BLOCK));
            self.blocks.push(Vec::with_capacity(room.max(need)));
        }
        let block = self.blocks.len() - 1;
        let b = &mut self.blocks[block];
        let at = b.len();
        b.extend_from_slice(key);
        b.extend_from_slice(doc);
        more(b);
        let all = b.len() - at;
        let mut first = [0; 8];
        let k = key.len().min(8);
        first[..k].copy_from_slice(&key[..k]);
        self.bytes += all;
        self.list.push(Item { first: u64::from_be_bytes(first), n, block: block as u32, at: at as u32, key: key.len() as u32, doc: (all - key.len()) as u32 });
    }
    /// Keeps the first `top` items in order. Gives the key from which on no later item can be one of them.
    pub fn keep(&mut self, top: usize) -> Option<Vec<u8>> {
        if self.list.len() <= top {
            return None;
        }
        let Items { blocks, mut list, .. } = std::mem::take(self);
        list.select_nth_unstable_by(top, |a, b| a.cmp(b, &blocks));
        for i in &list[..top] {
            self.push(i.key(&blocks), i.n, i.doc(&blocks), |_| {});
        }
        Some(list[top].key(&blocks).to_vec())
    }
    pub fn sort(&mut self) {
        let blocks = &self.blocks;
        self.list.sort_unstable_by(|a, b| a.cmp(b, blocks));
    }
    /// The documents, with what was written after them.
    pub fn docs(&self) -> impl Iterator<Item = &[u8]> {
        self.list.iter().map(|i| i.doc(&self.blocks))
    }
    /// The items: in the order they came in, or in that of their keys after `sort`.
    pub fn rows(&self) -> impl ExactSizeIterator<Item = Row<'_>> {
        self.list.iter().map(|i| Row { all: &self.blocks[i.block as usize][i.at as usize..][..(i.key + i.doc) as usize], key: i.key, n: i.n as u32 })
    }
    /// Moves everything to disk as a run.
    pub fn spill(&mut self, runs: &mut Option<Runs>, log: &Log) -> Res<()> {
        self.sort();
        Runs::add(runs, log, self.size(), self.list.iter().map(|i| (i.key(&self.blocks), i.n, i.doc(&self.blocks))))?;
        *self = Items::default();
        Ok(())
    }
}

/// An item where it lies in memory, or in a file that is mapped there.
#[derive(Clone, Copy)]
pub struct Row<'a> {
    all: &'a [u8],
    key: u32,
    /// The number, which is exact as long as all rows are in memory.
    pub n: u32,
}
impl<'a> Row<'a> {
    pub fn key(&self) -> &'a [u8] {
        &self.all[..self.key as usize]
    }
    /// The document, with what was written after it.
    pub fn doc(&self) -> &'a [u8] {
        &self.all[self.key as usize..]
    }
}

pub struct Runs {
    file: File,
    /// Where each run ends in the file.
    ends: Vec<u64>,
    room: Vec<Room>,
}
/// What all of these files hold together, and what is being written to them.
static ON_DISK: AtomicU64 = AtomicU64::new(0);
/// Bytes counted there.
struct Room(u64);
impl Drop for Room {
    fn drop(&mut self) {
        ON_DISK.fetch_sub(self.0, Relaxed);
    }
}
impl Room {
    /// Takes that much of the disk: half of what is free is for the data, however many large queries there are.
    fn take(log: &Log, size: usize) -> Res<Room> {
        let room = Room(size as u64);
        if log.tight_for(ON_DISK.fetch_add(room.0, Relaxed) + room.0) {
            return err(OUT_OF_DISK_SPACE, "The disk is too full to go on there with what does not fit in memory");
        }
        Ok(room)
    }
}
fn new_file(log: &Log) -> Res<File> {
    Ok(sys::nameless(log.dir()).or_else(|_| {
        // not every file system has files without a name
        static N: AtomicU64 = AtomicU64::new(0);
        let path = log.dir().join(format!("sort-{}", N.fetch_add(1, Relaxed)));
        let f = File::options().read(true).write(true).mode(0o600).create(true).truncate(true).open(&path)?;
        std::fs::remove_file(path).map(|_| f)
    })?)
}
impl Runs {
    pub fn count(&self) -> u64 {
        self.ends.len() as u64
    }
    /// Writes a run of `size` bytes: key, number and document of each item, in order. The first run makes the file.
    pub fn add<'a>(runs: &mut Option<Runs>, log: &Log, size: usize, items: impl Iterator<Item = (&'a [u8], u64, &'a [u8])>) -> Res<()> {
        let room = Room::take(log, size)?;
        let r = match runs {
            Some(r) => r,
            None => runs.insert(Runs { file: new_file(log)?, ends: vec![], room: vec![] }),
        };
        let mut w = BufWriter::with_capacity(1 << 20, &r.file);
        let mut end = r.ends.last().copied().unwrap_or(0);
        for (key, n, doc) in items {
            work::spend(1 + (key.len() + doc.len()) / 1024)?;
            w.write_all(&head(key, n, doc))?;
            w.write_all(key)?;
            // in pieces that go through the buffer: a document in a compressed data file can't be given to the kernel, see log/packed.rs
            doc.chunks(4096).try_for_each(|p| w.write_all(p))?;
            end += (HEAD + key.len() + doc.len()) as u64;
        }
        w.flush()?;
        r.room.push(room);
        r.ends.push(end);
        Ok(())
    }
    /// Gives key, number and document of all items in the order of their keys, then of their numbers, until f says stop.
    pub fn merge(self, f: &mut dyn FnMut(&[u8], u64, &[u8]) -> Res<bool>) -> Res<()> {
        let mut mem = work::Mem::default();
        let room = (READ.min(mem.part()) / self.ends.len()).clamp(4 << 10, 1 << 20);
        mem.set(room * self.ends.len())?;
        let mut from = 0;
        let mut all = vec![];
        for end in &self.ends {
            all.push(Reader { file: &self.file, at: from, end: *end, buf: vec![], pos: 0, room });
            from = *end;
        }
        let mut heap = BinaryHeap::with_capacity(all.len());
        for (i, r) in all.iter_mut().enumerate() {
            heap.extend(r.next()?.map(|(k, n)| Reverse((k, n, i))));
        }
        while let Some(mut top) = heap.peek_mut() {
            let Reverse((key, n, i)) = &mut *top;
            let r = &mut all[*i];
            work::spend(1)?;
            if !f(key, *n, r.doc())? {
                break;
            }
            match r.advance(key)? {
                Some(next) => *n = next,
                None => drop(std::collections::binary_heap::PeekMut::pop(top)),
            }
        }
        Ok(())
    }
}
/// Reads one run from front to back.
struct Reader<'a> {
    file: &'a File,
    /// The part of the run that is not in the buffer yet.
    at: u64,
    end: u64,
    buf: Vec<u8>,
    /// The item looked at begins here.
    pos: usize,
    room: usize,
}
impl Reader<'_> {
    /// Lengths of the key and the document of the item at pos.
    fn lens(&self) -> (usize, usize) {
        lens(&self.buf[self.pos..])
    }
    fn doc(&self) -> &[u8] {
        let (k, d) = self.lens();
        &self.buf[self.pos + HEAD + k..][..d]
    }
    /// Has at least n bytes from pos on in the buffer, or says that the run is over.
    fn fill(&mut self, n: usize) -> Res<bool> {
        let have = self.buf.len() - self.pos;
        if have >= n {
            return Ok(true);
        }
        if have == 0 && self.at == self.end {
            return Ok(false);
        }
        self.buf.drain(..self.pos);
        self.pos = 0;
        let more = ((self.end - self.at) as usize).min(self.room.max(n - have));
        self.buf.reserve_exact(more);
        self.buf.resize(have + more, 0);
        self.file.read_exact_at(&mut self.buf[have..], self.at)?;
        self.at += more as u64;
        Ok(true)
    }
    /// Key and number of the first item.
    fn next(&mut self) -> Res<Option<(Vec<u8>, u64)>> {
        let mut key = vec![];
        Ok(self.load(&mut key)?.map(|n| (key, n)))
    }
    /// Goes to the item after this one: puts its key in place of the last one and gives its number.
    fn advance(&mut self, key: &mut Vec<u8>) -> Res<Option<u64>> {
        let (k, d) = self.lens();
        self.pos += HEAD + k + d;
        self.load(key)
    }
    fn load(&mut self, key: &mut Vec<u8>) -> Res<Option<u64>> {
        if !self.fill(HEAD)? {
            return Ok(None);
        }
        let (k, d) = self.lens();
        self.fill(HEAD + k + d)?;
        let at = self.pos + HEAD;
        key.clear();
        key.extend_from_slice(&self.buf[at..at + k]);
        Ok(Some(u64::from_le_bytes(self.buf[at - 8..at].try_into().unwrap())))
    }
}

/// Items that are needed all at once, and come one after the other in order. What is more than they may take in memory goes to a file,
/// which is then read as if it were memory: the system keeps the pages that are in use.
#[derive(Default)]
pub struct Together {
    buf: Vec<u8>,
    len: usize,
    file: Option<(File, u64)>,
    room: Vec<Room>,
}
impl Together {
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn push(&mut self, key: &[u8], n: u64, doc: &[u8]) {
        // (not twice as much each time: several large queries would need far more than they have been told they may take)
        const STEP: usize = 4 << 20;
        let need = HEAD + key.len() + doc.len();
        if self.buf.capacity() - self.buf.len() < need {
            self.buf.reserve_exact(need.max(self.buf.capacity().clamp(4096, STEP)));
        }
        self.buf.extend_from_slice(&head(key, n, doc));
        self.buf.extend_from_slice(key);
        self.buf.extend_from_slice(doc);
        self.len += 1;
    }
    /// What it holds in memory.
    pub fn size(&self) -> usize {
        self.buf.capacity()
    }
    /// Moves that to the file.
    pub fn spill(&mut self, log: &Log) -> Res<()> {
        self.room.push(Room::take(log, self.buf.len())?);
        let (f, end) = match &mut self.file {
            Some(f) => f,
            None => self.file.insert((new_file(log)?, 0)),
        };
        for p in self.buf.chunks(1 << 20) {
            work::spend(p.len() / 1024)?;
            f.write_all(p)?;
        }
        *end += self.buf.len() as u64;
        // (its room counts, so the next ones must not find it taken)
        self.buf = vec![];
        Ok(())
    }
    /// Gives all of them to f, and is empty again.
    pub fn give<T>(&mut self, log: &Log, f: impl FnOnce(&[Row]) -> Res<T>) -> Res<T> {
        if self.file.is_some() {
            self.spill(log)?;
        }
        let map = self.file.take().map(|(f, end)| Map::of(f, end as usize)).transpose()?;
        let mut mem = work::Mem::default();
        mem.set(self.len * std::mem::size_of::<Row>())?;
        let mut rows = Vec::with_capacity(self.len);
        let mut rest = map.as_ref().map_or(&self.buf[..], Map::bytes);
        while !rest.is_empty() {
            work::spend(1)?;
            let (key, doc) = lens(rest);
            let n = u64::from_le_bytes(rest[8..HEAD].try_into().unwrap()) as u32;
            let (one, more) = rest[HEAD..].split_at(key + doc);
            rows.push(Row { all: one, key: key as u32, n });
            rest = more;
        }
        let r = f(&rows);
        drop(rows);
        if self.buf.capacity() > 1 << 16 {
            self.buf = vec![];
        }
        self.buf.clear();
        (self.len, self.room) = (0, vec![]);
        r
    }
}
/// A whole file, readable as memory.
struct Map {
    at: *mut u8,
    len: usize,
    /// The address space, which is a little more.
    all: usize,
    /// It goes when it is closed, which has to be after the map.
    _file: File,
}
impl Map {
    fn of(file: File, len: usize) -> Res<Map> {
        // no system has larger pages, or steps from map to map
        let all = len.next_multiple_of(1 << 16);
        let m = Map { at: sys::reserve(all)?, len, all, _file: file };
        // SAFETY: address space of our own, which nobody reads yet.
        unsafe { sys::map_file(m.at, all, &m._file, 0)? };
        Ok(m)
    }
    fn bytes(&self) -> &[u8] {
        // SAFETY: the file has that many bytes, nobody else knows it, and it is not written to any more.
        unsafe { std::slice::from_raw_parts(self.at, self.len) }
    }
}
impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: it came from reserve(), and what borrows from it is gone.
        unsafe { sys::unmap(self.at, self.all) };
    }
}

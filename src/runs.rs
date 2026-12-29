//! Sorts and groups that outgrow their share of memory: sorted runs go to a file without a name in the data folder and are
//! merged in the end. The system removes the file when the command ends, however it ends.
use crate::err::*;
use crate::log::Log;
use crate::work;
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// What a sort may hold in memory. In crash tests little, so that they sort on disk as well.
pub const SORT_MEM: usize = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 100 << 20 };
/// The same on a machine with little memory. While other large commands run it may be less: see `Mem::full`.
pub fn share() -> usize {
    SORT_MEM.min(work::machine() as usize / 8)
}
/// What the groups of a $group may hold in memory, which is more: they lose more time on disk than a sort does.
pub fn group_share() -> usize {
    const MOST: usize = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 400 << 20 };
    static N: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *N.get_or_init(|| MOST.min(work::machine() as usize / 8))
}
/// Memory for reading all runs back.
const READ: usize = 16 << 20;
/// In front of each item: the length of its key, the length of its document, its number.
const HEAD: usize = 16;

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
    /// Keeps the first `top` items in order.
    pub fn keep(&mut self, top: usize) {
        if self.list.len() <= top {
            return;
        }
        let Items { blocks, mut list, .. } = std::mem::take(self);
        list.select_nth_unstable_by(top, |a, b| a.cmp(b, &blocks));
        for i in &list[..top] {
            self.push(i.key(&blocks), i.n, i.doc(&blocks), |_| {});
        }
    }
    pub fn sort(&mut self) {
        let blocks = &self.blocks;
        self.list.sort_unstable_by(|a, b| a.cmp(b, blocks));
    }
    /// The documents, with what was written after them.
    pub fn docs(&self) -> impl Iterator<Item = &[u8]> {
        self.list.iter().map(|i| i.doc(&self.blocks))
    }
    /// Moves everything to disk as a run.
    pub fn spill(&mut self, runs: &mut Option<Runs>, log: &Log) -> Res<()> {
        self.sort();
        Runs::add(runs, log, self.size(), self.list.iter().map(|i| (i.key(&self.blocks), i.n, i.doc(&self.blocks))))?;
        *self = Items::default();
        Ok(())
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
impl Runs {
    fn open(log: &Log) -> Res<Runs> {
        let mut new = File::options();
        new.read(true).write(true).mode(0o600);
        let file = new.clone().custom_flags(libc::O_TMPFILE).open(log.dir()).or_else(|_| {
            // not every file system has files without a name
            static N: AtomicU64 = AtomicU64::new(0);
            let path = log.dir().join(format!("sort-{}", N.fetch_add(1, Relaxed)));
            let f = new.create(true).truncate(true).open(&path)?;
            std::fs::remove_file(path).map(|_| f)
        })?;
        Ok(Runs { file, ends: vec![], room: vec![] })
    }
    pub fn count(&self) -> u64 {
        self.ends.len() as u64
    }
    /// Writes a run of `size` bytes: key, number and document of each item, in order. The first run makes the file.
    pub fn add<'a>(runs: &mut Option<Runs>, log: &Log, size: usize, items: impl Iterator<Item = (&'a [u8], u64, &'a [u8])>) -> Res<()> {
        // half of the room is for the data, however many large queries there are
        let room = Room(size as u64);
        if log.tight_for(ON_DISK.fetch_add(room.0, Relaxed) + room.0) {
            return err(14031, "The disk is too full to go on there with what does not fit in memory");
        }
        let r = match runs {
            Some(r) => r,
            None => runs.insert(Runs::open(log)?),
        };
        let mut w = BufWriter::with_capacity(1 << 20, &r.file);
        let mut end = r.ends.last().copied().unwrap_or(0);
        for (key, n, doc) in items {
            work::spend(1 + (key.len() + doc.len()) / 1024)?;
            w.write_all(&(key.len() as u32).to_le_bytes())?;
            w.write_all(&(doc.len() as u32).to_le_bytes())?;
            w.write_all(&n.to_le_bytes())?;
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
    /// Gives number and document of all items in the order of their keys, then of their numbers, until f says stop.
    pub fn merge(self, f: &mut dyn FnMut(u64, &[u8]) -> Res<bool>) -> Res<()> {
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
            if !f(*n, r.doc())? {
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
        let n = |at: usize| u32::from_le_bytes(self.buf[at..at + 4].try_into().unwrap()) as usize;
        (n(self.pos), n(self.pos + 4))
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

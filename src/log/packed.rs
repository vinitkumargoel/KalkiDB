//! Compressed segments. `--compress` replaces the file of a full segment by one that holds the same bytes packed, in blocks that
//! can be read on their own (see shred.rs). Records keep their offsets, and readers see the same memory as before.
//!
//! File: the segment's header with the feature PACKED, then for each block its size and a hash, the length of the segment before
//! a hash over all that, the dictionary, and the blocks. It is written beside the old file, flushed, and takes its name in one step.
//! The dictionary (squeeze.rs): u32 its size in the file, u32 its size, u64 its hash, content. Files without the feature SHARED, which are
//! those from before there were dictionaries, lack all that. Without a dictionary the sizes are 0.
//!
//! Unpacked blocks lie in a file in memory, at the same place as in the address space. Those that are not there can't be read:
//! who wants a record asks need() first, which unpacks its blocks. When they take too much memory, those that nobody has asked for
//! lately go. A reader may still be at one of them then. It gets a signal, waits in the handler until the block is there again, and
//! reads on: a block always has the same content. The handler itself does next to nothing, a thread does the work.
//! Only the kernel can't wait like that, so no system call may be given an address in here.
use super::*;
use crate::own::{Own, own};
use crate::shred;
use crate::squeeze::{self, Dict, Writer};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicI32, AtomicPtr};
use std::sync::{Mutex, Once, OnceLock, Weak};
use std::thread::{JoinHandle, Thread};

/// In a header: the file is packed. Programs that don't know it refuse the data.
pub(super) const PACKED: u32 = 1;
/// And this: its blocks may refer to a dictionary, and are written in the way of shred.rs that goes with it.
pub(super) const SHARED: u32 = 4;
/// What comes before a dictionary.
const DHDR: usize = 16;
/// Blocks in a segment. Larger ones get smaller when packed (64 KB: 5% more than 32 KB), but reading a single document takes longer.
pub(super) const BLOCKS: usize = if cfg!(feature = "tiny-segments") { 32 } else { 2048 };
pub(super) const BLOCK: u64 = SEG / BLOCKS as u64;
/// Files without the feature SHARED have so many instead, each for several of ours.
const BLOCKS_1: usize = if cfg!(feature = "tiny-segments") { 32 } else { 1024 };
/// Size of what lies before the first block.
const START: u64 = SHDR + BLOCKS as u64 * 12 + 16;

const ROOMS: usize = 32;

// What a block is. Of segments that are not packed all are READY.
const READY: u8 = 0;
/// The same, but nobody has asked for it since the hand last came by.
const IDLE: u8 = 1;
const AWAY: u8 = 2;
/// Someone is bringing it or taking it away.
const BUSY: u8 = 3;

/// A packed file.
pub(super) struct Pack {
    file: File,
    /// Of each block: where it is, its size and hash.
    at: Vec<(u64, usize, u64)>,
    /// So many of our blocks each of them is for.
    span: usize,
    dict: Shared,
    /// Length of the segment before it was packed.
    pub(super) len: u64,
    /// And now.
    pub(super) size: u64,
}
/// The dictionary of a packed file, which is only read when a block is wanted.
struct Shared {
    packed: usize,
    size: usize,
    hash: u64,
    there: OnceLock<Arc<Dict>>,
}
impl Shared {
    fn get(&self, file: &File) -> io::Result<Option<&Dict>> {
        if self.size == 0 {
            return Ok(None);
        }
        if self.there.get().is_none() {
            let mut b = vec![0; self.packed];
            let mut read = Ok(());
            let d = Dict::find(self.hash, || {
                read = file.read_exact_at(&mut b, START + DHDR as u64);
                read.is_ok().then(|| squeeze::unpack_dict(&b, self.size))?
            });
            read?;
            _ = self.there.set(d.ok_or_else(|| damaged("the dictionary of its compressed blocks is damaged"))?);
        }
        Ok(self.there.get().map(|d| &**d))
    }
}
fn damaged(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}
impl Pack {
    /// None: this file is not packed.
    pub(super) fn of(file: &File, h: &[u8; SHDR as usize]) -> io::Result<Option<Pack>> {
        if !intact(h) || rd32(&h[26..]) & PACKED == 0 {
            return Ok(None);
        }
        let shared = rd32(&h[26..]) & SHARED != 0;
        let blocks = if shared { BLOCKS } else { BLOCKS_1 };
        let mut b = vec![0; blocks * 12 + 16];
        file.read_exact_at(&mut b, SHDR)?;
        let (all, sum) = b.split_at(b.len() - 8);
        let len = rd32(&all[all.len() - 8..]) as u64;
        if rd32(&all[all.len() - 4..]) as u64 != SEG / blocks as u64 {
            return Err(damaged("the list of its compressed blocks is damaged, or it has blocks of another size than this version reads"));
        }
        if hash_bytes(6, all) != rd64(sum) || !(SHDR..=SEG).contains(&len) {
            return Err(damaged("the list of its compressed blocks is damaged"));
        }
        let mut next = SHDR + b.len() as u64;
        let mut dict = Shared { packed: 0, size: 0, hash: 0, there: OnceLock::new() };
        if shared {
            let mut d = [0; DHDR];
            file.read_exact_at(&mut d, START)?;
            (dict.packed, dict.size, dict.hash) = (rd32(&d) as usize, rd32(&d[4..]) as usize, rd64(&d[8..]));
            if dict.packed > SEG as usize || dict.size > squeeze::MOST {
                return Err(damaged("the size of its dictionary is damaged"));
            }
            next += (DHDR + dict.packed) as u64;
        }
        let at = all[..blocks * 12].chunks_exact(12).map(|e| {
            let n = rd32(e) as usize;
            next += n as u64;
            (next - n as u64, n, rd64(&e[4..]))
        });
        let at = at.collect();
        Ok(Some(Pack { file: file.try_clone()?, at, span: BLOCKS / blocks, dict, len, size: next }))
    }
    /// Unpacks a block for one reader, at least the record that the byte `enough` belongs to, with an end that may be anywhere behind that.
    /// `wait`: also when the disk has to be read. False: it would have to.
    fn read_part(&self, block: usize, sum: shred::Sum, enough: usize, wait: bool, out: &mut Vec<u8>) -> io::Result<bool> {
        thread_local!(static Z: RefCell<Vec<u8>> = const { RefCell::new(vec![]) });
        let want = self.len.saturating_sub(block as u64 * BLOCK).min(BLOCK) as usize;
        if want == 0 || self.span > 1 {
            return Ok(false);
        }
        let (at, n, seal) = self.at[block];
        Z.with_borrow_mut(|z| {
            z.resize(n, 0);
            if wait || !read_now(&self.file, z, at) {
                if !wait {
                    return Ok(false);
                }
                self.file.read_exact_at(z, at)?;
            }
            if shred::seal(z) != seal || shred::unpack_to(z, sum, self.dict.get(&self.file)?, enough, out).is_none() {
                return Err(damaged("a compressed block is damaged"));
            }
            Ok(true)
        })
    }
    /// Unpacks a block. What lies behind the end of the segment is zero.
    fn read(&self, block: usize, sum: shred::Sum, out: &mut Vec<u8>) -> io::Result<()> {
        out.clear();
        let (at, n, seal) = self.at[block / self.span];
        let (first, size) = ((block / self.span * self.span) as u64 * BLOCK, self.span as u64 * BLOCK);
        let want = self.len.saturating_sub(first).min(size) as usize;
        if want > 0 {
            let mut z = vec![0; n];
            self.file.read_exact_at(&mut z, at)?;
            if shred::seal(&z) != seal || shred::unpack(&z, sum, self.dict.get(&self.file)?, out).is_none() || out.len() != want {
                return Err(damaged("a compressed block is damaged"));
            }
        }
        out.resize(size as usize, 0);
        if self.span > 1 {
            out.drain(..(block % self.span) * BLOCK as usize);
            out.truncate(BLOCK as usize);
        }
        Ok(())
    }
}
/// Reads from a file what is in memory already. False: some of it is not.
fn read_now(f: &File, b: &mut [u8], at: u64) -> bool {
    let v = libc::iovec { iov_base: b.as_mut_ptr().cast(), iov_len: b.len() };
    // SAFETY: b has room for as much as is asked for.
    unsafe { libc::preadv2(f.as_raw_fd(), &v, 1, at as i64, libc::RWF_NOWAIT) == b.len() as isize }
}

// ---- for one command alone ----

/// Blocks that a command has unpacked for itself. When more is in use than there is room for, a block that is read for one document
/// is seldom asked for again before it has to go. Showing it to all and hiding it again takes the kernel longer than unpacking.
#[derive(Default)]
struct Aside {
    /// So many more blocks this command may unpack. 0: it has to share them, or let another thread do it.
    left: usize,
    parts: Vec<Part>,
    /// Memory for the next ones.
    spare: Vec<Vec<u8>>,
    n: u32,
}
struct Part {
    packs: usize,
    first: usize,
    b: Vec<u8>,
}
thread_local!(static ASIDE: RefCell<Aside> = RefCell::default());
/// While this lives, what Log::rec() gives this thread may lie in memory of its own. So nothing of it may be in use afterwards.
pub struct Alone(());
/// For a command that reads a few documents.
pub fn alone() -> Alone {
    if ANY.load(Relaxed) {
        ASIDE.with_borrow_mut(|a| a.left = 40);
    }
    Alone(())
}
impl Drop for Alone {
    fn drop(&mut self) {
        if !ANY.load(Relaxed) {
            return;
        }
        ASIDE.with_borrow_mut(|a| {
            a.left = 0;
            while let Some(mut p) = a.parts.pop() {
                if cfg!(feature = "tiny-segments") {
                    p.b.fill(0xDD); // who still reads it is to be found out
                }
                p.b.clear();
                if a.spare.len() < 40 {
                    a.spare.push(p.b);
                }
            }
        })
    }
}
impl Packs {
    /// Has a block unpacked in the background. False: too much is asked for already.
    fn soon(&self, b: usize) -> bool {
        if self.states[b].load(Relaxed) == AWAY {
            let mut q = self.queue.lock().unwrap();
            if q.len() >= self.share() {
                return false; // it is only advice, and these would push out what others need now
            }
            q.push_back(b as u32);
            drop(q);
            self.bell.notify_one();
        }
        true
    }
    pub(super) fn is_away(&self, off: u64) -> bool {
        self.states[(off / BLOCK) as usize].load(Acquire) >= AWAY
    }
    /// Where this thread can read these bytes, if it may have them for itself.
    #[inline(never)]
    pub(super) fn aside(&self, off: u64, n: u64, wait: bool) -> Option<*const u8> {
        let (a, z) = ((off / BLOCK) as usize, ((off + n.max(1) - 1) / BLOCK) as usize);
        let from = (off % BLOCK) as usize;
        let me = std::ptr::from_ref(self) as usize;
        ASIDE.with_borrow_mut(|s| {
            let end = from + n as usize;
            if let Some(p) = s.parts.iter().find(|p| p.packs == me && p.first <= a && (a - p.first) * BLOCK as usize + end <= p.b.len()) {
                // SAFETY: just looked: it lies within. The memory stays where it is until the command is over.
                return Some(unsafe { p.b.as_ptr().add((a - p.first) * BLOCK as usize + from) });
            }
            if s.left <= z - a || a / BLOCKS != z / BLOCKS || !self.is_packed(a / BLOCKS) {
                return None;
            }
            // While there is room, and now and then later, another thread makes it one for all: what is asked for often gets there soon.
            s.n = s.n.wrapping_add(1);
            if self.held.load(Relaxed) < self.most - self.most / 8 || s.n % 32 == 0 {
                (a..=z).for_each(|b| _ = self.soon(b));
            }
            let (pack, sum) = self.files[a / BLOCKS].read().unwrap().clone()?;
            let mut b = s.spare.pop().unwrap_or_default();
            for i in a..=z {
                let enough = if i == z { end - (z - a) * BLOCK as usize } else { usize::MAX };
                match pack.read_part(i % BLOCKS, sum, enough, wait, &mut b) {
                    Ok(true) if b.len() >= end.min((i - a + 1) * BLOCK as usize) => {}
                    // damage is for those to tell of who share it
                    _ => {
                        b.clear();
                        s.spare.push(b);
                        return None;
                    }
                }
            }
            s.left -= z - a + 1;
            s.parts.push(Part { packs: me, first: a, b });
            // SAFETY: as above.
            Some(unsafe { s.parts.last().unwrap().b.as_ptr().add(from) })
        })
    }
}
/// The checksum of the record that r begins with, by the format of its segment.
fn sum_of(fold: Fold, r: &[u8]) -> Option<u32> {
    let a = rd32(r.get(..RHDR)?);
    let n = (a & 0xFFF_FFFF) as usize;
    let (mut data, mut tail) = (r.get(RHDR..RHDR + n)?, &[][..]);
    if a >> 28 & OP != 0 {
        (data, tail) = data.split_at_checked(rd32(data.get(..4)?) as usize)?;
    }
    let mut sum = checksum(fold, a, rd32(&r[4..]), rd32(&r[8..]), data);
    if let Some((extras, stamp)) = tail.split_last_chunk::<STAMP>() {
        sum ^= sum_extras(fold, extras) ^ sum_stamp(fold, stamp);
    }
    Some(sum)
}
fn sum_by(format: u8) -> shred::Sum {
    if format < 2 { |r| sum_of(fold_1, r) } else { |r| sum_of(fold, r) }
}

pub(super) struct Packs {
    base: usize,
    /// One for each block there can be.
    states: Box<[AtomicU8]>,
    /// Which slots have a packed file.
    on: Box<[AtomicBool]>,
    files: Box<[RwLock<Option<(Arc<Pack>, shred::Sum)>>]>,
    /// The files in memory: a slot has its place in one of them. Who writes to a file or makes a hole in it holds up all others that do.
    /// There are none until the first segment is packed, and no threads either.
    rooms: OnceLock<Vec<File>>,
    /// Blocks that are unpacked, in the order in which the hand comes by. Whoever changes what a slot is holds this.
    hand: Mutex<VecDeque<u32>>,
    held: AtomicUsize,
    most: usize,
    /// Stretches of unpacked blocks next to each other, about, and how many there may be: each takes up to two mappings.
    runs: AtomicI64,
    most_runs: i64,
    /// What is damaged reads as zeros, for whoever is prepared for that. Else it ends the server.
    pub(super) lenient: AtomicBool,
    queue: Mutex<VecDeque<u32>>,
    bell: Condvar,
    /// The thread that lets go of blocks, and how many it is to leave. usize::MAX: it has nothing to do.
    /// Can marks be used? And which chunks have had theirs: 0 not yet, 1 someone is at it, 2 yes.
    marks: OnceLock<bool>,
    chunks: Box<[AtomicU8]>,
    maid: OnceLock<Thread>,
    leave: AtomicUsize,
    closed: AtomicBool,
    threads: Mutex<Vec<JoinHandle<()>>>,
    process: u32,
    own: *const Own,
    inside: bool,
    /// The dictionary that was used last, and how well.
    pub(super) last: Mutex<Last>,
}
// SAFETY: `own` lives as long as the database, and what it is used for are atomics.
unsafe impl Send for Packs {}
unsafe impl Sync for Packs {}

/// Bytes of all unpacked blocks.
static HELD: AtomicUsize = AtomicUsize::new(0);
/// All logs with packed segments.
static ALL: Mutex<Vec<Weak<Packs>>> = Mutex::new(vec![]);
static ANY: AtomicBool = AtomicBool::new(false);
pub fn held() -> u64 {
    HELD.load(Relaxed) as u64
}
fn each(mut f: impl FnMut(&Arc<Packs>)) {
    if ANY.load(Relaxed) {
        let all: Vec<Arc<Packs>> = ALL.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(Weak::upgrade).collect();
        all.iter().for_each(&mut f);
    }
}
/// Memory runs out: most unpacked blocks go.
pub fn let_go() {
    each(|p| p.trim(p.held.load(Relaxed) / 4));
}
/// Unpacks what is in this part of the map, if it is packed.
pub(super) fn bring(at: usize, n: usize) {
    each(|p| p.blocks(at, n).for_each(|b| p.fill(b)));
}
/// Does the kernel know the marks, for a mapping of this file?
fn can_mark(room: &File) -> bool {
    // SAFETY: a mapping of our own that nobody else knows of.
    unsafe {
        let p = libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ, libc::MAP_SHARED, room.as_raw_fd(), 0);
        if p == libc::MAP_FAILED {
            return false;
        }
        let can = libc::madvise(p, 4096, GUARD) == 0 && libc::madvise(p, 4096, UNGUARD) == 0;
        libc::munmap(p, 4096);
        can
    }
}
/// Of parts that someone wants at once, the most urgent first, keeps those that fit into its share of the memory for unpacked blocks.
/// With more than that, the first would be gone again when the last is there, and whoever waits would start over for nothing.
pub(super) fn fit(want: &mut Vec<(usize, usize)>) {
    each(|p| p.fit(want, p.share()));
}
/// Has it unpacked in the background. False: it is not packed.
pub(super) fn bring_soon(at: usize, n: usize) -> bool {
    let mut ours = false;
    each(|p| {
        for b in p.blocks(at, n) {
            ours = true;
            if !p.soon(b) {
                break;
            }
        }
    });
    ours
}
/// Marks in the page tables make parts of a mapping unreadable without splitting it (Linux 6.15 for a file in memory). mprotect() makes a
/// mapping of its own for each part, and holds up all threads of the process each time, those that merely touch a new page too.
const GUARD: i32 = 102;
const UNGUARD: i32 = 103;
/// The part that gets its marks at once, and is made readable then: as much as one page of page tables is for.
const CHUNK_BLOCKS: usize = ((2 << 20) / BLOCK) as usize;

/// So many mappings a process may have.
fn mappings() -> usize {
    std::fs::read_to_string("/proc/sys/vm/max_map_count").ok().and_then(|s| s.trim().parse().ok()).unwrap_or(65530)
}

impl Packs {
    pub(super) fn new(base: usize) -> Arc<Packs> {
        let most = ((crate::work::machine() / 2 / BLOCK) as usize).max(16);
        let zeros = |n: usize| -> Box<[AtomicU8]> {
            // SAFETY: zero is a valid value, and memory that nobody touches costs nothing.
            unsafe { Box::<[AtomicU8]>::new_zeroed_slice(n).assume_init() }
        };
        Arc::new(Packs {
            base,
            states: zeros(SLOTS * BLOCKS),
            on: (0..SLOTS).map(|_| AtomicBool::new(false)).collect(),
            files: (0..SLOTS).map(|_| RwLock::new(None)).collect(),
            rooms: OnceLock::new(),
            hand: Mutex::default(),
            held: AtomicUsize::new(0),
            // the tests' data would all fit, and nothing would ever go
            most: std::env::var("KMOST").ok().and_then(|m| m.parse::<usize>().ok()).map_or(if cfg!(feature = "tiny-segments") { 12 } else { most }, |m| (m << 20) / BLOCK as usize),
            runs: AtomicI64::new(0),
            most_runs: (mappings().saturating_sub(16 << 10) / 2).max(16) as i64,
            lenient: AtomicBool::new(true),
            queue: Mutex::default(),
            bell: Condvar::new(),
            marks: OnceLock::new(),
            chunks: zeros(SLOTS * BLOCKS / CHUNK_BLOCKS + 1),
            maid: OnceLock::new(),
            leave: AtomicUsize::new(usize::MAX),
            closed: AtomicBool::new(false),
            threads: Mutex::default(),
            process: std::process::id(),
            own: std::ptr::from_ref(own()),
            inside: cfg!(feature = "embed") && crate::server::is_inside(),
            last: Mutex::default(),
        })
    }
    /// Sees to it that a part of the log can be read.
    #[inline(always)]
    pub(super) fn need(&self, off: u64, n: u64) -> bool {
        let (a, z) = ((off / BLOCK) as usize, ((off + n.max(1) - 1) / BLOCK) as usize);
        if self.states[a].load(Acquire) == READY && a == z {
            return false;
        }
        self.need_all(a, z)
    }
    /// True: something had to be unpacked.
    #[inline(never)]
    fn need_all(&self, a: usize, z: usize) -> bool {
        let mut any = false;
        for b in a..=z.min(self.states.len() - 1) {
            any |= self.states[b].load(Relaxed) >= AWAY;
            self.fill(b);
        }
        any
    }
    /// So many blocks one reader may ask for at a time.
    fn share(&self) -> usize {
        self.most / 8 + 1
    }
    /// See above. The first part always stays.
    pub(super) fn fit(&self, want: &mut Vec<(usize, usize)>, share: usize) {
        let mut some = std::collections::HashSet::new();
        let mut fits = |&(at, n): &(usize, usize)| {
            some.extend(self.blocks(at, n).take(share + 1));
            some.len() <= share
        };
        let n = want.iter().take_while(|w| fits(w)).count();
        want.truncate(n.max(1));
    }
    /// The packed blocks in a part of the map.
    fn blocks(&self, at: usize, n: usize) -> impl Iterator<Item = usize> + '_ {
        let from = at.checked_sub(self.base).filter(|f| *f < SLOTS * SEG as usize && n > 0);
        let all = from.map_or(0..0, |f| f / BLOCK as usize..((f + n - 1) / BLOCK as usize + 1).min(self.states.len()));
        all.filter(|b| self.on[b / BLOCKS].load(Acquire))
    }
    pub(super) fn is_packed(&self, slot: usize) -> bool {
        self.on[slot].load(Acquire)
    }
    pub(super) fn sizes(&self) -> [u64; 2] {
        let all = (0..SLOTS).filter(|s| self.is_packed(*s)).filter_map(|s| self.files[s].read().unwrap().as_ref().map(|p| [p.0.len, p.0.size]));
        all.fold([0, 0], |a, b| [a[0] + b[0], a[1] + b[1]])
    }
    fn room(&self, slot: usize) -> &File {
        &self.rooms.get().unwrap()[slot % ROOMS]
    }
    fn addr(&self, block: usize) -> *mut libc::c_void {
        (self.base + block * BLOCK as usize) as *mut _
    }
    fn wait(tries: &mut u32) {
        *tries += 1;
        if *tries < 50 { std::hint::spin_loop() } else { std::thread::sleep(Duration::from_micros(20)) }
    }
    /// Has the block unpacked when it returns, though it may go again at any time.
    fn fill(&self, b: usize) {
        let mut tries = 0;
        loop {
            match self.states[b].load(Acquire) {
                READY => return,
                IDLE => _ = self.states[b].compare_exchange(IDLE, READY, AcqRel, Relaxed),
                AWAY if self.states[b].compare_exchange(AWAY, BUSY, AcqRel, Relaxed).is_ok() => break,
                _ => Self::wait(&mut tries),
            }
        }
        thread_local!(static BLOCK_OF: RefCell<Vec<u8>> = const { RefCell::new(vec![]) });
        let r = BLOCK_OF.with_borrow_mut(|out| {
            let (pack, sum) = self.files[b / BLOCKS].read().unwrap().clone().unwrap();
            if let Err(e) = pack.read(b % BLOCKS, sum, out) {
                if !self.lenient.load(Relaxed) {
                    return Err(e);
                }
                out.clear();
                out.resize(BLOCK as usize, 0);
            }
            self.show(b, out)
        });
        if let Err(e) = r {
            self.lost(b, e);
        }
        self.states[b].store(READY, Release);
        HELD.fetch_add(BLOCK as usize, Relaxed);
        let now = self.held.fetch_add(1, Relaxed) + 1;
        self.hand.lock().unwrap().push_back(b as u32);
        let runs = self.runs.fetch_add(self.joins(b), Relaxed);
        if now > self.most - self.most / 32 {
            self.leave(self.most - self.most / 16);
        } else if runs > self.most_runs && !self.marks() {
            self.leave(now - now / 16);
        }
        if now > self.most {
            // the thread is too slow for all who read, so they help it
            self.trim_some(self.hand.lock().unwrap(), self.most, 8);
        }
        // Others need memory too, and unlike the pages of a file these blocks don't make room by themselves.
        static TIMES: AtomicU32 = AtomicU32::new(0);
        let times = TIMES.fetch_add(1, Relaxed);
        if times % 8192 == 0 {
            // counted while others change it, so it goes wrong bit by bit
            let there = |b: &usize| self.states[*b].load(Relaxed) < AWAY;
            let all = (0..SLOTS).filter(|s| self.is_packed(*s)).flat_map(|s| s * BLOCKS..(s + 1) * BLOCKS);
            self.runs.store(all.filter(|b| there(b) && (*b == 0 || !there(&(b - 1)))).count() as i64, Relaxed);
        }
        if times % 128 == 0 && crate::work::free() < crate::work::machine() / 8 {
            self.leave(now / 2);
        }
    }
    /// How many more stretches there are with this block than without it.
    fn joins(&self, b: usize) -> i64 {
        let there = |b: Option<usize>| b.and_then(|b| self.states.get(b).filter(|_| self.is_packed(b / BLOCKS))).is_some_and(|s| s.load(Relaxed) < AWAY) as i64;
        1 - there(b.checked_sub(1)) - there(Some(b + 1))
    }
    /// Makes blocks readable, or not. With marks each call is for blocks of one chunk, or more that have theirs.
    fn open(&self, b: usize, n: usize, yes: bool) -> io::Result<()> {
        // SAFETY: a part of our reservation. Who reads there when it is shut waits in the handler.
        check(unsafe {
            if self.marks() {
                libc::madvise(self.addr(b), n * BLOCK as usize, if yes { UNGUARD } else { GUARD })
            } else {
                libc::mprotect(self.addr(b), n * BLOCK as usize, if yes { libc::PROT_READ } else { libc::PROT_NONE })
            }
        })
    }
    fn marks(&self) -> bool {
        self.marks.get() == Some(&true)
    }
    /// Has the chunk of a block get its marks, so that it can be readable but for them.
    fn mark(&self, b: usize) -> io::Result<()> {
        let c = b / CHUNK_BLOCKS;
        let (state, mut tries) = (&self.chunks[c], 0);
        loop {
            match state.compare_exchange(0, 1, AcqRel, Acquire) {
                Ok(_) => break,
                Err(2) => return Ok(()),
                Err(_) => Self::wait(&mut tries),
            }
        }
        let (at, len) = (self.addr(c * CHUNK_BLOCKS), CHUNK_BLOCKS * BLOCK as usize);
        // SAFETY: a part of our reservation, in which nothing can be read yet.
        let r = check(unsafe { libc::madvise(at, len, GUARD) }).and_then(|_| check(unsafe { libc::mprotect(at, len, libc::PROT_READ) }));
        state.store(if r.is_ok() { 2 } else { 0 }, Release);
        r
    }
    /// The content is all there before anybody can read any of it.
    fn show(&self, b: usize, content: &[u8]) -> io::Result<()> {
        self.room(b / BLOCKS).write_all_at(content, b as u64 * BLOCK)?;
        if self.marks() {
            self.mark(b)?;
        }
        let open = || self.open(b, 1, true);
        // too many mappings: fewer blocks, fewer mappings. (who holds the hand may be waiting for this block, so no waiting for it)
        for _ in 0..1000 {
            if open().is_ok() {
                return Ok(());
            }
            if let Ok(hand) = self.hand.try_lock() {
                self.trim_some(hand, self.held.load(Relaxed) / 2, usize::MAX);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        open()
    }
    /// A block that was there when the server started can't be read.
    #[cold]
    fn lost(&self, b: usize, e: io::Error) {
        let (slot, at) = (b / BLOCKS, b as u64 % BLOCKS as u64 * BLOCK);
        if !self.inside {
            eprintln!("fatal: data file {slot:05}.seg can't be read at byte {at} of what it holds: {e}");
            std::process::abort();
        }
        // SAFETY: see above.
        unsafe { &*self.own }.fail.unread(b as u64 * BLOCK);
        _ = self.show(b, &vec![0; BLOCK as usize]);
    }
    /// Has the thread let go of blocks until there are only so many.
    fn leave(&self, most: usize) {
        if self.leave.fetch_min(most, AcqRel) == usize::MAX
            && let Some(t) = self.maid.get()
        {
            t.unpark();
        }
    }
    /// Lets go of blocks until there are only so many. In small lots, as others wait for the hand.
    fn trim(&self, most: usize) {
        let mut looks = 2 * self.hand.lock().unwrap().len();
        while looks > 0 && self.held.load(Relaxed) > most {
            let n = self.trim_some(self.hand.lock().unwrap(), most, 16);
            if n == 0 {
                break;
            }
            looks = looks.saturating_sub(n);
        }
    }
    /// The same for at most `lot` blocks. Returns how many it has looked at.
    fn trim_some(&self, mut hand: std::sync::MutexGuard<VecDeque<u32>>, most: usize, lot: usize) -> usize {
        let (mut gone, mut n) = (vec![], 0);
        let (most_gone, looks) = (self.held.load(Relaxed).saturating_sub(most).min(lot), 2 * hand.len());
        while gone.len() < most_gone && n < looks {
            let Some(b) = hand.pop_front() else { break };
            n += 1;
            let s = &self.states[b as usize];
            if !self.is_packed(b as usize / BLOCKS) || s.load(Relaxed) >= AWAY {
                continue; // an old entry, or someone else is letting go of it
            }
            if s.compare_exchange(IDLE, BUSY, AcqRel, Relaxed).is_ok() {
                self.leaves(b as usize);
                gone.push(b as usize);
            } else {
                _ = s.compare_exchange(READY, IDLE, AcqRel, Relaxed);
                hand.push_back(b);
            }
        }
        // They are BUSY, which take_off() waits for. So the calls, which take long, need not hold up who wants the hand.
        drop(hand);
        // A scan has unpacked one after the other. Those take one call together.
        gone.sort_unstable();
        for part in gone.chunk_by(|a, b| a + 1 == *b) {
            self.hide(part[0], part.len());
            part.iter().for_each(|b| self.states[*b].store(AWAY, Release));
        }
        n
    }
    /// Counts a block that has just become BUSY and will be gone.
    fn leaves(&self, b: usize) {
        self.runs.fetch_sub(self.joins(b), Relaxed);
        self.held.fetch_sub(1, Relaxed);
        HELD.fetch_sub(BLOCK as usize, Relaxed);
    }
    /// Takes the memory of BUSY blocks away.
    fn hide(&self, b: usize, n: usize) {
        let len = n * BLOCK as usize;
        if self.open(b, n, false).is_ok() {
            // SAFETY: a plain call on our own file.
            unsafe { libc::fallocate(self.room(b / BLOCKS).as_raw_fd(), libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE, b as i64 * BLOCK as i64, len as i64) };
        }
        // Else there is no mapping to spare for the parts before and behind it. It stays readable then, with the right content.
    }
    /// Lets go of the unpacked blocks in a part of a slot. False: it is not packed.
    pub(super) fn forget(&self, slot: usize, from: u64, len: u64) -> bool {
        let _hand = self.hand.lock().unwrap();
        if !self.is_packed(slot) {
            return false;
        }
        for i in from / BLOCK..(from + len).div_ceil(BLOCK).min(BLOCKS as u64) {
            let b = slot * BLOCKS + i as usize;
            if [READY, IDLE].iter().any(|s| self.states[b].compare_exchange(*s, BUSY, AcqRel, Relaxed).is_ok()) {
                self.leaves(b);
                self.hide(b, 1);
                self.states[b].store(AWAY, Release);
            }
        }
        true
    }
    /// Puts a packed file in the place of what the slot shows now, which has to be the same bytes, or nothing that anyone reads.
    pub(super) fn lay(self: &Arc<Self>, slot: usize, pack: Pack, format: u8) -> io::Result<()> {
        self.begin()?;
        self.take_off(slot);
        let _hand = self.hand.lock().unwrap();
        *self.files[slot].write().unwrap() = Some((Arc::new(pack), sum_by(format)));
        let room = self.room(slot);
        // Who reads on without having asked again gets the signal from here on, and waits until the blocks are said to be away.
        self.on[slot].store(true, SeqCst);
        // SAFETY: replaces a part of our own reservation in one step.
        let r = unsafe {
            let at = slot * SEG as usize;
            libc::mmap((self.base + at) as *mut _, SEG as usize, libc::PROT_NONE, libc::MAP_SHARED | libc::MAP_FIXED | libc::MAP_NORESERVE, room.as_raw_fd(), at as i64)
        };
        if r == libc::MAP_FAILED {
            let e = io::Error::last_os_error();
            self.on[slot].store(false, SeqCst);
            *self.files[slot].write().unwrap() = None;
            return Err(e);
        }
        self.chunks[slot * BLOCKS / CHUNK_BLOCKS..][..BLOCKS / CHUNK_BLOCKS].iter().for_each(|c| c.store(0, Release));
        self.states[slot * BLOCKS..][..BLOCKS].iter().for_each(|s| s.store(AWAY, Release));
        Ok(())
    }
    /// The slot is about to show something else, and nobody reads it.
    pub(super) fn take_off(&self, slot: usize) {
        let _hand = self.hand.lock().unwrap();
        if !self.is_packed(slot) {
            return;
        }
        let mut tries = 0;
        for b in slot * BLOCKS..(slot + 1) * BLOCKS {
            loop {
                let s = self.states[b].load(Acquire);
                if s != BUSY && self.states[b].compare_exchange(s, BUSY, AcqRel, Relaxed).is_ok() {
                    if s != AWAY {
                        self.leaves(b);
                        self.hide(b, 1);
                    }
                    break;
                }
                Self::wait(&mut tries);
            }
        }
        *self.files[slot].write().unwrap() = None;
        self.on[slot].store(false, SeqCst);
        self.states[slot * BLOCKS..][..BLOCKS].iter().for_each(|s| s.store(READY, Release));
    }
    /// Makes what the first packed segment needs.
    pub(super) fn begin(self: &Arc<Self>) -> io::Result<()> {
        let mut threads = self.threads.lock().unwrap();
        if self.rooms.get().is_some() {
            return Ok(());
        }
        // SAFETY: plain system calls, whose results are looked at.
        let (rooms, [from, to]) = unsafe {
            let one = |_| {
                let fd = libc::memfd_create(c"kalkidb-unpacked".as_ptr(), libc::MFD_CLOEXEC);
                check(fd)?;
                let f = File::from_raw_fd(fd);
                f.set_len(SLOTS as u64 * SEG).map(|()| f)
            };
            let rooms = (0..ROOMS).map(one).collect::<io::Result<Vec<File>>>()?;
            let mut p = [0; 2];
            check(libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC))?;
            (rooms, p.map(|f| OwnedFd::from_raw_fd(f)))
        };
        _ = self.marks.set(can_mark(&rooms[0]) && std::env::var("NOMARK").is_err());
        _ = self.rooms.set(rooms);
        signal::watch(self, to);
        ALL.lock().unwrap().push(Arc::downgrade(self));
        ANY.store(true, SeqCst);
        // for those who got the signal
        let me = self.clone();
        let mut from = File::from(from);
        let run = move || {
            let mut b = [0u8; 8];
            while from.read_exact(&mut b).is_ok() && b != [255; 8] {
                let b = rd64(&b) as usize;
                if me.is_packed(b / BLOCKS) {
                    me.fill(b);
                }
            }
        };
        threads.push(std::thread::Builder::new().name("unpack".into()).stack_size(1 << 20).spawn(run)?);
        let me = self.clone();
        let run = move || {
            while !me.closed.load(Acquire) {
                match me.leave.swap(usize::MAX, AcqRel) {
                    usize::MAX => std::thread::park(),
                    n => me.trim(n),
                }
            }
        };
        let maid = std::thread::Builder::new().name("unpack".into()).stack_size(1 << 20).spawn(run)?;
        _ = self.maid.set(maid.thread().clone());
        threads.push(maid);
        for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()).min(8) {
            let me = self.clone();
            let run = move || {
                loop {
                    let mut q = me.queue.lock().unwrap();
                    let b = loop {
                        if me.closed.load(Relaxed) {
                            return;
                        }
                        match q.pop_front() {
                            Some(b) => break b as usize,
                            None => q = me.bell.wait(q).unwrap(),
                        }
                    };
                    drop(q);
                    // (others may have been faster, and what is asked for early may be gone by now)
                    if me.is_packed(b / BLOCKS) && me.states[b].load(Relaxed) == AWAY {
                        me.fill(b);
                    }
                }
            };
            threads.push(std::thread::Builder::new().name("unpack".into()).stack_size(1 << 20).spawn(run)?);
        }
        Ok(())
    }
    /// Before the address space goes. The threads must not touch it any more.
    pub(super) fn close(&self) {
        if self.rooms.get().is_none() || self.process != std::process::id() {
            return; // (after a fork the threads are in the other process)
        }
        ALL.lock().unwrap().retain(|p| !std::ptr::eq(p.as_ptr(), self));
        {
            let _q = self.queue.lock().unwrap();
            self.closed.store(true, SeqCst);
        }
        self.bell.notify_all();
        self.maid.get().inspect(|t| t.unpark());
        signal::unwatch(self.base);
        let all = std::mem::take(&mut *self.threads.lock().unwrap());
        all.into_iter().for_each(|t| _ = t.join());
        HELD.fetch_sub(self.held.swap(0, Relaxed) * BLOCK as usize, Relaxed);
    }
}

/// Who comes upon a block that is away gets a signal.
mod signal {
    use super::*;
    use std::cell::UnsafeCell;
    use std::mem::MaybeUninit;
    use std::ptr::null_mut;

    /// Never freed, only used again, because the handler may look at them at any time.
    struct Watched {
        base: AtomicUsize, // 0: none
        states: AtomicPtr<AtomicU8>,
        on: AtomicPtr<AtomicBool>,
        pipe: AtomicI32,
        next: *const Watched,
    }
    static FIRST: AtomicPtr<Watched> = AtomicPtr::new(null_mut());
    static CHANGING: Mutex<()> = Mutex::new(());
    struct Before(UnsafeCell<MaybeUninit<libc::sigaction>>);
    // SAFETY: written once, before the handler that reads it is there.
    unsafe impl Sync for Before {}
    static BEFORE: Before = Before(UnsafeCell::new(MaybeUninit::uninit()));

    fn each() -> impl Iterator<Item = &'static Watched> {
        let mut p = FIRST.load(Acquire).cast_const();
        // SAFETY: null, or one that lives forever.
        std::iter::from_fn(move || unsafe { p.as_ref() }.inspect(|w| p = w.next))
    }
    pub fn watch(p: &Packs, pipe: OwnedFd) {
        static ONCE: Once = Once::new();
        ONCE.call_once(install);
        let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        let w = each().find(|w| w.base.load(Relaxed) == 0).unwrap_or_else(|| {
            let new = Watched { base: AtomicUsize::new(0), states: AtomicPtr::new(null_mut()), on: AtomicPtr::new(null_mut()), pipe: AtomicI32::new(-1), next: FIRST.load(Relaxed) };
            let w = Box::leak(Box::new(new));
            FIRST.store(w, Release);
            w
        });
        w.states.store(p.states.as_ptr().cast_mut(), Relaxed);
        w.on.store(p.on.as_ptr().cast_mut(), Relaxed);
        w.pipe.store(std::os::fd::IntoRawFd::into_raw_fd(pipe), Relaxed);
        w.base.store(p.base, Release);
    }
    /// Ends the thread at the other end of the pipe, too.
    pub fn unwatch(base: usize) {
        let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        for w in each().filter(|w| w.base.load(Relaxed) == base) {
            w.base.store(0, SeqCst);
            // SAFETY: the pipe that watch() was given, and which nobody uses after this.
            unsafe {
                let fd = w.pipe.swap(-1, SeqCst);
                libc::write(fd, [255u8; 8].as_ptr().cast(), 8);
                libc::close(fd);
            }
        }
    }
    fn install() {
        // SAFETY: plain calls. The old handler is read before the new one is in place.
        unsafe {
            if libc::sigaction(libc::SIGSEGV, std::ptr::null(), (*BEFORE.0.get()).as_mut_ptr()) != 0 {
                return;
            }
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = met as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) as usize;
            a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_NODEFER;
            libc::sigaction(libc::SIGSEGV, &a, null_mut());
        }
    }
    extern "C" fn met(sig: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
        // SAFETY: the kernel's arguments. Nothing here but system calls and atomics, so any thread can be interrupted anywhere.
        unsafe {
            // (a positive code: the kernel says so, and not another process)
            let at = if (*info).si_code > 0 { (*info).si_addr() as usize } else { 0 };
            for w in each() {
                let base = w.base.load(Acquire);
                if base == 0 || at < base || at - base >= SLOTS * SEG as usize {
                    continue;
                }
                let b = (at - base) / BLOCK as usize;
                if !(*w.on.load(Relaxed).add(b / BLOCKS)).load(Acquire) {
                    continue; // nothing may be read there
                }
                let errno = *libc::__errno_location();
                // The access is tried again when this returns, so whatever is not as it should be yet comes back here.
                if (*w.states.load(Relaxed).add(b)).load(Acquire) == AWAY {
                    let b = b as u64;
                    libc::write(w.pipe.load(Relaxed), (&raw const b).cast(), 8);
                }
                libc::nanosleep(&libc::timespec { tv_sec: 0, tv_nsec: 50_000 }, null_mut());
                *libc::__errno_location() = errno;
                return;
            }
            // not ours: who was there before, or the end that the signal has without anyone
            let before = &*(*BEFORE.0.get()).as_ptr();
            match before.sa_sigaction {
                libc::SIG_DFL | libc::SIG_IGN => {
                    let mut a: libc::sigaction = std::mem::zeroed();
                    a.sa_sigaction = libc::SIG_DFL;
                    libc::sigaction(sig, &a, null_mut());
                    if at == 0 {
                        libc::raise(sig); // an access would be tried again by itself
                    }
                }
                f if before.sa_flags & libc::SA_SIGINFO != 0 => std::mem::transmute::<usize, extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void)>(f)(sig, info, context),
                f => std::mem::transmute::<usize, extern "C" fn(i32)>(f)(sig),
            }
        }
    }
}

/// What packing a segment teaches for the next one. Making a dictionary takes as long as packing 50 MB, and files that follow each other
/// mostly hold the same kind of documents.
#[derive(Default)]
pub(super) struct Last {
    /// None: a dictionary did not help.
    dict: Option<Arc<Writer>>,
    /// What was left of a byte, in the samples. 0: nothing has been packed yet.
    rate: f64,
}
/// Where in each block the first record begins that does so there, or its end.
fn first_records(from: &File, len: u64) -> io::Result<Vec<usize>> {
    let (mut all, mut b) = (vec![], vec![]);
    let mut next = SHDR; // where the next record begins
    for at in (0..len).step_by(BLOCK as usize) {
        let end = (at + BLOCK).min(len);
        all.push((next.max(at) - at).min(end - at) as usize);
        if next < end {
            b.resize((end - at) as usize, 0);
            from.read_exact_at(&mut b, at)?;
        }
        while next < end {
            // (records begin at multiples of 8, so its length lies in this block)
            next += rec_size((rd32(&b[(next - at) as usize..]) & 0xFFF_FFFF) as usize);
        }
    }
    Ok(all)
}
/// Finds the dictionary for a file. None: it is better without one.
fn dictionary(from: &File, len: u64, starts: &dyn Fn(u64) -> usize, sum: shred::Sum, last: &Mutex<Last>) -> io::Result<Option<Arc<Writer>>> {
    // (blocks that are cut short at the end are not worth looking at)
    let blocks = len / BLOCK;
    let some = |n: u64, first: u64| -> io::Result<Vec<(Vec<u8>, usize)>> {
        let step = (blocks / n).max(1);
        let one = |i| {
            let mut b = vec![0; BLOCK as usize];
            from.read_exact_at(&mut b, i * BLOCK).map(|()| (b, starts(i)))
        };
        (first.min(step - 1)..blocks).step_by(step as usize).map(one).collect()
    };
    let tests = some(16, 5)?;
    let all: usize = tests.iter().map(|t| t.0.len()).sum();
    if all == 0 {
        return Ok(None);
    }
    let try_it = |w: Option<&Writer>| {
        let mut way = shred::Way::Both;
        tests.iter().map(|(d, lead)| shred::pack(d, *lead, &mut way, sum, w).len()).sum::<usize>() as f64 / all as f64
    };
    let mut l = last.lock().unwrap_or_else(|e| e.into_inner());
    // what the dictionary itself takes counts too
    let cost = |w: &Writer| w.packed.len() as f64 / len as f64;
    let now = try_it(l.dict.as_deref()) + l.dict.as_deref().map_or(0.0, cost);
    if l.rate != 0.0 && now <= l.rate * 1.05 {
        return Ok(l.dict.clone());
    }
    let mut best = (if l.dict.is_some() { try_it(None) } else { now }, None);
    if l.dict.is_some() && now < best.0 {
        best = (now, l.dict.clone());
    }
    let mut texts = vec![];
    some(160, 0)?.iter().for_each(|(d, lead)| shred::texts(d, *lead, &mut texts));
    if let Some(w) = Writer::train(&texts) {
        let r = try_it(Some(&w)) + cost(&w);
        // each reader has to load it, so a little is not enough
        if r < best.0 * 0.98 {
            best = (r, Some(Arc::new(w)));
        }
    }
    (l.rate, l.dict) = best;
    Ok(l.dict.clone())
}

/// Writes the packed form of a full segment's file into another one, and flushes it. None: it would hardly be smaller, or `stop` says so.
pub(super) fn write(from: &File, to: &File, stop: impl Fn() -> bool, threads: usize, mut now: impl FnMut() -> usize, last: &Mutex<Last>) -> io::Result<Option<Pack>> {
    let len = from.metadata()?.len();
    let mut h = header(from)?;
    let sum = sum_by(h[25]);
    /// Blocks for each thread before they meet.
    const EACH: usize = if cfg!(feature = "tiny-segments") { 2 } else { 16 };
    let mut ways = vec![shred::Way::Both; threads];
    let mut index = Vec::with_capacity((START - SHDR) as usize);
    let first = first_records(from, len)?;
    let with = dictionary(from, len, &|i| first[i as usize], sum, last)?;
    let with = with.as_deref();
    let mut shared = vec![0; DHDR];
    if let Some(w) = with {
        shared.clear();
        shared.extend_from_slice(&(w.packed.len() as u32).to_le_bytes());
        shared.extend_from_slice(&(w.dict.size as u32).to_le_bytes());
        shared.extend_from_slice(&w.dict.hash.to_le_bytes());
        shared.extend_from_slice(&w.packed);
    }
    to.write_all_at(&shared, START)?;
    let mut at = START + shared.len() as u64;
    let mut b = vec![];
    let mut start = 0;
    while start < len {
        if stop() {
            return Ok(None);
        }
        let threads = now().clamp(1, threads);
        b.resize((len - start).min((threads * EACH) as u64 * BLOCK) as usize, 0);
        from.read_exact_at(&mut b, start)?;
        let blocks: Vec<(&[u8], usize)> = b.chunks(BLOCK as usize).zip(first[(start / BLOCK) as usize..].iter().copied()).collect();
        let done: Vec<Vec<Vec<u8>>> = std::thread::scope(|s| {
            let all: Vec<_> = blocks.chunks(EACH).zip(&mut ways).map(|(part, way)| s.spawn(move || part.iter().map(|(d, lead)| shred::pack(d, *lead, way, sum, with)).collect())).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        for z in done.into_iter().flatten() {
            to.write_all_at(&z, at)?;
            index.extend_from_slice(&(z.len() as u32).to_le_bytes());
            index.extend_from_slice(&shred::seal(&z).to_le_bytes());
            at += z.len() as u64;
        }
        // pictures and the like
        if at > START + (start + b.len() as u64) / 10 * 9 && start + b.len() as u64 >= len.min(2 << 20) {
            return Ok(None);
        }
        start += b.len() as u64;
    }
    index.resize(BLOCKS * 12, 0);
    index.extend_from_slice(&(len as u32).to_le_bytes());
    index.extend_from_slice(&(BLOCK as u32).to_le_bytes());
    let seal = hash_bytes(6, &index);
    index.extend_from_slice(&seal.to_le_bytes());
    let features = rd32(&h[26..]) | PACKED | SHARED;
    h[26..30].copy_from_slice(&features.to_le_bytes());
    let seal = hash_bytes(1, &h[8..32]);
    h[32..40].copy_from_slice(&seal.to_le_bytes());
    to.write_all_at(&index, SHDR)?;
    to.write_all_at(&h, 0)?;
    to.sync_all()?;
    Pack::of(to, &h)
}

impl Log {
    /// Shows a segment's file in its slot, packed or not. Returns the length of the segment.
    pub(super) fn mount(&self, slot: usize, file: &File) -> io::Result<u64> {
        let h = header(file)?;
        match Pack::of(file, &h)? {
            Some(p) => {
                let len = p.len;
                self.packs.lay(slot, p, h[25])?;
                Ok(len)
            }
            None => {
                self.packs.take_off(slot);
                self.map(slot, file, 0, SEG)?;
                Ok(file.metadata()?.len().min(SEG))
            }
        }
    }
    /// Writes the first `len` bytes of a packed segment into a file as they were.
    pub(super) fn write_plain(&self, slot: usize, to: &File, len: u64) -> io::Result<()> {
        for at in (0..len).step_by(BLOCK as usize) {
            // (a copy, as the kernel can't wait for a block)
            let part = self.bytes(slot, at, (at + BLOCK).min(len)).to_vec();
            to.write_all_at(&part, at)?;
        }
        Ok(())
    }
}

//! Append-only storage in fixed-size segment files, written and read through one memory map.
//!
//! Segment: 64-byte header, then records. Record: u32 length | kind << 28, u32 collection, u32 record id, u32 checksum,
//! payload padded to 8 bytes. A record is found by its offset: slot * SEG + position in the slot's file. Slots are
//! reused; the sequence number in the header gives the order segments were written in.
//!
//! Header: 8 bytes magic, u64 sequence number, u64 end of the segment before, u8 starts inside a group, u8 format, u32 features,
//! 2 bytes to spare, u64 checksum of all that but the magic, u8 the segment before is on disk, 3 bytes unused, u32 where its records
//! end if the file is longer, or 0, u64 optime and u32 term
//! of the newest record before it, u32 checksum of those two. A program refuses a format or a feature it doesn't know, before it
//! changes anything, so the first 40 bytes must mean the same in every format. The bytes to spare were always 0 and are not looked
//! at: they can tell what a program may as well not know. The first of them is 1 when "list" was there before the segment. Programs from before there was a format, which wrote 0 there, look at
//! neither format nor features. Only a new magic keeps those out.
//!
//! Formats: 0 and 1 are the same. Since 2 the checksum of a record covers all of it, see fold(); its magic is new, because programs
//! from before there was a format would take its records for a write cut short, and drop them.
//!
//! On a member of a replica set the log is the oplog too: a replicated record carries a trailer behind its document, which
//! rec() splits off. Records of one transaction form a group, written in one go: all but the last say that more follow, and a
//! segment's header says whether it starts inside a group. A group without its end at the end of the log never happened.
//! The file "list" names the segments there must be and how far the log had certainly got. It is replaced when a segment
//! is completed or deleted and when the server stops. The segments left over can't tell by themselves that one is lost. It is there
//! before the first segment is, whose header says so: when it is missing later, others may be too.
//!
//! A backup shares the files of full segments through hard links. So a file may be written to only while it has a single name:
//! while it is being filled. What has to change an older one, such as a rollback, puts a new file in its place.
//!
//! Where the system can't exchange a part of a map under its readers ([sys::DIRECT], Windows), there is no window: the newest segment is
//! mapped for writing, a part more each time it grows, and records are written into the map. They are in the file at once then, and
//! survive this process, so push() only counts them. A flush hands the map's pages to the disk before it flushes the file. A full
//! segment keeps the room it had, with zeros, until the next start cuts it, as a file that is mapped can't be cut. The zeros end it
//! for whoever reads it. And before a file is deleted or replaced, its map goes.
//!
//! Files are mapped read-only. The part being written is plain memory (the window) lying over its place in the map, so a
//! record can be read at its offset at once. push() writes the window to the file, many records per call, and lays the
//! file back over each full chunk. Writing through the map instead would cost a page fault per page and an interrupt to
//! every core whenever the kernel writes a page back.
use crate::types::bson::{hash_bytes, rd32, rd64};
use crate::base::err::{Res, err, FILE_STREAM_FAILED, INTERNAL_ERROR};
use crate::base::fail;
use crate::base::lock::Mutex;
use crate::base::sys::{self, FileExt, names, private};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, MutexGuard, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

mod copies;
mod known;
mod memory;
mod packed;
mod patch;
mod recover;
mod salvage;
mod shrink;
mod strips;
mod window;
pub use known::sign;
pub mod splice;
pub use packed::alone;
pub use patch::{LEAST, Patched, Tells, over_any};
pub use splice::Edit;
use patch::{PATCHED, Patches, RESIZED};
use packed::{PACKED, Packs, SHARED};
pub use memory::{Asked, ago, ask, fetch, in_memory, millis, miss, missed, paced, urgent};
use memory::*;
pub use recover::{readable, settle};
use recover::*;
pub use salvage::{Bad, Found, Salvage};
pub use strips::{Strip, Vals};

/// Small in crash tests, so that segments fill, get cleaned and are reused quickly.
/// Names a place in the log for whoever reads that it can't be read.
#[cfg(feature = "embed")]
fn unreadable(off: u64) -> String {
    format!("the data file {:05}.seg cannot be read at byte {}", off / SEG, off % SEG)
}
pub const SEG: u64 = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 64 << 20 };

const SLOTS: usize = 8192; // 512 GB
/// With less address space than this for them (16 GB) there is no point in starting.
const FEWEST: usize = SLOTS / 32;
const SHDR: u64 = 64;
const RHDR: usize = 16;
pub const RESTORE: &str = "Restore a backup, or save what can be read with --repairTo <new directory>";
/// Did the files not open because some are damaged or missing? Then other members may help. Everything else, such as a full disk, another
/// server in the same directory or a newer format, is no fault of the data.
pub fn is_damage(e: &io::Error) -> bool {
    e.to_string().contains(RESTORE)
}
/// It begins with letters of the name that KalkiDB had first, because that is how all existing data files begin.
const MAGIC: &[u8; 8] = b"SPDBSEG2";
/// Up to format 1.
const MAGIC_1: &[u8; 8] = b"SPDBSEG1";
/// The newest format this program reads, and the one it writes. 0 is from before formats were counted.
/// One more when any older program would misread a segment. A segment keeps the format it began with, so one of an older format
/// must not get records of a newer one: begin a new segment.
const FORMAT: u8 = 2;
/// The features this program knows, one bit each: what only some segments have, and who doesn't know it can't read them. A segment
/// has a feature's bit from its beginning, and only if it may use it: once the last of them is cleaned away, older programs can read
/// the data again.
const FEATURES: u32 = PACKED | PATCHED | SHARED | RESIZED;
/// The window grows and shrinks by this much.
const CHUNK: u64 = if SEG / 128 > sys::PAGE as u64 { SEG / 128 } else { sys::PAGE as u64 };
/// So much in a second or less, and a segment gets all of its room.
const RUSH: u64 = 2 << 20;
/// Disk space new documents do not get, so that deleting and cleaning up still work on a full disk.
const SPARE: u64 = 2 * SEG;
/// A network thread waits so long at most for another one that hands writes to the files.
const STANDS: Duration = Duration::from_millis(20);
/// A flush that takes so long, in microseconds, is worth sparing: a hard disk has to turn for each.
const SPINS: u64 = 2000;
/// So much of the newest segment gets its zeros at a time, see zeros().
const FILL: u64 = 1 << 20;
/// A small change to a document, see patch.rs.
pub const PATCH: u32 = 0;
pub const PUT: u32 = 1;
pub const DEL: u32 = 2;
/// Not about one document: a change to the catalog or a notice to other members.
pub const NOTE: u32 = 3;
/// Bits beside the kind: the record has a trailer; it is part of a group and not its end.
const OP: u32 = 4;
const PART: u32 = 8;
/// Collections with this bit in their id belong to one member and are not replicated.
pub const LOCAL: u32 = 1 << 31;
/// End of a trailer: optime, wall clock, term, flags. Filled in with the end of the log locked.
const STAMP: usize = 24;
/// Size of a record that says a document is gone, once it is out of the oplog.
pub const MARKER: u64 = RHDR as u64;
/// Distance between the places in the log that can be found by optime.
const MARK: u64 = 256 << 10;

pub struct Rec<'a> {
    pub kind: u32,
    pub coll: u32,
    pub rid: u32,
    pub data: &'a [u8],
    pub size: u64,
    /// Everything about the write besides the document. Empty when it is not replicated.
    pub tail: &'a [u8],
    /// More records of its group follow.
    pub part: bool,
}
impl<'a> Rec<'a> {
    pub fn stamp(&self) -> Option<Stamp> {
        let s = self.tail.len().checked_sub(STAMP).map(|at| &self.tail[at..])?;
        Some(Stamp { ts: rd64(s), wall: rd64(&s[8..]) as i64, term: rd32(&s[16..]), flags: rd32(&s[20..]) })
    }
    /// The optional parts of the trailer, in the order of their flags.
    pub fn extras(&self) -> &'a [u8] {
        &self.tail[..self.tail.len().saturating_sub(STAMP)]
    }
    /// The document, or {_id: ...} if the record tells only what is new in it.
    pub fn doc(&self) -> &'a [u8] {
        if self.kind == PATCH && !self.tail.is_empty() { splice::id_of(self.data) } else { self.data }
    }
    /// The patch in a record of that kind. One that is replicated tells more than that. Empty: whoever wrote it down had the change already.
    pub fn patch(&self) -> &'a [u8] {
        if self.tail.is_empty() { self.data } else { &self.data[splice::without_patch(self.data).len()..] }
    }
}
/// When and by whom a record was written, and what else its trailer holds (see oplog.rs).
#[derive(Clone, Copy, Debug)]
pub struct Stamp {
    pub ts: u64,
    pub wall: i64,
    pub term: u32,
    pub flags: u32,
}
const NEVER: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };
impl Stamp {
    fn bytes(&self) -> [u8; STAMP] {
        let mut b = [0; STAMP];
        b[..8].copy_from_slice(&self.ts.to_le_bytes());
        b[8..16].copy_from_slice(&self.wall.to_le_bytes());
        b[16..20].copy_from_slice(&self.term.to_le_bytes());
        b[20..].copy_from_slice(&self.flags.to_le_bytes());
        b
    }
}
/// Where a record went.
#[derive(Clone, Copy)]
pub struct Place {
    pub off: u64,
    /// Its optime; 0 when it is not replicated.
    pub ts: u64,
    /// A snapshot is open that must not see this change: the version it replaces has to be remembered.
    pub keep: bool,
}

/// What the cleaner needs to know about one slot.
#[derive(Default)]
pub struct SegInfo {
    pub seq: AtomicU64, // 0: free
    pub used: AtomicU32,
    pub live: AtomicU32,
    /// Bytes of delete markers, which only the oldest segment can drop.
    pub tomb: AtomicU32,
    /// It is full, and all of it is shown from its file.
    shown: AtomicBool,
    /// How many entries of the oplog begin here.
    pub entries: AtomicU32,
    /// Which checksum the records have, when a repair had to find out by trying: 1 is fold_1(), 2 is fold(). Else 0, and the header says.
    sums: AtomicU8,
    /// A hash over the checksums of its records, in order. See Points.
    chain: AtomicU64,
    /// When all of it was last checked, in seconds.
    checked: AtomicU64,
}
/// For whoever copies something from memory: how far the log went when that began and when it ended. A document whose newest record
/// lies before `from` did not change after that. But the copy may say something newer of it, if a later record is gone: after
/// a power cut, a rollback, or when an older backup came back. So the log must also still have what was the end when the copy was
/// done. Everything older is there, too, then: only the newest records ever get lost.
#[derive(Clone, Default)]
pub struct Points {
    pub from: Vec<Point>,
    pub end: Point,
}
/// A place in a segment, and the chain there. Two logs that agree on it hold the same records up to it in that segment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub seq: u64,
    pub pos: u32,
    pub chain: u64,
}
/// Which records were there at some points, by slot: those before this position.
pub struct Known(Vec<u32>);
impl Known {
    #[inline]
    pub fn has(&self, off: u64) -> bool {
        ((off % SEG) as u32) < self.0[(off / SEG) as usize]
    }
}

/// Parts of the map that are to be read from the disk: addresses and lengths.
pub type Want = Vec<(usize, usize)>;
struct Tail {
    slot: usize,
    seq: u64,
    pos: u64,
    alloc: u64,
    /// When it last got more room, and how much had been written by then.
    extended: (Instant, u64),
    /// It got all there is, because much came at once.
    rushed: bool,
    file: Arc<File>,
    free: Vec<u32>,
    next_slot: usize,
    /// End of the window; from here on the map shows nothing. In front of it lies what push() has yet to write.
    window: u64,
    /// Where in the active segment the next push() starts.
    pushed: u64,
    /// Ends of sealed segments that push() has yet to write.
    left: Vec<Part>,
    /// Up to here the active segment's file has been written once, with zeros behind the records. Its room may reach further.
    filled: u64,
    /// Sealed segments not yet on disk: slot, file, and the file that follows.
    sealed: Vec<(usize, Arc<File>, Arc<File>)>,
    dir_dirty: bool,
    /// The newest record's optime, wall clock and term.
    last: Stamp,
    /// The first optime of that term, as far as known.
    since: u64,
    /// The newest cluster time heard of or given out.
    clock: u64,
    /// The term this member writes in, or None while it may not: only a primary takes writes.
    writing: Option<u32>,
    /// Everything up to this optime is in the files.
    pushed_ts: u64,
    /// A group is being written.
    group: bool,
    /// Bytes written since the last mark.
    unmarked: u64,
    /// The active segment is of an older format, so the next record begins a new one.
    old: bool,
    /// It may hold patches.
    patched: bool,
    /// There were some since it began, or one is about to come: the next one may hold them, too.
    patching: bool,
}

impl Tail {
    /// The stamp for the next record, or the first of n that will follow each other.
    fn next(&mut self, n: u32) -> Res<Stamp> {
        let Some(term) = self.writing else { return err(crate::base::err::NOT_PRIMARY, "not primary") };
        let now = crate::base::clock::now_ms();
        let ts = ((now / 1000) as u64).wrapping_shl(32).max(self.last.ts.max(self.clock)) + 1;
        self.clock = ts + n as u64 - 1;
        Ok(Stamp { ts, wall: now.max(self.last.wall), term, flags: 0 })
    }
}
/// A record about to be written.
struct New<'a> {
    kind: u32,
    coll: u32,
    rid: u32,
    data: &'a [u8],
    op: Option<(&'a [u8], Stamp)>,
    hashed: Hashed,
}
/// The hash of a record's data, if someone has worked it out already, and the record id for which: see [Log::hash_ahead].
pub type Hashed = Option<(u32, u64)>;
impl New<'_> {
    fn head(&self) -> u32 {
        let n = self.data.len() + self.op.map_or(0, |(e, _)| e.len() + STAMP);
        n as u32 | (self.kind | if self.op.is_some() { OP } else { 0 }) << 28
    }
    /// The checksum of everything but the stamp, worked out before the log is locked.
    fn sum(&self) -> u32 {
        let h = self.hashed.filter(|h| h.0 == self.rid).map(|h| h.1);
        debug_assert!(h.is_none_or(|h| h == hash_bytes(seed(self.head(), self.rid), self.data)));
        let h = h.unwrap_or_else(|| hash_bytes(seed(self.head(), self.rid), self.data));
        checksum_of(fold, h, self.coll) ^ self.op.map_or(0, |(e, _)| sum_extras(fold, e))
    }
    fn stamp(&mut self, s: Stamp) {
        if let Some((_, own)) = &mut self.op {
            *own = Stamp { flags: own.flags, ..s };
        }
    }
}
/// The records of one transaction on their way into the log, which stays locked meanwhile.
pub struct Group<'a> {
    log: &'a Log,
    t: MutexGuard<'a, Tail>,
    first: Stamp,
    /// The optime at which the whole group takes effect.
    pub last: u64,
    open: bool,
}
impl Group<'_> {
    /// Adds a record to the oplog entry with this number. The last record is the one that makes the group count.
    pub fn put(&mut self, kind: u32, coll: u32, rid: u32, data: &[u8], entry: u32, flags: u32, extras: &[u8], last: bool) -> Place {
        let mut new = New { hashed: None, kind: kind | if last { 0 } else { PART }, coll, rid, data, op: Some((extras, Stamp { flags, ..self.first })) };
        let sum = new.sum();
        new.stamp(Stamp { ts: self.first.ts + entry as u64, ..self.first });
        self.t.group = self.open;
        self.open = true;
        match self.log.append(&mut self.t, &new, sum, true) {
            Ok(p) => {
                self.t.group = !last;
                Place { ts: self.last, keep: self.log.oldest.load(Relaxed) < self.last, ..p }
            }
            Err(e) => {
                // half a group cannot be taken back once parts of it may be in the files
                fail::stop(format_args!("writing a transaction failed: {}", e.msg))
            }
        }
    }
}
/// An open snapshot. Versions that were current at its optime stay readable until it is dropped.
pub struct Snap {
    log: Arc<Log>,
    pub ts: u64,
}
impl Clone for Snap {
    fn clone(&self) -> Snap {
        *self.log.snaps.lock().unwrap().get_mut(&self.ts).unwrap() += 1;
        Snap { log: self.log.clone(), ts: self.ts }
    }
}
impl Drop for Snap {
    fn drop(&mut self) {
        let mut s = self.log.snaps.lock().unwrap();
        let n = s.get_mut(&self.ts).unwrap();
        *n -= 1;
        if *n == 0 {
            s.remove(&self.ts);
        }
        self.log.oldest.store(s.first_key_value().map_or(u64::MAX, |(k, _)| *k), Release);
    }
}

/// Bytes from..to of a slot, in the window but not in the file.
struct Part {
    file: Arc<File>,
    slot: usize,
    from: u64,
    to: u64,
    last: bool,
}

/// What the sync thread is asked for.
#[derive(Default)]
struct Asks {
    /// How far the log is to get on disk.
    upto: u64,
    /// How many have asked since the last flush that it made began, and for how many it waits.
    n: u32,
    enough: u32,
}

/// Keeps what every write changes off the cache lines of what every command reads.
#[repr(align(128))]
struct Apart<T>(T);
impl<T> std::ops::Deref for Apart<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}
impl<T> std::ops::DerefMut for Apart<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}
pub struct Log {
    dir: PathBuf,
    base: *mut u8,
    /// There is address space for so many segments: [SLOTS], or fewer where the system gives less.
    slots: usize,
    /// Those segments whose files are compressed.
    packs: Arc<Packs>,
    patches: Arc<Patches>,
    /// The memory in front of the newest segment's file.
    window: window::Window,
    tail: Apart<Mutex<Tail>>,
    pub segs: Box<[SegInfo]>,
    /// The sequence number of the newest segment, times SLOTS, and its slot.
    newest: AtomicU64,
    /// Half of the machine's memory: up to here the documents are taken to fit in the file cache.
    roomy: u64,
    /// So many bytes may yet be read around what is asked for.
    around: AtomicI64,
    /// They have outgrown it.
    wide: AtomicBool,
    /// On btrfs: what has been reserved since it last counted how much space is free.
    uncounted: Option<AtomicU64>,
    /// Segments compressed since the start.
    pub shrunk: AtomicU64,
    /// Total bytes ever appended, how many of them the files have, and how many are on disk.
    written: Apart<AtomicU64>,
    pushed: Apart<AtomicU64>,
    push_lock: Mutex<()>,
    /// Handing writes to the files takes far longer than it should.
    standing: AtomicBool,
    synced: AtomicU64,
    sync_lock: Mutex<()>,
    /// The files with the fields of single segments, by slot. They are looked for once.
    strips: Mutex<HashMap<usize, Arc<Strip>>>,
    stripped: std::sync::Once,
    /// Full segments are being compressed.
    packing: AtomicBool,
    /// The slots whose segments have a compressed copy. See copies.rs.
    copies: Mutex<HashSet<usize>>,
    /// How far the file "list" says the log had got: sequence number, position.
    listed: Mutex<(u64, u64)>,
    /// How far it can say so by now. See owe().
    owed: Mutex<Option<(u64, u64)>>,
    /// There is such a file.
    has_list: AtomicBool,
    /// Someone has deleted the files under the running server. What is in them can still be read, but nothing new would last.
    gone: AtomicBool,
    /// No other member of a replica set has the data.
    pub alone: AtomicBool,
    /// A file handle that is given up when a program has used up all of its own.
    spare: Mutex<Option<File>>,
    want: Mutex<Asks>,
    wake: Condvar,
    pub stop: AtomicBool,
    pub fsyncs: AtomicU64,
    /// When the flush that is running began, by millis(). 0: none is.
    flushing: AtomicU64,
    /// The same for handing writes to the files.
    pushing: AtomicU64,
    /// The same for getting room in them, with the lock on the end of the log held.
    holding: AtomicU64,
    /// How much had been written at the last tidy().
    calm: AtomicU64,
    /// When `written` gets here, the files need more room.
    room: AtomicU64,
    /// How long the last one took, in microseconds.
    took: AtomicU64,
    /// Seconds for which documents may still be missing from memory.
    cold: AtomicU32,
    /// Counts them.
    second: AtomicU32,
    /// Records get trailers: this server belongs to a replica set, or is about to.
    repl: AtomicBool,
    /// All other members know records that tell only what is new in a document.
    small: AtomicBool,
    /// The newest optime given out, and the newest one that is on disk.
    pub ts: AtomicU64,
    pub safe_ts: AtomicU64,
    /// Open snapshots by optime, and the oldest of them (u64::MAX: none).
    snaps: Mutex<BTreeMap<u64, u32>>,
    oldest: AtomicU64,
    /// Some optimes and the offsets of their records, in order.
    marks: Mutex<Vec<(u64, u64)>>,
    /// Emptied segments that may be needed still: by snapshots up to this optime, and by a rollback until it is committed.
    emptied: Mutex<Vec<(usize, u64)>>,
    /// The segment that check_some() is at: its slot, its number, and how far it got.
    checking: Mutex<Option<(usize, u64, u64)>>,
    /// Held while the log is read without a collection's lock, so that no segment goes away.
    pub reading: RwLock<()>,
}
// SAFETY: base points to a mapping that lives as long as the log; writes go to unpublished space under `tail`.
unsafe impl Send for Log {}
unsafe impl Sync for Log {}
impl Drop for Log {
    fn drop(&mut self) {
        #[cfg(feature = "embed")]
        fail::unwatch(self.base);
        self.packs.close();
        // SAFETY: the mapping that open() made. What was read from it was borrowed from this log.
        unsafe { sys::unmap(self.base, SEG as usize * self.slots) };
    }
}

pub fn padded(n: usize) -> usize {
    n.div_ceil(8) * 8
}
pub fn rec_size(n: usize) -> u64 {
    (RHDR + padded(n)) as u64
}
type Fold = fn(u64) -> u32;
fn checksum(fold: Fold, a: u32, coll: u32, rid: u32, data: &[u8]) -> u32 {
    checksum_of(fold, hash_bytes(seed(a, rid), data), coll)
}
fn seed(head: u32, rid: u32) -> u64 {
    (head as u64) << 32 | rid as u64
}
fn checksum_of(fold: Fold, h: u64, coll: u32) -> u32 {
    fold(h ^ (coll as u64).wrapping_mul(K))
}
const K: u64 = 0x9E3779B97F4A7C15;
/// Makes 32 bits of a hash, each of which depends on all of its bits.
fn fold(h: u64) -> u32 {
    (h.wrapping_mul(K) >> 32) as u32
}
/// The same up to format 1. It undoes the last step of hash_bytes(), and what is left does not depend on the upper half of the last
/// 8 bytes: a change there goes unnoticed.
fn fold_1(h: u64) -> u32 {
    (h ^ h >> 32) as u32
}
/// The chain of a segment with one more record.
fn chained(chain: u64, sum: u32) -> u64 {
    let h = (chain ^ sum as u64).wrapping_add(1).wrapping_mul(K);
    h ^ h >> 32
}
fn sum_extras(fold: Fold, e: &[u8]) -> u32 {
    fold(hash_bytes(2, e))
}
fn sum_stamp(fold: Fold, s: &[u8; STAMP]) -> u32 {
    fold(hash_bytes(3, s))
}
/// The checksum of a header's last part, the same in all formats. Its 12 bytes end in the lower half that fold_1() does cover.
fn sum_before(h: &[u8]) -> u32 {
    fold_1(hash_bytes(4, &h[48..60]))
}
/// Asks the processor to load the memory at p ahead of its use.
#[inline]
pub fn prefetch<T>(p: *const T) {
    #[cfg(target_arch = "x86_64")]
    // SAFETY: a hint; any address will do.
    unsafe {
        std::arch::x86_64::_mm_prefetch(p.cast(), std::arch::x86_64::_MM_HINT_T0)
    };
    #[cfg(not(target_arch = "x86_64"))]
    let _ = p;
}
/// The slot that a segment's file belongs to, by its name.
fn slot_of(path: &Path) -> Option<usize> {
    path.file_name()?.to_str()?.strip_suffix(".seg")?.parse().ok()
}
/// Has a segment that is longer than its records say where they end, in case a crash came before roll() could do it. The header of the
/// next segment says it too, but that one may be cleaned away, which must find this on disk.
fn note_end(file: &File, end: u64) -> io::Result<()> {
    let mut there = [0; 4];
    file.read_exact_at(&mut there, 44)?;
    if u32::from_le_bytes(there) as u64 != end {
        file.write_all_at(&(end as u32).to_le_bytes(), 44)?;
        file.sync_all()?;
    }
    Ok(())
}
/// Copies the first `len` bytes of a file.
fn copy_start(mut from: &File, mut to: &File, len: u64) -> io::Result<()> {
    from.rewind()?; // on Windows, reading at a place has moved it
    if io::copy(&mut from.take(len), &mut to)? == len { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}
/// How far the log in a directory had got, and the sequence numbers of the segments there must be. None: there is no such file.
fn read_list(dir: &std::path::Path) -> io::Result<Option<((u64, u64), Vec<u64>)>> {
    let b = match std::fs::read(dir.join("list")) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        b => b?,
    };
    let n = b.len().saturating_sub(8);
    if n < 16 || n % 8 != 0 || hash_bytes(2, &b[..n]) != rd64(&b[n..]) {
        return Err(io::Error::other(format!("the file \"list\" is damaged, and others may be too. {RESTORE}")));
    }
    Ok(Some(((rd64(&b), rd64(&b[8..])), b[16..n].chunks(8).map(rd64).collect())))
}
/// Puts the file "list" into a directory, in the place of the one there.
fn write_list_to(dir: &Path, end: (u64, u64), seqs: impl Iterator<Item = u64>) -> io::Result<()> {
    let mut b: Vec<u8> = [end.0, end.1].into_iter().chain(seqs).flat_map(u64::to_le_bytes).collect();
    b.extend(hash_bytes(2, &b).to_le_bytes());
    let new = dir.join("list.new");
    let mut f = private(&new)?;
    f.write_all(&b)?;
    f.sync_all()?;
    sys::replace(&new, &dir.join("list"))?;
    sys::sync_dir(dir)
}
/// Where the newest log's files are mapped, for place_of().
static MAPPED: AtomicUsize = AtomicUsize::new(0);
static MAPPED_SLOTS: AtomicUsize = AtomicUsize::new(0);
/// The slot and the position in its file that an address belongs to. Fit for a signal handler: it takes no lock and no memory.
pub fn place_of(addr: usize) -> Option<(usize, usize)> {
    let at = addr.checked_sub(Some(MAPPED.load(Relaxed)).filter(|&b| b != 0)?)?;
    (at < SEG as usize * MAPPED_SLOTS.load(Relaxed)).then_some((at / SEG as usize, at % SEG as usize))
}

/// Address space for `most` slots, or for half as many as often as it takes: some kernels, as the one of 64-bit Raspberry Pi OS for
/// a Pi 3 or 4, give a process 512 GB in all.
fn reserve(most: usize) -> io::Result<(*mut u8, usize)> {
    let mut slots = most;
    loop {
        match sys::reserve(SEG as usize * slots) {
            Ok(base) => return Ok((base, slots)),
            Err(_) if slots / 2 >= FEWEST => slots /= 2,
            Err(e) => return Err(io::Error::new(e.kind(), format!("the system gives this process less than {} GB of address space, which is needed to map the data files (it takes no memory). ulimit -v may limit it: {e}", (SEG as usize * slots) >> 30))),
        }
    }
}

impl Log {
    /// The most bytes of data files that there is address space for.
    pub fn most(&self) -> u64 {
        self.slots as u64 * SEG
    }
    /// Is there address space for less than on other systems?
    pub fn narrow(&self) -> bool {
        self.slots < SLOTS
    }
    /// A file of a slot that lies beyond the address space.
    fn beyond(&self, path: &Path) -> io::Error {
        io::Error::other(format!("{} can't be opened here: this system gives the program address space for {} GB of data files only, and this data was written where there is more", path.display(), self.most() >> 30))
    }
    /// A log without any files yet. Reserves address space only.
    fn blank(dir: PathBuf) -> io::Result<Log> {
        let (base, slots) = reserve(SLOTS)?;
        MAPPED_SLOTS.store(slots, Relaxed);
        MAPPED.store(base as usize, Relaxed);
        let segs = (0..SLOTS).map(|_| SegInfo::default()).collect();
        let patches = Arc::new(Patches::new());
        Ok(Log {
            roomy: crate::base::work::machine() / 2,
            wide: AtomicBool::new(false),
            uncounted: sys::on_btrfs(&dir).then(AtomicU64::default),
            shrunk: AtomicU64::new(0),
            around: AtomicI64::new(crate::base::work::machine() as i64 / 2),
            dir,
            base,
            slots,
            packs: Packs::new(base as usize, slots, patches.clone()),
            patches,
            window: Default::default(),
            tail: Apart(Mutex::new(Tail { slot: 0, seq: 0, pos: SEG, alloc: 0, extended: (Instant::now(), 0), rushed: false, file: Arc::new(sys::no_file()?), free: vec![], next_slot: 0, window: SEG, pushed: SEG, left: vec![], filled: 0, sealed: vec![], dir_dirty: false, last: NEVER, since: 0, clock: 0, writing: None, pushed_ts: 0, group: false, unmarked: 0, old: false, patched: false, patching: false })),
            segs,
            newest: AtomicU64::new(0),
            written: Apart(AtomicU64::new(0)),
            pushed: Apart(AtomicU64::new(0)),
            push_lock: Mutex::new(()),
            standing: AtomicBool::new(false),
            synced: AtomicU64::new(0),
            sync_lock: Mutex::new(()),
            strips: Mutex::default(),
            stripped: std::sync::Once::new(),
            packing: AtomicBool::new(false),
            copies: Mutex::default(),
            listed: Mutex::new((0, 0)),
            owed: Mutex::new(None),
            has_list: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            alone: AtomicBool::new(true),
            spare: Mutex::new(sys::no_file().ok()),
            want: Mutex::default(),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            fsyncs: AtomicU64::new(0),
            flushing: AtomicU64::new(0),
            pushing: AtomicU64::new(0),
            holding: AtomicU64::new(0),
            room: AtomicU64::new(0),
            calm: AtomicU64::new(0),
            took: AtomicU64::new(0),
            cold: AtomicU32::new(0),
            second: AtomicU32::new(1),
            repl: AtomicBool::new(false),
            small: AtomicBool::new(false),
            ts: AtomicU64::new(0),
            safe_ts: AtomicU64::new(0),
            snaps: Mutex::default(),
            oldest: AtomicU64::new(u64::MAX),
            marks: Mutex::default(),
            emptied: Mutex::default(),
            checking: Mutex::default(),
            reading: RwLock::new(()),
        })
    }
    /// Cuts the file of a segment to `len` bytes, for writing on from there. If a backup has the file too, this one gets its own.
    fn own_file(&self, slot: usize, file: File, len: u64, grows: bool) -> io::Result<File> {
        let m = file.metadata()?;
        let packed = self.packs.is_packed(slot);
        let shared = names(&file)? > 1;
        if sys::DIRECT && m.len() == sys::fit(len) && !(grows && shared) && !packed {
            let mut rest = vec![0; (m.len() - len) as usize];
            file.read_exact_at(&mut rest, len)?;
            if rest.iter().all(|&b| b == 0) {
                note_end(&file, len)?;
                return Ok(file); // it has been cut before, or never needed to be
            }
        }
        if !shared && !packed {
            if m.len() != len || sys::DIRECT {
                if sys::DIRECT {
                    self.unmap(slot)?;
                }
                file.set_len(len)?;
                if sys::DIRECT {
                    file.set_len(sys::fit(len))?;
                    note_end(&file, len)?;
                    self.mount(slot, &file)?;
                }
            }
            return Ok(file);
        }
        let new = self.dir.join("segment.new");
        let own = private(&new)?;
        if packed { self.write_plain(slot, &own, len)? } else { copy_start(&file, &own, len)? }
        if sys::DIRECT {
            own.set_len(sys::fit(len))?;
            note_end(&own, len)?;
        }
        own.sync_all()?;
        drop(file); // not every system puts a file in the place of one that is open
        if sys::DIRECT {
            self.unmap(slot)?;
        }
        sys::replace(&new, &self.path(slot))?;
        sys::sync_dir(&self.dir)?;
        self.mount(slot, &own)?;
        Ok(own)
    }
    fn path(&self, slot: usize) -> PathBuf {
        self.dir.join(format!("{slot:05}.seg"))
    }
    fn addr(&self, off: u64) -> *mut u8 {
        // SAFETY: offsets are below slots * SEG, the size of the reservation.
        unsafe { self.base.add(off as usize) }
    }
    /// Lays the file over from..to of its slot. Readers there see the same bytes before and after.
    fn map(&self, slot: usize, file: &File, from: u64, to: u64) -> io::Result<()> {
        let (at, n) = (self.addr(slot as u64 * SEG + from), (to - from) as usize);
        // SAFETY: a part of our own reservation, and the file has what was there.
        unsafe { sys::map_file(at, n, file, from)? };
        // Data that fits in memory is read in larger pieces, so a file cache that was
        // emptied fills again quickly. Beyond that a miss should cost one page only.
        if self.wide.load(Relaxed) {
            sys::advise(at, n, sys::Read::Random);
        }
        Ok(())
    }
    /// Notes whether the data still fits in memory. What was mapped while it did is to be read one page at a time, too, from then on.
    fn measure(&self) {
        let all = || self.segs.iter().enumerate().filter(|(_, s)| s.seq.load(Relaxed) != 0).map(|(i, _)| i);
        if all().count() as u64 * SEG > self.roomy && !self.wide.swap(true, Relaxed) {
            all().for_each(|slot| self.advise(slot, sys::Read::Random));
        }
    }
    /// Is there more data than fits in memory?
    pub fn is_wide(&self) -> bool {
        self.wide.load(Relaxed)
    }
    /// Lets go of a part of a file in memory.
    fn forget(&self, slot: usize, file: &File, from: u64, len: u64) {
        if self.packs.forget(slot, from, len) {
            return sys::drop_cache(file, 0, 0);
        }
        // pages with small changes are our own, and would not come back with them
        let patches = self.patches.lock();
        if patches.contains_key(&slot) {
            return;
        }
        // SAFETY: the map is of a file that nobody writes to through it, so its pages come back when they are read again.
        unsafe { sys::let_go(self.addr(slot as u64 * SEG + from), len as usize) };
        sys::drop_cache(file, from, len);
    }
    /// Tells the kernel how the file of a segment will be read.
    fn advise(&self, slot: usize, how: sys::Read) {
        sys::advise(self.addr(slot as u64 * SEG), SEG as usize, how);
    }
    /// Gives back memory and disk space that writing has not needed for a while. Called once a second.
    pub fn tidy(&self) {
        self.window.tidy();
        let now = self.written();
        if self.calm.swap(now, Relaxed) != now || self.stands() || !self.all_pushed() || fail::over() {
            return;
        }
        let Ok(mut t) = self.tail.try_lock() else { return };
        let want = Self::enough(t.pos, 0);
        if t.rushed && self.written() == now && want < t.alloc {
            t.rushed = false;
            // no harm if it fails: the next start does it
            if self.while_held(|| t.file.set_len(want)).is_ok() {
                t.alloc = want;
                t.filled = t.filled.min(want);
                self.room.store(now + want - t.pos, Relaxed);
            }
        }
    }
    /// Lays window memory over from..to of a slot that nobody reads yet. There may be anything in it.
    fn lay(&self, slot: usize, from: u64, to: u64) -> io::Result<()> {
        // SAFETY: a part of our own reservation.
        unsafe { self.window.lay(self.addr(slot as u64 * SEG + from), (to - from) as usize) }
    }
    /// Shows from..to of a file, which is that long, where the slot shows nothing yet, for writing.
    fn map_to_write(&self, slot: usize, file: &File, from: u64, to: u64) -> io::Result<()> {
        // SAFETY: a part of our own reservation. Only append() writes there, behind what anyone reads.
        unsafe { sys::map_to_write(self.addr(slot as u64 * SEG + from), (to - from) as usize, file, from) }
    }
    /// Hands to the disk what was written into the map of a segment. Its file has to be flushed after that.
    fn flush_map(&self, slot: usize) -> io::Result<()> {
        if sys::DIRECT { sys::flush_map(self.addr(slot as u64 * SEG), SEG as usize) } else { Ok(()) }
    }
    fn bytes(&self, slot: usize, from: u64, to: u64) -> &[u8] {
        if from < to {
            self.packs.need(slot as u64 * SEG + from, to - from);
        }
        // SAFETY: callers stay inside the file or the window, at bytes nobody writes any more.
        unsafe { std::slice::from_raw_parts(self.addr(slot as u64 * SEG + from), (to - from) as usize) }
    }
    /// The format of a segment whose file is mapped, and whose header is intact.
    fn format(&self, slot: usize) -> u8 {
        self.bytes(slot, 25, 26)[0]
    }
    /// The record at pos when its sizes make sense. What it holds has not been looked at.
    fn shaped(&self, slot: usize, pos: u64, len: u64) -> Option<Rec<'_>> {
        if pos + RHDR as u64 > len {
            return None;
        }
        self.need(slot as u64 * SEG + pos, RHDR as u64);
        // SAFETY: inside the file.
        let h = unsafe { std::slice::from_raw_parts(self.addr(slot as u64 * SEG + pos), RHDR) };
        let a = rd32(h);
        let size = rec_size((a & 0xFFF_FFFF) as usize);
        if a == 0 || pos + size > len || a >> 28 & OP != 0 && (a & 0xFFF_FFFF) < 4 {
            return None;
        }
        let r = self.rec(slot as u64 * SEG + pos);
        (a >> 28 & OP == 0 || r.tail.len() >= STAMP).then_some(r)
    }
    /// The record at pos when it is whole and its checksum holds.
    fn valid(&self, slot: usize, pos: u64, len: u64) -> Option<Rec<'_>> {
        self.valid_by(self.fold_of(slot), slot, pos, len)
    }
    fn fold_of(&self, slot: usize) -> Fold {
        let old = match self.segs[slot].sums.load(Relaxed) {
            0 => self.format(slot) < 2,
            n => n == 1,
        };
        if old { fold_1 } else { fold }
    }
    /// Is this copy of a document what the record at off was written with? Only for one without a stamp.
    fn as_written(&self, off: u64, r: &Rec, copy: &[u8]) -> bool {
        let slot = (off / SEG) as usize;
        let h = self.bytes(slot, off % SEG, off % SEG + RHDR as u64);
        checksum(self.fold_of(slot), rd32(h), r.coll, r.rid, copy) == rd32(&h[12..])
    }
    fn valid_by(&self, fold: Fold, slot: usize, pos: u64, len: u64) -> Option<Rec<'_>> {
        let r = self.shaped(slot, pos, len)?;
        // SAFETY: inside the file, as shaped() found.
        let h = unsafe { std::slice::from_raw_parts(self.addr(slot as u64 * SEG + pos), RHDR) };
        let a = rd32(h);
        let mut sum = checksum(fold, a, r.coll, r.rid, r.data);
        if let Some(s) = r.stamp() {
            sum ^= sum_extras(fold, r.extras()) ^ sum_stamp(fold, &s.bytes());
        }
        (sum == rd32(&h[12..])).then_some(r)
    }
    /// Is the record at off as it was written? For whoever makes a copy, which gets a checksum of its own.
    pub fn intact(&self, off: u64) -> bool {
        let slot = (off / SEG) as usize;
        self.valid(slot, off % SEG, self.segs[slot].used.load(Acquire) as u64).is_some() || self.patches.has(slot) && self.valid_in_file(slot, off % SEG)
    }
    /// rec() for walking through a segment that may be damaged. None: there is no telling where the next record begins.
    pub fn step(&self, off: u64) -> Option<Rec<'_>> {
        let slot = (off / SEG) as usize;
        self.shaped(slot, off % SEG, self.segs[slot].used.load(Acquire) as u64)
    }
    /// The first damaged record of a segment.
    pub fn damage(&self, slot: usize) -> Option<u64> {
        let (mut off, end) = (Log::first(slot), self.end(slot));
        while off < end && self.intact(off) {
            off += self.rec(off).size;
        }
        (off < end).then_some(off)
    }
    /// The checksum that the record at off came with.
    fn sum(&self, off: u64) -> u32 {
        rd32(self.bytes((off / SEG) as usize, off % SEG + 12, off % SEG + 16))
    }
    /// How far the segments go now, oldest first, without those that have no records. Everything about a collection that is locked is
    /// in front of that.
    pub fn points(&self) -> Vec<Point> {
        let _t = self.tail.lock().unwrap();
        let all = self.segs.iter().map(|s| Point { seq: s.seq.load(Acquire), pos: s.used.load(Relaxed), chain: s.chain.load(Relaxed) });
        let mut all: Vec<Point> = all.filter(|p| p.seq != 0 && p.pos as u64 > SHDR).collect();
        all.sort_unstable_by_key(|p| p.seq);
        all
    }
    /// Is this segment still there, by its number?
    pub fn holds(&self, seq: u64) -> bool {
        self.segs.iter().any(|s| s.seq.load(Acquire) == seq)
    }
    /// What lies before these points, which open() has looked at.
    pub fn known(&self, points: &Points) -> Known {
        let at: HashMap<u64, u32> = points.from.iter().map(|p| (p.seq, p.pos)).collect();
        Known(self.segs.iter().map(|s| at.get(&s.seq.load(Relaxed)).copied().unwrap_or(0)).collect())
    }
    #[inline]
    pub fn rec(&self, off: u64) -> Rec<'_> {
        let p = self.at(off, RHDR as u64);
        // SAFETY: off came from a record written by put() or accepted by valid(). Segments are unmapped only once no
        // index points into them, and index entries are read and followed under the collection's lock.
        unsafe {
            let h = std::slice::from_raw_parts(p, RHDR);
            let a = rd32(h);
            let n = (a & 0xFFF_FFFF) as usize;
            let p = self.at(off, (RHDR + n) as u64);
            let (mut data, mut tail) = (std::slice::from_raw_parts(p.add(RHDR), n), &[][..]);
            if a >> 28 & OP != 0 {
                (data, tail) = data.split_at_checked(rd32(data) as usize).unwrap_or((data, tail));
            }
            Rec { kind: a >> 28 & 3, coll: rd32(&h[4..]), rid: rd32(&h[8..]), data, size: rec_size(n), tail, part: a >> 28 & PART != 0 }
        }
    }
    /// Where these bytes can be read.
    #[inline(always)]
    fn at(&self, off: u64, n: u64) -> *const u8 {
        if self.packs.is_away(off) || off / packed::BLOCK != (off + n - 1) / packed::BLOCK {
            return self.at_far(off, n);
        }
        self.need(off, n);
        self.addr(off)
    }
    #[inline(never)]
    fn at_far(&self, off: u64, n: u64) -> *const u8 {
        // (one that is there may go at any time, and is then unpacked again where it was)
        let last = (off + n - 1) / packed::BLOCK * packed::BLOCK;
        if (self.packs.is_away(off) || self.packs.is_away(last))
            && let Some(p) = self.packs.aside(off, n, true)
        {
            return p;
        }
        self.need(off, n);
        self.addr(off)
    }
    /// Unpacks what is needed of a compressed segment. If that happens, commands should look first and wait without a lock, from now on.
    #[inline(always)]
    fn need(&self, off: u64, n: u64) {
        if self.packs.need(off, n) && self.cold.load(Relaxed) != COLD {
            self.cold.store(COLD, Relaxed);
        }
    }
    /// How large the compressed segments were before, and how large their files are.
    pub fn packed(&self) -> [u64; 2] {
        let (all, copies) = (self.packs.sizes(|_| true), self.copied());
        [all[0] - copies[0].min(all[0]), all[1] - copies[1].min(all[1])]
    }
    /// The same for the segments that have a compressed copy beside them.
    pub fn copied(&self) -> [u64; 2] {
        let copies = self.copies.lock().unwrap().clone();
        if copies.is_empty() { [0; 2] } else { self.packs.sizes(|s| copies.contains(&s)) }
    }
    /// Has the processor fetch the start of a record that is needed soon.
    #[inline]
    pub fn soon(&self, off: u64) {
        self.near(off, 4);
    }
    /// The same for so many cache lines of it.
    #[inline]
    pub fn near(&self, off: u64, lines: usize) {
        (0..lines).for_each(|i| prefetch(self.addr(off).wrapping_add(i * 64)));
    }
    pub fn info(&self, off: u64) -> &SegInfo {
        &self.segs[(off / SEG) as usize]
    }

    /// Appends a record. It is visible to every thread at once and on disk after the next sync. On a member of a replica set
    /// it gets a trailer with what oplog::note() said about the write.
    pub fn put(&self, kind: u32, coll: u32, rid: u32, data: &[u8]) -> Res<Place> {
        self.put_hashed(kind, coll, rid, data, None)
    }
    /// Hashes documents that are about to be written one by one, for put_hashed(): together that takes much less time.
    /// `rid`: the record id that each will probably get.
    pub fn hash_ahead(&self, docs: &[&[u8]], rid: impl Fn(usize) -> u32) -> Vec<(u32, u64)> {
        if self.replicated() {
            return vec![]; // their records say more than this
        }
        let all: Vec<_> = docs.iter().enumerate().map(|(n, data)| (seed(New { kind: PUT, coll: 0, rid: rid(n), data, op: None, hashed: None }.head(), rid(n)), *data)).collect();
        crate::types::bson::hash_all(&all).into_iter().enumerate().map(|(n, h)| (rid(n), h)).collect()
    }
    pub fn put_hashed(&self, kind: u32, coll: u32, rid: u32, data: &[u8], hashed: Hashed) -> Res<Place> {
        if self.repl.load(Relaxed) && coll & LOCAL == 0 {
            return crate::storage::oplog::noted(kind, |flags, extras| self.put_op(kind, coll, rid, data, flags, extras));
        }
        let new = New { kind, coll, rid, data, op: None, hashed: hashed.filter(|_| kind == PUT) };
        let sum = new.sum();
        self.append(&mut self.tail.lock().unwrap(), &new, sum, kind == DEL)
    }
    fn put_op(&self, kind: u32, coll: u32, rid: u32, data: &[u8], flags: u32, extras: &[u8]) -> Res<Place> {
        let mut new = New { hashed: None, kind, coll, rid, data, op: Some((extras, Stamp { ts: 0, wall: 0, term: 0, flags })) };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        let s = t.next(1)?;
        new.stamp(s);
        let p = self.append(&mut t, &new, sum, kind == DEL)?;
        crate::storage::oplog::wrote(p.ts, flags);
        Ok(p)
    }
    /// A record that says of itself what kind of change it stands for.
    pub fn put_as(&self, data: &[u8], flags: u32, extras: &[u8]) -> Res<Place> {
        self.put_op(NOTE, 0, 0, data, flags, extras)
    }
    /// put() for the cleaner, which frees more than it writes and may use the spare space. Copies are not in the oplog.
    pub fn keep(&self, kind: u32, coll: u32, rid: u32, data: &[u8]) -> Res<u64> {
        let new = New { kind, coll, rid, data, op: None, hashed: None };
        let sum = new.sum();
        self.append(&mut self.tail.lock().unwrap(), &new, sum, true).map(|p| p.off)
    }
    /// Starts a group of records of `size` bytes in all, which will make `entries` oplog entries. Nobody else can write until it ends.
    pub fn group(&self, size: u64, entries: u32) -> Res<Group<'_>> {
        let mut t = self.tail.lock().unwrap();
        if self.tight_for(size) {
            return Err(sys::disk_full().into());
        }
        let first = t.next(entries)?;
        Ok(Group { log: self, last: first.ts + entries as u64 - 1, first, t, open: false })
    }
    /// Appends a record as another member wrote it, trailer and all. Its optime must be newer than any here.
    pub fn copy(&self, r: &Rec) -> Res<Place> {
        let mut t = self.tail.lock().unwrap();
        self.copy_to(&mut t, r, false)
    }
    /// The same for a group of records, which gets here as a whole or not at all.
    pub fn copy_all(&self, g: &[Rec]) -> Res<Vec<Place>> {
        let mut t = self.tail.lock().unwrap();
        if self.tight_for(g.iter().map(|r| r.size).sum()) {
            return Err(sys::disk_full().into());
        }
        let last = g.last().and_then(|r| r.stamp()).map_or(0, |s| s.ts);
        let mut out = Vec::with_capacity(g.len());
        for (i, r) in g.iter().enumerate() {
            match self.copy_to(&mut t, r, i > 0) {
                Ok(p) => out.push(Place { ts: last, keep: self.oldest.load(Relaxed) < last, ..p }),
                Err(e) if i == 0 => return Err(e),
                Err(e) => {
                    // half a group cannot be taken back once parts of it may be in the files
                    fail::stop(format_args!("copying a transaction failed: {}", e.msg))
                }
            }
        }
        Ok(out)
    }
    /// May a record of another member with this stamp come next?
    fn follows(&self, t: &Tail, s: &Stamp, inside: bool) -> Res<()> {
        if t.writing.is_some() {
            return err(crate::base::err::NOT_PRIMARY, "this member writes its own records now");
        }
        if s.ts < t.last.ts || s.ts == t.last.ts && !inside {
            return err(INTERNAL_ERROR, "a record from another member is older than what is here");
        }
        Ok(())
    }
    fn copy_to(&self, t: &mut Tail, r: &Rec, inside: bool) -> Res<Place> {
        let Some(stamp) = r.stamp() else { return err(INTERNAL_ERROR, "a record from another member has no optime") };
        self.follows(t, &stamp, inside)?;
        let new = New { hashed: None, kind: r.kind | if r.part { PART } else { 0 }, coll: r.coll, rid: r.rid, data: r.data, op: Some((r.extras(), stamp)) };
        let sum = new.sum();
        t.group = inside;
        let p = self.append(t, &new, sum, inside)?;
        t.group = r.part;
        t.clock = t.clock.max(stamp.ts);
        Ok(p)
    }
    fn append(&self, t: &mut Tail, new: &New, sum: u32, spare: bool) -> Res<Place> {
        fail::check()?;
        if self.gone() {
            return Err(self.lost());
        }
        let (extras, stamp) = new.op.map_or((&[][..], None), |(e, s)| (e, Some(s)));
        let n = new.data.len() + stamp.map_or(0, |_| extras.len() + STAMP);
        let size = rec_size(n);
        if size > SEG - SHDR {
            return Err(sys::too_large().into()); // only with segments made tiny for tests
        }
        if (t.old || t.pos + size > SEG || t.pos + size > t.alloc) && !spare && self.tight() {
            return Err(sys::disk_full().into());
        }
        if t.old || t.pos + size > SEG {
            self.roll(t)?;
        }
        if t.pos + size > t.alloc {
            self.extend(t, size)?;
            self.room.store(self.written() + t.alloc - t.pos, Relaxed);
        }
        if t.pos + size > t.window {
            let end = (t.pos + size).div_ceil(CHUNK) * CHUNK;
            self.lay(t.slot, t.window, end)?;
            t.window = end;
        }
        let off = t.slot as u64 * SEG + t.pos;
        let mut sum = sum;
        // SAFETY: [off, off+size) is in the window, past everything published, and we hold the tail lock.
        unsafe {
            let p = self.addr(off);
            if n % 8 != 0 {
                p.add(size as usize - 8).cast::<u64>().write_unaligned(0); // what is behind the data
            }
            let mut at = p.add(RHDR);
            std::ptr::copy_nonoverlapping(new.data.as_ptr(), at, new.data.len());
            if let Some(s) = stamp {
                at = at.add(new.data.len());
                std::ptr::copy_nonoverlapping(extras.as_ptr(), at, extras.len());
                let b = s.bytes();
                std::ptr::copy_nonoverlapping(b.as_ptr(), at.add(extras.len()), STAMP);
                sum ^= sum_stamp(fold, &b);
            }
            let mut h = [0u8; RHDR];
            h[..4].copy_from_slice(&new.head().to_le_bytes());
            h[4..8].copy_from_slice(&new.coll.to_le_bytes());
            h[8..12].copy_from_slice(&new.rid.to_le_bytes());
            h[12..].copy_from_slice(&sum.to_le_bytes());
            std::ptr::copy_nonoverlapping(h.as_ptr(), p, RHDR);
        }
        t.pos += size;
        let s = &self.segs[t.slot];
        s.chain.store(chained(s.chain.load(Relaxed), sum), Relaxed);
        // whoever reads the log without its lock may go up to here
        s.used.store(t.pos as u32, Release);
        match new.kind & 3 {
            PUT | PATCH => _ = s.live.fetch_add(size as u32, Relaxed),
            DEL => _ = s.tomb.fetch_add(size as u32, Relaxed),
            _ => {}
        }
        self.written.fetch_add(size, Release);
        crate::base::work::wrote();
        let Some(s) = stamp else { return Ok(Place { off, ts: 0, keep: false }) };
        t.unmarked += size;
        if t.unmarked >= MARK && !t.group {
            t.unmarked = 0;
            self.marks.lock().unwrap().push((s.ts, off));
        }
        if s.ts != t.last.ts {
            self.segs[t.slot].entries.fetch_add(1, Relaxed);
        }
        if s.term != t.last.term {
            t.since = s.ts;
        }
        t.last = s;
        self.ts.store(s.ts, Release);
        Ok(Place { off, ts: s.ts, keep: self.oldest.load(Relaxed) < s.ts })
    }

    // ---- replica sets ----

    /// From now on records carry trailers.
    pub fn replicate(&self) {
        self.repl.store(true, Release);
    }
    pub fn replicated(&self) -> bool {
        self.repl.load(Relaxed)
    }
    /// May records tell only what is new in a document? Members of older versions would not understand them.
    pub fn small(&self) -> bool {
        self.small.load(Relaxed)
    }
    pub fn allow_small(&self, yes: bool) {
        self.small.store(yes, Relaxed);
    }
    /// Lets this member write in a term, or ends that. Once this returns, no write of the old kind is under way.
    pub fn allow(&self, term: Option<u32>) {
        self.tail.lock().unwrap().writing = term;
    }
    /// The newest record's optime and term.
    pub fn last(&self) -> Stamp {
        self.tail.lock().unwrap().last
    }
    /// The newest record that is on disk. Its term is 0 when that is not known: it is older than the newest one then.
    pub fn durable(&self) -> Stamp {
        let t = self.tail.lock().unwrap();
        let ts = self.safe_ts.load(Acquire);
        if ts >= t.last.ts {
            t.last
        } else {
            Stamp { ts, term: if ts >= t.since { t.last.term } else { 0 }, ..t.last }
        }
    }
    /// Lets an empty log begin behind an optime: what came before is copied in another way.
    pub fn begin_after(&self, s: Stamp) -> Res<()> {
        let mut t = self.tail.lock().unwrap();
        if t.seq != 0 {
            return err(INTERNAL_ERROR, "the log is not empty");
        }
        (t.last, t.since, t.clock, t.pushed_ts) = (s, s.ts, t.clock.max(s.ts), s.ts);
        self.ts.store(s.ts, Release);
        self.safe_ts.store(s.ts, Release);
        Ok(())
    }
    /// Are there no files yet?
    pub fn empty(&self) -> bool {
        self.tail.lock().unwrap().seq == 0
    }
    pub fn can_write(&self) -> bool {
        self.tail.lock().unwrap().writing.is_some()
    }
    /// The newest cluster time heard of.
    pub fn clock(&self) -> u64 {
        self.tail.lock().unwrap().clock
    }
    /// Moves the clock on by one, to a time that no record will have.
    pub fn tick(&self) -> u64 {
        let mut t = self.tail.lock().unwrap();
        t.clock += 1;
        t.clock
    }
    /// Moves the clock on to a time heard of elsewhere, so that later writes have later optimes.
    pub fn advance(&self, ts: u64) {
        let mut t = self.tail.lock().unwrap();
        t.clock = t.clock.max(ts);
    }
    /// The first optime that no record and no snapshot has had yet.
    pub fn ahead(&self) -> u64 {
        self.tail.lock().unwrap().last.ts + 1
    }
    /// Opens a snapshot of now, or of an earlier optime for which one is open already (or that is the newest).
    pub fn snapshot(self: &Arc<Log>, at: Option<u64>) -> Option<Snap> {
        let t = self.tail.lock().unwrap();
        let mut s = self.snaps.lock().unwrap();
        let ts = at.unwrap_or(t.last.ts);
        if ts < t.last.ts && s.first_key_value().is_none_or(|(o, _)| *o > ts) {
            return None; // versions that old are gone
        }
        *s.entry(ts).or_default() += 1;
        self.oldest.store(*s.first_key_value().unwrap().0, Release);
        Some(Snap { log: self.clone(), ts })
    }
    /// The same for an optime from before a start, when everything replaced since has been found in the log again.
    pub fn snapshot_again(self: &Arc<Log>, ts: u64) -> Snap {
        let mut s = self.snaps.lock().unwrap();
        *s.entry(ts).or_default() += 1;
        self.oldest.store(*s.first_key_value().unwrap().0, Release);
        Snap { log: self.clone(), ts }
    }
    /// Versions replaced at or before this optime are of no use to anyone.
    pub fn oldest(&self) -> u64 {
        self.oldest.load(Acquire).min(self.ts.load(Acquire))
    }
    /// Takes an emptied segment off the books; it is deleted once nothing can need it.
    pub fn retire(&self, slot: usize) {
        let ts = self.tail.lock().unwrap().last.ts;
        self.emptied.lock().unwrap().push((slot, ts));
    }
    /// The retired segments.
    pub fn all_retired(&self) -> Vec<usize> {
        self.emptied.lock().unwrap().iter().map(|e| e.0).collect()
    }
    /// Deletes retired segments that neither a snapshot nor a rollback to `safe` can need. Returns how many.
    pub fn drop_retired(&self, safe: u64) -> io::Result<usize> {
        let upto = self.oldest.load(Acquire).min(safe);
        let go: Vec<usize> = {
            // what is still live there belongs to dropped collections that are not cleared away yet
            let e = self.emptied.lock().unwrap();
            e.iter().filter(|x| x.1 <= upto && self.segs[x.0].live.load(Acquire) == 0).map(|x| x.0).collect()
        };
        for &slot in &go {
            self.release(slot)?;
            self.emptied.lock().unwrap().retain(|x| x.0 != slot);
        }
        Ok(go.len())
    }
    /// Marks the record at off as superseded.
    pub fn dead(&self, off: u64) {
        self.dead_by(off, self.rec(off).size);
    }
    /// The same for whoever knows its size.
    pub fn dead_by(&self, off: u64, size: u64) {
        self.info(off).live.fetch_sub(size as u32, Relaxed);
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    /// Is the disk so full that only the spare space is left?
    pub fn tight(&self) -> bool {
        self.tight_for(0)
    }
    /// Is there room for as much again as the data files take?
    pub fn fits_twice(&self) -> bool {
        !self.tight_for(self.usage(&[]).0)
    }
    /// The same once `more` bytes have been written.
    pub fn tight_for(&self, more: u64) -> bool {
        let short = |taken: u64| sys::disk(&self.dir).is_some_and(|(all, _, free)| free < SPARE.min(all / 4) + more + taken);
        let taken = self.uncounted.as_ref().map_or(0, |u| u.load(Relaxed));
        if taken == 0 || short(0) || !short(taken) {
            return short(0);
        }
        // Only if it may be so: this takes as long as a flush. The fuller the disk, the sooner it comes again.
        sys::settle_space(&self.dir);
        self.uncounted.as_ref().inspect(|u| _ = u.fetch_sub(taken, Relaxed));
        short(0)
    }
    /// False when a thread failed while it held the log: what is in memory can no longer be trusted.
    pub fn sound(&self) -> bool {
        !self.tail.is_poisoned() && !self.push_lock.is_poisoned() && !self.sync_lock.is_poisoned()
    }
    /// How long the file of a segment gets for a record of `size` bytes at `pos`.
    fn enough(pos: u64, size: u64) -> u64 {
        (pos + size.max(pos.clamp(256 << 10, 8 << 20))).next_multiple_of(sys::GRAIN).min(SEG)
    }
    fn extend(&self, t: &mut Tail, size: u64) -> io::Result<()> {
        let mut want = Self::enough(t.pos, size);
        // While data is being flushed this can take long, and all who write wait. When much comes at once, it is done once a segment.
        let (since, before) = std::mem::replace(&mut t.extended, (Instant::now(), self.written()));
        if t.extended.1 - before >= RUSH && since.elapsed() < Duration::from_secs(1) && !sys::DIRECT && !self.tight_for(SEG) {
            t.rushed = want < SEG;
            want = SEG;
        }
        self.while_held(|| sys::reserve_room(&t.file, t.alloc, want))?;
        if sys::DIRECT {
            self.map_to_write(t.slot, &t.file, t.alloc, want)?;
        }
        self.uncounted.as_ref().inspect(|u| _ = u.fetch_add(want - t.alloc, Relaxed));
        t.alloc = want;
        Ok(())
    }
    /// Does something with the files while the end of the log is locked, and notes since when.
    fn while_held<T>(&self, f: impl FnOnce() -> T) -> T {
        self.holding.store(millis(), Relaxed);
        let r = f();
        self.holding.store(0, Relaxed);
        r
    }
    /// Seals the current segment and starts the next one.
    fn roll(&self, t: &mut Tail) -> io::Result<()> {
        self.while_held(|| self.begin_next(t))
    }
    fn begin_next(&self, t: &mut Tail) -> io::Result<()> {
        let slot = match t.free.last() {
            Some(&s) => s as usize,
            None if t.next_slot < self.slots => t.next_slot,
            None => return Err(io::Error::other(format!("the database is full ({} GB)", self.most() >> 30))),
        };
        if !self.has_list.load(Relaxed) && t.seq == 0 {
            match self.write_list(None) {
                // it is only missing then
                Err(e) if !sys::no_space(&e) => return Err(e),
                _ => {}
            }
        }
        let path = self.path(slot);
        if sys::DIRECT {
            self.unmap(slot)?; // the last segment that failed to start may have left something here
        }
        let file = private(&path)?;
        let mut h = [0u8; SHDR as usize];
        h[..8].copy_from_slice(MAGIC);
        h[8..16].copy_from_slice(&(t.seq + 1).to_le_bytes());
        h[16..24].copy_from_slice(&t.pos.to_le_bytes());
        h[24] = t.group as u8;
        h[25] = FORMAT;
        h[26..30].copy_from_slice(&if t.patching { PATCHED | RESIZED } else { 0 }.to_le_bytes());
        h[30] = self.has_list.load(Relaxed) as u8;
        h[48..56].copy_from_slice(&t.last.ts.to_le_bytes());
        h[56..60].copy_from_slice(&t.last.term.to_le_bytes());
        let sum = sum_before(&h);
        h[60..].copy_from_slice(&sum.to_le_bytes());
        let sum = hash_bytes(1, &h[8..32]);
        h[32..40].copy_from_slice(&sum.to_le_bytes());
        file.write_all_at(&h, 0)?;
        let file = Arc::new(file);
        let (alloc, window) = if sys::DIRECT {
            sys::reserve_room(&file, 0, sys::GRAIN)?;
            self.map_to_write(slot, &file, 0, sys::GRAIN)?;
            (sys::GRAIN, SEG)
        } else {
            // the last segment that failed to start may have left something here
            self.lay(slot, 0, CHUNK)?;
            // SAFETY: just laid there, and nobody reads this slot yet. The header says how to check what follows it.
            unsafe { std::ptr::copy_nonoverlapping(h.as_ptr(), self.addr(slot as u64 * SEG), h.len()) };
            (SHDR, CHUNK)
        };
        if t.seq > 0 {
            if sys::DIRECT {
                // the file can't be cut now, so it says where it ends. This is flushed together with its last records
                t.file.write_all_at(&(t.pos as u32).to_le_bytes(), 44)?;
            } else {
                t.file.set_len(t.pos)?;
            }
            let old = (t.slot, t.file.clone(), file.clone());
            t.sealed.push(old);
            let part = Part { file: t.file.clone(), slot: t.slot, from: t.pushed, to: t.pos, last: true };
            t.left.push(part);
        }
        if t.free.pop().is_none() {
            t.next_slot += 1;
        }
        let i = &self.segs[slot];
        i.used.store(SHDR as u32, Relaxed);
        i.live.store(0, Relaxed);
        i.tomb.store(0, Relaxed);
        i.chain.store(0, Relaxed);
        i.shown.store(false, Relaxed);
        self.checked(slot);
        i.seq.store(t.seq + 1, Release);
        self.newest.store((t.seq + 1) * SLOTS as u64 + slot as u64, Release);
        (t.slot, t.seq, t.pos, t.alloc, t.file, t.dir_dirty) = (slot, t.seq + 1, SHDR, alloc, file, true);
        t.rushed = false;
        (t.window, t.pushed, t.filled, t.old) = (window, SHDR, 0, false);
        t.patched = std::mem::take(&mut t.patching);
        self.measure();
        Ok(())
    }
    pub fn written(&self) -> u64 {
        self.written.load(Acquire)
    }
    /// Hands everything written so far to the files, where it survives this process. Call before telling anyone of a write.
    pub fn push(&self) {
        let upto = self.written();
        if self.pushed.load(Acquire) >= upto {
            return;
        }
        self.push_with(self.push_lock.lock().unwrap(), upto);
    }
    /// The same, once so many bytes wait for it: until then they take memory.
    #[inline]
    pub fn push_from(&self, bytes: u64) {
        // another thread may append and push between the two reads
        if self.written().saturating_sub(self.pushed.load(Acquire)) > bytes {
            self.push();
        }
    }
    /// Whoever writes so much may have to get room in the files first, or to wait for someone who does.
    pub fn short_of_room(&self, bytes: usize) -> bool {
        self.written.load(Relaxed) + 2 * bytes as u64 + (512 << 10) > self.room.load(Relaxed) || self.holding.load(Relaxed) != 0
    }
    pub fn all_pushed(&self) -> bool {
        self.pushed.load(Acquire) >= self.written()
    }
    /// Does the disk stand still?
    pub fn stands(&self) -> bool {
        self.standing.load(Relaxed)
    }
    /// The same for a network thread, whose other clients wait meanwhile. False: another thread is at it and gets nowhere,
    /// because the disk stands still.
    pub fn push_soon(&self) -> bool {
        let upto = self.written();
        if self.pushed.load(Acquire) >= upto {
            return true;
        }
        let mut start = None;
        loop {
            if let Ok(one) = self.push_lock.try_lock() {
                self.push_with(one, upto);
                return true;
            }
            // Which takes some microseconds as a rule. Once it has not, nobody waits until it is over.
            if self.standing.load(Relaxed) {
                return false;
            }
            if start.get_or_insert_with(Instant::now).elapsed() > STANDS {
                self.standing.store(true, Relaxed);
                return false;
            }
            std::thread::sleep(Duration::from_micros(20));
        }
    }
    fn push_with(&self, _one: MutexGuard<()>, upto: u64) {
        if self.pushed.load(Acquire) >= upto {
            return; // the one before took ours along
        }
        let (parts, upto) = {
            let mut t = self.tail.lock().unwrap();
            let mut p = std::mem::take(&mut t.left);
            if t.pushed < t.pos {
                p.push(Part { file: t.file.clone(), slot: t.slot, from: t.pushed, to: t.pos, last: false });
                t.pushed = t.pos;
            }
            t.pushed_ts = t.last.ts;
            (p, self.written())
        };
        // Asked only now: whoever failed while it had the log, or wrote what it could not read, did so before this.
        if fail::over() {
            return;
        }
        let run = || -> io::Result<()> {
            // (else they are there already)
            for p in parts.iter().filter(|_| !sys::DIRECT) {
                p.file.write_all_at(self.bytes(p.slot, p.from, p.to), p.from)?;
                let (a, b) = (p.from / CHUNK * CHUNK, if p.last { SEG } else { p.to / CHUNK * CHUNK });
                if a < b {
                    if !self.map_patched(p.slot, &p.file, a, b)? {
                        self.map(p.slot, &p.file, a, b)?;
                    }
                    self.window.covered(self.addr(p.slot as u64 * SEG + a), (b - a) as usize);
                }
                if p.last {
                    self.segs[p.slot].shown.store(true, Release);
                }
            }
            Ok(())
        };
        self.pushing.store(millis(), Relaxed);
        let r = run();
        self.pushing.store(0, Relaxed);
        if let Err(e) = r {
            return fail::leave(format_args!("writing the data files failed: {e}"));
        }
        self.pushed.store(upto, Release);
        if self.standing.load(Relaxed) {
            self.standing.store(false, Relaxed);
        }
    }
    pub fn synced(&self) -> u64 {
        self.synced.load(Acquire)
    }
    /// Puts everything written so far on disk. After a failed flush the data's state is unknown: see fail.rs.
    pub fn sync(&self) {
        self.sync_to();
    }
    /// The same for a network thread, unless others are at it for longer than `most`.
    pub fn sync_soon(&self, most: Duration) {
        let start = Instant::now();
        while !self.standing.load(Relaxed) {
            if let Ok(one) = self.sync_lock.try_lock() {
                self.sync_with(one);
                return;
            }
            if start.elapsed() > most {
                return;
            }
            std::thread::sleep(Duration::from_micros(20));
        }
    }
    /// The same as sync(). Returns how far the log is on disk for certain: sequence number, position.
    fn sync_to(&self) -> (u64, u64) {
        self.sync_with(self.sync_lock.lock().unwrap())
    }
    fn sync_with(&self, _one: MutexGuard<()>) -> (u64, u64) {
        let (sealed, (slot, active), dir, upto, ts, at) = loop {
            self.push();
            let _still = self.push_lock.lock().unwrap();
            let mut t = self.tail.lock().unwrap();
            // (what is left may be empty: the segment was full, and the record that was to begin the next one was refused)
            if !t.left.is_empty() && self.pushed.load(Acquire) < self.written() {
                continue; // a segment filled up since the push
            }
            let upto = self.pushed.load(Acquire);
            let zeros = self.zeros(&t, upto);
            let all = (std::mem::take(&mut t.sealed), (t.slot, t.file.clone()), std::mem::take(&mut t.dir_dirty), upto, t.pushed_ts, (t.seq, t.pushed));
            drop(t);
            if let Some((from, to)) = zeros {
                self.fill(&all.1.1, from, to);
            }
            break all;
        };
        if fail::over() {
            return at;
        }
        let stopping = self.stop.load(Relaxed);
        if self.gone() {
            return at;
        }
        if at.0 == 0 || self.synced() >= upto && sealed.is_empty() && !stopping {
            return at;
        }
        let _work = crate::base::waits::work(crate::base::waits::Work::Flush);
        let mark = !sealed.is_empty() || stopping;
        self.flushing.store(millis(), Relaxed);
        let start = Instant::now();
        let run = || -> io::Result<()> {
            for (slot, f, next) in sealed {
                self.flush_map(slot)?;
                f.sync_all()?;
                // reaches the disk with that segment, below
                next.write_all_at(&[1], 40)?;
            }
            if dir {
                self.with_handle(|| sys::sync_dir(&self.dir))?;
            }
            self.flush_map(slot)?;
            active.sync_data()?;
            if mark {
                *self.owed.lock().unwrap() = Some(at);
                if stopping || self.took.load(Relaxed) < SPINS {
                    self.owe()?;
                }
            }
            Ok(())
        };
        let r = run();
        self.flushing.store(0, Relaxed);
        self.took.store(start.elapsed().as_micros() as u64, Relaxed);
        // a folder that is deleted under a running server takes writes until the next start, which finds nothing
        if names(&active).is_ok_and(|n| n == 0) {
            self.deleted();
            return at;
        }
        if let Err(e) = r {
            fail::leave(format_args!("flushing to disk failed: {e}"));
            return at;
        }
        self.fsyncs.fetch_add(1, Relaxed);
        self.safe_ts.fetch_max(ts, Release);
        self.synced.store(upto, SeqCst);
        // whoever flushed, those that wait for it hear of it from the sync thread
        drop(self.want.lock().unwrap());
        self.wake.notify_one();
        at
    }
    /// Brings the file "list" up to date after segments got full. An older one is still right, it only knows less. That is why a
    /// slow disk gets a new one once a second at most: its arm goes three times to other places for one, and while much is written,
    /// several segments may get full in that time.
    fn owe(&self) -> io::Result<()> {
        let Some(at) = self.owed.lock().unwrap().take() else { return Ok(()) };
        match self.write_list(Some(at)) {
            // the data has its room
            Err(e) if sys::no_space(&e) => {
                eprintln!("the disk is full: the list of data files is not up to date");
                Ok(())
            }
            r => r,
        }
    }
    /// Which part of the newest segment should get zeros with the flush that is about to begin.
    ///
    /// Its room is reserved, but the first write to a block of it changes what the file system has noted about the file. So the
    /// flush has to write that down too, somewhere else on the disk, and wait for it: a hard disk turns three or four times instead
    /// of once. When zeros have been written there before, many at a time, only the records themselves are left to write.
    /// Whoever reads the file finds zeros there either way. This is only for a slow disk, and for flushes so small that the zeros last for some.
    fn zeros(&self, t: &Tail, upto: u64) -> Option<(u64, u64)> {
        let new = upto.saturating_sub(self.synced());
        // (btrfs and APFS write everything to a new place)
        if sys::DIRECT || !sys::IN_PLACE || self.took.load(Relaxed) < SPINS || new == 0 || new > FILL / 8 || self.uncounted.is_some() || self.stop.load(Relaxed) || fail::over() || t.filled > t.pushed + new + 4096 {
            return None;
        }
        // no byte of a block that has records
        let from = t.filled.max(t.pushed.next_multiple_of(4096));
        let to = t.alloc.min(from + FILL);
        (from < to).then_some((from, to))
    }
    /// Writes them. Hold push_lock: nothing behind the last push gets into the file meanwhile.
    fn fill(&self, file: &Arc<File>, from: u64, to: u64) {
        static ZEROS: [u8; 64 << 10] = [0; 64 << 10];
        let mut at = from;
        while at < to {
            // No harm if it fails: they only save time, and if the disk has a fault, the flush tells.
            match file.write_at(&ZEROS[..ZEROS.len().min((to - at) as usize)], at) {
                Ok(n) if n > 0 => at += n as u64,
                _ => break,
            }
        }
        let mut t = self.tail.lock().unwrap();
        if Arc::ptr_eq(&t.file, file) {
            t.filled = at;
        } else if let Some(p) = t.left.iter().find(|p| p.last && Arc::ptr_eq(&p.file, file)) {
            // The segment was full meanwhile and had been cut to its length. (If that fails, the next start does it.)
            _ = self.while_held(|| file.set_len(p.to));
        }
    }
    /// The files are no longer there. Where other members have the data, one of them takes over once this server has ended. The only
    /// one that has it stays, without taking any more writes, so that everything can be read out of it.
    fn deleted(&self) {
        let dir = self.dir.display();
        if crate::base::report::is_inside() || !self.alone.load(Relaxed) {
            return fail::leave(format_args!("the data files in {dir} have been deleted. Nothing written from now on would last"));
        }
        if !self.gone.swap(true, SeqCst) {
            crate::base::report::say('E', "STORAGE", &format!("the data files in {dir} have been deleted. Do not stop this server: it still has all data until then. Save it with mongodump. Writes are refused from now on"));
        }
    }
    /// Have the files been deleted? Then no write gets on disk any more.
    #[inline]
    pub fn gone(&self) -> bool {
        self.gone.load(Relaxed)
    }
    pub fn lost(&self) -> crate::base::err::Err {
        let msg = format!("the data files in {} have been deleted, so nothing can be written any more. The data can still be read: save it with mongodump before the server is stopped", self.dir.display());
        crate::base::err::fault(FILE_STREAM_FAILED, msg)
    }
    /// Puts the log as it is now into another directory of the same file system, without holding up writes: links to the full
    /// segments, which no longer change, and a copy of the newest one up to the last record on disk. `catalog` adds the catalog
    /// that goes with exactly these records. `still` is a lock on `reading`. Returns the bytes in all, and how many were copied.
    pub fn copy_to_dir(&self, to: &Path, still: RwLockReadGuard<()>, catalog: impl FnOnce() -> io::Result<()>) -> io::Result<(u64, u64)> {
        let end = self.sync_to();
        fail::check()?;
        catalog()?;
        if end.0 == 0 {
            return Ok((0, 0)); // nothing was ever written
        }
        let (mut seqs, mut bytes, mut newest) = (vec![], 0, None);
        for (slot, s) in self.segs.iter().enumerate() {
            let seq = s.seq.load(Acquire);
            if seq == end.0 {
                newest = Some((slot, File::open(self.path(slot))?));
            } else if seq != 0 && seq < end.0 {
                let file = to.join(format!("{slot:05}.seg"));
                std::fs::hard_link(self.path(slot), &file)?;
                bytes += file.metadata()?.len();
            } else {
                continue;
            }
            seqs.push(seq);
        }
        // an open file can be read to its end even if the cleaner deletes it meanwhile
        drop(still);
        let Some((slot, file)) = newest else { return Err(io::Error::other(format!("segment number {} is gone", end.0))) };
        let new = private(&to.join(format!("{slot:05}.seg")))?;
        copy_start(&file, &new, end.1)?;
        if sys::DIRECT {
            new.set_len(sys::fit(end.1))?;
        }
        new.sync_all()?;
        write_list_to(to, end, seqs.into_iter())?;
        Ok((bytes + end.1, end.1))
    }
    /// The last flush, for a server that stops in good order.
    pub fn close(&self) {
        self.stop.store(true, Relaxed);
        self.sync();
    }
    /// Replaces the list on disk. Everything before `end` (sequence number, position) must be on disk already.
    fn write_list(&self, end: Option<(u64, u64)>) -> io::Result<()> {
        self.with_handle(|| self.write_new_list(end))
    }
    /// Does something that opens one file at a time. When the process has no file handles left, that is no failure of the
    /// disk: one is kept for this, and otherwise some may come free.
    fn with_handle(&self, f: impl Fn() -> io::Result<()>) -> io::Result<()> {
        let end = Instant::now() + Duration::from_secs(10);
        let mut r = f();
        while r.as_ref().is_err_and(sys::no_more_files) && Instant::now() < end {
            let mut spare = self.spare.lock().unwrap();
            if spare.take().is_none() {
                std::thread::sleep(Duration::from_millis(10));
            }
            r = f();
            *spare = sys::no_file().ok();
        }
        r
    }
    fn write_new_list(&self, end: Option<(u64, u64)>) -> io::Result<()> {
        let mut listed = self.listed.lock().unwrap();
        let end = end.map_or(*listed, |e| e.max(*listed));
        let seqs = self.segs.iter().map(|s| s.seq.load(Acquire)).filter(|&s| s != 0 && s <= end.0);
        fail::check()?;
        write_list_to(&self.dir, end, seqs)?;
        *listed = end;
        self.has_list.store(true, Relaxed);
        Ok(())
    }
    /// Asks the sync thread to flush up to `upto` soon.
    pub fn ask_sync(&self, upto: u64) {
        let mut w = self.want.lock().unwrap();
        w.n = w.n.saturating_add(1);
        if w.upto < upto || w.n == w.enough {
            w.upto = w.upto.max(upto);
            self.wake.notify_one();
        }
    }
    /// Lets those that were just told of a flush write again before the next one begins. Else that takes only the ones who came
    /// too late for the last, and the clients split into two halves that wait for each other's flushes. `before` have asked for the
    /// last one; returns how many have for this one. It is over once as many are there as wrote lately, or after an eighth of a flush, which is little beside a whole one.
    fn gather(&self, before: u32) -> u32 {
        let took = self.took.load(Relaxed);
        let mut w = self.want.lock().unwrap();
        if took >= SPINS && before > 0 && !self.stop.load(Relaxed) {
            w.enough = before.saturating_add(w.n);
            let most = Duration::from_micros((took / 8).min(2000));
            w = self.wake.wait_timeout_while(w, most, |w| w.n < w.enough && !self.stop.load(Relaxed)).unwrap().0;
        }
        w.enough = 0;
        std::mem::take(&mut w.n)
    }
    /// Has the disk begin with what the files have got since `at`, a segment's number and a place in it, if that is much.
    fn begin(&self, at: &mut (u64, u64)) {
        const MUCH: u64 = SEG / 64;
        let (files, end) = {
            let t = self.tail.lock().unwrap();
            let from = |seq: u64| if seq == at.0 { at.1 } else { 0 };
            let full = t.sealed.len() as u64;
            let mut files: Vec<_> = t.sealed.iter().enumerate().map(|(i, s)| (s.1.clone(), from(t.seq - full + i as u64), SEG)).collect();
            // not the block that is still being filled
            let end = (t.seq, t.pushed / 4096 * 4096);
            files.push((t.file.clone(), from(t.seq), end.1));
            (files, end)
        };
        if end.0 == at.0 && end.1 < at.1 + MUCH {
            return;
        }
        for (file, from, to) in files.iter().filter(|f| f.1 < f.2) {
            sys::begin_writing(file, *from, to - from);
        }
        *at = end;
    }
    /// Flushes when asked, and every 100 ms anyway. `done` runs after each flush, also after one that another thread made.
    pub fn sync_loop(&self, done: impl Fn()) {
        let (mut second, mut had) = (Instant::now(), waited());
        let mut asked = 0;
        let mut told = 0; // a flush before the loop began has to be told too
        let mut begun = (0, 0);
        while !self.stop.load(Relaxed) {
            if fail::failed() {
                return fail::tell(); // a file that could not be read has been noted only
            }
            if self.gone() {
                done(); // whoever waits for a flush is told that there will be none
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            // Much can come in until the next flush. A slow disk begins with it meanwhile, instead of resting first and having all to do then.
            let looks = if self.took.load(Relaxed) < SPINS { 1 } else { 10 };
            for i in 1..=looks {
                let g = self.want.lock().unwrap();
                let quiet = self.wake.wait_timeout_while(g, Duration::from_millis(100) / looks, |w| w.upto <= self.synced() && self.synced() == told).unwrap().1;
                if !quiet.timed_out() {
                    break;
                }
                if i < looks {
                    self.begin(&mut begun);
                }
            }
            if self.synced() < self.written() {
                asked = self.gather(asked);
                self.sync();
            }
            let now = waited();
            if now != had
                && let Some(lacks) = self.lacks_some(now as u64)
            {
                had = now;
                if lacks {
                    self.cold.store(COLD, Relaxed);
                }
            }
            if second.elapsed().as_secs() > 0 {
                second = Instant::now();
                if !fail::over()
                    && let Err(e) = self.owe()
                {
                    fail::leave(format_args!("flushing to disk failed: {e}"));
                }
                self.second.fetch_add(1, Relaxed);
                _ = self.cold.try_update(Relaxed, Relaxed, |n| n.checked_sub(1));
            }
            // another thread's flush may have been the one that somebody waits for
            let now = self.synced();
            if now != told {
                told = now;
                done();
            }
        }
    }

    /// Ends the newest segment, so that the cleaner can go to work on it.
    pub fn turn(&self) -> Res<()> {
        Ok(self.roll(&mut self.tail.lock().unwrap())?)
    }
    pub fn active_slot(&self) -> usize {
        self.tail.lock().unwrap().slot
    }
    /// Offset of the first record in a slot; walk on by adding each record's size until used.
    pub fn first(slot: usize) -> u64 {
        slot as u64 * SEG + SHDR
    }
    pub fn end(&self, slot: usize) -> u64 {
        slot as u64 * SEG + self.segs[slot].used.load(Acquire) as u64
    }
    /// Deletes a sealed segment nothing points into any more.
    pub fn release(&self, slot: usize) -> io::Result<()> {
        fail::check()?;
        let _alone = self.reading.write().unwrap();
        let seq = self.segs[slot].seq.swap(0, AcqRel);
        let gone = self.write_list(None).and_then(|_| {
            if sys::DIRECT {
                self.unmap(slot)?;
            }
            sys::remove(&self.path(slot))
        });
        if let Err(e) = gone {
            if sys::DIRECT && let Err(e) = File::open(self.path(slot)).and_then(|f| self.mount(slot, &f)) {
                fail::stop(format_args!("a data file can't be shown again after it could not be deleted: {e}"));
            }
            // Its records come back with a restart, so the deletions that belong to them have to stay.
            self.segs[slot].seq.store(seq, Release);
            return Err(e);
        }
        self.marks.lock().unwrap().retain(|m| (m.1 / SEG) as usize != slot);
        self.segs[slot].entries.store(0, Relaxed);
        self.unmap(slot)?;
        self.drop_strip(slot);
        self.drop_copy(slot);
        self.tail.lock().unwrap().free.push(slot as u32);
        Ok(())
    }
    /// Puts plain reserved address space back in place of a segment's file.
    fn unmap(&self, slot: usize) -> io::Result<()> {
        self.packs.take_off(slot);
        self.patches.drop_slot(slot);
        // SAFETY: a part of our own reservation that nobody reads any more.
        unsafe { sys::clear(self.addr(slot as u64 * SEG), SEG as usize)? };
        self.window.covered(self.addr(slot as u64 * SEG), SEG as usize);
        Ok(())
    }
    /// Copies the records from `at` on into `f`, in the order they were written, until it says stop or the log ends. `at` is a
    /// segment's sequence number and a position in it, and is moved on. Hold `reading` meanwhile. False: the place is gone.
    pub fn walk(&self, at: &mut (u64, u64), f: &mut dyn FnMut(u64, &Rec) -> bool) -> bool {
        // most readers are at the end: only others look through all slots
        let find = |seq: u64| {
            let new = self.newest.load(Acquire);
            match new / SLOTS as u64 {
                n if n == seq && n > 0 => Some((new % SLOTS as u64) as usize),
                n if n < seq => None,
                _ => self.segs.iter().position(|s| s.seq.load(Acquire) == seq),
            }
        };
        let Some(mut slot) = find(at.0) else { return false };
        loop {
            // the segment after this one is looked for first: once it is there, this one no longer grows
            let next = find(at.0 + 1);
            let end = self.segs[slot].used.load(Acquire) as u64;
            while at.1 < end {
                let off = slot as u64 * SEG + at.1;
                let r = self.rec(off);
                if !f(off, &r) {
                    return true;
                }
                at.1 += r.size;
            }
            if let Some(n) = next {
                (*at, slot) = ((at.0 + 1, SHDR), n);
            } else if self.newest_seq() > at.0 {
                // later segments exist, but the next one has been emptied and deleted
                match self.segs.iter().enumerate().map(|(i, s)| (s.seq.load(Acquire), i)).filter(|x| x.0 > at.0).min() {
                    Some((q, _)) if q == at.0 + 1 => {} // it has just appeared
                    Some((q, n)) => (*at, slot) = ((q, SHDR), n),
                    None => return true,
                }
            } else {
                return true;
            }
        }
    }
    fn newest_seq(&self) -> u64 {
        self.newest.load(Acquire) / SLOTS as u64
    }
    /// Where to start walking to meet every record newer than `ts`: a place at or before the first of them.
    pub fn seek(&self, ts: u64) -> (u64, u64) {
        let m = self.marks.lock().unwrap();
        let i = m.partition_point(|m| m.0 <= ts);
        match i.checked_sub(1).map(|i| m[i].1) {
            Some(off) => (self.info(off).seq.load(Acquire), off % SEG),
            None => (self.segs.iter().map(|s| s.seq.load(Acquire)).filter(|&q| q > 0).min().unwrap_or(0), SHDR),
        }
    }
    /// The oldest segment from which on none is missing, and the newest optime before it: the log is complete from there on.
    pub fn floor(&self) -> (u64, u64) {
        let (seq, s) = self.bottom();
        (seq, s.ts)
    }
    pub fn bottom(&self) -> (u64, Stamp) {
        let _still = self.reading.read().unwrap();
        let mut all: Vec<(u64, usize)> = self.segs.iter().enumerate().map(|(i, s)| (s.seq.load(Acquire), i)).filter(|x| x.0 > 0).collect();
        all.sort_unstable();
        let first = all.windows(2).rposition(|w| w[0].0 + 1 != w[1].0).map_or(0, |i| i + 1);
        let Some(&(seq, slot)) = all.get(first) else { return (0, NEVER) };
        // SAFETY: a segment with a number has its file mapped, header included.
        let h = unsafe { std::slice::from_raw_parts(self.addr(slot as u64 * SEG), SHDR as usize) };
        (seq, Stamp { ts: rd64(&h[48..]), term: rd32(&h[56..]), ..NEVER })
    }
    /// Does a segment begin inside a group of records?
    pub fn starts_inside(&self, seq: u64) -> bool {
        let Some(slot) = self.segs.iter().position(|s| s.seq.load(Acquire) == seq) else { return false };
        // SAFETY: a segment with a number has its file mapped, header included.
        unsafe { *self.addr(slot as u64 * SEG).add(24) == 1 }
    }
    /// Where a segment's records begin.
    pub fn first_of(&self, seq: u64) -> (u64, u64) {
        (seq, SHDR)
    }
    /// Optimes with some records between each two of them.
    pub fn mark_times(&self) -> Vec<u64> {
        self.marks.lock().unwrap().iter().map(|m| m.0).collect()
    }
    /// The end of the log, for walking on from there.
    pub fn here(&self) -> (u64, u64) {
        let t = self.tail.lock().unwrap();
        (t.seq, t.pos)
    }
    /// How many entries the oplog has.
    pub fn entries(&self) -> i64 {
        self.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).map(|s| s.entries.load(Relaxed) as i64).sum()
    }
    /// (bytes in files, bytes of live documents)
    pub fn usage(&self, but: &[usize]) -> (u64, u64) {
        self.segs.iter().enumerate().filter(|(i, s)| s.seq.load(Relaxed) != 0 && !but.contains(i)).fold((0, 0), |(u, l), (_, s)| (u + s.used.load(Relaxed) as u64, l + s.live.load(Relaxed) as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::bson::Write as _;
    use std::sync::mpsc;

    /// A file that only looks like a segment by its name is not ours to delete.
    #[test]
    fn foreign_files_stay() {
        let dir = std::env::temp_dir().join(format!("kalkidb-foreign-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("20250101.seg");
        std::fs::write(&file, b"somebody's data ".repeat(1000)).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        drop(log);
        let there = file.exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(there);
    }
    /// A deleted file has no name left, however many it had, while a handle to it stays of use.
    #[test]
    fn deleted_files_are_noticed() {
        let dir = std::env::temp_dir().join(format!("kalkidb-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (one, two) = (dir.join("one"), dir.join("two"));
        let f = private(&one).unwrap();
        assert_eq!(names(&f).unwrap(), 1);
        std::fs::hard_link(&one, &two).unwrap();
        assert_eq!(names(&f).unwrap(), 2);
        [&one, &two].iter().for_each(|p| std::fs::remove_file(p).unwrap());
        assert_eq!(names(&f).unwrap(), 0); // (Wine still counts them)
        drop(f); // the directory of an open file can't go on every system
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// The server is killed after it has made a segment and before it has written into the one before where that ends. When the newer one
    /// is cleaned away, the older one has to know.
    #[test]
    fn a_full_segment_knows_its_end() {
        if !sys::DIRECT {
            return; // a full segment is as long as its records are
        }
        let dir = std::env::temp_dir().join(format!("kalkidb-ends-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = || Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        let log = open();
        let data = vec![7; SEG as usize / 8];
        (0..10).for_each(|i| _ = log.put(PUT, 1, i, &data).unwrap());
        log.close();
        drop(log);
        let seg = dir.join("00000.seg");
        let end = || rd32(&std::fs::read(&seg).unwrap()[44..]);
        let right = end();
        assert!(right as u64 > SEG / 8 * 7);
        // both as it was left by the crash, and after a start that has cut it but not said so
        for cut in [false, true] {
            let f = File::options().read(true).write(true).open(&seg).unwrap();
            f.write_all_at(&[0; 4], 44).unwrap();
            f.set_len(if cut { sys::fit(right as u64) } else { SEG }).unwrap();
            drop(f);
            drop(open());
            assert_eq!(end(), right);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// A name is free at once, and what whoever still has the file open reads there stays.
    #[test]
    fn removed_files_leave_their_name() {
        let dir = std::env::temp_dir().join(format!("kalkidb-removed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (one, two) = (dir.join("one"), dir.join("two"));
        std::fs::write(&one, "old").unwrap();
        std::fs::hard_link(&one, &two).unwrap();
        let open = File::open(&two).unwrap();
        sys::remove(&one).unwrap();
        assert!(!one.exists());
        private(&one).unwrap().write_all(b"new").unwrap();
        assert_eq!(std::fs::read(&two).unwrap(), b"old");
        drop(open);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// On a slow disk zeros go behind the records. They must cover none, and leave a full segment as long as its records are.
    #[test]
    fn zeros_stay_behind_the_records() {
        let dir = std::env::temp_dir().join(format!("kalkidb-zeros-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        if sys::DIRECT || !sys::IN_PLACE || log.uncounted.is_some() {
            return std::fs::remove_dir_all(&dir).unwrap(); // no records are written to the file, or it is btrfs or APFS, where this is of no use
        }
        for i in 0..200 {
            log.took.store(SPINS, Relaxed);
            log.put(PUT, 1, i, &[7; 700]).unwrap();
            log.sync();
        }
        let filled = |log: &Log| log.tail.lock().unwrap().filled;
        assert!(filled(&log) > 200 * 700);
        // the segment fills up between the choice of a place and the writing
        log.put(PUT, 1, 200, &[7; 700]).unwrap();
        log.push();
        let (file, slot, end, room) = { let t = log.tail.lock().unwrap(); (t.file.clone(), t.slot, t.pos, t.alloc) };
        let one = log.push_lock.lock().unwrap();
        log.turn().unwrap();
        log.fill(&file, end.next_multiple_of(4096), room);
        assert_eq!((std::fs::metadata(log.path(slot)).unwrap().len(), filled(&log)), (end, 0));
        drop(one);
        log.put(PUT, 1, 201, &[7; 700]).unwrap();
        log.close();
        drop(log);
        let mut found = vec![];
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, r| found.push((r.rid, r.data == [7; 700])), |_| {}).unwrap();
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, (0..202).map(|i| (i, true)).collect::<Vec<_>>());
    }
    /// Only what is missing from memory of the log itself counts, not that the process had to wait for something.
    #[test]
    fn missing_data_is_noticed() {
        let dir = std::env::temp_dir().join(format!("kalkidb-lacks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        assert_eq!(log.lacks_some(1), Some(false));
        let first = log.put(PUT, 1, 1, &[7; 1000]).unwrap().off;
        (2..2000).for_each(|i| _ = log.put(PUT, 1, i, &[7; 1000]).unwrap());
        log.sync();
        assert_eq!(log.lacks_some(1), Some(false));
        let slot = (first / SEG) as usize;
        log.forget(slot, &File::open(log.path(slot)).unwrap(), 0, CHUNK);
        // (some file systems keep it all in memory)
        let there = in_memory(log.addr(first) as usize, 1);
        assert_eq!(log.lacks_some(1), Some(!there));
        let still = log.reading.write().unwrap();
        assert_eq!(log.lacks_some(1), None);
        drop(still);
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// Parts of several logs may be asked for in one go, those below the newest log's mapping too.
    #[test]
    fn parts_of_another_log_can_be_asked_for() {
        let dir = std::env::temp_dir().join(format!("kalkidb-ask-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        ask(&mut vec![(4096, 4096), (8192, 4096)]);
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// Compressed segments show the same records: at once, after a start, to who reads while blocks come and go, and after a cut.
    #[test]
    fn compressed_segments_read_the_same() {
        if !sys::COMPRESSES {
            return; // the server refuses to compress there
        }
        let dir = std::env::temp_dir().join(format!("kalkidb-packed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut n = 0;
        let open = |cut, n: &mut usize| Log::open(dir.to_str().unwrap(), cut, &mut [], |_, _, _| *n += 1, |_| {}).unwrap();
        let log = open(None, &mut n);
        log.replicate();
        log.tail.lock().unwrap().writing = Some(1);
        let doc = |i: u32| {
            use crate::types::bson::Write;
            let mut d = vec![];
            let all = d.begin();
            d.i32("_id", i as i32);
            d.str("text", &format!("number {i} ").repeat(i as usize % 50 * 20));
            d.end(all);
            d
        };
        let mut all: Vec<Place> = vec![];
        while all.last().is_none_or(|p| p.off < 2 * SEG) {
            let i = all.len() as u32;
            let mut g = log.group(1 << 20, 1).unwrap();
            all.push(g.put(PUT, 1, i, &doc(i), 0, 0, &[], true));
        }
        log.sync();
        let same = |log: &Log, i: usize| {
            let r = log.rec(all[i].off);
            assert!(r.rid == i as u32 && r.data == doc(i as u32) && r.stamp().unwrap().ts == all[i].ts, "record {i}");
        };
        let before = log.rec(all[7].off); // someone reads it all along
        for slot in 0..2 {
            assert!(log.shrink(slot, slot as u64 + 1, false).unwrap() && log.packs.is_packed(slot));
        }
        let [was, now] = log.packed();
        assert!(was > 2 * SEG - (2 << 20) && now < was / 4, "{was} became {now}");
        std::thread::scope(|s| {
            for t in 0..4 {
                let (log, same, all) = (&log, &same, &all);
                s.spawn(move || (0..20_000).for_each(|i| same(log, (i * 7919 + t * 31) % all.len())));
            }
            s.spawn(|| (0..300).for_each(|i| _ = log.packs.forget(i % 2, i as u64 % 64 * (1 << 20), 4 << 20)));
            s.spawn(|| (0..100_000).for_each(|_| assert!(std::hint::black_box(before.data) == doc(7))));
        });
        assert!((0..2).all(|s| log.damage(s).is_none()));
        // who wants more at once than there is room for gets the first of it, and at least one part
        let part = |i: usize| (log.addr(((i * 7) % 2000) as u64 * packed::BLOCK + 4096) as usize, 100);
        let mut want: Vec<(usize, usize)> = (0..400).map(part).collect();
        log.packs.fit(&mut want, 10);
        assert_eq!(want, (0..10).map(part).collect::<Vec<_>>());
        want.insert(0, (log.addr(0) as usize, 1 << 20));
        log.packs.fit(&mut want, 10);
        assert_eq!(want.len(), 1);
        drop(log);
        let mut n = 0;
        let log = open(None, &mut n);
        assert!(n == all.len() && log.packs.is_packed(0) && log.packs.is_packed(1));
        (0..all.len()).step_by(97).for_each(|i| same(&log, i));
        drop(log);
        // a rollback into the middle of the first one, which becomes a plain file again
        let at = all.iter().position(|p| p.off > SEG / 2).unwrap();
        let mut n = 0;
        let log = open(Some(all[at].ts), &mut n);
        assert!(n == at + 1 && !log.packs.is_packed(0) && log.segs[1].seq.load(Relaxed) == 0);
        (0..=at).step_by(97).for_each(|i| same(&log, i));
        drop(log);
        let mut n = 0;
        drop(open(None, &mut n));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(n, at + 1);
    }
    /// A group that a cut removes takes its entries with it.
    #[test]
    fn cut_entries_are_not_counted() {
        let dir = std::env::temp_dir().join(format!("kalkidb-cut-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |cut| Log::open(dir.to_str().unwrap(), cut, &mut [], |_, _, _| {}, |_| {}).unwrap();
        let log = open(None);
        log.replicate();
        log.tail.lock().unwrap().writing = Some(1);
        let doc = [5, 0, 0, 0, 0];
        let write = |log: &Log, n: u32| {
            let mut g = log.group(1000, n).unwrap();
            (0..n).map(|i| g.put(PUT, 1, i + 1, &doc, i, 0, &[], i + 1 == n).ts).last().unwrap()
        };
        (0..3).for_each(|_| _ = write(&log, 1));
        let last = write(&log, 3);
        assert_eq!(log.entries(), 6);
        log.sync();
        drop(log);
        // in the middle of the group: all of it goes
        let log = open(Some(last - 1));
        assert_eq!(log.entries(), 3);
        // and one that a crash has cut short, which is found without being told of
        log.replicate();
        log.tail.lock().unwrap().writing = Some(1);
        write(&log, 3);
        log.sync();
        let (slot, used) = (log.active_slot(), log.segs[log.active_slot()].used.load(Relaxed) as u64);
        let path = log.path(slot);
        drop(log);
        std::fs::File::options().write(true).open(path).unwrap().set_len(used - 8).unwrap();
        assert_eq!(open(None).entries(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Much at once gets room for a whole segment, and what is left goes back when it is over.
    #[test]
    #[cfg(not(feature = "tiny-segments"))]
    fn a_rush_gives_its_room_back() {
        if sys::DIRECT {
            return;
        }
        let dir = std::env::temp_dir().join(format!("kalkidb-rush-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |n: &std::cell::Cell<usize>| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
        let mut data = vec![7; 100_001];
        data[..4].copy_from_slice(&100_001u32.to_le_bytes());
        let log = open(&Default::default());
        let write = |n| (0..n).for_each(|_| _ = log.put(NOTE, 0, 0, &data).unwrap());
        write(100);
        log.push();
        let size = || std::fs::metadata(log.path(log.active_slot())).unwrap().len();
        assert_eq!(size(), SEG);
        log.tidy();
        assert_eq!(size(), SEG); // it may go on
        log.tidy();
        assert!((10_000_000..20_000_000).contains(&size()), "{}", size());
        write(1000); // into the next segment
        log.sync();
        drop(log);
        let n = std::cell::Cell::new(0);
        drop(open(&n));
        assert_eq!(n.get(), 1100);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What a write that was cut short leaves behind may look like the heads of long records. No checksum is worked out for those.
    #[test]
    #[cfg(not(feature = "tiny-segments"))]
    fn half_a_document_is_passed_over_quickly() {
        let dir = std::env::temp_dir().join(format!("kalkidb-torn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |n: &std::cell::Cell<usize>| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
        let log = open(&Default::default());
        (0..3).for_each(|_| _ = log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap());
        log.sync();
        let (slot, used) = (log.active_slot(), log.segs[log.active_slot()].used.load(Relaxed) as u64);
        let path = log.path(slot);
        drop(log);
        let f = std::fs::File::options().write(true).open(path).unwrap();
        f.set_len(SEG).unwrap();
        let heads: Vec<u8> = (0..500_000).flat_map(|i| (PUT << 28 | 30_000_000 + i).to_le_bytes()).collect();
        f.write_all_at(&heads, used).unwrap();
        drop(f);
        let (n, t) = (std::cell::Cell::new(0), Instant::now());
        drop(open(&n));
        assert_eq!(n.get(), 3);
        assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A catalog change flushes the log itself. Those who wait for that flush must hear of it all the same.
    #[test]
    fn flushes_by_others_are_told() {
        let dir = std::env::temp_dir().join(format!("kalkidb-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        let (tell, told) = mpsc::channel();
        std::thread::scope(|s| {
            s.spawn(|| log.sync_loop(|| tell.send(log.synced()).unwrap()));
            for _ in 0..20 {
                log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
                let upto = log.written();
                log.sync();
                let heard = (0..20).any(|_| told.recv_timeout(Duration::from_millis(100)).is_ok_and(|n| n >= upto));
                if !heard {
                    log.close();
                }
                assert!(heard, "nobody was told of a flush");
            }
            log.close();
        });
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Members read the newest records from memory that has not reached the file yet, and check each one.
    #[test]
    fn records_can_be_checked_at_once() {
        let dir = std::env::temp_dir().join(format!("kalkidb-fresh-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        for _ in 0..2 {
            let first = log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap().off;
            assert!(log.intact(first));
            let left = SEG - log.tail.lock().unwrap().pos;
            let mut fill = vec![0; left as usize - RHDR];
            fill[..4].copy_from_slice(&(left as u32 - RHDR as u32).to_le_bytes());
            assert!(log.put(NOTE, 0, 0, &fill).is_ok_and(|p| log.intact(p.off)));
        }
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// The last segment may be full to its last byte. The next record then begins a new one.
    #[test]
    fn opens_when_the_last_segment_is_full() {
        let dir = std::env::temp_dir().join(format!("kalkidb-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = || {
            let n = std::cell::Cell::new(0);
            let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
            (log, n.get())
        };
        let (log, _) = open();
        log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
        let left = SEG - log.tail.lock().unwrap().pos;
        let mut fill = vec![0; left as usize - RHDR];
        fill[..4].copy_from_slice(&(left as u32 - RHDR as u32).to_le_bytes());
        log.put(NOTE, 0, 0, &fill).unwrap();
        assert_eq!(log.tail.lock().unwrap().pos, SEG);
        log.sync();
        drop(log);
        let (log, before) = open();
        log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
        log.sync();
        drop(log);
        let (log, after) = open();
        assert_eq!((before, after), (2, 3));
        // who reads on finds the second segment from the first, and nothing at the end
        let walk = |mut at| {
            let mut n = 0;
            assert!(log.walk(&mut at, &mut |_, _| (n += 1, true).1));
            (n, at)
        };
        assert_eq!((walk(log.first_of(1)), walk(log.here())), ((3, log.here()), (0, log.here())));
        drop(log);
        // the same for a log that is only looked at, as a restore does
        let log = Log::look(dir.to_str().unwrap()).unwrap();
        let mut n = 0;
        assert!(log.walk(&mut log.first_of(1), &mut |_, _| (n += 1, true).1));
        assert_eq!(n, 3);
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Data from a newer program is refused, whatever else is new about it, and stays as it is.
    #[test]
    fn refuses_only_what_is_newer() {
        let dir = std::env::temp_dir().join(format!("kalkidb-format-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |n: &mut usize| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| *n += 1, |_| {}).unwrap();
        let log = open(&mut 0);
        log.put(NOTE, 0, 0, &[5, 0, 0, 0, 0]).unwrap();
        log.sync();
        drop(log);
        let seg = dir.join("00000.seg");
        let new = std::fs::read(&seg).unwrap();
        assert_eq!(new[25..32], [FORMAT, 0, 0, 0, 0, 1, 0]); // the list was there before it
        let with = |b: [u8; 7]| {
            let mut s = new.clone();
            s[25..32].copy_from_slice(&b);
            let sum = hash_bytes(1, &s[8..32]);
            s[32..40].copy_from_slice(&sum.to_le_bytes());
            std::fs::write(&seg, &s).unwrap();
            s
        };
        // with a word to those who care
        with([FORMAT, 0, 0, 0, 0, 7, 7]);
        readable(&dir).unwrap();
        let mut n = 0;
        drop(open(&mut n));
        assert_eq!(n, 1);
        // a catalog this program can't read must not be what it complains of, nor may it tidy up first
        std::fs::write(dir.join("catalog"), b"of a new kind").unwrap();
        std::fs::write(dir.join("00001.seg"), b"").unwrap();
        let first = FEATURES.trailing_ones() / 8;
        let mut unknown = [FORMAT, 0, 0, 0, 0, 0, 0];
        unknown[1 + first as usize] = 1 << (FEATURES.trailing_ones() % 8);
        for (b, says) in [([FORMAT + 1, 0, 0, 0, 0, 0, 0], &format!("file format {}", FORMAT + 1)[..]), (unknown, "features")] {
            let s = with(b);
            let e = crate::storage::store::Db::open(dir.to_str().unwrap(), false, None).err().expect("it opened newer data").to_string();
            assert!(e.contains("newer version") && e.contains(says), "{e}");
            assert!(std::fs::read(&seg).unwrap() == s && dir.join("00001.seg").exists(), "it changed newer data");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Segments of formats 0 and 1 are read as they are, and what is written next goes to a new one.
    #[test]
    fn goes_on_after_older_formats() {
        let dir = std::env::temp_dir().join(format!("kalkidb-older-{}", std::process::id()));
        for format in [0, 1] {
            std::fs::create_dir_all(&dir).unwrap();
            let open = |n: &mut usize| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| *n += 1, |_| {}).unwrap();
            let log = open(&mut 0);
            log.replicate();
            log.allow(Some(1));
            log.put_op(PUT, 7, 1, &[8, 0, 0, 0, 10, b'a', 0, 0], b'i' as u32, &[1, 2, 3]).unwrap();
            log.keep(PUT, 7, 2, &[5, 0, 0, 0, 0]).unwrap();
            log.sync();
            let end = log.here().1 as usize; // the file has space beyond it
            drop(log);
            // as an older program would have written it
            let seg = dir.join("00000.seg");
            let mut s = std::fs::read(&seg).unwrap();
            s[..8].copy_from_slice(MAGIC_1);
            s[25] = format;
            let sum = hash_bytes(1, &s[8..32]);
            s[32..40].copy_from_slice(&sum.to_le_bytes());
            let mut at = SHDR as usize;
            s.truncate(end);
            while at < s.len() {
                let (a, coll, rid) = (rd32(&s[at..]), rd32(&s[at + 4..]), rd32(&s[at + 8..]));
                let n = (a & 0xFFF_FFFF) as usize;
                let all = &s[at + RHDR..at + RHDR + n];
                let sum = if a >> 28 & OP != 0 {
                    let (data, tail) = all.split_at(rd32(all) as usize);
                    let (extras, stamp) = tail.split_at(tail.len() - STAMP);
                    checksum(fold_1, a, coll, rid, data) ^ sum_extras(fold_1, extras) ^ sum_stamp(fold_1, stamp.try_into().unwrap())
                } else {
                    checksum(fold_1, a, coll, rid, all)
                };
                s[at + 12..at + 16].copy_from_slice(&sum.to_le_bytes());
                at += rec_size(n) as usize;
            }
            std::fs::write(&seg, &s).unwrap();
            for kept in [2, 3, 4] {
                readable(&dir).unwrap();
                let mut n = 0;
                let log = open(&mut n);
                assert_eq!(n, kept, "format {format}");
                log.keep(PUT, 7, 3, &[5, 0, 0, 0, 0]).unwrap();
                log.sync();
                assert_eq!(log.tail.lock().unwrap().seq, 2, "one new segment is enough");
            }
            let mut now = std::fs::read(&seg).unwrap();
            if sys::DIRECT {
                assert!(now.len() as u64 == sys::fit(s.len() as u64) && now.drain(s.len()..).all(|b| b == 0)); // whole pages, which end in zeros
                assert_eq!(now.splice(44..48, [0; 4]).collect::<Vec<_>>(), (s.len() as u32).to_le_bytes()); // so it says where it ends
            }
            assert!(now == s, "it changed the older segment");
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// No change of one byte goes unnoticed, wherever in a record it is. Up to format 1 some did.
    #[test]
    fn checksums_cover_everything() {
        let missed = |fold: Fold| {
            let mut missed = 0;
            for n in 0..=40 {
                let mut b: Vec<u8> = (0..12 + n + 3 + STAMP).map(|i| (i * 37 + 11) as u8).collect();
                let sum = |b: &[u8]| {
                    let (data, rest) = b[12..].split_at(n);
                    checksum(fold, rd32(b), rd32(&b[4..]), rd32(&b[8..]), data) ^ sum_extras(fold, &rest[..3]) ^ sum_stamp(fold, rest[3..].try_into().unwrap())
                };
                let right = sum(&b);
                for i in 0..b.len() {
                    let was = b[i];
                    for x in 1..=255 {
                        b[i] = was ^ x;
                        missed += (sum(&b) == right) as usize;
                    }
                    b[i] = was;
                }
            }
            missed
        };
        assert_eq!(missed(fold), 0);
        assert!(missed(fold_1) > 0, "then there is no need for two");
    }

    /// A backup shares files with the log it was made of. Whichever of the two is rolled back, the other must not notice.
    #[test]
    fn a_rollback_leaves_backups_alone() {
        // in the middle of the first segment, and at its very end, where nothing has to be cut
        [3, 7].into_iter().for_each(rolled_back_beside_a_backup);
    }
    fn rolled_back_beside_a_backup(kept: usize) {
        let root = std::env::temp_dir().join(format!("kalkidb-shared-{}", std::process::id()));
        let (here, there) = (root.join("data"), root.join("backup"));
        [&here, &there].iter().for_each(|d| std::fs::create_dir_all(d).unwrap());
        let open = |dir: &Path, cut: Option<u64>| {
            let n = std::cell::Cell::new(0);
            let log = Log::open(dir.to_str().unwrap(), cut, &mut [], |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
            log.replicate();
            log.allow(Some(1));
            (log, n.get())
        };
        let files = |dir: &Path| {
            let mut v: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "seg")).collect();
            v.sort();
            v.iter().map(|p| hash_bytes(0, &std::fs::read(p).unwrap())).collect::<Vec<_>>()
        };
        let mut data = vec![0; SEG as usize / 8];
        let n = data.len() as u32;
        data[..4].copy_from_slice(&n.to_le_bytes());
        let (log, _) = open(&here, None);
        let times: Vec<u64> = (0..20).map(|_| log.put_op(NOTE, 0, 0, &data, b'n' as u32, &[]).unwrap().ts).collect();
        let (all, copied) = log.copy_to_dir(&there, log.reading.read().unwrap(), || Ok(())).unwrap();
        assert!(copied < SEG && all > 2 * SEG, "{copied} of {all} bytes were copied");
        log.close();
        drop(log);
        // the first segment has the record, and both directories have the segment
        for (one, other) in [(&here, &there), (&there, &here)] {
            let before = files(other);
            let (log, n) = open(one, Some(times[kept - 1]));
            assert_eq!(n, kept);
            (0..3).for_each(|_| _ = log.put_op(NOTE, 0, 0, &data, b'n' as u32, &[]).unwrap());
            log.close();
            drop(log);
            assert_eq!(open(one, None).1, kept + 3);
            assert!(files(other) == before, "a rollback in {} changed {}", one.display(), other.display());
            if other == &there {
                assert_eq!(open(other, None).1, 20);
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// A group of records that goes on in a second segment, of which only the beginning has reached the files.
    #[test]
    fn half_a_group_never_happened() {
        let dir = std::env::temp_dir().join(format!("kalkidb-half-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |kept: &mut usize| Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| *kept += 1, |_| {}).unwrap();
        let data = |n: usize| {
            let mut o = vec![];
            let d = o.begin();
            o.raw(crate::types::bson::BIN, b"b", &[&(n as u32).to_le_bytes()[..], &vec![0; n + 1]].concat());
            o.end(d);
            o
        };
        let log = open(&mut 0);
        log.replicate();
        log.allow(Some(1));
        log.put_op(NOTE, 0, 0, &data(10), b'n' as u32, &[]).unwrap();
        log.sync();
        let before = log.last();
        let (large, n) = (data(SEG as usize / 64), 66);
        let mut g = log.group(n as u64 * rec_size(large.len() + 100), 1).unwrap();
        for i in 0..n {
            g.put(NOTE, 0, 0, &large, 0, b'n' as u32, &[], i + 1 == n);
        }
        drop(g);
        assert_eq!(log.tail.lock().unwrap().seq, 2, "the group is to reach the second segment");
        log.push();
        let second = log.path(log.tail.lock().unwrap().slot);
        drop(log);
        File::options().write(true).open(second).unwrap().set_len(SHDR).unwrap();
        let mut kept = 0;
        let log = open(&mut kept);
        // Who copies from another member asks for what comes after this.
        assert_eq!((kept, log.last().ts), (1, before.ts), "it claims a group that it does not have");
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

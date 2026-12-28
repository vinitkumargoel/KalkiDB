//! Append-only storage in fixed-size segment files, written and read through one memory map.
//!
//! Segment: 64-byte header, then records. Record: u32 length | kind << 28, u32 collection, u32 record id, u32 checksum,
//! payload padded to 8 bytes. A record is found by its offset: slot * SEG + position in the slot's file. Slots are
//! reused; the sequence number in the header gives the order segments were written in.
//!
//! Header: 8 bytes magic, u64 sequence number, u64 end of the segment before, u8 starts inside a group, u8 format, u32 features,
//! 2 bytes to spare, u64 checksum of all that but the magic, u8 the segment before is on disk, 7 bytes unused, u64 optime and u32 term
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
//! Files are mapped read-only. The part being written is plain memory (the window) lying over its place in the map, so a
//! record can be read at its offset at once. push() writes the window to the file, many records per call, and lays the
//! file back over each full chunk. Writing through the map instead would cost a page fault per page and an interrupt to
//! every core whenever the kernel writes a page back.
use crate::bson::{hash_bytes, rd32, rd64};
use crate::err::{Res, err};
use crate::fail;
use crate::lock::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, MutexGuard, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

mod salvage;
mod shrink;
pub use salvage::{Bad, Found, Salvage};
pub use shrink::on_btrfs;

/// Small in crash tests, so that segments fill, get cleaned and are reused quickly.
pub const SEG: u64 = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 64 << 20 };

const SLOTS: usize = 8192; // 512 GB
const SHDR: u64 = 64;
const RHDR: usize = 16;
pub const RESTORE: &str = "Restore a backup, or save what can be read with --repairTo <new directory>";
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
const FEATURES: u32 = 0;
/// The window grows and shrinks by this much.
const CHUNK: u64 = SEG / 128;
/// Disk space new documents do not get, so that deleting and cleaning up still work on a full disk.
const SPARE: u64 = 2 * SEG;
/// A network thread waits so long at most for another one that hands writes to the files.
const STANDS: Duration = Duration::from_millis(20);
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
    /// How many entries of the oplog begin here.
    pub entries: AtomicU32,
    /// Which checksum the records have, when a repair had to find out by trying: 1 is fold_1(), 2 is fold(). Else 0, and the header says.
    sums: AtomicU8,
    /// A hash over the checksums of its records, in order. See Points.
    chain: AtomicU64,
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
/// For so many seconds after a document was not in memory, all are looked for before they are read.
const COLD: u32 = 30;
/// The pages last found in memory: their number, and in the lower half the second in which that was. To ask the kernel takes longer
/// than to read a document, and most are read again and again.
static FOUND: [AtomicU64; 1 << 15] = [const { AtomicU64::new(0) }; 1 << 15];
/// What is read from the disk in one go where documents next to each other are needed.
const PIECE: u64 = 1 << 20;
/// So many of these a scan asks for ahead of its place.
const AHEAD: u64 = 8;
/// The disk is behind when a flush takes longer than this.
const BEHIND: u64 = 250;
/// How often this process had to wait for the disk where nobody had looked first.
fn waited() -> i64 {
    // SAFETY: fills in a plain structure.
    unsafe {
        let mut r: libc::rusage = std::mem::zeroed();
        libc::getrusage(libc::RUSAGE_SELF, &mut r);
        r.ru_majflt as i64
    }
}
/// Milliseconds since the first call, and one more.
fn millis() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}
/// How many microseconds the disk takes lately to come up with a document. 0: not known yet.
static PACE: AtomicU32 = AtomicU32::new(0);
/// A disk that takes longer than this has to move an arm.
const SLOW: u32 = 2000;
/// What is read then around a document while memory has yet to fill: that takes hardly longer, and what is used together often lies together.
const AROUND: u64 = 128 << 10;
/// Notes how long the disk took for one document.
pub fn paced(took: Duration) {
    let (us, was) = (took.as_micros().clamp(1, 1 << 20) as u32, PACE.load(Relaxed));
    PACE.store(if was == 0 { us } else { (was * 7 + us).div_ceil(8) }, Relaxed);
}
thread_local! {
    static MISSED: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}
/// Notes the part that a command on a network thread lacks, if it is only one and the disk so fast that another thread is not worth it.
pub fn miss(want: &Want) {
    if let [one] = want[..] && (1..SLOW).contains(&PACE.load(Relaxed)) && can_wait() {
        MISSED.set(Some(one));
    }
}
/// The part noted last. Only once.
pub fn missed() -> Option<(usize, usize)> {
    MISSED.take()
}
/// Has the disk begin with these parts. Hold no lock that says they stay: what is gone meanwhile is passed over.
pub fn ask(want: &mut Want) {
    want.sort_unstable();
    want.dedup_by(|b, a| {
        // a short gap takes less time than another request; no part goes on in the next segment
        let near = b.0 <= a.0 + a.1 + (64 << 10) && (b.0 - MAPPED.load(Relaxed)) / SEG as usize == (a.0 - MAPPED.load(Relaxed)) / SEG as usize;
        if near {
            a.1 = a.1.max(b.0 + b.1 - a.0);
        }
        near
    });
    want.iter().for_each(|&(at, n)| soon(at, n));
}
/// Asks the kernel to begin reading this part of the map.
fn soon(at: usize, n: usize) {
    // In small steps: of a longer part it reads only the beginning, as much as the disk takes in one request or its read_ahead_kb.
    const STEP: usize = 512 << 10;
    // SAFETY: advice only.
    (0..n).step_by(STEP).for_each(|i| _ = unsafe { libc::madvise((at + i) as *mut _, STEP.min(n - i), libc::MADV_WILLNEED) });
}
/// Reads these parts from the disk, all at once, and waits for them. With no lock held: that is the point of it.
pub fn fetch(want: &mut Want) {
    let (from, one) = (Instant::now(), want.len() == 1 && want[0].1 as u64 <= AROUND);
    ask(want);
    for (at, n) in want.drain(..) {
        if can_wait() {
            // SAFETY: changes nothing that can be seen, and ends where nothing is mapped or the file does.
            unsafe { libc::madvise(at as *mut _, n, libc::MADV_POPULATE_READ) };
            if one {
                paced(from.elapsed());
            }
            continue;
        }
        // Its first page, that is: the end may lie behind that of the file. Whoever finds more missing comes again.
        let end = Instant::now() + Duration::from_millis(500);
        while !in_memory(at, 1) && Instant::now() < end {
            std::thread::sleep(Duration::from_micros(500));
        }
    }
}
/// Can the kernel wait for what is read from the disk? Linux before 5.14 can't.
fn can_wait() -> bool {
    static CAN: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: with no length it only says whether it knows this advice.
    *CAN.get_or_init(|| unsafe { libc::madvise(std::ptr::null_mut(), 0, libc::MADV_POPULATE_READ) } == 0)
}
/// Are these bytes of the map in memory? Also true when there is no telling.
pub fn in_memory(at: usize, n: usize) -> bool {
    const PAGE: usize = 4096;
    let (mut a, end) = (at & !(PAGE - 1), at + n);
    let mut v = [0u8; 256];
    while a < end {
        let n = (end - a).div_ceil(PAGE).min(v.len());
        #[cfg(test)]
        tests::LOOKED.set(tests::LOOKED.get() + n);
        // SAFETY: v has a byte for each page.
        if unsafe { libc::mincore(a as *mut _, n * PAGE, v.as_mut_ptr().cast()) } != 0 {
            return true;
        }
        if v[..n].iter().any(|p| p & 1 == 0) {
            return false;
        }
        a += n * PAGE;
    }
    true
}
/// The megabytes of the log that a scan has had read ahead. After updates, documents next to each other lie far apart, and
/// asking again at every jump would cost more than reading them.
#[derive(Default)]
pub struct Asked {
    pieces: Vec<u64>,
    /// How far it has asked ahead of a scan that goes from one to the next.
    front: u64,
    /// Some of that was not in memory.
    behind: bool,
    /// The megabyte whose documents are looked at one by one so far, the one before it, and what these looks took.
    at: u64,
    before: u64,
    spent: u64,
}
impl Asked {
    /// The kernel takes about 70 times as long to look at a whole megabyte as at one document. When looks at single ones have
    /// taken part of that, there are enough of them in it.
    const FEW: u64 = 128;
    fn has(&self, piece: u64) -> bool {
        self.pieces.get((piece / 64) as usize).is_some_and(|w| w >> (piece % 64) & 1 != 0)
    }
    /// Asks for the megabyte with this place, once.
    #[inline]
    pub fn ask(&mut self, log: &Log, off: u64) {
        if !self.has(off / PIECE) {
            self.new(log, off);
        }
    }
    fn mark(&mut self, piece: u64) {
        let word = (piece / 64) as usize;
        if word >= self.pieces.len() {
            self.pieces.resize(word + 1, 0);
        }
        self.pieces[word] |= 1 << (piece % 64);
    }
    fn new(&mut self, log: &Log, off: u64) {
        let piece = off / PIECE;
        self.mark(piece);
        let all = |piece: u64| in_memory(log.addr(piece * PIECE) as usize, PIECE as usize);
        if !all(piece) {
            log.prefetch(piece * PIECE, PIECE as usize);
        }
        // Whoever goes from one to the next will need those after it, too. Several in one go, as others may need the disk in between,
        // and it has to come back each time.
        if piece == 0 || !self.has(piece - 1) && self.at != piece - 1 && self.before != piece - 1 {
            return;
        }
        if self.front < piece + AHEAD / 2 && piece % (SEG / PIECE) + AHEAD / 2 < SEG / PIECE || self.front > piece + AHEAD {
            let from = self.front.clamp(piece, piece + AHEAD);
            self.front = (from + AHEAD).min((piece / (SEG / PIECE) + 1) * (SEG / PIECE));
            let gap = (from..self.front).find(|p| !all(*p));
            self.behind = gap.is_some();
            if let Some(from) = gap {
                log.prefetch(from * PIECE, ((self.front - from) * PIECE) as usize);
            }
        }
        if log.wide.load(Relaxed) {
            // What has been read makes room first, not what others read again and again. And the kernel reads ahead only as far as
            // room is found at once.
            // SAFETY: advice only.
            unsafe { libc::madvise(log.addr((piece - 1) * PIECE).cast(), PIECE as usize, libc::MADV_COLD) };
        }
    }
    /// The same for a scan that can let go of its lock. True: the disk has yet to read it, and `want` says what to wait for.
    /// Of a collection written little by little beside others, few documents lie in each megabyte, so as long as they are there it is
    /// not looked at as a whole.
    #[inline]
    pub fn lacks(&mut self, log: &Log, off: u64, want: &mut Want) -> bool {
        !self.has(off / PIECE) && self.look(log, off, want)
    }
    fn look(&mut self, log: &Log, off: u64, want: &mut Want) -> bool {
        let (piece, there) = (off / PIECE, log.look_for(off));
        if there && !self.behind {
            if !log.is_cold() {
                self.mark(piece);
                return false;
            }
            if self.at != piece {
                (self.before, self.at, self.spent) = (self.at, piece, 0);
            }
            self.spent += 4 + log.rec(off).size / 4096;
            if self.spent < Asked::FEW {
                return false;
            }
        }
        self.new(log, off);
        if !there {
            want.push((log.addr(off / PIECE * PIECE) as usize, PIECE as usize));
        }
        !there
    }
}

struct Tail {
    slot: usize,
    seq: u64,
    pos: u64,
    alloc: u64,
    file: Arc<File>,
    free: Vec<u32>,
    next_slot: usize,
    /// End of the window; from here on the map shows nothing. In front of it lies what push() has yet to write.
    window: u64,
    /// Where in the active segment the next push() starts.
    pushed: u64,
    /// Ends of sealed segments that push() has yet to write.
    left: Vec<Part>,
    /// Sealed segments not yet on disk, and the file that follows each.
    sealed: Vec<(Arc<File>, Arc<File>)>,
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
}

impl Tail {
    /// The stamp for the next record, or the first of n that will follow each other.
    fn next(&mut self, n: u32) -> Res<Stamp> {
        let Some(term) = self.writing else { return err(crate::err::NOT_PRIMARY, "not primary") };
        let now = crate::exec::now_ms();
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
}
impl New<'_> {
    fn head(&self) -> u32 {
        let n = self.data.len() + self.op.map_or(0, |(e, _)| e.len() + STAMP);
        n as u32 | (self.kind | if self.op.is_some() { OP } else { 0 }) << 28
    }
    /// The checksum of everything but the stamp, worked out before the log is locked.
    fn sum(&self) -> u32 {
        checksum(fold, self.head(), self.coll, self.rid, self.data) ^ self.op.map_or(0, |(e, _)| sum_extras(fold, e))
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
        let mut new = New { kind: kind | if last { 0 } else { PART }, coll, rid, data, op: Some((extras, Stamp { flags, ..self.first })) };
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
    /// How far the file "list" says the log had got: sequence number, position.
    listed: Mutex<(u64, u64)>,
    /// There is such a file.
    has_list: AtomicBool,
    /// Someone has deleted the files under the running server. What is in them can still be read, but nothing new would last.
    gone: AtomicBool,
    /// No other member of a replica set has the data.
    pub alone: AtomicBool,
    /// A file handle that is given up when a program has used up all of its own.
    spare: Mutex<Option<File>>,
    want: Mutex<u64>,
    wake: Condvar,
    pub stop: AtomicBool,
    pub fsyncs: AtomicU64,
    /// When the flush that is running began, by millis(). 0: none is.
    flushing: AtomicU64,
    /// Seconds for which documents may still be missing from memory.
    cold: AtomicU32,
    /// Counts them.
    second: AtomicU32,
    /// Records get trailers: this server belongs to a replica set, or is about to.
    repl: AtomicBool,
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
        // SAFETY: the mapping that open() made. What was read from it was borrowed from this log.
        unsafe { libc::munmap(self.base.cast(), SEG as usize * SLOTS) };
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
    fold(hash_bytes((a as u64) << 32 | rid as u64, data) ^ (coll as u64).wrapping_mul(K))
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
    let h = (chain ^ sum as u64).wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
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
/// Creates or empties a file only this user can read.
fn private(p: &Path) -> io::Result<File> {
    std::os::unix::fs::OpenOptionsExt::mode(File::options().read(true).write(true).create(true).truncate(true), 0o600).open(p)
}
/// The slot that a segment's file belongs to, by its name.
fn slot_of(path: &Path) -> Option<usize> {
    path.file_name()?.to_str()?.strip_suffix(".seg")?.parse().ok()
}
/// The segment files in a directory: slot, path.
fn segments(dir: &Path) -> io::Result<Vec<(usize, PathBuf)>> {
    let mut all = vec![];
    for e in std::fs::read_dir(dir)? {
        let path = e?.path();
        if let Some(slot) = slot_of(&path) {
            all.push((slot, path));
        }
    }
    Ok(all)
}
/// A segment's header, or zeros when the file is too short for one.
fn header(file: &File) -> io::Result<[u8; SHDR as usize]> {
    let mut h = [0; SHDR as usize];
    if file.metadata()?.len() >= SHDR {
        std::os::unix::fs::FileExt::read_exact_at(file, &mut h, 0)?;
    }
    Ok(h)
}
fn intact(h: &[u8]) -> bool {
    [MAGIC, MAGIC_1].iter().any(|m| h[..8] == m[..]) && hash_bytes(1, &h[8..32]) == rd64(&h[32..])
}
/// Refuses a directory with segments that only a newer program can read. Changes nothing, and must come before anything that does or
/// that reads another file there: those may be newer too. Damaged headers, and those the disk can't read, are left for open() to tell of. A file or directory that
/// isn't there is fine: another server may be at work in it, or none has been yet.
pub fn readable(dir: &Path) -> io::Result<()> {
    let there = |e: &io::Error| e.kind() != io::ErrorKind::NotFound;
    let all = match segments(dir) {
        Err(e) if !there(&e) => return Ok(()),
        r => r?,
    };
    for (_, path) in all {
        let h = match File::open(&path) {
            Err(e) if !there(&e) => continue,
            f => header(&f?),
        };
        let Some(h) = h.ok().filter(|h| intact(h)) else { continue };
        let (format, unknown) = (h[25], rd32(&h[26..]) & !FEATURES);
        let what = match () {
            _ if format > FORMAT => format!("it has file format {format}, and this version reads formats up to {FORMAT}"),
            _ if unknown != 0 => format!("it uses features of the file format that this version does not know (bits {unknown:#x})"),
            _ => continue,
        };
        return Err(io::Error::other(format!(
            "{} was written by a newer version of KalkiDB: {what}. The data is not damaged and nothing was changed. Open it with the newer version",
            path.display()
        )));
    }
    Ok(())
}
/// Copies the first `len` bytes of a file.
fn copy_start(from: &File, mut to: &File, len: u64) -> io::Result<()> {
    if io::copy(&mut from.take(len), &mut to)? == len { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
}
fn check(r: i32) -> io::Result<()> {
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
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
/// Puts on disk what the files hold, after a flush has failed. The kernel may take what it could not write for written: it shows it
/// to readers, but no later flush would try again, and what is confirmed after it would be lost together with it. So everything
/// behind the place up to which the log was certainly on disk is written once more.
pub fn settle(dir: &std::path::Path) -> io::Result<()> {
    use std::os::unix::fs::FileExt;
    let sure = read_list(dir)?.map_or(0, |l| l.0.0);
    let mut b = vec![0; 1 << 20];
    for e in std::fs::read_dir(dir)? {
        let path = e?.path();
        if path.extension().is_none_or(|x| x != "seg") {
            continue;
        }
        let file = File::options().read(true).write(true).open(&path)?;
        let len = file.metadata()?.len();
        let mut h = [0; 16];
        if len < SHDR || file.read_exact_at(&mut h, 0).is_ok() && [MAGIC, MAGIC_1].iter().any(|m| h[..8] == m[..]) && rd64(&h[8..]) < sure {
            continue;
        }
        let mut at = 0;
        while at < len {
            let part = &mut b[..(len - at).min(1 << 20) as usize];
            file.read_exact_at(part, at)?;
            if part.iter().any(|&x| x != 0) {
                file.write_all_at(part, at)?;
            }
            at += part.len() as u64;
        }
        file.sync_all()?;
    }
    File::open(dir)?.sync_all()
}

/// What a segment's header says.
struct Head {
    seq: u64,
    /// Where the segment before it ends, and whether that one was safely on disk.
    want: u64,
    safe: bool,
    /// It starts inside a group.
    inside: bool,
    /// The file "list" was there before it.
    listed: bool,
    /// The newest optime before it, in case all records that have one are cleaned away.
    start: Stamp,
}
impl Head {
    /// None: this is no header, or a damaged one.
    fn read(h: &[u8; SHDR as usize]) -> Option<Head> {
        if !intact(h) {
            return None;
        }
        let known = sum_before(h) == rd32(&h[60..]);
        let start = if known { Stamp { ts: rd64(&h[48..]), term: rd32(&h[56..]), ..NEVER } } else { NEVER };
        Some(Head { seq: rd64(&h[8..]), want: rd64(&h[16..]), safe: h[40] == 1, inside: h[24] == 1, listed: h[30] == 1, start })
    }
}
/// Puts the file "list" into a directory, in the place of the one there.
fn write_list_to(dir: &Path, end: (u64, u64), seqs: impl Iterator<Item = u64>) -> io::Result<()> {
    let mut b: Vec<u8> = [end.0, end.1].into_iter().chain(seqs).flat_map(u64::to_le_bytes).collect();
    b.extend(hash_bytes(2, &b).to_le_bytes());
    let new = dir.join("list.new");
    let mut f = private(&new)?;
    f.write_all(&b)?;
    f.sync_all()?;
    std::fs::rename(&new, dir.join("list"))?;
    File::open(dir)?.sync_all()
}
/// Where the newest log's files are mapped, for place_of().
static MAPPED: AtomicUsize = AtomicUsize::new(0);
/// The slot and the position in its file that an address belongs to. Fit for a signal handler: it takes no lock and no memory.
pub fn place_of(addr: usize) -> Option<(usize, usize)> {
    let at = addr.checked_sub(Some(MAPPED.load(Relaxed)).filter(|&b| b != 0)?)?;
    (at < SEG as usize * SLOTS).then_some((at / SEG as usize, at % SEG as usize))
}

impl Log {
    /// A log without any files yet. Reserves address space only.
    fn blank(dir: PathBuf) -> io::Result<Log> {
        // SAFETY: reserves address space only.
        let base = unsafe { libc::mmap(std::ptr::null_mut(), SEG as usize * SLOTS, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0) };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        MAPPED.store(base as usize, Relaxed);
        let segs = (0..SLOTS).map(|_| SegInfo::default()).collect();
        Ok(Log {
            roomy: crate::work::machine() / 2,
            wide: AtomicBool::new(false),
            uncounted: on_btrfs(&dir).then(AtomicU64::default),
            shrunk: AtomicU64::new(0),
            around: AtomicI64::new(crate::work::machine() as i64 / 2),
            dir,
            base: base.cast(),
            tail: Apart(Mutex::new(Tail { slot: 0, seq: 0, pos: SEG, alloc: 0, file: Arc::new(File::open("/dev/null")?), free: vec![], next_slot: 0, window: SEG, pushed: SEG, left: vec![], sealed: vec![], dir_dirty: false, last: NEVER, since: 0, clock: 0, writing: None, pushed_ts: 0, group: false, unmarked: 0, old: false })),
            segs,
            newest: AtomicU64::new(0),
            written: Apart(AtomicU64::new(0)),
            pushed: Apart(AtomicU64::new(0)),
            push_lock: Mutex::new(()),
            standing: AtomicBool::new(false),
            synced: AtomicU64::new(0),
            sync_lock: Mutex::new(()),
            listed: Mutex::new((0, 0)),
            has_list: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            alone: AtomicBool::new(true),
            spare: Mutex::new(File::open("/dev/null").ok()),
            want: Mutex::new(0),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            fsyncs: AtomicU64::new(0),
            flushing: AtomicU64::new(0),
            cold: AtomicU32::new(0),
            second: AtomicU32::new(1),
            repl: AtomicBool::new(false),
            ts: AtomicU64::new(0),
            safe_ts: AtomicU64::new(0),
            snaps: Mutex::default(),
            oldest: AtomicU64::new(u64::MAX),
            marks: Mutex::default(),
            emptied: Mutex::default(),
            reading: RwLock::new(()),
        })
    }
    /// Opens the directory and hands every intact record, oldest first, to `replay`. With `cut`, everything from the first
    /// record newer than that optime on is taken out of the log and given to `gone` instead. `points` are left empty where the log
    /// doesn't agree with them.
    pub fn open(dir: &str, cut: Option<u64>, points: &mut [Points], replay: impl FnMut(&Log, u64, &Rec), gone: impl FnMut(&Rec)) -> io::Result<Log> {
        Log::read(dir, false, cut, points, replay, gone)
    }
    /// Opens the directory for reading, and changes nothing in it. A group cut short at the end is still there, but not counted
    /// in last(). Nothing may be written to this log.
    pub fn look(dir: &str) -> io::Result<Log> {
        readable(Path::new(dir))?;
        Log::read(dir, true, None, &mut [], |_, _, _| {}, |_| {})
    }
    fn read(dir: &str, only: bool, cut: Option<u64>, points: &mut [Points], mut replay: impl FnMut(&Log, u64, &Rec), mut gone: impl FnMut(&Rec)) -> io::Result<Log> {
        let dir = PathBuf::from(dir);
        let mut found = BTreeMap::new();
        let mut taken = vec![false; SLOTS];
        for (slot, path) in segments(&dir)? {
            let file = File::options().read(true).write(!only).open(&path)?;
            let len = file.metadata()?.len();
            let h = if slot < SLOTS { header(&file)? } else { [0; SHDR as usize] };
            let Some(head) = Head::read(&h) else {
                if len > SHDR && h.iter().any(|&b| b != 0) {
                    return Err(io::Error::other(format!("{} is not a KalkiDB segment, or its beginning is damaged. {RESTORE}", path.display())));
                }
                if !only {
                    std::fs::remove_file(&path)?; // created just before a crash, never used
                }
                continue;
            };
            taken[slot] = true;
            found.insert(head.seq, (slot, file, len, head));
        }
        let mut log = Log::blank(dir)?;
        #[cfg(feature = "embed")]
        fail::watch(log.base, SEG as usize * SLOTS);
        let list = read_list(&log.dir)?;
        if list.is_none() && found.values().any(|f| f.3.listed) {
            return Err(io::Error::other(format!("the file \"list\" is missing, which says what data files there have to be: some of those may be missing too. {RESTORE}")));
        }
        log.has_list.store(list.is_some(), Relaxed);
        let (end, listed) = list.unwrap_or_default();
        *log.listed.get_mut().unwrap() = end;
        if let Some(seq) = listed.iter().find(|&s| !found.contains_key(s)) {
            return Err(io::Error::other(format!("a data file, segment number {seq}, is missing or cut short. {RESTORE}")));
        }
        let reached = |seq: u64, pos: u64| {
            if (seq, pos) >= end {
                return Ok(());
            }
            Err(io::Error::other(format!(
                "the data ends at byte {pos} of segment number {seq}, but byte {} of number {} had been written: a data file is cut short or damaged. {RESTORE}",
                end.1, end.0
            )))
        };
        let seqs: Vec<u64> = found.keys().copied().collect();
        let mut surplus = found.values().map(|f| f.2 as i64).sum::<i64>() - log.roomy as i64;
        // The last segment read so far, and the records of a group whose end has not been met.
        let mut last = None;
        let mut before: Vec<(usize, u64)> = vec![];
        let mut group: Vec<u64> = vec![];
        let mut seen = 0;
        let (mut unmarked, mut marks, mut newest) = (0, vec![], NEVER);
        let mut cut_at = None;
        // the points to look at, by segment, and which of them were right
        let mut asked: BTreeMap<u64, BTreeSet<(u32, u64)>> = BTreeMap::new();
        points.iter().flat_map(|p| p.from.iter().chain([&p.end])).for_each(|p| _ = asked.entry(p.seq).or_default().insert((p.pos, p.chain)));
        let mut met: HashSet<(u64, u32, u64)> = HashSet::new();
        for (i, seq) in seqs.iter().enumerate() {
            let Some((slot, mut file, len, head)) = found.remove(seq) else { break };
            log.map(slot, &file, 0, SEG)?;
            // read from one end to the other now, and the first to go when memory is full
            log.advise(slot, libc::MADV_SEQUENTIAL);
            log.segs[slot].seq.store(*seq, Relaxed);
            if !head.inside {
                // of a group that goes on in here the end may be missing, and then it never happened
                if head.start.ts > newest.ts {
                    newest = head.start;
                }
                // its end was in a segment that has been emptied and deleted
                group.drain(..).for_each(|off| replay(&log, off, &log.rec(off)));
            }
            let mut pos = SHDR;
            let mut chain = 0;
            let mut ask = asked.remove(seq).unwrap_or_default().into_iter().peekable();
            let mut asked = 0;
            loop {
                // well ahead, so that a disk that has to seek reads one long piece after the other
                if pos + 4 * PIECE > asked && asked < len {
                    log.prefetch(slot as u64 * SEG + asked, (4 * PIECE).min(len - asked) as usize);
                    asked += 4 * PIECE;
                    // What will not stay in memory anyway makes room itself. Else the kernel looks for some with every page, and reads
                    // less and less ahead.
                    if surplus > 0 && asked >= 12 * PIECE {
                        surplus -= 4 * PIECE as i64;
                        log.forget(slot, &file, asked - 12 * PIECE, 4 * PIECE);
                    }
                }
                let Some(r) = log.valid(slot, pos, len) else { break };
                let off = slot as u64 * SEG + pos;
                if let Some(s) = r.stamp() {
                    if cut.is_some_and(|c| s.ts > c) {
                        cut_at = Some(group.first().copied().unwrap_or(off));
                        break;
                    }
                    if s.ts != seen {
                        seen = s.ts;
                        log.segs[slot].entries.fetch_add(1, Relaxed);
                    }
                    unmarked += r.size;
                    if unmarked >= MARK && group.is_empty() {
                        unmarked = 0;
                        marks.push((s.ts, off));
                    }
                }
                log.segs[slot].used.store((pos + r.size) as u32, Relaxed);
                pos += r.size;
                chain = chained(chain, log.sum(off));
                while let Some((at, c)) = ask.next_if(|a| a.0 as u64 <= pos) {
                    if (at as u64, c) == (pos, chain) {
                        met.insert((*seq, at, c));
                    }
                }
                if r.part {
                    group.push(off);
                    continue;
                }
                group.drain(..).for_each(|off| replay(&log, off, &log.rec(off)));
                replay(&log, off, &r);
                newest = r.stamp().unwrap_or(newest);
            }
            log.segs[slot].chain.store(chain, Relaxed);
            if cut_at.is_some() {
                // what follows is taken out below
                before.extend(last.take().map(|x: (usize, u64, u64, File)| (x.0, x.1)));
                last = Some((slot, *seq, pos, file));
                break;
            }
            log.segs[slot].used.store(pos as u32, Relaxed);
            let is_last = i + 1 == seqs.len();
            if !is_last {
                let next = found.get(&(seq + 1));
                let (want, safe) = next.map_or((len, true), |n| (n.3.want, n.3.safe));
                if pos != want {
                    if safe {
                        return Err(io::Error::other(format!("segment {slot:05}.seg is damaged at byte {pos} of {want}. {RESTORE}")));
                    }
                    reached(*seq, pos)?;
                    // Power was lost before this segment reached the disk: nothing after it was promised to anyone.
                    eprintln!("recovery: dropping writes that had not reached the disk after segment {slot:05} byte {pos}");
                    for (_, (s, ..)) in std::mem::take(&mut found) {
                        if !only {
                            std::fs::remove_file(log.path(s))?;
                        }
                        taken[s] = false;
                    }
                }
            }
            if is_last {
                reached(*seq, pos)?;
            }
            if pos < len && !only {
                if is_last && log.bytes(slot, pos, len).iter().any(|&b| b != 0) {
                    eprintln!("recovery: dropping a write cut short at segment {slot:05} byte {pos}");
                    // Whole records behind it mean more than a torn last write: keep the bytes for someone to look at.
                    if (pos + 8..len).step_by(8).any(|p| log.valid(slot, p, len).is_some()) {
                        let to = log.dir.join(format!("dropped-{slot:05}-{pos}"));
                        private(&to)?.write_all(log.bytes(slot, pos, len))?;
                        eprintln!("recovery: intact records followed it; they were not on disk when the server stopped, or the file was damaged later. Saved as {}", to.display());
                    }
                }
                file = log.own_file(slot, file, pos)?;
            }
            if let Some(n) = found.get(&(seq + 1)).filter(|n| !n.3.safe && !only) {
                // The process ended before it had flushed this segment. What is written from now on is confirmed on its own flush, so
                // a power cut must not take this one, and with it all that follows.
                file.sync_all()?;
                std::os::unix::fs::FileExt::write_all_at(&File::options().write(true).open(log.path(n.0))?, &[1], 40)?;
            }
            before.extend(last.take().map(|x: (usize, u64, u64, File)| (x.0, x.1)));
            last = Some((slot, *seq, pos, file));
            if found.is_empty() {
                break;
            }
        }
        if cut_at.is_none() && !group.is_empty() && !only {
            eprintln!("recovery: dropping a transaction whose commit was cut short");
            cut_at = Some(group[0]);
        }
        if let Some(off) = cut_at {
            let (to, pos) = ((off / SEG) as usize, off % SEG);
            // every segment, oldest first; those from here on lose their records
            let mut all: Vec<(usize, u64)> = before.into_iter().chain(last.map(|x| (x.0, x.1))).chain(found.iter().map(|(seq, x)| (x.0, *seq))).collect();
            let rest = all.split_off(all.iter().position(|x| x.0 == to).unwrap());
            for &(slot, _) in &rest {
                let file = File::open(log.path(slot))?;
                log.map(slot, &file, 0, SEG)?;
                let (mut p, end) = (if slot == to { pos } else { SHDR }, file.metadata()?.len());
                while let Some(r) = log.valid(slot, p, end) {
                    p += r.size;
                    gone(&r);
                }
            }
            // the list of what must be there comes first: a log longer than it says is fine, a shorter one is not
            if end > (rest[0].1, pos) {
                *log.listed.lock().unwrap() = (rest[0].1, pos);
                log.write_list(None)?;
            }
            // newest first: a crash in here leaves a log that merely ends later
            for &(slot, _) in rest[1..].iter().rev() {
                std::fs::remove_file(log.path(slot))?;
                File::open(&log.dir)?.sync_all()?;
                taken[slot] = false;
                for a in [&log.segs[slot].used, &log.segs[slot].live, &log.segs[slot].tomb] {
                    a.store(0, Relaxed);
                }
                log.segs[slot].seq.store(0, Relaxed);
                log.unmap(slot)?;
            }
            let file = log.own_file(to, File::options().read(true).write(true).open(log.path(to))?, pos)?;
            log.segs[to].used.store(pos as u32, Relaxed);
            let (mut p, mut chain) = (SHDR, 0);
            while p < pos {
                let off = to as u64 * SEG + p;
                chain = chained(chain, log.sum(off));
                p += log.rec(off).size;
            }
            log.segs[to].chain.store(chain, Relaxed);
            marks.retain(|m| if (m.1 / SEG) as usize == to { m.1 < off } else { taken[(m.1 / SEG) as usize] });
            last = Some((to, rest[0].1, pos, file));
        }
        if last.is_none() {
            reached(0, 0)?;
        }
        if let Some((slot, seq, ..)) = &last {
            log.newest.store(seq * SLOTS as u64 + *slot as u64, Relaxed);
        }
        // new records go behind its last one
        let last = last.filter(|_| !only).map(|(slot, seq, pos, file)| Ok::<_, io::Error>((slot, seq, pos, log.own_file(slot, file, pos)?))).transpose()?;
        // (what lies behind a cut is no longer there)
        let ends: HashMap<u64, u32> = log.segs.iter().map(|s| (s.seq.load(Relaxed), s.used.load(Relaxed))).filter(|s| s.0 != 0).collect();
        let holds = |p: &Point| met.contains(&(p.seq, p.pos, p.chain)) && ends.get(&p.seq).is_some_and(|e| p.pos <= *e);
        for p in points {
            // Segments may have been cleaned away: their records are elsewhere now. But none may have other content.
            p.from.retain(|p| ends.contains_key(&p.seq));
            if !holds(&p.end) || !p.from.iter().all(holds) {
                *p = Points::default();
            }
        }
        log.marks = Mutex::new(marks);
        log.segs.iter().enumerate().filter(|(_, s)| s.seq.load(Relaxed) != 0).for_each(|(slot, _)| log.advise(slot, libc::MADV_NORMAL));
        log.measure();
        log.cold.store(if log.wide.load(Relaxed) { COLD } else { 0 }, Relaxed);
        for a in [&log.ts, &log.safe_ts] {
            a.store(newest.ts, Relaxed);
        }
        let t = log.tail.get_mut().unwrap();
        (t.last, t.since, t.clock, t.pushed_ts) = (newest, newest.ts, newest.ts, newest.ts);
        t.next_slot = taken.iter().rposition(|&x| x).map_or(0, |i| i + 1);
        t.free = (0..t.next_slot).filter(|&i| !taken[i]).map(|i| i as u32).collect();
        if let Some((slot, seq, pos, file)) = last {
            (t.slot, t.seq, t.pos, t.alloc, t.file) = (slot, seq, pos, pos, Arc::new(file));
            t.file.sync_all()?;
            File::open(&log.dir)?.sync_all()?;
            // the window starts at the chunk the next record goes to, with what the file has of it
            let from = pos / CHUNK * CHUNK;
            let (have, old) = (log.bytes(slot, from, pos).to_vec(), log.format(slot) < FORMAT);
            if from < SEG {
                log.lay(slot, from, SEG.min(from + CHUNK))?; // else it is full, and there is nothing to lay
            }
            // SAFETY: just laid there, and nobody else has the log yet.
            unsafe { std::ptr::copy_nonoverlapping(have.as_ptr(), log.addr(slot as u64 * SEG + from), have.len()) };
            let t = log.tail.get_mut().unwrap();
            (t.window, t.pushed, t.old) = (SEG.min(from + CHUNK), pos, old);
        }
        Ok(log)
    }
    /// Cuts the file of a segment to `len` bytes, for writing on from there. If a backup has the file too, this one gets its own.
    fn own_file(&self, slot: usize, file: File, len: u64) -> io::Result<File> {
        let m = file.metadata()?;
        if m.nlink() < 2 {
            if m.len() != len {
                file.set_len(len)?;
            }
            return Ok(file);
        }
        let new = self.dir.join("segment.new");
        let own = private(&new)?;
        copy_start(&file, &own, len)?;
        own.sync_all()?;
        std::fs::rename(&new, self.path(slot))?;
        File::open(&self.dir)?.sync_all()?;
        self.map(slot, &own, 0, SEG)?;
        Ok(own)
    }
    fn path(&self, slot: usize) -> PathBuf {
        self.dir.join(format!("{slot:05}.seg"))
    }
    fn addr(&self, off: u64) -> *mut u8 {
        // SAFETY: offsets are below SLOTS * SEG, the size of the reservation.
        unsafe { self.base.add(off as usize) }
    }
    /// Lays the file over from..to of its slot. Readers there see the same bytes before and after.
    fn map(&self, slot: usize, file: &File, from: u64, to: u64) -> io::Result<()> {
        // SAFETY: replaces a part of our own reservation in one step.
        unsafe {
            let (at, n) = (self.addr(slot as u64 * SEG + from).cast(), (to - from) as usize);
            let r = libc::mmap(at, n, libc::PROT_READ, libc::MAP_SHARED | libc::MAP_FIXED | libc::MAP_NORESERVE, file.as_raw_fd(), from as i64);
            if r == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            // Data that fits in memory is read in larger pieces, so a file cache that was
            // emptied fills again quickly. Beyond that a miss should cost one page only.
            if self.wide.load(Relaxed) {
                libc::madvise(at, n, libc::MADV_RANDOM);
            }
        }
        Ok(())
    }
    /// Notes whether the data still fits in memory. What was mapped while it did is to be read one page at a time, too, from then on.
    fn measure(&self) {
        let all = || self.segs.iter().enumerate().filter(|(_, s)| s.seq.load(Relaxed) != 0).map(|(i, _)| i);
        if all().count() as u64 * SEG > self.roomy && !self.wide.swap(true, Relaxed) {
            all().for_each(|slot| self.advise(slot, libc::MADV_RANDOM));
        }
    }
    /// Is there more data than fits in memory?
    pub fn is_wide(&self) -> bool {
        self.wide.load(Relaxed)
    }
    /// Lets go of a part of a file in memory.
    fn forget(&self, slot: usize, file: &File, from: u64, len: u64) {
        // SAFETY: the map is of a file that nobody writes to through it, so its pages come back when they are read again.
        unsafe {
            libc::madvise(self.addr(slot as u64 * SEG + from).cast(), len as usize, libc::MADV_DONTNEED);
            libc::posix_fadvise(file.as_raw_fd(), from as i64, len as i64, libc::POSIX_FADV_DONTNEED);
        }
    }
    /// Tells the kernel how the file of a segment will be read.
    fn advise(&self, slot: usize, how: i32) {
        // SAFETY: advice only.
        unsafe { libc::madvise(self.addr(slot as u64 * SEG).cast(), SEG as usize, how) };
    }
    /// Lays window memory over from..to of a slot that nobody reads yet.
    fn lay(&self, slot: usize, from: u64, to: u64) -> io::Result<()> {
        // SAFETY: as in map().
        let r = unsafe {
            let at = self.addr(slot as u64 * SEG + from).cast();
            libc::mmap(at, (to - from) as usize, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED | libc::MAP_POPULATE, -1, 0)
        };
        if r == libc::MAP_FAILED { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
    fn bytes(&self, slot: usize, from: u64, to: u64) -> &[u8] {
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
        let old = match self.segs[slot].sums.load(Relaxed) {
            0 => self.format(slot) < 2,
            n => n == 1,
        };
        self.valid_by(if old { fold_1 } else { fold }, slot, pos, len)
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
        self.valid(slot, off % SEG, self.segs[slot].used.load(Acquire) as u64).is_some()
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
        // SAFETY: off came from a record written by put() or accepted by valid(). Segments are unmapped only once no
        // index points into them, and index entries are read and followed under the collection's lock.
        unsafe {
            let p = self.addr(off);
            let h = std::slice::from_raw_parts(p, RHDR);
            let a = rd32(h);
            let n = (a & 0xFFF_FFFF) as usize;
            let (mut data, mut tail) = (std::slice::from_raw_parts(p.add(RHDR), n), &[][..]);
            if a >> 28 & OP != 0 {
                (data, tail) = data.split_at_checked(rd32(data) as usize).unwrap_or((data, tail));
            }
            Rec { kind: a >> 28 & 3, coll: rd32(&h[4..]), rid: rd32(&h[8..]), data, size: rec_size(n), tail, part: a >> 28 & PART != 0 }
        }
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
        if self.repl.load(Relaxed) && coll & LOCAL == 0 {
            return crate::oplog::noted(kind, |flags, extras| self.put_op(kind, coll, rid, data, flags, extras));
        }
        let new = New { kind, coll, rid, data, op: None };
        let sum = new.sum();
        self.append(&mut self.tail.lock().unwrap(), &new, sum, kind == DEL)
    }
    fn put_op(&self, kind: u32, coll: u32, rid: u32, data: &[u8], flags: u32, extras: &[u8]) -> Res<Place> {
        let mut new = New { kind, coll, rid, data, op: Some((extras, Stamp { ts: 0, wall: 0, term: 0, flags })) };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        let s = t.next(1)?;
        new.stamp(s);
        let p = self.append(&mut t, &new, sum, kind == DEL)?;
        crate::oplog::wrote(p.ts, flags);
        Ok(p)
    }
    /// A record that says of itself what kind of change it stands for.
    pub fn put_as(&self, data: &[u8], flags: u32, extras: &[u8]) -> Res<Place> {
        self.put_op(NOTE, 0, 0, data, flags, extras)
    }
    /// put() for the cleaner, which frees more than it writes and may use the spare space. Copies are not in the oplog.
    pub fn keep(&self, kind: u32, coll: u32, rid: u32, data: &[u8]) -> Res<u64> {
        let new = New { kind, coll, rid, data, op: None };
        let sum = new.sum();
        self.append(&mut self.tail.lock().unwrap(), &new, sum, true).map(|p| p.off)
    }
    /// Starts a group of records of `size` bytes in all, which will make `entries` oplog entries. Nobody else can write until it ends.
    pub fn group(&self, size: u64, entries: u32) -> Res<Group<'_>> {
        let mut t = self.tail.lock().unwrap();
        if self.tight_for(size) {
            return Err(io::Error::from_raw_os_error(libc::ENOSPC).into());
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
            return Err(io::Error::from_raw_os_error(libc::ENOSPC).into());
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
    fn copy_to(&self, t: &mut Tail, r: &Rec, inside: bool) -> Res<Place> {
        let Some(stamp) = r.stamp() else { return err(1, "a record from another member has no optime") };
        if t.writing.is_some() {
            return err(crate::err::NOT_PRIMARY, "this member writes its own records now");
        }
        if stamp.ts < t.last.ts || stamp.ts == t.last.ts && !inside {
            return err(1, "a record from another member is older than what is here");
        }
        let new = New { kind: r.kind | if r.part { PART } else { 0 }, coll: r.coll, rid: r.rid, data: r.data, op: Some((r.extras(), stamp)) };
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
            return Err(io::Error::from_raw_os_error(libc::EFBIG).into()); // only with segments made tiny for tests
        }
        if (t.old || t.pos + size > SEG || t.pos + size > t.alloc) && !spare && self.tight() {
            return Err(io::Error::from_raw_os_error(libc::ENOSPC).into());
        }
        if t.old || t.pos + size > SEG {
            self.roll(t)?;
        }
        if t.pos + size > t.alloc {
            self.extend(t, size)?;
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
            PUT => _ = s.live.fetch_add(size as u32, Relaxed),
            DEL => _ = s.tomb.fetch_add(size as u32, Relaxed),
            _ => {}
        }
        self.written.fetch_add(size, Release);
        crate::work::wrote();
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
            return err(1, "the log is not empty");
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
    /// The same once `more` bytes have been written.
    pub fn tight_for(&self, more: u64) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(p) = std::ffi::CString::new(self.dir.as_os_str().as_bytes()) else { return false };
        let short = |taken: u64| {
            // SAFETY: a plain C struct filled in by the call.
            unsafe {
                let mut s: libc::statvfs = std::mem::zeroed();
                if libc::statvfs(p.as_ptr(), &mut s) != 0 {
                    return false;
                }
                let b = s.f_frsize as u64;
                (s.f_bavail as u64 * b) < SPARE.min(s.f_blocks as u64 * b / 4) + more + taken
            }
        };
        let taken = self.uncounted.as_ref().map_or(0, |u| u.load(Relaxed));
        if taken == 0 || short(0) || !short(taken) {
            return short(0);
        }
        // Only if it may be so: this takes as long as a flush. The fuller the disk, the sooner it comes again.
        shrink::settle_space(&self.dir);
        self.uncounted.as_ref().inspect(|u| _ = u.fetch_sub(taken, Relaxed));
        short(0)
    }
    /// False when a thread failed while it held the log: what is in memory can no longer be trusted.
    pub fn sound(&self) -> bool {
        !self.tail.is_poisoned() && !self.push_lock.is_poisoned() && !self.sync_lock.is_poisoned()
    }
    fn extend(&self, t: &mut Tail, size: u64) -> io::Result<()> {
        let want = (t.pos + size.max(t.pos.clamp(256 << 10, 8 << 20))).div_ceil(4096) * 4096;
        let want = want.min(SEG);
        // SAFETY: plain system call on our file.
        let r = unsafe { libc::fallocate(t.file.as_raw_fd(), 0, t.alloc as i64, (want - t.alloc) as i64) };
        if let Err(e) = check(r) {
            if e.raw_os_error() != Some(libc::EOPNOTSUPP) {
                return Err(e);
            }
            t.file.set_len(want)?;
        }
        self.uncounted.as_ref().inspect(|u| _ = u.fetch_add(want - t.alloc, Relaxed));
        t.alloc = want;
        Ok(())
    }
    /// Seals the current segment and starts the next one.
    fn roll(&self, t: &mut Tail) -> io::Result<()> {
        let slot = match t.free.last() {
            Some(&s) => s as usize,
            None if t.next_slot < SLOTS => t.next_slot,
            None => return Err(io::Error::other("the database is full (512 GB)")),
        };
        if !self.has_list.load(Relaxed) && t.seq == 0 {
            match self.write_list(None) {
                // it is only missing then
                Err(e) if !matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) => return Err(e),
                _ => {}
            }
        }
        let path = self.path(slot);
        let file = private(&path)?;
        let mut h = [0u8; SHDR as usize];
        h[..8].copy_from_slice(MAGIC);
        h[8..16].copy_from_slice(&(t.seq + 1).to_le_bytes());
        h[16..24].copy_from_slice(&t.pos.to_le_bytes());
        h[24] = t.group as u8;
        h[25] = FORMAT;
        h[30] = self.has_list.load(Relaxed) as u8;
        h[48..56].copy_from_slice(&t.last.ts.to_le_bytes());
        h[56..60].copy_from_slice(&t.last.term.to_le_bytes());
        let sum = sum_before(&h);
        h[60..].copy_from_slice(&sum.to_le_bytes());
        let sum = hash_bytes(1, &h[8..32]);
        h[32..40].copy_from_slice(&sum.to_le_bytes());
        std::os::unix::fs::FileExt::write_all_at(&file, &h, 0)?;
        let file = Arc::new(file);
        // the last segment that failed to start may have left something here
        self.lay(slot, 0, CHUNK)?;
        // SAFETY: just laid there, and nobody reads this slot yet. The header says how to check what follows it.
        unsafe { std::ptr::copy_nonoverlapping(h.as_ptr(), self.addr(slot as u64 * SEG), h.len()) };
        if t.seq > 0 {
            t.file.set_len(t.pos)?;
            let old = (t.file.clone(), file.clone());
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
        i.seq.store(t.seq + 1, Release);
        self.newest.store((t.seq + 1) * SLOTS as u64 + slot as u64, Release);
        (t.slot, t.seq, t.pos, t.alloc, t.file, t.dir_dirty) = (slot, t.seq + 1, SHDR, SHDR, file, true);
        (t.window, t.pushed, t.old) = (CHUNK, SHDR, false);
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
        if self.written() - self.pushed.load(Acquire) > bytes {
            self.push();
        }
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
            for p in &parts {
                std::os::unix::fs::FileExt::write_all_at(&*p.file, self.bytes(p.slot, p.from, p.to), p.from)?;
                let (a, b) = (p.from / CHUNK * CHUNK, if p.last { SEG } else { p.to / CHUNK * CHUNK });
                if a < b {
                    self.map(p.slot, &p.file, a, b)?;
                }
            }
            Ok(())
        };
        if let Err(e) = run() {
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
        let (sealed, active, dir, upto, ts, at) = loop {
            self.push();
            let _still = self.push_lock.lock().unwrap();
            let mut t = self.tail.lock().unwrap();
            // (what is left may be empty: the segment was full, and the record that was to begin the next one was refused)
            if !t.left.is_empty() && self.pushed.load(Acquire) < self.written() {
                continue; // a segment filled up since the push
            }
            break (std::mem::take(&mut t.sealed), t.file.clone(), std::mem::take(&mut t.dir_dirty), self.pushed.load(Acquire), t.pushed_ts, (t.seq, t.pushed))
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
        let _work = crate::waits::work(crate::waits::Work::Flush);
        let mark = !sealed.is_empty() || stopping;
        self.flushing.store(millis(), Relaxed);
        let run = || -> io::Result<()> {
            for (f, next) in sealed {
                f.sync_all()?;
                // reaches the disk with that segment, below
                std::os::unix::fs::FileExt::write_all_at(&*next, &[1], 40)?;
            }
            if dir {
                self.with_handle(|| File::open(&self.dir)?.sync_all())?;
            }
            active.sync_data()?;
            if mark {
                match self.write_list(Some(at)) {
                    // the data has its room; the older list is still right, it only knows less
                    Err(e) if matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) => eprintln!("the disk is full: the list of data files is not up to date"),
                    r => r?,
                }
            }
            Ok(())
        };
        let r = run();
        self.flushing.store(0, Relaxed);
        // a folder that is deleted under a running server takes writes until the next start, which finds nothing
        if active.metadata().is_ok_and(|m| m.nlink() == 0) {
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
    /// The files are no longer there. Where other members have the data, one of them takes over once this server has ended. The only
    /// one that has it stays, without taking any more writes, so that everything can be read out of it.
    fn deleted(&self) {
        let dir = self.dir.display();
        if crate::server::is_inside() || !self.alone.load(Relaxed) {
            return fail::leave(format_args!("the data files in {dir} have been deleted. Nothing written from now on would last"));
        }
        if !self.gone.swap(true, SeqCst) {
            crate::server::say('E', "STORAGE", &format!("the data files in {dir} have been deleted. Do not stop this server: it still has all data until then. Save it with mongodump. Writes are refused from now on"));
        }
    }
    /// Have the files been deleted? Then no write gets on disk any more.
    #[inline]
    pub fn gone(&self) -> bool {
        self.gone.load(Relaxed)
    }
    pub fn lost(&self) -> crate::err::Err {
        let msg = format!("the data files in {} have been deleted, so nothing can be written any more. The data can still be read: save it with mongodump before the server is stopped", self.dir.display());
        crate::err::Err { code: fail::FAILED, msg, extra: vec![] }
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
        while r.as_ref().is_err_and(|e| matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE))) && Instant::now() < end {
            let mut spare = self.spare.lock().unwrap();
            if spare.take().is_none() {
                std::thread::sleep(Duration::from_millis(10));
            }
            r = f();
            *spare = File::open("/dev/null").ok();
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
        if *w < upto {
            *w = upto;
            self.wake.notify_one();
        }
    }
    /// Flushes when asked, and every 100 ms anyway. `done` runs after each flush, also after one that another thread made.
    pub fn sync_loop(&self, done: impl Fn()) {
        let (mut second, mut had) = (Instant::now(), waited());
        let mut told = 0; // a flush before the loop began has to be told too
        while !self.stop.load(Relaxed) {
            if fail::failed() {
                return fail::tell(); // a file that could not be read has been noted only
            }
            if self.gone() {
                done(); // whoever waits for a flush is told that there will be none
                std::thread::sleep(Duration::from_millis(100));
                continue;
            }
            let g = self.want.lock().unwrap();
            drop(self.wake.wait_timeout_while(g, Duration::from_millis(100), |w| *w <= self.synced() && self.synced() == told).unwrap());
            if self.synced() < self.written() {
                self.sync();
            }
            let now = waited();
            if now != had {
                had = now;
                self.cold.store(COLD, Relaxed);
            }
            if second.elapsed().as_secs() > 0 {
                second = Instant::now();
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
        if let Err(e) = self.write_list(None).and_then(|_| std::fs::remove_file(self.path(slot))) {
            // Its records come back with a restart, so the deletions that belong to them have to stay.
            self.segs[slot].seq.store(seq, Release);
            return Err(e);
        }
        self.marks.lock().unwrap().retain(|m| (m.1 / SEG) as usize != slot);
        self.segs[slot].entries.store(0, Relaxed);
        self.unmap(slot)?;
        self.tail.lock().unwrap().free.push(slot as u32);
        Ok(())
    }
    /// Puts plain reserved address space back in place of a segment's file.
    fn unmap(&self, slot: usize) -> io::Result<()> {
        // SAFETY: replaces a part of our own reservation that nobody reads any more.
        unsafe {
            let at = self.addr(slot as u64 * SEG).cast();
            if libc::mmap(at, SEG as usize, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED, -1, 0) == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
        }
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
    /// Is the record at off in memory? As long as nothing was missing lately, the answer is yes without a look.
    #[inline]
    pub fn there(&self, off: u64) -> bool {
        !self.is_cold() || self.look_for(off)
    }
    fn look_for(&self, off: u64) -> bool {
        #[cfg(feature = "tiny-segments")]
        {
            // The tests' data is always in memory. So that they try what happens when it is not, some of it is said to be missing.
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Relaxed).wrapping_mul(2654435769) >> 28 == 0 {
                return false;
            }
        }
        let at = self.addr(off) as usize;
        let last = (at + RHDR - 1) / 4096;
        let (note, now) = (&FOUND[last % FOUND.len()], (last as u64) << 32 | self.second.load(Relaxed) as u64);
        let there = (note.load(Relaxed) == now || in_memory(at, RHDR)) && {
            note.store(now, Relaxed);
            let (size, seen) = (self.rec(off).size as usize, (last + 1) * 4096 - at);
            size <= seen || in_memory(at + seen, size - seen)
        };
        if !there && self.cold.load(Relaxed) != COLD {
            self.cold.store(COLD, Relaxed);
        }
        there
    }
    /// The same, and if it is not there, `want` gets it. `size` is about that of a document.
    #[inline]
    pub fn lacks(&self, off: u64, size: usize, want: &mut Want) -> bool {
        let there = self.there(off);
        if !there {
            let at = self.addr(off) as usize;
            let mut n = size.clamp(1, 1 << 20) + RHDR;
            if in_memory(at, RHDR) {
                n = n.max(self.rec(off).size as usize); // its beginning is there
            }
            if n as u64 <= AROUND / 2 && PACE.load(Relaxed) > SLOW && self.around.load(Relaxed) > 0 {
                self.around.fetch_sub(AROUND as i64, Relaxed);
                let from = (off & !(AROUND - 1)).min(SEG - AROUND + off / SEG * SEG);
                let n = (off - from) + (n as u64 + 4095 & !4095);
                want.push((self.addr(from) as usize, n.max(AROUND).min(SEG - from % SEG) as usize));
                return true;
            }
            want.push((at & !4095, n + at % 4096));
        }
        !there
    }
    /// Have documents been missing from memory lately?
    pub fn is_cold(&self) -> bool {
        cfg!(feature = "tiny-segments") || self.cold.load(Relaxed) != 0
    }
    /// Is the disk so slow for what is written that a power cut would take more than the last moment? Then writes have to wait
    /// until they are on disk, which keeps the clients from getting ever farther ahead of it.
    pub fn lags(&self) -> bool {
        let t = self.flushing.load(Relaxed);
        t != 0 && millis().saturating_sub(t) >= BEHIND && self.synced() < self.written()
    }
    /// A part of the map that holds the records of a segment from `off` on, for fetch().
    pub fn part(&self, off: u64, len: u64) -> (usize, usize) {
        (self.addr(off) as usize & !4095, len.min(SEG - off % SEG) as usize + (off % 4096) as usize)
    }
    /// Asks the kernel to read the pages from off on, for a scan about to reach them.
    pub fn prefetch(&self, off: u64, len: usize) {
        let a = off & !4095;
        let len = len.min((SEG - a % SEG) as usize);
        soon(self.addr(a) as usize, len);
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
    use crate::bson::Write as _;
    use std::sync::mpsc;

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

    thread_local! {
        /// Pages that the kernel was asked about.
        pub static LOOKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    /// Documents written little by little lie far apart. A scan of them must not have the kernel look at all that lies between, but
    /// find out when they are not in memory any more, and then read ahead as it does for others.
    #[test]
    #[cfg(not(feature = "tiny-segments"))]
    fn scans_look_only_at_what_they_read() {
        let dir = std::env::temp_dir().join(format!("kalkidb-apart-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, &mut [], |_, _, _| {}, |_| {}).unwrap();
        let put = |n: usize| {
            let mut d = vec![0; n];
            d[..4].copy_from_slice(&(n as u32).to_le_bytes());
            log.put(NOTE, 0, 0, &d).unwrap().off
        };
        let together: Vec<u64> = (0..8000).map(|_| put(1000)).collect();
        let apart: Vec<u64> = (0..120).map(|_| (put(200), put(512 << 10)).0).collect();
        log.sync();
        // in a scan: documents that it lacks, and pages looked at
        let scan = |offs: &[u64], cold: u32| {
            log.cold.store(cold, Relaxed);
            log.second.fetch_add(1, Relaxed);
            LOOKED.set(0);
            let (mut asked, mut want) = (Asked::default(), vec![]);
            (offs.iter().filter(|o| asked.lacks(&log, **o, &mut want)).count(), LOOKED.get())
        };
        for cold in [0, COLD] {
            let (lacks, pages) = scan(&apart, cold);
            assert!(lacks == 0 && pages <= 2 * apart.len(), "{lacks} missing, {pages} pages looked at");
        }
        let (lacks, pages) = scan(&together, COLD);
        assert!(lacks == 0 && pages > 7 * 256, "{lacks} missing, only {pages} pages looked at");
        // the cache is emptied by others: nothing is known to be cold
        let slot = (together[0] / SEG) as usize;
        assert!(apart[100] / SEG == slot as u64 && log.tail.lock().unwrap().slot != slot);
        log.forget(slot, &File::open(dir.join("00001.seg")).unwrap(), 0, SEG);
        let there = |off: u64| in_memory(log.addr(off) as usize, 1);
        if [together[0], together[4000], apart[100]].into_iter().any(there) {
            eprintln!("the kernel keeps the file in memory here");
        } else {
            log.cold.store(0, Relaxed);
            log.second.fetch_add(1, Relaxed);
            let (mut asked, mut want) = (Asked::default(), vec![]);
            assert!(asked.lacks(&log, together[0], &mut want) && log.is_cold());
            assert_eq!(want, [(log.addr(together[0] / PIECE * PIECE) as usize, PIECE as usize)]);
            let next = *together.iter().find(|o| **o / PIECE == together[0] / PIECE + 1).unwrap();
            asked.lacks(&log, next, &mut want);
            assert!(asked.front >= next / PIECE + AHEAD && asked.behind, "nothing is read ahead");
            fetch(&mut want);
        }
        assert!(together.iter().chain(&apart).all(|o| log.intact(*o)));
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
            let e = crate::store::Db::open(dir.to_str().unwrap(), false, None).err().expect("it opened newer data").to_string();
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
            assert!(std::fs::read(&seg).unwrap() == s, "it changed the older segment");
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
        // the first segment has the third record, and both directories have the segment
        for (one, other) in [(&here, &there), (&there, &here)] {
            let before = files(other);
            let (log, n) = open(one, Some(times[2]));
            assert_eq!(n, 3);
            (0..3).for_each(|_| _ = log.put_op(NOTE, 0, 0, &data, b'n' as u32, &[]).unwrap());
            log.close();
            drop(log);
            assert_eq!(open(one, None).1, 6);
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
            o.raw(crate::bson::BIN, b"b", &[&(n as u32).to_le_bytes()[..], &vec![0; n + 1]].concat());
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

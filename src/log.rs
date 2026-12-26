//! Append-only storage in fixed-size segment files, written and read through one memory map.
//!
//! Segment: 64-byte header, then records. Record: u32 length | kind << 28, u32 collection, u32 record id, u32 checksum,
//! payload padded to 8 bytes. A record is found by its offset: slot * SEG + position in the slot's file. Slots are
//! reused; the sequence number in the header gives the order segments were written in.
//!
//! On a member of a replica set the log is the oplog too: a replicated record carries a trailer behind its document, which
//! rec() splits off. Records of one transaction form a group, written in one go: all but the last say that more follow, and a
//! segment's header says whether it starts inside a group. A group without its end at the end of the log never happened.
//! The file "list" names the segments there must be and how far the log had certainly got. It is replaced when a segment
//! is completed or deleted and when the server stops. The segments left over can't tell by themselves that one is lost.
//!
//! Files are mapped read-only. The part being written is plain memory (the window) lying over its place in the map, so a
//! record can be read at its offset at once. push() writes the window to the file, many records per call, and lays the
//! file back over each full chunk. Writing through the map instead would cost a page fault per page and an interrupt to
//! every core whenever the kernel writes a page back.
use crate::bson::{hash_bytes, rd32, rd64};
use crate::err::{Res, err};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};

/// Small in crash tests, so that segments fill, get cleaned and are reused quickly.
pub const SEG: u64 = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 64 << 20 };
const SLOTS: usize = 8192; // 512 GB
const SHDR: u64 = 64;
const RHDR: usize = 16;
const RESTORE: &str = "Restore a backup. A member of a replica set gets everything again when it starts with an empty folder. Without either, --repair keeps what can still be read";
/// The files may be changed to get past damage. For a start that only does this.
pub static REPAIR: AtomicBool = AtomicBool::new(false);
pub fn repairing() -> bool {
    REPAIR.load(Relaxed)
}
const MAGIC: &[u8; 8] = b"SPDBSEG1";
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
        checksum(self.head(), self.coll, self.rid, self.data) ^ self.op.map_or(0, |(e, _)| sum_extras(e))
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
                eprintln!("fatal: writing a transaction failed: {}", e.msg);
                std::process::abort();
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
    /// Half of the machine's memory: up to here the documents are taken to fit in the file cache.
    roomy: u64,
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
    /// A file handle that is given up when a program has used up all of its own.
    spare: Mutex<Option<File>>,
    want: Mutex<u64>,
    wake: Condvar,
    pub stop: AtomicBool,
    pub fsyncs: AtomicU64,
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
fn checksum(a: u32, coll: u32, rid: u32, data: &[u8]) -> u32 {
    let h = hash_bytes((a as u64) << 32 | rid as u64, data) ^ (coll as u64).wrapping_mul(0x9E3779B97F4A7C15);
    fold(h)
}
fn fold(h: u64) -> u32 {
    (h ^ h >> 32) as u32
}
fn sum_extras(e: &[u8]) -> u32 {
    fold(hash_bytes(2, e))
}
fn sum_stamp(s: &[u8; STAMP]) -> u32 {
    fold(hash_bytes(3, s))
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
fn private(p: &std::path::Path) -> io::Result<File> {
    std::os::unix::fs::OpenOptionsExt::mode(File::options().read(true).write(true).create(true).truncate(true), 0o600).open(p)
}
fn check(r: i32) -> io::Result<()> {
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

impl Log {
    /// Opens the directory and hands every intact record, oldest first, to `replay`. With `cut`, everything from the first
    /// record newer than that optime on is taken out of the log and given to `gone` instead.
    pub fn open(dir: &str, cut: Option<u64>, mut replay: impl FnMut(&Log, u64, &Rec), mut gone: impl FnMut(&Rec)) -> io::Result<Log> {
        let dir = PathBuf::from(dir);
        // SAFETY: reserves address space only.
        let base = unsafe { libc::mmap(std::ptr::null_mut(), SEG as usize * SLOTS, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE, -1, 0) };
        if base == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let mut found = BTreeMap::new();
        let mut taken = vec![false; SLOTS];
        for e in std::fs::read_dir(&dir)? {
            let path = e?.path();
            let Some(slot) = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".seg")).and_then(|n| n.parse::<usize>().ok()) else { continue };
            let file = File::options().read(true).write(true).open(&path)?;
            let len = file.metadata()?.len();
            let mut h = [0u8; SHDR as usize];
            if slot < SLOTS && len >= SHDR {
                std::os::unix::fs::FileExt::read_exact_at(&file, &mut h, 0)?;
            }
            if &h[..8] != MAGIC || hash_bytes(1, &h[8..32]) != rd64(&h[32..]) {
                if len > SHDR && h.iter().any(|&b| b != 0) {
                    if repairing() {
                        let to = dir.join(format!("damaged-{slot:05}"));
                        std::fs::rename(&path, &to)?;
                        eprintln!("repair: the beginning of {} is damaged; moved to {}, and nothing in it is used", path.display(), to.display());
                        continue;
                    }
                    return Err(io::Error::other(format!("{} is not a SandpiperDB segment", path.display())));
                }
                std::fs::remove_file(&path)?; // created just before a crash, never used
                continue;
            }
            taken[slot] = true;
            // the newest optime before it, in case all records that have one are cleaned away
            let known = fold(hash_bytes(4, &h[48..60])) == rd32(&h[60..]);
            let start = if known { Stamp { ts: rd64(&h[48..]), term: rd32(&h[56..]), ..NEVER } } else { NEVER };
            // sequence -> slot, file, length, end of the previous segment, whether that one was safely on disk, starts in a group,
            // newest optime before it
            found.insert(rd64(&h[8..]), (slot, file, len, rd64(&h[16..]), h[40] == 1, h[24] == 1, start));
        }
        let segs = (0..SLOTS).map(|_| SegInfo::default()).collect();
        let mut log = Log {
            roomy: crate::work::machine() / 2,
            dir,
            base: base.cast(),
            tail: Apart(Mutex::new(Tail { slot: 0, seq: 0, pos: SEG, alloc: 0, file: Arc::new(File::open("/dev/null")?), free: vec![], next_slot: 0, window: SEG, pushed: SEG, left: vec![], sealed: vec![], dir_dirty: false, last: NEVER, since: 0, clock: 0, writing: None, pushed_ts: 0, group: false, unmarked: 0 })),
            segs,
            written: Apart(AtomicU64::new(0)),
            pushed: Apart(AtomicU64::new(0)),
            push_lock: Mutex::new(()),
            standing: AtomicBool::new(false),
            synced: AtomicU64::new(0),
            sync_lock: Mutex::new(()),
            listed: Mutex::new((0, 0)),
            spare: Mutex::new(File::open("/dev/null").ok()),
            want: Mutex::new(0),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            fsyncs: AtomicU64::new(0),
            repl: AtomicBool::new(false),
            ts: AtomicU64::new(0),
            safe_ts: AtomicU64::new(0),
            snaps: Mutex::default(),
            oldest: AtomicU64::new(u64::MAX),
            marks: Mutex::default(),
            emptied: Mutex::default(),
            reading: RwLock::new(()),
        };
        let (mut end, mut listed) = match log.read_list() {
            Err(e) if repairing() => {
                eprintln!("repair: {e}. Going on without it");
                ((0, 0), vec![])
            }
            r => r?,
        };
        if repairing() {
            for seq in listed.extract_if(.., |s| !found.contains_key(s)) {
                eprintln!("repair: segment number {seq} is missing. What was written to it is lost");
            }
            if !found.contains_key(&end.0) {
                end = (0, 0);
            }
        } else if listed.is_empty()
            && let (Some(a), Some(b)) = (found.first_key_value(), found.last_key_value())
            && (*a.0 > 1 || b.0 - a.0 >= found.len() as u64)
        {
            eprintln!("recovery: the file \"list\" is missing, so a lost data file cannot be told from one that was no longer needed. Of the segments up to number {} there are {}", b.0, found.len());
        }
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
        // The last segment read so far, and the records of a group whose end has not been met.
        let mut last = None;
        let mut before: Vec<(usize, u64)> = vec![];
        let mut group: Vec<u64> = vec![];
        let mut seen = 0;
        let (mut unmarked, mut marks, mut newest) = (0, vec![], NEVER);
        let mut cut_at = None;
        for (i, seq) in seqs.iter().enumerate() {
            let Some((slot, file, mut len, _, _, inside, start)) = found.remove(seq) else { break };
            log.map(slot, &file, 0, SEG)?;
            log.segs[slot].seq.store(*seq, Relaxed);
            if !inside {
                // of a group that goes on in here the end may be missing, and then it never happened
                if start.ts > newest.ts {
                    newest = start;
                }
                // its end was in a segment that has been emptied and deleted
                group.drain(..).for_each(|off| replay(&log, off, &log.rec(off)));
            }
            let mut pos = SHDR;
            loop {
                let Some(r) = log.valid(slot, pos, len) else {
                    let goal = if i + 1 < seqs.len() { found.get(&(seq + 1)).map_or(len, |n| n.3) } else if *seq == end.0 { end.1 } else { pos };
                    if repairing() && pos + RHDR as u64 <= goal && goal <= SEG {
                        log.mend(slot, &file, pos, goal, &mut len)?;
                        continue;
                    }
                    break;
                };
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
                if r.part {
                    group.push(off);
                    continue;
                }
                group.drain(..).for_each(|off| replay(&log, off, &log.rec(off)));
                replay(&log, off, &r);
                newest = r.stamp().unwrap_or(newest);
            }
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
                let (want, safe) = next.map_or((len, true), |n| (n.3, n.4));
                if pos != want {
                    if safe {
                        return Err(io::Error::other(format!("segment {slot:05}.seg is damaged at byte {pos} of {want}. {RESTORE}")));
                    }
                    reached(*seq, pos)?;
                    // Power was lost before this segment reached the disk: nothing after it was promised to anyone.
                    eprintln!("recovery: dropping writes that had not reached the disk after segment {slot:05} byte {pos}");
                    for (_, (s, ..)) in std::mem::take(&mut found) {
                        std::fs::remove_file(log.path(s))?;
                        taken[s] = false;
                    }
                }
            }
            if is_last {
                reached(*seq, pos)?;
            }
            if pos < len {
                if is_last && log.bytes(slot, pos, len).iter().any(|&b| b != 0) {
                    eprintln!("recovery: dropping a write cut short at segment {slot:05} byte {pos}");
                    // Whole records behind it mean more than a torn last write: keep the bytes for someone to look at.
                    if (pos + 8..len).step_by(8).any(|p| log.valid(slot, p, len).is_some()) {
                        let to = log.dir.join(format!("dropped-{slot:05}-{pos}"));
                        private(&to)?.write_all(log.bytes(slot, pos, len))?;
                        eprintln!("recovery: intact records followed it; they were not on disk when the server stopped, or the file was damaged later. Saved as {}", to.display());
                    }
                }
                file.set_len(pos)?;
            }
            before.extend(last.take().map(|x: (usize, u64, u64, File)| (x.0, x.1)));
            last = Some((slot, *seq, pos, file));
            if found.is_empty() {
                break;
            }
        }
        if cut_at.is_none() && !group.is_empty() {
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
            let file = File::options().read(true).write(true).open(log.path(to))?;
            file.set_len(pos)?;
            log.segs[to].used.store(pos as u32, Relaxed);
            marks.retain(|m| if (m.1 / SEG) as usize == to { m.1 < off } else { taken[(m.1 / SEG) as usize] });
            last = Some((to, rest[0].1, pos, file));
        }
        if last.is_none() {
            reached(0, 0)?;
        }
        log.marks = Mutex::new(marks);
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
            // the window starts at the chunk the next record goes to, with what the file has of it
            let from = pos / CHUNK * CHUNK;
            let have = log.bytes(slot, from, pos).to_vec();
            if from < SEG {
                log.lay(slot, from, SEG.min(from + CHUNK))?; // else it is full, and there is nothing to lay
            }
            // SAFETY: just laid there, and nobody else has the log yet.
            unsafe { std::ptr::copy_nonoverlapping(have.as_ptr(), log.addr(slot as u64 * SEG + from), have.len()) };
            let t = log.tail.get_mut().unwrap();
            (t.window, t.pushed) = (SEG.min(from + CHUNK), pos);
        }
        Ok(log)
    }
    pub fn path(&self, slot: usize) -> PathBuf {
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
            if self.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).count() as u64 * SEG > self.roomy {
                libc::madvise(at, n, libc::MADV_RANDOM);
            }
        }
        Ok(())
    }
    /// Puts a record without a meaning in place of what cannot be read at `pos`, up to the next record that can, or to `goal`.
    /// The bytes that were there are saved.
    fn mend(&self, slot: usize, file: &File, pos: u64, goal: u64, len: &mut u64) -> io::Result<()> {
        use std::os::unix::fs::FileExt;
        if *len < goal {
            file.set_len(goal)?;
            *len = goal;
        }
        let to = (pos + RHDR as u64..goal).step_by(8).find(|&p| self.valid(slot, p, goal).is_some()).unwrap_or(goal);
        let kept = self.dir.join(format!("damaged-{slot:05}-{pos}"));
        private(&kept)?.write_all(self.bytes(slot, pos, to))?;
        eprintln!("repair: bytes {pos} to {to} of segment {slot:05} cannot be read. They are saved as {}", kept.display());
        let zeros = vec![0; (to - pos) as usize - RHDR];
        let new = New { kind: DEL, coll: 0, rid: 0, data: &zeros, op: None };
        let mut b = vec![];
        [new.head(), 0, 0, new.sum()].iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
        b.extend_from_slice(&zeros);
        file.write_all_at(&b, pos)?;
        file.sync_all()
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
    /// The record at pos when it is whole and its checksum holds.
    fn valid(&self, slot: usize, pos: u64, len: u64) -> Option<Rec<'_>> {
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
        if a >> 28 & OP != 0 && r.tail.len() < STAMP {
            return None;
        }
        let mut sum = checksum(a, r.coll, r.rid, r.data);
        if let Some(s) = r.stamp() {
            sum ^= sum_extras(r.extras()) ^ sum_stamp(&s.bytes());
        }
        (sum == rd32(&h[12..])).then_some(r)
    }
    /// Is the record at `off` still what was written? False too when what stands there is no record.
    pub fn intact(&self, off: u64) -> bool {
        self.valid((off / SEG) as usize, off % SEG, SEG).is_some()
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
                    eprintln!("fatal: copying a transaction failed: {}", e.msg);
                    std::process::abort();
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
        let (extras, stamp) = new.op.map_or((&[][..], None), |(e, s)| (e, Some(s)));
        let n = new.data.len() + stamp.map_or(0, |_| extras.len() + STAMP);
        let size = rec_size(n);
        if size > SEG - SHDR {
            return Err(io::Error::from_raw_os_error(libc::EFBIG).into()); // only with segments made tiny for tests
        }
        if (t.pos + size > SEG || t.pos + size > t.alloc) && !spare && self.tight() {
            return Err(io::Error::from_raw_os_error(libc::ENOSPC).into());
        }
        if t.pos + size > SEG {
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
        // SAFETY: [off, off+size) is in the window, past everything published, and we hold the tail lock.
        unsafe {
            let p = self.addr(off);
            let mut at = p.add(RHDR);
            let mut sum = sum;
            std::ptr::copy_nonoverlapping(new.data.as_ptr(), at, new.data.len());
            if let Some(s) = stamp {
                at = at.add(new.data.len());
                std::ptr::copy_nonoverlapping(extras.as_ptr(), at, extras.len());
                let b = s.bytes();
                std::ptr::copy_nonoverlapping(b.as_ptr(), at.add(extras.len()), STAMP);
                sum ^= sum_stamp(&b);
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
            let mut e = self.emptied.lock().unwrap();
            // what is still live there belongs to dropped collections that are not cleared away yet
            let (go, keep) = std::mem::take(&mut *e).into_iter().partition::<Vec<_>, _>(|x| x.1 <= upto && self.segs[x.0].live.load(Acquire) == 0);
            *e = keep;
            go.into_iter().map(|x| x.0).collect()
        };
        for &slot in &go {
            self.release(slot)?;
        }
        Ok(go.len())
    }
    /// Marks the record at off as superseded.
    pub fn dead(&self, off: u64) {
        self.info(off).live.fetch_sub(self.rec(off).size as u32, Relaxed);
    }
    pub fn dir(&self) -> &std::path::Path {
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
        // SAFETY: a plain C struct filled in by the call.
        unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(p.as_ptr(), &mut s) != 0 {
                return false;
            }
            let b = s.f_frsize as u64;
            (s.f_bavail as u64 * b) < SPARE.min(s.f_blocks as u64 * b / 4) + more
        }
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
        let path = self.path(slot);
        let file = private(&path)?;
        let mut h = [0u8; SHDR as usize];
        h[..8].copy_from_slice(MAGIC);
        h[8..16].copy_from_slice(&(t.seq + 1).to_le_bytes());
        h[16..24].copy_from_slice(&t.pos.to_le_bytes());
        h[24] = t.group as u8;
        h[48..56].copy_from_slice(&t.last.ts.to_le_bytes());
        h[56..60].copy_from_slice(&t.last.term.to_le_bytes());
        let sum = fold(hash_bytes(4, &h[48..60]));
        h[60..].copy_from_slice(&sum.to_le_bytes());
        let sum = hash_bytes(1, &h[8..32]);
        h[32..40].copy_from_slice(&sum.to_le_bytes());
        std::os::unix::fs::FileExt::write_all_at(&file, &h, 0)?;
        let file = Arc::new(file);
        // the last segment that failed to start may have left something here
        self.lay(slot, 0, CHUNK)?;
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
        i.seq.store(t.seq + 1, Release);
        (t.slot, t.seq, t.pos, t.alloc, t.file, t.dir_dirty) = (slot, t.seq + 1, SHDR, SHDR, file, true);
        (t.window, t.pushed) = (CHUNK, SHDR);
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
            eprintln!("fatal: writing the data files failed: {e}");
            std::process::abort();
        }
        self.pushed.store(upto, Release);
        if self.standing.load(Relaxed) {
            self.standing.store(false, Relaxed);
        }
    }
    pub fn synced(&self) -> u64 {
        self.synced.load(Acquire)
    }
    /// Puts everything written so far on disk. A failed flush ends the process: the data's state is unknown after it.
    pub fn sync(&self) {
        self.sync_with(self.sync_lock.lock().unwrap())
    }
    /// The same for a network thread, unless others are at it for longer than `most`.
    pub fn sync_soon(&self, most: Duration) {
        let start = Instant::now();
        while !self.standing.load(Relaxed) {
            if let Ok(one) = self.sync_lock.try_lock() {
                return self.sync_with(one);
            }
            if start.elapsed() > most {
                return;
            }
            std::thread::sleep(Duration::from_micros(20));
        }
    }
    fn sync_with(&self, _one: MutexGuard<()>) {
        let (sealed, active, dir, upto, ts, at) = loop {
            self.push();
            let _still = self.push_lock.lock().unwrap();
            let mut t = self.tail.lock().unwrap();
            if !t.left.is_empty() {
                continue; // a segment filled up since the push
            }
            break (std::mem::take(&mut t.sealed), t.file.clone(), std::mem::take(&mut t.dir_dirty), self.pushed.load(Acquire), t.pushed_ts, (t.seq, t.pushed))
        };
        let stopping = self.stop.load(Relaxed);
        if at.0 == 0 || self.synced() >= upto && sealed.is_empty() && !stopping {
            return;
        }
        let mark = !sealed.is_empty() || stopping;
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
        if let Err(e) = run() {
            eprintln!("fatal: flushing to disk failed: {e}");
            std::process::abort();
        }
        // a folder that is deleted under a running server takes writes until the next start, which finds nothing
        if active.metadata().is_ok_and(|m| std::os::unix::fs::MetadataExt::nlink(&m) == 0) {
            eprintln!("fatal: the data files in {} have been deleted. Nothing written from now on would last", self.dir.display());
            std::process::abort();
        }
        self.fsyncs.fetch_add(1, Relaxed);
        self.safe_ts.fetch_max(ts, Release);
        self.synced.store(upto, SeqCst);
        // whoever flushed, those that wait for it hear of it from the sync thread
        drop(self.want.lock().unwrap());
        self.wake.notify_one();
    }
    /// The last flush, for a server that stops in good order.
    pub fn close(&self) {
        self.stop.store(true, Relaxed);
        self.sync();
    }
    /// Writes the list anew from what there is.
    pub fn relist(&self) -> io::Result<()> {
        *self.listed.lock().unwrap() = (0, 0);
        let t = self.tail.lock().unwrap();
        let at = (t.seq, t.pushed);
        drop(t);
        self.write_list(Some(at))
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
        let mut b: Vec<u8> = [end.0, end.1].into_iter().chain(seqs).flat_map(u64::to_le_bytes).collect();
        b.extend(hash_bytes(2, &b).to_le_bytes());
        let new = self.dir.join("list.new");
        let mut f = private(&new)?;
        f.write_all(&b)?;
        f.sync_all()?;
        std::fs::rename(&new, self.dir.join("list"))?;
        File::open(&self.dir)?.sync_all()?;
        *listed = end;
        Ok(())
    }
    /// How far the log had got, and the sequence numbers of the segments there must be.
    fn read_list(&self) -> io::Result<((u64, u64), Vec<u64>)> {
        let b = match std::fs::read(self.dir.join("list")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(((0, 0), vec![])),
            b => b?,
        };
        let n = b.len().saturating_sub(8);
        if n < 16 || n % 8 != 0 || hash_bytes(2, &b[..n]) != rd64(&b[n..]) {
            return Err(io::Error::other(format!("the file \"list\" is damaged, and others may be too. {RESTORE}")));
        }
        Ok(((rd64(&b), rd64(&b[8..])), b[16..n].chunks(8).map(rd64).collect()))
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
        let mut told = 0; // a flush before the loop began has to be told too
        while !self.stop.load(Relaxed) {
            let g = self.want.lock().unwrap();
            drop(self.wake.wait_timeout_while(g, Duration::from_millis(100), |w| *w <= self.synced() && self.synced() == told).unwrap());
            if self.synced() < self.written() {
                self.sync();
            }
            // another thread's flush may have been the one that somebody waits for
            let now = self.synced();
            if now != told {
                told = now;
                done();
            }
        }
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
        let _alone = self.reading.write().unwrap();
        self.marks.lock().unwrap().retain(|m| (m.1 / SEG) as usize != slot);
        self.segs[slot].seq.store(0, Release);
        self.segs[slot].entries.store(0, Relaxed);
        self.write_list(None)?;
        std::fs::remove_file(self.path(slot))?;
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
        let find = |seq: u64| self.segs.iter().position(|s| s.seq.load(Acquire) == seq);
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
        self.segs.iter().map(|s| s.seq.load(Acquire)).max().unwrap_or(0)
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
    /// Asks the kernel to read the pages from off on, for a scan about to reach them.
    pub fn prefetch(&self, off: u64, len: usize) {
        let a = off & !4095;
        let len = len.min((SEG - a % SEG) as usize);
        // SAFETY: advice only, inside one slot of the reservation.
        unsafe { libc::madvise(self.addr(a).cast(), len, libc::MADV_WILLNEED) };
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
        let dir = std::env::temp_dir().join(format!("sandpiperdb-log-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let log = Log::open(dir.to_str().unwrap(), None, |_, _, _| {}, |_| {}).unwrap();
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

    /// The last segment may be full to its last byte. The next record then begins a new one.
    #[test]
    fn opens_when_the_last_segment_is_full() {
        let dir = std::env::temp_dir().join(format!("sandpiperdb-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = || {
            let n = std::cell::Cell::new(0);
            let log = Log::open(dir.to_str().unwrap(), None, |_, _, _| n.set(n.get() + 1), |_| {}).unwrap();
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
        drop(log);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A group of records that goes on in a second segment, of which only the beginning has reached the files.
    #[test]
    fn half_a_group_never_happened() {
        let dir = std::env::temp_dir().join(format!("sandpiperdb-half-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let open = |kept: &mut usize| Log::open(dir.to_str().unwrap(), None, |_, _, _| *kept += 1, |_| {}).unwrap();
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

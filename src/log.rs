//! Append-only storage in fixed-size segment files, written and read through one memory map.
//!
//! Segment: 64-byte header, then records. Record: u32 length | kind << 28, u32 collection, u32 record id, u32 checksum,
//! payload padded to 8 bytes. A record is found by its offset: slot * SEG + position in the slot's file. Slots are
//! reused; the sequence number in the header gives the order segments were written in.
//!
//! The file "list" names the segments there must be and how far the log had certainly got. It is replaced when a segment
//! is completed or deleted and when the server stops. The segments left over can't tell by themselves that one is lost.
//!
//! Files are mapped read-only. The part being written is plain memory (the window) lying over its place in the map, so a
//! record can be read at its offset at once. push() writes the window to the file, many records per call, and lays the
//! file back over each full chunk. Writing through the map instead would cost a page fault per page and an interrupt to
//! every core whenever the kernel writes a page back.
use crate::bson::{hash_bytes, rd32, rd64};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Small in crash tests, so that segments fill, get cleaned and are reused quickly.
pub const SEG: u64 = if cfg!(feature = "tiny-segments") { 1 << 20 } else { 64 << 20 };
const SLOTS: usize = 8192; // 512 GB
const SHDR: u64 = 64;
const RHDR: usize = 16;
const RESTORE: &str = "Restore a backup, or delete the file \"list\" to go on without what is lost";
const MAGIC: &[u8; 8] = b"SPDBSEG1";
/// The window grows and shrinks by this much.
const CHUNK: u64 = SEG / 64;
/// Disk space new documents do not get, so that deleting and cleaning up still work on a full disk.
const SPARE: u64 = 2 * SEG;
pub const PUT: u32 = 1;
pub const DEL: u32 = 2;

pub struct Rec<'a> {
    pub kind: u32,
    pub coll: u32,
    pub rid: u32,
    pub data: &'a [u8],
    pub size: u64,
}

/// What the cleaner needs to know about one slot.
#[derive(Default)]
pub struct SegInfo {
    pub seq: AtomicU64, // 0: free
    pub used: AtomicU32,
    pub live: AtomicU32,
    /// Bytes of delete markers, which only the oldest segment can drop.
    pub tomb: AtomicU32,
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
}

/// Bytes from..to of a slot, in the window but not in the file.
struct Part {
    file: Arc<File>,
    slot: usize,
    from: u64,
    to: u64,
    last: bool,
}

pub struct Log {
    dir: PathBuf,
    base: *mut u8,
    tail: Mutex<Tail>,
    pub segs: Box<[SegInfo]>,
    /// Half of the machine's memory: up to here the documents are taken to fit in the file cache.
    roomy: u64,
    /// Total bytes ever appended, how many of them the files have, and how many are on disk.
    written: AtomicU64,
    pushed: AtomicU64,
    push_lock: Mutex<()>,
    synced: AtomicU64,
    sync_lock: Mutex<()>,
    /// How far the file "list" says the log had got: sequence number, position.
    listed: Mutex<(u64, u64)>,
    want: Mutex<u64>,
    wake: Condvar,
    pub stop: AtomicBool,
    pub fsyncs: AtomicU64,
}
// SAFETY: base points to a mapping that lives as long as the process; writes go to unpublished space under `tail`.
unsafe impl Send for Log {}
unsafe impl Sync for Log {}

pub fn padded(n: usize) -> usize {
    n.div_ceil(8) * 8
}
pub fn rec_size(n: usize) -> u64 {
    (RHDR + padded(n)) as u64
}
fn checksum(a: u32, coll: u32, rid: u32, data: &[u8]) -> u32 {
    let h = hash_bytes((a as u64) << 32 | rid as u64, data) ^ (coll as u64).wrapping_mul(0x9E3779B97F4A7C15);
    (h ^ h >> 32) as u32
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
    /// Opens the directory and hands every intact record, oldest first, to `replay`.
    pub fn open(dir: &str, mut replay: impl FnMut(&Log, u64, &Rec)) -> io::Result<Log> {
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
                    return Err(io::Error::other(format!("{} is not a SandpiperDB segment", path.display())));
                }
                std::fs::remove_file(&path)?; // created just before a crash, never used
                continue;
            }
            taken[slot] = true;
            // sequence -> slot, file, length, end of the previous segment, whether that one was safely on disk
            found.insert(rd64(&h[8..]), (slot, file, len, rd64(&h[16..]), h[40] == 1));
        }
        let segs = (0..SLOTS).map(|_| SegInfo::default()).collect();
        let mut log = Log {
            roomy: crate::work::machine() / 2,
            dir,
            base: base.cast(),
            tail: Mutex::new(Tail { slot: 0, seq: 0, pos: SEG, alloc: 0, file: Arc::new(File::open("/dev/null")?), free: vec![], next_slot: 0, window: SEG, pushed: SEG, left: vec![], sealed: vec![], dir_dirty: false }),
            segs,
            written: AtomicU64::new(0),
            pushed: AtomicU64::new(0),
            push_lock: Mutex::new(()),
            synced: AtomicU64::new(0),
            sync_lock: Mutex::new(()),
            listed: Mutex::new((0, 0)),
            want: Mutex::new(0),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            fsyncs: AtomicU64::new(0),
        };
        let (end, listed) = log.read_list()?;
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
        let mut last = None;
        for (i, seq) in seqs.iter().enumerate() {
            let Some((slot, file, len, _, _)) = found.remove(seq) else { break };
            log.map(slot, &file, 0, SEG)?;
            log.segs[slot].seq.store(*seq, Relaxed);
            let mut pos = SHDR;
            while let Some(r) = log.valid(slot, pos, len) {
                let off = slot as u64 * SEG + pos;
                log.segs[slot].used.store((pos + r.size) as u32, Relaxed);
                replay(&log, off, &r);
                pos += r.size;
            }
            log.segs[slot].used.store(pos as u32, Relaxed);
            let is_last = i + 1 == seqs.len();
            if !is_last {
                let next = found.get(&(seq + 1));
                let (want, safe) = next.map_or((len, true), |n| (n.3, n.4));
                if pos != want {
                    if safe {
                        return Err(io::Error::other(format!("segment {slot:05}.seg is damaged at byte {pos} of {want}; restore it from a backup")));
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
            last = Some((slot, *seq, pos, file));
            if found.is_empty() {
                break;
            }
        }
        if last.is_none() {
            reached(0, 0)?;
        }
        let t = log.tail.get_mut().unwrap();
        t.next_slot = taken.iter().rposition(|&x| x).map_or(0, |i| i + 1);
        t.free = (0..t.next_slot).filter(|&i| !taken[i]).map(|i| i as u32).collect();
        if let Some((slot, seq, pos, file)) = last {
            (t.slot, t.seq, t.pos, t.alloc, t.file) = (slot, seq, pos, pos, Arc::new(file));
            t.file.sync_all()?;
            // the window starts at the chunk the next record goes to, with what the file has of it
            let from = pos / CHUNK * CHUNK;
            let have = log.bytes(slot, from, pos).to_vec();
            log.lay(slot, from, SEG.min(from + CHUNK))?;
            // SAFETY: just laid there, and nobody else has the log yet.
            unsafe { std::ptr::copy_nonoverlapping(have.as_ptr(), log.addr(slot as u64 * SEG + from), have.len()) };
            let t = log.tail.get_mut().unwrap();
            (t.window, t.pushed) = (SEG.min(from + CHUNK), pos);
        }
        Ok(log)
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
            if self.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).count() as u64 * SEG > self.roomy {
                libc::madvise(at, n, libc::MADV_RANDOM);
            }
        }
        Ok(())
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
        if a == 0 || pos + size > len {
            return None;
        }
        let r = self.rec(slot as u64 * SEG + pos);
        (checksum(a, r.coll, r.rid, r.data) == rd32(&h[12..])).then_some(r)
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
            Rec { kind: a >> 28, coll: rd32(&h[4..]), rid: rd32(&h[8..]), data: std::slice::from_raw_parts(p.add(RHDR), n), size: rec_size(n) }
        }
    }
    /// Has the processor fetch the start of a record that is needed soon.
    #[inline]
    pub fn soon(&self, off: u64) {
        (0..4).for_each(|i| prefetch(self.addr(off).wrapping_add(i * 64)));
    }
    pub fn info(&self, off: u64) -> &SegInfo {
        &self.segs[(off / SEG) as usize]
    }

    /// Appends a record and returns its offset. It is visible to every thread at once and on disk after the next sync.
    pub fn put(&self, kind: u32, coll: u32, rid: u32, data: &[u8]) -> io::Result<u64> {
        self.append(kind, coll, rid, data, kind == DEL)
    }
    /// put() for the cleaner, which frees more than it writes and may use the spare space.
    pub fn keep(&self, kind: u32, coll: u32, rid: u32, data: &[u8]) -> io::Result<u64> {
        self.append(kind, coll, rid, data, true)
    }
    fn append(&self, kind: u32, coll: u32, rid: u32, data: &[u8], spare: bool) -> io::Result<u64> {
        let a = data.len() as u32 | kind << 28;
        let sum = checksum(a, coll, rid, data);
        let size = rec_size(data.len());
        if size > SEG - SHDR {
            return Err(io::Error::from_raw_os_error(libc::EFBIG)); // only with segments made tiny for tests
        }
        let mut t = self.tail.lock().unwrap();
        if t.pos + size > SEG {
            if !spare && self.tight() {
                return Err(io::Error::from_raw_os_error(libc::ENOSPC));
            }
            self.roll(&mut t)?;
        }
        if t.pos + size > t.alloc {
            if !spare && self.tight() {
                return Err(io::Error::from_raw_os_error(libc::ENOSPC));
            }
            self.extend(&mut t, size)?;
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
            std::ptr::copy_nonoverlapping(data.as_ptr(), p.add(RHDR), data.len());
            let mut h = [0u8; RHDR];
            h[..4].copy_from_slice(&a.to_le_bytes());
            h[4..8].copy_from_slice(&coll.to_le_bytes());
            h[8..12].copy_from_slice(&rid.to_le_bytes());
            h[12..].copy_from_slice(&sum.to_le_bytes());
            std::ptr::copy_nonoverlapping(h.as_ptr(), p, RHDR);
        }
        t.pos += size;
        let s = &self.segs[t.slot];
        s.used.store(t.pos as u32, Relaxed);
        if kind == PUT { &s.live } else { &s.tomb }.fetch_add(size as u32, Relaxed);
        self.written.fetch_add(size, Release);
        Ok(off)
    }
    /// Marks the record at off as superseded.
    pub fn dead(&self, off: u64) {
        self.info(off).live.fetch_sub(self.rec(off).size as u32, Relaxed);
    }
    /// Is the disk so full that only the spare space is left?
    pub fn tight(&self) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(p) = std::ffi::CString::new(self.dir.as_os_str().as_bytes()) else { return false };
        // SAFETY: a plain C struct filled in by the call.
        unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(p.as_ptr(), &mut s) != 0 {
                return false;
            }
            let b = s.f_frsize as u64;
            (s.f_bavail as u64 * b) < SPARE.min(s.f_blocks as u64 * b / 4)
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
        let _one = self.push_lock.lock().unwrap();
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
    }
    pub fn synced(&self) -> u64 {
        self.synced.load(Acquire)
    }
    /// Puts everything written so far on disk. A failed flush ends the process: the data's state is unknown after it.
    pub fn sync(&self) {
        let _one = self.sync_lock.lock().unwrap();
        let (sealed, active, dir, upto, at) = loop {
            self.push();
            let _still = self.push_lock.lock().unwrap();
            let mut t = self.tail.lock().unwrap();
            if !t.left.is_empty() {
                continue; // a segment filled up since the push
            }
            break (std::mem::take(&mut t.sealed), t.file.clone(), std::mem::take(&mut t.dir_dirty), self.pushed.load(Acquire), (t.seq, t.pos))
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
                File::open(&self.dir)?.sync_all()?;
            }
            active.sync_data()?;
            if mark {
                self.write_list(Some(at))?;
            }
            Ok(())
        };
        if let Err(e) = run() {
            eprintln!("fatal: flushing to disk failed: {e}");
            std::process::abort();
        }
        self.fsyncs.fetch_add(1, Relaxed);
        self.synced.store(upto, Release);
    }
    /// The last flush, for a server that stops in good order.
    pub fn close(&self) {
        self.stop.store(true, Relaxed);
        self.sync();
    }
    /// Replaces the list on disk. Everything before `end` (sequence number, position) must be on disk already.
    fn write_list(&self, end: Option<(u64, u64)>) -> io::Result<()> {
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
    /// Flushes when asked, and every 100 ms anyway. `done` runs after each asked-for flush.
    pub fn sync_loop(&self, done: impl Fn()) {
        while !self.stop.load(Relaxed) {
            let g = self.want.lock().unwrap();
            if *g <= self.synced() {
                drop(self.wake.wait_timeout_while(g, Duration::from_millis(100), |w| *w <= self.synced()).unwrap());
            } else {
                drop(g);
            }
            if self.synced() < self.written() {
                self.sync();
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
        self.segs[slot].seq.store(0, Release);
        self.write_list(None)?;
        std::fs::remove_file(self.path(slot))?;
        // SAFETY: puts plain reserved address space back in place of the file.
        unsafe {
            let at = self.addr(slot as u64 * SEG).cast();
            if libc::mmap(at, SEG as usize, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED, -1, 0) == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
        }
        self.tail.lock().unwrap().free.push(slot as u32);
        Ok(())
    }
    /// Asks the kernel to read the pages from off on, for a scan about to reach them.
    pub fn prefetch(&self, off: u64, len: usize) {
        let a = off & !4095;
        let len = len.min((SEG - a % SEG) as usize);
        // SAFETY: advice only, inside one slot of the reservation.
        unsafe { libc::madvise(self.addr(a).cast(), len, libc::MADV_WILLNEED) };
    }
    /// (bytes in files, bytes of live documents)
    pub fn usage(&self) -> (u64, u64) {
        self.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).fold((0, 0), |(u, l), s| (u + s.used.load(Relaxed) as u64, l + s.live.load(Relaxed) as u64))
    }
}

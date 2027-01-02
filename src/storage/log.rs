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
//! The file "reached" says the same after each flush, so that a start after a crash can tell a write that was cut short, which nobody
//! was told of, from damage in what had been on disk. It is written in place and never flushed itself: an older one only knows less.
//! It goes when the server stops in good order. A member of a replica set says in "replset" that it knows this file (list::MINDS).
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

mod append;
mod copies;
mod flush;
mod history;
mod known;
mod list;
mod map;
mod memory;
mod pack;
mod packed;
mod patch;
mod record;
mod recover;
mod salvage;
mod shrink;
pub mod splice;
#[cfg(unix)]
mod signal;
mod strips;
#[cfg(test)]
mod tests;
mod window;
pub use append::{Hashed, WAVERS, in_term};
pub use list::{MINDS, forget_others, minds_reached};
pub use history::{Point, Points, Snap};
pub use known::sign;
pub use map::place_of;
pub use memory::{Asked, ago, ask, fetch, in_memory, millis, miss, missed, paced, urgent};
pub use packed::alone;
pub use patch::{LEAST, Patched, Tells, over_any};
pub use record::{Place, Rec, Stamp, rec_size};
pub use recover::{readable, settle, unsure};
pub use salvage::{Bad, Found, Salvage};
pub use shrink::Which;
pub use splice::Edit;
pub use strips::{Strip, Vals};
use append::Tail;
use crate::base::sys;
use crate::base::lock::Mutex;
use flush::Asks;
use map::{MAPPED, MAPPED_SLOTS, reserve};
use packed::{PACKED, Packs, SHARED, STREAMS};
use patch::{PATCHED, Patches, RESIZED, UNDOING};
use record::NEVER;
use std::io;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, RwLock};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering::*};
use std::time::{Duration, Instant};

/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    packed::forked();
    #[cfg(unix)]
    signal::forked();
}
/// Names a place in the log for whoever reads that it can't be read.
#[cfg(feature = "embed")]
fn unreadable(off: u64) -> String {
    format!("the data file {:05}.seg cannot be read at byte {}", off / SEG, off % SEG)
}
/// Small in crash tests, so that segments fill, get cleaned and are reused quickly.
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
const FEATURES: u32 = PACKED | PATCHED | SHARED | RESIZED | UNDOING | STREAMS;
/// The window grows and shrinks by this much.
const CHUNK: u64 = if SEG / 128 > sys::PAGE as u64 { SEG / 128 } else { sys::PAGE as u64 };
/// So much in a second or less, and a segment gets all of its room.
const RUSH: u64 = 2 << 20;
/// Disk space new documents do not get, so that deleting and cleaning up still work on a full disk.
pub const SPARE: u64 = 2 * SEG;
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
    /// This start has taken its file for what it was, and nobody has looked through it since. Whoever shows documents of it checks each.
    unsure: AtomicBool,
    /// Someone has read such documents, so that it is worth checking all of it soon.
    asked: AtomicBool,
}
/// Parts of the map that are to be read from the disk: addresses and lengths.
pub type Want = Vec<(usize, usize)>;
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
    /// There is address space for so many segments: [SLOTS], or fewer where the system gives less.
    slots: usize,
    /// Those segments whose files are compressed.
    packs: Arc<Packs>,
    patches: Arc<Patches>,
    /// The memory in front of the newest segment's file.
    window: window::Window,
    tail: Apart<Mutex<Tail>>,
    pub segs: Arc<[SegInfo]>,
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
    /// Held by who makes a compressed file, of which there is one at a time for a segment.
    making: Mutex<()>,
    /// The slots whose segments have a compressed copy. See copies.rs.
    copies: Mutex<HashSet<usize>>,
    /// How far the file "list" says the log had got: sequence number, position.
    listed: Mutex<(u64, u64)>,
    /// How far it can say so by now. See owe().
    owed: Mutex<Option<(u64, u64)>>,
    /// There is such a file.
    has_list: AtomicBool,
    /// The file "reached", once something has been flushed.
    reached: Mutex<Option<File>>,
    /// What it says, and the checksum of the file "list" that it belongs to.
    reached_at: Mutex<(u64, u64)>,
    list_sum: AtomicU64,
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
    /// They also know records that say how to take a change back.
    undo: AtomicBool,
    /// See may_reach().
    reach: AtomicU64,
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
        crate::base::fail::unwatch(self.base);
        self.packs.close();
        // SAFETY: the mapping that open() made. What was read from it was borrowed from this log.
        unsafe { sys::unmap(self.base, SEG as usize * self.slots) };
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
        let segs: Arc<[SegInfo]> = (0..SLOTS).map(|_| SegInfo::default()).collect();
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
            packs: Packs::new(base as usize, slots, patches.clone(), segs.clone()),
            patches,
            window: Default::default(),
            tail: Apart(Mutex::new(Tail { slot: 0, seq: 0, pos: SEG, alloc: 0, extended: (Instant::now(), 0), rushed: false, file: Arc::new(sys::no_file()?), free: vec![], next_slot: 0, window: SEG, pushed: SEG, left: vec![], filled: 0, sealed: vec![], dir_dirty: false, last: NEVER, since: 0, clock: 0, writing: None, pushed_ts: 0, group: false, unmarked: 0, old: false, patched: false, patching: false, undoing: (false, false) })),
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
            making: Mutex::default(),
            copies: Mutex::default(),
            listed: Mutex::new((0, 0)),
            owed: Mutex::new(None),
            has_list: AtomicBool::new(false),
            reached: Mutex::new(None),
            reached_at: Mutex::default(),
            list_sum: AtomicU64::new(0),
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
            undo: AtomicBool::new(false),
            reach: AtomicU64::new(8),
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
    /// Marks the record at off as superseded. One whose length may not be right counts for next to nothing, or others would seem to be gone with it:
    /// the cleaner looks whether anything is left, see Db::unused().
    pub fn dead(&self, off: u64) {
        let size = match self.fitting(off) {
            Some(r) => r.size,
            None => self.step(off).filter(|r| self.goes_on(off, r)).map_or(RHDR as u64, |r| r.size),
        };
        self.dead_by(off, size);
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
        self.short_of(1, more)
    }
    /// The same for whoever may use the spare space, but for one part in so many.
    fn short_of(&self, part: u64, more: u64) -> bool {
        let short = |taken: u64| sys::disk(&self.dir).is_some_and(|(all, _, free)| free < SPARE.min(all / 4) / part + more + taken);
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
    /// (bytes in files, bytes of live documents)
    pub fn usage(&self, but: &[usize]) -> (u64, u64) {
        self.segs.iter().enumerate().filter(|(i, s)| s.seq.load(Relaxed) != 0 && !but.contains(i)).fold((0, 0), |(u, l), (_, s)| (u + s.used.load(Relaxed) as u64, l + s.live.load(Relaxed) as u64))
    }
}

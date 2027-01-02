//! How records come to the end of the log, one by one or in groups, and how the next segment is begun.
use crate::base::{fail, sys};
use crate::base::err::{INTERNAL_ERROR, Res, err};
use crate::base::sys::{FileExt, private};
use crate::types::bson::hash_bytes;
use std::io;
use std::fs::File;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};
use super::{CHUNK, DEL, FORMAT, LOCAL, Log, MAGIC, MARK, NOTE, OP, PART, PATCH, PUT, Part, RHDR, RUSH, SEG, SHDR, SLOTS, STAMP};
use super::memory::millis;
use super::patch::{PATCHED, RESIZED, UNDOING};
use crate::storage::oplog::UNDO;
use super::record::{Place, Rec, Stamp, chained, checksum_of, fold, rec_size, seed, sum_before, sum_extras, sum_stamp};
use std::sync::atomic::Ordering::*;

/// So many milliseconds the time that goes with a record may be older than that of the one before. It gets that one's then.
pub const WAVERS: i64 = 5000;
pub(super) struct Tail {
    pub(super) slot: usize,
    pub(super) seq: u64,
    pub(super) pos: u64,
    pub(super) alloc: u64,
    /// When it last got more room, and how much had been written by then.
    pub(super) extended: (Instant, u64),
    /// It got all there is, because much came at once.
    pub(super) rushed: bool,
    pub(super) file: Arc<File>,
    pub(super) free: Vec<u32>,
    pub(super) next_slot: usize,
    /// End of the window; from here on the map shows nothing. In front of it lies what push() has yet to write.
    pub(super) window: u64,
    /// Where in the active segment the next push() starts.
    pub(super) pushed: u64,
    /// Ends of sealed segments that push() has yet to write.
    pub(super) left: Vec<Part>,
    /// Up to here the active segment's file has been written once, with zeros behind the records. Its room may reach further.
    pub(super) filled: u64,
    /// Sealed segments not yet on disk: slot, file, and the file that follows.
    pub(super) sealed: Vec<(usize, Arc<File>, Arc<File>)>,
    pub(super) dir_dirty: bool,
    /// The newest record's optime, wall clock and term.
    pub(super) last: Stamp,
    /// The first optime of that term, as far as known.
    pub(super) since: u64,
    /// The newest cluster time heard of or given out.
    pub(super) clock: u64,
    /// The term this member writes in, or None while it may not: only a primary takes writes.
    pub(super) writing: Option<u32>,
    /// Everything up to this optime is in the files.
    pub(super) pushed_ts: u64,
    /// A group is being written.
    pub(super) group: bool,
    /// Bytes written since the last mark.
    pub(super) unmarked: u64,
    /// The active segment is of an older format, so the next record begins a new one.
    pub(super) old: bool,
    /// It may hold patches.
    pub(super) patched: bool,
    /// There were some since it began, or one is about to come: the next one may hold them, too.
    pub(super) patching: bool,
    /// The same two for records that say how to take a change back.
    pub(super) undoing: (bool, bool),
    /// The same for records that say of users and roles only which have changed.
    pub(super) naming: (bool, bool),
}
thread_local!(static ONLY: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) });
/// Writes that count only if they come to be in this term: in a later one they fail, as on a member that is not primary any more. What they say was
/// worked out while this member was the one to decide, and another may have decided since.
pub fn in_term<T>(term: u32, f: impl FnOnce() -> T) -> T {
    let before = ONLY.replace(Some(term));
    let r = f();
    ONLY.set(before);
    r
}
impl Tail {
    /// The stamp for the next record, or the first of n that will follow each other.
    pub(super) fn next(&mut self, n: u32) -> Res<Stamp> {
        let Some(term) = self.writing.filter(|t| ONLY.get().is_none_or(|o| o == *t)) else { return err(crate::base::err::NOT_PRIMARY, "not primary") };
        let past = (self.last.ts.max(self.clock) >> 32) as i64 * 1000;
        let ts = ((crate::base::clock::for_log(past) / 1000) as u64).wrapping_shl(32).max(self.last.ts.max(self.clock)).checked_add(1);
        let Some((ts, end)) = ts.and_then(|ts| Some((ts, ts.checked_add(n as u64)? - 1))) else { return err(crate::base::err::OVERFLOW, "there is no cluster time left for another record") };
        self.clock = end;
        // A few seconds back are what two servers differ by. More says that the clock was ahead, and then it must not stay so: a restore asks for
        // moments by it. (backups/moment.rs knows that it may go back.) It is the time of the machine even while the optimes don't believe that
        let now = crate::base::clock::now_ms();
        let wall = if self.last.wall - now <= WAVERS { now.max(self.last.wall) } else { now };
        Ok(Stamp { ts, wall, term, flags: 0 })
    }
}
/// A segment may have records that say of users and roles only which have changed. Older programs would pass over that, and go on with users
/// that are gone and passwords that are old. (32 is STREAMS, see packed.rs)
pub(super) const NAMING: u32 = 64;
/// The most that the data of one record may have, with what is written beside it.
pub const MOST: usize = (SEG - SHDR) as usize - 4096;
/// A record about to be written.
pub(super) struct New<'a> {
    pub(super) kind: u32,
    pub(super) coll: u32,
    pub(super) rid: u32,
    pub(super) data: &'a [u8],
    pub(super) op: Option<(&'a [u8], Stamp)>,
    pub(super) hashed: Hashed,
}
/// The hash of a record's data, if someone has worked it out already, and the record id for which: see [Log::hash_ahead].
pub type Hashed = Option<(u32, u64)>;
impl New<'_> {
    fn head(&self) -> u32 {
        let n = self.data.len() + self.op.map_or(0, |(e, _)| e.len() + STAMP);
        n as u32 | (self.kind | if self.op.is_some() { OP } else { 0 }) << 28
    }
    /// The checksum of everything but the stamp, worked out before the log is locked.
    pub(super) fn sum(&self) -> u32 {
        let h = self.hashed.filter(|h| h.0 == self.rid).map(|h| h.1);
        debug_assert!(h.is_none_or(|h| h == hash_bytes(seed(self.head(), self.rid), self.data)));
        let h = h.unwrap_or_else(|| hash_bytes(seed(self.head(), self.rid), self.data));
        checksum_of(fold, h, self.coll) ^ self.op.map_or(0, |(e, _)| sum_extras(fold, e))
    }
    /// Does it say how to take the change back?
    pub(super) fn undoes(&self) -> bool {
        self.op.is_some_and(|(_, s)| s.flags & UNDO != 0)
    }
    /// Does it say of users and roles only which have changed?
    pub(super) fn names(&self) -> bool {
        self.kind & 3 == NOTE && self.op.is_some() && crate::storage::people::tells_some(self.data)
    }
    pub(super) fn stamp(&mut self, s: Stamp) {
        if let Some((_, own)) = &mut self.op {
            *own = Stamp { flags: own.flags, ..s };
        }
    }
}
/// The records of one transaction on their way into the log, which stays locked meanwhile.
pub struct Group<'a> {
    log: &'a Log,
    t: MutexGuard<'a, Tail>,
    /// None on a server that is in no replica set: its records have no trailers.
    first: Option<Stamp>,
    /// The optime at which the whole group takes effect.
    pub last: u64,
    open: bool,
}
impl Group<'_> {
    /// Adds a record to the oplog entry with this number. The last record is the one that makes the group count.
    pub fn put(&mut self, kind: u32, coll: u32, rid: u32, data: &[u8], entry: u32, flags: u32, extras: &[u8], last: bool) -> Place {
        let mut new = New { hashed: None, kind: kind | if last { 0 } else { PART }, coll, rid, data, op: self.first.map(|s| (extras, Stamp { flags, ..s })) };
        let sum = new.sum();
        if let Some(s) = self.first {
            new.stamp(Stamp { ts: s.ts + entry as u64, ..s });
        }
        self.t.group = self.open;
        self.open = true;
        match self.log.append(&mut self.t, &new, sum, true) {
            Ok(p) => {
                self.t.group = !last;
                if self.first.is_none() {
                    return p;
                }
                Place { ts: self.last, keep: self.log.oldest.load(Relaxed) < self.last, ..p }
            }
            Err(e) => {
                // half a group cannot be taken back once parts of it may be in the files
                fail::stop(format_args!("writing a transaction failed: {}", e.msg))
            }
        }
    }
}
/// May the record use the spare space? Without it nobody could make room on a full disk.
fn makes_room(kind: u32, data: &[u8]) -> bool {
    kind == DEL || kind == NOTE && crate::storage::oplog::only_drops(data)
}
impl Log {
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
    pub(super) fn put_op(&self, kind: u32, coll: u32, rid: u32, data: &[u8], flags: u32, extras: &[u8]) -> Res<Place> {
        let mut new = New { hashed: None, kind, coll, rid, data, op: Some((extras, Stamp { ts: 0, wall: 0, term: 0, flags })) };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        let s = t.next(1)?;
        new.stamp(s);
        let p = self.append(&mut t, &new, sum, makes_room(kind, data))?;
        crate::storage::oplog::wrote(p.ts, flags);
        Ok(p)
    }
    /// The first record of a new primary. It may use the spare space: without it nobody could delete anything on a full disk.
    pub fn reign(&self, data: &[u8]) -> Res<Place> {
        let mut new = New { hashed: None, kind: NOTE, coll: 0, rid: 0, data, op: Some((&[], Stamp { ts: 0, wall: 0, term: 0, flags: crate::storage::oplog::COMMAND as u32 })) };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        new.stamp(t.next(1)?);
        self.append(&mut t, &new, sum, true)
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
    /// `deletes`: there is nothing but deletes and drops in it, so it may use the spare space.
    pub fn group(&self, size: u64, entries: u32, deletes: bool) -> Res<Group<'_>> {
        let mut t = self.tail.lock().unwrap();
        self.fits(&mut t, size, deletes)?;
        let first = if self.replicated() { Some(t.next(entries)?) } else { None };
        Ok(Group { log: self, last: first.map_or(t.last.ts, |s| s.ts + entries as u64 - 1), first, t, open: false })
    }
    /// Refuses a group of records for which the disk has no room, as it can't be broken off once it has begun.
    fn fits(&self, t: &mut Tail, size: u64, deletes: bool) -> Res<()> {
        if !self.tight_for(size) {
            return Ok(());
        }
        if !deletes || size > SEG - SHDR {
            return Err(sys::disk_full().into());
        }
        let next = t.old || t.pos + size > SEG;
        if !next && t.pos + size <= t.alloc {
            return Ok(());
        }
        // Half of the spare space stays for the cleaner, or what is deleted would never be free.
        if self.short_of(2, size) {
            return Err(sys::disk_full().into());
        }
        fail::check()?;
        if self.gone() {
            return Err(self.lost());
        }
        // others take of it too, so the group gets its room now, all in one segment
        if next {
            self.roll(t)?;
        }
        self.more_room(t, size)
    }
    /// Appends a record as another member wrote it, trailer and all. Its optime must be newer than any here.
    pub fn copy(&self, r: &Rec) -> Res<Place> {
        let mut t = self.tail.lock().unwrap();
        self.copy_to(&mut t, r, false, makes_room(r.kind, r.data))
    }
    /// The same for a group of records, which gets here as a whole or not at all.
    pub fn copy_all(&self, g: &[Rec]) -> Res<Vec<Place>> {
        let mut t = self.tail.lock().unwrap();
        let deletes = g.iter().all(|r| makes_room(r.kind, r.data));
        self.fits(&mut t, g.iter().map(|r| r.size).sum(), deletes)?;
        let last = g.last().and_then(|r| r.stamp()).map_or(0, |s| s.ts);
        let mut out = Vec::with_capacity(g.len());
        for (i, r) in g.iter().enumerate() {
            match self.copy_to(&mut t, r, i > 0, i > 0 || deletes) {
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
    pub(super) fn follows(&self, t: &Tail, s: &Stamp, inside: bool) -> Res<()> {
        if t.writing.is_some() {
            return err(crate::base::err::NOT_PRIMARY, "this member writes its own records now");
        }
        if s.ts < t.last.ts || s.ts == t.last.ts && !inside {
            return err(INTERNAL_ERROR, "a record from another member is older than what is here");
        }
        Ok(())
    }
    fn copy_to(&self, t: &mut Tail, r: &Rec, inside: bool, spare: bool) -> Res<Place> {
        let Some(stamp) = r.stamp() else { return err(INTERNAL_ERROR, "a record from another member has no optime") };
        self.follows(t, &stamp, inside)?;
        let new = New { hashed: None, kind: r.kind | if r.part { PART } else { 0 }, coll: r.coll, rid: r.rid, data: r.data, op: Some((r.extras(), stamp)) };
        let sum = new.sum();
        t.group = inside;
        let p = self.append(t, &new, sum, spare)?;
        t.group = r.part;
        t.clock = t.clock.max(stamp.ts);
        Ok(p)
    }
    pub(super) fn append(&self, t: &mut Tail, new: &New, sum: u32, spare: bool) -> Res<Place> {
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
        let names = new.names();
        t.undoing.1 |= new.undoes(); // the next one may hold such records too, whenever it begins
        t.naming.1 |= names;
        let next = t.old || t.pos + size > SEG || new.undoes() && !t.undoing.0 || names && !t.naming.0;
        if (next || t.pos + size > t.alloc) && !spare && self.tight() {
            return Err(sys::disk_full().into());
        }
        if next {
            self.roll(t)?;
            t.undoing.1 |= new.undoes();
            t.naming.1 |= names;
        }
        self.more_room(t, size)?;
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
        if new.kind & 3 != NOTE {
            crate::base::work::changed();
        }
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
        crate::base::clock::logged(s.ts);
        self.ts.store(s.ts, Release);
        Ok(Place { off, ts: s.ts, keep: self.oldest.load(Relaxed) < s.ts })
    }
    /// How long the file of a segment gets for a record of `size` bytes at `pos`.
    pub(super) fn enough(pos: u64, size: u64) -> u64 {
        (pos + size.max(pos.clamp(256 << 10, 8 << 20))).next_multiple_of(sys::GRAIN).min(SEG)
    }
    /// Sees to it that the active segment's file has room for `size` more bytes.
    fn more_room(&self, t: &mut Tail, size: u64) -> Res<()> {
        if t.pos + size > t.alloc {
            self.extend(t, size)?;
            self.room.store(self.written() + t.alloc - t.pos, Relaxed);
        }
        Ok(())
    }
    fn extend(&self, t: &mut Tail, size: u64) -> io::Result<()> {
        let mut want = Self::enough(t.pos, size);
        // While data is being flushed this can take long, and all who write wait. When much comes at once, it is done once a segment.
        let (since, before) = std::mem::replace(&mut t.extended, (Instant::now(), self.written()));
        if t.extended.1 - before >= RUSH && since.elapsed() < Duration::from_secs(1) && !sys::DIRECT && !self.tight_for(SEG) {
            t.rushed = want < SEG;
            want = SEG;
        }
        if let Err(e) = self.while_held(|| sys::reserve_room(&t.file, t.alloc, want)) {
            // on a full disk there may still be enough for this one, which perhaps makes room
            let least = (t.pos + size).next_multiple_of(sys::GRAIN).min(SEG);
            if !sys::no_space(&e) || least >= want {
                return Err(e);
            }
            want = least;
            self.while_held(|| sys::reserve_room(&t.file, t.alloc, want))?;
        }
        if sys::DIRECT {
            self.map_to_write(t.slot, &t.file, t.alloc, want)?;
        }
        self.uncounted.as_ref().inspect(|u| _ = u.fetch_add(want - t.alloc, Relaxed));
        t.alloc = want;
        Ok(())
    }
    /// Does something with the files while the end of the log is locked, and notes since when.
    pub(super) fn while_held<T>(&self, f: impl FnOnce() -> T) -> T {
        self.holding.store(millis(), Relaxed);
        let r = f();
        self.holding.store(0, Relaxed);
        r
    }
    /// Seals the current segment and starts the next one.
    pub(super) fn roll(&self, t: &mut Tail) -> io::Result<()> {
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
        h[26..30].copy_from_slice(&(if t.patching { PATCHED | RESIZED } else { 0 } | if t.undoing.1 { UNDOING } else { 0 } | if t.naming.1 { NAMING } else { 0 }).to_le_bytes());
        h[30] = self.has_list.load(Relaxed) as u8;
        h[48..56].copy_from_slice(&t.last.ts.to_le_bytes());
        h[56..60].copy_from_slice(&t.last.term.to_le_bytes());
        let sum = sum_before(&h);
        h[60..].copy_from_slice(&sum.to_le_bytes());
        let sum = hash_bytes(1, &h[8..32]);
        h[32..40].copy_from_slice(&sum.to_le_bytes());
        file.write_all_at(&h, 0)?;
        // (the header has to reach the disk before any record: see `push_with`. Who reads would wait for that here)
        if sys::DIRECT {
            file.sync_data()?;
        }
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
        t.undoing = (t.undoing.1, false);
        t.naming = (t.naming.1, false);
        self.measure();
        Ok(())
    }
    /// Ends the newest segment, so that the cleaner can go to work on it.
    pub fn turn(&self) -> Res<()> {
        Ok(self.roll(&mut self.tail.lock().unwrap())?)
    }
}

//! A record: how it lies in a segment, and the checksum that covers it.
use crate::base::err::{INTERNAL_ERROR, Res, err};
use crate::base::work;
use crate::types::bson::{get, hash_bytes, rd32, rd64, validate};
use super::{DEL, Log, OP, PART, PATCH, PUT, RHDR, SEG, STAMP, SegInfo, splice};
use std::sync::atomic::Ordering::*;

/// An empty document, in place of one that can't be read.
const NOTHING: &[u8] = &[5, 0, 0, 0, 0];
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
    /// Refuses a record that another server has sent if what is in it cannot be read. Its checksum only shows that it is what they sent.
    pub fn sound(&self) -> Res<()> {
        let doc = |d: &[u8]| validate(d).is_ok_and(|v| v.len() == d.len());
        let fine = match self.kind {
            PUT => doc(self.data) && get(self.data, b"_id").is_some(),
            DEL => self.data.is_empty() || doc(self.data) && get(self.data, b"_id").is_some(),
            PATCH => splice::Steps::read(self.data).is_some(),
            _ => self.data.is_empty() || doc(self.data),
        };
        if fine { Ok(()) } else { err(INTERNAL_ERROR, format!("a record from another member cannot be read (kind {}, collection {}, record {})", self.kind, self.coll, self.rid)) }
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
#[derive(Clone, Copy, Debug, Default)]
pub struct Stamp {
    pub ts: u64,
    pub wall: i64,
    pub term: u32,
    pub flags: u32,
}
pub(super) const NEVER: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };
impl Stamp {
    pub(super) fn bytes(&self) -> [u8; STAMP] {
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
pub fn padded(n: usize) -> usize {
    n.div_ceil(8) * 8
}
pub fn rec_size(n: usize) -> u64 {
    (RHDR + padded(n)) as u64
}
pub(super) type Fold = fn(u64) -> u32;
pub(super) fn checksum(fold: Fold, a: u32, coll: u32, rid: u32, data: &[u8]) -> u32 {
    checksum_of(fold, hash_bytes(seed(a, rid), data), coll)
}
pub(super) fn seed(head: u32, rid: u32) -> u64 {
    (head as u64) << 32 | rid as u64
}
pub(super) fn checksum_of(fold: Fold, h: u64, coll: u32) -> u32 {
    fold(h ^ (coll as u64).wrapping_mul(K))
}
const K: u64 = 0x9E3779B97F4A7C15;
/// Makes 32 bits of a hash, each of which depends on all of its bits.
pub(super) fn fold(h: u64) -> u32 {
    (h.wrapping_mul(K) >> 32) as u32
}
/// The same up to format 1. It undoes the last step of hash_bytes(), and what is left does not depend on the upper half of the last
/// 8 bytes: a change there goes unnoticed.
pub(super) fn fold_1(h: u64) -> u32 {
    (h ^ h >> 32) as u32
}
/// The checksum of a record with this data, and with its trailer if it has one.
fn whole_sum(fold: Fold, a: u32, r: &Rec, data: &[u8]) -> u32 {
    let sum = checksum(fold, a, r.coll, r.rid, data);
    r.stamp().map_or(sum, |s| sum ^ sum_extras(fold, r.extras()) ^ sum_stamp(fold, &s.bytes()))
}
/// The chain of a segment with one more record.
pub(super) fn chained(chain: u64, sum: u32) -> u64 {
    let h = (chain ^ sum as u64).wrapping_add(1).wrapping_mul(K);
    h ^ h >> 32
}
pub(super) fn sum_extras(fold: Fold, e: &[u8]) -> u32 {
    fold(hash_bytes(2, e))
}
pub(super) fn sum_stamp(fold: Fold, s: &[u8; STAMP]) -> u32 {
    fold(hash_bytes(3, s))
}
/// The checksum of a header's last part, the same in all formats. Its 12 bytes end in the lower half that fold_1() does cover.
pub(super) fn sum_before(h: &[u8]) -> u32 {
    fold_1(hash_bytes(4, &h[48..60]))
}
impl Log {
    /// The format of a segment whose file is mapped, and whose header is intact.
    pub(super) fn format(&self, slot: usize) -> u8 {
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
        let r = self.rec_as_is(slot as u64 * SEG + pos);
        (a >> 28 & OP == 0 || r.tail.len() >= STAMP).then_some(r)
    }
    /// The record at pos when it is whole and its checksum holds.
    pub(super) fn valid(&self, slot: usize, pos: u64, len: u64) -> Option<Rec<'_>> {
        self.valid_by(self.fold_of(slot), slot, pos, len)
    }
    fn fold_of(&self, slot: usize) -> Fold {
        let old = match self.segs[slot].sums.load(Relaxed) {
            0 => self.format(slot) < 2,
            n => n == 1,
        };
        if old { fold_1 } else { fold }
    }
    /// Is this copy of a document what the record at off was written with?
    pub(super) fn as_written(&self, off: u64, r: &Rec, copy: &[u8]) -> bool {
        let slot = (off / SEG) as usize;
        let h = self.bytes(slot, off % SEG, off % SEG + RHDR as u64);
        whole_sum(self.fold_of(slot), rd32(h), r, copy) == rd32(&h[12..])
    }
    pub(super) fn valid_by(&self, fold: Fold, slot: usize, pos: u64, len: u64) -> Option<Rec<'_>> {
        let r = self.shaped(slot, pos, len)?;
        // SAFETY: inside the file, as shaped() found.
        let h = unsafe { std::slice::from_raw_parts(self.addr(slot as u64 * SEG + pos), RHDR) };
        let a = rd32(h);
        (whole_sum(fold, a, &r, r.data) == rd32(&h[12..])).then_some(r)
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
    /// Does the next record, or the end of what was written, come right behind this one, and is none in between? Then the length of a damaged
    /// one is right.
    pub fn goes_on(&self, off: u64, r: &Rec) -> bool {
        let (next, end) = (off + r.size, self.end((off / SEG) as usize));
        (next == end || next < end && self.intact(next)) && !self.hides((off / SEG) as usize, off % SEG, off % SEG + r.size, self.segs[(off / SEG) as usize].used.load(Acquire) as u64)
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
    pub(super) fn sum(&self, off: u64) -> u32 {
        rd32(self.bytes((off / SEG) as usize, off % SEG + 12, off % SEG + 16))
    }
    /// Is the document at off damaged, in a file that nobody has checked since the start? That is for whoever only shows it. Who builds on it, or
    /// takes it elsewhere, asks intact(), or is careful (see work::Careful): a file may also get damaged after it was checked.
    #[inline]
    pub fn is_hurt(&self, off: u64) -> bool {
        (self.info(off).unsure.load(Relaxed) || work::careful()) && !self.intact(off)
    }
    /// The document at off, for whoever shows it to someone. A damaged one makes the command fail, see work::hurt().
    #[inline]
    pub fn data(&self, off: u64) -> &[u8] {
        if self.is_hurt(off) {
            work::met_hurt(off);
        } else if self.info(off).unsure.load(Relaxed) {
            self.info(off).asked.store(true, Relaxed);
        }
        self.only_doc(off)
    }
    /// The same for one that is known to be worth reading.
    #[inline]
    pub(super) fn only_doc(&self, off: u64) -> &[u8] {
        let r = self.rec(off);
        if r.kind == PUT {
            return r.data;
        }
        // (the length beside a damaged kind is none to go by)
        work::met_hurt(off);
        self.readable(off).unwrap_or(NOTHING)
    }
    /// The record at off. It is empty, or only what can still be read of its document, when its length can't be right, which may come to be at any time: what follows belongs to others.
    #[inline]
    pub fn rec(&self, off: u64) -> Rec<'_> {
        self.fitting(off).unwrap_or_else(|| {
            work::met_hurt(off);
            Rec { kind: PUT, coll: 0, rid: 0, data: self.readable(off).unwrap_or(NOTHING), size: RHDR as u64, tail: &[], part: false }
        })
    }
    /// The document of a record whose own length can't be right, by the length that the document says it has. Good enough to find it by its _id.
    #[cold]
    fn readable(&self, off: u64) -> Option<&[u8]> {
        let (slot, pos) = ((off / SEG) as usize, off % SEG + RHDR as u64);
        let end = self.segs[slot].used.load(Acquire) as u64;
        let n = if pos + 4 <= end { rd32(self.bytes(slot, pos, pos + 4)) as u64 } else { return None };
        let d = if n >= 5 && pos + n <= end { self.bytes(slot, pos, pos + n) } else { return None };
        crate::types::bson::validate(d).ok().filter(|v| v.len() == d.len())
    }
    /// The record at off, if its length agrees with that of the document in it.
    #[inline]
    pub(super) fn fitting(&self, off: u64) -> Option<Rec<'_>> {
        if !self.ends_in_time(off) {
            return None;
        }
        let r = self.rec_as_is(off);
        // (behind the document of one that is replicated comes the rest, and its stamp at least)
        (r.kind != PUT || r.data.len() >= 5 && rd32(r.data) as usize == r.data.len() && (r.tail.is_empty() || r.tail.len() >= STAMP)).then_some(r)
    }
    /// Does the record at off end before the segment does, and does it hold something, if it is one of a document?
    fn ends_in_time(&self, off: u64) -> bool {
        let (slot, pos) = ((off / SEG) as usize, off % SEG);
        let a = rd32(self.bytes(slot, pos, pos + 4));
        let n = a & 0xFFF_FFFF;
        (n >= 5 || !matches!(a >> 28 & 3, PUT | PATCH)) && pos + rec_size(n as usize) <= self.segs[slot].used.load(Acquire) as u64
    }
    #[inline]
    fn rec_as_is(&self, off: u64) -> Rec<'_> {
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
    pub fn info(&self, off: u64) -> &SegInfo {
        &self.segs[(off / SEG) as usize]
    }
}

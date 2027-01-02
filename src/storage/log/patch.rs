//! Small changes in large documents. Instead of the whole document once more, the log gets a record of what has changed since the
//! document was last written whole: a patch. It belongs to the newest whole record of the same collection and id before it, its
//! base, and always holds all changes since then. So of the patches of a document only the newest counts, and no reader has to
//! follow a chain of them.
//!
//! In memory the document stays where it is, and stays in one piece: the changed bytes are written over it there. For that the
//! slot shows its file through a private mapping, in which a page that is written to becomes our own copy, while the file and
//! all other pages stay as they are. So readers need to know nothing of this, and a change takes one page of memory at most
//! for each place it is made in. How many pages there may be is limited: beyond that documents are written whole, as they
//! are when a patch would get so large that this is less work in all.
//!
//! A document that changes its size can't stay where it is. Its collection keeps it in memory of its own then, with some room behind
//! it (`Data::grown`). Its place in the log stays its name for everybody else. There is a limit for this memory, too.
//!
//! A patch: u32 checksum of the base, u32 length of its document, u32 number of ranges; for each range u32 position in the
//! base, u32 bytes that are taken out there, u32 bytes that come in; then all bytes that come in.
//!
//! Where a change stream or a repeated findAndModify may ask how the document was before and after a change, its record says how to take
//! the change back ([oplog::UNDO]), and the patch says where its base is: the highest bit of the number of ranges is set, and behind
//! that number follow the u64 sequence number of the base's segment and its u32 position there. The base may be out of use long before
//! the record is, so it must not be much older ([Log::reach]), and the cleaner keeps the segments that such a base can be in.
//! A segment with records of that kind has the feature UNDOING. Older programs would not find the document before the change.
//!
//! In a packed segment (see packed.rs) the changes go over a block whenever it is unpacked, and over those that are unpacked already.
//!
//! Where the system has no such pages ([sys::OWN_PAGES]), and in a replica set, that is what happens to all of them.
//!
//! Segments that may hold patches have the features PATCHED and RESIZED. Programs that don't know the first would show the documents as
//! they were. Those that know only that one were never released. They take a patch that changes the size, or one of a replica set, for damage.
use crate::base::sys;
use crate::base::err::{INTERNAL_ERROR, Res, err};
use crate::base::lock::Mutex;
use crate::base::sys::FileExt;
use crate::types::bson::{rd32, rd64};
use std::borrow::Cow;
use std::io;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use crate::storage::oplog::UNDO;
use super::{CHUNK, FORMAT, Log, PATCH, PUT, RHDR, SEG, splice};
use super::append::{New, Tail};
use super::record::NEVER;
use super::packed;
use super::record::{Place, Rec, Stamp};
use super::splice::Edit;

pub(super) const PATCHED: u32 = 2;
pub(super) const RESIZED: u32 = 8; // (4 is SHARED, see packed.rs)
pub(super) const UNDOING: u32 = 16; // (32 is STREAMS, see packed.rs)
/// Set in a patch that says where its base is.
const PLACED: u32 = 1 << 31;
/// Smaller documents are written whole. A page of memory for each would be more than they take on the disk.
pub const LEAST: usize = if cfg!(feature = "tiny-segments") { 256 } else { 4096 };
const HEAD: usize = 12;
/// Ranges with no more than this between them become one.
const NEAR: u32 = 12;

/// What is changed in a slot.
#[derive(Default)]
pub(super) struct Own {
    /// How many patched documents have changes in each page. If the slot isn't packed, these pages are our own copies.
    pages: HashMap<u32, u32>,
    /// The new bytes of all patches, by their places in the slot.
    ranges: BTreeMap<u32, Box<[u8]>>,
}
impl Own {
    fn put(&mut self, doc: u64, p: &Patch) {
        self.ranges.extend(p.ranges.iter().map(|(at, _, b)| (doc as u32 + at, (*b).into())));
    }
    fn take(&mut self, doc: u64, p: &Patch) {
        p.ranges.iter().for_each(|(at, ..)| _ = self.ranges.remove(&(doc as u32 + at)));
    }
}
/// The slots with patched documents.
pub(super) struct Patches {
    slots: Mutex<HashMap<usize, Own>>,
    /// How many slots those are.
    some: AtomicUsize,
    /// How many pages there are, and may be.
    used: AtomicU64,
    most: u64,
    /// The same for the bytes of documents with memory of their own.
    held: AtomicU64,
    room: u64,
    /// Bytes in a page: 4 KB, or up to 64 KB on some ARM machines. What goes back to showing the file goes by whole pages of the system.
    page: u64,
}
impl Patches {
    pub(super) fn new() -> Patches {
        let page = sys::page_size();
        Patches {
            slots: Mutex::default(), some: AtomicUsize::new(0), used: AtomicU64::new(0),
            most: if cfg!(feature = "tiny-segments") { 100 } else { (crate::base::work::machine() / 32 / page).max(1024) },
            page,
            held: AtomicU64::new(0),
            room: if cfg!(feature = "tiny-segments") { 2 << 20 } else { (crate::base::work::machine() / 8).max(16 << 20) },
        }
    }
    /// Are there patched documents in the slot, or have there been?
    pub(super) fn has(&self, slot: usize) -> bool {
        self.some.load(Acquire) != 0 && self.slots.lock().unwrap().contains_key(&slot)
    }
    pub(super) fn lock(&self) -> MutexGuard<'_, HashMap<usize, Own>> {
        self.slots.lock().unwrap()
    }
    /// Notes pages that one more patched document has changes in.
    fn take_pages<'p>(&self, own: &mut Own, pages: impl Iterator<Item = &'p u32>) {
        for p in pages {
            let n = own.pages.entry(*p).or_default();
            *n += 1;
            if *n == 1 {
                self.used.fetch_add(1, Relaxed);
            }
        }
    }
    /// The slot is about to show something else.
    pub(super) fn drop_slot(&self, slot: usize) {
        if let Some(p) = self.slots.lock().unwrap().remove(&slot) {
            self.some.fetch_sub(1, Release);
            self.used.fetch_sub(p.pages.len() as u64, Relaxed);
        }
    }
    /// Puts the changes over a part of a slot as the file has it.
    pub(super) fn over(&self, slot: usize, from: u64, b: &mut [u8]) {
        if self.some.load(Acquire) == 0 {
            return;
        }
        let slots = self.slots.lock().unwrap();
        let Some(own) = slots.get(&slot) else { return };
        let (from, to) = (from as usize, from as usize + b.len());
        // the last one that begins before it may reach into it
        let first = own.ranges.range(..=from as u32).next_back().map_or(from as u32, |r| *r.0);
        for (at, new) in own.ranges.range(first..to as u32) {
            let (a, z) = ((*at as usize).max(from), (*at as usize + new.len()).min(to));
            if a < z {
                b[a - from..z - from].copy_from_slice(&new[a - *at as usize..z - *at as usize]);
            }
        }
    }
}
/// What a patch says. None: it makes no sense.
pub struct Patch<'a> {
    sum: u32,
    len: u32,
    /// Where the base is: the number of its segment, and the position there.
    base: Option<(u64, u32)>,
    /// The place in the base, how many bytes go there, and which come.
    ranges: Vec<(u32, u32, &'a [u8])>,
}
impl<'a> Patch<'a> {
    pub fn read(b: &'a [u8]) -> Option<Patch<'a>> {
        if b.len() < HEAD {
            return None;
        }
        let (sum, len, n) = (rd32(b), rd32(&b[4..]), (rd32(&b[8..]) & !PLACED) as usize);
        let (base, b) = if rd32(&b[8..]) & PLACED != 0 {
            let (at, b) = b[HEAD..].split_first_chunk::<12>()?;
            (Some((rd64(at), rd32(&at[8..]))), b)
        } else {
            (None, &b[HEAD..])
        };
        let (list, mut rest) = b.split_at_checked(n.checked_mul(12)?)?;
        let mut ranges = Vec::with_capacity(n);
        let mut end = 0;
        for r in list.chunks_exact(12) {
            let (at, out, new) = (rd32(r), rd32(&r[4..]), rd32(&r[8..]));
            if at < end || at.checked_add(out)? > len || new > 1 << 26 {
                return None;
            }
            let (own, more) = rest.split_at_checked(new as usize)?;
            (rest, end) = (more, at + out);
            ranges.push((at, out, own));
        }
        rest.is_empty().then_some(Patch { sum, len, base, ranges })
    }
    /// The document as the patch makes it from its base. None: it belongs to another one.
    pub fn over(&self, base: &[u8], sum: u32) -> Option<Vec<u8>> {
        if (sum, base.len()) != (self.sum, self.len as usize) {
            return None;
        }
        let mut d = Vec::with_capacity((self.len as i64 + self.grows()) as usize + base.len() / 16);
        let mut from = 0;
        for (at, out, b) in &self.ranges {
            d.extend_from_slice(&base[from..*at as usize]);
            d.extend_from_slice(b);
            from = (at + out) as usize;
        }
        d.extend_from_slice(&base[from..]);
        Some(d)
    }
    fn grows(&self) -> i64 {
        self.ranges.iter().map(|r| r.2.len() as i64 - r.1 as i64).sum()
    }
    /// Does everything stay in its place?
    fn level(&self) -> bool {
        self.ranges.iter().all(|r| r.1 as usize == r.2.len())
    }
    /// The new bytes, by their places in the slot.
    fn places(&self, doc: u64) -> Vec<(u64, &'a [u8])> {
        self.ranges.iter().map(|(at, _, b)| (doc + *at as u64, *b)).collect()
    }
    /// The pages of the slot that it changes, given where the document begins there.
    fn pages(&self, doc: u64, page: u64) -> BTreeSet<u32> {
        self.ranges.iter().filter(|r| !r.2.is_empty()).flat_map(|(at, _, b)| ((doc + *at as u64) / page) as u32..=((doc + *at as u64 + b.len() as u64 - 1) / page) as u32).collect()
    }
}
/// The payload that says all of the earlier one and the edits, which are in order and apart. `doc`: the document so far, `len`: how
/// long the base is.
fn merged(sum: u32, len: usize, doc: &[u8], was: Option<&Patch>, edits: &[Edit]) -> Vec<u8> {
    // Where something differs from the base, in order: from and to in the document so far, how much longer than the base each made
    // it, and which edit it is
    let mut all: Vec<(u32, u32, i64, Option<&Edit>)> = Vec::with_capacity(was.map_or(0, |p| p.ranges.len()) + edits.len());
    let mut by = 0;
    for (at, out, b) in was.iter().flat_map(|p| &p.ranges) {
        let from = (*at as i64 + by) as u32;
        let grew = b.len() as i64 - *out as i64;
        all.push((from, from + b.len() as u32, grew, None));
        by += grew;
    }
    all.extend(edits.iter().map(|e| (e.at, e.at + e.out, 0, Some(e))));
    all.sort_by_key(|r| (r.0, r.1));
    let mut o = vec![0; HEAD];
    let (mut n, mut new, mut by) = (0u32, vec![], 0);
    let mut i = 0;
    while i < all.len() {
        let (from, mut to, mut k) = (all[i].0, all[i].1, i + 1);
        while k < all.len() && all[k].0 <= to + NEAR {
            to = to.max(all[k].1);
            k += 1;
        }
        let (start, mut at) = (new.len(), from);
        for e in all[i..k].iter().filter_map(|r| r.3) {
            new.extend_from_slice(&doc[at as usize..e.at as usize]);
            new.extend_from_slice(&e.new);
            at = e.at + e.out;
        }
        new.extend_from_slice(&doc[at as usize..to as usize]);
        let grew: i64 = all[i..k].iter().map(|r| r.2).sum();
        [(from as i64 - by) as u32, ((to - from) as i64 - grew) as u32, (new.len() - start) as u32].iter().for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
        (by, n, i) = (by + grew, n + 1, k);
    }
    [sum, len as u32, n].iter().zip(o.chunks_exact_mut(4)).for_each(|(n, b)| b.copy_from_slice(&n.to_le_bytes()));
    o.extend_from_slice(&new);
    o
}

/// The patch with or without the place of its base.
fn placed(p: &[u8], base: Option<(u64, u32)>) -> Vec<u8> {
    if p.len() < HEAD {
        return p.to_vec();
    }
    let n = rd32(&p[8..]);
    let rest = &p[HEAD + if n & PLACED != 0 { 12 } else { 0 }..];
    let mut o = Vec::with_capacity(p.len() + 12);
    o.extend_from_slice(&p[..8]);
    o.extend_from_slice(&(n & !PLACED | if base.is_some() { PLACED } else { 0 }).to_le_bytes());
    if let Some((seq, pos)) = base {
        o.extend_from_slice(&seq.to_le_bytes());
        o.extend_from_slice(&pos.to_le_bytes());
    }
    o.extend_from_slice(rest);
    o
}

/// The document that a patch makes of what is taken for its base. None: it has another length.
pub fn over_any(patch: &[u8], base: &[u8]) -> Option<Vec<u8>> {
    let p = Patch::read(patch)?;
    p.over(base, p.sum)
}

/// Where a patch is, and the document that it belongs to.
#[derive(Clone, Copy)]
pub enum Patched {
    /// The document has been changed in its place.
    Here(Place),
    /// Whoever asked has to keep the new document, and then to let go of the earlier patch.
    Elsewhere(Place),
}
/// Who else is to hear of a change.
#[derive(Clone, Copy)]
pub enum Tells<'a, 'b> {
    /// Nobody: this is no replica set.
    None,
    /// The other members, for whom the record gets this trailer: flags and optional parts.
    Others(u32, &'a [u8]),
    /// This is the record of another member, which is to be here as it was there.
    Copy(&'a Rec<'b>),
}

impl Log {
    /// The payload of the next patch of the document at `off`, which is `now` so far. None: it is better written whole.
    fn next_patch(&self, off: u64, was: Option<u64>, now: &[u8], edits: &[Edit]) -> Option<Vec<u8>> {
        if now.len() < LEAST || self.format((off / SEG) as usize) < FORMAT {
            return None;
        }
        let was = match was {
            None => None,
            // (what is made of a damaged one would pass for intact, while the document as it is in memory is right)
            Some(p) if !self.intact(p) => return None,
            Some(p) => Some(Patch::read(self.rec(p).patch())?),
        };
        let new = merged(self.sum(off), self.rec(off).data.len(), now, was.as_ref(), edits);
        // Each patch repeats those before it. A document gets written whole once that costs as much as it saves.
        let (n, one, len) = (new.len() as u64, edits.iter().map(|e| 12 + e.new.len() as u64).sum::<u64>(), now.len() as u64);
        (n * 4 <= len && (was.is_none() || n * n <= 2 * one * len)).then_some(new)
    }
    /// patch() where others hear of it. Records that have been written stay as they are there, for others read them without any
    /// lock and snapshots need the older versions: so the new document is always kept elsewhere.
    #[allow(clippy::too_many_arguments)]
    fn patch_told(&self, coll: u32, rid: u32, off: u64, was: Option<u64>, now: &[u8], moved: bool, edits: &[Edit], tells: Tells) -> Res<Option<Patched>> {
        if !moved && (was.is_some() || !self.has_room(now.len())) {
            return Ok(None);
        }
        let Some(mut new) = self.next_patch(off, was, now, edits) else { return Ok(None) };
        let flags = match tells {
            Tells::Copy(r) => r.stamp().map_or(0, |s| s.flags),
            Tells::Others(flags, _) => flags,
            Tells::None => 0,
        };
        if flags & UNDO != 0 {
            let seq = self.info(off).seq.load(Relaxed);
            if seq + self.reach.load(Relaxed) < self.newest_seq() {
                return Ok(None);
            }
            new = placed(&new, Some((seq, (off % SEG) as u32)));
        }
        let place = match tells {
            Tells::Copy(r) => self.copy_patch(r, &new)?,
            Tells::Others(flags, extras) => {
                let id = crate::types::bson::get(now, b"_id").map(|e| crate::storage::mvcc::only_id(&e)).unwrap_or_default();
                let data = splice::told(&id, now, edits, &new);
                let mut new = New { kind: PATCH, coll, rid, data: &data, op: Some((extras, Stamp { flags, ..NEVER })), hashed: None };
                let sum = new.sum();
                let mut t = self.tail.lock().unwrap();
                new.stamp(t.next(1)?);
                let p = self.put_patch(&mut t, &new, sum)?;
                crate::storage::oplog::wrote(p.ts, flags);
                p
            }
            Tells::None => unreachable!(),
        };
        Ok(Some(Patched::Elsewhere(place)))
    }
    /// copy() for a record that tells only what is new in a document, with a patch that fits what this member has.
    pub fn copy_patch(&self, r: &Rec, patch: &[u8]) -> Res<Place> {
        let (data, Some(stamp)) = (splice::with_patch(r.data, patch), r.stamp()) else { return err(INTERNAL_ERROR, "a record from another member has no optime") };
        let new = New { kind: PATCH, coll: r.coll, rid: r.rid, data: &data, op: Some((r.extras(), stamp)), hashed: None };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        self.follows(&t, &stamp, false)?;
        t.group = false;
        let p = self.put_patch(&mut t, &new, sum)?;
        t.clock = t.clock.max(stamp.ts);
        Ok(p)
    }
    /// Makes edits to the document at `off`, whose latest patch is at `was`, and which is `now` so far: elsewhere than in the log if
    /// `moved`. The edits are in order and apart, and the document's collection is locked. None: nothing was done, and the document has to be
    /// written whole.
    #[allow(clippy::too_many_arguments)]
    pub fn patch(&self, coll: u32, rid: u32, off: u64, was: Option<u64>, now: &[u8], moved: bool, edits: &[Edit], tells: Tells) -> Res<Option<Patched>> {
        if !matches!(tells, Tells::None) {
            return self.patch_told(coll, rid, off, was, now, moved, edits, tells);
        }
        let (slot, doc) = ((off / SEG) as usize, off % SEG + RHDR as u64);
        let base = self.rec(off);
        let Some(new) = self.next_patch(off, was, now, edits) else { return Ok(None) };
        let this = Patch::read(&new).unwrap();
        let elsewhere = moved || !this.level() || !sys::OWN_PAGES;
        if !elsewhere && !base.tail.is_empty() {
            return Ok(None);
        }
        if elsewhere {
            if !moved && !self.has_room(now.len()) {
                return Ok(None);
            }
            let new = New { kind: PATCH, coll, rid, data: &new, op: None, hashed: None };
            let sum = new.sum();
            return self.put_patch(&mut self.tail.lock().unwrap(), &new, sum).map(|p| Some(Patched::Elsewhere(p)));
        }
        let old = was.and_then(|p| Patch::read(self.rec(p).patch()));
        let (pages, had) = (this.pages(doc, self.patches.page), old.as_ref().map(|p| p.pages(doc, self.patches.page)).unwrap_or_default());
        let more = pages.difference(&had).count() as u64;
        if more > 0 && self.patches.used.load(Relaxed) + more > self.patches.most {
            return Ok(None);
        }
        // While a slot is being filled, push() is at work on it too. What it has written, it may be about to map.
        let filling = if self.segs[slot].shown.load(Acquire) {
            None
        } else {
            self.push();
            Some(self.push_lock.lock().unwrap())
        };
        let mut slots = self.patches.slots.lock().unwrap();
        let mut t = self.tail.lock().unwrap();
        if filling.is_some() && (t.slot == slot && off % SEG + base.size > t.pushed || t.left.iter().any(|p| p.slot == slot)) {
            return Ok(None);
        }
        let (there, packed) = (slots.contains_key(&slot), self.packs.is_packed(slot));
        if !there && !packed {
            // (nothing is lost if one of these fails: the document gets written whole)
            let upto = if t.slot == slot { t.pushed / CHUNK * CHUNK } else { SEG };
            let Ok(file) = File::open(self.path(slot)) else { return Ok(None) };
            if upto > 0 && self.own_pages(slot, &file, 0, upto).is_err() {
                return Ok(None);
            }
        }
        let rec = New { kind: PATCH, coll, rid, data: &new, op: None, hashed: None };
        let at = self.put_patch(&mut t, &rec, rec.sum());
        drop(t);
        let own = slots.entry(slot).or_default();
        if !there {
            self.patches.some.fetch_add(1, Release);
        }
        let at = at?;
        self.patches.take_pages(own, pages.difference(&had));
        old.iter().for_each(|o| own.take(doc, o));
        own.put(doc, &this);
        self.show_new(slots, slot, packed, &this.places(doc));
        if let Some(p) = was {
            self.dead(p);
        }
        Ok(Some(Patched::Here(at)))
    }
    /// Appends a patch, in a segment that may have some.
    fn put_patch(&self, t: &mut Tail, new: &New, sum: u32) -> Res<Place> {
        // (both at once, or the log would begin one for the patch and another one for that)
        let undo = new.undoes();
        if !t.patched || undo && !t.undoing.0 {
            if self.tight() {
                return Err(sys::disk_full().into());
            }
            t.undoing.1 |= undo;
            t.patching = true;
            self.roll(t)?;
        }
        t.patching = true; // should it begin another segment
        let at = self.append(t, new, sum, false);
        t.patching = true;
        at
    }
    /// Is there room in memory for one more document of this size that has changed its size?
    pub fn has_room(&self, n: usize) -> bool {
        self.patches.held.load(Relaxed) + n as u64 <= self.patches.room
    }
    /// A collection keeps so many bytes more, or less, of documents that have changed their size.
    pub fn holds_more(&self, n: i64) {
        self.patches.held.fetch_add(n as u64, Relaxed);
    }
    /// keep() for a patch that is still in use.
    pub fn keep_patch(&self, coll: u32, rid: u32, data: &[u8]) -> Res<u64> {
        let new = New { kind: PATCH, coll, rid, data: &placed(data, None), op: None, hashed: None };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        t.patching = true;
        if !t.patched {
            self.roll(&mut t)?;
        }
        self.append(&mut t, &new, sum, true).map(|p| p.off)
    }
    /// Is there an undamaged patch at this place?
    pub fn is_patch(&self, off: u64) -> bool {
        let (slot, pos) = ((off / SEG) as usize, off % SEG);
        let Some(s) = self.segs.get(slot).filter(|s| s.seq.load(Acquire) != 0) else { return false };
        self.valid(slot, pos, s.used.load(Acquire) as u64).is_some_and(|r| r.kind == PATCH)
    }
    /// After a start: brings a document up to its latest patch, or returns the document if it is not in its place any more. None: the
    /// patch belongs to another one.
    pub fn patch_again(&self, off: u64, patch: u64) -> io::Result<Option<Option<Vec<u8>>>> {
        let (slot, base) = ((off / SEG) as usize, self.rec(off));
        // What comes of it has no checksum that would tell. A damaged document stays as it is, and whoever reads it hears of that.
        // Without its patch it would pass for the one that it was before: then all of the log is read, as after a crash.
        if self.info(patch).unsure.load(Relaxed) && !self.intact(patch) {
            return Ok(None);
        }
        if self.info(off).unsure.load(Relaxed) && !self.intact(off) {
            return Ok(Some(None));
        }
        let this = Patch::read(self.rec(patch).patch()).filter(|p| (p.sum, p.len as usize) == (self.sum(off), base.data.len()));
        let Some(this) = this else { return Ok(None) };
        if !this.level() || self.replicated() || !sys::OWN_PAGES {
            return Ok(Some(this.over(base.data, this.sum)));
        }
        let (packed, doc) = (self.packs.is_packed(slot), off % SEG + RHDR as u64);
        let mut slots = self.patches.slots.lock().unwrap();
        if !slots.contains_key(&slot) {
            let t = self.tail.lock().unwrap();
            let upto = if t.slot == slot { t.pushed / CHUNK * CHUNK } else { SEG };
            if upto > 0 && !packed {
                self.own_pages(slot, &File::open(self.path(slot))?, 0, upto)?;
            }
            self.patches.some.fetch_add(1, Release);
        }
        let own = slots.entry(slot).or_default();
        self.patches.take_pages(own, this.pages(doc, self.patches.page).iter());
        own.put(doc, &this);
        self.show_new(slots, slot, packed, &this.places(doc));
        Ok(Some(None))
    }
    /// The document at `off` is no longer in use in its place, and with it the patch. Its pages go back to showing the file.
    pub fn unpatch(&self, off: u64, patch: u64) {
        self.dead(patch);
        let slot = (off / SEG) as usize;
        let doc = off % SEG + RHDR as u64;
        // (of a damaged one nobody can tell which pages it is about: they stay as they are until the slot shows something else)
        let Some(this) = Patch::read(self.rec(patch).patch()).filter(|_| self.intact(patch)) else { return };
        let mut slots = self.patches.slots.lock().unwrap();
        let Some(own) = slots.get_mut(&slot) else { return };
        own.take(doc, &this);
        self.give_up_pages(slot, own, this.pages(doc, self.patches.page).iter());
    }
    /// Pages of the slot that one patched document less has changes in.
    fn give_up_pages<'p>(&self, slot: usize, own: &mut Own, pages: impl Iterator<Item = &'p u32>) {
        let page = self.patches.page;
        // (what push() is yet to map from the file is still memory that has nothing behind it)
        let shown = self.segs[slot].shown.load(Acquire) && !self.packs.is_packed(slot);
        for p in pages {
            let Some(n) = own.pages.get_mut(p) else { continue };
            *n -= 1;
            if *n == 0 {
                own.pages.remove(p);
                self.patches.used.fetch_sub(1, Relaxed);
                if shown {
                    // SAFETY: a page of a private mapping of a file, which comes back as the file has it. No other document that
                    // is in use has changes there.
                    unsafe { sys::disown(self.addr(slot as u64 * SEG + *p as u64 * page), page as usize) };
                }
            }
        }
    }
    /// The document at `off` with its latest patch, for a log that has not been opened for use. None: the patch belongs to another one.
    pub fn patched(&self, off: u64, patch: u64) -> Option<Vec<u8>> {
        self.patched_by(off, self.rec(patch).patch())
    }
    /// The same with the patch itself.
    pub fn patched_by(&self, off: u64, patch: &[u8]) -> Option<Vec<u8>> {
        Patch::read(patch)?.over(self.only_doc(off), self.sum(off))
    }
    /// A version of a document: what was at `off`, with a patch if that is not 0.
    pub fn version(&self, off: u64, patch: u64) -> Cow<'_, [u8]> {
        let new = (patch != 0).then(|| self.patched(off, patch));
        debug_assert!(!matches!(new, Some(None)));
        new.flatten().map_or(self.only_doc(off).into(), |d| d.into())
    }
    /// The whole document that a record was written for. None: the record tells only what was new in it, and the rest is gone. Hold `reading`.
    /// Not either, if what is there is damaged.
    pub fn whole<'a>(&'a self, r: &Rec<'a>) -> Option<Cow<'a, [u8]>> {
        if r.kind == PUT {
            return Some(r.data.into());
        }
        let p = Patch::read(r.patch()).filter(|_| r.kind == PATCH)?;
        let (seq, pos) = p.base?;
        let slot = self.segs.iter().position(|s| s.seq.load(Acquire) == seq)?;
        let off = slot as u64 * SEG + pos as u64;
        let base = self.step(off).filter(|b| (b.kind, b.coll, b.rid) == (PUT, r.coll, r.rid))?;
        if !self.intact(off) {
            crate::base::work::met_hurt(off);
            return None;
        }
        p.over(base.data, self.sum(off)).map(Into::into)
    }
    /// How many segments older than the newest the whole document may be when a record tells only what is new in it, but may be asked for all.
    pub fn may_reach(&self, n: u64) {
        self.reach.store(n, Relaxed);
    }
    /// The segment before `seq` down to which there may be such documents, if there are such records from `seq` on.
    pub fn reached_from(&self, seq: u64) -> u64 {
        let undoes = |i: usize| rd32(self.bytes(i, 26, 30)) & UNDOING != 0;
        let some = self.segs.iter().enumerate().any(|(i, s)| s.seq.load(Acquire) >= seq.max(1) && undoes(i));
        // (such a record may itself begin a segment, and others may meanwhile)
        if some { seq.saturating_sub(self.reach.load(Relaxed) + 2) } else { seq }
    }
    /// Do changed parts of documents take most of the memory they may have? `down`: do they still take half of it?
    pub fn full_of_patches(&self, down: bool) -> bool {
        let p = &self.patches;
        let full = |n: &AtomicU64, most: u64| n.load(Relaxed) > if down { most / 2 } else { most / 4 * 3 };
        full(&p.used, p.most) || full(&p.held, p.room)
    }
    /// How many pages of memory hold changed parts of documents.
    pub fn patched_pages(&self) -> u64 {
        self.patches.used.load(Relaxed)
    }
    /// How many bytes of memory documents take that have changed their size.
    pub fn grown_bytes(&self) -> u64 {
        self.patches.held.load(Relaxed)
    }
    /// Shows new bytes at these places of a slot, which it has noted already.
    fn show_new(&self, slots: MutexGuard<'_, HashMap<usize, Own>>, slot: usize, packed: bool, new: &[(u64, &[u8])]) {
        if packed {
            drop(slots); // unpacking a block asks for it
            self.packs.again(slot, new.iter().copied());
        } else {
            self.write_over(slot, new);
        }
    }
    fn write_over(&self, slot: usize, new: &[(u64, &[u8])]) {
        for (at, b) in new {
            // SAFETY: inside a document, on pages that may be written to, see patch(). Its collection is locked, so nobody reads it.
            unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), self.addr(slot as u64 * SEG + at), b.len()) };
        }
    }
    /// Shows from..to of a slot's file in pages that become our own when they are written to.
    fn own_pages(&self, slot: usize, file: &File, from: u64, to: u64) -> io::Result<()> {
        let (at, n) = (self.addr(slot as u64 * SEG + from), (to - from) as usize);
        // SAFETY: replaces a part of our own reservation in one step, by the same bytes.
        unsafe { sys::map_own(at, n, file, from) }?;
        if self.wide.load(Relaxed) {
            sys::advise(at, n, sys::Read::Random);
        }
        Ok(())
    }
    /// map() for a slot that has patched documents: pages with changes keep them. False: it has none. Hold push_lock.
    pub(super) fn map_patched(&self, slot: usize, file: &File, from: u64, to: u64) -> io::Result<bool> {
        if self.patches.some.load(Acquire) == 0 {
            return Ok(false);
        }
        let slots = self.patches.slots.lock().unwrap();
        let Some(own) = slots.get(&slot) else { return Ok(false) };
        let page = self.patches.page;
        let mine: Vec<u64> = own.pages.keys().map(|p| *p as u64 * page).filter(|p| (from..to).contains(p)).collect();
        if mine.is_empty() {
            return self.own_pages(slot, file, from, to).map(|_| true);
        }
        // Made elsewhere, and put there in one step, as readers may be at it.
        let (at, n) = (self.addr(slot as u64 * SEG + from), (to - from) as usize);
        let write = |new: *mut u8| {
            for p in mine {
                // SAFETY: both are pages of maps of ours, and `slots` is locked, so nobody writes to them.
                unsafe { std::ptr::copy_nonoverlapping(self.addr(slot as u64 * SEG + p), new.add((p - from) as usize), page as usize) };
            }
        };
        // SAFETY: a part of our reservation, which shows the same bytes then.
        unsafe { sys::map_own_with(at, n, file, from, write) }?;
        if self.wide.load(Relaxed) {
            sys::advise(at, n, sys::Read::Random);
        }
        Ok(true)
    }
    /// valid() for a record of a slot with patched documents, whose checksum only the file still fits. It may be of any kind: what a replica set
    /// wrote is patched in its place too once the server runs alone.
    pub(super) fn valid_in_file(&self, slot: usize, pos: u64) -> bool {
        let part: &dyn Fn(u64, usize) -> Option<Vec<u8>> = if self.packs.is_packed(slot) {
            &|from, n| self.packs.as_packed(slot, from, n)
        } else {
            let Ok(file) = File::open(self.path(slot)) else { return false };
            &move |from, n| {
                let mut b = vec![0; n];
                file.read_exact_at(&mut b, from).ok().map(|()| b)
            }
        };
        let whole = || {
            let mut r = part(pos, RHDR)?;
            let (n, sum) = ((rd32(&r) & 0xFFF_FFFF) as usize, rd32(&r[12..]));
            r.extend(part(pos + RHDR as u64, n)?);
            Some(packed::sum_by(self.format(slot))(&r)? == sum)
        };
        whole().unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_add_up() {
        let base: Vec<u8> = (0..200).collect();
        let e = |at, out, new: Vec<u8>| Edit { at, out, new };
        let first = merged(7, 200, &base, None, &[e(10, 4, vec![1; 4]), e(100, 8, vec![2; 8])]);
        let now = Patch::read(&first).unwrap().over(&base, 7).unwrap();
        assert!(now[10..14] == [1; 4] && now[100..108] == [2; 8] && now[14..100] == base[14..100]);
        // beside one, over one, and far from both
        let second = merged(7, 200, &now, Patch::read(&first).as_ref(), &[e(12, 4, vec![3; 4]), e(110, 2, vec![4; 2]), e(190, 10, vec![5; 10])]);
        let p = Patch::read(&second).unwrap();
        assert_eq!(p.ranges.iter().map(|r| (r.0, r.1, r.2.len())).collect::<Vec<_>>(), [(10, 6, 6), (100, 12, 12), (190, 10, 10)]);
        let d = p.over(&base, 7).unwrap();
        assert!(d[10..16] == [1, 1, 3, 3, 3, 3] && d[100..112] == [2, 2, 2, 2, 2, 2, 2, 2, 108, 109, 4, 4] && d[190..] == [5; 10]);
        assert!(p.over(&base, 8).is_none() && p.over(&base[1..], 7).is_none());
        for n in 0..second.len() {
            assert!(Patch::read(&second[..n]).is_none());
        }
    }

    /// Changes of any size one after the other: the newest patch makes of the base what they made of it.
    #[test]
    fn patches_of_any_size_add_up() {
        let mut seed = 99u64;
        let mut r = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n as u64) as usize
        };
        for _ in 0..300 {
            let base: Vec<u8> = (0..r(900) + 100).map(|_| r(256) as u8).collect();
            let (mut now, mut patch) = (base.clone(), None::<Vec<u8>>);
            for _ in 0..30 {
                let (mut at, mut edits) = (0, vec![]);
                for _ in 0..r(4) + 1 {
                    at += r(now.len() / 3 + 1);
                    let out = r(20).min(now.len().saturating_sub(at));
                    if at > now.len() {
                        break;
                    }
                    edits.push(Edit { at: at as u32, out: out as u32, new: (0..r(20)).map(|_| r(256) as u8).collect() });
                    at += out;
                }
                let new = merged(7, base.len(), &now, patch.as_ref().and_then(|p| Patch::read(p)).as_ref(), &edits);
                splice::apply(&mut now, &edits);
                assert!(Patch::read(&new).unwrap().over(&base, 7).unwrap() == now);
                patch = Some(new);
            }
        }
    }
}

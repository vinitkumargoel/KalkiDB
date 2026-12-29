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
//! A patch: u32 checksum of the base, u32 length of its document, u32 number of ranges; for each range u32 position in the
//! document, u32 bytes that are taken out there, u32 bytes that come in; then all bytes that come in. The two lengths of a range are
//! always the same so far.
//!
//! In a packed segment (see packed.rs) the changes go over a block whenever it is unpacked, and over those that are unpacked already.
//!
//! Where [sys::PATCHES] is false (Windows, macOS), all documents are written whole, and data with patches is refused.
//!
//! Segments that may hold patches have the feature PATCHED. Programs that don't know it would show the documents as they were.
use crate::base::sys;
use crate::base::err::Res;
use crate::base::lock::Mutex;
use crate::base::sys::FileExt;
use crate::types::bson::rd32;
use std::io;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use super::{CHUNK, FORMAT, Log, OP, PATCH, RHDR, SEG};
use super::append::New;
use super::record::{checksum, fold};

pub(super) const PATCHED: u32 = 2;
/// Smaller documents are written whole. A page of memory for each would be more than they take on the disk.
pub const LEAST: usize = if cfg!(feature = "tiny-segments") { 256 } else { 4096 };
const HEAD: usize = 12;
/// Ranges with no more than this between them become one.
const NEAR: u32 = 12;

/// New bytes for a place in a document, in the place of as many old ones.
pub type Edit = (u32, Vec<u8>);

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
        self.ranges.extend(p.ranges.iter().map(|(at, b)| (doc as u32 + at, (*b).into())));
    }
    fn take(&mut self, doc: u64, p: &Patch) {
        p.ranges.iter().for_each(|(at, _)| _ = self.ranges.remove(&(doc as u32 + at)));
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
    /// Bytes in a page: 4 KB, or up to 64 KB on some ARM machines. What goes back to showing the file goes by whole pages of the system.
    page: u64,
}
impl Patches {
    pub(super) fn new() -> Patches {
        let page = sys::page_size();
        let most = if cfg!(feature = "tiny-segments") { 100 } else { (crate::base::work::machine() / 32 / page).max(1024) };
        Patches { slots: Mutex::default(), some: AtomicUsize::new(0), used: AtomicU64::new(0), most, page }
    }
    /// Are there patched documents in the slot, or have there been?
    pub(super) fn has(&self, slot: usize) -> bool {
        self.some.load(Acquire) != 0 && self.slots.lock().unwrap().contains_key(&slot)
    }
    pub(super) fn lock(&self) -> MutexGuard<'_, HashMap<usize, Own>> {
        self.slots.lock().unwrap()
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
    ranges: Vec<(u32, &'a [u8])>,
}
impl<'a> Patch<'a> {
    pub fn read(b: &'a [u8]) -> Option<Patch<'a>> {
        if b.len() < HEAD {
            return None;
        }
        let (sum, len, n) = (rd32(b), rd32(&b[4..]), rd32(&b[8..]) as usize);
        let list = b[HEAD..].get(..n.checked_mul(12)?)?;
        let mut rest = &b[HEAD + list.len()..];
        let mut ranges = Vec::with_capacity(n);
        let mut end = 0;
        for r in list.chunks_exact(12) {
            let (at, out, new) = (rd32(r), rd32(&r[4..]), rd32(&r[8..]));
            if out != new || at < end || at.checked_add(out)? > len {
                return None;
            }
            let (own, more) = rest.split_at_checked(new as usize)?;
            (rest, end) = (more, at + out);
            ranges.push((at, own));
        }
        rest.is_empty().then_some(Patch { sum, len, ranges })
    }
    /// The document as the patch makes it from its base. None: it belongs to another one.
    pub fn over(&self, base: &[u8], sum: u32) -> Option<Vec<u8>> {
        if (sum, base.len()) != (self.sum, self.len as usize) {
            return None;
        }
        let mut d = base.to_vec();
        self.ranges.iter().for_each(|(at, b)| d[*at as usize..][..b.len()].copy_from_slice(b));
        Some(d)
    }
    /// The pages of the slot that it changes, given where the document begins there.
    fn pages(&self, doc: u64, page: u64) -> BTreeSet<u32> {
        self.ranges.iter().filter(|r| !r.1.is_empty()).flat_map(|(at, b)| ((doc + *at as u64) / page) as u32..=((doc + *at as u64 + b.len() as u64 - 1) / page) as u32).collect()
    }
}
/// The payload that says all of the earlier one and the edits, which are in order and apart. `doc`: the document so far.
fn merged(sum: u32, doc: &[u8], was: Option<&Patch>, edits: &[Edit]) -> Vec<u8> {
    // where something differs from the base, in order
    let mut all: Vec<(u32, u32)> = was.iter().flat_map(|p| p.ranges.iter().map(|(at, b)| (*at, at + b.len() as u32))).chain(edits.iter().map(|(at, b)| (*at, at + b.len() as u32))).collect();
    all.sort_unstable();
    let mut ranges: Vec<(u32, u32)> = Vec::with_capacity(all.len());
    for (a, z) in all {
        match ranges.last_mut() {
            Some(l) if a <= l.1 + NEAR => l.1 = l.1.max(z),
            _ => ranges.push((a, z)),
        }
    }
    let mut o = Vec::with_capacity(HEAD + ranges.iter().map(|r| 12 + (r.1 - r.0) as usize).sum::<usize>());
    [sum, doc.len() as u32, ranges.len() as u32].iter().for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
    for (a, z) in &ranges {
        [*a, z - a, z - a].iter().for_each(|n| o.extend_from_slice(&n.to_le_bytes()));
    }
    let mut edits = edits.iter().peekable();
    for (a, z) in ranges {
        let from = o.len();
        o.extend_from_slice(&doc[a as usize..z as usize]);
        while let Some((at, b)) = edits.next_if(|e| e.0 < z) {
            o[from + (at - a) as usize..][..b.len()].copy_from_slice(b);
        }
    }
    o
}

impl Log {
    /// Changes a few bytes of the document at `off`, whose latest patch is at `was`. `edits` are in order and apart, and the
    /// document's collection is locked. Returns where the new patch is. None: nothing was done, and the document has to be written whole.
    pub fn patch(&self, coll: u32, rid: u32, off: u64, was: Option<u64>, edits: &[Edit]) -> Res<Option<u64>> {
        let (slot, doc) = ((off / SEG) as usize, off % SEG + RHDR as u64);
        let base = self.rec(off);
        if !sys::PATCHES || base.data.len() < LEAST || self.format(slot) < FORMAT || !base.tail.is_empty() {
            return Ok(None);
        }
        let old = match was {
            None => None,
            Some(p) => match Patch::read(self.rec(p).data) {
                None => return Ok(None),
                p => p,
            },
        };
        let new = merged(self.sum(off), base.data, old.as_ref(), edits);
        // Each patch repeats those before it. A document gets written whole once that costs as much as it saves.
        let (n, one) = (new.len() as u64, edits.iter().map(|e| 12 + e.1.len() as u64).sum::<u64>());
        if n * 4 > base.data.len() as u64 || old.is_some() && n * n > 2 * one * base.data.len() as u64 {
            return Ok(None);
        }
        let this = Patch::read(&new).unwrap();
        let (now, had) = (this.pages(doc, self.patches.page), old.as_ref().map(|p| p.pages(doc, self.patches.page)).unwrap_or_default());
        let more = now.difference(&had).count() as u64;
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
        if !t.patched {
            if self.tight() {
                return Err(sys::disk_full().into());
            }
            t.patching = true;
            self.roll(&mut t)?;
        }
        let rec = New { kind: PATCH, coll, rid, data: &new, op: None, hashed: None };
        let sum = rec.sum();
        t.patching = true; // should it begin another segment
        let at = self.append(&mut t, &rec, sum, false);
        t.patching = true;
        drop(t);
        let own = slots.entry(slot).or_default();
        if !there {
            self.patches.some.fetch_add(1, Release);
        }
        let at = at?.off;
        for p in now.difference(&had) {
            let n = own.pages.entry(*p).or_default();
            *n += 1;
            if *n == 1 {
                self.patches.used.fetch_add(1, Relaxed);
            }
        }
        old.iter().for_each(|o| own.take(doc, o));
        own.put(doc, &this);
        if packed {
            drop(slots); // unpacking a block asks for it
            self.packs.again(slot, this.ranges.iter().map(|(at, b)| (doc + *at as u64, *b)));
        } else {
            self.write_over(off, edits.iter().map(|(at, b)| (*at, &b[..])));
        }
        Ok(Some(at))
    }
    /// keep() for a patch that is still in use.
    pub fn keep_patch(&self, coll: u32, rid: u32, data: &[u8]) -> Res<u64> {
        let new = New { kind: PATCH, coll, rid, data, op: None, hashed: None };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        t.patching = true;
        if !t.patched {
            self.roll(&mut t)?;
        }
        self.append(&mut t, &new, sum, true).map(|p| p.off)
    }
    /// After a start: brings a document up to its latest patch. False: the patch belongs to another one.
    pub fn patch_again(&self, off: u64, patch: u64) -> io::Result<bool> {
        let (slot, base) = ((off / SEG) as usize, self.rec(off));
        let this = Patch::read(self.rec(patch).data).filter(|p| (p.sum, p.len as usize) == (self.sum(off), base.data.len()));
        let Some(this) = this else { return Ok(false) };
        if !sys::PATCHES {
            return Err(io::Error::other("this database has small changes in large documents, which were made on Linux and can't be read on this system yet. On Linux, --repairTo <new directory> writes a copy without them"));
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
        for p in this.pages(doc, self.patches.page) {
            let n = own.pages.entry(p).or_default();
            *n += 1;
            if *n == 1 {
                self.patches.used.fetch_add(1, Release);
            }
        }
        own.put(doc, &this);
        if packed {
            drop(slots);
            self.packs.again(slot, this.ranges.iter().map(|(at, b)| (doc + *at as u64, *b)));
        } else {
            self.write_over(off, this.ranges.iter().copied());
        }
        Ok(true)
    }
    /// The document at `off` is no longer in use, and with it the patch. Its pages go back to showing the file.
    pub fn unpatch(&self, off: u64, patch: u64) {
        self.dead(patch);
        let slot = (off / SEG) as usize;
        let doc = off % SEG + RHDR as u64;
        let Some(this) = Patch::read(self.rec(patch).data) else { return };
        let mut slots = self.patches.slots.lock().unwrap();
        let Some(own) = slots.get_mut(&slot) else { return };
        own.take(doc, &this);
        let page = self.patches.page;
        // (what push() is yet to map from the file is still memory that has nothing behind it)
        let shown = self.segs[slot].shown.load(Acquire) && !self.packs.is_packed(slot);
        for p in this.pages(doc, self.patches.page) {
            let Some(n) = own.pages.get_mut(&p) else { continue };
            *n -= 1;
            if *n == 0 {
                own.pages.remove(&p);
                self.patches.used.fetch_sub(1, Relaxed);
                if shown {
                    // SAFETY: a page of a private mapping of a file, which comes back as the file has it. No other document that
                    // is in use has changes there.
                    unsafe { sys::disown(self.addr(slot as u64 * SEG + p as u64 * page), page as usize) };
                }
            }
        }
    }
    /// The document at `off` with its latest patch, for a log that has not been opened for use. None: the patch belongs to another one.
    pub fn patched(&self, off: u64, patch: u64) -> Option<Vec<u8>> {
        Patch::read(self.rec(patch).data)?.over(self.rec(off).data, self.sum(off))
    }
    /// Do changed parts of documents take most of the memory they may have? `down`: do they still take half of it?
    pub fn full_of_patches(&self, down: bool) -> bool {
        self.patches.used.load(Relaxed) > if down { self.patches.most / 2 } else { self.patches.most / 4 * 3 }
    }
    /// How many pages of memory hold changed parts of documents.
    pub fn patched_pages(&self) -> u64 {
        self.patches.used.load(Relaxed)
    }
    fn write_over<'b>(&self, off: u64, edits: impl Iterator<Item = (u32, &'b [u8])>) {
        for (at, b) in edits {
            // SAFETY: inside the document, on pages that may be written to, see patch(). Its collection is locked, so nobody reads it.
            unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), self.addr(off + RHDR as u64 + at as u64), b.len()) };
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
    /// valid() for a record of a slot with patched documents, whose checksum only the file still fits.
    pub(super) fn valid_in_file(&self, slot: usize, pos: u64) -> bool {
        if self.packs.is_packed(slot) {
            let part = |from, n| self.packs.as_packed(slot, from, n);
            let Some(h) = part(pos, RHDR) else { return false };
            let Some(d) = part(pos + RHDR as u64, (rd32(&h) & 0xFFF_FFFF) as usize) else { return false };
            return rd32(&h) >> 28 & OP == 0 && checksum(fold, rd32(&h), rd32(&h[4..]), rd32(&h[8..]), &d) == rd32(&h[12..]);
        }
        let Ok(file) = File::open(self.path(slot)) else { return false };
        let mut h = [0; RHDR];
        if file.read_exact_at(&mut h, pos).is_err() {
            return false;
        }
        let mut d = vec![0; (rd32(&h) & 0xFFF_FFFF) as usize];
        rd32(&h) >> 28 & OP == 0 && file.read_exact_at(&mut d, pos + RHDR as u64).is_ok() && checksum(fold, rd32(&h), rd32(&h[4..]), rd32(&h[8..]), &d) == rd32(&h[12..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_add_up() {
        let base: Vec<u8> = (0..200).collect();
        let first = merged(7, &base, None, &[(10, vec![1; 4]), (100, vec![2; 8])]);
        let now = Patch::read(&first).unwrap().over(&base, 7).unwrap();
        assert!(now[10..14] == [1; 4] && now[100..108] == [2; 8] && now[14..100] == base[14..100]);
        // beside one, over one, and far from both
        let second = merged(7, &now, Patch::read(&first).as_ref(), &[(12, vec![3; 4]), (110, vec![4; 2]), (190, vec![5; 10])]);
        let p = Patch::read(&second).unwrap();
        assert_eq!(p.ranges.iter().map(|r| (r.0, r.1.len())).collect::<Vec<_>>(), [(10, 6), (100, 12), (190, 10)]);
        let d = p.over(&base, 7).unwrap();
        assert!(d[10..16] == [1, 1, 3, 3, 3, 3] && d[100..112] == [2, 2, 2, 2, 2, 2, 2, 2, 108, 109, 4, 4] && d[190..] == [5; 10]);
        assert!(p.over(&base, 8).is_none() && p.over(&base[1..], 7).is_none());
        for n in 0..second.len() {
            assert!(Patch::read(&second[..n]).is_none());
        }
    }
}

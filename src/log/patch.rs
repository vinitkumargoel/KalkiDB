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
//! A document that changes its size can't stay where it is. It gets memory of its own then, with some room behind it, and the
//! beginning of its record in the map says where that is ([MOVED]), which rec() follows. So its place in the log stays its name for
//! everybody else. There is a limit for this memory, too.
//!
//! A patch: u32 checksum of the base, u32 length of its document, u32 number of ranges; for each range u32 position in the
//! base, u32 bytes that are taken out there, u32 bytes that come in; then all bytes that come in.
//!
//! In a packed segment (see packed.rs) the changes go over a block whenever it is unpacked, and over those that are unpacked already.
//!
//! Where the newest segment is written through its map ([sys::DIRECT], Windows), all documents are written whole.
//!
//! Segments that may hold patches have the feature PATCHED. Programs that don't know it would show the documents as they were.
use super::*;

pub(super) const PATCHED: u32 = 2;
/// Smaller documents are written whole. A page of memory for each would be more than they take on the disk.
pub const LEAST: usize = if cfg!(feature = "tiny-segments") { 256 } else { 4096 };
const PAGE: u64 = 4096;
const HEAD: usize = 12;
/// Ranges with no more than this between them become one.
const NEAR: u32 = 12;

/// A bit in the length of a record that is far beyond a segment: the document is elsewhere in memory. Never in a file.
pub(super) const MOVED: u32 = 1 << 27;
/// So much of a record in the map is written over then: its head, and where the document is, how long it is, and a check of both.
const TOP: usize = RHDR + 24;

/// What a damaged file can't have by chance.
fn secret() -> u64 {
    static S: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *S.get_or_init(|| {
        let mut b = [0; 8];
        sys::random(&mut b);
        u64::from_le_bytes(b)
    })
}
/// The document that a record with [MOVED] leads to. None: it doesn't, the file is damaged.
/// # Safety
/// So many bytes as TOP can be read there, and whoever uses the document holds the lock of its collection.
pub(super) unsafe fn elsewhere<'a>(p: *const u8) -> Option<&'a [u8]> {
    // SAFETY: the caller sees to it, and only head() writes what passes the check.
    unsafe {
        let b = std::slice::from_raw_parts(p.add(RHDR), TOP - RHDR);
        let (at, n) = (rd64(b), rd64(&b[8..]));
        (rd64(&b[16..]) == (at ^ n.rotate_left(32)).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ secret()).then(|| std::slice::from_raw_parts(at as *const u8, n as usize))
    }
}
/// The beginning of a record whose document is elsewhere now.
fn head(was: &[u8; TOP], doc: &[u8]) -> [u8; TOP] {
    let mut h = *was;
    let (at, n) = (doc.as_ptr() as u64, doc.len() as u64);
    h[..4].copy_from_slice(&(rd32(was) | MOVED).to_le_bytes());
    h[RHDR..RHDR + 8].copy_from_slice(&at.to_le_bytes());
    h[RHDR + 8..RHDR + 16].copy_from_slice(&n.to_le_bytes());
    h[RHDR + 16..].copy_from_slice(&((at ^ n.rotate_left(32)).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ secret()).to_le_bytes());
    h
}
/// A document that has changed its size.
struct Grown {
    /// What the record began with.
    was: [u8; TOP],
    doc: Vec<u8>,
}

/// What is changed in a slot.
#[derive(Default)]
pub(super) struct Own {
    /// How many patched documents have changes in each page. If the slot isn't packed, these pages are our own copies.
    pages: HashMap<u32, u32>,
    /// The new bytes of all patches, by their places in the slot.
    ranges: BTreeMap<u32, Box<[u8]>>,
    /// The documents that have memory of their own, by the places of their records.
    grown: HashMap<u32, Grown>,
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
    /// Memory of such documents that somebody may still be reading.
    old: Mutex<Vec<Vec<u8>>>,
}
impl Patches {
    pub(super) fn new() -> Patches {
        Patches {
            slots: Mutex::default(), some: AtomicUsize::new(0), used: AtomicU64::new(0),
            most: if cfg!(feature = "tiny-segments") { 100 } else { (crate::work::machine() / 32 / PAGE).max(1024) },
            held: AtomicU64::new(0),
            room: if cfg!(feature = "tiny-segments") { 2 << 20 } else { (crate::work::machine() / 8).max(16 << 20) },
            old: Mutex::default(),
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
            self.held.fetch_sub(p.grown.values().map(|g| g.doc.capacity() as u64).sum(), Relaxed);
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
    /// The place in the base, how many bytes go there, and which come.
    ranges: Vec<(u32, u32, &'a [u8])>,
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
            if at < end || at.checked_add(out)? > len || new > 1 << 26 {
                return None;
            }
            let (own, more) = rest.split_at_checked(new as usize)?;
            (rest, end) = (more, at + out);
            ranges.push((at, out, own));
        }
        rest.is_empty().then_some(Patch { sum, len, ranges })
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
    fn pages(&self, doc: u64) -> BTreeSet<u32> {
        self.ranges.iter().filter(|r| !r.2.is_empty()).flat_map(|(at, _, b)| ((doc + *at as u64) / PAGE) as u32..=((doc + *at as u64 + b.len() as u64 - 1) / PAGE) as u32).collect()
    }
}
/// The pages of the slot that hold the beginning of a record.
fn top_pages(rec: u64) -> BTreeSet<u32> {
    ((rec / PAGE) as u32..=((rec + TOP as u64 - 1) / PAGE) as u32).collect()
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

impl Log {
    /// Changes a few bytes of the document at `off`, whose latest patch is at `was`. `edits` are in order and apart, and the
    /// document's collection is locked. Returns where the new patch is. None: nothing was done, and the document has to be written whole.
    pub fn patch(&self, coll: u32, rid: u32, off: u64, was: Option<u64>, edits: &[Edit]) -> Res<Option<u64>> {
        let (slot, doc) = ((off / SEG) as usize, off % SEG + RHDR as u64);
        let base = self.rec(off);
        if sys::DIRECT || base.data.len() < LEAST || self.format(slot) < FORMAT || !base.tail.is_empty() {
            return Ok(None);
        }
        let old = match was {
            None => None,
            Some(p) => match Patch::read(self.rec(p).data) {
                None => return Ok(None),
                p => p,
            },
        };
        let (pos, len) = ((off % SEG) as u32, self.length(off));
        let new = merged(self.sum(off), len, base.data, old.as_ref(), edits);
        // Each patch repeats those before it. A document gets written whole once that costs as much as it saves.
        let (n, one) = (new.len() as u64, edits.iter().map(|e| 12 + e.new.len() as u64).sum::<u64>());
        if n * 4 > base.data.len() as u64 || old.is_some() && n * n > 2 * one * base.data.len() as u64 {
            return Ok(None);
        }
        let this = Patch::read(&new).unwrap();
        // (once it has memory of its own it stays there, until it is written whole)
        let was_moved = self.moved(off).is_some();
        let moves = was_moved || !this.level();
        let had_pages = if was_moved { top_pages(pos as u64) } else { old.as_ref().map(|p| p.pages(doc)).unwrap_or_default() };
        let now = if moves { top_pages(pos as u64) } else { this.pages(doc) };
        if moves && !was_moved && self.patches.held.load(Relaxed) + base.data.len() as u64 > self.patches.room {
            return Ok(None);
        }
        let more = now.difference(&had_pages).count() as u64;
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
        let rec = New { kind: PATCH, coll, rid, data: &new, op: None };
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
        self.patches.take_pages(own, now.difference(&had_pages));
        if !was_moved {
            old.iter().for_each(|o| own.take(doc, o));
        }
        if moves {
            let g = own.grown.entry(pos).or_insert_with(|| Grown { was: self.top(off), doc: vec![] });
            let had = g.doc.capacity();
            if !was_moved || (g.doc.len() as i64 + edits.iter().map(Edit::grows).sum::<i64>()) as usize > had {
                let mut d = Vec::with_capacity(base.data.len() + base.data.len() / 16 + new.len());
                d.extend_from_slice(base.data);
                self.let_go(std::mem::replace(&mut g.doc, d));
            }
            splice::apply(&mut g.doc, edits);
            self.patches.held.fetch_add(g.doc.capacity() as u64, Relaxed);
            self.patches.held.fetch_sub(had as u64, Relaxed);
            let top = head(&g.was, &g.doc);
            own.ranges.insert(pos, top.into());
            self.give_up_pages(slot, own, had_pages.difference(&now));
            self.show_new(slots, slot, packed, &[(pos as u64, &top)]);
        } else {
            own.put(doc, &this);
            self.show_new(slots, slot, packed, &this.places(doc));
        }
        Ok(Some(at))
    }
    /// keep() for a patch that is still in use.
    pub fn keep_patch(&self, coll: u32, rid: u32, data: &[u8]) -> Res<u64> {
        let new = New { kind: PATCH, coll, rid, data, op: None };
        let sum = new.sum();
        let mut t = self.tail.lock().unwrap();
        t.patching = true;
        if !t.patched {
            self.roll(&mut t)?;
        }
        self.append(&mut t, &new, sum, true).map(|p| p.off)
    }
    /// After a start: brings a document up to its latest patch, and returns by how much that makes it longer. None: the patch belongs
    /// to another one.
    pub fn patch_again(&self, off: u64, patch: u64) -> io::Result<Option<i64>> {
        let (slot, base) = ((off / SEG) as usize, self.rec(off));
        let this = Patch::read(self.rec(patch).data).filter(|p| (p.sum, p.len as usize) == (self.sum(off), base.data.len()));
        let Some(this) = this else { return Ok(None) };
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
        if this.level() {
            self.patches.take_pages(own, this.pages(doc).iter());
            own.put(doc, &this);
            self.show_new(slots, slot, packed, &this.places(doc));
        } else {
            let pos = (off % SEG) as u32;
            let g = Grown { was: self.top(off), doc: this.over(base.data, this.sum).unwrap() };
            let top = head(&g.was, &g.doc);
            self.patches.take_pages(own, top_pages(pos as u64).iter());
            self.patches.held.fetch_add(g.doc.capacity() as u64, Relaxed);
            own.ranges.insert(pos, top.into());
            own.grown.insert(pos, g);
            self.show_new(slots, slot, packed, &[(pos as u64, &top)]);
        }
        Ok(Some(this.grows()))
    }
    /// The document at `off` is no longer in use, and with it the patch. Its pages go back to showing the file.
    pub fn unpatch(&self, off: u64, patch: u64) {
        self.dead(patch);
        let slot = (off / SEG) as usize;
        let doc = off % SEG + RHDR as u64;
        let Some(this) = Patch::read(self.rec(patch).data) else { return };
        let mut slots = self.patches.slots.lock().unwrap();
        let Some(own) = slots.get_mut(&slot) else { return };
        let pos = (off % SEG) as u32;
        let Some(g) = own.grown.remove(&pos) else {
            own.take(doc, &this);
            self.give_up_pages(slot, own, this.pages(doc).iter());
            return;
        };
        // whoever comes by the record must not follow it to memory that is gone
        own.ranges.remove(&pos);
        let packed = self.packs.is_packed(slot);
        if !packed {
            self.write_over(slot, &[(pos as u64, &g.was)]);
        }
        self.give_up_pages(slot, own, top_pages(pos as u64).iter());
        drop(slots);
        if packed {
            self.packs.again(slot, [(pos as u64, &g.was[..])].into_iter());
        }
        self.patches.held.fetch_sub(g.doc.capacity() as u64, Relaxed);
        self.let_go(g.doc);
    }
    /// Pages of the slot that one patched document less has changes in.
    fn give_up_pages<'p>(&self, slot: usize, own: &mut Own, pages: impl Iterator<Item = &'p u32>) {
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
                    unsafe { sys::disown(self.addr(slot as u64 * SEG + *p as u64 * PAGE), PAGE as usize) };
                }
            }
        }
    }
    /// Frees the memory of a document that has moved. Whoever goes through the log without the lock of a collection may still be at it.
    fn let_go(&self, d: Vec<u8>) {
        if d.capacity() == 0 {
            return;
        }
        let mut old = self.patches.old.lock().unwrap();
        old.push(d);
        if self.reading.try_write().is_ok() {
            old.clear();
        }
    }
    /// What the record at `off` begins with in the map.
    fn top(&self, off: u64) -> [u8; TOP] {
        self.bytes((off / SEG) as usize, off % SEG, off % SEG + TOP as u64).try_into().unwrap()
    }
    /// How long the document is that the record at `off` was written with.
    fn length(&self, off: u64) -> usize {
        (rd32(self.bytes((off / SEG) as usize, off % SEG, off % SEG + 4)) & (MOVED - 1)) as usize
    }
    /// The document of the record at `off`, if it has memory of its own.
    pub(super) fn moved(&self, off: u64) -> Option<&[u8]> {
        let (slot, pos) = ((off / SEG) as usize, off % SEG);
        // (a damaged file may say anything)
        if self.patches.held.load(Relaxed) == 0 || pos + TOP as u64 > self.segs[slot].used.load(Acquire) as u64 {
            return None;
        }
        // SAFETY: that much of the segment is there.
        let of = |off| unsafe { elsewhere(self.addr(off)) };
        (rd32(self.bytes(slot, pos, pos + TOP as u64)) & MOVED != 0).then(|| of(off)).flatten()
    }
    /// The document at `off` with its latest patch, for a log that has not been opened for use. None: the patch belongs to another one.
    pub fn patched(&self, off: u64, patch: u64) -> Option<Vec<u8>> {
        Patch::read(self.rec(patch).data)?.over(self.rec(off).data, self.sum(off))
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
        let mine: Vec<u64> = own.pages.keys().map(|p| *p as u64 * PAGE).filter(|p| (from..to).contains(p)).collect();
        if mine.is_empty() {
            return self.own_pages(slot, file, from, to).map(|_| true);
        }
        // Made elsewhere, and put there in one step, as readers may be at it.
        let (at, n) = (self.addr(slot as u64 * SEG + from), (to - from) as usize);
        let write = |new: *mut u8| {
            for p in mine {
                // SAFETY: both are pages of maps of ours, and `slots` is locked, so nobody writes to them.
                unsafe { std::ptr::copy_nonoverlapping(self.addr(slot as u64 * SEG + p), new.add((p - from) as usize), PAGE as usize) };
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

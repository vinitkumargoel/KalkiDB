//! The memory map that all segments are read through.
use crate::base::{fail, sys};
use crate::base::sys::{FileExt, names, private};
use std::io;
use std::fs::File;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use super::recover::header;
use super::{FEWEST, Log, SEG, packed};
use super::flush::note_end;
use super::list::copy_start;
use super::memory::COLD;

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
/// Where the newest log's files are mapped, for place_of().
pub(super) static MAPPED: AtomicUsize = AtomicUsize::new(0);
pub(super) static MAPPED_SLOTS: AtomicUsize = AtomicUsize::new(0);
/// The slot and the position in its file that an address belongs to. Fit for a signal handler: it takes no lock and no memory.
pub fn place_of(addr: usize) -> Option<(usize, usize)> {
    let at = addr.checked_sub(Some(MAPPED.load(Relaxed)).filter(|&b| b != 0)?)?;
    (at < SEG as usize * MAPPED_SLOTS.load(Relaxed)).then_some((at / SEG as usize, at % SEG as usize))
}
/// Address space for `most` slots, or for half as many as often as it takes: some kernels, as the one of 64-bit Raspberry Pi OS for
/// a Pi 3 or 4, give a process 512 GB in all.
pub(super) fn reserve(most: usize) -> io::Result<(*mut u8, usize)> {
    let mut slots = most;
    loop {
        match sys::reserve(SEG as usize * slots) {
            Ok(base) => return Ok((base, slots)),
            Err(_) if slots / 2 >= FEWEST => slots /= 2,
            Err(e) => return Err(io::Error::new(e.kind(), format!("the system gives this process less than {} GB of address space, which is needed to map the data files (it takes no memory). ulimit -v may limit it: {e}", (SEG as usize * slots) >> 30))),
        }
    }
}
/// What the newest file keeps of its room when the server stops.
pub(super) const SPARE: u64 = 64 << 10;
impl Log {
    /// Cuts the file of a segment to `len` bytes, for writing on from there. If a backup has the file too, this one gets its own.
    pub(super) fn own_file(&self, slot: usize, file: File, len: u64, grows: bool) -> io::Result<File> {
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
        if !sys::DIRECT && !shared && !packed && m.len() > len && m.len() <= len + SPARE {
            // the room that a clean stop has left
            let mut rest = vec![0; (m.len() - len) as usize];
            file.read_exact_at(&mut rest, len)?;
            if rest.iter().all(|&b| b == 0) {
                return Ok(file);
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
    pub(super) fn path(&self, slot: usize) -> PathBuf {
        self.dir.join(format!("{slot:05}.seg"))
    }
    pub(super) fn addr(&self, off: u64) -> *mut u8 {
        // SAFETY: offsets are below slots * SEG, the size of the reservation.
        unsafe { self.base.add(off as usize) }
    }
    /// Lays the file over from..to of its slot. Readers there see the same bytes before and after.
    pub(super) fn map(&self, slot: usize, file: &File, from: u64, to: u64) -> io::Result<()> {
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
    pub(super) fn measure(&self) {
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
    pub(super) fn forget(&self, slot: usize, file: &File, from: u64, len: u64) {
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
    pub(super) fn advise(&self, slot: usize, how: sys::Read) {
        sys::advise(self.addr(slot as u64 * SEG), SEG as usize, how);
    }
    /// Gives back memory and disk space that writing has not needed for a while. Called once a second.
    pub fn tidy(&self) {
        self.window.tidy();
        let plain = self.segs.iter().enumerate().filter(|(i, s)| s.seq.load(Relaxed) != 0 && !self.packs.is_packed(*i));
        self.packs.note_plain(plain.map(|(_, s)| s.used.load(Relaxed) as u64).sum());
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
    pub(super) fn lay(&self, slot: usize, from: u64, to: u64) -> io::Result<()> {
        // SAFETY: a part of our own reservation.
        unsafe { self.window.lay(self.addr(slot as u64 * SEG + from), (to - from) as usize) }
    }
    /// Shows from..to of a file, which is that long, where the slot shows nothing yet, for writing.
    pub(super) fn map_to_write(&self, slot: usize, file: &File, from: u64, to: u64) -> io::Result<()> {
        // SAFETY: a part of our own reservation. Only append() writes there, behind what anyone reads.
        unsafe { sys::map_to_write(self.addr(slot as u64 * SEG + from), (to - from) as usize, file, from) }
    }
    /// Hands to the disk what was written into the map of a segment. Its file has to be flushed after that.
    pub(super) fn flush_map(&self, slot: usize) -> io::Result<()> {
        if sys::DIRECT { sys::flush_map(self.addr(slot as u64 * SEG), SEG as usize) } else { Ok(()) }
    }
    pub(super) fn bytes(&self, slot: usize, from: u64, to: u64) -> &[u8] {
        if from < to {
            self.packs.need(slot as u64 * SEG + from, to - from);
        }
        // SAFETY: callers stay inside the file or the window, at bytes nobody writes any more.
        unsafe { std::slice::from_raw_parts(self.addr(slot as u64 * SEG + from), (to - from) as usize) }
    }
    /// Where these bytes can be read.
    #[inline(always)]
    pub(super) fn at(&self, off: u64, n: u64) -> *const u8 {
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
    pub(super) fn need(&self, off: u64, n: u64) {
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
    /// Puts plain reserved address space back in place of a segment's file.
    pub(super) fn unmap(&self, slot: usize) -> io::Result<()> {
        self.packs.take_off(slot);
        self.patches.drop_slot(slot);
        // SAFETY: a part of our own reservation that nobody reads any more.
        unsafe { sys::clear(self.addr(slot as u64 * SEG), SEG as usize)? };
        self.window.covered(self.addr(slot as u64 * SEG), SEG as usize);
        Ok(())
    }
}
impl Log {
    /// Shows a segment's file in its slot, packed or not. Returns the length of the segment.
    pub(super) fn mount(&self, slot: usize, file: &File) -> io::Result<u64> {
        let h = header(file)?;
        match packed::Pack::of(file, &h)? {
            Some(p) => {
                let len = p.len;
                self.packs.lay(slot, p, h[25])?;
                Ok(len)
            }
            None => {
                self.packs.take_off(slot);
                self.map(slot, file, 0, SEG)?;
                Ok(file.metadata()?.len().min(SEG))
            }
        }
    }
    /// Writes the first `len` bytes of a packed segment into a file as they were.
    pub(super) fn write_plain(&self, slot: usize, to: &File, len: u64) -> io::Result<()> {
        for at in (0..len).step_by(packed::BLOCK as usize) {
            // (a copy, as the kernel can't wait for a block)
            let part = self.bytes(slot, at, (at + packed::BLOCK).min(len)).to_vec();
            to.write_all_at(&part, at)?;
        }
        Ok(())
    }
}

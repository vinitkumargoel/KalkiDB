//! Which records were written since the columns looked at them.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[derive(Default)]
pub(super) struct Changed {
    pub(super) list: Vec<u32>,
    /// One bit for each record in the list.
    pub(super) bits: Vec<u64>,
}
/// The records that were written since the columns looked at them.
#[derive(Default)]
pub struct Marks {
    /// Records from here on are not in any column yet. 0: there are no columns, or too much has changed for them to be of use.
    pub(super) upto: AtomicU32,
    pub(super) changed: Mutex<Changed>,
}
impl Marks {
    #[inline(always)]
    pub fn touch(&mut self, rid: u32) {
        if rid < *self.upto.get_mut() {
            self.note(rid, true);
        }
    }
    /// `ends`: with too many of them, none are kept.
    fn note(&mut self, rid: u32, ends: bool) {
        let upto = *self.upto.get_mut() as usize;
        let c = self.changed.get_mut().unwrap();
        let (w, bit) = (rid as usize / 64, 1 << (rid % 64));
        if c.bits.len() <= w {
            c.bits.resize(upto.div_ceil(64), 0);
        }
        if c.bits[w] & bit != 0 {
            return;
        }
        c.bits[w] |= bit;
        c.list.push(rid);
        // to read them all again takes no longer then
        if ends && c.list.len() > (upto / 4).max(1024) {
            *c = Changed::default();
            *self.upto.get_mut() = 0;
        }
    }
    pub(super) fn any(&self) -> bool {
        !self.changed.lock().unwrap().list.is_empty()
    }
}

/// The same for the vectors of a collection (storage/vectors.rs), which are never given up: to look at a document again takes no longer
/// than to read it anew.
#[derive(Default)]
pub struct Touched(Marks);
impl Touched {
    #[inline(always)]
    pub fn touch(&mut self, rid: u32) {
        if rid < *self.0.upto.get_mut() {
            self.0.note(rid, false);
        }
    }
    pub(in crate::storage) fn upto(&self) -> u32 {
        self.0.upto.load(Relaxed)
    }
    /// Records up to here have been looked at.
    pub(in crate::storage) fn reach(&self, n: u32) {
        self.0.upto.store(n, Relaxed);
    }
    pub(in crate::storage) fn len(&self) -> usize {
        self.0.changed.lock().unwrap().list.len()
    }
    /// Those that take() gives next.
    pub(in crate::storage) fn next(&self, most: usize) -> Vec<u32> {
        self.0.changed.lock().unwrap().list.iter().rev().take(most).copied().collect()
    }
    /// One that has changed, which is then no longer marked.
    pub(in crate::storage) fn take(&self) -> Option<u32> {
        let mut c = self.0.changed.lock().unwrap();
        let rid = c.list.pop()?;
        c.bits[rid as usize / 64] &= !(1 << (rid % 64));
        Some(rid)
    }
}

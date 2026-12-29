//! Which records were written since the columns looked at them.
use std::sync::Mutex;
use std::sync::atomic::AtomicU32;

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
            self.note(rid);
        }
    }
    fn note(&mut self, rid: u32) {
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
        if c.list.len() > (upto / 4).max(1024) {
            *c = Changed::default();
            *self.upto.get_mut() = 0;
        }
    }
    pub(super) fn any(&self) -> bool {
        !self.changed.lock().unwrap().list.is_empty()
    }
}

//! Pieces that are there twice on several drives, because the server stopped while a volume was cleaned (clean.rs).
//!
//! As long as the volume with the one that counts lacks something, the other one may be on a drive that the first is not on. So both stay until that volume is
//! healed, and if its drives go before that, the other one takes over.
use super::{Id, Known, Spot};

/// The one that doesn't count.
pub(super) struct Twin {
    pub(super) id: Id,
    pub(super) n: u32,
    pub(super) spot: Spot,
}
impl Known {
    /// The place that counts, if it is not safe yet.
    fn other(&self, t: &Twin) -> Option<Spot> {
        let s = *self.blobs.get(&t.id)?.spots.get(t.n as usize)?;
        let hurt = |s: &Spot| self.volumes.get(&{ s.vol }).is_some_and(|v| v.doubt || v.file.spread().is_some_and(|x| x.is_hurt() || x.lacks_some(s.off, s.stored)));
        (s != t.spot && self.volumes.contains_key(&{ t.spot.vol }) && hurt(&s)).then_some(s)
    }
    pub(super) fn have_twins(&mut self, all: Vec<Twin>) {
        let all: Vec<Twin> = all.into_iter().filter(|t| self.other(t).is_some()).collect();
        self.twins.extend(all);
    }
    /// Does this volume have one that may still be needed?
    pub(super) fn has_twins(&self, vol: u64) -> bool {
        self.twins.iter().any(|t| t.spot.vol == vol && self.other(t).is_some())
    }
    /// Has the other one count where the first can't be read now, and forgets those that are not needed any more. Called every second.
    pub(super) fn tend_twins(&mut self) {
        let mut all = std::mem::take(&mut self.twins);
        all.retain(|t| self.other(t).is_some());
        let can = |k: &Known, s: &Spot| k.volumes.get(&{ s.vol }).is_some_and(|v| v.file.spread().is_none_or(|x| x.spare_left().is_some() && !x.lacks_some(s.off, s.stored)));
        for t in &mut all {
            let Some(s) = self.other(t).filter(|s| !can(self, s) && can(self, &t.spot)) else { continue };
            self.opened(&t.spot);
            self.settle(&[t.spot], true);
            self.release(&[s]);
            let b = self.blobs.get_mut(&t.id).unwrap();
            let mut spots = b.spots.to_vec();
            spots[t.n as usize] = t.spot;
            (b.spots, t.spot) = (spots.into(), s);
        }
        self.twins = all;
    }
}

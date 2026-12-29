//! A random part of a collection, for `$sample`.
use crate::storage::store::Data;
use std::collections::HashSet;

/// A random part of a collection that is being read.
pub(super) struct Lot {
    /// So many documents are still to come. Some that were drawn may be removed before they are read: then others are.
    pub(super) lacks: i64,
    pub(super) drawn: HashSet<u32>,
}
impl Lot {
    /// Places to look at under one lock.
    const MOST: usize = 20_000;
    /// Draws records that were not drawn yet. None: that takes too long, as there are few documents or many unused places.
    pub(super) fn draw(&mut self, d: &Data) -> Option<Vec<u32>> {
        let (n, places) = (d.ids.count, d.ids.len());
        let want = (self.lacks as usize).saturating_add(self.lacks as usize / 64 + 2);
        if n < 100 || want.saturating_mul(places) / n > Self::MOST {
            return None;
        }
        let mut picked = vec![];
        // Unused places are drawn again. It takes about places / n draws for each document, wherever those places are.
        for _ in 0..2 * want * places / n + 100 {
            let rid = d.ids.at((crate::base::chance::random_u64() % places as u64) as i64);
            if d.ids.off(rid).is_some() && self.drawn.insert(rid) {
                picked.push(rid);
                if picked.len() == want {
                    picked.sort_unstable();
                    return Some(picked);
                }
            }
        }
        picked.iter().for_each(|r| _ = self.drawn.remove(r));
        None
    }
    /// All records that were not drawn yet, for a collection that has become too small to draw from.
    pub(super) fn rest(&mut self, d: &Data) -> Option<Vec<u32>> {
        if d.ids.len() > Self::MOST {
            return None;
        }
        let l: Vec<u32> = (0..d.ids.len()).map(|p| d.ids.at(p as i64)).filter(|r| d.ids.off(*r).is_some() && self.drawn.insert(*r)).collect();
        (!l.is_empty()).then_some(l)
    }
}

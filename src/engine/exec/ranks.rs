//! The records that a sort has found, in order, until they are given.
use crate::storage::earlier::{Hold, Was};
use crate::storage::log::Log;
use crate::storage::store::Data;
use std::vec::IntoIter;

/// Records in the order in which they are to be given, and what gives their documents as they were when they got their places.
pub(super) struct Ranks {
    rids: IntoIter<u32>,
    /// The moment at which each was found, when that was not the same for all.
    at: Option<IntoIter<u32>>,
    /// None: they are read in a snapshot, or there are none yet.
    hold: Option<Box<Hold>>,
    /// They come in the order of an index, which others read as they go along: what was removed since, or does not match any more, is
    /// passed over then.
    pub(super) live: bool,
}
/// A record and the moment at which it was found.
pub(super) type Found = (u32, u32);
impl Ranks {
    pub(super) fn none() -> Ranks {
        Ranks { rids: vec![].into_iter(), at: None, hold: None, live: false }
    }
    /// In a snapshot, where documents do not change.
    pub(super) fn fixed(rids: Vec<u32>) -> Ranks {
        Ranks { rids: rids.into_iter(), ..Ranks::none() }
    }
    pub(super) fn new(found: impl ExactSizeIterator<Item = Found>, hold: Option<Box<Hold>>) -> Ranks {
        let mut r = Ranks { hold, ..Ranks::none() };
        r.refill(found);
        r
    }
    pub(super) fn live(self) -> Ranks {
        Ranks { live: true, ..self }
    }
    /// Gets the next ones, found with the same hold.
    pub(super) fn refill(&mut self, found: impl ExactSizeIterator<Item = Found>) {
        if self.hold.as_ref().is_none_or(|h| h.one()) {
            (self.rids, self.at) = (found.map(|x| x.0).collect::<Vec<_>>().into_iter(), None);
        } else {
            let (rids, at): (Vec<u32>, Vec<u32>) = found.unzip();
            (self.rids, self.at) = (rids.into_iter(), Some(at.into_iter()));
        }
    }
    /// The number of this moment, for what is found while the collection stays locked. In a snapshot there is only one.
    pub(super) fn moment(hold: &mut Option<Box<Hold>>, d: &Data, snapshot: bool) -> u32 {
        if snapshot { 0 } else { hold.get_or_insert_with(|| Box::new(Hold::new(d))).moment(d) }
    }
    pub(super) fn hold(&mut self) -> &mut Option<Box<Hold>> {
        &mut self.hold
    }
    pub(super) fn next(&mut self) -> Option<Found> {
        let rid = self.rids.next()?;
        Some((rid, self.at.as_mut().and_then(|a| a.next()).unwrap_or(0)))
    }
    /// Those that come next.
    pub(super) fn ahead(&self) -> &[u32] {
        self.rids.as_slice()
    }
    /// The document of one of them.
    #[inline]
    pub(super) fn doc<'a>(&self, d: &'a Data, log: &'a Log, (rid, at): Found) -> Was<'a> {
        self.hold.as_ref().map_or_else(|| Was::Lost(d.doc(log, rid)), |h| h.doc(d, log, rid, at))
    }
    /// Nobody asks any more.
    pub(super) fn end(&mut self) {
        *self = Ranks::none();
    }
}

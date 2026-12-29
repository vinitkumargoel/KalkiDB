//! Passing over keys of an index that are of no use to a query.
use crate::storage::index::Index;
use crate::types::bson::*;

/// For whoever wants only the first document of each group in an index, or the first and the last: those between are passed
/// over. Meeting some of them all the same does no harm.
pub(in crate::engine::exec) struct Leap {
    /// How many of the index's fields tell the groups apart.
    pub(in crate::engine::exec) fields: usize,
    pub(in crate::engine::exec) last: bool,
    /// Groups that were long enough for it, and those that weren't.
    pub(in crate::engine::exec) won: u32,
    pub(in crate::engine::exec) lost: u32,
}
impl Leap {
    /// So many keys of a group are gone through one by one, which is faster than looking for its end.
    pub(in crate::engine::exec) const FEW: usize = 8;
    /// The part of a key that all of its group have. None: it can't be told.
    pub(in crate::engine::exec) fn group(&self, i: &Index, key: &[u8]) -> Option<usize> {
        let mut at = 0;
        for (_, desc) in &i.def.key[..self.fields] {
            at += encoded_len(&key[at..], *desc)?;
        }
        Some(at)
    }
    /// With few long groups it only costs time.
    pub(in crate::engine::exec) fn pays(&self) -> bool {
        self.lost < 64 + self.won
    }
}

/// For keys that can't match by what a plan's `seek` says: whether they are looked for, to be passed over. As most often there are none,
/// that begins only after some documents in a row that did not match.
pub(super) struct Pass {
    pub(in crate::engine::exec) on: bool,
    missed: u32,
    /// So many it takes: more each time that it was in vain.
    pub(in crate::engine::exec) after: u32,
}
impl Default for Pass {
    fn default() -> Pass {
        Pass { on: false, missed: 0, after: Pass::FEW }
    }
}
impl Pass {
    pub(in crate::engine::exec) const FEW: u32 = 16;
    /// Notes whether a document matched.
    #[inline]
    pub(in crate::engine::exec) fn met(&mut self, hit: bool) {
        self.missed = if hit { 0 } else { self.missed + 1 };
        self.on |= self.missed >= self.after;
    }
    /// Most keys can match, though the documents may not.
    pub(in crate::engine::exec) fn stop(&mut self) {
        *self = Pass { on: false, missed: 0, after: (self.after * 2).min(1024) };
    }
}

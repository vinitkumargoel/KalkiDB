//! Where a scan is, so that it can go on there after others had the lock.
use crate::engine::plan;
use crate::storage::btree::Pos;
use crate::storage::index::Index;
use crate::storage::store::Data;

/// Where a plan has got to.
#[derive(Default)]
pub(in crate::engine::exec) struct At {
    pub(in crate::engine::exec) n: usize,     // range, id or branch
    pub(in crate::engine::exec) key: Vec<u8>, // last key read in it
    pub(in crate::engine::exec) rid: u32,     // record of a scan: the next one in a snapshot, else the last one
    pub(in crate::engine::exec) begun: bool,
    pub(in crate::engine::exec) span: Option<plan::Range>, // the keys being read, where an index is read in hops
    pub(in crate::engine::exec) again: bool,  // the key is one before the next one, which is still to be read
    pub(in crate::engine::exec) born: u64,    // the index read so far: another of the same name has other keys
}
impl At {
    /// The key is that of this record, which was not given yet: makes it the one before.
    pub(in crate::engine::exec) fn before(&mut self, rid: u32, back: bool) {
        let n = self.key.len() - 4;
        self.key[n..].copy_from_slice(&if back { rid + 1 } else { rid - 1 }.to_be_bytes());
        (self.begun, self.again) = (true, true);
    }
}
/// Where to go on in a range of an index: at its beginning, or once it has `begun` behind the last key. `again`: as in At.
pub(super) fn place(d: &Data, ix: &Index, (lo, hi): (&[u8], &[u8]), back: bool, begun: bool, key: &mut Vec<u8>, again: &mut bool) -> Pos {
    let t = &ix.tree;
    if !std::mem::take(again) && begun && !d.loose && d.by_id.as_deref().is_some_and(|i| std::ptr::eq(i, ix)) {
        // The document may have been deleted and stored again since the last batch, under another record id.
        // Nobody wants to see it twice.
        let n = key.len() - 4;
        key[n..].fill(if back { 0 } else { 255 });
    }
    match (begun, back) {
        (false, false) => t.seek(lo),
        (false, true) => t.seek_back(hi),
        (true, false) => {
            key.push(0); // just past the last key
            t.seek(key)
        }
        (true, true) => t.seek_back(key),
    }
}

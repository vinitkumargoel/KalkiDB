//! A scan that asks columns first which documents can match.
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::{At, Scan};
use crate::storage::cols;

/// A scan that asks columns which documents can't match.
#[derive(Default)]
pub(in crate::engine::exec) struct ByColumns {
    /// The fields whose columns tell. None: they are of no more use.
    pub(in crate::engine::exec) picks: Option<Vec<String>>,
    pub(in crate::engine::exec) picked: Picked,
    /// Where the scan was before these.
    pub(in crate::engine::exec) before: At,
}
impl ByColumns {
    pub(in crate::engine::exec) fn helps(&self) -> bool {
        self.picks.is_some() || self.picked.at < self.picked.list.len()
    }
}
/// Records that the columns say may match, up to where the scan has got.
#[derive(Default)]
pub(in crate::engine::exec) struct Picked {
    /// Each with the number of documents up to it.
    pub(in crate::engine::exec) list: Vec<(u32, u32)>,
    /// How many of them were looked at, and how many documents have been passed until then.
    pub(in crate::engine::exec) at: usize,
    pub(in crate::engine::exec) passed: u32,
    /// All documents in this part.
    pub(in crate::engine::exec) docs: u32,
    /// How often the next part is twice as long: whoever wants few documents should not have to wait for a long one.
    pub(in crate::engine::exec) more: u8,
    /// What is known of the filter.
    pub(in crate::engine::exec) told: cols::Told,
}
impl Picked {
    pub(in crate::engine::exec) fn pass(&mut self, docs: u32, run: &mut Run) {
        run.count.docs += (docs - self.passed) as u64;
        self.passed = docs;
    }
}
impl Scan {
    /// Forgets which records the columns have named, before the client is waited for: that may take long, and there may be many such cursors.
    pub(in crate::engine::exec) fn settle(&mut self) {
        let Some(c) = &mut self.cols else { return };
        if c.picked.at < c.picked.list.len() {
            self.at = match c.picked.at.checked_sub(1) {
                Some(n) => At { begun: true, rid: c.picked.list[n].0, ..At::default() },
                None => std::mem::take(&mut c.before),
            };
        }
        // what is known of the filter stays
        let told = std::mem::take(&mut c.picked.told);
        c.picked = Picked { told, ..Picked::default() };
    }
}

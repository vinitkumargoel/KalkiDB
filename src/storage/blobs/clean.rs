//! Taking back the space of blobs that nobody needs. Base version: they can't be found any more, but their space stays taken.
use super::{Blobs, Id};

/// What keep() has done.
#[derive(Default, Debug, Clone, Copy)]
pub struct Kept {
    pub dropped: u64,
}
impl Blobs {
    /// Forgets blobs. Who reads one of them now may go on.
    pub fn remove(&self, ids: &[Id]) {
        self.known(|k| ids.iter().for_each(|id| _ = k.blobs.remove(id)));
    }
    /// Forgets all blobs begun before `second` (since 1970) that nobody needs. Those being written stay.
    pub fn keep(&self, needed: &dyn Fn(&Id) -> bool, second: u32) -> Kept {
        let old: Vec<Id> = self.known(|k| k.blobs.keys().copied().collect());
        let old: Vec<Id> = old.into_iter().filter(|id| u32::from_be_bytes(id[..4].try_into().unwrap()) < second && !needed(id)).collect();
        self.remove(&old);
        Kept { dropped: old.len() as u64 }
    }
    /// Wins space back, if there is enough to win. Called now and then from a thread of its own.
    pub fn tidy(&self) -> std::io::Result<()> {
        Ok(())
    }
}

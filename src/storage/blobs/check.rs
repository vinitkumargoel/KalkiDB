//! Reading what is stored, slowly and in the background, to find damage before somebody needs the file. Base version: nothing.
use super::{Blobs, Id};

/// A blob that can't be read any more, and why.
#[derive(Clone, Debug)]
pub struct Hurt {
    pub id: Id,
    pub why: String,
}
impl Blobs {
    /// Checks up to so many bytes more. Goes on where the last call ended, and begins anew after the last volume.
    pub fn check_some(&self, _bytes: u64) -> std::io::Result<()> {
        Ok(())
    }
    pub fn hurt(&self) -> Vec<Hurt> {
        vec![]
    }
}

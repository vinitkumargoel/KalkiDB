//! Stored files over several drives, so that some of them may fail and no file is lost (`--filesOn`, docs/drives.md). Off by default: then
//! nothing here runs, and nothing on disk is other than it was.
//!
//! The volumes (blobs/volume.rs) stay as they are, with their records, checksums and lists. What changes is what lies below them: `Body` is
//! the bytes of a volume, which are in one file or, here, in *parts* on several drives. Each write to a volume is a *frame* of its own: it is cut into d
//! *shards*, p more are worked out from them (Reed-Solomon, code.rs), and each part gets one. So any d of the d + p parts give all of it.
//!
//! What makes it right:
//! - A frame is written once, at the end of each part, and never changed. There is no moment at which old shards go with new spare ones,
//!   as there is in a RAID where only a part of a stripe is written.
//! - Each shard has a checksum, and says of which frame it is and of which attempt to write it. So what a drive missed, what a crash
//!   left there and what went bad is told apart from what counts, without asking any other drive.
//! - Something is on disk once at least d parts that have *all* of the volume say so. One that has missed anything, or could not be flushed, counts no more
//!   until all of it has been written anew, in a file of its own that then takes the old one's place (heal.rs).
//! - A volume that was not ended in good order is only gone on with if every one of its drives is there and all agree. Else a new one is begun: a
//!   drive that is away may have what nobody here knows of.
//! - Nothing is deleted because a drive is away. What can't be made out then stays, and is looked at again when the drive is back.
//!
//! Which drives there are is known in the data directory (conf.rs), and each drive says in a file which one it is. An empty directory where a drive should be is
//! no drive: most likely it isn't mounted.
mod code;
mod conf;
mod drive;
mod heal;
mod open;
mod part;
mod place;
mod pool;
#[cfg(test)]
mod sim;
#[cfg(test)]
mod tests;

pub use drive::How;
pub use place::{AFAR, Local, Place, Places, Room, Shard};
pub use pool::{Drives, Shown, State};
pub(in crate::storage) use body::Body;
pub(in crate::storage) use part::Spread;

mod body;

#[cfg(test)]
thread_local!(pub(in crate::storage) static NOTES: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(vec![]) });
/// TRACE
pub(in crate::storage) fn note(_s: impl FnOnce() -> String) {
    #[cfg(test)]
    NOTES.with(|n| n.borrow_mut().push(_s()));
}

/// Does this directory of volumes name drives?
#[cfg(feature = "embed")]
pub(in crate::storage) fn known(dir: &std::path::Path) -> bool {
    conf::file(dir).exists()
}

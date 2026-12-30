//! The content of files, beside the log: what the S3 door stores, in volumes of their own under `files/` in the data directory.
//!
//! What is known of a file (its name, size, type) is a document, its card, and lives in the log like any other (doors/files). A card
//! names blobs by their ids. A blob is written once, whole, and never changed. It is on disk before the card that names it is written,
//! so a card never names something that is not there. The other way round is allowed: a blob without a card is a leftover, of an upload
//! that never ended or a file that was deleted, and whoever knows the cards tells the store what to keep (clean.rs).
//!
//! Where a blob is stands nowhere but in the volumes: ids are the same on all members of a replica set, places are not.
//!
//! Locks, in this order: `sync`, `tail`, `known`. None is held while a reader waits for a client.
mod check;
mod clean;
mod open;
mod read;
mod volume;
mod write;
#[cfg(test)]
mod tests;

pub use check::Hurt;
pub use clean::Kept;
pub use read::Reader;
pub use volume::{PIECE, SIZE};
pub use write::Writer;

use crate::base::lock::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use volume::Volume;

/// Of a blob. The first four bytes are the second it was begun in, as in an ObjectId.
pub type Id = [u8; 12];
/// The directory of the volumes, in the data directory.
pub const DIR: &str = "files";

/// Where a piece is: the volume, the offset of its record, and how many bytes of the file it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::storage) struct Spot {
    vol: u64,
    off: u32,
    len: u32,
}
/// A blob that is whole.
#[derive(Clone, Debug)]
struct Blob {
    len: u64,
    spots: Arc<[Spot]>,
}
/// What there is.
#[derive(Default)]
struct Known {
    blobs: HashMap<Id, Blob>,
    volumes: HashMap<u64, Arc<Volume>>,
    /// Blobs that are being written: nobody can find them, and nobody may take them for leftovers.
    open: HashSet<Id>,
}
/// The volume that is written to.
#[derive(Default)]
struct Tail {
    vol: Option<Arc<Volume>>,
    /// Where the next record goes.
    pos: u64,
    looked: bool,
}
/// The newest volume as it is on disk, for a backup or a copy.
pub struct Info {
    pub id: u64,
    pub path: PathBuf,
    /// So many bytes of it are on disk and will never change.
    pub bytes: u64,
    /// Nothing will be added to it any more.
    pub full: bool,
}
#[derive(Default, Clone, Copy, Debug)]
pub struct Usage {
    pub blobs: u64,
    /// Bytes of files that can be read, and of the volumes that hold them.
    pub live: u64,
    pub used: u64,
    pub volumes: u64,
}
pub struct Blobs {
    dir: PathBuf,
    known: Mutex<Known>,
    tail: Mutex<Tail>,
    /// Held during a flush: whoever comes meanwhile waits, and often finds that his bytes went along.
    sync: Mutex<()>,
}
/// The file of a volume in a data directory.
pub fn volume_file(data: &Path, id: u64) -> PathBuf {
    data.join(DIR).join(volume::name(id))
}
/// The volumes that lie in a data directory, whatever state they are in, oldest first.
pub fn volumes_in(data: &Path) -> std::io::Result<Vec<(u64, PathBuf)>> {
    let files = match std::fs::read_dir(data.join(DIR)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        r => r?,
    };
    let mut v = vec![];
    for f in files {
        let p = f?.path();
        v.extend(volume::id_of(&p).map(|id| (id, p)));
    }
    v.sort();
    Ok(v)
}
impl Blobs {
    /// Does something with what is known.
    fn known<T>(&self, f: impl FnOnce(&mut Known) -> T) -> T {
        f(&mut self.known.lock().unwrap())
    }
    /// How long a blob is, if it is here and whole.
    pub fn len(&self, id: &Id) -> Option<u64> {
        self.known(|k| k.blobs.get(id).map(|b| b.len))
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn usage(&self) -> Usage {
        self.known(|k| Usage {
            blobs: k.blobs.len() as u64,
            live: k.blobs.values().map(|b| b.len).sum(),
            used: k.volumes.values().map(|v| v.end()).sum(),
            volumes: k.volumes.len() as u64,
        })
    }
    /// All volumes, oldest first, as far as they are on disk. Blobs that are whole when this is called are in them.
    pub fn volumes(&self) -> std::io::Result<Vec<Info>> {
        self.flush()?;
        let t = self.tail.lock().unwrap();
        let (tail, looked) = (t.vol.as_ref().map(|v| v.id), t.looked);
        let mut all: Vec<Info> = self.known(|k| {
            // after a start nobody has decided yet whether the newest one is gone on with
            let tail = if looked { tail } else { k.volumes.keys().max().copied() };
            k.volumes.values().map(|v| Info { id: v.id, path: v.path.clone(), bytes: v.synced(), full: tail != Some(v.id) }).collect()
        });
        drop(t);
        all.sort_by_key(|v| v.id);
        Ok(all)
    }
}

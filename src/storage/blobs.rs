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
mod busy;
mod check;
mod clean;
mod drives;
mod footer;
mod hands;
mod mend;
mod open;
mod pack;
mod packing;
mod read;
mod repair;
mod shared;
mod spots;
mod twins;
mod sound;
mod volume;
mod walk;
mod write;
#[cfg(test)]
mod tests;

pub use check::{Hurt, Owner};
pub use clean::REMEMBERED;
pub use pack::{MOST, Piece, front};
pub use mend::Mended;
pub use read::Reader;
pub use repair::repair;
pub use sound::{FRONT, renamed, sound};
pub use volume::PIECE;
pub use write::Writer;

use crate::base::lock::Mutex;
use crate::storage::spread::{Body, Drives, Places};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::io;
use std::sync::{Arc, RwLock};
use std::sync::atomic::{AtomicBool, Ordering::*};
use clean::Needs;
use volume::Volume;

/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    packing::forked();
    read::forked();
    shared::forked();
}
/// Of a blob. The first four bytes are the second it was begun in, as in an ObjectId.
pub type Id = [u8; 12];
/// The directory of the volumes, in the data directory.
pub const DIR: &str = "files";

/// Where a piece is: the volume, the offset of its record, how many bytes of the file it holds, and how many are stored for them. (Packed,
/// as there is one in memory for each file: so the compressed length costs nothing.)
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C, packed(4))]
pub(in crate::storage) struct Spot {
    vol: u64,
    off: u32,
    len: u32,
    stored: u32,
}
impl Spot {
    fn of(vol: u64, off: u64, h: &volume::Head) -> Spot {
        Spot { vol, off: off as u32, len: h.content(), stored: h.len }
    }
}
/// A blob that is whole.
#[derive(Clone, Debug)]
struct Blob {
    len: u64,
    spots: spots::Spots,
}
/// What there is.
#[derive(Default)]
struct Known {
    blobs: HashMap<Id, Blob>,
    /// How long all of them are together.
    bytes: u64,
    volumes: HashMap<u64, Arc<Volume>>,
    /// Blobs that are being written: nobody can find them, and nobody may take them for leftovers.
    open: HashSet<Id>,
    /// What each volume holds that is needed (clean.rs).
    needs: Needs,
    /// Pieces of blobs that are not whole here. The others may be on drives that are away (drives.rs).
    rest: HashMap<Id, open::Parts>,
    /// Pieces that are there twice, and may still be needed.
    twins: Vec<twins::Twin>,
}
/// The volume that is written to.
#[derive(Default)]
struct Tail {
    vol: Option<Arc<Volume>>,
    /// Where the next record goes.
    pos: u64,
    /// The newest one that a start has found has been looked at, whether it takes more.
    looked: bool,
}
/// The newest volume as it is on disk, for a backup or a copy.
pub struct Info {
    pub id: u64,
    pub path: PathBuf,
    /// So many bytes of it are on disk and will never change. They end with the last record: a list behind it (footer.rs) is not counted.
    pub bytes: u64,
    /// Nothing will be added to it any more.
    pub full: bool,
    /// It is spread over several drives, so there is no file at `path`. (It can be read for as long as this lives.)
    body: Option<Body>,
}
impl Info {
    /// Is it one file, which can be linked?
    pub fn is_file(&self) -> bool {
        self.body.is_none()
    }
    /// Its bytes from the beginning. None: it has been deleted.
    pub fn open(&self) -> io::Result<Option<Bytes>> {
        match &self.body {
            Some(b) => Ok(Some(Bytes { body: b.clone(), at: 0 })),
            None => match std::fs::File::open(&self.path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                r => Ok(Some(Bytes { body: r?.into(), at: 0 })),
            },
        }
    }
}
/// Reads a volume from one end to the other, whatever it lies on, and also when it has been deleted meanwhile.
pub struct Bytes {
    body: Body,
    at: u64,
}
impl Bytes {
    /// Goes on from there.
    pub fn from(mut self, at: u64) -> Bytes {
        self.at = at;
        self
    }
    pub fn len(&self) -> io::Result<u64> {
        self.body.len()
    }
}
impl io::Read for Bytes {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.body.read_at(b, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}
#[derive(Default, Clone, Copy, Debug)]
pub struct Usage {
    pub blobs: u64,
    /// Bytes of files that can be read, and of the volumes that hold them.
    pub live: u64,
    pub used: u64,
    pub volumes: u64,
    /// Bytes of records that belong to no blob any more, or not yet.
    pub dead: u64,
    /// Blobs that a check or a reader has found damaged, but for those that no file needs.
    pub damaged: u64,
}
pub struct Blobs {
    dir: PathBuf,
    known: Mutex<Known>,
    tail: Mutex<Tail>,
    /// Held during a flush: whoever comes meanwhile waits, and often finds that his bytes went along.
    sync: Mutex<()>,
    /// Since when the disk is at the same write or flush.
    since: busy::Since,
    /// New pieces are compressed, and old ones by and by (`--compress`).
    packs: AtomicBool,
    /// What new files have in common with others, and what is known for the next such dictionary. (`learned` is taken before all others.)
    shared: Mutex<Option<Arc<shared::Shared>>>,
    learned: Mutex<shared::Learned>,
    /// This member may have to go on with a backup that another one makes, and then needs what that one had yet to send.
    heir: AtomicBool,
    checks: check::Checks,
    /// New volumes go to these drives, if there are some.
    drives: RwLock<Option<Arc<Drives>>>,
    /// What makes a drive of its name.
    places: Arc<dyn Places>,
}
/// The file of a volume in a data directory.
pub fn volume_file(data: &Path, id: u64) -> PathBuf {
    data.join(DIR).join(volume::name(id))
}
/// Does this data directory have files on several drives?
#[cfg(feature = "embed")]
pub fn on_drives(data: &Path) -> bool {
    crate::storage::spread::known(&data.join(DIR))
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
    /// From here on new files are compressed where that helps, and those that are there already in the background.
    pub fn compress(&self) {
        self.packs.store(true, Release);
    }
    /// A backup of all changes is made here, or by another member until this one takes over.
    pub fn is_heir(&self) -> bool {
        self.heir.load(Acquire)
    }
    pub fn make_heir(&self) {
        self.heir.store(true, Release);
    }
    fn packs(&self) -> bool {
        self.packs.load(Acquire)
    }
    /// May there be compressed pieces in new volumes? Once there are some, older versions can't open the directory anyway.
    pub fn may_be_packed(&self) -> bool {
        self.packs() || self.known(|k| k.volumes.values().any(|v| v.format > volume::PLAIN))
    }
    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn usage(&self) -> Usage {
        let damaged = self.damaged();
        self.known(|k| {
            let records: u64 = k.volumes.values().map(|v| if v.full() { v.records_end() } else { v.end() } - volume::HEADER).sum();
            // (asked for every second: nothing here may go through all blobs)
            let needed = k.needed();
            debug_assert_eq!((needed, k.bytes), k.recount(), "the running sums are wrong");
            Usage {
                blobs: k.blobs.len() as u64,
                live: k.bytes,
                used: k.volumes.values().map(|v| v.end()).sum(),
                volumes: k.volumes.len() as u64,
                dead: records.saturating_sub(needed),
                damaged,
            }
        })
    }
    /// All volumes, oldest first, as far as they are on disk. Blobs that are whole when this is called are in them.
    pub fn volumes(&self) -> std::io::Result<Vec<Info>> {
        self.flush()?;
        let mut all: Vec<Info> = self.known(|k| k.volumes.values().map(|v| Info { id: v.id, path: v.path.clone(), bytes: v.records_end(), full: v.full(), body: v.file.spread().map(|_| v.file.clone()) }).collect());
        all.sort_by_key(|v| v.id);
        // one without a list is full too if there is a newer one. The newest may be written to again, though nobody has yet since a start
        let older = all.len().saturating_sub(1);
        all[..older].iter_mut().for_each(|v| v.full = true);
        Ok(all)
    }
}

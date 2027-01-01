//! Where backups are kept away from the database (archive.rs), and the form they have there: objects with a name and some bytes,
//! each written once and as a whole.
//!
use crate::base::sys::OpenOptionsExt;
use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

mod folder;
pub(crate) mod s3;
mod seal;
pub use seal::Key;
use seal::{Opened, Sealed, damaged, name_of};

/// One object, as a list shows it.
pub(super) struct Item {
    pub(super) name: String,
    pub(super) bytes: u64,
    /// When it was written, in milliseconds, by the clock of the place.
    pub(super) at: i64,
}
/// A place that keeps objects. Their names have slashes in them, like paths.
pub(super) trait Place: Send + Sync {
    /// Writes an object. It appears as a whole or not at all, and takes the place of one with the same name.
    fn put(&self, name: &str, from: &mut dyn Read) -> io::Result<()>;
    /// Writes a small object if there is none with this name. False: there is one, which stays as it is.
    fn put_new(&self, name: &str, b: &[u8]) -> io::Result<bool>;
    fn get(&self, name: &str) -> io::Result<Box<dyn Read>>;
    /// All objects whose names begin with this, which ends with a slash, in the order of their names.
    fn list(&self, under: &str) -> io::Result<Vec<Item>>;
    /// What comes between `under` and the next slash.
    fn groups(&self, under: &str) -> io::Result<Vec<String>>;
    /// It need not be there.
    fn delete(&self, name: &str) -> io::Result<()>;
    /// Deletes what a server has left that was killed while it wrote, if it is older than so many milliseconds.
    fn sweep(&self, _older: i64) -> io::Result<()> {
        Ok(())
    }
}
/// The place that an option names.
pub(super) fn open(at: &str) -> io::Result<Box<dyn Place>> {
    if let Some(b) = at.strip_prefix("s3://") {
        return Ok(Box::new(s3::Bucket::open(b).map_err(io::Error::other)?));
    }
    if at.contains("://") {
        return Err(io::Error::other(format!("{at}: only directories and s3:// can be used")));
    }
    let root = PathBuf::from(at);
    if !root.is_absolute() {
        return Err(io::Error::other(format!("{at} is not an absolute path")));
    }
    // a disk that is not mounted must not be taken for an empty one, so it is not made here
    match root.metadata() {
        Ok(m) if m.is_dir() => Ok(Box::new(folder::Folder { root })),
        Ok(_) => Err(io::Error::other(format!("{at} is not a directory"))),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(io::Error::other(format!("{at} does not exist: make the directory, or see whether its disk is mounted"))),
        Err(e) => Err(io::Error::new(e.kind(), format!("{at}: {e}"))),
    }
}

/// A place and the key for what is in it.
pub(super) struct Vault {
    pub(super) place: Box<dyn Place>,
    pub(super) key: Option<Key>,
}
impl Vault {
    pub(super) fn put(&self, name: &str, from: &mut dyn Read) -> io::Result<()> {
        self.place.put(name, &mut Sealed::new(self.key.as_ref(), name, from)?)
    }
    /// A document as `put_doc` would write it.
    pub(super) fn sealed(&self, name: &str, d: &[u8]) -> io::Result<Vec<u8>> {
        let mut v = vec![];
        Sealed::new(self.key.as_ref(), name, &mut &d[..])?.read_to_end(&mut v)?;
        Ok(v)
    }
    pub(super) fn get(&self, name: &str) -> io::Result<Opened> {
        Opened::new(self.key.as_ref(), name, self.place.get(name)?)
    }
    pub(super) fn put_doc(&self, name: &str, d: &[u8]) -> io::Result<()> {
        self.put(name, &mut &d[..])
    }
    pub(super) fn get_doc(&self, name: &str) -> io::Result<Vec<u8>> {
        let mut v = vec![];
        self.get(name)?.read_to_end(&mut v)?;
        if crate::types::bson::validate(&v).is_err() {
            return Err(damaged(name, "is damaged"));
        }
        Ok(v)
    }
    pub(super) fn name_of(&self, from: &mut dyn Read) -> io::Result<String> {
        name_of(self.key.as_ref(), from)
    }
    /// Writes an object into a new file, which is on disk when this returns.
    pub(super) fn fetch(&self, name: &str, to: &Path) -> io::Result<u64> {
        let mut f = File::options().write(true).create_new(true).mode(0o600).open(to)?;
        let n = io::copy(&mut self.get(name)?, &mut f)?;
        f.flush()?;
        f.sync_all()?;
        Ok(n)
    }
}

//! A copy of the whole database in a new directory, while reads and writes go on. createBackup leaves it there, and --backupTo
//! sends it away.
//!
//! The log is only ever added to, and any beginning of it is a state the database was in. So a backup needs hard links to the
//! full segments, a copy of the newest one and the catalog of that moment. It is what a power cut at that moment would have
//! left, and opens like any other data directory. Links take no space until the server cleans a segment that a backup has.
//! The saved indexes come along, so that the first start on the backup need not build them. See indexes().
use crate::backups::files::{CATALOG, MEMBER};
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt};
use crate::replication::repl::Repl;
use crate::storage::store::{Db, older_catalogs};
use std::fs::hard_link;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// MongoDB's code for a backup that cannot be made.
pub(super) const CANNOT: i32 = 268;

/// How large a copy is.
pub(super) struct Size {
    pub(super) bytes: u64,
    /// The others are shared with the database.
    pub(super) copied: u64,
}
/// Where a copy lies until it is complete.
pub(super) fn unfinished(to: &Path) -> PathBuf {
    let mut part = to.as_os_str().to_owned();
    part.push(".partial");
    part.into()
}
/// Makes a copy, which appears at `to` when it is complete and on disk.
pub(super) fn take(db: &Db, to: &Path) -> Res<Size> {
    let part = unfinished(to);
    if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&part) {
        let why = if e.kind() == ErrorKind::AlreadyExists { "it is there already. Another backup is being made, or one was cut short: then delete it".into() } else { e.to_string() };
        return err(CANNOT, format!("cannot make {}: {why}", part.display()));
    }
    let r = fill(db, &part).and_then(|n| {
        std::fs::rename(&part, to)?;
        sys::sync_dir(to.parent().unwrap())?;
        Ok(n)
    });
    if r.is_err() {
        // made above, or already in its place under the other name
        let _ = std::fs::remove_dir_all(&part);
    }
    r
}
fn fill(db: &Db, dir: &Path) -> Res<Size> {
    // most of the work of the flush below, before anything is locked
    db.log.sync();
    if db.log.tight_for(crate::storage::log::SEG) {
        return Err(sys::disk_full().into());
    }
    // Before the log: a start uses such a file only if the log goes at least as far as it did when the file was done.
    let indexes = indexes(&db.dir, dir);
    let still = db.log.reading.read().unwrap();
    // Who changes the catalog flushes the log with it locked, and writes that depend on the change come later.
    let cat = db.catalog()?;
    let n = db.log.copy_to_dir(dir, still, || {
        link(&db.dir.join(CATALOG), dir)?;
        // for a rollback of the member that begins with this
        older_catalogs(&db.dir)?.iter().try_for_each(|c| link(&c.1, dir))?;
        drop(cat);
        Ok(())
    });
    let (bytes, copied) = n.or_else(|e| match e {
        e if sys::other_disk(&e) => err(CANNOT, "a backup shares files with the data directory, so it must be on the same file system and mount. Make it there, then copy it to where it is to be kept"),
        _ => Err(e.into()),
    })?;
    // After the log: it must not know of less than the records do, such as the newest term.
    link(&db.dir.join(MEMBER), dir)?;
    if Repl::half(dir)? {
        return err(CANNOT, "this member is still copying its data from another one");
    }
    sys::sync_dir(dir)?;
    Ok(Size { bytes: bytes + indexes, copied })
}
/// Links the saved indexes and returns their bytes. The server only ever replaces or deletes these files, so what is linked is
/// complete and stays as it is. They may be older than the log, or of collections that are dropped before the catalog is linked: a
/// start on the backup looks at that as every start does (saved.rs), and builds what it can't use. So nothing that goes wrong here is
/// a reason to have no backup, and nothing waits for a file that is just being written, or for these to be on disk.
fn indexes(from: &Path, to: &Path) -> u64 {
    let files = std::fs::read_dir(from).into_iter().flatten().flatten().map(|f| f.path());
    let linked = files.filter(|f| f.extension().is_some_and(|x| x == "idx")).filter_map(|f| {
        let new = to.join(f.file_name()?);
        hard_link(&f, &new).ok()?;
        Some(new.metadata().ok()?.len())
    });
    linked.sum()
}
/// Links a file that is only ever replaced, never changed. It need not be there.
fn link(file: &Path, dir: &Path) -> io::Result<()> {
    match hard_link(file, dir.join(file.file_name().unwrap())) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

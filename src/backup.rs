//! createBackup: a copy of the whole database in a new directory, while reads and writes go on.
//!
//! The log is only ever added to, and any beginning of it is a state the database was in. So a backup needs hard links to the
//! full segments, a copy of the newest one and the catalog of that moment. It is what a power cut at that moment would have
//! left, and opens like any other data directory. Links take no space until the server cleans a segment that a backup has.
//! The saved indexes come along, so that the first start on the backup need not build them. See indexes().
use crate::bson::*;
use crate::cmd::Cx;
use crate::err::*;
use crate::repl::Repl;
use crate::store::{Db, older_catalogs};
use std::fs::{File, hard_link};
use std::io::{self, ErrorKind};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// MongoDB's code for a backup that cannot be made.
const CANNOT: i32 = 268;

pub fn create(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let to = match get(cx.body, b"backupDir") {
        None => return err(40414, "BSON field 'createBackup.backupDir' is missing but a required field"),
        Some(e) if e.t != STR => return err(TYPE, format!("BSON field 'createBackup.backupDir' is the wrong type '{}', expected type 'string'", type_name(e.t))),
        Some(e) => target(&cx.srv.db.dir, Path::new(e.as_str().unwrap_or("")))?,
    };
    let (bytes, copied) = cx.srv.db.backup(&to)?;
    crate::server::say('I', "COMMAND", &format!("backup: {bytes} bytes in {}, {copied} of them copied", to.display()));
    o.str("backupDir", &to.to_string_lossy());
    o.i64("bytes", bytes as i64);
    o.i64("copiedBytes", copied as i64);
    Ok(())
}
/// The directory to make, once it is clear that nothing is in its place.
fn target(data: &Path, to: &Path) -> Res<PathBuf> {
    // a name alone, which begins with "backup", is a directory inside the data directory: the dashboard need not know where that is
    let inside = to.components().eq(to.file_name().map(std::path::Component::Normal)) && to.as_os_str().as_encoded_bytes().starts_with(b"backup");
    let full = if inside { data.canonicalize()?.join(to) } else { to.to_path_buf() };
    let to = full.as_path();
    let (Some(parent), Some(name), true) = (to.parent(), to.file_name(), to.is_absolute()) else {
        return bad("backupDir must be an absolute path to a new directory");
    };
    let parent = parent.canonicalize().or_else(|e| err(CANNOT, format!("cannot make a backup in {}: {e}", parent.display())))?;
    if data.canonicalize()? == parent && !name.as_encoded_bytes().starts_with(b"backup") {
        return bad("the name of a backup directly inside the data directory must begin with \"backup\", to tell it from the server's own files");
    }
    let to = parent.join(name);
    match std::fs::read_dir(&to).map(|mut d| d.next().is_none()) {
        Ok(true) => Ok(to), // someone has made it for us
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(to),
        Ok(false) => err(CANNOT, format!("{} is not empty", to.display())),
        Err(e) => err(CANNOT, format!("cannot make a backup at {}: {e}", to.display())),
    }
}
impl Db {
    /// Makes a backup, which appears at `to` when it is complete and on disk. Returns its bytes, and how many of them were copied.
    fn backup(&self, to: &Path) -> Res<(u64, u64)> {
        let mut part = to.as_os_str().to_owned();
        part.push(".partial");
        let part = PathBuf::from(part);
        if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&part) {
            let why = if e.kind() == ErrorKind::AlreadyExists { "it is there already. Another backup is being made, or one was cut short: then delete it".into() } else { e.to_string() };
            return err(CANNOT, format!("cannot make {}: {why}", part.display()));
        }
        let r = self.fill(&part).and_then(|n| {
            std::fs::rename(&part, to)?;
            File::open(to.parent().unwrap())?.sync_all()?;
            Ok(n)
        });
        if r.is_err() {
            // made above, or already in its place under the other name
            let _ = std::fs::remove_dir_all(&part);
        }
        r
    }
    fn fill(&self, dir: &Path) -> Res<(u64, u64)> {
        // most of the work of the flush below, before anything is locked
        self.log.sync();
        if self.log.tight_for(crate::log::SEG) {
            return Err(io::Error::from_raw_os_error(libc::ENOSPC).into());
        }
        // Before the log: a start uses such a file only if the log goes at least as far as it did when the file was done.
        let indexes = indexes(&self.dir, dir);
        let still = self.log.reading.read().unwrap();
        // Who changes the catalog flushes the log with it locked, and writes that depend on the change come later.
        let cat = self.catalog()?;
        let n = self.log.copy_to_dir(dir, still, || {
            link(&self.dir.join("catalog"), dir)?;
            // for a rollback of the member that begins with this
            older_catalogs(&self.dir)?.iter().try_for_each(|c| link(&c.1, dir))?;
            drop(cat);
            Ok(())
        });
        let (bytes, copied) = n.or_else(|e| match e.raw_os_error() {
            Some(libc::EXDEV) => err(CANNOT, "a backup shares files with the data directory, so it must be on the same file system and mount. Make it there, then copy it to where it is to be kept"),
            _ => Err(e.into()),
        })?;
        // After the log: it must not know of less than the records do, such as the newest term.
        link(&self.dir.join("replset"), dir)?;
        if Repl::half(dir)? {
            return err(CANNOT, "this member is still copying its data from another one");
        }
        File::open(dir)?.sync_all()?;
        Ok((bytes + indexes, copied))
    }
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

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
use crate::storage::blobs::{Bytes, DIR, Info, volume_file, volumes_in};
use crate::storage::log::SEG;
use crate::storage::store::{Db, older_catalogs};
use std::collections::HashSet;
use std::fs::hard_link;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

/// MongoDB's code for a backup that cannot be made.
pub(super) const CANNOT: i32 = 268;

const OTHER_DISK: &str = "a backup shares files with the data directory, so it must be on the same file system and mount. Make it there, then copy it to where it is to be kept";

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
/// Makes a copy, which appears at `to` when it is complete and on disk. It lacks the content of stored files, which --backupTo sends by
/// itself.
pub(super) fn take(db: &Db, to: &Path) -> Res<Size> {
    make(to, |dir| fill(db, dir))
}
/// The same with the content of stored files.
///
/// A card is written when its content is on disk, so the volumes are looked at after the log: then they have all that its cards name.
/// But a file may be deleted just after the log was copied, and its volume go with it. So those that are there before the log get their
/// links before it too. What still can be missing is a file that was both stored and deleted while this ran.
pub(super) fn take_all(db: &Db, to: &Path) -> Res<Size> {
    sound(db, &|_| true, &crate::base::work::check)?;
    make(to, |dir| {
        let v = Volumes::begin(db, dir)?;
        let (log, files) = (fill(db, dir)?, v.end(db, dir)?);
        sys::sync_dir(dir)?;
        Ok(Size { bytes: log.bytes + files.bytes, copied: log.copied + files.copied })
    })
}
/// Refuses a copy of damaged files: no server starts from those. What nobody has looked at since the start is checked first, and the files
/// that are `new` to whoever gets the copy: they may have been damaged after they were checked. `go` may end that.
pub(super) fn sound(db: &Db, new: &dyn Fn(&Path) -> bool, go: &dyn Fn() -> Res<()>) -> Res<()> {
    if let Some(off) = db.log.check_all(new, go)? {
        db.found_hurt(off);
        return err(DAMAGED, format!("{} A backup of it could not be restored, so none is made", db.told(off)));
    }
    db.still_hurt().map_or(Ok(()), |why| err(DAMAGED, format!("{why}. A backup of them could not be restored, so none is made")))
}
fn make(to: &Path, fill: impl FnOnce(&Path) -> Res<Size>) -> Res<Size> {
    let part = unfinished(to);
    if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(&part) {
        let why = if e.kind() == ErrorKind::AlreadyExists { "it is there already. Another backup is being made, or one was cut short: then delete it".into() } else { e.to_string() };
        return err(CANNOT, format!("cannot make {}: {why}", part.display()));
    }
    let r = fill(&part).and_then(|n| {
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
    if db.log.tight_for(SEG) {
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
        e if sys::other_disk(&e) => err(CANNOT, OTHER_DISK),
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
/// The volumes of stored files on their way into a copy.
struct Volumes {
    /// Those that have a link.
    linked: HashSet<u64>,
    /// The one that was being written to at first, and those on several drives, which can't be linked. Open, they can be read even if they are deleted.
    first: Vec<(u64, Bytes, u64)>,
}
impl Volumes {
    fn begin(db: &Db, dir: &Path) -> Res<Volumes> {
        db.blobs.all_in_reach()?;
        let mut v = Volumes { linked: HashSet::new(), first: vec![] };
        for i in db.blobs.volumes()? {
            if i.full && i.is_file() {
                v.link(&i, dir)?;
            } else {
                v.first.extend(i.open()?.map(|f| (i.id, f, if i.full { i.bytes } else { 0 })));
            }
        }
        Ok(v)
    }
    /// Links a full volume, which never changes. False: it is gone, so nothing in it was needed any more, or it was moved.
    fn link(&mut self, i: &Info, dir: &Path) -> Res<bool> {
        let to = volume_file(dir, i.id);
        if self.linked.is_empty() {
            sys::private_dirs(to.parent().unwrap())?;
        }
        match hard_link(&i.path, &to) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) if sys::other_disk(&e) => return err(CANNOT, OTHER_DISK),
            r => r?,
        }
        Ok(self.linked.insert(i.id))
    }
    fn end(mut self, db: &Db, dir: &Path) -> Res<Size> {
        db.blobs.all_in_reach()?;
        let (mut copied, mut all) = (0, db.blobs.volumes()?);
        let mut copy = |id: u64, from: Bytes, n: u64| -> Res<()> {
            if sys::disk(dir).is_some_and(|(all, _, free)| free < (4 * SEG).min(all / 4) + n) {
                return Err(sys::disk_full().into());
            }
            let to = volume_file(dir, id);
            sys::private_dirs(to.parent().unwrap())?;
            let mut new = sys::private(&to)?;
            if io::copy(&mut from.take(n), &mut new)? < n {
                return Err(io::Error::from(ErrorKind::UnexpectedEof).into());
            }
            copied += n;
            Ok(new.sync_all()?)
        };
        all.retain(|i| !self.linked.contains(&i.id));
        for i in &all {
            if i.full && i.is_file() {
                self.link(i, dir)?;
            } else if let Some(f) = i.open()? {
                copy(i.id, f, i.bytes)?;
                self.linked.insert(i.id);
            }
        }
        // it is gone since: what it had in the end is still in the open file
        for (id, f, n) in std::mem::take(&mut self.first) {
            if !self.linked.contains(&id) {
                let n = if n > 0 { n } else { f.len()? };
                copy(id, f, n)?;
            }
        }
        let bytes = volumes_in(dir)?.iter().map(|v| v.1.metadata().map(|m| m.len())).sum::<io::Result<u64>>()?;
        if bytes > 0 {
            sys::sync_dir(&dir.join(DIR))?;
        }
        Ok(Size { bytes, copied })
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

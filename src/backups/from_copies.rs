//! Restores from two copies that createBackup made: the older one is the data to begin with, and the log in the newer one has the
//! changes after it.
use crate::backups::content;
use crate::backups::files::{self, CATALOG, MEMBER};
use crate::backups::forward::{Replay, describe};
use crate::backups::moment::{Before, Turn, when};
use crate::backups::restore::{Done, failed_at, text};
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt, OpenOptionsExt};
use crate::replication::records::{Place, place, same_time};
use crate::replication::repl::Repl;
use crate::storage::log::{Log, Stamp};
use crate::storage::store::Db;
use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

/// Bytes of records made ready at once.
const BATCH: u64 = 4 << 20;

pub(super) struct Copies {
    pub(super) backup: PathBuf,
    /// It may also be the data directory of a server that has stopped.
    pub(super) changes: PathBuf,
    pub(super) before: Before,
    /// Go on if files are damaged.
    pub(super) even: bool,
}
impl Copies {
    /// Makes sure that nobody changes them while what this returns is there.
    pub(super) fn hold(&self) -> Res<Vec<Option<File>>> {
        Ok(vec![hold(&self.backup)?, hold(&self.changes)?])
    }
    /// Makes the data in the directory `stage`.
    pub(super) fn restore(&self, hosts: &[String], stage: &Path) -> Res<Done> {
        let Copies { backup, changes, before, even } = self;
        std::fs::DirBuilder::new().mode(0o700).create(stage)?;
        for f in files::of(backup)?.iter().filter(|f| !files::is_named(f, MEMBER)) {
            bring(f, stage).or_else(|e| failed_at(f, e))?;
        }
        if Repl::to_cut(backup)?.is_some() {
            return err(INTERNAL_ERROR, format!("{} was about to undo changes that its set never confirmed: start and stop a server on it first, or use another backup", backup.display()));
        }
        let db = Db::open(text(stage)?, true, None).or_else(|e| failed_at(backup, e))?;
        let mut done = Done::new(Repl::known(&backup.to_string_lossy())?, vec![]);
        self.go_on(&db, &mut done)?;
        if done.left.is_none() {
            done.notes
                .push(format!("WARNING: {} holds no change from {before} or later. If there were more changes before that moment, they are not here: take a new backup and use that for --changes.", changes.display()));
        }
        // what was stored after the backup is in the later one, and what was deleted before that in the first
        content::gather(&[backup, changes], stage, bring)?;
        done.notes.extend(content::verify(&db, stage, *even)?);
        let term = done.finish(db, hosts)?;
        Repl::alone_from_here(backup, stage, term)?;
        Ok(done)
    }
    /// Makes the changes that come after the end of the backup, up to the moment asked for.
    fn go_on(&self, db: &Db, done: &mut Done) -> Res<()> {
        let begin = self.begin(db)?;
        let log = Log::look(text(&self.changes)?).or_else(|e| failed_at(&self.changes, e))?;
        let mut next = self.next(&log, &begin)?;
        if let Before::Time(ms) = self.before {
            let (mut turn, mut was, mut at) = (Turn::new(ms, 0), None, next);
            log.walk(&mut at, &mut |_, r| {
                was = r.stamp().and_then(|s| turn.looks(&s)).or(was);
                true
            });
            if let Some(was) = was {
                return err(INTERNAL_ERROR, turn.told(was));
            }
        }
        let mut to = Replay::new(db, Some(self.before));
        loop {
            // whole groups only: one takes effect with its last record
            let (mut recs, mut whole, mut size, mut stop) = (vec![], 0, 0, false);
            log.walk(&mut next, &mut |off, r| {
                if whole == recs.len() && size >= BATCH {
                    return false;
                }
                let Some(s) = r.stamp() else { return true }; // the cleaner's copies
                recs.push(log.rec(off));
                size += r.size;
                if !r.part {
                    stop = to.reached(&s);
                    if !stop {
                        whole = recs.len();
                    }
                }
                !stop
            });
            let (go, rest) = recs.split_at(whole);
            to.run(go)?;
            if stop {
                done.left = Some(describe(db, rest));
            }
            // what is left is half a group, if anything
            if stop || go.is_empty() {
                done.entries = to.entries;
                return Ok(());
            }
        }
    }
    /// Where the backup ends.
    fn begin(&self, db: &Db) -> Res<Stamp> {
        let (old, before) = (self.backup.display(), self.before);
        let begin = db.log.last();
        if begin.ts == 0 {
            return no_log(&self.backup);
        }
        if before.reached(&begin) {
            return err(INTERNAL_ERROR, format!("{old} is too new: its last change is from {}, and changes from {before} on are to be left out. Use an older backup", when(&begin)));
        }
        Ok(begin)
    }
    /// Where the log goes on from there.
    fn next(&self, log: &Log, begin: &Stamp) -> Res<(u64, u64)> {
        let (old, new) = (self.backup.display(), self.changes.display());
        let end = log.last();
        if end.ts == 0 {
            return no_log(&self.changes);
        }
        if end.ts < begin.ts {
            return err(INTERNAL_ERROR, format!("{new} ends at {}, before {old}, which ends at {}. --backup names the older one, and --changes the newer one", when(&end), when(begin)));
        }
        match place(log, begin) {
            Place::Here(p) if same_time(log, begin) => Ok(p),
            Place::Gone => {
                err(INTERNAL_ERROR, format!("there is a gap: {old} ends at {}, and the operation log in {new} begins after that. Use backups that are closer together, or keep a longer log with --oplogSize", when(begin)))
            }
            _ => err(INTERNAL_ERROR, format!("{new} does not go on from {old}, which ends at {}: they are of different servers, or that change was undone in a rollback", when(begin))),
        }
    }
}
fn no_log<T>(dir: &Path) -> Res<T> {
    err(INTERNAL_ERROR, format!("{} has no operation log, which says when each change was made: the server has to run with --replSet, if only as a set of one member", dir.display()))
}
/// Makes sure that a directory holds a database which nobody changes, now or while the file returned is open.
pub(super) fn hold(dir: &Path) -> Res<Option<File>> {
    if !dir.join(CATALOG).exists() {
        return err(INTERNAL_ERROR, format!("{} is no backup: it has no file \"catalog\"", dir.display()));
    }
    if dir.extension().is_some_and(|x| x == "partial") {
        return err(INTERNAL_ERROR, format!("{} is a backup that was cut short", dir.display()));
    }
    if Repl::half(dir)? {
        return err(INTERNAL_ERROR, format!("{} holds only a part of the data: the server was still copying it from another member", dir.display()));
    }
    let lock = match File::open(dir.join("lock")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None), // a backup nobody has opened
        r => r.or_else(|e| failed_at(&dir.join("lock"), e))?,
    };
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => err(INTERNAL_ERROR, format!("a server is using {}: make a backup of it with createBackup, and use that", dir.display())),
        Err(TryLockError::Error(e)) => failed_at(dir, e),
        Ok(()) => Ok(Some(lock)),
    }
}
/// Gives a directory a file of another one: a link where that is possible, because the log never writes to a file with a second
/// name, or else a copy.
pub(super) fn bring(file: &Path, to: &Path) -> io::Result<()> {
    let to = to.join(file.file_name().unwrap());
    // a file that is not to be written to could not be opened under the new name either
    if !sys::is_read_only(&file.metadata()?) && std::fs::hard_link(file, &to).is_ok() {
        return Ok(());
    }
    let mut new = File::options().write(true).create_new(true).mode(0o600).open(&to)?;
    io::copy(&mut File::open(file)?, &mut new)?;
    new.sync_all()
}

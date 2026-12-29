//! Restores from two backups that createBackup made.
use crate::backups::cluster::resettle;
use crate::backups::forward::{Replay, describe, same};
use crate::backups::moment::{Before, when};
use crate::backups::restore::{Ask, Done, at, text};
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt, OpenOptionsExt};
use crate::replication::records::{Place, place};
use crate::replication::repl::Repl;
use crate::storage::log::Log;
use crate::storage::store::Db;
use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind};
use std::path::Path;

/// Bytes of records made ready at once.
pub(super) const BATCH: u64 = 4 << 20;
/// Makes sure that a directory holds a database which nobody changes, now or while the file returned is open.
pub(super) fn source(dir: &Path) -> Res<Option<File>> {
    if !dir.join("catalog").exists() {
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
        r => r.or_else(|e| at(&dir.join("lock"), e))?,
    };
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => err(INTERNAL_ERROR, format!("a server is using {}: make a backup of it with createBackup, and use that", dir.display())),
        Err(TryLockError::Error(e)) => at(dir, e),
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
pub(super) fn fill(backup: &Path, changes: &Path, ask: &Ask, stage: &Path) -> Res<Done> {
    let before = ask.before.unwrap();
    std::fs::DirBuilder::new().mode(0o700).create(stage)?;
    for f in std::fs::read_dir(backup)? {
        let f = f?.path();
        let name = f.file_name().unwrap().to_string_lossy();
        if name.ends_with(".seg") || matches!(&*name, "list" | "catalog") {
            bring(&f, stage).or_else(|e| at(&f, e))?;
        }
    }
    let cut = Repl::to_cut(backup)?;
    if cut.is_some() {
        return err(INTERNAL_ERROR, format!("{} was about to undo changes that its set never confirmed: start and stop a server on it first, or use another backup", backup.display()));
    }
    let db = Db::open(text(stage)?, true, None).or_else(|e| at(backup, e))?;
    let (entries, left) = replay(backup, changes, before, &db)?;
    let mut notes = if left.is_some() {
        vec![]
    } else {
        vec![format!("WARNING: {} holds no change from {before} or later. If there were more changes before that moment, they are not here: take a new backup and use that for --changes.", changes.display())]
    };
    let last = db.log.last();
    let (part, about) = resettle(&db, &ask.hosts)?;
    notes.extend(about);
    let done = Done { entries, last, left, part, set: Repl::known(&backup.to_string_lossy())?, notes };
    db.log.close();
    drop(db);
    Repl::alone_from_here(backup, stage, done.last.term)?;
    Ok(done)
}
/// Makes the changes that come after the end of the backup, up to the moment asked for. Returns how many entries of the oplog
/// they are, and what the first one left out is.
pub(super) fn replay(backup: &Path, changes: &Path, before: Before, db: &Db) -> Res<(u64, Option<String>)> {
    let (old, new) = (backup.display(), changes.display());
    let none = |dir| err(INTERNAL_ERROR, format!("{dir} has no operation log, which says when each change was made: the server has to run with --replSet, if only as a set of one member"));
    let begin = db.log.last();
    if begin.ts == 0 {
        return none(old);
    }
    if before.reached(&begin) {
        return err(INTERNAL_ERROR, format!("{old} is too new: its last change is from {}, and changes from {before} on are to be left out. Use an older backup", when(&begin)));
    }
    let log = Log::look(text(changes)?).or_else(|e| at(changes, e))?;
    let end = log.last();
    if end.ts == 0 {
        return none(new);
    }
    if end.ts < begin.ts {
        return err(INTERNAL_ERROR, format!("{new} ends at {}, before {old}, which ends at {}. --backup names the older one, and --changes the newer one", when(&end), when(&begin)));
    }
    let mut next = match place(&log, &begin) {
        Place::Here(p) if same(&log, &begin) => p,
        Place::Gone => {
            return err(
                INTERNAL_ERROR,
                format!("there is a gap: {old} ends at {}, and the operation log in {new} begins after that. Use backups that are closer together, or keep a longer log with --oplogSize", when(&begin)),
            );
        }
        _ => return err(INTERNAL_ERROR, format!("{new} does not go on from {old}, which ends at {}: they are of different servers, or that change was undone in a rollback", when(&begin))),
    };
    let mut to = Replay::new(db, Some(before));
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
            return Ok((to.entries, Some(describe(db, rest))));
        }
        if go.is_empty() {
            return Ok((to.entries, None)); // what is left is half a group, if anything
        }
    }
}

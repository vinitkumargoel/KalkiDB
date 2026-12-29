//! Restores from what a server saved with --backupTo.
use crate::backups::archive::{Archive, Full, Line, chain};
use crate::backups::cluster::resettle;
use crate::backups::forward::{Replay, describe};
use crate::backups::moment::{Before, time, when};
use crate::backups::restore::{Ask, Done, at, text};
use crate::backups::vault::Key;
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt};
use crate::replication::member::get_stamp;
use crate::replication::records::get_recs;
use crate::replication::repl::Repl;
use crate::storage::log::Stamp;
use crate::storage::store::Db;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};

/// Files fetched at once.
pub(super) const HANDS: usize = 4;

/// Makes the data out of the newest full backup before the moment and the changes after it.
pub(super) fn fetch(from: &str, line: Option<&str>, key: &Option<Key>, ask: &Ask, stage: &Path) -> Res<Done> {
    let before = ask.before;
    let a = Archive::open(from, key.clone())?.ok_or_else(|| Err { code: INTERNAL_ERROR, msg: format!("{from} holds no backup"), extra: vec![] })?;
    let a = Arc::new(a);
    let mut lines = a.lines()?;
    if let Some(l) = line {
        lines.retain(|x| x.id == l);
        if lines.is_empty() {
            return err(INTERNAL_ERROR, format!("{from} has no line {l}: kalkidb backup list shows them"));
        }
    }
    let mut notes = vec![];
    if let Some(Before::Time(ms)) = before
        && lines.iter().any(|l| !l.part.is_empty())
    {
        // each server has a clock of its own, but the optimes of a cluster go along with each other
        return err(INTERNAL_ERROR, format!("this is a part of a sharded cluster, and a time is not the same moment on all its servers. --before {}:0 is, or what kalkidb backup common says", ms / 1000));
    }
    // the newest line that goes back far enough, and its full backups that do, newest first
    for l in lines.iter().rev() {
        let mut fulls = a.fulls(&l.id)?;
        if let Some(b) = before {
            // by the time in its name first: that needs no look inside
            let mut old = vec![];
            for f in fulls {
                let after = match b {
                    // without a log nothing says when its last change was made, but it holds none from after it was made
                    Before::Time(ms) if f.end.ts == 0 => f.wall >= ms,
                    Before::Time(_) => b.reached(&f.end) || b.reached(&end_of(&a, &f)?),
                    Before::Optime(_) => f.end.ts == 0 || b.reached(&f.end),
                };
                if after {
                    break;
                }
                old.push(f);
            }
            fulls = old;
        }
        while let Some(f) = fulls.pop() {
            match bring_all(&a, &f, stage) {
                Ok(()) => return go_on(&a, l, &f, ask, stage, notes),
                Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotFound) => {
                    let made = time(f.wall);
                    if fulls.is_empty() {
                        return err(INTERNAL_ERROR, format!("the full backup of {made} is damaged, and there is no older one: {e}"));
                    }
                    let m = format!("WARNING: the full backup of {made} is damaged, so an older one was used, with more changes on top: {e}");
                    eprintln!("restore: {m}");
                    notes.push(m);
                    std::fs::remove_dir_all(stage)?;
                }
                Err(e) => return at(Path::new(from), e),
            }
        }
    }
    match before {
        Some(b) => err(INTERNAL_ERROR, format!("{from} holds no full backup from before {b}: kalkidb backup list shows how far it goes back")),
        None => err(INTERNAL_ERROR, format!("{from} holds no full backup yet")),
    }
}
pub(super) fn end_of(a: &Archive, f: &Full) -> Res<Stamp> {
    match a.vault.get_doc(&f.name) {
        Ok(d) => Ok(get_stamp(&d, "end")),
        // that comes out when its files are fetched
        Err(e) if e.kind() == ErrorKind::InvalidData => Ok(f.end),
        Err(e) => Err(e.into()),
    }
}
/// Fetches the files of a full backup and sees that each is what was saved.
pub(super) fn bring_all(a: &Archive, f: &Full, stage: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new().mode(0o700).create(stage)?;
    let pieces = a.pieces(&f.name)?;
    let next = AtomicUsize::new(0);
    let bad = Mutex::new(None);
    std::thread::scope(|s| {
        for _ in 0..HANDS.min(pieces.len()) {
            s.spawn(|| {
                while let Some(p) = pieces.get(next.fetch_add(1, Relaxed))
                    && bad.lock().unwrap().is_none()
                {
                    if let Err(e) = a.bring(p, stage) {
                        *bad.lock().unwrap() = Some(e);
                    }
                }
            });
        }
    });
    bad.into_inner().unwrap().map_or(Ok(()), Err)?;
    sys::sync_dir(stage)
}
pub(super) fn go_on(a: &Arc<Archive>, l: &Line, f: &Full, ask: &Ask, stage: &Path, mut notes: Vec<String>) -> Res<Done> {
    let before = ask.before;
    let logged = f.end.ts > 0;
    let db = Db::open(text(stage)?, logged, None).or_else(|e| at(Path::new(&f.name), e))?;
    let begin = db.log.last();
    let (mut entries, mut left) = (0, None);
    if logged {
        let parts = a.parts(&l.id)?;
        let (chain, end) = chain(&parts, begin);
        let more = parts.iter().find(|p| p.from.ts > end.ts);
        let mut to = Replay::new(&db, before);
        let mut ahead = a.ahead(chain.iter().map(|p| p.name.clone()).collect());
        'all: for p in chain {
            let r = ahead.next().unwrap();
            let b = match r {
                Ok(b) => b,
                Err(e) if matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotFound) => {
                    return err(INTERNAL_ERROR, format!("changes are damaged: {e}. What came before them can be restored with --before {}:{}", p.from.ts >> 32, p.from.ts as u32 + 1));
                }
                Err(e) => return at(Path::new(&p.name), e),
            };
            let recs = get_recs(&b)?;
            // whole groups that are not there yet
            let (mut i, mut from, mut whole) = (0, 0, 0);
            while i < recs.len() {
                let first = i;
                while recs[i].part && i + 1 < recs.len() {
                    i += 1;
                }
                i += 1;
                let Some(s) = recs[i - 1].stamp() else { return err(INTERNAL_ERROR, format!("{} is damaged", p.name)) };
                if s.ts <= begin.ts {
                    (from, whole) = (i, i);
                } else if to.reached(&s) {
                    to.run(&recs[from..whole])?;
                    left = Some(describe(&db, &recs[first..i]));
                    break 'all;
                } else {
                    whole = i;
                }
            }
            to.run(&recs[from..whole])?;
        }
        entries = to.entries;
        if left.is_none() {
            let last = db.log.last();
            match (more, before) {
                (Some(m), Some(b)) => {
                    return err(
                        INTERNAL_ERROR,
                        format!(
                            "changes between {} and {} are missing from the backup, so {b} can't be restored. --before {}:{} brings back everything up to there",
                            when(&last),
                            when(&m.from),
                            last.ts >> 32,
                            last.ts as u32 + 1
                        ),
                    );
                }
                (Some(m), None) => notes.push(format!("WARNING: this is not the newest data. Changes between {} and {} are missing from the backup, and no full backup has been made since", when(&last), when(&m.from))),
                (None, Some(Before::Time(ms))) if a.told(&l.id) >= ms => {} // nothing happened between the last change and that moment
                (None, Some(Before::Optime(ts))) if end.ts + 1 >= ts => {}
                (None, Some(b)) => notes.push(format!("WARNING: the backup holds no change from {b} or later. If there were more changes before that moment, they had not been saved")),
                (None, None) => {}
            }
        }
    }
    let last = db.log.last();
    let (part, about) = resettle(&db, &ask.hosts)?;
    notes.extend(about);
    if part.is_some() && before.is_none() {
        notes.push("WARNING: this is the newest data of this replica set alone. Restore all sets of the cluster to one moment, which kalkidb backup common gives".into());
    }
    let done = Done { entries, last, left, part, set: Some(l.name.clone()).filter(|n| !n.is_empty()), notes };
    db.log.close();
    drop(db);
    if logged {
        Repl::alone_from_here(stage, stage, done.last.term)?;
    }
    Ok(done)
}

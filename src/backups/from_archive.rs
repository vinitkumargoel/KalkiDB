//! Restores from what a server saved with --backupTo: the newest full backup before the moment, and the changes after it.
use crate::backups::archive::{Archive, Back, Full, Line, Part, chain};
use crate::backups::content::{self, Fetcher, Listed};
use crate::backups::forward::{Replay, describe};
use crate::backups::moment::{Before, Turn, time, when};
use crate::backups::restore::{Done, failed_at};
use crate::backups::vault::Key;
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt};
use crate::replication::member::get_stamp;
use crate::replication::records::get_recs;
use crate::replication::repl::Repl;
use crate::storage::log::{Stamp, is_damage as of_files};
use crate::storage::store::Db;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};

/// Files fetched at once.
const HANDS: usize = 4;

/// What is asked for.
pub(super) struct Wanted {
    pub(super) at: String,
    pub(super) line: Option<String>,
    pub(super) key: Option<Key>,
    /// None: everything there is.
    pub(super) before: Option<Before>,
    /// Go on if files are damaged.
    pub(super) even: bool,
    /// The content of stored files is not fetched: only the documents are wanted (online.rs).
    pub(super) data_only: bool,
}
impl Wanted {
    /// Makes the data in the directory `stage`.
    pub(super) fn restore(&self, hosts: &[String], stage: &Path) -> Res<Done> {
        let (from, before) = (&self.at, self.before);
        let a = Archive::open(from, self.key.clone())?.map_or_else(|| err(INTERNAL_ERROR, format!("{from} holds no backup")), Ok)?;
        let a = Arc::new(a);
        let lines = self.lines(&a)?;
        let mut notes = vec![];
        // the newest line that goes back far enough, and its full backups that do, newest first
        for l in lines.iter().rev() {
            let mut fulls = self.old_enough(&a, l)?;
            if self.before.is_none() && self.line.is_none() && !fulls.is_empty() {
                notes.extend(later(&a, &lines, l)?);
            }
            while let Some(f) = fulls.pop() {
                // (files that are what was saved may have been damaged before that)
                match fetch(&a, &f, stage).and_then(|listed| Ok((listed, open(stage, &f)?))) {
                    Ok((listed, db)) => return self.go_on(&a, l, &f, hosts, (stage, listed, db), notes),
                    Err(e) if is_damage(&e) => {
                        let made = time(f.wall);
                        if fulls.is_empty() {
                            return err(INTERNAL_ERROR, format!("the full backup of {made} is damaged, and there is no older one: {e}"));
                        }
                        let m = format!("WARNING: the full backup of {made} is damaged, so an older one was used, with more changes on top: {e}");
                        eprintln!("restore: {m}");
                        notes.push(m);
                        std::fs::remove_dir_all(stage)?;
                    }
                    Err(e) => return failed_at(Path::new(from), e),
                }
            }
        }
        // a time that came twice is to be named in another way first
        if let Some(Before::Time(ms)) = before {
            lines.iter().rev().try_for_each(|l| one_meaning(&a, l, ms))?;
        }
        match before {
            Some(b) => err(INTERNAL_ERROR, format!("{from} holds no full backup from before {b}: kalkidb backup list shows how far it goes back")),
            None => err(INTERNAL_ERROR, format!("{from} holds no full backup yet")),
        }
    }
    /// The histories to choose from, oldest first.
    fn lines(&self, a: &Archive) -> Res<Vec<Line>> {
        let mut lines = a.lines()?;
        if let Some(l) = &self.line {
            lines.retain(|x| x.id == *l);
            if lines.is_empty() {
                return err(INTERNAL_ERROR, format!("{} has no line {l}: kalkidb backup list shows them", self.at));
            }
        }
        if let Some(Before::Time(ms)) = self.before
            && lines.iter().any(|l| !l.part.is_empty())
        {
            // each server has a clock of its own, but the optimes of a cluster go along with each other
            return err(INTERNAL_ERROR, format!("this is a part of a sharded cluster, and a time is not the same moment on all its servers. --before {}:0 is, or what kalkidb backup common says", ms / 1000));
        }
        Ok(lines)
    }
    /// The full backups of a line that hold nothing to be left out, oldest first.
    fn old_enough(&self, a: &Archive, l: &Line) -> Res<Vec<Full>> {
        let fulls = a.fulls(&l.id)?;
        let Some(b) = self.before else { return Ok(fulls) };
        // each holds all that the one before it does, so the newest that has nothing from then on is the last of them. (What the clock said when
        // they were made need not go on with them.)
        let mut fulls = fulls;
        while let Some(f) = fulls.last() {
            let after = match b {
                // without a log nothing says when its last change was made, but it holds none from after it was made
                Before::Time(ms) if f.end.ts == 0 => f.wall >= ms,
                Before::Time(_) => b.reached(&end_of(a, f)?),
                Before::Optime(_) => f.end.ts == 0 || b.reached(&f.end),
            };
            if !after {
                break;
            }
            fulls.pop();
        }
        Ok(fulls)
    }
    /// Makes the changes after a full backup whose files are there.
    fn go_on(&self, a: &Arc<Archive>, l: &Line, f: &Full, hosts: &[String], (stage, listed, db): (&Path, Listed, Arc<Db>), notes: Vec<String>) -> Res<Done> {
        let logged = f.end.ts > 0;
        let mut done = Done::new(Some(l.name.clone()).filter(|n| !n.is_empty()), notes);
        if let (true, Some(Before::Time(ms))) = (logged, self.before) {
            one_meaning(a, l, ms)?;
        }
        if logged {
            let said = a.saved_to(&l.id);
            let parts = a.parts(&l.id)?;
            let (chain, end) = chain(&parts, db.log.last());
            make_changes(a, &db, &chain, self.before, &mut done)?;
            if done.left.is_none() {
                let behind = parts.iter().find(|p| p.from.ts > end.ts).map(|p| p.from);
                // (the writer knows of more: the last of them are gone)
                let missing = behind.or(said.as_ref().ok().copied().flatten().filter(|s| s.ts > end.ts));
                if said.is_err() {
                    done.notes.push("WARNING: what says how far this backup goes is damaged. If its newest changes are missing, nothing else tells".into());
                }
                if matches!(said, Ok(None)) {
                    done.notes.push("WARNING: what says how far this backup goes is missing. If its newest changes are missing too, nothing else tells".into());
                }
                done.notes.extend(self.what_lacks(a, l, &db.log.last(), &end, missing)?);
            }
        }
        // Content of files that was still on its way when the last member stopped is no damage
        let late = logged && a.whole(&l.id).is_some_and(|w| db.log.last().ts > w.ts);
        let term = done.finish(db.clone(), hosts)?;
        let until = self.before.map_or(i64::MAX, Before::ms);
        let (notes, short) = if self.data_only { (vec![], false) } else { Fetcher::new(a, stage, listed)?.run(&db, until, self.even, late)? };
        done.notes.extend(notes);
        // (whoever asked for damaged files to be left out has said that this will do)
        done.short = a.whole(&l.id).filter(|_| short && !self.even).map(|w| format!("{}:{}", w.ts >> 32, w.ts as u32 + 1));
        // (so that the first start is fast)
        if !self.data_only {
            crate::storage::blobs::Blobs::open(stage)?.write_lists()?;
        }
        if done.is_of_cluster() && self.before.is_none() {
            done.notes.push("WARNING: this is the newest data of this replica set alone. Restore all sets of the cluster to one moment, which kalkidb backup common gives".into());
        }
        if logged {
            Repl::alone_from_here(stage, stage, term)?;
            if let Some(Before::Optime(to)) = self.before {
                let tries = a.lines()?.iter().filter(|x| x.set == l.set || x.name == l.name).flat_map(|x| x.back.iter().flatten()).filter(|b| b.to == to).map(|b| b.again).max();
                done.back.push(Back { to, again: tries.unwrap_or(0) + 1 });
            }
            done.back.splice(..0, l.back.iter().flatten().copied());
        }
        Ok(done)
    }
    /// All changes there are have been made, and none was from the moment asked for or later. What does that mean? `last` is the
    /// last one made, `end` where the changes without a gap end, and `missing` what comes behind the gap.
    fn what_lacks(&self, a: &Archive, l: &Line, last: &Stamp, end: &Stamp, missing: Option<Stamp>) -> Res<Option<String>> {
        Ok(match (missing, self.before) {
            // that is just what there is
            (_, Some(Before::Optime(ts))) if end.ts + 1 >= ts => None,
            (Some(m), Some(b)) => {
                return err(
                    INTERNAL_ERROR,
                    format!(
                        "changes between {} and {} are missing from the backup, so {b} can't be restored. --before {}:{} brings back everything up to there",
                        when(last),
                        when(&m),
                        last.ts >> 32,
                        last.ts as u32 + 1
                    ),
                );
            }
            (Some(m), None) => Some(format!("WARNING: this is not the newest data. Changes between {} and {} are missing from the backup, and no full backup has been made since", when(last), when(&m))),
            // nothing happened between the last change and that moment
            (None, Some(Before::Time(ms))) if a.told(&l.id) >= ms => None,
            (None, Some(b)) => Some(format!("WARNING: the backup holds no change from {b} or later. If there were more changes before that moment, they had not been saved")),
            (None, None) => None,
        })
    }
}
/// What to say when a line that began before the newest one has later changes: then it may be the one that is meant.
pub(super) fn later(a: &Archive, lines: &[Line], newest: &Line) -> io::Result<Vec<String>> {
    let end = |l: &Line| -> io::Result<Option<Stamp>> { Ok(a.parts(&l.id)?.last().map(|p| p.to)) };
    let own = end(newest)?.map_or(0, |s| s.ts);
    let mut notes = vec![];
    for l in lines.iter().take_while(|l| l.id != newest.id) {
        if let Some(s) = end(l)?.filter(|s| s.ts > own) {
            notes.push(format!("WARNING: this is the line that began last, {}, but the line {} has changes up to {}, which are later. --line {} brings those back", newest.id, l.id, when(&s), l.id));
        }
    }
    Ok(notes)
}
/// An error if the clock was set back, so that changes of this time and later ones come before others that are older by it.
fn one_meaning(a: &Arc<Archive>, l: &Line, ms: i64) -> Res<()> {
    let Some(leap) = a.leaps(&l.id)?.into_iter().rfind(|l| l.has(ms)) else { return Ok(()) };
    let mut turn = Turn::new(ms, leap.at.ts);
    let parts = a.parts(&l.id)?;
    for b in a.ahead(parts.iter().filter(|p| p.to.ts >= leap.at.ts).map(|p| p.name.clone()).collect()) {
        // (one that is damaged is told of when it is its turn)
        let Ok(b) = b else { break };
        if get_recs(&b)?.iter().filter_map(|r| r.stamp()).any(|s| turn.sees(&s)) {
            break;
        }
    }
    err(INTERNAL_ERROR, turn.told(leap.before))
}
fn open(stage: &Path, f: &Full) -> io::Result<Arc<Db>> {
    let at = stage.to_str().ok_or_else(|| io::Error::other("the name of the directory is not valid UTF-8"))?;
    Db::open(at, f.end.ts > 0, None).map_err(|e| if of_files(&e) { io::Error::new(ErrorKind::InvalidData, e) } else { e })
}
/// Is it about this one object, so that another one may do?
fn is_damage(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::InvalidData | ErrorKind::NotFound)
}
/// Where a full backup ends, with the time of its last change.
fn end_of(a: &Archive, f: &Full) -> Res<Stamp> {
    match a.vault.get_doc(&f.name) {
        Ok(d) => Ok(get_stamp(&d, "end")),
        // that comes out when its files are fetched
        Err(e) if e.kind() == ErrorKind::InvalidData => Ok(f.end),
        Err(e) => Err(e.into()),
    }
}
/// Fetches the files of a full backup and sees that each is what was saved. Gives the list of the volumes that go with it.
fn fetch(a: &Archive, f: &Full, stage: &Path) -> io::Result<Listed> {
    std::fs::DirBuilder::new().mode(0o700).create(stage)?;
    let (lists, pieces): (Vec<_>, Vec<_>) = a.pieces(&f.name)?.into_iter().partition(|p| p.file == content::LIST);
    // (none: it is from before there were files)
    let listed = lists.first().map(|p| content::read_list(&a.bytes(p)?)).transpose()?.unwrap_or_default();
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
    sys::sync_dir(stage)?;
    Ok(listed)
}
/// Makes the changes of these parts that are not there yet, up to the moment asked for.
fn make_changes(a: &Arc<Archive>, db: &Db, chain: &[&Part], before: Option<Before>, done: &mut Done) -> Res<()> {
    let mut to = Replay::new(db, before);
    let ahead = a.ahead(chain.iter().map(|p| p.name.clone()).collect());
    for (p, b) in chain.iter().zip(ahead) {
        let b = match b {
            Ok(b) => b,
            Err(e) if is_damage(&e) => {
                return err(INTERNAL_ERROR, format!("changes are damaged: {e}. What came before them can be restored with --before {}:{}", p.from.ts >> 32, p.from.ts as u32 + 1));
            }
            Err(e) => return failed_at(Path::new(&p.name), e),
        };
        let recs = get_recs(&b)?;
        // (when two members have saved for a while, this may begin with what the one before ended with)
        let begin = db.log.last();
        // whole groups that are not there yet
        let (mut from, mut whole) = (0, 0);
        while whole < recs.len() {
            let n = recs[whole..].iter().position(|r| !r.part).map_or(recs.len() - whole, |n| n + 1);
            let group = &recs[whole..whole + n];
            let Some(s) = group[n - 1].stamp() else { return err(INTERNAL_ERROR, format!("{} is damaged", p.name)) };
            if s.ts <= begin.ts {
                from = whole + n;
            } else if to.reached(&s) {
                to.run(&recs[from..whole])?;
                (done.left, done.entries) = (Some(describe(db, group)), to.entries);
                return Ok(());
            }
            whole += n;
        }
        to.run(&recs[from..whole])?;
    }
    done.entries = to.entries;
    Ok(())
}

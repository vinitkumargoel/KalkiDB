//! Full backups for an archive: the copy that createBackup makes too (snapshot.rs), but sent away file by file, and only those files
//! that are not there yet.
use crate::backups::writer::own_name;
use crate::backups::archive::{Archive, Full, Piece, object_of, writer_of};
use crate::backups::cluster::shards_known;
use crate::backups::files;
use crate::backups::keeper::{Keeper, Reach, Told};
use crate::backups::snapshot;
use crate::backups::volumes::{self, Sender};
use crate::base::clock::{careful, now_ms};
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::member::{get_stamp, put_stamp};
use crate::replication::records::{self, Place};
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::{Duration, Instant};

/// A file that no backup names is deleted once it is so old: a backup in the making may be about to name it. Those of backups that are
/// deleted go with them, if none is in the making here: another member gives up what it makes when this one takes over.
const LOOSE: i64 = 24 * 3600 * 1000;
/// Where a full backup is made ready, in the data directory. The files are linked, so it takes little room.
const STAGE: &str = "backup.sending";
const HOUR: f64 = 3_600_000.0;
const DAY: i64 = 86_400_000;

/// Makes full backups when their time has come.
pub(super) fn run(k: &Keeper, srv: &Server) {
    let (mut told, mut wait) = (Told::default(), Duration::from_secs(1));
    while !k.is_over() {
        let age = now_ms() - k.status().full;
        // (one from the future is from a clock that was wrong)
        let due = k.is_asked() || age < 0 || age as f64 >= k.plan.full * HOUR;
        let Some(r) = k.reach().filter(|_| due) else {
            k.nap(Duration::from_millis(500));
            continue;
        };
        let asked = k.take_asked();
        k.note(|s| s.making = now_ms());
        let made = make(k, srv, &r, asked);
        let _ = std::fs::remove_dir_all(srv.db.dir.join(STAGE));
        k.note(|s| s.making = 0);
        match made {
            Ok(true) => {
                told.forget();
                wait = Duration::from_secs(1);
            }
            Ok(false) => {}
            Err(e) => {
                if asked {
                    k.ask_full();
                }
                if k.is_over() {
                    return;
                }
                let m = format!("no full backup could be made: {}", e.msg);
                told.failed(&k.plan, &m);
                k.note(|s| s.no_full = Some(m));
                k.nap(wait);
                wait = (wait * 2).min(Duration::from_secs(300));
            }
        }
    }
}
/// Makes one. False: the server stops, or another member has taken over.
fn make(k: &Keeper, srv: &Server, Reach { archive, line, done }: &Reach, asked: bool) -> Res<bool> {
    srv.db.blobs.all_in_reach()?;
    let (stage, wall, start) = (srv.db.dir.join(STAGE), now_ms(), Instant::now());
    make_room(k, srv, archive, line, true);
    for d in [&stage, &snapshot::unfinished(&stage)] {
        // left over from a server that was killed
        match std::fs::remove_dir_all(d) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    // Without a set no changes are saved, and so nobody else sends the stored files. Most of it before the copy, the rest after it.
    let mut files = if srv.repl.is_none() { Some(Sender::open(k, srv, archive, line, *done, None)?) } else { None };
    let mut send_files = || match files.as_mut().map(|f| f.send(k, srv, *done, None)) {
        Some(Err(_)) if k.is_late() => Ok(false),
        r => r.unwrap_or(Ok(true)),
    };
    if !send_files()? {
        return Ok(false);
    }
    let mut volumes = k.saved(|v| v.clone());
    let begin = srv.db.log.last();
    let before = before(archive, line)?;
    let new = |p: &Path| look(p).map_or(true, |l| !before.iter().any(|(k, _)| k.1 == l.0));
    snapshot::sound(&srv.db, &new, &|| if k.is_over() { err(INTERNAL_ERROR, "the server stops") } else { Ok(()) })?;
    snapshot::take(&srv.db, &stage)?;
    // the backup ends somewhere before this
    let end = srv.db.log.last();
    let due = Due::new(k, wall, asked);
    let Some(mut sent) = send(k, archive, &before, &stage, &due)? else { return Ok(false) };
    if srv.repl.is_some() && !is_confirmed(k, srv, line, &end) {
        return Ok(false);
    }
    if !send_files()? {
        return Ok(false);
    }
    // what a card in the copy names was in the volumes before it was made, or came to them until now
    volumes.extend(k.saved(|v| v.clone()));
    if !volumes.is_empty() {
        // (another member that didn't know yet that this one has taken over may have deleted some)
        let there = volumes::ends(archive)?;
        if let Some((id, _)) = volumes.iter().find(|(id, bytes)| there.get(id).copied().unwrap_or(0) < **bytes) {
            return err(INTERNAL_ERROR, format!("volume {id:016x} of the stored files is not there any more"));
        }
        sent.pieces.push(volumes::save_list(archive, &volumes::who(srv, archive)?, &volumes)?);
    }
    // (one that could not be read has not been sent)
    srv.db.blobs.all_in_reach()?;
    let bytes = sent.bytes + volumes.values().sum::<u64>();
    let d = doc(|o| {
        put_stamp(o, "begin", &begin);
        put_stamp(o, "end", &end);
        o.date("made", wall);
        o.str("host", &srv.host());
        o.str("version", env!("CARGO_PKG_VERSION"));
        o.i64("bytes", bytes as i64);
        Piece::write(o, &sent.pieces);
        shards_known(o, &srv.db);
    });
    archive.vault.put_doc(&Full::name(line, wall, &end), &d)?;
    k.note(|s| (s.full, s.fulls, s.no_full) = (wall, s.fulls + 1, None));
    say('I', "BACKUP", &format!("full backup made in {}: {} MB, of which {} MB beside stored files were new, in {:.1} s", k.plan.to, bytes >> 20, sent.new >> 20, start.elapsed().as_secs_f64()));
    make_room(k, srv, archive, line, true);
    // (what follows is for the backups that are there, and this one is complete)
    if let Err(e) = volumes::mend(k, srv, archive, &due)
        && !k.is_over()
    {
        say('W', "BACKUP", &format!("the stored files in {} could not all be looked at: {e}", k.plan.to));
    }
    Ok(true)
}
/// Which of the objects that are used again are read this time, to see that they still are what was saved. Each has its turn within the days
/// that --backupKeep gives, and all of them have when somebody asks for a full backup.
pub(super) struct Due {
    turns: u64,
    now: u64,
}
impl Due {
    fn new(k: &Keeper, wall: i64, asked: bool) -> Due {
        let each = k.plan.full.max(0.01) * HOUR;
        let turns = if asked { 1 } else { ((k.plan.keep * DAY as f64 / each) as u64).max(1) };
        Due { turns, now: (wall as f64 / each) as u64 % turns }
    }
    pub(super) fn is(&self, name: &str) -> bool {
        hash_bytes(12, name.as_bytes()) % self.turns == self.now
    }
}
/// What a full backup consists of.
struct Sent {
    pieces: Vec<Piece>,
    bytes: u64,
    /// How many of them were not in the archive before.
    new: u64,
}
/// The files of the newest full backup there is, with what each looked like, and what they are called in the archive.
type Before = HashMap<(String, u64), String>;
fn before(a: &Archive, line: &str) -> Res<Before> {
    let all = a.fulls(line)?.last().map(|f| a.pieces(&f.name)).transpose()?.unwrap_or_default();
    Ok(all.into_iter().map(|p| ((p.file, p.look), p.name)).collect())
}
/// Sends what the archive does not have yet. None: the server stops.
fn send(k: &Keeper, a: &Archive, before: &Before, stage: &Path, due: &Due) -> Res<Option<Sent>> {
    let there: HashSet<String> = a.vault.place.list("files/")?.into_iter().map(|i| i.name).collect();
    let mut sent = Sent { pieces: vec![], bytes: 0, new: 0 };
    for f in files::of(stage)? {
        if k.is_over() {
            return Ok(None);
        }
        let file = f.file_name().unwrap().to_string_lossy().into_owned();
        let (look, bytes) = look(&f)?;
        let known = before.get(&(file.clone(), look)).filter(|name| there.contains(&object_of(name)));
        let name = match known {
            Some(name) => name.clone(),
            None => a.vault.name_of(&mut File::open(&f)?)?,
        };
        // one that is used again is no good if it was damaged there, or on its way
        if !there.contains(&object_of(&name)) || due.is(&name) && !is_whole(k, a, &name)? {
            if known.is_some() && a.vault.name_of(&mut File::open(&f)?)? != name {
                return err(DAMAGED, format!("the data file {file} is not what it was when it was first saved, so no backup is made of it"));
            }
            a.vault.put(&object_of(&name), &mut Watched { from: File::open(&f)?, keeper: k })?;
            sent.new += bytes;
            k.note(|s| s.sent += bytes);
        }
        sent.bytes += bytes;
        sent.pieces.push(Piece { file, name, bytes, look });
        // the space is free as soon as the server is done with it too
        std::fs::remove_file(&f)?;
    }
    Ok(Some(sent))
}
/// Is a data file in the archive still what was saved?
fn is_whole(k: &Keeper, a: &Archive, name: &str) -> Res<bool> {
    let why = match a.vault.get(&object_of(name)).and_then(|from| a.vault.name_of(&mut Watched { from, keeper: k })) {
        Ok(n) if n == name => return Ok(true),
        Ok(_) => "it is not what was saved".into(),
        Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::NotFound) => e.to_string(),
        Err(e) => return Err(e.into()),
    };
    say('W', "BACKUP", &format!("{} in {} was damaged, and is sent again: {why}", object_of(name), k.plan.to));
    Ok(false)
}
/// Waits until the changes have passed the end of a backup: it holds what was newest here, which a failover may undo until a
/// majority has it. False: that has happened, another member has taken over, or the server stops.
fn is_confirmed(k: &Keeper, srv: &Server, line: &str, end: &Stamp) -> bool {
    loop {
        match k.reach() {
            Some(r) if r.line != line => return false,
            Some(r) if r.done.ts >= end.ts => break,
            _ if k.is_over() => return false,
            _ => k.nap(Duration::from_millis(200)),
        }
    }
    let undone = end.ts > 0 && matches!(records::place(&srv.db.log, end), Place::Differs);
    if undone {
        k.ask_full();
    }
    !undone && is_writer(k, srv, line)
}
/// Does the archive still say that this member writes the line? If another one has begun to, the volumes that it brings must not be taken
/// for older than this full backup.
fn is_writer(k: &Keeper, srv: &Server, line: &str) -> bool {
    if !srv.repl.as_ref().is_some_and(|r| r.several()) {
        return true;
    }
    let d = k.reach().and_then(|r| r.archive.vault.get_doc(&writer_of(line)).ok());
    d.is_some_and(|d| opt_str(&d, "host") == Some(&own_name(srv)))
}
/// Deletes what is too old before anything new is written: on a full disk nothing would be done any more otherwise. `making`: whoever
/// asks is the one that makes full backups here, and has nothing under way.
pub(super) fn make_room(k: &Keeper, srv: &Server, a: &Archive, line: &str, making: bool) {
    // (one that is about to be made waits for this before it looks at what is there)
    let _one = k.trimming.lock().unwrap();
    if let Err(e) = trim(k, srv, a, line, making || k.status().making == 0) {
        say('W', "BACKUP", &format!("what is too old in {} could not all be deleted: {}", k.plan.to, e.msg));
    }
}
/// `made`: when full backups were made, in the order of what they hold.
/// Which full backup is the oldest that has to stay, so that any moment of the last `keep` milliseconds can be brought back. `each`: how often
/// one is made. None: all do.
///
/// After a leap of the clock all seem old, and so they do when the server was off for long. So a gap between two of them that is far longer than it
/// should be counts for one interval, and time that the clock has gone through twice counts once. Then more stays than needed, until there is enough of what is new.
/// `made`: also the time in the log, in milliseconds, which never goes back. Where it hardly went on between two of them, the clock had only been behind.
fn oldest(made: &[(i64, i64)], now: i64, keep: i64, each: i64) -> Option<usize> {
    let (mut age, mut first) = (0, now);
    (0..made.len()).rev().find(|&i| {
        let (wall, log) = made[i];
        let gap = (first - wall).max(0);
        let back = made.get(i + 1).is_some_and(|n| log > 0 && n.1 - log < each / 2 && n.0 - wall > each * 3 / 2);
        age += if back { 0 } else if gap > 2 * each { each } else { gap };
        first = first.min(wall);
        age >= keep
    })
}
/// Deletes what is not needed to bring back any moment of the last days. Other lines are left alone: they are what is left of
/// something that went wrong, and someone may want it.
fn trim(k: &Keeper, srv: &Server, a: &Archive, line: &str, at_once: bool) -> Res<()> {
    _ = a.vault.place.sweep(LOOSE);
    let fulls = a.fulls(line)?;
    let Some(first) = oldest(&fulls.iter().map(|f| (f.wall, (f.end.ts >> 32) as i64 * 1000)).collect::<Vec<_>>(), careful(), (k.plan.keep * DAY as f64) as i64, (k.plan.full * HOUR) as i64) else { return Ok(()) };
    let mut theirs = HashSet::new();
    let mut named = HashSet::new();
    for f in &fulls[..first] {
        named.extend(a.pieces(&f.name).into_iter().flatten().map(|p| object_of(&p.name)));
        if at_once && (srv.repl.is_none() || is_writer(k, srv, line)) {
            theirs.extend(a.pieces(&f.name).into_iter().flatten().map(|p| object_of(&p.name)));
        }
        a.vault.place.delete(&f.name)?;
    }
    // changes in the oldest one that stays may begin before its end
    let begin = get_stamp(&a.vault.get_doc(&fulls[first].name)?, "begin");
    for p in a.parts(line)?.iter().filter(|p| p.to.ts < begin.ts) {
        a.vault.place.delete(&p.name)?;
    }
    for l in a.leaps(line)?.iter().filter(|l| l.at.ts < begin.ts) {
        a.vault.place.delete(&l.name)?;
    }
    // (the last of them from before then still says what the cluster had)
    let lists = a.shard_lists(line)?;
    let old = lists.iter().filter(|l| l.0 <= begin.ts).count().saturating_sub(1);
    for l in &lists[..old] {
        a.vault.place.delete(&l.1)?;
    }
    let (mut used, mut broken) = (HashSet::new(), vec![]);
    for l in a.vault.place.groups("lines/")? {
        for f in a.fulls(&l)? {
            match a.pieces(&f.name) {
                Err(e) if e.kind() == io::ErrorKind::InvalidData => broken.push(f.name),
                r => used.extend(r?.into_iter().map(|p| object_of(&p.name))),
            }
        }
    }
    // What a list that is damaged names nobody knows, so only what is known to have belonged to one of those that have gone is deleted
    let known = |n: &String| broken.is_empty() || named.contains(n);
    if let Some(b) = broken.first() {
        crate::base::report::say('W', "BACKUP", &format!("the full backup {b} is damaged and can't be restored{}. Some files that are not needed any more stay as long as it is there: delete it, or the folder of its line if nobody needs that", if broken.len() > 1 { format!(", and {} more", broken.len() - 1) } else { String::new() }));
    }
    for i in a.vault.place.list("files/")? {
        if !used.contains(&i.name) && known(&i.name) && (theirs.contains(&i.name) || careful() - i.at > LOOSE) {
            a.vault.place.delete(&i.name)?;
        }
    }
    // (files are looked for that may be in volumes which nobody has named yet: next time)
    if srv.repl.is_none() || is_writer(k, srv, line) {
        k.unless_reusing(|| volumes::trim(a)).transpose()?;
    }
    Ok(())
}
/// A file that is no longer read when the server stops: it may take minutes.
struct Watched<'a, R> {
    from: R,
    keeper: &'a Keeper,
}
impl<R: Read> Read for Watched<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.keeper.is_over() { Err(io::Error::other("the server stops")) } else { self.from.read(b) }
    }
}
/// Two files that look the same are the same: full data files are never written to again, only replaced. And their size.
fn look(p: &Path) -> io::Result<(u64, u64)> {
    let mut f = File::open(p)?;
    let m = f.metadata()?;
    let mut b = vec![];
    f.by_ref().take(64).read_to_end(&mut b)?;
    let [disk, id, sec, nsec] = crate::base::sys::identity(&f)?;
    for n in [disk, id, m.len(), sec, nsec] {
        b.extend_from_slice(&n.to_le_bytes());
    }
    Ok((hash_bytes(11, &b), m.len()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_is_old_goes_by_the_backups_themselves() {
        let days = |d: &[i64]| d.iter().map(|d| (d * DAY, 0)).collect::<Vec<_>>();
        let first = |made: &[i64], now: i64| oldest(&days(made), now * DAY, 7 * DAY, DAY);
        assert_eq!(first(&[1, 2, 3], 4), None);
        assert_eq!(first(&[1, 2, 3, 4, 5, 6, 7, 8, 9], 10), Some(2));
        // the clock has gone ahead, and is right again
        assert_eq!(first(&[1, 2, 3, 4, 5, 6, 46], 46), None);
        assert_eq!(first(&[1, 2, 3, 4, 5, 6, 46], 7), None);
        // and it stays there: the old ones go one by one
        assert_eq!(first(&[1, 2, 3, 4, 5, 6, 46, 47, 48], 49), Some(2));
        // all in all
        assert_eq!(first(&[1, 2, 3, 46, 47, 48, 49, 50, 51, 52], 53), Some(3));
        // the clock was wrong for one of them, and is right again: that one doesn't make the others older
        assert_eq!(first(&[1, 2, 46, 3, 4, 5, 6, 7, 8, 9], 10), Some(3));
        assert_eq!(first(&[31, 32, 2, 33, 34], 35), None);
        assert_eq!(first(&[], 5), None);
        // the clock was behind for a moment, again and again
        assert_eq!(first(&[11, 12, 13, 14, 11, 14, 12, 14, 11, 14, 12, 14], 15), None);
        let hours = |d: &[(i64, i64)]| d.iter().map(|d| (d.0 * HOUR as i64, d.1 * HOUR as i64)).collect::<Vec<_>>();
        assert_eq!(oldest(&hours(&[(100, 100), (101, 101), (102, 102), (82, 102), (103, 103)]), 104 * HOUR as i64, 3 * HOUR as i64, HOUR as i64), None);
        assert_eq!(oldest(&hours(&[(100, 100), (101, 101), (102, 102), (82, 102), (103, 103), (104, 104), (105, 105)]), 106 * HOUR as i64, 3 * HOUR as i64, HOUR as i64), Some(4));
    }
}

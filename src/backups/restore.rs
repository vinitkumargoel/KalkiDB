//! `kalkidb restore`: the data as it was at a moment in the past, to undo a mistake.
//!
//! The log of a member of a replica set says when each change was made, but the cleaner lets go of old versions, so a database
//! can't go back by itself. It can go forward: this takes a backup from before the mistake and makes the changes after it once
//! more (forward.rs), up to the moment asked for. Both come from an archive (from_archive.rs), or from two copies that createBackup
//! made (from_copies.rs), and neither is changed. The result is a new data directory, which appears as a whole or not at all.
use crate::backups::archive::Back;
use crate::backups::cluster::{self, Settled};
use crate::backups::files::{self, CATALOG};
use crate::backups::moment::{Before, when};
use crate::backups::vault::Key;
use crate::backups::{from_archive, from_copies};
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt};
use crate::storage::blobs::DIR;
use crate::storage::log::Stamp;
use crate::storage::store::{Db, RESTORING as STAGE};
use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const HELP: &str = "kalkidb restore: makes a new data directory out of a backup, with the newest data or as it was just before a moment

From what a server saves with --backupTo:
  --from <place>     what --backupTo names
  --dbpath <dir>     the directory to make
  --before <moment>  changes from this moment on are left out (default: none are)
  --line <name>      which history, if the place holds several: kalkidb backup list shows them (default: the newest that fits)
  --backupKey <file> the secret, if the backup is encrypted
  --evenDamaged      goes on if the content of some stored files is missing or damaged in the backup, and says which. Without it
                     nothing is restored then
It ends with exit status 3 if it restored files whose content had not been saved yet, and says which --before has all of them.

For each replica set of a sharded cluster, once, with the moment that kalkidb backup common gives:

  --hosts <set>/<host>,<host>   where a replica set of the cluster is from now on, if that has changed. Give it for each such
                     set, the config servers included, and the same ones in every restore

From two backups made with createBackup:

  --backup <dir>     a backup from before that moment (createBackup makes them)
  --changes <dir>    a later backup of the same server, or the data directory of a server that has stopped
  --before <moment>  changes from this moment on are left out: a time with its zone, such as 2026-12-26T14:05:00Z or
                     2026-12-26T14:05:00.250+05:30, or the ts of an entry of local.oplog.rs, such as 1798293900:3
  --dbpath <dir>     the directory to make
  --evenDamaged      as above

The server must have run with --replSet, if only as a set of one member. Neither backup is changed.";

struct Ask {
    from: From,
    /// Where the sets of the cluster are now, as set/host,host.
    hosts: Vec<String>,
    to: PathBuf,
}
enum From {
    Copies(from_copies::Copies),
    Archive(from_archive::Wanted),
}
impl Ask {
    /// None: everything there is.
    fn before(&self) -> Option<Before> {
        match &self.from {
            From::Copies(c) => Some(c.before),
            From::Archive(w) => w.before,
        }
    }
}
/// What came out of it.
pub(super) struct Done {
    /// Entries of the oplog that were made again.
    pub(super) entries: u64,
    last: Stamp,
    /// The first change that was left out. None: there were no more.
    pub(super) left: Option<String>,
    /// The name of the replica set it is of.
    pub(super) set: Option<String>,
    /// What it is in a sharded cluster: shard or config.
    part: Option<&'static str>,
    /// Files were restored whose content had not been saved yet. The moment up to which all of it had.
    pub(super) short: Option<String>,
    /// What else there is to know.
    pub(super) notes: Vec<String>,
    /// The moments that this data has been brought back to, now and before.
    pub(super) back: Vec<Back>,
}
impl Done {
    pub(super) fn new(set: Option<String>, notes: Vec<String>) -> Done {
        Done { entries: 0, last: Stamp { ts: 0, wall: 0, term: 0, flags: 0 }, left: None, set, part: None, short: None, notes, back: vec![] }
    }
    pub(super) fn is_of_cluster(&self) -> bool {
        self.part.is_some()
    }
    /// All changes are made: what is left to do is the same wherever they came from. Gives the term of the last one.
    pub(super) fn finish(&mut self, db: Arc<Db>, hosts: &[String]) -> Res<u32> {
        self.last = db.log.last();
        let Settled { part, notes } = cluster::settle(&db, hosts, self.set.as_deref())?;
        self.part = part;
        self.notes.extend(notes);
        db.log.close();
        Ok(self.last.term)
    }
}

pub fn command(args: impl Iterator<Item = String>) {
    let ask = match Given::read(args).and_then(|g| g.map(Given::ask).transpose()) {
        Ok(Some(a)) => a,
        Ok(None) => return println!("{HELP}"),
        Err(m) => crate::base::stop::quit(m),
    };
    let done = run(&ask).unwrap_or_else(|e| crate::base::stop::quit(format!("restore: {}", e.msg)));
    let short = done.short.clone();
    tell(&ask, done);
    if let Some(moment) = short {
        // a script must not take this for a restore of all there was
        eprintln!("restore: not all files have their content (exit status 3). With --before {moment} and another new directory, data and files are both whole");
        std::process::exit(3);
    }
}
/// Prints a line. Whoever has stopped reading, as behind `| head`, does not make a failure of what is done.
macro_rules! put {
    ($($t:tt)*) => {
        _ = writeln!(io::stdout(), $($t)*)
    };
}
/// Says what has been made and what to do with it.
fn tell(ask: &Ask, done: Done) {
    let to = ask.to.display();
    match ask.before() {
        Some(b) => put!("Restored to {to}: the data as it was just before {b}."),
        None => put!("Restored to {to}: the newest data in the backup."),
    }
    if done.last.ts > 0 {
        put!("  entries of the oplog applied:  {}", done.entries);
        put!("  the last one:                  {}", when(&done.last));
    }
    if let Some(l) = &done.left {
        put!("  the first one left out:        {l}");
    }
    done.notes.iter().for_each(|n| put!("{n}"));
    if done.last.ts == 0 {
        return put!("Start a server on it:  kalkidb --dbpath {to}");
    }
    let set = done.set.unwrap_or("rs0".into());
    if let Some(p) = done.part {
        let own = if p == "config" { ", configsvr: true" } else { "" };
        return put!(
            "Start a server on it:  kalkidb --{p}svr --dbpath {to} --replSet {set}\nIt belongs to no replica set yet: run rs.initiate({{_id: '{set}'{own}, members: [{{_id: 0, host: '<host>:<port>'}}]}}) there, then add empty members.\nWhen all sets of the cluster run, start the routers."
        );
    }
    if ask.before().is_none() {
        return put!("Start a server on it:  kalkidb --dbpath {to} --replSet {set}\nIt belongs to no replica set yet: run rs.initiate() there, then add empty members.");
    }
    put!(
        "Look at it with a server of its own:  kalkidb --dbpath {to} --port 27117 --replSet {set}\nIt belongs to no replica set yet: run rs.initiate() there. Do not add it to the old set, whose members would bring the mistake back."
    );
}

/// The options as they were given.
#[derive(Default)]
struct Given {
    backup: Option<String>,
    changes: Option<String>,
    before: Option<String>,
    dbpath: Option<String>,
    from: Option<String>,
    line: Option<String>,
    key: Option<String>,
    hosts: Vec<String>,
    even: bool,
}
impl Given {
    fn slot(&mut self, option: &str) -> Option<&mut Option<String>> {
        Some(match option {
            "--backup" => &mut self.backup,
            "--changes" => &mut self.changes,
            "--before" => &mut self.before,
            "--dbpath" => &mut self.dbpath,
            "--from" => &mut self.from,
            "--line" => &mut self.line,
            "--backupKey" => &mut self.key,
            _ => return None,
        })
    }
    /// None: they ask for help.
    fn read(mut args: impl Iterator<Item = String>) -> Result<Option<Given>, String> {
        let mut given = Given::default();
        while let Some(a) = args.next() {
            let (k, v) = a.split_once('=').map_or((&a[..], None), |(k, v)| (k, Some(v.to_string())));
            if matches!(k, "--help" | "-h") {
                return Ok(None);
            }
            if k == "--hosts" {
                let h = v.or_else(|| args.next()).unwrap_or_default();
                crate::network::peer::set_address(&h).map_err(|e| format!("restore: --hosts {}", e.msg))?;
                given.hosts.push(h);
                continue;
            }
            if a == "--evenDamaged" {
                given.even = true;
                continue;
            }
            let Some(slot) = given.slot(k) else { return Err(format!("restore: unknown option {k}\n\n{HELP}")) };
            let v = v.or_else(|| args.next()).filter(|v| !v.is_empty()).ok_or(format!("restore: {k} needs a value"))?;
            if slot.replace(v).is_some() {
                return Err(format!("restore: {k} is given twice"));
            }
        }
        Ok(Some(given))
    }
    fn ask(self) -> Result<Ask, String> {
        fn need(v: Option<String>, option: &str) -> Result<String, String> {
            v.ok_or_else(|| format!("restore: {option} is missing\n\n{HELP}"))
        }
        let Given { backup, changes, before, dbpath, from, line, key, hosts, even } = self;
        if let Some(at) = from {
            let to = need(dbpath, "--dbpath")?.into();
            if let Some((option, _)) = [("--backup", &backup), ("--changes", &changes)].iter().find(|o| o.1.is_some()) {
                return Err(format!("restore: {option} can't be used with --from"));
            }
            let key = key.map(|k| Key::read(&k)).transpose()?;
            let before = before.map(|b| Before::parse(&b)).transpose()?;
            return Ok(Ask { from: From::Archive(from_archive::Wanted { at, line, key, before, even, data_only: false }), hosts, to });
        }
        let (backup, changes) = (need(backup, "--backup")?.into(), need(changes, "--changes")?.into());
        let (before, to) = (need(before, "--before")?, need(dbpath, "--dbpath")?.into());
        if let Some((option, _)) = [("--line", &line), ("--backupKey", &key)].iter().find(|o| o.1.is_some()) {
            return Err(format!("restore: {option} goes with --from"));
        }
        let before = Before::parse(&before)?;
        Ok(Ask { from: From::Copies(from_copies::Copies { backup, changes, before, even }), hosts, to })
    }
}

fn run(ask: &Ask) -> Res<Done> {
    let _still = match &ask.from {
        From::Copies(c) => c.hold()?,
        From::Archive(_) => vec![],
    };
    let (made, _mine) = make_dir(&ask.to)?;
    let stage = ask.to.join(STAGE);
    let r = match &ask.from {
        From::Copies(c) => c.restore(&ask.hosts, &stage),
        From::Archive(w) => w.restore(&ask.hosts, &stage),
    };
    let r = r.and_then(|d| put_in_place(&stage, &ask.to, &d.back).map(|_| d));
    if r.is_err() {
        // it was empty before
        if let Ok(d) = std::fs::read_dir(&ask.to) {
            d.flatten().for_each(|f| _ = std::fs::remove_dir_all(f.path()).or_else(|_| std::fs::remove_file(f.path())));
        }
        if made {
            let _ = std::fs::remove_dir(&ask.to);
        }
    }
    r
}
/// Makes the directory, or sees that it is empty. Was it made? As long as the file returned is open, no other restore takes it.
fn make_dir(to: &Path) -> Res<(bool, Option<File>)> {
    let made = match std::fs::DirBuilder::new().mode(0o700).create(to) {
        Ok(()) => {
            sys::sync_above(to).or_else(|e| failed_at(to, e))?;
            true
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => false,
        Err(e) => return failed_at(to, e),
    };
    // (not every system opens directories)
    let mine = File::open(to).ok();
    if let Some(Err(TryLockError::WouldBlock)) = mine.as_ref().map(File::try_lock) {
        return err(INTERNAL_ERROR, format!("another restore is writing to {}", to.display()));
    }
    match std::fs::read_dir(to).map(|mut d| d.next().is_none()) {
        Ok(true) => Ok((made, mine)),
        Ok(false) if to.join(STAGE).exists() => err(INTERNAL_ERROR, format!("{} is left over from a restore that was cut short: delete it first", to.display())),
        Ok(false) => err(INTERNAL_ERROR, format!("{} is not empty: give a new directory", to.display())),
        Err(e) => failed_at(to, e),
    }
}
pub(super) fn failed_at<T>(p: &Path, e: io::Error) -> Res<T> {
    err(INTERNAL_ERROR, format!("{}: {e}", p.display()))
}
/// A file with this name says that the directory was restored. The server that the backup is of may still run, and have files in cheaper storage
/// that are those of this one too: doors/files/tiers/left.rs sees to it that neither takes them from the other.
pub const RESTORED: &str = "restored";

pub(super) fn mark(dir: &Path) -> Res<()> {
    std::fs::write(dir.join(RESTORED), "This is a backup, or was restored from one. A server that is started here deletes this file when it has seen that.\n").or_else(|e| failed_at(dir, e))
}
/// In this file the data says to which moments of a cluster it has been brought back, one in each line as an optime, with the number of the try behind
/// it if that isn't the first. What the server saves from then on
/// has to be told from what was saved before, and that of one shard from that of the others, which may not have been restored with it (common.rs).
const BACK: &str = "brought-back";
/// What it says. None: there is no such file.
pub(super) fn brought_back(dir: &Path) -> Option<Vec<Back>> {
    let read = |l: &str| {
        let (to, again) = l.split_once(' ').unwrap_or((l, "1"));
        Some(Back { to: to.parse().ok()?, again: again.parse().ok()? })
    };
    Some(std::fs::read_to_string(dir.join(BACK)).ok()?.lines().filter_map(read).collect())
}
/// Moves what has been made to its place.
fn put_in_place(stage: &Path, to: &Path, back: &[Back]) -> Res<()> {
    // the catalog comes last: without it no server takes the rest for a database
    for f in files::of(stage)?.iter().filter(|f| !files::is_named(f, CATALOG)) {
        std::fs::rename(f, to.join(f.file_name().unwrap()))?;
    }
    mark(to)?;
    if !back.is_empty() {
        let all: String = back.iter().map(|b| if b.again > 1 { format!("{} {}\n", b.to, b.again) } else { format!("{}\n", b.to) }).collect();
        crate::backups::keeper::write_own(&to.join(BACK), all.as_bytes()).or_else(|e| failed_at(to, e))?;
    }
    match std::fs::rename(stage.join(DIR), to.join(DIR)) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        r => r?,
    }
    sys::sync_dir(to)?;
    match std::fs::rename(stage.join(CATALOG), to.join(CATALOG)) {
        // of a database that nobody has written to
        Err(e) if e.kind() == ErrorKind::NotFound && !files::of(to)?.iter().any(|f| files::is_segment(f)) => {}
        r => r?,
    }
    std::fs::remove_dir_all(stage)?;
    sys::sync_dir(to)?;
    Ok(())
}
pub(super) fn text(p: &Path) -> Res<&str> {
    p.to_str().ok_or_else(|| Err { code: INTERNAL_ERROR, msg: "the name of the directory must be valid UTF-8".into(), extra: vec![] })
}

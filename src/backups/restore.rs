//! `kalkidb restore`: the data as it was at a moment in the past, to undo a mistake.
//!
//! The log of a member of a replica set says when each change was made, but the cleaner lets go of old versions, so a database
//! can't go back by itself. It can go forward: this takes a backup from before the mistake and makes the changes after it once
//! more, up to the moment asked for. They come from the log in a later backup and are made as a secondary makes them (replay.rs).
//! Neither backup is changed. The result is a new data directory, which appears as a whole or not at all.
use crate::backups::archive::{Archive, Full, Line, chain};
use crate::backups::vault::Key;
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt, OpenOptionsExt};
use crate::replication::member::get_stamp;
use crate::replication::pull::{Place, get_recs, place};
use crate::replication::repl::Repl;
use crate::replication::replay::Applier;
use crate::storage::log::{Log, NOTE, Rec, SEG, Stamp};
use crate::storage::store::{Db, RESTORING as STAGE};
use crate::types::bson::*;
use crate::types::show::json;
use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const HELP: &str = "kalkidb restore: makes a new data directory out of a backup, with the newest data or as it was just before a moment

From what a server saves with --backupTo:
  --from <place>     what --backupTo names
  --dbpath <dir>     the directory to make
  --before <moment>  changes from this moment on are left out (default: none are)
  --line <name>      which history, if the place holds several: kalkidb backup list shows them (default: the newest that fits)
  --backupKey <file> the secret, if the backup is encrypted

For each replica set of a sharded cluster, once, with the moment that kalkidb backup common gives:

  --hosts <set>/<host>,<host>   where a replica set of the cluster is from now on, if that has changed. Give it for each such
                     set, the config servers included, and the same ones in every restore

From two backups made with createBackup:

  --backup <dir>     a backup from before that moment (createBackup makes them)
  --changes <dir>    a later backup of the same server, or the data directory of a server that has stopped
  --before <moment>  changes from this moment on are left out: a time with its zone, such as 2026-12-26T14:05:00Z or
                     2026-12-26T14:05:00.250+05:30, or the ts of an entry of local.oplog.rs, such as 1798293900:3
  --dbpath <dir>     the directory to make

The server must have run with --replSet, if only as a set of one member. Neither backup is changed.";
/// Bytes of records made ready at once.
const BATCH: u64 = 4 << 20;

/// The moment that means the same on all servers of a cluster: an optime.
pub fn cluster_moment(s: &str) -> Result<u64, String> {
    Before::parse(s).map(|b| match b {
        Before::Optime(t) => t,
        Before::Time(ms) => ((ms / 1000) as u64) << 32,
    })
}
/// The first moment that is left out.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Before {
    /// By the clock of the server that wrote, in milliseconds.
    Time(i64),
    Optime(u64),
}
impl Before {
    fn parse(s: &str) -> Result<Before, String> {
        let wrong = || format!("--before {s}: give a time with its zone, such as 2026-12-26T14:05:00Z, or the ts of an oplog entry, such as 1798293900:3");
        let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u32>().ok()).flatten();
        if let Some((a, b)) = s.split_once(':')
            && let (Some(a @ 1_000_000_000..), Some(b)) = (number(a), number(b))
        // or it is the time of a day
        {
            return Ok(Before::Optime((a as u64) << 32 | b as u64));
        }
        // the restore may run in another zone than the one meant, so it is not guessed
        let zoned = s.ends_with('Z') || s.get(16..).is_some_and(|x| x.contains(['+', '-']));
        if !zoned || !s.as_bytes().iter().take(4).all(u8::is_ascii_digit) || s.as_bytes().get(4) != Some(&b'-') {
            return Err(wrong());
        }
        crate::types::date_text::read(s.as_bytes(), None, &crate::types::zone::Zone::Utc).map(Before::Time).map_err(|_| wrong())
    }
    /// Is something written then to be left out?
    fn reached(self, s: &Stamp) -> bool {
        match self {
            Before::Time(ms) => wall(s) >= ms,
            Before::Optime(ts) => s.ts >= ts,
        }
    }
}
impl std::fmt::Display for Before {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Before::Time(ms) => f.write_str(&time(*ms)),
            Before::Optime(ts) => write!(f, "{}:{}", ts >> 32, *ts as u32),
        }
    }
}
fn time(ms: i64) -> String {
    crate::types::date_format::iso(ms, "Z").unwrap_or_default()
}
/// When something was written. Of a record that has been cleaned away only the optime is known.
fn wall(s: &Stamp) -> i64 {
    if s.wall != 0 { s.wall } else { (s.ts >> 32) as i64 * 1000 }
}
fn when(s: &Stamp) -> String {
    format!("{} (ts {}:{})", time(wall(s)), s.ts >> 32, s.ts as u32)
}

struct Ask {
    from: From,
    /// Where the sets of the cluster are now, as set/host,host.
    hosts: Vec<String>,
    /// None: everything there is.
    before: Option<Before>,
    to: PathBuf,
}
enum From {
    Copies { backup: PathBuf, changes: PathBuf },
    Archive { at: String, line: Option<String>, key: Option<Key> },
}
/// What came out of it.
struct Done {
    /// Entries of the oplog that were made again.
    entries: u64,
    last: Stamp,
    /// The first change that was left out. None: there were no more.
    left: Option<String>,
    set: Option<String>,
    /// What it is in a sharded cluster: shard or config.
    part: Option<&'static str>,
    /// What else there is to know.
    notes: Vec<String>,
}

pub fn command(args: impl Iterator<Item = String>) {
    let ask = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => return println!("{HELP}"),
        Err(m) => crate::base::stop::quit(m),
    };
    let done = run(&ask).unwrap_or_else(|e| crate::base::stop::quit(format!("restore: {}", e.msg)));
    match &ask.before {
        Some(b) => println!("Restored to {}: the data as it was just before {b}.", ask.to.display()),
        None => println!("Restored to {}: the newest data in the backup.", ask.to.display()),
    }
    if done.last.ts > 0 {
        println!("  entries of the oplog applied:  {}", done.entries);
        println!("  the last one:                  {}", when(&done.last));
    }
    if let Some(l) = &done.left {
        println!("  the first one left out:        {l}");
    }
    done.notes.iter().for_each(|n| println!("{n}"));
    if done.last.ts == 0 {
        return println!("Start a server on it:  kalkidb --dbpath {}", ask.to.display());
    }
    let (to, set) = (ask.to.display(), done.set.unwrap_or("rs0".into()));
    if let Some(p) = done.part {
        let own = if p == "config" { ", configsvr: true" } else { "" };
        return println!(
            "Start a server on it:  kalkidb --{p}svr --dbpath {to} --replSet {set}\nIt belongs to no replica set yet: run rs.initiate({{_id: '{set}'{own}, members: [{{_id: 0, host: '<host>:<port>'}}]}}) there, then add empty members.\nWhen all sets of the cluster run, start the routers."
        );
    }
    if ask.before.is_none() {
        return println!("Start a server on it:  kalkidb --dbpath {to} --replSet {set}\nIt belongs to no replica set yet: run rs.initiate() there, then add empty members.");
    }
    println!(
        "Look at it with a server of its own:  kalkidb --dbpath {to} --port 27117 --replSet {set}\nIt belongs to no replica set yet: run rs.initiate() there. Do not add it to the old set, whose members would bring the mistake back."
    );
}
fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Ask>, String> {
    let names = ["--backup", "--changes", "--before", "--dbpath", "--from", "--line", "--backupKey"];
    let mut got = [const { None::<String> }; 7];
    let mut hosts = vec![];
    while let Some(a) = args.next() {
        let (k, v) = a.split_once('=').map_or((&a[..], None), |(k, v)| (k, Some(v.to_string())));
        if matches!(k, "--help" | "-h") {
            return Ok(None);
        }
        if k == "--hosts" {
            let h = v.or_else(|| args.next()).unwrap_or_default();
            crate::sharding::mesh::Set::new("", &h).map_err(|e| format!("restore: --hosts {}", e.msg))?;
            hosts.push(h);
            continue;
        }
        let Some(i) = names.iter().position(|n| *n == k) else { return Err(format!("restore: unknown option {k}\n\n{HELP}")) };
        let v = v.or_else(|| args.next()).filter(|v| !v.is_empty()).ok_or(format!("restore: {k} needs a value"))?;
        if got[i].replace(v).is_some() {
            return Err(format!("restore: {k} is given twice"));
        }
    }
    let missing = |of: &[usize]| of.iter().find(|i| got[**i].is_none()).map_or(Ok(()), |i| Err(format!("restore: {} is missing\n\n{HELP}", names[*i])));
    let archive = got[4].is_some();
    missing(if archive { &[3] } else { &[0, 1, 2, 3] })?;
    if let Some(i) = (if archive { 0..2 } else { 5..7 }).find(|i| got[*i].is_some()) {
        return Err(format!("restore: {} {} --from", names[i], if archive { "can't be used with" } else { "goes with" }));
    }
    let [backup, changes, before, to, at, line, key] = got;
    let from = match (at, backup, changes) {
        (Some(at), ..) => From::Archive { at, line, key: key.map(|k| Key::read(&k)).transpose()? },
        (_, Some(b), Some(c)) => From::Copies { backup: b.into(), changes: c.into() },
        _ => unreachable!(),
    };
    Ok(Some(Ask { from, hosts, before: before.map(|b| Before::parse(&b)).transpose()?, to: to.unwrap().into() }))
}

fn run(ask: &Ask) -> Res<Done> {
    let _still = match &ask.from {
        From::Copies { backup, changes } => vec![source(backup)?, source(changes)?],
        From::Archive { .. } => vec![],
    };
    let made = match std::fs::read_dir(&ask.to).map(|mut d| d.next().is_none()) {
        Ok(true) => false,
        Ok(false) if ask.to.join(STAGE).exists() => return err(INTERNAL_ERROR, format!("{} is left over from a restore that was cut short: delete it first", ask.to.display())),
        Ok(false) => return err(INTERNAL_ERROR, format!("{} is not empty: give a new directory", ask.to.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            std::fs::DirBuilder::new().mode(0o700).create(&ask.to).or_else(|e| at(&ask.to, e))?;
            true
        }
        Err(e) => return at(&ask.to, e),
    };
    let stage = ask.to.join(STAGE);
    let r = match &ask.from {
        From::Copies { backup, changes } => fill(backup, changes, ask, &stage),
        From::Archive { at, line, key } => fetch(at, line.as_deref(), key, ask, &stage),
    };
    let r = r.and_then(|d| settle(&stage, &ask.to).map(|_| d));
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
fn at<T>(p: &Path, e: io::Error) -> Res<T> {
    err(INTERNAL_ERROR, format!("{}: {e}", p.display()))
}
/// The configuration of a config server is only valid for one, so this takes the part that the data was made in.
fn play(dir: &Path) {
    let d = std::fs::read(dir.join("replset")).unwrap_or_default();
    let keeps = crate::storage::store::sealed(&d).is_some_and(|d| opt_bool(opt_doc(d, "config"), "configsvr", false));
    crate::base::cluster_part::be(if keeps { crate::base::cluster_part::Part::Config } else { crate::base::cluster_part::Part::None });
}
/// Makes sure that a directory holds a database which nobody changes, now or while the file returned is open.
fn source(dir: &Path) -> Res<Option<File>> {
    if !dir.join("catalog").exists() {
        return err(INTERNAL_ERROR, format!("{} is no backup: it has no file \"catalog\"", dir.display()));
    }
    if dir.extension().is_some_and(|x| x == "partial") {
        return err(INTERNAL_ERROR, format!("{} is a backup that was cut short", dir.display()));
    }
    play(dir);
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
fn bring(file: &Path, to: &Path) -> io::Result<()> {
    let to = to.join(file.file_name().unwrap());
    // a file that is not to be written to could not be opened under the new name either
    if !sys::is_read_only(&file.metadata()?) && std::fs::hard_link(file, &to).is_ok() {
        return Ok(());
    }
    let mut new = File::options().write(true).create_new(true).mode(0o600).open(&to)?;
    io::copy(&mut File::open(file)?, &mut new)?;
    new.sync_all()
}
/// Moves what has been made to its place.
fn settle(stage: &Path, to: &Path) -> Res<()> {
    // the catalog comes last: without it no server takes the rest for a database
    let ready = |name: &str| name.ends_with(".seg") || matches!(name, "list" | "replset");
    let files: Vec<PathBuf> = std::fs::read_dir(stage)?.flatten().map(|f| f.path()).filter(|p| p.file_name().is_some_and(|n| ready(&n.to_string_lossy()))).collect();
    for f in files {
        std::fs::rename(&f, to.join(f.file_name().unwrap()))?;
    }
    sys::sync_dir(to)?;
    match std::fs::rename(stage.join("catalog"), to.join("catalog")) {
        // of a database that nobody has written to
        Err(e) if e.kind() == ErrorKind::NotFound && !std::fs::read_dir(to)?.flatten().any(|f| f.path().extension().is_some_and(|x| x == "seg")) => {}
        r => r?,
    }
    std::fs::remove_dir_all(stage)?;
    sys::sync_dir(to)?;
    Ok(())
}
fn text(p: &Path) -> Res<&str> {
    p.to_str().ok_or_else(|| Err { code: INTERNAL_ERROR, msg: "the name of the directory must be valid UTF-8".into(), extra: vec![] })
}
fn fill(backup: &Path, changes: &Path, ask: &Ask, stage: &Path) -> Res<Done> {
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
/// Makes changes once more, up to a moment.
struct Replay<'a> {
    db: &'a Db,
    before: Option<Before>,
    to: Applier,
    /// Entries of the oplog that were made.
    entries: u64,
    seen: u64,
    bytes: u64,
    told: Instant,
}
impl<'a> Replay<'a> {
    fn new(db: &'a Db, before: Option<Before>) -> Replay<'a> {
        Replay { db, before, to: Applier::default(), entries: 0, seen: db.log.last().ts, bytes: 0, told: Instant::now() }
    }
    fn reached(&self, s: &Stamp) -> bool {
        self.before.is_some_and(|b| b.reached(s))
    }
    /// Makes the changes of whole groups.
    fn run(&mut self, go: &[Rec]) -> Res<()> {
        let db = self.db;
        self.to.run(db, go)?;
        for s in go.iter().filter_map(|r| r.stamp()) {
            self.entries += (s.ts != self.seen) as u64;
            self.seen = s.ts;
        }
        db.log.push();
        self.bytes += go.iter().map(|r| r.size).sum::<u64>();
        if self.bytes >= SEG {
            // as in a server: what is dead makes room, and what was dropped leaves memory
            self.bytes = 0;
            db.log.sync();
            db.committed.store(db.log.last().ts, Release);
            db.tidy()?;
        }
        if self.told.elapsed() > Duration::from_secs(5) {
            self.told = Instant::now();
            eprintln!("restore: at {}, {} entries of the oplog applied", time(wall(&db.log.last())), self.entries);
        }
        Ok(())
    }
}
/// Makes the changes that come after the end of the backup, up to the moment asked for. Returns how many entries of the oplog
/// they are, and what the first one left out is.
fn replay(backup: &Path, changes: &Path, before: Before, db: &Db) -> Res<(u64, Option<String>)> {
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

// ---- from an archive ----

/// Files fetched at once.
const HANDS: usize = 4;

/// Makes the data out of the newest full backup before the moment and the changes after it.
fn fetch(from: &str, line: Option<&str>, key: &Option<Key>, ask: &Ask, stage: &Path) -> Res<Done> {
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
fn end_of(a: &Archive, f: &Full) -> Res<Stamp> {
    match a.vault.get_doc(&f.name) {
        Ok(d) => Ok(get_stamp(&d, "end")),
        // that comes out when its files are fetched
        Err(e) if e.kind() == ErrorKind::InvalidData => Ok(f.end),
        Err(e) => Err(e.into()),
    }
}
/// Fetches the files of a full backup and sees that each is what was saved.
fn bring_all(a: &Archive, f: &Full, stage: &Path) -> io::Result<()> {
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
fn go_on(a: &Arc<Archive>, l: &Line, f: &Full, ask: &Ask, stage: &Path, mut notes: Vec<String>) -> Res<Done> {
    let before = ask.before;
    let logged = f.end.ts > 0;
    play(stage);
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
/// Tells the data of a cluster's replica set where the others are now. Gives which part of the cluster this is and
/// what there is to know about it.
fn resettle(db: &Db, hosts: &[String]) -> Res<(Option<&'static str>, Vec<String>)> {
    const SHARDS: &str = "config.shards";
    let now = |at: &str| hosts.iter().find(|h| h.split('/').next() == at.split('/').next()).filter(|h| *h != at);
    let mut notes = vec![];
    let put = |ns: &str, d: &[u8], key: &str| -> Res<String> {
        let at = opt_str(d, key).unwrap_or("");
        let Some(new) = now(at) else { return Ok(at.into()) };
        let d = crate::types::bson::doc(|o| iter(d).for_each(|e| if e.key == key.as_bytes() { o.str(key, new) } else { o.el(&e) }));
        // as its primary would: nobody else has this data
        db.log.allow(Some(db.log.last().term));
        let r = crate::commands::state::keep(db, ns, opt_str(&d, "_id").unwrap_or(""), Some(&d));
        db.log.allow(None);
        r.map(|_| new.clone())
    };
    let own = crate::commands::state::one(db, crate::sharding::shard::OWN, "shardIdentity")?;
    if let Some(d) = &own {
        let at = put(crate::sharding::shard::OWN, d, "config")?;
        notes.push(format!("This is the shard {}. It will look for the config servers at {at}.", opt_str(d, "shardName").unwrap_or("")));
    }
    let mut shards = vec![];
    if let Some(c) = db.coll(SHARDS)? {
        let d = c.look()?;
        shards = d.ids.all().filter_map(|r| d.doc(&db.log, r)).map(<[u8]>::to_vec).collect();
    }
    for d in &shards {
        let at = put(SHARDS, d, "host")?;
        notes.push(format!("These config servers will look for the shard {} at {at}.", opt_str(d, "_id").unwrap_or("")));
    }
    if notes.is_empty() {
        return if hosts.is_empty() { Ok((None, notes)) } else { err(INTERNAL_ERROR, "--hosts is for a sharded cluster, and this data is of none") };
    }
    notes.push("If one of them has moved, restore with --hosts.".into());
    Ok((Some(if own.is_some() { "shard" } else { "config" }), notes))
}
/// Was the record with this optime written at the same millisecond here? Servers that were set up at the same time may have the
/// same optimes.
pub fn same(log: &Log, s: &Stamp) -> bool {
    let mut yes = true;
    let mut at = log.seek(s.ts.saturating_sub(1));
    log.walk(&mut at, &mut |_, r| {
        let Some(x) = r.stamp() else { return true };
        if x.ts == s.ts {
            yes &= s.wall == 0 || x.wall == s.wall;
        }
        x.ts <= s.ts
    });
    yes
}
/// Says in a few words what a group of records does, so that one can see whether it is the mistake.
fn describe(db: &Db, group: &[Rec]) -> String {
    let what = |r: &Rec| {
        if r.kind == NOTE {
            let cmds = get(r.data, b"cmds");
            let cmd = cmds.iter().flat_map(|c| c.items()).next();
            return match cmd {
                Some(c) => format!("{} {}", opt_str(c.v, "ns").unwrap_or("").trim_end_matches(".$cmd"), short(opt_doc(c.v, "o"))),
                None => get(r.data, b"n").map_or("a change of users or settings".into(), |n| format!("a note, {}", short(n.v))),
            };
        }
        let ns = db.named(r.coll, u64::MAX).map_or(format!("collection {}", r.coll), |n| n.0.ns.clone());
        let kind = match r.stamp().unwrap().flags as u8 {
            crate::storage::oplog::INSERT => "insert into",
            crate::storage::oplog::DELETE => "delete from",
            crate::storage::oplog::HIDDEN => "internal change of",
            _ => "update of",
        };
        let id = get(r.data, b"_id").map_or(String::new(), |id| format!(" {}", short(&crate::types::bson::doc(|o| o.el(&id)))));
        format!("{kind} {ns}{id}")
    };
    let (Some(first), Some(last)) = (group.first(), group.last()) else { return String::new() };
    let more = if group.len() > 1 { format!(", and {} more in one step", group.len() - 1) } else { String::new() };
    format!("{}: {}{more}", when(&last.stamp().unwrap()), what(first))
}
fn short(d: &[u8]) -> String {
    let s = json(&El { t: DOC, key: b"", v: d });
    if s.chars().count() > 200 { s.chars().take(200).chain("...".chars()).collect() } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moments() {
        let ok = |s: &str, b: Before| assert_eq!(Before::parse(s), Ok(b), "{s}");
        ok("1798293900:3", Before::Optime(1798293900 << 32 | 3));
        ok("1970-01-01T00:00:01Z", Before::Time(1000));
        ok("1970-01-01T05:30:01.250+05:30", Before::Time(1250));
        ok("1970-01-02 00:00:00-0100", Before::Time(90_000_000));
        ok("1970-01-01T00:01Z", Before::Time(60_000));
        // no zone, no time, or something else
        for s in ["", "2026-12-26T14:05:00", "2026-12-26", "14:05", "yesterday", "now Z", "2026-13-26T14:05:00Z", "1:2:3", "99999999999:1", "-1:1", "12/26/2026 14:05:00Z"] {
            assert!(Before::parse(s).is_err(), "{s} is taken");
        }
    }
}

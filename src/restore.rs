//! `sandpiperdb restore`: the data as it was at a moment in the past, to undo a mistake.
//!
//! The log of a member of a replica set says when each change was made, but the cleaner lets go of old versions, so a database
//! can't go back by itself. It can go forward: this takes a backup from before the mistake and makes the changes after it once
//! more, up to the moment asked for. They come from the log in a later backup and are made as a secondary makes them (replay.rs).
//! Neither backup is changed. The result is a new data directory, which appears as a whole or not at all.
use crate::bson::*;
use crate::err::*;
use crate::expr::json;
use crate::log::{Log, NOTE, Rec, SEG, Stamp};
use crate::pull::{Place, place};
use crate::repl::Repl;
use crate::replay::Applier;
use crate::store::Db;
use std::fs::{File, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

const HELP: &str = "sandpiperdb restore: makes a new data directory with the data as it was just before a moment, to undo a mistake

  --backup <dir>     a backup from before that moment (createBackup makes them)
  --changes <dir>    a later backup of the same server, or the data directory of a server that has stopped
  --before <moment>  changes from this moment on are left out: a time with its zone, such as 2026-12-26T14:05:00Z or
                     2026-12-26T14:05:00.250+05:30, or the ts of an entry of local.oplog.rs, such as 1798293900:3
  --dbpath <dir>     the directory to make

The server must have run with --replSet, if only as a set of one member. Neither backup is changed.";
/// Bytes of records made ready at once.
const BATCH: u64 = 4 << 20;
/// Where the new directory is put together, inside itself.
const STAGE: &str = "restoring";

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
        crate::date_text::read(s.as_bytes(), None, &crate::zone::Zone::Utc).map(Before::Time).map_err(|_| wrong())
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
    crate::date_format::iso(ms, "Z").unwrap_or_default()
}
/// When something was written. Of a record that has been cleaned away only the optime is known.
fn wall(s: &Stamp) -> i64 {
    if s.wall != 0 { s.wall } else { (s.ts >> 32) as i64 * 1000 }
}
fn when(s: &Stamp) -> String {
    format!("{} (ts {}:{})", time(wall(s)), s.ts >> 32, s.ts as u32)
}

struct Ask {
    backup: PathBuf,
    changes: PathBuf,
    before: Before,
    to: PathBuf,
}
/// What came out of it.
struct Done {
    /// Entries of the oplog that were made again.
    entries: u64,
    last: Stamp,
    /// The first change that was left out. None: there were no more.
    left: Option<String>,
    set: Option<String>,
}

pub fn command(args: impl Iterator<Item = String>) {
    let ask = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => return println!("{HELP}"),
        Err(m) => crate::fail(m),
    };
    let done = run(&ask).unwrap_or_else(|e| crate::fail(format!("restore: {}", e.msg)));
    println!("Restored to {}: the data as it was just before {}.", ask.to.display(), ask.before);
    println!("  entries of the oplog applied:  {}", done.entries);
    println!("  the last one:                  {}", when(&done.last));
    match &done.left {
        Some(l) => println!("  the first one left out:        {l}"),
        None => {
            println!("WARNING: {} holds no change from {} or later. If there were more changes before that moment, they are not here: take a new backup and use that for --changes.", ask.changes.display(), ask.before)
        }
    }
    let (to, set) = (ask.to.display(), done.set.unwrap_or("rs0".into()));
    println!(
        "Look at it with a server of its own:  sandpiperdb --dbpath {to} --port 27117 --replSet {set}\nIt belongs to no replica set yet: run rs.initiate() there. Do not add it to the old set, whose members would bring the mistake back."
    );
}
fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Ask>, String> {
    let names = ["--backup", "--changes", "--before", "--dbpath"];
    let mut got = [const { None::<String> }; 4];
    while let Some(a) = args.next() {
        let (k, v) = a.split_once('=').map_or((&a[..], None), |(k, v)| (k, Some(v.to_string())));
        if matches!(k, "--help" | "-h") {
            return Ok(None);
        }
        let Some(i) = names.iter().position(|n| *n == k) else { return Err(format!("restore: unknown option {k}\n\n{HELP}")) };
        let v = v.or_else(|| args.next()).filter(|v| !v.is_empty()).ok_or(format!("restore: {k} needs a value"))?;
        if got[i].replace(v).is_some() {
            return Err(format!("restore: {k} is given twice"));
        }
    }
    if let Some(i) = got.iter().position(Option::is_none) {
        return Err(format!("restore: {} is missing\n\n{HELP}", names[i]));
    }
    let [backup, changes, before, to] = got.map(Option::unwrap);
    Ok(Some(Ask { backup: backup.into(), changes: changes.into(), before: Before::parse(&before)?, to: to.into() }))
}

fn run(ask: &Ask) -> Res<Done> {
    let _still = [source(&ask.backup)?, source(&ask.changes)?];
    let made = match std::fs::read_dir(&ask.to).map(|mut d| d.next().is_none()) {
        Ok(true) => false,
        Ok(false) if ask.to.join(STAGE).exists() => return err(1, format!("{} is left over from a restore that was cut short: delete it first", ask.to.display())),
        Ok(false) => return err(1, format!("{} is not empty: give a new directory", ask.to.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => {
            std::fs::DirBuilder::new().mode(0o700).create(&ask.to).or_else(|e| at(&ask.to, e))?;
            true
        }
        Err(e) => return at(&ask.to, e),
    };
    let r = fill(ask, &ask.to.join(STAGE));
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
    err(1, format!("{}: {e}", p.display()))
}
/// Makes sure that a directory holds a database which nobody changes, now or while the file returned is open.
fn source(dir: &Path) -> Res<Option<File>> {
    if !dir.join("catalog").exists() {
        return err(1, format!("{} is no backup: it has no file \"catalog\"", dir.display()));
    }
    if dir.extension().is_some_and(|x| x == "partial") {
        return err(1, format!("{} is a backup that was cut short", dir.display()));
    }
    if Repl::half(dir)? {
        return err(1, format!("{} holds only a part of the data: the server was still copying it from another member", dir.display()));
    }
    let lock = match File::open(dir.join("lock")) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None), // a backup nobody has opened
        r => r.or_else(|e| at(&dir.join("lock"), e))?,
    };
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => err(1, format!("a server is using {}: make a backup of it with createBackup, and use that", dir.display())),
        Err(TryLockError::Error(e)) => at(dir, e),
        Ok(()) => Ok(Some(lock)),
    }
}
/// Gives a directory a file of another one: a link where that is possible, because the log never writes to a file with a second
/// name, or else a copy.
fn bring(file: &Path, to: &Path) -> io::Result<()> {
    let to = to.join(file.file_name().unwrap());
    // a file that is not to be written to could not be opened under the new name either
    if file.metadata()?.mode() & 0o200 != 0 && std::fs::hard_link(file, &to).is_ok() {
        return Ok(());
    }
    let mut new = File::options().write(true).create_new(true).mode(0o600).open(&to)?;
    io::copy(&mut File::open(file)?, &mut new)?;
    new.sync_all()
}
fn fill(ask: &Ask, stage: &Path) -> Res<Done> {
    std::fs::DirBuilder::new().mode(0o700).create(stage)?;
    for f in std::fs::read_dir(&ask.backup)? {
        let f = f?.path();
        let name = f.file_name().unwrap().to_string_lossy();
        if name.ends_with(".seg") || matches!(&*name, "list" | "catalog") {
            bring(&f, stage).or_else(|e| at(&f, e))?;
        }
    }
    let cut = Repl::to_cut(&ask.backup)?;
    if cut.is_some() {
        return err(1, format!("{} was about to undo changes that its set never confirmed: start and stop a server on it first, or use another backup", ask.backup.display()));
    }
    let Some(dir) = stage.to_str() else { return err(1, "the name of the directory must be valid UTF-8") };
    let db = Db::open(dir, true, None).or_else(|e| at(&ask.backup, e))?;
    let (entries, left) = replay(ask, &db)?;
    let done = Done { entries, last: db.log.last(), left, set: Repl::known(&ask.backup.to_string_lossy())? };
    db.log.close();
    drop(db);
    Repl::alone_from_here(&ask.backup, stage, done.last.term)?;
    // the catalog comes last: without it no server takes the rest for a database
    let ready = |name: &str| name.ends_with(".seg") || matches!(name, "list" | "replset");
    let files: Vec<PathBuf> = std::fs::read_dir(stage)?.flatten().map(|f| f.path()).filter(|p| p.file_name().is_some_and(|n| ready(&n.to_string_lossy()))).collect();
    for f in files {
        std::fs::rename(&f, ask.to.join(f.file_name().unwrap()))?;
    }
    File::open(&ask.to)?.sync_all()?;
    std::fs::rename(stage.join("catalog"), ask.to.join("catalog"))?;
    std::fs::remove_dir_all(stage)?;
    File::open(&ask.to)?.sync_all()?;
    Ok(done)
}
/// Makes the changes that come after the end of the backup, up to the moment asked for. Returns how many entries of the oplog
/// they are, and what the first one left out is.
fn replay(ask: &Ask, db: &Db) -> Res<(u64, Option<String>)> {
    let (old, new) = (ask.backup.display(), ask.changes.display());
    let none = |dir| err(1, format!("{dir} has no operation log, which says when each change was made: the server has to run with --replSet, if only as a set of one member"));
    let begin = db.log.last();
    if begin.ts == 0 {
        return none(old);
    }
    if ask.before.reached(&begin) {
        return err(1, format!("{old} is too new: its last change is from {}, and changes from {} on are to be left out. Use an older backup", when(&begin), ask.before));
    }
    let Some(dir) = ask.changes.to_str() else { return err(1, "the name of the directory must be valid UTF-8") };
    let log = Log::look(dir).or_else(|e| at(&ask.changes, e))?;
    let end = log.last();
    if end.ts == 0 {
        return none(new);
    }
    if end.ts < begin.ts {
        return err(1, format!("{new} ends at {}, before {old}, which ends at {}. --backup names the older one, and --changes the newer one", when(&end), when(&begin)));
    }
    let mut next = match place(&log, &begin) {
        Place::Here(p) if same(&log, &begin) => p,
        Place::Gone => {
            return err(1, format!("there is a gap: {old} ends at {}, and the operation log in {new} begins after that. Use backups that are closer together, or keep a longer log with --oplogSize", when(&begin)));
        }
        _ => return err(1, format!("{new} does not go on from {old}, which ends at {}: they are of different servers, or that change was undone in a rollback", when(&begin))),
    };
    let mut to = Applier::default();
    let (mut entries, mut seen, mut bytes, mut told) = (0, begin.ts, 0, Instant::now());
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
                stop = ask.before.reached(&s);
                if !stop {
                    whole = recs.len();
                }
            }
            !stop
        });
        let (go, rest) = recs.split_at(whole);
        to.run(db, go)?;
        for s in go.iter().filter_map(|r| r.stamp()) {
            entries += (s.ts != seen) as u64;
            seen = s.ts;
        }
        if stop {
            return Ok((entries, Some(describe(db, rest))));
        }
        if go.is_empty() {
            return Ok((entries, None)); // what is left is half a group, if anything
        }
        db.log.push();
        bytes += size;
        if bytes >= SEG {
            // as in a server: what is dead makes room, and what was dropped leaves memory
            bytes = 0;
            db.log.sync();
            db.committed.store(db.log.last().ts, Release);
            db.tidy()?;
        }
        if told.elapsed() > Duration::from_secs(5) {
            told = Instant::now();
            eprintln!("restore: at {}, {entries} entries of the oplog applied", time(wall(&db.log.last())));
        }
    }
}
/// Was the record with this optime written at the same millisecond here? Servers that were set up at the same time may have the
/// same optimes.
fn same(log: &Log, s: &Stamp) -> bool {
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
            crate::oplog::INSERT => "insert into",
            crate::oplog::DELETE => "delete from",
            crate::oplog::HIDDEN => "internal change of",
            _ => "update of",
        };
        let id = get(r.data, b"_id").map_or(String::new(), |id| format!(" {}", short(&crate::oplog::doc(|o| o.el(&id)))));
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

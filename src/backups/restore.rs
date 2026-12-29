//! `kalkidb restore`: the data as it was at a moment in the past, to undo a mistake.
//!
//! The log of a member of a replica set says when each change was made, but the cleaner lets go of old versions, so a database
//! can't go back by itself. It can go forward: this takes a backup from before the mistake and makes the changes after it once
//! more, up to the moment asked for. They come from the log in a later backup and are made as a secondary makes them (replay.rs).
//! Neither backup is changed. The result is a new data directory, which appears as a whole or not at all.
use crate::backups::from_archive::fetch;
use crate::backups::from_copies::{fill, source};
use crate::backups::moment::{Before, when};
use crate::backups::vault::Key;
use crate::base::err::*;
use crate::base::sys::{self, DirBuilderExt};
use crate::storage::log::Stamp;
use crate::storage::store::RESTORING as STAGE;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

pub(super) const HELP: &str = "kalkidb restore: makes a new data directory out of a backup, with the newest data or as it was just before a moment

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
pub(super) struct Ask {
    pub(super) from: From,
    /// Where the sets of the cluster are now, as set/host,host.
    pub(super) hosts: Vec<String>,
    /// None: everything there is.
    pub(super) before: Option<Before>,
    pub(super) to: PathBuf,
}
pub(super) enum From {
    Copies { backup: PathBuf, changes: PathBuf },
    Archive { at: String, line: Option<String>, key: Option<Key> },
}
/// What came out of it.
pub(super) struct Done {
    /// Entries of the oplog that were made again.
    pub(super) entries: u64,
    pub(super) last: Stamp,
    /// The first change that was left out. None: there were no more.
    pub(super) left: Option<String>,
    pub(super) set: Option<String>,
    /// What it is in a sharded cluster: shard or config.
    pub(super) part: Option<&'static str>,
    /// What else there is to know.
    pub(super) notes: Vec<String>,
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
pub(super) fn parse(mut args: impl Iterator<Item = String>) -> Result<Option<Ask>, String> {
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
            crate::network::peer::set_address(&h).map_err(|e| format!("restore: --hosts {}", e.msg))?;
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

pub(super) fn run(ask: &Ask) -> Res<Done> {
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
pub(super) fn at<T>(p: &Path, e: io::Error) -> Res<T> {
    err(INTERNAL_ERROR, format!("{}: {e}", p.display()))
}
/// Moves what has been made to its place.
pub(super) fn settle(stage: &Path, to: &Path) -> Res<()> {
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
pub(super) fn text(p: &Path) -> Res<&str> {
    p.to_str().ok_or_else(|| Err { code: INTERNAL_ERROR, msg: "the name of the directory must be valid UTF-8".into(), extra: vec![] })
}

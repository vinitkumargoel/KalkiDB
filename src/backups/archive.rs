//! `--backupTo`: the server keeps a copy of its data in another place, up to date within seconds, and any moment of the last days
//! can be brought back from it (restore.rs).
//!
//! What is there (vault.rs says how each object is written):
//!   archive                    what this place is, readable without the key
//!   key                        shows whether a key is the right one
//!   files/<ab>/<name>          data files, named by what is in them, so one that has not changed since the last backup is there once
//!   lines/<line>/about         one history of a database. A server goes on with the line that holds its own past, or begins another
//!   lines/<line>/writer        which member writes to it, and up to when everything is there
//!   lines/<line>/full/<when>-<optime>.<term>     a full backup: the names of its files
//!   lines/<line>/changes/<day>/<from>-<to>       all records of the log between two optimes, in whole groups
//!
//! Only what a majority has and what is on this disk goes there, so nothing in it is ever undone. That also makes it all the same
//! which member writes, and does no harm when two do for a while: they write the same.
//! A full backup counts only once the changes have passed its end, for the same reason.
use crate::backups::vault::{self, Key, Vault};
use crate::base::clock::now_ms;
use crate::base::cluster_part;
use crate::base::err::*;
use crate::base::lock::Mutex;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::commands::saving::Saving;
use crate::replication::member::{get_stamp, order, put_stamp};
use crate::replication::records::{self, Place};
use crate::storage::log::{NOTE, Rec, Stamp};
use crate::storage::oplog;
use crate::types::bson::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::time::{Duration, Instant};

mod tool;
#[cfg(not(feature = "embed"))]
pub use tool::command;

/// Bytes of records in one object, about.
const PART: usize = 8 << 20;
/// Tests can't wait so long.
const QUICK: bool = cfg!(feature = "tiny-segments");
/// How often the writer says that it is there, and how long another member waits without a word from it before it takes over.
const SIGN: Duration = Duration::from_secs(if QUICK { 1 } else { 20 });
const SILENT: Duration = Duration::from_secs(if QUICK { 4 } else { 90 });
/// A file that no backup names is deleted once it is so old: a backup in the making may be about to name it.
const LOOSE: i64 = 24 * 3600 * 1000;
/// A problem that goes on is told again so often.
const AGAIN: Duration = Duration::from_secs(600);
/// Where a full backup is made ready, in the data directory. The files are linked, so it takes little room.
const STAGE: &str = "backup.sending";
/// Which archive this data directory has been saved to.
const KNOWN: &str = "saved-to";
const DAY: i64 = 86_400_000;
/// The newest form of an archive that this program knows.
const FORMAT: i64 = 1;

/// What the options say.
pub struct Plan {
    pub to: String,
    pub key: Option<Key>,
    /// Seconds between two looks for changes.
    pub every: u64,
    /// Hours between two full backups.
    pub full: f64,
    /// Any moment of so many days can be brought back.
    pub keep: f64,
}

// ---- what is in the archive ----

/// Reads a number as names have it: the optime and the term.
fn read_place(s: &str) -> Option<Stamp> {
    let (ts, term) = s.split_once('.')?;
    Some(Stamp { ts: u64::from_str_radix(ts, 16).ok().filter(|_| ts.len() == 16)?, term: term.parse().ok()?, wall: 0, flags: 0 })
}
fn show_place(s: &Stamp) -> String {
    format!("{:016x}.{}", s.ts, s.term)
}
/// A full backup, as its name tells it.
#[derive(Clone)]
pub struct Full {
    pub name: String,
    /// When it was begun.
    pub wall: i64,
    /// It holds nothing newer than this. 0 without a log of changes.
    pub end: Stamp,
}
impl Full {
    fn name(line: &str, wall: i64, end: &Stamp) -> String {
        format!("lines/{line}/full/{wall:013}-{}", show_place(end))
    }
    fn read(name: String) -> Option<Full> {
        let (wall, end) = name.rsplit('/').next()?.split_once('-')?;
        Some(Full { wall: wall.parse().ok()?, end: read_place(end)?, name })
    }
}
/// An object with changes: those after `from`, up to and with `to`.
#[derive(Clone)]
pub struct Part {
    pub name: String,
    pub bytes: u64,
    pub from: Stamp,
    pub to: Stamp,
}
impl Part {
    fn name(line: &str, from: &Stamp, to: &Stamp) -> String {
        let day = crate::types::date_format::iso((to.ts >> 32) as i64 * 1000, "").unwrap_or_default();
        format!("lines/{line}/changes/{}/{}-{}", &day[..10], show_place(from), show_place(to))
    }
    fn read(name: String, bytes: u64) -> Option<Part> {
        let (from, to) = name.rsplit('/').next()?.split_once('-')?;
        Some(Part { from: read_place(from)?, to: read_place(to)?, name, bytes })
    }
}
/// One history of a database.
pub struct Line {
    pub id: String,
    /// The replica set it is of. Empty: of a server without one.
    pub set: Vec<u8>,
    pub name: String,
    pub began: i64,
    /// What it is in a sharded cluster: "shard" or "config". Empty: it is not in one.
    pub part: String,
}
/// A file of a full backup.
pub struct Piece {
    pub file: String,
    pub name: String,
    pub bytes: u64,
    /// What the file looked like when it was read: if it still does, it need not be read again.
    pub look: u64,
}
fn object_of(piece: &str) -> String {
    format!("files/{}/{piece}", &piece[..2])
}
fn wrong(m: impl Into<String>) -> io::Error {
    io::Error::other(m.into())
}

/// An archive that is there.
pub struct Archive {
    pub vault: Vault,
    pub id: String,
}
impl Archive {
    /// Opens an archive. None: the place is empty.
    pub fn open(at: &str, key: Option<Key>) -> io::Result<Option<Archive>> {
        let vault = Vault { place: vault::open(at)?, key };
        let mut b = vec![];
        match vault.place.get("archive") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if vault.place.groups("")?.iter().any(|g| g != "lost+found") {
                    return Err(wrong(format!("{at} holds other files and no backup. Give a place of its own")));
                }
                return Ok(None);
            }
            r => r?.read_to_end(&mut b)?,
        };
        let d = crate::storage::store::sealed(&b).ok_or_else(|| wrong(format!("the file \"archive\" in {at} is damaged")))?;
        if opt_int(d, "format", 0) > FORMAT {
            return Err(wrong(format!("the backup in {at} was made by a newer version of KalkiDB")));
        }
        match (opt_bool(d, "encrypted", false), vault.key.is_some()) {
            (true, false) => return Err(wrong(format!("the backup in {at} is encrypted: --backupKey names the file with its secret"))),
            (false, true) => return Err(wrong(format!("the backup in {at} is not encrypted. To encrypt, begin in another place"))),
            (true, true) => {
                _ = vault.get_doc("key").map_err(|e| if e.kind() == io::ErrorKind::InvalidData { wrong(format!("the secret in --backupKey is not the one that the backup in {at} was made with")) } else { e })?
            }
            _ => {}
        }
        Ok(Some(Archive { id: opt_str(d, "id").unwrap_or("").into(), vault }))
    }
    fn begin(at: &str, key: Option<Key>) -> io::Result<Archive> {
        let vault = Vault { place: vault::open(at)?, key };
        let id = crate::base::hash::hex(&crate::types::bson::new_oid());
        let about = "This is a backup of a KalkiDB database. Do not change or rename anything in here.\nTo see what it holds:  kalkidb backup list --from <this place>\nTo bring it back:      kalkidb restore --from <this place> --dbpath <new directory>\nIf it is encrypted, both need --backupKey <file with the secret>.\n";
        vault.place.put("README.txt", &mut about.as_bytes())?;
        if vault.key.is_some() {
            vault.put_doc("key", &doc(|o| o.str("id", &id)))?;
        }
        let d = doc(|o| {
            o.i64("format", FORMAT);
            o.str("id", &id);
            o.bool("encrypted", vault.key.is_some());
            o.date("made", now_ms());
        });
        vault.place.put("archive", &mut &[&hash_bytes(7, &d).to_le_bytes(), &d[..]].concat()[..])?;
        Ok(Archive { vault, id })
    }
    /// Its lines, the one that began first in front.
    pub fn lines(&self) -> io::Result<Vec<Line>> {
        let mut v = vec![];
        for id in self.vault.place.groups("lines/")? {
            let d = match self.vault.get_doc(&format!("lines/{id}/about")) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                r => r?,
            };
            v.push(Line {
                set: get(&d, b"set").and_then(|e| e.v.get(5..)).unwrap_or(&[]).to_vec(),
                name: opt_str(&d, "name").unwrap_or("").into(),
                part: opt_str(&d, "part").unwrap_or("").into(),
                began: get(&d, b"began").map(|e| rd64(e.v) as i64).unwrap_or(0),
                id,
            });
        }
        v.sort_by(|a, b| (a.began, &a.id).cmp(&(b.began, &b.id)));
        Ok(v)
    }
    /// The full backups of a line, oldest first.
    pub fn fulls(&self, line: &str) -> io::Result<Vec<Full>> {
        Ok(self.vault.place.list(&format!("lines/{line}/full/"))?.into_iter().filter_map(|i| Full::read(i.name)).collect())
    }
    /// The changes of a line, in order.
    pub fn parts(&self, line: &str) -> io::Result<Vec<Part>> {
        let mut v: Vec<Part> = self.vault.place.list(&format!("lines/{line}/changes/"))?.into_iter().filter_map(|i| Part::read(i.name, i.bytes)).collect();
        v.sort_by_key(|p| (p.from.ts, p.to.ts));
        Ok(v)
    }
    pub fn pieces(&self, full: &str) -> io::Result<Vec<Piece>> {
        let d = self.vault.get_doc(full)?;
        let list = get(&d, b"files");
        Ok(list
            .iter()
            .flat_map(|l| l.items())
            .map(|x| Piece { file: opt_str(x.v, "file").unwrap_or("").into(), name: opt_str(x.v, "name").unwrap_or("").into(), bytes: opt_int(x.v, "bytes", 0) as u64, look: opt_int(x.v, "look", 0) as u64 })
            .collect())
    }
    /// The bytes of many objects, one after the other. Some are fetched at once, as each may have a long way.
    pub fn ahead(self: &Arc<Archive>, names: Vec<String>) -> Ahead {
        Ahead { archive: self.clone(), names: names.into_iter(), on: VecDeque::new() }
    }
    /// Fetches a file of a full backup, and sees that it is what was saved.
    pub fn bring(&self, p: &Piece, to: &Path) -> io::Result<()> {
        // names come from a file that someone may have made up
        if !part_of_it(Path::new(&p.file)) || p.file.contains('/') || p.name.len() < 3 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is no file of a database", p.file)));
        }
        let to = to.join(&p.file);
        self.vault.fetch(&object_of(&p.name), &to)?;
        if self.vault.name_of(&mut File::open(&to)?)? != p.name {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is not what was saved as {}", p.name, p.file)));
        }
        Ok(())
    }
    /// By the clock of the server, up to when everything is here, even if nothing has changed for a while.
    pub fn told(&self, line: &str) -> i64 {
        self.vault.get_doc(&format!("lines/{line}/writer")).ok().and_then(|d| get(&d, b"upto").map(|e| rd64(e.v) as i64)).unwrap_or(0)
    }
}
pub struct Ahead {
    archive: Arc<Archive>,
    names: std::vec::IntoIter<String>,
    on: VecDeque<std::thread::JoinHandle<io::Result<Vec<u8>>>>,
}
impl Iterator for Ahead {
    type Item = io::Result<Vec<u8>>;
    fn next(&mut self) -> Option<io::Result<Vec<u8>>> {
        /// Objects that are fetched at once: 8 MB each, about.
        const HANDS: usize = 8;
        while self.on.len() < HANDS
            && let Some(n) = self.names.next()
        {
            let a = self.archive.clone();
            self.on.push_back(std::thread::spawn(move || {
                let mut b = vec![];
                a.vault.get(&n)?.read_to_end(&mut b)?;
                Ok(b)
            }));
        }
        self.on.pop_front().map(|t| t.join().unwrap_or_else(|_| Err(wrong("a thread failed"))))
    }
}
/// Of parts in order, those that lead on from `at` without a gap, and where they end.
pub fn chain(parts: &[Part], mut at: Stamp) -> (Vec<&Part>, Stamp) {
    let mut v = vec![];
    for p in parts {
        if p.to.ts <= at.ts {
            continue;
        }
        if p.from.ts > at.ts {
            break;
        }
        v.push(p);
        at = p.to;
    }
    (v, at)
}

// ---- the server that writes it ----

/// What is told about it.
#[derive(Clone, Default)]
pub struct Status {
    /// What goes wrong now.
    pub error: Option<String>,
    /// The same for full backups. The changes may get there all the same.
    pub no_full: Option<String>,
    /// Nothing is wrong, but nothing is saved either.
    pub waits: Option<String>,
    /// When the last full backup was begun, of those that are complete.
    pub full: i64,
    /// Since when a full one is being made. 0: none is.
    pub making: i64,
    /// Up to when everything is saved, by this server's clock.
    pub upto: i64,
    /// Bytes written since the start, and what they were before they were made smaller.
    pub sent: u64,
    pub fulls: u64,
}
/// Where the writer is.
struct At {
    archive: Arc<Archive>,
    line: String,
    /// The last record that is saved.
    done: Stamp,
    /// Where the log goes on behind it.
    next: (u64, u64),
}
pub struct Keeper {
    plan: Plan,
    status: Mutex<Status>,
    at: Mutex<Option<(Arc<Archive>, String, Stamp)>>,
    /// A full backup is to be made now.
    ask: AtomicBool,
    last_full: AtomicI64,
    over: AtomicBool,
}
impl Saving for Keeper {
    fn shown(&self) -> Vec<u8> {
        let s = self.status.lock().unwrap().clone();
        doc(|o| {
            o.str("to", &self.plan.to);
            o.str(
                "state",
                if s.error.is_some() || s.no_full.is_some() {
                    "failing"
                } else if s.waits.is_some() {
                    "waiting"
                } else {
                    "ok"
                },
            );
            if let Some(m) = s.error.or(s.no_full).or(s.waits) {
                o.str("message", &m);
            }
            if s.upto > 0 {
                o.date("savedUpTo", s.upto);
                o.i64("secondsBehind", ((now_ms() - s.upto) / 1000).max(0));
            }
            if s.full > 0 {
                o.date("lastFullBackup", s.full);
            }
            if s.making > 0 {
                o.date("fullBackupSince", s.making);
            }
            o.bool("encrypted", self.plan.key.is_some());
            o.i64("fullBackups", s.fulls as i64);
            o.i64("bytesSaved", s.sent as i64);
        })
    }
    fn make_now(&self) {
        self.ask.store(true, Release);
    }
}
/// The threads that save, for as long as the server runs.
pub struct Running {
    keeper: Arc<Keeper>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

/// Starts saving. The place is looked at once before, so that a wrong option is noticed at the start.
pub fn start(srv: &Arc<Server>, plan: Plan) -> io::Result<Running> {
    let first = match Archive::open(&plan.to, plan.key.clone()) {
        Ok(_) => None,
        // the database is needed even while the place is not there
        Err(e) => Some(e.to_string()),
    };
    if crate::base::sys::same_disk(Path::new(&plan.to), &srv.db.dir) {
        say('W', "BACKUP", &format!("{} is on the same disk as the data: if that disk is lost, so is the backup", plan.to));
    }
    if srv.repl.is_none() {
        say('W', "BACKUP", "without --replSet only full backups are made, and what changes between two of them is not saved. A set of one member is enough: docs/backups.md");
    }
    let k = Arc::new(Keeper { plan, status: Mutex::default(), at: Mutex::default(), ask: AtomicBool::new(false), last_full: AtomicI64::new(0), over: AtomicBool::new(false) });
    let _ = srv.saving.set(k.clone());
    if let Some(e) = first {
        k.status.lock().unwrap().error = Some(e.clone());
        k.failed(&e, &mut None);
    }
    let mut threads = vec![];
    for (name, run) in [("backup", Keeper::follow as fn(&Keeper, &Server)), ("full backup", Keeper::fulls)] {
        let (k, srv) = (k.clone(), srv.clone());
        threads.push(std::thread::Builder::new().name(name.into()).stack_size(2 << 20).spawn(move || {
            // whoever serves a client goes first
            crate::base::sys::patient(10);
            run(&k, &srv)
        })?);
    }
    Ok(Running { keeper: k, threads })
}
impl Running {
    /// For a server that stops: saves what it wrote last, if that does not take too long.
    pub fn finish(self) {
        let threads = self.threads;
        self.keeper.over.store(true, Release);
        let end = Instant::now() + Duration::from_secs(8);
        while threads.iter().any(|t| !t.is_finished()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        if threads.iter().any(|t| !t.is_finished()) {
            say('W', "BACKUP", "the backup did not get done before the server stopped. It goes on at the next start");
        }
    }
}

impl Keeper {
    fn failed(&self, e: &str, told: &mut Option<(String, Instant)>) {
        if told.as_ref().is_none_or(|t| t.0 != e || t.1.elapsed() > AGAIN) {
            say('W', "BACKUP", &format!("the backup in {} does not get what is new: {e}", self.plan.to));
            *told = Some((e.into(), Instant::now()));
        }
    }
    /// Sleeps, but not when the server stops.
    fn nap(&self, most: Duration) {
        let end = Instant::now() + most;
        while !self.over.load(Acquire) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50).min(most));
        }
    }
    /// Saves the changes for as long as the server runs.
    fn follow(&self, srv: &Server) {
        let (mut at, mut told, mut wait) = (None, None, Duration::ZERO);
        let mut writer = Writer::default();
        loop {
            let last = self.over.load(Acquire); // one more round, for what came last
            match self.round(srv, &mut at, &mut writer) {
                Ok(waits) => {
                    if told.take().is_some() {
                        say('I', "BACKUP", &format!("the backup in {} goes on", self.plan.to));
                    }
                    let mut s = self.status.lock().unwrap();
                    (s.error, s.waits, wait) = (None, waits, Duration::ZERO);
                }
                Err(e) => {
                    // the place may be another one when it is back
                    at = None;
                    *self.at.lock().unwrap() = None;
                    self.status.lock().unwrap().error = Some(e.msg.clone());
                    self.failed(&e.msg, &mut told);
                    wait = (wait * 2).clamp(Duration::from_secs(1), Duration::from_secs(60));
                }
            }
            if last {
                return;
            }
            self.nap(wait.max(Duration::from_secs(self.plan.every)));
        }
    }
    /// Opens the archive, or begins one.
    fn archive(&self, srv: &Server) -> io::Result<Arc<Archive>> {
        let known = srv.db.dir.join(KNOWN);
        let was = std::fs::read_to_string(&known).unwrap_or_default();
        let (id, to) = was.split_once('\n').unwrap_or(("", ""));
        let a = match Archive::open(&self.plan.to, self.plan.key.clone())? {
            Some(a) => a,
            None if to == self.plan.to => {
                return Err(wrong(format!(
                    "{} is empty, but this server has saved to it before. See whether its disk is mounted. If the backup is to begin anew there, delete the file {}",
                    self.plan.to,
                    known.display()
                )));
            }
            None => Archive::begin(&self.plan.to, self.plan.key.clone())?,
        };
        if (id, to) != (&a.id, &self.plan.to) {
            note(&known, format!("{}\n{}", a.id, self.plan.to).as_bytes())?;
        }
        Ok(Arc::new(a))
    }
    /// Saves what is new. Returns why there is nothing to do, if it is not that all is done.
    fn round(&self, srv: &Server, at: &mut Option<At>, writer: &mut Writer) -> Res<Option<String>> {
        let log = &srv.db.log;
        let set = match &srv.repl {
            None => None,
            Some(r) => {
                let st = r.lock();
                let Some(c) = &st.kept.config else { return Ok(Some("the replica set has not been started: run rs.initiate()".into())) };
                if !st.role.whole() {
                    return Ok(Some(format!("this member is in state {}", st.role.name())));
                }
                Some((c.id.map_or(vec![], |i| i.to_vec()), c.name.clone(), st.role == crate::replication::role::Role::Primary))
            }
        };
        let archive = match at {
            Some(a) => a.archive.clone(),
            None => self.archive(srv)?,
        };
        let now = now_ms();
        // (whether this member saves or another one: the secondaries can't)
        if cluster_part::part() != cluster_part::Part::None && log.can_write() && now - log.last().wall >= self.plan.every as i64 * 1000 {
            // The sets of a cluster are restored to one and the same moment. Of one where nothing changes only a record tells
            // that there is nothing more before it. (Should this one be deposed just now, the next primary does it.)
            let _ = log.put(NOTE, 0, 0, &oplog::notice("noop write so that the backup knows the time"));
            log.ask_sync(log.written());
        }
        // what is not on this disk yet may be gone after a power cut, and what no majority has after a failover
        let newest = log.last().ts;
        let limit = if set.is_some() { log.durable().ts.min(srv.db.committed.load(Acquire)) } else { 0 };
        if at.is_none() {
            let (id, name, primary) = set.clone().unwrap_or_default();
            let Some(line) = self.line(srv, &archive, &id, &name, limit, primary)? else { return Ok(Some("this member lacks what another one has saved already".into())) };
            self.last_full.store(archive.fulls(&line.line)?.last().map_or(0, |f| f.wall), Release);
            self.status.lock().unwrap().full = self.last_full.load(Acquire);
            *at = Some(line);
        }
        let at = at.as_mut().unwrap();
        let several = srv.repl.as_ref().is_some_and(|r| r.several());
        if several && !writer.mine(srv, at, set.as_ref().is_some_and(|s| s.2))? {
            *self.at.lock().unwrap() = None;
            let other = writer.host.clone();
            // where it goes on from is looked for again when it is this one's turn
            let r = at.archive.told(&at.line);
            self.status.lock().unwrap().upto = r;
            at.next = (0, 0);
            return Ok(Some(format!("{other} saves the changes of this replica set")));
        }
        if at.next == (0, 0) && set.is_some() {
            // others have written meanwhile
            let parts = archive.parts(&at.line)?;
            let end = parts.iter().map(|p| p.to).max_by_key(order).unwrap_or(at.done);
            if order(&end) > order(&at.done) {
                at.done = end;
            }
            match records::place(log, &at.done) {
                Place::Here(p) => at.next = p,
                _ if at.done.ts > limit => return Ok(Some("this member lacks what another one has saved already".into())),
                _ => self.skip(srv, at, limit)?,
            }
        }
        if set.is_some() {
            while at.done.ts < limit {
                let Some((d, to, next)) = self.collect(srv, at, limit)? else { break };
                archive.vault.put(&Part::name(&at.line, &at.done, &to), &mut &d[..])?;
                self.status.lock().unwrap().sent += d.len() as u64;
                (at.done, at.next) = (to, next);
                *self.at.lock().unwrap() = Some((archive.clone(), at.line.clone(), at.done));
            }
        }
        *self.at.lock().unwrap() = Some((archive.clone(), at.line.clone(), at.done));
        let full = self.last_full.load(Acquire);
        let upto = match () {
            // without a log only full backups save anything, and without a full backup changes are of no use
            _ if set.is_none() || full == 0 => full,
            _ if at.done.ts >= newest => now,
            // the rest is not on the disk yet, or no majority has it
            _ => ((at.done.ts >> 32) as i64 * 1000).max(self.status.lock().unwrap().upto),
        };
        writer.sign(srv, at, upto)?;
        self.status.lock().unwrap().upto = upto;
        Ok((full == 0).then(|| "the first full backup is not done yet, and nothing can be restored without one".into()))
    }
    /// The records after what is saved, and where they end.
    #[allow(clippy::type_complexity)]
    fn collect(&self, srv: &Server, at: &mut At, limit: u64) -> Res<Option<(Vec<u8>, Stamp, (u64, u64))>> {
        let log = &srv.db.log;
        let still = log.reading.read().unwrap();
        let (mut out, mut whole, mut bad) = (vec![], None, None);
        let mut next = at.next;
        let there = log.walk(&mut next, &mut |off, r| {
            let Some(s) = r.stamp() else { return true }; // copies the cleaner has made
            // (the parts of a group may be older than the end of it, which is what counts)
            if s.ts > limit || whole.as_ref().is_some_and(|w: &(usize, Stamp, (u64, u64))| w.0 == out.len()) && out.len() >= PART {
                return false;
            }
            if !log.intact(off) {
                bad = Some(off);
                return false;
            }
            records::put_rec(&mut out, r);
            if !r.part {
                whole = Some((out.len(), s, (log.info(off).seq.load(Acquire), off % crate::storage::log::SEG + r.size)));
            }
            true
        });
        drop(still);
        if let Some((n, to, next)) = whole {
            out.truncate(n);
            return Ok(Some((out, to, next)));
        }
        if let Some(off) = bad {
            return err(DAMAGED, srv.db.told(off));
        }
        if !there {
            // cleaned away since the last round
            self.skip(srv, at, limit)?;
        }
        Ok(None)
    }
    /// The log no longer has what comes after the last change saved. It goes on from now, behind a gap that only a new full
    /// backup closes.
    fn skip(&self, srv: &Server, at: &mut At, limit: u64) -> Res<()> {
        let was = at.done;
        (at.done, at.next) = end_of(srv, limit);
        say(
            'W',
            "BACKUP",
            &format!(
                "the log of changes no longer goes back to {}, where the backup in {} ended. No moment between then and the next full backup can be restored. A larger --oplogSize gives more time",
                when(&was),
                self.plan.to
            ),
        );
        self.ask.store(true, Release);
        Ok(())
    }
    /// Is the last record that is saved the one that the log has with this optime? An older state of the data that comes back
    /// and is written to within the same second takes the same optimes again. The time in the record is more exact.
    fn same(&self, srv: &Server, a: &Archive, last: Option<&Part>) -> Res<bool> {
        let Some(p) = last else { return Ok(true) };
        let mut b = vec![];
        match a.vault.get(&p.name).and_then(|mut r| r.read_to_end(&mut b)) {
            // a damaged one says nothing, and is told of by verify
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(true),
            r => _ = r?,
        }
        let recs = records::get_recs(&b)?;
        Ok(recs.last().and_then(|r| r.stamp()).is_none_or(|s| crate::backups::restore::same(&srv.db.log, &s)))
    }
    /// Finds the line that holds this server's past, or begins a new one. None: the server lacks something that others have saved.
    fn line(&self, srv: &Server, a: &Arc<Archive>, set: &[u8], name: &str, limit: u64, primary: bool) -> Res<Option<At>> {
        // a server without a set has nothing but its directory to know itself by
        let mut own = set.to_vec();
        if own.is_empty() {
            let file = srv.db.dir.join("archive-id");
            own = match std::fs::read(&file) {
                Ok(b) if b.len() == 12 => b,
                _ => {
                    let id = crate::types::bson::new_oid();
                    note(&file, &id)?;
                    id.to_vec()
                }
            };
        }
        let lines = a.lines()?;
        let mine: Vec<&Line> = lines.iter().filter(|l| l.set == own).collect();
        if let Some(l) = mine.last() {
            if set.is_empty() {
                return Ok(Some(At { archive: a.clone(), line: l.id.clone(), done: STAMP0, next: (0, 0) }));
            }
            let last = a.parts(&l.id)?.pop();
            let end = last.as_ref().map(|p| p.to).or(a.fulls(&l.id)?.last().map(|f| f.end));
            let at = |done, next| Ok(Some(At { archive: a.clone(), line: l.id.clone(), done, next }));
            match end {
                None => {
                    let (done, next) = end_of(srv, limit);
                    return at(done, next);
                }
                Some(e) => match records::place(&srv.db.log, &e) {
                    Place::Here(p) if self.same(srv, a, last.as_ref())? => return at(e, p),
                    Place::Gone => {
                        let mut v = At { archive: a.clone(), line: l.id.clone(), done: e, next: (0, 0) };
                        self.skip(srv, &mut v, limit)?;
                        return Ok(Some(v));
                    }
                    // a secondary may only be late
                    Place::Differs if e.ts > srv.db.log.last().ts && srv.repl.as_ref().is_some_and(|r| r.several()) && !primary => return Ok(None),
                    _ => say(
                        'W',
                        "BACKUP",
                        &format!("this database does not have all that the backup in {} holds of it: an older state must have come back. The backup keeps that, and begins a new line for what comes now", self.plan.to),
                    ),
                },
            }
        }
        let id = format!("{}-{}", crate::base::hash::hex(&own), mine.len() + 1);
        let d = doc(|o| {
            o.bin("set", 0, &own);
            o.str("name", name);
            o.str("host", &srv.host());
            o.date("began", now_ms());
            match cluster_part::part() {
                cluster_part::Part::Config => o.str("part", "config"),
                cluster_part::Part::Shard => o.str("part", "shard"),
                _ => {}
            }
        });
        a.vault.put_doc(&format!("lines/{id}/about"), &d)?;
        let (done, next) = if set.is_empty() { (STAMP0, (0, 0)) } else { end_of(srv, limit) };
        say('I', "BACKUP", &format!("begins to save this database in {}", self.plan.to));
        Ok(Some(At { archive: a.clone(), line: id, done, next }))
    }

    /// Makes full backups when their time has come.
    fn fulls(&self, srv: &Server) {
        let (mut told, mut wait) = (None, Duration::from_secs(1));
        while !self.over.load(Acquire) {
            let at = self.at.lock().unwrap().clone();
            let age = now_ms() - self.last_full.load(Acquire);
            // (one from the future is from a clock that was wrong)
            let due = self.ask.load(Acquire) || age < 0 || age as f64 >= self.plan.full * 3_600_000.0;
            let Some((archive, line, _)) = at.filter(|_| due) else {
                self.nap(Duration::from_millis(500));
                continue;
            };
            let asked = self.ask.swap(false, AcqRel);
            self.status.lock().unwrap().making = now_ms();
            let r = self.full(srv, &archive, &line);
            let _ = std::fs::remove_dir_all(srv.db.dir.join(STAGE));
            self.status.lock().unwrap().making = 0;
            match r {
                Ok(true) => (told, wait) = (None, Duration::from_secs(1)),
                Ok(false) => {}
                Err(e) => {
                    if asked {
                        self.ask.store(true, Release);
                    }
                    if self.over.load(Acquire) {
                        return;
                    }
                    let m = format!("no full backup could be made: {}", e.msg);
                    self.status.lock().unwrap().no_full = Some(m.clone());
                    self.failed(&m, &mut told);
                    self.nap(wait);
                    wait = (wait * 2).min(Duration::from_secs(300));
                }
            }
        }
    }
    /// False: the server stops, or another member has taken over.
    fn full(&self, srv: &Server, a: &Archive, line: &str) -> Res<bool> {
        let (stage, wall, start) = (srv.db.dir.join(STAGE), now_ms(), Instant::now());
        for d in [&stage, &srv.db.dir.join(format!("{STAGE}.partial"))] {
            // left over from a server that was killed
            match std::fs::remove_dir_all(d) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        let begin = srv.db.log.last();
        srv.db.backup(&stage)?;
        // the backup ends somewhere before this
        let end = srv.db.log.last();
        let before = a.fulls(line)?.last().map(|f| a.pieces(&f.name)).transpose()?.unwrap_or_default();
        let before: HashMap<(String, u64), Piece> = before.into_iter().map(|p| ((p.file.clone(), p.look), p)).collect();
        let there: HashSet<String> = a.vault.place.list("files/")?.into_iter().map(|i| i.name).collect();
        let mut files: Vec<PathBuf> = std::fs::read_dir(&stage)?.flatten().map(|f| f.path()).filter(|p| part_of_it(p)).collect();
        files.sort();
        let (mut pieces, mut bytes, mut sent) = (vec![], 0, 0);
        for f in files {
            if self.over.load(Acquire) {
                return Ok(false);
            }
            let file = f.file_name().unwrap().to_string_lossy().into_owned();
            let (look, size) = look(&f)?;
            let name = match before.get(&(file.clone(), look)) {
                Some(p) if there.contains(&object_of(&p.name)) => p.name.clone(),
                _ => {
                    let name = a.vault.name_of(&mut File::open(&f)?)?;
                    if !there.contains(&object_of(&name)) {
                        a.vault.put(&object_of(&name), &mut Watched { file: File::open(&f)?, over: &self.over })?;
                        sent += size;
                        self.status.lock().unwrap().sent += size;
                    }
                    name
                }
            };
            bytes += size;
            pieces.push(Piece { file, name, bytes: size, look });
            // the space is free as soon as the server is done with it too
            std::fs::remove_file(&f)?;
        }
        if srv.repl.is_some() {
            // it holds what was newest here, which a failover may undo until a majority has it
            loop {
                let at = self.at.lock().unwrap().clone();
                match at {
                    Some((_, l, done)) if l == line && done.ts >= end.ts => break,
                    Some((_, l, _)) if l != line => return Ok(false),
                    _ if self.over.load(Acquire) => return Ok(false),
                    _ => self.nap(Duration::from_millis(200)),
                }
            }
            if end.ts > 0 && matches!(records::place(&srv.db.log, &end), Place::Differs) {
                self.ask.store(true, Release);
                return Ok(false);
            }
        }
        let d = doc(|o| {
            put_stamp(o, "begin", &begin);
            put_stamp(o, "end", &end);
            o.date("made", wall);
            o.str("host", &srv.host());
            o.str("version", env!("CARGO_PKG_VERSION"));
            o.i64("bytes", bytes as i64);
            let l = o.begin_el(ARRAY, b"files");
            for (i, p) in pieces.iter().enumerate() {
                let x = o.begin_el(DOC, i.to_string().as_bytes());
                o.str("file", &p.file);
                o.str("name", &p.name);
                o.i64("bytes", p.bytes as i64);
                o.i64("look", p.look as i64);
                o.end(x);
            }
            o.end(l);
        });
        a.vault.put_doc(&Full::name(line, wall, &end), &d)?;
        self.last_full.store(wall, Release);
        {
            let mut s = self.status.lock().unwrap();
            (s.full, s.fulls, s.no_full) = (wall, s.fulls + 1, None);
        }
        say('I', "BACKUP", &format!("full backup made in {}: {} MB, of which {} MB were new, in {:.1} s", self.plan.to, bytes >> 20, sent >> 20, start.elapsed().as_secs_f64()));
        if let Err(e) = self.trim(a, line) {
            say('W', "BACKUP", &format!("what is too old in {} could not all be deleted: {}", self.plan.to, e.msg));
        }
        Ok(true)
    }
    /// Deletes what is not needed to bring back any moment of the last days. Other lines are left alone: they are what is left of
    /// something that went wrong, and someone may want it.
    fn trim(&self, a: &Archive, line: &str) -> Res<()> {
        let old = now_ms() - (self.plan.keep * DAY as f64) as i64;
        let fulls = a.fulls(line)?;
        let Some(first) = fulls.iter().rposition(|f| f.wall <= old) else { return Ok(()) };
        // After a leap of the clock all others seem old. It is no leap if the next one is as old as it should be.
        if let [.., a, b] = &fulls[..]
            && first + 1 == fulls.len()
            && b.wall - a.wall > (self.plan.full * 7_200_000.0) as i64 + DAY
        {
            say('W', "BACKUP", "nothing old is deleted this time: the last full backup is older than it should be, or the clock is wrong");
            return Ok(());
        }
        for f in &fulls[..first] {
            a.vault.place.delete(&f.name)?;
        }
        // changes in the oldest one that stays may begin before its end
        let begin = get_stamp(&a.vault.get_doc(&fulls[first].name)?, "begin");
        for p in a.parts(line)?.iter().filter(|p| p.to.ts < begin.ts) {
            a.vault.place.delete(&p.name)?;
        }
        let mut used = HashSet::new();
        for l in a.vault.place.groups("lines/")? {
            for f in a.fulls(&l)? {
                used.extend(a.pieces(&f.name)?.into_iter().map(|p| object_of(&p.name)));
            }
        }
        for i in a.vault.place.list("files/")? {
            if !used.contains(&i.name) && now_ms() - i.at > LOOSE {
                a.vault.place.delete(&i.name)?;
            }
        }
        Ok(())
    }
}
/// A file that is no longer read when the server stops: it may take minutes.
struct Watched<'a> {
    file: File,
    over: &'a AtomicBool,
}
impl Read for Watched<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.over.load(Relaxed) { Err(wrong("the server stops")) } else { self.file.read(b) }
    }
}
/// Writes a small file of our own beside the data.
fn note(file: &Path, b: &[u8]) -> io::Result<()> {
    let mut f = File::create(file)?;
    io::Write::write_all(&mut f, b)?;
    f.sync_all()
}
const STAMP0: Stamp = Stamp { ts: 0, wall: 0, term: 0, flags: 0 };
fn when(s: &Stamp) -> String {
    crate::types::date_format::iso((s.ts >> 32) as i64 * 1000, "Z").unwrap_or_default()
}
/// The files of a data directory that make up the database. Saved indexes can be built again.
fn part_of_it(p: &Path) -> bool {
    p.extension().is_some_and(|x| x == "seg") || p.file_name().is_some_and(|n| matches!(n.to_str(), Some("list" | "catalog" | "replset")))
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
/// The last whole group of records that is not newer than `limit`, and where the log goes on behind it.
fn end_of(srv: &Server, limit: u64) -> (Stamp, (u64, u64)) {
    let log = &srv.db.log;
    let _still = log.reading.read().unwrap();
    let (mut at, mut end) = (log.seek(limit.saturating_sub(1)), None);
    log.walk(&mut at, &mut |off, r: &Rec| match r.stamp() {
        Some(s) if s.ts > limit => false,
        Some(s) => {
            if !r.part {
                end = Some((s, (log.info(off).seq.load(Acquire), off % crate::storage::log::SEG + r.size)));
            }
            true
        }
        None => true,
    });
    drop(_still);
    end.unwrap_or_else(|| {
        let (seq, s) = log.bottom();
        (s, log.first_of(seq))
    })
}

/// Which of several members writes. All can be started with the same option.
#[derive(Default)]
struct Writer {
    /// The other one that does, and what it last wrote, since when.
    host: String,
    seen: Vec<u8>,
    since: Option<Instant>,
    signed: Option<Instant>,
    me: bool,
}
impl Writer {
    fn mine(&mut self, srv: &Server, at: &At, primary: bool) -> Res<bool> {
        if self.signed.is_some_and(|t| t.elapsed() < SIGN) {
            return Ok(self.me);
        }
        let name = format!("lines/{}/writer", at.line);
        let d = match at.archive.vault.get_doc(&name) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            r => r?,
        };
        let host = opt_str(&d, "host").unwrap_or("");
        if host == srv.host() {
            self.me = true;
            return Ok(true);
        }
        if d != self.seen || self.since.is_none() {
            (self.host, self.seen, self.since) = (host.into(), d, Some(Instant::now()));
        }
        // a secondary has more time for it, so the primary leaves it to one
        let most = if self.seen.is_empty() { Duration::ZERO } else { SILENT } + if primary { SIGN } else { Duration::ZERO };
        self.me = self.since.unwrap().elapsed() >= most;
        if self.me {
            say('I', "BACKUP", "this member saves the changes of the replica set from now on");
            self.write(srv, at, 0)?;
        }
        Ok(self.me)
    }
    fn sign(&mut self, srv: &Server, at: &At, upto: i64) -> Res<()> {
        if self.signed.is_none_or(|t| t.elapsed() >= SIGN) || crate::base::stop::stopped() {
            self.write(srv, at, upto)?;
        }
        Ok(())
    }
    fn write(&mut self, srv: &Server, at: &At, upto: i64) -> Res<()> {
        let upto = if upto == 0 { at.archive.told(&at.line) } else { upto };
        let d = doc(|o| {
            o.str("host", &srv.host());
            o.date("upto", upto);
            put_stamp(o, "end", &at.done);
        });
        at.archive.vault.put_doc(&format!("lines/{}/writer", at.line), &d)?;
        self.signed = Some(Instant::now());
        Ok(())
    }
}

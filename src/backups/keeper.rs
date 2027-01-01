//! `--backupTo`: two threads that save to an archive while the server runs, and what they have in common. One saves the changes
//! (changes.rs) and says how far it has got. The other makes full backups (full.rs), which count once the changes have passed them.
use crate::backups::archive::{Archive, spans};
use crate::backups::changes::Follower;
use crate::backups::full;
use crate::backups::moment::second_of;
use crate::backups::vault::Key;
use crate::base::clock::now_ms;
use crate::base::lock::Mutex;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::commands::saving::Saving;
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};

/// A problem that goes on is told again so often.
const AGAIN: Duration = Duration::from_secs(600);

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

/// What is told about it.
#[derive(Clone, Default)]
pub(super) struct Status {
    /// What goes wrong now.
    pub(super) error: Option<String>,
    /// The same for full backups. The changes may get there all the same.
    pub(super) no_full: Option<String>,
    /// Nothing is wrong, but nothing is saved either.
    pub(super) waits: Option<String>,
    /// When the last full backup was begun, of those that are complete.
    pub(super) full: i64,
    /// Since when a full one is being made. 0: none is.
    pub(super) making: i64,
    /// Up to when everything is saved, by this server's clock.
    pub(super) upto: i64,
    /// Up to when everything can be brought back, and since when that is known, where changes after it are missing. Only a full backup that
    /// begins later ends this.
    pub(super) gap: Option<(i64, i64)>,
    /// The same for the changes alone, without the content of files that they name.
    pub(super) changes: i64,
    /// Bytes of stored files that are still to be looked at, or sent.
    pub(super) left: u64,
    /// Bytes written since the start, and what they were before they were made smaller.
    pub(super) sent: u64,
    /// Those of `sent` that are of stored files.
    pub(super) files: u64,
    pub(super) fulls: u64,
}
/// How far the changes are saved.
#[derive(Clone)]
pub(super) struct Reach {
    pub(super) archive: Arc<Archive>,
    pub(super) line: String,
    pub(super) done: Stamp,
}
/// What the two threads share. Each has the rest to itself.
pub(super) struct Keeper {
    pub(super) plan: Plan,
    status: Mutex<Status>,
    /// None: this member does not save the changes now, so it makes no full backups either.
    reach: Mutex<Option<Reach>>,
    /// A full backup is to be made now.
    asked: AtomicBool,
    /// Which volumes of stored files are in the archive, by the ids they have there, and how many bytes of each. All that the changes
    /// up to `reach` need is in them.
    saved: Mutex<BTreeMap<u64, u64>>,
    /// The thread that sends stored files looks which of them the archive has, and will name the volumes that hold them. Held while
    /// volumes are deleted.
    reusing: Mutex<bool>,
    /// Held while what is too old is deleted.
    pub(super) trimming: Mutex<()>,
    over: AtomicBool,
    /// When the server can't wait for the backup any longer.
    end: Mutex<Option<Instant>>,
}
impl Saving for Keeper {
    fn shown(&self) -> Vec<u8> {
        let s = self.status();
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
            if s.changes > 0 {
                o.date("changesSavedUpTo", s.changes);
            }
            if s.left > 0 {
                o.i64("fileBytesToSend", s.left as i64);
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
            o.i64("fileBytesSaved", s.files as i64);
        })
    }
    fn make_now(&self) {
        self.ask_full();
    }
    fn place(&self) -> (String, Option<String>) {
        (self.plan.to.clone(), self.plan.key.as_ref().and_then(|k| k.file.clone()))
    }
    fn moments(&self) -> io::Result<Vec<(i64, i64)>> {
        let Some(a) = Archive::open(&self.plan.to, self.plan.key.clone())? else { return Ok(vec![]) };
        let mut all = vec![];
        for l in a.lines()? {
            let (fulls, parts) = (a.fulls(&l.id)?, a.parts(&l.id)?);
            let spans = spans(&fulls, &parts);
            let told = a.told(&l.id);
            for (n, s) in spans.iter().enumerate() {
                // nothing has changed since the last change that was saved
                let last = n + 1 == spans.len() && parts.last().is_none_or(|p| p.to.ts <= s.to.ts);
                all.push((second_of(&s.from), if last { told.max(second_of(&s.to)) } else { second_of(&s.to) }));
            }
        }
        Ok(all)
    }
}
impl Keeper {
    pub(super) fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }
    pub(super) fn note(&self, change: impl FnOnce(&mut Status)) {
        change(&mut self.status.lock().unwrap());
    }
    pub(super) fn reach(&self) -> Option<Reach> {
        self.reach.lock().unwrap().clone()
    }
    pub(super) fn set_reach(&self, r: Option<Reach>) {
        *self.reach.lock().unwrap() = r;
    }
    pub(super) fn ask_full(&self) {
        self.asked.store(true, Release);
    }
    /// Does someone want a full backup now?
    pub(super) fn is_asked(&self) -> bool {
        self.asked.load(Acquire)
    }
    /// The same, and what was asked for is taken up.
    pub(super) fn take_asked(&self) -> bool {
        self.asked.swap(false, AcqRel)
    }
    /// Does the server stop?
    pub(super) fn is_over(&self) -> bool {
        self.over.load(Acquire)
    }
    /// Does the server stop, and has waited for as long as it can?
    pub(super) fn is_late(&self) -> bool {
        self.is_over() && self.end.lock().unwrap().is_some_and(|t| Instant::now() > t)
    }
    /// Does something with the list of the volumes that are saved.
    pub(super) fn saved<T>(&self, f: impl FnOnce(&mut BTreeMap<u64, u64>) -> T) -> T {
        f(&mut self.saved.lock().unwrap())
    }
    /// Volumes in the archive are about to be named again that nobody may need just now, or no longer. Waits until none is being deleted.
    pub(super) fn reuse(&self, yes: bool) {
        *self.reusing.lock().unwrap() = yes;
    }
    /// Does something that deletes volumes, unless that is so.
    pub(super) fn unless_reusing<T>(&self, f: impl FnOnce() -> T) -> Option<T> {
        let reusing = self.reusing.lock().unwrap();
        (!*reusing).then(f)
    }
    /// Sleeps, but not when the server stops.
    pub(super) fn nap(&self, most: Duration) {
        let end = Instant::now() + most;
        while !self.is_over() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50).min(most));
        }
    }
}
/// What one thread has said about what goes wrong, so that it is not said every few seconds.
#[derive(Default)]
pub(super) struct Told(Option<(String, Instant)>);
impl Told {
    pub(super) fn failed(&mut self, plan: &Plan, e: &str) {
        if self.0.as_ref().is_none_or(|t| t.0 != e || t.1.elapsed() > AGAIN) {
            say('W', "BACKUP", &format!("the backup in {} does not get what is new: {e}", plan.to));
            self.0 = Some((e.into(), Instant::now()));
        }
    }
    /// It works again. Was something said?
    pub(super) fn forget(&mut self) -> bool {
        self.0.take().is_some()
    }
}

/// The threads that save, for as long as the server runs.
pub struct Running {
    keeper: Arc<Keeper>,
    threads: Vec<std::thread::JoinHandle<()>>,
}
/// Starts saving. A directory is looked at once before, so that a wrong option is noticed at the start.
pub fn start(srv: &Arc<Server>, plan: Plan) -> io::Result<Running> {
    // the database is needed even while the place is not there. Nobody knows how long another server takes to answer
    let far = plan.to.contains("://");
    let error = if far { None } else { Archive::open(&plan.to, plan.key.clone()).err().map(|e| e.to_string()) };
    let waits = far.then(|| "the place has not answered yet".to_string());
    if crate::base::sys::same_disk(Path::new(&plan.to), &srv.db.dir) {
        say('W', "BACKUP", &format!("{} is on the same disk as the data: if that disk is lost, so is the backup", plan.to));
    }
    if srv.repl.is_none() {
        say('W', "BACKUP", "without --replSet only full backups are made, and what changes between two of them is not saved. A set of one member is enough: docs/backups.md");
    }
    if let Some(e) = &error {
        Told::default().failed(&plan, e);
    }
    let status = Mutex::new(Status { error, waits, ..Status::default() });
    let keeper = Arc::new(Keeper { plan, status, reach: Mutex::default(), asked: AtomicBool::new(false), saved: Mutex::default(), reusing: Mutex::new(false), trimming: Mutex::default(), over: AtomicBool::new(false), end: Mutex::default() });
    let _ = srv.saving.set(keeper.clone());
    let changes: fn(&Keeper, &Server) = |k, srv| Follower::new(k, srv).run();
    let mut threads = vec![];
    for (name, run) in [("backup", changes), ("full backup", full::run)] {
        let (k, srv) = (keeper.clone(), srv.clone());
        threads.push(std::thread::Builder::new().name(name.into()).stack_size(2 << 20).spawn(move || {
            // whoever serves a client goes first
            crate::base::sys::patient(10);
            run(&k, &srv)
        })?);
    }
    Ok(Running { keeper, threads })
}
impl Running {
    /// For a server that stops: saves what it wrote last, if that does not take too long.
    pub fn finish(self) {
        let end = Instant::now() + Duration::from_secs(8);
        // (a large volume must not keep the last changes from being tried)
        *self.keeper.end.lock().unwrap() = Some(end - Duration::from_secs(3));
        self.keeper.over.store(true, Release);
        let busy = || self.threads.iter().any(|t| !t.is_finished());
        while busy() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
        }
        if busy() {
            say('W', "BACKUP", "the backup did not get done before the server stopped. It goes on at the next start");
        }
    }
}

/// Writes a small file of our own beside the data.
pub(super) fn write_own(file: &Path, b: &[u8]) -> io::Result<()> {
    let mut f = crate::base::sys::private_to_write(file)?;
    io::Write::write_all(&mut f, b)?;
    f.sync_all()
}

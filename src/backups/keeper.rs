//! The threads that save to an archive while the server runs, and what they have in common.
use crate::backups::archive::Archive;
use crate::backups::vault::Key;
use crate::base::clock::now_ms;
use crate::base::lock::Mutex;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::commands::saving::Saving;
use crate::storage::log::Stamp;
use crate::types::bson::*;
use std::fs::File;
use std::io::{self};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::time::{Duration, Instant};

/// A problem that goes on is told again so often.
pub(super) const AGAIN: Duration = Duration::from_secs(600);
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
pub struct Keeper {
    pub(super) plan: Plan,
    pub(super) status: Mutex<Status>,
    pub(super) at: Mutex<Option<(Arc<Archive>, String, Stamp)>>,
    /// A full backup is to be made now.
    pub(super) ask: AtomicBool,
    pub(super) last_full: AtomicI64,
    pub(super) over: AtomicBool,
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
    pub(super) fn failed(&self, e: &str, told: &mut Option<(String, Instant)>) {
        if told.as_ref().is_none_or(|t| t.0 != e || t.1.elapsed() > AGAIN) {
            say('W', "BACKUP", &format!("the backup in {} does not get what is new: {e}", self.plan.to));
            *told = Some((e.into(), Instant::now()));
        }
    }
    /// Sleeps, but not when the server stops.
    pub(super) fn nap(&self, most: Duration) {
        let end = Instant::now() + most;
        while !self.over.load(Acquire) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50).min(most));
        }
    }
}
/// Writes a small file of our own beside the data.
pub(super) fn note(file: &Path, b: &[u8]) -> io::Result<()> {
    let mut f = File::create(file)?;
    io::Write::write_all(&mut f, b)?;
    f.sync_all()
}

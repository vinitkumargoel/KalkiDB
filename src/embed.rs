//! The database inside another program: opened like a file, with commands that run on the threads which give them. There is no
//! network and no message around a command, only the command document and the reply document of MongoDB's protocol.
use crate::bson::*;
use crate::cmd::{self, Outcome, Server, Session, Who};
use crate::err::*;
use crate::news::{self, Waits};
use crate::own::{self, Own};
use crate::repl::Repl;
use crate::status::Stats;
use crate::store::{self, Db};
use crate::{ejson, fail, gate, out, server, state, waits, work};
use std::cell::{Cell, UnsafeCell};
use std::collections::{HashMap, HashSet};
use std::io;
use std::mem::ManuallyDrop;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Once, RwLock, RwLockReadGuard, TryLockError, Weak};
use std::thread::JoinHandle;
use std::time::Instant;

/// Regular expressions and nested documents recurse, and the threads of an application may have little room for that.
const STACK: usize = 16 << 20;
/// Commands that run at the same time without having to set up anything.
const SEATS: usize = 64;
/// The set that a database with transactions is a member of: the only one.
const SET: &str = "rs0";
/// Megabytes of changes kept for change streams and snapshots, as a server does without --oplogSize.
const OPLOG: u64 = 990;

/// How to open a database.
#[derive(Clone, Copy, Default, Debug)]
pub struct Options {
    /// Transactions, change streams and retryable writes, which a server has as a member of a replica set. The data keeps this:
    /// it need not be asked for again.
    pub transactions: bool,
}
/// How long a command may keep the thread that gives it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pace {
    /// As long as it takes.
    Any,
    /// Milliseconds: for a thread that others wait for, as that of an event loop.
    Quick,
    /// Some 20 microseconds, and one change at most: for a thread that keeps all others from running, as Python's do. It never waits
    /// for something that another thread of the application has to do first, not even for one that hears the log.
    Brief,
}
/// What became of a command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ran {
    /// The reply is there.
    Done,
    /// Not at pace `Any`: nothing has happened, because the command takes longer or has to wait. Run it on a thread that may.
    Later,
    /// Not at pace `Any`: the reply is there, but what it promises is not on disk before `flush` has returned.
    Unflushed,
}

/// An open database. Any number of threads can use it at once.
pub struct Database {
    engine: RwLock<Option<Arc<Engine>>>,
    /// Raised when it closes, so that commands which only read or wait give up.
    gone: Arc<AtomicBool>,
    forks: usize,
}
/// What all handles for one directory share.
struct Engine {
    srv: ManuallyDrop<Arc<Server>>,
    own: &'static Own,
    seats: Box<[Mutex<Option<Box<Seat>>>]>,
    news: Arc<News>,
    /// Held while the log is flushed. Those who wait for it find their writes on disk as well.
    flushing: Mutex<()>,
    sync: Option<JoinHandle<()>>,
    chores: Option<JoinHandle<()>>,
    expiry: Option<JoinHandle<()>>,
    path: PathBuf,
    forks: usize,
}
/// What one command at a time needs.
struct Seat {
    sess: Session,
    stats: Arc<Stats>,
    /// The number under which collections count its commands.
    counter: u64,
    /// See `gate::swift`.
    busy: Arc<AtomicU64>,
    stack: Stack,
}
/// Wakes commands that wait for something to happen, as a change stream does.
#[derive(Default)]
struct News {
    n: Mutex<u64>,
    more: Condvar,
}
impl News {
    fn count(&self) -> u64 {
        *self.n.lock().unwrap()
    }
    fn ring(&self) {
        *self.n.lock().unwrap() += 1;
        self.more.notify_all();
    }
    /// Until there is newer news than `seen`.
    fn wait(&self, seen: u64, until: Instant) {
        let left = until.saturating_duration_since(Instant::now());
        drop(self.more.wait_timeout_while(self.n.lock().unwrap(), left, |n| *n == seen).unwrap());
    }
}

/// The databases that are open, by directory. One that is being opened or closed is here too, but cannot be had.
static OPEN: Mutex<Open> = Mutex::new(None);
type Open = Option<HashMap<PathBuf, Weak<Engine>>>;
static CHANGED: Condvar = Condvar::new();
/// Directories whose database has failed in this process and has not been opened since.
static FAILED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);
fn failures<T>(f: impl FnOnce(&mut HashSet<PathBuf>) -> T) -> T {
    f(FAILED.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default())
}
/// Counts the forks that lead to this process. Threads and locks do not survive one, so what was open before cannot be used.
static FORKS: AtomicUsize = AtomicUsize::new(0);
/// Kept over a fork, so that no other thread is at the list meanwhile, whose lock would then stay closed in the new process.
struct Held(UnsafeCell<Option<MutexGuard<'static, Open>>>);
// SAFETY: only the handlers below use it, all on the thread that forks and while it has the lock.
unsafe impl Sync for Held {}
static HELD: Held = Held(UnsafeCell::new(None));
extern "C" fn forking() {
    let g = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: see Held.
    unsafe { *HELD.0.get() = Some(g) };
}
extern "C" fn parent() {
    // SAFETY: see Held. It is taken out before the lock opens.
    drop(unsafe { (*HELD.0.get()).take() });
}
extern "C" fn child() {
    FORKS.fetch_add(1, SeqCst);
    // SAFETY: see Held.
    if let Some(mut g) = unsafe { (*HELD.0.get()).take() } {
        *g = None; // these are open in the other process
    }
    renew(&FAILED, None);
    crate::collation::forked();
    crate::crew::forked();
    crate::fail::forked();
    crate::failpoint::forked();
    crate::params::forked();
    crate::recent::forked();
    crate::server::forked();
    crate::status::forked();
    crate::waits::forked();
    crate::work::forked();
    crate::zone::forked();
}
/// For a new process that a fork has made. A lock that another thread had at that moment stays closed there, as that thread is not in
/// it, and what is behind the lock may be half changed: both begin anew. All locks that databases share have to come through here.
/// Keeping them over a fork instead, as the one above, could wait forever: a thread may have one while it calls the application.
pub fn renew<T>(m: &'static Mutex<T>, new: T) {
    if let Err(TryLockError::WouldBlock) = m.try_lock() {
        // SAFETY: this is the only thread, and it is in the handler above. What was there is not dropped, as it may be broken.
        unsafe { std::ptr::write(std::ptr::from_ref(m).cast_mut(), Mutex::new(new)) };
    }
}
/// The same for a lock with readers.
pub fn renew_rw<T>(m: &'static RwLock<T>, new: T) {
    if let Err(TryLockError::WouldBlock) = m.try_write() {
        // SAFETY: as in renew().
        unsafe { std::ptr::write(std::ptr::from_ref(m).cast_mut(), RwLock::new(new)) };
    }
}

thread_local! {
    /// Where this thread looks for a seat first.
    static SEAT: Cell<usize> = const { Cell::new(usize::MAX) };
}

impl Database {
    /// Opens the data in a directory, which is made if need be. A directory that this process has open already is shared.
    pub fn open(dir: impl AsRef<Path>, options: Options) -> io::Result<Database> {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            server::inside();
            // SAFETY: the handlers do nothing but what they say.
            unsafe { libc::pthread_atfork(Some(forking), Some(parent), Some(child)) };
        });
        let dir = dir.as_ref();
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(dir)?;
        let path = dir.canonicalize()?;
        let all = || OPEN.lock().unwrap_or_else(|e| e.into_inner());
        let mut open = all();
        while let Some(e) = open.get_or_insert_default().get(&path) {
            if let Some(e) = e.upgrade() {
                drop(open); // this may turn out to be the last handle, which wants to close it
                if e.own.fail.failed() {
                    own::enter(e.own);
                    return Err(fail::error().into());
                }
                if options.transactions && e.srv.repl.is_none() {
                    return Err(io::Error::other("the database is open without transactions; close it first"));
                }
                return Ok(Database::new(e));
            }
            open = CHANGED.wait(open).unwrap_or_else(|e| e.into_inner());
        }
        open.get_or_insert_default().insert(path.clone(), Weak::new());
        drop(open);
        // it must come off the list however this ends, or others would wait for it forever
        let e = std::panic::catch_unwind(|| Engine::start(path.clone(), options)).unwrap_or_else(|_| Err(io::Error::other("internal error while opening the database"))).map(Arc::new);
        match &e {
            Ok(e) => _ = all().get_or_insert_default().insert(path, Arc::downgrade(e)),
            Err(_) => _ = all().get_or_insert_default().remove(&path),
        }
        CHANGED.notify_all();
        e.map(Database::new)
    }
    fn new(e: Arc<Engine>) -> Database {
        Database { forks: e.forks, engine: RwLock::new(Some(e)), gone: Arc::default() }
    }
    /// Has the disk failed, or something else that only opening it again can put right? Then all commands get an error, whose
    /// code is 39 (FileStreamFailed). Whoever has the directory open has to close it before it can be opened again.
    pub fn failed(&self) -> bool {
        self.engine(Pace::Any).is_ok_and(|e| e.as_ref().unwrap().own.fail.failed())
    }
    /// Runs a command: a document as MongoDB's drivers send it, with the database's name in `$db`. The reply is appended to
    /// `reply`, also when the command fails: then its `ok` is 0.
    pub fn run(&self, body: &[u8], reply: &mut Vec<u8>) {
        self.handle(body, None, Pace::Any, reply);
    }
    /// The same with a list that the command takes, such as `documents` of `insert`, as documents one after the other. This
    /// saves making an array of them.
    pub fn handle(&self, body: &[u8], list: Option<(&str, &[u8])>, pace: Pace, reply: &mut Vec<u8>) -> Ran {
        let mut run = || match self.engine(pace) {
            Ok(e) => e.as_ref().unwrap().handle(&self.gone, body, list, pace != Pace::Any, reply),
            Err(e) => Err(e),
        };
        let r = if pace == Pace::Brief { server::unheard(|| work::briefly(run)).unwrap_or(Ok(Ran::Later)) } else { run() };
        r.unwrap_or_else(|e| {
            if e.code == OFFLOAD {
                return Ran::Later;
            }
            refuse(&e, reply);
            Ran::Done
        })
    }
    /// Runs a command that is written as extended JSON, such as `{"find": "birds", "$db": "shore"}`. The reply is one too.
    pub fn run_json(&self, command: &[u8]) -> Vec<u8> {
        let (mut reply, mut text) = (vec![], vec![]);
        // one use of the engine from beginning to end: a write that was done must not be answered with a refusal
        let r = self.engine(Pace::Any).and_then(|e| {
            let e = e.as_ref().unwrap();
            let c = e.seated(|s| s.stack.run(|| ejson::read_document(command)))?;
            e.handle(&self.gone, &c, None, false, &mut reply)?;
            e.seated(|s| s.stack.run(|| ejson::write_document(&reply, &mut text)))
        });
        if let Err(e) = r {
            reply.clear();
            refuse(&e, &mut reply);
            text.clear();
            _ = ejson::write_document(&reply, &mut text); // two levels at most
        }
        text
    }
    /// Waits until everything written so far is on disk.
    pub fn flush(&self) -> Result<(), String> {
        let e = self.engine(Pace::Any).map_err(|e| e.msg)?;
        let e = e.as_ref().unwrap();
        own::enter(e.own);
        fail::caught(|| e.flush(e.srv.db.log.written())).map_err(|e| e.msg)
    }
    /// Has it transactions?
    pub fn transactions(&self) -> bool {
        self.engine(Pace::Any).is_ok_and(|e| e.as_ref().unwrap().srv.repl.is_some())
    }
    /// OFFLOAD: someone closes it and waits for a long command to end, and `pace` does not allow that.
    fn engine(&self, pace: Pace) -> Res<RwLockReadGuard<'_, Option<Arc<Engine>>>> {
        if self.forks != FORKS.load(Relaxed) {
            return err(CLOSED_CODE, "the database was opened before this process was forked; open it again here");
        }
        let e = match self.engine.try_read() {
            Ok(e) => e,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) if pace != Pace::Any => return err(OFFLOAD, ""),
            Err(TryLockError::WouldBlock) => self.engine.read().unwrap_or_else(|e| e.into_inner()),
        };
        if e.is_none() || self.gone.load(Relaxed) { err(CLOSED_CODE, "the database is closed") } else { Ok(e) }
    }
    /// Ends the use of this handle. Commands that only read or wait are interrupted, writes come to their end. The last handle
    /// for a directory puts everything on disk and lets the directory go.
    pub fn close(&self) {
        if self.forks != FORKS.load(Relaxed) {
            return;
        }
        self.gone.store(true, SeqCst);
        if let Ok(e) = self.engine.try_read()
            && let Some(e) = &*e
        {
            e.news.ring();
        }
        let e = self.engine.write().unwrap_or_else(|e| e.into_inner()).take();
        drop(e);
    }
}
impl Drop for Database {
    fn drop(&mut self) {
        self.close();
        if self.forks != FORKS.load(Relaxed) {
            // its threads are in the other process, and so is the right to write
            std::mem::forget(self.engine.get_mut().unwrap_or_else(|e| e.into_inner()).take());
        }
    }
}
/// ClientDisconnect would say that a network failed: MongoDB's number for something that is being shut down.
const CLOSED_CODE: i32 = 91;
/// The reply to a command that could not be run.
fn refuse(e: &Err, reply: &mut Vec<u8>) {
    let at = reply.begin();
    cmd::write_error(e, reply);
    reply.end(at);
}
/// Does the command read only what cannot be lost any more? In a transaction it reads the latest, and the commit sees to that.
fn settled(body: &[u8]) -> bool {
    matches!(opt_str(opt_doc(body, "readConcern"), "level"), Some("majority" | "snapshot")) && get(body, b"autocommit").is_none()
}
/// Does the command ask a change stream for news? It tells only what cannot be lost any more.
fn tails(srv: &Server, body: &[u8]) -> bool {
    let id = iter(body).next().filter(|e| e.key == b"getMore").and_then(|e| e.as_i64());
    id.is_some_and(|id| srv.cursors.lock().unwrap().get(&id).is_some_and(|c| c.waits))
}
/// Commands that make no sense without a server around, or would leave the database without a primary.
fn refused(name: &str) -> bool {
    matches!(name, "shutdown" | "addShard" | "_isSelf" | "_pullRecords" | "_copyData") || name.starts_with("replSet") && !matches!(name, "replSetGetStatus" | "replSetGetConfig" | "replSetResizeOplog")
}

impl Engine {
    fn start(path: PathBuf, options: Options) -> io::Result<Engine> {
        let own: &'static Own = Box::leak(Box::default()); // threads may point to it for as long as they live
        own::enter(own);
        if failures(|f| f.contains(&path)) {
            fail::set_again();
        }
        work::begin(false, None, vec![]); // this thread's last command may have been stopped
        let r = fail::caught(|| Engine::begin(path.clone(), options, own));
        if fail::failed() {
            failures(|f| f.insert(path));
        } else if let Ok(Ok(_)) = &r {
            failures(|f| f.remove(&path));
        }
        r?
    }
    fn begin(path: PathBuf, options: Options, own: &'static Own) -> io::Result<Engine> {
        let dir = path.to_str().ok_or_else(|| io::Error::other("the directory's name is not UTF-8"))?;
        let known = Repl::known(dir)?;
        let set = known.or(options.transactions.then(|| SET.to_string()));
        let (repl, cut) = match set.map(|s| Repl::load(dir, &s)).transpose()? {
            Some((r, cut)) => (Some(Arc::new(r)), cut),
            None => (None, None),
        };
        let db = Db::open(dir, repl.is_some(), cut)?;
        db.oplog.store(OPLOG << 20, Release);
        if let Some(r) = &repl {
            if cut.is_some() {
                r.was_cut()?;
            }
            r.limit(&db);
        }
        let told = |e: Err| io::Error::other(e.msg);
        state::load(&db).map_err(told)?;
        state::no_waiting();
        let srv = Arc::new(Server::new(db, repl, false, 27017, None, i64::MAX, None));
        let news: Arc<News> = Arc::default();
        {
            let news = news.clone();
            _ = srv.bell.set(Box::new(move |_| news.ring()));
        }
        {
            let news = Arc::downgrade(&news);
            fail::on_failure(move || news.upgrade().iter().for_each(|n| n.ring()));
        }
        match &srv.repl {
            Some(r) => r.alone(&srv).map_err(told)?,
            None => out::sweep(&srv.db),
        }
        let mut e = Engine { srv: ManuallyDrop::new(srv), own, seats: (0..SEATS).map(|_| Mutex::default()).collect(), news, flushing: Mutex::default(), sync: None, chores: None, expiry: None, path: path.clone(), forks: FORKS.load(Relaxed) };
        e.sync = Some(e.thread("kalkidb-sync", 256 << 10, |srv| srv.db.log.sync_loop(|| srv.repl.iter().for_each(|r| r.commit(srv))))?);
        e.chores = Some(e.thread("kalkidb-tidy", STACK, |srv| srv.chores(None, || {}))?);
        e.expiry = Some(e.thread("kalkidb-ttl", crate::expire::STACK, |srv| crate::expire::run(&srv.db, &srv.expired))?);
        Ok(e)
    }
    /// A thread of the database's own. The application's signals are none of its business.
    fn thread(&self, name: &'static str, stack: usize, f: impl FnOnce(&Server) + Send + 'static) -> io::Result<JoinHandle<()>> {
        let (srv, own) = (Arc::clone(&self.srv), self.own);
        crate::crew::quiet(|| {
            std::thread::Builder::new().name(name.into()).stack_size(stack).spawn(move || {
                own::enter(own);
                // when the database fails, the thread just ends
                _ = fail::caught(|| {
                    let _vital = crate::net::Vital(name);
                    f(&srv)
                });
            })
        })
    }
    fn handle(&self, gone: &Arc<AtomicBool>, body: &[u8], list: Option<(&str, &[u8])>, quick: bool, reply: &mut Vec<u8>) -> Res<Ran> {
        if body.len() + list.map_or(0, |l| l.1.len()) > cmd::MAX_MSG {
            return err(10334, format!("a command can have {} bytes at most", cmd::MAX_MSG));
        }
        own::enter(self.own);
        fail::check()?;
        // Asked again at the end: what has been read may rest on something that was lost meanwhile, and what has been written
        // may not be where the reply says.
        let begin = reply.len();
        let r = fail::caught(|| self.run(gone, body, list, quick, reply)).flatten();
        if r.is_err() {
            reply.truncate(begin);
        }
        r
    }
    fn run(&self, gone: &Arc<AtomicBool>, body: &[u8], list: Option<(&str, &[u8])>, quick: bool, reply: &mut Vec<u8>) -> Res<Ran> {
        self.seated(|s| {
            let name = s.stack.run(|| cmd::sent(body, list))?;
            if refused(name) {
                return err(20, format!("{name} is for servers; this database runs inside an application"));
            }
            if !Arc::ptr_eq(&s.sess.gone, gone) {
                s.sess.gone = gone.clone();
            }
            s.sess.met = false; // whoever says hello next is not who said it here before
            store::ME.set(s.counter);
            self.go(s, body, list, quick, reply)
        })
    }
    /// Finds a seat that nobody else has, for as long as f runs.
    fn seated<T>(&self, f: impl FnOnce(&mut Seat) -> Res<T>) -> Res<T> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut at = SEAT.get();
        if at == usize::MAX {
            at = NEXT.fetch_add(1, Relaxed) % SEATS;
            SEAT.set(at);
        }
        for i in 0..SEATS {
            let mut s = match self.seats[(at + i) % SEATS].try_lock() {
                Ok(s) => s,
                Err(TryLockError::Poisoned(s)) => s.into_inner(),
                Err(TryLockError::WouldBlock) => continue,
            };
            if s.is_none() {
                *s = Some(Box::new(Seat::new(&self.srv)?));
            }
            return f(s.as_mut().unwrap());
        }
        // all are taken, perhaps by change streams that wait for hours
        let mut s = Seat::new(&self.srv)?;
        let r = f(&mut s);
        self.srv.retire(&s.stats);
        self.srv.clients.lock().unwrap().remove(&s.sess.id);
        self.srv.conns.fetch_sub(1, Relaxed);
        r
    }
    fn go(&self, seat: &mut Seat, body: &[u8], list: Option<(&str, &[u8])>, quick: bool, reply: &mut Vec<u8>) -> Res<Ran> {
        let srv = &*self.srv;
        let Seat { sess, stats, busy, stack, .. } = seat;
        // Like a server's network threads, most commands go without being listed for currentOp. Those that turn out to be long
        // begin again.
        let (mut listed, mut until, mut waits) = (false, None, None);
        // a majority has what is on the disk, and the caller expects to find what it wrote a moment ago
        if srv.repl.is_some() && (settled(body) || tails(srv, body)) {
            let end = srv.db.log.written();
            if quick && srv.db.log.synced() < end {
                return Ok(Ran::Later);
            }
            self.flush(end);
        }
        let lsn = loop {
            let seen = if waits.is_some() { self.news.count() } else { 0 };
            let mut run = || stack.run(|| cmd::direct(srv, sess, stats, body, list, listed, until, reply));
            match if listed { run() } else { gate::swift(busy, run) } {
                Outcome::Done(lsn) => break lsn,
                _ if quick => return Ok(Ran::Later),
                Outcome::Offload if !listed => listed = true,
                Outcome::Later(t, what) => {
                    fail::check()?;
                    until = Some(t);
                    let look = news::look(t);
                    let gone = || sess.gone.load(SeqCst);
                    if let news::News::Of(w) = what {
                        loop {
                            let seen = self.news.count();
                            if gone() || fail::failed() || Instant::now() >= look || srv.news.open(&srv.db).concerns(&w) {
                                break;
                            }
                            self.news.wait(seen, look);
                        }
                    } else if !gone() {
                        match &waits {
                            // there may have been news before anyone listened
                            None => waits = Some(Waits::new(&self.srv)),
                            Some(_) => self.news.wait(seen, look),
                        }
                    }
                    if gone() {
                        return err(INTERRUPTED, "operation was interrupted");
                    }
                }
                // there are no other members to wait for, and no message that could be broken
                _ => return err(1, "internal error"),
            }
        };
        let log = &srv.db.log;
        log.push();
        if lsn > log.synced() {
            if quick {
                return Ok(Ran::Unflushed);
            }
            self.flush(lsn);
        }
        Ok(Ran::Done)
    }
    /// Puts the log on disk up to here.
    fn flush(&self, lsn: u64) {
        let log = &self.srv.db.log;
        if log.synced() < lsn {
            let start = Instant::now();
            let _one = self.flushing.lock().unwrap_or_else(|e| e.into_inner());
            if log.synced() < lsn {
                log.sync();
            }
            waits::waited(waits::Why::Disk, start, None, false);
        }
        self.srv.repl.iter().for_each(|r| r.commit(&self.srv));
    }
}
impl Drop for Engine {
    fn drop(&mut self) {
        own::enter(self.own);
        let log = &self.srv.db.log;
        self.srv.expired.store(true, SeqCst);
        if let Some(t) = self.expiry.take() {
            t.thread().unpark();
            _ = t.join();
        }
        self.srv.quit.store(true, SeqCst);
        if let Some(t) = self.chores.take() {
            t.thread().unpark();
            _ = t.join();
        }
        // A failure in here has nobody to be told but the log. The rest must be done all the same.
        _ = fail::caught(|| log.close());
        if let Some(t) = self.sync.take() {
            log.ask_sync(u64::MAX); // it looks up from its wait, and finds that it is over
            _ = t.join();
        }
        self.srv.cursors.lock().unwrap_or_else(|e| e.into_inner()).clear();
        while gate::open().is_some() {}
        if !std::thread::panicking() && !fail::failed() {
            self.srv.db.save_indexes(true);
        }
        self.srv.db.clear();
        self.own.seen.clear();
        if fail::failed() {
            failures(|f| f.insert(self.path.clone()));
        }
        // the files are free once the last part of the server is gone, which is this one
        let path = std::mem::take(&mut self.path);
        let lock = self.srv.db.lock.try_clone();
        // SAFETY: nothing uses it after this.
        unsafe { ManuallyDrop::drop(&mut self.srv) };
        // a process forked meanwhile has the open file too, and would keep others from the directory
        _ = lock.map(|l| l.unlock());
        OPEN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_default().remove(&path);
        CHANGED.notify_all();
    }
}
impl Seat {
    fn new(srv: &Server) -> Res<Seat> {
        let id = srv.conns_made.fetch_add(1, Relaxed) + 1;
        let who = Arc::new(Who { addr: "inside the application".into(), about: Default::default() });
        srv.clients.lock().unwrap().insert(id, who.clone());
        srv.conns.fetch_add(1, Relaxed);
        let here = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let sess = Session { id, who, client: here, server: here, local: true, cert: None, users: vec![], ids: vec![], privs: vec![], roles: None, ver: 0, acts: false, scram: None, gone: Arc::default(), apis: 0, exhaust: false, next: None, packs: vec![], met: false, last: Default::default() };
        Ok(Seat { sess, stats: srv.thread_stats(), counter: store::new_counter(), busy: gate::counter(), stack: Stack::new()? })
    }
}
/// Room for the calls of one command. Only the pages that have been used take memory.
struct Stack(*mut u8);
/// Below it, so that a command which needs still more ends the program instead of writing over something.
const GUARD: usize = 64 << 10;
// SAFETY: plain memory, used by whoever has the seat.
unsafe impl Send for Stack {}
impl Stack {
    fn new() -> io::Result<Stack> {
        // SAFETY: a new mapping, of which only the upper part is made accessible.
        unsafe {
            let p = libc::mmap(std::ptr::null_mut(), GUARD + STACK, libc::PROT_NONE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_STACK, -1, 0);
            if p == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            let s = Stack(p.cast());
            if libc::mprotect(p.add(GUARD), STACK, libc::PROT_READ | libc::PROT_WRITE) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(s)
        }
    }
    /// Calls f with this stack. f must not panic.
    fn run<T>(&mut self, f: impl FnOnce() -> T) -> T {
        // SAFETY: the memory is ours, large enough, and in use by nobody else.
        unsafe { psm::on_stack(self.0.add(GUARD), STACK, f) }
    }
}
impl Drop for Stack {
    fn drop(&mut self) {
        // SAFETY: the mapping made in new().
        unsafe { libc::munmap(self.0.cast(), GUARD + STACK) };
    }
}
/// The last lines of the log go to `f` from now on: warnings, and what was found when a database was opened after a crash.
pub fn log_to(f: Option<Box<dyn Fn(&str) + Send>>) {
    server::hear(f);
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A fork while another thread reads the server's parameters must leave the new process able to change them.
    #[test]
    fn parameters_can_be_set_after_a_fork() {
        let dir = std::env::temp_dir().join(format!("kalkidb-fork-{}", std::process::id()));
        // opening a database sets up what runs at a fork
        let db = Database::open(&dir, Options::default()).unwrap();
        crate::params::startup("ttlMonitorSleepSecs=60").unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let stuck = std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while !stop.load(Relaxed) {
                        crate::params::given(); // holds the lock for reading
                    }
                });
            }
            let stuck = (0..500).any(|_| {
                // SAFETY: the new process only writes one parameter, and ends without running anything else.
                unsafe {
                    let pid = libc::fork();
                    if pid == 0 {
                        libc::alarm(5);
                        let ok = crate::params::startup("ttlMonitorSleepSecs=60").is_ok();
                        libc::_exit(!ok as i32);
                    }
                    let mut status = 0;
                    libc::waitpid(pid, &mut status, 0);
                    !libc::WIFEXITED(status) || libc::WEXITSTATUS(status) != 0
                }
            });
            stop.store(true, Relaxed);
            stuck
        });
        db.close();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!stuck, "a new process could not set a parameter");
    }
}

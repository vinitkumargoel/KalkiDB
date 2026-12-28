//! Connections: one event loop per core, a pool for long commands, and replies held until the log is on disk.
use crate::baton::Baton;
use crate::bson::rd32;
use crate::cmd::{MAX_MSG, MAX_STRANGER, Outcome, Server, Session, Who, handle, pack};
use crate::err::Err;
use crate::member::Owed;
use crate::mesh::Part;
use crate::news::{News, Waits, look};
use crate::status::Stats;
use crate::tls::Secure;
use crate::unread::Unread;
use crate::waits::{self, Tail, Why};
use crate::work::{Bulky, Mem};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const RBUF: usize = 256 * 1024;
const WAKE: u64 = u64::MAX;
/// Listeners' tokens start here; below are the connections, by descriptor.
const LISTENER: u64 = 1 << 32;
/// Regular expressions and nested documents recurse.
pub const STACK: usize = 16 << 20;
const MAX_POOL: usize = 128;
/// The same in a sharded cluster, where most of them only wait for other servers, and while there are transactions: when all
/// threads waited for one of these to end, the command that ends it would need another.
const MAX_WAITERS: usize = 4096;
/// Threads that commands for one busy collection may take.
const AT_ONE: usize = 32;
/// Threads beyond these for commands such as currentOp, by which someone finds and ends what keeps the others busy.
const MAX_EXTRA: usize = 4;
/// How much a pool thread gives way to the others, as nice(1) counts it.
const NICE: i32 = 5;
/// New connections taken in one round.
const ACCEPTS: usize = 64;

/// How a connection talks.
enum Line {
    /// Nothing has arrived yet that would tell.
    New,
    Plain,
    Tls(Box<Secure>),
}
struct Conn {
    /// Accounts for `out` while the client does not take it. Before `sock`, so that it goes first.
    held: Unread,
    sock: TcpStream,
    line: Line,
    /// Away while a pool thread runs the connection's command.
    sess: Option<Box<Session>>,
    input: Vec<u8>,
    out: Vec<u8>,
    sent: usize,
    /// The reply in `out` waits for the log to be on disk up to here.
    wait: u64,
    /// Since when it does, and for which command.
    since: Option<Box<(Instant, Option<Tail>)>>,
    /// Events are switched off, because more input came while a command was running.
    muted: bool,
    dead: bool,
    /// `out` is a long reply, and the client has taken all of it so far as fast as it came.
    bulky: Option<Bulky>,
    /// A command whose reply is in `out` has changed something.
    wrote: bool,
    /// Accounts for `input`: a long message that never gets complete.
    taken: Mem,
    /// It waits in `ready`.
    turned: bool,
    /// A command that waits for news, and until when. Without `sess`: a pool thread looks again for it, and this keeps its place.
    sleeps: Option<Box<Sleep>>,
    /// The last reply in `out` waits until other members have its write.
    owes: Option<Box<Owed>>,
    /// The session's flag that tells a running command its client has left.
    gone: Arc<AtomicBool>,
}
/// A command that waits for news: its message, for how long, and which.
struct Sleep {
    msg: Vec<u8>,
    until: Instant,
    news: News,
    /// It looks again then in any case.
    look: Instant,
    /// Counts it, if any news will do.
    _waits: Option<Waits>,
    /// Why it can't go on and since when, if that is no more than having nothing to tell.
    held: waits::Held,
    /// The loop's count of its news when a pool thread took it to look again.
    seen: u64,
}
impl Sleep {
    fn new(srv: &Arc<Server>, msg: Vec<u8>, until: Instant, news: News) -> Box<Sleep> {
        let _waits = matches!(news, News::Any).then(|| Waits::new(srv));
        Box::new(Sleep { msg, until, look: look(until), news, _waits, held: waits::held(), seen: 0 })
    }
    /// Only news of the replica set counts.
    fn calm(&self) -> bool {
        matches!(self.news, News::Set)
    }
}
impl Conn {
    /// Its reply waits for the disk from now on, if it doesn't already.
    fn park(&mut self, t: Option<Tail>) {
        self.since.get_or_insert_with(|| Box::new((Instant::now(), t)));
    }
    /// Has the session back after a command, and maybe with a message to go on with.
    fn has(&mut self, mut sess: Box<Session>) {
        if let Some(m) = sess.next.take() {
            self.input.splice(..0, m);
        }
        self.sess = Some(sess);
    }
    /// Counts the input that waits here. False: the clients together have sent more than there is memory for.
    fn counted(&mut self) -> bool {
        let fits = self.taken.input(self.input.len());
        if !fits {
            crate::server::say('W', "NETWORK", "closing a connection: there is too little memory left for the message it sends");
        }
        fits
    }
    /// Adds a reply.
    fn reply(&mut self, out: Vec<u8>) {
        if self.out.is_empty() {
            self.out = out;
        } else {
            self.out.extend_from_slice(&out);
            crate::spare::put(out);
        }
    }
    /// Longest message taken from this client.
    fn most(&self, srv: &Server) -> usize {
        if srv.auth && self.sess.as_ref().is_some_and(|s| s.users.is_empty()) { MAX_STRANGER } else { MAX_MSG }
    }
    /// Reads what has arrived into `v`, through `buf`. False: the client has closed the connection.
    fn take(&mut self, srv: &Server, buf: &mut [u8], v: &mut Vec<u8>) -> io::Result<bool> {
        let n = self.sock.read(buf)?;
        if n == 0 {
            return Ok(false);
        }
        if let Line::New = self.line {
            self.line = match (crate::tls::hello(&buf[..n]), &srv.tls) {
                (true, Some(t)) => Line::Tls(Box::new(Secure::new(t, &buf[..n])?)),
                (true, None) => return Ok(false), // it would wait for an answer to its greeting
                (false, Some(t)) if t.mode() == 3 => return Ok(false),
                (false, _) => Line::Plain,
            };
        }
        match &mut self.line {
            Line::Tls(s) => {
                if let Some(cert) = s.take(&self.sock, &buf[..n], srv.tls.as_ref().unwrap(), v)? {
                    // still here: no command can have run before the handshake was over
                    self.sess.as_mut().unwrap().cert = Some(cert);
                }
            }
            _ => v.extend_from_slice(&buf[..n]),
        }
        Ok(true)
    }
    /// Sends as much of p as the client takes for now.
    fn send(&mut self, p: &[u8]) -> io::Result<usize> {
        match &mut self.line {
            Line::Tls(s) => s.send(&self.sock, p),
            _ => self.sock.write(p),
        }
    }
    /// Encrypted bytes still wait for the socket.
    fn unsent(&self) -> bool {
        matches!(&self.line, Line::Tls(s) if s.unsent())
    }
    /// Will the socket say at once that it takes more?
    fn roomy(&self) -> bool {
        let mut p = libc::pollfd { fd: self.sock.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
        // SAFETY: a plain call on our own descriptor, and p outlives it.
        unsafe { libc::poll(&mut p, 1, 0) > 0 }
    }
    /// Is the next thing it sends a part of its greeting?
    fn greets(&self) -> bool {
        match &self.line {
            Line::New => true,
            Line::Plain => false,
            Line::Tls(s) => s.greets(),
        }
    }
    /// Has the other side closed? Looks without taking any input.
    fn left(&self) -> bool {
        matches!(self.sock.peek(&mut [0]), Ok(0))
    }
    fn busy(&self) -> bool {
        self.sess.is_none() || self.sleeps.is_some() || !self.out.is_empty() || self.unsent()
    }
    /// Between commands, with nothing half read or unsent.
    fn quiet(&self) -> bool {
        !self.busy() && self.input.is_empty() && self.wait == 0 && !self.muted && !self.dead
    }
}
/// Ends the process when a thread it cannot do without ends in a panic. A restart recovers; half a server would not. In an
/// application the database fails.
pub struct Vital(pub &'static str);
impl Drop for Vital {
    fn drop(&mut self) {
        if std::thread::panicking() {
            crate::fail::mark(format_args!("the {} thread failed; stopping", self.0));
        }
    }
}
/// Replies to one client, or in one round, that may gather before they are sent.
const BACKLOG: usize = 4 << 20;
/// Bytes of a long reply to send before others have their turn.
const PIECE: usize = 1 << 20;
struct Epoll(OwnedFd);
impl Epoll {
    fn new() -> io::Result<Epoll> {
        // SAFETY: plain system calls; the new descriptor is owned here.
        let fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if fd < 0 { Err(io::Error::last_os_error()) } else { Ok(Epoll(unsafe { OwnedFd::from_raw_fd(fd) })) }
    }
    fn ctl(&self, op: i32, fd: RawFd, events: i32, token: u64) -> io::Result<()> {
        let mut e = libc::epoll_event { events: events as u32, u64: token };
        // SAFETY: e outlives the call.
        let r = unsafe { libc::epoll_ctl(self.0.as_raw_fd(), op, fd, &mut e) };
        if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
    }
    /// `most`: milliseconds, or -1 for as long as it takes.
    fn wait<'a>(&self, evs: &'a mut [libc::epoll_event], most: i32) -> io::Result<&'a [libc::epoll_event]> {
        // SAFETY: the kernel fills at most evs.len() entries.
        let n = unsafe { libc::epoll_wait(self.0.as_raw_fd(), evs.as_mut_ptr(), evs.len() as i32, most) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(&evs[..n as usize]) }
    }
    /// The same for a time shorter than a millisecond, if the kernel can do that.
    fn glance<'a>(&self, evs: &'a mut [libc::epoll_event], most: Duration) -> io::Result<&'a [libc::epoll_event]> {
        let t = libc::timespec { tv_sec: 0, tv_nsec: most.subsec_nanos() as _ };
        // SAFETY: the kernel fills at most evs.len() entries, and t outlives the call. No signal mask is given.
        let n = unsafe { libc::syscall(libc::SYS_epoll_pwait2, self.0.as_raw_fd(), evs.as_mut_ptr(), evs.len(), &raw const t, std::ptr::null::<u8>(), 8usize) };
        if n < 0 { self.wait(evs, 1) } else { Ok(&evs[..n as usize]) }
    }
}
/// A finished pool command on its way back to its connection.
struct Back {
    fd: usize,
    sess: Box<Session>,
    out: Vec<u8>,
    lsn: u64,
    close: bool,
    wrote: bool,
    /// It waits for news instead.
    sleeps: Option<Box<Sleep>>,
    owes: Option<Box<Owed>>,
    bulky: Option<Bulky>,
    tail: Option<Tail>,
}
/// How to compress the reply of a command that is done, and what comes with it.
struct Packs {
    kind: u8,
    lsn: u64,
    wrote: bool,
    tail: Option<Tail>,
}
struct Job {
    worker: Arc<Worker>,
    fd: usize,
    sess: Box<Session>,
    msg: Vec<u8>,
    until: Option<Instant>,
    /// The command is done, and `msg` is its reply.
    packs: Option<Packs>,
    /// Its time limit counts from here, however long it waits for a thread.
    since: Instant,
    /// When that is over, if it has one.
    ends: Option<Instant>,
    /// The collection that is too busy for a network thread, if it moved for that.
    at: u32,
    /// Accounts for `msg`.
    _held: Mem,
    moving: waits::Moving,
}
impl Job {
    fn new(worker: &Arc<Worker>, fd: usize, sess: Box<Session>, msg: Vec<u8>, until: Option<Instant>) -> Job {
        let mut held = Mem::default();
        held.input(msg.len());
        let since = Instant::now();
        let ends = limit_of(&msg).and_then(|l| since.checked_add(l));
        Job { worker: worker.clone(), fd, sess, msg, until, packs: None, since, ends, at: crate::work::held_up_at(), _held: held, moving: waits::leave() }
    }
    fn packs(worker: &Arc<Worker>, fd: usize, sess: Box<Session>, reply: Vec<u8>, p: Packs) -> Job {
        Job { packs: Some(p), at: 0, ends: None, ..Job::new(worker, fd, sess, reply, None) }
    }
    /// Closes the connection instead of running its command.
    fn refuse(self) {
        self.worker.inbox.lock().unwrap().push(Back { fd: self.fd, sess: self.sess, out: vec![], lsn: 0, close: true, wrote: false, sleeps: None, owes: None, bulky: None, tail: None });
        self.worker.ring();
    }
}
/// A command that waits on its network thread for a document from a fast disk.
struct Reading {
    job: Job,
    /// Where that will be in memory.
    at: (usize, usize),
    /// Since when it waits, and how often it has had to.
    since: Instant,
    times: u32,
}
/// Longer than this, or more often, it waits on a pool thread.
const PATIENCE: Duration = Duration::from_millis(4);
const READS: u32 = 3;
/// How often a network thread looks for them.
const GLANCE: Duration = Duration::from_micros(25);
/// The time limit a command brings along.
fn limit_of(msg: &[u8]) -> Option<Duration> {
    let body = msg.get(21..).filter(|b| rd32(&msg[12..]) == 2013 && msg[20] == 0 && b.len() > 4)?;
    let n = crate::bson::get(body, b"maxTimeMS")?.as_i64().filter(|n| *n > 0)?;
    // the limit of a getMore is how long it waits for news
    let more = crate::bson::iter(body).next().is_some_and(|e| e.key == b"getMore");
    (!more).then(|| Duration::from_millis(n as u64))
}
/// What other threads see of an event loop.
struct Worker {
    ep: Epoll,
    wake: OwnedFd,
    inbox: Mutex<Vec<Back>>,
    /// New connections, and those another loop hands over to even out the load.
    moved: Mutex<Vec<(usize, Box<Conn>)>>,
    /// Some reply waits for the disk.
    parked: AtomicBool,
    /// Some command waits for news; and whether it has been told that there is some.
    asleep: AtomicBool,
    rung: AtomicBool,
    conns: AtomicUsize,
    /// It is handing writes to the files. When the disk stands still, the last one that began is held up.
    pushes: AtomicBool,
}
impl Worker {
    fn ring(&self) {
        // SAFETY: writes 8 bytes to our own eventfd.
        unsafe { libc::write(self.wake.as_raw_fd(), (&raw const ONE).cast(), 8) };
    }
}
static ONE: u64 = 1;

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    idle: usize,
    threads: usize,
    /// Commands that show or end others, while all threads are taken.
    urgent: VecDeque<Job>,
    /// Threads for these alone.
    extra: usize,
    /// A new thread is on its way. When it has its first command it starts the next one, if that is needed: with many busy
    /// threads this can take long, and a network thread should not have to do it for a hundred commands in a row.
    starting: bool,
    /// How many commands threads have, or will get next, that wait for the same collection; and those beyond AT_ONE.
    /// They would only wait there too, and nobody could do anything else.
    at: HashMap<u32, usize>,
    later: VecDeque<Job>,
    /// A thread waits to tell those whose time is over before they get a thread.
    watched: bool,
}
impl Queue {
    /// Takes out the first command whose time is over. Otherwise says when that will be so for the next one.
    fn over(&mut self) -> Result<Job, Option<Instant>> {
        let now = Instant::now();
        let late = |j: &Job| j.ends.is_some_and(|e| e <= now);
        if let Some(i) = self.later.iter().position(late) {
            let mut j = self.later.remove(i).unwrap();
            j.at = 0;
            return Ok(j);
        }
        if let Some(i) = self.jobs.iter().position(late) {
            return Ok(self.jobs.remove(i).unwrap());
        }
        Err(self.jobs.iter().chain(&self.later).filter_map(|j| j.ends).min())
    }
    /// Takes in a command. False: it has to wait for others at the same collection. `released`: others that waited for that
    /// are to run now too, so one thread is not enough to wake.
    fn add(&mut self, j: Job, first: bool, released: &mut bool) -> bool {
        if crate::work::claims() {
            *released = !self.later.is_empty();
            // they may wait for a transaction, whose next command may be among those
            for j in std::mem::take(&mut self.later) {
                *self.at.entry(j.at).or_default() += 1;
                self.jobs.push_back(j);
            }
        } else if j.at != 0 && self.at.get(&j.at).is_some_and(|n| *n >= AT_ONE) {
            self.later.push_back(j);
            return false;
        }
        if j.at != 0 {
            *self.at.entry(j.at).or_default() += 1;
        }
        if first { self.jobs.push_front(j) } else { self.jobs.push_back(j) }
        true
    }
    /// One at that collection is done. Returns the next for the same thread.
    fn next(&mut self, at: u32) -> Option<Job> {
        if at == 0 {
            return None;
        }
        let j = self.later.iter().position(|j| j.at == at).and_then(|i| self.later.remove(i));
        if j.is_none()
            && let Some(n) = self.at.get_mut(&at)
        {
            *n -= 1;
            if *n == 0 {
                self.at.remove(&at);
            }
        }
        j
    }
    /// Is another thread to be started?
    fn short(&self) -> bool {
        !self.starting && self.jobs.len() > self.idle && self.threads < Pool::most()
    }
    fn starts(&mut self) {
        self.starting = true;
        self.threads += 1;
    }
    /// Lets the network threads know whether a command that comes now would have to wait for a thread.
    fn tell(&self) {
        crate::work::taken(self.jobs.len() >= self.idle && self.threads >= Pool::most());
    }
}
thread_local! {
    /// The collection for which the running command has one of the places (AT_ONE).
    static PLACE: Cell<u32> = const { Cell::new(0) };
}
/// Lets go of a place at a collection.
static LEAVE: OnceLock<Box<dyn Fn(u32) + Send + Sync>> = OnceLock::new();
/// The running command got into its collection and has worked for a while, so its place goes to the next one: slow reports would keep
/// those who want to write waiting for as long as they run.
pub fn settled() {
    let at = PLACE.replace(0);
    if at != 0
        && let Some(f) = LEAVE.get()
    {
        f(at);
    }
}
#[derive(Default)]
struct Pool {
    queue: Mutex<Queue>,
    more: Condvar,
    /// For the thread that watches the time of those who wait.
    news: Condvar,
}
impl Pool {
    /// How many threads there may be.
    fn most() -> usize {
        if crate::mesh::part() == Part::None && !crate::work::claims() { MAX_POOL } else { MAX_WAITERS }
    }
    fn give(self: &Arc<Pool>, srv: &Arc<Server>, j: Job) {
        let urgent = crate::work::is_urgent();
        let mut g = self.queue.lock().unwrap();
        let extra = urgent && g.idle == 0 && g.threads >= Pool::most();
        if extra {
            g.urgent.push_back(j);
            if g.extra >= MAX_EXTRA {
                return; // they take it next
            }
            g.extra += 1;
            drop(g);
            return self.start(srv, true);
        }
        let ends = j.ends.is_some();
        let mut released = false;
        let waits = !g.add(j, urgent, &mut released);
        g.tell();
        if released {
            self.more.notify_all();
        }
        if ends && (waits || g.jobs.len() > g.idle) {
            if g.watched {
                self.news.notify_one();
            } else {
                let (p, s) = (self.clone(), srv.clone());
                g.watched = std::thread::Builder::new().name("late".into()).stack_size(STACK).spawn(move || p.watch(&s)).is_ok();
            }
        }
        if waits {
            return;
        }
        if !g.short() {
            self.more.notify_one();
            return;
        }
        g.starts();
        drop(g);
        self.start(srv, false);
    }
    /// See `settled`.
    fn leave(self: &Arc<Pool>, srv: &Arc<Server>, at: u32) {
        let mut g = self.queue.lock().unwrap();
        let Some(j) = g.next(at) else { return };
        g.jobs.push_front(j);
        if g.short() {
            g.starts();
            drop(g);
            self.start(srv, false);
        } else {
            self.more.notify_one();
        }
    }
    fn hire(self: &Arc<Pool>, srv: &Arc<Server>, extra: bool) -> io::Result<()> {
        let (p, s) = (self.clone(), srv.clone());
        std::thread::Builder::new().name("pool".into()).stack_size(STACK).spawn(move || if extra { p.run_urgent(&s) } else { p.run(&s) }).map(|_| ())
    }
    /// Starts a thread that the queue has counted already.
    fn start(self: &Arc<Pool>, srv: &Arc<Server>, extra: bool) {
        let Err(e) = self.hire(srv, extra) else { return };
        // another thread gets to it, if there is one
        let mut g = self.queue.lock().unwrap();
        let left = if extra {
            g.extra -= 1;
            if g.extra == 0 { std::mem::take(&mut g.urgent) } else { VecDeque::new() }
        } else {
            g.threads -= 1;
            g.starting = false;
            if g.threads == 0 {
                g.at.clear();
                let mut all = std::mem::take(&mut g.jobs);
                all.append(&mut g.later);
                all
            } else {
                VecDeque::new()
            }
        };
        drop(g);
        if !left.is_empty() {
            crate::server::say('E', "NETWORK", &format!("closing {} connections: no thread can be started for their commands: {e}", left.len()));
            left.into_iter().for_each(Job::refuse);
        }
    }
    /// Answers those whose time ends while they wait for a thread.
    fn watch(self: &Arc<Pool>, srv: &Arc<Server>) {
        let _vital = Vital("late");
        let stats = srv.thread_stats();
        let mut g = self.queue.lock().unwrap();
        loop {
            match g.over() {
                Ok(j) => {
                    drop(g);
                    let at = j.at;
                    Pool::work(srv, &stats, j);
                    g = self.queue.lock().unwrap();
                    if let Some(j) = g.next(at) {
                        g.jobs.push_front(j);
                        self.more.notify_one();
                    }
                }
                Err(Some(t)) => g = self.news.wait_timeout(g, t.saturating_duration_since(Instant::now())).unwrap().0,
                Err(None) => break,
            }
        }
        g.watched = false;
        drop(g);
        srv.retire(&stats);
    }
    fn run_urgent(&self, srv: &Arc<Server>) {
        let _vital = Vital("pool");
        let stats = srv.thread_stats();
        loop {
            let mut g = self.queue.lock().unwrap();
            let Some(j) = g.urgent.pop_front() else {
                g.extra -= 1;
                break;
            };
            drop(g);
            Pool::work(srv, &stats, j);
        }
        srv.retire(&stats);
    }
    fn run(self: &Arc<Pool>, srv: &Arc<Server>) {
        let _vital = Vital("pool");
        // The network threads answer everyone else meanwhile, so they come first when there are too few processors.
        // SAFETY: a plain call; 0 is this thread.
        unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, NICE) };
        crate::turns::play();
        let stats = srv.thread_stats();
        self.queue.lock().unwrap().starting = false;
        loop {
            let short;
            let job = {
                let mut g = self.queue.lock().unwrap();
                g.idle += 1;
                g.tell();
                let wait = |g, s| self.more.wait_timeout_while(g, Duration::from_secs(s), |g: &mut Queue| g.jobs.is_empty()).unwrap().0;
                let mut g = wait(g, 1);
                if g.jobs.is_empty() {
                    if crate::work::was_big() {
                        g.idle -= 1;
                        drop(g);
                        trim();
                        g = self.queue.lock().unwrap();
                        g.idle += 1;
                    }
                    g = wait(g, 9);
                }
                g.idle -= 1;
                match g.jobs.pop_front() {
                    Some(j) => {
                        g.tell();
                        short = g.short();
                        if short {
                            g.starts();
                        }
                        j
                    }
                    // the last one stays: there may be no memory for another when a command needs it
                    None if g.threads == 1 => continue,
                    None => {
                        g.threads -= 1;
                        break;
                    }
                }
            };
            if short {
                self.start(srv, false);
            }
            let mut next = Some(job);
            while let Some(job) = next {
                PLACE.set(job.at);
                Pool::work(srv, &stats, job);
                let at = PLACE.replace(0);
                next = if at == 0 { None } else { self.queue.lock().unwrap().next(at) };
            }
        }
        srv.retire(&stats);
        trim();
    }
    fn work(srv: &Arc<Server>, stats: &Stats, job: Job) {
        let Job { worker, fd, mut sess, mut msg, until, packs, since, ends: _, at: _, _held, moving } = job;
        let mut out = vec![];
        moving.arrive();
        crate::work::since(Some(since));
        _ = crate::work::has_written();
        let r = if let Some(p) = packs {
            waits::over();
            p.tail.into_iter().for_each(waits::set_tail);
            if p.wrote {
                crate::work::wrote();
            }
            pack(p.kind, 0, &mut msg);
            std::mem::swap(&mut msg, &mut out);
            crate::spare::put(std::mem::take(&mut msg));
            Outcome::Done(p.lsn)
        } else {
            handle(srv, &mut sess, stats, &msg, true, until, &mut out)
        };
        crate::work::since(None);
        worker.inbox.lock().unwrap().push(Back::of(srv, fd, sess, msg, r, out));
        worker.ring();
    }
}
impl Back {
    /// What has come of a command.
    fn of(srv: &Arc<Server>, fd: usize, sess: Box<Session>, msg: Vec<u8>, r: Outcome, out: Vec<u8>) -> Back {
        let (mut lsn, mut close, mut sleeps, mut owes) = (0, false, None, None);
        match r {
            Outcome::Done(l) => lsn = l,
            Outcome::Owes(l, w) => (lsn, owes) = (l, Some(w)),
            Outcome::Later(until, news) => sleeps = Some(Sleep::new(srv, msg, until, news)),
            _ => close = true,
        }
        let wrote = crate::work::has_written();
        lsn = written_up_to(&srv.db.log, wrote, lsn);
        Back { fd, sess, out, lsn, close, wrote, sleeps, owes, bulky: crate::work::handed(), tail: waits::tail() }
    }
}
/// What the reply of a command that has just run waits for: while the disk is slow, a write waits for all that has been written.
fn written_up_to(log: &crate::log::Log, wrote: bool, lsn: u64) -> u64 {
    if wrote && log.lags() { lsn.max(log.written()) } else { lsn }
}
/// Gives memory that big queries used back to the system.
pub fn trim() {
    let _work = waits::work(waits::Work::Trim);
    // SAFETY: a plain call.
    unsafe { libc::malloc_trim(0) };
}

fn would_block(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
}
/// One read(2) of up to want bytes appended to a vector's spare capacity.
fn read_spare(sock: &TcpStream, v: &mut Vec<u8>, want: usize) -> io::Result<usize> {
    v.reserve(want);
    // SAFETY: the spare capacity holds want bytes and only the bytes read are marked initialised.
    unsafe {
        let n = libc::read(sock.as_raw_fd(), v.as_mut_ptr().add(v.len()).cast(), want);
        if n < 0 {
            return Err(io::Error::last_os_error());
        }
        v.set_len(v.len() + n as usize);
        Ok(n as usize)
    }
}

/// Connections a loop may have to look out for messages instead of sleeping, and for how long it does.
const FEW: usize = 4;
const LINGER: Duration = Duration::from_micros(50);
/// How long the commands of one client may take in a row.
const TURN: Duration = Duration::from_millis(1);
/// A flush that takes longer is not for a network thread, for a while.
const SLOW: Duration = Duration::from_millis(2);
const REST: Duration = Duration::from_secs(1);
/// One event loop with its connections.
struct Loop {
    me: Arc<Worker>,
    /// Its number, and by what the loops take turns.
    at: usize,
    baton: Arc<Baton>,
    srv: Arc<Server>,
    pool: Arc<Pool>,
    stats: Arc<Stats>,
    conns: Vec<Option<Box<Conn>>>, // by file descriptor
    rbuf: Vec<u8>,
    out: Vec<u8>,
    /// Replies in `out` to send at the end of the round: connection, start, end, whether they tell of a change.
    sends: Vec<(usize, usize, usize, bool)>,
    parked: Vec<usize>,
    reads: Vec<Reading>,
    /// Connections whose command waits for news. None of them looks again by itself before `next`.
    asleep: Vec<usize>,
    next: Instant,
    /// How many more look again on pool threads, and how often there has been news.
    away: usize,
    news: u64,
    /// Those for which only news of the replica set counts, as a rule one for each client. They are left alone until the
    /// server's `turn` is another, or the first one's time is up.
    calm: Vec<usize>,
    turn: u64,
    first: Instant,
    /// Connections whose reply waits for other members.
    owed: Vec<usize>,
    /// Those with more to do that have had their turn.
    ready: Vec<usize>,
    all: Vec<Arc<Worker>>,
    rounds: u32,
    /// Times in a row that looking for the next message before sleeping was in vain.
    vain: u32,
    /// This thread leaves flushing to the other one until then, because the disk was slow.
    slow: Option<Instant>,
}
/// Flushes for one of few connections. Waking the thread that does it for many costs a client that writes alone more than it
/// gains. The others wait meanwhile, so a slow disk is left to that thread.
fn sync_alone(log: &crate::log::Log, slow: &mut Option<Instant>) {
    let t = Instant::now();
    if slow.is_none_or(|s| s <= t) {
        log.sync_soon(SLOW);
        waits::waited(Why::Disk, t, waits::tail().as_ref(), true);
        *slow = (t.elapsed() > SLOW).then(|| t + REST);
    }
}
/// Moves what this round still holds back for a connection (`sends`, see Loop) to the end of its own output. Whoever adds to that
/// output, or sends it, has to do this first: a later reply would overtake these otherwise, and drain() would forget them.
fn queue_held(sends: &mut Vec<(usize, usize, usize, bool)>, out: &[u8], c: &mut Conn, fd: usize) {
    sends.retain(|&(to, a, b, wrote)| {
        if to == fd {
            c.out.extend_from_slice(&out[a..b]);
            c.wrote |= wrote;
        }
        to != fd
    });
}
/// What handling a connection's input led to.
enum Next {
    Go,
    Close,
}
impl Loop {
    fn close(&mut self, fd: usize) {
        let Some(c) = &mut self.conns[fd] else { return };
        if c.sess.is_none() {
            // its command is still running: the descriptor must stay ours until that is over
            c.dead = true;
            c.gone.store(true, Relaxed);
            (c.out, c.sent) = (Vec::new(), 0);
            c.held.done();
            let _ = self.me.ep.ctl(libc::EPOLL_CTL_DEL, fd as RawFd, 0, 0);
            return;
        }
        if let Line::Tls(s) = &mut c.line {
            s.bye(&c.sock);
        }
        self.srv.clients.lock().unwrap().remove(&c.sess.as_ref().unwrap().id);
        self.conns[fd] = None;
        self.parked.retain(|p| *p != fd);
        self.asleep.retain(|p| *p != fd);
        let n = self.owed.len();
        self.owed.retain(|p| *p != fd);
        self.srv.asleep.fetch_sub(n - self.owed.len(), SeqCst);
        self.calm.retain(|p| *p != fd);
        self.srv.conns.fetch_sub(1, Relaxed);
        self.me.conns.fetch_sub(1, Relaxed);
    }
    fn events(&mut self, fd: usize, ev: i32) {
        if self.me.ep.ctl(libc::EPOLL_CTL_MOD, fd as RawFd, ev, fd as u64).is_err() {
            self.close(fd);
        }
    }
    /// Lets a command wait for news. `seen`: the count of news before it looked, if it was to be told of any since.
    fn sleep(&mut self, fd: usize, mut s: Box<Sleep>, seen: Option<u64>) {
        if seen != Some(if s.calm() { self.turn } else { self.news }) {
            s.look = Instant::now(); // there may have been some since. (ringing would send others to look too, and theirs this one again)
        }
        self.rest(fd, s.look, s.calm());
        if !s.calm() {
            self.me.asleep.store(true, SeqCst);
        }
        self.conns[fd].as_mut().unwrap().sleeps = Some(s);
    }
    fn rest(&mut self, fd: usize, look: Instant, calm: bool) {
        let (list, first) = if calm { (&mut self.calm, &mut self.first) } else { (&mut self.asleep, &mut self.next) };
        *first = if list.is_empty() { look } else { look.min(*first) };
        list.push(fd);
    }
    /// Keeps the reply just added to a connection's output until other members have its write. `by`: how far that moved it.
    fn owe(&mut self, fd: usize, mut w: Box<Owed>, by: isize) {
        (w.at, w.doc) = (w.at.wrapping_add_signed(by), w.doc.wrapping_add_signed(by));
        self.conns[fd].as_mut().unwrap().owes = Some(w);
        self.owed.push(fd);
        self.me.asleep.store(true, SeqCst);
        self.srv.asleep.fetch_add(1, SeqCst);
        self.me.rung.store(true, SeqCst); // it may be there by now
    }
    /// Lets go the replies whose writes have got as far as asked, or no longer can.
    fn settle(&mut self, all: bool) {
        let now = Instant::now();
        for fd in std::mem::take(&mut self.owed) {
            let Some(c) = &mut self.conns[fd] else { continue };
            let Some(w) = c.owes.take() else { continue };
            let late = w.until.is_some_and(|t| t <= now);
            let r = if all || late { self.srv.repl.as_ref().unwrap().settled(&self.srv, &w) } else { None };
            match r {
                None if self.srv.db.log.gone() => w.fail(&self.srv.db.log.lost(), &mut c.out),
                None if !late => {
                    c.owes = Some(w);
                    self.owed.push(fd);
                    continue;
                }
                None => w.fail(&Err { code: 64, msg: "waiting for replication timed out".into(), extra: vec![] }, &mut c.out),
                Some(Err(e)) => w.fail(&e, &mut c.out),
                Some(Ok(())) => {}
            }
            waits::waited(Why::Members, w.since, w.tail.as_ref(), true);
            self.srv.asleep.fetch_sub(1, SeqCst);
            if c.wait == 0 {
                self.drain(fd);
            }
        }
    }
    /// Handles whole messages in p until one leaves for the pool. Returns the bytes used.
    fn consume(&mut self, fd: usize, p: &[u8]) -> (usize, Next) {
        let mut used = 0;
        let start = self.out.len();
        let mut wait = 0;
        let (mut owes, mut sleeps) = (None, None);
        _ = crate::work::has_written();
        let alone = self.me.conns.load(Relaxed) <= 1;
        let c = self.conns[fd].as_mut().unwrap();
        let (mut n, mut began, mut wrote) = (0, None, false);
        while p.len() - used >= 16 {
            let len = rd32(&p[used..]) as usize;
            if !(16..=c.most(&self.srv)).contains(&len) {
                return (used, Next::Close);
            }
            let Some(m) = p.get(used..used + len) else { break };
            if self.out.len() - start > BACKLOG {
                break; // the rest waits in c.input until these replies are gone
            }
            // a client that sends many commands in one go must not keep the others waiting
            n += 1;
            if n % 8 == 2 && !alone && began.get_or_insert_with(Instant::now).elapsed() > TURN {
                c.turned = true;
                self.ready.push(fd);
                break;
            }
            used += len;
            let mut sess = c.sess.take().unwrap();
            let mut mark = self.out.len();
            crate::work::allow(alone);
            crate::work::from(fd);
            crate::log::missed();
            let mut r = handle(&self.srv, &mut sess, &self.stats, m, false, None, &mut self.out);
            crate::work::paid(matches!(r, Outcome::Offload));
            let mut more = None;
            while let (Outcome::Done(_), Some(m)) = (&r, sess.next.take()) {
                mark = self.out.len();
                r = handle(&self.srv, &mut sess, &self.stats, &m, false, None, &mut self.out);
                more = Some(m);
            }
            let m = more.as_deref().unwrap_or(m);
            match r {
                Outcome::Done(lsn) => {
                    c.sess = Some(sess);
                    wait = wait.max(lsn);
                }
                Outcome::Owes(lsn, w) => {
                    c.sess = Some(sess);
                    wait = wait.max(lsn);
                    owes = Some(w);
                    break;
                }
                Outcome::Offload => {
                    let job = Job::new(&self.me, fd, sess, m.to_vec(), None);
                    match crate::log::missed() {
                        Some(at) => self.reads.push(Reading { job, at, since: Instant::now(), times: 1 }),
                        None => self.pool.give(&self.srv, job),
                    }
                    break;
                }
                Outcome::Packs(lsn, kind) => {
                    wrote = crate::work::has_written();
                    self.pool.give(&self.srv, Job::packs(&self.me, fd, sess, self.out.split_off(mark), Packs { kind, lsn, wrote, tail: waits::tail() }));
                    break;
                }
                Outcome::Later(until, news) => {
                    c.sess = Some(sess);
                    sleeps = Some(Sleep::new(&self.srv, m.to_vec(), until, news));
                    break;
                }
                Outcome::Close => {
                    c.sess = Some(sess);
                    return (used, Next::Close);
                }
            }
        }
        if self.out.len() > start {
            wrote |= crate::work::has_written();
            wait = written_up_to(&self.srv.db.log, wrote, wait);
            if wait > self.srv.db.log.synced() && self.srv.repl.is_none() && self.me.conns.load(Relaxed) <= FEW && self.parked.is_empty() {
                sync_alone(&self.srv.db.log, &mut self.slow);
            }
            let late = wait > self.srv.db.log.synced();
            if late || owes.is_some() {
                // one that has had its turn may have replies from before in this round
                queue_held(&mut self.sends, &self.out[..start], c, fd);
                let by = c.out.len() as isize - start as isize;
                c.out.extend_from_slice(&self.out[start..]);
                self.out.truncate(start);
                if late {
                    c.wait = wait;
                    c.park(waits::tail());
                    self.parked.push(fd);
                    self.srv.db.log.ask_sync(wait);
                }
                if let Some(w) = owes {
                    self.owe(fd, w, by);
                }
            } else {
                self.sends.push((fd, start, self.out.len(), wrote));
            }
        }
        if let Some(s) = sleeps {
            let seen = s.calm().then_some(self.turn); // if it is another by now, that shows this round
            self.sleep(fd, s, seen);
        }
        (used, Next::Go)
    }
    /// Few clients that wait for each answer send the next message at once. Seeing it without having slept saves much of
    /// its time, but costs that of a processor: it is only done while it helps.
    fn linger(&mut self, evs: &mut [libc::epoll_event]) -> usize {
        if !self.ready.is_empty() || !self.reads.is_empty() || self.me.conns.load(Relaxed) > FEW || self.rounds == 0 || self.vain >= 3 && self.rounds % 64 != 0 || !self.baton.alone(self.at) {
            return 0;
        }
        let t = Instant::now();
        while t.elapsed() < LINGER {
            if let Ok(r) = self.me.ep.wait(evs, 0)
                && !r.is_empty()
            {
                self.vain = 0;
                return r.len();
            }
        }
        self.vain += 1;
        0
    }
    /// Another loop that has something to do.
    fn pending(&self) -> Option<usize> {
        let n = self.all.len();
        let mut fds: Vec<_> = (1..n).map(|i| libc::pollfd { fd: self.all[(self.at + i) % n].ep.0.as_raw_fd(), events: libc::POLLIN, revents: 0 }).collect();
        // SAFETY: a plain system call that does not wait, on descriptors that live as long as the loops.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 0) };
        fds.iter().position(|f| f.revents != 0).map(|i| (self.at + 1 + i) % n)
    }
    fn read(&mut self, fd: usize) -> Next {
        let c = self.conns[fd].as_mut().unwrap();
        if !matches!(c.line, Line::Plain) {
            let mut input = std::mem::take(&mut c.input);
            let r = c.take(&self.srv, &mut self.rbuf, &mut input);
            c.input = input;
            return match r {
                Ok(true) if c.unsent() => {
                    // the handshake waits for the socket
                    c.muted = true;
                    self.events(fd, libc::EPOLLOUT);
                    Next::Go
                }
                Ok(true) => self.again(fd),
                Err(e) if would_block(&e) => Next::Go,
                _ => Next::Close,
            };
        }
        if c.input.is_empty() {
            // common case: parse straight from the shared buffer
            let mut buf = std::mem::take(&mut self.rbuf);
            let r = c.sock.read(&mut buf);
            let next = match r {
                Ok(0) => Next::Close,
                Ok(n) => {
                    let (used, next) = self.consume(fd, &buf[..n]);
                    match &mut self.conns[fd] {
                        Some(c) if used < n => {
                            c.input.extend_from_slice(&buf[used..n]);
                            if c.counted() { next } else { Next::Close }
                        }
                        _ => next,
                    }
                }
                Err(e) if would_block(&e) => Next::Go,
                Err(_) => Next::Close,
            };
            self.rbuf = buf;
            return next;
        }
        let mut want = 65536;
        if c.input.len() >= 4 {
            let len = rd32(&c.input) as usize;
            if !(16..=c.most(&self.srv)).contains(&len) {
                return Next::Close;
            }
            want = want.max(len.saturating_sub(c.input.len()));
        }
        match read_spare(&c.sock, &mut c.input, want) {
            Ok(0) => return Next::Close,
            Ok(_) => {}
            Err(e) => return if would_block(&e) { Next::Go } else { Next::Close },
        }
        self.again(fd)
    }
    /// Handles input that was already read.
    fn again(&mut self, fd: usize) -> Next {
        let c = self.conns[fd].as_mut().unwrap();
        let input = std::mem::take(&mut c.input);
        if input.len() >= 16
            && rd32(&input) as usize == input.len()
            && c.sess.is_some()
            && rd32(&input[12..]) == 2013
            && crate::cmd::large(&input)
        {
            // goes as it is: with little memory there is no room for a copy of it
            let sess = c.sess.take().unwrap();
            crate::work::allow(self.me.conns.load(Relaxed) <= 1);
            self.pool.give(&self.srv, Job::new(&self.me, fd, sess, input, None));
            self.conns[fd].as_mut().unwrap().counted();
            return Next::Go;
        }
        let (used, next) = self.consume(fd, &input);
        let c = self.conns[fd].as_mut().unwrap();
        if used < input.len() {
            c.input = input;
            c.input.drain(..used);
        }
        if c.counted() { next } else { Next::Close }
    }
    /// Hands all writes to the files before anyone is told of them. False: the disk stands still. Then the replies to writes
    /// have to wait, but not the others.
    fn push(&self) -> bool {
        let log = &self.srv.db.log;
        if log.all_pushed() {
            return true;
        }
        self.me.pushes.store(true, Relaxed);
        let done = log.push_soon();
        self.me.pushes.store(false, Relaxed);
        done
    }
    /// Keeps a connection's replies until the disk has all that has been written.
    fn park(&mut self, fd: usize) {
        let log = &self.srv.db.log;
        let upto = log.written();
        self.conns[fd].as_mut().unwrap().wait = upto;
        self.parked.push(fd);
        log.ask_sync(upto);
    }
    /// Sends what is ready, and once all has gone takes up the connection's waiting input.
    fn drain(&mut self, fd: usize) {
        let mut sent = 0;
        loop {
            let pushed = self.push();
            let Some(c) = &mut self.conns[fd] else { return };
            if c.owes.is_some() {
                return; // settle() goes on from here
            }
            if c.wrote && !pushed {
                return self.park(fd);
            }
            c.wrote = false;
            while c.sent < c.out.len() || c.unsent() {
                let out = std::mem::take(&mut c.out);
                // while the socket has room this goes on in the next round; without, the client is slow
                let pause = sent >= PIECE && c.roomy();
                let r = if pause { Err(ErrorKind::WouldBlock.into()) } else { c.send(&out[c.sent..out.len().min(c.sent + PIECE)]) };
                c.out = out;
                match r {
                    Ok(n) => {
                        c.sent += n;
                        sent += n;
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) if would_block(&e) => {
                        c.muted = true; // wants its reading switched on again afterwards
                        if !pause {
                            c.bulky = None; // others need not wait for a slow client
                            c.held.keep(&c.sock, c.out.capacity());
                        }
                        return self.events(fd, libc::EPOLLOUT);
                    }
                    Err(_) => return self.close(fd),
                }
            }
            crate::spare::put(std::mem::take(&mut c.out));
            c.sent = 0;
            c.bulky = None;
            c.held.done();
            if c.muted {
                c.muted = false;
                self.events(fd, libc::EPOLLIN);
            }
            let Some(c) = &self.conns[fd] else { return };
            if c.turned || c.input.len() < 16 || c.sess.is_none() || c.sleeps.is_some() || c.input.len() < rd32(&c.input) as usize {
                return;
            }
            let mark = self.out.len();
            if let Next::Close = self.again(fd) {
                return self.close(fd);
            }
            // its reply goes out right here, in order
            self.sends.retain(|s| s.0 != fd);
            let c = self.conns[fd].as_mut().unwrap();
            if self.out.len() > mark {
                c.out.extend_from_slice(&self.out[mark..]);
                self.out.truncate(mark);
                c.wrote = true; // or maybe not, which only matters while the disk stands still
            }
            if c.wait > 0 || c.owes.is_some() || c.sess.is_none() && c.out.is_empty() {
                return;
            }
        }
    }
    fn event(&mut self, fd: usize, ev: i32) {
        // closed earlier in the same round
        let Some(Some(c)) = self.conns.get_mut(fd) else { return };
        // an encrypted goodbye comes before the end of the stream, so that left() does not see the end: this does
        if ev & (libc::EPOLLHUP | libc::EPOLLERR) != 0 || ev & libc::EPOLLRDHUP != 0 && (c.sess.is_none() || c.sleeps.is_some()) {
            return self.close(fd);
        }
        // this event may be older than a reply that has begun to wait for the socket in the same round: it has to go on waiting
        let out = if c.wait == 0 && c.owes.is_none() && (!c.out.is_empty() || c.unsent()) { libc::EPOLLOUT } else { 0 };
        if ev & libc::EPOLLRDHUP != 0 && c.busy() {
            return self.events(fd, out);
        }
        if ev & libc::EPOLLOUT != 0 {
            return self.drain(fd);
        }
        if c.turned {
            return; // first what it has sent before
        }
        if c.busy() {
            let runs = c.sess.is_none() || c.sleeps.is_some();
            if runs && c.left() {
                return self.close(fd);
            }
            // it sends on without waiting for replies: read that later
            c.muted = true;
            let ev = if runs && (c.sleeps.is_some() || !matches!(c.line, Line::Plain)) { libc::EPOLLRDHUP } else { 0 };
            return self.events(fd, ev | out);
        }
        if let Next::Close = self.read(fd) {
            self.close(fd);
        }
    }
    /// Takes in finished pool commands and lets go replies whose data is now on disk.
    fn woken(&mut self) {
        let mut n = 0u64;
        // SAFETY: reads 8 bytes from our own eventfd.
        unsafe { libc::read(self.me.wake.as_raw_fd(), (&raw mut n).cast(), 8) };
        let moved = std::mem::take(&mut *self.me.moved.lock().unwrap());
        for (fd, c) in moved {
            if self.conns.len() <= fd {
                self.conns.resize_with(fd + 1, || None);
            }
            self.conns[fd] = Some(c);
            if self.me.ep.ctl(libc::EPOLL_CTL_ADD, fd as RawFd, libc::EPOLLIN, fd as u64).is_err() {
                self.close(fd);
            }
        }
        let back = std::mem::take(&mut *self.me.inbox.lock().unwrap());
        back.into_iter().for_each(|b| self.land(b));
        self.unpark();
    }
    /// Goes on with the commands whose documents have come from the disk.
    fn arrived(&mut self) {
        for mut w in std::mem::take(&mut self.reads) {
            let took = w.since.elapsed();
            let late = took > PATIENCE;
            if !late && !crate::log::in_memory(w.at.0, w.at.1) {
                self.reads.push(w);
                continue;
            }
            crate::log::paced(took);
            w.job.moving.waited(Why::Read);
            if late {
                self.pool.give(&self.srv, w.job);
                continue;
            }
            let mut out = vec![];
            std::mem::replace(&mut w.job.moving, waits::leave()).arrive();
            crate::work::allow(false);
            crate::work::since(Some(w.job.since));
            _ = crate::work::has_written();
            crate::log::missed();
            let r = handle(&self.srv, &mut w.job.sess, &self.stats, &w.job.msg, false, w.job.until, &mut out);
            crate::work::since(None);
            crate::work::paid(matches!(r, Outcome::Offload));
            let Job { fd, sess, msg, .. } = match r {
                Outcome::Offload => {
                    w.job.moving = waits::leave();
                    w.job.at = crate::work::held_up_at();
                    match crate::log::missed().filter(|_| w.times < READS) {
                        Some(at) => self.reads.push(Reading { at, since: Instant::now(), times: w.times + 1, ..w }),
                        None => self.pool.give(&self.srv, w.job),
                    }
                    continue;
                }
                _ => w.job,
            };
            match r {
                Outcome::Packs(lsn, kind) => self.pool.give(&self.srv, Job::packs(&self.me, fd, sess, out, Packs { kind, lsn, wrote: crate::work::has_written(), tail: waits::tail() })),
                r => self.land(Back::of(&self.srv, fd, sess, msg, r, out)),
            }
        }
    }
    /// Takes in one finished command.
    fn land(&mut self, b: Back) {
            let c = self.conns[b.fd].as_mut().unwrap();
            c.has(b.sess);
            c.bulky = b.bulky;
            let was = c.sleeps.take();
            self.away -= was.is_some() as usize;
            let held = was.as_ref().and_then(|w| w.held);
            if let Some(mut s) = b.sleeps.filter(|_| !b.close && !c.dead) {
                s.held = held.or(s.held);
                self.sleep(b.fd, s, was.map(|w| w.seen));
                return;
            }
            waits::released(&held);
            if b.close || c.dead {
                self.close(b.fd);
                return;
            }
            queue_held(&mut self.sends, &self.out, c, b.fd);
            let by = c.out.len() as isize;
            c.reply(b.out);
            c.wrote |= b.wrote;
            if c.wait == 0 && b.lsn > self.srv.db.log.synced() {
                self.parked.push(b.fd);
                c.park(b.tail);
                self.srv.db.log.ask_sync(b.lsn);
            }
            c.wait = c.wait.max(if b.lsn > self.srv.db.log.synced() { b.lsn } else { 0 });
            let go = c.wait == 0;
            if let Some(w) = b.owes {
                self.owe(b.fd, w, by);
            } else if go {
                self.drain(b.fd);
            }
    }
    /// Runs commands that wait for news once more: those that it may concern if there is any, or else those whose time is up.
    fn look_again(&mut self, all: bool, calm: bool) {
        let now = Instant::now();
        let mut list = std::mem::take(if calm { &mut self.calm } else { &mut self.asleep });
        let srv = self.srv.clone();
        let mut heard = None;
        list.retain(|&fd| {
            let Some(s) = self.conns[fd].as_ref().and_then(|c| c.sleeps.as_ref()) else { return false };
            let go = s.look <= now
                || all
                    && match &s.news {
                        News::Of(w) => heard.get_or_insert_with(|| srv.news.open(&srv.db)).concerns(w),
                        _ => true,
                    };
            let (look, calm) = (s.look, s.calm());
            if !go {
                self.rest(fd, look, calm);
            }
            go
        });
        drop(heard);
        for fd in list {
            let Some(c) = &mut self.conns[fd] else { continue };
            let Some(mut s) = c.sleeps.take() else { continue }; // it counts as waiting until the command sleeps again
            let (m, until, held) = (std::mem::take(&mut s.msg), s.until, s.held);
            waits::resume(&held);
            let mut sess = c.sess.take().unwrap();
            let mut out = vec![];
            crate::work::allow(false);
            _ = crate::work::has_written();
            let r = handle(&self.srv, &mut sess, &self.stats, &m, false, Some(until), &mut out);
            let wrote = crate::work::has_written();
            crate::work::paid(matches!(r, Outcome::Offload));
            if !matches!(r, Outcome::Later(..) | Outcome::Offload) {
                waits::released(&held);
            }
            match r {
                Outcome::Later(until, news) => {
                    c.sess = Some(sess);
                    let mut s = Sleep::new(&srv, m, until, news);
                    s.held = held.or(s.held);
                    let (look, calm) = (s.look, s.calm());
                    c.sleeps = Some(s);
                    self.rest(fd, look, calm);
                    continue;
                }
                Outcome::Offload => {
                    s.seen = if s.calm() { self.turn } else { self.news };
                    c.sleeps = Some(s);
                    self.away += 1;
                    self.pool.give(&self.srv, Job::new(&self.me, fd, sess, m, Some(until)));
                    continue;
                }
                Outcome::Packs(lsn, kind) => self.pool.give(&self.srv, Job::packs(&self.me, fd, sess, out, Packs { kind, lsn, wrote, tail: waits::tail() })),
                Outcome::Close => {
                    c.sess = Some(sess);
                    self.close(fd);
                    continue;
                }
                Outcome::Owes(lsn, w) => {
                    c.sess = Some(sess);
                    queue_held(&mut self.sends, &self.out, c, fd);
                    let by = c.out.len() as isize;
                    c.reply(out);
                    c.wrote |= wrote;
                    let lsn = written_up_to(&self.srv.db.log, wrote, lsn);
                    if lsn > self.srv.db.log.synced() {
                        c.wait = lsn;
                        c.park(waits::tail());
                        self.parked.push(fd);
                        self.srv.db.log.ask_sync(lsn);
                    }
                    self.owe(fd, w, by);
                }
                Outcome::Done(lsn) => {
                    c.has(sess);
                    queue_held(&mut self.sends, &self.out, c, fd);
                    c.reply(out);
                    c.wrote |= wrote;
                    let lsn = written_up_to(&self.srv.db.log, wrote, lsn);
                    if lsn > self.srv.db.log.synced() {
                        c.wait = lsn;
                        c.park(waits::tail());
                        self.parked.push(fd);
                        self.srv.db.log.ask_sync(lsn);
                    }
                }
            }
            if let Some(c) = &self.conns[fd]
                && c.wait == 0
                && c.sess.is_some()
            {
                self.drain(fd);
            }
        }
    }
    /// Milliseconds until the first waiting command's time is up.
    fn patience(&self) -> i32 {
        let calm = (!self.calm.is_empty()).then_some(self.first);
        if self.asleep.is_empty() && self.owed.is_empty() {
            return calm.map_or(-1, |t| t.saturating_duration_since(Instant::now()).as_millis().min(60_000) as i32 + 1);
        }
        if self.me.rung.load(SeqCst) {
            return 0;
        }
        let first = (!self.asleep.is_empty()).then_some(self.next).into_iter().chain(calm).min();
        let owed = self.owed.iter().filter_map(|&fd| self.conns[fd].as_ref()?.owes.as_ref()?.until).min();
        first.into_iter().chain(owed).min().map_or(60_000, |t| t.saturating_duration_since(Instant::now()).as_millis().min(60_000) as i32 + 1)
    }
    /// Hands quiet connections to the loop with the fewest. New ones go there anyway, but when many clients leave and
    /// others come at the same moment, the counts they are placed by are out of date.
    fn balance(&mut self) {
        let to = self.all.iter().min_by_key(|w| w.conns.load(Relaxed)).unwrap().clone();
        let mut n = self.me.conns.load(Relaxed).saturating_sub(to.conns.load(Relaxed)) / 2;
        if n == 0 {
            return;
        }
        for fd in 0..self.conns.len() {
            let Some(c) = self.conns[fd].take_if(|c| c.quiet()) else { continue };
            let _ = self.me.ep.ctl(libc::EPOLL_CTL_DEL, fd as RawFd, 0, 0);
            self.me.conns.fetch_sub(1, Relaxed);
            to.conns.fetch_add(1, Relaxed);
            to.moved.lock().unwrap().push((fd, c));
            n -= 1;
            if n == 0 {
                break;
            }
        }
        to.ring();
    }
    fn unpark(&mut self) {
        if self.parked.is_empty() {
            return;
        }
        let safe = self.srv.db.log.synced();
        if self.srv.db.log.gone() {
            // these writes will not get on disk, and their replies say that they are
            let lost: Vec<usize> = self.parked.iter().copied().filter(|&fd| self.conns[fd].as_ref().is_some_and(|c| c.wait > safe)).collect();
            lost.into_iter().for_each(|fd| self.close(fd));
        }
        let mut go = vec![];
        self.parked.retain(|&fd| match &self.conns[fd] {
            Some(c) if c.wait <= safe => {
                go.push(fd);
                false
            }
            c => c.is_some(),
        });
        for fd in go {
            let c = self.conns[fd].as_mut().unwrap();
            (c.wait, c.wrote) = (0, false);
            if let Some(s) = c.since.take() {
                waits::waited(Why::Disk, s.0, s.1.as_ref(), c.owes.is_none());
            }
            self.drain(fd);
        }
    }
    /// Sends the replies of this round.
    fn flush(&mut self) {
        while !self.sends.is_empty() {
            let pushed = self.push(); // one write for all of them
            for (fd, a, b, wrote) in std::mem::take(&mut self.sends) {
                let Some(c) = self.conns[fd].as_mut() else { continue };
                if wrote && !pushed {
                    c.out.extend_from_slice(&self.out[a..b]);
                    c.wrote = true;
                    if c.wait == 0 {
                        self.park(fd);
                    }
                    continue;
                }
                let w = if c.out.is_empty() {
                    match c.send(&self.out[a..b]) {
                        Ok(w) => w,
                        Err(e) if would_block(&e) => 0,
                        Err(_) => {
                            self.close(fd);
                            continue;
                        }
                    }
                } else {
                    0
                };
                if w < b - a || c.unsent() {
                    crate::spare::room(&mut c.out, b - a - w);
                    c.out.extend_from_slice(&self.out[a + w..b]);
                    c.muted = true;
                    // many clients that do not read must not fill the memory
                    c.held.keep(&c.sock, c.out.capacity());
                    self.events(fd, libc::EPOLLOUT);
                } else if b - a > BACKLOG {
                    self.drain(fd); // messages held back for this reply can go on
                }
            }
        }
        self.out.clear();
        if self.out.capacity() > 4 << 20 {
            crate::spare::put(std::mem::take(&mut self.out));
        }
    }
    fn run(&mut self, listeners: Arc<Vec<TcpListener>>) -> io::Result<()> {
        let _vital = Vital("network");
        let busy = crate::gate::join();
        let mut evs = vec![libc::epoll_event { events: 0, u64: 0 }; 256];
        // SAFETY: a plain call. Its short waits end on time, instead of 50 microseconds late.
        unsafe { libc::prctl(libc::PR_SET_TIMERSLACK, 1) };
        let me = self.me.clone();
        loop {
            let ready = match self.linger(&mut evs) {
                0 => match if self.ready.is_empty() && !self.reads.is_empty() { me.ep.glance(&mut evs, GLANCE) } else { me.ep.wait(&mut evs, if self.ready.is_empty() { self.patience() } else { 0 }) } {
                    Ok(r) => r,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                },
                n => &evs[..n],
            };
            if self.srv.quit.load(Acquire) {
                return Ok(());
            }
            let ready = match ready.len() {
                n if self.baton.take(self.at, || self.pending()) => match me.ep.wait(&mut evs, 0) {
                    Ok(r) => r,
                    Err(_) => &evs[..n],
                },
                _ => ready,
            };
            busy.fetch_add(1, SeqCst);
            let mut greeted = Duration::ZERO;
            for ev in ready {
                let (token, bits) = (ev.u64, ev.events as i32);
                match token {
                    WAKE => self.woken(),
                    LISTENER.. => {
                        // the listener stays ready while still more are waiting
                        let l = &listeners[(token - LISTENER) as usize];
                        _ = (0..ACCEPTS).all(|_| accept(l, &self.all, &self.srv));
                    }
                    fd if self.srv.tls.is_some() && self.conns.get(fd as usize).is_some_and(|c| c.as_ref().is_some_and(|c| c.greets())) => {
                        // after an outage hundreds come back at once: those who are in come first, and the rest is ready again next time
                        if greeted < TURN {
                            let since = Instant::now();
                            self.event(fd as usize, bits);
                            greeted += since.elapsed();
                        }
                    }
                    fd => self.event(fd as usize, bits),
                }
                if self.out.len() > BACKLOG {
                    self.flush();
                }
            }
            if !self.reads.is_empty() {
                self.arrived();
            }
            for fd in std::mem::take(&mut self.ready) {
                let Some(c) = &mut self.conns[fd] else { continue };
                if !std::mem::take(&mut c.turned) {
                    continue;
                }
                // one that is busy goes on when its reply has gone
                if !c.busy() && c.wait == 0 && let Next::Close = self.again(fd) {
                    self.close(fd);
                }
                if self.out.len() > BACKLOG {
                    self.flush();
                }
            }
            if !self.asleep.is_empty() || !self.owed.is_empty() {
                self.flush(); // whoever wrote need not wait for those who hear of it
                let all = me.rung.swap(false, SeqCst);
                self.news += all as u64;
                self.settle(all);
                if all || self.next <= Instant::now() {
                    self.look_again(all, false);
                }
                if self.asleep.is_empty() && self.owed.is_empty() && self.away == 0 {
                    me.asleep.store(false, SeqCst);
                }
            }
            if !self.calm.is_empty() {
                let turn = self.srv.turn.load(SeqCst);
                if turn != self.turn || self.first <= Instant::now() {
                    let all = std::mem::replace(&mut self.turn, turn) != turn;
                    self.look_again(all, true);
                }
            }
            self.flush();
            self.rounds = self.rounds.wrapping_add(1);
            if self.rounds % 64 == 0 {
                self.balance();
            }
            me.parked.store(!self.parked.is_empty(), SeqCst);
            if !self.parked.is_empty() {
                self.unpark(); // the flush may have finished before the flag was up
            }
            busy.fetch_add(1, SeqCst);
            self.baton.give(self.at);
        }
    }
}
fn set(sock: &TcpStream, level: i32, name: i32, v: i32) {
    // SAFETY: v outlives the call. Failing is harmless: these only help to notice clients that vanished.
    unsafe { libc::setsockopt(sock.as_raw_fd(), level, name, (&raw const v).cast(), 4) };
}
/// Takes one new connection. False: there is none, or it failed.
fn accept(l: &TcpListener, all: &[Arc<Worker>], srv: &Server) -> bool {
    let (sock, addr) = match l.accept() {
        Ok(x) => x,
        Err(e) => {
            if !would_block(&e) {
                crate::server::say('W', "NETWORK", &format!("accept: {e}"));
                std::thread::sleep(Duration::from_millis(10)); // out of descriptors, most likely
            }
            return false;
        }
    };
    let n = srv.conns.fetch_add(1, Relaxed) + 1;
    if n > srv.max_conns || sock.set_nonblocking(true).is_err() || sock.set_nodelay(true).is_err() {
        srv.conns.fetch_sub(1, Relaxed);
        srv.refused.fetch_add(1, Relaxed);
        return true; // closes it: descriptors have to be left for the data files
    }
    set(&sock, libc::SOL_SOCKET, libc::SO_KEEPALIVE, 1);
    set(&sock, libc::IPPROTO_TCP, libc::TCP_KEEPIDLE, 120);
    set(&sock, libc::IPPROTO_TCP, libc::TCP_KEEPINTVL, 15);
    set(&sock, libc::IPPROTO_TCP, libc::TCP_KEEPCNT, 5);
    let id = srv.conns_made.fetch_add(1, Relaxed) + 1;
    let gone = Arc::new(AtomicBool::new(false));
    let server = sock.local_addr().map_or(addr.ip(), |a| a.ip()).to_canonical();
    let who = Arc::new(Who { addr: addr.to_string(), about: Default::default() });
    srv.clients.lock().unwrap().insert(id, who.clone());
    let sess = Session {
        id,
        who,
        client: addr.ip().to_canonical(),
        server,
        local: addr.ip().to_canonical().is_loopback(),
        cert: None,
        users: vec![],
        ids: vec![],
        privs: vec![],
        roles: None,
        ver: 0,
        acts: false,
        scram: None,
        gone: gone.clone(),
        apis: 0,
        met: false,
        packs: vec![],
        exhaust: false,
        next: None,
        last: Default::default(),
    };
    let c = Conn { held: Unread::default(), sock, line: Line::New, sess: Some(Box::new(sess)), input: vec![], out: vec![], sent: 0, wait: 0, since: None, muted: false, wrote: false, sleeps: None, owes: None, dead: false, bulky: None, taken: Mem::default(), turned: false, gone };
    let stands = srv.db.log.stands();
    let w = all.iter().min_by_key(|w| (stands && w.pushes.load(Relaxed), w.conns.load(Relaxed))).unwrap();
    w.conns.fetch_add(1, Relaxed);
    w.moved.lock().unwrap().push((c.sock.as_raw_fd() as usize, Box::new(c)));
    w.ring();
    true
}
/// A listening socket with a longer queue than the standard library asks for.
fn listen(addr: SocketAddr) -> io::Result<TcpListener> {
    let l = TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    // SAFETY: listening again only changes the length of the queue.
    unsafe { libc::listen(l.as_raw_fd(), 4096) };
    Ok(l)
}

/// Serves until a shutdown is asked for. `bind` names one or more addresses. `threads` event loops share the connections.
pub fn serve(srv: Arc<Server>, bind: &str, threads: usize, parsed: Vec<u8>) -> io::Result<()> {
    let mut listeners = vec![];
    for a in bind.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        for addr in (a, srv.port).to_socket_addrs()? {
            // "localhost" may name an address this machine does not have
            match listen(addr) {
                Ok(l) => listeners.push(l),
                Err(e) if e.kind() == ErrorKind::AddrNotAvailable && a == "localhost" => {}
                Err(e) => return Err(io::Error::new(e.kind(), format!("{addr}: {e}"))),
            }
        }
    }
    if listeners.is_empty() {
        return Err(io::Error::other("no address to listen on"));
    }
    let open = listeners.iter().any(|l| l.local_addr().is_ok_and(|a| !a.ip().is_loopback()));
    if open && !srv.auth {
        crate::server::say('W', "CONTROL", "anyone who can reach this address can read and change everything. Start with --auth, or listen on 127.0.0.1.");
    }
    _ = crate::server::PARSED.set(parsed);
    let mut all = vec![];
    for _ in 0..threads {
        // SAFETY: a new descriptor, owned here.
        let wake = unsafe {
            let fd = libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK);
            if fd < 0 {
                return Err(io::Error::last_os_error());
            }
            OwnedFd::from_raw_fd(fd)
        };
        let ep = Epoll::new()?;
        ep.ctl(libc::EPOLL_CTL_ADD, wake.as_raw_fd(), libc::EPOLLIN, WAKE)?;
        all.push(Arc::new(Worker { ep, wake, inbox: Mutex::default(), moved: Mutex::default(), parked: AtomicBool::new(false), asleep: AtomicBool::new(false), rung: AtomicBool::new(false), conns: AtomicUsize::new(0), pushes: AtomicBool::new(false) }));
    }
    // any loop takes new connections, so that one that is held up does not lock everyone out
    for (i, l) in listeners.iter().enumerate() {
        all.iter().try_for_each(|w| w.ep.ctl(libc::EPOLL_CTL_ADD, l.as_raw_fd(), libc::EPOLLIN | libc::EPOLLEXCLUSIVE, LISTENER + i as u64))?;
    }
    let listeners = Arc::new(listeners);
    let pool = Arc::new(Pool::default());
    pool.queue.lock().unwrap().starts();
    pool.hire(&srv, false)?;
    {
        let (pool, srv) = (pool.clone(), srv.clone());
        let _ = LEAVE.set(Box::new(move |at| pool.leave(&srv, at)));
    }
    {
        let all = all.clone();
        let _ = srv.bell.set(Box::new(move |every| {
            for w in all.iter().filter(|w| every || w.asleep.load(SeqCst)) {
                // one wake-up does for all the news until it is taken
                if !w.rung.swap(true, SeqCst) || every {
                    w.ring();
                }
            }
        }));
    }
    if srv.repl.is_some() {
        let srv = srv.clone();
        std::thread::Builder::new().name("replication".into()).stack_size(STACK).spawn(move || {
            let _vital = Vital("replication");
            srv.repl.as_ref().unwrap().run(&srv)
        })?;
    }
    if let Some(m) = &srv.mesh {
        let (srv, part) = (srv.clone(), m.part);
        std::thread::Builder::new().name("sharding".into()).stack_size(STACK).spawn(move || match part {
            Part::Shard => crate::shard::run(&srv),
            Part::Config => {
                let s = srv.clone();
                std::thread::Builder::new().name("balancer".into()).spawn(move || crate::balance::run(&s)).expect("no thread");
                crate::cluster::run(&srv)
            }
            _ => crate::router::chores(),
        })?;
    }
    {
        let (all, srv) = (all.clone(), srv.clone());
        std::thread::Builder::new().name("sync".into()).stack_size(256 << 10).spawn(move || {
            let _vital = Vital("sync");
            srv.db.log.sync_loop(|| {
                all.iter().filter(|w| w.parked.load(SeqCst)).for_each(|w| w.ring());
                if let Some(r) = &srv.repl {
                    r.commit(&srv);
                }
                if srv.db.log.gone() {
                    srv.ring();
                }
            });
        })?;
    }
    {
        let s = srv.clone();
        let expiry = std::thread::Builder::new().name("expiry".into()).stack_size(crate::expire::STACK).spawn(move || {
            let _vital = Vital("expiry");
            crate::expire::run(&s.db, &s.expired)
        })?;
        let (all, srv) = (all.clone(), srv.clone());
        std::thread::Builder::new().name("chores".into()).stack_size(STACK).spawn(move || {
            let _vital = Vital("chores");
            srv.chores(Some(expiry), || all.iter().for_each(|w| w.ring()))
        })?;
    }
    let baton = Arc::new(Baton::new(threads));
    let mut hands = vec![];
    for (i, me) in all.iter().enumerate() {
        let mut l = Loop { me: me.clone(), at: i, baton: baton.clone(), srv: srv.clone(), pool: pool.clone(), stats: srv.thread_stats(), conns: vec![], rbuf: vec![0; RBUF], out: vec![], sends: vec![], parked: vec![], reads: vec![], asleep: vec![], next: Instant::now(), away: 0, news: 0, calm: vec![], turn: 0, first: Instant::now(), owed: vec![], ready: vec![], all: all.clone(), rounds: 0, vain: 0, slow: None };
        let listeners = listeners.clone();
        hands.push(std::thread::Builder::new().name(format!("loop{i}")).stack_size(STACK).spawn(move || l.run(listeners))?);
    }
    let mut r = Ok(());
    for h in hands {
        let x = h.join().unwrap_or_else(|_| Err(io::Error::other("an event loop failed")));
        r = r.and(x);
    }
    if let Err(e) = srv.db.mend() {
        crate::server::say('E', "STORAGE", &format!("cleaning up: {}", e.msg));
    }
    srv.db.log.close();
    srv.db.save_indexes(true);
    r
}

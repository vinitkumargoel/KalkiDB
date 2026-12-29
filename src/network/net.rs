//! Connections: one event loop per core, a pool for long commands, and replies held until the log is on disk.
mod pool;

use crate::types::bson::MAX_MSG;
use crate::base::baton::Baton;
use crate::types::bson::rd32;
use crate::commands::cmd::{MAX_STRANGER, Outcome, Server, Session, Who, handle, pack};
use crate::base::err::{Err, WRITE_CONCERN_TIMEOUT};
use crate::replication::member::Owed;
use crate::base::cluster_part::Part;
use crate::network::news::{News, Waits, look};
use crate::commands::status::Stats;
use crate::base::sys::{self, BROKEN, ENDS, Event, Events, IN, OUT, Sock, read_spare};
use crate::network::tls::Secure;
use crate::network::unread::Unread;
use crate::base::waits::{self, Tail, Why};
use crate::base::work::{Bulky, Mem};
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};
pub use pool::settled;
use pool::{Back, Job, LEAVE, Packs, Pool};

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
pub const NICE: i32 = 5;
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
    /// `input` is a buffer that has been used before (spare), so that all of it takes memory, however little has arrived.
    used: bool,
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
        let whole = self.used && !self.input.is_empty();
        let fits = self.taken.input(if whole { self.input.capacity() } else { self.input.len() });
        if !fits {
            crate::base::report::say('W', "NETWORK", "closing a connection: there is too little memory left for the message it sends");
        }
        fits
    }
    /// Adds a reply.
    fn reply(&mut self, out: Vec<u8>) {
        if self.out.is_empty() {
            self.out = out;
        } else {
            self.out.extend_from_slice(&out);
            crate::base::spare::put(out);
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
            self.line = match (crate::network::tls::hello(&buf[..n]), &srv.tls) {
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
        sys::takes_more(&self.sock)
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
            crate::base::fail::mark(format_args!("the {} thread failed; stopping", self.0));
        }
    }
}
/// Replies to one client, or in one round, that may gather before they are sent.
const BACKLOG: usize = 4 << 20;
/// Bytes of a long reply to send before others have their turn.
const PIECE: usize = 1 << 20;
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
/// What other threads see of an event loop.
struct Worker {
    ep: Events,
    inbox: Mutex<VecDeque<Back>>,
    /// New connections, and those another loop hands over to even out the load.
    moved: Mutex<Vec<(usize, Box<Conn>)>>,
    /// Some reply waits for the disk.
    parked: AtomicBool,
    /// Some command waits for news; and whether it has been told that there is some.
    asleep: AtomicBool,
    rung: AtomicBool,
    conns: AtomicUsize,
    /// Counts when it begins to hand writes to the files and when it has, and with spare loops commands too: odd meanwhile.
    pushes: AtomicU64,
    /// Its clients while it does, for a spare loop to take when the disk stands still.
    lent: Mutex<Lent>,
    /// That has taken longer than a [TICK]: the disk holds it up, most likely.
    stuck: AtomicBool,
    /// Has no clients of its own, only those of loops that are stuck.
    spare: bool,
}
/// A loop's connections, those among them with a reply in `out`, and those whose documents are to come from the disk.
#[derive(Default)]
struct Lent {
    conns: Vec<Option<Box<Conn>>>,
    sends: Vec<(usize, usize, usize, bool)>,
    out: Vec<u8>,
    reads: Vec<Reading>,
}
/// How often the spare loops look for one that is stuck, while anything is written.
const TICK: Duration = Duration::from_millis(20);
/// After so many of them without a write they sleep.
const CALM: u32 = 50;
/// What a spare loop has seen of the others.
struct Guard {
    last: Instant,
    /// Their `pushes`.
    seen: Vec<u64>,
    calm: u32,
}
impl Worker {
    /// The disk holds it up, or soon will.
    fn held_up(&self, stands: bool) -> bool {
        self.stuck.load(Relaxed) || stands && self.pushes.load(Relaxed) % 2 == 1
    }
    fn ring(&self) {
        self.ep.ring();
    }
}

/// What the reply of a command that has just run waits for: while the disk is slow, a write waits for all that has been written.
fn written_up_to(log: &crate::storage::log::Log, wrote: bool, lsn: u64) -> u64 {
    if wrote && log.lags() { lsn.max(log.written()) } else { lsn }
}
/// Gives memory that big queries used back to the system.
pub fn trim() {
    let _work = waits::work(waits::Work::Trim);
    sys::trim_memory();
}

fn would_block(e: &io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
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
    /// Of a spare loop.
    guard: Option<Guard>,
    /// The spare loops are awake.
    watched: Arc<AtomicBool>,
    /// It is sending replies that are no longer in `sends`, so their connections have to stay.
    sending: bool,
}
/// Flushes for one of few connections. Waking the thread that does it for many costs a client that writes alone more than it
/// gains. The others wait meanwhile, so a slow disk is left to that thread.
fn sync_alone(log: &crate::storage::log::Log, slow: &mut Option<Instant>) {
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
    /// The message leaves for the pool with its session.
    Move(Box<Session>),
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
            self.me.ep.remove(fd as Sock);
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
        if self.me.ep.change(fd as Sock, ev, fd as u64).is_err() {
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
                None => w.fail(&Err { code: WRITE_CONCERN_TIMEOUT, msg: "waiting for replication timed out".into(), extra: vec![] }, &mut c.out),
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
    /// `whole`: p is one message and nothing else, and if it leaves, its caller gives it to the job (Next::Move).
    fn consume(&mut self, fd: usize, p: &[u8], whole: bool) -> (usize, Next) {
        let mut used = 0;
        let mut next = Next::Go;
        let start = self.out.len();
        let mut wait = 0;
        let (mut owes, mut sleeps) = (None, None);
        _ = crate::base::work::has_written();
        let alone = self.me.conns.load(Relaxed) <= 1;
        let mut c = self.conns[fd].as_mut().unwrap();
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
            crate::base::work::allow(alone);
            crate::base::work::from(fd);
            crate::storage::log::missed();
            // (its reply is complete when this ends)
            let alone = crate::storage::log::alone();
            let risky = self.guarded() && self.srv.db.log.short_of_room(m.len());
            let apart = risky && !crate::commands::cmd::only_reads(crate::commands::cmd::name_of(m));
            // the replies before it are lent too then
            let mut out = if apart { vec![] } else { std::mem::take(&mut self.out) };
            let before = if apart { mark } else { 0 };
            let lent = risky && self.lend();
            let mut r = handle(&self.srv, &mut sess, &self.stats, m, false, None, &mut out);
            crate::base::work::paid(matches!(r, Outcome::Offload));
            let mut more = None;
            while let (Outcome::Done(_), Some(m)) = (&r, sess.next.take()) {
                mark = before + out.len();
                r = handle(&self.srv, &mut sess, &self.stats, &m, false, None, &mut out);
                more = Some(m);
            }
            drop(alone);
            self.take_back(lent);
            if apart {
                self.out.append(&mut out);
            } else {
                self.out = out;
            }
            c = self.conns[fd].as_mut().unwrap();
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
                    let missed = crate::storage::log::missed();
                    if whole && more.is_none() && missed.is_none() {
                        next = Next::Move(sess);
                        break;
                    }
                    let job = Job::new(&self.me, fd, sess, m.to_vec(), None);
                    match missed {
                        Some(at) => self.reads.push(Reading { job, at, since: Instant::now(), times: 1 }),
                        None => self.pool.give(&self.srv, job),
                    }
                    break;
                }
                Outcome::Packs(lsn, kind) => {
                    wrote = crate::base::work::has_written();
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
            wrote |= crate::base::work::has_written();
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
        (used, next)
    }
    /// Few clients that wait for each answer send the next message at once. Seeing it without having slept saves much of
    /// its time, but costs that of a processor: it is only done while it helps.
    fn linger(&mut self, evs: &mut [Event]) -> usize {
        if self.guard.is_some() || !self.ready.is_empty() || !self.reads.is_empty() || self.me.conns.load(Relaxed) > FEW || self.rounds == 0 || self.vain >= 3 && self.rounds % 64 != 0 || !self.baton.alone(self.at) {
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
        Events::first_ready((1..n).map(|i| &self.all[(self.at + i) % n].ep)).map(|i| (self.at + 1 + i) % n)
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
                    self.events(fd, OUT);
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
                    let (used, next) = self.consume(fd, &buf[..n], false);
                    match &mut self.conns[fd] {
                        Some(c) if used < n => {
                            if n - used >= 4 {
                                let len = rd32(&buf[used..]) as usize;
                                if len <= c.most(&self.srv) {
                                    c.used = crate::base::spare::fit(&mut c.input, len);
                                }
                            }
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
            && crate::commands::cmd::large(&input)
        {
            // goes as it is: with little memory there is no room for a copy of it
            let sess = c.sess.take().unwrap();
            crate::base::work::allow(self.me.conns.load(Relaxed) <= 1);
            self.pool.give(&self.srv, Job::new(&self.me, fd, sess, input, None));
            self.conns[fd].as_mut().unwrap().counted();
            return Next::Go;
        }
        let whole = input.len() >= 4 && rd32(&input) as usize == input.len();
        let (used, next) = self.consume(fd, &input, whole);
        let c = self.conns[fd].as_mut().unwrap();
        if used < input.len() {
            c.input = input;
            c.input.drain(..used);
        } else if let Next::Move(sess) = next {
            self.pool.give(&self.srv, Job::new(&self.me, fd, sess, input, None));
            return if self.conns[fd].as_mut().unwrap().counted() { Next::Go } else { Next::Close };
        } else {
            crate::base::spare::put(input);
        }
        if c.counted() { next } else { Next::Close }
    }
    /// Hands all writes to the files before anyone is told of them. False: the disk stands still. Then the replies to writes
    /// have to wait, but not the others.
    fn push(&mut self) -> bool {
        if self.srv.db.log.all_pushed() {
            return true;
        }
        let lent = self.lend();
        if !lent {
            self.me.pushes.fetch_add(1, Relaxed);
        }
        let done = self.srv.db.log.push_soon();
        if !lent {
            self.me.pushes.fetch_add(1, Relaxed);
        }
        self.take_back(lent);
        done
    }
    /// There are spare loops, and this is not one of them.
    fn guarded(&self) -> bool {
        self.guard.is_none() && !self.sending && self.all.last().is_some_and(|w| w.spare)
    }
    /// Before something that the disk may hold up: lets the spare loops have the connections, should it take long. The one whose command
    /// runs stays, as its session is away.
    fn lend(&mut self) -> bool {
        if !self.guarded() {
            return false;
        }
        let mut l = self.me.lent.lock().unwrap();
        *l = Lent { conns: std::mem::take(&mut self.conns), sends: std::mem::take(&mut self.sends), out: std::mem::take(&mut self.out), reads: std::mem::take(&mut self.reads) };
        drop(l);
        self.me.pushes.fetch_add(1, SeqCst);
        if !self.watched.load(SeqCst) && !self.watched.swap(true, SeqCst) {
            self.all.iter().filter(|w| w.spare).for_each(|w| w.ring());
        }
        true
    }
    /// After it. `lent`: what lend() said.
    fn take_back(&mut self, lent: bool) {
        if lent {
            self.me.pushes.fetch_add(1, SeqCst);
            let mut l = self.me.lent.lock().unwrap();
            Lent { conns: self.conns, sends: self.sends, out: self.out, reads: self.reads } = std::mem::take(&mut *l);
            if self.me.stuck.load(Relaxed) {
                self.me.stuck.store(false, Relaxed);
                crate::base::work::STUCK.store(false, Relaxed); // if another one is, the spare loops say so again
            }
        }
    }
    /// A spare loop's part, once in a [TICK]: takes over the clients of a loop that is stuck, but for those whose command it has begun,
    /// and gives them back when the disk works again.
    fn guard(&mut self) {
        let Some(g) = &mut self.guard else { return };
        if g.last.elapsed() < TICK {
            return;
        }
        g.last = Instant::now();
        let (mut wrote, mut taken, mut back) = (false, vec![], vec![]);
        let mut replies = vec![];
        for (w, seen) in self.all.iter().zip(&mut g.seen).filter(|(w, _)| !w.spare) {
            let n = w.pushes.load(SeqCst);
            if std::mem::replace(seen, n) != n {
                wrote = true;
            } else if n % 2 == 1 {
                wrote = true;
                let before = taken.len();
                let mut l = w.lent.lock().unwrap();
                if w.pushes.load(SeqCst) != n {
                    continue; // it has come back just now
                }
                w.stuck.store(true, Relaxed); // until it takes back what is left here
                crate::base::work::STUCK.store(true, Relaxed);
                let Lent { conns, sends, out, reads } = &mut *l;
                for (fd, c) in conns.iter_mut().enumerate() {
                    if let Some(c) = c.take_if(|c| c.quiet() && !sends.iter().any(|s| s.0 == fd)) {
                        w.ep.remove(fd as Sock);
                        taken.push((fd, c));
                    }
                }
                // those with replies to commands that wrote nothing
                for fd in sends.iter().map(|s| s.0).collect::<Vec<_>>() {
                    // while a command runs that only reads, `out` is with that
                    if sends.iter().any(|s| s.0 == fd && (s.3 || s.2 > out.len())) {
                        continue;
                    }
                    let free = |c: &mut Box<Conn>| c.sess.is_some() && c.sleeps.is_none() && c.owes.is_none() && c.wait == 0 && !c.turned && !c.dead;
                    let Some(mut c) = conns.get_mut(fd).and_then(|c| c.take_if(free)) else { continue };
                    queue_held(sends, out, &mut c, fd);
                    w.ep.remove(fd as Sock);
                    taken.push((fd, c));
                    replies.push(fd);
                }
                // and those whose command has come to its end on a pool thread, or waits for a read
                let mut take = |fd: usize| {
                    let free = |c: &mut Box<Conn>| c.sleeps.is_none() && c.owes.is_none() && c.wait == 0 && !c.dead;
                    let c = if sends.iter().any(|s| s.0 == fd) { None } else { conns.get_mut(fd).and_then(|c| c.take_if(free)) };
                    c.map(|c| {
                        w.ep.remove(fd as Sock);
                        taken.push((fd, c));
                    })
                };
                let mut inbox = w.inbox.lock().unwrap();
                for b in std::mem::take(&mut *inbox) {
                    match take(b.fd) {
                        Some(()) => back.push(b),
                        None => inbox.push_back(b),
                    }
                }
                drop(inbox);
                for mut r in std::mem::take(reads) {
                    match take(r.job.fd) {
                        Some(()) => {
                            r.job.worker = self.me.clone();
                            self.reads.push(r);
                        }
                        None => reads.push(r),
                    }
                }
                let new = std::mem::take(&mut *w.moved.lock().unwrap());
                taken.extend(new);
                let n = taken.len() - before;
                let had = w.conns.fetch_sub(n, Relaxed);
                debug_assert!(had >= n, "{had} connections, of which {n} left");
                drop(l);
            }
        }
        g.calm = if wrote { 0 } else { g.calm + 1 };
        if g.calm > CALM && self.watched.load(SeqCst) {
            self.watched.store(false, SeqCst);
            // one that has begun since may have seen that they were awake
            if self.all.iter().zip(&g.seen).any(|(w, seen)| !w.spare && w.pushes.load(SeqCst) != *seen) {
                self.watched.store(true, SeqCst);
            }
        }
        self.me.conns.fetch_add(taken.len(), Relaxed);
        self.join(taken);
        replies.into_iter().for_each(|fd| self.drain(fd));
        back.into_iter().for_each(|b| self.land(b));
        if self.me.conns.load(Relaxed) > 0 && !self.all.iter().any(|w| w.stuck.load(Relaxed)) {
            // evenly to all of them
            (1..=self.all.iter().filter(|w| !w.spare).count()).rev().for_each(|parts| self.balance(Some(parts)));
        }
    }
    /// Connections that are this loop's from now on.
    fn join(&mut self, new: Vec<(usize, Box<Conn>)>) {
        for (fd, c) in new {
            if self.conns.len() <= fd {
                self.conns.resize_with(fd + 1, || None);
            }
            self.conns[fd] = Some(c);
            if self.me.ep.add(fd as Sock, IN, fd as u64).is_err() {
                self.close(fd);
            }
        }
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
                        return self.events(fd, OUT);
                    }
                    Err(_) => return self.close(fd),
                }
            }
            crate::base::spare::put(std::mem::take(&mut c.out));
            c.sent = 0;
            c.bulky = None;
            c.held.done();
            if c.muted {
                c.muted = false;
                self.events(fd, IN);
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
            let mut wrote = false;
            self.sends.retain(|s| {
                wrote |= s.0 == fd && s.3;
                s.0 != fd
            });
            let c = self.conns[fd].as_mut().unwrap();
            if self.out.len() > mark {
                c.out.extend_from_slice(&self.out[mark..]);
                self.out.truncate(mark);
                c.wrote |= wrote;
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
        if ev & (BROKEN) != 0 || ev & ENDS != 0 && (c.sess.is_none() || c.sleeps.is_some()) {
            return self.close(fd);
        }
        // this event may be older than a reply that has begun to wait for the socket in the same round: it has to go on waiting
        let out = if c.wait == 0 && c.owes.is_none() && (!c.out.is_empty() || c.unsent()) { OUT } else { 0 };
        if ev & ENDS != 0 && c.busy() {
            return self.events(fd, out);
        }
        if ev & OUT != 0 {
            if c.wait > 0 || c.owes.is_some() {
                // a later reply has begun to wait for the disk or for members: unpark() or settle() sends it with the rest
                c.muted = true;
                return self.events(fd, 0);
            }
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
            let ev = if runs && (c.sleeps.is_some() || !matches!(c.line, Line::Plain)) { ENDS } else { 0 };
            return self.events(fd, ev | out);
        }
        if let Next::Close = self.read(fd) {
            self.close(fd);
        }
    }
    /// Takes in finished pool commands and lets go replies whose data is now on disk.
    fn woken(&mut self) {
        self.me.ep.hear();
        let moved = std::mem::take(&mut *self.me.moved.lock().unwrap());
        self.join(moved);
        // one by one: should the disk hold up this loop at one of them, a spare loop takes the rest
        let n = self.me.inbox.lock().unwrap().len();
        for _ in 0..n {
            let Some(b) = self.me.inbox.lock().unwrap().pop_front() else { break };
            self.land(b);
        }
        self.unpark();
    }
    /// Goes on with the commands whose documents have come from the disk.
    fn arrived(&mut self) {
        for mut w in std::mem::take(&mut self.reads) {
            let took = w.since.elapsed();
            let late = took > PATIENCE;
            if !late && !crate::storage::log::in_memory(w.at.0, w.at.1) {
                self.reads.push(w);
                continue;
            }
            crate::storage::log::paced(took);
            w.job.moving.waited(Why::Read);
            if late {
                self.pool.give(&self.srv, w.job);
                continue;
            }
            let mut out = vec![];
            std::mem::replace(&mut w.job.moving, waits::leave()).arrive();
            crate::base::work::allow(false);
            crate::base::work::since(Some(w.job.since));
            _ = crate::base::work::has_written();
            crate::storage::log::missed();
            let r = handle(&self.srv, &mut w.job.sess, &self.stats, &w.job.msg, false, w.job.until, &mut out);
            crate::base::work::since(None);
            crate::base::work::paid(matches!(r, Outcome::Offload));
            let Job { fd, sess, msg, .. } = match r {
                Outcome::Offload => {
                    w.job.moving = waits::leave();
                    w.job.at = crate::base::work::held_up_at();
                    match crate::storage::log::missed().filter(|_| w.times < READS) {
                        Some(at) => self.reads.push(Reading { at, since: Instant::now(), times: w.times + 1, ..w }),
                        None => self.pool.give(&self.srv, w.job),
                    }
                    continue;
                }
                _ => w.job,
            };
            match r {
                Outcome::Packs(lsn, kind) => self.pool.give(&self.srv, Job::packs(&self.me, fd, sess, out, Packs { kind, lsn, wrote: crate::base::work::has_written(), tail: waits::tail() })),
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
            crate::base::work::allow(false);
            _ = crate::base::work::has_written();
            let r = handle(&self.srv, &mut sess, &self.stats, &m, false, Some(until), &mut out);
            let wrote = crate::base::work::has_written();
            crate::base::work::paid(matches!(r, Outcome::Offload));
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
    /// Milliseconds until the first waiting command's time is up, or a spare loop has to look at the others.
    fn patience(&self) -> i32 {
        let most = self.first_due();
        let watches = self.guard.is_some() && (self.watched.load(SeqCst) || self.me.conns.load(Relaxed) > 0);
        if watches && !(0..=TICK.as_millis() as i32).contains(&most) { TICK.as_millis() as i32 } else { most }
    }
    fn first_due(&self) -> i32 {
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
    /// others come at the same moment, the counts they are placed by are out of date. `parts`: a spare loop hands over one of so many
    /// parts of what it has.
    fn balance(&mut self, parts: Option<usize>) {
        let to = self.all.iter().filter(|w| !w.spare && !w.stuck.load(Relaxed)).min_by_key(|w| w.conns.load(Relaxed));
        let Some(to) = to.cloned() else { return };
        let mine = self.me.conns.load(Relaxed);
        let mut n = parts.map_or_else(|| mine.saturating_sub(to.conns.load(Relaxed)) / 2, |p| mine.div_ceil(p));
        if n == 0 {
            return;
        }
        for fd in 0..self.conns.len() {
            let Some(c) = self.conns[fd].take_if(|c| c.quiet()) else { continue };
            self.me.ep.remove(fd as Sock);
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
            self.sending = true;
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
                    crate::base::spare::room(&mut c.out, b - a - w);
                    c.out.extend_from_slice(&self.out[a + w..b]);
                    c.muted = true;
                    // many clients that do not read must not fill the memory
                    c.held.keep(&c.sock, c.out.capacity());
                    self.events(fd, OUT);
                } else if b - a > BACKLOG {
                    self.drain(fd); // messages held back for this reply can go on
                }
            }
            self.sending = false;
        }
        self.out.clear();
        if self.out.capacity() > 4 << 20 {
            crate::base::spare::put(std::mem::take(&mut self.out));
        }
    }
    fn run(&mut self, listeners: Arc<Vec<TcpListener>>) -> io::Result<()> {
        let _vital = Vital("network");
        let busy = crate::storage::gate::join();
        let mut evs = vec![Event::NONE; 256];
        sys::punctual();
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
                let (token, bits) = (ev.token(), ev.bits());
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
            if self.guard.is_some() {
                self.guard();
            } else if self.rounds % 64 == 0 {
                self.balance(None);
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
/// Takes one new connection. False: there is none, or it failed.
fn accept(l: &TcpListener, all: &[Arc<Worker>], srv: &Server) -> bool {
    let (sock, addr) = match l.accept() {
        Ok(x) => x,
        Err(e) => {
            if !would_block(&e) {
                crate::base::report::say('W', "NETWORK", &format!("accept: {e}"));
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
    sys::keep_alive(&sock);
    let id = srv.conns_made.fetch_add(1, Relaxed) + 1;
    let gone = Arc::new(AtomicBool::new(false));
    let server = sock.local_addr().map_or(addr.ip(), |a| a.ip()).to_canonical();
    let who = Arc::new(Who { addr: addr.to_string(), about: Default::default() });
    srv.clients.lock().unwrap().insert(id, who.clone());
    let client = addr.ip().to_canonical();
    // who comes from this machine may make the first user
    let sess = Session { id, client, server, gone: gone.clone(), ..Session::new(who, client.is_loopback(), false) };
    let c = Conn { held: Unread::default(), sock, line: Line::New, sess: Some(Box::new(sess)), input: vec![], out: vec![], sent: 0, wait: 0, since: None, muted: false, wrote: false, sleeps: None, owes: None, dead: false, bulky: None, taken: Mem::default(), used: false, turned: false, gone };
    let stands = srv.db.log.stands();
    let w = all.iter().min_by_key(|w| (w.held_up(stands), w.spare, w.conns.load(Relaxed))).unwrap();
    w.conns.fetch_add(1, Relaxed);
    w.moved.lock().unwrap().push((sys::sock(&c.sock) as usize, Box::new(c)));
    w.ring();
    true
}
/// A listening socket with a longer queue than the standard library asks for.
fn listen(addr: SocketAddr) -> io::Result<TcpListener> {
    let l = TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    sys::lengthen_queue(&l);
    Ok(l)
}

/// Serves until a shutdown is asked for. `bind` names one or more addresses. `threads` event loops share the connections.
/// Opens the port at all addresses. Clients can connect from now on, and are answered once the server runs.
pub fn open(bind: &str, port: u16) -> io::Result<Vec<TcpListener>> {
    let mut listeners = vec![];
    for a in bind.split(',').map(str::trim).filter(|a| !a.is_empty()) {
        for addr in (a, port).to_socket_addrs().map_err(|e| io::Error::new(e.kind(), format!("{a}: {e}")))? {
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
    Ok(listeners)
}
/// Runs the server until it is asked to stop. `ready` is called once it answers.
pub fn serve(srv: Arc<Server>, listeners: Vec<TcpListener>, threads: usize, parsed: Vec<u8>, ready: impl FnOnce()) -> io::Result<()> {
    let open = listeners.iter().any(|l| l.local_addr().is_ok_and(|a| !a.ip().is_loopback()));
    if open && !srv.auth {
        crate::base::report::say('W', "CONTROL", "anyone who can reach this address can read and change everything. Start with --auth, or listen on 127.0.0.1.");
    }
    _ = crate::commands::server::PARSED.set(parsed);
    crate::base::report::started();
    let mut all = vec![];
    // A single processor has loops that take turns (Baton). With more, each has one at work, as others would only get in its way. The
    // rest is spare: one that the disk holds up leaves its clients to them.
    let cores = std::thread::available_parallelism().map_or(threads, |n| n.get());
    let work = if cores == 1 { threads } else { threads.min(cores) };
    for i in 0..threads {
        let ep = Events::new(WAKE)?;
        all.push(Arc::new(Worker { ep, inbox: Mutex::default(), moved: Mutex::default(), parked: AtomicBool::new(false), asleep: AtomicBool::new(false), rung: AtomicBool::new(false), conns: AtomicUsize::new(0), pushes: AtomicU64::new(0), lent: Mutex::default(), stuck: AtomicBool::new(false), spare: i >= work }));
    }
    // any loop takes new connections, so that one that is held up does not lock everyone out
    for (i, l) in listeners.iter().enumerate() {
        all.iter().try_for_each(|w| w.ep.listen(l, LISTENER + i as u64))?;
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
            Part::Shard => crate::sharding::shard::run(&srv),
            Part::Config => {
                let s = srv.clone();
                std::thread::Builder::new().name("balancer".into()).spawn(move || crate::sharding::balance::run(&s)).expect("no thread");
                crate::sharding::cluster::run(&srv)
            }
            _ => crate::sharding::router::chores(&srv),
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
        let expiry = std::thread::Builder::new().name("expiry".into()).stack_size(crate::network::expire::STACK).spawn(move || {
            let _vital = Vital("expiry");
            crate::network::expire::run(&s.db, &s.expired)
        })?;
        let s = srv.clone();
        std::thread::Builder::new().name("columns".into()).stack_size(STACK).spawn(move || {
            let _vital = Vital("columns");
            crate::storage::cols::Maker::run(&s.db, &s.expired)
        })?;
        let s = srv.clone();
        std::thread::Builder::new().name("fields".into()).stack_size(STACK).spawn(move || s.db.log.strip_loop())?;
        let (all, srv) = (all.clone(), srv.clone());
        std::thread::Builder::new().name("chores".into()).stack_size(STACK).spawn(move || {
            let _vital = Vital("chores");
            srv.chores(Some(expiry), || all.iter().for_each(|w| w.ring()))
        })?;
    }
    let baton = Arc::new(Baton::new(threads));
    let watched = Arc::new(AtomicBool::new(false));
    let mut hands = vec![];
    for (i, me) in all.iter().enumerate() {
        let mut l = Loop { me: me.clone(), at: i, baton: baton.clone(), srv: srv.clone(), pool: pool.clone(), stats: srv.thread_stats(), conns: vec![], rbuf: vec![0; RBUF], out: vec![], sends: vec![], parked: vec![], reads: vec![], asleep: vec![], next: Instant::now(), away: 0, news: 0, calm: vec![], turn: 0, first: Instant::now(), owed: vec![], ready: vec![], all: all.clone(), rounds: 0, vain: 0, slow: None, guard: me.spare.then(|| Guard { last: Instant::now(), seen: vec![0; threads], calm: 0 }), watched: watched.clone(), sending: false };
        let listeners = listeners.clone();
        hands.push(std::thread::Builder::new().name(format!("loop{i}")).stack_size(STACK).spawn(move || l.run(listeners))?);
    }
    ready();
    let mut r = Ok(());
    for h in hands {
        let x = h.join().unwrap_or_else(|_| Err(io::Error::other("an event loop failed")));
        r = r.and(x);
    }
    if let Err(e) = srv.db.mend() {
        crate::base::report::say('E', "STORAGE", &format!("cleaning up: {}", e.msg));
    }
    srv.db.log.close();
    srv.db.save_indexes(true);
    r
}

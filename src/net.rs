//! Connections: one event loop per core, a pool for long commands, and replies held until the log is on disk.
use crate::bson::rd32;
use crate::cmd::{MAX_MSG, Outcome, Server, Session, Stats, handle};
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

const RBUF: usize = 256 * 1024;
const LISTENER: u64 = u64::MAX;
const WAKE: u64 = u64::MAX - 1;
/// Regular expressions and nested documents recurse.
const STACK: usize = 16 << 20;
const MAX_POOL: usize = 128;

struct Conn {
    sock: TcpStream,
    /// Away while a pool thread runs the connection's command.
    sess: Option<Box<Session>>,
    input: Vec<u8>,
    out: Vec<u8>,
    sent: usize,
    /// The reply in `out` waits for the log to be on disk up to here.
    wait: u64,
    /// Events are switched off, because more input came while a command was running.
    muted: bool,
    dead: bool,
}
impl Conn {
    fn busy(&self) -> bool {
        self.sess.is_none() || !self.out.is_empty()
    }
    /// Between commands, with nothing half read or unsent.
    fn quiet(&self) -> bool {
        !self.busy() && self.input.is_empty() && self.wait == 0 && !self.muted && !self.dead
    }
}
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
    fn wait<'a>(&self, evs: &'a mut [libc::epoll_event]) -> io::Result<&'a [libc::epoll_event]> {
        // SAFETY: the kernel fills at most evs.len() entries.
        let n = unsafe { libc::epoll_wait(self.0.as_raw_fd(), evs.as_mut_ptr(), evs.len() as i32, -1) };
        if n < 0 { Err(io::Error::last_os_error()) } else { Ok(&evs[..n as usize]) }
    }
}
/// A finished pool command on its way back to its connection.
struct Back {
    fd: usize,
    sess: Box<Session>,
    out: Vec<u8>,
    lsn: u64,
    close: bool,
}
struct Job {
    worker: Arc<Worker>,
    fd: usize,
    sess: Box<Session>,
    msg: Vec<u8>,
}
/// What other threads see of an event loop.
struct Worker {
    ep: Epoll,
    wake: OwnedFd,
    inbox: Mutex<Vec<Back>>,
    /// Connections another loop hands over to even out the load.
    moved: Mutex<Vec<(usize, Box<Conn>)>>,
    /// Some reply waits for the disk.
    parked: AtomicBool,
    conns: AtomicUsize,
}
impl Worker {
    fn ring(&self) {
        // SAFETY: writes 8 bytes to our own eventfd.
        unsafe { libc::write(self.wake.as_raw_fd(), (&raw const ONE).cast(), 8) };
    }
}
static ONE: u64 = 1;

#[derive(Default)]
struct Pool {
    jobs: Mutex<(VecDeque<Job>, usize, usize)>, // waiting, idle threads, all threads
    more: Condvar,
}
impl Pool {
    fn give(self: &Arc<Pool>, srv: &Arc<Server>, j: Job) {
        let mut g = self.jobs.lock().unwrap();
        g.0.push_back(j);
        if g.0.len() <= g.1 || g.2 >= MAX_POOL {
            self.more.notify_one();
            return;
        }
        g.2 += 1;
        drop(g);
        let (p, s) = (self.clone(), srv.clone());
        let t = std::thread::Builder::new().name("pool".into()).stack_size(STACK).spawn(move || p.run(&s));
        if t.is_err() {
            self.jobs.lock().unwrap().2 -= 1; // an existing thread gets to it
        }
    }
    fn run(&self, srv: &Server) {
        let stats = srv.thread_stats();
        loop {
            let job = {
                let mut g = self.jobs.lock().unwrap();
                g.1 += 1;
                let (mut g, _) = self.more.wait_timeout_while(g, Duration::from_secs(10), |g| g.0.is_empty()).unwrap();
                g.1 -= 1;
                match g.0.pop_front() {
                    Some(j) => j,
                    None => {
                        g.2 -= 1;
                        break;
                    }
                }
            };
            let Job { worker, fd, mut sess, msg } = job;
            let mut out = vec![];
            let r = handle(srv, &mut sess, &stats, &msg, true, &mut out);
            let (lsn, close) = match r {
                Outcome::Done(l) => (l, false),
                _ => (0, true),
            };
            worker.inbox.lock().unwrap().push(Back { fd, sess, out, lsn, close });
            worker.ring();
        }
        srv.retire(&stats);
        // SAFETY: gives memory a long query used back to the system.
        unsafe { libc::malloc_trim(0) };
    }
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

/// One event loop with its connections.
struct Loop {
    me: Arc<Worker>,
    srv: Arc<Server>,
    pool: Arc<Pool>,
    stats: Arc<Stats>,
    conns: Vec<Option<Box<Conn>>>, // by file descriptor
    rbuf: Vec<u8>,
    out: Vec<u8>,
    /// Replies in `out` to send at the end of the round: connection, start, end.
    sends: Vec<(usize, usize, usize)>,
    parked: Vec<usize>,
    all: Vec<Arc<Worker>>,
    rounds: u32,
}
/// What handling a connection's input led to.
enum Next {
    Go,
    Close,
}
impl Loop {
    fn adopt(&mut self, fd: usize) {
        if self.conns.len() <= fd {
            self.conns.resize_with(fd + 1, || None);
        }
        // SAFETY: the accepting thread handed this descriptor over by adding it to our epoll set.
        let sock = unsafe { TcpStream::from_raw_fd(fd as RawFd) };
        let addr = sock.peer_addr().ok();
        let id = self.srv.conns_made.fetch_add(1, Relaxed) + 1;
        self.srv.conns.fetch_add(1, Relaxed);
        let sess =
            Session { id, addr: addr.map_or(String::new(), |a| a.to_string()), local: addr.is_some_and(|a: SocketAddr| a.ip().is_loopback()), app: String::new(), users: vec![], privs: vec![], ver: 0, scram: None };
        self.conns[fd] = Some(Box::new(Conn { sock, sess: Some(Box::new(sess)), input: vec![], out: vec![], sent: 0, wait: 0, muted: false, dead: false }));
    }
    fn close(&mut self, fd: usize) {
        let Some(c) = &mut self.conns[fd] else { return };
        if c.sess.is_none() {
            // its command is still running: the descriptor must stay ours until that is over
            c.dead = true;
            let _ = self.me.ep.ctl(libc::EPOLL_CTL_DEL, fd as RawFd, 0, 0);
            return;
        }
        self.conns[fd] = None;
        self.parked.retain(|p| *p != fd);
        self.srv.conns.fetch_sub(1, Relaxed);
        self.me.conns.fetch_sub(1, Relaxed);
    }
    fn events(&mut self, fd: usize, ev: i32) {
        if self.me.ep.ctl(libc::EPOLL_CTL_MOD, fd as RawFd, ev, fd as u64).is_err() {
            self.close(fd);
        }
    }
    /// Handles whole messages in p until one leaves for the pool. Returns the bytes used.
    fn consume(&mut self, fd: usize, p: &[u8]) -> (usize, Next) {
        let mut used = 0;
        let start = self.out.len();
        let mut wait = 0;
        let c = self.conns[fd].as_mut().unwrap();
        while p.len() - used >= 16 {
            let len = rd32(&p[used..]) as usize;
            if !(16..=MAX_MSG).contains(&len) {
                return (used, Next::Close);
            }
            let Some(m) = p.get(used..used + len) else { break };
            used += len;
            let mut sess = c.sess.take().unwrap();
            match handle(&self.srv, &mut sess, &self.stats, m, false, &mut self.out) {
                Outcome::Done(lsn) => {
                    c.sess = Some(sess);
                    wait = wait.max(lsn);
                }
                Outcome::Offload => {
                    self.pool.give(&self.srv, Job { worker: self.me.clone(), fd, sess, msg: m.to_vec() });
                    break;
                }
                Outcome::Close => {
                    c.sess = Some(sess);
                    return (used, Next::Close);
                }
            }
        }
        if self.out.len() > start {
            if wait > self.srv.db.log.synced() {
                c.out.extend_from_slice(&self.out[start..]);
                c.wait = wait;
                self.out.truncate(start);
                self.parked.push(fd);
                self.srv.db.log.ask_sync(wait);
            } else {
                self.sends.push((fd, start, self.out.len()));
            }
        }
        (used, Next::Go)
    }
    fn read(&mut self, fd: usize) -> Next {
        let c = self.conns[fd].as_mut().unwrap();
        if c.input.is_empty() {
            // common case: parse straight from the shared buffer
            let mut buf = std::mem::take(&mut self.rbuf);
            let r = c.sock.read(&mut buf);
            let next = match r {
                Ok(0) => Next::Close,
                Ok(n) => {
                    let (used, next) = self.consume(fd, &buf[..n]);
                    if let Some(c) = &mut self.conns[fd] {
                        c.input.extend_from_slice(&buf[used..n]);
                    }
                    next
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
            if !(16..=MAX_MSG).contains(&len) {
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
        let input = std::mem::take(&mut self.conns[fd].as_mut().unwrap().input);
        let (used, next) = self.consume(fd, &input);
        let c = self.conns[fd].as_mut().unwrap();
        if used < input.len() {
            c.input = input;
            c.input.drain(..used);
        }
        next
    }
    /// Sends what is ready, and once all has gone takes up the connection's waiting input.
    fn drain(&mut self, fd: usize) {
        loop {
            self.srv.db.log.push();
            let Some(c) = &mut self.conns[fd] else { return };
            while c.sent < c.out.len() {
                match c.sock.write(&c.out[c.sent..]) {
                    Ok(n) => c.sent += n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) if would_block(&e) => {
                        c.muted = true; // wants its reading switched on again afterwards
                        return self.events(fd, libc::EPOLLOUT);
                    }
                    Err(_) => return self.close(fd),
                }
            }
            c.out = Vec::new();
            c.sent = 0;
            if c.muted {
                c.muted = false;
                self.events(fd, libc::EPOLLIN);
            }
            let Some(c) = &self.conns[fd] else { return };
            if c.input.len() < 16 || c.sess.is_none() || c.input.len() < rd32(&c.input) as usize {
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
            }
            if c.wait > 0 || c.sess.is_none() && c.out.is_empty() {
                return;
            }
        }
    }
    fn event(&mut self, fd: usize, ev: i32) {
        if self.conns.get(fd).is_none_or(|c| c.is_none()) {
            self.adopt(fd);
        }
        let c = self.conns[fd].as_mut().unwrap();
        if ev & (libc::EPOLLHUP | libc::EPOLLERR) != 0 {
            return self.close(fd);
        }
        if ev & libc::EPOLLOUT != 0 {
            return self.drain(fd);
        }
        if c.busy() {
            // it sends on without waiting for replies: read that later
            c.muted = true;
            return self.events(fd, 0);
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
        for b in back {
            let c = self.conns[b.fd].as_mut().unwrap();
            c.sess = Some(b.sess);
            if b.close || c.dead {
                self.close(b.fd);
                continue;
            }
            c.out.extend_from_slice(&b.out);
            if c.wait == 0 && b.lsn > self.srv.db.log.synced() {
                self.parked.push(b.fd);
                self.srv.db.log.ask_sync(b.lsn);
            }
            c.wait = c.wait.max(if b.lsn > self.srv.db.log.synced() { b.lsn } else { 0 });
            if c.wait == 0 {
                self.drain(b.fd);
            }
        }
        self.unpark();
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
        let mut go = vec![];
        self.parked.retain(|&fd| match &self.conns[fd] {
            Some(c) if c.wait <= safe => {
                go.push(fd);
                false
            }
            c => c.is_some(),
        });
        for fd in go {
            self.conns[fd].as_mut().unwrap().wait = 0;
            self.drain(fd);
        }
    }
    fn run(&mut self, listener: Option<(TcpListener, Vec<Arc<Worker>>)>) -> io::Result<()> {
        let mut evs = vec![libc::epoll_event { events: 0, u64: 0 }; 256];
        let me = self.me.clone();
        loop {
            let ready = match me.ep.wait(&mut evs) {
                Ok(r) => r,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if self.srv.quit.load(Acquire) {
                return Ok(());
            }
            for ev in ready {
                let (token, bits) = (ev.u64, ev.events as i32);
                match token {
                    LISTENER => {
                        let (l, all) = listener.as_ref().unwrap();
                        accept(l, all);
                    }
                    WAKE => self.woken(),
                    fd => self.event(fd as usize, bits),
                }
            }
            if !self.sends.is_empty() {
                self.srv.db.log.push(); // one write for the whole round, before anyone is told
            }
            for (fd, a, b) in std::mem::take(&mut self.sends) {
                let Some(c) = self.conns[fd].as_mut() else { continue };
                let w = if c.out.is_empty() {
                    match c.sock.write(&self.out[a..b]) {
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
                if w < b - a {
                    c.out.extend_from_slice(&self.out[a + w..b]);
                    c.muted = true;
                    self.events(fd, libc::EPOLLOUT);
                }
            }
            self.out.clear();
            if self.out.capacity() > 4 << 20 {
                self.out = Vec::new();
            }
            self.rounds = self.rounds.wrapping_add(1);
            if self.rounds % 64 == 0 {
                self.balance();
            }
            me.parked.store(!self.parked.is_empty(), SeqCst);
            if !self.parked.is_empty() {
                self.unpark(); // the flush may have finished before the flag was up
            }
        }
    }
}
fn accept(l: &TcpListener, all: &[Arc<Worker>]) {
    // one at a time: the listener stays ready while more are waiting
    let sock = match l.accept() {
        Ok((s, _)) => s,
        Err(e) => {
            if !would_block(&e) {
                eprintln!("accept: {e}");
                std::thread::sleep(Duration::from_millis(10)); // out of descriptors, most likely
            }
            return;
        }
    };
    if sock.set_nonblocking(true).is_err() || sock.set_nodelay(true).is_err() {
        return;
    }
    let w = all.iter().min_by_key(|w| w.conns.load(Relaxed)).unwrap();
    w.conns.fetch_add(1, Relaxed);
    let fd = sock.into_raw_fd();
    if w.ep.ctl(libc::EPOLL_CTL_ADD, fd, libc::EPOLLIN, fd as u64).is_err() {
        w.conns.fetch_sub(1, Relaxed);
        // SAFETY: the descriptor is still ours.
        drop(unsafe { TcpStream::from_raw_fd(fd) });
    }
}

/// Serves until a shutdown is asked for. `threads` event loops share the connections.
pub fn serve(srv: Arc<Server>, bind: &str, threads: usize) -> io::Result<()> {
    let listener = TcpListener::bind((bind, srv.port))?;
    listener.set_nonblocking(true)?;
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
        all.push(Arc::new(Worker { ep, wake, inbox: Mutex::default(), moved: Mutex::default(), parked: AtomicBool::new(false), conns: AtomicUsize::new(0) }));
    }
    all[0].ep.ctl(libc::EPOLL_CTL_ADD, listener.as_raw_fd(), libc::EPOLLIN, LISTENER)?;
    let pool = Arc::new(Pool::default());
    {
        let (all, srv) = (all.clone(), srv.clone());
        std::thread::Builder::new().name("sync".into()).stack_size(256 << 10).spawn(move || {
            srv.db.log.sync_loop(|| all.iter().filter(|w| w.parked.load(SeqCst)).for_each(|w| w.ring()));
        })?;
    }
    {
        let (all, srv) = (all.clone(), srv.clone());
        std::thread::Builder::new().name("chores".into()).stack_size(STACK).spawn(move || srv.chores(|| all.iter().for_each(|w| w.ring())))?;
    }
    let mut listener = Some((listener, all.clone()));
    let mut hands = vec![];
    for (i, me) in all.iter().enumerate() {
        let mut l = Loop { me: me.clone(), srv: srv.clone(), pool: pool.clone(), stats: srv.thread_stats(), conns: vec![], rbuf: vec![0; RBUF], out: vec![], sends: vec![], parked: vec![], all: all.clone(), rounds: 0 };
        let listener = listener.take_if(|_| i == 0);
        hands.push(std::thread::Builder::new().name(format!("loop{i}")).stack_size(STACK).spawn(move || l.run(listener))?);
    }
    let mut r = Ok(());
    for h in hands {
        let x = h.join().unwrap_or_else(|_| Err(io::Error::other("an event loop failed")));
        r = r.and(x);
    }
    srv.db.log.sync();
    r
}

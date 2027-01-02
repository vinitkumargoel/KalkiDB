//! Connections: one event loop per core, a pool for long commands, and replies held until the log is on disk.
mod conn;
mod jobs;
mod late;
mod pool;
mod replies;
mod round;
mod spare;
mod strangers;

use crate::base::baton::Baton;
use crate::base::sys::{self, Events};
use crate::base::threads::STACK;
use crate::base::work::Mem;
use crate::commands::cmd::{Server, Session, Who};
use crate::commands::status::Stats;
use crate::network::proxies::Proxies;
use crate::network::unread::Unread;
use conn::{Conn, Line, would_block};
pub use jobs::Job;
use pool::{Back, Pool, Task};
use std::collections::VecDeque;
use strangers::Strangers;
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const RBUF: usize = 256 * 1024;
const WAKE: u64 = u64::MAX;
/// Listeners' tokens start here; below are the connections, by descriptor.
const LISTENER: u64 = 1 << 32;
const MAX_POOL: usize = 128;
/// The same in a sharded cluster, where most of them only wait for other servers, and while there are transactions: when all
/// threads waited for one of these to end, the command that ends it would need another.
const MAX_WAITERS: usize = 4096;
/// Threads that commands for one busy collection may take.
const AT_ONE: usize = 32;
/// Threads beyond these for commands such as currentOp, by which someone finds and ends what keeps the others busy.
const MAX_EXTRA: usize = 4;
/// New connections taken in one round.
const ACCEPTS: usize = 64;

/// Replies to one client, or in one round, that may gather before they are sent.
const BACKLOG: usize = 4 << 20;
/// A command that waits on its network thread for a document from a fast disk.
struct Reading {
    job: Task,
    /// Where that will be in memory.
    at: (usize, usize),
    /// Since when it waits, and how often it has had to.
    since: Instant,
    times: u32,
}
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
    /// It waits for something to do.
    rests: AtomicBool,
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

/// Connections a loop may have to wait for the disk itself.
const FEW: usize = 4;
/// How many loops may look out for messages at a time instead of sleeping: those of half the processors. The others are for the programs beside
/// the server, and where a container may only use so much of them, for what comes later in the same tenth of a second.
struct Lookout {
    now: AtomicUsize,
    most: usize,
}
/// One of these places, until it is dropped.
struct Place<'a>(&'a AtomicUsize);
impl Lookout {
    fn new() -> Lookout {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
        Lookout { now: AtomicUsize::new(0), most: (cores / 2).max(1) }
    }
    fn enter(&self) -> Option<Place<'_>> {
        let p = Place(&self.now);
        (self.now.fetch_add(1, Relaxed) < self.most).then_some(p)
    }
}
impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}
/// When a loop was busy for so long, those who had to wait meanwhile go to a loop that has nothing to do.
const LONG: Duration = Duration::from_micros(500);
/// How long the commands of one client may take in a row.
const TURN: Duration = Duration::from_millis(1);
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
    /// The client whose command just took long, so that others had to wait.
    held: Option<u64>,
    rounds: u32,
    /// Times in a row that looking for the next message before sleeping was in vain.
    vain: u32,
    /// This thread leaves flushing to the other one until then, because the disk was slow.
    slow: Option<Instant>,
    lookout: Arc<Lookout>,
    strangers: Arc<Strangers>,
    /// Of a spare loop.
    guard: Option<Guard>,
    /// The spare loops are awake.
    watched: Arc<AtomicBool>,
    /// It is sending replies that are no longer in `sends`, so their connections have to stay.
    sending: bool,
}
/// The connection that an event is about.
fn client(e: &sys::Event) -> Option<u64> {
    Some(e.token()).filter(|t| *t < LISTENER)
}
/// Tunnels and load balancers that may say whose connection they pass on (--proxy). Static, as there is one server in a process that has any.
static FRONT: OnceLock<Proxies> = OnceLock::new();

/// Believes these from now on. To be called before the port is served.
pub fn believe(front: Proxies) {
    if front.is_here() {
        crate::commands::first::passed_on();
    }
    _ = FRONT.set(front);
}
/// Takes one new connection. False: there is none, or it failed.
fn accept(l: &TcpListener, all: &[Arc<Worker>], srv: &Server, strangers: &Arc<Strangers>) -> bool {
    let (sock, addr) = match l.accept() {
        Ok(x) => x,
        Err(e) => {
            if !would_block(&e) {
                static TOLD: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
                let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
                if told.is_none_or(|t| t.elapsed() > Duration::from_secs(10)) {
                    *told = Some(Instant::now());
                    crate::base::report::say('W', "NETWORK", &format!("accept: {e}"));
                }
                drop(told);
                // out of descriptors, most likely
                strangers.make_room(srv);
                std::thread::sleep(Duration::from_millis(10));
            }
            return false;
        }
    };
    let client = addr.ip().to_canonical();
    // (those that a tunnel on this machine brings come from elsewhere)
    let front = FRONT.get().is_some_and(|f| f.has(client));
    let room = (srv.clients.arrives(client.is_loopback() && !front) && !sys::scarce(&sock, 9)) || strangers.make_room(srv);
    if !room || sock.set_nonblocking(true).is_err() || sock.set_nodelay(true).is_err() {
        srv.clients.refuse();
        return true; // closes it: descriptors have to be left for the data files
    }
    sys::keep_alive(&sock);
    let gone = Arc::new(AtomicBool::new(false));
    let server = sock.local_addr().map_or(addr.ip(), |a| a.ip()).to_canonical();
    let who = Arc::new(Who { addr: addr.to_string(), ..Default::default() });
    let id = srv.clients.enter(&who);
    // who comes from this machine may make the first user (commands/first.rs)
    let sess = Session { id, client, server, gone: gone.clone(), ..Session::new(who, client.is_loopback(), false) };
    let stranger = Some(strangers.enter(sys::sock(&sock), client));
    let c = Conn { held: Unread::default(), stranger, early: 0, front: front.then(Vec::new), sock, line: Line::New, sess: Some(Box::new(sess)), input: vec![], out: vec![], sent: 0, wait: 0, since: None, muted: false, wrote: false, sleeps: None, owes: None, dead: false, bulky: None, taken: Mem::default(), used: false, turned: false, gone };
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

/// Opens the port at all addresses: `bind` names one or more. Clients can connect from now on, and are answered once the server runs.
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
/// Runs the server until it is asked to stop. `threads` event loops share the connections, and `jobs` go on beside them. `ready` is
/// called once it answers.
pub fn serve(srv: Arc<Server>, listeners: Vec<TcpListener>, threads: usize, parsed: Vec<u8>, jobs: Vec<Job>, ready: impl FnOnce()) -> io::Result<()> {
    let open = listeners.iter().any(|l| l.local_addr().is_ok_and(|a| !a.ip().is_loopback()));
    if open && !srv.auth {
        crate::base::report::say('W', "CONTROL", "anyone who can reach this address can read and change everything. Start with --auth, or listen on 127.0.0.1.");
    }
    _ = crate::commands::server::PARSED.set(parsed);
    crate::base::report::started();
    let all = workers(threads)?;
    // any loop takes new connections, so that one that is held up does not lock everyone out
    for (i, l) in listeners.iter().enumerate() {
        all.iter().try_for_each(|w| w.ep.listen(l, LISTENER + i as u64))?;
    }
    let pool = Pool::open(&srv)?;
    {
        let all = all.clone();
        srv.bell.set(move |every| ring(&all, every));
    }
    jobs.into_iter().try_for_each(|j| j.start(&srv).map(|_| ()))?;
    jobs::start_own(&srv, &all)?;
    let strangers = Strangers::new();
    let s = strangers.clone();
    Job::new("strangers", move |srv| s.watch(srv)).vital().start(&srv)?;
    let hands = loops(&srv, &all, &pool, listeners, &strangers)?;
    ready();
    let mut r = Ok(());
    for h in hands {
        let x = h.join().unwrap_or_else(|_| Err(io::Error::other("an event loop failed")));
        r = r.and(x);
    }
    srv.ops.end();
    if let Err(e) = srv.db.mend() {
        crate::base::report::say('E', "STORAGE", &format!("cleaning up: {}", e.in_log()));
    }
    srv.db.log.close();
    srv.db.save_indexes(true);
    r
}
/// What the other threads are to see of each loop.
fn workers(threads: usize) -> io::Result<Vec<Arc<Worker>>> {
    // A single processor has loops that take turns (Baton). With more, each has one at work, as others would only get in its way. The
    // rest is spare: one that the disk holds up leaves its clients to them.
    let cores = std::thread::available_parallelism().map_or(threads, |n| n.get());
    let work = if cores == 1 { threads } else { threads.min(cores) };
    let one = |i| {
        let ep = Events::new(WAKE)?;
        Ok(Arc::new(Worker { ep, inbox: Mutex::default(), moved: Mutex::default(), parked: AtomicBool::new(false), asleep: AtomicBool::new(false), rung: AtomicBool::new(false), conns: AtomicUsize::new(0), pushes: AtomicU64::new(0), lent: Mutex::default(), stuck: AtomicBool::new(false), rests: AtomicBool::new(false), spare: i >= work }))
    };
    (0..threads).map(one).collect()
}
/// There is news: wakes the loops that have commands waiting for some, or every one.
fn ring(all: &[Arc<Worker>], every: bool) {
    for w in all.iter().filter(|w| every || w.asleep.load(SeqCst)) {
        // one wake-up does for all the news until it is taken
        if !w.rung.swap(true, SeqCst) || every {
            w.ring();
        }
    }
}
/// Starts the thread of each loop.
fn loops(srv: &Arc<Server>, all: &[Arc<Worker>], pool: &Arc<Pool>, listeners: Vec<TcpListener>, strangers: &Arc<Strangers>) -> io::Result<Vec<JoinHandle<io::Result<()>>>> {
    let (listeners, baton, watched, lookout) = (Arc::new(listeners), Arc::new(Baton::new(all.len())), Arc::new(AtomicBool::new(false)), Arc::new(Lookout::new()));
    let start = |(at, me): (usize, &Arc<Worker>)| {
        let guard = me.spare.then(|| Guard { last: Instant::now(), seen: vec![0; all.len()], calm: 0 });
        let mut l = Loop { me: me.clone(), at, baton: baton.clone(), srv: srv.clone(), pool: pool.clone(), stats: srv.thread_stats(), conns: vec![], rbuf: vec![0; RBUF], out: vec![], sends: vec![], parked: vec![], reads: vec![], asleep: vec![], next: Instant::now(), away: 0, news: 0, calm: vec![], turn: 0, first: Instant::now(), owed: vec![], ready: vec![], all: all.to_vec(), held: None, rounds: 0, vain: 0, slow: None, lookout: lookout.clone(), strangers: strangers.clone(), guard, watched: watched.clone(), sending: false };
        let listeners = listeners.clone();
        std::thread::Builder::new().name(format!("loop{at}")).stack_size(STACK).spawn(move || l.run(listeners))
    };
    all.iter().enumerate().map(start).collect()
}

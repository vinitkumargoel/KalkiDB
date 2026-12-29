//! Connections: one event loop per core, a pool for long commands, and replies held until the log is on disk.
mod conn;
mod late;
mod pool;
mod replies;
mod round;
mod spare;

use crate::base::baton::Baton;
use crate::base::cluster_part::Part;
use crate::base::sys::{self, Events};
use crate::base::threads::{STACK, Vital};
use crate::base::work::{self, Mem};
use crate::commands::cmd::{Server, Session, Who};
use crate::commands::status::Stats;
use crate::network::unread::Unread;
use conn::{Conn, Line, would_block};
use pool::{Back, Job, Pool};
use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};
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
    job: Job,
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

/// Connections a loop may have to look out for messages instead of sleeping, and for how long it does.
const FEW: usize = 4;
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
        work::on_settled(move |at| pool.leave(&srv, at));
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
            _ => crate::sharding::router::chores(),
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

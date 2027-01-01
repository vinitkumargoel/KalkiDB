//! Clients who have not said yet who they are. They need no password to be here, so that together they may only have so much: memory
//! for what they send, time for what they begin, and no place that someone else needs.
use crate::base::report;
use crate::base::sys::{self, Sock};
use crate::commands::cmd::Server;
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// For the first whole message, the TLS handshake included, and for the rest of any later one.
const PATIENCE: Duration = Duration::from_secs(10);
/// Whoever was heard of so recently is not idle.
const ENOUGH: Duration = Duration::from_secs(1);
/// Of a single address. When places run out, those of an address that has more go first.
const EACH: usize = 128;

/// All of them, by the order in which they came.
pub(super) struct Strangers {
    all: Mutex<BTreeMap<u64, Arc<One>>>,
    came: AtomicU64,
    /// Bytes of theirs that wait for the rest of their message.
    bytes: AtomicUsize,
    start: Instant,
}
struct One {
    fd: Sock,
    from: IpAddr,
    /// Milliseconds after `start`: when it was last heard of, and since when the server waits for the rest of a message, or 0.
    heard: AtomicU64,
    since: AtomicU64,
    bytes: AtomicUsize,
}
/// A connection's entry. It has to go before the socket does, as its descriptor counts for that long.
pub(super) struct Entry {
    of: Arc<Strangers>,
    id: u64,
    one: Arc<One>,
}
impl Drop for Entry {
    fn drop(&mut self) {
        self.of.lock().remove(&self.id);
        self.of.bytes.fetch_sub(self.one.bytes.swap(0, Relaxed), Relaxed);
    }
}
impl Strangers {
    pub(super) fn new() -> Arc<Strangers> {
        Arc::new(Strangers { all: Mutex::default(), came: AtomicU64::new(0), bytes: AtomicUsize::new(0), start: Instant::now() })
    }
    fn lock(&self) -> MutexGuard<'_, BTreeMap<u64, Arc<One>>> {
        self.all.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn now(&self) -> u64 {
        self.start.elapsed().as_millis() as u64 + 1
    }
    /// One that has just come.
    pub(super) fn enter(self: &Arc<Strangers>, fd: Sock, from: IpAddr) -> Entry {
        let (now, id) = (self.now(), self.came.fetch_add(1, Relaxed));
        let one = Arc::new(One { fd, from, heard: AtomicU64::new(now), since: AtomicU64::new(now), bytes: AtomicUsize::new(0) });
        self.lock().insert(id, one.clone());
        Entry { of: self.clone(), id, one }
    }
    /// Takes these out and ends their connections. Their loops are told by the sockets, which are open for as long as there is an entry.
    fn end(&self, all: &mut BTreeMap<u64, Arc<One>>, which: &[u64]) {
        for one in which.iter().filter_map(|id| all.remove(id)) {
            sys::shut(one.fd);
            self.bytes.fetch_sub(one.bytes.swap(0, Relaxed), Relaxed);
        }
    }
    /// Closes some that are idle, the longest first, because the server is full. False: there are none.
    pub(super) fn make_room(&self, srv: &Server) -> bool {
        let mut all = self.lock();
        let idle = self.now().saturating_sub(ENOUGH.as_millis() as u64);
        let mut each: HashMap<IpAddr, usize> = HashMap::new();
        all.values().for_each(|o| *each.entry(o.from).or_default() += 1);
        let mut list: Vec<_> = all.iter().filter(|(_, o)| o.heard.load(Relaxed) < idle).map(|(id, o)| (each[&o.from] <= EACH, o.heard.load(Relaxed), *id)).collect();
        list.sort_unstable();
        // more than one at a time, or each that comes would look through all of them
        list.truncate((srv.clients.most / 64).max(1) as usize);
        self.end(&mut all, &list.iter().map(|l| l.2).collect::<Vec<_>>());
        drop(all);
        if !list.is_empty() {
            said(&format!("closed {} connections that nobody had signed in at, because there are as many as may be (--maxConns)", list.len()));
        }
        !list.is_empty()
    }
    /// Closes those who take too long over a message.
    fn hurry(&self) {
        let mut all = self.lock();
        let late = self.now().saturating_sub(PATIENCE.as_millis() as u64);
        // what has come and was not read yet is a delay of the server's own
        let list: Vec<_> = all.iter().filter(|(_, o)| (1..late).contains(&o.since.load(Relaxed)) && !(o.since.load(Relaxed) + 5 * PATIENCE.as_millis() as u64 > late && sys::unread(o.fd))).map(|(id, _)| *id).collect();
        self.end(&mut all, &list);
    }
    /// Closes those who have kept an unfinished message the longest, until the others are well within the allowance.
    fn shrink(&self, most: usize) {
        let mut all = self.lock();
        let mut list: Vec<_> = all.iter().filter(|(_, o)| o.bytes.load(Relaxed) > 0).map(|(id, o)| (o.since.load(Relaxed), *id, o.bytes.load(Relaxed))).collect();
        list.sort_unstable();
        let mut over = self.bytes.load(Relaxed).saturating_sub(most / 8 * 7);
        list.retain(|l| {
            let goes = over > 0;
            over = over.saturating_sub(l.2);
            goes
        });
        self.end(&mut all, &list.iter().map(|l| l.1).collect::<Vec<_>>());
        drop(all);
        said(&format!("closed {} connections that nobody had signed in at: their unfinished messages passed {} MB", list.len(), most >> 20));
    }
    /// Goes on for as long as the server runs.
    pub(super) fn watch(&self, srv: &Server) {
        while !srv.quit.load(Acquire) {
            std::thread::sleep(ENOUGH);
            self.hurry();
        }
    }
}
impl Entry {
    /// The same one, now that it is known that it comes from there.
    pub(super) fn comes_from(&self, from: IpAddr) -> Entry {
        self.of.enter(self.one.fd, from)
    }
    /// So many bytes of its next message wait for the rest. `waits`: the server does so too, with nothing else to do for it.
    pub(super) fn has(&self, bytes: usize, waits: bool) {
        let (s, now) = (&self.of, self.of.now());
        self.one.heard.store(now, Relaxed);
        if !waits {
            self.one.since.store(0, Relaxed);
        } else if self.one.since.load(Relaxed) == 0 {
            self.one.since.store(now, Relaxed);
        }
        let old = self.one.bytes.swap(bytes, Relaxed);
        if bytes <= old {
            s.bytes.fetch_sub(old - bytes, Relaxed);
        } else if s.bytes.fetch_add(bytes - old, Relaxed) + bytes - old > most() {
            s.shrink(most());
        }
    }
}
/// The allowance for unfinished messages of all of them.
fn most() -> usize {
    (crate::base::work::machine() as usize / 64).clamp(4 << 20, 64 << 20)
}
/// Tells the log, but not for each of a crowd.
fn said(what: &str) {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_none_or(|t| t.elapsed() >= PATIENCE) {
        *last = Some(Instant::now());
        report::say('W', "NETWORK", what);
    }
}

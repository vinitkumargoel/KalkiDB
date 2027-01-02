//! A small web server: connections, requests, answers, and how many there may be of each. What is asked for and by whom means nothing here.
//! That is for the services which use it: the dashboard, the door for programs and the one for agents. Each request has a thread as long as
//! it takes, since commands may wait.
mod answer;
mod body;
mod crowd;
mod input;
mod pace;
mod request;
#[cfg(test)]
mod tests;
mod visit;
mod watch;

pub use answer::{Answer, answer, not_understood, refuse};
pub use body::Body;
pub use crowd::Who;
pub use request::{Method, Request};
pub use visit::{MAX_WASTE, Sent, Visit};

use crate::base::{report, work};
use crate::commands::admin::guesses::household;
use crate::commands::cmd::Server;
use crowd::{Crowd, Flow};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, ErrorKind};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Connections of strangers: how many there may be, and from one address, unless it passes on those of others. When there are more, the
/// oldest of the address that has most of them ends, once it had time enough to say something. That is less if the new one's has fewer.
const MOST_NEW: usize = 512;
const MOST_NEW_EACH: usize = 128;
/// So many threads are kept for those who have few places.
const LAST: usize = 4;
const ENOUGH: Duration = Duration::from_secs(1);
const ENOUGH_OF_MANY: Duration = Duration::from_millis(100);

/// What a service wants of the web server.
pub struct Rules {
    /// Requests at a time, once their heads have been read. A quarter is left for those at the machine itself.
    pub most: usize,
    /// Connections that wait for another request, all together, and how long each does. They are not among those of `most`, and one that
    /// would be too many ends with its answer. Clients are told a second less, so that they don't ask just as it ends.
    pub most_idle: usize,
    pub idle_time: Duration,
    /// For the head of a request to arrive.
    pub head_time: Duration,
    /// Only for a service that programs use, each with a key.
    pub programs: Option<Programs>,
}
/// Who comes to such a service has a place among `most` only once Visit::known_as has been called: before that, there are places for
/// strangers. With other services the web server sees to that as soon as it has the head of a request. A connection may stay after any answer, and requests may ask for the head alone, or have a body that comes in pieces.
pub struct Programs {
    /// The whole answer, head and body, for a request that finds no place. Nothing of it has been read.
    pub full: &'static [u8],
    /// So many of the places can go to those who get something without a key, see Visit::guest. The others are kept for keys.
    pub guests: usize,
}
/// What stands behind an address.
pub trait Service: Send + Sync + 'static {
    fn rules(&self) -> &'static Rules;
    /// Does this address pass on the requests of others?
    fn trusts(&self, _: IpAddr) -> bool {
        false
    }
    /// Does it take PUT and OPTIONS, and want all headers of a request? Its connections stay after each answer whose request was read
    /// whole, unless Visit::stay says otherwise.
    fn takes_files(&self) -> bool {
        false
    }
    /// Headers of every answer, each with its line break.
    fn headers(&self) -> &'static str {
        visit::ALWAYS
    }
    /// Answers a request whose head has been read. The connection ends with the answer, unless Visit::stay is called.
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer>;
}
/// Where a request comes from.
#[derive(Clone)]
pub struct Peer {
    /// The other end of the connection, with its port.
    pub addr: String,
    /// Who sends it, and which address of ours it came to.
    pub client: IpAddr,
    pub server: IpAddr,
}

/// A connection of someone who has not shown a key yet.
struct Stranger {
    sock: Arc<TcpStream>,
    from: IpAddr,
    since: Instant,
}
/// The place of a connection.
enum Place {
    /// It has none: it waits for another request, as one of Rules::most_idle.
    Idle,
    /// One of Rules::most: its number in the crowd, and whether that is someone with a key of his own.
    Busy(u64, bool),
    /// Its number among the strangers.
    Stranger(u64),
}
/// A service and its connections.
struct Site {
    srv: Arc<Server>,
    service: Box<dyn Service>,
    crowd: Crowd,
    idle: AtomicUsize,
    /// By numbers that only grow.
    strangers: Mutex<BTreeMap<u64, Stranger>>,
    next: AtomicU64,
    /// How many are being told that there is no place.
    told: AtomicUsize,
}
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn late() -> io::Error {
    ErrorKind::TimedOut.into()
}

/// Takes the addresses. `at`: an address with a port, or a port alone.
/// `what`: the name of the door.
pub fn listen(at: &str, auth: bool, what: &str) -> io::Result<Vec<TcpListener>> {
    let at = if at.parse::<u16>().is_ok() { format!("127.0.0.1:{at}") } else { at.into() };
    let all: Vec<SocketAddr> = at.to_socket_addrs()?.collect();
    if !auth && all.iter().any(|a| !a.ip().is_loopback()) {
        return Err(io::Error::other(format!("without --auth, {what} can only be opened on this machine: anyone could use it")));
    }
    let mut o = vec![];
    for a in all {
        match TcpListener::bind(a) {
            Ok(l) => o.push(l),
            // "localhost" may name an address this machine does not have
            Err(e) if e.kind() == ErrorKind::AddrNotAvailable && at.starts_with("localhost:") => {}
            Err(e) => return Err(e),
        }
    }
    if o.is_empty() { Err(io::Error::other("no address to listen on")) } else { Ok(o) }
}
/// Serves in threads of its own from now on. `name`: that of the threads. `opened` hears of each address, and its URL. Returns the first.
pub fn start(srv: &Arc<Server>, all: Vec<TcpListener>, name: &str, service: impl Service, opened: impl Fn(SocketAddr, &str)) -> io::Result<SocketAddr> {
    let first = all[0].local_addr()?;
    let site = Arc::new(Site { srv: srv.clone(), service: Box::new(service), crowd: Crowd::default(), idle: AtomicUsize::new(0), strangers: Mutex::default(), next: AtomicU64::new(0), told: AtomicUsize::new(0) });
    for l in all {
        let at = l.local_addr()?;
        let site = site.clone();
        std::thread::Builder::new().name(name.into()).stack_size(64 << 10).spawn(move || {
            loop {
                match l.accept() {
                    Ok((sock, _)) if crate::base::sys::scarce(&sock, 8) => std::thread::sleep(Duration::from_millis(5)), // (and it is closed)
                    Ok((sock, from)) => visit::meet(&site, sock, from),
                    Err(_) => std::thread::sleep(Duration::from_millis(50)), // out of descriptors, most likely
                }
            }
        })?;
        let host = if at.ip().is_loopback() { "localhost".into() } else { at.ip().to_string() };
        let s = if srv.tls.is_some() { "s" } else { "" };
        opened(at, &format!("http{s}://{host}:{}", at.port()));
    }
    Ok(first)
}
/// Warns of a door that others can come to without encryption. `who` they are.
pub fn warn_if_open(srv: &Server, at: SocketAddr, name: &str, who: &str) {
    if !at.ip().is_loopback() && srv.tls.as_ref().is_none_or(|t| t.mode() != 3) {
        report::say('W', "ACCESS", &format!("{name}: {who} on other machines may send their keys and get data without encryption. Use --tlsMode requireTLS, or a web server in front that takes https only"));
    }
}

impl Site {
    fn quits(&self) -> bool {
        self.srv.quit.load(Acquire)
    }
    /// A place for one more request, if there is room for it. `from`: the other end of the connection.
    fn admit(&self, sock: &Arc<TcpStream>, who: Who, from: IpAddr) -> Option<(Place, Arc<Flow>)> {
        // (this one has its thread already. Where there is room for few more, whoever has most of those there are gets no other)
        let most = self.service.rules().most;
        let whole = if work::threads_at_most() < LAST { most.min((self.crowd.len() + 1).max(LAST)) } else { most };
        let most = if from.is_loopback() { whole } else { whole / 4 * 3 };
        let guests = self.service.rules().programs.as_ref().map_or(0, |p| p.guests);
        let known = matches!(who, Who::Asks(_) | Who::Key(_));
        let (n, flow) = Some(()).filter(|_| !self.quits()).and_then(|_| self.crowd.enter(sock, who, most, whole, guests))?;
        Some((Place::Busy(n, known), flow))
    }
    /// A place among the strangers. None: there is none, and nobody had one for long.
    fn knock(&self, sock: &Arc<TcpStream>, from: IpAddr) -> Option<u64> {
        if self.quits() {
            return None;
        }
        // (each costs a thread, so a service with few places has few for strangers too)
        let rules = self.service.rules();
        let (most, most_each) = if rules.programs.is_some() { (MOST_NEW, MOST_NEW_EACH) } else { (rules.most.min(MOST_NEW), (rules.most / 2).min(MOST_NEW_EACH)) };
        // (where the system allows few threads, all doors together leave half of them to others)
        let free = from.is_loopback() || self.service.trusts(from);
        let from = household(from);
        let mut all = lock(&self.strangers);
        let few = (work::threads() / 12).min(all.len().saturating_add(work::threads_at_most())).max(4);
        let (most, most_each) = (most.min(few), most_each.min(few / 2));
        let each = all.len() >= most_each && !free && all.values().filter(|n| n.from == from).count() >= most_each;
        if each || all.len() >= most {
            let mut of: HashMap<IpAddr, usize> = HashMap::new();
            all.values().for_each(|n| *of.entry(n.from).or_default() += 1);
            let mine = of.get(&from).copied().unwrap_or(0);
            let (busy, n) = if each { (from, mine) } else { of.into_iter().max_by_key(|o| o.1)? };
            let enough = if n > mine + 1 { ENOUGH_OF_MANY } else { ENOUGH };
            let old = all.iter().find(|n| n.1.from == busy).filter(|n| n.1.since.elapsed() >= enough).map(|n| *n.0)?;
            // (its own thread sees that and goes)
            let _ = all.remove(&old)?.sock.shutdown(std::net::Shutdown::Both);
        }
        let n = self.next.fetch_add(1, SeqCst);
        all.insert(n, Stranger { sock: sock.clone(), from, since: Instant::now() });
        Some(n)
    }
    /// The place of one more request, if it may come in.
    fn take(&self, sock: &Arc<TcpStream>, from: IpAddr) -> Option<Place> {
        self.knock(sock, from).map(Place::Stranger)
    }
    /// As whom someone at this address asks a service without programs. One that passes on the requests of others has no limit of its own.
    fn asks(&self, from: IpAddr) -> Who {
        Who::Asks(if self.service.trusts(from) { Ipv4Addr::LOCALHOST.into() } else { from })
    }
    /// A place to wait at for another request, if there is one left. Half of them are kept for those who had a place as `was` one of `most`.
    fn rest(&self, was: &Place) -> Option<Place> {
        let most = self.service.rules().most_idle;
        let ok = self.idle.fetch_add(1, SeqCst) < if matches!(was, Place::Busy(_, true)) { most } else { most / 2 };
        if !ok {
            self.idle.fetch_sub(1, SeqCst);
        }
        ok.then_some(Place::Idle)
    }
    /// Gives a place back. False: whoever had it was ended before.
    fn leave(&self, place: &Place) -> bool {
        match place {
            Place::Idle => _ = self.idle.fetch_sub(1, SeqCst),
            Place::Busy(n, _) => return self.crowd.leave(*n),
            Place::Stranger(n) => return lock(&self.strangers).remove(n).is_some(),
        }
        true
    }
}

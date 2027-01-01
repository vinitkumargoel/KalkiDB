//! The requests that are being answered, and who has them. A place costs a thread and memory, so there are only so many, and whoever holds
//! many of them must not keep all others out. So each kind of sender can have a part of the places at most. That alone doesn't help against
//! many senders who take their time together: where a limit is reached, the slowest of those that it is for goes, if it is slow enough.
use super::lock;
use crate::commands::admin::guesses::household;
use std::collections::BTreeMap;
use std::net::{IpAddr, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Someone without a key, and someone with a link, can have so many places from one address.
const EACH_GUEST: usize = 16;
const EACH_LINK: usize = 32;
/// Whoever the server has waited so long for, and who has moved fewer bytes a second meanwhile, may have to go.
const LONG: Duration = Duration::from_secs(10);
const SLOW: u64 = 64 << 10;

/// Whose request it is.
#[derive(Clone, Debug, PartialEq)]
pub enum Who {
    /// Someone that the service has limits of its own for, or none.
    Known,
    /// Someone at this address, who asks for something and may get it or not.
    Asks(IpAddr),
    /// Someone at this address without a key, who gets what is for everyone.
    Guest(IpAddr),
    /// Someone at this address with a link that this key has signed.
    Link(String, IpAddr),
    /// Someone who has this key.
    Key(String),
}
impl Who {
    fn key(&self) -> Option<&str> {
        match self {
            Who::Link(k, _) | Who::Key(k) => Some(k),
            _ => None,
        }
    }
}
/// How fast bytes move on a connection, while the server waits for the other side. What the server does itself doesn't count.
pub(super) struct Flow {
    begun: Instant,
    /// The wait that is going on began so many milliseconds after that. 0: there is none.
    since: AtomicU64,
    /// Milliseconds and bytes. What was long ago counts less and less.
    waited: AtomicU64,
    bytes: AtomicU64,
}
impl Flow {
    pub fn new() -> Flow {
        Flow { begun: Instant::now(), since: AtomicU64::new(0), waited: AtomicU64::new(0), bytes: AtomicU64::new(0) }
    }
    fn now(&self) -> u64 {
        self.begun.elapsed().as_millis() as u64 + 1
    }
    pub fn waits(&self) {
        self.since.store(self.now(), Relaxed);
    }
    pub fn moved(&self, bytes: usize) {
        let waited = self.now().saturating_sub(self.since.swap(0, Relaxed));
        self.count(waited, bytes as u64);
    }
    /// (only the thread of the connection writes)
    fn count(&self, waited: u64, bytes: u64) {
        let (mut w, mut b) = (self.waited.load(Relaxed) + waited, self.bytes.load(Relaxed) + bytes);
        if w > 2 * LONG.as_millis() as u64 {
            (w, b) = (w / 2, b / 2);
        }
        self.waited.store(w, Relaxed);
        self.bytes.store(b, Relaxed);
    }
    /// The bytes a second, if it is so slow that it may go. Never while the server does something: its answer would be lost.
    fn slow(&self) -> Option<u64> {
        let since = self.since.load(Relaxed);
        if since == 0 {
            return None;
        }
        let waited = self.waited.load(Relaxed) + self.now().saturating_sub(since);
        let rate = self.bytes.load(Relaxed) * 1000 / waited.max(1);
        (waited >= LONG.as_millis() as u64 && rate < SLOW).then_some(rate)
    }
}
struct One {
    who: Who,
    sock: Arc<TcpStream>,
    flow: Arc<Flow>,
}
/// By numbers that only grow.
#[derive(Default)]
pub(super) struct Crowd {
    all: Mutex<BTreeMap<u64, One>>,
    next: AtomicU64,
}
type Set<'a> = (Box<dyn Fn(&Who) -> bool + 'a>, usize);
/// The limits that are for this one, the narrowest first. `most`: how many places there are for him and all others, `whole` for everybody,
/// and `guests` for those without a key. This machine has no limit as an address, as a proxy that nobody has told us of could be there.
fn limits(who: &Who, most: usize, whole: usize, guests: usize) -> Vec<Set<'_>> {
    let same = |a: IpAddr, b: IpAddr| household(a) == household(b);
    let mut o: Vec<Set> = vec![];
    match who {
        Who::Asks(at) if !at.is_loopback() => o.push((Box::new(move |w| matches!(w, Who::Asks(a) if same(*a, *at))), whole / 2)),
        Who::Guest(at) => {
            if !at.is_loopback() {
                o.push((Box::new(move |w| matches!(w, Who::Guest(a) if same(*a, *at))), EACH_GUEST.min(guests / 2)));
            }
            o.push((Box::new(|w| matches!(w, Who::Guest(_))), guests));
        }
        Who::Link(_, at) => {
            if !at.is_loopback() {
                o.push((Box::new(move |w| matches!(w, Who::Link(_, a) if same(*a, *at))), EACH_LINK));
            }
            o.push((Box::new(|w| matches!(w, Who::Link(..))), whole / 2));
        }
        _ => {}
    }
    if let Some(k) = who.key() {
        o.push((Box::new(move |w| w.key() == Some(k)), most / 4 * 3));
    }
    o.push((Box::new(|_| true), most));
    o
}
impl Crowd {
    /// Lets one more in, if there is a place. Others who are slow may lose theirs for that.
    pub fn enter(&self, sock: &Arc<TcpStream>, who: Who, most: usize, whole: usize, guests: usize) -> Option<(u64, Arc<Flow>)> {
        let mut all = lock(&self.all);
        let mut go: Vec<u64> = vec![];
        for (of, most) in limits(&who, most, whole, guests) {
            let mine = || all.iter().filter(|(n, o)| of(&o.who) && !go.contains(n));
            if mine().count() >= most {
                let slowest = mine().filter(|(_, o)| o.who != Who::Known).filter_map(|(n, o)| Some((o.flow.slow()?, *n))).min()?;
                go.push(slowest.1);
            }
        }
        for n in go {
            // (its own thread sees that and goes)
            all.remove(&n).iter().for_each(|o| _ = o.sock.shutdown(std::net::Shutdown::Both));
        }
        let (n, flow) = (self.next.fetch_add(1, Relaxed), Arc::new(Flow::new()));
        all.insert(n, One { who, sock: sock.clone(), flow: flow.clone() });
        Some((n, flow))
    }
    /// False: it had lost its place already.
    pub fn leave(&self, n: u64) -> bool {
        lock(&self.all).remove(&n).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn crowd() -> (Crowd, impl Fn(&Crowd, Who) -> Option<u64>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let sock = Arc::new(TcpStream::connect(l.local_addr().unwrap()).unwrap());
        (Crowd::default(), move |c: &Crowd, who| c.enter(&sock, who, 96, 128, 64).map(|p| p.0))
    }
    fn at(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }
    /// How many come in.
    fn all(c: &Crowd, enter: impl Fn(&Crowd, Who) -> Option<u64>, who: impl Fn(u8) -> Who) -> usize {
        (0..200).filter(|n| enter(c, who(*n)).is_some()).count()
    }
    #[test]
    fn nobody_takes_all() {
        let (c, enter) = crowd();
        assert_eq!(all(&c, &enter, |_| Who::Guest(at(1))), 16);
        assert_eq!(all(&c, &enter, |n| Who::Guest(at(n))), 48);
        let (c, enter) = crowd();
        assert_eq!(all(&c, &enter, |_| Who::Link("a".into(), at(1))), 32);
        assert_eq!(all(&c, &enter, |n| Who::Link(n.to_string(), at(n))), 32);
        assert!(enter(&c, Who::Key("b".into())).is_some());
        // a key has the links that it has signed, too
        let (c, enter) = crowd();
        assert_eq!(all(&c, &enter, |n| if n % 2 == 0 { Who::Link("a".into(), at(n)) } else { Who::Key("a".into()) }), 72);
        assert_eq!(all(&c, &enter, |_| Who::Key("b".into())), 24);
        // the newer addresses count by their first half
        let (c, enter) = crowd();
        assert_eq!(all(&c, &enter, |n| Who::Guest(format!("2001:db8::{n:x}").parse().unwrap())), 16);
        // this machine may be a proxy
        assert_eq!(all(&c, &enter, |_| Who::Guest(IpAddr::from([127, 0, 0, 1]))), 48);
    }
    #[test]
    fn one_address_leaves_places() {
        let (c, enter) = crowd();
        assert_eq!(all(&c, &enter, |_| Who::Asks(at(1))), 64);
        assert_eq!(all(&c, &enter, |n| Who::Asks(at(n))), 32);
    }
    #[test]
    fn the_slowest_goes() {
        let (c, enter) = crowd();
        let ids: Vec<u64> = (0..16).map(|_| enter(&c, Who::Guest(at(1))).unwrap()).collect();
        let slow = |i: usize, bytes: u64| {
            let all = lock(&c.all);
            let f = &all[&ids[i]].flow;
            f.count(11_000, bytes);
            f.waits();
        };
        // (one that is fast enough stays)
        slow(3, 11 * SLOW + 1000);
        assert!(enter(&c, Who::Guest(at(1))).is_none());
        slow(5, 5000);
        slow(7, 100);
        assert!(enter(&c, Who::Guest(at(1))).is_some() && !c.leave(ids[7]));
        assert!(enter(&c, Who::Guest(at(1))).is_some() && !c.leave(ids[5]));
        assert!(enter(&c, Who::Guest(at(1))).is_none() && c.leave(ids[3]));
    }
    #[test]
    fn old_speed_is_forgotten() {
        let f = Flow::new();
        f.count(1000, 1 << 30);
        (0..40).for_each(|_| f.count(10_000, 0));
        f.waits();
        assert!(f.slow().is_some());
        f.moved(0);
        assert!(f.slow().is_none());
    }
}

//! A replica set of the cluster: who is primary, who does not answer, and connections that are kept for the next command.
use crate::base::err::*;
use crate::base::work;
use crate::language::expr;
use crate::network::peer::Peer;
use crate::types::bson::*;
use super::answer::{deposed, lost, safe};
use super::choice::{Choice, News, Prefer, Want};
use super::common::{Common, GivenUp};
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long one that asks nothing special waits for a set to have a primary.
pub const PATIENCE: Duration = Duration::from_secs(20);
/// How long the members of a set have to say how they are, all of them together.
pub(super) const HELLO: Duration = Duration::from_secs(2);

/// How long no read asks a member that failed.
const AGAIN: Duration = Duration::from_secs(5);
/// The most threads that wait for one member of a set.
const ASKING: usize = 16;

/// A replica set of the cluster.
pub struct Set {
    /// The shard's name; "config" for the config servers.
    pub id: String,
    /// The name of the replica set.
    pub name: String,
    /// The address that it was made with. Who its members are now is in `hosts`.
    pub(super) told: String,
    pub(super) hosts: Mutex<Vec<String>>,
    pub(super) first: Mutex<Option<String>>,
    idle: Mutex<HashMap<String, Vec<Peer>>>,
    pub(super) turn: AtomicUsize,
    pub(super) ill: Mutex<HashMap<String, Ill>>,
    common: Arc<Common>,
}
/// What speaks against a member of a set. That one is well is not noted: it may have frozen since, and a read would hang there.
#[derive(Default)]
pub(super) struct Ill {
    /// Threads that wait for its answer.
    pub(super) asking: usize,
    /// Reads went on without it, and one of these threads finds out whether it still answers in time.
    pub(super) slow: bool,
    /// It did not. From this moment on it is asked again, by a thread that no read waits for.
    pub(super) failed: Option<Instant>,
    /// How many times in a row.
    misses: u32,
    /// When it last answered, or didn't, and when somebody last asked the others who leads in its place.
    heard: Option<Instant>,
    sought: Option<Instant>,
}
/// Whoever has waited so long for an answer has the member asked whether it is there at all, and so often from then on.
const DOUBT: Duration = Duration::from_secs(3);

/// The time the running command has left, for the one it sends on.
pub fn put_left(o: &mut Vec<u8>) {
    if let Some(l) = work::left() {
        o.i64("maxTimeMS", (l.as_millis() as i64).max(1));
    }
}
pub(super) fn going() -> bool {
    work::look().is_ok() && !crate::base::stop::stopped()
}

/// A command that is on its way to a member.
pub struct Sent {
    set: Arc<Set>,
    pub host: String,
    peer: Option<Peer>,
    /// When it was sent.
    at: Instant,
    /// It opens a transaction there.
    pub first: bool,
    /// It went to the primary, as far as was known.
    led: bool,
}
impl Sent {
    /// When the answer comes, commands that wait for news run again.
    pub fn watch(&self) {
        if let (Some(p), Some(e)) = (&self.peer, self.set.common.answers()) {
            e.once(p.fd(), 0);
        }
    }
    /// Has something come in?
    pub fn ready(&mut self) -> bool {
        self.peer.as_mut().is_some_and(|p| !p.quiet())
    }
    /// Has there been no answer for longer than that? Whoever asked gives it up, as the way there or the member itself may be gone.
    pub fn overdue(&self, most: Duration) -> bool {
        self.age() > most
    }
    pub fn age(&self) -> Duration {
        self.at.elapsed()
    }
    /// Nobody waits for the answer any more. If that took long, the next command is not to run out of time in the same way.
    fn unheard(&self) {
        if self.age() > HELLO / 2 && !crate::base::stop::stopped() {
            self.set.doubt(&self.host);
        }
    }
    /// Gives it up, with all connections that wait for the next command to this member.
    pub fn give_up(self) {
        self.set.lose(&self.host);
    }
    /// Waits for the answer, which may say that the command failed. `most` counts from now.
    pub fn answer(mut self, most: Duration) -> Res<Vec<u8>> {
        let mut p = self.peer.take().unwrap();
        // who is given up loses the connection, which ends the work at the other side
        let gone = std::cell::Cell::new(false);
        let worth = || {
            gone.set(!self.set.worth_waiting(&self.host, self.at, self.led));
            !gone.get()
        };
        let d = match p.recv(Instant::now() + most, &|| going() && worth()) {
            Ok(d) => d,
            Err(e) => {
                if let Err(over) = work::look() {
                    self.unheard();
                    return Err(over);
                }
                self.set.lose(&self.host);
                if gone.get() {
                    return err(HOST_UNREACHABLE, format!("no answer from {}, which does not react any more", self.host));
                }
                return err(e.code, format!("{} at {}", e.msg, self.host));
            }
        };
        self.set.common.clock.note(&d);
        if self.first {
            crate::sharding::across::undo(&self.set.id, opt_int(&d, "code", 0) as i32);
        }
        if deposed(opt_int(&d, "code", 0) as i32) {
            self.set.forget(&self.host);
        }
        self.set.give(&self.host, p);
        Ok(d)
    }
}

impl Drop for Sent {
    fn drop(&mut self) {
        if self.peer.is_some() {
            self.unheard();
        }
    }
}

/// The id of the set that a member uses to send itself commands. No shard can be called this.
pub const OWN: &str = "/self";

impl Set {
    /// The name and the members in name/host:port,host:port
    pub fn read(at: &str) -> Res<(String, Vec<String>)> {
        let (name, hosts) = crate::network::peer::set_address(at)?;
        Ok((name.into(), hosts))
    }
    pub(super) fn new(id: &str, at: &str, common: &Arc<Common>) -> Res<Set> {
        let (name, hosts) = Set::read(at)?;
        Ok(Set { id: id.into(), name, told: at.into(), hosts: Mutex::new(hosts), first: Mutex::new(None), idle: Mutex::default(), turn: AtomicUsize::new(0), ill: Mutex::default(), common: common.clone() })
    }
    #[cfg(test)]
    pub fn of_nobody(id: &str, at: &str) -> Arc<Set> {
        Arc::new(Set::new(id, at, &Common::new(super::Clock::Own(Default::default()))).unwrap())
    }
    /// Has a cursor there ended, by and by.
    pub fn let_go(self: &Arc<Set>, host: &str, db: &str, coll: &str, id: i64) {
        let one = GivenUp { set: self.clone(), host: host.into(), db: db.into(), coll: coll.into(), id };
        self.common.given_up.lock().unwrap_or_else(|e| e.into_inner()).push(one);
    }
    /// The end of a command that goes there.
    pub fn put_common(&self, o: &mut Vec<u8>, db: &str) {
        self.common.clock.put(o);
        o.str("$db", db);
    }
    pub fn at(&self) -> String {
        format!("{}/{}", self.name, self.hosts.lock().unwrap().join(","))
    }
    pub fn hosts(&self) -> Vec<String> {
        self.hosts.lock().unwrap().clone()
    }
    pub fn merge(&self, at: &str) {
        let mut h = self.hosts.lock().unwrap();
        for x in at.split_once('/').map_or("", |x| x.1).split(',').filter(|x| !x.is_empty()) {
            if !h.iter().any(|y| y == x) {
                h.push(x.into());
            }
        }
    }
    fn forget(&self, host: &str) {
        let mut f = self.first.lock().unwrap();
        if f.as_deref() == Some(host) {
            *f = None;
        }
    }
    /// One connection to this member turned out dead, so the others that wait there are not to be trusted either.
    fn lose(&self, host: &str) {
        self.forget(host);
        let gone = self.idle.lock().unwrap().remove(host);
        drop(gone); // not under the lock
    }
    fn take(&self, host: &str, most: Duration) -> Res<Peer> {
        self.spare(host).map_or_else(|| Peer::dial(host, most), Ok)
    }
    /// A connection that is open already.
    pub(super) fn spare(&self, host: &str) -> Option<Peer> {
        loop {
            let mut p = self.idle.lock().unwrap().get_mut(host).and_then(|v| v.pop())?;
            if p.fresh() {
                return Some(p);
            }
        }
    }
    fn give(&self, host: &str, p: Peer) {
        let mut all = self.idle.lock().unwrap();
        if !all.contains_key(host) {
            all.insert(host.into(), vec![]);
        }
        let v = all.get_mut(host).unwrap();
        v.retain(|p| !p.old());
        v.push(p);
    }
    fn hello(&self, host: &str, most: Duration) -> Res<Vec<u8>> {
        let mut p = self.take(host, most)?;
        let d = p.call(&hello(), most)?;
        self.common.clock.note(&d);
        self.give(host, p);
        Ok(d)
    }
    /// What a member says of itself.
    pub fn hello_of(&self, host: &str, most: Duration) -> Res<Vec<u8>> {
        self.hello(host, most)
    }
    /// Asks the primary who the members are now. Gives their addresses, as `at` does.
    pub fn renewed(&self) -> Res<String> {
        let mut h = self.primary(Instant::now())?;
        let mut d = self.hello(&h, HELLO);
        if d.is_err() {
            // (the one that was primary may be gone)
            self.lose(&h);
            h = self.primary(Instant::now())?;
            d = self.hello(&h, HELLO).inspect_err(|_| self.lose(&h));
        }
        let d = d?;
        if !opt_bool(&d, "isWritablePrimary", false) || opt_str(&d, "setName") != Some(&self.name) {
            self.forget(&h);
            return self.nobody(Prefer::Primary, &[]);
        }
        self.leads(&h, &d);
        Ok(self.at())
    }
    /// Takes note of whether a member answered.
    pub(super) fn answered(&self, host: &str, yes: bool) {
        let mut ill = self.ill.lock().unwrap();
        if yes {
            ill.get_mut(host).into_iter().for_each(|x| (x.failed, x.misses, x.heard) = (None, 0, Some(Instant::now())));
        } else {
            let x = ill.entry(host.into()).or_default();
            (x.failed, x.misses, x.heard) = (Some(Instant::now() + AGAIN), x.misses + 1, Some(Instant::now()));
            drop(ill);
            let gone = self.idle.lock().unwrap().remove(host);
            drop(gone);
        }
    }
    /// 0: nothing speaks against this member, 1: it is slow, 2: it failed. That is found out anew when it is time.
    pub(super) fn ill(self: &Arc<Set>, host: &str) -> usize {
        let (level, again) = self.ill.lock().unwrap().get(host).map_or((0, false), |x| match x.failed {
            Some(t) => (2, x.asking == 0 && t <= Instant::now()),
            None => ((x.slow && x.asking > 0) as usize, false),
        });
        if again {
            self.apart(host, None, Instant::now() + HELLO, None);
        }
        level
    }
    /// Has a member asked whether it is there, unless that has just been done.
    fn doubt(self: &Arc<Set>, host: &str) {
        let asked = self.ill.lock().unwrap().get(host).is_some_and(|x| x.asking > 0 || x.heard.is_some_and(|t| t.elapsed() < DOUBT));
        if !asked && self.id != OWN {
            self.apart(host, None, Instant::now() + HELLO, None);
        }
    }
    /// Is an answer still to be expected from this member, for which somebody has waited since `at`? A process that is frozen keeps its connections
    /// open, and its set goes on with another primary. `led`: it was the primary then. One that is only busy is waited for.
    fn worth_waiting(self: &Arc<Set>, host: &str, at: Instant, led: bool) -> bool {
        if at.elapsed() < DOUBT || self.id == OWN {
            return true;
        }
        self.doubt(host);
        if led { !self.replaced(host) } else { self.ill.lock().unwrap().get(host).is_none_or(|x| x.misses < 3) }
    }
    /// Has another taken over from this primary, which does not answer? The others are asked from time to time.
    fn replaced(&self, host: &str) -> bool {
        let (silent, seek) = self.ill.lock().unwrap().get_mut(host).map_or((false, false), |x| {
            let seek = x.misses > 0 && x.sought.is_none_or(|t| t.elapsed() > DOUBT);
            if seek {
                x.sought = Some(Instant::now());
            }
            (x.misses > 0, seek)
        });
        if seek {
            self.forget(host);
            let _ = self.look(work::left().map_or(HELLO, |l| l.min(HELLO)).max(LEAST));
        }
        silent && self.first.lock().unwrap().as_ref().is_some_and(|f| f != host)
    }
    /// A thread waits for a member's answer: to a question sent already, or to one on a new connection, since opening that blocks.
    /// Says whether there was room for one more.
    pub(super) fn apart(self: &Arc<Set>, host: &str, p: Option<Peer>, end: Instant, tell: Option<News>) -> bool {
        {
            let mut ill = self.ill.lock().unwrap();
            let x = ill.entry(host.into()).or_default();
            if x.asking >= ASKING {
                return false;
            }
            x.asking += 1;
        }
        let done = |s: &Set, h: &str| s.ill.lock().unwrap().get_mut(h).into_iter().for_each(|x| (x.asking, x.slow) = (x.asking - 1, false));
        let (s, h) = (self.clone(), host.to_string());
        let work = move || {
            let r = match p {
                Some(p) => s.hear(&h, p, end),
                None => s.hello(&h, end.saturating_duration_since(Instant::now()).max(LEAST)),
            };
            s.answered(&h, r.is_ok());
            done(&s, &h);
            if let Some((tx, mut bell)) = tell {
                let _ = tx.send((h, r));
                let _ = bell.write(&[0]);
            }
        };
        std::thread::Builder::new().name("hello".into()).stack_size(1 << 20).spawn(work).map_err(|_| done(self, host)).is_ok()
    }
    /// The answer to a question that was sent.
    pub(super) fn hear(&self, host: &str, mut p: Peer, end: Instant) -> Res<Vec<u8>> {
        let d = p.recv(end.max(Instant::now() + LEAST), &|| true)?;
        self.common.clock.note(&d);
        self.give(host, p);
        Ok(d)
    }
    /// Takes note of a primary, which knows best who belongs to the set.
    pub(super) fn leads(&self, host: &str, d: &[u8]) {
        *self.hosts.lock().unwrap() = members(d);
        *self.first.lock().unwrap() = Some(host.into());
    }
    /// Asks the members which of them is primary, and which others there are.
    fn look(&self, most: Duration) -> Res<Vec<(String, Vec<u8>)>> {
        let mut seen = vec![];
        let mut todo = self.hosts();
        {
            let ill = self.ill.lock().unwrap();
            todo.sort_by_key(|h| ill.get(h).is_some_and(|x| x.failed.is_some()));
        }
        let mut asked: Vec<String> = vec![];
        let mut last = Err { code: FAILED_TO_SATISFY_READ_PREFERENCE, msg: String::new(), extra: vec![] };
        while let Some(h) = (!todo.is_empty()).then(|| todo.remove(0)) {
            if asked.contains(&h) {
                continue;
            }
            asked.push(h.clone());
            let r = self.hello(&h, most);
            self.answered(&h, r.is_ok());
            match r {
                Ok(d) => {
                    if opt_str(&d, "setName").is_some_and(|n| n != self.name) {
                        last = Err { code: FAILED_TO_SATISFY_READ_PREFERENCE, msg: format!("{h} belongs to the replica set {}", opt_str(&d, "setName").unwrap()), extra: vec![] };
                        continue;
                    }
                    let members = members(&d);
                    let first = opt_bool(&d, "isWritablePrimary", false) && opt_str(&d, "setName").is_some();
                    if let Some(p) = opt_str(&d, "primary").filter(|_| !first) {
                        todo.insert(0, p.into());
                    }
                    if first {
                        self.leads(&h, &d);
                    }
                    todo.extend(members);
                    seen.push((h, d));
                    if first {
                        // it goes first, so that a caller finds it there
                        seen.rotate_right(1);
                        return Ok(seen);
                    }
                }
                Err(e) => last = e,
            }
        }
        if seen.is_empty() { Err(last) } else { Ok(seen) }
    }
    pub(super) fn nobody<T>(&self, how: Prefer, tags: &[u8]) -> Res<T> {
        let tags = if tags.is_empty() { String::new() } else { format!(", tags: {}", crate::types::show::json(&V::new(ARRAY, tags).el())) };
        err(FAILED_TO_SATISFY_READ_PREFERENCE, format!("Could not find host matching read preference {{ mode: \"{}\"{tags} }} for set {}", how.name(), self.name))
    }
    pub fn primary(&self, until: Instant) -> Res<String> {
        loop {
            let known = self.first.lock().unwrap().clone();
            if let Some(h) = known {
                // (one that is only busy is still the one to ask)
                if self.replaced(&h) {
                    continue;
                }
                return Ok(h);
            }
            let _ = self.look(Duration::from_secs(2));
            if self.first.lock().unwrap().is_some() {
                continue;
            }
            work::look()?;
            if Instant::now() >= until || crate::base::stop::stopped() {
                return self.nobody(Prefer::Primary, &[]);
            }
            crate::base::waits::pause(Duration::from_millis(50));
        }
    }
    /// The same for a command that must not be sent twice: it is asked first whether it still is. After a change it would refuse the command, and
    /// nobody could tell whether something had been done.
    pub fn leader(&self, until: Instant) -> Res<String> {
        loop {
            let h = self.primary(until)?;
            match self.hello(&h, HELLO) {
                Ok(d) if opt_bool(&d, "isWritablePrimary", false) => return Ok(h),
                Ok(_) => self.forget(&h),
                Err(_) => self.lose(&h),
            }
            work::look()?;
            if Instant::now() >= until || crate::base::stop::stopped() {
                return self.nobody(Prefer::Primary, &[]);
            }
            crate::base::waits::pause(Duration::from_millis(30));
        }
    }
    /// Begins to look for a member to read from. Every member is asked, so that nobody reads from one that is down or behind in copying.
    pub fn choose(self: &Arc<Set>, want: Want) -> Choice {
        Choice::begin(self.clone(), want)
    }
    pub fn send(self: &Arc<Set>, host: &str, body: &[u8], seqs: &[(&str, &[u8])]) -> Res<Sent> {
        let fail = |e: Err| {
            self.lose(host);
            Err { msg: format!("{} at {host}", e.msg), ..e }
        };
        let named = with_roles(body);
        // What the other side does because of this command must come after all that this server knows of: a cluster is restored to one
        // moment, by these times. (Most commands bring theirs)
        let body = named.as_deref().unwrap_or(body);
        let timed = (self.id != OWN && get(body, b"$clusterTime").is_none()).then(|| {
            doc(|o| {
                iter(body).for_each(|e| o.el(&e));
                self.common.clock.put(o);
            })
        });
        let led = self.first.lock().unwrap().as_deref() == Some(host);
        let mut p = self.take(host, Duration::from_secs(5)).map_err(fail)?;
        p.send(timed.as_deref().unwrap_or(body), seqs, Duration::from_secs(60)).map_err(fail)?;
        Ok(Sent { set: self.clone(), host: host.into(), peer: Some(p), at: Instant::now(), first: false, led })
    }
    /// Runs a command at the primary, and again when that changes meanwhile: only for commands that may run twice.
    pub fn ask(self: &Arc<Set>, body: &[u8], most: Duration) -> Res<Vec<u8>> {
        if self.id == OWN {
            // work that this member began ends when it is not primary any more
            let h = self.hosts().first().cloned().unwrap_or_default();
            return self.send(&h, body, &[])?.answer(most).and_then(|d| safe(body, d));
        }
        let end = Instant::now() + most;
        loop {
            let r = self.primary(end).and_then(|h| self.send(&h, body, &[])).and_then(|s| s.answer(end.saturating_duration_since(Instant::now()).max(Duration::from_millis(10)))).and_then(|d| safe(body, d));
            match r {
                Err(e) if (lost(e.code) || deposed(e.code)) && Instant::now() < end && !crate::base::stop::stopped() => {
                    work::look()?;
                    crate::base::waits::pause(Duration::from_millis(30));
                }
                r => return r,
            }
        }
    }
}

/// A router's command with the roles of the user it is for: a shard only sees that a member asks, and expressions may speak of them.
fn with_roles(body: &[u8]) -> Option<Vec<u8>> {
    if !crate::sharding::router::on() || !matches!(iter(body).next()?.key, b"find" | b"aggregate" | b"count" | b"distinct" | b"update" | b"delete" | b"findAndModify" | b"explain" | b"mapReduce") {
        return None;
    }
    let roles = expr::roles();
    (roles.t == ARRAY && !is_empty(&roles.b)).then(|| {
        doc(|o| {
            iter(body).for_each(|e| o.el(&e));
            o.raw(ARRAY, b"_roles", &roles.b);
        })
    })
}

/// The members of a set, as one of them names them.
pub(super) fn members(d: &[u8]) -> Vec<String> {
    ["hosts", "passives"].iter().flat_map(|k| get(d, k.as_bytes())).flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect()
}
pub(super) fn hello() -> Vec<u8> {
    doc(|o| {
        o.i32("hello", 1);
        o.str("$db", "admin");
    })
}
/// The time that is left at least, so that what has come in already is read.
const LEAST: Duration = Duration::from_millis(10);

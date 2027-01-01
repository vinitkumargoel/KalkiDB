//! Which member of a set a read goes to. All are asked at once how they are.
use crate::base::err::*;
use crate::base::{sys, work};
use crate::network::peer::Peer;
use crate::types::bson::*;
use super::set::{HELLO, Set, going, hello, members};
use std::io::Read;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// How long a read that has a member to go to waits for the others, among which it would choose by turns.
const GRACE: Duration = Duration::from_millis(50);

/// Which member of a set a read may go to.
#[derive(Clone, Copy, PartialEq)]
pub enum Prefer {
    Primary,
    PrimaryFirst,
    Secondary,
    SecondaryFirst,
    Any,
}
impl Prefer {
    pub(super) fn name(self) -> &'static str {
        ["primary", "primaryPreferred", "secondary", "secondaryPreferred", "nearest"][self as usize]
    }
}

/// What a command's $readPreference asks of the member that it is read from.
#[derive(Clone)]
pub struct Want {
    pub(super) how: Prefer,
    /// The array of tag sets, which are tried in order. Empty: any member.
    tags: Vec<u8>,
    /// How many milliseconds a secondary's last write may be older than the primary's. 0: any number.
    stale: i64,
}
impl Want {
    pub const PRIMARY: Want = Want { how: Prefer::Primary, tags: Vec::new(), stale: 0 };
    pub fn of(body: &[u8]) -> Want {
        let p = opt_doc(body, "$readPreference");
        let how = match opt_str(p, "mode") {
            Some("primaryPreferred") => Prefer::PrimaryFirst,
            Some("secondary") => Prefer::Secondary,
            Some("secondaryPreferred") => Prefer::SecondaryFirst,
            Some("nearest") => Prefer::Any,
            _ => return Want::PRIMARY,
        };
        let tags = get(p, b"tags").filter(|t| t.t == ARRAY && t.items().next().is_some()).map_or(vec![], |t| t.v.to_vec());
        Want { how, tags, stale: opt_int(p, "maxStalenessSeconds", 0).max(0).saturating_mul(1000) }
    }
    /// The first of the tag sets that a member with these tags fits. {} fits every member.
    fn rank(&self, tags: &[u8]) -> Option<usize> {
        if self.tags.is_empty() {
            return Some(0);
        }
        iter(&self.tags).position(|set| set.t == DOC && iter(set.v).all(|want| want.as_str().is_some_and(|v| get(tags, want.key).and_then(|t| t.as_str()) == Some(v))))
    }
}

/// Where threads put answers, and a pipe that wakes who waits for them.
pub(super) type News = (mpsc::Sender<(String, Res<Vec<u8>>)>, sys::Horn);
/// A member that was asked how it is.
struct Open {
    host: String,
    /// Where its answer comes in, unless a thread waits for that.
    line: Option<Peer>,
    /// False as long as there are too many of these threads.
    sent: bool,
}
/// What a member that may be read from said of itself.
struct Seen {
    host: String,
    primary: bool,
    /// The first of the wanted tag sets that it fits.
    rank: Option<usize>,
    /// The date of the last write it has, in milliseconds.
    wrote: Option<i64>,
}
/// The search for a member to read from. All are asked at once.
pub struct Choice {
    pub set: Arc<Set>,
    want: Want,
    end: Instant,
    open: Vec<Open>,
    asked: Vec<String>,
    /// Who may be read from.
    seen: Vec<Seen>,
    news: Option<(mpsc::Receiver<(String, Res<Vec<u8>>)>, sys::Ear, News)>,
}
impl Choice {
    /// Asks the members, unless it is known already who it is.
    pub(super) fn begin(set: Arc<Set>, want: Want) -> Choice {
        let how = want.how;
        let mut c = Choice { set, want, end: Instant::now(), open: vec![], asked: vec![], seen: vec![], news: None };
        if how != Prefer::Primary && c.known().is_none() {
            c.ask(c.set.hosts().into_iter().filter(|h| c.set.ill(h) == 0).collect());
        }
        c
    }
    /// The primary, for those who want it before all others.
    fn known(&self) -> Option<String> {
        self.set.first.lock().unwrap().clone().filter(|_| self.want.how == Prefer::PrimaryFirst)
    }
    fn ask(&mut self, hosts: Vec<String>) {
        self.end = Instant::now() + HELLO;
        for host in hosts {
            self.asked.push(host.clone());
            let mut o = Open { host, line: None, sent: false };
            self.put(&mut o);
            self.open.push(o);
        }
    }
    fn put(&mut self, o: &mut Open) {
        o.line = self.set.spare(&o.host).and_then(|mut p| p.send(&hello(), &[], HELLO).is_ok().then_some(p));
        o.sent = o.line.is_some() || self.news().is_some_and(|n| self.set.apart(&o.host, None, self.end, Some(n)));
    }
    fn news(&mut self) -> Option<News> {
        if self.news.is_none() {
            let ((tx, rx), (r, w)) = (mpsc::channel(), sys::horn().ok()?);
            self.news = Some((rx, r, (tx, w)));
        }
        let (tx, w) = &self.news.as_ref()?.2;
        Some((tx.clone(), w.try_clone().ok()?))
    }
    fn heard(&mut self, host: String, r: Res<Vec<u8>>) {
        let Ok(d) = r else { return };
        if opt_str(&d, "setName").is_some_and(|n| n != self.set.name) {
            return;
        }
        let first = opt_bool(&d, "isWritablePrimary", false);
        if first && !self.want.tags.is_empty() {
            // one that the tags ask for may be a member that this server was not told of
            let mut hosts = self.set.hosts.lock().unwrap();
            for h in members(&d) {
                if !hosts.contains(&h) {
                    hosts.push(h);
                }
            }
        }
        if self.want.how == Prefer::PrimaryFirst {
            if first && opt_str(&d, "setName").is_some() {
                self.set.leads(&host, &d);
            } else if let Some(p) = opt_str(&d, "primary").filter(|p| !self.asked.iter().any(|h| h == p) && self.set.ill(p) == 0) {
                self.ask(vec![p.into()]); // it may be one that this server was not told of
            }
        }
        if first || opt_bool(&d, "secondary", false) {
            let wrote = get(opt_doc(&d, "lastWrite"), b"lastWriteDate").filter(|e| e.t == DATE).map(|e| rd64(e.v) as i64);
            self.seen.push(Seen { host, primary: first, rank: self.want.rank(opt_doc(&d, "tags")), wrote });
        }
    }
    /// Those that it likes to read from, and those that it takes if there is none of these. Tags choose among secondaries,
    /// and with nearest among all; a secondary that is too far behind the primary, or else the newest one, is out.
    fn fit(&self) -> (Vec<&Seen>, Vec<&Seen>) {
        let primary = || self.seen.iter().filter(|x| x.primary).collect::<Vec<_>>();
        let newest = primary().first().map_or_else(|| self.seen.iter().filter_map(|x| x.wrote).max(), |p| p.wrote);
        let fresh = |x: &Seen| x.primary || self.want.stale == 0 || newest.zip(x.wrote).is_none_or(|(n, w)| n - w <= self.want.stale);
        let tagged = |all: bool| {
            let may = || self.seen.iter().filter(|x| (all || !x.primary) && x.rank.is_some() && fresh(x));
            let best = may().filter_map(|x| x.rank).min();
            may().filter(|x| x.rank == best).collect::<Vec<_>>()
        };
        match self.want.how {
            Prefer::Primary => (primary(), vec![]),
            Prefer::PrimaryFirst => (primary(), tagged(false)),
            Prefer::Secondary => (tagged(false), vec![]),
            Prefer::SecondaryFirst => (tagged(false), primary()),
            Prefer::Any => (tagged(true), vec![]),
        }
    }
    /// Is there one that no answer still to come would put aside? (The primary says how old is too old.)
    fn found(&self) -> bool {
        let top = |x: &&Seen| self.want.how == Prefer::PrimaryFirst || x.rank == Some(0) && (self.want.stale == 0 || self.seen.iter().any(|p| p.primary));
        self.fit().0.first().is_some_and(top)
    }
    /// Waits until everybody has answered, or for as long as it makes sense.
    fn wait(&mut self, last: bool) -> Res<()> {
        let mut since = None;
        while !self.open.is_empty() {
            let now = Instant::now();
            let found = self.found();
            if found && self.want.how == Prefer::PrimaryFirst {
                self.open.clear();
                break;
            }
            let until = if found { self.end.min(*since.get_or_insert(now) + GRACE) } else { self.end };
            // what others found out meanwhile is as good
            if !last {
                let ill = self.set.ill.lock().unwrap();
                self.open.retain(|o| !o.sent || ill.get(&o.host).is_none_or(|x| x.failed.is_none()));
            }
            let fds = self.open.iter().map(|o| o.line.as_ref().map(|p| p.fd())).chain(self.news.as_ref().map(|n| Some(sys::sock(&n.1))));
            let most = if self.open.iter().any(|o| !o.sent) { 5 } else { 50 };
            let left = until.saturating_duration_since(now).as_micros().div_ceil(1000).min(most) as i32;
            let ready = sys::wait_for(fds, left);
            let rung = ready.get(self.open.len()).is_some_and(|r| *r);
            for i in (0..self.open.len()).rev().filter(|i| ready[*i]) {
                let o = self.open.swap_remove(i);
                let r = self.set.hear(&o.host, o.line.unwrap(), self.end);
                self.set.answered(&o.host, r.is_ok());
                self.heard(o.host, r);
            }
            if let Some((rx, bell, _)) = &mut self.news {
                if rung {
                    let _ = bell.read(&mut [0; 64]);
                }
                for (h, r) in rx.try_iter().collect::<Vec<_>>() {
                    if let Some(i) = self.open.iter().position(|o| o.host == h) {
                        self.open.swap_remove(i);
                        self.heard(h, r);
                    }
                }
            }
            for mut o in std::mem::take(&mut self.open) {
                if !o.sent {
                    self.put(&mut o);
                }
                self.open.push(o);
            }
            if !going() {
                work::look()?;
                break;
            }
            if left == 0 {
                for o in std::mem::take(&mut self.open).into_iter().filter(|o| o.sent) {
                    if until == self.end {
                        self.set.answered(&o.host, false);
                    } else {
                        if o.line.is_some() && self.set.ill(&o.host) == 0 {
                            self.set.apart(&o.host, o.line, self.end, None);
                        }
                        self.set.ill.lock().unwrap().get_mut(&o.host).into_iter().for_each(|x| x.slow = x.asking > 0);
                    }
                }
            }
        }
        Ok(())
    }
    pub fn member(mut self, until: Instant) -> Res<String> {
        if self.want.how == Prefer::Primary {
            return self.set.primary(until);
        }
        loop {
            if let Some(h) = self.known() {
                return Ok(h);
            }
            // who is slow is asked before a read takes what it likes less, who failed only before it would fail
            for level in 0..3 {
                if level > 0 {
                    self.ask(self.set.hosts().into_iter().filter(|h| !self.asked.contains(h) && self.set.ill(h) <= level).collect());
                }
                self.wait(level == 2)?;
                let (mut may, other) = self.fit();
                if may.is_empty() && level > 0 {
                    may = other;
                }
                if !may.is_empty() {
                    may.sort_by(|a, b| a.host.cmp(&b.host));
                    return Ok(may[self.set.turn.fetch_add(1, Relaxed) % may.len()].host.clone());
                }
            }
            work::look()?;
            if Instant::now() >= until || crate::base::stop::stopped() {
                return self.set.nobody(self.want.how, &self.want.tags);
            }
            crate::base::waits::pause(Duration::from_millis(50));
            self = self.set.choose(self.want);
        }
    }
}

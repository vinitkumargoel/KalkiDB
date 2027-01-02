//! What commands that wait for news wait for, so that a write has only those look again that it may concern. The log is read
//! once for all of them. In doubt they look: an event that nobody is told of is worse than a look in vain.
use crate::commands::cmd::Server;
use crate::commands::follow::{Names, Reader};
use crate::base::lock::Mutex;
use crate::language::wish::Wish;
use crate::storage::log::{NOTE, SEG};
use crate::storage::oplog::HIDDEN;
use crate::storage::store::{Coll, Db};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};
mod keys;
use keys::Keys;

/// Records read at a time. Whoever is further behind, because nobody has waited for a while, starts again at the end.
const MOST: usize = 200_000;
/// Scopes remembered, about.
const SCOPES: usize = 10_000;
/// However quiet it is, a waiting command looks this often. Its cursor would be taken for forgotten otherwise.
const LOOK: Duration = Duration::from_secs(10);
/// Places remembered of one scope.
const PLACES: usize = 32;

/// What a waiting command has to hear of.
pub enum News {
    /// Changes of the replica set itself.
    Set,
    Any,
    /// Changes in one place.
    Of(Watch),
    /// Nothing but this time, as when there is more to read already and it is others' turn first.
    At(Instant),
}
impl News {
    /// When a command that may wait until then looks again in any case.
    pub fn look(&self, until: Instant) -> Instant {
        if let News::At(t) = self { until.min(*t) } else { look(until) }
    }
}
/// When a command that may wait until then looks again without any news.
pub fn look(until: Instant) -> Instant {
    until.min(Instant::now() + LOOK)
}
/// What a cursor that has given everything waits for.
pub enum Place {
    /// Events of a collection, a database or, with an empty name, the cluster, behind an optime. In a collection it may be known which
    /// documents they have to be about.
    Scope(String, u64, Option<Arc<Wish>>),
    /// Another version of a capped collection's data.
    Tail(Arc<Coll>, u64),
}
/// A command that waits for changes in one place. It counts as such for as long as this lives.
pub struct Watch {
    book: Arc<Book>,
    place: Place,
    turn: u64,
}
impl Drop for Watch {
    fn drop(&mut self) {
        let mut p = self.book.pages();
        match &self.place {
            Place::Scope(s, _, Some(w)) => p.keys.leave(s, w),
            Place::Scope(s, _, None) => p.scopes.get_mut(s).unwrap().waiting -= 1,
            Place::Tail(c, _) => {
                let k = Arc::as_ptr(c) as usize;
                let t = p.tails.get_mut(&k).unwrap();
                t.waiting -= 1;
                if t.waiting == 0 {
                    p.tails.remove(&k);
                }
            }
        }
        drop(p);
        self.book.waiting.fetch_sub(1, SeqCst);
    }
}
/// Counts a command that waits for any news, for as long as it does.
pub struct Waits(Arc<Server>);
impl Waits {
    pub fn new(srv: &Arc<Server>) -> Waits {
        srv.bell.asleep.fetch_add(1, SeqCst);
        Waits(srv.clone())
    }
}
impl Drop for Waits {
    fn drop(&mut self) {
        self.0.bell.asleep.fetch_sub(1, SeqCst);
    }
}

/// A place in the log: a segment's number and a position in it.
type At = (u64, u64);
#[derive(Default)]
struct Scope {
    waiting: usize,
    /// The optime of the last change of which it is not known where it is.
    lost: u64,
    /// Changes after that: the optime of the last of some, and where the first of them is. Who has slept for long goes there at once.
    places: VecDeque<(u64, At)>,
}
impl Scope {
    fn last(&self) -> u64 {
        self.places.back().map_or(self.lost, |p| p.0)
    }
    /// Notes a change. `known`: the changes before this optime have been noted in an earlier round of reading.
    fn note(&mut self, ts: u64, at: At, known: u64) {
        match self.places.back_mut() {
            Some(p) if p.0 > known => p.0 = ts,
            _ => self.places.push_back((ts, at)),
        }
        if self.places.len() > PLACES
            && let Some((_, at)) = self.places.pop_front()
        {
            self.places[0].1 = at; // the oldest two become one
        }
    }
    /// Notes a change if somebody waits for it, and else only when it was. Does somebody?
    fn hear(&mut self, ts: u64, at: At, known: u64) -> bool {
        if self.waiting > 0 {
            self.note(ts, at, known);
            return true;
        }
        (self.lost, self.places) = (ts, VecDeque::new());
        false
    }
    /// Where the first change behind an optime is, or something before it.
    fn first(&self, seen: u64) -> Option<At> {
        self.places.iter().find(|p| p.0 > seen).map(|p| p.1)
    }
}
struct Tail {
    coll: Arc<Coll>,
    /// The version that was told of last.
    ver: u64,
    waiting: usize,
}
/// What has happened where.
#[derive(Default)]
pub struct Book {
    pages: Mutex<Pages>,
    /// How many wait for changes in one place.
    pub waiting: AtomicUsize,
    /// How often there was something that everyone has to look at.
    pub turn: AtomicU64,
}
#[derive(Default)]
pub struct Pages {
    /// The log has been read up to `upto`, and the next record is there. None: it could not be read.
    log: Option<Reader>,
    names: Names,
    upto: u64,
    /// The changes that everyone has to look at: of the catalog, or those that have not been read.
    all: Scope,
    scopes: HashMap<String, Scope>,
    /// The same for those who want only certain documents.
    keys: Keys,
    tails: HashMap<usize, Tail>,
    /// Something has been read that somebody waits for, and the bell has not been rung for it.
    due: bool,
}
impl Book {
    fn pages(&self) -> MutexGuard<'_, Pages> {
        self.pages.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// `turn`: what it was before the command looked.
    pub fn watch(self: &Arc<Book>, mut place: Place, turn: u64) -> Watch {
        self.waiting.fetch_add(1, SeqCst);
        let mut p = self.pages();
        if let Place::Scope(s, _, wish) = &mut place
            && let Some(w) = wish
        {
            let last = p.scopes.get(s).map_or(0, Scope::last);
            if !p.keys.watch(s, w, last) {
                *wish = None;
            }
        }
        match &place {
            Place::Scope(_, _, Some(_)) => {}
            Place::Scope(s, _, None) => match p.scopes.get_mut(s) {
                Some(s) => s.waiting += 1,
                None => {
                    // nothing is known of it: that is why it is not here
                    p.scopes.insert(s.clone(), Scope { waiting: 1, ..Scope::default() });
                }
            },
            Place::Tail(c, ver) => p.tails.entry(Arc::as_ptr(c) as usize).or_insert_with(|| Tail { coll: c.clone(), ver: *ver, waiting: 0 }).waiting += 1,
        }
        drop(p);
        Watch { book: self.clone(), place, turn }
    }
    /// What has happened up to now.
    pub fn open(&self, db: &Db) -> MutexGuard<'_, Pages> {
        let mut p = self.pages();
        p.read_on(db);
        p
    }
    /// Must a command that waits be told? Whoever asks rings the bell then.
    pub fn due(&self, db: &Db) -> bool {
        let mut p = self.open(db);
        let mut due = std::mem::take(&mut p.due);
        for t in p.tails.values_mut() {
            let ver = t.coll.version();
            due |= ver != Some(t.ver) || t.coll.is_dropped();
            t.ver = ver.unwrap_or(t.ver);
        }
        due
    }
    /// Where to go on in the log for who has read it up to `seen`, and up to where nothing on the way concerns the scope, or the
    /// documents in it that are wanted.
    pub fn past(&self, db: &Db, scope: &str, wish: Option<&Wish>, seen: u64) -> Option<(At, u64)> {
        let p = self.open(db);
        let end = p.log.as_ref()?.place()?;
        let first = match (wish.and_then(|w| p.keys.first(scope, w, seen)), p.scopes.get(scope)) {
            (Some(at), _) => at,
            (None, Some(s)) if s.lost > seen => return None,
            (None, s) => s.and_then(|s| s.first(seen)),
        };
        if p.all.lost > seen {
            return None;
        }
        match [p.all.first(seen), first].into_iter().flatten().min() {
            Some(at) => Some((at, seen)),
            None => (p.upto > seen).then_some((end, p.upto)),
        }
    }
}
impl Pages {
    /// Has something happened there behind an optime?
    fn told(&self, scope: &str, seen: u64) -> bool {
        self.all.last() > seen || self.scopes.get(scope).is_some_and(|s| s.last() > seen)
    }
    pub fn concerns(&self, w: &Watch) -> bool {
        w.turn != w.book.turn.load(SeqCst)
            || match &w.place {
                Place::Scope(s, seen, None) => self.told(s, *seen),
                Place::Scope(s, seen, Some(w)) => self.all.last() > *seen || self.keys.told(s, w, *seen).unwrap_or(true),
                Place::Tail(c, ver) => c.is_dropped() || c.version() != Some(*ver),
            }
    }
    /// Notes a change in a scope, or one for everyone.
    fn note(&mut self, scope: Option<&str>, ts: u64, at: At) {
        let known = self.upto;
        let Some(scope) = scope else {
            self.due = true;
            return self.all.note(ts, at, known);
        };
        match self.scopes.get_mut(scope) {
            Some(s) => self.due |= s.hear(ts, at, known),
            None => _ = self.scopes.insert(scope.into(), Scope { lost: ts, ..Scope::default() }),
        }
    }
    /// Reads what is new in the log, as far as change streams may tell of it.
    fn read_on(&mut self, db: &Db) {
        let upto = db.committed();
        if upto <= self.upto || !db.log.replicated() {
            return;
        }
        let mut n = 0;
        let mut names = std::mem::take(&mut self.names);
        if let Some(mut log) = self.log.take() {
            let r = log.read(db, upto, &mut |log, group| {
                let ts = log.rec(group[group.len() - 1].off).stamp().unwrap().ts;
                let at = (group[0].seq, group[0].off % SEG);
                for a in group {
                    let r = log.rec(a.off);
                    let s = r.stamp().unwrap();
                    if r.kind == NOTE {
                        // a message, or the reply to a write, is no event; all else is about the catalog
                        if crate::types::bson::get(r.data, b"n").or(crate::types::bson::get(r.data, b"d")).is_none() {
                            self.note(None, ts, at);
                        }
                    } else if s.flags as u8 != HIDDEN {
                        let Some(n) = names.name(db, r.coll, s.ts) else {
                            self.note(None, ts, at);
                            continue;
                        };
                        let d = n.ns.split_once('.').map_or(&n.ns[..], |x| x.0);
                        self.note(Some(&n.ns), ts, at);
                        self.due |= self.keys.note(&n.ns, (s.flags as u8, r.data), ts, at, self.upto);
                        self.note(Some(d), ts, at);
                        if !crate::storage::store::internal_db(d) {
                            self.note(Some(""), ts, at);
                        }
                    }
                }
                n += group.len();
                n < MOST
            });
            if r.is_ok() && n < MOST && self.scopes.len() < SCOPES {
                (self.log, self.names, self.upto) = (Some(log), names, upto);
                return;
            }
        }
        // from here on, then
        self.scopes.retain(|_, s| s.waiting > 0);
        self.keys.forget();
        self.log = Reader::after(db, upto).ok();
        (self.upto, self.all, self.due) = (upto, Scope { lost: upto, ..Scope::default() }, true);
    }
}

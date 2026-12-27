//! What commands that wait for news wait for, so that a write has only those look again that it may concern. The log is read
//! once for all of them. In doubt they look: an event that nobody is told of is worse than a look in vain.
use crate::cmd::Server;
use crate::follow::Reader;
use crate::log::NOTE;
use crate::oplog::HIDDEN;
use crate::store::{Coll, Db};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Records read at a time. Whoever is further behind, because nobody has waited for a while, starts again at the end.
const MOST: usize = 200_000;
/// Scopes remembered, about.
const SCOPES: usize = 10_000;
/// However quiet it is, a waiting command looks this often. Its cursor would be taken for forgotten otherwise.
const LOOK: Duration = Duration::from_secs(10);

/// What a waiting command has to hear of.
pub enum News {
    /// Changes of the replica set itself.
    Set,
    Any,
    /// Changes in one place.
    Of(Watch),
}
/// When a command that may wait until then looks again without any news.
pub fn look(until: Instant) -> Instant {
    until.min(Instant::now() + LOOK)
}
/// What a cursor that has given everything waits for.
pub enum Place {
    /// Events of a collection, a database or, with an empty name, the cluster, behind an optime.
    Scope(String, u64),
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
            Place::Scope(s, _) => p.scopes.get_mut(s).unwrap().waiting -= 1,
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
        srv.asleep.fetch_add(1, SeqCst);
        Waits(srv.clone())
    }
}
impl Drop for Waits {
    fn drop(&mut self) {
        self.0.asleep.fetch_sub(1, SeqCst);
    }
}

#[derive(Default)]
struct Scope {
    /// The optime of the last change there.
    last: u64,
    waiting: usize,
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
    names: Option<Reader>,
    upto: u64,
    /// The optime of the last change that everyone has to look at: of the catalog, or one that has not been read.
    all: u64,
    scopes: HashMap<String, Scope>,
    tails: HashMap<usize, Tail>,
    /// Something has been read that somebody waits for, and the bell has not been rung for it.
    due: bool,
}
impl Book {
    fn pages(&self) -> MutexGuard<'_, Pages> {
        self.pages.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// `turn`: what it was before the command looked.
    pub fn watch(self: &Arc<Book>, place: Place, turn: u64) -> Watch {
        self.waiting.fetch_add(1, SeqCst);
        let mut p = self.pages();
        match &place {
            Place::Scope(s, _) => match p.scopes.get_mut(s) {
                Some(s) => s.waiting += 1,
                None => {
                    // nothing is known of it: that is why it is not here
                    p.scopes.insert(s.clone(), Scope { last: 0, waiting: 1 });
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
            due |= ver != Some(t.ver) || t.coll.drop.load(Acquire);
            t.ver = ver.unwrap_or(t.ver);
        }
        due
    }
    /// Where to go on in the log for who has read it up to `seen`, and up to where nothing before that concerns the scope.
    pub fn past(&self, db: &Db, scope: &str, seen: u64) -> Option<((u64, u64), u64)> {
        let p = self.open(db);
        let at = p.log.as_ref()?.place()?;
        (p.upto > seen && !p.told(scope, seen)).then_some((at, p.upto))
    }
}
impl Pages {
    /// Has something happened there behind an optime?
    fn told(&self, scope: &str, seen: u64) -> bool {
        self.all > seen || self.scopes.get(scope).is_some_and(|s| s.last > seen)
    }
    pub fn concerns(&self, w: &Watch) -> bool {
        w.turn != w.book.turn.load(SeqCst)
            || match &w.place {
                Place::Scope(s, seen) => self.told(s, *seen),
                Place::Tail(c, ver) => c.drop.load(Acquire) || c.version() != Some(*ver),
            }
    }
    /// Notes a change in a scope.
    fn note(&mut self, scope: &str, ts: u64) {
        match self.scopes.get_mut(scope) {
            Some(s) => {
                s.last = ts;
                self.due |= s.waiting > 0;
            }
            None => _ = self.scopes.insert(scope.into(), Scope { last: ts, waiting: 0 }),
        }
    }
    /// Reads what is new in the log, as far as change streams may tell of it.
    fn read_on(&mut self, db: &Db) {
        let upto = db.committed.load(SeqCst);
        if upto <= self.upto || !db.log.replicated() {
            return;
        }
        let mut n = 0;
        let (log, names) = (self.log.take(), self.names.take());
        if let (Some(mut log), Some(mut names)) = (log, names) {
            let r = log.read(db, upto, &mut |log, group| {
                let ts = log.rec(group[group.len() - 1].off).stamp().unwrap().ts;
                for a in group {
                    let r = log.rec(a.off);
                    let s = r.stamp().unwrap();
                    if r.kind == NOTE {
                        // a message, or the reply to a write, is no event; all else is about the catalog
                        if crate::bson::get(r.data, b"n").or(crate::bson::get(r.data, b"d")).is_none() {
                            (self.all, self.due) = (ts, true);
                        }
                    } else if s.flags as u8 != HIDDEN {
                        let Some(n) = names.name(db, r.coll, s.ts) else {
                            (self.all, self.due) = (ts, true);
                            continue;
                        };
                        let d = n.ns.split_once('.').map_or(&n.ns[..], |x| x.0);
                        self.note(&n.ns, ts);
                        self.note(d, ts);
                        if !matches!(d, "admin" | "config" | "local") {
                            self.note("", ts);
                        }
                    }
                }
                n += group.len();
                n < MOST
            });
            if r.is_ok() && n < MOST && self.scopes.len() < SCOPES {
                (self.log, self.names, self.upto) = (Some(log), Some(names), upto);
                return;
            }
        }
        // from here on, then
        self.scopes.retain(|_, s| s.waiting > 0);
        (self.log, self.names) = (Reader::after(db, upto).ok(), Reader::after(db, upto).ok());
        (self.upto, self.all, self.due) = (upto, upto, true);
    }
}

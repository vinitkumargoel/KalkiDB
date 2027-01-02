//! Snapshots and claims. A collection's indexes know the newest version of each document only. While a snapshot is open,
//! `Extra` remembers which versions were replaced since, and which documents and unique keys open transactions have claimed.
//! What a transaction has written so far stays in its own `Overlay`s until it commits.
use crate::base::lock::Mutex;
use crate::types::bson::*;
use crate::base::err::*;
use crate::storage::index::{Index, MAX_KEY, cut_key};
use crate::storage::log::{Log, Snap};
use crate::base::clock::now_ms;
use crate::storage::store::{Coll, Data, write_whole};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

/// Record ids from here on stand for documents a transaction has inserted. They get real ones when it commits.
pub const FIRST_NEW: u32 = 0xF000_0000;

/// So many things are forgotten in one go, which takes a fraction of a millisecond.
const STEP: usize = 4096;

/// What remembering one version of a document takes, besides its claims and keys.
const PER_VERSION: usize = 120;

/// So many bytes of versions that were put together from patches may stay for others who read them.
const MADE: usize = 16 << 20;

/// A version that was current until some optime: its place in the log, or 0 when there was no document.
struct Old {
    until: u64,
    off: u64,
    /// The patch that belongs to it, if it was not changed in its place, and the document that they make once someone has asked for it.
    patch: u64,
    made: OnceLock<Box<[u8]>>,
}
#[derive(Default)]
pub struct Extra {
    /// Oldest first, in the same order as in the queue below. Forgetting takes from the front, however many there are.
    past: HashMap<u32, VecDeque<Old>>,
    /// Records by the hash of the _id they had when they were removed, oldest first too.
    removed: HashMap<u64, VecDeque<u32>>,
    /// Records that were removed or got other keys in some index, and when they last did.
    moved: HashMap<u32, u64>,
    /// Which records gave up a unique key, and when, oldest first. That a key was given up does not tell whether it was in use at some
    /// moment before: only the version that the record had then does.
    freed: HashMap<Vec<u8>, VecDeque<(u32, u64)>>,
    order: VecDeque<(u64, What)>,
    /// Which transaction has claimed what.
    pub claims: HashMap<u32, u64>,
    pub keys: HashMap<Vec<u8>, (u64, bool)>,
    /// Records with versions that were put together from a patch, and how many bytes these take.
    made: Mutex<(Vec<u32>, usize)>,
}
enum What {
    Version(u32),
    Removed(u64, u32),
    Freed(Vec<u8>),
}
impl Extra {
    /// Remembers what was at rid until ts, by its place and that of its patch. `moved`: is there an index that may no longer lead to it?
    /// When in doubt, there is.
    pub fn replaced(&mut self, rid: u32, ts: u64, (off, patch): (u64, u64), moved: bool) {
        self.past.entry(rid).or_default().push_back(Old { until: ts, off, patch, made: OnceLock::new() });
        if moved {
            let last = self.moved.entry(rid).or_default();
            *last = ts.max(*last);
        }
        self.then(ts, What::Version(rid));
    }
    /// The optime of the last thing remembered.
    pub fn last(&self) -> u64 {
        self.order.back().map_or(0, |x| x.0)
    }
    /// A transaction over several shards counts as committed some time before its records. What it replaced is kept a little
    /// longer than need be, for the queue is in order.
    fn then(&mut self, ts: u64, what: What) {
        let last = self.last();
        self.order.push_back((ts.max(last), what));
    }
    pub fn removed(&mut self, hash: u64, rid: u32, ts: u64) {
        self.removed.entry(hash).or_default().push_back(rid);
        self.then(ts, What::Removed(hash, rid));
    }
    pub fn freed(&mut self, key: Vec<u8>, rid: u32, ts: u64) {
        self.freed.entry(key.clone()).or_default().push_back((rid, ts));
        self.then(ts, What::Freed(key));
    }
    /// Forgets versions replaced at or before `oldest`, but only some at a time, for everyone else waits. True when nothing
    /// is left.
    pub fn trim(&mut self, oldest: u64) -> bool {
        self.unmake();
        for _ in 0..STEP {
            let Some((_, what)) = self.order.pop_front_if(|x| x.0 <= oldest) else { break };
            match what {
                What::Version(rid) => {
                    let v = self.past.get_mut(&rid).unwrap();
                    let old = v.pop_front();
                    if v.is_empty() {
                        self.past.remove(&rid);
                    }
                    if self.moved.get(&rid).is_some_and(|ts| old.is_some_and(|o| o.until >= *ts)) {
                        self.moved.remove(&rid);
                    }
                }
                What::Removed(hash, rid) => {
                    let v = self.removed.get_mut(&hash).unwrap();
                    let first = v.pop_front();
                    debug_assert_eq!(first, Some(rid));
                    if v.is_empty() {
                        self.removed.remove(&hash);
                    }
                }
                What::Freed(k) => {
                    let v = self.freed.get_mut(&k).unwrap();
                    v.pop_front();
                    if v.is_empty() {
                        self.freed.remove(&k);
                    }
                }
            }
        }
        if self.order.is_empty() {
            (self.past, self.removed, self.freed, self.moved) = Default::default();
        }
        self.order.is_empty() && self.claims.is_empty() && self.keys.is_empty()
    }
    /// Lets go of the versions that were put together, if they take much. Whoever needs one again puts it together again.
    pub fn unmake(&mut self) {
        let made = self.made.get_mut().unwrap();
        if made.1 > MADE {
            for rid in std::mem::take(made).0 {
                self.past.get_mut(&rid).iter_mut().for_each(|v| v.iter_mut().for_each(|o| _ = o.made.take()));
            }
        }
    }
    /// Would trim() find something to forget?
    pub fn stale(&self, oldest: u64) -> bool {
        self.order.front().is_some_and(|x| x.0 <= oldest)
    }
    pub fn long(&self) -> bool {
        self.order.len() > 256
    }
    /// Has a record changed after ts?
    fn since(&self, rid: u32, ts: u64) -> bool {
        self.past.get(&rid).and_then(|v| v.back()).is_some_and(|o| o.until > ts)
    }
    pub fn mem(&self) -> usize {
        self.order.len() * PER_VERSION + (self.claims.len() + self.moved.len()) * 24 + self.keys.keys().map(|k| k.len() + 48).sum::<usize>() + self.made.lock().unwrap().1
    }
}
/// How claims name a key of a unique index.
pub fn unique_key(index: &str, key: &[u8]) -> Vec<u8> {
    [index.as_bytes(), &[0], key].concat()
}
pub fn id_key_of(id: &El) -> Vec<u8> {
    let mut k = vec![];
    encode(id, &mut k);
    if k.len() > MAX_KEY {
        cut_key(&mut k);
    }
    unique_key("_id_", &k)
}

/// A transaction's own versions of one collection's documents.
#[derive(Default, Clone)]
pub struct Overlay {
    /// None: deleted.
    pub docs: BTreeMap<u32, Option<Arc<[u8]>>>,
    ids: HashMap<u64, Vec<u32>>,
    /// Its own unique keys in use, and by which record.
    keys: HashMap<Vec<u8>, u32>,
    made: u32,
}

/// Snapshots kept open for a while so that later commands can read the same moment again, as snapshot sessions do.
/// Empty until the first such read, so a server that has none pays nothing. A file lists them: after a restart the same
/// moments are readable again. Members of a set tell each other, as such a session may go on at any of them.
#[derive(Default)]
pub struct Window(Mutex<Kept>);
#[derive(Default)]
struct Kept {
    /// When each was opened, in milliseconds since 1970.
    snaps: VecDeque<(i64, Snap)>,
    /// The newest snapshot read here.
    used: i64,
    /// When it was last heard that such reads happen: here, or at another member.
    asked: i64,
    /// Members may not remember what was before this optime, so for a moment no older one is chosen.
    from: Option<(u64, i64)>,
    /// What the file says.
    saved: Vec<(i64, u64)>,
}
/// minSnapshotHistoryWindowInSeconds.
pub static WINDOW: AtomicU64 = AtomicU64::new(300);
/// Someone has set that: the past stays readable from then on, and not only from the first such read.
pub static ALWAYS: AtomicBool = AtomicBool::new(false);
/// Bytes that remembering replaced versions may take before old ones go early.
const HISTORY: usize = 64 << 20;
/// Versions remembered while the log is read at a start. They are the same ones, so there is the same limit.
pub const HISTORY_READ: usize = HISTORY / PER_VERSION;
fn window() -> i64 {
    WINDOW.load(Relaxed) as i64 * 1000
}
/// The snapshots that were open when the server stopped, as far as they are not too old.
pub fn kept_before(dir: &Path) -> Vec<(i64, u64)> {
    let b = std::fs::read(dir.join("snapshots")).unwrap_or_default();
    let Some((sum, list)) = b.split_first_chunk() else { return vec![] };
    if u64::from_le_bytes(*sum) != hash_bytes(5, list) {
        return vec![];
    }
    let now = now_ms();
    list.chunks_exact(16).map(|x| (rd64(x) as i64, rd64(&x[8..]))).filter(|x| (now - window()..=now).contains(&x.0)).collect()
}
impl Window {
    /// Goes on with the snapshots from before a start.
    pub fn go_on(&self, snaps: impl IntoIterator<Item = (i64, Snap)>) {
        self.0.lock().unwrap().snaps.extend(snaps);
    }
    /// Everything since the oldest snapshot stays readable, so one now and then is enough. True for the first read in a while.
    pub fn keep(&self, snap: &Snap, dir: &Path) -> bool {
        let mut w = self.0.lock().unwrap();
        let now = now_ms();
        let first = now - std::mem::replace(&mut w.used, now) > window();
        w.asked = now;
        w.first(now, dir, || Some(snap.clone()));
        first && window() > 0
    }
    /// The next snapshot read is the first in a while, and is taken note of. Its time is still to be chosen.
    pub fn opens(&self, log: &Arc<Log>, dir: &Path) -> bool {
        let mut w = self.0.lock().unwrap();
        let now = now_ms();
        if window() == 0 || now - w.used <= window() {
            return false;
        }
        (w.used, w.asked) = (now, now);
        w.first(now, dir, || log.snapshot(None));
        true
    }
    pub fn from(&self, ts: u64) {
        self.0.lock().unwrap().from = Some((ts, now_ms()));
    }
    pub fn start(&self) -> u64 {
        let mut w = self.0.lock().unwrap();
        w.from = w.from.filter(|f| now_ms() - f.1 < 2000);
        w.from.map_or(0, |f| f.0)
    }
    /// Another member has had such reads.
    pub fn follow(&self, log: &Arc<Log>, dir: &Path) {
        let mut w = self.0.lock().unwrap();
        let now = now_ms();
        w.asked = now;
        w.first(now, dir, || log.snapshot(None));
    }
    /// A shard may be asked for a time that another one or a router chose, so it always remembers the last seconds.
    pub fn go_along(&self, log: &Arc<Log>) {
        self.0.lock().unwrap().add(now_ms(), || log.snapshot(None));
    }
    /// Were there such reads here lately?
    pub fn used(&self) -> bool {
        now_ms() - self.0.lock().unwrap().used < window()
    }
    /// Closes snapshots that are too old, or for which too much has to be remembered or kept on the disk.
    pub fn trim(&self, held: usize, full: impl FnOnce() -> bool, dir: &Path) {
        let mut w = self.0.lock().unwrap();
        w.no_later(now_ms());
        let old = now_ms() - window();
        let mut n = w.snaps.iter().take_while(|x| x.0 < old).count();
        if w.asked < old {
            // nobody reads such things: all but the last that reaches back far enough
            let enough = now_ms() - window() / 16;
            n = n.max(w.snaps.iter().filter(|x| x.0 < enough).count().saturating_sub(1));
        }
        if held > HISTORY || !w.snaps.is_empty() && full() {
            n = n.max(w.snaps.len().div_ceil(2));
        }
        // before they are closed: the file must not name one whose versions may be gone
        if w.save(n, dir) {
            w.snaps.drain(..n);
        }
    }
}
impl Kept {
    /// A clock that was ahead for a moment must not keep anything for longer than usual.
    fn no_later(&mut self, now: i64) {
        self.snaps.iter_mut().for_each(|x| x.0 = x.0.min(now));
        (self.used, self.asked) = (self.used.min(now), self.asked.min(now));
        self.from = self.from.map(|f| (f.0, f.1.min(now)));
    }
    /// Writes down which snapshots there are, but for the first `n`.
    fn save(&mut self, n: usize, dir: &Path) -> bool {
        let list: Vec<(i64, u64)> = self.snaps.iter().skip(n).map(|x| (x.0, x.1.ts)).collect();
        if list != self.saved {
            let b: Vec<u8> = list.iter().flat_map(|x| [x.0 as u64, x.1]).flat_map(u64::to_le_bytes).collect();
            if let Err(e) = write_whole(&dir.join("snapshots"), &[&hash_bytes(5, &b).to_le_bytes(), &b]) {
                eprintln!("cannot note which snapshots are open: {e}");
                return false;
            }
            self.saved = list;
        }
        true
    }
    /// The first one is noted at once: all that is written from now on stays readable, also if the server stops soon.
    fn first(&mut self, now: i64, dir: &Path, snap: impl FnOnce() -> Option<Snap>) {
        let none = self.snaps.is_empty();
        self.add(now, snap);
        if none && !self.snaps.is_empty() {
            self.save(0, dir);
        }
    }
    fn add(&mut self, now: i64, snap: impl FnOnce() -> Option<Snap>) {
        let apart = window() / 16;
        if apart > 0 && self.snaps.back().is_none_or(|(t, _)| now - t > apart || now < *t) {
            self.snaps.extend(snap().map(|s| (now, s)));
        }
    }
}
/// What a command sees instead of the newest versions: a snapshot, and on top the changes of its own transaction.
#[derive(Clone)]
pub struct View {
    pub snap: Snap,
    pub txn: Option<Arc<Changes>>,
    /// The client asked for one moment and learns which it was.
    pub told: bool,
}
impl View {
    /// Is what it sees of this collection just what there is now? Then all that knows the newest versions only, such as indexes and
    /// columns, tells the truth about it too, for as long as this lock on `d` is held.
    pub fn is_now(&self, c: &Coll, d: &Data) -> bool {
        let own = self.txn.as_ref().and_then(|t| t.over(c.id)).is_some_and(|o| !o.docs.is_empty());
        !own && d.extra.as_ref().is_none_or(|x| x.last() <= self.snap.ts)
    }
}
/// The open changes of one transaction.
pub struct Changes {
    _claims: crate::base::work::Claims,
    pub id: u64,
    /// By collection id. Replaced as a whole on a write, so that a running read keeps what it began with.
    pub over: Mutex<HashMap<u32, Arc<Overlay>>>,
    /// Collections it has made, which nobody else sees yet, by name.
    pub made: Mutex<BTreeMap<String, Arc<Coll>>>,
    /// How many changes, and how many of these collections, came before each of them, by id.
    pub begun: Mutex<HashMap<u32, (usize, usize)>>,
    /// Collections it has used: they cannot be dropped or renamed meanwhile.
    pub used: Mutex<HashMap<u32, Arc<Coll>>>,
    pub ops: Mutex<Vec<Op>>,
    /// Bytes its changes hold.
    pub held: Mutex<crate::base::work::Mem>,
}
/// One change of a transaction, in the order they were made.
pub struct Op {
    pub coll: u32,
    pub rid: u32,
    pub kind: Change,
    pub flags: u32,
    pub extras: Vec<u8>,
}
pub enum Change {
    Insert(Arc<[u8]>),
    Replace(Arc<[u8]>),
    /// {_id: ...}
    Remove(Vec<u8>),
}

/// One collection through a view, for as long as its lock is held.
pub struct Seen<'a> {
    pub d: &'a Data,
    pub log: &'a Log,
    pub ts: u64,
    pub over: Option<&'a Overlay>,
}
impl<'a> Seen<'a> {
    /// Is the newest version of this record not the one to see?
    pub fn differs(&self, rid: u32) -> bool {
        self.d.extra.as_ref().is_some_and(|x| x.since(rid, self.ts)) || self.over.is_some_and(|o| o.docs.contains_key(&rid))
    }
    /// Does that hold for any record?
    pub fn any(&self) -> bool {
        self.d.extra.as_ref().is_some_and(|x| x.last() > self.ts) || self.over.is_some_and(|o| !o.docs.is_empty())
    }
    pub fn doc(&self, rid: u32) -> Option<&'a [u8]> {
        if let Some(own) = self.over.and_then(|o| o.docs.get(&rid)) {
            return own.as_deref();
        }
        if let Some(old) = self.d.extra.as_ref().and_then(|x| x.past.get(&rid)).and_then(|v| v.iter().find(|o| o.until > self.ts)) {
            return (old.off != 0).then(|| match old.patch {
                0 => self.log.data(old.off),
                p => old.made.get_or_init(|| {
                    let d = self.log.version(old.off, p).into_owned().into_boxed_slice();
                    let mut made = self.d.extra.as_ref().unwrap().made.lock().unwrap();
                    made.0.push(rid);
                    made.1 += d.len();
                    d
                }),
            });
        }
        self.d.doc(self.log, rid)
    }
    pub fn find(&self, id: &El) -> Option<u32> {
        let hash = self.d.by_rule(|| id.hash());
        let own = self.over.and_then(|o| o.ids.get(&hash));
        let gone = self.d.extra.as_ref().and_then(|x| x.removed.get(&hash));
        let now = self.d.find_id(self.log, id);
        now.iter().chain(own.into_iter().flatten()).chain(gone.into_iter().flatten()).copied().find(|&rid| self.doc(rid).is_some_and(|d| get(d, b"_id").is_some_and(|e| self.d.by_rule(|| e.same(id)))))
    }
    /// Records whose newest version is not the one to see, in order. Some may have no document in this view.
    pub fn others(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.d.extra.iter().flat_map(|x| x.past.iter()).filter(|(_, v)| v.back().is_some_and(|o| o.until > self.ts)).map(|(r, _)| *r).collect();
        v.extend(self.over.iter().flat_map(|o| o.docs.keys()));
        v.sort_unstable();
        v.dedup();
        v
    }
    /// The same after a walk through indexes, which has `met` some of them: only these and those that it can have missed.
    pub fn others_than(&self, met: HashSet<u32>) -> Vec<u32> {
        let mut v: Vec<u32> = self.d.extra.iter().flat_map(|x| x.moved.iter()).filter(|(_, t)| **t > self.ts).map(|(r, _)| *r).collect();
        v.extend(self.over.iter().flat_map(|o| o.docs.keys()));
        v.extend(met);
        v.sort_unstable();
        v.dedup();
        v
    }
    /// Did a walk through index i pass by a record that belongs in it? `found` is what others_than() gave, in order. For
    /// debug builds only: some change was not told to Extra::replaced() as one of the keys.
    pub fn missed(&self, i: &Index, found: &[u32]) -> Option<u32> {
        let gone = |r: &u32| self.d.doc(self.log, *r).is_none_or(|now| self.doc(*r).is_some_and(|was| i.keys(was).ok().map(|k| k.v) != i.keys(now).ok().map(|k| k.v)));
        self.others().into_iter().filter(|r| found.binary_search(r).is_err() && self.doc(*r).is_some()).find(gone)
    }
    /// The places (see Ids) between which there may be documents, not counting the transaction's own new ones.
    pub fn span(&self) -> (i64, i64) {
        let ids = &self.d.ids;
        let past = self.d.extra.iter().flat_map(|x| x.past.keys()).filter(|r| **r < FIRST_NEW).map(|r| ids.from_start(*r));
        past.fold((0, ids.len() as i64), |(a, z), p| (a.min(p), z.max(p + 1)))
    }
    pub fn count(&self) -> i64 {
        // each record that differs counts as in this view instead of as it is now
        let off = |r: &u32| self.doc(*r).is_some() as i64 - self.d.ids.off(*r).is_some() as i64;
        self.d.ids.count as i64 + self.others().iter().map(off).sum::<i64>()
    }
}

fn conflict<T>() -> Res<T> {
    err(WRITE_CONFLICT, "Caused by :: Write conflict during plan execution and yielding is disabled. :: Please retry your operation or multi-document transaction.")
}
impl Changes {
    pub fn new(id: u64) -> Changes {
        Changes { _claims: crate::base::work::Claims::new(), id, over: Mutex::default(), made: Mutex::default(), begun: Mutex::default(), used: Mutex::default(), ops: Mutex::default(), held: Mutex::default() }
    }
    pub fn over(&self, coll: u32) -> Option<Arc<Overlay>> {
        self.over.lock().unwrap().get(&coll).cloned()
    }
    /// Counts a change: what it keeps of documents, and its unique keys.
    fn hold(&self, more: usize, keys: &[&[Vec<u8>]]) -> Res<()> {
        // a key is in the overlay and in the claims, and each change has a place in three tables, the list of all, and some small pieces of memory
        let keys: usize = keys.iter().flat_map(|k| k.iter()).map(|k| 2 * k.len() + 200).sum();
        self.held.lock().unwrap().add(more + keys + 400)
    }
    /// Checks a document's keys against everyone else's, and returns those of unique indexes. `old` is the version it replaces.
    fn check(&self, d: &Data, log: &Log, c: &Coll, ts: u64, rid: u32, old: Option<&[u8]>, doc: &[u8]) -> Res<(Vec<Vec<u8>>, Vec<Vec<u8>>)> {
        let over = self.over(c.id).unwrap_or_default();
        let seen = Seen { d, log, ts, over: Some(&over) };
        let (mut add, mut lose) = (vec![], vec![]);
        let mut one = |i: Option<&Index>, k: Vec<u8>, bare: &[u8]| -> Res<()> {
            let dup = || Err(i.map_or_else(|| d.taken(&c.ns, doc), |i| crate::storage::store::duplicate(&c.ns, Some(&i.def), doc, bare)));
            if over.keys.get(&k).is_some_and(|r| *r != rid) {
                return dup();
            }
            // Was the key in use when this transaction began, and has someone taken it since? The answer to the first is in the versions
            // of that moment, not in what happened later.
            let (mut there, mut taken) = (false, false);
            let id = get(doc, b"_id").unwrap();
            let holders = match i {
                None => d.find_id(log, &id).into_iter().collect(),
                Some(i) => i.holders(bare),
            };
            let mut held = false;
            for r in holders.into_iter().filter(|r| *r != rid) {
                match over.docs.get(&r) {
                    None => {
                        let then = seen.doc(r).map(|d| holds(i, d, bare)).transpose()? == Some(true);
                        (held, there, taken) = (true, there || then, taken || !then);
                    }
                    // its own change may have left this key as it was
                    Some(Some(now)) if holds(i, now, bare)? => return dup(),
                    Some(_) => {}
                }
            }
            let x = d.extra.as_deref();
            let mut times = 0;
            for (r, _) in x.and_then(|x| x.freed.get(&k)).into_iter().flatten().filter(|f| f.1 > ts) {
                times += 1;
                there |= match (seen.doc(*r), i) {
                    (None, _) => false,
                    // keys of long _ids are cut, so another one may have the same
                    (Some(was), None) => get(was, b"_id").is_some_and(|e| d.by_rule(|| e.same(&id))),
                    (Some(was), Some(_)) => holds(i, was, bare)?,
                };
            }
            // whoever gave it up, or has it now, had to take it first, unless that is the one who had it then
            taken |= times > 1 || times == 1 && (held || !there);
            let open = x.and_then(|x| x.keys.get(&k)).filter(|t| t.0 != self.id);
            taken |= open.is_some_and(|t| t.1);
            // MongoDB looks for an _id in the snapshot first, and for conflicts first with other unique keys
            if there && (i.is_none() || !taken) {
                return dup();
            }
            if taken || open.is_some() {
                return conflict();
            }
            add.push(k);
            Ok(())
        };
        if old.is_none() {
            let id = get(doc, b"_id").unwrap();
            d.fits(&id)?;
            one(None, d.by_rule(|| id_key_of(&id)), &[])?;
        }
        for i in d.idx.iter().filter(|i| i.done()) {
            let new = i.keys(doc)?;
            if !i.def.refuses_equals() {
                continue;
            }
            let was = old.map(|o| i.keys(o)).transpose()?.unwrap_or_default();
            for k in new.v.iter().filter(|k| !was.v.contains(k)) {
                one(Some(i), unique_key(&i.def.name, k), k)?;
            }
            lose.extend(was.v.iter().filter(|k| !new.v.contains(k)).map(|k| unique_key(&i.def.name, k)));
        }
        Ok((add, lose))
    }
    /// May this transaction change a record that is there already? The claim itself follows once nothing can fail any
    /// more: one without a change in the overlay would never be given back.
    fn may_claim(&self, d: &Data, log: &Log, c: &Coll, ts: u64, rid: u32) -> Res<()> {
        if rid >= FIRST_NEW {
            return Ok(()); // its own
        }
        let own = self.over(c.id);
        let seen = Seen { d, log, ts, over: None };
        let taken = d.extra.as_ref().and_then(|x| x.claims.get(&rid)).copied();
        if taken.is_some_and(|t| t != self.id) || own.is_none_or(|o| !o.docs.contains_key(&rid)) && seen.differs(rid) {
            return conflict();
        }
        Ok(())
    }
    fn claim(&self, d: &mut Data, rid: u32, add: &[Vec<u8>], lose: &[Vec<u8>]) {
        let x = d.0.extra.get_or_insert_default();
        for (keys, added) in [(lose, false), (add, true)] {
            keys.iter().for_each(|k| x.keys.entry(k.clone()).or_insert((self.id, false)).1 |= added);
        }
        if rid < FIRST_NEW {
            x.claims.insert(rid, self.id);
        }
    }
    fn change(&self, c: &Coll, f: impl FnOnce(&mut Overlay)) {
        f(Arc::make_mut(self.over.lock().unwrap().entry(c.id).or_default()))
    }
    fn note(&self, c: &Coll, rid: u32, kind: Change) {
        let of = if let Change::Remove(_) = kind { crate::storage::log::DEL } else { crate::storage::log::PUT };
        let (flags, extras) = crate::storage::oplog::noted(of, |f, e| (f, e.to_vec()));
        self.ops.lock().unwrap().push(Op { coll: c.id, rid, kind, flags, extras });
    }
    pub fn insert(&self, d: &mut Data, log: &Log, c: &Coll, ts: u64, doc: &[u8]) -> Res<u32> {
        let rid = FIRST_NEW + self.over(c.id).map_or(0, |o| o.made);
        let (add, _) = self.check(d, log, c, ts, rid, None, doc)?;
        {
            // (let go before the change below: that would copy the whole overlay for somebody else who holds it)
            let own = self.over(c.id);
            d.is_free(log, &get(doc, b"_id").unwrap(), |r| own.as_ref().is_some_and(|o| o.docs.contains_key(&r)))?;
        }
        Data::storable(doc)?;
        crate::base::work::pin();
        self.hold(doc.len() * 2, &[&add])?;
        crate::storage::oplog::describe(c, None, Some(doc), false, &[]);
        let new: Arc<[u8]> = doc.into();
        let hash = d.by_rule(|| get(doc, b"_id").unwrap().hash());
        self.claim(d, rid, &add, &[]);
        self.change(c, |o| {
            o.made += 1;
            o.ids.entry(hash).or_default().push(rid);
            o.keys.extend(add.into_iter().map(|k| (k, rid)));
            o.docs.insert(rid, Some(new.clone()));
        });
        self.note(c, rid, Change::Insert(new));
        Ok(rid)
    }
    pub fn replace(&self, d: &mut Data, log: &Log, c: &Coll, ts: u64, rid: u32, old: &[u8], doc: &[u8]) -> Res<()> {
        self.may_claim(d, log, c, ts, rid)?;
        let (add, lose) = self.check(d, log, c, ts, rid, Some(old), doc)?;
        Data::storable(doc)?;
        crate::base::work::pin();
        self.hold(doc.len() * 2, &[&add, &lose])?;
        let edits = if c.images() && log.undo() { crate::storage::oplog::edits(log, c, old, doc) } else { vec![] };
        crate::storage::oplog::describe(c, Some(old), Some(doc), c.images(), &edits);
        let new: Arc<[u8]> = doc.into();
        self.claim(d, rid, &add, &lose);
        self.change(c, |o| {
            lose.iter().for_each(|k| _ = o.keys.remove(k));
            o.keys.extend(add.into_iter().map(|k| (k, rid)));
            o.docs.insert(rid, Some(new.clone()));
        });
        self.note(c, rid, Change::Replace(new));
        Ok(())
    }
    pub fn remove(&self, d: &mut Data, log: &Log, c: &Coll, ts: u64, rid: u32, old: &[u8]) -> Res<()> {
        self.may_claim(d, log, c, ts, rid)?;
        crate::base::work::pin();
        let id = get(old, b"_id").unwrap();
        self.hold(id.v.len() * 3 + 250, &[])?;
        let mut lose = vec![d.by_rule(|| id_key_of(&id))];
        for i in d.idx.iter().filter(|i| i.def.refuses_equals()) {
            lose.extend(i.keys(old)?.v.iter().map(|k| unique_key(&i.def.name, k)));
        }
        crate::storage::oplog::describe(c, Some(old), None, c.images(), &[]);
        self.claim(d, rid, &[], &lose);
        self.change(c, |o| {
            lose.iter().for_each(|k| _ = o.keys.remove(k));
            o.docs.insert(rid, None);
        });
        self.note(c, rid, Change::Remove(only_id(&id)));
        Ok(())
    }
}
fn holds(i: Option<&Index>, doc: &[u8], key: &[u8]) -> Res<bool> {
    Ok(match i {
        None => true, // an _id never changes
        Some(i) => i.keys(doc)?.v.iter().any(|k| k == key),
    })
}
/// {_id: ...}
pub fn only_id(id: &El) -> Vec<u8> {
    let mut o = Vec::with_capacity(id.v.len() + 10);
    let d = o.begin();
    o.raw(id.t, b"_id", id.v);
    o.end(d);
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    /// What a snapshot at ts finds: the place of the first version that was replaced later.
    fn seen(x: &Extra, rid: u32, ts: u64) -> Option<u64> {
        x.past.get(&rid)?.iter().find(|o| o.until > ts).map(|o| o.off)
    }
    #[test]
    fn forgets_a_step_at_a_time_and_only_what_is_old() {
        let n = STEP as u64 * 3;
        let mut x = Extra::default();
        for ts in 1..=n {
            x.replaced(if ts % 8 == 0 { 2 } else { 1 }, ts, (ts * 10, 0), false);
        }
        // a snapshot at `open` stays, so what was replaced later must stay readable after every step
        let open = n - 100;
        let right = |x: &Extra| (open..n).all(|ts| seen(x, 1, ts) == (ts + 1..=n).find(|t| t % 8 != 0).map(|t| t * 10) && seen(x, 2, ts) == (ts + 1..=n).find(|t| t % 8 == 0).map(|t| t * 10));
        let mut steps = 0;
        while x.stale(open) {
            let before = x.order.len();
            assert!(!x.trim(open));
            assert!(before - x.order.len() <= STEP);
            assert!(right(&x));
            steps += 1;
        }
        assert_eq!((steps, x.order.len(), x.past.values().map(|v| v.len()).sum::<usize>()), (3, 100, 100));
        assert!(!x.trim(open) && right(&x));
        assert!(x.trim(n) && x.past.is_empty());
    }
    #[test]
    fn remembers_which_moved_as_long_as_a_snapshot_needs_it() {
        let mut x = Extra::default();
        // one moves now and then, one early, one never
        for ts in 1..=30 {
            x.replaced(ts as u32 % 3, ts, (ts, 0), ts % 6 == 0 || ts == 4);
        }
        for open in 0..30 {
            assert!(!x.trim(open));
            let left = |rid| x.moved.get(&rid).copied();
            assert_eq!((left(0), left(1), left(2)), (Some(30), (open < 4).then_some(4), None));
        }
        assert!(x.trim(30) && x.moved.is_empty());
    }
    #[test]
    fn forgets_removals_of_one_id_in_order() {
        let mut x = Extra::default();
        // the same _id comes and goes, in two records by turns
        for ts in 1..=10 {
            x.replaced(ts as u32 % 2, ts, (ts, 0), true);
            x.removed(7, ts as u32 % 2, ts);
            x.freed(vec![7], ts as u32 % 2, ts);
        }
        assert!(!x.trim(7));
        assert_eq!(x.removed[&7], [0, 1, 0]);
        assert_eq!(x.freed[&vec![7]], [(0, 8), (1, 9), (0, 10)]);
        assert!(x.trim(10) && x.removed.is_empty() && x.freed.is_empty());
    }
}

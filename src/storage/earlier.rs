//! What documents were like while others are still giving them in an order that they found earlier. A query that sorts looks at all
//! documents first and gives them later, without a lock in between. It takes a `Hold` before it lets go of the collection for the first
//! time. As long as there is one, whoever changes or removes a document leaves a copy of it here. So nobody gets a document with new
//! values in its old place, or fewer than were found.
//!
//! This is not for snapshots: those need the indexes of their time, too, and read old versions from the log (`mvcc.rs`), which has
//! optimes for that only in a replica set.
use crate::base::lock::Mutex;
use crate::base::work;
use crate::storage::log::Log;
use crate::storage::store::Data;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::*};

/// What an entry takes besides its document.
const ENTRY: usize = 80;
/// Bytes that all copies of the process take, and may take. Past that the oldest are let go.
static ALL: AtomicUsize = AtomicUsize::new(0);
fn most() -> usize {
    if cfg!(feature = "tiny-segments") { 4 << 20 } else { (work::machine() as usize / 32).clamp(8 << 20, 256 << 20) }
}

/// The copies of one collection.
#[derive(Default)]
pub struct Earlier {
    /// How many holds there are. It only grows under the collection's lock, so whoever changes the collection can rely on 0.
    some: AtomicUsize,
    kept: Mutex<Kept>,
}
#[derive(Default)]
struct Kept {
    /// The first version of the data that each hold can ask for.
    open: BTreeMap<u64, usize>,
    /// The last version that any can ask for.
    last: u64,
    /// Documents by their records, each with the version of the data that no longer had it.
    past: HashMap<u32, VecDeque<(u64, Arc<[u8]>)>>,
    /// The same in the order in which they were changed.
    order: VecDeque<(u64, u32)>,
    /// What was so before this version is not known any more.
    lost: u64,
}
impl Earlier {
    /// Is there somebody who may ask for a document that is about to be changed?
    #[inline]
    pub(super) fn wanted(&self) -> bool {
        self.some.load(Acquire) != 0
    }
    /// Keeps what a record holds until the data has version `until`.
    #[cold]
    pub(super) fn keep(&self, rid: u32, until: u64, doc: &[u8]) {
        let mut k = self.kept.lock().unwrap();
        // of what was changed several times since anyone looked, only the first is asked for
        if k.past.get(&rid).and_then(|v| v.back()).is_some_and(|b| b.0 > k.last) {
            return;
        }
        k.past.entry(rid).or_default().push_back((until, doc.into()));
        k.order.push_back((until, rid));
        let most = most();
        let mut all = ALL.fetch_add(doc.len() + ENTRY, Relaxed) + doc.len() + ENTRY;
        while all > most && let Some(until) = k.forget() {
            k.lost = until;
            all = ALL.load(Relaxed);
        }
    }
}
impl Kept {
    /// Lets go of the oldest copy.
    fn forget(&mut self) -> Option<u64> {
        let (until, rid) = self.order.pop_front()?;
        let v = self.past.get_mut(&rid).unwrap();
        let (_, doc) = v.pop_front().unwrap();
        if v.is_empty() {
            self.past.remove(&rid);
        }
        ALL.fetch_sub(doc.len() + ENTRY, Relaxed);
        Some(until)
    }
}
impl Drop for Kept {
    fn drop(&mut self) {
        while self.forget().is_some() {}
    }
}

/// How a document was.
pub enum Was<'a> {
    /// It is the same now.
    Now(&'a [u8]),
    Then(Arc<[u8]>),
    /// Too much was changed since to remember it, or the collection was made anew. All there is is what the record holds now.
    Lost(Option<&'a [u8]>),
}
/// Keeps documents readable as they were at some moments. Each moment has a number.
pub struct Hold {
    of: Arc<Earlier>,
    /// The versions of the data at these moments.
    at: Vec<u64>,
    /// The collection has other data now.
    anew: bool,
}
impl Hold {
    /// From now on: call it while the collection is locked, before the first of what it is for is read.
    pub fn new(d: &Data) -> Hold {
        let of = d.earlier.clone();
        let mut k = of.kept.lock().unwrap();
        *k.open.entry(d.ver).or_default() += 1;
        k.last = k.last.max(d.ver);
        of.some.fetch_add(1, Release);
        drop(k);
        Hold { of, at: vec![d.ver], anew: false }
    }
    /// The number of this moment. Call it each time the collection has been locked again.
    pub fn moment(&mut self, d: &Data) -> u32 {
        self.anew |= !Arc::ptr_eq(&self.of, &d.earlier);
        if self.at.last() != Some(&d.ver) {
            self.at.push(d.ver);
            let mut k = self.of.kept.lock().unwrap();
            k.last = k.last.max(d.ver);
        }
        self.at.len() as u32 - 1
    }
    /// Was all found in one moment?
    pub fn one(&self) -> bool {
        self.at.len() == 1
    }
    /// The document of a record as it was at a moment when it had one.
    #[inline]
    pub fn doc<'a>(&self, d: &'a Data, log: &'a Log, rid: u32, moment: u32) -> Was<'a> {
        let ver = self.at[moment as usize];
        match d.doc(log, rid) {
            Some(doc) if ver == d.ver && !self.anew && Arc::ptr_eq(&self.of, &d.earlier) => Was::Now(doc),
            now => self.look(d, rid, ver, now),
        }
    }
    fn look<'a>(&self, d: &Data, rid: u32, ver: u64, now: Option<&'a [u8]>) -> Was<'a> {
        if self.anew || !Arc::ptr_eq(&self.of, &d.earlier) {
            return Was::Lost(now);
        }
        let k = self.of.kept.lock().unwrap();
        let old = k.past.get(&rid).and_then(|v| v.iter().find(|x| x.0 > ver));
        match (old, now) {
            _ if ver < k.lost => Was::Lost(now),
            (Some(x), _) => Was::Then(x.1.clone()),
            (None, Some(doc)) => Was::Now(doc),
            (None, None) => Was::Lost(None),
        }
    }
}
impl Drop for Hold {
    fn drop(&mut self) {
        let mut k = self.of.kept.lock().unwrap();
        let n = k.open.get_mut(&self.at[0]).unwrap();
        *n -= 1;
        if *n == 0 {
            k.open.remove(&self.at[0]);
        }
        let oldest = k.open.first_key_value().map_or(u64::MAX, |x| *x.0);
        while k.order.front().is_some_and(|x| x.0 <= oldest) {
            k.forget();
        }
        self.of.some.fetch_sub(1, Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn hold(e: &Arc<Earlier>, ver: u64) -> Hold {
        let mut k = e.kept.lock().unwrap();
        *k.open.entry(ver).or_default() += 1;
        k.last = k.last.max(ver);
        e.some.fetch_add(1, Release);
        Hold { of: e.clone(), at: vec![ver], anew: false }
    }
    fn at(h: &Hold, rid: u32) -> Option<Vec<u8>> {
        let k = h.of.kept.lock().unwrap();
        k.past.get(&rid)?.iter().find(|x| x.0 > h.at[0]).map(|x| x.1.to_vec())
    }
    fn copies(e: &Earlier) -> usize {
        e.kept.lock().unwrap().order.len()
    }
    #[test]
    fn gives_each_what_it_saw_and_forgets_it_with_the_last() {
        let e = Arc::<Earlier>::default();
        assert!(!e.wanted());
        let a = hold(&e, 10);
        e.keep(1, 11, b"a");
        e.keep(1, 12, b"nobody saw this");
        assert_eq!(copies(&e), 1);
        let b = hold(&e, 12);
        assert_eq!((at(&a, 1), at(&b, 1)), (Some(b"a".to_vec()), None));
        e.keep(1, 13, b"b");
        e.keep(2, 14, b"c");
        assert_eq!((at(&a, 1), at(&b, 1), at(&b, 2)), (Some(b"a".to_vec()), Some(b"b".to_vec()), Some(b"c".to_vec())));
        drop(a);
        assert_eq!((copies(&e), at(&b, 1)), (2, Some(b"b".to_vec())));
        drop(b);
        assert_eq!((e.wanted(), copies(&e)), (false, 0));
    }
}

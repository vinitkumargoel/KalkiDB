//! Builds indexes over a collection that is in use. Keys are collected a few records at a time, sorted in runs and laid down as a tree
//! while nothing is locked, as at a start. That takes a fraction of the time that putting each into the tree would.
//!
//! What is written meanwhile: the index stands among the others from the beginning, and Index::upto says which records have been read.
//! Whoever changes one of those tells the index, as it would any other. The keys that are new go into its tree, which has nothing else yet,
//! and the ones it lacks, which are among those collected, into Index::gone. Both are brought into the finished tree before
//! that takes its place. Nobody can say before then that a key is there twice, so a unique index finds out at the end.
use crate::btree::Tree;
use crate::crew::Crew;
use crate::err::*;
use crate::index::{Def, Index, Keys};
use crate::log::{Asked, Log, Want};
use crate::status::{Event, note};
use crate::store::{Coll, Data, Step, dup};
use crate::{waits, work};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
use std::collections::binary_heap::PeekMut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::time::Duration;

/// Bytes of keys that are sorted in one go. With more, sorting goes to the main memory again and again, and nothing can stop it.
const RUN: usize = if cfg!(any(test, feature = "tiny-segments")) { 64 << 10 } else { 4 << 20 };
/// Records looked at while the collection is locked, at most.
const SOME: u32 = 1024;
/// So many changed keys are brought in while the collection is locked. More would keep others waiting.
const FEW: usize = 500;
/// After so many rounds all the rest is, for the end has to come.
const ROUNDS: usize = 20;
/// The index is not there any more.
const GONE: i32 = 27;

/// Keys with their record ids, back to back, and an order over them: the first 8 bytes, where it begins, its length.
#[derive(Default)]
struct Run {
    buf: Vec<u8>,
    at: Vec<(u64, u32, u32)>,
}
impl Run {
    fn add(&mut self, k: &Keys, rid: u32) -> Res<()> {
        for key in &k.v {
            let start = self.buf.len();
            self.buf.extend_from_slice(key);
            self.buf.extend_from_slice(&rid.to_be_bytes());
            let mut h = [0; 8];
            let all = &self.buf[start..];
            let n = all.len().min(8);
            h[..n].copy_from_slice(&all[..n]);
            let Ok(s) = u32::try_from(start) else { return err(292, "the index is too large to build in memory") };
            self.at.push((u64::from_be_bytes(h), s, all.len() as u32));
        }
        Ok(())
    }
    fn key(&self, x: &(u64, u32, u32)) -> &[u8] {
        &self.buf[x.1 as usize..][..x.2 as usize]
    }
    fn sort(&mut self) {
        let mut at = std::mem::take(&mut self.at);
        at.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| self.key(a).cmp(self.key(b))));
        self.at = at;
        // nothing more comes, and each had room for up to twice as much
        self.buf.shrink_to_fit();
        self.at.shrink_to_fit();
    }
    fn size(&self) -> usize {
        self.buf.len() + self.at.len() * 16
    }
    fn mem(&self) -> usize {
        self.buf.capacity() + self.at.capacity() * 16
    }
}
/// The next key of a run. The heap has the largest in front, so the order is turned around.
struct Head<'a> {
    first: u64,
    key: &'a [u8],
    run: &'a Run,
    next: usize,
}
impl<'a> Head<'a> {
    fn of(run: &'a Run, n: usize) -> Option<Head<'a>> {
        run.at.get(n).map(|x| Head { first: x.0, key: run.key(x), run, next: n + 1 })
    }
}
impl Ord for Head<'_> {
    fn cmp(&self, o: &Self) -> Ordering {
        o.first.cmp(&self.first).then_with(|| o.key.cmp(self.key))
    }
}
impl PartialOrd for Head<'_> {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl PartialEq for Head<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.key == o.key
    }
}
impl Eq for Head<'_> {}
/// The keys of sorted runs, in order.
struct Merge<'a>(BinaryHeap<Head<'a>>);
impl<'a> Merge<'a> {
    fn new(runs: &'a [Run]) -> Merge<'a> {
        Merge(runs.iter().filter_map(|r| Head::of(r, 0)).collect())
    }
}
impl<'a> Iterator for Merge<'a> {
    type Item = &'a [u8];
    fn next(&mut self) -> Option<&'a [u8]> {
        let mut top = self.0.peek_mut()?;
        let key = top.key;
        match Head::of(top.run, top.next) {
            Some(h) => *top = h,
            None => _ = PeekMut::pop(top),
        }
        Some(key)
    }
}

/// Brings into a tree what changed since its keys were collected. `doubt` gets those that another record has too, if that matters.
fn catch_up(ix: &mut Index, new: &Tree, gone: &Tree, unique: bool, doubt: &mut Vec<Vec<u8>>) {
    let mut k = vec![];
    let mut p = gone.seek(&[]);
    while gone.read(p, &mut k) {
        ix.tree.remove(&k);
        p = gone.next(p);
    }
    p = new.seek(&[]);
    while new.read(p, &mut k) {
        let key = &k[..k.len() - 4];
        if unique && !ix.holders(key).is_empty() {
            doubt.push(key.to_vec());
        }
        ix.tree.insert(&k);
        p = new.next(p);
    }
    doubt.retain(|k| ix.holders(k).len() > 1);
}

/// Memory that the builds under way may take for the keys they collect and for the trees they make of them. Those keys do not count as an
/// index does: what is there for a moment only must not have a write or a build refused.
static LENT: AtomicUsize = AtomicUsize::new(0);
/// After a fork: the builds that were under way are not in the new process.
#[cfg(feature = "embed")]
pub fn forked() {
    LENT.store(0, SeqCst);
}
struct Loan(usize);
impl Loan {
    /// Half of what is left, or this command's other builds get their part of that. So they all have enough together, however many there are.
    fn take(beside: usize) -> Loan {
        let (n, limit) = work::indexed();
        let left = limit.saturating_sub(n).min(work::spare() as u64).min(work::free()) as usize;
        let part = |lent| left.saturating_sub(lent) / 2 / beside;
        Loan(part(LENT.try_update(SeqCst, SeqCst, |lent| Some(lent + part(lent))).unwrap()))
    }
}
impl Drop for Loan {
    fn drop(&mut self) {
        LENT.fetch_sub(self.0, SeqCst);
    }
}

/// What became of an index that was asked for.
pub enum Placed {
    There,
    Built,
    /// It has its place, and this number, and is to be filled.
    Open(u64),
    /// Not yet: someone else builds the same one, or a transaction is in the way.
    Busy(Def),
}
type Same = fn(&Def, &Def) -> Res<bool>;
impl Coll {
    /// What the next records from this place on need from the disk, read while nothing is locked.
    pub fn read_ahead(&self, log: &Log, from: u32, asked: &mut Asked, want: &mut Want) {
        {
            let d = self.read();
            let next: Vec<u64> = (0..SOME as i64).filter_map(|n| d.ids.off(d.ids.at(from as i64 + n))).collect();
            let (low, high) = (next.iter().min().unwrap_or(&0), next.iter().max().unwrap_or(&0));
            if log.is_wide() && high - low > (next.len() * d.usual() * 4) as u64 {
                // they lie far apart, and what was read around those before them may be gone again
                next.iter().for_each(|&off| _ = log.lacks(off, d.usual(), want));
            } else {
                next.iter().for_each(|&off| _ = asked.lacks(log, off, want));
            }
        }
        crate::log::fetch(want);
    }
    /// Gives an index that has its place, but nothing in it, the keys of all documents there are now. `beside`: how many are built at once.
    /// If there is not enough memory for that, it stops soon: a tree that is laid close and then gets many more keys one by one ends up
    /// larger than one that got all of them so. The rest is for Coll::fill().
    pub fn lay(&self, log: &Log, born: u64, beside: usize, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        // the front of a capped collection may go meanwhile, and with it the places of all others
        if self.capped.is_some() {
            return Ok(());
        }
        let loan = Loan::take(beside);
        let most = loan.0 / 2;
        let (mut got, unique, end) = {
            let mut d = self.write();
            let end = d.ids.len() as u32;
            let i = d.open(born)?;
            i.gone = Some(Box::default());
            (Index::beside(&i.def), i.def.unique, end)
        };
        let (mut runs, mut run, mut held) = (vec![], Run::default(), 0);
        let (mut asked, mut want, mut from) = (Asked::default(), vec![], 0);
        // what all would take, going by the first ones
        let all = |from: u32, now: usize| if from < 4 * SOME { 0 } else { (now as u64 * end as u64 / from as u64) as usize };
        while from < end && held + run.mem() < most && all(from, held + run.size()) < most {
            self.read_ahead(log, from, &mut asked, &mut want);
            {
                let d = self.read();
                let (i, mut step) = (d.opened(born)?, Step::new());
                let last = end.min(from + SOME);
                while from < last {
                    let rid = d.ids.at(from as i64);
                    from += 1;
                    if let Some(off) = d.ids.off(rid + 8) {
                        log.soon(off);
                    }
                    let Some(doc) = d.doc(log, rid) else { continue };
                    let k = i.keys(doc)?;
                    got.note(&k);
                    run.add(&k, rid)?;
                    if step.over(doc.len()) {
                        break;
                    }
                }
                // nobody writes while this one reads, so the next who does knows that these have been read
                i.upto.store(from, Release);
            }
            if run.size() >= RUN {
                run.sort();
                held += run.mem();
                runs.push(std::mem::take(&mut run));
                // others may have taken much since the loan
                if work::free() < work::machine() / 16 {
                    break;
                }
            }
            tick()?;
            self.give_way();
        }
        run.sort();
        runs.push(run);
        let (mut all, mut last, mut n, mut doubt, mut r) = (Merge::new(&runs), None::<&[u8]>, 0, vec![], Ok(()));
        got.tree = Tree::build(&mut std::iter::from_fn(|| {
            n += 1;
            if n % 4096 == 0 {
                r = tick();
            }
            let k = all.next().filter(|_| r.is_ok())?;
            if unique
                && let Some(before) = last.replace(k)
                && before[..before.len() - 4] == k[..k.len() - 4]
            {
                // one of the two may have another by now
                r = self.differ(log, born, before, k);
                doubt.push(k[..k.len() - 4].to_vec());
            }
            r.is_ok().then_some(k)
        }));
        r?;
        drop(runs);
        work::freed(held);
        note(Event::KeysSorted, got.tree.len as u64);
        note(Event::BytesSorted, got.tree.mem() as u64);
        for round in 0.. {
            let mut d = self.write();
            let i = d.open(born)?;
            let (new, gone) = (std::mem::take(&mut i.tree), std::mem::take(i.gone.as_deref_mut().unwrap()));
            if new.len + gone.len > FEW && round < ROUNDS {
                drop(d);
                catch_up(&mut got, &new, &gone, unique, &mut doubt);
                drop((new, gone));
                tick()?;
                self.give_way();
                continue;
            }
            catch_up(&mut got, &new, &gone, unique, &mut doubt);
            if let Some(k) = doubt.first() {
                let doc = d.doc(log, got.holders(k)[1]).unwrap();
                return Err(dup(&self.ns, &d.opened(born)?.def, doc, k));
            }
            d.open(born)?.join(got);
            break;
        }
        Ok(())
    }
    /// Two keys of a unique index are the same but for the record: an error if both documents have it still.
    fn differ(&self, log: &Log, born: u64, a: &[u8], b: &[u8]) -> Res<()> {
        let d = self.read();
        let i = d.opened(born)?;
        let key = &b[..b.len() - 4];
        let doc = |k: &[u8]| d.doc(log, u32::from_be_bytes(*k.last_chunk().unwrap())).filter(|x| i.keys(x).is_ok_and(|k| k.v.iter().any(|k| k == key)));
        match (doc(a), doc(b)) {
            (Some(_), Some(doc)) => Err(dup(&self.ns, &i.def, doc, key)),
            _ => Ok(()),
        }
    }
    /// Adds an index, unless it is there already (false). `compare` says whether an existing one is the same (true) or clashes (an error).
    pub fn build_index(&self, log: &Log, def: Def, compare: Same, tick: &mut dyn FnMut() -> Res<()>) -> Res<bool> {
        let mut made = vec![];
        self.build_all(log, vec![def], compare, &mut made, tick)?;
        Ok(!made.is_empty())
    }
    /// The same for several. `made` gets the names of those that are complete and were not there, also when a later one fails.
    pub fn build_all(&self, log: &Log, defs: Vec<Def>, compare: Same, made: &mut Vec<String>, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        let mut open = vec![];
        let r = defs.into_iter().try_for_each(|mut def| {
            let name = def.name.clone();
            loop {
                match self.place(log, def, compare, &mut || self.go_on(log).and_then(|_| tick()))? {
                    Placed::There => {}
                    Placed::Built => made.push(name),
                    Placed::Open(born) => open.push((name, born)),
                    Placed::Busy(d) => {
                        def = d;
                        // others may wait for these in turn
                        if !open.is_empty() {
                            self.fill_all(log, &mut open, made, tick)?;
                        }
                        self.go_on(log)?;
                        tick()?;
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                }
                return Ok(());
            }
        });
        let r = r.and_then(|_| self.fill_all(log, &mut open, made, tick));
        if let Err(e) = &r {
            note(Event::BuildFailed, (e.code == DUP) as u64);
            let mut d = self.write();
            d.idx.retain(|i| !open.iter().any(|o| o.1 == i.born));
            self.note(&d);
        }
        r
    }
    /// Fills indexes that have their places, several at once if there are processors to spare, and puts their names into `made`.
    fn fill_all(&self, log: &Log, open: &mut Vec<(String, u64)>, made: &mut Vec<String>, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        let mut crew = Crew::new(open.len().saturating_sub(1));
        let (beside, own) = (crew.helpers() + 1, crate::own::own());
        // The first that fails says why the command does, so those before it go on.
        let (next, bad, stop, away) = (AtomicUsize::new(0), AtomicUsize::new(usize::MAX), AtomicBool::new(false), AtomicUsize::new(beside - 1));
        let fail = Mutex::new(None);
        let work = |tick: &mut dyn FnMut() -> Res<()>| {
            while let n = next.fetch_add(1, SeqCst)
                && let Some((name, born)) = open.get(n)
            {
                let _work = waits::work(waits::Work::Index);
                let r = self.fill(log, *born, beside, &mut || {
                    if stop.load(Relaxed) || bad.load(Relaxed) < n {
                        return err(INTERRUPTED, "operation was interrupted");
                    }
                    self.go_on(log)?;
                    tick()
                });
                if let Err(mut e) = r {
                    if e.code == GONE {
                        e.msg = format!("index {name} was dropped while it was built");
                    }
                    let mut f = fail.lock().unwrap();
                    if n < bad.fetch_min(n, SeqCst) {
                        *f = Some(e);
                    }
                }
            }
        };
        let mut over = Ok(());
        std::thread::scope(|s| {
            let sent = crew.send(s, || {
                let _gone = Gone(&away);
                crate::own::enter(own);
                work(&mut || Ok(()));
            });
            away.fetch_sub(beside - 1 - sent, SeqCst); // there was no thread for these
            let mut tick = || {
                if over.is_ok() {
                    over = tick();
                    stop.store(over.is_err(), SeqCst);
                }
                if over.is_ok() { Ok(()) } else { err(INTERRUPTED, "operation was interrupted") }
            };
            work(&mut tick);
            while away.load(SeqCst) > 0 {
                _ = tick();
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        over?;
        fail.into_inner().unwrap().map_or(Ok(()), Err)?;
        made.extend(open.drain(..).map(|o| o.0));
        Ok(())
    }
}
/// A helper that leaves, also when it fails.
struct Gone<'a>(&'a AtomicUsize);
impl Drop for Gone<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, SeqCst);
    }
}
impl Data {
    /// The index with this number while it is being built.
    pub fn opened(&self, born: u64) -> Res<&Index> {
        self.idx.iter().chain(self.by_id.as_deref()).find(|i| i.born == born).map_or_else(lost, Ok)
    }
    pub fn open(&mut self, born: u64) -> Res<&mut Index> {
        self.idx.iter_mut().chain(self.by_id.as_deref_mut()).find(|i| i.born == born).map_or_else(lost, Ok)
    }
}
fn lost<T>() -> Res<T> {
    err(GONE, "the index was dropped while it was built")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bson::*;
    use crate::options::Options;
    use crate::store::Db;

    struct Rand(u64);
    impl Rand {
        fn below(&mut self, n: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
    }
    fn doc(r: &mut Rand, id: i64, u: i64) -> Vec<u8> {
        crate::oplog::doc(|o| {
            o.i64("_id", id);
            o.i64("u", u);
            match r.below(4) {
                0 => {}
                1 => {
                    let a = o.begin_el(ARRAY, b"a");
                    (0..r.below(5)).for_each(|i| o.i32(&i.to_string(), r.below(50) as i32));
                    o.end(a);
                }
                2 => o.str("a", ["red", "RED", "green tea", "a longer text than the others"][r.below(4) as usize]),
                _ => o.i32("a", r.below(50) as i32),
            }
            let a = o.begin_el(ARRAY, b"p");
            o.f64("0", r.below(90) as f64);
            o.f64("1", r.below(90) as f64);
            o.end(a);
        })
    }
    fn defs() -> Vec<Vec<u8>> {
        let one = |k: &[(&str, &str)], more: &dyn Fn(&mut Vec<u8>)| {
            crate::oplog::doc(|o| {
                let d = o.begin_el(DOC, b"key");
                for (f, w) in k {
                    if let Ok(n) = w.parse() { o.i32(f, n) } else { o.str(f, w) }
                }
                o.end(d);
                more(o);
            })
        };
        let filter = crate::oplog::doc(|o| o.i32("a", 7));
        let rule = crate::oplog::doc(|o| {
            o.str("locale", "en");
            o.i32("strength", 2);
        });
        vec![
            one(&[("u", "1")], &|o| o.bool("unique", true)),
            one(&[("a", "1")], &|_| {}),
            one(&[("a", "-1"), ("u", "1")], &|o| o.bool("sparse", true)),
            one(&[("u", "-1")], &|o| o.doc("partialFilterExpression", &filter)),
            one(&[("_id", "hashed")], &|_| {}),
            one(&[("a", "text")], &|_| {}),
            one(&[("p", "2dsphere")], &|_| {}),
            one(&[("$**", "1")], &|_| {}),
            one(&[("a", "1"), ("_id", "1")], &|o| o.doc("collation", &rule)),
        ]
    }
    fn all(i: &Index) -> Vec<Vec<u8>> {
        let (mut v, mut k, mut p) = (vec![], vec![], i.tree.seek(&[]));
        while i.tree.read(p, &mut k) {
            v.push(k.clone());
            p = i.tree.next(p);
        }
        v
    }
    fn beside(test: impl Fn(&Db, &std::sync::Arc<Coll>)) {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("kalkidb-fill-{}-{}", std::process::id(), N.fetch_add(1, SeqCst)));
        let db = Db::open(dir.to_str().unwrap(), false, None).unwrap();
        let c = db.create("db.c", Options::default()).unwrap();
        test(&db, &c);
        db.log.close();
        drop((c, db));
        std::fs::remove_dir_all(&dir).unwrap();
    }
    /// Indexes of every kind, built while another thread changes documents, hold what one built from the documents as they are does.
    #[test]
    fn what_is_written_meanwhile_is_in_it() {
        const N: i64 = 6000;
        for round in 0..12 {
            beside(|db, c| {
                let r = &mut Rand(round * 77 + 1);
                (0..N).for_each(|i| _ = c.change().unwrap().insert(&db.log, c, &doc(r, i, i)).unwrap());
                let stop = AtomicBool::new(false);
                std::thread::scope(|s| {
                    s.spawn(|| {
                        let (r, mut new) = (&mut Rand(round + 1000), N);
                        while !stop.load(SeqCst) {
                            if r.below(if round % 4 == 3 { 300 } else { u64::MAX }) == 0 {
                                // nothing is left for a moment
                                let mut d = c.change().unwrap();
                                let ids: Vec<u32> = d.ids.all().filter(|r| d.ids.off(*r).is_some()).collect();
                                ids.iter().for_each(|x| d.remove(&db.log, c, *x).unwrap());
                            }
                            for _ in 0..r.below(4) {
                                new += 1;
                                c.change().unwrap().insert(&db.log, c, &doc(r, new, new)).unwrap();
                            }
                            let mut d = c.change().unwrap();
                            let n = d.ids.len().max(1) as u64;
                            let some = |d: &Data, r: &mut Rand| (0..20).find_map(|_| Some(r.below(n) as u32).filter(|x| d.ids.off(*x).is_some()));
                            let (Some(a), Some(b)) = (some(&d, r), some(&d, r)) else { continue };
                            let num = |d: &Data, x: u32, k| opt_int(d.doc(&db.log, x).unwrap(), k, 0);
                            let (id, u) = (num(&d, a, "_id"), num(&d, a, "u"));
                            if r.below(3) == 0 {
                                d.remove(&db.log, c, a).unwrap();
                            } else {
                                new += 1;
                                d.replace(&db.log, c, a, &doc(r, id, new)).unwrap();
                            }
                            // its number goes to another, so the unique index has seen that twice
                            if a != b {
                                let id = num(&d, b, "_id");
                                d.replace(&db.log, c, b, &doc(r, id, u)).unwrap();
                            }
                        }
                    });
                    let mut made = vec![];
                    let mut work = defs();
                    work.rotate_left(round as usize % 9);
                    let parsed = work.iter().map(|d| Def::parse(d).unwrap()).collect();
                    let done = c.build_all(&db.log, parsed, |a, b| Ok(a.name == b.name), &mut made, &mut || Ok(()));
                    let own = c.need_by_id(&db.log, &mut || Ok(()));
                    stop.store(true, SeqCst);
                    done.unwrap();
                    own.unwrap();
                    assert_eq!(made.len(), 9);
                });
                let d = c.read();
                assert_eq!(d.ready().count(), 9);
                for i in d.ready().chain(d.by_id.as_deref()) {
                    let def = if i.def.name == "_id_" { Def::parse(&crate::oplog::doc(|o| o.doc("key", &crate::store::id_key()))).unwrap() } else { Def::parse(&i.def.to_doc()).unwrap() };
                    let new = d.build(&db.log, def, "", &mut || Ok(())).unwrap();
                    let name = &i.def.name;
                    assert!(all(i) == all(&new), "{name}: other keys");
                    assert!(i.gone.is_none() && i.done() && i.multikey >= new.multikey && i.cut >= new.cut && new.paths.iter().all(|p| i.paths.contains(p)), "{name}");
                    assert!((0..i.seen.len()).all(|n| i.seen[n].load(Relaxed) & new.seen[n].load(Relaxed) == new.seen[n].load(Relaxed) && i.single(n) <= new.single(n)), "{name}");
                }
            });
        }
    }
    /// The first index that fails says why, none is left behind, and a build that is stopped leaves nothing either.
    #[test]
    fn what_fails_leaves_nothing() {
        beside(|db, c| {
            let r = &mut Rand(5);
            (0..9000).for_each(|i| _ = c.change().unwrap().insert(&db.log, c, &doc(r, i, if i == 8000 { 17 } else { i })).unwrap());
            let same: Same = |a, b| Ok(a.name == b.name);
            let build = |defs: Vec<Vec<u8>>, tick: &mut dyn FnMut() -> Res<()>| {
                let mut made = vec![];
                let e = c.build_all(&db.log, defs.iter().map(|d| Def::parse(d).unwrap()).collect(), same, &mut made, tick).unwrap_err();
                (e.code, e.msg.to_string(), made)
            };
            let mut all = defs();
            all.rotate_left(1);
            let (code, msg, made) = build(all.clone(), &mut || Ok(()));
            assert!(code == DUP && msg.contains("{ u: 17 }") && made.is_empty(), "{code} {msg} {made:?}");
            assert!(c.read().idx.is_empty() && c.read_defs().is_empty());
            all.pop();
            for n in [0, 1, 3, 8] {
                let mut left = n;
                let got = build(all.clone(), &mut || {
                    left -= 1;
                    if left < 0 { err(TIMEOUT, "enough") } else { Ok(()) }
                });
                assert_eq!((got.0, got.2), (TIMEOUT, vec![]), "after {n}");
                assert!(c.read().idx.is_empty() && c.read_defs().is_empty());
            }
        });
    }
}

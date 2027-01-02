//! The writing side of a query: finding what a command is to change, and changing it under the collection's lock.
use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::cursor::Cursor;
use crate::engine::exec::find::{check_live, matches, names_them, single_id};
use crate::engine::exec::planning::{aim, plan_again, used};
use crate::engine::exec::query::Query;
use crate::engine::exec::rules::allowed;
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::{Scan, TRIES};
use crate::engine::plan::{self, Access, Choice, Plan, Want};
use crate::engine::search;
use crate::language::meta;
use crate::language::query::M;
use crate::storage::index::NO_RID;
use crate::storage::mvcc::{Overlay, Seen, View};
use crate::storage::spec::Kind;
use crate::storage::store::{Coll, Data, Db, Step};
use crate::types::bson::*;
use crate::types::collation;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

/// Transactions can't write to capped collections.
fn no_capped(c: &Coll) -> Res<()> {
    if c.capped.is_none() { Ok(()) } else { err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Collection '{}' is a capped collection. Writes in transactions are not allowed on capped collections.", c.ns)) }
}
/// Refuses that also when there will be nothing to change.
fn may_change(c: &Coll, run: &Run) -> Res<()> {
    if run.view.as_ref().is_some_and(|v| v.txn.is_some()) { no_capped(c) } else { Ok(()) }
}
/// A collection's data on its way to be changed: for good, or as part of a transaction.
pub struct Target<'a> {
    pub d: &'a mut Data,
    pub db: &'a Db,
    pub c: &'a Coll,
    view: Option<&'a View>,
}
impl<'a> Target<'a> {
    pub fn new(d: &'a mut Data, db: &'a Db, c: &'a Coll, view: Option<&'a View>) -> Target<'a> {
        Target { d, db, c, view: view.filter(|v| v.txn.is_some()) }
    }
    /// May a transaction write here at all?
    fn open(&self) -> Res<()> {
        if self.view.is_some() {
            no_capped(self.c)?;
        }
        if self.view.is_some() && self.c.series {
            return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Cannot write to a time-series collection in a multi-document transaction: {}", self.c.ns));
        }
        if self.view.is_some_and(|v| self.c.is_dropped() || self.c.altered() > v.snap.ts) {
            return err(crate::base::err::WRITE_CONFLICT, format!("Caused by :: Unable to write to collection '{}' due to catalog changes; please retry the operation :: Please retry your operation or multi-document transaction.", self.c.ns));
        }
        Ok(())
    }
    pub fn insert(&mut self, doc: &[u8]) -> Res<u32> {
        self.insert_hashed(doc, None)
    }
    /// `hashed`: see [crate::storage::log::Log::hash_ahead].
    pub fn insert_hashed(&mut self, doc: &[u8], hashed: crate::storage::log::Hashed) -> Res<u32> {
        self.open()?;
        if self.view.is_some() {
            work::grow()?; // nothing can be refused any more when it commits
        }
        match self.view {
            None => self.d.insert_hashed(&self.db.log, self.c, doc, hashed),
            Some(v) => v.txn.as_ref().unwrap().insert(self.d, &self.db.log, self.c, v.snap.ts, doc),
        }
    }
    pub fn replace(&mut self, rid: u32, old: &[u8], doc: &[u8]) -> Res<()> {
        self.open()?;
        may_go(self.db, self.d, rid)?;
        match self.view {
            None => self.d.replace(&self.db.log, self.c, rid, doc),
            Some(v) => v.txn.as_ref().unwrap().replace(self.d, &self.db.log, self.c, v.snap.ts, rid, old, doc),
        }
    }
    /// Carries out an update by changing the document in place, if it can be done that way. Says whether something changed.
    /// None: nothing was done. Not for a shard, where a change may move the document to another.
    pub fn tweak(&mut self, rid: u32, old: &[u8], u: &crate::language::update::Update) -> Res<Option<bool>> {
        if old.len() < crate::storage::log::LEAST || self.view.is_some() || self.c.is_choosy() {
            return Ok(None);
        }
        let told = self.db.log.replicated();
        if told && (!self.db.log.small() || self.c.local()) {
            return Ok(None);
        }
        let Some((edits, paths, forced)) = u.edits(old) else { return Ok(None) };
        if told {
            self.open()?;
            self.d.claimed(rid, 0)?;
            if edits.is_empty() || !crate::storage::oplog::describe_few(&self.db.log, self.c, old, u, &paths, &edits) {
                return Ok(None);
            }
        }
        if edits.is_empty() {
            return Ok(Some(forced));
        }
        Ok(self.d.tweak(&self.db.log, self.c, rid, &edits, &paths)?.then_some(true))
    }
    pub fn remove(&mut self, rid: u32, old: &[u8]) -> Res<()> {
        self.open()?;
        sure()?;
        may_go(self.db, self.d, rid)?;
        match self.view {
            None => self.d.remove(&self.db.log, self.c, rid),
            Some(v) => v.txn.as_ref().unwrap().remove(self.d, &self.db.log, self.c, v.snap.ts, rid, old),
        }
    }
}
/// May this document be deleted, or another put in its place? A damaged one may have been chosen by what is damaged. The other members of a set
/// have it whole, and one of them takes over. Alone, whoever names it by its _id can do away with it.
fn may_go(db: &Db, d: &Data, rid: u32) -> Res<()> {
    let Some(off) = d.ids.off(rid).filter(|off| !db.log.intact(*off)) else { return Ok(()) };
    if work::named() && !db.others.load(Relaxed) {
        return Ok(());
    }
    work::met_hurt(off);
    let way = if db.log.replicated() && db.others.load(Relaxed) { "Another member, which has it whole, takes over from this one: try again" } else { "Nobody can tell whether it is meant by this filter. Name it by its _id to replace or delete it" };
    err(DAMAGED, format!("{} {way}", db.told(off)))
}
/// For whoever is careful and doesn't name what it means: what has been met that is damaged may be what was asked for, or may not.
fn sure() -> Res<()> {
    if work::careful() && !work::named() { work::intact() } else { Ok(()) }
}
/// What a command makes of a document before it changes it, while the collection is not locked: that can take long.
pub trait Ahead {
    /// Could it take long for this one?
    fn long(&self, doc: &[u8]) -> bool;
    /// Has it been made already, of these very bytes?
    fn has(&self, rid: u32, doc: &[u8]) -> bool;
    /// Makes it, and keeps it for when the document is changed. Gives how many bytes that takes.
    fn make(&self, rid: u32, doc: Vec<u8>) -> Res<usize>;
}
/// There is nothing to make.
impl Ahead for () {
    fn long(&self, _: &[u8]) -> bool {
        false
    }
    fn has(&self, _: u32, _: &[u8]) -> bool {
        true
    }
    fn make(&self, _: u32, _: Vec<u8>) -> Res<usize> {
        Ok(0)
    }
}
/// How often that is begun anew because others have changed the document meanwhile. Then it is done under the lock, or it might never end.
const ANEW: usize = 20;
/// Documents and bytes of them, what may be made of them, and the time for it, before the collection is locked for these.
const GROUP: usize = 64;
const GROUP_BYTES: usize = 1 << 20;
const GROUP_MADE: usize = 4 << 20;
const GROUP_TIME: Duration = Duration::from_millis(100);
/// From this size on a document is no work for a network thread.
const HEAVY: usize = 64 << 10;
/// What is done with documents before the lock.
struct Before<'a> {
    filter: &'a M,
    ahead: &'a dyn Ahead,
    passed: Passed,
    /// The filter can take long.
    slow: bool,
    tries: usize,
}
impl<'a> Before<'a> {
    fn of(filter: &'a M, ahead: &'a dyn Ahead) -> Before<'a> {
        Before { filter, ahead, passed: Passed::of(filter), slow: filter.is_slow(), tries: 0 }
    }
    /// Is there something to do for this document that must not be done under the lock?
    fn lacks(&self, rid: u32, doc: &[u8]) -> bool {
        self.tries < ANEW && (self.slow && !self.passed.knows(rid, doc) || self.ahead.long(doc) && !self.ahead.has(rid, doc))
    }
    /// Does it, with nothing locked. None: the document does not match.
    fn ready(&mut self, rid: u32, doc: Vec<u8>, run: &mut Run) -> Res<Option<usize>> {
        run.tick(0)?;
        if doc.len() >= HEAVY {
            run.heavy()?;
        }
        if self.slow && !self.passed.knows(rid, &doc) {
            if !matches(self.filter, &doc)? {
                return Ok(None);
            }
            self.passed.note(rid, &doc);
        }
        if self.ahead.long(&doc) && !self.ahead.has(rid, &doc) { self.ahead.make(rid, doc).map(Some) } else { Ok(Some(0)) }
    }
    /// The same for the next of these records. Gives those that do not match.
    fn group(&mut self, db: &Db, c: &Coll, view: Option<&View>, rids: &[u32], run: &mut Run) -> Res<HashSet<u32>> {
        let (mut all, mut size) = (vec![], 0);
        {
            let d = c.look()?;
            for &rid in rids.iter().take(GROUP) {
                let doc = match view {
                    Some(v) => doc_in(db, c, &d, v, rid),
                    None => d.doc(&db.log, rid).map(<[u8]>::to_vec),
                };
                let Some(doc) = doc.filter(|d| self.lacks(rid, d)) else { continue };
                size += doc.len();
                all.push((rid, doc));
                if size >= GROUP_BYTES {
                    break;
                }
            }
        }
        self.tries += 1;
        let (start, mut made, mut out) = (Instant::now(), 0, HashSet::new());
        for (rid, doc) in all {
            match self.ready(rid, doc, run)? {
                Some(n) => made += n,
                None => _ = out.insert(rid),
            }
            if made >= GROUP_MADE || start.elapsed() >= GROUP_TIME {
                break;
            }
        }
        Ok(out)
    }
}
/// Finds the first match in order and changes it, all under one write lock.
/// `f` gets the locked data, the record and its document.
pub fn change_one<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, ahead: &dyn Ahead, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    may_change(c, run)?;
    let _named = work::Named::is(work::named() || names_them(&q.filter));
    if q.filter.has_text() && !q.filter.aimed() {
        let mut filter = q.filter.clone();
        aim(c, &mut filter)?;
        return change_one(db, c, &Query { filter, sort: q.sort.clone(), skip: q.skip, limit: q.limit, hint: q.hint.clone(), asks: q.asks, ..Default::default() }, run, ahead, f);
    }
    if let Some(v) = run.view.clone() {
        return change_seen(db, c, q, run, &v, ahead, f);
    }
    let mut tries = 0;
    let mut before = Before::of(&q.filter, ahead);
    // Straight to one document: the common case.
    while let Some(id) = single_id(&q.filter).filter(|_| q.hint.is_none() && q.asks == 0) {
        let mut d = c.change()?;
        if d.loose || !collation::same(d.rule, collation::current()) {
            drop(d);
            break;
        }
        run.planned.summary.clear();
        run.planned.summary.push_str("IDHACK");
        check_live(c)?;
        if tries < TRIES && d.lacks_id(&db.log, &id, &mut run.limits.cold) {
            // others need not wait for the disk
            tries += 1;
            drop(d);
            run.tick(0)?;
            continue;
        }
        let Some(rid) = d.find_id(&db.log, &id) else { return Ok(None) };
        run.count.keys += 1;
        run.count.docs += 1;
        let doc = d.doc(&db.log, rid).unwrap();
        if before.lacks(rid, doc) {
            let doc = doc.to_vec();
            drop(d);
            before.tries += 1;
            if before.ready(rid, doc, run)?.is_none() {
                return Ok(None);
            }
            continue;
        }
        if !matches!(q.filter, M::Path(..)) && !before.passed.still(&q.filter, rid, doc)? {
            return Ok(None);
        }
        run.free(&c.ns)?;
        let r = f(&mut Target::new(&mut d, db, c, None), rid, doc);
        if matches!(&r, Err(e) if e.code == WAIT) {
            drop(d);
            db.wait()?;
            tries = TRIES; // it has just been read
            continue;
        }
        run.writes.changes += 1;
        return r.map(Some);
    }
    change_first(db, c, q, run, before, f)
}
fn change_first<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, mut before: Before, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    loop {
        let q2 = Query { filter: q.filter.clone(), sort: q.sort.clone(), skip: q.skip, limit: 1, hint: q.hint.clone(), asks: q.asks, ..Default::default() };
        let (mut hit, mut what) = (NO_RID, vec![]);
        let passed = &mut before.passed;
        let found = Cursor::open(db, c.clone(), q2, run).and_then(|mut cu| {
            cu.each(db, run, &mut |rid, doc| {
                passed.note(rid, doc);
                (hit, what) = (rid, meta::now());
                Ok(false)
            })?;
            Ok(cu.passed())
        });
        let passed_over = match found {
            Err(e) if e.code == QUERY_PLAN_KILLED => {
                plan_again(c, run, e)?;
                continue;
            }
            r => r?,
        };
        if hit == NO_RID {
            if passed_over {
                run.tick(1)?;
                continue; // somebody was faster with the first one, but there may be others
            }
            return Ok(None);
        }
        let mut fits = true;
        let mut d = loop {
            let d = c.change()?;
            check_live(c)?;
            let Some(doc) = d.doc(&db.log, hit).filter(|doc| before.lacks(hit, doc)).map(<[u8]>::to_vec) else { break d };
            drop(d);
            before.tries += 1;
            fits = meta::with(what.clone(), || before.ready(hit, doc, run))?.is_some();
            if !fits {
                break c.change()?;
            }
        };
        // someone may have changed it between the locks: look again then
        let found = match d.doc(&db.log, hit) {
            Some(doc) if fits && before.passed.still(&q.filter, hit, doc)? => Some(doc),
            _ => None,
        };
        let Some(doc) = found else {
            drop(d);
            run.tick(1)?;
            continue;
        };
        run.free(&c.ns)?;
        let r = meta::with(what, || f(&mut Target::new(&mut d, db, c, None), hit, doc));
        if matches!(&r, Err(e) if e.code == WAIT) {
            drop(d);
            db.wait()?;
            continue;
        }
        run.writes.changes += 1;
        return r.map(Some);
    }
}
/// A document as a view has it.
fn doc_in(db: &Db, c: &Coll, d: &Data, v: &View, rid: u32) -> Option<Vec<u8>> {
    let over: Option<Arc<Overlay>> = v.txn.as_ref().and_then(|t| t.over(c.id));
    Seen { d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.doc(rid).map(<[u8]>::to_vec)
}
/// change_one() inside a transaction, where nobody else can change what it sees.
fn change_seen<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, v: &View, ahead: &dyn Ahead, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    let q2 = Query { filter: q.filter.clone(), sort: q.sort.clone(), skip: q.skip, limit: 1, hint: q.hint.clone(), asks: q.asks, ..Default::default() };
    let (mut hit, mut what) = (NO_RID, vec![]);
    Cursor::open(db, c.clone(), q2, run)?.each(db, run, &mut |rid, _| {
        (hit, what) = (rid, meta::now());
        Ok(false)
    })?;
    if hit == NO_RID {
        return Ok(None);
    }
    let seen = doc_in(db, c, &*c.look()?, v, hit);
    if let Some(doc) = seen.filter(|d| ahead.long(d)) {
        run.tick(0)?;
        meta::with(what.clone(), || ahead.make(hit, doc))?;
    }
    let mut d = c.change()?;
    let Some(doc) = doc_in(db, c, &d, v, hit) else { return Ok(None) };
    run.free(&c.ns)?;
    let r = meta::with(what, || f(&mut Target::new(&mut d, db, c, Some(v)), hit, &doc))?;
    run.writes.changes += 1;
    Ok(Some(r))
}
/// Before a long change locks the collection for its next records: has them in memory, so that nobody has to wait for the disk
/// too. The first `ready` are known to be.
pub fn warm(db: &Db, c: &Coll, rids: &[u32], ready: &mut usize, run: &mut Run) -> Res<()> {
    if *ready >= rids.len().min(80) {
        return Ok(());
    }
    let d = c.look()?;
    let mut size = 0;
    let next = rids[*ready..].iter().take(1024).take_while(|_| {
        size += d.usual();
        size < 4 << 20 || size == d.usual()
    });
    let n = next.fold(0, |n, r| {
        d.lacks(&db.log, [*r].into_iter(), &mut run.limits.cold);
        n + 1
    });
    drop(d);
    *ready += n;
    run.tick(0)
}
/// Collections with more documents than this are not searched on a network thread for all that match, unless `find_few` can do it.
const LARGE: usize = 2000;
/// How many documents, bytes of them, and keys of theirs a command may change there on a network thread, all with the collection
/// locked once: what takes about as long as moving to the pool. It does not wait there for the lock either.
pub const FEW: usize = 10;
const FEW_BYTES: usize = 16 << 10;
const FEW_KEYS: usize = 50;
/// Documents and keys that it may look at for that.
const FEW_LOOKED: i64 = 200;
/// Before the first change: the records that match, and whether they are few enough for a network thread. If they may not be, the
/// command moves to the pool, and has changed nothing yet.
fn find_many(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, few: usize, passed: &mut Passed) -> Res<(Vec<u32>, bool)> {
    // (when documents may have left memory, all but the first to change would be waited for right here, however small the collection)
    let small = run.pooled() || single_id(&q.filter).is_some() && !c.series || !db.log.is_cold() && c.look()?.ids.count <= LARGE;
    if !small {
        if run.writes.changes == 0 && run.view.is_none() && !work::claims() {
            run.planned.trying = true;
            work::hurry();
            let r = find_few(db, c, q, run, few, passed);
            run.planned.trying = false;
            if let Some(v) = r? {
                return Ok((v, true));
            }
        }
        run.heavy()?;
    }
    Ok((list_passed(db, c, q, run, passed)?, false))
}
/// The records that match, if an index or their _ids lead to them soon and they are few.
fn find_few(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, few: usize, passed: &mut Passed) -> Res<Option<Vec<u32>>> {
    if q.filter.has_text() || q.filter.near().is_some() || q.filter.is_slow() {
        return Ok(None);
    }
    let few = {
        let d = c.look()?;
        // the keys of texts and shapes take long to make
        if !d.idx.iter().all(|i| matches!(i.def.kind, Kind::Plain | Kind::Hashed)) {
            return Ok(None);
        }
        few.min(FEW_KEYS / (d.idx.len() + 1)).max(1)
    };
    let q = Query { filter: q.filter.clone(), hint: q.hint.clone(), ..Default::default() };
    let mut cu = Cursor::open(db, c.clone(), q, run)?;
    let short = match &cu.plan.access {
        Access::Ids(v) => v.len() <= FEW,
        Access::Index { ranges, skip: 0, .. } => ranges.len() <= FEW,
        _ => false,
    };
    if !short {
        return Ok(None);
    }
    let (mut rids, mut size, mut fits) = (vec![], 0, true);
    let budget = std::mem::replace(&mut run.limits.budget, FEW_LOOKED);
    cu.scan.most = FEW_LOOKED / 2;
    let r = cu.each(db, run, &mut |rid, doc| {
        rids.push(rid);
        passed.note(rid, doc);
        size += doc.len();
        fits = rids.len() <= few && size <= FEW_BYTES;
        Ok(fits)
    });
    run.limits.budget = budget;
    match r {
        Err(e) if e.code == QUERY_PLAN_KILLED => return Ok(None), // the pool makes another plan
        r => r?,
    }
    once(&mut rids);
    if fits && rids.is_empty() {
        used(&*c.look()?, &cu.plan.access);
    }
    Ok(fits.then_some(rids))
}
/// The documents that a filter with random parts has matched, by their records. A write must not test such a document again while
/// it is the same, as another draw would turn many of them down. Nor one that takes long to test, as the collection is locked then.
struct Passed(Option<HashMap<u32, u64>>);
impl Passed {
    fn of(m: &M) -> Passed {
        // (no saying what a script draws)
        Passed(m.any(&|m| matches!(m, M::Sample(_) | M::Where(_)) || matches!(m, M::Expr(e) if e.draws()) || m.is_slow()).then(HashMap::new))
    }
    /// Has it been found to match as it is now?
    fn knows(&self, rid: u32, doc: &[u8]) -> bool {
        self.0.as_ref().is_some_and(|p| p.get(&rid) == Some(&hash_bytes(0, doc)))
    }
    fn note(&mut self, rid: u32, doc: &[u8]) {
        if let Some(p) = &mut self.0 {
            p.insert(rid, hash_bytes(0, doc));
        }
    }
    /// Does it still match? Asked under the write lock, as others may have changed it since it was found.
    fn still(&self, m: &M, rid: u32, doc: &[u8]) -> Res<bool> {
        match &self.0 {
            Some(p) if p.get(&rid) == Some(&hash_bytes(0, doc)) => Ok(true),
            _ => matches(m, doc),
        }
    }
}
/// Changes every match, a group of records per lock. `few`: how many of them a network thread may change in a large collection.
pub fn change_many(db: &Db, c: &Arc<Coll>, mut q: Query, run: &mut Run, few: usize, ahead: &dyn Ahead, f: &mut dyn FnMut(&mut Target, u32, &[u8]) -> Res<()>) -> Res<()> {
    may_change(c, run)?;
    let _named = work::Named::is(work::named() || names_them(&q.filter));
    aim(c, &mut q.filter)?;
    let filter = q.filter.clone();
    // the full list first, so that documents an update moves in an index are not met again
    let mut before = Before::of(&filter, ahead);
    let (rids, quick) = find_many(db, c, &q, run, few, &mut before.passed)?;
    let (mut left, mut ready) = (&rids[..], 0);
    let view = run.view.clone();
    let (mut lacks, mut out) = (false, HashSet::new());
    while !left.is_empty() {
        warm(db, c, left, &mut ready, run)?;
        if std::mem::take(&mut lacks) {
            out = before.group(db, c, view.as_ref(), left, run)?;
        }
        let mut d = c.change()?;
        if view.is_none() {
            check_live(c)?;
        }
        if quick {
            used(&d, &run.planned.detail.as_ref().unwrap().access);
        }
        let (mut n, start, mut wait, mut step, mut size) = (0, work::done(), false, Step::new(), 0);
        // (a network thread shall not have to wait for the lock again)
        while n < left.len().min(64) && (quick || work::done() - start < 100_000 && !step.over(size)) {
            let rid = left[n];
            n += 1;
            if let Some(v) = &view {
                let Some(doc) = doc_in(db, c, &d, v, rid) else { continue };
                if before.lacks(rid, &doc) {
                    (n, lacks) = (n - 1, true);
                    break;
                }
                size = doc.len();
                run.free(&c.ns)?;
                f(&mut Target::new(&mut d, db, c, Some(v)), rid, &doc)?;
                run.writes.changes += 1;
                continue;
            }
            let Some(doc) = d.doc(&db.log, rid) else { continue };
            if out.remove(&rid) {
                continue;
            }
            if before.lacks(rid, doc) {
                (n, lacks) = (n - 1, true);
                break;
            }
            size = doc.len();
            if !before.passed.still(&filter, rid, doc)? {
                continue;
            }
            run.free(&c.ns)?;
            match f(&mut Target::new(&mut d, db, c, None), rid, doc) {
                Err(e) if e.code == WAIT => {
                    (n, wait) = (n - 1, true);
                    break;
                }
                r => r?,
            }
            run.writes.changes += 1;
        }
        drop(d);
        if n > 0 {
            before.tries = 0;
        }
        left = &left[n..];
        ready = ready.saturating_sub(n);
        if wait {
            db.wait()?;
        }
        run.tick(0)?;
        if !left.is_empty() {
            c.give_way();
        }
    }
    sure()
}
/// Each record once: one that was changed meanwhile can come up a second time, further on in the index that is read.
fn once(rids: &mut Vec<u32>) {
    if rids.is_sorted_by(|a, b| a < b) {
        return;
    }
    let mut all = rids.clone();
    all.sort_unstable();
    if all.windows(2).any(|w| w[0] == w[1]) {
        let mut seen = std::collections::HashSet::with_capacity(all.len());
        rids.retain(|r| seen.insert(*r));
    }
}
/// The records that match, in no order.
pub fn list(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run) -> Res<Vec<u32>> {
    list_passed(db, c, q, run, &mut Passed(None))
}
fn list_passed(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, passed: &mut Passed) -> Res<Vec<u32>> {
    let mut rids = vec![];
    loop {
        let q2 = Query { filter: q.filter.clone(), sort: vec![], hint: q.hint.clone(), ..Default::default() };
        let mut cu = Cursor::open(db, c.clone(), q2, run)?;
        match cu.each(db, run, &mut |rid, doc| {
            rids.push(rid);
            passed.note(rid, doc);
            Ok(true)
        }) {
            Err(e) if e.code == QUERY_PLAN_KILLED => {
                plan_again(c, run, e)?;
                rids.clear();
                continue;
            }
            r => r?,
        }
        once(&mut rids);
        // a small collection is read through, but others shall see the changes in the order in which MongoDB makes them
        if db.log.replicated() && q.hint.is_none() && run.planned.summary.starts_with("COLLSCAN") && plan::along_id(&q.filter) {
            let d = c.look()?;
            let key = |x: &[u8]| get(x, b"_id").map(|e| crate::storage::mvcc::id_key_of(&e));
            rids.sort_by_cached_key(|r| match &run.view {
                Some(v) => doc_in(db, c, &d, v, *r).and_then(|x| key(&x)),
                None => d.doc(&db.log, *r).and_then(key),
            });
        }
        return Ok(rids);
    }
}
/// Removes every match, on a member of a replica set. The oplog shows ten at a time as one entry, the last of them first, as in MongoDB.
pub fn remove_many(db: &Db, c: &Arc<Coll>, mut q: Query, run: &mut Run, n: &mut i64) -> Res<()> {
    let _named = work::Named::is(work::named() || names_them(&q.filter));
    aim(c, &mut q.filter)?;
    let filter = q.filter.clone();
    let mut before = Before::of(&filter, &());
    let (mut rids, quick) = find_many(db, c, &q, run, FEW, &mut before.passed)?;
    loop {
        let changed = remove_these(db, c, &rids, quick, &before, run, n)?;
        if changed.is_empty() {
            return sure();
        }
        // (others have changed them since they were found, and to test them takes long)
        rids.clear();
        for rid in changed {
            let doc = c.look()?.doc(&db.log, rid).map(<[u8]>::to_vec);
            if let Some(doc) = doc
                && before.ready(rid, doc, run)?.is_some()
            {
                rids.push(rid);
            }
        }
        before.tries += 1;
    }
}
/// Gives those that were not removed because nobody knows whether they still match.
fn remove_these(db: &Db, c: &Arc<Coll>, rids: &[u32], quick: bool, before: &Before, run: &mut Run, n: &mut i64) -> Res<Vec<u32>> {
    let (mut left, mut ready, mut changed) = (rids, 0, vec![]);
    while !left.is_empty() {
        warm(db, c, left, &mut ready, run)?;
        let had = left.len();
        let mut d = c.change()?;
        check_live(c)?;
        if quick {
            used(&d, &run.planned.detail.as_ref().unwrap().access);
        }
        let (start, mut wait, mut step) = (work::done(), false, Step::new());
        for _ in 0..8 {
            let (mut at, mut some) = (0, vec![]);
            while at < left.len() && some.len() < 10 {
                let rid = left[at];
                at += 1;
                let Some(doc) = d.doc(&db.log, rid) else { continue };
                if before.lacks(rid, doc) {
                    changed.push(rid);
                } else if before.passed.still(before.filter, rid, doc)? {
                    some.push(rid);
                }
            }
            if !some.is_empty() {
                run.free(&c.ns)?;
                sure()?;
                some.iter().try_for_each(|rid| may_go(db, &d, *rid))?;
                some.reverse();
                match d.remove_together(&db.log, c, &some) {
                    Err(e) if e.code == WAIT => {
                        wait = true;
                        break;
                    }
                    r => r?,
                }
                *n += some.len() as i64;
                run.writes.changes += some.len() as u64;
            }
            left = &left[at..];
            if work::done() - start > 100_000 || step.over(usize::MAX) {
                break;
            }
        }
        drop(d);
        ready = ready.saturating_sub(had - left.len());
        if wait {
            db.wait()?;
        }
        run.tick(0)?;
        if !left.is_empty() {
            c.give_way();
        }
    }
    Ok(changed)
}
/// Is there a match? Asked with the write lock held, before an upsert inserts.
pub fn exists_locked(db: &Db, c: &Coll, d: &Data, q: &Query, run: &mut Run) -> Res<bool> {
    let mut own;
    let mut m = &q.filter;
    if m.has_text() {
        own = m.clone();
        search::aim(d, &mut own)?;
        m = &own;
    }
    // through the same index: one with gaps would otherwise see less than this does, and the upsert would never end
    let hint = q.hint.as_ref().and_then(|h| get(h, b""));
    let only = allowed(c, q, run);
    let w = Want { filter: m, sort: &[], limit: 1, hint: hint.as_ref(), fields: None, only: only.as_ref().map(|o| &o.indexes[..]), nulls: false, bounds: None, scored: false, skips: true, must: false, leads: false, at: run.view.as_ref().map(|v| v.snap.ts) };
    let p = match plan::choose(d, &w)? {
        Choice::Ready(p) => p,
        Choice::NeedById => Plan::new(Access::Scan { back: false }, true),
    };
    let mut s = Scan::new(p.access, &Query { hint: q.hint.clone(), ..Query::default() });
    let mut hit = false;
    while !s.done && !hit {
        s.step(c, d, &db.log, m, run, &mut |_, _, _| {
            hit = true;
            Ok(false)
        })?;
    }
    Ok(hit)
}

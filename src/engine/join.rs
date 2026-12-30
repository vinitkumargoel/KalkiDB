//! What a $lookup keeps from one document to the next, so that it need not read the other collection again for each: the
//! places of the values it looks for, or the whole result when that is always the same. It gives what reading again would
//! give: as soon as a collection has changed, nothing kept from before counts.
use crate::types::bson::*;
use crate::base::err::*;
use crate::engine::exec::{Cursor, Query, Run, find_any};
use crate::storage::mvcc::Overlay;
use crate::storage::options::Options;
use crate::engine::plan::{Access, Plan};
use crate::language::query::{Cmp, M, P, Path};
use crate::storage::store::{Coll, Db};
use crate::base::work::{self, Mem};
use std::collections::HashMap;
use std::sync::Arc;

/// Most that one of the two may take. The query goes on without it past that.
fn most() -> usize {
    (work::machine() as usize / 32).min(100 << 20)
}
/// Takes note of what is held, unless that is too much.
fn room(mem: &mut Mem, n: usize) -> bool {
    let ok = n <= most() && mem.set(n).is_ok();
    if !ok {
        _ = mem.set(0);
    }
    ok
}

/// A collection as it was at some moment, for a command that reads the newest versions or a snapshot.
#[derive(Clone)]
pub struct State {
    coll: Arc<Coll>,
    /// How many changes there had been, or the snapshot's time.
    at: u64,
    /// What the transaction itself had changed.
    over: Option<Arc<Overlay>>,
    /// What a view showed.
    view: Option<Arc<Options>>,
}
impl State {
    pub fn of(coll: &Arc<Coll>, run: &Run) -> Res<State> {
        let (at, over) = match &run.view {
            Some(v) => (v.snap.ts, v.txn.as_ref().and_then(|t| t.over(coll.id))),
            None => (coll.look()?.ver, None),
        };
        Ok(State { at, over, view: coll.is_view().then(|| coll.options()), coll: coll.clone() })
    }
    pub(crate) fn is(&self, o: &State) -> bool {
        fn one<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>) -> bool {
            match (a, b) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                (None, None) => true,
                _ => false,
            }
        }
        Arc::ptr_eq(&self.coll, &o.coll) && self.at == o.at && one(&self.over, &o.over) && one(&self.view, &o.view)
    }
}
/// A name that was looked up, and the collection it stood for.
pub type Read = (String, Option<State>);
fn same(a: &Option<State>, b: &Option<State>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.is(b),
        (None, None) => true,
        _ => false,
    }
}
/// Adds to a list what is not in it yet.
pub fn note(list: &mut Vec<Read>, r: Read) {
    if !list.iter().any(|x| x.0 == r.0 && same(&x.1, &r.1)) {
        list.push(r);
    }
}

/// Where the values of a field are found: half of a value's hash, then the place in `rids` of a record that has it, in
/// order. The records are in the order in which a scan gives them.
struct Table {
    path: Path,
    of: State,
    at: Vec<u64>,
    rids: Vec<u32>,
    _mem: Mem,
}
/// The state of one $lookup.
#[derive(Default)]
pub struct Join {
    table: Option<Table>,
    /// There was no room for a table.
    full: bool,
    /// Whether the plan of the last query was to read everything, and what such queries have looked at since the last table.
    scans: bool,
    looked: u64,
    /// How many there were, and how often the table was of use.
    n: u32,
    used: u32,
    /// How many times as much as the collection holds they may look at before a table is made. It grows while tables are
    /// out of date before they have paid off.
    wait: Option<u64>,
    /// What the first query asked of each field: a table is of use for one of which the next ask something else.
    first: Vec<(String, u64)>,
    path: Option<String>,
    /// The array of all results, and the collections it is from.
    kept: Option<Vec<u8>>,
    /// The documents that the first stages of the pipeline give, where these are the same for all and the others are not.
    front: Option<Arc<Vec<u8>>>,
    /// Those of `inner` belong to the other stages alone.
    parted: bool,
    reads: Vec<Read>,
    notes: bool,
    /// How often it ran for that.
    runs: u32,
    /// Something in the pipeline gives another value each time, or there is no room for the result.
    varies: bool,
    mem: Mem,
    /// Those of the $lookups in its pipeline, which is opened anew for each document.
    inner: Vec<Box<Join>>,
    answers: Answers,
    /// The fields that the stages after it need, if not all.
    few: Option<Vec<String>>,
}
/// What was found for single values, as many documents often ask for few of them. For a $lookup without a pipeline.
#[derive(Default)]
struct Answers {
    ns: String,
    of: Option<State>,
    /// By type and bytes of the value: the array of what was found.
    list: HashMap<Vec<u8>, Vec<u8>>,
    size: usize,
    mem: Mem,
    asked: u32,
    known: u32,
    /// Hardly any value came again.
    vain: bool,
}
/// The fields of which a filter asks for certain values. Whatever it finds has one of them.
fn wanted(m: &M) -> impl Iterator<Item = (&Path, &[V<'static>])> {
    m.conjuncts()
        .iter()
        .filter_map(|m| match m {
            M::Path(p, P::Cmp(Cmp::Eq, v)) => Some((p, std::slice::from_ref(v))),
            M::Path(p, P::In(v, r)) if r.is_empty() => Some((p, &v[..])),
            _ => None,
        })
        .filter(|(p, v)| !p.segs.is_empty() && !v.iter().any(|v| matches!(v.t, MISSING | UNDEF)))
}
/// Gives the hash of every value that such a filter compares: of arrays also the items, and null for a field that is not there.
fn hashes(p: &Path, doc: &[u8], f: &mut dyn FnMut(u64)) {
    p.visit(doc, &mut |x| {
        f(if x.t == MISSING { V::null().el().hash() } else { x.hash() });
        if x.t == ARRAY {
            iter(x.v).for_each(|x| f(x.hash()));
        }
    });
}
impl Answers {
    fn name(&mut self, a: &Asking) -> &str {
        if self.ns.is_empty() {
            self.ns = format!("{}.{}", a.dbname, a.from);
        }
        &self.ns
    }
}
/// A document that has a $lookup look for its value at a path in another collection.
pub struct Asking<'a> {
    pub dbname: &'a str,
    pub from: &'a str,
    pub doc: &'a [u8],
    pub local: &'a Path,
}
impl<'a> Asking<'a> {
    /// The one value to look for, if it is a simple one and nobody wants to know what is read for it: a $lookup around this one, or
    /// explain.
    fn value(&self, run: &Run) -> Option<El<'a>> {
        if run.reads.is_some() || run.planned.explains {
            return None;
        }
        let mut e = El { t: DOC, key: b"", v: self.doc };
        for s in self.local.segs.iter() {
            if e.t != DOC {
                return None;
            }
            e = get(e.v, s).unwrap_or(El::MISSING);
        }
        (!matches!(e.t, MISSING | UNDEF | ARRAY | DOC | REGEX)).then_some(e)
    }
}
impl Join {
    pub fn giving(few: Option<Vec<String>>) -> Join {
        Join { few, ..Join::default() }
    }
    /// A document without the fields that nobody needs any more, made by `f` from the names of the others.
    pub fn cut(&self, f: impl FnOnce(&[String], &mut Vec<u8>)) -> Option<Vec<u8>> {
        let few = self.few.as_ref()?;
        let mut o = Vec::with_capacity(256);
        f(few, &mut o);
        Some(o)
    }
    /// Runs a part of the inner pipeline, and learns what it reads. `run` finds the state of the query in what the part works with.
    pub fn watch<E, T>(&mut self, e: &mut E, run: impl Fn(&mut E) -> &mut Run, part: impl FnOnce(&mut Join, &mut E) -> Res<T>) -> Res<T> {
        let (had, docs, varied) = (self.reads.len(), run(e).count.docs, work::chances());
        // without a result to keep, only a $lookup around this one may want to know
        let outer = self.notes.then(|| run(e).reads.replace(std::mem::take(&mut self.reads)));
        let r = part(self, e);
        let run = run(e);
        if let Some(outer) = outer {
            self.reads = std::mem::replace(&mut run.reads, outer).unwrap_or_default();
            if let Some(o) = &mut run.reads {
                self.reads.get(had..).unwrap_or_default().iter().for_each(|x| note(o, x.clone()));
            }
        }
        self.varies |= work::chances() != varied;
        if self.scans {
            self.looked += run.count.docs - docs;
        }
        r
    }
    /// Is there a result that still holds? Asked only when it is the same for all documents.
    pub fn holds(&mut self, db: &Db, run: &Run) -> Res<bool> {
        self.notes = true;
        if self.kept.is_none() && self.front.is_none() {
            self.reads.clear();
            self.runs = self.runs.saturating_add(1);
            return Ok(false);
        }
        for (ns, was) in &self.reads {
            let now = find_any(db, run, ns)?.map(|c| State::of(&c, run)).transpose()?;
            if !same(was, &now) {
                self.forget()?;
                return Ok(false);
            }
        }
        Ok(true)
    }
    fn forget(&mut self) -> Res<()> {
        (self.kept, self.front) = (None, None);
        self.reads.clear();
        self.runs = self.runs.saturating_add(1);
        self.mem.set(0)
    }
    /// May the result of the next run be kept? Not if there was something that varies in it.
    pub fn may_keep(&self) -> bool {
        !self.varies
    }
    /// There is too much to keep: do not try again.
    pub fn never_keep(&mut self) {
        self.varies = true;
    }
    /// Did it run before?
    pub fn again(&self) -> bool {
        self.runs > 1 && self.may_keep()
    }
    /// Keeps the array of all results, unless there is no room for it.
    pub fn keep(&mut self, all: Vec<u8>) {
        _ = self.keep_or_give(all);
    }
    pub fn keep_or_give(&mut self, all: Vec<u8>) -> Bytes<'_> {
        if self.may_keep() && room(&mut self.mem, all.capacity()) {
            return Bytes::Borrowed(self.kept.insert(all));
        }
        all.into()
    }
    /// What the first stages gave, if that still holds. Asked after `holds`.
    pub fn front(&self) -> Option<Arc<Vec<u8>>> {
        self.front.clone()
    }
    /// From here on the $lookups inside are those behind the first stages, or all.
    pub fn part(&mut self, on: bool) {
        if self.parted != on {
            (self.parted, self.inner) = (on, vec![]);
        }
    }
    /// Keeps what the first stages gave, unless there is no room for it. Then it is not tried again.
    pub fn keep_front(&mut self, all: Vec<u8>) {
        if room(&mut self.mem, all.capacity()) {
            self.front = Some(Arc::new(all));
        } else {
            self.never_keep();
        }
    }
    pub fn fits(n: usize) -> bool {
        n <= most()
    }
    pub fn kept(&self) -> &[u8] {
        self.kept.as_deref().unwrap_or(EMPTY)
    }
    pub fn take(&mut self) -> Option<Vec<u8>> {
        self.kept.take()
    }
    pub fn give_back(&mut self, all: Option<Vec<u8>>) {
        self.kept = all;
    }
    /// The array of what is found for this document by _id, without a plan. None: that has to be done in the usual way.
    /// `here` says if all of a collection is on this shard.
    pub fn direct(&mut self, a: &Asking, db: &Db, run: &mut Run, here: impl FnOnce(&str) -> bool) -> Res<Option<Vec<u8>>> {
        let Some(id) = a.value(run).filter(|e| e.t != NULL && run.view.is_none() && crate::types::collation::current().is_none()) else { return Ok(None) };
        let ns = self.answers.name(a);
        if !here(ns) {
            return Ok(None);
        }
        let Some(c) = find_any(db, run, ns)?.filter(|c| !c.is_view() && !c.series) else { return Ok(None) };
        let d = c.look()?;
        // (its document may still have to come from the disk, which is not waited for with a lock held)
        if d.rule.is_some() || d.loose || c.is_dropped() || d.lacks_id(&db.log, &id, &mut run.limits.cold) {
            return Ok(None);
        }
        let mut o = EMPTY[..4].to_vec();
        if let Some(x) = d.find_id(&db.log, &id).and_then(|r| d.doc(&db.log, r)) {
            o.reserve(x.len() + 8);
            o.raw(DOC, b"0", x);
            (run.count.docs, run.count.keys) = (run.count.docs + 1, run.count.keys + 1);
        }
        o.end(0);
        drop(d);
        work::spend(16)?;
        Ok(Some(o))
    }
    /// The name for what is to be found for this document, when that is worth it to look up and to keep.
    pub fn question(&mut self, asking: &Asking, db: &Db, run: &Run) -> Res<Option<Vec<u8>>> {
        /// After so many values it shows whether they come again.
        const TRIES: u32 = 1 << 14;
        let a = &mut self.answers;
        let Some(e) = asking.value(run).filter(|e| !a.vain && e.v.len() <= 256) else { return Ok(None) };
        a.asked += 1;
        if a.asked > TRIES && a.known < a.asked / 4 {
            *a = Answers { vain: true, ..Answers::default() };
            return Ok(None);
        }
        let now = find_any(db, run, a.name(asking))?.map(|c| State::of(&c, run)).transpose()?.filter(|s| s.view.is_none());
        if now.is_none() || !same(&a.of, &now) {
            (a.of, a.size) = (now, 0);
            a.list.clear();
        }
        Ok(a.of.is_some().then(|| [&[e.t], e.v].concat()))
    }
    pub fn answer(&mut self, to: &[u8]) -> Option<&[u8]> {
        let a = self.answers.list.get(to)?;
        self.answers.known += 1;
        Some(a)
    }
    /// Keeps what was found for a question, unless the collection has changed since that was asked or there is no room.
    pub fn learn(&mut self, to: Vec<u8>, all: &[u8], db: &Db, run: &Run) -> Res<()> {
        let a = &mut self.answers;
        let size = a.size + to.len() + all.len() + 96;
        if size > most() / 4 || !same(&a.of, &find_any(db, run, &a.ns)?.map(|c| State::of(&c, run)).transpose()?) || !room(&mut a.mem, size) {
            return Ok(());
        }
        a.size = size;
        a.list.insert(to, all.to_vec());
        Ok(())
    }
    /// Has the tables of the $lookups inside wait for the next document. Their results don't: variables may be others then.
    pub fn rest(&mut self, inner: Vec<Box<Join>>) {
        self.inner = inner;
        for j in &mut self.inner {
            (j.kept, j.front, j.reads, j.mem) = (None, None, vec![], Mem::default());
        }
    }
    pub fn wake(&mut self) -> std::vec::IntoIter<Box<Join>> {
        std::mem::take(&mut self.inner).into_iter()
    }

    /// The records among which a query finds all it is to find, if a table knows them. They are in the order of its plan.
    pub fn pick(&mut self, db: &Db, c: &Arc<Coll>, q: &Query, plan: &Plan, run: &mut Run) -> Res<Option<Vec<u32>>> {
        // an index that gives all documents in the order asked for reads as much, and few are sorted at once
        self.scans = plan.reads_all(q);
        if !self.scans {
            return Ok(None);
        }
        let back = matches!(plan.access, Access::Scan { back: true });
        if self.full || q.asks != 0 || q.filter.has_text() || q.filter.near().is_some() || wanted(&q.filter).next().is_none() {
            return Ok(None);
        }
        let now = State::of(c, run)?;
        if self.table.as_ref().is_some_and(|t| !t.of.is(&now)) {
            self.table = None;
            if self.used >= 4 {
                self.wait = Some(0)
            } else {
                self.later()
            }
            (self.looked, self.used) = (0, 0);
        }
        if self.table.is_none() && !self.ready(db, c, q, now, run)? {
            return Ok(None);
        }
        let Some(t) = &self.table else { return Ok(None) };
        let Some((_, vals)) = wanted(&q.filter).find(|w| w.0.s == t.path.s) else { return Ok(None) };
        let mut found: Vec<u32> = vec![];
        for v in vals {
            let h = v.el().hash() >> 32;
            let from = t.at.partition_point(|x| x >> 32 < h);
            found.extend(t.at[from..].iter().take_while(|x| *x >> 32 == h).map(|x| *x as u32));
            work::spend(8)?;
        }
        if vals.len() > 1 {
            found.sort_unstable();
            found.dedup();
        }
        // most of the collection is read faster one after the other
        if found.len() > t.rids.len() / 2 {
            return Ok(None);
        }
        work::spend(found.len())?;
        found.iter_mut().for_each(|n| *n = t.rids[*n as usize]);
        if back {
            found.reverse();
        }
        self.scans = false;
        self.used = self.used.saturating_add(1);
        run.count.scans = run.count.scans.saturating_sub(1);
        Ok(Some(found))
    }
    /// Tables have been of little use: wait longer before the next.
    fn later(&mut self) {
        self.wait = Some((self.wait.unwrap_or(2) * 2).clamp(4, 64));
    }
    /// Makes the table once the queries have read so much that it would have paid off. False: not yet, or there is no room.
    fn ready(&mut self, db: &Db, c: &Arc<Coll>, q: &Query, now: State, run: &mut Run) -> Res<bool> {
        for (p, v) in wanted(&q.filter) {
            let h = v.iter().fold(0u64, |h, v| h.rotate_left(5) ^ v.el().hash());
            match self.first.iter().find(|f| f.0 == p.s) {
                None => self.first.push((p.s.clone(), h)),
                Some(f) if f.1 != h && self.path.is_none() => self.path = Some(p.s.clone()),
                _ => {}
            }
        }
        self.n = self.n.saturating_add(1);
        let count = c.look()?.ids.count;
        if self.n < 4 || self.looked < self.wait.unwrap_or(2) * count as u64 {
            return Ok(false);
        }
        let Some(path) = wanted(&q.filter).find(|w| self.path.as_ref().map_or(self.n > 8, |p| *p == w.0.s)).map(|w| w.0.clone()) else { return Ok(false) };
        if !Join::fits(count * 12) {
            self.full = true;
            return Ok(false);
        }
        let (mut at, mut rids, mut mem, mut ok) = (Vec::with_capacity(count), Vec::with_capacity(count), Mem::default(), true);
        Cursor::over_all(c.clone()).each(db, run, &mut |rid, doc| {
            let n = rids.len() as u64;
            hashes(&path, doc, &mut |h| at.push(h & !0xffff_ffff | n));
            rids.push(rid);
            // a walk that was cut short gives the reason here
            work::spend(1)?;
            // long arrays show early that there will be too much
            ok = room(&mut mem, at.capacity() * 8 + rids.capacity() * 4) && (rids.len() != 256 || Join::fits(at.len() / 256 * 8 * count));
            Ok(ok)
        })?;
        run.count.scans += 1;
        if !ok {
            self.full = true;
            return Ok(false);
        }
        at.sort_unstable();
        at.dedup();
        work::look()?;
        self.looked = 0;
        // others may have written meanwhile
        if !State::of(c, run)?.is(&now) {
            self.later();
            return Ok(false);
        }
        self.table = Some(Table { path, of: now, at, rids, _mem: mem });
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::collation;
    use crate::types::dec::Dec;
    use crate::language::query::among;

    /// A table must have every document that the filter finds, under each of the hashes it looks for.
    #[test]
    fn a_table_has_all_that_a_filter_finds() {
        let dec = |s| V::dec(Dec::parse(s).unwrap());
        let mut all = vec![V::null(), V::bool(true), V::bool(false), V::new(MINKEY, &[]), V::new(MAXKEY, &[]), V::new(UNDEF, &[]), V::new(OID, &[1; 12]), V::new(TS, &[1; 8]), V::date(1)];
        all.extend([0, 1, 2, 1 << 53, (1 << 53) + 1, i64::MAX, i64::MIN].map(V::i64));
        all.extend([V::i32(0), V::i32(1), V::i32(2)]);
        all.extend([0.0, -0.0, 1.0, 0.1, 2.5, f64::NAN, -f64::NAN, f64::INFINITY, 9007199254740992.0, 9223372036854775807.0, -9223372036854775808.0].map(V::f64));
        all.extend(["0", "-0", "1", "1.00", "0.1", "2.5", "NaN", "Infinity", "9007199254740992", "9007199254740993", "9223372036854775807", "9223372036854775808"].map(dec));
        all.extend(["", "a", "A", "\u{e1}", "a\u{301}", "b"].map(V::str));
        all.push(V::new(SYMBOL, &V::str("a").b));
        all.push(V::new(REGEX, b"^a\0i\0"));
        let of = |t: u8, v: &[&V]| {
            let mut o = vec![];
            let d = o.begin();
            v.iter().enumerate().for_each(|(i, x)| o.raw(x.t, &idx(i), &x.b));
            o.end(d);
            V::own(t, o)
        };
        let one = all.clone();
        for v in &one {
            all.extend([of(DOC, &[v]), of(ARRAY, &[v]), of(ARRAY, &[&V::i32(7), v]), of(ARRAY, &[&of(DOC, &[v])]), of(ARRAY, &[&of(ARRAY, &[v])])]);
        }
        all.extend([V::new(DOC, EMPTY), V::new(ARRAY, EMPTY)]);
        let mut hits = 0;
        let mut simple = vec![];
        let d = simple.begin();
        simple.str("locale", "en");
        simple.i32("strength", 1);
        simple.end(d);
        for rule in [None, collation::read(&simple).unwrap()] {
            collation::under(rule, || {
                for path in ["a", "a.0", "a.0.0", "b"].map(Path::new) {
                    for have in &all {
                        let mut doc = vec![];
                        let d = doc.begin();
                        doc.raw(have.t, b"a", &have.b);
                        doc.end(d);
                        let mut known = vec![];
                        hashes(&path, &doc, &mut |h| known.push(h));
                        for want in all.iter().filter(|v| v.t != UNDEF) {
                            for p in [P::Cmp(Cmp::Eq, want.clone()), among(vec![want.clone(), V::str("nowhere")], vec![])] {
                                if M::Path(path.clone(), p).matches(&doc) {
                                    hits += 1;
                                    assert!(known.contains(&want.el().hash()), "{want:?} in {have:?} at {}", path.s);
                                }
                            }
                        }
                    }
                }
            });
        }
        assert!(hits > 5000);
    }
}

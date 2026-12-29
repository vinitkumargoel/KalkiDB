//! The walk through a collection or its indexes that a cursor reads by, and the documents that keys alone can make up.
use super::*;

/// Where a plan has got to.
#[derive(Default)]
pub(super) struct At {
    pub(super) n: usize,     // range, id or branch
    pub(super) key: Vec<u8>, // last key read in it
    pub(super) rid: u32,     // record of a scan: the next one in a snapshot, else the last one
    pub(super) begun: bool,
    pub(super) span: Option<plan::Range>, // the keys being read, where an index is read in hops
    pub(super) again: bool,  // the key is one before the next one, which is still to be read
    pub(super) born: u64,    // the index read so far: another of the same name has other keys
}
impl At {
    /// The key is that of this record, which was not given yet: makes it the one before.
    fn before(&mut self, rid: u32, back: bool) {
        let n = self.key.len() - 4;
        self.key[n..].copy_from_slice(&if back { rid + 1 } else { rid - 1 }.to_be_bytes());
        (self.begun, self.again) = (true, true);
    }
}
/// Where to go on in a range of an index: at its beginning, or once it has `begun` behind the last key. `again`: as in At.
fn place(d: &Data, ix: &Index, (lo, hi): (&[u8], &[u8]), back: bool, begun: bool, key: &mut Vec<u8>, again: &mut bool) -> Pos {
    let t = &ix.tree;
    if !std::mem::take(again) && begun && !d.loose && d.by_id.as_deref().is_some_and(|i| std::ptr::eq(i, ix)) {
        // The document may have been deleted and stored again since the last batch, under another record id.
        // Nobody wants to see it twice.
        let n = key.len() - 4;
        key[n..].fill(if back { 0 } else { 255 });
    }
    match (begun, back) {
        (false, false) => t.seek(lo),
        (false, true) => t.seek_back(hi),
        (true, false) => {
            key.push(0); // just past the last key
            t.seek(key)
        }
        (true, true) => t.seek_back(key),
    }
}
/// Reading a snapshot: records given so far, and at the end those whose newest version is not the one to see.
#[derive(Default)]
struct Past {
    given: Vec<u64>,
    rest: Option<std::vec::IntoIter<u32>>,
    /// Those of them that a walk through indexes has come by.
    met: HashSet<u32>,
    /// Seen::span() when a scan began, as record ids: it looks at every changed record, and places move in a capped collection.
    span: (u32, u32),
}
impl Past {
    fn give(&mut self, rid: u32) {
        let i = rid as usize / 64;
        if i >= self.given.len() {
            self.given.resize(i + 1, 0);
        }
        self.given[i] |= 1 << (rid % 64);
    }
    fn gave(&self, rid: u32) -> bool {
        self.given.get(rid as usize / 64).is_some_and(|w| w >> (rid % 64) & 1 != 0)
    }
}
pub struct Scan {
    /// What reading a snapshot needs. Few cursors do.
    past: Option<Box<Past>>,
    pub(super) access: Vec<Access>,
    pub(super) branch: usize,
    pub(super) at: At,
    /// Documents already given, when a plan can meet one twice.
    pub(super) seen: Option<HashSet<u32>>,
    pub(super) done: bool,
    /// At the end, wait there for more; dry says that it does.
    pub(super) tail: bool,
    pub(super) dry: bool,
    nulls: bool,
    pub(super) keys: bool,
    /// The fields that whoever gets the documents reads, when no others need to be in them.
    fields: Option<Vec<String>>,
    /// Is it a scan in place of the index on _id?
    by_id: bool,
    /// Will the documents be put in another order?
    pub(super) sorts: bool,
    /// Where a scan of the whole collection ends, if not with the collection.
    pub(super) end: usize,
    /// The index was asked for by name, maybe with min and max: documents that it leaves out are not to be found.
    named: bool,
    bounded: bool,
    /// What a $text has found.
    pub(super) hits: Option<Box<Hits>>,
    asked: Asked,
    pub(super) leap: Option<Leap>,
    pass: Pass,
    /// So many documents with the best text scores are all that is wanted. 0: there is no telling.
    best: usize,
    /// Entries to look at under one lock.
    pub(super) most: i64,
    /// How many documents to ask for when one is not in memory. More each time, as it is not known how many will be wanted.
    pub(super) ahead: usize,
    /// How often that has been done for the next one.
    pub(super) tries: u8,
    /// What a scan that has columns needs.
    pub(super) cols: Option<Box<ByColumns>>,
}
/// A scan that asks columns which documents can't match.
#[derive(Default)]
pub(super) struct ByColumns {
    /// The fields whose columns tell. None: they are of no more use.
    pub(super) picks: Option<Vec<String>>,
    pub(super) picked: Picked,
    /// Where the scan was before these.
    before: At,
}
impl ByColumns {
    fn helps(&self) -> bool {
        self.picks.is_some() || self.picked.at < self.picked.list.len()
    }
}
/// So often a document is asked for before it is read from the disk with the collection locked, should it leave memory again at once.
pub const TRIES: u8 = 3;
/// The most documents to ask for at once.
pub const MANY: usize = 64;
pub(super) const CHUNK: i64 = 512;
/// For whoever wants only the first document of each group in an index, or the first and the last: those between are passed
/// over. Meeting some of them all the same does no harm.
pub(super) struct Leap {
    /// How many of the index's fields tell the groups apart.
    pub(super) fields: usize,
    pub(super) last: bool,
    /// Groups that were long enough for it, and those that weren't.
    pub(super) won: u32,
    pub(super) lost: u32,
}
impl Leap {
    /// So many keys of a group are gone through one by one, which is faster than looking for its end.
    const FEW: usize = 8;
    /// The part of a key that all of its group have. None: it can't be told.
    fn group(&self, i: &Index, key: &[u8]) -> Option<usize> {
        let mut at = 0;
        for (_, desc) in &i.def.key[..self.fields] {
            at += encoded_len(&key[at..], *desc)?;
        }
        Some(at)
    }
    /// With few long groups it only costs time.
    fn pays(&self) -> bool {
        self.lost < 64 + self.won
    }
}

/// For keys that can't match by what a plan's `seek` says: whether they are looked for, to be passed over. As most often there are none,
/// that begins only after some documents in a row that did not match.
struct Pass {
    on: bool,
    missed: u32,
    /// So many it takes: more each time that it was in vain.
    after: u32,
}
impl Default for Pass {
    fn default() -> Pass {
        Pass { on: false, missed: 0, after: Pass::FEW }
    }
}
impl Pass {
    const FEW: u32 = 16;
    /// Notes whether a document matched.
    #[inline]
    fn met(&mut self, hit: bool) {
        self.missed = if hit { 0 } else { self.missed + 1 };
        self.on |= self.missed >= self.after;
    }
    /// Most keys can match, though the documents may not.
    fn stop(&mut self) {
        *self = Pass { on: false, missed: 0, after: (self.after * 2).min(1024) };
    }
}
/// Records that the columns say may match, up to where the scan has got.
#[derive(Default)]
pub(super) struct Picked {
    /// Each with the number of documents up to it.
    pub(super) list: Vec<(u32, u32)>,
    /// How many of them were looked at, and how many documents have been passed until then.
    at: usize,
    passed: u32,
    /// All documents in this part.
    docs: u32,
    /// How often the next part is twice as long: whoever wants few documents should not have to wait for a long one.
    more: u8,
    /// What is known of the filter.
    pub(super) told: cols::Told,
}
impl Picked {
    pub(super) fn pass(&mut self, docs: u32, run: &mut Run) {
        run.docs += (docs - self.passed) as u64;
        self.passed = docs;
    }
}
impl Scan {
    /// Forgets which records the columns have named, before the client is waited for: that may take long, and there may be many such cursors.
    pub(super) fn settle(&mut self) {
        let Some(c) = &mut self.cols else { return };
        if c.picked.at < c.picked.list.len() {
            self.at = match c.picked.at.checked_sub(1) {
                Some(n) => At { begun: true, rid: c.picked.list[n].0, ..At::default() },
                None => std::mem::take(&mut c.before),
            };
        }
        // what is known of the filter stays
        let told = std::mem::take(&mut c.picked.told);
        c.picked = Picked { told, ..Picked::default() };
    }
    pub(super) fn new(a: Access, q: &Query) -> Scan {
        let seen = match &a {
            Access::Or(_) | Access::Index { dedup: true, .. } => Some(HashSet::new()),
            _ => None,
        };
        let access = if let Access::Or(v) = a { v } else { vec![a] };
        let fields = q.fields.as_ref().filter(|_| q.nulls && !q.keys && q.asks == 0).map(|f| f.iter().chain(q.sort.iter().map(|s| &s.0.s)).cloned().collect());
        Scan { past: None, access, fields, branch: 0, at: At::default(), seen, done: false, tail: false, dry: false, nulls: q.nulls, keys: q.keys, by_id: q.hint.is_none() && q.sorts_by_id(), sorts: !q.sort.is_empty(), end: usize::MAX, named: q.hint.is_some(), bounded: q.bounds.is_some(), hits: None, asked: Asked::default(), most: CHUNK, ahead: if q.limit > 0 { q.limit.saturating_add(q.skip).min(4) as usize } else { 4 }, tries: 0, cols: None, leap: None, pass: Pass::default(), best: if q.limit > 0 && q.sort.first().is_some_and(|s| s.0.s == "\0textScore") { q.limit.saturating_add(q.skip) as usize } else { 0 } }
    }
    /// Is the first of these records not in memory? Then the next ones are asked for with it, and the scan has to let go of its lock.
    pub(super) fn lacks(ahead: &mut usize, tries: &mut u8, d: &Data, log: &Log, rids: impl Iterator<Item = u32>, run: &mut Run) -> bool {
        if *tries >= TRIES || !d.lacks(log, rids.take(*ahead), &mut run.cold) {
            *tries = 0;
            return false;
        }
        *ahead = (*ahead * 2).min(MANY);
        *tries += 1;
        true
    }
    /// The filter for documents found before: a $text need not be evaluated again as long as nothing has changed.
    pub(super) fn again<'a>(&'a self, d: &Data, run: &Run, m: &'a M) -> &'a M {
        match (&self.access[..], &self.hits) {
            ([Access::Text(s)], Some(h)) if run.view.is_none() && h.current(d) => &s.rest,
            _ => m,
        }
    }
    /// Goes past documents that are to be skipped by the keys of an index alone, where each key there is that of a match. Gives how
    /// many keys it has passed and as how many looks at a document that counts. None: the next one has to be looked at.
    pub(super) fn pass_over(&mut self, d: &Data, m: &M, skip: &mut i64) -> Option<(u64, u64)> {
        const STEP: i64 = 1 << 18; // about 0.1 ms, as writers wait meanwhile
        let ([Access::Index { name, ranges, skip: 0, back, .. }], at) = (&self.access[..], &mut self.at) else { return None };
        if self.leap.is_some() || self.branch > 0 || at.again {
            return None;
        }
        let ix = d.index(name).filter(|i| i.done() && (at.born == 0 || at.born == i.born) && matches!(i.def.kind, Kind::Plain))?;
        let (lo, hi) = if *back { ranges.get(ranges.len().checked_sub(at.n + 1)?) } else { ranges.get(at.n) }?;
        let known = matches!(m, M::True) || if self.seen.is_some() { ix.leads(m, lo, hi) } else { ix.tells(m, lo, hi) };
        if !known {
            return None;
        }
        let t = &ix.tree;
        at.born = ix.born;
        let (mut n, mut last, mut cost) = (0, Pos::END, 0);
        if lo < hi {
            let mut p = place(d, ix, (lo, hi), *back, at.begun, &mut at.key, &mut at.again);
            let end = if *back { t.seek_back(lo) } else { t.seek(hi) };
            if let Some(seen) = &mut self.seen {
                // a document that was met before doesn't count again
                while p != end && p != Pos::END && *skip > 0 && n < STEP as usize / 32 {
                    *skip -= seen.insert(t.rid_at(p)) as i64;
                    (n, last) = (n + 1, p);
                    p = if *back { t.prev(p) } else { t.next(p) };
                }
                cost = n / 8;
            } else {
                (n, last) = t.pass(p, end, *back, STEP.min(*skip) as usize);
                *skip -= n as i64;
                cost = n / 64;
            }
        }
        at.begun = n > 0 && t.read(last, &mut at.key);
        // else that was the end of the range
        at.n += !at.begun as usize;
        Some((n as u64, cost as u64))
    }
    /// Looks at up to CHUNK entries under one lock, passing each match on until f says stop.
    pub(super) fn step(&mut self, c: &Coll, d: &Data, log: &Log, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let Some(v) = run.view.clone() else { return self.walk(d, log, m, None, run, f) };
        let over = v.txn.as_ref().and_then(|t| t.over(c.id));
        let seen = Seen { d, log, ts: v.snap.ts, over: over.as_deref() };
        if let [Access::Ids(_) | Access::Scan { .. } | Access::Records(_)] = &self.access[..] {
            return self.walk_seen(&seen, m, run, f);
        }
        let at = self.past.get_or_insert_default();
        if at.rest.is_none() {
            let by_index = self.access.iter().all(|a| matches!(a, Access::Index { .. }));
            let mut past = std::mem::take(&mut **at);
            let mut met = std::mem::take(&mut past.met);
            let aside = (by_index && seen.any()).then_some((&seen, &mut met));
            let r = self.walk(d, log, m, aside, run, &mut |rid, doc, run| {
                // looked at below, as it was
                if seen.differs(rid) {
                    return Ok(true);
                }
                past.give(rid);
                f(rid, doc, run)
            });
            let at = self.past.insert(Box::new(Past { met, ..past }));
            if !r? {
                return Ok(false);
            }
            if !std::mem::take(&mut self.done) {
                return Ok(true);
            }
            // where the walk goes by the keys of each version, it has missed only those whose keys are others now
            let known = |a: &Access| if let Access::Index { name, .. } = a { d.index(name).filter(|i| i.from <= seen.ts) } else { None };
            let met = std::mem::take(&mut at.met);
            at.rest = Some(if let Some(by) = self.access.iter().map(known).collect::<Option<Vec<_>>>() {
                let v = seen.others_than(met);
                debug_assert!(by.iter().all(|i| seen.missed(i, &v).is_none()), "a snapshot would lack a document, which has other keys by now");
                v
            } else {
                seen.others()
            }.into_iter());
        }
        for _ in 0..CHUNK {
            let past = self.past.as_mut().unwrap();
            let Some(rid) = past.rest.as_mut().unwrap().next() else {
                self.done = true;
                return Ok(true);
            };
            if past.gave(rid) {
                continue;
            }
            if let Some(doc) = seen.doc(rid) {
                run.docs += 1;
                if m.check(doc)? && (!self.named || self.leads(d, rid, doc)) {
                    run.score = self.access.iter().find_map(|a| if let Access::Text(s) = a { s.find.score(doc) } else { None });
                    if let Some(h) = &mut self.hits {
                        h.note(rid, run.score);
                    }
                    let doc = like_key(d, &self.access, self.nulls, doc);
                    if !f(rid, &doc, run)? {
                        return Ok(false);
                    }
                }
                work::check()?;
            }
        }
        Ok(true)
    }
    /// Would the index lead to this version of a document? Not if a sparse or partial one leaves it out, or its keys are not between
    /// min and max.
    fn leads(&self, d: &Data, rid: u32, doc: &[u8]) -> bool {
        self.access.iter().any(|a| {
            let Access::Index { name, ranges, .. } = a else { return true };
            let Some(i) = d.index(name) else { return true };
            let Ok(mut k) = i.keys(doc) else { return true };
            // what the filter says of the keys has been checked, and an array may meet it with several of them
            !k.v.is_empty() && !self.bounded || k.v.iter_mut().any(|k| {
                k.extend_from_slice(&rid.to_be_bytes());
                ranges.iter().any(|(lo, hi)| lo <= k && *k < *hi)
            })
        })
    }
    /// step() for documents by _id and whole collections, where each record's version can be picked on the way.
    fn walk_seen(&mut self, seen: &Seen, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let at = &mut self.at;
        let ids = &seen.d.ids;
        if !at.begun && matches!(self.access[0], Access::Scan { .. }) {
            let (start, end) = seen.span();
            // what this view sees was all there or remembered by now, so later steps need not look again
            self.past.get_or_insert_default().span = (ids.at(start), ids.at(end));
        }
        let span = self.past.as_ref().map_or((0, 0), |p| p.span);
        let (start, end) = (ids.from_start(span.0), ids.from_start(span.1));
        // the transaction's own new documents come after all others
        const NEW: u32 = crate::storage::mvcc::FIRST_NEW;
        let own = |from: u32, to: u32| seen.over.into_iter().flat_map(move |o| o.docs.range(from.max(NEW)..to.max(NEW))).map(|(r, _)| *r);
        for _ in 0..CHUNK {
            let rid = match &self.access[0] {
                Access::Ids(v) => {
                    let Some(id) = v.get(at.n) else {
                        self.done = true;
                        return Ok(true);
                    };
                    if self.tries < TRIES && seen.d.lacks_id(seen.log, &id.el(), &mut run.cold) {
                        self.tries += 1;
                        return Ok(true);
                    }
                    self.tries = 0;
                    at.n += 1;
                    run.keys += 1;
                    seen.find(&id.el())
                }
                Access::Records(v) => {
                    let Some(rid) = v.get(at.n) else {
                        self.done = true;
                        return Ok(true);
                    };
                    if Scan::lacks(&mut self.ahead, &mut self.tries, seen.d, seen.log, v[at.n..].iter().copied(), run) {
                        return Ok(true);
                    }
                    at.n += 1;
                    Some(*rid)
                }
                Access::Scan { back } => {
                    if !at.begun {
                        (at.begun, at.rid) = (true, if *back { u32::MAX } else { span.0 });
                    }
                    // rid is where to go on: the next one, or going back one past it
                    let place = ids.from_start(at.rid);
                    let next = if *back {
                        own(NEW, at.rid).next_back().or_else(|| (place.min(end) > start).then(|| ids.at(place.min(end) - 1)))
                    } else if place < end {
                        Some(ids.at(place.max(start)))
                    } else {
                        own(at.rid, u32::MAX).next()
                    };
                    let Some(rid) = next else {
                        self.done = true;
                        return Ok(true);
                    };
                    if ids.off(rid).is_some_and(|off| self.asked.lacks(seen.log, off, &mut run.cold)) {
                        return Ok(true);
                    }
                    at.rid = if *back {
                        rid
                    } else if rid >= NEW || ids.from_start(rid) + 1 == end {
                        // after the last of the others come its own
                        (rid + 1).max(NEW)
                    } else {
                        ids.at(ids.from_start(rid) + 1)
                    };
                    Some(rid)
                }
                _ => unreachable!(),
            };
            let Some((rid, doc)) = rid.and_then(|r| Some((r, seen.doc(r)?))) else { continue };
            run.docs += 1;
            if m.check(doc)? && !f(rid, doc, run)? {
                return Ok(false);
            }
            work::check()?;
        }
        Ok(true)
    }
    /// Records that `aside` sees in another version are not looked at when an index leads to them, only noted there.
    pub(super) fn walk(&mut self, d: &Data, log: &Log, m: &M, mut aside: Option<(&Seen, &mut HashSet<u32>)>, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let exact = m.has_expr(); // expressions can fail, and then the query does
        // costly filters and stages look at fewer documents per lock
        let mut left = self.most;
        let (nulls, keys, by_id) = (self.nulls, self.keys, self.by_id);
        let per = 1 + m.weight() as i64 / 64;
        let (from, mut paid) = (work::done(), 0);
        let mut buf = Vec::new();
        let mut fake = Vec::new();
        while left > 0 {
            let Some(a) = self.access.get(self.branch) else {
                self.done = true;
                return Ok(true);
            };
            if let Access::Text(s) = a {
                let hits = self.hits.get_or_insert_default();
                let (seen, sorts) = (&mut self.seen, self.sorts || self.access.len() > 1);
                let best = if self.access.len() == 1 && run.view.is_none() { self.best } else { 0 };
                let go = hits.step(s, d, log, sorts, best, run, &mut |rid, doc, run| if seen.as_mut().is_some_and(|s| !s.insert(rid)) { Ok(true) } else { f(rid, if keys { EMPTY } else { doc }, run) })?;
                run.score = None;
                self.branch += hits.done as usize;
                return Ok(go);
            }
            let at = &mut self.at;
            let tested = std::cell::Cell::new(false); // by its key
            let given = std::cell::Cell::new(false);
            let mut give = |rid: u32, doc: &[u8], run: &mut Run, seen: &mut Option<HashSet<u32>>, by: Option<(&Index, &[u8])>| -> Res<bool> {
                let hit = tested.get() || if exact { m.check(doc)? } else { m.matches(doc) };
                work::check()?;
                if !hit || seen.as_mut().is_some_and(|s| !s.insert(rid)) {
                    return Ok(true);
                }
                given.set(true);
                if keys {
                    return f(rid, &by.map_or_else(|| if by_id { only_id(doc) } else { EMPTY.to_vec() }, |(i, k)| i.def.values_of(doc, k).unwrap_or(EMPTY.to_vec())), run);
                }
                f(rid, doc, run)
            };
            let units = (work::done() - from) / 4000;
            left -= units - paid;
            paid = units;
            match a {
                Access::Ids(v) => {
                    let Some(id) = v.get(at.n) else {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    };
                    let e = id.el();
                    if self.tries < TRIES && d.lacks_id(log, &e, &mut run.cold) {
                        for id in v[at.n + 1..].iter().take(self.ahead) {
                            d.lacks_id(log, &id.el(), &mut run.cold);
                        }
                        (self.ahead, self.tries) = ((self.ahead * 2).min(MANY), self.tries + 1);
                        return Ok(true);
                    }
                    self.tries = 0;
                    at.n += 1;
                    left -= per;
                    run.keys += 1;
                    if let Some(rid) = d.find_id(log, &e) {
                        run.docs += 1;
                        let doc = d.doc(log, rid).unwrap();
                        if keys {
                            if m.matches(doc) && !f(rid, &only_id(doc), run)? {
                                return Ok(false);
                            }
                        } else if !give(rid, doc, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Records(v) => {
                    let Some(rid) = v.get(at.n) else {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    };
                    if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, v[at.n..].iter().copied(), run) {
                        return Ok(true);
                    }
                    at.n += 1;
                    left -= per;
                    if let Some(o) = v.get(at.n + 8).and_then(|r| d.ids.off(*r)) {
                        log.soon(o);
                    }
                    if let Some(doc) = d.doc(log, *rid) {
                        run.docs += 1;
                        if !give(*rid, doc, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Scan { back } if !d.ids.up && !self.tail && self.cols.as_ref().is_some_and(|c| c.helps()) => {
                    // at.rid is the last record of the part that was looked at in the columns
                    let by = &mut **self.cols.as_mut().unwrap();
                    let p = &mut by.picked;
                    if let Some(&(rid, docs)) = p.list.get(p.at) {
                        if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, p.list[p.at..].iter().map(|x| x.0), run) {
                            return Ok(true);
                        }
                        p.at += 1;
                        left -= per;
                        if let Some(o) = p.list.get(p.at + 8).and_then(|r| d.ids.off(r.0)) {
                            log.soon(o);
                        }
                        p.pass(docs, run);
                        if let Some(doc) = d.doc(log, rid) && !give(rid, doc, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                        continue;
                    }
                    // those after the last that may match
                    p.pass(p.docs, run);
                    let (ids, end) = (&d.ids, d.ids.len().min(self.end));
                    let rest = match (at.begun, *back) {
                        (false, true) => 0..end,
                        (true, true) => 0..ids.place(at.rid).min(end),
                        (false, false) => 0..end,
                        (true, false) => (ids.place(at.rid) + 1).min(end)..end,
                    };
                    if rest.is_empty() {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    }
                    let most = (cols::REGION / 64 << p.more).min(cols::REGION);
                    p.more = (p.more + 1).min(6);
                    let part = if *back { rest.end.saturating_sub(most).max(rest.start)..rest.end } else { rest.start..rest.end.min(rest.start + most) };
                    let names: Vec<&str> = by.picks.iter().flatten().map(|p| &p[..]).collect();
                    let view = d.cols.view(d, log, &names);
                    let Some(pick) = view.as_ref().map(|s| Pick::new(s, d, log, m, &mut p.told)).transpose()?.flatten().filter(|p| p.rows() >= part.end) else {
                        if view.is_some() && p.told.more {
                            return Ok(true);
                        }
                        by.picks = None;
                        continue;
                    };
                    p.list.clear();
                    (p.at, p.passed, p.docs) = (0, 0, 0);
                    p.docs = pick.maybe(part.start, part.end, &mut p.list)?;
                    if *back {
                        p.list.reverse();
                        p.list.iter_mut().for_each(|x| x.1 = p.docs - x.1 + 1);
                    }
                    by.before = std::mem::take(at);
                    (at.begun, at.rid) = (true, ids.at(if *back { part.start } else { part.end - 1 } as i64));
                    left -= CHUNK / 4;
                }
                Access::Scan { back } if !d.ids.up && !self.tail => {
                    // at.rid is the record looked at last
                    const AHEAD: usize = 8;
                    let (ids, end) = (&d.ids, d.ids.len().min(self.end) as i64);
                    let step = if *back { -1 } else { 1 };
                    let mut place = if at.begun { ids.place(at.rid) as i64 + step } else if *back { end - 1 } else { 0 };
                    let just = m.just();
                    let mut offs = [0; 64 + AHEAD];
                    loop {
                        let rest = if *back { place + 1 } else { end - place }.max(0) as usize;
                        if rest == 0 {
                            self.branch += 1;
                            *at = At::default();
                            break;
                        }
                        let known = rest.min(offs.len());
                        let mut rid = ids.at(place);
                        ids.offs(place as usize, *back, &mut offs[..known]);
                        for i in 0..rest.min(64) {
                            if left <= 0 {
                                return Ok(true);
                            }
                            let off = offs[i];
                            if i + AHEAD < known && offs[i + AHEAD] != 0 {
                                log.near(offs[i + AHEAD], 4);
                            }
                            if off != 0 && self.asked.lacks(log, off, &mut run.cold) {
                                return Ok(true);
                            }
                            (at.begun, at.rid) = (true, rid);
                            rid = rid.wrapping_add_signed(step as i32);
                            if off == 0 {
                                left -= (i % 16 == 0) as i64;
                                continue;
                            }
                            left -= per;
                            run.docs += 1;
                            let doc = d.at(log, at.rid, off);
                            if just.is_some_and(|j| j.test(doc) == Some(false)) {
                                continue;
                            }
                            if !give(at.rid, doc, run, &mut self.seen, None)? {
                                return Ok(false);
                            }
                            let units = (work::done() - from) / 4000;
                            left -= units - paid;
                            paid = units;
                        }
                        place += step * rest.min(64) as i64;
                    }
                }
                Access::Scan { back } => {
                    // at.rid is the record looked at last
                    let ids = &d.ids;
                    if at.begun && ids.up && ids.off(at.rid).is_none() {
                        return err(CAPPED_POSITION_LOST, format!("CollectionScan died due to position in capped collection being deleted. Last seen record id: RecordId({})", at.rid as i64 + 1));
                    }
                    let (mut place, end) = (if at.begun { ids.place(at.rid) as i64 } else if *back { ids.len() as i64 } else { -1 }, ids.len() as i64);
                    loop {
                        place += if *back { -1 } else { 1 };
                        if place < 0 || place >= end {
                            if self.tail {
                                self.dry = true;
                                return Ok(true);
                            }
                            self.branch += 1;
                            *at = At::default();
                            break;
                        }
                        if left <= 0 {
                            return Ok(true);
                        }
                        let rid = ids.at(place);
                        let off = ids.off(rid);
                        if off.is_some_and(|off| self.asked.lacks(log, off, &mut run.cold)) {
                            return Ok(true);
                        }
                        if !ids.up || off.is_some() {
                            (at.begun, at.rid) = (true, rid);
                        }
                        let Some(off) = off else {
                            // In a capped collection the position is always a document's. A pause amid what was removed would
                            // begin there again, for ever if this took long enough.
                            left -= (!ids.up && rid % 16 == 0) as i64;
                            continue;
                        };
                        let units = (work::done() - from) / 4000;
                        left -= per + units - paid;
                        paid = units;
                        if let Some(o) = ids.off(if *back { rid.wrapping_sub(8) } else { rid.saturating_add(8) }) {
                            log.soon(o);
                        }
                        run.docs += 1;
                        if !give(rid, d.at(log, rid, off), run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Index { name, ranges, skip, back, covered, on_key, seek, .. } => {
                    let ix = d.index(name).filter(|i| i.done() && (at.born == 0 || at.born == i.born));
                    let Some(ix) = ix else {
                        return err(QUERY_PLAN_KILLED, format!("query plan killed :: index '{name}' dropped"));
                    };
                    at.born = ix.born;
                    if *skip > 0 && !at.begun {
                        at.span = ix.hop(*skip, ranges, at.span.as_ref(), *back);
                        if at.span.as_ref().is_some_and(|(lo, hi)| lo >= hi) {
                            run.keys += 1;
                            left -= 1;
                            continue;
                        }
                    }
                    let Some((lo, hi)) = (if *skip > 0 {
                        at.span.as_ref()
                    } else if *back { ranges.len().checked_sub(at.n + 1).map(|i| &ranges[i]) } else { ranges.get(at.n) }) else {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    };
                    let t = &ix.tree;
                    let mut p = place(d, ix, (lo, hi), *back, at.begun, &mut at.key, &mut at.again);
                    at.begun = true;
                    let step = |p| if *back { t.prev(p) } else { t.next(p) };
                    // the last of a group is known without looking only where the filter leaves none out
                    let mut leap = self.leap.as_mut().filter(|l| l.pays() && !ix.multikey && !ix.cut && (!l.last || matches!(m, M::True) || ix.implies(m, lo, hi)));
                    let mut then = None;
                    // not when arrays or cut keys have come since that the plan did not know of
                    let seek = seek.as_ref().filter(|s| leap.is_none() && !ix.cut && s.iter().flatten().all(|t| ix.single(t.0)));
                    let pass = &mut self.pass;
                    pass.on &= seek.is_some();
                    if !*covered && on_key.is_none() && !keys && leap.is_none() && !pass.on {
                        // only the documents count: the keys in between need not be read
                        let empty = lo >= hi;
                        let stop = if *back { t.seek_back(lo) } else { t.seek(hi) };
                        let just = if ix.implies(m, lo, hi) { &M::True } else { m };
                        const AHEAD: usize = 16;
                        const HALF: usize = AHEAD / 2;
                        // documents lie all over memory: entries that come soon are asked for at one end of this ring, and
                        // their documents halfway through it
                        let (mut ring, mut next, mut n) = ([(p, NO_RID, 0); AHEAD], p, 0);
                        let mut end = usize::MAX;
                        let mut i = 0;
                        loop {
                            while n < i + AHEAD && end == usize::MAX {
                                if next == stop || next == Pos::END || empty {
                                    end = n;
                                    break;
                                }
                                let rid = t.rid_at(next);
                                d.ids.soon(rid);
                                ring[n % AHEAD] = (next, rid, 0);
                                next = step(next);
                                n += 1;
                                if n > HALF {
                                    let r = &mut ring[(n - 1 - HALF) % AHEAD];
                                    r.2 = d.ids.off(r.1).unwrap();
                                    log.soon(r.2);
                                }
                            }
                            if i == end {
                                at.n += 1;
                                at.begun = false;
                                left -= 1;
                                break;
                            }
                            let (here, rid, off) = ring[i % AHEAD];
                            if let Some((seen, met)) = &mut aside
                                && seen.differs(rid)
                            {
                                met.insert(rid);
                                i += 1;
                                run.keys += 1;
                                left -= per;
                                if left <= 0 {
                                    t.read(here, &mut at.key);
                                    return Ok(true);
                                }
                                continue;
                            }
                            let off = if off == 0 { d.ids.off(rid).unwrap() } else { off };
                            if rid > 0 && self.tries < TRIES && !log.there(off) {
                                let next = std::iter::successors(Some(here), |p| Some(step(*p)).filter(|p| *p != stop && *p != Pos::END));
                                if Scan::lacks(&mut self.ahead, &mut self.tries, d, log, next.map(|p| t.rid_at(p)), run) {
                                    t.read(here, &mut at.key);
                                    at.before(rid, *back);
                                    return Ok(true);
                                }
                            }
                            self.tries = 0;
                            i += 1;
                            run.keys += 1;
                            run.docs += 1;
                            let doc = d.at(log, rid, off);
                            let hit = if exact { just.check(doc)? } else { just.matches(doc) };
                            work::check()?;
                            let go = !hit || self.seen.as_mut().is_some_and(|s| !s.insert(rid)) || f(rid, doc, run)?;
                            let units = (work::done() - from) / 4000;
                            left -= per + units - paid;
                            paid = units;
                            if !go || left <= 0 {
                                t.read(here, &mut at.key);
                                return Ok(go);
                            }
                            if seek.is_some() {
                                pass.met(hit);
                                if pass.on {
                                    t.read(here, &mut at.key);
                                    break;
                                }
                            }
                        }
                        continue;
                    }
                    // documents lie all over memory: have the next few on their way while looking at this one
                    const AHEAD: usize = 16;
                    let (mut ahead, mut coming, mut turn) = (p, [NO_RID; AHEAD], 0);
                    let mut look = |n: usize, from: Option<Pos>| {
                        ahead = from.unwrap_or(ahead);
                        for _ in 0..n {
                            let rid = t.rid(ahead).unwrap_or(NO_RID);
                            d.ids.soon(rid);
                            coming[turn % AHEAD] = rid;
                            turn += 1;
                            if let Some(off) = d.ids.off(coming[(turn + AHEAD / 2) % AHEAD]) {
                                log.soon(off);
                            }
                            if rid != NO_RID {
                                ahead = step(ahead);
                            }
                        }
                    };
                    let near = !*covered && leap.is_none();
                    if near && !pass.on {
                        look(AHEAD - 1, None);
                    }
                    // Keys that can't match: where the next one that can may be, how many of them came before that place, and how
                    // many in a row. Only after a few is it looked for, which takes about as long as reading those. `passed`: how many
                    // more keys could match than could not.
                    const FEW: usize = 8;
                    let (mut to, mut before, mut row, mut passed) = (vec![], 0, FEW, 0);
                    let parts = self.fields.as_ref().filter(|_| *covered).and_then(|f| Parts::new(ix, m, f, lo, hi));
                    loop {
                        if near && (!pass.on || row < FEW) {
                            look(1, None);
                        }
                        if !t.read(p, &mut buf) || (if *back { buf < *lo } else { buf >= *hi }) {
                            at.n += 1;
                            at.begun = false;
                            left -= 1;
                            break;
                        }
                        let rid = u32::from_be_bytes(buf[buf.len() - 4..].try_into().unwrap());
                        run.keys += 1;
                        let units = (work::done() - from) / 4000;
                        left -= per + units - paid;
                        paid = units;
                        if let Some(ways) = seek.filter(|_| pass.on) {
                            let short = before > 0 && if *back { buf >= to } else { buf < to };
                            if short || !ix.can(ways, &buf[..buf.len() - 4], *back, &mut to) {
                                (before, row, passed) = (if short { before + 1 } else { 1 }, row + 1, u32::saturating_sub(passed, 1));
                                work::check()?;
                                if left <= 0 {
                                    std::mem::swap(&mut at.key, &mut buf);
                                    return Ok(true);
                                }
                                p = match before >= FEW {
                                    true if *back && to <= buf => t.seek_back(&to),
                                    true if !*back && to > buf => t.seek(&to),
                                    _ => step(p),
                                };
                                if before >= FEW {
                                    (before, passed, pass.after) = (0, 0, Pass::FEW);
                                }
                                continue;
                            }
                            if near && row >= FEW {
                                look(AHEAD, Some(p));
                            }
                            (before, row, passed) = (0, 0, passed + 1);
                        }
                        // a key that cannot match was the key in the snapshot too, or the record is among those that got other keys
                        if let Some((seen, met)) = &mut aside
                            && seen.differs(rid)
                        {
                            met.insert(rid);
                            if left <= 0 {
                                std::mem::swap(&mut at.key, &mut buf);
                                return Ok(true);
                            }
                            p = step(p);
                            continue;
                        }
                        let (mut go, mut untold) = (true, false);
                        let read = parts.as_ref().map_or(Entry::Unknown, |p| p.read(ix, &buf[..buf.len() - 4], &mut || d.doc(log, rid).unwrap(), &mut fake));
                        if read == Entry::Out {
                            work::check()?;
                        } else if read == Entry::In {
                            tested.set(parts.as_ref().is_some_and(|p| p.tested));
                            go = give(rid, &fake, run, &mut self.seen, None)?;
                            tested.set(false);
                        } else if *covered && nulls && matches!(ix.def.kind, crate::storage::spec::Kind::Plain) {
                            fake.clear();
                            // MongoDB can take all of it from the key, so this does not count as looking at the document
                            let made = from_key(ix, &buf[..buf.len() - 4], &mut || d.doc(log, rid).unwrap(), &mut fake);
                            go = give(rid, if made { &fake } else { d.doc(log, rid).unwrap() }, run, &mut self.seen, None)?;
                        } else if *covered || on_key.is_some() {
                            fake.clear();
                            let s = fake.begin();
                            let (mut o, mut told) = (0, true);
                            for (n, (path, desc)) in ix.def.key.iter().enumerate() {
                                let from = fake.len();
                                let Some((used, missing)) = ix.readable(n, nulls).and_then(|(num, missing)| Some((decode(&buf[o..], *desc, num, path.s.as_bytes(), &mut fake)?, missing))) else {
                                    // a value keys cannot give back arrived after planning: the document has it
                                    told = false;
                                    break;
                                };
                                o += used;
                                if missing && !nulls && fake[from] == NULL {
                                    fake.truncate(from);
                                }
                            }
                            fake.end(s);
                            untold = !told;
                            if *covered && untold {
                                fake.clear();
                                fake.extend_from_slice(d.doc(log, rid).unwrap());
                            }
                            if *covered {
                                go = give(rid, &fake, run, &mut self.seen, None)?;
                            }
                        }
                        if !*covered && on_key.as_ref().is_none_or(|m| untold || m.matches(&fake)) {
                            if rid > 0 && self.tries < TRIES && !log.there(d.ids.off(rid).unwrap()) && {
                                // of those that follow, the keys may rule out some, and some are passed over
                                let mut key = vec![];
                                let can = |p: &Pos| seek.is_none_or(|w| t.read(*p, &mut key) && ix.can(w, &key[..key.len() - 4], *back, &mut to));
                                let next = std::iter::successors(Some(p), |p| Some(step(*p)).filter(|p| *p != Pos::END && on_key.is_none() && near)).skip(1).take(if seek.is_some() { 4 * MANY } else { usize::MAX }).filter(can).map_while(|p| t.rid(p));
                                Scan::lacks(&mut self.ahead, &mut self.tries, d, log, [rid].into_iter().chain(next), run)
                            } {
                                run.keys -= 1;
                                std::mem::swap(&mut at.key, &mut buf);
                                at.before(rid, *back);
                                return Ok(true);
                            }
                            self.tries = 0;
                            run.docs += 1;
                            go = give(rid, d.doc(log, rid).unwrap(), run, &mut self.seen, Some((ix, &buf[..buf.len() - 4])))?;
                        }
                        if !go || left <= 0 {
                            std::mem::swap(&mut at.key, &mut buf);
                            return Ok(go);
                        }
                        let (here, met) = (p, given.replace(false));
                        if let Some(next) = then.take() {
                            p = next; // that was the last of a group
                            continue;
                        }
                        if pass.on && passed >= Pass::FEW {
                            pass.stop();
                            if near && on_key.is_none() && !keys {
                                std::mem::swap(&mut at.key, &mut buf);
                                break;
                            }
                        } else if !pass.on && seek.is_some() {
                            pass.met(met);
                            passed = 0;
                        }
                        p = step(p);
                        let Some(l) = leap.as_mut().filter(|_| met) else { continue };
                        let Some(n) = l.group(ix, &buf[..buf.len() - 4]) else { continue };
                        let (mut end, mut few) = (here, 0);
                        while few < Leap::FEW && t.read(p, &mut fake) && fake.starts_with(&buf[..n]) && if *back { fake >= *lo } else { fake < *hi } {
                            (end, p, few) = (p, step(p), few + 1);
                        }
                        run.keys += few as u64;
                        left -= few as i64;
                        if few < Leap::FEW {
                            l.lost += 1;
                        } else {
                            l.won += 1;
                            if *back {
                                let edge = lo.as_slice().max(&buf[..n]);
                                (end, p) = (t.seek(edge), t.seek_back(edge));
                            } else {
                                let edge = plan::after(&buf[..n]).min(hi.clone());
                                (end, p) = (t.seek_back(&edge), t.seek(&edge));
                            }
                        }
                        if l.last && end != here {
                            then = Some(std::mem::replace(&mut p, end));
                        } else if !l.pays() {
                            // on from here in the way that is faster for all
                            t.read(end, &mut at.key);
                            break;
                        }
                    }
                }
                Access::Text(_) | Access::Or(_) => unreachable!(),
            }
        }
        Ok(true)
    }
}

/// What a query that an index covers needs of the index's keys, so that the rest of them need not be read.
struct Parts {
    /// For each field, up to the last that matters: is it in the documents, and what the filter asks of it.
    fields: Vec<(bool, Vec<Vec<plan::Range>>)>,
    /// These are all that the filter asks.
    tested: bool,
    nested: bool,
}
#[derive(PartialEq)]
enum Entry {
    /// The filter leaves it out.
    Out,
    In,
    /// It has to be read as a whole.
    Unknown,
}
impl Parts {
    /// For the keys from lo up to hi. `read` are the fields that are read besides the filter's.
    pub(super) fn new(ix: &Index, m: &M, read: &[String], lo: &[u8], hi: &[u8]) -> Option<Parts> {
        if ix.multikey || ix.cut || ix.def.rule.is_some() || collation::current().is_some() || !matches!(ix.def.kind, crate::storage::spec::Kind::Plain) {
            return None;
        }
        let mut need = read.to_vec();
        let tests = plan::tests(ix, m, lo, hi);
        if tests.is_none() && !plan::filter_fields(m, &mut need) {
            return None;
        }
        // the first of the fields inside another decides where that one stands
        let top = |p: &str| p.split('.').next().unwrap_or("").to_string();
        let mut fields: Vec<_> = ix.def.key.iter().map(|(p, _)| (need.iter().any(|n| top(n) == top(&p.s)), vec![])).collect();
        let tested = tests.is_some();
        for (n, r) in tests.into_iter().flatten() {
            fields[n].1.push(r);
        }
        let last = fields.iter().rposition(|(shown, t)| *shown || !t.is_empty()).map_or(0, |n| n + 1);
        fields.truncate(last);
        let nested = fields.iter().zip(&ix.def.key).any(|(f, (p, _))| f.0 && p.segs.len() > 1);
        Some(Parts { fields, tested, nested })
    }
    /// Makes the document of a key, with null for missing fields.
    #[inline]
    fn read<'a>(&self, ix: &Index, key: &[u8], doc: &mut dyn FnMut() -> &'a [u8], o: &mut Vec<u8>) -> Entry {
        o.clear();
        let s = o.begin();
        let (mut at, mut whole) = (0, true);
        for (n, ((shown, tests), (path, desc))) in self.fields.iter().zip(&ix.def.key).enumerate() {
            let rest = &key[at..];
            if !tests.iter().all(|t| t.iter().any(|(lo, hi)| rest >= &lo[..] && rest < &hi[..])) {
                return Entry::Out;
            }
            let used = match shown.then(|| value(ix, n, rest, *desc, path.s.as_bytes(), o)).flatten() {
                Some(used) => Some(used),
                None if *shown && ix.readable(n, true).is_some() => return Entry::Unknown,
                None => {
                    whole &= !shown;
                    encoded_len(rest, *desc)
                }
            };
            let Some(used) = used else { return Entry::Unknown };
            at += used;
        }
        if !whole {
            // numbers of several types look alike in keys
            let d = doc();
            o.truncate(s + 4);
            for (_, (path, _)) in self.fields.iter().zip(&ix.def.key).filter(|x| x.0.0) {
                let mut e = El { t: DOC, key: b"", v: d };
                for name in path.segs.iter() {
                    e = if e.t == DOC { get(e.v, name).unwrap_or(El::MISSING) } else { El::MISSING };
                    if e.t == ARRAY {
                        return Entry::Unknown;
                    }
                }
                if e.t == MISSING { o.raw(NULL, path.s.as_bytes(), &[]) } else { o.raw(e.t, path.s.as_bytes(), e.v) }
            }
        }
        o.end(s);
        if self.nested {
            nest(s, o);
        }
        Entry::In
    }
}
/// Puts the values of a document whose names are paths where those lead.
fn nest(s: usize, o: &mut Vec<u8>) {
    let flat = o.split_off(s);
    let paths: Vec<(Vec<&[u8]>, El)> = iter(&flat).map(|e| (e.key.split(|b| *b == b'.').collect(), e)).collect();
    gather(&paths, 0, o);
}
/// What a covered query shows of a document that it had to read in an older version: the same as of the others.
pub(super) fn like_key<'a>(d: &Data, access: &[Access], nulls: bool, doc: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
    let ix = access.iter().find_map(|a| match a {
        Access::Index { name, covered: true, .. } if nulls => d.idx.iter().find(|i| i.def.name == *name && matches!(i.def.kind, crate::storage::spec::Kind::Plain)),
        _ => None,
    });
    // not from_key(): the index may have forgotten or never known of what type or value an old version's numbers were
    let mut o = vec![];
    if let Some(ix) = ix
        && !ix.def.sparse
        && ix.def.partial.is_none()
        && from_fields(ix, doc, &mut o)
    {
        return o.into();
    }
    o.clear();
    if let Some(ix) = ix
        && let Ok(k) = ix.keys(doc)
        && let [key] = &k.v[..]
        && !k.multikey
        && from_doc(ix, key, doc, &mut o)
    {
        return o.into();
    }
    doc.into()
}
/// Appends the value of field `n`, whose part of a key `rest` begins with, and says how long that part is. None: the key can't tell it.
#[inline]
fn value(ix: &Index, n: usize, rest: &[u8], desc: bool, name: &[u8], o: &mut Vec<u8>) -> Option<usize> {
    if let Some((num, _)) = ix.readable(n, true) {
        return decode(rest, desc, num, name, o);
    }
    if !ix.mixed(n) {
        return None;
    }
    // of several types of numbers only one has fractions
    let from = o.len();
    let used = decode(rest, desc, DOUBLE, name, o)?;
    if o[from] == DOUBLE && f64::from_le_bytes(o[o.len() - 8..].try_into().unwrap()).fract() == 0.0 {
        o.truncate(from);
        return None;
    }
    Some(used)
}
/// The document that a key makes up, where missing fields are null and paths are put back into documents. Its fields are in
/// the order of the index, as in MongoDB. The key has to be one that the index holds.
fn from_key<'a>(ix: &Index, key: &[u8], doc: &mut dyn FnMut() -> &'a [u8], o: &mut Vec<u8>) -> bool {
    let s = o.begin();
    let (mut at, mut nested) = (0, false);
    for (n, (path, desc)) in ix.def.key.iter().enumerate() {
        nested |= path.segs.len() > 1;
        match value(ix, n, &key[at..], *desc, path.s.as_bytes(), o) {
            Some(used) => at += used,
            None => {
                // not all values can be had from keys
                o.truncate(s);
                return from_doc(ix, key, doc(), o);
            }
        }
    }
    o.end(s);
    if nested {
        nest(s, o);
    }
    true
}
/// The same with the values of the document's fields, without its key. False if there are arrays on the way.
fn from_fields(ix: &Index, doc: &[u8], o: &mut Vec<u8>) -> bool {
    let s = o.begin();
    let mut nested = false;
    for (path, _) in &ix.def.key {
        nested |= path.segs.len() > 1;
        let mut e = El { t: DOC, key: b"", v: doc };
        for name in path.segs.iter() {
            e = if e.t == DOC { get(e.v, name).unwrap_or(El::MISSING) } else { El::MISSING };
            if e.t == ARRAY {
                return false;
            }
        }
        if e.t == MISSING { o.raw(NULL, path.s.as_bytes(), &[]) } else { o.raw(e.t, path.s.as_bytes(), e.v) }
    }
    o.end(s);
    if nested {
        nest(s, o);
    }
    true
}
/// The same with the values of the document that has this key.
fn from_doc(ix: &Index, key: &[u8], doc: &[u8], o: &mut Vec<u8>) -> bool {
    let Some(v) = ix.def.values_of(doc, key) else { return false };
    let s = o.begin();
    for (e, (path, _)) in iter(&v).zip(&ix.def.key) {
        if e.t == MISSING { o.raw(NULL, path.s.as_bytes(), &[]) } else { o.raw(e.t, path.s.as_bytes(), e.v) }
    }
    o.end(s);
    if ix.def.key.iter().any(|(p, _)| p.segs.len() > 1) {
        nest(s, o);
    }
    true
}
/// A document of the values at these paths, of which the first `depth` names are the same.
fn gather(paths: &[(Vec<&[u8]>, El)], depth: usize, o: &mut Vec<u8>) {
    let d = o.begin();
    for (n, (p, e)) in paths.iter().enumerate() {
        if paths[..n].iter().any(|(q, _)| q[depth] == p[depth]) {
            continue;
        }
        if p.len() == depth + 1 {
            o.raw(e.t, p[depth], e.v);
        } else {
            let sub: Vec<_> = paths[n..].iter().filter(|(q, _)| q[depth] == p[depth] && q.len() > depth + 1).cloned().collect();
            let mut inner = vec![];
            gather(&sub, depth + 1, &mut inner);
            o.raw(DOC, p[depth], &inner);
        }
    }
    o.end(d);
}

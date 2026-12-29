//! Answers `$text`: finds the documents through the text index and scores them.
use crate::types::bson::*;
use crate::types::collation;
use crate::base::err::*;
use crate::engine::exec::{MANY, Run, TRIES};
use crate::storage::index::{Index, NO_RID};
use crate::engine::plan::{Range, after, implies};
use crate::language::query::{Cmp, M, P};
use crate::storage::spec::{Kind, Text, text_prefix, text_score, text_term};
use crate::storage::log::Log;
use crate::storage::store::Data;
use crate::language::text::{self, Spec};
use crate::base::work;
use std::collections::HashMap;
use std::sync::Arc;

/// A `$text` of a filter.
#[derive(Debug)]
pub struct Find {
    raw: V<'static>,
    /// What it means for the text index of the collection it is asked of.
    on: Option<(Arc<Spec>, text::Query)>,
}
impl Find {
    pub fn parse(e: &El) -> Res<Find> {
        text::Query::form(e)?;
        Ok(Find { raw: V::new(e.t, e.v), on: None })
    }
    /// A document's score, if it matches.
    pub fn score(&self, doc: &[u8]) -> Option<f64> {
        let (spec, q) = self.on.as_ref()?;
        let terms = text::terms(spec, doc).ok()?;
        let mut sum = None;
        for t in &q.lookup {
            if let Some((_, s)) = terms.iter().find(|x| x.0 == *t) {
                *sum.get_or_insert(0.0) += s;
            }
        }
        sum.filter(|_| q.matches(spec, doc))
    }
    pub fn query(&self) -> Option<&text::Query> {
        self.on.as_ref().map(|x| &x.1)
    }
    pub fn version(&self) -> i32 {
        self.on.as_ref().map_or(3, |x| x.0.version as i32)
    }
}
/// Reads the `$text` of a filter for the text index that `d` has.
pub fn aim(d: &Data, m: &mut M) -> Res<()> {
    fn go(m: &mut M, spec: &Arc<Spec>) -> Res<()> {
        match m {
            M::And(v) | M::Or(v) | M::Xor(v) => v.iter_mut().try_for_each(|m| go(m, spec)),
            M::Text(f) if !f.on.as_ref().is_some_and(|x| Arc::ptr_eq(&x.0, spec)) => {
                let q = text::Query::parse(&f.raw.el(), spec)?;
                *f = Arc::new(Find { raw: f.raw.clone(), on: Some((spec.clone(), q)) });
                Ok(())
            }
            _ => Ok(()),
        }
    }
    if !m.has_text() {
        return Ok(());
    }
    let mut all = d.ready().filter_map(|i| if let Kind::Text(t) = &i.def.kind { Some((i, t)) } else { None }).peekable();
    if all.peek().is_none() {
        return err(INDEX_NOT_FOUND, "text index required for $text query");
    }
    match all.find(|(i, _)| !i.def.hidden && !crate::base::work::strict()) {
        Some((_, t)) => go(m, &t.spec),
        None => err(NO_QUERY_EXECUTION_PLANS, "error enumerating plans for query: planner returned error :: caused by :: need exactly one text index for $text query"),
    }
}
/// Refuses a `$text` asked of something that can have no text index.
pub fn absent<T>(m: &M, coll: Option<&T>, ns: &str) -> Res<()> {
    if coll.is_none() && m.has_text() { err(INDEX_NOT_FOUND, format!("text index required for $text query (no such collection '{ns}')")) } else { Ok(()) }
}

/// How a `$text` is answered.
#[derive(Clone, Debug)]
pub struct Search {
    pub name: String,
    pub key_doc: Vec<u8>,
    /// The values of the fields before the text.
    pub prefix: Vec<u8>,
    pub find: Arc<Find>,
    /// The keys of each term.
    ranges: Vec<Range>,
    /// What else a document has to meet.
    pub rest: M,
    /// Does anyone want to know the scores?
    pub scored: bool,
}
impl Search {
    /// The index, which must still be the one that was planned with.
    fn index<'a>(&self, d: &'a Data) -> Res<&'a Index> {
        match d.idx.iter().find(|i| i.def.name == self.name && matches!(&i.def.kind, Kind::Text(t) if self.find.on.as_ref().is_some_and(|x| Arc::ptr_eq(&x.0, &t.spec)))) {
            Some(i) => Ok(i),
            None => err(crate::base::err::QUERY_PLAN_KILLED, format!("query plan killed :: index '{}' dropped", self.name)),
        }
    }
}
/// The plan for the conjuncts of a filter, one of which is `find`.
pub fn plan(d: &Data, find: &Arc<Find>, all: &[M], scored: bool) -> Option<Search> {
    let spec = &find.on.as_ref()?.0;
    let (i, t): (&Index, &Text) = d.ready().find_map(|i| match &i.def.kind {
        Kind::Text(t) if Arc::ptr_eq(&t.spec, spec) => Some((i, &**t)),
        _ => None,
    })?;
    if i.def.partial.as_ref().is_some_and(|(_, m)| !implies(all, m)) {
        return None;
    }
    // the index compares strings byte by byte
    let same = collation::current().is_none();
    let equal = |path: &str| {
        all.iter().find_map(|m| match m {
            M::Path(p, P::Cmp(Cmp::Eq, v)) if p.s == path && (same || !crate::engine::plan::worded(v)) => Some(v),
            M::Path(p, P::In(v, r)) if p.s == path && r.is_empty() && v.len() == 1 && (same || !crate::engine::plan::worded(&v[0])) => Some(&v[0]),
            _ => None,
        })
    };
    let fields = &i.def.key[..t.before];
    let values: Vec<&V> = fields.iter().map(|(p, _)| equal(&p.s)).collect::<Option<_>>()?;
    let mut prefix = vec![];
    let at = prefix.begin();
    fields.iter().zip(&values).for_each(|((p, _), v)| prefix.raw(v.t, p.s.as_bytes(), &v.b));
    prefix.end(at);
    let start = collation::under(None, || text_prefix(&i.def, values.iter().map(|v| v.el())));
    let ranges = find.query()?.lookup.iter().map(|term| {
        let mut k = start.clone();
        text_term(&mut k, term);
        let end = after(&k);
        (k, end)
    });
    let rest: Vec<M> = all.iter().filter(|m| !matches!(m, M::Text(_))).cloned().collect();
    Some(Search { name: i.def.name.clone(), key_doc: i.def.key_doc.clone(), prefix, find: find.clone(), ranges: ranges.collect(), rest: if rest.is_empty() { M::True } else { M::And(rest) }, scored })
}

/// The documents a search has found. Scores of several terms are added up, for which the index is read to its end first.
/// Otherwise the documents come one term after the other, as the index is read.
#[derive(Default)]
pub struct Hits {
    /// The collection's count of changes when reading began.
    ver: Option<u64>,
    /// The term being read, and the last key read of it.
    term: usize,
    key: Vec<u8>,
    /// Records and their scores: all of them by record, or the next ones in the order of the index.
    list: Vec<(u32, f64)>,
    held: work::Mem,
    at: usize,
    /// Scores of documents that changed in the meantime.
    fresh: HashMap<u32, f64>,
    read: bool,
    /// The records given, a bit for each, while the index is still being read.
    given: Vec<u64>,
    /// Those that score too low to be among the best that are wanted, and need not be read.
    poor: Vec<(u32, f64)>,
    /// Some of the list were given before.
    again: bool,
    /// So often the next document was asked for, see Scan::lacks().
    tries: u8,
    pub done: bool,
}
/// Keys read under one lock, and documents.
const KEYS: usize = 8192;
const DOCS: usize = 512;

impl Hits {
    /// Goes on under one lock. False: `f` has enough. `best`: only so many with the highest scores are wanted, if not 0.
    pub fn step(&mut self, s: &Search, d: &Data, log: &Log, by_rid: bool, best: usize, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let ver = *self.ver.get_or_insert(d.ver);
        let ahead = !by_rid && !(s.scored && s.ranges.len() > 1);
        if !ahead && !self.read {
            self.gather(s, d, run)?;
            // the scores in the index are those of the documents, as long as nothing has changed
            let known = ver == d.ver && matches!(s.rest, M::True) && s.scored && s.find.query().is_some_and(|q| q.index_only());
            if self.read && known && best > 0 && log.is_cold() {
                self.keep_best(best)?;
            }
            return Ok(true);
        }
        let Some((_, q)) = &s.find.on else { return Ok(true) };
        let (same, exact, sure) = (ver == d.ver, s.rest.has_expr(), q.index_only());
        if !same && !self.poor.is_empty() {
            self.take_back()?;
        }
        let from = work::done();
        for _ in 0..DOCS {
            if ahead && self.at == self.list.len() {
                self.ahead(s, d)?;
            }
            let Some(&(rid, mut score)) = self.list.get(self.at) else {
                self.done = true;
                break;
            };
            if self.tries < TRIES && d.lacks(log, self.list[self.at..].iter().take(MANY).map(|x| x.0), &mut run.limits.cold) {
                self.tries += 1;
                break; // they are read from the disk with nothing locked
            }
            self.tries = 0;
            self.at += 1;
            if let Some(off) = self.list.get(self.at + 8).and_then(|x| d.ids.off(x.0)) {
                log.soon(off);
            }
            if ahead {
                run.count.keys += 1;
                if !self.first(rid) {
                    continue;
                }
            }
            if self.again && !self.first(rid) {
                continue;
            }
            let Some(doc) = d.doc(log, rid) else { continue };
            run.count.docs += 1;
            if !(if exact { s.rest.check(doc)? } else { s.rest.matches(doc) }) {
                continue;
            }
            if !same {
                let Some(now) = s.find.score(doc) else { continue };
                self.fresh.insert(rid, now);
                score = now;
            } else if !sure && !s.find.on.as_ref().is_some_and(|(spec, q)| q.matches(spec, doc)) {
                continue;
            }
            work::check()?;
            run.score = s.scored.then_some(score);
            if !f(rid, doc, run)? {
                return Ok(false);
            }
            if work::done() - from > 100_000 {
                break;
            }
        }
        Ok(true)
    }
    /// Leaves only documents in the list that may be among the `n` best. All that score like the last of those stay, as the rest of
    /// the order decides between them.
    fn keep_best(&mut self, n: usize) -> Res<()> {
        if self.list.len() <= n {
            return Ok(());
        }
        let mut scores: Vec<f64> = self.list.iter().map(|x| x.1).collect();
        let low = *scores.select_nth_unstable_by(n - 1, |a, b| b.total_cmp(a)).1;
        (self.list, self.poor) = self.list.drain(..).partition(|x| x.1 >= low);
        self.hold()
    }
    /// Documents have changed: any of them may be among the best now. Those given already are not given again.
    fn take_back(&mut self) -> Res<()> {
        for i in 0..self.at {
            self.first(self.list[i].0);
        }
        self.list.append(&mut self.poor);
        self.list.sort_unstable_by_key(|x| x.0);
        (self.at, self.again) = (0, true);
        self.hold()
    }
    /// Has the record not been given before?
    fn first(&mut self, rid: u32) -> bool {
        let (at, bit) = (rid as usize / 64, 1 << (rid % 64));
        if at >= self.given.len() {
            self.given.resize(at + 1, 0);
        }
        let new = self.given[at] & bit == 0;
        self.given[at] |= bit;
        new
    }
    fn hold(&mut self) -> Res<()> {
        self.held.set((self.list.capacity() + self.poor.capacity()) * size_of::<(u32, f64)>() + self.given.capacity() * 8)
    }
    /// Reads the next records of the index, more each time: a term's best first, and among equals the last.
    fn ahead(&mut self, s: &Search, d: &Data) -> Res<()> {
        let i = s.index(d)?;
        let want = (self.list.len() * 2).clamp(16, DOCS);
        self.list.clear();
        self.at = 0;
        let mut buf = vec![];
        'terms: while let Some((lo, hi)) = s.ranges.get(self.term) {
            // a term and a score
            let group = lo.len() + size_of::<f64>();
            let mut p = i.tree.seek_back(if self.key.is_empty() { lo } else { &self.key });
            while self.list.len() < want {
                let more = !self.key.is_empty() && i.tree.read(p, &mut buf) && buf.get(..group) == self.key.get(..group);
                if !more {
                    let from = if self.key.is_empty() { lo.clone() } else { after(&self.key[..group]) };
                    if !i.tree.read(i.tree.seek(&from), &mut buf) || buf >= *hi {
                        self.key.clear();
                        self.term += 1;
                        continue 'terms;
                    }
                    p = i.tree.seek_back(&after(&buf[..group]));
                    i.tree.read(p, &mut buf);
                }
                let rid = buf.last_chunk().map_or(NO_RID, |b| u32::from_be_bytes(*b));
                self.list.push((rid, text_score(&buf[lo.len()..])));
                std::mem::swap(&mut self.key, &mut buf);
                p = i.tree.prev(p);
            }
            break;
        }
        self.hold()
    }
    fn gather(&mut self, s: &Search, d: &Data, run: &mut Run) -> Res<()> {
        let i = s.index(d)?;
        let mut left = KEYS;
        let mut buf = vec![];
        while let Some((lo, hi)) = s.ranges.get(self.term) {
            let mut p = if self.key.is_empty() {
                i.tree.seek(lo)
            } else {
                self.key.push(0);
                i.tree.seek(&self.key)
            };
            loop {
                if !i.tree.read(p, &mut buf) || buf >= *hi {
                    break;
                }
                let rid = buf.last_chunk().map_or(NO_RID, |b| u32::from_be_bytes(*b));
                self.list.push((rid, text_score(&buf[lo.len()..])));
                run.count.keys += 1;
                left -= 1;
                if left == 0 {
                    std::mem::swap(&mut self.key, &mut buf);
                    return self.hold();
                }
                p = i.tree.next(p);
            }
            self.key.clear();
            self.term += 1;
        }
        self.read = true;
        // stable, so that a document's terms are added up in order
        self.list.sort_by_key(|x| x.0);
        self.list.dedup_by(|b, a| {
            let same = a.0 == b.0;
            if same {
                a.1 += b.1;
            }
            same
        });
        self.hold()
    }
    /// Notes the score of a document that was found some other way.
    pub fn note(&mut self, rid: u32, score: Option<f64>) {
        score.map(|s| self.fresh.insert(rid, s));
    }
    /// The score of a document already given, when the documents were read by record.
    pub fn score(&self, rid: u32) -> Option<f64> {
        self.fresh.get(&rid).copied().or_else(|| self.list.binary_search_by_key(&rid, |x| x.0).ok().map(|i| self.list[i].1))
    }
    /// Has nothing changed since reading began?
    pub fn current(&self, d: &Data) -> bool {
        self.ver == Some(d.ver)
    }
}

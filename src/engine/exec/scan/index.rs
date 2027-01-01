//! The walk along the keys of an index.
use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::scan::covered::{Entry, KeyTest, Parts, from_key};
use crate::engine::exec::scan::place::{At, place};
use crate::engine::exec::scan::skip::{Leap, Pass};
use crate::engine::exec::scan::{Go, MANY, Scan, TRIES, Walk};
use crate::engine::plan::{self, Access, Seek};
use crate::language::query::M;
use crate::storage::btree::Pos;
use crate::storage::index::{Index, NO_RID, bounds::after};
use crate::storage::spec::Kind;
use crate::types::bson::*;
use std::collections::HashSet;
use std::ops::ControlFlow::{Break, Continue};

/// Documents lie all over memory: so many of those that follow are on their way while one is looked at.
const AHEAD: usize = 16;

/// A range of an index that is being read, with what the scan keeps of it.
struct Reading<'a> {
    ix: &'a Index,
    lo: &'a [u8],
    hi: &'a [u8],
    back: bool,
    covered: bool,
    nulls: bool,
    on_key: Option<KeyTest<'a>>,
    /// None also when arrays or cut keys have come since that the plan did not know of.
    seek: Option<&'a Seek>,
    fields: Option<&'a [String]>,
    at: &'a mut At,
    seen: &'a mut Option<HashSet<u32>>,
    ahead: &'a mut usize,
    tries: &'a mut u8,
    leap: Option<&'a mut Leap>,
    pass: &'a mut Pass,
}
/// What the key of a document says about it.
enum Told {
    /// All there is to know. As Walk::offer() gives it.
    Enough(Option<bool>),
    /// The document has to be looked at.
    Little,
}
impl Scan {
    /// Reads on in the range that the scan has come to. `buf` and `made` are for a key and a document made of one.
    pub(super) fn walk_index(&mut self, w: &mut Walk, buf: &mut Vec<u8>, made: &mut Vec<u8>) -> Res<Go> {
        let Some(Access::Index { name, ranges, skip, back, covered, on_key, seek, .. }) = self.access.get(self.branch) else { return Ok(Continue(())) };
        let (at, back) = (&mut self.at, *back);
        let Some(ix) = w.d.index(name).filter(|i| i.done() && (at.born == 0 || at.born == i.born)) else {
            return err(QUERY_PLAN_KILLED, format!("query plan killed :: index '{name}' dropped"));
        };
        at.born = ix.born;
        if ix.multikey && self.seen.is_none() {
            self.seen = Some(HashSet::new()); // the first array has come after the plan was made
        }
        if *skip > 0 && !at.begun {
            at.span = ix.hop(*skip, ranges, at.span.as_ref(), back);
            if at.span.as_ref().is_some_and(|(lo, hi)| lo >= hi) {
                w.run.count.keys += 1;
                w.left -= 1;
                return Ok(Continue(()));
            }
        }
        // taken out while it is read, and put back below
        let span = at.span.take();
        let range = if *skip > 0 {
            span.as_ref()
        } else if back {
            ranges.len().checked_sub(at.n + 1).map(|i| &ranges[i])
        } else {
            ranges.get(at.n)
        };
        let Some((lo, hi)) = range else {
            self.next_branch();
            return Ok(Continue(()));
        };
        // the keys lack what every document of the index is known to meet
        w.beyond = if *covered { ix.beyond(w.m) } else { None };
        let p = place(w.d, ix, (lo, hi), back, at.begun, &mut at.key, &mut at.again);
        at.begun = true;
        // the last of a group is known without looking only where the filter leaves none out
        let leap = self.leap.as_mut().filter(|l| l.pays() && !ix.multikey && !ix.cut && (!l.last || matches!(w.m, M::True) || ix.implies(w.m, lo, hi)));
        let seek = seek.as_deref().filter(|s| leap.is_none() && !ix.cut && s.iter().flatten().all(|t| ix.single(t.0)));
        self.pass.on &= seek.is_some();
        let on_key = on_key.as_deref().and_then(|m| KeyTest::new(ix, m));
        let only_documents = !*covered && on_key.is_none() && !w.keys && leap.is_none() && !self.pass.on;
        let mut r = Reading {
            ix,
            lo,
            hi,
            back,
            covered: *covered,
            nulls: self.nulls,
            on_key,
            seek,
            fields: self.fields.as_deref(),
            at,
            seen: &mut self.seen,
            ahead: &mut self.ahead,
            tries: &mut self.tries,
            leap,
            pass: &mut self.pass,
        };
        let go = if only_documents { r.documents(w, p) } else { r.keys(w, p, buf, made) };
        self.at.span = span;
        go
    }
}
impl Reading<'_> {
    #[inline(always)]
    fn step(&self, p: Pos) -> Pos {
        if self.back { self.ix.tree.prev(p) } else { self.ix.tree.next(p) }
    }
    /// The range is done.
    fn ends(&mut self, w: &mut Walk) -> Go {
        self.at.n += 1;
        self.at.begun = false;
        w.left -= 1;
        Continue(())
    }
    /// Where only the documents count: the keys in between are not read.
    fn documents(&mut self, w: &mut Walk, p: Pos) -> Res<Go> {
        let (d, log, ix, back) = (w.d, w.log, self.ix, self.back);
        let t = &ix.tree;
        let step = |p| if back { t.prev(p) } else { t.next(p) };
        let empty = self.lo >= self.hi;
        let stop = if back { t.seek_back(self.lo) } else { t.seek(self.hi) };
        // a document has one value once, so it hardly comes again
        let once = *self.hi == after(self.lo);
        let just = if ix.implies(w.m, self.lo, self.hi) { &M::True } else { w.m };
        const HALF: usize = AHEAD / 2;
        // entries that come soon are asked for at one end of this ring, and their documents halfway through it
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
                    r.2 = d.ids.off(r.1).unwrap_or(0);
                    if r.2 != 0 {
                        log.soon(r.2);
                    }
                }
            }
            if i == end {
                return Ok(self.ends(w));
            }
            let (here, rid, off) = ring[i % AHEAD];
            if w.aside(rid) {
                i += 1;
                w.run.count.keys += 1;
                w.left -= w.per;
                if w.left <= 0 {
                    t.read(here, &mut self.at.key);
                    return Ok(Break(true));
                }
                continue;
            }
            let Some(off) = Some(off).filter(|o| *o != 0).or_else(|| d.ids.off(rid)) else {
                // (a key that a damaged document has left behind when it went)
                i += 1;
                w.looked();
                if w.left <= 0 {
                    t.read(here, &mut self.at.key);
                    return Ok(Break(true));
                }
                continue;
            };
            if rid > 0 && *self.tries < TRIES && !log.there(off) {
                let next = std::iter::successors(Some(here), |p| Some(step(*p)).filter(|p| *p != stop && *p != Pos::END));
                if Scan::lacks(self.ahead, self.tries, d, log, next.map(|p| t.rid_at(p)), w.run) {
                    t.read(here, &mut self.at.key);
                    self.at.before(rid, back);
                    return Ok(Break(true));
                }
            }
            *self.tries = 0;
            i += 1;
            w.run.count.keys += 1;
            // with several keys it comes several times: what it was found to be the first time it still is
            if !once && self.seen.as_mut().is_some_and(|s| !s.insert(rid)) {
                w.looked();
                if w.left <= 0 {
                    t.read(here, &mut self.at.key);
                    return Ok(Break(true));
                }
                continue;
            }
            w.run.count.docs += 1;
            let doc = d.at(log, rid, off);
            let hit = if w.exact { just.check(doc)? } else { just.matches(doc) };
            work::check()?;
            let go = !hit || once && self.seen.as_mut().is_some_and(|s| !s.insert(rid)) || (w.f)(rid, doc, w.run)?;
            w.looked();
            if !go || w.left <= 0 {
                t.read(here, &mut self.at.key);
                return Ok(Break(go));
            }
            if self.seek.is_some() {
                self.pass.met(hit);
                if self.pass.on {
                    t.read(here, &mut self.at.key);
                    return Ok(Continue(()));
                }
            }
        }
    }
    /// Where the keys count: they tell enough, or which documents need not be looked at.
    fn keys(&mut self, w: &mut Walk, mut p: Pos, buf: &mut Vec<u8>, made: &mut Vec<u8>) -> Res<Go> {
        let (d, ix, back) = (w.d, self.ix, self.back);
        let t = &ix.tree;
        // the document behind the next key is wanted, whatever this one is
        let near = !self.covered && self.leap.is_none();
        let mut coming = Coming { ahead: p, rids: [NO_RID; AHEAD], turn: 0 };
        if near && !self.pass.on {
            coming.look(self, w, AHEAD - 1);
        }
        let mut over = Over::default();
        // (they put null for missing fields, which only the filter of a count would see, if it had to be asked)
        let parts = self.fields.filter(|_| self.covered).and_then(|f| Parts::new(ix, w.beyond.as_ref().unwrap_or(w.m), f, self.lo, self.hi)).filter(|p| self.nulls || p.tested);
        // Where to go on once the last of a group has been given.
        let mut then = None;
        loop {
            if near && (!self.pass.on || over.row < Over::FEW) {
                coming.look(self, w, 1);
            }
            if !t.read(p, buf) || (if back { buf[..] < *self.lo } else { buf[..] >= *self.hi }) {
                return Ok(self.ends(w));
            }
            let rid = u32::from_be_bytes(buf[buf.len() - 4..].try_into().unwrap());
            w.run.count.keys += 1;
            w.looked();
            if let Some(ways) = self.seek.filter(|_| self.pass.on) {
                if over.rules_out(ix, ways, buf, back) {
                    work::check()?;
                    if w.left <= 0 {
                        std::mem::swap(&mut self.at.key, buf);
                        return Ok(Break(true));
                    }
                    p = over.onward(self, buf, p);
                    continue;
                }
                if near && over.row >= Over::FEW {
                    coming.ahead = p;
                    coming.look(self, w, AHEAD);
                }
                (over.before, over.row, over.passed) = (0, 0, over.passed + 1);
            }
            // a key that cannot match was the key in the snapshot too, or the record is among those that got other keys
            if w.aside(rid) {
                if w.left <= 0 {
                    std::mem::swap(&mut self.at.key, buf);
                    return Ok(Break(true));
                }
                p = self.step(p);
                continue;
            }
            let key = &buf[..buf.len() - 4];
            let gave = match self.tells(w, parts.as_ref(), rid, key, made)? {
                Told::Enough(gave) => gave,
                // (a key that a damaged document has left behind when it went)
                Told::Little if d.ids.off(rid).is_none() => None,
                Told::Little => {
                    if rid > 0 && *self.tries < TRIES && !w.log.there(d.ids.off(rid).unwrap()) && self.lacks(w, p, rid, near) {
                        w.run.count.keys -= 1;
                        std::mem::swap(&mut self.at.key, buf);
                        self.at.before(rid, back);
                        return Ok(Break(true));
                    }
                    *self.tries = 0;
                    if self.seen.as_mut().is_some_and(|s| !s.insert(rid)) {
                        None
                    } else {
                        w.run.count.docs += 1;
                        w.offer(rid, d.doc(w.log, rid).unwrap(), &mut None, false, Some((ix, key)))?
                    }
                }
            };
            let go = gave.unwrap_or(true);
            if !go || w.left <= 0 {
                std::mem::swap(&mut self.at.key, buf);
                return Ok(Break(go));
            }
            if let Some(next) = then.take() {
                p = next; // that was the last of a group
                continue;
            }
            if self.pass.on && over.passed >= Pass::FEW {
                self.pass.stop();
                if near && self.on_key.is_none() && !w.keys {
                    std::mem::swap(&mut self.at.key, buf);
                    return Ok(Continue(()));
                }
            } else if !self.pass.on && self.seek.is_some() {
                self.pass.met(gave.is_some());
                over.passed = 0;
            }
            let here = p;
            p = self.step(p);
            if gave.is_none() {
                continue;
            }
            let Some((end, next)) = self.over_group(w, buf, made, here, p) else { continue };
            p = next;
            let Some(l) = &self.leap else { continue };
            if l.last && end != here {
                then = Some(std::mem::replace(&mut p, end));
            } else if !l.pays() {
                // on from here in the way that is faster for all
                t.read(end, &mut self.at.key);
                return Ok(Continue(()));
            }
        }
    }
    /// Looks at a key alone, and at a document only for what the key can't tell.
    #[inline(always)]
    fn tells(&mut self, w: &mut Walk, parts: Option<&Parts>, rid: u32, key: &[u8], made: &mut Vec<u8>) -> Res<Told> {
        let (d, log, ix) = (w.d, w.log, self.ix);
        if !self.covered {
            return Ok(if self.on_key.as_ref().is_some_and(|t| t.rules_out(ix, key, made)) { Told::Enough(None) } else { Told::Little });
        }
        if let Some(parts) = parts {
            match parts.read(ix, key, &mut || d.doc(log, rid).unwrap_or(EMPTY), made) {
                Entry::Out => {
                    work::check()?;
                    return Ok(Told::Enough(None));
                }
                Entry::In => return w.offer(rid, made, self.seen, parts.tested, None).map(Told::Enough),
                Entry::Unknown => {}
            }
        }
        // MongoDB can take all of it from the key, so this does not count as looking at the document
        let all = if self.nulls && matches!(ix.def.kind, Kind::Plain) {
            made.clear();
            from_key(ix, key, &mut || d.doc(log, rid).unwrap_or(EMPTY), made)
        } else {
            decoded(ix, key, self.nulls, made)
        };
        w.offer(rid, if all { made } else { d.doc(log, rid).unwrap_or(EMPTY) }, self.seen, false, None).map(Told::Enough)
    }
    /// Is the document of the key at `p` not in memory? Then those that follow are asked for with it.
    #[cold]
    fn lacks(&mut self, w: &mut Walk, p: Pos, rid: u32, near: bool) -> bool {
        let (t, ix, back, seek) = (&self.ix.tree, self.ix, self.back, self.seek);
        let step = |p| if back { t.prev(p) } else { t.next(p) };
        // of those that follow, the keys may rule out some, and some are passed over
        let (mut key, mut to) = (vec![], vec![]);
        let can = |p: &Pos| seek.is_none_or(|w| t.read(*p, &mut key) && ix.can(w, &key[..key.len() - 4], back, &mut to));
        let more = near && self.on_key.is_none();
        let next = std::iter::successors(Some(p), |p| Some(step(*p)).filter(|p| *p != Pos::END && more)).skip(1).take(if seek.is_some() { 4 * MANY } else { usize::MAX }).filter(can).map_while(|p| t.rid(p));
        Scan::lacks(self.ahead, self.tries, w.d, w.log, [rid].into_iter().chain(next), w.run)
    }
    /// After a document at `here` was given and `p` is the next key: the last key of its group and the first one after it. None: every
    /// key counts.
    fn over_group(&mut self, w: &mut Walk, key: &[u8], buf: &mut Vec<u8>, here: Pos, mut p: Pos) -> Option<(Pos, Pos)> {
        let (ix, back, lo, hi) = (self.ix, self.back, self.lo, self.hi);
        let t = &ix.tree;
        let l = self.leap.as_mut()?;
        let group = &key[..l.group(ix, &key[..key.len() - 4])?];
        let (mut end, mut few) = (here, 0);
        while few < Leap::FEW && t.read(p, buf) && buf.starts_with(group) && if back { buf[..] >= *lo } else { buf[..] < *hi } {
            (end, p, few) = (p, if back { t.prev(p) } else { t.next(p) }, few + 1);
        }
        w.run.count.keys += few as u64;
        w.left -= few as i64;
        if few < Leap::FEW {
            l.lost += 1;
        } else {
            l.won += 1;
            if back {
                let edge = lo.max(group);
                (end, p) = (t.seek(edge), t.seek_back(edge));
            } else {
                let edge = plan::after(group).min(hi.to_vec());
                (end, p) = (t.seek_back(&edge), t.seek(&edge));
            }
        }
        Some((end, p))
    }
}
/// Makes the document of a key, without missing fields unless `nulls`. False: a value that keys can't give back arrived after planning.
fn decoded(ix: &Index, key: &[u8], nulls: bool, o: &mut Vec<u8>) -> bool {
    o.clear();
    let s = o.begin();
    let mut at = 0;
    for (n, (path, desc)) in ix.def.key.iter().enumerate() {
        let from = o.len();
        let Some((used, missing)) = ix.readable(n, nulls).and_then(|(num, missing)| Some((decode(&key[at..], *desc, num, path.s.as_bytes(), o)?, missing))) else { return false };
        at += used;
        if missing && !nulls && o[from] == NULL {
            o.truncate(from);
        }
    }
    o.end(s);
    true
}
/// The records behind the keys that come next.
struct Coming {
    ahead: Pos,
    rids: [u32; AHEAD],
    turn: usize,
}
impl Coming {
    /// Has the next `n` of them on their way.
    #[inline(always)]
    fn look(&mut self, r: &Reading, w: &Walk, n: usize) {
        let ids = &w.d.ids;
        for _ in 0..n {
            let rid = r.ix.tree.rid(self.ahead).unwrap_or(NO_RID);
            ids.soon(rid);
            self.rids[self.turn % AHEAD] = rid;
            self.turn += 1;
            if let Some(off) = ids.off(self.rids[(self.turn + AHEAD / 2) % AHEAD]) {
                w.log.soon(off);
            }
            if rid != NO_RID {
                self.ahead = r.step(self.ahead);
            }
        }
    }
}
/// Keys that can't match.
struct Over {
    /// Where the next one that can may be.
    to: Vec<u8>,
    /// How many of them came before that place, and how many in a row.
    before: usize,
    row: usize,
    /// How many more keys could match than could not.
    passed: u32,
}
impl Default for Over {
    fn default() -> Over {
        Over { to: vec![], before: 0, row: Over::FEW, passed: 0 }
    }
}
impl Over {
    /// Only after so many is the next place looked for, which takes about as long as reading those.
    const FEW: usize = 8;
    /// Is this key one of them?
    #[inline(always)]
    fn rules_out(&mut self, ix: &Index, ways: &Seek, key: &[u8], back: bool) -> bool {
        let short = self.before > 0 && if back { *key >= self.to[..] } else { *key < self.to[..] };
        let out = short || !ix.can(ways, &key[..key.len() - 4], back, &mut self.to);
        if out {
            (self.before, self.row, self.passed) = (if short { self.before + 1 } else { 1 }, self.row + 1, self.passed.saturating_sub(1));
        }
        out
    }
    /// Where to read on behind such a key, which is at `p`.
    #[inline(always)]
    fn onward(&mut self, r: &mut Reading, key: &[u8], p: Pos) -> Pos {
        if self.before < Over::FEW {
            return r.step(p);
        }
        (self.before, self.passed, r.pass.after) = (0, 0, Pass::FEW);
        let t = &r.ix.tree;
        match r.back {
            true if self.to[..] <= *key => t.seek_back(&self.to),
            false if self.to[..] > *key => t.seek(&self.to),
            _ => r.step(p),
        }
    }
}

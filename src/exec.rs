//! Runs queries: cursors over a plan, and the writes that start from a query.
use crate::bson::*;
use crate::collation;
use crate::err::*;
use crate::expr;
use crate::index::{Index, NO_RID};
use crate::log::Log;
use crate::plan::{self, Access, Choice, Plan, Want};
use crate::project::Proj;
use crate::query::{M, Path};
use crate::state::{self, Setting};
use crate::store::{Coll, Data, Db};
use crate::work;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::Instant;

/// Limits and counters of the command being run.
pub struct Run {
    pub deadline: Option<Instant>,
    /// Documents a network thread may look at before the command moves to the pool.
    pub budget: i64,
    /// A write has happened: the command can no longer start over elsewhere.
    /// Documents changed so far. Once there are any, the command cannot start over.
    pub changes: u64,
    pub killed: Option<Arc<AtomicBool>>,
    /// Set when the client has left. Only reading stops for that.
    pub gone: Option<Arc<AtomicBool>>,
    pub docs: u64,
    pub keys: u64,
    pub plan: String,
    pub plan_detail: Option<Plan>,
    /// Query settings that hold for the command.
    pub settings: Option<Arc<Setting>>,
    /// Did an index filter decide on the plan?
    pub filtered: bool,
    /// Why the command may not write, if it may not.
    pub blocked: Option<Box<str>>,
}
impl Default for Run {
    fn default() -> Run {
        Run { deadline: None, budget: i64::MAX, changes: 0, killed: None, gone: None, docs: 0, keys: 0, plan: String::new(), plan_detail: None, settings: None, filtered: false, blocked: None }
    }
}
impl Run {
    pub fn tick(&mut self, looked: i64) -> Res<()> {
        self.budget -= looked;
        if self.budget < 0 && self.changes == 0 {
            return err(OFFLOAD, "");
        }
        if self.deadline.is_some_and(|d| Instant::now() >= d) {
            return err(TIMEOUT, "operation exceeded time limit");
        }
        if self.killed.iter().chain(&self.gone).any(|k| k.load(Relaxed)) {
            return err(INTERRUPTED, "operation was interrupted");
        }
        Ok(())
    }
    /// Is this already a pool thread? Its budget starts at the largest number and never gets near zero.
    fn pooled(&self) -> bool {
        self.budget > i64::MAX / 2
    }
    /// For work that is always too long for a network thread.
    pub fn heavy(&mut self) -> Res<()> {
        self.tick(if self.pooled() { 0 } else { self.budget + 1 })
    }
    /// May the command write to this collection?
    pub fn free(&self, ns: &str) -> Res<()> {
        match &self.blocked {
            Some(why) if state::blocked(ns) => err(371, &**why),
            _ => Ok(()),
        }
    }
    fn saw(&mut self, p: &Plan) {
        if self.plan.is_empty() || self.plan == "IDHACK" {
            self.plan = p.access.summary();
        }
        self.plan_detail = Some(p.clone());
    }
}

pub struct Query {
    pub filter: M,
    pub sort: Vec<(Path, bool)>,
    pub skip: i64,
    pub limit: i64,            // 0: none
    pub hint: Option<Vec<u8>>, // {"": hint}
    /// Fields read by the caller, for index-only answers.
    pub fields: Option<Vec<String>>,
    /// The projection, while there are index filters.
    pub proj: Option<Vec<u8>>,
    /// Answers from an index alone show missing fields as null, as MongoDB's do.
    pub nulls: bool,
    /// Gives the index keys that were met in place of the documents.
    pub keys: bool,
    /// find's min and max; either may be empty.
    pub bounds: Option<Box<[Vec<u8>; 2]>>,
}
impl Default for Query {
    fn default() -> Query {
        Query { filter: M::True, sort: vec![], skip: 0, limit: 0, hint: None, fields: None, proj: None, nulls: false, keys: false, bounds: None }
    }
}

/// Where a plan has got to.
#[derive(Default)]
struct At {
    n: usize,     // range, id or branch
    key: Vec<u8>, // last key read in it
    rid: u32,     // next record of a scan
    begun: bool,
}
pub struct Scan {
    access: Vec<Access>,
    branch: usize,
    at: At,
    /// Documents already given, when a plan can meet one twice.
    seen: Option<HashSet<u32>>,
    done: bool,
    nulls: bool,
    keys: bool,
}
const CHUNK: i64 = 512;

impl Scan {
    fn new(a: Access, q: &Query) -> Scan {
        let seen = match &a {
            Access::Or(_) | Access::Index { dedup: true, .. } => Some(HashSet::new()),
            _ => None,
        };
        let access = if let Access::Or(v) = a { v } else { vec![a] };
        Scan { access, branch: 0, at: At::default(), seen, done: false, nulls: q.nulls, keys: q.keys }
    }
    /// Looks at up to CHUNK entries under one lock, passing each match on until f says stop.
    fn step(&mut self, d: &Data, log: &Log, m: &M, run: &mut Run, f: &mut dyn FnMut(u32, &[u8], &mut Run) -> Res<bool>) -> Res<bool> {
        let exact = m.has_expr(); // expressions can fail, and then the query does
        // costly filters and stages look at fewer documents per lock
        let mut left = CHUNK;
        let (nulls, keys) = (self.nulls, self.keys);
        let per = 1 + m.weight() as i64 / 64;
        let (from, mut paid) = (work::done(), 0);
        let mut buf = Vec::new();
        let mut fake = Vec::new();
        while left > 0 {
            let Some(a) = self.access.get(self.branch) else {
                self.done = true;
                return Ok(true);
            };
            let at = &mut self.at;
            let mut give = |rid: u32, doc: &[u8], run: &mut Run, seen: &mut Option<HashSet<u32>>, by: Option<(&Index, &[u8])>| -> Res<bool> {
                let hit = if exact { m.check(doc)? } else { m.matches(doc) };
                work::check()?;
                if !hit || seen.as_mut().is_some_and(|s| !s.insert(rid)) {
                    return Ok(true);
                }
                if keys {
                    return f(rid, &by.map_or(EMPTY.to_vec(), |(i, k)| i.def.values_of(doc, k).unwrap_or(EMPTY.to_vec())), run);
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
                    at.n += 1;
                    left -= per;
                    let e = id.el();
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
                Access::Scan { back } => {
                    if !at.begun {
                        at.begun = true;
                        at.rid = if *back { d.ids.loc.len() as u32 } else { 0 };
                    }
                    loop {
                        if *back && at.rid == 0 || !*back && at.rid as usize >= d.ids.loc.len() {
                            self.branch += 1;
                            *at = At::default();
                            break;
                        }
                        if left <= 0 {
                            return Ok(true);
                        }
                        if *back {
                            at.rid -= 1;
                        }
                        let rid = at.rid;
                        if !*back {
                            at.rid += 1;
                        }
                        let Some(off) = d.ids.off(rid) else {
                            left -= (rid % 16 == 0) as i64;
                            continue;
                        };
                        left -= per + (work::done() - from) / 4000 - paid;
                        paid = (work::done() - from) / 4000;
                        if let Some(o) = d.ids.off(if *back { rid.wrapping_sub(8) } else { rid.saturating_add(8) }) {
                            log.soon(o);
                        }
                        if off >> 20 != at.n as u64 {
                            // entering another megabyte of the log: have it read ahead
                            at.n = (off >> 20) as usize;
                            log.prefetch(off, 1 << 20);
                        }
                        run.docs += 1;
                        if !give(rid, log.rec(off).data, run, &mut self.seen, None)? {
                            return Ok(false);
                        }
                    }
                }
                Access::Index { name, ranges, back, covered, on_key, .. } => {
                    let Some(ix) = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name) else {
                        return err(KILLED, format!("query plan killed :: index '{name}' dropped"));
                    };
                    let Some((lo, hi)) = (if *back { ranges.len().checked_sub(at.n + 1).map(|i| &ranges[i]) } else { ranges.get(at.n) }) else {
                        self.branch += 1;
                        *at = At::default();
                        continue;
                    };
                    let t = &ix.tree;
                    let mut p = match (at.begun, *back) {
                        (false, false) => t.seek(lo),
                        (false, true) => t.seek_back(hi),
                        (true, false) => {
                            at.key.push(0); // just past the last key
                            t.seek(&at.key)
                        }
                        (true, true) => t.seek_back(&at.key),
                    };
                    at.begun = true;
                    // documents lie all over memory: have the next few on their way while looking at this one
                    const AHEAD: usize = 16;
                    let step = |p| if *back { t.prev(p) } else { t.next(p) };
                    let (mut ahead, mut coming, mut turn) = (p, [NO_RID; AHEAD], 0);
                    let mut look = |n: usize| {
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
                    if !*covered {
                        look(AHEAD - 1);
                    }
                    loop {
                        if !*covered {
                            look(1);
                        }
                        if !t.read(p, &mut buf) || (if *back { buf < *lo } else { buf >= *hi }) {
                            at.n += 1;
                            at.begun = false;
                            left -= 1;
                            break;
                        }
                        let rid = u32::from_be_bytes(buf[buf.len() - 4..].try_into().unwrap());
                        run.keys += 1;
                        left -= per + (work::done() - from) / 4000 - paid;
                        paid = (work::done() - from) / 4000;
                        let mut go = true;
                        if *covered || on_key.is_some() {
                            fake.clear();
                            let s = fake.begin();
                            let mut o = 0;
                            let mut id = None;
                            for (n, (path, desc)) in ix.def.key.iter().enumerate() {
                                let from = fake.len();
                                let Some((used, missing)) = ix.readable(n, nulls).and_then(|(num, missing)| Some((decode(&buf[o..], *desc, num, path.s.as_bytes(), &mut fake)?, missing))) else {
                                    // a value keys cannot give back arrived after planning
                                    return err(KILLED, "query plan killed :: the index no longer covers the query");
                                };
                                o += used;
                                if missing && !nulls && fake[from] == NULL {
                                    fake.truncate(from);
                                } else if path.s == "_id" && n > 0 {
                                    id = Some(from..fake.len());
                                }
                            }
                            if let Some(r) = id {
                                fake[s + 4..r.end].rotate_right(r.len()); // first, as in documents
                            }
                            fake.end(s);
                            if *covered {
                                go = give(rid, &fake, run, &mut self.seen, None)?;
                            }
                        }
                        if !*covered && on_key.as_ref().is_none_or(|m| m.matches(&fake)) {
                            run.docs += 1;
                            go = give(rid, d.doc(log, rid).unwrap(), run, &mut self.seen, Some((ix, &buf[..buf.len() - 4])))?;
                        }
                        if !go || left <= 0 {
                            std::mem::swap(&mut at.key, &mut buf);
                            return Ok(go);
                        }
                        p = step(p);
                    }
                }
                Access::Or(_) => unreachable!(),
            }
        }
        Ok(true)
    }
}

/// {_id: ..} of a document.
fn only_id(doc: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    get(doc, b"_id").iter().for_each(|e| o.el(e));
    o.end(at);
    o
}
/// The key by which a plan meets a document.
fn key_met(d: &Data, a: &[Access], doc: &[u8]) -> Vec<u8> {
    a.iter()
        .find_map(|a| match a {
            Access::Ids(_) => Some(only_id(doc)),
            Access::Index { name, ranges, .. } => {
                let i = d.idx.iter().chain(d.by_id.as_deref()).find(|i| i.def.name == *name)?;
                let k = i.keys(doc).ok()?.v.into_iter().find(|k| ranges.iter().any(|(lo, hi)| k >= lo && k < hi))?;
                i.def.values_of(doc, &k)
            }
            _ => None,
        })
        .unwrap_or(EMPTY.to_vec())
}
/// Is this a collection of the server itself, which notablescan leaves alone?
fn ours(ns: &str) -> bool {
    matches!(ns.split('.').next(), Some("admin" | "config" | "local"))
}
/// Does the filter ask for something of _id, which always has an index?
fn by_id(m: &M) -> bool {
    match m {
        M::Path(p, _) => p.s == "_id",
        M::And(v) => v.iter().any(by_id),
        _ => false,
    }
}
fn make_plan(db: &Db, c: &Coll, q: &Query, run: &mut Run) -> Res<Plan> {
    let mut only = state::allowed(c, q, run);
    loop {
        let d = c.look()?;
        let hint = q.hint.as_ref().and_then(|h| get(h, b""));
        let w = Want { filter: &q.filter, sort: &q.sort, limit: if q.limit > 0 { q.limit.saturating_add(q.skip) } else { 0 }, hint: hint.as_ref(), fields: q.fields.as_deref(), only: only.as_ref().map(|o| &o.0[..]), nulls: q.nulls, bounds: q.bounds.as_deref() };
        match plan::choose(&d, &w)? {
            // settings that no plan can follow are passed over
            Choice::Ready(p) if matches!(p.access, Access::Scan { .. }) && only.as_ref().is_some_and(|o| o.1 && !o.0.iter().any(|v| get(&v.b, b"$natural").is_some())) => only = None,
            Choice::Ready(p) => {
                if crate::params::NO_SCAN.load(Relaxed) && matches!(p.access, Access::Scan { .. }) && hint.is_none() && !matches!(&q.filter, M::True) && !by_id(&q.filter) && !ours(&c.ns) {
                    return err(291, format!("error processing query: ns={} planner returned error :: caused by :: No indexed plans available, and running with 'notablescan' 2", c.ns));
                }
                run.saw(&p);
                fn used(d: &Data, a: &Access) {
                    match a {
                        Access::Index { name, .. } => {
                            if let Some(i) = d.idx.iter().find(|i| i.def.name == *name) {
                                i.uses.fetch_add(1, Relaxed);
                            }
                        }
                        Access::Or(v) => v.iter().for_each(|a| used(d, a)),
                        _ => {}
                    }
                }
                used(&d, &p.access);
                return Ok(p);
            }
            Choice::NeedById => {
                drop(d);
                run.heavy()?;
                c.need_by_id(&db.log, &mut || run.tick(0))?;
            }
        }
    }
}
/// The bytes a sort compares.
pub fn sort_key(doc: &[u8], sort: &[(Path, bool)], o: &mut Vec<u8>) -> Res<()> {
    let root = El { t: DOC, key: b"", v: doc };
    if sort.len() > 1 {
        let (mut one, mut n) = (None, 0);
        for (p, _) in sort {
            if let Some(a) = first_array(root, &p.segs) {
                n += 1;
                if one.replace(a).is_some_and(|b| a != b) {
                    return bad("cannot sort with keys that are parallel arrays");
                }
            }
        }
        if n > 1 {
            // fields inside one array are compared item by item, together
            let k = crate::index::sort_keys(doc, sort)?;
            o.extend_from_slice(k.iter().min().map_or(&[][..], |k| k));
            return Ok(());
        }
    }
    for (p, desc) in sort {
        // arrays sort by their lowest item, or highest when descending
        let mut best: Option<Vec<u8>> = None;
        let mut add = |e: &El| {
            let mut k = vec![];
            encode(e, &mut k);
            if best.as_ref().is_none_or(|b| if *desc { k > *b } else { k < *b }) {
                best = Some(k);
            }
        };
        if let [s] = &p.segs[..] {
            match get(doc, s) {
                Some(e) if e.t == ARRAY => {
                    if is_empty(e.v) {
                        add(&El { t: UNDEF, key: b"", v: b"" });
                    }
                    iter(e.v).for_each(|x| add(&x));
                }
                Some(e) => {
                    encode_dir(&e, *desc, o);
                    continue;
                }
                None => add(&El::MISSING),
            }
        } else {
            values(&root, &p.segs, &mut add);
        }
        let k = best.unwrap_or(vec![5]);
        o.extend(k.iter().map(|b| if *desc { !b } else { *b }));
    }
    Ok(())
}
/// The array a path runs into first, by address.
fn first_array(mut e: El, segs: &[Box<[u8]>]) -> Option<*const u8> {
    for s in segs {
        if e.t != DOC {
            break;
        }
        e = get(e.v, s)?;
    }
    (e.t == ARRAY).then_some(e.v.as_ptr())
}
/// Values at a path the way index keys see them.
pub fn values(v: &El, segs: &[Box<[u8]>], f: &mut dyn FnMut(&El)) {
    match (segs.split_first(), v.t) {
        (None, ARRAY) => {
            if is_empty(v.v) {
                f(&El { t: UNDEF, key: b"", v: b"" });
            }
            iter(v.v).for_each(|x| f(&x))
        }
        (None, _) => f(v),
        (Some((s, rest)), DOC) => match get(v.v, s) {
            Some(e) => values(&e, rest, f),
            None => f(&El::MISSING),
        },
        (Some((s, rest)), ARRAY) => {
            if let Some(e) = crate::query::seg_index(s).and_then(|i| iter(v.v).nth(i)) {
                if rest.is_empty() {
                    return f(&e); // an array in an array counts as one value
                }
                return values(&e, rest, f);
            }
            let mut any = false;
            for x in iter(v.v) {
                any = true;
                if x.t == DOC { values(&x, segs, f) } else { f(&El::MISSING) }
            }
            if !any {
                f(&El::MISSING);
            }
        }
        _ => f(&El::MISSING),
    }
}

/// An open query. Holds no lock between batches.
pub struct Cursor {
    pub c: Arc<Coll>,
    pub q: Query,
    pub plan: Plan,
    scan: Scan,
    /// Set after a sort: records in order.
    list: Option<std::vec::IntoIter<u32>>,
    pub skip: i64,
    pub left: i64, // -1: no limit
    /// Whoever shows the documents is to add their record ids.
    pub rids: bool,
    pub done: bool,
}
const SORT_MEM: usize = 100 << 20;

impl Cursor {
    pub fn open(db: &Db, c: Arc<Coll>, q: Query, run: &mut Run) -> Res<Cursor> {
        let plan = make_plan(db, &c, &q, run)?;
        let mut cu = Cursor { scan: Scan::new(plan.access.clone(), &q), rids: false, skip: q.skip, left: if q.limit > 0 { q.limit } else { -1 }, c, q, plan, list: None, done: false };
        if !cu.plan.sorted {
            cu.sort(db, run)?;
        }
        Ok(cu)
    }
    fn gone(&self) -> bool {
        self.c.drop.load(Acquire)
    }
    fn sort(&mut self, db: &Db, run: &mut Run) -> Res<()> {
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) as usize } else { usize::MAX };
        let mut v: Vec<(Box<[u8]>, u32)> = vec![];
        let (mut mem, mut k, mut held) = (0, vec![], crate::work::Mem::default());
        let mut worst: Option<Box<[u8]>> = None;
        let Cursor { scan, q, c, .. } = self;
        while !scan.done {
            let d = c.look()?;
            let looked = run.docs + run.keys;
            scan.step(&d, &db.log, &q.filter, run, &mut |rid, doc, _| {
                k.clear();
                sort_key(doc, &q.sort, &mut k)?;
                if worst.as_ref().is_some_and(|w| k[..] > w[..]) {
                    return Ok(true);
                }
                mem += k.len() + 40;
                v.push((k[..].into(), rid));
                if top < 100_000 && v.len() > top * 2 + 256 {
                    v.select_nth_unstable(top);
                    v.truncate(top + 1);
                    worst = v.iter().max().map(|x| x.0.clone());
                    mem = v.iter().map(|x| x.0.len() + 40).sum();
                }
                if v.len() % 1024 == 0 {
                    held.set(mem)?;
                }
                if mem > SORT_MEM {
                    return err(292, "Sort exceeded memory limit of 104857600 bytes, but did not opt in to external sorting.");
                }
                Ok(true)
            })?;
            drop(d);
            run.tick((run.docs + run.keys - looked) as i64)?;
        }
        v.sort_unstable();
        v.truncate(top);
        self.list = Some(v.into_iter().map(|x| x.1).collect::<Vec<_>>().into_iter());
        Ok(())
    }
    /// Gives matching documents to f until it says stop or the query ends (then `done` is set).
    pub fn each(&mut self, db: &Db, run: &mut Run, f: &mut dyn FnMut(u32, &[u8]) -> Res<bool>) -> Res<()> {
        let mut go = true;
        while go && !self.done {
            if self.gone() {
                return err(KILLED, "query plan killed :: collection dropped");
            }
            let looked = run.docs + run.keys;
            let c = self.c.clone();
            let d = c.look()?;
            let Cursor { skip, left, q, scan, list, .. } = self;
            let mut take = |rid: u32, doc: &[u8], _: &mut Run| -> Res<bool> {
                if *skip > 0 {
                    *skip -= 1;
                    return Ok(true);
                }
                if *left > 0 {
                    *left -= 1;
                }
                Ok(f(rid, doc)? && *left != 0)
            };
            if let Some(l) = list {
                let mut n = 0;
                loop {
                    let Some(rid) = l.next() else {
                        self.done = true;
                        break;
                    };
                    if let Some(doc) = d.doc(&db.log, rid) {
                        work::spend(1)?;
                        run.docs += scan.access.iter().any(|a| matches!(a, Access::Index { covered: true, .. })) as u64;
                        let met = if q.keys { key_met(&d, &scan.access, doc) } else { vec![] };
                        if q.filter.matches(doc) && !take(rid, if q.keys { &met } else { doc }, run)? {
                            go = false;
                            break;
                        }
                    }
                    n += 1;
                    if n > CHUNK {
                        break;
                    }
                }
            } else {
                go = scan.step(&d, &db.log, &q.filter, run, &mut take)?;
                if go && scan.done {
                    self.done = true;
                }
            }
            if self.left == 0 {
                self.done = true;
            }
            drop(d);
            if !self.done {
                run.tick((run.docs + run.keys - looked) as i64)?;
            }
        }
        Ok(())
    }
}

/// The projected document (or the whole one) appended to o.
pub fn emit(doc: &[u8], p: &Option<Proj>, m: &M, o: &mut Vec<u8>) -> Res<()> {
    match p {
        None => o.extend_from_slice(doc),
        Some(p) => p.apply(doc, m, o)?,
    }
    Ok(())
}

pub fn count(db: &Db, c: &Arc<Coll>, q: Query, run: &mut Run) -> Res<i64> {
    // the index a hint names may leave documents out
    if matches!(q.filter, M::True) && q.hint.is_none() {
        let n = (c.look()?.ids.count as i64 - q.skip).max(0);
        return Ok(if q.limit > 0 { n.min(q.limit) } else { n });
    }
    let mut n = 0;
    let mut cu = Cursor::open(db, c.clone(), Query { fields: Some(vec![]), ..q }, run)?;
    cu.each(db, run, &mut |_, _| {
        n += 1;
        Ok(true)
    })?;
    Ok(n)
}

/// Finds the first match in order and changes it, all under one write lock.
/// `f` gets the locked data, the record and its document.
pub fn change_one<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, f: &mut dyn FnMut(&mut Data, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    // Straight to one document: the common case.
    if let Some(id) = single_id(&q.filter) {
        let mut d = c.change()?;
        if d.loose || !collation::same(d.rule, collation::current()) {
            drop(d);
            return change_first(db, c, q, run, f);
        }
        run.plan.clear();
        run.plan.push_str("IDHACK");
        check_live(c)?;
        run.keys += 1;
        let Some(rid) = d.find_id(&db.log, &id) else { return Ok(None) };
        run.docs += 1;
        let doc = d.doc(&db.log, rid).unwrap();
        if !matches!(q.filter, M::Path(..)) && !matches(&q.filter, doc)? {
            return Ok(None);
        }
        run.free(&c.ns)?;
        let r = f(&mut d, rid, doc)?;
        run.changes += 1;
        return Ok(Some(r));
    }
    change_first(db, c, q, run, f)
}
fn change_first<T>(db: &Db, c: &Arc<Coll>, q: &Query, run: &mut Run, f: &mut dyn FnMut(&mut Data, u32, &[u8]) -> Res<T>) -> Res<Option<T>> {
    loop {
        let q2 = Query { filter: q.filter.clone(), sort: q.sort.clone(), skip: q.skip, limit: 1, hint: q.hint.clone(), ..Default::default() };
        let mut cu = Cursor::open(db, c.clone(), q2, run)?;
        let mut hit = NO_RID;
        match cu.each(db, run, &mut |rid, _| {
            hit = rid;
            Ok(false)
        }) {
            Err(e) if e.code == KILLED => continue, // its index was dropped: plan again
            r => r?,
        };
        if hit == NO_RID {
            return Ok(None);
        }
        let mut d = c.change()?;
        check_live(c)?;
        // someone may have changed it between the locks: look again then
        let found = match d.doc(&db.log, hit) {
            Some(doc) if matches(&q.filter, doc)? => Some(doc),
            _ => None,
        };
        let Some(doc) = found else {
            drop(d);
            run.tick(1)?;
            continue;
        };
        run.free(&c.ns)?;
        let r = f(&mut d, hit, doc)?;
        run.changes += 1;
        return Ok(Some(r));
    }
}
fn matches(m: &M, doc: &[u8]) -> Res<bool> {
    let hit = m.matches(doc);
    work::check().map(|_| hit)
}
/// Refuses a collection that was dropped or renamed after it was looked up. Call with its lock held.
pub fn check_live(c: &Coll) -> Res<()> {
    if c.drop.load(Acquire) { err(MOVED, "the collection was dropped") } else { Ok(()) }
}
/// The command should look its collection up again.
pub const MOVED: i32 = -2;
/// An index or collection a query was using is gone.
pub const KILLED: i32 = 175;

/// The one _id a filter asks for.
pub fn single_id(m: &M) -> Option<El<'_>> {
    use crate::query::{Cmp, P};
    m.conjuncts().iter().find_map(|m| match m {
        M::Path(p, P::Cmp(Cmp::Eq, v)) if p.s == "_id" && !matches!(v.t, ARRAY | REGEX) => Some(v.el()),
        _ => None,
    })
}
/// Changes every match, a group of records per lock.
pub fn change_many(db: &Db, c: &Arc<Coll>, q: Query, run: &mut Run, f: &mut dyn FnMut(&mut Data, u32, &[u8]) -> Res<()>) -> Res<()> {
    let filter = q.filter.clone();
    // the full list first, so that documents an update moves in an index are not met again
    let mut rids = vec![];
    loop {
        let q2 = Query { filter: q.filter.clone(), sort: vec![], hint: q.hint.clone(), ..Default::default() };
        let mut cu = Cursor::open(db, c.clone(), q2, run)?;
        match cu.each(db, run, &mut |rid, _| {
            rids.push(rid);
            Ok(true)
        }) {
            Err(e) if e.code == KILLED => rids.clear(), // its index was dropped: plan again
            r => break r?,
        };
    }
    let mut left = &rids[..];
    while !left.is_empty() {
        let mut d = c.change()?;
        check_live(c)?;
        let (mut n, start) = (0, work::done());
        while n < left.len().min(64) && work::done() - start < 100_000 {
            let rid = left[n];
            n += 1;
            let Some(doc) = d.doc(&db.log, rid) else { continue };
            if !matches(&filter, doc)? {
                continue;
            }
            run.free(&c.ns)?;
            f(&mut d, rid, doc)?;
            run.changes += 1;
        }
        drop(d);
        left = &left[n..];
        run.tick(0)?;
    }
    Ok(())
}
/// Is there a match? Asked with the write lock held, before an upsert inserts.
pub fn exists_locked(db: &Db, c: &Coll, d: &Data, q: &Query, run: &mut Run) -> Res<bool> {
    let m = &q.filter;
    // through the same index: one with gaps would otherwise see less than this does, and the upsert would never end
    let hint = q.hint.as_ref().and_then(|h| get(h, b""));
    let only = state::allowed(c, q, run);
    let w = Want { filter: m, sort: &[], limit: 1, hint: hint.as_ref(), fields: None, only: only.as_ref().map(|o| &o.0[..]), nulls: false, bounds: None };
    let p = match plan::choose(d, &w)? {
        Choice::Ready(p) => p,
        Choice::NeedById => Plan { access: Access::Scan { back: false }, sorted: true },
    };
    let mut s = Scan::new(p.access, &Query::default());
    let mut hit = false;
    while !s.done && !hit {
        s.step(d, &db.log, m, run, &mut |_, _, _| {
            hit = true;
            Ok(false)
        })?;
    }
    Ok(hit)
}
pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}
pub fn begin(run: &mut Run, body: &[u8]) {
    collation::set(None);
    expr::set_now(now_ms());
    let ms = opt_int(body, "maxTimeMS", 0);
    limit(run, ms);
}
/// Gives the command this long from now on, if ms is not 0.
pub fn limit(run: &mut Run, ms: i64) {
    if ms > 0 {
        run.deadline = Some(Instant::now() + std::time::Duration::from_millis(ms.min(i32::MAX as i64) as u64));
    }
    work::begin(!run.pooled(), run.deadline, run.killed.iter().chain(&run.gone).cloned().collect());
}

//! An open query, from which documents are read in batches.
use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::document::{key_met, told};
use crate::engine::exec::find::matches;
use crate::engine::exec::near::Rings;
use crate::engine::exec::planning::{aim, make_plan};
use crate::engine::exec::query::Query;
use crate::engine::exec::random::Lot;
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::{At, CHUNK, Leap, MANY, Scan, like_key};
use crate::engine::join::Join;
use crate::engine::plan::{self, Access, Plan};
use crate::language::query::M;
use crate::storage::cols::{self, Reads};
use crate::storage::mvcc::Seen;
use crate::storage::spec::Kind;
use crate::storage::store::{Coll, Db};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// An open query. Holds no lock between batches.
pub struct Cursor {
    pub c: Arc<Coll>,
    pub q: Query,
    pub plan: Plan,
    /// The query's filter with quick tests first, where that is another order.
    pub(super) quick: Option<Box<M>>,
    pub(super) scan: Scan,
    /// A $near that has not looked at all of its index yet.
    pub(super) rings: Option<Box<Rings>>,
    /// Set after a sort: records in order.
    pub(super) list: Option<std::vec::IntoIter<u32>>,
    /// After those of the list the scan goes on.
    pub(super) more: bool,
    /// What reads the rest in less time, once so many more keys of the index that gives the order have been looked at.
    pub(super) rest: Option<Box<(Access, i64)>>,
    /// The collection's state while it was sorted: until it changes, the records are known to match.
    pub(super) ver: Option<u64>,
    pub skip: i64,
    pub left: i64, // -1: no limit
    /// Whoever shows the documents is to add their record ids.
    pub rids: bool,
    pub done: bool,
    /// How many documents the collection had when it was last read from, and their bytes.
    pub size: (usize, usize),
    /// It has looked whether columns can help.
    /// Documents it has looked at, for how many of these it has asked for columns, and with how many it asks again.
    seen: u64,
    told: u64,
    pub(super) next: u64,
    /// Between batches the client has had to ask for more.
    resumed: bool,
    /// It gives a random part of the collection.
    lot: Option<Box<Lot>>,
}
/// Each query makes one, and glibc tidies all the memory freed before when it is asked for 1 KiB or more: that took a tenth of the time of
/// a short query. What few cursors need belongs in boxes of its own.
 const _: () = assert!(size_of::<Cursor>() <= 960);

impl Cursor {
    pub fn open(db: &Db, c: Arc<Coll>, q: Query, run: &mut Run) -> Res<Cursor> {
        Cursor::joined(db, c, q, run, None)
    }
    /// Gives all documents in the order of a scan. No plan is made for it.
    pub fn whole(c: Arc<Coll>) -> Cursor {
        let (q, access) = (Query::default(), Access::Scan { back: false });
        let plan = Plan::new(access.clone(), true);
        Cursor { quick: None, scan: Scan::new(access, &q), rids: false, skip: 0, left: -1, c, q, plan, rings: None, list: None, more: false, rest: None, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None }
    }
    /// Gives k random documents and maybe some more, each as likely as any other. None: all have to be read for that, or as good
    /// as all. Not in a snapshot, whose documents need not be those of now.
    pub fn some(c: &Arc<Coll>, k: usize, run: &mut Run) -> Res<Option<Cursor>> {
        if run.view.is_some() || k.saturating_mul(20) >= c.look()?.ids.count {
            return Ok(None);
        }
        let mut lot = Lot { lacks: k as i64, drawn: Default::default() };
        let Some(rids) = lot.draw(&*c.look()?) else { return Ok(None) };
        let mut cu = Cursor::whole(c.clone());
        cu.scan = Scan::new(Access::Records(rids), &cu.q);
        cu.lot = Some(Box::new(lot));
        run.saw(&cu.plan);
        Ok(Some(cu))
    }
    /// The query of a $lookup, which may know already where to look in place of a scan.
    pub fn joined(db: &Db, c: Arc<Coll>, mut q: Query, run: &mut Run, join: Option<&mut Join>) -> Res<Cursor> {
        aim(&c, &mut q.filter)?;
        let mut plan = make_plan(db, &c, &q, run)?;
        let only = join.map(|j| j.pick(db, &c, &q, &plan, run)).transpose()?.flatten();
        let mut scan = Scan::new(plan.access.clone(), &q);
        if let Some(v) = only {
            if !matches!(plan.access, Access::Scan { .. }) {
                plan = Plan { access: Access::Scan { back: false }, sorted: false, lead: None, ..plan };
            }
            (plan.other, scan) = (None, Scan::new(Access::Records(v), &q));
        }
        // not for documents by _id, which are few
        let quick = (!matches!(plan.access, Access::Ids(_)) && q.filter.waits()).then(|| {
            let mut m = q.filter.clone();
            m.quick_first();
            Box::new(m)
        });
        let mut cu = Cursor { quick, scan, rids: false, skip: q.skip, left: if q.limit > 0 { q.limit } else { -1 }, c, q, plan, rings: None, list: None, more: false, rest: None, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None };
        if let Some(other) = cu.plan.other.take() {
            cu.attempt(db, run, *other)?;
            if cu.list.is_some() {
                return Ok(cu);
            }
        }
        if cu.q.sort.is_empty() && run.view.is_some() && cu.q.filter.near().is_some() {
            cu.sort(db, run, None)?;
        } else if let Some(v) = &run.view {
            cu.order_seen(db, &v.clone(), run)?;
        } else if cu.plan.near.as_ref().is_some_and(|v| !v.is_empty()) {
            cu.rings = Rings::new(&cu.q, cu.plan.near.take().unwrap(), cu.plan.access.clone());
            cu.list = Some(vec![].into_iter());
        } else if !cu.plan.sorted || cu.q.sort.is_empty() && cu.q.filter.near().is_some() {
            let lead = cu.plan.lead.filter(|_| cu.q.limit > 0 && !cu.tells());
            if let (Some((_, down)), [Access::Index { back, .. }]) = (lead, &mut cu.scan.access[..]) {
                *back = down;
            }
            cu.sort(db, run, lead.map(|l| l.0))?;
        }
        Ok(cu)
    }
    /// Another one that finds the same, for another thread.
    pub fn again(&self) -> Cursor {
        let q = Query { filter: self.q.filter.clone(), ..Query::default() };
        Cursor { quick: self.quick.clone(), scan: Scan::new(Access::Scan { back: false }, &q), rids: false, skip: 0, left: -1, c: self.c.clone(), q, plan: self.plan.clone(), rings: None, list: None, more: false, rest: None, ver: None, done: false, size: (usize::MAX, usize::MAX), seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false, lot: None }
    }
    /// Another one like this one, which has read nothing yet. For one that broad() is true for, or that places() counts.
    pub fn anew(&self) -> Cursor {
        let mut c = self.again();
        c.q.nulls = self.q.nulls;
        c.scan = Scan::new(self.scan.access[0].clone(), &c.q);
        c
    }
    /// Has it read these places next, and then end. False: the collection ends before them.
    pub fn only(&mut self, from: usize, to: usize) -> Res<bool> {
        if from >= self.c.look()?.ids.len() {
            return Ok(false);
        }
        let at = if from == 0 { At::default() } else { At { begun: true, rid: from as u32 - 1, ..At::default() } };
        (self.scan.at, self.scan.end, self.scan.branch, self.scan.done, self.done) = (at, to, 0, false, false);
        if let Some(c) = &mut self.scan.cols {
            c.picked.list.clear();
        }
        self.scan.settle();
        Ok(true)
    }
    /// How many places there are to look at, if it is going to read a whole collection in the order of the records and nothing
    /// else: then parts of it can be read at the same time, see `only`.
    pub fn places(&self, run: &Run) -> Res<Option<usize>> {
        let Cursor { scan, list, rings, skip, left, rids, .. } = self;
        let plain = matches!(scan.access[..], [Access::Scan { back: false }]) && list.is_none() && rings.is_none() && !scan.tail && !scan.keys && !scan.sorts;
        let fresh = !scan.at.begun && !matches!(scan.access[..], [Access::Records(_)]) && scan.branch == 0 && !scan.done && !self.done;
        let all = *skip == 0 && *left == -1 && !rids && !self.tells();
        if plain && fresh && all && run.view.is_none() && self.c.capped.is_none() { Ok(Some(self.c.look()?.ids.len())) } else { Ok(None) }
    }
    /// Does it find all that is asked for in the keys of an index, where a missing field is null?
    pub fn fills(&self) -> bool {
        self.q.nulls && matches!(self.scan.access[..], [Access::Index { covered: true, .. }])
    }
    /// Stays open at the end, for the documents that come later. An empty collection has no end to wait at.
    pub fn follow(&mut self) -> Res<()> {
        let ids = &self.c.look()?.ids;
        if self.c.capped.is_none() {
            return bad(format!("error processing query: ns={} tailable cursor requested on non capped collection", self.c.ns));
        }
        self.scan.tail = ids.count > 0;
        Ok(())
    }
    pub fn follows(&self) -> bool {
        self.scan.tail
    }
    /// The collection and the version of its data that a cursor which waits for more has come to.
    pub fn stands(&self) -> Option<(Arc<Coll>, u64)> {
        self.scan.tail.then(|| Some((self.c.clone(), self.c.version()?))).flatten()
    }
    pub(super) fn gone(&self, run: &Run) -> bool {
        // a snapshot from before the drop goes on
        self.c.drop.load(Acquire) && run.view.as_ref().is_none_or(|v| v.snap.ts >= self.c.gone.load(Acquire))
    }
    /// Asks for nothing but the first document for each value of a field, or the first and the last, of those that follow one
    /// another in the index. It may give more. Only where it leaves out no error, and no document in place of another.
    pub fn leap(&mut self, path: &str, last: bool, run: &mut Run) -> Res<()> {
        let Cursor { q, scan, .. } = self;
        let [Access::Index { name, dedup: false, .. }] = &scan.access[..] else { return Ok(()) };
        if run.view.is_some() || self.list.is_some() || self.skip > 0 || self.left >= 0 || scan.keys || q.asks != 0 || q.filter.has_expr() || !plan::filter_fields(&q.filter, &mut vec![]) {
            return Ok(());
        }
        let d = self.c.look()?;
        let Some(i) = d.ready().find(|i| i.def.name == *name) else { return Ok(()) };
        let Some(n) = i.def.key.iter().position(|(p, _)| p.s == path && !p.numbered()) else { return Ok(()) };
        if matches!(i.def.kind, Kind::Plain) && i.def.rule.is_none() && !i.multikey && !i.cut {
            scan.leap = Some(Leap { fields: n + 1, last, won: 0, lost: 0 });
            run.planned.summary = run.planned.summary.replacen("IXSCAN", "DISTINCT_SCAN", 1);
        }
        Ok(())
    }
    pub fn leaps(&self) -> bool {
        self.scan.leap.is_some()
    }
    /// Does `$meta` have anything to give for the documents this finds?
    pub fn tells(&self) -> bool {
        self.q.asks != 0 || self.q.filter.has_text()
    }
    /// Is to stay open until the client asks for more.
    pub fn rest(&mut self) {
        self.resumed = true;
        self.scan.settle();
    }
    /// Gives matching documents to f until it says stop or the query ends (then `done` is set).
    pub fn each(&mut self, db: &Db, run: &mut Run, f: &mut dyn FnMut(u32, &[u8]) -> Res<bool>) -> Res<()> {
        let mut go = true;
        let tell = self.tells();
        let mut before = run.count.docs;
        while go && !self.done && self.left != 0 {
            if self.list.is_none()
                && let Some(r) = self.rest.take_if(|r| r.1 <= 0)
            {
                self.sort_rest(db, run, r.0)?;
            }
            // many queries find what they want at once
            self.seen += run.count.docs - std::mem::replace(&mut before, run.count.docs);
            if self.seen >= self.next {
                let docs = (self.seen - std::mem::replace(&mut self.told, self.seen)) as usize;
                self.next = self.seen + self.seen / 8;
                self.aid(db, run, Reads::More { docs, make: !self.resumed })?;
                // where there is no processor to spare, it may be quicker to let the columns be finished first
                if run.pooled() && run.writes.changes == 0 && let Some(mut w) = run.columns.wish.take_if(|w| w.from < run.count.docs) {
                    let n = self.c.look()?.ids.len() as u64;
                    let done = run.count.docs - w.from;
                    w.wait(done, n.saturating_sub(self.seen) + done, run)?;
                    run.columns.wish = Some(w);
                    self.aid(db, run, Reads::More { docs: 0, make: !self.resumed })?;
                }
            }
            if self.gone(run) {
                if let Some(now) = db.catalog()?.colls.values().find(|c| c.uuid == self.c.uuid && c.ns != self.c.ns && c.db_name() == self.c.db_name()) {
                    return err(QUERY_PLAN_KILLED, format!("collection renamed from '{}' to '{}'. UUID {}", self.c.ns, now.ns, crate::storage::options::shown_uuid(&now.uuid)));
                }
                return err(QUERY_PLAN_KILLED, format!("collection dropped. UUID {}", crate::storage::options::shown_uuid(&self.c.uuid)));
            }
            let mut looked = run.count.docs + run.count.keys;
            let c = self.c.clone();
            let d = c.look()?;
            if self.skip > 0 && self.list.is_none() && run.view.is_none() && let Some((keys, cost)) = self.scan.pass_over(&d, &self.q.filter, &mut self.skip) {
                drop(d);
                run.count.keys += keys;
                looked += keys - cost;
                run.tick((run.count.docs + run.count.keys - looked) as i64)?;
                continue;
            }
            let Cursor { skip, left, q, quick, scan, list, ver, size, .. } = self;
            let m = quick.as_deref().unwrap_or(&q.filter);
            *size = (d.ids.count, d.bytes as usize);
            let same = *ver == Some(d.ver);
            let index = (q.asks & crate::language::meta::INDEX != 0 && q.filter.near().is_none()).then(|| scan.access.clone());
            let (q, met) = (&*q, index.as_ref().map(|a| (&*d, &a[..])));
            let most = if *left > 0 { left.saturating_add(*skip).min(MANY as i64) as usize } else { MANY };
            // `shown`: what the caller gets of the document
            let mut take = |rid: u32, doc: &[u8], shown: &[u8], run: &mut Run| -> Res<bool> {
                if *skip > 0 {
                    *skip -= 1;
                    return Ok(true);
                }
                if *left > 0 {
                    *left -= 1;
                }
                if let Some(l) = &mut self.lot {
                    l.lacks -= 1;
                }
                let more = if tell { crate::language::meta::with(told(q, met, run.score, rid, doc)?, || f(rid, shown))? } else { f(rid, shown)? };
                Ok(more && *left != 0)
            };
            if let Some(l) = list {
                let mut n = 0;
                let view = run.view.clone();
                let over = view.as_ref().and_then(|v| v.txn.as_ref()?.over(c.id));
                let doc_of = |rid| match &view {
                    None => d.doc(&db.log, rid),
                    Some(v) => Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.doc(rid),
                };
                loop {
                    scan.ahead = MANY;
                    if view.is_none() && Scan::lacks(&mut scan.ahead, &mut scan.tries, &d, &db.log, l.as_slice().iter().copied().take(most), run) {
                        break;
                    }
                    let Some(rid) = l.next() else {
                        if std::mem::take(&mut self.more) {
                            *list = None;
                            break;
                        }
                        let Some(r) = &mut self.rings else {
                            self.done = true;
                            break;
                        };
                        match r.more(&c, &d, &db.log, q, run)? {
                            None => self.rings = None,
                            Some(v) => {
                                *l = v.into_iter();
                                *ver = r.ver.flatten();
                            }
                        }
                        break;
                    };
                    if let Some(doc) = doc_of(rid) {
                        work::spend(1)?;
                        let met = if q.keys { key_met(&d, q, &scan.access, doc) } else { vec![] };
                        run.score = scan.hits.as_ref().and_then(|h| h.score(rid));
                        let shown = if q.keys { met.into() } else { like_key(&d, &scan.access, q.nulls, doc) };
                        if (same || matches(scan.again(&d, run, m), doc)?) && !take(rid, doc, &shown, run)? {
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
                scan.dry = false;
                let keys = run.count.keys;
                go = scan.step(&c, &d, &db.log, m, run, &mut |rid, doc, run| take(rid, doc, doc, run))? && !scan.dry;
                self.rest.iter_mut().for_each(|r| r.1 -= (run.count.keys - keys) as i64);
                if go && scan.done {
                    self.done = true;
                    // too many were removed before their turn
                    if let Some(lot) = self.lot.as_mut().filter(|l| l.lacks > 0)
                        && let Some(more) = lot.draw(&d).or_else(|| lot.rest(&d))
                    {
                        self.done = false;
                        *scan = Scan::new(Access::Records(more), q);
                    }
                }
            }
            if self.left == 0 {
                self.done = !self.scan.tail; // that cursor stays, though it gives nothing more
                go = false;
            }
            drop(d);
            if !self.done {
                run.tick((run.count.docs + run.count.keys - looked) as i64)?;
            }
        }
        Ok(())
    }
}

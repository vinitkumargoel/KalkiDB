//! An open query, from which documents are read in batches.
use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::document::{key_met, told};
use crate::engine::exec::later::Later;
use crate::engine::exec::find::matches;
use crate::engine::exec::near::Rings;
use crate::engine::exec::planning::{aim, make_plan};
use crate::engine::exec::query::Query;
use crate::engine::exec::random::Lot;
use crate::engine::exec::ranks::Ranks;
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::{At, CHUNK, Leap, MANY, Scan, like_key};
use crate::engine::join::Join;
use crate::engine::plan::{self, Access, Plan};
use crate::language::meta;
use crate::language::query::M;
use crate::storage::cols::{self, Reads};
use crate::storage::earlier::Was;
use crate::storage::log::Log;
use crate::storage::mvcc::Seen;
use crate::storage::options::shown_uuid;
use crate::storage::spec::Kind;
use crate::storage::store::{Coll, Data, Db};
use std::sync::Arc;

/// An open query. Holds no lock between batches.
pub struct Cursor {
    pub c: Arc<Coll>,
    pub q: Query,
    pub plan: Plan,
    /// The query's filter with quick tests first, where that is another order.
    pub(super) quick: Option<Box<M>>,
    pub(super) scan: Scan,
    pub(super) order: Order,
    pub skip: i64,
    pub left: i64, // -1: no limit
    /// Whoever shows the documents is to add their record ids.
    pub rids: bool,
    pub done: bool,
    /// How many documents the collection had when it was last read from, and their bytes.
    pub size: (usize, usize),
    pace: Pace,
    /// What it gives is stored elsewhere, see work::Careful.
    careful: bool,
    /// It gives a random part of the collection.
    lot: Option<Box<Lot>>,
    /// Its documents are tested or used when the collection is no longer locked.
    pub(super) later: Option<Box<Later>>,
}
/// What a sort has left to a cursor, and what a $near adds to while it is read.
#[derive(Default)]
pub(super) struct Order {
    /// Records in order. None: they come as the scan finds them.
    pub(super) list: Option<Ranks>,
    /// After those of the list the scan goes on.
    pub(super) more: bool,
    /// What reads the rest in less time, once so many more keys of the index that gives the order have been looked at.
    pub(super) rest: Option<Box<(Access, i64)>>,
    /// Something was found that did not match any more when its turn came.
    pub(super) passed: bool,
    /// A $near that has not looked at all of its index yet.
    pub(super) rings: Option<Box<Rings>>,
}
/// When to ask for columns.
struct Pace {
    /// Documents it has looked at, for how many of these it has asked, and with how many it asks again.
    seen: u64,
    told: u64,
    next: u64,
    /// Between batches the client has had to ask for more.
    resumed: bool,
}
/// Each query makes one, and glibc tidies all the memory freed before when it is asked for 1 KiB or more: that took a tenth of the time of
/// a short query. What few cursors need belongs in boxes of its own.
const _: () = assert!(size_of::<Cursor>() <= 960);

impl Cursor {
    /// One that gives all that this way leads to.
    fn new(c: Arc<Coll>, q: Query, plan: Plan, scan: Scan) -> Cursor {
        let pace = Pace { seen: 0, told: 0, next: cols::LEAST as u64 / 4, resumed: false };
        Cursor { c, q, plan, quick: None, scan, order: Order::default(), skip: 0, left: -1, rids: false, done: false, size: (usize::MAX, usize::MAX), pace, careful: work::careful(), lot: None, later: None }
    }
    pub fn open(db: &Db, c: Arc<Coll>, q: Query, run: &mut Run) -> Res<Cursor> {
        Cursor::joined(db, c, q, run, None)
    }
    /// Gives all documents in the order of a scan. No plan is made for it.
    pub fn over_all(c: Arc<Coll>) -> Cursor {
        let (q, access) = (Query::default(), Access::Scan { back: false });
        let plan = Plan::new(access.clone(), true);
        let scan = Scan::new(access, &q);
        Cursor::new(c, q, plan, scan)
    }
    /// Gives k random documents and maybe some more, each as likely as any other. None: all have to be read for that, or as good
    /// as all. Not in a snapshot, whose documents need not be those of now.
    pub fn sample(c: &Arc<Coll>, k: usize, run: &mut Run) -> Res<Option<Cursor>> {
        if run.view.is_some() || k.saturating_mul(20) >= c.look()?.ids.count {
            return Ok(None);
        }
        let mut lot = Lot { lacks: k as i64, drawn: Default::default() };
        let Some(rids) = lot.draw(&*c.look()?) else { return Ok(None) };
        let mut cu = Cursor::over_all(c.clone());
        cu.scan = Scan::new(Access::Records(rids), &cu.q);
        cu.lot = Some(Box::new(lot));
        run.saw(&cu.plan);
        Ok(Some(cu))
    }
    /// The query of a $lookup, which may know already where to look in place of a scan.
    pub fn joined(db: &Db, c: Arc<Coll>, mut q: Query, run: &mut Run, join: Option<&mut Join>) -> Res<Cursor> {
        aim(&c, &mut q.filter)?;
        let mut all = false;
        let later = Later::of(&mut q, &c, &mut all)?;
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
        let quick = if all { Some(Box::new(M::True)) } else { quick };
        let (skip, left) = (q.skip, if q.limit > 0 { q.limit } else { -1 });
        let mut cu = Cursor { quick, skip, left, later, ..Cursor::new(c, q, plan, scan) };
        if let Some(other) = cu.plan.other.take() {
            cu.attempt(db, run, *other)?;
            if cu.order.list.is_some() {
                return Ok(cu);
            }
        }
        if cu.q.sort.is_empty() && run.view.is_some() && cu.q.filter.near().is_some() {
            cu.sort(db, run, None)?;
        } else if let Some(v) = &run.view {
            cu.order_seen(db, &v.clone(), run)?;
        } else if cu.plan.near.as_ref().is_some_and(|v| !v.is_empty()) {
            cu.order.rings = Rings::new(&cu.q, cu.plan.near.take().unwrap(), cu.plan.access.clone());
            cu.order.list = Some(Ranks::none());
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
        let scan = Scan::new(Access::Scan { back: false }, &q);
        Cursor { quick: self.quick.clone(), ..Cursor::new(self.c.clone(), q, self.plan.clone(), scan) }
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
    /// else: then parts of it can be read at the same time, see `only`. For a snapshot only while it is what there is now, so
    /// whoever reads the newest versions on the strength of this asks outdated() again under each lock.
    pub fn places(&self, run: &Run) -> Res<Option<usize>> {
        let Cursor { scan, order: Order { list, rings, .. }, skip, left, rids, .. } = self;
        let plain = self.later.is_none() && matches!(scan.access[..], [Access::Scan { back: false }]) && list.is_none() && rings.is_none() && !scan.tail && !scan.keys && !scan.sorts;
        let fresh = !scan.at.begun && !matches!(scan.access[..], [Access::Records(_)]) && scan.branch == 0 && !scan.done && !self.done;
        let all = *skip == 0 && *left == -1 && !rids && !self.tells();
        if !plain || !fresh || !all || self.c.capped.is_some() {
            return Ok(None);
        }
        let d = self.c.look()?;
        Ok((!self.outdated(&d, run)).then(|| d.ids.len()))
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
        self.c.is_dropped() && run.view.as_ref().is_none_or(|v| v.snap.ts >= self.c.gone())
    }
    /// Are the newest versions, which indexes and columns tell of, not what it is to read? In a snapshot that is so once others have
    /// written, and in a transaction once it has itself. To be asked again under each lock: what was read before stays right.
    pub(super) fn outdated(&self, d: &Data, run: &Run) -> bool {
        self.gone(run) || run.view.as_ref().is_some_and(|v| !v.is_now(&self.c, d))
    }
    /// Asks for nothing but the first document for each value of a field, or the first and the last, of those that follow one
    /// another in the index. It may give more. Only where it leaves out no error, and no document in place of another.
    pub fn leap(&mut self, path: &str, last: bool, run: &mut Run) -> Res<()> {
        let Cursor { q, scan, .. } = self;
        let [Access::Index { name, dedup: false, .. }] = &scan.access[..] else { return Ok(()) };
        if run.view.is_some() || self.later.is_some() || self.order.list.is_some() || self.skip > 0 || self.left >= 0 || scan.keys || q.asks != 0 || q.filter.has_expr() || !plan::filter_fields(&q.filter, &mut vec![]) {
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
    /// Did it leave out something that it had found, as others have changed it since? Then there may be more than it gave.
    pub(super) fn passed(&self) -> bool {
        self.order.passed
    }
    /// Is to stay open until the client asks for more.
    pub fn rest(&mut self) {
        self.pace.resumed = true;
        self.scan.settle();
    }
    /// Asks for columns, as so many documents have been looked at that they may help with the rest.
    #[cold]
    fn ask_columns(&mut self, db: &Db, run: &mut Run) -> Res<()> {
        let Pace { seen, told, resumed, .. } = self.pace;
        (self.pace.told, self.pace.next) = (seen, seen + seen / 8);
        self.aid(db, run, Reads::More { docs: (seen - told) as usize, make: !resumed })?;
        // where there is no processor to spare, it may be quicker to let the columns be finished first
        if run.pooled() && run.writes.changes == 0 && let Some(mut w) = run.columns.wish.take_if(|w| w.from < run.count.docs) {
            let n = self.c.look()?.ids.len() as u64;
            let done = run.count.docs - w.from;
            w.wait(done, n.saturating_sub(seen) + done, run)?;
            run.columns.wish = Some(w);
            self.aid(db, run, Reads::More { docs: 0, make: !resumed })?;
        }
        Ok(())
    }
    /// Columns are no help any more.
    pub(super) fn stop_asking(&mut self) {
        self.pace.next = u64::MAX;
    }
    /// Goes on in the collection that has the documents now, if this one has been given other limits.
    pub fn move_on(&mut self) {
        while let Some(c) = self.c.heir() {
            self.c = c;
        }
    }
    /// Fails if the collection was dropped, or got another name.
    #[inline(always)]
    fn check_there(&self, db: &Db, run: &Run) -> Res<()> {
        if !self.gone(run) {
            return Ok(());
        }
        let uuid = shown_uuid(&self.c.uuid);
        if let Some(now) = db.catalog()?.colls.values().find(|c| c.uuid == self.c.uuid && c.ns != self.c.ns && c.db_name() == self.c.db_name()) {
            return err(QUERY_PLAN_KILLED, format!("collection renamed from '{}' to '{}'. UUID {uuid}", self.c.ns, now.ns));
        }
        err(QUERY_PLAN_KILLED, format!("collection dropped. UUID {uuid}"))
    }
    pub(super) fn as_begun(&self) -> work::Careful {
        work::Careful::is(self.careful)
    }
    /// Gives matching documents to f until it says stop or the query ends (then `done` is set), with the collection locked while f looks at
    /// one. See `each`.
    pub(super) fn each_locked(&mut self, db: &Db, run: &mut Run, f: &mut dyn FnMut(u32, &[u8]) -> Res<bool>) -> Res<()> {
        let _as_begun = self.as_begun();
        self.move_on();
        let mut go = true;
        let tell = self.tells();
        let mut before = run.count.docs;
        while go && !self.done && self.left != 0 {
            if self.order.list.is_none()
                && let Some(r) = self.order.rest.take_if(|r| r.1 <= 0)
            {
                self.sort_rest(db, run, r.0)?;
            }
            // many queries find what they want at once
            self.pace.seen += run.count.docs - std::mem::replace(&mut before, run.count.docs);
            if self.pace.seen >= self.pace.next {
                self.ask_columns(db, run)?;
            }
            self.move_on();
            self.check_there(db, run)?;
            let looked = run.count.docs + run.count.keys;
            let c = self.c.clone();
            let d = c.look()?;
            if self.skip > 0 && self.order.list.is_none() && run.view.is_none() && let Some((keys, cost)) = self.scan.pass_over(&d, &self.q.filter, &mut self.skip) {
                drop(d);
                run.count.keys += keys;
                run.tick(cost as i64)?;
                continue;
            }
            let Cursor { q, quick, scan, order, skip, left, size, lot, done, .. } = self;
            let q = &*q;
            *size = (d.ids.count, d.bytes as usize);
            let met = (q.asks & meta::INDEX != 0 && q.filter.near().is_none()).then(|| scan.access.clone());
            let on = On { c: &c, d: &d, log: &db.log, q, m: quick.as_deref().unwrap_or(&q.filter) };
            let mut give = Give { on: &on, skip, left, lot: lot.as_deref_mut(), tell, met: met.as_deref(), f };
            (go, *done) = if order.list.is_some() { order.read(scan, &on, run, &mut give)? } else { read_scan(scan, order, &on, run, &mut give)? };
            if self.left == 0 {
                self.done = !self.scan.tail; // that cursor stays, though it gives nothing more
                go = false;
            }
            drop(d);
            if self.done {
                self.order.list.iter_mut().for_each(Ranks::end);
            } else {
                run.tick((run.count.docs + run.count.keys - looked) as i64)?;
            }
        }
        Ok(())
    }
}
/// What a batch is read from, while the collection is locked for it.
struct On<'a> {
    c: &'a Coll,
    d: &'a Data,
    log: &'a Log,
    q: &'a Query,
    /// The filter, as quick as it can be tested.
    m: &'a M,
}
/// Passes on what a cursor finds, but for what it skips, up to its limit.
struct Give<'a> {
    on: &'a On<'a>,
    skip: &'a mut i64,
    left: &'a mut i64,
    lot: Option<&'a mut Lot>,
    /// `$meta` can ask about the documents.
    tell: bool,
    /// The ways that led to them, if it can ask for these.
    met: Option<&'a [Access]>,
    f: &'a mut dyn FnMut(u32, &[u8]) -> Res<bool>,
}
impl Give<'_> {
    /// `shown`: what the caller gets of the document. False: that is enough.
    #[inline(always)]
    fn give(&mut self, rid: u32, doc: &[u8], shown: &[u8], run: &mut Run) -> Res<bool> {
        if *self.skip > 0 {
            *self.skip -= 1;
            return Ok(true);
        }
        if *self.left > 0 {
            *self.left -= 1;
        }
        if let Some(l) = &mut self.lot {
            l.lacks -= 1;
        }
        let more = if self.tell { meta::with(told(self.on.q, self.met.map(|a| (self.on.d, a)), run.score, rid, doc)?, || (self.f)(rid, shown))? } else { (self.f)(rid, shown)? };
        Ok(more && *self.left != 0)
    }
}
impl Order {
    /// Gives the next documents of the list. Whether to go on, and whether that was the end.
    fn read(&mut self, scan: &mut Scan, on: &On, run: &mut Run, give: &mut Give) -> Res<(bool, bool)> {
        let Some(l) = &mut self.list else { return Ok((true, false)) };
        let On { c, d, log, q, m } = *on;
        let most = if *give.left > 0 { give.left.saturating_add(*give.skip).min(MANY as i64) as usize } else { MANY };
        let view = run.view.clone();
        let over = view.as_ref().and_then(|v| v.txn.as_ref()?.over(c.id));
        for _ in 0..=CHUNK {
            scan.ahead = MANY;
            if view.is_none() && Scan::lacks(&mut scan.ahead, &mut scan.tries, d, log, l.ahead().iter().copied().take(most), run) {
                break;
            }
            let Some(found) = l.next() else {
                if std::mem::take(&mut self.more) {
                    self.list = None;
                    break;
                }
                let Some(r) = &mut self.rings else { return Ok((true, true)) };
                if !r.more(c, d, log, q, run, l)? {
                    self.rings = None;
                }
                break;
            };
            let rid = found.0;
            // as it was when it got its place, and then it is known to match
            let was = match &view {
                None => l.doc(d, log, found),
                Some(v) => Was::Lost(Seen { d, log, ts: v.snap.ts, over: over.as_deref() }.doc(rid)),
            };
            let (doc, known) = match &was {
                Was::Now(doc) => (Some(*doc), true),
                Was::Then(_) if l.live && !d.doc(log, rid).map_or(Ok(false), |now| matches(scan.again(d, run, m), now))? => (None, true),
                Was::Then(doc) => (Some(&doc[..]), true),
                Was::Lost(doc) => (*doc, false),
            };
            if let Some(doc) = doc {
                work::spend(1)?;
                let met = if q.keys { key_met(d, q, &scan.access, doc) } else { vec![] };
                run.score = scan.hits.as_ref().and_then(|h| h.score(rid));
                let shown = if q.keys { met.into() } else { like_key(d, &scan.access, q.nulls, doc) };
                if known || matches(scan.again(d, run, m), doc)? {
                    if !give.give(rid, doc, &shown, run)? {
                        return Ok((false, false));
                    }
                } else {
                    self.passed = true;
                }
            } else {
                self.passed = true;
            }
        }
        Ok((true, false))
    }
}
/// Gives documents as the scan finds them. Whether to go on, and whether that was the end.
fn read_scan(scan: &mut Scan, order: &mut Order, on: &On, run: &mut Run, give: &mut Give) -> Res<(bool, bool)> {
    scan.dry = false;
    let keys = run.count.keys;
    let go = scan.step(on.c, on.d, on.log, on.m, run, &mut |rid, doc, run| give.give(rid, doc, doc, run))? && !scan.dry;
    order.rest.iter_mut().for_each(|r| r.1 -= (run.count.keys - keys) as i64);
    if !go || !scan.done {
        return Ok((go, false));
    }
    // too many were removed before their turn
    if let Some(lot) = give.lot.as_mut().filter(|l| l.lacks > 0)
        && let Some(more) = lot.draw(on.d).or_else(|| lot.rest(on.d))
    {
        *scan = Scan::new(Access::Records(more), on.q);
        return Ok((go, false));
    }
    Ok((go, true))
}

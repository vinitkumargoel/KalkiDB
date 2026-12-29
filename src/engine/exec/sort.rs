//! Finding the order of a query's documents before the first is given.
use crate::base::err::*;
use crate::base::runs::{Runs, SORT_MEM};
use crate::engine::exec::cursor::Cursor;
use crate::engine::exec::document::told;
use crate::engine::exec::planning::used;
use crate::engine::exec::run::Run;
use crate::engine::exec::scan::{At, CHUNK, Scan};
use crate::engine::exec::sort_key::sort_key;
use crate::engine::plan::{self, Access};
use crate::storage::cols::{self, Reads};
use crate::storage::mvcc::{Seen, View};
use crate::storage::store::{Data, Db};

/// The records that can be among the first of a sort.
struct Narrow {
    /// Each with where its document was.
    list: Vec<(u32, u64)>,
    /// For each part of the collection where its records end in the list, and whether these are all that match there.
    ends: Vec<(usize, bool)>,
}
impl Narrow {
    /// Some may have been written meanwhile, so that they come later now, or don't match. But as long as a part has `top` others,
    /// none of its records that are not in the list can be among the first.
    fn holds(&self, d: &Data, top: usize) -> bool {
        let mut from = 0;
        self.ends.iter().all(|(to, all)| {
            let part = &self.list[std::mem::replace(&mut from, *to)..*to];
            *all || part.iter().filter(|(rid, off)| d.version(*rid) == Some(*off)).take(top).count() == top
        })
    }
}
impl Cursor {
    /// An index gives a snapshot in order only as long as no record differs from its newest version.
    pub(super) fn order_seen(&mut self, db: &Db, v: &View, run: &mut Run) -> Res<()> {
        let c = self.c.clone();
        let Some(Access::Index { name, back, .. }) = self.scan.access.first().filter(|_| self.scan.access.len() == 1) else {
            return if self.plan.sorted && (self.q.sort.is_empty() || matches!(self.scan.access[..], [Access::Scan { .. } | Access::Records(_)])) { Ok(()) } else { self.sort(db, run, None) };
        };
        let d = c.look()?;
        let over = v.txn.as_ref().and_then(|t| t.over(c.id));
        let clean = !Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }.any();
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) } else { i64::MAX };
        if self.q.sort.is_empty() && clean {
            return Ok(()); // no order was asked for, and until others write it is that of the index
        }
        if self.plan.sorted && clean && top <= 1000 {
            // the few that are asked for, all under this one lock
            let mut list = vec![];
            let Cursor { scan, q, quick, .. } = self;
            let m = quick.as_deref().unwrap_or(&q.filter);
            let mut go = true;
            while go && !scan.done {
                go = scan.walk(&d, &db.log, m, None, run, &mut |rid, _, _| {
                    list.push(rid);
                    Ok((list.len() as i64) < top)
                })?;
                run.tick(CHUNK)?;
            }
            self.list = Some(list.into_iter());
            return Ok(());
        }
        let asked = self.q.sort.clone();
        if asked.is_empty()
            && let Some(i) = d.index(name)
        {
            self.q.sort = i.def.key.iter().map(|(p, desc)| (p.clone(), *desc != *back)).collect();
        }
        drop(d);
        let r = self.sort(db, run, None);
        self.q.sort = asked;
        r
    }
    /// Looks for the first documents along the index that gives the order, and takes the other way if they do not come soon.
    #[cold]
    pub(super) fn attempt(&mut self, db: &Db, run: &mut Run, (other, most, lead): plan::Other) -> Res<()> {
        let c = self.c.clone();
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) } else { plan::FIRST } as usize;
        let (keys, docs, budget, first) = (run.count.keys, run.count.docs, run.limits.budget, self.plan.access.clone());
        let (mut list, mut go, mut same) = (vec![], true, true);
        while go && !self.scan.done && run.count.keys - keys < most as u64 {
            let d = c.look()?;
            if let Some(v) = &run.view {
                let over = v.txn.as_ref().and_then(|t| t.over(c.id));
                if self.q.limit <= 0 || (Seen { d: &d, log: &db.log, ts: v.snap.ts, over: over.as_deref() }).any() {
                    break; // the index need not keep to the order of the snapshot, so all of it would be read
                }
            }
            same &= self.ver.replace(d.ver).is_none_or(|v| v == d.ver);
            let looked = run.count.docs + run.count.keys;
            self.scan.most = CHUNK.min((most as u64 + keys - run.count.keys) as i64);
            go = self.scan.step(&c, &d, &db.log, self.quick.as_deref().unwrap_or(&self.q.filter), run, &mut |rid, _, _| {
                list.push(rid);
                Ok(list.len() < top)
            })?;
            drop(d);
            run.tick((run.count.docs + run.count.keys - looked) as i64)?;
        }
        if !same || run.view.is_some() {
            self.ver = None;
        }
        let found = !go || self.scan.done;
        let covered = matches!(first, Access::Index { covered: true, .. });
        if found && !covered && !self.q.keys {
            self.list = Some(list.into_iter());
            (self.more, self.scan.most) = (!self.scan.done && run.view.is_none(), CHUNK);
            // Whoever wants all of them does not need the whole index either. (An expression may fail on documents that only the index
            // comes by, and an index that stands in for documents shows missing fields in another way.)
            let bare = |a: &Access| !matches!(a, Access::Index { covered: true, .. });
            let same = bare(&other) && if let Access::Or(v) = &other { v.iter().all(bare) } else { true };
            if self.more && self.q.limit <= 0 && run.on_disk && same && !self.tells() && !self.q.filter.may_fail() && self.exact(&first)? {
                self.rest = Some(Box::new((other, most as i64 - (run.count.keys - keys) as i64)));
            }
        } else {
            // what was read in vain, or is read again for its keys, is not part of the plan
            (run.count.keys, run.count.docs, run.limits.budget, self.ver) = (keys, docs, budget, None);
            if !found {
                (self.plan.access, self.plan.sorted, self.plan.lead, self.plan.trimmed) = (other, false, lead, false);
                if run.planned.summary == first.summary() {
                    run.planned.summary.clear();
                }
            }
            self.scan = Scan::new(self.plan.access.clone(), &self.q);
        }
        run.saw(&self.plan);
        used(&*c.look()?, &self.plan.access);
        Ok(())
    }
    /// Does this index have one key at most for each document, with nothing cut off, so that keys alone tell the order?
    fn exact(&self, a: &Access) -> Res<bool> {
        let Access::Index { name, skip: 0, .. } = a else { return Ok(false) };
        let d = self.c.look()?;
        Ok(d.index(name).is_some_and(|i| !i.multikey && !i.cut && matches!(i.def.kind, crate::storage::spec::Kind::Plain)))
    }
    /// Has followed the index that gives the order for long enough: finds what is left in the other way and sorts it, by the keys
    /// that it has in that index. So the rest comes in the order in which the index would have given it.
    #[cold]
    pub(super) fn sort_rest(&mut self, db: &Db, run: &mut Run, other: Access) -> Res<()> {
        let [first @ Access::Index { name, back, .. }] = &self.scan.access[..] else { return Ok(()) };
        let (name, back, at) = (name.clone(), *back, &self.scan.at);
        // between two ranges there is no key to go on from, and what has changed since the index was read may need more care
        if self.scan.done || !at.begun || at.key.len() < 4 || !self.exact(first)? {
            return Ok(());
        }
        let mut from = at.key.clone();
        {
            let d = self.c.look()?;
            if d.index(&name).is_none_or(|i| i.born != at.born) {
                return Ok(());
            }
            if !at.again && !d.loose && d.by_id.as_deref().is_some_and(|i| i.def.name == name) {
                // see Scan::walk: a document that was stored again has another record id
                let n = from.len() - 4;
                from[n..].fill(if back { 0 } else { 255 });
            }
        }
        if run.planned.summary == first.summary() {
            run.planned.summary.clear();
        }
        (self.plan.access, self.plan.sorted, self.plan.lead, self.plan.trimmed) = (other, false, None, false);
        (self.scan, self.ver, self.more) = (Scan::new(self.plan.access.clone(), &self.q), None, false);
        run.saw(&self.plan);
        used(&*self.c.look()?, &self.plan.access);
        self.sort_all(db, run, None, Some((&name, back, &from)))
    }
    /// sort() where each range of an index has its documents in order: leaves a range as soon as the rest of it comes too late.
    /// False: it is not so, and nothing was read.
    fn sort_legs(&mut self, db: &Db, run: &mut Run) -> Res<bool> {
        let top = self.q.limit.saturating_add(self.q.skip);
        if self.q.limit <= 0 || top > plan::TRY {
            return Ok(false);
        }
        let Cursor { scan, q, quick, c, ver, .. } = self;
        let m = quick.as_deref().unwrap_or(&q.filter);
        // the first ones so far, the last of them on top; equal ones by their record, as sort() has them
        let mut first: std::collections::BinaryHeap<(Box<[u8]>, u32)> = Default::default();
        let (mut k, mut same, mut begun) = (vec![], true, false);
        let keys = std::mem::take(&mut scan.keys);
        while !scan.done {
            let d = c.look()?;
            let [Access::Index { name, ranges, skip: 0, back, dedup: false, .. }] = &mut scan.access[..] else { break };
            let ix = d.index(name).filter(|i| i.done());
            if !begun {
                let Some(b) = ix.and_then(|i| plan::legs(i, ranges, &q.sort)) else { break };
                (*back, begun) = (b, true);
            }
            // an array or a long key may have come since: then all is read
            let orderly = ix.is_some_and(|i| !i.multikey && !i.cut);
            same &= ver.replace(d.ver).is_none_or(|v| v == d.ver);
            let looked = run.count.docs + run.count.keys;
            loop {
                let more = scan.step(c, &d, &db.log, m, run, &mut |rid, doc, _| {
                    k.clear();
                    sort_key(doc, &q.sort, &mut k)?;
                    let last = first.peek().filter(|_| first.len() as i64 == top);
                    if last.is_some_and(|l| k[..] > l.0[..]) {
                        return Ok(!orderly);
                    }
                    // (a document that was changed meanwhile can be met again in another range)
                    if last.is_some_and(|l| (&k[..], rid) >= (&l.0[..], l.1)) || !same && first.iter().any(|x| x.1 == rid) {
                        return Ok(true);
                    }
                    if last.is_some() {
                        first.pop();
                    }
                    first.push((k[..].into(), rid));
                    Ok(true)
                })?;
                if more {
                    break;
                }
                // on to the next range
                (scan.at.n, scan.at.begun, scan.ahead) = (scan.at.n + 1, false, 4);
                if (run.count.docs + run.count.keys - looked) as i64 >= CHUNK {
                    break;
                }
            }
            drop(d);
            run.tick((run.count.docs + run.count.keys - looked) as i64)?;
        }
        scan.keys = keys;
        if begun {
            if !same {
                *ver = None;
            }
            run.count.sorts += 1;
            self.list = Some(first.into_sorted_vec().into_iter().map(|x| x.1).collect::<Vec<_>>().into_iter());
        }
        Ok(begun)
    }
    /// With `lead`, documents come in the order of that many of the first fields, so that not all need to be looked at.
    pub(super) fn sort(&mut self, db: &Db, run: &mut Run, lead: Option<usize>) -> Res<()> {
        if lead.is_none() && self.sort_legs(db, run)? {
            return Ok(());
        }
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) as usize } else { usize::MAX };
        if lead.is_none() && top < 100_000 && self.sort_by_columns(db, run, top)? {
            return Ok(());
        }
        self.sort_all(db, run, lead, None)
    }
    /// Before a sort: the records that can be among the first `top`, if columns tell which these are.
    fn narrow(&self, db: &Db, run: &mut Run, top: usize) -> Res<Option<Narrow>> {
        let [(first, down), rest @ ..] = &self.q.sort[..] else { return Ok(None) };
        let fresh = self.scans(run) && !self.scan.at.begun && matches!(self.scan.access[..], [Access::Scan { back: false }]) && !self.scan.keys;
        let n = self.c.look()?.ids.len();
        // with two arrays among the other fields there may be an error to report
        let unsure = rest.iter().filter(|(p, _)| p.s != "_id").count() > 1;
        if !fresh || unsure || cols::fickle(&self.q.filter) || cols::parted(&self.q.filter) || top > n / 8 || self.tells() || self.q.filter.near().is_some() {
            return Ok(None);
        }
        let mut names = vec![first.s.clone()];
        cols::fields(&self.q.filter, &mut names);
        if !cols::prepare(&self.c, db, &names, 1, Reads::All, run)? {
            return Ok(None);
        }
        // a few more, as some may be written before they are read
        let (mut found, looked, most) = (Narrow { list: vec![], ends: vec![] }, run.count.docs, top + top / 4 + 8);
        let done = self.over_columns(db, run, &names, &mut |p, part, run| {
            let Some((list, docs)) = cols::first(p, part, &first.s, *down, most, !rest.is_empty())? else { return Ok(false) };
            run.count.docs += docs - list.len() as u64;
            let all = list.len() < most;
            found.list.extend(list.into_iter().filter_map(|r| Some((r, p.off(r)?))));
            found.ends.push((found.list.len(), all));
            // each part gives as many
            Ok(found.list.len() <= n / 8)
        })?;
        if !done {
            run.count.docs = looked;
        }
        Ok(done.then_some(found))
    }
    /// The same where columns tell which documents come first. False: they can't.
    fn sort_by_columns(&mut self, db: &Db, run: &mut Run, top: usize) -> Res<bool> {
        for _ in 0..3 {
            let Some(some) = self.narrow(db, run, top)? else { break };
            let all = std::mem::replace(&mut self.scan.access, vec![Access::Records(some.list.iter().map(|x| x.0).collect())]);
            self.sort_all(db, run, None, None)?;
            let Scan { access, at, branch, done, seen, .. } = &mut self.scan;
            (*access, *at, *branch, *seen) = (all, At::default(), 0, None);
            if some.holds(&*self.c.look()?, top) {
                return Ok(true);
            }
            (*done, self.list) = (false, None);
            run.count.sorts -= 1;
        }
        Ok(false)
    }
    /// `along`: the order is that of the keys in this index, backwards or not, and only those that come after this one count.
    fn sort_all(&mut self, db: &Db, run: &mut Run, lead: Option<usize>, along: Option<(&str, bool, &[u8])>) -> Res<()> {
        let tell = self.tells() && self.q.sort.iter().any(|(p, _)| p.s.starts_with('\0'));
        let top = if self.q.limit > 0 { self.q.limit.saturating_add(self.q.skip) as usize } else { usize::MAX };
        let mut v: Vec<(Box<[u8]>, u32)> = vec![];
        let (mut mem, mut k, mut held) = (0, vec![], crate::base::work::Mem::default());
        let mut worst: Option<Box<[u8]>> = None;
        let room = |v: &Vec<(Box<[u8]>, u32)>| v.capacity() * std::mem::size_of::<(Box<[u8]>, u32)>();
        // what does not fit in memory goes to disk, sorted
        let (most, mut runs) = (crate::base::runs::share(), None);
        let spill = |runs: &mut Option<Runs>, v: &mut Vec<(Box<[u8]>, u32)>, size: usize| {
            v.sort_unstable();
            Runs::add(runs, &db.log, size, v.iter().map(|(k, rid)| (&k[..], *rid as u64, &[][..])))?;
            *v = vec![];
            Ok::<_, Err>(())
        };
        // columns that are still being made may tell sooner than the documents do
        let mut wish = match run.columns.wish.take() {
            Some(w) if lead.is_none() && along.is_none() => {
                let mut o = self.again();
                (o.q.sort, o.q.limit, o.q.skip) = (self.q.sort.clone(), self.q.limit, self.q.skip);
                Some((w, o, run.count.docs, run.count.keys, self.c.look()?.ids.len() as u64))
            }
            _ => None,
        };
        self.aid(db, run, Reads::All)?;
        self.next = u64::MAX;
        let Cursor { scan, q, quick, c, ver, .. } = self;
        let m = quick.as_deref().unwrap_or(&q.filter);
        let near = if q.sort.is_empty() { q.filter.near() } else { None };
        if run.on_disk {
            held.share();
        }
        let mut same = true;
        let keys = std::mem::take(&mut scan.keys); // the order is that of the documents
        let (mut met, mut edge, mut go) = (0, None, true);
        while go && !scan.done {
            if let Some((w, other, docs, keys, all)) = wish.as_mut().filter(|w| w.0.rings()) {
                let early = cols::early(run.count.docs - *docs, *all);
                if early {
                    w.wait(run.count.docs - *docs, *all, run)?;
                    if !w.came(&*c.look()?) {
                        continue;
                    }
                }
                let was = (run.count.docs, run.count.keys);
                if early {
                    (run.count.docs, run.count.keys) = (*docs, *keys);
                    if other.sort_by_columns(db, run, top)? {
                        (self.list, self.ver) = (other.list.take(), other.ver);
                        scan.done = true;
                        return Ok(());
                    }
                    (run.count.docs, run.count.keys) = was;
                }
                wish = None;
            }
            let d = c.look()?;
            same &= ver.replace(d.ver).is_none_or(|v| v == d.ver);
            let looked = run.count.docs + run.count.keys;
            let along = match along {
                None => None,
                Some((name, back, from)) => match d.index(name).filter(|i| i.done() && !i.multikey && !i.cut) {
                    None => return err(QUERY_PLAN_KILLED, format!("query plan killed :: index '{name}' dropped")),
                    Some(i) => Some((i, back, from)),
                },
            };
            go = scan.step(c, &d, &db.log, m, run, &mut |rid, doc, run| {
                k.clear();
                met += 1;
                if let Some(n) = lead.filter(|_| met >= top) {
                    // those after the last one wanted can only come before it while these fields are the same
                    sort_key(doc, &q.sort[..n], &mut k)?;
                    if edge.get_or_insert_with(|| k.clone()) != &k {
                        return Ok(false);
                    }
                    k.clear();
                }
                if let Some((i, back, from)) = along {
                    let Some(key) = i.keys(doc)?.v.pop() else { return Ok(true) };
                    k.extend_from_slice(&key);
                    k.extend_from_slice(&rid.to_be_bytes());
                    if if back { k[..] >= *from } else { k[..] <= *from } {
                        return Ok(true);
                    }
                    if back {
                        k.iter_mut().for_each(|b| *b = !*b);
                    }
                }
                match near {
                    _ if along.is_some() => {}
                    Some(n) => n.sort_key(doc, &mut k),
                    None if tell => crate::language::meta::with(told(q, None, run.score, rid, doc)?, || sort_key(doc, &q.sort, &mut k))?,
                    None => sort_key(doc, &q.sort, &mut k)?,
                }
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
                    held.set(mem.max(room(&v)))?;
                }
                if mem > SORT_MEM && !run.on_disk && near.is_none() {
                    return err(QUERY_EXCEEDED_MEMORY_LIMIT_NO_DISK_USE_ALLOWED, "Sort exceeded memory limit of 104857600 bytes, but did not opt in to external sorting.");
                }
                Ok(true)
            })?;
            drop(d);
            if run.on_disk {
                held.set(mem.max(room(&v)))?;
                if held.full(most) {
                    run.heavy()?;
                    spill(&mut runs, &mut v, mem)?;
                    mem = 0;
                    held.set(0)?;
                }
            }
            run.tick((run.count.docs + run.count.keys - looked) as i64)?;
        }
        scan.keys = keys;
        if !same {
            *ver = None;
        }
        run.count.sorts += 1;
        let list = if runs.is_some() {
            spill(&mut runs, &mut v, mem)?;
            drop(v);
            let (runs, mut list) = (runs.unwrap(), vec![]);
            run.count.spills += runs.count();
            // the list takes far less than the indexes do, so it must not fail either
            held = crate::base::work::Mem::default();
            held.share();
            runs.merge(&mut |rid, _| {
                list.push(rid as u32);
                if list.len() % 65536 == 0 {
                    held.set(list.len() * 4)?;
                }
                Ok(list.len() < top)
            })?;
            list
        } else {
            held.settle();
            v.sort_unstable();
            v.truncate(top);
            v.into_iter().map(|x| x.1).collect()
        };
        self.list = Some(list.into_iter());
        Ok(())
    }
}

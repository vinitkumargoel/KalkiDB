//! Building indexes, over all there is at once or a few records per lock.
use super::ident::{dup, id_def};
use super::{Coll, Data, SMALL, Step};
use crate::base::crew::{Makers, Pace, beside};
use crate::base::err::*;
use crate::base::events::{Event, note};
use crate::base::lock::Mutex;
use crate::base::waits;
use crate::base::work;
use crate::storage::index::{Gather, Def, Index, Keys, NO_RID};
use crate::storage::log::Log;
use crate::storage::sorted::{self, Gathered, Plan, Run};
use crate::types::bson::*;
use crate::types::collation;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::sync::atomic::{AtomicBool, AtomicU32};

/// Documents that a thread takes at a time.
const CHUNK: u32 = 1024;

/// Fewer documents than this are not worth a plan.
const FEW: u32 = if cfg!(feature = "tiny-segments") { 5000 } else { 50_000 };

/// What the threads that gather the keys of a collection share.
struct Gathering<'a> {
    c: &'a Coll,
    log: &'a Log,
    def: &'a Def,
    /// The number of the index, see Index::born.
    born: u64,
    /// The first place that nobody has taken yet, and the end.
    next: AtomicU32,
    end: u32,
    /// How much memory each thread may take for keys before it packs them.
    room: usize,
    /// How many cache lines of a document are worth asking for ahead.
    lines: usize,
    stop: AtomicBool,
    /// The first document that can't be indexed, and why not.
    fail: Mutex<Option<(u32, Err)>>,
}
impl Gathering<'_> {
    /// Work for one thread: takes documents until there are none left.
    fn work(&self, plan: &Arc<Plan>, pace: &mut Pace, tick: &mut dyn FnMut() -> Res<()>) -> (Gathered, Keys) {
        collation::under(self.def.rule, || {
            let mut all = Gathered::default();
            let mut g = Gather::new(self.def, Run::new(plan.clone()));
            let (mut asked, mut want) = (crate::storage::log::Asked::default(), vec![]);
            while !self.stop.load(Relaxed) {
                pace.keep();
                let from = self.next.fetch_add(CHUNK, Relaxed);
                if from >= self.end {
                    break;
                }
                let to = self.end.min(from.saturating_add(CHUNK));
                // the chunks before it are all taken, so the first failure is found even if a later one comes up before
                if let Err((p, e)) = tick().map_err(|e| (0, e)).and_then(|_| self.chunk(from, to, &mut g, &mut asked, &mut want)) {
                    let mut f = self.fail.lock().unwrap();
                    if f.as_ref().is_none_or(|f| p < f.0) {
                        *f = Some((p, e));
                    }
                    self.stop.store(true, Relaxed);
                }
                std::mem::swap(&mut g.run, &mut all.run);
                all.fold(self.room);
                std::mem::swap(&mut g.run, &mut all.run);
            }
            all.run = g.run;
            (all, g.told)
        })
    }
    /// Looks at documents all over the collection to tell where their keys lie.
    fn plan(&mut self, threads: usize) -> Plan {
        let mut some = Gather::new(self.def, Run::default());
        some.measures = true;
        // what is not in memory would have to be read from everywhere; and a few keys are soon sorted
        if self.log.is_wide() || self.end < FEW {
            return Plan::default();
        }
        let r = collation::under(self.def.rule, || {
            let n = (self.end / (16 << 10) * sorted::SAMPLE as u32).clamp(64, 16 << 10);
            let step = self.end / n;
            let mut lacks = vec![];
            for part in 0..n.div_ceil(64) {
                let d = self.c.read();
                for i in part * 64..(part * 64 + 64).min(n) {
                    // not at even distances: a pattern in the documents could fit them
                    let rid = d.ids.at((i * step + i.wrapping_mul(0x9E37_79B9) % step) as i64);
                    if d.ids.off(rid).is_some_and(|off| self.log.lacks(off, 1, &mut lacks)) {
                        continue;
                    }
                    if let Some(doc) = d.doc(self.log, rid)
                        && some.add(doc, rid).is_err()
                    {
                        some.run.back(); // it will come up again
                    }
                }
            }
            if lacks.len() > n as usize / 4 {
                return Plan::default();
            }
            Plan::new(&some.run, (some.run.n as u64 * self.end as u64 / n as u64) as usize, threads)
        });
        self.lines = (some.reach / 64 + 1).clamp(2, 16);
        r
    }
    fn chunk(&self, from: u32, to: u32, g: &mut Gather, asked: &mut crate::storage::log::Asked, want: &mut crate::storage::log::Want) -> Result<(), (u32, Err)> {
        let log = self.log;
        // what it reads next, from the disk while nothing is locked
        {
            let d = self.c.read();
            let next: Vec<u64> = (from..to).filter_map(|p| d.ids.off(d.ids.at(p as i64))).collect();
            let (low, high) = (next.iter().min().unwrap_or(&0), next.iter().max().unwrap_or(&0));
            if log.is_wide() && high - low > (next.len() * d.usual() * 4) as u64 {
                // they lie far apart, and what was read around those before them may be gone again
                next.iter().for_each(|&off| _ = log.lacks(off, d.usual(), want));
            } else {
                next.iter().for_each(|&off| _ = asked.lacks(log, off, want));
            }
        }
        crate::storage::log::fetch(want);
        let mut p = from;
        while p < to {
            let d = self.c.read();
            if !d.indexes().any(|i| i.born == self.born) {
                return Err((0, dropped(&self.def.name)));
            }
            let mut step = Step::new();
            while p < to {
                if let Some(off) = d.ids.off(d.ids.at(p as i64 + 8)) {
                    log.near(off, self.lines);
                }
                let rid = d.ids.at(p as i64);
                p += 1;
                if let Some(doc) = d.to_index(log, rid).map_err(|e| (p, e))? {
                    g.add(doc, rid).map_err(|e| (p, e))?;
                    if step.over(doc.len()) {
                        break;
                    }
                }
            }
            drop(d);
            self.c.give_way();
        }
        Ok(())
    }
}
fn dropped(name: &str) -> Err {
    err::<()>(27, format!("index {name} was dropped while it was built")).unwrap_err()
}

impl Data {
    /// A document for an index that is made. Damaged values in one would pass for what is stored, and be stored elsewhere by whoever reads the index
    /// alone. A member that carries out what another has decided can't refuse: it only takes note, and then gets its data anew.
    fn to_index<'a>(&self, log: &'a Log, rid: u32) -> Res<Option<&'a [u8]>> {
        if chooses(log) {
            self.sound(log, rid)?;
        } else if let Some(off) = self.ids.off(rid).filter(|off| !log.intact(*off)) {
            work::met_hurt(off);
        }
        Ok(self.doc(log, rid))
    }
    /// All indexes, also those that are not finished.
    pub fn indexes(&self) -> impl Iterator<Item = &Index> {
        self.idx.iter().chain(self.by_id.as_deref())
    }
    /// Builds an index over the documents there are. `tick` can stop it.
    pub fn build(&self, log: &Log, def: Def, ns: &str, tick: &mut dyn FnMut() -> Res<()>) -> Res<Index> {
        // with little memory left the keys are packed in several parts, which takes longer
        let most = (work::spare() / 4).clamp(4 << 20, 2 << 30);
        let mut asked = crate::storage::log::Asked::default();
        let mut all = Gathered::default();
        let mut g = Gather::new(&def, Run::default());
        collation::under(def.rule, || {
            for (i, &rid) in self.ids.order(log).iter().enumerate() {
                if i % 4096 == 0 {
                    tick()?;
                    std::mem::swap(&mut g.run, &mut all.run);
                    all.fold(most);
                    std::mem::swap(&mut g.run, &mut all.run);
                }
                let Some(off) = self.ids.off(rid) else { continue };
                asked.ask(log, off);
                let Some(doc) = self.to_index(log, rid)? else { continue };
                g.add(doc, rid)?;
            }
            Ok::<(), Err>(())
        })?;
        all.run = g.run;
        let told = g.told;
        tick()?;
        let made = sorted::tree(vec![all], 0, def.unique);
        if let Some(k) = made.twins.first() {
            let rid = Index { tree: made.tree, ..Index::new(id_def()) }.holders(k)[1];
            return Err(dup(ns, &def, self.doc(log, rid).unwrap(), k));
        }
        let mut ix = Index { tree: made.tree, ..Index::new(def) };
        ix.note(&told);
        Ok(ix)
    }
}
/// May this server refuse a change? Not one that another member has made.
pub(super) fn chooses(log: &Log) -> bool {
    !log.replicated() || log.can_write()
}
/// Finds the index being built again after the lock was let go.
pub(super) type Pick = for<'a> fn(&'a mut Data, &str) -> Option<&'a mut Index>;
impl Coll {
    /// Makes the tree of an index that is in place and still empty, from the documents there are now, on all cores that are free. Reads
    /// and writes go on; what these change in the index is noted there and put right in the end.
    fn gather(&self, log: &Log, name: &str, born: u64, pick: Pick, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        let (def, end) = {
            let mut d = self.write();
            let end = d.ids.len() as u32;
            if d.ids.up {
                return Ok(()); // the front of a capped collection may go, and places with it: see fill()
            }
            let Some(i) = pick(&mut d, name).filter(|i| i.born == born) else { return Err(dropped(name)) };
            (i.upto, i.late) = (end, Some(vec![]));
            (i.def.again()?, end)
        };
        let makers = Makers::new();
        // with data that does not fit in memory the disk is what takes time, and two that read in different places slow it down
        let readers = if log.is_wide() { 0 } else { makers.helpers() };
        let room = sorted::room();
        let mut g = Gathering { c: self, log, def: &def, born, next: AtomicU32::new(0), end, room: room / (readers + 1), lines: 4, stop: AtomicBool::new(false), fail: Mutex::default() };
        let plan = Arc::new(g.plan(readers + 1));
        let done = beside(readers, &|pace| g.work(&plan, pace, &mut || Ok(())), || g.work(&plan, &mut Pace::own(), tick));
        if let Some((_, e)) = g.fail.into_inner().unwrap() {
            return Err(e);
        }
        let (all, told): (Vec<Gathered>, Vec<Keys>) = done.into_iter().unzip();
        let made = sorted::tree(all, makers.helpers(), def.unique);
        drop(makers);
        tick()?;
        let mut twins = made.twins;
        let mut tree = Some((made.tree, told));
        let mut late: std::vec::IntoIter<(bool, Vec<u8>)> = vec![].into_iter();
        loop {
            {
                let mut d = self.write();
                let Some(i) = pick(&mut d, name).filter(|i| i.born == born) else { return Err(dropped(name)) };
                if let Some((t, told)) = tree.take() {
                    i.tree = t;
                    told.iter().for_each(|k| i.note(k));
                }
                let mut step = Step::new();
                loop {
                    let Some((add, k)) = late.next() else {
                        late = std::mem::take(i.late.as_mut().unwrap()).into_iter();
                        if late.len() > 0 {
                            continue;
                        }
                        break;
                    };
                    let own = &k[..k.len() - 4];
                    if !add {
                        i.tree.remove(&k);
                    } else if !i.tree.has(&k) {
                        i.tree.insert(&k);
                        if def.unique && i.holders(own).len() > 1 {
                            twins.push(own.to_vec());
                        }
                    }
                    if step.over(k.len()) {
                        break;
                    }
                }
                if late.len() == 0 && i.late.as_ref().unwrap().is_empty() {
                    // Several documents may have had a key only one after the other. What counts is what is there now.
                    if let Some((k, rid)) = twins.iter().find_map(|k| Some((k, *i.holders(k).get(1)?))) {
                        return Err(dup(&self.ns, &def, d.doc(log, rid).unwrap(), k));
                    }
                    i.late = None;
                    return Ok(());
                }
            }
            tick()?;
            self.give_way();
        }
    }
    /// Fills an index that is already in place, a few records per lock, while reads and writes go on.
    /// `born`: the number of that index. If it is dropped, somebody else may build another one of that name meanwhile.
    pub(super) fn fill(&self, log: &Log, name: &str, born: u64, pick: Pick, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        self.gather(log, name, born, pick, tick)?;
        let mut seen = u32::MAX;
        let (mut asked, mut want) = (crate::storage::log::Asked::default(), vec![]);
        loop {
            // what it reads next, from the disk while nothing is locked
            {
                let d = self.read();
                let from = d.idx.iter().chain(d.by_id.as_deref()).filter(|i| !i.done()).map(|i| i.upto).min().unwrap_or(0);
                let next: Vec<u64> = (0..1024).filter_map(|n| d.ids.off(d.ids.at(from as i64 + n))).collect();
                let (low, high) = (next.iter().min().unwrap_or(&0), next.iter().max().unwrap_or(&0));
                if log.is_wide() && high - low > (next.len() * d.usual() * 4) as u64 {
                    // they lie far apart, and what was read around those before them may be gone again
                    next.iter().for_each(|&off| _ = log.lacks(off, d.usual(), &mut want));
                } else {
                    next.iter().for_each(|&off| _ = asked.lacks(log, off, &mut want));
                }
            }
            crate::storage::log::fetch(&mut want);
            let mut d = self.write();
            let end = d.ids.len() as u32;
            let Some(i) = pick(&mut d, name).filter(|i| i.born == born && !self.is_dropped()) else { return Err(dropped(name)) };
            let from = i.upto;
            let def = std::mem::replace(&mut i.def, id_def());
            // twice what was added since the last round, at least: whoever is let in may add more, and the end has to come
            let least = end.saturating_sub(seen).saturating_mul(2);
            seen = end;
            // the front of a capped collection may go between two rounds, so that takes one
            let (mut to, mut step) = (if d.ids.up { end } else { end.min(from.saturating_add(least.max(1024))) }, Step::new());
            let (mut keys, mut many) = (vec![], 0);
            let mut r = Ok(());
            for p in from..to {
                let rid = d.ids.at(p as i64);
                if let Some(off) = d.ids.off(rid + 8) {
                    log.soon(off);
                }
                let doc = match d.to_index(log, rid) {
                    Ok(Some(doc)) => doc,
                    Ok(None) => continue,
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                };
                match def.keys(doc) {
                    Ok(k) => {
                        many += k.v.len();
                        keys.push((rid, k));
                    }
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                }
                if (step.over(doc.len()) || many > 2000) && p + 1 - from >= least && !d.ids.up {
                    to = p + 1;
                    break;
                }
            }
            keys.sort_unstable_by(|a, b| a.1.v.first().cmp(&b.1.v.first())); // neighbours go to the same part of the tree
            let i = pick(&mut d, "_id_").unwrap(); // under its stand-in name
            i.def = def;
            let mut clash = None;
            for (rid, k) in keys {
                if i.def.unique && Data::check_unique(i, &k.v, rid, "", EMPTY).is_err() {
                    clash = Some((rid, k));
                    break;
                }
                i.put(k, rid);
            }
            i.upto = to;
            if let Some((rid, k)) = clash {
                let doc = d.doc(log, rid).unwrap_or(EMPTY);
                r = Data::check_unique(pick(&mut d, name).unwrap(), &k.v, rid, &self.ns, doc);
            }
            // (once it is to stop, what was read last may have been read in part)
            if r.is_ok() && to == end {
                r = work::check();
            }
            if r.is_ok() && to == end {
                let i = pick(&mut d, name).unwrap();
                (i.upto, i.made) = (NO_RID, log.last().ts);
                self.note(&d);
                return Ok(());
            }
            drop(d);
            r?;
            tick()?;
            self.give_way();
        }
    }
    /// Adds an index, unless it is there already (false). `compare` says whether an existing one is the same (true) or clashes (an error).
    pub fn build_index(&self, log: &Log, def: Def, compare: fn(&Def, &Def) -> Res<bool>, tick: &mut dyn FnMut() -> Res<()>) -> Res<bool> {
        let name = def.name.clone();
        let mut tick = || {
            if chooses(log) {
                self.room()?;
            }
            tick()
        };
        let tick: &mut dyn FnMut() -> Res<()> = &mut tick;
        let failed = |e: Err| {
            note(Event::BuildFailed, (e.code == DUP) as u64);
            e
        };
        let (_work, born);
        loop {
            let mut d = self.write();
            if self.is_dropped() {
                return err(crate::base::err::MOVED, "");
            }
            let (mut wait, mut known) = (self.has_promised(), None);
            for i in &d.idx {
                if compare(&i.def, &def)? {
                    if i.done() {
                        known = Some(i.born);
                        break;
                    }
                    wait = true; // someone else is building it
                }
            }
            if let Some(born) = known {
                d.0.idx.iter_mut().filter(|i| i.born == born).for_each(|i| i.told = true);
                return Ok(false);
            }
            if !wait {
                note(Event::Build, 1);
                _work = waits::work(waits::Work::Index);
                if d.ids.count <= SMALL.0 && d.bytes <= SMALL.1 {
                    let mut i = d.build(log, def, &self.ns, tick).map_err(failed)?;
                    i.made = log.last().ts;
                    note(Event::KeysSorted, i.tree.len as u64);
                    note(Event::BytesSorted, i.tree.mem() as u64);
                    d.0.idx.push(i);
                    self.note(&d);
                    return Ok(true);
                }
                let i = Index { upto: 0, ..Index::new(def) };
                born = i.born;
                d.0.idx.push(i);
                break;
            }
            drop(d);
            tick()?;
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let pick: Pick = |d, n| d.0.idx.iter_mut().find(|i| i.def.name == n);
        let r = self.fill(log, &name, born, pick, tick).map_err(failed);
        if r.is_err() {
            self.write().0.idx.retain(|i| i.born != born);
        }
        r.map(|_| true)
    }
    /// Makes sure the ordered _id index exists.
    pub fn need_by_id(&self, log: &Log, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        loop {
            let mut d = self.write();
            match &d.by_id {
                Some(i) if i.done() => return Ok(()),
                Some(_) => {}
                None if d.ids.count <= SMALL.0 && d.bytes <= SMALL.1 => {
                    d.0.by_id = Some(Box::new(d.build(log, d.id_def(), "", tick)?));
                    return Ok(());
                }
                None => {
                    let def = d.id_def();
                    let i = Index { upto: 0, ..Index::new(def) };
                    let born = i.born;
                    d.0.by_id = Some(Box::new(i));
                    drop(d);
                    let r = self.fill(log, "_id_", born, |d, _| d.0.by_id.as_deref_mut(), tick);
                    if r.is_err() {
                        self.write().0.by_id = None;
                    }
                    return r;
                }
            }
            drop(d);
            tick()?;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}

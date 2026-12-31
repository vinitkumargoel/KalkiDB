//! The thread that makes the bits and keeps them up to date.
use super::{Codes, Dull, Spec, TINY, Waiting, affords, behind, follow, kept, lost, next};
use crate::base::crew::Pace;
use crate::base::err::*;
use crate::base::waits;
use crate::base::work;
use crate::search::def::VectorDef;
use crate::storage::log::{self, Asked};
use crate::storage::search_defs;
use crate::storage::store::{Coll, Db};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How often it looks for what is to be done, if nobody rings.
const LOOK: Duration = Duration::from_millis(if TINY { 50 } else { 250 });
/// When it tries again what was of no use.
const AGAIN: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct Builder {
    /// Has somebody rung, and is it to end?
    state: Mutex<(bool, bool)>,
    bell: Condvar,
}
/// What the definitions say, and what they were read from.
#[derive(Default)]
struct Wishes {
    seen: Option<(u64, u32, u64)>,
    list: Vec<(Arc<Coll>, Vec<Spec>)>,
}
impl Wishes {
    /// Reads the definitions again, if they or the collections may have changed. Gives the collections that need no bits any more.
    fn renew(&mut self, db: &Db) -> Res<Vec<Arc<Coll>>> {
        let version = db.version();
        let (id, changes) = match db.coll(search_defs::KEPT)? {
            Some(c) => (c.id, c.look()?.changes()),
            None => (u32::MAX, 0),
        };
        let seen = Some((version, id, changes));
        if self.seen == seen {
            return Ok(vec![]);
        }
        let mut specs: HashMap<[u8; 16], Vec<Spec>> = HashMap::new();
        for (uuid, definition) in search_defs::vectors(db)? {
            let Ok(def) = VectorDef::parse(&definition) else { continue };
            let all = specs.entry(uuid).or_default();
            for (path, dims, similarity) in def.vectors {
                let s = Spec { path, dims, similarity };
                if !all.contains(&s) {
                    all.push(s);
                }
            }
        }
        let list = if specs.is_empty() { vec![] } else { db.colls().into_iter().filter_map(|c| specs.remove(&c.uuid).map(|s| (c, s))).collect() };
        self.seen = seen;
        let old = std::mem::replace(&mut self.list, list);
        Ok(old.into_iter().map(|o| o.0).filter(|o| !self.list.iter().any(|n| Arc::ptr_eq(&n.0, o))).collect())
    }
}
impl Builder {
    /// A definition has changed.
    pub fn ring(&self) {
        self.state.lock().unwrap().0 = true;
        self.bell.notify_one();
    }
    /// Ends the thread, once `over` is raised.
    pub fn stop(&self) {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        self.bell.notify_all();
    }
    /// Works until stop() is called and `over` raised.
    pub fn run(db: &Db, over: &Arc<AtomicBool>) {
        crate::base::sys::patient(crate::base::sys::NICE);
        let (me, mut wishes) = (&db.builder, Wishes::default());
        work::begin(false, None, vec![over.clone()]);
        kept::sweep(db);
        loop {
            {
                let mut s = me.bell.wait_timeout_while(me.state.lock().unwrap(), LOOK, |s| !s.0 && !s.1).unwrap().0;
                if s.1 {
                    return;
                }
                s.0 = false;
            }
            // what fails now, as when a collection is dropped, is tried again next time
            for c in wishes.renew(db).unwrap_or_default() {
                _ = keep_only(&c, &[]);
            }
            for (c, specs) in &wishes.list {
                if over.load(Relaxed) {
                    return;
                }
                _ = tend(db, c, specs, over);
            }
        }
    }
}
/// Drops all bits but those for these.
fn keep_only(c: &Coll, specs: &[Spec]) -> Res<()> {
    let d = c.look()?;
    if let Ok(mut all) = d.vectors.all.write() {
        all.retain(|x| specs.contains(&x.spec));
        if all.is_empty() {
            d.ids.vectors.reach(0);
        }
    }
    Ok(())
}
/// Sees to it that a collection has these bits, and that they are up to date.
fn tend(db: &Db, c: &Coll, specs: &[Spec], over: &AtomicBool) -> Res<()> {
    if c.is_dropped() {
        return keep_only(c, &[]);
    }
    let waiting = c.look()?.vectors.waiting.lock().unwrap().take();
    if let Some(w) = waiting {
        bring(c, &w)?;
    }
    if c.look()?.vectors.all.read().is_ok_and(|all| all.iter().any(|x| !specs.contains(&x.spec))) {
        keep_only(c, specs)?;
    }
    let mut cold = vec![];
    for s in specs {
        begin(db, c, s, &mut cold)?;
    }
    let (mut asked, mut pace, mut waits) = (Asked::default(), Pace::helper(), 0);
    loop {
        if over.load(Relaxed) {
            return Ok(());
        }
        let d = c.look()?;
        let mut lacks = false;
        let left = {
            let Ok(all) = d.vectors.all.read() else { return Ok(()) };
            // a wait for the disk is for when no lock is held
            next(&all, &d, super::STEP).iter().filter_map(|r| d.ids.off(*r)).for_each(|o| lacks |= asked.lacks(&db.log, o, &mut cold));
            behind(&all, &d)
        };
        if lacks && waits < 3 {
            drop(d);
            fetch(&mut cold);
            waits += 1;
            continue;
        }
        waits = 0;
        let Ok(mut all) = d.vectors.all.write() else { return Ok(()) };
        if left > 0 {
            follow(&mut all, &d, &db.log, super::STEP);
        }
        settle(&mut all, &mut d.vectors.dull.lock().unwrap(), d.ids.len());
        if left <= super::STEP {
            return Ok(());
        }
        drop(all);
        drop(d);
        pace.keep();
    }
}
fn fetch(cold: &mut log::Want) {
    let _wait = waits::wait(waits::Why::Read, 0, false);
    log::fetch(cold);
}
/// Lets go of what is of no use, and has searches use what is ready, instead of what was there before it.
fn settle(all: &mut Vec<Codes>, dull: &mut Vec<Dull>, n: usize) {
    // these may take memory only as long as there is some to spare
    let full = work::crowded();
    all.retain(|c| {
        let drop = c.vain() || full && !c.made;
        if drop {
            dull.push(Dull { spec: c.spec.clone(), n, at: Instant::now() });
        }
        !drop
    });
    let ready: Vec<(Spec, u64)> = all
        .iter_mut()
        .filter(|c| !c.made && c.rows.len() == n)
        .map(|c| {
            c.made = true;
            (c.spec.clone(), c.id)
        })
        .collect();
    all.retain(|c| !ready.iter().any(|(spec, id)| c.spec == *spec && c.id != *id));
}
/// Begins with bits for this path, if there are none yet. Or if the collection has grown so much since that there may be a better middle.
fn begin(db: &Db, c: &Coll, spec: &Spec, cold: &mut log::Want) -> Res<()> {
    for waits in 0..4 {
        let d = c.look()?;
        let n = d.ids.len();
        if d.ids.up || d.ids.count < super::LEAST {
            return Ok(());
        }
        {
            let mut dull = d.vectors.dull.lock().unwrap();
            dull.retain(|x| n < x.n + x.n / 4 + super::STEP && x.at.elapsed() < AGAIN);
            if dull.iter().any(|x| x.spec == *spec) {
                return Ok(());
            }
            let Ok(all) = d.vectors.all.read() else { return Ok(()) };
            if !lost(&all, &d) && all.iter().any(|x| x.spec == *spec && (!x.made || n / 4 < x.then)) || !affords(Codes::wants(spec.dims, n)) {
                return Ok(());
            }
        }
        if waits < 3 && d.lacks(&db.log, Codes::looks(&d), cold) {
            drop(d);
            fetch(cold);
            continue;
        }
        let new = Codes::begin(spec, &d, &db.log);
        let Ok(mut all) = d.vectors.all.write() else { return Ok(()) };
        if lost(&all, &d) {
            all.clear();
        }
        match new {
            Some(new) => all.push(new),
            None => d.vectors.dull.lock().unwrap().push(Dull { spec: spec.clone(), n, at: Instant::now() }),
        }
        return Ok(());
    }
    Ok(())
}
/// Takes what the last server has left. Since then all changes have been marked.
fn bring(c: &Coll, w: &Waiting) -> Res<()> {
    let found = w.read();
    let d = c.look()?;
    let Ok(mut all) = d.vectors.all.write() else { return Ok(()) };
    let upto = d.ids.vectors.upto() as usize;
    if let Some(found) = found.filter(|f| all.is_empty() && f.iter().all(|c| c.rows.len() == upto)) {
        *all = found;
        all.iter_mut().for_each(Codes::tally);
    }
    if all.is_empty() {
        d.ids.vectors.reach(0);
    }
    Ok(())
}

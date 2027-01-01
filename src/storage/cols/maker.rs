//! How columns are made, and the thread that makes them.
use crate::types::bson::*;
use crate::base::err::*;
use crate::base::work;
use crate::storage::log::{Asked, Log, Vals};
use crate::storage::store::{Coll, Data, Db};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::*};
use std::time::{Duration, Instant};
use super::{IDLE, KNOWN, LEAST, News, STEP};
use super::prepare::plain;
use super::caller::{Alone, Asking, Caller};
use super::column::Body;
use super::memory::{FULL, held, seconds};

pub(super) const TINY: bool = cfg!(feature = "tiny-segments");
/// Values that columns got from the files with fields of whole segments.
pub static SEEDED: AtomicU64 = AtomicU64::new(0);
/// Do the files with fields of whole segments have most of what these columns need?
pub(super) fn kept(c: &Coll, d: &Data, log: &Log, names: &[&str]) -> bool {
    let (all, with, of) = log.strips();
    // of a small collection as much would be read for each of them as for a large one
    if !TINY && (with < of / 2 || d.bytes < of / 16) {
        return false;
    }
    let rows: usize = all.iter().filter(|s| names.iter().all(|n| s.knows(c.id, n))).map(|s| s.rows(c.id)).sum();
    rows >= if TINY { 1 } else { d.ids.count / 2 }
}
/// Has new columns begin with what these files say.
fn seed(c: &Coll, log: &Log, names: &[&str], by: &mut impl Caller) -> Res<()> {
    let new = {
        let d = c.look()?;
        if !kept(c, &d, log, names) {
            return Ok(());
        }
        let Some(mut s) = d.cols.write() else { return Ok(()) };
        if s.lost(&d) {
            return Ok(());
        }
        s.extend(&d);
        let n = s.rows;
        let mut new: Vec<String> = vec![];
        for col in s.cols.iter_mut().filter(|c| names.contains(&&*c.path.s) && c.list().is_none() && c.rows == 0 && !c.made) {
            col.room(n, n);
            col.got = Some(vec![0; n.div_ceil(64)]);
            new.push(col.path.s.clone());
        }
        new
    };
    let _first = crate::storage::log::urgent();
    for strip in log.strips().0 {
        if new.is_empty() || strip.rows(c.id) == 0 {
            continue;
        }
        // read with no lock held
        let vals: Vec<(&String, Vals)> = new.iter().filter_map(|n| Some((n, strip.vals(c.id, n)?))).collect();
        let Some(places) = strip.places(c.id).filter(|_| !vals.is_empty()) else { continue };
        for (name, vals) in &vals {
            let d = c.look()?;
            let Some(mut s) = d.cols.write() else { return Ok(()) };
            if s.lost(&d) || !log.is_at(&strip) {
                break;
            }
            let rows = s.rows;
            let Some(col) = s.col(name).map(|i| &mut s.cols[i]).filter(|c| c.got.is_some()) else { continue };
            // The document may have been changed or deleted since. One with a patch is where it was, and only the file has the old values.
            let row = |i: usize| places.get(i).filter(|(r, at)| (*r as usize) < rows && d.ids.off(*r) == Some(*at) && !d.patched.contains_key(r)).map(|p| p.0 as usize);
            SEEDED.fetch_add(places.len() as u64, Relaxed);
            match vals {
                Vals::None => (0..places.len()).filter_map(row).for_each(|i| col.early(i, &El::MISSING)),
                Vals::Hashes(h) => {
                    if col.hashed() {
                        h.iter().enumerate().for_each(|(i, x)| _ = row(i).map(|r| col.early_hash(r, *x)));
                    }
                }
                Vals::Some { .. } => vals.each(&mut |i, e| _ = row(i).map(|r| col.early(r, e))),
            }
        }
        by.tick(STEP as i64)?;
    }
    Ok(())
}
/// Sees to it that the thread that makes columns takes little from the queries where there is no processor to spare.
struct Pace {
    /// How long it had worked after the first step, which takes longer, and the rows it had looked at.
    first: Option<(Duration, usize)>,
    rested: Duration,
    looked: Duration,
    at: Instant,
}
impl Pace {
    fn new() -> Pace {
        let now = crate::base::sys::worked();
        Pace { first: None, rested: now, looked: now, at: Instant::now() }
    }
    /// What went by since the last step was a wait for something else.
    fn waited(&mut self) {
        (self.looked, self.at) = (crate::base::sys::worked(), Instant::now());
    }
    /// After each step, with no lock held. `done` rows of `all` have been looked at.
    fn step(&mut self, news: &News, done: usize, all: usize) {
        /// Work in smaller bits takes far longer, as the processor's caches are cold after each rest.
        const LOOK: Duration = Duration::from_millis(4);
        /// It rests so many times as long as it has worked.
        const REST: u32 = 7;
        let now = crate::base::sys::worked();
        let (first, from) = *self.first.get_or_insert((now, done));
        let ran = now - self.looked;
        if ran < LOOK {
            return;
        }
        if self.at.elapsed().saturating_sub(ran) > ran / 2 {
            if done - from.min(done) >= 8 * STEP {
                let each = (now - first).as_nanos() as u64 / (done - from) as u64;
                news.left.store((each * all.saturating_sub(done) as u64).max(1), Relaxed);
            }
            let end = Instant::now() + ((now - self.rested) * REST).min(Duration::from_millis(35));
            while news.wanted.load(Relaxed) == 0 && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(1));
            }
            self.rested = now;
        }
        self.waited();
    }
}
/// The columns that queries of a database have asked for. A thread of its own makes them, so that queries need not wait for that.
#[derive(Default)]
pub struct Maker {
    jobs: Mutex<Jobs>,
    bell: Condvar,
}
#[derive(Default)]
struct Jobs {
    list: VecDeque<(Arc<Coll>, Vec<String>, usize)>,
    /// Is there a thread for them?
    open: bool,
    over: bool,
}
impl Maker {
    /// Is there a thread to leave a job to? Otherwise whoever asks has to do it.
    pub(super) fn takes(&self) -> bool {
        // the tests are to try both ways
        static N: AtomicU32 = AtomicU32::new(0);
        if cfg!(feature = "tiny-segments") && N.fetch_add(1, Relaxed) % 2 == 0 {
            return false;
        }
        let j = self.jobs.lock().unwrap();
        j.open && !j.over
    }
    pub(super) fn give(&self, c: &Arc<Coll>, names: &[&str], values: usize) {
        let mut j = self.jobs.lock().unwrap();
        j.list.push_back((c.clone(), names.iter().map(|n| n.to_string()).collect(), values));
        self.bell.notify_one();
    }
    /// Makes columns until stop() is called and `over` raised.
    pub fn run(db: &Db, over: &Arc<AtomicBool>) {
        let me = &db.maker;
        // it comes after those that answer clients, like the pool's
        crate::base::sys::patient(crate::base::sys::NICE);
        me.jobs.lock().unwrap().open = true;
        loop {
            let (c, names, values) = {
                let mut j = me.bell.wait_while(me.jobs.lock().unwrap(), |j| j.list.is_empty() && !j.over).unwrap();
                if j.over {
                    j.list.clear();
                    return;
                }
                j.list.pop_front().unwrap()
            };
            work::begin(false, None, vec![over.clone()]);
            let mut me = Alone { over, cold: vec![], asking: Asking::default() };
            let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
            let done = make(&c, &db.log, &names, values, true, &mut me);
            let Ok(d) = c.look() else { continue };
            if let Some(mut s) = d.cols.write() {
                s.cols.iter_mut().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.wished = false);
                // nobody would go on with what was left half done
                if !matches!(done, Ok(true)) {
                    s.cols.retain(|c| c.made || c.wished);
                    if s.cols.is_empty() {
                        s.clear();
                    }
                    s.tally();
                }
            }
            d.cols.news.left.store(0, Relaxed);
            d.cols.news.turns.fetch_add(1, Release);
        }
    }
    /// Ends the thread, once `over` is raised.
    pub fn stop(&self) {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).over = true;
        self.bell.notify_all();
    }
}
/// Sees to it that there are columns for these fields, for whoever knows that queries will ask for them, and that they don't go for want
/// of use. In the thread that calls this, which nobody waits for.
pub fn keep(c: &Coll, log: &Log, names: &[&str], over: &AtomicBool) -> Res<()> {
    let names: Vec<&str> = names.iter().copied().filter(|p| plain(p)).collect();
    if names.is_empty() || held().1 == 0 {
        return Ok(());
    }
    {
        let d = c.look()?;
        if d.ids.count < LEAST || d.ids.up || !d.ids.plain() || d.ids.count < d.ids.len() / 8 {
            return Ok(());
        }
        let Some(s) = d.cols.read() else { return Ok(()) };
        s.cols.iter().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.used.store(seconds(), Relaxed));
        // others are at it, or a query may do what is left
        if !s.lost(&d) && (s.cols.iter().any(|c| c.wished) || names.iter().all(|p| s.col(p).is_some()) && s.behind(&d, &names) <= STEP) {
            return Ok(());
        }
        drop(s);
        let Some(mut s) = d.cols.write() else { return Ok(()) };
        if s.lost(&d) {
            s.clear();
        }
        let need = d.ids.len() * 3 * names.iter().filter(|p| s.col(p).is_none()).count();
        if s.resting(&names) || !s.begin(&names, need) {
            return Ok(());
        }
    }
    make(c, log, &names, 0, true, &mut Alone { over, cold: vec![], asking: Asking::default() }).map(drop)
}
/// Has the columns for these fields look at all documents that are new to them. False: they are of no use, or others are at it.
pub(super) fn make(c: &Coll, log: &Log, names: &[&str], values: usize, waits_its_turn: bool, by: &mut impl Caller) -> Res<bool> {
    let (mut waits, away, mut asked, mut pace) = (0, !by.stays(), Asked::default(), Pace::new());
    if !away {
        seed(c, log, names, by)?;
    }
    loop {
        let d = c.look()?;
        if d.ids.up || c.is_dropped() {
            return Ok(false);
        }
        // whoever is at it holds this only for a moment, but a query has better things to do
        let making = match if waits_its_turn { d.cols.making.lock().ok() } else { d.cols.making.try_lock().ok() } {
            Some(m) => m,
            None => return Ok(false),
        };
        let (n, from) = {
            let Ok(s) = d.cols.store.read() else { return Ok(false) };
            if !names.iter().any(|p| s.col(p).is_some()) {
                return Ok(false); // others wanted the room
            }
            (s.behind(&d, names), s.cols.iter().filter(|c| names.contains(&&*c.path.s)).map(|c| c.rows).min().unwrap_or(0))
        };
        if n <= STEP {
            return Ok(true);
        }
        // A wait for the disk is for when no lock is held. It reads on meanwhile, as for a scan.
        let mut lacks = false;
        let had: Vec<bool> = {
            let Ok(s) = d.cols.store.read() else { return Ok(false) };
            let mut of = s.cols.iter().filter(|c| names.contains(&&*c.path.s) && c.rows <= from).peekable();
            if of.peek().is_some_and(|c| c.got.is_some()) { let of: Vec<_> = of.collect(); (from..d.ids.len()).take(STEP).map(|r| of.iter().all(|c| c.had(r))).collect() } else { vec![] }
        };
        let new = (from..d.ids.len()).take(STEP).filter(|r| !had.get(r - from).is_some_and(|h| *h));
        new.filter_map(|r| d.ids.off(r as u32)).for_each(|o| lacks |= asked.lacks(log, o, by.cold()));
        if waits < 3 && lacks {
            drop(making);
            drop(d);
            waits += 1;
            by.tick(1)?;
            pace.waited();
            continue;
        }
        if n > 4 * STEP && away {
            drop(making);
            drop(d);
            by.heavy()?;
            continue;
        }
        {
            let Ok(mut s) = d.cols.store.write() else { return Ok(false) };
            s.follow(&d, log, names, STEP);
            s.cols.iter().filter(|c| names.contains(&&*c.path.s)).for_each(|c| c.used.store(seconds(), Relaxed));
            s.give_up();
            // No use going on: the documents have to be read for these. A filter that asks for one gets its column all the same.
            let dull: Vec<String> = s.cols.iter().filter(|c| !c.made && names[..values].contains(&&*c.path.s) && matches!(c.body, Body::Hash(_))).map(|c| c.path.s.clone()).collect();
            if !dull.is_empty() {
                if s.dull.len() >= KNOWN {
                    s.dull.clear();
                }
                s.dull.extend(dull.into_iter().map(|p| (p, seconds() + IDLE)));
                s.cols.retain(|c| c.made || !names.contains(&&*c.path.s));
                if s.cols.is_empty() {
                    s.clear();
                }
                s.tally();
                return Ok(false);
            }
            if held().0 > held().1 && !s.yield_some(names, 0) {
                FULL.store(seconds(), Relaxed);
                // the ones that were still in the making
                let new: Vec<String> = s.cols.iter().filter(|c| !c.made).map(|c| c.path.s.clone()).collect();
                new.iter().for_each(|p| s.heat.entry(p.clone()).or_default().1 = seconds() + 60);
                s.cols.retain(|c| c.made);
                s.tally();
                return Ok(false);
            }
        }
        waits = 0;
        let (news, all) = (d.cols.news.clone(), d.ids.len());
        drop(making);
        drop(d);
        if waits_its_turn {
            pace.step(&news, from + STEP, all);
        }
        news.give_way();
        by.tick(STEP as i64 / 16)?;
        work::spend(STEP * 8)?;
    }
}

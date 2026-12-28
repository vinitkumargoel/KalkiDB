//! Loads the lookup tables and indexes of every collection when a database opens, or builds those that were not saved. All cores share the work: the table of _ids and
//! each index of a collection are jobs of their own, so that one large collection keeps more than one core busy.
//!
//! An index needs memory beside what it keeps while its keys are sorted. When little is left, one is built after the other.
use crate::err::*;
use crate::ids::Ids;
use crate::index::{Def, Index};
use crate::log::{Log, Points};
use crate::saved::Found;
use crate::store::{Coll, Data};
use crate::{collation, work};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};

/// An index that needs less than this never waits.
const LITTLE: u64 = 1 << 20;
/// Documents that are looked at to tell what an index will need.
const SAMPLE: usize = 64;

/// A collection that is not ready yet.
struct Part {
    coll: Arc<Coll>,
    /// None once they are where they belong, too.
    ids: Mutex<Option<Ids>>,
    idx: Mutex<Vec<Option<Index>>>,
    /// Jobs still to be done.
    left: AtomicUsize,
}
enum Job {
    Ids,
    Index(usize, Def),
}

/// The memory that running builds were promised.
#[derive(Default)]
struct Room {
    held: Mutex<(usize, u64)>, // builds, bytes
    freed: Condvar,
}
struct Held<'a>(&'a Room, u64);
impl Room {
    /// Waits until `need` bytes fit beside the other builds, or there is no other.
    fn take(&self, need: u64, free: impl Fn() -> u64) -> Option<Held<'_>> {
        if need < LITTLE {
            return None;
        }
        let mut h = self.held.lock().unwrap();
        // what is free counts what the others were promised and don't use yet, so all of it is held against half of that
        while h.0 > 0 && h.1 + need > free() / 2 {
            h = self.freed.wait(h).unwrap();
        }
        *h = (h.0 + 1, h.1 + need);
        Some(Held(self, need))
    }
}
impl Drop for Held<'_> {
    // also when a build panics, or the others would wait for ever
    fn drop(&mut self) {
        let mut h = self.0.held.lock().unwrap();
        *h = (h.0 - 1, h.1 - self.1);
        self.0.freed.notify_all();
    }
}

/// About how much memory building an index takes: the keys, an order over them, and the tree made from them.
fn need(d: &Data, log: &Log, def: &Def) -> u64 {
    let n = d.ids.len();
    let (mut docs, mut bytes) = (0, 0);
    for i in 0..n.min(SAMPLE) {
        let Some(doc) = d.doc(log, d.ids.at((i * n / n.min(SAMPLE)) as i64)) else { continue };
        docs += 1;
        // (an error comes up again in the build)
        bytes += def.keys(doc).map_or(0, |k| k.v.iter().map(|k| 16 + 2 * (k.len() as u64 + 4).next_multiple_of(4)).sum());
    }
    bytes * d.ids.count as u64 / docs.max(1)
}

/// What was saved of collections, by their ids, and how far the log agrees with it.
pub type Saved = HashMap<u32, (Found, Points)>;

/// Does all jobs on all cores, from the first on, until one fails.
fn share<T: Send>(jobs: impl IntoIterator<Item = T>, f: impl Fn(T) -> Res<()> + Sync) -> Res<()> {
    let jobs: VecDeque<T> = jobs.into_iter().collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(jobs.len());
    let (jobs, fail) = (Mutex::new(jobs), Mutex::new(None));
    let own = crate::own::own();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                crate::own::enter(own);
                while fail.lock().unwrap().is_none() {
                    let Some(j) = jobs.lock().unwrap().pop_front() else { return };
                    if let Err(e) = f(j) {
                        fail.lock().unwrap().get_or_insert(e);
                    }
                }
            });
        }
    });
    fail.into_inner().unwrap().map_or(Ok(()), Err)
}
/// Fills collections whose record ids are known from the log. `last` is called for each of them when its indexes are there.
pub fn all(log: &Log, colls: Vec<(Arc<Coll>, Vec<Def>)>, mut saved: Saved, last: impl Fn(&Coll, &mut Data) + Sync) -> Res<()> {
    let mut parts = vec![];
    for (coll, defs) in colls {
        let n = {
            let mut d = coll.write();
            d.ids.settle(coll.capped.is_some());
            d.ids.count
        };
        let saved = saved.remove(&coll.id);
        parts.push((n, Part { coll, ids: Mutex::default(), idx: Mutex::new(defs.iter().map(|_| None).collect()), left: AtomicUsize::new(0) }, defs, saved));
    }
    // those of collections that are no more
    saved.values().for_each(|(f, _)| f.delete());
    // An index on _id is not needed to start. If all that was saved comes near what indexes may take, it is made when somebody asks for it.
    let roomy = parts.iter().filter_map(|p| Some(p.3.as_ref()?.0.size())).sum::<u64>() < work::indexed().1 / 4 * 3;
    // the largest first, so that no core is left with one of those at the end
    parts.sort_by_key(|p| std::cmp::Reverse(p.0));
    let there: Mutex<Vec<bool>> = Mutex::new(vec![false; parts.len()]);
    share(parts.iter().enumerate().filter_map(|(i, (_, p, defs, saved))| Some((i, p, defs, saved.as_ref()?))), |(i, part, defs, (found, points))| {
        there.lock().unwrap()[i] = part.load(log, defs, found, points, roomy);
        Ok(())
    })?;
    let mut jobs = vec![];
    let mut all = vec![];
    for (i, ((_, mut part, defs, _), there)) in parts.into_iter().zip(there.into_inner().unwrap()).enumerate() {
        let had = jobs.len();
        if !there {
            jobs.push((i, Job::Ids));
        }
        let lacks = part.idx.get_mut().unwrap().iter().map(Option::is_none);
        jobs.extend(lacks.zip(defs).enumerate().filter(|(_, (lacks, _))| *lacks).map(|(n, (_, d))| (i, Job::Index(n, d))));
        *part.left.get_mut() = jobs.len() - had;
        if jobs.len() == had {
            part.finish(&last);
        }
        all.push(part);
    }
    let room = Room::default();
    share(jobs, |(i, job)| {
        let part = &all[i];
        part.work(log, job, &room)?;
        if part.left.fetch_sub(1, AcqRel) == 1 {
            part.finish(&last);
        }
        Ok(())
    })
}
impl Part {
    /// Takes what was saved. False: that is nothing, and the file goes.
    fn load(&self, log: &Log, defs: &[Def], found: &Found, points: &Points, roomy: bool) -> bool {
        let mut d = self.coll.write();
        let had = collation::under(d.rule, || found.load(&self.coll, &mut d, log, defs, points, roomy));
        let mut idx = self.idx.lock().unwrap();
        had.map(|had| had.into_iter().for_each(|(n, i)| idx[n] = Some(i))).or_else(|| {
            found.delete();
            None
        })
        .is_some()
    }
    fn work(&self, log: &Log, job: Job, room: &Room) -> Res<()> {
        let d = self.coll.read();
        match job {
            Job::Ids => *self.ids.lock().unwrap() = Some(collation::under(d.rule, || d.ids.table(log))),
            Job::Index(n, def) => {
                let _held = room.take(need(&d, log, &def), work::free);
                let i = d.build(log, def, &self.coll.ns, &mut || Ok(()))?;
                self.idx.lock().unwrap()[n] = Some(i);
            }
        }
        Ok(())
    }
    /// Puts everything in its place, the indexes in the order they were made.
    fn finish(&self, last: impl Fn(&Coll, &mut Data)) {
        let mut d = self.coll.write();
        if let Some(ids) = self.ids.lock().unwrap().take() {
            d.ids.join(ids);
        }
        d.idx.extend(self.idx.lock().unwrap().drain(..).flatten());
        self.coll.note(&d);
        last(&self.coll, &mut d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    /// The most builds of `need` bytes that ran at once with `free` bytes left.
    fn most(need: u64, free: u64) -> usize {
        let (room, now, most) = (Room::default(), AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    for _ in 0..5 {
                        let _held = room.take(need, || free);
                        most.fetch_max(now.fetch_add(1, SeqCst) + 1, SeqCst);
                        std::thread::sleep(Duration::from_millis(5));
                        now.fetch_sub(1, SeqCst);
                    }
                });
            }
        });
        assert_eq!(*room.held.lock().unwrap(), (0, 0));
        most.into_inner()
    }
    #[test]
    fn one_after_the_other_when_memory_is_short() {
        const MB: u64 = 1 << 20;
        assert_eq!(most(100 * MB, 0), 1);
        assert_eq!(most(100 * MB, 399 * MB), 1);
        assert_eq!(most(100 * MB, 400 * MB), 2);
        assert_eq!(most(100 * MB, 800 * MB), 4);
        assert_eq!(most(LITTLE - 1, 0), 4);
    }
    #[test]
    fn a_failed_build_gives_its_room_back() {
        let room = Room::default();
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = room.take(LITTLE, || 0);
            panic!("on purpose");
        }));
        assert!(r.is_err());
        drop(room.take(LITTLE, || 0));
    }
}

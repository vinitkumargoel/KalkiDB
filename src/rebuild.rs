//! Builds the lookup tables and indexes of every collection when a database opens. All cores share the work: the table of _ids and
//! each index of a collection are jobs of their own, so that one large collection keeps more than one core busy.
//!
//! An index needs memory beside what it keeps while its keys are sorted. When little is left, one is built after the other.
use crate::err::*;
use crate::ids::Ids;
use crate::index::{Def, Index};
use crate::log::Log;
use crate::store::{Coll, Data};
use crate::{collation, work};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex};

/// An index that needs less than this never waits.
const LITTLE: u64 = 1 << 20;
/// Documents that are looked at to tell what an index will need.
const SAMPLE: usize = 64;

/// A collection that is not ready yet.
struct Part {
    coll: Arc<Coll>,
    ids: Mutex<Option<(Ids, u64)>>,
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

/// Fills collections whose record ids are known from the log. `last` is called for each of them when its indexes are there.
pub fn all(log: &Log, colls: Vec<(Arc<Coll>, Vec<Def>)>, last: impl Fn(&Coll, &mut Data) + Sync) -> Res<()> {
    let mut parts = vec![];
    for (coll, defs) in colls {
        let n = {
            let mut d = coll.write();
            d.ids.recovered(coll.capped.is_some());
            d.ids.count
        };
        parts.push((n, Part { coll, ids: Mutex::default(), idx: Mutex::new(defs.iter().map(|_| None).collect()), left: AtomicUsize::new(1 + defs.len()) }, defs));
    }
    // the largest first, so that no core is left with one of those at the end
    parts.sort_by_key(|p| std::cmp::Reverse(p.0));
    let mut jobs = VecDeque::new();
    let mut all = vec![];
    for (i, (_, part, defs)) in parts.into_iter().enumerate() {
        jobs.push_back((i, Job::Ids));
        jobs.extend(defs.into_iter().enumerate().map(|(n, d)| (i, Job::Index(n, d))));
        all.push(part);
    }
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(jobs.len());
    let (jobs, room, fail) = (Mutex::new(jobs), Room::default(), Mutex::new(None));
    let own = crate::own::own();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                crate::own::enter(own);
                while fail.lock().unwrap().is_none() {
                    let Some((i, job)) = jobs.lock().unwrap().pop_front() else { return };
                    let part = &all[i];
                    if let Err(e) = part.work(log, job, &room) {
                        fail.lock().unwrap().get_or_insert(e);
                        return;
                    }
                    if part.left.fetch_sub(1, AcqRel) == 1 {
                        part.finish(&last);
                    }
                }
            });
        }
    });
    fail.into_inner().unwrap().map_or(Ok(()), Err)
}
impl Part {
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
        let (ids, bytes) = self.ids.lock().unwrap().take().unwrap();
        d.ids.join(ids);
        d.bytes = bytes;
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

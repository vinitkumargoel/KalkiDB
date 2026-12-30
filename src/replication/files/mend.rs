//! Damaged content is fetched anew from a member that has it whole. The blob store finds the damage, by its checks or because a reader
//! met it, and puts the pieces in place (storage/blobs/mend.rs). doors/files/hurt.rs asks for it, and names the files that nobody has whole.
use super::{AGAIN, FETCHES, PART, Shared};
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::role::Role;
use crate::storage::blobs::{Hurt, Id, Mended};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// After so many times in vain it counts as lost. (Another member may just be starting.)
const TIMES: u32 = 3;

struct Tried {
    times: u32,
    next: Instant,
}
#[derive(Default)]
pub(super) struct Mends {
    /// Somebody is at it.
    busy: bool,
    /// What could not be had.
    tried: HashMap<Id, Tried>,
}
/// Begins to mend these blobs, and gives those that no other member has whole, as far as that is known by now: all if there is none.
/// Doesn't wait. Called again and again while something is damaged.
pub fn mend(srv: &Arc<Server>, hurt: &[Hurt]) -> HashSet<Id> {
    let Some(r) = srv.repl.as_ref().filter(|r| r.several()) else { return hurt.iter().map(|h| h.id).collect() };
    if !matches!(r.lock().role, Role::Primary | Role::Secondary) {
        return HashSet::new();
    }
    let mut m = r.files.mends.lock().unwrap();
    let there: HashSet<Id> = hurt.iter().map(|h| h.id).collect();
    m.tried.retain(|id, _| there.contains(id));
    let now = Instant::now();
    let due: Vec<(Id, bool)> = hurt.iter().filter(|h| m.tried.get(&h.id).is_none_or(|t| t.next <= now)).map(|h| (h.id, !m.tried.contains_key(&h.id))).collect();
    if !due.is_empty() && !m.busy {
        let srv = srv.clone();
        // (without a thread now, the next call tries again)
        m.busy = std::thread::Builder::new().name("files".into()).stack_size(1 << 20).spawn(move || run(&srv, &due)).is_ok();
    }
    m.tried.iter().filter(|(_, t)| t.times >= TIMES).map(|(id, _)| *id).collect()
}
struct Busy<'a>(&'a Mutex<Mends>);
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).busy = false;
    }
}
fn run(srv: &Server, due: &[(Id, bool)]) {
    let files = &srv.repl.as_ref().unwrap().files;
    let _busy = Busy(&files.mends);
    let (next, whole, wrong) = (AtomicUsize::new(0), AtomicUsize::new(0), Mutex::new(None));
    let work = || {
        while let Some((id, first)) = due.get(next.fetch_add(1, Relaxed)).filter(|_| !srv.quit.load(Acquire)) {
            let r = srv.db.blobs.mend(id, *first, &mut |from, to| files.fetch(srv, id, from, to));
            let mut m = files.mends.lock().unwrap();
            match r {
                Ok(Mended::Whole) => whole.fetch_add(1, Relaxed),
                Ok(Mended::Gone) => 0,
                r => {
                    let t = m.tried.entry(*id).or_insert(Tried { times: 0, next: Instant::now() });
                    // (it could not be written here: that doesn't say that the others lack it)
                    t.times += r.is_ok() as u32;
                    t.next = Instant::now() + (AGAIN.0 * 2u32.pow(t.times.min(10))).min(AGAIN.1);
                    if let Err(e) = r {
                        t.next = Instant::now() + Duration::from_secs(10);
                        wrong.lock().unwrap().get_or_insert(e);
                    }
                    continue;
                }
            };
            m.tried.remove(id);
        }
    };
    std::thread::scope(|s| {
        for _ in 1..FETCHES.min(due.len()) {
            _ = std::thread::Builder::new().name("files".into()).stack_size(1 << 20).spawn_scoped(s, work);
        }
        work();
    });
    let n = whole.into_inner();
    if n > 0 {
        say('I', "STORAGE", &format!("{n} stored contents that were hurt have been mended with those of other members"));
    }
    if let Some(e) = wrong.into_inner().unwrap() {
        say('W', "STORAGE", &format!("what is damaged could not be written anew: {e}. It is tried again"));
    }
}
impl Shared {
    /// Bytes from..to of a blob from the other members, a part from each if need be. None: nobody has all of them.
    fn fetch(&self, srv: &Server, id: &Id, from: u64, to: u64) -> Option<Vec<u8>> {
        let hosts = srv.repl.as_ref()?.holders(None);
        let mut all = vec![];
        while from + (all.len() as u64) < to {
            let at = from + all.len() as u64;
            let some = |h: &String| self.part(srv, h, id, at, PART.min(to - at)).ok().flatten().map(|p| p.1).filter(|b| !b.is_empty());
            all.append(&mut hosts.iter().find_map(some)?);
        }
        Some(all)
    }
}

//! What must be so whatever drives and the power do: a file that has been stored is there and right for as long as no more drives fail than may, and one
//! that can't be read now is not forgotten. On drives that only exist here (sim.rs), and with chance deciding what happens.
use super::sim::{self, Sim};
use super::*;
use crate::base::chance::random_u64;
use crate::storage::blobs::{Blobs, Id};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

fn below(n: u64) -> u64 {
    random_u64() % n
}
fn content(seed: u64, n: usize) -> Vec<u8> {
    (0..n as u64).map(|i| (seed.wrapping_mul(i / 8 + 1) >> (i % 8 * 8)) as u8).collect()
}
struct World {
    dir: PathBuf,
    sim: Arc<Sim>,
    blobs: Option<Arc<Blobs>>,
    /// The files that have been stored: seed and length.
    files: HashMap<Id, (u64, usize)>,
    /// How the drives were when each was stored, and the last error in the background, to say with a failure.
    then: HashMap<Id, String>,
    wrong: std::cell::RefCell<String>,
}
impl Drop for World {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn names(n: std::ops::Range<usize>) -> Vec<String> {
    n.map(|i| format!("d{i}")).collect()
}
impl World {
    fn new() -> World {
        let dir = std::env::temp_dir().join(format!("kalkidb-spread-{:x}", random_u64()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = World { dir, sim: Arc::default(), blobs: None, files: HashMap::new(), then: HashMap::new(), wrong: Default::default() };
        w.start().unwrap();
        w
    }
    fn on(drives: usize, spare: usize) -> World {
        let w = World::new();
        w.b().spread_over(&names(0..drives), Some(spare)).unwrap();
        w
    }
    fn b(&self) -> &Arc<Blobs> {
        self.blobs.as_ref().unwrap()
    }
    fn start(&mut self) -> std::io::Result<()> {
        self.blobs = Some(Blobs::open_on(&self.dir, Arc::new(sim::Drives(self.sim.clone())))?);
        Ok(())
    }
    /// The server ends and starts again.
    fn again(&mut self) {
        self.blobs = None;
        self.start().unwrap();
    }
    /// Stores a file. What fails is not stored.
    fn put(&mut self, n: usize) -> std::io::Result<Id> {
        let (seed, mut w) = (random_u64(), self.b().begin());
        for c in content(seed, n).chunks(30_011) {
            w.add(c)?;
        }
        let id = w.finish()?.0;
        if self.sim.off.load(Acquire) {
            return Err(std::io::Error::other("nobody hears of it: the server is off too"));
        }
        self.files.insert(id, (seed, n));
        self.then.insert(id, self.b().told());
        Ok(id)
    }
    fn read(&self, id: &Id) -> std::io::Result<Vec<u8>> {
        let len = self.b().len(id).ok_or(std::io::ErrorKind::NotFound)?;
        let mut o = vec![];
        self.b().read(id, 0, len).unwrap().read_to_end(&mut o)?;
        Ok(o)
    }
    /// Every file is there, and is what was stored.
    fn check(&self, when: &str) {
        for (id, (seed, n)) in &self.files {
            match self.read(id) {
                Ok(b) => assert!(b == content(*seed, *n), "{when}: a file of {n} bytes is not what was stored"),
                Err(e) => {
                    let hex = format!("{id:x?}");
                    panic!(
                        "{hex} {} a file of {n} bytes can't be read: {e}. {when}\nNow: {}\nparts with its name: {:?}\nwhen it was stored: {}",
                        id[11],
                        self.b().told(),
                        (0..9).flat_map(|i| self.sim.find(&format!("d{i}"), id)).collect::<Vec<_>>(),
                        self.then[id]
                    )
                }
            }
        }
    }
    /// What the thread for files does (doors/files/tend.rs).
    fn tend(&self) -> bool {
        let told = |r: std::io::Result<bool>| r.inspect_err(|e| *self.wrong.borrow_mut() = e.to_string()).unwrap_or(true);
        let more = told(self.b().tend_drives());
        let more = told(self.b().tidy()) || more;
        if self.files.keys().all(|id| self.b().len(id).is_some()) {
            self.b().keep(&|id| self.files.contains_key(id), u32::MAX);
            self.b().all_there();
        }
        more
    }
    /// Until all is as safe as it can be.
    fn settle(&self, when: &str) {
        self.wrong.borrow_mut().clear();
        let since = Instant::now();
        loop {
            let more = self.tend();
            let ok = self.b().shown_drives().is_none_or(|s| s.on && s.drives.iter().all(|d| !d.leaves && d.how == How::Good && d.lacks == 0) && s.hurt == 0 && s.moving == 0 && s.left == Some(s.spare));
            if ok && !more {
                return;
            }
            if since.elapsed() > Duration::from_secs(20) {
                self.check(when);
            }
            assert!(since.elapsed() < Duration::from_secs(20), "not settled: {}: {when}\n{}", self.wrong.borrow(), self.b().told());
            if !more {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
    /// Until every drive has been asked again how it is.
    fn look(&self) {
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(4));
            self.tend();
        }
    }
    fn left(&self) -> Option<usize> {
        self.b().shown_drives().unwrap().left
    }
    fn away(&self, drives: &[usize], yes: bool) {
        drives.iter().for_each(|i| self.sim.there(&format!("d{i}"), !yes));
    }
}
/// All ways to take `k` of `n`.
fn choices(n: usize, k: usize) -> Vec<Vec<usize>> {
    (0u32..1 << n).filter(|m| m.count_ones() as usize == k).map(|m| (0..n).filter(|i| m >> i & 1 == 1).collect()).collect()
}
#[test]
fn any_drives_may_fail() {
    for (n, spare) in [(2, 1), (3, 1), (4, 2), (6, 2), (5, 3)] {
        let mut w = World::on(n, spare);
        for len in [0, 1, 100, 4096, 65_535, 65_536, 65_537, 700_001] {
            w.put(len).unwrap();
        }
        w.check("all there");
        for gone in choices(n, spare) {
            w.away(&gone, true);
            w.check(&format!("{gone:?} of {n} went"));
            w.again();
            w.check(&format!("a start without {gone:?} of {n}"));
            assert_eq!(w.left(), Some(0));
            w.away(&gone, false);
            w.settle("back again");
        }
        // one too many: nothing is wrong, and nothing is forgotten
        let gone: Vec<usize> = (0..=spare).collect();
        w.away(&gone, true);
        w.again();
        (0..5).for_each(|_| _ = w.tend());
        assert!(w.files.keys().all(|id| w.read(id).is_err()) && w.left().is_none());
        assert!(w.put(10).is_err());
        w.away(&gone, false);
        w.settle("all back");
        w.check("all back");
        w.put(10).unwrap();
    }
}
#[test]
fn a_new_drive_gets_what_the_old_one_had() {
    let mut w = World::on(4, 2);
    (0..40).for_each(|i| _ = w.put(i * 3000).unwrap());
    w.sim.wipe("d1");
    w.put(5000).unwrap();
    let id = |w: &World, i: usize| w.b().shown_drives().unwrap().drives[i].id;
    let since = Instant::now();
    while w.b().shown_drives().unwrap().drives[1].how != How::Empty {
        w.tend();
        assert!(since.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!w.sim.files("d1").iter().any(|f| f.0.ends_with(".part")), "nothing is written where no drive is known to be");
    // it must be told, and may be put in the same place
    let old = id(&w, 1);
    w.b().replace_drive(old, "d1").unwrap();
    assert!(id(&w, 1) != old);
    w.settle("replaced");
    // and one that still works may be too
    w.b().replace_drive(id(&w, 2), "d9").unwrap();
    w.settle("replaced one that works");
    assert!(w.sim.files("d2").is_empty(), "{:?}", w.sim.files("d2"));
    w.away(&[0, 3], true);
    w.check("only new ones and one more");
    w.again();
    w.check("only new ones and one more, after a start");
    // not in a place that has something
    let e = w.b().replace_drive(id(&w, 0), "d9").unwrap_err();
    assert!(e.to_string().contains("already"), "{e}");
}
#[test]
fn drives_come_and_go() {
    let mut w = World::new();
    (0..30).for_each(|i| _ = w.put(i * 5000).unwrap());
    let volumes = |w: &World| crate::storage::blobs::volumes_in(&w.dir).unwrap().iter().filter(|v| v.0 > 0).count();
    assert!(volumes(&w) > 0);
    w.b().spread_over(&names(0..3), None).unwrap();
    w.settle("now on drives");
    assert_eq!(volumes(&w), 0);
    w.check("on 3 drives");
    w.put(100_000).unwrap();
    w.b().spread_over(&names(1..7), None).unwrap();
    w.settle("other drives");
    w.check("on 6 drives");
    assert!(w.sim.files("d0").is_empty());
    w.away(&[2, 5], true);
    w.check("two of six went");
    w.away(&[2, 5], false);
    w.again();
    w.settle("on six");
    for wrong in [vec!["x".to_string()], names(0..17), vec!["d1".into(), "d1".into()]] {
        assert!(w.b().spread_over(&wrong, None).is_err());
    }
    assert!(w.b().spread_over(&names(1..7), Some(6)).is_err());
    w.b().spread_over(&[], None).unwrap();
    w.settle("back to the data directory");
    assert!(volumes(&w) > 0 && w.b().shown_drives().is_none());
    assert!((0..9).all(|i| w.sim.files(&format!("d{i}")).is_empty()));
    w.check("back in the data directory");
    w.again();
    w.check("back in the data directory, after a start");
    assert!(w.b().shown_drives().is_none() && !w.dir.join("files/0000000000000000.vol").exists());
}
/// The end of the newest volume is only known to drives that are away: it must not be taken for lost, nor written over.
#[test]
fn what_an_absent_drive_knows() {
    let mut w = World::on(4, 1);
    w.put(1000).unwrap();
    w.away(&[0], true);
    let id = w.put(2000).unwrap(); // on 1, 2 and 3 alone
    w.away(&[0], false);
    w.away(&[1], true);
    w.sim.crash();
    w.blobs = None;
    w.start().unwrap();
    assert!(w.read(&id).is_err());
    (0..5).for_each(|_| _ = w.tend());
    let other = w.put(3000).unwrap();
    assert!(w.b().shown_drives().unwrap().left.is_some() || w.left().is_none());
    w.again();
    w.away(&[1], false);
    w.settle("all back");
    w.check("all back");
    assert!(w.read(&id).is_ok() && w.read(&other).is_ok());
}
#[test]
fn a_full_drive_refuses_and_takes_nothing_away() {
    let mut w = World::on(3, 1);
    w.put(100_000).unwrap();
    w.sim.full("d1", true);
    std::thread::sleep(Duration::from_millis(600));
    let e = w.put(100_000).unwrap_err();
    assert!(crate::base::sys::is_disk_full(&e), "{e}");
    w.check("full");
    w.sim.full("d1", false);
    std::thread::sleep(Duration::from_millis(600));
    w.put(100_000).unwrap();
    w.settle("not full any more");
    w.again();
    w.check("not full any more");
}
#[test]
fn a_drive_that_hangs_holds_up_nobody_for_long() {
    let mut w = World::on(4, 2);
    w.put(300_000).unwrap();
    w.sim.slow("d0", true);
    let since = Instant::now();
    w.check("one hangs");
    w.put(100_000).unwrap();
    assert!(since.elapsed() < Duration::from_secs(20), "{:?}", since.elapsed());
    assert_eq!(w.b().shown_drives().unwrap().drives[0].how, How::Gone);
    let since = Instant::now();
    w.put(100_000).unwrap();
    w.check("without it");
    assert!(since.elapsed() < Duration::from_secs(2), "{:?}", since.elapsed());
    w.sim.slow("d0", false);
    w.settle("it answers again");
}
/// Machines with drives are started again, so soon that nobody sees that they were away. What was open there is not any more.
#[test]
fn machines_started_again_are_noticed() {
    let mut w = World::on(4, 2);
    for turn in 0..30 {
        w.put([1000, 100_000][turn % 2]).unwrap();
        // (nobody writes to it before the others are started too)
        w.sim.anew(&format!("d{}", turn % 4));
        w.look();
        w.settle(&format!("one was started again, turn {turn}"));
        w.put(1000).unwrap();
        [1, 2].iter().for_each(|i| w.sim.anew(&format!("d{}", (turn + i) % 4)));
        w.check(&format!("two were started again, turn {turn}"));
        // even all of them: then files can be read again as soon as that is noticed
        (0..4).for_each(|i| w.sim.anew(&format!("d{i}")));
        w.look();
        w.settle(&format!("all were started again, turn {turn}"));
        w.check(&format!("all were started again, turn {turn}"));
    }
}
/// The power goes while a volume is cleaned that is on one drive alone, as the other one was away. The copies may be on that other one alone then, and it goes again
/// before all is made good.
#[test]
fn both_copies_stay_until_all_is_made_good() {
    for fuse in 20..125 {
        let mut w = World::on(2, 1);
        w.away(&[0], true);
        // (several volumes, so that some are cleaned before all are healed)
        let mut dead = vec![];
        for _ in 0..6 {
            let ids: Vec<Id> = (0..4).map(|_| w.put(20_000).unwrap()).collect();
            dead.extend_from_slice(&ids[1..]);
            w.again();
        }
        w.b().remove(&dead);
        dead.iter().for_each(|id| _ = w.files.remove(id));
        w.away(&[0], false);
        w.sim.fuse.store(fuse, Release);
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(1));
            w.tend();
        }
        w.blobs = None;
        let safe = w.sim.fuse.load(Acquire) > 0;
        w.sim.crash();
        w.start().unwrap();
        // (this alone, and nothing is healed yet)
        w.b().keep(&|id| w.files.contains_key(id), u32::MAX);
        w.b().all_there();
        _ = w.b().tidy();
        if !safe {
            w.sim.bad("d0", true);
            w.again();
            w.check(&format!("the power went after {fuse}"));
            w.sim.bad("d0", false);
        }
        w.settle("made good");
        w.check("made good");
    }
}
/// The server ends, or the power goes, when it has just begun a volume.
#[test]
fn what_was_only_begun_goes() {
    for fuse in 1..60 {
        let mut w = World::on(4, 2);
        w.sim.fuse.store(fuse, Release);
        _ = w.put(1000);
        w.blobs = None;
        w.sim.crash();
        w.start().unwrap();
        let since = Instant::now();
        let left = |w: &World| (0..4).flat_map(|i| w.sim.files(&format!("d{i}"))).filter(|f| f.0.contains(".part")).collect::<Vec<_>>();
        // (one that has its first bytes takes the next file)
        w.files.clear();
        let id = w.put(1000).unwrap();
        w.check("another one after it");
        w.files.clear();
        w.b().remove(&[id]);
        while w.tend() || !left(&w).is_empty() {
            assert!(since.elapsed() < Duration::from_secs(10), "after {fuse}: {:?}\n{}", left(&w), w.b().told());
        }
    }
}
/// An old copy of the data directory knows less than the drives have, and must not delete that.
#[test]
fn an_old_copy_deletes_nothing() {
    let mut w = World::on(3, 1);
    w.put(1000).unwrap();
    let old = w.dir.with_extension("old");
    std::fs::create_dir_all(old.join("files")).unwrap();
    for f in std::fs::read_dir(w.dir.join("files")).unwrap() {
        let f = f.unwrap();
        std::fs::copy(f.path(), old.join("files").join(f.file_name())).unwrap();
    }
    w.again();
    let id = w.put(2000).unwrap();
    w.blobs = None;
    let mut o = World { dir: old, sim: w.sim.clone(), blobs: None, files: HashMap::new(), then: HashMap::new(), wrong: Default::default() };
    o.start().unwrap();
    (0..5).for_each(|_| _ = o.tend());
    assert!(o.b().shown_drives().unwrap().drives.iter().all(|d| d.how == How::Newer) && o.put(1).is_err());
    o.blobs = None;
    w.start().unwrap();
    w.check("the right one");
    w.blobs = None;
    // unless somebody says that it is the right one
    o.start().unwrap();
    o.b().trust_drives().unwrap();
    o.files = w.files.clone();
    o.settle("trusted");
    o.check("trusted");
    assert!(o.read(&id).is_ok());
}
#[test]
fn rot_is_found_and_healed() {
    let mut w = World::on(4, 2);
    (0..60).for_each(|i| _ = w.put(i * 2000).unwrap());
    w.again();
    w.settle("before");
    for round in 0..12 {
        let (a, b) = (round % 4, (round + 1 + round / 4) % 4);
        [a, b].iter().filter(|d| **d < 4 && a != b).for_each(|d| (0..3).for_each(|_| w.sim.rot(&format!("d{d}"))));
        if round % 3 == 0 {
            w.again();
        }
        w.check("rotten");
        (0..2).for_each(|_| w.b().check_some(u64::MAX).unwrap());
        w.settle("healed");
    }
    // so every part is right again, also those that nobody reads
    for gone in choices(4, 2) {
        w.away(&gone, true);
        w.again();
        w.check("each half");
        w.away(&gone, false);
        w.settle("back");
    }
}
/// Everything at once, by chance: files come and go, drives go, come back, are emptied and replaced, bits rot, the power goes in the middle of whatever is being
/// written, and the number of drives changes. Never do more drives fail at once than may.
fn by_chance(rounds: usize) {
    let mut w = World::on(4, 2);
    let (mut now, mut spare, mut least) = (names(0..4), 2, 2);
    // the drives that have less than all, and what is wrong with them
    let mut hurt: HashSet<String> = HashSet::new();
    let mut wiped: HashSet<String> = HashSet::new();
    let mut story: Vec<String> = vec![];
    for _ in 0..rounds {
        let mut say = |s: String| {
            story.insert(0, s);
            story.truncate(40);
            story.join("\n")
        };
        match below(20) {
            0..7 => {
                let n = [10, 1000, 60_000, 400_000][below(4) as usize];
                let n = 1 + below(n) as usize;
                let r = w.put(n);
                let when = say(format!("put {n}: {:?}", r.as_ref().map(|_| ())));
                assert!(r.is_ok(), "{when}\n{}", w.b().told());
            }
            7 => {
                let gone: Vec<Id> = w.files.keys().filter(|_| below(3) == 0).copied().collect();
                say(format!("remove {}", gone.len()));
                w.b().remove(&gone);
                gone.iter().for_each(|id| _ = w.files.remove(id));
            }
            8..10 => {
                say("tend".into());
                (0..1 + below(6)).for_each(|_| _ = w.tend());
            }
            10..13 => {
                // a drive fails
                let d = now[below(now.len() as u64) as usize].clone();
                if !hurt.contains(&d) && hurt.len() >= least.min(spare) {
                    continue;
                }
                hurt.insert(d.clone());
                let how = below(5);
                match how {
                    0 => w.sim.there(&d, false),
                    1 => w.sim.bad(&d, true),
                    2 => (0..3).for_each(|_| w.sim.rot(&d)),
                    3 => w.sim.anew(&d),
                    _ => {
                        w.sim.wipe(&d);
                        wiped.insert(d.clone());
                    }
                }
                say(format!("{d} {}", ["goes", "is bad", "rots", "is started again", "is emptied"][how as usize]));
            }
            13 => {
                for d in &hurt {
                    w.sim.there(d, true);
                    w.sim.bad(d, false);
                }
                say("all back".into());
            }
            14 => {
                let when = say("another start".into());
                w.again();
                w.check(&when);
            }
            15..18 => {
                // the power goes while files come and the drives are looked after
                let fuse = 1 + below(300);
                w.sim.fuse.store(fuse, Release);
                let mut done = 0;
                while !w.sim.off.load(Acquire) && done < 40 {
                    match below(4) {
                        0 => _ = w.tend(),
                        _ => _ = w.put(1 + below(150_000) as usize),
                    }
                    done += 1;
                }
                w.blobs = None;
                w.sim.crash();
                let when = say(format!("the power went after {fuse}, {done}"));
                w.start().unwrap();
                w.check(&when);
            }
            18 => {
                // all is made good
                let when = say(format!("make good: {hurt:?}, of them empty {wiped:?}"));
                for d in &hurt {
                    w.sim.there(d, true);
                    w.sim.bad(d, false);
                }
                for d in wiped.drain() {
                    let s = w.b().shown_drives().unwrap();
                    let known = s.drives.iter().find(|x| x.place == d && !x.leaves).unwrap();
                    let r = w.b().replace_drive(known.id, &d);
                    let e = r.err().map(|e| e.to_string()).unwrap_or_default();
                    if e.contains("is well") {
                        // (it was emptied so recently that nobody has seen it)
                        w.again();
                        let s = w.b().shown_drives().unwrap();
                        w.b().replace_drive(s.drives.iter().find(|x| x.place == d && !x.leaves).unwrap().id, &d).unwrap();
                    } else {
                        assert!(e.is_empty(), "{when}: {e}");
                    }
                }
                (0..2).for_each(|_| _ = w.b().check_some(u64::MAX));
                w.settle(&when);
                (0..2).for_each(|_| w.b().check_some(u64::MAX).unwrap());
                w.settle(&when);
                // (rot in an index or at the front is only seen in a volume that is ended)
                w.again();
                w.settle(&when);
                hurt.clear();
                least = spare;
                w.check(&when);
            }
            _ => {
                if !hurt.is_empty() {
                    continue;
                }
                let (from, n) = (below(4) as usize, 2 + below(5) as usize);
                now = names(from..from + n);
                spare = 1 + below(n as u64 - 1) as usize;
                least = least.min(spare);
                let when = say(format!("now {now:?}, {spare} spare"));
                w.b().spread_over(&now, Some(spare)).unwrap_or_else(|e| panic!("{e}: {when}"));
            }
        }
    }
    let when = story.join("\n");
    w.check(&when);
}
/// Drives that missed something are back at a start, and one of the others can't be read in that moment.
#[test]
fn an_error_at_a_start_costs_no_file() {
    for (drives, spare) in [(2, 1), (4, 2)] {
        let mut w = World::on(drives, spare);
        w.put(1000).unwrap();
        let late: Vec<usize> = (drives - spare..drives).collect();
        w.away(&late, true);
        w.look();
        w.put(50_000).unwrap();
        w.blobs = None;
        w.away(&late, false);
        w.sim.faint("d0", true);
        w.start().unwrap();
        w.sim.faint("d0", false);
        for _ in 0..60 {
            std::thread::sleep(Duration::from_millis(3));
            w.tend();
        }
        w.check("the error is over");
        w.again();
        w.settle("after another start");
        w.check("after another start");
    }
}
/// The power went in the middle of a write, one drive is new, and on another the beginning of a part is damaged: both are made good.
#[test]
fn a_damaged_beginning_is_healed() {
    for fuse in 1..60 {
        let mut w = World::on(6, 3);
        w.put(50_000).unwrap();
        w.sim.fuse.store(fuse, Release);
        for _ in 0..40 {
            if w.sim.off.load(Acquire) {
                break;
            }
            _ = w.put(30_000);
        }
        w.blobs = None;
        w.sim.crash();
        w.sim.scar("d1");
        w.sim.wipe("d0");
        w.start().unwrap();
        w.check("damaged");
        let id = w.b().shown_drives().unwrap().drives.iter().find(|d| d.place == "d0").unwrap().id;
        w.b().replace_drive(id, "d0").unwrap();
        w.settle(&format!("healed, {fuse}"));
        w.check("healed");
        // so others may fail now
        w.away(&[3, 4, 5], true);
        w.again();
        w.check("on the two and one more");
    }
}
#[test]
fn a_flush_that_never_returns_is_given_up() {
    let w = World::on(4, 2);
    w.sim.stuck("d0", true);
    let (b, (tell, hear)) = (w.b().clone(), std::sync::mpsc::channel());
    std::thread::spawn(move || {
        let mut x = b.begin();
        x.add(&[1; 1000]).unwrap();
        _ = tell.send(x.finish().is_ok());
    });
    // (the drive does all else that it is asked for)
    let since = Instant::now();
    let done = loop {
        w.tend();
        if let Ok(r) = hear.recv_timeout(Duration::from_millis(100)) {
            break r;
        }
        assert!(since.elapsed() < Duration::from_secs(60), "a file still waits for one drive of four");
    };
    w.sim.stuck("d0", false);
    assert!(done);
}
#[test]
fn whatever_happens() {
    let rounds = std::env::var("SPREAD_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(400);
    let all: Vec<_> = (0..std::env::var("SPREAD_THREADS").ok().and_then(|n| n.parse().ok()).unwrap_or(4)).map(|_: usize| std::thread::spawn(move || by_chance(rounds))).collect();
    let bad: Vec<String> = all.into_iter().filter_map(|t| t.join().err()).map(|e| e.downcast_ref::<String>().cloned().unwrap_or_default()).collect();
    assert!(bad.is_empty(), "{}", bad.join("\n\n"));
}

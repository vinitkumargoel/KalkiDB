//! Drives that fail on demand, for tests: what was not flushed is lost in part when the power goes, names as well as bytes, writes are torn,
//! bits rot, and a drive can be gone, full, hang, or give nothing but errors.
use super::place::{Place, Places, Room, Shard};
use crate::base::chance::random_u64;
use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};

fn below(n: u64) -> u64 {
    random_u64() % n.max(1)
}
#[derive(Clone)]
enum Change {
    Write(u64, Vec<u8>),
    Cut(u64),
}
impl Change {
    fn to(&self, b: &mut Vec<u8>) {
        match self {
            Change::Cut(n) => b.resize(*n as usize, 0),
            Change::Write(at, w) => {
                let end = *at as usize + w.len();
                b.resize(b.len().max(end), 0);
                b[*at as usize..end].copy_from_slice(w);
            }
        }
    }
}
/// A file: what is on disk, and what came since.
#[derive(Default)]
struct Data {
    now: Vec<u8>,
    safe: Vec<u8>,
    since: Vec<Change>,
}
type File = Arc<Mutex<Data>>;
type Names = BTreeMap<String, File>;
#[derive(Default)]
struct Disk {
    now: Names,
    safe: Names,
    /// What the names were after each change since they were on disk.
    since: Vec<Names>,
    there: bool,
    bad: bool,
    full: bool,
    slow: bool,
    /// No part on it can be opened, while all else works.
    faint: bool,
    /// No flush of a file on it returns.
    stuck: bool,
    /// Counts on with each loss of power: whoever had it open before has nothing any more.
    age: u64,
    /// The same for another disk that is put in its place.
    wipes: u64,
    /// The same for the machine with it being started again, if it is another one than the server's.
    starts: u64,
}
/// Drives by their names.
#[derive(Default)]
pub struct Sim {
    disks: Mutex<BTreeMap<String, Arc<Mutex<Disk>>>>,
    /// So many changes until the power goes (0: it doesn't).
    pub fuse: AtomicU64,
    pub off: AtomicBool,
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
impl Sim {
    fn disk(&self, name: &str) -> Arc<Mutex<Disk>> {
        lock(&self.disks).entry(name.into()).or_insert_with(|| Arc::new(Mutex::new(Disk { there: true, ..Disk::default() }))).clone()
    }
    pub fn there(&self, name: &str, yes: bool) {
        lock(&self.disk(name)).there = yes;
    }
    pub fn bad(&self, name: &str, yes: bool) {
        lock(&self.disk(name)).bad = yes;
    }
    pub fn full(&self, name: &str, yes: bool) {
        lock(&self.disk(name)).full = yes;
    }
    pub fn slow(&self, name: &str, yes: bool) {
        lock(&self.disk(name)).slow = yes;
    }
    pub fn faint(&self, name: &str, yes: bool) {
        lock(&self.disk(name)).faint = yes;
    }
    pub fn stuck(&self, name: &str, yes: bool) {
        lock(&self.disk(name)).stuck = yes;
    }
    /// All that was on it is gone.
    pub fn wipe(&self, name: &str) {
        let d = self.disk(name);
        let mut d = lock(&d);
        *d = Disk { there: true, age: d.age, wipes: d.wipes + 1, starts: d.starts, ..Disk::default() };
    }
    /// The machine with it is started again: nothing is lost, but no file is open there any more, and it has to be taken anew.
    pub fn anew(&self, name: &str) {
        lock(&self.disk(name)).starts += 1;
    }
    /// The names and bytes of all that is there.
    pub fn files(&self, name: &str) -> Vec<(String, usize)> {
        lock(&self.disk(name)).now.iter().map(|(n, f)| (n.clone(), lock(f).now.len())).collect()
    }
    /// Where on this drive these bytes are, to say with a failure.
    pub fn find(&self, name: &str, what: &[u8]) -> Vec<String> {
        let disk = self.disk(name);
        let d = lock(&disk);
        let at = |f: &File| lock(f).now.windows(what.len()).enumerate().filter(|w| w.1 == what).map(|w| w.0).collect::<Vec<_>>();
        d.now.iter().map(|(n, f)| (n, at(f))).filter(|x| !x.1.is_empty()).map(|(n, x)| format!("{name}/{n} {x:?}")).collect()
    }
    /// Bits change in one of the parts there, also on disk.
    pub fn rot(&self, name: &str) {
        let d = self.disk(name);
        let d = lock(&d);
        let parts: Vec<(&String, &File)> = d.now.iter().filter(|(n, f)| n.ends_with(".part") && !lock(f).now.is_empty()).collect();
        if parts.is_empty() {
            return;
        }
        let (_, f) = parts[below(parts.len() as u64) as usize];
        let mut f = lock(f);
        let at = below(f.now.len() as u64) as usize;
        for i in at..(at + 1 + below(5000) as usize).min(f.now.len()) {
            f.now[i] ^= 0x5a;
            if let Some(b) = f.safe.get_mut(i) {
                *b ^= 0x5a;
            }
        }
    }
    /// The beginning of every part on it is damaged.
    pub fn scar(&self, name: &str) {
        let d = self.disk(name);
        for (_, f) in lock(&d).now.iter().filter(|x| x.0.ends_with(".part")) {
            let mut f = lock(f);
            let f = &mut *f;
            [&mut f.now, &mut f.safe].into_iter().for_each(|b| b.iter_mut().take(20).for_each(|b| *b ^= 0x5a));
        }
    }
    /// The power goes, and comes back.
    pub fn crash(&self) {
        for d in lock(&self.disks).values() {
            let mut d = lock(d);
            let kept = below(d.since.len() as u64 + 1) as usize;
            let names = if kept == 0 { d.safe.clone() } else { d.since[kept - 1].clone() };
            for f in names.values() {
                let mut f = lock(f);
                let mut b = f.safe.clone();
                let how = below(4);
                let all = f.since.len();
                let upto = below(all as u64 + 1) as usize;
                for (i, c) in f.since.iter().enumerate() {
                    // all, a first few of them, or some, in their order
                    if how == 0 || (how == 1 && i < upto) || (how > 1 && below(2) == 0) {
                        match c {
                            Change::Write(at, w) if below(3) == 0 => Change::Write(*at, w[..below(w.len() as u64 + 1) as usize].to_vec()).to(&mut b),
                            c => c.to(&mut b),
                        }
                    }
                }
                *f = Data { now: b.clone(), safe: b, since: vec![] };
            }
            (d.now, d.safe, d.since) = (names.clone(), names, vec![]);
            d.age += 1;
        }
        self.fuse.store(0, Release);
        self.off.store(false, Release);
    }
}
/// A drive as a server has it, from one start to the next.
struct At {
    sim: Arc<Sim>,
    disk: Arc<Mutex<Disk>>,
    age: u64,
    /// The disk that was taken.
    taken: AtomicU64,
    /// In which start of its machine.
    start: AtomicU64,
}
pub struct Drives(pub Arc<Sim>);
impl Places for Drives {
    fn at(&self, name: &str) -> Arc<dyn Place> {
        let disk = self.0.disk(name);
        let (age, start) = {
            let d = lock(&disk);
            (d.age, d.starts)
        };
        Arc::new(At { sim: self.0.clone(), disk, age, taken: AtomicU64::new(NONE), start: AtomicU64::new(start) })
    }
}
/// No disk was taken yet.
const NONE: u64 = u64::MAX;
impl At {
    fn read(&self) -> io::Result<MutexGuard<'_, Disk>> {
        while lock(&self.disk).slow {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let d = lock(&self.disk);
        if self.sim.off.load(Acquire) || d.age != self.age {
            return Err(io::Error::other("the power is off"));
        }
        if !d.there {
            return Err(ErrorKind::NotFound.into());
        }
        if d.bad {
            return Err(io::Error::other("a bad drive"));
        }
        Ok(d)
    }
    fn change(&self) -> io::Result<MutexGuard<'_, Disk>> {
        if self.sim.fuse.load(Acquire) > 0 && self.sim.fuse.fetch_sub(1, AcqRel) == 1 {
            self.sim.off.store(true, Release);
        }
        let d = self.mine()?;
        if d.starts == self.start.load(Acquire) { Ok(d) } else { Err(ErrorKind::NotFound.into()) }
    }
    /// The disk that was taken must still be there.
    fn mine(&self) -> io::Result<MutexGuard<'_, Disk>> {
        let d = self.read()?;
        let t = self.taken.load(Acquire);
        if t == NONE || t == d.wipes { Ok(d) } else { Err(ErrorKind::NotFound.into()) }
    }
    /// The same for a file that was opened.
    fn open(&self) -> io::Result<MutexGuard<'_, Disk>> {
        let d = self.mine()?;
        if d.starts == self.start.load(Acquire) { Ok(d) } else { Err(ErrorKind::StaleNetworkFileHandle.into()) }
    }
    fn writes(&self) -> io::Result<MutexGuard<'_, Disk>> {
        drop(self.open()?);
        self.change()
    }
    fn same(&self, d: &Disk) -> At {
        At { sim: self.sim.clone(), disk: self.disk.clone(), age: self.age, taken: AtomicU64::new(d.wipes), start: AtomicU64::new(d.starts) }
    }
}
fn full() -> io::Error {
    crate::base::sys::disk_full()
}
impl Place for At {
    fn take(&self) -> io::Result<bool> {
        let d = self.read()?;
        self.taken.store(d.wipes, Release);
        self.start.store(d.starts, Release);
        Ok(true)
    }
    fn mine(&self) -> io::Result<bool> {
        Ok(At::read(self)?.starts == self.start.load(Acquire))
    }
    fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        Ok(At::read(self)?.now.get(name).map(|f| lock(f).now.clone()))
    }
    fn write(&self, name: &str, b: &[u8]) -> io::Result<()> {
        let mut d = self.change()?;
        let f: File = Arc::new(Mutex::new(Data { now: b.to_vec(), safe: b.to_vec(), since: vec![] }));
        d.now.insert(name.into(), f);
        (d.safe, d.since) = (d.now.clone(), vec![]);
        Ok(())
    }
    fn list(&self) -> io::Result<Vec<String>> {
        Ok(At::read(self)?.now.keys().cloned().collect())
    }
    fn open(&self, name: &str) -> io::Result<Option<Arc<dyn Shard>>> {
        let d = At::read(self)?;
        if d.faint {
            return Err(io::Error::other("a bad place"));
        }
        Ok(d.now.get(name).cloned().map(|f| Arc::new(Opened { at: self.same(&d), f }) as Arc<dyn Shard>))
    }
    fn create(&self, name: &str) -> io::Result<Arc<dyn Shard>> {
        let mut d = self.change()?;
        if d.full {
            return Err(full());
        }
        let f = File::default();
        d.now.insert(name.into(), f.clone());
        let now = d.now.clone();
        d.since.push(now);
        Ok(Arc::new(Opened { at: self.same(&d), f }))
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let mut d = self.change()?;
        let f = d.now.remove(from).ok_or(ErrorKind::NotFound)?;
        d.now.insert(to.into(), f);
        let now = d.now.clone();
        d.since.push(now);
        Ok(())
    }
    fn remove(&self, name: &str) -> io::Result<()> {
        let mut d = self.change()?;
        if d.now.remove(name).is_some() {
            let now = d.now.clone();
            d.since.push(now);
        }
        Ok(())
    }
    fn sync(&self) -> io::Result<()> {
        let mut d = self.change()?;
        (d.safe, d.since) = (d.now.clone(), vec![]);
        Ok(())
    }
    fn room(&self) -> io::Result<Room> {
        let d = At::read(self)?;
        Ok(Room { all: 1 << 40, free: if d.full { 0 } else { 1 << 39 }, disk: format!("{:p}", Arc::as_ptr(&self.disk)) })
    }
}
struct Opened {
    at: At,
    f: File,
}
impl Shard for Opened {
    fn read(&self, off: u64, n: usize) -> io::Result<Vec<u8>> {
        let _d = self.at.open()?;
        let f = lock(&self.f);
        let len = f.now.len();
        Ok(f.now[(off as usize).min(len)..(off as usize + n).min(len)].to_vec())
    }
    fn write(&self, off: u64, b: &[u8]) -> io::Result<()> {
        let d = self.at.writes()?;
        // (a full disk takes some of it)
        let (b, r) = if d.full { (&b[..b.len() / 2], Err(full())) } else { (b, Ok(())) };
        let c = Change::Write(off, b.to_vec());
        let mut f = lock(&self.f);
        c.to(&mut f.now);
        f.since.push(c);
        r
    }
    fn len(&self) -> io::Result<u64> {
        let _d = self.at.open()?;
        Ok(lock(&self.f).now.len() as u64)
    }
    fn cut(&self, len: u64) -> io::Result<()> {
        let _d = self.at.writes()?;
        let mut f = lock(&self.f);
        Change::Cut(len).to(&mut f.now);
        f.since.push(Change::Cut(len));
        Ok(())
    }
    fn sync(&self) -> io::Result<()> {
        while lock(&self.at.disk).stuck {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let _d = self.at.writes()?;
        let mut f = lock(&self.f);
        (f.safe, f.since) = (f.now.clone(), vec![]);
        Ok(())
    }
}

//! One volume on several drives.
//!
//! A part begins with 64 bytes: magic, u8 format, u8 d, u8 p, u8 number of the part, 4 bytes unused, u64 id of the volume, u64 number of the set of drives,
//! zeros, and at 56 a u64 checksum of all that.
//!
//! Then come its shards, at the same places in all parts, each behind a head of 48 bytes: u32 mark, u32 length of the shard, u32 where the
//! frame begins in the volume, u32 length of the frame, u64 number of the attempt to write it, which is the same in all parts, u64
//! checksum of the shard, zeros, and at 40 a u64 checksum of the head, the volume, the number of the part and the place in it.
//!
//! A volume that is full ends with an index: 12 bytes for each frame (u32 where it begins in the volume, u32 where its shards begin, u32 1 if it is lost) and
//! 64 bytes: magic, u64 where the index begins, u64 length of the volume, u32 frames, zeros, at 48 a u64 checksum of the index and at 56 one
//! of these 64 bytes. It is the same in all parts, and says that this part has all shards and that all are on disk.
use super::code::Code;
use super::drive::Drive;
use super::place::Shard;
use super::pool::Drives;
use crate::types::bson::{hash_bytes, random_bytes, rd32, rd64};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Duration;

pub(super) const FRONT: usize = 64;
pub(super) const HEAD: usize = 48;
pub(super) const TAIL: usize = 64;
pub(super) const ENTRY: usize = 12;
const MAGIC: &[u8; 8] = b"KALKIPRT";
pub(super) const MAGIC_INDEX: &[u8; 8] = b"KALKIPIX";
const FORMAT: u8 = 1;
const MARK: u32 = 0x4452_4853;
/// Bytes of each part that are read in one go, if so much is wanted.
const RUN: u64 = 256 << 10;
/// Whoever reads waits so long for a drive before it asks the others.
const SOON: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 2000 });

pub(super) fn name(vol: u64, part: usize) -> String {
    format!("{vol:016x}-{part:02}.part")
}
/// The volume and the number of a part, from the name of its file.
pub(super) fn part_of(name: &str) -> Option<(u64, usize)> {
    let (vol, n) = name.strip_suffix(".part")?.split_once('-')?;
    if vol.len() == 16 && n.len() == 2 { Some((u64::from_str_radix(vol, 16).ok()?, n.parse().ok()?)) } else { None }
}
/// The first bytes of a part.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Front {
    pub(super) d: usize,
    pub(super) p: usize,
    pub(super) part: usize,
    pub(super) vol: u64,
    pub(super) set: u64,
}
impl Front {
    pub(super) fn write(&self) -> [u8; FRONT] {
        let mut h = [0; FRONT];
        h[..8].copy_from_slice(MAGIC);
        h[8..12].copy_from_slice(&[FORMAT, self.d as u8, self.p as u8, self.part as u8]);
        h[16..24].copy_from_slice(&self.vol.to_le_bytes());
        h[24..32].copy_from_slice(&self.set.to_le_bytes());
        let sum = hash_bytes(11, &h[..56]);
        h[56..].copy_from_slice(&sum.to_le_bytes());
        h
    }
    pub(super) fn read(h: &[u8]) -> Option<Front> {
        let ok = h.len() >= FRONT && h[..8] == *MAGIC && h[8] == FORMAT && hash_bytes(11, &h[..56]) == rd64(&h[56..]);
        ok.then(|| Front { d: h[9] as usize, p: h[10] as usize, part: h[11] as usize, vol: rd64(&h[16..]), set: rd64(&h[24..]) }).filter(|f| f.d > 0 && f.p > 0 && f.part < f.d + f.p)
    }
}
/// The head of a shard.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Head {
    /// Bytes of the shard.
    pub(super) n: u32,
    pub(super) at: u32,
    pub(super) len: u32,
    pub(super) try_: u64,
    pub(super) sum: u64,
}
fn head_sum(h: &[u8], vol: u64, part: usize, phys: u64) -> u64 {
    hash_bytes(hash_bytes(12, &[vol, part as u64, phys].map(u64::to_le_bytes).concat()), &h[..40])
}
pub(super) fn shard_sum(b: &[u8]) -> u64 {
    hash_bytes(13, b)
}
impl Head {
    pub(super) fn write(&self, vol: u64, part: usize, phys: u64) -> [u8; HEAD] {
        let mut h = [0; HEAD];
        for (i, x) in [MARK, self.n, self.at, self.len].iter().enumerate() {
            h[4 * i..4 * i + 4].copy_from_slice(&x.to_le_bytes());
        }
        h[16..24].copy_from_slice(&self.try_.to_le_bytes());
        h[24..32].copy_from_slice(&self.sum.to_le_bytes());
        let sum = head_sum(&h, vol, part, phys);
        h[40..].copy_from_slice(&sum.to_le_bytes());
        h
    }
    /// None: this is no head, or a damaged one.
    pub(super) fn read(h: &[u8], vol: u64, part: usize, phys: u64) -> Option<Head> {
        let ok = h.len() >= HEAD && rd32(h) == MARK && head_sum(h, vol, part, phys) == rd64(&h[40..]);
        ok.then(|| Head { n: rd32(&h[4..]), at: rd32(&h[8..]), len: rd32(&h[12..]), try_: rd64(&h[16..]), sum: rd64(&h[24..]) })
    }
}
/// Where a frame begins, in the volume and in each part. It ends where the next one begins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    pub(super) at: u32,
    pub(super) phys: u32,
}
/// A part that can be reached, or could be.
#[derive(Clone)]
pub(super) struct Held {
    pub(super) drive: Arc<Drive>,
    pub(super) file: Arc<dyn Shard>,
    /// It has the shards of all frames, as far as is known.
    pub(super) whole: bool,
}
#[derive(Default)]
pub(super) struct Inner {
    /// By their numbers. None: no drive that is here has it.
    pub(super) parts: Vec<Option<Held>>,
    pub(super) frames: Vec<Frame>,
    /// Frames that are lost, by where they begin: too few of their shards are right.
    pub(super) dead: BTreeSet<u32>,
    pub(super) len: u64,
    /// Where the next shard goes.
    pub(super) phys: u64,
    /// The checksum of its index, if it has one.
    pub(super) sealed: Option<u64>,
    /// A drive that is away may have what is not known here.
    pub(super) doubt: bool,
    /// Of a volume that was not ended, what its opening has found: how many parts there are, and the frames that fewer of them have, by where they begin.
    pub(super) had: Option<(usize, BTreeMap<u32, usize>)>,
}
impl Inner {
    /// The place of a frame, and how long it is.
    pub(super) fn frame(&self, i: usize) -> Got {
        let (f, next) = (self.frames[i], self.frames.get(i + 1));
        Got { i, at: f.at, len: next.map_or(self.len, |n| n.at as u64) as u32 - f.at, phys: f.phys, dead: self.dead.contains(&f.at) }
    }
    pub(super) fn whole(&self) -> usize {
        self.parts.iter().flatten().filter(|h| h.whole).count()
    }
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Got {
    pub(super) i: usize,
    pub(super) at: u32,
    pub(super) len: u32,
    pub(super) phys: u32,
    pub(super) dead: bool,
}
pub(in crate::storage) struct Spread {
    pub(super) id: u64,
    pub(super) code: Code,
    pub(super) all: Arc<Drives>,
    pub(super) inner: RwLock<Inner>,
    /// Held by who adds to it or writes a part anew. (Taken before `inner`.)
    pub(super) work: Mutex<()>,
    doomed: AtomicBool,
}
/// Bytes of parts, by their numbers.
type Shards = BTreeMap<usize, Vec<u8>>;

pub(super) fn few(d: usize, have: usize) -> io::Error {
    io::Error::new(ErrorKind::NotConnected, format!("too many drives with stored files are missing: {have} can be used, and it takes {d}"))
}
/// Does this say that a file has to be opened anew, as the machine with it has been started again?
pub(super) fn is_stale(e: &io::Error) -> bool {
    e.kind() == ErrorKind::StaleNetworkFileHandle
}
impl Spread {
    pub(super) fn of(all: Arc<Drives>, id: u64, code: Code, inner: Inner) -> Arc<Spread> {
        let s = Arc::new(Spread { id, code, all, inner: RwLock::new(inner), work: Mutex::new(()), doomed: AtomicBool::new(false) });
        s.all.knows(&s);
        s
    }
    /// Begins one on these drives, of which one that can't be written to gets its part later. Its names are on disk when this returns.
    pub(super) fn create(all: &Arc<Drives>, id: u64, drives: &[Arc<Drive>], p: usize) -> io::Result<Arc<Spread>> {
        let (n, set) = (drives.len(), all.set());
        let code = Code::new(n - p, p)?;
        let make = |(i, drive): (usize, &Arc<Drive>)| {
            let front = Front { d: n - p, p, part: i, vol: id, set }.write();
            drive.ask_if(drive.writes(), move |place| {
                let f = place.create(&name(id, i))?;
                f.write(0, &front)?;
                f.sync()?;
                place.sync()?;
                Ok(f)
            })
        };
        let asked: Vec<_> = drives.iter().enumerate().map(make).collect();
        let (mut parts, mut why) = (vec![], None);
        for (r, drive) in asked.into_iter().zip(drives) {
            match r.get() {
                Ok(file) => parts.push(Some(Held { drive: drive.clone(), file, whole: true })),
                Err(e) => {
                    drive.failed(&e);
                    parts.push(None);
                    if crate::base::sys::is_disk_full(&e) {
                        why = Some(e);
                    }
                }
            }
        }
        let have = parts.iter().flatten().count();
        let s = Spread::of(all.clone(), id, code, Inner { parts, phys: FRONT as u64, ..Inner::default() });
        if have < s.code.d || why.is_some() {
            s.doom();
            return Err(why.unwrap_or_else(|| few(s.code.d, have)));
        }
        Ok(s)
    }
    pub(super) fn see(&self) -> RwLockReadGuard<'_, Inner> {
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn change(&self) -> RwLockWriteGuard<'_, Inner> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn works(&self) -> MutexGuard<'_, ()> {
        self.work.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(in crate::storage) fn id(&self) -> u64 {
        self.id
    }
    pub(super) fn len(&self) -> u64 {
        self.see().len
    }
    pub(in crate::storage) fn doubt(&self) -> bool {
        self.see().doubt
    }
    /// Is every part there and whole, and all of it known?
    pub(super) fn goes_on(&self) -> bool {
        let i = self.see();
        i.sealed.is_none() && !i.doubt && i.dead.is_empty() && i.whole() == i.parts.len() && self.all.fits(i.parts.len(), self.code.p)
    }
    /// The volume at the end should not get more: a drive has missed something of it and is well again, or there are other drives now, so that the next one is
    /// safer.
    pub(in crate::storage) fn wants_end(&self) -> bool {
        if !self.is_in_place() {
            return true;
        }
        let i = self.see();
        i.whole() < i.parts.len() && (i.whole() < self.code.d || self.all.good() > i.parts.iter().flatten().filter(|h| h.whole && h.drive.writes()).count())
    }
    /// Is it on the drives that new ones go to, and in as many parts?
    pub(in crate::storage) fn is_in_place(&self) -> bool {
        let i = self.see();
        self.all.fits(i.parts.len(), self.code.p) && !i.parts.iter().flatten().any(|h| self.all.leaves(h.drive.id))
    }
    pub(super) fn write_end(&self, off: u64) -> Option<u64> {
        let i = self.see();
        let n = i.frames.partition_point(|f| f.at as u64 <= off);
        (off < i.len).then(|| i.frames.get(n).map_or(i.len, |f| f.at as u64))
    }
    /// Is something lost of these bytes?
    pub(in crate::storage) fn lacks_some(&self, off: u32, n: u32) -> bool {
        let i = self.see();
        let first = i.frames.partition_point(|f| f.at <= off).saturating_sub(1);
        let last = i.frames.partition_point(|f| f.at < off.saturating_add(n)).max(first);
        (first..last).any(|k| i.frame(k).dead)
    }
    /// How many drives could fail and these bytes could still be read, less than 0 if they can't be now, and how many at best. All that there is of them is read for
    /// this, as a part may have been made anew when some of the others were wrong already. And what was not whole when this was opened doesn't count: a copy that was
    /// being written when the server stopped may be on fewer drives than what it was made from.
    pub(in crate::storage) fn margin(&self, off: u32, n: u32) -> (i32, i32) {
        let (frames, had, parts) = {
            let i = self.see();
            let first = i.frames.partition_point(|f| f.at <= off).saturating_sub(1);
            let last = i.frames.partition_point(|f| f.at < off.saturating_add(n)).max(first);
            let frames: Vec<Got> = (first..last).map(|k| i.frame(k)).collect();
            let had = i.had.as_ref().map(|(all, fewer)| frames.iter().map(|f| fewer.get(&f.at).copied().unwrap_or(*all)).min().unwrap_or(0));
            (frames, had, i.parts.clone())
        };
        let count = frames.iter().map(|f| if f.dead { 0 } else { self.right_shards(&parts, f) }).min().unwrap_or(0);
        (count.min(had.unwrap_or(count)) as i32 - self.code.d as i32, self.code.p as i32)
    }
    /// How many whole parts have the same right attempt at this frame.
    fn right_shards(&self, parts: &[Option<Held>], f: &Got) -> usize {
        let (phys, n) = (f.phys as u64, HEAD + self.code.shard(f.len as usize));
        let whole = parts.iter().enumerate().filter_map(|(p, h)| Some((p, h.as_ref().filter(|h| h.whole && h.drive.reads())?)));
        let asked: Vec<_> = whole
            .map(|(p, h)| {
                let file = h.file.clone();
                (p, h.drive.ask(move |_| file.read(phys, n)))
            })
            .collect();
        let mut tries: BTreeMap<u64, usize> = BTreeMap::new();
        for (p, r) in asked {
            if let Some((h, _)) = r.get().ok().as_deref().and_then(|b| self.intact(p, f, b, 0)) {
                *tries.entry(h.try_).or_default() += 1;
            }
        }
        tries.into_values().max().unwrap_or(0)
    }
    pub(in crate::storage) fn doom(&self) {
        self.doomed.store(true, Release);
        self.all.gone(self.id);
    }
    pub(super) fn forget(&self) {
        for h in self.see().parts.iter().flatten() {
            let f = h.file.clone();
            drop(h.drive.ask_if(h.drive.reads(), move |_| {
                f.forget();
                Ok(())
            }));
        }
    }
    /// This part could not be read, or what it gives is wrong.
    pub(super) fn misread(&self, part: usize, h: &Held, e: &io::Error) {
        h.drive.misread(e);
        self.lacks(part, &h.file);
        if is_stale(e) {
            self.all.look_again();
        }
    }
    /// This part lacks something from now on.
    pub(super) fn lacks(&self, part: usize, of: &Arc<dyn Shard>) {
        let mut i = self.change();
        // (it may have been replaced meanwhile)
        if let Some(h) = i.parts[part].as_mut().filter(|h| Arc::ptr_eq(&h.file, of)) {
            h.whole = false;
        }
    }

    // ---- writing ----

    /// Adds bytes at `off`, which is its end, or where a frame begins: then what is there goes first.
    pub(super) fn append(&self, b: &[u8], off: u64) -> io::Result<()> {
        let _one = self.works();
        let (phys, len) = {
            let i = self.see();
            if i.sealed.is_some() || i.doubt {
                return Err(io::Error::other("nothing can be added to this volume"));
            }
            (i.phys, i.len)
        };
        if b.is_empty() {
            return Ok(());
        }
        let phys = if off == len { phys } else { self.cut_at(off)? };
        if off + b.len() as u64 > u32::MAX as u64 || phys + b.len() as u64 + HEAD as u64 > u32::MAX as u64 {
            return Err(ErrorKind::FileTooLarge.into());
        }
        let mut shards = self.code.cut(b, HEAD)?;
        let n = shards[0].len() - HEAD;
        let try_ = u64::from_le_bytes(random_bytes());
        for (part, s) in shards.iter_mut().enumerate() {
            let head = Head { n: n as u32, at: off as u32, len: b.len() as u32, try_, sum: shard_sum(&s[HEAD..]) };
            s[..HEAD].copy_from_slice(&head.write(self.id, part, phys));
        }
        let size = (HEAD + n) as u64;
        let mut shards = shards.into_iter();
        let (ok, full) = self.each_whole(&mut |_| {
            let s = shards.next().unwrap();
            Box::new(move |f: &dyn Shard| f.write(phys, &s))
        });
        if let Some(e) = full {
            return Err(e);
        }
        if ok < self.code.d {
            return Err(few(self.code.d, ok));
        }
        let mut i = self.change();
        i.parts.iter().flatten().for_each(|h| h.drive.wrote(size));
        i.frames.push(Frame { at: off as u32, phys: phys as u32 });
        (i.len, i.phys) = (off + b.len() as u64, phys + size);
        Ok(())
    }
    /// Has each part that is whole do something, and waits for all. Whoever fails is not whole any more, unless its disk was only full. How many did it, and whether
    /// a disk was full. (`f` is asked for each part, also for those that do nothing.)
    #[allow(clippy::type_complexity)]
    fn each_whole(&self, f: &mut dyn FnMut(usize) -> Box<dyn FnOnce(&dyn Shard) -> io::Result<()> + Send>) -> (usize, Option<io::Error>) {
        let parts = self.see().parts.clone();
        let (mut asked, mut late) = (vec![], vec![]);
        for (n, h) in parts.into_iter().enumerate() {
            let work = f(n);
            let Some(h) = h.filter(|h| h.whole) else { continue };
            if !h.drive.writes() {
                late.push((n, h));
                continue;
            }
            let file = h.file.clone();
            asked.push((n, h.drive.ask(move |_| work(&*file)), h));
        }
        late.iter().for_each(|(n, h)| self.lacks(*n, &h.file));
        let (mut ok, mut full) = (0, None);
        for (n, r, h) in asked {
            match r.get() {
                Ok(()) => ok += 1,
                Err(e) if crate::base::sys::is_disk_full(&e) => full = Some(e),
                Err(e) => {
                    h.drive.failed(&e);
                    self.lacks(n, &h.file);
                    if is_stale(&e) {
                        self.all.look_again();
                    }
                }
            }
        }
        (ok, full)
    }
    /// Takes the end away, from where a frame begins.
    pub(super) fn cut(&self, n: u64) -> io::Result<()> {
        let _one = self.works();
        if n > self.see().len {
            return Err(ErrorKind::Unsupported.into());
        }
        self.cut_at(n).map(|_| ())
    }
    fn cut_at(&self, n: u64) -> io::Result<u64> {
        let phys = {
            let mut i = self.change();
            if i.sealed.is_some() || i.doubt {
                return Err(io::Error::other("nothing can be taken from this volume"));
            }
            let keep = i.frames.partition_point(|f| (f.at as u64) < n);
            let ends = i.frames.get(keep).map_or(i.len, |f| f.at as u64);
            if ends != n {
                return Err(io::Error::other("a volume on several drives can only end where a write to it did"));
            }
            if let Some(f) = i.frames.get(keep).copied() {
                i.phys = f.phys as u64;
                i.frames.truncate(keep);
                i.dead.split_off(&f.at);
                i.len = n;
            }
            i.phys
        };
        // (also if nothing goes here: a write that failed may have left something behind the end)
        self.each_whole(&mut |_| Box::new(move |f: &dyn Shard| f.cut(phys)));
        Ok(phys)
    }
    /// Puts on disk what is in it.
    pub(super) fn sync(&self) -> io::Result<()> {
        // A part that has missed something before this is not among those that are asked, so whoever says yes has all that was there then.
        let (ok, full) = self.each_whole(&mut |_| Box::new(|f: &dyn Shard| f.sync()));
        match full {
            Some(e) => Err(e),
            None if ok < self.code.d => Err(few(self.code.d, ok)),
            None => Ok(()),
        }
    }
    /// Writes the index, now that all of it is on disk.
    pub(super) fn seal(&self) -> io::Result<()> {
        let _one = self.works();
        let (tail, phys) = {
            let i = self.see();
            if i.sealed.is_some() || i.doubt {
                return Ok(());
            }
            (Arc::new(index(self.id, &i)), i.phys)
        };
        let sum = sum_of(&tail);
        let (ok, full) = self.each_whole(&mut |_| {
            let tail = tail.clone();
            Box::new(move |f: &dyn Shard| {
                f.write(phys, &tail)?;
                f.sync()
            })
        });
        if let Some(e) = full {
            self.each_whole(&mut |_| Box::new(move |f: &dyn Shard| f.cut(phys)));
            return Err(e);
        }
        if ok > 0 {
            self.change().sealed = Some(sum);
        }
        Ok(())
    }

    // ---- reading ----

    /// Reads into the beginning of `b`, as far as goes well in one go. 0: `off` is its end. What is lost is zeros, which no checksum fits.
    pub(super) fn read_at(&self, b: &mut [u8], off: u64) -> io::Result<usize> {
        let (run, parts) = {
            let i = self.see();
            if off >= i.len || b.is_empty() {
                return Ok(0);
            }
            let first = i.frames.partition_point(|f| f.at as u64 <= off) - 1;
            let mut run = vec![i.frame(first)];
            // small frames come together
            while let Some(last) = run.last()
                && (last.at + last.len) as u64 - off < b.len() as u64
                && last.i + 1 < i.frames.len()
                && i.frames[last.i + 1].phys as u64 - run[0].phys as u64 <= RUN
            {
                run.push(i.frame(last.i + 1));
            }
            (run, i.parts.clone())
        };
        let mut at = 0;
        // of one frame alone it may be enough to read some of its shards
        let n = self.code.shard(run[0].len as usize);
        let want = if run.len() == 1 {
            let from = (off - run[0].at as u64) as usize;
            from / n..(run[0].len as usize).min(from + b.len()).div_ceil(n)
        } else {
            0..self.code.d
        };
        let shards = self.shards_of(&parts, &run, &want);
        for (k, f) in run.iter().enumerate() {
            let n = self.code.shard(f.len as usize);
            let good = self.together(&shards, f, (f.phys - run[0].phys) as usize, &want);
            let from = if k == 0 { (off - f.at as u64) as usize } else { 0 };
            let to = (f.len as usize).min(from + b.len() - at);
            let out = &mut b[at..at + to - from];
            let whole = if f.dead {
                None
            } else if good.is_some() {
                good
            } else {
                match self.gather(&parts, f, &want) {
                    // (what was read before this is of use all the same)
                    Err(_) if at > 0 => return Ok(at),
                    r => r?.map(|(_, all)| all.into_iter().enumerate().filter_map(|(i, s)| Some((i, s?))).collect()),
                }
            };
            match whole {
                None => out.fill(0),
                Some(all) => {
                    for p in from / n..to.div_ceil(n) {
                        let (a, z) = (from.max(p * n), to.min((p + 1) * n));
                        out[a - from..z - from].copy_from_slice(&all[&p][a - p * n..z - p * n]);
                    }
                }
            }
            at += to - from;
            if at == b.len() {
                break;
            }
        }
        Ok(at)
    }
    /// The bytes of these frames, heads included, from the parts that are wanted, as far as they can be had soon. Nothing, if one can't be had.
    fn shards_of(&self, parts: &[Option<Held>], run: &[Got], want: &std::ops::Range<usize>) -> Shards {
        let usable = |p: &usize| parts[*p].as_ref().is_some_and(|h| h.whole && h.drive.reads());
        // without those, any d parts serve as well
        let chosen: Vec<usize> = if want.clone().all(|p| usable(&p)) { want.clone().collect() } else { (0..parts.len()).filter(usable).take(self.code.d).collect() };
        let (first, last) = (run[0], run[run.len() - 1]);
        let n = (last.phys - first.phys) as usize + HEAD + self.code.shard(last.len as usize);
        let asked: Vec<_> = chosen
            .into_iter()
            .map(|p| {
                let h = parts[p].as_ref().unwrap();
                let file = h.file.clone();
                (p, h.drive.ask(move |_| file.read(first.phys as u64, n)))
            })
            .collect();
        // (whoever gives an error is asked again, and told of, by gather)
        asked.into_iter().filter_map(|(p, r)| Some((p, r.get_within(SOON)?.ok()?))).collect()
    }
    /// The shards of a frame that are wanted, out of what was read of some parts from `at` on. None: they don't tell.
    fn together(&self, all: &Shards, f: &Got, at: usize, want: &std::ops::Range<usize>) -> Option<Shards> {
        let mut good = Shards::new();
        let mut one = None;
        for (p, b) in all {
            if let Some((h, s)) = self.intact(*p, f, b, at)
                && *one.get_or_insert(h.try_) == h.try_
            {
                good.insert(*p, s.to_vec());
            }
        }
        if want.clone().all(|p| good.contains_key(&p)) {
            return Some(good);
        }
        if good.len() < self.code.d {
            return None;
        }
        let mut shards: Vec<Option<Vec<u8>>> = (0..self.code.d + self.code.p).map(|p| good.remove(&p)).collect();
        self.code.complete(&mut shards, false).ok()?;
        Some(shards.into_iter().enumerate().filter_map(|(p, s)| Some((p, s?))).collect())
    }
    /// The shard of this frame at `at` in what was read of a part, if it is what was written.
    pub(super) fn intact<'a>(&self, part: usize, f: &Got, b: &'a [u8], at: usize) -> Option<(Head, &'a [u8])> {
        let n = self.code.shard(f.len as usize);
        let b = b.get(at..at + HEAD + n)?;
        let h = Head::read(b, self.id, part, f.phys as u64)?;
        (h.n as usize == n && h.at == f.at && h.len == f.len && shard_sum(&b[HEAD..]) == h.sum).then_some((h, &b[HEAD..]))
    }
    /// The number of the attempt and all shards of a frame, of which at least those in `want` are there, from whichever parts have them. None: it is lost. An error: it can't be
    /// read now, but a drive that is away may have it. Parts whose shard is not right are noted.
    #[allow(clippy::type_complexity)]
    pub(super) fn gather(&self, parts: &[Option<Held>], f: &Got, want: &std::ops::Range<usize>) -> io::Result<Option<(u64, Vec<Option<Vec<u8>>>)>> {
        let n = HEAD + self.code.shard(f.len as usize);
        let phys = f.phys as u64;
        let (mut asked, mut away) = (vec![], 0);
        for (p, h) in parts.iter().enumerate() {
            match h {
                Some(h) if h.drive.reads() => {
                    let file = h.file.clone();
                    asked.push((p, h, h.drive.ask(move |_| file.read(phys, n))));
                }
                // (asked about this one alone: it may be back in a moment, and then none would seem to be missing)
                Some(h) => away += !self.all.leaves(h.drive.id) as usize,
                None => away += self.all.incomplete() as usize,
            }
        }
        // the same attempt has to be in d of them
        let mut met: BTreeMap<u64, Vec<(usize, Vec<u8>)>> = BTreeMap::new();
        let mut unread = 0;
        for patient in [false, true] {
            let mut slow = vec![];
            for (p, h, r) in asked {
                let got = if patient {
                    r.get()
                } else if let Some(got) = r.get_within(SOON) {
                    got
                } else {
                    slow.push((p, h, r));
                    continue;
                };
                match got {
                    Ok(b) => match self.intact(p, f, &b, 0) {
                        Some((head, s)) => met.entry(head.try_).or_default().push((p, s.to_vec())),
                        None if h.whole => {
                            self.misread(p, h, &io::Error::new(ErrorKind::InvalidData, "what it gives is not what was written"));
                        }
                        None => {}
                    },
                    Err(e) => {
                        unread += 1;
                        self.misread(p, h, &e);
                    }
                }
            }
            asked = slow;
            if met.values().any(|s| s.len() >= self.code.d) {
                break;
            }
        }
        let most = met.values().map(|s| s.len()).max().unwrap_or(0);
        let Some((try_, good)) = met.into_iter().find(|(_, s)| s.len() >= self.code.d) else {
            return if most + away + unread >= self.code.d { Err(few(self.code.d, most)) } else { Ok(None) };
        };
        let mut all: Vec<Option<Vec<u8>>> = vec![None; self.code.d + self.code.p];
        good.into_iter().for_each(|(p, s)| all[p] = Some(s));
        if want.clone().any(|p| all[p].is_none()) {
            self.code.complete(&mut all, want.end > self.code.d)?;
        }
        Ok(Some((try_, all)))
    }
}
/// Deletes a part for good: one that came back with a power cut would be there on fewer drives than it was, beside what has taken its place.
pub(super) fn delete(p: &dyn super::Place, name: &str) -> io::Result<()> {
    p.remove(name)?;
    p.sync()
}
impl Drop for Spread {
    fn drop(&mut self) {
        if !self.doomed.load(Acquire) {
            return;
        }
        // Nobody reads it any more. What can't be deleted now goes when the drive is looked at next (pool.rs).
        let (id, i) = (self.id, self.inner.get_mut().unwrap_or_else(|e| e.into_inner()));
        for (n, h) in i.parts.drain(..).enumerate() {
            if let Some(h) = h {
                let all = self.all.clone();
                drop(h.drive.ask_if(h.drive.reads(), move |p| delete(p, &name(id, n)).inspect_err(|_| all.look_again())));
            }
        }
    }
}
/// The index of a volume, as it stands at the end of each part.
pub(super) fn index(vol: u64, i: &Inner) -> Vec<u8> {
    let mut b = Vec::with_capacity(i.frames.len() * ENTRY + TAIL);
    for f in &i.frames {
        for x in [f.at, f.phys, i.dead.contains(&f.at) as u32] {
            b.extend_from_slice(&x.to_le_bytes());
        }
    }
    let sum = hash_bytes(vol ^ 14, &b);
    let mut t = [0; TAIL];
    t[..8].copy_from_slice(MAGIC_INDEX);
    t[8..16].copy_from_slice(&i.phys.to_le_bytes());
    t[16..24].copy_from_slice(&i.len.to_le_bytes());
    t[24..28].copy_from_slice(&(i.frames.len() as u32).to_le_bytes());
    t[48..56].copy_from_slice(&sum.to_le_bytes());
    let sum = hash_bytes(vol ^ 15, &t[..56]);
    t[56..].copy_from_slice(&sum.to_le_bytes());
    b.extend_from_slice(&t);
    b
}
/// The checksum in the end of an index.
pub(super) fn sum_of(b: &[u8]) -> u64 {
    rd64(&b[b.len() - 16..])
}
/// What the last bytes of a part of `len` bytes say of its index. None: it has none.
pub(super) struct Index {
    pub(super) at: u64,
    pub(super) len: u64,
    count: usize,
    pub(super) sum: u64,
}
impl Index {
    pub(super) fn find(vol: u64, tail: &[u8]) -> Option<Index> {
        let ok = tail.len() == TAIL && tail[..8] == *MAGIC_INDEX && hash_bytes(vol ^ 15, &tail[..56]) == rd64(&tail[56..]);
        ok.then(|| Index { at: rd64(&tail[8..]), len: rd64(&tail[16..]), count: rd32(&tail[24..]) as usize, sum: rd64(&tail[48..]) })
    }
    pub(super) fn size(&self) -> usize {
        self.count * ENTRY
    }
    /// The frames, and those of them that are lost. None: it is damaged.
    pub(super) fn frames(&self, vol: u64, b: &[u8]) -> Option<(Vec<Frame>, BTreeSet<u32>)> {
        if b.len() != self.size() || hash_bytes(vol ^ 14, b) != self.sum {
            return None;
        }
        let mut dead = BTreeSet::new();
        let one = |e: &[u8]| {
            let f = Frame { at: rd32(e), phys: rd32(&e[4..]) };
            if rd32(&e[8..]) != 0 {
                dead.insert(f.at);
            }
            f
        };
        Some((b.chunks_exact(ENTRY).map(one).collect(), dead))
    }
}

//! Tables that a start need not read: their pieces come from a file when somebody first looks at them.
//!
//! A server that stops writes its lookup tables as they are (see saved.rs). The next one only learns where the pieces lie, so it opens
//! as quickly with a hundred million documents as with a thousand, and what nobody asks for takes no memory. A piece is checked when it
//! is read. From then on it is memory like any other: nothing is ever given back to the file.
//!
//! Reading one takes a look at a disk, and whoever comes for the same piece meanwhile waits for it. An SSD takes a tenth of a
//! millisecond for that, a disk with an arm a hundred times as long, and writes that go all over a table would crawl for minutes. So on
//! such a disk everything is read right after the start, in the order of the file: see Db::bring_in().
use crate::types::bson::{hash_bytes, rd32, rd64};
use crate::base::fail;
use crate::base::lock::Mutex;
use crate::storage::tight::{self, Kind};
use std::fs::File;
use crate::base::sys::{self, FileExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering::*};
use std::time::Instant;

/// How many pieces came from a file, and for how many of them the disk took long.
static READS: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
/// So many microseconds are long. (The tests take every disk for a slow one.)
const LONG: u128 = if cfg!(feature = "tiny-segments") { 0 } else { 2000 };
/// Does it take a disk with an arm to bring pieces? One that is only busy for a moment is none.
pub fn far() -> bool {
    let [all, long] = [&READS[0], &READS[1]].map(|n| n.load(Relaxed));
    long >= 2 && long > all / 4
}
/// So much is read at a time, before others may have the disk's arm.
pub const LOT: u64 = 8 << 20;

/// A file with pieces, for as long as a table still needs one.
pub struct Pages {
    file: File,
    path: PathBuf,
}
/// Where a piece is: offset, length, hash.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Piece {
    pub at: u64,
    pub len: u32,
    /// And unpacked (tight.rs), about.
    pub size: u32,
    pub sum: u64,
}
/// Bytes that a Piece takes in a file.
pub const PIECE: usize = 24;
impl Piece {
    pub fn put(&self, o: &mut Vec<u8>) {
        o.extend_from_slice(&self.at.to_le_bytes());
        o.extend_from_slice(&self.len.to_le_bytes());
        o.extend_from_slice(&self.size.to_le_bytes());
        o.extend_from_slice(&self.sum.to_le_bytes());
    }
    pub fn get(b: &[u8]) -> Piece {
        Piece { at: rd64(b), len: rd32(&b[8..]), size: rd32(&b[12..]), sum: rd64(&b[16..]) }
    }
}
pub fn put_list(all: &[Piece], o: &mut Vec<u8>) {
    o.extend_from_slice(&(all.len() as u32).to_le_bytes());
    all.iter().for_each(|p| p.put(o));
}
pub fn get_list(b: &mut &[u8]) -> Option<Vec<Piece>> {
    let n = num(b)? as usize;
    Some(b.split_off(..n.checked_mul(PIECE)?)?.chunks_exact(PIECE).map(Piece::get).collect())
}
/// The next number of what a file has.
pub fn num(b: &mut &[u8]) -> Option<u32> {
    Some(rd32(b.split_off(..4)?))
}
pub fn long(b: &mut &[u8]) -> Option<u64> {
    Some(rd64(b.split_off(..8)?))
}
impl Pages {
    pub fn new(file: File, path: &Path) -> Arc<Pages> {
        Arc::new(Pages { file, path: path.into() })
    }
    /// Reads what is no piece, and notes how long the disk takes.
    pub fn head(&self, b: &mut [u8], at: u64) -> std::io::Result<()> {
        let start = Instant::now();
        self.file.read_exact_at(b, at)?;
        READS[0].fetch_add(1, Relaxed);
        if start.elapsed().as_micros() > LONG {
            READS[1].fetch_add(1, Relaxed);
        }
        Ok(())
    }
    pub fn read(&self, p: &Piece) -> std::io::Result<Vec<u8>> {
        let mut b = vec![0; p.len as usize];
        self.head(&mut b, p.at)?;
        if hash_bytes(p.at, &b) != p.sum { Err(std::io::Error::other("it is damaged")) } else { Ok(b) }
    }
    /// Has the system read these pieces into its cache, those that lie side by side in one go. Faults are told when a piece is used.
    pub fn fetch(&self, all: &[Piece]) {
        let mut b = vec![0; 1 << 20];
        let runs = || all.chunk_by(|a, b| a.at + a.len as u64 == b.at).map(|r| (r[0].at, r[r.len() - 1].at + r[r.len() - 1].len as u64));
        let steps = |(from, to): (u64, u64)| (from..to).step_by(1 << 20).map(move |at| (at, (to - at).min(1 << 20)));
        runs().flat_map(steps).for_each(|(at, n)| sys::read_soon(&self.file, at, n));
        for (at, n) in runs().flat_map(steps) {
            _ = self.file.read_exact_at(&mut b[..n as usize], at);
        }
    }
    /// The system need not keep these any longer.
    pub fn leave(&self, all: &[Piece]) {
        all.chunk_by(|a, b| a.at + a.len as u64 == b.at).for_each(|r| sys::drop_cache(&self.file, r[0].at, r.iter().map(|p| p.len as u64).sum()));
    }
    /// Is this still the file of that name, and has nobody else a link to it? Its length, then.
    pub fn own(&self) -> Option<u64> {
        let now = File::open(&self.path).ok()?;
        (sys::identity(&now).ok()? == sys::identity(&self.file).ok()? && sys::names(&now).ok()? == 1).then_some(now.metadata().ok()?.len())
    }
    /// The next start does without the file.
    #[cold]
    fn lost(&self, why: &str) -> ! {
        _ = std::fs::remove_file(&self.path);
        fail::stop(format_args!("the saved indexes in {} can't be read at some place: {why}. No document is lost: start the server again, and it builds them from the documents", self.path.display()))
    }
}

/// What tables are made of.
pub trait Item: Sized {
    /// How several of them get smaller.
    const KIND: Kind;
    fn write(&self, o: &mut Vec<u8>);
    /// None: this is not what write() makes.
    fn read(b: &mut &[u8]) -> Option<Self>;
}

const AWAY: u8 = 0;
/// In memory, and the same as in the file.
const HERE: u8 = 1;
/// In memory, and somebody may have changed it.
const OTHER: u8 = 2;
/// The part of a table that may still be in the file only.
struct Rest {
    from: Arc<Pages>,
    pieces: Vec<Piece>,
    /// Items in a piece, as a power of two, and in all of them.
    per: u32,
    n: usize,
    states: Box<[AtomicU8]>,
    /// Who reads a piece holds one of these.
    busy: [Mutex<()>; 16],
}
/// A table of any kind, for whoever brings all of it.
pub trait Fetch {
    /// The pieces from the `from`th on that are not here, up to a LOT of them, and where to go on. None: that was the end.
    fn away(&self, from: usize) -> Option<(Arc<Pages>, Vec<Piece>, usize)>;
    /// Brings those of these pieces that are not here. A damaged one stays where it is: it stops the server only if somebody needs it.
    fn bring_in(&self, which: std::ops::Range<usize>);
}
impl<T: Item> Fetch for Table<T> {
    fn away(&self, from: usize) -> Option<(Arc<Pages>, Vec<Piece>, usize)> {
        let r = self.rest.as_ref().filter(|r| from < r.pieces.len())?;
        let (mut all, mut n, mut k) = (vec![], 0, from);
        while k < r.pieces.len() && n < LOT {
            if r.states[k].load(Acquire) == AWAY {
                all.push(r.pieces[k]);
                n += r.pieces[k].len as u64;
            }
            k += 1;
        }
        Some((r.from.clone(), all, k))
    }
    fn bring_in(&self, which: std::ops::Range<usize>) {
        let Some(r) = &self.rest else { return };
        for k in which.start..which.end.min(r.pieces.len()) {
            if r.states[k].load(Acquire) == AWAY {
                _ = self.bring(r, k);
            }
        }
    }
}
/// A list whose items may still be in a file.
pub struct Table<T> {
    /// Those that are away are zeros, and nobody may see them.
    v: Vec<T>,
    rest: Option<Box<Rest>>,
}
impl<T> Default for Table<T> {
    fn default() -> Table<T> {
        Table { v: vec![], rest: None }
    }
}
impl<T> From<Vec<T>> for Table<T> {
    fn from(v: Vec<T>) -> Table<T> {
        Table { v, rest: None }
    }
}
impl<T> Drop for Table<T> {
    fn drop(&mut self) {
        let Some(r) = &self.rest else { return };
        let n = self.v.len();
        // SAFETY: from here on nobody drops them but this: those that are there, once each.
        unsafe {
            self.v.set_len(0);
            let p = self.v.as_mut_ptr();
            (0..n).filter(|i| *i >= r.n || r.states[i >> r.per].load(Acquire) != AWAY).for_each(|i| std::ptr::drop_in_place(p.add(i)));
        }
    }
}
impl<T: Item> Table<T> {
    /// A list of `n` items that lie in these pieces, `per` in each.
    pub fn open(from: &Arc<Pages>, pieces: Vec<Piece>, per: usize, n: usize) -> Option<Table<T>> {
        if n == 0 {
            return Some(Table::default());
        }
        if !per.is_power_of_two() || pieces.len() != n.div_ceil(per) {
            return None;
        }
        let layout = std::alloc::Layout::array::<T>(n).ok()?;
        // SAFETY: memory of just this size and kind. Its items get their values before anyone looks at them, see need(). Zeros that
        // nobody touches cost nothing.
        let v = unsafe {
            let p = std::alloc::alloc_zeroed(layout).cast::<T>();
            if p.is_null() {
                std::alloc::handle_alloc_error(layout);
            }
            Vec::from_raw_parts(p, n, n)
        };
        let states = pieces.iter().map(|_| AtomicU8::new(AWAY)).collect();
        let per = per.ilog2();
        Some(Table { v, rest: Some(Box::new(Rest { from: from.clone(), pieces, per, n, states, busy: Default::default() })) })
    }
    #[inline(always)]
    pub fn len(&self) -> usize {
        self.v.len()
    }
    /// The item at a place, which has to be there.
    #[inline(always)]
    pub fn at(&self, i: usize) -> &T {
        assert!(i < self.v.len());
        if let Some(r) = &self.rest {
            self.need(r, i);
        }
        // SAFETY: inside the list, and need() has seen to it that it has a value.
        unsafe { &*self.v.as_ptr().add(i) }
    }
    #[inline]
    pub fn get(&self, i: usize) -> Option<&T> {
        (i < self.v.len()).then(|| self.at(i))
    }
    /// The same, unless it is still in the file.
    #[inline]
    pub fn peek(&self, i: usize) -> Option<&T> {
        let there = i < self.v.len() && self.rest.as_ref().is_none_or(|r| i >= r.n || r.states[i >> r.per].load(Acquire) != AWAY);
        there.then(|| self.at(i))
    }
    #[inline(always)]
    pub fn at_mut(&mut self, i: usize) -> &mut T {
        assert!(i < self.v.len());
        if let Some(r) = &self.rest {
            self.need(r, i);
            if i < r.n {
                r.states[i >> r.per].store(OTHER, Relaxed);
            }
        }
        // SAFETY: as in at(), and nobody else has the list.
        unsafe { &mut *self.v.as_mut_ptr().add(i) }
    }
    #[inline(always)]
    fn need(&self, r: &Rest, i: usize) {
        if i < r.n && r.states[i >> r.per].load(Acquire) == AWAY {
            self.bring(r, i >> r.per).unwrap_or_else(|e| r.from.lost(&e.to_string()));
        }
    }
    #[cold]
    #[inline(never)]
    fn bring(&self, r: &Rest, k: usize) -> std::io::Result<()> {
        let _one = r.busy[k % r.busy.len()].lock().unwrap_or_else(|e| e.into_inner());
        if r.states[k].load(Acquire) != AWAY {
            return Ok(());
        }
        let bad = || std::io::Error::other("it does not say what it must");
        let mut b = Vec::with_capacity((r.pieces[k].size as usize).min(1 << 24));
        tight::unpack(&r.from.read(&r.pieces[k])?, &mut b).ok_or_else(bad)?;
        let first = k << r.per;
        let n = (1 << r.per).min(r.n - first);
        // all of them before any gets its place: the file may hold something else
        let mut b = &b[..];
        let all: Option<Vec<T>> = (0..n).map(|_| T::read(&mut b)).collect();
        let all = all.filter(|_| b.is_empty()).ok_or_else(bad)?;
        for (j, x) in all.into_iter().enumerate() {
            // SAFETY: inside the list. Nobody looks at these before the state says that they are there, and only who holds the lock
            // writes them, once.
            unsafe { self.v.as_ptr().cast_mut().add(first + j).write(x) };
        }
        r.states[k].store(HERE, Release);
        Ok(())
    }
    pub fn push(&mut self, x: T) {
        self.v.push(x);
    }
    /// All of it, as a plain list from now on.
    pub fn all(&mut self) -> &mut Vec<T> {
        if let Some(r) = &self.rest {
            self.fill().unwrap_or_else(|e| r.from.lost(&e.to_string()));
            self.rest = None;
        }
        &mut self.v
    }
    /// Reads what is not there yet, and tells whether the file has it.
    pub fn fill(&self) -> std::io::Result<()> {
        let Some(r) = &self.rest else { return Ok(()) };
        (0..r.pieces.len()).filter(|&k| r.states[k].load(Acquire) == AWAY).try_for_each(|k| self.bring(r, k))
    }
    /// Bytes that this file has of the list, and how many of them still say the same.
    pub fn same(&self, from: &Arc<Pages>) -> [u64; 2] {
        let mut n = [0; 2];
        if let Some(r) = self.rest.as_ref().filter(|r| Arc::ptr_eq(&r.from, from)) {
            for (p, s) in r.pieces.iter().zip(&r.states) {
                n[0] += p.len as u64;
                n[1] += if s.load(Relaxed) == OTHER { 0 } else { p.len as u64 };
            }
        }
        n
    }
    /// Those that are there.
    pub fn there(&self) -> impl Iterator<Item = &T> {
        (0..self.v.len()).filter_map(|i| self.peek(i))
    }
    /// Memory of the list itself, and about what its items will hold that are still in the file.
    pub fn mem(&self) -> usize {
        let away = self.rest.as_ref().map_or(0, |r| r.pieces.iter().zip(&r.states).filter(|(_, s)| s.load(Relaxed) == AWAY).map(|(p, _)| p.size as usize).sum());
        self.v.capacity() * size_of::<T>() + away
    }
    /// Writes all items in pieces of `per`. What nobody has changed stays where it is if this is the same file, and else what nobody
    /// has looked at goes from one file to the other as it is.
    pub fn save(&self, per: usize, o: &mut Out) -> std::io::Result<Vec<Piece>>
    where
        T: Sync,
    {
        enum To<'a> {
            Stay(Piece),
            Copy(&'a Pages, Piece),
            Pack,
        }
        let count = self.v.len().div_ceil(per);
        let end = |k: usize| ((k + 1) * per).min(self.v.len());
        let adds = o.adds.clone();
        let how = |k: usize| {
            let Some(r) = self.rest.as_ref().filter(|r| 1 << r.per == per && end(k) == ((k + 1) * per).min(r.n)) else { return To::Pack };
            match r.states[k].load(Acquire) {
                OTHER => To::Pack,
                _ if adds.as_ref().is_some_and(|f| Arc::ptr_eq(f, &r.from)) => To::Stay(r.pieces[k]),
                AWAY => To::Copy(&r.from, r.pieces[k]),
                _ => To::Pack,
            }
        };
        let pack = |ks: &[usize]| -> Vec<(Vec<u8>, u32)> {
            let mut b = vec![];
            let one = |k: &usize| {
                b.clear();
                (k * per..end(*k)).for_each(|i| self.at(i).write(&mut b));
                let mut z = vec![];
                tight::pack(T::KIND, &b, &mut z);
                (z, b.len() as u32)
            };
            ks.iter().map(one).collect()
        };
        let mut all = Vec::with_capacity(count);
        for first in (0..count).step_by(AT_ONCE) {
            let lot: Vec<To> = (first..count.min(first + AT_ONCE)).map(&how).collect();
            let change: Vec<usize> = lot.iter().enumerate().filter(|(_, h)| matches!(h, To::Pack)).map(|(i, _)| first + i).collect();
            let mut packed = on_all_cores(&change, &pack).into_iter();
            for h in lot {
                all.push(match h {
                    To::Stay(p) => p,
                    To::Copy(from, p) => Piece { size: p.size, ..o.put(&from.read(&p)?)? },
                    To::Pack => {
                        let (z, size) = packed.next().unwrap();
                        Piece { size, ..o.put(&z)? }
                    }
                });
            }
        }
        Ok(all)
    }
}
/// So many pieces are packed at a time, as they take memory until they are written.
const AT_ONCE: usize = 512;
/// What `f` makes of the parts of a list, in their order. Nobody else needs the cores while the server stops.
fn on_all_cores<T: Send>(all: &[usize], f: impl Fn(&[usize]) -> Vec<T> + Sync) -> Vec<T> {
    let threads = if all.len() < 16 { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get()).min(all.len() / 8) };
    let mut parts = all.chunks(all.len().div_ceil(threads).max(1));
    let Some(mine) = parts.next() else { return vec![] };
    std::thread::scope(|s| {
        let f = &f;
        let others: Vec<_> = parts.map(|p| (p, std::thread::Builder::new().spawn_scoped(s, move || f(p)))).collect();
        let mut o = f(mine);
        for (p, t) in others {
            // (without a thread it only takes longer)
            o.extend(t.map_or_else(|_| f(p), |t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e))));
        }
        o
    })
}

/// A file that is being written, piece by piece.
pub struct Out {
    file: File,
    at: u64,
    /// It gets longer, and tables that came from it need not write what has not changed.
    adds: Option<Arc<Pages>>,
    /// What has yet to go to the file.
    wait: Vec<u8>,
}
impl Out {
    pub fn new(file: File) -> Out {
        Out { file, at: 0, adds: None, wait: vec![] }
    }
    /// Writes on behind what this file has.
    pub fn behind(file: File, from: &Arc<Pages>) -> std::io::Result<Out> {
        let at = file.metadata()?.len();
        Ok(Out { at, adds: Some(from.clone()), ..Out::new(file) })
    }
    pub fn at(&self) -> u64 {
        self.at
    }
    pub fn raw(&mut self, b: &[u8]) -> std::io::Result<()> {
        self.wait.extend_from_slice(b);
        self.at += b.len() as u64;
        if self.wait.len() >= 1 << 20 { self.push() } else { Ok(()) }
    }
    pub fn put(&mut self, b: &[u8]) -> std::io::Result<Piece> {
        let p = Piece { at: self.at, len: b.len() as u32, size: b.len() as u32, sum: hash_bytes(self.at, b) };
        self.raw(b)?;
        Ok(p)
    }
    fn push(&mut self) -> std::io::Result<()> {
        self.file.write_all_at(&self.wait, self.at - self.wait.len() as u64)?;
        self.wait.clear();
        Ok(())
    }
    /// Puts all of it on disk, and the file's beginning after that if it already had another.
    pub fn done(mut self, head: &[u8]) -> std::io::Result<()> {
        self.push()?;
        if self.adds.is_some() {
            self.file.sync_data()?;
        }
        self.file.write_all_at(head, 0)?;
        self.file.sync_data()
    }
}

/// What `save` writes, in a file that nobody else has. `old`: behind what this one has.
#[cfg(test)]
pub fn try_out(old: Option<&Arc<Pages>>, save: impl FnOnce(&mut Out)) -> Arc<Pages> {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if let Some(f) = old {
        let mut o = Out::behind(f.file.try_clone().unwrap(), f).unwrap();
        save(&mut o);
        o.done(b"").unwrap();
        return f.clone();
    }
    let p = std::env::temp_dir().join(format!("kalki-lazy-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
    let f = File::options().read(true).write(true).create(true).truncate(true).open(&p).unwrap();
    std::fs::remove_file(&p).unwrap();
    let mut o = Out::new(f.try_clone().unwrap());
    save(&mut o);
    o.done(b"").unwrap();
    Pages::new(f, &p)
}

#[cfg(test)]
mod tests {
    use super::*;
    impl Item for Box<u32> {
        const KIND: Kind = Kind::Other;
        fn write(&self, o: &mut Vec<u8>) {
            o.extend_from_slice(&u32::to_le_bytes(**self));
        }
        fn read(b: &mut &[u8]) -> Option<Self> {
            num(b).map(Box::new)
        }
    }
    fn saved(t: &Table<Box<u32>>, old: Option<&Arc<Pages>>) -> (Arc<Pages>, Vec<Piece>) {
        let mut all = vec![];
        let f = try_out(old, |o| {
            let from = o.at();
            all = t.save(8, o).unwrap();
            // most of a long one has not been changed
            assert!(old.is_none() || t.len() < 100 || o.at() - from < 220);
        });
        (f, all)
    }
    /// Whatever has been looked at, changed or added, the list says what a plain one does, and so does the next file.
    #[test]
    fn like_a_list() {
        for n in [0usize, 1, 7, 8, 9, 100] {
            let mut want: Vec<Box<u32>> = (0..n as u32).map(Box::new).collect();
            let (f, all) = saved(&Table::from(want.clone()), None);
            let mut t = Table::open(&f, all.clone(), 8, n).unwrap();
            assert!(t.there().next().is_none());
            assert!(Table::<Box<u32>>::open(&f, all, 8, n + 8).is_none());
            for i in (0..n).step_by(30) {
                assert_eq!(t.at(i), &want[i]);
                assert!(t.peek(i).is_some());
                (*t.at_mut(i), want[i]) = (Box::new(9999), Box::new(9999));
            }
            for x in 0..9 {
                t.push(Box::new(x));
                want.push(Box::new(x));
            }
            let old = saved(&t, Some(&f));
            let u: Table<Box<u32>> = Table::open(&old.0, old.1.clone(), 8, want.len()).unwrap();
            let (file, some, to) = u.away(1).unwrap_or_else(|| (old.0.clone(), vec![], 1));
            file.fetch(&some);
            u.bring_in(1..to);
            assert!(u.away(1).is_none_or(|a| a.1.is_empty()) && u.peek(0).is_none());
            assert!((8..want.len()).all(|i| u.peek(i) == Some(&want[i])));
            let mut u: Table<Box<u32>> = Table::open(&old.0, old.1, 8, want.len()).unwrap();
            assert_eq!(u.all(), &want);
            let (f, all) = saved(&t, None);
            let mut u = Table::open(&f, all, 8, want.len()).unwrap();
            std::thread::scope(|s| {
                for k in 0..4 {
                    let (u, want) = (&u, &want);
                    s.spawn(move || (0..want.len()).for_each(|i| assert_eq!(u.get((i * 13 + k) % want.len()), Some(&want[(i * 13 + k) % want.len()]))));
                }
            });
            assert_eq!(u.all(), &want);
            assert_eq!(t.all(), &want);
        }
    }
}

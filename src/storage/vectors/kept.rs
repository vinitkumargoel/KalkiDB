//! The bits on disk, so that a start need not make them anew. A server writes them when it stops in good order, together with the file
//! "start" (saved/image.rs): "<id>.vec" for each collection. Both get the same number, so the next start knows whether nothing has
//! changed since. After a crash the bits are made anew.
//!
//! File: MAGIC, the number, the collection's UUID, how many there are, and each of them; at the end a hash of all before.
use super::groups::{Centers, Groups};
use super::{BEHIND, Codes, Spec, affords, behind, code, follow, lost};
use crate::base::sys;
use crate::search::def::Similarity;
use crate::storage::lazy::{long, num};
use crate::storage::log::Log;
use crate::storage::store::{Coll, Data, Db};
use crate::types::bson::*;
use code::{Heads, SIDE, Turn};
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MAGIC: &[u8; 8] = b"KALKIVE1";
const PIECE: usize = 1 << 20;

/// A file that is right if it has this number.
pub(crate) struct Waiting {
    path: PathBuf,
    stamp: u64,
    uuid: [u8; 16],
}
fn path(dir: &Path, id: u32) -> PathBuf {
    dir.join(format!("{id:08x}.vec"))
}
/// The file for a collection, if there is one: then all changes from here on are to be marked.
pub(in crate::storage) fn waiting(dir: &Path, c: &Coll, stamp: u64, d: &Data) {
    let path = path(dir, c.id);
    if path.exists() {
        d.ids.vectors.reach(d.ids.len() as u32);
        *d.vectors.waiting.lock().unwrap() = Some(Waiting { path, stamp, uuid: c.uuid });
    }
}
/// Deletes the files that nobody waits for.
pub(super) fn sweep(db: &Db) {
    let files = std::fs::read_dir(&db.dir).into_iter().flatten().flatten().map(|f| f.path());
    let files: Vec<PathBuf> = files.filter(|f| f.extension().is_some_and(|x| x == "vec")).collect();
    if files.is_empty() {
        return;
    }
    let wanted: Vec<PathBuf> = db.colls().iter().filter_map(|c| c.look().ok()?.vectors.waiting.lock().unwrap().as_ref().map(|w| w.path.clone())).collect();
    files.iter().filter(|f| !wanted.contains(f)).for_each(|f| _ = std::fs::remove_file(f));
}
/// Writes, and adds up the hash.
struct Out(File, u64);
impl Out {
    fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.1 = hash_bytes(self.1, b);
        self.0.write_all(b)
    }
    fn all<T, const N: usize>(&mut self, all: &[T], bytes: impl Fn(&T) -> [u8; N]) -> io::Result<()> {
        all.chunks(PIECE / N).try_for_each(|some| self.put(some.iter().flat_map(&bytes).collect::<Vec<u8>>().as_slice()))
    }
}
struct In(File, u64);
impl In {
    fn get(&mut self, n: usize) -> io::Result<Vec<u8>> {
        let mut b = vec![0; n];
        self.0.read_exact(&mut b)?;
        self.1 = hash_bytes(self.1, &b);
        Ok(b)
    }
    fn all<T, const N: usize>(&mut self, n: usize, from: impl Fn(&[u8; N]) -> T) -> io::Result<Vec<T>> {
        let mut all = Vec::with_capacity(n);
        while all.len() < n {
            let b = self.get((n - all.len()).min(PIECE / N) * N)?;
            all.extend(b.as_chunks().0.iter().map(&from));
        }
        Ok(all)
    }
}
/// Leaves the bits of a collection for the next server, which nobody changes any more.
pub(in crate::storage) fn leave(c: &Coll, d: &Data, log: &Log, dir: &Path, stamp: u64) {
    let Ok(mut all) = d.vectors.all.write() else { return };
    all.retain(|c| c.made);
    if all.is_empty() || lost(&all, d) || behind(&all, d) > BEHIND {
        return;
    }
    while behind(&all, d) > 0 {
        follow(&mut all, d, log, BEHIND, (false, true));
    }
    if log.tight_for(all.iter().map(|c| c.held as u64).sum()) {
        return;
    }
    let to = path(dir, c.id);
    if let Err(e) = write(&to, &c.uuid, stamp, &all) {
        _ = std::fs::remove_file(&to);
        eprintln!("saving what searches for vectors in {} use failed: {e}. It is made anew after the next start", c.ns);
    }
}
fn write(to: &Path, uuid: &[u8; 16], stamp: u64, all: &[Codes]) -> io::Result<()> {
    let mut o = Out(sys::private_to_write(to)?, 0);
    let mut b = MAGIC.to_vec();
    b.extend_from_slice(&stamp.to_le_bytes());
    b.extend_from_slice(uuid);
    b.extend_from_slice(&(all.len() as u32).to_le_bytes());
    o.put(&b)?;
    for c in all {
        let mut b = vec![];
        let groups = c.groups.as_ref().map_or(0, |g| g.centers.len());
        for n in [c.spec.dims, c.spec.similarity as usize, c.rows, c.then, c.spec.path.len(), groups] {
            b.extend_from_slice(&(n as u64).to_le_bytes());
        }
        o.put(&b)?;
        o.put(c.spec.path.as_bytes())?;
        o.all(&c.middle, |x| x.to_le_bytes())?;
        let Some(g) = &c.groups else {
            for some in c.heads.chunks(PIECE / Heads::SIZE) {
                let mut b = Vec::with_capacity(some.len() * Heads::SIZE);
                some.iter().for_each(|h| h.put(&mut b));
                o.put(&b)?;
            }
            c.bits.chunks(PIECE).try_for_each(|b| o.put(b))?;
            continue;
        };
        // the blocks of each group follow each other then
        o.all(g.centers.all(), |x| x.to_le_bytes())?;
        o.all(&g.lists, |l| (l.rows as u64).to_le_bytes())?;
        let blocks: Vec<usize> = g.lists.iter().flat_map(|l| &l.blocks).map(|b| *b as usize).collect();
        for some in blocks.chunks(64) {
            let mut b = vec![];
            some.iter().for_each(|i| c.heads[*i].put(&mut b));
            some.iter().for_each(|i| b.extend_from_slice(&c.bits[i * c.size()..][..c.size()]));
            some.iter().flat_map(|i| &g.rids[i * SIDE..][..SIDE]).for_each(|r| b.extend_from_slice(&r.to_le_bytes()));
            o.put(&b)?;
        }
    }
    let sum = o.1;
    o.put(&sum.to_le_bytes())
}
impl Waiting {
    /// What the file has. It is gone then, as what it says will not be true for long.
    pub(super) fn read(&self) -> Option<Vec<Codes>> {
        let all = self.open();
        _ = std::fs::remove_file(&self.path);
        all
    }
    fn open(&self) -> Option<Vec<Codes>> {
        let f = File::open(&self.path).ok()?;
        let size = f.metadata().ok()?.len() as usize;
        if !affords(size) {
            return None;
        }
        let mut f = In(f, 0);
        let b = f.get(36).ok()?;
        if b[..8] != *MAGIC || rd64(&b[8..]) != self.stamp || b[16..32] != self.uuid {
            return None;
        }
        let mut all = vec![];
        for _ in 0..num(&mut &b[32..])? {
            let b = f.get(48).ok()?;
            let mut b = &b[..];
            let mut next = || Some(long(&mut b)? as usize);
            let (dims, kind, rows, then, name, groups) = (next()?, next()?, next()?, next()?, next()?, next()?);
            if [dims, rows, name, groups].iter().any(|n| *n > size) {
                return None;
            }
            let similarity = [Similarity::Cosine, Similarity::Euclidean, Similarity::Dot].into_iter().find(|s| *s as usize == kind)?;
            let path = String::from_utf8(f.get(name).ok()?).ok()?;
            let middle = f.all(code::bits(dims), |b| f32::from_le_bytes(*b)).ok()?;
            let mut c = Codes::of(Spec { path, dims, similarity }, Turn::new(dims), middle, then);
            c.rows = rows;
            if groups > 0 {
                c.groups = Some(grouped(&mut c, groups, size, &mut f)?);
                c.made = true;
                all.push(c);
                continue;
            }
            let blocks = rows.div_ceil(SIDE);
            while c.heads.len() < blocks {
                let b = f.get((blocks - c.heads.len()).min(PIECE / Heads::SIZE) * Heads::SIZE).ok()?;
                c.heads.extend(b.chunks_exact(Heads::SIZE).map(Heads::get));
            }
            c.bits.reserve_exact(blocks * c.size());
            while c.bits.len() < blocks * c.size() {
                let n = (blocks * c.size() - c.bits.len()).min(PIECE);
                c.bits.extend(f.get(n).ok()?);
            }
            c.odd = c.heads.iter().map(|h| (0..SIDE).filter(|i| h.is_odd(*i)).count()).sum();
            c.made = true;
            all.push(c);
        }
        let sum = f.1;
        (rd64(&f.get(8).ok()?) == sum).then_some(all)
    }
}
/// What the file has of bits with groups.
fn grouped(c: &mut Codes, groups: usize, most: usize, f: &mut In) -> Option<Groups> {
    let bits = c.middle.len();
    let centers = Centers::new(bits, f.all(groups.checked_mul(bits).filter(|n| *n < most)?, |b| f32::from_le_bytes(*b)).ok()?);
    let lists = f.all(groups + 2, |b| u64::from_le_bytes(*b) as usize).ok()?;
    if lists.iter().any(|n| *n > c.rows) {
        return None;
    }
    let blocks: usize = lists.iter().map(|n| n.div_ceil(SIDE)).sum();
    let (size, mut rids) = (c.size(), vec![]);
    c.heads.reserve_exact(blocks);
    c.bits.reserve_exact(blocks * size);
    rids.reserve_exact(blocks * SIDE);
    while c.heads.len() < blocks {
        let n = (blocks - c.heads.len()).min(64);
        let b = f.get(n * (Heads::SIZE + size + 4 * SIDE)).ok()?;
        let (heads, b) = b.split_at(n * Heads::SIZE);
        let (bits, places) = b.split_at(n * size);
        c.heads.extend(heads.chunks_exact(Heads::SIZE).map(Heads::get));
        c.bits.extend_from_slice(bits);
        rids.extend(places.as_chunks().0.iter().map(|b| u32::from_le_bytes(*b)));
    }
    c.odd = lists[groups];
    Groups::from(centers, &lists, rids, c.rows)
}

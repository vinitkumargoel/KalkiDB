//! Indexes saved on disk, so that a start need not build them from the documents again.
//!
//! The log stays the only truth. A start reads and checks all of it, as ever; what is saved only spares it to make keys and to sort
//! them. Losing these files costs time and nothing else, so nothing waits for them to be on disk, and any doubt about one means that
//! the indexes are built as if it were not there.
//!
//! There is one file for a collection: "<id>.idx". It says how far the log went when it was begun (log::Points) and lists the entries
//! that _ids and indexes had. A start believes an entry only if the newest version of its document lies before that point, and if the
//! log still has all that was in it when the file was done (see there). The entries of all other documents are dropped, and made anew from
//! the documents. This also covers what was written while the file was: writers need not wait for longer than it takes to copy a
//! piece, because entries of the documents they change are not believed, while those of all others stay where they are in the order.
//!
//! File: MAGIC, then frames: u32 length, u64 hash of the content that goes on from the frame before, content. That begins with a letter:
//! H what this is (u64 source, u32 collection, its UUID, the key of hashes, points), P _ids by hash, D an index and its definition, L leaves of it, F its end,
//! X the end of one that was dropped meanwhile, E the end and how far the log went by then. Without that the file is of no use.
use crate::types::bson::*;
use crate::storage::btree::Loader;
use crate::storage::index::{Def, Index};
use crate::storage::log::{Log, Point, Points};
use crate::storage::spec::Kind;
use crate::storage::store::{Coll, Data, Db};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

mod image;
pub use image::{Left, fast, had_catalog};

const MAGIC: &[u8; 8] = b"KALKIDX1";
/// All the source this program is made of: another one may make other keys. See build.rs.
const SOURCE: &str = env!("KALKIDB_SOURCE");
const TINY: bool = cfg!(feature = "tiny-segments");
/// The indexes of smaller collections are built in no time, as a rule.
const LEAST: usize = if TINY { 20 } else { 10_000 };
/// Unless their documents take more than this, as images do: to build an index, all of them are read from the disk once more.
const LARGE: u64 = if TINY { 64 << 10 } else { 64 << 20 };
/// And when the data doesn't fit in memory, those of all but the smallest are saved. What a small collection has may lie scattered
/// among everything else, and then as much is read for it as for a large one.
const FEW: usize = if TINY { 5 } else { 100 };
/// Are the indexes of a collection with so many documents and bytes built in no time?
fn quick(n: usize, bytes: u64, log: &Log) -> bool {
    n < LEAST && bytes < LARGE && (n < FEW || !log.is_wide())
}
/// Bytes copied while a collection is locked.
const PIECE: usize = 256 << 10;
/// While the server runs, the file of a collection is replaced this often at most.
const OFTEN: Duration = if TINY { Duration::ZERO } else { Duration::from_secs(60) };
/// After so many bytes they are put on disk, so that a flush of the log never has to wait for all of a large file.
const FLUSH: u64 = 16 << 20;
/// Documents that are looked up in what was loaded, as a test.
const TESTED: usize = if TINY { 5 } else { 1000 };
/// Fewer when they are large, as with images: about so many bytes in all, but never less than 5.
const TESTED_BYTES: usize = 16 << 20;

/// What is known of a collection's file.
#[derive(Default)]
pub struct Kept {
    /// Data::changes() when it was begun, less what it lacked then. None: there is no file that is of use.
    mark: Option<u64>,
    /// The segment that the log ended in then. A start does without the file when that is gone.
    seq: u64,
    /// Which indexes it has.
    defs: u64,
    /// When it was last written, or that failed.
    at: Option<Instant>,
    /// It has tables (saved/image.rs), some of which may not have been read yet.
    pages: Option<Arc<crate::storage::lazy::Pages>>,
    /// Where they are, if they say just what is in memory as long as nothing changes.
    tables: Option<crate::storage::lazy::Piece>,
}
fn path(dir: &Path, id: u32) -> PathBuf {
    dir.join(format!("{id:08x}.idx"))
}
/// The part of a definition that keys depend on.
fn shape(def: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    iter(def).filter(|e| !matches!(e.key, b"expireAfterSeconds" | b"hidden")).for_each(|e| o.el(&e));
    o.end(d);
    o
}
fn shapes<'a>(defs: impl Iterator<Item = &'a [u8]>) -> u64 {
    defs.fold(1, |h, d| hash_bytes(h, &shape(d)))
}
/// Keys of places are worked out with sines and roots, which the system's library may round in another way after an update.
fn steady(d: &Def) -> bool {
    !matches!(d.kind, Kind::Geo(_))
}

// ---- writing ----

struct Out {
    file: File,
    sum: u64,
    b: Vec<u8>,
    /// Bytes since the last flush. None: nobody else needs the disk.
    fresh: Option<u64>,
}
impl Out {
    fn begin(&mut self, kind: u8) -> &mut Vec<u8> {
        self.b.clear();
        self.b.extend_from_slice(&[0; 12]);
        self.b.push(kind);
        &mut self.b
    }
    fn end(&mut self) -> io::Result<()> {
        self.sum = hash_bytes(self.sum, &self.b[12..]);
        let n = self.b.len() as u32 - 12;
        self.b[..4].copy_from_slice(&n.to_le_bytes());
        self.b[4..12].copy_from_slice(&self.sum.to_le_bytes());
        self.file.write_all(&self.b)?;
        if let Some(f) = &mut self.fresh {
            *f += self.b.len() as u64;
            if *f >= FLUSH {
                *f = 0;
                self.file.sync_data()?;
            }
        }
        Ok(())
    }
}
/// Bytes of a Point.
const PLACE: usize = 20;
/// Bytes of the last frame.
const END: usize = 12 + 1 + PLACE;
fn put_place(b: &mut Vec<u8>, p: &Point) {
    b.extend_from_slice(&p.seq.to_le_bytes());
    b.extend_from_slice(&p.pos.to_le_bytes());
    b.extend_from_slice(&p.chain.to_le_bytes());
}
fn place(b: &[u8]) -> Point {
    Point { seq: rd64(b), pos: rd32(&b[8..]), chain: rd64(&b[12..]) }
}
/// Writes the file of a collection. None: that was dropped or got another name meanwhile.
fn write(c: &Coll, log: &Log, to: &Path, busy: bool) -> io::Result<Option<Kept>> {
    let file = crate::base::sys::private_to_write(to)?;
    let mut o = Out { file, sum: 0, b: Vec::with_capacity(PIECE * 5 / 4), fresh: busy.then_some(0) };
    o.file.write_all(MAGIC)?;
    let look = || Some(c.read()).filter(|_| !c.is_dropped());
    let b = o.begin(b'H');
    let Some(d) = look() else { return Ok(None) };
    // Whoever writes to the log about this collection has it locked until what is in memory says the same.
    let points = log.points();
    let mark = d.changes();
    let names: Vec<String> = d.ready().filter(|i| steady(&i.def)).map(|i| i.def.name.clone()).collect();
    let defs = shapes(d.ready().map(|i| i.def.to_doc()).collect::<Vec<_>>().iter().map(|x| &x[..]));
    drop(d);
    b.extend_from_slice(&SOURCE.parse::<u64>().unwrap().to_le_bytes());
    b.extend_from_slice(&c.id.to_le_bytes());
    b.extend_from_slice(&c.uuid);
    hash_key(None).iter().for_each(|k| b.extend_from_slice(&k.to_le_bytes()));
    points.iter().for_each(|p| put_place(b, p));
    o.end()?;
    let mut from = Some(0);
    while let Some(at) = from {
        let b = o.begin(b'P');
        let Some(d) = look() else { return Ok(None) };
        from = d.ids.listing(at, PIECE, b);
        drop(d);
        o.end()?;
    }
    for name in names {
        let (mut from, mut more, mut begun) = (vec![], true, false);
        while more {
            let Some(d) = look() else { return Ok(None) };
            let Some(i) = d.ready().find(|i| i.def.name == name && steady(&i.def)) else {
                drop(d);
                if begun {
                    o.begin(b'X');
                    o.end()?;
                }
                break;
            };
            if !begun {
                begun = true;
                o.begin(b'D').extend_from_slice(&i.def.to_doc());
                drop(d);
                o.end()?;
                continue;
            }
            more = i.tree.leaves(&mut from, PIECE, o.begin(b'L'));
            let end = (!more).then(|| flags(i));
            drop(d);
            o.end()?;
            if let Some(f) = end {
                o.begin(b'F').extend_from_slice(&f);
                o.end()?;
            }
        }
    }
    let end = log.points().pop().unwrap_or_default();
    put_place(o.begin(b'E'), &end);
    o.end()?;
    if busy {
        o.file.sync_data()?;
    }
    Ok(Some(Kept { mark: Some(mark), seq: end.seq, defs, at: Some(Instant::now()), pages: None, tables: None }))
}
/// What an index knows about its keys besides them. It only ever learns more, so this is true of all keys copied before.
fn flags(i: &Index) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.bool("multikey", i.multikey);
    o.bool("cut", i.cut);
    o.raw(ARRAY, b"arrays", &V::array(i.arrays.iter().map(|a| V::i64(*a as i64))).b);
    o.raw(ARRAY, b"seen", &V::array(i.seen.iter().map(|s| V::i64(s.load(Relaxed) as i64))).b);
    o.raw(ARRAY, b"paths", &V::array(i.paths.iter().map(|p| V::str(p))).b);
    o.end(d);
    o
}

// ---- reading ----

struct In {
    file: File,
    sum: u64,
    b: Vec<u8>,
}
impl In {
    /// The next frame's letter; `b` has what follows. None: the file is damaged or ends too early.
    fn next(&mut self) -> Option<u8> {
        let mut h = [0; 12];
        self.file.read_exact(&mut h).ok()?;
        let n = rd32(&h) as usize;
        if n == 0 || n > 1 << 28 {
            return None;
        }
        self.b.clear();
        // (no more memory than there are bytes, whatever the length says)
        (&mut self.file).take(n as u64).read_to_end(&mut self.b).ok()?;
        self.sum = hash_bytes(self.sum, &self.b);
        (self.b.len() == n && self.sum == rd64(&h[4..])).then(|| self.b[0])
    }
}
/// A file that may be of use, once the log has been read.
pub struct Found {
    path: PathBuf,
    id: u32,
    uuid: [u8; 16],
    /// _ids are listed by hashes made with this key.
    key: [u64; 3],
    /// Where to read on.
    at: u64,
    sum: u64,
    /// It has tables instead of frames.
    tables: bool,
}
/// Reads one or the other.
enum Source {
    Frames(In),
    Tables(image::Frames),
}
impl Source {
    fn next(&mut self) -> Option<u8> {
        match self {
            Source::Frames(f) => f.next(),
            Source::Tables(f) => f.next(),
        }
    }
    fn b(&self) -> &[u8] {
        match self {
            Source::Frames(f) => &f.b,
            Source::Tables(f) => &f.b,
        }
    }
}
fn head(path: &Path) -> Option<(Found, Points)> {
    let mut f = In { file: File::open(path).ok()?, sum: 0, b: vec![] };
    let mut m = [0; 8];
    f.file.read_exact(&mut m).ok()?;
    if m == *image::TABLES {
        return image::found(path).filter(|f| path == self::path(path.parent().unwrap_or(path), f.0.id));
    }
    if m != *MAGIC || f.next()? != b'H' || f.b.len() < 53 || rd64(&f.b[1..]) != SOURCE.parse().ok()? {
        return None;
    }
    let from = f.b[53..].chunks_exact(PLACE).map(place).collect();
    let found = Found { path: path.into(), id: rd32(&f.b[9..]), uuid: f.b[13..29].try_into().ok()?, key: std::array::from_fn(|i| rd64(&f.b[29 + 8 * i..])), at: f.file.stream_position().ok()?, sum: f.sum, tables: false };
    // (reading it all will tell whether this is really the last frame)
    let mut last = [0; END];
    f.file.seek(io::SeekFrom::End(-(END as i64))).ok()?;
    f.file.read_exact(&mut last).ok()?;
    (path == self::path(path.parent()?, found.id)).then_some((found, Points { from, end: place(&last[13..]) }))
}
/// Looks for the files in a directory, and deletes those that are of no use to this program.
pub fn find(dir: &Path) -> io::Result<(Vec<Found>, Vec<Points>)> {
    let (mut all, mut points) = (vec![], vec![]);
    for e in std::fs::read_dir(dir)?.flatten() {
        let (p, name) = (e.path(), e.file_name());
        let name = name.to_string_lossy();
        if name.strip_suffix(".new").unwrap_or(&name).strip_suffix(".idx").is_none_or(|n| n.len() != 8) {
            continue;
        }
        match head(&p).filter(|_| !name.ends_with(".new")) {
            Some((f, at)) => {
                all.push(f);
                points.push(at);
            }
            None => _ = std::fs::remove_file(p),
        }
    }
    // As a rule they all have the same key. If not, all but the largest have to do without their lists of _ids.
    hash_key(all.iter().max_by_key(|f| std::fs::metadata(&f.path).map_or(0, |m| m.len())).map(|f| f.key));
    Ok((all, points))
}
/// The documents whose newest version was there when the file was begun.
struct Good {
    bits: Vec<u64>,
    n: usize,
}
impl Good {
    #[inline]
    fn has(&self, place: usize) -> bool {
        self.bits.get(place / 64).is_some_and(|b| b >> (place % 64) & 1 != 0)
    }
}
impl Found {
    pub fn id(&self) -> u32 {
        self.id
    }
    pub fn delete(&self) {
        _ = std::fs::remove_file(&self.path);
    }
    /// Loads what was saved of a collection whose documents are known, and brings it up to date. `points`: those the log agrees with.
    /// Returns the indexes that were there, by their place in `defs`. None: there is nothing of use, and nothing has changed.
    pub fn load(&self, c: &Coll, d: &mut Data, log: &Log, defs: &[Def], points: &Points) -> Option<HashMap<usize, Index>> {
        if self.uuid != c.uuid {
            return None;
        }
        let known = log.known(points);
        let mut good = Good { bits: vec![0; d.ids.len().div_ceil(64)], n: 0 };
        let mut changed = vec![];
        for (p, rid) in d.ids.all().enumerate() {
            match d.ids.off(rid) {
                Some(off) if known.has(off) && d.patched.get(&rid).is_none_or(|p| known.has(*p)) => {
                    good.bits[p / 64] |= 1 << (p % 64);
                    good.n += 1;
                }
                Some(_) => changed.push(rid),
                None => {}
            }
        }
        // building anew is about as fast
        if quick(2 * good.n, d.bytes, log) || changed.len() > good.n {
            return None;
        }
        if self.key == *hash_key(None) {
            d.0.ids.begin(good.n + changed.len());
        }
        let r = self.read(d, log, defs, &good, &changed, points.end).and_then(|r| if tested(d, log, &r.0) { Ok(r) } else { Err("a test found other keys") });
        let (all, lacks) = match r {
            Ok(r) => r,
            Err(why) => {
                eprintln!("{} is not used: {why}. Building the indexes of {} again", self.path.display(), c.ns);
                d.0.ids.unlink();
                return None;
            }
        };
        let have = if all.len() == defs.iter().filter(|d| steady(d)).count() { shapes(defs.iter().map(|d| d.to_doc()).collect::<Vec<_>>().iter().map(|x| &x[..])) } else { 0 };
        *d.0.kept.get_mut().unwrap() = Kept { mark: Some(d.changes().wrapping_sub(lacks as u64)), seq: points.end.seq, defs: have, at: None, pages: None, tables: None };
        Some(all)
    }
    /// Returns the indexes, and how many documents the file knew nothing of, or too much.
    fn read(&self, d: &mut Data, log: &Log, defs: &[Def], good: &Good, changed: &[u32], end: Point) -> Result<(HashMap<usize, Index>, usize), &'static str> {
        const DAMAGED: &str = "it is damaged";
        let mut f = if self.tables {
            Source::Tables(image::Frames::open(&self.path).ok_or(DAMAGED)?)
        } else {
            let mut f = In { file: File::open(&self.path).map_err(|_| DAMAGED)?, sum: self.sum, b: vec![] };
            f.file.seek(io::SeekFrom::Start(self.at)).map_err(|_| DAMAGED)?;
            Source::Frames(f)
        };
        let shapes: Vec<Vec<u8>> = defs.iter().map(|d| if steady(d) { shape(&d.to_doc()) } else { vec![] }).collect();
        let (mut last, mut kept, mut stale) = (0, 0, 0);
        let same = self.key == *hash_key(None);
        let mut all = HashMap::new();
        // the index that is being read, unless nobody wants it
        let mut now: Option<(usize, Loader, Vec<Vec<u8>>)> = None;
        loop {
            match f.next().ok_or(DAMAGED)? {
                b'P' => {
                    for e in f.b()[1..].chunks_exact(8) {
                        let (h, rid) = (rd32(e), rd32(&e[4..]));
                        if h < last || h >> 30 != 0 {
                            return Err("its list of _ids is out of order");
                        }
                        last = h;
                        if good.has(d.ids.place(rid)) {
                            kept += 1;
                            if same {
                                d.0.ids.entry(h, rid);
                            }
                        } else {
                            stale += 1;
                        }
                    }
                }
                b'D' => {
                    let s = shape(validate(&f.b()[1..]).map_err(|_| DAMAGED)?);
                    now = shapes.iter().position(|x| *x == s).map(|i| (i, Loader::new(), vec![]));
                }
                b'L' => {
                    if let Some((_, l, bad)) = &mut now {
                        l.add(&f.b()[1..], |rid| good.has(d.ids.place(rid)), bad).ok_or("an index is out of order")?;
                    }
                }
                b'F' => {
                    if let Some((i, l, bad)) = now.take()
                        && let Some(x) = finish(d, log, &defs[i], l, bad, good.n + changed.len(), validate(&f.b()[1..]).map_err(|_| DAMAGED)?, changed)?
                    {
                        all.insert(i, x);
                    }
                }
                b'X' => now = None,
                b'E' if f.b().len() == 1 + PLACE && place(&f.b()[1..]) == end => break,
                _ => return Err(DAMAGED),
            }
        }
        if kept != good.n {
            return Err("it lacks documents");
        }
        if same { d.0.ids.end(log, changed) } else { d.0.ids.join(d.ids.table(log)) }
        Ok((all, changed.len().max(stale)))
    }
}
const ODD: &str = "an index does not say what it must";
/// An index that knows what flags() has written.
fn known(mut i: Index, flags: &[u8]) -> Result<Index, &'static str> {
    i.multikey = opt_bool(flags, "multikey", false);
    i.cut = opt_bool(flags, "cut", false);
    let list = |k: &[u8]| get(flags, k).map(|e| e.items().map(|x| V::of(x)).collect::<Vec<_>>());
    let nums = |k: &[u8]| Some(list(k)?.iter().map(|x| x.el().as_i64().unwrap_or(0) as u64).collect::<Vec<_>>());
    i.arrays = nums(b"arrays").ok_or(ODD)?;
    let seen = nums(b"seen").ok_or(ODD)?;
    if seen.len() != i.seen.len() {
        return Err(ODD);
    }
    i.seen.iter_mut().zip(seen).for_each(|(a, b)| *a.get_mut() = b as u8);
    i.paths = list(b"paths").ok_or(ODD)?.iter().filter_map(|x| x.el().as_str().map(Box::from)).collect();
    Ok(i)
}
/// Completes a loaded index. None: it has to be built, as most of it has changed.
fn finish(d: &Data, log: &Log, def: &Def, l: Loader, bad: Vec<Vec<u8>>, docs: usize, flags: &[u8], changed: &[u32]) -> Result<Option<Index>, &'static str> {
    let mut i = Index::new(Def::parse(&def.to_doc()).map_err(|_| ODD)?);
    i.tree = l.done();
    if bad.len() > i.tree.len / 2 {
        return Ok(None);
    }
    i = known(i, flags)?;
    for k in &bad {
        if !i.tree.remove(k) {
            return Err("an index lacks a key");
        }
    }
    let mut asked = crate::storage::log::Asked::default();
    for &rid in changed {
        d.ids.off(rid).iter().for_each(|&off| asked.ask(log, off));
        // An error here is one for build() to tell of.
        let Some(Ok(k)) = d.doc(log, rid).map(|x| i.keys(x)) else { return Ok(None) };
        if i.def.unique && k.v.iter().any(|k| !i.holders(k).is_empty()) {
            return Ok(None);
        }
        i.put(k, rid);
    }
    // where every document has one key, none may be missing
    let one = matches!(i.def.kind, Kind::Plain) && i.def.partial.is_none() && !i.def.sparse && !i.multikey;
    if one && i.tree.len != docs { Err("an index lacks keys") } else { Ok(Some(i)) }
}
/// Looks up some documents, spread over the collection. The file is what a program wrote that is the same as this one; this is for
/// what nobody has thought of.
fn tested(d: &Data, log: &Log, all: &HashMap<usize, Index>) -> bool {
    let step = (d.ids.len() / TESTED.min(TESTED_BYTES / d.usual()).max(5)).max(1);
    let mut b = vec![];
    let some: Vec<u32> = (0..d.ids.len()).step_by(step).map(|p| d.ids.at(p as i64)).collect();
    // from the disk in one go, which takes far less time than one after the other
    let mut want = vec![];
    some.iter().for_each(|r| _ = d.lacks(log, [*r].into_iter(), &mut want));
    crate::storage::log::fetch(&mut want);
    some.into_iter().all(|rid| {
        let Some(doc) = d.doc(log, rid) else { return true };
        let found = d.loose || get(doc, b"_id").is_some_and(|id| d.find_id(log, &id) == Some(rid));
        found
            && all.values().all(|i| {
                i.keys(doc).is_ok_and(|k| {
                    k.v.into_iter().all(|mut k| {
                        k.extend_from_slice(&rid.to_be_bytes());
                        i.tree.read(i.tree.seek(&k), &mut b) && b == k
                    })
                })
            })
    })
}

// ---- when ----

impl Db {
    /// Saves the indexes of collections that have changed a good deal since that was last done. `closing`: the server stops, and all
    /// writes are on disk already. Then everything is saved as it is, for a start that need not read the data.
    pub fn save_indexes(&self, closing: bool) {
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        if crate::storage::gate::shut() {
            return; // someone copies the files
        }
        // (where the newest segment is written through a map, the time of its last change says little)
        if closing && !crate::base::sys::DIRECT {
            return self.leave();
        }
        let all: Vec<Arc<Coll>> = self.catalog().iter().flat_map(|c| c.colls.values().cloned()).collect();
        let full = self.log.tight();
        for c in all {
            let d = c.read();
            let (n, little) = (d.ids.count, quick(d.ids.count, d.bytes, &self.log));
            let k = d.kept.lock().unwrap();
            let there = k.mark.is_some();
            let lag = k.mark.filter(|_| self.log.holds(k.seq)).map_or(u64::MAX, |m| d.changes().wrapping_sub(m));
            let other = there && k.defs != shapes(c.read_defs().iter().map(|x| &x[..]));
            let soon = !closing && k.at.is_some_and(|t| t.elapsed() < OFTEN);
            drop(k);
            if little || full {
                // nothing there is needed as little as these files
                drop(d);
                if there {
                    self.forget_saved(&c);
                }
                continue;
            }
            if soon || !other && lag <= n as u64 / if closing { 256 } else { 2 } {
                continue;
            }
            let size = d.ids.mem() + d.ready().map(|i| i.tree.mem()).sum::<usize>();
            drop(d);
            if self.log.tight_for(size as u64) {
                continue;
            }
            let (to, new) = (path(&self.dir, c.id), path(&self.dir, c.id).with_extension("idx.new"));
            let r = write(&c, &self.log, &new, !closing).and_then(|r| {
                if r.is_some() {
                    std::fs::rename(&new, &to)?;
                }
                Ok(r)
            });
            match r {
                Ok(Some(k)) => *c.read().kept.lock().unwrap() = k,
                r => {
                    _ = std::fs::remove_file(&new);
                    c.read().kept.lock().unwrap().at = Some(Instant::now());
                    if let Err(e) = r {
                        eprintln!("saving the indexes of {} failed: {e}. The next start may take longer", c.ns);
                    }
                }
            }
        }
    }
    /// Deletes what is saved of a collection.
    fn forget_saved(&self, c: &Coll) {
        _ = std::fs::remove_file(path(&self.dir, c.id));
        *c.read().kept.lock().unwrap() = Kept::default();
    }
    /// The same for others than save_indexes(). They must not have the collection locked.
    pub fn unsave(&self, c: &Coll) {
        let _one = self.saving.lock().unwrap_or_else(|e| e.into_inner());
        self.forget_saved(c);
    }
}

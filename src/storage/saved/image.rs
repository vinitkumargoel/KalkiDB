//! What a server leaves behind when it stops in good order, so that the next one need not read the data to know where everything is.
//!
//! The lookup tables of a collection go to its file as they lie in memory, in pieces, and "start" says the rest: what the data files
//! looked like then (log/known.rs), and where the tables are. The next start believes it if every data file and the catalog are
//! still what they were. It reads this one file and a little of the others, and pieces of the tables as somebody needs them (lazy.rs).
//!
//! If anything is different, as after a crash, "start" is of no use. The files with the tables still are: see Found, which takes of them
//! what the log agrees with.
//!
//! Both kinds of files begin alike: a magic, a Piece that says where to read on, and a hash of these. A file with tables is written
//! anew, or gets the pieces that have changed added behind it and then another beginning, so a crash in between leaves what was there.
use crate::types::bson::*;
use crate::storage::index::{Def, Index};
use crate::storage::log::{Log, Point, Points};
use crate::storage::store::{Coll, Data, Db};
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::path::Path;
use super::{Found, Kept, PLACE, SOURCE, flags, path, place, put_place, quick, shape, shapes};
use std::sync::Arc;
use std::time::{Duration, Instant};
use crate::storage::ids::Ids;
use crate::storage::btree::Tree;
use crate::storage::lazy::{self, Pages, Piece, long, num};
use crate::storage::store::{Fast, id_def_of};
use crate::base::{chance::random_u64, sys};
use crate::storage::vectors;

pub(super) const TABLES: &[u8; 8] = b"KALKIDX2";
const START: &[u8; 8] = b"KALKIST1";
const HEAD: usize = 40;

fn head(magic: &[u8; 8], p: &Piece) -> Vec<u8> {
    let mut o = magic.to_vec();
    p.put(&mut o);
    let sum = hash_bytes(3, &o);
    o.extend_from_slice(&sum.to_le_bytes());
    o
}
/// Opens a file of this kind, and reads what its beginning points to.
fn open(path: &Path, magic: &[u8; 8]) -> Option<(Arc<Pages>, Vec<u8>)> {
    let file = File::options().read(true).write(true).open(path).ok()?;
    let f = Pages::new(file, path);
    let mut h = [0; HEAD];
    f.head(&mut h, 0).ok()?;
    if h[..8] != *magic || hash_bytes(3, &h[..32]) != rd64(&h[32..]) {
        return None;
    }
    let b = f.read(&Piece::get(&h[8..])).ok()?;
    Some((f, b))
}
/// What the keys of an index depend on besides this program: how the system's library rounds, which may differ between machines, too.
fn rounding() -> u64 {
    let some = (1..500).map(|i| i as f64 * 0.012_345_678_9);
    some.fold(1, |h, x| [x.sin(), x.cos(), x.tan(), (x / 7.0).asin(), (x / 7.0).acos(), x.atan2(1.7), x.sqrt(), x.exp(), x.ln()].iter().fold(h, |h, y| hash_bytes(h, &y.to_le_bytes())))
}
fn put_part(o: &mut Vec<u8>, b: &[u8]) {
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(b);
}
fn part<'a>(b: &mut &'a [u8]) -> Option<&'a [u8]> {
    let n = num(b)? as usize;
    b.split_off(..n)
}

/// Length and time of the last change of the file with the tables of a collection.
fn sign(dir: &Path, id: u32) -> io::Result<[u64; 2]> {
    Ok(crate::storage::log::sign(&std::fs::metadata(path(dir, id))?))
}

/// The tables of a collection.
pub struct Tables {
    bytes: u64,
    ids: Ids,
    /// See Data::patched.
    patched: HashMap<u32, u64>,
    /// Definition, what flags() said, keys. The last one is that of _ids in their order, if `ordered`.
    idx: Vec<(Vec<u8>, Vec<u8>, Tree)>,
    ordered: bool,
}
impl Tables {
    fn write(d: &Data, to: &mut lazy::Out, o: &mut Vec<u8>) -> io::Result<()> {
        o.extend_from_slice(&d.bytes.to_le_bytes());
        d.ids.save(to, o)?;
        o.extend_from_slice(&(d.patched.len() as u32).to_le_bytes());
        for (rid, at) in &d.patched {
            o.extend_from_slice(&rid.to_le_bytes());
            o.extend_from_slice(&at.to_le_bytes());
        }
        let by_id = d.by_id.as_deref().filter(|i| i.done());
        for n in [d.ready().count() + by_id.is_some() as usize, by_id.is_some() as usize] {
            o.extend_from_slice(&(n as u32).to_le_bytes());
        }
        for i in d.ready().chain(by_id) {
            put_part(o, &i.def.to_doc());
            put_part(o, &flags(i));
            i.tree.save(to, o)?;
        }
        Ok(())
    }
    fn read(from: &Arc<Pages>, b: &mut &[u8]) -> Option<Tables> {
        let (bytes, ids) = (long(b)?, Ids::open(from, b)?);
        let patched = (0..num(b)?).map(|_| Some((num(b)?, long(b)?))).collect::<Option<_>>()?;
        let (n, ordered) = (num(b)?, num(b)? == 1);
        let idx = (0..n).map(|_| Some((validate(part(b)?).ok()?.to_vec(), validate(part(b)?).ok()?.to_vec(), Tree::open(from, b)?))).collect::<Option<_>>()?;
        Some(Tables { bytes, ids, patched, idx, ordered })
    }
    /// What a collection with these indexes has. None: these are not the ones that were saved.
    fn into_data(mut self, c: &Coll, defs: &[Def]) -> Option<Data> {
        let mut d = Data::default();
        d.0.bytes = self.bytes;
        d.0.largest = self.bytes.min(1 << 24) as usize; // (the table doesn't say it)
        let by_id = if self.ordered { self.idx.pop() } else { None };
        if self.idx.len() != defs.len() {
            return None;
        }
        for (def, (was, flags, tree)) in defs.iter().zip(self.idx) {
            if shape(&def.to_doc()) != shape(&was) {
                return None;
            }
            d.0.idx.push(super::known(Index { tree, ..Index::new(Def::parse(&was).ok()?) }, &flags).ok()?);
            d.0.idx.last_mut()?.def = Def::parse(&def.to_doc()).ok()?;
        }
        if let Some((_, flags, tree)) = by_id {
            d.0.by_id = Some(Box::new(super::known(Index { tree, ..Index::new(id_def_of(c)) }, &flags).ok()?));
        }
        (d.0.ids, d.0.patched) = (self.ids, self.patched);
        Some(d)
    }
    /// How many bytes the file of the tables has of them, and how many are still right.
    fn same(d: &Data, from: &Arc<Pages>) -> [u64; 2] {
        d.ready().chain(d.by_id.as_deref()).map(|i| i.tree.same(from)).fold(d.ids.same(from), |a, b| [a[0] + b[0], a[1] + b[1]])
    }
}

/// A file with tables, for who has to read all of it: gives what the frames of the other kind of file have.
pub(super) struct Frames {
    t: Tables,
    end: Point,
    at: Option<u32>,
    /// Of the index that comes first in `t`: 0 its definition is next, 1 its leaves are, 2 its end.
    step: u8,
    from: Vec<u8>,
    n: usize,
    pub b: Vec<u8>,
}
impl Frames {
    pub fn open(path: &Path) -> Option<Frames> {
        let (f, b) = open(path, TABLES)?;
        let (.., end, mut b) = about(&b)?;
        let t = Tables::read(&f, &mut b)?;
        Some(Frames { n: t.idx.len() - t.ordered as usize, t, end, at: Some(0), step: 0, from: vec![], b: vec![] })
    }
    /// See In::next().
    pub fn next(&mut self) -> Option<u8> {
        self.b.clear();
        if let Some(at) = self.at {
            if at == 0 {
                self.t.ids.fill().ok()?;
            }
            self.b.push(b'P');
            self.at = self.t.ids.listing(at, super::PIECE, &mut self.b);
            if self.at.is_none() {
                self.t.ids = Ids::default();
            }
        } else if self.n == 0 {
            self.b.push(b'E');
            put_place(&mut self.b, &self.end);
        } else {
            let (def, flags, tree) = &self.t.idx[0];
            match self.step {
                0 => {
                    tree.fill().ok()?;
                    self.b.push(b'D');
                    self.b.extend_from_slice(def);
                    (self.step, self.from) = (1, vec![]);
                }
                1 => {
                    self.b.push(b'L');
                    if !tree.leaves(&mut self.from, super::PIECE, &mut self.b) {
                        self.step = 2;
                    }
                }
                _ => {
                    self.b.push(b'F');
                    self.b.extend_from_slice(flags);
                    self.t.idx.remove(0);
                    (self.step, self.n) = (0, self.n - 1);
                }
            }
        }
        Some(self.b[0])
    }
}
type About<'a> = (u32, [u8; 16], [u64; 3], Vec<Point>, Point, &'a [u8]);
/// What a file with tables says of itself: collection, its UUID, key of hashes, how far the log went. The tables follow.
fn about(mut b: &[u8]) -> Option<About<'_>> {
    if long(&mut b)? != SOURCE.parse::<u64>().ok()? {
        return None;
    }
    let (id, uuid) = (num(&mut b)?, b.split_off(..16)?.try_into().ok()?);
    let key = [long(&mut b)?, long(&mut b)?, long(&mut b)?];
    let points: Vec<Point> = part(&mut b)?.chunks_exact(PLACE).map(place).collect();
    let end = points.last().copied().unwrap_or_default();
    Some((id, uuid, key, points, end, b))
}
/// The same for find().
pub(super) fn found(path: &Path) -> Option<(Found, Points)> {
    let (_, b) = open(path, TABLES)?;
    let (id, uuid, key, from, end, _) = about(&b)?;
    Some((Found { path: path.into(), id, uuid, key, at: 0, sum: 0, tables: true }, Points { from, end }))
}
/// Writes the tables of a collection, all of them or what has changed since they were read. Nobody writes to it any more.
fn write(c: &Coll, d: &Data, log: &Log, dir: &Path) -> io::Result<Kept> {
    let to = path(dir, c.id);
    let old = d.kept.lock().unwrap().pages.clone();
    // A longer file must be worth it: of what it has then, at least two thirds are of use.
    let adds = old.filter(|f| {
        let [all, same] = Tables::same(d, f);
        f.own().is_some_and(|len| len + (all - same) <= all / 2 * 3)
    });
    let points = log.points();
    let mut b = vec![];
    b.extend_from_slice(&SOURCE.parse::<u64>().unwrap().to_le_bytes());
    b.extend_from_slice(&c.id.to_le_bytes());
    b.extend_from_slice(&c.uuid);
    hash_key(None).iter().for_each(|k| b.extend_from_slice(&k.to_le_bytes()));
    let mut all = vec![];
    points.iter().for_each(|p| put_place(&mut all, p));
    put_part(&mut b, &all);
    let new = to.with_extension("idx.new");
    let mut o = match &adds {
        Some(f) => lazy::Out::behind(File::options().write(true).open(&to)?, f)?,
        None => {
            let mut o = lazy::Out::new(sys::private_to_write(&new)?);
            o.raw(&[0; HEAD])?;
            o
        }
    };
    Tables::write(d, &mut o, &mut b)?;
    let at = o.put(&b)?;
    o.done(&head(TABLES, &at))?;
    if adds.is_none() {
        sys::replace(&new, &to)?;
    }
    let defs = shapes(d.ready().map(|i| i.def.to_doc()).collect::<Vec<_>>().iter().map(|x| &x[..]));
    Ok(Kept { mark: Some(d.changes()), seq: points.last().map_or(0, |p| p.seq), defs, at: Some(Instant::now()), pages: None, tables: Some(at) })
}

impl Db {
    /// Leaves everything as the next start wants it. The server stops, and all writes are on disk already.
    pub(super) fn leave(&self) {
        let _tidy = self.tidying.lock().unwrap_or_else(|e| e.into_inner());
        let written = self.log.written();
        let mut whole = self.settled_down();
        let all: Vec<Arc<Coll>> = self.catalog().iter().flat_map(|c| c.colls.values().cloned()).collect();
        // for the collections that have no file of their own
        let mut small = vec![];
        let mut list: Vec<(u32, [u8; 16], Option<Piece>)> = vec![];
        // tells whether the files for vectors were left together with that
        let stamp = random_u64();
        for c in all {
            let d = c.read();
            vectors::leave(&c, &d, &self.log, &self.dir, stamp);
            let mut k = d.kept.lock().unwrap();
            if quick(d.ids.count, d.bytes, &self.log) || self.log.tight() {
                let there = k.mark.is_some();
                drop(k);
                whole &= !self.log.tight();
                list.push((c.id, c.uuid, None));
                drop(d);
                if there {
                    self.forget_saved(&c);
                }
                small.push(c);
                continue;
            }
            let lag = k.mark.filter(|_| self.log.holds(k.seq)).map_or(u64::MAX, |m| d.changes().wrapping_sub(m));
            let same = k.defs == shapes(c.read_defs().iter().map(|x| &x[..]));
            // (an index of _ids made since is worth it, too)
            let ordered = d.by_id.as_ref().is_some_and(|i| i.done() && k.pages.as_ref().is_none_or(|f| i.tree.same(f)[0] == 0));
            if lag == 0 && same && !ordered && k.tables.is_some() {
                list.push((c.id, c.uuid, k.tables));
                continue;
            }
            if !whole && same && lag <= d.ids.count as u64 / 256 {
                continue;
            }
            let size = d.ids.mem() + d.ready().map(|i| i.tree.mem()).sum::<usize>();
            drop(k);
            if self.log.tight_for(size as u64) {
                whole = false;
                continue;
            }
            match write(&c, &d, &self.log, &self.dir) {
                Ok(new) => {
                    list.push((c.id, c.uuid, new.tables));
                    k = d.kept.lock().unwrap();
                    *k = new;
                }
                Err(e) => {
                    whole = false;
                    _ = std::fs::remove_file(path(&self.dir, c.id).with_extension("idx.new"));
                    eprintln!("saving the indexes of {} failed: {e}. The next start may take longer", c.ns);
                }
            }
        }
        let to = self.dir.join("start");
        let r = if whole { self.write_start(&to, &small, &list, stamp, written) } else { Ok(false) };
        if let Err(e) = &r {
            eprintln!("noting where everything is failed: {e}. The next start may take longer");
        }
        if !matches!(r, Ok(true)) {
            _ = std::fs::remove_file(&to);
            _ = std::fs::remove_file(to.with_extension("new"));
        }
    }
    /// False: something has changed, and there is no such file.
    fn write_start(&self, to: &Path, small: &[Arc<Coll>], list: &[(u32, [u8; 16], Option<Piece>)], stamp: u64, written: u64) -> io::Result<bool> {
        let new = to.with_extension("new");
        let mut o = lazy::Out::new(sys::private_to_write(&new)?);
        o.raw(&[0; HEAD])?;
        let mut b = vec![];
        // It gets this as the time of its last change, so that it tells of one, too. (Whole seconds, which every file system can keep.)
        let time = crate::base::clock::now_ms() as u64 / 1000;
        for x in [SOURCE.parse::<u64>().unwrap(), rounding(), time].iter().chain(hash_key(None)) {
            b.extend_from_slice(&x.to_le_bytes());
        }
        b.extend_from_slice(&hash_bytes(4, &std::fs::read(self.dir.join("catalog")).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(vec![]) } else { Err(e) })?).to_le_bytes());
        let Some(facts) = self.log.facts()? else { return Ok(false) };
        put_part(&mut b, &facts);
        put_part(&mut b, &self.sessions.export());
        put_part(&mut b, &self.export_past());
        b.extend_from_slice(&(list.len() as u32).to_le_bytes());
        let mut small = small.iter();
        for (id, uuid, at) in list {
            b.extend_from_slice(&id.to_le_bytes());
            b.extend_from_slice(uuid);
            match at {
                Some(p) => {
                    p.put(&mut b);
                    sign(&self.dir, *id)?.iter().for_each(|x| b.extend_from_slice(&x.to_le_bytes()));
                }
                None => {
                    Piece::default().put(&mut b);
                    let mut t = vec![];
                    Tables::write(&small.next().unwrap().read(), &mut o, &mut t)?;
                    put_part(&mut b, &t);
                }
            }
        }
        b.extend_from_slice(&stamp.to_le_bytes());
        let at = o.put(&b)?;
        o.done(&head(START, &at))?;
        File::options().write(true).open(&new)?.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(time))?;
        if self.log.written() != written {
            return Ok(false);
        }
        sys::replace(&new, to)?;
        sys::sync_dir(&self.dir)?;
        Ok(true)
    }
}
/// Was there a catalog when the server stopped?
pub fn had_catalog(dir: &Path) -> bool {
    let known = || long(&mut open(&dir.join("start"), START)?.1.get(6 * 8..)?);
    known().is_some_and(|c| c != hash_bytes(4, &[]))
}
/// Opens the data the way leave() left it. None: something has changed since, or there is no such file.
pub fn fast(dir: &Path) -> Option<Fast> {
    if sys::DIRECT {
        return None; // it may have been written on another system, before the directory came here
    }
    let (f, b) = open(&dir.join("start"), START)?;
    let mut b = &b[..];
    // (another program may have put something else behind that)
    if long(&mut b)? != SOURCE.parse::<u64>().ok()? || long(&mut b)? != rounding() {
        return None;
    }
    let time = std::time::UNIX_EPOCH.checked_add(Duration::from_secs(long(&mut b)?));
    if std::fs::metadata(dir.join("start")).ok()?.modified().ok() != time {
        return None;
    }
    let key = [long(&mut b)?, long(&mut b)?, long(&mut b)?];
    let catalog = long(&mut b)?;
    if catalog != hash_bytes(4, &std::fs::read(dir.join("catalog")).unwrap_or_default()) {
        return None;
    }
    let mut facts = part(&mut b)?;
    let (sessions, past) = (validate(part(&mut b)?).ok()?.to_vec(), validate(part(&mut b)?).ok()?.to_vec());
    let mut colls = HashMap::new();
    let n = num(&mut b)?;
    if n > 0 && *hash_key(Some(key)) != key {
        return None;
    }
    for _ in 0..n {
        let (id, uuid) = (num(&mut b)?, b.split_off(..16)?.try_into().ok()?);
        let at = Piece::get(b.split_off(..lazy::PIECE)?);
        let part = if at == Piece::default() {
            Some(part(&mut b)?.to_vec())
        } else if sign(dir, id).ok()? == [long(&mut b)?, long(&mut b)?] {
            None
        } else {
            return None;
        };
        colls.insert(id, Left { uuid, at, small: part, stamp: 0 });
    }
    let stamp = long(&mut b)?;
    colls.values_mut().for_each(|c| c.stamp = stamp);
    let log = Log::open_known(dir, &mut facts).ok()??;
    Some(Fast { log, sessions, past, colls, from: f })
}
/// Where the tables of a collection are.
pub struct Left {
    uuid: [u8; 16],
    at: Piece,
    small: Option<Vec<u8>>,
    /// Files for vectors with this number are right.
    stamp: u64,
}
impl Left {
    /// The data of a collection. None: this is not what was saved.
    pub fn load(self, c: &Coll, defs: &[Def], log: &Log, dir: &Path, start: &Arc<Pages>) -> Option<Data> {
        let stamp = self.stamp;
        let d = self.tables(c, defs, log, dir, start)?;
        vectors::waiting(dir, c, stamp, &d);
        Some(d)
    }
    fn tables(self, c: &Coll, defs: &[Def], log: &Log, dir: &Path, start: &Arc<Pages>) -> Option<Data> {
        if self.uuid != c.uuid {
            return None;
        }
        if let Some(b) = self.small {
            return Tables::read(start, &mut &b[..])?.into_data(c, defs);
        }
        let path = path(dir, c.id);
        let f = Pages::new(File::options().read(true).write(true).open(&path).ok()?, &path);
        let b = f.read(&self.at).ok()?;
        let (id, uuid, _, points, _, mut b) = about(&b)?;
        if (id, uuid) != (c.id, c.uuid) {
            return None;
        }
        let mut d = Tables::read(&f, &mut b)?.into_data(c, defs)?;
        let defs = shapes(defs.iter().map(|d| d.to_doc()).collect::<Vec<_>>().iter().map(|x| &x[..]));
        // (a segment that has gone since makes it older than it is, and it is written again some time)
        let seq = points.iter().rev().map(|p| p.seq).find(|s| log.holds(*s)).unwrap_or(0);
        *d.0.kept.get_mut().unwrap() = Kept { mark: Some(d.changes()), seq, defs, at: None, pages: Some(f), tables: Some(self.at) };
        Some(d)
    }
}

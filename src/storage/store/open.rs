//! Opening the data in a directory: from what a server left that stopped in good order, or by reading the log.
use super::catalog::{Past, Stored, ended, past_of};
use super::repair;
use super::names::TEMP;
use super::uses::new_counter;
use super::{Catalog, Coll, Db};
use crate::base::err::*;
use crate::base::fail;
use crate::base::lock::{Lock, Mutex};
use crate::base::waits::Why;
use crate::base::work;
use crate::storage::ids::Ids;
use crate::storage::index::Def;
use crate::storage::log::{DEL, LEAST, LOCAL, Log, NOTE, PATCH, PUT, RESTORE, Rec};
use crate::storage::mvcc::{HISTORY_READ, kept_before};
use crate::storage::people::{Role, User};
use crate::storage::rebuild;
use crate::storage::oplog::{self, SessionPart};
use crate::storage::txn::{PROMISED, Sessions};
use crate::types::bson::*;
use std::collections::{HashMap, VecDeque};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::*;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Condvar};

/// Where `kalkidb restore` puts a new directory together, inside itself.
pub const RESTORING: &str = "restoring";
/// What a server that stopped in good order has left. See saved/image.rs.
pub struct Fast {
    pub log: Log,
    pub sessions: Vec<u8>,
    pub past: Vec<u8>,
    pub colls: HashMap<u32, crate::storage::saved::Left>,
    pub from: Arc<crate::storage::lazy::Pages>,
}
impl Fast {
    /// The log, the collections with all that is known of them, the writes of sessions, and former names. None: something does not fit.
    fn fill(mut self, stored: &Stored, repl: bool, dir: &Path) -> Option<(Log, Catalog, Vec<u8>, Past)> {
        if repl {
            self.log.replicate(); // which decides where changed documents are kept
        }
        let mut cat = Catalog { next: stored.next, next_local: stored.next_local, ..Default::default() };
        for e in stored.colls.values() {
            let (c, defs) = Coll::from_entry(e).ok()?;
            if !repl && c.name().starts_with(TEMP) {
                return None; // it has to go
            }
            let left = self.colls.remove(&c.id)?;
            let mut d = left.load(&c, &defs, &self.log, dir, &self.from)?;
            if !d.patched.values().all(|p| self.log.is_patch(*p)) {
                return None; // reading everything tells what is wrong
            }
            d.patch_again(&self.log, None).ok()??; // (its size is known already)
            let (d, mut to) = (d.0, c.write());
            (to.0.ids, to.0.patched, to.0.grown, to.0.idx, to.0.bytes, to.0.largest, to.0.by_id, to.0.kept) = (d.ids, d.patched, d.grown, d.idx, d.bytes, d.largest, d.by_id, d.kept);
            to.0.vectors = d.vectors;
            c.note(&to);
            drop(to);
            cat.colls.insert(c.ns.clone(), Arc::new(c));
        }
        Some((self.log, cat, self.sessions, past_of(&self.past)))
    }
}
/// A version that the log says was replaced: what was at the record until then, and what came. 0: nothing.
pub(super) struct Was {
    pub(super) coll: u32,
    pub(super) rid: u32,
    pub(super) until: u64,
    /// Each with its patch, if there is one.
    pub(super) old: (u64, u64),
    pub(super) new: (u64, u64),
}
/// What was replaced since the oldest snapshot that is to be readable after a start.
#[derive(Default)]
struct History {
    from: u64,
    list: VecDeque<Was>,
    /// So many at the end belong to a group whose last record has not come yet.
    open: usize,
    /// The collection with what this shard has promised of transactions over several shards, and when those are there by what all have agreed on.
    promised: Option<u32>,
    agreed: HashMap<SessionPart, u64>,
}
impl History {
    /// What a record has replaced, and what came.
    fn note(&mut self, r: &Rec, old: (u64, u64), new: (u64, u64)) {
        if let Some(s) = r.stamp().filter(|_| self.wanted()) {
            self.add(Was { coll: r.coll, rid: r.rid, until: self.time(r).unwrap_or(s.ts), old, new }, r.part);
        }
    }
    fn wanted(&self) -> bool {
        self.from != u64::MAX
    }
    /// When a transaction over several shards is there, which is earlier than its record. See agreed_for(), which tells a running member.
    fn time(&self, r: &Rec) -> Option<u64> {
        let flags = r.stamp()?.flags;
        if self.agreed.is_empty() || flags & (oplog::TXN | oplog::SESSION) != oplog::TXN | oplog::SESSION {
            return None;
        }
        self.agreed.get(oplog::parts(flags, r.extras()).session?.first_chunk::<56>()?).copied()
    }
    /// Takes note of what a document of that collection says.
    fn promise(&mut self, d: &[u8]) {
        if let Some(at) = get(d, b"at").filter(|e| e.t == TS)
            && let Some(part) = get(d, b"txn").and_then(|e| SessionPart::try_from(e.v.get(5..)?).ok())
        {
            self.agreed.insert(part, rd64(at.v));
        }
    }
    fn add(&mut self, w: Was, part: bool) {
        // a group takes effect as a whole with its last record
        let ts = w.until;
        if part || ts > self.from {
            self.list.push_back(w);
            self.open += 1;
        }
        if part {
            return;
        }
        let n = self.list.len() - std::mem::take(&mut self.open);
        if ts <= self.from {
            self.list.truncate(n);
        }
        self.list.range_mut(n..).for_each(|x| x.until = ts);
        while self.list.len() > HISTORY_READ {
            self.from = self.from.max(self.list.pop_front().unwrap().until);
        }
    }
    /// Sorted by collection, without what is too old after all.
    fn finish(self) -> HashMap<u32, Vec<Was>> {
        let mut m: HashMap<u32, Vec<Was>> = HashMap::new();
        let from = self.from;
        self.list.into_iter().filter(|w| w.until > from).for_each(|w| m.entry(w.coll).or_default().push(w));
        m
    }
}
/// Catalogs from before the newest one, by optime.
pub fn older_catalogs(dir: impl AsRef<Path>) -> io::Result<Vec<(u64, PathBuf)>> {
    let of = |p: PathBuf| Some((u64::from_str_radix(p.file_name()?.to_str()?.strip_prefix("catalog-")?, 16).ok()?, p));
    let mut v: Vec<_> = std::fs::read_dir(dir)?.flatten().filter_map(|f| of(f.path())).collect();
    v.sort();
    Ok(v)
}
/// Records taken out of the log by a rollback. Those of collections that are not replicated go back in; the documents of the
/// others are saved for the operator.
struct Lost {
    dir: PathBuf,
    own: Vec<(u32, u32, u32, Vec<u8>)>,
    files: HashMap<u32, Vec<u8>>,
    /// Large documents that go, by collection and record. A later patch may belong to one.
    whole: HashMap<(u32, u32), Vec<u8>>,
    /// The latest patches that go. Those in the list were followed by a newer version, and belong to documents that stay.
    patches: HashMap<(u32, u32), Vec<u8>>,
    older: Vec<((u32, u32), Vec<u8>)>,
}
impl Lost {
    fn new(dir: &str) -> Lost {
        Lost { dir: Path::new(dir).join("rollback"), own: vec![], files: HashMap::new(), whole: HashMap::new(), patches: HashMap::new(), older: vec![] }
    }
    fn add(&mut self, r: &Rec) {
        if r.coll & LOCAL != 0 && r.kind != NOTE {
            return self.own.push((r.kind, r.coll, r.rid, r.data.to_vec()));
        }
        let key = (r.coll, r.rid);
        match r.kind {
            PUT => {
                self.over(key);
                if r.stamp().is_some() {
                    self.files.entry(r.coll).or_default().extend_from_slice(r.data);
                }
                if r.data.len() >= LEAST {
                    self.whole.insert(key, r.data.to_vec());
                } else {
                    self.whole.remove(&key);
                }
            }
            PATCH if !r.tail.is_empty() && !r.patch().is_empty() => _ = self.patches.insert(key, r.patch().to_vec()),
            DEL => {
                self.over(key);
                self.whole.remove(&key);
            }
            _ => {}
        }
    }
    /// The document that a patch has made goes to the others. Each patch says all that those before it do, so the last one is enough.
    fn over(&mut self, key: (u32, u32)) {
        let Some(p) = self.patches.remove(&key) else { return };
        match self.whole.get(&key).and_then(|w| crate::storage::log::over_any(&p, w)) {
            Some(d) => self.files.entry(key.0).or_default().extend_from_slice(&d),
            None => self.older.push((key, p)),
        }
    }
    fn finish(mut self, s: &Stored, log: &Log, off: &dyn Fn(u32, u32) -> Option<u64>) -> io::Result<Vec<(u32, u32, u32, Vec<u8>)>> {
        for key in self.patches.keys().copied().collect::<Vec<_>>() {
            self.over(key);
        }
        for (key, p) in self.older {
            if let Some(d) = off(key.0, key.1).and_then(|o| log.patched_by(o, &p)) {
                self.files.entry(key.0).or_default().extend_from_slice(&d);
            }
        }
        for (id, docs) in self.files {
            let uuid = s.colls.get(&id).and_then(|e| Some(crate::base::hash::hex(get(e, b"uuid")?.v.get(5..21)?)));
            let dir = self.dir.join(uuid.unwrap_or(format!("collection-{id}")));
            crate::base::sys::private_dirs(&dir)?;
            crate::base::sys::private_to_write(&dir.join(format!("removed.{}.bson", crate::base::clock::now_ms())))?.write_all(&docs)?;
        }
        Ok(self.own)
    }
}
/// While the log is read: how large each document and its record are. The record would have to be read once more when a newer one
/// replaces it, and with data larger than memory each of those is another place on the disk.
#[derive(Default)]
struct Sizes(Vec<Option<u32>>);
/// The pages of all collections. They lie in large pieces, apart from everything else: between tables that stay, they would leave
/// holes that are of no use to anyone.
#[derive(Default)]
struct SizePages {
    slabs: Vec<Vec<SizePage>>,
    free: Vec<u32>,
}
impl SizePages {
    const SLAB: usize = 256;
    fn take(&mut self) -> u32 {
        let new = SizePage { used: 0, v: [0; 1024] };
        if let Some(i) = self.free.pop() {
            *self.at(i) = new;
            return i;
        }
        if self.slabs.last().is_none_or(|s| s.len() == Self::SLAB) {
            self.slabs.push(Vec::with_capacity(Self::SLAB));
        }
        let n = self.slabs.len() - 1;
        self.slabs[n].push(new);
        (n * Self::SLAB + self.slabs[n].len() - 1) as u32
    }
    fn at(&mut self, i: u32) -> &mut SizePage {
        &mut self.slabs[i as usize / Self::SLAB][i as usize % Self::SLAB]
    }
}
struct SizePage {
    used: u32,
    /// 25 bits for the document, 7 for what the record has besides it, in steps of 8 bytes. 0: there is none, or it does not fit.
    v: [u32; 1024],
}
impl Sizes {
    /// Notes the sizes of a document, or that it is gone, and returns those from before if they are known.
    fn set(&mut self, room: &mut SizePages, rid: u32, new: Option<(usize, u64)>) -> Option<(usize, u64)> {
        let (page, i) = (rid as usize / 1024, rid as usize % 1024);
        let x = new.map_or(0, |(len, size)| {
            let more = (size - crate::storage::log::rec_size(len)) / 8;
            if len < 1 << 25 && more < 1 << 7 { (len as u32) << 7 | more as u32 } else { 0 }
        });
        if page >= self.0.len() {
            if x == 0 {
                return None;
            }
            self.0.resize_with(page + 1, || None);
        }
        if x == 0 && self.0[page].is_none() {
            return None;
        }
        let at = *self.0[page].get_or_insert_with(|| room.take());
        let p = room.at(at);
        let old = std::mem::replace(&mut p.v[i], x);
        p.used = p.used + (x != 0) as u32 - (old != 0) as u32;
        if p.used == 0 {
            self.0[page] = None;
            room.free.push(at); // a capped collection leaves its first pages behind
        }
        (old != 0).then(|| {
            let len = (old >> 7) as usize;
            (len, crate::storage::log::rec_size(len) + (old & 127) as u64 * 8)
        })
    }
}
/// Nobody else can open the directory for as long as the file is.
pub(super) fn lock_dir(dir: &str) -> io::Result<std::fs::File> {
    let f = crate::base::sys::private_kept(&Path::new(dir).join("lock"))?;
    f.try_lock().map_err(|_| io::Error::other("another server or application is using this directory"))?;
    Ok(f)
}
/// The file above is also where the latest time is kept that this database has seen, as the time of its last change: a server that is started twice
/// while the clock is behind would know only of the first start.
fn last_time(lock: &std::fs::File) -> i64 {
    lock.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as i64)
}
fn keep_time(lock: &std::fs::File, ms: i64) {
    // (where files have no such time, the next start knows less)
    _ = lock.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms.max(0) as u64));
}
/// The error for a catalog that can't be right.
fn odd(m: &str) -> io::Error {
    io::Error::other(format!("catalog: {m}"))
}
/// The newest catalog, or after a cut the newest from before it. `old`: see older_catalogs().
fn newest(dir: &Path, cut: Option<u64>, old: &[(u64, PathBuf)]) -> io::Result<Stored> {
    let mut from = dir.join("catalog");
    if let Some(c) = cut
        && Stored::read(&from).is_ok_and(|s| s.ts > c)
    {
        from = old.iter().rev().find(|x| x.0 <= c).map(|x| x.1.clone()).ok_or_else(|| odd("no catalog from before the cut is left"))?;
    }
    match Stored::read(&from) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // (one that was never written to has none, but may have been started and stopped. Neither has a member of a set that is about to
            // copy the others: of its files only "replset" is left)
            let used = |n: &str| n.ends_with(".seg") || n == "list" || n.starts_with("catalog-") || n == "start" && crate::storage::saved::had_catalog(dir);
            if std::fs::read_dir(dir)?.flatten().any(|f| f.file_name().to_str().is_some_and(used)) {
                return Err(odd(&format!("the catalog file is missing but data files exist. {RESTORE}")));
            }
            Ok(Stored { next: 1, next_local: LOCAL | 1, ..Default::default() })
        }
        r => r,
    }
}

/// What the log says of the documents of one collection, as far as it was read.
#[derive(Default)]
struct Found {
    ids: Ids,
    /// Size of all documents.
    bytes: u64,
    /// See Parts::largest.
    largest: usize,
    sizes: Sizes,
    /// See Parts::patched.
    patched: HashMap<u32, u64>,
}
/// The documents of all collections, while the log is read.
struct Replay {
    colls: HashMap<u32, Found>,
    room: SizePages,
    history: History,
    /// A small change was read already.
    patches: bool,
}
impl Replay {
    fn record(&mut self, log: &Log, off: u64, r: &Rec) {
        let f = self.colls.entry(r.coll).or_default();
        if r.kind == PATCH {
            // (its document may be cleaned away already, when a newer version follows, or may have had the change when it was copied)
            if let Some(at) = f.ids.off(r.rid).filter(|_| !r.patch().is_empty()) {
                log.info(off).live.fetch_add(r.size as u32, Relaxed);
                self.patches = true;
                let old = f.patched.insert(r.rid, off);
                if let Some(old) = old {
                    log.dead(old);
                }
                f.ids.recover(r.rid, Some(at)); // it has changed
                if self.history.promised == Some(r.coll) {
                    self.history.promise(&log.version(at, off));
                }
                self.history.note(r, (at, old.unwrap_or(0)), (at, off));
            }
            return;
        }
        let mut patch = 0;
        if self.patches
            && matches!(r.kind, PUT | DEL)
            && let Some(old) = f.patched.remove(&r.rid)
        {
            log.dead(old);
            patch = old;
        }
        let at = match r.kind {
            PUT => {
                if self.history.promised == Some(r.coll) {
                    self.history.promise(r.data);
                }
                f.bytes += r.data.len() as u64;
                f.largest = f.largest.max(r.data.len());
                f.ids.note(r.rid, &get(r.data, b"_id").unwrap_or(El::MISSING));
                log.info(off).live.fetch_add(r.size as u32, Relaxed);
                Some(off)
            }
            DEL => {
                log.info(off).tomb.fetch_add(r.size as u32, Relaxed);
                None
            }
            _ => return,
        };
        let old = f.ids.recover(r.rid, at);
        let had = f.sizes.set(&mut self.room, r.rid, at.map(|_| (r.data.len(), r.size)));
        if let Some(old) = old {
            let (len, size) = had.unwrap_or_else(|| {
                let r = log.rec(old);
                (r.data.len(), r.size)
            });
            f.bytes -= len as u64;
            log.dead_by(old, size);
        }
        self.history.note(r, (old.unwrap_or(0), patch), (at.unwrap_or(0), 0));
    }
    /// Puts a record at the end that a rollback took out of the log.
    fn again(&mut self, log: &Log, kind: u32, coll: u32, rid: u32, data: &[u8]) -> io::Result<()> {
        if kind == PATCH {
            let off = log.keep_patch(coll, rid, data).map_err(|e| io::Error::other(e.msg))?;
            log.info(off).live.fetch_sub(log.rec(off).size as u32, Relaxed);
            self.record(log, off, &log.rec(off));
            return Ok(());
        }
        let off = log.put(kind, coll, rid, data).map_err(|e| io::Error::other(e.msg))?.off;
        // record() counts it, as put() has
        log.info(off).live.fetch_sub(if kind == PUT { log.rec(off).size as u32 } else { 0 }, Relaxed);
        log.info(off).tomb.fetch_sub(if kind == DEL { log.rec(off).size as u32 } else { 0 }, Relaxed);
        self.record(log, off, &log.rec(off));
        Ok(())
    }
    /// The collections of a catalog with their documents, and the indexes they are to have.
    fn fill(&mut self, stored: &Stored, repl: bool, log: &Log) -> io::Result<(Catalog, Vec<(Arc<Coll>, Vec<Def>)>)> {
        let mut cat = Catalog { next: stored.next, next_local: stored.next_local, ..Default::default() };
        let mut defs = vec![];
        for e in stored.colls.values() {
            let (c, v) = Coll::from_entry(e).map_err(|e| odd(&e.msg))?;
            if !repl && c.name().starts_with(TEMP) {
                continue; // the server stopped while an $out was filling it (in a set, the primary may still be at it, or drops it)
            }
            let f = self.colls.remove(&c.id).unwrap_or_default();
            let mut d = c.write();
            (d.0.ids, d.0.bytes, d.0.largest, d.0.patched) = (f.ids, f.bytes, f.largest, f.patched);
            let Some(grown) = d.patch_again(log, Some(c.id))? else {
                return Err(io::Error::other(format!("a change to a document of {} does not fit the document. {RESTORE}", c.ns)));
            };
            d.0.bytes = d.bytes.wrapping_add_signed(grown);
            drop(d);
            let c = Arc::new(c);
            defs.push((c.clone(), v));
            cat.colls.insert(c.ns.clone(), c);
        }
        Ok((cat, defs))
    }
    /// What is left after that belongs to dropped collections.
    fn finish(mut self, log: &Log) -> History {
        for mut f in std::mem::take(&mut self.colls).into_values() {
            for (rid, off) in f.ids.all().filter_map(|r| Some((r, f.ids.off(r)?))) {
                match f.sizes.set(&mut self.room, rid, None) {
                    Some((_, size)) => log.dead_by(off, size),
                    None => log.dead(off),
                }
            }
            f.patched.values().for_each(|&p| log.dead(p));
        }
        self.history
    }
}
/// Reads the whole log: the documents and indexes of all collections, and former names. The catalog, sessions and snapshots to go on
/// with are brought up to date.
fn read_log(dir: &str, repl: bool, cut: Option<u64>, stored: &mut Stored, sessions: &Sessions, kept: &mut Vec<(i64, u64)>) -> io::Result<(Log, Catalog, Past)> {
    crate::storage::log::readable(Path::new(dir))?;
    let base = stored.base();
    let from = kept.iter().map(|k| k.1).min().unwrap_or(u64::MAX);
    let mut replay = Replay { colls: HashMap::new(), room: SizePages::default(), history: History { from, ..Default::default() }, patches: false };
    let promised = |s: &Stored| s.colls.iter().find(|c| opt_str(c.1, "ns") == Some(PROMISED)).map(|c| *c.0).filter(|_| from != u64::MAX);
    replay.history.promised = promised(stored);
    let (mut lost, mut past) = (Lost::new(dir), Past::new());
    let (saved, mut points) = crate::storage::saved::find(Path::new(dir))?;
    // the newest end of a collection or its name
    let mut gone = 0;
    let log = Log::open(
        dir,
        cut,
        &mut points,
        |log, off, r| match r.stamp().inspect(|s| sessions.saw(s, r.extras())) {
            Some(s) if r.kind == NOTE => {
                if ended(&mut past, r.data, s.ts) {
                    gone = s.ts;
                }
                if s.ts > base {
                    stored.apply(r.data);
                    stored.ts = s.ts;
                    replay.history.promised = promised(stored);
                }
            }
            None if r.kind == NOTE => sessions.take_in(r.data),
            _ => replay.record(log, off, r),
        },
        |r| lost.add(r),
    )?;
    if stored.undated {
        stored.ts = log.last().ts;
    }
    let there = |coll, rid| replay.colls.get(&coll).and_then(|f| f.ids.off(rid));
    let own = lost.finish(stored, &log, &there)?;
    for (kind, coll, rid, data) in own {
        replay.again(&log, kind, coll, rid, &data)?;
    }
    if repl {
        log.replicate();
    }
    // the catalog gives each collection a number that was never used: with one that comes later still, it is older than the data
    if stored.counts && replay.colls.keys().any(|id| *id >= if id & LOCAL == 0 { stored.next } else { stored.next_local }) {
        return Err(odd(&format!("the catalog file is older than the data files, which have documents of collections that it does not know. {RESTORE}")));
    }
    let (cat, defs) = replay.fill(stored, repl, &log)?;
    let mut history = replay.finish(&log);
    // Snapshots from before collections were dropped or renamed would need those. From before a cut they are gone with it.
    history.from = history.from.max(gone);
    kept.retain(|k| k.1 >= history.from && k.1 <= log.last().ts);
    let history = Mutex::new(if kept.is_empty() { HashMap::new() } else { history.finish() });
    let saved = saved.into_iter().zip(points).map(|(f, p)| (f.id(), (f, p))).collect();
    rebuild::all(&log, defs, saved, |c, d| {
        let was = history.lock().unwrap().remove(&c.id);
        d.recall(&log, was.unwrap_or_default());
    })
    .map_err(|e| io::Error::other(format!("rebuilding indexes: {}", e.msg)))?;
    Ok((log, cat, past))
}

impl Db {
    /// Closes the file with the lock in a process that a fork has made, where nothing of this is used or dropped any more. Else the directory would
    /// stay locked for as long as that process lives, whatever becomes of the one that has it open.
    #[cfg(all(unix, feature = "embed"))]
    pub fn forget_lock(&self) {
        // SAFETY: nobody uses the file here again, see above.
        unsafe { libc::close(std::os::fd::AsRawFd::as_raw_fd(&self.lock)) };
    }
    /// Keeps the latest time that is known for the next start, see last_time().
    pub fn keep_time(&self) {
        let ms = crate::base::clock::latest();
        if ms > 0 {
            keep_time(&self.lock, ms);
        }
    }
    /// Opens the data in a directory. `repl`: as a member of a replica set. `cut`: first undoes everything newer than that optime.
    pub fn open(dir: &str, repl: bool, cut: Option<u64>) -> io::Result<Arc<Db>> {
        crate::base::sys::private_dirs(dir.as_ref())?;
        let lock = lock_dir(dir)?;
        let at = Path::new(dir);
        let unsure = fail::again() || crate::storage::log::unsure(at);
        // Nothing has changed since the server stopped? Then the files need not be read.
        let mut fast = if cut.is_none() && !unsure { crate::storage::saved::fast(at) } else { None };
        if fast.is_none() {
            crate::storage::log::readable(at)?; // before anything else is read
        }
        // both put the catalog there last of all
        let half = [(RESTORING, "restore"), (repair::STAGE, "repair")];
        if let Some((_, what)) = half.iter().find(|h| at.join(h.0).exists() && !at.join("catalog").exists()) {
            return Err(io::Error::other(format!("a {what} into this directory was cut short, and its data is not complete. Delete the directory and run the {what} again")));
        }
        if unsure {
            crate::storage::log::settle(at)?;
        }
        let old = older_catalogs(dir)?;
        let mut stored = newest(at, cut, &old)?;
        let base = stored.ts;
        let sessions = Sessions::default();
        if repl {
            sessions.recall(at, cut)?;
        }
        let mut kept = if repl { kept_before(at) } else { vec![] };
        if !kept.is_empty() {
            fast = None; // they need what was replaced since
        }
        let (log, mut cat, past) = match fast.and_then(|f| f.fill(&stored, repl, at)) {
            Some((log, cat, done, past)) => {
                sessions.take_in(&done);
                work::trim(); // what was read to get here
                (log, cat, past)
            }
            None => read_log(dir, repl, cut, &mut stored, &sessions, &mut kept)?,
        };
        cat.users = stored.users.iter().map(|u| User::from_entry(u)).collect::<Res<_>>().map_err(|e| odd(&e.msg))?;
        cat.roles = stored.roles.iter().map(|r| Role::from_entry(r)).collect::<Res<_>>().map_err(|e| odd(&e.msg))?;
        if log.clock() == 0 {
            crate::base::clock::been(last_time(&lock));
        }
        let blobs = crate::storage::blobs::Blobs::open(at)?;
        let db = Db::of(dir, lock, log, blobs, cat, past, sessions, stored.ts);
        if kept.is_empty() && let Err(e) = std::fs::remove_file(db.dir.join("snapshots")) && e.kind() != io::ErrorKind::NotFound {
            return Err(e); // it would name snapshots nobody looks after from here on
        }
        db.window.go_on(kept.into_iter().map(|(at, ts)| (at, db.log.snapshot_again(ts))));
        db.changed(&db.cat.read(None).unwrap(), true);
        // (a new set writes to the log before there is a first collection)
        if stored.ts > base || cut.is_some() || repl && (stored.undated || !at.join("catalog").exists()) {
            // the log was ahead of the file, or is no longer
            db.log.sync();
            db.store(&db.cat.read(None).unwrap(), stored.ts).map_err(|e| io::Error::other(e.msg))?;
            if let Some(c) = cut {
                old.iter().filter(|x| x.0 > c).try_for_each(|x| std::fs::remove_file(&x.1))?;
            }
        }
        db.show(&db.cat.read(None).unwrap());
        Ok(Arc::new(db))
    }
    /// A database with what was read from its directory. `ts`: the catalog's file has everything up to there.
    #[allow(clippy::too_many_arguments)]
    fn of(dir: &str, lock: std::fs::File, log: Log, blobs: Arc<crate::storage::blobs::Blobs>, cat: Catalog, past: Past, sessions: Sessions, ts: u64) -> Db {
        Db {
            others: AtomicBool::new(false),
            dir: dir.into(),
            tidying: Mutex::default(),
            maker: Default::default(),
            builder: Default::default(),
            saving: Mutex::default(),
            log: Arc::new(log),
            blobs,
            saved: Mutex::default(),
            series: Mutex::new(past.values().flatten().filter(|n| n.1.series).map(|n| n.1.uuid).collect()),
            past: Mutex::new(past),
            settled: Mutex::new(0),
            ended: Condvar::new(),
            sessions,
            committed: AtomicU64::new(0),
            oplog: AtomicU64::new(1 << 30),
            hours: AtomicU64::new(0),
            cat: Lock::new(Why::Catalog, cat),
            people: AtomicU64::new(0),
            shown: Mutex::default(),
            version: AtomicU64::new((new_counter() << 32) + 1), // different for each database, because threads remember it
            window: Default::default(),
            dropped: Mutex::default(),
            stuck: Mutex::default(),
            rest: Mutex::default(),
            moved: Mutex::default(),
            views: Default::default(),
            started: std::time::Instant::now(),
            marked: Default::default(),
            leaves: Default::default(),
            cleaned: AtomicU64::new(0),
            filed: AtomicU64::new(ts),
            behind: AtomicBool::new(false),
            brought: AtomicBool::new(false),
            hurt: Mutex::default(),
            copying: Mutex::default(),
            away: Mutex::default(),
            emptied: Mutex::default(),
            lock,
        }
    }
    /// After a start that has left the lookup tables in their files: reads them, if the disk is one that takes long to bring a piece.
    /// Commands go on meanwhile. `ends`: the server wants to stop.
    pub fn bring_in(&self, ends: impl Fn() -> bool) {
        if self.brought.load(Relaxed) || !crate::storage::lazy::far() {
            return;
        }
        let _first = crate::storage::log::urgent();
        let all: Vec<Arc<Coll>> = self.catalog().iter().flat_map(|c| c.colls.values().cloned()).collect();
        for c in all {
            let (mut t, mut from) = (0, 0);
            loop {
                if ends() {
                    return;
                }
                let next = {
                    let d = c.read();
                    let Some(table) = d.tables().nth(t) else { break };
                    table.away(from)
                };
                let Some((file, pieces, to)) = next else {
                    (t, from) = (t + 1, 0);
                    continue;
                };
                // No lock is held while the disk is at it, nor for long after that.
                if !pieces.is_empty() {
                    file.fetch(&pieces);
                    for k in (from..to).step_by(16) {
                        // (should there be other tables by now, then this reads something else that will be needed)
                        c.read().tables().nth(t).inspect(|x| x.bring_in(k..to.min(k + 16)));
                    }
                    file.leave(&pieces);
                }
                from = to;
            }
        }
        self.brought.store(true, Relaxed);
    }
    /// The server stops: can the next start take everything for what it is now?
    pub fn settled_down(&self) -> bool {
        if self.behind.load(Acquire) || !self.hurt.lock().unwrap().is_empty() || self.sessions.promised() || fail::failed() {
            return false;
        }
        // what dropped collections had is no longer of use, which the cleaner has yet to be told
        let mut gone = self.dropped.lock().unwrap();
        let some = gone.iter().map(|c| c.read().ids.count).sum::<usize>() < 100_000;
        if some {
            for c in std::mem::take(&mut *gone) {
                self.account_for(std::mem::take(&mut *c.write()));
            }
        }
        some
    }
}

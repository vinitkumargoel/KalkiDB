//! Opening the data in a directory: from what a server left that stopped in good order, or by reading the log.
use super::catalog::{Past, Stored, ended, past_of};
use super::repair;
use super::uses::new_counter;
use super::{Catalog, Coll, Db};
use crate::base::err::*;
use crate::base::fail;
use crate::base::lock::{Lock, Mutex};
use crate::base::waits::Why;
use crate::base::work;
use crate::storage::ids::Ids;
use crate::storage::index::Def;
use crate::storage::log::{DEL, LOCAL, Log, NOTE, PATCH, PUT, RESTORE};
use crate::storage::mvcc::{HISTORY_READ, kept_before};
use crate::storage::people::{Role, User};
use crate::storage::rebuild;
use crate::types::bson::*;
use std::collections::{HashMap, VecDeque};
use std::io;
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
        let mut cat = Catalog { next: stored.next, next_local: stored.next_local, ..Default::default() };
        for e in stored.colls.values() {
            let (c, defs) = Coll::from_entry(e).ok()?;
            if !repl && c.name().starts_with(crate::storage::store::TEMP) {
                return None; // it has to go
            }
            let left = self.colls.remove(&c.id)?;
            let d = left.load(&c, &defs, &self.log, dir, &self.from)?;
            if !d.patch_again(&self.log).ok()? {
                return None;
            }
            let (d, mut to) = (d.0, c.write());
            (to.0.ids, to.0.patched, to.0.idx, to.0.bytes, to.0.by_id, to.0.kept) = (d.ids, d.patched, d.idx, d.bytes, d.by_id, d.kept);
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
    pub(super) old: u64,
    pub(super) new: u64,
}
/// What was replaced since the oldest snapshot that is to be readable after a start.
#[derive(Default)]
struct History {
    from: u64,
    list: VecDeque<Was>,
    /// So many at the end belong to a group whose last record has not come yet.
    open: usize,
}
impl History {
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
}
impl Lost {
    fn new(dir: &str) -> Lost {
        Lost { dir: Path::new(dir).join("rollback"), own: vec![], files: HashMap::new() }
    }
    fn add(&mut self, r: &crate::storage::log::Rec) {
        if r.coll & LOCAL != 0 && r.kind != NOTE {
            self.own.push((r.kind, r.coll, r.rid, r.data.to_vec()));
        } else if r.kind == PUT && r.stamp().is_some() {
            self.files.entry(r.coll).or_default().extend_from_slice(r.data);
        }
    }
    fn finish(self, s: &Stored) -> io::Result<Vec<(u32, u32, u32, Vec<u8>)>> {
        for (id, docs) in self.files {
            let uuid = s.colls.get(&id).and_then(|e| Some(crate::base::hash::hex(get(e, b"uuid")?.v.get(5..21)?)));
            let dir = self.dir.join(uuid.unwrap_or(format!("collection-{id}")));
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join(format!("removed.{}.bson", crate::base::clock::now_ms())), docs)?;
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
    let f = std::fs::File::options().write(true).create(true).truncate(false).open(Path::new(dir).join("lock"))?;
    f.try_lock().map_err(|_| io::Error::other("another server or application is using this directory"))?;
    Ok(f)
}
impl Db {
    /// Opens the data in a directory. `repl`: as a member of a replica set. `cut`: first undoes everything newer than that optime.
    pub fn open(dir: &str, repl: bool, cut: Option<u64>) -> io::Result<Arc<Db>> {
        crate::base::sys::private_dirs(dir.as_ref())?;
        let lock = lock_dir(dir)?;
        // Nothing has changed since the server stopped? Then the files need not be read.
        let mut fast = if cut.is_none() && !fail::again() { crate::storage::saved::fast(Path::new(dir)) } else { None };
        if fast.is_none() {
            crate::storage::log::readable(Path::new(dir))?; // before anything else is read
        }
        // both put the catalog there last of all
        let half = [(RESTORING, "restore"), (repair::STAGE, "repair")];
        if let Some((_, what)) = half.iter().find(|h| Path::new(dir).join(h.0).exists() && !Path::new(dir).join("catalog").exists()) {
            return Err(io::Error::other(format!("a {what} into this directory was cut short, and its data is not complete. Delete the directory and run the {what} again")));
        }
        if fail::again() {
            crate::storage::log::settle(Path::new(dir))?;
        }
        let bad = |m: &str| io::Error::other(format!("catalog: {m}"));
        let file = Path::new(dir).join("catalog");
        // after a cut, the newest catalog from before it
        let old = older_catalogs(dir)?;
        let mut from = file.clone();
        if let Some(c) = cut
            && Stored::read(&file).is_ok_and(|s| s.ts > c)
        {
            from = old.iter().rev().find(|x| x.0 <= c).map(|x| x.1.clone()).ok_or_else(|| bad("no catalog from before the cut is left"))?;
        }
        let mut stored = match Stored::read(&from) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if std::fs::read_dir(dir)?.flatten().any(|f| f.path().extension().is_some_and(|x| x == "seg")) {
                    return Err(bad(&format!("the catalog file is missing but data files exist. {RESTORE}")));
                }
                Stored { next: 1, next_local: LOCAL | 1, ..Default::default() }
            }
            r => r?,
        };
        let base = stored.ts;
        let sessions = crate::storage::txn::Sessions::default();
        let mut kept = kept_before(Path::new(dir));
        if !repl {
            kept.clear();
        }
        if !kept.is_empty() {
            fast = None; // they need what was replaced since
        }
        let known = fast.and_then(|f| f.fill(&stored, repl, Path::new(dir)));
        let (log, mut cat, past) = if let Some((log, cat, done, past)) = known {
            sessions.take_in(&done);
            work::trim(); // what was read to get here
            if repl {
                log.replicate();
            }
            (log, cat, past)
        } else {
            crate::storage::log::readable(Path::new(dir))?;
            // with the size of the documents
            let mut seen: HashMap<u32, (Ids, u64, Sizes)> = HashMap::new();
            let mut patches: HashMap<u32, HashMap<u32, u64>> = HashMap::new();
            let mut room = SizePages::default();
            let mut lost = Lost::new(dir);
            let mut past = Past::new();
            let mut history = History { from: kept.iter().map(|k| k.1).min().unwrap_or(u64::MAX), ..Default::default() };
            let mut replay = |seen: &mut HashMap<u32, (Ids, u64, Sizes)>, log: &Log, off: u64, r: &crate::storage::log::Rec| {
                let (ids, bytes, sizes) = seen.entry(r.coll).or_default();
                if r.kind == PATCH {
                    // (its document may be cleaned away already, when a newer version follows)
                    if ids.off(r.rid).is_some() {
                        log.info(off).live.fetch_add(r.size as u32, Relaxed);
                        if let Some(old) = patches.entry(r.coll).or_default().insert(r.rid, off) {
                            log.dead(old);
                        }
                        ids.recover(r.rid, ids.off(r.rid)); // it has changed
                    }
                    return;
                }
                if !patches.is_empty()
                    && matches!(r.kind, PUT | DEL)
                    && let Some(old) = patches.get_mut(&r.coll).and_then(|p| p.remove(&r.rid))
                {
                    log.dead(old);
                }
                let at = match r.kind {
                    PUT => {
                        *bytes += r.data.len() as u64;
                        ids.note(r.rid, &get(r.data, b"_id").unwrap_or(El::MISSING));
                        log.info(off).live.fetch_add(r.size as u32, Relaxed);
                        Some(off)
                    }
                    DEL => {
                        log.info(off).tomb.fetch_add(r.size as u32, Relaxed);
                        None
                    }
                    _ => return,
                };
                let old = ids.recover(r.rid, at);
                let had = sizes.set(&mut room, r.rid, at.map(|_| (r.data.len(), r.size)));
                if let Some(old) = old {
                    let (len, size) = had.unwrap_or_else(|| {
                        let r = log.rec(old);
                        (r.data.len(), r.size)
                    });
                    *bytes -= len as u64;
                    log.dead_by(old, size);
                }
                if let Some(s) = r.stamp().filter(|_| history.from != u64::MAX) {
                    history.add(Was { coll: r.coll, rid: r.rid, until: s.ts, old: old.unwrap_or(0), new: at.unwrap_or(0) }, r.part);
                }
            };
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
                        }
                    }
                    None if r.kind == NOTE => sessions.take_in(r.data),
                    _ => replay(&mut seen, log, off, r),
                },
                |r| lost.add(r),
            )?;
            for (kind, coll, rid, data) in lost.finish(&stored)? {
                let p = log.put(kind, coll, rid, &data).map_err(|e| io::Error::other(e.msg))?;
                log.info(p.off).live.fetch_sub(if kind == PUT { log.rec(p.off).size as u32 } else { 0 }, Relaxed); // replay counts it
                log.info(p.off).tomb.fetch_sub(if kind == DEL { log.rec(p.off).size as u32 } else { 0 }, Relaxed);
                replay(&mut seen, &log, p.off, &log.rec(p.off));
            }
            if repl {
                log.replicate();
            }
            let mut cat = Catalog { next: stored.next, next_local: stored.next_local, ..Default::default() };
            let mut defs: Vec<(Arc<Coll>, Vec<Def>)> = vec![];
            for e in stored.colls.values() {
                let (c, v) = Coll::from_entry(e).map_err(|e| bad(&e.msg))?;
                if !repl && c.name().starts_with(crate::storage::store::TEMP) {
                    continue; // the server stopped while an $out was filling it (in a set, the primary may still be at it, or drops it)
                }
                let (id, ns, c) = (c.id, c.ns.clone(), Arc::new(c));
                let mut d = c.write();
                (d.0.ids, d.0.bytes, _) = seen.remove(&id).unwrap_or_default();
                d.0.patched = patches.remove(&id).unwrap_or_default();
                if !d.patch_again(&log)? {
                    return Err(io::Error::other(format!("a change to a document of {ns} does not fit the document. {RESTORE}")));
                }
                drop(d);
                defs.push((c.clone(), v));
                cat.colls.insert(ns, c);
            }
            // what is left belongs to dropped collections
            for (d, _, mut sizes) in seen.into_values() {
                for (rid, off) in d.all().filter_map(|r| Some((r, d.off(r)?))) {
                    match sizes.set(&mut room, rid, None) {
                        Some((_, size)) => log.dead_by(off, size),
                        None => log.dead(off),
                    }
                }
            }
            patches.values().flat_map(|p| p.values()).for_each(|&p| log.dead(p));
            drop(room);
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
            (log, cat, past)
        };
        cat.users = stored.users.iter().map(|u| User::from_entry(u)).collect::<Res<_>>().map_err(|e| bad(&e.msg))?;
        cat.roles = stored.roles.iter().map(|r| Role::from_entry(r)).collect::<Res<_>>().map_err(|e| bad(&e.msg))?;
        let db = Db {
            dir: dir.into(),
            tidying: Mutex::default(),
            maker: Default::default(),
            saving: Mutex::default(),
            log: Arc::new(log),
            saved: Mutex::default(),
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
            started: std::time::Instant::now(),
            cleaned: AtomicU64::new(0),
            filed: AtomicU64::new(stored.ts),
            behind: AtomicBool::new(false),
            hurt: Mutex::default(),
            copying: Mutex::default(),
            away: Mutex::default(),
            emptied: Mutex::default(),
            _lock: lock,
        };
        if kept.is_empty() && let Err(e) = std::fs::remove_file(db.dir.join("snapshots")) && e.kind() != io::ErrorKind::NotFound {
            return Err(e); // it would name snapshots nobody looks after from here on
        }
        db.window.go_on(kept.into_iter().map(|(at, ts)| (at, db.log.snapshot_again(ts))));
        db.changed(&db.cat.read(None).unwrap(), true);
        // (a new set writes to the log before there is a first collection)
        if stored.ts > base || cut.is_some() || repl && !file.exists() {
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
                let d = std::mem::take(&mut *c.write());
                d.ids.all().filter_map(|r| d.ids.off(r)).chain(d.patched.values().copied()).for_each(|off| self.log.dead(off));
            }
        }
        some
    }
}

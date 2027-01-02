//! The database: collections, their indexes, the catalog file, space reclaiming and recovery.
//!
//! Lock order: one collection's data, then the catalog, then the log's tail. No thread holds two collections at once, except
//! to commit a transaction: that locks them in the order of their ids. A collection can be in use for long, so nobody waits
//! for one with the catalog locked.
use crate::base::lock::Mutex;
use crate::types::bson::*;
use crate::base::err::*;
use crate::base::lock::{Lock, Reading};
use crate::storage::log::Log;
use crate::base::waits::{self, Why};
use crate::base::work;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar};
use std::time::{Duration, Instant};

mod build;
mod catalog;
mod change;
mod clean;
mod coll;
mod data;
mod files;
mod ident;
mod indexes;
mod names;
mod open;
pub mod repair;
mod uses;
mod write;
use catalog::*;
use clean::Hurt;
use coll::or_move;
pub use change::NEXT_UUID;
pub use catalog::{Catalog, Named};
pub use coll::{Coll, Step};
pub use data::{Changing, Data, Made};
pub use files::{sealed, write_doc, write_whole};
pub use ident::{duplicate, id_def_of, id_key, id_spec, is_id_key};
pub use indexes::Altered;
pub use names::{RANGES, TEMP, filling, internal_db, plain_system, valid_db, valid_ns};
pub use open::{Fast, RESTORING, older_catalogs};
#[cfg(feature = "embed")]
pub use uses::{ME, new_counter};
pub use uses::{READS, USED, USES, Uses, WRITES, Way};

/// Bytes of markers for deleted documents that are not worth a look at how many of them are needed.
const MARKERS: u64 = 4 << 20;
/// After so many segments in a row whose cleaning gained nothing, the cleaner rests for so long.
const VAIN: u32 = 16;
const REST: Duration = Duration::from_secs(60);
/// How much more of the log than the oplog is kept for members that make their first copy, are down or are behind.
const FOR_COPIES: u64 = if cfg!(feature = "tiny-segments") { 64 } else { 128 };
/// How many segments that only snapshots need are kept at least, if there are so many. Of a large oplog it is twice its size.
const FOR_PAST: u64 = if cfg!(feature = "tiny-segments") { 16 } else { 32 };
/// How long such a member may be silent before it is given up. It reads all its data when it has the copy, and then goes on.
const SILENT: Duration = Duration::from_secs(600);
/// Collections up to this size are indexed in one step.
const SMALL: (usize, u64) = (2000, 16 << 20);

pub struct Db {
    pub dir: PathBuf,
    /// Held while tidy() is at work.
    pub(in crate::storage) tidying: Mutex<()>,
    /// Held while indexes are saved.
    pub(in crate::storage) saving: Mutex<()>,
    pub log: Arc<Log>,
    /// The content of files, which is not in the log.
    pub blobs: Arc<crate::storage::blobs::Blobs>,
    pub maker: crate::storage::cols::Maker,
    /// Makes what searches for near vectors look at first.
    pub builder: crate::storage::vectors::Builder,
    /// The catalog's entries as last saved, by hash: collections by id, then users and roles.
    saved: Mutex<Saved>,
    /// What collections were called before, and the optime at which that ended, as far back as the log goes.
    past: Mutex<Past>,
    /// The time series among all those.
    series: Mutex<HashSet<[u8; 16]>>,
    /// Counts the ends of transactions, for writes that wait for one.
    settled: Mutex<u64>,
    pub(in crate::storage) ended: Condvar,
    pub sessions: crate::storage::txn::Sessions,
    /// Everything up to this optime is on a majority of the members: no rollback goes back further.
    pub(in crate::storage) committed: AtomicU64,
    /// Bytes of log to keep as the oplog.
    pub(in crate::storage) oplog: AtomicU64,
    /// Changes newer than this many seconds are kept too, however many there are.
    pub(in crate::storage) hours: AtomicU64,
    cat: Lock<Catalog>,
    /// Changes whenever the catalog does; lets threads keep their own collection lookups.
    pub(in crate::storage) version: AtomicU64,
    /// The version that brought the last change to users or roles: a connection knows its rights until then.
    pub(in crate::storage) people: AtomicU64,
    shown: Mutex<Shown>,
    pub window: crate::storage::mvcc::Window,
    dropped: Mutex<Vec<Arc<Coll>>>,
    /// Segments with documents of those, which cannot be emptied before they are accounted for.
    stuck: Mutex<Vec<usize>>,
    /// Cleaning went on and on and gained nothing: until when to leave it.
    rest: Mutex<Option<Instant>>,
    /// Names that collections had, and until when, as long as a snapshot may ask for them.
    pub(in crate::storage) moved: Mutex<Vec<(String, u64)>>,
    /// Held while a view is made or changed, from the look at what it reads on.
    pub views: std::sync::Mutex<()>,
    pub started: std::time::Instant,
    /// Hears of such a note (`RANGES`) before what another member wrote after it is there: the note, or none if it went, and its optime.
    pub marked: std::sync::OnceLock<Box<dyn Fn(Option<&[u8]>, u64) + Send + Sync>>,
    /// Hears which collection, by its name and UUID, is about to leave that name because another member has dropped or renamed it.
    pub leaves: std::sync::OnceLock<Box<dyn Fn(&str, &[u8; 16]) + Send + Sync>>,
    /// Could other members of the set do without this one, which then gets its data from them when its own is damaged?
    pub others: AtomicBool,
    pub(in crate::storage) cleaned: AtomicU64,
    /// The optime the catalog's file has everything up to, and whether the log has newer changes that could not be written there.
    filed: AtomicU64,
    /// Bytes of the users and roles in it.
    listed: AtomicUsize,
    /// The optime that it says. 0: not known, so it has to be read.
    dated: AtomicU64,
    behind: AtomicBool,
    /// Nothing is left that bring_in() would have to bring.
    brought: AtomicBool,
    /// Segments with damaged records, which the cleaner leaves where they are.
    hurt: Mutex<Vec<Hurt>>,
    /// Members that are making their first copy from this one, by their ids: the segment that each will read on from, and when
    /// it last asked.
    copying: Mutex<HashMap<i64, (u64, Instant)>>,
    /// The optimes at which the logs of other members end.
    away: Mutex<Vec<u64>>,
    /// Databases whose last collection was dropped, on members of a replica set.
    pub(in crate::storage) emptied: Mutex<HashSet<String>>,
    /// Keeps others out of the directory. The last field: it goes when everything else has.
    #[cfg_attr(not(feature = "embed"), allow(dead_code))]
    lock: std::fs::File,
}

/// A UUID as the value of a binary field.
pub fn uuid(id: &[u8; 16]) -> Vec<u8> {
    binary(4, id)
}

impl Db {
    /// For how long the disk has been at the same write or flush, of the log or of the files beside it. One that is gone without an error never ends it.
    pub fn stuck(&self) -> std::time::Duration {
        self.log.stuck().max(self.blobs.stuck())
    }
    /// Everything up to this optime is on a majority of the members: no rollback goes back further.
    pub fn committed(&self) -> u64 {
        self.committed.load(SeqCst)
    }
    /// A majority has everything up to this optime. Says whether that is news.
    pub fn commit_to(&self, ts: u64) -> bool {
        self.committed.fetch_max(ts, SeqCst) < ts
    }
    /// Bytes of log that are kept as the oplog.
    pub fn oplog_size(&self) -> u64 {
        self.oplog.load(Acquire)
    }
    pub fn keep_oplog(&self, bytes: u64) {
        self.oplog.store(bytes, Release);
        self.log.may_reach((bytes / crate::storage::log::SEG / 2).max(1));
    }
    /// Keeps changes newer than this too, however many there are.
    pub fn keep_seconds(&self, n: u64) {
        self.hours.store(n, Release);
    }
    /// Changes whenever the catalog does.
    pub fn version(&self) -> u64 {
        self.version.load(Acquire)
    }
    /// The version that brought the last change to users or roles.
    pub fn people_version(&self) -> u64 {
        self.people.load(Acquire)
    }
    /// Segments cleaned since the start.
    pub fn cleaned(&self) -> u64 {
        self.cleaned.load(Relaxed)
    }
    /// A collection had this name until then; a snapshot from before may ask for it.
    pub fn was_called(&self, ns: &str, until: u64) {
        self.moved.lock().unwrap().push((ns.into(), until));
    }
    /// The catalog, for commands.
    pub fn catalog(&self) -> Res<Reading<'_, Catalog>> {
        or_move(u32::MAX, |t| self.cat.read(t))
    }
    /// The lock on the directory once more, which holds until both are gone.
    #[cfg(feature = "embed")]
    pub fn lock_again(&self) -> std::io::Result<std::fs::File> {
        self.lock.try_clone()
    }
    /// All collections and views, for whoever looks into them: none may be locked by a thread that has the catalog locked. Waits as
    /// long as it takes.
    pub fn colls(&self) -> Vec<Arc<Coll>> {
        self.cat.read(None).unwrap().colls.values().cloned().collect()
    }
    /// Waits until nothing changes the data or the files any more, once the gate is shut.
    pub fn still(&self, look: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        let step = Some(Duration::from_millis(100));
        while self.cat.write(step).is_none() {
            look()?;
        }
        let all = self.colls();
        for c in all {
            while c.data.write(step).is_none() {
                look()?;
            }
        }
        while self.tidying.try_lock().is_err() {
            look()?;
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
    /// The collection of this name; asking for a view is an error.
    pub fn coll(&self, ns: &str) -> Res<Option<Arc<Coll>>> {
        self.any(ns)?.map(|c| self.no_view(c)).transpose()
    }
    pub fn no_view(&self, c: Arc<Coll>) -> Res<Arc<Coll>> {
        if c.is_view() { err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {} is a view, not a collection", c.ns)) } else { Ok(c) }
    }
    /// The collection or view of this name.
    pub fn any(&self, ns: &str) -> Res<Option<Arc<Coll>>> {
        if ns.ends_with(".system.views") {
            return Ok(None); // its documents come from the catalog
        }
        // each thread keeps the collections it found until the catalog changes
        thread_local! {
            static SEEN: std::cell::RefCell<(u64, HashMap<String, (Arc<Coll>, Arc<Uses>)>)> = std::cell::RefCell::default();
        }
        // what a command names comes first; what it looks up besides does not count for top
        let first = |u: &Arc<Uses>| {
            USED.with_borrow_mut(|x| {
                x.get_or_insert_with(|| u.clone());
            })
        };
        SEEN.with_borrow_mut(|(ver, map)| {
            let now = self.version.load(Acquire);
            if *ver != now {
                map.clear();
                *ver = now;
            }
            if let Some((c, u)) = map.get(ns) {
                first(u);
                return Ok(Some(c.clone()));
            }
            let c = match self.shown(ns, now) {
                None => self.catalog()?.colls.get(ns).cloned(),
                c => c,
            };
            if let Some(c) = &c {
                let u = c.my_uses();
                first(&u);
                map.insert(ns.into(), (c.clone(), u));
            }
            Ok(c)
        })
    }
    /// Gives back the memory of a database that is being closed. Threads that used it may remember its collections for long.
    pub fn clear(&self) {
        for c in self.colls() {
            *c.write() = Data::default();
        }
    }
    /// Bytes used and in all on the disk the data is on.
    pub fn disk_space(&self) -> (u64, u64) {
        crate::base::sys::disk(self.dir.as_ref()).map_or((0, 0), |(all, free, _)| (all - free, all))
    }
    /// The collection that had this name at an optime. One dropped since then is still there, marked as dropped.
    pub fn coll_at(&self, ns: &str, ts: u64) -> Res<Option<Arc<Coll>>> {
        if let Some(c) = self.any(ns)?.filter(|c| c.born() <= ts) {
            return Ok(Some(c));
        }
        if let Some(c) = self.dropped.lock().unwrap().iter().find(|c| c.ns == ns && c.born() <= ts && c.gone() > ts) {
            return Ok(Some(c.clone()));
        }
        if self.moved.lock().unwrap().iter().any(|m| m.0 == ns && m.1 > ts) {
            return err(SNAPSHOT_UNAVAILABLE, format!("Unable to read from a snapshot due to pending collection catalog changes to collection '{ns}'; please retry the operation."));
        }
        Ok(None)
    }
    /// Wakes those who wait for some transaction to end.
    pub fn one_ended(&self) {
        *self.settled.lock().unwrap() += 1;
        self.ended.notify_all();
    }
    /// Waits a moment for some transaction to end. On a network thread the command moves to the pool instead.
    pub fn wait(&self) -> Res<()> {
        if work::movable() {
            return err(OFFLOAD, "");
        }
        let n = self.settled.lock().unwrap();
        let was = *n;
        let _wait = waits::wait(Why::Transaction, 0, false);
        drop(self.ended.wait_timeout_while(n, Duration::from_millis(20), |n| *n == was).unwrap());
        work::look()
    }

}

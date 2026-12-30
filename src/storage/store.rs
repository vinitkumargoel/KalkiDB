//! The database: collections, their indexes, the catalog file, space reclaiming and recovery.
//!
//! Lock order: one collection's data, then the catalog, then the log's tail. No thread holds two collections at once, except
//! to commit a transaction: that locks them in the order of their ids. A collection can be in use for long, so nobody waits
//! for one with the catalog locked.
use crate::base::events::note;
use crate::base::events::Event;
use crate::base::fail;
use crate::base::lock::Mutex;
use crate::commands::auth::{self, Cred, Mech};
use crate::types::bson::*;
use crate::types::collation::{self, Rule};
use crate::base::err::*;
use crate::storage::gate;
use crate::storage::ids::Ids;
use crate::storage::index::*;
use crate::storage::spec::Kind;
use crate::base::lock::{Lock, Reading, Writing};
use crate::storage::log::{DEL, Edit, Hashed, LEAST, LOCAL, Log, NOTE, PATCH, PUT, Patched, Place, RESTORE, Rec, Tells, rec_size, splice};
use crate::storage::mvcc::{Extra, HISTORY_READ, id_key_of, kept_before, only_id, unique_key};
use crate::storage::oplog;
use crate::storage::rebuild;
use crate::storage::options::Options;
use crate::base::waits::{self, Why};
use crate::base::work;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, RwLock};
use std::time::{Duration, Instant};

mod build;
mod catalog;
mod clean;
pub mod repair;
mod users;
mod write;
use build::chooses;
use catalog::*;
use clean::Hurt;
pub use catalog::Named;
pub use users::{Role, User, uuid};

/// How long a network thread waits for a lock before the command moves to the pool.
const PATIENCE: Duration = Duration::from_millis(2);
/// Bytes of markers for deleted documents that are not worth a look at how many of them are needed.
const MARKERS: u64 = 4 << 20;
/// After so many segments in a row whose cleaning gained nothing, the cleaner rests for so long.
const VAIN: u32 = 16;
const REST: Duration = Duration::from_secs(60);
/// How long a job of many steps waits for others to have their turn before it goes on.
const TURN: Duration = Duration::from_millis(100);
/// How long one such step may keep a collection locked, about.
const STEP: Duration = Duration::from_millis(2);
/// How much more of the log than the oplog is kept for members that make their first copy, are down or are behind.
const FOR_COPIES: u64 = if cfg!(feature = "tiny-segments") { 64 } else { 128 };
/// How long such a member may be silent before it is given up. It reads all its data when it has the copy, and then goes on.
const SILENT: Duration = Duration::from_secs(600);
/// Collections up to this size are indexed in one step.
const SMALL: (usize, u64) = (2000, 16 << 20);

/// What the names of the collections that $out is filling begin with, after the database.
pub const TEMP: &str = "tmp.agg_out.";

pub struct Coll {
    pub id: u32,
    pub ns: String,
    pub uuid: [u8; 16],
    /// Most bytes and documents a capped collection keeps.
    pub capped: Option<(i64, i64)>,
    options: RwLock<Arc<Options>>,
    /// How strings compare unless a command says otherwise.
    pub rule: Rule,
    /// Is it a time series?
    pub series: bool,
    view: bool,
    /// Is there more to a write here than storing the document: a validator, or measurements to arrange?
    pub choosy: AtomicBool,
    data: Lock<Data>,
    /// The finished indexes as the catalog stores them.
    defs: Mutex<Vec<Vec<u8>>>,
    /// Those among them that this member still builds, while it goes on with the log.
    late: Mutex<Vec<Vec<u8>>>,
    /// The hash of the entry that the catalog's file on disk has. 0: not known.
    filed: AtomicU64,
    pub drop: AtomicBool,
    /// What each thread did here, by the thread's number.
    uses: Mutex<Vec<(u64, Arc<Uses>)>>,
    /// Open transactions that have used it. It cannot be dropped, renamed or given indexes meanwhile.
    pub users: AtomicU32,
    /// Optime at which it was made; a snapshot from before does not know it.
    pub born: AtomicU64,
    /// Optime of the last change to its indexes or options: older transactions must not write to it.
    pub altered: AtomicU64,
    /// Optime at which it was dropped; snapshots from before still read it.
    pub gone: AtomicU64,
    /// How many wait to drop or rename it.
    pub wanted: AtomicUsize,
    /// Transactions with changes to it that have promised to commit. It gets no index until then: they could not keep to that.
    pub promised: AtomicU32,
}
/// What a command does with a collection's documents.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    Reads,
    Writes,
    Other,
}
#[derive(Default)]
pub struct Uses {
    /// Commands that used a collection and the microseconds they took, two numbers for each of the kinds in USES,
    /// and how often they read all of it.
    pub n: [AtomicU64; 2 * USES.len() + 1],
    /// How many took how long: the shortest time of a step, see step(), what they do, and their number.
    pub took: Mutex<Vec<(u64, Way, u64)>>,
}
impl Uses {
    /// Only the thread these belong to may count.
    pub fn add(&self, i: usize, n: u64) {
        self.n[i].store(self.n[i].load(Relaxed) + n, Relaxed);
    }
    /// Counts `n` uses of a kind. When they were timed, with the microseconds and how many the time stands for.
    pub fn count(&self, kind: usize, n: u64, took: Option<(u64, u64)>) {
        self.add(2 * kind, n);
        let Some((micros, weight)) = took else { return };
        self.add(2 * kind + 1, micros * weight);
        let way = match kind {
            7.. => Way::Other,
            k if WRITES.contains(&k) => Way::Writes,
            _ => Way::Reads,
        };
        let (step, mut all) = (step(micros), self.took.lock().unwrap());
        match all.iter_mut().find(|t| t.0 == step && t.1 == way) {
            Some(t) => t.2 += weight,
            None => all.push((step, way, weight)),
        }
    }
}
/// Where the step of a histogram that this many microseconds are in begins: powers of two, and halfway between them from
/// 2048 to 2 seconds.
pub fn step(micros: u64) -> u64 {
    if micros < 2 {
        return 0;
    }
    let low = 1 << micros.ilog2().min(40);
    if (1 << 11..1 << 21).contains(&low) && micros >= low + low / 2 { low + low / 2 } else { low }
}
/// Kinds of use as the command top names them. The commands are those that read documents, those that write them, and
/// others: without a lock, with one for reading and with one for writing.
pub const USES: [&str; 10] = ["queries", "getmore", "insert", "update", "remove", "commands", "commands", "commands", "commands", "commands"];
/// Those of a kind of lock, as top and the latencies of $collStats see them.
pub const READS: [usize; 4] = [0, 1, 5, 8];
pub const WRITES: [usize; 5] = [2, 3, 4, 6, 9];
#[derive(Default)]
pub struct Data {
    pub ids: Ids,
    /// Records with small changes since they were last written whole, and where the log has these. See log/patch.rs.
    pub patched: HashMap<u32, u64>,
    /// Those of them that have changed their size, or that may not change in the log: the documents as they are now.
    grown: HashMap<u32, Vec<u8>>,
    pub idx: Vec<Index>,
    /// Size of all documents.
    pub bytes: u64,
    /// Ordered _id index, built the first time a query wants _id order or a range of _ids.
    pub by_id: Option<Box<Index>>,
    /// How _ids compare.
    pub rule: Rule,
    /// Several documents may have the same _id: those of a time series.
    pub loose: bool,
    /// Documents are read in the order of their _ids.
    pub clustered: Option<String>,
    /// Counts changes, so work done under a read lock can tell whether it is stale.
    pub ver: u64,
    /// Counts documents that the cleaner has moved.
    moved: u64,
    /// What is saved on disk of the indexes.
    pub kept: Mutex<crate::storage::saved::Kept>,
    /// What open snapshots and transactions need to know. None on a server that has none.
    pub extra: Option<Box<Extra>>,
    /// Values of fields that queries go through again and again.
    pub cols: crate::storage::cols::Columns,
    /// Set while records and indexes disagree.
    busy: bool,
}
/// The data of a collection, for changing it.
pub struct Changing<'a>(Writing<'a, Data>);
impl std::ops::Deref for Changing<'_> {
    type Target = Data;
    #[inline]
    fn deref(&self) -> &Data {
        &self.0
    }
}
impl std::ops::DerefMut for Changing<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Data {
        &mut self.0
    }
}
impl Drop for Changing<'_> {
    #[inline]
    fn drop(&mut self) {
        // The log on disk is sound, so a restart puts right what is in memory.
        if self.0.busy && std::thread::panicking() {
            fail::mark(format_args!("a change to a collection failed halfway; stopping, a restart recovers"));
        }
    }
}
/// Takes a lock for a command. A network thread may not wait long: there the command starts over in the pool. A pool thread
/// waits until the command is given up.
fn or_move<T>(at: u32, got: impl Fn(Option<Duration>) -> Option<T>) -> Res<T> {
    if work::movable() {
        if work::hurries() {
            return got(Some(Duration::ZERO)).map_or_else(|| err(OFFLOAD, ""), Ok);
        }
        return got(Some(if work::brief() { PATIENCE / 40 } else { PATIENCE })).map_or_else(
            || {
                work::held_up(at);
                err(OFFLOAD, "")
            },
            Ok,
        );
    }
    loop {
        if let Some(g) = got(Some(Duration::from_millis(100))) {
            return Ok(g);
        }
        work::look()?;
    }
}
/// The time a job of many steps has had a collection locked.
pub struct Step(Instant, u32);
impl Step {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Step {
        Step(Instant::now(), 0)
    }
    /// Is the step long enough, after one more document of this size? The clock costs something too, so small ones are counted first.
    #[inline]
    pub fn over(&mut self, size: usize) -> bool {
        self.1 += 1;
        (size > 4096 || self.1 % 16 == 0) && self.0.elapsed() > STEP
    }
}
impl Coll {
    pub fn new(id: u32, ns: &str, uuid: [u8; 16], options: Arc<Options>, data: Data) -> Coll {
        let choosy = AtomicBool::new(options.choosy());
        let data = Data { rule: options.rule, loose: options.series.is_some(), clustered: options.clustered.clone(), ..data };
        let c = Coll {
            id,
            ns: ns.into(),
            uuid,
            capped: options.capped,
            rule: options.rule,
            series: options.series.is_some(),
            view: options.view.is_some(),
            options: RwLock::new(options),
            choosy,
            data: Lock::new(Why::Collection, data),
            defs: Mutex::default(),
            late: Mutex::default(),
            filed: AtomicU64::new(0),
            drop: AtomicBool::new(false),
            users: AtomicU32::new(0),
            born: AtomicU64::new(0),
            altered: AtomicU64::new(0),
            gone: AtomicU64::new(0),
            wanted: AtomicUsize::new(0),
            promised: AtomicU32::new(0),
            uses: Mutex::default(),
        };
        c.note(&c.read());
        c
    }
    /// This thread's counters. Each thread has its own, so that a busy collection is not slowed down by counting.
    fn my_uses(&self) -> Arc<Uses> {
        let me = ME.get();
        let mut all = self.uses.lock().unwrap();
        if let Some(u) = all.iter().find(|u| u.0 == me) {
            return u.1.clone();
        }
        let u: Arc<Uses> = Arc::default();
        all.push((me, u.clone()));
        u
    }
    /// Commands and microseconds for each kind in USES, over all threads, and reads of the whole collection.
    pub fn used(&self) -> [u64; 2 * USES.len() + 1] {
        let all = self.uses.lock().unwrap();
        std::array::from_fn(|i| all.iter().map(|u| u.1.n[i].load(Relaxed)).sum())
    }
    /// How many commands of a kind took how long, for each step that has any.
    pub fn took(&self, way: Way) -> std::collections::BTreeMap<u64, u64> {
        let mut all = std::collections::BTreeMap::new();
        for u in self.uses.lock().unwrap().iter() {
            for t in u.1.took.lock().unwrap().iter().filter(|t| t.1 == way) {
                *all.entry(t.0).or_insert(0) += t.2;
            }
        }
        all
    }
    pub fn options(&self) -> Arc<Options> {
        self.options.read().unwrap().clone()
    }
    pub fn set_options(&self, o: Arc<Options>) {
        *self.options.write().unwrap() = o;
    }
    pub fn is_view(&self) -> bool {
        self.view
    }
    /// Waits as long as it takes. Only for the pool and background threads.
    pub fn read(&self) -> Reading<'_, Data> {
        self.data.read(None).unwrap()
    }
    pub fn write(&self) -> Changing<'_> {
        loop {
            let d = self.data.write(None).unwrap();
            if gate::pass(false) {
                return Changing(d);
            }
            drop(d);
            let _ = gate::wait(false);
        }
    }
    /// Refuses a document, or keys, for which there is no memory. A capped collection makes room by itself, and what the server
    /// notes for its own work is little.
    fn room(&self) -> Res<()> {
        if !work::crowded() || self.capped.is_some() || internal_db(self.db_name()) { Ok(()) } else { work::grow() }
    }
    /// The same for the keys of one document, which may be a million of an array.
    fn room_for<'a>(&self, keys: impl Iterator<Item = &'a Keys> + Clone) -> Res<()> {
        if keys.clone().map(|k| k.v.len()).sum::<usize>() < 10_000 || self.capped.is_some() || internal_db(self.db_name()) {
            return Ok(());
        }
        work::grow_much(keys.flat_map(|k| &k.v).map(|k| k.len() + 16).sum())
    }
    /// Between two steps of a long job, with the collection unlocked: lets those who wait for it go first.
    pub fn give_way(&self) {
        self.data.give_way(TURN);
    }
    /// For commands, wherever they run.
    pub fn look(&self) -> Res<Reading<'_, Data>> {
        or_move(self.id, |t| self.data.read(t))
    }
    /// The version of its data, or None when somebody is changing it.
    pub fn version(&self) -> Option<u64> {
        self.data.glance().map(|d| d.ver)
    }
    pub fn change(&self) -> Res<Changing<'_>> {
        loop {
            let d = or_move(self.id, |t| self.data.write(t))?;
            if gate::pass(true) {
                return Ok(Changing(d));
            }
            drop(d);
            gate::wait(true)?;
        }
    }
    /// What the catalog says about the collection. Everything it needs after a restart, or on another member of a replica set,
    /// is in here.
    pub fn entry(&self) -> Vec<u8> {
        let mut o = Vec::new();
        let d = o.begin();
        o.i64("id", self.id as i64);
        o.str("ns", &self.ns);
        o.bin("uuid", 4, &self.uuid);
        o.doc("options", &self.options().to_doc());
        let a = o.begin_el(ARRAY, b"idx");
        self.defs.lock().unwrap().iter().enumerate().for_each(|(i, d)| o.raw(DOC, &idx(i), d));
        o.end(a);
        o.end(d);
        o
    }
    /// The collection an entry describes, still empty, and the indexes it is to have.
    pub fn from_entry(e: &[u8]) -> Res<(Coll, Vec<Def>)> {
        let Some(ns) = opt_str(e, "ns") else { return bad("a collection has no name") };
        let uuid = get(e, b"uuid").and_then(|u| uuid_in(&u)).unwrap_or([0; 16]);
        let mut options = crate::language::expr::from_store(|| Options::parse(opt_doc(e, "options"), ns))?;
        if let Some(s) = get(e, b"size") {
            options.capped = Some((s.as_i64().unwrap_or(0), opt_int(e, "max", 0))); // as catalogs had it at first
        }
        let defs = get(e, b"idx").iter().flat_map(|i| i.items()).map(|i| Def::parse(i.v)).collect::<Res<_>>()?;
        Ok((Coll::new(opt_int(e, "id", 0) as u32, ns, uuid, Arc::new(options), Data::default()), defs))
    }
    /// Keeps what the catalog will say about the indexes up to date. Call after changing them, with the data locked.
    pub fn note(&self, d: &Data) {
        let mut all: Vec<Vec<u8>> = d.ready().map(|i| i.def.to_doc()).collect();
        // The log has these already: a catalog without them would have a restart forget them.
        let late = self.late.lock().unwrap();
        all.extend(late.iter().filter(|l| !d.ready().any(|i| Some(&i.def.name[..]) == opt_str(l, "name"))).cloned());
        *self.defs.lock().unwrap() = all;
    }
    /// Indexes that this member is about to build beside its other work. Until they are there nothing else changes the catalog's entry.
    /// Call with the data locked, before note().
    pub fn set_late(&self, defs: &[Vec<u8>]) {
        self.late.lock().unwrap().extend_from_slice(defs);
    }
    pub fn has_late(&self) -> bool {
        !self.late.lock().unwrap().is_empty()
    }
    /// Builds them, one after another.
    pub fn build_late(&self, log: &Log) {
        while let Some(def) = { let l = self.late.lock().unwrap(); l.first().cloned() } {
            let tick = &mut || if crate::base::stop::stopped() { err(INTERRUPTED, "the server stops") } else { Ok(()) };
            match crate::storage::index::Def::parse(&def).and_then(|x| self.build_index(log, x, |a, b| Ok(a.name == b.name), tick)) {
                Err(e) if !self.drop.load(Acquire) && !crate::base::stop::stopped() => {
                    eprintln!("replication: index {} of {} could not be built yet: {}", opt_str(&def, "name").unwrap_or(""), self.ns, e.msg);
                    std::thread::sleep(Duration::from_secs(1));
                }
                Err(_) => return,
                Ok(_) => {
                    let d = self.write();
                    self.late.lock().unwrap().remove(0);
                    self.note(&d);
                }
            }
        }
    }
    /// Not replicated: it belongs to this server.
    pub fn local(&self) -> bool {
        self.id & LOCAL != 0
    }
    /// Are documents to be remembered as they were before a change, for change streams?
    pub fn images(&self) -> bool {
        self.choosy.load(Relaxed) && self.options().images
    }
    /// The catalog's descriptions of its indexes.
    pub fn read_defs(&self) -> Vec<Vec<u8>> {
        self.defs.lock().unwrap().clone()
    }
    pub fn db_name(&self) -> &str {
        self.ns.split_once('.').map_or(&self.ns, |x| x.0)
    }
    pub fn name(&self) -> &str {
        self.ns.split_once('.').map_or("", |x| x.1)
    }
}

#[derive(Default)]
pub struct Catalog {
    pub colls: BTreeMap<String, Arc<Coll>>,
    pub users: Vec<User>,
    pub roles: Vec<Role>,
    pub next: u32,
    /// The next id for a collection that is not replicated.
    next_local: u32,
    secret: std::sync::OnceLock<[u8; 32]>,
}
impl Catalog {
    /// A key made anew in each process, for answers about users that do not exist.
    pub fn secret(&self) -> [u8; 32] {
        *self.secret.get_or_init(random_bytes)
    }
    /// Refuses the name of a collection whose database would be new, but for another one spelled with other capitals.
    fn other_case(&self, ns: &str) -> Res<()> {
        let db = ns.split_once('.').map_or(ns, |x| x.0);
        let there = |n: &String| n.starts_with(db) && n.as_bytes().get(db.len()) == Some(&b'.');
        if !self.colls.range(format!("{db}.")..).next().is_some_and(|(n, _)| there(n))
            && let Some(d) = self.colls.values().map(|c| c.db_name()).find(|d| d.eq_ignore_ascii_case(db))
        {
            return err(DATABASE_DIFFER_CASE, format!("db already exists with different case already have: [{d}] trying to create [{db}]"));
        }
        Ok(())
    }
}
/// The collections as the last finished change to the catalog left them, for who looks one up while the next change waits for the
/// disk with the catalog locked. They see what a thread sees that has looked it up before.
#[derive(Default)]
struct Shown {
    /// Nobody may use it when the catalog's version is another one.
    version: u64,
    /// In the order of their names.
    colls: Vec<Arc<Coll>>,
    /// Hash of the users and roles, begun with a number that nobody knows.
    people: u64,
}
/// The catalog, locked for a change. At the end the change is shown to everyone.
pub struct Editing<'a> {
    db: &'a Db,
    cat: Writing<'a, Catalog>,
}
impl std::ops::Deref for Editing<'_> {
    type Target = Catalog;
    fn deref(&self) -> &Catalog {
        &self.cat
    }
}
impl std::ops::DerefMut for Editing<'_> {
    fn deref_mut(&mut self) -> &mut Catalog {
        &mut self.cat
    }
}
impl Drop for Editing<'_> {
    fn drop(&mut self) {
        self.db.show(&self.cat); // and then the lock goes
    }
}
/// Profiler settings of one database.
#[derive(Clone)]
pub struct Profile {
    pub level: i32,
    pub slow_ms: i64,
    pub sample: f64,
    pub filter: Option<(Vec<u8>, crate::language::query::M)>,
}

/// A version that the log says was replaced: what was at the record until then, and what came. 0: nothing.
struct Was {
    coll: u32,
    rid: u32,
    until: u64,
    /// Each with its patch, if there is one.
    old: (u64, u64),
    new: (u64, u64),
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

/// Counts one waiting for a collection.
struct Waits<'a>(&'a AtomicUsize);
impl<'a> Waits<'a> {
    fn new(n: &'a AtomicUsize) -> Waits<'a> {
        n.fetch_add(1, AcqRel);
        Waits(n)
    }
}
impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, AcqRel);
    }
}
pub struct Db {
    pub dir: PathBuf,
    /// Held while tidy() is at work.
    pub(crate) tidying: Mutex<()>,
    /// Held while indexes are saved.
    pub saving: Mutex<()>,
    pub log: Arc<Log>,
    pub maker: crate::storage::cols::Maker,
    /// The catalog's entries as last saved, by hash: collections by id, then users and roles.
    saved: Mutex<Saved>,
    /// What collections were called before, and the optime at which that ended, as far back as the log goes.
    past: Mutex<Past>,
    /// Counts the ends of transactions, for writes that wait for one.
    pub settled: Mutex<u64>,
    pub ended: Condvar,
    pub sessions: crate::storage::txn::Sessions,
    /// Everything up to this optime is on a majority of the members: no rollback goes back further.
    pub committed: AtomicU64,
    /// Bytes of log to keep as the oplog.
    pub oplog: AtomicU64,
    /// Changes newer than this many seconds are kept too, however many there are.
    pub hours: AtomicU64,
    cat: Lock<Catalog>,
    /// Changes whenever the catalog does; lets threads keep their own collection lookups.
    pub version: AtomicU64,
    /// The version that brought the last change to users or roles: a connection knows its rights until then.
    pub people: AtomicU64,
    shown: Mutex<Shown>,
    pub window: crate::storage::mvcc::Window,
    dropped: Mutex<Vec<Arc<Coll>>>,
    /// Segments with documents of those, which cannot be emptied before they are accounted for.
    stuck: Mutex<Vec<usize>>,
    /// Cleaning went on and on and gained nothing: until when to leave it.
    rest: Mutex<Option<Instant>>,
    /// Names that collections had, and until when, as long as a snapshot may ask for them.
    pub moved: Mutex<Vec<(String, u64)>>,
    pub profiles: RwLock<HashMap<String, Profile>>,
    pub profiling: AtomicBool,
    pub started: std::time::Instant,
    pub cleaned: AtomicU64,
    /// The optime the catalog's file has everything up to, and whether the log has newer changes that could not be written there.
    filed: AtomicU64,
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
    pub emptied: Mutex<HashSet<String>>,
    /// Keeps others out of the directory. The last field: it goes when everything else has.
    pub lock: std::fs::File,
}

static COUNTERS: AtomicU64 = AtomicU64::new(0);
/// A number for counters that only one thread at a time adds to.
pub fn new_counter() -> u64 {
    COUNTERS.fetch_add(1, Relaxed)
}
thread_local! {
    /// The number under which this thread counts.
    pub static ME: std::cell::Cell<u64> = std::cell::Cell::new(new_counter());
    /// Where the running command counts for top: the first collection it looked up.
    pub static USED: std::cell::RefCell<Option<Arc<Uses>>> = const { std::cell::RefCell::new(None) };
    /// The UUID that the next collection this thread makes has to get, for applyOps.
    pub static NEXT_UUID: std::cell::Cell<Option<[u8; 16]>> = const { std::cell::Cell::new(None) };
}
/// Replaces a file in one step: after a crash it holds either what it did or all of this. After an error it is unchanged.
/// When nobody can say which of the two the disk has, the database has failed, as when the log can't be flushed: going on with
/// the old one in memory would lose what is written from then on, if the disk has the new one.
pub fn write_whole(file: &Path, parts: &[&[u8]]) -> io::Result<()> {
    let tmp = file.with_extension("new");
    let mut f = crate::base::sys::private_to_write(&tmp)?;
    for p in parts {
        io::Write::write_all(&mut f, p)?;
    }
    f.sync_all()?;
    drop(f);
    let dir = crate::base::sys::dir_to_sync(file.parent().unwrap())?;
    fail::check()?;
    std::fs::rename(&tmp, file)?;
    if let Err(e) = crate::base::sys::settled(file).and_then(|_| dir.sync_all()) {
        fail::leave(format_args!("flushing {} to disk failed after it was replaced: {e}", file.display()));
        return Err(fail::error().into());
    }
    Ok(())
}
/// Replaces a file by a document with its checksum before it.
pub fn write_doc(file: &Path, d: &[u8]) -> io::Result<()> {
    write_whole(file, &[&hash_bytes(7, d).to_le_bytes(), d])
}
/// The document of such a file, unless it is damaged.
pub fn sealed(b: &[u8]) -> Option<&[u8]> {
    (b.len() >= 13 && hash_bytes(7, &b[8..]) == rd64(b) && validate(&b[8..]).is_ok()).then(|| &b[8..])
}
pub fn valid_db(db: &str) -> bool {
    !db.is_empty() && db.len() <= 63 && !db.contains(['/', '\\', '.', ' ', '"', '\0'])
}
/// Databases of the server's own.
#[inline]
pub fn internal_db(name: &str) -> bool {
    matches!(name, "admin" | "config" | "local")
}
/// Collections that anyone may write to although their names begin with "system.". That of users means something in admin only.
pub fn plain_system(db: &str, name: &str) -> bool {
    name == "system.js" || name == "system.users" && db != "admin"
}
pub fn valid_ns(ns: &str) -> bool {
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    let system = name.starts_with("system.") && name != "system.profile" && !plain_system(db, name) && !(name.starts_with("system.resharding.") && crate::base::cluster_part::part() == crate::base::cluster_part::Part::Shard);
    valid_db(db) && !db.contains('$') && !name.is_empty() && !name.starts_with('.') && !name.contains(['$', '\0']) && !system && ns.len() <= 255
}
/// Refuses names no collection may have.
fn check_ns(ns: &str) -> Result<(), String> {
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    match () {
        _ if valid_ns(ns) => Ok(()),
        _ if !valid_db(db) || name.is_empty() => Err(format!("Invalid namespace specified '{ns}'")),
        _ if ns.len() > 255 => Err(format!("Fully qualified namespace is too long. Namespace: {ns} Max: 255")),
        _ if name.starts_with("system.") => Err(format!("Invalid system namespace: {ns}")),
        _ => Err(format!("Invalid collection name: {name}")),
    }
}
pub fn put_roles(o: &mut Vec<u8>, key: &str, roles: &[(String, String)]) {
    let a = o.begin_el(ARRAY, key.as_bytes());
    for (i, (r, d)) in roles.iter().enumerate() {
        let x = o.begin_el(DOC, &idx(i));
        o.str("role", r);
        o.str("db", d);
        o.end(x);
    }
    o.end(a);
}
/// Adds a list of documents.
pub fn put_list(o: &mut Vec<u8>, key: &str, entries: impl Iterator<Item = Vec<u8>>) {
    let a = o.begin_el(ARRAY, key.as_bytes());
    entries.enumerate().for_each(|(i, e)| o.raw(DOC, &idx(i), &e));
    o.end(a);
}
fn read_roles(d: &[u8]) -> Vec<(String, String)> {
    get(d, b"roles").iter().flat_map(|r| r.items()).filter_map(|r| Some((opt_str(r.v, "role")?.into(), opt_str(r.v, "db")?.into()))).collect()
}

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
            if !repl && c.name().starts_with(crate::storage::store::TEMP) {
                return None; // it has to go
            }
            let left = self.colls.remove(&c.id)?;
            let mut d = left.load(&c, &defs, &self.log, dir, &self.from)?;
            if !d.patched.values().all(|p| self.log.is_patch(*p)) {
                return None; // reading everything tells what is wrong
            }
            d.patch_again(&self.log, None).ok()??; // (its size is known already)
            let mut to = c.write();
            (to.ids, to.patched, to.grown, to.idx, to.bytes, to.by_id, to.kept) = (d.ids, d.patched, d.grown, d.idx, d.bytes, d.by_id, d.kept);
            c.note(&to);
            drop(to);
            cat.colls.insert(c.ns.clone(), Arc::new(c));
        }
        Some((self.log, cat, self.sessions, past_of(&self.past)))
    }
}
impl Db {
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
            crate::network::net::trim(); // what was read to get here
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
                let mut note = |old, new| {
                    if let Some(s) = r.stamp().filter(|_| history.from != u64::MAX) {
                        history.add(Was { coll: r.coll, rid: r.rid, until: s.ts, old, new }, r.part);
                    }
                };
                if r.kind == PATCH {
                    // (its document may be cleaned away already, when a newer version follows, or may have had the change when it was copied)
                    if let Some(at) = ids.off(r.rid).filter(|_| !r.patch().is_empty()) {
                        log.info(off).live.fetch_add(r.size as u32, Relaxed);
                        let old = patches.entry(r.coll).or_default().insert(r.rid, off);
                        if let Some(old) = old {
                            log.dead(old);
                        }
                        ids.recover(r.rid, Some(at)); // it has changed
                        note((at, old.unwrap_or(0)), (at, off));
                    }
                    return;
                }
                let mut patch = 0;
                if !patches.is_empty()
                    && matches!(r.kind, PUT | DEL)
                    && let Some(old) = patches.get_mut(&r.coll).and_then(|p| p.remove(&r.rid))
                {
                    log.dead(old);
                    patch = old;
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
                note((old.unwrap_or(0), patch), (at.unwrap_or(0), 0));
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
            let there = |coll, rid| seen.get(&coll).and_then(|(ids, ..)| ids.off(rid));
            for (kind, coll, rid, data) in lost.finish(&stored, &log, &there)? {
                if kind == PATCH {
                    let off = log.keep_patch(coll, rid, &data).map_err(|e| io::Error::other(e.msg))?;
                    log.info(off).live.fetch_sub(log.rec(off).size as u32, Relaxed);
                    replay(&mut seen, &log, off, &log.rec(off));
                    continue;
                }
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
                (d.ids, d.bytes, _) = seen.remove(&id).unwrap_or_default();
                d.patched = patches.remove(&id).unwrap_or_default();
                let Some(grown) = d.patch_again(&log, Some(id))? else {
                    return Err(io::Error::other(format!("a change to a document of {ns} does not fit the document. {RESTORE}")));
                };
                d.bytes = d.bytes.wrapping_add_signed(grown);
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
            profiles: RwLock::default(),
            profiling: AtomicBool::new(false),
            started: std::time::Instant::now(),
            cleaned: AtomicU64::new(0),
            filed: AtomicU64::new(stored.ts),
            behind: AtomicBool::new(false),
            brought: AtomicBool::new(false),
            hurt: Mutex::default(),
            copying: Mutex::default(),
            away: Mutex::default(),
            emptied: Mutex::default(),
            lock,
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
    /// The catalog, for commands.
    pub fn catalog(&self) -> Res<Reading<'_, Catalog>> {
        or_move(u32::MAX, |t| self.cat.read(t))
    }
    pub fn change_catalog(&self) -> Editing<'_> {
        loop {
            let cat = self.cat.write(None).unwrap();
            if gate::pass(false) {
                return Editing { db: self, cat };
            }
            drop(cat);
            let _ = gate::wait(false);
        }
    }
    /// Waits until nothing changes the data or the files any more, once the gate is shut.
    pub fn still(&self, look: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        let step = Some(Duration::from_millis(100));
        while self.cat.write(step).is_none() {
            look()?;
        }
        let all: Vec<Arc<Coll>> = self.cat.read(None).unwrap().colls.values().cloned().collect();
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
        for c in self.catalog().iter().flat_map(|c| c.colls.values()) {
            *c.write() = Data::default();
        }
    }
    /// Bytes used and in all on the disk the data is on.
    pub fn disk_space(&self) -> (u64, u64) {
        crate::base::sys::disk(self.dir.as_ref()).map_or((0, 0), |(all, free, _)| (all - free, all))
    }
    pub fn create(&self, ns: &str, options: Options) -> Res<Arc<Coll>> {
        check_ns(ns).or_else(|e| err(INVALID_NAMESPACE, e))?;
        if work::movable() {
            return err(OFFLOAD, ""); // this waits for the disk
        }
        let mut cat = self.change_catalog();
        if let Some(c) = cat.colls.get(ns) {
            return Ok(c.clone());
        }
        cat.other_case(ns)?;
        let view = options.view.is_some();
        let c = self.alloc(&mut cat, ns, options);
        cat.colls.insert(ns.into(), c.clone());
        oplog::created(&c);
        // the first view of a database brings the collection that lists them
        let list = format!("{}.system.views", c.db_name());
        let listed = !view || cat.colls.contains_key(&list);
        if !listed {
            let v = self.alloc(&mut cat, &list, Options::default());
            cat.colls.insert(list.clone(), v);
        }
        // On disk before any document that names it.
        if let Err(e) = self.save(&cat) {
            cat.colls.remove(ns);
            if !listed {
                cat.colls.remove(&list);
            }
            return Err(e);
        }
        c.born.store(self.log.last().ts, Release);
        Ok(c)
    }
    /// A new collection that is not in the catalog yet.
    fn alloc(&self, cat: &mut Catalog, ns: &str, options: Options) -> Arc<Coll> {
        let uuid = NEXT_UUID.take().unwrap_or_else(new_uuid);
        let own = ns.starts_with("local.") || ns.ends_with(".system.profile");
        let next = if own && self.log.replicated() { &mut cat.next_local } else { &mut cat.next };
        let c = Arc::new(Coll::new(*next, ns, uuid, Arc::new(options), Data::default()));
        *next += 1;
        c
    }
    /// A collection only one transaction knows.
    pub fn alloc_private(&self, ns: &str, options: Options) -> Res<Arc<Coll>> {
        if !valid_ns(ns) {
            return err(INVALID_NAMESPACE, format!("Invalid namespace specified '{ns}'"));
        }
        Ok(self.alloc(&mut self.change_catalog(), ns, options))
    }
    /// Locks a collection for a change to the catalog, once no open transaction uses it.
    pub fn take<'c>(&self, c: &'c Coll) -> Res<Changing<'c>> {
        self.take_if(c, |c| !c.has_late())
    }
    /// The same for changes of documents only, which an index can be built beside.
    pub fn take_docs<'c>(&self, c: &'c Coll) -> Res<Changing<'c>> {
        self.take_if(c, |_| true)
    }
    fn take_if<'c>(&self, c: &'c Coll, fit: impl Fn(&Coll) -> bool) -> Res<Changing<'c>> {
        let mut waits = None;
        loop {
            let d = c.write();
            if c.users.load(Acquire) == 0 && fit(c) {
                return Ok(d);
            }
            drop(d);
            waits.get_or_insert_with(|| Waits::new(&c.wanted));
            self.wait()?;
        }
    }
    /// The collection that had this name at an optime. One dropped since then is still there, marked as dropped.
    pub fn coll_at(&self, ns: &str, ts: u64) -> Res<Option<Arc<Coll>>> {
        if let Some(c) = self.any(ns)?.filter(|c| c.born.load(Acquire) <= ts) {
            return Ok(Some(c));
        }
        if let Some(c) = self.dropped.lock().unwrap().iter().find(|c| c.ns == ns && c.born.load(Acquire) <= ts && c.gone.load(Acquire) > ts) {
            return Ok(Some(c.clone()));
        }
        if self.moved.lock().unwrap().iter().any(|m| m.0 == ns && m.1 > ts) {
            return err(SNAPSHOT_UNAVAILABLE, format!("Unable to read from a snapshot due to pending collection catalog changes to collection '{ns}'; please retry the operation."));
        }
        Ok(None)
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
    /// Gives a collection or view other options.
    pub fn alter(&self, c: &Coll, change: impl FnOnce(&mut Options) -> Res<()>) -> Res<()> {
        let cat = self.change_catalog();
        if c.drop.load(Acquire) {
            return err(crate::base::err::MOVED, "");
        }
        let old = c.options();
        let mut new = (*old).clone();
        change(&mut new)?;
        // (members of a set write down every collMod, for change streams)
        if !self.log.replicated() && new.to_doc() == old.to_doc() && self.has_filed(c) {
            return Ok(());
        }
        c.choosy.store(new.choosy(), Release);
        *c.options.write().unwrap() = Arc::new(new);
        self.save(&cat).inspect_err(|_| {
            c.choosy.store(old.choosy(), Release);
            *c.options.write().unwrap() = old;
        })
    }
    pub fn drop_coll(&self, ns: &str) -> Res<Option<usize>> {
        loop {
            let Some(c) = self.catalog()?.colls.get(ns).cloned() else { return Ok(None) };
            let d = self.take(&c)?;
            let mut cat = self.change_catalog();
            if c.drop.load(Acquire) {
                continue; // renamed or dropped meanwhile
            }
            cat.colls.remove(ns);
            let mut views = vec![];
            if c.name() == "system.views" {
                let all: Vec<String> = cat.colls.values().filter(|v| v.is_view() && v.db_name() == c.db_name()).map(|v| v.ns.clone()).collect();
                views.extend(all.iter().filter_map(|n| cat.colls.remove(n)));
            }
            oplog::dropped(&c, d.ids.count);
            if let Err(e) = self.save(&cat) {
                cat.colls.insert(ns.into(), c.clone());
                cat.colls.extend(views.into_iter().map(|v| (v.ns.clone(), v)));
                return Err(e);
            }
            let n = c.defs.lock().unwrap().len() + !(c.is_view() || c.series || c.options().clustered.is_some()) as usize;
            self.discard(c.clone());
            if self.log.replicated() && !cat.colls.values().any(|x| x.db_name() == c.db_name()) {
                self.emptied.lock().unwrap().insert(c.db_name().into());
            }
            return Ok(Some(n));
        }
    }
    pub fn drop_db(&self, db: &str) -> Res<bool> {
        let pre = format!("{db}.");
        let list = |cat: &Catalog| cat.colls.keys().filter(|k| k.starts_with(&pre)).cloned().collect::<Vec<_>>();
        if self.log.replicated() {
            // one entry in the oplog for each, as others follow them one by one
            let names = list(&*self.catalog()?);
            for n in &names {
                self.drop_coll(n)?;
            }
            // MongoDB knows a database until it is dropped, also when it has no collections any more
            let known = self.emptied.lock().unwrap().remove(db);
            if known || !names.is_empty() {
                oplog::dropped_db(db);
                self.save(&self.change_catalog())?;
            }
            return Ok(known || !names.is_empty());
        }
        let mut cat = self.change_catalog();
        let names = list(&cat);
        let gone: Vec<Arc<Coll>> = names.iter().filter_map(|n| cat.colls.remove(n)).collect();
        if gone.is_empty() {
            return Ok(false);
        }
        if let Err(e) = self.save(&cat) {
            cat.colls.extend(gone.into_iter().map(|c| (c.ns.clone(), c)));
            return Err(e);
        }
        gone.into_iter().for_each(|c| self.discard(c));
        Ok(true)
    }
    pub fn rename(&self, from: &str, to: &str, replace: bool) -> Res<()> {
        for (what, n) in [("source", from), ("target", to)] {
            if n.split_once('.').is_none_or(|(_, c)| c.is_empty() || c.starts_with('.')) {
                return err(INVALID_NAMESPACE, format!("Invalid {what} namespace: {n}"));
            }
            check_ns(n).or_else(|e| err(ILLEGAL_OPERATION, format!("error with {what} namespace: {e}")))?;
        }
        if from == to {
            return err(ILLEGAL_OPERATION, "Can't rename a collection to itself");
        }
        loop {
            let Some(c) = self.catalog()?.colls.get(from).cloned() else { return err(NS_NOT_FOUND, format!("Source collection {from} does not exist")) };
            if c.is_view() {
                return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("cannot rename view: {from}"));
            }
            if self.catalog()?.colls.get(to).is_some_and(|c| c.is_view()) {
                return err(NAMESPACE_EXISTS, format!("a view already exists with that name: {to}"));
            }
            self.catalog()?.other_case(to)?;
            let mut d = self.take(&c)?;
            let old = self.catalog()?.colls.get(to).cloned();
            // Held until the target counts as dropped, or a write to it could get into the log behind the rename. The wait has an
            // end, as who has the target locked may want the source.
            let lock = match &old {
                Some(o) => match o.data.write(Some(Duration::from_millis(100))) {
                    None => {
                        drop(d);
                        work::look()?;
                        continue;
                    }
                    lock => lock,
                },
                None => None,
            };
            if old.as_ref().is_some_and(|o| o.users.load(Acquire) > 0) {
                drop(lock);
                drop(d);
                self.wait()?;
            } else if !c.drop.load(Acquire) {
                match self.move_to(&c, &mut d, to, c.options(), replace, old.as_deref().zip(lock.as_deref().map(|d| d.ids.count as i64))) {
                    Err(e) if e.code == crate::base::err::MOVED => {} // the target is another one by now
                    r => return r,
                }
            }
        }
    }
    /// Gives a collection new limits. Without `indexes` it loses all but the one on _id.
    pub fn limit(&self, c: &Coll, capped: (i64, i64), indexes: bool) -> Res<()> {
        let mut d = self.take(c)?;
        let idx = if indexes { vec![] } else { std::mem::take(&mut d.idx) };
        let mut options = (*c.options()).clone();
        options.capped = Some(capped);
        let r = self.move_to(c, &mut d, &c.ns, Arc::new(options), true, Some((c, 0)));
        if r.is_err() && !indexes {
            d.idx = idx;
        }
        r
    }
    /// Gives a collection's data to a new one with another name or other limits. `there`: what has the name `to` now, locked by the
    /// caller, and how many documents it has. If that is another one by then, MOVED.
    fn move_to(&self, c: &Coll, d: &mut Data, to: &str, options: Arc<Options>, replace: bool, there: Option<(&Coll, i64)>) -> Res<()> {
        let mut cat = self.change_catalog();
        if c.drop.load(Acquire) || cat.colls.get(to).map(Arc::as_ptr) != there.map(|t| std::ptr::from_ref(t.0)) {
            return err(crate::base::err::MOVED, "");
        }
        if cat.colls.contains_key(to) && !replace {
            return err(NAMESPACE_EXISTS, "target namespace exists");
        }
        d.drop_half_by_id();
        // Their builders find them gone from the old Coll and give up; the new one would hold them half built for good.
        d.idx.retain(Index::done);
        let here = cat.colls.remove(&c.ns);
        let old = cat.colls.remove(to);
        let new = Arc::new(Coll::new(c.id, to, c.uuid, options, std::mem::take(d)));
        cat.colls.insert(to.into(), new.clone());
        if c.ns != to {
            oplog::renamed(c, to, there);
        }
        if let Err(e) = self.save(&cat) {
            cat.colls.remove(to);
            cat.colls.extend(old.map(|o| (to.to_string(), o)));
            cat.colls.extend(here.map(|h| (c.ns.clone(), h)));
            std::mem::swap(d, &mut new.write());
            return Err(e);
        }
        // under a new name it is there from now on: who reads at an earlier time must not find it
        new.born.store(if c.ns == to { c.born.load(Acquire) } else { self.log.last().ts }, Release);
        new.altered.store(c.altered.load(Acquire), Release);
        c.drop.store(true, Release);
        if self.log.replicated() {
            self.moved.lock().unwrap().push((c.ns.clone(), self.log.last().ts));
        }
        if let Some(o) = old {
            self.discard(o);
        }
        Ok(())
    }
    pub fn discard(&self, c: Arc<Coll>) {
        if self.log.replicated() {
            c.gone.store(self.log.last().ts, Release);
        }
        c.drop.store(true, Release);
        self.dropped.lock().unwrap().push(c);
    }

}
/// Where `kalkidb restore` puts a new directory together, inside itself.
pub const RESTORING: &str = "restoring";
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
fn lock_dir(dir: &str) -> io::Result<std::fs::File> {
    let f = std::fs::File::options().write(true).create(true).truncate(false).open(Path::new(dir).join("lock"))?;
    f.try_lock().map_err(|_| io::Error::other("another server or application is using this directory"))?;
    Ok(f)
}

/// The error for a key that is taken, in index i or that of the _id.
pub fn duplicate(ns: &str, i: Option<&Def>, doc: &[u8], key: &[u8]) -> Err {
    i.map_or_else(|| dup(ns, &id_def(), doc, b""), |i| dup(ns, i, doc, key))
}
/// `key` is the one that clashes. A key another index would have made is no use, so the fields as they are do as well.
fn dup(ns: &str, i: &Def, doc: &[u8], key: &[u8]) -> Err {
    let kv = i.values_of(doc, key).unwrap_or_else(|| {
        let mut kv = Vec::new();
        let a = kv.begin();
        for (p, _) in &i.key {
            let v = get_path(doc, p.s.as_bytes()).unwrap_or(El { t: NULL, key: b"", v: b"" });
            kv.raw(v.t, p.s.as_bytes(), v.v);
        }
        kv.end(a);
        kv
    });
    let json = |v: &[u8]| crate::types::show::json(&El { t: DOC, key: b"", v });
    let mut extra = Vec::new();
    extra.doc("keyPattern", &i.key_doc);
    let Some(rule) = i.rule else {
        extra.doc("keyValue", &kv);
        return Err { code: DUP, msg: format!("E11000 duplicate key error collection: {ns} index: {} dup key: {}", i.name, json(&kv)), extra };
    };
    // the strings are shown by their sort keys
    let (mut said, mut hexed, mut which) = (vec![], vec![], vec![]);
    let (a, b, c) = (said.begin(), hexed.begin(), which.begin());
    for (n, e) in iter(&kv).enumerate() {
        let hex = e.as_str().map(|s| {
            let mut k = vec![];
            rule.key(s, &mut k);
            crate::base::hash::hex(&k)
        });
        which.bool(&n.to_string(), hex.is_some());
        match hex {
            Some(h) => {
                said.str(crate::types::bson::key_str(e.key).unwrap_or(""), &format!("CollationKey(0x{h})"));
                hexed.str(crate::types::bson::key_str(e.key).unwrap_or(""), &h);
            }
            None => {
                said.el(&e);
                hexed.el(&e);
            }
        }
    }
    said.end(a);
    hexed.end(b);
    which.end(c);
    extra.doc("keyValue", &hexed);
    extra.raw(ARRAY, b"hexEncoded", &which);
    extra.doc("collation", &rule.to_doc());
    let msg = format!("E11000 duplicate key error collection: {ns} index: {} collation: {} dup key: {}", i.name, json(&rule.to_doc()), json(&said));
    Err { code: DUP, msg, extra }
}
pub fn id_def_of(c: &Coll) -> Def {
    Def { unique: !c.series, rule: c.rule, ..id_def() }
}
fn id_def() -> Def {
    Def { name: "_id_".into(), key: vec![(crate::language::query::Path::new("_id"), false)], key_doc: id_key(), unique: true, ..Default::default() }
}
pub fn id_key() -> Vec<u8> {
    let mut o = Vec::new();
    let d = o.begin();
    o.i32("_id", 1);
    o.end(d);
    o
}

/// Is it that key, whatever kind of number it has?
pub fn is_id_key(key: &[u8]) -> bool {
    El { t: DOC, key: b"", v: key }.same(&El { t: DOC, key: b"", v: &id_key() })
}

/// A new document on its way into the log, with what its record says besides.
pub struct Made<'a> {
    pub doc: Cow<'a, [u8]>,
    pub flags: u32,
    pub extras: Vec<u8>,
}
impl Data {
    /// How many documents have been written, removed or moved.
    pub fn changes(&self) -> u64 {
        self.ver.wrapping_add(self.moved)
    }
    /// The indexes that hold (or should hold) this record.
    fn trees(&mut self, rid: u32) -> impl Iterator<Item = &mut Index> {
        self.idx.iter_mut().chain(self.by_id.iter_mut().map(|b| &mut **b)).filter(move |i| rid < i.upto)
    }
    /// All that may still lie in files.
    fn tables(&self) -> impl Iterator<Item = &dyn crate::storage::lazy::Fetch> {
        self.ids.tables().into_iter().chain(self.idx.iter().chain(self.by_id.as_deref()).map(|i| i.tree.table()))
    }
    /// The index of this name, _id_ too, whether it is finished or not.
    pub fn index(&self, name: &str) -> Option<&Index> {
        self.idx.iter().chain(self.by_id.as_deref()).find(|i| i.def.name == name)
    }
    /// Indexes queries may use.
    pub fn ready(&self) -> impl Iterator<Item = &Index> {
        self.idx.iter().filter(|i| i.done())
    }
    /// Does a hint name an index that surely has every document? False also where that takes more than a look: for what is not an
    /// index, for several with the same keys, and for the kinds that may leave documents out. Notes that the index was used.
    pub fn hint_holds_all(&self, h: &El) -> bool {
        if self.loose || self.clustered.is_some() {
            return false;
        }
        let name = h.as_str();
        if name == Some("_id_") || h.t == DOC && h.same(&El { t: DOC, key: b"", v: &id_key() }) {
            return true;
        }
        let mut all = self.ready().filter(|i| !i.def.hidden && (name == Some(&i.def.name) || h.t == DOC && h.same(&El { t: DOC, key: b"", v: &i.def.key_doc })));
        let (Some(i), None) = (all.next(), all.next()) else { return false };
        let full = matches!(i.def.kind, Kind::Plain) && !i.def.sparse && i.def.partial.is_none();
        if full {
            i.uses.fetch_add(1, Relaxed);
        }
        full
    }
    /// After a start: brings the documents up to their latest small changes. Returns how much longer that makes them. None: one belongs
    /// to another document, or there is too little memory. `whole`: then they are written whole instead, for the collection with this number.
    fn patch_again(&mut self, log: &Log, whole: Option<u32>) -> io::Result<Option<i64>> {
        let mut more = 0;
        for (rid, p) in self.patched.iter().map(|x| (*x.0, *x.1)).collect::<Vec<_>>() {
            let Some(off) = self.ids.off(rid) else { return Ok(None) };
            let Some(new) = log.patch_again(off, p)? else { return Ok(None) };
            let Some(doc) = new else { continue };
            more += doc.len() as i64 - log.rec(off).data.len() as i64;
            // there may be less memory than on the machine that wrote it
            if !log.has_room(doc.len()) {
                let Some(id) = whole else { return Ok(None) };
                if let Ok(to) = log.keep(PUT, id, rid, &doc) {
                    self.ids.moved(rid, to);
                    self.patched.remove(&rid);
                    log.dead(off);
                    log.dead(p);
                    continue;
                }
            }
            log.holds_more(doc.capacity() as i64);
            self.grown.insert(rid, doc);
        }
        Ok(Some(more))
    }
    /// Where the newest version of a record was written. Another version is at another place.
    pub fn version(&self, rid: u32) -> Option<u64> {
        if self.patched.is_empty() { self.ids.off(rid) } else { self.patched.get(&rid).copied().or_else(|| self.ids.off(rid)) }
    }
    pub fn doc<'a>(&self, log: &'a Log, rid: u32) -> Option<&'a [u8]> {
        self.ids.off(rid).map(|o| self.at(log, rid, o))
    }
    /// The same for whoever knows already where it was written.
    #[inline]
    pub fn at<'a>(&self, log: &'a Log, rid: u32, off: u64) -> &'a [u8] {
        if self.grown.is_empty() {
            return log.rec(off).data;
        }
        match self.grown.get(&rid) {
            // SAFETY: as in Log::rec(), whoever reads a document holds the lock of its collection, and is done with it when it changes it.
            Some(d) => unsafe { std::slice::from_raw_parts(d.as_ptr(), d.len()) },
            None => log.rec(off).data,
        }
    }
    /// The usual size of a document here.
    pub fn usual(&self) -> usize {
        self.bytes as usize / self.ids.count.max(1) + 64
    }
    /// Is the first of these records not in memory? Then `want` gets all of them that are not.
    pub fn lacks(&self, log: &Log, rids: impl Iterator<Item = u32>, want: &mut crate::storage::log::Want) -> bool {
        if !log.is_cold() {
            return false;
        }
        let mut all = rids.filter_map(|r| self.ids.off(r));
        let size = || self.usual();
        if !all.next().is_some_and(|off| log.lacks(off, size(), want)) {
            return false;
        }
        all.for_each(|off| _ = log.lacks(off, size(), want));
        true
    }
    /// The same for what find_id() will look at.
    pub fn lacks_id(&self, log: &Log, id: &El, want: &mut crate::storage::log::Want) -> bool {
        if !log.is_cold() {
            return false;
        }
        let mut lacks = false;
        self.by_rule(|| self.ids.among(id, id.hash(), |off| lacks |= log.lacks(off, self.usual(), want)));
        lacks
    }
    /// Compares _ids the way this collection does.
    pub fn by_rule<T>(&self, f: impl FnOnce() -> T) -> T {
        if collation::same(self.rule, collation::current()) { f() } else { collation::under(self.rule, f) }
    }
    fn id_def(&self) -> Def {
        Def { unique: !self.loose, rule: self.rule, ..id_def() }
    }
    /// The document with this _id.
    pub fn find_id(&self, log: &Log, id: &El) -> Option<u32> {
        self.by_rule(|| self.ids.find(log, id, id.hash()))
    }
    /// Drops the indexes that cannot take this document. Another member wrote it after it had dropped them, and only the record
    /// that says so is still to come.
    pub fn yield_to(&mut self, rid: u32, doc: &[u8]) {
        self.idx.retain(|i| i.keys(doc).is_ok_and(|k| Self::check_unique(i, &k, rid, "", EMPTY).is_ok()));
    }
    /// Refuses keys another document already has in a unique index.
    fn check_unique(i: &Index, k: &Keys, me: u32, ns: &str, doc: &[u8]) -> Res<()> {
        // (while its tree is made nobody can tell: that is looked at in the end)
        if !i.def.unique && !i.def.prepare || i.late.is_some() {
            return Ok(());
        }
        let mut b = Vec::new();
        for key in &k.v {
            let mut p = i.tree.seek(key);
            while i.tree.read(p, &mut b) && b.starts_with(key) {
                if b[b.len() - 4..] != me.to_be_bytes() {
                    return Err(dup(ns, &i.def, doc, key));
                }
                p = i.tree.next(p);
            }
        }
        Ok(())
    }
    /// Can any collection store this document?
    pub fn acceptable(doc: &[u8]) -> Res<()> {
        if doc.len() > MAX_DOC + 16384 {
            return err(BSON_OBJECT_TOO_LARGE, format!("BSONObj size: {} is invalid. Size must be between 0 and 16793600(16MB)", doc.len()));
        }
        if too_deep(doc) {
            return err(OVERFLOW, format!("cannot insert document :: caused by :: object exceeds {MAX_DEPTH} levels of nesting"));
        }
        Ok(())
    }
    /// The last look at a document before it is stored.
    pub fn storable(doc: &[u8]) -> Res<()> {
        Self::acceptable(doc)?;
        work::check() // a filter that gave up may have led here
    }
    /// Refuses an _id too long for the records of a clustered collection.
    pub fn fits(&self, id: &El) -> Res<()> {
        // a record's id is the type, the value and what ends it
        let size = match id.t {
            STR => id.v.len() - 3,
            BIN => id.v.len() + 2,
            _ => id.v.len(),
        };
        if self.clustered.is_some() && size > 8 << 20 {
            return err(5894900, format!("Size of RecordId ({size}) is above limit of 8388608 bytes"));
        }
        Ok(())
    }
    /// The error for an _id that is taken.
    pub fn taken(&self, ns: &str, doc: &[u8]) -> Err {
        let mut e = dup(ns, &self.id_def(), doc, b"");
        if self.clustered.is_some() {
            e.msg = e.msg.replacen(" index: _id_", "", 1) + " found value: {}";
            e.extra.doc("foundValue", EMPTY);
        }
        e
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sealed_documents() {
        let dir = std::env::temp_dir().join(format!("kalki-sealed-{}-{}", std::process::id(), u64::from_le_bytes(random_bytes())));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("doc");
        let d = doc(|o| o.i64("ts", 7));
        write_doc(&file, &d).unwrap();
        let b = std::fs::read(&file).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(sealed(&b), Some(&d[..]));
        // as store() and import() make their file
        let mut by_hand = vec![0; 8];
        by_hand.extend_from_slice(&d);
        let sum = hash_bytes(7, &by_hand[8..]);
        by_hand[..8].copy_from_slice(&sum.to_le_bytes());
        assert_eq!(b, by_hand);
        for i in 0..b.len() * 8 {
            let mut x = b.clone();
            x[i / 8] ^= 1 << (i % 8);
            assert_eq!(sealed(&x), None, "bit {i}");
        }
        assert_eq!([sealed(&b[..12]), sealed(&[])], [None, None]);
    }
    #[test]
    fn internal_databases() {
        assert!(["admin", "config", "local"].into_iter().all(internal_db));
        assert!(!["Admin", "", "administrator"].into_iter().any(internal_db));
    }
    #[test]
    fn lists() {
        let mut o = vec![];
        put_list(&mut o, "l", [doc(|_| {}), doc(|_| {})].into_iter());
        let inner = doc(|a| {
            a.doc("0", EMPTY);
            a.doc("1", EMPTY);
        });
        assert_eq!(o, [&[ARRAY, b'l', 0][..], &inner].concat());
    }
    #[test]
    fn index_by_name() {
        let mut d = Data::default();
        assert!(d.index("_id_").is_none());
        let def = Def { name: "a_1".into(), ..d.id_def() };
        d.idx.push(Index { upto: 0, ..Index::new(def) });
        d.by_id = Some(Box::new(Index::new(d.id_def())));
        assert!(d.index("a_1").is_some_and(|i| !i.done()));
        assert_eq!(d.index("_id_").unwrap().def.name, "_id_");
        assert!(d.index("b_1").is_none());
    }
}

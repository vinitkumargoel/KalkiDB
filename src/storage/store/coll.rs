//! A collection: what it is, and the locks around its data.
use super::data::Parts;
use super::names::internal_db;
use super::uses::ME;
use super::{Changing, Data, USES, Uses, Way};
use crate::base::err::*;
use crate::base::lock::{Lock, Mutex, Reading};
use crate::base::waits::Why;
use crate::base::work;
use crate::storage::gate;
use crate::storage::index::{Def, Keys};
use crate::storage::log::{LOCAL, Log};
use crate::storage::options::Options;
use crate::types::bson::*;
use crate::types::collation::Rule;
use std::sync::atomic::Ordering::*;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

/// How long a network thread waits for a lock before the command moves to the pool.
const PATIENCE: Duration = Duration::from_millis(2);
/// How long a job of many steps waits for others to have their turn before it goes on.
const TURN: Duration = Duration::from_millis(100);
/// How long one such step may keep a collection locked, about.
const STEP: Duration = Duration::from_millis(2);
pub struct Coll {
    pub id: u32,
    pub ns: String,
    pub uuid: [u8; 16],
    /// Most bytes and documents a capped collection keeps.
    pub capped: Option<(i64, i64)>,
    pub(super) options: RwLock<Arc<Options>>,
    /// How strings compare unless a command says otherwise.
    pub rule: Rule,
    /// Is it a time series?
    pub series: bool,
    pub(super) view: bool,
    /// Is there more to a write here than storing the document: a validator, or measurements to arrange?
    pub(in crate::storage) choosy: AtomicBool,
    pub(super) data: Lock<Data>,
    /// The finished indexes as the catalog stores them.
    pub(super) defs: Mutex<Vec<Vec<u8>>>,
    /// Those among them that this member still builds, while it goes on with the log.
    pub(super) late: Mutex<Vec<Vec<u8>>>,
    /// The hash of the entry that the catalog's file on disk has. 0: not known.
    pub(super) filed: AtomicU64,
    pub(in crate::storage) drop: AtomicBool,
    /// What each thread did here, by the thread's number.
    pub(super) uses: Mutex<Vec<(u64, Arc<Uses>)>>,
    /// Open transactions that have used it. It cannot be dropped, renamed or given indexes meanwhile.
    pub(in crate::storage) users: AtomicU32,
    /// Optime at which it was made; a snapshot from before does not know it.
    pub(in crate::storage) born: AtomicU64,
    /// Optime of the last change to its indexes or options: older transactions must not write to it.
    pub(in crate::storage) altered: AtomicU64,
    /// Optime at which it was dropped; snapshots from before still read it.
    pub(in crate::storage) gone: AtomicU64,
    /// What has its documents now, where only its limits were changed: whoever reads here goes on there.
    pub(super) heir: OnceLock<Arc<Coll>>,
    /// How many wait to drop or rename it.
    pub(in crate::storage) wanted: AtomicUsize,
    /// Transactions with changes to it that have promised to commit. It gets no index until then: they could not keep to that.
    pub(in crate::storage) promised: AtomicU32,
    /// The buckets a time series was given since the server started.
    pub buckets: Mutex<Option<crate::storage::bucket::Given>>,
    /// Held while one of them is changed, which takes several steps.
    pub changing: Mutex<()>,
}
/// Takes a lock for a command. A network thread may not wait long: there the command starts over in the pool. A pool thread
/// waits until the command is given up.
pub(super) fn or_move<T>(at: u32, got: impl Fn(Option<Duration>) -> Option<T>) -> Res<T> {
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
        let data = Data(Parts { rule: options.rule, loose: options.series.is_some(), clustered: options.clustered.clone(), ..data.0 });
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
            heir: OnceLock::new(),
            wanted: AtomicUsize::new(0),
            promised: AtomicU32::new(0),
            buckets: Mutex::default(),
            changing: Mutex::default(),
            uses: Mutex::default(),
        };
        c.note(&c.write_new());
        c
    }
    /// This thread's counters. Each thread has its own, so that a busy collection is not slowed down by counting.
    pub(super) fn my_uses(&self) -> Arc<Uses> {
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
    /// For what only tells of it, and would sooner tell less than wait for long. None: somebody is changing it all the time.
    pub fn peek(&self) -> Option<Reading<'_, Data>> {
        const MOST: Duration = Duration::from_secs(1);
        self.data.read(Some(MOST))
    }
    /// Waits as long as it takes. Only for the pool and background threads.
    pub fn read(&self) -> Reading<'_, Data> {
        self.data.read(None).unwrap()
    }
    pub fn write(&self) -> Changing<'_> {
        loop {
            let d = self.data.write(None).unwrap();
            if gate::pass(false) {
                return Changing { lock: d };
            }
            drop(d);
            let _ = gate::wait(false);
        }
    }
    /// The same for a collection that no other thread can know of yet, which may be locked after the catalog.
    pub fn write_new(&self) -> Changing<'_> {
        Changing { lock: self.data.first() }
    }
    /// Refuses a document, or keys, for which there is no memory. A capped collection makes room by itself, and what the server
    /// notes for its own work is little.
    pub(super) fn room(&self) -> Res<()> {
        if !work::crowded() || self.capped.is_some() || internal_db(self.db_name()) { Ok(()) } else { work::grow() }
    }
    /// The same for the keys of one document, which may be a million of an array.
    pub(super) fn room_for<'a>(&self, keys: impl Iterator<Item = &'a Keys> + Clone) -> Res<()> {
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
                return Ok(Changing { lock: d });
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
        let mut options = crate::language::expr::from_store(|| Options::stored(opt_doc(e, "options"), ns))?;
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
                Err(e) if !self.is_dropped() && !crate::base::stop::stopped() => {
                    eprintln!("replication: index {} of {} could not be built yet: {}", opt_str(&def, "name").unwrap_or(""), self.ns, e.in_log());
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
    /// Is there more to a write here than storing the document: a validator, or measurements to arrange?
    #[inline]
    pub fn is_choosy(&self) -> bool {
        self.choosy.load(Relaxed)
    }
    /// Has it been dropped? What still holds it may read the documents that were there.
    #[inline]
    pub fn heir(&self) -> Option<Arc<Coll>> {
        self.heir.get().cloned()
    }
    pub fn is_dropped(&self) -> bool {
        self.drop.load(Acquire)
    }
    /// Optime at which it was dropped; snapshots from before still read it.
    pub fn gone(&self) -> u64 {
        self.gone.load(Acquire)
    }
    /// Optime at which it was made; a snapshot from before does not know it.
    pub fn born(&self) -> u64 {
        self.born.load(Acquire)
    }
    pub(in crate::storage) fn set_born(&self, ts: u64) {
        self.born.store(ts, Release);
    }
    /// Optime of the last change to its indexes or options: older transactions must not write to it.
    pub fn altered(&self) -> u64 {
        self.altered.load(Acquire)
    }
    pub fn set_altered(&self, ts: u64) {
        self.altered.store(ts, Release);
    }
    /// A transaction uses it from now on, until unpin(). It cannot be dropped, renamed or given indexes meanwhile.
    pub(in crate::storage) fn pin(&self) {
        self.users.fetch_add(1, AcqRel);
    }
    pub(in crate::storage) fn unpin(&self) {
        self.users.fetch_sub(1, AcqRel);
    }
    pub(in crate::storage) fn pins(&self) -> u32 {
        self.users.load(Acquire)
    }
    /// A transaction with changes to it has promised to commit. It gets no index until unpromise(): the transaction could not
    /// keep to that.
    pub fn promise(&self) {
        self.promised.fetch_add(1, AcqRel);
    }
    pub fn unpromise(&self) {
        self.promised.fetch_sub(1, AcqRel);
    }
    pub(in crate::storage) fn has_promised(&self) -> bool {
        self.promised.load(Acquire) > 0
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

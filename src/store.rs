//! The database: collections, their indexes, the catalog file, space reclaiming and recovery.
//!
//! Lock order: one collection's data, then the catalog, then the log's tail. No thread holds two collections at once, except
//! to commit a transaction: that locks them in the order of their ids. A collection can be in use for long, so nobody waits
//! for one with the catalog locked.
use crate::fail;
use crate::lock::Mutex;
use crate::auth::{self, Cred, Mech};
use crate::bson::*;
use crate::btree::Tree;
use crate::collation::{self, Rule};
use crate::err::*;
use crate::gate;
use crate::ids::Ids;
use crate::index::*;
use crate::spec::Kind;
use crate::lock::{Lock, Reading, Writing};
use crate::log::{DEL, LOCAL, Log, NOTE, PUT, Place, RESTORE, rec_size};
use crate::mvcc::{Extra, HISTORY_READ, WAIT, id_key_of, kept_before, only_id, unique_key};
use crate::oplog;
use crate::rebuild;
use crate::options::Options;
use crate::status::{Event, note};
use crate::waits::{self, Why};
use crate::work;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, RwLock};
use std::time::{Duration, Instant};

pub mod repair;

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
/// How much more of the log than the oplog is kept for members that make their first copy.
const FOR_COPIES: u64 = if cfg!(feature = "tiny-segments") { 64 } else { 128 };
/// How long such a member may be silent before it is given up. It reads all its data when it has the copy, and then goes on.
const SILENT: Duration = Duration::from_secs(600);
/// Collections up to this size are indexed in one step.
const SMALL: (usize, u64) = (2000, 16 << 20);
pub const MAX_DOC: usize = 16_777_216;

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
    pub kept: Mutex<crate::saved::Kept>,
    /// What open snapshots and transactions need to know. None on a server that has none.
    pub extra: Option<Box<Extra>>,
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
        let choosy = AtomicBool::new(options.check.is_some() || options.series.is_some() || options.images);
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
        if !work::crowded() || self.capped.is_some() || matches!(self.db_name(), "admin" | "config" | "local") { Ok(()) } else { work::grow() }
    }
    /// The same for the keys of one document, which may be a million of an array.
    fn room_for<'a>(&self, keys: impl Iterator<Item = &'a Keys> + Clone) -> Res<()> {
        if keys.clone().map(|k| k.v.len()).sum::<usize>() < 10_000 || self.capped.is_some() || matches!(self.db_name(), "admin" | "config" | "local") {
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
        o.raw(BIN, b"uuid", &[&[16, 0, 0, 0, 4][..], &self.uuid].concat());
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
        let uuid = get(e, b"uuid").and_then(|u| u.v.get(5..21)).and_then(|u| u.try_into().ok()).unwrap_or([0; 16]);
        let mut options = crate::expr::from_store(|| Options::parse(opt_doc(e, "options"), ns))?;
        if let Some(s) = get(e, b"size") {
            options.capped = Some((s.as_i64().unwrap_or(0), opt_int(e, "max", 0))); // as catalogs had it at first
        }
        let defs = get(e, b"idx").iter().flat_map(|i| i.items()).map(|i| Def::parse(i.v)).collect::<Res<_>>()?;
        Ok((Coll::new(opt_int(e, "id", 0) as u32, ns, uuid, Arc::new(options), Data::default()), defs))
    }
    /// Keeps what the catalog will say about the indexes up to date. Call after changing them, with the data locked.
    pub fn note(&self, d: &Data) {
        *self.defs.lock().unwrap() = d.ready().map(|i| i.def.to_doc()).collect();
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

#[derive(Clone)]
pub struct User {
    pub db: String,
    pub name: String,
    pub id: [u8; 16],
    /// How the password can be checked, for each way to sign in.
    pub sha1: Option<Cred>,
    pub sha256: Option<Cred>,
    pub roles: Vec<(String, String)>, // role, db
    pub custom: Vec<u8>,
    /// Raw authenticationRestrictions; empty when there are none.
    pub limits: Vec<u8>,
    /// They came after the user was made. MongoDB then shows them after the roles.
    pub late: bool,
}
impl User {
    pub fn cred(&self, m: Mech) -> Option<&Cred> {
        match m {
            Mech::Sha1 => self.sha1.as_ref(),
            Mech::Sha256 => self.sha256.as_ref(),
        }
    }
    pub fn mechs(&self) -> Vec<&'static str> {
        if self.db == "$external" { vec!["external"] } else { Mech::ALL.into_iter().filter(|m| self.cred(*m).is_some()).map(Mech::name).collect() }
    }
    pub fn put_name(&self, o: &mut Vec<u8>) {
        o.str("_id", &format!("{}.{}", self.db, self.name));
        o.raw(BIN, b"userId", &uuid(&self.id));
        o.str("user", &self.name);
        o.str("db", &self.db);
    }
    pub fn put_creds(&self, o: &mut Vec<u8>) {
        let c = o.begin_el(DOC, b"credentials");
        if self.db == "$external" {
            o.bool("external", true);
        }
        Mech::ALL.into_iter().filter_map(|m| Some((m, self.cred(m)?))).for_each(|(m, c)| o.doc(m.name(), &c.to_doc()));
        o.end(c);
    }
    /// The document of system.users.
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        self.put_name(&mut o);
        self.put_creds(&mut o);
        self.put_rest(&mut o, true, true);
        o.end(d);
        o
    }
    pub fn put_rest(&self, o: &mut Vec<u8>, custom: bool, limits: bool) {
        let some = limits && !self.limits.is_empty();
        if some && !self.late {
            o.raw(ARRAY, b"authenticationRestrictions", &self.limits);
        }
        if custom && !self.custom.is_empty() {
            o.doc("customData", &self.custom);
        }
        put_roles(o, "roles", &self.roles);
        if some && self.late {
            o.raw(ARRAY, b"authenticationRestrictions", &self.limits);
        }
    }
    pub fn parse(d: &[u8]) -> Option<User> {
        let c = opt_doc(d, "credentials");
        let cred = |m: Mech| get(c, m.name().as_bytes()).map_or(Some(None), |x| Cred::parse(x.v, m).map(Some));
        let (db, name) = (opt_str(d, "db")?.to_string(), opt_str(d, "user").filter(|n| !n.is_empty())?.to_string());
        let id = get(d, b"userId").filter(|u| u.t == BIN).and_then(|u| u.v.get(5..21)?.try_into().ok());
        let limits = get(d, b"authenticationRestrictions").map_or(Some(vec![]), |l| auth::limits("createUser", &l).ok())?;
        let late = iter(d).position(|e| e.key == b"authenticationRestrictions") > iter(d).position(|e| e.key == b"roles");
        let u = User {
            late,
            id: id.unwrap_or_else(random_bytes),
            sha1: cred(Mech::Sha1)?,
            sha256: cred(Mech::Sha256)?,
            roles: read_roles(d),
            custom: get(d, b"customData").map_or(vec![], |c| c.v.to_vec()),
            limits,
            db,
            name,
        };
        (u.db == "$external" || u.sha1.is_some() || u.sha256.is_some()).then_some(u)
    }
}
#[derive(Clone)]
pub struct Role {
    pub db: String,
    pub name: String,
    /// Raw privilege documents, as createRole gave them.
    pub privileges: Vec<Vec<u8>>,
    pub roles: Vec<(String, String)>,
    /// Raw authenticationRestrictions; empty when there are none.
    pub limits: Vec<u8>,
}
impl Role {
    /// The document of system.roles.
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        o.str("_id", &format!("{}.{}", self.db, self.name));
        o.str("role", &self.name);
        o.str("db", &self.db);
        o.raw(ARRAY, b"privileges", &V::array(self.privileges.iter().map(|p| V::new(DOC, p))).b);
        put_roles(&mut o, "roles", &self.roles);
        if !self.limits.is_empty() {
            o.raw(ARRAY, b"authenticationRestrictions", &self.limits);
        }
        o.end(d);
        o
    }
    pub fn parse(d: &[u8]) -> Option<Role> {
        let privileges = get(d, b"privileges").iter().flat_map(|p| p.items()).map(|p| p.v.to_vec()).collect::<Vec<_>>();
        let limits = get(d, b"authenticationRestrictions").map_or(Some(vec![]), |l| auth::limits("createRole", &l).ok())?;
        let r = Role { db: opt_str(d, "db")?.into(), name: opt_str(d, "role").filter(|n| !n.is_empty())?.into(), roles: read_roles(d), privileges, limits };
        r.privileges.iter().all(|p| crate::rights::parse("", p).is_ok()).then_some(r)
    }
}
/// A UUID as the value of a binary field.
pub fn uuid(id: &[u8; 16]) -> Vec<u8> {
    [&[16, 0, 0, 0, 4][..], id].concat()
}
/// A user as catalogs kept them before there were several ways to sign in.
fn old_user(d: &[u8]) -> Option<User> {
    let bin = |k: &[u8]| Some(get(d, k)?.v.get(5..)?.to_vec());
    let (db, name) = (opt_str(d, "db")?.to_string(), opt_str(d, "user")?.to_string());
    let c = Cred { rounds: opt_int(d, "iter", 0) as u32, salt: bin(b"salt")?, stored: bin(b"stored")?, server: bin(b"server")? };
    let id = crate::hash::md5(format!("{db}.{name}").as_bytes()); // the same after every start
    Some(User { id, sha1: None, sha256: Some(c), roles: read_roles(d), custom: opt_doc(d, "custom").to_vec(), limits: vec![], late: false, db, name })
}
/// How the catalog and the replication log keep them.
impl User {
    pub fn entry(&self) -> Vec<u8> {
        self.to_doc()
    }
    pub fn from_entry(e: &[u8]) -> Res<User> {
        let u = if get(e, b"credentials").is_none() { old_user(e) } else { User::parse(e) };
        u.map_or_else(|| err(1, "a user is damaged"), Ok)
    }
}
impl Role {
    pub fn entry(&self) -> Vec<u8> {
        self.to_doc()
    }
    pub fn from_entry(e: &[u8]) -> Res<Role> {
        Role::parse(e).map_or_else(|| err(1, "a role is damaged"), Ok)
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
            return err(13297, format!("db already exists with different case already have: [{d}] trying to create [{db}]"));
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
    pub filter: Option<(Vec<u8>, crate::query::M)>,
}

/// The catalog as its file and the log describe it, before anything is made of it.
#[derive(Default)]
struct Stored {
    next: u32,
    next_local: u32,
    /// Everything up to this optime is in here.
    ts: u64,
    colls: BTreeMap<u32, Vec<u8>>,
    users: Vec<Vec<u8>>,
    roles: Vec<Vec<u8>>,
}
impl Stored {
    fn read(path: &Path) -> io::Result<Stored> {
        let b = std::fs::read(path)?;
        if b.len() < 13 || hash_bytes(7, &b[8..]) != rd64(&b) || validate(&b[8..]).is_err() {
            return Err(io::Error::other(format!("catalog: the catalog file is damaged. {RESTORE}")));
        }
        let mut s = Stored { next: 1, next_local: LOCAL | 1, ..Default::default() };
        s.ts = opt_int(&b[8..], "ts", 0) as u64;
        s.apply(&b[8..]);
        Ok(s)
    }
    /// Takes in a whole catalog, or what one change made of it.
    fn apply(&mut self, d: &[u8]) {
        let list = |k: &[u8]| get(d, k).filter(|e| e.t == ARRAY).map(|e| iter(e.v).map(|x| x.v.to_vec()).collect::<Vec<_>>());
        self.next = self.next.max(opt_int(d, "next", 1) as u32);
        self.next_local = self.next_local.max(opt_int(d, "nextLocal", 0) as u32);
        for c in list(b"colls").into_iter().flatten() {
            self.colls.insert(opt_int(&c, "id", 0) as u32, c);
        }
        for id in get(d, b"drop").iter().flat_map(|a| a.items()) {
            self.colls.remove(&(id.as_i64().unwrap_or(0) as u32));
        }
        self.users = list(b"users").unwrap_or(std::mem::take(&mut self.users));
        self.roles = list(b"roles").unwrap_or(std::mem::take(&mut self.roles));
    }
    /// How a collection compares strings: its _ids are looked up by that.
    fn rule(&self, id: u32) -> Rule {
        let e = self.colls.get(&id)?;
        Options::parse(opt_doc(e, "options"), "").ok()?.rule
    }
}

#[derive(Default)]
struct Saved {
    colls: HashMap<u32, (u64, Arc<Named>)>,
    users: u64,
    roles: u64,
}
/// What the oplog and change streams have to know of a collection that may be gone.
pub struct Named {
    pub ns: String,
    pub uuid: [u8; 16],
    /// A time series, of which change streams do not tell.
    pub series: bool,
}
type Past = HashMap<u32, Vec<(u64, Arc<Named>)>>;
/// Remembers the names that a change of the catalog ended.
fn ended(past: &mut Past, note: &[u8], ts: u64) -> bool {
    let mut any = false;
    for e in get(note, b"was").iter().flat_map(|e| e.items()) {
        let uuid = get(e.v, b"uuid").and_then(|u| u.v.get(5..21)).and_then(|u| u.try_into().ok()).unwrap_or([0; 16]);
        let n = Named { ns: opt_str(e.v, "ns").unwrap_or("").into(), uuid, series: opt_bool(e.v, "series", false) };
        past.entry(opt_int(e.v, "id", 0) as u32).or_default().push((ts, Arc::new(n)));
        any = true;
    }
    any
}
/// A version that the log says was replaced: what was at the record until then, and what came. 0: nothing.
struct Was {
    coll: u32,
    rid: u32,
    until: u64,
    old: u64,
    new: u64,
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
    tidying: Mutex<()>,
    /// Held while indexes are saved.
    pub saving: Mutex<()>,
    pub log: Arc<Log>,
    /// The catalog's entries as last saved, by hash: collections by id, then users and roles.
    saved: Mutex<Saved>,
    /// What collections were called before, and the optime at which that ended, as far back as the log goes.
    past: Mutex<Past>,
    /// Counts the ends of transactions, for writes that wait for one.
    pub settled: Mutex<u64>,
    pub ended: Condvar,
    pub sessions: crate::txn::Sessions,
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
    pub window: crate::mvcc::Window,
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
    /// Segments with damaged records, which the cleaner leaves where they are.
    hurt: Mutex<Vec<Hurt>>,
    /// Members that are making their first copy from this one, by their ids: the segment that each will read on from, and when
    /// it last asked.
    copying: Mutex<HashMap<i64, (u64, Instant)>>,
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
    let mut f = std::os::unix::fs::OpenOptionsExt::mode(std::fs::File::options().write(true).create(true).truncate(true), 0o600).open(&tmp)?;
    for p in parts {
        io::Write::write_all(&mut f, p)?;
    }
    f.sync_all()?;
    let dir = std::fs::File::open(file.parent().unwrap())?;
    fail::check()?;
    std::fs::rename(&tmp, file)?;
    if let Err(e) = dir.sync_all() {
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
    let system = name.starts_with("system.") && name != "system.profile" && !plain_system(db, name) && !(name.starts_with("system.resharding.") && crate::mesh::part() == crate::mesh::Part::Shard);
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

impl Db {
    /// Opens the data in a directory. `repl`: as a member of a replica set. `cut`: first undoes everything newer than that optime.
    pub fn open(dir: &str, repl: bool, cut: Option<u64>) -> io::Result<Arc<Db>> {
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(dir)?;
        let lock = lock_dir(dir)?;
        crate::log::readable(Path::new(dir))?;
        // both put the catalog there last of all
        let half = [(RESTORING, "restore"), (repair::STAGE, "repair")];
        if let Some((_, what)) = half.iter().find(|h| Path::new(dir).join(h.0).exists() && !Path::new(dir).join("catalog").exists()) {
            return Err(io::Error::other(format!("a {what} into this directory was cut short, and its data is not complete. Delete the directory and run the {what} again")));
        }
        if fail::again() {
            crate::log::settle(Path::new(dir))?;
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
        // with the size of the documents
        let mut seen: HashMap<u32, (Ids, u64, Sizes)> = HashMap::new();
        let mut lost = Lost::new(dir);
        let sessions = crate::txn::Sessions::default();
        let mut past = Past::new();
        let mut kept = kept_before(Path::new(dir));
        if !repl {
            kept.clear();
        }
        let mut history = History { from: kept.iter().map(|k| k.1).min().unwrap_or(u64::MAX), ..Default::default() };
        let mut replay = |seen: &mut HashMap<u32, (Ids, u64, Sizes)>, log: &Log, off: u64, r: &crate::log::Rec| {
            let (ids, bytes, sizes) = seen.entry(r.coll).or_default();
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
            let had = sizes.set(r.rid, at.map(|_| (r.data.len(), r.size)));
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
        let (saved, mut points) = crate::saved::find(Path::new(dir))?;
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
            if !repl && c.name().starts_with(crate::out::TEMP) {
                continue; // the server stopped while an $out was filling it (in a set, the primary may still be at it, or drops it)
            }
            let (id, ns, c) = (c.id, c.ns.clone(), Arc::new(c));
            let mut d = c.write();
            (d.ids, d.bytes, _) = seen.remove(&id).unwrap_or_default();
            drop(d);
            defs.push((c.clone(), v));
            cat.colls.insert(ns, c);
        }
        cat.users = stored.users.iter().map(|u| User::from_entry(u)).collect::<Res<_>>().map_err(|e| bad(&e.msg))?;
        cat.roles = stored.roles.iter().map(|r| Role::from_entry(r)).collect::<Res<_>>().map_err(|e| bad(&e.msg))?;
        // what is left belongs to dropped collections
        for (d, _, mut sizes) in seen.into_values() {
            for (rid, off) in d.all().filter_map(|r| Some((r, d.off(r)?))) {
                match sizes.set(rid, None) {
                    Some((_, size)) => log.dead_by(off, size),
                    None => log.dead(off),
                }
            }
        }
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
        let db = Db {
            dir: dir.into(),
            tidying: Mutex::default(),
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
            hurt: Mutex::default(),
            copying: Mutex::default(),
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
    /// Lets everyone find what a finished change to the catalog has left. The caller has it locked.
    fn show(&self, cat: &Catalog) {
        static SEED: std::sync::OnceLock<[u8; 8]> = std::sync::OnceLock::new();
        let version = self.version.load(Acquire);
        let mut s = self.shown.lock().unwrap();
        if s.version == version {
            return; // nothing was changed
        }
        let seed = u64::from_le_bytes(*SEED.get_or_init(random_bytes));
        let of = |h, list: &mut dyn Iterator<Item = Vec<u8>>| list.fold(h, |h, e| hash_bytes(h, &e));
        let people = hash_bytes(of(of(seed, &mut cat.users.iter().map(User::entry)), &mut cat.roles.iter().map(Role::entry)), &cat.users.len().to_le_bytes());
        if s.version == 0 || s.people != people {
            self.people.store(version, Release);
        }
        *s = Shown { version, colls: cat.colls.values().cloned().collect(), people };
    }
    /// A collection as the last finished change to the catalog left it. None: ask the catalog.
    fn shown(&self, ns: &str, version: u64) -> Option<Arc<Coll>> {
        let s = self.shown.lock().unwrap();
        let i = s.colls.binary_search_by(|c| c.ns.as_str().cmp(ns)).ok().filter(|_| s.version == version)?;
        Some(s.colls[i].clone()).filter(|c| !c.drop.load(Acquire))
    }
    /// What differs between a catalog and the last one asked about, as Stored::apply takes it. None: nothing other members care for.
    fn changed(&self, cat: &Catalog, all: bool) -> Option<Vec<u8>> {
        if !self.log.replicated() {
            return None;
        }
        let mut last = self.saved.lock().unwrap();
        let hash = |e: &[Vec<u8>]| e.iter().fold(e.len() as u64, |h, x| hash_bytes(h, x));
        let mut o = vec![];
        let d = o.begin();
        o.i64("next", cat.next as i64);
        let mut now: HashMap<u32, (u64, Arc<Named>)> = HashMap::new();
        let mut put = |key: &str, entries: &[Vec<u8>]| {
            let a = o.begin_el(ARRAY, key.as_bytes());
            entries.iter().enumerate().for_each(|(i, e)| o.raw(DOC, &idx(i), e));
            o.end(a);
        };
        let mut set = vec![];
        for c in cat.colls.values().filter(|c| !c.local()) {
            let e = c.entry();
            let h = hash_bytes(1, &e);
            let had = last.colls.get(&c.id);
            if had.is_none_or(|x| x.0 != h) {
                set.push(e);
            }
            let n = had.map(|x| &x.1).filter(|n| n.ns == c.ns).cloned();
            now.insert(c.id, (h, n.unwrap_or_else(|| Arc::new(Named { ns: c.ns.clone(), uuid: c.uuid, series: c.series }))));
        }
        let was = last.colls.iter().filter(|(id, x)| now.get(id).is_none_or(|n| n.1.ns != x.1.ns));
        let was = V::array(was.map(|(id, x)| {
            V::own(DOC, oplog::doc(|o| {
                o.i64("id", *id as i64);
                o.str("ns", &x.1.ns);
                oplog::uuid(o, "uuid", &x.1.uuid);
                if x.1.series {
                    o.bool("series", true);
                }
            }))
        }));
        let gone: Vec<V> = last.colls.keys().filter(|id| !now.contains_key(id)).map(|id| V::i64(*id as i64)).collect();
        let mut any = !set.is_empty() || !gone.is_empty();
        put("colls", &set);
        let (users, roles): (Vec<_>, Vec<_>) = (cat.users.iter().map(User::entry).collect(), cat.roles.iter().map(Role::entry).collect());
        for (k, list, was) in [("users", users, last.users), ("roles", roles, last.roles)] {
            if hash(&list) != was {
                put(k, &list);
                any = true;
            }
        }
        o.raw(ARRAY, b"drop", &V::array(gone).b);
        o.raw(ARRAY, b"was", &was.b);
        o.end(d);
        if all {
            let (users, roles): (Vec<_>, Vec<_>) = (cat.users.iter().map(User::entry).collect(), cat.roles.iter().map(Role::entry).collect());
            *last = Saved { colls: now, users: hash(&users), roles: hash(&roles) };
        }
        any.then_some(o)
    }

    /// Writes the catalog to disk after a change, and tells the other members of a replica set what changed.
    pub fn save(&self, cat: &Catalog) -> Res<()> {
        let mut ts = self.log.last().ts;
        let mut said = oplog::commands();
        // each command is an entry of its own; the last one brings what changed
        let last = said.split_off(said.len().saturating_sub(1));
        let note = self.note_of(cat, last);
        let said_so = note.is_some();
        if let Some(note) = note {
            if validate(&note).is_err() {
                return err(15, "these settings are nested too deeply to be stored");
            }
            let mut notes: Vec<Vec<u8>> = said.into_iter().map(|c| oplog::catalog_note(&[c], EMPTY)).collect();
            notes.push(note);
            ts = if notes.len() == 1 {
                self.log.put(NOTE, 0, 0, &notes[0])?.ts
            } else {
                let mut g = self.log.group(notes.iter().map(|n| rec_size(n.len() + 24)).sum(), notes.len() as u32)?;
                notes.iter().enumerate().for_each(|(i, n)| _ = g.put(NOTE, 0, 0, n, i as u32, oplog::COMMAND as u32, &[], i + 1 == notes.len()));
                g.last
            };
            self.noted(cat, &notes[notes.len() - 1], ts);
        }
        match self.store(cat, ts) {
            Err(e) if said_so => {
                // it is in the log, from where a restart takes it: until the file is written the cleaner leaves it there
                self.behind.store(true, Release);
                eprintln!("the catalog's file is out of date: {}", e.msg);
                self.version.fetch_add(1, Release);
                Ok(())
            }
            r => r,
        }
    }
    /// What the log is to say about the change made to the catalog.
    fn note_of(&self, cat: &Catalog, said: Vec<oplog::Command>) -> Option<Vec<u8>> {
        let delta = self.changed(cat, false);
        if delta.is_none() && (said.is_empty() || !self.log.replicated()) {
            return None;
        }
        Some(oplog::catalog_note(&said, &delta.unwrap_or(EMPTY.to_vec())))
    }
    /// The same for a transaction, which writes it with its own records and then calls checkpoint().
    pub fn note(&self, cat: &Catalog) -> Option<Vec<u8>> {
        self.note_of(cat, oplog::commands())
    }
    /// The log has the change now.
    fn noted(&self, cat: &Catalog, note: &[u8], ts: u64) {
        ended(&mut self.past.lock().unwrap(), note, ts);
        self.changed(cat, true);
    }
    /// What a collection was called at an optime, and whether it still is. None: it has been gone for too long.
    pub fn named(&self, id: u32, ts: u64) -> Option<(Arc<Named>, bool)> {
        let cat = self.cat.read(None).unwrap(); // in this order: names end while the catalog is locked
        if let Some(n) = self.past.lock().unwrap().get(&id).and_then(|v| v.iter().find(|n| n.0 >= ts)) {
            return Some((n.1.clone(), false));
        }
        let n = self.saved.lock().unwrap().colls.get(&id).map(|c| (c.1.clone(), true));
        drop(cat);
        n
    }
    /// Is this a time series, or was it one?
    pub fn is_series(&self, uuid: &[u8]) -> bool {
        let cat = self.cat.read(None).unwrap();
        let had = |n: &Named| n.uuid == uuid && n.series;
        let r = self.past.lock().unwrap().values().flatten().any(|n| had(&n.1)) || self.saved.lock().unwrap().colls.values().any(|c| had(&c.1));
        drop(cat);
        r
    }
    /// The whole catalog for a member that begins with a copy of this one's data, and the optime of the newest change in it.
    pub fn export(&self) -> Res<(Vec<u8>, crate::log::Stamp)> {
        let cat = self.catalog()?; // whoever changes it writes to the log with it locked
        let mut o = vec![];
        let d = o.begin();
        o.i64("next", cat.next as i64);
        let mut list = |key: &str, entries: &mut dyn Iterator<Item = Vec<u8>>| {
            let a = o.begin_el(ARRAY, key.as_bytes());
            entries.enumerate().for_each(|(i, e)| o.raw(DOC, &idx(i), &e));
            o.end(a);
        };
        list("colls", &mut cat.colls.values().filter(|c| !c.local()).map(|c| c.entry()));
        list("users", &mut cat.users.iter().map(User::entry));
        list("roles", &mut cat.roles.iter().map(Role::entry));
        o.end(d);
        Ok((o, self.log.last()))
    }
    /// Makes a catalog from export() the one that the next start begins with.
    pub fn import(&self, d: &[u8], ts: u64) -> io::Result<()> {
        let mut o = vec![0; 8];
        let x = o.begin();
        iter(d).for_each(|e| o.el(&e));
        o.i64("ts", ts as i64);
        o.end(x);
        let sum = hash_bytes(7, &o[8..]);
        o[..8].copy_from_slice(&sum.to_le_bytes());
        write_whole(&self.dir.join("catalog"), &[&o])
    }
    /// Writes the catalog's file after the log has the change.
    pub fn checkpoint(&self, cat: &Catalog, note: &[u8], ts: u64) {
        self.noted(cat, note, ts);
        if let Err(e) = self.store(cat, ts) {
            // a restart takes it from the log, where the cleaner leaves it until the file is written
            self.behind.store(true, Release);
            eprintln!("the catalog's file is out of date: {}", e.msg);
            self.version.fetch_add(1, Release);
        }
    }
    /// Writes the catalog's file, replacing the old one in one step. It holds every change up to `ts`.
    pub fn store(&self, cat: &Catalog, ts: u64) -> Res<()> {
        let _work = waits::work(waits::Work::Catalog);
        let mut o = vec![0; 8];
        let d = o.begin();
        o.i64("next", cat.next as i64);
        if self.log.replicated() {
            o.i64("nextLocal", cat.next_local as i64);
            o.i64("ts", ts as i64);
        }
        let mut list = |key: &str, entries: &mut dyn Iterator<Item = Vec<u8>>| {
            let a = o.begin_el(ARRAY, key.as_bytes());
            entries.enumerate().for_each(|(i, e)| o.raw(DOC, &idx(i), &e));
            o.end(a);
        };
        let mut filed = Vec::with_capacity(cat.colls.len());
        let entries = cat.colls.values().map(|c| {
            let e = c.entry();
            filed.push(hash_bytes(1, &e) | 1);
            e
        });
        list("colls", &mut { entries });
        list("users", &mut cat.users.iter().map(User::entry));
        list("roles", &mut cat.roles.iter().map(Role::entry));
        o.end(d);
        // what cannot be read back must not replace what can
        if validate(&o[8..]).is_err() {
            return err(15, "these settings are nested too deeply to be stored");
        }
        let sum = hash_bytes(7, &o[8..]);
        o[..8].copy_from_slice(&sum.to_le_bytes());
        // The writes before this change first: a renamed collection must not come back from a power cut without its documents.
        self.log.sync();
        fail::check()?;
        let file = self.dir.join("catalog");
        if self.log.replicated()
            && let Ok(old) = Stored::read(&file)
        {
            // a rollback may need it
            let keep = self.dir.join(format!("catalog-{:016x}", old.ts));
            if old.ts < ts && !keep.exists() {
                std::fs::hard_link(&file, keep)?;
            }
        }
        write_whole(&file, &[&o])?;
        cat.colls.values().zip(filed).for_each(|(c, h)| c.filed.store(h, Release));
        self.filed.store(ts, Release);
        self.behind.store(false, Release);
        self.version.fetch_add(1, Release);
        Ok(())
    }
    /// Did the last change to the catalog reach its file, and does the disk still work?
    pub fn up_to_date(&self) -> bool {
        !self.behind.load(Acquire) && fail::check().is_ok()
    }
    /// Does the catalog's file have all there is to say about a collection? Then a command that changed nothing there need not write
    /// it. An index that another command has just built is in memory before it is on disk, so its being there is not enough.
    pub fn has_filed(&self, c: &Coll) -> bool {
        self.up_to_date() && c.filed.load(Acquire) == hash_bytes(1, &c.entry()) | 1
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
        if c.is_view() { err(166, format!("Namespace {} is a view, not a collection", c.ns)) } else { Ok(c) }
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
        let Ok(p) = std::ffi::CString::new(self.dir.as_os_str().as_encoded_bytes()) else { return (0, 0) };
        // SAFETY: plain C struct filled in by the call.
        let s = unsafe {
            let mut s: libc::statvfs = std::mem::zeroed();
            if libc::statvfs(p.as_ptr(), &mut s) != 0 {
                return (0, 0);
            }
            s
        };
        let b = s.f_frsize as u64;
        ((s.f_blocks - s.f_bfree) as u64 * b, s.f_blocks as u64 * b)
    }
    pub fn create(&self, ns: &str, options: Options) -> Res<Arc<Coll>> {
        check_ns(ns).or_else(|e| err(73, e))?;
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
        let uuid = NEXT_UUID.take().unwrap_or_else(|| {
            let mut uuid: [u8; 16] = random_bytes();
            uuid[6] = uuid[6] & 0x0F | 0x40;
            uuid[8] = uuid[8] & 0x3F | 0x80;
            uuid
        });
        let own = ns.starts_with("local.") || ns.ends_with(".system.profile");
        let next = if own && self.log.replicated() { &mut cat.next_local } else { &mut cat.next };
        let c = Arc::new(Coll::new(*next, ns, uuid, Arc::new(options), Data::default()));
        *next += 1;
        c
    }
    /// A collection only one transaction knows.
    pub fn alloc_private(&self, ns: &str, options: Options) -> Res<Arc<Coll>> {
        if !valid_ns(ns) {
            return err(73, format!("Invalid namespace specified '{ns}'"));
        }
        Ok(self.alloc(&mut self.change_catalog(), ns, options))
    }
    /// Locks a collection for a change to the catalog, once no open transaction uses it.
    pub fn take<'c>(&self, c: &'c Coll) -> Res<Changing<'c>> {
        let mut waits = None;
        loop {
            let d = c.write();
            if c.users.load(Acquire) == 0 {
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
            return err(246, format!("Unable to read from a snapshot due to pending collection catalog changes to collection '{ns}'; please retry the operation."));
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
            return err(crate::exec::MOVED, "");
        }
        let old = c.options();
        let mut new = (*old).clone();
        change(&mut new)?;
        // (members of a set write down every collMod, for change streams)
        if !self.log.replicated() && new.to_doc() == old.to_doc() && self.has_filed(c) {
            return Ok(());
        }
        c.choosy.store(new.check.is_some() || new.series.is_some() || new.images, Release);
        *c.options.write().unwrap() = Arc::new(new);
        self.save(&cat).inspect_err(|_| {
            c.choosy.store(old.check.is_some() || old.series.is_some() || old.images, Release);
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
                return err(73, format!("Invalid {what} namespace: {n}"));
            }
            check_ns(n).or_else(|e| err(20, format!("error with {what} namespace: {e}")))?;
        }
        if from == to {
            return err(20, "Can't rename a collection to itself");
        }
        loop {
            let Some(c) = self.catalog()?.colls.get(from).cloned() else { return err(NS_NOT_FOUND, format!("Source collection {from} does not exist")) };
            if c.is_view() {
                return err(166, format!("cannot rename view: {from}"));
            }
            if self.catalog()?.colls.get(to).is_some_and(|c| c.is_view()) {
                return err(48, format!("a view already exists with that name: {to}"));
            }
            if self.catalog()?.colls.get(to).is_some_and(|c| c.is_view()) {
                return err(48, format!("a view already exists with that name: {to}"));
            }
            self.catalog()?.other_case(to)?;
            let mut d = self.take(&c)?;
            if self.catalog()?.colls.get(to).is_some_and(|c| c.users.load(Acquire) > 0) {
                drop(d);
                self.wait()?;
            } else if !c.drop.load(Acquire) {
                return self.move_to(&c, &mut d, to, c.options(), replace);
            }
        }
    }
    /// Gives a collection new limits. Without `indexes` it loses all but the one on _id.
    pub fn limit(&self, c: &Coll, capped: (i64, i64), indexes: bool) -> Res<()> {
        let mut d = self.take(c)?;
        let idx = if indexes { vec![] } else { std::mem::take(&mut d.idx) };
        let mut options = (*c.options()).clone();
        options.capped = Some(capped);
        let r = self.move_to(c, &mut d, &c.ns, Arc::new(options), true);
        if r.is_err() && !indexes {
            d.idx = idx;
        }
        r
    }
    /// Gives a collection's data to a new one with another name or other limits.
    fn move_to(&self, c: &Coll, d: &mut Data, to: &str, options: Arc<Options>, replace: bool) -> Res<()> {
        let mut cat = self.change_catalog();
        if c.drop.load(Acquire) {
            return err(crate::exec::MOVED, "");
        }
        if cat.colls.contains_key(to) && !replace {
            return err(48, "target namespace exists");
        }
        d.drop_half_by_id();
        // Their builders find them gone from the old Coll and give up; the new one would hold them half built for good.
        d.idx.retain(Index::done);
        let here = cat.colls.remove(&c.ns);
        let old = cat.colls.remove(to);
        let new = Arc::new(Coll::new(c.id, to, c.uuid, options, std::mem::take(d)));
        cat.colls.insert(to.into(), new.clone());
        if c.ns != to {
            oplog::renamed(c, to, old.as_deref());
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

    // ---- space ----

    /// Accounts for dropped collections, then rewrites the emptiest segments while a third of the space is dead.
    pub fn tidy(&self) -> Res<()> {
        self.tidy_for(Duration::MAX).map(|_| ())
    }
    /// The same for about so long, for a thread that has other things to do. Is there more to clean?
    pub fn tidy_for(&self, most: Duration) -> Res<bool> {
        let _busy = self.tidying.lock().unwrap();
        fail::check()?;
        if gate::shut() { Ok(false) } else { gate::free(|| self.tidy_up(most)) }
    }
    /// The same for a server that stops, if it has damage: once nothing uses that any more it can go, and else would keep the server
    /// from starting again.
    pub fn mend(&self) -> Res<()> {
        if self.hurt.lock().unwrap().is_empty() { Ok(()) } else { self.tidy() }
    }
    fn tidy_up(&self, most: Duration) -> Res<bool> {
        if self.log.gone() {
            return Ok(false);
        }
        let gone: Vec<Arc<Coll>> = {
            let oldest = self.log.oldest();
            self.moved.lock().unwrap().retain(|m| m.1 > oldest);
            let mut d = self.dropped.lock().unwrap();
            let (gone, keep) = std::mem::take(&mut *d).into_iter().partition(|c| c.gone.load(Acquire) <= oldest);
            *d = keep;
            gone
        };
        let accounted = !gone.is_empty();
        for c in gone {
            let d = std::mem::take(&mut *c.write());
            let mut asked = crate::log::Asked::default();
            for off in d.ids.all().filter_map(|r| d.ids.off(r)) {
                asked.ask(&self.log, off);
                self.log.dead(off);
            }
            self.unsave(&c);
        }
        if self.behind.load(Acquire) {
            let cat = self.cat.read(None).unwrap();
            _ = self.store(&cat, self.log.last().ts); // else the next round tries again
        }
        self.log.drop_retired(self.settled_to())?;
        if self.log.replicated() {
            let floor = self.log.floor().1;
            self.past.lock().unwrap().retain(|_, v| {
                v.retain(|n| n.0 > floor);
                !v.is_empty()
            });
            let all: Vec<Arc<Coll>> = self.cat.read(None).unwrap().colls.values().cloned().collect();
            let mut held = 0;
            for c in all {
                if c.read().extra.is_some() {
                    while c.write().trim(&self.log) {
                        std::thread::sleep(Duration::from_micros(200)); // lets those in who wait for the collection
                    }
                    held += c.read().extra.as_ref().map_or(0, |x| x.mem());
                }
            }
            self.window.trim(held, &self.dir);
            // catalogs no rollback can need: all but the newest from before the commit point
            let old = older_catalogs(&self.dir)?;
            let n = old.partition_point(|x| x.0 <= self.committed.load(Acquire));
            old[..n.saturating_sub(1)].iter().try_for_each(|x| std::fs::remove_file(&x.1))?;
        }
        let mut stuck = self.stuck.lock().unwrap();
        if accounted || self.dropped.lock().unwrap().is_empty() {
            stuck.clear();
        }
        if !self.log.replicated() && self.healed(self.log.active_slot()) == Some(true) {
            self.log.turn()?;
        }
        let start = Instant::now();
        let mut rest = self.rest.lock().unwrap();
        if rest.is_some_and(|t| t > start) {
            return Ok(false);
        }
        *rest = None;
        let mut vain = 0;
        while let Some(slot) = self.victim(&stuck) {
            let (used, before) = (self.log.segs[slot].used.load(Relaxed) as u64, self.log.written());
            if !self.clean(slot)? {
                stuck.push(slot);
            }
            // What victim() takes for waste may turn out to be needed. Copying that round and round would never end. (what others
            // write meanwhile counts too, so it takes several in a row)
            vain = if self.log.written() - before < used / 10 * 9 { 0 } else { vain + 1 };
            if vain == VAIN {
                *rest = Some(Instant::now() + REST);
                return Ok(false);
            }
            if start.elapsed() > most {
                return Ok(true);
            }
        }
        Ok(false)
    }
    /// The optime up to which nobody needs what the log has: no rollback goes there, and the catalog's file has it.
    fn settled_to(&self) -> u64 {
        self.committed.load(Acquire).min(if self.behind.load(Acquire) { self.filed.load(Acquire) } else { u64::MAX })
    }
    /// The segment with the oldest changes that are kept for their age.
    fn recent(&self) -> u64 {
        match self.hours.load(Relaxed) {
            0 => u64::MAX,
            h => self.log.seek(((crate::exec::now_ms() / 1000).max(0) as u64).saturating_sub(h) << 32).0.saturating_sub(1),
        }
    }
    /// A member begins its first copy, or goes on with it, and will need the log from this segment on.
    pub fn copying(&self, member: i64, seq: u64) {
        self.copying.lock().unwrap().insert(member, (seq, Instant::now()));
    }
    /// The same for one that asks for records, if it is known to copy. `there`: it has all there are, and needs no more help.
    pub fn copies_on(&self, member: i64, seq: u64, there: bool) {
        let mut all = self.copying.lock().unwrap();
        if there {
            all.remove(&member);
        } else if let Some(c) = all.get_mut(&member) {
            *c = (seq, Instant::now());
        }
    }
    /// The newest segment that no member needs for its first copy, given the oldest one of the oplog. Nobody may hold on to too
    /// much, or to anything when the disk fills up: it has to start over then.
    fn uncopied(&self, oplog: u64) -> u64 {
        let mut all = self.copying.lock().unwrap();
        all.retain(|_, c| c.1.elapsed() < SILENT);
        match all.values().map(|c| c.0).min() {
            Some(q) if !self.log.tight_for(4 * crate::log::SEG) => q.saturating_sub(1).max(oplog.saturating_sub(FOR_COPIES)),
            _ => u64::MAX,
        }
    }
    /// `stuck`: segments that cannot be emptied for now.
    fn victim(&self, stuck: &[usize]) -> Option<usize> {
        let active = self.log.active_slot();
        // the newest segments are the oplog
        let kept = if self.log.replicated() {
            let oplog = self.log.segs[active].seq.load(Relaxed).saturating_sub(self.oplog.load(Relaxed) / crate::log::SEG);
            let noted = if self.behind.load(Acquire) { self.log.seek(self.filed.load(Acquire)).0.saturating_sub(1) } else { u64::MAX };
            oplog.min(self.recent()).min(self.uncopied(oplog)).min(noted)
        } else {
            u64::MAX
        };
        // Emptied segments that a snapshot or a dropped collection still needs go when it closes. Counting them as waste would only
        // make copies of the rest.
        let mut held = if self.log.replicated() { self.log.all_retired() } else { vec![] };
        held.extend(stuck);
        let (used, live) = self.log.usage(&held);
        // one marker for each unused record id is enough
        let markers: u64 = self.log.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).map(|s| s.tomb.load(Relaxed) as u64).sum();
        let needed = if markers > MARKERS {
            // (without the catalog: whoever renames a collection has that locked and waits for the catalog)
            let all: Vec<Arc<Coll>> = self.cat.read(None).unwrap().colls.values().cloned().collect();
            all.iter().map(|c| c.read().ids.spare() as u64 * crate::log::MARKER).sum()
        } else {
            u64::MAX
        };
        let mut best: Option<(f64, usize)> = None;
        let mut oldest = (u64::MAX, 0);
        for (i, s) in self.log.segs.iter().enumerate() {
            let q = s.seq.load(Relaxed);
            if q != 0 && q < oldest.0 {
                oldest = (q, i);
            }
        }
        for (i, s) in self.log.segs.iter().enumerate() {
            if i == active || s.seq.load(Acquire) == 0 || s.seq.load(Relaxed) > kept || held.contains(&i) {
                continue;
            }
            match self.healed(i) {
                Some(true) => return Some(i),
                Some(false) => continue,
                None => {}
            }
            let u = s.used.load(Relaxed) as f64;
            let keep = s.live.load(Relaxed) as f64 + if i == oldest.1 { 0.0 } else { (s.tomb.load(Relaxed) as u64).min(needed) as f64 };
            let f = keep / u;
            if best.is_none_or(|b| f < b.0) {
                best = Some((f, i));
            }
        }
        let dead = used.saturating_sub(live);
        // entirely dead segments go at once; the rest only when it is worth the copying, or the disk is filling up
        best.filter(|b| b.0 < 0.001 || b.0 < 0.9 && dead > crate::log::SEG / 2 && (dead * 3 > used || self.log.tight())).map(|b| b.1)
    }
    /// Copies what is still in use to the end of the log and deletes the segment. A damaged record is not copied, as its copy
    /// would pass for intact: the segment stays then.
    fn clean(&self, slot: usize) -> Res<bool> {
        let _work = waits::work(waits::Work::Clean);
        let by_id: HashMap<u32, Arc<Coll>> = self.cat.read(None).unwrap().colls.values().map(|c| (c.id, c.clone())).collect();
        let my_seq = self.log.segs[slot].seq.load(Relaxed);
        let oldest = self.is_oldest(my_seq);
        let end = self.log.end(slot);
        let mut off = Log::first(slot);
        let mut bad = None;
        let mut marked = HashSet::new();
        // With hundreds of clients somebody always waits. When the files fill up faster than this goes on, they have to wait a little.
        let (used, live) = self.log.usage(&[]);
        let calm = used < live * 2 + 4 * crate::log::SEG;
        if !calm {
            crate::lock::begin(); // it stands in line with the others
        }
        // where no document is in use any more, only the deletions are looked at, and nobody's lock is needed for the rest
        let dead = self.log.segs[slot].live.load(Acquire) == 0;
        let mut ready = off;
        'all: while off < end {
            // from the disk while nothing is locked, a megabyte at a time
            while ready < end && ready < off + (256 << 10) {
                crate::log::fetch(&mut vec![self.log.part(ready, (1 << 20).min(end - ready))]);
                ready += 1 << 20;
            }
            let Some(r) = self.log.step(off) else {
                bad.get_or_insert(off);
                break;
            };
            if dead && r.kind == PUT && r.data.len() >= 5 {
                off += r.size;
                continue;
            }
            let coll = r.coll;
            let Some(c) = by_id.get(&coll) else {
                // of a dropped collection, unless that number is what is damaged
                if !self.log.intact(off) {
                    bad.get_or_insert(off);
                }
                off += r.size;
                continue;
            };
            // a run of records of one collection per lock
            let mut d = c.write();
            // Renamed or capped anew since the list was made: its data is with another Coll now, and to this one everything looks
            // dead. The next round takes it. The lock goes first, as a rename holds it while it waits for the catalog.
            if c.drop.load(Acquire) {
                drop(d);
                if self.cat.read(None).unwrap().colls.values().any(|x| x.id == coll) {
                    return Ok(false);
                }
                d = c.write();
            }
            for _ in 0..64 {
                if off >= end {
                    break;
                }
                let Some(r) = self.log.step(off) else {
                    bad.get_or_insert(off);
                    break 'all;
                };
                if r.coll != coll {
                    break;
                }
                let live = r.kind == PUT && d.ids.off(r.rid) == Some(off);
                // a document that has been replaced may be damaged; what looks like one must not be a deletion, which has none
                if (live || r.kind != PUT || r.data.len() < 5) && !self.log.intact(off) {
                    bad.get_or_insert(off);
                } else if live {
                    let to = self.log.keep(PUT, coll, r.rid, r.data)?;
                    d.ids.moved(r.rid, to);
                    d.moved += 1;
                    self.log.dead(off);
                } else if r.kind == DEL && !oldest && d.ids.off(r.rid).is_none() && !c.drop.load(Acquire) && marked.insert((coll, r.rid)) {
                    self.log.keep(DEL, coll, r.rid, &[])?;
                }
                off += r.size;
            }
            drop(d);
            if calm {
                c.give_way();
            }
        }
        let live = self.log.segs[slot].live.load(Acquire);
        // a damaged number makes a document look unused
        if bad.is_none() && live != 0 {
            bad = self.log.damage(slot);
        }
        // in the oldest segment nothing but documents counts
        if let Some(off) = bad.filter(|_| live != 0 || !oldest) {
            self.keep_hurt(off, Hurt { seq: my_seq, live, oldest });
            return Ok(true);
        }
        // A collection created since the list was made cannot have records here, its id is newer. One renamed since and
        // come upon again has ended this above.
        if live != 0 && !self.log.replicated() {
            return Ok(false); // something was renamed or dropped meanwhile; the next round takes it
        }
        self.log.sync();
        fail::check()?;
        if self.log.replicated() {
            // what is left belongs to dropped collections, which a snapshot from before may still read. It goes with that snapshot,
            // not with those that begin until then.
            self.log.retire(slot);
            self.log.drop_retired(self.settled_to())?;
        } else {
            self.log.release(slot)?;
        }
        self.hurt.lock().unwrap().retain(|h| h.seq != my_seq);
        self.cleaned.fetch_add(1, Relaxed);
        Ok(true)
    }
    fn is_oldest(&self, seq: u64) -> bool {
        self.log.segs.iter().all(|s| s.seq.load(Relaxed) == 0 || s.seq.load(Relaxed) >= seq)
    }
    /// None: the cleaner knows of no damage in this segment. Else whether something has changed since that may let it go.
    fn healed(&self, slot: usize) -> Option<bool> {
        let s = &self.log.segs[slot];
        let (seq, live) = (s.seq.load(Relaxed), s.live.load(Relaxed));
        self.hurt.lock().unwrap().iter().find(|h| h.seq == seq).map(|h| h.live != live || h.oldest != self.is_oldest(seq))
    }
    /// Someone has come upon a damaged record.
    pub fn found_hurt(&self, off: u64) {
        let s = self.log.info(off);
        let seq = s.seq.load(Relaxed);
        if !self.hurt.lock().unwrap().iter().any(|h| h.seq == seq) {
            self.keep_hurt(off, Hurt { seq, live: s.live.load(Acquire), oldest: self.is_oldest(seq) });
        }
    }
    /// What is to be said of damage that nothing may use any more, but that is still in the files.
    pub fn still_hurt(&self) -> Option<String> {
        let n = self.hurt.lock().unwrap().len();
        let then = if self.log.replicated() {
            "In a replica set, stop this member, empty its folder and start it again, or else save the data with --repairTo <new directory>"
        } else {
            "Once the documents concerned are replaced or deleted, the server removes them within seconds, and this warning goes away"
        };
        (n > 0).then(|| format!("{n} data files have damaged records, and the server does not start again before those are gone. {then}. The log says which they are"))
    }
    /// Remembers that a segment has a damaged record at `off`, and tells the operator the first time.
    fn keep_hurt(&self, off: u64, h: Hurt) {
        let mut all = self.hurt.lock().unwrap();
        let live = h.live != 0;
        let known = all.iter().any(|x| x.seq == h.seq);
        all.retain(|x| x.seq != h.seq);
        all.push(h);
        drop(all);
        if !known {
            let way = match live {
                _ if self.log.replicated() => "as long as it is there. Empty this member's folder and let it copy the data from the others, or save what can be read with --repairTo <new directory>",
                true => "until the document is replaced or deleted, after which the file is removed within seconds, or the data is repaired with --repairTo <new directory>",
                false => "until the data is repaired with --repairTo <new directory>",
            };
            let msg = format!("{} The cleaner leaves the file as it is. The server will not start again from these files {way}", self.told(off));
            crate::server::say('E', "STORAGE", &msg);
        }
    }
    /// Says which record is damaged, as far as that can be read.
    pub fn told(&self, off: u64) -> String {
        let at = format!("data file {:05}.seg is damaged at byte {}", off / crate::log::SEG, off % crate::log::SEG);
        let Some(r) = self.log.step(off) else { return at + "." };
        let ns = self.cat.read(None).unwrap().colls.values().find(|c| c.id == r.coll).map(|c| c.ns.clone());
        let id = readable_id(r.data);
        match (ns, id) {
            (Some(ns), Some(id)) => format!("{at}: a document of {ns}, probably the one with _id {id}."),
            (Some(ns), None) => format!("{at}: a record of {ns}."),
            _ => format!("{at}."),
        }
    }
}
/// The _id of a document that may be damaged.
fn readable_id(doc: &[u8]) -> Option<String> {
    validate(doc).ok()?;
    get(doc, b"_id").map(|e| crate::expr::json(&e))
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
/// A segment that could not be cleaned because of a damaged record.
struct Hurt {
    seq: u64,
    /// What was in use of it, and whether it was the oldest. It is looked at again when one of them has changed.
    live: u32,
    oldest: bool,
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
    fn add(&mut self, r: &crate::log::Rec) {
        if r.coll & LOCAL != 0 && r.kind != NOTE {
            self.own.push((r.kind, r.coll, r.rid, r.data.to_vec()));
        } else if r.kind == PUT && r.stamp().is_some() {
            self.files.entry(r.coll).or_default().extend_from_slice(r.data);
        }
    }
    fn finish(self, s: &Stored) -> io::Result<Vec<(u32, u32, u32, Vec<u8>)>> {
        for (id, docs) in self.files {
            let uuid = s.colls.get(&id).and_then(|e| Some(get(e, b"uuid")?.v.get(5..21)?.iter().map(|b| format!("{b:02x}")).collect::<String>()));
            let dir = self.dir.join(uuid.unwrap_or(format!("collection-{id}")));
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join(format!("removed.{}.bson", crate::exec::now_ms())), docs)?;
        }
        Ok(self.own)
    }
}
/// Nobody else can open the directory for as long as the file is.
/// While the log is read: how large each document and its record are. The record would have to be read once more when a newer one
/// replaces it, and with data larger than memory each of those is another place on the disk.
#[derive(Default)]
struct Sizes(Vec<Option<Box<SizePage>>>);
struct SizePage {
    used: u32,
    /// 25 bits for the document, 7 for what the record has besides it, in steps of 8 bytes. 0: there is none, or it does not fit.
    v: [u32; 1024],
}
impl Sizes {
    /// Notes the sizes of a document, or that it is gone, and returns those from before if they are known.
    fn set(&mut self, rid: u32, new: Option<(usize, u64)>) -> Option<(usize, u64)> {
        let (page, i) = (rid as usize / 1024, rid as usize % 1024);
        let x = new.map_or(0, |(len, size)| {
            let more = (size - crate::log::rec_size(len)) / 8;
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
        let p = self.0[page].get_or_insert_with(|| Box::new(SizePage { used: 0, v: [0; 1024] }));
        let old = std::mem::replace(&mut p.v[i], x);
        p.used = p.used + (x != 0) as u32 - (old != 0) as u32;
        if p.used == 0 {
            self.0[page] = None; // a capped collection leaves its first pages behind
        }
        (old != 0).then(|| {
            let len = (old >> 7) as usize;
            (len, crate::log::rec_size(len) + (old & 127) as u64 * 8)
        })
    }
}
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
    let json = |v: &[u8]| crate::expr::json(&El { t: DOC, key: b"", v });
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
            k.iter().map(|b| format!("{b:02x}")).collect::<String>()
        });
        which.bool(&n.to_string(), hex.is_some());
        match hex {
            Some(h) => {
                said.str(crate::query::key_str(e.key).unwrap_or(""), &format!("CollationKey(0x{h})"));
                hexed.str(crate::query::key_str(e.key).unwrap_or(""), &h);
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
fn id_def() -> Def {
    Def { name: "_id_".into(), key: vec![(crate::query::Path::new("_id"), false)], key_doc: id_key(), unique: true, ..Default::default() }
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
    pub fn doc<'a>(&self, log: &'a Log, rid: u32) -> Option<&'a [u8]> {
        self.ids.off(rid).map(|o| log.rec(o).data)
    }
    /// The usual size of a document here.
    pub fn usual(&self) -> usize {
        self.bytes as usize / self.ids.count.max(1) + 64
    }
    /// Is the first of these records not in memory? Then `want` gets all of them that are not.
    pub fn lacks(&self, log: &Log, rids: impl Iterator<Item = u32>, want: &mut crate::log::Want) -> bool {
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
    pub fn lacks_id(&self, log: &Log, id: &El, want: &mut crate::log::Want) -> bool {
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
        if !i.def.unique && !i.def.prepare {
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
            return err(10334, format!("BSONObj size: {} is invalid. Size must be between 0 and 16793600(16MB)", doc.len()));
        }
        if too_deep(doc) {
            return err(15, format!("cannot insert document :: caused by :: object exceeds {MAX_DEPTH} levels of nesting"));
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
    /// After a start: remembers again what was replaced while snapshots that are still wanted were open.
    fn recall(&mut self, log: &Log, was: Vec<Was>) {
        if was.is_empty() {
            return;
        }
        let mut x = Box::<Extra>::default();
        for w in was {
            x.replaced(w.rid, w.until, w.old, true);
            if w.old == 0 {
                continue;
            }
            let old = log.rec(w.old).data;
            let new = (w.new != 0).then(|| log.rec(w.new).data);
            for i in self.idx.iter().filter(|i| i.def.unique) {
                let now = new.and_then(|d| i.keys(d).ok()).unwrap_or_default();
                let lost = i.keys(old).unwrap_or_default().v.into_iter().filter(|k| !now.v.contains(k));
                lost.for_each(|k| x.freed(unique_key(&i.def.name, &k), w.until));
            }
            if new.is_none() {
                let id = get(old, b"_id").unwrap_or(El::MISSING);
                let (hash, key) = self.by_rule(|| (id.hash(), id_key_of(&id)));
                x.removed(hash, w.rid, w.until);
                x.freed(key, w.until);
            }
        }
        self.extra = Some(x);
    }
    /// Forgets some of the versions no snapshot needs any more. True when there are more of them.
    pub fn trim(&mut self, log: &Log) -> bool {
        let Some(x) = &mut self.extra else { return false };
        let oldest = log.oldest();
        if x.trim(oldest) {
            self.extra = None;
            return false;
        }
        x.stale(oldest)
    }
    /// Remembers what a record held until now, for the snapshots that are open.
    #[cold]
    fn remember(&mut self, log: &Log, f: impl FnOnce(&mut Extra)) {
        let x = self.extra.get_or_insert_default();
        // what came before an index was complete has not been compared with its keys
        self.idx.iter_mut().chain(self.by_id.as_deref_mut()).filter(|i| i.done() && i.from == u64::MAX).for_each(|i| i.from = x.last());
        f(x);
        if x.long() {
            self.trim(log);
        }
    }
    /// Has a transaction other than `me` claimed the record?
    fn claimed(&self, rid: u32, me: u64) -> Res<()> {
        match &self.extra {
            Some(x) if x.claims.get(&rid).is_some_and(|t| *t != me) => err(WAIT, ""),
            _ => Ok(()),
        }
    }
    /// Has another transaction given this key to a document (`added`), or changed it in any way?
    fn key_claimed(x: &Option<Box<Extra>>, me: u64, added: bool, k: impl FnOnce() -> Vec<u8>) -> Res<()> {
        match x {
            Some(x) if !x.keys.is_empty() && x.keys.get(&k()).is_some_and(|t| t.0 != me && (t.1 || !added)) => err(WAIT, ""),
            _ => Ok(()),
        }
    }
    /// Stores a new document, which must have an _id. WAIT: a transaction is in the way.
    pub fn insert(&mut self, log: &Log, c: &Coll, doc: &[u8]) -> Res<u32> {
        if log.replicated() {
            oplog::describe(c, None, Some(doc), false);
        }
        self.insert_by(log, c, doc, 0, None, |k, r, d| log.put(k, c.id, r, d))
    }
    /// insert() on behalf of transaction `me` (0: none), with its own way into the log. `at`: the record id another member chose.
    pub fn insert_by(&mut self, log: &Log, c: &Coll, doc: &[u8], me: u64, at: Option<u32>, mut put: impl FnMut(u32, u32, &[u8]) -> Res<Place>) -> Res<u32> {
        let (rid, hash, keys) = self.look(log, c, doc, me, at)?;
        let p = put(PUT, rid, doc)?;
        self.enter(log, rid, hash, keys, doc, p);
        // another member says itself what it lets go of
        if at.is_none() {
            self.evict(log, c)?;
        }
        Ok(rid)
    }
    /// What a new document needs to get in: its record id, the hash of its _id and its keys. An error: it cannot.
    fn look(&mut self, log: &Log, c: &Coll, doc: &[u8], me: u64, at: Option<u32>) -> Res<(u32, u64, Vec<Keys>)> {
        let id = get(doc, b"_id").unwrap();
        let find = || {
            let hash = id.hash();
            (hash, if self.loose { None } else { self.ids.find(log, &id, hash) })
        };
        let (hash, there) = self.by_rule(find);
        if self.extra.is_some() {
            Self::key_claimed(&self.extra, me, there.is_some(), || self.by_rule(|| id_key_of(&id)))?;
        }
        if there.is_some() {
            return Err(self.taken(&c.ns, doc));
        }
        // what another member has, or a transaction has been promised, gets in all the same
        if at.is_none() && me == 0 {
            c.room()?;
            if doc.len() > 1 << 20 && !self.idx.is_empty() {
                work::fits(doc.len() * 4)?; // it may be one array, and each element a key
            }
        }
        self.ids.up = c.capped.is_some();
        let Some(rid) = at.or_else(|| self.ids.next_rid(None)) else { return err(1, "the collection has reached 4 billion documents") };
        let mut keys = Vec::with_capacity(self.idx.len() + 1);
        let extra = std::mem::take(&mut self.extra);
        let r: Res<()> = self.trees(rid).try_for_each(|i| {
            let k = i.keys(doc)?;
            let claimed = |added| if i.def.unique && extra.is_some() { k.v.iter().try_for_each(|k| Self::key_claimed(&extra, me, added, || unique_key(&i.def.name, k))) } else { Ok(()) };
            claimed(true)?;
            Self::check_unique(i, &k, rid, &c.ns, doc)?;
            claimed(false)?;
            keys.push(k);
            Ok(())
        });
        self.extra = extra;
        r?;
        if at.is_none() && me == 0 {
            c.room_for(keys.iter())?;
        }
        self.fits(&id)?;
        Self::storable(doc)?;
        work::change()?;
        Ok((rid, hash, keys))
    }
    /// Makes a document in the log part of the collection.
    fn enter(&mut self, log: &Log, rid: u32, hash: u64, keys: Vec<Keys>, doc: &[u8], p: Place) {
        self.busy = true;
        self.ids.note(rid, &get(doc, b"_id").unwrap());
        self.ids.add(rid, hash, p.off);
        work::keyed(1, 0); // of _id
        for (i, k) in self.trees(rid).zip(keys) {
            work::keyed(k.v.len(), 0);
            i.put(k, rid);
        }
        self.busy = false;
        self.bytes += doc.len() as u64;
        self.ver += 1;
        if p.keep {
            self.remember(log, |x| x.replaced(rid, p.ts, 0, false));
        }
    }
    /// Forgets an ordered _id index that is still being built, before the data moves to another Coll: nobody would fill it
    /// there, and who wants _id order would wait for it for ever.
    pub fn drop_half_by_id(&mut self) {
        if self.by_id.as_ref().is_some_and(|i| !i.done()) {
            self.by_id = None;
        }
    }
    /// Stores several documents at the same moment and says when that was. None: something is in the way of one of them, or
    /// may be, and nothing was done.
    pub fn insert_together(&mut self, log: &Log, c: &Coll, docs: &[Made]) -> Option<u64> {
        // (an _id index that is being built takes its documents one by one, in the order of their places)
        if self.idx.iter().chain(self.by_id.as_deref()).any(|i| !i.done()) || docs.len() >= self.ids.room() {
            return None;
        }
        let mut found = Vec::with_capacity(docs.len());
        // what no two of them may share
        let mut own = Vec::with_capacity(docs.len());
        let mut size = 0;
        for m in docs {
            let (_, hash, keys) = self.look(log, c, &m.doc, 0, None).ok()?;
            own.push(hash);
            for (n, (i, k)) in self.trees(0).zip(&keys).enumerate() {
                if i.def.unique {
                    own.extend(k.v.iter().map(|k| std::hash::BuildHasher::hash_one(&std::hash::BuildHasherDefault::<std::hash::DefaultHasher>::default(), (n, k))));
                }
            }
            found.push((hash, keys));
            size += rec_size(m.doc.len() + m.extras.len() + 24);
        }
        own.sort_unstable();
        if own.windows(2).any(|w| w[0] == w[1]) {
            return None;
        }
        let mut g = log.group(size, 1).ok()?;
        for (n, (m, (hash, keys))) in docs.iter().zip(found).enumerate() {
            let rid = self.ids.next_rid(None).unwrap(); // there is room, see above
            let p = g.put(PUT, c.id, rid, &m.doc, 0, m.flags, &m.extras, n + 1 == docs.len());
            self.enter(log, rid, hash, keys, &m.doc, p);
        }
        Some(g.last)
    }
    /// Takes the oldest documents out of a capped collection until it is within its limits.
    pub fn evict(&mut self, log: &Log, c: &Coll) -> Res<()> {
        if let Some((size, max)) = c.capped {
            while self.ids.count > 1 && (self.bytes as i64 > size || max > 0 && self.ids.count as i64 > max) {
                let oldest = self.ids.oldest().unwrap();
                oplog::hidden(true);
                let r = self.remove(log, c, oldest);
                oplog::hidden(false);
                r?;
            }
        }
        Ok(())
    }
    /// Swaps a document for its new version (same _id).
    pub fn replace(&mut self, log: &Log, c: &Coll, rid: u32, doc: &[u8]) -> Res<()> {
        self.claimed(rid, 0)?;
        if log.replicated() {
            oplog::describe(c, self.doc(log, rid), Some(doc), c.images());
        }
        self.replace_by(log, c, rid, doc, 0, |k, r, d| log.put(k, c.id, r, d))
    }
    pub fn replace_by(&mut self, log: &Log, c: &Coll, rid: u32, doc: &[u8], me: u64, mut put: impl FnMut(u32, u32, &[u8]) -> Res<Place>) -> Res<()> {
        let old_off = self.ids.off(rid).unwrap();
        let old = log.rec(old_off).data;
        let mut change = vec![];
        if doc.len() > 1 << 20 && !self.idx.is_empty() && me == 0 && chooses(log) {
            work::fits(doc.len() * 4)?;
        }
        let extra = std::mem::take(&mut self.extra);
        let r: Res<()> = self.trees(rid).enumerate().try_for_each(|(n, i)| {
            // untouched fields mean untouched keys
            if i.def.partial.is_none()
                && matches!(i.def.kind, Kind::Plain | Kind::Hashed)
                && i.def.key.iter().all(|(p, _)| {
                    let f = |d| get(d, &p.segs[0]).map(|e| (e.t, e.v));
                    f(old) == f(doc)
                })
                || i.def.untouched(old, doc)
            {
                return Ok(());
            }
            let (a, b) = (i.keys(old)?, i.keys(doc)?);
            if a.v == b.v {
                i.note(&b);
                return Ok(());
            }
            let fresh = || b.v.iter().filter(|k| a.v.binary_search(k).is_err());
            let claimed = |added| if i.def.unique && extra.is_some() { fresh().try_for_each(|k| Self::key_claimed(&extra, me, added, || unique_key(&i.def.name, k))) } else { Ok(()) };
            claimed(true)?;
            Self::check_unique(i, &b, rid, &c.ns, doc)?;
            claimed(false)?;
            change.push((n, a, b));
            Ok(())
        });
        self.extra = extra;
        r?;
        if me == 0 && work::crowded() && chooses(log) {
            let size = |k: &Keys| k.v.iter().map(|k| k.len() + 6).sum::<usize>();
            if change.iter().map(|(_, a, _)| size(a)).sum::<usize>() < change.iter().map(|(_, _, b)| size(b)).sum::<usize>() {
                c.room()?;
            }
        }
        if me == 0 && chooses(log) && change.iter().any(|(_, a, b)| b.v.len() > a.v.len()) {
            c.room_for(change.iter().map(|x| &x.2))?;
        }
        Self::storable(doc)?;
        work::change()?;
        let p = put(PUT, rid, doc)?;
        self.busy = true;
        self.ids.moved(rid, p.off);
        let moves = !change.is_empty();
        let mut change = change.into_iter().peekable();
        let mut freed = vec![];
        for (n, i) in self.trees(rid).enumerate() {
            let Some((_, a, b)) = change.next_if(|x| x.0 == n) else { continue };
            i.note(&b);
            let full = |k: &Vec<u8>| [&k[..], &rid.to_be_bytes()].concat();
            for k in a.v.iter().filter(|k| b.v.binary_search(k).is_err()) {
                work::keyed(0, 1);
                i.tree.remove(&full(k));
                if p.keep && i.def.unique {
                    freed.push(unique_key(&i.def.name, k));
                }
            }
            for k in b.v.iter().filter(|k| a.v.binary_search(k).is_err()) {
                work::keyed(1, 0);
                i.tree.insert(&full(k));
            }
        }
        self.busy = false;
        self.bytes = self.bytes + doc.len() as u64 - old.len() as u64;
        self.ver += 1;
        log.dead(old_off);
        if p.keep {
            self.remember(log, |x| {
                x.replaced(rid, p.ts, old_off, moves);
                freed.into_iter().for_each(|k| x.freed(k, p.ts));
            });
        }
        Ok(())
    }
    pub fn remove(&mut self, log: &Log, c: &Coll, rid: u32) -> Res<()> {
        self.claimed(rid, 0)?;
        if !log.replicated() {
            return self.remove_by(log, rid, &[], |k, r, d| log.put(k, c.id, r, d));
        }
        let old = self.doc(log, rid).unwrap();
        oplog::describe(c, Some(old), None, c.images());
        self.remove_by(log, rid, &only_id(&get(old, b"_id").unwrap()), |k, r, d| log.put(k, c.id, r, d))
    }
    /// `what` goes into the log: {_id: ...} where others need to know, or nothing.
    pub fn remove_by(&mut self, log: &Log, rid: u32, what: &[u8], mut put: impl FnMut(u32, u32, &[u8]) -> Res<Place>) -> Res<()> {
        let keys = self.keys_of(log, rid)?;
        work::check()?;
        work::change()?;
        let p = put(DEL, rid, what)?;
        self.leave(log, rid, keys, p);
        Ok(())
    }
    /// Removes several documents at the same moment, in this order. WAIT: a transaction is in the way, and nothing was done.
    pub fn remove_together(&mut self, log: &Log, c: &Coll, rids: &[u32]) -> Res<()> {
        let mut all = Vec::with_capacity(rids.len());
        let mut size = 0;
        for &rid in rids {
            self.claimed(rid, 0)?;
            let old = self.doc(log, rid).unwrap();
            let what = only_id(&get(old, b"_id").unwrap());
            oplog::describe(c, Some(old), None, false);
            let (flags, extras) = oplog::noted(DEL, |f, e| (f, e.to_vec()));
            size += rec_size(what.len() + extras.len() + 24);
            all.push((rid, what, flags, extras, self.keys_of(log, rid)?));
        }
        work::check()?;
        work::change()?;
        let mut g = log.group(size, 1)?;
        let n = all.len();
        for (i, (rid, what, flags, extras, keys)) in all.into_iter().enumerate() {
            let p = g.put(DEL, c.id, rid, &what, 0, flags, &extras, i + 1 == n);
            self.leave(log, rid, keys, p);
        }
        oplog::wrote(g.last, 0);
        Ok(())
    }
    fn keys_of(&mut self, log: &Log, rid: u32) -> Res<Vec<Keys>> {
        let old = self.doc(log, rid).unwrap();
        self.trees(rid).map(|i| i.keys(old)).collect()
    }
    /// Takes a document out of the collection, now that the log says so.
    fn leave(&mut self, log: &Log, rid: u32, keys: Vec<Keys>, p: Place) {
        let off = self.ids.off(rid).unwrap();
        let old = log.rec(off).data;
        self.busy = true;
        let mut freed = vec![];
        work::keyed(0, 1); // of _id
        for (i, k) in self.trees(rid).zip(keys) {
            work::keyed(0, k.v.len());
            for mut k in k.v {
                if p.keep && i.def.unique {
                    freed.push(unique_key(&i.def.name, &k));
                }
                k.extend_from_slice(&rid.to_be_bytes());
                i.tree.remove(&k);
            }
        }
        self.bytes -= old.len() as u64;
        let id = get(old, b"_id").unwrap_or(El::MISSING);
        let hash = self.by_rule(|| id.hash());
        self.ids.remove(rid, hash, p.ts);
        let id_key = if p.keep { self.by_rule(|| id_key_of(&id)) } else { vec![] };
        self.busy = false;
        if self.ids.count == 0 {
            // an empty index can forget what it once held
            for i in self.trees(0) {
                let def = std::mem::replace(&mut i.def, id_def());
                let (uses, since, upto, born, from) = (i.uses.load(Relaxed), i.since, i.upto, i.born, i.from);
                *i = Index { uses: AtomicU64::new(uses), since, upto, born, from, ..Index::new(def) };
            }
        }
        self.ver += 1;
        log.dead(off);
        if p.keep {
            self.remember(log, |x| {
                x.replaced(rid, p.ts, off, true);
                x.removed(hash, rid, p.ts);
                freed.into_iter().chain([id_key]).for_each(|k| x.freed(k, p.ts));
            });
        }
    }
    /// Builds an index over the documents there are. `tick` can stop it.
    pub fn build(&self, log: &Log, def: Def, ns: &str, tick: &mut dyn FnMut() -> Res<()>) -> Res<Index> {
        let mut ix = Index::new(def);
        // keys back to back in one buffer, then an order over them
        let mut buf: Vec<u8> = Vec::new();
        // with little memory left they go into the tree in several parts, which takes longer
        let most = (work::spare() / 4).max(4 << 20);
        let mut at: Vec<(u64, u32, u32)> = Vec::with_capacity(self.ids.count.min(most / 32)); // first 8 bytes, start / 4, length
        let (mut parts, mut asked) = (false, crate::log::Asked::default());
        for (i, &rid) in self.ids.order(log).iter().enumerate() {
            if i % 4096 == 0 {
                tick()?;
            }
            if buf.len() + at.len() * 16 > most {
                self.put_part(log, &mut ix, ns, &buf, &mut at)?;
                buf.clear();
                parts = true;
            }
            let Some(off) = self.ids.off(rid) else { continue };
            asked.ask(log, off);
            let k = ix.keys(log.rec(off).data)?;
            ix.note(&k);
            for key in &k.v {
                buf.resize(buf.len().div_ceil(4) * 4, 0);
                let start = buf.len();
                buf.extend_from_slice(key);
                buf.extend_from_slice(&rid.to_be_bytes());
                let mut h = [0u8; 8];
                let n = key.len().min(8);
                h[..n].copy_from_slice(&key[..n]);
                let Ok(s) = u32::try_from(start / 4) else { return err(292, "the index is too large to build in memory") };
                at.push((u64::from_be_bytes(h), s, (buf.len() - start) as u32));
            }
        }
        if parts {
            self.put_part(log, &mut ix, ns, &buf, &mut at)?;
            return Ok(ix);
        }
        let key = |x: &(u64, u32, u32)| &buf[x.1 as usize * 4..x.1 as usize * 4 + x.2 as usize];
        at.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| key(a).cmp(key(b))));
        tick()?;
        if ix.def.unique {
            for w in at.windows(2) {
                let (a, b) = (key(&w[0]), key(&w[1]));
                if a[..a.len() - 4] == b[..b.len() - 4] {
                    let rid = u32::from_be_bytes(b[b.len() - 4..].try_into().unwrap());
                    return Err(dup(ns, &ix.def, self.doc(log, rid).unwrap(), &b[..b.len() - 4]));
                }
            }
        }
        ix.tree = Tree::build(&mut at.iter().map(key));
        Ok(ix)
    }
    /// Adds some of the keys that build() has collected, in order, and forgets them.
    fn put_part(&self, log: &Log, ix: &mut Index, ns: &str, buf: &[u8], at: &mut Vec<(u64, u32, u32)>) -> Res<()> {
        let key = |x: &(u64, u32, u32)| &buf[x.1 as usize * 4..x.1 as usize * 4 + x.2 as usize];
        at.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| key(a).cmp(key(b))));
        for x in at.drain(..) {
            let k = key(&x);
            let (k0, rid) = k.split_at(k.len() - 4);
            if ix.def.unique && !ix.holders(k0).is_empty() {
                let rid = u32::from_be_bytes(rid.try_into().unwrap());
                return Err(dup(ns, &ix.def, self.doc(log, rid).unwrap(), k0));
            }
            ix.tree.insert(k);
        }
        Ok(())
    }
}
/// May this server refuse a change? Not one that another member has made.
fn chooses(log: &Log) -> bool {
    !log.replicated() || log.can_write()
}
/// Finds the index being built again after the lock was let go.
type Pick = for<'a> fn(&'a mut Data, &str) -> Option<&'a mut Index>;
impl Coll {
    /// Fills an index that is already in place, a few records per lock, while reads and writes go on.
    fn fill(&self, log: &Log, name: &str, pick: Pick, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        let mut seen = u32::MAX;
        let (mut asked, mut want) = (crate::log::Asked::default(), vec![]);
        loop {
            // what it reads next, from the disk while nothing is locked
            {
                let d = self.read();
                let from = d.idx.iter().chain(d.by_id.as_deref()).filter(|i| !i.done()).map(|i| i.upto).min().unwrap_or(0);
                let next: Vec<u64> = (0..1024).filter_map(|n| d.ids.off(d.ids.at(from as i64 + n))).collect();
                let (low, high) = (next.iter().min().unwrap_or(&0), next.iter().max().unwrap_or(&0));
                if log.is_wide() && high - low > (next.len() * d.usual() * 4) as u64 {
                    // they lie far apart, and what was read around those before them may be gone again
                    next.iter().for_each(|&off| _ = log.lacks(off, d.usual(), &mut want));
                } else {
                    next.iter().for_each(|&off| _ = asked.lacks(log, off, &mut want));
                }
            }
            crate::log::fetch(&mut want);
            let mut d = self.write();
            let end = d.ids.len() as u32;
            let gone = || err(27, format!("index {name} was dropped while it was built"));
            let Some(i) = pick(&mut d, name) else { return gone() };
            let from = i.upto;
            let def = std::mem::replace(&mut i.def, id_def());
            // twice what was added since the last round, at least: whoever is let in may add more, and the end has to come
            let least = end.saturating_sub(seen).saturating_mul(2);
            seen = end;
            // the front of a capped collection may go between two rounds, so that takes one
            let (mut to, mut step) = (if d.ids.up { end } else { end.min(from.saturating_add(least.max(1024))) }, Step::new());
            let (mut keys, mut many) = (vec![], 0);
            let mut r = Ok(());
            for p in from..to {
                let rid = d.ids.at(p as i64);
                if let Some(off) = d.ids.off(rid + 8) {
                    log.soon(off);
                }
                let Some(doc) = d.doc(log, rid) else { continue };
                match def.keys(doc) {
                    Ok(k) => {
                        many += k.v.len();
                        keys.push((rid, k));
                    }
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
                }
                if (step.over(doc.len()) || many > 2000) && p + 1 - from >= least && !d.ids.up {
                    to = p + 1;
                    break;
                }
            }
            keys.sort_unstable_by(|a, b| a.1.v.first().cmp(&b.1.v.first())); // neighbours go to the same part of the tree
            let i = pick(&mut d, "_id_").unwrap(); // under its stand-in name
            i.def = def;
            let mut clash = None;
            for (rid, k) in keys {
                if i.def.unique && Data::check_unique(i, &k, rid, "", EMPTY).is_err() {
                    clash = Some((rid, k));
                    break;
                }
                i.put(k, rid);
            }
            i.upto = to;
            if let Some((rid, k)) = clash {
                let i = &*i as *const Index;
                // SAFETY: i points into d, which stays locked and is only read here.
                let i = unsafe { &*i };
                let doc = d.doc(log, rid).unwrap();
                r = Data::check_unique(i, &k, rid, &self.ns, doc);
            }
            if r.is_ok() && to == end {
                pick(&mut d, name).unwrap().upto = NO_RID;
                self.note(&d);
                return Ok(());
            }
            drop(d);
            r?;
            tick()?;
            self.give_way();
        }
    }
    /// Adds an index, unless it is there already (false). `compare` says whether an existing one is the same (true) or clashes (an error).
    pub fn build_index(&self, log: &Log, def: Def, compare: fn(&Def, &Def) -> Res<bool>, tick: &mut dyn FnMut() -> Res<()>) -> Res<bool> {
        let name = def.name.clone();
        let mut tick = || {
            if chooses(log) {
                self.room()?;
            }
            tick()
        };
        let tick: &mut dyn FnMut() -> Res<()> = &mut tick;
        let failed = |e: Err| {
            note(Event::BuildFailed, (e.code == DUP) as u64);
            e
        };
        let _work;
        loop {
            let mut d = self.write();
            if self.drop.load(Acquire) {
                return err(crate::exec::MOVED, "");
            }
            let mut wait = self.promised.load(Acquire) > 0;
            for i in &d.idx {
                if compare(&i.def, &def)? {
                    if i.done() {
                        return Ok(false);
                    }
                    wait = true; // someone else is building it
                }
            }
            if !wait {
                note(Event::Build, 1);
                _work = waits::work(waits::Work::Index);
                if d.ids.count <= SMALL.0 && d.bytes <= SMALL.1 {
                    let i = d.build(log, def, &self.ns, tick).map_err(failed)?;
                    note(Event::KeysSorted, i.tree.len as u64);
                    note(Event::BytesSorted, i.tree.mem() as u64);
                    d.idx.push(i);
                    self.note(&d);
                    return Ok(true);
                }
                d.idx.push(Index { upto: 0, ..Index::new(def) });
                break;
            }
            drop(d);
            tick()?;
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let pick: Pick = |d, n| d.idx.iter_mut().find(|i| i.def.name == n);
        let r = self.fill(log, &name, pick, tick).map_err(failed);
        if r.is_err() {
            self.write().idx.retain(|i| i.def.name != name || i.done());
        }
        r.map(|_| true)
    }
    /// Makes sure the ordered _id index exists.
    pub fn need_by_id(&self, log: &Log, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        loop {
            let mut d = self.write();
            match &d.by_id {
                Some(i) if i.done() => return Ok(()),
                Some(_) => {}
                None if d.ids.count <= SMALL.0 && d.bytes <= SMALL.1 => {
                    d.by_id = Some(Box::new(d.build(log, d.id_def(), "", tick)?));
                    return Ok(());
                }
                None => {
                    let def = d.id_def();
                    d.by_id = Some(Box::new(Index { upto: 0, ..Index::new(def) }));
                    drop(d);
                    let r = self.fill(log, "_id_", |d, _| d.by_id.as_deref_mut(), tick);
                    if r.is_err() {
                        self.write().by_id = None;
                    }
                    return r;
                }
            }
            drop(d);
            tick()?;
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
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

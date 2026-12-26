//! The database: collections, their indexes, the catalog file, space reclaiming and recovery.
//!
//! Lock order: one collection's data, then the catalog, then the log's tail. No thread holds two collections at once. A
//! collection can be in use for long, so nobody waits for one with the catalog locked.
use crate::auth::{self, Cred, Mech};
use crate::bson::*;
use crate::btree::Tree;
use crate::collation::{self, Rule};
use crate::err::*;
use crate::index::*;
use crate::spec::Kind;
use crate::lock::{Lock, Reading, Writing};
use crate::log::{DEL, Log, PUT};
use crate::options::Options;
use crate::work;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

/// How long a network thread waits for a lock before the command moves to the pool.
const PATIENCE: Duration = Duration::from_millis(2);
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
    /// Is there more to a write here than storing the document: a validator, or measurements to arrange?
    pub choosy: AtomicBool,
    data: Lock<Data>,
    /// The finished indexes as the catalog stores them.
    defs: Mutex<Vec<Vec<u8>>>,
    pub drop: AtomicBool,
}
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
    first: u32,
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
            eprintln!("fatal: a change to a collection failed halfway; stopping, a restart recovers");
            std::process::abort()
        }
    }
}
/// Takes a lock for a command. A network thread may not wait long: there the command starts over in the pool. A pool thread
/// waits until the command is given up.
fn or_move<T>(got: impl Fn(Option<Duration>) -> Option<T>) -> Res<T> {
    if work::movable() {
        return got(Some(PATIENCE)).map_or_else(|| err(OFFLOAD, ""), Ok);
    }
    loop {
        if let Some(g) = got(Some(Duration::from_millis(100))) {
            return Ok(g);
        }
        work::look()?;
    }
}
impl Coll {
    fn new(id: u32, ns: &str, uuid: [u8; 16], options: Arc<Options>, data: Data) -> Coll {
        let choosy = AtomicBool::new(options.check.is_some() || options.series.is_some());
        let data = Data { rule: options.rule, loose: options.series.is_some(), clustered: options.clustered.clone(), ..data };
        let c = Coll {
            id,
            ns: ns.into(),
            uuid,
            capped: options.capped,
            rule: options.rule,
            series: options.series.is_some(),
            options: RwLock::new(options),
            choosy,
            data: Lock::new(data),
            defs: Mutex::default(),
            drop: AtomicBool::new(false),
        };
        c.note(&c.read());
        c
    }
    pub fn options(&self) -> Arc<Options> {
        self.options.read().unwrap().clone()
    }
    pub fn is_view(&self) -> bool {
        self.id == 0
    }
    /// Waits as long as it takes. Only for the pool and background threads.
    pub fn read(&self) -> Reading<'_, Data> {
        self.data.read(None).unwrap()
    }
    pub fn write(&self) -> Changing<'_> {
        Changing(self.data.write(None).unwrap())
    }
    /// For commands, wherever they run.
    pub fn look(&self) -> Res<Reading<'_, Data>> {
        or_move(|t| self.data.read(t))
    }
    pub fn change(&self) -> Res<Changing<'_>> {
        or_move(|t| self.data.write(t)).map(Changing)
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
        let mut options = Options::parse(opt_doc(e, "options"), ns)?;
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
    next: u32,
    secret: std::sync::OnceLock<[u8; 32]>,
}
impl Catalog {
    /// A key made anew in each process, for answers about users that do not exist.
    pub fn secret(&self) -> [u8; 32] {
        *self.secret.get_or_init(random_bytes)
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

pub struct Db {
    dir: PathBuf,
    pub log: Log,
    cat: Lock<Catalog>,
    /// Changes whenever the catalog does; lets threads keep their own collection lookups.
    pub version: AtomicU64,
    dropped: Mutex<Vec<Arc<Coll>>>,
    pub profiles: RwLock<HashMap<String, Profile>>,
    pub profiling: AtomicBool,
    pub started: std::time::Instant,
    pub cleaned: AtomicU64,
}

pub fn valid_db(db: &str) -> bool {
    !db.is_empty() && db.len() <= 63 && !db.contains(['/', '\\', '.', ' ', '"', '*', '<', '>', ':', '|', '?', '\0']) && (!db.contains('$') || db == "$external")
}
pub fn valid_ns(ns: &str) -> bool {
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    let system = name.starts_with("system.") && name != "system.profile";
    valid_db(db) && db != "$external" && !name.is_empty() && !name.starts_with('.') && !name.ends_with('.') && !name.contains(['$', '\0']) && !system && ns.len() <= 255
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
fn read_roles(d: &[u8]) -> Vec<(String, String)> {
    get(d, b"roles").iter().flat_map(|r| r.items()).filter_map(|r| Some((opt_str(r.v, "role")?.into(), opt_str(r.v, "db")?.into()))).collect()
}

impl Db {
    pub fn open(dir: &str) -> io::Result<Arc<Db>> {
        std::os::unix::fs::DirBuilderExt::mode(std::fs::DirBuilder::new().recursive(true), 0o700).create(dir)?;
        lock_dir(dir)?;
        let mut cat = Catalog { next: 1, ..Default::default() };
        let mut by_id: HashMap<u32, Arc<Coll>> = HashMap::new();
        let mut defs: Vec<(u32, Vec<Def>)> = vec![];
        let bad = |m: &str| io::Error::other(format!("catalog: {m}"));
        match std::fs::read(Path::new(dir).join("catalog")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if std::fs::read_dir(dir)?.flatten().any(|f| f.path().extension().is_some_and(|x| x == "seg")) {
                    return Err(bad("the catalog file is missing but data files exist"));
                }
            }
            Err(e) => return Err(e),
            Ok(b) => {
                if b.len() < 13 || hash_bytes(7, &b[8..]) != rd64(&b) || validate(&b[8..], 0).is_none() {
                    return Err(bad("the catalog file is damaged"));
                }
                let d = &b[8..];
                cat.next = opt_int(d, "next", 1) as u32;
                for c in get(d, b"colls").iter().flat_map(|c| c.items()) {
                    let (c2, v) = Coll::from_entry(c.v).map_err(|e| bad(&e.msg))?;
                    let (id, ns, c2) = (c2.id, c2.ns.clone(), Arc::new(c2));
                    defs.push((id, v));
                    by_id.insert(id, c2.clone());
                    cat.colls.insert(ns, c2);
                }
                cat.users = get(d, b"users").iter().flat_map(|u| u.items()).map(|u| User::from_entry(u.v)).collect::<Res<_>>().map_err(|e| bad(&e.msg))?;
                cat.roles = get(d, b"roles").iter().flat_map(|r| r.items()).map(|r| Role::from_entry(r.v)).collect::<Res<_>>().map_err(|e| bad(&e.msg))?;
            }
        }
        let log = {
            let mut open: HashMap<u32, Changing> = by_id.iter().map(|(id, c)| (*id, c.write())).collect();
            Log::open(dir, |log, off, r| {
                let Some(d) = open.get_mut(&r.coll) else {
                    // a dropped collection
                    return;
                };
                let at = match r.kind {
                    PUT => {
                        log.info(off).live.fetch_add(r.size as u32, Relaxed);
                        let hash = collation::under(d.rule, || get(r.data, b"_id").map_or(0, |e| e.hash()));
                        Some((hash, off))
                    }
                    _ => {
                        log.info(off).tomb.fetch_add(r.size as u32, Relaxed);
                        None
                    }
                };
                if let Some(old) = d.ids.recover(r.rid, at) {
                    log.dead(old);
                }
            })?
        };
        // Rebuild lookup tables and indexes, one collection per core at a time.
        let work = Mutex::new(defs);
        let fail = Mutex::new(None);
        std::thread::scope(|s| {
            for _ in 0..std::thread::available_parallelism().map_or(1, |n| n.get()) {
                s.spawn(|| {
                    loop {
                        let Some((id, defs)) = work.lock().unwrap().pop() else { return };
                        let mut d = by_id[&id].write();
                        let rule = d.rule;
                        collation::under(rule, || d.ids.recovered(&log));
                        d.bytes = d.ids.loc.iter().filter(|&&l| l != 0).map(|&l| log.rec((l & ((1 << 36) - 1)) << 3).data.len() as u64).sum();
                        for def in defs {
                            match d.build(&log, def, &by_id[&id].ns, &mut || Ok(())) {
                                Ok(i) => d.idx.push(i),
                                Err(e) => *fail.lock().unwrap() = Some(e.msg),
                            }
                        }
                        by_id[&id].note(&d);
                    }
                });
            }
        });
        if let Some(m) = fail.into_inner().unwrap() {
            return Err(io::Error::other(format!("rebuilding indexes: {m}")));
        }
        Ok(Arc::new(Db {
            dir: dir.into(),
            log,
            cat: Lock::new(cat),
            version: AtomicU64::new(1),
            dropped: Mutex::default(),
            profiles: RwLock::default(),
            profiling: AtomicBool::new(false),
            started: std::time::Instant::now(),
            cleaned: AtomicU64::new(0),
        }))
    }

    /// Writes the catalog to disk, replacing the old file in one step.
    pub fn save(&self, cat: &Catalog) -> Res<()> {
        let mut o = vec![0; 8];
        let d = o.begin();
        o.i64("next", cat.next as i64);
        let mut list = |key: &str, entries: &mut dyn Iterator<Item = Vec<u8>>| {
            let a = o.begin_el(ARRAY, key.as_bytes());
            entries.enumerate().for_each(|(i, e)| o.raw(DOC, &idx(i), &e));
            o.end(a);
        };
        list("colls", &mut cat.colls.values().map(|c| c.entry()));
        list("users", &mut cat.users.iter().map(User::entry));
        list("roles", &mut cat.roles.iter().map(Role::entry));
        o.end(d);
        // what cannot be read back must not replace what can
        if validate(&o[8..], 0).is_none() {
            return err(15, "these settings are nested too deeply to be stored");
        }
        let sum = hash_bytes(7, &o[8..]);
        o[..8].copy_from_slice(&sum.to_le_bytes());
        // The writes before this change first: a renamed collection must not come back from a power cut without its documents.
        self.log.sync();
        let tmp = self.dir.join("catalog.new");
        let mut f = std::os::unix::fs::OpenOptionsExt::mode(std::fs::File::options().write(true).create(true).truncate(true), 0o600).open(&tmp)?;
        io::Write::write_all(&mut f, &o)?;
        f.sync_all()?;
        std::fs::rename(&tmp, self.dir.join("catalog"))?;
        std::fs::File::open(&self.dir)?.sync_all()?;
        self.version.fetch_add(1, Release);
        Ok(())
    }

    /// The catalog, for commands.
    pub fn catalog(&self) -> Res<Reading<'_, Catalog>> {
        or_move(|t| self.cat.read(t))
    }
    pub fn change_catalog(&self) -> Writing<'_, Catalog> {
        self.cat.write(None).unwrap()
    }
    /// The collection of this name; asking for a view is an error.
    pub fn coll(&self, ns: &str) -> Res<Option<Arc<Coll>>> {
        match self.any(ns)? {
            Some(c) if c.is_view() => err(166, format!("Namespace {ns} is a view, not a collection")),
            c => Ok(c),
        }
    }
    /// The collection or view of this name.
    pub fn any(&self, ns: &str) -> Res<Option<Arc<Coll>>> {
        if ns.ends_with(".system.views") {
            return Ok(None); // its documents come from the catalog
        }
        // each thread keeps the collections it found until the catalog changes
        thread_local! {
            static SEEN: std::cell::RefCell<(u64, HashMap<String, Arc<Coll>>)> = std::cell::RefCell::default();
        }
        SEEN.with_borrow_mut(|(ver, map)| {
            let now = self.version.load(Acquire);
            if *ver != now {
                map.clear();
                *ver = now;
            }
            if let Some(c) = map.get(ns) {
                return Ok(Some(c.clone()));
            }
            let c = self.catalog()?.colls.get(ns).cloned();
            if let Some(c) = &c {
                map.insert(ns.into(), c.clone());
            }
            Ok(c)
        })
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
        if !valid_ns(ns) {
            return err(73, format!("Invalid namespace specified '{ns}'"));
        }
        if work::movable() {
            return err(OFFLOAD, ""); // this waits for the disk
        }
        let mut cat = self.change_catalog();
        if let Some(c) = cat.colls.get(ns) {
            return Ok(c.clone());
        }
        let mut uuid: [u8; 16] = random_bytes();
        uuid[6] = uuid[6] & 0x0F | 0x40;
        uuid[8] = uuid[8] & 0x3F | 0x80;
        // a view has no records, so it needs no number
        let id = if options.view.is_some() { 0 } else { cat.next };
        let c = Arc::new(Coll::new(id, ns, uuid, Arc::new(options), Data::default()));
        cat.next += (id != 0) as u32;
        cat.colls.insert(ns.into(), c.clone());
        // the first view of a database brings the collection that lists them
        let list = format!("{}.system.views", c.db_name());
        let listed = !c.is_view() || cat.colls.contains_key(&list);
        if !listed {
            let v = Coll::new(cat.next, &list, uuid.map(|b| b ^ 0x55), Default::default(), Data::default());
            cat.next += 1;
            cat.colls.insert(list.clone(), Arc::new(v));
        }
        // On disk before any document that names it.
        if let Err(e) = self.save(&cat) {
            cat.colls.remove(ns);
            if !listed {
                cat.colls.remove(&list);
            }
            return Err(e);
        }
        Ok(c)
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
        c.choosy.store(new.check.is_some() || new.series.is_some(), Release);
        *c.options.write().unwrap() = Arc::new(new);
        self.save(&cat).inspect_err(|_| {
            c.choosy.store(old.check.is_some() || old.series.is_some(), Release);
            *c.options.write().unwrap() = old;
        })
    }
    pub fn drop_coll(&self, ns: &str) -> Res<Option<usize>> {
        let mut cat = self.change_catalog();
        let Some(c) = cat.colls.remove(ns) else { return Ok(None) };
        let mut views = vec![];
        if c.name() == "system.views" {
            let all: Vec<String> = cat.colls.values().filter(|v| v.is_view() && v.db_name() == c.db_name()).map(|v| v.ns.clone()).collect();
            views.extend(all.iter().filter_map(|n| cat.colls.remove(n)));
        }
        if let Err(e) = self.save(&cat) {
            cat.colls.insert(ns.into(), c);
            cat.colls.extend(views.into_iter().map(|v| (v.ns.clone(), v)));
            return Err(e);
        }
        let n = c.defs.lock().unwrap().len() + !(c.is_view() || c.series || c.options().clustered.is_some()) as usize;
        self.discard(c);
        Ok(Some(n))
    }
    pub fn drop_db(&self, db: &str) -> Res<bool> {
        let mut cat = self.change_catalog();
        let pre = format!("{db}.");
        let names: Vec<String> = cat.colls.keys().filter(|k| k.starts_with(&pre)).cloned().collect();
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
            if !valid_ns(n) {
                return err(20, format!("error with {what} namespace: Invalid namespace: {n}"));
            }
        }
        if from == to {
            return err(20, "Can't rename a collection to itself");
        }
        loop {
            let Some(c) = self.catalog()?.colls.get(from).cloned() else { return err(NS_NOT_FOUND, format!("Source collection {from} does not exist")) };
            if c.is_view() {
                return err(166, format!("Namespace {from} is a view, not a collection"));
            }
            let mut d = c.write();
            if !c.drop.load(Acquire) {
                return self.move_to(&c, &mut d, to, c.options(), replace);
            }
        }
    }
    /// Gives a collection new limits. Without `indexes` it loses all but the one on _id.
    pub fn limit(&self, c: &Coll, capped: (i64, i64), indexes: bool) -> Res<()> {
        let mut d = c.write();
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
        let here = cat.colls.remove(&c.ns);
        let old = cat.colls.remove(to);
        let new = Arc::new(Coll::new(c.id, to, c.uuid, options, std::mem::take(d)));
        cat.colls.insert(to.into(), new.clone());
        if let Err(e) = self.save(&cat) {
            cat.colls.remove(to);
            cat.colls.extend(old.map(|o| (to.to_string(), o)));
            cat.colls.extend(here.map(|h| (c.ns.clone(), h)));
            std::mem::swap(d, &mut new.write());
            return Err(e);
        }
        c.drop.store(true, Release);
        if let Some(o) = old {
            self.discard(o);
        }
        Ok(())
    }
    fn discard(&self, c: Arc<Coll>) {
        c.drop.store(true, Release);
        self.dropped.lock().unwrap().push(c);
    }

    // ---- space ----

    /// Accounts for dropped collections, then rewrites the emptiest segments while a third of the space is dead.
    pub fn tidy(&self) -> Res<()> {
        for c in std::mem::take(&mut *self.dropped.lock().unwrap()) {
            let d = std::mem::take(&mut *c.write());
            for rid in 0..d.ids.loc.len() as u32 {
                if let Some(off) = d.ids.off(rid) {
                    self.log.dead(off);
                }
            }
        }
        while let Some(slot) = self.victim() {
            if !self.clean(slot)? {
                break;
            }
        }
        Ok(())
    }
    fn victim(&self) -> Option<usize> {
        let active = self.log.active_slot();
        let (used, live) = self.log.usage();
        let mut best: Option<(f64, usize)> = None;
        let mut oldest = (u64::MAX, 0);
        for (i, s) in self.log.segs.iter().enumerate() {
            let q = s.seq.load(Relaxed);
            if q != 0 && q < oldest.0 {
                oldest = (q, i);
            }
        }
        for (i, s) in self.log.segs.iter().enumerate() {
            if i == active || s.seq.load(Acquire) == 0 {
                continue;
            }
            let u = s.used.load(Relaxed) as f64;
            let keep = s.live.load(Relaxed) as f64 + if i == oldest.1 { 0.0 } else { s.tomb.load(Relaxed) as f64 };
            let f = keep / u;
            if best.is_none_or(|b| f < b.0) {
                best = Some((f, i));
            }
        }
        let dead = used.saturating_sub(live);
        // entirely dead segments go at once; the rest only when it is worth the copying, or the disk is filling up
        best.filter(|b| b.0 < 0.001 || b.0 < 0.9 && dead > crate::log::SEG / 2 && (dead * 3 > used || self.log.tight())).map(|b| b.1)
    }
    /// Copies what is still in use to the end of the log and deletes the segment.
    fn clean(&self, slot: usize) -> Res<bool> {
        let by_id: HashMap<u32, Arc<Coll>> = self.cat.read(None).unwrap().colls.values().map(|c| (c.id, c.clone())).collect();
        let my_seq = self.log.segs[slot].seq.load(Relaxed);
        let oldest = self.log.segs.iter().all(|s| s.seq.load(Relaxed) == 0 || s.seq.load(Relaxed) >= my_seq);
        let end = self.log.end(slot);
        let mut off = Log::first(slot);
        while off < end {
            let r = self.log.rec(off);
            let coll = r.coll;
            let Some(c) = by_id.get(&coll) else {
                off += r.size;
                continue;
            };
            // a run of records of one collection per lock
            let mut d = c.write();
            for _ in 0..64 {
                if off >= end {
                    break;
                }
                let r = self.log.rec(off);
                if r.coll != coll {
                    break;
                }
                if r.kind == PUT && d.ids.off(r.rid) == Some(off) {
                    let to = self.log.keep(PUT, coll, r.rid, r.data)?;
                    d.ids.moved(r.rid, to);
                    self.log.dead(off);
                }
                if r.kind == DEL && !oldest && d.ids.off(r.rid).is_none() && !c.drop.load(Acquire) {
                    self.log.keep(DEL, coll, r.rid, r.data)?;
                }
                off += r.size;
            }
        }
        // Collections created or renamed since the list was made cannot have records here: their ids are newer, or
        // the same id under a new name.
        if self.log.segs[slot].live.load(Acquire) != 0 {
            return Ok(false); // something was renamed or dropped meanwhile; the next round takes it
        }
        self.log.sync();
        self.log.release(slot)?;
        self.cleaned.fetch_add(1, Relaxed);
        Ok(true)
    }
}
fn lock_dir(dir: &str) -> io::Result<()> {
    let f = std::fs::File::options().write(true).create(true).truncate(false).open(Path::new(dir).join("lock"))?;
    f.try_lock().map_err(|_| io::Error::other("another server is using this directory"))?;
    std::mem::forget(f); // held until the process ends
    Ok(())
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

impl Data {
    /// The indexes that hold (or should hold) this record.
    fn trees(&mut self, rid: u32) -> impl Iterator<Item = &mut Index> {
        self.idx.iter_mut().chain(self.by_id.iter_mut().map(|b| &mut **b)).filter(move |i| rid < i.upto)
    }
    /// Indexes queries may use.
    pub fn ready(&self) -> impl Iterator<Item = &Index> {
        self.idx.iter().filter(|i| i.done())
    }
    pub fn doc<'a>(&self, log: &'a Log, rid: u32) -> Option<&'a [u8]> {
        self.ids.off(rid).map(|o| log.rec(o).data)
    }
    /// Compares _ids the way this collection does.
    fn by_rule<T>(&self, f: impl FnOnce() -> T) -> T {
        if collation::same(self.rule, collation::current()) { f() } else { collation::under(self.rule, f) }
    }
    fn id_def(&self) -> Def {
        Def { unique: !self.loose, rule: self.rule, ..id_def() }
    }
    /// The document with this _id.
    pub fn find_id(&self, log: &Log, id: &El) -> Option<u32> {
        self.by_rule(|| self.ids.find(log, id, id.hash()))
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
    /// The last look at a document before it is stored.
    fn storable(doc: &[u8]) -> Res<()> {
        if doc.len() > MAX_DOC + 16384 {
            return err(10334, format!("BSONObj size: {} is invalid. Size must be between 0 and 16793600(16MB)", doc.len()));
        }
        if too_deep(doc) {
            return err(15, "the document is nested too deeply to be stored");
        }
        work::check()?; // a filter that gave up may have led here
        work::pin();
        Ok(())
    }
    /// Stores a new document, which must have an _id.
    pub fn insert(&mut self, log: &Log, c: &Coll, doc: &[u8]) -> Res<u32> {
        let id = get(doc, b"_id").unwrap();
        let hash = self.by_rule(|| id.hash());
        if !self.loose && self.find_id(log, &id).is_some() {
            let mut e = dup(&c.ns, &self.id_def(), doc, b"");
            if self.clustered.is_some() {
                e.msg = e.msg.replacen(" index: _id_", "", 1) + " found value: {}";
                e.extra.doc("foundValue", EMPTY);
            }
            return Err(e);
        }
        let rid = self.ids.next_rid();
        if rid == NO_RID {
            return err(1, "the collection has reached 4 billion documents");
        }
        let mut keys = Vec::with_capacity(self.idx.len() + 1);
        for i in self.trees(rid) {
            let k = i.keys(doc)?;
            Self::check_unique(i, &k, rid, &c.ns, doc)?;
            keys.push(k);
        }
        if self.clustered.is_some() && id.v.len() > 8 << 20 {
            return err(5894900, format!("Size of RecordId ({}) is above limit of 8388608 bytes", id.v.len()));
        }
        Self::storable(doc)?;
        let off = log.put(PUT, c.id, rid, doc)?;
        self.busy = true;
        self.ids.add(rid, hash, off);
        for (i, k) in self.trees(rid).zip(keys) {
            i.put(k, rid);
        }
        self.busy = false;
        self.bytes += doc.len() as u64;
        self.ver += 1;
        self.trim(log, c)?;
        Ok(rid)
    }
    /// Takes the oldest documents out of a capped collection until it is within its limits.
    pub fn trim(&mut self, log: &Log, c: &Coll) -> Res<()> {
        if let Some((size, max)) = c.capped {
            while self.ids.count > 1 && (self.bytes as i64 > size || max > 0 && self.ids.count as i64 > max) {
                while self.ids.off(self.first).is_none() {
                    self.first = if self.first as usize >= self.ids.loc.len() { 0 } else { self.first + 1 };
                }
                self.remove(log, c, self.first)?;
            }
        }
        Ok(())
    }
    /// Swaps a document for its new version (same _id).
    pub fn replace(&mut self, log: &Log, c: &Coll, rid: u32, doc: &[u8]) -> Res<()> {
        let old_off = self.ids.off(rid).unwrap();
        let old = log.rec(old_off).data;
        let mut change = vec![];
        for (n, i) in self.trees(rid).enumerate() {
            // untouched fields mean untouched keys
            if i.def.partial.is_none()
                && matches!(i.def.kind, Kind::Plain | Kind::Hashed)
                && i.def.key.iter().all(|(p, _)| {
                    let f = |d| get(d, &p.segs[0]).map(|e| (e.t, e.v));
                    f(old) == f(doc)
                })
            {
                continue;
            }
            let (a, b) = (i.keys(old)?, i.keys(doc)?);
            if a.v == b.v {
                i.note(&b);
                continue;
            }
            Self::check_unique(i, &b, rid, &c.ns, doc)?;
            change.push((n, a, b));
        }
        Self::storable(doc)?;
        let off = log.put(PUT, c.id, rid, doc)?;
        self.busy = true;
        self.ids.moved(rid, off);
        let mut change = change.into_iter().peekable();
        for (n, i) in self.trees(rid).enumerate() {
            let Some((_, a, b)) = change.next_if(|x| x.0 == n) else { continue };
            i.note(&b);
            let full = |k: &Vec<u8>| [&k[..], &rid.to_be_bytes()].concat();
            for k in a.v.iter().filter(|k| b.v.binary_search(k).is_err()) {
                i.tree.remove(&full(k));
            }
            for k in b.v.iter().filter(|k| a.v.binary_search(k).is_err()) {
                i.tree.insert(&full(k));
            }
        }
        self.busy = false;
        self.bytes = self.bytes + doc.len() as u64 - old.len() as u64;
        self.ver += 1;
        log.dead(old_off);
        Ok(())
    }
    pub fn remove(&mut self, log: &Log, c: &Coll, rid: u32) -> Res<()> {
        let off = self.ids.off(rid).unwrap();
        let old = log.rec(off).data;
        let keys = self.trees(rid).map(|i| i.keys(old)).collect::<Res<Vec<_>>>()?;
        work::check()?;
        work::pin();
        log.put(DEL, c.id, rid, &[])?;
        self.busy = true;
        for (i, k) in self.trees(rid).zip(keys) {
            for mut k in k.v {
                k.extend_from_slice(&rid.to_be_bytes());
                i.tree.remove(&k);
            }
        }
        self.bytes -= old.len() as u64;
        let hash = self.by_rule(|| get(old, b"_id").map_or(0, |e| e.hash()));
        self.ids.remove(rid, hash);
        self.busy = false;
        if self.ids.count == 0 {
            // an empty index can forget what it once held
            for i in self.trees(0) {
                let def = std::mem::replace(&mut i.def, id_def());
                let (uses, since, upto) = (i.uses.load(Relaxed), i.since, i.upto);
                *i = Index { uses: AtomicU64::new(uses), since, upto, ..Index::new(def) };
            }
        }
        self.ver += 1;
        log.dead(off);
        Ok(())
    }
    /// Builds an index over the documents there are. `tick` can stop it.
    pub fn build(&self, log: &Log, def: Def, ns: &str, tick: &mut dyn FnMut() -> Res<()>) -> Res<Index> {
        let mut ix = Index::new(def);
        // keys back to back in one buffer, then an order over them
        let mut buf: Vec<u8> = Vec::new();
        let mut at: Vec<(u64, u32, u32)> = Vec::with_capacity(self.ids.count); // first 8 bytes, start / 4, length
        for rid in 0..self.ids.loc.len() as u32 {
            if rid % 4096 == 0 {
                tick()?;
            }
            let Some(doc) = self.doc(log, rid) else { continue };
            let k = ix.keys(doc)?;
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
}
/// Finds the index being built again after the lock was let go.
type Pick = for<'a> fn(&'a mut Data, &str) -> Option<&'a mut Index>;
impl Coll {
    /// Fills an index that is already in place, a few records per lock, while reads and writes go on.
    fn fill(&self, log: &Log, name: &str, pick: Pick, tick: &mut dyn FnMut() -> Res<()>) -> Res<()> {
        loop {
            let mut d = self.write();
            let end = d.ids.loc.len() as u32;
            let gone = || err(27, format!("index {name} was dropped while it was built"));
            let Some(i) = pick(&mut d, name) else { return gone() };
            let from = i.upto;
            let def = std::mem::replace(&mut i.def, id_def());
            let to = end.min(from + 1024);
            let mut keys = vec![];
            let mut r = Ok(());
            for rid in from..to {
                if let Some(off) = d.ids.off(rid + 8) {
                    log.soon(off);
                }
                let Some(doc) = d.doc(log, rid) else { continue };
                match def.keys(doc) {
                    Ok(k) => keys.push((rid, k)),
                    Err(e) => {
                        r = Err(e);
                        break;
                    }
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
        }
    }
    /// Adds an index, unless it is there already (false). `compare` says whether an existing one is the same (true) or clashes (an error).
    pub fn build_index(&self, log: &Log, def: Def, compare: fn(&Def, &Def) -> Res<bool>, tick: &mut dyn FnMut() -> Res<()>) -> Res<bool> {
        let name = def.name.clone();
        loop {
            let mut d = self.write();
            if self.drop.load(Acquire) {
                return err(crate::exec::MOVED, "");
            }
            let mut wait = false;
            for i in &d.idx {
                if compare(&i.def, &def)? {
                    if i.done() {
                        return Ok(false);
                    }
                    wait = true; // someone else is building it
                }
            }
            if !wait {
                if d.ids.count <= 2000 {
                    let i = d.build(log, def, &self.ns, tick)?;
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
        let r = self.fill(log, &name, pick, tick);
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
                None if d.ids.count <= 2000 => {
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

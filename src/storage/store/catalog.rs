//! The catalog's file, what a change of the catalog writes to the log, and what is read back from them.
use super::files::{sealed, write_doc};
use super::{Coll, Db};
use crate::base::err::*;
use crate::base::fail;
use crate::base::lock::Writing;
use crate::base::waits;
use crate::storage::gate;
use crate::storage::log::{LOCAL, MOST, NOTE, RESTORE, rec_size};
use crate::storage::oplog;
use crate::storage::people::{self, Change, Entries, Listed, Role, User};
use crate::types::bson::*;
use crate::types::bson::doc;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// The catalog as its file and the log describe it, before anything is made of it.
#[derive(Default)]
pub(super) struct Stored {
    pub(super) next: u32,
    pub(super) next_local: u32,
    /// The file says both of these.
    pub(super) counts: bool,
    /// Everything up to this optime is in here.
    pub(super) ts: u64,
    /// The file does not say so. Servers before 0.1.71 left it out when they ran without --replSet, and what they changed then is in
    /// no note: whatever the log has to say of users and collections is older.
    pub(super) undated: bool,
    pub(super) colls: BTreeMap<u32, Vec<u8>>,
    pub(super) users: Entries<User>,
    pub(super) roles: Entries<Role>,
}
impl Stored {
    pub(super) fn read(path: &Path) -> io::Result<Stored> {
        let b = std::fs::read(path)?;
        let Some(d) = sealed(&b) else { return Err(io::Error::other(format!("catalog: the catalog file is damaged. {RESTORE}"))) };
        let mut s = Stored { next: 1, next_local: LOCAL | 1, ..Default::default() };
        s.ts = opt_int(d, "ts", 0) as u64;
        s.undated = get(d, b"ts").is_none();
        s.counts = get(d, b"next").is_some() && get(d, b"nextLocal").is_some();
        s.apply(d);
        Ok(s)
    }
    /// A note from after this moment tells something new.
    pub(super) fn base(&self) -> u64 {
        if self.undated { u64::MAX } else { self.ts }
    }
    /// Takes in a whole catalog, or what one change made of it.
    pub(super) fn apply(&mut self, d: &[u8]) {
        let list = |k: &[u8]| get(d, k).filter(|e| e.t == ARRAY).map(|e| iter(e.v).map(|x| x.v.to_vec()).collect::<Vec<_>>());
        self.next = self.next.max(opt_int(d, "next", 1) as u32);
        self.next_local = self.next_local.max(opt_int(d, "nextLocal", 0) as u32);
        for c in list(b"colls").into_iter().flatten() {
            let id = opt_int(&c, "id", 0) as u32;
            // the numbers that come next have been left out too, and no two collections may have the same
            let next = if id & LOCAL == 0 { &mut self.next } else { &mut self.next_local };
            *next = (*next).max(id.saturating_add(1));
            self.colls.insert(id, c);
        }
        for id in get(d, b"drop").iter().flat_map(|a| a.items()) {
            self.colls.remove(&(id.as_i64().unwrap_or(0) as u32));
        }
        if let Some(l) = list(b"users") {
            self.users = Entries::new(l.into_iter());
        }
        if let Some(l) = list(b"roles") {
            self.roles = Entries::new(l.into_iter());
        }
        self.users.apply(d);
        self.roles.apply(d);
    }
}

#[derive(Default)]
pub(super) struct Saved {
    pub(super) colls: HashMap<u32, (u64, Arc<Named>)>,
    pub(super) users: Vec<Arc<User>>,
    pub(super) roles: Vec<Arc<Role>>,
}
/// A record has all users and roles as long as they take no more than this: it is small then, and older versions can read the data. Else it says
/// which have changed.
const FEW: usize = if cfg!(feature = "tiny-segments") { 4 << 10 } else { 256 << 10 };
/// What the oplog and change streams have to know of a collection that may be gone.
pub struct Named {
    pub ns: String,
    pub uuid: [u8; 16],
    /// A time series, of which change streams do not tell.
    pub series: bool,
    /// The last optime at which it was called that, or 0: it still is.
    ended: AtomicU64,
}
impl Named {
    fn new(ns: &str, uuid: [u8; 16], series: bool, ended: u64) -> Arc<Named> {
        Arc::new(Named { ns: ns.into(), uuid, series, ended: ended.into() })
    }
    /// Was it still called that at an optime?
    pub fn holds(&self, ts: u64) -> bool {
        let end = self.ended.load(Acquire);
        end == 0 || ts <= end
    }
}
pub(super) type Past = HashMap<u32, Vec<(u64, Arc<Named>)>>;
/// Remembers the names that a change of the catalog ended.
pub(super) fn ended(past: &mut Past, note: &[u8], ts: u64) -> bool {
    let mut any = false;
    for e in get(note, b"was").iter().flat_map(|e| e.items()) {
        let uuid = get(e.v, b"uuid").and_then(|u| uuid_in(&u)).unwrap_or([0; 16]);
        let n = Named::new(opt_str(e.v, "ns").unwrap_or(""), uuid, opt_bool(e.v, "series", false), ts);
        past.entry(opt_int(e.v, "id", 0) as u32).or_default().push((ts, n));
        any = true;
    }
    any
}
/// What ended() reads, of all that is known.
fn past_doc(past: &Past) -> Vec<u8> {
    let entries = past.iter().flat_map(|(id, all)| {
        all.iter().map(|(ts, n)| {
            doc(|o| {
                o.i64("id", *id as i64);
                o.i64("ts", *ts as i64);
                o.str("ns", &n.ns);
                o.bin("uuid", 4, &n.uuid);
                o.bool("series", n.series);
            })
        })
    });
    doc(|o| put_list(o, "was", entries))
}
pub(super) fn past_of(d: &[u8]) -> Past {
    let mut past = Past::new();
    for e in get(d, b"was").iter().flat_map(|e| e.items()) {
        ended(&mut past, &doc(|o| put_list(o, "was", [e.v.to_vec()].into_iter())), opt_int(e.v, "ts", 0) as u64);
    }
    past
}
/// Writes into a record what has become of a list. False: nothing.
fn put_change<T: Listed>(o: &mut Vec<u8>, key: &str, old: &[Arc<T>], new: &[Arc<T>], some: bool, size: usize) -> bool {
    let c = Change::between(old, new);
    if c.is_none() {
        return false;
    }
    let put: Vec<Vec<u8>> = c.put.iter().map(|x| x.bytes()).collect();
    if some && size + put.iter().map(Vec::len).sum::<usize>() > FEW {
        c.write(o, &put);
    } else {
        put_list(o, key, new.iter().map(|x| x.bytes()));
    }
    true
}
fn same<T>(a: &[Arc<T>], b: &[Arc<T>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| Arc::ptr_eq(a, b))
}
impl Db {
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
    /// Has the users and roles that the config servers have, on a router. They are not stored.
    pub fn set_people(&self, users: Vec<User>, roles: Vec<Role>) {
        let mut cat = self.change_catalog();
        (cat.users, cat.roles) = (users.into_iter().map(Arc::new).collect(), roles.into_iter().map(Arc::new).collect());
        self.version.fetch_add(1, Release);
    }
    pub fn export_past(&self) -> Vec<u8> {
        past_doc(&self.past.lock().unwrap())
    }
    /// Lets everyone find what a finished change to the catalog has left. The caller has it locked.
    pub(super) fn show(&self, cat: &Catalog) {
        let version = self.version.load(Acquire);
        let mut s = self.shown.lock().unwrap();
        if s.version == version {
            return; // nothing was changed
        }
        if s.version == 0 || !same(&s.users, &cat.users) || !same(&s.roles, &cat.roles) {
            self.people.store(version, Release);
            (s.users, s.roles) = (cat.users.clone(), cat.roles.clone());
        }
        (s.version, s.colls) = (version, cat.colls.values().cloned().collect());
    }
    /// A collection as the last finished change to the catalog left it. None: ask the catalog.
    pub(super) fn shown(&self, ns: &str, version: u64) -> Option<Arc<Coll>> {
        let s = self.shown.lock().unwrap();
        let i = s.colls.binary_search_by(|c| c.ns.as_str().cmp(ns)).ok().filter(|_| s.version == version)?;
        Some(s.colls[i].clone()).filter(|c| !c.is_dropped())
    }
    /// What differs between a catalog and the last one asked about, as Stored::apply takes it. None: nothing other members care for.
    pub(super) fn changed(&self, cat: &Catalog, all: bool) -> Option<Vec<u8>> {
        if !self.log.replicated() {
            return None;
        }
        let mut last = self.saved.lock().unwrap();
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
            now.insert(c.id, (h, n.unwrap_or_else(|| Named::new(&c.ns, c.uuid, c.series, 0))));
        }
        let was = last.colls.iter().filter(|(id, x)| now.get(id).is_none_or(|n| n.1.ns != x.1.ns));
        let was = V::array(was.map(|(id, x)| {
            V::own(DOC, doc(|o| {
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
        let (some, size) = (self.log.named(), self.listed.load(Relaxed));
        any |= put_change(&mut o, "users", &last.users, &cat.users, some, size);
        any |= put_change(&mut o, "roles", &last.roles, &cat.roles, some, size);
        o.raw(ARRAY, b"drop", &V::array(gone).b);
        o.raw(ARRAY, b"was", &was.b);
        o.end(d);
        if all {
            self.series.lock().unwrap().extend(now.values().filter(|c| c.1.series).map(|c| c.1.uuid));
            *last = Saved { colls: now, users: cat.users.clone(), roles: cat.roles.clone() };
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
                return err(OVERFLOW, "these settings are nested too deeply to be stored");
            }
            if note.len() > MOST {
                return err(BSON_OBJECT_TOO_LARGE, format!("this change takes {} MB in the change log, where one change can have {} MB", note.len() >> 20, MOST >> 20));
            }
            let mut notes: Vec<Vec<u8>> = said.into_iter().map(|c| oplog::catalog_note(&[c], EMPTY)).collect();
            notes.push(note);
            ts = if notes.len() == 1 {
                self.log.put(NOTE, 0, 0, &notes[0])?.ts
            } else {
                let mut g = self.log.group(notes.iter().map(|n| rec_size(n.len() + 24)).sum(), notes.len() as u32, notes.iter().all(|n| oplog::only_drops(n)))?;
                notes.iter().enumerate().for_each(|(i, n)| _ = g.put(NOTE, 0, 0, n, i as u32, oplog::COMMAND as u32, &[], i + 1 == notes.len()));
                g.last
            };
            self.noted(cat, &notes[notes.len() - 1], ts);
        }
        match self.store(cat, ts) {
            Err(e) if said_so => {
                // it is in the log, from where a restart takes it: until the file is written the cleaner leaves it there
                self.behind.store(true, Release);
                eprintln!("the catalog's file is out of date: {}", e.in_log());
                self.version.fetch_add(1, Release);
                Ok(())
            }
            r => r,
        }
    }
    /// What the log is to say about the change made to the catalog.
    pub(super) fn note_of(&self, cat: &Catalog, said: Vec<oplog::Command>) -> Option<Vec<u8>> {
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
    /// The log has the change now. What it says is taken from the note and not from the catalog: another command may have built an
    /// index meanwhile, for which nothing is locked but its collection. If that counted as told, no note would ever tell of it.
    pub(super) fn noted(&self, cat: &Catalog, note: &[u8], ts: u64) {
        let mut past = self.past.lock().unwrap(); // until all of it is known: whoever asks for a name finds the one before or the one after
        ended(&mut past, note, ts);
        let mut last = self.saved.lock().unwrap();
        for e in get(note, b"was").iter().flat_map(|a| a.items()) {
            if let Some(c) = last.colls.get(&(opt_int(e.v, "id", 0) as u32)) {
                c.1.ended.store(ts, Release); // for those who remember it
            }
        }
        for e in get(note, b"colls").iter().flat_map(|a| a.items()) {
            let (id, ns) = (opt_int(e.v, "id", 0) as u32, opt_str(e.v, "ns").unwrap_or(""));
            let n = last.colls.get(&id).map(|x| &x.1).filter(|n| n.ns == ns).cloned();
            let n = n.unwrap_or_else(|| {
                let series = Coll::from_entry(e.v).is_ok_and(|c| c.0.series);
                Named::new(ns, get(e.v, b"uuid").and_then(|u| uuid_in(&u)).unwrap_or([0; 16]), series, 0)
            });
            if n.series {
                self.series.lock().unwrap().insert(n.uuid);
            }
            last.colls.insert(id, (hash_bytes(1, e.v), n));
        }
        for id in get(note, b"drop").iter().flat_map(|a| a.items()) {
            last.colls.remove(&(id.as_i64().unwrap_or(0) as u32));
        }
        // (these change only with the catalog locked)
        if people::tells_some(note) || get(note, b"users").is_some() || get(note, b"roles").is_some() {
            (last.users, last.roles) = (cat.users.clone(), cat.roles.clone());
        }
    }
    /// What a collection was called at an optime, and whether it still is. None: it has been gone for too long.
    pub fn named(&self, id: u32, ts: u64) -> Option<(Arc<Named>, bool)> {
        let look = || {
            let past = self.past.lock().unwrap();
            if let Some(n) = past.get(&id).and_then(|v| v.iter().find(|n| n.0 >= ts)) {
                return Some((n.1.clone(), false));
            }
            self.saved.lock().unwrap().colls.get(&id).map(|c| (c.1.clone(), true))
        };
        // The catalog stays locked while its file is written, which who reads the log must not wait for each time. But a transaction
        // may just have made the collection: that is known once it has let go of the catalog.
        look().or_else(|| {
            let _cat = self.cat.read(None).unwrap();
            look()
        })
    }
    /// Forgets the names that ended before all that the log still has.
    pub(super) fn forget_names(&self, floor: u64) {
        let mut past = self.past.lock().unwrap();
        past.retain(|_, v| {
            v.retain(|n| n.0 > floor);
            !v.is_empty()
        });
        let last = self.saved.lock().unwrap();
        *self.series.lock().unwrap() = past.values().flatten().map(|n| &n.1).chain(last.colls.values().map(|c| &c.1)).filter(|n| n.series).map(|n| n.uuid).collect();
    }
    /// Is this a time series, or was it one?
    pub fn is_series(&self, uuid: &[u8]) -> bool {
        self.series.lock().unwrap().contains(uuid)
    }
    /// The whole catalog for a member that begins with a copy of this one's data, and the optime of the newest change in it.
    pub fn export(&self) -> Res<(Vec<u8>, crate::storage::log::Stamp)> {
        let cat = self.catalog()?; // whoever changes it writes to the log with it locked
        let o = doc(|o| {
            o.i64("next", cat.next as i64);
            put_list(o, "colls", cat.colls.values().filter(|c| !c.local()).map(|c| c.entry()));
            put_list(o, "users", cat.users.iter().map(|u| u.entry()));
            put_list(o, "roles", cat.roles.iter().map(|r| r.entry()));
        });
        Ok((o, self.log.last()))
    }
    /// Makes a catalog from export() the one that the next start begins with.
    pub fn import(&self, d: &[u8], ts: u64) -> io::Result<()> {
        let o = doc(|o| {
            iter(d).for_each(|e| o.el(&e));
            o.i64("ts", ts as i64);
        });
        self.dated.store(0, Release);
        write_doc(&self.dir.join("catalog"), &o)
    }
    /// Writes the catalog's file after the log has the change.
    pub fn checkpoint(&self, cat: &Catalog, note: &[u8], ts: u64) {
        self.noted(cat, note, ts);
        if let Err(e) = self.store(cat, ts) {
            // a restart takes it from the log, where the cleaner leaves it until the file is written
            self.behind.store(true, Release);
            eprintln!("the catalog's file is out of date: {}", e.in_log());
            self.version.fetch_add(1, Release);
        }
    }
    /// Writes the catalog's file, replacing the old one in one step. It holds every change up to `ts`, and without --replSet all that a
    /// member has written here before: the notes of those days must not undo what is changed now.
    pub fn store(&self, cat: &Catalog, ts: u64) -> Res<()> {
        let _work = waits::work(waits::Work::Catalog);
        let ts = if self.log.replicated() { ts } else { ts.max(self.filed.load(Acquire)).max(self.log.last().ts) };
        let (mut filed, mut listed) = (Vec::with_capacity(cat.colls.len()), 0);
        let o = doc(|o| {
            o.i64("next", cat.next as i64);
            o.i64("nextLocal", cat.next_local as i64);
            o.i64("ts", ts as i64);
            let entries = cat.colls.values().map(|c| {
                let e = c.entry();
                filed.push(hash_bytes(1, &e) | 1);
                e
            });
            put_list(o, "colls", entries);
            let before = o.len();
            put_list(o, "users", cat.users.iter().map(|u| u.entry()));
            put_list(o, "roles", cat.roles.iter().map(|r| r.entry()));
            listed = o.len() - before;
        });
        // what cannot be read back must not replace what can
        if validate(&o).is_err() {
            return err(OVERFLOW, "these settings are nested too deeply to be stored");
        }
        // The writes before this change first: a renamed collection must not come back from a power cut without its documents.
        self.log.sync();
        fail::check()?;
        let file = self.dir.join("catalog");
        let old = || match self.dated.load(Acquire) {
            0 => Stored::read(&file).ok().map(|s| s.ts), // (that takes long when there are many users)
            t => Some(t).filter(|_| file.exists()),
        };
        if self.log.replicated()
            && let Some(old) = old()
        {
            // a rollback may need it
            let keep = self.dir.join(format!("catalog-{old:016x}"));
            if old < ts && !keep.exists() {
                std::fs::hard_link(&file, keep)?;
            }
        }
        write_doc(&file, &o)?;
        self.dated.store(ts, Release);
        if !self.log.replicated() {
            // Room for the next one: a collection can be dropped on a full disk then. (A set's log has the change, which will do.)
            _ = crate::base::sys::private_to_write(&self.dir.join("catalog.new")).and_then(|mut f| io::Write::write_all(&mut f, &vec![0; o.len() + 8]));
        }
        cat.colls.values().zip(filed).for_each(|(c, h)| c.filed.store(h, Release));
        self.filed.store(ts, Release);
        self.listed.store(listed, Relaxed);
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

}

#[derive(Default)]
pub struct Catalog {
    pub colls: BTreeMap<String, Arc<Coll>>,
    pub users: Vec<Arc<User>>,
    pub roles: Vec<Arc<Role>>,
    pub next: u32,
    /// The next id for a collection that is not replicated.
    pub(super) next_local: u32,
    pub(super) secret: std::sync::OnceLock<[u8; 32]>,
}
impl Catalog {
    /// A key for answers about users that do not exist. Such an answer has to stay the same for as long as one about a user does, after
    /// another start and on all members too: so it comes from the random id of the oldest user. Without any there is nobody to tell apart.
    pub fn secret(&self) -> [u8; 32] {
        match self.users.first() {
            Some(u) => std::array::from_fn(|i| u.id.get(i).copied().unwrap_or(0)),
            None => *self.secret.get_or_init(random_bytes),
        }
    }
    /// Refuses the name of a collection whose database would be new, but for another one spelled with other capitals.
    pub(super) fn other_case(&self, ns: &str) -> Res<()> {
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
pub(super) struct Shown {
    /// Nobody may use it when the catalog's version is another one.
    pub(super) version: u64,
    /// In the order of their names.
    pub(super) colls: Vec<Arc<Coll>>,
    pub(super) users: Vec<Arc<User>>,
    pub(super) roles: Vec<Arc<Role>>,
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
/// Adds a list of documents.
pub fn put_list(o: &mut Vec<u8>, key: &str, entries: impl Iterator<Item = Vec<u8>>) {
    let a = o.begin_el(ARRAY, key.as_bytes());
    entries.enumerate().for_each(|(i, e)| o.raw(DOC, &idx(i), &e));
    o.end(a);
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

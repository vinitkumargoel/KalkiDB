//! The keys that agents and programs show instead of a password. Whoever has one is a user of the database "$external" with a role of its
//! own, so that the rights hold for it as for everybody else, and both are copied to other members like those of anyone. What rights can't
//! say, such as when a key ends, is kept in the user's customData.
use super::run::{ask, ask_surely};
use super::web_server::lock;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::commands::auth;
use crate::commands::cmd::{Server, Session};
use crate::storage::people::User;
use crate::storage::store::Catalog;
use crate::types::bson::*;
use aws_lc_rs::{constant_time, digest};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Condvar, LazyLock, Mutex};
use std::time::Duration;

/// Keys that are being changed. Each change reads the key and writes all of it, so two at once could undo each other: a key that was
/// stopped would be open again. Static, because the command has no way to the doors; ids are random, so databases that share a process don't
/// get into each other's way.
static CHANGING: Mutex<BTreeMap<String, VecDeque<Turn>>> = Mutex::new(BTreeMap::new());
static CHANGED: Condvar = Condvar::new();
/// Somebody who changes a key or waits for it, in the order in which they came: nobody waits for those who came later. `along`: what they do
/// gets on with others who do the same.
struct Turn {
    n: u64,
    along: bool,
}
pub struct Changing(String, u64);
impl Changing {
    pub fn begin(id: &str) -> Res<Changing> {
        Changing::wait(id, false)
    }
    /// For those who change something else, and need this to stay as it is meanwhile. Any number of them can be at it.
    pub fn beside(id: &str) -> Res<Changing> {
        Changing::wait(id, true)
    }
    fn wait(id: &str, along: bool) -> Res<Changing> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let me = Changing(id.into(), NEXT.fetch_add(1, Relaxed));
        let mut all = lock(&CHANGING);
        all.entry(id.into()).or_default().push_back(Turn { n: me.1, along });
        let waits = |a: &mut BTreeMap<String, VecDeque<Turn>>| a[id].iter().take_while(|t| t.n != me.1).any(|t| !(along && t.along));
        let (all, late) = CHANGED.wait_timeout_while(all, Duration::from_secs(10), waits).unwrap_or_else(|e| e.into_inner());
        drop(all); // (if it is too late, the turn goes with `me`)
        if late.timed_out() { err(LOCK_BUSY, "Another change of this key is still under way. Try again.") } else { Ok(me) }
    }
}
impl Drop for Changing {
    fn drop(&mut self) {
        let mut all = lock(&CHANGING);
        if let Some(q) = all.get_mut(&self.0) {
            q.retain(|t| t.n != self.1);
            if q.is_empty() {
                all.remove(&self.0);
            }
        }
        CHANGED.notify_all();
    }
}
/// Where in the list of users those of keys were, by their names.
static FOUND_AT: LazyLock<Mutex<HashMap<String, usize>>> = LazyLock::new(Mutex::default);
const MOST_FOUND: usize = 100_000;
/// What keys are for. There is one of these for agents, one for programs and one for files.
pub struct Kind {
    /// The names of their users and roles begin with this.
    pub user: &'static str,
    /// The keys begin with this, then come the id and 32 secret bytes.
    pub key: &'static str,
    /// Where their settings are in the user's customData.
    pub field: &'static str,
    /// What to say when there is none with an id.
    pub gone: &'static str,
}
/// What all keys have.
pub struct Key {
    kind: &'static Kind,
    pub id: String,
    /// Of its user.
    pub user: [u8; 16],
    pub label: String,
    pub owner: String,
    /// The SHA-256 of the key. Random keys of this length need nothing slower.
    sum: Vec<u8>,
    pub created: i64,
    pub expires: Option<i64>,
    pub stopped: bool,
}
/// Why someone whose key is right can't come in.
#[derive(PartialEq, Debug)]
pub enum Barred {
    Stopped,
    Expired,
    Address,
}
impl Kind {
    /// The user of this key, whether or not it may come in.
    pub fn find<'c>(&'static self, cat: &'c Catalog, key: &str) -> Option<&'c User> {
        let id = key.strip_prefix(self.key)?.split('_').next()?;
        let u = self.user(cat, id).ok()?;
        let k = Key::of(self, u, self.settings(u)?)?;
        constant_time::verify_slices_are_equal(&k.sum, &sum(key)).ok().map(|()| u)
    }
    /// The user with this id.
    pub fn user<'c>(&self, cat: &'c Catalog, id: &str) -> Res<&'c User> {
        let is = |u: &User| self.id(u) == Some(id) && self.settings(u).is_some();
        // Each request asks this, and there can be thousands of users. So it is noted where the last look has found this one, and looked there
        // first: a note that is wrong costs a walk through all of them, and nothing else.
        let name = format!("{}{id}", self.user);
        let at = lock(&FOUND_AT).get(&name).copied();
        if let Some(u) = at.and_then(|i| cat.users.get(i)).filter(|u| is(u)) {
            return Ok(u);
        }
        let Some(i) = cat.users.iter().position(|u| is(u)) else { return err(USER_NOT_FOUND, self.gone) };
        let mut all = lock(&FOUND_AT);
        if all.len() >= MOST_FOUND {
            all.clear();
        }
        all.insert(name, i);
        Ok(&cat.users[i])
    }
    fn id<'u>(&self, u: &'u User) -> Option<&'u str> {
        u.name.strip_prefix(self.user).filter(|_| u.db == "$external")
    }
    /// What is kept of it in customData. None: this is an ordinary user.
    pub fn settings<'u>(&self, u: &'u User) -> Option<&'u [u8]> {
        self.id(u)?;
        Some(get(&u.custom, self.field.as_bytes()).filter(|d| d.t == DOC)?.v)
    }
}
impl Key {
    /// A new one, which nobody has yet, and what its owner has to send.
    pub fn new(kind: &'static Kind, owner: &str) -> (Key, String) {
        let mut k = Key::with(kind, hex(&random_bytes::<6>()), owner);
        let key = k.renew();
        (k, key)
    }
    /// A new one with this id, for a kind that has secrets of its own.
    pub fn with(kind: &'static Kind, id: String, owner: &str) -> Key {
        Key { kind, id, user: [0; 16], label: String::new(), owner: owner.into(), sum: vec![], created: now_ms(), expires: None, stopped: false }
    }
    /// Takes the place of the old key.
    pub fn renew(&mut self) -> String {
        let key = format!("{}{}_{}", self.kind.key, self.id, hex(&random_bytes::<32>()));
        self.sum = sum(&key);
        key
    }
    /// The one of this user. `d`: its settings.
    pub fn of(kind: &'static Kind, u: &User, d: &[u8]) -> Option<Key> {
        let time = |k: &[u8]| get(d, k).filter(|e| e.t == DATE).map(|e| e.millis());
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        Some(Key {
            kind,
            id: kind.id(u)?.into(),
            user: u.id,
            label: text("label"),
            owner: text("owner"),
            sum: get(d, b"key").filter(|k| k.t == BIN && k.v.len() == 5 + 32).map(|k| k.v[5..].to_vec()).unwrap_or_default(),
            created: time(b"created").unwrap_or(0),
            expires: time(b"expires"),
            // (what is missing is not allowed)
            stopped: opt_bool(d, "stopped", true),
        })
    }
    /// What is kept of it, but for `stopped`, which has its place among the other settings.
    pub fn put(&self, o: &mut Vec<u8>) {
        o.str("label", &self.label);
        o.str("owner", &self.owner);
        if !self.sum.is_empty() {
            o.raw(BIN, b"key", &[&(self.sum.len() as u32).to_le_bytes()[..], &[0], &self.sum].concat());
        }
        self.put_times(o);
    }
    fn put_times(&self, o: &mut Vec<u8>) {
        o.date("created", self.created);
        if let Some(t) = self.expires {
            o.date("expires", t);
        }
    }
    /// The same for the dashboard.
    pub fn show(&self, o: &mut Vec<u8>) {
        o.str("id", &self.id);
        o.str("label", &self.label);
        o.str("owner", &self.owner);
        self.put_times(o);
    }
    /// Takes the label and the end from what the dashboard sends.
    pub fn set(&mut self, d: &[u8]) -> Res<()> {
        self.label = opt_str(d, "label").unwrap_or("").trim().into();
        if self.label.is_empty() || self.label.chars().count() > 80 || self.label.chars().any(char::is_control) {
            return bad("The name needs 1 to 80 characters.");
        }
        self.expires = get(d, b"expires").filter(|e| e.t == DATE).map(|e| e.millis());
        Ok(())
    }
    /// Of its user and its role.
    pub fn name(&self) -> String {
        format!("{}{}", self.kind.user, self.id)
    }
    /// Its user, as a session has it.
    pub fn known(&self) -> super::run::Known {
        ((self.name(), "$external".into()), self.user)
    }
    pub fn expired(&self) -> bool {
        self.expires.is_some_and(|t| t <= now_ms())
    }
    /// Tells this key from the one before or after it, and nothing else of it.
    pub fn mark(&self) -> String {
        hex(&digest::digest(&digest::SHA256, &self.sum).as_ref()[..8])
    }
    /// This key as its user has it now. None: it has been replaced or deleted since it was looked at.
    pub fn now(&self, cat: &Catalog) -> Option<Key> {
        let now = self.kind.user(cat, &self.id).ok().and_then(|u| Key::of(self.kind, u, self.kind.settings(u)?));
        now.filter(|k| k.user == self.user && k.sum == self.sum)
    }
    pub fn barred(&self, cat: &Catalog, client: IpAddr, server: IpAddr) -> Option<Barred> {
        match () {
            _ if self.stopped => Some(Barred::Stopped),
            _ if self.expired() => Some(Barred::Expired),
            _ if !self.kind.user(cat, &self.id).is_ok_and(|u| u.id == self.user && auth::admits(cat, u, client, server)) => Some(Barred::Address),
            _ => None,
        }
    }
    /// Keeps it, with the commands for users and roles, so that all is checked as it is for anyone. `settings`: what customData gets.
    /// `from`: the addresses it may come from, if they are to change.
    pub fn save(&self, srv: &Server, sess: &mut Session, new: bool, privileges: &[u8], settings: &[u8], from: Option<&[u8]>) -> Res<()> {
        let name = self.name();
        let role = doc(|o| {
            o.str(if new { "createRole" } else { "updateRole" }, &name);
            o.raw(ARRAY, b"privileges", privileges);
            o.raw(ARRAY, b"roles", EMPTY);
            o.str("$db", "admin");
        });
        ask(srv, sess, &role)?;
        let user = doc(|o| {
            o.str(if new { "createUser" } else { "updateUser" }, &name);
            if new {
                let role = doc(|o| {
                    o.str("role", &name);
                    o.str("db", "admin");
                });
                o.raw(ARRAY, b"roles", &V::array([V::own(DOC, role)]).b);
            }
            o.doc("customData", &doc(|o| o.doc(self.kind.field, settings)));
            if let Some(f) = from {
                o.raw(ARRAY, b"authenticationRestrictions", f);
            }
            o.str("$db", "$external");
        });
        let r = ask_for_key(srv, sess, &user);
        if r.is_err() && new {
            let _ = self.drop_role(srv, sess);
        }
        r.map(|_| ())
    }
    fn drop_role(&self, srv: &Server, sess: &mut Session) -> Res<()> {
        let body = doc(|o| {
            o.str("dropRole", &self.name());
            o.str("$db", "admin");
        });
        ask_surely(srv, sess, &body).map(|_| ())
    }
    /// Its user and its role go.
    pub fn delete(&self, srv: &Server, sess: &mut Session) -> Res<()> {
        let body = doc(|o| {
            o.str("dropUser", &self.name());
            o.str("$db", "$external");
            // (who has confirmed what comes next has this too, and without waiting here the role goes in any case)
            o.doc("writeConcern", &doc(|o| o.i32("w", 1)));
        });
        ask(srv, sess, &body)?;
        self.drop_role(srv, sess)
    }
}
/// Has the settings of a key written into its user, which no other command may do. It runs with the rights of `sess`.
pub fn ask_for_key(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<Vec<u8>> {
    sess.makes_keys = true;
    let r = ask_surely(srv, sess, body);
    sess.makes_keys = false;
    r
}
fn sum(key: &str) -> Vec<u8> {
    digest::digest(&digest::SHA256, key.as_bytes()).as_ref().to_vec()
}

// ---- the addresses it may come from ----

/// As the user's authenticationRestrictions have them. `d`: what the dashboard sends.
pub fn sources(d: &[u8]) -> Vec<u8> {
    let all: Vec<V> = get(d, b"from").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(V::str)).collect();
    let rule = (!all.is_empty()).then(|| V::own(DOC, doc(|o| o.raw(ARRAY, b"clientSource", &V::array(all).b))));
    V::array(rule).b.into_owned()
}
/// As the dashboard shows them.
pub fn put_sources(u: &User, o: &mut Vec<u8>) {
    let from = iter(&u.limits).filter_map(|r| get(r.v, b"clientSource")).flat_map(|c| c.items().filter_map(|s| s.as_str().map(V::str)).collect::<Vec<_>>());
    o.raw(ARRAY, b"from", &V::array(from).b);
}

// ---- limits ----

/// A number that whoever makes a key can choose.
pub struct Limit {
    pub name: &'static str,
    /// What it counts, in words.
    pub what: &'static str,
    pub least: i64,
    pub usual: i64,
    pub most: i64,
}
/// The numbers that are kept. `d`: the settings.
pub fn limits_of<const N: usize>(all: &[Limit; N], d: &[u8]) -> [i64; N] {
    let given = opt_doc(d, "limits");
    std::array::from_fn(|i| opt_int(given, all[i].name, all[i].usual).clamp(all[i].least, all[i].most))
}
/// Those that the dashboard sends. One that is too large is an error.
pub fn limits_from<const N: usize>(all: &[Limit; N], d: &[u8]) -> Res<[i64; N]> {
    let given = opt_doc(d, "limits");
    let n = std::array::from_fn(|i| opt_int(given, all[i].name, all[i].usual));
    match all.iter().zip(n).find(|(l, n)| !(l.least..=l.most).contains(n)) {
        Some((l, _)) => bad(format!("The number of {} has to be from {} to {}.", l.what, l.least, l.most)),
        None => Ok(n),
    }
}
pub fn put_limits<const N: usize>(all: &[Limit; N], n: [i64; N], o: &mut Vec<u8>) {
    o.doc("limits", &doc(|o| all.iter().zip(n).for_each(|(l, n)| o.int(l.name, n))));
}

// ---- names ----

/// Databases of the server itself, which no key opens.
pub fn is_closed(db: &str) -> bool {
    matches!(db, "admin" | "config" | "local")
}
pub fn check_db(db: &str) -> Res<()> {
    if db.is_empty() || db.len() > 63 || db.contains(['/', '\\', '.', ' ', '"', '$', '\0']) {
        return bad(format!("\"{db}\" is no name of a database."));
    }
    Ok(())
}
/// Can a collection with this name be opened with a key?
pub fn can_open(coll: &str) -> bool {
    !(coll.is_empty() || coll.len() > 190 || coll.contains(['$', '\0']) || coll.starts_with("system."))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    /// Those who only need a thing to stay as it is get on together, and nobody overtakes one who wants it alone.
    #[test]
    fn changes_take_turns() {
        use std::thread::{scope, sleep};
        let (id, order) = ("turns of a test", Mutex::new(vec![]));
        let a = Changing::beside(id).unwrap();
        drop(Changing::beside(id).unwrap());
        scope(|s| {
            s.spawn(|| {
                let _b = Changing::begin(id).unwrap();
                lock(&order).push("alone");
            });
            while lock(&CHANGING)[id].len() < 2 {
                sleep(Duration::from_millis(1));
            }
            s.spawn(|| {
                let _c = Changing::beside(id).unwrap();
                lock(&order).push("beside");
            });
            while lock(&CHANGING)[id].len() < 3 {
                sleep(Duration::from_millis(1));
            }
            assert!(lock(&order).is_empty());
            drop(a);
        });
        assert_eq!(*lock(&order), ["alone", "beside"]);
        assert!(!lock(&CHANGING).contains_key(id));
    }
    /// A key with nothing secret in it.
    pub fn some(kind: &'static Kind) -> Key {
        Key { kind, id: "a".into(), user: [3; 16], label: "A".into(), owner: "o".into(), sum: vec![7; 32], created: 5, expires: Some(6), stopped: false }
    }
    pub fn user_of(k: &Key, settings: &[u8]) -> User {
        User { db: "$external".into(), name: k.name(), id: k.user, sha1: None, sha256: None, roles: vec![], custom: doc(|o| o.doc(k.kind.field, settings)), limits: vec![], late: false, two_step: vec![] }
    }
    #[test]
    fn limits_have_ends() {
        const ALL: [Limit; 2] = [Limit { name: "a", what: "things", least: 1, usual: 5, most: 9 }, Limit { name: "b", what: "others", least: 2, usual: 3, most: 4 }];
        let d = |a: i64| doc(|o| o.doc("limits", &doc(|o| o.i64("a", a))));
        assert_eq!((limits_of(&ALL, &d(7)), limits_of(&ALL, &d(70)), limits_of(&ALL, EMPTY)), ([7, 3], [9, 3], [5, 3]));
        assert!(limits_from(&ALL, &d(7)).is_ok_and(|n| n == [7, 3]) && limits_from(&ALL, &d(0)).is_err_and(|e| e.msg == "The number of things has to be from 1 to 9."));
    }
}

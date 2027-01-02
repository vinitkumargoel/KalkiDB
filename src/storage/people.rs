//! Users and roles: what is kept of each, and how it is read and written.
use crate::base::err::*;
use crate::types::bson::*;
use passwords::{Cred, Mech};
use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

pub mod passwords;
pub mod privileges;

/// Where the secret of an S3 key is, which has to be kept as it is (doors/s3/keys.rs). It is written down with the user, and shown to nobody.
pub struct Keeps {
    /// The names of their users, of the database $external, begin with this.
    pub user: &'static str,
    /// The document in customData, and the field in that.
    pub field: &'static str,
    pub secret: &'static str,
}
pub const KEEPS: Keeps = Keeps { user: "s3.", field: "s3", secret: "secret" };
/// The users of keys, of the database $external: how their names begin, and where the settings of the key are in customData (doors/keys.rs).
const KEYS: [(&str, &str); 3] = [(KEEPS.user, KEEPS.field), ("agent.", "agent"), ("app.", "app")];
/// Ids that no user has: they stand for other members, and for someone whose certificate gives the rights.
pub const MEMBER_ID: [u8; 16] = [0xFF; 16];
pub const BY_CERT: [u8; 16] = [0; 16];
/// The id of a user that came without one, or with one of those: the same on every member and after every start.
fn steady_id(db: &str, name: &str) -> [u8; 16] {
    crate::base::hash::md5(format!("{db}.{name}").as_bytes())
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
    /// What the second step of a sign-in to the dashboard needs (doors/dashboard/second.rs); empty: there is none. It is kept with the user,
    /// so that every member of a set asks for it, and shown to nobody.
    pub two_step: Vec<u8>,
}
/// The field of a stored user that holds it.
const TWO_STEP: &str = "twoStep";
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
        o.bin("userId", 4, &self.id);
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
    /// The document in customData that has a secret, or would have one.
    fn keeping(&self) -> Option<&[u8]> {
        let is_key = self.db == "$external" && self.name.starts_with(KEEPS.user);
        get(&self.custom, KEEPS.field.as_bytes()).filter(|d| is_key && d.t == DOC).map(|d| d.v)
    }
    /// customData as others may see it.
    fn shown(&self) -> Cow<'_, [u8]> {
        match self.keeping() {
            Some(d) if get(d, KEEPS.secret.as_bytes()).is_some() => Cow::Owned(self.without_secret(d)),
            _ => Cow::Borrowed(&self.custom),
        }
    }
    /// customData without the secret.
    fn without_secret(&self, d: &[u8]) -> Vec<u8> {
        let new = doc(|o| iter(d).filter(|e| e.key != KEEPS.secret.as_bytes()).for_each(|e| o.el(&e)));
        doc(|o| iter(&self.custom).for_each(|e| if e.key == KEEPS.field.as_bytes() { o.doc(KEEPS.field, &new) } else { o.el(&e) }))
    }
    /// The field in customData that has the settings of a key, if this is the user of one.
    pub fn settings_field(&self) -> Option<&'static str> {
        KEYS.iter().find(|k| self.db == "$external" && self.name.starts_with(k.0)).map(|k| k.1)
    }
    /// What a key may do, and by what it is known, only the commands for keys change. So after any other change it is as it was before in
    /// `old`, the user of the same name. A new user, as one that comes from a dump, gets no secret: such a key has to be renewed.
    pub fn keep_settings(&mut self, old: Option<&User>) {
        let Some(field) = self.settings_field() else { return };
        let Some(old) = old else {
            if let Some(d) = self.keeping().filter(|d| get(d, KEEPS.secret.as_bytes()).is_some()) {
                self.custom = self.without_secret(d);
            }
            return;
        };
        let (was, now) = (get(&old.custom, field.as_bytes()), get(&self.custom, field.as_bytes()));
        if was.is_none() && now.is_none() {
            return;
        }
        let new = doc(|o| {
            iter(&self.custom).for_each(|e| if e.key == field.as_bytes() { was.iter().for_each(|w| o.el(w)) } else { o.el(&e) });
            if now.is_none() {
                was.iter().for_each(|w| o.el(w));
            }
        });
        self.custom = new;
    }
    /// Would this customData change the settings of a key, by what others are shown of them? To leave them out is no change.
    pub fn changes_settings(&self, custom: &[u8]) -> bool {
        let Some(field) = self.settings_field() else { return false };
        let shown = self.shown();
        let of = |d: &[u8]| get(d, field.as_bytes()).map(|e| (e.t, e.v.to_vec()));
        of(custom).is_some_and(|new| of(&shown) != Some(new))
    }
    /// The document of system.users.
    pub fn to_doc(&self) -> Vec<u8> {
        self.written(&self.shown(), &[])
    }
    fn written(&self, custom: &[u8], two_step: &[u8]) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        self.put_name(&mut o);
        self.put_creds(&mut o);
        self.put_parts(&mut o, custom, true);
        if !two_step.is_empty() {
            o.doc(TWO_STEP, two_step);
        }
        o.end(d);
        o
    }
    pub fn put_rest(&self, o: &mut Vec<u8>, custom: bool, limits: bool) {
        let custom = if custom { self.shown() } else { Cow::default() };
        self.put_parts(o, &custom, limits);
    }
    fn put_parts(&self, o: &mut Vec<u8>, custom: &[u8], limits: bool) {
        let some = limits && !self.limits.is_empty();
        if some && !self.late {
            o.raw(ARRAY, b"authenticationRestrictions", &self.limits);
        }
        if !custom.is_empty() {
            o.doc("customData", custom);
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
        let id = get(d, b"userId").filter(|u| u.t == BIN).and_then(|u| uuid_in(&u)).filter(|id| ![MEMBER_ID, BY_CERT].contains(id));
        let limits = get(d, b"authenticationRestrictions").map_or(Some(vec![]), |l| limits("createUser", &l).ok())?;
        let late = iter(d).position(|e| e.key == b"authenticationRestrictions") > iter(d).position(|e| e.key == b"roles");
        let u = User {
            two_step: get(d, TWO_STEP.as_bytes()).filter(|t| t.t == DOC).map_or(vec![], |t| t.v.to_vec()),
            late,
            id: id.unwrap_or_else(|| steady_id(&db, &name)),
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
        let limits = get(d, b"authenticationRestrictions").map_or(Some(vec![]), |l| limits("createRole", &l).ok())?;
        let r = Role { db: opt_str(d, "db")?.into(), name: opt_str(d, "role").filter(|n| !n.is_empty())?.into(), roles: read_roles(d), privileges, limits };
        r.privileges.iter().all(|p| privileges::parse("", p).is_ok()).then_some(r)
    }
}
/// Checks an 'authenticationRestrictions' and returns what to keep: the array, or nothing when it is empty.
pub fn limits(cmd: &str, e: &El) -> Res<Vec<u8>> {
    let field = format!("BSON field '{cmd}.authenticationRestrictions");
    let wrong = |at: String, t: u8, want: &str| err(TYPE, format!("{field}{at}' is the wrong type '{}', expected type '{want}'", type_name(t)));
    if e.t != ARRAY {
        return wrong(String::new(), e.t, "array");
    }
    for (i, r) in iter(e.v).enumerate() {
        if r.t != DOC {
            return wrong(format!(".{i}"), r.t, "object");
        }
        if is_empty(r.v) {
            return err(COLLECTION_IS_EMPTY, "At least one of 'clientSource' or 'serverAddress' must be set");
        }
        for f in iter(r.v) {
            let key = String::from_utf8_lossy(f.key);
            if !matches!(f.key, b"clientSource" | b"serverAddress") {
                return err(IDL_UNKNOWN_FIELD, format!("{field}.{key}' is an unknown field."));
            }
            if f.t != ARRAY {
                return wrong(format!(".{key}"), f.t, "array");
            }
            for (j, x) in iter(f.v).enumerate() {
                if x.t != STR {
                    return wrong(format!(".{key}.{j}"), x.t, "string");
                }
            }
        }
    }
    Ok(if is_empty(e.v) { vec![] } else { e.v.to_vec() })
}
/// A user as catalogs kept them before there were several ways to sign in.
fn old_user(d: &[u8]) -> Option<User> {
    let bin = |k: &[u8]| Some(get(d, k)?.v.get(5..)?.to_vec());
    let (db, name) = (opt_str(d, "db")?.to_string(), opt_str(d, "user")?.to_string());
    let c = Cred { rounds: opt_int(d, "iter", 0) as u32, salt: bin(b"salt")?, stored: bin(b"stored")?, server: bin(b"server")? };
    let id = steady_id(&db, &name);
    Some(User { id, sha1: None, sha256: Some(c), roles: read_roles(d), custom: opt_doc(d, "custom").to_vec(), limits: vec![], late: false, two_step: vec![], db, name })
}
/// How the catalog and the replication log keep them.
impl User {
    pub fn entry(&self) -> Vec<u8> {
        self.written(&self.custom, &self.two_step)
    }
    pub fn from_entry(e: &[u8]) -> Res<User> {
        let u = if get(e, b"credentials").is_none() { old_user(e) } else { User::parse(e) };
        u.map_or_else(|| err(INTERNAL_ERROR, "a user is damaged"), Ok)
    }
}
impl Role {
    pub fn entry(&self) -> Vec<u8> {
        self.to_doc()
    }
    pub fn from_entry(e: &[u8]) -> Res<Role> {
        Role::parse(e).map_or_else(|| err(INTERNAL_ERROR, "a role is damaged"), Ok)
    }
}
/// What users and roles have in common: a name that nobody else of the database has, and how they are kept.
pub trait Listed {
    /// The database and the name.
    fn key(&self) -> (&str, &str);
    fn bytes(&self) -> Vec<u8>;
    /// How much room it takes, more or less, without writing it down.
    fn size(&self) -> usize;
    /// The fields of a change (see Change), and the one that has the name in an entry.
    const FIELDS: Fields;
}
pub struct Fields {
    pub gone: &'static str,
    pub put: &'static str,
    pub name: &'static str,
}
const ROOM: usize = 64;
fn size_of(roles: &[(String, String)]) -> usize {
    roles.iter().map(|r| r.0.len() + r.1.len() + ROOM / 2).sum()
}
impl Listed for User {
    fn key(&self) -> (&str, &str) {
        (&self.db, &self.name)
    }
    fn bytes(&self) -> Vec<u8> {
        self.entry()
    }
    fn size(&self) -> usize {
        // (both ways to check a password take some 350 bytes)
        7 * ROOM + 2 * (self.db.len() + self.name.len()) + self.custom.len() + self.limits.len() + self.two_step.len() + size_of(&self.roles)
    }
    const FIELDS: Fields = Fields { gone: "goneUsers", put: "putUsers", name: "user" };
}
impl Listed for Role {
    fn key(&self) -> (&str, &str) {
        (&self.db, &self.name)
    }
    fn bytes(&self) -> Vec<u8> {
        self.entry()
    }
    fn size(&self) -> usize {
        2 * (ROOM + self.db.len() + self.name.len()) + self.privileges.iter().map(|p| p.len() + 8).sum::<usize>() + self.limits.len() + size_of(&self.roles)
    }
    const FIELDS: Fields = Fields { gone: "goneRoles", put: "putRoles", name: "role" };
}
/// What makes one list of users or roles out of another: first some go, then each of the others takes the place of the one with its name, or
/// comes at the end. That gives the same order too, which matters: see Catalog::secret.
pub struct Change<'a, T> {
    pub gone: Vec<&'a Arc<T>>,
    pub put: Vec<&'a Arc<T>>,
}
impl<'a, T: Listed> Change<'a, T> {
    pub fn between(old: &'a [Arc<T>], new: &'a [Arc<T>]) -> Change<'a, T> {
        let same = |x: &(&Arc<T>, &Arc<T>)| Arc::ptr_eq(x.0, x.1);
        // most changes are of one of them, and all the others need no look at what is in them
        let head = old.iter().zip(new).take_while(same).count();
        let (old, new) = (&old[head..], &new[head..]);
        let tail = old.iter().rev().zip(new.iter().rev()).take_while(same).count();
        let ((old, old_tail), (new, new_tail)) = (old.split_at(old.len() - tail), new.split_at(new.len() - tail));
        let at: HashMap<(&str, &str), usize> = old.iter().enumerate().map(|(i, x)| (x.key(), i)).collect();
        let (mut stays, mut next, mut put) = (vec![false; old.len()], 0, vec![]);
        // from the first one on that is not where it was, all go and come again
        let mut moved = false;
        for x in new {
            match at.get(&x.key()).filter(|i| !moved && **i >= next) {
                Some(&i) => {
                    (stays[i], next) = (true, i + 1);
                    if !Arc::ptr_eq(&old[i], x) && old[i].bytes() != x.bytes() {
                        put.push(x);
                    }
                }
                None => {
                    moved = true;
                    put.push(x);
                }
            }
        }
        let mut gone: Vec<_> = old.iter().zip(stays).filter(|x| !x.1).map(|x| x.0).collect();
        if moved {
            gone.extend(old_tail);
            put.extend(new_tail);
        }
        Change { gone, put }
    }
    pub fn is_none(&self) -> bool {
        self.gone.is_empty() && self.put.is_empty()
    }
    /// Writes it into the record of a change to the catalog. `put`: the entries.
    pub fn write(&self, o: &mut Vec<u8>, put: &[Vec<u8>]) {
        let name = |x: &&Arc<T>| {
            V::own(DOC, doc(|o| {
                o.str("db", x.key().0);
                o.str(T::FIELDS.name, x.key().1);
            }))
        };
        for (key, list) in [(T::FIELDS.gone, V::array(self.gone.iter().map(name))), (T::FIELDS.put, V::array(put.iter().map(|e| V::new(DOC, e))))] {
            if !is_empty(&list.b) {
                o.raw(ARRAY, key.as_bytes(), &list.b);
            }
        }
    }
}
/// Does the record of a change to the catalog say of users and roles only which have changed? Older versions would pass over that.
pub fn tells_some(note: &[u8]) -> bool {
    iter(note).any(|e| [User::FIELDS, Role::FIELDS].iter().any(|f| e.key == f.gone.as_bytes() || e.key == f.put.as_bytes()))
}
/// The name of an entry, or of one that is gone.
fn name_in<T: Listed>(e: &[u8]) -> (String, String) {
    (opt_str(e, "db").unwrap_or("").into(), opt_str(e, T::FIELDS.name).unwrap_or("").into())
}
/// What the record of a change says of one of the lists: the names of those that go, and the entries of those that come.
pub fn told<T: Listed>(note: &[u8]) -> (Vec<(String, String)>, Vec<&[u8]>) {
    let list = |k: &str| get(note, k.as_bytes()).into_iter().flat_map(|a| a.items().map(|x| x.v).collect::<Vec<_>>());
    (list(T::FIELDS.gone).map(name_in::<T>).collect(), list(T::FIELDS.put).collect())
}
/// Makes such a change.
pub fn take_in<T: Listed>(list: &mut Vec<Arc<T>>, gone: &[(String, String)], put: Vec<T>) {
    if !gone.is_empty() {
        let gone: std::collections::HashSet<(&str, &str)> = gone.iter().map(|g| (&g.0[..], &g.1[..])).collect();
        list.retain(|x| !gone.contains(&x.key()));
    }
    let mut put: Vec<Option<Arc<T>>> = put.into_iter().map(|x| Some(Arc::new(x))).collect();
    let names: Vec<Arc<T>> = put.iter().flatten().cloned().collect();
    let at: HashMap<(&str, &str), usize> = names.iter().enumerate().map(|(i, x)| (x.key(), i)).collect();
    for x in list.iter_mut().filter(|_| !at.is_empty()) {
        if let Some(new) = at.get(&x.key()).and_then(|&i| put[i].take()) {
            *x = new;
        }
    }
    list.extend(put.into_iter().flatten());
}
/// The entries of one of the lists while the log is read, where each change has to find its place at once: there can be very many.
pub struct Entries<T> {
    all: std::collections::BTreeMap<u64, Vec<u8>>,
    at: HashMap<(String, String), u64>,
    next: u64,
    of: std::marker::PhantomData<T>,
}
impl<T> Default for Entries<T> {
    fn default() -> Self {
        Entries { all: Default::default(), at: HashMap::new(), next: 0, of: std::marker::PhantomData }
    }
}
impl<T: Listed> Entries<T> {
    pub fn new(list: impl Iterator<Item = Vec<u8>>) -> Self {
        let mut e = Self::default();
        list.for_each(|x| e.put(x));
        e
    }
    fn put(&mut self, e: Vec<u8>) {
        let at = *self.at.entry(name_in::<T>(&e)).or_insert(self.next);
        self.next = self.next.max(at + 1);
        self.all.insert(at, e);
    }
    /// Makes the change that a record tells of.
    pub fn apply(&mut self, note: &[u8]) {
        let (gone, put) = told::<T>(note);
        for g in gone {
            if let Some(at) = self.at.remove(&g) {
                self.all.remove(&at);
            }
        }
        put.into_iter().for_each(|e| self.put(e.to_vec()));
    }
    pub fn iter(&self) -> impl Iterator<Item = &Vec<u8>> {
        self.all.values()
    }
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }
    /// Bytes of all of them.
    pub fn bytes(&self) -> usize {
        self.all.values().map(Vec::len).sum()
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
fn read_roles(d: &[u8]) -> Vec<(String, String)> {
    get(d, b"roles").iter().flat_map(|r| r.items()).filter_map(|r| Some((opt_str(r.v, "role")?.into(), opt_str(r.v, "db")?.into()))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Every change of a list, told as what differs, gives the same list in the same order, in memory and while a log is read.
    #[test]
    fn changes_are_told_by_what_differs() {
        let role = |n: u64, v: u64| Arc::new(Role { db: format!("d{}", n % 3), name: format!("r{n}"), privileges: vec![], roles: vec![("x".into(), v.to_string())], limits: vec![] });
        let bytes = |l: &[Arc<Role>]| l.iter().map(|r| r.entry()).collect::<Vec<_>>();
        let (mut seed, mut some) = (7u64, 0);
        let mut any = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut list: Vec<Arc<Role>> = vec![];
        let mut read = Entries::<Role>::default();
        for _ in 0..3000 {
            let old = list.clone();
            for _ in 0..1 + any(3) {
                let (n, v) = (any(12), any(3));
                let at = list.iter().position(|r| r.name == format!("r{n}"));
                match (any(4), at) {
                    (0, Some(i)) => _ = list.remove(i),
                    (1, Some(i)) => list[i] = role(n, v),
                    // as a restore does
                    (2, Some(i)) => {
                        list.remove(i);
                        list.push(role(n, v));
                    }
                    (3, Some(i)) if i > 0 => list.swap(i, i - 1),
                    (_, None) => list.push(role(n, v)),
                    _ => {}
                }
            }
            let c = Change::between(&old, &list);
            assert_eq!(c.is_none(), bytes(&old) == bytes(&list));
            let note = doc(|o| c.write(o, &c.put.iter().map(|r| r.entry()).collect::<Vec<_>>()));
            assert_eq!(tells_some(&note), !c.is_none());
            some += c.put.len();
            let (gone, put) = told::<Role>(&note);
            let mut now = old.clone();
            take_in(&mut now, &gone, put.into_iter().map(|e| Role::from_entry(e).unwrap()).collect());
            read.apply(&note);
            assert!(bytes(&now) == bytes(&list) && read.iter().cloned().collect::<Vec<_>>() == bytes(&list));
        }
        // one that is new, in a long list, is all that is told
        let long: Vec<_> = (0..100).map(|n| role(n, 0)).collect();
        let more: Vec<_> = long.iter().cloned().chain([role(100, 0)]).collect();
        let c = Change::between(&long, &more);
        assert!(c.gone.is_empty() && c.put.len() == 1 && some > 3000);
        let c = Change::between(&more, &more[1..]);
        assert!(c.gone.len() == 1 && c.put.is_empty());
    }
    fn has(d: &[u8], what: &[u8]) -> bool {
        d.windows(what.len()).any(|w| w == what)
    }
    #[test]
    fn the_secret_of_a_key_is_kept_and_not_shown() {
        let custom = |s: Option<&str>| {
            doc(|o| {
                o.i32("a", 1);
                o.doc(
                    "s3",
                    &doc(|o| {
                        o.str("label", "x");
                        s.iter().for_each(|s| o.str("secret", s));
                    }),
                );
            })
        };
        let u = User { db: "$external".into(), name: "s3.K".into(), id: [1; 16], sha1: None, sha256: None, roles: vec![], custom: custom(Some("hush")), limits: vec![], late: false, two_step: doc(|o| o.str("secret", "seed")) };
        assert!(User::from_entry(&u.entry()).unwrap().two_step == u.two_step && !has(&u.to_doc(), b"seed"));
        assert!(User::from_entry(&u.entry()).unwrap().custom == u.custom);
        let mut o = vec![];
        u.put_rest(&mut o, true, true);
        assert!(!has(&u.to_doc(), b"hush") && !has(&o, b"hush") && has(&o, b"label"));
        // someone changes what they see
        let seen = User::parse(&u.to_doc()).unwrap();
        assert!(seen.custom == custom(None));
        let kept = |new: User| {
            let mut new = new;
            new.keep_settings(Some(&u));
            new.custom
        };
        assert!(kept(seen.clone()) == u.custom && kept(User { custom: custom(Some("new")), ..seen.clone() }) == u.custom);
        let other = doc(|o| o.i32("a", 2));
        let k = kept(User { custom: other.clone(), ..seen.clone() });
        assert!(opt_int(&k, "a", 0) == 2 && has(&k, b"hush"));
        assert!(!u.changes_settings(&other) && !u.changes_settings(&custom(None)) && u.changes_settings(&custom(Some("new"))));
        // a new one has none
        let mut new = User { custom: custom(Some("new")), ..seen.clone() };
        new.keep_settings(None);
        assert!(new.custom == custom(None));
        // nobody gets it under another name, where it would be shown
        assert!(!has(&kept(User { name: "me".into(), ..seen }), b"hush"));
        // what agents and programs may do is kept in the same way
        let of = |label: &str| User { name: "agent.1".into(), custom: doc(|o| o.doc("agent", &doc(|o| o.str("label", label)))), ..u.clone() };
        let mut new = of("new");
        new.keep_settings(Some(&of("old")));
        assert!(new.custom == of("old").custom && of("old").changes_settings(&of("new").custom));
        // what ordinary users have there is theirs
        assert!(has(&User { name: "me".into(), ..u.clone() }.to_doc(), b"hush"));
    }
}

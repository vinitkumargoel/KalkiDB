//! Users and roles: what is kept of each, and how it is read and written.
use crate::base::err::*;
use crate::types::bson::*;
use passwords::{Cred, Mech};

pub mod passwords;
pub mod privileges;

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
        let id = get(d, b"userId").filter(|u| u.t == BIN).and_then(|u| uuid_in(&u)).filter(|id| ![MEMBER_ID, BY_CERT].contains(id));
        let limits = get(d, b"authenticationRestrictions").map_or(Some(vec![]), |l| limits("createUser", &l).ok())?;
        let late = iter(d).position(|e| e.key == b"authenticationRestrictions") > iter(d).position(|e| e.key == b"roles");
        let u = User {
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
    Some(User { id, sha1: None, sha256: Some(c), roles: read_roles(d), custom: opt_doc(d, "custom").to_vec(), limits: vec![], late: false, db, name })
}
/// How the catalog and the replication log keep them.
impl User {
    pub fn entry(&self) -> Vec<u8> {
        self.to_doc()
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

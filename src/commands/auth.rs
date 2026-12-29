//! Signing in: passwords (SCRAM), certificates, and from where users may come.
use crate::types::bson::*;
use crate::commands::cmd::Session;
use crate::base::err::*;
use crate::base::hash;
use crate::commands::params;
use crate::commands::rights;
use crate::storage::store::{Catalog, User};
use aws_lc_rs::{constant_time, digest, hmac, pbkdf2};
use std::net::IpAddr;
use std::num::NonZeroU32;

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub fn base64(p: &[u8]) -> String {
    let mut o = Vec::new();
    crate::types::convert_bin::put_base64(p, false, &mut o);
    o.into_iter().map(char::from).collect()
}
/// Takes missing and excess padding, as stored credentials and other clients' messages may have it: unlike convert_bin's reader.
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut o = vec![];
    let (mut x, mut n) = (0u32, 0);
    for b in s.trim_end_matches('=').bytes() {
        x = x << 6 | B64.iter().position(|&c| c == b)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            o.push((x >> n) as u8);
        }
    }
    Some(o)
}

// ---- passwords ----

/// What the members of a replica set prove to each other that they know: a key of --keyFile.
struct Key {
    text: String,
    salted: Vec<u8>,
    cred: Cred,
}
/// Members offer the first, then the others, and take any of them. So the keys of a set can change while it runs.
static KEYS: std::sync::OnceLock<Vec<Key>> = std::sync::OnceLock::new();
fn keys() -> &'static [Key] {
    KEYS.get().map_or(&[], |k| k)
}
/// Every member uses the same salt for all keys: when it is sent, the key is not known yet. Keys are random already.
const KEY_SALT: &[u8; 28] = b"kalkidb: members' keys      ";
/// The user that members sign in as.
const MEMBER: (&str, &str) = ("__system", "local");
const MEMBER_ID: [u8; 16] = [0xFF; 16];
const KEY_ROUNDS: u32 = 15_000;
/// Reads the key file, which nobody but its owner may be able to.
pub fn read_key(path: &str) -> Result<(), String> {
    let e = |e: std::io::Error| format!("--keyFile {path}: {e}");
    if !crate::base::sys::is_private(&std::fs::metadata(path).map_err(e)?) {
        return Err(format!("permissions on {path} are too open"));
    }
    let text = std::fs::read_to_string(path).map_err(e)?;
    // one key, over any number of lines, or a YAML list of keys
    let lines = || text.lines().map(str::trim).filter(|l| !l.is_empty() && *l != "---" && !l.starts_with('#'));
    let list: Vec<String> = if lines().next().is_some_and(|l| l.starts_with("- ")) {
        lines().map(|l| l.strip_prefix("- ").map(|k| k.trim().trim_matches(['"', '\'']).to_string()).ok_or(format!("{path}: every line of a list of keys has to start with '- '"))).collect::<Result<_, _>>()?
    } else {
        vec![text.chars().filter(|c| !c.is_whitespace()).collect()]
    };
    let all = list.into_iter().map(|k| key(path, k)).collect::<Result<_, _>>()?;
    _ = KEYS.set(all);
    Ok(())
}
fn key(path: &str, text: String) -> Result<Key, String> {
    if text.bytes().any(|b| b != b'=' && !B64.contains(&b)) {
        return Err(format!("invalid char in key file {path}: it may hold letters, digits, +, / and ="));
    }
    if !(6..=1024).contains(&text.len()) {
        return Err(format!("security key in {path} has length {}, must be between 6 and 1024 chars", text.len()));
    }
    let m = Mech::Sha256;
    let salt = KEY_SALT.to_vec();
    let salted = m.stretch(text.as_bytes(), &salt, KEY_ROUNDS);
    let cred = Cred { rounds: KEY_ROUNDS, stored: m.hash(&m.hmac(&salted, b"Client Key")), server: m.hmac(&salted, b"Server Key"), salt };
    Ok(Key { text, salted, cred })
}
/// Signs in to another member. `ask` sends it a command and returns the answer.
pub fn join(ask: &mut dyn FnMut(&[u8]) -> Res<Vec<u8>>) -> Res<()> {
    let mut last = Ok(());
    for k in keys() {
        last = join_with(k, ask);
        // another member may know one of the others
        if last.as_ref().is_ok() || last.as_ref().is_err_and(|e| e.code != 18) {
            break;
        }
    }
    last
}
fn join_with(k: &Key, ask: &mut dyn FnMut(&[u8]) -> Res<Vec<u8>>) -> Res<()> {
    let m = Mech::Sha256;
    let salted = |salt: &[u8], rounds| if salt == k.cred.salt && rounds == KEY_ROUNDS { k.salted.clone() } else { m.stretch(k.text.as_bytes(), salt, rounds) };
    prove(m, MEMBER, &salted, ask)
}
/// Signs in to a server as one of its users, who is of the database `db`.
pub fn sign_in(m: Mech, user: &str, db: &str, pw: &str, ask: &mut dyn FnMut(&[u8]) -> Res<Vec<u8>>) -> Res<()> {
    let secret = m.secret(user, pw, false)?;
    prove(m, (user, db), &|salt, rounds| m.stretch(secret.as_bytes(), salt, rounds), ask)
}
/// Proves to the other side that a secret is known, and has it prove the same. `salted` stretches the secret.
fn prove(m: Mech, (user, db): (&str, &str), salted: &dyn Fn(&[u8], u32) -> Vec<u8>, ask: &mut dyn FnMut(&[u8]) -> Res<Vec<u8>>) -> Res<()> {
    let mut id = 1;
    let mut send = |name: &str, msg: &str| -> Res<(String, bool)> {
        let d = ask(&crate::storage::oplog::doc(|o| {
            o.i32(name, 1);
            if name == "saslStart" {
                o.str("mechanism", m.name());
                let x = o.begin_el(DOC, b"options");
                o.bool("skipEmptyExchange", true);
                o.end(x);
            } else {
                o.i32("conversationId", id);
            }
            o.raw(BIN, b"payload", &payload(msg.as_bytes()));
            o.str("$db", db);
        }))?;
        id = opt_int(&d, "conversationId", 1) as i32;
        Ok((text(&d)?, opt_bool(&d, "done", false)))
    };
    let bare = format!("n={},r={}", user.replace('=', "=3D").replace(',', "=2C"), base64(&random_bytes::<24>()));
    let (first, _) = send("saslStart", &format!("n,,{bare}"))?;
    let part = |k: &str| first.split(',').find_map(|p| p.strip_prefix(k)).unwrap_or("");
    let nonce = part("r=");
    if !nonce.starts_with(&bare[bare.rfind("r=").unwrap() + 2..]) {
        return auth_failed();
    }
    let (Some(salt), Some(rounds)) = (unbase64(part("s=")), part("i=").parse().ok().filter(|n| (1..=1_000_000).contains(n))) else { return auth_failed() };
    let salted = salted(&salt, rounds);
    let client = m.hmac(&salted, b"Client Key");
    let rest = format!("c=biws,r={nonce}");
    let all = format!("{bare},{first},{rest}");
    let proof: Vec<u8> = client.iter().zip(m.hmac(&m.hash(&client), all.as_bytes())).map(|(a, b)| a ^ b).collect();
    let (last, done) = send("saslContinue", &format!("{rest},p={}", base64(&proof)))?;
    // the other side has to know the secret as well
    let want = m.hmac(&m.hmac(&salted, b"Server Key"), all.as_bytes());
    match last.strip_prefix("v=").and_then(unbase64) {
        Some(v) if constant_time::verify_slices_are_equal(&v, &want).is_ok() => {}
        _ => return auth_failed(),
    }
    if !done {
        send("saslContinue", "")?;
    }
    Ok(())
}
/// Is this the id of the members' user?
pub fn is_member(id: &[u8; 16]) -> bool {
    *id == MEMBER_ID
}

/// The two ways to prove a password, which differ in the hash function.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mech {
    Sha1,
    Sha256,
}
pub const X509: &str = "MONGODB-X509";
/// Every way to sign in, in the order they are listed.
pub const WAYS: [&str; 3] = [X509, "SCRAM-SHA-1", "SCRAM-SHA-256"];
impl Mech {
    pub const ALL: [Mech; 2] = [Mech::Sha1, Mech::Sha256];
    pub fn name(self) -> &'static str {
        match self {
            Mech::Sha1 => "SCRAM-SHA-1",
            Mech::Sha256 => "SCRAM-SHA-256",
        }
    }
    pub fn of(name: &str) -> Option<Mech> {
        Mech::ALL.into_iter().find(|m| m.name() == name)
    }
    pub fn rounds(self) -> u32 {
        crate::commands::params::int(match self {
            Mech::Sha1 => "scramIterationCount",
            Mech::Sha256 => "scramSHA256IterationCount",
        }) as u32
    }
    /// Length of a hash.
    fn len(self) -> usize {
        match self {
            Mech::Sha1 => 20,
            Mech::Sha256 => 32,
        }
    }
    fn hmac(self, key: &[u8], p: &[u8]) -> Vec<u8> {
        let a = match self {
            Mech::Sha1 => hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY,
            Mech::Sha256 => hmac::HMAC_SHA256,
        };
        hmac::sign(&hmac::Key::new(a, key), p).as_ref().to_vec()
    }
    fn hash(self, p: &[u8]) -> Vec<u8> {
        let a = match self {
            Mech::Sha1 => &digest::SHA1_FOR_LEGACY_USE_ONLY,
            Mech::Sha256 => &digest::SHA256,
        };
        digest::digest(a, p).as_ref().to_vec()
    }
    fn stretch(self, secret: &[u8], salt: &[u8], rounds: u32) -> Vec<u8> {
        let a = match self {
            Mech::Sha1 => pbkdf2::PBKDF2_HMAC_SHA1,
            Mech::Sha256 => pbkdf2::PBKDF2_HMAC_SHA256,
        };
        let mut o = vec![0; self.len()];
        pbkdf2::derive(a, NonZeroU32::new(rounds).unwrap(), salt, secret, &mut o);
        o
    }
    /// The text that is stretched.
    fn secret(self, user: &str, pw: &str, digested: bool) -> Res<String> {
        Ok(match self {
            Mech::Sha1 if digested => pw.to_string(),
            Mech::Sha1 => hash::hex(&hash::md5(format!("{user}:mongo:{pw}").as_bytes())),
            Mech::Sha256 => prepare(pw)?,
        })
    }
    /// What to keep of a new password. `digested`: the client has already hashed it with the user's name.
    pub fn secrets(self, user: &str, pw: &str, digested: bool) -> Res<Cred> {
        let secret = self.secret(user, pw, digested)?;
        let salt = random_bytes::<28>()[..self.len() - 4].to_vec();
        let p = self.stretch(secret.as_bytes(), &salt, self.rounds());
        Ok(Cred { rounds: self.rounds(), salt, stored: self.hash(&self.hmac(&p, b"Client Key")), server: self.hmac(&p, b"Server Key") })
    }
}
fn prepare(pw: &str) -> Res<String> {
    let bad = |why| err(50692, format!("Error preflighting normalization: {why}"));
    match stringprep::saslprep(pw) {
        Ok(p) if p.is_empty() && !pw.is_empty() => bad("U_STRING_NOT_TERMINATED_WARNING"),
        Ok(p) if p.is_empty() => err(50687, "Error preflighting UTF-8 conversion: U_STRING_NOT_TERMINATED_WARNING"),
        Ok(p) => Ok(p.into()),
        Err(e) if e.to_string().contains("bidirectional") => bad("U_STRINGPREP_CHECK_BIDI_ERROR"),
        Err(e) if e.to_string().contains("unassigned") => bad("U_STRINGPREP_UNASSIGNED_ERROR"),
        Err(_) => bad("U_STRINGPREP_PROHIBITED_ERROR"),
    }
}
/// What the server keeps to check a password: neither the password nor enough to sign in with.
#[derive(Clone, Default, PartialEq)]
pub struct Cred {
    pub rounds: u32,
    pub salt: Vec<u8>,
    pub stored: Vec<u8>,
    pub server: Vec<u8>,
}
impl Cred {
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        o.i32("iterationCount", self.rounds as i32);
        o.str("salt", &base64(&self.salt));
        o.str("storedKey", &base64(&self.stored));
        o.str("serverKey", &base64(&self.server));
        o.end(d);
        o
    }
    pub fn parse(d: &[u8], m: Mech) -> Option<Cred> {
        let bin = |k| unbase64(opt_str(d, k)?);
        let c = Cred { rounds: opt_int(d, "iterationCount", 0).try_into().ok()?, salt: bin("salt")?, stored: bin("storedKey")?, server: bin("serverKey")? };
        (c.rounds > 0 && !c.salt.is_empty() && c.stored.len() == m.len() && c.server.len() == m.len()).then_some(c)
    }
}

fn made_up(cat: &Catalog, db: &str, user: &str, mech: Mech) -> Cred {
    let fake = Mech::Sha256.hmac(&cat.secret(), format!("{}.{db}.{user}", mech.name()).as_bytes());
    Cred { rounds: mech.rounds(), salt: fake[..mech.len() - 4].to_vec(), stored: vec![0; mech.len()], server: vec![0; mech.len()] }
}

/// What it takes to check a password that is given as it is, as browsers do. It is the same work for a user there is not.
pub struct Check {
    pub mech: Mech,
    user: String,
    cred: Cred,
    real: bool,
}
impl Check {
    pub fn of(cat: &Catalog, db: &str, user: &str) -> Check {
        let found = cat.users.iter().find(|u| u.db == db && u.name == user && db != "$external");
        let known = [Mech::Sha256, Mech::Sha1].into_iter().filter(|m| params::admits(m.name())).find_map(|m| Some((m, found?.cred(m)?.clone())));
        let real = known.is_some();
        let (mech, cred) = known.unwrap_or_else(|| (Mech::Sha256, made_up(cat, db, user, Mech::Sha256)));
        Check { mech, user: user.into(), cred, real }
    }
    pub fn holds(&self, pw: &str) -> bool {
        let Ok(secret) = self.mech.secret(&self.user, pw, false) else { return false };
        let p = self.mech.stretch(secret.as_bytes(), &self.cred.salt, self.cred.rounds);
        let key = self.mech.hash(&self.mech.hmac(&p, b"Client Key"));
        constant_time::verify_slices_are_equal(&key, &self.cred.stored).is_ok() && self.real
    }
}

/// One sign-in under way.
pub struct Scram {
    pub mech: Mech,
    /// It came along with hello.
    pub early: bool,
    db: String,
    user: String,
    nonce: String,
    said: String, // client-first-bare,server-first
    cred: Cred,
    /// Any of these will do as well.
    more: Vec<Cred>,
    real: bool,
    /// The client does without the empty message that otherwise ends the exchange.
    short: bool,
    /// The proof was right; the empty message is still to come.
    ok: bool,
}
pub fn auth_failed<T>() -> Res<T> {
    err(18, "Authentication failed.")
}
fn payload(p: &[u8]) -> Vec<u8> {
    binary(0, p)
}
fn text(d: &[u8]) -> Res<String> {
    let p = match get(d, b"payload") {
        Some(p) if p.t == BIN && p.v.len() >= 5 => p.v[5..].to_vec(),
        Some(p) if p.t == STR => unbase64(p.as_str().unwrap_or("")).filter(|_| p.v.len() % 4 == 1).map_or_else(|| err(10270, "invalid base64"), Ok)?,
        Some(_) => return bad("the payload of a sign-in message must be binary or text in base64"),
        None => return crate::base::err::missing("payload"),
    };
    String::from_utf8(p).or_else(|_| auth_failed())
}
impl Scram {
    pub fn start(cat: &Catalog, db: &str, body: &[u8], o: &mut Vec<u8>) -> Res<Scram> {
        let mech = match opt_str(body, "mechanism") {
            Some(m) => match Mech::of(m) {
                Some(m) if params::admits(m.name()) => m,
                Some(_) => return auth_failed(),
                None => return err(334, format!("Received authentication for mechanism {m} which is unknown or not enabled")),
            },
            None if get(body, b"mechanism").is_some() => return err(TYPE, "BSON field 'saslStart.mechanism' is the wrong type, expected type 'string'"),
            None => return crate::base::err::missing("saslStart.mechanism"),
        };
        if let Some(x) = get(body, b"options").filter(|x| x.t != DOC) {
            return err(TYPE, format!("BSON field 'saslStart.options' is the wrong type '{}', expected type 'object'", type_name(x.t)));
        }
        let msg = text(body)?;
        // "n,," then n=user,r=nonce
        let Some(bare) = msg.strip_prefix("n,,").or_else(|| msg.strip_prefix("y,,")) else { return auth_failed() };
        let Some((user, nonce)) = bare.strip_prefix("n=").and_then(|b| b.split_once(",r=")) else { return auth_failed() };
        if user.is_empty() || user.contains([',', '\0']) || nonce.len() < 6 || nonce.contains(',') {
            return auth_failed();
        }
        let user = user.replace("=2C", ",").replace("=3D", "\0"); // so that =3D2C stays =2C
        if user.contains('=') {
            return auth_failed();
        }
        let user = user.replace('\0', "=");
        let own = if (&user[..], db) == MEMBER && mech == Mech::Sha256 { keys() } else { &[] };
        let cred = match cat.users.iter().find(|u| u.db == db && u.name == user) {
            Some(u) if u.db == "$external" => return auth_failed(),
            Some(u) if u.cred(mech).is_none() => return err(334, format!("Unable to use {0} based authentication for user without any {0} credentials registered", mech.name())),
            u => u.and_then(|u| u.cred(mech)).or(own.first().map(|k| &k.cred)).cloned(),
        };
        let real = cred.is_some();
        // An unknown user gets the same answer with a made-up but steady salt, so names cannot be tried out.
        let cred = cred.unwrap_or_else(|| made_up(cat, db, &user, mech));
        let nonce = format!("{nonce}{}", base64(&random_bytes::<24>()));
        let first = format!("r={nonce},s={},i={}", base64(&cred.salt), cred.rounds);
        let s = Scram { mech, early: false, db: db.into(), nonce, said: format!("{bare},{first}"), cred, more: own.iter().skip(1).map(|k| k.cred.clone()).collect(), real, user, short: opt_bool(opt_doc(body, "options"), "skipEmptyExchange", false), ok: false };
        o.i32("conversationId", 1);
        o.bool("done", false);
        o.raw(BIN, b"payload", &payload(first.as_bytes()));
        Ok(s)
    }
    /// Checks the proof. True once the conversation is over.
    pub fn step(&mut self, body: &[u8], o: &mut Vec<u8>) -> Res<bool> {
        let msg = text(body)?;
        match get(body, b"conversationId") {
            None => return crate::base::err::missing("saslContinue.conversationId"),
            Some(c) if !matches!(c.t, I32 | I64) => return err(TYPE, format!("BSON field 'saslContinue.conversationId' is the wrong type '{}', expected type 'int'", type_name(c.t))),
            Some(c) if c.as_i64() != Some(1) => return err(17, "sasl: Mismatched conversation id"),
            _ => {}
        }
        o.i32("conversationId", 1);
        if self.ok {
            if !msg.is_empty() {
                return auth_failed();
            }
            o.bool("done", true);
            o.raw(BIN, b"payload", &payload(b""));
            return Ok(true);
        }
        let Some((rest, proof)) = msg.rsplit_once(",p=") else { return auth_failed() };
        let nonce = rest.strip_prefix("c=biws,r=").or_else(|| rest.strip_prefix("c=eSws,r="));
        let proof = unbase64(proof).filter(|p| p.len() == self.mech.len());
        let (Some(nonce), Some(proof)) = (nonce, proof) else { return auth_failed() };
        let all = format!("{},{rest}", self.said);
        let fits = |c: &&Cred| {
            let sig = self.mech.hmac(&c.stored, all.as_bytes());
            let key: Vec<u8> = proof.iter().zip(sig).map(|(a, b)| a ^ b).collect();
            constant_time::verify_slices_are_equal(&self.mech.hash(&key), &c.stored).is_ok()
        };
        let Some(cred) = [&self.cred].into_iter().chain(&self.more).find(fits) else { return auth_failed() };
        if nonce != self.nonce || !self.real {
            return auth_failed();
        }
        self.ok = true;
        o.bool("done", self.short);
        o.raw(BIN, b"payload", &payload(format!("v={}", base64(&self.mech.hmac(&cred.server, all.as_bytes()))).as_bytes()));
        Ok(self.short)
    }
    pub fn who(&self) -> (String, String) {
        (self.user.clone(), self.db.clone())
    }
}

// ---- where users may come from ----

pub fn range(s: &str) -> Res<(IpAddr, u32)> {
    let (ip, len) = s.split_once('/').map_or((s, None), |(a, b)| (a, Some(b)));
    let Ok(ip) = ip.parse::<IpAddr>() else { return bad("Invalid IP address in CIDR string") };
    let most = if ip.is_ipv4() { 32 } else { 128 };
    match len.map_or(Some(most), |l| l.parse().ok().filter(|l| *l <= most)) {
        Some(l) => Ok((ip, l)),
        None => bad("Invalid length in CIDR string"),
    }
}
pub fn within(ip: IpAddr, s: &str) -> bool {
    let bits = |ip| match ip {
        IpAddr::V4(a) => (u32::from(a) as u128) << 96,
        IpAddr::V6(a) => u128::from(a),
    };
    range(s).is_ok_and(|(net, len)| net.is_ipv4() == ip.is_ipv4() && (len == 0 || (bits(ip) ^ bits(net)) >> (128 - len) == 0))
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
            return err(162, "At least one of 'clientSource' or 'serverAddress' must be set");
        }
        for f in iter(r.v) {
            let key = String::from_utf8_lossy(f.key);
            if !matches!(f.key, b"clientSource" | b"serverAddress") {
                return err(40415, format!("{field}.{key}' is an unknown field."));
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
/// Checks the addresses in what `limits` returned.
pub fn ranges_valid(list: &[u8]) -> Res<()> {
    iter(list).flat_map(|r| iter(r.v)).flat_map(|f| iter(f.v)).try_for_each(|x| range(x.as_str().unwrap_or("")).map(|_| ()))
}
/// May this user be signed in on this connection? One entry of the user's own list has to fit, and one of each of
/// their roles' lists.
pub fn admits(cat: &Catalog, u: &User, client: IpAddr, server: IpAddr) -> bool {
    let fits = |list: &[u8]| {
        list.is_empty()
            || iter(list).any(|r| {
                let side = |k: &[u8], ip| get(r.v, k).is_none_or(|e| e.items().any(|s| within(ip, s.as_str().unwrap_or(""))));
                side(b"clientSource", client) && side(b"serverAddress", server)
            })
    };
    fits(&u.limits) && rights::closure(cat, &u.roles).iter().all(|r| rights::role(cat, r).is_none_or(|r| fits(&r.limits)))
}
/// Makes a connection one of a member again.
pub fn be_member(s: &mut Session) {
    (s.users, s.ids, s.ver) = (vec![(MEMBER.0.into(), MEMBER.1.into())], vec![MEMBER_ID], 0);
}
/// Records that a user has proved who they are.
pub fn signed_in(cat: &Catalog, sess: &mut Session, who: (String, String)) -> Res<()> {
    if (&who.0[..], &who.1[..]) == MEMBER && !keys().is_empty() && sess.ids.iter().all(is_member) {
        (sess.users, sess.ids, sess.ver) = (vec![who], vec![MEMBER_ID], 0);
        return Ok(());
    }
    let Some(u) = cat.users.iter().find(|u| u.name == who.0 && u.db == who.1) else { return auth_failed() };
    if !admits(cat, u, sess.client, sess.server) {
        return auth_failed();
    }
    if sess.ids.iter().any(|id| *id != u.id) {
        return auth_failed(); // a connection has one user at a time
    }
    sess.users = vec![who];
    sess.ids = vec![u.id];
    sess.ver = 0;
    Ok(())
}
/// The id of someone whose certificate gives the rights: no user has it.
pub const BY_CERT: [u8; 16] = [0; 16];
/// Signs in with the certificate that the connection was made with.
pub fn certificate(cat: &Catalog, sess: &mut Session, db: &str, asked: Option<&str>) -> Res<String> {
    let Some(c) = sess.cert.as_ref().filter(|c| db == "$external" && params::admits(X509) && asked.is_none_or(|a| a.is_empty() || a == c.name)) else { return auth_failed() };
    let name = c.name.clone();
    if !c.roles.is_empty() {
        if sess.ids.iter().any(|id| *id != BY_CERT) {
            return auth_failed(); // a connection has one user at a time
        }
        (sess.users, sess.ids, sess.ver) = (vec![(name.clone(), db.into())], vec![BY_CERT], 0);
        return Ok(name);
    }
    if !cat.users.iter().any(|u| u.db == db && u.name == name) {
        return err(11, format!("Could not find user \"{name}\" for db \"$external\""));
    }
    signed_in(cat, sess, (name.clone(), db.into()))?;
    Ok(name)
}
/// Signs in with the certificate by saslStart: the one step is empty, because the handshake has proved it all.
pub fn certificate_step(cat: &Catalog, sess: &mut Session, db: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    if db != "$external" {
        return err(334, format!("Unsupported mechanism '{X509}' on authentication database '{db}'"));
    }
    if !text(body)?.is_empty() {
        return auth_failed();
    }
    certificate(cat, sess, db, None)?;
    o.i32("conversationId", 1);
    o.bool("done", true);
    o.raw(BIN, b"payload", &payload(b""));
    Ok(())
}
/// The ways in which a user can sign in, as saslSupportedMechs asks for them.
pub fn mechs(cat: &Catalog, name: &str) -> Res<Vec<&'static str>> {
    let Some((db, user)) = name.split_once('.') else { return bad("UserName must contain a '.' separated database.user pair") };
    if db == "$external" && params::admits(X509) {
        return Ok(vec![X509]);
    }
    Ok(match cat.users.iter().find(|u| u.db == db && u.name == user) {
        Some(u) => u.mechs().into_iter().filter(|m| params::admits(m)).collect(),
        None => Mech::ALL.map(Mech::name).into_iter().filter(|m| params::admits(m)).collect(), // no telling that there is no such user
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn passwords() {
        assert_eq!(hash::hex(&Mech::Sha256.stretch(b"password", b"salt", 4096)), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
        assert_eq!(hash::hex(&Mech::Sha1.stretch(b"password", b"salt", 4096)), "4b007901b765489abead49d926f721d065a429c1");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(unbase64("Zm9vYmE=").unwrap(), b"fooba");
        assert_eq!(prepare("p\u{e4}\u{bd}\u{fb01} x\u{ad}").unwrap(), "p\u{e4}1\u{2044}2fi x");
        assert_eq!(prepare("a\u{7}").unwrap_err().code, 50692);
    }
    #[test]
    fn ranges() {
        let ip = |s: &str| s.parse().unwrap();
        assert!(within(ip("10.1.2.3"), "10.0.0.0/8") && within(ip("10.1.2.3"), "10.1.2.3") && within(ip("1.2.3.4"), "0.0.0.0/0"));
        assert!(!within(ip("11.1.2.3"), "10.0.0.0/8") && !within(ip("10.1.2.3"), "10.1.2.2/32") && !within(ip("10.1.2.3"), "::/0"));
        assert!(within(ip("fe80::1"), "fe80::/10") && !within(ip("::1"), "::2"));
        assert!(range("10.0.0.0/33").is_err() && range("x").is_err() && range("10.0.0.1/").is_err());
    }
}

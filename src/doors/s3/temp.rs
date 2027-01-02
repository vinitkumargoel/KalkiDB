//! Keys that end by themselves after minutes or hours. A program trades a lasting key for one, or the sign-in of a person (sts.rs), and a
//! person makes them on the dashboard, with the command temporaryS3Keys.
//!
//! Nothing is written down when one is made: all that is to be known of it is in its token, which has to come with each request, and which
//! the server has signed. So a program can have one for every phone or build, every member of a set knows them, and they outlive a restart.
//! The token names the parent: the key or the user that it was made for. What a temporary key may do is what the parent may do at that
//! moment, and of that what the policy of its own allows. The token is signed with the secret of the parent, so that it ends with it.
//!
//! Those that were ended early have to be written down, until they would have ended anyway. This is kept, with the secret for the tokens of
//! users, as that of S3 keys is: with a user of its own, whom nobody can sign in as (storage/people.rs).
use super::allow::Rights;
use super::keys::{KIND, S3Key, random};
use super::no::{No, denied, no};
use super::policy::Policy;
use super::sign::mac;
use crate::base::base64::{put_base64, read_base64};
use crate::base::clock::{careful, now_ms};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::Server;
use crate::doors::keys::{Changing, Key, ask_for_key};
use crate::doors::run;
use crate::doors::web_server::lock;
use crate::storage::people::passwords::Mech;
use crate::storage::people::{KEEPS, User};
use crate::storage::store::Catalog;
use crate::types::bson::*;
use aws_lc_rs::constant_time;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex};

pub(super) mod command;

/// The user that keeps the secret and what was ended. S3 keys have names with this beginning too.
pub const KEEPER: &str = "s3.temporary";
/// Their ids begin with this, and those of others with KALKI.
const BEGIN: &str = "KALKT";
/// What they last if nobody says it, and at least and at most, in seconds: as in S3. Behind a user there is a person, who may have left.
pub const USUAL: i64 = 3600;
pub const LEAST: i64 = 900;
pub const MOST: i64 = 7 * 86_400;
pub const MOST_OF_USER: i64 = 12 * 3600;
/// The longest policy, in characters, as in S3.
pub const LONGEST: usize = 2048;
/// So many can be ended early at a time, of those of one key or user, and by all who end their own. Whoever looks after the keys can end
/// as many again.
const MOST_ENDED_EACH: usize = 250;
const MOST_ENDED: usize = 5000;

/// What a key has that is temporary.
pub struct Temp {
    /// What came with the request, to ask later whether it still holds.
    pub token: String,
    /// What it was called when it was made.
    pub name: String,
    pub parent: Parent,
    made: i64,
    pub ends: i64,
}
#[derive(Clone, PartialEq, Debug)]
pub enum Parent {
    /// The id of an S3 key.
    Key(String),
    /// Name and database of a user.
    User(String, String),
}
impl Parent {
    /// As it stands in lists and in what was ended.
    pub fn name(&self) -> String {
        match self {
            Parent::Key(id) => id.clone(),
            Parent::User(name, db) => format!("{name}@{db}"),
        }
    }
}
/// A new one.
pub struct Made {
    pub id: String,
    pub secret: String,
    pub token: String,
    pub ends: i64,
}
/// What is asked for.
pub struct Wish<'a> {
    pub name: &'a str,
    pub seconds: i64,
    /// JSON.
    pub policy: Option<&'a str>,
}
/// Could a key have this id?
pub fn is(id: &str) -> bool {
    id.starts_with(BEGIN)
}
fn wrong() -> No {
    no("400 Bad Request", "InvalidToken", "This temporary key is not valid, or not any more: x-amz-security-token has to be the token that came with it, and what it was made for has to be there still, with the same secret. Get a new one.")
}
fn over() -> No {
    no("400 Bad Request", "ExpiredToken", "This temporary key has expired. Get a new one.")
}

// ---- the token ----

/// The secret behind the tokens of this parent. One that is made anew, or a password that is changed, ends them all.
fn of_key(k: &S3Key) -> [u8; 32] {
    mac(k.secret.as_bytes(), b"KalkiDB temporary keys")
}
fn of_user(secret: &str, u: &User) -> [u8; 32] {
    let mut all = u.id.to_vec();
    Mech::ALL.into_iter().filter_map(|m| u.cred(m)).for_each(|c| all.extend_from_slice(&c.stored));
    mac(secret.as_bytes(), &all)
}
fn secret_of(by: &[u8; 32], said: &[u8]) -> String {
    hex(&mac(&mac(by, b"secret"), said))[..40].into()
}
fn write(by: &[u8; 32], said: &[u8]) -> String {
    let mut o = vec![];
    put_base64(&[&mac(&mac(by, b"token"), said)[..], said].concat(), true, &mut o);
    String::from_utf8(o).unwrap_or_default()
}
/// The signature of a token, and what it says. Nobody has compared them yet.
fn read(token: &str) -> Option<([u8; 32], Vec<u8>)> {
    let mut b = vec![];
    read_base64(token.as_bytes(), true, &mut b).ok()?;
    let said = b.split_off(32.min(b.len()));
    validate_sent(&said).ok().filter(|d| d.len() == said.len())?;
    Some((b.try_into().ok()?, said))
}
fn holds(by: &[u8; 32], sign: &[u8; 32], said: &[u8]) -> bool {
    constant_time::verify_slices_are_equal(&mac(&mac(by, b"token"), said), sign).is_ok()
}
fn make(by: &[u8; 32], parent: &Parent, user: [u8; 16], most: i64, until: Option<i64>, era: i64, w: &Wish) -> Result<Made, No> {
    let wrong = |why: String| no("400 Bad Request", "ValidationError", why);
    if !(LEAST..=most).contains(&w.seconds) {
        return Err(wrong(format!("This key can last from {LEAST} to {most} seconds.")));
    }
    if let Some(p) = w.policy {
        if p.chars().count() > LONGEST {
            return Err(no("400 Bad Request", "PackedPolicyTooLarge", format!("The policy can have {LONGEST} characters.")));
        }
        Policy::read(p).map_err(|e| no("400 Bad Request", "MalformedPolicyDocument", e))?;
    }
    let id = format!("{BEGIN}{}", random(20 - BEGIN.len(), b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"));
    // (seconds, as the answer has no more)
    let now = now_ms();
    let ends = (now / 1000 + w.seconds) * 1000;
    let ends = until.map_or(ends, |t| ends.min(t));
    let said = doc(|o| {
        o.str("id", &id);
        match parent {
            Parent::Key(k) => o.str("key", k),
            Parent::User(name, db) => {
                o.str("user", name);
                o.str("db", db);
            }
        }
        o.bin("of", 4, &user);
        o.date("made", now);
        o.i64(ERA, era);
        o.date("ends", ends);
        o.str("name", w.name);
        if let Some(p) = w.policy {
            o.str("policy", p);
        }
    });
    let made = Made { secret: secret_of(by, &said), token: write(by, &said), id, ends };
    seen(&made.id, w.name, parent, now, ends, None);
    Ok(made)
}
/// One for whoever has this key.
pub fn from_key(srv: &Server, k: &S3Key, w: &Wish) -> Result<Made, No> {
    if k.temp.is_some() {
        return Err(denied("A temporary key can't make another one. Use the lasting key or the sign-in that it came from."));
    }
    let parent = Parent::Key(k.id.clone());
    make(&of_key(k), &parent, k.key.user, MOST, k.key.expires, era(srv, &parent)?, w)
}
/// One for this user, who has just proved who they are.
pub fn from_user(srv: &Server, u: &User, w: &Wish) -> Result<Made, No> {
    let secret = own_secret(srv)?;
    let parent = Parent::User(u.name.clone(), u.db.clone());
    make(&of_user(&secret, u), &parent, u.id, MOST_OF_USER, None, era(srv, &parent)?, w)
}
/// The key with this id, if the token belongs to it and it still holds. What it may do is looked up now.
pub fn find(srv: &Server, id: &str, token: &str) -> Result<S3Key, No> {
    let (sign, said) = read(token).ok_or_else(wrong)?;
    let (text, time) = (|k| opt_str(&said, k), |k: &[u8]| get(&said, k).filter(|e| e.t == DATE).map(|e| e.millis()));
    let (by, parent, mut key, mut rights) = if let Some(k) = text("key") {
        // (a temporary key is not kept, so this finds a lasting one)
        let k = S3Key::find(srv, k).ok_or_else(wrong)?;
        (of_key(&k), Parent::Key(k.id.clone()), k.key, k.rights)
    } else {
        let (name, db) = (text("user").ok_or_else(wrong)?, text("db").unwrap_or(""));
        let cat = srv.db.catalog()?;
        let u = cat.users.iter().find(|u| u.name == name && u.db == db && u.settings_field().is_none()).ok_or_else(wrong)?;
        let secret = kept(&cat).and_then(|d| opt_str(d, KEEPS.secret)).filter(|s| !s.is_empty()).ok_or_else(wrong)?;
        // (no id: there is no key that something could be written down for)
        let mut key = Key::with(&KIND, String::new(), name);
        key.user = u.id;
        (of_user(secret, u), Parent::User(name.into(), db.into()), key, Rights::of_user(&cat, u))
    };
    // (from here on, what the token says is what this server has said)
    let user = get(&said, b"of").is_some_and(|b| b.t == BIN && b.v.ends_with(&key.user));
    if !holds(&by, &sign, &said) || !user || text("id") != Some(id) {
        return Err(wrong());
    }
    let (Some(made), Some(ends)) = (time(b"made"), time(b"ends")) else { return Err(wrong()) };
    if ends <= now_ms() {
        return Err(over());
    }
    if is_ended(srv, id, &parent, made, get(&said, ERA.as_bytes()).map(|e| e.as_i64().unwrap_or(0)))? {
        return Err(no("400 Bad Request", "InvalidToken", "This temporary key was ended early. Get a new one, if you still may."));
    }
    // (all that its own policy does is to take away)
    if let Some(p) = text("policy") {
        rights.within.push(Arc::new(Policy::read(p).map_err(|_| wrong())?));
    }
    let name = text("name").unwrap_or("").to_string();
    key.label = format!("{} / {name}", if key.label.is_empty() { &key.owner } else { &key.label });
    Ok(S3Key::temporary(id, secret_of(&by, &said), key, rights, Temp { token: token.into(), name, parent, made, ends }))
}
/// Whoever is behind a request: the same as when it was let in. `token`: what came as x-amz-security-token.
pub fn any(srv: &Server, id: &str, token: Option<&str>) -> Result<S3Key, No> {
    match token.filter(|t| !t.is_empty()) {
        Some(t) if is(id) => find(srv, id, t),
        Some(_) => Err(no("400 Bad Request", "InvalidToken", "This key is a lasting one, which has no session token. Leave x-amz-security-token out, or use the id that came with the token.")),
        None if is(id) => Err(no("403 Forbidden", "InvalidAccessKeyId", "This is a temporary key, and its session token is missing. Programs take it as aws_session_token or AWS_SESSION_TOKEN.")),
        None => S3Key::find(srv, id).ok_or_else(|| no("403 Forbidden", "InvalidAccessKeyId", "There is no key with this id.")),
    }
}
impl Temp {
    /// Notes a request with it, for the list.
    pub fn used(&self, id: &str, from: IpAddr) {
        seen(id, &self.name, &self.parent, self.made, self.ends, Some(from));
    }
}

// ---- what is kept ----

fn kept(cat: &Catalog) -> Option<&[u8]> {
    KIND.settings(KIND.user(cat, KEEPER.strip_prefix(KEEPS.user)?).ok()?)
}
struct Ended {
    /// The id of a temporary key, or the name of a parent: then all that were made before this are meant.
    what: String,
    at: i64,
    /// Nothing that is meant lasts longer.
    until: i64,
    /// The parent of the temporary key, if this server knew it.
    of: String,
    /// Which time it was that all of this parent's were ended.
    era: i64,
}
/// The field of a token that says what its maker knew of when all keys of this parent were ended last. Clocks can't tell which of them were made
/// before that: those of two servers differ, and one may be set back.
const ERA: &str = "era";
/// So long what was ended is remembered after the end that it would have had: for that long a clock may be wrong.
const AFTER: i64 = 7 * 86_400_000;
fn ended(d: &[u8]) -> Vec<Ended> {
    let time = |e: &El, k: &[u8]| get(e.v, k).filter(|t| t.t == DATE).map_or(0, |t| t.millis());
    get(d, b"ended").filter(|l| l.t == ARRAY).iter().flat_map(|l| l.items()).filter_map(|e| Some(Ended { what: opt_str(e.v, "what")?.into(), at: time(&e, b"at"), until: time(&e, b"until"), of: opt_str(e.v, "of").unwrap_or("").into(), era: opt_int(e.v, ERA, 0) })).collect()
}
/// When all keys of this parent were ended last. 0: never.
fn era(srv: &Server, parent: &Parent) -> Result<i64, No> {
    let cat = srv.db.catalog()?;
    let parent = parent.name();
    Ok(kept(&cat).map(ended).unwrap_or_default().iter().find(|e| e.what == parent).map_or(0, |e| e.era))
}
/// `era`: what the token says. None: it is of an older version, which went by the clock.
fn is_ended(srv: &Server, id: &str, parent: &Parent, made: i64, era: Option<i64>) -> Result<bool, No> {
    let cat = srv.db.catalog()?;
    let Some(l) = kept(&cat).and_then(|d| get(d, b"ended")).filter(|l| l.t == ARRAY && l.v.len() > 5) else { return Ok(false) };
    let parent = parent.name();
    Ok(l.items().any(|e| {
        let what = opt_str(e.v, "what");
        let before = || match (era, opt_int(e.v, ERA, 0)) {
            (Some(had), now @ 1..) => had != now,
            _ => get(e.v, b"at").is_none_or(|t| made <= t.millis()),
        };
        what == Some(id) || what == Some(&parent) && before()
    }))
}
fn own_secret(srv: &Server) -> Res<String> {
    let there = || Ok::<_, Err>(kept(&*srv.db.catalog()?).and_then(|d| opt_str(d, KEEPS.secret)).filter(|s| !s.is_empty()).map(String::from));
    if let Some(s) = there()? {
        return Ok(s);
    }
    keep(srv, |_| Ok(()))?;
    there()?.ok_or_else(|| fault(BAD_VALUE, "The secret for temporary keys could not be kept."))
}
/// Changes what was ended, and sees to it that there is a secret.
fn keep(srv: &Server, f: impl FnOnce(&mut Vec<Ended>) -> Res<()>) -> Res<()> {
    let _alone = Changing::begin(KEEPER)?;
    let (there, secret, mut all) = {
        let cat = srv.db.catalog()?;
        let d = kept(&cat);
        // (it comes back from a dump without its secret)
        let secret = d.and_then(|d| opt_str(d, KEEPS.secret)).filter(|s| !s.is_empty()).map(String::from);
        (cat.users.iter().any(|u| u.name == KEEPER && u.db == "$external"), secret, d.map(ended).unwrap_or_default())
    };
    // (by the careful clock: one that is ahead for a moment must not bring back what was ended)
    all.retain(|e| e.until > careful() - AFTER);
    f(&mut all)?;
    let body = doc(|o| {
        o.str(if there { "updateUser" } else { "createUser" }, KEEPER);
        if !there {
            o.raw(ARRAY, b"roles", EMPTY);
        }
        let one = |e: &Ended| {
            V::own(
                DOC,
                doc(|o| {
                    o.str("what", &e.what);
                    o.date("at", e.at);
                    o.date("until", e.until);
                    if !e.of.is_empty() {
                        o.str("of", &e.of);
                    }
                    if e.era != 0 {
                        o.i64(ERA, e.era);
                    }
                }),
            )
        };
        let keeps = doc(|o| {
            o.str(KEEPS.secret, &secret.unwrap_or_else(|| hex(&random_bytes::<32>())));
            o.raw(ARRAY, b"ended", &V::array(all.iter().map(one)).b);
        });
        o.doc("customData", &doc(|o| o.doc(KEEPS.field, &keeps)));
        o.str("$db", "$external");
    });
    ask_for_key(srv, &mut run::own_session(srv), &body).map(|_| ())
}
/// Ends one early, by its id, or all that this parent has now. `of`: the parent, if that is known. `own`: it is the parent who ends it.
pub fn end(srv: &Server, what: &str, of: &str, own: bool, until: i64) -> Res<()> {
    keep(srv, |all| add_ended(all, what, of, own, until))?;
    for (id, s) in lock(&SEEN).iter_mut() {
        s.ended |= id == what || s.parent.name() == what;
    }
    Ok(())
}

fn add_ended(all: &mut Vec<Ended>, what: &str, of: &str, own: bool, until: i64) -> Res<()> {
    let whole = what == of;
    // (with all of them ended, nobody needs to remember single ones)
    all.retain(|e| e.what != what && !(whole && e.of == of));
    if !whole && !of.is_empty() && all.iter().filter(|e| e.of == of).count() >= MOST_ENDED_EACH {
        return bad(format!("{MOST_ENDED_EACH} temporary keys of {of} have been ended early already. End all of them that there are now, with of: \"{of}\"."));
    }
    if all.len() >= if own { MOST_ENDED } else { 2 * MOST_ENDED } {
        return bad(format!("{} temporary keys have been ended early already. Stop the key or change the user that they come from.", all.len()));
    }
    // (any other number than before will do, and one that no clock can bring back)
    let era = if whole || of.is_empty() { (rd64(&random_bytes::<8>()) >> 1).max(1) as i64 } else { 0 };
    all.push(Ended { what: what.into(), at: now_ms(), until, of: of.into(), era });
    Ok(())
}

// ---- those that this server has seen ----

/// For the list: nothing depends on it. It begins anew with the server.
pub struct Seen {
    pub name: String,
    pub parent: Parent,
    pub made: i64,
    pub ends: i64,
    pub calls: i64,
    pub last: i64,
    pub from: Option<IpAddr>,
    pub ended: bool,
}
const MOST_SEEN: usize = 5000;
static SEEN: LazyLock<Mutex<HashMap<String, Seen>>> = LazyLock::new(Mutex::default);
fn seen(id: &str, name: &str, parent: &Parent, made: i64, ends: i64, from: Option<IpAddr>) {
    let mut all = lock(&SEEN);
    if all.len() >= MOST_SEEN && !all.contains_key(id) {
        let now = now_ms();
        all.retain(|_, s| s.ends > now && !s.ended);
        // (there are many: the one that ends first makes room)
        if all.len() >= MOST_SEEN
            && let Some(first) = all.iter().min_by_key(|s| s.1.ends).map(|s| s.0.clone())
        {
            all.remove(&first);
        }
    }
    let s = all.entry(id.into()).or_insert_with(|| Seen { name: name.into(), parent: parent.clone(), made, ends, calls: 0, last: 0, from: None, ended: false });
    if from.is_some() {
        (s.calls, s.last, s.from) = (s.calls + 1, now_ms(), from);
    }
}
/// Tells the log.
pub fn tell(m: &Made, name: &str, parent: &Parent, from: IpAddr) {
    report::say('I', "ACCESS", &format!("temporary S3 key {} ({name}) made for {} at {from}, lasts {} min", m.id, parent.name(), (m.ends - now_ms() + 59_999) / 60_000));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nobody_keeps_others_from_ending_theirs() {
        let mut all = vec![];
        let mut ends = |what: &str, of: &str, own| add_ended(&mut all, what, of, own, i64::MAX).is_ok();
        assert_eq!((0..MOST_ENDED_EACH + 50).filter(|n| ends(&format!("K{n}"), "eve@a", true)).count(), MOST_ENDED_EACH);
        // (the others can, and so can eve, all at once)
        assert!(ends("X", "ann@a", true) && ends("eve@a", "eve@a", true) && ends("K1", "eve@a", true));
        assert_eq!(all.len(), 3);
        for n in 0..MOST_ENDED {
            _ = add_ended(&mut all, &format!("L{n}"), &format!("u{n}@a"), true, i64::MAX);
        }
        assert!(add_ended(&mut all, "M", "ann@a", true, i64::MAX).is_err() && add_ended(&mut all, "M", "ann@a", false, i64::MAX).is_ok());
    }
    fn made(by: &[u8; 32], w: &Wish) -> Made {
        make(by, &Parent::Key("KALKIX".into()), [3; 16], MOST, None, 0, w).unwrap_or_else(|e| panic!("{e:?}"))
    }
    #[test]
    fn a_token_holds_for_what_it_says() {
        let by = [1; 32];
        let m = made(&by, &Wish { name: "phone", seconds: 900, policy: None });
        assert!(m.id.len() == 20 && is(&m.id) && m.secret.len() == 40);
        let (sign, said) = read(&m.token).unwrap();
        assert!(holds(&by, &sign, &said) && !holds(&[2; 32], &sign, &said) && secret_of(&by, &said) == m.secret);
        assert_eq!(opt_str(&said, "key"), Some("KALKIX"));
        assert!(!String::from_utf8_lossy(&said).contains(&m.secret));
        // no byte of it can be another
        let mut b = vec![];
        read_base64(m.token.as_bytes(), true, &mut b).unwrap();
        for i in 0..b.len() {
            b[i] ^= 1;
            let mut t = vec![];
            put_base64(&b, true, &mut t);
            assert!(read(std::str::from_utf8(&t).unwrap()).is_none_or(|(sign, said)| !holds(&by, &sign, &said)), "{i}");
            b[i] ^= 1;
        }
        assert!(["", "a", "AAAA", &m.token[..60], &m.token[4..], "ü"].iter().all(|t| read(t).is_none()));
    }
    #[test]
    fn how_long_they_last() {
        let ask = |seconds, until| make(&[1; 32], &Parent::Key("a".into()), [3; 16], MOST_OF_USER, until, 0, &Wish { name: "", seconds, policy: None });
        let now = now_ms();
        assert!((now + 899_000..now + 901_000).contains(&ask(900, None).unwrap().ends));
        assert_eq!(ask(3600, Some(now + 5000)).unwrap().ends, now + 5000);
        assert!([0, -1, 899, MOST_OF_USER + 1, i64::MAX].iter().all(|s| ask(*s, None).is_err()));
    }
}

//! Who may use the S3 door: a key has an id and a secret, and says what it may do in which buckets. doors/keys.rs says what every key has;
//! here is what this kind may do, and the command manageS3Keys, with which the dashboard and scripts make them.
//!
//! A signature can only be checked by someone who has the secret itself, so a fingerprint is not enough: it is kept as it is, with the user
//! of the key. storage/people.rs sees to it that nobody is shown it. Whoever can read the server's files or its backups can read it there.
use super::no::{No, busy, denied};
use super::temp::{self, Parent, Temp};
use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::report;
use crate::base::threads::STACK;
use crate::commands::auth;
use crate::commands::cmd::{Cx, Server, Session};
use crate::doors::{alerts, files};
use crate::doors::keys::{Barred, Changing, Key, Kind, put_sources, sources};
use crate::doors::limits::{Meter, Unknown};
use crate::doors::run;
use crate::doors::web_server::{Peer, lock};
use crate::storage::people::{KEEPS, User};
use crate::replication::files::elsewhere;
use crate::storage::store::Catalog;
use crate::types::bson::*;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, LazyLock, Mutex};

pub(super) static KIND: Kind = Kind { user: KEEPS.user, key: "KALKI", field: KEEPS.field, gone: "There is no such key any more." };
const MOST_PLACES: usize = 200;
/// The id and the secret are as long as those of AWS, since some programs count.
const ID_LEN: usize = 20;
const SECRET_LEN: usize = 40;

/// What a key may do in a bucket. Each may do what those before it may.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Level {
    /// Get files and list them.
    Read,
    /// Store and delete them.
    Write,
    /// Make and delete the bucket itself, and change its settings.
    Manage,
}
const LEVELS: [(&str, Level); 3] = [("read", Level::Read), ("write", Level::Write), ("manage", Level::Manage)];
/// A bucket, and how much is allowed there. None: all buckets, also later ones.
type Place = (Option<String>, Level);

/// A key with its secret, for checking a signature. Whether it may come in now is asked after that, with `barred`.
pub struct S3Key {
    pub id: String,
    pub secret: String,
    pub(super) key: Key,
    pub(super) places: Vec<Place>,
    /// What a key has that ends by itself (temp.rs).
    pub temp: Option<Temp>,
}
impl S3Key {
    /// The one with this id. None: there is none, or it has lost its secret, as one that comes from a dump has.
    pub fn find(srv: &Server, id: &str) -> Option<S3Key> {
        let cat = srv.db.catalog().ok()?;
        let u = KIND.user(&cat, id).ok()?;
        S3Key::of(u).filter(|k| !k.secret.is_empty() && u.roles.iter().any(|r| *r.0 == u.name && r.1 == "admin"))
    }
    /// None: an ordinary user.
    fn of(u: &User) -> Option<S3Key> {
        // (three of them are no keys: they keep what events are signed with, the settings of alerts, and the secret of temporary keys)
        let d = KIND.settings(u).filter(|_| u.name != files::events::KEEPER && u.name != alerts::KEEPER && u.name != temp::KEEPER)?;
        let key = Key::of(&KIND, u, d)?;
        Some(S3Key { id: key.id.clone(), secret: opt_str(d, KEEPS.secret).unwrap_or("").into(), key, places: places(d).unwrap_or_default(), temp: None })
    }
    fn new(by: &str) -> S3Key {
        let id = format!("{}{}", KIND.key, random(ID_LEN - KIND.key.len(), b"ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"));
        S3Key { id: id.clone(), secret: secret(), key: Key::with(&KIND, id, by), places: vec![], temp: None }
    }
    /// One that isn't kept anywhere, has no id and may do nothing.
    pub fn nobody() -> S3Key {
        S3Key { id: String::new(), secret: String::new(), key: Key::with(&KIND, String::new(), ""), places: vec![], temp: None }
    }
    pub fn label(&self) -> &str {
        &self.key.label
    }
    /// May it do this there? `bucket`: None asks whether it may in all buckets.
    pub fn may(&self, bucket: Option<&str>, level: Level) -> bool {
        self.places.iter().any(|(b, l)| *l >= level && (b.is_none() || b.as_deref() == bucket))
    }
    /// Says later whether this key may still do these things in these buckets: whether it is there, with the same secret, and not stopped. A
    /// request that takes long asks each time before it changes something (files/which.rs).
    pub fn still(&self, srv: &Arc<Server>, from: &Peer, needs: Vec<(String, Level)>) -> files::Still {
        let (srv, id, token, secret, user, client, server) = (srv.clone(), self.id.clone(), self.temp.as_ref().map(|t| t.token.clone()), self.secret.clone(), self.key.user, from.client, from.server);
        Arc::new(move || {
            let cat = srv.db.catalog()?;
            let now = temp::any(&srv, &id, token.as_deref()).ok().filter(|k| k.key.user == user && k.secret == secret && k.barred(&cat, client, server).is_none());
            if now.is_some_and(|k| needs.iter().all(|(b, l)| k.may(Some(b), *l))) { Ok(()) } else { err(UNAUTHORIZED, "This key may not do that any more.") }
        })
    }
    /// The lasting key or the user that a temporary key comes from, and for others the key itself: all of one share what one may take.
    pub fn behind(&self) -> String {
        self.temp.as_ref().map_or(self.id.clone(), |t| t.parent.name())
    }
    fn barred(&self, cat: &Catalog, client: IpAddr, server: IpAddr) -> Option<Barred> {
        match &self.temp {
            Some(t) if t.ends <= now_ms() => Some(Barred::Expired),
            Some(Temp { parent: Parent::User(..), .. }) => (!cat.users.iter().any(|u| u.id == self.key.user && auth::admits(cat, u, client, server))).then_some(Barred::Address),
            _ => self.key.barred(cat, client, server),
        }
    }
    /// Lets it in, or says why it can't come in now. Its signature is right.
    pub fn enter(&self, srv: &Arc<Server>, from: &Peer) -> Result<(), No> {
        let barred = self.barred(&*srv.db.catalog().map_err(|_| busy())?, from.client, from.server);
        let mut all = lock(&USES);
        // (those of deleted keys)
        if all.len() > 10_000 {
            all.retain(|_, u| !u.told.is_over());
        }
        let u = all.entry(self.key.user).or_default();
        let why = match barred {
            None => {
                if let Some(t) = &self.temp {
                    t.used(&self.id, from.client);
                }
                (u.calls, u.last) = (u.calls + 1, now_ms());
                if u.last - u.kept >= KEPT_EVERY {
                    u.kept = u.last;
                    drop(all);
                    self.keep_use(srv);
                }
                return Ok(());
            }
            Some(Barred::Stopped) if self.temp.is_some() => "The key that this temporary key comes from has been stopped.",
            Some(Barred::Stopped) => "This key has been stopped.",
            Some(Barred::Expired) => "This key has expired.",
            Some(Barred::Address) => "This key may not be used from this address.",
        };
        let tells = u.told.tells();
        drop(all);
        if tells {
            report::say('W', "ACCESS", &format!("s3: refused {} ({}) from {}: {why}", self.id, self.key.label, from.client));
        }
        Err(denied(why))
    }

    /// Writes down that it is used now. The request need not wait for that. A member that is not primary can't write, and doesn't.
    fn keep_use(&self, srv: &Arc<Server>) {
        // (behind a temporary key there may be a user, of whom nothing is kept here)
        if self.key.id.is_empty() {
            return;
        }
        let (srv, id) = (srv.clone(), self.key.id.clone());
        let write = move || {
            if elsewhere(&srv).is_none()
                && let Err(e) = files::Files::new(&srv).used(&id, now_ms())
            {
                report::say('W', "ACCESS", &format!("s3: when the key {id} was used can't be written down: {}", e.msg));
            }
        };
        // (without a thread it is written an hour later)
        let _ = std::thread::Builder::new().name("files".into()).stack_size(STACK).spawn(write);
    }

    // ---- what is kept ----

    fn to_doc(&self) -> Vec<u8> {
        doc(|o| {
            self.key.put(o);
            o.str(KEEPS.secret, &self.secret);
            self.put_settings(o);
        })
    }
    /// What the list shows as well.
    fn put_settings(&self, o: &mut Vec<u8>) {
        let one = |(bucket, level): &Place| {
            V::own(
                DOC,
                doc(|o| {
                    match bucket {
                        Some(b) => o.str("bucket", b),
                        None => o.raw(NULL, b"bucket", &[]),
                    }
                    o.str("level", LEVELS.iter().find(|l| l.1 == *level).map_or("", |l| l.0));
                }),
            )
        };
        o.raw(ARRAY, b"access", &V::array(self.places.iter().map(one)).b);
        o.bool("stopped", self.key.stopped);
    }
    /// The privileges of its role. The door runs no command as this user, so they let nobody in; but whoever makes a key has to have the
    /// right to give them away.
    fn privileges(&self) -> Vec<u8> {
        let writes = self.places.iter().any(|p| p.1 >= Level::Write);
        let can = if writes { &["find", "insert", "update", "remove"][..] } else { &["find"] };
        let one = doc(|o| {
            o.doc(
                "resource",
                &doc(|o| {
                    o.str("db", files::DB);
                    o.str("collection", "");
                }),
            );
            o.raw(ARRAY, b"actions", &V::array(can.iter().map(|a| V::str(a))).b);
        });
        V::array([V::own(DOC, one)]).b.into_owned()
    }
    fn save(&self, srv: &Server, sess: &mut Session, new: bool, from: Option<&[u8]>) -> Res<()> {
        from.map_or(Ok(()), auth::ranges_valid)?;
        self.key.save(srv, sess, new, &self.privileges(), &self.to_doc(), from)
    }
    fn set(&mut self, d: &[u8]) -> Res<()> {
        self.key.set(d)?;
        self.places = places(d)?;
        if self.places.is_empty() || self.places.len() > MOST_PLACES {
            return bad(format!("A key needs from 1 to {MOST_PLACES} buckets that it may use, or {{bucket: null}} for all."));
        }
        Ok(())
    }
}
fn places(d: &[u8]) -> Res<Vec<Place>> {
    let one = |e: El| {
        // whoever leaves out or mistypes "bucket" would open all of them
        let fits = iter(e.v).all(|x| matches!((x.key, x.t), (b"bucket", STR | NULL) | (b"level", STR)));
        let Some(b) = get(e.v, b"bucket").filter(|_| fits) else { return bad("\"access\" has a list of {bucket, level}. The bucket is a name, or null for all buckets.") };
        if let Some(b) = b.as_str().filter(|b| b.is_empty() || b.len() > 63 || !b.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'-'))) {
            return bad(format!("\"{b}\" is no name of a bucket."));
        }
        let word = opt_str(e.v, "level").unwrap_or("");
        let Some(level) = LEVELS.iter().find(|l| l.0 == word) else { return bad(format!("\"{word}\" is nothing that a key may do: it is read, write or manage.")) };
        Ok((b.as_str().map(str::to_string), level.1))
    };
    get(d, b"access").filter(|a| a.t == ARRAY).iter().flat_map(|a| a.items()).map(one).collect()
}
/// Letters that nobody can guess. A byte that would favour some of them is passed over.
pub(super) fn random(n: usize, letters: &[u8]) -> String {
    let even = 256 - 256 % letters.len();
    let all = std::iter::repeat_with(random_bytes::<64>).flatten().map(usize::from).filter(|b| *b < even);
    all.map(|b| letters[b % letters.len()] as char).take(n).collect()
}
/// (AWS has + and / in them too, which some programs get wrong in links and settings.)
fn secret() -> String {
    random(SECRET_LEN, b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789")
}

// ---- how they are used ----

/// What is known of a key while the server runs.
#[derive(Default)]
struct Use {
    calls: i64,
    /// When it was used last, in milliseconds. 0: not yet.
    last: i64,
    /// The same as it was written to the disk last.
    kept: i64,
    told: Meter,
}
/// When a key was used last is written down so often, in milliseconds: it is there after a restart, but may be so old then.
const KEPT_EVERY: i64 = 3_600_000;
/// By the user of each. Static, as a command has no way to the doors; the ids of users are random, so databases that share a process don't
/// get into each other's way.
static USES: LazyLock<Mutex<HashMap<[u8; 16], Use>>> = LazyLock::new(Mutex::default);
/// Requests with keys that nobody has.
static UNKNOWN: LazyLock<Unknown> = LazyLock::new(Unknown::default);

/// Tells the log of a request whose signature was refused, if that was for its key.
pub fn refused(no: No, from: &Peer) -> No {
    if matches!(no.code, "InvalidAccessKeyId" | "SignatureDoesNotMatch")
        && let Some(n) = UNKNOWN.count()
    {
        report::say('W', "ACCESS", &format!("s3: {n} with a key that nobody has or a wrong secret, the last one from {}", from.client));
    }
    no
}

// ---- the command ----

const FIELDS: [&str; 5] = ["label", "access", "expires", "from", "stopped"];

/// The command manageS3Keys: "list", "create", "update", "renew" and "delete". Only "create" and "renew" tell a secret, and only the new
/// one. Nothing that it doesn't understand passes silently, as a key could then do more than was meant.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    const ACTIONS: [&str; 5] = ["create", "list", "update", "renew", "delete"];
    if part() != Part::None {
        return bad("S3 keys can't be used with a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("S3 keys need a server that asks for a sign-in. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageS3Keys has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let done = run::as_sender(cx, "manageS3Keys", |srv, sess, o| {
        run::may_see_users(srv, sess, body)?;
        match what {
            "list" => list(srv, &files::uses(srv), o),
            "create" => create(srv, sess, &by, body, o),
            _ => change(srv, sess, what, &by, body, o),
        }
    })?;
    o.extend(done);
    Ok(())
}
/// Is there nothing in the command that this action doesn't know?
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    let made = matches!(what, "create" | "update");
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"id" => !matches!(what, "create" | "list") && e.t == STR,
            b"label" => made && e.t == STR,
            b"access" => made && e.t == ARRAY && iter(e.v).all(|x| x.t == DOC),
            b"expires" => made && (e.t == DATE && e.millis() > now_ms() || e.t == NULL),
            b"from" => made && e.t == ARRAY && iter(e.v).all(|x| x.t == STR),
            b"stopped" => what == "update" && e.t == BOOL,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. A key takes label, access: [{{bucket, level}}], expires (a date to come) and from (a list of addresses), and \"update\" stopped as well; all but \"create\" and \"list\" take its id.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    Ok(())
}
fn tell(k: &S3Key, what: &str, by: &str) {
    report::say('I', "ACCESS", &format!("S3 key {} ({}) {what} by {by}", k.id, k.key.label));
}
/// `before`: when each key was used last, as it was written down.
fn list(srv: &Server, before: &HashMap<String, i64>, o: &mut Vec<u8>) -> Res<()> {
    let cat = srv.db.catalog()?;
    let uses = lock(&USES);
    let all = cat.users.iter().filter_map(|u| Some((S3Key::of(u)?, u))).map(|(k, u)| {
        let d = doc(|o| {
            k.key.show(o);
            k.put_settings(o);
            put_sources(u, o);
            if k.secret.is_empty() {
                o.bool("renew", true);
            }
            let (calls, last) = uses.get(&u.id).map_or((0, 0), |u| (u.calls, u.last));
            let last = last.max(before.get(&k.id).copied().unwrap_or(0));
            o.i64("calls", calls);
            if last != 0 {
                o.date("last", last);
            }
        });
        V::own(DOC, d)
    });
    o.raw(ARRAY, b"keys", &V::array(all).b);
    Ok(())
}
fn create(srv: &Server, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let mut k = S3Key::new(by);
    k.set(body)?;
    k.save(srv, sess, true, Some(&sources(body)))?;
    tell(&k, "made", by);
    o.str("id", &k.id);
    o.str("secret", &k.secret);
    Ok(())
}
/// What a change says, and for the rest what the key has.
fn completed(k: &S3Key, cat: &Catalog, body: &[u8]) -> Vec<u8> {
    let old = doc(|o| {
        k.key.show(o);
        k.put_settings(o);
        cat.users.iter().filter(|u| u.id == k.key.user).for_each(|u| put_sources(u, o));
    });
    doc(|o| FIELDS.iter().filter_map(|f| get(body, f.as_bytes()).or(get(&old, f.as_bytes()))).for_each(|e| o.el(&e)))
}
fn change(srv: &Server, sess: &mut Session, what: &str, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let id = opt_str(body, "id").unwrap_or("");
    let _alone = Changing::begin(id)?;
    // (the commands that change it need the catalog)
    let (mut k, all) = {
        let cat = srv.db.catalog()?;
        let Some(k) = S3Key::of(KIND.user(&cat, id)?) else { return err(USER_NOT_FOUND, KIND.gone) };
        let all = completed(&k, &cat, body);
        (k, all)
    };
    let done = match what {
        "update" => {
            k.set(&all)?;
            k.key.stopped = opt_bool(&all, "stopped", true);
            k.save(srv, sess, false, Some(&sources(&all)))?;
            match get(body, b"stopped") {
                Some(e) if e.truthy() => "stopped",
                Some(_) => "started",
                None => "changed",
            }
        }
        "renew" => {
            k.secret = secret();
            k.save(srv, sess, false, None)?;
            o.str("id", &k.id);
            o.str("secret", &k.secret);
            "renewed"
        }
        _ => {
            k.key.delete(srv, sess)?;
            lock(&USES).remove(&k.key.user);
            files::unused(srv, &k.id);
            "deleted"
        }
    };
    tell(&k, done, by);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::keys::tests::{some, user_of};
    fn key(places: Vec<Place>) -> S3Key {
        S3Key { id: "a".into(), secret: "hush".into(), key: some(&KIND), places, temp: None }
    }
    #[test]
    fn what_a_key_may() {
        let k = key(vec![(Some("a".into()), Level::Read), (Some("b".into()), Level::Write)]);
        assert!(k.may(Some("a"), Level::Read) && !k.may(Some("a"), Level::Write) && k.may(Some("b"), Level::Read) && k.may(Some("b"), Level::Write));
        assert!(!k.may(Some("b"), Level::Manage) && !k.may(Some("c"), Level::Read) && !k.may(None, Level::Read));
        let all = key(vec![(None, Level::Write)]);
        assert!(all.may(None, Level::Write) && all.may(Some("x"), Level::Write) && !all.may(Some("x"), Level::Manage));
        assert!(!key(vec![]).may(Some("a"), Level::Read));
    }
    #[test]
    fn settings_come_back() {
        let k = key(vec![(Some("a".into()), Level::Read), (None, Level::Manage)]);
        let u = user_of(&k.key, &k.to_doc());
        let b = S3Key::of(&u).unwrap();
        assert!(b.to_doc() == k.to_doc() && b.places == k.places && b.secret == "hush");
        // whatever is missing is not allowed
        let none = S3Key::of(&user_of(&k.key, EMPTY)).unwrap();
        assert!(none.key.stopped && none.places.is_empty() && none.secret.is_empty());
        assert!(S3Key::of(&User { db: "admin".into(), ..u }).is_none());
    }
    #[test]
    fn mistakes_open_nothing() {
        let read = |bucket: V, name: &str, level: &str| {
            let one = doc(|o| {
                o.raw(bucket.t, name.as_bytes(), &bucket.b);
                o.str("level", level);
            });
            places(&doc(|o| o.raw(ARRAY, b"access", &V::array([V::own(DOC, one)]).b)))
        };
        assert!(read(V::str("a"), "Bucket", "read").is_err() && read(V::str(""), "bucket", "read").is_err() && read(V::str("a"), "bucket", "all").is_err());
        assert!(read(V::null(), "bucket", "read").is_ok_and(|p| p == [(None, Level::Read)]) && read(V::str("a"), "bucket", "write").is_ok_and(|p| p == [(Some("a".into()), Level::Write)]));
    }
    #[test]
    fn secrets_look_like_those_of_aws() {
        let k = S3Key::new("me");
        assert!(k.id.len() == 20 && k.id.starts_with("KALKI") && k.id.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
        assert!(k.secret.len() == 40 && k.secret.bytes().all(|c| c.is_ascii_alphanumeric()) && k.secret != S3Key::new("me").secret);
    }
}

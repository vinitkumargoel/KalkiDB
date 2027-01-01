//! The addresses that are told of the files of a bucket, and the command manageFileEvents, with which scripts and the dashboard set them.
//!
//! What a message is signed with can't stand in the document of the bucket, as whoever may read the database of the cards would see it.
//! The document has only `salt`, and the secret is made of that and of a key of the server. That key is kept as the secrets of S3 keys
//! are: with a user of its own, whom nobody can sign in as, and nobody is shown it (storage/people.rs).
use super::rules::{self, Rule};
use super::sender::{About, Lane, test};
use super::{STATE, TELLS, post, targets, write};
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::doors::files::{BUCKETS, DB, Files, OBJECTS};
use crate::doors::keys::{Changing, ask_for_key};
use crate::network::proxies::Proxies;
use crate::doors::run;
use crate::doors::web_server::lock;
use crate::storage::people::KEEPS;
use crate::types::bson::*;
use aws_lc_rs::hmac;
use std::sync::{Arc, OnceLock, Weak};

/// The user that keeps the key. S3 keys have names with this beginning too.
pub const KEEPER: &str = "s3.events";
/// The server, for the command, which has only a reference to it. Static, as a command has no other way to the doors.
pub(in crate::doors::files) static SERVER: OnceLock<Weak<Server>> = OnceLock::new();
/// Addresses that are not public and may be told all the same.
pub(super) static ALLOWED: OnceLock<Proxies> = OnceLock::new();
/// The field in the document of a bucket.
const FIELD: &str = "tells";
/// Each change of a file is written once more for each of them.
const MOST: usize = 10;
const KINDS: [&str; 2] = ["stored", "deleted"];

pub(in crate::doors::files) fn allowed() -> &'static Proxies {
    ALLOWED.get_or_init(Proxies::default)
}
/// A place that is told.
#[derive(Clone, Debug, PartialEq, Default)]
pub(super) struct Address {
    pub(super) id: String,
    pub(super) url: String,
    salt: String,
    stored: bool,
    deleted: bool,
    /// Only of files whose keys begin and end so.
    prefix: String,
    suffix: String,
    pub(super) on: bool,
}
/// Those of a bucket. `d`: its document.
pub(super) fn addresses(d: &[u8]) -> Vec<Address> {
    get(d, FIELD.as_bytes()).filter(|t| t.t == ARRAY).iter().flat_map(|t| t.items()).filter_map(|t| Address::read(t.v)).collect()
}
impl Address {
    fn read(d: &[u8]) -> Option<Address> {
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        let has = |k: &str| get(d, b"events").is_some_and(|e| e.items().any(|x| x.as_str() == Some(k)));
        let id = opt_str(d, "id")?.to_string();
        Some(Address { id, url: text("url"), salt: text("salt"), stored: has(KINDS[0]), deleted: has(KINDS[1]), prefix: text("prefix"), suffix: text("suffix"), on: opt_bool(d, "on", false) })
    }
    fn write(&self, o: &mut Vec<u8>, all: bool) {
        o.str("id", &self.id);
        o.str("url", &self.url);
        if all {
            o.str("salt", &self.salt);
        }
        let kinds = KINDS.iter().zip([self.stored, self.deleted]).filter(|k| k.1).map(|k| V::str(k.0));
        o.raw(ARRAY, b"events", &V::array(kinds).b);
        for (name, s) in [("prefix", &self.prefix), ("suffix", &self.suffix)] {
            if !s.is_empty() {
                o.str(name, s);
            }
        }
        o.bool("on", self.on);
    }
    pub(super) fn wants(&self, key: &str, stored: bool) -> bool {
        (if stored { self.stored } else { self.deleted }) && key.starts_with(&self.prefix) && key.ends_with(&self.suffix)
    }
    /// None: the key of the server is gone, as after a restore from a dump.
    pub(super) fn secret(&self, srv: &Server) -> Option<String> {
        let key = server_key(srv).ok()??;
        Some(hex(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &key), format!("{}.{}", self.id, self.salt).as_bytes()).as_ref()))
    }
    /// Takes what a command says, and leaves the rest as it is.
    fn set(&mut self, body: &[u8]) -> Res<()> {
        let text = |k| opt_str(body, k).map(str::to_string);
        if let Some(u) = text("url") {
            post::check(&u, allowed()).map_err(|e| fault(BAD_VALUE, e))?;
            self.url = u;
        }
        if let Some(e) = get(body, b"events") {
            let all: Vec<&str> = e.items().filter_map(|x| x.as_str()).collect();
            if all.is_empty() || all.iter().any(|k| !KINDS.contains(k)) {
                return bad("\"events\" is a list of \"stored\", \"deleted\" or both.");
            }
            (self.stored, self.deleted) = (all.contains(&KINDS[0]), all.contains(&KINDS[1]));
        }
        self.prefix = text("prefix").unwrap_or(std::mem::take(&mut self.prefix));
        self.suffix = text("suffix").unwrap_or(std::mem::take(&mut self.suffix));
        if self.prefix.len().max(self.suffix.len()) > 1024 {
            return bad("A key has at most 1024 bytes, and so has its beginning or end.");
        }
        self.on = opt_bool(body, "on", self.on);
        Ok(())
    }
}

// ---- the key of the server ----

pub(in crate::doors::files) fn server_key(srv: &Server) -> Res<Option<Vec<u8>>> {
    let cat = srv.db.catalog()?;
    let u = cat.users.iter().find(|u| u.name == KEEPER && u.db == "$external");
    Ok(u.and_then(|u| Some(opt_str(get(&u.custom, KEEPS.field.as_bytes())?.v, KEEPS.secret)?.as_bytes().to_vec())))
}
pub(in crate::doors::files) fn make_server_key(srv: &Arc<Server>) -> Res<()> {
    if server_key(srv)?.is_some() {
        return Ok(());
    }
    let there = srv.db.catalog()?.users.iter().any(|u| u.name == KEEPER && u.db == "$external");
    let body = doc(|o| {
        o.str(if there { "updateUser" } else { "createUser" }, KEEPER);
        if !there {
            o.raw(ARRAY, b"roles", EMPTY);
        }
        let keeps = doc(|o| o.str(KEEPS.secret, &hex(&random_bytes::<32>())));
        o.doc("customData", &doc(|o| o.doc(KEEPS.field, &keeps)));
        o.str("$db", "$external");
    });
    let mut sess = run::own_session(srv);
    let r = ask_for_key(srv, &mut sess, &body);
    // (someone else may have made it at the same moment)
    if server_key(srv)?.is_some() { Ok(()) } else { r.and_then(|_| bad("The key for signing messages could not be kept.")) }
}

// ---- the command ----

const ACTIONS: [&str; 6] = ["create", "list", "update", "renew", "delete", "test"];

/// The command manageFileEvents: "list", "create", "update", "renew", "delete" and "test". Only "create" and "renew" tell a secret. Nothing
/// that it doesn't understand passes silently: someone would wait for messages that never come.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("Without a sign-in anyone could have this server send messages. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageFileEvents has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let Some(srv) = SERVER.get().and_then(Weak::upgrade) else { return bad("This server tells nobody of files.") };
    let done = run::as_sender(cx, "manageFileEvents", |_, sess, o| manage(&srv, sess, what, &by, body, o))?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    let made = matches!(what, "create" | "update");
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"bucket" => e.t == STR,
            b"id" => !matches!(what, "create" | "list") && e.t == STR,
            b"target" => what == "create" && e.t == STR,
            b"url" | b"prefix" | b"suffix" => made && e.t == STR,
            b"events" => made && e.t == ARRAY && iter(e.v).all(|x| x.t == STR),
            b"on" => what == "update" && e.t == BOOL,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. An address takes bucket, url or target, events (\"stored\", \"deleted\"), prefix and suffix, and \"update\" on as well; all but \"create\" and \"list\" take its id.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    Ok(())
}
/// Does what the command says, if this session may.
fn manage(srv: &Arc<Server>, sess: &mut Session, what: &str, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    // (messages carry the names of files, so whoever has them sent has to be allowed to see those)
    let need: &[(On, &str)] = if what == "list" { &[(On::Ns(DB, BUCKETS), "find")] } else { &[(On::Db(""), "insert"), (On::Db(""), "update"), (On::Db(""), "remove"), (On::Ns(DB, OBJECTS), "find")] };
    run::with_rights(srv, sess, body, DB, |cx| if need.iter().all(|(on, act)| cx.may(on, act)) { Ok(()) } else { err(UNAUTHORIZED, "Your user may not do this with files.") })?;
    let mut files = Files::new(srv);
    let bucket = opt_str(body, "bucket");
    if what == "list" {
        let all_of_it = run::with_rights(srv, sess, body, DB, |cx| Ok(cx.may(&On::Db(""), "update")))?;
        return list(&mut files, bucket, all_of_it, o);
    }
    let Some(bucket) = bucket else { return bad("\"bucket\" has to say which bucket.") };
    if let Some(done) = manage_rule(&mut files, what, bucket, body, o)? {
        report::say('I', "STORAGE", &format!("bucket {bucket}: a rule that tells a target of its files was {done}{}", if by.is_empty() { String::new() } else { format!(" by {by}") }));
        return Ok(());
    }
    // (each change reads all addresses of the bucket and writes them)
    let _alone = (what != "test").then(|| Changing::begin(&format!("events of {bucket}"))).transpose()?;
    let mut all = addresses(&of_bucket(&mut files, bucket)?);
    let id = opt_str(body, "id").unwrap_or("");
    let at = all.iter().position(|a| a.id == id);
    let there = || at.ok_or_else(|| fault(NO_SUCH_KEY, "This bucket has no address with this id."));
    let done = match what {
        "create" => {
            if all.len() >= MOST {
                return bad(format!("A bucket can have {MOST} addresses."));
            }
            if opt_str(body, "url").is_none() {
                return bad("\"url\" or \"target\" has to say where the messages go.");
            }
            let mut a = Address { id: hex(&random_bytes::<6>()), salt: hex(&random_bytes::<8>()), stored: true, deleted: true, on: true, ..Address::default() };
            a.set(body)?;
            make_server_key(srv)?;
            prepare(&mut files)?;
            show_secret(srv, &a, o)?;
            all.push(a);
            "added"
        }
        "update" => {
            all[there()?].set(body)?;
            "changed"
        }
        "renew" => {
            let at = there()?;
            all[at].salt = hex(&random_bytes::<8>());
            make_server_key(srv)?;
            show_secret(srv, &all[at], o)?;
            "renewed"
        }
        "test" => return test(srv, bucket, &all[there()?], o),
        _ => {
            all.remove(there()?);
            "removed"
        }
    };
    keep(&mut files, bucket, &all)?;
    // what waits for this address is tried at once, or goes with it
    if let Some(l) = lock(&STATE).lanes.get_mut(id) {
        l.renew();
    }
    super::NEWS.notify_all();
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    report::say('I', "STORAGE", &format!("bucket {bucket}: an address that is told of its files was {done}{by}"));
    Ok(())
}
fn show_secret(srv: &Server, a: &Address, o: &mut Vec<u8>) -> Res<()> {
    let Some(secret) = a.secret(srv) else { return bad("The key for signing messages is not here yet. Try again.") };
    o.str("id", &a.id);
    o.str("secret", &secret);
    Ok(())
}
fn of_bucket(files: &mut Files, bucket: &str) -> Res<Vec<u8>> {
    files.bucket(bucket)?.ok_or_else(|| fault(NS_NOT_FOUND, format!("There is no bucket {bucket}.")))
}
/// Senders look for the messages of their address.
pub(super) fn prepare(files: &mut Files) -> Res<()> {
    let index = doc(|o| {
        o.doc(
            "key",
            &doc(|o| {
                o.i32("t", 1);
                o.i32("_id", 1);
            }),
        );
        o.str("name", "to");
    });
    write(files, |o| {
        o.str("createIndexes", TELLS);
        o.raw(ARRAY, b"indexes", &V::array([V::own(DOC, index)]).b);
    })?;
    Ok(())
}
fn keep(files: &mut Files, bucket: &str, all: &[Address]) -> Res<()> {
    let list = (!all.is_empty()).then(|| V::own(ARRAY, V::array(all.iter().map(|a| V::own(DOC, doc(|o| a.write(o, true))))).b.into_owned()));
    if files.set_bucket(bucket, FIELD, list)? { Ok(()) } else { err(NS_NOT_FOUND, format!("There is no bucket {bucket}.")) }
}
/// `all_of_it`: whoever asks may set addresses too. Others don't get to see what stands behind a question mark, which is often a password.
fn list(files: &mut Files, bucket: Option<&str>, all_of_it: bool, o: &mut Vec<u8>) -> Res<()> {
    let names = match bucket {
        Some(b) => vec![b.to_string()],
        None => files.buckets()?.into_iter().map(|b| b.0).collect(),
    };
    let mut all = vec![];
    for name in names {
        let d = if bucket.is_some() { of_bucket(files, &name)? } else { files.bucket(&name)?.unwrap_or(EMPTY.to_vec()) };
        for mut a in addresses(&d) {
            if let (false, Some(i)) = (all_of_it, a.url.find('?')) {
                a.url.replace_range(i + 1.., "…");
            }
            let how = lock(&STATE).lanes.get(&a.id).map(Lane::about).unwrap_or_default();
            all.push(V::own(
                DOC,
                doc(|o| {
                    o.str("bucket", &name);
                    a.write(o, false);
                    put_state(&how, o);
                }),
            ));
        }
        // (how they do is what their targets say)
        all.extend(rules::of(&d).into_iter().map(|r| {
            V::own(
                DOC,
                doc(|o| {
                    o.str("bucket", &name);
                    r.write(o);
                }),
            )
        }));
    }
    o.raw(ARRAY, b"addresses", &V::array(all).b);
    Ok(())
}
/// How many messages wait, when the last one was taken, and what is wrong.
pub(super) fn put_state(how: &About, o: &mut Vec<u8>) {
    o.i64("waiting", how.waiting);
    if let Some(t) = how.told {
        o.date("told", t);
    }
    if let Some((since, why)) = &how.failing {
        o.doc(
            "failing",
            &doc(|o| {
                o.date("since", *since);
                o.str("why", why);
            }),
        );
    }
}
/// The same command for a rule that names a target (rules.rs). None: it is about an address.
fn manage_rule(files: &mut Files, what: &str, bucket: &str, body: &[u8], o: &mut Vec<u8>) -> Res<Option<&'static str>> {
    let (id, target) = (opt_str(body, "id").unwrap_or(""), opt_str(body, "target"));
    let events = get(body, b"events");
    let set = |r: &mut Rule| {
        if let Some(e) = &events {
            r.set_events(e.items().filter_map(|x| x.as_str()));
        }
        for (k, to) in [("prefix", &mut r.prefix), ("suffix", &mut r.suffix)] {
            *to = opt_str(body, k).map_or(std::mem::take(to), str::to_string);
        }
    };
    let done = match (what, target) {
        ("create", Some(target)) => {
            if opt_str(body, "url").is_some() {
                return bad("Messages go to a \"url\" or to a \"target\", not to both.");
            }
            let Some(t) = targets::find(&files.srv, target)? else { return err(NO_SUCH_KEY, format!("There is no target \"{target}\".")) };
            let mut r = Rule { id: rules::new_id(), target: target.into(), arn: targets::arn(target, t.kind().name), ..Rule::default() };
            r.set_events(["stored", "deleted"].into_iter());
            set(&mut r);
            o.str("id", &r.id);
            let there = rules::change(files, bucket, |all| {
                all.push(r);
                Ok(())
            })?;
            (there, "added")
        }
        ("create", None) => return Ok(None),
        _ if !rules::of(&of_bucket(files, bucket)?).iter().any(|r| r.id == id) => return Ok(None),
        ("update", None) if get(body, b"url").is_none() && get(body, b"on").is_none() => (rules::change(files, bucket, |all| all.iter_mut().find(|r| r.id == id).map(set).ok_or_else(|| fault(NO_SUCH_KEY, "This rule is gone.")))?, "changed"),
        ("delete", None) => {
            let there = rules::change(files, bucket, |all| {
                all.retain(|r| r.id != id);
                Ok(())
            })?;
            (there, "removed")
        }
        _ => return bad("This rule names a target. It can be deleted, and its events, prefix and suffix updated. All else is set at the target, with manageFileTargets."),
    };
    if done.0 { Ok(Some(done.1)) } else { err(NS_NOT_FOUND, format!("There is no bucket {bucket}.")) }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_address_comes_back() {
        let a = Address { id: "7".into(), url: "https://a/".into(), salt: "s".into(), stored: true, deleted: false, prefix: "in/".into(), suffix: String::new(), on: true };
        let whole = doc(|o| a.write(o, true));
        assert_eq!(Address::read(&whole), Some(a.clone()));
        assert!(get(&doc(|o| a.write(o, false)), b"salt").is_none());
        assert_eq!(addresses(&doc(|o| o.raw(ARRAY, FIELD.as_bytes(), &V::array([V::own(DOC, whole)]).b))), [a.clone()]);
        assert!(a.wants("in/x", true) && !a.wants("in/x", false) && !a.wants("out/x", true));
        assert!(Address { suffix: ".png".into(), ..a }.wants("in/x.png", true));
    }
}

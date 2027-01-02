//! Policies with a name, the groups that get them, the policies of buckets, and what database users may do with files beside their roles: the
//! command manageS3Access, with which the dashboard and scripts change them. What a key gets itself is kept with the key (keys.rs), and names these.
//!
//! All of it is in one document, in customData of a user of its own whom nobody can sign in as, like the keys: so it is in the catalog,
//! where each request finds it without a read, every member of a set has it, and it changes in one step.
use super::allow::{Act, Facts, Kind, Place, Rights, places, put_places};
use super::keys::{MOST_PLACES, S3Key};
use super::policy::Policy;
use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::report;
use crate::commands::auth;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::doors::files;
use crate::doors::keys::{Changing, ask_for_key};
use crate::doors::run;
use crate::doors::web_server::lock;
use crate::storage::people::{KEEPS, User};
use crate::storage::store::Catalog;
use crate::types::bson::*;
use crate::types::json_text;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

/// The user that keeps it. S3 keys have names with this beginning too.
pub const KEEPER: &str = "s3.access";
/// So many policies, and so many groups.
const MOST: usize = 500;
/// One can be in so many groups, and have so many policies.
const MOST_OF_ONE: usize = 50;
/// The bytes of all of it: a document has 16 MB at most.
const LONGEST_OF_ALL: usize = 12 << 20;

// ---- what is kept ----

/// What a group or a user gets.
#[derive(Clone, Default, PartialEq, Debug)]
struct Given {
    places: Vec<Place>,
    policies: Vec<String>,
}
/// A list of names in a document.
pub fn words(d: &[u8], name: &str) -> Vec<String> {
    let mut all: Vec<String> = get(d, name.as_bytes()).filter(|a| a.t == ARRAY).iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(String::from)).collect();
    all.sort();
    all.dedup();
    all
}
/// Leaves out an empty one, so that a key without them is written as it always was.
pub fn put_words(o: &mut Vec<u8>, name: &str, all: &[String]) {
    if !all.is_empty() {
        o.raw(ARRAY, name.as_bytes(), &V::array(all.iter().map(|s| V::str(s))).b);
    }
}
impl Given {
    fn read(d: &[u8]) -> Res<Given> {
        Ok(Given { places: places(d)?, policies: words(d, "policies") })
    }
    fn put(&self, o: &mut Vec<u8>) {
        put_places(o, &self.places);
        put_words(o, "policies", &self.policies);
    }
}
fn kept(cat: &Catalog) -> &[u8] {
    let u = cat.users.iter().find(|u| u.name == KEEPER && u.db == "$external");
    u.and_then(|u| get(&u.custom, KEEPS.field.as_bytes())).filter(|d| d.t == DOC).map_or(EMPTY, |d| d.v)
}
/// The entries of a list in it: "policies", "groups" or "users".
fn entries<'a>(d: &'a [u8], list: &str) -> impl Iterator<Item = &'a [u8]> + use<'a> {
    get(d, list.as_bytes()).filter(|a| a.t == ARRAY).map(|a| a.v).into_iter().flat_map(iter).filter(|e| e.t == DOC).map(|e| e.v)
}
fn entry<'a>(d: &'a [u8], list: &str, name: &str) -> Option<&'a [u8]> {
    entries(d, list).find(|e| opt_str(e, "name") == Some(name))
}
/// The one of this very user. (Someone who gets the name later is somebody else.)
fn entry_of<'a>(d: &'a [u8], u: &User) -> Option<&'a [u8]> {
    entries(d, "users").find(|e| get(e, b"id").is_some_and(|i| i.t == BIN && i.v.ends_with(&u.id)))
}

/// Policies that have been read, by their texts: each request needs them.
static READ: LazyLock<Mutex<HashMap<String, Arc<Policy>>>> = LazyLock::new(Mutex::default);
/// The same for those of buckets, by the mark that each gets when it is saved.
type Marked = HashMap<([u8; 12], String), Option<Arc<Policy>>>;
static OF_BUCKETS: LazyLock<Mutex<Marked>> = LazyLock::new(Mutex::default);
fn read(text: &str) -> Result<Arc<Policy>, String> {
    if let Some(p) = lock(&READ).get(text) {
        return Ok(p.clone());
    }
    let p = Arc::new(Policy::read(text)?);
    let mut all = lock(&READ);
    if all.len() > 2 * MOST {
        all.clear();
    }
    all.insert(text.into(), p.clone());
    Ok(p)
}

// ---- who may do what ----

/// What the policies of buckets say for this one, which is all for whoever has nothing else. Empty: someone without a key.
pub fn named(cat: &Catalog, name: &str, principal: String) -> Rights {
    let mut all = Rights { name: name.into(), principal, ..Rights::default() };
    for e in entries(kept(cat), "buckets") {
        let bucket = opt_str(e, "name").unwrap_or("");
        let mark = get(e, b"mark").filter(|m| m.t == OID).and_then(|m| m.v.try_into().ok()).unwrap_or([0; 12]);
        // (someone's part of it, as that is all that is asked for)
        let which = (mark, all.principal.clone());
        let known = lock(&OF_BUCKETS).get(&which).cloned();
        let one = match known.filter(|_| mark != [0; 12]) {
            Some(p) => p,
            None => match Policy::of_bucket(opt_str(e, "policy").unwrap_or(""), bucket) {
                Ok(p) => {
                    let p = p.for_one(&all.principal).map(Arc::new);
                    let mut kept = lock(&OF_BUCKETS);
                    if kept.len() > 20_000 {
                        kept.clear();
                    }
                    kept.insert(which, p.clone());
                    p
                }
                Err(_) => Some(Arc::new(Policy::shut())),
            },
        };
        all.buckets.extend(one.map(|p| (bucket.to_string(), p)));
    }
    all
}
/// All that comes of this for whoever has this name.
pub fn rights(cat: &Catalog, name: &str, own: &[Place], policies: &[String], groups: &[String]) -> Rights {
    let mut all = named(cat, name, name.into());
    all.places = own.to_vec();
    if policies.is_empty() && groups.is_empty() {
        return all;
    }
    let d = kept(cat);
    let mut named = policies.to_vec();
    for g in groups {
        match entry(d, "groups", g).map(Given::read) {
            Some(Ok(g)) => {
                all.places.extend(g.places);
                named.extend(g.policies);
            }
            _ => all.broken = true,
        }
    }
    named.sort();
    named.dedup();
    for p in named {
        match entry(d, "policies", &p).and_then(|p| read(opt_str(p, "policy")?).ok()) {
            Some(p) => all.policies.push(p),
            None => all.broken = true,
        }
    }
    all
}
/// What was given to a database user, and to the groups that the user is in. What the roles say comes on top (`Rights::of_user`).
pub fn of_user(cat: &Catalog, u: &User) -> Rights {
    let principal = principal_of(u);
    let Some(e) = entry_of(kept(cat), u) else { return named(cat, &u.name, principal) };
    let given = Given::read(e);
    let mut all = rights(cat, &u.name, given.as_ref().map_or(&[], |g| &g.places), given.as_ref().map_or(&[], |g| &g.policies), &words(e, "groups"));
    all.broken |= given.is_err();
    let of = named(cat, &u.name, principal);
    (all.principal, all.buckets) = (of.principal, of.buckets);
    all
}
/// The same for whoever has signed in under this name. Not every user is one of ours (a directory can know others): for those there are only
/// the policies of buckets.
pub fn of_name(cat: &Catalog, name: &str, db: &str, id: &[u8; 16]) -> Rights {
    match cat.users.iter().find(|u| u.name == name && u.db == db && u.id == *id) {
        Some(u) => of_user(cat, u),
        None => named(cat, name, format!("{db}/{name}")),
    }
}
fn principal_of(u: &User) -> String {
    if u.db == "admin" { u.name.clone() } else { format!("{}/{}", u.db, u.name) }
}
/// Are there policies and groups with these names?
pub fn there(cat: &Catalog, policies: &[String], groups: &[String]) -> Res<()> {
    let d = kept(cat);
    for (list, what, names) in [("policies", "policy", policies), ("groups", "group", groups)] {
        if names.len() > MOST_OF_ONE {
            return bad(format!("One can have {MOST_OF_ONE} {list} at most."));
        }
        if let Some(n) = names.iter().find(|n| entry(d, list, n).is_none()) {
            return bad(format!("There is no {what} \"{n}\"."));
        }
    }
    Ok(())
}

// ---- the command ----

const ACTIONS: [&str; 7] = ["list", "setPolicy", "deletePolicy", "setGroup", "deleteGroup", "setUser", "check"];
/// (Many programs count on names without a space.)
fn is_name(n: &str) -> bool {
    (1..=64).contains(&n.len()) && n.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.+=@".contains(&c))
}

/// The command manageS3Access: "list" says all that is kept. "setPolicy" makes or changes a policy, "setGroup" a group, and "setUser" says
/// what a database user may do beside the user's roles, each with "delete…" but the last, for which nothing is given. "check" says whether a key
/// or a user may do something. Nothing that it doesn't understand passes silently, as someone could then do more than was meant.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("Without a sign-in everyone may do everything. Start the server with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageS3Access has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let done = run::as_sender(cx, "manageS3Access", |srv, sess, o| {
        run::may_see_users(srv, sess, body)?;
        match what {
            "list" => list(srv, o),
            "check" => check(srv, body, o),
            _ => change(srv, sess, what, &by, body),
        }
    })?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    let texts = |e: &El| e.t == ARRAY && iter(e.v).all(|x| x.t == STR);
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"name" => !matches!(what, "list" | "check" | "setUser") && e.t == STR,
            b"about" => matches!(what, "setPolicy" | "setGroup") && e.t == STR,
            b"policy" => what == "setPolicy" && matches!(e.t, STR | DOC),
            b"access" => matches!(what, "setGroup" | "setUser") && e.t == ARRAY && iter(e.v).all(|x| x.t == DOC),
            b"policies" => matches!(what, "setGroup" | "setUser") && texts(&e),
            b"groups" => what == "setUser" && texts(&e),
            b"user" | b"db" => matches!(what, "setUser" | "check") && e.t == STR,
            b"key" | b"action" | b"bucket" | b"file" | b"prefix" | b"from" => what == "check" && e.t == STR,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. A policy takes name, about and policy (JSON in the words of S3); a group name, about, access: [{{bucket, folder, level}}] and policies (names); a user user, db, access, policies and groups.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    Ok(())
}
/// The names of keys and users that have this policy or are in this group, and for a policy the groups too.
fn holders(cat: &Catalog, list: &str, name: &str) -> Vec<String> {
    let has = |d: &[u8]| words(d, list).iter().any(|n| n == name);
    let d = kept(cat);
    let keys = S3Key::settings(cat).filter(|(_, d)| has(d)).map(|(label, _)| format!("the key {label}"));
    let users = entries(d, "users").filter(|e| has(e) && cat.users.iter().any(|u| entry_is(e, u))).map(|e| format!("the user {}", opt_str(e, "name").unwrap_or("")));
    let groups = entries(d, "groups").filter(|e| has(e)).map(|e| format!("the group {}", opt_str(e, "name").unwrap_or("")));
    groups.chain(users).chain(keys).collect()
}
fn entry_is(e: &[u8], u: &User) -> bool {
    get(e, b"id").is_some_and(|i| i.t == BIN && i.v.ends_with(&u.id))
}
fn list(srv: &Server, o: &mut Vec<u8>) -> Res<()> {
    let cat = srv.db.catalog()?;
    let d = kept(&cat);
    for name in ["policies", "groups", "buckets"] {
        o.raw(ARRAY, name.as_bytes(), &V::array(entries(d, name).map(|e| V::own(DOC, e.to_vec()))).b);
    }
    // (with the names that they have now, and without those who are gone)
    let users = entries(d, "users").filter_map(|e| Some((e, cat.users.iter().find(|u| entry_is(e, u))?))).map(|(e, u)| (e, &**u));
    let one = |(e, u): (&[u8], &User)| {
        doc(|o| {
            o.str("user", &u.name);
            o.str("db", &u.db);
            iter(e).filter(|x| matches!(x.key, b"access" | b"policies" | b"groups")).for_each(|x| o.el(&x));
        })
    };
    o.raw(ARRAY, b"users", &V::array(users.map(|u| V::own(DOC, one(u)))).b);
    // what policies can say, for whoever writes one
    let names = Act::ALL.iter().filter(|a| !a.name().is_empty());
    o.raw(ARRAY, b"actions", &V::array(names.map(|a| V::str(a.name()))).b);
    Ok(())
}
/// The text of a policy as it is sent: as it stands, or as a document.
fn text_of(body: &[u8]) -> Res<String> {
    match get(body, b"policy") {
        Some(e) if e.t == STR => Ok(e.as_str().unwrap_or("").into()),
        Some(e) => {
            let mut o = vec![];
            json_text::write(&e, &mut o)?;
            String::from_utf8(o).map_err(|_| fault(BAD_VALUE, "The policy is not UTF-8."))
        }
        None => bad("\"policy\" has to be the policy, as JSON or as a document."),
    }
}
fn change(srv: &Server, sess: &mut Session, what: &str, by: &str, body: &[u8]) -> Res<()> {
    // whoever gives rights on files needs the right to give them, as with keys
    run::with_rights(srv, sess, body, files::DB, |cx| cx.need(On::Db(files::DB), "grantRole"))?;
    let whom = write(srv, sess, |cat| changed(cat, what, by, body))?;
    report::say('I', "ACCESS", &format!("access to files: {whom} {} by {by}", if what.starts_with("delete") { "deleted" } else { "saved" }));
    Ok(())
}
/// Changes what is kept: `f` makes all of it anew.
fn write<T>(srv: &Server, sess: &mut Session, f: impl FnOnce(&Catalog) -> Res<(Vec<u8>, T)>) -> Res<T> {
    let _alone = Changing::begin(KEEPER)?;
    // (the command that writes it needs the catalog, so this has let go of it by then)
    let (all, there, said) = {
        let cat = srv.db.catalog()?;
        let (all, said) = f(&cat)?;
        (all, cat.users.iter().any(|u| u.name == KEEPER && u.db == "$external"), said)
    };
    if all.len() > LONGEST_OF_ALL {
        return bad("All policies and groups together are too long. Delete some that nobody needs.");
    }
    let body = doc(|o| {
        o.str(if there { "updateUser" } else { "createUser" }, KEEPER);
        if !there {
            o.raw(ARRAY, b"roles", EMPTY);
        }
        o.doc("customData", &doc(|o| o.doc(KEEPS.field, &all)));
        o.str("$db", "$external");
    });
    ask_for_key(srv, sess, &body)?;
    Ok(said)
}

// ---- the policies of buckets ----

/// The part of a bucket's policy that is more than "anyone may read" (public.rs has that).
pub fn of_bucket(srv: &Server, bucket: &str) -> Res<Option<String>> {
    let cat = srv.db.catalog()?;
    Ok(entry(kept(&cat), "buckets", bucket).and_then(|e| opt_str(e, "policy")).map(String::from))
}
/// Sets it, or takes it away. The caller has seen to it that whoever wants this may do it. It has to be right, and to name keys and users
/// that there are: one with a wrong name would let nobody in, or refuse nobody.
pub fn set_of_bucket(srv: &Server, bucket: &str, policy: Option<&str>, by: &str) -> Res<()> {
    if policy.is_none() && of_bucket(srv, bucket)?.is_none() {
        return Ok(());
    }
    write(srv, &mut run::own_session(srv), |cat| {
        let d = kept(cat);
        if let Some(text) = policy {
            let p = Policy::of_bucket(text, bucket).map_err(|why| fault(BAD_VALUE, why))?;
            let is = |n: &str| cat.users.iter().any(|u| u.settings_field().is_none() && principal_of(u) == n) || S3Key::is_there(cat, n);
            if let Some(n) = p.named().find(|n| !is(n)) {
                return bad(format!("There is no key and no user \"{n}\". A key is named by its id, and a user of another database than admin with that before the name, as shop/ann."));
            }
            if entry(d, "buckets", bucket).is_none() && entries(d, "buckets").count() >= MOST {
                return bad(format!("{MOST} buckets can have a policy that says more than that anyone may read."));
            }
        }
        let new = policy.map(|text| {
            doc(|o| {
                o.str("name", bucket);
                o.str("policy", text);
                o.raw(OID, b"mark", &new_oid());
                o.date("at", now_ms());
                o.str("by", by);
            })
        });
        Ok((with(d, "buckets", &|e| opt_str(e, "name") == Some(bucket), new), ()))
    })?;
    report::say('I', "ACCESS", &format!("access to files: the policy of the bucket {bucket} {} by {by}", if policy.is_some() { "set" } else { "deleted" }));
    Ok(())
}
/// All that is to be kept after this change, and whom it is about.
fn changed(cat: &Catalog, what: &str, by: &str, body: &[u8]) -> Res<(Vec<u8>, String)> {
    let d = kept(cat);
    if what == "setUser" {
        let (user, db) = (opt_str(body, "user").unwrap_or(""), opt_str(body, "db").unwrap_or("admin"));
        let Some(u) = cat.users.iter().find(|u| u.name == user && u.db == db && u.settings_field().is_none()) else { return err(USER_NOT_FOUND, format!("There is no user \"{user}\" of the database {db}.")) };
        let old = entry_of(d, u);
        let (given, groups) = (given(body, old)?, if get(body, b"groups").is_some() { words(body, "groups") } else { old.map_or(vec![], |e| words(e, "groups")) });
        there(cat, &given.policies, &groups)?;
        let one = doc(|o| {
            o.str("name", user);
            o.bin("id", 4, &u.id);
            given.put(o);
            put_words(o, "groups", &groups);
        });
        let gone = given == Given::default() && groups.is_empty();
        // (those who are gone go here too)
        let is = |e: &[u8]| entry_is(e, u) || !cat.users.iter().any(|u| entry_is(e, u));
        return Ok((with(d, "users", &is, (!gone).then_some(one)), format!("the user {user}")));
    }
    let name = opt_str(body, "name").unwrap_or("");
    if !is_name(name) {
        return bad("A name has from 1 to 64 letters, digits and signs of -_.+=@, without spaces.");
    }
    let (list, kind) = if what.ends_with("Group") { ("groups", "group") } else { ("policies", "policy") };
    let old = entry(d, list, name);
    let head = |o: &mut Vec<u8>| {
        o.str("name", name);
        o.str("about", opt_str(body, "about").or_else(|| opt_str(old?, "about")).unwrap_or(""));
    };
    let new = match what {
        "setPolicy" => {
            let text = text_of(body)?;
            Policy::read(&text).map_err(|why| fault(BAD_VALUE, why))?;
            Some(doc(|o| {
                head(o);
                o.str("policy", &text);
            }))
        }
        "setGroup" => {
            let given = given(body, old)?;
            there(cat, &given.policies, &[])?;
            Some(doc(|o| {
                head(o);
                given.put(o);
            }))
        }
        _ if old.is_none() => return bad(format!("There is no {kind} \"{name}\".")),
        _ => {
            // (what is gone could have denied something)
            let all = holders(cat, list, name);
            if !all.is_empty() {
                let more = if all.len() > 5 { format!(" and {} more", all.len() - 5) } else { String::new() };
                return bad(format!("\"{name}\" is still used by {}{more}. Take it away from them first.", all[..all.len().min(5)].join(", ")));
            }
            None
        }
    };
    if old.is_none() && entries(d, list).count() >= MOST {
        return bad(format!("There can be {MOST} {list}."));
    }
    // (behind the rest: when, and by whom)
    let new = new.map(|n| {
        doc(|o| {
            iter(&n).for_each(|e| o.el(&e));
            o.date("at", now_ms());
            o.str("by", by);
        })
    });
    Ok((with(d, list, &|e| opt_str(e, "name") == Some(name), new), format!("the {kind} {name}")))
}
/// All of it, with `new` in the place of what `is` it in one of the lists.
fn with(d: &[u8], list: &str, is: &dyn Fn(&[u8]) -> bool, new: Option<Vec<u8>>) -> Vec<u8> {
    doc(|o| {
        for name in ["policies", "groups", "users", "buckets"] {
            let mut these: Vec<Vec<u8>> = entries(d, name).filter(|e| name != list || !is(e)).map(<[u8]>::to_vec).collect();
            these.extend(new.iter().filter(|_| name == list).cloned());
            these.sort_by_key(|e| opt_str(e, "name").unwrap_or("").to_lowercase());
            o.raw(ARRAY, name.as_bytes(), &V::array(these.into_iter().map(|e| V::own(DOC, e))).b);
        }
    })
}
/// What a change says, and for the rest what there was.
fn given(body: &[u8], old: Option<&[u8]>) -> Res<Given> {
    let old = old.map_or(Ok(Given::default()), Given::read).or_else(|e| if get(body, b"access").is_some() { Ok(Given::default()) } else { Err(e) })?;
    let new = Given::read(body)?;
    if new.places.len() > MOST_PLACES {
        return bad(format!("\"access\" can have {MOST_PLACES} buckets."));
    }
    let has = |n: &[u8]| get(body, n).is_some();
    Ok(Given { places: if has(b"access") { new.places } else { old.places }, policies: if has(b"policies") { new.policies } else { old.policies } })
}
/// Says whether a key or a user may do something now, as it would be answered.
fn check(srv: &Server, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let rights = if get(body, b"key").is_some() {
        let Some(k) = S3Key::find(srv, text("key")) else { return err(USER_NOT_FOUND, "There is no such key any more.") };
        k.rights
    } else {
        let cat = srv.db.catalog()?;
        let db = opt_str(body, "db").unwrap_or("admin");
        let Some(u) = cat.users.iter().find(|u| u.name == text("user") && u.db == db) else { return err(USER_NOT_FOUND, format!("There is no user {} of the database {db}.", text("user"))) };
        Rights::of_user(&cat, u)
    };
    let Some(act) = Act::ALL.iter().find(|a| !a.name().is_empty() && a.name().eq_ignore_ascii_case(text("action"))) else { return bad(format!("KalkiDB has no action \"{}\".", text("action"))) };
    if act.kind() == Kind::File && text("file").is_empty() || act.kind() != Kind::All && text("bucket").is_empty() {
        return bad("\"bucket\" has to name the bucket, and for what is done with a file \"file\" the file.");
    }
    let mut facts = Facts::default().list(text("prefix"));
    if get(body, b"from").is_some() {
        facts.from = Some(auth::range(text("from"))?.0);
    }
    o.bool("allowed", rights.allows(*act, text("bucket"), text("file"), &facts));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cat() -> Catalog {
        let d = r#"{"policies":[{"name":"all","policy":"{\"Statement\":{\"Effect\":\"Allow\",\"Action\":\"*\",\"Resource\":\"*\"}}"},{"name":"bad","policy":"{}"}],
            "groups":[{"name":"g","access":[{"bucket":"a","level":"read"}],"policies":["all"]},{"name":"h","access":[{"bucket":"b","level":"read"}]},{"name":"x","access":[{"bucket":"b","level":"no"}]}]}"#;
        let custom = doc(|o| o.doc(KEEPS.field, &json_text::read(d.as_bytes(), DOC).unwrap().b));
        let u = User { db: "$external".into(), name: KEEPER.into(), id: [1; 16], sha1: None, sha256: None, roles: vec![], custom, limits: vec![], late: false, two_step: vec![] };
        let mut c = Catalog::default();
        c.users.push(u.into());
        c
    }
    #[test]
    fn groups_add_up() {
        let (c, f) = (cat(), Facts::default());
        let of = |p: &[&str], g: &[&str]| rights(&c, "k", &[], &p.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &g.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let may = |r: Rights, b: &str| r.allows(Act::GetObject, b, "x", &f);
        assert!(may(of(&["all"], &[]), "z") && may(of(&[], &["g"]), "z") && may(of(&[], &["h"]), "b") && !may(of(&[], &["h"]), "z") && !may(of(&[], &[]), "a"));
        // what is not there or can't be read could be a refusal
        for (p, g) in [(&["all", "gone"][..], &[][..]), (&["all", "bad"], &[]), (&["all"], &["gone"]), (&["all"], &["x"])] {
            assert!(of(p, g).broken && !may(of(p, g), "a"));
        }
        assert!(there(&c, &["all".into()], &["g".into()]).is_ok() && there(&c, &["g".into()], &[]).is_err());
    }
    #[test]
    fn names() {
        assert!(is_name("photo-team_1") && !is_name("") && !is_name("a b") && !is_name("ü") && !is_name(&"a".repeat(65)));
    }
}

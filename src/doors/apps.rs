//! API keys: with one, a program uses the database over HTTP (http.rs) from where it can't open a connection of its own, as in a Worker of
//! Cloudflare. Each is a user of the database "$external" with a role of its own, as agents are, so the rights hold for it as for
//! everybody else. When it ends and how much it may ask is kept in the user's customData.
use crate::base::report;
use crate::doors::agents::{ask, closed, drop_role, save, sources};
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Server, Session};
use crate::base::err::*;
use crate::base::clock::now_ms;
use crate::doors::http::Door;
use crate::types::bson::doc;
use crate::commands::rights::On;
use crate::storage::{people::User, store::Catalog};
use crate::{commands::auth};
use aws_lc_rs::{constant_time, digest};
use std::collections::BTreeSet;
use std::net::IpAddr;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// The names of their users and roles begin with this.
const NAME: &str = "app.";
/// Keys begin with this, then come the id and 32 secret bytes. No agent has the id "api".
const KEY: &str = "kalki_api_";
const MOST_PLACES: usize = 200;

/// What a key may do in a place. Each may do what those before it may.
#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Level {
    Read,
    Write,
    /// Make, change and drop collections and indexes too.
    Manage,
}
const LEVELS: [(&str, Level); 3] = [("read", Level::Read), ("write", Level::Write), ("manage", Level::Manage)];
#[derive(PartialEq, Debug)]
pub struct Place {
    db: String,
    /// None: all collections, also later ones.
    coll: Option<String>,
    level: Level,
}
/// Name, least, usual and most of each limit: seconds of a command, commands in a minute and at a time.
const LIMITS: [(&str, i64, i64, i64); 3] = [("seconds", 1, 30, 120), ("minute", 1, 6000, 1_000_000), ("once", 1, 32, 128)];
pub struct App {
    id: String,
    /// Of its user.
    pub user: [u8; 16],
    pub label: String,
    owner: String,
    /// The SHA-256 of its key. Random keys of this length need nothing slower.
    key: Vec<u8>,
    created: i64,
    expires: Option<i64>,
    places: Vec<Place>,
    limits: [i64; 3],
    stopped: bool,
}
impl App {
    /// None: an ordinary user.
    pub fn of(u: &User) -> Option<App> {
        let id = u.name.strip_prefix(NAME).filter(|_| u.db == "$external")?;
        let d = get(&u.custom, b"app").filter(|d| d.t == DOC)?.v;
        let time = |k: &[u8]| get(d, k).filter(|e| e.t == DATE).map(|e| e.millis());
        let (text, given) = (|k| opt_str(d, k).unwrap_or("").to_string(), opt_doc(d, "limits"));
        Some(App {
            id: id.into(),
            user: u.id,
            label: text("label"),
            owner: text("owner"),
            key: get(d, b"key").filter(|k| k.t == BIN && k.v.len() == 5 + 32).map(|k| k.v[5..].to_vec()).unwrap_or_default(),
            created: time(b"created").unwrap_or(0),
            expires: time(b"expires"),
            places: places(d).unwrap_or_default(),
            limits: LIMITS.map(|(k, least, usual, most)| opt_int(given, k, usual).clamp(least, most)),
            stopped: opt_bool(d, "stopped", true),
        })
    }
    fn to_doc(&self) -> Vec<u8> {
        doc(|o| {
            o.str("label", &self.label);
            o.str("owner", &self.owner);
            o.raw(BIN, b"key", &[&(self.key.len() as u32).to_le_bytes()[..], &[0], &self.key].concat());
            self.put_settings(o);
        })
    }
    /// What the dashboard shows as well.
    fn put_settings(&self, o: &mut Vec<u8>) {
        o.date("created", self.created);
        if let Some(t) = self.expires {
            o.date("expires", t);
        }
        let list = self.places.iter().map(|p| {
            V::own(
                DOC,
                doc(|o| {
                    o.str("db", &p.db);
                    if let Some(c) = &p.coll {
                        o.str("coll", c);
                    }
                    o.str("level", LEVELS.iter().find(|l| l.1 == p.level).map_or("", |l| l.0));
                }),
            )
        });
        o.raw(ARRAY, b"access", &V::array(list).b);
        o.bool("stopped", self.stopped);
        o.doc("limits", &doc(|o| LIMITS.iter().zip(self.limits).for_each(|(l, n)| o.int(l.0, n))));
    }
    pub fn name(&self) -> String {
        format!("{NAME}{}", self.id)
    }
    pub fn seconds(&self) -> i64 {
        self.limits[0]
    }
    pub fn minute(&self) -> i64 {
        self.limits[1]
    }
    pub fn once(&self) -> i64 {
        self.limits[2]
    }
    /// The privileges of its role.
    fn privileges(&self) -> Vec<u8> {
        let on = self.places.iter().map(|p| {
            let mut can = vec!["find", "listIndexes", "collStats"];
            if p.coll.is_none() {
                can.push("listCollections");
            }
            if p.level >= Level::Write {
                can.extend(["insert", "update", "remove"]);
            }
            if p.level == Level::Manage {
                can.extend(["createCollection", "createIndex", "collMod", "dropCollection", "dropIndex", "convertToCapped"]);
                if p.coll.is_none() {
                    can.push("dbStats");
                }
            }
            let role = doc(|o| {
                o.doc(
                    "resource",
                    &doc(|o| {
                        o.str("db", &p.db);
                        o.str("collection", p.coll.as_deref().unwrap_or(""));
                    }),
                );
                o.raw(ARRAY, b"actions", &V::array(can.iter().map(|a| V::str(a))).b);
            });
            V::own(DOC, role)
        });
        V::array(on).b.into_owned()
    }
    fn save(&self, srv: &Server, sess: &mut Session, new: bool, from: Option<&[u8]>) -> Res<()> {
        save(srv, sess, &self.name(), &self.privileges(), &doc(|o| o.doc("app", &self.to_doc())), new, from)
    }
}
fn places(d: &[u8]) -> Res<Vec<Place>> {
    let one = |e: El| {
        let word = opt_str(e.v, "level").unwrap_or("");
        // whoever mistypes "coll" would open the whole database
        if let Some(x) = iter(e.v).find(|x| !matches!(x.key, b"db" | b"coll" | b"level") || x.t != STR) {
            return bad(format!("\"access\" has a list of {{db, coll, level}}, all of them text, and \"{}\" doesn't fit.", String::from_utf8_lossy(x.key)));
        }
        let Some(level) = LEVELS.iter().find(|l| l.0 == word) else { return bad(format!("\"{word}\" is nothing that a key may do: it is read, write or manage.")) };
        Ok(Place { db: opt_str(e.v, "db").unwrap_or("").into(), coll: opt_str(e.v, "coll").map(str::to_string), level: level.1 })
    };
    get(d, b"access").filter(|a| a.t == ARRAY).iter().flat_map(|a| a.items()).filter(|e| e.t == DOC).map(one).collect()
}

// ---- keys ----

fn sum(key: &str) -> Vec<u8> {
    digest::digest(&digest::SHA256, key.as_bytes()).as_ref().to_vec()
}
/// A new key, and what is kept of it.
fn new_key(id: &str) -> (String, Vec<u8>) {
    let key = format!("{KEY}{id}_{}", crate::base::hash::hex(&random_bytes::<32>()));
    let kept = sum(&key);
    (key, kept)
}
/// The one that has this key, whether or not it may come in.
pub fn find(cat: &Catalog, key: &str) -> Option<App> {
    let id = key.strip_prefix(KEY)?.split('_').next()?;
    let a = app(cat, id).ok()?;
    constant_time::verify_slices_are_equal(&a.key, &sum(key)).ok().map(|()| a)
}
fn app(cat: &Catalog, id: &str) -> Res<App> {
    let name = format!("{NAME}{id}");
    let u = cat.users.iter().find(|u| u.name == name && u.db == "$external");
    u.and_then(App::of).map_or_else(|| err(USER_NOT_FOUND, "There is no such key any more."), Ok)
}
/// Why someone whose key is right can't come in, and whether a new key would help.
pub fn turned_away(cat: &Catalog, a: &App, client: IpAddr, server: IpAddr) -> Option<(&'static str, bool)> {
    if a.stopped {
        Some(("This key has been stopped.", false))
    } else if a.expires.is_some_and(|t| t <= now_ms()) {
        Some(("This key has expired.", true))
    } else if !cat.users.iter().any(|u| u.id == a.user && auth::admits(cat, u, client, server)) {
        Some(("This key may not be used from this address.", false))
    } else {
        None
    }
}

// ---- the dashboard's page ----

/// Settings as the page sends them.
fn settings(a: &mut App, d: &[u8]) -> Res<()> {
    a.label = opt_str(d, "label").unwrap_or("").trim().into();
    if a.label.is_empty() || a.label.chars().count() > 80 || a.label.chars().any(char::is_control) {
        return bad("The name needs 1 to 80 characters.");
    }
    a.places = places(d)?;
    if a.places.is_empty() || a.places.len() > MOST_PLACES {
        return bad(format!("A key needs from 1 to {MOST_PLACES} collections or databases that it may use."));
    }
    for p in &a.places {
        if p.db.is_empty() || p.db.len() > 63 || p.db.contains(['/', '\\', '.', ' ', '"', '$', '\0']) {
            return bad(format!("\"{}\" is no name of a database.", p.db));
        }
        if closed(&p.db) {
            return bad(format!("{} belongs to the server itself. No key opens it.", p.db));
        }
        if let Some(c) = p.coll.as_ref().filter(|c| c.is_empty() || c.len() > 190 || c.contains(['$', '\0']) || c.starts_with("system.")) {
            return bad(format!("\"{c}\" is no name of a collection that a key can open."));
        }
    }
    a.expires = get(d, b"expires").filter(|e| e.t == DATE).map(|e| e.millis());
    let given = opt_doc(d, "limits");
    for (i, (k, least, usual, most)) in LIMITS.iter().enumerate() {
        a.limits[i] = opt_int(given, k, *usual);
        if !(*least..=*most).contains(&a.limits[i]) {
            let what = ["seconds for a command", "commands in a minute", "commands at a time"][i];
            return bad(format!("The number of {what} has to be from {least} to {most}."));
        }
    }
    Ok(())
}
/// The addresses that a key may be used from.
fn put_from(u: &User, o: &mut Vec<u8>) {
    let from = iter(&u.limits).filter_map(|r| get(r.v, b"clientSource")).flat_map(|c| c.items().filter_map(|s| s.as_str().map(V::str)).collect::<Vec<_>>());
    o.raw(ARRAY, b"from", &V::array(from).b);
}
/// What a change says, and for the rest what the key has.
fn completed(a: &App, cat: &Catalog, body: &[u8]) -> Vec<u8> {
    let old = doc(|o| {
        o.str("label", &a.label);
        a.put_settings(o);
        cat.users.iter().filter(|u| u.id == a.user).for_each(|u| put_from(u, o));
    });
    let limits = [opt_doc(body, "limits"), opt_doc(&old, "limits")];
    doc(|o| {
        ["label", "access", "expires", "from"].iter().filter_map(|k| get(body, k.as_bytes()).or(get(&old, k.as_bytes()))).for_each(|e| o.el(&e));
        o.doc("limits", &doc(|o| LIMITS.iter().filter_map(|l| limits.iter().find_map(|d| get(d, l.0.as_bytes()))).for_each(|e| o.el(&e))));
    })
}
/// Keys that are being changed. Each change reads the key and writes all of it, so two at once could undo each other: a key that was
/// stopped would be open again.
static CHANGING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static CHANGED: Condvar = Condvar::new();
struct Changing(String);
impl Changing {
    fn begin(id: &str) -> Res<Changing> {
        let all = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        let (mut all, late) = CHANGED.wait_timeout_while(all, Duration::from_secs(10), |a| a.contains(id)).unwrap_or_else(|e| e.into_inner());
        if late.timed_out() {
            return bad("Another change of this key is still under way. Try again.");
        }
        all.insert(id.into());
        Ok(Changing(id.into()))
    }
}
impl Drop for Changing {
    fn drop(&mut self) {
        CHANGING.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
        CHANGED.notify_all();
    }
}
/// What the page "API keys" asks for. `body.do` says what. Whoever may see users sees them, and whoever may change users may change these.
pub fn manage(srv: &Server, sess: &mut Session, door: Option<&Door>, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    if !srv.auth {
        return bad("API keys need a server that asks for a sign-in. Start it with --auth.");
    }
    let stats = srv.thread_stats();
    let may = Cx::own(srv, sess, &stats, body, "$external", |cx| {
        cx.refresh()?;
        cx.need(On::Db("$external"), "viewUser")
    });
    srv.retire(&stats);
    may?;
    let _alone = opt_str(body, "id").map(Changing::begin).transpose()?;
    let old = || app(&*srv.db.catalog()?, opt_str(body, "id").unwrap_or(""));
    let told = |a: &App, what: &str| report::say('I', "ACCESS", &format!("API key {} ({}) {what} by {by}", a.id, a.label));
    match opt_str(body, "do").unwrap_or("") {
        "list" => {
            let cat = srv.db.catalog()?;
            let all = cat.users.iter().filter_map(|u| Some((App::of(u)?, u))).map(|(a, u)| {
                let d = doc(|o| {
                    o.str("id", &a.id);
                    o.str("label", &a.label);
                    o.str("owner", &a.owner);
                    a.put_settings(o);
                    put_from(u, o);
                    let (calls, last) = door.map_or((0, None), |d| d.used(a.user));
                    o.i64("calls", calls);
                    if let Some(t) = last {
                        o.date("last", t);
                    }
                });
                V::own(DOC, d)
            });
            o.raw(ARRAY, b"keys", &V::array(all).b);
        }
        "new" => {
            let id = crate::base::hash::hex(&random_bytes::<6>());
            let (key, kept) = new_key(&id);
            let mut a = App { id, user: [0; 16], label: String::new(), owner: by.into(), key: kept, created: now_ms(), expires: None, places: vec![], limits: [0; 3], stopped: false };
            settings(&mut a, body)?;
            a.save(srv, sess, true, Some(&sources(body)))?;
            told(&a, "made");
            o.str("id", &a.id);
            o.str("key", &key);
        }
        "change" => {
            let mut a = old()?;
            let body = if opt_bool(body, "keep", false) { completed(&a, &*srv.db.catalog()?, body) } else { body.into() };
            settings(&mut a, &body)?;
            a.save(srv, sess, false, Some(&sources(&body)))?;
            told(&a, "changed");
        }
        "key" => {
            let mut a = old()?;
            let (key, kept) = new_key(&a.id);
            a.key = kept;
            a.save(srv, sess, false, None)?;
            told(&a, "replaced");
            o.str("key", &key);
        }
        "stop" => {
            let mut a = old()?;
            a.stopped = opt_bool(body, "stopped", true);
            a.save(srv, sess, false, None)?;
            forget(srv, &a);
            told(&a, if a.stopped { "stopped" } else { "started" });
        }
        "delete" => {
            let a = old()?;
            ask(
                srv,
                sess,
                &doc(|o| {
                    o.str("dropUser", &a.name());
                    o.str("$db", "$external");
                }),
            )?;
            drop_role(srv, sess, &a.name())?;
            forget(srv, &a);
            told(&a, "deleted");
        }
        _ => return bad("The page asks for something that this server doesn't know."),
    }
    Ok(())
}

/// The command manageApiKeys, for whoever makes keys in a script: {manageApiKeys: "create", label, access, expires, limits, from}, and "list",
/// "change", "renew", "stop", "start" and "delete" with an id. Nothing that it doesn't understand passes silently, as a key could then do more
/// than was meant.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    const ACTIONS: [(&str, &str); 7] = [("create", "new"), ("list", "list"), ("change", "change"), ("renew", "key"), ("stop", "stop"), ("start", "stop"), ("delete", "delete")];
    if crate::base::cluster_part::part() != crate::base::cluster_part::Part::None {
        return bad("API keys can't be used with a sharded cluster yet.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    let Some((_, does)) = ACTIONS.iter().find(|a| a.0 == what) else { return bad(format!("manageApiKeys has to be one of: {}.", ACTIONS.map(|a| a.0).join(", "))) };
    let made = matches!(what, "create" | "change");
    for e in iter(cx.body).skip(1) {
        let fits = match e.key {
            b"id" => !matches!(what, "create" | "list") && e.t == STR,
            b"label" => made && e.t == STR,
            b"access" => made && e.t == ARRAY && iter(e.v).all(|x| x.t == DOC),
            b"expires" => made && (e.t == DATE && e.millis() > now_ms() || e.t == NULL),
            b"limits" => made && e.t == DOC && iter(e.v).all(|x| x.is_num() && LIMITS.iter().any(|l| l.0.as_bytes() == x.key)),
            b"from" => made && e.t == ARRAY && iter(e.v).all(|x| x.t == STR),
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. A key takes label, access: [{{db, coll, level}}], expires (a date to come), limits: {{seconds, minute, once}} and from (a list of addresses); all but \"create\" and \"list\" take its id.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let (srv, door) = (cx.srv, crate::doors::http::DOOR.get().map(|d| &**d));
    let mut sess = crate::doors::web::session(srv, "manageApiKeys", &cx.sess.who.addr, cx.sess.client, cx.sess.server, None);
    (sess.users, sess.ids) = (cx.sess.users.clone(), cx.sess.ids.clone());
    let given = cx.body;
    // on a thread of its own, since the commands that this one runs begin and end as commands do
    let mut run = |body: &[u8]| -> Res<Vec<u8>> {
        let mut o = vec![];
        std::thread::scope(|s| s.spawn(|| manage(srv, &mut sess, door, &by, body, &mut o)).join()).unwrap_or_else(|_| bad("The command failed."))?;
        Ok(o)
    };
    let body = doc(|o| {
        o.str("manageApiKeys", what); // for what is said when it is refused
        o.str("do", does);
        o.bool("keep", true);
        if *does == "stop" {
            o.bool("stopped", what == "stop");
        }
        ["id", "label", "access", "expires", "limits", "from"].iter().filter_map(|k| get(given, k.as_bytes())).for_each(|e| o.el(&e));
    });
    o.extend(run(&body)?);
    Ok(())
}

/// Ends the cursors of a key that can't read them any more.
fn forget(srv: &Server, a: &App) {
    let name = a.name();
    srv.cursors.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, c| !c.owner.iter().any(|(u, db)| *u == name && db == "$external"));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn some() -> App {
        let place = |db: &str, coll: Option<&str>, level| Place { db: db.into(), coll: coll.map(str::to_string), level };
        App {
            id: "a".into(),
            user: [3; 16],
            label: "A".into(),
            owner: "o".into(),
            key: vec![7; 32],
            created: 5,
            expires: Some(6),
            places: vec![place("shop", None, Level::Read), place("shop", Some("orders"), Level::Write)],
            limits: [1, 2, 3],
            stopped: false,
        }
    }
    #[test]
    fn settings_come_back() {
        let a = some();
        let u = User { db: "$external".into(), name: "app.a".into(), id: [3; 16], sha1: None, sha256: None, roles: vec![], custom: doc(|o| o.doc("app", &a.to_doc())), limits: vec![], late: false };
        let b = App::of(&u).unwrap();
        assert!(b.to_doc() == a.to_doc() && b.places == a.places && b.user == a.user);
        // whatever is missing is not allowed
        let none = App::of(&User { custom: doc(|o| o.doc("app", EMPTY)), ..u.clone() }).unwrap();
        assert!(none.stopped && none.places.is_empty() && none.key.is_empty());
        assert!(App::of(&User { db: "admin".into(), ..u }).is_none());
    }
    #[test]
    fn rights_of_each_level() {
        let mut a = some();
        let rights = |a: &App| crate::types::show::json(&El { t: ARRAY, key: b"", v: &a.privileges() });
        assert!(rights(&a).contains("\"insert\"") && !rights(&a).contains("drop") && !rights(&a).contains("create"));
        a.places.truncate(1);
        assert!(!rights(&a).contains("insert") && !rights(&a).contains("remove") && rights(&a).contains("listCollections"));
        a.places[0].level = Level::Manage;
        assert!(rights(&a).contains("remove") && rights(&a).contains("dropIndex"));
    }
}

//! API keys: with one, a program uses the database over HTTP from where it can't open a connection of its own, as in a Worker of
//! Cloudflare. keys.rs says what every key has; here is what this kind may do, and the two ways to manage them: the dashboard's page, and
//! the command manageApiKeys.
use super::Door;
use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::report;
use crate::commands::cmd::{Cx, Server, Session};
use crate::doors::keys::{Key, Kind, Limit, can_open, check_db, is_closed, limits_from, limits_of, put_limits, put_sources, sources};
use crate::doors::run;
use crate::doors::web_server::{Peer, lock};
use crate::storage::people::User;
use crate::storage::store::Catalog;
use crate::types::bson::*;
use std::collections::BTreeSet;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// No agent has the id "api", whose keys would look the same.
static KIND: Kind = Kind { user: "app.", key: "kalki_api_", field: "app", gone: "There is no such key any more." };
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
const LIMITS: [Limit; 3] = [
    Limit { name: "seconds", what: "seconds for a command", least: 1, usual: 30, most: 120 },
    Limit { name: "minute", what: "commands in a minute", least: 1, usual: 6000, most: 1_000_000 },
    Limit { name: "once", what: "commands at a time", least: 1, usual: 32, most: 128 },
];
pub struct App {
    pub key: Key,
    places: Vec<Place>,
    limits: [i64; 3],
}
impl App {
    /// None: an ordinary user.
    pub fn of(u: &User) -> Option<App> {
        let d = KIND.settings(u)?;
        Some(App { key: Key::of(&KIND, u, d)?, places: places(d).unwrap_or_default(), limits: limits_of(&LIMITS, d) })
    }
    /// The one that has this key, whether or not it may come in.
    pub fn find(cat: &Catalog, key: &str) -> Option<App> {
        KIND.find(cat, key).and_then(App::of)
    }
    fn to_doc(&self) -> Vec<u8> {
        doc(|o| {
            self.key.put(o);
            self.put_settings(o);
        })
    }
    /// What the dashboard shows as well.
    fn put_settings(&self, o: &mut Vec<u8>) {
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
        o.bool("stopped", self.key.stopped);
        put_limits(&LIMITS, self.limits, o);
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
        self.key.save(srv, sess, new, &self.privileges(), &self.to_doc(), from)
    }
    /// Takes the settings as the page sends them.
    fn set(&mut self, d: &[u8]) -> Res<()> {
        self.key.set(d)?;
        self.places = places(d)?;
        if self.places.is_empty() || self.places.len() > MOST_PLACES {
            return bad(format!("A key needs from 1 to {MOST_PLACES} collections or databases that it may use."));
        }
        for p in &self.places {
            check_db(&p.db)?;
            if is_closed(&p.db) {
                return bad(format!("{} belongs to the server itself. No key opens it.", p.db));
            }
            if let Some(c) = p.coll.as_ref().filter(|c| !can_open(c)) {
                return bad(format!("\"{c}\" is no name of a collection that a key can open."));
            }
        }
        self.limits = limits_from(&LIMITS, d)?;
        Ok(())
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

// ---- the dashboard's page ----

/// What a change says, and for the rest what the key has.
fn completed(a: &App, cat: &Catalog, body: &[u8]) -> Vec<u8> {
    let old = doc(|o| {
        a.key.show(o);
        a.put_settings(o);
        cat.users.iter().filter(|u| u.id == a.key.user).for_each(|u| put_sources(u, o));
    });
    let limits = [opt_doc(body, "limits"), opt_doc(&old, "limits")];
    doc(|o| {
        ["label", "access", "expires", "from"].iter().filter_map(|k| get(body, k.as_bytes()).or(get(&old, k.as_bytes()))).for_each(|e| o.el(&e));
        o.doc("limits", &doc(|o| LIMITS.iter().filter_map(|l| limits.iter().find_map(|d| get(d, l.name.as_bytes()))).for_each(|e| o.el(&e))));
    })
}
/// Keys that are being changed. Each change reads the key and writes all of it, so two at once could undo each other: a key that was
/// stopped would be open again. Static, because the command has no way to the doors; ids are random, so databases that share a process don't
/// get into each other's way.
static CHANGING: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static CHANGED: Condvar = Condvar::new();
struct Changing(String);
impl Changing {
    fn begin(id: &str) -> Res<Changing> {
        let all = lock(&CHANGING);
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
        lock(&CHANGING).remove(&self.0);
        CHANGED.notify_all();
    }
}
/// What the page "API keys" asks for. `body.do` says what. Whoever may see users sees them, and whoever may change users may change these.
pub fn manage(srv: &Server, sess: &mut Session, door: Option<&Door>, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    if !srv.auth {
        return bad("API keys need a server that asks for a sign-in. Start it with --auth.");
    }
    run::may_see_users(srv, sess, body)?;
    let _alone = opt_str(body, "id").map(Changing::begin).transpose()?;
    let what = opt_str(body, "do").unwrap_or("");
    match what {
        "list" => return list(srv, door, o),
        "new" => return create(srv, sess, by, body, o),
        "change" | "key" | "stop" | "delete" => {}
        _ => return bad("The page asks for something that this server doesn't know."),
    }
    let cat = srv.db.catalog()?;
    let u = KIND.user(&cat, opt_str(body, "id").unwrap_or(""))?;
    let Some(mut a) = App::of(u) else { return err(USER_NOT_FOUND, KIND.gone) };
    // (the commands that change it need the catalog)
    drop(cat);
    let done = match what {
        "change" => {
            let body = if opt_bool(body, "keep", false) { completed(&a, &*srv.db.catalog()?, body) } else { body.into() };
            a.set(&body)?;
            a.save(srv, sess, false, Some(&sources(&body)))?;
            "changed"
        }
        "key" => {
            let key = a.key.renew();
            a.save(srv, sess, false, None)?;
            o.str("key", &key);
            "replaced"
        }
        "stop" => {
            a.key.stopped = opt_bool(body, "stopped", true);
            a.save(srv, sess, false, None)?;
            forget(srv, &a);
            if a.key.stopped { "stopped" } else { "started" }
        }
        _ => {
            a.key.delete(srv, sess)?;
            forget(srv, &a);
            "deleted"
        }
    };
    tell(&a, done, by);
    Ok(())
}
fn tell(a: &App, what: &str, by: &str) {
    report::say('I', "ACCESS", &format!("API key {} ({}) {what} by {by}", a.key.id, a.key.label));
}
fn list(srv: &Server, door: Option<&Door>, o: &mut Vec<u8>) -> Res<()> {
    let cat = srv.db.catalog()?;
    let all = cat.users.iter().filter_map(|u| Some((App::of(u)?, u))).map(|(a, u)| {
        let d = doc(|o| {
            a.key.show(o);
            a.put_settings(o);
            put_sources(u, o);
            let (calls, last) = door.map_or((0, None), |d| d.places.used(a.key.user));
            o.i64("calls", calls);
            if let Some(t) = last {
                o.date("last", t);
            }
        });
        V::own(DOC, d)
    });
    o.raw(ARRAY, b"keys", &V::array(all).b);
    Ok(())
}
fn create(srv: &Server, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let (key, secret) = Key::new(&KIND, by);
    let mut a = App { key, places: vec![], limits: [0; 3] };
    a.set(body)?;
    a.save(srv, sess, true, Some(&sources(body)))?;
    tell(&a, "made", by);
    o.str("id", &a.key.id);
    o.str("key", &secret);
    Ok(())
}

// ---- the command ----

/// The command manageApiKeys, for whoever makes keys in a script: {manageApiKeys: "create", label, access, expires, limits, from}, and "list",
/// "change", "renew", "stop", "start" and "delete" with an id. Nothing that it doesn't understand passes silently, as a key could then do more
/// than was meant.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    const ACTIONS: [(&str, &str); 7] = [("create", "new"), ("list", "list"), ("change", "change"), ("renew", "key"), ("stop", "stop"), ("start", "stop"), ("delete", "delete")];
    if part() != Part::None {
        return bad("API keys can't be used with a sharded cluster yet.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    let Some((_, does)) = ACTIONS.iter().find(|a| a.0 == what) else { return bad(format!("manageApiKeys has to be one of: {}.", ACTIONS.map(|a| a.0).join(", "))) };
    check_fields(cx.body, what)?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let (srv, door) = (cx.srv, super::DOOR.get().map(|d| &**d));
    let peer = Peer { addr: cx.sess.who.addr.to_string(), client: cx.sess.client, server: cx.sess.server };
    let mut sess = run::session(srv, "manageApiKeys", &peer, None);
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
/// Is there nothing in the command that this action doesn't know?
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    let made = matches!(what, "create" | "change");
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"id" => !matches!(what, "create" | "list") && e.t == STR,
            b"label" => made && e.t == STR,
            b"access" => made && e.t == ARRAY && iter(e.v).all(|x| x.t == DOC),
            b"expires" => made && (e.t == DATE && e.millis() > now_ms() || e.t == NULL),
            b"limits" => made && e.t == DOC && iter(e.v).all(|x| x.is_num() && LIMITS.iter().any(|l| l.name.as_bytes() == x.key)),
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
    Ok(())
}

/// Ends the cursors of a key that can't read them any more.
fn forget(srv: &Server, a: &App) {
    let name = a.key.name();
    srv.cursors.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, c| !c.owner.iter().any(|(u, db)| *u == name && db == "$external"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::keys::tests::{some, user_of};
    fn app() -> App {
        let place = |db: &str, coll: Option<&str>, level| Place { db: db.into(), coll: coll.map(str::to_string), level };
        App { key: some(&KIND), places: vec![place("shop", None, Level::Read), place("shop", Some("orders"), Level::Write)], limits: [1, 2, 3] }
    }
    #[test]
    fn settings_come_back() {
        let a = app();
        let u = user_of(&a.key, &a.to_doc());
        let b = App::of(&u).unwrap();
        assert!(b.to_doc() == a.to_doc() && b.places == a.places && b.key.user == a.key.user);
        // whatever is missing is not allowed
        let none = App::of(&user_of(&a.key, EMPTY)).unwrap();
        assert!(none.key.stopped && none.places.is_empty());
        assert!(App::of(&User { db: "admin".into(), ..u }).is_none());
    }
    #[test]
    fn rights_of_each_level() {
        let mut a = app();
        let rights = |a: &App| crate::types::show::json(&El { t: ARRAY, key: b"", v: &a.privileges() });
        assert!(rights(&a).contains("\"insert\"") && !rights(&a).contains("drop") && !rights(&a).contains("create"));
        a.places.truncate(1);
        assert!(!rights(&a).contains("insert") && !rights(&a).contains("remove") && rights(&a).contains("listCollections"));
        a.places[0].level = Level::Manage;
        assert!(rights(&a).contains("remove") && rights(&a).contains("dropIndex"));
    }
}

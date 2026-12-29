//! Agents: programs with an AI model behind them, which come in through mcp.rs with a key instead of a password. Each is a user of the
//! database "$external" with a role of its own, so that the rights hold for it as for everybody else. What rights can't say (hidden
//! fields, what it has to ask for, limits, when the key ends) is kept in the user's customData, and tools.rs sees to it. What agents
//! change, and what becomes of agents, is written down by changes.rs.
pub mod changes;
pub mod mcp;
pub mod tools;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Server, Session};
use crate::base::err::*;
use crate::base::clock::now_ms;
use crate::types::bson::doc;
use crate::commands::rights::On;
use crate::storage::store::{Catalog, User};
use crate::{commands::auth, doors::dashboard};
use aws_lc_rs::{constant_time, digest};
use std::net::IpAddr;

/// The names of their users and roles begin with this.
const NAME: &str = "agent.";
/// Keys begin with this, then come the agent's id and 32 secret bytes.
const KEY: &str = "kalki_";
/// What agents have done, on this member. The oldest entries go when it is full.
const LOG: (&str, &str) = ("local", "agentLog");
const LOG_SIZE: i64 = 32 << 20;
const MOST_ACCESS: usize = 200;
const MOST_HIDDEN: usize = 100;

/// Whether an agent may do something.
#[derive(Clone, Copy, PartialEq, PartialOrd, Eq, Ord, Debug)]
pub enum Mode {
    Off,
    /// Only what a person has approved.
    Ask,
    Allow,
}
const MODES: [(&str, Mode); 3] = [("off", Mode::Off), ("ask", Mode::Ask), ("allow", Mode::Allow)];
/// What an agent may read: a collection, or a whole database, without some of the fields. And what it may change there.
pub struct Access {
    pub db: String,
    /// None: all collections, also later ones.
    pub coll: Option<String>,
    pub hide: Vec<String>,
    /// One for each of changes::ACTS.
    pub acts: [Mode; 5],
}
/// Name, least, usual and most of each limit: seconds and documents of a call, kilobytes of its answer, calls in a minute and at a time,
/// and documents that one call may change.
const LIMITS: [(&str, i64, i64, i64); 6] = [("seconds", 1, 10, 300), ("docs", 1, 100, 1000), ("kb", 1, 256, 4096), ("minute", 1, 60, 600), ("once", 1, 2, 8), ("writes", 1, 100, 1000)];
pub struct Agent {
    pub id: String,
    /// Of its user.
    pub user: [u8; 16],
    pub label: String,
    owner: String,
    /// The SHA-256 of its key. Random keys of this length need nothing slower.
    key: Vec<u8>,
    created: i64,
    expires: Option<i64>,
    pub access: Vec<Access>,
    /// It may see how the server does, and what is slow.
    pub perf: bool,
    /// It may read the server's log.
    pub log: bool,
    /// It sees the values in slow queries too.
    pub values: bool,
    /// It may read large collections from one end to the other.
    pub scans: bool,
    limits: [i64; 6],
    pub stopped: bool,
}
/// Databases of the server itself, which no agent gets.
pub fn closed(db: &str) -> bool {
    matches!(db, "admin" | "config" | "local")
}
/// Is one of these paths the other, or inside it?
pub fn overlap(a: &str, b: &str) -> bool {
    let within = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.is_empty() || r.starts_with('.'));
    within(a, b) || within(b, a)
}
impl Agent {
    /// None: an ordinary user.
    pub fn of(u: &User) -> Option<Agent> {
        let id = u.name.strip_prefix(NAME).filter(|_| u.db == "$external")?;
        let d = get(&u.custom, b"agent").filter(|d| d.t == DOC)?.v;
        let time = |k: &[u8]| get(d, k).filter(|e| e.t == DATE).map(|e| e.millis());
        let (text, given) = (|k| opt_str(d, k).unwrap_or("").to_string(), opt_doc(d, "limits"));
        Some(Agent {
            id: id.into(),
            user: u.id,
            label: text("label"),
            owner: text("owner"),
            key: get(d, b"key").filter(|k| k.t == BIN && k.v.len() == 5 + 32).map(|k| k.v[5..].to_vec()).unwrap_or_default(),
            created: time(b"created").unwrap_or(0),
            expires: time(b"expires"),
            access: accesses(d),
            perf: opt_bool(d, "perf", false),
            log: opt_bool(d, "log", false),
            values: opt_bool(d, "values", false),
            scans: opt_bool(d, "scans", false),
            limits: LIMITS.map(|(k, least, usual, most)| opt_int(given, k, usual).clamp(least, most)),
            stopped: opt_bool(d, "stopped", true),
        })
    }
    fn to_doc(&self) -> Vec<u8> {
        doc(|o| {
            o.str("label", &self.label);
            o.str("owner", &self.owner);
            o.raw(BIN, b"key", &[&(self.key.len() as u32).to_le_bytes()[..], &[0], &self.key].concat());
            o.date("created", self.created);
            if let Some(t) = self.expires {
                o.date("expires", t);
            }
            self.put_settings(o);
        })
    }
    /// What the dashboard shows as well.
    pub fn put_settings(&self, o: &mut Vec<u8>) {
        let list = self.access.iter().map(|a| {
            V::own(
                DOC,
                doc(|o| {
                    o.str("db", &a.db);
                    if let Some(c) = &a.coll {
                        o.str("coll", c);
                    }
                    o.raw(ARRAY, b"hide", &V::array(a.hide.iter().map(|h| V::str(h))).b);
                    let word = |m: Mode| MODES.iter().find(|x| x.1 == m).map_or("off", |x| x.0);
                    o.doc("may", &doc(|o| changes::ACTS.iter().zip(a.acts).for_each(|(k, m)| o.str(k, word(m)))));
                }),
            )
        });
        o.raw(ARRAY, b"access", &V::array(list).b);
        for (k, v) in [("perf", self.perf), ("log", self.log), ("values", self.values), ("scans", self.scans), ("stopped", self.stopped)] {
            o.bool(k, v);
        }
        o.doc("limits", &doc(|o| LIMITS.iter().zip(self.limits).for_each(|(l, n)| o.int(l.0, n))));
    }
    pub fn name(&self) -> String {
        format!("{NAME}{}", self.id)
    }
    pub fn seconds(&self) -> i64 {
        self.limits[0]
    }
    pub fn docs(&self) -> i64 {
        self.limits[1]
    }
    pub fn bytes(&self) -> usize {
        self.limits[2] as usize * 1024
    }
    pub fn minute(&self) -> i64 {
        self.limits[3]
    }
    pub fn once(&self) -> i64 {
        self.limits[4]
    }
    /// Documents that one call may change.
    pub fn writes(&self) -> i64 {
        self.limits[5]
    }
    pub fn expired(&self) -> bool {
        self.expires.is_some_and(|t| t <= now_ms())
    }
    /// The fields it must not see of this collection. None: it must not see any of it.
    pub fn sees(&self, db: &str, coll: &str) -> Option<Vec<&str>> {
        if closed(db) || coll.starts_with("system.") {
            return None;
        }
        let mut all = self.access.iter().filter(|a| a.db == db && a.coll.as_ref().is_none_or(|c| c == coll)).peekable();
        all.peek()?;
        let mut hide: Vec<&str> = all.flat_map(|a| a.hide.iter().map(|h| &h[..])).collect();
        // a path and one inside it can't both be taken out
        hide.sort_unstable();
        hide.dedup_by(|b, a| overlap(a, b));
        Some(hide)
    }
    /// May it do this (a place in changes::ACTS) to this collection? What is said of the collection counts more than what is said of its
    /// database. Where something is hidden nothing can be changed, because the answers would tell of it.
    pub fn may_change(&self, db: &str, coll: &str, act: usize) -> Mode {
        if self.sees(db, coll).is_none_or(|hide| !hide.is_empty()) {
            return Mode::Off;
        }
        let here = |own: bool| self.access.iter().filter(move |a| a.db == db && if own { a.coll.as_deref() == Some(coll) } else { a.coll.is_none() }).filter_map(|a| a.acts.get(act).copied()).min();
        here(true).or(here(false)).unwrap_or(Mode::Off)
    }
    /// Is there anything where it may do this?
    pub fn changes(&self, act: usize) -> bool {
        self.access.iter().any(|a| a.acts.get(act).is_some_and(|m| *m != Mode::Off))
    }
    fn save(&self, srv: &Server, sess: &mut Session, new: bool, from: Option<&[u8]>) -> Res<()> {
        save(srv, sess, &self.name(), &self.privileges(), &doc(|o| o.doc("agent", &self.to_doc())), new, from)
    }
    /// The privileges of its role. What it has to ask for is not among them: whoever approves it uses their own.
    fn privileges(&self) -> Vec<u8> {
        let acts = |o: &mut Vec<u8>, list: &[&str]| o.raw(ARRAY, b"actions", &V::array(list.iter().map(|a| V::str(a))).b);
        let on = self.access.iter().map(|a| {
            doc(|o| {
                o.doc(
                    "resource",
                    &doc(|o| {
                        o.str("db", &a.db);
                        o.str("collection", a.coll.as_deref().unwrap_or(""));
                    }),
                );
                let mut can = vec!["find", "listIndexes", "collStats"];
                if a.coll.is_none() {
                    can.push("listCollections");
                }
                for (m, rights) in a.acts.iter().zip([&["insert"][..], &["update"], &["remove"], &["createCollection", "createIndex"], &[]]) {
                    if *m == Mode::Allow {
                        can.extend(rights);
                    }
                }
                acts(o, &can);
            })
        });
        let mut own = vec![];
        if self.perf {
            own.extend(["serverStatus", "inprog", "replSetGetStatus"]);
        }
        if self.log {
            own.push("getLog");
        }
        let own = (!own.is_empty()).then(|| {
            doc(|o| {
                o.doc("resource", &doc(|o| o.bool("cluster", true)));
                acts(o, &own);
            })
        });
        V::array(on.chain(own).map(|d| V::own(DOC, d))).b.into_owned()
    }
}
fn accesses(d: &[u8]) -> Vec<Access> {
    let one = |e: El| {
        let hide = get(e.v, b"hide").iter().flat_map(|h| h.items()).filter_map(|h| h.as_str().map(str::to_string)).collect();
        let may = opt_doc(e.v, "may");
        let acts = changes::ACTS.map(|k| opt_str(may, k).and_then(|w| MODES.iter().find(|m| m.0 == w)).map_or(Mode::Off, |m| m.1));
        Some(Access { db: opt_str(e.v, "db")?.into(), coll: opt_str(e.v, "coll").map(str::to_string), hide, acts })
    };
    get(d, b"access").filter(|a| a.t == ARRAY).iter().flat_map(|a| a.items()).filter(|e| e.t == DOC).filter_map(one).collect()
}

// ---- keys ----

/// A new key, and what is kept of it.
fn new_key(id: &str) -> (String, Vec<u8>) {
    let key = format!("{KEY}{id}_{}", crate::base::hash::hex(&random_bytes::<32>()));
    let kept = digest::digest(&digest::SHA256, key.as_bytes()).as_ref().to_vec();
    (key, kept)
}
/// The agent that has this key, whether or not it may come in.
pub fn find(cat: &Catalog, key: &str) -> Option<Agent> {
    let id = key.strip_prefix(KEY)?.split('_').next()?;
    let a = agent(cat, id).ok()?;
    let sum = digest::digest(&digest::SHA256, key.as_bytes());
    constant_time::verify_slices_are_equal(&a.key, sum.as_ref()).ok().map(|()| a)
}
pub fn agent(cat: &Catalog, id: &str) -> Res<Agent> {
    let name = format!("{NAME}{id}");
    let u = cat.users.iter().find(|u| u.name == name && u.db == "$external");
    u.and_then(Agent::of).map_or_else(|| err(USER_NOT_FOUND, "There is no such agent any more."), Ok)
}
/// Why an agent whose key is right can't come in.
pub fn turned_away(cat: &Catalog, a: &Agent, client: IpAddr, server: IpAddr) -> Option<&'static str> {
    if a.stopped {
        Some("This agent has been stopped in the dashboard.")
    } else if a.expired() {
        Some("This agent's key has expired. It can get a new one in the dashboard.")
    } else if !cat.users.iter().any(|u| u.id == a.user && auth::admits(cat, u, client, server)) {
        Some("This agent may not come in from this address.")
    } else {
        None
    }
}

// ---- the log ----

/// Runs a command to its end, as this session.
pub fn ask(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<Vec<u8>> {
    let stats = srv.thread_stats();
    let o = dashboard::run(srv, sess, &stats, body);
    srv.retire(&stats);
    match o {
        Some(o) if get(&o, b"ok").is_some_and(|x| x.truthy()) => Ok(o),
        Some(o) => err(opt_int(&o, "code", 1) as i32, opt_str(&o, "errmsg").unwrap_or("")),
        None => bad("The server can't read this command"),
    }
}
/// A session of the server itself.
pub fn own(srv: &Server) -> Session {
    let here = IpAddr::from([127, 0, 0, 1]);
    let mut s = dashboard::session(srv, "KalkiDB agents", "127.0.0.1:0", here, here, None);
    auth::be_member(&mut s);
    s
}
/// Writes an entry. It is on the disk when this returns.
pub fn note(srv: &Server, entry: &[u8]) -> Res<()> {
    let mut s = own(srv);
    if srv.db.any(&format!("{}.{}", LOG.0, LOG.1))?.is_none() {
        let made = ask(
            srv,
            &mut s,
            &doc(|o| {
                o.str("create", LOG.1);
                o.bool("capped", true);
                o.i64("size", LOG_SIZE);
                o.str("$db", LOG.0);
            }),
        );
        // another one may have been faster
        made.or_else(|e| if e.code == NAMESPACE_EXISTS { Ok(vec![]) } else { Err(e) })?;
    }
    let r = ask(
        srv,
        &mut s,
        &doc(|o| {
            o.str("insert", LOG.1);
            o.raw(ARRAY, b"documents", &V::array([V::own(DOC, entry.to_vec())]).b);
            o.str("$db", LOG.0);
        }),
    )?;
    match get(&r, b"writeErrors").and_then(|e| e.items().next()) {
        Some(e) => err(opt_int(e.v, "code", 1) as i32, opt_str(e.v, "errmsg").unwrap_or("")),
        None => Ok(()),
    }
}
/// The newest entries, of one agent or all, and when each agent was here last, unless only what is `recent` is wanted.
fn past(srv: &Server, id: Option<&str>, recent: bool, o: &mut Vec<u8>) -> Res<()> {
    let list = |body: Vec<u8>| -> Res<Vec<u8>> { Ok(get_path(&ask(srv, &mut own(srv), &body)?, b"cursor.firstBatch").map_or(EMPTY, |b| b.v).to_vec()) };
    let end = |o: &mut Vec<u8>| {
        o.doc("$readPreference", &doc(|o| o.str("mode", "secondaryPreferred")));
        o.str("$db", LOG.0);
    };
    let newest = list(doc(|o| {
        o.str("find", LOG.1);
        o.doc("filter", &doc(|o| id.iter().for_each(|id| o.str("agent", id))));
        o.doc("sort", &doc(|o| o.i32("$natural", -1)));
        o.i32("limit", 200);
        o.i32("batchSize", 200);
        end(o);
    }))?;
    o.raw(ARRAY, b"log", &newest);
    if recent {
        return Ok(());
    }
    let group = doc(|o| {
        o.str("_id", "$agent");
        o.doc("last", &doc(|o| o.str("$last", "$ts")));
        o.doc("calls", &doc(|o| o.i32("$sum", 1)));
    });
    let last = list(doc(|o| {
        o.str("aggregate", LOG.1);
        o.raw(ARRAY, b"pipeline", &V::array([V::own(DOC, doc(|o| o.doc("$group", &group)))]).b);
        o.doc("cursor", &doc(|o| o.i32("batchSize", 10_000)));
        end(o);
    }))?;
    o.raw(ARRAY, b"last", &last);
    Ok(())
}

// ---- the dashboard's page ----

/// Settings as the page sends them, put into an agent.
fn settings(a: &mut Agent, d: &[u8]) -> Res<()> {
    let clean = |s: &str| !s.chars().any(char::is_control);
    a.label = opt_str(d, "label").unwrap_or("").trim().into();
    if a.label.is_empty() || a.label.chars().count() > 80 || !clean(&a.label) {
        return bad("The name needs 1 to 80 characters.");
    }
    a.access = accesses(d);
    if a.access.len() > MOST_ACCESS {
        return bad(format!("An agent can have at most {MOST_ACCESS} entries of what it may read."));
    }
    for x in &a.access {
        if x.db.is_empty() || x.db.len() > 63 || x.db.contains(['/', '\\', '.', ' ', '"', '$', '\0']) {
            return bad(format!("\"{}\" is no name of a database.", x.db));
        }
        if closed(&x.db) {
            return bad(format!("{} belongs to the server itself. No agent can read it.", x.db));
        }
        if let Some(c) = x.coll.as_ref().filter(|c| c.is_empty() || c.len() > 190 || c.contains(['$', '\0']) || c.starts_with("system.")) {
            return bad(format!("\"{c}\" is no name of a collection that an agent can read."));
        }
        let wrong = |h: &&String| h.len() > 200 || !clean(h) || h.split('.').any(|p| p.is_empty() || p.starts_with('$'));
        if let Some(h) = x.hide.iter().find(wrong) {
            return bad(format!("\"{h}\" is no name of a field."));
        }
        if x.hide.len() > MOST_HIDDEN {
            return bad(format!("At most {MOST_HIDDEN} fields can be hidden in one entry."));
        }
        if x.acts[4] == Mode::Allow {
            return bad("Dropping something can't be undone, so an agent always has to ask for it.");
        }
        let hides = |y: &Access| !y.hide.is_empty() && y.db == x.db && (y.coll.is_none() || x.coll.is_none() || y.coll == x.coll);
        // (a whole database may have single collections with hidden fields, which then stay as they are)
        if x.acts.iter().any(|m| *m != Mode::Off) && a.access.iter().any(|y| hides(y) && (x.coll.is_some() || y.coll.is_none())) {
            let name = x.coll.as_ref().map_or(x.db.clone(), |c| format!("{}.{c}", x.db));
            return bad(format!("{name} has hidden fields, so an agent can only read it. Show all of its fields, or let it change nothing there."));
        }
    }
    [a.perf, a.log, a.values, a.scans] = ["perf", "log", "values", "scans"].map(|k| opt_bool(d, k, false));
    a.expires = get(d, b"expires").filter(|e| e.t == DATE).map(|e| e.millis());
    let given = opt_doc(d, "limits");
    for (i, (k, least, usual, most)) in LIMITS.iter().enumerate() {
        a.limits[i] = opt_int(given, k, *usual);
        if !(*least..=*most).contains(&a.limits[i]) {
            let what = ["seconds for a call", "documents in an answer", "kilobytes in an answer", "calls in a minute", "calls at a time", "documents changed by a call"][i];
            return bad(format!("The number of {what} has to be from {least} to {most}."));
        }
    }
    Ok(())
}
/// The addresses it may come from, as the user's authenticationRestrictions.
pub fn sources(d: &[u8]) -> Vec<u8> {
    let all: Vec<V> = get(d, b"from").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(V::str)).collect();
    let rule = (!all.is_empty()).then(|| V::own(DOC, doc(|o| o.raw(ARRAY, b"clientSource", &V::array(all).b))));
    V::array(rule).b.into_owned()
}
/// Changes the user of this name and its role with the commands for both, so that they are checked, kept and copied to other members like those of anyone.
pub fn save(srv: &Server, sess: &mut Session, name: &str, privileges: &[u8], custom: &[u8], new: bool, from: Option<&[u8]>) -> Res<()> {
    ask(
        srv,
        sess,
        &doc(|o| {
            o.str(if new { "createRole" } else { "updateRole" }, name);
            o.raw(ARRAY, b"privileges", privileges);
            o.raw(ARRAY, b"roles", EMPTY);
            o.str("$db", "admin");
        }),
    )?;
    let r = ask(
        srv,
        sess,
        &doc(|o| {
            o.str(if new { "createUser" } else { "updateUser" }, name);
            if new {
                let role = doc(|o| {
                    o.str("role", name);
                    o.str("db", "admin");
                });
                o.raw(ARRAY, b"roles", &V::array([V::own(DOC, role)]).b);
            }
            o.doc("customData", custom);
            if let Some(f) = from {
                o.raw(ARRAY, b"authenticationRestrictions", f);
            }
            o.str("$db", "$external");
        }),
    );
    if r.is_err() && new {
        let _ = drop_role(srv, sess, name);
    }
    r.map(|_| ())
}
pub fn drop_role(srv: &Server, sess: &mut Session, name: &str) -> Res<Vec<u8>> {
    ask(
        srv,
        sess,
        &doc(|o| {
            o.str("dropRole", name);
            o.str("$db", "admin");
        }),
    )
}
/// What the page "Agents" asks for. `body.do` says what. Whoever may see users sees agents, and whoever may change them may change these.
pub fn manage(srv: &Server, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    if !srv.auth {
        return bad("Agents need a server that asks for a sign-in. Start it with --auth.");
    }
    let stats = srv.thread_stats();
    let may = Cx::own(srv, sess, &stats, body, "$external", |cx| {
        cx.refresh()?;
        cx.need(On::Db("$external"), "viewUser")
    });
    srv.retire(&stats);
    may?;
    let id = opt_str(body, "id").unwrap_or("");
    let old = || agent(&*srv.db.catalog()?, id);
    match opt_str(body, "do").unwrap_or("") {
        "list" => {
            let cat = srv.db.catalog()?;
            let all = cat.users.iter().filter_map(|u| Some((Agent::of(u)?, u))).map(|(a, u)| {
                let d = doc(|o| {
                    o.str("id", &a.id);
                    o.str("label", &a.label);
                    o.str("owner", &a.owner);
                    o.date("created", a.created);
                    if let Some(t) = a.expires {
                        o.date("expires", t);
                    }
                    a.put_settings(o);
                    let from = iter(&u.limits).filter_map(|r| get(r.v, b"clientSource")).flat_map(|c| c.items().filter_map(|s| s.as_str().map(V::str)).collect::<Vec<_>>());
                    o.raw(ARRAY, b"from", &V::array(from).b);
                });
                V::own(DOC, d)
            });
            o.raw(ARRAY, b"agents", &V::array(all).b);
        }
        "writes" | "write" | "approve" | "refuse" => changes::manage(srv, sess, by, body, o)?,
        "log" => past(srv, opt_str(body, "id"), opt_bool(body, "recent", false), o)?,
        "new" => {
            let id = crate::base::hash::hex(&random_bytes::<6>());
            let (key, kept) = new_key(&id);
            let mut a = Agent {
                id,
                user: [0; 16],
                label: String::new(),
                owner: by.into(),
                key: kept,
                created: now_ms(),
                expires: None,
                access: vec![],
                perf: false,
                log: false,
                values: false,
                scans: false,
                limits: [0; 6],
                stopped: false,
            };
            settings(&mut a, body)?;
            changes::managed(srv, &a, by, "made", true, || a.save(srv, sess, true, Some(&sources(body))))?;
            o.str("id", &a.id);
            o.str("key", &key);
        }
        "change" => {
            let mut a = old()?;
            settings(&mut a, body)?;
            changes::managed(srv, &a, by, "changed", true, || a.save(srv, sess, false, Some(&sources(body))))?;
        }
        "key" => {
            let mut a = old()?;
            let (key, kept) = new_key(&a.id);
            a.key = kept;
            changes::managed(srv, &a, by, "new key", false, || a.save(srv, sess, false, None))?;
            o.str("key", &key);
        }
        "stop" => {
            let mut a = old()?;
            a.stopped = opt_bool(body, "stopped", true);
            changes::managed(srv, &a, by, if a.stopped { "stopped" } else { "started" }, false, || a.save(srv, sess, false, None))?;
        }
        "stopAll" => {
            let all: Vec<Agent> = srv.db.catalog()?.users.iter().filter_map(Agent::of).filter(|a| !a.stopped).collect();
            for mut a in all {
                a.stopped = true;
                changes::managed(srv, &a, by, "stopped", false, || a.save(srv, sess, false, None))?;
            }
        }
        "delete" => {
            let a = old()?;
            let name = a.name();
            changes::managed(srv, &a, by, "deleted", false, || {
                ask(
                    srv,
                    sess,
                    &doc(|o| {
                        o.str("dropUser", &name);
                        o.str("$db", "$external");
                    }),
                )?;
                drop_role(srv, sess, &name).map(|_| ())
            })?;
        }
        _ => return bad("The page asks for something that this server doesn't know."),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sees(access: &[(&str, Option<&str>, &[&str])]) -> Agent {
        let access = access.iter().map(|(db, coll, hide)| Access { db: db.to_string(), coll: coll.map(str::to_string), hide: hide.iter().map(|h| h.to_string()).collect(), acts: [Mode::Off; 5] }).collect();
        Agent { id: "a".into(), user: [0; 16], label: "A".into(), owner: "o".into(), key: vec![7; 32], created: 5, expires: Some(6), access, perf: true, log: false, values: false, scans: true, limits: [1, 2, 3, 4, 5, 6], stopped: false }
    }
    #[test]
    fn what_an_agent_sees() {
        let a = sees(&[("shop", None, &["card.number", "card"]), ("shop", Some("users"), &["mail", "cards"]), ("admin", None, &[]), ("x", Some("y"), &[])]);
        assert_eq!(a.sees("shop", "orders"), Some(vec!["card"]));
        assert_eq!(a.sees("shop", "users"), Some(vec!["card", "cards", "mail"]));
        assert_eq!(a.sees("x", "y"), Some(vec![]));
        for (db, coll) in [("x", "z"), ("shop2", "orders"), ("admin", "users"), ("shop", "system.views"), ("SHOP", "orders")] {
            assert!(a.sees(db, coll).is_none(), "{db}.{coll}");
        }
        assert!(overlap("a.b", "a") && overlap("a", "a.b") && overlap("a", "a") && !overlap("ab", "a") && !overlap("a.b", "a.c"));
    }
    #[test]
    fn what_an_agent_changes() {
        use Mode::*;
        let mut a = sees(&[("shop", None, &[]), ("shop", Some("orders"), &[]), ("shop", Some("users"), &["mail"]), ("shop", Some("orders"), &[])]);
        a.access[0].acts = [Allow, Allow, Ask, Off, Ask];
        a.access[1].acts = [Ask, Off, Allow, Off, Off];
        a.access[2].acts = [Allow; 5];
        a.access[3].acts = [Allow, Allow, Allow, Off, Off];
        let all = |a: &Agent, c: &str| [0, 1, 2, 3, 4].map(|i| a.may_change("shop", c, i));
        // the collection's own words count, the strictest of them, and nothing changes where something is hidden
        assert_eq!(all(&a, "other"), [Allow, Allow, Ask, Off, Ask]);
        assert_eq!(all(&a, "orders"), [Ask, Off, Allow, Off, Off]);
        assert_eq!(all(&a, "users"), [Off; 5]);
        assert_eq!((a.may_change("admin", "x", 0), a.may_change("shop", "system.views", 0), a.may_change("shop", "other", 9)), (Off, Off, Off));
        let b = Agent { access: accesses(&a.to_doc()), ..sees(&[]) };
        assert_eq!(all(&b, "other"), all(&a, "other"));
        // rights are only for what needs no approval
        a.access.truncate(1);
        let rights = crate::types::show::json(&El { t: ARRAY, key: b"", v: &a.privileges() });
        assert!(rights.contains("\"update\"") && !rights.contains("remove") && !rights.contains("drop") && !rights.contains("create"), "{rights}");
    }
    #[test]
    fn settings_come_back() {
        let a = sees(&[("shop", Some("users"), &["mail"])]);
        let custom = doc(|o| o.doc("agent", &a.to_doc()));
        let u = User { db: "$external".into(), name: "agent.a".into(), id: [3; 16], sha1: None, sha256: None, roles: vec![], custom, limits: vec![], late: false };
        let b = Agent::of(&u).unwrap();
        assert!(b.to_doc() == a.to_doc() && b.user == [3; 16] && b.expired() && b.sees("shop", "users") == Some(vec!["mail"]));
        // whatever is missing is not allowed
        let none = Agent::of(&User { custom: doc(|o| o.doc("agent", EMPTY)), ..u.clone() }).unwrap();
        assert!(none.stopped && !none.perf && !none.log && !none.scans && none.access.is_empty() && none.key.is_empty());
        assert!(Agent::of(&User { db: "admin".into(), ..u }).is_none());
    }
}

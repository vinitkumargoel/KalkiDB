//! Wire messages in, replies out: command dispatch, reads and writes. Administration is in admin.rs.
use crate::admin;
use crate::agg::{self, Agg, Env, Stage};
use crate::stage::{self, At};
use crate::auth::{self, Scram};
use crate::bson::*;
use crate::err::*;
use crate::exec::{self, Cursor, KILLED, MOVED, Query, Run, check_live};
use crate::expr;
use crate::params;
use crate::project::Proj;
use crate::query::{self, M};
use crate::rights::{self, On, Priv};
use crate::server;
use crate::state;
use crate::status::{self, Event, Stats};
use crate::store::{Catalog, Coll, Data, Db, MAX_DOC};
use crate::tls::Tls;
use crate::update::{Update, new_oid};
use crate::upkeep;
use crate::users;
use crate::work;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::*};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const MAX_MSG: usize = 48_000_000;
const BATCH_BYTES: usize = 16 << 20;
/// Longest message taken from a client that has yet to sign in.
pub const MAX_STRANGER: usize = 64 << 10;
const MAX_WRITES: usize = 100_000;
/// Documents and keys a command may look at on a network thread.
const BUDGET: i64 = 5000;

/// A command running on a pool thread, for currentOp and killOp.
pub struct OpInfo {
    pub id: i64,
    pub conn: i64,
    pub who: Arc<Who>,
    pub users: Vec<(String, String)>,
    pub start: Instant,
    pub kind: &'static str,
    pub ns: String,
    pub command: Vec<u8>,
    pub killed: Arc<AtomicBool>,
}
/// A client, as lists of connections show it.
pub struct Who {
    pub addr: String,
    /// What its driver says about itself. Clients of one program share this.
    pub about: OnceLock<Arc<[u8]>>,
}
impl Who {
    /// The name that the program gave itself.
    pub fn app(&self) -> &str {
        self.about.get().and_then(|a| get_path(a, b"application.name")).and_then(|n| n.as_str()).unwrap_or("")
    }
}
pub struct Server {
    pub db: Arc<Db>,
    pub auth: bool,
    pub port: u16,
    pub tls: Option<Tls>,
    pub cursors: Mutex<HashMap<i64, Box<Cur>>>,
    pub ops: Mutex<BTreeMap<i64, Arc<OpInfo>>>,
    pub next_op: AtomicI64,
    pub stats: Mutex<Vec<Arc<Stats>>>,
    pub retired: Stats,
    pub conns: AtomicI64,
    /// The open connections, by number.
    pub clients: Mutex<BTreeMap<i64, Arc<Who>>>,
    abouts: Mutex<HashSet<Arc<[u8]>>>,
    pub conns_made: AtomicI64,
    pub quit: AtomicBool,
    /// Most clients at a time, and how many were turned away.
    pub max_conns: i64,
    pub refused: AtomicI64,
    /// What autoCompact asked for: megabytes to win and whether once only.
    pub compacting: Mutex<Option<(i64, bool)>>,
}
impl Server {
    /// This server's name and port, as replies give them.
    pub fn host(&self) -> String {
        format!("{}:{}", admin::host(), self.port)
    }
    pub fn new(db: Arc<Db>, auth: bool, port: u16, tls: Option<Tls>, max_conns: i64) -> Server {
        Server {
            db,
            auth,
            port,
            tls,
            cursors: Mutex::default(),
            ops: Mutex::default(),
            next_op: AtomicI64::new(1),
            stats: Mutex::default(),
            retired: Stats::default(),
            conns: AtomicI64::new(0),
            clients: Mutex::default(),
            abouts: Mutex::default(),
            conns_made: AtomicI64::new(0),
            quit: AtomicBool::new(false),
            max_conns,
            refused: AtomicI64::new(0),
            compacting: Mutex::default(),
        }
    }
    pub fn thread_stats(&self) -> Arc<Stats> {
        let s = Arc::new(Stats::default());
        self.stats.lock().unwrap().push(s.clone());
        s
    }
    /// Keeps what a client says of itself, once for all clients that say the same.
    pub fn introduce(&self, who: &Who, about: &[u8]) {
        let mut all = self.abouts.lock().unwrap();
        let a = all.get(about).cloned().unwrap_or_else(|| {
            all.retain(|a| Arc::strong_count(a) > 1);
            let a: Arc<[u8]> = about.into();
            all.insert(a.clone());
            a
        });
        _ = who.about.set(a);
    }
    /// Keeps the counters of a thread that ends.
    pub fn retire(&self, s: &Arc<Stats>) {
        let mut all = self.stats.lock().unwrap();
        all.retain(|x| !Arc::ptr_eq(x, s));
        self.retired.absorb(s);
    }
    /// Timed work until the server stops: cleaning the log, expiring documents, closing idle cursors.
    pub fn chores(&self, stop: impl Fn()) {
        let mut ttl = Instant::now();
        let mut said = (String::new(), Instant::now());
        loop {
            for _ in 0..5 {
                std::thread::sleep(Duration::from_millis(200));
                if self.quit.load(Acquire) || crate::stopped() {
                    self.quit.store(true, Release);
                    return stop();
                }
            }
            if let Err(e) = self.db.tidy() {
                if said.0 != e.msg || said.1.elapsed().as_secs() >= 600 {
                    server::say('E', "STORAGE", &format!("cleaning up: {}", e.msg));
                    said = (e.msg, Instant::now());
                }
            }
            if ttl.elapsed().as_secs() as i64 >= params::int("ttlMonitorSleepSecs") {
                ttl = Instant::now();
                if params::on("ttlMonitorEnabled") {
                    admin::expire(&self.db);
                }
            }
            let idle = params::int("cursorTimeoutMillis");
            if idle > 0 {
                let mut all = self.cursors.lock().unwrap();
                let n = all.len();
                all.retain(|_, c| c.keep || (c.used.elapsed().as_millis() as i64) < idle);
                status::note(Event::CursorTimeout, (n - all.len()) as u64);
            }
        }
    }
}
/// What the server knows about one connection.
pub struct Session {
    pub id: i64,
    pub who: Arc<Who>,
    /// Both ends of the connection, as address restrictions see them.
    pub client: IpAddr,
    pub server: IpAddr,
    pub local: bool,
    /// The name in the client's certificate, once that has been checked.
    pub cert: Option<String>,
    pub users: Vec<(String, String)>,
    /// The ids of those users: one that was dropped and made again is someone else.
    pub ids: Vec<[u8; 16]>,
    pub privs: Vec<Priv>,
    pub ver: u64,
    pub scram: Option<Scram>,
    /// Raised when the client leaves while a command of its runs.
    pub gone: Arc<AtomicBool>,
}

pub enum Kind {
    Find(Box<Cursor>, Option<Proj>),
    Agg(Box<Agg>),
    List(Vec<Vec<u8>>, usize),
}
/// An open cursor between batches.
pub struct Cur {
    pub kind: Kind,
    pub ns: String,
    db: String,
    owner: Vec<(String, String)>,
    /// The collections it reads and the right that takes, which every further batch needs again.
    needs: Vec<agg::Need>,
    /// The id of the session it was opened in.
    pub session: Option<Vec<u8>>,
    pub used: Instant,
    pub keep: bool,
    light: bool,
    plan: String,
    command: Vec<u8>,
}

/// One command on its way through.
pub struct Cx<'a> {
    pub srv: &'a Server,
    pub sess: &'a mut Session,
    pub body: &'a [u8],
    pub seqs: &'a [(&'a str, &'a [u8])],
    pub db: &'a str,
    pub name: &'a str,
    pub arg: El<'a>,
    pub run: Run,
    pub nret: i64,
    /// Documents inserted, matched by updates, and deleted.
    pub did: [i64; 3],
    /// Documents that updates changed.
    pub nmod: i64,
    /// Is a cursor left open?
    pub open: bool,
    /// Statements of a write command, or documents to insert.
    pub parts: u64,
    /// The profiler's view, when it differs from the message.
    pub ns: Option<String>,
    pub command: Option<Vec<u8>>,
    pub lsn: u64,
    pub stats: &'a Stats,
    /// What an aggregation reads, for its cursor.
    needs: Vec<agg::Need>,
}

pub enum Outcome {
    /// The reply is written; it may leave once the log is on disk up to here.
    Done(u64),
    /// Needs a pool thread. Nothing was changed or written.
    Offload,
    Close,
}

pub enum Docs<'a> {
    Seq(&'a [u8]),
    Array(Iter<'a>),
}
impl<'a> Iterator for Docs<'a> {
    type Item = &'a [u8];
    fn next(&mut self) -> Option<&'a [u8]> {
        match self {
            Docs::Seq(s) if s.is_empty() => None,
            Docs::Seq(s) => {
                let (d, rest) = s.split_at(rd32(s) as usize);
                *s = rest;
                Some(d)
            }
            Docs::Array(it) => it.next().map(|e| if e.t == DOC { e.v } else { EMPTY }),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Need {
    None,
    Signed,
    Ns(&'static str),
    Db(&'static str),
    Cluster(&'static str),
}
type Run1 = fn(&mut Cx, &mut Vec<u8>) -> Res<()>;
/// A command: what runs it, what it takes to be allowed, and whether it always leaves the network thread.
pub struct Spec(pub Run1, pub Need, pub bool);

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "find" => Spec(find, Ns("find"), false),
        "insert" => Spec(insert, Ns("insert"), false),
        "update" => Spec(update, Ns("update"), false),
        "delete" => Spec(delete, Ns("remove"), false),
        "getMore" => Spec(get_more, Signed, false),
        "aggregate" => Spec(aggregate, Signed, false),
        "findAndModify" | "findandmodify" => Spec(find_and_modify, Ns("find"), false),
        "count" => Spec(count, Ns("find"), false),
        "distinct" => Spec(distinct, Ns("find"), false),
        "killCursors" => Spec(kill_cursors, Signed, false),
        "explain" => Spec(admin::explain, Signed, true),
        _ => return users::spec(name).or_else(|| server::spec(name)).or_else(|| upkeep::spec(name)).or_else(|| state::spec(name)).or_else(|| admin::spec(name)),
    })
}

pub fn write_error(e: &Err, o: &mut Vec<u8>) {
    o.f64("ok", 0.0);
    o.str("errmsg", &e.msg);
    o.i32("code", e.code);
    let n = code_name(e.code);
    o.str("codeName", if n.is_empty() { "Location" } else { n });
    if n.is_empty() {
        // unnamed codes are called by their number
        o.truncate(o.len() - "codeName".len() - 1 - 4 - "Location".len() - 1 - 1);
        o.str("codeName", &format!("Location{}", e.code));
    }
    o.extend_from_slice(&e.extra);
}

/// Handles one complete message, adding any reply to o.
pub fn handle(srv: &Server, sess: &mut Session, stats: &Stats, m: &[u8], pooled: bool, o: &mut Vec<u8>) -> Outcome {
    let op = rd32(&m[12..]);
    let start = o.len();
    let parsed = parse_message(op, m);
    if parsed.is_none() && op != 2013 {
        return Outcome::Close;
    }
    // moreToCome: the sender wants no reply
    let quiet = op == 2013 && m.get(16).is_some_and(|f| f & 2 != 0);
    o.extend_from_slice(&[0; 4]);
    o.extend_from_slice(&(srv.next_op.load(Relaxed) as u32).to_le_bytes());
    o.extend_from_slice(&m[4..8]);
    if op == 2013 {
        o.extend_from_slice(&2013u32.to_le_bytes());
        o.extend_from_slice(&[0; 5]);
    } else {
        o.extend_from_slice(&1u32.to_le_bytes());
        o.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
    }
    let at = o.begin();
    // A bug in one command must not take the others down: it fails alone, unless it was changing data, when the
    // collection's lock refuses to go on (see Coll::write).
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &parsed {
        Some((body, seqs)) => command(srv, sess, stats, body, seqs, pooled, o),
        None => {
            write_error(&Err { code: 22, msg: "the message holds a document that is damaged or nested too deeply".into(), extra: vec![] }, o);
            Some(0)
        }
    }));
    let r = r.unwrap_or_else(|_| {
        if !srv.db.log.sound() {
            eprintln!("fatal: a command failed while it changed shared data; stopping, a restart recovers");
            std::process::abort();
        }
        o.truncate(at + 4);
        write_error(&Err { code: 1, msg: "internal error; the server's log says more".into(), extra: vec![] }, o);
        Some(0)
    });
    let Some(lsn) = r else {
        o.truncate(start);
        return Outcome::Offload;
    };
    o.end(at);
    stats.add(status::REQUESTS, 1);
    stats.add(status::BYTES_IN, m.len() as u64);
    if quiet {
        o.truncate(start);
    } else {
        let n = (o.len() - start) as u32;
        o[start..start + 4].copy_from_slice(&n.to_le_bytes());
        stats.add(status::BYTES_OUT, n as u64);
    }
    Outcome::Done(lsn)
}
type Parsed<'a> = (&'a [u8], Vec<(&'a str, &'a [u8])>);
fn parse_message(op: u32, m: &[u8]) -> Option<Parsed<'_>> {
    match op {
        2013 => {
            let flags = rd32(m.get(16..20)?);
            let end = m.len() - if flags & 1 != 0 { 4 } else { 0 };
            let mut p = m.get(20..end)?;
            let (mut body, mut seqs) = (None, vec![]);
            while let Some((&k, rest)) = p.split_first() {
                if k == 0 {
                    let d = validate(rest, 0)?;
                    if body.replace(d).is_some() {
                        return None;
                    }
                    p = &rest[d.len()..];
                } else if k == 1 {
                    let n = rest.get(..4).map(rd32)? as usize;
                    let s = rest.get(4..n)?;
                    let z = nul(s)?;
                    let docs = &s[z + 1..];
                    let mut d = docs;
                    while !d.is_empty() {
                        d = &d[validate(d, 0)?.len()..];
                    }
                    seqs.push((std::str::from_utf8(&s[..z]).ok()?, docs));
                    p = &rest[n..];
                } else {
                    return None;
                }
            }
            Some((body?, seqs))
        }
        2004 => {
            // the old query message, which clients still open with
            let p = m.get(20..)?;
            let z = nul(p)?;
            Some((validate(p.get(z + 9..)?, 0)?, vec![]))
        }
        _ => None,
    }
}

/// Runs a command into the reply document being built. None: it has to move to a pool thread.
/// Errors of scripts say which command ran them.
fn in_script(mut e: Err, name: &str, ns: &str) -> Err {
    if crate::js::has_failed() {
        let who = match name.to_ascii_lowercase().as_str() {
            "find" => format!("Executor error during find command: {ns}"),
            "getmore" => "Executor error during getMore".into(),
            "update" | "delete" => format!("Plan executor error during {name}"),
            "findandmodify" => "Plan executor error during findAndModify".into(),
            _ => format!("Executor error during {name} command on namespace: {ns}"),
        };
        e.msg = format!("{who} :: caused by :: {}", e.msg);
    }
    e
}
fn command(srv: &Server, sess: &mut Session, stats: &Stats, body: &[u8], seqs: &[(&str, &[u8])], pooled: bool, o: &mut Vec<u8>) -> Option<u64> {
    let mark = o.len();
    let fail = |e: &Err, o: &mut Vec<u8>| {
        o.truncate(mark);
        write_error(e, o);
        Some(0)
    };
    let first = iter(body).next();
    // the old form wraps the command: {$query: {...}}
    let Some(arg) = first else { return fail(&Err { code: PARSE, msg: "no command given".into(), extra: vec![] }, o) };
    let name = std::str::from_utf8(arg.key).unwrap_or("?");
    let db = opt_str(body, "$db").unwrap_or("admin");
    // a dot here would name another database's collections, past the rights check
    if !crate::store::valid_db(db) {
        return fail(&Err { code: 73, msg: format!("Invalid database name: '{}'", &db[..(0..=db.len().min(80)).rev().find(|&i| db.is_char_boundary(i)).unwrap()]), extra: vec![] }, o);
    }
    let Some(sp) = spec(name) else {
        return fail(&Err { code: 59, msg: format!("no such command: '{name}'"), extra: vec![] }, o);
    };
    if sp.2 && !pooled {
        return None;
    }
    if db != "admin" && !matches!(name, "find" | "insert" | "update" | "delete" | "getMore" | "aggregate") && server::admin_only(name) {
        return fail(&Err { code: UNAUTHORIZED, msg: format!("{name} may only be run against the admin database."), extra: vec![] }, o);
    }
    let mut cx = Cx { srv, sess, body, seqs, db, name, arg, run: Run::default(), nret: 0, did: [0; 3], nmod: 0, open: false, parts: 0, ns: None, command: None, lsn: 0, stats, needs: vec![] };
    let profiling = srv.db.profiling.load(Relaxed);
    // one of 16 short commands is timed for all of them
    let weight = if pooled { 1 } else { 16 * (stats.get(status::REQUESTS) % 16 == 0) as u64 };
    let start = (profiling || weight > 0).then(Instant::now);
    let op = if pooled {
        let killed = Arc::new(AtomicBool::new(false));
        cx.run.killed = Some(killed.clone());
        let id = srv.next_op.fetch_add(1, Relaxed);
        let whole = if matches!(name, "aggregate" | "currentOp") { "$cmd.aggregate" } else { "$cmd" };
        let ns = format!("{db}.{}", arg.as_str().unwrap_or(whole));
        let command = shown(name, body);
        cx.run.gone = matches!(name, "find" | "getMore" | "aggregate" | "count" | "distinct" | "explain" | "validate").then(|| cx.sess.gone.clone());
        let i = OpInfo { id, conn: cx.sess.id, who: cx.sess.who.clone(), users: cx.sess.users.clone(), start: Instant::now(), kind: op_kind(name), ns, command, killed };
        srv.ops.lock().unwrap().insert(id, Arc::new(i));
        Some(Listed(srv, id))
    } else {
        cx.run.budget = BUDGET;
        None
    };
    exec::begin(&mut cx.run, body);
    let r = cx.allowed(sp.1).and_then(|_| cx.common()).and_then(|_| state::start(&mut cx)).and_then(|_| {
        loop {
            // a collection that was dropped or renamed in between is looked up again
            match sp.0(&mut cx, o) {
                Err(e) if e.code == MOVED => o.truncate(mark),
                r => return r,
            }
        }
    });
    // a limit met where no error could be returned: what was found so far is not the answer
    let r = r.and_then(|_| work::check());
    drop(op);
    let failed = match r {
        Err(e) if e.code == OFFLOAD => return None,
        Err(e) => {
            let e = in_script(e, name, &cx.ns.take().unwrap_or_else(|| arg.as_str().map_or_else(|| format!("{db}.$cmd.{name}"), |c| format!("{db}.{c}"))));
            fail(&e, o);
            Some(e)
        }
        Ok(()) => {
            o.f64("ok", 1.0);
            None
        }
    };
    // which counter, and whether it is a command, a read or a write
    let (k, sort) = match name {
        "insert" => (0, 2),
        "find" => (1, 1),
        "update" => (2, 2),
        "delete" => (3, 2),
        "getMore" => (4, 1),
        "aggregate" => (6, 1),
        "count" | "distinct" => (5, 1),
        "findAndModify" | "findandmodify" => (5, 2),
        _ => (5, 0),
    };
    stats.add(status::OPS + k, cx.parts.max(1));
    stats.command(name, failed.is_some());
    if sort > 0 {
        for (i, n) in cx.did.into_iter().enumerate().filter(|x| x.1 > 0) {
            stats.add(status::DOCS + i, n as u64);
        }
        if sort == 1 || k == 5 {
            stats.add(status::DOCS + 3, cx.nret as u64);
        }
        stats.add(status::KEYS_SEEN, cx.run.keys);
        stats.add(status::DOCS_SEEN, cx.run.docs);
    }
    if let Some(t) = start.filter(|_| weight > 0) {
        stats.add(status::TIME + sort, t.elapsed().as_micros() as u64 * weight);
    }
    if failed.as_ref().is_some_and(|e| e.code == TIMEOUT) {
        stats.add(status::TIMEOUTS, 1);
    }
    if profiling {
        admin::profile(&mut cx, start.unwrap().elapsed(), o.len() - mark, failed.as_ref());
    }
    let wc = opt_doc(body, "writeConcern");
    if opt_bool(wc, "j", false) || opt_str(wc, "w") == Some("majority") {
        cx.lsn = srv.db.log.written();
    }
    Some(cx.lsn)
}
/// Takes a command off the list of running ones, however it ends.
struct Listed<'a>(&'a Server, i64);
impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.0.ops.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
    }
}
pub fn op_kind(name: &str) -> &'static str {
    match name {
        "find" => "query",
        "insert" => "insert",
        "update" => "update",
        "delete" => "remove",
        "getMore" => "getmore",
        _ => "command",
    }
}
/// A command as others may see it: large parts cut, secrets left out.
pub fn shown(name: &str, body: &[u8]) -> Vec<u8> {
    let secret = matches!(name, "createUser" | "updateUser" | "saslStart" | "saslContinue" | "hello" | "isMaster" | "ismaster");
    if body.len() < 10_000 && !secret {
        return body.to_vec();
    }
    let mut o = Vec::new();
    let d = o.begin();
    for e in iter(body) {
        if secret && matches!(e.key, b"pwd" | b"payload" | b"speculativeAuthenticate" | b"customData") {
            o.raw(STR, e.key, &V::str("xxx").b);
        } else if e.v.len() < 2000 {
            o.el(&e);
        } else {
            o.raw(STR, e.key, &V::str("(too long)").b);
        }
    }
    o.end(d);
    o
}

fn roles_of(cat: &Catalog, s: &Session) -> Vec<(String, String)> {
    cat.users.iter().filter(|u| s.ids.contains(&u.id)).flat_map(|u| u.roles.clone()).collect()
}
impl<'a> Cx<'a> {
    pub fn ns(&self) -> Res<String> {
        match self.arg.as_str() {
            Some(c) if c.contains('\0') => err(73, "namespaces cannot have embedded null characters"),
            Some(c) if c.starts_with('.') => err(73, format!("Collection names cannot start with '.': {c}")),
            Some(c) if !c.is_empty() => Ok(format!("{}.{c}", self.db)),
            Some(_) => err(73, format!("Invalid namespace specified '{}.'", self.db)),
            None => err(73, format!("collection name has invalid type {}", type_name(self.arg.t))),
        }
    }
    /// Checks the types of a command's fields: s text, o object, a array, n number, b true or false, f that or a number. A ! says
    /// that the field is needed.
    pub fn fields(&self, want: &[(&str, &str)]) -> Res<()> {
        for (k, t) in want {
            let e = if *k == self.name { Some(self.arg) } else { get(self.body, k.as_bytes()) };
            let Some(e) = e.filter(|e| !matches!(e.t, NULL | UNDEF)) else {
                if t.ends_with('!') {
                    return err(40414, format!("BSON field '{}.{k}' is missing but a required field", self.name));
                }
                continue;
            };
            let (ok, name) = match t.as_bytes()[0] {
                b's' => (e.t == STR, " 'string'"),
                b'o' => (e.t == DOC, " 'object'"),
                b'a' => (e.t == ARRAY, " 'array'"),
                b'n' => (e.is_num(), "s '[decimal, int, double, long]'"),
                b'b' => (e.t == BOOL, " 'bool'"),
                _ => (e.t == BOOL || e.is_num(), "s '[bool, double, decimal, int, long]'"),
            };
            if !ok {
                return err(TYPE, format!("BSON field '{}.{k}' is the wrong type '{}', expected type{name}", self.name, type_name(e.t)));
            }
        }
        Ok(())
    }
    /// Works the signed-in users' rights out again after any change to users or roles.
    fn refresh(&mut self) -> Res<()> {
        let v = self.srv.db.version.load(Acquire);
        if self.sess.ver != v {
            let cat = self.srv.db.catalog()?;
            let s = &mut *self.sess;
            s.ids.retain(|id| cat.users.iter().any(|u| u.id == *id && auth::admits(&cat, u, s.client, s.server)));
            s.users = s.ids.iter().filter_map(|id| cat.users.iter().find(|u| u.id == *id)).map(|u| (u.name.clone(), u.db.clone())).collect();
            s.privs = rights::privileges(&cat, &roles_of(&cat, s));
            self.sess.ver = v;
        }
        Ok(())
    }
    pub fn may(&self, on: &On, act: &str) -> bool {
        !self.srv.auth || rights::action(act).is_some_and(|a| rights::allows(&self.sess.privs, on, a))
    }
    /// The roles given to the signed-in users.
    pub fn roles(&self) -> Res<Vec<(String, String)>> {
        Ok(roles_of(&*self.srv.db.catalog()?, self.sess))
    }
    pub fn need(&mut self, on: On, act: &str) -> Res<()> {
        if self.may(&on, act) {
            return Ok(());
        }
        if self.sess.users.is_empty() {
            return err(UNAUTHORIZED, format!("Command {} requires authentication", self.name));
        }
        err(UNAUTHORIZED, format!("not authorized on {} to execute command {}", self.db, expr::json(&El { t: DOC, key: b"", v: &shown(self.name, self.body) })))
    }
    fn allowed(&mut self, n: Need) -> Res<()> {
        if !self.srv.auth {
            return Ok(());
        }
        self.refresh()?;
        let c = self.arg.as_str().unwrap_or("");
        match n {
            Need::None => Ok(()),
            Need::Signed if self.sess.users.is_empty() => err(UNAUTHORIZED, format!("Command {} requires authentication", self.name)),
            Need::Signed => Ok(()),
            Need::Ns(a) => self.need(On::Ns(self.db, c), a),
            Need::Db(a) => self.need(On::Db(self.db), a),
            Need::Cluster(a) => self.need(On::Cluster, a),
        }
    }
    /// Refuses options that would change results if they were passed over.
    fn common(&mut self) -> Res<()> {
        known(self.name, self.body)?;
        if let Some((k, _)) = self.seqs.iter().find(|s| !takes(self.name, s.0.as_bytes())) {
            return unknown(self.name, k.as_bytes());
        }
        for e in iter(self.body) {
            match e.key {
                b"collation" => simple(&e)?,
                b"readConcern" if e.t == DOC => match opt_str(e.v, "level") {
                    Some("linearizable") if let Some(s) = stage::stores(self.body) => {
                        return err(72, format!("Command aggregate does not support {{ readConcern: {{ level: \"linearizable\", provenance: \"clientSupplied\" }} }} :: caused by :: {s} cannot be used with a 'linearizable' read concern level"));
                    }
                    Some(l @ ("snapshot" | "linearizable")) => return err(123, format!("node needs to be a replica set member to use readConcern: {l}")),
                    None | Some("local" | "available" | "majority") => {}
                    Some(l) => return bad(format!("Enumeration value '{l}' for field 'readConcern.level' is not a valid value.")),
                },
                b"apiVersion" if e.as_str() != Some("1") => return err(322, "API version must be \"1\""),
                b"apiStrict" | b"apiDeprecationErrors" if get(self.body, b"apiVersion").is_none() => return err(4886600, "Provided apiStrict and/or apiDeprecationErrors without passing apiVersion"),
                b"apiStrict" if e.truthy() && !STABLE.contains(&self.name) => return err(323, format!("Provided apiStrict:true, but the command {} is not in API Version 1", self.name)),
                b"txnNumber" | b"autocommit" | b"startTransaction" => return err(20, "Transaction numbers are only allowed on a replica set member or mongos"),
                b"bypassDocumentValidation" if e.truthy() => {
                    let c = self.arg.as_str().unwrap_or("");
                    self.need(On::Ns(self.db, c), "bypassDocumentValidation")?;
                }
                b"writeConcern" if e.t != DOC => return err(TYPE, format!("BSON field '{}.writeConcern' is the wrong type '{}', expected type 'object'", self.name, type_name(e.t))),
                b"writeConcern" => {
                    if get(e.v, b"w").is_some_and(|w| w.as_i64().is_some_and(|w| w > 1)) {
                        return bad("cannot use 'w' > 1 when a host is not replicated");
                    }
                    if let Some(w) = opt_str(e.v, "w").filter(|w| *w != "majority") {
                        return bad(format!("cannot use non-majority 'w' mode \"{w}\" when a host is not a member of a replica set"));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
    /// The documents of a write, and how many there are.
    pub fn docs(&self, name: &str) -> Res<(Docs<'a>, usize)> {
        let some = |d: Docs<'a>, n: usize| {
            if n == 0 || n > MAX_WRITES {
                return err(16, format!("Write batch sizes must be between 1 and {MAX_WRITES}. Got {n} operations."));
            }
            Ok((d, n))
        };
        if let Some((_, s)) = self.seqs.iter().find(|s| s.0 == name) {
            return some(Docs::Seq(s), Docs::Seq(s).count());
        }
        match get(self.body, name.as_bytes()) {
            Some(e) if e.t == ARRAY => {
                if let Some(x) = iter(e.v).find(|x| x.t != DOC) {
                    return err(TYPE, format!("BSON field '{}.{name}.{}' is the wrong type '{}', expected type 'object'", self.name, String::from_utf8_lossy(x.key), type_name(x.t)));
                }
                some(Docs::Array(iter(e.v)), iter(e.v).count())
            }
            _ => err(40414, format!("BSON field '{}.{name}' is missing but a required field", self.name)),
        }
    }
    /// The statements of an update or delete. After the first change a command has to stay on its thread, so a list
    /// that may take long moves to the pool before it starts.
    fn many(&mut self, name: &str) -> Res<Docs<'a>> {
        let (d, n) = self.docs(name)?;
        let by_id = |s: &[u8]| iter(opt_doc(s, "q")).any(|e| e.key == b"_id" && !query::is_ops(&e) && e.t != REGEX);
        if n > 1000 || n > 1 && !self.docs(name)?.0.all(by_id) {
            self.run.heavy()?;
        }
        Ok(d)
    }
    /// Checks what one statement of an update or delete asks for.
    fn statement(&self, s: &[u8]) -> Res<()> {
        let update = self.name == "update";
        for e in iter(s) {
            match e.key {
                b"q" | b"hint" => {}
                b"u" | b"c" | b"multi" | b"upsert" | b"arrayFilters" | b"upsertSupplied" | b"sampleId" if update => {}
                b"sort" if update => {
                    if opt_bool(s, "multi", false) {
                        return err(PARSE, "Cannot specify sort with multi=true");
                    }
                }
                b"limit" | b"sampleId" if !update => {}
                b"collation" => simple(&e)?,
                k => return err(40415, format!("BSON field '{0}.{0}s.{1}' is an unknown field.", self.name, String::from_utf8_lossy(k))),
            }
        }
        Ok(())
    }
    pub fn vars(&self, from: &[u8]) -> Res<Vec<(String, V<'static>)>> {
        get(from, b"let").iter().flat_map(|l| l.items()).map(|e| Ok((query::key_str(e.key)?.to_string(), expr::parse(&e)?.run(EMPTY)?))).collect()
    }
    pub fn filter(&self, e: Option<El>) -> Res<M> {
        let Some(e) = e else { return Ok(M::True) };
        if e.t != DOC {
            return err(TYPE, format!("BSON field '{}.filter' is the wrong type '{}', expected type 'object'", self.name, type_name(e.t)));
        }
        let mut m = query::parse_filter(e.v)?;
        if m.has_expr() {
            let vars = self.vars(self.body)?;
            if !vars.is_empty() {
                m.bind(&vars);
            }
            m = m.with_expr_hints();
        }
        Ok(m)
    }
}
/// Options every command takes.
pub fn generic(k: &[u8]) -> bool {
    matches!(
        k,
        b"$db" | b"lsid" | b"$clusterTime" | b"$readPreference" | b"readConcern" | b"writeConcern" | b"maxTimeMS" | b"comment" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" | b"txnNumber" | b"autocommit" | b"startTransaction"
    ) || matches!(k, b"stmtId" | b"$configTime" | b"$topologyTime" | b"$queryOptions" | b"$audit" | b"$client" | b"help" | b"clientOperationKey" | b"mayBypassWriteBlocking" | b"maxTimeMSOpOnly" | b"rawData" | b"includeQueryStatsMetrics")
}
/// The options of a command, for those whose options MongoDB checks. None: it takes whatever it is given.
fn options(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "find" => &["filter", "limit", "singleBatch", "batchSize", "projection", "sort", "skip", "hint", "collation", "let", "max", "min", "returnKey", "showRecordId", "tailable", "awaitData", "noCursorTimeout", "allowPartialResults", "allowDiskUse", "oplogReplay"],
        "insert" => &["documents", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds"],
        "update" => &["updates", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let"],
        "delete" => &["deletes", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let"],
        "aggregate" => &["pipeline", "cursor", "allowDiskUse", "hint", "collation", "let", "explain", "bypassDocumentValidation"],
        "findAndModify" | "findandmodify" => &["query", "update", "remove", "sort", "new", "fields", "upsert", "arrayFilters", "hint", "collation", "let", "bypassDocumentValidation", "bypassEmptyTsReplacement"],
        "count" => &["query", "limit", "skip", "hint", "collation", "fields"],
        "distinct" => &["key", "query", "collation", "hint"],
        "getMore" => &["collection", "batchSize"],
        "killCursors" => &["cursors"],
        "explain" => &["verbosity"],
        "create" => &["capped", "size", "max", "validator", "validationLevel", "validationAction", "indexOptionDefaults", "viewOn", "pipeline", "collation", "timeseries", "clusteredIndex", "expireAfterSeconds", "changeStreamPreAndPostImages", "storageEngine", "idIndex", "encryptedFields", "temp", "flags", "autoIndexId"],
        "createIndexes" => &["indexes", "commitQuorum", "ignoreUnknownIndexOptions"],
        "dropIndexes" | "deleteIndexes" => &["index"],
        "collMod" => &["index", "validator", "validationLevel", "validationAction", "viewOn", "pipeline", "timeseries", "expireAfterSeconds", "changeStreamPreAndPostImages", "cappedSize", "cappedMax", "dryRun"],
        "renameCollection" => &["to", "dropTarget", "stayTemp"],
        "listCollections" => &["filter", "nameOnly", "authorizedCollections", "cursor"],
        "listIndexes" => &["cursor"],
        "listDatabases" => &["filter", "nameOnly", "authorizedDatabases"],
        "compact" => &["force", "freeSpaceTargetMB", "dryRun"],
        "collStats" => &["scale"],
        "dbStats" => &["scale", "freeStorage"],
        "profile" => &["slowms", "sampleRate", "filter"],
        "saslStart" => &["mechanism", "payload", "options", "autoAuthorize"],
        "saslContinue" => &["conversationId", "payload"],
        "authenticate" => &["mechanism", "user"],
        "logout" => &[],
        "rotateCertificates" => &["message"],
        "connectionStatus" => &["showPrivileges"],
        "ping" | "drop" | "dropDatabase" | "endSessions" | "buildInfo" | "buildinfo" | "hostInfo" => &[],
        _ => return users::options(name).or_else(|| server::options(name)).or_else(|| upkeep::options(name)).or_else(|| state::options(name)),
    })
}
fn takes(name: &str, k: &[u8]) -> bool {
    generic(k) || options(name).is_none_or(|o| o.iter().any(|x| x.as_bytes() == k))
}
fn unknown<T>(name: &str, k: &[u8]) -> Res<T> {
    err(40415, format!("BSON field '{name}.{}' is an unknown field.", String::from_utf8_lossy(k)))
}
/// A misspelled option must not be passed over: a find whose filter is ignored finds everything.
pub fn known(name: &str, body: &[u8]) -> Res<()> {
    let Some(o) = options(name) else { return Ok(()) };
    match iter(body).skip(1).find(|e| !generic(e.key) && !o.iter().any(|x| x.as_bytes() == e.key)) {
        Some(e) => unknown(name, e.key),
        None => Ok(()),
    }
}
pub fn simple(e: &El) -> Res<()> {
    if e.t == DOC && !is_empty(e.v) && opt_str(e.v, "locale") != Some("simple") {
        return err(115, "collations other than 'simple' are not supported");
    }
    Ok(())
}
/// The commands of MongoDB's stable API that exist here.
const STABLE: &[&str] = &[
    "abortTransaction", "aggregate", "collMod", "commitTransaction", "count", "create", "createIndexes", "delete", "drop", "dropDatabase", "dropIndexes", "endSessions", "explain", "find", "findAndModify", "getMore", "hello", "insert",
    "killCursors", "listCollections", "listDatabases", "listIndexes", "ping", "refreshSessions", "renameCollection", "saslContinue", "saslStart", "update",
];
pub fn hint(d: &[u8]) -> Option<Vec<u8>> {
    let h = get(d, b"hint").filter(|h| !(h.t == DOC && is_empty(h.v)))?;
    let mut o = Vec::new();
    let a = o.begin();
    o.raw(h.t, b"", h.v);
    o.end(a);
    Some(o)
}
pub fn sort(d: &[u8], key: &str) -> Res<expr::SortSpec> {
    match get(d, key.as_bytes()) {
        Some(s) if s.t == DOC => expr::parse_sort(&s).or_else(|e| bad(e.msg.replace("$sort key ordering", "Failed to parse sort: sort key ordering"))),
        None => Ok(vec![]),
        Some(s) if s.t == NULL => Ok(vec![]),
        Some(s) => err(TYPE, format!("BSON field 'sort' is the wrong type '{}', expected type 'object'", type_name(s.t))),
    }
}

// ---- reading ----

pub fn find_query(cx: &Cx, b: &[u8]) -> Res<(Query, Option<Proj>)> {
    let filter = cx.filter(get(b, b"filter"))?;
    let proj = match get(b, b"projection") {
        Some(p) if p.t == DOC && !is_empty(p.v) => {
            let mut p = Proj::parse(p.v, true)?;
            let vars = cx.vars(b)?;
            if !vars.is_empty() {
                p.bind(&vars);
            }
            Some(p)
        }
        _ => None,
    };
    if filter.computes() && proj.as_ref().is_some_and(Proj::positional) {
        return err(224, "$expr is not allowed in this context");
    }
    let (skip, limit) = (opt_int(b, "skip", 0), opt_int(b, "limit", 0));
    if skip < 0 {
        return err(51024, format!("BSON field 'skip' value must be >= 0, actual value '{skip}'"));
    }
    if limit < 0 {
        return err(51024, format!("BSON field 'limit' value must be >= 0, actual value '{limit}'"));
    }
    let fields = proj.as_ref().and_then(|p| p.covered_fields());
    Ok((Query { filter, sort: sort(b, "sort")?, skip, limit, hint: hint(b), fields, proj: state::projection(b) }, proj))
}
/// {_id: value} and nothing else: skips the planner.
fn plain_id(b: &[u8]) -> Option<El<'_>> {
    let mut id = None;
    for e in iter(b) {
        match e.key {
            b"find" | b"limit" | b"singleBatch" | b"batchSize" | b"lsid" | b"$db" | b"projection" | b"$readPreference" | b"maxTimeMS" | b"$clusterTime" | b"readConcern" | b"apiVersion" => {}
            b"filter" => {
                let mut it = iter(e.v);
                let x = it.next().filter(|x| x.key == b"_id" && !matches!(x.t, DOC | ARRAY | REGEX | UNDEF))?;
                if it.next().is_some() {
                    return None;
                }
                id = Some(x);
            }
            _ => return None,
        }
    }
    id
}
fn find(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (srv, b) = (cx.srv, cx.body);
    let ns = cx.ns()?;
    let coll = srv.db.coll(&ns)?;
    if coll.is_none() && users::system(cx, cx.arg.as_str().unwrap())?.is_some() {
        let p = users::stages(b)?;
        let mut all = vec![];
        let d = all.begin();
        all.str("aggregate", cx.arg.as_str().unwrap());
        all.raw(ARRAY, b"pipeline", &p.b);
        all.end(d);
        let (a, ns) = open_agg(cx, &all)?;
        return open_cursor(cx, Kind::Agg(Box::new(a)), ns, opt_int(b, "batchSize", 101).max(0) as usize, opt_bool(b, "singleBatch", false), false, o);
    }
    if let Some(id) = plain_id(b) {
        let proj = match get(b, b"projection") {
            Some(p) if p.t == DOC && !is_empty(p.v) => Some(Proj::parse(p.v, true)?),
            _ => None,
        };
        let c = o.begin_el(DOC, b"cursor");
        let a = o.begin_el(ARRAY, b"firstBatch");
        cx.run.plan.push_str("IDHACK");
        if let Some(coll) = coll {
            let d = coll.look()?;
            cx.run.keys = 1;
            if let Some(rid) = d.find_id(&srv.db.log, &id) {
                o.raw(DOC, b"0", &[]);
                exec::emit(d.doc(&srv.db.log, rid).unwrap(), &proj, &M::True, o).map_err(|e| e.during("find", &ns))?;
                cx.run.docs = 1;
                cx.nret = 1;
            }
        }
        o.end(a);
        o.i64("id", 0);
        o.str("ns", &ns);
        o.end(c);
        return Ok(());
    }
    for k in ["min", "max", "returnKey", "showRecordId", "tailable"] {
        if get(b, k.as_bytes()).is_some_and(|e| if e.t == DOC { !is_empty(e.v) } else { e.truthy() }) {
            return err(115, format!("find option '{k}' is not supported"));
        }
    }
    let (q, proj) = find_query(cx, b)?;
    let single = opt_bool(b, "singleBatch", false);
    let batch = opt_int(b, "batchSize", 101);
    if batch < 0 {
        return err(51024, format!("BSON field 'batchSize' value must be >= 0, actual value '{batch}'"));
    }
    let Some(coll) = coll else {
        cx.run.plan.push_str("EOF");
        return open_cursor(cx, Kind::List(vec![], 0), ns, 0, true, false, o);
    };
    let light = matches!(q.filter, M::True) && q.sort.is_empty() && proj.is_none();
    let cu = Cursor::open(&srv.db, coll, q, &mut cx.run)?;
    open_cursor(cx, Kind::Find(Box::new(cu), proj), ns, batch as usize, single, light, o)
}
/// Writes the first batch and keeps the cursor when there may be more.
pub fn open_cursor(cx: &mut Cx, kind: Kind, ns: String, batch: usize, single: bool, light: bool, o: &mut Vec<u8>) -> Res<()> {
    let keep = opt_bool(cx.body, "noCursorTimeout", false);
    let mut cur = Box::new(Cur {
        kind,
        ns,
        db: cx.db.into(),
        owner: cx.sess.users.clone(),
        needs: vec![],
        session: get(opt_doc(cx.body, "lsid"), b"id").map(|i| i.v.to_vec()),
        used: Instant::now(),
        keep,
        light,
        plan: String::new(),
        command: vec![],
    });
    let c = o.begin_el(DOC, b"cursor");
    let ns = cur.ns.clone();
    let lead = cx.name.starts_with("list"); // these name the cursor before its documents, as in MongoDB
    let mut at = 0;
    if lead {
        o.i64("id", 0);
        at = o.len() - 8;
        o.str("ns", &ns);
    }
    let a = o.begin_el(ARRAY, b"firstBatch");
    let more = batch == 0 && !single && !matches!(&cur.kind, Kind::List(v, _) if v.is_empty()) || cur.fill(cx, batch, o)?;
    o.end(a);
    let mut id = 0;
    if more && !single {
        id = (expr::random_u64() >> 1) as i64;
        if cx.srv.auth {
            cur.needs = if cx.name == "find" { vec![(cx.db.into(), cx.arg.as_str().unwrap_or("").into(), "find")] } else { std::mem::take(&mut cx.needs) };
        }
        cur.plan = cx.run.plan.clone();
        if cx.srv.db.profiling.load(Relaxed) {
            cur.command = shown(cx.name, cx.body);
        }
        cx.srv.cursors.lock().unwrap().insert(id, cur);
        cx.stats.add(status::LONG_CURSORS, 1);
        cx.open = true;
    }
    cx.stats.add(status::CURSORS, 1);
    if lead {
        o[at..at + 8].copy_from_slice(&id.to_le_bytes());
    } else {
        o.i64("id", id);
        o.str("ns", &ns);
    }
    o.end(c);
    Ok(())
}
impl Cur {
    pub fn owned_by(&self, users: &[(String, String)]) -> bool {
        self.owner == users
    }
    /// Adds up to n documents to the array being written. False at the end.
    fn fill(&mut self, cx: &mut Cx, n: usize, o: &mut Vec<u8>) -> Res<bool> {
        let start = o.len();
        let mut i = 0;
        if n == 0 {
            return Ok(!matches!(&self.kind, Kind::List(v, _) if v.is_empty()));
        }
        let db = &cx.srv.db;
        let more = match &mut self.kind {
            Kind::Find(c, p) => {
                let m = if p.is_some() { c.q.filter.clone() } else { M::True };
                c.each(db, &mut cx.run, &mut |_, d| {
                    o.raw(DOC, &idx(i), &[]);
                    exec::emit(d, p, &m, o).map_err(|e| e.during("find", &self.ns))?;
                    i += 1;
                    Ok(i < n && o.len() - start < BATCH_BYTES)
                })?;
                !c.done
            }
            Kind::Agg(a) => {
                let cmd = if cx.name == "getMore" { "getMore" } else { "aggregate" };
                let mut env = Env::new(cx.srv, &mut cx.run, &self.db);
                loop {
                    if i >= n || o.len() - start >= BATCH_BYTES {
                        break !a.finished();
                    }
                    let Some(d) = a.next(&mut env, n - i).map_err(|e| e.during(cmd, &self.ns))? else { break false };
                    if d.len() > MAX_DOC + 16384 {
                        return err(10334, format!("BSONObj size: {} is invalid. Size must be between 0 and 16793600(16MB)", d.len()));
                    }
                    if i > 0 && o.len() - start + d.len() > BATCH_BYTES {
                        break true;
                    }
                    o.raw(DOC, &idx(i), d);
                    a.took();
                    i += 1;
                }
            }
            Kind::List(v, at) => {
                while i < n && *at < v.len() && o.len() - start < BATCH_BYTES {
                    o.raw(DOC, &idx(i), &v[*at]);
                    *at += 1;
                    i += 1;
                }
                *at < v.len()
            }
        };
        cx.nret = i as i64;
        Ok(more)
    }
}
fn get_more(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(id) = cx.arg.as_i64() else { return err(TYPE, "BSON field 'getMore.getMore' is the wrong type, expected type 'long'") };
    let batch = match opt_int(cx.body, "batchSize", 0) {
        0 => usize::MAX,
        n if n < 0 => return bad("Batch size for getMore must be nonnegative"),
        n => n as usize,
    };
    let mut cur = {
        let mut all = cx.srv.cursors.lock().unwrap();
        let Some(c) = all.get(&id) else { return err(CURSOR_NOT_FOUND, format!("cursor id {id} not found")) };
        if cx.srv.auth && c.owner != cx.sess.users {
            return err(UNAUTHORIZED, format!("cursor id {id} was not created by the authenticated user"));
        }
        if c.ns != format!("{}.{}", cx.db, opt_str(cx.body, "collection").unwrap_or("")) {
            return err(UNAUTHORIZED, format!("Requested getMore on namespace '{}.{}', but cursor belongs to a different namespace {}", cx.db, opt_str(cx.body, "collection").unwrap_or(""), c.ns));
        }
        if cx.srv.auth && !c.needs.iter().all(|(db, n, act)| cx.may(&On::Ns(db, n), act)) {
            return err(UNAUTHORIZED, format!("not authorized for getMore with cursor id {id}"));
        }
        if !c.light {
            cx.run.heavy()?; // before the cursor moves: a batch cannot start over
        }
        all.remove(&id).unwrap()
    };
    work::pin();
    cx.run.budget = i64::MAX;
    cx.ns = Some(cur.ns.clone());
    cx.run.plan = cur.plan.clone();
    let c = o.begin_el(DOC, b"cursor");
    let a = o.begin_el(ARRAY, b"nextBatch");
    let more = cur.fill(cx, batch, o)?;
    o.end(a);
    o.i64("id", if more { id } else { 0 });
    o.str("ns", &cur.ns);
    o.end(c);
    if more {
        cur.used = Instant::now();
        cx.srv.cursors.lock().unwrap().insert(id, cur);
        cx.open = true;
    }
    Ok(())
}
fn kill_cursors(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (mut gone, mut none) = (vec![], vec![]);
    let ns = cx.ns()?;
    let ids = get(cx.body, b"cursors");
    if cx.srv.auth {
        let foreign = |id: i64| cx.srv.cursors.lock().unwrap().get(&id).is_some_and(|c| c.owner != cx.sess.users);
        if ids.iter().flat_map(|e| e.items()).any(|e| foreign(e.as_i64().unwrap_or(0))) {
            cx.need(On::Ns(cx.db, cx.arg.as_str().unwrap_or("")), "killAnyCursor")?;
        }
    }
    for e in ids.iter().flat_map(|e| e.items()) {
        let id = e.as_i64().unwrap_or(0);
        let mut all = cx.srv.cursors.lock().unwrap();
        if all.get(&id).is_some_and(|c| c.ns == ns) {
            let c = all.remove(&id);
            drop(all);
            drop(c);
            gone.push(V::i64(id));
        } else {
            none.push(V::i64(id));
        }
    }
    for (k, v) in [("cursorsKilled", gone), ("cursorsNotFound", none), ("cursorsAlive", vec![]), ("cursorsUnknown", vec![])] {
        o.raw(ARRAY, k.as_bytes(), &V::array(v).b);
    }
    Ok(())
}

/// {"": {}}: a stage's argument when there is none.
fn empty_element() -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.doc("", EMPTY);
    o.end(d);
    o
}
/// Checks the rights a pipeline needs, and notes them for the batches to come.
fn may_run(cx: &mut Cx, stages: &[Stage], at: &At) -> Res<()> {
    match stages.first() {
        Some(Stage::Source(n, e)) if matches!(&n[..], "$listLocalSessions" | "$listSessions") && get(e, b"").is_some_and(|e| opt_bool(e.v, "allUsers", false)) => cx.need(On::Cluster, "listSessions")?,
        Some(Stage::Source(n, _)) if n == "$querySettings" => cx.need(On::Cluster, "querySettings")?,
        Some(Stage::Source(n, _)) if n == "$queryStats" => cx.need(On::Cluster, "queryStatsRead")?,
        Some(Stage::Source(n, _)) if n == "$listCatalog" => cx.need(On::Cluster, "listDatabases")?,
        _ => {}
    }
    stage::rights(stages, at, &mut cx.needs);
    cx.needs.clone().iter().try_for_each(|(db, c, act)| cx.need(On::Ns(db, c), act))
}
pub fn open_agg(cx: &mut Cx, body: &[u8]) -> Res<(Agg, String)> {
    let srv = cx.srv;
    let from = get(body, b"aggregate").and_then(|e| e.as_str());
    let p = get(body, b"pipeline").unwrap_or(El::MISSING);
    let at = At { db: cx.db, coll: from };
    let mut stages = stage::parse(&p, &at)?;
    let ns = at.ns();
    if srv.auth {
        may_run(cx, &stages, &at)?;
    }
    let vars = cx.vars(body)?;
    if !vars.is_empty() {
        agg::bind(&mut stages, &vars);
    }
    let mut made = None;
    if let Some(Stage::Source(n, e)) = stages.first() {
        made = Some(admin::source(cx, n, &get(e, b"").unwrap_or(El::MISSING))?);
    } else if let Some(d) = from.filter(|_| !stages.first().is_some_and(Stage::source)).map_or(Ok(None), |n| users::system(cx, n))? {
        stages.insert(0, Stage::Source("$system".into(), empty_element()));
        made = Some(d);
    }
    let mut env = Env::new(srv, &mut cx.run, cx.db);
    let a = Agg::open(&mut env, from, stages, hint(body), &mut |_, _| Ok(made.take().unwrap_or_default()))?;
    Ok((a, ns))
}
fn aggregate(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"pipeline").is_none() {
        return err(40414, "BSON field 'aggregate.pipeline' is missing but a required field");
    }
    if opt_bool(cx.body, "explain", false) {
        return admin::explain_of(cx, cx.body, true, o);
    }
    let Some(c) = get(cx.body, b"cursor") else { return err(PARSE, "The 'cursor' option is required, except for aggregate with the explain argument") };
    if c.t != DOC {
        return err(TYPE, "cursor field must be missing or an object");
    }
    stage::fields("cursor", c.v, &[("batchSize", "nint, double, decimal, long")])?;
    let batch = opt_int(c.v, "batchSize", 101);
    if batch < 0 {
        return bad(format!("BSON field 'batchSize' value must be >= 0, actual value '{batch}'"));
    }
    let (a, ns) = open_agg(cx, cx.body)?;
    open_cursor(cx, Kind::Agg(Box::new(a)), ns, batch as usize, false, false, o)
}
/// Documents that follow one another.
pub fn list(d: &[u8]) -> Docs<'_> {
    Docs::Seq(d)
}
fn count(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let filter = cx.filter(get(cx.body, b"query").filter(|q| q.t != NULL))?;
    let q = Query { filter, skip: opt_int(cx.body, "skip", 0), limit: opt_int(cx.body, "limit", 0).abs(), hint: hint(cx.body), ..Default::default() };
    let n = match cx.srv.db.coll(&cx.ns()?)? {
        Some(c) => exec::count(&cx.srv.db, &c, q, &mut cx.run)?,
        None => users::system(cx, cx.arg.as_str().unwrap())?.map_or(0, |d| list(&d).filter(|d| q.filter.matches(d)).count() as i64),
    };
    cx.nret = 1;
    o.int("n", n);
    Ok(())
}
fn distinct(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(key) = opt_str(cx.body, "key") else { return err(40414, "BSON field 'distinct.key' is missing but a required field") };
    let q = Query { filter: cx.filter(get(cx.body, b"query").filter(|q| q.t != NULL))?, hint: hint(cx.body), fields: Some(vec![key.into()]), ..Default::default() };
    let path = query::Path::new(key);
    let mut set: HashMap<u64, Vec<V<'static>>> = HashMap::new();
    let (mut out, mut size) = (vec![], 0);
    let mut take = |d: &[u8]| {
        exec::values(&El { t: DOC, key: b"", v: d }, &path.segs, &mut |v| {
            if v.t == MISSING || v.t == UNDEF {
                return;
            }
            let l = set.entry(v.hash()).or_default();
            if !l.iter().any(|x| x.el().same(v)) {
                l.push(V::new(v.t, v.v));
                out.push(V::new(v.t, v.v));
                size += v.v.len() + 3;
            }
        });
        if size > MAX_DOC { err(17217, "distinct too big, 16mb cap") } else { Ok(true) }
    };
    if let Some(c) = cx.srv.db.coll(&cx.ns()?)? {
        Cursor::open(&cx.srv.db, c, q, &mut cx.run)?.each(&cx.srv.db, &mut cx.run, &mut |_, d| take(d))?;
    } else if let Some(all) = users::system(cx, cx.arg.as_str().unwrap())? {
        list(&all).filter(|d| q.filter.matches(d)).try_for_each(|d| take(d).map(|_| ()))?;
    }
    out.sort_by(|a, b| a.el().cmp(&b.el()));
    let v = V::array(out);
    if v.b.len() > MAX_DOC {
        return err(17217, "distinct too big, 16mb cap");
    }
    o.raw(ARRAY, b"values", &v.b);
    Ok(())
}

// ---- writing ----

#[derive(Default)]
struct WriteErrors {
    buf: Vec<u8>,
    n: usize,
}
impl WriteErrors {
    /// Notes a statement's failure; errors that end the whole command are passed on.
    fn add(&mut self, name: &str, index: usize, e: Err) -> Res<()> {
        if matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED) {
            return Err(e);
        }
        let e = in_script(e, name, "");
        if e.code == 11000 {
            status::note(Event::Duplicate, 1);
        }
        let d = self.buf.begin_el(DOC, &idx(self.n));
        self.buf.i32("index", index as i32);
        self.buf.i32("code", e.code);
        self.buf.extend_from_slice(&e.extra);
        self.buf.str("errmsg", &e.msg);
        self.buf.end(d);
        self.n += 1;
        Ok(())
    }
    fn finish(self, o: &mut Vec<u8>) {
        if self.n > 0 {
            let a = o.begin_el(ARRAY, b"writeErrors");
            o.extend_from_slice(&self.buf);
            o.end(a);
        }
    }
}
fn check_id(e: &El) -> Res<()> {
    match e.t {
        ARRAY | REGEX | UNDEF => err(53, format!("The '_id' value cannot be of type {}", type_name(e.t))),
        DOC => match iter(e.v).find(|x| x.key.starts_with(b"$")) {
            Some(x) => err(52, format!("_id fields may not contain '$'-prefixed fields: {} is not valid for storage.", String::from_utf8_lossy(x.key))),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}
/// The document as it is stored: with an _id, first, and with the time in place of empty timestamps.
pub fn ready<'d>(d: &'d [u8], stamp: bool, buf: &'d mut Vec<u8>) -> Res<&'d [u8]> {
    if d.len() > MAX_DOC {
        return err(10334, format!("object to insert too large. size in bytes: {}, max size: {MAX_DOC}", d.len()));
    }
    let empty = |e: &El| stamp && e.t == TS && e.v == [0; 8] && e.key != b"_id";
    match iter(d).next() {
        Some(e) if e.key == b"_id" && !iter(d).any(|e| empty(&e)) => {
            check_id(&e)?;
            Ok(d)
        }
        _ => {
            buf.clear();
            let a = buf.begin();
            match get(d, b"_id") {
                Some(id) => {
                    check_id(&id)?;
                    buf.el(&id);
                }
                None => buf.raw(OID, b"_id", &new_oid()),
            }
            iter(d).filter(|e| e.key != b"_id").for_each(|e| if empty(&e) { buf.raw(TS, e.key, &expr::stamp()) } else { buf.el(&e) });
            buf.end(a);
            Ok(buf)
        }
    }
}
fn writable(name: &str) -> Res<()> {
    if name.starts_with("system.") { err(73, format!("cannot write to '{name}'")) } else { Ok(()) }
}
fn insert(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if let Some(r) = users::write(cx, o) {
        return r;
    }
    writable(cx.arg.as_str().unwrap())?;
    let ordered = opt_bool(cx.body, "ordered", true);
    let mut docs = cx.docs("documents")?.0.enumerate().peekable();
    let stamp = !opt_bool(cx.body, "bypassEmptyTsReplacement", false);
    let mut errs = WriteErrors::default();
    let (mut n, mut buf) = (0, vec![]);
    let db = &cx.srv.db;
    if let Err(e) = cx.run.free(&ns) {
        for (i, _) in docs {
            errs.add(cx.name, i, Err { extra: vec![], msg: e.msg.clone(), ..e })?;
            if ordered {
                break;
            }
        }
        cx.parts = errs.n as u64;
        o.int("n", 0);
        errs.finish(o);
        return Ok(());
    }
    let mut c = db.coll(&ns)?.map_or_else(|| db.create(&ns, None), Ok)?;
    'all: while docs.peek().is_some() {
        let mut d = c.change()?;
        if c.drop.load(Acquire) {
            drop(d);
            c = db.create(&ns, None)?;
            continue;
        }
        for (i, doc) in docs.by_ref().take(64) {
            let r = ready(doc, stamp, &mut buf).and_then(|x| d.insert(&db.log, &c, x));
            match r {
                Ok(_) => n += 1,
                Err(e) => {
                    errs.add(cx.name, i, e)?;
                    if ordered {
                        break 'all;
                    }
                }
            }
        }
    }
    cx.run.changes += 1;
    cx.did[0] = n;
    cx.parts = n as u64 + errs.n as u64;
    o.int("n", n);
    errs.finish(o);
    Ok(())
}

/// What an update did to one document.
struct Changed {
    modified: bool,
}
fn put(db: &Db, c: &Coll, d: &mut Data, rid: u32, old: &[u8], (new, forced): &(Vec<u8>, bool)) -> Res<Changed> {
    if new == old {
        return Ok(Changed { modified: *forced });
    }
    d.replace(&db.log, c, rid, new)?;
    Ok(Changed { modified: true })
}
/// Checks the shape of every statement of an update before the first one runs.
fn check_updates(cx: &Cx) -> Res<()> {
    for s in cx.docs("updates")?.0 {
        for e in iter(s) {
            let want = match (e.key, e.t) {
                (b"q", t) if t != DOC => "object",
                (b"u", t) if t != DOC && t != ARRAY => return err(PARSE, "Update argument must be either an object or an array"),
                (b"arrayFilters", ARRAY) => match iter(e.v).find(|x| x.t != DOC && x.t != NULL) {
                    Some(x) => return wrong_type(&format!("update.updates.arrayFilters.{}", String::from_utf8_lossy(x.key)), x.t, "object"),
                    None => continue,
                },
                (b"arrayFilters", t) if t != NULL => "array",
                (b"hint", t) if t != DOC && t != STR => return err(PARSE, "Hint must be a string or an object"),
                (b"multi" | b"upsert", STR | DOC | ARRAY) => "bool",
                _ => continue,
            };
            return wrong_type(&format!("update.updates.{}", String::from_utf8_lossy(e.key)), e.t, want);
        }
        for k in ["q", "u"] {
            if get(s, k.as_bytes()).is_none() {
                return err(40414, format!("BSON field 'update.updates.{k}' is missing but a required field"));
            }
        }
    }
    Ok(())
}
fn wrong_type<T>(field: &str, t: u8, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{field}' is the wrong type '{}', expected type '{want}'", type_name(t)))
}
/// The sort of a statement that changes one document.
fn first_by(d: &[u8]) -> Res<expr::SortSpec> {
    match get(d, b"sort") {
        Some(s) if s.t == DOC => expr::parse_sort(&s).or_else(|e| err(15975, e.msg)),
        _ => sort(d, "sort"),
    }
}
/// Inserts what an upsert makes, unless a match has appeared meanwhile (None: search again).
fn upsert(cx: &mut Cx, ns: &str, u: &Update, q: &Query) -> Res<Option<Vec<u8>>> {
    let db = &cx.srv.db;
    let new = u.upsert(&q.filter)?;
    check_id(&get(&new, b"_id").unwrap())?;
    cx.run.free(ns)?;
    let c = db.coll(ns)?.map_or_else(|| db.create(ns, None), Ok)?;
    let mut d = c.change()?;
    check_live(&c)?;
    if exec::exists_locked(db, &c, &d, q, &mut cx.run)? {
        return Ok(None);
    }
    d.insert(&db.log, &c, &new)?;
    cx.run.changes += 1;
    Ok(Some(new))
}
fn update(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    let name = cx.arg.as_str().unwrap();
    if let Some(r) = users::write(cx, o) {
        return r;
    }
    writable(name)?;
    let ordered = opt_bool(cx.body, "ordered", true);
    let (mut n, mut modified) = (0i64, 0i64);
    let mut errs = WriteErrors::default();
    let mut ups: Vec<u8> = vec![];
    let mut nups = 0;
    check_updates(cx)?;
    if cx.srv.auth && cx.docs("updates")?.0.any(|s| opt_bool(s, "upsert", false)) {
        cx.need(On::Ns(cx.db, name), "insert")?;
    }
    for (i, s) in cx.many("updates")?.enumerate() {
        cx.statement(s)?;
        cx.parts += 1;
        if i == 0 && cx.srv.db.profiling.load(Relaxed) {
            cx.command = Some(s.to_vec());
        }
        let r = loop {
            let before = cx.run.changes;
            let mut one = || -> Res<()> {
                let vars = cx.vars(cx.body)?;
                let mut filter = cx.filter(get(s, b"q"))?;
                if !vars.is_empty() {
                    filter.bind(&vars);
                }
                let many = opt_bool(s, "multi", false);
                let up = opt_bool(s, "upsert", false);
                if up {
                    no_expr(&filter)?;
                }
                if many && get(s, b"sort").is_some_and(|x| x.t == DOC) {
                    return err(PARSE, "Cannot specify sort with multi=true");
                }
                let mut u = Update::parse(&get(s, b"u").unwrap(), get(s, b"arrayFilters"))?;
                let mut vars = vars;
                if let Some(c) = get(s, b"c") {
                    if !matches!(u, Update::Pipe(_)) {
                        return err(51198, "Constant values may only be specified for pipeline updates");
                    }
                    vars.extend(c.items().map(|e| Ok((query::key_str(e.key)?.to_string(), V::new(e.t, e.v)))).collect::<Res<Vec<_>>>()?);
                }
                u.bind(&vars);
                if many && matches!(u, Update::Replace(_)) {
                    return err(PARSE, "multi update is not supported for replacement-style update");
                }
                let q = Query { filter, hint: hint(s), sort: first_by(s)?, ..Default::default() };
                let failed = |e: Err| e.writing("update");
                loop {
                    let mut hits = 0;
                    if let Some(c) = cx.srv.db.coll(&ns)? {
                        let db = &cx.srv.db;
                        if many {
                            if exec::single_id(&q.filter).is_none() && c.look()?.ids.count > 2000 {
                                cx.run.heavy()?;
                            }
                            let q2 = Query { filter: q.filter.clone(), hint: q.hint.clone(), ..Default::default() };
                            let mut changed = 0;
                            exec::change_many(db, &c, q2, &mut cx.run, &mut |d, rid, old| {
                                let new = u.apply(old, &q.filter, false)?;
                                changed += put(db, &c, d, rid, old, &new)?.modified as i64;
                                hits += 1;
                                Ok(())
                            })
                            .map_err(failed)?;
                            modified += changed;
                        } else if let Some(x) = exec::change_one(db, &c, &q, &mut cx.run, &mut |d, rid, old| {
                            let new = u.apply(old, &q.filter, false)?;
                            put(db, &c, d, rid, old, &new)
                        })
                        .map_err(failed)?
                        {
                            hits = 1;
                            modified += x.modified as i64;
                        }
                    }
                    if hits > 0 || !up {
                        n += hits;
                        return Ok(());
                    }
                    if let Some(new) = upsert(cx, &ns, &u, &q).map_err(failed)? {
                        n += 1;
                        let id = get(&new, b"_id").unwrap();
                        let d = ups.begin_el(DOC, &idx(nups));
                        ups.i32("index", i as i32);
                        ups.el(&id);
                        ups.end(d);
                        nups += 1;
                        return Ok(());
                    }
                }
            };
            match one() {
                Err(e) if e.code == MOVED && cx.run.changes == before => {} // look the collection up again
                Err(e) if e.code == MOVED => break err(KILLED, "query plan killed :: collection dropped"),
                r => break r,
            }
        };
        if let Err(e) = r {
            if matches!(e.code, 40323 | 40324) || e.msg == "Cannot specify sort with multi=true" || e.msg.starts_with("Each element of the 'pipeline'") {
                return Err(e); // no pipeline at all
            }
            errs.add(cx.name, i, e)?;
            if ordered {
                break;
            }
        }
    }
    (cx.did, cx.nmod) = ([nups as i64, n - nups as i64, 0], modified);
    o.int("n", n);
    errs.finish(o);
    if nups > 0 {
        let a = o.begin_el(ARRAY, b"upserted");
        o.extend_from_slice(&ups);
        o.end(a);
    }
    o.int("nModified", modified);
    Ok(())
}
fn delete(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    let name = cx.arg.as_str().unwrap();
    if let Some(r) = users::write(cx, o) {
        return r;
    }
    if name != "system.profile" {
        writable(name)?;
    }
    let ordered = opt_bool(cx.body, "ordered", true);
    let mut n = 0i64;
    let mut errs = WriteErrors::default();
    for (i, s) in cx.many("deletes")?.enumerate() {
        cx.statement(s)?;
        cx.parts += 1;
        if i == 0 && cx.srv.db.profiling.load(Relaxed) {
            cx.command = Some(s.to_vec());
        }
        let r = loop {
            let before = cx.run.changes;
            let mut one = || -> Res<()> {
                let q = Query { filter: cx.filter(get(s, b"q"))?, hint: hint(s), ..Default::default() };
                let limit = match get(s, b"limit").and_then(|l| l.as_i64()) {
                    Some(l @ (0 | 1)) => l,
                    Some(l) => return err(PARSE, format!("The limit field in delete objects must be 0 or 1. Got {l}")),
                    None => return err(40414, "BSON field 'delete.deletes.limit' is missing but a required field"),
                };
                let db = &cx.srv.db;
                let Some(c) = db.coll(&ns)? else { return Ok(()) };
                let failed = |e: Err| e.writing("delete");
                if limit == 1 {
                    n += exec::change_one(db, &c, &q, &mut cx.run, &mut |d, rid, _| d.remove(&db.log, &c, rid)).map_err(failed)?.is_some() as i64;
                    return Ok(());
                }
                if exec::single_id(&q.filter).is_none() && c.look()?.ids.count > 2000 {
                    cx.run.heavy()?;
                }
                exec::change_many(db, &c, q, &mut cx.run, &mut |d, rid, _| {
                    n += 1;
                    d.remove(&db.log, &c, rid)
                })
                .map_err(failed)
            };
            match one() {
                Err(e) if e.code == MOVED && cx.run.changes == before => {} // look the collection up again
                Err(e) if e.code == MOVED => break err(KILLED, "query plan killed :: collection dropped"),
                r => break r,
            }
        };
        if let Err(e) = r {
            errs.add(cx.name, i, e)?;
            if ordered {
                break;
            }
        }
    }
    cx.did[2] = n;
    o.int("n", n);
    errs.finish(o);
    Ok(())
}
fn no_expr(filter: &M) -> Res<()> {
    if filter.computes() { err(224, "$expr is not allowed in the query predicate for an upsert") } else { Ok(()) }
}
fn find_and_modify(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (b, ns) = (cx.body, cx.ns()?);
    let name = cx.arg.as_str().unwrap();
    writable(name)?;
    for (k, t, want) in [("query", DOC, "object"), ("fields", DOC, "object"), ("arrayFilters", ARRAY, "array")] {
        if let Some(e) = get(b, k.as_bytes()).filter(|e| e.t != t && e.t != NULL) {
            return wrong_type(&format!("{}.{k}", cx.name), e.t, want);
        }
    }
    if let Some(x) = get(b, b"arrayFilters").iter().flat_map(|f| f.items()).find(|x| x.t != DOC && x.t != NULL) {
        return wrong_type(&format!("{}.arrayFilters.{}", cx.name, String::from_utf8_lossy(x.key)), x.t, "object");
    }
    let filter = cx.filter(get(b, b"query").filter(|q| q.t != NULL))?;
    let (remove, new, up) = (opt_bool(b, "remove", false), opt_bool(b, "new", false), opt_bool(b, "upsert", false));
    let u = match get(b, b"update") {
        Some(_) if remove => return err(PARSE, "Cannot specify both an 'update' and 'remove'=true"),
        _ if remove && get(b, b"arrayFilters").is_some() => return err(PARSE, "Cannot specify 'arrayFilters' and 'remove'=true"),
        Some(u) => {
            let mut u = Update::parse(&u, get(b, b"arrayFilters"))?;
            u.bind(&cx.vars(b)?);
            Some(u)
        }
        None if remove => None,
        None => return err(PARSE, "Either an update or remove=true must be specified"),
    };
    if remove && (up || new) {
        return err(PARSE, if up { "Cannot specify both 'upsert'=true and 'remove'=true " } else { "Cannot specify both 'new'=true and 'remove'=true; 'remove' always returns the deleted document" });
    }
    for a in [remove.then_some("remove"), (!remove).then_some("update"), up.then_some("insert")].into_iter().flatten() {
        cx.need(On::Ns(cx.db, name), a)?;
    }
    let proj = match get(b, b"fields") {
        Some(p) if p.t == DOC && !is_empty(p.v) => Some(Proj::parse(p.v, true)?),
        _ => None,
    };
    if new && proj.as_ref().is_some_and(|p| p.first) {
        return bad("cannot use a positional projection and return the new document");
    }
    if up {
        no_expr(&filter)?;
    }
    let q = Query { filter, sort: first_by(b)?, hint: hint(b), ..Default::default() };
    let failed = |e: Err| e.writing("findAndModify");
    loop {
        let mark = o.len();
        let mut hit = false;
        if let Some(c) = cx.srv.db.coll(&ns)? {
            let db = &cx.srv.db;
            hit = exec::change_one(db, &c, &q, &mut cx.run, &mut |d, rid, old| {
                let l = o.begin_el(DOC, b"lastErrorObject");
                o.i32("n", 1);
                if !remove {
                    o.bool("updatedExisting", true);
                }
                o.end(l);
                let Some(u) = &u else {
                    o.raw(DOC, b"value", &[]);
                    exec::emit(old, &proj, &q.filter, o)?;
                    return d.remove(&db.log, &c, rid);
                };
                let doc = u.apply(old, &q.filter, false)?;
                o.raw(DOC, b"value", &[]);
                exec::emit(if new { &doc.0 } else { old }, &proj, if new { &M::True } else { &q.filter }, o)?;
                put(db, &c, d, rid, old, &doc)?;
                Ok(())
            })
            .map_err(failed)?
            .is_some();
        }
        if hit {
            cx.nret = 1;
            cx.did[if remove { 2 } else { 1 }] = 1;
            return Ok(());
        }
        o.truncate(mark);
        let mut made = None;
        if up {
            let u = u.as_ref().unwrap();
            made = upsert(cx, &ns, u, &q).map_err(failed)?;
            if made.is_none() {
                continue; // someone else inserted it first
            }
            cx.did[0] = 1;
        }
        let l = o.begin_el(DOC, b"lastErrorObject");
        o.i32("n", made.is_some() as i32);
        if !remove {
            o.bool("updatedExisting", false);
        }
        if let Some(d) = &made {
            let id = get(d, b"_id").unwrap();
            o.raw(id.t, b"upserted", id.v);
        }
        o.end(l);
        match &made {
            Some(d) if new => {
                o.raw(DOC, b"value", &[]);
                exec::emit(d, &proj, &M::True, o)?;
            }
            _ => o.raw(NULL, b"value", &[]),
        }
        return Ok(());
    }
}

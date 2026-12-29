//! The door for programs that speak HTTP: POST /v1/command takes one command of MongoDB's, in JSON or BSON, and gives its reply in the
//! same form. /v1/batch takes several, and data_api.rs knows a third way. web.rs reads the requests, and apps.rs knows who has which key. Nothing is kept between two requests but how many
//! there were: cursors and transactions are found by their ids, as when a driver uses several connections.
use crate::apps::{self, App};
use crate::bson::*;
use crate::cmd::{Server, write_error};
use crate::err::*;
use crate::exec::now_ms;
use crate::oplog::doc;
use crate::web::{self, Answer, Request};
use crate::{auth, data_api, ejson, server, work};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Holds the largest document there can be, also with its binary fields as text.
pub const MAX_BODY: usize = 24 << 20;
const BSON: &str = "application/bson";
const JSON: &str = "application/json";
const MINUTE: Duration = Duration::from_secs(60);
/// How much longer than its command a request may take, for what a time limit doesn't end: waiting for other members.
const GRACE: Duration = Duration::from_secs(2);
/// What there is a door for. The rest manages the server or its users, or needs a connection that stays.
const COMMANDS: &[&str] = &[
    "find", "getMore", "killCursors", "aggregate", "count", "distinct", "explain", "insert", "update", "delete", "findAndModify", "bulkWrite", "commitTransaction", "abortTransaction", "endSessions", "listCollections",
    "listIndexes", "create", "collMod", "drop", "createIndexes", "dropIndexes", "ping",
];
/// What explain may be asked about.
const EXPLAINED: &[&str] = &["find", "aggregate", "count", "distinct", "update", "delete", "findAndModify"];

struct Use {
    /// Commands that are left for now. It fills up again as time goes by.
    left: f64,
    at: Instant,
    running: i64,
    calls: i64,
    last: Option<i64>,
    /// When the log was last told that it was turned away.
    told: Option<Instant>,
}
pub struct Door {
    uses: Mutex<HashMap<[u8; 16], Use>>,
    /// Keys that nobody has: when the log was last told, and how many came since.
    strange: Mutex<(Option<Instant>, u32)>,
    /// Web servers that pass requests on, whose word on where these come from is believed.
    proxies: Vec<String>,
    /// Bytes of all requests that are being read or answered.
    held: AtomicUsize,
}
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
fn due(told: &mut Option<Instant>) -> bool {
    let yes = told.is_none_or(|t| t.elapsed() >= MINUTE);
    if yes {
        *told = Some(Instant::now());
    }
    yes
}
struct Running<'a>(&'a Door, [u8; 16]);
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.with(self.1, |u| u.running -= 1);
    }
}
/// Room for the body of a request, until it is answered.
pub struct Room<'a>(&'a Door, usize);
impl Room<'_> {
    /// Takes so many bytes more, if there are that many beside the bodies of others: large ones must not fill the memory together.
    pub fn more(&mut self, n: usize) -> bool {
        self.1 += n;
        self.0.held.fetch_add(n, SeqCst) + n <= (work::machine() / 8).max(2 * MAX_BODY as u64) as usize
    }
}
impl Drop for Room<'_> {
    fn drop(&mut self) {
        self.0.held.fetch_sub(self.1, SeqCst);
    }
}
impl Door {
    /// `proxies`: addresses and networks, separated by commas.
    pub fn new(proxies: &str) -> Result<Door, String> {
        let proxies: Vec<String> = proxies.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        match proxies.iter().find(|p| auth::range(p).is_err()) {
            Some(p) => Err(format!("{p} is no address or network")),
            None => Ok(Door { uses: Mutex::default(), strange: Mutex::default(), proxies, held: AtomicUsize::new(0) }),
        }
    }
    fn with<T>(&self, id: [u8; 16], f: impl FnOnce(&mut Use) -> T) -> T {
        f(lock(&self.uses).entry(id).or_insert_with(|| Use { left: f64::MAX, at: Instant::now(), running: 0, calls: 0, last: None, told: None }))
    }
    /// How many commands there were with this key since the server started, and when the last one was.
    pub fn used(&self, id: [u8; 16]) -> (i64, Option<i64>) {
        lock(&self.uses).get(&id).map_or((0, None), |u| (u.calls, u.last))
    }
    /// Counts one more command. Why there can't be one now, and the seconds to wait, if so.
    fn begin(&self, a: &App) -> Result<Running<'_>, (String, u64)> {
        self.with(a.user, |u| {
            let each = MINUTE.as_secs_f64() / a.minute() as f64;
            u.left = (u.left + u.at.elapsed().as_secs_f64() / each).min(a.minute() as f64);
            u.at = Instant::now();
            if u.left < 1.0 {
                return Err((format!("This key has used up its {} commands a minute.", a.minute()), ((1.0 - u.left) * each).ceil() as u64));
            }
            if u.running >= a.once() {
                return Err((format!("This key can have {} commands running at a time.", a.once()), 1));
            }
            u.left -= 1.0;
            u.running += 1;
            u.calls += 1;
            u.last = Some(now_ms());
            Ok(())
        })?;
        Ok(Running(self, a.user))
    }
    /// Counts so many commands more of a request that is running.
    fn more(&self, a: &App, n: usize) -> Result<(), (String, u64)> {
        self.with(a.user, |u| {
            if u.left < n as f64 {
                let each = MINUTE.as_secs_f64() / a.minute() as f64;
                return Err((format!("This key may send {} commands a minute, and has fewer than {} left.", a.minute(), n + 1), ((n as f64 - u.left) * each).ceil() as u64));
            }
            u.left -= n as f64;
            u.calls += n as i64;
            Ok(())
        })
    }
    pub fn room(&self) -> Room<'_> {
        Room(self, 0)
    }
    /// Where a request really comes from: the last address in the list `via` that no trusted server has. Anyone can write the ones before it.
    pub fn sender(&self, via: &str, from: IpAddr) -> IpAddr {
        let trusted = |ip: IpAddr| self.proxies.iter().any(|p| auth::within(ip, p));
        let mut at = from;
        for hop in via.split(',').rev() {
            if !trusted(at) {
                break;
            }
            let Ok(ip) = hop.trim().parse::<IpAddr>() else { break };
            at = ip.to_canonical();
        }
        at
    }
    /// Whose key this is, or the answer for whoever it is.
    pub fn enter(&self, srv: &Server, r: &Request, client: IpAddr, server: IpAddr) -> Result<App, Answer> {
        let own = Some(&r.key[..]).filter(|k| !k.is_empty() && data_api::action(&r.path).is_some());
        let key = own.or_else(|| r.auth.split_once(' ').filter(|(k, _)| k.eq_ignore_ascii_case("bearer")).map(|(_, k)| k.trim()));
        let no = |why: &str| {
            let mut a = refuse(r, "401 Unauthorized", 18, why);
            a.more.push_str("WWW-Authenticate: Bearer realm=\"KalkiDB\"\r\n");
            a
        };
        let Some(key) = key else { return Err(no("Send a key as \"Authorization: Bearer <key>\". The dashboard's page \"API keys\" makes them.")) };
        let Ok(cat) = srv.db.catalog() else { return Err(busy(r)) };
        let Some(a) = apps::find(&cat, key) else {
            drop(cat);
            let mut s = lock(&self.strange);
            s.1 += 1;
            if due(&mut s.0) {
                server::say('W', "ACCESS", &format!("http: {} with a key that nobody has, the last one from {client}", if s.1 == 1 { "a request".into() } else { format!("{} requests", s.1) }));
                s.1 = 0;
            }
            return Err(no("This is no key of this database."));
        };
        let Some((why, renew)) = apps::turned_away(&cat, &a, client, server) else { return Ok(a) };
        drop(cat);
        if self.with(a.user, |u| due(&mut u.told)) {
            server::say('W', "ACCESS", &format!("http: refused {} ({}) from {client}: {why}", a.name(), a.label));
        }
        Err(if renew { no(why) } else { refuse(r, "403 Forbidden", 13, why) })
    }
}

// ---- answers ----

/// Does the sender want BSON? If it doesn't say, it gets what it sends.
fn wants_bson(r: &Request) -> bool {
    if r.accept.contains(BSON) { true } else { is(r, BSON) && !r.accept.contains(JSON) }
}
pub fn is(r: &Request, kind: &str) -> bool {
    r.kind.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case(kind)
}
/// Is the request of a kind that can be read?
pub fn reads(r: &Request) -> bool {
    is(r, JSON) || if data_api::action(&r.path).is_some() { is(r, data_api::EJSON) } else { is(r, BSON) }
}
fn write(r: &Request, code: &'static str, d: Vec<u8>) -> Answer {
    let more = "Cache-Control: no-store\r\n".to_string();
    if wants_bson(r) {
        return Answer { code, kind: BSON, more, body: d };
    }
    let mut body = vec![];
    match ejson::write_exact(&d, &mut body) {
        Ok(()) => Answer { code, kind: JSON, more, body },
        // what was done is done: say that the answer alone is missing
        Err(e) => {
            body.clear();
            let _ = ejson::write_exact(&problem(e.code, &format!("The command ran, but its reply can't be written as JSON: {}. Ask for {BSON}.", e.msg)), &mut body);
            Answer { code: "500 Internal Server Error", kind: JSON, more, body }
        }
    }
}
fn problem(code: i32, why: &str) -> Vec<u8> {
    doc(|o| write_error(&Err { code, msg: why.into(), extra: vec![] }, o))
}
/// An answer from the door itself, in the form of a command that failed.
pub fn refuse(r: &Request, status: &'static str, code: i32, why: &str) -> Answer {
    if data_api::action(&r.path).is_some() {
        return data_api::refuse(status, code, why);
    }
    write(r, status, problem(code, why))
}
pub fn busy(r: &Request) -> Answer {
    let mut a = refuse(r, "503 Service Unavailable", 91, "The server is busy. Try again.");
    a.more.push_str("Retry-After: 1\r\n");
    a
}
/// Whether the server is there, for whoever looks after it. It tells programs too if a write that was sent twice is done once.
pub fn health(srv: &Server, r: &Request) -> Answer {
    write(
        r,
        "200 OK",
        doc(|o| {
            o.bool("retryableWrites", srv.repl.is_some());
            o.f64("ok", 1.0);
        }),
    )
}
/// The command as it will run: within so many milliseconds.
fn limited(srv: &Server, most: i64, body: &[u8]) -> Vec<u8> {
    // a cursor goes by the time of the command that opened it
    let time = (name_of(body) != "getMore").then(|| match get(body, b"maxTimeMS") {
        Some(e) if !e.is_num() => V { t: e.t, b: e.v.into() },
        Some(e) if e.as_f64() > 0.0 && e.as_f64() <= most as f64 => V { t: e.t, b: e.v.into() },
        _ => V::i64(most),
    });
    // a number that only lets a write be repeated means nothing to a server that can't tell, and is no reason to refuse it
    let once = srv.repl.is_none() && get(body, b"autocommit").is_none();
    doc(|o| {
        iter(body).filter(|e| !(e.key == b"maxTimeMS" && time.is_some() || e.key == b"txnNumber" && once)).for_each(|e| o.el(&e));
        if let Some(t) = &time {
            o.raw(t.t, b"maxTimeMS", &t.b);
        }
    })
}
/// A request of a program whose key is right.
pub struct Caller<'a> {
    pub door: &'a Door,
    pub srv: &'a Server,
    pub app: &'a App,
    pub r: &'a Request,
    /// Where its connection comes from, where the program is, and which address of ours it came to.
    pub addr: &'a str,
    pub client: IpAddr,
    pub server: IpAddr,
    /// Whether it still waits for the answer.
    pub there: &'a dyn Fn() -> bool,
}
/// Why a command is not carried out: the status, MongoDB's code, and what to tell.
pub type No = (&'static str, i32, String);
pub const BAD: &str = "400 Bad Request";
/// Runs commands one after another, as one connection would, until the time of the key is over.
pub struct Runner<'a> {
    c: &'a Caller<'a>,
    sess: crate::cmd::Session,
    until: Instant,
}
impl<'a> Runner<'a> {
    pub fn new(c: &'a Caller<'a>) -> Runner<'a> {
        let sess = web::session(c.srv, &format!("KalkiDB HTTP {}", c.app.label), c.addr, c.client, c.server, Some(&((c.app.name(), "$external".into()), c.app.user)));
        Runner { c, sess, until: Instant::now() + Duration::from_secs(c.app.seconds() as u64) }
    }
    fn left(&self) -> i64 {
        self.until.saturating_duration_since(Instant::now()).as_millis() as i64
    }
    /// The reply to a command that `check` has passed.
    pub fn run(&mut self, body: &[u8]) -> Result<Vec<u8>, No> {
        let late = || (BAD, TIMEOUT, "The command took too long, or the server can't read it.".to_string());
        let left = self.left();
        if left == 0 {
            return Err(late());
        }
        self.hurry(body, left).ok_or_else(late)
    }
    fn hurry(&mut self, body: &[u8], most: i64) -> Option<Vec<u8>> {
        let (srv, until) = (self.c.srv, self.until.max(Instant::now()) + GRACE);
        let body = limited(srv, most, body);
        let stats = srv.thread_stats();
        let o = web::run_while(srv, &mut self.sess, &stats, &body, &|| (self.c.there)() && !srv.quit.load(Acquire) && Instant::now() < until);
        srv.retire(&stats);
        o
    }
    /// Ends a transaction that failed, also when nobody waits any more: what it has locked must not stay so.
    fn abort(&mut self, end: &[u8]) {
        let stats = self.c.srv.thread_stats();
        web::run(self.c.srv, &mut self.sess, &stats, end);
        self.c.srv.retire(&stats);
    }
}
fn name_of(d: &[u8]) -> &str {
    iter(d).next().map_or("", |e| std::str::from_utf8(e.key).unwrap_or(""))
}
/// Is there a door for this command?
fn check(d: &[u8]) -> Result<(), No> {
    let name = name_of(d);
    let within = || iter(d).next().filter(|e| e.t == DOC).and_then(|e| iter(e.v).next()).is_none_or(|e| EXPLAINED.iter().any(|k| k.as_bytes() == e.key));
    if !COMMANDS.contains(&name) || name == "explain" && !within() {
        let shown: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        return Err(("403 Forbidden", 13, format!("\"{shown}\" is no command that can be used over HTTP. The command has to be the first field. There are: {}.", COMMANDS.join(", "))));
    }
    if opt_str(d, "$db").is_none() {
        return Err((BAD, 40571, "Name the database in the field \"$db\".".into()));
    }
    Ok(())
}
pub fn failed(reply: &[u8]) -> bool {
    !get(reply, b"ok").is_some_and(|x| x.truthy())
}
fn status(reply: &[u8]) -> &'static str {
    match opt_int(reply, "code", 0) {
        _ if !failed(reply) => "200 OK",
        13 => "403 Forbidden",
        _ => BAD,
    }
}
fn too_many(r: &Request, why: &str, secs: u64) -> Answer {
    let mut a = refuse(r, "429 Too Many Requests", 91, why);
    a.more.push_str(&format!("Retry-After: {}\r\n", secs.max(1)));
    a
}
fn read_body(r: &Request, body: Vec<u8>) -> Result<Vec<u8>, No> {
    if is(r, BSON) {
        return match validate_sent(&body) {
            Ok(d) if d.len() == body.len() => Ok(body),
            _ => Err((BAD, 22, "This is no BSON document.".into())),
        };
    }
    match ejson::read_document(&body) {
        // (JSON can say what BSON can't, such as a name with a NUL in it)
        Ok(d) if validate_sent(&d).is_ok_and(|v| v.len() == d.len()) => Ok(d),
        Ok(_) => Err((BAD, 22, "This JSON is no valid document.".into())),
        Err(e) => Err((BAD, 9, format!("This is no valid JSON: {}", e.msg))),
    }
}
pub fn answer(c: &Caller, body: Vec<u8>) -> Answer {
    let _ticket = match c.door.begin(c.app) {
        Ok(t) => t,
        Err((why, secs)) => return too_many(c.r, &why, secs),
    };
    let done = read_body(c.r, body).and_then(|d| match &c.r.path[..] {
        "/v1/command" => {
            check(&d)?;
            let o = Runner::new(c).run(&d)?;
            Ok(write(c.r, status(&o), o))
        }
        "/v1/batch" => batch(c, &d),
        _ => data_api::answer(c, &d).map(|(json, o)| data_api::write(json, o)),
    });
    done.unwrap_or_else(|(status, code, why)| refuse(c.r, status, code, &why))
}

// ---- several commands in one request ----

/// How many commands one request can have, and the bytes of all their replies.
const MOST: usize = 100;
const MUCH: usize = 32 << 20;
/// How often a transaction runs again that came into conflict with another one.
const AGAIN: i64 = 10;

/// {"commands": [..], "$db": the database of those that name none, "transaction": true, "ordered": false}
/// Each command has its reply in `results`. After one that failed, the others don't run, unless `ordered` is false.
fn batch(c: &Caller, d: &[u8]) -> Result<Answer, No> {
    let bad = |why: String| Err((BAD, 9, why));
    let whole = |e: &El| e.truthy();
    let mut all = None;
    let (mut one, mut ordered) = (false, true);
    for e in iter(d) {
        match e.key {
            b"commands" if e.t == ARRAY => all = Some(e),
            b"$db" if e.t == STR => {}
            b"transaction" if e.t == BOOL => one = whole(&e),
            b"ordered" if e.t == BOOL => ordered = whole(&e),
            b"writeConcern" | b"readConcern" if e.t == DOC => {}
            k => return bad(format!("\"{}\" is wrong here. There are: commands (a list), $db, transaction, ordered, readConcern and writeConcern.", String::from_utf8_lossy(k))),
        }
    }
    let concern = |k: &str| get(d, k.as_bytes());
    if !one && (concern("readConcern").is_some() || concern("writeConcern").is_some()) {
        return bad("readConcern and writeConcern are for a transaction. Otherwise each command has its own.".into());
    }
    if one && !ordered {
        return bad("A transaction is always ordered.".into());
    }
    let Some(all) = all else { return bad("\"commands\" has to be a list of commands.".into()) };
    let mut list = vec![];
    for (i, e) in iter(all.v).enumerate() {
        if i == MOST {
            return bad(format!("A request can have {MOST} commands."));
        }
        if e.t != DOC {
            return bad(format!("Command {i} is no document."));
        }
        let own = get(e.v, b"$db").is_some();
        let x = doc(|o| {
            iter(e.v).for_each(|f| o.el(&f));
            if let Some(db) = get(d, b"$db").filter(|_| !own) {
                o.el(&db);
            }
        });
        check(&x).map_err(|(s, n, why)| (s, n, format!("Command {i}: {why}")))?;
        if one && (["commitTransaction", "abortTransaction", "endSessions", "getMore", "killCursors"].contains(&name_of(&x)) || ["lsid", "txnNumber", "autocommit", "startTransaction", "readConcern", "writeConcern"].iter().any(|k| get(&x, k.as_bytes()).is_some())) {
            return bad(format!("Command {i}: the transaction of a request begins and ends by itself, so its commands can't name a session, a cursor or a concern."));
        }
        list.push(x);
    }
    if list.is_empty() {
        return bad("\"commands\" is empty.".into());
    }
    if let Err((why, secs)) = c.door.more(c.app, list.len() - 1) {
        return Ok(too_many(c.r, &why, secs));
    }
    let mut run = Runner::new(c);
    if one {
        return Ok(together(c, &mut run, d, &list));
    }
    let (mut results, mut size) = (vec![], 0);
    for x in &list {
        let o = run.run(x).unwrap_or_else(|(_, code, why)| problem(code, &why));
        let bad = failed(&o) || get(&o, b"writeErrors").is_some();
        size += o.len();
        // (what it did is done, so this may not look as if it had failed)
        let o = if size > MUCH { problem(10334, "The command ran, but the replies are too large together. Send fewer commands in one request, or ask for less.") } else { o };
        results.push(o);
        if bad && ordered || size > MUCH || !(c.there)() {
            break;
        }
    }
    Ok(write(c.r, "200 OK", reply(&results, None)))
}
fn reply(results: &[Vec<u8>], why: Option<(usize, &[u8])>) -> Vec<u8> {
    doc(|o| {
        if let Some((at, e)) = why {
            iter(e).for_each(|e| o.el(&e));
            o.int("failed", at as i64);
            return;
        }
        let at = o.begin_el(ARRAY, b"results");
        results.iter().enumerate().for_each(|(i, r)| o.raw(DOC, &idx(i), r));
        o.end(at);
        o.f64("ok", 1.0);
    })
}
/// All commands as one transaction: each is done, or none. It has the replies only if all is done; otherwise the first error, and
/// which command had it.
fn together(c: &Caller, run: &mut Runner, d: &[u8], list: &[Vec<u8>]) -> Answer {
    let id = doc(|o| o.bin("id", 4, &random_bytes::<16>()));
    let mine = |o: &mut Vec<u8>, n: i64| {
        o.doc("lsid", &id);
        o.i64("txnNumber", n);
        o.bool("autocommit", false);
    };
    let end = |name: &str, n: i64| {
        doc(|o| {
            o.i32(name, 1);
            o.str("$db", "admin");
            mine(o, n);
            if let Some(w) = get(d, b"writeConcern").filter(|_| name == "commitTransaction") {
                o.el(&w);
            }
        })
    };
    let mut n = 0;
    loop {
        n += 1;
        let (mut results, mut size, mut why) = (vec![], 0, None);
        for (i, x) in list.iter().enumerate() {
            let x = doc(|o| {
                // the cursor ends with the transaction, so all has to be in the first batch
                let find = name_of(x) == "find" && get(x, b"batchSize").is_none();
                iter(x).for_each(|e| match e.key {
                    b"cursor" if name_of(x) == "aggregate" && e.t == DOC && get(e.v, b"batchSize").is_none() => {
                        let at = o.begin_el(DOC, b"cursor");
                        iter(e.v).for_each(|e| o.el(&e));
                        o.i32("batchSize", i32::MAX);
                        o.end(at);
                    }
                    _ => o.el(&e),
                });
                if find {
                    o.i32("batchSize", i32::MAX);
                }
                mine(o, n);
                if i == 0 {
                    o.bool("startTransaction", true);
                    if let Some(r) = get(d, b"readConcern") {
                        o.el(&r);
                    }
                }
            });
            let r = run.run(&x).unwrap_or_else(|(_, code, why)| problem(code, &why));
            size += r.len();
            let open = get(&r, b"cursor").and_then(|c| get(c.v, b"id")).is_some_and(|i| i.as_i64().unwrap_or(0) != 0);
            let first = get(&r, b"writeErrors").and_then(|l| iter(l.v).next()).filter(|e| e.t == DOC);
            let e = if failed(&r) {
                Some(r.clone())
            } else if let Some(e) = first {
                Some(doc(|o| {
                    o.f64("ok", 0.0);
                    iter(e.v).filter(|f| f.key != b"index").for_each(|f| o.el(&f));
                }))
            } else if open || size > MUCH {
                Some(problem(10334, "The replies of a transaction have to fit into one answer. Ask for less."))
            } else {
                None
            };
            if let Some(e) = e {
                why = Some((i, e));
                break;
            }
            results.push(r);
        }
        let (at, e) = match why {
            None => match run.run(&end("commitTransaction", n)) {
                Ok(o) if !failed(&o) => {
                    let mut all = reply(&results, None);
                    if let Some(w) = get(&o, b"writeConcernError") {
                        all.pop();
                        all.el(&w);
                        all.push(0);
                        let len = all.len() as u32;
                        all[..4].copy_from_slice(&len.to_le_bytes());
                    }
                    return write(c.r, "200 OK", all);
                }
                Ok(o) => (list.len(), o),
                // whether it is done nobody knows, so nothing may look as if it weren't
                Err((_, code, why)) => return write(c.r, "500 Internal Server Error", reply(&[], Some((list.len(), &problem(code, &format!("{why} The transaction may have been done all the same.")))))),
            },
            Some(w) => {
                run.abort(&end("abortTransaction", n));
                w
            }
        };
        let label = |l: &[u8]| get(&e, b"errorLabels").is_some_and(|x| iter(x.v).any(|x| x.as_str().is_some_and(|s| s.as_bytes() == l)));
        if label(b"TransientTransactionError") && !label(b"UnknownTransactionCommitResult") && n < AGAIN && run.left() > 0 && (c.there)() {
            std::thread::sleep(Duration::from_millis((n * n + random_bytes::<1>()[0] as i64 % 8) as u64));
            continue;
        }
        return write(c.r, status(&e), reply(&[], Some((at, &e))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn who_sends_it() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let from = |door: &Door, via: &str, peer: &str| door.sender(via, ip(peer)).to_string();
        let (none, one) = (Door::new("").unwrap(), Door::new("127.0.0.1, 10.0.0.0/8").unwrap());
        assert_eq!(from(&none, "1.2.3.4", "127.0.0.1"), "127.0.0.1");
        assert_eq!(from(&one, "1.2.3.4", "9.9.9.9"), "9.9.9.9");
        assert_eq!(from(&one, "6.6.6.6, 1.2.3.4", "127.0.0.1"), "1.2.3.4");
        assert_eq!(from(&one, "6.6.6.6, 1.2.3.4, 10.0.0.5", "127.0.0.1"), "1.2.3.4");
        assert_eq!(from(&one, "", "127.0.0.1"), "127.0.0.1");
        assert_eq!(from(&one, "1.2.3.4, nonsense", "10.1.1.1"), "10.1.1.1");
        assert!(Door::new("example.com").is_err() && Door::new("10.0.0.0/33").is_err());
    }
}

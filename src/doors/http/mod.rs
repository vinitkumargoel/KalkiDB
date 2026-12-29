//! The door for programs that speak HTTP: POST /v1/command takes one command of MongoDB's, in JSON or BSON, and gives its reply in the
//! same form. /v1/batch takes several, and data_api.rs knows a third way. web.rs reads the requests, and apps.rs knows who has which key. Nothing is kept between two requests but how many
//! there were: cursors and transactions are found by their ids, as when a driver uses several connections.
pub mod apps;
pub mod data_api;
use crate::base::report;
use crate::doors::http::apps::App;
use crate::types::bson::*;
use crate::commands::cmd::{Server, write_error};
use crate::base::err::*;
use crate::base::clock::now_ms;
use crate::types::bson::doc;
use crate::doors::dashboard::{self, Answer, Request};
use crate::{commands::auth, language::ejson, base::work};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Holds the largest document there can be, also with its binary fields as text.
pub const MAX_BODY: usize = 24 << 20;
const BSON: &str = "application/bson";
const JSON: &str = "application/json";
const MINUTE: Duration = Duration::from_secs(60);
/// How much longer than its command a request may take, for what a time limit doesn't end: waiting for other members.
const GRACE: Duration = Duration::from_secs(2);
/// How long a request waits when its key has as many running as it may, and how many of a key can. As many more may show what they want, if
/// they are short: the commit that the others wait for has to get in.
const QUEUE: Duration = Duration::from_secs(5);
const MOST_WAIT: i64 = 32;
const SHORT: usize = 64 << 10;
/// Open cursors of a key. One that nobody has used for so long ends when there are too many.
const CURSORS: usize = 100;
const LEFT: Duration = Duration::from_secs(10);
/// The bytes that those of a key hold together, and those of all keys: their commands, and what was sorted or grouped for them.
fn cursor_bytes() -> (usize, usize) {
    let all = work::machine() as usize;
    ((all / 64).clamp(32 << 20, 128 << 20), (all / 8).max(64 << 20))
}
/// Answers up to this size are always sent.
const SMALL: usize = 64 << 10;
/// What there is a door for. The rest manages the server or its users, or needs a connection that stays.
const COMMANDS: &[&str] = &[
    "find",
    "getMore",
    "killCursors",
    "aggregate",
    "count",
    "distinct",
    "explain",
    "insert",
    "update",
    "delete",
    "findAndModify",
    "bulkWrite",
    "commitTransaction",
    "abortTransaction",
    "endSessions",
    "listCollections",
    "listIndexes",
    "create",
    "collMod",
    "drop",
    "renameCollection",
    "createIndexes",
    "dropIndexes",
    "dbStats",
    "ping",
];
/// What explain may be asked about.
const EXPLAINED: &[&str] = &["find", "aggregate", "count", "distinct", "update", "delete", "findAndModify"];

/// A cursor: the bytes that it holds, when it was last used, and how many commands want more of it just now.
struct Open {
    bytes: usize,
    used: Instant,
    busy: u32,
}
struct Use {
    /// Commands that are left for now. It fills up again as time goes by.
    left: f64,
    at: Instant,
    running: i64,
    calls: i64,
    last: Option<i64>,
    /// When the log was last told that it was turned away.
    told: Option<Instant>,
    /// Requests that may wait for a place, and those that only show what they want.
    waiting: i64,
    looking: i64,
    /// Its open cursors.
    open: HashMap<i64, Open>,
}
impl Use {
    fn new() -> Use {
        Use { left: f64::MAX, at: Instant::now(), running: 0, calls: 0, last: None, told: None, waiting: 0, looking: 0, open: HashMap::new() }
    }
}
pub struct Door {
    uses: Mutex<HashMap<[u8; 16], Use>>,
    /// Keys that nobody has: when the log was last told, and how many came since.
    strange: Mutex<(Option<Instant>, u32)>,
    /// Web servers that pass requests on, whose word on where these come from is believed.
    proxies: Vec<String>,
    /// Bytes of all requests that are being read or answered.
    held: AtomicUsize,
    /// Told when a place of a key is free again.
    free: Condvar,
}
/// The one of this server, if there is one.
pub static DOOR: OnceLock<Arc<Door>> = OnceLock::new();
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
#[derive(Clone, Copy, PartialEq)]
enum Spot {
    Runs,
    Waits,
    Looks,
}
impl Use {
    fn count(&mut self, s: Spot) -> &mut i64 {
        match s {
            Spot::Runs => &mut self.running,
            Spot::Waits => &mut self.waiting,
            Spot::Looks => &mut self.looking,
        }
    }
}
/// The place of a request among those that its key may have at a time.
pub struct Running(Arc<Door>, [u8; 16], Spot);
impl Drop for Running {
    fn drop(&mut self) {
        self.0.with(self.1, |u| *u.count(self.2) -= 1);
        self.0.free.notify_all();
    }
}
impl Running {
    /// Waits until the command may run, and says whether it had to. `inside`: it belongs to a transaction that is open. Commands that run may
    /// wait for what this one holds, so it waits for none of them.
    fn settle(&mut self, a: &App, inside: bool, there: &dyn Fn() -> bool) -> Result<bool, (String, u64)> {
        if self.2 == Spot::Runs || inside {
            return Ok(false);
        }
        let most = if self.2 == Spot::Waits { QUEUE.min(Duration::from_secs(a.seconds() as u64) + GRACE) } else { Duration::ZERO };
        let until = Instant::now() + most;
        let mut all = lock(&self.0.uses);
        loop {
            let u = all.entry(self.1).or_insert_with(Use::new);
            if u.running < a.once() {
                *u.count(self.2) -= 1;
                u.running += 1;
                self.2 = Spot::Runs;
                return Ok(true);
            }
            if Instant::now() >= until || !there() {
                // it didn't run
                u.left += 1.0;
                u.calls -= 1;
                return Err(full(a));
            }
            all = self.0.free.wait_timeout(all, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}
fn full(a: &App) -> (String, u64) {
    (format!("This key can have {} commands running at a time.", a.once()), 1)
}
/// Room for the bytes of a request and its answer, until that is sent.
pub struct Room(Arc<Door>, usize);
impl Room {
    /// Takes so many bytes more, if there are that many beside those of others: large ones must not fill the memory together.
    pub fn more(&mut self, n: usize) -> bool {
        self.1 += n;
        let all = self.0.held.fetch_add(n, SeqCst) + n;
        all <= (work::machine() / 8).max(2 * MAX_BODY as u64) as usize || all == self.1
    }
}
impl Drop for Room {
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
            None => Ok(Door { uses: Mutex::default(), strange: Mutex::default(), proxies, held: AtomicUsize::new(0), free: Condvar::new() }),
        }
    }
    fn with<T>(&self, id: [u8; 16], f: impl FnOnce(&mut Use) -> T) -> T {
        f(lock(&self.uses).entry(id).or_insert_with(Use::new))
    }
    /// How many commands there were with this key since the server started, and when the last one was.
    pub fn used(&self, id: [u8; 16]) -> (i64, Option<i64>) {
        lock(&self.uses).get(&id).map_or((0, None), |u| (u.calls, u.last))
    }
    /// Counts one more command, if there is a place for it or one to wait at. Why there is none, and the seconds to wait, if so.
    /// `size`: the bytes of its body, if it has said so.
    pub fn begin(self: &Arc<Door>, a: &App, size: Option<usize>) -> Result<Running, (String, u64)> {
        self.with(a.user, |u| {
            let each = MINUTE.as_secs_f64() / a.minute() as f64;
            u.left = (u.left + u.at.elapsed().as_secs_f64() / each).min(a.minute() as f64);
            u.at = Instant::now();
            if u.left < 1.0 {
                return Err((format!("This key has used up its {} commands a minute.", a.minute()), ((1.0 - u.left) * each).ceil() as u64));
            }
            let most = a.once().min(MOST_WAIT);
            let spot = match () {
                _ if u.running < a.once() => Spot::Runs,
                _ if u.waiting < most => Spot::Waits,
                _ if u.looking < most && size.is_some_and(|n| n <= SHORT) => Spot::Looks,
                _ => return Err(full(a)),
            };
            u.left -= 1.0;
            u.calls += 1;
            u.last = Some(now_ms());
            *u.count(spot) += 1;
            Ok(Running(self.clone(), a.user, spot))
        })
    }
    /// Keeps an open cursor in mind, which holds so many bytes more than before, and says which ones have to end for it: those of this
    /// key that were used least recently. `may`: it can be this one itself, if the others are all in use.
    fn opened(&self, srv: &Server, a: &App, id: i64, more: isize, may: bool) -> Vec<i64> {
        let mut uses = lock(&self.uses);
        let (one, all) = cursor_bytes();
        let held = |u: &Use| u.open.values().map(|c| c.bytes).sum::<usize>();
        let c = uses.entry(a.user).or_insert_with(Use::new).open.entry(id).or_insert(Open { bytes: 0, used: Instant::now(), busy: 0 });
        (c.bytes, c.used) = (c.bytes.saturating_add_signed(more), Instant::now());
        if uses.values().map(held).sum::<usize>() > all || uses.get(&a.user).is_some_and(|u| u.open.len() > CURSORS || held(u) > one) {
            // some ended without a word (one that is in use is not in the list)
            let all = srv.cursors.lock().unwrap_or_else(|e| e.into_inner());
            uses.values_mut().for_each(|u| u.open.retain(|id, c| c.busy > 0 || all.contains_key(id)));
        }
        let others = uses.iter().filter(|u| *u.0 != a.user).map(|u| held(u.1)).sum::<usize>();
        let u = uses.entry(a.user).or_insert_with(Use::new);
        let over = |u: &Use| u.open.len() > CURSORS || u.open.len() > 1 && (held(u) > one || held(u) + others > all);
        let mut end = vec![];
        while over(u) {
            let Some((old, used)) = u.open.iter().filter(|c| *c.0 != id).min_by_key(|c| (c.1.busy > 0, c.1.used)).map(|c| (*c.0, c.1.busy > 0 || c.1.used.elapsed() < LEFT)) else { break };
            let old = if may && used { id } else { old };
            u.open.remove(&old);
            end.push(old);
            if old == id {
                break;
            }
        }
        end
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
    pub fn room(self: &Arc<Door>) -> Room {
        Room(self.clone(), 0)
    }
    /// Where a request really comes from: the last address in the list `via` that no trusted server has. Anyone can write the ones before it.
    /// 0.0.0.0 if a trusted server wrote something that is no address: then nobody knows.
    pub fn sender(&self, via: &str, from: IpAddr) -> IpAddr {
        let mut at = from;
        for hop in via.split(',').rev().filter(|_| !via.trim().is_empty()) {
            if !self.trusts(at) {
                break;
            }
            let hop = hop.trim();
            // some write the port as well
            let ip = hop.parse::<IpAddr>().or_else(|_| hop.parse::<SocketAddr>().map(|a| a.ip()));
            at = ip.map_or(Ipv4Addr::UNSPECIFIED.into(), |ip| ip.to_canonical());
        }
        at
    }
    /// Is this one of the servers that pass on the requests of others?
    pub fn trusts(&self, ip: IpAddr) -> bool {
        self.proxies.iter().any(|p| auth::within(ip, p))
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
                report::say('W', "ACCESS", &format!("http: {} with a key that nobody has, the last one from {client}", if s.1 == 1 { "a request".into() } else { format!("{} requests", s.1) }));
                s.1 = 0;
            }
            return Err(no("This is no key of this database."));
        };
        let Some((why, renew)) = apps::turned_away(&cat, &a, client, server) else { return Ok(a) };
        drop(cat);
        if self.with(a.user, |u| due(&mut u.told)) {
            report::say('W', "ACCESS", &format!("http: refused {} ({}) from {client}: {why}", a.name(), a.label));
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
    is(r, JSON) || is(r, data_api::EJSON) || data_api::action(&r.path).is_none() && is(r, BSON)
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
        // (null means the same as none, which would be no limit)
        Some(e) if !e.is_num() && !e.is_nullish() => V { t: e.t, b: e.v.into() },
        Some(e) if e.as_f64() > 0.0 && e.as_f64() <= most as f64 => V { t: e.t, b: e.v.into() },
        _ => V::i64(most),
    });
    // a number that only lets a write be repeated means nothing to a server that can't tell, and is no reason to refuse it
    let once = srv.repl.is_none() && get(body, b"autocommit").is_none();
    doc(|o| {
        iter(body).for_each(|e| match e.key {
            b"maxTimeMS" if time.is_some() => {}
            b"txnNumber" if once => {}
            // JSON has one kind of number
            b"txnNumber" if e.t == I32 || e.t == DOUBLE && e.as_f64().fract() == 0.0 => o.i64("txnNumber", e.as_i64().unwrap_or(0)),
            // the time of the whole set is not for programs to say, nor that a cursor stays for ever
            b"$clusterTime" | b"noCursorTimeout" => {}
            _ => o.el(&e),
        });
        if let Some(t) = &time {
            o.raw(t.t, b"maxTimeMS", &t.b);
        }
    })
}
/// A request of a program whose key is right.
pub struct Caller<'a> {
    pub door: &'a Arc<Door>,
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
const LIMIT: &str = "429 Too Many Requests";
const BUSY: &str = "503 Service Unavailable";
/// Runs commands one after another, as one connection would, until the time of the key is over.
pub struct Runner<'a> {
    c: &'a Caller<'a>,
    sess: crate::commands::cmd::Session,
    until: Instant,
}
impl<'a> Runner<'a> {
    pub fn new(c: &'a Caller<'a>) -> Runner<'a> {
        let sess = dashboard::session(c.srv, &format!("KalkiDB HTTP {}", c.app.label), c.addr, c.client, c.server, Some(&((c.app.name(), "$external".into()), c.app.user)));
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
        let (door, a, name) = (self.c.door, self.c.app, name_of(body));
        let old = (name == "getMore").then(|| opt_int(body, "getMore", 0));
        if let Some(old) = old {
            door.with(a.user, |u| u.open.get_mut(&old).into_iter().for_each(|c| (c.used, c.busy) = (Instant::now(), c.busy + 1)));
        }
        let was = work::mine();
        let o = self.hurry(body, left);
        let more = work::mine() - was + if old.is_none() { body.len() as isize } else { 0 };
        let id = o.as_ref().and_then(|o| get(get(o, b"cursor")?.v, b"id")?.as_i64()).filter(|i| *i != 0);
        if let Some(old) = old {
            door.with(a.user, |u| u.open.get_mut(&old).into_iter().for_each(|c| c.busy = c.busy.saturating_sub(1)));
        }
        match id {
            // (once it has ended, `opened` finds out when it matters)
            Some(id) => {
                // (what wrote something can't be refused any more, nor what began a transaction)
                let end = door.opened(self.c.srv, a, id, more, old.is_none() && name != "bulkWrite" && get(body, b"startTransaction").is_none());
                let refused = end.contains(&id);
                if !end.is_empty() {
                    let end = doc(|o| {
                        o.str("killCursors", "$cmd.aggregate"); // (which collection it names makes no difference)
                        o.raw(ARRAY, b"cursors", &V::array(end.into_iter().map(V::i64)).b);
                        o.str("$db", opt_str(body, "$db").unwrap_or("admin"));
                    });
                    self.finish(&end);
                }
                if refused {
                    return Err((LIMIT, 91, format!("This key has as many open cursors as it may, {CURSORS}, or they hold too much, and all are in use. Try again, or close some with killCursors.")));
                }
            }
            _ => {}
        }
        o.ok_or_else(late)
    }
    fn hurry(&mut self, body: &[u8], most: i64) -> Option<Vec<u8>> {
        let (srv, until) = (self.c.srv, self.until.max(Instant::now()) + GRACE);
        let body = limited(srv, most, body);
        let stats = srv.thread_stats();
        let o = dashboard::run_while(srv, &mut self.sess, &stats, &body, &|| (self.c.there)() && !srv.quit.load(Acquire) && Instant::now() < until);
        srv.retire(&stats);
        o
    }
    /// Runs what has to be done also when nobody waits any more: a transaction that failed must not keep its locks.
    fn finish(&mut self, end: &[u8]) {
        let stats = self.c.srv.thread_stats();
        dashboard::run(self.c.srv, &mut self.sess, &stats, end);
        self.c.srv.retire(&stats);
    }
}
fn name_of(d: &[u8]) -> &str {
    iter(d).next().map_or("", |e| std::str::from_utf8(e.key).unwrap_or(""))
}
/// A command from JSON, whose fields may come in any order: many languages sort them. Its name is moved to the front, so that all
/// that follows sees the same command.
fn in_order(d: &[u8], names: &[&str]) -> Result<Vec<u8>, No> {
    // findAndModify has an "update" and aggregate an "explain" of their own
    let names: Vec<El> = iter(d).filter(|e| names.iter().any(|n| n.as_bytes() == e.key) && !(e.key == b"update" && e.t != STR || e.key == b"explain" && e.t != DOC)).collect();
    let first = match (&names[..], iter(d).next()) {
        ([], _) => return Ok(d.into()),
        ([e, ..], Some(f)) if e.key == f.key => e,
        ([e], _) => e,
        (all, _) => {
            return Err((BAD, 9, format!("It is not clear which of these is the command: {}. Send one, best as the first field.", all.iter().map(|e| String::from_utf8_lossy(e.key)).collect::<Vec<_>>().join(", "))));
        }
    };
    let v = if first.key == b"explain" { V::own(DOC, in_order(first.v, EXPLAINED)?) } else { V::new(first.t, first.v) };
    Ok(doc(|o| {
        o.raw(v.t, first.key, &v.b);
        iter(d).filter(|e| e.key != first.key).for_each(|e| o.el(&e));
    }))
}
/// Is there a door for this command?
fn check(srv: &Server, d: &[u8]) -> Result<(), No> {
    let name = name_of(d);
    if name.starts_with('$') || name.is_empty() {
        return Err((BAD, 9, format!("There is no command in this. There are: {}.", COMMANDS.join(", "))));
    }
    let within = || iter(d).next().filter(|e| e.t == DOC).and_then(|e| iter(e.v).next()).is_none_or(|e| EXPLAINED.iter().any(|k| k.as_bytes() == e.key));
    if !COMMANDS.contains(&name) || name == "explain" && !within() {
        let shown: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        return Err(("403 Forbidden", 13, format!("\"{shown}\" is no command that can be used over HTTP. In BSON, the command has to be the first field. There are: {}.", COMMANDS.join(", "))));
    }
    if opt_str(d, "$db").is_none() {
        return Err((BAD, 40571, "Name the database in the field \"$db\".".into()));
    }
    if srv.repl.is_none() && get(d, b"autocommit").is_some() {
        return Err(no_transactions());
    }
    Ok(())
}
fn no_transactions() -> No {
    (BAD, 20, "This server has no transactions. They need a replica set, if only of this one server: start it with --replSet. docs/docker.md says how.".into())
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
/// The first error in a reply, also one of a single statement.
fn wrong(o: &[u8]) -> Option<Vec<u8>> {
    if failed(o) {
        return Some(o.into());
    }
    let e = match get(o, b"writeErrors") {
        Some(l) => iter(l.v).next(),
        // bulkWrite tells them in its cursor
        None if opt_int(o, "nErrors", 0) > 0 => {
            return Some(
                get(o, b"cursor").and_then(|c| get(c.v, b"firstBatch")).and_then(|l| iter(l.v).find(|e| e.t == DOC && failed(e.v))).map_or_else(|| problem(8, "Some of the statements failed."), |e| one_error(e.v)),
            );
        }
        None => None,
    };
    e.filter(|e| e.t == DOC).map(|e| one_error(e.v))
}
fn one_error(e: &[u8]) -> Vec<u8> {
    doc(|o| {
        o.f64("ok", 0.0);
        iter(e).filter(|f| !matches!(f.key, b"index" | b"idx" | b"ok" | b"n" | b"nModified")).for_each(|f| o.el(&f));
    })
}
pub fn too_many(r: &Request, why: &str, secs: u64) -> Answer {
    let mut a = refuse(r, LIMIT, 91, why);
    a.more.push_str(&format!("Retry-After: {}\r\n", secs.max(1)));
    a
}
fn read_body(r: &Request, body: Vec<u8>, room: &mut Room) -> Result<Vec<u8>, No> {
    if is(r, BSON) {
        return match validate_sent(&body) {
            Ok(d) if d.len() == body.len() => Ok(body),
            _ => Err((BAD, 22, "This is no BSON document.".into())),
        };
    }
    if !room.more(2 * body.len()) {
        return Err((BUSY, 91, String::new()));
    }
    match ejson::read_sent(&body) {
        // (JSON can say what BSON can't, such as a name with a NUL in it)
        Ok(d) if validate_sent(&d).is_ok_and(|v| v.len() == d.len()) => Ok(d),
        Ok(_) => Err((BAD, 22, "This JSON is no valid document.".into())),
        Err(e) => Err((BAD, 9, format!("This is no valid JSON: {}", e.msg))),
    }
}
/// Commands that a transaction can have, and what ends it.
const INSIDE: &[&str] = &["find", "getMore", "aggregate", "count", "distinct", "insert", "update", "delete", "findAndModify", "bulkWrite", "commitTransaction", "abortTransaction"];

pub fn answer(c: &Caller, place: &mut Running, body: Vec<u8>, room: &mut Room) -> Answer {
    // (the time of the key begins before the body is taken apart)
    let mut run = Runner::new(c);
    let single = c.r.path == "/v1/command";
    let sent = read_body(c.r, body, room).and_then(|d| if single && !is(c.r, BSON) { in_order(&d, COMMANDS) } else { Ok(d) });
    let inside = |d: &Vec<u8>| single && INSIDE.contains(&name_of(d)) && get(d, b"autocommit").is_some_and(|e| e.t == BOOL && !e.truthy()) && get(d, b"startTransaction").is_none();
    match place.settle(c.app, sent.as_ref().is_ok_and(inside), c.there) {
        // (waiting takes nothing from it)
        Ok(waited) if waited => run.until = Instant::now() + Duration::from_secs(c.app.seconds() as u64),
        Ok(_) => {}
        Err((why, secs)) => return too_many(c.r, &why, secs),
    }
    let done = sent.and_then(|d| match &c.r.path[..] {
        "/v1/command" => {
            check(c.srv, &d)?;
            let o = run.run(&d)?;
            Ok(write(c.r, status(&o), o))
        }
        "/v1/batch" => batch(c, &mut run, &d),
        _ => data_api::answer(c, &mut run, &d).map(|(json, o)| data_api::write(json, o)),
    });
    let a = done.unwrap_or_else(|(status, code, why)| match status {
        BUSY => busy(c.r),
        LIMIT => too_many(c.r, &why, 1),
        _ => refuse(c.r, status, code, &why),
    });
    if !room.more(a.body.len()) && a.body.len() > SMALL {
        return refuse(c.r, "500 Internal Server Error", 146, "The command ran, but the server has no room for so large an answer now. Ask for less, or later.");
    }
    a
}

// ---- several commands in one request ----

/// How many commands one request can have, and the bytes of all their replies.
const MOST: usize = 100;
const MUCH: usize = 32 << 20;
/// How often a transaction runs again that came into conflict with another one.
const AGAIN: i64 = 10;

/// {"commands": [..], "$db": the database of those that name none, "transaction": true, "ordered": false}
/// Each command has its reply in `results`. After one that failed, the others don't run, unless `ordered` is false.
fn batch(c: &Caller, run: &mut Runner, d: &[u8]) -> Result<Answer, No> {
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
        let at = |(s, n, why): No| (s, n, format!("Command {i}: {why}"));
        let e = if is(c.r, BSON) { e.v.to_vec() } else { in_order(e.v, COMMANDS).map_err(at)? };
        let own = get(&e, b"$db").is_some();
        let x = doc(|o| {
            iter(&e).for_each(|f| o.el(&f));
            if let Some(db) = get(d, b"$db").filter(|_| !own) {
                o.el(&db);
            }
        });
        check(c.srv, &x).map_err(at)?;
        if one
            && (["commitTransaction", "abortTransaction", "endSessions", "getMore", "killCursors"].contains(&name_of(&x))
                || ["lsid", "txnNumber", "autocommit", "startTransaction", "readConcern", "writeConcern"].iter().any(|k| get(&x, k.as_bytes()).is_some()))
        {
            return bad(format!("Command {i}: the transaction of a request begins and ends by itself, so its commands can't name a session, a cursor or a concern."));
        }
        list.push(x);
    }
    if list.is_empty() {
        return bad("\"commands\" is empty.".into());
    }
    if one && c.srv.repl.is_none() {
        return Err(no_transactions());
    }
    if let Err((why, secs)) = c.door.more(c.app, list.len() - 1) {
        return Ok(too_many(c.r, &why, secs));
    }
    if one {
        return Ok(together(c, run, d, &list));
    }
    let (mut results, mut size) = (vec![], 0);
    for x in &list {
        let o = run.run(x).unwrap_or_else(|(_, code, why)| problem(code, &why));
        let bad = wrong(&o).is_some();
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
            let e = if let Some(e) = wrong(&r) {
                Some(e)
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
            None if run.left() == 0 => {
                run.finish(&end("abortTransaction", n));
                (list.len(), problem(TIMEOUT, "The time of the key was over before the transaction could end. Nothing was done."))
            }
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
                Ok(o) => {
                    // (if it is done all the same, this changes nothing)
                    run.finish(&end("abortTransaction", n));
                    (list.len(), o)
                }
                // whether it is done nobody knows, so nothing may look as if it weren't
                Err((_, code, why)) => return write(c.r, "500 Internal Server Error", reply(&[], Some((list.len(), &problem(code, &format!("{why} The transaction may have been done all the same.")))))),
            },
            Some(w) => {
                run.finish(&end("abortTransaction", n));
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
        assert_eq!(from(&one, "", "10.1.1.1"), "10.1.1.1");
        assert_eq!(from(&one, "1.2.3.4, 6.6.6.6:443", "10.1.1.1"), "6.6.6.6");
        assert_eq!(from(&one, "[2001:db8::1]:443", "10.1.1.1"), "2001:db8::1");
        for unknown in ["1.2.3.4, nonsense", "unknown", "1.2.3.4,"] {
            assert_eq!(from(&one, unknown, "10.1.1.1"), "0.0.0.0");
        }
        assert!(Door::new("example.com").is_err() && Door::new("10.0.0.0/33").is_err());
    }
}

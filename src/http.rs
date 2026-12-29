//! The door for programs that speak HTTP: POST /v1/command takes one command of MongoDB's, in JSON or BSON, and gives its reply in the
//! same form. web.rs reads the requests, and apps.rs knows who has which key. Nothing is kept between two requests but how many
//! there were: cursors and transactions are found by their ids, as when a driver uses several connections.
use crate::apps::{self, App};
use crate::bson::*;
use crate::cmd::{Server, write_error};
use crate::err::*;
use crate::exec::now_ms;
use crate::oplog::doc;
use crate::web::{self, Answer, Request};
use crate::{auth, ejson, server, work};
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
        let key = r.auth.split_once(' ').filter(|(k, _)| k.eq_ignore_ascii_case("bearer")).map(|(_, k)| k.trim());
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
fn is(r: &Request, kind: &str) -> bool {
    r.kind.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case(kind)
}
/// Is the request of a kind that can be read?
pub fn reads(r: &Request) -> bool {
    is(r, JSON) || is(r, BSON)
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
/// The command as it will run: within the time that the key has.
fn limited(srv: &Server, a: &App, body: &[u8], name: &str) -> Vec<u8> {
    let most = a.seconds() * 1000;
    // a cursor goes by the time of the command that opened it
    let time = (name != "getMore").then(|| match get(body, b"maxTimeMS") {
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
/// Runs the command that a program whose key is right has sent. `there`: whether it still waits for the answer.
#[allow(clippy::too_many_arguments)]
pub fn answer(door: &Door, srv: &Server, a: &App, r: &Request, addr: &str, client: IpAddr, server: IpAddr, body: Vec<u8>, there: &dyn Fn() -> bool) -> Answer {
    let ticket = match door.begin(a) {
        Ok(t) => t,
        Err((why, secs)) => {
            let mut a = refuse(r, "429 Too Many Requests", 91, &why);
            a.more.push_str(&format!("Retry-After: {}\r\n", secs.max(1)));
            return a;
        }
    };
    let body = if is(r, BSON) {
        match validate_sent(&body) {
            Ok(d) if d.len() == body.len() => body,
            _ => return refuse(r, "400 Bad Request", 22, "This is no BSON document."),
        }
    } else {
        match ejson::read_document(&body) {
            // (JSON can say what BSON can't, such as a name with a NUL in it)
            Ok(d) if validate_sent(&d).is_ok_and(|v| v.len() == d.len()) => d,
            Ok(_) => return refuse(r, "400 Bad Request", 22, "This JSON is no valid document."),
            Err(e) => return refuse(r, "400 Bad Request", 9, &format!("This is no valid JSON: {}", e.msg)),
        }
    };
    let first = iter(&body).next();
    let name = first.as_ref().map_or("", |e| std::str::from_utf8(e.key).unwrap_or(""));
    let within = |name: &str| if name == "explain" { first.as_ref().filter(|e| e.t == DOC).and_then(|e| iter(e.v).next()).is_none_or(|e| EXPLAINED.iter().any(|k| k.as_bytes() == e.key)) } else { true };
    if !COMMANDS.contains(&name) || !within(name) {
        let shown: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        return refuse(r, "403 Forbidden", 13, &format!("\"{shown}\" is no command that can be used over HTTP. The command has to be the first field. There are: {}.", COMMANDS.join(", ")));
    }
    if opt_str(&body, "$db").is_none() {
        return refuse(r, "400 Bad Request", 40571, "Name the database in the field \"$db\".");
    }
    let body = limited(srv, a, &body, name);
    let until = Instant::now() + Duration::from_secs(a.seconds() as u64) + GRACE;
    let wanted = || there() && !srv.quit.load(Acquire) && Instant::now() < until;
    let mut sess = web::session(srv, &format!("KalkiDB HTTP {}", a.label), addr, client, server, Some(&((a.name(), "$external".into()), a.user)));
    let stats = srv.thread_stats();
    let o = web::run_while(srv, &mut sess, &stats, &body, &wanted);
    srv.retire(&stats);
    drop(ticket);
    let Some(o) = o else { return refuse(r, "400 Bad Request", TIMEOUT, "The command took too long, or the server can't read it.") };
    let failed = !get(&o, b"ok").is_some_and(|x| x.truthy());
    let code = match opt_int(&o, "code", 0) {
        _ if !failed => "200 OK",
        13 => "403 Forbidden",
        _ => "400 Bad Request",
    };
    write(r, code, o)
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

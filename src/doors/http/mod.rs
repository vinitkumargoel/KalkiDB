//! The door for programs that speak HTTP: POST /v1/command takes one command of MongoDB's, in JSON or BSON, and gives its reply in the
//! same form. /v1/batch takes several, and data_api.rs knows a third way. apps.rs knows who has which key. Nothing is kept between two
//! requests but how many there were and how much they left open: cursors and transactions are found by their ids, as when a driver uses
//! several connections.
pub(super) mod apps;
mod batch;
mod data_api;
mod places;
mod replies;
mod runner;

use crate::base::err::*;
use crate::base::report;
use crate::commands::cmd::Server;
use crate::commands::{auth, recent};
use crate::doors::keys::Barred;
use crate::doors::limits::Unknown;
use crate::doors::web_server::{self, Answer, MAX_WASTE, Method, Peer, Programs, Request, Rules, Service, Visit};
use crate::types::bson::*;
use apps::App;
use places::{MAX_BODY, Places, Room, Running};
use replies::{BSON, busy, health, reads, refuse, status, too_many, write};
use runner::{COMMANDS, Caller, Runner, check, in_order, name_of};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const RULES: Rules = Rules {
    most: 256,
    most_idle: 256,
    // longer than the 90 seconds after which cloudflared, and programs in Go, end one themselves: they can't send a command again that
    // meets an end which came just then
    idle_time: Duration::from_secs(100),
    // (programs type nothing)
    head_time: Duration::from_secs(5),
    programs: Some(Programs { full: FULL }),
};
const FULL: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nRetry-After: 1\r\nX-KalkiDB: busy\r\nContent-Type: application/json\r\nContent-Length: 104\r\n\r\n\
    {\"ok\":0.0,\"errmsg\":\"The server has too many requests at a time. Nothing was done; try again.\",\"code\":91}";
/// Answers up to this size are always sent.
const SMALL: usize = 64 << 10;

pub struct Door {
    places: Arc<Places>,
    unknown: Unknown,
    /// Web servers that pass requests on, whose word on where these come from is believed.
    proxies: Vec<String>,
}
/// The one of this server, if there is one, for the command manageApiKeys to tell how often keys were used. Static, as a command has no way
/// to the doors. Only a server opens one, never the library, so there is one in a process at the most.
static DOOR: OnceLock<Arc<Door>> = OnceLock::new();

/// Lets programs in from now on, at the address that it returns and the others.
pub fn open(srv: &Arc<Server>, all: Vec<TcpListener>, door: Arc<Door>) -> io::Result<SocketAddr> {
    recent::start(srv);
    let _ = DOOR.set(door.clone());
    web_server::start(srv, all, "http", Programming(door), |at, url| {
        report::say('I', "CONTROL", &format!("programs can send commands to {url}/v1/command"));
        web_server::warn_if_open(srv, at, "http", "programs");
    })
}
impl Door {
    /// `proxies`: addresses and networks, separated by commas.
    pub fn new(proxies: &str) -> Result<Door, String> {
        let proxies: Vec<String> = proxies.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
        match proxies.iter().find(|p| auth::range(p).is_err()) {
            Some(p) => Err(format!("{p} is no address or network")),
            None => Ok(Door { places: Arc::default(), unknown: Unknown::default(), proxies }),
        }
    }
    /// Where a request really comes from: the last address in the list `via` that no trusted server has. Anyone can write the ones before it.
    /// 0.0.0.0 if a trusted server wrote something that is no address: then nobody knows.
    fn sender(&self, via: &str, from: IpAddr) -> IpAddr {
        let mut at = from;
        for hop in via.split(',').rev().filter(|_| !via.trim().is_empty()) {
            if !self.passes_on(at) {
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
    fn passes_on(&self, ip: IpAddr) -> bool {
        self.proxies.iter().any(|p| auth::within(ip, p))
    }
    /// Whose key this is, or the answer for whoever it is.
    fn enter(&self, srv: &Server, r: &Request, peer: &Peer) -> Result<App, Answer> {
        let own = Some(&r.key[..]).filter(|k| !k.is_empty() && data_api::action(&r.path).is_some());
        let no = |why: &str| {
            let mut a = refuse(r, "401 Unauthorized", AUTHENTICATION_FAILED, why);
            a.more.push_str("WWW-Authenticate: Bearer realm=\"KalkiDB\"\r\n");
            a
        };
        let Some(key) = own.or_else(|| r.bearer()) else { return Err(no("Send a key as \"Authorization: Bearer <key>\". The dashboard's page \"API keys\" makes them.")) };
        let Ok(cat) = srv.db.catalog() else { return Err(busy(r)) };
        let Some(a) = App::find(&cat, key) else {
            drop(cat);
            if let Some(n) = self.unknown.count() {
                report::say('W', "ACCESS", &format!("http: {n} with a key that nobody has, the last one from {}", peer.client));
            }
            return Err(no("This is no key of this database."));
        };
        let Some(barred) = a.key.barred(&cat, peer.client, peer.server) else { return Ok(a) };
        drop(cat);
        let why = match barred {
            Barred::Stopped => "This key has been stopped.",
            Barred::Expired => "This key has expired.",
            Barred::Address => "This key may not be used from this address.",
        };
        if self.places.tells(a.key.user) {
            report::say('W', "ACCESS", &format!("http: refused {} ({}) from {}: {why}", a.key.name(), a.key.label, peer.client));
        }
        // (a new key would help only where the old one has expired)
        Err(if barred == Barred::Expired { no(why) } else { refuse(r, "403 Forbidden", UNAUTHORIZED, why) })
    }
}

// ---- requests ----

/// The door as the web server sees it.
struct Programming(Arc<Door>);
/// An answer without a look at the body, and whether another request may follow it. Only who has shown a key may stay.
struct Refusal {
    answer: Answer,
    stays: bool,
}
impl From<Answer> for Refusal {
    fn from(answer: Answer) -> Refusal {
        Refusal { answer, stays: false }
    }
}
impl Service for Programming {
    fn rules(&self) -> &'static Rules {
        &RULES
    }
    fn trusts(&self, ip: IpAddr) -> bool {
        self.0.passes_on(ip)
    }
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        let from = v.peer().clone();
        let peer = Peer { client: self.0.sender(&r.via, from.client), ..from };
        match self.admit(v, r, &peer)? {
            Ok((app, place)) => self.command(v, r, &peer, &app, place),
            Err(no) => {
                // (whoever is too slow gets the answer all the same, and then the end)
                if !r.chunked && !(r.waits && r.len > 0) && r.len <= MAX_WASTE && v.waste(r) {
                    v.stay(!r.closes && no.stays);
                }
                Ok(no.answer)
            }
        }
    }
}
impl Programming {
    /// All that is asked before the body is read: whose key it is, and its place among the requests of that.
    fn admit(&self, v: &mut Visit, r: &Request, peer: &Peer) -> io::Result<Result<(App, Running), Refusal>> {
        let srv = v.server().clone();
        if let Some(no) = misplaced(&srv, r) {
            return Ok(Err(no.into()));
        }
        let app = match self.0.enter(&srv, r, peer) {
            Ok(a) => a,
            Err(no) => return Ok(Err(no.into())),
        };
        if !v.known()? {
            return Ok(Err(busy(r).into()));
        }
        if !reads(r) {
            let why = if data_api::action(&r.path).is_some() { "Send application/json or application/ejson." } else { "Send application/json or application/bson." };
            return Ok(Err(refuse(r, "415 Unsupported Media Type", PARSE, why).into()));
        }
        Ok(match self.0.places.begin(&app, (!r.chunked).then_some(r.len)) {
            Ok(place) => Ok((app, place)),
            Err(full) => Err(Refusal { answer: too_many(r, &full), stays: true }),
        })
    }
    fn command(&self, v: &mut Visit, r: &Request, peer: &Peer, app: &App, mut place: Running) -> io::Result<Answer> {
        let mut room = self.0.places.room();
        let a = match v.body_within(r, MAX_BODY, &mut |n| room.more(n))? {
            Some(body) => {
                v.stay(!r.closes);
                let c = Caller { places: &self.0.places, srv: v.server(), app, r, peer, there: &|| !v.gone() };
                answer(&c, &mut place, body, &mut room)
            }
            None if r.len > MAX_BODY || r.chunked => refuse(r, "413 Content Too Large", BSON_OBJECT_TOO_LARGE, "A request can have 24 MB. Send large amounts in several."),
            None => busy(r),
        };
        v.hold((place, room));
        Ok(a)
    }
}
/// The answer to what is no request for this door, or needs no key.
fn misplaced(srv: &Server, r: &Request) -> Option<Answer> {
    Some(match &r.path[..] {
        // whoever has a key in a web page has given it to everyone who sees the page
        _ if r.origin.is_some() || !r.site.is_empty() => {
            refuse(r, "403 Forbidden", UNAUTHORIZED, "Web pages can't use the database themselves, because everyone could read their key. Let your own server or Worker ask it.")
        }
        "/v1/health" if matches!(r.method, Method::Get | Method::Head) => health(srv, r),
        p if p != "/v1/command" && p != "/v1/batch" && data_api::action(p).is_none() => refuse(r, "404 Not Found", COMMAND_NOT_FOUND, "There is only /v1/command, /v1/batch, /v1/health, and what the Atlas Data API had."),
        _ if r.method != Method::Post => {
            let mut a = refuse(r, "405 Method Not Allowed", COMMAND_NOT_FOUND, "Send commands with POST.");
            a.more.push_str("Allow: POST\r\n");
            a
        }
        _ => return None,
    })
}
/// Commands that a transaction can have, and what ends it.
const INSIDE: &[&str] = &["find", "getMore", "aggregate", "count", "distinct", "insert", "update", "delete", "findAndModify", "bulkWrite", "commitTransaction", "abortTransaction"];

/// Carries out what a body asks for.
fn answer(c: &Caller, place: &mut Running, body: Vec<u8>, room: &mut Room) -> Answer {
    // (the time of the key begins before the body is taken apart)
    let mut run = Runner::new(c);
    let single = c.r.path == "/v1/command";
    let sent = replies::read_body(c.r, body, room).and_then(|d| if single && !c.r.is(BSON) { in_order(&d, COMMANDS) } else { Ok(d) });
    let inside = |d: &Vec<u8>| single && INSIDE.contains(&name_of(d)) && get(d, b"autocommit").is_some_and(|e| e.t == BOOL && !e.truthy()) && get(d, b"startTransaction").is_none();
    match place.settle(c.app, sent.as_ref().is_ok_and(inside), c.there) {
        // (waiting takes nothing from it)
        Ok(true) => run.restart(),
        Ok(false) => {}
        Err(full) => return too_many(c.r, &full),
    }
    let done = sent.and_then(|d| match &c.r.path[..] {
        "/v1/command" => {
            check(c.srv, &d)?;
            let o = run.run(&d)?;
            Ok(write(c.r, status(&o), o))
        }
        "/v1/batch" => batch::batch(c, &mut run, &d),
        _ => data_api::answer(c, &mut run, &d).map(|(json, o)| data_api::write(json, o)),
    });
    let a = done.unwrap_or_else(|no| no.answer(c.r));
    if !room.more(a.body.len()) && a.body.len() > SMALL {
        return refuse(c.r, "500 Internal Server Error", EXCEEDED_MEMORY_LIMIT, "The command ran, but the server has no room for so large an answer now. Ask for less, or later.");
    }
    a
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

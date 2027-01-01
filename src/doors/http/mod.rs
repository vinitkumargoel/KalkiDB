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
use crate::commands::recent;
use crate::doors::keys::Barred;
use crate::doors::limits::Unknown;
use crate::network::proxies::Proxies;
use crate::doors::web_server::{self, Answer, MAX_WASTE, Method, Peer, Programs, Request, Rules, Service, Visit, Who};
use crate::types::bson::*;
use apps::App;
use places::{MAX_BODY, Places, Room, Running};
use replies::{BSON, behind, busy, health, reads, refuse, status, too_many, write};
use runner::{COMMANDS, Caller, Runner, check, in_order, name_of};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener};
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
    programs: Some(Programs { full: FULL, guests: 0 }),
};
const FULL: &[u8] = b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nRetry-After: 1\r\nX-KalkiDB: busy\r\nContent-Type: application/json\r\nContent-Length: 104\r\n\r\n\
    {\"ok\":0.0,\"errmsg\":\"The server has too many requests at a time. Nothing was done; try again.\",\"code\":91}";
/// Answers up to this size are always sent.
const SMALL: usize = 64 << 10;

pub struct Door {
    places: Arc<Places>,
    unknown: Unknown,
    /// Web servers that pass requests on, whose word on where these come from is believed.
    proxies: Proxies,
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
        Ok(Door { places: Arc::default(), unknown: Unknown::default(), proxies: Proxies::read(proxies)? })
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
        let barred = a.key.barred(&cat, peer.client, peer.server);
        drop(cat);
        let Some(barred) = barred else {
            // (a key may have been deleted or stopped, and this member doesn't know of it)
            return if crate::replication::files::too_old(srv) { Err(behind(r)) } else { Ok(a) };
        };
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
        self.0.proxies.has(ip)
    }
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        let from = v.peer().clone();
        let peer = Peer { client: self.0.proxies.sender(&r.via, from.client), ..from };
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
        if !v.known_as(Who::Key(app.key.id.clone()))? {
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
        let (mut room, mut full) = (self.0.places.room(app), false);
        let has = &mut |n| {
            full = !room.more(n);
            !full
        };
        let a = match v.body_within(r, MAX_BODY, has)? {
            Some(body) => {
                v.stay(!r.closes);
                let c = Caller { places: &self.0.places, srv: v.server(), app, r, peer, there: &|| !v.gone(), visit: v };
                answer(&c, &mut place, body, &mut room)
            }
            None if !full => refuse(r, "413 Content Too Large", BSON_OBJECT_TOO_LARGE, "A request can have 24 MB. Send large amounts in several."),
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
        run.end_cursors();
        return refuse(c.r, "500 Internal Server Error", EXCEEDED_MEMORY_LIMIT, "The command ran, but the server has no room for so large an answer now. A cursor that it read from has ended. Ask for less, or later.");
    }
    a
}

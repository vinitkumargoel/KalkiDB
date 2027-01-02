//! Agents: programs with an AI model behind them, which come in at /mcp with a key instead of a password. agent.rs says what each may do,
//! mcp.rs speaks their protocol, tools/ does the work, and changes/ writes down what they change and what becomes of them.
mod agent;
mod changes;
mod copies;
mod log;
mod mcp;
mod page;
mod tools;

#[cfg(not(feature = "embed"))]
pub use changes::keep_days;
pub use copies::{copied, stored};
pub use page::manage;

use super::keys::Barred;
use super::limits::{Meter, Unknown};
use super::shares::Shares;
use super::web_server::{self, Answer, MAX_WASTE, Method, Peer, Request, Rules, Service, Visit, Who, lock, refuse};
use crate::base::report;
use crate::commands::cmd::Server;
use crate::commands::recent;
use crate::network::proxies::Proxies;
use agent::{Agent, Mode};
use log::End;
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const RULES: Rules = Rules { most: 128, most_idle: 32, idle_time: Duration::from_secs(5), head_time: Duration::from_secs(10), programs: None };
const MAX_BODY: usize = 1 << 20;
/// What agents send, while it comes and until it is answered.
static HELD: Shares = Shares::new(16, 16 << 20, 256 << 20, 4 << 20);
/// So much of a request takes no room there, so that large ones can't keep it out.
const SHORT: usize = 16 << 10;

/// Lets agents in from now on, at the address that it returns and the others. `proxies`: web servers in front of it, whose word on where
/// requests come from is believed.
pub fn open(srv: &Arc<Server>, all: Vec<TcpListener>, proxies: Proxies) -> io::Result<SocketAddr> {
    recent::start(srv);
    web_server::start(srv, all, "mcp", Door { proxies, ..Door::default() }, |at, url| {
        report::say('I', "CONTROL", &format!("agents can connect to {url}/mcp"));
        web_server::warn_if_open(srv, at, "mcp", "agents");
    })
}

/// What is known of agents while the server runs.
#[derive(Default)]
struct Door {
    /// By the user of each.
    uses: Mutex<HashMap<[u8; 16], Use>>,
    unknown: Unknown,
    proxies: Proxies,
}
#[derive(Default)]
struct Use {
    meter: Meter,
    /// The program it says it is.
    client: String,
}
/// A call that is running.
struct Running<'a> {
    door: &'a Door,
    agent: [u8; 16],
}
impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.door.with(self.agent, |u| u.meter.running -= 1);
    }
}
impl Door {
    fn with<T>(&self, agent: [u8; 16], f: impl FnOnce(&mut Use) -> T) -> T {
        let mut all = lock(&self.uses);
        // (those of deleted agents)
        if all.len() > 10_000 {
            all.retain(|_, u| !u.meter.is_over());
        }
        f(all.entry(agent).or_default())
    }
    /// Is the log to hear that this agent had to wait or was turned away?
    fn tells(&self, a: &Agent) -> bool {
        self.with(a.key.user, |u| u.meter.tells())
    }
    /// It has said which program it is.
    fn met(&self, a: &Agent, client: String) {
        self.with(a.key.user, |u| u.client = client);
    }
    fn client(&self, a: &Agent) -> Option<String> {
        Some(self.with(a.key.user, |u| u.client.clone())).filter(|c| !c.is_empty())
    }
    /// Counts one more call. The reason if there can't be one now.
    fn begin(&self, a: &Agent) -> Result<Running<'_>, String> {
        self.with(a.key.user, |u| {
            u.meter.refill(a.minute());
            if let Some(secs) = u.meter.wait_for(1, a.minute()) {
                return Err(format!("You have used up your {} calls a minute. Wait {secs} seconds.", a.minute()));
            }
            if u.meter.running >= a.once() {
                return Err(format!("You may have {} calls running at a time. Wait until one has ended.", a.once()));
            }
            u.meter.spend(1);
            u.meter.running += 1;
            Ok(())
        })?;
        Ok(Running { door: self, agent: a.key.user })
    }
    /// The agent whose key this is, or the answer for whoever it is.
    fn enter(&self, srv: &Server, r: &Request, peer: &Peer) -> Result<Agent, Answer> {
        let no = |why: &str| {
            let mut a = refuse("401 Unauthorized", why);
            a.more = "WWW-Authenticate: Bearer realm=\"KalkiDB\"\r\n".into();
            a
        };
        let Some(key) = r.bearer() else { return Err(no("Send an agent's key as \"Authorization: Bearer <key>\". The dashboard's page \"Agents\" makes them.")) };
        let Ok(cat) = srv.db.catalog() else { return Err(refuse("503 Service Unavailable", "The server is busy. Try again.")) };
        let Some(a) = Agent::find(&cat, key) else {
            drop(cat);
            if let Some(n) = self.unknown.count() {
                report::say('W', "ACCESS", &format!("mcp: {n} with a key that no agent has, the last one from {}", peer.client));
            }
            return Err(no("No agent has this key."));
        };
        let barred = a.key.barred(&cat, peer.client, peer.server);
        drop(cat);
        let Some(barred) = barred else {
            // (an agent may have been stopped, and this member doesn't know of it)
            return if crate::replication::files::too_old(srv) { Err(refuse("503 Service Unavailable", "This member of the replica set has not had the newest data for a while. Ask another one.")) } else { Ok(a) };
        };
        let why = match barred {
            Barred::Stopped => "This agent has been stopped in the dashboard.",
            Barred::Expired => "This agent's key has expired. It can get a new one in the dashboard.",
            Barred::Address => "This agent may not come in from this address.",
        };
        if self.tells(&a) {
            let _ = log::note(srv, &a, &r.agent, peer, "", |o| End::Refused(why).put(o));
        }
        Err(if barred == Barred::Expired { no(why) } else { refuse("403 Forbidden", why) })
    }
    /// All that is asked before the body is read.
    fn admit(&self, srv: &Server, r: &Request, peer: &Peer) -> Result<Agent, Answer> {
        if r.path != "/mcp" {
            return Err(refuse("404 Not Found", "Agents connect to /mcp."));
        }
        if !r.from_own_page() {
            return Err(refuse("403 Forbidden", "Websites can't connect to this server."));
        }
        if r.method != Method::Post {
            let mut a = refuse("405 Method Not Allowed", "Agents send their requests with POST.");
            a.more = "Allow: POST\r\n".into();
            return Err(a);
        }
        let a = self.enter(srv, r, peer)?;
        if r.len > MAX_BODY {
            return Err(refuse("413 Content Too Large", "This is larger than the server takes."));
        }
        if !r.is("application/json") {
            return Err(refuse("415 Unsupported Media Type", "Send application/json."));
        }
        Ok(a)
    }
}
impl Service for Door {
    fn rules(&self) -> &'static Rules {
        &RULES
    }
    fn trusts(&self, ip: IpAddr) -> bool {
        self.proxies.has(ip)
    }
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        let (srv, from) = (v.server().clone(), v.peer().clone());
        let peer = Peer { client: self.proxies.sender(&r.via, from.client), ..from };
        match self.admit(&srv, r, &peer) {
            // (one agent can't have all places, whatever it does with them)
            Ok(a) if !v.known_as(Who::Key(a.key.id.clone()))? => Ok(refuse("503 Service Unavailable", "Too many requests are under way. Try again.")),
            Ok(a) => {
                let (mut share, mut came) = (HELD.of(&a.key.id), 0);
                let body = v.body_within(r, MAX_BODY, &mut |n| {
                    came += n;
                    share.set(came.saturating_sub(SHORT))
                })?;
                let Some(body) = body else {
                    let mut no = refuse("503 Service Unavailable", "The server has too little memory left for this now. Try again in a few seconds.");
                    no.more = "Retry-After: 2\r\n".into();
                    return Ok(no);
                };
                v.stay(!r.last);
                Ok(mcp::answer(self, v, &a, r, &peer, &body))
            }
            Err(no) => {
                // whoever still sends when the connection ends may never read why
                if r.len <= MAX_WASTE {
                    v.body(r.len)?;
                }
                Ok(no)
            }
        }
    }
}

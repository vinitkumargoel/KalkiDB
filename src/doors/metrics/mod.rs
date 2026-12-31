//! The door for programs that watch the server: its numbers as Prometheus reads them at /metrics, and at /health whether it can be used.
//!
//! The numbers are those of ordinary commands, run as the user whose name and password came along, so nobody learns more here than there.
//! /health asks for no sign-in, as load balancers have none, and says nothing but yes or no.
mod page;

use super::passwords::Person;
use super::web_server::{self, Answer, Method, Request, Rules, Service, Visit, answer, not_understood, refuse};
use crate::base::base64::unbase64;
use crate::base::report;
use crate::commands::admin::guesses;
use crate::commands::cmd::{Server, Session};
use crate::doors::run;
use crate::replication::files;
use crate::types::bson::*;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

/// The name of its sessions, as other tools show it.
const NAME: &str = "KalkiDB metrics";
const RULES: Rules = Rules { most: 32, most_idle: 8, idle_time: Duration::from_secs(100), head_time: Duration::from_secs(5), programs: None };

/// Lets programs in from now on, at the address that it returns and the others.
pub fn open(srv: &Arc<Server>, all: Vec<TcpListener>) -> io::Result<SocketAddr> {
    web_server::start(srv, all, "metrics", Watching, |at, url| {
        report::say('I', "CONTROL", &format!("Prometheus can read this server's numbers at {url}/metrics, and {url}/health says whether it can be used"));
        web_server::warn_if_open(srv, at, "metrics", "programs");
    })
}
struct Watching;
impl Service for Watching {
    fn rules(&self) -> &'static Rules {
        &RULES
    }
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        if !matches!(r.method, Method::Get | Method::Head) || r.len > 0 || r.chunked {
            return Ok(not_understood());
        }
        // (a page of another website has no business here)
        if !r.from_own_page() {
            return Ok(refuse("403 Forbidden", "Web pages can't ask for this."));
        }
        let srv = v.server().clone();
        let a = match &r.path[..] {
            "/health/live" => answer(TEXT, b"ok\n".to_vec()),
            "/health" | "/health/ready" => health(&srv),
            "/metrics" => numbers(&srv, v, r),
            _ => refuse("404 Not Found", "There is only /metrics, /health and /health/live."),
        };
        v.stay(!r.last && a.code.starts_with("200"));
        Ok(a)
    }
}
const TEXT: &str = "text/plain; charset=utf-8";
/// The form that every version of Prometheus reads.
const NUMBERS: &str = "text/plain; version=0.0.4; charset=utf-8";

/// Can clients be sent here? Not to a server that is about to stop, nor to a member of a set that has no newer data than of a while ago.
fn health(srv: &Server) -> Answer {
    let why = match () {
        _ if srv.quit.load(Acquire) => "The server is about to stop.",
        _ if srv.db.catalog().is_err() => "The server is busy.",
        _ if files::too_old(srv) => "This member of the replica set has not had the newest data for a while.",
        _ => return answer(TEXT, b"ok\n".to_vec()),
    };
    refuse("503 Service Unavailable", why)
}
fn numbers(srv: &Arc<Server>, v: &Visit, r: &Request) -> Answer {
    let peer = v.peer();
    let mut sess = if srv.auth {
        match sign_in(srv, v, r) {
            Ok(s) => s,
            Err(a) => return a,
        }
    } else if peer.client.is_loopback() && r.means_this_machine() {
        run::session(srv, NAME, peer, None)
    } else {
        return refuse("403 Forbidden", "This server doesn't ask for a sign-in, so its numbers are only for the machine itself, as http://localhost.");
    };
    match page::write(srv.db.disk_space(), &mut |body| ask(srv, &mut sess, v, body)) {
        Some(page) => answer(NUMBERS, page.into_bytes()),
        None => refuse("403 Forbidden", "This user may not see how the server is doing. The role clusterMonitor of admin allows it."),
    }
}
/// The reply of a command, if this user may run it. It is not counted: whoever watches the numbers wants to see those of others.
fn ask(srv: &Server, sess: &mut Session, v: &Visit, body: &[u8]) -> Option<Vec<u8>> {
    let wanted = || !v.gone() && !srv.quit.load(Acquire);
    run::command_while(srv, sess, &Default::default(), body, &wanted).filter(|o| get(o, b"ok").is_some_and(|x| x.truthy()))
}
fn sign_in(srv: &Server, v: &Visit, r: &Request) -> Result<Session, Answer> {
    let peer = v.peer();
    let no = |why: &str| {
        let mut a = refuse("401 Unauthorized", why);
        a.more = "WWW-Authenticate: Basic realm=\"KalkiDB\", charset=\"UTF-8\"\r\n".into();
        a
    };
    let shown = r.basic().and_then(unbase64).and_then(|b| String::from_utf8(b).ok());
    let Some((name, pw)) = shown.as_deref().and_then(|s| s.split_once(':')) else { return Err(no("Sign in with the name and the password of a user with the role clusterMonitor.")) };
    let late = |d: Duration| {
        let mut a = refuse("429 Too Many Requests", "Too many wrong passwords came from this address.");
        a.more = format!("Retry-After: {}\r\n", d.as_secs() + 1);
        a
    };
    if let Some(d) = guesses::waits(peer.client) {
        return Err(late(d));
    }
    match Person::sign_in(srv, NAME, peer, name, pw) {
        Ok(p) => Ok(p.session(srv, NAME, peer)),
        Err(_) => Err(no("The name or the password is wrong.")),
    }
}

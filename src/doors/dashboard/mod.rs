//! The dashboard. Its pages ask for everything with the commands that drivers use too, so that the roles of whoever has signed in decide
//! what they get. Commands and answers are BSON: no type gets lost on the way, and a form on another website can't send it.
mod bucket;
mod console;
mod files;
mod logins;
mod logs;
mod storage;
mod stored;

use crate::base::err::*;
use crate::commands::auth::Check;
use crate::commands::cmd::{Cx, MAX_STRANGER, Server, Session};
use crate::commands::rights::On;
use crate::commands::{params, recent, status};
use crate::doors::http::apps;
use crate::doors::run::{self, Known};
use crate::doors::web_server::{self, Answer, Method, Peer, Request, Rules, Service, Visit, answer, not_understood, refuse};
use crate::doors::{agents, http};
use crate::types::bson::*;
pub use console::{Console, Line};
use logins::Logins;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

const BSON: &str = "application/bson";
/// The kind of a file that is stored, whatever it is: its own is in the query.
const FILE: &str = "application/octet-stream";
/// The name of its sessions, as other tools show it.
const NAME: &str = "KalkiDB dashboard";
const RULES: Rules = Rules { most: 32, most_idle: 4, idle_time: Duration::from_secs(5), head_time: Duration::from_secs(10), programs: None };

/// Where agents and programs come in, for the dashboard to show.
#[derive(Default)]
pub struct Others {
    pub agents: Option<SocketAddr>,
    pub apps: Option<(SocketAddr, Arc<http::Door>)>,
    pub s3: Option<SocketAddr>,
    /// What runs the lines of the page Console, where the program has it.
    pub console: Option<Box<dyn Console>>,
}
struct Dashboard {
    others: Others,
    logins: Logins,
}
/// Serves the dashboard from now on.
pub fn open(srv: &Arc<Server>, all: Vec<TcpListener>, others: Others) -> io::Result<SocketAddr> {
    recent::start(srv);
    let logins = Logins::new(all[0].local_addr()?.port());
    web_server::start(srv, all, "dashboard", Dashboard { others, logins }, |_, url| crate::base::report::say('I', "CONTROL", &format!("dashboard on {url}")))
}
fn reply(f: impl FnOnce(&mut Vec<u8>)) -> Answer {
    answer(BSON, doc(f))
}

impl Service for Dashboard {
    fn rules(&self) -> &'static Rules {
        &RULES
    }
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        if r.method == Method::Delete {
            return Ok(not_understood());
        }
        let srv = v.server().clone();
        // where nobody signs in, all depends on the name in the request
        let local = v.peer().client.is_loopback() && r.means_this_machine();
        if !srv.auth && !local {
            return Ok(refuse("403 Forbidden", "This server doesn't ask for a sign-in, so its dashboard only opens on the machine itself, as http://localhost."));
        }
        if r.path == "/file" {
            return self.file(v, r);
        }
        if r.method != Method::Post {
            v.stay(!r.last && r.len == 0);
            return Ok(files::file(r));
        }
        if !r.from_own_page() || r.kind != BSON {
            return Ok(refuse("403 Forbidden", "Only the dashboard's own pages can ask for this."));
        }
        let user = self.logins.who(&srv, &r.cookie, v.encrypted());
        let most = if srv.auth && user.is_none() { MAX_STRANGER } else { MAX_MSG };
        if r.len > most {
            return Ok(refuse("413 Content Too Large", "This is larger than the server takes."));
        }
        let body = v.body(r.len)?;
        let body = if r.len == 0 { EMPTY } else { &body[..] };
        v.stay(!r.last);
        if validate_sent(body).map_or(true, |d| d.len() != body.len()) {
            return Ok(refuse("400 Bad Request", "This is no BSON document."));
        }
        let ask = Ask { board: self, srv: &srv, visit: v, r, body, local, user };
        Ok(ask.answer())
    }
}

impl Dashboard {
    /// The content of a stored file, on its way in or out. Only a page of ours can send this kind of body: another website's browser would
    /// ask first whether it may.
    fn file(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        let comes = r.method == Method::Post;
        if !r.from_own_page() || comes && r.kind != FILE {
            return Ok(refuse("403 Forbidden", "Only the dashboard's own pages can ask for this."));
        }
        let srv = v.server().clone();
        let user = self.logins.who(&srv, &r.cookie, v.encrypted());
        if srv.auth && user.is_none() {
            return Ok(refuse("401 Unauthorized", "Sign in first."));
        }
        let mut sess = run::session(&srv, NAME, v.peer(), user.as_ref());
        if comes { stored::take(v, r, &mut sess) } else { Ok(stored::send(v, r, &mut sess)) }
    }
}

/// A request for data, and who sent it.
struct Ask<'a> {
    board: &'a Dashboard,
    srv: &'a Arc<Server>,
    /// The connection it came on.
    visit: &'a Visit,
    r: &'a Request,
    body: &'a [u8],
    /// It comes from the machine itself.
    local: bool,
    user: Option<Known>,
}
impl Ask<'_> {
    fn answer(&self) -> Answer {
        match &self.r.path[..] {
            "/api/state" => return self.state(),
            "/api/signin" => return self.sign_in(),
            "/api/first" => return self.first_user(),
            _ if self.srv.auth && self.user.is_none() => return refuse("401 Unauthorized", "Sign in first."),
            _ => {}
        }
        match &self.r.path[..] {
            "/api/command" => self.command(true),
            // what the page asks for by itself is not counted: who watches the numbers wants to see those of others
            "/api/look" => self.command(false),
            "/api/now" => self.own("serverStatus", recent::now),
            "/api/past" => self.own("serverStatus", recent::past),
            // what others ran shows the values they looked for, as the list of running operations does
            "/api/slow" => self.own("inprog", recent::slow),
            "/api/limit" => self.own("setParameter", recent::set_limit),
            "/api/agents" => self.manage(|sess, by, o| agents::manage(self.srv, sess, by, self.body, o)),
            "/api/keys" => {
                let door = self.board.others.apps.as_ref().map(|a| &*a.1);
                self.manage(|sess, by, o| apps::manage(self.srv, sess, door, by, self.body, o))
            }
            "/api/files" => self.manage(|sess, by, o| stored::manage(self.srv, sess, by, self.body, o)),
            "/api/bucket" => self.manage(|sess, by, o| bucket::manage(self.srv, sess, by, self.body, o)),
            "/api/storage" => self.manage(|sess, by, o| storage::manage(self.srv, sess, by, self.body, o)),
            "/api/logs" => self.logs(),
            "/api/console" => self.console(),
            "/api/signout" => {
                let mut a = reply(|_| {});
                a.more = self.board.logins.close(&self.r.cookie, self.visit.encrypted());
                a
            }
            _ => refuse("404 Not Found", "There is no such page."),
        }
    }
    fn session(&self) -> Session {
        run::session(self.srv, NAME, self.visit.peer(), self.user.as_ref())
    }
    /// What the pages need to know before anything else.
    fn state(&self) -> Answer {
        let srv = self.srv;
        reply(|o| {
            o.bool("auth", srv.auth);
            o.bool("first", self.may_make_first());
            if let Some(((user, db), _)) = &self.user {
                o.str("user", user);
                o.str("db", db);
            }
            if srv.auth && self.user.is_none() {
                return;
            }
            o.str("version", env!("CARGO_PKG_VERSION"));
            o.i32("port", srv.port as i32);
            o.bool("tls", srv.tls.is_some());
            if let Some(at) = self.board.others.agents {
                o.str("agentsAt", &at.ip().to_string());
                o.i32("agentsPort", at.port() as i32);
            }
            if let Some((at, _)) = &self.board.others.apps {
                o.str("httpAt", &at.ip().to_string());
                o.i32("httpPort", at.port() as i32);
            }
            if let Some(at) = &self.board.others.s3 {
                o.str("s3At", &at.ip().to_string());
                o.i32("s3Port", at.port() as i32);
            }
            if let Some(r) = &srv.repl {
                o.str("set", &r.name);
            }
        })
    }
    /// Someone at the machine itself may make the first user.
    fn may_make_first(&self) -> bool {
        self.srv.auth && self.local && !self.srv.settled.load(Relaxed) && params::on("enableLocalhostAuthBypass")
    }
    fn first_user(&self) -> Answer {
        if !self.may_make_first() {
            return refuse("403 Forbidden", "The first user has been made already, or this browser is not on the server's own machine.");
        }
        let text = |k| opt_str(self.body, k).unwrap_or("");
        match make_root(self.srv, text("user"), text("pwd")) {
            Ok(()) => self.sign_in(),
            Err(e) => refuse("400 Bad Request", &e.msg),
        }
    }
    fn sign_in(&self) -> Answer {
        let (srv, logins, peer) = (self.srv, &self.board.logins, self.visit.peer());
        if let Err(secs) = logins.may_try(peer.client) {
            let mut a = refuse("429 Too Many Requests", &format!("Too many wrong passwords. Try again in {secs} seconds."));
            a.more = format!("Retry-After: {secs}\r\n");
            return a;
        }
        let (user, db, pw) = (opt_str(self.body, "user").unwrap_or(""), opt_str(self.body, "db").unwrap_or("admin"), opt_str(self.body, "pwd").unwrap_or(""));
        let wrong = || refuse("403 Forbidden", "The username or password is wrong.");
        let Ok(check) = srv.db.catalog().map(|c| Check::of(&c, db, user)) else { return wrong() };
        status::signed_in(check.mech.name(), false, None);
        // (this takes some milliseconds, and nothing may be locked meanwhile)
        let holds = check.holds(pw);
        let Ok(cat) = srv.db.catalog() else { return wrong() };
        let mut sess = run::session(srv, NAME, peer, None);
        let known = holds && check.admit(&cat, &mut sess).is_ok();
        status::signed_in(check.mech.name(), false, Some(known));
        let Some(u) = cat.users.iter().find(|u| known && sess.ids == [u.id]).cloned() else { return wrong() };
        // (whoever looks up a cookie has the logins locked first, and then the catalog)
        drop(cat);
        logins.forgive(peer.client);
        let mut a = reply(|_| {});
        a.more = logins.open(&u, self.visit.encrypted());
        a
    }
    /// Runs a command as the user. `counted`: among those that the server shows.
    fn command(&self, counted: bool) -> Answer {
        // a command that waits is given up with its browser: it keeps a thread and a place, and a write would still be done
        let wanted = || !self.visit.gone() && !self.srv.quit.load(Acquire);
        let go = |stats: &status::Stats| run::command_while(self.srv, &mut self.session(), stats, self.body, &wanted);
        let o = if counted { run::counted(self.srv, |s| go(s)) } else { go(&Default::default()) };
        o.map_or_else(|| refuse("400 Bad Request", "The server can't read this command."), |o| answer(BSON, o))
    }
    /// What is no command: something that only the dashboard shows, for whoever has this right on the whole server.
    fn own(&self, right: &str, f: fn(&mut Cx, &mut Vec<u8>) -> Res<()>) -> Answer {
        reply(|o| {
            let at = o.len();
            let r = run::with_rights(self.srv, &mut self.session(), self.body, "admin", |cx| {
                cx.need(On::Cluster, right)?;
                f(cx, o)
            });
            run::end_reply(o, at, r);
        })
    }
    /// The pages for agents, API keys and files, which see to the rights themselves. They get the session, the user's name, and where to write.
    fn manage(&self, f: impl FnOnce(&mut Session, &str, &mut Vec<u8>) -> Res<()>) -> Answer {
        let by = self.user.as_ref().map_or("", |u| &u.0.0);
        reply(|o| {
            let at = o.len();
            let r = f(&mut self.session(), by, o);
            run::end_reply(o, at, r);
        })
    }
    /// A line of the page Console. Its commands run as whoever is signed in.
    fn console(&self) -> Answer {
        let gone = || self.visit.gone() || self.srv.quit.load(Acquire);
        let line = Line { srv: self.srv, peer: self.visit.peer(), user: self.user.as_ref(), body: self.body, gone: &gone };
        reply(|o| {
            let at = o.len();
            let r = match &self.board.others.console {
                Some(c) => c.run(line, o),
                None => bad("This build of the server has no console."),
            };
            run::end_reply(o, at, r);
        })
    }
    fn logs(&self) -> Answer {
        let r = run::with_rights(self.srv, &mut self.session(), self.body, "admin", |cx| {
            cx.need(On::Cluster, "getLog")?;
            logs::between(cx.body)
        });
        r.map_or_else(|e| refuse(if e.code == UNAUTHORIZED { "403 Forbidden" } else { "400 Bad Request" }, &e.msg), |o| answer("text/plain; charset=utf-8", o))
    }
}
/// Makes the first user, who may do everything.
pub fn make_root(srv: &Server, name: &str, pw: &str) -> Res<()> {
    let body = doc(|o| {
        o.str("createUser", name);
        o.str("pwd", pw);
        o.raw(ARRAY, b"roles", &V::array([V::str("root")]).b);
        o.str("$db", "admin");
    });
    let here: Peer = run::here();
    let mut sess = run::session(srv, NAME, &here, None);
    sess.local = true;
    match run::command(srv, &mut sess, &body) {
        None => bad("The name or password can't be read"),
        Some(o) if get(&o, b"ok").is_some_and(|x| x.truthy()) => Ok(()),
        Some(o) => err(opt_int(&o, "code", 1) as i32, opt_str(&o, "errmsg").unwrap_or("")),
    }
}

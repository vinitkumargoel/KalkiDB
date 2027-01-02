//! The dashboard. Its pages ask for everything with the commands that drivers use too, so that the roles of whoever has signed in decide
//! what they get. Commands and answers are BSON: no type gets lost on the way, and a form on another website can't send it.
mod bucket;
mod console;
mod files;
mod logins;
mod logs;
mod second;
pub mod sso;
mod storage;
mod stored;

use crate::base::err::*;
use crate::commands::auth::Check;
use crate::commands::cmd::{Cx, MAX_STRANGER, Server, Session};
use crate::commands::first;
use crate::commands::rights::On;
use crate::commands::admin::{guesses, refused};
use crate::commands::{history, kept, recent, status};
use crate::doors::http::apps;
use crate::network::proxies::Proxies;
use crate::doors::run::{self, Known};
use crate::doors::shares::Shares;
use crate::doors::web_server::{self, Answer, Method, Peer, Request, Rules, Service, Visit, answer, not_understood, refuse};
use crate::doors::{agents, http};
use crate::storage::people::User;
use crate::types::bson::*;
pub use console::{Console, Line};
use logins::Logins;
use second::{Checked, Second, TwoStep};
use sso::Sso;
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Duration;

const BSON: &str = "application/bson";
/// The kind of a file that is stored, whatever it is: its own is in the query.
const FILE: &str = "application/octet-stream";
/// The name of its sessions, as other tools show it.
const NAME: &str = "KalkiDB dashboard";
const RULES: Rules = Rules { most: 32, most_idle: 4, idle_time: Duration::from_secs(5), head_time: Duration::from_secs(10), programs: None };

/// Requests that are on their way in, and answers on their way out.
static HELD: Shares = Shares::new(8, 64 << 20, 1 << 30, MAX_MSG);
/// The largest answer of a command that gives a document or a batch.
const ONCE: usize = 17 << 20;
const FULL: &str = "The server has too little memory left for this now. Try again in a few seconds.";

/// Where agents and programs come in, for the dashboard to show.
#[derive(Default)]
pub struct Others {
    pub agents: Option<SocketAddr>,
    pub apps: Option<(SocketAddr, Arc<http::Door>)>,
    pub s3: Option<SocketAddr>,
    pub sftp: Option<SocketAddr>,
    pub metrics: Option<SocketAddr>,
    /// What runs the lines of the page Console, where the program has it.
    pub console: Option<Box<dyn Console>>,
}
struct Dashboard {
    others: Others,
    logins: Logins,
    second: Second,
    /// Single sign-on, if a provider is set.
    sso: Option<Sso>,
    /// Web servers in front, whose word is taken on where a request comes from, and how.
    proxies: Proxies,
}
/// Serves the dashboard from now on.
pub fn open(srv: &Arc<Server>, all: Vec<TcpListener>, others: Others, proxies: Proxies) -> io::Result<SocketAddr> {
    recent::start(srv);
    let port = all[0].local_addr()?.port();
    let (logins, sso) = (Logins::new(port), Sso::from_environment(port).filter(|_| srv.auth));
    web_server::start(srv, all, "dashboard", Dashboard { others, logins, second: Second::default(), sso, proxies }, |_, url| crate::base::report::say('I', "CONTROL", &format!("dashboard on {url}")))
}
/// Lets a password be tried for this user, if the address has tries left. Once very many came from there, it may have to wait a little for that.
/// An error: the seconds until it may try again.
fn in_turn(logins: &Logins, peer: &Peer, user: &str, db: &str) -> Result<(), u64> {
    guesses::here(peer.client, &format!("{user}@{db}"), false).map_err(|d| d.as_secs() + 1)?;
    logins.may_try(peer.client, user, db)
}
fn reply(f: impl FnOnce(&mut Vec<u8>)) -> Answer {
    answer(BSON, doc(f))
}

/// All tabs of a browser share its cookies. A page says for whom it asks, so that one that still shows another user does nothing as this one.
fn another(r: &Request, user: Option<&Known>) -> Option<Answer> {
    let (shown, ((name, db), _)) = (sso::part(&r.query, "as")?, user?);
    (shown != format!("{db}.{name}")).then(|| refuse("409 Conflict", "Someone else has signed in here meanwhile, in another tab. Load this page again."))
}

impl Service for Dashboard {
    fn rules(&self) -> &'static Rules {
        &RULES
    }
    fn trusts(&self, ip: IpAddr) -> bool {
        self.proxies.has(ip)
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
        if r.method == Method::Get && matches!(&r.path[..], "/sso/start" | "/sso/callback") {
            return Ok(self.single(v, r));
        }
        if r.method != Method::Post {
            v.stay(!r.last && r.len == 0);
            return Ok(files::file(r));
        }
        if !r.from_own_page() || r.kind != BSON {
            return Ok(refuse("403 Forbidden", "Only the dashboard's own pages can ask for this."));
        }
        let came = sso::part(&r.query, "came").filter(|_| r.path == "/api/state");
        let user = self.logins.who(&srv, &r.cookie, self.safe(v, r), sso::part(&r.query, "as").as_deref(), came.as_deref());
        if let Some(a) = another(r, user.as_ref()).filter(|_| r.path != "/api/state") {
            return Ok(a);
        }
        let mut came = 0;
        let most = if srv.auth && user.is_none() { MAX_STRANGER } else { MAX_MSG };
        if r.len > most {
            return Ok(refuse("413 Content Too Large", "This is larger than the server takes."));
        }
        // (small ones take no room, so that large ones can't keep them out)
        let who = user.as_ref().map_or_else(|| v.peer().client.to_string(), |u| format!("{}@{}", u.0.0, u.0.1));
        let mut share = HELD.of(who);
        let body = v.body_within(r, most, &mut |n| {
            came += n;
            share.set(came.saturating_sub(MAX_STRANGER))
        })?;
        let Some(body) = body else { return Ok(refuse("503 Service Unavailable", FULL)) };
        let body = if r.len == 0 { EMPTY } else { &body[..] };
        v.stay(!r.last);
        if validate_sent(body).map_or(true, |d| d.len() != body.len()) {
            return Ok(refuse("400 Bad Request", "This is no BSON document."));
        }
        let (peer, safe) = (self.peer(v, r), self.safe(v, r));
        let ask = Ask { board: self, srv: &srv, visit: v, peer, safe, r, body, local, user };
        // What can't be asked for again gets the room for its answer before it is done, as nobody must do it twice for want of that.
        if ask.tells_once() && !share.set(body.len() + ONCE) {
            return Ok(refuse("503 Service Unavailable", FULL));
        }
        let a = ask.answer();
        // (an answer stays in memory until it is taken, and what was asked is done with)
        if !share.set(a.body.len().saturating_sub(MAX_STRANGER)) && ask.only_reads() {
            return Ok(refuse("503 Service Unavailable", FULL));
        }
        v.hold(share);
        Ok(a)
    }
}

impl Dashboard {
    /// Who sends a request, as far as that can be told.
    fn peer(&self, v: &Visit, r: &Request) -> Peer {
        Peer { client: self.proxies.sender(&r.via, v.peer().client), ..v.peer().clone() }
    }
    /// Does nobody in between read what goes to the browser?
    fn safe(&self, v: &Visit, r: &Request) -> bool {
        v.encrypted() || r.over == "https" && self.proxies.has(v.peer().client)
    }
    /// The content of a stored file, on its way in or out. Only a page of ours can send this kind of body: another website's browser would
    /// ask first whether it may.
    fn file(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        let comes = r.method == Method::Post;
        if !r.from_own_page() || comes && r.kind != FILE {
            return Ok(refuse("403 Forbidden", "Only the dashboard's own pages can ask for this."));
        }
        let srv = v.server().clone();
        let user = self.logins.who(&srv, &r.cookie, self.safe(v, r), sso::part(&r.query, "as").as_deref(), None);
        if srv.auth && user.is_none() {
            return Ok(refuse("401 Unauthorized", "Sign in first."));
        }
        if let Some(a) = another(r, user.as_ref()) {
            return Ok(a);
        }
        let mut sess = run::session(&srv, NAME, &self.peer(v, r), user.as_ref());
        (sess.person, sess.safe) = (true, self.safe(v, r));
        if let Some(a) = behind(&srv, &mut sess, false) {
            return Ok(a);
        }
        if !comes {
            return Ok(stored::send(v, r, &mut sess));
        }
        let done = stored::take(v, r, &mut sess)?;
        // (a part of a large file is noted when all of them are put together)
        if done.code.starts_with("200") && sso::part(&r.query, "upload").is_none()
            && let Some(h) = srv.history.get()
        {
            let on = ["bucket", "key"].iter().filter_map(|k| sso::part(&r.query, k)).collect::<Vec<_>>().join("/");
            let by = user.as_ref().map_or(String::new(), |u| format!("{}@{}", u.0.0, u.0.1));
            h.add(&history::Change { by: &by, from: &self.peer(v, r).client.to_string(), via: NAME, did: "files: upload", on: &on, ..Default::default() });
        }
        Ok(done)
    }
    /// The way to the provider of single sign-on, and back.
    fn single(&self, v: &Visit, r: &Request) -> Answer {
        let srv = v.server();
        let Some(sso) = &self.sso else { return refuse("404 Not Found", "There is no single sign-on on this server.") };
        let encrypted = self.safe(v, r);
        if r.path == "/sso/start" {
            return sso.start(r, encrypted);
        }
        let name = match sso.finish(r, self.peer(v, r).client, encrypted) {
            Ok(n) => n,
            Err(a) => {
                refused::note("", &self.peer(v, r).client.to_string(), "single sign-on", "the sign-in at the provider gave no name");
                return a;
            }
        };
        let user = srv.db.catalog().ok().and_then(|c| sso.user_named(&c, &name).cloned());
        let Some(u) = user else {
            refused::note(&name, &self.peer(v, r).client.to_string(), "single sign-on", "there is no such user");
            return sso::no(&format!("There is no user {name} in this database. Ask your administrator to create one."));
        };
        // (the page can't know by itself who that was, and the browser may bring cookies of others too)
        let (cookies, came) = self.logins.open_from_afar(&u, encrypted);
        sso::go(&format!("/?came={came}"), cookies + &sso.done(encrypted))
    }
}

/// The answer of a member that may not have heard yet who was dropped and what was closed. Whoever looks after the server still sees what is
/// wrong with it (`state`), but no data: they may be among those who were dropped. Before its set is started nobody knows more than this member,
/// and they start it here.
fn behind(srv: &Arc<Server>, sess: &mut Session, state: bool) -> Option<Answer> {
    let begun = srv.repl.as_ref().is_some_and(|r| r.standing().is_some());
    if !srv.auth || !crate::replication::files::too_old(srv) || (state || !begun) && run::with_rights(srv, sess, EMPTY, "admin", |cx| cx.need(On::Cluster, "replSetGetStatus")).is_ok() {
        return None;
    }
    Some(refuse("503 Service Unavailable", "This member of the replica set has not had the newest data for a while. Ask another one."))
}
/// A request for data, and who sent it.
struct Ask<'a> {
    board: &'a Dashboard,
    srv: &'a Arc<Server>,
    /// The connection it came on.
    visit: &'a Visit,
    peer: Peer,
    /// Nobody in between can read what goes back.
    safe: bool,
    r: &'a Request,
    body: &'a [u8],
    /// It comes from the machine itself.
    local: bool,
    user: Option<Known>,
}
impl Ask<'_> {
    /// The name of the command, if it is one.
    fn name(&self) -> Option<&str> {
        let is = matches!(&self.r.path[..], "/api/command" | "/api/look");
        iter(self.body).next().filter(|_| is).and_then(|e| std::str::from_utf8(e.key).ok())
    }
    /// Does it change something, and give a large answer that only this request gets?
    fn tells_once(&self) -> bool {
        (!self.srv.auth || self.user.is_some()) && (self.r.path == "/api/console" || matches!(self.name(), Some("findAndModify" | "findandmodify" | "getMore" | "bulkWrite")))
    }
    /// Can it be asked for again as if nothing had happened?
    fn only_reads(&self) -> bool {
        matches!(&self.r.path[..], "/api/now" | "/api/past" | "/api/slow" | "/api/logs")
            || matches!(self.name(), Some("find" | "aggregate" | "count" | "distinct" | "explain" | "listCollections" | "listIndexes" | "listDatabases" | "currentOp" | "serverStatus" | "usersInfo" | "rolesInfo"))
    }
    /// Does it only say how the server is doing, without data?
    fn only_state(&self) -> bool {
        matches!(&self.r.path[..], "/api/now" | "/api/past" | "/api/logs") || matches!(self.name(), Some("ping" | "hello" | "buildInfo" | "serverStatus" | "replSetGetStatus" | "replSetGetConfig"))
    }
    fn answer(&self) -> Answer {
        match &self.r.path[..] {
            "/api/state" => return self.state(),
            "/api/signin" => return self.sign_in(),
            "/api/first" => return self.first_user(),
            _ if self.srv.auth && self.user.is_none() => return refuse("401 Unauthorized", "Sign in first."),
            "/api/signout" => {}
            _ => {
                if let Some(a) = behind(self.srv, &mut self.session(), self.only_state()) {
                    return a;
                }
            }
        }
        match &self.r.path[..] {
            "/api/command" => self.command(true),
            // what the page asks for by itself is not counted: who watches the numbers wants to see those of others
            "/api/look" => self.command(false),
            "/api/now" => self.own("serverStatus", recent::now),
            "/api/past" => self.own("serverStatus", recent::past),
            // what others ran shows the values they looked for, as the list of running operations does
            "/api/slow" => self.own("inprog", recent::slow),
            "/api/limit" => self.setting(kept::set_slow),
            "/api/settings" => self.own("getParameter", kept::list),
            "/api/setting" => self.setting(kept::change),
            "/api/agents" => self.noted("agent", &["list", "writes", "write", "log"], |sess, by, o| agents::manage(self.srv, sess, by, self.body, o)),
            "/api/keys" => {
                let door = self.board.others.apps.as_ref().map(|a| &*a.1);
                self.noted("API key", &["list"], |sess, by, o| apps::manage(self.srv, sess, door, by, self.body, o))
            }
            "/api/files" => self.noted("files", &["buckets", "list", "find", "card", "query", "there", "zip", "versions", "deleted", "begin", "parts", "giveUp"], |sess, by, o| stored::manage(self.srv, sess, by, self.body, o)),
            "/api/bucket" => self.noted("bucket", &["settings", "uploads", "policy"], |sess, by, o| bucket::manage(self.srv, sess, by, self.body, o)),
            "/api/storage" => self.noted("storage", &["health", "usage", "requests"], |sess, by, o| storage::manage(self.srv, sess, by, self.body, o)),
            "/api/logs" => self.logs(),
            "/api/console" => self.console(),
            "/api/twostep" => self.two_step(),
            "/api/changes" => self.changes(),
            "/api/signout" => {
                let mut a = reply(|_| {});
                a.more = self.board.logins.close(&self.r.cookie, self.safe);
                a
            }
            _ => refuse("404 Not Found", "There is no such page."),
        }
    }
    fn session(&self) -> Session {
        let mut s = run::session(self.srv, NAME, &self.peer, self.user.as_ref());
        (s.person, s.safe) = (true, self.safe);
        self.visit.tell_gone(&s.gone);
        s
    }
    /// Changes a setting of the server's, and notes that in the change log.
    fn setting(&self, f: fn(&mut Cx, &mut Vec<u8>) -> Res<()>) -> Answer {
        let a = self.own("setParameter", f);
        if get(&a.body, b"ok").is_some_and(|x| x.truthy()) {
            match opt_str(self.body, "reset") {
                Some(name) => self.note("setting: reset", "", name),
                None => {
                    let set = iter(opt_doc(self.body, "set")).next().map(|e| String::from_utf8_lossy(e.key).into_owned());
                    self.note("setParameter", "admin", set.as_deref().unwrap_or("slowms"));
                }
            }
        }
        a
    }
    /// Puts into the change log something that a person did here and that is no command.
    fn note(&self, did: &str, on: &str, what: &str) {
        let Some(h) = self.srv.history.get() else { return };
        let by = self.user.as_ref().map_or(String::new(), |u| format!("{}@{}", u.0.0, u.0.1));
        h.add(&history::Change { by: &by, from: &&self.peer.client.to_string(), via: NAME, did, on, what, n: None });
    }
    /// The same as manage(), and notes what changes something: all that `looks` doesn't name.
    fn noted(&self, kind: &str, looks: &[&str], f: impl FnOnce(&mut Session, &str, &mut Vec<u8>) -> Res<()>) -> Answer {
        let text = |k| opt_str(self.body, k).unwrap_or("");
        let what = text("do");
        let a = self.manage(f);
        if !looks.contains(&what) && get(&a.body, b"ok").is_some_and(|x| x.truthy()) {
            let on = [text("bucket"), text("key")].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("/");
            let name = [text("label"), text("id"), text("setting")].into_iter().find(|s| !s.is_empty()).unwrap_or("");
            self.note(&format!("{kind}: {what}"), &on, name);
        }
        a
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
            if let Some(sso) = &self.board.sso {
                o.str("sso", &sso.name);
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
            if let Some(at) = &self.board.others.sftp {
                o.str("sftpAt", &at.ip().to_string());
                o.i32("sftpPort", at.port() as i32);
            }
            if let Some(at) = &self.board.others.metrics {
                o.str("metricsAt", &at.ip().to_string());
                o.i32("metricsPort", at.port() as i32);
            }
            if let Some(r) = &srv.repl {
                o.str("set", &r.name);
            }
        })
    }
    /// Someone at the machine itself may make the first user.
    fn may_make_first(&self) -> bool {
        self.may_come() && first::may_come()
    }
    /// The same, if nothing on this machine could bring in others.
    fn may_come(&self) -> bool {
        self.srv.auth && self.local && !self.srv.settled.load(Relaxed) && !self.board.proxies.has(self.visit.peer().client)
    }
    fn first_user(&self) -> Answer {
        if !self.may_make_first() {
            if let Some(why) = first::refusal().filter(|_| self.may_come()) {
                return refuse("403 Forbidden", &why);
            }
            return refuse("403 Forbidden", "The first user has been made already, or this browser is not on the server's own machine.");
        }
        let text = |k| opt_str(self.body, k).unwrap_or("");
        match make_root(self.srv, text("user"), text("pwd")) {
            Ok(()) => self.sign_in(),
            Err(e) => refuse("400 Bad Request", &e.msg),
        }
    }
    fn sign_in(&self) -> Answer {
        let (srv, logins, peer) = (self.srv, &self.board.logins, &self.peer);
        let (user, db, pw) = (opt_str(self.body, "user").unwrap_or(""), opt_str(self.body, "db").unwrap_or("admin"), opt_str(self.body, "pwd").unwrap_or(""));
        let asked = format!("{user}@{db}");
        if let Err(secs) = in_turn(logins, peer, user, db) {
            let mut a = refuse("429 Too Many Requests", &format!("Too many wrong passwords. Try again in {secs} seconds."));
            a.more = format!("Retry-After: {secs}\r\n");
            return a;
        }
        let wrong = || {
            guesses::judged_there(peer.client, &asked, false);
            refused::note(&asked, &peer.client.to_string(), "dashboard", "the name or the password is wrong");
            refuse("403 Forbidden", "The username or password is wrong.")
        };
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
        if let Some(a) = TwoStep::of(&u).and_then(|two| self.second_step(&u, &two)) {
            return a;
        }
        logins.forgive(peer.client, user, db);
        guesses::judged_there(peer.client, &asked, true);
        let mut a = reply(|_| {});
        a.more = logins.open(&u, self.safe);
        a
    }
    /// What stands between a right password and the sign-in of a user with a second step. None: nothing any more.
    fn second_step(&self, u: &User, two: &TwoStep) -> Option<Answer> {
        let code = opt_str(self.body, "code").unwrap_or("").trim();
        // (the address is not forgiven here: else who knows the password could try codes without end)
        if code.is_empty() {
            return Some(reply(|o| o.bool("code", true)));
        }
        let wrong = |why: &str| {
            refused::note(&format!("{}@{}", u.name, u.db), &self.peer.client.to_string(), "dashboard", "the password was right, and the code was not");
            Some(refuse("403 Forbidden", why))
        };
        let known = ((u.name.clone(), u.db.clone()), u.id);
        match self.board.second.check(u.id, two, code) {
            // (a member that can't write has only its own memory to go by)
            Checked::Right(step) => match second::cross_out(self.srv, NAME, &self.peer, &known, two, code, Some(step)) {
                Ok(false) => wrong("That code is wrong, or has been used."),
                _ => None,
            },
            Checked::Wrong => wrong("That code is wrong, or has been used."),
            Checked::Wait(secs) => {
                let mut a = refuse("429 Too Many Requests", &format!("Too many wrong codes. Try again in {secs} seconds."));
                a.more = format!("Retry-After: {secs}\r\n");
                Some(a)
            }
            // a spare code counts once, so it has to be crossed out before it lets anyone in
            Checked::Spare => match second::spend(self.srv, NAME, &self.peer, &known, two, code) {
                Some(true) => None,
                Some(false) => wrong("That code is wrong, or has been used."),
                None => wrong("A spare code can't be used here now, and this one still counts. Sign in on the primary of the set, wait until most of its members can be reached, or type a code from your app."),
            },
        }
    }
    /// The second step of who has signed in: turning it on and off, and for those who look after users, who else has it.
    fn two_step(&self) -> Answer {
        let text = |k| opt_str(self.body, k).unwrap_or("");
        let Some(user) = self.user.as_ref().filter(|_| self.srv.auth) else { return refuse("400 Bad Request", "This server doesn't ask for a sign-in.") };
        let ((name, db), id) = user;
        let Some((_, two)) = second::of(self.srv, name, db) else { return refuse("400 Bad Request", "There is no such user any more.") };
        let what = text("do");
        match what {
            "status" => {
                return reply(|o| {
                    o.bool("on", two.is_some());
                    o.i32("spare", two.as_ref().map_or(0, |t| t.spare_left()) as i32);
                    // who signs in through a provider only has no password, and has the second step there
                    o.bool("password", db != "$external");
                    o.f64("ok", 1.0);
                });
            }
            "who" => {
                let may = run::with_rights(self.srv, &mut self.session(), self.body, "admin", |cx| cx.need(On::Db("admin"), "viewUser"));
                return reply(|o| {
                    let all = if may.is_ok() { second::who(self.srv) } else { vec![] };
                    o.raw(ARRAY, b"users", &V::array(all.iter().map(|u| V::str(u))).b);
                    o.f64("ok", 1.0);
                });
            }
            // for someone else who has lost their phone: with the rights of who asks, as the shell would
            "reset" => {
                let body = doc(|o| {
                    o.str("twoStep", text("user"));
                    o.bool("off", true);
                    o.str("$db", text("db"));
                });
                let r = run::ask_surely(self.srv, &mut self.session(), &body);
                return r.map_or_else(|e| refuse("403 Forbidden", &e.msg), |_| reply(|o| o.f64("ok", 1.0)));
            }
            _ => {}
        }
        // all else takes the password again, so that whoever finds a browser signed in can't lock its owner out
        let (logins, peer) = (&self.board.logins, &self.peer);
        if what != "on" {
            if let Err(secs) = in_turn(logins, peer, name, db) {
                return refuse("429 Too Many Requests", &format!("Too many wrong passwords. Try again in {secs} seconds."));
            }
            if !second::password_holds(self.srv, name, db, text("pwd")) {
                guesses::judged_there(peer.client, &format!("{name}@{db}"), false);
                return refuse("403 Forbidden", "The password is wrong.");
            }
            logins.forgive(peer.client, name, db);
        }
        let keep = |new: Option<&[u8]>| second::keep(self.srv, NAME, peer, user, new).map_err(|e| refuse("400 Bad Request", &e.msg));
        // turning it off, and new spare codes, take a code too
        let used = || Err(refuse("403 Forbidden", "That code is wrong, or has been used. Wait for the next one."));
        let proven = |two: &TwoStep| match self.board.second.check(*id, two, text("code")) {
            right @ (Checked::Right(_) | Checked::Spare) => {
                let step = if let Checked::Right(s) = right { Some(s) } else { None };
                let r = second::cross_out(self.srv, NAME, peer, user, two, text("code"), step);
                // (what comes next says why, if nothing can be written here)
                if matches!(r, Ok(false)) { used() } else { Ok(()) }
            }
            Checked::Wrong => used(),
            Checked::Wait(secs) => Err(refuse("429 Too Many Requests", &format!("Too many wrong codes. Try again in {secs} seconds."))),
        };
        let done = |spare: &[String]| {
            reply(|o| {
                o.raw(ARRAY, b"spare", &V::array(spare.iter().map(|c| V::str(c))).b);
                o.f64("ok", 1.0);
            })
        };
        let result = match (what, &two) {
            ("begin", None) => {
                let (secret, uri) = self.board.second.begin(*id, name);
                return reply(|o| {
                    o.str("secret", &secret);
                    o.str("uri", &uri);
                    o.f64("ok", 1.0);
                });
            }
            ("on", None) => match self.board.second.confirm(*id, text("code")) {
                Ok((new, spare)) => {
                    // (this browser stays signed in, and all others have to show a code now)
                    logins.proven(&self.r.cookie, self.safe, &second::secret(&new));
                    keep(Some(&new)).map(|()| done(&spare))
                }
                Err(why) => Err(refuse("403 Forbidden", why)),
            },
            ("off", Some(two)) => proven(two).and_then(|()| keep(None)).map(|()| done(&[])),
            ("spare", Some(two)) => proven(two).and_then(|()| {
                let (new, spare) = Second::renew(two);
                keep(Some(&new)).map(|()| done(&spare))
            }),
            _ => Err(refuse("400 Bad Request", "The second step has been turned on or off meanwhile. Open this again.")),
        };
        result.unwrap_or_else(|a| a)
    }
    /// A part of the change log.
    fn changes(&self) -> Answer {
        let r = run::with_rights(self.srv, &mut self.session(), self.body, "admin", |cx| cx.need(On::Cluster, "getLog"));
        reply(|o| {
            let at = o.len();
            if r.is_ok() {
                let skip = opt_int(self.body, "skip", 0).max(0) as usize;
                let history = self.srv.history.get();
                let (all, more) = history.map_or((vec![], false), |h| h.read(opt_str(self.body, "find").unwrap_or(""), skip, 200));
                o.raw(ARRAY, b"changes", &V::array(all.iter().map(|d| V::new(DOC, d))).b);
                o.bool("more", more);
                o.bool("on", history.is_some());
            }
            run::end_reply(o, at, r);
        })
    }
    /// Runs a command as the user. `counted`: among those that the server shows.
    fn command(&self, counted: bool) -> Answer {
        // a command that waits is given up with its browser: it keeps a thread and a place, and a write would still be done
        let wanted = || !self.visit.gone() && !self.srv.quit.load(Acquire);
        let go = |stats: &status::Stats| run::command_while(self.srv, &mut self.session(), stats, self.body, &wanted);
        let o = if counted { run::counted(self.srv, |s| go(s)) } else { go(&Default::default()) };
        if let (Some(((name, db), id)), Some("updateUser"), true) = (&self.user, self.name(), opt_str(self.body, "pwd").is_some())
            && opt_str(self.body, "updateUser") == Some(name)
            && opt_str(self.body, "$db") == Some(db)
            && o.as_ref().is_some_and(|o| get(o, b"ok").is_some_and(|k| k.as_f64() == 1.0))
            && let Some(u) = self.srv.db.catalog().ok().and_then(|c| c.users.iter().find(|u| u.id == *id).cloned())
        {
            self.board.logins.renewed(&self.r.cookie, self.safe, &u);
        }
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
        let line = Line { srv: self.srv, peer: &self.peer, user: self.user.as_ref(), body: self.body, gone: &gone };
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
    match first::as_server(|| run::command(srv, &mut sess, &body)) {
        None => bad("The name or password can't be read"),
        Some(o) if get(&o, b"ok").is_some_and(|x| x.truthy()) => Ok(()),
        Some(o) => err(opt_int(&o, "code", 1) as i32, opt_str(&o, "errmsg").unwrap_or("")),
    }
}

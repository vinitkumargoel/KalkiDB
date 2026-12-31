//! Programs of the user that change a file while it is read (doors/s3/lambda.rs), and the command manageFileFunctions, with which an
//! administrator says where they are. A request for a file names one, and gets what that program makes of the file.
//!
//! The server sends requests to an address that somebody has chosen, as it does for events. So the same rules hold: the address has to be
//! a public one, or be named with --fileEventsTo, and each question is signed with a secret. That is not kept: it is made of `salt`, which
//! is, and of a key of the server (events/settings.rs).
use super::events::post::{self, Reply};
use super::events::settings::{SERVER, allowed, make_server_key, server_key};
use super::Files;
use crate::backups::vault::s3::Host;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::{Cx, Server};
use crate::commands::rights::On;
use crate::doors::keys::Changing;
use crate::doors::run;
use crate::types::bson::*;
use aws_lc_rs::hmac;
use std::net::IpAddr;
use std::sync::{Arc, Weak};
use std::time::Duration;

/// {_id: name, url, salt, on} and `server`, if it was given.
const FUNCTIONS: &str = "functions";
const MOST: usize = 100;
/// So long one may take before its answer begins, and between two pieces of it.
const SILENCE: Duration = Duration::from_secs(60);
/// So long one answer may take in all.
const LONGEST: Duration = Duration::from_secs(3600);

pub struct Function {
    name: String,
    url: String,
    salt: String,
    pub on: bool,
    /// How the program reaches this server: http://files.example.com:9000. Empty: by the address from which it is asked.
    pub server: String,
}
impl Function {
    fn read(d: &[u8]) -> Option<Function> {
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        Some(Function { name: opt_str(d, "_id")?.into(), url: text("url"), salt: text("salt"), on: opt_bool(d, "on", false), server: text("server") })
    }
    fn write(&self, o: &mut Vec<u8>) {
        for (k, v) in [("_id", &self.name), ("url", &self.url), ("salt", &self.salt), ("server", &self.server)] {
            if !v.is_empty() {
                o.str(k, v);
            }
        }
        o.bool("on", self.on);
    }
    fn show(&self, o: &mut Vec<u8>) {
        o.str("name", &self.name);
        o.str("arn", &format!("arn:minio:s3-object-lambda::{}:webhook", self.name));
        o.str("url", &self.url);
        if !self.server.is_empty() {
            o.str("server", &self.server);
        }
        o.bool("on", self.on);
    }
    /// None: there is none of this name.
    pub fn find(files: &mut Files, name: &str) -> Res<Option<Function>> {
        Ok(files.find_one(FUNCTIONS, &doc(|o| o.str("_id", name)))?.and_then(|d| Function::read(&d)))
    }
    /// None: the key of the server is gone, as after a restore from a dump.
    fn secret(&self, srv: &Server) -> Option<String> {
        let key = server_key(srv).ok()??;
        Some(hex(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &key), format!("function.{}.{}", self.name, self.salt).as_bytes()).as_ref()))
    }
    /// Asks the program. `question` makes what it is asked, and gets the address of this machine that the program sees.
    pub fn ask(&self, srv: &Server, question: impl FnOnce(Option<IpAddr>) -> Vec<u8>) -> Result<Reply, &'static str> {
        let secret = self.secret(srv).ok_or("What its questions are signed with is lost. An administrator has to renew its secret.")?;
        let line = post::call(&self.url, allowed())?;
        let body = question(line.here());
        line.ask(&secret, &body, SILENCE, LONGEST)
    }
    /// Takes what a command says, and leaves the rest as it is.
    fn set(&mut self, body: &[u8]) -> Res<()> {
        if let Some(u) = opt_str(body, "url") {
            post::check(u, allowed()).map_err(|e| fault(BAD_VALUE, e))?;
            self.url = u.into();
        }
        if let Some(s) = opt_str(body, "server") {
            let s = s.trim_end_matches('/');
            let good = s.len() <= 300 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b":/.-_[]".contains(&c)) && Host::read(s).is_ok_and(|(h, path)| path.is_empty() && h.port != 0);
            if !s.is_empty() && !good {
                return bad("\"server\" is how the program reaches this server's door for files, as http://files.example.com:9000. Without a path.");
            }
            self.server = s.into();
        }
        self.on = opt_bool(body, "on", self.on);
        Ok(())
    }
}
fn is_name(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}
fn all(files: &mut Files) -> Res<Vec<Function>> {
    let r = files.ask(|o| {
        o.str("find", FUNCTIONS);
        o.doc("sort", &doc(|o| o.i32("_id", 1)));
        o.i32("batchSize", 10_000);
        o.bool("singleBatch", true);
    })?;
    Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).filter_map(|d| Function::read(d.v)).collect())
}
fn keep(files: &mut Files, f: &Function) -> Res<()> {
    let one = doc(|o| {
        o.doc("q", &doc(|o| o.str("_id", &f.name)));
        o.doc("u", &doc(|o| f.write(o)));
        o.bool("upsert", true);
    });
    files
        .write(|o| {
            o.str("update", FUNCTIONS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })
        .map(|_| ())
}
fn remove(files: &mut Files, name: &str) -> Res<()> {
    let one = doc(|o| {
        o.doc("q", &doc(|o| o.str("_id", name)));
        o.i32("limit", 1);
    });
    files
        .write(|o| {
            o.str("delete", FUNCTIONS);
            o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
        })
        .map(|_| ())
}

// ---- the command ----

const ACTIONS: [&str; 6] = ["create", "list", "update", "renew", "delete", "test"];

/// The command manageFileFunctions: "list", "create", "update", "renew", "delete" and "test". Only "create" and "renew" tell a secret.
/// It is for administrators alone: whoever sets the address of a program gets the files that are read through it.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("Without a sign-in anyone could have this server send files elsewhere. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageFileFunctions has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    cx.need(On::Cluster, if what == "list" { "serverStatus" } else { "setParameter" })?;
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let Some(srv) = SERVER.get().and_then(Weak::upgrade) else { return bad("This server has no files.") };
    let done = run::as_sender(cx, "manageFileFunctions", |_, _, o| manage(&srv, what, &by, body, o))?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"name" => what != "list" && e.t == STR,
            b"url" | b"server" => matches!(what, "create" | "update") && e.t == STR,
            b"on" => what == "update" && e.t == BOOL,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!("\"{}\" has no place in \"{what}\", or is wrong. A function takes name, url and server, and \"update\" on as well.", String::from_utf8_lossy(e.key)));
        }
    }
    Ok(())
}
fn manage(srv: &Arc<Server>, what: &str, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let mut files = Files::new(srv);
    if what == "list" {
        let all = all(&mut files)?;
        o.raw(ARRAY, b"functions", &V::array(all.iter().map(|f| V::own(DOC, doc(|o| f.show(o))))).b);
        return Ok(());
    }
    let name = opt_str(body, "name").unwrap_or("");
    if !is_name(name) {
        return bad("\"name\" has to be 1 to 64 letters, digits, - and _.");
    }
    let _alone = (what != "test").then(|| Changing::begin("functions of files")).transpose()?;
    let there = Function::find(&mut files, name)?;
    let missing = || fault(NO_SUCH_KEY, "There is no function of this name.");
    let done = match what {
        "create" => {
            if there.is_some() {
                return err(DUP, "There is a function of this name already.");
            }
            if all(&mut files)?.len() >= MOST {
                return bad(format!("There can be {MOST} functions."));
            }
            if opt_str(body, "url").is_none() {
                return bad("\"url\" has to say where the program is.");
            }
            let mut f = Function { name: name.into(), url: String::new(), salt: hex(&random_bytes::<8>()), on: true, server: String::new() };
            f.set(body)?;
            make_server_key(srv)?;
            show_secret(srv, &f, o)?;
            keep(&mut files, &f)?;
            "added"
        }
        "update" => {
            let mut f = there.ok_or_else(missing)?;
            f.set(body)?;
            keep(&mut files, &f)?;
            "changed"
        }
        "renew" => {
            let mut f = there.ok_or_else(missing)?;
            f.salt = hex(&random_bytes::<8>());
            make_server_key(srv)?;
            show_secret(srv, &f, o)?;
            keep(&mut files, &f)?;
            "renewed"
        }
        "test" => {
            // (it is not asked anything: it would look for a file)
            let why = post::call(&there.ok_or_else(missing)?.url, allowed()).err();
            o.bool("reached", why.is_none());
            if let Some(w) = why {
                o.str("why", w);
            }
            return Ok(());
        }
        _ => {
            there.ok_or_else(missing)?;
            remove(&mut files, name)?;
            "removed"
        }
    };
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    report::say('I', "STORAGE", &format!("the function {name}, which changes files as they are read, was {done}{by}"));
    Ok(())
}
fn show_secret(srv: &Server, f: &Function, o: &mut Vec<u8>) -> Res<()> {
    let Some(secret) = f.secret(srv) else { return bad("The key for signing questions is not here yet. Try again.") };
    f.show(o);
    o.str("secret", &secret);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_function_comes_back() {
        let mut f = Function { name: "mask".into(), url: String::new(), salt: "s".into(), on: true, server: String::new() };
        f.set(&doc(|o| {
            o.str("url", "https://example.com/mask");
            o.str("server", "https://files.example.com/");
        }))
        .unwrap();
        let g = Function::read(&doc(|o| f.write(o))).unwrap();
        assert_eq!((&g.name[..], &g.url[..], &g.salt[..], g.on, &g.server[..]), ("mask", "https://example.com/mask", "s", true, "https://files.example.com"));
        let shown = doc(|o| f.show(o));
        assert!(get(&shown, b"salt").is_none() && opt_str(&shown, "arn") == Some("arn:minio:s3-object-lambda::mask:webhook"));
        for (k, v) in [("url", "http://127.0.0.1/"), ("url", "http://169.254.169.254/"), ("server", "files"), ("server", "http://a/b"), ("server", "http://a@b"), ("server", "http://a\r\nb")] {
            assert!(f.set(&doc(|o| o.str(k, v))).is_err(), "{v}");
        }
        assert!(is_name("a-B_1") && !is_name("") && !is_name("a:b") && !is_name(&"a".repeat(65)));
    }
}

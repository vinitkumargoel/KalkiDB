//! What there is to set of a target, where it is kept, and the command manageFileTargets, with which scripts and the dashboard set them.
//! They are kept as the settings of alerts are: in a user of their own, whom nobody can sign in as, as a secret that nobody is shown.
use super::super::rules;
use super::super::sender::{Lane, test_body};
use super::super::{NEWS, STATE, post};
use super::super::settings::{allowed, put_state};
use super::{Is, Note, Sent, lane_of, test};
use crate::base::cluster_part::{Part, part};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::doors::alerts;
use crate::doors::files::{BUCKETS, DB, Files, OBJECTS};
use crate::doors::keys::Changing;
use crate::doors::run;
use crate::doors::web_server::lock;
use crate::types::bson::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

/// The user that keeps them.
pub const KEEPER: &str = "s3.targets";
/// Who changes one, or sets a rule that names one, is alone.
pub(in super::super) const CHANGING: &str = "targets of events";
const MOST: usize = 50;

pub struct Kind {
    /// As in S3's name of a target, which MinIO has, too.
    pub name: &'static str,
    /// What people call it.
    shown: &'static str,
    /// The usual ports, without and with encryption.
    ports: (u16, u16),
    /// What it takes beside a password and "tls": the name, and what it is if nobody says it. None: it has to be said.
    fields: &'static [(&'static str, Option<&'static str>)],
}
const KINDS: [Kind; 5] = [
    Kind { name: "webhook", shown: "Webhook", ports: (0, 0), fields: &[("url", None)] },
    Kind { name: "kafka", shown: "Kafka", ports: (9092, 9092), fields: &[("host", None), ("topic", None), ("user", Some("")), ("mechanism", Some("PLAIN"))] },
    Kind { name: "redis", shown: "Redis", ports: (6379, 6379), fields: &[("host", None), ("key", None), ("format", Some("list")), ("database", Some("0")), ("user", Some(""))] },
    Kind { name: "postgresql", shown: "PostgreSQL", ports: (5432, 5432), fields: &[("host", None), ("database", None), ("table", None), ("format", Some("log")), ("user", None)] },
    Kind { name: "amqp", shown: "RabbitMQ", ports: (5672, 5671), fields: &[("host", None), ("exchange", Some("")), ("routingKey", Some("")), ("vhost", Some("/")), ("user", Some("guest"))] },
];
/// The values that some fields can have.
const CHOICES: [(&str, &str, &[&str]); 3] = [("kafka", "mechanism", &["PLAIN", "SCRAM-SHA-256", "SCRAM-SHA-512"]), ("redis", "format", &["list", "stream", "hash"]), ("postgresql", "format", &["log", "mirror"])];

#[derive(Clone, PartialEq)]
pub(in super::super) struct Target {
    pub(in super::super) name: String,
    /// Its place in KINDS.
    kind: usize,
    /// Off: what comes waits.
    pub(in super::super) on: bool,
    pub(super) tls: bool,
    pub(super) password: String,
    /// What the messages to a web address are signed with.
    pub(in super::super) secret: String,
    fields: BTreeMap<&'static str, String>,
}
/// How programs name a target in S3's own setting.
pub fn arn(name: &str, kind: &str) -> String {
    format!("arn:kalkidb:sqs::{name}:{kind}")
}
/// The name and the kind. MinIO's way to write it is as good. None: it names something else.
pub fn of_arn(arn: &str) -> Option<(&str, &str)> {
    match arn.split(':').collect::<Vec<_>>()[..] {
        ["arn", "kalkidb" | "minio", "sqs", _, name, kind] => Some((name, kind)),
        _ => None,
    }
}
impl Target {
    pub(in super::super) fn kind(&self) -> &'static Kind {
        &KINDS[self.kind]
    }
    pub(in super::super) fn get(&self, field: &str) -> &str {
        self.fields.get(field).map_or("", |f| f)
    }
    /// It is a web address, which gets signed messages.
    pub(in super::super) fn signs(&self) -> bool {
        self.kind().name == "webhook"
    }
    /// It has what is there now, not what has happened.
    pub(in super::super) fn mirrors(&self) -> bool {
        matches!(self.get("format"), "mirror" | "hash")
    }
    /// For the log.
    pub(in super::super) fn shown(&self) -> String {
        format!("the target {} ({})", self.name, self.kind().shown)
    }
    /// The name and the port of each machine.
    pub(super) fn hosts(&self) -> Vec<(String, u16)> {
        let (plain, tls) = self.kind().ports;
        let one = |h: &str| match h.rsplit_once(':') {
            Some((n, p)) if !p.contains(']') => (n.to_string(), p.parse().unwrap_or(0)),
            _ => (h.to_string(), if self.tls { tls } else { plain }),
        };
        self.get("host").split(',').map(str::trim).filter(|h| !h.is_empty()).map(one).collect()
    }
    pub(super) fn host(&self) -> (String, u16) {
        self.hosts().swap_remove(0)
    }
    fn read(d: &[u8]) -> Option<Target> {
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        let kind = KINDS.iter().position(|k| Some(k.name) == opt_str(d, "kind"))?;
        let fields = KINDS[kind].fields.iter().map(|(k, usual)| (*k, opt_str(d, k).or(*usual).unwrap_or("").to_string())).collect();
        Some(Target { name: text("name"), kind, on: opt_bool(d, "on", true), tls: opt_bool(d, "tls", false), password: text("password"), secret: text("secret"), fields })
    }
    /// `all`: with what is secret, to be kept.
    fn write(&self, o: &mut Vec<u8>, all: bool) {
        o.str("name", &self.name);
        o.str("kind", self.kind().name);
        o.bool("on", self.on);
        self.fields.iter().for_each(|(k, v)| o.str(k, v));
        if !self.signs() {
            o.bool("tls", self.tls);
        }
        if all {
            o.str("password", &self.password);
            o.str("secret", &self.secret);
        } else if !self.signs() {
            o.bool("hasPassword", !self.password.is_empty());
        }
    }
    /// Takes what a command says, and leaves the rest as it is.
    fn set(&mut self, d: &[u8]) -> Res<()> {
        let before = (self.tls, self.get("host").to_string(), self.get("user").to_string());
        for e in iter(d) {
            let key = std::str::from_utf8(e.key).unwrap_or("");
            match (key, e.t) {
                ("name" | "kind", STR) => {}
                ("on", BOOL) => self.on = opt_bool(d, "on", true),
                ("tls", BOOL) if !self.signs() => self.tls = opt_bool(d, "tls", false),
                ("password", STR) if !self.signs() => {}
                (_, STR) if self.fields.contains_key(key) => *self.fields.get_mut(key).unwrap() = e.as_str().unwrap_or("").trim().to_string(),
                _ => {
                    let takes: Vec<_> = self.kind().fields.iter().map(|f| f.0).chain(if self.signs() { &[][..] } else { &["password", "tls"] }.iter().copied()).collect();
                    return bad(format!("\"target.{key}\" has no place here, or is wrong. A target of the kind {} takes name, kind, on, {}.", self.kind().name, takes.join(", ")));
                }
            }
        }
        // a password goes only to the server that it was given for
        if before != (self.tls, self.get("host").to_string(), self.get("user").to_string()) {
            self.password.clear();
        }
        self.password = opt_str(d, "password").map_or(std::mem::take(&mut self.password), str::to_string);
        self.wrong().map_or(Ok(()), bad)
    }
    fn wrong(&self) -> Option<String> {
        let kind = self.kind();
        if let Some((k, _)) = kind.fields.iter().find(|(k, usual)| usual.is_none() && self.get(k).is_empty()) {
            return Some(format!("A target of the kind {} needs \"{k}\".", kind.name));
        }
        // (RabbitMQ's names have up to 255 bytes)
        if let Some((k, _)) = self.fields.iter().find(|(k, v)| v.len() > if matches!(**k, "url" | "host") { 2000 } else { 255 } || v.chars().any(char::is_control)) {
            return Some(format!("\"{k}\" is too long, or has signs that can't be in it."));
        }
        if self.password.len() > 1000 || self.password.contains('\0') {
            return Some("The password is too long, or has a NUL byte.".into());
        }
        if let Some((_, k, all)) = CHOICES.iter().find(|(n, k, all)| *n == kind.name && !all.contains(&self.get(k))) {
            return Some(format!("\"{k}\" has to be one of: {}.", all.join(", ")));
        }
        if self.signs() {
            return post::check(self.get("url"), allowed()).err();
        }
        let hosts = self.hosts();
        if hosts.is_empty() || hosts.len() > if kind.name == "kafka" { 20 } else { 1 } {
            return Some(if kind.name == "kafka" { "\"host\" has 1 to 20 brokers, with commas between them." } else { "\"host\" is one machine, as db.example.com or db.example.com:1234." }.into());
        }
        for (name, port) in &hosts {
            let inner = name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
            let fits = inner.map_or(!name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)), |n| n.parse::<std::net::Ipv6Addr>().is_ok());
            if !fits || *port == 0 {
                return Some("\"host\" looks like db.example.com or db.example.com:1234.".into());
            }
            if let Err(why) = post::check_name(name, allowed()) {
                return Some(why);
            }
        }
        let plain = |s: &str, more: &[u8]| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric() || more.contains(&c));
        match kind.name {
            "kafka" if !plain(self.get("topic"), b"._-") || self.get("topic").len() > 249 => Some("The name of a topic has up to 249 letters, digits, dots, dashes and _.".into()),
            "kafka" if self.get("user").is_empty() != self.password.is_empty() => Some("A user needs a password, and a password a user.".into()),
            "redis" if self.get("database").parse::<u16>().is_err() => Some("\"database\" is the number of one, as \"0\".".into()),
            // (it stands in SQL in quotes)
            "postgresql" if self.get("table").split('.').count() > 2 || !self.get("table").split('.').all(|p| plain(p, b"_") && p.len() < 64) => Some("\"table\" is the name of one, as file_events or audit.file_events, of letters, digits and _.".into()),
            "amqp" if self.get("exchange").is_empty() && self.get("routingKey").is_empty() => Some("\"routingKey\" has to name the queue, or \"exchange\" an exchange.".into()),
            _ => None,
        }
    }
}
fn is_name(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

// ---- where they are kept ----

pub(in super::super) fn all(srv: &Server) -> Res<Vec<Target>> {
    let d = alerts::kept(srv, KEEPER)?.unwrap_or(EMPTY.to_vec());
    Ok(get(&d, b"targets").iter().flat_map(|l| l.items()).filter_map(|t| Target::read(t.v)).collect())
}
pub(in super::super) fn find(srv: &Server, name: &str) -> Res<Option<Target>> {
    Ok(all(srv)?.into_iter().find(|t| t.name == name))
}
fn keep(srv: &Server, all: &[Target]) -> Res<()> {
    alerts::keep(srv, KEEPER, &doc(|o| o.raw(ARRAY, b"targets", &V::array(all.iter().map(|t| V::own(DOC, doc(|o| t.write(o, true))))).b)))
}

// ---- the command ----

const ACTIONS: [&str; 6] = ["create", "list", "update", "renew", "delete", "test"];

/// The command manageFileTargets: "list", "create", "update", "renew" (the secret of a webhook), "delete" and "test". No password is ever
/// shown, and a secret only when it is made.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    if !cx.srv.auth {
        return bad("Without a sign-in anyone could have this server send messages. Start it with --auth.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageFileTargets has to be one of: {}.", ACTIONS.join(", ")));
    }
    for e in iter(cx.body).skip(1) {
        let fits = match e.key {
            b"target" => matches!(what, "create" | "update") && e.t == DOC,
            b"name" => matches!(what, "renew" | "delete" | "test") && e.t == STR,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!("\"{}\" has no place in \"{what}\", or is wrong. \"create\" and \"update\" take a document \"target\" with its name, the others \"name\".", String::from_utf8_lossy(e.key)));
        }
    }
    let by = cx.sess.users.first().map_or(String::new(), |u| u.0.clone());
    let body = cx.body;
    let Some(srv) = super::super::settings::SERVER.get().and_then(Weak::upgrade) else { return bad("This server tells nobody of files.") };
    let done = run::as_sender(cx, "manageFileTargets", |_, sess, o| manage(&srv, sess, what, &by, body, o))?;
    o.extend(done);
    Ok(())
}
fn manage(srv: &Arc<Server>, sess: &mut Session, what: &str, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    // (the same as for manageFileEvents: any bucket can send there)
    let need: &[(On, &str)] = if what == "list" { &[(On::Ns(DB, BUCKETS), "find")] } else { &[(On::Db(""), "insert"), (On::Db(""), "update"), (On::Db(""), "remove"), (On::Ns(DB, OBJECTS), "find")] };
    run::with_rights(srv, sess, body, DB, |cx| if need.iter().all(|(on, act)| cx.may(on, act)) { Ok(()) } else { err(UNAUTHORIZED, "Your user may not do this with files.") })?;
    let mut files = Files::new(srv);
    if what == "list" {
        return list(&mut files, o);
    }
    let _alone = (what != "test").then(|| Changing::begin(CHANGING)).transpose()?;
    let mut all = all(srv)?;
    let d = opt_doc(body, "target");
    let Some(name) = opt_str(if matches!(what, "create" | "update") { d } else { body }, "name") else { return bad("The name of the target is missing.") };
    let at = all.iter().position(|t| t.name == name);
    let there = || at.ok_or_else(|| fault(NO_SUCH_KEY, format!("There is no target \"{name}\".")));
    let secret = || hex(&random_bytes::<32>());
    let done = match what {
        "create" => {
            if !is_name(name) {
                return bad("The name of a target has 1 to 64 letters, digits, dashes and _.");
            }
            if at.is_some() {
                return bad(format!("There is a target \"{name}\" already."));
            }
            if all.len() >= MOST {
                return bad(format!("There can be {MOST} targets."));
            }
            let kinds = KINDS.map(|k| k.name).join(", ");
            let kind = opt_str(d, "kind").unwrap_or("");
            // (all of them that MinIO has)
            if ["mysql", "nats", "mqtt", "nsq", "elasticsearch"].contains(&kind) {
                return bad(format!("KalkiDB can't send events to {kind}. A target is one of: {kinds}."));
            }
            let Some(mut t) = Target::read(&doc(|o| {
                o.str("name", name);
                o.str("kind", kind);
            })) else {
                return bad(format!("\"target.kind\" has to be one of: {kinds}."));
            };
            t.set(d)?;
            if t.signs() {
                t.secret = secret();
                o.str("secret", &t.secret);
            }
            o.str("arn", &arn(name, kind));
            all.push(t);
            "added"
        }
        "update" => {
            let t = &mut all[there()?];
            if opt_str(d, "kind").is_some_and(|k| k != t.kind().name) {
                return bad("The kind of a target stays what it is. Make another one.");
            }
            t.set(d)?;
            "changed"
        }
        "renew" => {
            let t = &mut all[there()?];
            if !t.signs() {
                return bad("Only a webhook has a secret.");
            }
            t.secret = secret();
            o.str("secret", &t.secret);
            "renewed"
        }
        "test" => return try_it(&all[there()?], o),
        _ => {
            all.remove(there()?);
            let using = using(&mut files)?.remove(name).unwrap_or_default();
            if !using.is_empty() {
                return bad(format!("The target \"{name}\" is still used by {} {}. Delete the rules there first.", if using.len() == 1 { "the bucket" } else { "the buckets" }, using.join(", ")));
            }
            "removed"
        }
    };
    keep(srv, &all)?;
    if let Some(l) = lock(&STATE).lanes.get_mut(&lane_of(name)) {
        l.renew();
    }
    NEWS.notify_all();
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    report::say('I', "STORAGE", &format!("the target {name} for events of files was {done}{by}"));
    Ok(())
}
/// The buckets that send to each target.
fn using(files: &mut Files) -> Res<BTreeMap<String, Vec<String>>> {
    let r = files.ask(|o| {
        o.str("find", BUCKETS);
        o.doc("filter", &doc(|o| o.doc(rules::FIELD, &doc(|o| o.bool("$exists", true)))));
        o.i32("batchSize", 100_000);
        o.bool("singleBatch", true);
    })?;
    let mut all: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for b in get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()) {
        let bucket = opt_str(b.v, "_id").unwrap_or("");
        for r in rules::of(b.v) {
            let of = all.entry(r.target).or_default();
            if of.last().is_none_or(|b| b != bucket) {
                of.push(bucket.into());
            }
        }
    }
    all.values_mut().for_each(|b| {
        b.sort();
        b.dedup();
    });
    Ok(all)
}
fn list(files: &mut Files, o: &mut Vec<u8>) -> Res<()> {
    let mut using = using(files)?;
    let all = all(&files.srv)?.into_iter().map(|t| {
        let buckets = using.remove(&t.name).unwrap_or_default();
        let how = lock(&STATE).lanes.get(&lane_of(&t.name)).map(Lane::about).unwrap_or_default();
        V::own(
            DOC,
            doc(|o| {
                t.write(o, false);
                o.str("arn", &arn(&t.name, t.kind().name));
                o.raw(ARRAY, b"buckets", &V::array(buckets.iter().map(|b| V::str(b))).b);
                put_state(&how, o);
            }),
        )
    });
    let all: Vec<_> = all.collect();
    o.raw(ARRAY, b"targets", &V::array(all).b);
    Ok(())
}
fn try_it(t: &Target, o: &mut Vec<u8>) -> Res<()> {
    let json = test_body("");
    let why = if t.signs() {
        Sent::of(post::post(t.get("url"), &t.secret, "test", &json, allowed(), &mut None), 1).trouble.map(|w| match w {
            super::Trouble::Down(w) | super::Trouble::Refused(w) => w,
        })
    } else {
        test(t, &Note { file: "test".into(), is: Is::There, order: "0".into(), at: now_ms(), json }, allowed())
    };
    o.bool("told", why.is_none());
    if let Some(w) = why {
        o.str("why", &w);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn made(kind: &str, all: &[(&str, &str)]) -> Res<Target> {
        let d = doc(|o| all.iter().for_each(|(k, v)| o.str(k, v)));
        let mut t = Target::read(&doc(|o| o.str("kind", kind))).unwrap();
        t.set(&d).map(|()| t)
    }
    #[test]
    fn a_target_comes_back() {
        let mut t = made("kafka", &[("host", "a.example:1, b.example"), ("topic", "files"), ("user", "u"), ("password", "p")]).unwrap_or_else(|e| panic!("{}", e.msg));
        assert_eq!(t.hosts(), [("a.example".to_string(), 1), ("b.example".to_string(), 9092)]);
        assert!(Target::read(&doc(|o| t.write(o, true))).unwrap() == t && !String::from_utf8_lossy(&doc(|o| t.write(o, false))).contains("password\0"));
        // the password doesn't go along to another server
        assert!(t.set(&doc(|o| o.str("topic", "other"))).is_ok() && t.password == "p");
        assert!(t.set(&doc(|o| o.str("host", "evil.example"))).is_err() && t.password.is_empty());
    }
    #[test]
    fn what_makes_no_sense_is_refused() {
        let redis = |more: (&str, &str)| made("redis", &[("host", "a.example"), ("key", "k"), more]).is_ok();
        assert!(redis(("format", "stream")) && !redis(("format", "set")) && !redis(("database", "x")) && !redis(("topic", "x")) && !redis(("host", "127.0.0.1")) && !redis(("host", "a.example,b.example")) && !redis(("host", "a:b@c")));
        let table = |t: &str| made("postgresql", &[("host", "a.example"), ("database", "d"), ("user", "u"), ("table", t)]).is_ok();
        assert!(table("a") && table("a.b") && !table("a.b.c") && !table("a\"b") && !table("") && !table("a;b"));
        assert!(made("amqp", &[("host", "a.example")]).is_err());
        assert_eq!(of_arn("arn:minio:sqs:us-east-1:main:kafka"), Some(("main", "kafka")));
        assert_eq!((of_arn(&arn("a", "redis")), of_arn("arn:aws:sqs:us-east-1:1:q")), (Some(("a", "redis")), None));
    }
}

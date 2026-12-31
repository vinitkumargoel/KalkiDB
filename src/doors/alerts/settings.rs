//! What has been set, and the command's work. The settings are kept in the data of the server, so that they outlive a restart and
//! reach the other members of a set: in the customData of a user "s3.alerts" of $external, whom nobody can sign in as. They are the
//! "secret" there, which no command ever shows (storage/people.rs), since they hold passwords and addresses that are secrets.
use super::send;
use super::watch::{self, lock_state};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::keys::{Changing, ask_for_key};
use crate::doors::run;
use crate::storage::people::KEEPS;
use crate::types::bson::*;

/// The user that keeps the settings.
pub const KEEPER: &str = "s3.alerts";
const MOST_CHANNELS: usize = 10;
const MOST_TO: usize = 20;

/// What is looked at: its name, whether it is on at the start, and its number with the least and most it may be (0, 0: it has none).
pub(super) const RULES: [(&str, bool, i64, i64, i64); 6] =
    [("disk", true, 90, 1, 100), ("backup", true, 60, 1, 10_080), ("member", true, 1, 0, 1_440), ("connections", true, 90, 1, 100), ("files", true, 0, 0, 0), ("certificate", true, 14, 1, 365)];

#[derive(Clone, Copy)]
pub(super) struct Rule {
    pub(super) on: bool,
    pub(super) value: i64,
}
#[derive(Clone)]
pub(super) struct Config {
    pub(super) rules: [Rule; RULES.len()],
    /// An alert that lasts is sent again after so many hours. 0: once.
    pub(super) repeat_hours: i64,
    /// Is told when it is over.
    pub(super) resolved: bool,
    pub(super) channels: Vec<Channel>,
}
impl Default for Config {
    fn default() -> Config {
        Config { rules: std::array::from_fn(|i| Rule { on: RULES[i].1, value: RULES[i].2 }), repeat_hours: 24, resolved: true, channels: vec![] }
    }
}
/// A place that is told.
#[derive(Clone, Default)]
pub(super) struct Channel {
    pub(super) id: String,
    /// "email", "slack" or "webhook".
    pub(super) kind: String,
    pub(super) name: String,
    pub(super) on: bool,
    /// Of Slack and of a webhook.
    pub(super) url: String,
    /// What a webhook's messages are signed with.
    pub(super) secret: String,
    pub(super) host: String,
    pub(super) port: u16,
    /// "starttls", "tls" or "none".
    pub(super) security: String,
    pub(super) user: String,
    pub(super) password: String,
    pub(super) from: String,
    pub(super) to: Vec<String>,
}
impl Channel {
    fn read(d: &[u8]) -> Channel {
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        Channel {
            id: text("id"),
            kind: text("kind"),
            name: text("name"),
            on: opt_bool(d, "on", true),
            url: text("url"),
            secret: text("secret"),
            host: text("host"),
            port: opt_int(d, "port", 0).clamp(0, 65535) as u16,
            security: text("security"),
            user: text("user"),
            password: text("password"),
            from: text("from"),
            to: get(d, b"to").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str().map(str::to_string)).collect(),
        }
    }
    /// `all`: with what is secret, to be kept. Otherwise as it is shown.
    fn write(&self, o: &mut Vec<u8>, all: bool) {
        for (k, v) in [("id", &self.id), ("kind", &self.kind), ("name", &self.name)] {
            o.str(k, v);
        }
        o.bool("on", self.on);
        match &self.kind[..] {
            "email" => {
                o.str("host", &self.host);
                o.i32("port", self.port.into());
                o.str("security", &self.security);
                o.str("user", &self.user);
                o.str("from", &self.from);
                o.raw(ARRAY, b"to", &V::array(self.to.iter().map(|t| V::str(t))).b);
                if all {
                    o.str("password", &self.password);
                } else {
                    o.bool("hasPassword", !self.password.is_empty());
                }
            }
            kind => {
                if all || kind == "webhook" {
                    o.str("url", &self.url);
                } else {
                    // the path of an address of Slack is all that it takes to write there
                    o.str("urlStart", &send::start_of(&self.url));
                }
                if all {
                    o.str("secret", &self.secret);
                }
            }
        }
    }
}
impl Config {
    fn read(d: &[u8]) -> Config {
        let mut c = Config::default();
        let rules = opt_doc(d, "rules");
        for (i, r) in RULES.iter().enumerate() {
            let one = opt_doc(rules, r.0);
            c.rules[i].on = opt_bool(one, "on", r.1);
            c.rules[i].value = opt_int(one, "value", r.2);
        }
        c.repeat_hours = opt_int(d, "repeatHours", 24);
        c.resolved = opt_bool(d, "resolved", true);
        c.channels = get(d, b"channels").iter().flat_map(|a| a.items()).map(|e| Channel::read(e.v)).collect();
        c
    }
    fn write(&self, o: &mut Vec<u8>, all: bool) {
        let rules = doc(|o| {
            for (r, set) in RULES.iter().zip(&self.rules) {
                o.doc(
                    r.0,
                    &doc(|o| {
                        o.bool("on", set.on);
                        if r.4 > 0 {
                            o.i64("value", set.value);
                        }
                    }),
                );
            }
        });
        o.doc("rules", &rules);
        o.i64("repeatHours", self.repeat_hours);
        o.bool("resolved", self.resolved);
        let channels = self.channels.iter().map(|c| V::own(DOC, doc(|o| c.write(o, all))));
        o.raw(ARRAY, b"channels", &V::array(channels).b);
    }
    fn set_rules(&mut self, body: &[u8]) -> Res<()> {
        for e in iter(opt_doc(body, "rules")) {
            let Some(i) = RULES.iter().position(|r| r.0.as_bytes() == e.key) else { return bad(format!("There is no alert \"{}\".", String::from_utf8_lossy(e.key))) };
            let (name, _, _, least, most) = RULES[i];
            if e.t != DOC || iter(e.v).any(|f| !(f.key == b"on" && f.t == BOOL || f.key == b"value" && f.is_num() && most > 0)) {
                return bad(format!("\"rules.{name}\" takes \"on\"{}.", if most > 0 { " and \"value\"" } else { "" }));
            }
            self.rules[i].on = opt_bool(e.v, "on", self.rules[i].on);
            let value = opt_int(e.v, "value", self.rules[i].value);
            if most > 0 && !(least..=most).contains(&value) {
                return bad(format!("\"rules.{name}.value\" has to be from {least} to {most}."));
            }
            self.rules[i].value = value;
        }
        let hours = opt_int(body, "repeatHours", self.repeat_hours);
        if !(0..=720).contains(&hours) {
            return bad("\"repeatHours\" has to be from 0 to 720.");
        }
        self.repeat_hours = hours;
        self.resolved = opt_bool(body, "resolved", self.resolved);
        Ok(())
    }
}

/// The settings as they are now, and whether someone has set any.
pub(super) fn load(srv: &Server) -> Res<Config> {
    Ok(kept(srv, KEEPER)?.map_or_else(Config::default, |d| Config::read(&d)))
}
/// A document that such a user keeps. None: there is none yet.
pub(in crate::doors) fn kept(srv: &Server, keeper: &str) -> Res<Option<Vec<u8>>> {
    let cat = srv.db.catalog()?;
    Ok(cat.users.iter().find(|u| u.name == keeper && u.db == "$external").and_then(|u| {
        let text = opt_str(get(&u.custom, KEEPS.field.as_bytes())?.v, KEEPS.secret)?;
        unhex(text)
    }))
}
fn unhex(s: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| (c as char).to_digit(16);
    let d: Vec<u8> = s.as_bytes().chunks(2).map(|p| Some((digit(p[0])? * 16 + digit(*p.get(1)?)?) as u8)).collect::<Option<_>>()?;
    (validate_sent(&d).is_ok_and(|x| x.len() == d.len())).then_some(d)
}
/// Has this user keep a document.
pub(in crate::doors) fn keep(srv: &Server, keeper: &str, all: &[u8]) -> Res<()> {
    let there = srv.db.catalog()?.users.iter().any(|u| u.name == keeper && u.db == "$external");
    let body = doc(|o| {
        o.str(if there { "updateUser" } else { "createUser" }, keeper);
        if !there {
            o.raw(ARRAY, b"roles", EMPTY);
        }
        let keeps = doc(|o| o.str(KEEPS.secret, &hex(all)));
        o.doc("customData", &doc(|o| o.doc(KEEPS.field, &keeps)));
        o.str("$db", "$external");
    });
    let mut sess = run::own_session(srv);
    ask_for_key(srv, &mut sess, &body).map(|_| ())
}

pub(super) fn manage(srv: &Server, what: &str, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    if what == "get" {
        load(srv)?.write(o, false);
        watch::put_status(o);
        return Ok(());
    }
    if what == "test" {
        let c = load(srv)?;
        let channel = find(&c, opt_str(body, "id").unwrap_or(""))?;
        let message = send::Message::test(watch::server_name(srv), by);
        let sent = send::send(&channel, &message);
        lock_state().note(&channel.id, &sent);
        o.bool("sent", sent.is_ok());
        if let Err(why) = sent {
            o.str("error", &why);
        }
        return Ok(());
    }
    // (each change reads all settings and writes them)
    let _alone = Changing::begin("alerts")?;
    let mut c = load(srv)?;
    let done = match what {
        "setRules" => {
            c.set_rules(body)?;
            "what is looked at was changed"
        }
        "setChannel" => {
            let d = opt_doc(body, "channel");
            let (channel, secret) = changed(&c, d)?;
            o.str("id", &channel.id);
            if let Some(s) = secret {
                o.str("secret", &s);
            }
            match c.channels.iter_mut().find(|x| x.id == channel.id) {
                Some(x) => *x = channel,
                None => c.channels.push(channel),
            }
            "a place that is told was set"
        }
        _ => {
            let id = find(&c, opt_str(body, "id").unwrap_or(""))?.id;
            c.channels.retain(|x| x.id != id);
            "a place that is told was removed"
        }
    };
    keep(srv, KEEPER, &doc(|o| c.write(o, true)))?;
    watch::wake();
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    say('I', "CONTROL", &format!("alerts: {done}{by}"));
    Ok(())
}
fn find(c: &Config, id: &str) -> Res<Channel> {
    c.channels.iter().find(|x| x.id == id).cloned().ok_or_else(|| fault(NO_SUCH_KEY, "There is no channel with this id."))
}
/// The channel as it is after what `d` says, and the signing secret if it is new, which is shown only now.
fn changed(c: &Config, d: &[u8]) -> Res<(Channel, Option<String>)> {
    for e in iter(d) {
        let fits = match e.key {
            b"id" | b"kind" | b"name" | b"url" | b"host" | b"security" | b"user" | b"password" | b"from" => e.t == STR,
            b"on" | b"renew" => e.t == BOOL,
            b"port" => e.is_num(),
            b"to" => e.t == ARRAY && iter(e.v).all(|x| x.t == STR),
            _ => false,
        };
        if !fits {
            return bad(format!("\"channel.{}\" has no place here, or is wrong.", String::from_utf8_lossy(e.key)));
        }
    }
    let id = opt_str(d, "id").unwrap_or("");
    let mut x = if id.is_empty() {
        if c.channels.len() >= MOST_CHANNELS {
            return bad(format!("There can be {MOST_CHANNELS} channels."));
        }
        let kind = opt_str(d, "kind").unwrap_or("");
        if !matches!(kind, "email" | "slack" | "webhook") {
            return bad("\"channel.kind\" has to be email, slack or webhook.");
        }
        Channel { id: hex(&random_bytes::<6>()), kind: kind.into(), on: true, security: "starttls".into(), ..Channel::default() }
    } else {
        let x = find(c, id)?;
        if opt_str(d, "kind").is_some_and(|k| k != x.kind) {
            return bad("The kind of a channel stays what it is. Delete it and make another one.");
        }
        x
    };
    let before = (x.host.clone(), x.port, x.security.clone(), x.user.clone());
    let text = |k: &str, old: String| opt_str(d, k).map_or(old, |s| s.trim().to_string());
    x.name = text("name", x.name);
    x.on = opt_bool(d, "on", x.on);
    if x.name.chars().count() > 60 || x.name.chars().any(char::is_control) {
        return bad("The name has at most 60 characters.");
    }
    let mut secret = None;
    if x.kind == "email" {
        x.host = text("host", x.host);
        x.security = text("security", x.security);
        x.port = match opt_int(d, "port", x.port.into()) {
            0 => match &x.security[..] {
                "tls" => 465,
                "none" => 25,
                _ => 587,
            },
            p @ 1..=65535 => p as u16,
            _ => return bad("A port is from 1 to 65535."),
        };
        x.user = text("user", x.user);
        x.from = text("from", x.from);
        if let Some(to) = get(d, b"to") {
            x.to = to.items().filter_map(|e| e.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
        // a password goes only to the server that it was given for
        if before != (x.host.clone(), x.port, x.security.clone(), x.user.clone()) {
            x.password.clear();
        }
        x.password = opt_str(d, "password").map_or(x.password, str::to_string);
        if x.user.is_empty() {
            x.password.clear();
        }
        send::check_host(&x.host).map_err(|e| fault(BAD_VALUE, e))?;
        if !matches!(&x.security[..], "starttls" | "tls" | "none") {
            return bad("\"channel.security\" has to be starttls, tls or none.");
        }
        if x.to.is_empty() || x.to.len() > MOST_TO {
            return bad(format!("An email channel needs 1 to {MOST_TO} addresses to send to."));
        }
        if let Some(a) = x.to.iter().chain([&x.from]).find(|a| !send::is_mail(a)) {
            return bad(format!("\"{a}\" is no email address."));
        }
        if x.user.len() > 320 || x.password.len() > 1000 || x.user.chars().chain(x.password.chars()).any(char::is_control) {
            return bad("The user or password is too long, or has signs that can't be in one.");
        }
    } else {
        if let Some(u) = opt_str(d, "url").map(str::trim).filter(|u| !u.is_empty()) {
            x.url = u.into();
        }
        send::check_url(&x.url).map_err(|e| fault(BAD_VALUE, e))?;
        if x.kind == "webhook" && (x.secret.is_empty() || opt_bool(d, "renew", false)) {
            x.secret = hex(&random_bytes::<32>());
            secret = Some(x.secret.clone());
        }
    }
    if x.name.is_empty() {
        x.name = match &x.kind[..] {
            "email" => "Email",
            "slack" => "Slack",
            _ => "Webhook",
        }
        .into();
    }
    Ok((x, secret))
}

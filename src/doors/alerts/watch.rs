//! One thread that looks every half minute, remembers what is wrong, and tells the channels. What it remembers is lost with a
//! restart: what is still wrong then is told once more.
use super::checks::{self, Looked};
use super::send::{self, Message};
use super::settings::{self, Channel, Config};
use crate::base::clock::{iso, now_ms};
use crate::base::report::say;
use crate::base::sys;
use crate::commands::cmd::Server;
use crate::doors::run;
use crate::types::bson::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const HISTORY: usize = 50;

struct Active {
    rule: &'static str,
    title: String,
    text: String,
    since: i64,
    /// Since when it has not been found any more.
    gone: Option<i64>,
    /// Told, or being told, at this moment.
    raised: Option<i64>,
    /// Channels that still have to get it, and those that have.
    waiting: BTreeSet<String>,
    told: BTreeSet<String>,
}
struct Event {
    at: i64,
    over: bool,
    title: String,
    text: String,
}
/// How sending to a channel went the last time.
#[derive(Default, Clone)]
struct Went {
    sent: Option<i64>,
    failed: Option<(i64, String)>,
    /// Not before then is it tried again.
    rest: Option<Instant>,
}
pub(super) struct State {
    active: BTreeMap<String, Active>,
    history: VecDeque<Event>,
    channels: BTreeMap<String, Went>,
    /// What is over and has to be said: the channel, the message.
    over: VecDeque<(String, Message)>,
    woken: bool,
}
static STATE: Mutex<State> = Mutex::new(State { active: BTreeMap::new(), history: VecDeque::new(), channels: BTreeMap::new(), over: VecDeque::new(), woken: false });
static WAKE: Condvar = Condvar::new();

pub(super) fn lock_state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(PoisonError::into_inner)
}
/// The settings have changed.
pub(super) fn wake() {
    let mut s = lock_state();
    s.woken = true;
    s.channels.values_mut().for_each(|c| c.rest = None);
    WAKE.notify_all();
}
impl State {
    pub(super) fn note(&mut self, channel: &str, sent: &Result<(), String>) {
        let w = self.channels.entry(channel.into()).or_default();
        match sent {
            Ok(()) => (w.sent, w.failed, w.rest) = (Some(now_ms()), None, None),
            Err(why) => w.failed = Some((now_ms(), why.clone())),
        }
    }
    fn happened(&mut self, over: bool, title: &str, text: &str) {
        self.history.push_front(Event { at: now_ms(), over, title: title.into(), text: text.into() });
        self.history.truncate(HISTORY);
    }
    /// Takes in what a look has found.
    fn take(&mut self, l: Looked, c: &Config, server: &str, minute: i64) {
        let now = now_ms();
        let mut there = BTreeSet::new();
        for f in l.found {
            there.insert(f.key.clone());
            let a = self.active.entry(f.key).or_insert_with(|| Active { rule: f.rule, title: String::new(), text: String::new(), since: now, gone: None, raised: None, waiting: BTreeSet::new(), told: BTreeSet::new() });
            (a.title, a.text, a.gone) = (f.title, f.text, None);
            let due = match a.raised {
                None => now - a.since >= f.after,
                Some(at) => c.repeat_hours > 0 && now - at >= c.repeat_hours * 3_600_000,
            };
            if due {
                let first = a.raised.is_none();
                a.raised = Some(now);
                a.waiting = c.channels.iter().filter(|x| x.on).map(|x| x.id.clone()).collect();
                if first {
                    let (title, text) = (a.title.clone(), a.text.clone());
                    say('W', "CONTROL", &format!("alert: {title}. {text}"));
                    self.happened(false, &title, &text);
                }
            }
        }
        // another member tells of members now: what this one had is not over, only no longer its business
        if l.not_ours {
            self.active.retain(|_, a| a.rule != "member");
        }
        let gone: Vec<String> = self.active.iter().filter(|(k, a)| l.seen.contains(&a.rule) && !there.contains(*k)).map(|(k, _)| k.clone()).collect();
        for key in gone {
            let Some(a) = self.active.get_mut(&key) else { continue };
            let switched_off = !settings::RULES.iter().zip(&c.rules).any(|(r, set)| r.0 == a.rule && set.on);
            // what comes and goes at the edge is not told each time: it has to stay away for two minutes
            let since = *a.gone.get_or_insert(now);
            if a.raised.is_some() && !switched_off && now - since < 2 * minute {
                continue;
            }
            let Some(a) = self.active.remove(&key) else { continue };
            if a.raised.is_none() || switched_off {
                continue;
            }
            say('I', "CONTROL", &format!("alert over: {}", a.title));
            self.happened(true, &a.title, &a.text);
            if c.resolved {
                for id in a.told {
                    let message =
                        Message { server: server.into(), alert: a.rule.into(), state: "resolved", title: format!("Over: {}", a.title), text: format!("No longer so, since {}. It was: {}", iso(now), a.text), at: now };
                    self.over.push_back((id, message));
                }
            }
        }
        while self.over.len() > 100 {
            self.over.pop_front();
        }
    }
    /// The next message to send, if a channel is ready for one.
    fn next(&mut self, c: &Config, server: &str) -> Option<(Channel, Message, Option<String>)> {
        let ready = |s: &BTreeMap<String, Went>, id: &str| s.get(id).and_then(|w| w.rest).is_none_or(|t| t <= Instant::now());
        let channel = |id: &str| c.channels.iter().find(|x| x.id == id && x.on);
        let known: BTreeSet<&str> = c.channels.iter().map(|x| &x.id[..]).collect();
        self.channels.retain(|k, _| known.contains(&k[..]));
        self.over.retain(|(id, _)| channel(id).is_some());
        for (key, a) in &mut self.active {
            a.waiting.retain(|id| channel(id).is_some());
            if let Some(id) = a.waiting.iter().find(|id| ready(&self.channels, id)) {
                let message = Message { server: server.into(), alert: a.rule.into(), state: "firing", title: a.title.clone(), text: a.text.clone(), at: a.since };
                return Some((channel(id)?.clone(), message, Some(key.clone())));
            }
        }
        let i = self.over.iter().position(|(id, _)| ready(&self.channels, id))?;
        let (id, message) = self.over.remove(i)?;
        Some((channel(&id)?.clone(), message, None))
    }
}

/// How this server is known to others, for the messages.
pub(super) fn server_name(srv: &Server) -> String {
    let body = doc(|o| {
        o.i32("hello", 1);
        o.str("$db", "admin");
    });
    // (only a member of a set says who it is)
    let me = srv.repl.as_ref().and_then(|_| run::ask(srv, &mut run::own_session(srv), &body).ok()).and_then(|h| opt_str(&h, "me").map(str::to_string));
    me.unwrap_or_else(|| format!("{}:{}", sys::host_name(), srv.port))
}

/// The check, the wait for the next try, and the length of a minute. Tests make them short.
fn pace() -> (Duration, Duration, i64) {
    if cfg!(debug_assertions) && std::env::var_os("KALKIDB_ALERTS_HURRY").is_some() { (Duration::from_millis(200), Duration::from_secs(1), 1000) } else { (Duration::from_secs(30), Duration::from_secs(300), 60_000) }
}
pub(super) fn start(srv: &Arc<Server>) {
    if !srv.auth {
        return;
    }
    let srv = srv.clone();
    if let Err(e) = std::thread::Builder::new().name("alerts".into()).stack_size(4 << 20).spawn(move || run(&srv)) {
        say('W', "CONTROL", &format!("no alerts will be sent before a restart: {e}"));
    }
}
fn run(srv: &Arc<Server>) {
    let (every, again, minute) = pace();
    let mut sess = run::own_session(srv);
    let mut looked: Option<Instant> = None;
    while !srv.quit.load(Acquire) {
        {
            let mut s = lock_state();
            // soon after the start, then each half minute, and at once when the settings have changed
            let rest = looked.map_or(Duration::ZERO, |t| every.saturating_sub(t.elapsed()));
            if !s.woken && !rest.is_zero() {
                s = WAKE.wait_timeout(s, rest.min(Duration::from_secs(1))).unwrap_or_else(PoisonError::into_inner).0;
            }
            if !std::mem::take(&mut s.woken) && looked.is_some_and(|t| t.elapsed() < every) {
                continue;
            }
        }
        looked = Some(Instant::now());
        let Ok(c) = settings::load(srv) else { continue };
        // nobody to tell: nothing is looked at, and a channel that is added learns of all that is wrong
        if c.channels.iter().all(|x| !x.on) {
            let mut s = lock_state();
            s.active.clear();
            s.over.clear();
            continue;
        }
        let l = checks::look(srv, &mut sess, &c, minute);
        let server = server_name(srv);
        lock_state().take(l, &c, &server, minute);
        while !srv.quit.load(Acquire) {
            let Some((channel, message, key)) = lock_state().next(&c, &server) else { break };
            let sent = send::send(&channel, &message);
            let mut s = lock_state();
            s.note(&channel.id, &sent);
            if let Err(why) = &sent {
                say('W', "CONTROL", &format!("alert not sent to {}: {why}", channel.name));
                s.channels.entry(channel.id.clone()).or_default().rest = Some(Instant::now() + again);
                if key.is_none() {
                    s.over.push_back((channel.id.clone(), message));
                }
            } else if let Some(a) = key.and_then(|k| s.active.get_mut(&k)) {
                a.waiting.remove(&channel.id);
                a.told.insert(channel.id.clone());
            }
        }
    }
}

/// What is wrong now, what has happened, and how sending went, for "get".
pub(super) fn put_status(o: &mut Vec<u8>) {
    let s = lock_state();
    let active = s.active.values().filter(|a| a.raised.is_some()).map(|a| {
        V::own(
            DOC,
            doc(|o| {
                o.str("alert", a.rule);
                o.str("title", &a.title);
                o.str("message", &a.text);
                o.date("since", a.since);
            }),
        )
    });
    o.raw(ARRAY, b"active", &V::array(active).b);
    let history = s.history.iter().map(|e| {
        V::own(
            DOC,
            doc(|o| {
                o.date("at", e.at);
                o.bool("over", e.over);
                o.str("title", &e.title);
                o.str("message", &e.text);
            }),
        )
    });
    o.raw(ARRAY, b"history", &V::array(history).b);
    let sends = doc(|o| {
        for (id, w) in &s.channels {
            o.doc(
                id,
                &doc(|o| {
                    if let Some(t) = w.sent {
                        o.date("sent", t);
                    }
                    if let Some((at, why)) = &w.failed {
                        o.date("failed", *at);
                        o.str("error", why);
                    }
                }),
            );
        }
    });
    o.doc("sends", &sends);
}

//! What can be wrong. Each look says what is wrong now, and which of the rules it could look at: what it couldn't keeps its alerts.
use super::settings::{Config, RULES};
use crate::base::clock::now_ms;
use crate::base::sys;
use crate::commands::cmd::{Server, Session};
use crate::doors::files::drives::summary;
use crate::doors::run;
use crate::storage::spread::How;
use crate::types::bson::*;
use std::path::Path;
use std::sync::atomic::Ordering::*;

pub(super) struct Found {
    /// The rule, and what of it: "member:db2:27017".
    pub(super) key: String,
    pub(super) rule: &'static str,
    pub(super) title: String,
    pub(super) text: String,
    /// So long it has to be so before anyone is told, in milliseconds.
    pub(super) after: i64,
}
pub(super) struct Looked {
    pub(super) found: Vec<Found>,
    /// Rules that have been looked at.
    pub(super) seen: Vec<&'static str>,
    /// Another member of the set tells of members.
    pub(super) not_ours: bool,
}

fn ask(srv: &Server, sess: &mut Session, command: &str) -> Option<Vec<u8>> {
    let body = doc(|o| {
        o.i32(command, 1);
        o.str("$db", "admin");
    });
    run::ask(srv, sess, &body).ok()
}
fn gb(b: u64) -> String {
    if b < 1_000_000_000 { format!("{} MB", b / 1_000_000) } else { format!("{:.1} GB", b as f64 / 1e9) }
}

/// `minute`: how long a minute is, which tests make short.
pub(super) fn look(srv: &Server, sess: &mut Session, c: &Config, minute: i64) -> Looked {
    let mut l = Looked { found: vec![], seen: vec![], not_ours: false };
    for (i, rule) in RULES.iter().map(|r| r.0).enumerate() {
        let set = c.rules[i];
        if !set.on {
            // (what is switched off has no alerts)
            l.seen.push(rule);
            continue;
        }
        let looked = match rule {
            "disk" => disk(srv, set.value, &mut l.found),
            "backup" => backup(srv, set.value, minute, &mut l.found),
            "member" => member(srv, sess, set.value, minute, &mut l),
            "connections" => connections(srv, sess, set.value, minute, &mut l.found),
            "files" => files(srv, &mut l.found),
            _ => certificate(srv, set.value, &mut l.found),
        };
        if looked {
            l.seen.push(rule);
        }
    }
    l
}
fn disk(srv: &Server, percent: i64, all: &mut Vec<Found>) -> bool {
    let Some((total, _, free)) = sys::disk(Path::new(&srv.db.dir)).filter(|d| d.0 > 0) else { return false };
    let used = 100 * total.saturating_sub(free) as u128 / total as u128;
    if used >= percent as u128 {
        all.push(Found {
            key: "disk".into(),
            rule: "disk",
            title: "The disk is filling up".into(),
            text: format!("The disk with the data is {used}% full: {} of {} are free. Writes stop when it is full.", gb(free), gb(total)),
            after: 0,
        });
    }
    true
}
fn backup(srv: &Server, behind: i64, minute: i64, all: &mut Vec<Found>) -> bool {
    let Some(s) = srv.saving.get() else { return true };
    let d = s.shown();
    let state = opt_str(&d, "state").unwrap_or("");
    let message = opt_str(&d, "message").unwrap_or("");
    let late = opt_int(&d, "secondsBehind", 0) * 1000;
    let failing = state == "failing";
    if failing || state == "ok" && late > behind * minute {
        let why = if failing {
            format!("The backup is failing{}{message}", if message.is_empty() { "." } else { ": " })
        } else {
            format!("The backup is {} minutes behind.{}{message}", late / minute, if message.is_empty() { "" } else { " " })
        };
        all.push(Found { key: "backup".into(), rule: "backup", title: if failing { "The backup is failing".into() } else { "The backup is behind".into() }, text: why, after: 0 });
    }
    true
}
/// Of a set, the primary tells. Without one, the first member that this one can reach, which is the same for all that reach each other.
fn member(srv: &Server, sess: &mut Session, minutes: i64, minute: i64, l: &mut Looked) -> bool {
    if srv.repl.is_none() {
        return true;
    }
    let Some(status) = ask(srv, sess, "replSetGetStatus") else { return false };
    let members: Vec<&[u8]> = get(&status, b"members").iter().flat_map(|a| a.items()).map(|e| e.v).collect();
    let is_self = |m: &[u8]| opt_bool(m, "self", false);
    let healthy = |m: &[u8]| is_self(m) || get(m, b"health").is_some_and(|h| h.truthy());
    let primary = members.iter().find(|m| healthy(m) && opt_str(m, "stateStr") == Some("PRIMARY"));
    let tells = match primary {
        Some(p) => is_self(p),
        None => members.iter().find(|m| healthy(m)).is_some_and(|m| is_self(m)),
    };
    if !tells {
        // what this one has had is dropped without a word (watch.rs)
        l.not_ours = true;
        return false;
    }
    let after = minutes * minute;
    if primary.is_none() {
        l.found.push(Found { key: "member:primary".into(), rule: "member", title: "The replica set has no primary".into(), text: "No member of the replica set is primary, so nothing can be written.".into(), after });
    }
    for m in members.iter().filter(|m| !healthy(m)) {
        let name = opt_str(m, "name").unwrap_or("");
        l.found.push(Found { key: format!("member:{name}"), rule: "member", title: format!("Member {name} is down"), text: format!("The member {name} of the replica set can't be reached."), after });
    }
    true
}
fn connections(srv: &Server, sess: &mut Session, percent: i64, minute: i64, all: &mut Vec<Found>) -> bool {
    let Some(status) = ask(srv, sess, "serverStatus") else { return false };
    let c = opt_doc(&status, "connections");
    let (open, free) = (opt_int(c, "current", 0), opt_int(c, "available", 0));
    let most = open + free;
    if most > 0 && open * 100 >= most * percent {
        all.push(Found {
            key: "connections".into(),
            rule: "connections",
            title: "Connections are near the limit".into(),
            text: format!("{open} of {most} allowed connections are open. New ones are refused at the limit."),
            after: minute,
        });
    }
    true
}
fn files(srv: &Server, all: &mut Vec<Found>) -> bool {
    let n = srv.db.blobs.usage().damaged;
    if n > 0 {
        all.push(Found {
            key: "files".into(),
            rule: "files",
            title: "Stored files are damaged".into(),
            text: format!("{n} pieces of stored files don't match their checksums. The page Buckets says which files."),
            after: 0,
        });
    }
    if let Some(s) = srv.db.blobs.shown_drives() {
        for d in s.drives.iter().filter(|d| !d.leaves && d.how != How::Good) {
            let text = format!("The drive {} can't be used: {}. {}.", d.place, d.why, summary(&s).1);
            all.push(Found { key: format!("files:drive:{:x}", d.id), rule: "files", title: "A drive with stored files is missing".into(), text, after: 0 });
        }
    }
    true
}
fn certificate(srv: &Server, days: i64, all: &mut Vec<Found>) -> bool {
    let Some((name, end)) = srv.tls.as_ref().map(|t| t.about()) else { return true };
    let left = (end - now_ms()).div_euclid(86_400_000);
    if left < days && !srv.quit.load(Acquire) {
        let text = if end <= now_ms() { format!("The certificate of the server ({name}) has ended. Clients that check it can't connect.") } else { format!("The certificate of the server ({name}) ends in {left} days.") };
        all.push(Found { key: "certificate".into(), rule: "certificate", title: "The certificate is ending".into(), text, after: 0 });
    }
    true
}

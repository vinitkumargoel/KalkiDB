//! The commands of a request: which ones there are, and running them within the time of the key.
use super::apps::App;
use super::places::{CURSORS, GRACE, Places};
use super::replies::{BAD, LIMIT, No};
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{Server, Session};
use crate::commands::transactions::most_sessions;
use crate::doors::run;
use crate::doors::web_server::{Peer, Request, Visit};
use crate::types::bson::*;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// What there is a door for. The rest manages the server or its users, or needs a connection that stays.
pub(super) const COMMANDS: &[&str] = &[
    "find",
    "getMore",
    "killCursors",
    "aggregate",
    "count",
    "distinct",
    "explain",
    "insert",
    "update",
    "delete",
    "findAndModify",
    "bulkWrite",
    "commitTransaction",
    "abortTransaction",
    "endSessions",
    "listCollections",
    "listIndexes",
    "create",
    "collMod",
    "drop",
    "renameCollection",
    "createIndexes",
    "dropIndexes",
    "dbStats",
    "ping",
];
/// What explain may be asked about.
const EXPLAINED: &[&str] = &["find", "aggregate", "count", "distinct", "update", "delete", "findAndModify"];

/// Is there a door for this command?
pub(super) fn check(srv: &Server, d: &[u8]) -> Result<(), No> {
    let name = name_of(d);
    if name.starts_with('$') || name.is_empty() {
        return Err(No::bad(format!("There is no command in this. There are: {}.", COMMANDS.join(", "))));
    }
    let within = || iter(d).next().filter(|e| e.t == DOC).and_then(|e| iter(e.v).next()).is_none_or(|e| EXPLAINED.iter().any(|k| k.as_bytes() == e.key));
    if !COMMANDS.contains(&name) || name == "explain" && !within() {
        let shown: String = name.chars().filter(|c| !c.is_control()).take(60).collect();
        return Err(No::new("403 Forbidden", UNAUTHORIZED, format!("\"{shown}\" is no command that can be used over HTTP. In BSON, the command has to be the first field. There are: {}.", COMMANDS.join(", "))));
    }
    if opt_str(d, "$db").is_none() {
        return Err(No::new(BAD, 40571, "Name the database in the field \"$db\"."));
    }
    if srv.repl.is_none() && get(d, b"autocommit").is_some() {
        return Err(no_transactions());
    }
    Ok(())
}
pub(super) fn no_transactions() -> No {
    No::new(BAD, ILLEGAL_OPERATION, "This server has no transactions. They need a replica set, if only of this one server: start it with --replSet. docs/docker.md says how.")
}
/// The name of a command.
pub(super) fn name_of(d: &[u8]) -> &str {
    iter(d).next().map_or("", |e| std::str::from_utf8(e.key).unwrap_or(""))
}
/// A command from JSON, whose fields may come in any order: many languages sort them. Its name is moved to the front, so that all
/// that follows sees the same command.
pub(super) fn in_order(d: &[u8], among: &[&str]) -> Result<Vec<u8>, No> {
    // findAndModify has an "update" and aggregate an "explain" of their own
    let names: Vec<El> = iter(d).filter(|e| among.iter().any(|n| n.as_bytes() == e.key) && !(e.key == b"update" && e.t != STR || e.key == b"explain" && e.t != DOC)).collect();
    let first = match (&names[..], iter(d).next()) {
        ([], _) => return Ok(d.into()),
        ([e, ..], Some(f)) if e.key == f.key => e,
        ([e], _) => e,
        (all, _) => {
            return Err(No::bad(format!("It is not clear which of these is the command: {}. Send one, best as the first field.", all.iter().map(|e| String::from_utf8_lossy(e.key)).collect::<Vec<_>>().join(", "))));
        }
    };
    let v = if first.key == b"explain" { V::own(DOC, in_order(first.v, EXPLAINED)?) } else { V::new(first.t, first.v) };
    Ok(doc(|o| {
        o.raw(v.t, first.key, &v.b);
        iter(d).filter(|e| e.key != first.key).for_each(|e| o.el(&e));
    }))
}

// ---- running them ----

/// A request of a program whose key is right.
pub(super) struct Caller<'a> {
    pub places: &'a Places,
    pub srv: &'a Server,
    pub app: &'a App,
    pub r: &'a Request,
    /// Where its connection comes from, and where the program is.
    pub peer: &'a Peer,
    /// Whether it still waits for the answer.
    pub there: &'a dyn Fn() -> bool,
    pub visit: &'a Visit,
}
/// Runs commands one after another, as one connection would, until the time of the key is over.
pub(super) struct Runner<'a> {
    c: &'a Caller<'a>,
    sess: Session,
    until: Instant,
    /// The cursors that its commands have read from and left open.
    left: Vec<i64>,
    /// The session of the door that its transaction has.
    pub own: Option<[u8; 16]>,
}
impl<'a> Runner<'a> {
    pub fn new(c: &'a Caller<'a>) -> Runner<'a> {
        let sess = run::session(c.srv, &format!("KalkiDB HTTP {}", c.app.key.label), c.peer, Some(&c.app.key.known()));
        c.visit.tell_gone(&sess.gone);
        Runner { c, sess, until: Instant::now() + Duration::from_secs(c.app.seconds() as u64), left: vec![], own: None }
    }
    /// The key may have been stopped or replaced since it was shown: a body can take its time, and so can the commands before this one.
    fn may(&self) -> Result<(), No> {
        let (c, k) = (self.c, &self.c.app.key);
        let Ok(cat) = c.srv.db.catalog() else { return Ok(()) };
        if k.now(&cat).is_some_and(|k| k.barred(&cat, c.peer.client, c.peer.server).is_none()) {
            return Ok(());
        }
        Err(No::new("403 Forbidden", UNAUTHORIZED, "This key has been stopped, replaced or changed, or has expired, since the request began."))
    }
    /// What these gave won't arrive, so nobody may go on behind it as if it had.
    pub fn end_cursors(&mut self) {
        let all = std::mem::take(&mut self.left);
        if !all.is_empty() {
            self.finish(&doc(|o| {
                o.str("killCursors", "$cmd.aggregate");
                o.raw(ARRAY, b"cursors", &V::array(all.into_iter().map(V::i64)).b);
                o.str("$db", "admin");
            }));
        }
    }
    /// The milliseconds that are left of it.
    pub fn left(&self) -> i64 {
        self.until.saturating_duration_since(Instant::now()).as_millis() as i64
    }
    /// Has the time of the key begin now.
    pub fn restart(&mut self) {
        self.until = Instant::now() + Duration::from_secs(self.c.app.seconds() as u64);
    }
    /// The reply to a command that `check` has passed.
    pub fn run(&mut self, body: &[u8]) -> Result<Vec<u8>, No> {
        let late = || No::new(BAD, TIMEOUT, "The command took too long, or the server can't read it.");
        let left = self.left();
        if left == 0 {
            return Err(late());
        }
        self.may()?;
        let (places, a) = (self.c.places, self.c.app);
        if get(body, b"txnNumber").is_some()
            && let Some(id) = get(body, b"lsid").filter(|l| l.t == DOC).and_then(|l| get(l.v, b"id"))
            && name_of(body) != "abortTransaction"
            && self.own.is_none()
            && !places.names(a, id.v, most_sessions())
        {
            return Err(No::new(LIMIT, TOO_MANY_LOGICAL_SESSIONS, "This key has used too many sessions in the last half hour. Use a session again once its transaction is over."));
        }
        let old = (name_of(body) == "getMore").then(|| opt_int(body, "getMore", 0));
        old.iter().for_each(|id| places.cursor_wanted(a, *id));
        let was = work::mine();
        let o = self.hurry(body, left);
        let more = work::mine() - was + if old.is_none() { body.len() as isize } else { 0 };
        old.iter().for_each(|id| places.cursor_left(a, *id));
        // (once it has ended, `cursor_opened` finds out when it matters)
        if let Some(id) = o.as_ref().and_then(|o| get(get(o, b"cursor")?.v, b"id")?.as_i64()).filter(|i| *i != 0) {
            self.left.push(id);
            self.keep(body, id, more)?;
        }
        o.ok_or_else(late)
    }
    /// Counts the cursor that a command has left open, and ends those that are too many.
    fn keep(&mut self, body: &[u8], id: i64, more: isize) -> Result<(), No> {
        // (what wrote something can't be refused any more, nor what began a transaction)
        let may = !matches!(name_of(body), "getMore" | "bulkWrite") && get(body, b"startTransaction").is_none();
        let end = self.c.places.cursor_opened(self.c.srv, self.c.app, id, more, may);
        if end.is_empty() {
            return Ok(());
        }
        let refused = end.contains(&id);
        self.finish(&doc(|o| {
            o.str("killCursors", "$cmd.aggregate"); // (which collection it names makes no difference)
            o.raw(ARRAY, b"cursors", &V::array(end.into_iter().map(V::i64)).b);
            o.str("$db", opt_str(body, "$db").unwrap_or("admin"));
        }));
        if refused {
            return Err(No::new(LIMIT, SHUTDOWN_IN_PROGRESS, format!("This key has as many open cursors as it may, {CURSORS}, or they hold too much, and all are in use. Try again, or close some with killCursors.")));
        }
        Ok(())
    }
    fn hurry(&mut self, body: &[u8], most: i64) -> Option<Vec<u8>> {
        let (srv, until) = (self.c.srv, self.until.max(Instant::now()) + GRACE);
        let body = limited(srv, most, body);
        let wanted = || (self.c.there)() && !srv.quit.load(Acquire) && Instant::now() < until;
        run::counted(srv, |stats| run::command_while(srv, &mut self.sess, stats, &body, &wanted))
    }
    /// Runs what has to be done also when nobody waits any more: a transaction that failed must not keep its locks.
    pub fn finish(&mut self, end: &[u8]) {
        self.sess.gone = Default::default();
        run::command(self.c.srv, &mut self.sess, end);
    }
}
/// The command as it will run: within so many milliseconds.
fn limited(srv: &Server, most: i64, body: &[u8]) -> Vec<u8> {
    // a cursor goes by the time of the command that opened it
    let time = (name_of(body) != "getMore").then(|| match get(body, b"maxTimeMS") {
        // (null means the same as none, which would be no limit)
        Some(e) if !e.is_num() && !e.is_nullish() => V { t: e.t, b: e.v.into() },
        Some(e) if e.as_f64() > 0.0 && e.as_f64() <= most as f64 => V { t: e.t, b: e.v.into() },
        _ => V::i64(most),
    });
    // a number that only lets a write be repeated means nothing to a server that can't tell, and is no reason to refuse it
    let once = srv.repl.is_none() && get(body, b"autocommit").is_none();
    doc(|o| {
        iter(body).for_each(|e| match e.key {
            b"maxTimeMS" if time.is_some() => {}
            b"txnNumber" if once => {}
            // JSON has one kind of number
            b"txnNumber" if e.t == I32 || e.t == DOUBLE && e.as_f64().fract() == 0.0 => o.i64("txnNumber", e.as_i64().unwrap_or(0)),
            // the time of the whole set is not for programs to say, nor that a cursor stays for ever
            b"$clusterTime" | b"noCursorTimeout" => {}
            _ => o.el(&e),
        });
        if let Some(t) = &time {
            o.raw(t.t, b"maxTimeMS", &t.b);
        }
    })
}

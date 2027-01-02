//! One command from the message to its reply, step by step: look it up, let it in, carry it out, answer, count.
use crate::{sharding::router, sharding::shard};
use crate::base::{waits, work};
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::base::events::{self, Event};
use crate::base::lock::Mutex;
use crate::commands::{check, history, state};
use crate::commands::cmd::count;
use crate::commands::cmd::aggregate::may_see;
use crate::commands::cmd::args::not_stable;
use crate::commands::cmd::connection::Session;
use crate::commands::cmd::context::{Cx, by_uuid, shown};
use crate::commands::cmd::instance::{Listed, OpInfo, Server};
use crate::commands::cmd::reply::{self, write_error};
use crate::commands::failpoint::{self, Halt};
use crate::commands::status::Stats;
use crate::commands::table::{self, ADMIN, Command, ENDS_WITH_CLIENT, NO_DISK, Need, QUIET, STABLE, URGENT, UUID_FIRST};
use crate::engine::exec::{self, Run};
use crate::language::expr;
use crate::network::news::News;
use crate::commands::owed::Owed;
use crate::sharding::mesh;
use crate::storage::log::in_term;
use crate::storage::store::USED;
use crate::storage::txn;
use crate::types::bson::*;
use std::cell::OnceCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::time::{Duration, Instant};
/// Documents and keys a command may look at on a network thread.
pub(super) const BUDGET: i64 = 5000;
/// A command as it came in.
pub(super) struct Sent<'a> {
    pub(super) body: &'a [u8],
    /// Lists of documents beside it, by the names of the fields that they stand for.
    pub(super) seqs: &'a [(&'a str, &'a [u8])],
    /// This is a thread of the pool, where it may take its time.
    pub(super) pooled: bool,
    /// It came as MongoDB's present kind of message.
    pub(super) strict: bool,
    /// It has waited, and may do so until then.
    pub(super) until: Option<Instant>,
}
/// Runs a command into the reply document being built.
pub(super) fn run(srv: &Server, sess: &mut Session, stats: &Stats, sent: &Sent, o: &mut Vec<u8>) -> Ran {
    let mark = o.len();
    let refuse = |e: Err, o: &mut Vec<u8>| {
        o.truncate(mark);
        write_error(&e, o);
        Ran::Done(0)
    };
    if let Err(e) = may_name_by_id(srv, sess, stats, sent) {
        return refuse(e, o);
    }
    let clean = match cleaned(srv, sess, sent.body) {
        Ok(c) => c,
        Err(e) => return refuse(e, o),
    };
    let body = clean.as_deref().unwrap_or(sent.body);
    let asked = match Asked::of(body, sent.strict) {
        Ok(a) => a,
        Err(e) => return refuse(e, o),
    };
    // who asks what a command does doesn't want it done
    if get(body, b"help").is_some_and(|h| h.t == BOOL && h.truthy()) {
        let name = asked.command.name;
        o.str("help", &format!("help for: {name} {}", crate::commands::server::help(name)));
        o.f64("ok", 1.0);
        return Ran::Done(0);
    }
    work::urgent(asked.is_urgent(body));
    let test = failpoint::any();
    if !sent.pooled && asked.belongs_in_pool(test, sess) {
        return Ran::Moves;
    }
    if let Err(e) = asked.has_its_database(body) {
        return refuse(e, o);
    }
    // what a fail point leaves of the lists, if one cuts them
    let cut = OnceCell::new();
    let mut cx = Cx::new(srv, sess, stats, body, sent.seqs, asked.db, (asked.command, asked.command.name), asked.arg, Run::default(), sent.until);
    let mut turn = Turn::begin(&mut cx, sent.pooled, test, mark);
    let r = turn.carry_out(&mut cx, &cut, o);
    let r = turn.leave(&mut cx, r);
    // its reply would not wait for the other members
    debug_assert!(cx.writes() || work::changes() == turn.changes, "{} has written, but its row in the table of commands does not say so", cx.name);
    let end = match r {
        Err(e) if e.code == OFFLOAD => return Ran::Moves,
        Err(e) if e.code == LATER => {
            waits::over();
            let news = match (cx.wait.again, cx.name) {
                (Some(t), _) => News::At(t),
                (_, "hello" | "isMaster") => News::Set,
                _ => cx.wait.news.take().map_or(News::Any, News::Of),
            };
            return Ran::Waits(cx.wait.until.unwrap(), news);
        }
        Err(e) => End::Failed(reply::failed(&turn, &mut cx, e, o)),
        Ok(()) => reply::succeeded(&turn, &mut cx, o),
    };
    count::note(&turn, &mut cx, end.error(), o.len() - mark);
    history::note(&cx, end.error(), &o[mark..]);
    waits::over();
    tell_waiting(&cx);
    if cx.fault.close || matches!(turn.halt, Halt::After(_)) {
        return Ran::Closes;
    }
    match reply::owes(&turn, &mut cx, &end) {
        Ok(owes) => reply::finish(&turn, &mut cx, owes, o),
        Err(e) => refuse(e, o),
    }
}
/// Commands that take a collection's id in place of its name.
const BY_ID: &[&[u8]] = &[b"find", b"count", b"distinct", b"listIndexes"];
/// Whoever asks by an id learns from the answer whether there is such a collection. That takes a right of its own, asked for before
/// anything is looked up.
fn may_name_by_id(srv: &Server, sess: &mut Session, stats: &Stats, sent: &Sent) -> Res<()> {
    if !srv.auth || !iter(sent.body).next().is_some_and(|e| by_uuid(&e) && BY_ID.contains(&e.key)) {
        return Ok(());
    }
    let asked = Asked::of(sent.body, sent.strict)?;
    let mut cx = Cx::new(srv, sess, stats, sent.body, sent.seqs, asked.db, (asked.command, asked.command.name), asked.arg, Run::default(), sent.until);
    cx.allowed(Need::Cluster("useUUID"))
}
/// The command without what is as good as not there, and with a name for the collection that it gives by its id. None: it is fine as
/// it is. An option without a value is one that was not given, whatever kind of nothing a driver sends.
fn cleaned(srv: &Server, sess: &Session, body: &[u8]) -> Res<Option<Vec<u8>>> {
    let clean = as_given(srv, body)?;
    Ok(owned(srv, sess, clean.as_deref().unwrap_or(body)).or(clean))
}
/// At a router: the command with its user's name on the session. All that it leads to at the shards carries the session on as it is here,
/// and there each user of the router would otherwise be the same.
fn owned(srv: &Server, sess: &Session, body: &[u8]) -> Option<Vec<u8>> {
    if !srv.auth || !router::on() {
        return None;
    }
    let s = get(body, b"lsid").filter(|s| s.t == DOC && get(s.v, b"uid").is_none_or(|u| u.is_nullish()))?;
    let s = doc(|o| {
        iter(s.v).filter(|e| e.key != b"uid").for_each(|e| o.el(&e));
        o.bin("uid", 0, &txn::user_of(&sess.users));
    });
    Some(doc(|o| iter(body).for_each(|e| if e.key == b"lsid" { o.doc("lsid", &s) } else { o.el(&e) })))
}
fn as_given(srv: &Server, body: &[u8]) -> Res<Option<Vec<u8>>> {
    if iter(body).next().is_some_and(|e| by_uuid(&e)) {
        let b = no_undefined(body);
        return match iter(body).next().filter(|e| BY_ID.contains(&e.key)) {
            Some(e) => named_by(srv, &b, &e, opt_str(body, "$db").unwrap_or("")).map(Some),
            None => Ok(Some(b)),
        };
    }
    Ok(iter(body).any(|e| e.t == UNDEF || e.key == b"timeseries").then(|| no_undefined(body)))
}
/// Which command it is, and for which database.
struct Asked<'a> {
    command: &'static Command,
    /// The name that the client used, which may be an older one.
    alias: &'a str,
    /// The first field, which is named like the command.
    arg: El<'a>,
    db: &'a str,
}
impl<'a> Asked<'a> {
    fn of(body: &'a [u8], strict: bool) -> Res<Asked<'a>> {
        let none = |name: &str| err(COMMAND_NOT_FOUND, if router::on() { format!("no such cmd: {name}") } else { format!("no such command: '{name}'") });
        let Some(arg) = iter(body).next() else { return none("") };
        let alias = std::str::from_utf8(arg.key).unwrap_or("?");
        let named = get(body, b"$db");
        // the old message has no such field
        if strict && named.is_none() {
            return err(IDL_FAILED_TO_PARSE, format!("BSON field '{alias}.$db' is missing but a required field"));
        }
        if let Some(e) = &named {
            check::db_name(alias, e)?;
        }
        let db = match &named {
            None => "admin",
            Some(e) => e.as_str().map_or_else(|| err(INVALID_NAMESPACE, format!("Invalid database name: '{}'", e.str_bytes().iter().take(80).copied().collect::<Vec<u8>>().escape_ascii())), Ok)?,
        };
        // a dot here would name another database's collections, past the rights check
        if !crate::storage::store::valid_db(db) {
            let end = (0..=db.len().min(80)).rev().find(|&i| db.is_char_boundary(i)).unwrap();
            return err(INVALID_NAMESPACE, format!("Invalid database name: '{}'", &db[..end]));
        }
        let Some(command) = table::find(alias) else {
            events::note(Event::UnknownCommand, 1);
            return none(alias);
        };
        Ok(Asked { command, alias, arg, db })
    }
    /// Is it one that somebody needs to find out why all others wait?
    fn is_urgent(&self, body: &[u8]) -> bool {
        match self.command.name {
            "aggregate" => self.db == "admin" && get(body, b"pipeline").and_then(|p| iter(p.v).next()).is_some_and(|s| s.t == DOC && get(s.v, b"$currentOp").is_some()),
            "getMore" => self.db == "admin" && opt_str(body, "collection") == Some("$cmd.aggregate"), // the rest of its list
            _ => self.command.has(URGENT),
        }
    }
    /// Would it hold up the other clients of a network thread?
    fn belongs_in_pool(&self, test: bool, sess: &Session) -> bool {
        // while the disk holds up a network thread, whatever changes something would do so too
        let stuck = work::STUCK.load(Relaxed) && !self.command.has(NO_DISK);
        // a command that a fail point meets may have to sleep, and batches that follow each other take long
        self.command.pooled || test || stuck || sess.exhaust && self.command.name == "getMore"
    }
    /// Some commands are for the admin database only.
    fn has_its_database(&self, body: &[u8]) -> Res<()> {
        if self.db == "admin" || !self.command.has(ADMIN) {
            return Ok(());
        }
        if opt_bool(body, "apiStrict", false) && opt_str(body, "apiVersion") == Some("1") && !self.command.has(STABLE) {
            return Err(not_stable(self.command, self.alias));
        }
        let name = self.command.name;
        if barred(self.command, body) {
            return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Cannot run '{name}' in a multi-document transaction."));
        }
        err(UNAUTHORIZED, format!("{name} may only be run against the admin database."))
    }
}
/// How a command belongs to its session.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Numbered {
    No,
    /// A write that may be sent again.
    Retryable,
    /// A statement of a transaction, or its end.
    InTxn,
}
/// How it ended.
pub(super) enum End {
    Failed(Err),
    /// The reply is complete, but tells that the write concern was not met.
    Unmet,
    Done,
}
impl End {
    fn error(&self) -> Option<&Err> {
        if let End::Failed(e) = self { Some(e) } else { None }
    }
}
/// What dispatch has to remember while a command runs.
pub(super) struct Turn<'a> {
    pub(super) pooled: bool,
    /// Some fail point is on.
    test: bool,
    /// Where its reply begins.
    pub(super) mark: usize,
    pub(super) part: Part,
    pub(super) numbered: Numbered,
    /// Its writes go to the log that the members of a set share.
    pub(super) replicated: bool,
    /// The set has other members.
    pub(super) several: bool,
    /// How far that log went.
    pub(super) wrote: u64,
    /// How many changes in it are this thread's.
    pub(super) changes: u32,
    /// This server's data has been given up: nothing more is written.
    pub(super) gone: bool,
    halt: Halt,
    /// Its place in the list of running commands.
    listed: Option<Listed<'a>>,
    pub(super) clock: count::Clock,
}
impl<'a> Turn<'a> {
    /// Sets the clocks and limits of a command that begins.
    fn begin(cx: &mut Cx<'a>, pooled: bool, test: bool, mark: usize) -> Turn<'a> {
        let srv = cx.srv;
        cx.run.writes.unchecked = matches!(cx.name, "aggregate" | "mapReduce") && opt_bool(cx.body, "bypassDocumentValidation", false);
        let clock = count::Clock::start(cx, pooled);
        let listed = if pooled {
            Some(enlist(cx, clock.before))
        } else {
            cx.run.limits.budget = work::share(BUDGET);
            None
        };
        USED.with_borrow_mut(|u| *u = None);
        let part = cluster_part::part();
        if part == Part::Router {
            mesh::listen();
        }
        exec::begin(&mut cx.run, cx.body);
        let replicated = srv.db.log.replicated();
        expr::set_cluster_time(if replicated { srv.db.log.ts.load(Acquire) } else { 0 });
        expr::set_in_txn(false);
        let several = replicated && srv.repl.as_ref().is_some_and(|r| r.several());
        let wrote = if replicated { srv.db.log.written() } else { 0 };
        // (a server in no set may have transactions of its own)
        let number = if replicated || part == Part::Router || get(cx.body, b"autocommit").is_some() { get(cx.body, b"txnNumber") } else { None };
        let numbered = match number {
            Some(_) if get(cx.body, b"autocommit").is_some() => Numbered::InTxn,
            Some(_) if replicated => Numbered::Retryable,
            _ => Numbered::No,
        };
        Turn { pooled, test, mark, part, numbered, replicated, several, wrote, changes: work::changes(), gone: srv.db.log.gone(), halt: Halt::No, listed, clock }
    }
    /// Has the command pass all that it must, and runs it.
    fn carry_out(&mut self, cx: &mut Cx<'a>, cut: &'a OnceCell<Vec<(&'a str, &'a [u8])>>, o: &mut Vec<u8>) -> Res<()> {
        cx.versioned()?;
        cx.allowed(cx.command.need())?;
        if self.test && !cx.waited() {
            failpoint::command(cx)?;
        }
        cx.common()?;
        let term = get(cx.body, b"_term").and_then(|t| t.as_i64()).filter(|_| cx.srv.repl.is_some());
        if term.is_some_and(|t| cx.srv.repl.as_ref().is_some_and(|r| r.term() != t)) {
            return err(NOT_PRIMARY, "this was decided in another term");
        }
        // It may have been on its way for long, and what was decided instead is not to be undone
        if self.part == Part::Shard
            && let Some(op) = opt_str(cx.body, "_op")
        {
            shard::going(cx.srv, op)?;
        }
        let _noted = match opt_str(cx.body, "_note").filter(|_| self.part == Part::Shard) {
            Some(id) => Some(cx.srv.cluster().shard.noted(cx.srv, id)?),
            None => None,
        };
        // What these read they store again. (an update asks of each document that it changes)
        if cx.writes() && matches!(cx.name, "aggregate" | "mapReduce" | "cloneCollectionAsCapped" | "convertToCapped") {
            work::be_careful();
        }
        if self.part != Part::Router {
            cx.takes_buckets()?;
        }
        if get(cx.body, b"autocommit").is_some() {
            cx.sound()?;
        }
        if self.part == Part::Shard {
            shard::enter(cx)?;
        }
        if self.replicated || self.numbered == Numbered::InTxn && self.part != Part::Router {
            cx.member().map_err(|e| cx.unsigned(e))?;
        }
        state::start(cx)?;
        if cx.command.has(UUID_FIRST) && cx.arg.t == STR {
            if cx.name == "aggregate" && get(cx.body, b"collectionUUID").is_some() {
                may_see(cx)?;
            }
            cx.ns().and_then(|ns| cx.meant("collectionUUID", &ns))?;
        }
        if self.test {
            self.halt = failpoint::write(cx.name, cx.body, cx.seqs, |i| cx.held.as_ref().is_some_and(|h| h.done(cx.stmt(i)).is_some()));
            match self.halt {
                Halt::Fails(code) => return cx.halted(code, o),
                Halt::After(0) => return Ok(()),
                Halt::After(n) => cx.seqs = cut.get_or_init(|| failpoint::cut(cx.seqs, n)),
                Halt::No => {}
            }
        }
        match self.part {
            Part::None | Part::Config => {}
            Part::Router => return router::answer(cx, cx.command.run, o, self.mark),
            Part::Shard => shard::entered(cx)?,
        }
        // from here on a pipeline is read to be carried out, wherever it stands: in the command, in a view or within another
        expr::set_in_txn(self.numbered == Numbered::InTxn);
        loop {
            // a collection that was dropped or renamed in between is looked up again
            let r = match term {
                Some(t) => in_term(t as u32, || (cx.command.run)(cx, o)),
                None => (cx.command.run)(cx, o),
            };
            match r {
                Err(e) if e.code == MOVED => o.truncate(self.mark),
                r => return r,
            }
        }
    }
    /// Gives back what the command held: its limits, the shard's versions, its place in the list, and its session.
    fn leave(&mut self, cx: &mut Cx, r: Res<()>) -> Res<()> {
        // a limit met where no error could be returned: what was found so far is not the answer
        let r = r.and_then(|_| work::check());
        work::end();
        let r = if self.part == Part::Shard {
            // (nothing of it has been told yet, and a member that only follows has changed nothing: the router may ask again)
            let first = cx.name != "getMore" && !cx.srv.db.log.can_write();
            let r = r.and_then(|_| shard::still(shard::route().as_deref(), first));
            drop(shard::leave());
            r.map_err(|e| shard::explained(cx, e))
        } else {
            r
        };
        self.listed = None;
        if let Some(h) = cx.held.take() {
            let moved = matches!(&r, Err(e) if matches!(e.code, OFFLOAD | LATER));
            // a document that belongs on another shard now has not been changed here, and of a view that is not all here nothing has
            // been read: the router goes on from there
            let why = r.as_ref().err().map(|e| e.code).or(cx.write.failed.then_some(1)).filter(|c| !matches!(*c, WOULD_CHANGE_OWNING_SHARD | COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD));
            h.leave(cx.name, why, moved);
        }
        r
    }
}
/// Puts a command where currentOp finds it and killOp can end it.
pub(super) fn enlist<'a>(cx: &mut Cx<'a>, before: Duration) -> Listed<'a> {
    let (srv, killed) = (cx.srv, Arc::new(AtomicBool::new(false)));
    cx.run.limits.killed = Some(killed.clone());
    cx.run.limits.gone = (cx.command.has(ENDS_WITH_CLIENT) || cx.name == "mapReduce" && get(opt_doc(cx.body, "out"), b"inline").is_some()).then(|| cx.sess.gone.clone());
    let whole = if matches!(cx.name, "aggregate" | "currentOp") { "$cmd.aggregate" } else { "$cmd" };
    let coll = if cx.name == "getMore" { opt_str(cx.body, "collection") } else { cx.arg.as_str().filter(|_| cx.name != "drop") };
    srv.ops.enlist(|id| OpInfo {
        id,
        conn: cx.sess.id,
        who: cx.sess.who.clone(),
        users: cx.sess.users.clone(),
        start: Instant::now().checked_sub(before).unwrap_or_else(Instant::now),
        kind: cx.command.kind(),
        ns: format!("{}.{}", cx.db, coll.unwrap_or(whole)),
        command: shown(cx.command, cx.body),
        killed,
        cursor_killed: AtomicBool::new(false),
        waits: waits::show(),
        cursor: Mutex::default(),
    })
}
/// Whoever waits for news looks again after a command that may have changed something.
fn tell_waiting(cx: &Cx) {
    let command = cx.command;
    if command.is_retryable() || command.ends_txn() || matches!(cx.name, "aggregate" | "mapReduce") && cx.writes() {
        cx.srv.wrote();
    } else if !command.has(QUIET) {
        cx.srv.ring();
    }
}
pub enum Outcome {
    /// The reply is written; it may leave once the log is on disk up to here.
    Done(u64),
    /// Needs a pool thread. Nothing was changed or written.
    Offload,
    /// The reply is written like that of Done, but is large and has yet to be compressed in this way.
    Packs(u64, u8),
    /// The reply is written, but waits until other members have the write.
    Owes(u64, Box<Owed>),
    /// Has nothing to say yet: run it again when there is such news, or at this time at the latest.
    Later(Instant, News),
    Close,
}
pub(super) enum Ran {
    Done(u64),
    Owes(u64, Box<Owed>),
    Moves,
    Waits(Instant, News),
    /// The connection ends without an answer.
    Closes,
}
/// A command with null for each option that is `undefined`.
fn no_undefined(body: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    for e in iter(body) {
        match (e.t, e.key) {
            (UNDEF, k) => o.raw(NULL, k, &[]),
            (DOC, b"timeseries") => o.raw(DOC, e.key, &no_undefined(e.v)),
            _ => o.el(&e),
        }
    }
    o.end(at);
    o
}
/// The command with the name of the collection in place of its id.
fn named_by(srv: &Server, body: &[u8], id: &El, db: &str) -> Res<Vec<u8>> {
    let all = srv.db.catalog()?;
    let Some(name) = all.colls.values().find(|c| c.uuid == id.v[5..]).and_then(|c| c.ns.split_once('.')).filter(|n| n.0 == db) else { return err(NS_NOT_FOUND, "Unable to resolve uuid") };
    Ok(doc(|o| {
        o.str(&String::from_utf8_lossy(id.key), name.1);
        iter(body).skip(1).for_each(|e| o.el(&e));
    }))
}
/// Is this a statement of a transaction, with a command that none can hold?
fn barred(command: &Command, body: &[u8]) -> bool {
    get(body, b"autocommit").is_some_and(|a| a.t == BOOL && !a.truthy()) && get(body, b"txnNumber").is_some_and(|n| n.t == I64) && !command.runs_in_txn()
}

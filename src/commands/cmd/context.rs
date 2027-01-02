//! One command on its way through: what the client sent, what it has found out so far, and how to get at its fields.
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::base::work;
use crate::commands::admin;
use crate::commands::cmd::connection::Session;
use crate::commands::cmd::instance::Server;
use crate::commands::failpoint::Failure;
use crate::commands::session::Concern;
use crate::commands::status::Stats;
use crate::commands::table::{self, Command, SECRET, WRITES};
use crate::engine::exec::{Cursor, Query, Run, find_any, find_coll};
use crate::language::{expr, meta};
use crate::language::query::{self, M};
use crate::network::news::Watch;
use crate::commands::rights::{Acts, Place};
use crate::scripts::program;
use crate::sharding::shard;
use crate::storage::mvcc::View;
use crate::storage::options::Options;
use crate::storage::store::Coll;
use crate::storage::txn::Held;
use crate::types::show;
use crate::types::bson::*;
use std::sync::Arc;
use std::time::{Duration, Instant};
pub const MAX_WRITES: usize = 100_000;
/// One command on its way through.
pub struct Cx<'a> {
    pub srv: &'a Server,
    pub sess: &'a mut Session,
    pub body: &'a [u8],
    pub seqs: &'a [(&'a str, &'a [u8])],
    pub db: &'a str,
    /// Its row in the table of commands.
    pub command: &'static Command,
    /// Its name there, whichever of its names the client used.
    pub name: &'a str,
    pub arg: El<'a>,
    pub run: Run,
    /// What the profiler is told, where that differs from the message.
    pub record: Record,
    pub stats: &'a Stats,
    /// The session of a retryable write or transaction.
    pub held: Option<Held>,
    /// The rights that it was asked for, for its cursor.
    pub(super) needs: Vec<(Place, Acts)>,
    /// What serverStatus counts of its options.
    pub(super) asks: Asks,
    /// What a fail point does to it.
    pub fault: Failure,
    /// A getMore of a change stream.
    pub(super) streaming: bool,
    /// What it has read and changed.
    pub tally: Tally,
    pub write: WriteState,
    pub reply: Reply,
    pub wait: Wait,
    /// What this thread's memory was when it began: whatever comes on top is its cursor's in the end.
    pub(super) began_with: isize,
}
/// What a command has read and changed so far, for its reply and for the counters.
#[derive(Default)]
pub struct Tally {
    /// Documents in the reply.
    pub nret: i64,
    /// Documents inserted, matched by updates, and deleted.
    pub did: [i64; 3],
    /// Documents that updates changed.
    pub nmod: i64,
    /// Is a cursor left open?
    pub open: bool,
    /// Statements of a write command, or documents to insert.
    pub parts: u64,
}
/// How a write is getting on, and what it waits for before it answers.
#[derive(Default)]
pub struct WriteState {
    /// The primary did its writes, and waited for the others.
    pub(super) afar: bool,
    /// What the command waits for before it answers.
    pub concern: Option<Concern>,
    /// Some statement of a write failed, though the command did not.
    pub failed: bool,
    /// Statements that had been carried out before.
    pub(in crate::commands) retried: Vec<i32>,
    /// The command's stmtIds, once they are needed.
    pub(super) stmts: std::cell::OnceCell<Vec<Option<i32>>>,
}
/// What a handler says of the reply it has written.
#[derive(Default)]
pub struct Reply {
    /// It may leave once the log is on disk up to here.
    pub lsn: u64,
    /// The reply is complete, with its "ok".
    pub(super) ok: bool,
}
/// How long a command may wait for news, and for which.
#[derive(Default)]
pub struct Wait {
    /// The command may wait for news until then; None: this is its first run.
    pub until: Option<Instant>,
    /// What it waits for, when that is known.
    pub(super) news: Option<Watch>,
    /// When it is to look again, whatever happens meanwhile.
    pub again: Option<Instant>,
}
/// What the profiler, the list of slow commands and errors say of a command besides what its message does.
#[derive(Default)]
pub struct Record {
    pub ns: Option<String>,
    pub command: Option<Vec<u8>>,
    /// The cursor's id, and the command that opened it.
    pub cursor: (i64, Option<Vec<u8>>),
    /// What has been told of the statements so far, as keys, documents, and the counts of did and nmod.
    pub told: Option<[i64; 6]>,
}
#[derive(Default)]
pub(super) struct Asks {
    /// Version 1 of the API.
    pub(super) api: bool,
    /// The options of a transaction: 1 for any statement, 2 for the first one.
    pub(super) txn: u8,
    /// The readConcern, if it has one.
    pub(super) concern: Option<usize>,
}
#[derive(Clone)]
pub enum Docs<'a> {
    Seq(&'a [u8]),
    Array(Iter<'a>),
}
impl<'a> Iterator for Docs<'a> {
    type Item = &'a [u8];
    fn next(&mut self) -> Option<&'a [u8]> {
        match self {
            Docs::Seq(s) if s.is_empty() => None,
            Docs::Seq(s) => {
                let (d, rest) = s.split_at(rd32(s) as usize);
                *s = rest;
                Some(d)
            }
            Docs::Array(it) => it.next().map(|e| if e.t == DOC { e.v } else { EMPTY }),
        }
    }
}
pub(super) fn by_uuid(e: &El) -> bool {
    e.t == BIN && e.v.len() == 21 && e.v[4] == 4
}
/// Does this aggregation end in a stage that writes?
fn agg_writes(body: &[u8]) -> bool {
    get(body, b"pipeline").is_some_and(|p| p.t == ARRAY && iter(p.v).last().is_some_and(|s| s.t == DOC && iter(s.v).next().is_some_and(|k| matches!(k.key, b"$out" | b"$merge"))))
}
/// Does this aggregation begin with $changeStream?
pub(super) fn is_change_stream(body: &[u8]) -> bool {
    get(body, b"pipeline").is_some_and(|p| p.t == ARRAY && iter(p.v).next().is_some_and(|s| s.t == DOC && get(s.v, b"$changeStream").is_some()))
}
/// A command as others may see it: large parts cut, secrets left out.
pub fn shown(command: &Command, body: &[u8]) -> Vec<u8> {
    let secret = command.has(SECRET);
    // what explain is asked about is a command too
    let inner = get(body, b"explain").filter(|e| e.t == DOC).and_then(|e| iter(e.v).next()).map(|e| table::named(&String::from_utf8_lossy(e.key)).unwrap_or(&table::NONE));
    let explains = inner.is_some();
    let inner = inner.unwrap_or(&table::NONE);
    // of a command with secrets only this may be seen: a password under a mistyped name is one too
    let first = iter(body).next().map_or(&b""[..], |e| e.key);
    let open = |e: &El| e.key == first || e.key.starts_with(b"$") || matches!(e.key, b"roles" | b"mechanism" | b"mechanisms" | b"conversationId" | b"digestPassword" | b"writeConcern" | b"lsid" | b"txnNumber" | b"maxTimeMS" | b"comment" | b"authenticationRestrictions");
    let named = cluster_part::part() == Part::Config && get(body, b"$as").is_some();
    if body.len() < 10_000 && !secret && !named && !explains {
        return body.to_vec();
    }
    let mut o = Vec::new();
    let d = o.begin();
    for e in iter(body).filter(|e| e.key != b"$as") {
        if secret && !open(&e) || e.key == b"pwd" && e.t == STR {
            o.raw(STR, e.key, &V::str("xxx").b);
        } else if e.key == b"explain" && e.t == DOC {
            o.doc("explain", &shown(inner, e.v));
        } else if e.v.len() < 2000 {
            o.el(&e);
        } else {
            o.raw(STR, e.key, &V::str("(too long)").b);
        }
    }
    o.end(d);
    o
}
/// Documents that follow one another.
pub fn list(d: &[u8]) -> Docs<'_> {
    Docs::Seq(d)
}
/// The command with this name, and what it is called.
fn named(name: &str) -> (&'static Command, &str) {
    table::named(name).map_or((&table::NONE, name), |c| (c, c.name))
}
impl<'a> Cx<'a> {
    /// A command that is about to run: it has found, changed and asked for nothing yet. `command` comes with its name, which says more
    /// where the server does something by itself that is no command.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(srv: &'a Server, sess: &'a mut Session, stats: &'a Stats, body: &'a [u8], seqs: &'a [(&'a str, &'a [u8])], db: &'a str, (command, name): (&'static Command, &'a str), arg: El<'a>, run: Run, until: Option<Instant>) -> Cx<'a> {
        let run = Run { apart: sess.apart.clone(), ..run };
        let wait = Wait { until, news: None, again: None };
        Cx {
            srv,
            sess,
            body,
            seqs,
            db,
            command,
            name,
            arg,
            run,
            record: Record::default(),
            stats,
            held: None,
            needs: vec![],
            asks: Asks::default(),
            fault: Failure::default(),
            streaming: false,
            tally: Tally::default(),
            write: WriteState::default(),
            reply: Reply::default(),
            wait,
            began_with: work::mine(),
        }
    }
    /// Can this command, as it was sent, change what the members of a set share? Most commands always do or never do; two say so in
    /// their options. Whatever depends on it asks here. How far the log has got does not tell, as others write to it too.
    pub fn writes(&self) -> bool {
        self.command.has(WRITES)
            && match self.name {
                "aggregate" => agg_writes(self.body),
                "mapReduce" => !get(self.body, b"out").is_some_and(|e| e.t == DOC && get(e.v, b"inline").is_some()),
                _ => true,
            }
    }
    /// Runs a command that this one consists of, for the same user and with the same limits.
    pub fn within<T>(&mut self, db: &str, name: &str, arg: El, body: &[u8], f: impl FnOnce(&mut Cx) -> Res<T>) -> Res<T> {
        let run = std::mem::take(&mut self.run);
        let mut x = Cx::new(self.srv, self.sess, self.stats, body, &[], db, named(name), arg, run, None);
        let r = f(&mut x);
        self.run = x.run;
        r
    }
    /// Runs a command of the server's own.
    pub fn own<T>(srv: &'a Server, sess: &'a mut Session, stats: &'a Stats, body: &'a [u8], db: &'a str, f: impl FnOnce(&mut Cx) -> Res<T>) -> Res<T> {
        let arg = iter(body).next().unwrap_or(El::MISSING);
        let name = std::str::from_utf8(arg.key).unwrap_or("");
        f(&mut Cx::new(srv, sess, stats, body, &[], db, named(name), arg, Run::default(), None))
    }
    /// The API parameters as errors show them. Shards don't hear of them.
    pub fn api(&self) -> String {
        if get(self.body, b"apiVersion").is_none() || matches!(cluster_part::part(), Part::Shard | Part::Config) {
            return String::new();
        }
        let part = |k: &str| get(self.body, k.as_bytes()).map(|e| format!("{k}: {}", show::json(&e)));
        ["apiVersion", "apiStrict", "apiDeprecationErrors"].iter().filter_map(|k| part(k)).collect::<Vec<_>>().join(", ")
    }
    pub fn ns(&self) -> Res<String> {
        match self.arg.as_str() {
            Some(c) if c.contains('\0') => err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters"),
            Some(c) if c.starts_with('.') => err(INVALID_NAMESPACE, format!("Collection names cannot start with '.': {c}")),
            Some(c) if c.contains('$') => match self.name {
                "find" | "distinct" => err(INVALID_NAMESPACE, format!("Invalid collection name specified '{}.{c}'", self.db)),
                "update" | "delete" | "findAndModify" => err(INVALID_NAMESPACE, format!("Invalid collection name: {c}")),
                _ => Ok(format!("{}.{c}", self.db)),
            },
            Some(c) if matches!(self.name, "update" | "delete") && self.db.len() + c.len() >= 255 => err(INVALID_NAMESPACE, format!("Fully qualified namespace is too long. Namespace: {}.{c} Max: 255", self.db)),
            // format!() takes ten times as long, and nearly all commands come by here
            Some(c) if !c.is_empty() => Ok([self.db, ".", c].concat()),
            Some(_) if matches!(self.name, "validate" | "reIndex" | "compact") => err(INVALID_NAMESPACE, format!("Invalid namespace specified '{}'", self.db)),
            Some(_) => err(INVALID_NAMESPACE, format!("Invalid namespace specified: {}", self.db)),
            None if by_uuid(&self.arg) => err(INVALID_NAMESPACE, "Collection name must be provided. UUID is not valid in this context"),
            None => err(INVALID_NAMESPACE, format!("Collection name has invalid type {}", type_name(self.arg.t))),
        }
    }
    /// Checks the types of a command's fields: s text, o object, a array, n number, b true or false, f that or a number. A ! says
    /// that the field is needed.
    pub fn fields(&self, want: &[(&str, &str)]) -> Res<()> {
        for (k, t) in want {
            let e = if *k == self.name { Some(self.arg) } else { get(self.body, k.as_bytes()) };
            let Some(e) = e.filter(|e| !matches!(e.t, NULL | UNDEF)) else {
                if t.ends_with('!') {
                    return err(IDL_FAILED_TO_PARSE, format!("BSON field '{}.{k}' is missing but a required field", self.name));
                }
                continue;
            };
            let (ok, name) = match t.as_bytes()[0] {
                b's' => (e.t == STR, " 'string'"),
                b'o' => (e.t == DOC, " 'object'"),
                b'a' => (e.t == ARRAY, " 'array'"),
                b'n' => (e.is_num(), "s '[decimal, int, double, long]'"),
                b'b' => (e.t == BOOL, " 'bool'"),
                _ => (e.t == BOOL || e.is_num(), "s '[bool, double, decimal, int, long]'"),
            };
            if !ok {
                return err(TYPE, format!("BSON field '{}.{k}' is the wrong type '{}', expected type{name}", self.name, type_name(e.t)));
            }
        }
        Ok(())
    }
    /// Does it read a change stream?
    pub fn streams(&self) -> bool {
        self.streaming || self.name == "aggregate" && is_change_stream(self.body)
    }
    /// Has the command waited already, and now runs again?
    pub fn waited(&self) -> bool {
        self.wait.until.is_some()
    }
    /// The error that makes a command wait for news, for `most` or maxTimeMS at the longest. None: it has waited long enough.
    pub fn later(&mut self, most: Duration) -> Option<Err> {
        let until = *self.wait.until.get_or_insert_with(|| Instant::now() + most);
        let until = self.run.limits.deadline.map_or(until, |d| d.min(until));
        self.wait.until = Some(until);
        (Instant::now() < until).then(|| Err { code: LATER, msg: String::new(), extra: vec![] })
    }
    pub(super) fn in_txn(&self) -> bool {
        self.held.as_ref().is_some_and(|h| h.in_txn()) || crate::sharding::across::on()
    }
    /// Refuses a collection that is not the one the client means by the UUID it gives in `key`.
    pub fn meant(&self, key: &str, ns: &str) -> Res<()> {
        self.meant_in(self.body, key, ns)
    }
    /// Is this collection, which has just been looked up by its name, the one that the command names by its UUID?
    pub fn is_meant(&self, c: &Coll) -> Res<()> {
        match get(self.body, b"collectionUUID").filter(|e| e.t == BIN && e.v.len() == 21) {
            Some(e) if e.v[5..] != c.uuid => err(COLLECTION_UUID_MISMATCH, "Collection UUID does not match that specified"),
            _ => Ok(()),
        }
    }
    /// The same for a UUID in a part of the command.
    pub fn meant_in(&self, d: &[u8], key: &str, ns: &str) -> Res<()> {
        let Some(id) = get(d, key.as_bytes()).filter(|e| e.t == BIN && e.v.len() == 21).map(|e| &e.v[5..]) else { return Ok(()) };
        let db = &self.srv.db;
        if find_any(db, &self.run, ns)?.is_some_and(|c| c.uuid == id) {
            return Ok(());
        }
        let (own, name) = ns.split_once('.').unwrap_or((ns, ""));
        let mut extra = vec![];
        extra.str("db", own);
        extra.bin("collectionUUID", 4, id);
        extra.str("expectedCollection", name);
        match admin::colls(db, own)?.iter().find(|c| c.uuid == id) {
            Some(c) => extra.str("actualCollection", c.name()),
            None => extra.raw(NULL, b"actualCollection", &[]),
        }
        Err(Err { code: COLLECTION_UUID_MISMATCH, msg: "Collection UUID does not match that specified".into(), extra })
    }
    /// The collection to insert into, made if there is none.
    pub fn coll_or_new(&self, ns: &str) -> Res<Arc<Coll>> {
        let db = &self.srv.db;
        if let Some(c) = find_coll(db, &self.run, ns)? {
            return Ok(c);
        }
        match &self.run.view {
            Some(View { txn: Some(t), .. }) => t.make(db, ns, Options::default()),
            _ => db.create(ns, Options::default()),
        }
    }
    /// Is this field there, and not null?
    pub fn has(&self, key: &str) -> bool {
        get(self.body, key.as_bytes()).is_some_and(|e| !e.is_nullish())
    }
    /// The documents of a write, and how many there are.
    pub fn docs(&self, name: &str) -> Res<(Docs<'a>, usize)> {
        match self.list(name)? {
            (_, n) if n == 0 || n > MAX_WRITES => err(INVALID_LENGTH, format!("Write batch sizes must be between 1 and {MAX_WRITES}. Got {n} operations.")),
            r => Ok(r),
        }
    }
    /// A field that holds a list of documents, or comes as a section of the message.
    pub fn list(&self, name: &str) -> Res<(Docs<'a>, usize)> {
        if let Some((_, s)) = self.seqs.iter().find(|s| s.0 == name) {
            return Ok((Docs::Seq(s), Docs::Seq(s).count()));
        }
        match get(self.body, name.as_bytes()) {
            Some(e) if e.t == ARRAY => {
                let mut n = 0;
                for x in iter(e.v) {
                    if *x.key != *idx(n) {
                        return bad(format!("BSON array field '{}.{name}' has an invalid index field name: '{}', expected '{n}'", self.name, String::from_utf8_lossy(x.key)));
                    }
                    if x.t != DOC {
                        return err(TYPE, format!("BSON field '{}.{name}.{}' is the wrong type '{}', expected type 'object'", self.name, String::from_utf8_lossy(x.key), type_name(x.t)));
                    }
                    n += 1;
                }
                Ok((Docs::Array(iter(e.v)), n))
            }
            _ => err(IDL_FAILED_TO_PARSE, format!("BSON field '{}.{name}' is missing but a required field", self.name)),
        }
    }
    /// The collections that a bulkWrite names, wherever in the message it does.
    pub fn named_ns(&self) -> Vec<&'a str> {
        let (seqs, body): (&'a [(&'a str, &'a [u8])], &'a [u8]) = (self.seqs, self.body);
        let apart = seqs.iter().filter(|s| s.0 == "nsInfo").flat_map(|s| Docs::Seq(s.1));
        let within = get(body, b"nsInfo").into_iter().flat_map(|l| l.items()).map(|n| n.v);
        apart.chain(within).filter_map(|n| opt_str(n, "ns")).collect()
    }
    pub fn vars(&self, from: &[u8]) -> Res<Vec<(String, V<'static>)>> {
        let one = |e: El| -> Res<(String, V<'static>)> {
            let k = key_str(e.key)?;
            if matches!(k, "NOW" | "CLUSTER_TIME" | "JS_SCOPE" | "IS_MR" | "USER_ROLES") {
                return err(4738901, format!("Attempt to set internal constant: {k}"));
            }
            let k = expr::var_name(k).map_err(|e| e.inside("Invalid 'let' parameter"))?;
            let x = if matches!(self.name, "find" | "aggregate" | "explain") { expr::early(|| expr::parse(&e))? } else { expr::parse(&e)? };
            let mut read = vec![];
            if !x.deps(&mut read) || !read.is_empty() {
                return err(4890500, "Command let Expression tried to access a field, but this is not allowed becauseCommand let Expressions run before the query examines any documents.");
            }
            Ok((k.to_string(), x.run(EMPTY)?))
        };
        // each may use the ones before it
        let mut v: Vec<(String, V<'static>)> = vec![];
        expr::set_known(&[]);
        for e in get(from, b"let").iter().flat_map(|l| l.items()) {
            work::spend(4)?;
            let (n, x) = one(e)?;
            expr::add_known(&n, x.clone());
            v.push((n, x));
        }
        Ok(v)
    }
    pub fn filter(&self, e: Option<El>) -> Res<M> {
        self.filter_with(e, None)
    }
    /// `vars`: the variables it may use, if they are not just the command's.
    pub(super) fn filter_with(&self, e: Option<El>, vars: Option<&[(String, V<'static>)]>) -> Res<M> {
        let Some(e) = e else { return Ok(shard::narrow(M::True)) };
        if e.t != DOC {
            return err(TYPE, format!("BSON field '{}.filter' is the wrong type '{}', expected type 'object'", self.name, type_name(e.t)));
        }
        // what an earlier statement of the command knew is not known to this one
        let own;
        let vars = match vars {
            Some(v) => v,
            None => {
                own = self.vars(self.body)?;
                &own
            }
        };
        // a filter may ask for scores, but it has none
        let mut m = self.stocked(meta::knowing(meta::ANY | meta::UNTOLD, || query::parse_filter(e.v))?)?;
        if m.has_expr() {
            if !vars.is_empty() {
                m.bind(vars);
            }
            m = m.with_expr_hints();
        }
        Ok(shard::narrow(m.tidy()))
    }
    /// The global variables that the database's system.js defines, as a document. They are there for $where and mapReduce.
    pub fn stored(&self) -> Res<Vec<u8>> {
        let (db, mut all) = (&self.srv.db, vec![]);
        let d = all.begin();
        if let Some(c) = find_coll(db, &self.run, &format!("{}.system.js", self.db))? {
            let mut run = Run { view: self.run.view.clone(), ..Run::default() };
            Cursor::open(db, c, Query::default(), &mut run)?.each(db, &mut run, &mut |_, x| program::stored(x, &mut all).map(|()| true))?;
        }
        all.end(d);
        Ok(all)
    }
    pub(super) fn stocked(&self, mut m: M) -> Res<M> {
        if m.scripts() {
            m.stock(&self.stored()?);
        }
        Ok(m)
    }
}

//! Wire messages in, replies out: command dispatch, reads and writes. Administration is in admin.rs.
mod args;
mod cursors;
mod wire;
mod writes;

use crate::commands::table::{self, AtRouter, Command, Need, OnSecondary, Op, Sort, row, ADMIN, ENDS_TXN, ENDS_WITH_CLIENT, IN_TXN, NO_DISK, QUIET, RAW, READS, RETRYABLE, SECRET, STABLE, URGENT, UUID, UUID_FIRST, WRITES};
use crate::types::show;
use crate::base::report;
use crate::base::events;
use crate::base::events::Event;
use crate::base::cluster_part;
use crate::base::cluster_part::Part;
use crate::base::clock;
use crate::base::chance;
use crate::base::fail;
use crate::base::lock::Mutex;
use crate::commands::admin;
use crate::pipeline::agg::{self, Agg, Env, Stage};
use crate::commands::auth::{self, Scram};
use crate::types::bson::*;
use crate::commands::bulk;
use crate::commands::check;
use crate::base::compress;
use crate::types::collation::{self, Rule};
use crate::base::err::*;
use crate::engine::exec::{self, Cursor, Query, Run, Target, check_live, find_any, find_coll};
use crate::sharding::mesh::{self, Mesh};
use crate::commands::explain;
use crate::commands::failpoint::{self, Failure, Halt};
use crate::language::expr;
use crate::commands::follow::{self, Stream, Tap};
use crate::commands::guard;
use crate::scripts::js;
use crate::base::hash::{crc32c, hex};
use crate::storage::log::PUT;
use crate::replication::member::Owed;
use crate::language::meta;
use crate::network::news::{self, Book, News, Place, Watch};
use crate::storage::mvcc::View;
use crate::storage::oplog;
use crate::storage::options::{Options, invalid};
use crate::commands::params;
use crate::language::project::{Proj, USE};
use crate::language::query::{self, M};
use crate::replication::repl::{self, Repl};
use crate::commands::rights::{self, On, Priv};
use crate::{sharding::router, sharding::shard};
use crate::engine::search::absent;
use crate::commands::seen;
use crate::commands::server;
use crate::commands::session::{self, Concern, W};
use crate::pipeline::stage::{self, At};
use crate::commands::state;
use crate::commands::status::{self, Stats};
use crate::storage::store::{Catalog, Coll, Db, Made, USED, USES};
use crate::network::tls::Tls;
use crate::storage::txn::{self, Held};
use crate::language::update::Update;
use crate::commands::users;
use crate::base::waits;
use crate::base::work;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::iter::Peekable;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
#[allow(unused_imports)] // some are for the embed build, or for other files alone
pub use wire::{handle, LARGE, large, name_of, only_reads, pack, MORE_TO_COME, EXHAUST};
#[cfg(feature = "embed")]
pub use wire::{sent, direct};
use wire::LONG;
pub use args::{by_id, generic, known, collation, collate, hint, natural, sort};
use args::{takes, unknown, names, stable};
pub use cursors::open_cursor;
use cursors::{get_more, kill_cursors};
#[allow(unused_imports)] // some are for the embed build, or for other files alone
pub use writes::{ends_all, ready, may_write, fit, insert_all, Wrote, Names, update_one, starts_over, supplied, delete_one, statement, explained, modification};
use writes::{WriteErrors, fits, insert, not_stable, update, delete, find_and_modify};

const BATCH_BYTES: usize = 16 << 20;
/// What an insert may leave in memory before it hands it to the files.
const UNWRITTEN: u64 = 4 << 20;
/// Longest message taken from a client that has yet to sign in.
pub const MAX_STRANGER: usize = 64 << 10;
pub const MAX_WRITES: usize = 100_000;
/// Documents and keys a command may look at on a network thread.
const BUDGET: i64 = 5000;
/// From so many statements on, and from so many documents to insert, a list moves to the pool while others share its network
/// thread. Fewer are done in about the time that the way there and back takes. The long ones always move.
pub const LIST: usize = 100;
pub const LONG_LIST: usize = 1000;
const INSERTS: usize = 500;

/// A command running on a pool thread, for currentOp and killOp.
pub struct OpInfo {
    pub id: i64,
    pub conn: i64,
    pub who: Arc<Who>,
    pub users: Vec<(String, String)>,
    pub start: Instant,
    pub kind: &'static str,
    pub ns: String,
    pub command: Vec<u8>,
    pub killed: Arc<AtomicBool>,
    /// What it waits for now.
    pub waits: Arc<waits::Now>,
    /// The plan and the description of the cursor it reads on with.
    pub cursor: Mutex<(String, Vec<u8>)>,
}
/// A client, as lists of connections show it.
pub struct Who {
    pub addr: String,
    /// What its driver says about itself. Clients of one program share this.
    pub about: OnceLock<Arc<[u8]>>,
}
impl Who {
    /// The name that the program gave itself.
    pub fn app(&self) -> &str {
        self.about.get().and_then(|a| get_path(a, b"application.name")).and_then(|n| n.as_str()).unwrap_or("")
    }
}
pub struct Server {
    pub db: Arc<Db>,
    /// The replica set this server is a member of.
    pub repl: Option<Arc<Repl>>,
    /// Commands that wait for any news, and what wakes the threads that have them.
    pub asleep: AtomicUsize,
    pub bell: OnceLock<Box<dyn Fn(bool) + Send + Sync>>,
    /// What those wait for that need not hear of everything.
    pub news: Arc<Book>,
    /// How often there was news of the replica set.
    pub turn: AtomicU64,
    pub auth: bool,
    pub port: u16,
    pub tls: Option<Tls>,
    /// There is or was a user since the start: the first one can no longer be made without signing in.
    pub settled: AtomicBool,
    pub cursors: Mutex<HashMap<i64, Box<Cur>>>,
    pub ops: Mutex<BTreeMap<i64, Arc<OpInfo>>>,
    pub next_op: AtomicI64,
    pub stats: Mutex<Vec<Arc<Stats>>>,
    pub retired: Stats,
    pub conns: AtomicI64,
    /// The open connections, by number.
    pub clients: Mutex<BTreeMap<i64, Arc<Who>>>,
    abouts: Mutex<HashSet<Arc<[u8]>>>,
    pub conns_made: AtomicI64,
    pub quit: AtomicBool,
    /// Expiry is to end, which it does before anything else.
    pub expired: Arc<AtomicBool>,
    /// Most clients at a time, and how many were turned away.
    pub max_conns: i64,
    pub refused: AtomicI64,
    /// What autoCompact asked for: megabytes to win and whether once only.
    pub compacting: Mutex<Option<(i64, bool)>>,
    /// The sharded cluster it belongs to.
    pub mesh: Option<Mesh>,
}
impl Server {
    /// This server's name and port, as replies give them.
    pub fn host(&self) -> String {
        format!("{}:{}", admin::host(), self.port)
    }
    pub fn new(db: Arc<Db>, repl: Option<Arc<Repl>>, auth: bool, port: u16, tls: Option<Tls>, max_conns: i64, mesh: Option<Mesh>) -> Server {
        let settled = AtomicBool::new(db.catalog().is_ok_and(|c| !c.users.is_empty()));
        Server {
            settled,
            db,
            repl,
            asleep: AtomicUsize::new(0),
            bell: OnceLock::new(),
            news: Arc::default(),
            turn: AtomicU64::new(0),
            auth,
            port,
            tls,
            cursors: Mutex::default(),
            ops: Mutex::default(),
            next_op: AtomicI64::new(1),
            stats: Mutex::default(),
            retired: Stats::default(),
            conns: AtomicI64::new(0),
            clients: Mutex::default(),
            abouts: Mutex::default(),
            conns_made: AtomicI64::new(0),
            quit: AtomicBool::new(false),
            expired: Arc::default(),
            max_conns,
            refused: AtomicI64::new(0),
            compacting: Mutex::default(),
            mesh,
        }
    }
    /// Has the commands that wait for news look again.
    #[inline]
    pub fn ring(&self) {
        self.news.turn.fetch_add(1, SeqCst);
        if self.awaited()
            && let Some(b) = self.bell.get()
        {
            b(false);
        }
    }
    /// The same after changes to documents, for those that they may concern. No lock on data may be held.
    #[inline]
    pub fn wrote(&self) {
        if (self.asleep.load(SeqCst) > 0 || self.news.waiting.load(SeqCst) > 0 && self.news.due(&self.db))
            && let Some(b) = self.bell.get()
        {
            b(false);
        }
    }
    /// Does any command wait for news?
    pub fn awaited(&self) -> bool {
        self.asleep.load(SeqCst) > 0 || self.news.waiting.load(SeqCst) > 0
    }
    /// The same when the replica set itself has changed.
    pub fn turned(&self) {
        self.turn.fetch_add(1, SeqCst);
        self.news.turn.fetch_add(1, SeqCst);
        if let Some(b) = self.bell.get() {
            b(true);
        }
    }
    pub fn thread_stats(&self) -> Arc<Stats> {
        let s = Arc::new(Stats::default());
        self.stats.lock().unwrap().push(s.clone());
        s
    }
    /// Keeps what a client says of itself, once for all clients that say the same.
    pub fn introduce(&self, who: &Who, about: &[u8]) {
        let mut all = self.abouts.lock().unwrap();
        let a = all.get(about).cloned().unwrap_or_else(|| {
            all.retain(|a| Arc::strong_count(a) > 1);
            let a: Arc<[u8]> = about.into();
            all.insert(a.clone());
            a
        });
        _ = who.about.set(a);
    }
    /// Keeps the counters of a thread that ends.
    pub fn retire(&self, s: &Arc<Stats>) {
        let mut all = self.stats.lock().unwrap();
        all.retain(|x| !Arc::ptr_eq(x, s));
        self.retired.absorb(s);
    }
    /// Timed work until the server stops: cleaning the log, ending transactions and cursors that took too long.
    /// `expiry`: the thread that expires documents, if this one is to end it.
    pub fn chores(&self, expiry: Option<JoinHandle<()>>, stop: impl Fn()) {
        let mut said = (String::new(), Instant::now());
        let mut full: Option<Instant> = None;
        let mut more = false;
        loop {
            for _ in 0..if more { 1 } else { 5 } {
                std::thread::park_timeout(Duration::from_millis(if more { 0 } else { 200 })); // whoever sets `quit` may wake it
                if fail::failed() {
                    return stop();
                }
                if self.quit.load(Acquire) || crate::base::stop::stopped() {
                    if let Some(t) = expiry {
                        self.expired.store(true, Release);
                        self.db.maker.stop();
                        t.thread().unpark();
                        _ = t.join();
                    }
                    if !self.quit.load(Acquire) {
                        self.repl.iter().for_each(|r| r.leave(self));
                    }
                    self.quit.store(true, Release);
                    return stop();
                }
            }
            crate::network::unread::tidy();
            crate::base::spare::tidy();
            crate::commands::recent::tick(self);
            crate::commands::diary::tick(self);
            work::relief();
            work::shrunk();
            if let Ok(all) = self.db.catalog().map(|c| c.colls.values().cloned().collect::<Vec<_>>()) {
                all.iter().filter_map(|c| c.look().ok()).for_each(|d| d.cols.rest());
            }
            let (n, most) = work::indexed();
            if n > most / 10 * 9 && full.is_none_or(|t| t.elapsed().as_secs() >= 600) {
                full = Some(Instant::now());
                let then = if n < most { "at the limit, new documents will be refused" } else { "new documents are refused" };
                report::say('W', "STORAGE", &format!("the indexes take {} MB of memory, and the limit (--memoryLimit) is {} MB: {then}", n >> 20, most >> 20));
            }
            if crate::storage::gate::shut() {
                continue;
            }
            let r = self.db.tidy_for(Duration::from_secs(1));
            more = matches!(r, Ok(true));
            if let Err(e) = r {
                if said.0 != e.msg || said.1.elapsed().as_secs() >= 600 {
                    report::say('E', "STORAGE", &format!("cleaning up: {}", e.msg));
                    said = (e.msg, Instant::now());
                }
            }
            self.db.save_indexes(false);
            if !more && let Some(off) = self.db.log.check_some() {
                self.db.found_hurt(off);
            }
            if self.repl.is_some() {
                self.db.sessions.expire(&self.db);
            }
            let idle = params::int("cursorTimeoutMillis");
            if idle > 0 {
                let mut all = self.cursors.lock().unwrap();
                let n = all.len();
                // one without a time limit ends with its session
                let kept = |c: &Cur| c.keep && c.session.as_ref().is_none_or(|s| c.used.elapsed().as_millis() < crate::commands::seen::KEPT as u128 || crate::commands::seen::alive(s));
                all.retain(|_, c| kept(c) || !c.keep && (c.used.elapsed().as_millis() as i64) < idle);
                let gone = n - all.len();
                if gone > 1000 && all.capacity() > 4 * all.len() {
                    all.shrink_to_fit();
                }
                drop(all);
                events::note(Event::CursorTimeout, gone as u64);
                if gone > 1000 {
                    crate::network::net::trim();
                }
            }
        }
    }
}
/// What the server knows about one connection.
pub struct Session {
    pub id: i64,
    pub who: Arc<Who>,
    /// Both ends of the connection, as address restrictions see them.
    pub client: IpAddr,
    pub server: IpAddr,
    pub local: bool,
    /// The client's certificate, once that has been checked.
    pub cert: Option<Box<crate::network::tls::Cert>>,
    pub users: Vec<(String, String)>,
    /// The ids of those users: one that was dropped and made again is someone else. BY_CERT: the certificate itself gives
    /// the rights, and there is no such user.
    pub ids: Vec<[u8; 16]>,
    pub privs: Vec<Priv>,
    /// The roles of the users, those they inherit too, as $$USER_ROLES has them.
    pub roles: Option<Arc<V<'static>>>,
    pub ver: u64,
    /// A router's connection, whose last command counted as one of a user's.
    pub acts: bool,
    pub scram: Option<Scram>,
    /// Raised when the client leaves while a command of its runs.
    pub gone: Arc<AtomicBool>,
    /// Which versions of the API its commands asked for: 1 for version 1, 2 for none.
    pub apis: u8,
    /// It has said hello. Only then may a client say what it is.
    pub met: bool,
    /// The ways to compress messages that it and this server both know.
    pub packs: Vec<&'static str>,
    /// The sender of its message takes any number of replies.
    pub exhaust: bool,
    /// The message that is taken as sent once the reply before it is out.
    pub next: Option<Vec<u8>>,
    /// The session of its newest command, and when that was noted.
    pub last: ([u8; 16], i64),
}
impl Session {
    /// Of nobody yet. `local` lets in who has no user while there are none: say it for each kind of connection, never by default.
    pub fn new(who: Arc<Who>, local: bool, met: bool) -> Session {
        let here = IpAddr::from([127, 0, 0, 1]);
        Session { id: 0, who, client: here, server: here, local, cert: None, users: vec![], ids: vec![], privs: vec![], roles: None, ver: 0, acts: false, scram: None, gone: Default::default(), apis: 0, met, packs: vec![], exhaust: false, next: None, last: Default::default() }
    }
}

pub enum Kind {
    /// Cursors of other servers, and a projection still to be done, with the filter if it needs that.
    Far(Box<router::Merge>, Option<Proj>, M),
    Find(Box<Cursor>, Option<Proj>),
    Agg(Box<Agg>),
    List(Vec<Vec<u8>>, usize),
}
/// An open cursor between batches.
pub struct Cur {
    pub kind: Kind,
    pub ns: String,
    db: String,
    pub owner: Vec<(String, String)>,
    /// The collections it reads and the right that takes, which every further batch needs again.
    needs: Vec<agg::Need>,
    /// The id of the session it was opened in.
    pub session: Option<Vec<u8>>,
    pub used: Instant,
    born: Instant,
    /// Batches so far. 0: it was never kept.
    batches: u32,
    /// What is left of the time that its command allowed for all batches together.
    left: Option<Duration>,
    /// How many documents it gave.
    given: i64,
    pub keep: bool,
    light: bool,
    /// Bytes that each document of the last batch took.
    each: usize,
    /// $$NOW, which stays the same for all batches.
    now: i64,
    /// It goes on when all has been given; and a getMore waits for more.
    tails: bool,
    pub waits: bool,
    plan: String,
    command: Vec<u8>,
    /// The snapshot it reads, unless that is its transaction's.
    view: Option<View>,
    /// The time of that, or the one that all shards read at.
    at: Option<u64>,
    /// Its documents tell a router what `$meta` asks for.
    tells: bool,
    /// The transaction it was opened in.
    txn: Option<i64>,
    /// The API parameters it was opened with.
    api: String,
    /// The collation it compares with.
    rule: Rule,
    /// What a router tells the shards of how to read and write for it.
    options: Vec<u8>,
    /// A document that didn't fit into the last batch.
    held: Vec<u8>,
}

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
    pub nret: i64,
    /// Documents inserted, matched by updates, and deleted.
    pub did: [i64; 3],
    /// Documents that updates changed.
    pub nmod: i64,
    /// Is a cursor left open?
    pub open: bool,
    /// What the profiler is told, where that differs from the message.
    pub record: Record,
    /// The primary did its writes, and waited for the others.
    afar: bool,
    /// Statements of a write command, or documents to insert.
    pub parts: u64,
    pub lsn: u64,
    /// The reply is complete, with its "ok".
    ok: bool,
    pub stats: &'a Stats,
    /// The session of a retryable write or transaction.
    pub held: Option<Held>,
    /// What the command waits for before it answers.
    pub concern: Option<Concern>,
    /// Some statement of a write failed, though the command did not.
    pub failed: bool,
    /// Statements that had been carried out before.
    retried: Vec<i32>,
    /// The command's stmtIds, once they are needed.
    stmts: std::cell::OnceCell<Vec<Option<i32>>>,
    /// The command may wait for news until then; None: this is its first run.
    pub until: Option<Instant>,
    /// What an aggregation reads, for its cursor.
    needs: Vec<agg::Need>,
    /// What serverStatus counts of its options.
    asks: Asks,
    /// What a fail point does to it.
    pub fault: Failure,
    /// A getMore of a change stream.
    streaming: bool,
    /// What it waits for, when that is known.
    news: Option<Watch>,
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
struct Asks {
    /// Version 1 of the API.
    api: bool,
    /// The options of a transaction: 1 for any statement, 2 for the first one.
    txn: u8,
    /// The readConcern, if it has one.
    concern: Option<usize>,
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

/// Reading and writing documents. The other lists are in the modules that administer.
pub const COMMANDS: &[Command] = &[
    row("find", find, Need::Ns("find"))
        .options(&[
            "filter", "limit", "singleBatch", "batchSize", "projection", "sort", "skip", "hint", "collation", "let", "max", "min", "returnKey",
            "showRecordId", "tailable", "awaitData", "noCursorTimeout", "allowPartialResults", "allowDiskUse", "oplogReplay",
            "includeQueryStatsMetrics", "collectionUUID",
        ])
        .with(READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | UUID | UUID_FIRST | RAW | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Find, Sort::Read, Some(0)),
    row("insert", insert, Need::Ns("insert"))
        .options(&["documents", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "collectionUUID"])
        .with(WRITES | RETRYABLE | IN_TXN | UUID | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Insert, Sort::Write, Some(2)),
    row("update", update, Need::Ns("update"))
        .options(&["updates", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"])
        .with(WRITES | RETRYABLE | IN_TXN | UUID | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Update, Sort::Write, Some(3)),
    row("delete", delete, Need::Ns("remove"))
        .options(&["deletes", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"])
        .with(WRITES | RETRYABLE | IN_TXN | UUID | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Delete, Sort::Write, Some(4)),
    row("getMore", get_more, Need::Signed)
        .options(&["collection", "batchSize", "includeQueryStatsMetrics", "term", "lastKnownCommittedOpTime"])
        .with(READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | RAW | STABLE)
        .router(AtRouter::Runs)
        .counts(Op::GetMore, Sort::Read, Some(1)),
    row("bulkWrite", bulk::bulk_write, Need::Signed)
        .options(&["ops", "nsInfo", "ordered", "errorsOnly", "cursor", "let", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds"])
        .with(WRITES | RETRYABLE | IN_TXN | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::Runs)
        .counts(Op::Other, Sort::Write, None),
    row("aggregate", aggregate, Need::Signed)
        .options(&[
            "pipeline", "includeQueryStatsMetrics", "cursor", "allowDiskUse", "hint", "collation", "let", "explain", "bypassDocumentValidation",
            "collectionUUID",
        ])
        .with(WRITES | READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | UUID | UUID_FIRST | RAW | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Aggregate, Sort::Read, Some(5)),
    row("mapReduce", crate::commands::mapreduce::run, Need::Signed)
        .alias(&["mapreduce"])
        .pooled()
        .options(&["map", "reduce", "out", "query", "sort", "collation", "limit", "finalize", "scope", "jsMode", "verbose", "bypassDocumentValidation"])
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .usage(8),
    row("findAndModify", find_and_modify, Need::Ns("find"))
        .alias(&["findandmodify"])
        .options(&[
            "query", "update", "remove", "sort", "new", "fields", "upsert", "arrayFilters", "hint", "collation", "let",
            "bypassDocumentValidation", "bypassEmptyTsReplacement",
        ])
        .with(WRITES | RETRYABLE | IN_TXN | RAW | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards)
        .counts(Op::Other, Sort::Write, Some(6)),
    row("count", count, Need::Ns("find"))
        .options(&["query", "includeQueryStatsMetrics", "limit", "skip", "hint", "collation", "fields"])
        .with(READS | QUIET | NO_DISK | ENDS_WITH_CLIENT | RAW | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Other, Sort::Read, Some(5)),
    row("distinct", distinct, Need::Ns("find"))
        .options(&["key", "includeQueryStatsMetrics", "query", "collation", "hint"])
        .with(READS | IN_TXN | QUIET | NO_DISK | ENDS_WITH_CLIENT | RAW)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .counts(Op::Other, Sort::Read, Some(5)),
    row("killCursors", kill_cursors, Need::Signed).options(&["cursors"]).with(IN_TXN | QUIET | RAW | STABLE).router(AtRouter::Runs).usage(7),
    row("commitTransaction", end_txn, Need::Signed)
        .options(&["txnRetryCounter", "recoveryToken"])
        .with(WRITES | IN_TXN | ENDS_TXN | URGENT | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards),
    row("abortTransaction", end_txn, Need::Signed)
        .options(&["txnRetryCounter", "recoveryToken"])
        .with(WRITES | IN_TXN | ENDS_TXN | URGENT | STABLE)
        .secondary(OnSecondary::Refuses)
        .router(AtRouter::AsksShards),
    row("explain", explain::explain, Need::Signed)
        .pooled()
        .options(&["verbosity"])
        .with(READS | ENDS_WITH_CLIENT | RAW | STABLE)
        .secondary(OnSecondary::IfAsked)
        .router(AtRouter::AsksShards)
        .usage(8),
];

pub fn write_error(e: &Err, o: &mut Vec<u8>) {
    crate::commands::diary::met(e, 0);
    o.f64("ok", 0.0);
    o.str("errmsg", &e.msg);
    if e.code == 0 {
        return; // MongoDB has none for a few
    }
    o.i32("code", e.code);
    o.str("codeName", &code_text(e.code));
    o.extend_from_slice(&e.extra);
}

/// Errors of scripts say which command ran them.
fn in_script(e: Err, name: &str, ns: &str) -> Err {
    if !crate::scripts::js::has_failed() || e.msg.contains("xecutor error during ") {
        return e;
    }
    match name {
        "getMore" => Err { msg: format!("Executor error during getMore :: caused by :: {}", e.msg), ..e },
        "find" => e.during("find", ns),
        "update" | "delete" => e.writing(name),
        "findAndModify" => e.writing(name),
        _ => Err { msg: format!("Executor error during {name} command on namespace: {ns} :: caused by :: {}", e.msg), ..e },
    }
}
enum Ran {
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
fn by_uuid(e: &El) -> bool {
    e.t == BIN && e.v.len() == 21 && e.v[4] == 4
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
/// Runs a command into the reply document being built.
/// `strict`: it came as MongoDB's present kind of message.
#[allow(clippy::too_many_arguments)]
fn command(srv: &Server, sess: &mut Session, stats: &Stats, body: &[u8], seqs: &[(&str, &[u8])], pooled: bool, strict: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Ran {
    // an option without a value is one that was not given, whatever kind of nothing a driver sends
    let clean = if iter(body).next().is_some_and(|e| by_uuid(&e)) {
        let mut r = Ok(no_undefined(body));
        if let Ok(b) = &mut r
            && let Some(e) = iter(body).next().filter(|e| matches!(e.key, b"find" | b"count" | b"distinct" | b"listIndexes"))
        {
            r = named_by(srv, b, &e, opt_str(body, "$db").unwrap_or(""));
        }
        match r {
            Ok(b) => Some(b),
            Err(e) => {
                write_error(&e, o);
                return Ran::Done(0);
            }
        }
    } else if iter(body).any(|e| e.t == UNDEF || e.key == b"timeseries") { Some(no_undefined(body)) } else { None };
    let body = clean.as_deref().unwrap_or(body);
    let mark = o.len();
    let fail = |e: &Err, o: &mut Vec<u8>| {
        o.truncate(mark);
        write_error(e, o);
        Ran::Done(0)
    };
    let first = iter(body).next();
    let Some(arg) = first else { return fail(&Err { code: PARSE, msg: "no command given".into(), extra: vec![] }, o) };
    let name = std::str::from_utf8(arg.key).unwrap_or("?");
    let named = get(body, b"$db");
    // the old message has no such field
    if strict && named.is_none() {
        return fail(&Err { code: IDL_FAILED_TO_PARSE, msg: format!("BSON field '{name}.$db' is missing but a required field"), extra: vec![] }, o);
    }
    if let Some(Err(e)) = named.map(|e| check::db_name(name, &e)) {
        return fail(&e, o);
    }
    let db = named.and_then(|e| e.as_str()).unwrap_or("admin");
    // a dot here would name another database's collections, past the rights check
    if !crate::storage::store::valid_db(db) {
        return fail(&Err { code: INVALID_NAMESPACE, msg: format!("Invalid database name: '{}'", &db[..(0..=db.len().min(80)).rev().find(|&i| db.is_char_boundary(i)).unwrap()]), extra: vec![] }, o);
    }
    let Some(command) = table::find(name) else {
        events::note(Event::UnknownCommand, 1);
        return fail(&Err { code: COMMAND_NOT_FOUND, msg: format!("no such command: '{name}'"), extra: vec![] }, o);
    };
    let (alias, name) = (name, command.name);
    // a command that a fail point meets may have to sleep, and batches that follow each other would hold up other clients
    let test = failpoint::any();
    work::urgent(match name {
        "aggregate" => db == "admin" && get(body, b"pipeline").and_then(|p| iter(p.v).next()).is_some_and(|s| s.t == DOC && get(s.v, b"$currentOp").is_some()),
        "getMore" => db == "admin" && opt_str(body, "collection") == Some("$cmd.aggregate"), // the rest of its list
        _ => command.has(URGENT),
    });
    // while the disk holds up a network thread, whatever changes something would hold up the others too
    let stuck = crate::base::work::STUCK.load(Relaxed) && !command.has(NO_DISK);
    if (command.pooled || test || stuck || sess.exhaust && name == "getMore") && !pooled {
        return Ran::Moves;
    }
    let (some, mut halt) = (std::cell::OnceCell::new(), Halt::No);
    if db != "admin" && command.has(ADMIN) {
        if opt_bool(body, "apiStrict", false) && opt_str(body, "apiVersion") == Some("1") && !command.has(STABLE) {
            return fail(&not_stable(command, alias), o);
        }
        if barred(command, body) {
            return fail(&Err { code: OPERATION_NOT_SUPPORTED_IN_TRANSACTION, msg: format!("Cannot run '{name}' in a multi-document transaction."), extra: vec![] }, o);
        }
        return fail(&Err { code: UNAUTHORIZED, msg: format!("{name} may only be run against the admin database."), extra: vec![] }, o);
    }
    let mut cx = Cx::new(srv, sess, stats, body, seqs, db, name, arg, Run::default(), until);
    let profiling = srv.db.profiling.load(Relaxed);
    cx.run.unchecked = matches!(name, "aggregate" | "mapReduce") && opt_bool(body, "bypassDocumentValidation", false);
    // one of 16 short commands is timed for all of them
    let weight = if pooled { 1 } else { 16 * (stats.get(status::REQUESTS) % 16 == 0) as u64 };
    let before = waits::begin(name);
    crate::base::lock::begin();
    let start = (profiling || weight > 0).then(Instant::now);
    let about = crate::commands::recent::clock();
    let op = if pooled {
        let killed = Arc::new(AtomicBool::new(false));
        cx.run.killed = Some(killed.clone());
        let id = srv.next_op.fetch_add(1, Relaxed);
        let whole = if matches!(name, "aggregate" | "currentOp") { "$cmd.aggregate" } else { "$cmd" };
        let coll = if name == "getMore" { opt_str(body, "collection") } else { arg.as_str().filter(|_| name != "drop") };
        let ns = format!("{db}.{}", coll.unwrap_or(whole));
        cx.run.gone = command.has(ENDS_WITH_CLIENT).then(|| cx.sess.gone.clone());
        let i = OpInfo { id, conn: cx.sess.id, who: cx.sess.who.clone(), users: cx.sess.users.clone(), start: Instant::now().checked_sub(before).unwrap_or_else(Instant::now), kind: command.kind(), ns, command: shown(command, body), killed, waits: waits::show(), cursor: Mutex::default() };
        srv.ops.lock().unwrap().insert(id, Arc::new(i));
        Some(Listed(srv, id))
    } else {
        cx.run.budget = work::share(BUDGET);
        None
    };
    USED.with_borrow_mut(|u| *u = None);
    let part = cluster_part::part();
    if part == Part::Router {
        mesh::listen();
    }
    exec::begin(&mut cx.run, body);
    let replicated = srv.db.log.replicated();
    expr::set_cluster_time(if replicated { srv.db.log.ts.load(Acquire) } else { 0 });
    let several = replicated && srv.repl.as_ref().is_some_and(|r| r.several());
    let wrote = if replicated { srv.db.log.written() } else { 0 };
    let gone = srv.db.log.gone();
    let right = |cx: &mut Cx| if command.has(UUID_FIRST) && arg.t == STR { cx.ns().and_then(|ns| cx.meant("collectionUUID", &ns)) } else { Ok(()) };
    let r = cx.versioned().and_then(|_| cx.allowed(command.need())).and_then(|_| if test && until.is_none() { failpoint::command(&mut cx) } else { Ok(()) }).and_then(|_| cx.common()).and_then(|_| if part == Part::Shard { shard::enter(&mut cx) } else { Ok(()) }).and_then(|_| if replicated { cx.member().map_err(|e| cx.unsigned(e)) } else { Ok(()) }).and_then(|_| state::start(&mut cx)).and_then(|_| right(&mut cx)).and_then(|_| {
        if test {
            halt = failpoint::write(name, body, seqs, |i| cx.held.as_ref().is_some_and(|h| h.done(cx.stmt(i)).is_some()));
            match halt {
                Halt::Fails(code) => return cx.halted(code, o),
                Halt::After(0) => return Ok(()),
                Halt::After(n) => cx.seqs = some.get_or_init(|| failpoint::cut(seqs, n)),
                Halt::No => {}
            }
        }
        match part {
            Part::None | Part::Config => {}
            Part::Router => return router::run(&mut cx, command.run, o),
            Part::Shard => shard::entered(&mut cx)?,
        }
        loop {
            // a collection that was dropped or renamed in between is looked up again
            match (command.run)(&mut cx, o) {
                Err(e) if e.code == MOVED => o.truncate(mark),
                r => return r,
            }
        }
    });
    // a limit met where no error could be returned: what was found so far is not the answer
    let r = r.and_then(|_| work::check());
    work::end();
    let r = if part == Part::Shard {
        drop(shard::leave());
        r.map_err(|e| shard::explained(&cx, e))
    } else {
        r
    };
    drop(op);
    let moved = matches!(&r, Err(e) if matches!(e.code, OFFLOAD | LATER));
    // Some(true): in a transaction, Some(false): a write that may be sent again
    let txn = if replicated || part == Part::Router && get(body, b"autocommit").is_some() { get(body, b"txnNumber").map(|_| get(body, b"autocommit").is_some()) } else { None };
    if let Some(h) = cx.held.take() {
        // a document that belongs on another shard now has not been changed here, and of a view that is not all here nothing has
        // been read: the router goes on from there
        let why = r.as_ref().err().map(|e| e.code).or(cx.failed.then_some(1)).filter(|c| !matches!(*c, WOULD_CHANGE_OWNING_SHARD | COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD));
        txn::leave(h, name, why, moved);
    }
    let mut unmet = false;
    let failed = match r {
        Err(e) if e.code == OFFLOAD => return Ran::Moves,
        Err(e) if e.code == LATER => {
            waits::over();
            return Ran::Waits(cx.until.unwrap(), if matches!(name, "hello" | "isMaster") { News::Set } else { cx.news.take().map_or(News::Any, News::Of) });
        }
        Err(e) => {
            // a command that got as far as running waits for its concern even so
            let short = match (&cx.concern, &srv.repl) {
                (Some(c), Some(r)) if !crate::commands::check::unread(e.code, name) => r.can_meet(&c.w).err().map(|w| (c, w)),
                _ => None,
            };
            let short = short.map(|(c, w)| {
                let mut o = vec![];
                c.put_error(&w, &mut o);
                o
            });
            let mut e = in_script(e, name, &cx.record.ns.take().unwrap_or_else(|| arg.as_str().map_or_else(|| format!("{db}.$cmd.{name}"), |c| format!("{db}.{c}"))));
            let label = match txn {
                Some(true) if if command.ends_txn() { (txn::transient(e.code) && !txn::retriable(e.code)) && (e.code != NO_SUCH_TRANSACTION || short.is_none()) } else { txn::transient(e.code) || part == Part::Router && crate::sharding::across::transient(e.code) } => "TransientTransactionError",
                Some(t) if txn::retriable(e.code) && (!t || command.ends_txn()) => "RetryableWriteError",
                _ => "",
            };
            let mut labels = vec![];
            if !label.is_empty() {
                labels.push(label);
                if label == "RetryableWriteError" && replicated && srv.db.log.written() == wrote && !cx.fault.hit {
                    labels.push("NoWritesPerformed");
                }
            } else if matches!(e.code, CHANGE_STREAM_FATAL_ERROR | CHANGE_STREAM_HISTORY_LOST | SHARD_REMOVED_ERROR) {
                labels.push("NonResumableChangeStreamError");
            } else if (txn::retriable(e.code) || matches!(e.code, STALE_CONFIG | STALE_EPOCH | RETRY_CHANGE_STREAM | FAILED_TO_SATISFY_READ_PREFERENCE | QUERY_PLAN_KILLED)) && cx.streams() {
                labels.push("ResumableChangeStreamError");
            }
            if txn::overloaded(e.code) {
                labels.push("SystemOverloadedError");
            }
            if let Some(l) = &cx.fault.labels {
                if l.len() > EMPTY.len() {
                    e.extra.raw(ARRAY, b"errorLabels", l);
                }
                let (has, base) = (|s: &str| iter(l).any(|x| x.as_str() == Some(s)), params::int("externalClientBaseBackoffMS"));
                if base > 0 && has("SystemOverloadedError") && has("RetryableError") {
                    e.extra.i64("baseBackoffMS", base);
                }
            } else if !labels.is_empty() && !(part == Part::Router && get(&doc(|o| o.extend_from_slice(&e.extra)), b"errorLabels").is_some()) {
                e.extra.raw(ARRAY, b"errorLabels", &V::array(labels.into_iter().map(V::str)).b);
            }
            e.extra.extend(short.into_iter().flatten());
            if matches!(e.code, NOT_PRIMARY | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY | INTERRUPTED_DUE_TO_REPL_STATE_CHANGE | STEPPED_DOWN)
                && let Some(r) = &srv.repl
            {
                r.put_topology(&mut e.extra);
            }
            fail(&e, o);
            Some(e)
        }
        Ok(()) => {
            if let Some(c) = cx.concern.as_ref().filter(|_| name != "aggregate" || agg_writes(body))
                && let Some(r) = &srv.repl
                && let Err(e) = r.can_meet(&c.w).and_then(|_| if c.most < 0 && c.majority() { err(WRITE_CONCERN_TIMEOUT, "waiting for replication timed out") } else { Ok(()) })
            {
                unmet = true;
                c.put_error(&e, o);
            }
            if let Some(w) = cx.fault.concern.take().filter(|_| command.has(WRITES) && (name != "aggregate" || agg_writes(body))) {
                o.doc("writeConcernError", &w);
                if !cx.ok {
                    o.f64("ok", 1.0);
                    cx.ok = true;
                }
                if let Some(l) = &cx.fault.labels {
                    if l.len() > EMPTY.len() {
                        o.raw(ARRAY, b"errorLabels", l);
                    }
                } else if (txn == Some(false) || command.ends_txn()) && txn::retriable(opt_int(&w, "code", 0) as i32) {
                    o.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
                }
            }
            if !cx.ok {
                o.f64("ok", 1.0);
            }
            None
        }
    };
    if name != "bulkWrite" {
        stats.add(status::OPS + command.op as usize, cx.parts.max(1));
    }
    // what isn't well formed was never the command it names
    match &failed {
        Some(e) if matches!(e.code, TYPE | 40413..=IDL_UNKNOWN_FIELD) => stats.add(status::FAILED, 1),
        _ => stats.command(command.place, failed.is_some()),
    }
    if cx.run.new.is_some() && failed.is_none() {
        seen::plan(&cx);
    }
    if command.sort == Sort::Read {
        let sampled = if pooled { chance::random_u64() % seen::ONE_IN == 0 } else { weight > 0 && stats.get(status::REQUESTS) % (seen::ONE_IN / 16 * 16) == 0 };
        if let Some(t) = start.filter(|_| sampled && failed.is_none()) {
            seen::query(&cx, t.elapsed().as_micros() as i64);
        }
    }
    if name != "explain" {
        stats.add(status::SCANS, cx.run.scans);
        stats.add(status::SORTS, cx.run.sorts);
    }
    if command.sort == Sort::Read && command.op != Op::GetMore {
        // only the first statement of a transaction says how all of it reads
        let level = cx.asks.concern.filter(|_| cx.asks.txn != 1).unwrap_or(0);
        stats.add(status::LEVEL + level + if cx.asks.txn > 0 { status::IN_TXN } else { 0 }, 1);
        if level == 0 && state::has_read_default() {
            events::note(if cx.asks.txn > 0 { Event::TxnReadDefault } else { Event::ReadDefault }, 1);
        }
    }
    if cx.sess.apis != 3 {
        let api = if cx.asks.api { 1 } else { 2 };
        if cx.sess.apis & api == 0 && failed.is_none() {
            cx.sess.apis |= api;
            status::note_api(cx.sess.who.app(), api);
        }
    }
    match &failed {
        Some(e) if e.code == TIMEOUT && get(body, b"maxTimeMS").is_none() => events::note(Event::DefaultTimeout, 1),
        Some(e) if e.code == WRITE_CONFLICT => events::note(Event::Conflict, 1),
        Some(e) if e.code == INTERRUPTED && cx.sess.gone.load(Relaxed) => events::note(Event::Left, 1),
        _ => {}
    }
    if command.sort != Sort::Command {
        for (i, n) in cx.did.into_iter().enumerate().filter(|x| x.1 > 0) {
            stats.add(status::DOCS + i, n as u64);
        }
        if command.sort == Sort::Read || command.op == Op::Other {
            stats.add(status::DOCS + 3, cx.nret as u64);
        }
        stats.add(status::KEYS_SEEN, cx.run.keys);
        stats.add(status::DOCS_SEEN, cx.run.docs);
    }
    if let Some(t) = start.filter(|_| weight > 0) {
        stats.add(status::TIME + command.sort as usize, t.elapsed().as_micros() as u64 * weight);
    }
    // for top
    if let Some(kind) = command.usage {
        if kind == 7
            && failed.is_none()
            && let Ok(ns) = cx.ns()
        {
            _ = srv.db.any(&ns); // it may be new
        }
        let each = match kind {
            3 | 4 => cx.parts.max(1),
            _ if name == "mapReduce" => 2, // MongoDB counts the aggregate that it runs too
            _ => 1,
        };
        USED.with_borrow(|u| {
            let Some(u) = u else { return };
            u.count(kind, each, start.filter(|_| weight > 0).map(|t| (t.elapsed().as_micros() as u64, weight)));
            if cx.run.scans > 0 {
                u.add(2 * USES.len(), cx.run.scans);
            }
        });
    }
    if failed.as_ref().is_some_and(|e| e.code == TIMEOUT) {
        stats.add(status::TIMEOUTS, 1);
    }
    if profiling && !crate::storage::gate::shut() {
        admin::profile(&mut cx, start.unwrap().elapsed() + before, o.len() - mark, failed.as_ref());
    }
    if let Some(took) = crate::commands::recent::slow_since(about, start, before) {
        crate::commands::recent::keep(&mut cx, took, o.len() - mark, failed.as_ref());
    }
    waits::over();
    let exact = opt_str(opt_doc(body, "readConcern"), "level") == Some("linearizable");
    if !several && (exact || cx.concern.as_ref().is_some_and(|c| c.j || c.majority())) {
        cx.lsn = srv.db.log.written();
    }
    if command.is_retryable() || command.ends_txn() || name == "aggregate" && agg_writes(body) {
        srv.wrote();
    } else if !command.has(QUIET) {
        srv.ring();
    }
    if cx.fault.close || matches!(halt, Halt::After(_)) {
        return Ran::Closes;
    }
    let mut owes = None;
    if several {
        let r = srv.repl.as_ref().unwrap();
        let now = srv.db.log.written();
        let ends = command.ends_txn();
        let waits = if exact { true } else { (cx.concern.is_some() || now != wrote && command.has(WRITES)) && (ends || txn != Some(true)) || name == "commitTransaction" };
        if waits && !cx.afar && failed.is_none() && !unmet {
            let mut concern = if exact { None } else { cx.concern.take() }.unwrap_or_else(|| r.usual());
            if exact {
                // what was read is the newest if this member is still primary: a write that reaches a majority proves it
                concern.w = session::W::Mode("majority".into());
                concern.most = work::left().map_or(0, |d| d.as_millis().max(1) as i64);
                if let Err(e) = srv.db.log.put(crate::storage::log::NOTE, 0, 0, &oplog::notice("linearizable read")) {
                    return fail(&e, o);
                }
            }
            let until = (concern.most > 0).then(|| Instant::now() + Duration::from_millis(concern.most as u64));
            cx.lsn = if concern.j && !concern.majority() { now } else { 0 };
            let w = Owed { ts: srv.db.log.last().ts, term: r.term(), concern, until, at: 0, doc: 0, whole: exact, retry: txn == Some(false) || ends, since: Instant::now(), tail: None };
            if !matches!(r.settled(srv, &w), Some(Ok(()))) {
                srv.db.log.ask_sync(srv.db.log.written());
                owes = Some(Box::new(w));
            }
        }
    }
    if replicated {
        // a replica set's own default is to wait for a majority
        let now = srv.db.log.written();
        if !several && now != wrote && srv.awaited() {
            // change streams tell of a write once it is safe
            srv.db.log.ask_sync(now);
            srv.repl.iter().for_each(|r| r.commit(srv));
        }
        if !several && (txn != Some(true) && now != wrote && cx.concern.is_none() && !command.has(QUIET) || name == "commitTransaction" && cx.concern.is_none()) {
            cx.lsn = now;
        }
        let ts = srv.db.log.ts.load(Acquire);
        if ts != 0 {
            let d = o.begin_el(DOC, b"$clusterTime");
            o.raw(TS, b"clusterTime", &ts.max(srv.db.log.clock()).to_le_bytes());
            let g = o.begin_el(DOC, b"signature");
            o.raw(BIN, b"hash", &[&[20, 0, 0, 0, 0][..], &[0; 20]].concat());
            o.i64("keyId", 0);
            o.end(g);
            o.end(d);
            o.raw(TS, b"operationTime", &ts.to_le_bytes());
        }
    }
    if part == Part::Router {
        mesh::put_times(o);
    }
    if gone {
        cx.lsn = 0; // it cannot have written anything, and the reply says so
    }
    if (cx.lsn > 0 || owes.is_some()) && crate::commands::recent::watched() {
        // the reply is held back until the write is safe, by a thread that no longer has the command
        let ns = cx.record.ns.take().unwrap_or_else(|| arg.as_str().map_or_else(|| format!("{db}.$cmd"), |c| format!("{db}.{c}")));
        let tail = waits::Tail { name: name.into(), ns, who: cx.sess.who.clone() };
        match &mut owes {
            Some(w) => w.tail = Some(tail),
            None => waits::set_tail(tail),
        }
    }
    match owes {
        Some(w) => Ran::Owes(cx.lsn, w),
        None => Ran::Done(cx.lsn),
    }
}
/// Does this aggregation end in a stage that writes?
fn agg_writes(body: &[u8]) -> bool {
    get(body, b"pipeline").is_some_and(|p| p.t == ARRAY && iter(p.v).last().is_some_and(|s| s.t == DOC && iter(s.v).next().is_some_and(|k| matches!(k.key, b"$out" | b"$merge"))))
}
/// Does this aggregation begin with $changeStream?
fn is_change_stream(body: &[u8]) -> bool {
    get(body, b"pipeline").is_some_and(|p| p.t == ARRAY && iter(p.v).next().is_some_and(|s| s.t == DOC && get(s.v, b"$changeStream").is_some()))
}
/// Is this a statement of a transaction, with a command that none can hold?
fn barred(command: &Command, body: &[u8]) -> bool {
    get(body, b"autocommit").is_some_and(|a| a.t == BOOL && !a.truthy()) && get(body, b"txnNumber").is_some_and(|n| n.t == I64) && !command.runs_in_txn()
}
/// Takes a command off the list of running ones, however it ends.
struct Listed<'a>(&'a Server, i64);
impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.0.ops.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
        waits::hide();
    }
}
/// A command as others may see it: large parts cut, secrets left out.
pub fn shown(command: &Command, body: &[u8]) -> Vec<u8> {
    let secret = command.has(SECRET);
    let named = cluster_part::part() == Part::Config && get(body, b"$as").is_some();
    if body.len() < 10_000 && !secret && !named {
        return body.to_vec();
    }
    let mut o = Vec::new();
    let d = o.begin();
    for e in iter(body).filter(|e| e.key != b"$as") {
        if secret && matches!(e.key, b"pwd" | b"payload" | b"speculativeAuthenticate" | b"customData") {
            o.raw(STR, e.key, &V::str("xxx").b);
        } else if e.v.len() < 2000 {
            o.el(&e);
        } else {
            o.raw(STR, e.key, &V::str("(too long)").b);
        }
    }
    o.end(d);
    o
}

fn roles_of(cat: &Catalog, s: &Session) -> Vec<(String, String)> {
    if s.ids == [auth::BY_CERT] {
        return s.cert.as_ref().map_or(vec![], |c| c.roles.clone());
    }
    cat.users.iter().filter(|u| s.ids.contains(&u.id)).flat_map(|u| u.roles.clone()).collect()
}
impl<'a> Cx<'a> {
    /// A command that is about to run: it has found, changed and asked for nothing yet.
    #[allow(clippy::too_many_arguments)]
    fn new(srv: &'a Server, sess: &'a mut Session, stats: &'a Stats, body: &'a [u8], seqs: &'a [(&'a str, &'a [u8])], db: &'a str, name: &'a str, arg: El<'a>, run: Run, until: Option<Instant>) -> Cx<'a> {
        let command = table::named(name);
        let name = command.map_or(name, |c| c.name);
        Cx { srv, sess, body, seqs, db, command: command.unwrap_or(&table::NONE), name, arg, run, nret: 0, did: [0; 3], nmod: 0, open: false, afar: false, parts: 0, record: Record::default(), lsn: 0, ok: false, stats, held: None, concern: None, failed: false, retried: vec![], stmts: Default::default(), until, needs: vec![], asks: Asks::default(), fault: Failure::default(), streaming: false, news: None }
    }
    /// Runs a command that this one consists of, for the same user and with the same limits.
    pub fn within<T>(&mut self, db: &str, name: &str, arg: El, body: &[u8], f: impl FnOnce(&mut Cx) -> Res<T>) -> Res<T> {
        let run = std::mem::take(&mut self.run);
        let mut x = Cx::new(self.srv, self.sess, self.stats, body, &[], db, name, arg, run, None);
        let r = f(&mut x);
        self.run = x.run;
        r
    }
    /// Runs a command of the server's own.
    pub fn own<T>(srv: &'a Server, sess: &'a mut Session, stats: &'a Stats, body: &'a [u8], db: &'a str, f: impl FnOnce(&mut Cx) -> Res<T>) -> Res<T> {
        let arg = iter(body).next().unwrap_or(El::MISSING);
        let name = std::str::from_utf8(arg.key).unwrap_or("");
        f(&mut Cx::new(srv, sess, stats, body, &[], db, name, arg, Run::default(), None))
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
    /// Works the signed-in users' rights out again after any change to users or roles.
    pub fn refresh(&mut self) -> Res<()> {
        let v = self.srv.db.people.load(Acquire);
        if self.sess.ver != v {
            if self.sess.ids.iter().any(auth::is_member) {
                (self.sess.privs, self.sess.ver) = (rights::all(), v);
                return Ok(());
            }
            let cat = self.srv.db.catalog()?;
            let s = &mut *self.sess;
            if s.ids != [auth::BY_CERT] {
                s.ids.retain(|id| cat.users.iter().any(|u| u.id == *id && auth::admits(&cat, u, s.client, s.server)));
                s.users = s.ids.iter().filter_map(|id| cat.users.iter().find(|u| u.id == *id)).map(|u| (u.name.clone(), u.db.clone())).collect();
            }
            let roles = roles_of(&cat, s);
            s.privs = rights::privileges(&cat, &roles);
            s.roles = Some(Arc::new(users::listed(&rights::closure(&cat, &roles))));
            self.sess.ver = v;
        }
        expr::set_roles(self.sess.roles.clone());
        Ok(())
    }
    /// Nobody but the server itself changes the trail of what agents did, and only who may see agents reads it.
    fn trail(&self, on: &On, act: &str) -> bool {
        let On::Ns(db, coll) = on else { return true };
        !crate::doors::changes::is_trail(db, coll) || self.own_server() || matches!(act, "find" | "listIndexes" | "collStats" | "indexStats" | "validate") && self.may(&On::Db("$external"), "viewUser")
    }
    fn own_server(&self) -> bool {
        !self.srv.auth || self.sess.ids.iter().any(auth::is_member)
    }
    /// For what reaches a collection by another way than its name.
    pub fn untouched(&mut self, ns: &str) -> Res<()> {
        let on = ns.split_once('.').filter(|(db, coll)| crate::doors::changes::is_trail(db, coll) && !self.own_server());
        on.map_or(Ok(()), |(db, coll)| self.need(On::Ns(db, coll), "update"))
    }
    pub fn may(&self, on: &On, act: &str) -> bool {
        if !self.trail(on, act) {
            return false;
        }
        !self.srv.auth || rights::action(act).is_some_and(|a| rights::allows(&self.sess.privs, on, a)) || users::nobody(self) && matches!(act, "grantRole" | "listDatabases" | "replSetConfigure" | "replSetGetStatus")
    }
    /// The roles given to the signed-in users.
    pub fn roles(&self) -> Res<Vec<(String, String)>> {
        Ok(roles_of(&*self.srv.db.catalog()?, self.sess))
    }
    pub fn need(&mut self, on: On, act: &str) -> Res<()> {
        if self.may(&on, act) {
            return Ok(());
        }
        if self.sess.users.is_empty() {
            return err(UNAUTHORIZED, format!("Command {} requires authentication", self.name));
        }
        err(UNAUTHORIZED, format!("not authorized on {} to execute command {}", self.db, show::json(&El { t: DOC, key: b"", v: &shown(self.command, self.body) })))
    }
    /// Who has no right to it learns that first, and not whether this member would do it.
    fn unsigned(&mut self, e: Err) -> Err {
        if self.srv.auth && matches!(e.code, NOT_PRIMARY | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY) {
            // these look into their rights by themselves
            let r = match self.name {
                "listCollections" => admin::sees_own(self).map(|_| ()),
                "aggregate" => {
                    let at = At { db: self.db, coll: self.arg.as_str() };
                    let p = get(self.body, b"pipeline").unwrap_or(El::MISSING);
                    stage::parse(&p, &at).and_then(|s| may_run(self, &s, &at))
                }
                _ => users::may(self),
            };
            if let Err(e) = r
                && e.code == UNAUTHORIZED
            {
                return e;
            }
        }
        if self.srv.auth && self.sess.users.is_empty() && matches!(e.code, NOT_PRIMARY | NOT_PRIMARY_NO_SECONDARY_OK | NOT_READY) && !users::nobody(self) {
            return Err { code: UNAUTHORIZED, msg: format!("Command {} requires authentication", self.name), extra: vec![] };
        }
        e
    }
    pub fn allowed(&mut self, n: Need) -> Res<()> {
        if !self.srv.auth {
            return Ok(());
        }
        guard::restore(self);
        self.refresh()?;
        if cluster_part::part() == Part::Config && self.sess.ids.iter().any(auth::is_member) {
            guard::act_as(self)?;
        }
        let c = self.arg.as_str().unwrap_or("");
        match n {
            Need::None => Ok(()),
            Need::Signed if self.sess.users.is_empty() && !users::nobody(self) => err(UNAUTHORIZED, format!("Command {} requires authentication", self.name)),
            Need::Signed => Ok(()),
            Need::Ns(a) => self.need(On::Ns(self.db, c), a),
            Need::Db(a) => self.need(On::Db(self.db), a),
            Need::Cluster(a) => self.need(On::Cluster, a),
            Need::Of(a) => self.need(c.split_once('.').map_or(On::Db(c), |(d, c)| On::Ns(d, c)), a),
        }
    }
    /// Takes over the newest cluster time that the client knows of.
    pub fn hears(&self) -> Res<()> {
        if let Some(t) = get(self.body, b"$clusterTime").filter(|e| e.t == DOC).and_then(|e| get(e.v, b"clusterTime")).filter(|e| e.t == TS).map(|e| rd64(e.v))
            && t > if router::on() { mesh::clock() } else { self.srv.db.log.clock() }
        {
            // a time far ahead would leave no room for optimes
            if (t >> 32) as i64 > clock::now_ms() / 1000 + 365 * 86400 {
                return err(CLUSTER_TIME_FAILS_RATE_LIMITER, format!("New $clusterTime, {}, is too far from this node's wall clock time, {}.", t >> 32, clock::now_ms() / 1000));
            }
            if router::on() { mesh::hear(t) } else { self.srv.db.log.advance(t) }
        }
        Ok(())
    }
    /// What only members of a replica set look at: the session, cluster times, and which version to read.
    fn member(&mut self) -> Res<()> {
        self.hears()?;
        let log = &self.srv.db.log;
        oplog::begin(None);
        self.held = txn::enter(self)?;
        if let Some(h) = &self.held {
            oplog::begin(Some(*h.part()));
            if h.in_txn() {
                txn::fits(self)?;
            }
        }
        repl::readable(self)?;
        let rc = opt_doc(self.body, "readConcern");
        if self.name == "getMore" {
            // a cursor goes on as it began
            return if get(rc, b"afterClusterTime").is_some() && self.held.is_none() { err(INVALID_OPTIONS, "afterClusterTime is not allowed for this command") } else { Ok(()) };
        }
        let usual = if state::has_read_default() && self.held.is_none() && self.command.has(READS) && opt_str(rc, "level").is_none() { state::read_default() } else { "" };
        if self.held.is_none() && (!is_empty(rc) || !usual.is_empty()) {
            let level = opt_str(rc, "level").unwrap_or(usual);
            let after = get(rc, b"afterClusterTime").filter(|e| e.t == TS).map_or(0, |e| rd64(e.v));
            // what one member alone holds counts as a majority's once it is on the disk
            let shared = self.srv.repl.is_some();
            if level == "linearizable" && !log.can_write() {
                return err(NOT_PRIMARY, "cannot satisfy linearizable read concern on non-primary node");
            }
            if level == "linearizable" {
                // a transaction may be there already on another shard, where somebody has seen it
                self.srv.db.sessions.promises.decided(&self.srv.db, log.last().ts)?;
            }
            if shared && level == "majority" && !is_change_stream(self.body) {
                if after > log.last().ts && log.can_write() {
                    txn::reach(self.srv, after, "afterClusterTime")?;
                }
                return self.common_view(after, false);
            }
            if let Some(t) = get(rc, b"afterClusterTime").filter(|e| e.t == TS).map(|e| rd64(e.v))
            {
                if t > log.ts.load(Acquire) {
                    if !log.can_write() {
                        waits::sleeps(waits::Why::Members);
                        return self.await_others();
                    }
                    txn::reach(self.srv, t, "afterClusterTime")?;
                }
                self.srv.db.sessions.promises.decided(&self.srv.db, t)?;
            }
            if opt_str(rc, "level") == Some("snapshot") {
                if !matches!(self.name, "find" | "aggregate" | "distinct") {
                    return err(INVALID_OPTIONS, format!("{} command does not support read concern snapshot outside of a transaction", self.name));
                }
                let (at, _) = txn::snapshot_of(self)?;
                if shared && at.is_none() {
                    return self.common_view(after, true);
                }
                if let Some(t) = at.filter(|_| shared) {
                    self.is_common(t)?;
                }
                let snap = txn::snapshot(self, at)?;
                self.keep(&snap);
                self.run.view = Some(View { snap, txn: None, told: true });
            }
        }
        Ok(())
    }
    /// Later commands may ask for the same moment again, also at another member.
    pub fn keep(&self, snap: &crate::storage::log::Snap) {
        if self.srv.db.window.keep(snap, &self.srv.db.dir)
            && let Some(r) = self.srv.repl.as_ref().filter(|r| r.several())
        {
            r.beat_now(&mut r.lock());
        }
    }
    /// Waits until a majority of the members has everything up to `t`. A primary that has been cut off may hold older writes that
    /// are undone later.
    fn is_common(&mut self, t: u64) -> Res<()> {
        let db = &self.srv.db;
        if let Some(r) = self.srv.repl.as_ref().filter(|r| !r.several()) {
            r.commit(self.srv);
        }
        if db.committed.load(Acquire) >= t {
            return Ok(());
        }
        db.log.ask_sync(db.log.written());
        self.await_others()
    }
    /// The command starts over when there is news from the other members, until its time is up.
    fn await_others(&mut self) -> Res<()> {
        Err(self.later(Duration::from_secs(3600)).unwrap_or_else(|| fault(TIMEOUT, "operation exceeded time limit")))
    }
    /// Reads what a majority of the members has, once that includes `after`.
    fn common_view(&mut self, mut after: u64, told: bool) -> Res<()> {
        let db = &self.srv.db;
        if let Some(r) = &self.srv.repl {
            if !r.several() {
                r.commit(self.srv);
            } else if told {
                if !db.window.used() {
                    self.run.heavy()?; // it waits for the others
                    if db.window.opens(&db.log, &db.dir) {
                        r.all_remember(self.srv);
                    }
                }
                after = after.max(db.window.start());
            }
        }
        let safe = db.committed.load(Acquire);
        if safe >= after
            && safe > 0
            && let Some(snap) = db.log.snapshot(Some(safe))
        {
            db.sessions.promises.decided(db, snap.ts)?;
            if told {
                self.keep(&snap);
            }
            self.run.view = Some(View { snap, txn: None, told });
            return Ok(());
        }
        db.log.ask_sync(db.log.written());
        waits::sleeps(waits::Why::Members);
        self.await_others()
    }
    /// Must clients name a version of the API, and has this one not? Other members of a cluster need not.
    fn versioned(&self) -> Res<()> {
        let own = self.name.starts_with('_') || self.name.starts_with("replSet") || matches!(cluster_part::part(), Part::Shard | Part::Config);
        if params::NEEDS_API.load(Relaxed) && !own && get(self.body, b"apiVersion").is_none() {
            return err(498870, "The apiVersion parameter is required, please configure your MongoClient's API version");
        }
        Ok(())
    }
    /// Does it read a change stream?
    pub fn streams(&self) -> bool {
        self.streaming || self.name == "aggregate" && is_change_stream(self.body)
    }
    /// The answer of a write whose first statement a fail point stopped.
    fn halted(&mut self, code: i32, o: &mut Vec<u8>) -> Res<()> {
        let msg = "Failing write due to failpoint. The write must not be reflected.";
        if self.name.eq_ignore_ascii_case("findAndModify") {
            return err(code, msg);
        }
        self.failed = true;
        o.i32("n", 0);
        o.raw(ARRAY, b"writeErrors", &V::array([V::new(DOC, &doc(|o| {
            o.i32("index", 0);
            o.i32("code", code);
            o.str("errmsg", msg);
        }))]).b);
        Ok(())
    }
    /// Has the command waited already, and now runs again?
    pub fn waited(&self) -> bool {
        self.until.is_some()
    }
    /// The error that makes a command wait for news, for `most` or maxTimeMS at the longest. None: it has waited long enough.
    pub fn later(&mut self, most: Duration) -> Option<Err> {
        let until = *self.until.get_or_insert_with(|| Instant::now() + most);
        let until = self.run.deadline.map_or(until, |d| d.min(until));
        self.until = Some(until);
        (Instant::now() < until).then(|| Err { code: LATER, msg: String::new(), extra: vec![] })
    }
    /// The number of a statement in its retryable write.
    pub fn stmt(&self, i: usize) -> i32 {
        match get(self.body, b"stmtIds") {
            Some(a) if a.t == ARRAY => self.stmts.get_or_init(|| iter(a.v).map(|e| e.as_i64().map(|n| n as i32)).collect()).get(i).copied().flatten().unwrap_or(i as i32),
            _ => opt_int(self.body, "stmtId", 0) as i32 + i as i32,
        }
    }
    /// Has this statement been carried out by an earlier copy of the command? Otherwise what it writes will bear its number.
    fn done(&mut self, i: usize) -> Option<txn::Done> {
        let h = self.held.as_ref()?;
        let n = self.stmt(i);
        let d = h.done(n);
        if d.is_some() { self.retried.push(n) } else { oplog::statement(n, 0) }
        d
    }
    /// The same for a statement that moved a document to another shard.
    fn moved_on(&mut self, i: usize) -> Res<Option<Vec<u8>>> {
        if self.held.as_ref().is_none_or(|h| h.in_txn()) {
            return Ok(None);
        }
        let n = self.stmt(i);
        let d = shard::moved_on(self, n)?;
        if d.is_some() {
            self.retried.push(n);
        }
        Ok(d)
    }
    /// The answer to a findAndModify that changed `d.pre` into `d.post`.
    pub fn put_modified(&self, d: &[u8], new: bool, proj: &Option<Proj>, m: &M, o: &mut Vec<u8>) -> Res<()> {
        let l = o.begin_el(DOC, b"lastErrorObject");
        o.i32("n", 1);
        o.bool("updatedExisting", true);
        o.end(l);
        o.raw(DOC, b"value", &[]);
        exec::emit(opt_doc(d, if new { "post" } else { "pre" }), proj, m, o)
    }
    fn did(&mut self, i: usize) {
        if self.held.is_some() {
            let n = self.stmt(i);
            self.held.as_mut().unwrap().did(n);
        }
    }
    /// How an answer to a write begins.
    fn put_n(&mut self, n: i64, errs: WriteErrors, o: &mut Vec<u8>) {
        o.int("n", if self.silent() { 0 } else { n });
        self.put_last(o);
        errs.finish(self, o);
        self.put_retried(o);
    }
    /// The same for bulkWrite, after its own counts.
    pub fn end_write(&mut self, failed: bool, o: &mut Vec<u8>) {
        self.failed |= failed;
        self.put_last(o);
        self.put_retried(o);
    }
    fn put_last(&self, o: &mut Vec<u8>) {
        if self.held.as_ref().is_none_or(|h| !h.in_txn())
            && !self.silent()
            && let Some(r) = &self.srv.repl
        {
            r.put_last(self.srv, o);
        }
    }
    fn put_retried(&self, o: &mut Vec<u8>) {
        if !self.retried.is_empty() {
            o.raw(ARRAY, b"retriedStmtIds", &V::array(self.retried.iter().map(|n| V::i32(*n))).b);
        }
    }
    /// The client does not want to know how it went.
    pub fn silent(&self) -> bool {
        self.concern.as_ref().is_some_and(|c| c.w == W::N(0) && !c.j)
    }
    fn in_txn(&self) -> bool {
        self.held.as_ref().is_some_and(|h| h.in_txn()) || crate::sharding::across::on()
    }
    /// Does a write stop at the first statement that fails?
    pub fn ordered(&self) -> bool {
        self.in_txn() || opt_bool(self.body, "ordered", true)
    }
    /// The numbers of a retryable write's statements have to be as many as those.
    pub fn check_stmts(&self, n: usize) -> Res<()> {
        let Some(ids) = get(self.body, b"stmtIds").filter(|a| a.t == ARRAY) else { return Ok(()) };
        if get(self.body, b"stmtId").is_some_and(|e| !e.is_nullish()) {
            return err(INVALID_OPTIONS, "May not specify both stmtId and stmtIds in write command.");
        }
        if let Some(i) = ids.items().filter_map(|e| e.as_i64()).find(|i| *i < -1) {
            return err(INVALID_OPTIONS, format!("Statement id must be non-negative. Got {i}"));
        }
        let mut seen = HashSet::new();
        // -1 stands for none
        if let Some(twice) = ids.items().filter_map(|e| e.as_i64()).find(|&i| i != -1 && !seen.insert(i)) {
            return err(INVALID_OPTIONS, format!("Statement ids must be unique within a write command. Found duplicate statement id {twice}"));
        }
        let k = ids.items().count();
        if k != n {
            return err(INVALID_LENGTH, format!("Number of statement ids must match the number of batch entries. Got {k} statement ids but {n} operations. Statement ids: {}", show::json(&ids)));
        }
        Ok(())
    }
    /// Refuses a collection that is not the one the client means by the UUID it gives in `key`.
    pub fn meant(&self, key: &str, ns: &str) -> Res<()> {
        self.meant_in(self.body, key, ns)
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
    /// Refuses options that would change results if they were passed over.
    fn common(&mut self) -> Res<()> {
        names(self.command, self.body)?;
        if let Some((k, _)) = self.seqs.iter().find(|s| !takes(self.command, s.0.as_bytes())) {
            return unknown(self.name, k.as_bytes());
        }
        check::once(self.name, self.body)?;
        expr::set_given(vec![]);
        let strict = self.command.has(STABLE) && get(self.body, b"apiStrict").is_some_and(|x| x.truthy());
        work::set_strict(strict);
        for e in iter(self.body) {
            if strict {
                stable(self.name, &e)?;
            }
            check::option(self.command, &e, self.body)?;
            match e.key {
                b"let" => expr::set_given(e.items().map(|e| String::from_utf8_lossy(e.key).into_owned()).collect()),
                b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" if e.t == NULL => {}
                b"readConcern" => {
                    session::read_concern(self, &e)?;
                    self.asks.concern = status::read_level(e.v);
                }
                b"lsid" => {
                    session::check_own(self, &e)?;
                    if let Some(i) = get(e.v, b"id").filter(|_| e.t == DOC) {
                        seen::session(self, &i.v[5..]);
                    }
                }
                b"$clusterTime" => session::cluster_time(self.name, &e)?,
                b"apiVersion" if e.as_str() != Some("1") => return err(API_VERSION_ERROR, "API version must be \"1\""),
                b"apiStrict" | b"apiDeprecationErrors" if get(self.body, b"apiVersion").is_none() => return err(4886600, "Provided apiStrict and/or apiDeprecationErrors without passing apiVersion"),
                b"apiStrict" if e.truthy() && (!self.command.has(STABLE) || self.arg.key != self.name.as_bytes()) => return Err(not_stable(self.command, &String::from_utf8_lossy(self.arg.key))),
                b"txnNumber" | b"autocommit" | b"startTransaction" if e.is_nullish() => {}
                b"txnNumber" if e.t != I64 => return err(TYPE, format!("BSON field '{}.txnNumber' is the wrong type '{}', expected type 'long'", self.name, type_name(e.t))),
                b"autocommit" | b"startTransaction" if e.t != BOOL => return err(TYPE, format!("BSON field '{}.{}' is the wrong type '{}', expected type 'bool'", self.name, String::from_utf8_lossy(e.key), type_name(e.t))),
                b"autocommit" if !self.has("txnNumber") => return err(INVALID_OPTIONS, "'autocommit' field requires a transaction number to also be specified"),
                b"startTransaction" if !self.has("autocommit") => return err(INVALID_OPTIONS, "'startTransaction' field requires 'autocommit' field to also be specified"),
                b"txnNumber" | b"autocommit" | b"startTransaction" if !self.srv.db.log.replicated() && !router::on() => return err(ILLEGAL_OPERATION, server::no_set("Transaction numbers are only allowed on a replica set member or mongos")),
                b"apiVersion" => self.asks.api = true,
                b"autocommit" => self.asks.txn |= 1,
                b"startTransaction" => self.asks.txn |= 2,
                b"bypassDocumentValidation" if e.truthy() && self.name != "bulkWrite" => {
                    let c = self.arg.as_str().unwrap_or("");
                    self.need(On::Ns(self.db, c), "bypassDocumentValidation")?;
                }
                b"writeConcern" => {
                    let c = Concern::parse(&e, self.name)?;
                    if !e.is_nullish() && (!self.command.has(WRITES) || self.name == "setClusterParameter") {
                        return err(INVALID_OPTIONS, "Command does not support writeConcern");
                    }
                    if self.srv.repl.is_none() && !router::on() {
                        c.alone()?;
                    }
                    self.concern = Some(c);
                }
                _ => {}
            }
        }
        Ok(())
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
    /// The statements of an update or delete. After the first change a command has to stay on its thread, so a list
    /// that may take long moves to the pool before it starts.
    fn many(&mut self, name: &str) -> Res<Docs<'a>> {
        let (mut d, n) = self.docs(name)?;
        work::listed(n, LIST, LONG_LIST)?;
        self.check_stmts(n)?;
        // all of them before the first one changes anything
        d.try_for_each(|s| statement(self.name, s))?;
        let (d, _) = self.docs(name)?;
        if n > 1 && !self.docs(name)?.0.all(|s| by_id(opt_doc(s, "q"))) {
            self.run.heavy()?;
        }
        Ok(d)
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
        for e in get(from, b"let").iter().flat_map(|l| l.items()) {
            expr::set_known(&v);
            v.push(one(e)?);
        }
        expr::set_known(&v);
        Ok(v)
    }
    pub fn filter(&self, e: Option<El>) -> Res<M> {
        self.filter_with(e, None)
    }
    /// `vars`: the variables it may use, if they are not just the command's.
    fn filter_with(&self, e: Option<El>, vars: Option<&[(String, V<'static>)]>) -> Res<M> {
        let Some(e) = e else { return Ok(shard::narrow(M::True)) };
        if e.t != DOC {
            return err(TYPE, format!("BSON field '{}.filter' is the wrong type '{}', expected type 'object'", self.name, type_name(e.t)));
        }
        // a filter may ask for scores, but it has none
        let mut m = self.stocked(meta::knowing(meta::ANY, || query::parse_filter(e.v))?)?;
        if m.has_expr() {
            let vars = vars.map_or_else(|| self.vars(self.body), |v| Ok(v.to_vec()))?;
            if !vars.is_empty() {
                m.bind(&vars);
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
            Cursor::open(db, c, Query::default(), &mut run)?.each(db, &mut run, &mut |_, x| js::stored(x, &mut all).map(|()| true))?;
        }
        all.end(d);
        Ok(all)
    }
    fn stocked(&self, mut m: M) -> Res<M> {
        if m.scripts() {
            m.stock(&self.stored()?);
        }
        Ok(m)
    }
}
// ---- reading ----

/// Checks what the types of find's options do not say.
fn find_options(b: &[u8]) -> Res<()> {
    if get(b, b"writeConcern").is_some_and(|e| e.t == DOC) {
        return err(INVALID_OPTIONS, "Command does not support writeConcern");
    }
    if opt_bool(b, "awaitData", false) && !opt_bool(b, "tailable", false) {
        return err(PARSE, "Cannot set 'awaitData' without also setting 'tailable'");
    }
    Ok(())
}
/// The name of a field to sort by, as MongoDB takes them.
fn field_path(s: &str) -> Res<()> {
    if s.is_empty() {
        return err(40352, "FieldPath cannot be constructed with empty string");
    }
    if s.ends_with('.') {
        return err(40353, "FieldPath must not end with a '.'.");
    }
    if s.len() > 400 && s.split('.').count() > 200 {
        return err(OVERFLOW, "FieldPath is too long");
    }
    for part in s.split('.') {
        if part.is_empty() {
            return err(15998, format!("{USE} be empty strings."));
        }
        if expr::bad_dollar(part) {
            return err(16410, format!("{USE} start with '$', given '{part}'."));
        }
    }
    Ok(())
}
pub fn projection(b: &[u8], vars: &[(String, V<'static>)]) -> Res<Option<Proj>> {
    match get(b, b"projection") {
        Some(p) if p.t == DOC && !is_empty(p.v) => {
            let mut p = expr::folding("", || Proj::parse(p.v, true))?;
            if !vars.is_empty() {
                p.bind(vars);
            }
            Ok(Some(p))
        }
        _ => Ok(None),
    }
}
/// What a router wants to know of each document.
fn told(b: &[u8]) -> u8 {
    if cluster_part::part() == Part::Shard { opt_int(b, "_asks", 0) as u8 } else { 0 }
}
pub fn find_query(cx: &Cx, b: &[u8]) -> Res<(Query, Option<Proj>)> {
    find_options(b)?;
    let vars = cx.vars(b)?;
    let filter = cx.filter(get(b, b"filter"))?;
    let known = meta::of_filter(&filter);
    let (sort, by) = meta::knowing(known, || meta::asking(|| sort(b, "sort")))?;
    let sorted = if sort.is_empty() { 0 } else { meta::SORT };
    let (proj, asks) = meta::knowing(known | sorted | meta::FIND, || meta::asking(|| projection(b, &vars)))?;
    if (filter.computes() || asks_expr(opt_doc(b, "filter"))) && proj.as_ref().is_some_and(Proj::positional) {
        return err(QUERY_FEATURE_NOT_ALLOWED, "$expr is not allowed in this context");
    }
    if filter.scripts() && proj.as_ref().is_some_and(Proj::positional) {
        return bad("$where is not allowed in this context");
    }
    let (skip, limit) = (opt_int(b, "skip", 0), opt_int(b, "limit", 0));
    natural(&sort, b)?;
    let keys = opt_bool(b, "returnKey", false);
    let fields = proj.as_ref().filter(|_| !keys).and_then(|p| p.covered_fields());
    let bounds = match ["min", "max"].map(|k| opt_doc(b, k)) {
        [a, z] if is_empty(a) && is_empty(z) => None,
        [a, z] => {
            let names = |d| iter(d).map(|e| e.key.to_vec()).collect::<Vec<_>>();
            if !is_empty(a) && !is_empty(z) && names(a) != names(z) {
                return err(51176, "min and max must have the same field names");
            }
            Some(Box::new([a.to_vec(), z.to_vec()]))
        }
    };
    let mut q = Query { filter, sort, skip, limit, hint: hint(b)?, fields, proj: state::projection(b), nulls: true, keys, bounds, asks: asks | by };
    if q.any_order() {
        q.fields = None; // in the order of the documents, not of an index
    }
    Ok((q, if keys { sort_keys(opt_doc(b, "projection"))? } else { proj }))
}
/// Is there an $expr, even one that is always true?
fn asks_expr(filter: &[u8]) -> bool {
    iter(filter).any(|e| e.key == b"$expr" || matches!(e.key, b"$and" | b"$or" | b"$nor") && e.items().any(|x| x.t == DOC && asks_expr(x.v)))
}
/// What returnKey leaves of a projection: the fields that show the sort key.
fn sort_keys(projection: &[u8]) -> Res<Option<Proj>> {
    let mut o = vec![];
    let d = o.begin();
    iter(projection).filter(|e| e.t == DOC && opt_str(e.v, "$meta") == Some("sortKey")).for_each(|e| o.el(&e));
    o.end(d);
    if is_empty(&o) { Ok(None) } else { meta::knowing(meta::SORT, || Proj::add_fields(&El { t: DOC, key: b"", v: &o }, "$addFields")).map(Some) }
}
/// {_id: value} and nothing else: skips the planner.
fn plain_id(b: &[u8]) -> Option<El<'_>> {
    let mut id = None;
    for e in iter(b) {
        match e.key {
            b"find" | b"limit" | b"singleBatch" | b"batchSize" | b"lsid" | b"$db" | b"projection" | b"$readPreference" | b"maxTimeMS" | b"$clusterTime" | b"readConcern" | b"apiVersion" => {}
            b"filter" => {
                let mut it = iter(e.v);
                let x = it.next().filter(|x| x.key == b"_id" && !matches!(x.t, DOC | ARRAY | REGEX | UNDEF))?;
                if it.next().is_some() {
                    return None;
                }
                id = Some(x);
            }
            _ => return None,
        }
    }
    id
}
fn find(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (srv, b) = (cx.srv, cx.body);
    let ns = cx.ns()?;
    let coll = find_any(&srv.db, &cx.run, &ns)?;
    find_options(b)?;
    collate("find", b, coll.as_deref())?;
    let oplog = ns == "local.oplog.rs" && srv.db.log.replicated();
    let series = coll.as_ref().is_some_and(|c| c.series);
    if series {
        query::unordered(cx.filter(get(b, b"filter").filter(|f| !f.is_nullish()))?)?;
    }
    if series || coll.as_ref().is_some_and(|c| c.is_view()) || oplog || coll.is_none() && users::system(cx, cx.arg.as_str().unwrap())?.is_some() {
        for k in ["min", "max", "returnKey", "showRecordId"] {
            if get(b, k.as_bytes()).is_some_and(|e| if e.t == DOC { !is_empty(e.v) } else { e.truthy() }) {
                return err(INVALID_PIPELINE_OPERATOR, format!("Option {k} not supported in aggregation."));
            }
        }
        if opt_bool(b, "tailable", false) && !oplog {
            return err(INVALID_PIPELINE_OPERATOR, "Tailable cursors are not supported in aggregation.");
        }
    }
    if !series && (coll.as_ref().is_some_and(|c| c.is_view()) || oplog || coll.is_none() && users::system(cx, cx.arg.as_str().unwrap())?.is_some()) {
        let p = users::stages(b)?;
        let mut all = vec![];
        let d = all.begin();
        all.str("aggregate", cx.arg.as_str().unwrap());
        all.raw(ARRAY, b"pipeline", &p.b);
        for k in ["collation", "hint", "let", "tailable"] {
            if let Some(e) = get(b, k.as_bytes()) {
                all.el(&e);
            }
        }
        if let Some(s) = get(b, b"sort").filter(|s| s.t == DOC && get(s.v, b"$natural").is_some()) {
            all.doc("hint", s.v);
        }
        all.end(d);
        let (a, ns) = open_agg(cx, &all)?;
        return open_cursor(cx, Kind::Agg(Box::new(a)), ns, opt_int(b, "batchSize", 101).max(0) as usize, opt_bool(b, "singleBatch", false), false, o);
    }
    if let Some(id) = plain_id(b).filter(|_| !opt_doc(b, "projection").windows(5).any(|w| w == b"$meta")).filter(|_| cx.run.view.is_none() && !shard::narrowed() && !coll.as_ref().is_some_and(|c| c.series)) {
        let proj = match get(b, b"projection") {
            Some(p) if p.t == DOC && !is_empty(p.v) => Some(expr::folding("", || Proj::parse(p.v, true))?),
            _ => None,
        };
        let c = o.begin_el(DOC, b"cursor");
        let a = o.begin_el(ARRAY, b"firstBatch");
        cx.run.plan.push_str("IDHACK");
        if let Some(coll) = coll {
            let mut d = coll.look()?;
            let mut tries = 0;
            while tries < exec::TRIES && d.lacks_id(&srv.db.log, &id, &mut cx.run.cold) {
                drop(d);
                cx.run.tick(0)?;
                d = coll.look()?;
                tries += 1;
            }
            if let Some(rid) = d.find_id(&srv.db.log, &id) {
                cx.run.keys = 1;
                o.raw(DOC, b"0", &[]);
                let doc = d.doc(&srv.db.log, rid).unwrap();
                crate::base::spare::room(o, doc.len() + 64);
                exec::emit(doc, &proj, &M::True, o).map_err(|e| e.during("find", &ns))?;
                cx.run.docs = 1;
                cx.nret = 1;
            }
        }
        o.end(a);
        o.i64("id", 0);
        o.str("ns", &ns);
        o.end(c);
        return Ok(());
    }
    let (mut q, proj) = find_query(cx, b)?;
    q.asks |= told(b);
    let single = opt_bool(b, "singleBatch", false);
    let tail = opt_bool(b, "tailable", false);
    if coll.as_ref().is_some_and(|c| c.series) {
        query::unordered_too(&q.filter)?;
    }
    if tail && coll.as_ref().is_some_and(|c| c.series) {
        return err(INVALID_PIPELINE_OPERATOR, "Tailable cursors are not supported in aggregation.");
    }
    if tail {
        if single {
            return bad("cannot use tailable option with the 'singleBatch' option");
        }
        if !q.sort.is_empty() && (q.sort[0].0.s != "$natural" || q.sort[0].1) {
            return bad("cannot use tailable option with a sort other than {$natural: 1}");
        }
        if q.filter.has_text() {
            return bad("text and tailable cursor not allowed in same query");
        }
        if q.filter.near().is_some() {
            return bad("Tailable cursors and geo $near cannot be used together");
        }
        q.hint = Some(doc(|o| o.doc("", &doc(|o| o.i32("$natural", 1)))));
    }
    let batch = opt_int(b, "batchSize", 101);
    fits(&q.filter, coll.as_deref(), &ns, true)?;
    let Some(coll) = coll else {
        cx.run.plan.push_str("EOF");
        return open_cursor(cx, Kind::List(vec![], 0), ns, 0, true, false, o);
    };
    let rids = opt_bool(b, "showRecordId", false) && !q.keys && !get(opt_doc(b, "projection"), b"$recordId").is_some_and(|e| !e.truthy());
    let light = matches!(q.filter, M::True) && q.sort.is_empty() && proj.is_none() && !q.keys && q.asks == 0;
    cx.run.on_disk = opt_bool(b, "allowDiskUse", params::on("allowDiskUseByDefault"));
    let mut cu = Cursor::open(&srv.db, coll, q, &mut cx.run).map_err(|e| e.sorting("find", &ns))?;
    cu.rids = rids;
    if tail {
        cu.follow()?;
    }
    open_cursor(cx, Kind::Find(Box::new(cu), proj), ns, batch as usize, single, light, o)
}
fn end_txn(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(h) = &mut cx.held else { return err(ILLEGAL_OPERATION, server::no_set("Transaction numbers are only allowed on a replica set member or mongos")) };
    if cx.name == "abortTransaction" { txn::rollback(h) } else { txn::commit(h).map(|_| ()) }
}
/// The collections a pipeline on `from` reads, and the right that takes for each.
pub fn reads(db: &str, from: &str, p: &El) -> Res<Vec<agg::Need>> {
    let mut v = vec![];
    let at = At { db, coll: Some(from) };
    stage::rights(&stage::parse(p, &at)?, &at, &mut v);
    Ok(v)
}
/// {"": {}}: a stage's argument when there is none.
fn empty_element() -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.doc("", EMPTY);
    o.end(d);
    o
}
pub fn may_upsert(cx: &mut Cx) -> Res<()> {
    if cx.srv.auth && cx.docs("updates")?.0.any(|s| opt_bool(s, "upsert", false)) {
        cx.need(On::Ns(cx.db, cx.arg.as_str().unwrap_or("")), "insert")?;
    }
    Ok(())
}
pub fn may_modify(cx: &mut Cx) -> Res<()> {
    let (remove, up) = (opt_bool(cx.body, "remove", false), opt_bool(cx.body, "upsert", false));
    [remove.then_some("remove"), (!remove).then_some("update"), up.then_some("insert")].into_iter().flatten().try_for_each(|a| cx.need(On::Ns(cx.db, cx.arg.as_str().unwrap_or("")), a))
}
/// Checks the rights a pipeline needs, and notes them for the batches to come.
pub fn may_run(cx: &mut Cx, stages: &[Stage], at: &At) -> Res<()> {
    match stages.first() {
        Some(Stage::Source(n, e)) if matches!(&n[..], "$listLocalSessions" | "$listSessions") && get(e, b"").is_some_and(|e| opt_bool(e.v, "allUsers", false)) => cx.need(On::Cluster, "listSessions")?,
        Some(Stage::Source(n, _)) if n == "$querySettings" => cx.need(On::Cluster, "querySettings")?,
        Some(Stage::Source(n, _)) if n == "$queryStats" => cx.need(On::Cluster, "queryStatsRead")?,
        Some(Stage::Source(n, _)) if n == "$listCatalog" => cx.need(On::Cluster, "listDatabases")?,
        Some(Stage::Source(n, e)) if n == "$changeStream" => {
            let all = get(e, b"").is_some_and(|e| opt_bool(e.v, "allChangesForCluster", false));
            for a in ["changeStream", "find"] {
                match at.coll {
                    Some(c) => cx.needs.push((at.db.into(), c.into(), a)),
                    None => cx.need(On::Db(if all { "" } else { at.db }), a)?,
                }
            }
        }
        Some(Stage::Source(n, _)) if let Some(a) = [("$collStats", "collStats"), ("$indexStats", "indexStats"), ("$planCacheStats", "planCacheRead")].iter().find(|x| x.0 == n) => cx.needs.push((at.db.into(), at.coll.unwrap_or("").into(), a.1)),
        _ => {}
    }
    stage::rights(stages, at, &mut cx.needs);
    cx.needs.clone().iter().try_for_each(|(db, c, act)| cx.need(On::Ns(db, c), act))
}
/// Refuses a view that is on too many others, or reads such a one, before anything runs.
fn deep(cx: &Cx, db: &str, name: &str, seen: &mut Vec<String>) -> Res<()> {
    let ns = format!("{db}.{name}");
    if seen.contains(&ns) {
        return Ok(());
    }
    seen.push(ns.clone());
    let (mut on, mut depth) = (ns.clone(), 0);
    while let Some(v) = find_any(&cx.srv.db, &cx.run, &on)?.and_then(|c| c.options().view.clone()) {
        depth += 1;
        if depth >= 20 {
            return err(VIEW_DEPTH_LIMIT_EXCEEDED, format!("Failed to resolve view '{ns} :: caused by :: View depth too deep or view cycle detected; maximum depth is 20"));
        }
        for (db, c, _) in reads(db, &v.on, &El { t: ARRAY, key: b"", v: &v.pipeline })?.iter().filter(|r| r.2 == "find") {
            deep(cx, db, c, seen)?;
        }
        on = format!("{db}.{}", v.on);
    }
    Ok(())
}
pub fn open_agg(cx: &mut Cx, body: &[u8]) -> Res<(Agg, String)> {
    let srv = cx.srv;
    let from = get(body, b"aggregate").and_then(|e| e.as_str());
    let p = get(body, b"pipeline").unwrap_or(El::MISSING);
    let coll = from.map_or(Ok(None), |n| find_any(&srv.db, &cx.run, &format!("{}.{n}", cx.db)))?;
    if let Some(v) = coll.as_deref().filter(|c| c.is_view())
        && collation("aggregate", body)?.is_some_and(|r| !collation::same(r, v.rule))
    {
        return err(OPTION_NOT_SUPPORTED_ON_VIEW, "Cannot override a view's default collation");
    }
    // a change stream does not take on the collation of its collection
    let stream = is_change_stream(body);
    collate("aggregate", body, coll.as_deref().filter(|_| !stream))?;
    let rule = collation::current();
    let at = At { db: cx.db, coll: from };
    // MongoDB looks at the names of the stages first
    let vars = cx.vars(body);
    let read = stage::parse(&p, &at);
    if !matches!(&read, Err(e) if matches!(e.code, 40323 | 40324)) {
        vars?;
    }
    let mut stages = read?;
    meta::place(&mut stages, told(body));
    let ns = at.ns();
    let mut read = vec![];
    if stages.iter().any(|s| matches!(s, Stage::Lookup(_) | Stage::Union(..) | Stage::Facet(_) | Stage::Step(_))) && !crate::sharding::router::on() {
        stage::rights(&stages, &at, &mut read);
    }
    for (db, c, _) in read.iter().filter(|r| r.2 == "find" && Some(&r.1[..]) != from) {
        let ns = format!("{db}.{c}");
        if find_any(&srv.db, &cx.run, &ns)?.is_some_and(|v| v.is_view() && !collation::same(rule, v.rule)) {
            return err(OPTION_NOT_SUPPORTED_ON_VIEW, format!("Cannot override a view's default collation{ns}"));
        }
    }
    read.iter().filter(|r| r.2 == "find").try_for_each(|r| deep(cx, &r.0, &r.1, &mut vec![]))?;
    if srv.auth {
        may_run(cx, &stages, &at)?;
    }
    if let Some(agg::Stage::Source(n, _)) = stages.first()
        && n == "$changeStream"
        && let Some(n) = from.filter(|n| n.starts_with("system."))
    {
        return err(INVALID_NAMESPACE, format!("$changeStream may not be opened on the internal {}.{n} collection", cx.db));
    }
    let mut made = None;
    if let Some(Stage::Source(n, e)) = stages.first()
        && n != "$changeStream"
    {
        made = Some(admin::source(cx, n, &get(e, b"").unwrap_or(El::MISSING))?);
    } else if let Some(d) = from.filter(|_| !stages.first().is_some_and(Stage::source)).map_or(Ok(None), |n| users::system(cx, n))? {
        stages.insert(0, Stage::Source("$system".into(), empty_element()));
        made = Some(d);
    } else if let Some(c) = coll.as_deref().filter(|c| !c.is_view() && p.items().next().is_some_and(|s| get(s.v, b"$planCacheStats").is_some())) {
        made = Some(seen::list_plans(cx, c)?);
        stages[0] = Stage::Source("$planCacheStats".into(), empty_element());
    }
    if let Some(agg::Stage::Source(n, e)) = stages.first()
        && n == "$changeStream"
    {
        if coll.as_deref().is_some_and(Coll::is_view) {
            return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {ns} is a view, not a collection"));
        }
        if let Some(l) = opt_str(opt_doc(body, "readConcern"), "level").filter(|l| *l != "majority") {
            return err(INVALID_OPTIONS, format!("Command aggregate does not support {{ readConcern: {{ level: \"{l}\", provenance: \"clientSupplied\" }} }} :: caused by :: Aggregation stage $changeStream cannot run with a readConcern other than 'majority'. Current readConcern: {l}"));
        }
        let s = Stream::open(&srv.db, cx.db, from, &get(e, b"").unwrap())?;
        follow::check_stages(&p)?;
        stages.remove(0);
        return Ok((Agg::follow(Tap::Stream(Box::new(s.filtered(stages.first()))), stages)?, ns));
    }
    if cx.db == "local" && from == Some("oplog.rs") && srv.db.log.replicated() && !stages.first().is_some_and(Stage::source) {
        let first = p.items().next().and_then(|s| get(s.v, b"$match")).filter(|m| m.t == DOC).map_or(EMPTY, |m| m.v);
        let hint = opt_doc(body, "hint");
        let t = follow::Oplog::open(&srv.db, first, opt_int(hint, "$natural", 1) < 0, opt_bool(body, "tailable", false))?;
        return Ok((Agg::follow(Tap::Oplog(t), stages)?, ns));
    }
    shard::reads(cx.db, &p)?;
    let ours = shard::narrow(M::True);
    if made.is_none() && !matches!(ours, M::True) && !stages.first().is_some_and(Stage::source) {
        stages.insert(0, agg::Stage::Match(ours));
    }
    let mut env = Env::new(srv, &mut cx.run, cx.db);
    let a = Agg::open(&mut env, from, stages, hint(body)?, &mut |_, _| Ok(made.take().unwrap_or_default())).map_err(|e| e.sorting("aggregate", &ns))?;
    Ok((a, ns))
}
/// $out and $merge can't go with a linearizable read.
pub fn exact_out(b: &[u8]) -> Res<()> {
    let out = get(b, b"pipeline").and_then(|p| p.items().filter_map(|s| iter(s.v).next()).find(|s| matches!(s.key, b"$out" | b"$merge")).map(|s| String::from_utf8_lossy(s.key).into_owned()));
    match out.filter(|_| opt_str(opt_doc(b, "readConcern"), "level") == Some("linearizable")) {
        Some(s) => err(INVALID_OPTIONS, format!("Command aggregate does not support {{ readConcern: {{ level: \"linearizable\", provenance: \"clientSupplied\" }} }} :: caused by :: {s} cannot be used with a 'linearizable' read concern level")),
        None => Ok(()),
    }
}
fn aggregate(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"pipeline").is_none() {
        return err(IDL_FAILED_TO_PARSE, "BSON field 'aggregate.pipeline' is missing but a required field");
    }
    if opt_bool(cx.body, "explain", false) {
        if get(cx.body, b"writeConcern").is_some() {
            return err(PARSE, "Aggregation explain does not support the 'writeConcern' option");
        }
        return explain::explain_of(cx, cx.body, true, o);
    }
    match cx.arg.as_str() {
        Some(_) => _ = cx.ns()?,
        _ if cx.arg.is_num() && (cx.arg.as_f64() == 1.0) => {}
        _ if !cx.arg.is_num() => return err(INVALID_NAMESPACE, format!("Collection name has invalid type {}", type_name(cx.arg.t))),
        _ => return bad("Invalid command format: the 'aggregate' field must specify a collection name or 1"),
    }
    stage::listed(&get(cx.body, b"pipeline").unwrap_or(El::MISSING))?;
    let Some(c) = get(cx.body, b"cursor") else { return err(PARSE, "The 'cursor' option is required, except for aggregate with the explain argument") };
    if c.t != DOC {
        return err(TYPE, "cursor field must be missing or an object");
    }
    stage::fields("cursor", c.v, &[("batchSize", "nint, double, decimal, long")])?;
    exact_out(cx.body)?;
    let batch = opt_int(c.v, "batchSize", 101);
    if batch < 0 {
        return bad(format!("BSON field 'batchSize' value must be >= 0, actual value '{batch}'"));
    }
    let stores = agg_writes(cx.body);
    let _away = stores.then(|| crate::sharding::afar::Away::new(cx)).flatten();
    cx.afar = _away.is_some();
    cx.run.on_disk = opt_bool(cx.body, "allowDiskUse", params::on("allowDiskUseByDefault"));
    let (a, ns) = open_agg(cx, cx.body)?;
    open_cursor(cx, Kind::Agg(Box::new(a)), ns, batch as usize, false, false, o)
}
/// Documents that follow one another.
pub fn list(d: &[u8]) -> Docs<'_> {
    Docs::Seq(d)
}
/// Gives f the documents of a view that match, until it says stop.
fn through(cx: &mut Cx, m: M, f: &mut dyn FnMut(&[u8]) -> Res<bool>) -> Res<()> {
    cx.run.heavy()?;
    let mut env = Env::new(cx.srv, &mut cx.run, cx.db);
    let mut a = Agg::open(&mut env, cx.arg.as_str(), vec![agg::Stage::Match(m)], hint(cx.body)?, &mut |_, _| Ok(vec![]))?;
    while let Some(d) = a.next(&mut env, 100)? {
        if !f(d)? {
            break;
        }
        a.took();
    }
    Ok(())
}
/// count and distinct look up $$NOW and its like only once they run, and have none.
fn no_builtin(e: Err, cmd: &str, ns: &str) -> Err {
    if e.code == 51144 { e.during(cmd, ns) } else { e }
}
fn count(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if let Some(l) = get(cx.body, b"limit") {
        if !l.is_num() {
            return bad("limit value is not a valid number");
        }
        if l.as_i64().is_none() {
            return err(PARSE, format!("Expected an integer: limit: {}", show::json(&l)));
        }
    }
    let ns = cx.ns()?;
    let coll = find_any(&cx.srv.db, &cx.run, &ns)?;
    collate("count", cx.body, coll.as_deref())?;
    let filter = expr::early(|| cx.filter(get(cx.body, b"query").filter(|q| !q.is_nullish()))).map_err(|e| no_builtin(e, "count", &ns))?;
    let q = Query { filter, skip: opt_int(cx.body, "skip", 0), limit: opt_int(cx.body, "limit", 0).abs(), hint: hint(cx.body)?, ..Default::default() };
    fits(&q.filter, coll.as_deref(), &ns, false)?;
    let n = match coll {
        Some(c) if c.is_view() => {
            let (mut n, most) = (-q.skip, if q.limit > 0 { q.limit } else { i64::MAX });
            through(cx, q.filter, &mut |_| {
                n += 1;
                Ok(n < most)
            })?;
            n.max(0)
        }
        Some(c) => exec::count(&cx.srv.db, &c, q, &mut cx.run)?,
        None => users::system(cx, cx.arg.as_str().unwrap())?.map_or(0, |d| list(&d).filter(|d| q.filter.matches(d)).count() as i64),
    };
    cx.nret = 1;
    o.int("n", n);
    Ok(())
}
fn distinct(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let Some(key) = opt_str(cx.body, "key") else { return err(IDL_FAILED_TO_PARSE, "BSON field 'distinct.key' is missing but a required field") };
    if key.contains('\0') {
        return err(9527900, "illegal embedded NUL byte");
    }
    let ns = cx.ns()?;
    let coll = find_any(&cx.srv.db, &cx.run, &ns)?;
    collate("distinct", cx.body, coll.as_deref())?;
    let mut hint = hint(cx.body)?;
    // of several indexes with the same keys, MongoDB takes the first here
    if let (Some(h), Some(c)) = (hint.as_ref().and_then(|h| get(h, b"")).filter(|h| h.t == DOC), coll.as_ref().filter(|c| !c.is_view())) {
        let c = c.look()?;
        let mut same = c.ready().filter(|i| !i.def.hidden && El { t: DOC, key: b"", v: &i.def.key_doc }.same(&h));
        if let (Some(i), Some(_)) = (same.next(), same.next()) {
            hint = Some(doc(|o| o.str("", &i.def.name)));
        }
    }
    let filter = expr::early(|| cx.filter(get(cx.body, b"query").filter(|q| !q.is_nullish()))).map_err(|e| no_builtin(e, "distinct", &ns))?;
    let q = Query { filter, hint, fields: Some(vec![key.into()]), ..Default::default() };
    fits(&q.filter, coll.as_deref(), &ns, false)?;
    if coll.is_some() && !matches!(q.filter, M::True) {
        field_path(key)?;
    }
    let path = query::Path::new(key);
    let mut set: HashMap<u64, Vec<V<'static>>> = HashMap::new();
    let (mut out, size) = (vec![], std::cell::Cell::new(0));
    let mut add = |v: &El| {
        let l = set.entry(v.hash()).or_default();
        if !l.iter().any(|x| x.el().same(v)) {
            l.push(V::new(v.t, v.v));
            out.push(V::new(v.t, v.v));
            size.set(size.get() + v.v.len() + 3);
        }
    };
    let fits = || if size.get() > MAX_DOC { err(17217, "distinct too big, 16mb cap") } else { Ok(true) };
    let mut take = |v: &El, segs: &[Box<[u8]>]| {
        exec::values(v, segs, &mut |v| {
            if v.t != MISSING {
                add(v);
            }
        });
        fits()
    };
    let (view, series) = coll.as_ref().map_or((false, false), |c| (c.is_view(), c.series));
    if view {
        through(cx, q.filter, &mut |d| take(&El { t: DOC, key: b"", v: d }, &path.segs))?;
    } else if let Some(c) = coll {
        let mut cu = Cursor::open(&cx.srv.db, c.clone(), q, &mut cx.run)?;
        match crate::engine::distinct::leap(&c, &cu.plan, &cu.q.filter, key, &mut cx.run)? {
            Some((l, _)) => l.walk(&cx.srv.db, &c, &cu.q.filter, &mut cx.run, &mut |v| {
                add(v);
                fits()
            })?,
            None => {
                if !cu.different(&cx.srv.db, &mut cx.run, key, &mut |v| take(v, &[]))? {
                    cu.each(&cx.srv.db, &mut cx.run, &mut |_, d| take(&El { t: DOC, key: b"", v: d }, &path.segs))?
                }
            }
        }
    } else if let Some(all) = users::system(cx, cx.arg.as_str().unwrap())? {
        list(&all).filter(|d| q.filter.matches(d)).try_for_each(|d| take(&El { t: DOC, key: b"", v: d }, &path.segs).map(|_| ()))?;
    }
    out.sort_by(|a, b| a.el().cmp(&b.el()));
    cx.nret = out.len() as i64;
    let v = V::array(out);
    if v.b.len() > MAX_DOC {
        return err(17217, "distinct too big, 16mb cap");
    }
    o.raw(ARRAY, b"values", &v.b);
    if let Some(v) = cx.run.view.as_ref().filter(|v| v.told) {
        o.raw(TS, b"atClusterTime", &v.snap.ts.to_le_bytes());
    }
    if view || series {
        o.i32("ok", 1);
        cx.ok = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn new_session() {
        for (local, met) in [(false, false), (false, true), (true, false), (true, true)] {
            let s = Session::new(Arc::new(Who { addr: String::new(), about: Default::default() }), local, met);
            assert_eq!((s.local, s.met, s.id), (local, met, 0));
            assert!(s.users.is_empty() && s.ids.is_empty() && s.privs.is_empty() && s.roles.is_none() && s.cert.is_none());
        }
    }
}

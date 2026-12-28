//! Wire messages in, replies out: command dispatch, reads and writes. Administration is in admin.rs.
use crate::fail;
use crate::lock::Mutex;
use crate::admin;
use crate::agg::{self, Agg, Env, Stage};
use crate::analyze;
use crate::apply;
use crate::auth::{self, Scram};
use crate::bson::*;
use crate::bulk;
use crate::check;
use crate::cluster;
use crate::compress;
use crate::collation::{self, Rule};
use crate::err::*;
use crate::exec::{self, Cursor, KILLED, MOVED, Query, Run, Target, check_live, find_any, find_coll};
use crate::mesh::{self, Mesh, Part};
use crate::explain;
use crate::failpoint::{self, Failure, Halt};
use crate::expr;
use crate::follow::{self, Stream, Tap};
use crate::guard;
use crate::js;
use crate::hash::crc32c;
use crate::log::PUT;
use crate::member::Owed;
use crate::meta;
use crate::news::{self, Book, News, Place, Watch};
use crate::mvcc::{CONFLICT, View, WAIT};
use crate::oplog;
use crate::options::{Options, invalid};
use crate::params;
use crate::project::Proj;
use crate::query::{self, M};
use crate::repl::{self, Repl};
use crate::rights::{self, On, Priv};
use crate::{router, shard};
use crate::search::absent;
use crate::seen;
use crate::server;
use crate::session::{self, Concern, W};
use crate::stage::{self, At};
use crate::state;
use crate::status::{self, Event, Stats};
use crate::store::{Catalog, Coll, Db, MAX_DOC, Made, USED, USES};
use crate::tls::Tls;
use crate::txn::{self, Held};
use crate::update::{Update, new_oid};
use crate::upkeep;
use crate::users;
use crate::waits;
use crate::work;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::iter::Peekable;
use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub const MAX_MSG: usize = 48_000_000;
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
                if self.quit.load(Acquire) || crate::stopped() {
                    if let Some(t) = expiry {
                        self.expired.store(true, Release);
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
            crate::unread::tidy();
            crate::spare::tidy();
            crate::recent::tick(self);
            let (n, most) = work::indexed();
            if n > most / 10 * 9 && full.is_none_or(|t| t.elapsed().as_secs() >= 600) {
                full = Some(Instant::now());
                let then = if n < most { "at the limit, new documents will be refused" } else { "new documents are refused" };
                server::say('W', "STORAGE", &format!("the indexes take {} MB of memory, and the limit (--memoryLimit) is {} MB: {then}", n >> 20, most >> 20));
            }
            if crate::gate::shut() {
                continue;
            }
            let r = self.db.tidy_for(Duration::from_secs(1));
            more = matches!(r, Ok(true));
            if let Err(e) = r {
                if said.0 != e.msg || said.1.elapsed().as_secs() >= 600 {
                    server::say('E', "STORAGE", &format!("cleaning up: {}", e.msg));
                    said = (e.msg, Instant::now());
                }
            }
            self.db.save_indexes(false);
            if self.repl.is_some() {
                self.db.sessions.expire(&self.db);
            }
            let idle = params::int("cursorTimeoutMillis");
            if idle > 0 {
                let mut all = self.cursors.lock().unwrap();
                let n = all.len();
                // one without a time limit ends with its session
                let kept = |c: &Cur| c.keep && c.session.as_ref().is_none_or(|s| c.used.elapsed().as_millis() < crate::seen::KEPT as u128 || crate::seen::alive(s));
                all.retain(|_, c| kept(c) || !c.keep && (c.used.elapsed().as_millis() as i64) < idle);
                let gone = n - all.len();
                if gone > 1000 && all.capacity() > 4 * all.len() {
                    all.shrink_to_fit();
                }
                drop(all);
                status::note(Event::CursorTimeout, gone as u64);
                if gone > 1000 {
                    crate::net::trim();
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
    pub cert: Option<Box<crate::tls::Cert>>,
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
    /// For the profiler: the cursor's id, and the command that opened it.
    pub cursor: (i64, Option<Vec<u8>>),
    /// For the profiler: what it has told of the statements so far, as keys, documents, and the counts of did and nmod.
    pub told: Option<[i64; 6]>,
    /// The primary did its writes, and waited for the others.
    afar: bool,
    /// Statements of a write command, or documents to insert.
    pub parts: u64,
    /// The profiler's view, when it differs from the message.
    pub ns: Option<String>,
    pub command: Option<Vec<u8>>,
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

#[derive(Clone, Copy)]
pub enum Need {
    None,
    Signed,
    Ns(&'static str),
    Db(&'static str),
    Cluster(&'static str),
    /// On what the first field names in full: a collection, or a database as a whole.
    Of(&'static str),
}
pub type Run1 = fn(&mut Cx, &mut Vec<u8>) -> Res<()>;
/// A command: what runs it, what it takes to be allowed, and whether it always leaves the network thread.
pub struct Spec(pub Run1, pub Need, pub bool);

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "find" => Spec(find, Ns("find"), false),
        "analyzeShardKey" => Spec(analyze::run, Of("analyzeShardKey"), true),
        "configureQueryAnalyzer" => Spec(analyze::configure, Of("configureQueryAnalyzer"), true),
        "insert" => Spec(insert, Ns("insert"), false),
        "update" => Spec(update, Ns("update"), false),
        "delete" => Spec(delete, Ns("remove"), false),
        "getMore" => Spec(get_more, Signed, false),
        "bulkWrite" => Spec(bulk::bulk_write, Signed, false),
        "aggregate" => Spec(aggregate, Signed, false),
        "mapReduce" | "mapreduce" => Spec(crate::mapreduce::run, Signed, true),
        "findAndModify" | "findandmodify" => Spec(find_and_modify, Ns("find"), false),
        "count" => Spec(count, Ns("find"), false),
        "distinct" => Spec(distinct, Ns("find"), false),
        "killCursors" => Spec(kill_cursors, Signed, false),
        "commitTransaction" | "abortTransaction" => Spec(end_txn, Signed, false),
        "explain" => Spec(explain::explain, Signed, true),
        _ => return cluster::spec(name).or_else(|| shard::spec(name)).or_else(|| router::spec(name)).or_else(|| users::spec(name)).or_else(|| server::spec(name)).or_else(|| failpoint::spec(name)).or_else(|| upkeep::spec(name)).or_else(|| state::spec(name)).or_else(|| apply::spec(name)).or_else(|| admin::spec(name)),
    })
}

pub fn write_error(e: &Err, o: &mut Vec<u8>) {
    o.f64("ok", 0.0);
    o.str("errmsg", &e.msg);
    if e.code == 0 {
        return; // MongoDB has none for a few
    }
    o.i32("code", e.code);
    let n = code_name(e.code);
    o.str("codeName", if n.is_empty() { "Location" } else { n });
    if n.is_empty() {
        // unnamed codes are called by their number
        o.truncate(o.len() - "codeName".len() - 1 - 4 - "Location".len() - 1 - 1);
        o.str("codeName", &format!("Location{}", e.code));
    }
    o.extend_from_slice(&e.extra);
}

/// Handles one complete message, adding any reply to o.
/// `until`: the command has waited, and may do so until then.
pub fn handle(srv: &Server, sess: &mut Session, stats: &Stats, m: &[u8], pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    if rd32(&m[12..]) == compress::OP { packed(srv, sess, stats, m, pooled, until, o) } else { plain(srv, sess, stats, m, pooled, until, o) }
}
/// Compressed messages that hold more than this are left to the pool, and so is compressing such replies.
pub const LARGE: usize = 256 << 10;
/// The same for documents to insert, which take less work for their size.
const LARGE_INSERT: usize = 4 << 20;
/// Is it so large that reading it alone takes long?
pub fn large(m: &[u8]) -> bool {
    m.len() > LARGE && (m.len() > LARGE_INSERT || !m.get(20..32).is_some_and(|h| h[0] == 0 && &h[6..] == b"insert"))
}
/// Batches of documents that are only copied are left to the pool from here on. Less than this takes no longer than the way there
/// and back.
const LONG: usize = 1 << 20;
/// The same for a compressed message, which gets a compressed reply.
fn packed(srv: &Server, sess: &mut Session, stats: &Stats, m: &[u8], pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    let Some((h, data)) = m.split_at_checked(16 + compress::HEAD) else { return Outcome::Close };
    let (op, size, kind) = (rd32(&h[16..]), rd32(&h[20..]) as usize, h[24]);
    let most = if srv.auth && sess.users.is_empty() { MAX_STRANGER } else { MAX_MSG };
    if op == compress::OP || size > most - 16 || !compress::takes(kind) {
        return Outcome::Close;
    }
    if size > LARGE && !pooled {
        return Outcome::Offload;
    }
    let mut whole = Vec::with_capacity(16 + size);
    whole.extend_from_slice(&(16 + size as u32).to_le_bytes());
    whole.extend_from_slice(&h[4..12]);
    whole.extend_from_slice(&op.to_le_bytes());
    if !compress::expand(kind, data, size, &mut whole) {
        return Outcome::Close;
    }
    let start = o.len();
    let r = plain(srv, sess, stats, &whole, pooled, until, o);
    if matches!(r, Outcome::Done(_) | Outcome::Owes(..)) {
        compress::count(kind, false, data.len(), size);
    }
    // a reply that is not finished goes as it is; it is short
    match r {
        Outcome::Done(lsn) if !pooled && o.len() - start > LARGE => return Outcome::Packs(lsn, kind),
        Outcome::Done(_) if o.len() > start => pack(kind, start, o),
        _ => {}
    }
    r
}
/// Compresses the reply that begins at `start`.
pub fn pack(kind: u8, start: usize, o: &mut Vec<u8>) {
    let reply = o.split_off(start + 16);
    o.extend_from_slice(&o[start + 12..start + 16].to_vec());
    o.extend_from_slice(&(reply.len() as u32).to_le_bytes());
    o.push(kind);
    let at = o.len();
    compress::compress(kind, &reply, o);
    compress::count(kind, true, reply.len(), o.len() - at);
    let n = (o.len() - start) as u32;
    o[start..start + 4].copy_from_slice(&n.to_le_bytes());
    o[start + 12..start + 16].copy_from_slice(&compress::OP.to_le_bytes());
}
fn plain(srv: &Server, sess: &mut Session, stats: &Stats, m: &[u8], pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    if !pooled && large(m) {
        return Outcome::Offload;
    }
    let op = rd32(&m[12..]);
    let start = o.len();
    let parsed = parse_message(op, m);
    let parsed = match parsed {
        Err(None) => return Outcome::Close,
        Err(Some(e)) => Err(e),
        Ok(p) => Ok(p),
    };
    // the sender wants no reply
    let quiet = op == 2013 && rd32(&m[16..]) & MORE_TO_COME != 0;
    sess.exhaust = op == 2013 && !quiet && rd32(&m[16..]) & EXHAUST != 0;
    o.extend_from_slice(&[0; 4]);
    o.extend_from_slice(&(srv.next_op.load(Relaxed) as u32).to_le_bytes());
    o.extend_from_slice(&m[4..8]);
    if op == 2013 {
        o.extend_from_slice(&2013u32.to_le_bytes());
        o.extend_from_slice(&[0; 5]);
    } else {
        o.extend_from_slice(&1u32.to_le_bytes());
        o.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
    }
    let at = o.begin();
    let r = guarded(srv, o, |o| match &parsed {
        Ok((body, seqs)) => command(srv, sess, stats, body, seqs, pooled, op == 2013, until, o),
        Err(f) => {
            write_error(f, o);
            Ran::Done(0)
        }
    });
    let mut owes = None;
    let lsn = match r {
        Ran::Done(lsn) => lsn,
        Ran::Owes(lsn, w) => {
            owes = Some(w);
            lsn
        }
        Ran::Moves => {
            o.truncate(start);
            return Outcome::Offload;
        }
        Ran::Waits(t, news) => {
            o.truncate(start);
            return Outcome::Later(t, news);
        }
        Ran::Closes => {
            o.truncate(start);
            return Outcome::Close;
        }
    };
    o.end(at);
    if let (true, Ok((body, _))) = (sess.exhaust, &parsed) {
        sess.next = once_more(body, &o[start..]);
        o[start + 16] |= (MORE_TO_COME * sess.next.is_some() as u32) as u8;
    }
    stats.add(status::REQUESTS, 1);
    stats.add(status::BYTES_IN, m.len() as u64);
    if quiet {
        o.truncate(start);
        owes = None;
    } else {
        let n = (o.len() - start) as u32;
        o[start..start + 4].copy_from_slice(&n.to_le_bytes());
        stats.add(status::BYTES_OUT, n as u64);
    }
    match owes {
        Some(mut w) => {
            (w.at, w.doc) = (start, at);
            Outcome::Owes(lsn, w)
        }
        None => Outcome::Done(lsn),
    }
}
/// A bug in one command must not take the others down: it fails alone, unless it was changing data, when the collection's
/// lock refuses to go on (see Coll::write).
fn guarded(srv: &Server, o: &mut Vec<u8>, f: impl FnOnce(&mut Vec<u8>) -> Ran) -> Ran {
    let mark = o.len();
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(o))).unwrap_or_else(|_| {
        if !fail::failed() && !srv.db.log.sound() {
            fail::mark(format_args!("a command failed while it changed shared data; stopping, a restart recovers"));
        }
        work::end();
        o.truncate(mark);
        if fail::failed() {
            write_error(&fail::error(), o);
            return Ran::Done(0);
        }
        write_error(&Err { code: 1, msg: "internal error; the server's log says more".into(), extra: vec![] }, o);
        Ran::Done(0)
    })
}
/// The name of a command that comes from the application itself, and a list that belongs into it, once both are checked.
pub fn sent<'a>(body: &'a [u8], list: Option<(&str, &[u8])>) -> Res<&'a str> {
    let bad = |e: Option<Err>| e.unwrap_or_else(|| Err { code: 22, msg: "the command is not valid BSON".into(), extra: vec![] });
    if taken(body).map_err(bad)?.len() != body.len() {
        return Err(bad(None));
    }
    if let Some((name, mut docs)) = list {
        while !docs.is_empty() {
            docs = &docs[taken(docs).map_err(bad)?.len()..];
        }
        if get(body, name.as_bytes()).is_some() {
            return err(PARSE, format!("'{name}' is given twice, in the command and beside it"));
        }
    }
    Ok(iter(body).next().and_then(|e| std::str::from_utf8(e.key).ok()).unwrap_or(""))
}
/// Handles a command that sent() has checked, adding the reply to o: a document, without a message around it.
#[allow(clippy::too_many_arguments)]
pub fn direct(srv: &Server, sess: &mut Session, stats: &Stats, body: &[u8], list: Option<(&str, &[u8])>, pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    let at = o.begin();
    let r = guarded(srv, o, |o| command(srv, sess, stats, body, list.as_slice(), pooled, true, until, o));
    let r = match r {
        Ran::Done(lsn) => Outcome::Done(lsn),
        Ran::Owes(lsn, w) => Outcome::Owes(lsn, w),
        Ran::Moves => Outcome::Offload,
        Ran::Waits(t, news) => Outcome::Later(t, news),
        Ran::Closes => Outcome::Close,
    };
    if matches!(r, Outcome::Offload | Outcome::Later(..) | Outcome::Close) {
        o.truncate(at);
    } else {
        o.end(at);
        stats.add(status::REQUESTS, 1);
    }
    r
}
type Parsed<'a> = (&'a [u8], Vec<(&'a str, &'a [u8])>);
const CHECKSUM: u32 = 1;
pub const MORE_TO_COME: u32 = 2;
pub const EXHAUST: u32 = 1 << 16;
/// Flags in the lower half change what a message means, so one we don't know can't be passed over.
const REQUIRED: u32 = 0xFFFF;

/// The message that a client would send after this reply, when it is one that goes on without asking: the next getMore of a cursor
/// that has more, or, after a hello that waits for news, one that knows this reply's topology version. Another member that waits for
/// records goes on waiting when all it got is a newer commit point: a write that comes next then finds it here.
fn once_more(body: &[u8], reply: &[u8]) -> Option<Vec<u8>> {
    let more = iter(body).next().is_some_and(|e| e.key == b"getMore") && get_path(&reply[21..], b"cursor.id").is_some_and(|e| e.as_i64() != Some(0));
    let seen = get(&reply[21..], b"topologyVersion").filter(|_| opt_int(body, "maxAwaitTimeMS", 0) > 0);
    let safe = crate::pull::only_news(body, &reply[21..]).map(|s| V::i64(s as i64));
    let safe = safe.as_ref().map(|v| El { key: b"known", ..v.el() });
    let seen = if more { El::MISSING } else { seen.or(safe)? };
    let mut m = [&[0; 4], &reply[4..8], &[0; 4], &2013u32.to_le_bytes(), &EXHAUST.to_le_bytes()].concat();
    m.push(0);
    let d = m.begin();
    iter(body).for_each(|e| m.el(if e.key == seen.key { &seen } else { &e }));
    m.end(d);
    let n = m.len() as u32;
    m[..4].copy_from_slice(&n.to_le_bytes());
    Some(m)
}
/// Checks a document in a message.
fn taken(p: &[u8]) -> Result<&[u8], Option<Err>> {
    validate_sent(p).map_err(|f| {
        let (code, what, path) = match f {
            Fault::Broken => return None,
            Fault::Deep(p) => (15, "BSONObj exceeds maximum nested object depth", p),
            Fault::Column(p) => (378, "Invalid BSON column", p),
        };
        let whose = match get(p, b"_id") {
            Some(id) => format!("object with _id: {}", expr::json(&id).replace('"', "\\\"")),
            None => "object with unknown _id".into(),
        };
        Some(Err { code, msg: format!("{what} in element with field name '{path}' in {whose}"), extra: vec![] })
    })
}
/// Takes a message apart. None: it breaks the protocol, and nothing after it on the connection can be trusted.
fn parse_message(op: u32, m: &[u8]) -> Result<Parsed<'_>, Option<Err>> {
    #[allow(non_upper_case_globals)]
    const Broken: Option<Err> = None;
    // only a server answers something, and it doesn't do so to another
    if rd32(&m[8..]) != 0 {
        return Err(Broken);
    }
    match op {
        2013 => {
            let flags = m.get(16..20).map(rd32).ok_or(Broken)?;
            if flags & REQUIRED & !(CHECKSUM | MORE_TO_COME) != 0 {
                return Err(Broken);
            }
            let mut end = m.len();
            if flags & CHECKSUM != 0 {
                end = end.checked_sub(4).filter(|&e| e >= 20 && crc32c(&m[..e]) == rd32(&m[e..])).ok_or(Broken)?;
            }
            let mut p = &m[20..end];
            let (mut body, mut seqs) = (None, vec![]);
            while let Some((&k, rest)) = p.split_first() {
                if k == 0 {
                    let d = taken(rest)?;
                    if body.replace(d).is_some() {
                        return Err(Broken);
                    }
                    p = &rest[d.len()..];
                } else if k == 1 {
                    let n = rest.get(..4).map(rd32).ok_or(Broken)? as usize;
                    let s = rest.get(4..n).ok_or(Broken)?;
                    let z = nul(s).ok_or(Broken)?;
                    let name = std::str::from_utf8(&s[..z]).map_err(|_| Broken)?;
                    let docs = &s[z + 1..];
                    let mut d = docs;
                    while !d.is_empty() {
                        d = &d[taken(d)?.len()..];
                    }
                    if seqs.iter().any(|s: &(&str, _)| s.0 == name) {
                        return Err(Broken);
                    }
                    seqs.push((name, docs));
                    p = &rest[n..];
                } else {
                    return Err(Broken);
                }
            }
            let body = body.ok_or(Broken)?;
            if seqs.iter().any(|s| get(body, s.0.as_bytes()).is_some()) {
                return Err(Broken); // given twice, and which one counts?
            }
            Ok((body, seqs))
        }
        2004 => {
            // the old query message, which clients still open with
            let p = m.get(20..).ok_or(Broken)?;
            let z = nul(p).ok_or(Broken)?;
            Ok((taken(p.get(z + 9..).ok_or(Broken)?)?, vec![]))
        }
        _ => Err(Broken),
    }
}

/// Errors of scripts say which command ran them.
fn in_script(e: Err, name: &str, ns: &str) -> Err {
    if !crate::js::has_failed() || e.msg.contains("xecutor error during ") {
        return e;
    }
    match name.to_ascii_lowercase().as_str() {
        "getmore" => Err { msg: format!("Executor error during getMore :: caused by :: {}", e.msg), ..e },
        "find" => e.during("find", ns),
        "update" | "delete" => e.writing(name),
        "findandmodify" => e.writing("findAndModify"),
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
/// Runs a command into the reply document being built.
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
    Ok(oplog::doc(|o| {
        o.str(&String::from_utf8_lossy(id.key), name.1);
        iter(body).skip(1).for_each(|e| o.el(&e));
    }))
}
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
    // the old form wraps the command: {$query: {...}}
    let Some(arg) = first else { return fail(&Err { code: PARSE, msg: "no command given".into(), extra: vec![] }, o) };
    let name = std::str::from_utf8(arg.key).unwrap_or("?");
    let named = get(body, b"$db");
    // the old message has no such field
    if strict && named.is_none() {
        return fail(&Err { code: 40414, msg: format!("BSON field '{name}.$db' is missing but a required field"), extra: vec![] }, o);
    }
    if let Some(Err(e)) = named.map(|e| check::option(name, &e, body)) {
        return fail(&e, o);
    }
    let db = named.and_then(|e| e.as_str()).unwrap_or("admin");
    // a dot here would name another database's collections, past the rights check
    if !crate::store::valid_db(db) {
        return fail(&Err { code: 73, msg: format!("Invalid database name: '{}'", &db[..(0..=db.len().min(80)).rev().find(|&i| db.is_char_boundary(i)).unwrap()]), extra: vec![] }, o);
    }
    let Some(sp) = spec(name) else {
        status::note(Event::UnknownCommand, 1);
        return fail(&Err { code: 59, msg: format!("no such command: '{name}'"), extra: vec![] }, o);
    };
    // a command that a fail point meets may have to sleep, and batches that follow each other would hold up other clients
    let test = failpoint::any();
    work::urgent(match name {
        "currentOp" | "killOp" | "serverStatus" | "replSetGetStatus" | "killSessions" | "killAllSessions" | "killAllSessionsByPattern" | "shutdown" => true,
        // others may wait for what the transaction holds, on every thread there is
        "commitTransaction" | "abortTransaction" => true,
        "aggregate" => db == "admin" && get(body, b"pipeline").and_then(|p| iter(p.v).next()).is_some_and(|s| s.t == DOC && get(s.v, b"$currentOp").is_some()),
        "getMore" => db == "admin" && opt_str(body, "collection") == Some("$cmd.aggregate"), // the rest of its list
        _ => false,
    });
    if (sp.2 || test || sess.exhaust && name == "getMore") && !pooled {
        return Ran::Moves;
    }
    let (some, mut halt) = (std::cell::OnceCell::new(), Halt::No);
    if db != "admin" && !matches!(name, "find" | "insert" | "update" | "delete" | "getMore" | "aggregate") && server::admin_only(name) {
        if opt_bool(body, "apiStrict", false) && opt_str(body, "apiVersion") == Some("1") && !STABLE.contains(&name) {
            return fail(&not_stable(name), o);
        }
        if txn::barred(name, body) {
            return fail(&Err { code: 263, msg: format!("Cannot run '{name}' in a multi-document transaction."), extra: vec![] }, o);
        }
        return fail(&Err { code: UNAUTHORIZED, msg: format!("{name} may only be run against the admin database."), extra: vec![] }, o);
    }
    let mut cx = Cx { srv, sess, body, seqs, db, name, arg, run: Run::default(), nret: 0, did: [0; 3], nmod: 0, open: false, cursor: (0, None), told: None, afar: false, parts: 0, ns: None, command: None, lsn: 0, ok: false, stats, held: None, concern: None, failed: false, retried: vec![], stmts: Default::default(), until, needs: vec![], asks: Asks::default(), fault: Failure::default(), streaming: false, news: None };
    let profiling = srv.db.profiling.load(Relaxed);
    cx.run.unchecked = matches!(name, "aggregate" | "mapReduce" | "mapreduce") && opt_bool(body, "bypassDocumentValidation", false);
    // one of 16 short commands is timed for all of them
    let weight = if pooled { 1 } else { 16 * (stats.get(status::REQUESTS) % 16 == 0) as u64 };
    let before = waits::begin(name);
    crate::lock::begin();
    let start = (profiling || weight > 0).then(Instant::now);
    let about = crate::recent::clock();
    let op = if pooled {
        let killed = Arc::new(AtomicBool::new(false));
        cx.run.killed = Some(killed.clone());
        let id = srv.next_op.fetch_add(1, Relaxed);
        let whole = if matches!(name, "aggregate" | "currentOp") { "$cmd.aggregate" } else { "$cmd" };
        let coll = if name == "getMore" { opt_str(body, "collection") } else { arg.as_str().filter(|_| name != "drop") };
        let ns = format!("{db}.{}", coll.unwrap_or(whole));
        let command = shown(name, body);
        cx.run.gone = matches!(name, "find" | "getMore" | "aggregate" | "count" | "distinct" | "explain" | "validate").then(|| cx.sess.gone.clone());
        let i = OpInfo { id, conn: cx.sess.id, who: cx.sess.who.clone(), users: cx.sess.users.clone(), start: Instant::now().checked_sub(before).unwrap_or_else(Instant::now), kind: op_kind(name), ns, command, killed, waits: waits::show(), cursor: Mutex::default() };
        srv.ops.lock().unwrap().insert(id, Arc::new(i));
        Some(Listed(srv, id))
    } else {
        cx.run.budget = work::share(BUDGET);
        None
    };
    USED.with_borrow_mut(|u| *u = None);
    let part = mesh::part();
    if part == Part::Router {
        mesh::listen();
    }
    exec::begin(&mut cx.run, body);
    let replicated = srv.db.log.replicated();
    expr::set_cluster_time(if replicated { srv.db.log.ts.load(Acquire) } else { 0 });
    let several = replicated && srv.repl.as_ref().is_some_and(|r| r.several());
    let wrote = if replicated { srv.db.log.written() } else { 0 };
    let gone = srv.db.log.gone();
    let right = |cx: &mut Cx| if matches!(name, "find" | "aggregate" | "createIndexes" | "dropIndexes" | "collMod" | "drop") && arg.t == STR { cx.ns().and_then(|ns| cx.meant("collectionUUID", &ns)) } else { Ok(()) };
    let r = cx.versioned().and_then(|_| cx.allowed(sp.1)).and_then(|_| if test && until.is_none() { failpoint::command(&mut cx) } else { Ok(()) }).and_then(|_| cx.common()).and_then(|_| if part == Part::Shard { shard::enter(&mut cx) } else { Ok(()) }).and_then(|_| if replicated { cx.member().map_err(|e| cx.unsigned(e)) } else { Ok(()) }).and_then(|_| state::start(&mut cx)).and_then(|_| right(&mut cx)).and_then(|_| {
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
            Part::Router => return router::run(&mut cx, sp.0, o),
            Part::Shard => shard::entered(&mut cx)?,
        }
        loop {
            // a collection that was dropped or renamed in between is looked up again
            match sp.0(&mut cx, o) {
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
        let why = r.as_ref().err().map(|e| e.code).or(cx.failed.then_some(1)).filter(|c| !matches!(*c, shard::MOVES | router::ELSEWHERE));
        txn::leave(h, name, why, moved);
    }
    let mut unmet = false;
    let failed = match r {
        Err(e) if e.code == OFFLOAD => return Ran::Moves,
        Err(e) if e.code == LATER => {
            waits::over();
            return Ran::Waits(cx.until.unwrap(), if matches!(name, "hello" | "isMaster" | "ismaster") { News::Set } else { cx.news.take().map_or(News::Any, News::Of) });
        }
        Err(e) => {
            // a command that got as far as running waits for its concern even so
            let short = match (&cx.concern, &srv.repl) {
                (Some(c), Some(r)) if !crate::check::unread(e.code, name) => r.can_meet(&c.w).err().map(|w| (c, w)),
                _ => None,
            };
            let short = short.map(|(c, w)| {
                let mut o = vec![];
                c.put_error(&w, &mut o);
                o
            });
            let mut e = in_script(e, name, &cx.ns.take().unwrap_or_else(|| arg.as_str().map_or_else(|| format!("{db}.$cmd.{name}"), |c| format!("{db}.{c}"))));
            let label = match txn {
                Some(true) if if op_ends(name) { (txn::transient(e.code) && !txn::retriable(e.code)) && (e.code != txn::NO_TXN || short.is_none()) } else { txn::transient(e.code) || part == Part::Router && crate::across::transient(e.code) } => "TransientTransactionError",
                Some(t) if txn::again(e.code) && (!t || op_ends(name)) => "RetryableWriteError",
                _ => "",
            };
            let mut labels = vec![];
            if !label.is_empty() {
                labels.push(label);
                if label == "RetryableWriteError" && replicated && srv.db.log.written() == wrote && !cx.fault.hit {
                    labels.push("NoWritesPerformed");
                }
            } else if matches!(e.code, 280 | 286 | 464) {
                labels.push("NonResumableChangeStreamError");
            } else if (txn::retriable(e.code) || matches!(e.code, 13388 | 150 | 234 | 133 | 175)) && cx.streams() {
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
            } else if !labels.is_empty() && !(part == Part::Router && get(&oplog::doc(|o| o.extend_from_slice(&e.extra)), b"errorLabels").is_some()) {
                e.extra.raw(ARRAY, b"errorLabels", &V::array(labels.into_iter().map(V::str)).b);
            }
            e.extra.extend(short.into_iter().flatten());
            if matches!(e.code, NOT_PRIMARY | 13435 | 13436 | 11602 | 189)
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
                && let Err(e) = r.can_meet(&c.w).and_then(|_| if c.most < 0 && c.majority() { err(64, "waiting for replication timed out") } else { Ok(()) })
            {
                unmet = true;
                c.put_error(&e, o);
            }
            if let Some(w) = cx.fault.concern.take().filter(|_| session::writes(name) && (name != "aggregate" || agg_writes(body))) {
                o.doc("writeConcernError", &w);
                if !cx.ok {
                    o.f64("ok", 1.0);
                    cx.ok = true;
                }
                if let Some(l) = &cx.fault.labels {
                    if l.len() > EMPTY.len() {
                        o.raw(ARRAY, b"errorLabels", l);
                    }
                } else if (txn == Some(false) || op_ends(name)) && txn::again(opt_int(&w, "code", 0) as i32) {
                    o.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
                }
            }
            if !cx.ok {
                o.f64("ok", 1.0);
            }
            None
        }
    };
    // which counter, and whether it is a command, a read or a write
    let (k, sort) = match name {
        "insert" => (0, 2),
        "find" => (1, 1),
        "update" => (2, 2),
        "delete" => (3, 2),
        "getMore" => (4, 1),
        "aggregate" => (6, 1),
        "count" | "distinct" => (5, 1),
        "findAndModify" | "findandmodify" | "bulkWrite" => (5, 2),
        _ => (5, 0),
    };
    if name != "bulkWrite" {
        stats.add(status::OPS + k, cx.parts.max(1));
    }
    // what isn't well formed was never the command it names
    match &failed {
        Some(e) if matches!(e.code, TYPE | 40413..=40415) => stats.add(status::FAILED, 1),
        _ => stats.command(name, failed.is_some()),
    }
    if cx.run.new.is_some() && failed.is_none() {
        seen::plan(&cx);
    }
    if sort == 1 || matches!(name, "count" | "distinct") {
        let sampled = if pooled { expr::random_u64() % seen::ONE_IN == 0 } else { weight > 0 && stats.get(status::REQUESTS) % (seen::ONE_IN / 16 * 16) == 0 };
        if let Some(t) = start.filter(|_| sampled && failed.is_none()) {
            seen::query(&cx, t.elapsed().as_micros() as i64);
        }
    }
    if name != "explain" {
        stats.add(status::SCANS, cx.run.scans);
        stats.add(status::SORTS, cx.run.sorts);
    }
    if sort == 1 && k != 4 {
        // only the first statement of a transaction says how all of it reads
        let level = cx.asks.concern.filter(|_| cx.asks.txn != 1).unwrap_or(0);
        stats.add(status::LEVEL + level + if cx.asks.txn > 0 { status::IN_TXN } else { 0 }, 1);
        if level == 0 && state::has_read_default() {
            status::note(if cx.asks.txn > 0 { Event::TxnReadDefault } else { Event::ReadDefault }, 1);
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
        Some(e) if e.code == TIMEOUT && get(body, b"maxTimeMS").is_none() => status::note(Event::DefaultTimeout, 1),
        Some(e) if e.code == CONFLICT => status::note(Event::Conflict, 1),
        Some(e) if e.code == INTERRUPTED && cx.sess.gone.load(Relaxed) => status::note(Event::Left, 1),
        _ => {}
    }
    if sort > 0 {
        for (i, n) in cx.did.into_iter().enumerate().filter(|x| x.1 > 0) {
            stats.add(status::DOCS + i, n as u64);
        }
        if sort == 1 || k == 5 {
            stats.add(status::DOCS + 3, cx.nret as u64);
        }
        stats.add(status::KEYS_SEEN, cx.run.keys);
        stats.add(status::DOCS_SEEN, cx.run.docs);
    }
    if let Some(t) = start.filter(|_| weight > 0) {
        stats.add(status::TIME + sort, t.elapsed().as_micros() as u64 * weight);
    }
    // for top; k numbers the kinds as USES does for the first five
    let kind = match name {
        "bulkWrite" => None, // counts each of its operations
        "create" | "collMod" | "compact" | "killCursors" => Some(7),
        "listIndexes" | "collStats" | "explain" | "planCacheClear" => Some(8),
        "createIndexes" | "dropIndexes" | "deleteIndexes" | "reIndex" => Some(9),
        "mapReduce" | "mapreduce" => Some(8),
        _ => (sort > 0).then(|| [2, 0, 3, 4, 1, 5 + (sort == 2) as usize, 5][k]),
    };
    if let Some(kind) = kind {
        if kind == 7
            && failed.is_none()
            && let Ok(ns) = cx.ns()
        {
            _ = srv.db.any(&ns); // it may be new
        }
        let each = match kind {
            3 | 4 => cx.parts.max(1),
            _ if name.starts_with("map") => 2, // MongoDB counts the aggregate that it runs too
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
    if profiling && !crate::gate::shut() {
        admin::profile(&mut cx, start.unwrap().elapsed() + before, o.len() - mark, failed.as_ref());
    }
    if let Some(took) = crate::recent::slow_since(about, start, before) {
        crate::recent::keep(&mut cx, took, o.len() - mark, failed.as_ref());
    }
    waits::over();
    let exact = opt_str(opt_doc(body, "readConcern"), "level") == Some("linearizable");
    if !several && (exact || cx.concern.as_ref().is_some_and(|c| c.j || c.majority())) {
        cx.lsn = srv.db.log.written();
    }
    if matches!(name, "insert" | "update" | "delete" | "findAndModify" | "findandmodify" | "bulkWrite" | "commitTransaction" | "abortTransaction") || name == "aggregate" && agg_writes(body) {
        srv.wrote();
    } else if op_writes(name) {
        srv.ring();
    }
    if cx.fault.close || matches!(halt, Halt::After(_)) {
        return Ran::Closes;
    }
    let mut owes = None;
    if several {
        let r = srv.repl.as_ref().unwrap();
        let now = srv.db.log.written();
        let ends = op_ends(name);
        let waits = if exact { true } else { (cx.concern.is_some() || now != wrote && session::writes(name)) && (ends || txn != Some(true)) || name == "commitTransaction" };
        if waits && !cx.afar && failed.is_none() && !unmet {
            let mut concern = if exact { None } else { cx.concern.take() }.unwrap_or_else(|| r.usual());
            if exact {
                // what was read is the newest if this member is still primary: a write that reaches a majority proves it
                concern.w = session::W::Mode("majority".into());
                concern.most = work::left().map_or(0, |d| d.as_millis().max(1) as i64);
                if let Err(e) = srv.db.log.put(crate::log::NOTE, 0, 0, &oplog::notice("linearizable read")) {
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
        if !several && (txn != Some(true) && now != wrote && cx.concern.is_none() && op_writes(name) || name == "commitTransaction" && cx.concern.is_none()) {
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
    if (cx.lsn > 0 || owes.is_some()) && crate::recent::watched() {
        // the reply is held back until the write is safe, by a thread that no longer has the command
        let ns = cx.ns.take().unwrap_or_else(|| arg.as_str().map_or_else(|| format!("{db}.$cmd"), |c| format!("{db}.{c}")));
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
fn op_ends(name: &str) -> bool {
    matches!(name, "commitTransaction" | "abortTransaction")
}
/// Commands that change data others see.
fn op_writes(name: &str) -> bool {
    !matches!(name, "find" | "aggregate" | "getMore" | "count" | "distinct" | "hello" | "isMaster" | "ping" | "killCursors" | "replSetHeartbeat" | "replSetUpdatePosition" | "_pullRecords" | "_copyData")
}
/// Takes a command off the list of running ones, however it ends.
struct Listed<'a>(&'a Server, i64);
impl Drop for Listed<'_> {
    fn drop(&mut self) {
        self.0.ops.lock().unwrap_or_else(|e| e.into_inner()).remove(&self.1);
        waits::hide();
    }
}
pub fn op_kind(name: &str) -> &'static str {
    match name {
        "find" => "query",
        "insert" => "insert",
        "update" => "update",
        "delete" => "remove",
        "getMore" => "getmore",
        _ => "command",
    }
}
/// A command as others may see it: large parts cut, secrets left out.
pub fn shown(name: &str, body: &[u8]) -> Vec<u8> {
    let secret = matches!(name, "createUser" | "updateUser" | "saslStart" | "saslContinue" | "hello" | "isMaster" | "ismaster");
    let named = mesh::part() == Part::Config && get(body, b"$as").is_some();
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
    /// Runs a command that this one consists of, for the same user and with the same limits.
    pub fn within<T>(&mut self, db: &str, name: &str, arg: El, body: &[u8], f: impl FnOnce(&mut Cx) -> Res<T>) -> Res<T> {
        let run = std::mem::take(&mut self.run);
        let mut x = Cx { srv: self.srv, sess: self.sess, body, seqs: &[], db, name, arg, run, nret: 0, did: [0; 3], nmod: 0, open: false, cursor: (0, None), told: None, afar: false, parts: 0, ns: None, command: None, lsn: 0, ok: false, stats: self.stats, held: None, concern: None, failed: false, retried: vec![], stmts: Default::default(), until: None, needs: vec![], asks: Asks::default(), fault: Failure::default(), streaming: false, news: None };
        let r = f(&mut x);
        self.run = x.run;
        r
    }
    /// Runs a command of the server's own.
    pub fn own<T>(srv: &'a Server, sess: &'a mut Session, stats: &'a Stats, body: &'a [u8], db: &'a str, f: impl FnOnce(&mut Cx) -> Res<T>) -> Res<T> {
        let arg = iter(body).next().unwrap_or(El::MISSING);
        let name = std::str::from_utf8(arg.key).unwrap_or("");
        f(&mut Cx { srv, sess, body, seqs: &[], db, name, arg, run: Run::default(), nret: 0, did: [0; 3], nmod: 0, open: false, cursor: (0, None), told: None, afar: false, parts: 0, ns: None, command: None, lsn: 0, ok: false, stats, held: None, concern: None, failed: false, retried: vec![], stmts: Default::default(), until: None, needs: vec![], asks: Asks::default(), fault: Failure::default(), streaming: false, news: None })
    }
    /// The API parameters as errors show them. Shards don't hear of them.
    pub fn api(&self) -> String {
        if get(self.body, b"apiVersion").is_none() || matches!(mesh::part(), Part::Shard | Part::Config) {
            return String::new();
        }
        let part = |k: &str| get(self.body, k.as_bytes()).map(|e| format!("{k}: {}", expr::json(&e)));
        ["apiVersion", "apiStrict", "apiDeprecationErrors"].iter().filter_map(|k| part(k)).collect::<Vec<_>>().join(", ")
    }
    pub fn ns(&self) -> Res<String> {
        match self.arg.as_str() {
            Some(c) if c.contains('\0') => err(73, "namespaces cannot have embedded null characters"),
            Some(c) if c.starts_with('.') => err(73, format!("Collection names cannot start with '.': {c}")),
            Some(c) if c.contains('$') => match self.name {
                "find" | "distinct" => err(73, format!("Invalid collection name specified '{}.{c}'", self.db)),
                "update" | "delete" | "findAndModify" | "findandmodify" => err(73, format!("Invalid collection name: {c}")),
                _ => Ok(format!("{}.{c}", self.db)),
            },
            Some(c) if matches!(self.name, "update" | "delete") && self.db.len() + c.len() >= 255 => err(73, format!("Fully qualified namespace is too long. Namespace: {}.{c} Max: 255", self.db)),
            Some(c) if !c.is_empty() => Ok(format!("{}.{c}", self.db)),
            Some(_) if matches!(self.name, "validate" | "reIndex" | "compact") => err(73, format!("Invalid namespace specified '{}'", self.db)),
            Some(_) => err(73, format!("Invalid namespace specified: {}", self.db)),
            None if by_uuid(&self.arg) => err(73, "Collection name must be provided. UUID is not valid in this context"),
            None => err(73, format!("Collection name has invalid type {}", type_name(self.arg.t))),
        }
    }
    /// Checks the types of a command's fields: s text, o object, a array, n number, b true or false, f that or a number. A ! says
    /// that the field is needed.
    pub fn fields(&self, want: &[(&str, &str)]) -> Res<()> {
        for (k, t) in want {
            let e = if *k == self.name { Some(self.arg) } else { get(self.body, k.as_bytes()) };
            let Some(e) = e.filter(|e| !matches!(e.t, NULL | UNDEF)) else {
                if t.ends_with('!') {
                    return err(40414, format!("BSON field '{}.{k}' is missing but a required field", self.name));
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
        !crate::changes::is_trail(db, coll) || self.own_server() || matches!(act, "find" | "listIndexes" | "collStats" | "indexStats" | "validate") && self.may(&On::Db("$external"), "viewUser")
    }
    fn own_server(&self) -> bool {
        !self.srv.auth || self.sess.ids.iter().any(auth::is_member)
    }
    /// For what reaches a collection by another way than its name.
    pub fn untouched(&mut self, ns: &str) -> Res<()> {
        let on = ns.split_once('.').filter(|(db, coll)| crate::changes::is_trail(db, coll) && !self.own_server());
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
        err(UNAUTHORIZED, format!("not authorized on {} to execute command {}", self.db, expr::json(&El { t: DOC, key: b"", v: &shown(self.name, self.body) })))
    }
    /// Who has no right to it learns that first, and not whether this member would do it.
    fn unsigned(&mut self, e: Err) -> Err {
        if self.srv.auth && matches!(e.code, NOT_PRIMARY | 13435 | 13436) {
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
        if self.srv.auth && self.sess.users.is_empty() && matches!(e.code, NOT_PRIMARY | 13435 | 13436) && !users::nobody(self) {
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
        if mesh::part() == Part::Config && self.sess.ids.iter().any(auth::is_member) {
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
            if (t >> 32) as i64 > exec::now_ms() / 1000 + 365 * 86400 {
                return err(205, format!("New $clusterTime, {}, is too far from this node's wall clock time, {}.", t >> 32, exec::now_ms() / 1000));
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
            return if get(rc, b"afterClusterTime").is_some() && self.held.is_none() { err(72, "afterClusterTime is not allowed for this command") } else { Ok(()) };
        }
        let usual = if state::has_read_default() && self.held.is_none() && session::reads(self.name) && opt_str(rc, "level").is_none() { state::read_default() } else { "" };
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
            if shared && level == "majority" && !get(self.body, b"pipeline").and_then(|p| p.items().next()).is_some_and(|s| get(s.v, b"$changeStream").is_some()) {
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
                    return err(72, format!("{} command does not support read concern snapshot outside of a transaction", self.name));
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
    pub fn keep(&self, snap: &crate::log::Snap) {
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
        Err(self.later(Duration::from_secs(3600)).unwrap_or(Err { code: TIMEOUT, msg: "operation exceeded time limit".into(), extra: vec![] }))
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
        Err(self.later(Duration::from_secs(3600)).unwrap_or(Err { code: TIMEOUT, msg: "operation exceeded time limit".into(), extra: vec![] }))
    }
    /// Must clients name a version of the API, and has this one not? Other members of a cluster need not.
    fn versioned(&self) -> Res<()> {
        let own = self.name.starts_with('_') || self.name.starts_with("replSet") || matches!(mesh::part(), Part::Shard | Part::Config);
        if params::NEEDS_API.load(Relaxed) && !own && get(self.body, b"apiVersion").is_none() {
            return err(498870, "The apiVersion parameter is required, please configure your MongoClient's API version");
        }
        Ok(())
    }
    /// Does it read a change stream?
    pub fn streams(&self) -> bool {
        self.streaming || self.name == "aggregate" && get(self.body, b"pipeline").is_some_and(|p| p.t == ARRAY && iter(p.v).next().is_some_and(|s| s.t == DOC && get(s.v, b"$changeStream").is_some()))
    }
    /// The answer of a write whose first statement a fail point stopped.
    fn halted(&mut self, code: i32, o: &mut Vec<u8>) -> Res<()> {
        let msg = "Failing write due to failpoint. The write must not be reflected.";
        if self.name.eq_ignore_ascii_case("findAndModify") {
            return err(code, msg);
        }
        self.failed = true;
        o.i32("n", 0);
        o.raw(ARRAY, b"writeErrors", &V::array([V::new(DOC, &oplog::doc(|o| {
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
        self.held.as_ref().is_some_and(|h| h.in_txn()) || crate::across::on()
    }
    /// Does a write stop at the first statement that fails?
    pub fn ordered(&self) -> bool {
        self.in_txn() || opt_bool(self.body, "ordered", true)
    }
    /// The numbers of a retryable write's statements have to be as many as those.
    pub fn check_stmts(&self, n: usize) -> Res<()> {
        let Some(ids) = get(self.body, b"stmtIds").filter(|a| a.t == ARRAY) else { return Ok(()) };
        if get(self.body, b"stmtId").is_some_and(|e| !e.is_nullish()) {
            return err(72, "May not specify both stmtId and stmtIds in write command.");
        }
        if let Some(i) = ids.items().filter_map(|e| e.as_i64()).find(|i| *i < -1) {
            return err(72, format!("Statement id must be non-negative. Got {i}"));
        }
        let mut seen = std::collections::HashSet::new();
        // -1 stands for none
        if let Some(twice) = ids.items().filter_map(|e| e.as_i64()).find(|&i| i != -1 && !seen.insert(i)) {
            return err(72, format!("Statement ids must be unique within a write command. Found duplicate statement id {twice}"));
        }
        match Some(ids.items().count()) {
            Some(k) if k != n => err(16, format!("Number of statement ids must match the number of batch entries. Got {k} statement ids but {n} operations. Statement ids: {}", expr::json(&ids))),
            _ => Ok(()),
        }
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
        extra.raw(BIN, b"collectionUUID", &[&[16, 0, 0, 0, 4], id].concat());
        extra.str("expectedCollection", name);
        match admin::colls(db, own)?.iter().find(|c| c.uuid == id) {
            Some(c) => extra.str("actualCollection", c.name()),
            None => extra.raw(NULL, b"actualCollection", &[]),
        }
        Err(Err { code: 361, msg: "Collection UUID does not match that specified".into(), extra })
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
        names(self.name, self.body)?;
        if let Some((k, _)) = self.seqs.iter().find(|s| !takes(self.name, s.0.as_bytes())) {
            return unknown(self.name, k.as_bytes());
        }
        check::once(self.name, self.body)?;
        expr::set_given(vec![]);
        let strict = STABLE.contains(&self.name) && get(self.body, b"apiStrict").is_some_and(|x| x.truthy());
        work::set_strict(strict);
        for e in iter(self.body) {
            if strict {
                stable(self.name, &e)?;
            }
            check::option(self.name, &e, self.body)?;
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
                b"apiVersion" if e.as_str() != Some("1") => return err(322, "API version must be \"1\""),
                b"apiStrict" | b"apiDeprecationErrors" if get(self.body, b"apiVersion").is_none() => return err(4886600, "Provided apiStrict and/or apiDeprecationErrors without passing apiVersion"),
                b"apiStrict" if e.truthy() && !STABLE.contains(&self.name) => return Err(not_stable(self.name)),
                b"txnNumber" | b"autocommit" | b"startTransaction" if e.is_nullish() => {}
                b"txnNumber" if e.t != I64 => return err(TYPE, format!("BSON field '{}.txnNumber' is the wrong type '{}', expected type 'long'", self.name, type_name(e.t))),
                b"autocommit" | b"startTransaction" if e.t != BOOL => return err(TYPE, format!("BSON field '{}.{}' is the wrong type '{}', expected type 'bool'", self.name, String::from_utf8_lossy(e.key), type_name(e.t))),
                b"autocommit" if !self.has("txnNumber") => return err(72, "'autocommit' field requires a transaction number to also be specified"),
                b"startTransaction" if !self.has("autocommit") => return err(72, "'startTransaction' field requires 'autocommit' field to also be specified"),
                b"txnNumber" | b"autocommit" | b"startTransaction" if !self.srv.db.log.replicated() && !router::on() => return err(20, server::no_set("Transaction numbers are only allowed on a replica set member or mongos")),
                b"apiVersion" => self.asks.api = true,
                b"autocommit" => self.asks.txn |= 1,
                b"startTransaction" => self.asks.txn |= 2,
                b"bypassDocumentValidation" if e.truthy() && self.name != "bulkWrite" => {
                    let c = self.arg.as_str().unwrap_or("");
                    self.need(On::Ns(self.db, c), "bypassDocumentValidation")?;
                }
                b"writeConcern" => {
                    let c = Concern::parse(&e, self.name)?;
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
            (_, n) if n == 0 || n > MAX_WRITES => err(16, format!("Write batch sizes must be between 1 and {MAX_WRITES}. Got {n} operations.")),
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
            _ => err(40414, format!("BSON field '{}.{name}' is missing but a required field", self.name)),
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
            let k = query::key_str(e.key)?;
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
/// Does this filter name one document's _id?
pub fn by_id(filter: &[u8]) -> bool {
    iter(filter).any(|e| e.key == b"_id" && !query::is_ops(&e) && e.t != REGEX)
}
/// Options every command takes.
pub fn generic(k: &[u8]) -> bool {
    matches!(
        k,
        b"$db" | b"lsid" | b"$clusterTime" | b"$readPreference" | b"readConcern" | b"writeConcern" | b"maxTimeMS" | b"comment" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" | b"txnNumber" | b"autocommit" | b"startTransaction"
    ) || matches!(k, b"stmtId" | b"$configTime" | b"$topologyTime" | b"$queryOptions" | b"$audit" | b"$client" | b"help" | b"clientOperationKey" | b"mayBypassWriteBlocking" | b"maxTimeMSOpOnly" | b"rawData") || check::internal(k)
}
/// The options of a command, for those whose options MongoDB checks. None: it takes whatever it is given.
pub fn options(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "find" => &["filter", "limit", "singleBatch", "batchSize", "projection", "sort", "skip", "hint", "collation", "let", "max", "min", "returnKey", "showRecordId", "tailable", "awaitData", "noCursorTimeout", "allowPartialResults", "allowDiskUse", "oplogReplay", "includeQueryStatsMetrics", "collectionUUID"],
        "insert" => &["documents", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "collectionUUID"],
        "update" => &["updates", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"],
        "delete" => &["deletes", "ordered", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds", "let", "collectionUUID"],
        "aggregate" => &["pipeline", "includeQueryStatsMetrics", "cursor", "allowDiskUse", "hint", "collation", "let", "explain", "bypassDocumentValidation", "collectionUUID"],
        "findAndModify" | "findandmodify" => &["query", "update", "remove", "sort", "new", "fields", "upsert", "arrayFilters", "hint", "collation", "let", "bypassDocumentValidation", "bypassEmptyTsReplacement"],
        "count" => &["query", "includeQueryStatsMetrics", "limit", "skip", "hint", "collation", "fields"],
        "mapReduce" | "mapreduce" => &["map", "reduce", "out", "query", "sort", "collation", "limit", "finalize", "scope", "jsMode", "verbose", "bypassDocumentValidation"],
        "distinct" => &["key", "includeQueryStatsMetrics", "query", "collation", "hint"],
        "getMore" => &["collection", "batchSize", "includeQueryStatsMetrics", "term", "lastKnownCommittedOpTime"],
        "bulkWrite" => &["ops", "nsInfo", "ordered", "errorsOnly", "cursor", "let", "bypassDocumentValidation", "bypassEmptyTsReplacement", "stmtIds"],
        "killCursors" => &["cursors"],
        "commitTransaction" | "abortTransaction" => &["txnRetryCounter", "recoveryToken"],
        "explain" => &["verbosity"],
        "create" => &[
            "capped",
            "size",
            "max",
            "validator",
            "validationLevel",
            "validationAction",
            "indexOptionDefaults",
            "viewOn",
            "pipeline",
            "collation",
            "timeseries",
            "clusteredIndex",
            "expireAfterSeconds",
            "changeStreamPreAndPostImages",
            "storageEngine",
            "idIndex",
            "encryptedFields",
            "temp",
            "flags",
        ],
        "setIndexCommitQuorum" => &["indexNames", "commitQuorum"],
        "createIndexes" => &["indexes", "commitQuorum", "ignoreUnknownIndexOptions", "collectionUUID"],
        "dropIndexes" | "deleteIndexes" => &["index", "collectionUUID"],
        "collMod" => &["index", "validator", "validationLevel", "validationAction", "viewOn", "pipeline", "timeseries", "expireAfterSeconds", "changeStreamPreAndPostImages", "cappedSize", "cappedMax", "dryRun", "collectionUUID"],
        "renameCollection" => &["to", "dropTarget", "stayTemp", "collectionUUID"],
        "drop" => &["collectionUUID"],
        "listCollections" => &["filter", "nameOnly", "authorizedCollections", "cursor"],
        "listIndexes" => &["cursor", "includeBuildUUIDs", "includeIndexBuildInfo"],
        "listDatabases" => &["filter", "nameOnly", "authorizedDatabases"],
        "compact" => &["force", "freeSpaceTargetMB", "dryRun"],
        "collStats" => &["scale"],
        "dbStats" => &["scale", "freeStorage"],
        "profile" => &["slowms", "sampleRate", "filter"],
        "analyzeShardKey" => &["key", "keyCharacteristics", "readWriteDistribution", "sampleRate", "sampleSize"],
        "configureQueryAnalyzer" => &["mode", "samplesPerSecond"],
        "saslStart" => &["mechanism", "payload", "options", "autoAuthorize"],
        "saslContinue" => &["conversationId", "payload"],
        "authenticate" => &["mechanism", "user"],
        "logout" => &[],
        "rotateCertificates" => &["message"],
        "connectionStatus" => &["showPrivileges"],
        "fsync" => &["lock", "fsyncLockAcquisitionTimeoutMillis", "forBackup"],
        "createBackup" => &["backupDir"],
        "fsyncUnlock" => return None, // it takes anything
        "ping" | "dropDatabase" | "endSessions" | "refreshSessions" | "buildInfo" | "buildinfo" | "hostInfo" => &[],
        _ => return cluster::options(name).or_else(|| shard::options(name)).or_else(|| users::options(name)).or_else(|| server::options(name)).or_else(|| upkeep::options(name)).or_else(|| state::options(name)),
    })
}
fn takes(name: &str, k: &[u8]) -> bool {
    generic(k) || options(name).is_none_or(|o| o.iter().any(|x| x.as_bytes() == k))
}
fn unknown<T>(name: &str, k: &[u8]) -> Res<T> {
    if k == b"jsonSchema" {
        return err(4662500, format!("BSON field '{name}.jsonSchema' is an unknown field. This command may be meant for a mongocryptd process."));
    }
    err(40415, format!("BSON field '{name}.{}' is an unknown field.", String::from_utf8_lossy(k)))
}
/// A misspelled option must not be passed over: a find whose filter is ignored finds everything.
pub fn known(name: &str, body: &[u8]) -> Res<()> {
    names(name, body)?;
    iter(body).skip(1).try_for_each(|e| check::option(name, &e, body))
}
/// The same, but looks only at the names.
fn names(name: &str, body: &[u8]) -> Res<()> {
    let Some(o) = options(name) else { return Ok(()) };
    match iter(body).skip(1).find(|e| !generic(e.key) && !o.iter().any(|x| x.as_bytes() == e.key)) {
        Some(e) => unknown(name, e.key),
        None => Ok(()),
    }
}
/// The collation a command or statement asks for. None: it leaves that to the collection.
pub fn collation(name: &str, d: &[u8]) -> Res<Option<Rule>> {
    match get(d, b"collation") {
        None => Ok(None),
        Some(e) if e.t == NULL || e.t == DOC && is_empty(e.v) => Ok(None),
        Some(e) if e.t == DOC => collation::read(e.v).map(Some),
        Some(e) => err(TYPE, format!("BSON field '{name}.collation' is the wrong type '{}', expected type 'object'", type_name(e.t))),
    }
}
/// Makes comparisons follow the collation that `d` asks for, or else the collection's own.
pub fn collate(name: &str, d: &[u8], c: Option<&Coll>) -> Res<()> {
    collation::set(match collation(name, d)? {
        Some(r) if c.is_some_and(|c| c.is_view() && !collation::same(r, c.rule)) => return err(167, "Cannot override a view's default collation"),
        Some(r) => r,
        None => c.and_then(|c| c.rule),
    });
    Ok(())
}
/// The commands of MongoDB's stable API that exist here.
const STABLE: &[&str] = &[
    "abortTransaction", "aggregate", "bulkWrite", "collMod", "commitTransaction", "count", "create", "createIndexes", "delete", "drop", "dropDatabase", "dropIndexes", "endSessions", "explain", "find", "findAndModify", "getMore", "hello", "insert",
    "killCursors", "listCollections", "listDatabases", "listIndexes", "ping", "refreshSessions", "renameCollection", "saslContinue", "saslStart", "update",
];
/// Refuses fields of a command that are not in the stable API.
fn stable(name: &str, e: &El) -> Res<()> {
    let k = query::key_str(e.key)?;
    let not = match (name, k) {
        ("aggregate" | "count" | "delete" | "find" | "insert" | "update", "collectionUUID") => true,
        ("aggregate", "explain" | "isMapReduceCommand" | "resumeToken" | "startAt" | "requestResumeToken") => true,
        ("find", "awaitData" | "max" | "min" | "noCursorTimeout" | "oplogReplay" | "readOnce" | "returnKey" | "showRecordId" | "tailable" | "term" | "$_requestResumeToken" | "$_resumeAfter" | "$_startAt") => true,
        ("getMore", "term" | "lastKnownCommittedOpTime") => true,
        ("count", "fields") => true,
        ("listIndexes", "includeBuildUUIDs" | "includeIndexBuildInfo") => true,
        ("create", "changeStreamPreAndPostImages" | "encryptedFields" | "flags" | "indexOptionDefaults" | "max" | "size" | "storageEngine") => true,
        ("collMod", "changeStreamPreAndPostImages" | "dryRun" | "cappedSize" | "cappedMax" | "recordPreImages") => true,
        ("update", "updates") if e.t == ARRAY => return if e.items().any(|u| u.t == DOC && get(u.v, b"sort").is_some()) { unstable("sort") } else { Ok(()) },
        _ => false,
    };
    if not { unstable(k) } else { Ok(()) }
}
fn unstable(k: &str) -> Res<()> {
    err(323, format!("BSON field '{k}' is not allowed with apiStrict:true."))
}
pub fn hint(d: &[u8]) -> Res<Option<Vec<u8>>> {
    let Some(h) = get(d, b"hint").filter(|h| !(h.t == DOC && is_empty(h.v))) else { return Ok(None) };
    if h.t == DOC
        && let Some(n) = get(h.v, b"$natural")
        && !(iter(h.v).count() == 1 && n.is_num() && n.as_f64().abs() == 1.0)
    {
        return bad("$natural hint cannot be set to a value other than -1 or 1.");
    }
    let mut o = Vec::new();
    let a = o.begin();
    o.raw(h.t, b"", h.v);
    o.end(a);
    Ok(Some(o))
}
/// A sort by $natural leaves no choice for a hint.
pub fn natural(sort: &expr::SortSpec, d: &[u8]) -> Res<()> {
    let Some((_, back)) = sort.first().filter(|s| s.0.s == "$natural") else { return Ok(()) };
    let Some(h) = get(d, b"hint").filter(|h| !(h.t == DOC && is_empty(h.v))) else { return Ok(()) };
    match get(h.v, b"$natural").filter(|_| h.t == DOC) {
        None => bad("index hint not allowed with $natural sort order"),
        Some(n) if (n.as_f64() < 0.0) != *back => bad("$natural hint must be in the same direction as $natural sort order"),
        _ => Ok(()),
    }
}
pub fn sort(d: &[u8], key: &str) -> Res<expr::SortSpec> {
    match get(d, key.as_bytes()) {
        Some(s) if s.t == DOC && iter(s.v).any(|e| e.key == b"$natural") => {
            let mut it = iter(s.v);
            let back = match (it.next().unwrap(), it.next()) {
                (e, None) if e.is_num() && e.as_f64().abs() == 1.0 => e.as_f64() < 0.0,
                _ => return bad("$natural sort cannot be set to a value other than -1 or 1."),
            };
            Ok(vec![(query::Path::new("$natural"), back)])
        }
        Some(s) if s.t == DOC => {
            iter(s.v).try_for_each(|e| field_path(&String::from_utf8_lossy(e.key)))?;
            if iter(s.v).count() > 32 {
                return err(13103, "too many compound keys");
            }
            let one = |e: &El| match (e.is_num().then(|| e.whole()), e.t) {
                (Some(1), _) => Ok((query::Path::new(query::key_str(e.key)?), false)),
                (Some(-1), _) => Ok((query::Path::new(query::key_str(e.key)?), true)),
                _ if e.is_num() => err(15975, "$sort key ordering must be 1 (for ascending) or -1 (for descending)"),
                (_, DOC) => match get(e.v, b"$meta") {
                    Some(m) if iter(e.v).count() == 1 => meta::sort_path(&m).map(|p| (p, true)),
                    Some(_) => err(PARSE, "Cannot have additional keys in a $meta sort specification"),
                    _ => err(17312, "$meta is the only expression supported by $sort right now"),
                },
                _ => err(15974, format!("Illegal key in $sort specification: {}: {}", String::from_utf8_lossy(e.key), expr::json(e))),
            };
            let mut v = vec![];
            for e in iter(s.v) {
                v.push(one(&e)?);
                stage::once(&v)?;
            }
            Ok(v)
        }
        None => Ok(vec![]),
        Some(s) if s.t == NULL => Ok(vec![]),
        Some(s) => err(TYPE, format!("BSON field 'sort' is the wrong type '{}', expected type 'object'", type_name(s.t))),
    }
}

// ---- reading ----

/// Checks what the types of find's options do not say.
fn find_options(b: &[u8]) -> Res<()> {
    if get(b, b"writeConcern").is_some_and(|e| e.t == DOC) {
        return err(72, "Command does not support writeConcern");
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
        return err(15, "FieldPath is too long");
    }
    for part in s.split('.') {
        if part.is_empty() {
            return err(15998, "Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not be empty strings.");
        }
        if expr::bad_dollar(part) {
            return err(16410, format!("Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not start with '$', given '{part}'."));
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
    if mesh::part() == Part::Shard { opt_int(b, "_asks", 0) as u8 } else { 0 }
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
        return err(224, "$expr is not allowed in this context");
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
                return err(168, format!("Option {k} not supported in aggregation."));
            }
        }
        if opt_bool(b, "tailable", false) && !oplog {
            return err(168, "Tailable cursors are not supported in aggregation.");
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
                crate::spare::room(o, doc.len() + 64);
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
        return err(168, "Tailable cursors are not supported in aggregation.");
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
        q.hint = Some(oplog::doc(|o| o.doc("", &oplog::doc(|o| o.i32("$natural", 1)))));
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
/// Writes the first batch and keeps the cursor when there may be more.
pub fn open_cursor(cx: &mut Cx, kind: Kind, ns: String, batch: usize, single: bool, light: bool, o: &mut Vec<u8>) -> Res<()> {
    let keep = opt_bool(cx.body, "noCursorTimeout", false);
    let tails = match &kind {
        Kind::Agg(a) => a.tails(),
        Kind::Find(c, _) => c.follows(),
        Kind::Far(m, ..) => m.tails(),
        _ => false,
    };
    let mut cur = Box::new(Cur {
        kind,
        ns,
        db: cx.db.into(),
        owner: cx.sess.users.clone(),
        needs: vec![],
        session: get(opt_doc(cx.body, "lsid"), b"id").map(|i| i.v.to_vec()),
        used: Instant::now(),
        born: Instant::now(),
        batches: 0,
        left: None,
        given: 0,
        keep,
        light: light || tails,
        each: 0,
        now: expr::now(),
        tails,
        waits: tails && (cx.name == "aggregate" || opt_bool(cx.body, "awaitData", false)),
        plan: String::new(),
        command: vec![],
        at: if router::on() { router::moment() } else { cx.run.view.as_ref().filter(|v| v.told).map(|v| v.snap.ts) },
        view: cx.run.view.clone().filter(|v| v.txn.is_none()),
        tells: mesh::part() == Part::Shard && get(cx.body, b"_asks").is_some(),
        txn: txn_number(cx.body),
        api: cx.api(),
        rule: collation::current(),
        options: router::options(),
        held: vec![],
    });
    let c = o.begin_el(DOC, b"cursor");
    let (ns, time) = (cur.ns.clone(), cur.at);
    let bulk = cx.name == "bulkWrite";
    let lead = cx.name.starts_with("list") || bulk || matches!(&cur.kind, Kind::Agg(a) if a.lead); // these name the cursor before its documents, as in MongoDB
    let mut at = 0;
    if lead {
        o.i64("id", 0);
        at = o.len() - 8;
        if !bulk {
            o.str("ns", &ns);
        }
    }
    let a = o.begin_el(ARRAY, b"firstBatch");
    let more = batch == 0 && !single && !matches!(&cur.kind, Kind::List(v, _) if v.is_empty()) || cur.fill(cx, batch, None, o)?;
    o.end(a);
    let resume = if let Kind::Agg(a) = &cur.kind { a.token() } else { None };
    let mut id = 0;
    if more && !single {
        id = (expr::random_u64() >> 1) as i64;
        if cx.srv.auth {
            cur.needs = if cx.name == "find" { vec![(cx.db.into(), cx.arg.as_str().unwrap_or("").into(), "find")] } else { std::mem::take(&mut cx.needs) };
        }
        cur.plan = cx.run.plan.clone();
        // the profiler may be turned on while the cursor is open
        cur.command = shown(cx.name, cx.body);
        cx.cursor.0 = id;
        cur.batches = 1;
        cur.left = cx.run.deadline.filter(|_| !cur.waits).map(|d| d.saturating_duration_since(Instant::now()));
        cx.srv.cursors.lock().unwrap().insert(id, cur);
        cx.stats.add(status::CURSORS, 1);
        cx.open = true;
    }
    if let Some(t) = resume {
        t.put("postBatchResumeToken", o);
    }
    if lead {
        o[at..at + 8].copy_from_slice(&id.to_le_bytes());
    } else {
        o.i64("id", id);
    }
    if !lead || bulk {
        o.str("ns", &ns);
    }
    if let Some(t) = time.filter(|_| cx.run.plan != "EOF") {
        o.raw(TS, b"atClusterTime", &t.to_le_bytes());
    }
    o.end(c);
    varies(o);
    shard::tell_rule(cx, o);
    Ok(())
}
/// Tells a router not to keep the answer for the next time it asks the same.
fn varies(o: &mut Vec<u8>) {
    if work::varied() && mesh::part() == Part::Shard {
        o.bool("_varies", true);
    }
}
/// The number of the transaction a command belongs to.
fn txn_number(b: &[u8]) -> Option<i64> {
    get(b, b"autocommit").and_then(|_| get(b, b"txnNumber")).and_then(|n| n.as_i64())
}
impl Drop for Cur {
    fn drop(&mut self) {
        if self.batches > 0 {
            status::cursor_ends(self.born.elapsed().as_secs(), self.batches > 1);
        }
    }
}
impl Cur {
    pub fn owned_by(&self, users: &[(String, String)]) -> bool {
        self.owner == users
    }
    /// Adds up to n documents to the array being written. False at the end.
    fn fill(&mut self, cx: &mut Cx, n: usize, wait: Option<i64>, o: &mut Vec<u8>) -> Res<bool> {
        // MongoDB counts what comes before the documents too
        let head = match (&self.kind, self.batches) {
            (_, 1..) => 57,
            (Kind::Find(..), _) => 58,
            _ => 53,
        };
        let start = o.len();
        let tells = self.tells;
        // With little memory replies are smaller, as many clients may be slow to take theirs. The next batch has the rest, if there is one.
        let last = cx.name == "find" && opt_bool(cx.body, "singleBatch", false);
        let most = if last { BATCH_BYTES } else { BATCH_BYTES.min((work::machine() / 32).max(1 << 20) as usize) };
        let full = |o: &[u8], doc: usize| o.len() - start + doc + head > most;
        let mut i = 0;
        if n == 0 {
            return Ok(!matches!(&self.kind, Kind::List(v, _) if v.is_empty()));
        }
        let db = &cx.srv.db;
        let more = match &mut self.kind {
            Kind::Find(c, p) => {
                let m = if p.is_some() { c.q.filter.clone() } else { M::True };
                let rids = c.rids;
                if !self.held.is_empty() {
                    o.raw(DOC, &idx(i), &self.held);
                    i += 1;
                    if i == n {
                        self.held.clear();
                        cx.nret = 1;
                        self.given += 1;
                        return Ok(!c.done);
                    }
                }
                let mut left = vec![];
                let cmd = if cx.name == "getMore" { "getMore" } else { "find" };
                c.each(db, &mut cx.run, &mut |rid, d| {
                    crate::spare::room(o, d.len() + 64);
                    let before = o.len();
                    o.raw(DOC, &idx(i), &[]);
                    let at = o.len();
                    exec::emit(d, p, &m, o)?;
                    if rids {
                        o.pop();
                        o.i64("$recordId", rid as i64 + 1);
                        o.end(at);
                    }
                    if tells {
                        meta::tag(o, at, &meta::now());
                    }
                    if i > 0 && full(&o[..before], o.len() - at) {
                        left = o.split_off(at);
                        o.truncate(before);
                        return Ok(false);
                    }
                    if i > 0 && o.len() - start > LONG {
                        work::pool()?; // a first batch can still start over there
                    }
                    i += 1;
                    Ok(i < n)
                })
                .map_err(|e| e.during(cmd, &self.ns))?;
                self.held = left;
                self.each = (o.len() - start) / i.max(1);
                !c.done || !self.held.is_empty()
            }
            Kind::Agg(a) => {
                let cmd = if cx.name == "getMore" { "getMore" } else { "aggregate" };
                let mut env = Env::new(cx.srv, &mut cx.run, &self.db);
                a.tells = tells;
                let more = loop {
                    if i >= n {
                        // a stream that has come to its end says so in the next batch
                        break a.tails() || !a.finished();
                    }
                    let Some(d) = a.next(&mut env, n - i).map_err(|e| e.during(cmd, &self.ns))? else { break a.dry };
                    if i > 0 && full(o, d.len()) {
                        break true;
                    }
                    crate::spare::room(o, d.len() + 64);
                    o.raw(DOC, &idx(i), d);
                    if tells {
                        let at = o.len() - d.len();
                        meta::tag(o, at, a.known());
                    }
                    a.took();
                    i += 1;
                };
                a.rest();
                more
            }
            Kind::Far(m, p, met) => {
                let mut left = std::mem::take(&mut self.held);
                if !left.is_empty() {
                    o.raw(DOC, &idx(i), &left);
                    left.clear();
                    i += 1;
                }
                let more = i >= n
                    || m.each(n - i, wait.filter(|_| i == 0), &mut |d| {
                        let before = o.len();
                        o.raw(DOC, &idx(i), &[]);
                        let at = o.len();
                        exec::emit(d, p, met, o)?;
                        if i > 0 && full(&o[..before], o.len() - at) {
                            left = o.split_off(at);
                            o.truncate(before);
                            return Ok(false);
                        }
                        i += 1;
                        Ok(i < n)
                    })?;
                self.held = left;
                more || !self.held.is_empty()
            }
            Kind::List(v, at) => {
                while i < n && *at < v.len() && (i == 0 || !full(o, v[*at].len())) {
                    o.raw(DOC, &idx(i), &v[*at]);
                    *at += 1;
                    i += 1;
                }
                *at < v.len()
            }
        };
        cx.nret = i as i64;
        self.given += i as i64;
        Ok(more)
    }
    /// May a batch of up to n documents take long to put together? The size of the documents is a guess.
    fn long(&self, n: usize) -> bool {
        match &self.kind {
            Kind::Find(c, _) if self.light && !self.tails => {
                let (count, bytes) = c.size;
                let most = if c.left < 0 { count } else { count.min(c.left as usize) };
                let n = most.min(n);
                n > BUDGET as usize || n.saturating_mul(self.each.max(bytes / count.max(1))) > LONG
            }
            _ => !self.light,
        }
    }
    /// What currentOp tells about it. `op`: the operation that reads on with it.
    fn about(&self, id: i64, op: Option<i64>) -> Vec<u8> {
        let ago = |t: Instant| exec::now_ms() - t.elapsed().as_millis() as i64;
        oplog::doc(|o| {
            o.i64("cursorId", id);
            o.raw(DATE, b"createdDate", &ago(self.born).to_le_bytes());
            o.raw(DATE, b"lastAccessDate", &ago(self.used).to_le_bytes());
            o.i64("nDocsReturned", self.given);
            o.i64("nBatchesReturned", self.batches as i64);
            o.bool("noCursorTimeout", self.keep);
            o.bool("tailable", self.tails);
            o.bool("awaitData", self.waits);
            o.doc("originatingCommand", &self.command);
            if let Some(op) = op {
                o.i64("operationUsingCursorId", op);
            }
            if let Kind::Agg(a) = &self.kind
                && let Some(t) = a.token()
            {
                let x = o.begin_el(DOC, b"changeStreams");
                o.raw(TS, b"optime", &t.ts.to_le_bytes());
                o.end(x);
            }
        })
    }
    fn summary(&self) -> &str {
        if self.plan.is_empty() { "QUEUED_DATA" } else { &self.plan }
    }
    /// The entry of $currentOp for a cursor that nobody uses just now.
    pub fn idle(&self, id: i64, me: &str) -> Vec<u8> {
        oplog::doc(|o| {
            o.str("type", "idleCursor");
            o.str("host", me);
            o.str("ns", &self.ns);
            if let Some(s) = &self.session {
                let x = o.begin_el(DOC, b"lsid");
                o.raw(BIN, b"id", s);
                o.raw(BIN, b"uid", &[&[32, 0, 0, 0, 0][..], &txn::user_of(&self.owner)].concat());
                o.end(x);
            }
            if !self.owner.is_empty() {
                crate::admin::put_users(o, "effectiveUsers", &self.owner);
            }
            o.str("planSummary", self.summary());
            o.doc("cursor", &self.about(id, None));
        })
    }
}
fn get_more(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let id = match cx.arg {
        e if e.t == I64 => e.as_i64().unwrap(),
        e if e.t == NULL => return err(40414, "BSON field 'getMore.getMore' is missing but a required field"),
        e => return err(TYPE, format!("BSON field 'getMore.getMore' is the wrong type '{}', expected type 'long'", type_name(e.t))),
    };
    match opt_str(cx.body, "collection") {
        Some("") => return err(73, "Collection names cannot be empty"),
        Some(c) if c.starts_with('.') => return err(73, format!("Collection names cannot start with '.': {c}")),
        Some(c) if c.contains('\0') => return err(73, "Collection names cannot have embedded null characters"),
        Some(_) => {}
        None => return err(40414, "BSON field 'getMore.collection' is missing but a required field"),
    }
    let batch = match opt_int(cx.body, "batchSize", 0) {
        0 => usize::MAX,
        n if n < 0 => return bad("Batch size for getMore must be nonnegative"),
        n => n as usize,
    };
    let turn = cx.srv.news.turn.load(SeqCst);
    let (mut cur, bulky) = {
        let mut all = cx.srv.cursors.lock().unwrap();
        let Some(c) = all.get(&id) else { return err(CURSOR_NOT_FOUND, format!("cursor id {id} not found")) };
        if cx.srv.auth && c.owner != cx.sess.users {
            return err(UNAUTHORIZED, format!("cursor id {id} was not created by the authenticated user"));
        }
        if c.ns != format!("{}.{}", cx.db, opt_str(cx.body, "collection").unwrap_or("")) {
            return err(UNAUTHORIZED, format!("Requested getMore on namespace '{}.{}', but cursor belongs to a different namespace {}", cx.db, opt_str(cx.body, "collection").unwrap_or(""), c.ns));
        }
        if cx.srv.auth && !c.needs.iter().all(|(db, n, act)| cx.may(&On::Ns(db, n), act)) {
            return err(UNAUTHORIZED, format!("not authorized for getMore with cursor id {id}"));
        }
        let mine = get(opt_doc(cx.body, "lsid"), b"id").map(|i| i.v);
        if c.session.as_deref() != mine {
            let show = |s: &[u8]| txn::hex(&s[5.min(s.len())..]);
            return match (&c.session, mine) {
                (None, Some(m)) => err(50736, format!("Cannot run getMore on cursor {id}, which was not created in a session, in session {}", show(m))),
                (Some(s), None) => err(50737, format!("Cannot run getMore on cursor {id}, which was created in session {}, without an lsid", show(s))),
                (s, m) => err(50738, format!("Cannot run getMore on cursor {id}, which was created in session {}, in session {}", show(s.as_deref().unwrap_or(&[])), show(m.unwrap_or(&[])))),
            };
        }
        let mine = txn_number(cx.body);
        if c.txn != mine {
            return match (c.txn, mine) {
                (None, m) => err(50739, format!("Cannot run getMore on cursor {id}, which was not created in a transaction, in transaction {}", m.unwrap_or(-1))),
                (Some(t), None) => err(50740, format!("Cannot run getMore on cursor {id}, which was created in transaction {t}, without a txnNumber")),
                (Some(t), Some(m)) => err(50741, format!("Cannot run getMore on cursor {id}, which was created in transaction {t}, in transaction {m}")),
            };
        }
        let api = cx.api();
        if c.api != api {
            return err(347, format!("API parameter mismatch: getMore used params {}, the cursor-creating command used {}", txn::braced(&api), txn::braced(&c.api)));
        }
        if !c.waits && get(cx.body, b"maxTimeMS").is_some_and(|e| e.t != NULL) {
            return bad("cannot set maxTimeMS on getMore command for a non-awaitData cursor");
        }
        let long = c.long(batch);
        if long {
            cx.run.heavy()?; // before the cursor moves: a batch cannot start over
        } else if !cx.run.pooled() && matches!(c.kind, Kind::Find(..)) {
            // later it would have to wait for the collection however long that takes
            let ns = c.ns.clone();
            if let Some(c) = cx.srv.db.any(&ns)? {
                drop(c.look()?);
            }
        }
        let bulky = long && c.light;
        (all.remove(&id).unwrap(), bulky)
    };
    // an application's own threads are as many as it wants
    if bulky && !cfg!(feature = "embed") {
        work::bulky()?;
    }
    if cx.srv.db.profiling.load(Relaxed) {
        cx.cursor = (id, Some(cur.command.clone()).filter(|c| !c.is_empty()));
    }
    // for a cursor that waits for more, the time limit is how long
    let wait = get(cx.body, b"maxTimeMS").and_then(|e| e.as_i64()).filter(|n| *n > 0).map(|n| Duration::from_millis(n as u64));
    if cur.waits {
        // with other members that rings those who wait, this command too, and happens after each flush anyway
        cx.srv.repl.iter().filter(|r| !r.several()).for_each(|r| r.commit(cx.srv));
        cx.run.deadline = None;
        work::until(None); // or a moment's delay ends the cursor
    } else if let Some(left) = cur.left {
        cx.run.deadline = Some(Instant::now() + left);
        work::until(cx.run.deadline);
        failpoint::time()?;
    }
    cx.streaming = matches!(&cur.kind, Kind::Agg(a) if a.token().is_some());
    if failpoint::any() {
        failpoint::cursor()?;
    }
    work::pin();
    cx.run.budget = i64::MAX;
    expr::set_now(cur.now);
    cx.srv.db.any(&cur.ns)?; // counts for top
    cx.ns = Some(cur.ns.clone());
    cx.run.plan = cur.plan.clone();
    if cx.run.pooled()
        && let Some(i) = cx.srv.ops.lock().unwrap().values().find(|i| i.conn == cx.sess.id)
    {
        *i.cursor.lock().unwrap() = (cur.summary().into(), cur.about(id, Some(i.id)));
    }
    cur.batches += 1;
    if cur.view.is_some() {
        cx.run.view = cur.view.clone();
    }
    collation::set(cur.rule);
    // before it looks, so that nothing is missed that comes meanwhile
    let stands = match &cur.kind {
        Kind::Find(c, _) if cur.waits && cur.view.is_none() => c.stands(),
        _ => None,
    };
    if router::on() {
        router::resume(&cur.options, cx.body);
    }
    let c = o.begin_el(DOC, b"cursor");
    let a = o.begin_el(ARRAY, b"nextBatch");
    let more = cur.fill(cx, batch, wait.map(|w| w.as_millis() as i64), o)?;
    o.end(a);
    if let Kind::Agg(a) = &cur.kind {
        if let Some(t) = a.token() {
            t.put("postBatchResumeToken", o);
        }
        if a.invalidated() && !more {
            o.bool("invalidated", true);
        }
    }
    o.i64("id", if more { id } else { 0 });
    o.str("ns", &cur.ns);
    if let Some(t) = cur.at {
        o.raw(TS, b"atClusterTime", &t.to_le_bytes());
    }
    o.end(c);
    varies(o);
    if more {
        cur.used = Instant::now();
        cur.left = cur.left.and(cx.run.deadline).map(|d| d.saturating_duration_since(cur.used));
        let tells = if let Kind::Agg(a) = &mut cur.kind { a.tells(cx.nret > 0) } else { false };
        // (the shard of a router's tailable cursor has waited this long already)
        let waits = cx.nret == 0 && cur.waits && !tells && !matches!(cur.kind, Kind::Far(..));
        if waits {
            // it is in use until the command looks again, however soon others are taken for forgotten
            cur.used = news::look(cx.until.unwrap_or(cur.used + wait.unwrap_or(Duration::from_secs(1))));
        }
        let place = match &cur.kind {
            Kind::Agg(a) => a.watches().map(|(s, seen)| Place::Scope(s.into(), seen)),
            _ => stands.map(|(c, ver)| Place::Tail(c, ver)),
        };
        cx.news = place.filter(|_| waits).map(|p| cx.srv.news.watch(p, turn));
        {
            let mut all = cx.srv.cursors.lock().unwrap();
            // whoever ended it meanwhile did not find it there
            if cx.run.killed.as_ref().is_some_and(|k| k.load(SeqCst)) {
                return err(INTERRUPTED, "operation was interrupted");
            }
            all.insert(id, cur);
        }
        cx.open = true;
        if waits && let Some(wait) = cx.later(wait.unwrap_or(Duration::from_secs(1))) {
            return Err(wait);
        }
    }
    Ok(())
}
fn end_txn(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(h) = &mut cx.held else { return err(20, server::no_set("Transaction numbers are only allowed on a replica set member or mongos")) };
    if cx.name == "abortTransaction" { txn::rollback(h) } else { txn::commit(h).map(|_| ()) }
}
fn kill_cursors(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (mut gone, mut none) = (vec![], vec![]);
    cx.ns()?; // which collection it names makes no difference
    let ids = get(cx.body, b"cursors").filter(|e| e.t != NULL);
    let Some(all) = &ids else { return err(40414, "BSON field 'killCursors.cursors' is missing but a required field") };
    if let Some(e) = all.items().find(|e| e.t != I64 && !e.is_nullish()) {
        return err(TYPE, format!("BSON field 'killCursors.cursors.{}' is the wrong type '{}', expected type 'long'", String::from_utf8_lossy(e.key), type_name(e.t)));
    }
    // the command that has a cursor just now
    let user = |id: i64| cx.srv.ops.lock().unwrap().values().find(|i| i.kind == "getmore" && opt_int(&i.command, "getMore", 0) == id).cloned();
    if cx.srv.auth {
        // The namespace of a cursor that is someone else's: of the command that has it just now, or of the cursor itself. The one
        // that killCursors names says nothing about either.
        let foreign = |cx: &Cx, id: i64| {
            let kept = cx.srv.cursors.lock().unwrap().get(&id).map(|c| (c.owner != cx.sess.users, c.ns.clone()));
            let run = user(id).map(|i| (i.users != cx.sess.users, i.ns.clone()));
            let other = kept.as_ref().is_some_and(|k| k.0) || run.as_ref().is_some_and(|r| r.0);
            run.or(kept).filter(|_| other).map(|x| x.1)
        };
        for id in ids.iter().flat_map(|e| e.items()) {
            let Some(ns) = foreign(cx, id.as_i64().unwrap_or(0)) else { continue };
            // the right on the cluster covers every cursor; for a list of collections it is the database that counts
            if !cx.may(&On::Cluster, "killAnyCursor") {
                let (db, coll) = ns.split_once('.').unwrap_or((&ns, ""));
                cx.need(if coll == "$cmd.listCollections" { On::Db(db) } else { On::Ns(db, coll) }, "killAnyCursor")?;
            }
        }
    }
    for id in ids.iter().flat_map(|e| e.items()).filter_map(|e| e.as_i64()) {
        let mut all = cx.srv.cursors.lock().unwrap();
        let mine = get(opt_doc(cx.body, "lsid"), b"id").map(|i| i.v);
        if let (Some(now), Some(c)) = (txn_number(cx.body), all.get(&id)) {
            let show = |s: Option<&[u8]>| s.map_or("(None)".into(), |s| txn::hex(&s[5.min(s.len())..]));
            if c.session.as_deref() != mine {
                return err(8912345, format!("tried to kill a cursor {id} belonging to session {} while in txn {now} of session {}", show(c.session.as_deref()), show(mine)));
            }
            if c.txn != Some(now) {
                return err(8912321, format!("tried to kill a cursor {id} belonging to txn {} while in txn {now} of session {}", c.txn.map_or("(None)".into(), |t| t.to_string()), show(mine)));
            }
        }
        let c = all.remove(&id);
        if c.is_some() {
            drop(all);
            drop(c);
            gone.push(V::i64(id));
        } else if let Some(i) = user(id) {
            i.killed.store(true, SeqCst); // with the table locked, so that the cursor does not come back
            gone.push(V::i64(id));
        } else {
            none.push(V::i64(id));
        }
    }
    if !gone.is_empty() {
        cx.srv.ring(); // a getMore may wait with one of them
    }
    for (k, v) in [("cursorsKilled", gone), ("cursorsNotFound", none), ("cursorsAlive", vec![]), ("cursorsUnknown", vec![])] {
        o.raw(ARRAY, k.as_bytes(), &V::array(v).b);
    }
    Ok(())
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
            return err(165, format!("Failed to resolve view '{ns} :: caused by :: View depth too deep or view cycle detected; maximum depth is 20"));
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
        return err(167, "Cannot override a view's default collation");
    }
    // a change stream does not take on the collation of its collection
    let stream = p.items().next().is_some_and(|s| s.t == DOC && get(s.v, b"$changeStream").is_some());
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
    if stages.iter().any(|s| matches!(s, Stage::Lookup(_) | Stage::Union(..) | Stage::Facet(_) | Stage::Step(_))) && !crate::router::on() {
        stage::rights(&stages, &at, &mut read);
    }
    for (db, c, _) in read.iter().filter(|r| r.2 == "find" && Some(&r.1[..]) != from) {
        let ns = format!("{db}.{c}");
        if find_any(&srv.db, &cx.run, &ns)?.is_some_and(|v| v.is_view() && !collation::same(rule, v.rule)) {
            return err(167, format!("Cannot override a view's default collation{ns}"));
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
        return err(73, format!("$changeStream may not be opened on the internal {}.{n} collection", cx.db));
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
            return err(166, format!("Namespace {ns} is a view, not a collection"));
        }
        if let Some(l) = opt_str(opt_doc(body, "readConcern"), "level").filter(|l| *l != "majority") {
            return err(72, format!("Command aggregate does not support {{ readConcern: {{ level: \"{l}\", provenance: \"clientSupplied\" }} }} :: caused by :: Aggregation stage $changeStream cannot run with a readConcern other than 'majority'. Current readConcern: {l}"));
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
        Some(s) => err(72, format!("Command aggregate does not support {{ readConcern: {{ level: \"linearizable\", provenance: \"clientSupplied\" }} }} :: caused by :: {s} cannot be used with a 'linearizable' read concern level")),
        None => Ok(()),
    }
}
fn aggregate(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if get(cx.body, b"pipeline").is_none() {
        return err(40414, "BSON field 'aggregate.pipeline' is missing but a required field");
    }
    if opt_bool(cx.body, "explain", false) {
        if get(cx.body, b"writeConcern").is_some() {
            return err(PARSE, "Aggregation explain does not support the 'writeConcern' option");
        }
        return explain::explain_of(cx, cx.body, true, o);
    }
    match (cx.arg.as_str(), cx.arg.as_i64()) {
        (Some(_), _) => _ = cx.ns()?,
        _ if cx.arg.is_num() && (cx.arg.as_f64() == 1.0) => {}
        _ if !cx.arg.is_num() => return err(73, format!("Collection name has invalid type {}", type_name(cx.arg.t))),
        _ => return bad("Invalid command format: the 'aggregate' field must specify a collection name or 1"),
    }
    if get(cx.body, b"pipeline").is_none() {
        return err(40414, "BSON field 'aggregate.pipeline' is missing but a required field");
    }
    let p = get(cx.body, b"pipeline").unwrap_or(El::MISSING);
    if p.t != ARRAY {
        return err(TYPE, "A pipeline must be an array of objects");
    }
    if p.items().any(|s| s.t != DOC) {
        return err(TYPE, "Each element of the 'pipeline' array must be an object");
    }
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
    let stores = get(cx.body, b"pipeline").and_then(|p| iter(p.v).last()).and_then(|s| iter(s.v).next()).is_some_and(|e| matches!(e.key, b"$out" | b"$merge"));
    let _away = stores.then(|| crate::afar::Away::new(cx)).flatten();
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
            return err(PARSE, format!("Expected an integer: limit: {}", expr::json(&l)));
        }
    }
    let ns = cx.ns()?;
    let coll = find_any(&cx.srv.db, &cx.run, &ns)?;
    collate("count", cx.body, coll.as_deref())?;
    let filter = expr::early(|| cx.filter(get(cx.body, b"query").filter(|q| !q.is_nullish()))).map_err(|e| no_builtin(e, "count", &ns))?;
    let q = Query { filter, skip: opt_int(cx.body, "skip", 0), limit: opt_int(cx.body, "limit", 0).abs(), hint: hint(cx.body)?, ..Default::default() };
    fits(&q.filter, coll.as_deref(), &cx.ns()?, false)?;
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
    let Some(key) = opt_str(cx.body, "key") else { return err(40414, "BSON field 'distinct.key' is missing but a required field") };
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
            hint = Some(oplog::doc(|o| o.str("", &i.def.name)));
        }
    }
    let filter = expr::early(|| cx.filter(get(cx.body, b"query").filter(|q| !q.is_nullish()))).map_err(|e| no_builtin(e, "distinct", &ns))?;
    let q = Query { filter, hint, fields: Some(vec![key.into()]), ..Default::default() };
    fits(&q.filter, coll.as_deref(), &cx.ns()?, false)?;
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
    let mut take = |d: &[u8]| {
        exec::values(&El { t: DOC, key: b"", v: d }, &path.segs, &mut |v| {
            if v.t != MISSING {
                add(v);
            }
        });
        fits()
    };
    let (view, series) = coll.as_ref().map_or((false, false), |c| (c.is_view(), c.series));
    if view {
        through(cx, q.filter, &mut |d| take(d))?;
    } else if let Some(c) = coll {
        let mut cu = Cursor::open(&cx.srv.db, c.clone(), q, &mut cx.run)?;
        match crate::distinct::leap(&c, &cu.plan, &cu.q.filter, key, &mut cx.run)? {
            Some((l, _)) => l.walk(&cx.srv.db, &c, &cu.q.filter, &mut cx.run, &mut |v| {
                add(v);
                fits()
            })?,
            None => cu.each(&cx.srv.db, &mut cx.run, &mut |_, d| take(d))?,
        }
    } else if let Some(all) = users::system(cx, cx.arg.as_str().unwrap())? {
        list(&all).filter(|d| q.filter.matches(d)).try_for_each(|d| take(d).map(|_| ()))?;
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

// ---- writing ----

/// Does this error end a whole command, and not just one of its statements?
pub fn ends_all(e: &Err) -> bool {
    matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED | CONFLICT | NOT_PRIMARY | 24 | 246)
}
/// Past this much in the writeErrors of one reply, further entries come without their details (errInfo): one for each document
/// of a batch makes a reply that the client can't take.
const DETAILS: usize = 16 << 20;
#[derive(Default)]
struct WriteErrors {
    buf: Vec<u8>,
    n: usize,
    /// Those for documents that belong on another shard now.
    moves: usize,
}
impl WriteErrors {
    /// Notes a statement's failure; errors that end the whole command are passed on.
    fn add(&mut self, index: usize, e: Err) -> Res<()> {
        if ends_all(&e) {
            return Err(e);
        }
        if e.code == 11000 {
            status::note(Event::Duplicate, 1);
        }
        let d = self.buf.begin_el(DOC, &idx(self.n));
        self.buf.i32("index", index as i32);
        self.buf.i32("code", e.code);
        self.buf.str("errmsg", &e.msg);
        if self.n > 0 && self.buf.len() + e.extra.len() > DETAILS {
            without_details(&e.extra, &mut self.buf);
        } else {
            self.buf.extend_from_slice(&e.extra);
        }
        self.buf.end(d);
        self.n += 1;
        self.moves += (e.code == shard::MOVES) as usize;
        Ok(())
    }
    fn finish(self, cx: &mut Cx, o: &mut Vec<u8>) {
        // the router takes a document to its new shard, which does not end a transaction
        cx.failed |= self.n > self.moves;
        if self.n > 0 && !cx.silent() {
            let a = o.begin_el(ARRAY, b"writeErrors");
            o.extend_from_slice(&self.buf);
            o.end(a);
        }
    }
}
/// Adds what an error brings besides its text, all but errInfo.
fn without_details(extra: &[u8], o: &mut Vec<u8>) {
    let all = oplog::doc(|d| d.extend_from_slice(extra));
    iter(&all).filter(|e| e.key != b"errInfo").for_each(|e| {
        o.push(e.t);
        o.extend_from_slice(e.key);
        o.push(0);
        o.extend_from_slice(e.v);
    });
}
/// The first name in this value that starts with a dollar.
fn dollar(e: &El) -> Option<String> {
    e.items().find_map(|x| {
        if e.t == DOC && x.key.starts_with(b"$") {
            return Some(String::from_utf8_lossy(x.key).into());
        }
        if matches!(x.t, DOC | ARRAY) { dollar(&x) } else { None }
    })
}
fn check_id(e: &El) -> Res<()> {
    match e.t {
        ARRAY | REGEX | UNDEF => err(53, format!("The '_id' value cannot be of type {}", type_name(e.t))),
        DOC => match dollar(e) {
            Some(k) => err(52, format!("_id fields may not contain '$'-prefixed fields: {k} is not valid for storage.")),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}
/// The document as it is stored: with an _id, first, and with the time in place of empty timestamps.
pub fn ready<'d>(d: &'d [u8], stamp: bool, buf: &'d mut Vec<u8>) -> Res<&'d [u8]> {
    if d.len() > MAX_DOC {
        return err(10334, format!("object to insert too large. size in bytes: {}, max size: {MAX_DOC}", d.len()));
    }
    let empty = |e: &El| stamp && e.t == TS && e.v == [0; 8] && e.key != b"_id";
    match iter(d).next() {
        Some(e) if e.key == b"_id" && !iter(d).skip(1).any(|e| e.key == b"_id" || empty(&e)) => {
            check_id(&e)?;
            Ok(d)
        }
        _ => {
            if iter(d).filter(|e| e.key == b"_id").nth(1).is_some() {
                return bad("can't have multiple _id fields in one document");
            }
            buf.clear();
            let a = buf.begin();
            match get(d, b"_id") {
                Some(id) => {
                    check_id(&id)?;
                    buf.el(&id);
                }
                None => buf.raw(OID, b"_id", &new_oid()),
            }
            iter(d).filter(|e| e.key != b"_id").for_each(|e| if empty(&e) { buf.raw(TS, e.key, &expr::stamp()) } else { buf.el(&e) });
            buf.end(a);
            Ok(buf)
        }
    }
}
fn writable(cx: &Cx) -> Res<()> {
    may_write(cx, cx.db, cx.arg.as_str().unwrap())
}
/// Can clients write to this collection at all?
pub fn may_write(cx: &Cx, db: &str, name: &str) -> Res<()> {
    if db == "local" && name == "oplog.rs" && cx.srv.db.log.replicated() {
        return err(73, "cannot write to local.oplog.rs");
    }
    // what a collection with a new shard key is called while it is filled
    let filling = mesh::part() == Part::Shard && name.starts_with("system.resharding.");
    match name {
        "system.profile" | "system.views" => err(73, format!("cannot write to {db}.{name}")),
        _ if name.starts_with("system.") && !crate::store::plain_system(db, name) && !filling => err(73, format!("Invalid system namespace: {db}.{name}")),
        _ => Ok(()),
    }
}
/// The document as this collection keeps it, after its validator has seen it. `old` is what it replaces.
pub fn fit<'d>(c: &Coll, doc: &'d [u8], old: Option<&[u8]>, unchecked: bool) -> Res<Cow<'d, [u8]>> {
    if !c.choosy.load(Acquire) {
        return Ok(Cow::Borrowed(doc));
    }
    let o = c.options();
    let doc = match &o.series {
        Some(s) => Cow::Owned(s.arrange(doc, old.is_none())?),
        None => Cow::Borrowed(doc),
    };
    if !unchecked {
        o.admit(&doc, old, &c.ns)?;
    }
    Ok(doc)
}
/// Refuses a `$text` without a collection, and `$where` on time series, and there `$near` too where nothing is ordered.
fn fits(m: &M, c: Option<&Coll>, ns: &str, ordered: bool) -> Res<()> {
    if !ordered && c.is_some_and(|c| c.series) {
        query::orderless(m)?;
    }
    if c.is_some_and(|c| c.series) && m.any(&|m| matches!(m, M::Where(_))) {
        return bad(query::NO_WHERE);
    }
    absent(m, c.as_ref(), ns)
}
/// Refuses the changes a time series does not take: it has too many documents to look at each one's measurements.
fn series(c: &Coll, name: &str, m: &M, u: Option<&El>, multi: bool, upsert: bool) -> Res<()> {
    let o = c.options();
    let Some(s) = &o.series else { return Ok(()) };
    let Some(u) = u else { return Ok(()) };
    if !multi {
        return invalid("Cannot perform a non-multi update on a time-series collection");
    }
    if upsert {
        return invalid("Cannot perform an upsert on a time-series collection");
    }
    if u.t == ARRAY {
        return invalid("Cannot perform an update on a time-series collection using a pipeline update");
    }
    if !query::is_ops(u) {
        return invalid("Cannot perform an update on a time-series collection using a replacement document");
    }
    let Some(meta) = &s.meta else { return invalid(format!("Cannot perform an {name} on a time-series collection that does not have a metaField")) };
    for op in ["$expr", "$where"] {
        if m.any(&|m| if op == "$expr" { matches!(m, M::Expr(_)) } else { matches!(m, M::Where(_)) }) {
            return invalid(format!("Cannot use {op} when performing an update or delete on a time-series collection"));
        }
    }
    let mut f = vec![];
    crate::plan::filter_fields(m, &mut f);
    if f.iter().any(|f| !s.is_meta(f)) {
        return invalid(format!("Cannot perform an update or delete on a time-series collection when querying on a field that is not the metaField '{meta}'"));
    }
    let renamed = |x: &El| x.key == b"$rename" && x.items().any(|y| y.as_str().is_some_and(|to| !s.is_meta(to)));
    if u.items().any(|x| renamed(&x)) || u.items().flat_map(|x| x.items()).any(|x| !s.is_meta(&String::from_utf8_lossy(x.key))) {
        return invalid(format!("Cannot perform an update on a time-series collection which updates a field that is not the metaField '{meta}'"));
    }
    Ok(())
}
/// Inserts documents, each with its place in the command, and reports how every one of them fared.
/// How many documents, or how many bytes of them, may be inserted at the same moment. As in MongoDB.
const TOGETHER: usize = 500;
const TOGETHER_BYTES: usize = 256 << 10;
pub fn insert_all<'d>(cx: &mut Cx, ns: &str, docs: &mut Peekable<impl Iterator<Item = (usize, &'d [u8])>>, ordered: bool, report: &mut impl FnMut(usize, Res<()>) -> Res<()>) -> Res<()> {
    let db = &cx.srv.db;
    let stamp = !opt_bool(cx.body, "bypassEmptyTsReplacement", false);
    let mut buf = vec![];
    let unchecked = opt_bool(cx.body, "bypassDocumentValidation", false);
    let mut c = match find_any(db, &cx.run, ns)? {
        Some(c) => c,
        None => {
            // documents that nothing could store don't make a collection
            while let Some(&(i, doc)) = docs.peek() {
                let Err(e) = ready(doc, stamp, &mut buf).and_then(crate::store::Data::acceptable) else { break };
                docs.next();
                report(i, Err(e))?;
                if ordered || docs.peek().is_none() {
                    return Ok(());
                }
            }
            let c = match cx.coll_or_new(ns) {
                Err(e) if e.code == 13297 => {
                    for (i, _) in docs.by_ref().take(if ordered { 1 } else { usize::MAX }) {
                        report(i, Err(e.clone()))?;
                    }
                    return Ok(());
                }
                c => c?,
            };
            find_any(db, &cx.run, ns)?; // counts for top
            c
        }
    };
    let stamp = stamp && !c.series;
    let view = cx.run.view.clone();
    // taken from docs, and to be stored one by one
    let mut left: VecDeque<(usize, &[u8])> = VecDeque::new();
    if c.is_view() {
        for (i, _) in docs.by_ref().take(if ordered { 1 } else { usize::MAX }) {
            report(i, Err(db.no_view(c.clone()).err().unwrap()))?; // the view may be gone by now
        }
        while docs.next().is_some() {}
    }
    // `left` was just filled for one entry of the oplog
    let mut fresh = false;
    'all: while !left.is_empty() || docs.peek().is_some() {
        // the oplog shows documents inserted together as one entry, so they go into the log together
        let group = db.log.replicated() && view.is_none() && c.capped.is_none() && !c.local();
        let cold = db.log.is_cold() && view.is_none();
        if left.is_empty() && (group || cold) {
            let (mut size, most) = (0, if group { (TOGETHER, TOGETHER_BYTES) } else { (64, UNWRITTEN as usize) });
            while left.len() < most.0 && size < most.1 {
                let Some((i, doc)) = docs.next() else { break };
                if cx.held.is_some() && cx.done(i).is_some() {
                    report(i, Ok(()))?;
                    continue;
                }
                size += doc.len();
                left.push_back((i, doc));
            }
            fresh = group;
        }
        if cold {
            // an _id may look like that of an old document, which is read before others would have to wait for that too
            for _ in 0..exec::TRIES {
                let d = c.look()?;
                let mut lacks = false;
                for id in left.iter().take(64).filter_map(|x| get(x.1, b"_id")) {
                    lacks |= d.lacks_id(&db.log, &id, &mut cx.run.cold);
                }
                drop(d);
                if !lacks {
                    break;
                }
                cx.run.tick(0)?;
            }
        }
        let mut d = c.change()?;
        if c.drop.load(Acquire) && view.is_none() {
            drop(d);
            c = cx.coll_or_new(ns)?;
            continue;
        }
        let mut wait = false;
        if std::mem::take(&mut fresh) {
            if left.len() > 1 {
                let mut all: Vec<Made> = Vec::with_capacity(left.len());
                let fine = left.iter().try_for_each(|&(i, doc)| {
                    let x = ready(doc, stamp, &mut buf)?;
                    let own = !std::ptr::eq(x, doc);
                    let doc = match fit(&c, x, None, unchecked)? {
                        Cow::Borrowed(_) if !own => Cow::Borrowed(doc),
                        x => Cow::Owned(x.into_owned()),
                    };
                    if cx.held.is_some() {
                        cx.done(i);
                    }
                    oplog::describe(&c, None, Some(&doc), false);
                    all.push(oplog::noted(PUT, |flags, extras| Made { doc, flags, extras: extras.to_vec() }));
                    Ok::<_, Err>(())
                });
                if fine.is_ok()
                    && let Some(ts) = d.insert_together(&db.log, &c, &all)
                {
                    drop(d);
                    db.log.push_from(UNWRITTEN);
                    for ((i, _), m) in left.drain(..).zip(&all) {
                        oplog::wrote(ts, m.flags);
                        cx.did(i);
                        report(i, Ok(()))?;
                    }
                    continue;
                }
            }
        }
        let mut size = 0;
        for _ in 0..64 {
            if size > UNWRITTEN as usize {
                break;
            }
            let Some((i, doc)) = left.front().copied().or_else(|| if group { None } else { docs.peek().copied() }) else { break };
            if cx.held.is_some() && cx.done(i).is_some() {
                left.pop_front().or_else(|| docs.next());
                report(i, Ok(()))?;
                continue;
            }
            size += doc.len();
            let r = ready(doc, stamp, &mut buf).and_then(|x| fit(&c, x, None, unchecked)).and_then(|x| Target::new(&mut d, db, &c, view.as_ref()).insert(&x));
            match r {
                Ok(_) => {
                    report(i, Ok(()))?;
                    cx.did(i);
                }
                Err(e) if e.code == WAIT => {
                    wait = true;
                    break;
                }
                Err(e) => {
                    report(i, Err(e))?;
                    if ordered {
                        break 'all;
                    }
                }
            }
            left.pop_front().or_else(|| docs.next());
        }
        drop(d);
        db.log.push_from(UNWRITTEN);
        if wait {
            db.wait()?;
        }
    }
    cx.run.changes += 1;
    Ok(())
}
fn insert(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if let Some(r) = users::write(cx, o) {
        return r;
    }
    writable(cx)?;
    let ordered = cx.ordered();
    let (docs, many) = cx.docs("documents")?;
    cx.check_stmts(many)?;
    if many == 1 {
        work::lone();
    } else {
        work::several()?;
        if cx.srv.db.log.is_cold() {
            work::pool()?; // after the first change it could not move any more to wait for the disk
        }
        // after the first change it has to stay on its thread
        work::listed(many, INSERTS, BUDGET as usize)?;
    }
    let mut docs = docs.enumerate().peekable();
    let mut errs = WriteErrors::default();
    let mut n = 0;
    if let Err(e) = cx.run.free(&ns).and_then(|_| cx.meant("collectionUUID", &ns)) {
        for (i, _) in docs {
            errs.add(i, Err { extra: e.extra.clone(), msg: e.msg.clone(), ..e })?;
            if ordered {
                break;
            }
        }
        cx.parts = errs.n as u64;
        cx.put_n(0, errs, o);
        return Ok(());
    }
    insert_all(cx, &ns, &mut docs, ordered, &mut |i, r| match r {
        Ok(()) => {
            n += 1;
            Ok(())
        }
        Err(e) => errs.add(i, e),
    })?;
    cx.did[0] = n;
    cx.parts = n as u64 + errs.n as u64;
    cx.put_n(n, errs, o);
    Ok(())
}

/// What an update did to one document.
struct Changed {
    modified: bool,
}
/// Stores a document's new version. `by`: the command, and whether it may leave documents invalid.
/// `wrote`: it counts as a change even when the document is the same. The oplog and change streams then tell it.
/// `whole`: it was given as a whole, and then a validator sees it even when it is the same.
fn put(d: &mut Target, rid: u32, old: &[u8], new: &[u8], (wrote, whole): (bool, bool), by: (&str, bool)) -> Res<Changed> {
    let seen = || d.c.choosy.load(Acquire) && d.c.options().validates();
    if new == old && !(wrote && d.db.log.replicated()) && !((whole || wrote) && seen()) {
        return Ok(Changed { modified: false });
    }
    let new = fit(d.c, new, Some(old), by.1).map_err(|e| refused(e, by.0))?;
    shard::stays(&d.c.ns, old, &new)?;
    d.replace(rid, old, &new)?;
    Ok(Changed { modified: true })
}
/// An error that carrying out a change met, in MongoDB's words.
fn refused(e: Err, by: &str) -> Err {
    if e.code == CONFLICT || e.msg.contains("is a capped collection. Writes in") || e.msg.starts_with("Cannot remove from a capped") || e.msg.starts_with("Plan executor error") { e } else { e.writing(by) }
}
/// A filter as it was written: MongoDB refuses $expr here even when it is a constant.
fn no_expr(filter: Option<El>) -> Res<()> {
    fn there(d: &[u8]) -> bool {
        iter(d).any(|e| e.key == b"$expr" || matches!(e.key, b"$and" | b"$or" | b"$nor") && e.items().any(|x| there(x.v)))
    }
    if filter.is_some_and(|f| f.t == DOC && there(f.v)) { err(224, "$expr is not allowed in the query predicate for an upsert") } else { Ok(()) }
}
/// The sort of a statement that changes one document.
fn first_by(d: &[u8]) -> Res<expr::SortSpec> {
    sort(d, "sort")
}
/// Inserts what an upsert makes, unless a match has appeared meanwhile (None: search again).
fn upsert(cx: &mut Cx, ns: &str, u: &Update, q: &Query) -> Res<Option<Vec<u8>>> {
    let db = &cx.srv.db;
    let by = if cx.name.starts_with("find") { "findAndModify" } else { "update" };
    let new = u.upsert(&q.filter).map_err(|e| refused(e, by))?;
    let id = get(&new, b"_id").unwrap();
    if id.t == ARRAY && matches!(u, Update::Replace(..)) {
        return err(54, format!("Plan executor error during {by} :: caused by :: After applying the update to the document, the (immutable) field '_id' was found to be an array or array descendant."));
    }
    check_id(&id).map_err(|e| refused(e, by))?;
    cx.run.free(ns)?;
    let was = if cx.held.is_some() { oplog::marks(oplog::UPSERT) } else { 0 };
    let c = cx.coll_or_new(ns)?;
    let new = fit(&c, &new, None, opt_bool(cx.body, "bypassDocumentValidation", false)).map_err(|e| refused(e, by))?.into_owned();
    let view = cx.run.view.clone();
    if view.is_some() {
        // nobody can get in between, and what others have inserted since shows as a conflict
        {
            let mut d = c.change()?;
            Target::new(&mut d, db, &c, view.as_ref()).insert(&new)?;
        }
        cx.run.changes += 1;
        return Ok(Some(new));
    }
    let looked = (cx.run.keys, cx.run.docs);
    loop {
        let mut d = c.change()?;
        check_live(&c)?;
        let there = exec::exists_locked(db, &c, &d, q, &mut cx.run)?;
        (cx.run.keys, cx.run.docs) = looked; // this second look is our own
        if there {
            oplog::marks(was); // it will be changed instead
            return Ok(None);
        }
        match d.insert(&db.log, &c, &new) {
            Err(e) if e.code == WAIT => {
                drop(d);
                db.wait()?;
            }
            r => {
                r.map_err(|e| refused(e, by))?;
                break;
            }
        };
    }
    cx.run.changes += 1;
    Ok(Some(new))
}
/// What one statement of an update did.
#[derive(Default)]
pub struct Wrote {
    pub n: i64,
    pub modified: i64,
    /// The _id of the document an upsert made.
    pub made: Option<V<'static>>,
}
fn not_stable(name: &str) -> Err {
    let msg = format!("Provided apiStrict:true, but the command {name} is not in API Version 1. Information on supported commands and migrations in API Version 1 can be found at https://dochub.mongodb.org/core/manual-versioned-api.");
    Err { code: 323, msg, extra: vec![] }
}
/// What a command calls the parts of an update or delete.
pub struct Names {
    pub name: &'static str,
    pub q: &'static [u8],
    pub u: &'static [u8],
    pub c: &'static [u8],
}
/// Carries out statement `i` of a command, unless an earlier copy of the command has.
pub fn update_one(cx: &mut Cx, ns: &str, s: &[u8], at: &Names, i: usize) -> Res<Wrote> {
    if let Some(h) = &cx.held {
        if !h.in_txn() && opt_bool(s, "multi", false) {
            return err(72, "Cannot use retryable writes with multi=true");
        }
        if let Some(was) = cx.done(i) {
            if was.flags as u8 != oplog::INSERT {
                return Ok(Wrote { n: 1, modified: 1, made: None });
            }
            let id = oplog::find(&cx.srv.db.log, was.ts, |r| get(oplog::kept(r), b"_id").map(|e| V::new(e.t, e.v)))?;
            return Ok(Wrote { n: 1, modified: 0, made: Some(id) });
        }
        if cx.moved_on(i)?.is_some() {
            return Ok(Wrote { n: 1, modified: 1, made: None });
        }
    }
    let mut kind = (false, false);
    let r = loop {
        let before = cx.run.changes;
        let mut one = || -> Res<Wrote> {
            let coll = find_coll(&cx.srv.db, &cx.run, ns)?;
            collate(at.name, s, coll.as_deref())?;
            let by = ("update", opt_bool(cx.body, "bypassDocumentValidation", false));
            let mut vars = cx.vars(cx.body)?;
            let constants = get(s, at.c).filter(|c| c.t != NULL);
            if constants.is_some() && get(s, at.u).is_some_and(|u| u.t != ARRAY) {
                return err(51198, "Constant values may only be specified for pipeline updates");
            }
            let mut filter = match constants {
                None => cx.filter(get(s, at.q))?,
                Some(c) => {
                    // they win over the command's variables of the same name
                    let own = c.items().map(|e| Ok((query::key_str(e.key)?.to_string(), V::new(e.t, e.v)))).collect::<Res<Vec<_>>>()?;
                    vars.retain(|v| own.iter().all(|o| o.0 != v.0));
                    vars.extend(own);
                    expr::set_known(&vars);
                    cx.filter_with(get(s, at.q), Some(&vars))?
                }
            };
            if !vars.is_empty() {
                filter.bind(&vars);
            }
            let Some(u) = get(s, at.u) else { return err(40414, format!("BSON field '{}.{}' is missing but a required field", at.name, String::from_utf8_lossy(at.u))) };
            let own: Vec<_> = get(s, at.c).iter().flat_map(|c| c.items()).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect();
            let mut u = expr::giving(own.iter().map(|n| &n[..]), || Update::parse(&u, get(s, b"arrayFilters")))?;
            kind = (matches!(u, Update::Pipe(_)), get(s, b"arrayFilters").is_some());
            if let Update::Replace(_, stamp) = &mut u {
                *stamp = !opt_bool(cx.body, "bypassEmptyTsReplacement", false);
            }
            u.bind(&vars);
            let many = opt_bool(s, "multi", false);
            shard::many(many);
            let up = opt_bool(s, "upsert", false);
            let supplied = supplied(cx, s, at.c)?;
            if let Some(c) = coll.filter(|c| c.series) {
                series(&c, "update", &filter, get(s, at.u).as_ref(), many, up)?;
            }
            if many && matches!(u, Update::Replace(..)) {
                return err(PARSE, "multi update is not supported for replacement-style update");
            }
            if up {
                no_expr(get(s, at.q))?;
            }
            let (sort, asks) = meta::knowing(meta::of_filter(&filter), || meta::asking(|| first_by(s)))?;
            natural(&sort, s)?;
            let q = Query { filter, hint: hint(s)?, sort, asks, ..Default::default() };
            if many && !q.sort.is_empty() {
                return err(PARSE, "Cannot specify sort with multi=true");
            }
            if cx.srv.db.log.replicated() {
                oplog::by(Some(&u));
            }
            loop {
                let (mut hits, mut modified) = (0, 0);
                let coll = find_coll(&cx.srv.db, &cx.run, ns)?;
                absent(&q.filter, coll.as_ref(), ns)?;
                if let Some(c) = coll {
                    let db = &cx.srv.db;
                    if many {
                        let q2 = Query { filter: q.filter.clone(), hint: q.hint.clone(), ..Default::default() };
                        let mut changed = 0;
                        // these may take long for each document
                        let few = if matches!(u, Update::Pipe(_)) || get(s, at.u).is_some_and(|u| u.v.len() > 4096) { 1 } else { exec::FEW };
                        exec::change_many(db, &c, q2, &mut cx.run, few, &mut |d, rid, old| {
                            let (new, wrote) = u.apply(old, &q.filter, false).map_err(|e| refused(e, by.0))?;
                            changed += (put(d, rid, old, &new, (wrote, u.replaces(old)), by)?.modified | wrote) as i64;
                            hits += 1;
                            Ok(())
                        })
                        .map_err(|e| refused(e, by.0))?;
                        modified = changed;
                    } else if let Some(x) = exec::change_one(db, &c, &q, &mut cx.run, &mut |d, rid, old| {
                        let (new, wrote) = u.apply(old, &q.filter, false).map_err(|e| refused(e, by.0))?;
                        Ok(put(d, rid, old, &new, (wrote, u.replaces(old)), by)?.modified | wrote)
                    })
                    .map_err(|e| refused(e, by.0))?
                    {
                        hits = 1;
                        modified = x as i64;
                    }
                }
                if hits > 0 || !up {
                    return Ok(Wrote { n: hits, modified, made: None });
                }
                if let Some(new) = upsert(cx, ns, supplied.as_ref().unwrap_or(&u), &q)? {
                    let id = get(&new, b"_id").unwrap();
                    return Ok(Wrote { n: 1, modified: 0, made: Some(V::new(id.t, id.v)) });
                }
            }
        };
        match one() {
            Err(e) if e.code == MOVED && cx.run.changes == before => {} // look the collection up again
            Err(e) if e.code == MOVED => break err(KILLED, "query plan killed :: collection dropped"),
            r => break r,
        }
    };
    if (kind.0 || kind.1) && !starts_over(&r) {
        status::note_update(cx.name, kind.0, kind.1);
    }
    cx.did(i);
    r
}
/// Has it got nowhere yet, and will run again on a thread of the pool? Then nothing of it may be counted or listed here.
pub fn starts_over<T>(r: &Res<T>) -> bool {
    matches!(r, Err(e) if e.code == OFFLOAD)
}
/// What to insert may come along with an update, for when its pipeline finds nothing to change. `c`: the name of its constants, which
/// is another in a bulkWrite.
pub fn supplied(cx: &Cx, s: &[u8], c: &[u8]) -> Res<Option<Update>> {
    match get(s, c).and_then(|c| get(c.v, b"new")).filter(|n| n.t == DOC) {
        _ if !opt_bool(s, "upsertSupplied", false) => Ok(None),
        _ if !opt_bool(s, "upsert", false) => err(PARSE, "cannot specify 'upsertSupplied: true' for a non-upsert operation"),
        None => err(PARSE, "the parameter 'upsertSupplied' is set to 'true', but no document was supplied"),
        Some(n) => Ok(Some(Update::Replace(n.v.to_vec(), !opt_bool(cx.body, "bypassEmptyTsReplacement", false)))),
    }
}
fn update(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    const AT: Names = Names { name: "update.updates", q: b"q", u: b"u", c: b"c" };
    let ns = cx.ns()?;
    if let Some(r) = users::write(cx, o) {
        return r;
    }
    writable(cx)?;
    let ordered = cx.ordered();
    let (mut n, mut modified) = (0i64, 0i64);
    let mut errs = WriteErrors::default();
    let mut ups: Vec<u8> = vec![];
    let mut nups = 0;
    may_upsert(cx)?;
    let mut all = cx.many("updates")?.enumerate().peekable();
    while let Some((i, s)) = all.next() {
        if i == 0 && all.peek().is_none() && !opt_bool(s, "multi", false) {
            work::lone();
        } else {
            work::several()?;
            if (i > 0 || all.peek().is_some()) && cx.srv.db.log.is_cold() {
                work::pool()?; // after the first of them it could not move any more to wait for the disk
            }
        }
        cx.parts += 1;
        let start = cx.srv.db.profiling.load(Relaxed).then(Instant::now);
        let r = cx.meant("collectionUUID", &ns).and_then(|_| update_one(cx, &ns, s, &AT, i));
        if let Some(start) = start.filter(|_| !starts_over(&r)) {
            let new = r.as_ref().map_or((0, 0, 0), |w| (w.made.is_some() as i64, w.n, w.modified));
            (cx.did, cx.nmod) = ([nups as i64 + new.0, n - nups as i64 + new.1 - new.0, 0], modified + new.2);
            admin::profile_part(cx, s, start.elapsed(), r.as_ref().err());
        }
        match r {
            Ok(w) => {
                n += w.n;
                modified += w.modified;
                if let Some(id) = w.made {
                    let d = ups.begin_el(DOC, &idx(nups));
                    ups.i32("index", i as i32);
                    ups.raw(id.t, b"_id", &id.b);
                    ups.end(d);
                    nups += 1;
                }
            }
            // MongoDB ends the whole command at such a pipeline, and keeps what came before
            Err(e) if get(s, b"u").is_some_and(|u| u.t == ARRAY) && agg::early(&e) => return Err(e),
            Err(e) => {
                errs.add(i, e)?;
                if ordered {
                    break;
                }
            }
        }
    }
    (cx.did, cx.nmod) = ([nups as i64, n - nups as i64, 0], modified);
    cx.put_n(n, errs, o);
    if nups > 0 && !cx.silent() {
        let a = o.begin_el(ARRAY, b"upserted");
        o.extend_from_slice(&ups);
        o.end(a);
    }
    o.int("nModified", if cx.silent() { 0 } else { modified });
    Ok(())
}
/// Carries out statement `i` of a command, unless an earlier copy of the command has. `n` counts the documents removed, also
/// when it fails half way. `named`: the statement's name, and that of its filter.
pub fn delete_one(cx: &mut Cx, ns: &str, s: &[u8], named: (&str, &[u8]), many: bool, i: usize, n: &mut i64) -> Res<()> {
    let (name, q) = named;
    if let Some(h) = &cx.held {
        if !h.in_txn() && many {
            return err(72, format!("Cannot use retryable writes with {}", if cx.name == "delete" { "limit=0" } else { "multi=true" }));
        }
        if cx.done(i).is_some() {
            *n += 1;
            return Ok(());
        }
    }
    let r = loop {
        let before = cx.run.changes;
        let mut one = || -> Res<()> {
            collate(name, s, find_coll(&cx.srv.db, &cx.run, ns)?.as_deref())?;
            let q = Query { filter: cx.filter(get(s, q))?, hint: hint(s)?, ..Default::default() };
            let db = &cx.srv.db;
            let coll = find_coll(db, &cx.run, ns)?;
            fits(&q.filter, coll.as_deref(), ns, false)?;
            let Some(c) = coll else { return Ok(()) };
            if c.capped.is_some() && cx.run.view.as_ref().is_some_and(|v| v.txn.is_some()) {
                return err(20, format!("Cannot remove from a capped collection in a multi-document transaction: {ns}"));
            }
            if !many {
                *n += exec::change_one(db, &c, &q, &mut cx.run, &mut |d, rid, old| d.remove(rid, old)).map_err(|e| refused(e, "delete"))?.is_some() as i64;
                return Ok(());
            }
            if db.log.replicated() && cx.run.view.is_none() && c.capped.is_none() && !c.local() && !c.images() {
                return exec::remove_many(db, &c, q, &mut cx.run, n);
            }
            exec::change_many(db, &c, q, &mut cx.run, exec::FEW, &mut |d, rid, old| {
                d.remove(rid, old)?;
                *n += 1;
                Ok(())
            })
            .map_err(|e| refused(e, "delete"))
        };
        match one() {
            Err(e) if e.code == MOVED && cx.run.changes == before => {} // look the collection up again
            Err(e) if e.code == MOVED => break err(KILLED, "query plan killed :: collection dropped"),
            r => break r,
        }
    };
    cx.did(i);
    r
}
fn delete(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = cx.ns()?;
    if let Some(r) = users::write(cx, o) {
        return r;
    }
    writable(cx)?;
    let ordered = cx.ordered();
    let mut n = 0i64;
    let mut errs = WriteErrors::default();
    let mut all = cx.many("deletes")?.enumerate().peekable();
    while let Some((i, s)) = all.next() {
        cx.parts += 1;
        let start = cx.srv.db.profiling.load(Relaxed).then(Instant::now);
        let many = opt_int(s, "limit", 0) != 1; // MongoDB takes what isn't a number for 0
        if i == 0 && all.peek().is_none() && !many {
            work::lone();
        } else {
            work::several()?;
            if (i > 0 || all.peek().is_some()) && cx.srv.db.log.is_cold() {
                work::pool()?; // after the first of them it could not move any more to wait for the disk
            }
        }
        let r = cx.meant("collectionUUID", &ns).and_then(|_| cx.vars(cx.body)).and_then(|_| delete_one(cx, &ns, s, ("delete.deletes", b"q"), many, i, &mut n));
        if let Some(start) = start.filter(|_| !starts_over(&r)) {
            cx.did[2] = n;
            admin::profile_part(cx, s, start.elapsed(), r.as_ref().err());
        }
        if let Err(e) = r {
            errs.add(i, e)?;
            if ordered {
                break;
            }
        }
    }
    if n > 0 {
        shard::note_moved(cx)?;
    }
    cx.did[2] = n;
    cx.put_n(n, errs, o);
    Ok(())
}
/// Checks what one statement of an update or delete asks for.
pub fn statement(name: &str, s: &[u8]) -> Res<()> {
    let update = name == "update";
    let multi = update && opt_bool(s, "multi", false);
    for e in iter(s) {
        match e.key {
            b"q" | b"hint" => {}
            b"u" | b"c" | b"multi" | b"upsert" | b"arrayFilters" | b"upsertSupplied" | b"sampleId" if update => {}
            b"sort" if update => {
                if multi {
                    return err(PARSE, "Cannot specify sort with multi=true");
                }
            }
            b"limit" | b"sampleId" if !update => {}
            b"collation" => {}
            k => return err(40415, format!("BSON field '{name}.{name}s.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    check::statement(name, s)
}
/// Checks an update or delete that is to be explained, which has only one statement.
pub fn explained(cx: &Cx, name: &str, all: &[Vec<u8>]) -> Res<()> {
    let s = match all {
        [] => return err(16, format!("Write batch sizes must be between 1 and {MAX_WRITES}. Got 0 operations.")),
        [s] => s,
        _ => return err(16, "explained write batches must be of size 1"),
    };
    statement(name, s)?;
    if name == "update" {
        let u = get(s, b"u").unwrap_or(El::MISSING);
        cx.vars(cx.body)?;
        let u = Update::parse(&u, get(s, b"arrayFilters"))?;
        if opt_bool(s, "multi", false) && matches!(u, Update::Replace(..)) {
            return err(PARSE, "multi update is not supported for replacement-style update");
        }
    }
    Ok(())
}
/// What a findAndModify makes of the document it finds; None when it removes it.
pub fn modification(cx: &Cx, b: &[u8]) -> Res<Option<Update>> {
    let (remove, new, up) = (opt_bool(b, "remove", false), opt_bool(b, "new", false), opt_bool(b, "upsert", false));
    let u = match get(b, b"update") {
        Some(_) if remove => return err(PARSE, "Cannot specify both an 'update' and 'remove'=true"),
        _ if remove && get(b, b"arrayFilters").is_some() => return err(PARSE, "Cannot specify 'arrayFilters' and 'remove'=true"),
        Some(u) if u.t == ARRAY && get(b, b"arrayFilters").is_some() => return err(PARSE, "Cannot specify 'arrayFilters' and a pipeline update"),
        Some(u) => {
            let vars = cx.vars(b)?;
            let mut u = Update::parse(&u, get(b, b"arrayFilters"))?;
            status::note_update(cx.name, matches!(u, Update::Pipe(_)), get(b, b"arrayFilters").is_some());
            if let Update::Replace(_, stamp) = &mut u {
                *stamp = !opt_bool(b, "bypassEmptyTsReplacement", false);
            }
            u.bind(&vars);
            Some(u)
        }
        None if remove => None,
        None => return err(PARSE, "Either an update or remove=true must be specified"),
    };
    if remove && (up || new) {
        return err(PARSE, if up { "Cannot specify both 'upsert'=true and 'remove'=true " } else { "Cannot specify both 'new'=true and 'remove'=true; 'remove' always returns the deleted document" });
    }
    Ok(u)
}
fn find_and_modify(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (b, ns) = (cx.body, cx.ns()?);
    writable(cx)?;
    work::lone();
    let coll = find_coll(&cx.srv.db, &cx.run, &ns)?;
    collate("findAndModify", b, coll.as_deref())?;
    let by = ("findAndModify", opt_bool(b, "bypassDocumentValidation", false));
    cx.vars(b)?;
    let filter = cx.filter(get(b, b"query").filter(|q| !q.is_nullish()))?;
    if let Some(c) = coll.filter(|c| c.series) {
        if !is_empty(opt_doc(b, "sort")) && !is_empty(opt_doc(b, "query")) {
            return invalid("Cannot perform a findAndModify with a query and sort on a time-series collection.");
        }
        series(&c, "update", &filter, get(b, b"update").as_ref(), false, false)?;
    }
    let u = modification(cx, b)?;
    let (remove, new, up) = (u.is_none(), opt_bool(b, "new", false), opt_bool(b, "upsert", false));
    may_modify(cx)?;
    let read = || match get(b, b"fields") {
        Some(p) if p.t == DOC && !is_empty(p.v) => expr::folding("", || Proj::parse(p.v, true)).map(Some),
        _ => Ok(None),
    };
    // unlike find, it leaves out a text score that there is none of
    let (proj, asked) = meta::knowing(meta::TEXT | meta::SCORE | meta::SORT | meta::GEO, || meta::asking(read))?;
    if asked & meta::SORT != 0 {
        return bad("Cannot use a $meta sortKey projection in findAndModify commands.");
    }
    if new && proj.as_ref().is_some_and(|p| p.first) {
        return bad("cannot use a positional projection and return the new document");
    }
    if up {
        no_expr(get(b, b"query"))?;
    }
    let (sort, more) = meta::knowing(meta::of_filter(&filter), || meta::asking(|| first_by(b)))?;
    natural(&sort, b)?;
    let q = Query { filter, sort, hint: hint(b)?, asks: asked | more, ..Default::default() };
    if cx.srv.db.log.replicated() {
        oplog::by(u.as_ref());
    }
    if cx.held.is_some() {
        if let Some(was) = cx.done(0) {
            return modified_before(cx, was, up, new, o);
        }
        if let Some(d) = cx.moved_on(0)? {
            return cx.put_modified(&d, new, &proj, &q.filter, o);
        }
        // the answer to a retry may need the document as it was
        oplog::marks(if new { oplog::MODIFY | oplog::AFTER } else { oplog::MODIFY });
    }
    let changed = std::cell::Cell::new(false);
    loop {
        let mark = o.len();
        let mut hit = false;
        let coll = find_coll(&cx.srv.db, &cx.run, &ns)?;
        absent(&q.filter, coll.as_ref(), &ns)?;
        if let Some(c) = coll {
            let db = &cx.srv.db;
            hit = exec::change_one(db, &c, &q, &mut cx.run, &mut |d, rid, old| {
                o.truncate(mark); // it may have had to wait and start over
                let l = o.begin_el(DOC, b"lastErrorObject");
                o.i32("n", 1);
                if !remove {
                    o.bool("updatedExisting", true);
                }
                o.end(l);
                let Some(u) = &u else {
                    o.raw(DOC, b"value", &[]);
                    exec::emit(old, &proj, &q.filter, o)?;
                    return d.remove(rid, old);
                };
                let (doc, wrote) = u.apply(old, &q.filter, false).map_err(|e| refused(e, by.0))?;
                changed.set(doc != old);
                o.raw(DOC, b"value", &[]);
                exec::emit(if new { &doc } else { old }, &proj, if new { &M::True } else { &q.filter }, o)?;
                put(d, rid, old, &doc, (wrote, u.replaces(old)), by)?;
                Ok(())
            })
            .map_err(|e| refused(e, by.0))?
            .is_some();
        }
        if hit {
            cx.nret = 1;
            cx.did[if remove { 2 } else { 1 }] = 1;
            cx.nmod = changed.get() as i64;
            cx.did(0);
            return Ok(());
        }
        o.truncate(mark);
        let mut made = None;
        if up {
            let u = u.as_ref().unwrap();
            made = upsert(cx, &ns, u, &q)?;
            if made.is_none() {
                continue; // someone else inserted it first
            }
            cx.did[0] = 1;
        }
        let l = o.begin_el(DOC, b"lastErrorObject");
        o.i32("n", made.is_some() as i32);
        if !remove {
            o.bool("updatedExisting", false);
        }
        if let Some(d) = &made {
            let id = get(d, b"_id").unwrap();
            o.raw(id.t, b"upserted", id.v);
        }
        o.end(l);
        match &made {
            Some(d) if new => {
                o.raw(DOC, b"value", &[]);
                exec::emit(d, &proj, &M::True, o)?;
            }
            _ => o.raw(NULL, b"value", &[]),
        }
        cx.did(0);
        return Ok(());
    }
}
/// Answers a findAndModify that has been carried out before.
fn modified_before(cx: &mut Cx, was: txn::Done, may_insert: bool, new: bool, o: &mut Vec<u8>) -> Res<()> {
    let (doc, before) = oplog::find(&cx.srv.db.log, was.ts, |r| {
        let p = r.stamp().map(|s| oplog::parts(s.flags, r.extras())).unwrap_or_default();
        Some((oplog::kept(r).to_vec(), p.before.map(<[u8]>::to_vec)))
    })?;
    let (up, remove) = (was.flags as u8 == oplog::INSERT, was.flags as u8 == oplog::DELETE);
    let clash = |code: i32, what: &str| err(code, format!("findAndModify retry request {what}"));
    if up && !may_insert {
        return clash(40608, "is not compatible with previous write in the transaction of type: i");
    }
    if !up && !remove && was.flags & oplog::MODIFY == 0 {
        return clash(40609, "is not compatible with previous write in the transaction, which was no findAndModify");
    }
    if !up && !remove && new != (was.flags & oplog::AFTER != 0) {
        return if new { clash(40611, "wants the document after update returned, but only before update document is stored") } else { clash(40612, "wants the document before update returned, but only after update document is stored") };
    }
    let l = o.begin_el(DOC, b"lastErrorObject");
    o.i32("n", 1);
    if !remove {
        o.bool("updatedExisting", !up);
    }
    if up {
        let id = get(&doc, b"_id").unwrap();
        o.raw(id.t, b"upserted", id.v);
    }
    o.end(l);
    match if up && !new { None } else if new { Some(doc) } else { before } {
        Some(d) => {
            o.doc("value", &d);
        }
        None => o.raw(NULL, b"value", &[]),
    }
    o.i32("retriedStmtId", cx.stmt(0));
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

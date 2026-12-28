//! Sessions: retryable writes, and transactions from their first statement to commit or abort. Only on members of a replica set.
use crate::fail;
use crate::lock::Mutex;
use crate::bson::*;
use crate::cmd::Cx;
use crate::err::*;
use crate::log::{NOTE, Snap, Stamp, rec_size};
use crate::mvcc::{CONFLICT, Change, Changes, View};
use crate::oplog::{self, SessionPart, TXN};
use crate::shard::Pass;
use crate::store::{Changing, Coll, Db};
use crate::work;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::*};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const NO_TXN: i32 = 251;
pub const SNAPSHOT_GONE: i32 = 239;
pub const NOT_IN_TXN: i32 = 263;
/// A session nobody has used for this long is forgotten.
const IDLE: Duration = Duration::from_secs(30 * 60);
/// Longest a transaction may stay open.
pub static LIFETIME: AtomicU64 = AtomicU64::new(60);
/// Milliseconds a transaction waits for a collection that is being dropped or renamed; -1: as long as it takes.
pub static LOCK_WAIT: AtomicI64 = AtomicI64::new(5);
const LIFE: Duration = Duration::from_secs(3600);

/// Size at which a transaction's oplog entry ends and another begins.
const ENTRY: usize = 15 << 20;

/// Session id and hash of its user.
pub type Key = [u8; 48];
/// A statement of a retryable write that has been carried out.
#[derive(Clone, Copy)]
pub struct Done {
    pub stmt: i32,
    /// Finds its record in the log.
    pub ts: u64,
    pub flags: u32,
}
/// The statements that a retryable write has carried out. They nearly always come in ascending order, so the list itself is searched
/// and nothing is kept beside it: sessions stay for long.
#[derive(Default)]
pub struct Stmts {
    list: Vec<Done>,
    /// So many at the front are in ascending order. Few come after them.
    sorted: u32,
}
impl Stmts {
    fn push(&mut self, d: Done) {
        let n = self.sorted as usize;
        let next = n == self.list.len() && self.list.last().is_none_or(|l| l.stmt <= d.stmt);
        self.list.push(d);
        let after = self.list.len() - n;
        if next {
            self.sorted += 1;
        } else if after > 64 && after * after > n {
            // seldom enough to cost little, and often enough that find() has few to look through
            self.list.sort_by_key(|d| d.stmt);
            self.sorted = self.list.len() as u32;
        }
    }
    /// A statement without a number, -1, is never found.
    fn find(&self, stmt: i32) -> Option<Done> {
        let (front, rest) = self.list.split_at(self.sorted as usize);
        let at = front.partition_point(|d| d.stmt < stmt);
        front.get(at).into_iter().chain(rest).find(|d| stmt >= 0 && d.stmt == stmt).copied()
    }
}
#[derive(Default)]
pub enum Kind {
    #[default]
    None,
    Writes(Stmts),
    Open(Box<Open>),
    /// It has promised to commit if it is told to, and waits for that. See `prepare`.
    Prepared(Box<Open>),
    Committed(u64),
    Aborted,
}
impl Kind {
    /// Adds a statement of a retryable write.
    fn add(&mut self, d: Done) {
        if !matches!(self, Kind::Writes(_)) {
            *self = Kind::Writes(Stmts::default());
        }
        if let Kind::Writes(v) = self {
            v.push(d);
        }
    }
    fn find(&self, stmt: i32) -> Option<Done> {
        if let Kind::Writes(v) = self { v.find(stmt) } else { None }
    }
    /// The open transaction, for the caller to abort: the session then says that it was aborted. Any other kind stays as it is, as
    /// one that was committed or has promised to commit must go on saying so.
    fn take_open(&mut self) -> Option<Box<Open>> {
        if !matches!(self, Kind::Open(_)) {
            return None;
        }
        if let Kind::Open(o) = std::mem::replace(self, Kind::Aborted) { Some(o) } else { None }
    }
}
pub struct Open {
    pub view: View,
    pub started: Instant,
    pub level: String,
    /// The API parameters of its first command, which the others have to repeat.
    pub api: String,
    /// Keep the collections it wrote to on this shard.
    pub passes: Vec<Pass>,
}
pub struct State {
    pub num: i64,
    pub kind: Kind,
    /// A command of the session is running and has taken `kind` along.
    pub busy: bool,
    /// When its open transaction began.
    began: Option<Instant>,
    /// Its transaction is to end as soon as the running command does.
    pub doomed: bool,
    pub used: Instant,
}
pub type Shared = Arc<Mutex<State>>;
#[derive(Default)]
pub struct Sessions {
    parts: [Mutex<HashMap<Key, Shared>>; 16],
    next: AtomicU64,
    pub started: AtomicU64,
    pub committed: AtomicU64,
    pub aborted: AtomicU64,
    pub promises: crate::prepare::Promises,
    swept: AtomicU64,
}
impl Sessions {
    fn part(&self, k: &Key) -> &Mutex<HashMap<Key, Shared>> {
        &self.parts[(k[0] ^ k[7]) as usize % 16]
    }
    pub fn get(&self, k: &Key) -> Shared {
        self.part(k).lock().unwrap().entry(*k).or_insert_with(|| Arc::new(Mutex::new(State { num: -1, kind: Kind::None, busy: false, began: None, doomed: false, used: Instant::now() }))).clone()
    }
    /// Takes note of a write that another member made, or that the log holds from earlier.
    pub fn saw(&self, s: &Stamp, extras: &[u8]) {
        if s.flags & oplog::SESSION == 0 {
            return;
        }
        let p = oplog::parts(s.flags, extras);
        let Some(who) = p.session else { return };
        let st = self.get(who.first_chunk().unwrap());
        let mut st = st.lock().unwrap();
        let num = rd64(&who[48..]) as i64;
        if num < st.num {
            return;
        }
        if num > st.num {
            (st.num, st.kind) = (num, Kind::None);
        }
        st.used = Instant::now();
        if s.flags & TXN != 0 {
            st.kind = Kind::Committed(s.ts);
        } else if let Some(stmt) = p.stmt {
            let d = Done { stmt, ts: s.ts, flags: s.flags };
            st.kind.add(d);
        }
    }
    /// What is known of the sessions, for a member that begins with a copy of this one's data. Without it, that member would
    /// carry out a repeated write a second time.
    pub fn export(&self) -> Vec<u8> {
        let mut o = vec![];
        for p in &self.parts {
            let all: Vec<(Key, Shared)> = p.lock().unwrap().iter().map(|(k, s)| (*k, s.clone())).collect();
            for (k, s) in all {
                let s = s.lock().unwrap();
                let mut one = |done: &[Done]| {
                    for d in done {
                        o.extend_from_slice(&k);
                        o.extend_from_slice(&s.num.to_le_bytes());
                        o.extend_from_slice(&d.ts.to_le_bytes());
                        o.extend_from_slice(&d.flags.to_le_bytes());
                        o.extend_from_slice(&d.stmt.to_le_bytes());
                    }
                };
                match &s.kind {
                    Kind::Writes(v) => one(&v.list),
                    Kind::Committed(ts) => one(&[Done { stmt: 0, ts: *ts, flags: TXN }]),
                    _ => {}
                }
            }
        }
        oplog::doc(|d| d.raw(BIN, b"sessions", &[&(o.len() as u32).to_le_bytes()[..], &[0], &o].concat()))
    }
    /// Reads back what export() wrote.
    pub fn take_in(&self, d: &[u8]) {
        for r in get(d, b"sessions").and_then(|s| s.v.get(5..)).unwrap_or(&[]).chunks_exact(72) {
            let st = self.get(r.first_chunk().unwrap());
            let mut st = st.lock().unwrap();
            let num = rd64(&r[48..]) as i64;
            if num > st.num {
                (st.num, st.kind) = (num, Kind::None);
            }
            let d = Done { ts: rd64(&r[56..]), flags: rd32(&r[64..]), stmt: rd32(&r[68..]) as i32 };
            if d.flags & TXN != 0 { st.kind = Kind::Committed(d.ts) } else { st.kind.add(d) }
        }
    }
    /// A number for a transaction, by which others know its claims.
    pub fn id(&self) -> u64 {
        self.next.fetch_add(1, Relaxed) + 1
    }
    /// The statements of retryable writes carried out after `after`, oldest first.
    pub fn written(&self, after: u64) -> Vec<(u64, SessionPart, Done)> {
        let mut o = vec![];
        for (k, s) in self.pick(|s| matches!(&s.kind, Kind::Writes(v) if v.list.iter().any(|d| d.ts > after))) {
            let s = s.lock().unwrap();
            let mut part = [0; 56];
            part[..48].copy_from_slice(&k);
            part[48..].copy_from_slice(&s.num.to_le_bytes());
            if let Kind::Writes(v) = &s.kind {
                o.extend(v.list.iter().filter(|d| d.ts > after).map(|d| (d.ts, part, *d)));
            }
        }
        o.sort_unstable_by_key(|x| x.0);
        o
    }
    /// Takes over the record of a statement that another shard carried out, so that a repeated command finds it here.
    pub fn bring(&self, db: &Db, part: &SessionPart, stmt: i32, flags: u32, extras: &[u8], data: &[u8]) -> Res<()> {
        let st = self.get(part.first_chunk().unwrap());
        let num = rd64(&part[48..]) as i64;
        loop {
            let mut s = st.lock().unwrap();
            if num < s.num {
                return Ok(());
            }
            if s.busy || num > s.num && matches!(s.kind, Kind::Prepared(_)) {
                drop(s);
                db.wait()?;
                continue;
            }
            if num > s.num {
                // the client has gone on, elsewhere
                if let Kind::Open(o) = std::mem::take(&mut s.kind) {
                    abort(db, &o);
                }
                s.num = num;
                s.done();
            }
            if !matches!(&s.kind, Kind::None | Kind::Writes(_)) || s.kind.find(stmt).is_some() {
                return Ok(());
            }
            let d = Done { stmt, ts: db.log.put_as(data, flags, extras)?.ts, flags };
            s.kind.add(d);
            return Ok(());
        }
    }
    /// Did this statement of a retryable write come through?
    pub fn has(&self, k: &Key, num: i64, stmt: i32) -> bool {
        let Some(s) = self.part(k).lock().unwrap().get(k).cloned() else { return false };
        let s = s.lock().unwrap();
        s.num == num && s.kind.find(stmt).is_some()
    }
    /// May the session's transaction write to this place already?
    pub fn passed(&self, k: &Key, num: i64, slot: &Arc<crate::shard::Slot>) -> bool {
        let Some(s) = self.part(k).lock().unwrap().get(k).cloned() else { return false };
        let s = s.lock().unwrap();
        s.num == num && matches!(&s.kind, Kind::Open(o) if o.passes.iter().any(|p| p.of(slot)))
    }
    /// Those that `which` picks.
    pub fn pick(&self, which: impl Fn(&State) -> bool) -> Vec<(Key, Shared)> {
        let all = self.parts.iter().flat_map(|p| p.lock().unwrap().iter().map(|(k, s)| (*k, s.clone())).collect::<Vec<_>>());
        all.filter(|(_, s)| which(&s.lock().unwrap())).collect()
    }
    /// Is some transaction open?
    pub fn open(&self) -> bool {
        self.parts.iter().any(|p| p.lock().unwrap().values().any(|s| s.lock().unwrap().alive()))
    }
    /// Ends transactions that have been open too long and forgets idle sessions.
    pub fn expire(&self, db: &Db) {
        let life = Duration::from_secs(LIFETIME.load(Relaxed));
        let n = self.end(db, |_, s| s.began.is_some_and(|t| t.elapsed() > life));
        crate::status::note(crate::status::Event::TxnPass, 1);
        crate::status::note(crate::status::Event::TxnExpired, n as u64);
        // there may be a million of them: a part each time
        let turn = self.swept.fetch_add(1, Relaxed) as usize;
        if let Some(p) = self.parts.get(turn % self.parts.len()) {
            p.lock().unwrap().retain(|_, s| Arc::strong_count(s) > 1 || s.lock().unwrap().used.elapsed() < IDLE || s.lock().unwrap().alive());
        }
    }
    /// Aborts the open transactions that `which` picks, unless a statement of theirs is running. Returns how many.
    fn end(&self, db: &Db, which: impl Fn(&Key, &State) -> bool) -> usize {
        let mut n = 0;
        for p in &self.parts {
            // most have nothing open; one that is in use may
            let open = |s: &Shared| s.try_lock().map_or(true, |s| s.began.is_some());
            let all: Vec<(Key, Shared)> = p.lock().unwrap().iter().filter(|x| open(x.1)).map(|(k, s)| (*k, s.clone())).collect();
            for (k, s) in all {
                let mut s = s.lock().unwrap();
                if s.began.is_none() || !which(&k, &s) {
                    continue;
                }
                n += 1;
                if s.busy {
                    s.doomed = true;
                } else if let Some(o) = s.take_open() {
                    drop(s);
                    abort(db, &o);
                }
            }
        }
        n
    }
    /// Aborts what the given sessions have open (None: all sessions), when they are killed or this member stops being primary.
    pub fn kill(&self, db: &Db, which: Option<&dyn Fn(&Key) -> bool>) {
        self.end(db, |k, _| which.is_none_or(|w| w(k)));
        if which.is_none() {
            crate::prepare::put_by(db);
        }
    }
    /// Forgets a session its client has ended. An open transaction goes on until it is committed or its time is up, as in MongoDB.
    pub fn forget(&self, k: &Key) {
        let mut p = self.part(k).lock().unwrap();
        // what a retry would need stays until the session expires
        if p.get(k).is_some_and(|s| matches!(s.lock().unwrap().kind, Kind::None | Kind::Aborted)) {
            p.remove(k);
        }
    }
    /// The documents of config.transactions: the last write of each session.
    pub fn docs(&self, log: &crate::log::Log) -> Vec<u8> {
        let mut o = vec![];
        for p in &self.parts {
            let all: Vec<(Key, Shared)> = p.lock().unwrap().iter().map(|(k, s)| (*k, s.clone())).collect();
            for (k, s) in all {
                let s = s.lock().unwrap();
                let (ts, state) = match &s.kind {
                    Kind::Writes(v) if !v.list.is_empty() => (v.list.iter().map(|d| d.ts).max().unwrap(), None),
                    Kind::Committed(ts) => (*ts, Some("committed")),
                    _ => continue,
                };
                let (num, term, wall) = oplog::find(log, ts, |r| r.stamp()).map_or((s.num, 1, (ts >> 32) as i64 * 1000), |x| (s.num, x.term, x.wall));
                let d = o.begin();
                let i = o.begin_el(DOC, b"_id");
                o.raw(BIN, b"id", &[&[16, 0, 0, 0, 4][..], &k[..16]].concat());
                o.raw(BIN, b"uid", &[&[32, 0, 0, 0, 0][..], &k[16..]].concat());
                o.end(i);
                o.i64("txnNum", num);
                let i = o.begin_el(DOC, b"lastWriteOpTime");
                o.raw(TS, b"ts", &ts.to_le_bytes());
                o.i64("t", term as i64);
                o.end(i);
                o.date("lastWriteDate", wall);
                if let Some(s) = state {
                    o.str("state", s);
                }
                o.end(d);
            }
        }
        o
    }
    /// The transactions that wait for their next statement: session, number, and since when.
    pub fn idle(&self) -> Vec<(Key, i64, Instant)> {
        let all = self.parts.iter().flat_map(|p| p.lock().unwrap().iter().map(|(k, s)| (*k, s.clone())).collect::<Vec<_>>());
        all.filter_map(|(k, s)| {
            let s = s.lock().unwrap();
            Some((k, s.num, s.began.filter(|_| !s.busy)?))
        })
        .collect()
    }
    /// Sessions, open transactions, and how many of those wait for their next statement.
    pub fn count(&self) -> (usize, usize, usize) {
        let (mut all, mut open, mut idle) = (0, 0, 0);
        for p in &self.parts {
            for s in p.lock().unwrap().values() {
                let s = s.lock().unwrap();
                all += 1;
                idle += (s.began.is_some() && !s.busy) as usize;
                open += s.began.is_some() as usize;
            }
        }
        (all, open, idle)
    }
}
impl State {
    /// Whoever had taken `kind` along is through.
    pub fn done(&mut self) {
        (self.busy, self.used) = (false, Instant::now());
        self.began = if let Kind::Open(o) = &self.kind { Some(o.started) } else { None };
    }
    /// Takes the open transaction out of the session for the caller to abort. It no longer counts as open, which is so whether there
    /// was one or not: what still counted then was left behind.
    fn take_open(&mut self) -> Option<Box<Open>> {
        self.began = None;
        self.kind.take_open()
    }
    fn alive(&self) -> bool {
        self.began.is_some() || matches!(self.kind, Kind::Prepared(_))
    }
}
pub fn abort(db: &Db, o: &Open) {
    o.view.txn.as_ref().unwrap().settle(db);
    db.sessions.aborted.fetch_add(1, Relaxed);
}

/// The session id of a command, with the user it belongs to.
pub fn key(cx: &Cx, lsid: &[u8]) -> Res<Key> {
    let Some(id) = get(lsid, b"id").filter(|e| e.t == BIN && e.v.len() == 21 && e.v[4] == 4) else { return err(PARSE, "BSON field 'lsid.id' is missing or not a UUID") };
    let mut k = [0; 48];
    k[..16].copy_from_slice(&id.v[5..]);
    k[16..].copy_from_slice(&user_of(&cx.sess.users));
    Ok(k)
}
/// How a session's key names its user.
pub fn user(name: &str, db: &str) -> Vec<u8> {
    crate::hash::sha256(format!("{name}@{db}").as_bytes()).to_vec()
}
pub fn user_of(who: &[(String, String)]) -> Vec<u8> {
    who.first().map_or_else(|| crate::hash::sha256(b"").to_vec(), |u| user(&u.0, &u.1))
}

/// What a command with a transaction number holds of its session while it runs.
pub struct Held {
    db: Arc<Db>,
    state: Shared,
    /// How the session was before this command.
    was: Option<(i64, bool)>,
    kind: Kind,
    part: SessionPart,
}
impl Drop for Held {
    fn drop(&mut self) {
        // a statement that failed halfway cannot be told from one that did not
        if std::thread::panicking()
            && let Kind::Open(o) = std::mem::replace(&mut self.kind, Kind::Aborted)
        {
            abort(&self.db, &o);
        }
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::take(&mut s.doomed)
            && let Kind::Open(o) = std::mem::replace(&mut self.kind, Kind::Aborted)
        {
            abort(&self.db, &o);
        }
        s.began = if let Kind::Open(o) = &self.kind { Some(o.started) } else { None };
        s.kind = std::mem::take(&mut self.kind);
        s.used = Instant::now();
        s.busy = false;
        *self.db.settled.lock().unwrap() += 1;
        self.db.ended.notify_all();
    }
}
impl Held {
    pub fn in_txn(&self) -> bool {
        matches!(self.kind, Kind::Open(_))
    }
    pub fn part(&self) -> &SessionPart {
        &self.part
    }
    /// The transaction keeps these until it ends.
    pub fn keep(&mut self, p: Vec<Pass>) {
        if let Kind::Open(o) = &mut self.kind {
            o.passes.extend(p);
        }
    }
    /// What this statement did, when it has been carried out before.
    pub fn done(&self, stmt: i32) -> Option<Done> {
        self.kind.find(stmt)
    }
    /// Remembers a statement that has just been carried out.
    pub fn did(&mut self, stmt: i32) {
        let (ts, flags) = oplog::last();
        if let Kind::Writes(v) = &mut self.kind
            && ts != 0
        {
            v.push(Done { stmt, ts, flags });
        }
    }
}

/// Commands that may be retried, and those that may run in a transaction.
fn retryable(name: &str) -> bool {
    matches!(name, "insert" | "update" | "delete" | "findAndModify" | "findandmodify" | "bulkWrite")
}
/// Commands that have nothing to do with sessions.
const NO_SESSION: [&str; 6] = ["connectionStatus", "echo", "hello", "isMaster", "listCommands", "ping"];
/// Is this a statement of a transaction, with a command that none can hold?
pub fn barred(name: &str, body: &[u8]) -> bool {
    get(body, b"autocommit").is_some_and(|a| a.t == BOOL && !a.truthy()) && get(body, b"txnNumber").is_some_and(|n| n.t == I64) && !in_txn(name)
}
fn in_txn(name: &str) -> bool {
    retryable(name) || matches!(name, "find" | "aggregate" | "distinct" | "getMore" | "killCursors" | "create" | "createIndexes" | "commitTransaction" | "abortTransaction")
}

/// What a command says of its session: that and the user, the number, whether it is a transaction's, and whether that begins.
pub fn asked(cx: &Cx) -> Res<Option<(Key, i64, bool, bool)>> {
    let b = cx.body;
    let given = |k: &str| get(b, k.as_bytes()).filter(|e| !e.is_nullish());
    let num = given("txnNumber");
    let (auto, start) = (given("autocommit"), opt_bool(b, "startTransaction", false));
    if !start && given("startTransaction").is_some() {
        return err(72, "Specifying startTransaction=false is not allowed.");
    }
    let ends = matches!(cx.name, "commitTransaction" | "abortTransaction");
    let Some(num) = num else {
        if auto.is_some() {
            return err(72, "'autocommit' field requires a transaction number to also be specified");
        }
        if ends {
            return err(125, format!("{} must be run within a transaction", cx.name));
        }
        if start {
            return err(72, "'startTransaction' field requires a transaction number to also be specified");
        }
        return Ok(None);
    };
    let Some(lsid) = get(b, b"lsid").filter(|e| e.t == DOC) else { return err(72, "Transaction number requires a session ID to also be specified") };
    let Some(num) = num.as_i64().filter(|_| num.t == I64) else { return err(TYPE, format!("BSON field 'OperationSessionInfo.txnNumber' is the wrong type '{}', expected type 'long'", type_name(num.t))) };
    if num < 0 {
        return err(72, "Transaction number cannot be negative");
    }
    if auto.is_some_and(|a| a.truthy()) {
        return err(72, "Specifying autocommit=true is not allowed.");
    }
    let txn = auto.is_some();
    if start && !txn {
        return err(72, "'autocommit' field must be false when 'startTransaction' is true"); // it was left out
    }
    if txn {
        allowed(cx, start)?;
    } else if !retryable(cx.name) {
        return if !NO_SESSION.contains(&cx.name) { err(50768, format!("txnNumber may only be provided for multi-document transactions and retryable write commands. autocommit:false was not provided, and {} is not a retryable write command.", cx.name)) } else { err(50889, "It is illegal to provide a txnNumber for this command") };
    }
    Ok(Some((key(cx, lsid.v)?, num, txn, start)))
}
/// Takes the session of a command that has a transaction number, and opens the transaction with its first statement.
pub fn enter(cx: &mut Cx) -> Res<Option<Held>> {
    let Some((k, num, txn, start)) = asked(cx)? else { return Ok(None) };
    if !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    let db = cx.srv.db.clone();
    let state = db.sessions.get(&k);
    if start && work::brief() {
        return err(OFFLOAD, ""); // it waits for other commands to end
    }
    let first = if start { Some(at_start(cx)?) } else { None };
    loop {
        let s = state.lock().unwrap();
        // one that has promised to commit is about to end
        if s.busy || matches!(s.kind, Kind::Prepared(_)) {
            drop(s);
            db.wait()?;
            continue;
        }
        return take(cx, db, state.clone(), s, k, num, txn, first).map(Some);
    }
}
/// Refuses what cannot run inside a transaction, though its command can. The transaction does not survive that.
pub fn fits(cx: &Cx) -> Res<()> {
    let b = cx.body;
    if let Some(n) = cx.arg.as_str().filter(|n| n.starts_with("system.")) {
        let ns = format!("{}.{n}", cx.db);
        match cx.name {
            "create" if n == "system.js" => return err(NOT_IN_TXN, format!("Cannot create system collection {ns} within a transaction.")),
            "createIndexes" => return err(NOT_IN_TXN, format!("Cannot write to system collection {ns} within a transaction.")),
            "insert" | "update" | "delete" | "findAndModify" | "findandmodify" => return err(50791, format!("Cannot write to system collection {ns} within a transaction.")),
            _ => {}
        }
    }
    if cx.name == "find" && opt_bool(b, "tailable", false) {
        return err(72, "It is illegal to open a tailable cursor in a transaction");
    }
    for s in get(b, b"pipeline").iter().flat_map(|p| p.items()).filter_map(|s| s.items().next()) {
        match s.key {
            b"$out" | b"$merge" => return err(NOT_IN_TXN, format!("{} cannot be used in a transaction", String::from_utf8_lossy(s.key))),
            b"$changeStream" | b"$currentOp" | b"$listLocalSessions" | b"$listSessions" | b"$planCacheStats" => {
                return err(NOT_IN_TXN, format!("Operation not permitted in transaction :: caused by :: Aggregation stage {} cannot run within a multi-document transaction.", String::from_utf8_lossy(s.key)));
            }
            b"$collStats" | b"$indexStats" | b"$listCatalog" | b"$unionWith" => {
                return err(NOT_IN_TXN, format!("Stage not supported inside of a multi-document transaction: {}", String::from_utf8_lossy(s.key)));
            }
            _ => {}
        }
    }
    Ok(())
}
/// API parameters as errors show them.
pub fn braced(api: &str) -> String {
    if api.is_empty() { "{}".into() } else { format!("{{ {api} }}") }
}
/// The checks a statement of a transaction has to pass whatever the state of its session.
fn allowed(cx: &Cx, start: bool) -> Res<()> {
    let b = cx.body;
    let no = |m: String| err(NOT_IN_TXN, m);
    if matches!(cx.name, "ping" | "hello" | "isMaster" | "ismaster") {
        return no("This command is not supported in transactions".into());
    }
    if !in_txn(cx.name) {
        let more = if cx.name == "count" { " Please see http://dochub.mongodb.org/core/transaction-count for a recommended alternative." } else { "" };
        return no(format!("Cannot run '{}' in a multi-document transaction.{more}", cx.name));
    }
    let ends = matches!(cx.name, "commitTransaction" | "abortTransaction");
    if ends && cx.db != "admin" {
        return err(UNAUTHORIZED, format!("{} may only be run against the admin database.", cx.name));
    }
    if !ends {
        if cx.db == "local" || cx.db == "config" && crate::mesh::part() != crate::mesh::Part::Config {
            let quote = if cx.db == "local" { "'" } else { "" };
            return no(format!("Cannot run command against the {quote}{}{quote} database in a transaction.", cx.db));
        }
        if let Some(n) = cx.arg.as_str().filter(|n| matches!(*n, "system.views" | "system.profile")) {
            return no(format!("Cannot run command against the '{}.{n}' collection in a transaction.", cx.db));
        }
        if get(b, b"writeConcern").is_some() {
            return err(72, "writeConcern is not allowed within a multi-statement transaction");
        }
        if start && cx.name == "killCursors" {
            return no(format!("Cannot run {} as the first operation in a multi-document transaction.", cx.name));
        }
    }
    if let Some(l) = opt_str(opt_doc(b, "readConcern"), "level")
        && !matches!(l, "local" | "majority" | "snapshot")
    {
        return err(72, "The readConcern level must be either 'local' (default), 'majority' or 'snapshot' in order to run in a transaction");
    }
    if start && ends {
        return no(format!("Cannot start a transaction with {}", if cx.name == "commitTransaction" { "a commit" } else { "an abort" }));
    }
    if !start && get(b, b"readConcern").is_some_and(|r| r.t == DOC && !is_empty(r.v)) {
        return err(72, "Only the first command in a transaction may specify a readConcern");
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn take(cx: &mut Cx, db: Arc<Db>, state: Shared, mut s: std::sync::MutexGuard<State>, k: Key, num: i64, txn: bool, start: Option<(Snap, String)>) -> Res<Held> {
    if num < s.num {
        let writes = matches!(s.kind, Kind::Writes(_) | Kind::None);
        let what = if writes { "retryable write" } else { "transaction" };
        return err(
            225,
            if txn {
                format!(
                    "Cannot start transaction with {{ txnNumber: {num} }} on session {} because a newer {what} with txnNumberAndRetryCounter {{ txnNumber: {}, txnRetryCounter: {} }} has already started on this session.",
                    session_name(&k),
                    s.num,
                    -(writes as i32)
                )
            } else {
                format!("Retryable write with txnNumber {num} is prohibited on session {} because a newer {what} with txnNumber {} has already started on this session.", session_name(&k), s.num)
            },
        );
    }
    let mut part = [0; 56];
    part[..48].copy_from_slice(&k);
    part[48..].copy_from_slice(&num.to_le_bytes());
    let held = |s: &mut State, kind: Kind, was| {
        s.busy = true;
        if let Kind::Open(o) = &kind {
            s.began = Some(o.started);
        }
        Held { db: db.clone(), state: state.clone(), was, kind, part }
    };
    if let Some((snap, level)) = start {
        makes(cx, &level)?;
        if num == s.num {
            return err(117, "Only servers in a sharded cluster can start a new transaction at the active transaction number");
        }
        let was = (s.num, matches!(s.kind, Kind::None));
        if let Some(o) = s.take_open() {
            abort(&db, &o); // a new transaction ends the one before it
        }
        (s.num, s.kind) = (num, Kind::None);
        let view = View { snap, txn: Some(Arc::new(Changes::new(db.sessions.id()))), told: false };
        cx.run.view = Some(view.clone());
        db.sessions.started.fetch_add(1, Relaxed);
        return Ok(held(&mut s, Kind::Open(Box::new(Open { view, started: Instant::now(), level, api: cx.api(), passes: vec![] })), Some(was)));
    }
    if txn {
        if num > s.num || matches!(s.kind, Kind::None | Kind::Writes(_)) {
            return err(NO_TXN, format!("Given transaction number {num} on session {} using txnRetryCounter 0 does not match any in-progress transactions. The active transaction number is {}", session_name(&k), s.num));
        }
        match &s.kind {
            Kind::Open(o) if cx.api() != o.api => {
                return err(347, format!("API parameter mismatch: {} used params {}, the transaction's first command used {}", cx.name, braced(&cx.api()), braced(&o.api)));
            }
            Kind::Open(o) => {
                if let Err(e) = makes(cx, &o.level) {
                    if let Some(o) = s.take_open() {
                        abort(&db, &o);
                    }
                    return Err(e);
                }
                cx.run.view = Some(o.view.clone());
            }
            Kind::Committed(_) if cx.name == "commitTransaction" => {}
            Kind::Committed(_) => return err(256, format!("Transaction with {{ txnNumber: {num} }} has been committed.")),
            _ => return err(NO_TXN, format!("Transaction with {{ txnNumber: {num} }} has been aborted.")),
        }
        let kind = std::mem::take(&mut s.kind);
        return Ok(held(&mut s, kind, None));
    }
    // a retryable write
    if num > s.num {
        if let Some(o) = s.take_open() {
            abort(&db, &o);
        }
        (s.num, s.kind) = (num, Kind::Writes(Stmts::default()));
    }
    match std::mem::take(&mut s.kind) {
        k @ Kind::Writes(_) => Ok(held(&mut s, k, None)),
        Kind::None => Ok(held(&mut s, Kind::Writes(Stmts::default()), None)),
        k => {
            s.kind = k;
            err(217, "Cannot retry a retryable write that has been converted into a transaction")
        }
    }
}
/// May this command run in a transaction that reads at this level? Collections are made as they are now.
fn makes(cx: &Cx, level: &str) -> Res<()> {
    if matches!(cx.name, "create" | "createIndexes") && matches!(level, "majority" | "snapshot") {
        return err(72, format!("Command {} does not support this transaction's {{ readConcern: {{ level: \"{level}\", provenance: \"clientSupplied\" }} }} :: caused by :: read concern not supported", cx.name));
    }
    Ok(())
}
/// A session as errors name it: its id, and a hash of its user.
fn session_name(k: &Key) -> String {
    let h = hex(&k[..16]);
    format!("{}-{}-{}-{}-{} - {} -  - ", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..], crate::auth::base64(&k[16..]))
}
/// What a new transaction will read, and how it calls that.
fn at_start(cx: &mut Cx) -> Res<(Snap, String)> {
    let (ts, level) = snapshot_of(cx)?;
    let snap = snapshot(cx, ts)?;
    if ts.is_some() {
        cx.keep(&snap);
    }
    Ok((snap, level))
}
/// Opens a snapshot for reading: what has been promised for a time up to it is decided first.
pub fn snapshot(cx: &Cx, at: Option<u64>) -> Res<Snap> {
    let db = &cx.srv.db;
    db.sessions.promises.known(at)?;
    let Some(snap) = db.log.snapshot(at) else {
        // so that the next one finds it
        db.window.follow(&db.log, &db.dir);
        return err(SNAPSHOT_GONE, "Read timestamp is older than the oldest available timestamp.");
    };
    db.sessions.promises.decided(db, snap.ts)?;
    Ok(snap)
}
pub use crate::hash::hex;
/// The optime a readConcern asks to read at, and its level.
pub fn snapshot_of(cx: &Cx) -> Res<(Option<u64>, String)> {
    let rc = crate::bson::opt_doc(cx.body, "readConcern");
    let level = opt_str(rc, "level").unwrap_or("").to_string();
    let at = get(rc, b"atClusterTime").filter(|e| e.t == TS).map(|e| rd64(e.v));
    if let Some(t) = at {
        reach(cx.srv, t, "atClusterTime")?;
    }
    Ok((at, level))
}
/// Brings the primary's log to a cluster time that another member may have reached first.
pub fn reach(srv: &crate::cmd::Server, t: u64, what: &str) -> Res<()> {
    let log = &srv.db.log;
    if t <= log.last().ts {
        return Ok(());
    }
    if t > log.clock() {
        let show = |t: u64| format!("{{ ts: Timestamp({}, {}) }}", t >> 32, t as u32);
        return err(72, format!("readConcern {what} value must not be greater than the current clusterTime. Requested clusterTime: {}; current clusterTime: {}", show(t), show(log.clock())));
    }
    log.put(NOTE, 0, 0, &oplog::notice("noop write for a read at a later cluster time")).map(|_| ())
}

/// Ends a command that held its session: `failed` says it returned an error or write errors. Adds labels to the error.
pub fn leave(mut h: Held, name: &str, failed: Option<i32>, moved: bool) {
    if moved {
        // it starts over elsewhere, so nothing of it may stay
        if let Some((num, none)) = h.was.take()
            && let Kind::Open(o) = std::mem::take(&mut h.kind)
        {
            abort(&h.db, &o);
            h.db.sessions.aborted.fetch_sub(1, Relaxed);
            h.db.sessions.started.fetch_sub(1, Relaxed);
            let mut s = h.state.lock().unwrap();
            s.num = num;
            h.kind = if none { Kind::None } else { Kind::Aborted };
        }
        return;
    }
    if (failed.is_some() || h.in_txn() && !h.db.log.can_write()) && name != "commitTransaction" {
        if let Kind::Open(o) = &h.kind {
            abort(&h.db, o);
            h.kind = Kind::Aborted;
        }
    }
}
/// The label that tells a driver to run the whole transaction again.
pub fn transient(code: i32) -> bool {
    matches!(code, CONFLICT | NO_TXN | 24 | 246 | 267 | 272 | SNAPSHOT_GONE | 13388 | 150) || retriable(code) && code != 358
}
/// Errors of a moment, after which the same may well succeed.
pub fn retriable(code: i32) -> bool {
    matches!(code, 6 | 7 | 89 | 91 | 134 | 189 | 262 | 317 | 358 | 384 | 402 | 406 | 407 | 412 | 453 | 462 | 471 | 485 | 488 | 506 | 512 | 521 | 9001 | NOT_PRIMARY | 11600 | 11602 | 13435 | 13436 | 50915 | 91331 | 10045600)
}
/// The server had too much to do.
pub fn overloaded(code: i32) -> bool {
    matches!(code, 433 | 449 | 450 | 462 | 473 | 489 | 512 | 521 | 530)
}
/// The label that tells a driver to send the same write again.
pub fn again(code: i32) -> bool {
    retriable(code)
}

/// commitTransaction. Returns the optime to wait for.
pub fn commit(h: &mut Held) -> Res<u64> {
    let o = match &h.kind {
        Kind::Committed(ts) => return Ok(*ts), // asked twice
        Kind::Open(o) => o,
        _ => return err(NO_TXN, "Transaction has been aborted."),
    };
    let c = o.view.txn.as_ref().unwrap();
    match c.commit(&h.db, o.view.snap.ts, &h.part, None) {
        Ok(ts) => {
            h.db.sessions.committed.fetch_add(1, Relaxed);
            // one that only read is done when what it read is safe
            let ts = if ts == 0 { o.view.snap.ts } else { ts };
            h.kind = Kind::Committed(ts);
            Ok(ts)
        }
        Err(e) if e.code == OFFLOAD => Err(e),
        Err(e) => {
            abort(&h.db, o);
            h.kind = Kind::Aborted;
            Err(e)
        }
    }
}
pub fn rollback(h: &mut Held) -> Res<()> {
    match std::mem::replace(&mut h.kind, Kind::Aborted) {
        Kind::Open(o) => abort(&h.db, &o),
        k => {
            h.kind = k;
            return err(NO_TXN, "Transaction has been aborted.");
        }
    }
    Ok(())
}

impl Changes {
    /// Finds a collection for the transaction, which keeps it from being dropped until the end.
    pub fn coll(&self, db: &Db, ns: &str, ts: u64) -> Res<Option<Arc<Coll>>> {
        if let Some(c) = self.made.lock().unwrap().get(ns) {
            return Ok(Some(c.clone()));
        }
        let mut patience = None;
        loop {
            let Some(c) = db.coll_at(ns, ts)? else { return Ok(None) };
            if c.drop.load(Acquire) {
                return Ok(Some(c)); // as it was
            }
            if self.used.lock().unwrap().contains_key(&c.id) {
                return Ok(Some(c));
            }
            let _still = c.look()?;
            if c.drop.load(Acquire) {
                continue;
            }
            if c.wanted.load(Acquire) > 0 {
                // a drop or rename waits for the transactions that are here already, and new ones would keep it waiting
                let most = LOCK_WAIT.load(Relaxed);
                let until = *patience.get_or_insert_with(|| Instant::now() + if most < 0 { LIFE } else { Duration::from_millis(most as u64) });
                if Instant::now() >= until {
                    return err(24, format!("Unable to acquire IX lock on '{{Collection : {ns}}}' within {most}ms."));
                }
                drop(_still);
                db.wait()?;
                continue;
            }
            c.users.fetch_add(1, AcqRel);
            self.used.lock().unwrap().insert(c.id, c.clone());
            return Ok(Some(c.clone()));
        }
    }
    /// Makes a collection that only this transaction sees until it commits.
    pub fn make(&self, db: &Db, ns: &str, options: crate::options::Options) -> Res<Arc<Coll>> {
        let c = db.alloc_private(ns, options)?;
        self.made.lock().unwrap().insert(ns.into(), c.clone());
        let mut b = self.begun.lock().unwrap();
        let n = b.len();
        b.insert(c.id, (self.ops.lock().unwrap().len(), n));
        Ok(c)
    }
    /// Lets go of everything the transaction has claimed.
    pub fn settle(&self, db: &Db) {
        let used = std::mem::take(&mut *self.used.lock().unwrap());
        let over = std::mem::take(&mut *self.over.lock().unwrap());
        for (id, c) in &used {
            if over.contains_key(id) {
                self.unclaim(&mut c.write(), db);
            }
        }
        self.free(db, &used);
    }
    fn unclaim(&self, d: &mut Changing, db: &Db) {
        if let Some(x) = &mut d.extra {
            x.claims.retain(|_, t| *t != self.id);
            x.keys.retain(|_, t| t.0 != self.id);
            d.trim(&db.log);
        }
    }
    fn free(&self, db: &Db, used: &HashMap<u32, Arc<Coll>>) {
        used.values().for_each(|c| _ = c.users.fetch_sub(1, AcqRel));
        self.ops.lock().unwrap().clear();
        *self.held.lock().unwrap() = Default::default();
        *db.settled.lock().unwrap() += 1;
        db.ended.notify_all();
    }
    /// Makes the changes real, all at one optime. Nothing has changed when it fails.
    /// `at`: the time all shards agreed on. This transaction has promised that nothing here would be in the way.
    pub fn commit(&self, db: &Db, ts: u64, who: &SessionPart, at: Option<u64>) -> Res<u64> {
        let mut made: Vec<Arc<Coll>> = self.made.lock().unwrap().values().cloned().collect();
        let begun = self.begun.lock().unwrap().clone();
        made.sort_by_key(|m| begun.get(&m.id).copied());
        if self.ops.lock().unwrap().is_empty() && made.is_empty() {
            self.settle(db);
            return Ok(0);
        }
        if !made.is_empty() && work::movable() {
            return err(OFFLOAD, ""); // this waits for the disk
        }
        let used = self.used.lock().unwrap().clone();
        let over = self.over.lock().unwrap().clone();
        let mut colls: Vec<&Arc<Coll>> = used.values().chain(&made).filter(|c| over.contains_key(&c.id)).collect();
        colls.sort_by_key(|c| c.id);
        let mut data: Vec<(u32, Changing)> = vec![];
        for c in &colls {
            data.push((c.id, c.change()?));
            if c.drop.load(Acquire) {
                return err(CONFLICT, format!("collection {} was dropped", c.ns));
            }
            if at.is_none() && c.altered.load(Acquire) > ts && !self.made.lock().unwrap().contains_key(&c.ns) {
                return err(CONFLICT, format!("Caused by :: the indexes of {} have changed :: Please retry your operation or multi-document transaction.", c.ns));
            }
        }
        let place: HashMap<u32, usize> = colls.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        let ops = self.ops.lock().unwrap();
        // indexes being built now have not been asked about these documents yet
        for op in ops.iter() {
            if let Change::Insert(doc) | Change::Replace(doc) = &op.kind {
                let d = &mut data[place[&op.coll]].1;
                let bad = |i: &crate::index::Index| !i.done() && i.keys(doc).map_or(true, |k| i.def.unique && k.v.iter().any(|k| i.holders(k).iter().any(|r| *r != op.rid)));
                d.idx.retain(|i| !bad(i)); // the build notices and fails
            }
        }
        let mut cat = None;
        let mut note = vec![];
        if !made.is_empty() {
            let mut c = db.change_catalog();
            if let Some(m) = made.iter().find(|m| c.colls.contains_key(&m.ns)) {
                return err(CONFLICT, format!("Caused by :: Collection namespace '{}' is already in use. :: Please retry your operation or multi-document transaction.", m.ns));
            }
            for m in &made {
                c.colls.insert(m.ns.clone(), m.clone());
                oplog::after_writes(begun.get(&m.id).map_or(0, |x| x.0));
                oplog::created(m);
                m.read_defs().iter().for_each(|d| oplog::indexed(m, d));
            }
            oplog::after_writes(0);
            note = db.note(&c).unwrap_or_default();
            cat = Some(c);
        }
        work::check()?;
        // Sizes first: once the first record is written there is no way back.
        let (mut size, mut entries, mut fill) = (rec_size(note.len() + who.len() + 24), 1u32, note.len());
        let mut entry = vec![];
        for op in ops.iter() {
            let n = match &op.kind {
                Change::Insert(d) | Change::Replace(d) => d.len(),
                Change::Remove(d) => d.len(),
            } + op.extras.len();
            size += rec_size(n + 24);
            if fill > 0 && fill + n + 200 > ENTRY {
                (entries, fill) = (entries + 1, 0);
            }
            fill += n + 200;
            entry.push(entries - 1);
        }
        let mut g = match db.log.group(size, entries) {
            Ok(g) => g,
            Err(e) => {
                if let Some(mut c) = cat {
                    made.iter().for_each(|m| _ = c.colls.remove(&m.ns));
                }
                return Err(e);
            }
        };
        let ts = g.last;
        work::begin(false, None, vec![]); // nothing may stop it now
        let sure = |r: Res<u32>| {
            r.unwrap_or_else(|e| fail::stop(format_args!("a transaction could not be carried out after it was checked: {}", e.msg)))
        };
        if !note.is_empty() {
            g.put(NOTE, 0, 0, &note, 0, oplog::COMMAND as u32 | TXN | oplog::SESSION, who, ops.is_empty());
        }
        let mut real: HashMap<(u32, u32), u32> = HashMap::new();
        for (n, op) in ops.iter().enumerate() {
            let i = place[&op.coll];
            let (c, d) = (colls[i], &mut data[i].1);
            let rid = real.get(&(op.coll, op.rid)).copied().unwrap_or(op.rid);
            let mut put = |k: u32, r: u32, p: &[u8]| {
                let p = g.put(k, c.id, r, p, entry[n], op.flags | TXN, &op.extras, n + 1 == ops.len());
                Ok(crate::log::Place { ts: at.unwrap_or(p.ts), ..p })
            };
            match &op.kind {
                Change::Insert(doc) => {
                    let place = at.and_then(|_| d.ids.next_rid(at));
                    let r = sure(d.insert_by(&db.log, c, doc, self.id, place, &mut put));
                    real.insert((op.coll, op.rid), r);
                }
                Change::Replace(doc) => _ = sure(d.replace_by(&db.log, c, rid, doc, self.id, &mut put).map(|_| 0)),
                Change::Remove(what) => _ = sure(d.remove_by(&db.log, rid, what, &mut put).map(|_| 0)),
            }
        }
        drop(g);
        if let Some(c) = cat {
            made.iter().for_each(|m| m.born.store(ts, Release));
            db.checkpoint(&c, &note, ts);
        }
        drop(ops);
        data.iter_mut().for_each(|(_, d)| self.unclaim(d, db));
        drop(data);
        self.used.lock().unwrap().clear();
        self.free(db, &used);
        Ok(ts)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn statements_are_found_in_whatever_order_they_came() {
        const N: i32 = 5000;
        let up: Vec<i32> = (0..N).collect();
        let orders = [
            up.clone(),
            up.iter().rev().copied().collect(),
            up.iter().map(|i| i * 1777 % N).collect(),
            up.iter().map(|i| if *i < N / 2 { i * 2 } else { (i - N / 2) * 2 + 1 }).collect(), // two shards' halves
            up.iter().map(|i| if i % 3 == 0 { -1 } else { *i }).collect(),
        ];
        for order in orders {
            let mut k = Kind::None;
            for (at, &stmt) in order.iter().enumerate() {
                assert!(k.find(stmt).is_none(), "{stmt} before it came");
                k.add(Done { stmt, ts: at as u64 + 1, flags: stmt as u32 });
                for i in [0, at / 2, at.saturating_sub(70), at] {
                    let d = k.find(order[i]).map(|d| (d.stmt, d.ts, d.flags));
                    assert_eq!(d, (order[i] >= 0).then_some((order[i], i as u64 + 1, order[i] as u32)));
                }
            }
            assert!(k.find(N).is_none() && k.find(i32::MAX).is_none());
            let Kind::Writes(v) = &k else { panic!() };
            assert!(v.list.len() == N as usize && v.list.len() - v.sorted as usize <= 72, "{} of {} in order", v.sorted, v.list.len());
        }
    }
}

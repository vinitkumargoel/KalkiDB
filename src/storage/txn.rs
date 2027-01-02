//! Sessions: retryable writes, and transactions from their first statement to commit or abort. Only on members of a replica set.
use crate::base::lock::Mutex;
use crate::types::bson::*;
use crate::base::err::*;
use crate::storage::log::{Log, NOTE, Snap, Stamp};
use crate::storage::mvcc::View;
use crate::storage::oplog::{self, SessionPart, TXN};
use crate::storage::store::{Db, write_doc, sealed};
use std::any::Any;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};

mod commit;
mod held;
mod promises;
pub use held::{Asked, Held, braced};
pub use promises::{PROMISED, Promise, Promises, agreed, agreed_for, let_go, piece, put_by};

/// A session nobody has used for this long is forgotten.
pub const IDLE: Duration = Duration::from_secs(30 * 60);
/// Longest a transaction may stay open.
pub static LIFETIME: AtomicU64 = AtomicU64::new(60);
/// Milliseconds a transaction waits for a collection that is being dropped or renamed; -1: as long as it takes.
pub static LOCK_WAIT: AtomicI64 = AtomicI64::new(5);
/// So many transactions may be open at a time.
pub static MOST_OPEN: AtomicUsize = AtomicUsize::new(10_000);

/// Bytes that Sessions::export() writes for a statement, and how many of these one record of the log takes.
const ROW: usize = 72;
const ROWS: usize = 10_000;
/// What is known of sessions from before the oldest record of the log.
pub const KEPT: &str = "sessions";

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
    /// Is this very record known? A statement has several where its collection was made anew under another id.
    fn has(&self, d: Done) -> bool {
        let (front, rest) = self.list.split_at(self.sorted as usize);
        let at = front.partition_point(|x| x.stmt < d.stmt);
        front[at..].iter().take_while(|x| x.stmt == d.stmt).chain(rest).any(|x| (x.stmt, x.ts) == (d.stmt, d.ts) && d.stmt >= 0)
    }
}
#[derive(Default)]
pub enum Kind {
    #[default]
    None,
    Writes(Stmts),
    Open(Box<Open>),
    /// It has promised to commit if it is told to, and waits for that. See `Promises`.
    Prepared(Box<Open>),
    /// At this optime. 0: it had changed nothing here, which says nothing of what became of it on other shards.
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
    /// The same, unless it is known already.
    fn add_new(&mut self, d: Done) {
        if !matches!(self, Kind::Writes(v) if v.has(d)) {
            self.add(d);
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
    /// What it keeps for others until it ends: on a shard, the right to be where it wrote, which goes back when these are dropped.
    pub keeps: Vec<Box<dyn Any + Send>>,
    pub _counts: Option<Counts>,
}
/// Counts an open transaction for as long as it is one.
pub struct Counts(Arc<AtomicUsize>);
impl Counts {
    /// None: `most` are open already.
    fn one(all: &Arc<AtomicUsize>, most: usize) -> Option<Counts> {
        all.try_update(Relaxed, Relaxed, |n| (n < most).then_some(n + 1)).ok().map(|_| Counts(all.clone()))
    }
}
impl Drop for Counts {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Relaxed);
    }
}
/// What operators are told of an open transaction.
#[derive(Clone, Copy)]
pub struct About {
    /// The level it asked for, "" for none, and the optime a snapshot reads at (0 for others).
    pub level: &'static str,
    pub at: u64,
    /// How long its commands have run, without the one that runs since `turn`.
    active: Duration,
    turn: Instant,
}
impl About {
    fn new(level: &str, snap: &Snap) -> About {
        let level = ["local", "majority", "snapshot"].into_iter().find(|l| *l == level).unwrap_or("");
        About { level, at: if level == "snapshot" { snap.ts } else { 0 }, active: Duration::ZERO, turn: Instant::now() }
    }
}
/// An open transaction as operators see it.
pub struct Told {
    pub key: Key,
    pub num: i64,
    pub busy: bool,
    pub open: Duration,
    pub active: Duration,
    pub about: About,
}
pub struct State {
    pub num: i64,
    pub kind: Kind,
    /// A command of the session is running and has taken `kind` along.
    pub busy: bool,
    /// When its open transaction began.
    began: Option<Instant>,
    /// What there is to tell of that transaction, even while a command has it.
    about: About,
    /// Its transaction is to end as soon as the running command does.
    pub doomed: bool,
    /// Its client has ended the session, which is forgotten when the running command is through with it.
    pub ended: bool,
    pub used: Instant,
}
pub type Shared = Arc<Mutex<State>>;
impl State {
    /// A session that has done nothing yet.
    fn fresh() -> Shared {
        let about = About { level: "", at: 0, active: Duration::ZERO, turn: Instant::now() };
        Arc::new(Mutex::new(State { num: -1, kind: Kind::None, busy: false, began: None, about, doomed: false, ended: false, used: Instant::now() }))
    }
}
#[derive(Default)]
pub struct Sessions {
    parts: [Mutex<HashMap<Key, Shared>>; 16],
    next: AtomicU64,
    pub started: AtomicU64,
    pub committed: AtomicU64,
    pub aborted: AtomicU64,
    pub promises: Promises,
    swept: AtomicU64,
    /// Open transactions.
    open: Arc<AtomicUsize>,
}
/// Cuts what Sessions::export() wrote into pieces that each fit into a record. In one piece, a million statements that clients may
/// still repeat were more than a data file holds, and no member could make its first copy.
pub fn in_parts(d: &[u8]) -> Vec<Vec<u8>> {
    let all = get(d, b"sessions").and_then(|s| s.v.get(5..)).unwrap_or(&[]);
    // (at least one: the first record's segment is what notes where the copy began)
    let first = all.is_empty().then_some(all);
    first.into_iter().chain(all.chunks(ROW * ROWS)).map(|c| doc(|d| d.bin("sessions", 0, c))).collect()
}
impl Sessions {
    fn part(&self, k: &Key) -> &Mutex<HashMap<Key, Shared>> {
        &self.parts[(k[0] ^ k[7]) as usize % 16]
    }
    /// Is there no place for this session? What is known of one is kept for half an hour, or a repeated write could run twice, so nothing
    /// but this limits them. Only for what clients ask for: what the log says of a session has to be known.
    pub fn full(&self, k: &Key, most: impl FnOnce() -> usize) -> bool {
        !self.part(k).lock().unwrap().contains_key(k) && self.parts.iter().map(|p| p.lock().unwrap().len()).sum::<usize>() >= most()
    }
    pub fn get(&self, k: &Key) -> Shared {
        self.part(k).lock().unwrap().entry(*k).or_insert_with(State::fresh).clone()
    }
    /// The same, but one that is not there yet stays unknown.
    pub fn known(&self, k: &Key) -> Shared {
        self.part(k).lock().unwrap().get(k).cloned().unwrap_or_else(State::fresh)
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
        let num = oplog::part_number(who.first_chunk().unwrap());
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
            st.kind.add_new(d);
        }
    }
    /// What is known of the sessions, for a member that begins with a copy of this one's data. Without it, that member would
    /// carry out a repeated write a second time.
    pub fn export(&self) -> Vec<u8> {
        let mut o = vec![];
        for p in &self.parts {
            for (k, s) in all(p) {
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
        doc(|d| d.bin("sessions", 0, &o))
    }
    /// Keeps what the log is about to let go of in a file beside it: what a command that is sent again has to find, also after a crash.
    /// `goes`: does the log let go of what was written at this time?
    pub fn keep(&self, dir: &Path, goes: impl Fn(u64) -> bool) -> Res<()> {
        let all = self.export();
        let all = get(&all, b"sessions").and_then(|s| s.v.get(5..)).unwrap_or(&[]);
        let old: Vec<u8> = all.chunks_exact(ROW).filter(|r| goes(rd64(&r[56..]))).flatten().copied().collect();
        if old.is_empty() {
            return Ok(());
        }
        let d = doc(|d| d.bin("sessions", 0, &old));
        Ok(write_doc(&dir.join(KEPT), &d)?)
    }
    /// Reads that back before the log is read. `upto`: what was written later is taken out of the log.
    pub fn recall(&self, dir: &Path, upto: Option<u64>) -> std::io::Result<()> {
        let b = match std::fs::read(dir.join(KEPT)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            b => b?,
        };
        let Some(d) = sealed(&b) else {
            eprintln!("{} is damaged. A write that was sent before the last start may be carried out again if it is sent again", dir.join(KEPT).display());
            return Ok(());
        };
        let rows = get(d, b"sessions").and_then(|s| s.v.get(5..)).unwrap_or(&[]).chunks_exact(ROW);
        let old: Vec<u8> = rows.filter(|r| upto.is_none_or(|t| rd64(&r[56..]) <= t)).flatten().copied().collect();
        self.take_in(&doc(|d| d.bin("sessions", 0, &old)));
        Ok(())
    }
    /// Is there a transaction that has promised to commit?
    pub fn promised(&self) -> bool {
        !self.promises.none() || self.parts.iter().flat_map(all).any(|(_, s)| matches!(s.lock().unwrap().kind, Kind::Prepared(_)))
    }
    /// Reads back what export() wrote.
    pub fn take_in(&self, d: &[u8]) {
        for r in get(d, b"sessions").and_then(|s| s.v.get(5..)).unwrap_or(&[]).chunks_exact(ROW) {
            let st = self.get(r.first_chunk().unwrap());
            let mut st = st.lock().unwrap();
            let num = rd64(&r[48..]) as i64;
            if num < st.num {
                continue;
            }
            if num > st.num {
                (st.num, st.kind) = (num, Kind::None);
            }
            let d = Done { ts: rd64(&r[56..]), flags: rd32(&r[64..]), stmt: rd32(&r[68..]) as i32 };
            if d.flags & TXN != 0 { st.kind = Kind::Committed(d.ts) } else { st.kind.add_new(d) }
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
            let part = oplog::session_part(&k, s.num);
            if let Kind::Writes(v) = &s.kind {
                o.extend(v.list.iter().filter(|d| d.ts > after).map(|d| (d.ts, part, *d)));
            }
        }
        o.sort_unstable_by_key(|x| x.0);
        o
    }
    /// Takes over the record of a statement that another shard carried out, so that a repeated command finds it here. The caller knows that there
    /// is none yet for this collection. One for the collection that it is made from does not count: who copies this one next asks for its own.
    pub fn bring(&self, db: &Db, part: &SessionPart, stmt: i32, flags: u32, extras: &[u8], data: &[u8]) -> Res<()> {
        let st = self.get(part.first_chunk().unwrap());
        let num = oplog::part_number(part);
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
                s = end_open(db, &st, s);
                (s.num, s.kind) = (num, Kind::None);
                s.done();
            }
            if !matches!(&s.kind, Kind::None | Kind::Writes(_)) {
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
    /// Does the session's open transaction keep something that `which` picks?
    pub fn keeps(&self, k: &Key, num: i64, which: impl Fn(&dyn Any) -> bool) -> bool {
        let Some(s) = self.part(k).lock().unwrap().get(k).cloned() else { return false };
        let s = s.lock().unwrap();
        s.num == num && matches!(&s.kind, Kind::Open(o) if o.keeps.iter().any(|x| which(&**x)))
    }
    /// All sessions. No part stays locked while they are looked at.
    fn every(&self) -> impl Iterator<Item = (Key, Shared)> {
        self.parts.iter().flat_map(all)
    }
    /// Those that `which` picks.
    pub fn pick(&self, which: impl Fn(&State) -> bool) -> Vec<(Key, Shared)> {
        self.every().filter(|(_, s)| which(&s.lock().unwrap())).collect()
    }
    /// Is some transaction open?
    pub fn open(&self) -> bool {
        self.parts.iter().any(|p| p.lock().unwrap().values().any(|s| s.lock().unwrap().alive()))
    }
    /// Ends transactions that have been open too long and forgets idle sessions.
    pub fn expire(&self, db: &Db) {
        let life = Duration::from_secs(LIFETIME.load(Relaxed));
        let n = self.end(db, |_, s| s.began.is_some_and(|t| t.elapsed() > life));
        crate::base::events::note(crate::base::events::Event::TxnPass, 1);
        crate::base::events::note(crate::base::events::Event::TxnExpired, n as u64);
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
            put_by(db);
        }
    }
    /// Forgets a session its client has ended. An open transaction goes on until it is committed or its time is up, as in MongoDB.
    pub fn forget(&self, k: &Key) {
        self.forget_held(k, 0);
    }
    /// `held`: so many are known to have the session in hand and to be through with it. If somebody else has, nothing is forgotten: a
    /// command that runs has its transaction or its writes with it, and gives them back to a session that all can still find.
    fn forget_held(&self, k: &Key, held: usize) {
        let mut p = self.part(k).lock().unwrap();
        let Some(s) = p.get(k) else { return };
        let free = Arc::strong_count(s) <= 1 + held;
        let mut st = s.lock().unwrap();
        // what a retry would need stays until the session expires
        if free && !st.busy && st.began.is_none() && matches!(st.kind, Kind::None | Kind::Aborted) {
            drop(st);
            p.remove(k);
        } else {
            st.ended = true;
        }
    }
    /// The documents of config.transactions: the last write of each session.
    pub fn docs(&self, log: &crate::storage::log::Log) -> Vec<u8> {
        let mut o = vec![];
        for p in &self.parts {
            for (k, s) in all(p) {
                let s = s.lock().unwrap();
                let (ts, state) = match &s.kind {
                    Kind::Writes(v) if !v.list.is_empty() => (v.list.iter().map(|d| d.ts).max().unwrap(), None),
                    Kind::Committed(ts @ 1..) => (*ts, Some("committed")),
                    _ => continue,
                };
                let (num, term, wall) = oplog::find(log, ts, |r| r.stamp()).map_or((s.num, 1, (ts >> 32) as i64 * 1000), |x| (s.num, x.term, x.wall));
                let d = o.begin();
                oplog::lsid(&mut o, "_id", &k);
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
    /// The open transactions, those that wait for their next statement as well as those that run one.
    pub fn told(&self) -> Vec<Told> {
        self.every().filter_map(|(key, s)| {
            let s = s.lock().unwrap();
            let active = s.about.active + if s.busy { s.about.turn.elapsed() } else { Duration::ZERO };
            Some(Told { key, num: s.num, busy: s.busy, open: s.began?.elapsed(), active, about: s.about })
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
/// The sessions of one part, copied out so that it is free again.
fn all(part: &Mutex<HashMap<Key, Shared>>) -> Vec<(Key, Shared)> {
    part.lock().unwrap().iter().map(|(k, s)| (*k, s.clone())).collect()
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
/// May wait, for a lock or until writes may go on: whoever calls it must not hold the lock of a session, which others only take for a moment.
pub fn abort(db: &Db, o: &Open) {
    o.view.txn.as_ref().unwrap().settle(db);
    db.sessions.aborted.fetch_add(1, Relaxed);
}
/// Ends the open transaction of a session that no command has. The session is free for others to look at meanwhile, but not to take.
fn end_open<'a>(db: &Db, state: &'a Shared, mut s: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
    let Some(o) = s.take_open() else { return s };
    s.busy = true;
    drop(s);
    abort(db, &o);
    let mut s = state.lock().unwrap();
    s.busy = false;
    db.one_ended();
    s
}

/// The user that members of a cluster sign in as. No other user may be called that.
pub const MEMBER: (&str, &str) = ("__system", "local");
/// Whose session it is: a router names the user of a session, as it signs in at the shards for all its clients.
pub fn owner(users: &[(String, String)], lsid: &[u8]) -> Vec<u8> {
    let member = users.first().is_some_and(|u| (&u.0[..], &u.1[..]) == MEMBER);
    get(lsid, b"uid").filter(|u| member && u.t == BIN && u.v.len() == 37).map_or_else(|| user_of(users), |u| u.v[5..].to_vec())
}
/// A session's key: the id that a command gives, and the user it belongs to, of those who are signed in on the connection.
pub fn key(users: &[(String, String)], lsid: &[u8]) -> Res<Key> {
    let Some(id) = get(lsid, b"id").filter(|e| e.t == BIN && e.v.len() == 21 && e.v[4] == 4) else { return err(PARSE, "BSON field 'lsid.id' is missing or not a UUID") };
    let mut k = [0; 48];
    k[..16].copy_from_slice(&id.v[5..]);
    k[16..].copy_from_slice(&owner(users, lsid));
    Ok(k)
}
/// How a session's key names its user.
pub fn user(name: &str, db: &str) -> Vec<u8> {
    crate::base::hash::sha256(format!("{name}@{db}").as_bytes()).to_vec()
}
pub fn user_of(who: &[(String, String)]) -> Vec<u8> {
    who.first().map_or_else(|| crate::base::hash::sha256(b"").to_vec(), |u| user(&u.0, &u.1))
}

/// Opens a snapshot for reading: what has been promised for a time up to it is decided first.
pub fn snapshot(db: &Db, at: Option<u64>) -> Res<Snap> {
    db.sessions.promises.known(at)?;
    let Some(snap) = db.log.snapshot(at) else {
        // so that the next one finds it
        db.window.follow(&db.log, &db.dir);
        return err(SNAPSHOT_TOO_OLD, "Read timestamp is older than the oldest available timestamp.");
    };
    db.sessions.promises.decided(db, snap.ts)?;
    Ok(snap)
}
/// Brings the primary's log to a cluster time that another member may have reached first.
pub fn reach(log: &Log, t: u64, what: &str) -> Res<()> {
    if t <= log.last().ts {
        return Ok(());
    }
    not_ahead(log, t, what)?;
    log.put(NOTE, 0, 0, &oplog::notice("noop write for a read at a later cluster time")).map(|_| ())
}
/// Refuses a time that the cluster has not reached yet.
pub fn not_ahead(log: &Log, t: u64, what: &str) -> Res<()> {
    if t > log.clock() {
        let show = |t: u64| format!("{{ ts: Timestamp({}, {}) }}", t >> 32, t as u32);
        return err(INVALID_OPTIONS, format!("readConcern {what} value must not be greater than the current clusterTime. Requested clusterTime: {}; current clusterTime: {}", show(t), show(log.clock())));
    }
    Ok(())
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
    #[test]
    fn sessions_with_many_statements_come_in_parts() {
        let from = Sessions::default();
        let n = ROWS as i32 * 2 + 7;
        let (a, b) = ([1u8; 48], [2u8; 48]);
        from.get(&a).lock().unwrap().kind = Kind::Committed(9);
        (0..n).for_each(|stmt| from.get(&b).lock().unwrap().kind.add(Done { stmt, ts: stmt as u64 + 1, flags: 0 }));
        let parts = in_parts(&from.export());
        assert!(parts.len() == 3 && parts.iter().all(|p| p.len() < 1 << 20));
        let to = Sessions::default();
        parts.iter().for_each(|p| to.take_in(p));
        assert!(matches!(to.get(&a).lock().unwrap().kind, Kind::Committed(9)));
        assert!((0..n).all(|i| to.get(&b).lock().unwrap().kind.find(i).is_some_and(|d| d.ts == i as u64 + 1)));
        assert_eq!(in_parts(&Sessions::default().export()).len(), 1);
    }
}

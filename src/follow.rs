//! Reading the log as others follow it: the entries of `local.oplog.rs`, and the events of change streams. Neither is
//! stored. Both are made from the log's records when someone asks, so a server nobody follows does no work for them.
use crate::agg::{Env, Stage};
use crate::bson::*;
use crate::err::*;
use crate::log::{Log, NOTE, Rec};
use crate::mesh::Part;
use crate::oplog::{self, *};
use crate::query::M;
use crate::store::{Db, Named};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const HISTORY_LOST: i32 = 286;
const BAD_TOKEN: i32 = 260;
/// The log has moved past a reader that is open.
fn overtaken<T>() -> Res<T> {
    err(136, "Error in $cursor stage :: caused by :: CollectionScan died due to position in capped collection being deleted.")
}
/// How much is made ready at once: records, and bytes of documents.
const AHEAD: usize = 256;
const AHEAD_BYTES: usize = 1 << 20;
/// Not one command of a record but whatever it holds.
const ALL: u32 = u32::MAX;

/// A place in the log. It moves over whole groups only: a transaction whose end has not been written yet is not there.
pub struct Reader {
    at: (u64, u64),
    /// Groups that end at this optime or before are passed over.
    after: u64,
    /// It is in a group whose beginning has been deleted, which is passed over as well.
    half: bool,
    /// Collections by id, as they were called at the place read now.
    names: HashMap<u32, Arc<Named>>,
    version: u64,
}
/// Where a record is. The segment's number tells whether it is still the one that was meant.
#[derive(Clone, Copy)]
pub struct At {
    pub seq: u64,
    pub off: u64,
}
impl Reader {
    /// Starts behind an optime.
    pub fn after(db: &Db, ts: u64) -> Res<Reader> {
        let mut r = Reader { at: db.log.seek(ts), after: ts, half: false, names: HashMap::new(), version: 0 };
        let (seq, before) = db.log.floor();
        if r.at.0 <= seq {
            if before > ts {
                return err(HISTORY_LOST, "Resume of change stream was not possible, as the resume point may no longer be in the oplog.");
            }
            if r.at.0 < seq {
                r.at = db.log.first_of(seq);
            }
            r.half = r.at == db.log.first_of(seq) && db.log.starts_inside(seq);
        }
        Ok(r)
    }
    /// Starts with the oldest entry there is.
    pub fn oldest(db: &Db) -> Reader {
        let (seq, before) = db.log.floor();
        Reader { at: db.log.first_of(seq), after: before, half: db.log.starts_inside(seq), names: HashMap::new(), version: 0 }
    }
    /// Where the next group begins, unless the one there is to be passed over.
    pub fn place(&self) -> Option<(u64, u64)> {
        (!self.half).then_some(self.at)
    }
    /// Goes on from another place if that is further. Groups that end at `upto` or before are passed over.
    fn skip(&mut self, at: (u64, u64), upto: u64) {
        if at > self.at {
            (self.at, self.after, self.half) = (at, self.after.max(upto), false);
        }
    }
    /// Hands groups of records up to optime `upto` to f until it says stop.
    pub fn read(&mut self, db: &Db, upto: u64, f: &mut dyn FnMut(&Log, &[At]) -> bool) -> Res<()> {
        let log = &db.log;
        let _still = log.reading.read().unwrap();
        let mut at = self.at;
        let mut group: Vec<At> = vec![];
        let there = log.walk(&mut at, &mut |off, r| {
            let seq = log.info(off).seq.load(Acquire);
            let next = (seq, off % crate::log::SEG + r.size);
            let Some(s) = r.stamp() else {
                if group.is_empty() {
                    self.at = next;
                }
                return true;
            };
            if s.ts > upto {
                return false;
            }
            group.push(At { seq, off });
            if r.part {
                return true;
            }
            self.at = next;
            // Who goes on from inside a transaction gets all of it, and leaves out what it has.
            let go = std::mem::take(&mut self.half) || s.ts <= self.after || f(log, &group);
            group.clear();
            go
        });
        if !there { overtaken() } else { Ok(()) }
    }
    /// A collection as it was called at an optime.
    pub fn name(&mut self, db: &Db, id: u32, ts: u64) -> Option<Arc<Named>> {
        let v = db.version.load(Acquire);
        if self.version != v {
            self.names.clear();
            self.version = v;
        }
        if let Some(n) = self.names.get(&id) {
            return Some(n.clone());
        }
        let (n, forever) = db.named(id, ts)?;
        if forever {
            self.names.insert(id, n.clone());
        }
        Some(n)
    }
}

// ---- the oplog ----

fn put_session(o: &mut Vec<u8>, s: &SessionPart) {
    let l = o.begin_el(DOC, b"lsid");
    o.raw(BIN, b"id", &[&[16, 0, 0, 0, 4][..], &s[..16]].concat());
    o.raw(BIN, b"uid", &[&[32, 0, 0, 0, 0][..], &s[16..48]].concat());
    o.end(l);
    o.i64("txnNumber", rd64(&s[48..]) as i64);
}
/// The part of an entry that says what changed: op, ns, ui, o and o2. A change of the catalog has one for each command.
fn put_op(r: &Rec, flags: u32, p: &Parts, n: Option<&Named>, o: &mut Vec<u8>) {
    let Some(n) = n else { return };
    let kind = flags as u8;
    o.str("op", if kind == REPLACE { "u" } else { std::str::from_utf8(std::slice::from_ref(&kind)).unwrap_or("n") });
    o.str("ns", &n.ns);
    oplog::uuid(o, "ui", &n.uuid);
    match (kind, p.diff) {
        (UPDATE, Some(diff)) => {
            let x = o.begin_el(DOC, b"o");
            o.i32("$v", 2);
            o.doc("diff", diff);
            o.end(x);
        }
        (DELETE, _) => o.doc("o", p.key.unwrap_or(r.data)),
        _ => o.doc("o", r.data),
    }
    if let Some(k) = p.key.filter(|_| kind != DELETE) {
        o.doc("o2", k);
    } else if kind != DELETE
        && let Some(id) = get(r.data, b"_id")
    {
        o.doc("o2", &crate::mvcc::only_id(&id));
    }
}
/// The entries that a group of records makes: one for each optime.
fn entries(db: &Db, names: &mut Reader, log: &Log, group: &[At], out: &mut Vec<Vec<u8>>) {
    let recs: Vec<Rec> = group.iter().map(|a| log.rec(a.off)).collect();
    let ts = |r: &Rec| r.stamp().unwrap().ts;
    let mut prev = 0u64;
    // commands of a transaction, each with the number of its writes that came before
    let mut late: VecDeque<(usize, Vec<u8>)> = VecDeque::new();
    let mut writes = 0;
    for part in recs.chunk_by(|a, b| ts(a) == ts(b)) {
        let s = part.last().unwrap().stamp().unwrap();
        let mut ops: Vec<Vec<u8>> = vec![];
        let mut session = None;
        let mut stmt = None;
        for r in part {
            let f = r.stamp().unwrap().flags;
            let p = oplog::parts(f, r.extras());
            session = session.or(p.session.copied());
            if f as u8 == HIDDEN {
                continue;
            }
            if r.kind == NOTE {
                if let Some(n) = get(r.data, b"n") {
                    ops.push(oplog::doc(|o| {
                        o.str("op", "n");
                        o.str("ns", "");
                        o.raw(DOC, b"o", n.v);
                    }));
                }
                let quiet = opt_bool(r.data, "quiet", false);
                for c in get(r.data, b"cmds").iter().flat_map(|c| c.items()) {
                    let d = oplog::doc(|o| {
                        o.str("op", "c");
                        iter(c.v).filter(|e| e.key != b"at").for_each(|e| o.el(&e));
                        if get(opt_doc(c.v, "o"), b"dropDatabase").is_some() {
                            o.bool("fromMigrate", quiet);
                        } else if quiet {
                            o.bool("fromMigrate", true);
                        }
                    });
                    late.push_back((opt_int(c.v, "at", 0) as usize, d));
                }
                if f & TXN == 0 {
                    ops.extend(late.drain(..).map(|x| x.1));
                }
                continue;
            }
            while let Some((_, d)) = late.pop_front_if(|x| x.0 <= writes) {
                ops.push(d);
            }
            writes += 1;
            let n = names.name(db, r.coll, s.ts);
            ops.push(oplog::doc(|o| {
                put_op(r, f, &p, n.as_deref(), o);
                if f & (MODIFY | STATEMENT) == MODIFY | STATEMENT && f as u8 != INSERT {
                    o.str("needsRetryImage", if f & oplog::AFTER != 0 { "postImage" } else { "preImage" });
                }
                if let Some(i) = p.stmt.filter(|_| part.len() > 1 && f & TXN == 0) {
                    o.i32("stmtId", i);
                }
            }));
            stmt = p.stmt;
        }
        if s.ts == ts(recs.last().unwrap()) {
            ops.extend(late.drain(..).map(|x| x.1));
        }
        let txn = s.flags & TXN != 0;
        if ops.is_empty() && !txn {
            continue;
        }
        let last = s.ts == ts(recs.last().unwrap());
        out.push(oplog::doc(|o| {
            if let Some(s) = &session {
                put_session(o, s);
            }
            if ops.len() == 1 && !txn {
                iter(&ops[0]).for_each(|e| o.el(&e));
                if let Some(i) = stmt.filter(|_| part.len() == 1) {
                    o.i32("stmtId", i);
                }
            } else {
                o.str("op", "c");
                o.str("ns", "admin.$cmd");
                let x = o.begin_el(DOC, b"o");
                let a = o.begin_el(ARRAY, b"applyOps");
                ops.iter().enumerate().for_each(|(i, d)| o.raw(DOC, &idx(i), d));
                o.end(a);
                if txn && !last {
                    o.bool("partialTxn", true);
                } else if prev != 0 {
                    o.i64("count", recs.len() as i64);
                }
                o.end(x);
            }
            o.raw(TS, b"ts", &s.ts.to_le_bytes());
            if s.term > 0 {
                o.i64("t", s.term as i64);
            }
            o.i64("v", 2);
            o.date("wall", s.wall);
            if session.is_some() {
                let x = o.begin_el(DOC, b"prevOpTime");
                o.raw(TS, b"ts", &if txn { prev } else { 0u64 }.to_le_bytes());
                o.i64("t", if prev == 0 { -1 } else { s.term as i64 });
                o.end(x);
            }
            if ops.len() > 1 && !txn && session.is_some() {
                o.i32("multiOpType", 1);
            }
        }));
        if txn {
            prev = s.ts;
        }
    }
}

/// Where a pipeline gets its documents from the log.
pub enum Tap {
    Oplog(Oplog),
    Stream(Box<Stream>),
    /// Other servers.
    Far(Box<crate::router::Merge>),
    /// The change streams of all shards.
    Flow(Box<crate::flow::Flow>),
}
pub enum Step {
    /// There may be more at once.
    More,
    /// Nothing now, but something may follow.
    Dry,
    End,
}
impl Tap {
    /// Adds some documents, one after the other.
    pub fn fill(&mut self, env: &mut Env, out: &mut Vec<u8>) -> Res<Step> {
        match self {
            Tap::Oplog(x) => x.fill(env, out),
            Tap::Stream(x) => x.fill(env, out),
            Tap::Far(m) => m.fill(out),
            Tap::Flow(f) => f.fill(env.srv, out),
        }
    }
    pub fn token(&self) -> Option<Token> {
        match self {
            Tap::Stream(x) => Some(x.token),
            Tap::Flow(f) => Some(f.token()),
            _ => None,
        }
    }
    pub fn waits(&self) -> bool {
        match self {
            Tap::Oplog(x) => x.tail,
            Tap::Stream(_) | Tap::Flow(_) => true,
            Tap::Far(m) => m.tails(),
        }
    }
}

/// A walk through the oplog.
pub struct Oplog {
    r: Reader,
    upto: u64,
    /// New entries are to follow for ever.
    pub tail: bool,
    /// Newest first: the ranges of optimes still to come, last first.
    back: Option<Vec<(u64, u64)>>,
}
/// The optimes that a filter on the oplog lets through at most: after the first, up to the second.
fn range(filter: &[u8]) -> (u64, u64) {
    let (mut lo, mut hi) = (0, u64::MAX);
    for e in iter(filter) {
        match e.key {
            b"ts" if e.t == TS => (lo, hi) = (lo.max(rd64(e.v).saturating_sub(1)), hi.min(rd64(e.v))),
            b"ts" if e.t == DOC => {
                for x in iter(e.v).filter(|x| x.t == TS) {
                    let t = rd64(x.v);
                    match x.key {
                        b"$gt" => lo = lo.max(t),
                        b"$gte" => lo = lo.max(t.saturating_sub(1)),
                        b"$lt" => hi = hi.min(t.saturating_sub(1)),
                        b"$lte" => hi = hi.min(t),
                        b"$eq" => (lo, hi) = (lo.max(t.saturating_sub(1)), hi.min(t)),
                        _ => {}
                    }
                }
            }
            b"$and" => {
                for x in e.items().filter(|x| x.t == DOC) {
                    let (a, b) = range(x.v);
                    (lo, hi) = (lo.max(a), hi.min(b));
                }
            }
            _ => {}
        }
    }
    (lo, hi)
}
impl Oplog {
    pub fn open(db: &Db, filter: &[u8], back: bool, tail: bool) -> Res<Oplog> {
        let (lo, hi) = range(filter);
        let floor = db.log.floor().1;
        let r = if lo <= floor { Reader::oldest(db) } else { Reader::after(db, lo)? };
        let upto = if tail { hi } else { hi.min(db.log.last().ts) };
        let back = back.then(|| {
            let mut v = vec![];
            let mut from = lo.max(floor);
            for m in db.log.mark_times().into_iter().filter(|m| *m < upto).chain([upto]) {
                if m <= from {
                    continue;
                }
                v.push((from, m));
                from = m;
            }
            v
        });
        Ok(Oplog { r, upto, tail, back })
    }
    fn fill(&mut self, env: &mut Env, out: &mut Vec<u8>) -> Res<Step> {
        if let Some(v) = &mut self.back {
            let Some((from, to)) = v.pop() else { return Ok(Step::End) };
            let mut r = if from <= env.db.log.floor().1 { Reader::oldest(env.db) } else { Reader::after(env.db, from)? };
            let docs = r.some(env.db, to, usize::MAX)?;
            docs.iter().rev().for_each(|d| out.extend_from_slice(d));
            return Ok(if v.is_empty() { Step::End } else { Step::More });
        }
        let docs = self.r.some(env.db, self.upto, AHEAD)?;
        docs.iter().for_each(|d| out.extend_from_slice(d));
        Ok(match docs.is_empty() {
            false => Step::More,
            true if self.tail => Step::Dry,
            true => Step::End,
        })
    }
}
impl Reader {
    /// The next entries, up to about `n` of them.
    fn some(&mut self, db: &Db, upto: u64, n: usize) -> Res<Vec<Vec<u8>>> {
        let mut docs = vec![];
        let mut names = Reader { at: self.at, after: 0, half: false, names: std::mem::take(&mut self.names), version: self.version };
        let mut size = 0;
        self.read(db, upto, &mut |log, group| {
            let was = docs.len();
            entries(db, &mut names, log, group, &mut docs);
            size += docs[was..].iter().map(Vec::len).sum::<usize>();
            docs.len() < n && (size < AHEAD_BYTES || n == usize::MAX)
        })?;
        (self.names, self.version) = (names.names, names.version);
        Ok(docs)
    }
}

// ---- change streams ----

/// The number of a shard in tokens.
pub fn number(shard: &str) -> u32 {
    shard.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193)) | 1
}
/// A time that some router wants this shard to be past, because the events of others wait for it.
static WANTED: AtomicU64 = AtomicU64::new(0);
/// Makes the log pass a time, for the change streams of routers. With `wait`, the answer comes when a majority is past it, or after so
/// many milliseconds: a router asks again at once when that was not enough.
pub fn pace(cx: &mut crate::cmd::Cx, _: &mut Vec<u8>) -> Res<()> {
    if cx.arg.t != TS {
        return bad("_pace needs a time");
    }
    let (ts, log) = (rd64(cx.arg.v), &cx.srv.db.log);
    let r = if ts >= log.last().ts && log.can_write() { pass(cx.srv, ts) } else { Ok(()) };
    log.ask_sync(log.written());
    if WANTED.fetch_max(ts, SeqCst) < ts {
        cx.srv.ring(); // not each time that this command looks again
    }
    let wait = opt_int(cx.body, "wait", 0);
    if wait > 0
        && cx.srv.db.committed.load(Acquire) <= ts
        && let Some(e) = cx.later(Duration::from_millis(wait as u64))
    {
        return Err(e);
    }
    r
}
/// Writes something behind that time, if nobody else has. An event of this shard may have the very same time, and only a
/// later record tells that no other follows.
fn pass(srv: &crate::cmd::Server, ts: u64) -> Res<()> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    const EACH: Duration = Duration::from_millis(10);
    // one record is enough for all that is wanted in a short while
    let mut l = LAST.lock().unwrap();
    if ts < srv.db.log.last().ts {
        return Ok(());
    }
    if let Some(t) = l.map(|l| EACH.saturating_sub(l.elapsed())).filter(|t| !t.is_zero()) {
        std::thread::sleep(t);
    }
    crate::txn::reach(srv, ts, "_pace")?;
    if ts == srv.db.log.last().ts {
        srv.db.log.put(NOTE, 0, 0, &oplog::notice("noop write for change streams over several shards"))?;
    }
    *l = Some(Instant::now());
    Ok(())
}
/// Marks a point between two events. The bytes, and so their hexadecimal form, sort in the order of the events.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Debug)]
pub struct Token {
    pub ts: u64,
    /// Over several shards: which of them it comes from. Events of the same optime go by this.
    at: u32,
    /// Not an event, but the promise that all from before this optime have been given.
    event: bool,
    /// The number of the event among those with the same optime.
    n: u32,
    /// The stream's own end, behind the event that caused it.
    end: bool,
    /// The part of an event that was split.
    pub fragment: u32,
}
impl Token {
    pub fn before(ts: u64) -> Token {
        Token { ts, ..Token::default() }
    }
    /// The first optime that nothing is known of, for who has seen all up to here.
    pub fn past(&self) -> u64 {
        self.ts + self.event as u64
    }
    pub fn hex(&self) -> String {
        let mut s = format!("82{:016X}", self.ts);
        let place = if self.at > 0 { format!("02{:08X}", self.at) } else { "01".into() };
        s += &if self.event { format!("2B042C{place}{:08X}{}", self.n, if self.end { "6F" } else { "6E" }) } else { "2B0429".into() };
        if self.fragment > 0 {
            s += &format!("29{:08X}", self.fragment);
        }
        s + "04"
    }
    pub fn read(s: &str) -> Option<Token> {
        Token::parse(s).filter(|t| t.hex() == s)
    }
    /// A token from a client. Like MongoDB it overlooks what comes behind the last part, even when its end is not there.
    fn given(s: &str) -> Res<Token> {
        let s = s.to_ascii_uppercase();
        if !s.starts_with("82") {
            return err(50811, format!("KeyString format error: Unknown type: {}", u8::from_str_radix(&s[..2], 16).unwrap_or(0)));
        }
        match Token::parse(&s) {
            Some(t) => Ok(t),
            None if s.len() == 18 => err(50796, "Resume Token does not contain version"),
            None if s.len() < 38 => err(15, "Invalid advance (1) past end of buffer[0] at offset: 0"),
            None => err(50811, "KeyString format error: the resume token was not made by this server"),
        }
    }
    fn parse(s: &str) -> Option<Token> {
        let (ts, rest) = s.strip_prefix("82")?.split_at_checked(16)?;
        let mut t = Token::before(u64::from_str_radix(ts, 16).ok()?);
        if rest.starts_with("2B0429") {
            return Some(t);
        }
        let mut rest = rest.strip_prefix("2B042C")?;
        if let Some(r) = rest.strip_prefix("02") {
            let (at, r) = r.split_at_checked(8)?;
            t.at = u32::from_str_radix(at, 16).ok()?;
            rest = r;
        } else {
            rest = rest.strip_prefix("01")?;
        }
        let (n, rest) = rest.split_at_checked(8)?;
        (t.event, t.n) = (true, u32::from_str_radix(n, 16).ok()?);
        let (end, rest) = rest.split_at_checked(2)?;
        t.end = match end {
            "6E" => false,
            "6F" => true,
            _ => return None,
        };
        if let Some(r) = rest.strip_prefix("29") {
            t.fragment = u32::from_str_radix(r.get(..8)?, 16).ok()?;
        }
        Some(t)
    }
    pub fn put(&self, key: &str, o: &mut Vec<u8>) {
        let d = o.begin_el(DOC, key.as_bytes());
        o.str("_data", &self.hex());
        o.end(d);
    }
    /// The token in a document's _id.
    pub fn of(doc: &[u8]) -> Option<Token> {
        let id = get(doc, b"_id").filter(|e| e.t == DOC && iter(e.v).nth(1).is_none())?;
        Token::read(opt_str(id.v, "_data")?)
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Full {
    Default,
    Lookup,
    Available,
    Required,
}
pub struct Stream {
    r: Reader,
    db: Option<String>,
    coll: Option<String>,
    full: Full,
    /// The looked up document has to be of the collection that the change was made to, not of one that now has its name.
    same: bool,
    before: Full,
    expanded: bool,
    /// Changes of the server's own collections too.
    system: bool,
    /// Updates are described as in the oplog.
    raw: bool,
    filter: Option<M>,
    /// Events up to here have been given, or are not wanted.
    from: Token,
    /// `from` is an event that this stream has not come to yet. It has to be one of its own.
    sought: bool,
    /// Records read and not yet looked at, and the optime of their group.
    todo: VecDeque<(At, u64, i64, u32)>,
    /// The optime of the last record looked at, and how many events there have been at it.
    count: (u64, u32),
    /// Up to here everything has been given or passed over.
    pub token: Token,
    pub ended: bool,
    at: u32,
    /// How far the router knows that this shard is.
    told: u64,
    /// What it is about, as `news` has it, and up to where the log has been read.
    scope: String,
    seen: u64,
}
/// A document to be added to an event, as it is now.
struct Look {
    /// Where in what has been written the event goes on behind it.
    end: usize,
    ns: String,
    id: V<'static>,
    /// Of the collection that it must be of, when that is asked for.
    uuid: Option<[u8; 16]>,
}
/// Where an event belongs.
struct Place<'a> {
    db: &'a str,
    coll: Option<&'a str>,
}
fn place(ns: &str) -> Place<'_> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    Place { db, coll: Some(coll).filter(|c| !c.is_empty()) }
}
/// What a client says about its change stream.
pub struct Asked {
    all: bool,
    full: Full,
    same: bool,
    before: Full,
    expanded: bool,
    system: bool,
    raw: bool,
    pub from: Option<Token>,
    /// Asked for by a router: this shard's number in its tokens.
    at: u32,
}
impl Asked {
    /// Must updates be given with the document as it is now?
    pub fn looks(&self) -> bool {
        self.full == Full::Lookup
    }
    pub fn read(dbname: &str, coll: Option<&str>, spec: &El) -> Res<Asked> {
        if spec.t != DOC {
            return err(6188500, "$changeStream must take a nested object but found a value of another type");
        }
        let s = spec.v;
        let mut all = false;
        let (mut full, mut before, mut expanded) = (Full::Default, Full::Default, false);
        let mut from: Vec<(&str, Token)> = vec![];
        let (mut system, mut raw, mut same) = (false, false, false);
        let mut at = 0;
        let given = |k: &str| get(s, k.as_bytes()).is_some_and(|e| !e.is_nullish());
        if given("resumeAfter") && given("startAfter") {
            return err(50865, "Do not specify both 'resumeAfter' and 'startAfter' in a $changeStream stage");
        }
        for e in iter(s) {
            let key = String::from_utf8_lossy(e.key).into_owned();
            let wrong = |want: &str| err::<()>(TYPE, format!("BSON field '$changeStream.{key}' is the wrong type '{}', expected type '{want}'", type_name(e.t)));
            match e.key {
                b"resumeAfter" | b"startAfter" | b"startAtOperationTime" | b"fullDocument" | b"fullDocumentBeforeChange" | b"version" | b"supportedEvents" if e.is_nullish() => {}
                b"allChangesForCluster"
                | b"showExpandedEvents"
                | b"showMigrationEvents"
                | b"allowToRunOnConfigDB"
                | b"allowToRunOnSystemNS"
                | b"showSystemEvents"
                | b"showRawUpdateDescription"
                | b"showCommitTimestamp"
                | b"ignoreRemovedShards"
                | b"matchCollectionUUIDForUpdateLookup" => {
                    if e.t != BOOL {
                        return err(TYPE, format!("Field '{key}' should be a boolean value, but found: {}", type_name(e.t)));
                    }
                    if crate::work::strict() && matches!(e.key, b"showExpandedEvents" | b"showSystemEvents" | b"showRawUpdateDescription") {
                        return err(323, format!("The '{key}' parameter to $changeStream is not supported in API Version 1"));
                    }
                    match e.key {
                        b"allChangesForCluster" => all = e.truthy(),
                        b"showExpandedEvents" => expanded = e.truthy(),
                        b"showSystemEvents" => system = e.truthy(),
                        b"showRawUpdateDescription" => raw = e.truthy(),
                        b"matchCollectionUUIDForUpdateLookup" => same = e.truthy(),
                        b"showMigrationEvents" | b"showCommitTimestamp" | b"ignoreRemovedShards" => {} // there are none to tell of
                        _ if e.truthy() => return err(115, format!("the $changeStream option '{key}' is not supported")),
                        _ => {}
                    }
                }
                b"fullDocument" | b"fullDocumentBeforeChange" => {
                    let Some(v) = e.as_str() else { return wrong("string").map(|_| unreachable!()) };
                    let f = match v {
                        "default" | "off" if (v == "off") == (e.key != b"fullDocument") => Full::Default,
                        "updateLookup" if e.key == b"fullDocument" => Full::Lookup,
                        "whenAvailable" => Full::Available,
                        "required" => Full::Required,
                        _ => return bad(format!("Enumeration value '{v}' for field '$changeStream.{key}' is not a valid value.")),
                    };
                    if e.key == b"fullDocument" { full = f } else { before = f }
                }
                b"startAtOperationTime" => {
                    if e.t != TS {
                        wrong("timestamp")?;
                    }
                    from.push(("startAtOperationTime", Token::before(rd64(e.v))));
                }
                b"resumeAfter" | b"startAfter" => {
                    if e.t != DOC {
                        wrong("object")?;
                    }
                    let token = || iter(e.v).map(|e| format!("{}: {}", String::from_utf8_lossy(e.key), crate::expr::json(&e))).collect::<Vec<_>>().join(", ");
                    let Some(d) = get(e.v, b"_data") else { return err(40647, format!("Bad resume token: _data of missing or of wrong type. Expected string, got {{{}}}", token())) };
                    let Some(d) = d.as_str() else { return err(40647, format!("Bad resume token: _data of missing or of wrong type. Expected string, got {{{}}}", token())) };
                    if get(e.v, b"_typeBits").is_some_and(|b| b.t != BIN) {
                        return err(40648, format!("Bad resume token: _typeBits of wrong type {{{}}}", token()));
                    }
                    if d.is_empty() {
                        return err(40649, "invalid empty resume token");
                    }
                    if d.len() % 2 != 0 || !d.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return err(9, "resume token string was not a valid hex string");
                    }
                    let t = Token::given(d)?;
                    if t.end && e.key == b"resumeAfter" {
                        return err(BAD_TOKEN, "Attempting to resume a change stream using 'resumeAfter' is not allowed from an invalidate notification");
                    }
                    from.push((if e.key == b"startAfter" { "startAfter" } else { "resumeAfter" }, t));
                }
                b"version" => {
                    let Some(v) = e.as_str() else { return wrong("string").map(|_| unreachable!()) };
                    if !matches!(v, "v1" | "v2") {
                        return bad(format!("Enumeration value '{v}' for field '$changeStream.{key}' is not a valid value."));
                    }
                }
                b"supportedEvents" => {
                    if e.t != ARRAY {
                        wrong("array")?;
                    }
                }
                b"_at" if !matches!(crate::mesh::part(), Part::None | Part::Router) => at = e.as_i64().unwrap_or(0) as u32,
                b"_from" if !matches!(crate::mesh::part(), Part::None | Part::Router) => from.extend(e.as_str().and_then(Token::read).map(|t| ("_from", t))),
                _ => return err(40415, format!("BSON field '$changeStream.{key}' is an unknown field.")),
            }
        }
        if from.len() > 1 {
            return err(40674, "Only one type of resume option is allowed, but multiple were found.");
        }
        if same && full != Full::Lookup {
            return err(12888201, "matchCollectionUUIDForUpdateLookup may only be specified when fullDocument is 'updateLookup'");
        }
        if all && (dbname != "admin" || coll.is_some()) {
            return err(72, format!("A $changeStream with 'allChangesForCluster:true' may only be opened on the 'admin' database, and with no collection name; found {}", coll.map_or_else(|| format!("{dbname}.$cmd.aggregate"), |c| format!("{dbname}.{c}"))));
        }
        if matches!(dbname, "admin" | "config" | "local") && !all && at == 0 {
            return err(73, format!("$changeStream may not be opened on the internal {dbname} database"));
        }
        if let Some(c) = coll.filter(|c| c.starts_with("system.")) {
            return err(73, format!("$changeStream may not be opened on the internal {dbname}.{c} collection"));
        }
        Ok(Asked { all, full, same, before, expanded, system, raw, from: from.first().map(|f| f.1), at })
    }
}
impl Stream {
    pub fn open(db: &Db, dbname: &str, coll: Option<&str>, spec: &El) -> Res<Stream> {
        let Asked { all, full, same, before, expanded, system, raw, from, at } = Asked::read(dbname, coll, spec)?;
        if !db.log.replicated() {
            return err(40573, "The $changeStream stage is only supported on replica sets");
        }
        if let Some(c) = coll
            && db.coll(&format!("{dbname}.{c}")).ok().flatten().is_some_and(|c| c.series)
        {
            return err(115, format!("Cannot run aggregation on timeseries with namespace {dbname}.{c}"));
        }
        // everything that happens from now on
        let start = from.unwrap_or_else(|| Token::before(db.log.last().ts + 1));
        let r = Reader::after(db, start.ts.saturating_sub(1))?;
        let db = if all { None } else { Some(dbname.into()) };
        let scope = if all { String::new() } else { coll.map_or(dbname.into(), |c| format!("{dbname}.{c}")) };
        Ok(Stream { r, db, coll: coll.map(Into::into), full, same, before, expanded, system, raw, filter: None, from: start, sought: start.event && !start.end && start.at == at, todo: VecDeque::new(), count: (0, 0), token: start, ended: false, at, told: start.ts, scope, seen: 0 })
    }
    /// What it waits for once it has given everything. None: any news, as a router may want to know how far this shard is.
    pub fn watches(&self) -> Option<(&str, u64)> {
        (self.at == 0 && !self.ended && self.todo.is_empty() && self.seen > 0).then_some((&self.scope[..], self.seen))
    }
    /// Must a router hear that this shard is past the time it asked about, though there is no event?
    pub fn tells(&mut self, sent: bool) -> bool {
        let yes = self.at > 0 && self.told <= WANTED.load(SeqCst) && self.token.ts > self.told;
        if yes || sent {
            self.told = self.token.ts;
        }
        yes
    }
    fn fill(&mut self, env: &mut Env, out: &mut Vec<u8>) -> Res<Step> {
        if self.ended {
            return Ok(Step::End);
        }
        let upto = env.db.committed.load(Acquire);
        if self.todo.is_empty() {
            // what is known to be about other places need not be read again for each stream
            if self.seen > 0
                && !self.sought
                && let Some((at, seen)) = env.srv.news.past(env.db, &self.scope, self.seen)
            {
                self.r.skip(at, seen);
                self.seen = seen;
            }
            let todo = &mut self.todo;
            self.r.read(env.db, upto, &mut |log, group| {
                // all of a transaction happens at the moment of its last record
                let last = log.rec(group[group.len() - 1].off).stamp().unwrap();
                let txn = last.flags & TXN != 0;
                // a transaction's commands go between its writes
                let mut late: VecDeque<(i64, u32)> = VecDeque::new();
                for (n, a) in group.iter().enumerate() {
                    let r = log.rec(a.off);
                    if txn && r.kind == NOTE {
                        late.extend(get(r.data, b"cmds").iter().flat_map(|c| c.items()).enumerate().map(|(i, c)| (opt_int(c.v, "at", 0), i as u32)));
                        continue;
                    }
                    while let Some((_, i)) = late.pop_front_if(|x| x.0 < n as i64) {
                        todo.push_back((group[0], last.ts, last.wall, i));
                    }
                    todo.push_back((*a, if txn { last.ts } else { r.stamp().unwrap().ts }, last.wall, ALL));
                }
                late.into_iter().for_each(|(_, i)| todo.push_back((group[0], last.ts, last.wall, i)));
                todo.len() < AHEAD
            })?;
        }
        if self.todo.is_empty() {
            self.seen = self.seen.max(upto);
            if upto >= self.token.ts && upto >= self.count.0 && !(self.token.event && upto == self.token.ts) {
                // nothing up to there concerns this stream
                self.token = self.token.max(Token::before(upto + 1));
            }
            return Ok(Step::Dry);
        }
        let start = out.len();
        let mut looks: Vec<Look> = vec![];
        {
            let log = &env.db.log;
            let _still = log.reading.read().unwrap();
            for _ in 0..AHEAD {
                if out.len() - start > AHEAD_BYTES || self.ended {
                    break;
                }
                let Some((a, ts, wall, which)) = self.todo.pop_front() else { break };
                if log.info(a.off).seq.load(Acquire) != a.seq {
                    return overtaken();
                }
                self.record(env.db, &log.rec(a.off), (ts, wall, which), out, &mut looks)?;
            }
        }
        if !looks.is_empty() {
            self.look_up(env, out, looks)?;
        }
        Ok(if self.ended { Step::End } else { Step::More })
    }
    /// Drops the event begun at `d` when the filter behind the stream doesn't let it through anyway.
    fn passed_over(&self, out: &mut Vec<u8>, d: usize) -> bool {
        let Some(m) = &self.filter else { return false };
        out.end(d);
        let pass = m.matches(&out[d..]);
        out.truncate(if pass { out.len() } else { d });
        !pass
    }
    /// Takes the filter that comes right behind the stream, as far as it needs no images.
    pub fn filtered(mut self, first: Option<&Stage>) -> Stream {
        if let Some(Stage::Match(m)) = first {
            let v: Vec<M> = m.conjuncts().iter().filter_map(|m| m.renamed(&|p| (!p.starts_with("fullDocument")).then(|| p.into()))).collect();
            self.filter = (!v.is_empty()).then_some(M::And(v));
        }
        self
    }
    /// Is the stream about changes in this place?
    fn wants(&self, p: &Place) -> bool {
        match (&self.db, &self.coll) {
            (None, _) if matches!(p.db, "admin" | "config" | "local") => false,
            (Some(d), _) if d != p.db => false,
            (_, Some(c)) => p.coll == Some(c),
            _ => self.system || p.coll.is_none_or(|c| !c.starts_with("system.")),
        }
    }
    /// The next event's token, or None when it has been given before.
    fn next(&mut self, ts: u64) -> Option<Token> {
        self.count = if self.count.0 == ts { (ts, self.count.1 + 1) } else { (ts, 0) };
        let t = Token { ts, at: self.at, event: true, n: self.count.1, end: false, fragment: 0 };
        // of an event that was split some parts may be missing
        if t < self.from && !(self.from.fragment > 0 && Token { fragment: 0, ..self.from } == t) || t == self.from { None } else { Some(t) }
    }
    /// Notes whether the event at hand belongs to this stream. The one that it resumes after has to.
    fn meets(&mut self, ts: u64, wanted: bool) -> Res<()> {
        if self.sought && ts == self.from.ts && self.count.1 == self.from.n {
            if !wanted {
                return err(280, format!("cannot resume stream; the resume token was not found. {{_data: \"{}\", _typeBits: BinData(0, \"828000\")}}", self.from.hex()));
            }
            self.sought = false;
        }
        Ok(())
    }
    /// The events that one record stands for.
    fn record(&mut self, db: &Db, r: &Rec, (ts, wall, which): (u64, i64, u32), out: &mut Vec<u8>, looks: &mut Vec<Look>) -> Res<()> {
        let flags = r.stamp().unwrap().flags;
        let p = oplog::parts(flags, r.extras());
        if r.kind == NOTE {
            if opt_bool(r.data, "quiet", false) {
                return Ok(());
            }
            for (_, c) in get(r.data, b"cmds").iter().flat_map(|c| c.items()).enumerate().filter(|(i, _)| which == ALL || *i == which as usize) {
                let t = self.next(ts);
                if get(c.v, b"ui").is_none_or(|u| !db.is_series(u.v.get(5..).unwrap_or(&[]))) {
                    self.command(c.v, ts, t, wall, &p, flags, out)?;
                }
            }
            return Ok(());
        }
        let t = self.next(ts);
        if t.is_none() && !self.sought {
            return Ok(());
        }
        let kind = flags as u8;
        let Some(n) = self.r.name(db, r.coll, r.stamp().unwrap().ts).filter(|_| kind != HIDDEN) else { return Ok(()) };
        let at = place(&n.ns);
        let mine = !n.series && self.wants(&at);
        self.meets(ts, mine)?;
        let Some(t) = t.filter(|_| mine) else { return Ok(()) };
        let name = match kind {
            INSERT => "insert",
            UPDATE => "update",
            REPLACE => "replace",
            DELETE => "delete",
            _ => return Ok(()),
        };
        self.token = t;
        let images = flags & IMAGES != 0;
        let d = out.begin();
        if flags & TXN != 0
            && let Some(s) = p.session
        {
            o_session(out, s);
        }
        head(out, &t, name, ts, wall, self.expanded.then_some(&n.uuid));
        if matches!(kind, INSERT | REPLACE) {
            out.doc("fullDocument", r.data);
        }
        put_ns(out, "ns", &at);
        let id = get(r.data, b"_id").unwrap_or(El::MISSING);
        match p.key {
            Some(k) => out.doc("documentKey", k),
            None => out.doc("documentKey", &crate::mvcc::only_id(&id)),
        }
        if kind == UPDATE && self.raw {
            let x = out.begin_el(DOC, b"rawUpdateDescription");
            out.i32("$v", 2);
            out.doc("diff", p.diff.unwrap_or(EMPTY));
            out.end(x);
        } else if kind == UPDATE {
            describe(p.diff.unwrap_or(EMPTY), self.expanded, out);
        }
        if self.before != Full::Default && kind != INSERT {
            match p.before.filter(|_| images) {
                Some(b) => out.doc("fullDocumentBeforeChange", b),
                None if self.before == Full::Required => return if self.passed_over(out, d) { Ok(()) } else { no_image("fullDocumentBeforeChange", "pre-image", &n.ns, &id) },
                None => out.raw(NULL, b"fullDocumentBeforeChange", &[]),
            }
        }
        if kind == UPDATE {
            match self.full {
                Full::Default => {}
                Full::Lookup => looks.push(Look { end: out.len(), ns: n.ns.clone(), id: V::new(id.t, id.v), uuid: self.same.then_some(n.uuid) }),
                _ if images => out.doc("fullDocument", r.data),
                Full::Available => out.raw(NULL, b"fullDocument", &[]),
                Full::Required => return if self.passed_over(out, d) { Ok(()) } else { no_image("fullDocument", "post-image", &n.ns, &id) },
            }
        }
        out.end(d);
        Ok(())
    }
    /// The event of a command in the oplog, and the end of the stream when its collection or database is gone.
    fn command(&mut self, c: &[u8], ts: u64, t: Option<Token>, wall: i64, p: &Parts, flags: u32, out: &mut Vec<u8>) -> Res<()> {
        let dbname = opt_str(c, "ns").and_then(|n| n.split_once('.')).map_or("", |n| n.0);
        let (cmd, o2) = (opt_doc(c, "o"), opt_doc(c, "o2"));
        let Some(first) = iter(cmd).next() else { return Ok(()) };
        let coll = first.as_str().unwrap_or("");
        let whole = Place { db: dbname, coll: None };
        let mut at = Place { db: dbname, coll: Some(coll) };
        let mut to = None;
        let between;
        let (mut name, always) = match first.key {
            b"create" => ("create", false),
            b"createIndexes" => ("createIndexes", false),
            b"dropIndexes" => ("dropIndexes", false),
            b"collMod" => ("modify", false),
            b"drop" => ("drop", !opt_bool(o2, "view", false)),
            b"dropDatabase" => {
                at = whole;
                ("dropDatabase", true)
            }
            b"renameCollection" => {
                at = place(coll);
                to = opt_str(cmd, "to").map(place);
                ("rename", true)
            }
            // MongoDB copies into a new collection, which then takes the place of the old one
            b"convertToCapped" => {
                between = format!("tmp{:05}.convertToCapped.{coll}", ts % 100_000);
                (at, to) = (Place { db: dbname, coll: Some(&between) }, Some(at));
                ("rename", true)
            }
            _ => return Ok(()),
        };
        // to another database MongoDB copies into a collection with a passing name, and then drops the first
        let passing;
        if let Some(d) = self.db.as_deref()
            && to.as_ref().is_some_and(|t| t.db != at.db)
        {
            if d == at.db {
                (name, to) = ("drop", None);
            } else if let Some(t) = &to {
                passing = format!("tmp{:05}.renameCollection", ts % 100_000);
                at = Place { db: t.db, coll: Some(&passing) };
            }
        }
        // a collection's own stream sees what is renamed onto it, but not the end of its database
        let mine = if name == "dropDatabase" { self.coll.is_none() && self.wants(&at) } else { self.wants(&at) || self.coll.is_some() && to.as_ref().is_some_and(|x| self.wants(x)) };
        let mine = mine && (always || self.expanded);
        self.meets(ts, mine)?;
        if !mine {
            return Ok(());
        }
        let ends = matches!(name, "drop" | "rename") && self.coll.is_some() || name == "dropDatabase" && self.db.is_some();
        let view = get(cmd, b"viewOn").is_some() || opt_bool(o2, "view", false);
        let uuid = get(c, b"ui").filter(|_| !view).and_then(|u| u.v.get(5..21)).and_then(|u| <&[u8; 16]>::try_from(u).ok());
        if let Some(t) = t {
            self.token = t;
            let d = out.begin();
            if flags & TXN != 0
                && let Some(s) = p.session
            {
                o_session(out, s);
            }
            // MongoDB has this one first
            to.iter().for_each(|x| put_ns(out, "to", x));
            head(out, &t, name, ts, wall, uuid.filter(|_| self.expanded));
            put_ns(out, "ns", &at);
            if self.expanded {
                expand(name, cmd, o2, to.as_ref(), out);
            }
            out.end(d);
        }
        let end = Token { end: true, ..Token { ts, at: self.at, event: true, n: self.count.1, end: false, fragment: 0 } };
        if ends && end > self.from {
            let d = out.begin();
            head(out, &end, "invalidate", ts, wall, None);
            out.end(d);
            (self.token, self.ended) = (end, true);
        }
        Ok(())
    }
    /// Adds the documents as they are now to events that ask for them.
    fn look_up(&mut self, env: &mut Env, out: &mut Vec<u8>, looks: Vec<Look>) -> Res<()> {
        let docs = std::mem::take(out);
        let (mut at, mut start) = (0, 0);
        for Look { end, ns, id, uuid } in looks {
            // events in front of this one
            while start + rd32(&docs[start..]) as usize <= end {
                start += rd32(&docs[start..]) as usize;
            }
            out.extend_from_slice(&docs[at..end]);
            let from = out.len() - (end - start);
            match env.db.coll(&ns)?.filter(|c| uuid.is_none_or(|u| u == c.uuid)) {
                Some(c) => {
                    let d = c.look()?;
                    match d.find_id(&env.db.log, &id.el()).and_then(|r| d.doc(&env.db.log, r)) {
                        Some(x) => out.doc("fullDocument", x),
                        None => out.raw(NULL, b"fullDocument", &[]),
                    }
                }
                None => out.raw(NULL, b"fullDocument", &[]),
            }
            out.push(0);
            let n = (out.len() - from) as u32;
            out[from..from + 4].copy_from_slice(&n.to_le_bytes());
            at = end + 1;
            start = at;
        }
        out.extend_from_slice(&docs[at..]);
        Ok(())
    }
}
/// Stages that a change stream may be followed by.
const AFTER: [&str; 9] = ["$match", "$project", "$addFields", "$replaceRoot", "$replaceWith", "$redact", "$set", "$unset", "$changeStreamSplitLargeEvent"];
/// Refuses a pipeline behind $changeStream that MongoDB refuses.
pub fn check_stages(pipeline: &El) -> Res<()> {
    let names: Vec<&[u8]> = pipeline.items().skip(1).filter_map(|s| s.items().next().map(|e| e.key)).collect();
    for (i, n) in names.iter().enumerate() {
        let n = String::from_utf8_lossy(n);
        if n == "$count" {
            return err(20, "$group is not permitted in a $changeStream pipeline"); // which it stands for
        }
        if !AFTER.contains(&&n[..]) {
            return err(20, format!("{n} is not permitted in a $changeStream pipeline"));
        }
        if n == "$changeStreamSplitLargeEvent" && i + 1 < names.len() {
            return err(7182802, "$changeStreamSplitLargeEvent must be the last stage in the pipeline");
        }
    }
    Ok(())
}
/// Cuts an event that is too large for one document between its fields, leaving out the first parts.
pub fn split(event: &[u8], skip: u32) -> Res<Vec<Vec<u8>>> {
    let Some(token) = Token::of(event) else { return err(280, "the event has no resume token") };
    let mut parts: Vec<Vec<El>> = vec![vec![]];
    let mut size = 0;
    let mut all: Vec<El> = iter(event).filter(|e| e.key != b"_id").collect();
    all.sort_by_key(|e| (e.key.len() + e.v.len(), e.key)); // small fields first, as MongoDB does
    for e in all {
        let n = e.key.len() + e.v.len() + 2;
        if size + n > crate::store::MAX_DOC - 512 && !parts.last().unwrap().is_empty() {
            parts.push(vec![]);
            size = 0;
        }
        size += n;
        parts.last_mut().unwrap().push(e);
    }
    let of = parts.len();
    let make = |(i, p): (usize, &Vec<El>)| {
        oplog::doc(|o| {
            Token { fragment: i as u32 + 1, ..token }.put("_id", o);
            let d = o.begin_el(DOC, b"splitEvent");
            o.i32("fragment", i as i32 + 1);
            o.i32("of", of as i32);
            o.end(d);
            p.iter().for_each(|e| o.el(e));
        })
    };
    Ok(parts.iter().enumerate().skip(skip as usize).map(make).collect())
}
fn no_image<T>(field: &str, what: &str, ns: &str, id: &El) -> Res<T> {
    err(47, format!("Change stream was configured to require a {what} for all update, delete and replace events ({field}), but the {what} was not found for event on {ns} with _id {}", crate::expr::json(id)))
}
fn o_session(o: &mut Vec<u8>, s: &SessionPart) {
    let mut x = vec![];
    let d = x.begin();
    put_session(&mut x, s);
    x.end(d);
    let e: Vec<El> = iter(&x).collect();
    e.iter().rev().for_each(|e| o.el(e));
}
fn head(o: &mut Vec<u8>, t: &Token, name: &str, ts: u64, wall: i64, uuid: Option<&[u8; 16]>) {
    t.put("_id", o);
    o.str("operationType", name);
    o.raw(TS, b"clusterTime", &ts.to_le_bytes());
    if let Some(u) = uuid {
        oplog::uuid(o, "collectionUUID", u);
    }
    o.date("wallTime", wall);
}
fn put_ns(o: &mut Vec<u8>, key: &str, p: &Place) {
    let d = o.begin_el(DOC, key.as_bytes());
    o.str("db", p.db);
    if let Some(c) = p.coll {
        o.str("coll", c);
    }
    o.end(d);
}
/// What only streams with showExpandedEvents are told about a command.
fn expand(name: &str, cmd: &[u8], o2: &[u8], to: Option<&Place>, o: &mut Vec<u8>) {
    let rest = |o: &mut Vec<u8>| iter(cmd).skip(1).for_each(|e| o.el(&e));
    match name {
        "create" => {
            let d = o.begin_el(DOC, b"operationDescription");
            rest(o);
            o.end(d);
            o.str(
                "nsType",
                if get(cmd, b"viewOn").is_some() {
                    "view"
                } else if get(cmd, b"timeseries").is_some() {
                    "timeseries"
                } else {
                    "collection"
                },
            );
        }
        "createIndexes" | "dropIndexes" => {
            let d = o.begin_el(DOC, b"operationDescription");
            let a = o.begin_el(ARRAY, b"indexes");
            let x = o.begin_el(DOC, b"0");
            if name == "dropIndexes" {
                iter(o2).for_each(|e| o.el(&e))
            } else {
                rest(o)
            }
            o.end(x);
            o.end(a);
            o.end(d);
        }
        "modify" => {
            let d = o.begin_el(DOC, b"operationDescription");
            rest(o);
            o.end(d);
            if get(cmd, b"viewOn").is_some() {
                return;
            }
            let d = o.begin_el(DOC, b"stateBeforeChange");
            for e in iter(o2) {
                let k = e.key.strip_suffix(b"_old").unwrap_or(e.key);
                o.raw(e.t, k, e.v);
            }
            o.end(d);
        }
        "rename" => {
            let d = o.begin_el(DOC, b"operationDescription");
            to.iter().for_each(|t| put_ns(o, "to", t));
            iter(cmd).filter(|e| e.key == b"dropTarget" && e.t == BIN).for_each(|e| o.el(&e));
            o.end(d);
        }
        _ => {}
    }
}

/// One step of a path: a field, or an element of an array.
#[derive(Clone)]
enum Step1 {
    Field(Vec<u8>),
    At(i32),
}
#[derive(Default)]
struct Changes {
    set: Vec<(Vec<Step1>, u8, Vec<u8>)>,
    gone: Vec<Vec<Step1>>,
    cut: Vec<(Vec<Step1>, i32)>,
}
impl Changes {
    fn take(&mut self, diff: &[u8], at: &mut Vec<Step1>) {
        if get(diff, b"a").is_some_and(|e| e.t == BOOL && e.truthy()) {
            for e in iter(diff) {
                match (e.key.first(), e.key) {
                    (_, b"a") => {}
                    (_, b"l") => self.cut.push((at.clone(), e.as_i64().unwrap_or(0) as i32)),
                    (Some(k), key) => {
                        let i = std::str::from_utf8(&key[1..]).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
                        at.push(Step1::At(i));
                        if *k == b's' {
                            self.take(e.v, at)
                        } else {
                            self.set.push((at.clone(), e.t, e.v.to_vec()))
                        }
                        at.pop();
                    }
                    _ => {}
                }
            }
            return;
        }
        for e in iter(diff) {
            match e.key.first() {
                Some(b'd') if e.key.len() == 1 => {
                    for x in iter(e.v) {
                        self.gone.push([&at[..], &[Step1::Field(x.key.to_vec())]].concat());
                    }
                }
                Some(b'u' | b'i') if e.key.len() == 1 => {
                    for x in iter(e.v) {
                        self.set.push(([&at[..], &[Step1::Field(x.key.to_vec())]].concat(), x.t, x.v.to_vec()));
                    }
                }
                Some(b's') => {
                    at.push(Step1::Field(e.key[1..].to_vec()));
                    self.take(e.v, at);
                    at.pop();
                }
                _ => {}
            }
        }
    }
}
fn joined(p: &[Step1]) -> Vec<u8> {
    let each: Vec<Vec<u8>> = p
        .iter()
        .map(|s| {
            if let Step1::Field(f) = s {
                f.clone()
            } else if let Step1::At(i) = s {
                i.to_string().into_bytes()
            } else {
                vec![]
            }
        })
        .collect();
    each.join(&b'.')
}
/// The updateDescription of an event.
fn describe(diff: &[u8], expanded: bool, o: &mut Vec<u8>) {
    let mut c = Changes::default();
    c.take(diff, &mut vec![]);
    let d = o.begin_el(DOC, b"updateDescription");
    let x = o.begin_el(DOC, b"updatedFields");
    c.set.iter().for_each(|(p, t, v)| o.raw(*t, &joined(p), v));
    o.end(x);
    let x = o.begin_el(ARRAY, b"removedFields");
    c.gone.iter().enumerate().for_each(|(i, p)| {
        let p = joined(p);
        o.raw(STR, &idx(i), &[&(p.len() as u32 + 1).to_le_bytes()[..], &p, &[0]].concat());
    });
    o.end(x);
    let x = o.begin_el(ARRAY, b"truncatedArrays");
    for (i, (p, n)) in c.cut.iter().enumerate() {
        let y = o.begin_el(DOC, &idx(i));
        o.str("field", &String::from_utf8_lossy(&joined(p)));
        o.i32("newSize", *n);
        o.end(y);
    }
    o.end(x);
    if expanded {
        // paths that could be read in another way: a name that looks like a number or has a dot in it
        let x = o.begin_el(DOC, b"disambiguatedPaths");
        for p in c.set.iter().map(|s| &s.0).chain(&c.gone).chain(c.cut.iter().map(|c| &c.0)) {
            let odd = |(i, s): (usize, &Step1)| matches!(s, Step1::Field(f) if f.contains(&b'.') || i > 0 && !f.is_empty() && f.iter().all(u8::is_ascii_digit) && (f.len() == 1 || f[0] != b'0'));
            if !p.iter().enumerate().any(odd) {
                continue;
            }
            let a = o.begin_el(ARRAY, &joined(p));
            for (i, s) in p.iter().enumerate() {
                match s {
                    Step1::Field(f) => o.str(std::str::from_utf8(&idx(i)).unwrap(), &String::from_utf8_lossy(f)),
                    Step1::At(n) => o.i32(std::str::from_utf8(&idx(i)).unwrap(), *n),
                }
            }
            o.end(a);
        }
        o.end(x);
    }
    o.end(d);
}

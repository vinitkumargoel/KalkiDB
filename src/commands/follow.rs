//! Reading the log as others follow it: the entries of `local.oplog.rs`, and the events of change streams. Neither is
//! stored. Both are made from the log's records when someone asks, so a server nobody follows does no work for them.
use crate::pipeline::{env::Env, feed::{Fed, Feed}, stage::Stage};
use crate::types::bson::*;
use crate::base::err::*;
use crate::storage::log::{Log, NOTE, Rec};
use crate::storage::oplog::{self, *};
use crate::language::query::M;
use crate::storage::store::{Db, Named};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
mod asked;
mod describe;
mod entry;
pub use asked::{Asked, check_stages};
pub use entry::Oplog;
pub use crate::pipeline::token::Token;
use describe::{describe, expand, head, no_image, o_session, put_ns};

const BAD_TOKEN: i32 = 260;
/// The log has moved past a reader that is open.
fn overtaken<T>() -> Res<T> {
    err(CAPPED_POSITION_LOST, "Error in $cursor stage :: caused by :: CollectionScan died due to position in capped collection being deleted.")
}
/// How much is made ready at once: records, and bytes of documents.
const AHEAD: usize = 256;
const AHEAD_BYTES: usize = 1 << 20;
/// A stream begins with so many, and takes more each time: the stages behind it may need long for each, and nothing is answered meanwhile.
const FIRST: usize = 16;
/// Not one command of a record but whatever it holds.
const ALL: u32 = u32::MAX;

/// A place in the log. It moves over whole groups only: a transaction whose end has not been written yet is not there.
pub struct Reader {
    at: (u64, u64),
    /// Groups that end at this optime or before are passed over.
    after: u64,
    /// It is in a group whose beginning has been deleted, which is passed over as well.
    half: bool,
    names: Names,
}
/// Collections by id, as they were called at the place read now.
#[derive(Default)]
pub struct Names {
    of: HashMap<u32, Arc<Named>>,
}
/// Names remembered, about.
const NAMES: usize = 1000;
impl Names {
    /// A collection as it was called at an optime.
    pub fn name(&mut self, db: &Db, id: u32, ts: u64) -> Option<Arc<Named>> {
        // other changes of the catalog make no difference to it
        if let Some(n) = self.of.get(&id).filter(|n| n.holds(ts)) {
            return Some(n.clone());
        }
        self.of.remove(&id);
        let (n, still) = db.named(id, ts)?;
        if still {
            if self.of.len() >= NAMES {
                self.of.clear();
            }
            self.of.insert(id, n.clone());
        }
        Some(n)
    }
}
/// Whose document it is goes into the server's log only: who reads here need not have the right to know.
fn hurt_at<T>(off: u64) -> Res<T> {
    let seg = crate::storage::log::SEG;
    err(DAMAGED, format!("data file {:05}.seg is damaged at byte {}, so what happened there can't be told. The server's log says more", off / seg, off % seg))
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
        let mut r = Reader { at: db.log.seek(ts), after: ts, half: false, names: Names::default() };
        let (seq, before) = db.log.floor();
        if r.at.0 <= seq {
            if before > ts {
                return err(CHANGE_STREAM_HISTORY_LOST, "Resume of change stream was not possible, as the resume point may no longer be in the oplog.");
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
        Reader { at: db.log.first_of(seq), after: before, half: db.log.starts_inside(seq), names: Names::default() }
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
        let still = log.reading.read().unwrap();
        let mut at = self.at;
        let mut group: Vec<At> = vec![];
        let mut bad = None;
        // One that is damaged may be from before what is asked for. Times only go up in the log, so the next good one tells.
        // So does its own time, if that fits between those of the good ones around it.
        let (mut doubt, mut past): (Vec<(u64, Option<u64>)>, bool) = (vec![], false);
        let (mut before, after) = (0, self.after);
        let early = |(_, own): &(u64, Option<u64>), before: u64, next: u64| own.is_some_and(|t| (before.max(1)..=next.min(after)).contains(&t));
        let there = log.walk(&mut at, &mut |off, r| {
            // (who reads the log tells others of it, or makes copies)
            if !log.intact(off) {
                if !past {
                    let own = r.stamp().filter(|s| s.flags & oplog::TXN == 0 && !r.part).map(|s| s.ts);
                    doubt.push((off, own));
                    return true;
                }
                bad = Some(off);
                return false;
            }
            if let Some(s) = r.stamp() {
                if s.ts == self.after + 1 && s.flags & oplog::TXN == 0 && !r.part && group.is_empty() {
                    // (this one is the first that is asked for, and of no group: what was before it is from before)
                    doubt.clear();
                }
                past |= s.ts > self.after;
                if past && let Some(d) = doubt.iter().find(|d| !early(d, before, s.ts)) {
                    bad = Some(d.0);
                    return false;
                }
                doubt.clear();
                before = s.ts;
            }
            let seq = log.info(off).seq.load(Acquire);
            let next = (seq, off % crate::storage::log::SEG + r.size);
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
        drop(still);
        if let Some(off) = bad.or(doubt.iter().find(|d| log.last().ts > self.after && !early(d, before, u64::MAX)).map(|d| d.0)) {
            db.found_hurt(off);
            return hurt_at(off);
        }
        if !there { overtaken() } else { Ok(()) }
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
pub fn pace(cx: &mut crate::commands::cmd::Cx, _: &mut Vec<u8>) -> Res<()> {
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
        && cx.srv.db.committed() <= ts
        && let Some(e) = cx.later(Duration::from_millis(wait as u64))
    {
        return Err(e);
    }
    r
}
/// Writes something behind that time, if nobody else has. An event of this shard may have the very same time, and only a
/// later record tells that no other follows.
fn pass(srv: &crate::commands::cmd::Server, ts: u64) -> Res<()> {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    const EACH: Duration = Duration::from_millis(10);
    // one record is enough for all that is wanted in a short while
    let mut l = LAST.lock().unwrap();
    if ts < srv.db.log.last().ts {
        return Ok(());
    }
    if let Some(t) = l.map(|l| EACH.saturating_sub(l.elapsed())).filter(|t| !t.is_zero()) {
        crate::base::waits::pause(t);
    }
    crate::storage::txn::reach(&srv.db.log, ts, "_pace")?;
    if ts == srv.db.log.last().ts {
        srv.db.log.put(NOTE, 0, 0, &oplog::notice("noop write for change streams over several shards"))?;
    }
    *l = Some(Instant::now());
    Ok(())
}
#[derive(Clone, Copy, PartialEq)]
enum Full {
    Default,
    Lookup,
    Available,
    Required,
}
/// How far the log is known to have nothing about a place, for who has seen it up to an optime: where to go on, and what is seen then.
pub type Past = Arc<dyn Fn(&Db, &str, u64) -> Option<((u64, u64), u64)> + Send + Sync>;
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
    /// How many of them to look at next.
    step: usize,
    /// The optime of the last record looked at, and how many events there have been at it.
    count: (u64, u32),
    /// Up to here everything has been given or passed over.
    token: Token,
    ended: bool,
    at: u32,
    /// How far the router knows that this shard is.
    told: u64,
    /// What it is about, as `news` has it, and up to where the log has been read.
    scope: String,
    seen: u64,
    past: Past,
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
impl Stream {
    pub fn open(db: &Db, past: Past, dbname: &str, coll: Option<&str>, spec: &El) -> Res<Stream> {
        let Asked { all, full, same, before, expanded, system, raw, from, at, .. } = Asked::read(dbname, coll, spec)?;
        if !db.log.replicated() {
            return err(40573, "The $changeStream stage is only supported on replica sets");
        }
        if let Some(c) = coll
            && db.coll(&format!("{dbname}.{c}")).ok().flatten().is_some_and(|c| c.series)
        {
            return err(COMMAND_NOT_SUPPORTED, format!("Cannot run aggregation on timeseries with namespace {dbname}.{c}"));
        }
        // everything that happens from now on
        let start = from.unwrap_or_else(|| Token::before(db.log.last().ts + 1));
        let r = Reader::after(db, start.ts.saturating_sub(1))?;
        let db = if all { None } else { Some(dbname.into()) };
        let scope = if all { String::new() } else { coll.map_or(dbname.into(), |c| format!("{dbname}.{c}")) };
        Ok(Stream { r, db, coll: coll.map(Into::into), full, same, before, expanded, system, raw, filter: None, from: start, sought: start.event && !start.end && start.at == at, todo: VecDeque::new(), step: FIRST, count: (0, 0), token: start, ended: false, at, told: start.ts, scope, seen: 0, past })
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
            (None, _) if crate::storage::store::internal_db(p.db) => false,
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
                return self.unknown();
            }
            self.sought = false;
        }
        Ok(())
    }
    /// The event that it is to go on after is none of its own.
    fn unknown<T>(&self) -> Res<T> {
        err(CHANGE_STREAM_FATAL_ERROR, format!("cannot resume stream; the resume token was not found. {{_data: \"{}\", _typeBits: BinData(0, \"828000\")}}", self.from.hex()))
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
        if kind == HIDDEN {
            return Ok(());
        }
        let Some(n) = self.r.names.name(db, r.coll, r.stamp().unwrap().ts) else { return Ok(()) };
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
        if kind == DELETE && r.data.is_empty() {
            // it was damaged when it went, and nobody could say which one it was
            return err(DAMAGED, format!("a document of {} was deleted whose _id was damaged, so which one that was can't be told. Read the collection anew, and begin a new stream behind this", n.ns));
        }
        self.token = t;
        let images = flags & IMAGES != 0;
        let asked = images && (self.before != Full::Default || kind == UPDATE && matches!(self.full, Full::Available | Full::Required));
        let now = if asked { db.log.whole(r) } else { None };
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
        let id = get(r.doc(), b"_id").unwrap_or(El::MISSING);
        match p.key {
            Some(k) => out.doc("documentKey", k),
            None => out.doc("documentKey", &crate::storage::mvcc::only_id(&id)),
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
            match p.was(now.as_deref()).filter(|_| images) {
                Some(b) => out.doc("fullDocumentBeforeChange", &b),
                None if self.before == Full::Required => return if self.passed_over(out, d) { Ok(()) } else { no_image("fullDocumentBeforeChange", "pre-image", &n.ns, &id) },
                None => out.raw(NULL, b"fullDocumentBeforeChange", &[]),
            }
        }
        if kind == UPDATE {
            match (self.full, &now) {
                (Full::Default, _) => {}
                (Full::Lookup, _) => looks.push(Look { end: out.len(), ns: n.ns.clone(), id: V::new(id.t, id.v), uuid: self.same.then_some(n.uuid) }),
                (_, Some(d)) => out.doc("fullDocument", d),
                (Full::Available, _) => out.raw(NULL, b"fullDocument", &[]),
                (Full::Required, _) => return if self.passed_over(out, d) { Ok(()) } else { no_image("fullDocument", "post-image", &n.ns, &id) },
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
        let uuid = get(c, b"ui").filter(|_| !view).and_then(|u| uuid_in(&u));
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
            head(out, &t, name, ts, wall, uuid.as_ref().filter(|_| self.expanded));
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
impl Stream {
    /// Makes the events of the next records, and notes in `took` which these were.
    fn give(&mut self, env: &mut Env, some: usize, out: &mut Vec<u8>, took: &mut Vec<(At, u64, i64, u32)>) -> Res<()> {
        let start = out.len();
        let mut looks: Vec<Look> = vec![];
        {
            let log = &env.db.log;
            let _still = log.reading.read().unwrap();
            for _ in 0..some {
                if out.len() - start > AHEAD_BYTES || self.ended {
                    break;
                }
                let Some((a, ts, wall, which)) = self.todo.pop_front() else { break };
                took.push((a, ts, wall, which));
                if self.sought && ts > self.from.ts {
                    if self.count.0 != self.from.ts || self.count.1 < self.from.n {
                        return self.unknown(); // there were fewer at that time
                    }
                    self.sought = false;
                }
                if log.info(a.off).seq.load(Acquire) != a.seq {
                    return overtaken();
                }
                // (it may have been damaged since it was read: what a stream says is written down elsewhere)
                if !log.intact(a.off) {
                    env.db.found_hurt(a.off);
                    return hurt_at(a.off);
                }
                self.record(env.db, &log.rec(a.off), (ts, wall, which), out, &mut looks)?;
            }
        }
        if !looks.is_empty() {
            self.look_up(env, out, looks)?;
        }
        Ok(())
    }
}
impl Feed for Stream {
    fn fill(&mut self, env: &mut Env, out: &mut Vec<u8>) -> Res<Fed> {
        if self.ended {
            return Ok(Fed::End);
        }
        let upto = env.db.committed();
        if self.todo.is_empty() {
            // what is known to be about other places need not be read again for each stream
            if self.seen > 0
                && !self.sought
                && let Some((at, seen)) = (self.past)(env.db, &self.scope, self.seen)
            {
                self.r.skip(at, seen);
                self.seen = seen;
            }
            let todo = &mut self.todo;
            let r = self.r.read(env.db, upto, &mut |log, group| {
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
            });
            // (what comes before it is good, and then this comes again)
            if !self.todo.is_empty() {
                r.or_else(|e| if e.code == DAMAGED { Ok(()) } else { Err(e) })?;
            } else {
                r?;
            }
        }
        if self.todo.is_empty() {
            self.seen = self.seen.max(upto);
            if upto >= self.token.ts && upto >= self.count.0 && !(self.token.event && upto == self.token.ts) {
                // nothing up to there concerns this stream
                self.token = self.token.max(Token::before(upto + 1));
            }
            return Ok(Fed::Dry);
        }
        let (start, had) = (out.len(), (self.count, self.token, self.sought, self.ended));
        let some = self.step;
        self.step = (2 * some).min(AHEAD);
        let mut took = vec![];
        if let Err(e) = self.give(env, some, out, &mut took) {
            // Those in front of the one that it was come first, one by one. It is there again for the next time
            let n = took.len();
            took.into_iter().rev().for_each(|x| self.todo.push_front(x));
            out.truncate(start);
            (self.count, self.token, self.sought, self.ended) = had;
            self.step = 1;
            return if n > 1 { Ok(Fed::More) } else { Err(e) };
        }
        if self.todo.is_empty() && self.seen > 0 {
            self.seen = self.seen.max(self.count.0);
        }
        // who has to stop here, with nothing to give, goes on from here
        let next = self.todo.front().map_or(self.count.0 + 1, |t| t.1);
        if !self.sought && !self.ended && next > self.token.past() {
            self.token = self.token.max(Token::before(next));
        }
        Ok(if self.ended { Fed::End } else { Fed::More })
    }
    fn want(&mut self, n: usize) {
        // (it begins with few and finds out by itself how many are good at once)
        self.step = self.step.min(n.max(FIRST));
    }
    fn slow(&mut self) {
        // (it has just been doubled)
        self.step = (self.step / 4).max(1);
    }
    fn rest(&mut self) {
        if self.todo.capacity() > 2 * self.todo.len() {
            self.todo.shrink_to_fit();
        }
    }
    fn holds(&self) -> usize {
        size_of::<Stream>() + self.todo.capacity() * size_of::<(At, u64, i64, u32)>()
    }
    fn waits(&self) -> bool {
        true
    }
    fn token(&self) -> Option<Token> {
        Some(self.token)
    }
    fn ended(&self) -> bool {
        self.ended
    }
    fn splits(&self) -> bool {
        self.at > 0 // the router does, which has the whole pipeline
    }
    /// What it waits for once it has given everything. None: any news, as a router may want to know how far this shard is.
    fn watches(&self) -> Option<(&str, u64)> {
        (self.at == 0 && !self.ended && self.todo.is_empty() && self.seen > 0).then_some((&self.scope[..], self.seen))
    }
    /// Must a router hear that this shard is past the time it asked about, though there is no event?
    fn tells(&mut self, sent: bool) -> bool {
        let yes = self.at > 0 && self.told <= WANTED.load(SeqCst) && self.token.ts > self.told;
        if yes || sent {
            self.told = self.token.ts;
        }
        yes
    }
}

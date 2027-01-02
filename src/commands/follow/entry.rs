//! The oplog as entries that can be read and queried, made from the records of the log.
use crate::types::bson::doc;
use crate::pipeline::{env::Env, feed::{Fed, Feed}};
use crate::types::bson::*;
use crate::base::err::*;
use crate::storage::log::{Log, NOTE, Rec};
use crate::storage::oplog::{self, *};
use crate::storage::store::{Db, Named};
use std::collections::VecDeque;
use super::{AHEAD, AHEAD_BYTES, At, Names, Reader};

// ---- the oplog ----

pub(super) fn put_session(o: &mut Vec<u8>, s: &SessionPart) {
    oplog::lsid(o, "lsid", s);
    o.i64("txnNumber", oplog::part_number(s));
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
        && let Some(id) = get(r.doc(), b"_id")
    {
        o.doc("o2", &crate::storage::mvcc::only_id(&id));
    }
}
/// The commands of a transaction, each with the number of its writes that came before.
type Late = VecDeque<(usize, Vec<u8>)>;

/// What the records of one optime say.
#[derive(Default)]
struct Said {
    ops: Vec<Vec<u8>>,
    session: Option<SessionPart>,
    /// The number of the last statement.
    stmt: Option<i32>,
}
/// The op of a note, if it has one. Its commands go to `late`.
fn note(r: &Rec, late: &mut Late) -> Option<Vec<u8>> {
    let quiet = opt_bool(r.data, "quiet", false);
    for c in get(r.data, b"cmds").iter().flat_map(|c| c.items()) {
        let d = doc(|o| {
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
    get(r.data, b"n").map(|n| {
        doc(|o| {
            o.str("op", "n");
            o.str("ns", "");
            o.raw(DOC, b"o", n.v);
        })
    })
}
/// Reads the records of one optime. `writes`: those of the transaction so far.
fn said(db: &Db, names: &mut Names, part: &[Rec], late: &mut Late, writes: &mut usize) -> Said {
    let mut all = Said::default();
    for r in part {
        let s = r.stamp().unwrap();
        let f = s.flags;
        let p = oplog::parts(f, r.extras());
        all.session = all.session.or(p.session.copied());
        if f as u8 == HIDDEN {
            continue;
        }
        if r.kind == NOTE {
            all.ops.extend(note(r, late));
            if f & TXN == 0 {
                all.ops.extend(late.drain(..).map(|x| x.1));
            }
            continue;
        }
        while let Some((_, d)) = late.pop_front_if(|x| x.0 <= *writes) {
            all.ops.push(d);
        }
        *writes += 1;
        let n = names.name(db, r.coll, s.ts);
        all.ops.push(doc(|o| {
            put_op(r, f, &p, n.as_deref(), o);
            if f & (MODIFY | STATEMENT) == MODIFY | STATEMENT && f as u8 != INSERT {
                o.str("needsRetryImage", if f & oplog::AFTER != 0 { "postImage" } else { "preImage" });
            }
            if let Some(i) = p.stmt.filter(|_| part.len() > 1 && f & TXN == 0) {
                o.i32("stmtId", i);
            }
        }));
        all.stmt = p.stmt;
    }
    all
}
/// Several ops in one entry, as the command applyOps. `partial`: more of the transaction follows; `count`: of all its records.
fn put_apply(ops: &[Vec<u8>], partial: bool, count: Option<usize>, o: &mut Vec<u8>) {
    o.str("op", "c");
    o.str("ns", "admin.$cmd");
    let x = o.begin_el(DOC, b"o");
    let a = o.begin_el(ARRAY, b"applyOps");
    ops.iter().enumerate().for_each(|(i, d)| o.raw(DOC, &idx(i), d));
    o.end(a);
    if partial {
        o.bool("partialTxn", true);
    } else if let Some(n) = count {
        o.i64("count", n as i64);
    }
    o.end(x);
}
/// The entries that a group of records makes: one for each optime.
fn entries(db: &Db, names: &mut Names, log: &Log, group: &[At], out: &mut Vec<Vec<u8>>) {
    let recs: Vec<Rec> = group.iter().map(|a| log.rec(a.off)).collect();
    let ts = |r: &Rec| r.stamp().unwrap().ts;
    // the entry before of the same transaction
    let mut prev = 0u64;
    let (mut late, mut writes) = (Late::new(), 0);
    for part in recs.chunk_by(|a, b| ts(a) == ts(b)) {
        let s = part.last().unwrap().stamp().unwrap();
        let Said { mut ops, session, stmt } = said(db, names, part, &mut late, &mut writes);
        let last = s.ts == ts(recs.last().unwrap());
        if last {
            ops.extend(late.drain(..).map(|x| x.1));
        }
        let txn = s.flags & TXN != 0;
        if ops.is_empty() && !txn {
            continue;
        }
        out.push(doc(|o| {
            if let Some(s) = &session {
                put_session(o, s);
            }
            if ops.len() == 1 && !txn {
                iter(&ops[0]).for_each(|e| o.el(&e));
                if let Some(i) = stmt.filter(|_| part.len() == 1) {
                    o.i32("stmtId", i);
                }
            } else {
                put_apply(&ops, txn && !last, (prev != 0).then_some(recs.len()), o);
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

/// A walk through the oplog.
pub struct Oplog {
    r: Reader,
    upto: u64,
    /// New entries are to follow for ever.
    tail: bool,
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
}
impl Feed for Oplog {
    fn fill(&mut self, env: &mut Env, out: &mut Vec<u8>) -> Res<Fed> {
        if let Some(v) = &mut self.back {
            let Some((from, to)) = v.pop() else { return Ok(Fed::End) };
            let mut r = if from <= env.db.log.floor().1 { Reader::oldest(env.db) } else { Reader::after(env.db, from)? };
            let docs = match r.some(env.db, to, usize::MAX) {
                // (what is newer than the damaged one comes first)
                Err(e) if e.code == DAMAGED && to - from > 1 => {
                    let middle = from + (to - from) / 2;
                    v.extend([(from, middle), (middle, to)]);
                    return Ok(Fed::More);
                }
                r => r?,
            };
            docs.iter().rev().for_each(|d| out.extend_from_slice(d));
            return Ok(if v.is_empty() { Fed::End } else { Fed::More });
        }
        let docs = self.r.some(env.db, self.upto, AHEAD)?;
        docs.iter().for_each(|d| out.extend_from_slice(d));
        Ok(match docs.is_empty() {
            false => Fed::More,
            true if self.tail => Fed::Dry,
            true => Fed::End,
        })
    }
    fn waits(&self) -> bool {
        self.tail
    }
}
impl Reader {
    /// The next entries, up to about `n` of them.
    fn some(&mut self, db: &Db, upto: u64, n: usize) -> Res<Vec<Vec<u8>>> {
        let mut docs = vec![];
        let mut names = std::mem::take(&mut self.names);
        let mut size = 0;
        self.read(db, upto, &mut |log, group| {
            let was = docs.len();
            entries(db, &mut names, log, group, &mut docs);
            size += docs[was..].iter().map(Vec::len).sum::<usize>();
            docs.len() < n && (size < AHEAD_BYTES || n == usize::MAX)
        })?;
        self.names = names;
        Ok(docs)
    }
}

//! What a replicated record says besides its document, and the oplog made from that. `local.oplog.rs` is not stored: its
//! entries are put together from the records of the log when someone reads them.
use crate::bson::*;
use crate::err::*;
use crate::log::{DEL, Log, NOTE, Rec};
use crate::store::Coll;
use std::cell::{Cell, RefCell};

// The low byte of a trailer's flags is the operation, as the letter the oplog uses.
pub const INSERT: u8 = b'i';
/// An update by operators, described by what it changed.
pub const UPDATE: u8 = b'u';
/// An update that gave the whole new document.
pub const REPLACE: u8 = b'r';
pub const DELETE: u8 = b'd';
pub const COMMAND: u8 = b'c';
pub const NOOP: u8 = b'n';
/// A change other members need but the oplog does not show, such as a capped collection letting go of old documents.
pub const HIDDEN: u8 = b'x';
// The optional parts of a trailer follow each other in this order.
/// Session id (16 bytes), hash of its user (32), transaction number (8).
pub const SESSION: u32 = 1 << 8;
/// Number of the statement in its retryable write (4).
pub const STATEMENT: u32 = 1 << 9;
/// What an update changed, as a document.
pub const DIFF: u32 = 1 << 10;
/// The document before the change.
pub const BEFORE: u32 = 1 << 11;
/// An insert that came from an upsert, and a change made by findAndModify: a repeated command must be answered the same way.
pub const UPSERT: u32 = 1 << 12;
pub const MODIFY: u32 = 1 << 13;
/// The change made by findAndModify answered with the document after it.
pub const AFTER: u32 = 1 << 15;
/// Part of a transaction.
pub const TXN: u32 = 1 << 14;

/// Session id, hash of its user, transaction number.
pub type SessionPart = [u8; 56];

/// A command as the oplog shows it: database, command, collection's uuid.
pub type Command = (String, Vec<u8>, Option<[u8; 16]>);

/// What the running command wants its next records to say.
#[derive(Default)]
struct Note {
    session: Option<SessionPart>,
    stmt: Option<i32>,
    /// Set with stmt when the record itself must tell a retry apart: UPSERT or MODIFY.
    marks: u32,
    replacement: bool,
    hidden: bool,
    update: bool,
    diff: Vec<u8>,
    before: Vec<u8>,
    /// Commands the next change of the catalog stands for.
    commands: Vec<Command>,
}
thread_local! {
    static NOW: RefCell<Note> = RefCell::default();
    /// The optime and flags of the last record this thread wrote.
    static LAST: Cell<(u64, u32)> = const { Cell::new((0, 0)) };
}
/// Forgets everything said about an earlier command.
pub fn begin(session: Option<SessionPart>) {
    NOW.set(Note { session, ..Default::default() });
}
/// The next writes belong to this statement of a retryable write.
pub fn statement(id: i32, marks: u32) {
    LAST.set((0, 0));
    NOW.with_borrow_mut(|n| (n.stmt, n.marks) = (Some(id), marks));
}
pub fn wrote(ts: u64, flags: u32) {
    LAST.set((ts, flags));
}
pub fn last() -> (u64, u32) {
    LAST.get()
}
pub fn marks(marks: u32) {
    NOW.with_borrow_mut(|n| n.marks = marks);
}
/// The next updates give whole documents (or not).
pub fn replacement(yes: bool) {
    NOW.with_borrow_mut(|n| n.replacement = yes);
}
pub fn hidden(yes: bool) {
    NOW.with_borrow_mut(|n| n.hidden = yes);
}
/// Describes the change about to be written.
pub fn describe(old: Option<&[u8]>, new: Option<&[u8]>, keep_old: bool) {
    NOW.with_borrow_mut(|n| {
        n.diff.clear();
        n.before.clear();
        n.update = old.is_some() && new.is_some();
        if let (Some(a), Some(b), false) = (old, new, n.replacement) {
            diff(a, b, &mut n.diff);
        }
        if let Some(a) = old.filter(|_| keep_old || n.marks & MODIFY != 0) {
            n.before.extend_from_slice(a);
        }
    });
}
pub fn command(db: &str, cmd: Vec<u8>, uuid: Option<[u8; 16]>) {
    NOW.with_borrow_mut(|n| n.commands.push((db.into(), cmd, uuid)));
}
pub fn commands() -> Vec<Command> {
    NOW.with_borrow_mut(|n| std::mem::take(&mut n.commands))
}
/// Hands the flags and optional parts for a record of this kind to f.
pub fn noted<T>(kind: u32, f: impl FnOnce(u32, &[u8]) -> T) -> T {
    NOW.with_borrow(|n| {
        let mut flags = match kind {
            DEL if n.hidden => HIDDEN,
            DEL => DELETE,
            NOTE => COMMAND,
            _ if !n.update => INSERT,
            _ if n.replacement => REPLACE,
            _ => UPDATE,
        } as u32;
        if n.session.is_none() && n.diff.is_empty() && n.before.is_empty() {
            return f(flags, &[]);
        }
        let mut b = Vec::with_capacity(64 + n.diff.len() + n.before.len());
        if let Some(s) = &n.session {
            flags |= SESSION;
            b.extend_from_slice(s);
            if let Some(i) = n.stmt {
                flags |= STATEMENT | n.marks;
                b.extend_from_slice(&i.to_le_bytes());
            }
        }
        for (bit, d) in [(DIFF, &n.diff), (BEFORE, &n.before)] {
            if !d.is_empty() {
                flags |= bit;
                b.extend_from_slice(d);
            }
        }
        f(flags, &b)
    })
}

/// The optional parts of a trailer, taken apart.
#[derive(Default, Clone, Copy)]
pub struct Parts<'a> {
    pub session: Option<&'a SessionPart>,
    pub stmt: Option<i32>,
    pub diff: Option<&'a [u8]>,
    pub before: Option<&'a [u8]>,
}
pub fn parts(flags: u32, mut p: &[u8]) -> Parts<'_> {
    let mut o = Parts::default();
    if flags & SESSION != 0
        && let Some((s, rest)) = p.split_first_chunk()
    {
        (o.session, p) = (Some(s), rest);
    }
    if flags & STATEMENT != 0
        && let Some((s, rest)) = p.split_first_chunk()
    {
        (o.stmt, p) = (Some(i32::from_le_bytes(*s)), rest);
    }
    let mut doc = |bit| {
        let n = if flags & bit != 0 && p.len() >= 5 { rd32(p) as usize } else { return None };
        let (d, rest) = p.split_at_checked(n)?;
        p = rest;
        Some(d)
    };
    o.diff = doc(DIFF);
    o.before = doc(BEFORE);
    o
}

// ---- what an update changed ----

/// The difference between two versions of a document in the oplog's own form: d (removed), u (changed), i (new) and s<field>
/// for a difference inside a field.
pub fn diff(old: &[u8], new: &[u8], o: &mut Vec<u8>) {
    let d = o.begin();
    let (mut gone, mut changed, mut made, mut inner) = (vec![], vec![], vec![], vec![]);
    // both versions mostly have the same fields in the same order
    let mut olds = iter(old);
    let mut ahead: Vec<El> = vec![];
    for n in iter(new) {
        let was = match ahead.iter().position(|e| e.key == n.key) {
            Some(i) => Some(ahead.swap_remove(i)),
            None => loop {
                match olds.next() {
                    Some(e) if e.key == n.key => break Some(e),
                    Some(e) => ahead.push(e),
                    None => break None,
                }
            },
        };
        match was {
            None => made.push(n),
            Some(w) if w.t == n.t && w.v == n.v => {}
            Some(w) if w.t == n.t && matches!(n.t, DOC | ARRAY) => {
                let mut b = vec![];
                if n.t == DOC { diff(w.v, n.v, &mut b) } else { diff_array(w.v, n.v, &mut b) }
                if b.len() < n.v.len() { inner.push((n.key, b)) } else { changed.push(n) }
            }
            Some(_) => changed.push(n),
        }
    }
    gone.extend(ahead);
    gone.extend(olds);
    if !gone.is_empty() {
        let x = o.begin_el(DOC, b"d");
        gone.iter().for_each(|e| o.raw(BOOL, e.key, &[0]));
        o.end(x);
    }
    for (k, list) in [("u", changed), ("i", made)] {
        if !list.is_empty() {
            let x = o.begin_el(DOC, k.as_bytes());
            list.iter().for_each(|e| o.el(e));
            o.end(x);
        }
    }
    inner.iter().for_each(|(k, b)| o.raw(DOC, &[b"s", *k].concat(), b));
    o.end(d);
}
/// The same for arrays: a: true, l (new length, when shorter), u<index> and s<index>.
fn diff_array(old: &[u8], new: &[u8], o: &mut Vec<u8>) {
    let d = o.begin();
    o.bool("a", true);
    let n = iter(new).count();
    if n < iter(old).count() {
        o.i32("l", n as i32);
    }
    let mut olds = iter(old);
    for (i, e) in iter(new).enumerate() {
        match olds.next() {
            Some(w) if w.t == e.t && w.v == e.v => {}
            Some(w) if w.t == e.t && matches!(e.t, DOC | ARRAY) => {
                let mut b = vec![];
                if e.t == DOC { diff(w.v, e.v, &mut b) } else { diff_array(w.v, e.v, &mut b) }
                if b.len() < e.v.len() { o.raw(DOC, &[b"s", &idx(i)[..]].concat(), &b) } else { o.raw(e.t, &[b"u", &idx(i)[..]].concat(), e.v) }
            }
            _ => o.raw(e.t, &[b"u", &idx(i)[..]].concat(), e.v),
        }
    }
    o.end(d);
}

// ---- changes to the catalog ----

pub fn doc(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    f(&mut o);
    o.end(d);
    o
}
pub fn uuid(o: &mut Vec<u8>, key: &str, u: &[u8; 16]) {
    o.raw(BIN, key.as_bytes(), &[&[16, 0, 0, 0, 4][..], u].concat());
}
pub fn created(c: &Coll) {
    let cmd = doc(|o| {
        o.str("create", c.name());
        if let Some((size, max)) = c.capped {
            o.bool("capped", true);
            o.int("size", size);
            if max > 0 {
                o.int("max", max);
            }
        }
        o.doc(
            "idIndex",
            &doc(|o| {
                o.i32("v", 2);
                o.doc("key", &crate::store::id_key());
                o.str("name", "_id_");
            }),
        );
    });
    command(c.db_name(), cmd, Some(c.uuid));
}
pub fn dropped(c: &Coll, count: usize) {
    let _ = count;
    command(c.db_name(), doc(|o| o.str("drop", c.name())), Some(c.uuid));
}
pub fn dropped_db(db: &str) {
    command(db, doc(|o| o.i32("dropDatabase", 1)), None);
}
pub fn renamed(c: &Coll, to: &str, over: Option<&Coll>) {
    let cmd = doc(|o| {
        o.str("renameCollection", &c.ns);
        o.str("to", to);
        match over {
            Some(old) => uuid(o, "dropTarget", &old.uuid),
            None => o.bool("dropTarget", false),
        }
        o.bool("stayTemp", false);
    });
    command(c.db_name(), cmd, Some(c.uuid));
}
/// The record of a change to the catalog: `cmds` for the oplog, and beside them the entries that changed.
pub fn catalog_note(cmds: &[Command], delta: &[u8]) -> Vec<u8> {
    doc(|o| {
        let a = o.begin_el(ARRAY, b"cmds");
        for (i, (db, cmd, u)) in cmds.iter().enumerate() {
            let d = o.begin_el(DOC, &idx(i));
            o.str("ns", &format!("{db}.$cmd"));
            if let Some(u) = u {
                uuid(o, "ui", u);
            }
            o.doc("o", cmd);
            o.end(d);
        }
        o.end(a);
        iter(delta).for_each(|e| o.el(&e));
    })
}
/// A record that changes nothing: it carries a message, and an optime.
pub fn notice(msg: &str) -> Vec<u8> {
    noop(&doc(|o| o.str("msg", msg)))
}
pub fn noop(d: &[u8]) -> Vec<u8> {
    doc(|o| o.doc("n", d))
}
pub fn indexed(c: &Coll, def: &[u8]) {
    let cmd = doc(|o| {
        o.str("createIndexes", c.name());
        iter(def).for_each(|e| o.el(&e));
    });
    command(c.db_name(), cmd, Some(c.uuid));
}
/// Finds the record with this optime.
pub fn find<T>(log: &Log, ts: u64, f: impl Fn(&Rec) -> Option<T>) -> Res<T> {
    let _still = log.reading.read().unwrap();
    let mut at = log.seek(ts - 1);
    let mut hit = None;
    log.walk(&mut at, &mut |_, r| match r.stamp() {
        Some(s) if s.ts == ts => {
            hit = f(r);
            false
        }
        Some(s) => s.ts < ts,
        None => true,
    });
    hit.map_or_else(|| err(217, "Incomplete history detected: the oplog no longer holds what an earlier run of this write did"), Ok)
}

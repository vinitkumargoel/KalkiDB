//! What a replicated record says besides its document, and the oplog made from that. `local.oplog.rs` is not stored: its
//! entries are put together from the records of the log when someone reads them.
use crate::types::bson::*;
use crate::base::err::*;
use crate::storage::log::{DEL, Edit, LEAST, Log, NOTE, Rec, splice};
use crate::storage::store::Coll;
use crate::language::query::Path;
use crate::language::update::{Adds, Touched, Update, seg_cmp};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::sync::Arc;

// The low byte of a trailer's flags is the operation, as the letter the oplog uses.
pub const INSERT: u8 = b'i';
/// An update by operators, described by what it changed.
pub const UPDATE: u8 = b'u';
/// An update that gave the whole new document.
pub const REPLACE: u8 = b'r';
pub const DELETE: u8 = b'd';
pub const COMMAND: u8 = b'c';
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
/// The record holds the document before the change, or is the one after it, for change streams.
pub const IMAGES: u32 = 1 << 16;
/// The shard key's fields and _id of a document in a sharded collection: of an update, what they were before.
pub const KEYED: u32 = 1 << 17;
/// How to take the change back: what others need to have the document as it was, if they have it as it is after the change. In place of
/// BEFORE where that is less.
pub const UNDO: u32 = 1 << 18;
/// Part of a transaction.
pub const TXN: u32 = 1 << 14;

/// Session id, hash of its user, transaction number.
pub type SessionPart = [u8; 56];
/// The session's key, then the number of its transaction or retryable write in little endian. It is stored like this.
pub fn session_part(key: &[u8; 48], num: i64) -> SessionPart {
    let mut p = [0; 56];
    p[..48].copy_from_slice(key);
    p[48..].copy_from_slice(&num.to_le_bytes());
    p
}
pub fn part_number(p: &SessionPart) -> i64 {
    rd64(&p[48..]) as i64
}

/// A command as the oplog shows it.
pub struct Command {
    db: String,
    cmd: Vec<u8>,
    /// The collection's uuid.
    uuid: Option<[u8; 16]>,
    /// What there was before.
    old: Option<Vec<u8>>,
    /// In a transaction: how many of its writes came earlier.
    at: usize,
}

/// What the running command wants its next records to say.
#[derive(Default)]
struct Note {
    session: Option<SessionPart>,
    stmt: Option<i32>,
    /// Set with stmt when the record itself must tell a retry apart: UPSERT or MODIFY.
    marks: u32,
    replacement: bool,
    /// The change came as a difference and stays one, however large it is.
    given: bool,
    /// The newest record gives a whole document.
    whole: bool,
    /// The paths an update by operators writes to.
    touched: Vec<Touched>,
    hidden: bool,
    update: bool,
    diff: Vec<u8>,
    before: Vec<u8>,
    undo: Vec<u8>,
    key: Vec<u8>,
    /// The collection the command is for, if it is sharded, and the fields of its shard key.
    sharded: Option<(String, Arc<[(Path, bool)]>)>,
    images: bool,
    /// Commands the next change of the catalog stands for.
    commands: Vec<Command>,
    at: usize,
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
/// Sets the marks of the next changes. Returns what they were.
pub fn marks(marks: u32) -> u32 {
    NOW.with_borrow_mut(|n| std::mem::replace(&mut n.marks, marks))
}
/// The next changes come from this update.
pub fn by(u: Option<&Update>) {
    NOW.with_borrow_mut(|n| (n.replacement, n.touched) = (matches!(u, Some(Update::Replace(..))), u.map_or(vec![], Update::touched)));
}
/// The next changes come from differences, as applyOps gets them.
pub fn given(yes: bool) {
    NOW.with_borrow_mut(|n| n.given = yes);
}
pub fn hidden(yes: bool) {
    NOW.with_borrow_mut(|n| n.hidden = yes);
}
/// The changes to come are to this collection, which has a shard key with these fields. None: to one without.
pub fn sharded(by: Option<(String, Arc<[(Path, bool)]>)>) {
    NOW.with_borrow_mut(|n| n.sharded = by);
}
/// What names a document in a sharded collection: the fields of the shard key, as far as it has them, and _id.
pub fn document_key(fields: &[(Path, bool)], d: &[u8]) -> Vec<u8> {
    doc(|o| {
        for (p, _) in fields {
            let mut at = El { t: DOC, key: b"", v: d };
            let there = p.s.split('.').all(|k| at.t == DOC && get(at.v, k.as_bytes()).map(|e| at = e).is_some());
            if there {
                o.raw(at.t, p.s.as_bytes(), at.v);
            }
        }
        if let Some(id) = get(d, b"_id").filter(|_| !fields.iter().any(|(p, _)| *p.s == *"_id")) {
            o.el(&id);
        }
    })
}
/// Describes the change about to be written. `images`: change streams may ask how the document was before and after it. `edits`: what
/// makes the new document of the old one, if that is little and records may say how to take it back.
pub fn describe(c: &Coll, old: Option<&[u8]>, new: Option<&[u8]>, images: bool, edits: &[Edit]) {
    NOW.with_borrow_mut(|n| {
        n.tell(c, old, new);
        n.keep(old, images, edits);
    });
}
impl Note {
    fn tell(&mut self, c: &Coll, old: Option<&[u8]>, new: Option<&[u8]>) {
        let n = self;
        n.key = match (&n.sharded, old.or(new)) {
            (Some((ns, fields)), Some(d)) if *ns == c.ns => document_key(fields, d),
            _ => vec![],
        };
        n.diff.clear();
        n.update = old.is_some() && new.is_some();
        n.whole = n.replacement;
        if let (Some(a), Some(b), false) = (old, new, n.replacement) {
            let on: Vec<&Touched> = n.touched.iter().collect();
            diff(a, b, (!on.is_empty()).then_some((&on[..], 0)), &mut n.diff);
            // a pipeline that gives the same document again counts as one that takes its _id away
            let size = if a == b { 19 } else { n.diff.len() };
            if on.is_empty() && !n.given && size + 15 >= b.len() {
                // a pipeline's change that takes more room than the document, by MongoDB's count
                n.whole = true;
                n.diff.clear();
            }
        }
    }
    /// Notes how the document was before, if someone may ask for it: a change stream, or a findAndModify that is repeated.
    fn keep(&mut self, old: Option<&[u8]>, images: bool, edits: &[Edit]) {
        self.before.clear();
        self.undo.clear();
        self.images = images;
        match old.filter(|_| images || self.marks & MODIFY != 0) {
            Some(a) if edits.is_empty() => self.before.extend_from_slice(a),
            Some(a) => self.undo = splice::undo(a, edits),
            None => {}
        }
    }
}
/// What makes the new document of the old one, if that is little, and records of this collection's changes may tell only that.
pub fn edits(log: &Log, c: &Coll, old: &[u8], new: &[u8]) -> Vec<Edit> {
    if old.len() < LEAST || new.len() < LEAST || c.local() || !log.small() {
        return vec![];
    }
    // a replacement is written whole: then only the document before it may be told that way
    if NOW.with_borrow(|n| (n.replacement || n.hidden) && n.marks & MODIFY == 0) && !c.images() {
        return vec![];
    }
    splice::between(old, new, new.len() / 4).unwrap_or_default()
}
/// describe() for a few fields of a large document, without a look at the rest of it. False: something else is to be said, too.
pub fn describe_few(log: &Log, c: &Coll, old: &[u8], u: &Update, edits: &[Edit]) -> bool {
    let (images, undo) = (c.images(), log.undo());
    if NOW.with_borrow(|n| n.replacement || n.hidden || n.sharded.is_some() || !undo && (images || n.marks & MODIFY != 0)) {
        return false;
    }
    let touched = u.touched();
    let was = doc(|o| iter(old).filter(|e| e.key == b"_id" || touched.iter().any(|t| *t.0[0] == *e.key)).for_each(|e| o.el(&e)));
    let Ok((new, _)) = u.apply(&was, &crate::language::query::M::True, false) else { return false };
    NOW.with_borrow_mut(|n| {
        n.tell(c, Some(&was), Some(&new));
        if cfg!(feature = "tiny-segments") {
            // for tests: a look at all of it says the same
            let few = std::mem::take(&mut n.diff);
            let whole = u.apply(old, &crate::language::query::M::True, false).ok().map(|n| n.0);
            n.tell(c, Some(old), whole.as_deref());
            assert_eq!(few, n.diff, "{:?}", crate::types::show::json(&El { t: DOC, key: b"", v: &was }));
            n.tell(c, Some(&was), Some(&new));
        }
        n.keep(Some(old), images, edits);
    });
    brief()
}
fn command(db: &str, cmd: Vec<u8>, uuid: Option<[u8; 16]>, old: Option<Vec<u8>>) {
    NOW.with_borrow_mut(|n| n.commands.push(Command { db: db.into(), cmd, uuid, old, at: n.at }));
}
/// The next commands followed this many writes of their transaction.
pub fn after_writes(n: usize) {
    NOW.with_borrow_mut(|x| x.at = n);
}
/// A command about one collection: {name: collection, ...}.
fn about(c: &Coll, name: &str, old: Option<Vec<u8>>, rest: impl FnOnce(&mut Vec<u8>)) {
    if c.local() {
        return;
    }
    let cmd = doc(|o| {
        o.str(name, c.name());
        rest(o);
    });
    command(c.db_name(), cmd, Some(c.uuid), old);
}
pub fn commands() -> Vec<Command> {
    NOW.with_borrow_mut(|n| std::mem::take(&mut n.commands))
}
/// Does what will be said of the next change leave open how the whole document is before or after it, or say how to find that out? Then
/// the record need not have it.
pub fn brief() -> bool {
    NOW.with_borrow(|n| n.update && !n.whole && !n.hidden && !n.diff.is_empty() && n.before.is_empty() && n.key.is_empty())
}
/// Hands the flags and optional parts for a record of this kind to f.
pub fn noted<T>(kind: u32, f: impl FnOnce(u32, &[u8]) -> T) -> T {
    NOW.with_borrow(|n| {
        let mut flags = match kind {
            NOTE => COMMAND,
            _ if n.hidden => HIDDEN,
            DEL => DELETE,
            _ if !n.update => INSERT,
            _ if n.whole => REPLACE,
            _ => UPDATE,
        } as u32;
        if n.images && kind != NOTE {
            flags |= IMAGES;
        }
        if n.session.is_none() && [&n.diff, &n.before, &n.key, &n.undo].iter().all(|d| d.is_empty()) {
            return f(flags, &[]);
        }
        let mut b = Vec::with_capacity(64 + n.diff.len() + n.before.len() + n.key.len() + n.undo.len());
        if let Some(s) = &n.session {
            flags |= SESSION;
            b.extend_from_slice(s);
            if let Some(i) = n.stmt {
                flags |= STATEMENT | n.marks;
                b.extend_from_slice(&i.to_le_bytes());
            }
        }
        for (bit, d) in [(DIFF, &n.diff), (BEFORE, &n.before), (KEYED, &n.key), (UNDO, &n.undo)] {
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
    before: Option<&'a [u8]>,
    pub key: Option<&'a [u8]>,
    undo: Option<&'a [u8]>,
}
impl<'a> Parts<'a> {
    /// The document before the change, given how it is after it.
    pub fn was(&self, now: Option<&[u8]>) -> Option<Cow<'a, [u8]>> {
        match (self.before, self.undo) {
            (Some(b), _) => Some(b.into()),
            (_, Some(u)) => splice::undone(now?, u).map(Into::into),
            _ => None,
        }
    }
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
    o.key = doc(KEYED);
    o.undo = doc(UNDO);
    o
}

// ---- what an update changed ----

/// Which of the paths written to lead through here, and how deep this is. None: compare everything.
type On<'a> = Option<(&'a [&'a Touched], usize)>;
/// What an update did to one field that is not as before.
enum How {
    /// It gave a new value.
    Whole,
    /// It changed something inside.
    Inside(Vec<u8>),
}
fn how(w: &El, n: &El, on: On) -> How {
    if w.t != n.t || !matches!(n.t, DOC | ARRAY) {
        return How::Whole;
    }
    let mut b = vec![];
    let Some((list, d)) = on else {
        if n.t == DOC {
            diff(w.v, n.v, None, &mut b)
        } else {
            diff_array(w.v, n.v, None, &mut b)
        }
        return if b.len() < n.v.len() { How::Inside(b) } else { How::Whole };
    };
    let part: Vec<&Touched> = list.iter().filter(|t| t.0.get(d).is_some_and(|s| **s == *n.key || s.first() == Some(&b'$') && n.key.iter().all(u8::is_ascii_digit))).copied().collect();
    if let Some(t) = part.iter().find(|t| t.0.len() == d + 1) {
        // elements added at the end are told one by one, but not when $push adds the first ones, or was told this very place
        let end = match t.1 {
            Adds::No => false,
            Adds::Set => true,
            Adds::Push(at) => !is_empty(w.v) && at.is_none_or(|p| p > iter(w.v).count() as i64),
        };
        let grown = end && n.t == ARRAY && n.v[4..].starts_with(&w.v[4..w.v.len() - 1]);
        if !grown {
            return How::Whole;
        }
        diff_array(w.v, n.v, None, &mut b);
        return How::Inside(b);
    }
    // several elements that one path changed are told as the whole array
    if n.t == ARRAY && part.iter().any(|t| t.0[d + 1].starts_with(b"$")) && iter(w.v).zip(iter(n.v)).filter(|(a, b)| a.t != b.t || a.v != b.v).nth(1).is_some() {
        return How::Whole;
    }
    if n.t == DOC {
        diff(w.v, n.v, Some((&part, d + 1)), &mut b)
    } else {
        diff_array(w.v, n.v, Some((&part, d + 1)), &mut b)
    }
    How::Inside(b)
}
/// The difference between two versions of a document in the oplog's own form: d (removed), u (changed), i (new) and s<field>
/// for a difference inside a field.
pub fn diff(old: &[u8], new: &[u8], on: On, o: &mut Vec<u8>) {
    let (mut gone, mut changed, mut made, mut inner) = (vec![], vec![], vec![], vec![]);
    if on.is_none() {
        // as MongoDB does it: a field that isn't where it was, compared with its neighbours, counts as removed and made again
        let mut news = iter(new).peekable();
        let mut rest = vec![];
        for w in iter(old) {
            if news.peek().is_none() {
                rest.push(w);
                continue;
            }
            match news.next_if(|n| n.key == w.key) {
                Some(n) if w.t == n.t && w.v == n.v => {}
                Some(n) => match how(&w, &n, on) {
                    How::Inside(b) => inner.push((n.key, b)),
                    How::Whole => changed.push(n),
                },
                None => gone.push(w),
            }
        }
        made.extend(news);
        // what is missing behind the last field that stayed comes first, and the others by name
        gone.sort_by(|a, b| a.key.cmp(b.key));
        rest.append(&mut gone);
        gone = rest;
        if !gone.is_empty() {
            let back: std::collections::HashSet<&[u8]> = made.iter().map(|n| n.key).collect();
            gone.retain(|w| !back.contains(w.key));
        }
        return put(gone, changed, made, inner, o);
    }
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
            Some(w) => match how(&w, &n, on) {
                How::Inside(b) => inner.push((n.key, b)),
                How::Whole => changed.push(n),
            },
        }
    }
    // operators go through their paths in order
    inner.sort_by(|a, b| seg_cmp(a.0, b.0));
    changed.sort_by(|a, b| seg_cmp(a.key, b.key));
    gone.extend(ahead);
    gone.extend(olds);
    gone.sort_by(|a, b| seg_cmp(a.key, b.key));
    put(gone, changed, made, inner, o)
}
fn put(gone: Vec<El>, changed: Vec<El>, made: Vec<El>, inner: Vec<(&[u8], Vec<u8>)>, o: &mut Vec<u8>) {
    let d = o.begin();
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
fn diff_array(old: &[u8], new: &[u8], on: On, o: &mut Vec<u8>) {
    let d = o.begin();
    o.bool("a", true);
    let n = iter(new).count();
    if n < iter(old).count() {
        o.i32("l", n as i32);
    }
    let mut olds = iter(old);
    let written = |i: usize| on.is_none_or(|(list, d)| list.iter().any(|t| t.0.get(d).is_none_or(|s| *s.as_ref() == *idx(i) || s.first() == Some(&b'$'))));
    for (i, e) in iter(new).enumerate() {
        match olds.next() {
            Some(w) if w.t == e.t && w.v == e.v => {}
            Some(w) if let How::Inside(b) = how(&w, &e, on) => o.raw(DOC, &[b"s", &idx(i)[..]].concat(), &b),
            None if e.t == NULL && !written(i) => {} // filled up to the place that was written
            _ => o.raw(e.t, &[b"u", &idx(i)[..]].concat(), e.v),
        }
    }
    o.end(d);
}

// ---- changes to the catalog ----

pub fn uuid(o: &mut Vec<u8>, key: &str, u: &[u8; 16]) {
    o.bin(key, 4, u);
}
/// A session as documents name it: `{id, uid}`, the two halves of its key.
pub fn lsid(o: &mut Vec<u8>, name: &str, key: &[u8]) {
    let l = o.begin_el(DOC, name.as_bytes());
    o.bin("id", 4, &key[..16]);
    o.bin("uid", 0, &key[16..48]);
    o.end(l);
}
pub fn created(c: &Coll) {
    about(c, "create", None, |o| {
        let x = c.options();
        if c.name().starts_with(crate::storage::store::TEMP) {
            o.bool("temp", true);
        }
        x.put(o);
        if x.view.is_none() && x.clustered.is_none() && x.series.is_none() {
            o.doc("idIndex", &crate::storage::store::id_spec(c.rule));
        }
    });
}
pub fn dropped(c: &Coll, count: usize) {
    if c.is_view() {
        return about(c, "drop", Some(doc(|o| o.bool("view", true))), |_| ());
    }
    about(c, "drop", Some(doc(|o| o.int("numRecords", count as i64))), |_| ());
}
pub fn dropped_db(db: &str) {
    if db != "local" {
        command(db, doc(|o| o.i32("dropDatabase", 1)), None, None);
    }
}
/// collMod and other commands that change a collection. `old`: what it was before.
pub fn altered(c: &Coll, name: &str, old: Vec<u8>, rest: impl FnOnce(&mut Vec<u8>)) {
    about(c, name, Some(old), rest);
}
pub fn renamed(c: &Coll, to: &str, over: Option<(&Coll, i64)>) {
    if c.local() {
        return;
    }
    let cmd = doc(|o| {
        o.str("renameCollection", &c.ns);
        o.str("to", to);
        o.bool("stayTemp", false);
        if let Some((old, _)) = over {
            uuid(o, "dropTarget", &old.uuid);
        }
    });
    let old = over.map(|(_, n)| doc(|o| o.int("numRecords", n)));
    command(c.db_name(), cmd, Some(c.uuid), old);
}
/// The record of a change to the catalog: `cmds` for the oplog, and beside them the entries that changed.
pub fn catalog_note(cmds: &[Command], delta: &[u8]) -> Vec<u8> {
    doc(|o| {
        let a = o.begin_el(ARRAY, b"cmds");
        for (i, c) in cmds.iter().enumerate() {
            let d = o.begin_el(DOC, &idx(i));
            o.str("ns", &format!("{}.$cmd", c.db));
            if let Some(u) = &c.uuid {
                uuid(o, "ui", u);
            }
            o.doc("o", &c.cmd);
            if let Some(old) = &c.old {
                o.doc("o2", old);
            }
            if c.at > 0 {
                o.i32("at", c.at as i32);
            }
            o.end(d);
        }
        o.end(a);
        if NOW.with_borrow(|n| n.hidden) {
            o.bool("quiet", true);
        }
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
/// The document in the record of a retryable write, or {_id: ...} if it tells only what is new in it. It may have come from another shard.
pub fn kept<'a>(r: &Rec<'a>) -> &'a [u8] {
    if r.kind == NOTE { opt_doc(r.data, "d") } else { r.doc() }
}
pub fn indexed(c: &Coll, def: &[u8]) {
    about(c, "createIndexes", None, |o| {
        // MongoDB has these options between the version and the key
        let first = |e: &El| matches!(e.key, b"unique" | b"hidden");
        iter(def).filter(|e| e.key == b"v").for_each(|e| o.el(&e));
        iter(def).filter(first).for_each(|e| o.el(&e));
        for e in iter(def).filter(|e| e.key != b"v" && !first(e)) {
            match e.key {
                b"2dsphereIndexVersion" => o.i64("2dsphereIndexVersion", e.as_i64().unwrap_or(0)),
                _ => o.el(&e),
            }
        }
    });
}
pub fn unindexed(c: &Coll, def: &[u8]) {
    about(c, "dropIndexes", Some(def.to_vec()), |o| o.str("index", opt_str(def, "name").unwrap_or("")));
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
    hit.map_or_else(|| err(INCOMPLETE_TRANSACTION_HISTORY, "Incomplete history detected: the oplog no longer holds what an earlier run of this write did"), Ok)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_session_is_named_by_the_two_halves_of_its_key() {
        let key: [u8; 48] = std::array::from_fn(|i| i as u8 + 1);
        let by_hand = doc(|o| {
            let l = o.begin_el(DOC, b"_id");
            o.raw(BIN, b"id", &[&[16, 0, 0, 0, 4][..], &key[..16]].concat());
            o.raw(BIN, b"uid", &[&[32, 0, 0, 0, 0][..], &key[16..]].concat());
            o.end(l);
        });
        assert_eq!(doc(|o| lsid(o, "_id", &key)), by_hand);
    }
    #[test]
    fn session_parts() {
        let key: [u8; 48] = std::array::from_fn(|i| i as u8 + 1);
        let mut by_hand = key.to_vec();
        by_hand.extend_from_slice(&[0x02, 0x01, 0, 0, 0, 0, 0, 0]);
        assert_eq!(session_part(&key, 0x0102)[..], by_hand[..]);
        for n in [-1, i64::MAX] {
            assert_eq!(part_number(&session_part(&key, n)), n);
        }
    }
}

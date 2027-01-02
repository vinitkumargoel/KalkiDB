//! Commands that change documents that are there: update and delete, and what all writes share.
use crate::base::work;
use crate::base::err::*;
use crate::base::events::{self, Event};
use crate::commands::{admin, check, status, users};
use crate::commands::cmd::aggregate::may_upsert;
use crate::commands::cmd::args::{collate, hint, natural, sort};
use crate::commands::cmd::context::{Cx, MAX_WRITES};
use crate::storage::admit::{check_id, fit};
use crate::engine::exec::{self, Query, Target, check_live, find_coll};
use crate::engine::search::absent;
use crate::language::{expr, meta};
use crate::language::query::{self, M};
use crate::language::update::{Changed, Update};
use crate::pipeline::update::{self, early};
use crate::sharding::shard;
use crate::storage::oplog;
use crate::storage::options::invalid;
use crate::storage::store::Coll;
use crate::types::bson::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

/// Past this much in the writeErrors of one reply, further entries come without their details (errInfo): one for each document
/// of a batch makes a reply that the client can't take.
const DETAILS: usize = 16 << 20;
#[derive(Default)]
pub(super) struct WriteErrors {
    buf: Vec<u8>,
    pub(super) n: usize,
    /// Those for documents that belong on another shard now.
    moves: usize,
}
impl WriteErrors {
    /// Notes a statement's failure; errors that end the whole command are passed on.
    pub(super) fn add(&mut self, index: usize, e: Err) -> Res<()> {
        if ends_all(&e) {
            return Err(e);
        }
        if e.code == DUP {
            events::note(Event::Duplicate, 1);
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
        if self.n == 1 && e.code != WOULD_CHANGE_OWNING_SHARD {
            crate::commands::diary::met(&e, 1);
        }
        self.moves += (e.code == WOULD_CHANGE_OWNING_SHARD) as usize;
        Ok(())
    }
    pub(super) fn finish(self, cx: &mut Cx, o: &mut Vec<u8>) {
        // the router takes a document to its new shard, which does not end a transaction
        cx.write.failed |= self.n > self.moves;
        if self.n > 1 {
            crate::commands::diary::count(self.n - self.moves);
        }
        if self.n > 0 && !cx.silent() {
            let a = o.begin_el(ARRAY, b"writeErrors");
            o.extend_from_slice(&self.buf);
            o.end(a);
        }
    }
}
/// Adds what an error brings besides its text, all but errInfo.
fn without_details(extra: &[u8], o: &mut Vec<u8>) {
    let all = doc(|d| d.extend_from_slice(extra));
    iter(&all).filter(|e| e.key != b"errInfo").for_each(|e| {
        o.push(e.t);
        o.extend_from_slice(e.key);
        o.push(0);
        o.extend_from_slice(e.v);
    });
}
pub(super) fn writable(cx: &Cx) -> Res<()> {
    may_write(cx, cx.db, cx.arg.as_str().unwrap())
}
/// Can clients write to this collection at all?
pub fn may_write(cx: &Cx, db: &str, name: &str) -> Res<()> {
    if db == "local" && name == "oplog.rs" && cx.srv.db.log.replicated() {
        return err(INVALID_NAMESPACE, "cannot write to local.oplog.rs");
    }
    match name {
        "system.profile" | "system.views" => err(INVALID_NAMESPACE, format!("cannot write to {db}.{name}")),
        _ if name.starts_with("system.") && !crate::storage::store::plain_system(db, name) && !crate::storage::store::filling(name) => err(INVALID_NAMESPACE, format!("Invalid system namespace: {db}.{name}")),
        _ => Ok(()),
    }
}
/// Refuses a `$text` without a collection, and `$where` on time series, and there `$near` too where nothing is ordered.
pub(super) fn fits(m: &M, c: Option<&Coll>, ns: &str, ordered: bool) -> Res<()> {
    if !ordered && c.is_some_and(|c| c.series) {
        query::orderless(m)?;
    }
    if c.is_some_and(|c| c.series) && m.any(&|m| matches!(m, M::Where(_))) {
        return bad(query::NO_WHERE);
    }
    absent(m, c.as_ref(), ns)
}
/// Refuses the changes a time series does not take: it has too many documents to look at each one's measurements.
pub(super) fn series(c: &Coll, name: &str, m: &M, u: Option<&El>, multi: bool, upsert: bool) -> Res<()> {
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
    crate::engine::plan::filter_fields(m, &mut f);
    if f.iter().any(|f| !s.is_meta(f)) {
        return invalid(format!("Cannot perform an update or delete on a time-series collection when querying on a field that is not the metaField '{meta}'"));
    }
    let renamed = |x: &El| x.key == b"$rename" && x.items().any(|y| y.as_str().is_some_and(|to| !s.is_meta(to)));
    if u.items().any(|x| renamed(&x)) || u.items().flat_map(|x| x.items()).any(|x| !s.is_meta(&String::from_utf8_lossy(x.key))) {
        return invalid(format!("Cannot perform an update on a time-series collection which updates a field that is not the metaField '{meta}'"));
    }
    Ok(())
}
/// Target::tweak(), where a change can't move a document to another shard.
pub(super) fn tweak(d: &mut Target, rid: u32, old: &[u8], u: &Update) -> Res<Option<bool>> {
    if shard::on() { Ok(None) } else { d.tweak(rid, old, u) }
}
/// The document after the update, which `make` gives, and whether that counts as a change even if it is the same. The oplog is told what
/// the update did.
pub(super) fn changed_by(d: &Target, u: &Update, rid: u32, old: &[u8], make: impl FnOnce() -> Res<Changed>) -> Res<(Vec<u8>, bool)> {
    if !matches!(u, Update::Replace(..)) {
        d.d.sound(&d.db.log, rid)?;
    }
    let x = make()?;
    if x.wrote || x.doc != old {
        oplog::told(x.told);
    }
    Ok((x.doc, x.wrote))
}
/// What a command makes of documents before the collection is locked, if that may take long: their new versions, and what it answers.
pub(super) struct Ahead<'a, T> {
    /// How much it makes of one document, see `Ex::load`.
    load: usize,
    make: &'a dyn Fn(&[u8]) -> Res<(T, usize)>,
    made: RefCell<HashMap<u32, (Vec<u8>, T)>>,
}
impl<'a, T> Ahead<'a, T> {
    /// `text`: how long the command's own part is, which can have large constants.
    pub fn new(load: usize, text: usize, make: &'a dyn Fn(&[u8]) -> Res<(T, usize)>) -> Ahead<'a, T> {
        Ahead { load: if load == 0 { 0 } else { load + text / 1024 }, make, made: RefCell::default() }
    }
    /// What was made of this document, or is made of it now.
    pub fn take(&self, rid: u32, doc: &[u8]) -> Res<T> {
        let was = self.made.borrow_mut().remove(&rid).filter(|m| m.0 == doc);
        was.map_or_else(|| (self.make)(doc).map(|m| m.0), |m| Ok(m.1))
    }
}
impl<T> exec::Ahead for Ahead<'_, T> {
    fn long(&self, doc: &[u8]) -> bool {
        // (some expressions go through all of a document without being slow for a small one)
        const ALL: usize = 4 << 20;
        self.load >= expr::MUCH || self.load.saturating_mul(doc.len()) >= ALL
    }
    fn has(&self, rid: u32, doc: &[u8]) -> bool {
        self.made.borrow().get(&rid).is_some_and(|m| m.0 == doc)
    }
    fn make(&self, rid: u32, doc: Vec<u8>) -> Res<usize> {
        let (m, size) = (self.make)(&doc)?;
        let size = size + doc.len();
        self.made.borrow_mut().insert(rid, (doc, m));
        Ok(size)
    }
}
/// Stores a document's new version, and says whether it changed. `by`: the command, and whether it may leave documents invalid.
/// `wrote`: it counts as a change even when the document is the same. The oplog and change streams then tell it.
/// `whole`: it was given as a whole, and then a validator sees it even when it is the same.
pub(super) fn put(d: &mut Target, rid: u32, old: &[u8], new: &[u8], (wrote, whole): (bool, bool), by: (&str, bool)) -> Res<bool> {
    let seen = || d.c.is_choosy() && d.c.options().validates();
    // (the same again puts a damaged one right)
    if new == old && d.d.sound(&d.db.log, rid).is_ok() && !(wrote && d.db.log.replicated()) && !((whole || wrote) && seen()) {
        return Ok(false);
    }
    let new = fit(d.c, new, Some(old), by.1).map_err(|e| refused(e, by.0))?;
    shard::stays(&d.c.ns, old, &new)?;
    d.replace(rid, old, &new)?;
    Ok(true)
}
/// An error that carrying out a change met, in MongoDB's words.
pub(super) fn refused(e: Err, by: &str) -> Err {
    if e.code == WRITE_CONFLICT || e.msg.contains("is a capped collection. Writes in") || e.msg.starts_with("Cannot remove from a capped") || e.msg.starts_with("Plan executor error") { e } else { e.writing(by) }
}
/// A filter as it was written: MongoDB refuses $expr here even when it is a constant.
pub(super) fn no_expr(filter: Option<El>) -> Res<()> {
    if has(filter, b"$expr") { err(QUERY_FEATURE_NOT_ALLOWED, "$expr is not allowed in the query predicate for an upsert") } else { Ok(()) }
}
/// Is there such an operator in it, at the top or in a branch, even one that is always true?
pub(super) fn has(filter: Option<El>, op: &[u8]) -> bool {
    fn there(d: &[u8], op: &[u8]) -> bool {
        iter(d).any(|e| e.key == op || matches!(e.key, b"$and" | b"$or" | b"$nor") && e.items().any(|x| there(x.v, op)))
    }
    filter.is_some_and(|f| f.t == DOC && there(f.v, op))
}
/// Inserts what an upsert makes, unless a match has appeared meanwhile (None: search again).
pub(super) fn upsert(cx: &mut Cx, ns: &str, u: &Update, q: &Query, given: &[(String, V<'static>)]) -> Res<Option<Vec<u8>>> {
    let db = &cx.srv.db;
    let by = if cx.name.starts_with("find") { "findAndModify" } else { "update" };
    let mut new = u.upsert(&q.filter, given).map_err(|e| refused(e, by))?;
    let id = get(&new, b"_id").unwrap();
    if id.t == ARRAY && matches!(u, Update::Replace(..)) {
        return err(NOT_SINGLE_VALUE_FIELD, format!("Plan executor error during {by} :: caused by :: After applying the update to the document, the (immutable) field '_id' was found to be an array or array descendant."));
    }
    check_id(&id).map_err(|e| refused(e, by))?;
    cx.run.free(ns)?;
    let was = if cx.held.is_some() { oplog::marks(oplog::UPSERT) } else { 0 };
    let c = cx.coll_or_new(ns)?;
    let free = opt_bool(cx.body, "bypassDocumentValidation", false);
    let view = cx.run.view.clone();
    if view.is_some() {
        // nobody can get in between, and what others have inserted since shows as a conflict
        {
            let mut d = c.change()?;
            new = fit(&c, &new, None, free).map_err(|e| refused(e, by))?.into_owned();
            if q.hint.is_some() && !q.filter.is_slow() {
                exec::exists_locked(db, &c, &d, q, &mut cx.run)?; // which looks for the index
            }
            Target::new(&mut d, db, &c, view.as_ref()).insert(&new).map_err(|e| refused(e, by))?;
        }
        cx.run.writes.changes += 1;
        return Ok(Some(new));
    }
    let looked = (cx.run.count.keys, cx.run.count.docs);
    let mut fits = false;
    loop {
        let mut d = c.change()?;
        check_live(&c)?;
        // (the options cannot change while it is locked)
        if !fits || c.is_choosy() {
            new = fit(&c, &new, None, free).map_err(|e| refused(e, by))?.into_owned();
            fits = true;
        }
        // (nobody waits for a filter that may take long with each document: as in MongoDB, two at once may both insert then, unless an index
        // forbids it)
        let there = !q.filter.is_slow() && exec::exists_locked(db, &c, &d, q, &mut cx.run)?;
        (cx.run.count.keys, cx.run.count.docs) = looked; // this second look is our own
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
    cx.run.writes.changes += 1;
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
            return err(INVALID_OPTIONS, "Cannot use retryable writes with multi=true");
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
    // is it a pipeline, and has it arrayFilters?
    let mut kind = (false, false);
    let r = loop {
        let before = cx.run.writes.changes;
        match Change::read(cx, ns, s, at, &mut kind).and_then(|c| c.carry_out(cx, ns)) {
            Err(e) if e.code == MOVED && cx.run.writes.changes == before => {} // look the collection up again
            Err(e) if e.code == MOVED => break err(QUERY_PLAN_KILLED, "query plan killed :: collection dropped"),
            r => break r,
        }
    };
    if (kind.0 || kind.1) && !starts_over(&r) {
        status::note_update(cx.name, kind.0, kind.1);
    }
    cx.did(i);
    r
}
/// A statement of an update, ready to be carried out.
struct Change {
    q: Query,
    u: Update,
    /// The document that an upsert is to insert, where the client's driver has made it.
    supplied: Option<Update>,
    many: bool,
    upsert: bool,
    /// What an upsert takes from the filter.
    given: Vec<(String, V<'static>)>,
    /// With `many`: may the update of a single document take long?
    slow: bool,
    /// The bytes of the statement.
    size: usize,
    unchecked: bool,
}
impl Change {
    /// `kind` is told what is known of it even if it is refused later on.
    fn read(cx: &mut Cx, ns: &str, s: &[u8], at: &Names, kind: &mut (bool, bool)) -> Res<Change> {
        let coll = find_coll(&cx.srv.db, &cx.run, ns)?;
        // of several mistakes the first one in this order is told
        no_order(s)?;
        collate(at.name, s, coll.as_deref())?;
        let supplied = supplied(cx, s, at.c)?;
        let mut vars = cx.vars(cx.body)?;
        let constants = get(s, at.c).filter(|c| c.t != NULL);
        if constants.is_some() && get(s, at.u).is_some_and(|u| u.t != ARRAY) {
            crate::language::update::array_filters(get(s, b"arrayFilters"))?;
            return err(51198, "Constant values may only be specified for pipeline updates");
        }
        if let Some(c) = constants {
            // they win over the command's variables of the same name
            let own = c.items().map(|e| Ok((key_str(e.key)?.to_string(), V::new(e.t, e.v)))).collect::<Res<Vec<_>>>()?;
            vars = expr::unhidden(&vars, own.iter().map(|o| &o.0[..]));
            vars.extend(own);
            expr::set_known(&vars);
        }
        let Some(u) = get(s, at.u) else { return err(IDL_FAILED_TO_PARSE, format!("BSON field '{}.{}' is missing but a required field", at.name, String::from_utf8_lossy(at.u))) };
        let own: Vec<_> = get(s, at.c).iter().flat_map(|c| c.items()).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect();
        let (long, filters) = (u.v.len() > 4096, get(s, b"arrayFilters"));
        let some = filters.is_some();
        let mut u = expr::giving(own.iter().map(|n| &n[..]), || update::read(&u, filters))?;
        *kind = (matches!(u, Update::Pipe(_)), some);
        if let Update::Replace(_, stamp) = &mut u {
            *stamp = !opt_bool(cx.body, "bypassEmptyTsReplacement", false);
        }
        u.bind(&vars);
        let many = opt_bool(s, "multi", false);
        shard::many(many);
        let up = opt_bool(s, "upsert", false);
        if many && matches!(u, Update::Replace(..)) {
            return err(PARSE, "multi update is not supported for replacement-style update");
        }
        let mut filter = if constants.is_some() { cx.filter_with(get(s, at.q), Some(&vars))? } else { cx.filter(get(s, at.q))? };
        if !vars.is_empty() {
            filter.bind(&vars);
        }
        if let Some(c) = coll.filter(|c| c.series) {
            // a retryable one of a single document would be a transaction of its own
            let again = !many && cx.srv.db.log.replicated() && get(cx.body, b"txnNumber").is_some() && get(cx.body, b"autocommit").is_none();
            series(&c, "update", &filter, get(s, at.u).as_ref(), many, up).map_err(|e| if again { e.inside("Command error committing internal transaction") } else { e })?;
        }
        if up {
            no_expr(get(s, at.q))?;
        }
        let given = if up { query::given(get(s, at.q))? } else { vec![] };
        let (sort, asks) = meta::knowing(meta::of_filter(&filter), || meta::asking(|| sort(s, "sort")))?;
        natural(&sort, s)?;
        let q = Query { filter, hint: hint(s)?, sort, asks, ..Default::default() };
        let slow = many && (kind.0 || long);
        Ok(Change { q, u, supplied, many, upsert: up, given, slow, size: s.len() + get(cx.body, b"let").map_or(0, |l| l.v.len()), unchecked: opt_bool(cx.body, "bypassDocumentValidation", false) })
    }
    fn carry_out(&self, cx: &mut Cx, ns: &str) -> Res<Wrote> {
        let (q, u) = (&self.q, &self.u);
        let by = ("update", self.unchecked);
        let tells = cx.srv.db.log.replicated();
        let make = |old: &[u8]| {
            let x = u.change(old, &q.filter, tells)?;
            let size = x.doc.len();
            Ok((x, size))
        };
        let ahead = Ahead::new(u.load(), self.size, &make);
        loop {
            let (mut hits, mut modified) = (0, 0);
            let coll = find_coll(&cx.srv.db, &cx.run, ns)?;
            absent(&q.filter, coll.as_ref(), ns)?;
            if let Some(c) = coll {
                let db = &cx.srv.db;
                if self.many {
                    let q2 = Query { filter: q.filter.clone(), hint: q.hint.clone(), ..Default::default() };
                    let mut changed = 0;
                    // these may take long for each document
                    let few = if self.slow { 1 } else { exec::FEW };
                    exec::change_many(db, &c, q2, &mut cx.run, few, &ahead, &mut |d, rid, old| {
                        if let Some(did) = tweak(d, rid, old, u).map_err(|e| refused(e, by.0))? {
                            changed += did as i64;
                            hits += 1;
                            return Ok(());
                        }
                        let (new, wrote) = changed_by(d, u, rid, old, || ahead.take(rid, old)).map_err(|e| refused(e, by.0))?;
                        changed += (put(d, rid, old, &new, (wrote, u.replaces(old)), by)? | wrote) as i64;
                        hits += 1;
                        Ok(())
                    })
                    .map_err(|e| refused(e, by.0))?;
                    modified = changed;
                } else if let Some(x) = exec::change_one(db, &c, q, &mut cx.run, &ahead, &mut |d, rid, old| {
                    if let Some(did) = tweak(d, rid, old, u).map_err(|e| refused(e, by.0))? {
                        return Ok(did);
                    }
                    let (new, wrote) = changed_by(d, u, rid, old, || ahead.take(rid, old)).map_err(|e| refused(e, by.0))?;
                    Ok(put(d, rid, old, &new, (wrote, u.replaces(old)), by)? | wrote)
                })
                .map_err(|e| refused(e, by.0))?
                {
                    hits = 1;
                    modified = x as i64;
                }
            }
            if hits > 0 || !self.upsert {
                return Ok(Wrote { n: hits, modified, made: None });
            }
            if self.supplied.is_some() {
                crate::language::update::inferable(&self.given).map_err(|e| refused(e, by.0))?;
            }
            if let Some(new) = upsert(cx, ns, self.supplied.as_ref().unwrap_or(u), q, &self.given)? {
                let id = get(&new, b"_id").unwrap();
                return Ok(Wrote { n: 1, modified: 0, made: Some(V::new(id.t, id.v)) });
            }
        }
    }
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
pub(super) fn update(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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
        cx.tally.parts += 1;
        no_order(s)?;
        let start = cx.srv.profiles.any().then(Instant::now);
        let r = cx.meant("collectionUUID", &ns).and_then(|_| update_one(cx, &ns, s, &AT, i));
        if let Some(start) = start.filter(|_| !starts_over(&r)) {
            let new = r.as_ref().map_or((0, 0, 0), |w| (w.made.is_some() as i64, w.n, w.modified));
            (cx.tally.did, cx.tally.nmod) = ([nups as i64 + new.0, n - nups as i64 + new.1 - new.0, 0], modified + new.2);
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
            Err(e) if get(s, b"u").is_some_and(|u| u.t == ARRAY) && early(&e) => return Err(e),
            Err(e) => {
                errs.add(i, e)?;
                if ordered {
                    break;
                }
            }
        }
    }
    (cx.tally.did, cx.tally.nmod) = ([nups as i64, n - nups as i64, 0], modified);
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
            return err(INVALID_OPTIONS, format!("Cannot use retryable writes with {}", if cx.name == "delete" { "limit=0" } else { "multi=true" }));
        }
        if cx.done(i).is_some() {
            *n += 1;
            return Ok(());
        }
    }
    let r = loop {
        let before = cx.run.writes.changes;
        let mut one = || -> Res<()> {
            collate(name, s, find_coll(&cx.srv.db, &cx.run, ns)?.as_deref())?;
            let q = Query { filter: cx.filter(get(s, q))?, hint: hint(s)?, ..Default::default() };
            let db = &cx.srv.db;
            let coll = find_coll(db, &cx.run, ns)?;
            fits(&q.filter, coll.as_deref(), ns, false)?;
            let Some(c) = coll else { return Ok(()) };
            if name == "delete.deletes" {
                cx.is_meant(&c)?;
            }
            if c.capped.is_some() && cx.run.view.as_ref().is_some_and(|v| v.txn.is_some()) {
                return err(ILLEGAL_OPERATION, format!("Cannot remove from a capped collection in a multi-document transaction: {ns}"));
            }
            if !many {
                *n += exec::change_one(db, &c, &q, &mut cx.run, &(), &mut |d, rid, old| d.remove(rid, old)).map_err(|e| refused(e, "delete"))?.is_some() as i64;
                return Ok(());
            }
            if db.log.replicated() && cx.run.view.is_none() && c.capped.is_none() && !c.local() && !c.images() {
                return exec::remove_many(db, &c, q, &mut cx.run, n);
            }
            exec::change_many(db, &c, q, &mut cx.run, exec::FEW, &(), &mut |d, rid, old| {
                d.remove(rid, old)?;
                *n += 1;
                Ok(())
            })
            .map_err(|e| refused(e, "delete"))
        };
        match one() {
            Err(e) if e.code == MOVED && cx.run.writes.changes == before => {} // look the collection up again
            Err(e) if e.code == MOVED => break err(QUERY_PLAN_KILLED, "query plan killed :: collection dropped"),
            r => break r,
        }
    };
    cx.did(i);
    r
}
pub(super) fn delete(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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
        cx.tally.parts += 1;
        let start = cx.srv.profiles.any().then(Instant::now);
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
            cx.tally.did[2] = n;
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
    cx.tally.did[2] = n;
    cx.put_n(n, errs, o);
    Ok(())
}
/// Refuses a sort for an update of many documents. This ends the whole command, but only once it comes to the statement.
pub fn no_order(s: &[u8]) -> Res<()> {
    if get(s, b"sort").is_some() && opt_bool(s, "multi", false) { err(PARSE, "Cannot specify sort with multi=true") } else { Ok(()) }
}
/// Checks what one statement of an update or delete asks for.
pub fn statement(name: &str, s: &[u8]) -> Res<()> {
    let update = name == "update";
    for e in iter(s) {
        match e.key {
            b"q" | b"hint" => {}
            b"u" | b"c" | b"multi" | b"upsert" | b"arrayFilters" | b"upsertSupplied" | b"sampleId" | b"sort" if update => {}
            b"limit" | b"sampleId" if !update => {}
            b"collation" => {}
            k => return err(IDL_UNKNOWN_FIELD, format!("BSON field '{name}.{name}s.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    check::statement(name, s)
}
/// Checks an update or delete that is to be explained, which has only one statement.
pub fn explained(cx: &Cx, name: &str, all: &[Vec<u8>]) -> Res<()> {
    let s = match all {
        [] => return err(INVALID_LENGTH, format!("Write batch sizes must be between 1 and {MAX_WRITES}. Got 0 operations.")),
        [s] => s,
        _ => return err(INVALID_LENGTH, "explained write batches must be of size 1"),
    };
    statement(name, s)?;
    if name == "update" {
        no_order(s)?;
        let u = get(s, b"u").unwrap_or(El::MISSING);
        cx.vars(cx.body)?;
        let u = update::read(&u, get(s, b"arrayFilters"))?;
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
            let mut u = update::read(&u, get(b, b"arrayFilters"))?;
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

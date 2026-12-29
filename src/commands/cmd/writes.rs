//! Commands that change documents: insert, update, delete and findAndModify.
use crate::types::bson::key_str;
use crate::types::bson::doc;
use crate::base::events;
use crate::base::cluster_part;
use super::*;
/// Does this error end a whole command, and not just one of its statements?
pub fn ends_all(e: &Err) -> bool {
    matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED | WRITE_CONFLICT | NOT_PRIMARY | LOCK_TIMEOUT | SNAPSHOT_UNAVAILABLE)
}
/// Past this much in the writeErrors of one reply, further entries come without their details (errInfo): one for each document
/// of a batch makes a reply that the client can't take.
const DETAILS: usize = 16 << 20;
#[derive(Default)]
pub(super) struct WriteErrors {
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
        cx.failed |= self.n > self.moves;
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
        ARRAY | REGEX | UNDEF => err(INVALID_ID_FIELD, format!("The '_id' value cannot be of type {}", type_name(e.t))),
        DOC => match dollar(e) {
            Some(k) => err(DOLLAR_PREFIXED_FIELD_NAME, format!("_id fields may not contain '$'-prefixed fields: {k} is not valid for storage.")),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}
/// Is this field an empty timestamp, which gets the time instead?
fn empty(e: &El, stamp: bool) -> bool {
    stamp && e.t == TS && e.v == [0; 8] && e.key != b"_id"
}
/// Can the document be stored just as it came? An error: not at all.
fn is_ready(d: &[u8], stamp: bool) -> Res<bool> {
    if d.len() > MAX_DOC {
        return err(BSON_OBJECT_TOO_LARGE, format!("object to insert too large. size in bytes: {}, max size: {MAX_DOC}", d.len()));
    }
    match iter(d).next() {
        Some(e) if e.key == b"_id" && !iter(d).skip(1).any(|e| e.key == b"_id" || empty(&e, stamp)) => check_id(&e).map(|_| true),
        _ => Ok(false),
    }
}
/// What is_ready() says of the next documents of a list. It is asked before the collection is locked, as others wait meanwhile, and
/// for many documents at once: with a little work in front of each piece, the threads would take turns after every one.
#[derive(Default)]
struct Ahead {
    /// The place in the command of the first of them, and how many there are. Their places follow each other.
    from: usize,
    n: usize,
    /// A bit for each, the first one the lowest.
    bits: [u64; 8],
}
/// So many bytes of documents are looked at ahead: they are still in the processor's cache when they are stored.
const AHEAD: usize = 256 << 10;
impl Ahead {
    fn look<'d>(docs: impl Iterator<Item = (usize, &'d [u8])>, stamp: bool) -> Ahead {
        let (mut a, mut size) = (Ahead::default(), 0);
        for (i, doc) in docs.take(64 * a.bits.len()) {
            if a.n == 0 {
                a.from = i;
            }
            if i != a.from + a.n || size > AHEAD {
                break;
            }
            a.bits[a.n / 64] |= (matches!(is_ready(doc, stamp), Ok(true)) as u64) << (a.n % 64);
            a.n += 1;
            size += doc.len();
        }
        a
    }
    fn covers(&self, i: usize) -> bool {
        (self.from..self.from + self.n).contains(&i)
    }
    /// Is the document at this place ready, as far as is known?
    fn ready(&self, i: usize) -> bool {
        self.covers(i) && self.bits[(i - self.from) / 64] >> ((i - self.from) % 64) & 1 == 1
    }
}
/// Smaller documents gain nothing by it: the processor begins the next hash by itself while it ends one.
const HASH_AHEAD: usize = 2 << 10;
/// The hashes of the next few documents, as they came. They take the time of one or two.
fn hash_ahead<'d>(db: &crate::storage::store::Db, d: &mut crate::storage::store::Data, docs: impl Iterator<Item = (usize, &'d [u8])>) -> VecDeque<(&'d [u8], (u32, u64))> {
    let mut size = 0;
    let next: Vec<&[u8]> = docs
        .map(|x| x.1)
        .take(16)
        .enumerate()
        .take_while(|(n, doc)| {
            let go = *n < 4 || size < AHEAD;
            size += doc.len();
            go
        })
        .map(|x| x.1)
        .collect();
    match d.ids.next_rids().filter(|_| next.len() > 1) {
        Some(rid) => next.iter().copied().zip(db.log.hash_ahead(&next, rid)).collect(),
        None => VecDeque::new(),
    }
}
/// The document as it is stored: with an _id, first, and with the time in place of empty timestamps.
pub fn ready<'d>(d: &'d [u8], stamp: bool, buf: &'d mut Vec<u8>) -> Res<&'d [u8]> {
    match is_ready(d, stamp)? {
        true => Ok(d),
        false => {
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
            iter(d).filter(|e| e.key != b"_id").for_each(|e| if empty(&e, stamp) { buf.raw(TS, e.key, &expr::stamp()) } else { buf.el(&e) });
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
        return err(INVALID_NAMESPACE, "cannot write to local.oplog.rs");
    }
    // what a collection with a new shard key is called while it is filled
    let filling = cluster_part::part() == Part::Shard && name.starts_with("system.resharding.");
    match name {
        "system.profile" | "system.views" => err(INVALID_NAMESPACE, format!("cannot write to {db}.{name}")),
        _ if name.starts_with("system.") && !crate::storage::store::plain_system(db, name) && !filling => err(INVALID_NAMESPACE, format!("Invalid system namespace: {db}.{name}")),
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
/// How many documents, or how many bytes of them, may be inserted at the same moment. As in MongoDB.
const TOGETHER: usize = 500;
const TOGETHER_BYTES: usize = 256 << 10;
/// Inserts documents, each with its place in the command, and reports how every one of them fared.
pub fn insert_all<'d>(cx: &mut Cx, ns: &str, docs: &mut Peekable<impl Iterator<Item = (usize, &'d [u8])> + Clone>, ordered: bool, report: &mut impl FnMut(usize, Res<()>) -> Res<()>) -> Res<()> {
    let db = &cx.srv.db;
    let stamp = !opt_bool(cx.body, "bypassEmptyTsReplacement", false);
    let mut buf = vec![];
    let unchecked = opt_bool(cx.body, "bypassDocumentValidation", false);
    let mut c = match find_any(db, &cx.run, ns)? {
        Some(c) => c,
        None => {
            // documents that nothing could store don't make a collection
            while let Some(&(i, doc)) = docs.peek() {
                let Err(e) = ready(doc, stamp, &mut buf).and_then(crate::storage::store::Data::acceptable) else { break };
                docs.next();
                report(i, Err(e))?;
                if ordered || docs.peek().is_none() {
                    return Ok(());
                }
            }
            let c = match cx.coll_or_new(ns) {
                Err(e) if e.code == DATABASE_DIFFER_CASE => {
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
    let mut ahead = Ahead::default();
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
                    lacks |= d.lacks_id(&db.log, &id, &mut cx.run.limits.cold);
                }
                drop(d);
                if !lacks {
                    break;
                }
                cx.run.tick(0)?;
            }
        }
        // (those that go in together are not needed one by one)
        if !(fresh && left.len() > 1)
            && let Some((i, _)) = left.front().or_else(|| docs.peek())
            && !ahead.covers(*i)
        {
            ahead = Ahead::look(left.iter().copied().chain(docs.clone()), stamp);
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
        // the hashes of the next documents
        let mut hashes = VecDeque::new();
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
            if doc.len() >= HASH_AHEAD && hashes.is_empty() && view.is_none() && !group {
                hashes = hash_ahead(db, &mut d, left.iter().copied().chain(docs.clone()));
            }
            let hashed = hashes.pop_front();
            let r = if ahead.ready(i) { Ok(doc) } else { ready(doc, stamp, &mut buf) }.and_then(|x| fit(&c, x, None, unchecked)).and_then(|x| {
                // of these very bytes, and not of a document before them that was left out
                let hashed = hashed.filter(|h| std::ptr::eq(&*x, h.0)).map(|h| h.1);
                Target::new(&mut d, db, &c, view.as_ref()).insert_hashed(&x, hashed)
            });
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
    cx.run.writes.changes += 1;
    Ok(())
}
pub(super) fn insert(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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

/// Target::tweak(), where a change can't move a document to another shard.
fn tweak(d: &mut Target, rid: u32, old: &[u8], u: &Update) -> Res<Option<bool>> {
    if crate::sharding::shard::on() { Ok(None) } else { d.tweak(rid, old, u) }
}
/// Stores a document's new version, and says whether it changed. `by`: the command, and whether it may leave documents invalid.
/// `wrote`: it counts as a change even when the document is the same. The oplog and change streams then tell it.
/// `whole`: it was given as a whole, and then a validator sees it even when it is the same.
fn put(d: &mut Target, rid: u32, old: &[u8], new: &[u8], (wrote, whole): (bool, bool), by: (&str, bool)) -> Res<bool> {
    let seen = || d.c.choosy.load(Acquire) && d.c.options().validates();
    if new == old && !(wrote && d.db.log.replicated()) && !((whole || wrote) && seen()) {
        return Ok(false);
    }
    let new = fit(d.c, new, Some(old), by.1).map_err(|e| refused(e, by.0))?;
    shard::stays(&d.c.ns, old, &new)?;
    d.replace(rid, old, &new)?;
    Ok(true)
}
/// An error that carrying out a change met, in MongoDB's words.
fn refused(e: Err, by: &str) -> Err {
    if e.code == WRITE_CONFLICT || e.msg.contains("is a capped collection. Writes in") || e.msg.starts_with("Cannot remove from a capped") || e.msg.starts_with("Plan executor error") { e } else { e.writing(by) }
}
/// A filter as it was written: MongoDB refuses $expr here even when it is a constant.
fn no_expr(filter: Option<El>) -> Res<()> {
    fn there(d: &[u8]) -> bool {
        iter(d).any(|e| e.key == b"$expr" || matches!(e.key, b"$and" | b"$or" | b"$nor") && e.items().any(|x| there(x.v)))
    }
    if filter.is_some_and(|f| f.t == DOC && there(f.v)) { err(QUERY_FEATURE_NOT_ALLOWED, "$expr is not allowed in the query predicate for an upsert") } else { Ok(()) }
}
/// Inserts what an upsert makes, unless a match has appeared meanwhile (None: search again).
fn upsert(cx: &mut Cx, ns: &str, u: &Update, q: &Query) -> Res<Option<Vec<u8>>> {
    let db = &cx.srv.db;
    let by = if cx.name.starts_with("find") { "findAndModify" } else { "update" };
    let new = u.upsert(&q.filter).map_err(|e| refused(e, by))?;
    let id = get(&new, b"_id").unwrap();
    if id.t == ARRAY && matches!(u, Update::Replace(..)) {
        return err(NOT_SINGLE_VALUE_FIELD, format!("Plan executor error during {by} :: caused by :: After applying the update to the document, the (immutable) field '_id' was found to be an array or array descendant."));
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
        cx.run.writes.changes += 1;
        return Ok(Some(new));
    }
    let looked = (cx.run.count.keys, cx.run.count.docs);
    loop {
        let mut d = c.change()?;
        check_live(&c)?;
        let there = exec::exists_locked(db, &c, &d, q, &mut cx.run)?;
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
pub(super) fn not_stable(name: &str) -> Err {
    let msg = format!("Provided apiStrict:true, but the command {name} is not in API Version 1. Information on supported commands and migrations in API Version 1 can be found at https://dochub.mongodb.org/core/manual-versioned-api.");
    Err { code: API_STRICT_ERROR, msg, extra: vec![] }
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
    let mut kind = (false, false);
    let r = loop {
        let before = cx.run.writes.changes;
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
                    let own = c.items().map(|e| Ok((key_str(e.key)?.to_string(), V::new(e.t, e.v)))).collect::<Res<Vec<_>>>()?;
                    vars.retain(|v| own.iter().all(|o| o.0 != v.0));
                    vars.extend(own);
                    expr::set_known(&vars);
                    cx.filter_with(get(s, at.q), Some(&vars))?
                }
            };
            if !vars.is_empty() {
                filter.bind(&vars);
            }
            let Some(u) = get(s, at.u) else { return err(IDL_FAILED_TO_PARSE, format!("BSON field '{}.{}' is missing but a required field", at.name, String::from_utf8_lossy(at.u))) };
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
            let (sort, asks) = meta::knowing(meta::of_filter(&filter), || meta::asking(|| sort(s, "sort")))?;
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
                            if let Some(did) = tweak(d, rid, old, &u).map_err(|e| refused(e, by.0))? {
                                changed += did as i64;
                                hits += 1;
                                return Ok(());
                            }
                            let (new, wrote) = u.apply(old, &q.filter, false).map_err(|e| refused(e, by.0))?;
                            changed += (put(d, rid, old, &new, (wrote, u.replaces(old)), by)? | wrote) as i64;
                            hits += 1;
                            Ok(())
                        })
                        .map_err(|e| refused(e, by.0))?;
                        modified = changed;
                    } else if let Some(x) = exec::change_one(db, &c, &q, &mut cx.run, &mut |d, rid, old| {
                        if let Some(did) = tweak(d, rid, old, &u).map_err(|e| refused(e, by.0))? {
                            return Ok(did);
                        }
                        let (new, wrote) = u.apply(old, &q.filter, false).map_err(|e| refused(e, by.0))?;
                        Ok(put(d, rid, old, &new, (wrote, u.replaces(old)), by)? | wrote)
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
            if c.capped.is_some() && cx.run.view.as_ref().is_some_and(|v| v.txn.is_some()) {
                return err(ILLEGAL_OPERATION, format!("Cannot remove from a capped collection in a multi-document transaction: {ns}"));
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
pub(super) fn find_and_modify(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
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
    let (sort, more) = meta::knowing(meta::of_filter(&filter), || meta::asking(|| sort(b, "sort")))?;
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
                // changed in place, if that can be done. What the answer shows of the old document has to be copied first, and what may
                // refuse the command has to come before the change.
                if !new || proj.is_none() {
                    let at = o.len();
                    if !new {
                        o.raw(DOC, b"value", &[]);
                        exec::emit(old, &proj, &q.filter, o)?;
                    }
                    if let Some(did) = tweak(d, rid, old, u).map_err(|e| refused(e, by.0))? {
                        changed.set(did);
                        if new {
                            o.raw(DOC, b"value", d.d.doc(&db.log, rid).unwrap());
                        }
                        return Ok(());
                    }
                    o.truncate(at);
                }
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
    fn ahead_agrees_with_ready() {
        let made = |i: i32| {
            let mut o = vec![];
            let d = o.begin();
            match i % 5 {
                0 => {}                                   // no _id
                1 => o.raw(ARRAY, b"_id", &[5, 0, 0, 0, 0]), // not one that can be stored
                _ => o.i32("_id", i),
            }
            if i % 7 == 0 {
                o.raw(TS, b"at", &[0; 8]);
            }
            o.i32("x", i);
            if i % 11 == 0 {
                o.i32("_id", i);
            }
            o.end(d);
            o
        };
        let all: Vec<Vec<u8>> = (0..1300).map(made).collect();
        // places that begin anywhere, and a gap after 900
        let docs = || all.iter().enumerate().map(|(i, d)| (if i < 900 { i + 3 } else { i + 4 }, &d[..]));
        for stamp in [true, false] {
            let (mut a, mut looks, mut yes) = (Ahead::default(), 0, 0);
            for (n, (i, d)) in docs().enumerate() {
                if !a.covers(i) {
                    (a, looks) = (Ahead::look(docs().skip(n), stamp), looks + 1);
                }
                assert!(a.covers(i) && !a.covers(903));
                let mut buf = vec![];
                assert_eq!(a.ready(i), ready(d, stamp, &mut buf).is_ok_and(|x| std::ptr::eq(x, d)), "{n}");
                yes += a.ready(i) as i32;
            }
            assert_eq!(looks, 3); // 512 of them, then up to the gap, then the rest
            assert!(yes > 500);
        }
        // large ones are looked at a few at a time
        let large = [&[0; AHEAD / 2 + 1][..]; 5];
        assert_eq!(Ahead::look(large.into_iter().enumerate(), true).n, 2);
        assert_eq!(Ahead::look(std::iter::empty(), true).n, 0);
    }
}

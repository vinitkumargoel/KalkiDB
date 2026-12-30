//! bulkWrite: inserts, updates and deletes over several collections in one command.
use crate::base::events;
use crate::base::events::Event;
use crate::types::bson::*;
use crate::commands::cmd::{self, Cx, Kind, Names};
use crate::base::err::*;
use crate::commands::rights::On;
use crate::sharding::router;
use crate::commands::shape;
use crate::commands::status;
use crate::storage::store::{USED, valid_db};
use crate::language::update::Update;
use crate::base::work;
use std::time::Instant;

const AT: Names = Names { name: "bulkWrite.ops", q: b"filter", u: b"updateMods", c: b"constants" };

#[derive(Clone, Copy, PartialEq)]
pub enum Does {
    Insert,
    Update,
    Delete,
}
/// One operation: what it does, to which of the collections, and its document.
pub struct Op<'a>(Does, usize, &'a [u8]);

/// The number of the collection an operation names. Its first field says what it does as well.
fn read(s: &[u8]) -> Res<Op<'_>> {
    let first = iter(s).next();
    let does = match first.as_ref().map(|e| e.key) {
        Some(b"insert") => Does::Insert,
        Some(b"update") => Does::Update,
        Some(b"delete") => Does::Delete,
        k => return crate::base::err::unknown_field(&format!("bulkWrite{}", k.map_or(String::new(), |k| format!(".{}", String::from_utf8_lossy(k))))),
    };
    let at = shape::operation(s)?;
    let doc = if does == Does::Insert { opt_doc(s, "document") } else { s };
    Ok(Op(does, usize::try_from(at).unwrap_or(usize::MAX), doc))
}
/// The collections the operations are for.
fn names<'a>(cx: &Cx<'a>) -> Res<Vec<&'a str>> {
    let mut all = vec![];
    for s in cx.list("nsInfo")?.0 {
        for e in iter(s) {
            match e.key {
                b"ns" if e.t == STR || e.t == NULL => {}
                b"ns" => return err(TYPE, format!("BSON field 'bulkWrite.nsInfo.ns' is the wrong type '{}', expected type 'string'", type_name(e.t))),
                b"collectionUUID" if e.is_nullish() => {}
                b"collectionUUID" if e.t != BIN => return err(TYPE, format!("BSON field 'bulkWrite.nsInfo.collectionUUID' is the wrong type '{}', expected type 'binData'", type_name(e.t))),
                b"collectionUUID" => uuid_checked(&e, "bulkWrite.nsInfo.collectionUUID")?,
                b"encryptionInformation" | b"shardVersion" | b"databaseVersion" => return err(NOT_IMPLEMENTED, format!("bulkWrite.nsInfo.{} is not supported", String::from_utf8_lossy(e.key))),
                k => return crate::base::err::unknown_field(&format!("bulkWrite.nsInfo.{}", String::from_utf8_lossy(k))),
            }
        }
        let Some(ns) = opt_str(s, "ns") else { return crate::base::err::missing("bulkWrite.nsInfo.ns") };
        all.push(ns);
    }
    Ok(all)
}
fn check_name(ns: &str) -> Res<()> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    if coll.is_empty() || !valid_db(db) || coll.contains('\0') {
        return err(INVALID_NAMESPACE, format!("Invalid namespace specified for bulkWrite: '{}'", ns.strip_suffix('.').unwrap_or(ns)));
    }
    if coll.contains('$') || coll.starts_with('.') {
        return err(INVALID_NAMESPACE, format!("Invalid collection name: {coll}"));
    }
    if db == "admin" && coll.starts_with("system.") {
        return err(INVALID_NAMESPACE, format!("Invalid system namespace: {ns}"));
    }
    Ok(())
}

/// How the operations fared, for the reply.
struct Results {
    list: Vec<Vec<u8>>,
    errors_only: bool,
    silent: bool,
    /// A document had to move to another shard, which only a statement by itself can do: the rest go one at a time.
    alone: bool,
    failed: i32,
    inserted: i64,
    matched: i64,
    modified: i64,
    upserted: i64,
    deleted: i64,
    concern: Option<Vec<u8>>,
}
impl Results {
    /// What the reply says of all operations together.
    fn put_counts(&self, o: &mut Vec<u8>) {
        o.i32("nErrors", self.failed);
        for (k, n) in [("nInserted", self.inserted), ("nMatched", self.matched), ("nModified", self.modified), ("nUpserted", self.upserted), ("nDeleted", self.deleted)] {
            o.i32(k, if self.silent && self.failed > 0 { 0 } else { n as i32 });
        }
        if let Some(c) = &self.concern {
            o.doc("writeConcernError", c);
        }
    }
    fn add(&mut self, does: Does, i: usize, n: i64, modified: i64, made: Option<V>, r: Res<()>) -> Res<()> {
        let mut o = Vec::with_capacity(48);
        let d = o.begin();
        o.f64("ok", if r.is_ok() { 1.0 } else { 0.0 });
        o.i32("idx", i as i32);
        if let Err(e) = &r {
            o.i32("code", e.code);
            o.str("errmsg", &e.msg);
            o.extend_from_slice(&e.extra);
        }
        o.i32("n", n as i32);
        if does == Does::Update {
            o.i32("nModified", modified as i32);
        }
        if let Some(id) = &made {
            let u = o.begin_el(DOC, b"upserted");
            o.raw(id.t, b"_id", &id.b);
            o.end(u);
        }
        o.end(d);
        match does {
            Does::Insert => self.inserted += n,
            Does::Update if made.is_some() => self.upserted += 1,
            Does::Update => (self.matched, self.modified) = (self.matched + n, self.modified + modified),
            Does::Delete => self.deleted += n,
        }
        let failed = r.is_err();
        if let Err(e) = r {
            if ends_all(&e) {
                return Err(e);
            }
            if e.code == DUP {
                events::note(Event::Duplicate, 1);
            }
            self.failed += 1;
        }
        if !self.silent && (failed || !self.errors_only) {
            self.list.push(o);
        }
        Ok(())
    }
}

/// Reads the whole command, and refuses it if any part of it is not as it has to be or not allowed.
pub fn read_all<'a>(cx: &mut Cx<'a>) -> Res<(Vec<Op<'a>>, Vec<&'a str>)> {
    let (docs, many) = cx.docs("ops")?;
    work::listed(many, cmd::LIST, cmd::LONG_LIST)?;
    let mut ops = Vec::with_capacity(many);
    for s in docs {
        ops.push(read(s)?);
    }
    let names = names(cx)?;
    if let Some(i) = ops.iter().position(|x| x.1 >= names.len()) {
        let s = cx.docs("ops")?.0.nth(i).unwrap();
        return bad(format!("BulkWrite ops entry {} has an invalid nsInfo index.", crate::types::show::json(&El { t: DOC, key: b"", v: s })));
    }
    names.iter().try_for_each(|n| check_name(n))?;
    if names.contains(&"local.oplog.rs") && cx.srv.db.log.replicated() {
        return err(INVALID_NAMESPACE, "cannot write to local.oplog.rs");
    }
    cx.check_stmts(many)?;
    rights(cx, &ops, &names)?;
    Ok((ops, names))
}
pub fn bulk_write(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (ops, names) = read_all(cx)?;
    let many = ops.len();
    // after the first change a command has to stay on its thread
    let quick = |x: &Op| x.0 == Does::Insert || !opt_bool(x.2, "multi", false) && cmd::by_id(opt_doc(x.2, "filter"));
    if many > 1 && !ops.iter().all(quick) {
        cx.run.heavy()?;
    }
    let ordered = cx.ordered();
    let mut all = Results { list: vec![], errors_only: opt_bool(cx.body, "errorsOnly", false), silent: cx.silent(), alone: false, failed: 0, inserted: 0, matched: 0, modified: 0, upserted: 0, deleted: 0, concern: None };
    let mut i = 0;
    let profiled = cx.srv.profiles.any() && !router::on();
    while i < many && !(ordered && all.failed > 0) {
        let Op(does, at, s) = ops[i];
        let ns = names[at];
        let from = i;
        let (start, seen) = (profiled.then(Instant::now), [cx.run.count.keys, cx.run.count.docs]);
        let note = |cx: &mut Cx, name, e: Option<&Err>, did, nmod| {
            if let Some(t) = start {
                crate::commands::admin::profile_bulk(cx, ns, name, &told(s), &statement(does, s), t.elapsed(), e, did, nmod, seen);
            }
        };
        let info = cx.docs("nsInfo")?.0.nth(at).unwrap_or(EMPTY);
        if let Err(e) = cx.meant_in(info, "collectionUUID", ns) {
            all.add(does, i, 0, 0, None, Err(e))?;
            i += 1;
            continue;
        }
        if let Err(e) = ns.split_once('.').map_or(Ok(()), |(db, name)| cmd::may_write(cx, db, name)) {
            if does == Does::Insert {
                return Err(e);
            }
            all.add(does, i, 0, 0, None, Err(e))?;
            i += 1;
            continue;
        }
        match does {
            Does::Update | Does::Delete if router::on() => i += route(cx, ns, &ops[i..], i, &mut all)?,
            Does::Insert => {
                let was = all.inserted;
                let run = ops[i..].iter().take_while(|x| x.0 == Does::Insert && x.1 == at).count();
                if router::on() { spread(cx, ns, i, &ops[i..i + run], ordered, &mut all)? } else { insert(cx, ns, i, &ops[i..i + run], ordered, &mut all)? }
                if profiled {
                    let doc = V::array(ops[i..i + run].iter().map(|x| V::new(DOC, x.2)));
                    let mut o = vec![];
                    let d = o.begin();
                    o.i32("insert", at as i32);
                    o.raw(ARRAY, b"documents", &doc.b);
                    o.end(d);
                    crate::commands::admin::profile_bulk(cx, ns, "insert", &o, &o, start.unwrap().elapsed(), None, [all.inserted - was, 0, 0], 0, seen);
                }
                i += run;
            }
            Does::Update => {
                let (w, r) = match cmd::update_one(cx, ns, s, &AT, i) {
                    Ok(w) => (w, Ok(())),
                    Err(e) => (Default::default(), Err(e)),
                };
                if cmd::starts_over(&r) {
                    return r;
                }
                note(cx, "update", r.as_ref().err(), if w.made.is_some() { [1, 0, 0] } else { [0, w.n, 0] }, w.modified);
                all.add(does, i, w.n, w.modified, w.made, r)?;
                i += 1;
            }
            Does::Delete => {
                let mut n = 0;
                let r = cmd::delete_one(cx, ns, s, (AT.name, AT.q), opt_bool(s, "multi", false), i, &mut n);
                if cmd::starts_over(&r) {
                    return r;
                }
                note(cx, "delete", r.as_ref().err(), [0, 0, n], 0);
                all.add(does, i, n, 0, None, r)?;
                i += 1;
            }
        }
        cx.stats.add(status::OPS + [0, 2, 3][does as usize], (i - from) as u64);
        USED.with_borrow_mut(|u| u.take()).inspect(|u| u.count(2 + does as usize, 1, None));
    }
    (cx.tally.did, cx.tally.nmod) = ([all.inserted + all.upserted, all.matched, all.deleted], all.modified);
    let batch = opt_int(opt_doc(cx.body, "cursor"), "batchSize", i64::MAX) as usize;
    cmd::open_cursor(cx, Kind::List(std::mem::take(&mut all.list), 0), "admin.$cmd.bulkWrite".into(), batch, false, true, o)?;
    all.put_counts(o);
    cx.end_write(all.failed > 0, o);
    Ok(())
}
/// Has the shards carry out an update or delete, number `from`, and with it the neighbours that may go along when nobody asks
/// how each of them fared. Gives how many are dealt with.
fn route(cx: &mut Cx, ns: &str, ops: &[Op], from: usize, all: &mut Results) -> Res<usize> {
    let Op(does, at, first) = ops[0];
    let act = if does == Does::Update { router::Act::Update } else { router::Act::Delete };
    let most = if (all.errors_only || all.silent) && !all.alone { ops.len() } else { 0 };
    let mut run: Vec<_> = ops[..most].iter().take_while(|x| x.0 == does && x.1 == at).map_while(|x| joins(does, x.2)).collect();
    if run.is_empty() {
        run.push(statement(does, first));
    }
    let (mut done, each) = (run.len(), run.len() > 1);
    let r = match router::write(cx, ns, act, &run.iter().map(|s| &s[..]).collect::<Vec<_>>(), from, each) {
        Err(e) if !each => return all.add(does, from, 0, 0, None, Err(e)).map(|_| 1),
        r => r?,
    };
    all.concern = all.concern.take().or(r.concern);
    cx.write.retried.extend(r.retried);
    if each || r.made.is_empty() && r.errors.is_empty() {
        all.add(does, from, r.n - r.made.len() as i64, r.modified, None, Ok(()))?;
    }
    for (i, id) in r.made {
        all.add(does, i, 1, 0, Some(id), Ok(()))?;
    }
    for (i, e) in r.errors {
        if cx.ordered() {
            done = i + 1 - from;
        }
        if each && e.code == INVALID_OPTIONS {
            all.alone = true;
            route(cx, ns, &ops[i - from..][..1], i, all)?;
        } else {
            all.add(does, i, 0, 0, None, Err(e))?;
        }
    }
    Ok(done)
}
/// An operation as a statement that may go to the shards with its neighbours. Not one that a shard could refuse together with
/// them, that is for many documents, or that compares in its own way.
fn joins(does: Does, s: &[u8]) -> Option<Vec<u8>> {
    let x = statement(does, s);
    let u = get(s, b"updateMods").filter(|_| does == Does::Update);
    let fine = !opt_bool(s, "multi", false)
        && get(s, b"collation").is_none()
        && cmd::statement(if does == Does::Update { "update" } else { "delete" }, &x).is_ok()
        && u.is_none_or(|u| u.t == DOC && Update::parse(&u, get(s, b"arrayFilters")).is_ok());
    fine.then_some(x)
}
/// The same for neighbouring inserts into one collection.
fn spread(cx: &mut Cx, ns: &str, from: usize, ops: &[Op], ordered: bool, all: &mut Results) -> Res<()> {
    let docs: Vec<&[u8]> = ops.iter().map(|x| x.2).collect();
    let r = router::write(cx, ns, router::Act::Insert, &docs, from, false)?;
    all.concern = all.concern.take().or(r.concern);
    cx.write.retried.extend(r.retried);
    let mut errors = r.errors.into_iter().peekable();
    for i in from..from + ops.len() {
        let e = errors.next_if(|e| e.0 == i);
        let failed = e.is_some();
        all.add(Does::Insert, i, !failed as i64, 0, None, e.map_or(Ok(()), |e| Err(e.1)))?;
        if failed && ordered {
            break;
        }
    }
    Ok(())
}
/// An update or delete as the profiler shows it: MongoDB writes it anew, with what was not said.
fn told(s: &[u8]) -> Vec<u8> {
    crate::types::bson::doc(|o| {
        let some = |o: &mut Vec<u8>, names: &[&str]| names.iter().filter_map(|n| get(s, n.as_bytes())).for_each(|e| o.el(&e));
        some(o, &["update", "delete", "filter"]);
        o.bool("multi", opt_bool(s, "multi", false));
        some(o, &["updateMods"]);
        if get(s, b"update").is_some() {
            o.bool("upsert", opt_bool(s, "upsert", false));
        }
        iter(s).filter(|e| !matches!(e.key, b"update" | b"delete" | b"filter" | b"multi" | b"updateMods" | b"upsert")).for_each(|e| o.el(&e));
    })
}
/// An operation as a statement of the command it stands for.
fn statement(does: Does, s: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let x = o.begin();
    for e in iter(s).skip(1) {
        match e.key {
            b"filter" => o.raw(e.t, b"q", e.v),
            b"updateMods" => o.raw(e.t, b"u", e.v),
            b"constants" => o.raw(e.t, b"c", e.v),
            b"multi" if does == Does::Delete => {}
            _ => o.el(&e),
        }
    }
    if does == Does::Delete {
        o.i32("limit", !opt_bool(s, "multi", false) as i32);
    }
    o.end(x);
    o
}
/// Inserts the documents of neighbouring operations on one collection, the first of them being number `from`.
fn insert(cx: &mut Cx, ns: &str, from: usize, ops: &[Op], ordered: bool, all: &mut Results) -> Res<()> {
    cmd::no_series_in_txn(cx, ns, "insert in bulkWrite")?;
    let mut docs = ops.iter().enumerate().map(|(i, x)| (from + i, x.2)).peekable();
    while docs.peek().is_some() {
        let r = match cx.run.free(ns) {
            // those that an earlier copy of the command has stored are told first, but the answer has them in their places
            Ok(()) if cx.held.is_some() => {
                let mut told: Vec<(usize, Res<()>)> = vec![];
                let r = cmd::insert_all(cx, ns, &mut docs, ordered, &mut |i, r| if r.as_ref().is_err_and(ends_all) { r } else { Ok(told.push((i, r))) });
                told.sort_by_key(|x| x.0);
                for (i, r) in told {
                    all.add(Does::Insert, i, r.is_ok() as i64, 0, None, r)?;
                }
                r
            }
            Ok(()) => cmd::insert_all(cx, ns, &mut docs, ordered, &mut |i, r| all.add(Does::Insert, i, r.is_ok() as i64, 0, None, r)),
            e => e,
        };
        match r {
            Ok(()) => {}
            Err(e) if ends_all(&e) => return Err(e),
            Err(e) if e.code == MOVED => {} // the collection was dropped in between: look it up again
            Err(e) => {
                let i = docs.next().map_or(from, |x| x.0);
                all.add(Does::Insert, i, 0, 0, None, Err(e))?;
            }
        }
        if ordered && all.failed > 0 {
            break;
        }
    }
    Ok(())
}
fn rights(cx: &mut Cx, ops: &[Op], names: &[&str]) -> Res<()> {
    if !cx.srv.auth {
        return Ok(());
    }
    let pass = opt_bool(cx.body, "bypassDocumentValidation", false);
    for (at, ns) in names.iter().enumerate() {
        let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
        let on = || On::Ns(db, coll);
        let mut need = [false; 3];
        for x in ops.iter().filter(|x| x.1 == at) {
            need[x.0 as usize] = true;
            need[0] |= x.0 == Does::Update && opt_bool(x.2, "upsert", false);
        }
        for (_, act) in need.iter().zip(["insert", "update", "remove"]).filter(|x| *x.0) {
            cx.need(on(), act)?;
        }
        if pass && need.contains(&true) {
            cx.need(on(), "bypassDocumentValidation")?;
        }
    }
    Ok(())
}
/// The update or delete that explaining this command comes down to: its database and the command itself.
pub fn to_explain(b: &[u8]) -> Res<(String, Vec<u8>)> {
    let list = |k: &str| get(b, k.as_bytes()).filter(|e| e.t == ARRAY).map(|e| iter(e.v).filter(|x| x.t == DOC).map(|x| x.v).collect::<Vec<_>>()).unwrap_or_default();
    let ops = list("ops");
    let [one] = ops[..] else { return err(INVALID_LENGTH, "explained bulkWrite ops must be of size 1") };
    let Op(does, at, s) = read(one)?;
    let Some(ns) = list("nsInfo").get(at).and_then(|s| opt_str(s, "ns")) else { return bad("BulkWrite ops entry has an invalid nsInfo index.") };
    check_name(ns)?;
    let (db, coll) = ns.split_once('.').unwrap();
    let (name, list) = match does {
        Does::Insert => return err(ILLEGAL_OPERATION, "Cannot explain insert cmd for bulkWrite"),
        Does::Update => ("update", "updates"),
        Does::Delete => ("delete", "deletes"),
    };
    let mut o = vec![];
    let d = o.begin();
    o.str(name, coll);
    let a = o.begin_el(ARRAY, list.as_bytes());
    o.doc("0", &statement(does, s));
    o.end(a);
    if let Some(l) = get(b, b"let") {
        o.el(&l);
    }
    o.end(d);
    Ok((db.into(), o))
}

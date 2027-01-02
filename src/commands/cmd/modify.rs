//! findAndModify.
use crate::base::work;
use crate::base::err::*;
use crate::commands::cmd::aggregate::may_modify;
use crate::commands::cmd::args::{collate, hint, natural, sort};
use crate::commands::cmd::context::Cx;
use crate::commands::cmd::writes::{Ahead, changed_by, modification, no_expr, put, refused, series, tweak, upsert, writable};
use crate::commands::cmd::find::fits_positional;
use crate::engine::exec::{self, Query, find_coll};
use crate::engine::search::absent;
use crate::language::{expr, meta};
use crate::language::project::Proj;
use crate::language::query::{self, M};
use crate::storage::{oplog, txn};
use crate::storage::log::PATCH;
use crate::storage::options::invalid;
use crate::types::bson::*;
pub(super) fn find_and_modify(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (b, ns) = (cx.body, cx.ns()?);
    writable(cx)?;
    work::lone();
    let coll = find_coll(&cx.srv.db, &cx.run, &ns)?;
    collate("findAndModify", b, coll.as_deref())?;
    let by = ("findAndModify", opt_bool(b, "bypassDocumentValidation", false));
    cx.vars(b)?;
    let query = get(b, b"query").filter(|q| !q.is_nullish());
    let u = modification(cx, b)?;
    let filter = cx.filter(query)?;
    if let Some(c) = coll.filter(|c| c.series) {
        if cx.held.is_some() && !cx.in_txn() {
            return err(if opt_bool(b, "remove", false) { 7308305 } else { 7314600 }, "Retryable findAndModify on a timeseries is not supported");
        }
        if !is_empty(opt_doc(b, "sort")) && !is_empty(opt_doc(b, "query")) {
            return invalid("Cannot perform a findAndModify with a query and sort on a time-series collection.");
        }
        series(&c, "update", &filter, get(b, b"update").as_ref(), false, false)?;
    }
    let (remove, new, up) = (u.is_none(), opt_bool(b, "new", false), opt_bool(b, "upsert", false));
    may_modify(cx)?;
    let (proj, asked) = shows(b, new)?;
    if up {
        no_expr(query)?;
    }
    fits_positional(&filter, query, &proj)?;
    let (sort, more) = meta::knowing(meta::of_filter(&filter), || meta::asking(|| sort(b, "sort")))?;
    natural(&sort, b)?;
    let q = Query { filter, sort, hint: hint(b)?, asks: asked | more, ..Default::default() };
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
    let (changed, largest) = (std::cell::Cell::new(false), cx.sess.largest);
    let tells = cx.srv.db.log.replicated();
    // the new document, and what the answer shows of it or of the old one
    let make = |old: &[u8]| {
        let x = u.as_ref().map(|u| u.change(old, &q.filter, tells)).transpose()?;
        let (shown, by) = match &x {
            Some(x) if new => (&x.doc[..], &M::True),
            _ => (old, &q.filter),
        };
        if let Some(most) = largest.filter(|n| x.as_ref().is_some_and(|x| x.doc.len() > *n)) {
            return err(BSON_OBJECT_TOO_LARGE, format!("Resulting document after update is larger than {most}, which is the most that the trail of changes can hold"));
        }
        let mut value = vec![];
        if proj.is_some() {
            exec::emit(shown, &proj, by, &mut value)?;
        }
        let size = x.as_ref().map_or(0, |x| x.doc.len()) + value.len();
        Ok(((x, value), size))
    };
    let ahead = Ahead::new(u.as_ref().map_or(0, |u| u.load()).saturating_add(proj.as_ref().map_or(0, |p| p.load())), b.len(), &make);
    loop {
        let mark = o.len();
        let mut hit = false;
        let coll = find_coll(&cx.srv.db, &cx.run, &ns)?;
        absent(&q.filter, coll.as_ref(), &ns)?;
        if let Some(c) = coll {
            let db = &cx.srv.db;
            hit = exec::change_one(db, &c, &q, &mut cx.run, &ahead, &mut |d, rid, old| {
                o.truncate(mark); // it may have had to wait and start over
                let l = o.begin_el(DOC, b"lastErrorObject");
                o.i32("n", 1);
                if !remove {
                    o.bool("updatedExisting", true);
                }
                o.end(l);
                let Some(u) = &u else {
                    let value = if proj.is_some() { ahead.take(rid, old)?.1 } else { vec![] };
                    o.raw(DOC, b"value", if proj.is_some() { &value } else { old });
                    return d.remove(rid, old);
                };
                // changed in place, if that can be done. What the answer shows of the old document has to be copied first, and what may
                // refuse the command has to come before the change.
                if largest.is_none() && (!new || proj.is_none()) && !(proj.is_some() && exec::Ahead::long(&ahead, old)) {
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
                let mut value = vec![];
                let made = || {
                    let (x, v) = ahead.take(rid, old)?;
                    value = v;
                    x.map_or_else(|| bad("there is no update"), Ok)
                };
                let (doc, wrote) = changed_by(d, u, rid, old, made).map_err(|e| refused(e, by.0))?;
                changed.set(doc != old);
                o.raw(DOC, b"value", if proj.is_some() { &value } else if new { &doc } else { old });
                put(d, rid, old, &doc, (wrote, u.replaces(old)), by)?;
                Ok(())
            })
            .map_err(|e| refused(e, by.0))?
            .is_some();
        }
        if hit {
            cx.tally.nret = 1;
            cx.tally.did[if remove { 2 } else { 1 }] = 1;
            cx.tally.nmod = changed.get() as i64;
            cx.did(0);
            return Ok(());
        }
        o.truncate(mark);
        let mut made = None;
        if up {
            let u = u.as_ref().unwrap();
            made = upsert(cx, &ns, u, &q, &query::given(query)?)?;
            if made.is_none() {
                continue; // someone else inserted it first
            }
            cx.tally.did[0] = 1;
        }
        put_not_found(made.as_deref(), remove, new.then_some(&proj), o)?;
        cx.did(0);
        return Ok(());
    }
}
/// What the answer shows of the document, and what that asks `$meta` for.
fn shows(b: &[u8], new: bool) -> Res<(Option<Proj>, u8)> {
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
    Ok((proj, asked))
}
/// The answer when no document matched. `made`: the one that was inserted instead, `proj`: how to show it, if that is asked for.
fn put_not_found(made: Option<&[u8]>, remove: bool, proj: Option<&Option<Proj>>, o: &mut Vec<u8>) -> Res<()> {
    let l = o.begin_el(DOC, b"lastErrorObject");
    o.i32("n", made.is_some() as i32);
    if !remove {
        o.bool("updatedExisting", false);
    }
    if let Some(d) = made {
        let id = get(d, b"_id").unwrap();
        o.raw(id.t, b"upserted", id.v);
    }
    o.end(l);
    match made.zip(proj) {
        Some((d, proj)) => {
            o.raw(DOC, b"value", &[]);
            exec::emit(d, proj, &M::True, o)?;
        }
        None => o.raw(NULL, b"value", &[]),
    }
    Ok(())
}
/// Answers a findAndModify that has been carried out before.
fn modified_before(cx: &mut Cx, was: txn::Done, may_insert: bool, new: bool, o: &mut Vec<u8>) -> Res<()> {
    let log = &cx.srv.db.log;
    let (doc, before) = oplog::find(log, was.ts, |r| {
        let p = r.stamp().map(|s| oplog::parts(s.flags, r.extras())).unwrap_or_default();
        let now = if r.kind == PATCH { log.whole(r)? } else { oplog::kept(r).into() };
        Some((now.to_vec(), p.was(Some(&now)).map(|d| d.into_owned())))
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


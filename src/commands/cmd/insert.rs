//! insert, and what has to be done to a document before it can be stored.
use crate::base::work;
use crate::base::err::*;
use crate::commands::users;
use crate::commands::cmd::buckets::insert_buckets;
use crate::commands::cmd::context::Cx;
use crate::commands::cmd::dispatch::BUDGET;
use crate::commands::cmd::writes::{WriteErrors, writable};
use crate::engine::exec::{self, Target, find_any};
use crate::storage::admit::{How, fit, is_ready, ready};
use crate::storage::oplog;
use crate::storage::log::PUT;
use crate::storage::store::{Coll, Made};
use crate::types::bson::*;
use std::sync::Arc;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::iter::Peekable;
/// What an insert may leave in memory before it hands it to the files.
const UNWRITTEN: u64 = 4 << 20;
/// From so many documents on, an insert moves to the pool while others share its network thread.
const INSERTS: usize = 500;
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
    fn look<'d>(docs: impl Iterator<Item = (usize, &'d [u8])>, how: How) -> Ahead {
        let (mut a, mut size) = (Ahead::default(), 0);
        for (i, doc) in docs.take(64 * a.bits.len()) {
            if a.n == 0 {
                a.from = i;
            }
            if i != a.from + a.n || size > AHEAD {
                break;
            }
            a.bits[a.n / 64] |= (matches!(is_ready(doc, how), Ok(true)) as u64) << (a.n % 64);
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
    match d.next_rids().filter(|_| next.len() > 1) {
        Some(rid) => next.iter().copied().zip(db.log.hash_ahead(&next, rid)).collect(),
        None => VecDeque::new(),
    }
}
/// The collection to insert into, made if there is none. None: every document has been reported, and there is nothing left to do.
fn place_for<'d>(cx: &mut Cx, ns: &str, docs: &mut Peekable<impl Iterator<Item = (usize, &'d [u8])>>, how: How, ordered: bool, report: &mut impl FnMut(usize, Res<()>) -> Res<()>) -> Res<Option<Arc<Coll>>> {
    let db = &cx.srv.db;
    if let Some(c) = find_any(db, &cx.run, ns)? {
        return Ok(Some(c));
    }
    let mut buf = vec![];
    // documents that nothing could store don't make a collection
    while let Some(&(i, doc)) = docs.peek() {
        let Err(e) = ready(doc, how, &mut buf).and_then(crate::storage::store::Data::acceptable) else { break };
        docs.next();
        report(i, Err(e))?;
        if ordered || docs.peek().is_none() {
            return Ok(None);
        }
    }
    let c = match cx.coll_or_new(ns) {
        Err(e) if e.code == DATABASE_DIFFER_CASE => {
            for (i, _) in docs.by_ref().take(if ordered { 1 } else { usize::MAX }) {
                report(i, Err(e.clone()))?;
            }
            return Ok(None);
        }
        c => c?,
    };
    find_any(db, &cx.run, ns)?; // counts for top
    Ok(Some(c))
}
/// Reads the old documents whose _id may be that of a new one, before others would have to wait for that too.
fn warm(cx: &mut Cx, c: &Coll, left: &VecDeque<(usize, &[u8])>) -> Res<()> {
    for _ in 0..exec::TRIES {
        let d = c.look()?;
        let mut lacks = false;
        for id in left.iter().take(64).filter_map(|x| get(x.1, b"_id")) {
            lacks |= d.lacks_id(&cx.srv.db.log, &id, &mut cx.run.limits.cold);
        }
        drop(d);
        if !lacks {
            break;
        }
        cx.run.tick(0)?;
    }
    Ok(())
}
/// Documents that go into the log as one entry, with what that says of each. An error: they are stored one by one, which then tells
/// what is wrong with which.
fn made_ready<'d>(cx: &mut Cx, c: &Coll, left: &VecDeque<(usize, &'d [u8])>, how: How, unchecked: bool) -> Res<Vec<Made<'d>>> {
    let mut all = Vec::with_capacity(left.len());
    let mut buf = vec![];
    for &(i, doc) in left {
        let x = ready(doc, how, &mut buf)?;
        let own = !std::ptr::eq(x, doc);
        let doc = match fit(c, x, None, unchecked)? {
            Cow::Borrowed(_) if !own => Cow::Borrowed(doc),
            x => Cow::Owned(x.into_owned()),
        };
        if cx.held.is_some() {
            cx.done(i);
        }
        oplog::describe(c, None, Some(&doc), false, &[]);
        all.push(oplog::noted(PUT, |flags, extras| Made { doc, flags, extras: extras.to_vec() }));
    }
    Ok(all)
}
/// Refuses to insert into a time series in a transaction. That ends the whole command; `what` is the text for it.
pub fn no_series_in_txn(cx: &Cx, ns: &str, what: &str) -> Res<()> {
    if cx.run.view.is_some() && find_any(&cx.srv.db, &cx.run, ns)?.is_some_and(|c| c.series) {
        return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("time-series {what} failed: {ns} :: caused by :: Cannot insert into a time-series collection in a multi-document transaction: {ns}"));
    }
    Ok(())
}
/// How many documents, or how many bytes of them, may be inserted at the same moment. As in MongoDB.
const TOGETHER: usize = 500;
const TOGETHER_BYTES: usize = 256 << 10;
/// Inserts documents, each with its place in the command, and reports how every one of them fared.
pub fn insert_all<'d>(cx: &mut Cx, ns: &str, docs: &mut Peekable<impl Iterator<Item = (usize, &'d [u8])> + Clone>, ordered: bool, report: &mut impl FnMut(usize, Res<()>) -> Res<()>) -> Res<()> {
    let db = &cx.srv.db;
    let how = How::of(false, !opt_bool(cx.body, "bypassEmptyTsReplacement", false));
    let mut buf = vec![];
    let unchecked = opt_bool(cx.body, "bypassDocumentValidation", false);
    let Some(mut c) = place_for(cx, ns, docs, how, ordered, report)? else { return Ok(()) };
    if cx.name == "insert" {
        cx.is_meant(&c)?;
    }
    let how = How::of(c.series, how.stamp);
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
            warm(cx, &c, &left)?;
        }
        // (those that go in together are not needed one by one)
        if !(fresh && left.len() > 1)
            && let Some((i, _)) = left.front().or_else(|| docs.peek())
            && !ahead.covers(*i)
        {
            ahead = Ahead::look(left.iter().copied().chain(docs.clone()), how);
        }
        let mut d = c.change()?;
        if c.is_dropped() && view.is_none() {
            drop(d);
            c = cx.coll_or_new(ns)?;
            continue;
        }
        let mut wait = false;
        if std::mem::take(&mut fresh) {
            if left.len() > 1 {
                let all = made_ready(cx, &c, &left, how, unchecked);
                if let Ok(all) = all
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
            let r = if ahead.ready(i) { Ok(doc) } else { ready(doc, how, &mut buf) }.and_then(|x| fit(&c, x, None, unchecked)).and_then(|x| {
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
    no_series_in_txn(cx, &ns, "insert")?;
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
        cx.tally.parts = errs.n as u64;
        cx.put_n(0, errs, o);
        return Ok(());
    }
    let mut report = |i, r| match r {
        Ok(()) => {
            n += 1;
            Ok(())
        }
        Err(e) => errs.add(i, e),
    };
    match find_any(&cx.srv.db, &cx.run, &ns)?.filter(|c| c.series && cx.raw()) {
        Some(c) => insert_buckets(cx, &ns, &c, docs, ordered, &mut report)?,
        None => insert_all(cx, &ns, &mut docs, ordered, &mut report)?,
    }
    cx.tally.did[0] = n;
    cx.tally.parts = n as u64 + errs.n as u64;
    cx.put_n(n, errs, o);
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
        for how in [How::USUAL, How::AS_IS] {
            let (mut a, mut looks, mut yes) = (Ahead::default(), 0, 0);
            for (n, (i, d)) in docs().enumerate() {
                if !a.covers(i) {
                    (a, looks) = (Ahead::look(docs().skip(n), how), looks + 1);
                }
                assert!(a.covers(i) && !a.covers(903));
                let mut buf = vec![];
                assert_eq!(a.ready(i), ready(d, how, &mut buf).is_ok_and(|x| std::ptr::eq(x, d)), "{n}");
                yes += a.ready(i) as i32;
            }
            assert_eq!(looks, 3); // 512 of them, then up to the gap, then the rest
            assert!(yes > 500);
        }
        // large ones are looked at a few at a time
        let large = [&[0; AHEAD / 2 + 1][..]; 5];
        assert_eq!(Ahead::look(large.into_iter().enumerate(), How::USUAL).n, 2);
        assert_eq!(Ahead::look(std::iter::empty(), How::USUAL).n, 0);
    }
}

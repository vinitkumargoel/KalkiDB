//! Making a change, and keeping each document in the trail as it was before and after. What the trail says must hold also when the server
//! stops in between: it is written before the document changes, and taken back if that didn't happen.
use super::trail::{MAX_DOC, add, array, remove, rows, set, stage, unsure, write_error};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::commands::trail::{CHANGES, WRITES};
use crate::doors::agents::tools::short;
use crate::doors::run::{self, ask};
use crate::types::bson::*;
use crate::types::show;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Documents that are read and changed together.
const CHUNK: usize = 50;

/// What came of a change.
#[derive(Default)]
pub(super) struct Made {
    pub done: i64,
    pub skipped: i64,
    /// What stopped it.
    pub why: Option<Err>,
    /// That may have been done in part, or more than `done` says.
    pub unsure: bool,
}
impl Made {
    /// What to tell whoever wanted it if it did not end well. `ended`: whether that could be written down.
    pub fn trouble(&self, ended: Res<()>) -> Option<Err> {
        let (e, lost) = match (&self.why, ended) {
            (None, Ok(())) => return None,
            (Some(e), r) => (e.clone(), r.is_err()),
            (None, Err(e)) => (e, true),
        };
        let mut msg = format!("{}. {} document(s) had been changed by then", e.msg.trim_end_matches('.'), self.done);
        if lost || self.unsure {
            msg += ", and maybe more. It may have been done in part or as a whole: read what is there before you send it again";
        }
        Some(Err { msg, ..e })
    }
}
/// A change that is to be made.
pub(super) struct Change<'a> {
    /// Its number in the trail.
    pub id: &'a str,
    pub db: &'a str,
    pub coll: &'a str,
    pub act: &'a str,
    /// What to do, as a Plan has it.
    pub run: &'a [u8],
    /// When the time of the agent is over. None: a person has approved it.
    pub until: Option<Instant>,
    /// How long each step of it may take. An update can have expressions that go on for days, and the collection is locked meanwhile.
    pub step: Duration,
}
impl Change<'_> {
    /// Says how long a command may take.
    fn limit(&self, o: &mut Vec<u8>) {
        let left = self.until.map_or(self.step, |t| t.saturating_duration_since(Instant::now()).min(self.step));
        o.i64("maxTimeMS", left.as_millis().max(1) as i64);
    }
}
/// Makes a change as this session's user, keeps the documents from before and after, and writes down how it ended.
pub(super) fn make(srv: &Server, sess: &mut Session, w: &Change) -> (Made, Res<()>) {
    let mut m = Made::default();
    // what was begun is finished, also when nobody waits for it any more
    sess.gone = Default::default();
    // both versions of a document have to fit into the trail
    sess.largest = Some(MAX_DOC);
    let r = match w.act {
        // (asked for before such filters were refused)
        "update" | "delete" if super::tells_who(opt_doc(w.run, "filter")) => bad("Its filter asks for the roles of whoever approves it. Nothing was done"),
        _ if !same_target(srv, w) => bad(format!("{}.{} is not the same any more as when this was asked for: it was replaced, changed or dropped. Nothing was done", w.db, w.coll)),
        "insert" => insert(srv, sess, w, &mut m),
        "update" | "delete" => Altering::of(srv, sess, w).run(&mut m),
        _ => {
            let body = doc(|o| {
                iter(opt_doc(w.run, "command")).for_each(|e| o.el(&e));
                // (an index that a person has approved takes as long as it takes: others go on meanwhile)
                if w.until.is_some() {
                    w.limit(o);
                }
            });
            let r = ask(srv, sess, &body);
            m.unsure = unsure(&r);
            // (what the members have not confirmed is no reason to do it again)
            r.and_then(|r| write_error(&r).map_or(Ok(()), Err))
        }
    };
    m.why = r.err();
    let ended = end(srv, w.id, &m);
    (m, ended)
}
/// Is there still what the change was asked for? (The trail of older versions does not say what that was.)
fn same_target(srv: &Server, w: &Change) -> bool {
    let Some(on) = get(w.run, b"on").filter(|o| o.t == DOC) else { return true };
    super::target(srv, w.db, w.coll, opt_str(on.v, "index")).is_ok_and(|now| now == on.v)
}
/// Writes down how a change ended.
pub(super) fn end(srv: &Server, id: &str, r: &Made) -> Res<()> {
    set(srv, WRITES, &doc(|o| o.str("_id", id)), |o| {
        o.str("state", if r.why.is_some() { "failed" } else { "done" });
        o.date("ended", now_ms());
        o.i64("done", r.done);
        o.i64("skipped", r.skipped);
        if let Some(e) = &r.why {
            o.str("why", &short(&e.msg, 1000));
        }
    })
    .map(|_| ())
}
/// Has a command refuse another collection that has got the name.
fn same_uuid(w: &Change, o: &mut Vec<u8>) {
    if let Some(u) = get(opt_doc(w.run, "on"), b"uuid") {
        o.raw(u.t, b"collectionUUID", u.v);
    }
}
fn change(id: &str, n: i64, before: Option<&[u8]>, after: Option<&[u8]>) -> Vec<u8> {
    doc(|o| {
        o.str("write", id);
        o.i64("n", n);
        o.date("at", now_ms());
        for (k, d) in [("before", before), ("after", after)] {
            if let Some(d) = d {
                o.doc(k, d);
            }
        }
    })
}
fn insert(srv: &Server, sess: &mut Session, w: &Change, m: &mut Made) -> Res<()> {
    let docs = get(w.run, b"docs").map_or(vec![], |d| d.items().map(|d| d.v.to_vec()).collect::<Vec<_>>());
    add(srv, CHANGES, docs.iter().enumerate().map(|(n, d)| change(w.id, n as i64, None, Some(d))).collect())?;
    let r = ask(
        srv,
        sess,
        &doc(|o| {
            o.str("insert", w.coll);
            o.raw(ARRAY, b"documents", &array(docs.iter().cloned()));
            w.limit(o);
            same_uuid(w, o);
            o.str("$db", w.db);
        }),
    );
    m.unsure = unsure(&r);
    m.done = match &r {
        Ok(r) => opt_int(r, "n", 0),
        // it may have been stopped on its way: they were added in their order
        Err(e) if e.code != UNAUTHORIZED => {
            let ids = V::array(docs.iter().filter_map(|d| get(d, b"_id")).map(V::of));
            let these = doc(|o| o.doc("_id", &doc(|o| o.raw(ARRAY, b"$in", &ids.b))));
            count(srv, w.db, w.coll, &these)?
        }
        Err(_) => 0,
    };
    let done = m.done;
    remove(srv, CHANGES, &rows(w.id, |o| o.doc("n", &doc(|o| o.i64("$gte", done)))))?;
    write_error(&r?).map_or(Ok(()), Err)
}
/// How many documents there are of these, whoever asks.
fn count(srv: &Server, db: &str, coll: &str, filter: &[u8]) -> Res<i64> {
    let r = ask(
        srv,
        &mut run::own_session(srv),
        &doc(|o| {
            o.str("count", coll);
            o.doc("query", filter);
            o.str("$db", db);
        }),
    )?;
    Ok(opt_int(&r, "n", 0))
}
/// Documents that are changed or deleted, as far as they still fit what the agent asked for.
struct Altering<'a> {
    srv: &'a Server,
    sess: &'a mut Session,
    w: &'a Change<'a>,
    /// The _ids that are left, and how often each has been tried.
    ids: VecDeque<(V<'static>, u8)>,
    /// How many documents the trail has so far.
    n: i64,
}
impl<'a> Altering<'a> {
    fn of(srv: &'a Server, sess: &'a mut Session, w: &'a Change<'a>) -> Altering<'a> {
        let ids = get(w.run, b"ids").map_or(Default::default(), |a| a.items().map(|i| (V::of(i).owned(), 0)).collect());
        Altering { srv, sess, w, ids, n: 0 }
    }
    fn run(&mut self, m: &mut Made) -> Res<()> {
        while !self.ids.is_empty() {
            let some: Vec<_> = self.ids.drain(..self.ids.len().min(CHUNK)).collect();
            let now = self.read(&some)?;
            let tries = self.sort_out(some, &now, m);
            add(self.srv, CHANGES, now.iter().enumerate().map(|(i, d)| change(self.w.id, self.n + i as i64, Some(d), None)).collect())?;
            for (i, d) in now.iter().enumerate() {
                self.one(self.n + i as i64, d, &tries, m)?;
            }
            self.n += now.len() as i64;
        }
        Ok(())
    }
    /// These documents as they are now, if they still fit the filter.
    fn read(&mut self, some: &[(V<'static>, u8)]) -> Res<Vec<Vec<u8>>> {
        let body = doc(|o| {
            o.str("find", self.w.coll);
            let these = stage("_id", |o| o.raw(ARRAY, b"$in", &V::array(some.iter().map(|i| i.0.clone())).b));
            o.doc("filter", &doc(|o| o.raw(ARRAY, b"$and", &array([opt_doc(self.w.run, "filter").to_vec(), these]))));
            o.i64("batchSize", CHUNK as i64);
            o.bool("singleBatch", true);
            self.w.limit(o);
            same_uuid(self.w, o);
            o.str("$db", self.w.db);
        });
        let r = ask(self.srv, self.sess, &body)?;
        let now: Vec<Vec<u8>> = get_path(&r, b"cursor.firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect();
        if let Some(d) = now.iter().find(|d| d.len() > MAX_DOC) {
            return bad(format!("The document with the _id {} is too large to be kept in the trail of changes", get(d, b"_id").map_or(String::new(), |i| show::json(&i))));
        }
        Ok(now)
    }
    /// Which of those that were asked for have come. The others are skipped.
    fn sort_out(&mut self, some: Vec<(V<'static>, u8)>, now: &[Vec<u8>], m: &mut Made) -> Vec<(V<'static>, u8)> {
        // large ones may not all fit into one answer: the rest is asked for again
        let cut = now.iter().map(|d| d.len()).sum::<usize>() > MAX_DOC;
        let mut tries = vec![];
        for (i, t) in some {
            match now.iter().any(|d| get(d, b"_id").is_some_and(|x| x.same(&i.el()))) {
                true => tries.push((i, t)),
                false if cut && t < 100 => self.ids.push_back((i, t + 1)),
                false => m.skipped += 1,
            }
        }
        tries
    }
    /// Changes one document, whose number in the trail is `at`.
    fn one(&mut self, at: i64, d: &[u8], tries: &[(V<'static>, u8)], m: &mut Made) -> Res<()> {
        let (srv, id) = (self.srv, self.w.id);
        let row = || rows(id, |o| o.i64("n", at));
        let from = |op: &str| rows(id, |o| o.doc("n", &doc(|o| o.i64(op, at))));
        if self.w.until.is_some_and(|t| Instant::now() >= t) {
            remove(srv, CHANGES, &from("$gte"))?;
            return bad("The time for this call was over");
        }
        let me = get(d, b"_id").unwrap_or(El::MISSING);
        let how = get(self.w.run, b"update");
        let r = ask(srv, self.sess, &self.w.command_for(d, &me, how));
        // (what may have happened all the same stays in the trail)
        let unsure = unsure(&r);
        let r = match r.and_then(|r| write_error(&r).map_or(Ok(r), Err)) {
            Ok(r) => r,
            Err(e) => {
                m.unsure |= unsure;
                remove(srv, CHANGES, &from(if unsure { "$gt" } else { "$gte" }))?;
                return Err(e);
            }
        };
        match get(&r, b"value").filter(|v| v.t == DOC) {
            // somebody else was faster
            None => {
                remove(srv, CHANGES, &row())?;
                match tries.iter().find(|x| x.0.el().same(&me)) {
                    Some((i, t)) if *t < 20 => self.ids.push_back((i.clone(), t + 1)),
                    _ => m.skipped += 1,
                }
            }
            Some(v) if how.is_some() && v.v == d => {
                remove(srv, CHANGES, &row())?;
                m.skipped += 1;
            }
            Some(v) => {
                m.done += 1;
                if how.is_some() {
                    set(srv, CHANGES, &row(), |o| o.doc("after", v.v))?;
                }
            }
        }
        Ok(())
    }
}
/// Does an update name an item of an array by what the filter found?
fn positional(update: &[u8]) -> bool {
    iter(update).filter(|op| op.t == DOC).any(|op| iter(op.v).any(|f| f.key.split(|c| *c == b'.').any(|p| p == b"$")))
}
impl Change<'_> {
    /// Changes this document, or deletes it, but only if it is still what the trail says it was.
    fn command_for(&self, d: &[u8], id: &El, how: Option<El>) -> Vec<u8> {
        let query = doc(|o| {
            o.doc("_id", &doc(|o| o.raw(id.t, b"$eq", id.v)));
            let same = V::array([V::str("$$ROOT"), V::own(DOC, doc(|o| o.doc("$literal", d)))]);
            o.doc("$expr", &doc(|o| o.raw(ARRAY, b"$eq", &same.b)));
            // the filter says which item of an array the $ in an update stands for
            if how.is_some_and(|u| u.t == DOC && positional(u.v)) {
                o.raw(ARRAY, b"$and", &array([opt_doc(self.run, "filter").to_vec()]));
            }
        });
        doc(|o| {
            o.str("findAndModify", self.coll);
            o.doc("query", &query);
            match how {
                Some(u) => {
                    o.raw(u.t, b"update", u.v);
                    o.bool("new", true);
                }
                None => o.bool("remove", true),
            }
            self.limit(o);
            o.str("$db", self.db);
        })
    }
}

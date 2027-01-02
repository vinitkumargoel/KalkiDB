//! Writes, each statement sent to the shards whose documents it is about.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{self, Cx};
use crate::language::query::M;
use crate::sharding::route::{Route, Span, Table};
use crate::sharding::across;
use crate::sharding::mesh::{self, Mesh};
use crate::types::bson::*;
use crate::types::collation;
use super::LONG;
use crate::sharding::permit;
use super::rehome::re_home;
use super::search::{keeps_key, one_of};
use super::send::{R, again, have_db, route, start};
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Bytes of statements in one message to a shard.
const MOST: usize = 30 << 20;

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    Insert,
    Update,
    Delete,
}
impl Act {
    pub(super) fn names(self) -> (&'static str, &'static str) {
        match self {
            Act::Insert => ("insert", "documents"),
            Act::Update => ("update", "updates"),
            Act::Delete => ("delete", "deletes"),
        }
    }
}
/// What became of the statements of a write.
#[derive(Default)]
pub struct Outcome {
    pub n: i64,
    pub modified: i64,
    pub made: Vec<(usize, V<'static>)>,
    pub errors: Vec<(usize, Err)>,
    pub concern: Option<Vec<u8>>,
    pub retried: Vec<i32>,
}
/// Where a statement has to go.
pub(super) enum Goal {
    One(String),
    /// Documents on all of these.
    Each(Vec<String>),
    /// One document that may be on any of them.
    Search(Vec<String>),
    Fail(Err),
}
pub(super) fn goal(t: &Table, act: Act, s: &[u8], m: impl Fn(&[u8]) -> Res<M>) -> Goal {
    let find = || -> Res<Goal> {
        if act == Act::Insert {
            return Ok(Goal::One(t.at(&t.key.of(s)?).shard.to_string()));
        }
        let m = m(s)?;
        let many = if act == Act::Update { opt_bool(s, "multi", false) } else { opt_int(s, "limit", 0) != 1 };
        let to: Vec<String> = t.aim(&m).iter().map(|s| s.to_string()).collect();
        let up = act == Act::Update && opt_bool(s, "upsert", false);
        if up && many && !t.pinned(&m) {
            return err(SHARD_KEY_NOT_FOUND, "An upsert on a sharded collection must contain the shard key and have the simple collation when {multi: true}");
        }
        let known = !up || keeps_key(t, &m, get(s, b"u"));
        if many && !known {
            return err(INVALID_OPTIONS, "Multi-update operations are not allowed when updating the shard key field.");
        }
        Ok(if to.len() == 1 && known {
            Goal::One(to.into_iter().next().unwrap())
        } else if many {
            Goal::Each(to)
        } else {
            Goal::Search(to)
        })
    };
    find().unwrap_or_else(Goal::Fail)
}
impl<'a> R<'a, '_> {
    pub(super) fn write_command(&mut self, o: &mut Vec<u8>) -> Res<()> {
        let ns = self.cx.ns()?;
        let act = match self.cx.name {
            "insert" => Act::Insert,
            "update" => Act::Update,
            _ => Act::Delete,
        };
        let (docs, n) = self.cx.docs(act.names().1)?;
        self.cx.check_stmts(n)?;
        let mut all = vec![];
        for d in docs {
            if act != Act::Insert {
                crate::commands::cmd::statement(self.cx.name, d)?;
                crate::commands::cmd::no_order(d)?;
            }
            all.push(d);
        }
        let mut r = write(self.cx, &ns, act, &all, 0, false)?;
        // a shard that went away has ended the transaction, not only this statement: drivers begin again when the command says so
        if self.in_txn() {
            if let Some(i) = r.errors.iter().position(|e| crate::sharding::across::transient(e.1.code)) {
                return Err(r.errors.swap_remove(i).1);
            }
        }
        self.cx.tally.parts = n as u64;
        self.cx.tally.did = match act {
            Act::Insert => [r.n, 0, 0],
            Act::Update => [r.made.len() as i64, r.n - r.made.len() as i64, 0],
            Act::Delete => [0, 0, r.n],
        };
        let quiet = self.cx.silent();
        if act == Act::Update {
            o.int("nModified", if quiet { 0 } else { r.modified });
        }
        o.int("n", if quiet { 0 } else { r.n });
        if !r.made.is_empty() && !quiet {
            let a = o.begin_el(ARRAY, b"upserted");
            for (i, (at, id)) in r.made.iter().enumerate() {
                let d = o.begin_el(DOC, &idx(i));
                o.i32("index", *at as i32);
                o.raw(id.t, b"_id", &id.b);
                o.end(d);
            }
            o.end(a);
        }
        self.cx.write.failed |= !r.errors.is_empty();
        if let Some((_, e)) = r.errors.first() {
            crate::commands::diary::met(e, r.errors.len());
        }
        if !r.errors.is_empty() && !quiet {
            let a = o.begin_el(ARRAY, b"writeErrors");
            for (i, (at, e)) in r.errors.iter().enumerate() {
                let d = o.begin_el(DOC, &idx(i));
                o.i32("index", *at as i32);
                o.i32("code", e.code);
                o.extend_from_slice(&e.extra);
                o.str("errmsg", &e.msg);
                o.end(d);
            }
            o.end(a);
        }
        self.finish(&r, o);
        Ok(())
    }
    pub(super) fn finish(&self, r: &Outcome, o: &mut Vec<u8>) {
        if let Some(c) = &r.concern {
            o.doc("writeConcernError", c);
        }
        if !r.retried.is_empty() {
            o.raw(ARRAY, b"retriedStmtIds", &V::array(r.retried.iter().map(|n| V::i32(*n))).b);
        }
    }
}
/// Fields of a write command that say how all of its statements are carried out.
pub(super) fn put_how(cx: &Cx, name: &str, o: &mut Vec<u8>) {
    for e in iter(cx.body) {
        // an insert, which a bulkWrite or an upsert can lead to, has no variables
        if e.key == b"let" && name != "insert" || matches!(e.key, b"bypassDocumentValidation" | b"bypassEmptyTsReplacement" | b"rawData" | b"writeConcern" | b"lsid" | b"txnNumber" | b"autocommit" | b"startTransaction" | b"comment" | b"readConcern") {
            o.el(&e);
        }
    }
    mesh::put_left(o);
}

/// Carries out statements, of which the first is number `from` in its command. `each`: none of them is for many documents, and
/// what fails as a whole fails for each of them, so that what else was done still counts.
pub fn write(cx: &mut Cx, ns: &str, act: Act, all: &[&[u8]], from: usize, each: bool) -> Res<Outcome> {
    let mut job = Job::new(cx, ns, act, all, from, each);
    if job.makes && !job.each {
        have_db(job.m, ns)?;
    }
    while !job.todo.is_empty() {
        work::look()?;
        let Some(r) = job.place()? else { break };
        let mut round = job.share_out(&r);
        let sent = job.send(&r, &round);
        job.hear(&mut round, sent)?;
        job.search(&r, &mut round)?;
        job.give_away(&mut round)?;
        if !job.settle(r, round)? {
            break;
        }
    }
    Ok(job.out.in_order())
}
/// A write that goes on in rounds, until every statement has been carried out where its documents are.
struct Job<'j, 'a> {
    cx: &'j mut Cx<'a>,
    m: &'a Mesh,
    ns: &'j str,
    act: Act,
    all: &'j [&'j [u8]],
    from: usize,
    each: bool,
    /// The first error ends it.
    ordered: bool,
    /// It may add documents, so its database has to be there.
    makes: bool,
    /// A shard knows a statement again that it gets twice.
    retry: bool,
    /// Until then a round that met an old place, or no primary, is followed by another one.
    end: Instant,
    /// What is still to be done, each with its place in `all`.
    todo: VecDeque<(usize, Cow<'j, [u8]>)>,
    /// Where a statement for many documents still has to be done, if something moved after some shards had done theirs.
    left: HashMap<usize, Left>,
    /// How often a shard was not known.
    unknown: Cell<u32>,
    out: Outcome,
}
/// What one round does. Statements are named by their place in `Job::todo`.
#[derive(Default)]
struct Round {
    /// What each shard gets.
    lots: Vec<(String, Vec<usize>)>,
    /// Statements for one document that may be on any of these shards.
    searches: Vec<(usize, Vec<String>)>,
    /// Those that are done, or failed.
    gone: Vec<usize>,
    /// Something has to be sent again, as the place was not the right one.
    stale: bool,
    /// Which shards have done which statement for many documents.
    did: Vec<(usize, String)>,
    /// Its one statement is only for documents in these ranges.
    within: Option<Vec<Span>>,
}
/// What is left to do of a statement for many documents: ranges of the shard key of the collection with this epoch.
struct Left {
    epoch: Vec<u8>,
    spans: Vec<Span>,
}
impl Round {
    fn put(&mut self, shard: String, k: usize) {
        match self.lots.iter_mut().find(|l| l.0 == shard) {
            Some(l) => l.1.push(k),
            None => self.lots.push((shard, vec![k])),
        }
    }
}
impl<'j, 'a> Job<'j, 'a> {
    fn new(cx: &'j mut Cx<'a>, ns: &'j str, act: Act, all: &'j [&'j [u8]], from: usize, each: bool) -> Job<'j, 'a> {
        let m = cx.srv.cluster();
        let ordered = cx.ordered();
        let retry = get(cx.body, b"txnNumber").is_some() && get(cx.body, b"autocommit").is_none();
        let makes = act == Act::Insert || all.iter().any(|s| opt_bool(s, "upsert", false));
        // a transaction ends with it instead
        let each = each && !across::on();
        let mut job = Job { cx, m, ns, act, all, from, each, ordered, makes, retry, end: Instant::now() + mesh::PATIENCE, todo: VecDeque::new(), left: HashMap::new(), unknown: Cell::new(0), out: Outcome::default() };
        for (i, d) in all.iter().enumerate() {
            if act != Act::Insert || get(d, b"_id").is_some() {
                job.todo.push_back((i, (*d).into()));
                continue;
            }
            let mut buf = vec![];
            let r = cmd::ready(d, crate::storage::admit::How::AS_IS, &mut buf).map(|_| ());
            match r {
                Ok(()) => job.todo.push_back((i, buf.into())),
                Err(e) => {
                    job.out.errors.push((from + i, e));
                    if ordered {
                        break;
                    }
                }
            }
        }
        job
    }
    /// Where the collection is. None: nothing is left to do.
    fn place(&mut self) -> Res<Option<Arc<Route>>> {
        loop {
            let r = route(self.m, self.ns).and_then(|r| match r.home {
                None if self.makes && Instant::now() > self.end => err(NS_NOT_FOUND, format!("the database of {} is dropped again and again", self.ns)),
                None if self.makes => have_db(self.m, self.ns).map(|_| r), // it was dropped since this command began
                _ => Ok(r),
            });
            match r {
                Err(e) if self.each && !ends_all(&e) => {
                    let failed = self.todo.iter().take(if self.ordered { 1 } else { usize::MAX });
                    self.out.errors.extend(failed.map(|t| (self.from + t.0, e.clone())));
                    return Ok(None);
                }
                Err(e) => return Err(e),
                Ok(r) if r.home.is_some() => return Ok(Some(r)),
                Ok(_) if !self.makes => return Ok(None), // there is nothing to change
                Ok(_) => work::look()?,
            }
        }
    }
    /// A statement's filter, read by its collation or else the collection's.
    fn filter(&self, r: &Route, s: &[u8]) -> Res<M> {
        collation::set(cmd::collation(self.act.names().0, s)?.unwrap_or(r.rule()));
        let mut f = self.cx.filter(get(s, b"q"))?;
        if f.has_expr() {
            f.bind(&self.cx.vars(self.cx.body)?);
        }
        Ok(f)
    }
    fn goal(&self, r: &Route, s: &[u8]) -> Goal {
        match r.sharded() {
            None => Goal::One(r.seat().into()),
            Some(t) => goal(t, self.act, s, |s| self.filter(r, s)),
        }
    }
    /// The shards that have what is left of a statement that some have done, and the ranges. None: it is to be done as a whole.
    fn rest(&mut self, r: &Route, i: usize) -> Res<Option<(Vec<String>, Vec<Span>)>> {
        let Some(l) = self.left.get(&i) else { return Ok(None) };
        let Some(t) = r.sharded().filter(|t| t.epoch == l.epoch) else {
            self.left.remove(&i);
            return if self.act == Act::Delete {
                Ok(None) // (to delete what is gone does no harm)
            } else {
                err(QUERY_PLAN_KILLED, format!("{} got another shard key, or became another collection, during the update: a part of its documents has been updated, and it is not known which", self.ns))
            };
        };
        let mut to: Vec<String> = t.spans().filter(|(_, s)| l.spans.iter().any(|x| x.meets(s))).map(|(c, _)| c.shard.to_string()).collect();
        to.sort_unstable();
        to.dedup();
        Ok(Some((to, l.spans.clone())))
    }
    /// Which shard gets which statements in this round.
    fn share_out(&mut self, r: &Route) -> Round {
        let mut round = Round::default();
        let mut last: Option<String> = None;
        let mut size = 0;
        for (k, (i, d)) in self.todo.iter().enumerate() {
            // a client may fill its message to the last byte, and what is added here must fit as well: the rest goes next time
            size += d.len();
            if k > 0 && size > MOST {
                break;
            }
            if self.left.contains_key(i) {
                if k > 0 {
                    break; // (it goes alone)
                }
                let i = *i;
                match self.rest(r, i) {
                    Ok(Some((to, spans))) => {
                        if to.is_empty() {
                            round.gone.push(k);
                        }
                        to.into_iter().for_each(|s| round.put(s, k));
                        round.within = Some(spans);
                        break;
                    }
                    Ok(None) => return self.share_out(r),
                    Err(e) => {
                        self.out.errors.push((self.from + i, e));
                        round.gone.push(k);
                        break;
                    }
                }
            }
            let g = self.goal(r, d);
            if self.ordered {
                // what goes to one shard goes there together, up to the first that does not
                match (&last, &g) {
                    (None, Goal::One(s)) => last = Some(s.clone()),
                    (Some(a), Goal::One(b)) if a == b => {}
                    (None, _) => {}
                    _ => break,
                }
            }
            match g {
                Goal::One(s) => round.put(s, k),
                Goal::Each(v) => v.into_iter().for_each(|s| round.put(s, k)),
                Goal::Search(v) => round.searches.push((k, v)),
                Goal::Fail(e) => {
                    self.out.errors.push((self.from + i, e));
                    round.gone.push(k);
                }
            }
            if self.ordered && last.is_none() {
                break;
            }
        }
        round
    }
    /// Sends each shard its lot.
    fn send(&self, r: &Route, round: &Round) -> Vec<Res<mesh::Sent>> {
        let (name, list) = self.act.names();
        let (db, coll) = self.ns.split_once('.').unwrap_or((self.ns, ""));
        let one = |(shard, ks): &(String, Vec<usize>)| {
            let docs: Vec<u8> = ks.iter().flat_map(|&k| self.todo[k].1.iter().copied()).collect();
            let body = doc(|o| {
                o.str(name, coll);
                o.bool("ordered", self.ordered);
                put_how(self.cx, name, o);
                if get(self.cx.body, b"txnNumber").is_some() {
                    o.raw(ARRAY, b"stmtIds", &V::array(ks.iter().map(|&k| V::i32(self.cx.stmt(self.from + self.todo[k].0)))).b);
                }
                r.stamp(o);
                if let Some(w) = &round.within {
                    o.raw(ARRAY, b"_within", &V::array(w.iter().map(Span::to_v)).b);
                }
                permit::put_writer(self.cx, self.ns, o);
                self.m.put_common(o, db);
            });
            start(self.m, shard, &body, &[(list, &docs)], false, round.lots.len() > 1)
        };
        round.lots.iter().map(one).collect()
    }
    /// Is another round worth it after this error?
    fn once_more(&self, e: &Err) -> bool {
        // (a shard that is not known: one that was removed after this router last looked where things are, or added just now)
        let unknown = e.code == SHARD_NOT_FOUND && self.unknown.replace(self.unknown.get() + 1) < 3;
        (again(e.code) || unknown || self.retry && (mesh::lost(e.code) || mesh::deposed(e.code))) && Instant::now() < self.end
    }
    /// What the shards say to their lots.
    fn hear(&mut self, round: &mut Round, sent: Vec<Res<mesh::Sent>>) -> Res<()> {
        let lots = std::mem::take(&mut round.lots);
        for ((shard, ks), r) in lots.iter().zip(sent) {
            match r.and_then(|r| r.answer(LONG)).and_then(mesh::good) {
                Ok(d) => self.take(round, shard, ks, &d),
                Err(e) if self.once_more(&e) => round.stale = true,
                // a transaction is over when a shard is gone, whichever statement met it: the client has to be told so
                Err(e) if mesh::lost(e.code) && (across::on() || !self.each && lots.len() == 1 && self.out.nothing()) => return Err(labelled(e, self.retry)),
                Err(e) if mesh::lost(e.code) || self.each && !ends_all(&e) => {
                    for &k in ks.iter().take(if self.ordered { 1 } else { usize::MAX }) {
                        self.out.errors.push((self.from + self.todo[k].0, e.clone()));
                        round.gone.push(k);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    /// Counts what a shard has done of its lot.
    fn take(&mut self, round: &mut Round, shard: &str, ks: &[usize], d: &[u8]) {
        let at = |i: i64| self.from + self.todo[ks[i as usize]].0;
        self.out.count(d);
        for e in get(d, b"upserted").iter().flat_map(|a| a.items()) {
            let id = get(e.v, b"_id").unwrap_or(El::MISSING);
            self.out.made.push((at(opt_int(e.v, "index", 0)), V::new(id.t, id.v)));
        }
        let mut first = None;
        for e in get(d, b"writeErrors").iter().flat_map(|a| a.items()) {
            let i = opt_int(e.v, "index", 0);
            first.get_or_insert(i as usize);
            self.out.errors.push((at(i), mesh::stmt_error(&e)));
        }
        for (j, &k) in ks.iter().enumerate() {
            if self.ordered && first.is_some_and(|f| j > f) {
                break;
            }
            if self.many(&self.todo[k].1) {
                round.did.push((k, shard.into()));
            }
            round.gone.push(k);
        }
    }
    /// Carries out the statements whose document has to be looked for.
    fn search(&mut self, r: &Route, round: &mut Round) -> Res<()> {
        for (k, shards) in std::mem::take(&mut round.searches) {
            let (i, d) = &self.todo[k];
            match one_of(self.cx, self.m, self.ns, self.act, d, self.from + i, r, &shards, &mut self.out) {
                Ok(()) => round.gone.push(k),
                Err(e) if self.once_more(&e) => round.stale = true,
                Err(e) if ends_all(&e) || !self.each && (mesh::lost(e.code) || across::on() && across::transient(e.code)) => return Err(labelled(e, self.retry)),
                Err(e) => {
                    self.out.errors.push((self.from + i, e));
                    round.gone.push(k);
                }
            }
        }
        Ok(())
    }
    /// Gives documents to the shard that their new shard key belongs to.
    fn give_away(&mut self, round: &mut Round) -> Res<()> {
        while let Some(p) = self.out.errors.iter().position(|e| e.1.code == WOULD_CHANGE_OWNING_SHARD) {
            let (at, e) = self.out.errors.remove(p);
            if self.all.len() > 1 {
                self.out.errors.push((at, Err { code: INVALID_OPTIONS, msg: e.msg, extra: vec![] }));
                continue;
            }
            let stmt = self.retry.then(|| self.cx.stmt(at));
            match re_home(self.cx, self.m, self.ns, stmt, self.act.names().0, self.all[0], &e) {
                Ok(_) => (self.out.n, self.out.modified) = (1, 1),
                Err(e) if again(e.code) && !across::on() && Instant::now() < self.end => {
                    round.stale = true;
                    round.gone.clear();
                }
                Err(e) if ends_all(&e) || mesh::lost(e.code) || across::on() && across::transient(e.code) => return Err(labelled(e, self.retry)),
                Err(e) => self.out.errors.push((at, e)),
            }
        }
        Ok(())
    }
    /// Is this statement for all documents that match?
    fn many(&self, s: &[u8]) -> bool {
        match self.act {
            Act::Insert => false,
            Act::Update => opt_bool(s, "multi", false),
            Act::Delete => opt_int(s, "limit", 0) != 1,
        }
    }
    /// Takes out what is done. False: the write ends here.
    fn settle(&mut self, r: Arc<Route>, round: Round) -> Res<bool> {
        let Round { mut gone, stale, did, .. } = round;
        if stale {
            self.m.forget(self.ns);
            if across::on() && !did.is_empty() {
                // what has moved to a shard that is done would be skipped, and that shard cannot tell it from what it has changed
                return err(WRITE_CONFLICT, format!("{} moved between shards during the statement. Please retry the transaction.", self.ns));
            }
            crate::base::waits::pause(Duration::from_millis(2));
            self.note_done(&r, &did);
        }
        gone.sort_unstable();
        gone.dedup();
        // unless something has to be sent again, those that are done are the first ones
        if !stale && gone.last().is_none_or(|k| k + 1 == gone.len()) {
            self.todo.drain(..gone.len());
        } else {
            // a statement for many documents stays until it has been done wherever it is for
            let open: Vec<bool> = (0..self.todo.len()).map(|k| gone.binary_search(&k).is_err() || stale && self.goes_on(k)).collect();
            let mut it = open.iter();
            self.todo.retain(|_| *it.next().unwrap());
        }
        Ok(!self.ordered || self.out.errors.is_empty())
    }
    /// Notes of statements for many documents where they have been done: what moves from a shard that has not done one to another that has would be
    /// passed over otherwise, and what moves the other way would be changed twice.
    fn note_done(&mut self, r: &Route, did: &[(usize, String)]) {
        let Some(t) = r.sharded() else { return };
        for (k, shard) in did {
            let i = self.todo[*k].0;
            if !self.left.contains_key(&i) {
                let to = match self.goal(r, &self.todo[*k].1) {
                    Goal::Each(v) => v,
                    Goal::One(s) => vec![s],
                    _ => continue,
                };
                let spans = t.spans().filter(|(c, _)| to.iter().any(|s| **s == *c.shard)).map(|x| x.1).collect();
                self.left.insert(i, Left { epoch: t.epoch.clone(), spans });
            }
            let l = self.left.get_mut(&i).unwrap();
            let done: Vec<Span> = t.spans().filter(|(c, _)| *c.shard == **shard).map(|x| x.1).collect();
            l.spans = Span::without(std::mem::take(&mut l.spans), &done);
        }
    }
    /// Is there something left to do of a statement for many documents that some shards have done?
    fn goes_on(&self, k: usize) -> bool {
        let i = self.todo[k].0;
        self.left.get(&i).is_some_and(|l| !l.spans.is_empty()) && !self.out.errors.iter().any(|e| e.0 == self.from + i)
    }
}
impl Outcome {
    /// Has nothing been done, and nothing failed?
    fn nothing(&self) -> bool {
        self.n == 0 && self.errors.is_empty()
    }
    /// Adds what a shard's answer says of all its statements together.
    pub(super) fn count(&mut self, d: &[u8]) {
        self.n += opt_int(d, "n", 0);
        self.modified += opt_int(d, "nModified", 0);
        self.waited(d);
        self.retried.extend(get(d, b"retriedStmtIds").iter().flat_map(|a| a.items()).filter_map(|e| e.as_i64()).map(|n| n as i32));
    }
    /// Keeps the first complaint about the write concern.
    pub(super) fn waited(&mut self, d: &[u8]) {
        if let Some(c) = get(d, b"writeConcernError").filter(|c| c.t == DOC) {
            self.concern.get_or_insert(c.v.to_vec());
        }
    }
    /// By statement, and with one error for each.
    fn in_order(mut self) -> Outcome {
        self.errors.sort_by_key(|e| e.0);
        let mut each: Vec<Vec<(usize, Err)>> = vec![];
        for e in std::mem::take(&mut self.errors) {
            match each.last_mut() {
                Some(l) if l[0].0 == e.0 => l.push(e),
                _ => each.push(vec![e]),
            }
        }
        let one = |mut same: Vec<(usize, Err)>| if same.iter().all(|e| e.1.code == same[0].1.code) { same.swap_remove(0) } else { together(same) };
        self.errors = each.into_iter().map(one).collect();
        self.made.sort_by_key(|e| e.0);
        self
    }
}
/// The errors of several shards about one statement, as one.
pub(super) fn together(all: Vec<(usize, Err)>) -> (usize, Err) {
    let why: Vec<V> = all
        .iter()
        .map(|(i, e)| {
            V::own(
                DOC,
                doc(|o| {
                    o.i32("index", *i as i32);
                    o.i32("code", e.code);
                    o.str("errmsg", &e.msg);
                    o.extend_from_slice(&e.extra);
                }),
            )
        })
        .collect();
    let mut extra = vec![];
    let i = extra.begin_el(DOC, b"errInfo");
    extra.raw(ARRAY, b"causedBy", &V::array(why).b);
    extra.end(i);
    let msg = all.iter().map(|e| &e.1.msg[..]).collect::<Vec<_>>().join(" :: and :: ");
    (all[0].0, Err { code: MULTIPLE_ERRORS_OCCURRED, msg, extra })
}

/// Says that the client may send the command again.
pub(super) fn labelled(mut e: Err, retry: bool) -> Err {
    if retry && get(&doc(|o| o.extend_from_slice(&e.extra)), b"errorLabels").is_none() {
        e.extra.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
    }
    e
}

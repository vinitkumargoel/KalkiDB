//! Writes, each statement sent to the shards whose documents it is about.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::{self, Cx};
use crate::language::query::M;
use crate::sharding::route::{Route, Table};
use crate::sharding::{across, mesh};
use crate::types::bson::*;
use crate::types::collation;
use super::LONG;
use super::rehome::re_home;
use super::search::one_of;
use super::send::{R, again, have_db, route, start};
use super::session::put_common;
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
    pub(super) retried: Vec<i32>,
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
        Ok(if to.len() == 1 && (!up || t.pinned(&m)) {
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
        self.cx.parts = n as u64;
        self.cx.did = match act {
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
        self.cx.failed |= !r.errors.is_empty();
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
        if e.key == b"let" && name != "insert" || matches!(e.key, b"bypassDocumentValidation" | b"bypassEmptyTsReplacement" | b"writeConcern" | b"lsid" | b"txnNumber" | b"autocommit" | b"startTransaction" | b"comment" | b"readConcern") {
            o.el(&e);
        }
    }
    mesh::put_left(o);
}

/// Carries out statements, of which the first is number `from` in its command. `each`: none of them is for many documents, and
/// what fails as a whole fails for each of them, so that what else was done still counts.
pub fn write(cx: &mut Cx, ns: &str, act: Act, all: &[&[u8]], from: usize, each: bool) -> Res<Outcome> {
    let m = cx.srv.mesh.as_ref().unwrap();
    let each = each && !across::on(); // a transaction ends with it instead
    let ordered = cx.ordered();
    let mut out = Outcome::default();
    let mut todo: std::collections::VecDeque<(usize, std::borrow::Cow<[u8]>)> = Default::default();
    for (i, d) in all.iter().enumerate() {
        let mut buf = vec![];
        if act == Act::Insert && get(d, b"_id").is_none() {
            let r = cmd::ready(d, false, &mut buf);
            match r {
                Ok(_) => {}
                Err(e) => {
                    out.errors.push((from + i, e));
                    if ordered {
                        break;
                    }
                    continue;
                }
            }
            todo.push_back((i, buf.into()));
        } else {
            todo.push_back((i, (*d).into()));
        }
    }
    let makes = act == Act::Insert || all.iter().any(|s| opt_bool(s, "upsert", false));
    if makes && !each {
        have_db(m, ns)?;
    }
    let retry = get(cx.body, b"txnNumber").is_some() && get(cx.body, b"autocommit").is_none();
    let filter = |cx: &Cx, r: &Route, s: &[u8]| -> Res<M> {
        collation::set(cmd::collation(act.names().0, s)?.unwrap_or(r.rule()));
        let mut f = cx.filter(get(s, b"q"))?;
        if f.has_expr() {
            f.bind(&cx.vars(cx.body)?);
        }
        Ok(f)
    };
    let end = Instant::now() + mesh::PATIENCE;
    // which shards have done a statement for many documents already
    let mut done: std::collections::HashMap<usize, Vec<String>> = Default::default();
    while !todo.is_empty() {
        work::look()?;
        let r = route(m, ns).and_then(|r| match r.home {
            None if makes && Instant::now() > end => err(NS_NOT_FOUND, format!("the database of {ns} is dropped again and again")),
            None if makes => have_db(m, ns).map(|_| r), // it was dropped since this command began
            _ => Ok(r),
        });
        let r = match r {
            Err(e) if each && !cmd::ends_all(&e) => {
                out.errors.extend(todo.iter().take(if ordered { 1 } else { usize::MAX }).map(|t| (from + t.0, e.clone())));
                break;
            }
            r => r?,
        };
        if r.home.is_none() {
            if !makes {
                break; // there is nothing to change
            }
            continue;
        }
        let aim = |s: &[u8]| match r.sharded() {
            None => Goal::One(r.seat().into()),
            Some(t) => goal(t, act, s, |s| filter(cx, &r, s)),
        };
        let mut lots: Vec<(String, Vec<usize>)> = vec![];
        let mut searches = vec![];
        let mut gone = vec![];
        let mut put = |s: String, k: usize| match lots.iter_mut().find(|l| l.0 == s) {
            Some(l) => l.1.push(k),
            None => lots.push((s, vec![k])),
        };
        let mut last: Option<String> = None;
        let mut size = 0;
        for (k, (i, d)) in todo.iter().enumerate() {
            // a client may fill its message to the last byte, and what is added here must fit as well: the rest goes next time
            size += d.len();
            if k > 0 && size > MOST {
                break;
            }
            let g = aim(d);
            if ordered {
                // what goes to one shard goes there together, up to the first that does not
                match (&last, &g) {
                    (None, Goal::One(s)) => last = Some(s.clone()),
                    (Some(a), Goal::One(b)) if a == b => {}
                    (None, _) => {}
                    _ => break,
                }
            }
            match g {
                Goal::One(s) => put(s, k),
                Goal::Each(v) => {
                    let had = done.get(i);
                    let left: Vec<String> = v.into_iter().filter(|s| !had.is_some_and(|h| h.contains(s))).collect();
                    if left.is_empty() {
                        gone.push(k);
                    }
                    left.into_iter().for_each(|s| put(s, k));
                }
                Goal::Search(v) => searches.push((k, v)),
                Goal::Fail(e) => {
                    out.errors.push((from + i, e));
                    gone.push(k);
                }
            }
            if ordered && last.is_none() {
                break;
            }
        }
        // each shard gets its lot
        let mut sent = vec![];
        for (s, ks) in &lots {
            let docs: Vec<u8> = ks.iter().flat_map(|&k| todo[k].1.iter().copied()).collect();
            let body = doc(|o| {
                o.str(act.names().0, ns.split_once('.').map_or("", |x| x.1));
                o.bool("ordered", ordered);
                put_how(cx, act.names().0, o);
                if get(cx.body, b"txnNumber").is_some() {
                    o.raw(ARRAY, b"stmtIds", &V::array(ks.iter().map(|&k| V::i32(cx.stmt(from + todo[k].0)))).b);
                }
                r.stamp(o);
                put_common(o, ns.split('.').next().unwrap());
            });
            sent.push(start(m, s, &body, &[(act.names().1, &docs)], false));
        }
        let mut stale = false;
        for ((s, ks), r) in lots.iter().zip(sent) {
            let d = match r.and_then(|r| r.answer(LONG)).and_then(mesh::good) {
                Err(e) if again(e.code) && Instant::now() < end => {
                    stale = true;
                    continue;
                }
                Err(e) if retry && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => {
                    stale = true;
                    continue;
                }
                // a transaction is over when a shard is gone, whichever statement met it: the client has to be told so
                Err(e) if mesh::lost(e.code) && (across::on() || !each && sent_nothing(&lots, &out)) => return Err(labelled(e, retry)),
                Err(e) if mesh::lost(e.code) || each && !cmd::ends_all(&e) => {
                    for &k in ks {
                        out.errors.push((from + todo[k].0, e.clone()));
                        gone.push(k);
                        if ordered {
                            break;
                        }
                    }
                    continue;
                }
                Err(e) => return Err(e),
                Ok(d) => d,
            };
            out.n += opt_int(&d, "n", 0);
            out.modified += opt_int(&d, "nModified", 0);
            for e in get(&d, b"upserted").iter().flat_map(|a| a.items()) {
                let id = get(e.v, b"_id").unwrap_or(El::MISSING);
                out.made.push((from + todo[ks[opt_int(e.v, "index", 0) as usize]].0, V::new(id.t, id.v)));
            }
            let mut first = None;
            for e in get(&d, b"writeErrors").iter().flat_map(|a| a.items()) {
                let at = opt_int(e.v, "index", 0) as usize;
                first.get_or_insert(at);
                out.errors.push((from + todo[ks[at]].0, mesh::stmt_error(&e)));
            }
            if let Some(c) = get(&d, b"writeConcernError").filter(|c| c.t == DOC) {
                out.concern.get_or_insert(c.v.to_vec());
            }
            out.retried.extend(get(&d, b"retriedStmtIds").iter().flat_map(|a| a.items()).filter_map(|e| e.as_i64()).map(|n| n as i32));
            for (j, &k) in ks.iter().enumerate() {
                if ordered && first.is_some_and(|f| j > f) {
                    break;
                }
                done.entry(todo[k].0).or_default().push(s.clone());
                gone.push(k);
            }
        }
        for (k, shards) in searches {
            let (i, d) = &todo[k];
            match one_of(cx, m, ns, act, d, from + i, &r, &shards, &mut out) {
                Ok(()) => gone.push(k),
                Err(e) if again(e.code) && Instant::now() < end => stale = true,
                Err(e) if retry && (mesh::lost(e.code) || mesh::deposed(e.code)) && Instant::now() < end => stale = true,
                Err(e) if cmd::ends_all(&e) || !each && (mesh::lost(e.code) || across::on() && across::transient(e.code)) => return Err(labelled(e, retry)),
                Err(e) => {
                    out.errors.push((from + i, e));
                    gone.push(k);
                }
            }
        }
        while let Some(p) = out.errors.iter().position(|e| e.1.code == WOULD_CHANGE_OWNING_SHARD) {
            let (at, e) = out.errors.remove(p);
            if all.len() > 1 {
                out.errors.push((at, Err { code: INVALID_OPTIONS, msg: e.msg, extra: vec![] }));
                continue;
            }
            match re_home(cx, m, ns, retry.then(|| cx.stmt(at)), act.names().0, all[0], &e) {
                Ok(_) => (out.n, out.modified) = (1, 1),
                Err(e) if again(e.code) && !across::on() && Instant::now() < end => {
                    stale = true;
                    gone.clear();
                    done.clear();
                }
                Err(e) if cmd::ends_all(&e) || mesh::lost(e.code) || across::on() && across::transient(e.code) => return Err(labelled(e, retry)),
                Err(e) => out.errors.push((at, e)),
            }
        }
        let many = |d: &[u8]| act != Act::Insert && if act == Act::Update { opt_bool(d, "multi", false) } else { opt_int(d, "limit", 0) != 1 };
        if stale {
            m.forget(ns);
            if across::on() && todo.iter().any(|(i, d)| many(d) && done.contains_key(i)) {
                // what has moved to a shard that is done would be skipped, and that shard cannot tell it from what it has changed
                return err(crate::base::err::WRITE_CONFLICT, format!("{ns} moved between shards during the statement. Please retry the transaction."));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        gone.sort_unstable();
        gone.dedup();
        // unless something has to be sent again, those that are done are the first ones
        if !stale && gone.last().is_none_or(|k| k + 1 == gone.len()) {
            todo.drain(..gone.len());
            if ordered && !out.errors.is_empty() {
                break;
            }
            continue;
        }
        // a statement for many documents stays until every shard it is for has done it
        let r = if each { r } else { route(m, ns)? };
        let open: Vec<bool> = (0..todo.len())
            .map(|k| {
                if gone.binary_search(&k).is_err() {
                    return true;
                }
                let (i, d) = &todo[k];
                stale
                    && many(d)
                    && r.sharded().is_some_and(|t| if let Goal::Each(v) = goal(t, act, d, |s| filter(cx, &r, s)) { v.iter().any(|s| !done.get(i).is_some_and(|h| h.contains(s))) } else { false })
                    && !out.errors.iter().any(|e| e.0 == from + i)
            })
            .collect();
        let mut it = open.iter();
        todo.retain(|_| *it.next().unwrap());
        if ordered && !out.errors.is_empty() {
            break;
        }
    }
    out.errors.sort_by_key(|e| e.0);
    for mut same in std::mem::take(&mut out.errors).into_iter().fold(vec![], |mut v: Vec<Vec<(usize, Err)>>, e| {
        match v.last_mut() {
            Some(l) if l[0].0 == e.0 => l.push(e),
            _ => v.push(vec![e]),
        }
        v
    }) {
        out.errors.push(if same.iter().all(|e| e.1.code == same[0].1.code) { same.swap_remove(0) } else { together(same) });
    }
    out.made.sort_by_key(|e| e.0);
    Ok(out)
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

pub(super) fn sent_nothing(lots: &[(String, Vec<usize>)], out: &Outcome) -> bool {
    lots.len() == 1 && out.n == 0 && out.errors.is_empty()
}
/// Says that the client may send the command again.
pub(super) fn labelled(mut e: Err, retry: bool) -> Err {
    if retry && get(&doc(|o| o.extend_from_slice(&e.extra)), b"errorLabels").is_none() {
        e.extra.raw(ARRAY, b"errorLabels", &V::array([V::str("RetryableWriteError")]).b);
    }
    e
}

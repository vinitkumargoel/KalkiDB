//! Cursors: keeping one, its further batches (getMore), and ending it (killCursors).
use crate::{sharding::router, sharding::shard};
use crate::base::{chance, clock, report, work};
use crate::base::cluster_part::{self, Part};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::commands::{failpoint, status};
use crate::commands::cmd::context::{Cx, shown};
use crate::commands::cmd::Server;
use crate::commands::cmd::dispatch::BUDGET;
use crate::commands::cmd::wire::LONG;
use crate::commands::rights::{self, On};
use crate::engine::exec::{self, Cursor};
use crate::language::{expr, meta};
use crate::language::project::Proj;
use crate::language::query::M;
use crate::network::news::{self, Place};
use crate::pipeline::{agg::Agg, feed::Feed};
use crate::storage::txn;
use crate::storage::mvcc::View;
use crate::types::bson::*;
use crate::types::collation::{self, Rule};
use crate::storage::store::Coll;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};
const BATCH_BYTES: usize = 16 << 20;
pub enum Kind {
    /// Cursors of other servers, and a projection still to be done, with the filter if it needs that.
    Far(Box<router::Merge>, Option<Proj>, M),
    Find(Box<Cursor>, Option<Proj>),
    Agg(Box<Agg>),
    List(Vec<Vec<u8>>, usize),
}
/// An open cursor between batches.
pub struct Cur {
    /// On a shard: what it goes by to tell which documents are the shard's.
    place: Option<shard::Place>,
    pub kind: Kind,
    pub ns: String,
    pub(super) db: String,
    pub owner: Owner,
    /// Those users themselves: one who was made again under the same name is somebody else.
    pub(super) ids: Vec<[u8; 16]>,
    /// The rights it took to open it, which every further batch needs again.
    pub(super) needs: Vec<(rights::Place, rights::Acts)>,
    /// The id of the session it was opened in.
    pub session: Option<Vec<u8>>,
    /// Whose session that is, where a router has opened it for a user.
    pub(super) acts_for: Option<Vec<u8>>,
    pub used: Instant,
    pub(super) born: Instant,
    /// Batches so far. 0: it was never kept.
    pub(super) batches: u32,
    /// What is left of the time that its command allowed for all batches together.
    pub(super) left: Option<Duration>,
    /// How many documents it gave.
    pub(super) given: i64,
    pub keep: bool,
    pub(super) light: bool,
    /// Bytes that each document of the last batch took.
    pub(super) each: usize,
    /// $$NOW, which stays the same for all batches.
    pub(super) now: i64,
    /// It goes on when all has been given; and a getMore waits for more.
    pub(super) tails: bool,
    pub waits: bool,
    pub(super) plan: String,
    pub(super) command: Vec<u8>,
    /// The snapshot it reads, unless that is its transaction's.
    pub(super) view: Option<View>,
    /// The time of that, or the one that all shards read at.
    pub(super) at: Option<u64>,
    /// Its documents tell a router what `$meta` asks for.
    pub(super) tells: bool,
    /// The transaction it was opened in.
    pub(super) txn: Option<i64>,
    /// The API parameters it was opened with.
    pub(super) api: String,
    /// The collation it compares with.
    pub(super) rule: Rule,
    /// What a router tells the shards of how to read and write for it.
    pub(super) options: Vec<u8>,
    /// A document that didn't fit into the last batch.
    pub(super) held: Vec<u8>,
    /// What it holds of the memory that all queries share.
    pub(super) takes: work::Idle,
}
impl Cur {
    /// Does it belong to one of these users?
    pub fn is_of(&self, which: impl Fn(&[u8; 16]) -> bool) -> bool {
        self.ids.iter().any(which)
    }
}
/// Writes the first batch and keeps the cursor when there may be more.
pub fn open_cursor(cx: &mut Cx, kind: Kind, ns: String, batch: usize, single: bool, light: bool, o: &mut Vec<u8>) -> Res<()> {
    let keep = opt_bool(cx.body, "noCursorTimeout", false);
    let tails = match &kind {
        Kind::Agg(a) => a.tails(),
        Kind::Find(c, _) => c.follows(),
        Kind::Far(m, ..) => m.waits(),
        _ => false,
    };
    let mut cur = Box::new(Cur {
        place: crate::sharding::shard::route(),
        ns,
        db: cx.db.into(),
        owner: cx.sess.users.clone(),
        ids: cx.sess.ids.clone(),
        needs: vec![],
        session: get(opt_doc(cx.body, "lsid"), b"id").map(|i| i.v.to_vec()),
        acts_for: get(cx.body, b"lsid").filter(|s| s.t == DOC && get(s.v, b"uid").is_some()).map(|s| txn::owner(&cx.sess.users, s.v)),
        used: Instant::now(),
        born: Instant::now(),
        batches: 0,
        left: None,
        given: 0,
        keep,
        light: if tails && matches!(kind, Kind::Agg(_)) { brief(cx.body) } else { light || tails },
        kind,
        each: 0,
        now: expr::now(),
        tails,
        waits: tails && (cx.name == "aggregate" || opt_bool(cx.body, "awaitData", false)),
        plan: String::new(),
        command: vec![],
        at: if router::on() { router::moment() } else { cx.run.view.as_ref().filter(|v| v.told).map(|v| v.snap.ts) },
        view: cx.run.view.clone().filter(|v| v.txn.is_none()),
        tells: cluster_part::part() == Part::Shard && get(cx.body, b"_asks").is_some(),
        txn: txn_number(cx.body),
        api: cx.api(),
        rule: collation::current(),
        options: router::options(),
        held: vec![],
        takes: work::Idle::default(),
    });
    let c = o.begin_el(DOC, b"cursor");
    let (ns, time) = (cur.ns.clone(), cur.at);
    let bulk = cx.name == "bulkWrite";
    let lead = cx.name.starts_with("list") || bulk || matches!(&cur.kind, Kind::Agg(a) if a.lead); // these name the cursor before its documents, as in MongoDB
    let mut at = 0;
    if lead {
        o.i64("id", 0);
        at = o.len() - 8;
        if !bulk {
            o.str("ns", &ns);
        }
    }
    let a = o.begin_el(ARRAY, b"firstBatch");
    let more = batch == 0 && !single && !matches!(&cur.kind, Kind::List(v, _) if v.is_empty()) || cur.fill(cx, batch, None, o)?;
    o.end(a);
    let resume = if let Kind::Agg(a) = &cur.kind { a.token() } else { None };
    let mut id = 0;
    if more && !single {
        id = (chance::random_u64() >> 1) as i64;
        if cx.srv.auth {
            cur.needs = if cx.name == "find" { vec![(rights::Place::Ns(cx.db.into(), cx.arg.as_str().unwrap_or("").into()), rights::action("find").unwrap_or_default())] } else { std::mem::take(&mut cx.needs) };
        }
        cur.plan = cx.run.planned.summary.clone();
        // the profiler may be turned on while the cursor is open
        cur.command = shown(cx.command, cx.body);
        cx.record.cursor.0 = id;
        cur.batches = 1;
        cur.left = cx.run.limits.deadline.filter(|_| !cur.waits).map(|d| d.saturating_duration_since(Instant::now()));
        cur.rest();
        cur.takes.grow(work::mine() - cx.began_with);
        let waits = cur.waits;
        if waits && router::on() {
            room_for_stream(cx.srv, &cur.owner)?;
        }
        cx.srv.cursors.lock().unwrap().insert(id, cur);
        end_many(cx.srv, waits);
        cx.stats.add(status::CURSORS, 1);
        cx.tally.open = true;
    }
    if let Some(t) = resume {
        t.put("postBatchResumeToken", o);
    }
    if lead {
        o[at..at + 8].copy_from_slice(&id.to_le_bytes());
    } else {
        o.i64("id", id);
    }
    if !lead || bulk {
        o.str("ns", &ns);
    }
    if let Some(t) = time.filter(|_| cx.run.planned.summary != "EOF") {
        o.raw(TS, b"atClusterTime", &t.to_le_bytes());
    }
    o.end(c);
    varies(o);
    shard::tell_rule(cx, o);
    Ok(())
}
/// Is what a stream does with each event over in no time? Network threads do only such streams themselves. Others are for the threads that may
/// take longer, where they are listed and can be ended like any other command.
fn brief(body: &[u8]) -> bool {
    /// A longer list of stages may take a while with every event, whatever is in it.
    const SHORT: usize = 16 << 10;
    let Some(p) = get(body, b"pipeline") else { return false };
    p.v.len() <= SHORT
        && p.items().skip(1).all(|s| {
            let Some(e) = iter(s.v).next().filter(|_| s.t == DOC) else { return false };
            match e.key {
                b"$match" => plain_filter(&e),
                b"$project" | b"$set" | b"$addFields" | b"$unset" | b"$_hide" => no_operators(&e),
                b"$changeStreamSplitLargeEvent" => true,
                _ => false,
            }
        })
}
/// A filter that compares fields with values and no more.
fn plain_filter(e: &El) -> bool {
    const PLAIN: [&[u8]; 13] = [b"$and", b"$or", b"$nor", b"$not", b"$eq", b"$ne", b"$gt", b"$gte", b"$lt", b"$lte", b"$in", b"$nin", b"$exists"];
    match e.t {
        DOC | ARRAY => e.items().all(|x| (e.t == ARRAY || x.key.first() != Some(&b'$') || PLAIN.contains(&x.key)) && plain_filter(&x)),
        t => t != REGEX,
    }
}
fn no_operators(e: &El) -> bool {
    !matches!(e.t, DOC | ARRAY) || e.items().all(|x| (e.t == ARRAY || x.key.first() != Some(&b'$')) && no_operators(&x))
}
/// Tells a router not to keep the answer for the next time it asks the same.
fn varies(o: &mut Vec<u8>) {
    if work::varied() && cluster_part::part() == Part::Shard {
        o.bool("_varies", true);
    }
}
/// The number of the transaction a command belongs to.
fn txn_number(b: &[u8]) -> Option<i64> {
    get(b, b"autocommit").and_then(|_| get(b, b"txnNumber")).and_then(|n| n.as_i64())
}
impl Drop for Cur {
    fn drop(&mut self) {
        if self.batches > 0 {
            status::cursor_ends(self.born.elapsed().as_secs(), self.batches > 1);
        }
    }
}
impl Cur {
    /// Will be left alone until the client asks for more.
    fn rest(&mut self) {
        match &mut self.kind {
            Kind::Find(c, _) => c.rest(),
            Kind::Agg(a) => a.cursor.iter_mut().for_each(Cursor::rest),
            _ => {}
        }
    }
    /// Adds up to n documents to the array being written. False at the end.
    fn fill(&mut self, cx: &mut Cx, n: usize, wait: Option<i64>, o: &mut Vec<u8>) -> Res<bool> {
        // MongoDB counts what comes before the documents too
        let head = match (&self.kind, self.batches) {
            (_, 1..) => 57,
            (Kind::Find(..), _) => 58,
            _ => 53,
        };
        let start = o.len();
        let tells = self.tells;
        // With little memory replies are smaller, as many clients may be slow to take theirs. The next batch has the rest, if there is one.
        let most = BATCH_BYTES.min((work::machine() / 32).max(1 << 20) as usize);
        let last = || cx.name == "find" && opt_bool(cx.body, "singleBatch", false);
        let most = if most < BATCH_BYTES && last() { BATCH_BYTES } else { most };
        let full = |o: &[u8], doc: usize| o.len() - start + doc + head > most;
        let mut i = 0;
        if n == 0 {
            return Ok(!matches!(&self.kind, Kind::List(v, _) if v.is_empty()));
        }
        let db = &cx.srv.db;
        let more = match &mut self.kind {
            Kind::Find(c, p) => {
                let m = if p.is_some() { c.filter().clone() } else { M::True };
                let rids = c.rids;
                if !self.held.is_empty() {
                    o.raw(DOC, &idx(i), &self.held);
                    i += 1;
                    if i == n {
                        self.held.clear();
                        cx.tally.nret = 1;
                        self.given += 1;
                        return Ok(!c.done);
                    }
                }
                let mut left = vec![];
                let cmd = if cx.name == "getMore" { "getMore" } else { "find" };
                c.each(db, &mut cx.run, &mut |rid, d| {
                    crate::base::spare::room(o, d.len() + 64);
                    let before = o.len();
                    o.raw(DOC, &idx(i), &[]);
                    let at = o.len();
                    exec::emit(d, p, &m, o)?;
                    if rids {
                        o.pop();
                        o.i64("$recordId", rid as i64 + 1);
                        o.end(at);
                    }
                    if tells {
                        meta::tag(o, at, &meta::now());
                    }
                    if i > 0 && full(&o[..before], o.len() - at) {
                        left = o.split_off(at);
                        o.truncate(before);
                        return Ok(false);
                    }
                    if i > 0 && o.len() - start > LONG {
                        work::pool()?; // a first batch can still start over there
                    }
                    i += 1;
                    Ok(i < n)
                })
                .map_err(|e| e.during(cmd, &self.ns))?;
                self.held = left;
                self.each = (o.len() - start) / i.max(1);
                !c.done || !self.held.is_empty()
            }
            Kind::Agg(a) => {
                let cmd = if cx.name == "getMore" { "getMore" } else { "aggregate" };
                let mut env = cx.srv.env(&mut cx.run, &self.db);
                a.tells = tells;
                let more = loop {
                    if i >= n {
                        // a stream that has come to its end says so in the next batch
                        break a.tails() || !a.finished();
                    }
                    let d = match a.next(&mut env, n - i) {
                        Ok(Some(d)) => d,
                        Ok(None) => break a.dry,
                        Err(e) if i > 0 => {
                            a.keep(e).map_err(|e| e.during(cmd, &self.ns))?;
                            break true;
                        }
                        Err(e) => return Err(e.during(cmd, &self.ns)),
                    };
                    if i > 0 && full(o, d.len()) {
                        break true;
                    }
                    crate::base::spare::room(o, d.len() + 64);
                    o.raw(DOC, &idx(i), d);
                    if tells {
                        let at = o.len() - d.len();
                        meta::tag(o, at, a.known());
                    }
                    a.took();
                    i += 1;
                };
                a.rest();
                more
            }
            Kind::Far(m, p, met) => {
                let mut left = std::mem::take(&mut self.held);
                if !left.is_empty() {
                    o.raw(DOC, &idx(i), &left);
                    left.clear();
                    i += 1;
                }
                let more = i >= n
                    || m.each(n - i, wait.filter(|_| i == 0), &mut |d| {
                        let before = o.len();
                        o.raw(DOC, &idx(i), &[]);
                        let at = o.len();
                        exec::emit(d, p, met, o)?;
                        if i > 0 && full(&o[..before], o.len() - at) {
                            left = o.split_off(at);
                            o.truncate(before);
                            return Ok(false);
                        }
                        i += 1;
                        Ok(i < n)
                    })?;
                self.held = left;
                more || !self.held.is_empty()
            }
            Kind::List(v, at) => {
                while i < n && *at < v.len() && (i == 0 || !full(o, v[*at].len())) {
                    o.raw(DOC, &idx(i), &v[*at]);
                    *at += 1;
                    i += 1;
                }
                *at < v.len()
            }
        };
        cx.tally.nret = i as i64;
        self.given += i as i64;
        Ok(more)
    }
    /// May a batch of up to n documents take long to put together? The size of the documents is a guess.
    fn long(&self, n: usize) -> bool {
        match &self.kind {
            Kind::Find(c, _) if self.light && !self.tails => {
                let (count, bytes) = c.size;
                let most = if c.left < 0 { count } else { count.min(c.left as usize) };
                let n = most.min(n);
                n > BUDGET as usize || n.saturating_mul(self.each.max(bytes / count.max(1))) > LONG
            }
            _ => !self.light,
        }
    }
    /// What currentOp tells about it. `op`: the operation that reads on with it.
    fn about(&self, id: i64, op: Option<i64>) -> Vec<u8> {
        let ago = |t: Instant| clock::now_ms() - t.elapsed().as_millis() as i64;
        doc(|o| {
            o.i64("cursorId", id);
            o.raw(DATE, b"createdDate", &ago(self.born).to_le_bytes());
            o.raw(DATE, b"lastAccessDate", &ago(self.used).to_le_bytes());
            o.i64("nDocsReturned", self.given);
            o.i64("nBatchesReturned", self.batches as i64);
            o.bool("noCursorTimeout", self.keep);
            o.bool("tailable", self.tails);
            o.bool("awaitData", self.waits);
            o.doc("originatingCommand", &self.command);
            if let Some(op) = op {
                o.i64("operationUsingCursorId", op);
            }
            if let Kind::Agg(a) = &self.kind
                && let Some(t) = a.token()
            {
                let x = o.begin_el(DOC, b"changeStreams");
                o.raw(TS, b"optime", &t.ts.to_le_bytes());
                o.end(x);
            }
        })
    }
    /// How a session's key names its user.
    pub fn uid(&self) -> Vec<u8> {
        self.acts_for.clone().unwrap_or_else(|| txn::user_of(&self.owner))
    }
    fn summary(&self) -> &str {
        if self.plan.is_empty() { "QUEUED_DATA" } else { &self.plan }
    }
    /// The entry of $currentOp for a cursor that nobody uses just now.
    pub fn idle(&self, id: i64, me: &str) -> Vec<u8> {
        doc(|o| {
            o.str("type", "idleCursor");
            o.str("host", me);
            o.str("ns", &self.ns);
            if let Some(s) = &self.session {
                let x = o.begin_el(DOC, b"lsid");
                o.raw(BIN, b"id", s);
                o.raw(BIN, b"uid", &[&[32, 0, 0, 0, 0][..], &self.uid()].concat());
                o.end(x);
            }
            if !self.owner.is_empty() {
                crate::commands::admin::put_users(o, "effectiveUsers", &self.owner);
            }
            o.str("planSummary", self.summary());
            o.doc("cursor", &self.about(id, None));
        })
    }
}
pub(super) fn get_more(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    read_on(cx, o).map_err(|e| {
        // it was not the command that somebody ended, but its cursor: while it was reading, or waiting for more
        let ended = e.code == INTERRUPTED && cx.srv.ops.find(|i| i.conn == cx.sess.id).is_some_and(|i| i.cursor_killed.load(SeqCst));
        if ended || e.code == CURSOR_NOT_FOUND && cx.waited() {
            return fault(CURSOR_KILLED, "Executor error during getMore :: caused by :: operation was interrupted");
        }
        e
    })
}
fn read_on(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let id = match cx.arg {
        e if e.t == I64 => e.as_i64().unwrap(),
        e if e.t == NULL => return err(IDL_FAILED_TO_PARSE, "BSON field 'getMore.getMore' is missing but a required field"),
        e => return err(TYPE, format!("BSON field 'getMore.getMore' is the wrong type '{}', expected type 'long'", type_name(e.t))),
    };
    match opt_str(cx.body, "collection") {
        Some("") => return err(INVALID_NAMESPACE, "Collection names cannot be empty"),
        Some(c) if c.starts_with('.') => return err(INVALID_NAMESPACE, format!("Collection names cannot start with '.': {c}")),
        Some(c) if c.contains('\0') => return err(INVALID_NAMESPACE, "Collection names cannot have embedded null characters"),
        Some(_) => {}
        None => return err(IDL_FAILED_TO_PARSE, "BSON field 'getMore.collection' is missing but a required field"),
    }
    let batch = match opt_int(cx.body, "batchSize", 0) {
        0 => usize::MAX,
        n if n < 0 => return bad("Batch size for getMore must be nonnegative"),
        n => n as usize,
    };
    let turn = cx.srv.news.turn.load(SeqCst);
    let mut cur = take(cx, id, batch)?;
    // for a cursor that waits for more, the time limit is how long
    let wait = get(cx.body, b"maxTimeMS").and_then(|e| e.as_i64()).filter(|n| *n > 0).map(|n| Duration::from_millis(n as u64));
    resume(cx, id, &mut cur)?;
    // before it looks, so that nothing is missed that comes meanwhile
    let stands = match &cur.kind {
        Kind::Find(c, _) if cur.waits && cur.view.is_none() => c.stands(),
        _ => None,
    };
    if router::on() {
        router::resume(&cur.options, cx.body);
    }
    let c = o.begin_el(DOC, b"cursor");
    let a = o.begin_el(ARRAY, b"nextBatch");
    let more = cur.fill(cx, batch, wait.map(|w| w.as_millis() as i64), o)?;
    crate::sharding::shard::still(cur.place.as_deref(), false)?;
    o.end(a);
    if let Kind::Agg(a) = &cur.kind {
        if let Some(t) = a.token() {
            t.put("postBatchResumeToken", o);
        }
        if a.invalidated() && !more {
            o.bool("invalidated", true);
        }
    }
    o.i64("id", if more { id } else { 0 });
    o.str("ns", &cur.ns);
    if let Some(t) = cur.at {
        o.raw(TS, b"atClusterTime", &t.to_le_bytes());
    }
    o.end(c);
    varies(o);
    if more { put_back(cx, id, cur, wait, turn, stands) } else { Ok(()) }
}
/// Takes a cursor out of the list, for the command that reads on with it.
fn take(cx: &mut Cx, id: i64, batch: usize) -> Res<Box<Cur>> {
    let mut all = cx.srv.cursors.lock().unwrap();
    let Some(c) = all.get(&id) else { return err(CURSOR_NOT_FOUND, format!("cursor id {id} not found")) };
    is_for(cx, id, c)?;
    let long = c.long(batch);
    if long {
        cx.run.heavy()?; // before the cursor moves: a batch cannot start over
    } else if !cx.run.pooled() && matches!(c.kind, Kind::Find(..)) {
        // later it would have to wait for the collection however long that takes
        let ns = c.ns.clone();
        if let Some(c) = cx.srv.db.any(&ns)? {
            drop(c.look()?);
        }
    }
    let bulky = long && c.light;
    let cur = all.remove(&id).unwrap();
    drop(all);
    // an application's own threads are as many as it wants
    if bulky && !cfg!(feature = "embed") {
        work::bulky()?;
    }
    Ok(cur)
}
/// Does this getMore come from the user, session, transaction and collection that the cursor belongs to?
fn is_for(cx: &Cx, id: i64, c: &Cur) -> Res<()> {
    if cx.srv.auth && (c.owner != cx.sess.users || c.ids != cx.sess.ids) {
        return err(UNAUTHORIZED, format!("cursor id {id} was not created by the authenticated user"));
    }
    if c.ns != format!("{}.{}", cx.db, opt_str(cx.body, "collection").unwrap_or("")) {
        return err(UNAUTHORIZED, format!("Requested getMore on namespace '{}.{}', but cursor belongs to a different namespace {}", cx.db, opt_str(cx.body, "collection").unwrap_or(""), c.ns));
    }
    if cx.srv.auth && !cx.still(&c.needs) {
        return err(UNAUTHORIZED, format!("not authorized for getMore with cursor id {id}"));
    }
    let mine = get(opt_doc(cx.body, "lsid"), b"id").map(|i| i.v);
    let router = crate::sharding::router::on();
    if c.session.as_deref() != mine {
        if cx.srv.auth {
            let user = crate::base::base64::base64(&txn::user_of(&cx.sess.users));
            let show = |s: Option<&[u8]>| s.map_or("none".into(), |s| format!("{} - {user} -  - ", crate::base::hash::uuid_text(&s[5.min(s.len())..])));
            return err(UNAUTHORIZED, format!("Cursor session id ({}) is not the same as the operation context's session id ({})", show(c.session.as_deref()), show(mine)));
        }
        let show = |s: &[u8]| hex(&s[5.min(s.len())..]);
        let [new, old, other] = if router { [50799, 50800, 50801] } else { [50736, 50737, 50738] };
        return match (&c.session, mine) {
            (None, Some(m)) => err(new, format!("Cannot run getMore on cursor {id}, which was not created in a session, in session {}", show(m))),
            (Some(s), None) => err(old, format!("Cannot run getMore on cursor {id}, which was created in session {}, without an lsid", show(s))),
            (s, m) => err(other, format!("Cannot run getMore on cursor {id}, which was created in session {}, in session {}", show(s.as_deref().unwrap_or(&[])), show(m.unwrap_or(&[])))),
        };
    }
    let mine = txn_number(cx.body);
    if c.txn != mine {
        let [new, old, other] = if router { [50802, 50803, 50804] } else { [50739, 50740, 50741] };
        return match (c.txn, mine) {
            (None, m) => err(new, format!("Cannot run getMore on cursor {id}, which was not created in a transaction, in transaction {}", m.unwrap_or(-1))),
            (Some(t), None) => err(old, format!("Cannot run getMore on cursor {id}, which was created in transaction {t}, without a txnNumber")),
            (Some(t), Some(m)) => err(other, format!("Cannot run getMore on cursor {id}, which was created in transaction {t}, in transaction {m}")),
        };
    }
    let api = cx.api();
    if c.api != api {
        return err(API_MISMATCH_ERROR, format!("API parameter mismatch: getMore used params {}, the cursor-creating command used {}", txn::braced(&api), txn::braced(&c.api)));
    }
    if !c.waits && get(cx.body, b"maxTimeMS").is_some_and(|e| e.t != NULL) {
        return bad("cannot set maxTimeMS on getMore command for a non-awaitData cursor");
    }
    Ok(())
}
/// Sets the clocks, limits and versions that the command had when it opened the cursor.
fn resume(cx: &mut Cx, id: i64, cur: &mut Cur) -> Res<()> {
    if cx.srv.profiles.any() {
        cx.record.cursor = (id, Some(cur.command.clone()).filter(|c| !c.is_empty()));
    }
    if cur.waits {
        // with other members that rings those who wait, this command too, and happens after each flush anyway
        cx.srv.repl.iter().filter(|r| !r.several()).for_each(|r| r.commit(cx.srv));
        cx.run.limits.deadline = None;
        work::until(None); // or a moment's delay ends the cursor
    } else if let Some(left) = cur.left {
        cx.run.limits.deadline = Some(Instant::now() + left);
        work::until(cx.run.limits.deadline);
        failpoint::time()?;
    }
    cx.streaming = matches!(&cur.kind, Kind::Agg(a) if a.token().is_some());
    if failpoint::any() {
        failpoint::cursor()?;
    }
    work::pin();
    cx.run.limits.budget = i64::MAX;
    expr::set_now(cur.now);
    cx.srv.db.any(&cur.ns)?; // counts for top
    cx.record.ns = Some(cur.ns.clone());
    cx.run.planned.summary = cur.plan.clone();
    if cx.run.pooled()
        && let Some(i) = cx.srv.ops.find(|i| i.conn == cx.sess.id)
    {
        *i.cursor.lock().unwrap() = (cur.summary().into(), cur.about(id, Some(i.id)));
    }
    cur.batches += 1;
    if cur.view.is_some() {
        cx.run.view = cur.view.clone();
    }
    if let Kind::Find(c, _) = &mut cur.kind {
        c.move_on();
    }
    // whoever waits at the end for what a majority has must come to see what it gets
    if cur.tails && cur.view.as_ref().is_some_and(|v| !v.told && v.txn.is_none()) {
        cx.common_view(0, false)?;
        cur.view = cx.run.view.clone();
    }
    collation::set(cur.rule);
    Ok(())
}
/// Keeps the cursor for the next batch. An empty one of a cursor that waits for more makes the command wait.
fn put_back(cx: &mut Cx, id: i64, mut cur: Box<Cur>, wait: Option<Duration>, turn: u64, stands: Option<(Arc<Coll>, u64)>) -> Res<()> {
    cur.used = Instant::now();
    cur.left = cur.left.and(cx.run.limits.deadline).map(|d| d.saturating_duration_since(cur.used));
    let tells = if let Kind::Agg(a) = &mut cur.kind { a.tells(cx.tally.nret > 0) } else { false };
    // (the shard of a router's tailable cursor has waited this long already)
    let waits = cx.tally.nret == 0 && cur.waits && !tells && !matches!(cur.kind, Kind::Far(..));
    if waits {
        // it is in use until the command looks again, however soon others are taken for forgotten
        cur.used = news::look(cx.wait.until.unwrap_or(cur.used + wait.unwrap_or(Duration::from_secs(1))));
    }
    let place = match &cur.kind {
        Kind::Agg(a) => a.watches().map(|(s, seen)| Place::Scope(s.into(), seen)),
        _ => stands.map(|(c, ver)| Place::Tail(c, ver)),
    };
    cx.wait.again = matches!(&cur.kind, Kind::Agg(a) if a.more).then(Instant::now);
    cx.wait.news = place.filter(|_| waits).map(|p| cx.srv.news.watch(p, turn));
    {
        let mut all = cx.srv.cursors.lock().unwrap();
        // whoever ended it meanwhile did not find it there
        if cx.run.limits.killed.as_ref().is_some_and(|k| k.load(SeqCst)) {
            return err(INTERRUPTED, "operation was interrupted");
        }
        cur.rest();
        cur.takes.grow(work::mine() - cx.began_with);
        all.insert(id, cur);
    }
    cx.tally.open = true;
    if waits && let Some(wait) = cx.later(wait.unwrap_or(Duration::from_secs(1))) {
        return Err(wait);
    }
    Ok(())
}
/// Ends cursors that wait for their clients, until what they hold together is within what may stay: always the one unused for the longest of
/// the user who holds the most.
pub fn end_idle(srv: &Server) {
    let n = end_some(srv, work::idle_too_much(), &|c| c.takes.size());
    if n > 0 {
        report::say('W', "QUERY", &format!("ended {n} idle cursors, because they held most of the memory that queries share and another command needed some"));
    }
}
/// The same where there are too many, however little each of them holds.
fn end_many(srv: &Server, stream: bool) {
    /// What one takes at least, with the command it came from and its place in the collection. A stream has read ahead too.
    const EACH: u64 = 8 << 10;
    const STREAM: u64 = 64 << 10;
    let most = (work::machine() / 8 / STREAM) as usize;
    if stream && srv.cursors.lock().unwrap().values().filter(|c| c.waits).count() > most {
        let n = end_some(srv, most / 16, &|c| c.waits as usize);
        if n > 0 {
            report::say('W', "QUERY", &format!("ended {n} change streams and other cursors that wait for more, because there were more than {most} and nobody was waiting at these"));
        }
    }
    let most = (work::machine() / 8 / EACH) as usize;
    if srv.cursors.lock().unwrap().len() > most {
        let n = end_some(srv, most / 16, &|_| 1);
        report::say('W', "QUERY", &format!("ended {n} idle cursors, because there were more than {most}"));
    }
}
/// Who opened a cursor: a user may have signed in to several databases.
pub type Owner = Vec<(String, String)>;
/// At a router each stream keeps a connection to every shard and to the config servers. Those of all users take half of the files that the
/// process may open at most, and those of one user half of that.
fn room_for_stream(srv: &Server, owner: &Owner) -> Res<()> {
    let each = srv.cluster().shards().len() as u64 + 1;
    let most = (crate::base::sys::most_files() / 2 / each).max(8) as usize;
    let count = |one: bool| srv.cursors.lock().unwrap().values().filter(|c| c.waits && (!one || c.owner == *owner)).count();
    for (one, most) in [(true, if owner.is_empty() { most } else { most / 2 }), (false, most)] {
        if count(one) < most {
            continue;
        }
        let n = end_some(srv, most / 16 + 1, &|c| (c.waits && (!one || c.owner == *owner)) as usize);
        if n > 0 {
            report::say('W', "QUERY", &format!("ended {n} change streams that nobody was waiting at, because there were {most}, which is as many as the limit on open files allows{}", if one { " one user" } else { "" }));
        }
        if count(one) >= most {
            return err(TOO_MANY_FILES_OPEN, format!("there are {most} open change streams{}, and this router's limit on open files allows no more: close some, or raise the limit", if one { " of this user" } else { "" }));
        }
    }
    Ok(())
}
/// `over`: what is too much of what `size` says of each.
fn end_some(srv: &Server, mut over: usize, size: &dyn Fn(&Cur) -> usize) -> usize {
    // Someone who follows changes is back soon. Until then the cursor counts as used: a command that waits there has put it into the future.
    const BACK: Duration = Duration::from_secs(5);
    let now = Instant::now();
    let left = |c: &Cur| !c.waits || now.saturating_duration_since(c.used) > BACK;
    let mut all = srv.cursors.lock().unwrap();
    let mut list: Vec<_> = all.iter().filter(|(_, c)| size(c) > 0 && left(c)).map(|(id, c)| (c.used, *id, size(c), c.owner.clone())).collect();
    // those of each user, the one unused for the longest last
    list.sort_unstable_by_key(|l| std::cmp::Reverse(l.0));
    let mut each: HashMap<Owner, (usize, Vec<(i64, usize)>)> = HashMap::new();
    for (_, id, n, owner) in list {
        let e = each.entry(owner).or_default();
        e.0 += n;
        e.1.push((id, n));
    }
    let mut gone = vec![];
    while over > 0 {
        let Some(e) = each.values_mut().max_by_key(|e| e.0) else { break };
        let Some((id, n)) = e.1.pop() else { break };
        e.0 -= n;
        over = over.saturating_sub(n);
        gone.extend(all.remove(&id));
    }
    drop(all);
    gone.len()
}
pub(super) fn kill_cursors(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (mut gone, mut none) = (vec![], vec![]);
    cx.ns()?; // which collection it names makes no difference
    let ids = get(cx.body, b"cursors").filter(|e| e.t != NULL);
    let Some(all) = &ids else { return err(IDL_FAILED_TO_PARSE, "BSON field 'killCursors.cursors' is missing but a required field") };
    if let Some(e) = all.items().find(|e| e.t != I64 && !e.is_nullish()) {
        return err(TYPE, format!("BSON field 'killCursors.cursors.{}' is the wrong type '{}', expected type 'long'", String::from_utf8_lossy(e.key), type_name(e.t)));
    }
    // the command that has a cursor just now
    let user = |id: i64| cx.srv.ops.find(|i| i.kind == "getmore" && opt_int(&i.command, "getMore", 0) == id);
    if cx.srv.auth {
        // The namespace of a cursor that is someone else's: of the command that has it just now, or of the cursor itself. The one
        // that killCursors names says nothing about either.
        let foreign = |cx: &Cx, id: i64| {
            let kept = cx.srv.cursors.lock().unwrap().get(&id).map(|c| (c.owner != cx.sess.users, c.ns.clone()));
            let run = user(id).map(|i| (i.users != cx.sess.users, i.ns.clone()));
            // of the one that is foreign: a getMore of one's own on it says only what its sender wrote
            kept.filter(|k| k.0).or(run.filter(|r| r.0)).map(|x| x.1)
        };
        for id in ids.iter().flat_map(|e| e.items()) {
            let Some(ns) = foreign(cx, id.as_i64().unwrap_or(0)) else { continue };
            // the right on the cluster covers every cursor; for a list of collections it is the database that counts
            if !cx.may(&On::Cluster, "killAnyCursor") {
                let (db, coll) = ns.split_once('.').unwrap_or((&ns, ""));
                cx.need(if coll == "$cmd.listCollections" { On::Db(db) } else { On::Ns(db, coll) }, "killAnyCursor")?;
            }
        }
    }
    for id in ids.iter().flat_map(|e| e.items()).filter_map(|e| e.as_i64()) {
        let mut all = cx.srv.cursors.lock().unwrap();
        let mine = get(opt_doc(cx.body, "lsid"), b"id").map(|i| i.v);
        if let (Some(now), Some(c)) = (txn_number(cx.body), all.get(&id)) {
            let show = |s: Option<&[u8]>| s.map_or("(None)".into(), |s| hex(&s[5.min(s.len())..]));
            if c.session.as_deref() != mine {
                return err(8912345, format!("tried to kill a cursor {id} belonging to session {} while in txn {now} of session {}", show(c.session.as_deref()), show(mine)));
            }
            if c.txn != Some(now) {
                return err(8912321, format!("tried to kill a cursor {id} belonging to txn {} while in txn {now} of session {}", c.txn.map_or("(None)".into(), |t| t.to_string()), show(mine)));
            }
        }
        let c = all.remove(&id);
        if c.is_some() {
            drop(all);
            drop(c);
            gone.push(V::i64(id));
        } else if let Some(i) = user(id) {
            i.cursor_killed.store(true, SeqCst);
            i.killed.store(true, SeqCst); // with the table locked, so that the cursor does not come back
            gone.push(V::i64(id));
        } else {
            none.push(V::i64(id));
        }
    }
    if !gone.is_empty() {
        cx.srv.ring(); // a getMore may wait with one of them
    }
    for (k, v) in [("cursorsKilled", gone), ("cursorsNotFound", none), ("cursorsAlive", vec![]), ("cursorsUnknown", vec![])] {
        o.raw(ARRAY, k.as_bytes(), &V::array(v).b);
    }
    Ok(())
}

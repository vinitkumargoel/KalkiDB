//! What the running command of a shard may see and has to keep to: which documents are this shard's, by what the router and
//! the shard know of the collection's place.
use crate::base::{err::*, waits, work};
use crate::commands::cmd::{Cx, Server};
use crate::commands::rights::On;
use crate::commands::state;
use crate::commands::table::Need;
use crate::language::query::{self, M};
use crate::pipeline::elsewhere::others;
use crate::sharding::route::{Key, Route};
use crate::types::bson::*;
use crate::types::collation;
use super::{Ends, Pass, SEEN, Slot};
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Documents in this shard's own chunks, or in one range.
#[derive(Clone)]
pub enum Piece {
    /// Those that the route gives to this shard. As long as the count is still the same there are no others.
    Own(Arc<Route>, String, Option<(Arc<Slot>, u64)>),
    /// In one of these ranges; of a donor's documents only its own.
    Ranges(Key, Vec<(Vec<u8>, Vec<u8>)>, Option<Box<Piece>>),
}
impl std::fmt::Debug for Piece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("part of a sharded collection")
    }
}
impl query::Piece for Piece {
    /// Has nothing come here from another shard?
    fn all(&self) -> bool {
        matches!(self, Piece::Own(_, _, Some((s, n))) if s.came.load(Acquire) == *n)
    }
    fn matches(&self, d: &[u8]) -> bool {
        match self {
            _ if self.all() => true,
            Piece::Own(r, me, _) => r.table.as_ref().is_none_or(|t| t.key.of(d).is_ok_and(|k| *t.at(&k).shard == **me)),
            Piece::Ranges(k, r, own) => k.of(d).is_ok_and(|k| r.iter().any(|(lo, hi)| k >= *lo && k < *hi)) && own.as_ref().is_none_or(|o| o.matches(d)),
        }
    }
}
/// What the running command may see and has to keep to.
#[derive(Default)]
struct Now {
    ns: String,
    /// Its place among the shards, where the collection has a shard key.
    route: Option<Arc<Route>>,
    me: String,
    /// It may be sent again, or is part of a transaction.
    again: bool,
    /// It came through a router, which knows nothing of the collections that views stand for.
    routed: bool,
    only: Option<Piece>,
    counts: bool,
    passes: Vec<Pass>,
    /// It is part of a transaction, or reads at a moment of its own choice: this one.
    at: Option<u64>,
}
// Of the thread, because a filter is narrowed and a change is noted far below the command, where nothing is known of shards.
// `enter` brings them and `leave` takes them away.
thread_local! {
    /// Does it belong to a transaction that has something open on a shard already?
    static OPEN: Cell<bool> = const { Cell::new(false) };
    static NOW: RefCell<Now> = RefCell::default();
    static ON: Cell<bool> = const { Cell::new(false) };
    /// Does the running statement change all documents that match?
    static MANY: Cell<bool> = const { Cell::new(false) };
}
/// Does the command belong to a transaction that has something open on a shard already?
pub(super) fn open_elsewhere() -> bool {
    OPEN.get()
}
/// Forgets the last command's place.
pub fn leave() -> Vec<Pass> {
    if !ON.replace(false) {
        return vec![];
    }
    crate::storage::oplog::sharded(None);
    OPEN.set(false);
    MANY.set(false);
    NOW.take().passes
}
/// Where a collection's documents are, as a command knows it.
pub type Place = Arc<Route>;
/// What the running command goes by to tell which documents are this shard's.
pub fn route() -> Option<Place> {
    if ON.get() { NOW.with_borrow(|n| n.route.clone()) } else { None }
}
/// Refuses what was read by a place of documents that were being removed meanwhile: this member has not answered when the primary asked whether
/// anybody reads them, so some may be missing. `first`: then the router looks again where they are.
pub fn still(r: Option<&Route>, first: bool) -> Res<()> {
    match r {
        Some(r) if first && r.gone.load(Acquire) => {
            let mut extra = vec![];
            extra.str("ns", &r.ns);
            Err(Err { code: STALE_CONFIG, msg: format!("{} moved to another shard while this read it", r.ns), extra })
        }
        Some(r) if r.gone.load(Acquire) => err(QUERY_PLAN_KILLED, format!("documents of {} that moved to another shard were removed while this read them", r.ns)),
        _ => Ok(()),
    }
}
/// Narrows a filter to the documents that are this shard's.
pub fn narrow(m: M) -> M {
    if !ON.get() {
        return m;
    }
    NOW.with_borrow(|n| match &n.only {
        // counted without a look at the documents, so none can come in meanwhile
        Some(Piece::Own(_, _, Some(_))) if n.counts && matches!(m, M::True) => m,
        Some(p) => M::And(m.conjuncts().iter().cloned().chain([M::Part(Arc::new(p.clone()))]).collect()),
        _ => m,
    })
}
/// Must every query go through its filter?
pub fn narrowed() -> bool {
    ON.get() && NOW.with_borrow(|n| !matches!(n.only, None | Some(Piece::Own(_, _, Some(_)))))
}
pub fn many(on: bool) {
    MANY.set(on);
}
/// Does this server belong to a sharded cluster, and the command come from a router?
pub fn on() -> bool {
    ON.get()
}
/// Refuses a new version of a document that belongs to another shard.
pub fn stays(ns: &str, old: &[u8], new: &[u8]) -> Res<()> {
    if !ON.get() {
        return Ok(());
    }
    NOW.with_borrow(|n| {
        let Some(t) = n.route.as_ref().filter(|_| n.ns == ns).and_then(|r| r.sharded()) else { return Ok(()) };
        let k = match t.key.of(new) {
            Err(e) if e.code == SHARD_KEY_NOT_FOUND => {
                let p = t.key.fields.iter().find(|(p, _)| crate::types::bson::get_path(new, p.s.as_bytes()).is_none_or(|e| e.t == ARRAY)).map_or("", |(p, _)| &p.s);
                return err(NOT_SINGLE_VALUE_FIELD, format!("After applying the update to the document, the field '{p}' was found to be an array or array descendant."));
            }
            k => k?,
        };
        if t.key.of(old).is_ok_and(|o| o == k) {
            return Ok(());
        }
        if MANY.get() {
            return err(INVALID_OPTIONS, "Multi-update operations are not allowed when updating the shard key field.");
        }
        if n.routed && !n.again {
            return err(ILLEGAL_OPERATION, "Must run update to shard key field in a multi-statement transaction or with retryWrites: true.");
        }
        if *t.at(&k).shard != *n.me {
            return Err(moves(old, new));
        }
        Ok(())
    })
}
fn moves(old: &[u8], new: &[u8]) -> Err {
    let mut extra = vec![];
    extra.doc("preImage", old);
    extra.doc("postImage", new);
    Err { code: WOULD_CHANGE_OWNING_SHARD, msg: "Document shard key value updates that cause the doc to move shards must be sent with write batch of size 1".into(), extra }
}
/// The command came through a router: are these collections, which views and lookups name, all here? If not, the router has to
/// put the pieces together.
pub fn all_here(srv: &Server, ns: &str) -> Res<()> {
    if !ON.get() || !NOW.with_borrow(|n| n.routed && n.ns != ns) {
        return Ok(());
    }
    let m = srv.cluster();
    let me = m.shard.name(srv)?;
    let r = m.shard.known(srv, ns)?;
    if r.table.is_none() && r.home.as_ref().is_none_or(|h| h.primary == me) { NOW.with_borrow(|n| n.at).map_or(Ok(()), |t| same_then(srv, &r, &me, t)) } else { err(COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD, format!("{ns} is not all on this shard")) }
}
/// The same for all that a pipeline reads.
pub fn reads(srv: &Server, db: &str, p: &El) -> Res<()> {
    if !ON.get() {
        return Ok(());
    }
    let mut all = vec![];
    others(p, &mut all);
    all.iter().filter(|n| !n.is_empty()).try_for_each(|n| all_here(srv, &format!("{db}.{n}")))
}
/// Reads what the shard keeps for itself, whatever the running command is about.
pub(super) fn apart<T>(f: impl FnOnce() -> T) -> T {
    let was = ON.replace(false);
    let r = f();
    ON.set(was);
    r
}
/// Tells the router by which collation an aggregation goes that names none: a router does not know that of a view, or of a
/// collection without a shard key.
pub fn tell_rule(cx: &Cx, o: &mut Vec<u8>) {
    if cx.name == "aggregate"
        && ON.get()
        && let Some(r) = collation::current()
        && matches!(crate::commands::cmd::collation(cx.name, cx.body), Ok(None))
        && NOW.with_borrow(|n| n.routed)
    {
        o.doc("_rule", &r.to_doc());
    }
}
/// Tells the router what the view stands for that it asked for.
pub fn explained(cx: &Cx, mut e: Err) -> Err {
    if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD
        // (explain names it in the command that it is about)
        && let Some(n) = cx.arg.as_str().or_else(|| cx.arg.items().next().filter(|_| cx.name == "explain").and_then(|e| e.as_str()))
        && let Ok(Some(c)) = cx.srv.db.any(&format!("{}.{n}", cx.db))
        && let Some(v) = c.options().view.clone()
    {
        let d = doc(|o| {
            o.str("ns", &format!("{}.{}", cx.db, v.on));
            o.raw(ARRAY, b"pipeline", &v.pipeline);
            o.doc("collation", &collation::spelled(c.rule));
        });
        e.extra.doc("resolvedView", &d);
    }
    e
}

/// A database that each shard has for itself.
fn own_db(db: &str) -> bool {
    matches!(db, "admin" | "config" | "local")
}
/// Is this collection in another one?
fn elsewhere(ns: &str) -> bool {
    ns.split_once('.').is_some_and(|(db, _)| !own_db(db))
}
/// Does a command that is sent to one of those name a collection of another database?
fn reaches_out(body: &[u8]) -> bool {
    let other = elsewhere;
    fn names_db(d: &[u8]) -> bool {
        iter(d).any(|e| e.key == b"db" && e.as_str().is_some_and(|db| !own_db(db)) || matches!(e.t, DOC | ARRAY) && names_db(e.v))
    }
    // one command may read the changes of all databases and name none
    let follows_all = |p: &El| p.items().filter_map(|s| get(s.v, b"$changeStream")).any(|c| c.t == DOC && opt_bool(c.v, "allChangesForCluster", false));
    let Some(first) = iter(body).next() else { return false };
    let inner = if first.t == DOC { first.v } else { EMPTY };
    match first.key {
        b"explain" => opt_str(inner, "$db").is_some_and(|db| !own_db(db)) || reaches_out(inner),
        // (what comes beside the body is looked at by who calls this)
        b"bulkWrite" => get(body, b"nsInfo").iter().flat_map(|a| a.items()).any(|n| opt_str(n.v, "ns").is_some_and(other)),
        b"renameCollection" => [first.as_str(), opt_str(body, "to")].into_iter().flatten().any(other),
        b"aggregate" | b"mapReduce" | b"mapreduce" => iter(body).any(|e| matches!(e.key, b"pipeline" | b"out") && matches!(e.t, DOC | ARRAY) && (names_db(e.v) || follows_all(&e))),
        b"applyOps" => get(body, b"applyOps").iter().flat_map(|a| a.items()).any(|n| opt_str(n.v, "ns").is_some_and(other)),
        b"dataSize" | b"datasize" => first.as_str().is_some_and(other),
        _ => false,
    }
}
/// Refuses what a user asks of a shard directly. The data here is only a part of the cluster's: what is written past the routers may belong
/// elsewhere and go when the shard is tidied up, and what is read may be out of date. Whoever keeps the cluster going may do it with the
/// right that MongoDB has for that.
fn past_the_router(cx: &Cx) -> Res<()> {
    const HARMLESS: [&str; 20] = ["getMore", "killCursors", "commitTransaction", "abortTransaction", "refreshSessions", "startSession", "endSessions", "killSessions", "logout", "whatsmyuri", "currentOp", "killOp", "buildInfo", "features", "listDatabases", "usersInfo", "rolesInfo", "validateDBMetadata", "profile", "manageApiKeys"];
    if !cx.srv.auth || cx.own_server() || cx.sess.acts || own_db(cx.db) && !reaches_out(cx.body) && !cx.named_ns().iter().any(|n| elsewhere(n)) || HARMLESS.contains(&cx.name) || cx.command.need() == Need::None {
        return Ok(());
    }
    if cx.srv.cluster().config().is_err() || cx.may(&On::Cluster, "issueDirectShardOperations") {
        return Ok(());
    }
    err(UNAUTHORIZED, format!("Command {} is not allowed on a shard without the right to issueDirectShardOperations: send it to a router (mongos)", cx.name))
}

/// Checks that a command's router knows where things are, before the command runs.
pub fn enter(cx: &mut Cx) -> Res<()> {
    past_the_router(cx)?;
    let b = cx.body;
    let ns = match cx.arg.as_str() {
        // this one gives the whole name
        Some(c) if cx.name == "dataSize" => c.to_string(),
        Some(c) => format!("{}.{c}", cx.db),
        // what is explained names it
        None => match cx.arg.items().next().and_then(|e| e.as_str()).filter(|_| cx.name == "explain") {
            Some(c) => format!("{}.{c}", cx.db),
            None => cx.db.to_string(),
        },
    };
    if let Some(r) = get(b, b"_range").filter(|e| e.t == DOC) {
        let k = Key::parse(opt_doc(r.v, "key"));
        let all = get(r.v, b"ranges").iter().flat_map(|a| a.items()).map(|x| (k.bound(opt_doc(x.v, "min")), k.below(opt_doc(x.v, "max")))).collect();
        let m = &cx.srv.cluster().shard;
        let own = if opt_bool(r.v, "own", false) && m.mixed(cx.srv, &ns)? {
            // what came here last may not have been noticed yet, so what is known will not do
            Some(Box::new(Piece::Own(Arc::new(m.ask(cx.srv, &ns, None, Ends::Nothing)?.0), m.name(cx.srv)?, None)))
        } else {
            None
        };
        ON.set(true);
        NOW.set(Now { ns: ns.clone(), only: Some(Piece::Ranges(k, all, own)), ..Default::default() });
    }
    // an earlier command on this thread may have gone elsewhere before it made its collection
    crate::storage::store::NEXT_UUID.set(get(b, b"_uuid").filter(|e| e.t == BIN && e.v.len() == 21).and_then(|u| u.v[5..].try_into().ok()));
    OPEN.set(opt_bool(b, "_open", false));
    let db = if cx.name == "dataSize" { ns.split('.').next().unwrap_or("").to_string() } else { cx.db.to_string() };
    let (sv, dv) = (get(b, b"shardVersion").filter(|e| e.t == DOC), get(b, b"databaseVersion").filter(|e| e.t == DOC));
    if sv.is_none() && dv.is_none() {
        return Ok(());
    }
    let srv = cx.srv;
    let m = srv.cluster();
    let me = m.shard.name(srv)?;
    let writes = cx.writes();
    let primary = srv.db.log.can_write();
    let txn = get(b, b"autocommit").is_some();
    if !primary && (writes || txn) {
        return err(NOT_PRIMARY, "not primary");
    }
    let session = match (get(b, b"lsid").filter(|s| s.t == DOC), get(b, b"txnNumber").and_then(|n| n.as_i64())) {
        (Some(s), Some(n)) if txn => Some((crate::storage::txn::key(&cx.sess.users, s.v)?, n)),
        _ => None,
    };
    // whoever wants to change its place waits for the transaction, so this must not wait for that
    let there = |ns: &str| session.as_ref().is_some_and(|(k, n)| {
        let slot = m.shard.slot(ns);
        srv.db.sessions.keeps(k, *n, |x| x.downcast_ref::<Pass>().is_some_and(|p| p.of(&slot)))
    });
    let mut passes = vec![];
    for n in [&db[..], &ns].into_iter().skip(dv.is_none() as usize) {
        if !there(n) {
            passes.extend(m.shard.pass(srv, n, writes)?);
        }
    }
    let slot = m.shard.slot(&ns);
    // The newest place that this shard has seen a move out in. It says something about the collection that had the name then: another one
    // starts anew, and whether there is another is for the config servers to say.
    let seen = if primary { None } else { state::one(&srv.db, SEEN, if dv.is_some() { &db } else { &ns })? };
    let fresh = |id: &[u8], v: i64, asked: bool| {
        let Some(d) = &seen else { return true };
        let of = get(d, b"e").map_or(&[][..], |e| e.v);
        if (of.is_empty() || of == id) && v >= opt_int(d, "v", 0) {
            return true;
        }
        let mut s = slot.st.lock().unwrap();
        if asked && of != id {
            s.over = Some((id.to_vec(), of.to_vec()));
        }
        of != id && s.over.as_ref().is_some_and(|(a, b)| a == id && b == of)
    };
    // looked at first: when a mark goes, what was known of the chunks goes before that
    let came = slot.came.load(Acquire);
    let mixed = m.shard.mixed(srv, &ns)?;
    let mut asked = false;
    let route = loop {
        let r = m.shard.known(srv, &ns)?;
        let fits = match (&sv, &dv, &r.table) {
            (Some(v), _, Some(t)) => get(v.v, b"e").is_some_and(|e| e.v == t.epoch) && opt_int(v.v, "v", -1) == t.version as i64 && fresh(&t.epoch, t.version as i64, asked),
            (None, Some(v), None) => r.home.as_ref().is_some_and(|h| h.primary == me && get(v.v, b"uuid").is_some_and(|u| u.v == h.uuid) && opt_int(v.v, "lastMod", -1) == h.ver && fresh(&h.uuid, h.ver, asked)),
            _ => false,
        };
        if fits {
            break r;
        }
        if asked {
            let mut extra = vec![];
            extra.str("ns", &ns);
            return Err(Err { code: STALE_CONFIG, msg: format!("the routing information for {ns} is out of date"), extra });
        }
        m.shard.stale(&ns);
        asked = true;
    };
    ON.set(true);
    let only = match route.sharded() {
        Some(_) if mixed || m.shard.mixed(srv, &ns)? => Some(Piece::Own(route.clone(), me.clone(), None)),
        Some(_) => Some(Piece::Own(route.clone(), me.clone(), Some((slot.clone(), came)))),
        None => None,
    };
    // a part of the collection's other documents has been seen to already
    let only = match (get(b, b"_within").filter(|e| e.t == ARRAY), route.sharded()) {
        (Some(w), Some(t)) => {
            let all = w.items().map(|x| (t.key.bound(opt_doc(x.v, "min")), t.key.below(opt_doc(x.v, "max")))).collect();
            Some(Piece::Ranges(t.key.clone(), all, Some(Box::new(Piece::Own(route.clone(), me.clone(), None)))))
        }
        _ => only,
    };
    MANY.set(false);
    NOW.set(Now { ns, route: Some(route), me, routed: true, again: get(b, b"txnNumber").is_some(), only, counts: cx.name == "count", passes, at: None });
    Ok(())
}
/// A member that only copies knows from the config servers what belongs to this shard, maybe before the data is here. The command waits
/// until it is.
fn arrived(cx: &mut Cx) -> Res<()> {
    let log = &cx.srv.db.log;
    if log.can_write() || get(opt_doc(cx.body, "readConcern"), b"atClusterTime").is_some() {
        return Ok(()); // (who reads at a moment of its own choice is told where things were then)
    }
    let came = NOW.with_borrow(|n| n.route.as_ref().map_or(0, |r| r.since(&n.me)));
    let here = cx.run.view.as_ref().map_or_else(|| log.ts.load(Acquire), |v| v.snap.ts);
    if here >= came {
        return Ok(());
    }
    go_on(cx, came)?;
    waits::sleeps(waits::Why::Members);
    Err(cx.later(Duration::from_secs(3600)).unwrap_or_else(|| fault(TIMEOUT, "operation exceeded time limit")))
}
/// This member waits until its log has come to some moment. Where nothing is written, the primary's log would never do that, so it is asked to.
pub fn go_on(cx: &mut Cx, to: u64) -> Res<()> {
    let Some(m) = cx.srv.mesh.as_ref().filter(|m| m.part != crate::base::cluster_part::Part::Router && !cx.waited()) else { return Ok(()) };
    work::pool()?;
    let ask = doc(|o| {
        o.raw(TS, b"_pace", &to.to_le_bytes());
        m.put_common(o, "admin");
    });
    let set = match m.part {
        crate::base::cluster_part::Part::Config => super::own_members(cx.srv),
        _ => m.shard.name(cx.srv).and_then(|me| m.set(&me)).or_else(|_| super::own_members(cx.srv)),
    };
    if let Ok(set) = set
        && let Ok(p) = set.primary(Instant::now())
        && let Ok(s) = set.send(&p, &ask, &[])
    {
        let _ = s.answer(Duration::from_secs(2));
    }
    Ok(())
}
/// What a query finds at an earlier time has to be the collection whose place the router and this shard know. Another one that had the name then
/// may have been on other shards, or be one that the others don't read any more, as their change of it came earlier: what they all find
/// together would be parts of two collections, or a part of one.
fn same_then(srv: &Server, r: &Route, me: &str, ts: u64) -> Res<()> {
    let id = |c: Option<Arc<crate::storage::store::Coll>>| c.map(|c| c.uuid);
    let then = id(srv.db.coll_at(&r.ns, ts)?);
    let same = match (&r.table, then) {
        (Some(t), Some(u)) => t.uuid.get(5..).is_none_or(|x| *x == u),
        // (whoever has a part of it has made it)
        (Some(t), None) => !t.chunks.iter().any(|c| *c.shard == *me && c.since <= ts),
        (None, Some(u)) => id(srv.db.any(&r.ns)?) == Some(u),
        (None, None) => true,
    };
    if same { Ok(()) } else { err(SNAPSHOT_UNAVAILABLE, format!("Unable to read from a snapshot due to pending collection catalog changes to collection '{}'; please retry the operation.", r.ns)) }
}
/// The second half of that, once it is known which moment the command reads.
pub fn entered(cx: &mut Cx) -> Res<()> {
    let quiet = opt_bool(cx.body, "_quiet", false);
    crate::storage::oplog::hidden(quiet);
    // A read that says so is one whose documents go to another shard, or into another collection. And a write takes away by their shard keys
    // what is somewhere else.
    if quiet {
        work::be_careful();
    }
    if !ON.get() {
        return Ok(());
    }
    crate::storage::oplog::sharded(NOW.with_borrow(|n| Some((n.ns.clone(), n.route.as_ref()?.sharded()?.key.fields.clone()))));
    if let Some(h) = cx.held.as_mut().filter(|h| h.in_txn()) {
        h.keep(NOW.with_borrow_mut(|n| std::mem::take(&mut n.passes)).into_iter().map(|p| Box::new(p) as _));
    }
    arrived(cx)?;
    let Some(v) = &cx.run.view else { return Ok(()) };
    NOW.with_borrow_mut(|n| {
        if let Some(Piece::Own(_, _, x)) = &mut n.only
            && x.as_ref().is_some_and(|(s, _)| v.snap.ts <= s.cleaned.load(Acquire).max(cx.srv.cluster().shard.swept.load(Acquire)))
        {
            *x = None;
        }
    });
    let given = get(opt_doc(cx.body, "readConcern"), b"atClusterTime").is_some();
    if cx.held.is_some() || given {
        NOW.with_borrow_mut(|n| n.at = Some(v.snap.ts));
    }
    if let Some((r, me)) = NOW.with_borrow(|n| n.route.clone().filter(|r| given && cx.held.is_none() && r.sharded().is_some_and(|t| t.newer(v.snap.ts))).map(|r| (r, n.me.clone()))) {
        // what has moved since then is still read where it was
        let r = Arc::new(r.at_time(v.snap.ts)?);
        same_then(cx.srv, &r, &me, v.snap.ts)?;
        NOW.with_borrow_mut(|n| (n.only, n.route) = (Some(Piece::Own(r.clone(), me, None)), Some(r)));
        return Ok(());
    }
    let came = NOW.with_borrow(|n| n.route.as_ref().map_or(0, |r| r.since(&n.me)));
    let began = get(cx.body, b"_began").filter(|t| t.t == TS).map_or(u64::MAX, |t| rd64(t.v));
    if came > began {
        let show = |t: u64| format!("Timestamp({}, {})", t >> 32, t as u32);
        let ns = NOW.with_borrow(|n| n.ns.clone());
        return err(MIGRATION_CONFLICT, format!("Collection {ns} has undergone a catalog change operation at time {} and no longer satisfies the requirements for the current transaction which requires {}. Transaction will be aborted.", show(came), show(began)));
    }
    if came > v.snap.ts && (cx.held.is_some() || given) {
        return err(SNAPSHOT_UNAVAILABLE, "Unable to read from a snapshot due to pending collection catalog changes: some of the data came to this shard after that time");
    }
    match NOW.with_borrow(|n| n.at.and(n.route.clone()).filter(|r| r.ns.contains('.')).map(|r| (r, n.me.clone()))) {
        Some((r, me)) => same_then(cx.srv, &r, &me, v.snap.ts),
        None => Ok(()),
    }
}

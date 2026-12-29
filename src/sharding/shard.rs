//! A shard's side of a sharded cluster. Routers say in each command which state of things they went by. A shard compares that
//! with what it knows, and asks the config servers when the two differ; so nobody reads or writes documents where they no
//! longer, or not yet, belong. While the config servers change where a collection lives, its shard holds commands back.
use crate::base::cluster_part;
use crate::base::cluster_part::Part;
use crate::types::bson::*;
use crate::commands::cmd::{Cx, Need, Server, Spec};
use crate::base::err::*;
use crate::commands::follow::Token;
use crate::sharding::mesh::{self, Set};
use crate::types::bson::doc;
use crate::language::query::M;
use crate::sharding::route::{Key, Route};
use crate::{types::collation, commands::params, commands::session, commands::state, base::work};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

/// What the shard keeps for itself: its name and where the config servers are.
pub const OWN: &str = "config.shardIdentity";
/// Ranges whose documents are not, or not yet, this shard's.
pub const RANGES: &str = "config.rangeDeletions";
/// Statements of retryable writes that gave a document a shard key of another shard, with the document before and after:
/// here nothing else tells of them, as each was carried out by a transaction of the router's own.
pub const MOVED_ON: &str = "config.movedStatements";
/// The newest version of a collection that a shard has seen a move out in, for its secondaries.
const SEEN: &str = "config.shardVersions";
/// How long a command waits for a change of place before it asks whether that is still going on.
const HELD: Duration = Duration::from_secs(10);

pub fn options(name: &str) -> Option<&'static [&'static str]> {
    if cluster_part::part() != Part::Shard {
        return None;
    }
    Some(match name {
        "_beShard" => &["config"],
        "_block" => &["id", "tell", "reads", "most"],
        "_unblock" => &["id", "v"],
        "_take" => &["id", "op", "into", "from", "donors", "uuid", "shards", "_range"],
        "_taken" => &["upto", "most", "stop", "into"],
        "_carriedOut" => &["session", "number"],
        "_records" => &["after", "ranges", "key"],
        "_commit" => &["session", "shards"],
        "_prepare" => &["by", "term"],
        "_decide" => &["at", "term"],
        "_outcome" => &[],
        "shardingState" => &[],
        _ => return None,
    })
}
pub fn spec(name: &str) -> Option<Spec> {
    if cluster_part::part() != Part::Shard {
        return None;
    }
    Some(match name {
        "_beShard" => Spec(be_shard, Need::Cluster("internal"), false),
        "_block" => Spec(block, Need::Cluster("internal"), true),
        "_unblock" => Spec(unblock, Need::Cluster("internal"), false),
        "_take" => Spec(crate::sharding::moving::take, Need::Cluster("internal"), true),
        "_taken" => Spec(crate::sharding::moving::taken, Need::Cluster("internal"), true),
        "_carriedOut" => Spec(carried_out, Need::Cluster("internal"), false),
        "_pace" => Spec(crate::commands::follow::pace, Need::Cluster("internal"), false),
        "_records" => Spec(crate::sharding::moving::records, Need::Cluster("internal"), false),
        "_commit" => Spec(crate::sharding::prepare::commit, Need::Cluster("internal"), true),
        "_prepare" => Spec(crate::sharding::prepare::prepare, Need::Cluster("internal"), true),
        "_decide" => Spec(crate::sharding::prepare::decide, Need::Cluster("internal"), true),
        "_outcome" => Spec(crate::sharding::prepare::outcome, Need::Cluster("internal"), true),
        "shardingState" => Spec(sharding_state, Need::Cluster("shardingState"), false),
        _ => return None,
    })
}

#[derive(Default)]
pub struct Shard {
    me: RwLock<Option<String>>,
    slots: RwLock<HashMap<String, Arc<Slot>>>,
    pub takes: Mutex<HashMap<String, Arc<crate::sharding::moving::Take>>>,
    /// Held while ranges are cleaned, or a new one begins to come in.
    pub cleaning: Arc<Mutex<()>>,
    pub verdicts: crate::sharding::prepare::Verdicts,
}
/// What a shard knows of a namespace, and who is at work in it.
#[derive(Default)]
pub struct Slot {
    st: Mutex<State>,
    cv: Condvar,
    /// Counts the times that documents of other shards began to come in.
    came: AtomicU64,
    /// Up to this time there were some here of which no mark tells any more.
    cleaned: AtomicU64,
}
#[derive(Default)]
struct State {
    /// None: to be asked for.
    route: Option<Arc<Route>>,
    /// The term in which it was asked for. What the primary of another term knew does not count.
    term: i64,
    block: Option<Block>,
    /// The change this shard has been told of. Until then the primary's questions end it, as it may be one that the primary of
    /// an earlier term had agreed to.
    told: Option<String>,
    /// Counts the changes this shard has heard of.
    news: u64,
    writers: usize,
    /// What was known here, as long as some query goes by it.
    old: Vec<Weak<Route>>,
}
struct Block {
    id: String,
    reads: bool,
    since: Instant,
}
/// The right of a running command to be here. A change of place waits for those who write.
pub struct Pass(Arc<Slot>);
impl Pass {
    pub fn of(&self, s: &Arc<Slot>) -> bool {
        Arc::ptr_eq(&self.0, s)
    }
}
impl Drop for Pass {
    fn drop(&mut self) {
        let mut s = self.0.st.lock().unwrap_or_else(|e| e.into_inner());
        s.writers -= 1;
        if s.writers == 0 {
            self.0.cv.notify_all();
        }
    }
}

/// Which changes of place that go on a question to the config servers ends.
#[derive(Clone, Copy, PartialEq)]
pub enum Ends {
    Nothing,
    /// Those that only an earlier primary was told of.
    Unknown,
    Any,
}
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
impl PartialEq for Piece {
    fn eq(&self, _: &Piece) -> bool {
        false
    }
}
impl Piece {
    /// Does every document here belong to it, as nothing came here from another shard?
    pub fn all(&self) -> bool {
        matches!(self, Piece::Own(_, _, Some((s, n))) if s.came.load(Acquire) == *n)
    }
    pub fn matches(&self, d: &[u8]) -> bool {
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
}
thread_local! {
    /// Does it belong to a transaction that has something open on a shard already?
    static OPEN: Cell<bool> = const { Cell::new(false) };
    static NOW: RefCell<Now> = RefCell::default();
    static ON: Cell<bool> = const { Cell::new(false) };
    /// Does the running statement change all documents that match?
    static MANY: Cell<bool> = const { Cell::new(false) };
}
/// Forgets the last command's place.
pub fn leave() -> Vec<Pass> {
    if !ON.replace(false) {
        return vec![];
    }
    crate::storage::oplog::sharded(None);
    NOW.take().passes
}
/// Narrows a filter to the documents that are this shard's.
pub fn narrow(m: M) -> M {
    if !ON.get() {
        return m;
    }
    NOW.with_borrow(|n| match &n.only {
        // counted without a look at the documents, so none can come in meanwhile
        Some(Piece::Own(_, _, Some(_))) if n.counts && matches!(m, M::True) => m,
        Some(p) => M::And(m.conjuncts().iter().cloned().chain([M::Part(p.clone())]).collect()),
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
pub fn all_here(ns: &str) -> Res<()> {
    if !ON.get() || !NOW.with_borrow(|n| n.routed && n.ns != ns) {
        return Ok(());
    }
    let srv = mesh::srv().unwrap();
    let m = srv.mesh.as_ref().unwrap();
    let me = m.shard.name(srv)?;
    let r = m.shard.known(srv, ns)?;
    if r.table.is_none() && r.home.as_ref().is_none_or(|h| h.primary == me) { Ok(()) } else { err(COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD, format!("{ns} is not all on this shard")) }
}
/// Collections an aggregation reads besides its own.
pub fn others(p: &El, out: &mut Vec<String>) {
    for s in p.items() {
        for e in s.items() {
            match e.key {
                b"$lookup" | b"$unionWith" | b"$graphLookup" => {
                    let n = opt_str(if e.t == DOC { e.v } else { EMPTY }, if e.key == b"$unionWith" { "coll" } else { "from" });
                    out.extend(n.or(e.as_str()).map(str::to_string));
                    if e.t == DOC
                        && let Some(p) = get(e.v, b"pipeline")
                    {
                        others(&p, out);
                    }
                }
                b"$facet" if e.t == DOC => iter(e.v).for_each(|p| others(&p, out)),
                _ => {}
            }
        }
    }
}
/// The same for all that a pipeline reads.
pub fn reads(db: &str, p: &El) -> Res<()> {
    if !ON.get() {
        return Ok(());
    }
    let mut all = vec![];
    others(p, &mut all);
    all.iter().filter(|n| !n.is_empty()).try_for_each(|n| all_here(&format!("{db}.{n}")))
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
        && let Some(n) = cx.arg.as_str()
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

impl Shard {
    pub fn name(&self, srv: &Server) -> Res<String> {
        if let Some(n) = &*self.me.read().unwrap() {
            return Ok(n.clone());
        }
        let Some(d) = state::one(&srv.db, OWN, "shardIdentity")? else { return err(NOT_YET_INITIALIZED, "this server has not been added to a sharded cluster yet") };
        srv.mesh.as_ref().unwrap().set_config(opt_str(&d, "config").unwrap_or(""))?;
        let n = opt_str(&d, "shardName").unwrap_or("").to_string();
        *self.me.write().unwrap() = Some(n.clone());
        Ok(n)
    }
    fn slot(&self, ns: &str) -> Arc<Slot> {
        if let Some(s) = self.slots.read().unwrap().get(ns) {
            return s.clone();
        }
        self.slots.write().unwrap().entry(ns.into()).or_default().clone()
    }
    /// A database went somewhere else, or may have, and with it all that has no shard key: what is known of its collections is old.
    fn renew(&self, ns: &str) {
        if ns.contains('.') {
            return;
        }
        for (_, slot) in self.slots.read().unwrap().iter().filter(|(n, _)| n.strip_prefix(ns).is_some_and(|x| x.starts_with('.'))) {
            let mut s = slot.st.lock().unwrap();
            s.route = None;
            s.news += 1;
        }
    }
    /// Asks the config servers where a namespace is. `known`: the change of its place that this shard has been told of.
    pub fn ask(&self, srv: &Server, ns: &str, known: Option<&str>, ends: Ends) -> Res<(Route, Option<String>)> {
        let me = self.name(srv)?;
        let m = srv.mesh.as_ref().unwrap();
        let d = m.config()?.ask(
            &doc(|o| {
                o.str("_routing", ns);
                if OPEN.get() {
                    o.bool("now", true);
                }
                if srv.db.log.can_write() {
                    o.bool("sure", true);
                }
                if srv.db.log.can_write() && ends != Ends::Nothing {
                    o.str("by", &me);
                    o.i64("term", srv.repl.as_ref().map_or(0, |r| r.term()));
                    o.bool("any", ends == Ends::Any);
                    if let Some(k) = known {
                        o.str("known", k);
                    }
                }
                put_majority(o);
                o.str("$db", "admin");
            }),
            mesh::PATIENCE,
        )?;
        m.learn(&shards_in(&d))?;
        Ok((Route::read(ns, &d)?, opt_str(&d, "pending").map(str::to_string)))
    }
    /// What this shard knows of a namespace, asked for if need be.
    pub fn known(&self, srv: &Server, ns: &str) -> Res<Arc<Route>> {
        let term = srv.repl.as_ref().map_or(0, |r| r.term());
        let slot = self.slot(ns);
        let (known, news) = {
            let s = slot.st.lock().unwrap();
            if let Some(r) = s.route.as_ref().filter(|_| s.term == term) {
                return Ok(r.clone());
            }
            (s.told.clone(), s.news)
        };
        work::pool()?;
        let r = Arc::new(self.ask(srv, ns, known.as_deref(), Ends::Unknown)?.0);
        let since = self.name(srv).map_or(0, |me| r.since(&me));
        if since > srv.db.log.last().ts && srv.db.log.can_write() {
            // a transaction that begins now reads at a time when the chunks are here
            srv.db.log.advance(since);
            crate::storage::txn::reach(&srv.db.log, since, "since")?;
        }
        let mut s = slot.st.lock().unwrap();
        // a change of place that began or ended meanwhile makes this old
        s.old.retain(|r| r.strong_count() > 0);
        s.old.push(Arc::downgrade(&r));
        if s.news == news {
            (s.route, s.term) = (Some(r.clone()), term);
        }
        Ok(r)
    }
    /// For a transaction from before this member was primary, whose place nothing can have changed.
    pub fn hold(&self, ns: &str) -> Pass {
        let slot = self.slot(ns);
        slot.st.lock().unwrap().writers += 1;
        Pass(slot)
    }
    /// Does a query still go by a time when this range was this shard's? The collection may have had another name then.
    pub fn in_use(&self, ns: &str, uuid: &[u8], me: &str, lo: &[u8], hi: &[u8]) -> bool {
        let slots: Vec<(bool, Arc<Slot>)> = self.slots.read().unwrap().iter().map(|(n, s)| (n == ns, s.clone())).collect();
        let mut used = false;
        for (same, slot) in slots {
            let mine = |r: &Arc<Route>| match &r.table {
                Some(t) => t.uuid == uuid && t.chunks.iter().any(|c| *c.shard == *me && *c.lo < *hi && *t.key.bound(&c.max) > *lo),
                None => same && r.home.as_ref().is_some_and(|h| h.primary == me),
            };
            let mut s = slot.st.lock().unwrap();
            s.route = s.route.take().filter(|r| !mine(r));
            used |= s.old.iter().filter_map(Weak::upgrade).any(|r| mine(&r));
        }
        used
    }
    /// Documents that are not yet this shard's are about to come in.
    pub fn coming(&self, ns: &str) {
        self.slot(ns).came.fetch_add(1, AcqRel);
    }
    fn stale(&self, ns: &str) {
        let slot = self.slot(ns);
        let mut s = slot.st.lock().unwrap();
        s.route = None;
        s.news += 1;
    }
    /// Lets a command into a namespace, once nothing holds it back.
    fn pass(&self, srv: &Server, ns: &str, writes: bool) -> Res<Option<Pass>> {
        let slot = self.slot(ns);
        loop {
            let mut s = slot.st.lock().unwrap();
            let held = s.block.as_ref().filter(|b| b.reads || writes).map(|b| b.since);
            let Some(since) = held else {
                if writes {
                    s.writers += 1;
                    drop(s);
                    return Ok(Some(Pass(slot)));
                }
                return Ok(None);
            };
            if writes && !srv.db.log.can_write() {
                // the change goes on with the new primary, and nobody ends it here
                return err(NOT_PRIMARY, "not primary any more");
            }
            if work::movable() {
                return err(OFFLOAD, "");
            }
            if since.elapsed() > HELD {
                // whoever held it back may be gone; asking without naming the change ends it, unless it has come through
                let id = s.block.as_ref().unwrap().id.clone();
                drop(s);
                let r = self.ask(srv, ns, None, Ends::Any)?.0;
                self.renew(ns);
                s = slot.st.lock().unwrap();
                if s.block.as_ref().is_some_and(|b| b.id == id) {
                    (s.block, s.told, s.route, s.term) = (None, None, Some(Arc::new(r)), srv.repl.as_ref().map_or(0, |r| r.term()));
                    slot.cv.notify_all();
                }
                continue;
            }
            let _wait = crate::base::waits::wait(crate::base::waits::Why::Migration, 0, false);
            drop(slot.cv.wait_timeout(s, Duration::from_millis(50)).unwrap());
            work::look()?;
        }
    }
    /// Has this shard documents of the collection that are not its own?
    fn mixed(&self, srv: &Server, ns: &str) -> Res<bool> {
        Ok(ranges(srv, ns)?.next().is_some())
    }
}
/// The ranges of a collection that wait to be cleaned, or are being filled. It may have got its name since they were noted.
pub fn ranges<'a>(srv: &Server, ns: &'a str) -> Res<impl Iterator<Item = Vec<u8>> + use<'a>> {
    let some = srv.db.coll(RANGES)?.is_some_and(|c| c.look().is_ok_and(|d| d.ids.count > 0));
    let v = if some { state::rows(srv, RANGES, vec![])? } else { vec![] };
    let uuid = if v.is_empty() || ns.is_empty() { None } else { srv.db.any(ns)?.map(|c| c.uuid) };
    Ok(v.into_iter().filter(move |x| ns.is_empty() || opt_str(x, "nss") == Some(ns) || uuid.is_some_and(|u| of(x, &u))))
}
/// Is this range one of the collection with this id?
fn of(range: &[u8], uuid: &[u8; 16]) -> bool {
    get(range, b"uuid").is_some_and(|u| u.v.get(5..) == Some(&uuid[..]))
}
pub fn put_majority(o: &mut Vec<u8>) {
    let w = o.begin_el(DOC, b"writeConcern");
    o.str("w", "majority");
    o.end(w);
}
pub fn shards_in(d: &[u8]) -> Vec<(String, String)> {
    get(d, b"shards").iter().flat_map(|a| a.items()).filter_map(|e| Some((opt_str(e.v, "_id")?.to_string(), opt_str(e.v, "host")?.to_string()))).collect()
}

/// Checks that a command's router knows where things are, before the command runs.
pub fn enter(cx: &mut Cx) -> Res<()> {
    let b = cx.body;
    let ns = match cx.arg.as_str() {
        Some(c) => format!("{}.{c}", cx.db),
        // what is explained names it
        None => match cx.arg.items().next().and_then(|e| e.as_str()).filter(|_| cx.name == "explain") {
            Some(c) => format!("{}.{c}", cx.db),
            None => cx.db.to_string(),
        },
    };
    if let Some(r) = get(b, b"_range").filter(|e| e.t == DOC) {
        let k = Key::parse(opt_doc(r.v, "key"));
        let all = get(r.v, b"ranges").iter().flat_map(|a| a.items()).map(|x| (k.bound(opt_doc(x.v, "min")), k.bound(opt_doc(x.v, "max")))).collect();
        let m = &cx.srv.mesh.as_ref().unwrap().shard;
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
    let (sv, dv) = (get(b, b"shardVersion").filter(|e| e.t == DOC), get(b, b"databaseVersion").filter(|e| e.t == DOC));
    if sv.is_none() && dv.is_none() {
        return Ok(());
    }
    let srv = cx.srv;
    let m = srv.mesh.as_ref().unwrap();
    let me = m.shard.name(srv)?;
    let writes = session::writes(cx.name) && (cx.name != "aggregate" || state::puts_out(b));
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
    for n in [cx.db, &ns].into_iter().skip(dv.is_none() as usize) {
        if !there(n) {
            passes.extend(m.shard.pass(srv, n, writes)?);
        }
    }
    let least = if primary { 0 } else { state::one(&srv.db, SEEN, if dv.is_some() { cx.db } else { &ns })?.map_or(0, |d| opt_int(&d, "v", 0)) };
    // looked at first: when a mark goes, what was known of the chunks goes before that
    let slot = m.shard.slot(&ns);
    let came = slot.came.load(Acquire);
    let mixed = m.shard.mixed(srv, &ns)?;
    let mut asked = false;
    let route = loop {
        let r = m.shard.known(srv, &ns)?;
        let fits = match (&sv, &dv, &r.table) {
            (Some(v), _, Some(t)) => get(v.v, b"e").is_some_and(|e| e.v == t.epoch) && opt_int(v.v, "v", -1) == t.version as i64 && (primary || t.version as i64 >= least),
            (None, Some(v), None) => r.home.as_ref().is_some_and(|h| h.primary == me && get(v.v, b"uuid").is_some_and(|u| u.v == h.uuid) && opt_int(v.v, "lastMod", -1) == h.ver && (primary || h.ver >= least)),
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
        Some(_) => Some(Piece::Own(route.clone(), me.clone(), Some((slot, came)))),
        None => None,
    };
    MANY.set(false);
    NOW.set(Now { ns, route: Some(route), me, routed: true, again: get(b, b"txnNumber").is_some(), only, counts: cx.name == "count", passes });
    Ok(())
}
/// The second half of that, once it is known which moment the command reads.
pub fn entered(cx: &mut Cx) -> Res<()> {
    crate::storage::oplog::hidden(opt_bool(cx.body, "_quiet", false));
    if !ON.get() {
        return Ok(());
    }
    crate::storage::oplog::sharded(NOW.with_borrow(|n| Some((n.ns.clone(), n.route.as_ref()?.sharded()?.key.fields.clone()))));
    if let Some(h) = cx.held.as_mut().filter(|h| h.in_txn()) {
        h.keep(NOW.with_borrow_mut(|n| std::mem::take(&mut n.passes)).into_iter().map(|p| Box::new(p) as _));
    }
    let Some(v) = &cx.run.view else { return Ok(()) };
    NOW.with_borrow_mut(|n| {
        if let Some(Piece::Own(_, _, x)) = &mut n.only
            && x.as_ref().is_some_and(|(s, _)| v.snap.ts <= s.cleaned.load(Acquire))
        {
            *x = None;
        }
    });
    let given = get(opt_doc(cx.body, "readConcern"), b"atClusterTime").is_some();
    if let Some((r, me)) = NOW.with_borrow(|n| n.route.clone().filter(|r| given && cx.held.is_none() && r.sharded().is_some_and(|t| t.newer(v.snap.ts))).map(|r| (r, n.me.clone()))) {
        // what has moved since then is still read where it was
        let r = Arc::new(r.at_time(v.snap.ts)?);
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
    Ok(())
}

// ---- what the config servers ask for ----

fn be_shard(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (Some(name), Some(config)) = (cx.arg.as_str(), opt_str(cx.body, "config")) else { return bad("_beShard needs a name and the config servers") };
    let m = cx.srv.mesh.as_ref().unwrap();
    if let Ok(n) = m.shard.name(cx.srv)
        && n != name
    {
        return err(ILLEGAL_OPERATION, format!("this server is the shard {n} already"));
    }
    state::keep(
        &cx.srv.db,
        OWN,
        "shardIdentity",
        Some(&doc(|o| {
            o.str("_id", "shardIdentity");
            o.str("shardName", name);
            o.str("config", config);
        })),
    )?;
    m.shard.name(cx.srv).map(|_| ())
}
/// Tells of a change of place that begins. Then holds back the writes to a namespace, and at last its reads, until _unblock.
fn block(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let (Some(ns), Some(id)) = (cx.arg.as_str(), opt_str(cx.body, "id")) else { return bad("_block needs a namespace and an id") };
    if !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    let reads = opt_bool(cx.body, "reads", false);
    let slot = cx.srv.mesh.as_ref().unwrap().shard.slot(ns);
    let end = Instant::now() + Duration::from_millis(opt_int(cx.body, "most", 5000) as u64);
    let mut s = slot.st.lock().unwrap();
    if opt_bool(cx.body, "tell", false) {
        (s.told, s.block) = (Some(id.into()), None);
        s.news += 1;
        slot.cv.notify_all();
        o.i64("term", cx.srv.repl.as_ref().map_or(0, |r| r.term()));
        return Ok(());
    }
    if s.told.as_deref() != Some(id) {
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("this server has not been told of the change {id} of {ns}, or it has been given up"));
    }
    if let Some(b) = s.block.as_ref().filter(|b| b.id != id) {
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("{ns} is being changed by {}", b.id));
    }
    if reads && s.block.is_none() {
        // it gave up waiting, and writes have gone on
        return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("the change {id} of {ns} has been given up"));
    }
    s.block = Some(Block { id: id.into(), reads, since: Instant::now() });
    let mut over = false;
    while s.writers > 0 {
        if over {
            // another change may have begun meanwhile
            if s.block.as_ref().is_some_and(|b| b.id == id) {
                s.block = None;
                slot.cv.notify_all();
            }
            return err(LOCK_BUSY, format!("writes to {ns} did not end in time"));
        }
        // whoever looks may have to wait for a turn, and every command here needs the lock
        drop(slot.cv.wait_timeout(s, Duration::from_millis(20)).unwrap());
        over = work::look().is_err() || Instant::now() >= end;
        s = slot.st.lock().unwrap();
    }
    Ok(())
}
fn unblock(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let (Some(ns), Some(id)) = (cx.arg.as_str(), opt_str(cx.body, "id")) else { return bad("_unblock needs a namespace and an id") };
    if let Some(v) = get(cx.body, b"v").and_then(|v| v.as_i64()) {
        state::keep(
            &cx.srv.db,
            SEEN,
            ns,
            Some(&doc(|o| {
                o.str("_id", ns);
                o.i64("v", v);
            })),
        )?;
    }
    let shard = &cx.srv.mesh.as_ref().unwrap().shard;
    shard.renew(ns);
    let slot = shard.slot(ns);
    let mut s = slot.st.lock().unwrap();
    s.route = None;
    s.news += 1;
    if s.told.as_deref() == Some(id) {
        (s.block, s.told) = (None, None);
    }
    slot.cv.notify_all();
    Ok(())
}
/// The note of a statement that moved a document to another shard.
fn moved_key(part: &[u8], num: i64, stmt: i32) -> String {
    format!("{}.{num}.{stmt}", crate::base::hash::hex(part))
}
/// Did an earlier copy of this statement move a document away from here? Gives that before and after.
pub fn moved_on(cx: &Cx, stmt: i32) -> Res<Option<Vec<u8>>> {
    if cluster_part::part() != Part::Shard || !cx.srv.db.coll(MOVED_ON)?.is_some_and(|c| c.look().is_ok_and(|d| d.ids.count > 0)) {
        return Ok(None);
    }
    let (Some(s), Some(n)) = (get(cx.body, b"lsid").filter(|s| s.t == DOC), get(cx.body, b"txnNumber").and_then(|n| n.as_i64())) else { return Ok(None) };
    state::one(&cx.srv.db, MOVED_ON, &moved_key(&crate::storage::txn::key(&cx.sess.users, s.v)?, n, stmt))
}
/// Notes, in the transaction that removes a document here, which statement that was for.
pub fn note_moved(cx: &mut Cx) -> Res<()> {
    let Some(m) = get(cx.body, b"_moved").filter(|m| m.t == DOC) else { return Ok(()) };
    let key = moved_key(&crate::storage::txn::key(&cx.sess.users, opt_doc(m.v, "lsid"))?, opt_int(m.v, "txnNumber", 0), opt_int(m.v, "stmt", 0) as i32);
    let d = doc(|o| {
        o.str("_id", &key);
        o.raw(DATE, b"at", &crate::base::clock::now_ms().to_le_bytes());
        for k in ["pre", "post"] {
            if let Some(e) = get(m.v, k.as_bytes()) {
                o.el(&e);
            }
        }
    });
    let mut bad = Ok(());
    crate::commands::cmd::insert_all(cx, MOVED_ON, &mut [(0, &d[..])].into_iter().peekable(), true, &mut |_, r| {
        bad = r;
        Ok(())
    })?;
    bad
}
/// Has a statement of a retryable write been carried out here?
fn carried_out(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let yes = match (get(cx.body, b"session").filter(|s| s.t == DOC), cx.arg.as_i64()) {
        (Some(s), Some(n)) => {
            let (k, num) = (crate::storage::txn::key(&cx.sess.users, s.v)?, opt_int(cx.body, "number", 0));
            cx.srv.db.sessions.has(&k, num, n as i32) || state::one(&cx.srv.db, MOVED_ON, &moved_key(&k, num, n as i32))?.is_some()
        }
        _ => false,
    };
    o.bool("yes", yes);
    Ok(())
}
fn sharding_state(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let m = cx.srv.mesh.as_ref().unwrap();
    let n = m.shard.name(cx.srv);
    o.bool("enabled", n.is_ok());
    if let Ok(n) = n {
        o.str("configServer", &m.config()?.at());
        o.str("shardName", &n);
    }
    Ok(())
}

// ---- cleaning up ----

/// Does what is left over from moves, for as long as the server runs.
pub fn run(srv: &Arc<Server>) {
    let mut since: HashMap<String, Instant> = HashMap::new();
    let mut old = Instant::now();
    while !crate::base::stop::stopped() {
        srv.db.window.go_along(&srv.db.log);
        std::thread::sleep(Duration::from_millis(500));
        if !srv.db.log.can_write() {
            since.clear();
            continue;
        }
        if let Err(e) = crate::sharding::prepare::tend(srv)
            && !mesh::lost(e.code)
            && !mesh::deposed(e.code)
        {
            crate::base::report::say('W', "SHARDING", &format!("transactions over several shards: {}", e.msg));
        }
        if let Err(e) = tend_moved(srv, &mut old)
            && !mesh::deposed(e.code)
        {
            crate::base::report::say('W', "SHARDING", &format!("records of moved documents: {}", e.msg));
        }
        let Ok(all) = ranges(srv, "") else { continue };
        for d in all {
            if let Err(e) = clean(srv, &d, &mut since)
                && !mesh::lost(e.code)
                && !mesh::deposed(e.code)
            {
                crate::base::report::say('W', "SHARDING", &format!("cleaning up after a move: {}", e.msg));
            }
        }
    }
}
/// Keeps the notes of moved documents as long as sessions last. Their collection is there before a transaction needs it.
fn tend_moved(srv: &Server, last: &mut Instant) -> Res<()> {
    if srv.db.coll(MOVED_ON)?.is_none() {
        srv.db.create(MOVED_ON, crate::storage::options::Options::default())?;
    }
    if last.elapsed() < Duration::from_secs(60) {
        return Ok(());
    }
    *last = Instant::now();
    let end = crate::base::clock::now_ms() - 30 * 60 * 1000;
    for d in state::rows(srv, MOVED_ON, vec![])? {
        if get(&d, b"at").is_some_and(|t| (rd64(t.v) as i64) < end) {
            state::keep(&srv.db, MOVED_ON, opt_str(&d, "_id").unwrap_or(""), None)?;
        }
    }
    Ok(())
}
fn clean(srv: &Arc<Server>, d: &[u8], since: &mut HashMap<String, Instant>) -> Res<()> {
    let m = srv.mesh.as_ref().unwrap();
    let id = opt_str(d, "_id").unwrap_or("");
    let name = || -> Res<Option<String>> { Ok(srv.db.catalog()?.colls.values().find(|c| of(d, &c.uuid)).map(|c| c.ns.to_string())) };
    let found = name()?;
    let ns = found.as_deref().or(opt_str(d, "nss")).unwrap_or("");
    let uuid = get(d, b"uuid").map_or(EMPTY, |u| u.v);
    let _one = m.shard.cleaning.lock().unwrap();
    // it may have gone while this waited
    if state::one(&srv.db, RANGES, id)?.is_none() {
        return Ok(());
    }
    work::begin(false, None, vec![]);
    let (r, pending) = m.shard.ask(srv, ns, None, Ends::Nothing)?;
    // documents that are on their way here belong to nobody yet
    if pending.is_some() {
        return Ok(());
    }
    // it has got another name while that was asked for
    if name()? != found {
        return Ok(());
    }
    // whoever fetches these has been given up
    let take = m.shard.takes.lock().unwrap().get(id).cloned();
    if take.is_some_and(|t| !t.over()) {
        return Ok(());
    }
    let me = m.shard.name(srv)?;
    let t = r.table.as_ref().filter(|t| get(d, b"uuid").is_some_and(|u| u.v == t.uuid));
    let Some(t) = t else {
        // it may have become a collection without a shard key, and all of it is here
        let home = r.table.is_none() && r.home.as_ref().is_some_and(|h| h.primary == me);
        // the collection was dropped; what is left here of it goes as well
        if !home
            && let Some(c) = srv.db.coll(ns)?
            && get(d, b"uuid").is_some_and(|u| u.v[5..] == c.uuid)
        {
            // queries that began before the move may still read it
            if m.shard.in_use(ns, uuid, &me, &[], &[]) {
                return Ok(());
            }
            srv.db.drop_coll(ns)?;
        }
        return state::keep(&srv.db, RANGES, id, None);
    };
    let (lo, hi) = (t.key.bound(opt_doc(d, "min")), t.key.bound(opt_doc(d, "max")));
    let foreign: Vec<&crate::sharding::route::Chunk> = t.chunks.iter().filter(|c| *c.shard != *me && c.lo < hi && t.key.bound(&c.max) > lo).collect();
    if !foreign.is_empty() {
        // queries that began before the move may still read these
        if foreign.iter().any(|c| m.shard.in_use(ns, uuid, &me, &c.lo, &t.key.bound(&c.max))) {
            return Ok(());
        }
        let from = *since.entry(id.into()).or_insert_with(Instant::now);
        if opt_str(d, "whenToClean") != Some("now") && (from.elapsed().as_secs() as i64) < params::int("orphanCleanupDelaySecs") {
            return Ok(());
        }
        let own = own_set(srv)?;
        for c in foreign {
            let min = if c.lo > lo { &c.min[..] } else { opt_doc(d, "min") };
            let max = if t.key.bound(&c.max) < hi { &c.max[..] } else { opt_doc(d, "max") };
            delete_range(&own, ns, &t.key, min, max)?;
        }
    }
    since.remove(id);
    m.shard.slot(ns).cleaned.fetch_max(srv.db.log.clock(), AcqRel);
    m.shard.stale(ns);
    state::keep(&srv.db, RANGES, id, None)
}
/// This very server, for commands it sends itself.
pub fn own_set(srv: &Server) -> Res<Arc<Set>> {
    let host = srv.repl.as_ref().and_then(|r| {
        let st = r.lock();
        st.kept.config.as_ref().zip(st.me).map(|(c, i)| c.members[i].host.clone())
    });
    let host = host.unwrap_or_else(|| format!("127.0.0.1:{}", srv.port));
    Ok(Arc::new(Set::new(mesh::OWN, &format!("{}/{host}", srv.repl.as_ref().map_or("none", |r| &r.name)))?))
}
pub fn put_range(o: &mut Vec<u8>, key: &Key, min: &[u8], max: &[u8]) {
    let r = o.begin_el(DOC, b"_range");
    o.doc("key", &key.doc);
    let a = o.begin_el(ARRAY, b"ranges");
    let x = o.begin_el(DOC, b"0");
    o.doc("min", min);
    o.doc("max", max);
    o.end(x);
    o.end(a);
    o.end(r);
}
pub fn delete_range(own: &Arc<Set>, ns: &str, key: &Key, min: &[u8], max: &[u8]) -> Res<()> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    own.ask(
        &doc(|o| {
            o.str("delete", coll);
            let a = o.begin_el(ARRAY, b"deletes");
            let d = o.begin_el(DOC, b"0");
            o.doc("q", EMPTY);
            o.i32("limit", 0);
            o.end(d);
            o.end(a);
            put_range(o, key, min, max);
            o.bool("_quiet", true);
            put_majority(o);
            o.str("$db", db);
        }),
        Duration::from_secs(3600),
    )
    .and_then(no_write_error)
}
/// An element of writeErrors as an error, with all it says.
pub fn stmt_error(e: &El) -> Err {
    let mut extra = vec![];
    iter(e.v).filter(|x| !matches!(x.key, b"index" | b"code" | b"errmsg")).for_each(|x| extra.el(&x));
    Err { code: opt_int(e.v, "code", 8) as i32, msg: opt_str(e.v, "errmsg").unwrap_or("").into(), extra }
}
/// The first error of a write's statements, as an error.
pub fn no_write_error(d: Vec<u8>) -> Res<()> {
    if let Some(e) = get(&d, b"writeErrors").and_then(|a| a.items().next()) {
        return err(opt_int(e.v, "code", 8) as i32, opt_str(e.v, "errmsg").unwrap_or("a write failed"));
    }
    if let Some(e) = get(&d, b"writeConcernError") {
        return err(opt_int(e.v, "code", 64) as i32, opt_str(e.v, "errmsg").unwrap_or("a write did not reach a majority"));
    }
    Ok(())
}
/// The optime before which everything has come, going by an answer of a change stream that has no events. Without news the
/// stream goes on giving the token of its last event, and nothing else that happened at that time is still to come.
pub fn token_time(d: &[u8]) -> u64 {
    opt_str(opt_doc(opt_doc(d, "cursor"), "postBatchResumeToken"), "_data").and_then(Token::read).map_or(0, |t| t.past())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{storage::store::Db, base::turns};
    /// While a shard's command waits, and all turns are taken, how long does somebody else wait for the lock at worst?
    pub fn worst(name: &str, body: &[u8], before: impl FnOnce(&Server), run: fn(&mut Cx, &mut Vec<u8>) -> Res<()>, lock: impl Fn(&Server)) -> (Duration, Res<()>) {
        let dir = std::env::temp_dir().join(format!("kalkidb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let srv = Server::new(Db::open(dir.to_str().unwrap(), false, None).unwrap(), None, false, 0, None, 1, Some(mesh::Mesh::new(Part::Shard, None)));
        srv.db.log.allow(Some(0));
        before(&srv);
        let r = turns::none_left(|| {
            std::thread::scope(|s| {
                let job = s.spawn(|| {
                    turns::play();
                    work::begin(false, None, vec![]);
                    work::capped();
                    let r = Cx::own(&srv, &mut crate::sharding::afar::session(), &srv.thread_stats(), body, "admin", |cx| run(cx, &mut vec![]));
                    work::end();
                    r
                });
                let mut most = Duration::ZERO;
                while !job.is_finished() {
                    std::thread::sleep(Duration::from_millis(5));
                    let t = Instant::now();
                    lock(&srv);
                    most = most.max(t.elapsed());
                }
                (most, job.join().unwrap())
            })
        });
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
        r
    }
    #[test]
    fn who_holds_writes_back_waits_for_a_turn_without_the_lock() {
        let body = doc(|o| {
            o.str("_block", "a.b");
            o.str("id", "1");
            o.i32("most", 100);
        });
        let of = |srv: &Server| srv.mesh.as_ref().unwrap().shard.slot("a.b");
        let before = |srv: &Server| {
            let slot = of(srv);
            let mut s = slot.st.lock().unwrap();
            (s.told, s.writers) = (Some("1".into()), 1);
        };
        let (most, r) = worst("block", &body, before, block, |srv| drop(of(srv).st.lock().unwrap()));
        assert_eq!(r.unwrap_err().code, 46);
        assert!(most < Duration::from_millis(500), "{most:?}");
    }
}

//! A shard's side of a sharded cluster. Routers say in each command which state of things they went by. A shard compares that
//! with what it knows, and asks the config servers when the two differ; so nobody reads or writes documents where they no
//! longer, or not yet, belong. While the config servers change where a collection lives, its shard holds commands back.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd::Server;
use crate::commands::table::{CONFIG, Command, Handler, Need, SHARD, WRITES, row};
use crate::commands::follow::Token;
use crate::commands::state;
use crate::sharding::mesh;
use crate::sharding::route::{Key, Route};
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, Condvar, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

mod clean;
mod hold;
mod moved;
mod place;
pub use clean::{Goal, at_top, begins, clear, in_own, orphans, own_set, put_range, term};
#[cfg(not(feature = "embed"))]
pub use clean::{run, run_transactions};
pub use moved::{bring_note, moved_on, note_moved, notes_of_moved};
use place::open_elsewhere;
pub use place::{Place, go_on, all_here, enter, entered, explained, leave, many, narrow, narrowed, on, reads, route, stays, still, tell_rule};

use clean::clear_for;
pub use hold::going;
use hold::{be_shard, block, sharding_state, unblock};
use moved::carried_out;

/// What the shard keeps for itself: its name and where the config servers are.
pub const OWN: &str = crate::base::cluster_part::IDENTITY;
/// Ranges whose documents are not, or not yet, this shard's.
pub use crate::storage::store::RANGES;
/// What a note of such a range has if the move took the documents at the very top with it, as earlier versions did not.
pub const TOP: &str = "top";
/// What it has as soon as documents are being removed: from where to where.
const CLEANING: &str = "cleaning";

/// The newest version of a collection that a shard has seen a move out in, for its secondaries.
const SEEN: &str = "config.shardVersions";
/// How long a command waits for a change of place before it asks whether that is still going on.
const HELD: Duration = Duration::from_secs(10);
/// How long a transaction that has written elsewhere does so before it makes way.
const YIELD: Duration = Duration::from_millis(300);

/// A command that only other servers of the cluster send.
const fn for_members(name: &'static str, run: Handler, options: &'static [&'static str]) -> Command {
    row(name, run, Need::Cluster("internal")).options(options).with(WRITES).only_at(SHARD)
}
/// What a shard has beside the commands of every server.
pub const COMMANDS: &[Command] = &[
    for_members("_beShard", be_shard, &["config"]),
    for_members("_block", block, &["id", "tell", "reads", "most"]).pooled(),
    for_members("_unblock", unblock, &["id", "v", "e"]),
    for_members("_at", at, &["host", "setId", "forced"]),
    for_members("_inUse", used_here, &["uuid", "lo", "hi"]),
    for_members("_take", crate::sharding::moving::take, &["id", "op", "into", "from", "donors", "uuid", "shards", "_range"]).pooled(),
    for_members("_taken", crate::sharding::moving::taken, &["upto", "most", "stop", "into"]).pooled(),
    for_members("_clear", clear_for, &["ids"]).pooled(),
    for_members("_carriedOut", carried_out, &["session", "number"]),
    row("_pace", crate::commands::follow::pace, Need::Cluster("internal")).with(WRITES).only_at(SHARD | CONFIG),
    for_members("_records", crate::sharding::moving::records, &["after", "notes", "ranges", "key"]),
    for_members("_commit", crate::sharding::prepare::commit, &["session", "shards"]).pooled(),
    for_members("_prepare", crate::sharding::prepare::prepare, &["by", "term"]).pooled(),
    for_members("_decide", crate::sharding::prepare::decide, &["at", "term"]).pooled(),
    for_members("_outcome", crate::sharding::prepare::outcome, &[]).pooled(),
    row("shardingState", sharding_state, Need::Cluster("shardingState")).options(&[]).only_at(SHARD),
];

#[derive(Default)]
pub struct Shard {
    me: RwLock<Option<String>>,
    slots: RwLock<HashMap<String, Arc<Slot>>>,
    pub takes: Mutex<HashMap<String, Arc<crate::sharding::moving::Take>>>,
    /// The last ones that were begun.
    pub had: Mutex<std::collections::VecDeque<String>>,
    /// Held while ranges are cleaned, or a new one begins to come in.
    pub cleaning: Mutex<()>,
    pub verdicts: crate::sharding::prepare::Verdicts,
    /// Up to this time there may have been documents of other shards here, in any collection, of which no mark tells any more: when this
    /// member started, and when a mark went that the primary took away.
    swept: AtomicU64,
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
    /// The term of the replica set in which that was. In another one it does not count: what this member knows may be old.
    told_in: u32,
    /// Counts the changes this shard has heard of.
    news: u64,
    writers: usize,
    /// What was known here, as long as some query goes by it.
    old: Vec<Weak<Route>>,
    /// The config servers say that the collection is this one, whatever the note of another that had the name (`SEEN`) says. Of both, the id.
    over: Option<(Vec<u8>, Vec<u8>)>,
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

impl Shard {
    pub fn name(&self, srv: &Server) -> Res<String> {
        if let Some(n) = &*self.me.read().unwrap() {
            return Ok(n.clone());
        }
        let Some(d) = state::one(&srv.db, OWN, "shardIdentity")? else { return err(NOT_YET_INITIALIZED, "this server has not been added to a sharded cluster yet") };
        srv.cluster().set_config(opt_str(&d, "config").unwrap_or(""))?;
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
        let m = srv.cluster();
        let d = m.config()?.ask(
            &doc(|o| {
                o.str("_routing", ns);
                if open_elsewhere() {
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
        // (each time something has changed while this asked. In the end what was heard has to do)
        for _ in 0..5 {
            let (r, sure) = self.learnt(srv, ns, &slot, term)?;
            if sure || srv.db.log.can_write() {
                return Ok(r);
            }
        }
        self.learnt(srv, ns, &slot, term).map(|r| r.0)
    }
    /// The same, and whether nothing has changed since it was asked for.
    fn learnt(&self, srv: &Server, ns: &str, slot: &Slot, term: i64) -> Res<(Arc<Route>, bool)> {
        let (known, news) = {
            let s = slot.st.lock().unwrap();
            if let Some(r) = s.route.as_ref().filter(|_| s.term == term) {
                return Ok((r.clone(), true));
            }
            (s.told.clone().filter(|_| srv.db.log.writing() == Some(s.told_in)), s.news)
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
        Ok((r, s.news == news))
    }
    /// For a transaction from before this member was primary, whose place nothing can have changed.
    pub fn hold(&self, ns: &str) -> Pass {
        let slot = self.slot(ns);
        slot.st.lock().unwrap().writers += 1;
        Pass(slot)
    }
    /// For an order that makes something here for a change of the cluster: `id` is the note by which this shard removes it again if nothing comes of
    /// that. Once the note has gone, nobody would, so the order came too late. Nothing is removed while the result is held.
    pub fn noted(&self, srv: &Server, id: &str) -> Res<std::sync::MutexGuard<'_, ()>> {
        crate::base::work::pool()?;
        let one = self.cleaning.lock().unwrap();
        if state::one(&srv.db, RANGES, id)?.is_none() {
            return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("the change that the note {id} is of is over"));
        }
        Ok(one)
    }
    /// Does a query still go by a time when this range was this shard's? The collection may have had another name then.
    pub fn in_use(&self, ns: &str, uuid: &[u8], me: &str, lo: &[u8], hi: &[u8]) -> bool {
        !self.users(ns, uuid, me, &|_| (lo.to_vec(), hi.to_vec())).is_empty()
    }
    /// What queries go by that give this shard something of a range, which has these bounds by a shard key.
    fn users(&self, ns: &str, uuid: &[u8], me: &str, range: &dyn Fn(&Key) -> (Vec<u8>, Vec<u8>)) -> Vec<Arc<Route>> {
        let slots: Vec<(bool, Arc<Slot>)> = self.slots.read().unwrap().iter().map(|(n, s)| (n == ns, s.clone())).collect();
        let mut used = vec![];
        for (same, slot) in slots {
            let mine = |r: &Arc<Route>| match &r.table {
                Some(t) if t.uuid == uuid => {
                    let (lo, hi) = range(&t.key);
                    t.chunks.iter().any(|c| *c.shard == *me && c.lo < hi && t.key.below(&c.max) > lo)
                }
                Some(_) => false,
                None => same && r.home.as_ref().is_some_and(|h| h.primary == me),
            };
            let mut s = slot.st.lock().unwrap();
            s.route = s.route.take().filter(|r| !mine(r));
            used.extend(s.old.iter().filter_map(Weak::upgrade).filter(|r| mine(r)));
        }
        used
    }
    /// The same for all members: what the primary deletes is soon gone from the others too. A member that does not answer is left out. It may
    /// only hang, with a query in the middle: that one ends when the member hears of the deletes, see `begins`.
    pub fn in_use_anywhere(&self, srv: &Server, ns: &str, uuid: &[u8], lo: &[u8], hi: &[u8]) -> Res<bool> {
        let me = self.name(srv)?;
        if self.in_use(ns, uuid, &me, lo, hi) {
            return Ok(true);
        }
        let Some(r) = srv.repl.as_ref() else { return Ok(false) };
        let (own, Some(c)) = (r.own_host(), r.config()) else { return Ok(false) };
        let others: Vec<String> = c.members.iter().filter(|m| !m.arbiter && Some(&m.host) != own.as_ref()).map(|m| m.host.clone()).collect();
        if others.is_empty() {
            return Ok(false);
        }
        let set = srv.cluster().another(&me, &format!("{}/{}", r.name, others.join(",")))?;
        let bin = |o: &mut Vec<u8>, k: &[u8], v: &[u8]| o.raw(BIN, k, &[&(v.len() as u32).to_le_bytes()[..], &[0], v].concat());
        let ask = doc(|o| {
            o.str("_inUse", ns);
            o.raw(BIN, b"uuid", uuid);
            bin(o, b"lo", lo);
            bin(o, b"hi", hi);
            o.str("$db", "admin");
        });
        let sent: Vec<_> = others.iter().filter_map(|h| set.send(h, &ask, &[]).ok()).collect();
        Ok(sent.into_iter().filter_map(|s| s.answer(Duration::from_secs(2)).ok()).any(|d| opt_bool(&d, "yes", false)))
    }
    /// A mark has come from the primary, or gone there, and what it tells of is about to follow.
    pub fn marked(&self, mark: Option<&[u8]>, ts: u64) {
        let Some(d) = mark else {
            self.swept.fetch_max(ts, AcqRel);
            return;
        };
        let ns = opt_str(d, "nss").unwrap_or("");
        self.coming(ns);
        if let Some(c) = get(d, CLEANING.as_bytes())
            && let Some(me) = self.me.read().unwrap().clone()
            && let Some(u) = get(d, b"uuid")
        {
            let all = self.users(ns, u.v, &me, &|k| (k.bound(opt_doc(c.v, "min")), k.below(opt_doc(c.v, "max"))));
            all.iter().for_each(|r| r.gone.store(true, Release));
        }
    }
    /// A collection is about to go from this member, which follows another one: it was dropped or renamed, or it is on other shards now. Who still
    /// takes it to be here would find nothing, or what came in its place.
    pub fn leaves(&self, ns: &str, uuid: &[u8; 16]) {
        let Some(me) = self.me.read().unwrap().clone() else { return };
        let uuid = binary(4, uuid);
        // (a question that is under way may be answered with what was true before)
        self.stale(ns);
        for r in self.users(ns, &uuid, &me, &|k| (k.bound(&k.end(false)), k.below(&k.end(true)))) {
            r.gone.store(true, Release);
        }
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
        let began = Instant::now();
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
            if writes && open_elsewhere() && began.elapsed() > YIELD {
                // the change may be waiting for what this transaction has written at another shard
                return err(WRITE_CONFLICT, format!("Caused by :: {ns} is being moved :: Please retry your operation or multi-document transaction."));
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
/// This very set, as its members know it.
fn own_members(srv: &Server) -> Res<Arc<mesh::Set>> {
    let Some((r, c)) = srv.repl.as_ref().and_then(|r| Some((r, r.config()?))) else { return own_set(srv) };
    srv.cluster().another("own", &format!("{}/{}", r.name, c.members.iter().filter(|m| !m.arbiter).map(|m| m.host.clone()).collect::<Vec<_>>().join(",")))
}
/// Does a query of this member still go by that?
fn used_here(cx: &mut crate::commands::cmd::Cx, o: &mut Vec<u8>) -> Res<()> {
    let m = &cx.srv.cluster().shard;
    let bin = |k: &str| get(cx.body, k.as_bytes()).filter(|e| e.t == BIN && e.v.len() >= 5).map_or(&[][..], |e| &e.v[5..]);
    let uuid = get(cx.body, b"uuid").map_or(EMPTY, |u| u.v);
    o.bool("yes", m.in_use(cx.arg.as_str().unwrap_or(""), uuid, &m.name(cx.srv)?, bin("lo"), bin("hi")));
    Ok(())
}
/// Does something every few seconds as long as the server runs and is primary.
/// `tell`: what it looks at each time, as it must not wait.
pub fn each(srv: &Arc<Server>, f: fn(&Server) -> Res<()>, tell: fn(&Server) -> Res<()>) {
    const PAUSE: Duration = Duration::from_secs(if cfg!(feature = "tiny-segments") { 2 } else { 10 });
    let mut last = Instant::now();
    while !crate::base::stop::stopped() {
        crate::base::waits::pause(Duration::from_millis(500));
        if !srv.db.log.can_write() {
            continue;
        }
        let due = last.elapsed() >= PAUSE;
        if due {
            last = Instant::now();
        }
        work::begin(false, None, vec![]);
        if let Err(e) = tell(srv).and_then(|_| if due { f(srv) } else { Ok(()) })
            && !mesh::lost(e.code)
            && !mesh::deposed(e.code)
            && e.code != NOT_YET_INITIALIZED
        {
            crate::base::report::say('W', "SHARDING", &format!("noting where the members of the cluster are: {}", e.in_log()));
        }
    }
}
/// Tells the config servers where the members of this shard are, each time that those change.
pub fn tell_members(srv: &Server) -> Res<()> {
    let m = srv.cluster();
    m.tell_members(srv, ("_shardAt", &m.shard.name(srv)?), || Ok(vec![m.config()?]))
}
/// The config servers say where they are.
fn at(cx: &mut crate::commands::cmd::Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(now) = opt_str(cx.body, "host") else { return bad("_at needs to know where the config servers are") };
    let m = cx.srv.cluster();
    m.shard.name(cx.srv)?;
    if m.config()?.name != mesh::Set::read(now)?.0 {
        return err(ILLEGAL_OPERATION, "these are not the config servers of this shard's cluster");
    }
    let own = state::one(&cx.srv.db, OWN, "shardIdentity")?.unwrap_or_default();
    let was = opt_str(&own, "config").unwrap_or("");
    if mesh::same(was, now) {
        return Ok(());
    }
    m.moved(&m.config()?, was, get(&own, b"setId").map(|e| e.v), cx.body)?;
    m.set_config(now)?;
    note_config(cx.srv, now, None)
}
/// Notes who the config servers are, as their members change: after a restart this shard knows nothing but that.
pub fn follow_config(srv: &Server) -> Res<()> {
    let m = srv.cluster();
    m.shard.name(srv)?;
    let Ok(now) = m.config()?.renewed() else { return Ok(()) };
    note_config(srv, &now, m.config()?.given_id())
}
/// `id`: the one that their set has, if that is known.
fn note_config(srv: &Server, now: &str, id: Option<Vec<u8>>) -> Res<()> {
    let Some(d) = state::one(&srv.db, OWN, "shardIdentity")? else { return Ok(()) };
    let id = id.or_else(|| get(&d, b"setId").map(|e| e.v.to_vec()));
    if mesh::same(now, "") || mesh::same(now, opt_str(&d, "config").unwrap_or("")) && get(&d, b"setId").map(|e| e.v) == id.as_deref() {
        return Ok(());
    }
    let new = doc(|o| {
        iter(&d).filter(|e| e.key != b"setId").for_each(|e| if e.key == b"config" { o.str("config", now) } else { o.el(&e) });
        if let Some(id) = &id {
            o.raw(OID, b"setId", id);
        }
    });
    state::keep(&srv.db, OWN, "shardIdentity", Some(&new))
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

/// The optime before which everything has come, going by an answer of a change stream that has no events. Without news the
/// stream goes on giving the token of its last event, and nothing else that happened at that time is still to come.
pub fn token_time(d: &[u8]) -> u64 {
    opt_str(opt_doc(opt_doc(d, "cursor"), "postBatchResumeToken"), "_data").and_then(Token::read).map_or(0, |t| t.past())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::commands::cmd::Cx;
    use crate::{storage::store::Db, base::turns};
    /// While a shard's command waits, and all turns are taken, how long does somebody else wait for the lock at worst?
    pub fn worst(name: &str, body: &[u8], before: impl FnOnce(&Server), run: fn(&mut Cx, &mut Vec<u8>) -> Res<()>, lock: impl Fn(&Server)) -> (Duration, Res<()>) {
        let dir = std::env::temp_dir().join(format!("kalkidb-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::sharding::bring_for_tests();
        let db = Db::open(dir.to_str().unwrap(), false, None).unwrap();
        let mesh = mesh::Mesh::new(crate::base::cluster_part::Part::Shard, None, &db).unwrap();
        let srv = Server::new(db, None, false, 0, None, 1, Some(mesh));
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
                    crate::base::waits::pause(Duration::from_millis(5));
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
        let of = |srv: &Server| srv.cluster().shard.slot("a.b");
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

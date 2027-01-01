//! How chunks, or a collection as a whole, come to a shard. The shard copies it from the one that has it, then follows that one's changes: each document
//! that changed is fetched again. When it has caught up, writes at the other side are held back, the last changes come over,
//! and the config servers hand the chunk over. Until then the documents that are here already are nobody's.
use crate::types::bson::*;
use crate::sharding::cluster::listed_uuid;
use crate::commands::cmd::{Cx, Server};
use crate::base::err::*;
use crate::sharding::mesh::{self, Set};
use crate::storage::oplog::{self, SessionPart};
use crate::sharding::route::Key;
use crate::sharding::shard::{self, RANGES, TOP, put_majority};
use crate::{commands::state, base::work};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const LONG: Duration = Duration::from_secs(600);
/// Bytes of documents in one batch of the copy.
const BATCH: usize = 8 << 20;

/// A chunk on its way to this shard.
pub struct Take {
    id: String,
    /// The change it is part of.
    op: String,
    ns: String,
    /// What it is called here until all of it has come: another name while a collection gets a new shard key.
    into: String,
    from: Arc<Set>,
    /// The shards that a copy under another name is put together from, this one included. A document may go from one to
    /// another meanwhile, so what becomes of it here depends on all of them.
    donors: Vec<Arc<Set>>,
    /// Held while documents are brought up to date, by each that fills the same copy.
    turn: Arc<Mutex<()>>,
    /// The ranges to fetch, as the value of _range, for the shard that has them, and here, where they are nobody's yet.
    range: Vec<u8>,
    range_here: Vec<u8>,
    uuid: Vec<u8>,
    /// A time series. Its documents need no _id and tell of no change, so the other side lets nobody write until all is there.
    series: AtomicBool,
    /// The options and indexes of the collection, as the copy got them.
    look: Mutex<Vec<V<'static>>>,
    st: Mutex<Phase>,
    cv: Condvar,
}
#[derive(Default)]
struct Phase {
    /// All is copied, and little is left to follow.
    steady: bool,
    /// The last change that has to come over; 0 as long as that is not known.
    upto: u64,
    done: bool,
    stop: bool,
    failed: Option<Err>,
    /// Documents and bytes copied.
    docs: i64,
    bytes: i64,
    /// The other side gives the documents at the very top as well. Earlier versions did not.
    top: bool,
}
/// Begins to fetch a chunk.
pub fn take(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let b = cx.body;
    let text = |k: &str| opt_str(b, k).map_or_else(|| bad(format!("_take needs {k}")), |s| Ok(s.to_string()));
    let m = cx.srv.cluster();
    m.shard.name(cx.srv)?;
    m.learn(&shard::shards_in(b))?;
    let donors = get(b, b"donors").iter().flat_map(|a| a.items()).filter_map(|e| e.as_str()).map(|s| m.set(s)).collect::<Res<Vec<_>>>()?;
    let mut t = Take {
        id: text("id")?,
        op: text("op")?,
        ns: cx.arg.as_str().unwrap_or("").into(),
        into: opt_str(b, "into").or(cx.arg.as_str()).unwrap_or("").into(),
        from: m.set(&text("from")?)?,
        donors,
        turn: Arc::default(),
        range: opt_doc(b, "_range").to_vec(),
        range_here: doc(|o| iter(opt_doc(b, "_range")).filter(|e| e.key != b"own").for_each(|e| o.el(&e))),
        uuid: get(b, b"uuid").map_or(vec![], |u| u.v.to_vec()),
        series: AtomicBool::new(false),
        look: Mutex::default(),
        st: Mutex::default(),
        cv: Condvar::new(),
    };
    if !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    let own = shard::own_set(cx.srv)?;
    let Some(srv) = m.server() else { return err(NOT_YET_INITIALIZED, "this server is still starting") };
    let mut all = m.shard.takes.lock().unwrap();
    all.retain(|_, t| {
        let s = t.st.lock().unwrap();
        !s.done && s.failed.is_none()
    });
    if let Some(x) = all.values().find(|x| x.into == t.into && x.op == t.op) {
        t.turn = x.turn.clone();
    }
    let t = Arc::new(t);
    all.insert(t.id.clone(), t.clone());
    drop(all);
    let run = move || {
        work::begin(false, None, vec![]);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.run(&srv, own))).unwrap_or_else(|_| err(INTERNAL_ERROR, "internal error while a chunk was copied"));
        let mut s = t.st.lock().unwrap();
        match r {
            Ok(()) => s.done = true,
            // a duplicate key would look as if the client had written one
            Err(e) => s.failed = Some(if e.code == DUP { Err { code: COMMAND_FAILED, ..e } } else { e }),
        }
        t.cv.notify_all();
    };
    std::thread::Builder::new().name("moving".into()).stack_size(8 << 20).spawn(run).map(|_| ()).or_else(|e| err(UNKNOWN_ERROR, e.to_string()))
}
/// Begins what is said when the other shard of a move could not be reached, so that the move is worth another try.
pub const AWAY: &str = "Data transfer error: ";
/// Waits until a chunk has caught up, or, when told of the last change, until that has come over. Answers with how far it is.
pub fn taken(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let id = cx.arg.as_str().unwrap_or("");
    if let Some(into) = opt_str(cx.body, "into") {
        // that copy is about to be removed, and whoever fills it would only bring it back
        let end = Instant::now() + Duration::from_secs(15);
        let all: Vec<Arc<Take>> = cx.srv.cluster().shard.takes.lock().unwrap().values().filter(|t| t.into == into).cloned().collect();
        while !all.iter().all(|t| t.over()) {
            if Instant::now() > end {
                return err(LOCK_BUSY, format!("{into} is still being filled"));
            }
            crate::base::waits::pause(Duration::from_millis(10));
            work::look()?;
        }
        return Ok(());
    }
    let Some(t) = cx.srv.cluster().shard.takes.lock().unwrap().get(id).cloned() else { return err(CONFLICTING_OPERATION_IN_PROGRESS, format!("this server does not know of the move {id}")) };
    let upto = opt_int(cx.body, "upto", 0) as u64;
    let end = Instant::now() + Duration::from_millis(opt_int(cx.body, "most", 1000) as u64);
    let mut s = t.st.lock().unwrap();
    if opt_bool(cx.body, "stop", false) {
        s.stop = true;
        return Ok(());
    }
    if upto > 0 {
        s.upto = upto;
    }
    while Instant::now() < end && !s.done && s.failed.is_none() && !(s.steady && s.upto == 0) {
        // whoever looks may have to wait for a turn, and the copy needs the lock to go on
        drop(t.cv.wait_timeout(s, Duration::from_millis(20)).unwrap());
        work::look()?;
        s = t.st.lock().unwrap();
    }
    if let Some(e) = &s.failed {
        // it was somebody else who could not be reached: asking this server again would not help
        let away = mesh::lost(e.code) || mesh::deposed(e.code);
        return Err(if away { Err { code: COMMAND_FAILED, msg: format!("{AWAY}{}", e.msg), extra: vec![] } } else { e.clone() });
    }
    if s.done && !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    o.bool("steady", s.steady);
    o.bool("done", s.done);
    o.bool(TOP, s.top);
    o.i64("docs", s.docs);
    o.i64("bytes", s.bytes);
    Ok(())
}
impl Take {
    /// Has it come to an end? If not, it is told to.
    pub fn over(&self) -> bool {
        let mut s = self.st.lock().unwrap();
        s.stop = true;
        s.done || s.failed.is_some()
    }
    /// Does it bring documents into this very collection?
    pub fn fills(&self, ns: &str) -> bool {
        self.into == ns
    }
    /// Would this document be one of those?
    pub fn brings(&self, d: &[u8]) -> bool {
        in_ranges(&self.range_here)(d)
    }
    fn stopped(&self) -> Res<()> {
        if self.st.lock().unwrap().stop || crate::base::stop::stopped() { err(INTERRUPTED, "the move was called off") } else { Ok(()) }
    }
    fn run(&self, srv: &Server, own: Arc<Set>) -> Res<()> {
        let shard = &srv.cluster().shard;
        // one that was given up could still write what is no longer so
        let others: Vec<Arc<Take>> = shard.takes.lock().unwrap().values().filter(|t| t.into == self.into && t.op != self.op).cloned().collect();
        while others.iter().any(|t| !t.over()) {
            self.stopped()?;
            crate::base::waits::pause(Duration::from_millis(10));
        }
        {
            // what an earlier move left here may be on its way out, with the collection
            let _one = shard.cleaning.lock().unwrap();
            let kind = mesh::listing(&self.from, &self.ns, LONG)?;
            self.series.store(kind.is_some_and(|d| opt_str(&d, "type") == Some("timeseries")), Relaxed);
            // the mark comes first: should this end here, what has been made is found by it and goes
            let room = if self.into == self.ns { Some(self.mark(srv, &own)?) } else { None };
            *self.look.lock().unwrap() = make(&self.from, &own, &self.ns, &self.into, &self.uuid)?;
            if let Some(alone) = room {
                self.make_room(srv, &own, alone)?;
            }
        }
        let host = self.from.primary(Instant::now() + mesh::PATIENCE)?;
        Copy { t: self, srv, own, host, late: RefCell::default() }.run()
    }
    /// The range that a chunk has.
    fn bounds(&self) -> Res<(&[u8], &[u8])> {
        get(&self.range, b"ranges").and_then(|a| a.items().next()).map_or_else(|| bad("a move needs a range"), |one| Ok((opt_doc(one.v, "min"), opt_doc(one.v, "max"))))
    }
    /// Notes that the documents of the range are nobody's yet. Says whether some at the very top are to stay.
    fn mark(&self, srv: &Server, own: &Arc<Set>) -> Res<bool> {
        let (min, max) = self.bounds()?;
        let key = Key::parse(opt_doc(&self.range, "key"));
        // Documents at the very top that no note tells of were left here alone by a move of an earlier version: they are not cleared away
        let known = || -> Res<bool> { Ok(shard::ranges(srv, &self.ns)?.any(|d| opt_bool(&d, TOP, false) && key.is_top(opt_doc(&d, "max")))) };
        let series = self.series.load(Relaxed);
        // (there is no index for the key before the collection is there)
        let alone = !series && key.is_top(max) && mesh::listing(own, &self.ns, LONG)?.is_some_and(|d| listed_uuid(&d) == self.uuid) && !known()? && shard::at_top(own, &self.ns, &key, min, max)? > 0;
        // nobody can be reading these as this shard's: it had none of them until now
        let mark = doc(|o| {
            o.str("_id", &self.id);
            o.str("op", &self.op);
            o.str("nss", &self.ns);
            o.raw(BIN, b"uuid", &self.uuid);
            o.doc("min", min);
            o.doc("max", max);
            o.bool("pending", true);
            o.bool(TOP, !alone);
        });
        put(own, "config", RANGES.split_once('.').unwrap().1, &mark, true)?;
        srv.cluster().shard.coming(&self.ns);
        Ok(alone)
    }
    /// Removes documents of the range that are here from before.
    fn make_room(&self, srv: &Server, own: &Arc<Set>, alone: bool) -> Res<()> {
        if self.series.load(Relaxed) {
            return Ok(()); // it goes as a whole, and was made just now
        }
        let shard = &srv.cluster().shard;
        let (min, max) = self.bounds()?;
        let key = Key::parse(opt_doc(&self.range, "key"));
        // a query that saw neither has its snapshot by now
        crate::base::waits::pause(Duration::from_millis(50));
        let (lo, hi) = (key.bound(min), key.below(max));
        // when they were here before, somebody may still be reading them
        let end = Instant::now() + Duration::from_secs(10);
        while shard.in_use_anywhere(srv, &self.ns, &self.uuid, &lo, &hi)? {
            if Instant::now() > end {
                // a cursor that a dead router left can stay for minutes
                return err(EXCEEDED_TIME_LIMIT, format!("documents of {} that were here before are still being read", self.ns));
            }
            self.stopped()?;
            crate::base::waits::pause(Duration::from_millis(20));
        }
        if alone { shard::delete_below(own, &self.ns, &key, min, max)? } else { shard::delete_range(own, &self.ns, &key, min, max)? }
        // older marks go; this one stays, so queries go on looking at whose a document is
        for d in state::rows(srv, RANGES, vec![])? {
            let within = key.bound(opt_doc(&d, "min")) >= lo && key.below(opt_doc(&d, "max")) <= hi;
            let same = get(&d, b"uuid").is_some_and(|u| u.v == self.uuid);
            if same && within && opt_str(&d, "_id") != Some(&self.id) {
                remove(own, opt_str(&d, "_id").unwrap_or(""))?;
            }
        }
        Ok(())
    }
}
/// The thread of a `Take` at work.
struct Copy<'a> {
    t: &'a Take,
    srv: &'a Server,
    /// This server, for commands that it sends itself.
    own: Arc<Set>,
    /// The member that everything is copied from, the primary when this began.
    host: String,
    /// Documents that wait until another one here has given up its value of a unique index: what is here of that one is old, and
    /// its change is still to come. With what stood in the way.
    late: RefCell<(Vec<V<'static>>, String)>,
}
impl Copy<'_> {
    fn ask(&self, body: &[u8]) -> Res<Vec<u8>> {
        self.t.from.send(&self.host, body, &[])?.answer(LONG).and_then(mesh::good)
    }
    /// The database and the collection, as the other side calls it.
    fn there(&self) -> (&str, &str) {
        self.t.ns.split_once('.').unwrap_or((&self.t.ns, ""))
    }
    /// The same here.
    fn here(&self) -> (&str, &str) {
        self.t.into.split_once('.').unwrap_or((&self.t.into, ""))
    }
    fn run(&self) -> Res<()> {
        if self.t.series.load(Relaxed) {
            self.copy()?;
            self.records(0)?;
            loop {
                self.t.stopped()?;
                let mut s = self.t.st.lock().unwrap();
                s.steady = true;
                self.t.cv.notify_all();
                if s.upto > 0 {
                    break;
                }
                drop(s);
                crate::base::waits::pause(Duration::from_millis(10));
            }
            if self.t.into != self.t.ns {
                self.unchanged()?;
            }
            return put(&self.own, "config", "shardBarrier", &doc(|o| o.str("_id", "move")), true);
        }
        // the changes are listened to from before the copy begins
        let first = self.listen()?;
        let stream = opt_int(opt_doc(&first, "cursor"), "id", 0);
        self.copy()?;
        // those that are being written right now come with the rest, later
        let known = self.records(0)?.saturating_sub(10 << 32);
        self.follow(stream, first)?;
        self.records(known)?;
        if self.t.into != self.t.ns {
            // (a change of indexes goes to all shards, and so to a copy of the same name: see everywhere() in the router)
            self.unchanged()?;
        }
        let (db, coll) = self.there();
        let _ = self.ask(&doc(|o| {
            o.str("killCursors", coll);
            o.raw(ARRAY, b"cursors", &V::array([V::i64(stream)]).b);
            o.str("$db", db);
        }));
        // everything that came over is to outlive this member
        put(&self.own, "config", "shardBarrier", &doc(|o| o.str("_id", "move")), true)
    }
    /// Nobody can write to the collection any more, nor change what it is. If somebody has done that while it was copied, the copy lacks it, and
    /// must not take its place.
    fn unchanged(&self) -> Res<()> {
        let now = look(&self.t.from, &self.t.ns)?.map(|l| l.0);
        let same = now.is_some_and(|n| n.len() == self.t.look.lock().unwrap().len() && n.iter().zip(self.t.look.lock().unwrap().iter()).all(|(a, b)| a.b == b.b));
        if same { Ok(()) } else { err(CONFLICTING_OPERATION_IN_PROGRESS, format!("the indexes or options of {} were changed while it was copied. Nothing has moved: try again", self.t.ns)) }
    }
    /// Opens a change stream of the collection. Gives its first batch.
    fn listen(&self) -> Res<Vec<u8>> {
        let (db, coll) = self.there();
        self.ask(&doc(|o| {
            o.str("aggregate", coll);
            let p = o.begin_el(ARRAY, b"pipeline");
            let s = o.begin_el(DOC, b"0");
            let c = o.begin_el(DOC, b"$changeStream");
            o.bool("showMigrationEvents", true);
            o.end(c);
            o.end(s);
            let s = o.begin_el(DOC, b"1");
            let c = o.begin_el(DOC, b"$project");
            o.i32("operationType", 1);
            o.i32("documentKey", 1);
            o.end(c);
            o.end(s);
            o.end(p);
            o.doc("cursor", EMPTY);
            o.str("$db", db);
        }))
    }
    /// Fetches what changes, until the last change that has to come over is here. `d`: the first batch of the stream.
    fn follow(&self, stream: i64, mut d: Vec<u8>) -> Res<()> {
        let (db, coll) = self.there();
        let mut tries = 0;
        loop {
            self.t.stopped()?;
            if opt_int(opt_doc(&d, "cursor"), "id", 0) == 0 {
                return err(INTERRUPTED, format!("{} was dropped or renamed while a chunk of it moved", self.t.ns));
            }
            let mut ids: Vec<V> = mesh::batch(&d).filter_map(|e| get(opt_doc(e, "documentKey"), b"_id")).map(|e| V::new(e.t, e.v)).collect();
            ids.sort_by(|a, b| a.el().cmp(&b.el()));
            ids.dedup_by(|a, b| a.el().same(&b.el()));
            let at = shard::token_time(&d);
            self.renew(&ids)?;
            let mut s = self.t.st.lock().unwrap();
            if !s.steady && ids.len() < 100 {
                s.steady = true;
                self.t.cv.notify_all();
            }
            // a promise is of what comes before its time: the last write itself may still be on its way
            if s.upto > 0 && at > s.upto && ids.is_empty() {
                if self.late.borrow().0.is_empty() {
                    return Ok(());
                }
                // what it waited for may come from another shard
                tries += 1;
                if tries > 100 {
                    return err(COMMAND_FAILED, format!("a unique index stands in the way of documents of {} that come here: {}", self.t.ns, self.late.borrow().1));
                }
            }
            drop(s);
            d = self.ask(&doc(|o| {
                o.i64("getMore", stream);
                o.str("collection", coll);
                o.i32("maxTimeMS", 50);
                o.str("$db", db);
            }))?;
        }
    }
    /// Gives `f` the documents that a find gets at the other side, batch by batch.
    fn find(&self, set: &Arc<Set>, host: &str, what: impl FnOnce(&mut Vec<u8>), mut f: impl FnMut(Vec<u8>) -> Res<()>) -> Res<()> {
        let (db, coll) = self.there();
        let ask = |body: &[u8]| set.send(host, body, &[])?.answer(LONG).and_then(mesh::good);
        let mut d = ask(&doc(|o| {
            o.str("find", coll);
            what(o);
            o.bool("_quiet", true); // (what it gives is stored here)
            if !self.t.series.load(Relaxed) {
                o.doc("_range", &self.t.range);
            }
            o.str("$db", db);
        }))?;
        loop {
            let mut docs = vec![];
            mesh::batch(&d).for_each(|d| docs.extend_from_slice(d));
            f(docs)?;
            let id = opt_int(opt_doc(&d, "cursor"), "id", 0);
            if id == 0 {
                return Ok(());
            }
            d = ask(&doc(|o| {
                o.i64("getMore", id);
                o.str("collection", coll);
                o.str("$db", db);
            }))?;
        }
    }
    fn copy(&self) -> Res<()> {
        let all = |o: &mut Vec<u8>| o.bool("noCursorTimeout", true);
        self.find(&self.t.from, &self.host, all, |docs| {
            self.t.stopped()?;
            // It has come from another shard meanwhile, or two of them have it. From a single shard one comes twice when it was deleted
            // and inserted again while this read. What is here may also be the copy that a document left behind when its shard key
            // changed, or one with another shard key: those are not in this range, stay, and make this fail.
            let twice = self.store(&docs)?;
            self.renew(&twice)
        })
    }
    /// Brings over what the other side knows of retryable writes to these documents, which may be repeated here from now on.
    /// Gives the time up to which that is.
    fn records(&self, mut after: u64) -> Res<u64> {
        let db = &self.srv.db;
        let (name, coll) = self.there();
        let mut upto = 0;
        loop {
            self.t.stopped()?;
            let d = self.ask(&doc(|o| {
                o.str("_records", coll);
                o.i64("after", after as i64);
                iter(&self.t.range_here).for_each(|e| o.el(&e));
                o.str("$db", name);
            }))?;
            for r in get(&d, b"records").iter().flat_map(|a| a.items()) {
                let Some(part) = get(r.v, b"s").and_then(|s| SessionPart::try_from(s.v.get(5..)?).ok()) else { continue };
                let stmt = opt_int(r.v, "t", 0) as i32;
                let mut flags = opt_int(r.v, "f", 0) as u32 & (0xff | oplog::UPSERT | oplog::MODIFY | oplog::AFTER) | oplog::SESSION | oplog::STATEMENT;
                let mut extras = [&part[..], &stmt.to_le_bytes()].concat();
                for (k, bit) in [(b"b", oplog::BEFORE), (b"k", oplog::KEYED)] {
                    if let Some(x) = get(r.v, k) {
                        flags |= bit;
                        extras.extend_from_slice(x.v);
                    }
                }
                let data = doc(|o| {
                    o.doc("n", &doc(|o| o.i32("$sessionMigrateInfo", 1)));
                    o.raw(BIN, b"u", &self.t.uuid);
                    o.doc("d", opt_doc(r.v, "d"));
                });
                db.sessions.bring(db, &part, stmt, flags, &extras, &data)?;
            }
            if upto == 0 {
                upto = opt_int(&d, "now", 0) as u64;
                self.t.st.lock().unwrap().top = opt_bool(&d, TOP, false);
            }
            if !opt_bool(&d, "more", false) {
                return Ok(upto);
            }
            after = opt_int(&d, "after", 0) as u64;
        }
    }
    /// Refuses documents outside the ranges that are to come here: they would be there twice, or get lost.
    fn asked_for(&self, mut docs: &[u8]) -> Res<()> {
        let ours = in_ranges(&self.t.range_here);
        while !docs.is_empty() {
            let (d, rest) = docs.split_at(rd32(docs) as usize);
            if !ours(d) {
                return err(INTERNAL_ERROR, format!("the other shard has sent a document of {} that does not belong to what is moved", self.t.ns));
            }
            docs = rest;
        }
        Ok(())
    }
    /// Inserts documents that are not there yet. Gives the _ids of those that are.
    fn store(&self, docs: &[u8]) -> Res<Vec<V<'static>>> {
        let (db, coll) = self.here();
        let mut twice = vec![];
        let mut rest = docs;
        while !rest.is_empty() {
            let mut n = 0;
            let mut count = 0;
            while n < rest.len() && n < BATCH && count < 50_000 {
                n += rd32(&rest[n..]) as usize;
                count += 1;
            }
            let (now, later) = rest.split_at(n);
            if !self.t.series.load(Relaxed) {
                self.asked_for(now)?;
            }
            let body = doc(|o| {
                o.str("insert", coll);
                o.bool("ordered", false);
                o.bool("_quiet", true);
                o.bool("bypassDocumentValidation", true);
                let w = o.begin_el(DOC, b"writeConcern");
                o.i32("w", 1);
                o.end(w);
                o.str("$db", db);
            });
            if self.srv.db.coll(&self.t.into)?.is_none_or(|c| self.t.uuid.get(5..) != Some(&c.uuid[..])) {
                // an insert would make another one
                return err(INTERRUPTED, format!("{} was dropped while documents came in", self.t.into));
            }
            let h = self.own.hosts()[0].clone();
            let d = self.own.send(&h, &body, &[("documents", now)])?.answer(LONG).and_then(mesh::good)?;
            let errors: Vec<El> = get(&d, b"writeErrors").iter().flat_map(|a| a.items()).collect();
            if !errors.is_empty() && errors.iter().all(|e| opt_int(e.v, "code", 0) == DUP as i64) {
                // another document here may have the value of a unique index that this one has now
                let by_id = |e: &El| iter(opt_doc(e.v, "keyPattern")).map(|k| k.key).eq([&b"_id"[..]]);
                let at: std::collections::HashMap<i64, bool> = errors.iter().map(|e| (opt_int(e.v, "index", 0), by_id(e))).collect();
                if let Some(e) = errors.iter().find(|e| !by_id(e)) {
                    self.late.borrow_mut().1 = opt_str(e.v, "errmsg").unwrap_or("").into();
                }
                let mut p = now;
                for i in 0..count {
                    let (d, rest) = p.split_at(rd32(p) as usize);
                    p = rest;
                    if let Some(by_id) = at.get(&i) {
                        let id = get(d, b"_id").unwrap_or(El::MISSING);
                        let id = V::own(id.t, id.v.to_vec());
                        if *by_id { twice.push(id) } else { self.late.borrow_mut().0.push(id) }
                    }
                }
                count -= at.len() as i64;
            } else {
                mesh::no_write_error(d)?;
            }
            let mut s = self.t.st.lock().unwrap();
            s.docs += count;
            s.bytes += n as i64;
            drop(s);
            rest = later;
        }
        Ok(twice)
    }
    /// Brings documents up to date.
    fn renew(&self, ids: &[V]) -> Res<()> {
        // with those that had to wait
        let late = std::mem::take(&mut self.late.borrow_mut().0);
        let mut ids: Vec<V> = ids.iter().map(|v| V::of(v.el())).chain(late).collect();
        ids.sort_by(|a, b| a.el().cmp(&b.el()));
        ids.dedup_by(|a, b| a.el().same(&b.el()));
        for part in ids.chunks(500) {
            // on its way from one shard to another a document may be at both for a moment
            let mut tries = 0;
            while let Err(e) = self.again(part) {
                tries += 1;
                if e.code != DUP || self.t.donors.is_empty() || tries > 100 {
                    return Err(e);
                }
                crate::base::waits::pause(Duration::from_millis(100));
            }
        }
        Ok(())
    }
    /// Brings some documents to the state they have at the other side, or the other sides.
    fn again(&self, ids: &[V]) -> Res<()> {
        self.t.stopped()?;
        let _turn = self.t.turn.lock().unwrap_or_else(|e| e.into_inner());
        let (db, coll) = self.here();
        let among = |o: &mut Vec<u8>, key: &str| {
            let q = o.begin_el(DOC, key.as_bytes());
            let i = o.begin_el(DOC, b"_id");
            o.raw(ARRAY, b"$in", &V::array(ids.iter().map(|v| V::of(v.el()))).b);
            o.end(i);
            o.end(q);
        };
        let mut docs = vec![];
        let mut read = |set: &Arc<Set>, host: &str| {
            self.find(set, host, |o| among(o, "filter"), |mut some| {
                docs.append(&mut some);
                Ok(())
            })
        };
        read(&self.t.from, &self.host)?;
        for s in self.t.donors.iter().filter(|s| s.id != self.t.from.id) {
            read(s, &s.primary(Instant::now() + mesh::PATIENCE)?)?;
        }
        loop {
            self.own.ask(
                &doc(|o| {
                    o.str("delete", coll);
                    let a = o.begin_el(ARRAY, b"deletes");
                    let x = o.begin_el(DOC, b"0");
                    among(o, "q");
                    o.i32("limit", 0);
                    o.end(x);
                    o.end(a);
                    o.doc("_range", &self.t.range_here);
                    o.bool("_quiet", true);
                    let w = o.begin_el(DOC, b"writeConcern");
                    o.i32("w", 1);
                    o.end(w);
                    o.str("$db", db);
                }),
                LONG,
            )
            .and_then(mesh::no_write_error)?;
            let twice = self.store(&docs)?;
            if twice.is_empty() {
                return Ok(());
            }
            // it may only be what the document left here when it got another shard key and went
            if self.t.into != self.t.ns || !shard::clear(self.srv, &self.t.ns, &twice)? {
                return err(DUP, format!("two shards have a document of {} with the _id {}", self.t.ns, crate::types::show::json(&twice[0].el())));
            }
        }
    }
}
/// Does a document lie in one of these `ranges` of this `key`? In doubt it does, and without ranges everything does.
fn in_ranges(d: &[u8]) -> impl Fn(&[u8]) -> bool {
    let key = Key::parse(opt_doc(d, "key"));
    let none = get(d, b"ranges").is_none();
    let all: Vec<_> = get(d, b"ranges").iter().flat_map(|a| a.items()).map(|x| (key.bound(opt_doc(x.v, "min")), key.below(opt_doc(x.v, "max")))).collect();
    move |d| {
        let whole = iter(&key.names(d)).filter(|e| e.key != b"_id").count() >= key.fields.iter().filter(|f| *f.0.s != *"_id").count();
        none || !whole || key.of(d).is_ok_and(|k| all.iter().any(|(lo, hi)| k >= *lo && k < *hi))
    }
}
/// Records of retryable writes to documents of some ranges, for the shard that is about to get those.
pub fn records(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let db = &cx.srv.db;
    let Some(c) = db.coll(&format!("{}.{}", cx.db, cx.arg.as_str().unwrap_or("")))? else { return Ok(()) };
    let ours = in_ranges(cx.body);
    o.i64("now", db.log.last().ts as i64);
    o.bool(TOP, true);
    let list = db.sessions.written(opt_int(cx.body, "after", 0) as u64);
    let (mut i, mut n, mut last) = (0, 0, 0);
    let from = o.len();
    let a = o.begin_el(ARRAY, b"records");
    let _still = db.log.reading.read().unwrap();
    while i < list.len() && o.len() - from < BATCH {
        let mut at = db.log.seek(list[i].0 - 1);
        let first = i;
        db.log.walk(&mut at, &mut |off, r| {
            let Some(s) = r.stamp() else { return true };
            // some may be gone from the log
            while i < list.len() && list[i].0 < s.ts {
                i += 1;
            }
            let Some((ts, part, was)) = list.get(i) else { return false };
            if *ts != s.ts {
                // the next may be far away
                return i == first || db.log.seek(ts - 1).0 == at_seg(&db.log, s.ts);
            }
            i += 1;
            last = *ts;
            if !db.log.intact(off) {
                crate::base::work::met_hurt(off);
                return false;
            }
            let p = oplog::parts(s.flags, r.extras());
            let here = if r.kind == crate::storage::log::NOTE { get(r.data, b"u").is_some_and(|u| u.v[5..] == c.uuid) } else { r.coll == c.id };
            // Of a small change from before this set became a shard the record may still say how to find the rest of the document. If it does
            // not, nobody can tell whose it is, and it does no harm to have too many.
            let whole = if r.kind == crate::storage::log::PATCH { db.log.whole(r) } else { None };
            let unsure = r.kind == crate::storage::log::PATCH && whole.is_none();
            let d = whole.as_deref().unwrap_or(oplog::kept(r));
            let before = p.was(Some(d));
            if here && (unsure || [Some(d).filter(|_| s.flags as u8 != oplog::DELETE), p.key, before.as_deref()].into_iter().flatten().any(&ours) || p.key.is_none() && s.flags as u8 == oplog::DELETE) {
                let x = o.begin_el(DOC, &idx(n));
                n += 1;
                o.bin("s", 0, part);
                // documents inserted together share their time: only the record itself tells which statement it is
                o.i32("t", p.stmt.unwrap_or(was.stmt));
                o.i32("f", s.flags as i32);
                o.doc("d", d);
                if let Some(b) = &before {
                    o.doc("b", b);
                }
                if let Some(k) = p.key {
                    o.doc("k", k);
                }
                o.end(x);
            }
            o.len() - from < BATCH
        });
        if i == first {
            i += 1; // it is no longer in the log
        }
        crate::base::work::intact()?;
    }
    o.end(a);
    o.i64("after", last as i64);
    o.bool("more", i < list.len());
    Ok(())
}
/// The segment to look in for what was written at this time.
fn at_seg(log: &crate::storage::log::Log, ts: u64) -> u64 {
    log.seek(ts - 1).0
}
/// Puts a document in the place of the one with its _id.
pub fn put(at: &Arc<Set>, db: &str, coll: &str, d: &[u8], majority: bool) -> Res<()> {
    let id = get(d, b"_id").unwrap_or(El::MISSING);
    at.ask(
        &doc(|o| {
            o.str("update", coll);
            let a = o.begin_el(ARRAY, b"updates");
            let x = o.begin_el(DOC, b"0");
            let q = o.begin_el(DOC, b"q");
            o.raw(id.t, b"_id", id.v);
            o.end(q);
            o.doc("u", d);
            o.bool("upsert", true);
            o.end(x);
            o.end(a);
            if majority {
                put_majority(o);
            }
            o.str("$db", db);
        }),
        LONG,
    )
    .and_then(mesh::no_write_error)
}
pub fn remove(own: &Arc<Set>, range: &str) -> Res<()> {
    own.ask(
        &doc(|o| {
            o.str("delete", RANGES.split_once('.').unwrap().1);
            let a = o.begin_el(ARRAY, b"deletes");
            let x = o.begin_el(DOC, b"0");
            let q = o.begin_el(DOC, b"q");
            o.str("_id", range);
            o.end(q);
            o.i32("limit", 1);
            o.end(x);
            o.end(a);
            put_majority(o);
            o.str("$db", "config");
        }),
        LONG,
    )
    .and_then(mesh::no_write_error)
}
/// The indexes of a collection but that of _id, as they are made.
fn indexes(at: &Arc<Set>, ns: &str) -> Res<Vec<V<'static>>> {
    let (db, coll) = ns.split_once('.').unwrap_or((ns, ""));
    let list = at.ask(
        &doc(|o| {
            o.str("listIndexes", coll);
            let c = o.begin_el(DOC, b"cursor");
            o.i32("batchSize", 1000);
            o.end(c);
            o.str("$db", db);
        }),
        LONG,
    )?;
    Ok(mesh::batch(&list).filter(|d| opt_str(d, "name") != Some("_id_")).map(|d| V::own(DOC, crate::storage::index::to_copy(d))).collect())
}
/// What a collection is like: its options and then its indexes in the order of their names, for comparing. And what is listed of it.
fn look(at: &Arc<Set>, ns: &str) -> Res<Option<(Vec<V<'static>>, Vec<u8>)>> {
    let Some(d) = mesh::listing(at, ns, LONG)? else { return Ok(None) };
    let mut ix = indexes(at, ns)?;
    ix.sort_by(|a, b| a.b.cmp(&b.b));
    ix.insert(0, V::new(DOC, opt_doc(&d, "options")));
    Ok(Some((ix, d)))
}
fn drop_view(at: &Arc<Set>, db: &str, name: &str) -> Res<()> {
    let d = doc(|o| {
        o.str("drop", name);
        o.bool("_quiet", true);
        put_majority(o);
        o.str("$db", db);
    });
    at.ask(&d, LONG).map(|_| ())
}
/// Makes a collection that another shard has, with the same id, options and indexes. Gives what it is like.
pub fn make(from: &Arc<Set>, to: &Arc<Set>, ns: &str, into: &str, uuid: &[u8]) -> Res<Vec<V<'static>>> {
    let ((db, coll), new) = (ns.split_once('.').unwrap_or((ns, "")), into.split_once('.').map_or("", |x| x.1));
    let have = |at: &Arc<Set>, coll: &str| mesh::listing(at, &format!("{db}.{coll}"), LONG);
    let Some(there) = have(from, coll)? else { return err(NS_NOT_FOUND, format!("{ns} does not exist on the shard {}", from.id)) };
    let mut here = have(to, new)?;
    if here.as_ref().is_some_and(|d| opt_str(d, "type") == Some("view")) {
        // The name belongs to a collection of the cluster. So this is a view that a movePrimary left behind, which nobody can see any more
        drop_view(to, db, new)?;
        here = None;
    }
    // (one that is here already may have indexes that are gone at the other side)
    let mut had: Vec<V> = if here.is_some() { indexes(to, into)? } else { vec![] };
    match here {
        Some(d) if listed_uuid(&d) == uuid => {}
        Some(_) => return err(INVALID_UUID, format!("{ns} exists on both shards, but with different ids")),
        None => {
            to.ask(
                &doc(|o| {
                    o.str("create", new);
                    iter(opt_doc(&there, "options")).for_each(|e| o.el(&e));
                    o.raw(BIN, b"_uuid", uuid);
                    o.bool("_quiet", true);
                    put_majority(o);
                    o.str("$db", db);
                }),
                LONG,
            )?;
        }
    }
    // An index that is made or dropped meanwhile is caught here, or by the router, which asks once more those that had no such
    // collection: see everywhere() there.
    for _ in 0..10 {
        let now = indexes(from, ns)?;
        let only = |a: &[V], b: &[V]| -> Vec<V> { a.iter().filter(|x| !b.iter().any(|y| x.b == y.b)).map(|x| V::new(DOC, &x.b)).collect() };
        let (old, new_ones) = (only(&had, &now), only(&now, &had));
        if old.is_empty() && new_ones.is_empty() {
            break;
        }
        for i in &old {
            let gone = to.ask(
                &doc(|o| {
                    o.str("dropIndexes", new);
                    o.str("index", opt_str(&i.b, "name").unwrap_or(""));
                    put_majority(o);
                    o.str("$db", db);
                }),
                LONG,
            );
            if let Err(e) = gone
                && e.code != INDEX_NOT_FOUND
            {
                return Err(e);
            }
        }
        if !new_ones.is_empty() {
            to.ask(
                &doc(|o| {
                    o.str("createIndexes", new);
                    o.raw(ARRAY, b"indexes", &V::array(new_ones).b);
                    o.bool("_quiet", true);
                    put_majority(o);
                    o.str("$db", db);
                }),
                LONG,
            )?;
        }
        had = now;
    }
    had.sort_by(|a, b| a.b.cmp(&b.b));
    had.insert(0, V::new(DOC, opt_doc(&there, "options")));
    Ok(had)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn who_asks_how_far_a_copy_is_waits_for_a_turn_without_the_lock() {
        let set = Set::of_nobody("a", "a/localhost:1");
        let text = String::new;
        let t = Arc::new(Take { id: text(), op: text(), ns: text(), into: text(), from: set, donors: vec![], turn: Arc::default(), range: vec![], range_here: vec![], uuid: vec![], series: AtomicBool::new(false), look: Mutex::default(), st: Mutex::default(), cv: Condvar::new() });
        let body = doc(|o| {
            o.str("_taken", "1");
            o.i32("most", 100);
        });
        let before = |srv: &crate::commands::cmd::Server| _ = srv.cluster().shard.takes.lock().unwrap().insert("1".into(), t.clone());
        let (most, r) = shard::tests::worst("taken", &body, before, taken, |_| drop(t.st.lock().unwrap()));
        assert!(r.is_ok() && most < Duration::from_millis(500), "{most:?}");
    }
}

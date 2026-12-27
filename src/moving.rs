//! How chunks, or a collection as a whole, come to a shard. The shard copies it from the one that has it, then follows that one's changes: each document
//! that changed is fetched again. When it has caught up, writes at the other side are held back, the last changes come over,
//! and the config servers hand the chunk over. Until then the documents that are here already are nobody's.
use crate::bson::*;
use crate::cmd::Cx;
use crate::err::*;
use crate::mesh::{self, Set};
use crate::oplog::{self, SessionPart, doc};
use crate::route::Key;
use crate::shard::{self, RANGES, put_majority};
use crate::{state, work};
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
}
/// Begins to fetch a chunk.
pub fn take(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let b = cx.body;
    let text = |k: &str| opt_str(b, k).map_or_else(|| bad(format!("_take needs {k}")), |s| Ok(s.to_string()));
    let m = cx.srv.mesh.as_ref().unwrap();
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
        st: Mutex::default(),
        cv: Condvar::new(),
    };
    if !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    let own = shard::own_set(cx.srv)?;
    // a small part of the server for the thread, which may outlive the command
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
    let cleaning = m.shard.cleaning.clone();
    let run = move || {
        work::begin(false, None, vec![]);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.run(&own, &cleaning))).unwrap_or_else(|_| err(1, "internal error while a chunk was copied"));
        let mut s = t.st.lock().unwrap();
        match r {
            Ok(()) => s.done = true,
            // a duplicate key would look as if the client had written one
            Err(e) => s.failed = Some(if e.code == DUP { Err { code: 125, ..e } } else { e }),
        }
        t.cv.notify_all();
    };
    std::thread::Builder::new().name("moving".into()).stack_size(8 << 20).spawn(run).map(|_| ()).or_else(|e| err(8, e.to_string()))
}
/// Begins what is said when the other shard of a move could not be reached, so that the move is worth another try.
pub const AWAY: &str = "Data transfer error: ";
/// Waits until a chunk has caught up, or, when told of the last change, until that has come over. Answers with how far it is.
pub fn taken(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let id = cx.arg.as_str().unwrap_or("");
    if let Some(into) = opt_str(cx.body, "into") {
        // that copy is about to be removed, and whoever fills it would only bring it back
        let end = Instant::now() + Duration::from_secs(15);
        let all: Vec<Arc<Take>> = cx.srv.mesh.as_ref().unwrap().shard.takes.lock().unwrap().values().filter(|t| t.into == into).cloned().collect();
        while !all.iter().all(|t| t.over()) {
            if Instant::now() > end {
                return err(46, format!("{into} is still being filled"));
            }
            std::thread::sleep(Duration::from_millis(10));
            work::look()?;
        }
        return Ok(());
    }
    let Some(t) = cx.srv.mesh.as_ref().unwrap().shard.takes.lock().unwrap().get(id).cloned() else { return err(117, format!("this server does not know of the move {id}")) };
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
        return Err(if away { Err { code: 125, msg: format!("{AWAY}{}", e.msg), extra: vec![] } } else { e.clone() });
    }
    if s.done && !cx.srv.db.log.can_write() {
        return err(NOT_PRIMARY, "not primary");
    }
    o.bool("steady", s.steady);
    o.bool("done", s.done);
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
    fn stopped(&self) -> Res<()> {
        if self.st.lock().unwrap().stop || crate::stopped() { err(INTERRUPTED, "the move was called off") } else { Ok(()) }
    }
    fn split(&self) -> (&str, &str) {
        self.ns.split_once('.').unwrap_or((&self.ns, ""))
    }
    /// The database and the name here.
    fn here(&self) -> (&str, &str) {
        self.into.split_once('.').unwrap_or((&self.into, ""))
    }
    fn run(&self, own: &Arc<Set>, cleaning: &Mutex<()>) -> Res<()> {
        // one that was given up could still write what is no longer so
        let shard = &mesh::srv().unwrap().mesh.as_ref().unwrap().shard;
        let others: Vec<Arc<Take>> = shard.takes.lock().unwrap().values().filter(|t| t.into == self.into && t.op != self.op).cloned().collect();
        while others.iter().any(|t| !t.over()) {
            self.stopped()?;
            std::thread::sleep(Duration::from_millis(10));
        }
        // what an earlier move left here may be on its way out, with the collection
        let one = cleaning.lock().unwrap();
        make(&self.from, own, &self.ns, &self.into, &self.uuid)?;
        if self.into == self.ns {
            let Some(one) = get(&self.range, b"ranges").and_then(|a| a.items().next()) else { return bad("a move needs a range") };
            let (min, max) = (opt_doc(one.v, "min"), opt_doc(one.v, "max"));
            let key = Key::parse(opt_doc(&self.range, "key"));
            // nobody can be reading these as this shard's: it had none of them until now
            let mark = doc(|o| {
                o.str("_id", &self.id);
                o.str("op", &self.op);
                o.str("nss", &self.ns);
                o.raw(BIN, b"uuid", &self.uuid);
                o.doc("min", min);
                o.doc("max", max);
                o.bool("pending", true);
            });
            put(own, "config", RANGES.split_once('.').unwrap().1, &mark, true)?;
            shard.coming(&self.ns);
            // a query that saw neither has its snapshot by now
            std::thread::sleep(Duration::from_millis(50));
            let (lo, hi) = (key.bound(min), key.bound(max));
            // when they were here before, somebody may still be reading them
            let me = shard.name(mesh::srv().unwrap())?;
            let end = Instant::now() + Duration::from_secs(10);
            while shard.in_use(&self.ns, &self.uuid, &me, &lo, &hi) {
                if Instant::now() > end {
                    // a cursor that a dead router left can stay for minutes
                    return err(262, format!("documents of {} that were here before are still being read", self.ns));
                }
                self.stopped()?;
                std::thread::sleep(Duration::from_millis(20));
            }
            shard::delete_range(own, &self.ns, &key, min, max)?;
            // older marks go; this one stays, so queries go on looking at whose a document is
            for d in state::rows(mesh::srv().unwrap(), RANGES, vec![])? {
                let within = key.bound(opt_doc(&d, "min")) >= lo && key.bound(opt_doc(&d, "max")) <= hi;
                let same = get(&d, b"uuid").is_some_and(|u| u.v == self.uuid);
                if same && within && opt_str(&d, "_id") != Some(&self.id) {
                    remove(own, opt_str(&d, "_id").unwrap_or(""))?;
                }
            }
        }
        drop(one);
        let from = self.from.primary(Instant::now() + mesh::PATIENCE)?;
        let ask = |body: &[u8], most: Duration| self.from.send(&from, body, &[])?.answer(most).and_then(mesh::good);
        let (dbname, coll) = self.split();
        // the changes are listened to from before the copy begins
        let first = ask(
            &doc(|o| {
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
                o.str("$db", dbname);
            }),
            LONG,
        )?;
        let stream = opt_int(opt_doc(&first, "cursor"), "id", 0);
        let mut next = Some(first);
        self.copy(&ask, own)?;
        // those that are being written right now come with the rest, later
        let known = self.records(&ask, 0)?.saturating_sub(10 << 32);
        loop {
            self.stopped()?;
            let d = match next.take() {
                Some(d) => d,
                None => ask(
                    &doc(|o| {
                        o.i64("getMore", stream);
                        o.str("collection", coll);
                        o.i32("maxTimeMS", 50);
                        o.str("$db", dbname);
                    }),
                    LONG,
                )?,
            };
            let c = opt_doc(&d, "cursor");
            if opt_int(c, "id", 0) == 0 {
                return err(INTERRUPTED, format!("{} was dropped or renamed while a chunk of it moved", self.ns));
            }
            let events = get(c, b"nextBatch").or_else(|| get(c, b"firstBatch"));
            let mut ids: Vec<V> = events.iter().flat_map(|e| e.items()).filter_map(|e| get(opt_doc(e.v, "documentKey"), b"_id")).map(|e| V::new(e.t, e.v)).collect();
            ids.sort_by(|a, b| a.el().cmp(&b.el()));
            ids.dedup_by(|a, b| a.el().same(&b.el()));
            let at = shard::token_time(&d);
            self.renew(&ask, own, &ids)?;
            let mut s = self.st.lock().unwrap();
            if !s.steady && ids.len() < 100 {
                s.steady = true;
                self.cv.notify_all();
            }
            // a promise is of what comes before its time: the last write itself may still be on its way
            if s.upto > 0 && at > s.upto && ids.is_empty() {
                break;
            }
        }
        self.records(&ask, known)?;
        let _ = ask(
            &doc(|o| {
                o.str("killCursors", coll);
                o.raw(ARRAY, b"cursors", &V::array([V::i64(stream)]).b);
                o.str("$db", dbname);
            }),
            LONG,
        );
        // everything that came over is to outlive this member
        put(own, "config", "shardBarrier", &doc(|o| o.str("_id", "move")), true)
    }
    fn copy(&self, ask: &dyn Fn(&[u8], Duration) -> Res<Vec<u8>>, own: &Arc<Set>) -> Res<()> {
        let (db, coll) = self.split();
        let mut d = ask(
            &doc(|o| {
                o.str("find", coll);
                o.doc("_range", &self.range);
                o.bool("noCursorTimeout", true);
                o.str("$db", db);
            }),
            LONG,
        )?;
        loop {
            self.stopped()?;
            let c = opt_doc(&d, "cursor");
            let docs: Vec<u8> = get(c, b"nextBatch").or_else(|| get(c, b"firstBatch")).iter().flat_map(|a| a.items()).flat_map(|e| e.v.to_vec()).collect();
            // It has come from another shard meanwhile, or two of them have it. From a single shard one comes twice when it was deleted
            // and inserted again while this read. What is here may also be the copy that a document left behind when its shard key
            // changed, or one with another shard key: those are not in this range, stay, and make this fail.
            let twice = self.store(own, &docs)?;
            self.renew(ask, own, &twice)?;
            let id = opt_int(c, "id", 0);
            if id == 0 {
                return Ok(());
            }
            d = ask(
                &doc(|o| {
                    o.i64("getMore", id);
                    o.str("collection", coll);
                    o.str("$db", db);
                }),
                LONG,
            )?;
        }
    }
    /// Brings over what the other side knows of retryable writes to these documents, which may be repeated here from now on.
    /// Gives the time up to which that is.
    fn records(&self, ask: &dyn Fn(&[u8], Duration) -> Res<Vec<u8>>, mut after: u64) -> Res<u64> {
        let db = &mesh::srv().unwrap().db;
        let (name, coll) = self.split();
        let mut upto = 0;
        loop {
            self.stopped()?;
            let d = ask(
                &doc(|o| {
                    o.str("_records", coll);
                    o.i64("after", after as i64);
                    iter(&self.range_here).for_each(|e| o.el(&e));
                    o.str("$db", name);
                }),
                LONG,
            )?;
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
                    o.raw(BIN, b"u", &self.uuid);
                    o.doc("d", opt_doc(r.v, "d"));
                });
                db.sessions.bring(db, &part, stmt, flags, &extras, &data)?;
            }
            if upto == 0 {
                upto = opt_int(&d, "now", 0) as u64;
            }
            if !opt_bool(&d, "more", false) {
                return Ok(upto);
            }
            after = opt_int(&d, "after", 0) as u64;
        }
    }
    /// Inserts documents that are not there yet. Gives the _ids of those that are.
    fn store(&self, own: &Arc<Set>, docs: &[u8]) -> Res<Vec<V<'static>>> {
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
            if mesh::srv().unwrap().db.coll(&self.into)?.is_none_or(|c| self.uuid.get(5..) != Some(&c.uuid[..])) {
                // an insert would make another one
                return err(INTERRUPTED, format!("{} was dropped while documents came in", self.into));
            }
            let h = own.hosts()[0].clone();
            let d = own.send(&h, &body, &[("documents", now)])?.answer(LONG).and_then(mesh::good)?;
            let errors: Vec<El> = get(&d, b"writeErrors").iter().flat_map(|a| a.items()).collect();
            if !errors.is_empty() && errors.iter().all(|e| opt_int(e.v, "code", 0) == DUP as i64) {
                let at: std::collections::HashSet<i64> = errors.iter().map(|e| opt_int(e.v, "index", 0)).collect();
                let mut p = now;
                for i in 0..count {
                    let (d, rest) = p.split_at(rd32(p) as usize);
                    p = rest;
                    if at.contains(&i) {
                        let id = get(d, b"_id").unwrap_or(El::MISSING);
                        twice.push(V::own(id.t, id.v.to_vec()));
                    }
                }
                count -= at.len() as i64;
            } else {
                shard::no_write_error(d)?;
            }
            let mut s = self.st.lock().unwrap();
            s.docs += count;
            s.bytes += n as i64;
            drop(s);
            rest = later;
        }
        Ok(twice)
    }
    fn renew(&self, ask: &dyn Fn(&[u8], Duration) -> Res<Vec<u8>>, own: &Arc<Set>, ids: &[V]) -> Res<()> {
        for part in ids.chunks(500) {
            // on its way from one shard to another a document may be at both for a moment
            let mut tries = 0;
            while let Err(e) = self.again(ask, own, part) {
                tries += 1;
                if e.code != DUP || self.donors.is_empty() || tries > 100 {
                    return Err(e);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        Ok(())
    }
    /// Brings some documents to the state they have at the other side, or the other sides.
    fn again(&self, ask: &dyn Fn(&[u8], Duration) -> Res<Vec<u8>>, own: &Arc<Set>, ids: &[V]) -> Res<()> {
        self.stopped()?;
        let _turn = self.turn.lock().unwrap_or_else(|e| e.into_inner());
        let (db, coll) = self.split();
        let among = |o: &mut Vec<u8>, key: &str| {
            let q = o.begin_el(DOC, key.as_bytes());
            let i = o.begin_el(DOC, b"_id");
            o.raw(ARRAY, b"$in", &V::array(ids.iter().map(|v| V::of(v.el()))).b);
            o.end(i);
            o.end(q);
        };
        let mut docs = vec![];
        let mut read = |ask: &dyn Fn(&[u8], Duration) -> Res<Vec<u8>>| -> Res<()> {
            let mut d = ask(
                &doc(|o| {
                    o.str("find", coll);
                    among(o, "filter");
                    o.doc("_range", &self.range);
                    o.str("$db", db);
                }),
                LONG,
            )?;
            loop {
                let c = opt_doc(&d, "cursor");
                get(c, b"nextBatch").or_else(|| get(c, b"firstBatch")).iter().flat_map(|a| a.items()).for_each(|e| docs.extend_from_slice(e.v));
                let id = opt_int(c, "id", 0);
                if id == 0 {
                    return Ok(());
                }
                d = ask(
                    &doc(|o| {
                        o.i64("getMore", id);
                        o.str("collection", coll);
                        o.str("$db", db);
                    }),
                    LONG,
                )?;
            }
        };
        read(ask)?;
        for s in self.donors.iter().filter(|s| s.id != self.from.id) {
            let at = s.primary(Instant::now() + mesh::PATIENCE)?;
            read(&|body, most| s.send(&at, body, &[])?.answer(most).and_then(mesh::good))?;
        }
        own.ask(
            &doc(|o| {
                o.str("delete", self.here().1);
                let a = o.begin_el(ARRAY, b"deletes");
                let x = o.begin_el(DOC, b"0");
                among(o, "q");
                o.i32("limit", 0);
                o.end(x);
                o.end(a);
                o.doc("_range", &self.range_here);
                o.bool("_quiet", true);
                let w = o.begin_el(DOC, b"writeConcern");
                o.i32("w", 1);
                o.end(w);
                o.str("$db", db);
            }),
            LONG,
        )
        .and_then(shard::no_write_error)?;
        let twice = self.store(own, &docs)?;
        if twice.is_empty() { Ok(()) } else { err(DUP, format!("two shards have a document of {} with the _id {}", self.ns, crate::expr::json(&twice[0].el()))) }
    }
}
/// Records of retryable writes to documents of some ranges, for the shard that is about to get those.
pub fn records(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let db = &cx.srv.db;
    let Some(c) = db.coll(&format!("{}.{}", cx.db, cx.arg.as_str().unwrap_or("")))? else { return Ok(()) };
    let key = Key::parse(opt_doc(cx.body, "key"));
    let all: Vec<_> = get(cx.body, b"ranges").iter().flat_map(|a| a.items()).map(|x| (key.bound(opt_doc(x.v, "min")), key.bound(opt_doc(x.v, "max")))).collect();
    // in doubt it goes along
    let ours = |d: &[u8]| {
        let whole = iter(&key.names(d)).filter(|e| e.key != b"_id").count() >= key.fields.iter().filter(|f| *f.0.s != *"_id").count();
        !whole || key.of(d).is_ok_and(|k| all.iter().any(|(lo, hi)| k >= *lo && k < *hi))
    };
    o.i64("now", db.log.last().ts as i64);
    let list = db.sessions.written(opt_int(cx.body, "after", 0) as u64);
    let (mut i, mut n, mut last) = (0, 0, 0);
    let from = o.len();
    let a = o.begin_el(ARRAY, b"records");
    let _still = db.log.reading.read().unwrap();
    while i < list.len() && o.len() - from < BATCH {
        let mut at = db.log.seek(list[i].0 - 1);
        let first = i;
        db.log.walk(&mut at, &mut |_, r| {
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
            let p = oplog::parts(s.flags, r.extras());
            let here = if r.kind == crate::log::NOTE { get(r.data, b"u").is_some_and(|u| u.v[5..] == c.uuid) } else { r.coll == c.id };
            let d = oplog::kept(r);
            if here && ([Some(d).filter(|_| s.flags as u8 != oplog::DELETE), p.key, p.before].into_iter().flatten().any(ours) || p.key.is_none() && s.flags as u8 == oplog::DELETE) {
                let x = o.begin_el(DOC, &idx(n));
                n += 1;
                o.raw(BIN, b"s", &[&[56, 0, 0, 0, 0][..], part].concat());
                // documents inserted together share their time: only the record itself tells which statement it is
                o.i32("t", p.stmt.unwrap_or(was.stmt));
                o.i32("f", s.flags as i32);
                o.doc("d", d);
                if let Some(b) = p.before {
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
    }
    o.end(a);
    o.i64("after", last as i64);
    o.bool("more", i < list.len());
    Ok(())
}
/// The segment to look in for what was written at this time.
fn at_seg(log: &crate::log::Log, ts: u64) -> u64 {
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
    .and_then(shard::no_write_error)
}
fn remove(own: &Arc<Set>, range: &str) -> Res<()> {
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
    .and_then(shard::no_write_error)
}
/// Makes a collection that another shard has, with the same id, options and indexes.
pub fn make(from: &Arc<Set>, to: &Arc<Set>, ns: &str, into: &str, uuid: &[u8]) -> Res<()> {
    let ((db, coll), new) = (ns.split_once('.').unwrap_or((ns, "")), into.split_once('.').map_or("", |x| x.1));
    let have = |at: &Arc<Set>, coll: &str| -> Res<Option<Vec<u8>>> {
        let d = at.ask(
            &doc(|o| {
                o.i32("listCollections", 1);
                let f = o.begin_el(DOC, b"filter");
                o.str("name", coll);
                o.end(f);
                o.str("$db", db);
            }),
            LONG,
        )?;
        Ok(get(opt_doc(&d, "cursor"), b"firstBatch").and_then(|a| a.items().next()).map(|e| e.v.to_vec()))
    };
    let Some(there) = have(from, coll)? else { return err(NS_NOT_FOUND, format!("{ns} does not exist on the shard {}", from.id)) };
    let id = |d: &[u8]| get(opt_doc(d, "info"), b"uuid").map_or(vec![], |u| u.v.to_vec());
    match have(to, new)? {
        Some(d) if id(&d) == uuid => {}
        Some(_) => return err(207, format!("{ns} exists on both shards, but with different ids")),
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
    let mut had: Vec<V> = vec![];
    for _ in 0..10 {
        let list = from.ask(
            &doc(|o| {
                o.str("listIndexes", coll);
                let c = o.begin_el(DOC, b"cursor");
                o.i32("batchSize", 1000);
                o.end(c);
                o.str("$db", db);
            }),
            LONG,
        )?;
        let now: Vec<V> = get(opt_doc(&list, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()).filter(|e| opt_str(e.v, "name") != Some("_id_")).map(|e| V::own(DOC, crate::index::to_copy(e.v))).collect();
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
                && e.code != 27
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn who_asks_how_far_a_copy_is_waits_for_a_turn_without_the_lock() {
        let set = Arc::new(Set::new("a", "a/localhost:1").unwrap());
        let text = String::new;
        let t = Arc::new(Take { id: text(), op: text(), ns: text(), into: text(), from: set, donors: vec![], turn: Arc::default(), range: vec![], range_here: vec![], uuid: vec![], st: Mutex::default(), cv: Condvar::new() });
        let body = doc(|o| {
            o.str("_taken", "1");
            o.i32("most", 100);
        });
        let before = |srv: &crate::cmd::Server| _ = srv.mesh.as_ref().unwrap().shard.takes.lock().unwrap().insert("1".into(), t.clone());
        let (most, r) = shard::tests::worst("taken", &body, before, taken, |_| drop(t.st.lock().unwrap()));
        assert!(r.is_ok() && most < Duration::from_millis(500), "{most:?}");
    }
}

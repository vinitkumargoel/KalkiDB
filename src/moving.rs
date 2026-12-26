//! How chunks, or a collection as a whole, come to a shard. The shard copies it from the one that has it, then follows that one's changes: each document
//! that changed is fetched again. When it has caught up, writes at the other side are held back, the last changes come over,
//! and the config servers hand the chunk over. Until then the documents that are here already are nobody's.
use crate::bson::*;
use crate::cmd::Cx;
use crate::err::*;
use crate::mesh::{self, Set};
use crate::oplog::doc;
use crate::route::Key;
use crate::shard::{self, RANGES, call, put_majority};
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
    let t = Arc::new(Take {
        id: text("id")?,
        op: text("op")?,
        ns: cx.arg.as_str().unwrap_or("").into(),
        into: opt_str(b, "into").or(cx.arg.as_str()).unwrap_or("").into(),
        from: m.set(&text("from")?)?,
        range: opt_doc(b, "_range").to_vec(),
        range_here: doc(|o| iter(opt_doc(b, "_range")).filter(|e| e.key != b"own").for_each(|e| o.el(&e))),
        uuid: get(b, b"uuid").map_or(vec![], |u| u.v.to_vec()),
        st: Mutex::default(),
        cv: Condvar::new(),
    });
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
    all.insert(t.id.clone(), t.clone());
    drop(all);
    let cleaning = m.shard.cleaning.clone();
    let run = move || {
        work::begin(false, None, vec![]);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| t.run(&own, &cleaning))).unwrap_or_else(|_| err(1, "internal error while a chunk was copied"));
        let mut s = t.st.lock().unwrap();
        match r {
            Ok(()) => s.done = true,
            Err(e) => s.failed = Some(e),
        }
        t.cv.notify_all();
    };
    std::thread::Builder::new().name("moving".into()).stack_size(8 << 20).spawn(run).map(|_| ()).or_else(|e| err(8, e.to_string()))
}
/// Waits until a chunk has caught up, or, when told of the last change, until that has come over. Answers with how far it is.
pub fn taken(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let id = cx.arg.as_str().unwrap_or("");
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
        s = t.cv.wait_timeout(s, Duration::from_millis(20)).unwrap().0;
        work::look()?;
    }
    if let Some(e) = &s.failed {
        return Err(e.clone());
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
        make(&self.from, own, &self.ns, &self.into, &self.uuid)?;
        if self.into == self.ns {
            let _one = cleaning.lock().unwrap();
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
            shard::delete_range(own, &self.ns, &key, min, max)?;
            let (lo, hi) = (key.bound(min), key.bound(max));
            for d in state::rows(mesh::srv().unwrap(), RANGES, vec![])? {
                let within = key.bound(opt_doc(&d, "min")) >= lo && key.bound(opt_doc(&d, "max")) <= hi;
                if opt_str(&d, "nss") == Some(&self.ns) && within && opt_str(&d, "_id") != Some(&self.id) {
                    remove(own, opt_str(&d, "_id").unwrap_or(""))?;
                }
            }
        }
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
        self.copy(&ask, own).map_err(|e| e.inside("copy"))?;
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
            for part in ids.chunks(500) {
                // a document whose key changed may still be here from its old shard, whose changes come in beside these
                let mut tries = 0;
                while let Err(e) = self.again(&ask, own, part) {
                    tries += 1;
                    if e.code != DUP || self.into == self.ns || tries > 100 {
                        return Err(e);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            let mut s = self.st.lock().unwrap();
            if !s.steady && ids.len() < 100 {
                s.steady = true;
                self.cv.notify_all();
            }
            if s.upto > 0 && at >= s.upto && ids.is_empty() {
                break;
            }
        }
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
            self.store(own, &docs)?;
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
    /// Inserts documents that are not there yet.
    fn store(&self, own: &Arc<Set>, docs: &[u8]) -> Res<()> {
        let (db, coll) = self.here();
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
                o.bool("_quiet", true);
                o.bool("bypassDocumentValidation", true);
                let w = o.begin_el(DOC, b"writeConcern");
                o.i32("w", 1);
                o.end(w);
                o.str("$db", db);
            });
            let h = own.hosts()[0].clone();
            own.send(&h, &body, &[("documents", now)])?.answer(LONG).and_then(mesh::good).and_then(shard::no_write_error)?;
            let mut s = self.st.lock().unwrap();
            s.docs += count;
            s.bytes += n as i64;
            drop(s);
            rest = later;
        }
        Ok(())
    }
    /// Brings some documents to the state they have at the other side.
    fn again(&self, ask: &dyn Fn(&[u8], Duration) -> Res<Vec<u8>>, own: &Arc<Set>, ids: &[V]) -> Res<()> {
        self.stopped()?;
        let (db, coll) = self.split();
        let among = |o: &mut Vec<u8>, key: &str| {
            let q = o.begin_el(DOC, key.as_bytes());
            let i = o.begin_el(DOC, b"_id");
            o.raw(ARRAY, b"$in", &V::array(ids.iter().map(|v| V::of(v.el()))).b);
            o.end(i);
            o.end(q);
        };
        let mut docs = vec![];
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
                break;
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
        call(
            own,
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
        self.store(own, &docs)
    }
}
/// Puts a document in the place of the one with its _id.
pub fn put(at: &Arc<Set>, db: &str, coll: &str, d: &[u8], majority: bool) -> Res<()> {
    let id = get(d, b"_id").unwrap_or(El::MISSING);
    call(
        at,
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
    call(
        own,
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
    let specs: Vec<V> = get(opt_doc(&list, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()).filter(|e| opt_str(e.v, "name") != Some("_id_")).map(|e| V::new(DOC, e.v)).collect();
    if !specs.is_empty() {
        to.ask(
            &doc(|o| {
                o.str("createIndexes", new);
                o.raw(ARRAY, b"indexes", &V::array(specs).b);
                o.bool("_quiet", true);
                put_majority(o);
                o.str("$db", db);
            }),
            LONG,
        )?;
    }
    Ok(())
}

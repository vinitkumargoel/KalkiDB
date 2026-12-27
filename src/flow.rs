//! A change stream over all shards: a cursor at each of them, merged in the order of the events. An event is given out when no
//! other shard can still have an earlier one. A shard where nothing happens is asked to make its log move on. The config servers'
//! list of shards is one more such stream, so that a new shard is watched before anything can happen there.
use crate::agg::{Agg, Stage};
use crate::bson::*;
use crate::cmd::Server;
use crate::err::*;
use crate::follow::{self, Asked, Step, Tap, Token};
use crate::mesh::{self, Prefer, Sent, Set};
use crate::oplog::doc;
use crate::router;
use crate::work;
use std::sync::Arc;
use std::time::{Duration, Instant};

const CONFIG: &str = "config";
/// How long a shard without news keeps the question.
const HOLD: i64 = 10_000;
/// How much is taken from the shards' batches at once.
const AHEAD: usize = 256;

/// The stream of one shard.
struct Arm {
    shard: String,
    set: Arc<Set>,
    host: String,
    db: String,
    coll: String,
    id: i64,
    /// Events that wait for their turn, and where the first one is.
    buf: Vec<u8>,
    pos: usize,
    /// Everything up to here is in `buf` or has been given.
    upto: Token,
    asked: Option<Sent>,
    /// The answer to the wish to move on.
    paced: Option<Sent>,
}
pub struct Flow {
    db: String,
    coll: Option<String>,
    /// What the shards run, without where it starts.
    spec: Vec<u8>,
    rest: Vec<Vec<u8>>,
    options: Vec<u8>,
    /// Updates get their documents here, because the document may be at another shard by now.
    looks: bool,
    arms: Vec<Arm>,
    token: Token,
    pub ended: bool,
}
impl Drop for Arm {
    fn drop(&mut self) {
        // without the connection, the shard no longer runs what waits there
        (self.asked, self.paced) = (None, None);
        if self.id != 0 {
            router::let_go(&self.set, &self.host, &self.db, &self.coll, self.id);
        }
    }
}
impl Arm {
    fn head(&self) -> Option<&[u8]> {
        self.buf.get(self.pos..).filter(|b| !b.is_empty()).map(|b| &b[..rd32(b) as usize])
    }
    /// No event before this one can come from here. An event itself: it is the next one.
    fn next(&self) -> Token {
        self.head().map_or(self.upto, |d| Token::of(d).unwrap_or(self.upto))
    }
    fn load(&mut self, d: &[u8]) -> Res<()> {
        let c = opt_doc(d, "cursor");
        self.id = opt_int(c, "id", 0);
        if let Some((db, coll)) = opt_str(c, "ns").and_then(|n| n.split_once('.')) {
            (self.db, self.coll) = (db.into(), coll.into());
        }
        self.buf.clear();
        self.pos = 0;
        get(c, b"nextBatch").or_else(|| get(c, b"firstBatch")).iter().flat_map(|a| a.items()).for_each(|e| self.buf.extend_from_slice(e.v));
        if let Some(t) = opt_str(opt_doc(c, "postBatchResumeToken"), "_data").and_then(Token::read) {
            self.upto = self.upto.max(t);
        }
        Ok(())
    }
    /// Asks for what comes next, unless there is something or a question is on its way.
    fn ask(&mut self) -> Res<()> {
        if self.asked.is_some() || self.id == 0 || self.head().is_some() {
            return Ok(());
        }
        let d = doc(|o| {
            o.i64("getMore", self.id);
            o.str("collection", &self.coll);
            o.i64("maxTimeMS", HOLD);
            router::put_common(o, &self.db);
        });
        let s = self.set.send(&self.host, &d, &[])?;
        s.watch();
        self.asked = Some(s);
        Ok(())
    }
}
/// A failure after which the stream goes on at the shard's new primary, or with a new cursor.
fn passes(e: &Err) -> bool {
    mesh::lost(e.code) || mesh::deposed(e.code) || matches!(e.code, CURSOR_NOT_FOUND | 133)
}
impl Flow {
    /// `list`: the pipeline after $changeStream.
    pub fn open(srv: &Server, db: &str, coll: Option<&str>, e: &El, list: &[Vec<u8>], rest: Vec<Stage>, options: &[u8]) -> Res<Agg> {
        let m = srv.mesh.as_ref().unwrap();
        let a = Asked::read(db, coll, e)?;
        let looks = a.looks();
        let spec = doc(|o| iter(e.v).filter(|e| !matches!(e.key, b"resumeAfter" | b"startAfter" | b"startAtOperationTime") && !(looks && e.key == b"fullDocument")).for_each(|e| o.el(&e)));
        // the config servers know of every shard
        m.forget("admin");
        router::know_shards(m)?;
        let ping = doc(|o| {
            o.i32("ping", 1);
            router::put_common(o, "admin");
        });
        let shards = m.shards();
        let from = match a.from {
            Some(t) => t,
            None => {
                // their answers tell the latest time of any of them
                for r in router::send_all(m, &shards.iter().map(|s| (&s[..], ping.clone())).collect::<Vec<_>>(), false) {
                    r?;
                }
                Token::before(mesh::clock() + 1)
            }
        };
        let mut f = Flow { db: db.into(), coll: coll.map(Into::into), spec, rest: if looks { vec![] } else { list.to_vec() }, options: options.to_vec(), looks, arms: vec![], token: from, ended: false };
        let mut to = vec![(CONFIG.to_string(), from)];
        for d in f.list(srv)? {
            // what a set did before it became a shard does not count
            let since = get(&d, b"topologyTime").map_or(0, |t| rd64(t.v));
            to.push((opt_str(&d, "_id").unwrap_or("").into(), from.max(Token::before(since))));
        }
        f.arms = f.open_arms(srv, &to)?;
        Agg::follow(Tap::Flow(Box::new(f)), if looks { rest } else { vec![] })
    }
    /// The shards as the config servers have them.
    fn list(&self, srv: &Server) -> Res<Vec<Vec<u8>>> {
        let d = srv.mesh.as_ref().unwrap().config()?.ask(
            &doc(|o| {
                o.str("find", "shards");
                router::put_common(o, "config");
            }),
            mesh::PATIENCE,
        )?;
        Ok(get(opt_doc(&d, "cursor"), b"firstBatch").iter().flat_map(|a| a.items()).map(|e| e.v.to_vec()).collect())
    }
    fn body(&self, shard: &str, from: Token) -> Vec<u8> {
        let config = shard == CONFIG;
        doc(|o| {
            match self.coll.as_deref().filter(|_| !config) {
                _ if config => o.str("aggregate", "shards"),
                Some(c) => o.str("aggregate", c),
                None => o.i32("aggregate", 1),
            }
            let spec = doc(|o| {
                if !config {
                    iter(&self.spec).for_each(|e| o.el(&e));
                }
                o.i64("_at", follow::number(shard) as i64);
                o.str("_from", &from.hex());
            });
            let first = doc(|o| o.doc("$changeStream", &spec));
            let more: &[Vec<u8>] = if config { &[] } else { &self.rest };
            o.raw(ARRAY, b"pipeline", &V::array(std::iter::once(&first).chain(more).map(|s| V::new(DOC, s))).b);
            o.doc("cursor", &doc(|o| o.i32("batchSize", 0)));
            if !config {
                iter(&self.options).for_each(|e| o.el(&e));
            }
            router::put_common(o, if config { "config" } else { &self.db });
        })
    }
    /// Begins at each of these shards, at all of them at once.
    fn open_arms(&self, srv: &Server, to: &[(String, Token)]) -> Res<Vec<Arm>> {
        let m = srv.mesh.as_ref().unwrap();
        let end = Instant::now() + mesh::PATIENCE;
        let how = Prefer::of(&self.options);
        let start = |shard: &str, from: Token| -> Res<(Arc<Set>, Sent)> {
            let set = m.set(shard)?;
            let host = set.choose(if shard == CONFIG { Prefer::Primary } else { how }).member(end)?;
            let s = set.send(&host, &self.body(shard, from), &[])?;
            Ok((set, s))
        };
        let sent: Vec<_> = to.iter().map(|(s, t)| start(s, *t)).collect();
        let mut all = vec![];
        let mut bad = None;
        for ((shard, from), s) in to.iter().zip(sent) {
            let mut s = Some(s);
            let r = loop {
                let s = s.take().unwrap_or_else(|| start(shard, *from));
                let r = s.and_then(|(set, s)| {
                    let host = s.host.clone();
                    let d = s.answer(mesh::PATIENCE).and_then(mesh::good)?;
                    let mut a = Arm { shard: shard.clone(), set, host, db: String::new(), coll: String::new(), id: 0, buf: vec![], pos: 0, upto: *from, asked: None, paced: None };
                    a.load(&d)?;
                    Ok(a)
                });
                match r {
                    Err(e) if passes(&e) && Instant::now() < end => {
                        work::look()?;
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    r => break r,
                }
            };
            match r {
                Ok(a) => all.push(a),
                Err(e) => _ = bad.get_or_insert(e),
            }
        }
        bad.map_or(Ok(all), Err)
    }
    /// Takes the answers that are there.
    fn receive(&mut self, srv: &Server) -> Res<()> {
        let mut again = vec![];
        for (i, a) in self.arms.iter_mut().enumerate() {
            if a.paced.as_mut().is_some_and(Sent::ready)
                && let Some(s) = a.paced.take()
            {
                // when this fails, so does the question itself
                let _ = s.answer(mesh::PATIENCE);
            }
            if a.asked.as_mut().is_some_and(Sent::ready)
                && let Some(s) = a.asked.take()
            {
                match s.answer(mesh::PATIENCE).and_then(mesh::good).and_then(|d| a.load(&d)) {
                    Ok(()) => {}
                    Err(e) if passes(&e) => again.push(i),
                    Err(e) => return Err(e),
                }
            }
            if a.head().is_none() && a.asked.is_none() && !again.contains(&i) {
                match a.ask() {
                    Err(e) if passes(&e) => again.push(i),
                    r => r?,
                }
            }
        }
        for i in again {
            let to = (self.arms[i].shard.clone(), self.arms[i].upto);
            if let Some(mut a) = self.open_arms(srv, &[to])?.pop() {
                a.ask()?;
                self.arms[i] = a;
            }
        }
        Ok(())
    }
    /// The arm whose event is the next one of all, if that is certain already.
    fn first(&self) -> Option<usize> {
        let (i, _) = self.arms.iter().enumerate().map(|(i, a)| (i, a.next())).min_by_key(|x| x.1)?;
        // where it is only a promise, earlier ones may still come from there
        self.arms[i].head().map(|_| i)
    }
    pub fn fill(&mut self, srv: &Server, out: &mut Vec<u8>) -> Res<Step> {
        if self.ended {
            return Ok(Step::End);
        }
        self.receive(srv)?;
        let (mut n, start) = (0, out.len());
        while let Some(i) = self.first() {
            let a = &mut self.arms[i];
            let d = a.head().unwrap().to_vec();
            a.pos += d.len();
            self.token = Token::of(&d).unwrap();
            if a.shard == CONFIG {
                self.shards_changed(srv, &d)?;
                continue;
            }
            n += 1;
            self.ended = opt_str(&d, "operationType") == Some("invalidate");
            if self.looks && opt_str(&d, "operationType") == Some("update") {
                self.look_up(&d, out)?;
            } else {
                out.extend_from_slice(&d);
            }
            if self.ended {
                self.arms.clear();
                return Ok(Step::End);
            }
            if n >= AHEAD || out.len() - start > 1 << 20 {
                return Ok(Step::More);
            }
        }
        if n > 0 {
            return Ok(Step::More);
        }
        if let Some(t) = self.arms.iter().map(Arm::next).min() {
            self.token = self.token.max(t);
        }
        self.pace()?;
        Ok(Step::Dry)
    }
    /// The time of the first event that waits for other shards.
    fn held(&self) -> Option<u64> {
        self.arms.iter().filter(|a| a.head().is_some()).map(Arm::next).min().map(|t| t.ts)
    }
    /// Has the shards that hold an event back write something, so that they are past it.
    fn pace(&mut self) -> Res<()> {
        let Some(ts) = self.held() else { return Ok(()) };
        for a in self.arms.iter_mut().filter(|a| a.head().is_none() && a.upto.ts <= ts && a.paced.is_none()) {
            let d = doc(|o| {
                o.raw(TS, b"_pace", &ts.to_le_bytes());
                router::put_common(o, "admin");
            });
            // a member that only copies has to hear from the primary
            if let Ok(p) = a.set.primary(Instant::now())
                && p != a.host
                && let Ok(s) = a.set.send(&p, &d, &[])
            {
                let _ = s.answer(Duration::from_secs(2));
            }
            if let Ok(s) = a.set.send(&a.host, &d, &[]) {
                s.watch();
                a.paced = Some(s);
            }
        }
        Ok(())
    }
    fn shards_changed(&mut self, srv: &Server, d: &[u8]) -> Res<()> {
        let id = opt_str(opt_doc(d, "documentKey"), "_id").unwrap_or("").to_string();
        match opt_str(d, "operationType") {
            Some("delete") => self.arms.retain(|a| a.shard != id),
            Some("insert") if !self.arms.iter().any(|a| a.shard == id) => {
                let m = srv.mesh.as_ref().unwrap();
                m.forget("admin");
                router::know_shards(m)?;
                if m.shards().contains(&id) {
                    let mut a = self.open_arms(srv, &[(id, Token::before(self.token.ts))])?;
                    a.iter_mut().try_for_each(Arm::ask)?;
                    self.arms.append(&mut a);
                }
            }
            _ => {}
        }
        Ok(())
    }
    /// Adds the document as it is now.
    fn look_up(&self, d: &[u8], out: &mut Vec<u8>) -> Res<()> {
        let (ns, key) = (opt_doc(d, "ns"), opt_doc(d, "documentKey"));
        let (db, coll) = (opt_str(ns, "db").unwrap_or(""), opt_str(ns, "coll").unwrap_or(""));
        // each shard may have a document that the collection's collation takes for this one
        let alike = router::rule_of(&format!("{db}.{coll}"))?.flatten().is_some();
        let r = router::command(db, |o| {
            o.str("find", coll);
            o.doc("filter", key);
            if !alike {
                o.i32("limit", 1);
            }
            o.bool("singleBatch", true);
            o.doc("readConcern", &doc(|o| o.str("level", "majority")));
        })?;
        let x = out.begin();
        iter(d).for_each(|e| out.el(&e));
        match get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|a| a.items().find(|f| !alike || iter(key).all(|k| get_path(f.v, k.key).is_some_and(|e| (e.t, e.v) == (k.t, k.v))))) {
            Some(f) => out.doc("fullDocument", f.v),
            None => out.raw(NULL, b"fullDocument", &[]),
        }
        out.end(x);
        Ok(())
    }
    pub fn token(&self) -> Token {
        self.token
    }
    /// Is a question on its way to every shard that it has to hear from? If one could not be sent, it has to try again soon.
    pub fn asked(&self) -> bool {
        let held = self.held();
        !self.ended && self.first().is_none() && self.arms.iter().all(|a| a.head().is_some() || a.asked.is_some() && (a.paced.is_some() || held.is_none_or(|ts| a.upto.ts > ts)))
    }
}

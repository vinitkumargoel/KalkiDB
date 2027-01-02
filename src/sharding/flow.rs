//! A change stream over all shards: a cursor at each of them, merged in the order of the events. An event is given out when no
//! other shard can still have an earlier one. A shard where nothing happens is asked to make its log move on. The config servers'
//! list of shards is one more such stream, so that a new shard is watched before anything can happen there.
use crate::pipeline::{agg::Agg, env::Env, feed::{Fed, Feed}, stage::Stage};
use crate::types::bson::*;
use crate::commands::cmd::Server;
use crate::types::collation;
use crate::base::err::*;
use crate::commands::follow::{self, Asked, Token};
use crate::sharding::mesh::{self, Sent, Set, Want};
use crate::types::bson::doc;
use crate::sharding::router;
use crate::base::work;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

const CONFIG: &str = "config";
/// How long a shard without news keeps the question.
const HOLD: i64 = 10_000;
/// How much later than that its answer may come, at first. It may be gone without a word.
const LATE: Duration = Duration::from_secs(5);
/// And at most, if those before came late too.
const LATEST: Duration = Duration::from_secs(60);
/// How much is taken from the shards' batches at once.
const AHEAD: usize = 256;
const BYTES: usize = 1 << 20;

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
    /// How long after `HOLD` the stream is begun anew. That gets longer each time, as one who reads through much is late as well.
    patience: Duration,
    /// The answer to the wish to move on.
    paced: Option<Sent>,
    /// What went wrong there. What others have from before that comes first.
    failed: Option<Err>,
}
pub struct Flow {
    /// Weak, as the server has the cursor that reads this.
    srv: Weak<Server>,
    db: String,
    coll: Option<String>,
    /// What the shards run, without where it starts.
    spec: Vec<u8>,
    rest: Vec<Vec<u8>>,
    options: Vec<u8>,
    /// Updates get their documents here, because the document may be at another shard by now.
    looks: bool,
    /// Events whose turn has come, and how many updates among them get their documents together.
    held: Vec<Vec<u8>>,
    wide: usize,
    arms: Vec<Arm>,
    token: Token,
    pub ended: bool,
}
impl Drop for Arm {
    fn drop(&mut self) {
        // without the connection, the shard no longer runs what waits there
        (self.asked, self.paced) = (None, None);
        if self.id != 0 {
            self.set.let_go(&self.host, &self.db, &self.coll, self.id);
        }
    }
}
impl Arm {
    fn head(&self) -> Option<&[u8]> {
        self.buf.get(self.pos..).filter(|b| !b.is_empty()).map(|b| &b[..rd32(b) as usize])
    }
    /// Has the stream there come to its end, as its collection or database is gone? The event that says so may have been filtered out.
    fn over(&self) -> bool {
        self.id == 0 && self.upto.end && self.shard != CONFIG
    }
    /// No event before this one can come from here. An event itself: it is the next one.
    fn next(&self) -> Token {
        if self.head().is_none() && self.over() {
            return self.upto;
        }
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
        mesh::batch(d).for_each(|d| self.buf.extend_from_slice(d));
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
            self.set.put_common(o, &self.db);
        });
        let s = self.set.send(&self.host, &d, &[])?;
        s.watch();
        self.asked = Some(s);
        Ok(())
    }
}
/// A failure after which the stream goes on at the shard's new primary, or with a new cursor.
fn passes(e: &Err) -> bool {
    mesh::lost(e.code) || mesh::deposed(e.code) || matches!(e.code, CURSOR_NOT_FOUND | FAILED_TO_SATISFY_READ_PREFERENCE)
}
impl Flow {
    /// `list`: the pipeline after $changeStream.
    pub fn open(srv: &Server, db: &str, coll: Option<&str>, e: &El, list: &[Vec<u8>], rest: Vec<Stage>, options: &[u8]) -> Res<Agg> {
        let m = srv.cluster();
        let a = Asked::read(db, coll, e)?;
        let looks = a.looks();
        // the lookups are the router's, and it goes by name
        let own = |k: &[u8]| matches!(k, b"resumeAfter" | b"startAfter" | b"startAtOperationTime") || looks && matches!(k, b"fullDocument" | b"matchCollectionUUIDForUpdateLookup");
        let splits = matches!(list.last(), Some(s) if get(s, b"$changeStreamSplitLargeEvent").is_some());
        let spec = doc(|o| iter(e.v).filter(|e| !own(e.key)).for_each(|e| o.el(&e)));
        // the config servers know of every shard
        m.forget("admin");
        router::know_shards(m)?;
        let ping = doc(|o| {
            o.i32("ping", 1);
            m.put_common(o, "admin");
        });
        let shards = m.shards();
        let from = match a.from {
            Some(t) => t,
            None => {
                // their answers tell the latest time of any of them
                for r in router::send_all(m, &shards.iter().map(|s| (&s[..], ping.clone())).collect::<Vec<_>>(), false) {
                    r?;
                }
                Token::before(srv.cluster().clock().now() + 1)
            }
        };
        let mut f =
            Flow { srv: m.this(), db: db.into(), coll: coll.map(Into::into), spec, rest: if looks { vec![] } else { list.to_vec() }, options: options.to_vec(), looks, held: vec![], wide: 16, arms: vec![], token: from, ended: false };
        if let Some(t) = a.from {
            f.check_start(srv, &t, a.ignores_removed(), splits)?;
        }
        let mut to = vec![(CONFIG.to_string(), from)];
        for d in f.list(srv, "shards")? {
            // what a set did before it became a shard does not count
            let since = get(&d, b"topologyTime").filter(|t| t.t == TS).map_or(0, |t| rd64(t.v));
            to.push((opt_str(&d, "_id").unwrap_or("").into(), from.max(Token::before(since))));
        }
        f.arms = f.open_arms(srv, &to)?;
        Agg::follow(Box::new(f), if looks { rest } else { vec![] })
    }
    /// Can a stream go on from there, with nothing missing?
    fn check_start(&self, srv: &Server, t: &Token, ignore: bool, splits: bool) -> Res<()> {
        if t.fragment > 0 && !splits {
            return err(CHANGE_STREAM_FATAL_ERROR, "To resume from a split event, the $changeStream pipeline must include a $changeStreamSplitLargeEvent stage");
        }
        if ignore {
            return Ok(());
        }
        let gone = self.list(srv, "removedShards")?;
        if let Some(d) = gone.iter().find(|d| get(d, b"at").filter(|e| e.t == TS).is_some_and(|e| rd64(e.v) >= t.ts)) {
            return err(
                CHANGE_STREAM_HISTORY_LOST,
                format!("Resume of change stream was not possible, as the shard {} has been removed since, and its events can't be read any more. With ignoreRemovedShards the stream goes on without them", opt_str(d, "_id").unwrap_or("")),
            );
        }
        // (0: from before the set became a shard)
        if t.event && t.at != 0 && t.at != follow::number(CONFIG) && !srv.cluster().shards().iter().any(|s| follow::number(s) == t.at) {
            return err(CHANGE_STREAM_FATAL_ERROR, format!("cannot resume stream; the resume token was not found. {{_data: \"{}\"}}", t.hex()));
        }
        Ok(())
    }
    /// The shards as the config servers have them, or those that are gone.
    fn list(&self, srv: &Server, which: &str) -> Res<Vec<Vec<u8>>> {
        let d = srv.cluster().config()?.ask(
            &doc(|o| {
                o.str("find", which);
                srv.cluster().put_common(o, "config");
            }),
            mesh::PATIENCE,
        )?;
        Ok(mesh::batch(&d).map(<[u8]>::to_vec).collect())
    }
    /// `any`: a member that is not the primary may answer.
    fn body(&self, set: &Set, shard: &str, from: Token, any: bool) -> Vec<u8> {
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
                // only where the event was can there be parts of it to leave out
                let own = from.at == follow::number(shard);
                o.str("_from", &if own { from } else { Token { fragment: 0, ..from } }.hex());
            });
            let first = doc(|o| o.doc("$changeStream", &spec));
            let more: &[Vec<u8>] = if config { &[] } else { &self.rest };
            o.raw(ARRAY, b"pipeline", &V::array(std::iter::once(&first).chain(more).map(|s| V::new(DOC, s))).b);
            o.doc("cursor", &doc(|o| o.i32("batchSize", 0)));
            if !config {
                iter(&self.options).filter(|e| !any || e.key != b"$readPreference").for_each(|e| o.el(&e));
                if any {
                    o.doc("$readPreference", &doc(|o| o.str("mode", "secondaryPreferred")));
                }
            }
            set.put_common(o, if config { "config" } else { &self.db });
        })
    }
    /// Begins at each of these shards, at all of them at once.
    fn open_arms(&self, srv: &Server, to: &[(String, Token)]) -> Res<Vec<Arm>> {
        let m = srv.cluster();
        let end = Instant::now() + mesh::PATIENCE;
        let how = Want::of(&self.options);
        // `not`: these have no more of what it is to begin with. One that has copied the others anew knows less than they do
        let start = |shard: &str, from: Token, not: &[String]| -> Res<(Arc<Set>, Sent)> {
            let set = m.set(shard)?;
            let other = if not.is_empty() { None } else { set.hosts().into_iter().find(|h| !not.contains(h)) };
            let host = match &other {
                Some(h) => h.clone(),
                None => set.choose(if shard == CONFIG { Want::PRIMARY } else { how.clone() }).member(end)?,
            };
            let s = set.send(&host, &self.body(&set, shard, from, other.is_some()), &[])?;
            Ok((set, s))
        };
        let sent: Vec<_> = to.iter().map(|(s, t)| start(s, *t, &[])).collect();
        let mut all = vec![];
        let mut bad = None;
        for ((shard, from), s) in to.iter().zip(sent) {
            let mut s = Some(s);
            let (mut not, mut lost): (Vec<String>, Option<Err>) = (vec![], None);
            let r = loop {
                let s = s.take().unwrap_or_else(|| start(shard, *from, &not));
                let (mut at, set) = (String::new(), s.as_ref().ok().map(|s| s.0.clone()));
                let r = s.and_then(|(set, s)| {
                    let host = s.host.clone();
                    at.clone_from(&host);
                    let d = s.answer(mesh::PATIENCE).and_then(mesh::good)?;
                    let mut a = Arm { shard: shard.clone(), set, host, db: String::new(), coll: String::new(), id: 0, buf: vec![], pos: 0, upto: *from, asked: None, patience: LATE, paced: None, failed: None };
                    a.load(&d)?;
                    Ok(a)
                });
                match r {
                    Err(e) if (e.code == CHANGE_STREAM_HISTORY_LOST || !not.is_empty()) && !at.is_empty() => {
                        not.push(at);
                        let e = lost.get_or_insert(e);
                        if shard == CONFIG || set.is_none_or(|s| s.hosts().iter().all(|h| not.contains(h))) {
                            break Err(e.clone());
                        }
                        work::look()?;
                    }
                    Err(e) if passes(&e) && Instant::now() < end => {
                        work::look()?;
                        crate::base::waits::pause(Duration::from_millis(30));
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
        let hold = Duration::from_millis(HOLD as u64);
        for (i, a) in self.arms.iter_mut().enumerate().filter(|x| x.1.failed.is_none()) {
            if a.paced.as_mut().is_some_and(Sent::ready)
                && let Some(s) = a.paced.take()
            {
                // when this fails, so does the question itself
                let _ = s.answer(mesh::PATIENCE);
            }
            if a.asked.as_mut().is_some_and(Sent::ready)
                && let Some(s) = a.asked.take()
            {
                let took = s.age();
                match s.answer(mesh::PATIENCE).and_then(mesh::good).and_then(|d| a.load(&d)) {
                    // one that needed longer may do so again: what it had done would be thrown away each time. (Where nothing happens, each
                    // comes at the end of its time)
                    Ok(()) if took > LATE / 2 + if a.head().is_some() { Duration::ZERO } else { hold } => {}
                    Ok(()) => a.patience = LATE.max(a.patience / 2),
                    // (another member of it may have what this one has no more)
                    Err(e) if passes(&e) || e.code == CHANGE_STREAM_HISTORY_LOST => again.push(i),
                    Err(e) => a.failed = Some(e),
                }
            }
            if let Some(s) = a.asked.take_if(|s| s.overdue(hold + a.patience)) {
                s.give_up();
                a.patience = (a.patience * 2).min(LATEST);
                again.push(i);
            }
            // (without an answer to this, the wish is uttered again)
            a.paced.take_if(|s| s.overdue(LATE)).into_iter().for_each(Sent::give_up);
            if a.id == 0 && !a.over() && a.head().is_none() && !again.contains(&i) {
                again.push(i); // a cursor that ended for no reason known here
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
            let new = self.open_arms(srv, &[to]).and_then(|mut all| {
                let Some(mut a) = all.pop() else { return Ok(None) };
                a.ask()?;
                Ok(Some(a))
            });
            match new {
                Ok(Some(mut a)) => {
                    a.patience = self.arms[i].patience;
                    self.arms[i] = a;
                }
                Ok(None) => {}
                Err(e) if matches!(e.code, CHANGE_STREAM_HISTORY_LOST | DAMAGED) => self.arms[i].failed = Some(e),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    /// The arm whose event is the next one of all, if that is certain already.
    fn first(&self) -> Option<usize> {
        let (i, _) = self.arms.iter().enumerate().map(|(i, a)| (i, a.next())).min_by_key(|x| x.1)?;
        // where it is only a promise, earlier ones may still come from there
        (self.arms[i].head().is_some() || self.arms[i].over()).then_some(i)
    }
    /// Has the shards that hold an event back write something, so that they are past it.
    fn pace(&mut self) -> Res<()> {
        let Some(ts) = self.arms.iter().filter(|a| a.head().is_some() || a.over()).map(Arm::next).min().map(|t| t.ts) else { return Ok(()) };
        for a in self.arms.iter_mut().filter(|a| a.head().is_none() && !a.over() && a.upto.ts <= ts && a.paced.is_none()) {
            let ask = |wait| {
                doc(|o| {
                    o.raw(TS, b"_pace", &ts.to_le_bytes());
                    o.i32("wait", wait);
                    a.set.put_common(o, "admin");
                })
            };
            // a member that only copies has to hear from the primary
            if let Ok(p) = a.set.primary(Instant::now())
                && p != a.host
                && let Ok(s) = a.set.send(&p, &ask(0), &[])
            {
                let _ = s.answer(Duration::from_secs(2));
            }
            if let Ok(s) = a.set.send(&a.host, &ask(100), &[]) {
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
                let m = srv.cluster();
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
    /// Is it an update that has to get its document here?
    fn lacks(&self, d: &[u8]) -> bool {
        self.looks && opt_str(d, "operationType") == Some("update")
    }
    /// Gives out what is held, or about 1 MB of it, and the updates with their documents as they are now.
    fn give(&mut self, srv: &Server, out: &mut Vec<u8>) -> Res<Fed> {
        let mut held = std::mem::take(&mut self.held);
        // updates of the same collection, with the same fields in their keys, find theirs by one question
        let mut groups: Vec<Vec<usize>> = vec![];
        for i in (0..held.len()).filter(|&i| self.lacks(&held[i])).take(self.wide) {
            match groups.iter_mut().find(|g| opt_doc(&held[g[0]], "ns") == opt_doc(&held[i], "ns") && names(&held[g[0]]).eq(names(&held[i]))) {
                Some(g) => g.push(i),
                None => groups.push(vec![i]),
            }
        }
        groups.retain(|g| g.len() > 1);
        let answers = match groups.iter().map(|g| find_all(srv, &g.iter().map(|&i| &held[i][..]).collect::<Vec<_>>())).collect::<Res<Vec<_>>>() {
            // (those in front of the one that it was come first, one by one)
            Err(_) if self.wide > 1 => {
                (self.wide, self.held) = (1, held);
                return Ok(Fed::More);
            }
            r => r?,
        };
        // None: it is not known whether there is one
        let mut full: Vec<Option<Option<&[u8]>>> = vec![None; held.len()];
        for (g, (mut all, r)) in groups.iter().zip(answers.iter().map(|(all, r)| (*all, r))) {
            // the document itself, not one that the collection's collation takes for it
            collation::under(None, || {
                let id = |d: &[u8]| get(d, b"_id").map_or(0, |e| e.hash());
                let mut by: HashMap<u64, Vec<usize>> = HashMap::new();
                g.iter().for_each(|&i| by.entry(id(opt_doc(&held[i], "documentKey"))).or_default().push(i));
                for d in mesh::batch(r) {
                    let mut asked = false;
                    for &i in by.get(&id(d)).into_iter().flatten().filter(|&&i| iter(opt_doc(&held[i], "documentKey")).all(|k| get_path(d, k.key).unwrap_or(El { t: NULL, key: b"", v: b"" }).same(&k))) {
                        (full[i], asked) = (Some(Some(d)), true);
                    }
                    all &= asked; // otherwise alone, an event may get such a one
                }
            });
            if all {
                g.iter().for_each(|&i| _ = full[i].get_or_insert(None));
            }
        }
        let (start, mut n, mut given) = (out.len(), 0, 0);
        for (d, full) in held.iter().zip(full) {
            if out.len() - start > BYTES || n >= self.wide {
                break; // the rest is looked for again, as it takes a while until it is given out
            }
            if self.lacks(d) {
                n += 1;
                match full {
                    Some(x) => put(d, x, out),
                    None => {
                        let at = out.len();
                        if let Err(e) = look_up(srv, d, out) {
                            out.truncate(at);
                            if given == 0 {
                                return Err(e);
                            }
                            break;
                        }
                    }
                }
            } else {
                out.extend_from_slice(d);
            }
            given += 1;
            self.token = Token::of(d).unwrap();
            self.ended = self.token.end; // what the event says of itself may have been changed by the pipeline
        }
        if n > 0 && out.len() > start {
            self.wide = (n * BYTES / (out.len() - start)).clamp(1, AHEAD.min(2 * self.wide));
        }
        if self.ended {
            self.arms.clear();
            return Ok(Fed::End);
        }
        held.drain(..given);
        self.held = held;
        Ok(Fed::More)
    }
}
impl Feed for Flow {
    fn fill(&mut self, _: &mut Env, out: &mut Vec<u8>) -> Res<Fed> {
        let Some(srv) = self.srv.upgrade() else { return Ok(Fed::End) };
        let srv = &*srv;
        if self.ended {
            return Ok(Fed::End);
        }
        self.receive(srv)?;
        let (mut size, mut updates, mut last) = (0, 0, !self.held.is_empty());
        while let Some(i) = self.first().filter(|_| !last) {
            let a = &mut self.arms[i];
            let Some(d) = a.head().map(<[u8]>::to_vec) else {
                if !self.held.is_empty() {
                    break; // first what happened before
                }
                (self.token, self.ended) = (self.token.max(a.upto), true);
                self.arms.clear();
                return Ok(Fed::End);
            };
            if a.shard == CONFIG {
                if !self.held.is_empty() {
                    break; // first what happened before
                }
                a.pos += d.len();
                self.token = Token::of(&d).unwrap();
                self.shards_changed(srv, &d)?;
                continue;
            }
            a.pos += d.len();
            size += d.len();
            updates += self.lacks(&d) as usize;
            last = Token::of(&d).is_some_and(|t| t.end) || updates >= self.wide || size > BYTES || self.held.len() + 1 >= AHEAD;
            self.held.push(d);
        }
        if !self.held.is_empty() {
            return self.give(srv, out);
        }
        if let Some(a) = self.arms.iter_mut().min_by_key(|a| a.next()) {
            if let Some(e) = a.failed.take() {
                return Err(e);
            }
            self.token = self.token.max(a.next());
        }
        self.pace()?;
        Ok(Fed::Dry)
    }
    fn waits(&self) -> bool {
        true
    }
    fn token(&self) -> Option<Token> {
        Some(self.token)
    }
    fn ended(&self) -> bool {
        self.ended
    }
    fn splits(&self) -> bool {
        !self.looks
    }
}
/// The fields of an event's documentKey.
fn names(d: &[u8]) -> impl Iterator<Item = &[u8]> {
    iter(opt_doc(d, "documentKey")).map(|e| e.key)
}
/// The event with its document.
fn put(d: &[u8], full: Option<&[u8]>, out: &mut Vec<u8>) {
    let x = out.begin();
    iter(d).for_each(|e| out.el(&e));
    match full {
        Some(f) => out.doc("fullDocument", f),
        None => out.raw(NULL, b"fullDocument", &[]),
    }
    out.end(x);
}
/// Asks for the documents of these events as they are now. False: there are more than one answer holds.
fn find_all(srv: &Server, events: &[&[u8]]) -> Res<(bool, Vec<u8>)> {
    let ns = opt_doc(events[0], "ns");
    let filter = doc(|o| {
        for k in names(events[0]) {
            let mut had = HashSet::new();
            let values = events.iter().filter_map(|d| get(opt_doc(d, "documentKey"), k)).filter(|e| had.insert((e.t, e.v)));
            let list = V::array(values.map(|e| V::new(e.t, e.v)));
            o.raw(DOC, k, &doc(|o| o.raw(ARRAY, b"$in", &list.b)));
        }
    });
    let r = router::command(srv, opt_str(ns, "db").unwrap_or(""), |o| {
        o.str("find", opt_str(ns, "coll").unwrap_or(""));
        o.doc("filter", &filter);
        o.i32("batchSize", i32::MAX);
        o.doc("readConcern", &doc(|o| o.str("level", "majority")));
    })?;
    let id = opt_int(opt_doc(&r, "cursor"), "id", 0);
    let left = srv.cursors.lock().unwrap().remove(&id);
    drop(left); // which tells the shards, so not under the lock
    Ok((id == 0, r))
}
/// Adds the event with its document as it is now.
fn look_up(srv: &Server, d: &[u8], out: &mut Vec<u8>) -> Res<()> {
    let (ns, key) = (opt_doc(d, "ns"), opt_doc(d, "documentKey"));
    let (db, coll) = (opt_str(ns, "db").unwrap_or(""), opt_str(ns, "coll").unwrap_or(""));
    // each shard may have a document that the collection's collation takes for this one
    let alike = router::sharded(srv, &format!("{db}.{coll}"))?.is_some_and(|s| s.1.is_some());
    let r = router::command(srv, db, |o| {
        o.str("find", coll);
        o.doc("filter", key);
        if !alike {
            o.i32("limit", 1);
        }
        o.bool("singleBatch", true);
        o.doc("readConcern", &doc(|o| o.str("level", "majority")));
    })?;
    let full = mesh::batch(&r).find(|f| !alike || iter(key).all(|k| get_path(f, k.key).is_some_and(|e| (e.t, e.v) == (k.t, k.v))));
    put(d, full, out);
    Ok(())
}

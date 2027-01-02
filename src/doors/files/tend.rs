//! What files need in the background: blobs that no card names go, and volumes with much that is dead are written anew.
//!
//! A mistake here deletes files, so whenever anything is in doubt, nothing goes, and the next pass looks again. Why a pass never takes a
//! blob that somebody needs:
//! - A card is written soon after its blobs are done. Only blobs that were done long before the pass began can go (`Times::margin`), so
//!   their cards were there when it began. A member that is behind the others, perhaps on purpose, counts back from where it is.
//! - A document that is replaced keeps its _id, and so its place in the pass.
//! - Blobs move from the parts of an upload to a card, and from there to the versions (versions.rs). Each time the new document is written
//!   before the old one goes, and the pass reads in the same order: parts, cards, versions. So whoever has left a collection before the
//!   pass came to its place was in the next one before that, and the pass has yet to read that one.
//! - A version can become a card again, against this order. But then its document stays among the versions for as long as the card is there,
//!   and also if the card is replaced: it is overwritten in its place with the same content, or goes with the file itself. So all blobs that
//!   were in the versions once are found there, until their file is deleted for good.
//! - Whether there are versions at all, the buckets say. The collection is made before the first bucket says so. Where one says so and the
//!   collection is missing, it was lost, and nothing goes. Was it made after the pass had begun, the pass is given up.
//! - A member of a replica set reads what a majority has, which nobody can take back.
use super::{BUCKETS, Card, DB, Files, OBJECTS, PARTS, UPLOADS, VERSIONS, hurt, locks, numbers, rules};
use crate::base::chance::random_u64;
use crate::base::clock::{self, now_ms};
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::run;
use crate::replication::files as others;
use crate::storage::blobs::{self, Id};
use crate::storage::gate;
use crate::types::bson::*;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Uploads in parts that have not ended after so many days are given up.
const GIVEN_UP: i64 = 7;
const DAY: i64 = 86_400_000;
/// So many cards are read at a time.
const BATCH: i32 = 1000;
/// So many bytes of old files are compared with their checksums in one look, which there is every ten seconds.
const CHECKED: u64 = 8 << 20;

/// When things are done.
#[derive(Clone, Copy)]
pub(super) struct Times {
    /// The first pass after a start, and how long it is from one to the next.
    pub first: Duration,
    pub every: Duration,
    /// Blobs that were done so shortly before a pass stay.
    pub margin: Duration,
    /// From one look for space to win to the next.
    look: Duration,
}
/// For tests: all of it within seconds.
pub(super) use crate::base::clock::hurries;
impl Times {
    pub(super) fn new() -> Times {
        let s = Duration::from_secs;
        if hurries() {
            return Times { first: s(1), every: s(2), margin: s(12), look: s(1) };
        }
        Times { first: s(60), every: s(3600), margin: s(3600), look: s(10) }
    }
    /// So many seconds may the majority be behind this member, and it still sweeps.
    fn behind(&self) -> i64 {
        self.margin.as_secs() as i64 / 12
    }
}
/// Begins with it, in a thread of its own. Costs nothing on a server that has no files.
pub fn tend(srv: &Arc<Server>) {
    locks::now(); // (a jump of the clock is one from here on)
    clock::watch(false);
    let srv = srv.clone();
    if let Err(e) = std::thread::Builder::new().name("files".into()).stack_size(4 << 20).spawn(move || Tending::new(srv).run()) {
        say('W', "STORAGE", &format!("the space of deleted files will not be freed before a restart: {e}"));
    }
}
/// A blob that a card names and that is not here.
struct Lacking {
    blob: Id,
    /// Where the card is: its collection and {_id: ...}. And which file it is of.
    coll: &'static str,
    card: Vec<u8>,
    file: (String, String),
}
struct Tending {
    srv: Arc<Server>,
    times: Times,
    start: Instant,
    /// When the next pass is due.
    next: Instant,
    /// What went wrong last, which is told once.
    told: String,
}
impl Tending {
    fn new(srv: Arc<Server>) -> Tending {
        let (times, start) = (Times::new(), Instant::now());
        Tending { srv, times, start, next: start + times.first, told: String::new() }
    }
    fn run(&mut self) {
        let r = self.srv.db.blobs.mend_headers().map_err(Err::from);
        self.tell("mending volumes of files", r);
        // The first count has to read all cards: it is done before somebody asks.
        if self.srv.db.blobs.count() > 0 {
            let _ = numbers::counted(&self.srv);
        }
        let (mut looked, mut more, mut clock) = (Instant::now(), false, (Instant::now(), now_ms()));
        let mut kept: Option<Instant> = None;
        let (mut rules, mut rest) = (rules::Runs::new(self.times, self.start), None);
        while !self.srv.quit.load(Acquire) {
            std::thread::park_timeout(if more { Duration::from_millis(10) } else { rest.unwrap_or(Duration::from_secs(1)) });
            // Ids tell the time by the wall clock. When it has been set, or the machine has slept, they are of no use for a while.
            let passed = clock.0.elapsed().as_millis() as i64;
            let by = now_ms() - clock.1 - passed;
            if by.abs() > 2000 {
                self.next = self.next.max(Instant::now() + self.times.margin);
                rules.clock_was_set(by);
            }
            clock = (Instant::now(), now_ms());
            locks::now();
            if self.srv.repl.is_none() {
                clock::watch(false); // (in a replica set replication/look.rs does that)
                if kept.is_none_or(|k| k.elapsed() > Duration::from_secs(60)) {
                    self.srv.db.keep_time();
                    kept = Some(Instant::now());
                }
            }
            // while somebody copies the data directory, it rests
            if gate::shut() {
                continue;
            }
            others::drop_told(&self.srv);
            others::waiting::look(&self.srv);
            let r = hurt::look(&self.srv);
            self.tell("mending damaged files", r);
            let blobs = self.srv.db.blobs.clone();
            let r = blobs.tend_drives().map_err(Err::from);
            let heals = matches!(r, Ok(true));
            self.tell("looking after the drives with stored files", r.map(|_| ()));
            let due = looked.elapsed() >= self.times.look;
            // (with fewer pieces than there should be, those come before all else)
            if (more || due) && !heals || blobs.wanted() {
                if due && !more {
                    let r = blobs.check_some(CHECKED).map_err(Err::from);
                    self.tell("checking files", r);
                }
                let r = blobs.tidy().map_err(Err::from);
                more = matches!(r, Ok(true));
                self.tell("freeing the space of deleted files", r.map(|_| ()));
                looked = Instant::now();
            }
            more |= heals;
            if Instant::now() >= self.next {
                self.next = Instant::now() + self.times.every;
                blobs.look_again();
                let r = self.pass().map(|done| {
                    // (this member was not ready to know what is needed, and soon may be. An hour later it may have been started anew)
                    if !done {
                        self.next = Instant::now() + self.times.every / 12;
                    }
                });
                self.tell("looking for files that nobody needs", r);
                // (that took its time, which is not the clock's fault)
                clock = (Instant::now(), now_ms());
            }
            rest = rules.step(&self.srv);
        }
    }
    fn tell(&mut self, what: &str, r: Res<()>) {
        if let Err(e) = r {
            let now = format!("{what}: {}", e.msg);
            if self.told != now && !self.srv.quit.load(Acquire) {
                say('W', "STORAGE", &format!("{now}. It is tried again"));
                self.told = now;
            }
        }
    }
    /// Lets all blobs go that no card names, and gives up old uploads.
    /// False: this member can't tell yet which ones those are.
    fn pass(&mut self) -> Res<bool> {
        let mut files = Files::lasting(&self.srv);
        let (began, clock) = (Instant::now(), now_ms());
        let Some((primary, second)) = self.may_sweep(&mut files)? else { return Ok(false) };
        let before = collections(&mut files)?;
        let there = |coll: &str| before.iter().any(|c| c.0 == coll);
        if files.blobs().count() == 0 && !there(OBJECTS) {
            return Ok(true); // (no file was ever stored)
        }
        if !there(OBJECTS) || !there(PARTS) {
            return bad(format!("{DB} lacks its collections {OBJECTS} and {PARTS}, so nobody knows which files are needed, and none is deleted"));
        }
        if !there(VERSIONS) && files.find_one(BUCKETS, &doc(|o| o.doc("versions", &doc(|o| o.bool("$exists", true)))))?.is_some() {
            return bad(format!("{DB} lacks its collection {VERSIONS}, so nobody knows which files are needed, and none is deleted"));
        }
        let mut named = Named::new(files.blobs().count());
        let (mut marked, mut lacking) = (vec![], vec![]);
        for coll in [PARTS, OBJECTS, VERSIONS].into_iter().filter(|c| there(c)) {
            self.collect(&mut files, coll, &mut named, &mut marked, &mut lacking)?;
        }
        // Was it all one and the same, and is this member still in order?
        if collections(&mut files)? != before {
            return bad(format!("the collections of {DB} have changed meanwhile"));
        }
        let set = (now_ms() - clock - began.elapsed().as_millis() as i64).abs() > 2000;
        if set || self.srv.quit.load(Acquire) || gate::shut() || self.may_sweep(&mut files)?.is_none() {
            return Ok(false);
        }
        self.note_lost(&mut files, lacking)?;
        let kept = files.blobs().keep(&|id| named.has(id), second);
        if kept.dropped > 0 {
            say('I', "STORAGE", &format!("{} stored files or parts of them were left over, and their space is freed", kept.dropped));
        }
        // After the sweep: should such an upload be ending at this moment, its card is there long before the next one.
        if primary {
            give_up(&mut files)?;
            for (bucket, key) in marked {
                files.heal(&bucket, &key)?;
            }
        }
        self.told.clear();
        Ok(true)
    }
    /// Cards name these blobs, which are not here: the volumes that they were in are damaged or gone. Those who have files there should know,
    /// before a backup is too old to help. In a replica set the other members have them, and they are fetched (replication/files.rs).
    fn note_lost(&self, files: &mut Files, mut all: Vec<Lacking>) -> Res<()> {
        // (a file may have been deleted meanwhile, with its content first)
        let mut left = vec![];
        for l in all.drain(..) {
            let there = files.blobs().len(&l.blob).is_some() || {
                let d = files.find_one(l.coll, &l.card)?;
                d.and_then(|d| Card::pieces_of(&d)).is_none_or(|p| p.iter().all(|p| p.id != l.blob))
            };
            if !there {
                left.push(l);
            }
        }
        if left.is_empty() {
            files.blobs().all_there();
        }
        if self.srv.repl.is_some() {
            return Ok(());
        }
        left.retain(|l| l.coll != PARTS); // (an upload that lacks one can't end, and says so)
        let mut by: BTreeMap<String, HashSet<String>> = BTreeMap::new();
        left.iter().for_each(|l| _ = by.entry(l.file.0.clone()).or_default().insert(l.file.1.clone()));
        if files.blobs().are_lost(left.into_iter().map(|l| (l.blob, l.file)).collect()) > 0 {
            for (bucket, keys) in by {
                say('E', "STORAGE", &format!("the content of {} files in the bucket {bucket:?} is not here: volumes of files are damaged, cut short or gone. The dashboard and the command filesStatus name them. Take the directory \"files\" or these files from a backup", keys.len()));
            }
        }
        Ok(())
    }
    /// Is this member in a state to know which blobs are needed? Then whether it is the one that writes, and the second before which a blob
    /// must have been done, so that its card is here if there is one.
    fn may_sweep(&self, files: &mut Files) -> Res<Option<(bool, u32)>> {
        let now = now_ms() / 1000;
        let before = |second: i64| (second - self.times.margin.as_secs() as i64).clamp(0, u32::MAX as i64) as u32;
        // A server that is alone writes every card itself, and none for what was stored before it started and has none. So what was deleted
        // shortly before a restart does not hold its room for another hour or two
        if self.srv.repl.as_ref().is_none_or(|r| !r.several()) {
            let started = (now - self.start.elapsed().as_secs() as i64 - 2).clamp(0, u32::MAX as i64) as u32;
            if self.srv.repl.as_ref().is_none_or(|r| r.primary()) {
                return Ok(Some((true, before(now).max(started))));
            }
        }
        let ask = doc(|o| {
            o.i32("replSetGetStatus", 1);
            o.str("$db", "admin");
        });
        // (an error: the set has not been started, or this member is not in it)
        let Ok(s) = run::ask(&self.srv, &mut files.sess, &ask) else { return Ok(None) };
        let second = |d: &[u8], key: &str| get(opt_doc(d, key), b"ts").filter(|t| t.t == TS).map(|t| (rd64(t.v) >> 32) as i64);
        let optimes = opt_doc(&s, "optimes");
        let (Some(own), Some(majority)) = (second(optimes, "appliedOpTime"), second(optimes, "readConcernMajorityOpTime")) else { return Ok(None) };
        let (primary, state) = (|m: &El| opt_int(m.v, "state", 0) == 1, opt_int(&s, "myState", 0));
        let Some(newest) = get(&s, b"members").and_then(|m| m.items().find(primary)).and_then(|m| second(m.v, "optime")) else { return Ok(None) };
        if own - majority > self.times.behind() || state != 1 && state != 2 {
            return Ok(None);
        }
        let before = before(if own >= newest { now } else { own.min(now) });
        // A secondary may have got blobs before it was started whose cards are still on their way, and the store doesn't know of them.
        let known = self.start.elapsed().min(blobs::REMEMBERED).as_secs() as i64;
        Ok((state == 1 || now - (before as i64) < known).then_some((state == 1, before)))
    }
    /// Notes all blobs that the documents of a collection name. `marked`: the files among whose versions one is marked, as after a change
    /// that was cut off.
    fn collect(&self, files: &mut Files, coll: &'static str, named: &mut Named, marked: &mut Vec<(String, String)>, lacking: &mut Vec<Lacking>) -> Res<()> {
        let mut last: Option<Vec<u8>> = None;
        // what no card names is deleted
        let _cards = crate::base::work::Careful::on();
        loop {
            let start = Instant::now();
            let r = files.ask(|o| {
                o.str("find", coll);
                if let Some(id) = &last {
                    // (min reaches ids of all types, which $gt does not)
                    let not = |o: &mut Vec<u8>| o.doc("_id", &doc(|o| o.raw(id[4], b"$ne", value(id))));
                    o.doc("filter", &doc(not));
                    o.doc("min", id);
                }
                o.doc("hint", &doc(|o| o.i32("_id", 1)));
                let fields = if coll == VERSIONS { &["c", "x", "b", "k"][..] } else { &["c", "b", "k"] };
                o.doc("projection", &doc(|o| fields.iter().for_each(|k| o.i32(k, 1))));
                o.i32("limit", BATCH);
                o.i32("batchSize", BATCH);
                o.bool("singleBatch", true);
                self.reading(o);
            })?;
            let docs = get(opt_doc(&r, "cursor"), b"firstBatch").filter(|b| b.t == ARRAY).ok_or_else(|| fault(BAD_VALUE, "a list of files has no end"))?;
            let was = last.clone();
            for d in docs.items() {
                let id = get(d.v, b"_id").ok_or_else(|| fault(BAD_VALUE, format!("a document in {DB}.{coll} has no _id")))?;
                let pieces = Card::pieces_of(d.v).ok_or_else(|| fault(BAD_VALUE, format!("a document in {DB}.{coll} can't be read, so no file is deleted")))?;
                pieces.iter().for_each(|p| named.add(&p.id));
                for p in pieces.iter().filter(|p| files.blobs().len(&p.id).is_none()) {
                    let text = |k| opt_str(d.v, k).unwrap_or("").to_string();
                    lacking.push(Lacking { blob: p.id, coll, card: doc(|o| o.raw(id.t, b"_id", id.v)), file: (text("b"), text("k")) });
                }
                if get(d.v, b"x").is_some() {
                    marked.extend(opt_str(d.v, "b").zip(opt_str(d.v, "k")).map(|(b, k)| (b.into(), k.into())));
                }
                last = Some(doc(|o| o.raw(id.t, b"_id", id.v)));
            }
            if last == was {
                return Ok(());
            }
            if self.srv.quit.load(Acquire) {
                return bad("the server ends");
            }
            // others come first
            std::thread::sleep(start.elapsed().min(Duration::from_millis(200)));
        }
    }
    /// How a member of a set reads: only what stays.
    fn reading(&self, o: &mut Vec<u8>) {
        if self.srv.repl.is_some() {
            o.doc("readConcern", &doc(|o| o.str("level", "majority")));
        }
    }
}
/// The value of the only field, _id, of a document.
fn value(d: &[u8]) -> &[u8] {
    &d[9..d.len() - 1]
}
/// The collections that name blobs: names and UUIDs of those that are there.
fn collections(files: &mut Files) -> Res<Vec<(String, Vec<u8>)>> {
    let r = files.ask(|o| {
        o.i32("listCollections", 1);
        o.doc("filter", &doc(|o| o.doc("name", &doc(|o| o.raw(ARRAY, b"$in", &V::array([OBJECTS, PARTS, VERSIONS].map(V::str)).b)))));
    })?;
    let one = |c: El| Some((opt_str(c.v, "name")?.to_string(), get(opt_doc(c.v, "info"), b"uuid")?.v.to_vec()));
    let mut all: Vec<_> = get(opt_doc(&r, "cursor"), b"firstBatch").into_iter().flat_map(|b| b.items()).filter_map(one).collect();
    all.sort();
    Ok(all)
}
/// Ends uploads that began long ago, and those whose bucket is not there any more. What blobs that leaves go with the next pass.
fn give_up(files: &mut Files) -> Res<()> {
    for (bucket, key, id) in files.uploads_of_none()? {
        files.drop_upload(&bucket, &key, &id)?;
    }
    let (mut last, before): (Id, i64) = ([0; 12], locks::now() - GIVEN_UP * DAY);
    loop {
        let r = files.ask(|o| {
            o.str("find", UPLOADS);
            let old = doc(|o| {
                o.doc("_id", &doc(|o| o.raw(OID, b"$gt", &last)));
                o.doc("at", &doc(|o| o.date("$lt", before)));
            });
            o.doc("filter", &old);
            o.doc("sort", &doc(|o| o.i32("_id", 1)));
            o.i32("limit", 1);
            o.bool("singleBatch", true);
        })?;
        let Some(u) = get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().map(|d| d.v.to_vec())) else { break };
        let id: Option<Id> = get(&u, b"_id").filter(|i| i.t == OID).and_then(|i| i.v.try_into().ok());
        let (Some(bucket), Some(key), Some(id)) = (opt_str(&u, "b"), opt_str(&u, "k"), id) else { return bad("an upload in parts can't be read") };
        last = id;
        // (a bucket may have a rule of its own on that, which may give them more time)
        if !rules::rules_upload(files, bucket, key)? {
            files.abort_upload(bucket, key, &id)?;
        }
    }
    // Parts without an upload, which a crash may leave: it is written before the first of them, and goes after the last.
    let r = files.ask(|o| {
        o.str("distinct", PARTS);
        o.str("key", "u");
    })?;
    for u in get(&r, b"values").iter().flat_map(|v| v.items()) {
        if files.find_one(UPLOADS, &doc(|o| o.raw(u.t, b"_id", u.v)))?.is_none() {
            delete(files, PARTS, &doc(|o| o.raw(u.t, b"u", u.v)))?;
        }
    }
    Ok(())
}
fn delete(files: &mut Files, coll: &str, filter: &[u8]) -> Res<()> {
    let one = doc(|o| {
        o.doc("q", filter);
        o.i32("limit", 0);
    });
    files.write(|o| {
        o.str("delete", coll);
        o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
    })?;
    Ok(())
}
/// The blobs that are needed, in two bytes for each. It never forgets one. Of those it was not told of, it takes one in 400 for one that
/// it was: such a leftover stays until another pass, which mixes them differently.
struct Named {
    bits: Vec<u64>,
    seed: u64,
}
impl Named {
    fn new(many: usize) -> Named {
        Named { bits: vec![0; (many / 4 + 1).next_power_of_two().max(1 << 10)], seed: random_u64() }
    }
    fn places(&self, id: &Id) -> [usize; 4] {
        let (a, b) = (hash_bytes(self.seed, id), hash_bytes(!self.seed, id) | 1);
        [0, 1, 2, 3].map(|i| (a.wrapping_add(b.wrapping_mul(i)) >> 20) as usize % (self.bits.len() * 64))
    }
    fn add(&mut self, id: &Id) {
        self.places(id).into_iter().for_each(|p| self.bits[p / 64] |= 1 << (p % 64));
    }
    fn has(&self, id: &Id) -> bool {
        self.places(id).into_iter().all(|p| self.bits[p / 64] >> (p % 64) & 1 == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_needed_blob_is_forgotten() {
        let mut n = Named::new(20_000);
        let id = |i: u32| {
            let mut id = new_oid();
            id[..4].copy_from_slice(&(i / 100).to_be_bytes());
            id
        };
        let (needed, others): (Vec<Id>, Vec<Id>) = ((0..20_000).map(id).collect(), (0..20_000).map(id).collect());
        needed.iter().for_each(|i| n.add(i));
        assert!(needed.iter().all(|i| n.has(i)));
        let wrong = others.iter().filter(|i| n.has(i)).count();
        assert!(wrong < 200, "{wrong} of 20000");
    }
}

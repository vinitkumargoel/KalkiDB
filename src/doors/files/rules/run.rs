//! Carries the rules of all buckets out, on the primary alone. A run goes through the files that rules are for in the order of the index,
//! in short steps with a rest after each, so that others notice little of it.
//!
//! A step reads many cards at a time and judges them. Before it deletes one, it reads the rules, the card and the clock once more and
//! judges anew, and the delete itself has the condition that the card is still this one. So a file that was replaced, a rule that was
//! changed and a clock that was set meanwhile delete nothing.
use super::super::tend::Times;
use super::super::uploads::From;
use super::super::{BUCKETS, Card, DB, Files, OBJECTS, place_if, removed};
use super::{RULES, Rule, after, end_of, of, tags_of};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::files as others;
use crate::types::bson::*;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// Old versions and marks of deleted files, unique by bucket `b`, key `k` and version `v`.
const VERSIONS: &str = "versions";
/// So many cards are read at a time.
const BATCH: usize = 1000;
/// A step ends after this time, if it is not reading.
const STEP: Duration = Duration::from_millis(100);
/// If the clock and the time that has passed differ by more milliseconds, the clock was set.
const SET: i64 = 2000;
/// So many things that went wrong are remembered, to tell each once.
const TOLD: usize = 1000;

/// What a list shows of a card, or of the mark of a deleted file.
#[derive(Debug, Default, Clone, PartialEq)]
struct Seen {
    key: String,
    version: String,
    size: i64,
    tags: Vec<(String, String)>,
    at: i64,
    /// It is the mark of a deleted file.
    gone: bool,
    /// Of two versions of a key the one with the higher number is newer. (Times can be out of order: uploads overlap.)
    order: i64,
}
impl Seen {
    /// None: something of it can't be read, so nobody knows what the rules say of it.
    fn read(d: &[u8]) -> Option<Seen> {
        let gone = match get(d, b"gone") {
            None => false,
            Some(g) if g.t == BOOL => g.v == [1],
            Some(_) => return None,
        };
        Some(Seen {
            key: opt_str(d, "k")?.into(),
            version: match get(d, b"v") {
                None => String::new(),
                Some(v) => v.as_str()?.into(),
            },
            size: if gone { 0 } else { get(d, b"n")?.as_i64()? },
            tags: get(d, b"g").map_or(Some(vec![]), |g| tags_of(&g))?,
            at: get(d, b"at").filter(|a| a.t == DATE)?.millis(),
            gone,
            order: match get(d, b"o") {
                None => 0,
                Some(o) => o.as_i64()?,
            },
        })
    }
    fn is_for(&self, r: &Rule) -> bool {
        if self.gone { r.for_all() && self.key.starts_with(&r.prefix) } else { r.fits(&self.key, self.size, &self.tags) }
    }
}
/// Which of the versions of a key go now, by their places in the list, and by which rules. `all`: from `versions`, the newest first.
/// `now`: that of the file that is there, if one is.
fn old_ones<'r>(rules: &'r [Rule], all: &[Seen], current: Option<&Seen>, clock: i64) -> Vec<(usize, &'r str)> {
    let is_due = |t: Option<i64>| t.is_some_and(|t| t <= clock);
    let first = match current {
        Some(_) => 0,
        // the newest is the one that counts, and marks the file as deleted. Without any other version nobody needs the mark
        None if all.len() == 1 && all[0].gone => {
            let r = rules.iter().find(|r| r.on && all[0].is_for(r) && (r.markers || is_due(r.end_of(all[0].at))));
            return r.map(|r| (0, &r.id[..])).into_iter().collect();
        }
        None => 1,
    };
    let (mut o, mut newer, mut since) = (vec![], 0, current.or(all.first()).map_or(0, |c| c.at));
    for (i, v) in all.iter().enumerate().skip(first) {
        // (such a one is the file that is there, which was or will be in both places for a moment, or a crash has left it)
        if current.is_some_and(|c| c.version == v.version || c.order > 0 && v.order >= c.order) {
            continue;
        }
        let goes = |r: &&Rule| r.on && v.is_for(r) && r.old_days.is_some_and(|d| is_due(after(since.max(v.at), d))) && newer >= r.old_kept.unwrap_or(0);
        if let Some(r) = rules.iter().find(goes) {
            o.push((i, &r.id[..]));
        }
        newer += !v.gone as i64;
        since = v.at;
    }
    o
}

/// What a rule can delete, each with a walk of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum What {
    Files,
    Versions,
    Uploads,
}
impl What {
    fn is_in(self, r: &Rule) -> bool {
        let file = r.days.is_some() || r.date.is_some();
        r.on && match self {
            What::Files => file,
            // (marks of deleted files go by the days of files, too)
            What::Versions => file || r.markers || r.old_days.is_some(),
            What::Uploads => r.parts_days.is_some(),
        }
    }
}
/// The prefixes to walk through for this: none that begins with another one of them, so that nothing is read twice.
fn prefixes(rules: &[Rule], what: What) -> Vec<String> {
    let mut all: Vec<&String> = rules.iter().filter(|r| what.is_in(r)).map(|r| &r.prefix).collect();
    all.sort();
    let mut o: Vec<String> = vec![];
    for p in all {
        if o.last().is_none_or(|l| !p.starts_with(&l[..])) {
            o.push(p.clone());
        }
    }
    o
}
/// A bucket that a run is at.
struct Job {
    bucket: String,
    /// Its rules as they stand in its document, to see whether they are still the same.
    text: Vec<u8>,
    rules: Vec<Rule>,
    /// What is still to walk through, and where the first of it goes on: after this key, and for versions this version.
    left: VecDeque<(What, String)>,
    last: Option<(String, Vec<u8>)>,
    /// Versions of one key that were read already, while there may be more of them.
    held: Vec<Seen>,
    /// How many files, versions and uploads each rule has deleted.
    done: BTreeMap<String, BTreeMap<What, u64>>,
}
impl Job {
    /// None: it has no rules that are on.
    fn new(d: &[u8]) -> Res<Option<Job>> {
        let bucket = opt_str(d, "_id").ok_or_else(|| fault(BAD_VALUE, "a bucket has no name"))?;
        let rules = of(d).map_err(|e| fault(BAD_VALUE, format!("the rules for old files of the bucket {bucket} can't be read, so nothing in it is deleted: {}", e.msg)))?;
        // (without a word on versions it never had any)
        let versions = get(d, b"versions").is_some();
        let walks = [What::Files, What::Versions, What::Uploads].into_iter().filter(|w| versions || *w != What::Versions);
        let left: VecDeque<_> = walks.flat_map(|w| prefixes(&rules, w).into_iter().map(move |p| (w, p))).collect();
        Ok((!left.is_empty()).then(|| Job { bucket: bucket.into(), text: text_of(d), rules, left, last: None, held: vec![], done: BTreeMap::new() }))
    }
    fn count(&mut self, rule: &str, what: What) {
        *self.done.entry(rule.into()).or_default().entry(what).or_default() += 1;
    }
    /// Says what it has deleted.
    fn tell(&self) {
        for (rule, n) in &self.done {
            let words = |(w, n): (&What, &u64)| {
                let one = match w {
                    What::Files => "file",
                    What::Versions => "old version",
                    What::Uploads => "unfinished upload",
                };
                format!("{n} {one}{}", if *n == 1 { "" } else { "s" })
            };
            let all: Vec<_> = n.iter().map(words).collect();
            say('I', "STORAGE", &format!("the rule {rule:?} of the bucket {} has deleted {}", self.bucket, all.join(" and ")));
        }
    }
    fn next_walk(&mut self) {
        self.left.pop_front();
        self.last = None;
    }
}
fn text_of(bucket: &[u8]) -> Vec<u8> {
    get(bucket, RULES.as_bytes()).map_or(vec![], |r| r.v.to_vec())
}
/// The clock, watched while something is done.
struct Watch(Instant, i64);
impl Watch {
    fn new() -> Watch {
        Watch(Instant::now(), now_ms())
    }
    /// What time it is. None: the clock was set, so nobody knows how old anything is.
    fn now(&self) -> Option<i64> {
        let now = now_ms();
        ((now - self.1 - self.0.elapsed().as_millis() as i64).abs() <= SET).then_some(now)
    }
}

/// When the rules are carried out, and how far this is.
pub struct Runs {
    times: Times,
    next: Instant,
    /// The buckets that are still to do in this run, and the one that it is at.
    left: VecDeque<Vec<u8>>,
    job: Option<Job>,
    told: HashSet<String>,
}
impl Runs {
    pub fn new(times: Times, start: Instant) -> Runs {
        Runs { times, next: start + times.first, left: VecDeque::new(), job: None, told: HashSet::new() }
    }
    fn is_on(&self) -> bool {
        self.job.is_some() || !self.left.is_empty()
    }
    fn end(&mut self) {
        if let Some(j) = self.job.take() {
            j.tell();
        }
        self.left.clear();
    }
    /// The clock was set by so many milliseconds, or the machine has slept. If it is much later now all at once, all files seem to be old,
    /// and if that is a mistake somebody needs the time to see it.
    pub fn clock_was_set(&mut self, by: i64) {
        self.end();
        let far = by > super::DAY;
        self.next = self.next.max(Instant::now() + self.times.margin * if far { 24 } else { 1 });
        if far {
            say('W', "STORAGE", &format!("the clock has gone on by {} days at once. Rules that delete old files wait for a day, in case it is wrong", by / super::DAY));
        }
    }
    /// Does a little of what there is to do, if it is time. Gives how long to rest before it goes on, or None if there is nothing more.
    pub fn step(&mut self, srv: &Arc<Server>) -> Option<Duration> {
        if !self.is_on() && Instant::now() < self.next {
            return None;
        }
        let start = Instant::now();
        if others::elsewhere(srv).is_some() {
            // (the member that is primary now has begun its own)
            self.end();
            self.next = start + self.times.every;
            return None;
        }
        let mut files = Files::new(srv);
        let r = if self.is_on() { self.go_on(&mut files) } else { self.begin(&mut files) };
        if let (Err(e), Some(job)) = (&r, self.job.take_if(|_| r.as_ref().is_err_and(|e| e.code == BAD_VALUE))) {
            // (what can't be read in one bucket is no reason to leave the others)
            job.tell();
            self.warn(format!("not all old files of the bucket {} are deleted: {}", job.bucket, e.msg), srv);
        } else if let Err(e) = r {
            self.end();
            self.warn(format!("deleting old files by the rules of buckets: {}. It is tried again in an hour", e.msg), srv);
        }
        self.is_on().then(|| start.elapsed().min(Duration::from_millis(200)))
    }
    /// Tells it, but only once.
    fn warn(&mut self, what: String, srv: &Server) {
        if srv.quit.load(Acquire) || self.told.contains(&what) {
            return;
        }
        say('W', "STORAGE", &what);
        if self.told.len() >= TOLD {
            self.told.clear();
        }
        self.told.insert(what);
    }
    /// Finds the buckets with rules.
    fn begin(&mut self, files: &mut Files) -> Res<()> {
        self.next = Instant::now() + self.times.every;
        let mut last = String::new();
        loop {
            let some = read(files, |o| {
                o.str("find", BUCKETS);
                let filter = doc(|o| {
                    o.doc("_id", &doc(|o| o.str("$gt", &last)));
                    o.doc(RULES, &doc(|o| o.bool("$exists", true)));
                });
                o.doc("filter", &filter);
                o.doc("sort", &doc(|o| o.i32("_id", 1)));
                // (their rules are read when it is their turn)
                o.doc("projection", &doc(|o| o.i32("_id", 1)));
            })?;
            match some.last().and_then(|d| opt_str(d, "_id")) {
                Some(id) => last = id.into(),
                None => return Ok(()),
            }
            self.left.extend(some);
        }
    }
    fn go_on(&mut self, files: &mut Files) -> Res<()> {
        let watch = Watch::new();
        while watch.0.elapsed() < STEP && !files.srv.quit.load(Acquire) {
            let Some(job) = &mut self.job else {
                let Some(b) = self.left.pop_front() else { return Ok(()) };
                let Some(d) = files.bucket(opt_str(&b, "_id").unwrap_or(""))? else { continue };
                match Job::new(&d) {
                    Ok(j) => self.job = j,
                    Err(e) => self.warn(e.msg.to_string(), &files.srv),
                }
                continue;
            };
            let Some((what, prefix)) = job.left.front().cloned() else {
                job.tell();
                self.job = None;
                continue;
            };
            let good = match what {
                What::Files => job.files(files, &prefix, &watch),
                What::Versions => job.versions(files, &prefix, &watch),
                What::Uploads => job.uploads(files, &prefix, &watch),
            }?;
            if !good {
                // (the next run looks at the bucket anew)
                job.left.clear();
            }
        }
        Ok(())
    }
}
/// The next documents that a find gives, which `f` writes.
fn read(files: &mut Files, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<Vec<u8>>> {
    let r = files.ask(|o| {
        f(o);
        o.i32("limit", BATCH as i32);
        o.i32("batchSize", BATCH as i32);
        o.bool("singleBatch", true);
    })?;
    let all = get(opt_doc(&r, "cursor"), b"firstBatch").filter(|b| b.t == ARRAY).ok_or_else(|| fault(BAD_VALUE, format!("a list in {DB} has no end")))?;
    Ok(all.items().map(|d| d.v.to_vec()).collect())
}
/// What tells one card from another that has come in its place, or from the same with other tags.
fn same(c: &Card) -> Vec<u8> {
    let card = c.write();
    doc(|o| {
        iter(&card).filter(|e| matches!(e.key, b"n" | b"e" | b"at")).for_each(|e| o.el(&e));
        match get(&card, b"g") {
            Some(g) => o.doc("g", &doc(|o| o.raw(ARRAY, b"$eq", g.v))),
            None => o.doc("g", &doc(|o| o.raw(ARRAY, b"$in", &V::array([V::null(), V::array([])]).b))),
        }
        if let Some(p) = c.pieces.first() {
            o.raw(OID, b"c.0.i", &p.id);
        }
    })
}
/// Each of these reads the next documents of a walk and deletes what is due. False: the rules or the clock are not what they were, so
/// nothing more goes.
impl Job {
    /// Are the rules still those that were read? Asked just before each delete.
    fn holds(&self, files: &mut Files) -> Res<bool> {
        Ok(files.bucket(&self.bucket)?.is_some_and(|b| text_of(&b) == self.text))
    }
    fn files(&mut self, files: &mut Files, prefix: &str, watch: &Watch) -> Res<bool> {
        let from = self.last.take().map(|l| l.0);
        let all = read(files, |o| {
            o.str("find", OBJECTS);
            let range = doc(|o| match &from {
                Some(k) => o.str("$gt", k),
                None => o.str("$gte", prefix),
            });
            let filter = doc(|o| {
                o.str("b", &self.bucket);
                o.doc("k", &range);
            });
            o.doc("filter", &filter);
            o.doc("sort", &doc(|o| ["b", "k"].iter().for_each(|k| o.i32(k, 1))));
            o.doc("projection", &doc(|o| ["k", "n", "g", "at"].iter().for_each(|k| o.i32(k, 1))));
        })?;
        for d in &all {
            let key = opt_str(d, "k").unwrap_or("");
            if !key.starts_with(prefix) {
                self.next_walk();
                return Ok(true);
            }
            let Some(now) = watch.now() else { return Ok(false) };
            if Seen::read(d).is_some_and(|s| self.rules.iter().any(|r| r.on && s.is_for(r) && r.end_of(s.at).is_some_and(|t| t <= now))) {
                if !self.holds(files)? {
                    return Ok(false);
                }
                self.file(files, key, watch)?;
            }
            self.last = Some((key.into(), vec![]));
            // (many deletes take longer than a step should: the rest is read once more)
            if watch.0.elapsed() > STEP {
                return Ok(true);
            }
        }
        if all.len() < BATCH {
            self.next_walk();
        }
        Ok(true)
    }
    /// Deletes this file if it is due, as its whole card says.
    fn file(&mut self, files: &mut Files, key: &str, watch: &Watch) -> Res<()> {
        let card = match files.card(&self.bucket, key) {
            Ok(Some(c)) => c,
            // (one that can't be read stays, and is no reason to leave the others)
            Err(e) if e.code != BAD_VALUE => return Err(e),
            _ => return Ok(()),
        };
        let Some((end, rule)) = end_of(&self.rules, &card) else { return Ok(()) };
        if watch.now().is_some_and(|now| end <= now) {
            let rule = rule.to_string();
            if files.remove_if(&self.bucket, key, &same(&card))?.is_some() {
                self.count(&rule, What::Files);
            }
        }
        Ok(())
    }
    fn versions(&mut self, files: &mut Files, prefix: &str, watch: &Watch) -> Res<bool> {
        let from = self.last.take();
        // (all versions of a key have to be known before one is judged, and there may be more than are read at a time)
        let all = read(files, |o| {
            o.str("find", VERSIONS);
            let filter = doc(|o| {
                if let Some((k, v)) = &from {
                    let this = doc(|o| {
                        o.str("k", k);
                        o.doc("v", v);
                    });
                    o.raw(ARRAY, b"$nor", &V::array([V::own(DOC, this)]).b);
                }
            });
            let least = doc(|o| {
                o.str("b", &self.bucket);
                o.str("k", from.as_ref().map_or(prefix, |f| &f.0));
                match from.as_ref().and_then(|f| get(&f.1, b"$eq")) {
                    Some(v) => o.raw(v.t, b"v", v.v),
                    None => o.raw(MINKEY, b"v", &[]),
                }
            });
            o.doc("filter", &filter);
            o.doc("min", &least);
            o.doc("hint", &doc(|o| ["b", "k", "v"].iter().for_each(|k| o.i32(k, 1))));
            o.doc("projection", &doc(|o| ["b", "k", "v", "n", "g", "at", "gone"].iter().for_each(|k| o.i32(k, 1))));
        })?;
        for d in &all {
            let key = opt_str(d, "k").unwrap_or("");
            let ends = opt_str(d, "b") != Some(&self.bucket) || !key.starts_with(prefix);
            if self.held.first().is_some_and(|h| ends || h.key != key) && !self.key(files, watch)? {
                return Ok(false);
            }
            if ends {
                self.next_walk();
                return Ok(true);
            }
            if watch.0.elapsed() > STEP && self.held.is_empty() && self.last.is_some() {
                return Ok(true);
            }
            let seen = Seen::read(d).ok_or_else(|| fault(BAD_VALUE, format!("a version of the file {key} in the bucket {} can't be read", self.bucket)))?;
            let v = get(d, b"v").map_or(doc(|o| o.raw(NULL, b"$eq", &[])), |v| doc(|o| o.raw(v.t, b"$eq", v.v)));
            self.last = Some((key.into(), v));
            self.held.push(seen);
        }
        if all.len() < BATCH {
            if !self.key(files, watch)? {
                return Ok(false);
            }
            self.next_walk();
        }
        Ok(true)
    }
    /// Deletes what is due of the versions of one key, which are all there.
    fn key(&mut self, files: &mut Files, watch: &Watch) -> Res<bool> {
        let mut all = std::mem::take(&mut self.held);
        let Some(key) = all.first().map(|v| v.key.clone()) else { return Ok(true) };
        all.sort_by(|a, b| (b.order, b.at).cmp(&(a.order, a.at)));
        let Some(now) = watch.now() else { return Ok(false) };
        // (without a look at the file itself: what is not due with the latest day possible is not due at all)
        let may = |v: &Seen| self.rules.iter().any(|r| r.on && v.is_for(r) && (r.markers || r.date.is_some() || r.days.or(r.old_days).is_some()) && v.at <= now);
        if !all.iter().any(may) {
            return Ok(true);
        }
        let current = match files.card(&self.bucket, &key) {
            Ok(c) => c.map(|c| Seen { key: c.key, version: c.version, size: c.size as i64, tags: c.tags, at: c.at, gone: false, order: i64::MAX }),
            // (one that can't be read: nobody knows since when the others are old)
            Err(e) if e.code == BAD_VALUE => return Ok(true),
            Err(e) => return Err(e),
        };
        let due: Vec<(usize, String)> = old_ones(&self.rules, &all, current.as_ref(), now).into_iter().map(|(i, r)| (i, r.into())).collect();
        for (i, rule) in due {
            if !self.holds(files)? || watch.now().is_none() {
                return Ok(false);
            }
            let v = &all[i];
            let same = doc(|o| {
                o.date("at", v.at);
                if v.gone { o.bool("gone", true) } else { o.i64("n", v.size) }
            });
            if files.remove_old(&self.bucket, &key, &v.version, &same)? {
                self.count(&rule, What::Versions);
            }
        }
        Ok(true)
    }
    fn uploads(&mut self, files: &mut Files, prefix: &str, watch: &Watch) -> Res<bool> {
        let from = match self.last.take() {
            Some((k, id)) => From::Upload(k, id.try_into().unwrap_or_default()),
            None => From::Key(prefix.into()),
        };
        let all = files.uploads(&self.bucket, &from, BATCH)?;
        for u in &all {
            let key = &u.card.key;
            if !key.starts_with(prefix) {
                self.next_walk();
                return Ok(true);
            }
            let Some(now) = watch.now() else { return Ok(false) };
            let goes = |r: &&Rule| r.on && key.starts_with(&r.prefix) && r.parts_days.and_then(|d| after(u.card.at, d)).is_some_and(|t| t <= now);
            if let Some(rule) = self.rules.iter().find(goes).map(|r| r.id.clone()) {
                if !self.holds(files)? {
                    return Ok(false);
                }
                if files.abort_upload(&self.bucket, key, &u.id)? {
                    self.count(&rule, What::Uploads);
                }
            }
            self.last = Some((key.clone(), u.id.to_vec()));
            if watch.0.elapsed() > STEP {
                return Ok(true);
            }
        }
        // (one that can't be read is not in the list, so only an empty one is the end)
        if all.is_empty() {
            self.next_walk();
        }
        Ok(true)
    }
}
impl Files {
    /// Deletes an old version, or the mark of a deleted file, if its document in `versions` still has these fields and it is not the file
    /// that is there now. False: nothing was done. (A simple one until piece 02 has its own.)
    pub(in super::super) fn remove_old(&mut self, bucket: &str, key: &str, version: &str, old: &[u8]) -> Res<bool> {
        let now = self.card(bucket, key)?;
        if now.as_ref().is_some_and(|c| c.version == version) {
            return Ok(false);
        }
        let fields = doc(|o| {
            iter(old).for_each(|e| o.el(&e));
            match version {
                "" => o.doc("v", &doc(|o| o.raw(ARRAY, b"$in", &V::array([V::null(), V::str("")]).b))),
                v => o.str("v", v),
            }
        });
        let r = self.write(|o| {
            o.str("findAndModify", VERSIONS);
            o.doc("query", &place_if(bucket, key, &fields));
            o.bool("remove", true);
        })?;
        let mut was = removed(&r);
        was.iter_mut().for_each(|w| w.pieces.retain(|p| now.as_ref().is_none_or(|c| !c.pieces.contains(p))));
        self.let_go(was.as_ref());
        Ok(get(&r, b"value").is_some_and(|v| v.t == DOC))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const DAY: i64 = super::super::DAY;
    const T: i64 = 20_000 * DAY;
    fn rule() -> Rule {
        Rule { id: "r".into(), on: true, ..Rule::default() }
    }
    /// Stored at the noon of this day.
    fn on(day: i64, version: &str) -> Seen {
        Seen { key: "a".into(), version: version.into(), at: T + day * DAY + DAY / 2, ..Seen::default() }
    }
    fn mark(day: i64, version: &str) -> Seen {
        Seen { gone: true, ..on(day, version) }
    }
    /// Those that go at the noon of this day.
    fn go(r: &Rule, all: &[Seen], current: Option<&Seen>, day: i64) -> Vec<usize> {
        old_ones(std::slice::from_ref(r), all, current, T + day * DAY + DAY / 2).into_iter().map(|o| o.0).collect()
    }
    #[test]
    fn old_versions() {
        let (now, all) = (on(30, "4"), [on(20, "3"), on(10, "2"), on(0, "1")]);
        let r = Rule { old_days: Some(5), ..rule() };
        // each is old since the next one came
        assert_eq!(go(&r, &all, Some(&now), 31), [1, 2]);
        assert_eq!(go(&r, &all, Some(&now), 16), [2]);
        assert_eq!(go(&r, &all, Some(&now), 35), [1, 2]);
        assert_eq!(go(&r, &all, Some(&now), 36), [0, 1, 2]);
        assert_eq!(go(&Rule { old_kept: Some(1), ..r.clone() }, &all, Some(&now), 99), [1, 2]);
        assert_eq!(go(&Rule { old_kept: Some(3), ..r.clone() }, &all, Some(&now), 99), [0; 0]);
        assert_eq!(go(&Rule { on: false, ..r.clone() }, &all, Some(&now), 99), [0; 0]);
        assert_eq!(go(&Rule { days: Some(1), ..rule() }, &all, Some(&now), 99), [0; 0]);
        // the file itself, seen in both places
        assert_eq!(go(&r, &all, Some(&on(20, "3")), 99), [1, 2]);
        // without a file and a mark, the newest may be one that is being moved
        assert_eq!(go(&r, &all, None, 99), [1, 2]);
    }
    #[test]
    fn marks_of_deleted_files() {
        let (r, m) = (Rule { old_days: Some(5), ..rule() }, Rule { markers: true, ..rule() });
        let all = [mark(20, "2"), on(0, "1")];
        assert_eq!(go(&r, &all, None, 24), [0; 0]);
        assert_eq!(go(&r, &all, None, 26), [1]);
        assert_eq!(go(&m, &all, None, 99), [0; 0]);
        assert_eq!(go(&m, &all[..1], None, 20), [0]);
        assert_eq!(go(&m, &all[..1], Some(&on(30, "3")), 99), [0; 0]);
        assert_eq!(go(&m, &all[1..], None, 99), [0; 0]);
        // the days of files are those of lonely marks too, but not if the rule asks for tags or a size
        let days = Rule { days: Some(5), ..rule() };
        assert_eq!((go(&days, &all[..1], None, 25), go(&days, &all[..1], None, 26)), (vec![], vec![0]));
        assert_eq!(go(&Rule { under: Some(9), ..days }, &all[..1], None, 99), [0; 0]);
        // an old mark goes as an old version does, and doesn't count among those that are kept
        let all = [mark(20, "3"), on(10, "2"), on(0, "1")];
        assert_eq!(go(&Rule { old_kept: Some(1), ..r }, &all, Some(&on(30, "4")), 99), [2]);
    }
    #[test]
    fn nothing_is_walked_through_twice() {
        let r = |p: &str| Rule { prefix: p.into(), days: Some(1), ..rule() };
        let all = [r("b/x"), r("a"), r("b/"), r("ab"), r("c"), Rule { on: false, ..r("") }, Rule { days: None, parts_days: Some(1), ..r("") }];
        assert_eq!(prefixes(&all, What::Files), ["a", "b/", "c"]);
        assert_eq!(prefixes(&all, What::Uploads), [""]);
    }
    #[test]
    fn a_card_that_cannot_be_read_is_not_judged() {
        let good = Card { key: "a".into(), tags: vec![("k".into(), "v".into())], ..Card::default() }.write();
        assert!(Seen::read(&good).is_some());
        for (name, v) in [("g", V::str("k")), ("at", V::i64(0)), ("n", V::str("1")), ("v", V::i32(1)), ("gone", V::i32(1))] {
            let bad = doc(|o| {
                iter(&good).filter(|e| e.key != name.as_bytes()).for_each(|e| o.el(&e));
                o.raw(v.t, name.as_bytes(), &v.b);
            });
            assert!(Seen::read(&bad).is_none(), "{name}");
        }
    }
}

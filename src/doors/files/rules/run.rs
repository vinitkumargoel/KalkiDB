//! Carries the rules of all buckets out, on the primary alone. A run goes through the files that rules are for in the order of the index,
//! in short steps with a rest after each, so that others notice little of it.
//!
//! A step reads many cards at a time and judges them. Before it deletes one, it reads the rules, the card and the clock once more and
//! judges anew, and the delete itself has the condition that the card is still this one. So a file that was replaced, a rule that was
//! changed and a clock that was set meanwhile delete nothing.
use super::super::locks;
use super::super::tend::Times;
use super::super::uploads::From;
use super::super::which::Which;
use super::super::{BUCKETS, Card, DB, Files, Keep, OBJECTS};
use super::{RULES, Rule, after, end_of, of, tags_of};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::files as others;
use crate::types::bson::*;
use crate::types::convert_bin::unhex;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::{Duration, Instant};

/// So many cards are read at a time.
const BATCH: usize = 1000;
/// A step ends when it has judged and deleted for so long. Reading doesn't count: where that alone takes longer, as with large cards on a slow
/// server, a step would judge one of a thousand, forget the others and read them again, and never come to an end.
const STEP: Duration = Duration::from_millis(100);
/// If the clock and the time that has passed differ by more milliseconds, the clock was set.
const SET: i64 = 2000;
/// So many things that went wrong are remembered, to tell each once.
const TOLD: usize = 1000;

/// What rules ask of a card, or of the mark of a deleted file.
#[derive(Debug, Default, Clone, PartialEq)]
struct Seen {
    key: String,
    version: String,
    size: i64,
    tags: Vec<(String, String)>,
    at: i64,
    /// It is the mark of a deleted file.
    gone: bool,
    /// It is locked now, so no rule deletes it (locks.rs, which has the last word).
    locked: bool,
}
impl Seen {
    /// None: something of it can't be read, so nobody knows what the rules say of it.
    fn read(d: &[u8]) -> Option<Seen> {
        Some(Seen {
            key: opt_str(d, "k")?.into(),
            version: String::new(),
            size: get(d, b"n")?.as_i64()?,
            tags: get(d, b"g").map_or(Some(vec![]), |g| tags_of(&g))?,
            at: get(d, b"at").filter(|a| a.t == DATE)?.millis(),
            gone: false,
            locked: false,
        })
    }
    fn is_for(&self, r: &Rule) -> bool {
        if self.gone { r.for_all() && self.key.starts_with(&r.prefix) } else { r.fits(&self.key, self.size, &self.tags) }
    }
}
/// Which of the versions of a key go now, by their places in the list, and by which rules. `all`: every one of them, the newest first,
/// which is the file that is there now, or the mark that says that there is none.
fn old_ones<'r>(rules: &'r [Rule], all: &[Seen], clock: i64) -> Vec<(usize, &'r str)> {
    let is_due = |t: Option<i64>| t.is_some_and(|t| t <= clock);
    let mut o = vec![];
    // a mark without any other version is of no use to anybody
    if all.len() == 1 && all[0].gone {
        let r = rules.iter().find(|r| r.on && all[0].is_for(r) && (r.markers || is_due(r.end_of(all[0].at))));
        o.extend(r.map(|r| (0, &r.id[..])));
    }
    let mut newer = 0;
    for (i, pair) in all.windows(2).enumerate() {
        // (it is old since the next one came. But the time of that can be earlier than its own, as uploads overlap)
        let (v, since) = (&pair[1], pair[0].at.max(pair[1].at));
        let goes = |r: &&Rule| r.on && !v.locked && v.is_for(r) && r.old_days.is_some_and(|d| is_due(after(since, d))) && newer >= r.old_kept.unwrap_or(0);
        if let Some(r) = rules.iter().find(goes) {
            o.push((i + 1, &r.id[..]));
        }
        newer += !v.gone as i64;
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
    /// (a new one with the same name has other rules, or none)
    which: Which,
    /// Its rules as they stand in its document, to see whether they are still the same.
    text: Vec<u8>,
    rules: Vec<Rule>,
    /// What is still to walk through, and where the first of it goes on: after this key, and for versions this version.
    left: VecDeque<(What, String)>,
    last: Option<(String, String)>,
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
        let versions = Keep::of(d) != Keep::Never;
        let walks = [What::Files, What::Versions, What::Uploads].into_iter().filter(|w| versions || *w != What::Versions);
        let left: VecDeque<_> = walks.flat_map(|w| prefixes(&rules, w).into_iter().map(move |p| (w, p))).collect();
        Ok((!left.is_empty()).then(|| Job { bucket: bucket.into(), which: Which::of(d), text: text_of(d), rules, left, last: None, held: vec![], done: BTreeMap::new() }))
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
        // (small steps ahead end up as far as a large one)
        let ahead = now_ms() - locks::now();
        if ahead > super::DAY {
            self.clock_was_set(ahead);
            return None;
        }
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
            files.mean(&job.bucket, &job.which);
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
/// The condition that it has these tags, if that matters.
fn tags(o: &mut Vec<u8>, tags: &[(String, String)], asked: bool) {
    if !asked {
        return;
    }
    // (as they stand in a card)
    let card = Card { tags: tags.to_vec(), ..Card::default() }.write();
    match get(&card, b"g") {
        Some(g) => o.doc("g", &doc(|o| o.raw(ARRAY, b"$eq", g.v))),
        None => o.doc("g", &doc(|o| o.raw(ARRAY, b"$in", &V::array([V::null(), V::array([])]).b))),
    }
}
/// What tells one card from another that has come in its place, or from the same with other tags.
fn same(c: &Card) -> Vec<u8> {
    let card = c.write();
    doc(|o| {
        iter(&card).filter(|e| matches!(e.key, b"n" | b"e" | b"at")).for_each(|e| o.el(&e));
        tags(o, &c.tags, true);
        if c.size > 0 {
            c.put_content(o);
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
        let start = Instant::now();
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
            self.last = Some((key.into(), String::new()));
            // (many deletes take longer than a step should: the rest is read once more)
            if start.elapsed() > STEP {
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
        let r = files.versions(&self.bucket, prefix, from.as_ref().map(|(k, v)| (&k[..], &v[..])), BATCH)?;
        let start = Instant::now();
        // (all versions of a key have to be known before one is judged, and there may be more than are read at a time)
        for v in r.all {
            let last = self.held.last().map(|h| h.key.clone()).filter(|k| *k != v.card.key);
            if let Some(last) = last {
                if !self.key(files, watch)? {
                    return Ok(false);
                }
                if start.elapsed() > STEP {
                    self.last = Some((last, String::new()));
                    return Ok(true);
                }
            }
            // (the first of a key is its newest, or some are missing)
            if v.latest || !self.held.is_empty() {
                let c = v.card;
                self.held.push(Seen { key: c.key, version: c.version, size: c.size as i64, tags: vec![], at: c.at, gone: c.gone, locked: c.lock.is_on() });
            }
        }
        self.last = r.next;
        if self.last.is_none() {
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
        let Some(now) = watch.now() else { return Ok(false) };
        // Lists show no tags. So it is asked first what would go if all had the right ones
        let any: Vec<Rule> = self.rules.iter().map(|r| Rule { tags: vec![], ..r.clone() }).collect();
        if old_ones(&any, &all, now).is_empty() {
            return Ok(true);
        }
        if self.rules.iter().any(|r| !r.tags.is_empty()) {
            for v in all.iter_mut().skip(1).filter(|v| !v.gone) {
                let Some(c) = files.version(&self.bucket, &v.key, &v.version)? else { return Ok(true) };
                v.tags = c.tags;
            }
        }
        let due: Vec<(usize, String)> = old_ones(&self.rules, &all, now).into_iter().map(|(i, r)| (i, r.into())).collect();
        for (i, rule) in due {
            if !self.holds(files)? || watch.now().is_none() {
                return Ok(false);
            }
            let v = &all[i];
            let same = doc(|o| {
                o.date("at", v.at);
                o.i64("n", v.size);
                tags(o, &v.tags, self.rules.iter().any(|r| !r.tags.is_empty()));
            });
            if files.remove_old(&self.bucket, &v.key, &v.version, &same)? {
                self.count(&rule, What::Versions);
            }
        }
        Ok(true)
    }
    fn uploads(&mut self, files: &mut Files, prefix: &str, watch: &Watch) -> Res<bool> {
        let from = match self.last.take() {
            Some((k, id)) => {
                let mut i = [0; 12];
                unhex(id.as_bytes(), &mut i).map_err(|_| fault(BAD_VALUE, "an upload has no id"))?;
                From::Upload(k, i)
            }
            None => From::Key(prefix.into()),
        };
        let all = files.uploads(&self.bucket, &from, BATCH)?;
        let start = Instant::now();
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
            self.last = Some((key.clone(), hex(&u.id)));
            if start.elapsed() > STEP {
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
    fn go(r: &Rule, all: &[Seen], day: i64) -> Vec<usize> {
        old_ones(std::slice::from_ref(r), all, T + day * DAY + DAY / 2).into_iter().map(|o| o.0).collect()
    }
    #[test]
    fn old_versions() {
        let all = [on(30, "4"), on(20, "3"), on(10, "2"), on(0, "1")];
        let r = Rule { old_days: Some(5), ..rule() };
        // each is old since the next one came
        assert_eq!(go(&r, &all, 15), [0; 0]);
        assert_eq!(go(&r, &all, 16), [3]);
        assert_eq!(go(&r, &all, 35), [2, 3]);
        assert_eq!(go(&r, &all, 36), [1, 2, 3]);
        assert_eq!(go(&Rule { old_kept: Some(1), ..r.clone() }, &all, 99), [2, 3]);
        assert_eq!(go(&Rule { old_kept: Some(3), ..r.clone() }, &all, 99), [0; 0]);
        assert_eq!(go(&Rule { on: false, ..r.clone() }, &all, 99), [0; 0]);
        // a locked one stays, and is one of those that are kept
        let locked = [on(30, "4"), Seen { locked: true, ..on(20, "3") }, on(10, "2"), on(0, "1")];
        assert_eq!((go(&r, &locked, 99), go(&Rule { old_kept: Some(2), ..r.clone() }, &locked, 99)), (vec![2, 3], vec![3]));
        assert_eq!(go(&Rule { days: Some(1), ..rule() }, &all, 99), [0; 0]);
        // a newer one whose upload began earlier
        assert_eq!((go(&r, &[on(0, "2"), on(10, "1")], 15), go(&r, &[on(0, "2"), on(10, "1")], 16)), (vec![], vec![1]));
    }
    #[test]
    fn marks_of_deleted_files() {
        let (r, m) = (Rule { old_days: Some(5), ..rule() }, Rule { markers: true, ..rule() });
        let all = [mark(20, "2"), on(0, "1")];
        assert_eq!(go(&r, &all, 25), [0; 0]);
        assert_eq!(go(&r, &all, 26), [1]);
        assert_eq!(go(&m, &all, 99), [0; 0]);
        assert_eq!(go(&m, &all[..1], 20), [0]);
        assert_eq!(go(&m, &[on(30, "3"), mark(20, "2")], 99), [0; 0]);
        assert_eq!(go(&m, &all[1..], 99), [0; 0]);
        // the days of files are those of lonely marks too, but not if the rule asks for tags or a size
        let days = Rule { days: Some(5), ..rule() };
        assert_eq!((go(&days, &all[..1], 25), go(&days, &all[..1], 26)), (vec![], vec![0]));
        assert_eq!(go(&Rule { under: Some(9), ..days }, &all[..1], 99), [0; 0]);
        // an old mark goes as an old version does, and doesn't count among those that are kept
        let all = [on(30, "4"), mark(20, "3"), on(10, "2"), on(0, "1")];
        assert_eq!(go(&r, &all, 99), [1, 2, 3]);
        assert_eq!(go(&Rule { old_kept: Some(1), ..r }, &all, 99), [3]);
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
        for (name, v) in [("g", V::str("k")), ("at", V::i64(0)), ("n", V::str("1"))] {
            let bad = doc(|o| {
                iter(&good).filter(|e| e.key != name.as_bytes()).for_each(|e| o.el(&e));
                o.raw(v.t, name.as_bytes(), &v.b);
            });
            assert!(Seen::read(&bad).is_none(), "{name}");
        }
    }
}

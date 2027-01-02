//! Sees to it that somebody works wherever marks wait: one thread that has copiers at work, and what is known of each place.
//!
//! When the other side can't be reached, all of its files wait, and one of them is tried now and then until it works again. When it
//! refuses a single file, only that one waits.
use super::remote::{Remote, Wrong, left_open};
use super::settings::{CHANGES, Target, everywhere, forget_secrets};
use super::sync::{Did, Sync};
use super::{COPIES, NEWS, SINCE, STATE, events, mark, term, whole};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::files::Files;
use crate::doors::keys::Changing;
use crate::doors::web_server::lock;
use crate::storage::gate;
use crate::types::bson::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Copiers at work at a time, for one place and for all.
const COPIERS: usize = 8;
const MOST_COPIERS: usize = 32;
/// The first one of a place doesn't wait for those of others to end, up to so many more.
const FIRST: usize = 256;
/// Marks that are read at a time.
const PAGE: i32 = 200;
/// The longest pause when the other side is away, and for a file that is refused, in seconds.
const AWAY: u64 = 60;
const REFUSED: u64 = 900;
/// If so many files were refused one after the other, the place as a whole is in trouble.
const IN_A_ROW: u32 = 20;
/// Refused files that are remembered. If there are more, no others are tried until some of them work.
const MOST_HURT: usize = 50_000;
/// When a request may still be under way that nobody waits for any more, the file is looked at again after so many seconds each time, before
/// its mark goes. They count from when the other side is there again.
const AGAIN: [u64; 4] = [1, 3, 8, 20];
/// The settings are read anew after this time, for buckets that were deleted.
const LOOK: Duration = Duration::from_secs(30);

/// What is known of a place, on the primary and in memory only.
pub(super) struct Lane {
    pub(super) term: i64,
    pub(super) bucket: String,
    pub(super) to: Target,
    pub(super) there: Result<Remote, String>,
    /// Its settings were changed, or it is gone: another lane has taken its place.
    pub(super) over: AtomicBool,
    /// Marks that were there with this number or a smaller one when this term began: somebody else may have begun to copy their files.
    from: i64,
    known: Mutex<Known>,
}
#[derive(Default)]
struct Known {
    /// Marks up to this number have been read, and those of them that nobody has worked on yet.
    after: i64,
    queue: VecDeque<String>,
    /// Files that are being copied: how many bytes are over, and of how many.
    busy: HashMap<String, (u64, u64)>,
    hurt: HashMap<String, Hurt>,
    /// Files that an older request may still change at the other side: how often they were right since, and when to look at them next.
    /// None: when they are right again.
    doubts: HashMap<String, (usize, Option<Instant>)>,
    copiers: usize,
    comparing: bool,
    /// All files have been compared, or nobody wants that.
    compared: bool,
    down: Option<Down>,
    /// Refusals in a row.
    row: u32,
    shared: Counts,
    /// There may be marks that nobody has read.
    news: bool,
}
/// These go on when the settings are changed.
#[derive(Default, Clone)]
struct Counts {
    last: Option<i64>,
    files: i64,
    deleted: i64,
    bytes: i64,
}
struct Hurt {
    tries: u32,
    due: Instant,
    /// None: it only waits.
    why: Option<String>,
}
struct Down {
    since: i64,
    tries: u32,
    due: Instant,
    why: String,
}
static LANES: LazyLock<Mutex<HashMap<String, Arc<Lane>>>> = LazyLock::new(Mutex::default);
static WORKING: AtomicUsize = AtomicUsize::new(0);

/// The pause after so many failures.
fn pause(tries: u32, most: u64) -> Duration {
    Duration::from_secs((1 << tries.saturating_sub(1).min(20)).min(most))
}

pub(super) fn start(srv: &Arc<Server>) {
    let srv = srv.clone();
    if let Err(e) = std::thread::Builder::new().name("bucket copies".into()).stack_size(4 << 20).spawn(move || Keeper::new(srv).run()) {
        say('W', "STORAGE", &format!("no files will be copied to other servers before a restart: {e}"));
    }
}
struct Keeper {
    srv: Arc<Server>,
    files: Files,
    /// When the settings were read last, and in which term.
    looked: Option<(i64, Instant)>,
    /// After an error it waits until then.
    rest: Instant,
    told: String,
}
impl Keeper {
    fn new(srv: Arc<Server>) -> Keeper {
        Keeper { files: Files::lasting(&srv), srv, looked: None, rest: Instant::now(), told: String::new() }
    }
    fn run(&mut self) {
        while !self.srv.quit.load(Acquire) {
            let next = lock(&LANES).values().filter_map(|l| l.due()).min();
            let wait = next.map_or(Duration::from_secs(1), |t| t.saturating_duration_since(Instant::now())).clamp(Duration::from_millis(5), Duration::from_secs(1));
            {
                let s = lock(&STATE);
                if s.news.is_empty() && !s.changed {
                    drop(NEWS.wait_timeout(s, wait).unwrap_or_else(PoisonError::into_inner));
                }
            }
            // (while somebody copies the data directory, it rests)
            if gate::shut() || self.rest > Instant::now() {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            if let Err(e) = self.look() {
                self.rest = Instant::now() + Duration::from_secs(1);
                if self.told != e.msg && !self.srv.quit.load(Acquire) && term(&self.srv).is_some() {
                    say('W', "STORAGE", &format!("copying files to other servers: {}. It is tried again", e.msg));
                    self.told = e.msg;
                }
            }
        }
        lock(&LANES).drain().for_each(|(_, l)| l.over.store(true, Release));
    }
    fn look(&mut self) -> Res<()> {
        let Some(now) = term(&self.srv) else {
            // whoever is primary now finds the marks in the collection
            if self.looked.take().is_some() {
                lock(&LANES).drain().for_each(|(_, l)| l.over.store(true, Release));
            }
            let mut s = lock(&STATE);
            (s.term, s.changed) = (None, false);
            s.news.clear();
            s.late.clear();
            return Ok(());
        };
        let late: Vec<_> = lock(&STATE).late.iter().take(1000).cloned().collect();
        if !late.is_empty() {
            mark(&mut self.files, &late, true)?;
            let mut s = lock(&STATE);
            late.iter().for_each(|m| _ = s.late.remove(m));
        }
        let changed = std::mem::take(&mut lock(&STATE).changed);
        if changed || self.looked.is_none_or(|(t, at)| t != now || at.elapsed() > LOOK) {
            if let Err(e) = self.read(now) {
                lock(&STATE).changed |= changed;
                return Err(e);
            }
            self.looked = Some((now, Instant::now()));
        }
        self.told.clear();
        let news = std::mem::take(&mut lock(&STATE).news);
        for (id, l) in lock(&LANES).iter() {
            if news.contains(id) {
                lock(&l.known).news = true;
            }
            if l.due().is_some_and(|t| t <= Instant::now()) {
                begin(&self.srv, l);
            }
        }
        Ok(())
    }
    /// Reads the settings: which places there are.
    fn read(&mut self, now: i64) -> Res<()> {
        let all = everywhere(&mut self.files)?;
        let ids: HashSet<String> = all.iter().map(|(_, t)| t.id.clone()).collect();
        let first = self.looked.is_none_or(|(t, _)| t != now);
        let newest = lock(&STATE).settled(&mut self.files)?;
        let mut lanes = lock(&LANES);
        let gone: Vec<String> = lanes.keys().filter(|id| !ids.contains(*id)).cloned().collect();
        for (bucket, to) in all {
            let was = lanes.get(&to.id);
            if was.is_some_and(|l| l.to == to && l.bucket == bucket && l.term == now && !l.over.load(Acquire)) {
                continue;
            }
            let mut known = Known { news: true, after: i64::MIN, ..Known::default() };
            let mut from = newest;
            if let Some(l) = was {
                l.over.store(true, Release);
                let k = lock(&l.known);
                known.shared = k.shared.clone();
                if l.term == now {
                    from = l.from;
                    known.doubts = k.busy.keys().chain(k.doubts.keys()).map(|key| (key.clone(), (0, None))).collect();
                }
            }
            let there = to.remote(&self.srv);
            let id = to.id.clone();
            lanes.insert(id, Arc::new(Lane { term: now, bucket, there, to, over: AtomicBool::new(false), from, known: Mutex::new(known) }));
        }
        gone.iter().filter_map(|id| lanes.remove(id)).for_each(|l| l.over.store(true, Release));
        drop(lanes);
        if first || !gone.is_empty() {
            self.clear()?;
        }
        Ok(())
    }
    /// Forgets the marks and the secrets of places that are not there any more.
    fn clear(&mut self) -> Res<()> {
        // (nobody adds one meanwhile: its secret is there before it is)
        let _alone = Changing::begin(CHANGES)?;
        let ids: Vec<String> = everywhere(&mut self.files)?.into_iter().map(|(_, t)| t.id).collect();
        forget_secrets(&self.srv, &ids)?;
        if self.srv.db.coll(&format!("{}.{COPIES}", crate::doors::files::DB))?.is_none() {
            return Ok(());
        }
        let none_of = |o: &mut Vec<u8>, all: Vec<String>| o.raw(ARRAY, b"$nin", &V::array(all.iter().map(|s| V::str(s))).b);
        let q = doc(|o| {
            let of_marks = doc(|o| {
                o.doc(
                    "t",
                    &doc(|o| {
                        o.bool("$exists", true);
                        none_of(o, ids.clone());
                    }),
                )
            });
            let of_wholes = doc(|o| {
                o.doc("t", &doc(|o| o.bool("$exists", false)));
                o.doc("_id", &doc(|o| none_of(o, ids.iter().map(|i| whole::name(i)).collect())));
            });
            o.raw(ARRAY, b"$or", &V::array([V::own(DOC, of_marks), V::own(DOC, of_wholes)]).b);
        });
        let one = doc(|o| {
            o.doc("q", &q);
            o.i32("limit", 0);
        });
        events::write(&mut self.files, |o| {
            o.str("delete", COPIES);
            o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
        })?;
        Ok(())
    }
}

impl Lane {
    /// May whoever works for it go on?
    pub(super) fn goes_on(&self, srv: &Server) -> bool {
        !gate::shut() && self.is_ours(srv)
    }
    /// Is it still this lane that copies there?
    fn is_ours(&self, srv: &Server) -> bool {
        !self.over.load(Acquire) && !srv.quit.load(Acquire) && term(srv) == Some(self.term)
    }
    /// A file is right at the other side. May its mark go? Not while a request can be under way that says something else.
    fn settled(&self, key: &str, mark: &[u8]) -> bool {
        let mut k = lock(&self.known);
        if left_open() {
            k.doubts.insert(key.into(), (0, None));
        } else if opt_int(mark, SINCE, i64::MIN) <= self.from {
            k.doubts.entry(key.into()).or_default();
        }
        let Some((times, due)) = k.doubts.get_mut(key) else { return true };
        if *times < AGAIN.len() && due.is_none_or(|t| t <= Instant::now()) {
            *times += usize::from(due.is_some());
            *due = AGAIN.get(*times).map(|s| Instant::now() + Duration::from_secs(*s));
        }
        *times >= AGAIN.len()
    }
    /// When a copier has something to do. None: not before something new comes.
    fn due(&self) -> Option<Instant> {
        if !self.to.is_on() {
            return None;
        }
        let k = lock(&self.known);
        if k.copiers >= COPIERS || k.down.is_some() && k.copiers > 0 {
            return None;
        }
        if let Some(d) = &k.down {
            return Some(d.due);
        }
        if k.news || !k.compared && !k.comparing || !k.queue.is_empty() && k.copiers == 0 {
            return Some(Instant::now());
        }
        k.hurt.values().map(|h| h.due).min()
    }
    /// Is the other side there, as far as is known? For whoever compares all files.
    pub(super) fn is_down(&self) -> bool {
        lock(&self.known).down.is_some()
    }
    /// The next file. None: there is nothing to do now.
    fn next(&self, files: &mut Files) -> Res<Option<(String, u32)>> {
        let mut k = lock(&self.known);
        let now = Instant::now();
        // (one is enough to find out whether it is there again)
        if k.down.as_ref().is_some_and(|d| d.due > now) || k.down.is_some() && !k.busy.is_empty() {
            return Ok(None);
        }
        let due = k.hurt.iter().filter(|(key, h)| h.due <= now && !k.busy.contains_key(*key)).min_by_key(|(_, h)| h.due).map(|(key, _)| key.clone());
        if let Some(key) = due {
            let tries = k.hurt.remove(&key).map_or(0, |h| h.tries);
            k.busy.insert(key.clone(), (0, 0));
            return Ok(Some((key, tries)));
        }
        loop {
            while let Some(key) = k.queue.pop_front() {
                if k.busy.contains_key(&key) {
                    // whoever has it may have looked before this change
                    k.hurt.entry(key).or_insert(Hurt { tries: 0, due: now + Duration::from_millis(100), why: None });
                    continue;
                }
                let tries = k.hurt.remove(&key).map_or(0, |h| h.tries);
                k.busy.insert(key.clone(), (0, 0));
                return Ok(Some((key, tries)));
            }
            if k.hurt.len() >= MOST_HURT {
                return Ok(None);
            }
            k.news = false;
            let below = match lock(&STATE).settled(files) {
                Ok(n) => n,
                Err(e) => {
                    k.news = true;
                    return Err(e);
                }
            };
            let r = files.ask(|o| {
                o.str("find", COPIES);
                let range = doc(|o| {
                    o.i64("$gt", k.after);
                    o.i64("$lt", below);
                });
                let filter = doc(|o| {
                    o.str("t", &self.to.id);
                    o.doc("n", &range);
                });
                o.doc("filter", &filter);
                o.doc(
                    "sort",
                    &doc(|o| {
                        o.i32("t", 1);
                        o.i32("n", 1);
                    }),
                );
                o.i32("limit", PAGE);
                o.i32("batchSize", PAGE);
                o.bool("singleBatch", true);
            });
            let r = match r {
                Ok(r) => r,
                Err(e) => {
                    k.news = true;
                    return Err(e);
                }
            };
            for d in get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()) {
                k.after = opt_int(d.v, "n", k.after);
                k.queue.push_back(opt_str(d.v, "k").unwrap_or("").into());
            }
            if k.queue.is_empty() {
                return Ok(None);
            }
        }
    }
    /// Notes what became of a file.
    fn done(&self, key: &str, tries: u32, r: Result<Did, Wrong>) {
        let at = &self.to.url;
        let mut news = None;
        let mut k = lock(&self.known);
        k.busy.remove(key);
        if left_open() || r.is_err() && k.doubts.contains_key(key) {
            k.doubts.insert(key.into(), (0, None));
        }
        match r {
            Ok(did) => {
                k.row = 0;
                match k.doubts.get(key) {
                    Some((times, due)) if *times < AGAIN.len() && did != Did::Gone => {
                        let due = due.unwrap_or_else(Instant::now);
                        k.hurt.insert(key.into(), Hurt { tries: 0, due, why: None });
                    }
                    _ => _ = k.doubts.remove(key),
                }
                match did {
                    Did::Sent(n) => (k.shared.files, k.shared.bytes) = (k.shared.files + 1, k.shared.bytes + n as i64),
                    Did::Deleted => k.shared.deleted += 1,
                    Did::Nothing | Did::Gone => {}
                }
                k.shared.last = Some(now_ms());
                if k.down.take().is_some() {
                    // (those that were refused only because of that need not wait)
                    let now = Instant::now();
                    k.hurt.values_mut().for_each(|h| h.due = now);
                    k.news = true;
                    news = Some(('I', format!("files of the bucket {} are copied to {at} again", self.bucket)));
                }
            }
            Err(Wrong::Later) => _ = k.hurt.insert(key.into(), Hurt { tries, due: Instant::now() + Duration::from_millis(500), why: None }),
            Err(Wrong::File(why)) => {
                k.row += 1;
                let (tries, row) = (tries + 1, k.row);
                if tries == 1 && row == 1 {
                    news = Some(('W', format!("a file of the bucket {} could not be copied to {at}: {why} It is tried again", self.bucket)));
                }
                k.hurt.insert(key.into(), Hurt { tries, due: Instant::now() + pause(tries, REFUSED), why: Some(why.clone()) });
                if row >= IN_A_ROW {
                    k.fail(why);
                }
            }
            Err(Wrong::Down(why)) => {
                // (it goes first when the other side is there again)
                k.queue.push_front(key.into());
                if k.fail(why.clone()) {
                    news = Some(('W', format!("files of the bucket {} can't be copied to {at}: {why} What changes meanwhile is copied later", self.bucket)));
                }
            }
        }
        drop(k);
        if let Some((how, n)) = news {
            say(how, "STORAGE", &n);
        }
    }
    /// Whoever compares all files has found that the other side is away.
    pub(super) fn failed(&self, why: String) {
        lock(&self.known).fail(why);
    }
}
impl Known {
    /// True: that is new.
    fn fail(&mut self, why: String) -> bool {
        let now = Instant::now();
        match &mut self.down {
            // (others who were at work have found out the same)
            Some(d) if d.due > now => {
                d.why = why;
                false
            }
            Some(d) => {
                d.tries += 1;
                (d.due, d.why) = (now + pause(d.tries, AWAY), why);
                false
            }
            None => {
                self.down = Some(Down { since: now_ms(), tries: 1, due: now + pause(1, AWAY), why });
                true
            }
        }
    }
}

/// Has one more copier at work, and somebody who compares all files if that is to be done.
fn begin(srv: &Arc<Server>, l: &Arc<Lane>) {
    let there = match &l.there {
        Ok(_) => true,
        Err(why) => {
            let mut k = lock(&l.known);
            if k.down.is_none() {
                say('W', "STORAGE", &format!("files of the bucket {} can't be copied to {}: {why}", l.bucket, l.to.url));
            }
            k.news = false;
            k.fail(why.clone());
            false
        }
    };
    if !there {
        return;
    }
    let compare = {
        let mut k = lock(&l.known);
        !k.compared && !std::mem::replace(&mut k.comparing, true)
    };
    if compare {
        let (srv, l) = (srv.clone(), l.clone());
        let back = l.clone();
        let run = move || {
            let _end = End(&l, |k| k.comparing = false);
            if whole::run(&srv, &l) {
                lock(&l.known).compared = true;
            }
        };
        if std::thread::Builder::new().name("bucket compare".into()).stack_size(4 << 20).spawn(run).is_err() {
            lock(&back.known).comparing = false;
        }
    }
    let most = if lock(&l.known).copiers == 0 { MOST_COPIERS + FIRST } else { MOST_COPIERS };
    if WORKING.fetch_add(1, AcqRel) >= most {
        WORKING.fetch_sub(1, AcqRel);
        return;
    }
    lock(&l.known).copiers += 1;
    let (srv, lane) = (srv.clone(), l.clone());
    let run = move || {
        let _end = End(&lane, |k| k.copiers -= 1);
        let _one = Working;
        copy(&srv, &lane);
    };
    if std::thread::Builder::new().name("bucket copier".into()).stack_size(4 << 20).spawn(run).is_err() {
        WORKING.fetch_sub(1, AcqRel);
        lock(&l.known).copiers -= 1;
    }
}
/// Whatever happens, the lane knows that somebody has ended.
struct End<'a>(&'a Lane, fn(&mut Known));
impl Drop for End<'_> {
    fn drop(&mut self) {
        self.1(&mut lock(&self.0.known));
        NEWS.notify_one();
    }
}
struct Working;
impl Drop for Working {
    fn drop(&mut self) {
        WORKING.fetch_sub(1, AcqRel);
    }
}
fn copy(srv: &Arc<Server>, l: &Arc<Lane>) {
    let (Ok(there), mut files) = (&l.there, Files::lasting(srv)) else { return };
    while l.goes_on(srv) {
        let (key, tries) = match l.next(&mut files) {
            Ok(Some(n)) => n,
            Ok(None) => return,
            Err(_) => return std::thread::sleep(Duration::from_secs(1)),
        };
        // (one more, for as long as there is more to do than hands)
        let more = {
            let k = lock(&l.known);
            !k.queue.is_empty() && k.copiers < COPIERS && k.down.is_none()
        };
        if more {
            begin(srv, l);
        }
        // whatever happens, it doesn't stay busy
        struct Busy<'a>(&'a Lane, &'a str, u32, Option<Result<Did, Wrong>>);
        impl Drop for Busy<'_> {
            fn drop(&mut self) {
                let r = self.3.take().unwrap_or_else(|| Err(Wrong::File("It could not be copied: this server's log says why.".into())));
                self.0.done(self.1, self.2, r);
            }
        }
        let mut busy = Busy(l, &key, tries, None);
        let progress = |n: u64, of: u64| {
            if let Some(b) = lock(&l.known).busy.get_mut(&key) {
                *b = (n, of);
            }
        };
        busy.3 = Some(Sync { files: &mut files, to: &l.to, there, bucket: &l.bucket, key: &key, goes_on: &|| l.goes_on(srv), ours: &|| l.is_ours(srv), settled: &|mark| l.settled(&key, mark), freed: false, progress: &progress }.run());
    }
}

// ---- for others ----

/// This place is tried at once.
pub(super) fn renew(id: &str) {
    if let Some(l) = lock(&LANES).get(id) {
        l.over.store(true, Release);
    }
    lock(&STATE).changed = true;
    NEWS.notify_all();
}
/// Was this file refused there?
pub(super) fn fails(id: &str, key: &str) -> bool {
    let l = lock(&LANES).get(id).cloned();
    l.is_some_and(|l| lock(&l.known).hurt.get(key).is_some_and(|h| h.why.is_some()))
}
/// How many files wait for a place.
pub(super) fn waiting(files: &mut Files, id: &str) -> Res<i64> {
    let r = files.ask(|o| {
        o.str("count", COPIES);
        o.doc("query", &doc(|o| o.str("t", id)));
    })?;
    Ok(opt_int(&r, "n", 0))
}
/// So many files are shown by name.
const SHOWN: usize = 20;
/// Writes what is known of a place.
pub(super) fn about(id: &str, o: &mut Vec<u8>) {
    let Some(l) = lock(&LANES).get(id).cloned() else { return };
    let k = lock(&l.known);
    o.i64("sent", k.shared.files);
    o.i64("deleted", k.shared.deleted);
    o.i64("bytes", k.shared.bytes);
    if let Some(t) = k.shared.last {
        o.date("last", t);
    }
    if let Some(d) = &k.down {
        o.doc(
            "failing",
            &doc(|o| {
                o.date("since", d.since);
                o.str("why", &d.why);
            }),
        );
    }
    let mut refused: Vec<_> = k.hurt.iter().filter_map(|(key, h)| Some((key, h.why.as_ref()?))).collect();
    o.i64("refused", refused.len() as i64);
    refused.sort();
    let named = refused.iter().take(SHOWN).map(|(key, why)| {
        V::own(
            DOC,
            doc(|o| {
                o.str("key", key);
                o.str("why", why);
            }),
        )
    });
    o.raw(ARRAY, b"files", &V::array(named).b);
    let mut now: Vec<_> = k.busy.iter().filter(|(_, b)| b.1 > 0).collect();
    now.sort();
    let named = now.iter().map(|(key, b)| {
        V::own(
            DOC,
            doc(|o| {
                o.str("key", key);
                o.i64("sent", b.0 as i64);
                o.i64("bytes", b.1 as i64);
            }),
        )
    });
    o.raw(ARRAY, b"now", &V::array(named).b);
}
#[cfg(test)]
mod tests {
    use super::*;
    fn lane() -> Lane {
        Lane { term: 0, bucket: "b".into(), to: Target::default(), there: Err(String::new()), over: AtomicBool::new(false), from: 0, known: Mutex::default() }
    }
    #[test]
    fn who_is_away_is_tried_less_and_less() {
        assert_eq!([1, 2, 5, 7, 90].map(|n| pause(n, AWAY).as_secs()), [1, 2, 16, 60, 60]);
        let l = lane();
        l.done("a", 0, Err(Wrong::Down("x".into())));
        // others who find out the same at the same time don't make the pause longer
        l.done("b", 0, Err(Wrong::Down("y".into())));
        assert!(l.is_down() && lock(&l.known).down.as_ref().unwrap().tries == 1 && lock(&l.known).queue.len() == 2);
        l.done("a", 0, Ok(Did::Sent(5)));
        let k = lock(&l.known);
        assert!(k.down.is_none() && k.news && (k.shared.files, k.shared.bytes) == (1, 5));
    }
    #[test]
    fn a_refused_file_does_not_hold_up_others() {
        let l = lane();
        for i in 1..IN_A_ROW {
            l.done(&i.to_string(), 0, Err(Wrong::File("no".into())));
        }
        assert!(!l.is_down());
        l.done("x", 0, Err(Wrong::File("no".into())));
        assert!(l.is_down());
    }
}

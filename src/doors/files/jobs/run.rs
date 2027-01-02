//! Carries jobs out, on the primary alone. Each has a thread of its own and some helpers. It takes some files at a time, and writes down how
//! far it is when they are done. So after a crash it does a few once more, which changes nothing: what is copied is copied again, and what
//! has expired is not there any more.
//!
//! All that changes something goes through Files, as it does for anyone else. A file that can't be done is counted and named, with the
//! reason, and the job goes on.
use super::super::list::Start;
use super::super::tend::hurries;
use super::super::{Card, Copied, Files};
use super::{FAILED, JOBS, Job, KEPT, MOST_NAMED, State, all, find, forget, in_states, set};
use crate::base::clock::{careful, now_ms};
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::s3::allow::{Act, Need, need};
use crate::doors::s3::unescape;
use crate::doors::web_server::lock;
use crate::replication::files as others;
use crate::storage::gate;
use crate::types::bson::*;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::atomic::{AtomicBool, Ordering::*};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

/// So many jobs run at a time, and so many files of each.
const JOBS_AT_ONCE: usize = 4;
/// Of one key or user: a place is left for somebody else.
const JOBS_EACH: usize = 3;
const FILES_AT_ONCE: usize = 4;
/// So many files are done before it is written down how far a job is.
const BATCH: usize = 64;
/// So many cards are read at a time to count them.
const COUNTED: usize = 1000;
/// If so many files could not be done, and that is more than half of all, the job ends: something is wrong with all of them.
const TOO_MANY: i64 = 1000;
/// The longest line of a list: a key of 1024 bytes, each written as %XX, and what stands beside it.
const LINE: u64 = 8 << 10;

/// A job that runs here.
#[derive(Default)]
struct Live {
    owner: String,
    stop: AtomicBool,
    counts: Mutex<Option<super::Counts>>,
}
static LIVE: LazyLock<Mutex<HashMap<String, Arc<Live>>>> = LazyLock::new(Mutex::default);
static THREAD: Mutex<Option<std::thread::Thread>> = Mutex::new(None);
static NOW: AtomicBool = AtomicBool::new(false);

pub(super) fn wake() {
    NOW.store(true, Release);
    lock(&THREAD).iter().for_each(|t| t.unpark());
}
pub(super) fn stop(id: &str) {
    lock(&LIVE).get(id).iter().for_each(|l| l.stop.store(true, Release));
}
/// The same job as it is just now: what is kept of it is a little older.
pub(super) fn live(mut job: Job) -> Job {
    if job.state == State::Runs
        && let Some(c) = lock(&LIVE).get(&job.id).and_then(|l| *lock(&l.counts))
    {
        job.counts = c;
    }
    job
}
/// Begins with it. A server without jobs looks for some once in half a minute.
pub fn start(srv: &Arc<Server>) {
    let srv = srv.clone();
    match std::thread::Builder::new().name("files-jobs".into()).stack_size(4 << 20).spawn(move || look_for_jobs(&srv)) {
        Ok(t) => *lock(&THREAD) = Some(t.thread().clone()),
        Err(e) => say('W', "STORAGE", &format!("no jobs for files are done before a restart: {e}")),
    }
}
/// May something be changed now? Not while somebody copies the data directory, nor on a member that is not primary.
fn may(srv: &Server) -> bool {
    !srv.quit.load(Acquire) && !gate::shut() && others::elsewhere(srv).is_none()
}
fn look_for_jobs(srv: &Arc<Server>) {
    let (mut next, mut clean, mut told) = (Instant::now(), Instant::now(), String::new());
    while !srv.quit.load(Acquire) {
        std::thread::park_timeout(Duration::from_secs(1));
        if !NOW.swap(false, AcqRel) && Instant::now() < next || !may(srv) {
            continue;
        }
        next = Instant::now() + Duration::from_secs(if hurries() { 1 } else { 30 });
        let cleans = Instant::now() >= clean;
        let r = begin_some(srv).and_then(|()| if cleans { forget_old(srv) } else { Ok(()) });
        if cleans {
            clean = Instant::now() + Duration::from_secs(3600);
        }
        if let Err(e) = r
            && told != e.msg
            && !srv.quit.load(Acquire)
        {
            say('W', "STORAGE", &format!("looking for jobs for files: {}. It is tried again", e.msg));
            told = e.msg.to_string();
        }
    }
}
fn forget_old(srv: &Arc<Server>) -> Res<()> {
    let mut files = Files::lasting(srv);
    for job in all(&mut files, &[State::Asks])?.iter().filter(|j| j.at < careful() - super::ASKS * super::DAY) {
        set(&mut files, &job.id, &[State::Asks], |o| {
            o.str("state", State::Stopped.word());
            o.str("why", "Nobody has said in time that it may begin.");
            o.date("ended", now_ms());
        })?;
    }
    let old = doc(|o| {
        iter(&in_states(&[State::Done, State::Failed, State::Stopped])).for_each(|e| o.el(&e));
        o.doc("ended", &doc(|o| o.date("$lt", careful() - KEPT * super::DAY)));
    });
    for d in find(&mut files, JOBS, &old, &[("_id", 1)], 100)? {
        forget(&mut files, opt_str(&d, "_id").unwrap_or(""))?;
    }
    Ok(())
}
fn begin_some(srv: &Arc<Server>) -> Res<()> {
    let mut left = all(&mut Files::lasting(srv), &[State::Waits, State::Runs])?;
    // (one that has begun goes on first)
    left.sort_by_key(|j| (j.state != State::Runs, -j.priority, j.at));
    while !left.is_empty() {
        let mut live = lock(&LIVE);
        if live.len() >= JOBS_AT_ONCE {
            break;
        }
        left.retain(|j| !live.contains_key(&j.id));
        let Some(n) = next_of(&left, |owner| live.values().filter(|l| l.owner == owner).count()) else { break };
        let job = left.remove(n);
        let (srv, id, mine) = (srv.clone(), job.id.clone(), Arc::new(Live { owner: job.owner.clone(), ..Live::default() }));
        live.insert(id.clone(), mine.clone());
        drop(live);
        let run = move || {
            let id = job.id.clone();
            // (whatever happens in there: a job that stays in the list would never go on)
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| Run { srv: srv.clone(), job, live: mine }.run()));
            lock(&LIVE).remove(&id);
            match r {
                Ok(Ok(())) => wake(),
                // (it goes on when it is looked for the next time)
                Ok(Err(e)) if may(&srv) => say('W', "STORAGE", &format!("the job {id} waits: {}", e.msg)),
                _ => {}
            }
        };
        if let Err(e) = std::thread::Builder::new().name("files-job".into()).stack_size(4 << 20).spawn(run) {
            lock(&LIVE).remove(&id);
            return Err(e.into());
        }
    }
    Ok(())
}
/// Which of these goes next. They stand in the order that their owners have given them, which counts only among those of one owner: first comes
/// one of whoever has the fewest that run.
fn next_of(left: &[Job], runs: impl Fn(&str) -> usize) -> Option<usize> {
    left.iter().enumerate().map(|(n, j)| (runs(&j.owner), n)).filter(|x| x.0 < JOBS_EACH).min().map(|x| x.1)
}
/// A file to do: its key, and the version, if a list names one. An error: the line of the list can't be read.
struct Item {
    key: String,
    version: Option<String>,
    wrong: Option<&'static str>,
}
enum Did {
    Done(u64),
    /// There was nothing to do.
    Nothing,
}
/// How a round ends.
enum Next {
    More,
    End,
    /// It stops here, and goes on later or never, as its document says.
    Rest,
}
struct Run {
    srv: Arc<Server>,
    job: Job,
    live: Arc<Live>,
}
impl Run {
    fn run(mut self) -> Res<()> {
        let mut files = Files::lasting(&self.srv);
        let still = match self.job.who.still(&self.srv, self.job.needs(), &self.job.prefix).and_then(|s| s().map(|()| s)) {
            Ok(s) => s,
            Err(e) => return self.end(&mut files, State::Failed, &e.msg),
        };
        if !set(&mut files, &self.job.id, &[State::Waits, State::Runs], |o| o.str("state", State::Runs.word()))? {
            return Ok(());
        }
        if self.job.counts.all < 0 {
            let (n, bytes) = match &self.job.list {
                Some(_) => (self.lines(&mut files)?, -1),
                None => {
                    let r = count(&mut files, &self.job, i64::MAX, &|| self.goes_on())?;
                    (r.0, r.1)
                }
            };
            if !self.goes_on() {
                return Ok(());
            }
            (self.job.counts.all, self.job.counts.all_bytes) = (n, bytes);
        }
        loop {
            *lock(&self.live.counts) = Some(self.job.counts);
            match self.round(&mut files, &still) {
                Ok(Next::More) => {}
                Ok(Next::Rest) => return Ok(()),
                Ok(Next::End) => return self.end(&mut files, State::Done, ""),
                Err(e) if still().is_err_and(|e| e.code == UNAUTHORIZED) || e.code == BAD_VALUE || e.code == NS_NOT_FOUND => return self.end(&mut files, State::Failed, &e.msg),
                Err(e) => return Err(e),
            }
            let c = &self.job.counts;
            if c.failed >= TOO_MANY && c.failed * 2 > c.done + c.passed + c.failed {
                return self.end(&mut files, State::Failed, "More than half of the files could not be done.");
            }
        }
    }
    fn goes_on(&self) -> bool {
        !self.live.stop.load(Acquire) && may(&self.srv)
    }
    fn end(&self, files: &mut Files, state: State, why: &str) -> Res<()> {
        let c = self.job.counts;
        let done = set(files, &self.job.id, &[State::Waits, State::Runs], |o| {
            o.str("state", state.word());
            o.str("why", why);
            o.date("ended", now_ms());
        })?;
        if done {
            let how = match state {
                State::Failed => format!("has ended before its end ({why})"),
                _ => "is done".into(),
            };
            let what = if self.job.to.is_some() { "copied" } else { "deleted" };
            say(if state == State::Failed || c.failed > 0 { 'W' } else { 'I' }, "STORAGE", &format!("the job {} {how}: {} files {what}, {} passed over, {} failed", self.job.id, c.done, c.passed, c.failed));
        }
        Ok(())
    }
    /// Does the next files, and writes down how far it is then.
    fn round(&mut self, files: &mut Files, still: &super::super::Still) -> Res<Next> {
        still()?;
        let (items, after, from) = if self.job.list.is_some() { self.listed(files)? } else { self.walk(files)? };
        let end = items.is_empty() && after.is_none();
        if !items.is_empty() {
            let (left, results) = (Mutex::new(items.iter().enumerate()), Mutex::new(Vec::with_capacity(items.len())));
            let pause = Mutex::new(None);
            std::thread::scope(|s| {
                for _ in 0..FILES_AT_ONCE.min(items.len()) {
                    _ = std::thread::Builder::new().name("files-job".into()).stack_size(4 << 20).spawn_scoped(s, || {
                        let mut files = Files::lasting(&self.srv);
                        while self.goes_on() && lock(&pause).is_none() {
                            let Some((i, item)) = lock(&left).next() else { return };
                            let r = self.item(&mut files, item);
                            // (is it this file, or would it be the same with all?)
                            if let Err(e) = &r
                                && (passes(e) || still().is_err())
                            {
                                *lock(&pause) = Some(e.clone());
                                return;
                            }
                            if let Some(c) = &mut *lock(&self.live.counts) {
                                add(c, &r);
                            }
                            lock(&results).push((i, r));
                        }
                    });
                }
            });
            if let Some(e) = pause.into_inner().unwrap_or_else(|p| p.into_inner()) {
                return Err(e);
            }
            let mut results = results.into_inner().unwrap_or_else(|p| p.into_inner());
            if results.len() < items.len() {
                return Ok(Next::Rest);
            }
            results.sort_by_key(|r| r.0);
            let mut failed = vec![];
            for (i, r) in &results {
                add(&mut self.job.counts, r);
                if let Err(e) = r {
                    failed.push((self.job.counts.failed, &items[*i], e));
                }
            }
            self.note(files, &failed)?;
        }
        after.into_iter().for_each(|a| self.job.after = a);
        self.job.from = from;
        let job = &self.job;
        if !set(files, &job.id, &[State::Runs], |o| job.put_progress(o, true))? {
            return Ok(Next::Rest);
        }
        Ok(if end { Next::End } else { Next::More })
    }
    /// Names files that could not be done.
    fn note(&self, files: &mut Files, failed: &[(i64, &Item, &Err)]) -> Res<()> {
        let one = |(n, item, e): &(i64, &Item, &Err)| {
            doc(|o| {
                o.doc("q", &doc(|o| o.str("_id", &format!("{}/{n:08}", self.job.id))));
                o.doc(
                    "u",
                    &doc(|o| {
                        o.i64("n", *n);
                        o.str("key", &item.key);
                        item.version.iter().for_each(|v| o.str("version", v));
                        o.str("why", &e.msg);
                    }),
                );
                o.bool("upsert", true);
            })
        };
        let some: Vec<_> = failed.iter().filter(|f| f.0 <= MOST_NAMED).map(|f| V::own(DOC, one(f))).collect();
        if some.is_empty() {
            return Ok(());
        }
        files.write(|o| {
            o.str("update", FAILED);
            o.raw(ARRAY, b"updates", &V::array(some).b);
        })?;
        Ok(())
    }
    /// The next files with the prefix, and after which key it goes on. None: there are no more.
    fn walk(&self, files: &mut Files) -> Res<(Vec<Item>, Option<String>, i64)> {
        let mut after = self.job.after.clone();
        // (where few files fit it looks further, but not without writing down how far it is)
        for _ in 0..100 {
            let from = if after.is_empty() { Start::At(self.job.prefix.clone()) } else { Start::After(after.clone()) };
            let cards = files.cards_with_tags(&self.job.bucket, &self.job.prefix, &from, COUNTED)?;
            let Some(last) = cards.last().map(|c| c.key.clone()) else { return Ok((vec![], None, 0)) };
            let mut items: Vec<Item> = cards.into_iter().filter(|c| self.job.fits(c)).map(|c| Item { key: c.key, version: None, wrong: None }).collect();
            if !items.is_empty() {
                let more = items.len() > BATCH;
                items.truncate(BATCH);
                let end = if more { items[items.len() - 1].key.clone() } else { last };
                return Ok((items, Some(end), 0));
            }
            after = last;
            if !self.goes_on() {
                break;
            }
        }
        Ok((vec![], Some(after), 0))
    }
    /// The list, from a byte on.
    fn list(&self, files: &mut Files, from: u64) -> Res<BufReader<Box<dyn Read + Send>>> {
        let l = self.job.list.clone().unwrap_or_default();
        let changed = || fault(BAD_VALUE, "The list of files was changed or deleted since the job was made.");
        let card = files.card(&l.bucket, &l.key)?.filter(|c| c.etag == l.etag).ok_or_else(changed)?;
        Ok(BufReader::with_capacity(64 << 10, files.open(&card, from.min(card.size), card.size)?.ok_or_else(changed)?))
    }
    fn lines(&self, files: &mut Files) -> Res<i64> {
        let (mut list, mut n) = (self.list(files, 0)?, 0);
        while let Some((line, _)) = line(&mut list)? {
            n += !line.trim().is_empty() as i64;
            if n % 10_000 == 0 && !self.goes_on() {
                break;
            }
        }
        Ok(n)
    }
    /// The next files of the list, and where in it the job goes on.
    fn listed(&self, files: &mut Files) -> Res<(Vec<Item>, Option<String>, i64)> {
        let (mut list, mut from, mut items) = (self.list(files, self.job.from as u64)?, self.job.from, vec![]);
        while items.len() < BATCH {
            let Some((line, n)) = line(&mut list)? else { break };
            from += n;
            if !line.trim().is_empty() {
                items.push(item(&self.job.bucket, &line));
            }
        }
        Ok((items, None, from))
    }
    fn item(&self, files: &mut Files, item: &Item) -> Res<Did> {
        if let Some(why) = item.wrong {
            return bad(why);
        }
        let (job, listed) = (&self.job, self.job.list.is_some());
        let find = |files: &mut Files| -> Res<Option<Card>> {
            let c = match &item.version {
                Some(v) => files.version(&job.bucket, &item.key, v)?.filter(|c| !c.gone),
                None => files.card(&job.bucket, &item.key)?,
            };
            // (what is known of a file may have changed since the list was read)
            Ok(c.filter(|c| listed || job.fits(c)))
        };
        // (the rights can be for some files alone)
        let (srv, who) = (self.srv.clone(), job.who.clone());
        let still = |needs: Vec<Need>| who.still(&srv, needs, &job.prefix).and_then(|s| s().map(|()| s));
        let version = item.version.is_some();
        let gone = || if listed { bad("There is no such file.") } else { Ok(Did::Nothing) };
        match &job.to {
            Some(t) => {
                let to = job.target(t, &item.key);
                if to.is_empty() || to.len() > 1024 {
                    return bad("The name of the copy has more than 1024 bytes.");
                }
                let read = if version { Act::GetObjectVersion } else { Act::GetObject };
                files.only_while(still(vec![need(read, &job.bucket, &item.key), need(Act::PutObject, &t.bucket, &to)])?);
                let find = |files: &mut Files| -> Res<Option<Card>> {
                    let c = find(files)?;
                    if c.as_ref().is_some_and(|c| !c.tags.is_empty()) {
                        let read = if version { Act::GetObjectVersionTagging } else { Act::GetObjectTagging };
                        still(vec![need(read, &job.bucket, &item.key), need(Act::PutObjectTagging, &t.bucket, &to)])?;
                    }
                    Ok(c)
                };
                match files.copy_to(find, &t.bucket, &to, t.over)? {
                    Copied::Done(c) => Ok(Did::Done(c.size)),
                    Copied::Stays => Ok(Did::Nothing),
                    Copied::Gone => gone(),
                }
            }
            None => {
                files.only_while(still(vec![need(Act::DeleteObject, &job.bucket, &item.key)])?);
                let Some(c) = find(files)? else { return gone() };
                Ok(if files.remove_if(&job.bucket, &item.key, &c.same())?.is_some() { Did::Done(c.size) } else { Did::Nothing })
            }
        }
    }
}
fn add(c: &mut super::Counts, r: &Res<Did>) {
    match r {
        Ok(Did::Done(n)) => (c.done, c.bytes) = (c.done + 1, c.bytes + *n as i64),
        Ok(Did::Nothing) => c.passed += 1,
        Err(_) => c.failed += 1,
    }
}
/// An error that says nothing of the file: the job goes on when it is over.
fn passes(e: &Err) -> bool {
    matches!(e.code, NOT_PRIMARY | NOT_READY | SHUTDOWN_IN_PROGRESS | STEPPED_DOWN | WRITE_CONCERN_TIMEOUT | INTERRUPTED_AT_SHUTDOWN | OUT_OF_DISK_SPACE)
}
/// The next line, and how many bytes it takes. None: there is none.
fn line(from: &mut impl BufRead) -> Res<Option<(String, i64)>> {
    let mut b = vec![];
    let n = from.by_ref().take(LINE).read_until(b'\n', &mut b)?;
    if n as u64 == LINE && b.last() != Some(&b'\n') {
        return bad("A line of the list is too long.");
    }
    Ok((n > 0).then(|| (String::from_utf8_lossy(&b).into_owned(), n as i64)))
}
/// Reads a line of a list: the bucket, the key as it is written in an address, and perhaps a version.
fn item(bucket: &str, line: &str) -> Item {
    let mut fields = vec![];
    let mut left = line.trim_end_matches(['\r', '\n']);
    loop {
        // (in quotes a comma is a part of it, and two quotes stand for one)
        let (field, rest) = match left.trim_start().strip_prefix('"') {
            Some(q) => {
                let mut end = 0;
                while let Some(i) = q[end..].find('"') {
                    end += i;
                    if !q[end + 1..].starts_with('"') {
                        break;
                    }
                    end += 2;
                }
                (q[..end].replace("\"\"", "\""), q[end..].strip_prefix('"').unwrap_or("").split_once(',').map(|r| r.1))
            }
            None => left.split_once(',').map_or((left.to_string(), None), |(f, r)| (f.to_string(), Some(r))),
        };
        fields.push(field);
        match rest {
            Some(r) => left = r,
            None => break,
        }
    }
    let field = |i: usize| fields.get(i).map_or("", |f| f.trim());
    let key = String::from_utf8(unescape(&field(1).replace('+', " ")));
    let wrong = match &key {
        _ if fields.len() < 2 || fields.len() > 3 => Some("A line of the list has to be bucket,key or bucket,key,version."),
        Err(_) => Some("The key in the list can't be read."),
        Ok(k) if k.is_empty() || k.contains('\0') => Some("The list has a line without a key."),
        _ if field(0) != bucket => Some("The list names files of another bucket than the first line does."),
        _ => None,
    };
    let version = Some(field(2)).filter(|v| !v.is_empty()).map(String::from);
    Item { key: key.unwrap_or_else(|_| field(1).into()), version, wrong }
}
/// The bucket that the first line of a list names.
pub fn bucket_of(list: impl Read) -> Res<Option<String>> {
    Ok(line(&mut BufReader::new(list))?.map(|(l, _)| l.split(',').next().unwrap_or("").trim().trim_matches('"').to_string()).filter(|b| !b.is_empty()))
}
/// How many files a job is for, and their bytes, and whether there may be more: it stops after having looked at so many.
pub(super) fn count(files: &mut Files, job: &Job, most: i64, goes_on: &dyn Fn() -> bool) -> Res<(i64, i64, bool)> {
    let (mut from, mut n, mut bytes, mut seen) = (Start::At(job.prefix.clone()), 0, 0, 0);
    loop {
        let cards = files.cards_with_tags(&job.bucket, &job.prefix, &from, COUNTED)?;
        for c in cards.iter().filter(|c| job.fits(c)) {
            (n, bytes) = (n + 1, bytes + c.size as i64);
        }
        seen += cards.len() as i64;
        let Some(last) = cards.last().filter(|_| cards.len() == COUNTED) else { return Ok((n, bytes, false)) };
        if seen >= most || !goes_on() {
            return Ok((n, bytes, true));
        }
        from = Start::After(last.key.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn owners_take_turns() {
        let job = |owner: &str| Job { owner: owner.into(), ..Job::new(Default::default()) };
        let left = [job("eve"), job("eve"), job("ann"), job("eve")];
        assert_eq!(next_of(&left, |_| 0), Some(0));
        assert_eq!(next_of(&left, |o| (o == "eve") as usize), Some(2));
        assert_eq!(next_of(&left[..2], |_| 2), Some(0));
        assert_eq!(next_of(&left[..2], |_| JOBS_EACH), None);
    }
    #[test]
    fn lines_of_a_list() {
        let of = |l: &str| {
            let i = item("box", l);
            (i.key, i.version, i.wrong.is_none())
        };
        assert_eq!(of("box,a/b.txt\r\n"), ("a/b.txt".into(), None, true));
        assert_eq!(of("box, a%2Fb%20c+d,3f"), ("a/b c d".into(), Some("3f".into()), true));
        assert_eq!(of("\"box\",\"a,\"\"b\""), ("a,\"b".into(), None, true));
        assert_eq!(of("\"box\",\"a\",\"\"").1, None);
        for bad in ["box", "other,a", "box,", "box,a,b,c", "box,%FF"] {
            assert!(!of(bad).2, "{bad}");
        }
        let mut all = &b"box,a\nbox,b"[..];
        assert_eq!((line(&mut all).unwrap(), line(&mut all).unwrap(), line(&mut all).unwrap()), (Some(("box,a\n".into(), 6)), Some(("box,b".into(), 5)), None));
        assert_eq!(bucket_of(&b"\"box\",a"[..]).unwrap().as_deref(), Some("box"));
        assert!(line(&mut &vec![b'x'; 9000][..]).is_err());
    }
}

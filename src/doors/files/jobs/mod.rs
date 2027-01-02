//! Jobs that do one thing with many files: copy them, or have them expire. A job is a document in the collection `jobs`, so it goes on after a
//! restart and on another member, and run.rs carries it out. It is made with the command manageFileJobs, on the dashboard, or as a job of S3
//! Batch Operations (doors/s3/batch.rs).
//!
//! A job is for the files that are there when it is made: those that come later stay as they are, so it never meets its own copies. It has
//! the rights of whoever has made it, asks for them again before each change, and ends when they are gone.
mod run;
mod who;

pub use run::{bucket_of, start};
pub use who::Who;

use super::{Card, Files, tags};
use crate::base::clock::{dated, now_ms};
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::{Cx, Server};
use crate::doors::files::events::SERVER;
use crate::doors::run as door;
use crate::doors::s3::allow::{Act, Need, need};
use crate::types::bson::*;
use std::sync::{Arc, Weak};

const JOBS: &str = "jobs";
/// The files that a job could not do, and why: {_id: "<job>/<number>", ...}.
const FAILED: &str = "jobsFailed";
/// So many of them are named. The others are only counted.
pub const MOST_NAMED: i64 = 10_000;
/// Jobs that have not ended, of all and of one key or user.
const MOST_OPEN: usize = 500;
const MOST_OPEN_EACH: usize = 100;
/// Nobody has said for so many days that it may begin: then it doesn't.
const ASKS: i64 = 30;
/// Ended jobs are forgotten after so many days, as with S3.
const KEPT: i64 = 90;
const DAY: i64 = 86_400_000;
/// So many are shown at a time.
const PAGE: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum State {
    /// Someone has to say that it may begin.
    Asks,
    Waits,
    Runs,
    Done,
    /// It ended before all files were done. `why` says why.
    Failed,
    Stopped,
}
const STATES: [(&str, State); 6] = [("asks", State::Asks), ("waits", State::Waits), ("runs", State::Runs), ("done", State::Done), ("failed", State::Failed), ("stopped", State::Stopped)];
impl State {
    fn word(self) -> &'static str {
        STATES.iter().find(|s| s.1 == self).map_or("", |s| s.0)
    }
    pub fn is_over(self) -> bool {
        matches!(self, State::Done | State::Failed | State::Stopped)
    }
}
/// Where copies go.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub bucket: String,
    /// It takes the place of the prefix that the job is for.
    pub prefix: String,
    /// A file that is there already is replaced. Else it stays, and its copy is not made.
    pub over: bool,
}
/// A list of files, which is a file itself: a line for each, "bucket,key" or "bucket,key,version", the key as in an address.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Manifest {
    pub bucket: String,
    pub key: String,
    pub etag: String,
}
/// How far a job is.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Counts {
    /// How many files it is for, and their bytes. -1: that is not known yet.
    pub all: i64,
    pub all_bytes: i64,
    pub done: i64,
    pub bytes: i64,
    /// Nothing was to be done with these: they were gone, or one was in their place that was to stay.
    pub passed: i64,
    pub failed: i64,
}
#[derive(Clone, Debug)]
pub struct Job {
    pub id: String,
    /// None: the files expire.
    pub to: Option<Target>,
    pub bucket: String,
    pub prefix: String,
    /// Only files with all of these.
    pub tags: Vec<(String, String)>,
    pub over: Option<i64>,
    pub under: Option<i64>,
    /// Only files that were stored so many days ago or earlier.
    pub days: Option<i64>,
    pub list: Option<Manifest>,
    pub label: String,
    pub who: Who,
    /// The user, or the lasting key behind a temporary one: whose share of the places it takes.
    pub owner: String,
    pub state: State,
    pub why: String,
    pub priority: i64,
    pub at: i64,
    pub ended: i64,
    pub counts: Counts,
    /// After which key it goes on, or for a list after how many bytes of it.
    after: String,
    from: i64,
}
impl Job {
    /// What whoever has made it has to be allowed. (Whether that is so for each file is asked when it is the file's turn.)
    pub fn needs(&self) -> Vec<Need> {
        let some = |act, bucket: &str| Need { act, bucket: bucket.into(), key: None };
        let mut all = vec![match &self.list {
            Some(l) => need(Act::GetObject, &l.bucket, &l.key),
            None => need(Act::ListBucket, &self.bucket, ""),
        }];
        match &self.to {
            Some(t) => all.extend([some(Act::GetObject, &self.bucket), some(Act::PutObject, &t.bucket)]),
            None => all.push(some(Act::DeleteObject, &self.bucket)),
        }
        all
    }
    pub fn new(who: Who) -> Job {
        // (as those of S3 look, since programs put them in addresses)
        let b = hex(&random_bytes::<16>());
        let id = [&b[..8], &b[8..12], &b[12..16], &b[16..20], &b[20..]].join("-");
        Job {
            id,
            to: None,
            bucket: String::new(),
            prefix: String::new(),
            tags: vec![],
            over: None,
            under: None,
            days: None,
            list: None,
            label: String::new(),
            owner: who.name().into(),
            who,
            state: State::Waits,
            why: String::new(),
            priority: 0,
            at: dated(),
            ended: 0,
            counts: Counts { all: -1, all_bytes: -1, ..Counts::default() },
            after: String::new(),
            from: 0,
        }
    }
    /// What is shown of it. `all`: what only the server needs, too.
    fn write(&self, o: &mut Vec<u8>, all: bool) {
        o.str(if all { "_id" } else { "id" }, &self.id);
        o.str("kind", if self.to.is_some() { "copy" } else { "expire" });
        for (k, v) in [("bucket", &self.bucket), ("prefix", &self.prefix), ("label", &self.label), ("why", &self.why)] {
            if !v.is_empty() {
                o.str(k, v);
            }
        }
        if !self.tags.is_empty() {
            o.raw(ARRAY, b"tags", &V::array(self.tags.iter().map(|(k, v)| V::array([V::str(k), V::str(v)]))).b);
        }
        for (k, n) in [("over", self.over), ("under", self.under), ("days", self.days)] {
            n.iter().for_each(|n| o.i64(k, *n));
        }
        if let Some(t) = &self.to {
            o.str("toBucket", &t.bucket);
            o.str("toPrefix", &t.prefix);
            o.bool("replace", t.over);
        }
        if let Some(l) = &self.list {
            o.doc(
                "list",
                &doc(|o| {
                    o.str("bucket", &l.bucket);
                    o.str("key", &l.key);
                    o.str("etag", &l.etag);
                }),
            );
        }
        o.str("state", self.state.word());
        o.i64("priority", self.priority);
        o.str("by", self.who.name());
        o.date("at", self.at);
        if self.ended > 0 {
            o.date("ended", self.ended);
        }
        self.put_progress(o, all);
        if all {
            o.doc("who", &self.who.write());
            o.str("owner", &self.owner);
        }
    }
    fn put_progress(&self, o: &mut Vec<u8>, all: bool) {
        let c = &self.counts;
        for (k, n) in [("files", c.all), ("filesBytes", c.all_bytes)] {
            if all || n >= 0 {
                o.i64(k, n);
            }
        }
        for (k, n) in [("done", c.done), ("bytes", c.bytes), ("passed", c.passed), ("failed", c.failed)] {
            o.i64(k, n);
        }
        if all {
            o.str("after", &self.after);
            o.i64("from", self.from);
        }
    }
    fn read(d: &[u8]) -> Option<Job> {
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        let number = |k: &str| get(d, k.as_bytes()).and_then(|n| n.as_i64());
        let time = |k: &str| get(d, k.as_bytes()).filter(|t| t.t == DATE).map_or(0, |t| t.millis());
        let to = match opt_str(d, "kind")? {
            "copy" => Some(Target { bucket: opt_str(d, "toBucket")?.into(), prefix: text("toPrefix"), over: opt_bool(d, "replace", false) }),
            "expire" => None,
            _ => return None,
        };
        let list = get(d, b"list").map(|l| Manifest { bucket: opt_str(l.v, "bucket").unwrap_or("").into(), key: opt_str(l.v, "key").unwrap_or("").into(), etag: opt_str(l.v, "etag").unwrap_or("").into() });
        let who = Who::read(opt_doc(d, "who"))?;
        Some(Job {
            id: opt_str(d, "_id")?.into(),
            to,
            bucket: opt_str(d, "bucket")?.into(),
            prefix: text("prefix"),
            tags: pairs(get(d, b"tags"))?,
            over: number("over"),
            under: number("under"),
            days: number("days"),
            list,
            label: text("label"),
            owner: opt_str(d, "owner").unwrap_or(who.name()).into(),
            who,
            state: STATES.iter().find(|s| Some(s.0) == opt_str(d, "state"))?.1,
            why: text("why"),
            priority: number("priority").unwrap_or(0),
            at: time("at"),
            ended: time("ended"),
            counts: Counts { all: number("files")?, all_bytes: number("filesBytes")?, done: number("done")?, bytes: number("bytes")?, passed: number("passed")?, failed: number("failed")? },
            after: text("after"),
            from: number("from")?,
        })
    }
    /// Is it for this file? (Its key begins with the prefix.)
    fn fits(&self, c: &Card) -> bool {
        let size = c.size as i64;
        c.at < self.at.saturating_sub(self.days.unwrap_or(0).saturating_mul(super::rules::day()))
            && self.over.is_none_or(|n| size > n)
            && self.under.is_none_or(|n| size < n)
            && self.tags.iter().all(|t| c.tags.contains(t))
    }
    /// The name of the copy of a file.
    fn target(&self, t: &Target, key: &str) -> String {
        format!("{}{}", t.prefix, key.strip_prefix(&self.prefix[..]).unwrap_or(key))
    }
    /// Why it can't be.
    fn check(&self) -> Result<(), String> {
        let no = |why: &str| Err(why.to_string());
        if self.prefix.len() > 1024 || self.to.as_ref().is_some_and(|t| t.prefix.len() > 1024) {
            return no("A prefix can have 1024 bytes.");
        }
        if self.label.chars().count() > 256 {
            return no("The name of a job can have 256 letters.");
        }
        if self.over.is_some_and(|n| n < 0) || self.under.is_some_and(|n| n < 1) || matches!((self.over, self.under), (Some(o), Some(u)) if u - 1 <= o) {
            return no("No file can have such a size.");
        }
        if self.days.is_some_and(|d| !(0..=i32::MAX as i64).contains(&d)) {
            return no("A number of days has to be 0 or more.");
        }
        tags::check(&self.tags, tags::OF_FILE).map_err(|e| e.msg.to_string())?;
        if self.to.as_ref().is_some_and(|t| t.bucket == self.bucket && t.prefix == self.prefix) {
            return no("This is where the files are already.");
        }
        Ok(())
    }
}
/// Pairs of names and values. None: it is something else.
fn pairs(e: Option<El>) -> Option<Vec<(String, String)>> {
    let one = |p: El| {
        let all: Vec<String> = p.items().map(|x| x.as_str().map(String::from)).collect::<Option<_>>()?;
        <[String; 2]>::try_from(all).ok().filter(|_| p.t == ARRAY).map(|[k, v]| (k, v))
    };
    e.map_or(Some(vec![]), |e| if e.t == ARRAY { e.items().map(one).collect() } else { None })
}

// ---- what is kept ----

fn find(files: &mut Files, coll: &str, filter: &[u8], sort: &[(&str, i32)], most: usize) -> Res<Vec<Vec<u8>>> {
    let r = files.ask(|o| {
        o.str("find", coll);
        o.doc("filter", filter);
        o.doc("sort", &doc(|o| sort.iter().for_each(|(k, n)| o.i32(k, *n))));
        o.i32("limit", most as i32);
        o.i32("batchSize", most as i32);
        o.bool("singleBatch", true);
    })?;
    Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect())
}
fn in_states(all: &[State]) -> Vec<u8> {
    doc(|o| o.doc("state", &doc(|o| o.raw(ARRAY, b"$in", &V::array(all.iter().map(|s| V::str(s.word()))).b))))
}
/// Makes a job, once it is clear that it can be. Gives it back as it is kept.
pub fn make(files: &mut Files, mut job: Job) -> Res<Job> {
    job.check().map_err(|why| fault(BAD_VALUE, why))?;
    job.who.may(&files.srv, job.needs(), &job.prefix)?;
    for b in [Some(&job.bucket), job.to.as_ref().map(|t| &t.bucket)].into_iter().flatten() {
        if files.bucket(b)?.is_none() {
            return err(NS_NOT_FOUND, format!("There is no bucket {b}."));
        }
    }
    job.owner = job.who.owner(&files.srv);
    let open = find(files, JOBS, &in_states(&[State::Asks, State::Waits, State::Runs]), &[("_id", 1)], MOST_OPEN)?;
    let own = open.iter().filter(|d| opt_str(d, "owner") == Some(&job.owner)).count();
    if own >= MOST_OPEN_EACH || open.len() >= MOST_OPEN {
        return bad(format!("{} jobs have not ended yet. Wait for one of them, or stop it.", if own >= MOST_OPEN_EACH { own } else { open.len() }));
    }
    let new = doc(|o| job.write(o, true));
    files.write(|o| {
        o.str("insert", JOBS);
        o.raw(ARRAY, b"documents", &V::array([V::own(DOC, new)]).b);
    })?;
    run::wake();
    Ok(job)
}
pub fn one(files: &mut Files, id: &str) -> Res<Option<Job>> {
    let d = files.find_one(JOBS, &doc(|o| o.str("_id", id)))?;
    d.map(|d| Job::read(&d).map(run::live).ok_or_else(|| fault(BAD_VALUE, "this job can't be read"))).transpose()
}
/// The newest first. `states`: only such.
pub fn all(files: &mut Files, states: &[State]) -> Res<Vec<Job>> {
    let filter = if states.is_empty() { EMPTY.to_vec() } else { in_states(states) };
    Ok(find(files, JOBS, &filter, &[("at", -1), ("_id", 1)], PAGE)?.iter().filter_map(|d| Job::read(d)).map(run::live).collect())
}
/// Changes a job, if it is in one of these states. False: it isn't.
fn set(files: &mut Files, id: &str, states: &[State], to: impl FnOnce(&mut Vec<u8>)) -> Res<bool> {
    let one = doc(|o| {
        o.doc(
            "q",
            &doc(|o| {
                o.str("_id", id);
                iter(&in_states(states)).for_each(|e| o.el(&e));
            }),
        );
        o.doc("u", &doc(|o| o.doc("$set", &doc(to))));
    });
    let r = files.write(|o| {
        o.str("update", JOBS);
        o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
    })?;
    Ok(opt_int(&r, "n", 0) == 1)
}
/// Stops a job. What it has done stays. False: it has ended already.
pub fn stop(files: &mut Files, id: &str, by: &str) -> Res<bool> {
    let done = set(files, id, &[State::Asks, State::Waits, State::Runs], |o| {
        o.str("state", State::Stopped.word());
        o.str("why", &if by.is_empty() { "It was stopped.".to_string() } else { format!("{by} has stopped it.") });
        o.date("ended", now_ms());
    })?;
    run::stop(id);
    Ok(done)
}
/// Lets one begin that has waited for that. False: it has not.
pub fn begin(files: &mut Files, id: &str) -> Res<bool> {
    let done = set(files, id, &[State::Asks], |o| o.str("state", State::Waits.word()))?;
    run::wake();
    Ok(done)
}
pub fn set_priority(files: &mut Files, id: &str, n: i64) -> Res<bool> {
    set(files, id, &[State::Asks, State::Waits, State::Runs], |o| o.i64("priority", n))
}
/// Forgets a job that has ended, and what it could not do.
fn forget(files: &mut Files, id: &str) -> Res<()> {
    // (a slash comes before the 0)
    let of = doc(|o| {
        o.doc(
            "_id",
            &doc(|o| {
                o.str("$gt", &format!("{id}/"));
                o.str("$lt", &format!("{id}0"));
            }),
        )
    });
    files.delete(FAILED, &of, 0)?;
    files.delete(JOBS, &doc(|o| o.str("_id", id)), 1)
}

// ---- the command ----

const ACTIONS: [&str; 6] = ["create", "count", "list", "get", "stop", "delete"];

/// The command manageFileJobs. Nothing that it doesn't understand passes silently: a job could then be for more files than was meant.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    let what = cx.arg.as_str().unwrap_or("");
    if !ACTIONS.contains(&what) {
        return bad(format!("manageFileJobs has to be one of: {}.", ACTIONS.join(", ")));
    }
    check_fields(cx.body, what)?;
    let body = cx.body;
    let who = Who::user(cx);
    let Some(srv) = SERVER.get().and_then(Weak::upgrade) else { return bad("This server stores no files.") };
    let done = door::as_sender(cx, "manageFileJobs", |_, _, o| manage(&srv, what, who, body, o))?;
    o.extend(done);
    Ok(())
}
fn check_fields(body: &[u8], what: &str) -> Res<()> {
    let made = matches!(what, "create" | "count");
    for e in iter(body).skip(1) {
        let fits = match e.key {
            b"id" => matches!(what, "get" | "stop" | "delete") && e.t == STR,
            b"after" => what == "get" && e.is_num(),
            b"kind" | b"bucket" | b"prefix" | b"toBucket" | b"toPrefix" | b"label" => made && e.t == STR,
            b"tags" => made && e.t == ARRAY,
            b"over" | b"under" | b"days" | b"priority" => made && e.is_num(),
            b"replace" => made && e.t == BOOL,
            b"lsid" | b"txnNumber" | b"writeConcern" | b"readConcern" | b"comment" | b"maxTimeMS" | b"apiVersion" | b"apiStrict" | b"apiDeprecationErrors" => true,
            k => matches!(k, b"$db" | b"$clusterTime" | b"$readPreference" | b"$client"),
        };
        if !fits {
            return bad(format!(
                "\"{}\" has no place in \"{what}\", or is wrong. A job takes kind (\"copy\", \"expire\"), bucket, prefix, tags as [[name, value]], over and under (bytes), days (since a file was stored), label, priority, and a copy toBucket, toPrefix and replace.",
                String::from_utf8_lossy(e.key)
            ));
        }
    }
    Ok(())
}
fn manage(srv: &Arc<Server>, what: &str, who: Who, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    who.has_some(srv)?;
    let mut files = Files::lasting(srv);
    let id = opt_str(body, "id").unwrap_or("");
    let by = who.name().to_string();
    let say = |what: &str| report::say('I', "STORAGE", &format!("job {what}{}", if by.is_empty() { String::new() } else { format!(" by {by}") }));
    // whoever has made a job sees it and may stop it, and whoever could have made it
    let sees = |j: &Job| j.who == who || who.may(srv, j.needs(), &j.prefix).is_ok();
    let there = |files: &mut Files| one(files, id)?.filter(sees).ok_or_else(|| fault(NO_SUCH_KEY, "There is no such job."));
    match what {
        "create" | "count" => {
            let job = asked(who.clone(), body)?;
            if what == "count" {
                who.may(srv, vec![need(Act::ListBucket, &job.bucket, "")], &job.prefix)?;
                return count(&mut files, &job, o);
            }
            let job = make(&mut files, job)?;
            say(&format!("{} for files of the bucket {} was made", job.id, job.bucket));
            o.str("id", &job.id);
        }
        "list" => {
            let all = all(&mut files, &[])?;
            o.raw(ARRAY, b"jobs", &V::array(all.iter().filter(|j| sees(j)).map(|j| V::own(DOC, doc(|o| j.write(o, false))))).b);
        }
        "get" => {
            let job = there(&mut files)?;
            o.doc("job", &doc(|o| job.write(o, false)));
            let failed = failures(&mut files, id, opt_int(body, "after", 0), PAGE)?;
            o.raw(ARRAY, b"failures", &V::array(failed.into_iter().map(|d| V::own(DOC, d))).b);
        }
        "stop" => {
            there(&mut files)?;
            if !stop(&mut files, id, &by)? {
                return bad("This job has ended already.");
            }
            say(&format!("{id} was stopped"));
        }
        _ => {
            if !there(&mut files)?.state.is_over() {
                return bad("This job has not ended. Stop it first.");
            }
            forget(&mut files, id)?;
        }
    }
    Ok(())
}
/// What the job could not do: {n, key, version, why}, those after this number.
pub fn failures(files: &mut Files, id: &str, after: i64, most: usize) -> Res<Vec<Vec<u8>>> {
    let of = doc(|o| {
        o.doc(
            "_id",
            &doc(|o| {
                o.str("$gt", &format!("{id}/{after:08}"));
                o.str("$lt", &format!("{id}0"));
            }),
        )
    });
    let all = find(files, FAILED, &of, &[("_id", 1)], most)?;
    Ok(all.iter().map(|d| doc(|o| iter(d).filter(|e| e.key != b"_id").for_each(|e| o.el(&e)))).collect())
}
fn asked(who: Who, body: &[u8]) -> Res<Job> {
    let text = |k| opt_str(body, k).unwrap_or("").to_string();
    let number = |k: &str| get(body, k.as_bytes()).and_then(|n| n.as_i64());
    let Some(tags) = pairs(get(body, b"tags")) else { return bad("\"tags\" is a list of [name, value].") };
    let mut job =
        Job { bucket: text("bucket"), prefix: text("prefix"), tags, over: number("over"), under: number("under"), days: number("days"), label: text("label"), priority: number("priority").unwrap_or(0), ..Job::new(who) };
    if job.bucket.is_empty() {
        return bad("\"bucket\" has to say which bucket.");
    }
    let to = ["toBucket", "toPrefix", "replace"].iter().any(|k| get(body, k.as_bytes()).is_some());
    match opt_str(body, "kind") {
        Some("copy") => {
            // (without a word the names stay as they are, in the other bucket)
            let bucket = opt_str(body, "toBucket").unwrap_or(&job.bucket).to_string();
            job.to = Some(Target { bucket, prefix: opt_str(body, "toPrefix").unwrap_or(&job.prefix).into(), over: opt_bool(body, "replace", false) });
        }
        Some("expire") if to => return bad("Files that expire go nowhere: toBucket, toPrefix and replace are for \"copy\"."),
        Some("expire") => {}
        _ => return bad("\"kind\" is copy or expire."),
    }
    job.check().map_err(|why| fault(BAD_VALUE, why))?;
    Ok(job)
}
/// Which files it would be for, as they are now. It ends early where there are very many.
fn count(files: &mut Files, job: &Job, o: &mut Vec<u8>) -> Res<()> {
    if files.bucket(&job.bucket)?.is_none() {
        return err(NS_NOT_FOUND, format!("There is no bucket {}.", job.bucket));
    }
    let (n, bytes, more) = run::count(files, job, 200_000, &|| true)?;
    o.i64("files", n);
    o.i64("bytes", bytes);
    o.bool("more", more);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn job() -> Job {
        Job { bucket: "box".into(), prefix: "a/".into(), ..Job::new(Who::default()) }
    }
    #[test]
    fn a_job_comes_back() {
        let to = Target { bucket: "other".into(), prefix: "b/".into(), over: true };
        let list = Manifest { bucket: "box".into(), key: "l".into(), etag: "e".into() };
        let j = Job {
            to: Some(to),
            tags: vec![("a".into(), "".into())],
            over: Some(1),
            days: Some(2),
            list: Some(list),
            label: "l".into(),
            state: State::Failed,
            why: "w".into(),
            ended: 5,
            after: "a/x".into(),
            from: 7,
            ..job()
        };
        for j in [j, job()] {
            assert_eq!(format!("{:?}", Job::read(&doc(|o| j.write(o, true))).unwrap()), format!("{j:?}"));
        }
        assert!(get(&doc(|o| job().write(o, false)), b"who").is_none());
        assert_eq!(job().id.len(), 36);
    }
    #[test]
    fn which_files() {
        let c = |at: i64| Card { key: "a/x".into(), size: 5, at, tags: vec![("a".into(), "1".into())], ..Card::default() };
        let j = Job { at: 1000 * DAY, ..job() };
        assert!(j.fits(&c(j.at - 1)) && !j.fits(&c(j.at)));
        assert!(Job { days: Some(3), ..j.clone() }.fits(&c(j.at - 3 * DAY - 1)) && !Job { days: Some(3), ..j.clone() }.fits(&c(j.at - 3 * DAY)));
        assert!(!Job { over: Some(5), ..j.clone() }.fits(&c(1)) && !Job { under: Some(5), ..j.clone() }.fits(&c(1)) && !Job { tags: vec![("a".into(), "2".into())], ..j.clone() }.fits(&c(1)));
        let to = Target { bucket: "box".into(), prefix: "b/".into(), over: false };
        assert_eq!(j.target(&to, "a/x"), "b/x");
        assert!(Job { to: Some(to.clone()), ..j.clone() }.check().is_ok() && Job { to: Some(Target { prefix: "a/".into(), ..to }), ..j }.check().is_err());
    }
}

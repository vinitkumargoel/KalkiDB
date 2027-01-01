//! Tells other programs of files that were stored and deleted: each address that a bucket has for that (settings.rs) gets a message.
//!
//! No message is lost that somebody could miss, though whoever stores a file never waits for those that are told. A message is a document
//! in the collection `tells`, and it is written before the card of the file is. The log keeps the order of writes, here and on other
//! members, so wherever the card is, its message is too. What the write came to is found out after it:
//!
//! 1. `before` writes the messages, and holds the key: another change of the same file waits, so that messages have the order of cards.
//! 2. The card is written, and `changed` notes that it was.
//! 3. The keeper (keeper.rs) marks the messages as true (`ok`), and lets those go whose write was not done.
//! 4. Senders (sender.rs) send what is marked, and delete it when it was taken.
//!
//! After a crash between 1 and 3, or when another member has become primary, the keeper finds messages without a mark. It looks at the file:
//! if it is as the message says, the message is true. If not, the write was never done, or the file has changed once more since then, which
//! has a message of its own. So what the file is in the end is always told.
//!
//! A full disk takes no messages, but it still deletes files. Those messages wait in memory, and only they are lost if the server ends
//! before there is room again.
//!
//! Besides its own addresses, a bucket can have rules (rules.rs, S3's own setting) that name targets of the server: a queue or a database,
//! say (targets). Their messages take the same way, in one lane for each target.
mod keeper;
pub(super) mod post;
pub mod rules;
mod sender;
pub(super) mod settings;
pub mod targets;

pub(super) use post::{check as check_address, may as may_reach};
pub use settings::{KEEPER, command};
pub(super) use settings::{SERVER, allowed};

use super::copies::{self, Copying};
use super::{Card, Files, TELLS};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::network::proxies::Proxies;
use crate::doors::web_server::lock;
use crate::types::bson::*;
use rules::Rule;
use settings::Address;
use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, LazyLock, Mutex, PoisonError};

/// Begins to tell. `allowed`: addresses that are not public and may be told all the same.
pub fn start(srv: &Arc<Server>, allowed: Proxies) {
    settings::ALLOWED.get_or_init(|| allowed);
    settings::SERVER.get_or_init(|| Arc::downgrade(srv));
    keeper::start(srv);
}

/// A message to one address.
struct Note {
    /// They count up, about as the time does in microseconds. JavaScript can still tell them apart.
    id: i64,
    /// Of the address.
    to: String,
    doc: Vec<u8>,
    /// It is in the collection.
    kept: bool,
}
/// Was the change that a message tells of made?
#[derive(Clone, Copy, PartialEq, Debug)]
enum End {
    Done,
    Not,
    /// The file will show it.
    Unclear,
}
#[derive(Default)]
struct State {
    /// The term in which this member is primary, as far as the messages know. None: it isn't, or nobody has asked.
    term: Option<i64>,
    /// The last number that was given to a message, and the first of this term. Messages before that are for the keeper to look at.
    last: i64,
    first: i64,
    /// Files that are being changed, by bucket and key.
    held: HashMap<(String, String), (Vec<Note>, End)>,
    /// What the keeper has not seen yet.
    news: VecDeque<(Note, End)>,
    lanes: HashMap<String, sender::Lane>,
}
/// Static, as those that begin uploads (uploads.rs) are: only the primary writes, and a server is a process of its own.
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
/// A file is no longer held.
static FREE: Condvar = Condvar::new();
/// There is something for the keeper.
static NEWS: Condvar = Condvar::new();

thread_local! {
    /// `before` has looked after the change that this thread makes now.
    static LOOKED: Cell<bool> = const { Cell::new(false) };
    /// How this thread stores files now, if S3 has a name of its own for it.
    static HOW: Cell<Option<&'static str>> = const { Cell::new(None) };
}
/// While it lives, what this thread stores is told as made so.
pub struct How(());
pub const COPY: &str = "ObjectCreated:Copy";
pub const POST: &str = "ObjectCreated:Post";
pub fn made_by(how: &'static str) -> How {
    HOW.set(Some(how));
    How(())
}
impl Drop for How {
    fn drop(&mut self) {
        HOW.set(None);
    }
}
/// Who is told of the files of a bucket.
enum Ear {
    /// A web address of its own.
    Address(Address),
    /// A target, by a rule.
    Rule(Rule),
}
impl Ear {
    /// Where its messages wait.
    fn lane(&self) -> String {
        match self {
            Ear::Address(a) => a.id.clone(),
            Ear::Rule(r) => targets::lane_of(&r.target),
        }
    }
    /// What it calls the change. `marks`: a file that is deleted now gets a marker.
    fn name(&self, now: Option<&Card>, marks: bool) -> &'static str {
        match (self, now, HOW.get()) {
            // (web addresses have always been told of copies as Put)
            (Ear::Rule(_), Some(_), Some(how)) => how,
            _ => name_of(now, marks),
        }
    }
    fn wants(&self, key: &str, now: Option<&Card>, marks: bool) -> bool {
        match self {
            Ear::Address(a) => a.wants(key, now.is_some()),
            Ear::Rule(r) => r.wants(key, self.name(now, marks)),
        }
    }
}
/// While it lives, nobody else changes the files that messages were written for.
pub(super) struct Telling(Vec<(String, String)>);
impl Drop for Telling {
    fn drop(&mut self) {
        LOOKED.set(false);
        if self.0.is_empty() {
            return;
        }
        let mut s = lock(&STATE);
        for k in &self.0 {
            if let Some((notes, end)) = s.held.remove(k) {
                s.news.extend(notes.into_iter().map(|n| (n, end)));
            }
        }
        drop(s);
        FREE.notify_all();
        NEWS.notify_all();
    }
}

/// The term in which this member is primary. None: it is not.
pub(super) fn term(srv: &Server) -> Option<i64> {
    srv.repl.as_ref().map_or(Some(0), |r| r.primary().then(|| r.term()))
}
/// Runs a command that writes, as Files::write does, but without waiting for other members: what comes after it in the log does that.
pub(super) fn write(files: &mut Files, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    let r = files.ask(|o| {
        f(o);
        o.doc("writeConcern", &doc(|o| o.i32("w", 1)));
    })?;
    match get(&r, b"writeErrors").and_then(|e| e.items().next()) {
        Some(e) => err(opt_int(e.v, "code", 1) as i32, opt_str(e.v, "errmsg").unwrap_or("")),
        None => Ok(r),
    }
}
fn insert(files: &mut Files, notes: &[Note]) -> Res<()> {
    // (a message can have a few KB, as keys are at most 1 KB, and a file has at most ten: a thousand of them are no large command)
    for some in notes.chunks(1000) {
        write(files, |o| {
            o.str("insert", TELLS);
            o.raw(ARRAY, b"documents", &V::array(some.iter().map(|n| V::new(DOC, &n.doc))).b);
        })?;
    }
    Ok(())
}
impl State {
    /// Numbers go on after those that are there already, whoever gave them.
    fn begin(&mut self, files: &mut Files) -> Res<()> {
        let now = term(&files.srv);
        if self.term == now && now.is_some() {
            return Ok(());
        }
        let r = files.ask(|o| {
            o.str("find", TELLS);
            o.doc("sort", &doc(|o| o.i32("_id", -1)));
            o.i32("limit", 1);
            o.bool("singleBatch", true);
        })?;
        let newest = get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().map(|d| opt_int(d.v, "_id", 0))).unwrap_or(0);
        self.last = self.last.max(newest).max(now_ms() * 1000);
        (self.term, self.first) = (now, self.last + 1);
        Ok(())
    }
    fn number(&mut self) -> i64 {
        self.last = (self.last + 1).max(now_ms() * 1000);
        self.last
    }
}

/// The document of a message: for whom, of which file, and what the message says of it. `now`: None if it was deleted.
fn message(id: i64, to: &Ear, bucket: &str, key: &str, what: &str, now: Option<&Card>) -> Vec<u8> {
    doc(|o| {
        o.i64("_id", id);
        o.str("t", &to.lane());
        if let Ear::Rule(r) = to {
            o.str("r", &r.id);
        }
        o.str("b", bucket);
        o.str("k", key);
        o.str("what", what);
        o.date("at", now_ms());
        if let Some(c) = now {
            o.i64("n", c.size as i64);
            o.str("e", &c.etag);
            if !c.version.is_empty() {
                o.str("v", &c.version);
            }
            // (by these the keeper knows the card again)
            o.date("stored", c.at);
            if let Some(id) = c.first() {
                o.raw(OID, b"blob", &id);
            }
        }
    })
}
/// The message that this version was deleted for good.
fn last_message(id: i64, to: &Ear, gone: &Card) -> Vec<u8> {
    let d = message(id, to, &gone.bucket, &gone.key, name_of(None, false), None);
    doc(|o| {
        iter(&d).for_each(|e| o.el(&e));
        o.str("v", gone.version_id());
    })
}
/// What S3 calls it. `versions`: the bucket keeps old ones, so a file that is deleted only gets a marker.
fn name_of(now: Option<&Card>, versions: bool) -> &'static str {
    match now {
        Some(c) if c.etag.contains('-') => "ObjectCreated:CompleteMultipartUpload",
        Some(_) => "ObjectCreated:Put",
        None if versions => "ObjectRemoved:DeleteMarkerCreated",
        None => "ObjectRemoved:Delete",
    }
}
/// Those of a bucket that are told, and whether it keeps versions. `bucket`: its document.
fn ears(bucket: Option<&[u8]>) -> (Vec<Ear>, bool) {
    let Some(b) = bucket else { return (vec![], false) };
    let addresses = settings::addresses(b).into_iter().filter(|a| a.on).map(Ear::Address);
    (addresses.chain(rules::of(b).into_iter().map(Ear::Rule)).collect(), opt_str(b, "versions").is_some())
}

/// Has to be called right before the write that changes the cards of these files, and what it returns kept until after `changed`. A card:
/// it is stored. None: the file is deleted. An error here is no reason not to store a file: then `changed` does what can still be done.
/// (Whoever keeps copies of these files, copies.rs, hears of it here, too.)
pub(super) fn before(files: &mut Files, bucket: &str, all: &[(&str, Option<&Card>)]) -> (Telling, Copying) {
    both(files, bucket, all, None)
}
/// The same where a version of a file is deleted for good. `now`: if it was the newest, the one before it, which is there again then.
/// (Nobody calls `changed` for an older one: the keeper sees whether it is gone.)
pub(super) fn before_end(files: &mut Files, gone: &Card, now: Option<&Card>) -> (Telling, Copying) {
    both(files, &gone.bucket, &[(&gone.key, now)], Some(gone))
}
fn both(files: &mut Files, bucket: &str, all: &[(&str, Option<&Card>)], gone: Option<&Card>) -> (Telling, Copying) {
    let Ok(d) = files.bucket(bucket) else { return (Telling(vec![]), Copying::none()) };
    let told = announce(files, d.as_deref(), bucket, all, gone);
    (told, copies::before(files, d.as_deref(), bucket, all.iter().map(|k| k.0)))
}
fn announce(files: &mut Files, d: Option<&[u8]>, bucket: &str, all: &[(&str, Option<&Card>)], gone: Option<&Card>) -> Telling {
    // (made only where it is returned, as its end has a meaning)
    let none = || Telling(vec![]);
    let (to, versions) = ears(d);
    LOOKED.set(true);
    if to.is_empty() {
        return none();
    }
    // (a version that goes for good leaves no marker)
    let marks = versions && gone.is_none();
    let wanted = |key: &str, now: Option<&Card>| to.iter().any(|a| a.wants(key, now, marks));
    let mut all: Vec<_> = all.iter().filter(|(k, now)| wanted(k, *now)).collect();
    // to delete what is not there is no news (of many, all are there)
    if let [(key, None)] = all[..]
        && gone.is_none()
        && matches!(files.card(bucket, key), Ok(None))
    {
        all.clear();
    }
    if all.is_empty() {
        return none();
    }
    let keys: Vec<_> = all.iter().map(|(k, _)| (bucket.to_string(), k.to_string())).collect();
    let mut s = lock(&STATE);
    while keys.iter().any(|k| s.held.contains_key(k)) {
        s = FREE.wait(s).unwrap_or_else(PoisonError::into_inner);
    }
    if s.begin(files).is_err() {
        LOOKED.set(false);
        return none();
    }
    let mut notes = vec![];
    for (key, now) in &all {
        for a in to.iter().filter(|a| a.wants(key, *now, marks)) {
            let id = s.number();
            let doc = match gone.filter(|_| now.is_none()) {
                Some(g) => last_message(id, a, g),
                None => message(id, a, bucket, key, a.name(*now, marks), *now),
            };
            notes.push(Note { id, to: a.lane(), doc, kept: true });
        }
    }
    keys.iter().for_each(|k| _ = s.held.insert(k.clone(), (vec![], End::Unclear)));
    drop(s);
    // (from here on the files are held)
    let told = Telling(keys);
    let kept = insert(files, &notes).is_ok();
    let mut s = lock(&STATE);
    for mut n in notes {
        n.kept = kept;
        let at = (bucket.to_string(), opt_str(&n.doc, "k").unwrap_or("").to_string());
        if let Some(h) = s.held.get_mut(&at) {
            h.0.push(n);
        }
    }
    told
}
/// See Files::changed. Must not wait: whoever stores a file does.
pub(super) fn changed(files: &mut Files, was: Option<&Card>, now: Option<&Card>) {
    let Some(c) = now.or(was) else { return };
    // new tags on the same file are no new file
    let same = was.zip(now).is_some_and(|(a, b)| (a.at, a.first(), &a.etag) == (b.at, b.first(), &b.etag));
    if LOOKED.get() {
        let mut s = lock(&STATE);
        // (most buckets tell nobody)
        if !s.held.is_empty()
            && let Some(h) = s.held.get_mut(&(c.bucket.clone(), c.key.clone()))
        {
            h.1 = if same { End::Not } else { End::Done };
        }
        return;
    }
    if same {
        return;
    }
    // Nobody has called `before`, or it couldn't do anything: the message begins its life now.
    let Ok(d) = files.bucket(&c.bucket) else { return };
    let to = ears(d.as_deref()).0;
    let to: Vec<_> = to.iter().filter(|a| a.wants(&c.key, now, false)).collect();
    if to.is_empty() {
        return;
    }
    let mut s = lock(&STATE);
    if s.begin(files).is_ok() {
        for a in to {
            let id = s.number();
            let n = Note { id, to: a.lane(), doc: message(id, a, &c.bucket, &c.key, a.name(now, false), now), kept: false };
            s.news.push_back((n, End::Done));
        }
        NEWS.notify_all();
    }
}

//! Keeps a copy of the files of a bucket on another server that speaks S3: another KalkiDB, MinIO, Amazon. A bucket can have several
//! such places (settings.rs), each with rules that say which files it gets.
//!
//! What has to be copied is not a list of changes but of files: a mark in the collection COPIES says that the file of this key may differ
//! at that place. Whoever works through the marks (sync.rs) looks at the file as it is then, and makes the other side the same. So marks
//! can be there for nothing, a file that changes ten times while the other side is away is sent once, and after any crash it is enough
//! that the mark is there:
//!
//! 1. `before` writes the mark, and holds the key. The log keeps the order of writes, here and on other members, so wherever the new card
//!    is, its mark is too.
//! 2. The card is written, and the key is let go. Nobody copies a file while its key is held: it would send the old one and take the mark
//!    away.
//! 3. A copier sends the file, and takes the mark away if it still has the number that it had before the file was read. Each change
//!    gives the mark a new one.
//!
//! A request that nobody has answered may still be carried out long after it was given up: the other side hung, or it was sent by a member that
//! is not primary any more. So each one says what it expects to find there, for those servers that heed this (remote.rs), and a mark that may
//! have had such a request stays for a while, in which the file there is looked at again and again (keeper.rs).
//!
//! A full disk takes no marks, but it still deletes files. Those marks wait in memory until there is room.
//!
//! Two servers can copy to each other. What comes from a copier says so in a header (REPLICA), and is not marked: so nothing goes in circles.
mod keeper;
mod remote;
mod settings;
mod sync;
mod whole;

pub use settings::{Rule, Target, command, is_keeper, rules_of, set_rules, targets};

use super::events::{self, term};
use super::{COPIES, Card, Files};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::network::proxies::Proxies;
use crate::doors::web_server::lock;
use crate::types::bson::*;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Condvar, LazyLock, Mutex};

/// The header of a request that comes from a copier.
pub const REPLICA: &str = "x-kalkidb-replica";

/// Begins to copy. `allowed`: addresses that are not public and may get copies all the same.
pub fn start(srv: &Arc<Server>, allowed: Proxies) {
    settings::ALLOWED.get_or_init(|| allowed);
    settings::SERVER.get_or_init(|| Arc::downgrade(srv));
    keeper::start(srv);
}

#[derive(Default)]
struct State {
    /// The term in which this member is primary, as far as the marks know.
    term: Option<i64>,
    /// The last number that a mark was given.
    last: i64,
    /// Files that are being changed, by bucket and key, and by how many.
    held: HashMap<(String, String), usize>,
    /// Numbers of marks that are not written yet. Copiers read only marks below them, as they never look back.
    unwritten: BTreeSet<i64>,
    /// Marks that could not be written: the place and the key.
    late: HashSet<(String, String)>,
    /// Places that have something new to do.
    news: HashSet<String>,
    /// The settings of a bucket were changed.
    changed: bool,
}
/// Static, as in events.rs: only the primary writes, and a server is a process of its own.
static STATE: LazyLock<Mutex<State>> = LazyLock::new(Mutex::default);
/// A key is no longer held.
static FREE: Condvar = Condvar::new();
/// The field of a mark that says that the file is held no longer here, so that it is let go there too.
const FREED: &str = "f";
/// The number that a mark had when it was made. It stays when the mark gets newer numbers: so long there has been one.
const SINCE: &str = "a";
/// There is something for the keeper.
static NEWS: Condvar = Condvar::new();
/// So many marks wait in memory at most.
const MOST_LATE: usize = 100_000;

/// While it lives, nobody copies the files that were marked.
pub(super) struct Copying {
    keys: Vec<(String, String)>,
    to: HashSet<String>,
}
impl Copying {
    pub(super) fn none() -> Copying {
        Copying { keys: vec![], to: HashSet::new() }
    }
}
impl Drop for Copying {
    fn drop(&mut self) {
        if self.keys.is_empty() {
            return;
        }
        let mut s = lock(&STATE);
        for k in &self.keys {
            if let Some(n) = s.held.get_mut(k) {
                *n -= 1;
                if *n == 0 {
                    s.held.remove(k);
                }
            }
        }
        s.news.extend(self.to.drain());
        drop(s);
        FREE.notify_all();
        NEWS.notify_one();
    }
}
impl State {
    /// Numbers go on after those that are there already, whoever gave them.
    fn begin(&mut self, files: &mut Files) -> Res<()> {
        let now = term(&files.srv);
        if self.term == now && now.is_some() {
            return Ok(());
        }
        let r = files.ask(|o| {
            o.str("find", COPIES);
            o.doc("sort", &doc(|o| o.i32("n", -1)));
            o.i32("limit", 1);
            o.bool("singleBatch", true);
        })?;
        let newest = get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().map(|d| opt_int(d.v, "n", 0))).unwrap_or(0);
        self.last = self.last.max(newest);
        self.term = now;
        Ok(())
    }
    /// Every mark that will ever have a smaller number is written. Without a limit at the last number given, a copier could see the
    /// second of two marks that are written right now, go on after it, and never see the first.
    fn settled(&mut self, files: &mut Files) -> Res<i64> {
        self.begin(files)?;
        Ok(self.unwritten.first().copied().unwrap_or(self.last + 1))
    }
    fn number(&mut self) -> i64 {
        self.last = (self.last + 1).max(now_ms() * 1000);
        self.last
    }
}
/// The _id of a mark.
fn id_of(to: &str, key: &str) -> String {
    format!("{to}/{key}")
}
/// Writes marks for these places and keys. Those that can't be written are noted for later, unless whoever calls this `cares` for them
/// itself: then that is an error.
fn mark(files: &mut Files, all: &[(String, String)], cares: bool) -> Res<()> {
    // (a mark can have 2 KB, so 500 of them are no large command)
    for some in all.chunks(500) {
        let mut s = lock(&STATE);
        s.begin(files)?;
        let numbers: Vec<i64> = some.iter().map(|_| s.number()).collect();
        s.unwritten.extend(&numbers);
        drop(s);
        let one = |(to, key): &(String, String), n: i64| {
            let set = doc(|o| {
                o.str("t", to);
                o.str("k", key);
                o.i64("n", n);
            });
            doc(|o| {
                o.doc("q", &doc(|o| o.str("_id", &id_of(to, key))));
                let u = doc(|o| {
                    o.doc("$set", &set);
                    o.doc("$setOnInsert", &doc(|o| o.i64(SINCE, n)));
                });
                o.doc("u", &u);
                o.bool("upsert", true);
            })
        };
        let r = events::write(files, |o| {
            o.str("update", COPIES);
            o.raw(ARRAY, b"updates", &V::array(some.iter().zip(&numbers).map(|(m, n)| V::own(DOC, one(m, *n)))).b);
            o.bool("ordered", false);
        });
        let mut s = lock(&STATE);
        numbers.iter().for_each(|n| _ = s.unwritten.remove(n));
        if cares {
            r.as_ref().map_err(Err::clone)?;
        } else if r.is_err() {
            let room = MOST_LATE.saturating_sub(s.late.len());
            s.late.extend(some.iter().take(room).cloned());
        }
        s.news.extend(some.iter().map(|m| m.0.clone()));
    }
    Ok(())
}
/// Has to be called right before a write that may change these files, and what it returns kept until that is done. `d`: the document of
/// their bucket.
pub(super) fn before<'k>(files: &mut Files, d: Option<&[u8]>, bucket: &str, keys: impl Iterator<Item = &'k str>) -> Copying {
    let to = d.map(targets).unwrap_or_default();
    if to.is_empty() || files.replica {
        return Copying::none();
    }
    let (mut held, mut marks) = (vec![], vec![]);
    for key in keys {
        let n = marks.len();
        marks.extend(to.iter().filter(|t| t.may_want(key)).map(|t| (t.id.clone(), key.to_string())));
        if marks.len() > n {
            held.push((bucket.to_string(), key.to_string()));
        }
    }
    if marks.is_empty() {
        return Copying::none();
    }
    let mut s = lock(&STATE);
    held.iter().for_each(|k| *s.held.entry(k.clone()).or_default() += 1);
    drop(s);
    let copying = Copying { keys: held, to: marks.iter().map(|m| m.0.clone()).collect() };
    if mark(files, &marks, false).is_err() {
        lock(&STATE).late.extend(marks);
    }
    copying
}

/// Notes that the hold of this file is taken off, in its marks that `before` has just written. Without that a hold there stays: someone else may
/// have set it.
pub(super) fn freed(files: &mut Files, d: Option<&[u8]>, key: &str) -> Res<()> {
    let to: Vec<Target> = d.map(targets).unwrap_or_default().into_iter().filter(|t| t.may_want(key)).collect();
    if to.is_empty() || files.replica {
        return Ok(());
    }
    let one = |t: &Target| {
        doc(|o| {
            o.doc("q", &doc(|o| o.str("_id", &id_of(&t.id, key))));
            o.doc("u", &doc(|o| o.doc("$set", &doc(|o| o.bool(FREED, true)))));
        })
    };
    let all = V::array(to.iter().map(|t| V::own(DOC, one(t)))).b;
    events::write(files, |o| {
        o.str("update", COPIES);
        o.raw(ARRAY, b"updates", &all);
    })
    .map(|_| ())
}

/// How far the copies of a file are, in S3's word for it. None: nobody copies it. `d`: the document of its bucket.
pub fn status(files: &mut Files, d: &[u8], card: &Card) -> Option<&'static str> {
    const RANKS: [&str; 3] = ["COMPLETED", "PENDING", "FAILED"];
    let mut worst = None;
    for t in targets(d).iter().filter(|t| t.rule_for(&card.key, Some(&card.tags)).is_some()) {
        let waits = files.find_one(COPIES, &doc(|o| o.str("_id", &id_of(&t.id, &card.key)))).ok()?.is_some();
        let now = if waits {
            if keeper::fails(&t.id, &card.key) { 2 } else { 1 }
        } else if card.at < t.since {
            // it was here before the copies were: only a comparison of all files has looked at it
            match whole::reached(files, &t.id) {
                _ if !t.whole => continue,
                Ok(None) => 0,
                Ok(Some(at)) if at >= card.key => 0,
                _ => 1,
            }
        } else {
            0
        };
        worst = worst.max(Some(now));
    }
    worst.map(|w| RANKS[w])
}

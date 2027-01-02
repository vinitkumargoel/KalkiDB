//! What is in cheaper storage, whether a file needs it or not: one document for each object, {_id: its name, t: the tier, b, k: the file, n:
//! its length, at: when it was begun}. `there`: a card names it. `gone`: since then none does. `u`: the upload in parts that makes it.
//!
//! An object is deleted there only if it is `gone` for long enough, and no card is found that names it. The one who lets a card go says so.
//! If that was cut off, or a move was, `sweep` finds it: it looks for the card of each object, first among the files and then among the
//! versions, for the reasons that tend.rs gives.
//!
//! A server that was restored from a backup has the same names as the one that the backup is of. If that one still runs, neither may delete
//! what the other needs. So on a restored one all is `held`: files are read from there, and nothing is moved or deleted there, until
//! someone who knows says "takeOver".
use super::super::{locks, rules};
use super::super::{Card, DB, Files, OBJECTS, VERSIONS};
use super::settings::{self, Tier};
use crate::base::clock::dated_with_care;
use crate::base::err::*;
use crate::base::report::say;
use crate::doors::web_server::lock;
use crate::types::bson::*;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const MOVED: &str = "moved";
/// The document that says that nothing may be changed there. (Names of objects have a slash.)
const HELD: &str = "held";
const BATCH: usize = 1000;
/// Objects that are being made just now.
static MAKING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);

/// An object that is being made. While this is there, no sweep takes it.
pub(super) struct Making(pub String);
impl Drop for Making {
    fn drop(&mut self) {
        lock(&MAKING).remove(&self.0);
    }
}
#[derive(Clone, Copy, Default)]
pub(super) struct Counts {
    pub files: i64,
    pub bytes: i64,
    /// Those that no file needs any more.
    pub leaving: i64,
}
fn index(name: &str, key: &str, sparse: bool) -> V<'static> {
    V::own(
        DOC,
        doc(|o| {
            o.doc("key", &doc(|o| o.i32(key, 1)));
            o.str("name", name);
            if sparse {
                o.bool("sparse", true);
            }
        }),
    )
}
/// Sees to it that the indexes are there, with which the card of an object is found.
pub(super) fn prepare(files: &mut Files) -> Res<()> {
    files.prepare()?;
    let mut all = vec![(MOVED, vec![index("gone", "gone", true), index("tier", "t", false)]), (OBJECTS, vec![index("far", "far.o", true)])];
    // (this collection is made by those who need it: versions.rs)
    if files.srv.db.coll(&format!("{DB}.{VERSIONS}"))?.is_some() {
        all.push((VERSIONS, vec![index("far", "far.o", true)]));
    }
    for (coll, i) in all {
        files.write(|o| {
            o.str("createIndexes", coll);
            o.raw(ARRAY, b"indexes", &V::array(i).b);
        })?;
    }
    Ok(())
}
fn list<'a>(names: impl Iterator<Item = &'a str>) -> Vec<u8> {
    doc(|o| o.raw(ARRAY, b"$in", &V::array(names.map(V::str)).b))
}
fn missing(o: &mut Vec<u8>, key: &str) {
    o.doc(key, &doc(|o| o.bool("$exists", false)));
}
/// Changes the documents of these objects.
fn change(files: &mut Files, names: &[&str], update: &[u8]) -> Res<()> {
    for some in names.chunks(BATCH) {
        let one = doc(|o| {
            o.doc("q", &doc(|o| o.doc("_id", &list(some.iter().copied()))));
            o.doc("u", update);
            o.bool("multi", true);
        });
        files.write(|o| {
            o.str("update", MOVED);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })?;
    }
    Ok(())
}
fn is_there() -> Vec<u8> {
    doc(|o| {
        o.doc("$set", &doc(|o| o.bool("there", true)));
        o.doc("$unset", &doc(|o| o.i32("gone", 1)));
    })
}
impl Files {
    /// No card names these objects any more. (If this fails, the sweep finds them.)
    pub(in crate::doors::files) fn not_needed(&mut self, names: &[&str]) {
        if !names.is_empty() {
            let unclear = self.unclear;
            _ = change(self, names, &doc(|o| o.doc("$set", &doc(|o| o.date("gone", dated_with_care())))));
            // (this says something of the card)
            self.unclear = unclear;
        }
    }
}
/// Writes down that there will be an object with this name for this file.
pub(super) fn begin(files: &mut Files, tier: &str, name: String, card: &Card) -> Res<Making> {
    lock(&MAKING).insert(name.clone());
    let making = Making(name);
    let new = doc(|o| {
        o.str("_id", &making.0);
        o.str("t", tier);
        o.str("b", &card.bucket);
        o.str("k", &card.key);
        o.i64("n", card.size as i64);
        o.date("at", dated_with_care());
    });
    files.write(|o| {
        o.str("insert", MOVED);
        o.raw(ARRAY, b"documents", &V::array([V::own(DOC, new)]).b);
    })?;
    Ok(making)
}
pub(super) fn in_parts(files: &mut Files, name: &str, upload: &str) -> Res<()> {
    change(files, &[name], &doc(|o| o.doc("$set", &doc(|o| o.str("u", upload)))))
}
pub(super) fn done(files: &mut Files, name: &str) {
    _ = change(files, &[name], &is_there());
}

// ---- looking ----

/// Is there anything in this tier, or left to be deleted there?
pub(super) fn is_used(files: &mut Files, tier: &str) -> Res<bool> {
    Ok(files.find_one(MOVED, &doc(|o| o.str("t", tier)))?.is_some())
}
/// The name of an object that a file needs there.
pub(super) fn one_of(files: &mut Files, tier: &str) -> Res<Option<String>> {
    let d = files.find_one(
        MOVED,
        &doc(|o| {
            o.str("t", tier);
            o.bool("there", true);
            missing(o, "gone");
        }),
    )?;
    Ok(d.and_then(|d| opt_str(&d, "_id").map(String::from)))
}
pub(super) fn counts(files: &mut Files) -> Res<HashMap<String, Counts>> {
    let mut all: HashMap<String, Counts> = HashMap::new();
    for gone in [false, true] {
        let r = files.ask(|o| {
            o.str("aggregate", MOVED);
            let fits = doc(|o| {
                if gone {
                    o.doc("gone", &doc(|o| o.bool("$exists", true)))
                } else {
                    o.bool("there", true);
                    missing(o, "gone");
                }
            });
            let group = doc(|o| {
                o.str("_id", "$t");
                o.doc("n", &doc(|o| o.i32("$sum", 1)));
                o.doc("bytes", &doc(|o| o.str("$sum", "$n")));
            });
            o.raw(ARRAY, b"pipeline", &V::array([V::own(DOC, doc(|o| o.doc("$match", &fits))), V::own(DOC, doc(|o| o.doc("$group", &group)))]).b);
            o.doc("cursor", &doc(|o| o.i32("batchSize", 1000)));
        })?;
        for d in get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()) {
            let c = all.entry(opt_str(d.v, "_id").unwrap_or("").into()).or_default();
            if gone { c.leaving = opt_int(d.v, "n", 0) } else { (c.files, c.bytes) = (opt_int(d.v, "n", 0), opt_int(d.v, "bytes", 0)) }
        }
    }
    Ok(all)
}
fn find(files: &mut Files, filter: &[u8], most: usize) -> Res<Vec<Vec<u8>>> {
    let r = files.ask(|o| {
        o.str("find", MOVED);
        o.doc("filter", filter);
        o.i32("limit", most as i32);
        o.i32("batchSize", most as i32);
        o.bool("singleBatch", true);
    })?;
    Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect())
}
fn name_of(d: &[u8]) -> &str {
    opt_str(d, "_id").unwrap_or("")
}
/// Those of these objects that a card names.
fn named(files: &mut Files, names: &[&str]) -> Res<HashSet<String>> {
    let mut all = HashSet::new();
    // (in this order: tend.rs says why)
    for coll in [OBJECTS, VERSIONS] {
        let left: Vec<&str> = names.iter().copied().filter(|n| !all.contains(*n)).collect();
        if left.is_empty() {
            break;
        }
        let r = files.ask(|o| {
            o.str("find", coll);
            o.doc("filter", &doc(|o| o.doc("far.o", &list(left.iter().copied()))));
            o.doc("projection", &doc(|o| o.i32("far.o", 1)));
            // (a version and its double have the same)
            o.i32("limit", 2 * BATCH as i32);
            o.i32("batchSize", 2 * BATCH as i32);
            o.bool("singleBatch", true);
        })?;
        let Some(some) = get(opt_doc(&r, "cursor"), b"firstBatch").filter(|b| b.t == ARRAY) else { return bad(format!("a list in {DB} has no end")) };
        all.extend(some.items().filter_map(|d| opt_str(opt_doc(d.v, "far"), "o").map(String::from)));
    }
    Ok(all)
}

// ---- deleting ----

pub(super) fn are_held(files: &mut Files) -> Res<bool> {
    Ok(files.find_one(MOVED, &doc(|o| o.str("_id", HELD)))?.is_some())
}
/// This server was restored: nothing goes to the tiers, and nothing goes there, before someone says so.
pub(super) fn hold(files: &mut Files) -> Res<()> {
    if are_held(files)? || files.find_one(MOVED, EMPTY)?.is_none() {
        return Ok(());
    }
    files.write(|o| {
        o.str("insert", MOVED);
        o.raw(ARRAY, b"documents", &V::array([V::own(DOC, doc(|o| o.str("_id", HELD)))]).b);
    })?;
    say(
        'W',
        "STORAGE",
        "this server was restored from a backup, and has files in cheaper storage. They are read from there, but nothing is moved or deleted there, as the server that the backup is of may still need it. If that one is gone, press \"Take over\" on the dashboard's page Buckets, or run manageFileTiers: \"takeOver\"",
    );
    Ok(())
}
pub(super) fn take_over(files: &mut Files) -> Res<()> {
    files.delete(MOVED, &doc(|o| o.str("_id", HELD)), 1)
}
/// What was written down while a clock was ahead isn't from a time that has not come yet: it would stay, and cost, until then.
fn no_later(files: &mut Files) -> Res<()> {
    let now = dated_with_care();
    for field in ["gone", "at"] {
        let one = doc(|o| {
            o.doc("q", &doc(|o| o.doc(field, &doc(|o| o.date("$gt", now + rules::day())))));
            o.doc("u", &doc(|o| o.doc("$set", &doc(|o| o.date(field, now)))));
            o.bool("multi", true);
        });
        files.write(|o| {
            o.str("update", MOVED);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })?;
    }
    Ok(())
}
/// Marks what no card names as gone, of all objects or only of those whose move did not come to its end. `margin`: how old they have to be.
pub(super) fn sweep(files: &mut Files, all: bool, margin: Duration) -> Res<()> {
    no_later(files)?;
    let (before, mut last) = (locks::now() - margin.as_millis() as i64, String::new());
    loop {
        let some = files.ask(|o| {
            o.str("find", MOVED);
            o.doc(
                "filter",
                &doc(|o| {
                    o.doc("_id", &doc(|o| o.str("$gt", &last)));
                    o.doc("at", &doc(|o| o.date("$lt", before)));
                    missing(o, "gone");
                    if !all {
                        missing(o, "there");
                    }
                }),
            );
            o.doc("sort", &doc(|o| o.i32("_id", 1)));
            o.doc("projection", &doc(|o| o.i32("there", 1)));
            o.i32("limit", BATCH as i32);
            o.i32("batchSize", BATCH as i32);
            o.bool("singleBatch", true);
        })?;
        let some: Vec<Vec<u8>> = get(opt_doc(&some, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect();
        let Some(end) = some.last() else { return Ok(()) };
        last = name_of(end).into();
        // (asked before the cards are read: one that is ready meanwhile was being made then)
        let making = lock(&MAKING).clone();
        let names: Vec<&str> = some.iter().map(|d| name_of(d)).filter(|n| !making.contains(*n)).collect();
        let needed = named(files, &names)?;
        let (stay, go): (Vec<&str>, Vec<&str>) = names.into_iter().partition(|n| needed.contains(*n));
        let new: Vec<&str> = some.iter().filter(|d| !opt_bool(d, "there", false)).map(|d| name_of(d)).filter(|n| stay.contains(n)).collect();
        change(files, &new, &is_there())?;
        files.not_needed(&go);
        if some.len() < BATCH {
            return Ok(());
        }
    }
}
/// Deletes some of what is not needed any more in this tier. `before`: what was gone by then can go. True: there may be more.
pub(super) fn clear(files: &mut Files, tier: &Tier, before: i64) -> Res<bool> {
    let some = find(
        files,
        &doc(|o| {
            o.str("t", &tier.name);
            o.doc("gone", &doc(|o| o.date("$lte", before)));
        }),
        BATCH,
    )?;
    let names: Vec<&str> = some.iter().map(|d| name_of(d)).collect();
    if names.is_empty() {
        return Ok(false);
    }
    // (what is deleted there can't be had back, so nobody's word is taken for it)
    let needed = named(files, &names)?;
    let back: Vec<&str> = names.iter().copied().filter(|n| needed.contains(*n)).collect();
    change(files, &back, &is_there())?;
    let Some(cloud) = settings::cloud(&files.srv, &tier.name)? else { return Ok(false) };
    let (mut done, mut failed) = (vec![], None);
    for d in some.iter().filter(|d| !needed.contains(name_of(d))) {
        let name = name_of(d);
        let r = opt_str(d, "u").map_or(Ok(()), |u| cloud.give_up(name, u)).and_then(|()| cloud.delete(name));
        match r {
            Ok(()) => done.push(name),
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
        if files.srv.quit.load(std::sync::atomic::Ordering::Acquire) {
            break;
        }
    }
    if !done.is_empty() {
        files.delete(MOVED, &doc(|o| o.doc("_id", &list(done.iter().copied()))), 0)?;
    }
    match failed {
        Some(e) => err(HOST_UNREACHABLE, super::told(&e)),
        None => Ok(some.len() == BATCH),
    }
}
/// Before which moment what is gone can be deleted in this tier: not what a backup of this server may still bring back. None: nobody knows.
pub(super) fn before(files: &Files, tier: &Tier, margin: Duration) -> Option<i64> {
    // (one that is set ahead for a moment must not end what is kept: what goes there can't be had back)
    let now = locks::now();
    let own = now - (margin.as_millis() as i64).max(tier.keep_days * rules::day());
    match files.srv.saving.get() {
        // (a file that went before the first moment that can be restored is in none of them)
        Some(s) => s.moments().ok()?.into_iter().map(|m| m.0).min().map(|first| own.min(first)),
        None => Some(own),
    }
}

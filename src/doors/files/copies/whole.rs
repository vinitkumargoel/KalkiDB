//! Compares all files of a bucket with those of the other side, and marks those that differ: when copying begins, for what was there
//! before, and when somebody asks for it. It goes through both lists side by side, so what is right already costs next to nothing.
//!
//! How far it is stands in the collection of the marks, so it goes on there after a restart. Files that only the other side has are left
//! alone, whatever the rules say of deletes: they may be somebody else's.
use super::keeper::Lane;
use super::remote::Wrong;
use super::sync::same_content;
use super::{COPIES, events, keeper, mark};
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::doors::files::{Files, Wanted};
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Files that are compared at a time.
const PAGE: usize = 1000;
/// It waits while so many marks do.
const AHEAD: i64 = 2000;
/// If the other side has so many pages more in between, each file of ours is looked at by itself.
const PAGES: usize = 5;

/// The _id of the document that says how far it is. (No mark has one like that: the ids of places are numbers.)
pub(super) fn name(id: &str) -> String {
    format!("whole/{id}")
}
fn set(files: &mut Files, id: &str, at: &str, seen: i64) -> Res<()> {
    let to = doc(|o| {
        o.str("at", at);
        o.i64("seen", seen);
        // (who begins anew is told from who goes on)
        o.raw(OID, b"run", &new_oid());
    });
    let one = doc(|o| {
        o.doc("q", &doc(|o| o.str("_id", &name(id))));
        o.doc("u", &to);
        o.bool("upsert", true);
    });
    events::write(files, |o| {
        o.str("update", COPIES);
        o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
    })?;
    Ok(())
}
/// Has all files of a place compared, from the first one.
pub(super) fn begin(files: &mut Files, id: &str) -> Res<()> {
    set(files, id, "", 0)
}
fn state(files: &mut Files, id: &str) -> Res<Option<Vec<u8>>> {
    files.find_one(COPIES, &doc(|o| o.str("_id", &name(id))))
}
/// Up to which key all have been compared. None: nothing is being compared.
pub(super) fn reached(files: &mut Files, id: &str) -> Res<Option<String>> {
    Ok(state(files, id)?.map(|d| opt_str(&d, "at").unwrap_or("").into()))
}
/// How many have been compared so far.
pub(super) fn seen(files: &mut Files, id: &str) -> Res<Option<i64>> {
    Ok(state(files, id)?.map(|d| opt_int(&d, "seen", 0)))
}

/// Does what there is to do. False: not all of it, so it has to be called again.
pub(super) fn run(srv: &Arc<Server>, l: &Lane) -> bool {
    let mut files = Files::lasting(srv);
    while l.goes_on(srv) && !l.is_down() {
        match step(&mut files, l) {
            Ok(true) => {}
            Ok(false) => return true,
            Err(Wrong::Down(why) | Wrong::File(why)) => {
                l.failed(why);
                return false;
            }
            Err(Wrong::Later) => std::thread::sleep(Duration::from_secs(1)),
        }
    }
    false
}
/// Compares some. False: there are no more.
fn step(files: &mut Files, l: &Lane) -> Result<bool, Wrong> {
    let here = |_: Err| Wrong::Later;
    let id = &l.to.id;
    let Some(d) = state(files, id).map_err(here)? else { return Ok(false) };
    if keeper::waiting(files, id).map_err(here)? > AHEAD {
        std::thread::sleep(Duration::from_millis(500));
        return Ok(true);
    }
    let after = opt_str(&d, "at").unwrap_or("").to_string();
    let page = files.list(&l.bucket, &Wanted { prefix: l.to.prefix(), after: &after, most: PAGE, ..Wanted::default() }).map_err(here)?;
    // (the tags are not in the list: whoever copies looks at them)
    let ours: Vec<_> = page.files.iter().filter(|c| l.to.rules.iter().any(|r| r.on && c.key.starts_with(&r.prefix))).collect();
    if let (Some(first), Some(last)) = (ours.first(), ours.last()) {
        let theirs = theirs(l, if after.is_empty() { "" } else { &after }, &first.key, &last.key)?;
        let differ = |k: &str, c: &crate::doors::files::Card| theirs.as_ref().is_none_or(|t| t.get(k).is_none_or(|(size, etag)| !same_content(c, *size, etag)));
        let marks: Vec<_> = ours.iter().filter(|c| differ(&c.key, c)).map(|c| (id.clone(), c.key.clone())).collect();
        mark(files, &marks, true).map_err(here)?;
    }
    let seen = opt_int(&d, "seen", 0) + ours.len() as i64;
    // (somebody may have it begin anew meanwhile)
    let same = doc(|o| {
        o.str("_id", &name(id));
        get(&d, b"run").iter().for_each(|r| o.el(r));
    });
    if files.find_one(COPIES, &same).map_err(here)?.is_none() {
        return Ok(true);
    }
    match page.next {
        Some(at) => set(files, id, &at, seen).map(|()| true).map_err(here),
        None => {
            let one = doc(|o| {
                o.doc("q", &same);
                o.i32("limit", 1);
            });
            let r = events::write(files, |o| {
                o.str("delete", COPIES);
                o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
            });
            crate::base::report::say('I', "STORAGE", &format!("bucket {}: {seen} files were compared with the copy at {}", l.bucket, l.to.url));
            r.map(|_| true).map_err(here)
        }
    }
}
/// What the other side has between these keys. None: too much that we don't have.
type Theirs = Option<HashMap<String, (u64, String)>>;
fn theirs(l: &Lane, after: &str, first: &str, last: &str) -> Result<Theirs, Wrong> {
    let there = l.there.as_ref().map_err(|e| Wrong::Down(e.clone()))?;
    let (mut all, mut at) = (HashMap::new(), after.to_string());
    for _ in 0..PAGES {
        let (page, more) = there.list(l.to.prefix(), &at)?;
        let end = page.last().map(|p| p.0.clone());
        all.extend(page.into_iter().filter(|p| p.0[..] >= *first && p.0[..] <= *last).map(|(k, size, etag)| (k, (size, etag))));
        match end {
            Some(e) if more && e[..] < *last && e != at => at = e,
            _ => return Ok(Some(all)),
        }
    }
    Ok(None)
}

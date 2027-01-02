//! The page "Files": buckets and the files in them (doors/files). Lists and small things go as BSON, like all else that the pages ask for.
//! The content of a file goes as it is, both ways, at /file?bucket=..&key=.. (content.rs)
//!
//! Whoever may read the database of the cards sees files, and whoever may write to it changes them here: only the server itself does
//! write there, so this right means nothing else. Others see and change what they were given (who.rs).
mod change;
mod content;
mod find;
mod parts;
mod past;
pub(super) mod who;
mod query;
mod zip;

pub(super) use content::{send, take};

use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::report;
use crate::commands::cmd::{Server, Session};
use crate::commands::rights::On;
use crate::doors::files::public::Public;
use crate::doors::files::{BUCKETS, Card, DB, Files, Keep, OBJECTS, Wanted, locks};
use crate::doors::run;
use crate::doors::s3;
use crate::doors::s3::allow::Act;
use crate::types::bson::*;
use content::View;
use std::sync::Arc;
use std::time::{Duration, Instant};
use who::May;

/// Files and folders on a page.
const PAGE: usize = 200;
/// How many files can be asked about or deleted at a time.
const MOST_AT_ONCE: usize = 1000;
/// A look for folders among many that aren't shown ends after this time.
const LONG: Duration = Duration::from_secs(4);

// ---- rights ----

/// May this user see all files? For what is said of the storage as a whole.
pub(super) fn may_read(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    let all = [OBJECTS, BUCKETS].map(|c| On::Ns(DB, c));
    run::with_rights(srv, sess, body, DB, |cx| if all.iter().all(|on| cx.may(on, "find")) { Ok(()) } else { err(UNAUTHORIZED, "Your user may not do this with files.") })
}

// ---- what the page asks for ----

/// `body.do` says what. `by`: the name of the user.
pub(super) fn manage(srv: &Arc<Server>, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (what, bucket) = (text("do"), text("bucket"));
    let may = &May::of(srv, sess)?;
    let mut files = Files::new(srv);
    match what {
        "buckets" => {
            buckets(&mut files, may, o)?;
            // how much is stored in all is for those who see all of it
            if may_read(srv, sess, body).is_ok() {
                let u = files.blobs().usage();
                o.i64("live", u.live as i64);
                o.i64("used", u.used as i64);
            }
            Ok(())
        }
        "list" => list(&mut files, may, bucket, text("prefix"), text("after"), opt_bool(body, "flat", false), o),
        "find" => {
            may.need_list(Act::ListBucket, bucket, text("prefix"))?;
            find::find(&mut files, body, o)
        }
        "card" => {
            let version = opt_str(body, "version").unwrap_or("");
            may.need(if version.is_empty() { Act::GetObject } else { Act::GetObjectVersion }, bucket, text("key"))?;
            let c = if version.is_empty() { files.card(bucket, text("key"))? } else { files.version(bucket, text("key"), version)?.filter(|c| !c.gone) };
            let Some(c) = c else { return bad("This file is not there any more.") };
            let b = files.bucket(bucket)?.unwrap_or(EMPTY.to_vec());
            o.doc("file", &shown(&c, true));
            o.bool("public", version.is_empty() && Public::of(&b).shows(&c.key));
            put_keep(o, &b);
            o.bool("locks", locks::has(&b));
            if locks::has(&b) {
                // what may be done with the lock: to set one, to end one that isn't firm, and to hold a version
                let one = [("locks", may.does(Act::PutObjectRetention, bucket, text("key"))), ("ends", may.beyond(Act::BypassGovernanceRetention, bucket, text("key"))), ("holds", may.beyond(Act::PutObjectLegalHold, bucket, text("key")))];
                o.raw(ARRAY, b"may", &V::array(one.iter().filter(|x| x.1).map(|x| V::str(x.0))).b);
            }
            Ok(())
        }
        "query" => {
            let version = text("version");
            may.need(if version.is_empty() { Act::GetObject } else { Act::GetObjectVersion }, bucket, text("key"))?;
            let c = if version.is_empty() { files.card(bucket, text("key"))? } else { files.version(bucket, text("key"), version)?.filter(|c| !c.gone) };
            match c {
                Some(c) => query::query(&mut files, &c, by, body, o),
                None => bad("This file is not there any more."),
            }
        }
        "there" => {
            let mut there = vec![];
            for k in keys(body, "keys")? {
                // (whoever may store it is told what would be replaced)
                if !may.does(Act::GetObject, bucket, k) {
                    may.need(Act::PutObject, bucket, k)?;
                }
                if files.card(bucket, k)?.is_some() {
                    there.push(V::str(k));
                }
            }
            o.raw(ARRAY, b"keys", &V::array(there).b);
            Ok(())
        }
        "link" => {
            may.need(if opt_bool(body, "stores", false) { Act::PutObject } else { Act::GetObject }, bucket, text("key"))?;
            // it is signed with a key, so it takes the right to see keys as well
            run::may_see_users(srv, sess, body)?;
            link(srv, body, o)
        }
        "make" => {
            may.need(Act::CreateBucket, bucket, "")?;
            if !s3::is_name(bucket) {
                return bad("A bucket's name has 3 to 63 small letters, digits, dots and dashes, and begins with a letter or a digit.");
            }
            let locks = opt_bool(body, "locks", false);
            if locks && !(may.beyond(Act::PutBucketObjectLockConfiguration, bucket, "") && may.does(Act::PutBucketVersioning, bucket, "")) {
                return err(UNAUTHORIZED, "Your user may not make a bucket that locks files.");
            }
            if !files.make_bucket_with(bucket, locks)? {
                return bad(format!("There is a bucket {bucket} already."));
            }
            tell(bucket, "made", by);
            Ok(())
        }
        "drop" => {
            may.need(Act::DeleteBucket, bucket, "")?;
            if !files.remove_bucket(bucket)? {
                return bad("There are files in this bucket, or old versions of files. Delete them first.");
            }
            tell(bucket, "deleted", by);
            Ok(())
        }
        "remove" => {
            let all = keys(body, "keys")?;
            all.iter().try_for_each(|k| may.need(Act::DeleteObject, bucket, k))?;
            // (whoever deletes one file wants to know whether it was there. Many go with few writes)
            let n = match &all[..] {
                [one] => files.remove(bucket, one)?.is_some() as i32,
                _ => files.remove_all(bucket, &all).into_iter().map(|r| r.map(|_| 1)).sum::<Res<i32>>()?,
            };
            o.i32("n", n);
            Ok(())
        }
        "versions" | "deleted" | "undelete" | "bringBack" | "endVersion" | "lock" | "hold" => past::manage(&mut files, may, what, &keys(body, "keys")?, body, o),
        "describe" => change::describe(&mut files, may, body),
        "carry" => change::carry(&mut files, may, &keys(body, "keys")?, body, o),
        "zip" => {
            let (id, n, size) = zip::prepare(&mut files, may, &zip::owner(sess), bucket, text("base"), &keys(body, "keys")?, &keys(body, "folders")?)?;
            o.str("id", &id);
            o.i32("n", n as i32);
            o.i64("size", size as i64);
            Ok(())
        }
        "begin" | "parts" | "end" | "giveUp" => parts::manage(&mut files, may, what, body, o),
        _ => bad("The page asks for something that this server doesn't know."),
    }
}
pub(super) fn tell(bucket: &str, what: &str, by: &str) {
    // (without --auth there is no name)
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    report::say('I', "STORAGE", &format!("dashboard: bucket {bucket} {what}{by}"));
}
fn keys<'a>(body: &'a [u8], name: &str) -> Res<Vec<&'a str>> {
    let all: Vec<&str> = get(body, name.as_bytes()).filter(|k| k.t == ARRAY).iter().flat_map(|k| k.items()).filter_map(|k| k.as_str()).collect();
    if all.len() > MOST_AT_ONCE { bad(format!("At most {MOST_AT_ONCE} files at a time.")) } else { Ok(all) }
}
/// What can be done here, in the words of the short form of rights, for what the page shows. `begin`: a folder.
fn put_may(o: &mut Vec<u8>, may: &May, bucket: &str, begin: &str) {
    let all = [("read", Act::GetObject), ("upload", Act::PutObject), ("delete", Act::DeleteObject), ("restore", Act::DeleteObjectVersion)];
    o.raw(ARRAY, b"may", &V::array(all.iter().filter(|a| may.might(a.1, bucket, begin)).map(|a| V::str(a.0))).b);
}
/// The buckets in which there is something for this person.
fn buckets(files: &mut Files, may: &May, o: &mut Vec<u8>) -> Res<()> {
    let all: Vec<_> = files.buckets()?.into_iter().filter(|b| may.reaches(&b.0, "") || may.lists(Act::ListBucket, &b.0, "")).collect();
    if all.is_empty() && may.has_nothing() {
        return err(UNAUTHORIZED, "Your user may not do this with files.");
    }
    let one = |(name, at): &(String, i64)| {
        V::own(
            DOC,
            doc(|o| {
                o.str("name", name);
                o.date("at", *at);
                put_may(o, may, name, "");
                o.bool("opens", may.opens(name));
                o.bool("drops", may.does(Act::DeleteBucket, name, ""));
            }),
        )
    };
    o.raw(ARRAY, b"buckets", &V::array(all.iter().map(one)).b);
    // (may someone make a bucket? For one whom only some names are allowed the page can't tell)
    let makes = may.does(Act::CreateBucket, "", "");
    o.bool("writes", makes);
    o.bool("opens", makes && may.opens(""));
    Ok(())
}
/// A folder is what keys have in common up to a slash. `flat`: there are none, and what is in them comes too.
/// Whoever may not see all of it sees the folders on the way to what he may.
fn list(files: &mut Files, may: &May, bucket: &str, prefix: &str, after: &str, flat: bool, o: &mut Vec<u8>) -> Res<()> {
    // (first of all: whether there is such a bucket is for those who have something in it)
    let part = !may.lists(Act::ListBucket, bucket, prefix);
    if part && (flat || !may.reaches(bucket, prefix)) {
        may.need_list(Act::ListBucket, bucket, prefix)?;
    }
    let Some(b) = files.bucket(bucket)? else { return bad("This bucket is not there any more.") };
    put_keep(o, &b);
    put_may(o, may, bucket, prefix);
    let (begun, mut after) = (Instant::now(), after.to_string());
    let l = loop {
        let mut l = files.list(bucket, &Wanted { prefix, delimiter: if flat { "" } else { "/" }, after: &after, most: PAGE })?;
        if part {
            l.files.clear();
            l.groups.retain(|g| may.reaches(bucket, g));
        }
        match &l.next {
            // (there can be many others before the first of his)
            Some(n) if part && l.groups.is_empty() && begun.elapsed() < LONG => after.clone_from(n),
            _ => break l,
        }
    };
    if part {
        o.bool("part", true);
    }
    o.raw(ARRAY, b"files", &V::array(l.files.iter().map(|c| V::own(DOC, shown(c, false)))).b);
    o.raw(ARRAY, b"folders", &V::array(l.groups.iter().map(|g| V::str(g))).b);
    if let Some(n) = &l.next {
        o.str("next", n);
    }
    Ok(())
}
/// Does the bucket keep versions? "on", "paused", or nothing: it never did.
fn put_keep(o: &mut Vec<u8>, bucket: &[u8]) {
    match Keep::of(bucket) {
        Keep::Never => {}
        k => o.str("versions", if k == Keep::On { "on" } else { "paused" }),
    }
}
/// What the page shows of a file. `all`: also what is rarely looked at.
fn shown(c: &Card, all: bool) -> Vec<u8> {
    let pairs = |o: &mut Vec<u8>, name: &str, all: &[(String, String)]| o.raw(ARRAY, name.as_bytes(), &V::array(all.iter().map(|(k, v)| V::array([V::str(k), V::str(v)]))).b);
    doc(|o| {
        o.str("key", &c.key);
        o.i64("size", c.size as i64);
        o.str("type", &c.kind);
        o.date("at", c.at);
        o.str("view", View::of(c).map_or("", View::name));
        c.far.iter().for_each(|f| o.str("tier", &f.tier));
        if !c.lock.is_none() {
            o.doc("lock", &doc(|o| {
                if let Some((mode, until)) = c.lock.until {
                    o.str("mode", mode.name());
                    o.date("until", until);
                }
                o.bool("held", c.lock.held);
                o.bool("on", c.lock.is_on());
            }));
        }
        if all {
            o.str("etag", &c.etag);
            pairs(o, "headers", &c.headers);
            pairs(o, "meta", &c.meta);
            pairs(o, "tags", &c.tags);
        }
    })
}
/// A link that holds for a while, signed with a key that the person has chosen: to get a file, or with `stores` to send one.
fn link(srv: &Server, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let host = text("host");
    if host.is_empty() || !host.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_:[]".contains(&c)) {
        return bad("The address of the S3 door can't be read.");
    }
    let Some(key) = s3::S3Key::find(srv, text("id")) else { return bad("This key can't be used any more.") };
    let stores = opt_bool(body, "stores", false);
    if !content::is_key(text("key")) {
        return bad("A file's name is UTF-8, with at most 1024 bytes and no NUL.");
    }
    let changed = opt_str(body, "function").filter(|f| !f.is_empty());
    if stores && changed.is_some() {
        return bad("A function changes files that are read, not those that are stored.");
    }
    match s3::link(&key, host, text("bucket"), text("key"), now_ms(), opt_int(body, "seconds", 3600), stores, changed) {
        Some(l) => o.str("link", &l),
        None => return bad(format!("This key may not {} this bucket.", if stores { "store files in" } else { "read" })),
    }
    Ok(())
}

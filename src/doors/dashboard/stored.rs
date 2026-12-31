//! The page "Files": buckets and the files in them (doors/files). Lists and small things go as BSON, like all else that the pages ask for.
//! The content of a file goes as it is, both ways, at /file?bucket=..&key=.. (content.rs)
//!
//! Whoever may read the database of the cards sees files, and whoever may write to it changes them here: only the server itself does
//! write there, so this right means nothing else.
mod change;
mod content;
mod find;
mod parts;
mod past;
mod query;
mod zip;

pub(super) use content::{send, take};

use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::report;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::doors::files::public::Public;
use crate::doors::files::{BUCKETS, Card, DB, Files, Keep, OBJECTS, Wanted, locks};
use crate::doors::run;
use crate::doors::s3;
use crate::types::bson::*;
use content::View;
use std::sync::Arc;

/// Files and folders on a page.
const PAGE: usize = 200;
/// How many files can be asked about or deleted at a time.
const MOST_AT_ONCE: usize = 1000;

// ---- rights ----

fn check(srv: &Server, sess: &mut Session, body: &[u8], may: impl Fn(&Cx, &On) -> bool) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    let all = [OBJECTS, BUCKETS].map(|c| On::Ns(DB, c));
    run::with_rights(srv, sess, body, DB, |cx| if all.iter().all(|on| may(cx, on)) { Ok(()) } else { err(UNAUTHORIZED, "Your user may not do this with files.") })
}
pub(super) fn may_read(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<()> {
    check(srv, sess, body, |cx, on| cx.may(on, "find"))
}
pub(super) fn may_write(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<()> {
    check(srv, sess, body, |cx, on| cx.may(on, "find") && ["insert", "update", "remove"].iter().all(|act| cx.granted(on, act)))
}

// ---- what the page asks for ----

/// `body.do` says what. `by`: the name of the user.
pub(super) fn manage(srv: &Arc<Server>, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (what, bucket) = (text("do"), text("bucket"));
    match what {
        "buckets" | "list" | "find" | "card" | "query" | "there" | "zip" | "versions" | "deleted" => may_read(srv, sess, body)?,
        "link" => {
            if opt_bool(body, "stores", false) { may_write(srv, sess, body)? } else { may_read(srv, sess, body)? }
            // it is signed with a key, so it takes the right to see keys as well
            run::may_see_users(srv, sess, body)?;
        }
        _ => may_write(srv, sess, body)?,
    }
    let mut files = Files::new(srv);
    match what {
        "buckets" => {
            let writes = may_write(srv, sess, body).is_ok();
            o.bool("opens", writes && super::bucket::may_open(srv, sess, body));
            buckets(&mut files, writes, o)
        }
        "list" => list(&mut files, bucket, text("prefix"), text("after"), opt_bool(body, "flat", false), o),
        "find" => find::find(&mut files, body, o),
        "card" => {
            let version = opt_str(body, "version").unwrap_or("");
            let c = if version.is_empty() { files.card(bucket, text("key"))? } else { files.version(bucket, text("key"), version)?.filter(|c| !c.gone) };
            let Some(c) = c else { return bad("This file is not there any more.") };
            let b = files.bucket(bucket)?.unwrap_or(EMPTY.to_vec());
            o.doc("file", &shown(&c, true));
            o.bool("public", version.is_empty() && Public::of(&b).shows(&c.key));
            put_keep(o, &b);
            o.bool("locks", locks::has(&b));
            o.bool("opens", locks::has(&b) && may_write(srv, sess, body).is_ok() && super::bucket::may_open(srv, sess, body));
            Ok(())
        }
        "query" => {
            let version = text("version");
            let c = if version.is_empty() { files.card(bucket, text("key"))? } else { files.version(bucket, text("key"), version)?.filter(|c| !c.gone) };
            match c {
                Some(c) => query::query(&mut files, &c, body, o),
                None => bad("This file is not there any more."),
            }
        }
        "there" => {
            let mut there = vec![];
            for k in keys(body, "keys")? {
                if files.card(bucket, k)?.is_some() {
                    there.push(V::str(k));
                }
            }
            o.raw(ARRAY, b"keys", &V::array(there).b);
            Ok(())
        }
        "link" => link(srv, body, o),
        "make" => {
            if !s3::is_name(bucket) {
                return bad("A bucket's name has 3 to 63 small letters, digits, dots and dashes, and begins with a letter or a digit.");
            }
            let locks = opt_bool(body, "locks", false);
            if locks && !super::bucket::may_open(srv, sess, body) {
                return err(UNAUTHORIZED, "Your user may not make a bucket that locks files.");
            }
            if !files.make_bucket_with(bucket, locks)? {
                return bad(format!("There is a bucket {bucket} already."));
            }
            tell(bucket, "made", by);
            Ok(())
        }
        "drop" => {
            if !files.remove_bucket(bucket)? {
                return bad("There are files in this bucket, or old versions of files. Delete them first.");
            }
            tell(bucket, "deleted", by);
            Ok(())
        }
        "remove" => {
            let all = keys(body, "keys")?;
            // (whoever deletes one file wants to know whether it was there. Many go with few writes)
            let n = match &all[..] {
                [one] => files.remove(bucket, one)?.is_some() as i32,
                _ => files.remove_all(bucket, &all).into_iter().map(|r| r.map(|_| 1)).sum::<Res<i32>>()?,
            };
            o.i32("n", n);
            Ok(())
        }
        "versions" | "deleted" | "undelete" | "bringBack" | "endVersion" | "lock" | "hold" => {
            let opens = super::bucket::may_open(srv, sess, body);
            past::manage(&mut files, what, &keys(body, "keys")?, opens, body, o)
        }
        "describe" => change::describe(&mut files, body),
        "carry" => change::carry(&mut files, &keys(body, "keys")?, body, o),
        "zip" => {
            let (id, n, size) = zip::prepare(&mut files, bucket, text("base"), &keys(body, "keys")?, &keys(body, "folders")?)?;
            o.str("id", &id);
            o.i32("n", n as i32);
            o.i64("size", size as i64);
            Ok(())
        }
        "begin" | "parts" | "end" | "giveUp" => parts::manage(&mut files, what, body, o),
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
fn buckets(files: &mut Files, writes: bool, o: &mut Vec<u8>) -> Res<()> {
    let all = files.buckets()?;
    let one = |(name, at): &(String, i64)| {
        V::own(
            DOC,
            doc(|o| {
                o.str("name", name);
                o.date("at", *at);
            }),
        )
    };
    o.raw(ARRAY, b"buckets", &V::array(all.iter().map(one)).b);
    o.bool("writes", writes);
    let u = files.blobs().usage();
    o.i64("live", u.live as i64);
    o.i64("used", u.used as i64);
    Ok(())
}
/// A folder is what keys have in common up to a slash. `flat`: there are none, and what is in them comes too.
fn list(files: &mut Files, bucket: &str, prefix: &str, after: &str, flat: bool, o: &mut Vec<u8>) -> Res<()> {
    let Some(b) = files.bucket(bucket)? else { return bad("This bucket is not there any more.") };
    put_keep(o, &b);
    let l = files.list(bucket, &Wanted { prefix, delimiter: if flat { "" } else { "/" }, after, most: PAGE })?;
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

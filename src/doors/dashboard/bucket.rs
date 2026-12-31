//! The settings of a bucket and its uploads that have not ended, for the page of one bucket. The functions that check a setting and store it are
//! those that the S3 door uses too, so a setting is right or wrong for both.
use super::stored::{may_read, may_write, tell};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::commands::rights::On;
use crate::doors::files::{BUCKETS, DB, Files, locks, public, room, rules, tags};
use crate::doors::run;
use crate::doors::files::uploads::{From, Upload};
use crate::doors::s3;
use crate::types::bson::*;
use std::sync::Arc;

/// Who changes a setting.
struct By<'a> {
    /// For the log.
    name: &'a str,
    /// May he open a bucket for everyone?
    opens: bool,
}
/// Checks a setting and stores it, in the form that it is kept in. None takes it away. False: there is no such bucket.
type Set = fn(&mut Files, &str, Option<El>, &By) -> Res<bool>;
/// The settings that this server knows, by their fields in the document of a bucket. The page has a part for each of cors, versions, rules,
/// tags, public, most and locks, and shows those that are here. (Addresses that are told of changes have a command of their own.)
const SETTINGS: &[(&str, Set)] = &[
    ("cors", |files, bucket, to, _| s3::set_cors(files, bucket, to)),
    ("versions", |files, bucket, to, _| set_versions(files, bucket, to)),
    ("rules", |files, bucket, to, _| set_rules(files, bucket, to)),
    ("tags", |files, bucket, to, _| set_tags(files, bucket, to)),
    ("public", set_public),
    ("most", |files, bucket, to, _| set_most(files, bucket, to)),
    ("locks", set_locks),
];

/// Uploads on a page.
const PAGE: usize = 50;
/// So many are given up in one request: each is a few writes, and the page asks again for the rest.
const AT_ONCE: usize = 50;

/// `body.do` says what. `by`: the name of the user.
pub(super) fn manage(srv: &Arc<Server>, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (what, bucket) = (text("do"), text("bucket"));
    match what {
        "settings" | "uploads" => may_read(srv, sess, body)?,
        _ => may_write(srv, sess, body)?,
    }
    let files = &mut Files::new(srv);
    match what {
        "settings" => {
            let writes = may_write(srv, sess, body).is_ok();
            o.bool("opens", writes && may_open(srv, sess, body));
            settings(files, bucket, writes, o)
        }
        "set" => {
            set(files, bucket, body, &By { name: by, opens: may_open(srv, sess, body) })?;
            let gone = get(body, b"to").is_none_or(|e| e.is_nullish());
            tell(bucket, &format!("{} {}", if gone { "lost the setting" } else { "got another setting for" }, text("setting")), by);
            Ok(())
        }
        "uploads" => uploads(files, bucket, body, o),
        "giveup" => {
            let Some(id) = id_of(body) else { return bad("Which upload is meant can't be read.") };
            o.bool("was", files.abort_upload(bucket, text("key"), &id)?);
            Ok(())
        }
        "giveupall" => give_up_all(files, bucket, body, o),
        _ => bad("The page asks for something that this server doesn't know."),
    }
}

// ---- settings ----

/// Whoever works with the data can store and delete files, but what strangers may see is for those who manage the database.
pub(super) fn may_open(srv: &Server, sess: &mut Session, body: &[u8]) -> bool {
    run::with_rights(srv, sess, body, DB, |cx| if cx.granted(&On::Ns(DB, BUCKETS), "collMod") { Ok(()) } else { err(UNAUTHORIZED, "") }).is_ok()
}
fn document(files: &mut Files, bucket: &str) -> Res<Vec<u8>> {
    files.bucket(bucket)?.ok_or_else(|| fault(BAD_VALUE, "This bucket is not there any more."))
}
/// Tells one state of a setting from another, so that nobody undoes what they haven't seen.
fn stamp(is: Option<El>) -> i64 {
    is.map_or(0, |e| hash_bytes(e.t as u64, e.v) as i64)
}
fn settings(files: &mut Files, bucket: &str, writes: bool, o: &mut Vec<u8>) -> Res<()> {
    let d = document(files, bucket)?;
    let all = doc(|o| {
        for (name, _) in SETTINGS {
            let v = get(&d, name.as_bytes());
            let one = doc(|o| {
                if let Some(v) = v {
                    o.raw(v.t, b"is", v.v);
                }
                o.i64("stamp", stamp(v));
            });
            o.doc(name, &one);
        }
    });
    o.doc("settings", &all);
    o.bool("writes", writes);
    Ok(())
}
/// `body.to`: the setting as it is kept, or nothing. `body.stamp`: that of the one that the person has seen.
fn set(files: &mut Files, bucket: &str, body: &[u8], by: &By) -> Res<()> {
    let name = opt_str(body, "setting").unwrap_or("");
    let Some((name, set)) = SETTINGS.iter().find(|s| s.0 == name) else { return bad("This server doesn't know this setting.") };
    let d = document(files, bucket)?;
    if stamp(get(&d, name.as_bytes())) != opt_int(body, "stamp", 0) {
        return bad("Someone else has changed this meanwhile. Close this and look again.");
    }
    let to = get(body, b"to").filter(|e| !e.is_nullish());
    // (a public bucket is no slip of the hand, whatever page asks for it)
    if *name == "public" && to.is_some() && opt_str(body, "sure") != Some(bucket) {
        return bad("Type the name of the bucket to make it public.");
    }
    if !set(files, bucket, to, by)? {
        return bad("This bucket is not there any more.");
    }
    Ok(())
}
fn set_versions(files: &mut Files, bucket: &str, to: Option<El>) -> Res<bool> {
    match to.and_then(|e| e.as_str()) {
        Some("on") => files.set_versions(bucket, true),
        Some("paused") => files.set_versions(bucket, false),
        _ => bad("Versions are kept or paused. They can't be as if they had never been."),
    }
}
fn set_rules(files: &mut Files, bucket: &str, to: Option<El>) -> Res<bool> {
    let read = |l: El| l.items().map(|r| rules::Rule::read(r.v)).collect::<Res<Vec<_>>>();
    rules::set(files, bucket, to.map(read).transpose()?)
}
fn set_tags(files: &mut Files, bucket: &str, to: Option<El>) -> Res<bool> {
    // (`of_bucket` reads them from the document of a bucket)
    let all = to.map(|t| tags::of_bucket(&doc(|o| o.raw(t.t, b"tags", t.v))));
    tags::set(files, bucket, all.as_deref())
}
/// None closes it, and what bars it from being opened stays. What is sent without `bars` takes that away too.
fn set_public(files: &mut Files, bucket: &str, to: Option<El>, by: &By) -> Res<bool> {
    if to.is_some_and(|t| t.t != DOC) {
        return bad("What is public can't be read.");
    }
    let new = to.map(|t| public::Public::of(&doc(|o| o.doc("public", t.v))));
    public::change(files, bucket, by.name, by.opens, |p| *p = new.unwrap_or_else(|| public::Public { bars: p.bars, ..Default::default() }))
}
fn set_most(files: &mut Files, bucket: &str, to: Option<El>) -> Res<bool> {
    let new = to.map(|m| room::Most::of(&doc(|o| o.raw(m.t, b"most", m.v))));
    if new.is_some_and(|m| m.is_none()) {
        return bad("A limit is a number of bytes or of files.");
    }
    room::set(files, bucket, new.flatten())
}
/// How new files are locked. Nobody can take this away again, so it is for those who may open a bucket too.
fn set_locks(files: &mut Files, bucket: &str, to: Option<El>, by: &By) -> Res<bool> {
    if !by.opens {
        return err(UNAUTHORIZED, "Your user may not change how files are locked.");
    }
    let Some(to) = to else { return bad("A bucket that can lock files can't lose that again.") };
    files.set_locks(bucket, &locks::Locks::read(&to)?)
}

// ---- uploads that have not ended ----

fn id_of(d: &[u8]) -> Option<[u8; 12]> {
    get(d, b"id").filter(|i| i.t == OID)?.v.try_into().ok()
}
/// `body.id` and `body.key`: those of the last upload of the page before.
fn uploads(files: &mut Files, bucket: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    document(files, bucket)?;
    let key = opt_str(body, "key").unwrap_or("").to_string();
    let from = id_of(body).map_or(From::Key(String::new()), |id| From::Upload(key, id));
    let now = now_ms();
    let mut all = files.uploads(bucket, &from, PAGE + 1)?;
    o.bool("more", all.len() > PAGE);
    all.truncate(PAGE);
    let ids: Vec<_> = all.iter().map(|u| u.id).collect();
    let come = files.come(&ids)?;
    let one = |o: &mut Vec<u8>, u: &Upload| {
        let c = come.get(&u.id).copied().unwrap_or_default();
        o.raw(OID, b"id", &u.id);
        o.str("key", &u.card.key);
        o.date("at", u.card.at);
        o.i64("parts", c.parts);
        o.i64("bytes", c.bytes);
        if c.last > 0 {
            o.date("last", c.last);
        }
        o.str("by", &u.by);
    };
    o.raw(ARRAY, b"uploads", &V::array(all.iter().map(|u| V::own(DOC, doc(|o| one(o, u))))).b);
    o.date("now", now);
    Ok(())
}
/// Gives up those that had begun when the person looked (`body.until`), some at a time. `more`: there are others.
fn give_up_all(files: &mut Files, bucket: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let Some(until) = get(body, b"until").filter(|e| e.t == DATE).map(|e| e.millis()) else { return bad("Until when can't be read.") };
    let (mut from, mut n) = (From::Key(String::new()), 0);
    loop {
        let all = files.uploads(bucket, &from, PAGE)?;
        let Some(last) = all.last() else { break };
        from = From::Upload(last.card.key.clone(), last.id);
        for u in all.iter().filter(|u| u.card.at <= until) {
            if n == AT_ONCE {
                o.i32("n", n as i32);
                o.bool("more", true);
                return Ok(());
            }
            n += files.abort_upload(bucket, &u.card.key, &u.id)? as usize;
        }
    }
    o.i32("n", n as i32);
    o.bool("more", false);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_change_changes_the_stamp() {
        let of = |v: V| stamp(Some(v.el()));
        assert_eq!(stamp(None), 0);
        assert!(of(V::str("on")) != of(V::str("off")) && of(V::i32(1)) != of(V::f64(1.0)) && of(V::i32(0)) != 0);
    }
}

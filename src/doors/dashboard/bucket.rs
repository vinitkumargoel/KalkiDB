//! The settings of a bucket and its uploads that have not ended, for the page "Files". The functions that check a setting and store it are
//! those that the S3 door uses too, so a setting is right or wrong for both.
use super::stored::{may_read, may_write, tell};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::cmd::{Server, Session};
use crate::doors::files::Files;
use crate::doors::files::uploads::{From, Upload};
use crate::doors::s3;
use crate::types::bson::*;
use std::sync::Arc;

/// Checks a setting and stores it, in the form that it is kept in. None takes it away. The last text is who does it, for the log. False: there is
/// no such bucket.
type Set = fn(&mut Files, &str, Option<El>, &str) -> Res<bool>;
/// The settings that this server knows, by their fields in the document of a bucket. The page has a part for each of cors, versions, rules,
/// tags, public and most, and shows those that are here. (Addresses that are told of changes have a command of their own.)
const SETTINGS: &[(&str, Set)] = &[("cors", |files, bucket, to, _| s3::set_cors(files, bucket, to))];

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
            settings(files, bucket, writes, o)
        }
        "set" => {
            set(files, bucket, body, by)?;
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
    if SETTINGS.iter().any(|s| s.0 == "most") {
        let n = files.numbers(bucket)?;
        o.i64("files", n.files as i64);
        o.i64("bytes", n.bytes as i64);
    }
    Ok(())
}
/// `body.to`: the setting as it is kept, or nothing. `body.stamp`: that of the one that the person has seen.
fn set(files: &mut Files, bucket: &str, body: &[u8], by: &str) -> Res<()> {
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

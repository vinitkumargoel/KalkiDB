//! Files as they were: older versions, and files that were deleted, in buckets that keep them (doors/files/versions.rs).
use super::who::May;
use super::{PAGE, shown};
use crate::base::err::*;
use crate::doors::files::{Files, Version};
use crate::doors::s3::allow::Act;
use crate::types::bson::*;
use std::time::{Duration, Instant};

/// A look for deleted files goes through all versions, and ends after this time with what it has.
const LONG: Duration = Duration::from_secs(4);
/// Versions that are read at a time.
const AT_ONCE: usize = 1000;

fn gone<T>() -> Res<T> {
    bad("This version is not there any more.")
}
/// Where a list goes on, as the page has got it and sends it back.
fn after(body: &[u8]) -> Option<(&str, &str)> {
    let d = opt_doc(body, "after");
    Some((opt_str(d, "key")?, opt_str(d, "version")?))
}
fn put_after(o: &mut Vec<u8>, key: &str, version: &str) {
    o.doc(
        "after",
        &doc(|o| {
            o.str("key", key);
            o.str("version", version);
        }),
    );
}
fn put_all(o: &mut Vec<u8>, all: &[Version]) {
    let one = |v: &Version| {
        doc(|o| {
            iter(&shown(&v.card, false)).for_each(|e| o.el(&e));
            o.str("version", v.card.version_id());
            o.bool("gone", v.card.gone);
            o.bool("latest", v.latest);
        })
    };
    o.raw(ARRAY, b"files", &V::array(all.iter().map(|v| V::own(DOC, one(v)))).b);
}
pub(super) fn manage(files: &mut Files, may: &May, what: &str, keys: &[&str], body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (bucket, key, version) = (text("bucket"), text("key"), text("version"));
    match what {
        // of one file, the newest first
        "versions" => {
            may.need_list(Act::ListBucketVersions, bucket, key)?;
            let l = files.versions(bucket, key, after(body), PAGE)?;
            let (all, others): (Vec<_>, Vec<_>) = l.all.into_iter().partition(|v| v.card.key == key);
            put_all(o, &all);
            if let Some((k, v)) = l.next.filter(|_| others.is_empty()) {
                put_after(o, &k, &v);
            }
            Ok(())
        }
        "deleted" => {
            may.need_list(Act::ListBucketVersions, bucket, text("prefix"))?;
            deleted(files, bucket, text("prefix"), after(body), o)
        }
        "undelete" => {
            // (it takes away what says that the file is deleted, which is a version too)
            keys.iter().try_for_each(|k| may.need(Act::DeleteObjectVersion, bucket, k))?;
            let mut n = 0;
            for k in keys {
                n += undelete(files, bucket, k)? as i32;
            }
            o.i32("n", n);
            Ok(())
        }
        "bringBack" => {
            may.need(Act::GetObjectVersion, bucket, key)?;
            may.need(Act::PutObject, bucket, key)?;
            files.bring_back(bucket, key, version)?.map_or_else(gone, |_| Ok(()))
        }
        _ => {
            may.need(Act::DeleteObjectVersion, bucket, key)?;
            files.remove_version(bucket, key, version, &|_| true)?.map_or_else(gone, |_| Ok(()))
        }
    }
}
/// Files whose newest version says that they were deleted.
fn deleted(files: &mut Files, bucket: &str, prefix: &str, after: Option<(&str, &str)>, o: &mut Vec<u8>) -> Res<()> {
    let (begun, mut at, mut found) = (Instant::now(), after.map(|(k, v)| (k.to_string(), v.to_string())), vec![]);
    loop {
        let l = files.versions(bucket, prefix, at.as_ref().map(|(k, v)| (&k[..], &v[..])), AT_ONCE)?;
        for v in l.all.into_iter().filter(|v| v.latest && v.card.gone) {
            if found.len() == PAGE {
                // (the last one that is shown has other versions, which are gone through once more)
                let last: &Version = &found[PAGE - 1];
                put_after(o, &last.card.key, last.card.version_id());
                put_all(o, &found);
                return Ok(());
            }
            found.push(v);
        }
        at = l.next;
        let Some((k, v)) = &at else { break };
        if begun.elapsed() > LONG {
            put_after(o, k, v);
            o.bool("early", true);
            break;
        }
    }
    put_all(o, &found);
    Ok(())
}
/// Takes away what says that a file is deleted, and so its last version is there again. False: it was there, or there is no version of it.
fn undelete(files: &mut Files, bucket: &str, key: &str) -> Res<bool> {
    let any = files.versions(bucket, key, None, PAGE)?.all.iter().any(|v| v.card.key == key && !v.card.gone);
    // (it may have been deleted several times)
    for _ in 0..PAGE {
        let Some(mark) = files.mark_of(bucket, key)?.filter(|_| any) else { return Ok(false) };
        if files.card(bucket, key)?.is_some() {
            return Ok(false);
        }
        files.remove_version(bucket, key, mark.version_id(), &|_| true)?;
        if files.card(bucket, key)?.is_some() {
            return Ok(true);
        }
    }
    bad(format!("{key} was deleted very often. Open it, and bring back one of its versions."))
}

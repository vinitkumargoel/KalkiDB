//! Copies: a new card and new blobs, made on the server.
use super::conditions::{self, Conditions, Verdict};
use super::allow::{Act, Need, need};
use super::no::{No, denied, invalid, no, no_bucket};
use super::objects::{self, MOST};
use super::sums::{Kind, Sums};
use super::{Call, dates, lifecycle, tags, unescape, versions, xml};
use crate::base::err::NO_MATCHING_DOCUMENT;
use crate::base::hash::hex;
use crate::doors::files::room::What;
use crate::doors::files::tiers::STANDARD;
use crate::doors::files::{Card, Keep, events};
use crate::doors::web_server::Answer;
use std::io::Read;

/// The bucket, the key and the version in x-amz-copy-source.
fn names(c: &Call) -> Result<(String, String, Option<String>), No> {
    let wrong = || invalid("x-amz-copy-source has to be bucket/key, URL encoded.");
    let s = c.r.header("x-amz-copy-source").ok_or_else(wrong)?;
    // (a question mark in the key itself is encoded)
    let (path, version) = s.split_once("?versionId=").map_or((s, None), |(p, v)| (p, Some(v)));
    let version = version.map(|v| String::from_utf8(unescape(v)).map_err(|_| wrong())).transpose()?;
    let path = String::from_utf8(unescape(path)).map_err(|_| wrong())?;
    let (bucket, key) = path.strip_prefix('/').unwrap_or(&path).split_once('/').ok_or_else(wrong)?;
    if bucket.is_empty() || key.is_empty() || path.contains('\0') { Err(wrong()) } else { Ok((bucket.into(), key.into(), version.filter(|v| !v.is_empty()))) }
}
/// What a copy takes from elsewhere, if the request is one.
pub fn from(c: &Call) -> Option<Need> {
    names(c).ok().map(|(bucket, key, version)| need(reads(&version), &bucket, &key))
}
fn reads(version: &Option<String>) -> Act {
    if version.is_some() { Act::GetObjectVersion } else { Act::GetObject }
}
/// The file that x-amz-copy-source names, if the key may read it and it is as the headers x-amz-copy-source-if-... want it.
pub fn source(c: &mut Call) -> Result<Card, No> {
    let (bucket, key, version) = names(c)?;
    if !c.signed.key.rights.allows(reads(&version), &bucket, &key, &c.facts) {
        return Err(denied("This key may not read what the copy comes from: the bucket, or this file in it."));
    }
    let card = versions::find(&mut c.files, &bucket, &key, version.as_deref()).map_err(|e| match e.code {
        "MethodNotAllowed" => no("400 Bad Request", "InvalidRequest", "The version to copy says that the file was deleted. It has no content."),
        _ => No { more: String::new(), ..e },
    })?;
    if Conditions::of(c.r, "x-amz-copy-source-if-").look(&card) != Verdict::Good {
        return Err(conditions::other());
    }
    Ok(card)
}
/// The header with the version that a copy was made of.
pub fn copied(c: &Call, old: &Card) -> String {
    if old.order > 0 || names(c).is_ok_and(|n| n.2.is_some()) { format!("x-amz-copy-source-version-id: {}\r\n", old.version_id()) } else { String::new() }
}
/// Is this a copy of a file onto itself, which changes its headers and leaves its content where it is? Not if the file that is there now
/// stays as an old version: then the new one needs a content of its own. Nor if it is an old version that is copied.
fn is_itself(c: &mut Call, old: &Card, new: &Card, anew: bool) -> Result<bool, No> {
    if (&old.bucket, &old.key) != (&new.bucket, &new.key) {
        return Ok(false);
    }
    // (one that was moved to cheaper storage comes back if the copy is to be in the usual one)
    if old.far.is_some() && c.r.header("x-amz-storage-class").is_some_and(|s| s.eq_ignore_ascii_case(STANDARD)) {
        return Ok(false);
    }
    let keep = c.files.keeps(&new.bucket)?;
    if keep != Keep::Never && names(c)?.2.is_none() {
        changes(c, anew)?;
    }
    Ok(keep == Keep::Never || keep == Keep::Paused && old.version.is_empty() && c.files.card(&old.bucket, &old.key)?.as_ref() == Some(old))
}
/// The checksum that the copy is to get beside those of the old file, if that has to be reckoned: the one that the request asks for. Without a
/// word, a file that came in parts has one of its parts only, and its copy, which is in one part, gets one of the same kind for the whole.
fn new_sum(c: &Call, old: &Card) -> Result<Option<Kind>, No> {
    let whole = |s: &&(String, String)| !s.1.contains('-');
    let name = match c.r.header("x-amz-checksum-algorithm") {
        Some(n) => n.to_ascii_lowercase(),
        None => match old.sums.iter().find(|s| !whole(s)) {
            Some(s) => s.0.clone(),
            None => return Ok(None),
        },
    };
    let kind = Kind::named(&name).ok_or_else(|| no("400 Bad Request", "InvalidRequest", "This server doesn't know the checksum that x-amz-checksum-algorithm names."))?;
    Ok(Some(kind).filter(|_| !old.sums.iter().filter(whole).any(|s| s.0 == name)))
}
/// The checksums of a copy: the new one alone, or those of the old file that are of the whole of it, or the one of them that was asked for.
fn sums_of(c: &Call, old: &Card, new: Option<Sums>) -> Vec<(String, String)> {
    if let Some(s) = new {
        return s.done();
    }
    let asked = c.r.header("x-amz-checksum-algorithm");
    old.sums.iter().filter(|s| !s.1.contains('-') && asked.is_none_or(|a| a.eq_ignore_ascii_case(&s.0))).cloned().collect()
}
/// PUT with x-amz-copy-source
pub fn copy(c: &mut Call) -> Result<Answer, No> {
    let bucket = c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    // (the lock of the source doesn't come along, as in S3)
    crate::doors::files::locks::fits(&bucket, &objects::card_of(c)?)?;
    let anew = match c.r.header("x-amz-metadata-directive") {
        None | Some("COPY") => false,
        Some("REPLACE") => true,
        Some(_) => return Err(invalid("x-amz-metadata-directive is COPY or REPLACE.")),
    };
    let tags_anew = tags::anew(c)?;
    let _how = events::made_by(events::COPY);
    let mut last = None;
    for _ in 0..5 {
        let old = source(c)?;
        // (nobody has replaced it, and still it can't be read)
        if last.replace(old.clone()).is_some_and(|l| l == old) {
            return Err(not_there());
        }
        let mut new = objects::card_of(c)?;
        if !anew {
            (new.kind, new.headers, new.meta) = (old.kind.clone(), old.headers.clone(), old.meta.clone());
        }
        if !tags_anew && !old.tags.is_empty() {
            // (S3 asks for both, too: else tags could be read, or given, by copying)
            let version = names(c)?.2.is_some();
            c.allow(if version { Act::GetObjectVersionTagging } else { Act::GetObjectTagging }, &old.bucket, &old.key)?;
            c.allow(Act::PutObjectTagging, &new.bucket, &new.key)?;
            new.tags = old.tags.clone();
        }
        let done = if is_itself(c, &old, &new, anew || tags_anew)? { onto_itself(c, &old, &mut new, anew || tags_anew)? } else { with_content(c, &old, &mut new)? };
        if done {
            let mut o = String::new();
            xml::put(&mut o, "LastModified", &dates::iso(new.at));
            xml::put(&mut o, "ETag", &format!("\"{}\"", new.etag));
            for (k, v) in &new.sums {
                xml::put(&mut o, &format!("Checksum{}", k.to_ascii_uppercase()), v);
            }
            let mut a = xml::page("CopyObjectResult", &o);
            a.more = copied(c, &old) + &versions::made(&c.files) + &lifecycle::expiration(&mut c.files, &new);
            return Ok(a);
        }
    }
    Err(no("409 Conflict", "OperationAborted", "The file was replaced again and again while it was copied. Try again."))
}
/// The card of the file to copy is there, and its content is not.
pub fn not_there() -> No {
    no("500 Internal Server Error", "InternalError", "The content of the file to copy is not here.")
}
/// Copies the content too. False: the file was replaced meanwhile.
fn with_content(c: &mut Call, old: &Card, new: &mut Card) -> Result<bool, No> {
    if old.size > MOST {
        return Err(no("400 Bad Request", "InvalidRequest", "A file of more than 5 GB is copied in parts."));
    }
    let room = c.files.coming(&new.bucket, What::File(&new.key), old.size)?;
    let mut sum = new_sum(c, old)?.map(Sums::of_own);
    let wanted = sum.is_some();
    let mut add = |b: &[u8]| sum.iter_mut().for_each(|s| s.add(b));
    let sees: Option<&mut dyn FnMut(&[u8])> = if wanted { Some(&mut add) } else { None };
    let (pieces, md5) = match c.files.copy_content(old, 0, old.size, sees) {
        Err(e) if e.code == NO_MATCHING_DOCUMENT => return Ok(false),
        r => r?,
    };
    (new.pieces, new.size, new.etag) = (pieces, old.size, hex(&md5));
    new.sums = sums_of(c, old, sum);
    drop(room);
    objects::replace_or_drop(c, new)?;
    Ok(true)
}
/// A copy of a file onto itself that changes nothing is a mistake.
fn changes(c: &Call, anew: bool) -> Result<(), No> {
    if !anew && c.r.header("x-amz-storage-class").is_none() && c.r.header("x-amz-server-side-encryption").is_none() {
        return Err(no("400 Bad Request", "InvalidRequest", "A copy of a file onto itself has to change something: send x-amz-metadata-directive: REPLACE."));
    }
    Ok(())
}
/// Gives a file new headers. Its content stays where it is. False: the file was replaced meanwhile.
fn onto_itself(c: &mut Call, old: &Card, new: &mut Card, anew: bool) -> Result<bool, No> {
    let sum = if c.r.header("x-amz-checksum-algorithm").is_some() { new_sum(c, old)? } else { None };
    changes(c, anew || sum.is_some())?;
    match conditions::Before::of(c.r)? {
        conditions::Before::Nothing => return Err(conditions::other()),
        conditions::Before::One(_) if Conditions::of(c.r, "if-").look(old) == Verdict::Other => return Err(conditions::other()),
        _ => {}
    }
    (new.pieces, new.far, new.size, new.etag, new.sums, new.part_sums) = (old.pieces.clone(), old.far.clone(), old.size, old.etag.clone(), old.sums.clone(), old.part_sums.clone());
    if let Some(kind) = sum {
        let mut sum = Sums::of_own(kind);
        let Some(mut content) = c.files.open(old, 0, old.size)? else { return Ok(false) };
        let mut b = vec![0; (old.size as usize).clamp(1, 1 << 20)];
        loop {
            match content.read(&mut b)? {
                0 => break,
                n => sum.add(&b[..n]),
            }
        }
        // (those of the parts would be of another kind)
        (new.sums, new.part_sums) = (sum.done(), vec![]);
    }
    // the content is only still there if it is the same card, and nobody has changed its tags meanwhile
    Ok(c.files.put_if(new, &old.same())?)
}

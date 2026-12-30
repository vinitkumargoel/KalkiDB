//! Copies: a new card and new blobs, made on the server.
use super::conditions::{self, Conditions, Verdict};
use super::keys::Level;
use super::no::{No, denied, invalid, no, no_bucket};
use super::objects::{self, MOST};
use super::{Call, dates, lifecycle, tags, unescape, versions, xml};
use crate::base::err::NO_MATCHING_DOCUMENT;
use crate::base::hash::hex;
use crate::doors::files::room::What;
use crate::doors::files::{Card, Keep};
use crate::doors::web_server::Answer;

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
/// The file that x-amz-copy-source names, if the key may read it and it is as the headers x-amz-copy-source-if-... want it.
pub fn source(c: &mut Call) -> Result<Card, No> {
    let (bucket, key, version) = names(c)?;
    if !c.signed.key.may(Some(&bucket), Level::Read) {
        return Err(denied("This key may not read the bucket that the copy comes from."));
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
    let keep = c.files.keeps(&new.bucket)?;
    if keep != Keep::Never && names(c)?.2.is_none() {
        changes(c, anew)?;
    }
    Ok(keep == Keep::Never || keep == Keep::Paused && old.version.is_empty() && c.files.card(&old.bucket, &old.key)?.as_ref() == Some(old))
}
/// PUT with x-amz-copy-source
pub fn copy(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let anew = match c.r.header("x-amz-metadata-directive") {
        None | Some("COPY") => false,
        Some("REPLACE") => true,
        Some(_) => return Err(invalid("x-amz-metadata-directive is COPY or REPLACE.")),
    };
    let tags_anew = tags::anew(c)?;
    for _ in 0..5 {
        let old = source(c)?;
        let mut new = objects::card_of(c)?;
        if !anew {
            (new.kind, new.headers, new.meta) = (old.kind.clone(), old.headers.clone(), old.meta.clone());
        }
        if !tags_anew {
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
/// Copies the content too. False: the file was replaced meanwhile.
fn with_content(c: &mut Call, old: &Card, new: &mut Card) -> Result<bool, No> {
    if old.size > MOST {
        return Err(no("400 Bad Request", "InvalidRequest", "A file of more than 5 GB is copied in parts."));
    }
    c.files.has_room(&new.bucket, What::File(&new.key), old.size)?;
    let (pieces, md5) = match c.files.copy_content(old, 0, old.size) {
        Err(e) if e.code == NO_MATCHING_DOCUMENT => return Ok(false),
        r => r?,
    };
    (new.pieces, new.size, new.etag) = (pieces, old.size, hex(&md5));
    // (one of the parts' checksums says nothing of a file in one part)
    new.sums = old.sums.iter().filter(|s| !s.1.contains('-')).cloned().collect();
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
    changes(c, anew)?;
    match conditions::Before::of(c.r)? {
        conditions::Before::Nothing => return Err(conditions::other()),
        conditions::Before::One(_) if Conditions::of(c.r, "if-").look(old) == Verdict::Other => return Err(conditions::other()),
        _ => {}
    }
    (new.pieces, new.size, new.etag, new.sums) = (old.pieces.clone(), old.size, old.etag.clone(), old.sums.clone());
    // the content is only still there if it is the same card, and nobody has changed its tags meanwhile
    Ok(c.files.put_if(new, &old.same())?)
}

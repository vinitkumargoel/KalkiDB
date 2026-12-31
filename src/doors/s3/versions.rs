//! Versions of files: ?versioning and ?versions of a bucket, and what `versionId` names in other requests.
use super::dates::{http, iso};
use super::list::most;
use super::no::{No, invalid, no, no_bucket, no_key, not_here};
use super::sign::escape;
use super::xml::{body, malformed, page, put, text};
use super::{Call, buckets, plain};
use crate::doors::files::{Card, Files, Keep, Wanted, is_id};
use crate::doors::web_server::{Answer, Method};
use std::cell::Cell;

pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    match (c.r.method, c.about) {
        (Method::Get | Method::Head, "versions") => list(c),
        (Method::Get | Method::Head, "versioning") => {
            let keep = c.files.keeps(&c.bucket)?;
            body(c)?;
            Ok(page(
                "VersioningConfiguration",
                match keep {
                    Keep::Never => "",
                    Keep::On => "<Status>Enabled</Status>",
                    Keep::Paused => "<Status>Suspended</Status>",
                },
            ))
        }
        (Method::Put, "versioning") => {
            let body = body(c)?;
            if text(&body, "MfaDelete").is_some_and(|m| m.trim() == "Enabled") {
                return Err(not_here("a second factor for deleting versions"));
            }
            let on = match text(&body, "Status").as_deref().map(str::trim) {
                Some("Enabled") => true,
                Some("Suspended") => false,
                _ => return Err(malformed()),
            };
            if c.files.set_versions(&c.bucket, on)? { Ok(plain("200 OK", String::new())) } else { Err(no_bucket()) }
        }
        _ => buckets::usual(c),
    }
}
fn none() -> No {
    no("404 Not Found", "NoSuchVersion", "There is no such version of this file.")
}
/// The version that a request asks for. None: the file that is there now.
pub fn wanted(v: Option<&str>) -> Option<&str> {
    v.filter(|v| !v.is_empty())
}
/// The file that is there now, or this version of it.
pub fn find(files: &mut Files, bucket: &str, key: &str, v: Option<&str>) -> Result<Card, No> {
    let Some(v) = wanted(v) else {
        if let Some(c) = files.card(bucket, key)? {
            return Ok(c);
        }
        let keep = Keep::of(&files.bucket(bucket)?.ok_or_else(no_bucket)?);
        let mark = if keep == Keep::Never { None } else { files.mark_of(bucket, key)? };
        return Err(No { more: mark.map_or(String::new(), |m| deleted(&m)), ..no_key() });
    };
    match files.version(bucket, key, v)? {
        Some(m) if m.gone => {
            let more = format!("{}Last-Modified: {}\r\nAllow: DELETE\r\n", deleted(&m), http(m.at));
            Err(No { more, ..no("405 Method Not Allowed", "MethodNotAllowed", "This version says that the file was deleted. It has no content.") })
        }
        Some(c) => Ok(c),
        None => {
            files.bucket(bucket)?.ok_or_else(no_bucket)?;
            Err(none())
        }
    }
}
/// Headers that say that this is a mark, and which.
fn deleted(m: &Card) -> String {
    format!("x-amz-delete-marker: true\r\nx-amz-version-id: {}\r\n", m.version_id())
}
/// The header with the version of a file that was just stored.
pub fn made(files: &Files) -> String {
    files.made.as_ref().map_or(String::new(), |v| format!("x-amz-version-id: {v}\r\n"))
}
/// What came of a deletion.
#[derive(Default)]
pub struct Removed {
    /// The version that was asked for.
    pub version: Option<String>,
    /// The mark that was made, or that was deleted.
    pub mark: Option<String>,
}
impl Removed {
    pub fn headers(&self) -> String {
        let id = self.mark.as_ref().or(self.version.as_ref()).map_or(String::new(), |v| format!("x-amz-version-id: {v}\r\n"));
        if self.mark.is_some() { format!("x-amz-delete-marker: true\r\n{id}") } else { id }
    }
    /// The same for the list that a deletion of many files answers with.
    pub fn put(&self, o: &mut String) {
        self.version.iter().for_each(|v| put(o, "VersionId", v));
        if let Some(m) = &self.mark {
            put(o, "DeleteMarker", "true");
            put(o, "DeleteMarkerVersionId", m);
        }
    }
}
/// Deletes a version for good. `fits`: is it as the request wants it? `past`: also if it is locked, but not firmly (locks.rs). One that is not
/// there is deleted already.
pub fn remove(files: &mut Files, bucket: &str, key: &str, v: &str, past: bool, fits: impl Fn(&Card) -> bool) -> Result<Removed, No> {
    if !is_id(v) {
        return Err(none());
    }
    let other = Cell::new(false);
    let was = files.remove_version_past(
        bucket,
        key,
        v,
        &|card| {
            other.set(!fits(card));
            !other.get()
        },
        past,
    )?;
    if other.get() {
        return Err(super::conditions::other());
    }
    let mark = was.filter(|w| w.gone).map(|w| w.version_id().to_string());
    Ok(Removed { version: Some(v.into()), mark })
}
/// GET /bucket?versions
fn list(c: &mut Call) -> Result<Answer, No> {
    let url = match c.q.get("encoding-type") {
        None | Some("") => false,
        Some("url") => true,
        Some(_) => return Err(invalid("encoding-type can only be url.")),
    };
    let most = most(c, "max-keys")?;
    let text = |name: &str| c.q.get(name).unwrap_or("").to_string();
    let (prefix, delimiter, after, v) = (text("prefix"), text("delimiter"), text("key-marker"), text("version-id-marker"));
    if after.is_empty() && !v.is_empty() {
        return Err(invalid("A version-id-marker needs a key-marker."));
    }
    if !is_id(&v) {
        return Err(invalid("The version-id-marker is not the id of a version."));
    }
    let l = c.files.versions_in(&c.bucket, &Wanted { prefix: &prefix, delimiter: &delimiter, after: &after, most }, &v)?;

    let name = |s: &str| if url { escape(s.as_bytes(), false) } else { s.into() };
    let mut o = String::with_capacity(1000 + 450 * l.all.len());
    put(&mut o, "Name", &c.bucket);
    put(&mut o, "Prefix", &name(&prefix));
    if !delimiter.is_empty() {
        put(&mut o, "Delimiter", &name(&delimiter));
    }
    put(&mut o, "MaxKeys", &most.to_string());
    if url {
        put(&mut o, "EncodingType", "url");
    }
    put(&mut o, "KeyMarker", &name(&after));
    put(&mut o, "VersionIdMarker", &v);
    put(&mut o, "IsTruncated", if l.next.is_some() { "true" } else { "false" });
    if let Some((key, v)) = &l.next {
        put(&mut o, "NextKeyMarker", &name(key));
        // (after a group there is none)
        if !v.is_empty() {
            put(&mut o, "NextVersionIdMarker", v);
        }
    }
    for f in &l.all {
        let (of, c) = (if f.card.gone { "DeleteMarker" } else { "Version" }, &f.card);
        o.push_str(&format!("<{of}>"));
        put(&mut o, "Key", &name(&c.key));
        put(&mut o, "VersionId", c.version_id());
        put(&mut o, "IsLatest", if f.latest { "true" } else { "false" });
        put(&mut o, "LastModified", &iso(c.at));
        if !c.gone {
            put(&mut o, "ETag", &format!("\"{}\"", c.etag));
            put(&mut o, "Size", &c.size.to_string());
            put(&mut o, "StorageClass", "STANDARD");
        }
        o.push_str(buckets::OWNER);
        o.push_str(&format!("</{of}>"));
    }
    for g in &l.groups {
        o.push_str("<CommonPrefixes>");
        put(&mut o, "Prefix", &name(g));
        o.push_str("</CommonPrefixes>");
    }
    body(c)?;
    Ok(page("ListVersionsResult", &o))
}

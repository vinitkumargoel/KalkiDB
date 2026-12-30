//! Lists of files, a page at a time.
use super::no::{No, invalid, no_bucket};
use super::sign::{escape, sha};
use super::xml::{page, put};
use super::{Call, buckets};
use crate::base::base64::{put_base64, read_base64};
use crate::doors::files::{Listing, Wanted};
use crate::doors::web_server::Answer;
use crate::types::date_format::iso;

/// The most files and groups in one page.
const MOST: usize = 1000;

/// A number in the query that says how many a page should have.
pub fn most(c: &Call, name: &str) -> Result<usize, No> {
    match c.q.get(name).filter(|n| !n.is_empty()) {
        None => Ok(MOST),
        Some(n) => n.parse::<u32>().ok().filter(|n| *n <= i32::MAX as u32).map(|n| (n as usize).min(MOST)).ok_or_else(|| invalid(format!("{name} is no number, or below 0."))),
    }
}
/// Where the next page begins, in a form that nobody should take apart. `of`: what the list is of, so that a token fits no other.
pub fn token(of: &str, last: &str) -> String {
    let mut o = vec![];
    put_base64(format!("{}{last}", check(of, last)).as_bytes(), true, &mut o);
    String::from_utf8(o).unwrap_or_default()
}
fn check(of: &str, last: &str) -> String {
    sha(format!("{of}\0{last}").as_bytes())[..8].into()
}
/// Takes such a token back.
pub fn untoken(of: &str, token: &str) -> Result<String, No> {
    let mut o = vec![];
    let text = read_base64(token.as_bytes(), true, &mut o).ok().and_then(|_| String::from_utf8(o).ok());
    text.as_deref().and_then(|t| t.split_at_checked(8)).filter(|(c, last)| *c == check(of, last)).map(|(_, last)| last.into()).ok_or_else(|| invalid("The continuation token is not one of this list."))
}
/// A time as XML has it.
pub fn time(ms: i64) -> String {
    iso(ms, "Z").unwrap_or_default()
}
/// The three kinds of list.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    First,
    /// list-type=2
    Second,
    /// All versions of files. Each has one.
    Versions,
}
/// GET /bucket, in both versions (list-type=2)
pub fn files(c: &mut Call) -> Result<Answer, No> {
    match c.q.get("list-type") {
        None => list(c, Kind::First),
        Some("2") => list(c, Kind::Second),
        Some(_) => Err(invalid("list-type can only be 2.")),
    }
}
/// GET /bucket?versions
pub fn versions(c: &mut Call) -> Result<Answer, No> {
    list(c, Kind::Versions)
}
fn list(c: &mut Call, kind: Kind) -> Result<Answer, No> {
    let url = match c.q.get("encoding-type") {
        None | Some("") => false,
        Some("url") => true,
        Some(_) => return Err(invalid("encoding-type can only be url.")),
    };
    let most = most(c, "max-keys")?;
    let text = |name: &str| c.q.get(name).unwrap_or("").to_string();
    let (prefix, delimiter) = (text("prefix"), text("delimiter"));
    let (given, begin) = (c.q.get("continuation-token"), text("start-after"));
    let after = match kind {
        Kind::First => text("marker"),
        Kind::Versions => text("key-marker"),
        Kind::Second => given.map_or(Ok(begin.clone()), |t| untoken(&c.bucket, t))?,
    };
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let l = c.files.list(&c.bucket, &Wanted { prefix: &prefix, delimiter: &delimiter, after: &after, most })?;

    // (XML can't have every character that a key can)
    let name = |s: &str| if url { escape(s.as_bytes(), false) } else { s.into() };
    let mut o = String::with_capacity(1000 + 350 * l.files.len());
    put(&mut o, "Name", &c.bucket);
    put(&mut o, "Prefix", &name(&prefix));
    if !delimiter.is_empty() {
        put(&mut o, "Delimiter", &name(&delimiter));
    }
    put(&mut o, "MaxKeys", &most.to_string());
    if url {
        put(&mut o, "EncodingType", "url");
    }
    put(&mut o, "IsTruncated", if l.next.is_some() { "true" } else { "false" });
    let next = l.next.as_deref();
    match kind {
        Kind::First => {
            put(&mut o, "Marker", &name(&after));
            next.iter().for_each(|n| put(&mut o, "NextMarker", &name(n)));
        }
        Kind::Versions => {
            put(&mut o, "KeyMarker", &name(&after));
            put(&mut o, "VersionIdMarker", "");
            if let Some(n) = next {
                put(&mut o, "NextKeyMarker", &name(n));
                put(&mut o, "NextVersionIdMarker", "null");
            }
        }
        Kind::Second => {
            put(&mut o, "KeyCount", &(l.files.len() + l.groups.len()).to_string());
            if !begin.is_empty() {
                put(&mut o, "StartAfter", &name(&begin));
            }
            given.iter().for_each(|t| put(&mut o, "ContinuationToken", t));
            next.iter().for_each(|n| put(&mut o, "NextContinuationToken", &token(&c.bucket, n)));
        }
    }
    let owner = kind != Kind::Second || c.q.get("fetch-owner") == Some("true");
    entries(&mut o, &l, kind, owner, name);
    buckets::rest(c)?;
    Ok(page(if kind == Kind::Versions { "ListVersionsResult" } else { "ListBucketResult" }, &o))
}
fn entries(o: &mut String, l: &Listing, kind: Kind, owner: bool, name: impl Fn(&str) -> String) {
    let of = if kind == Kind::Versions { "Version" } else { "Contents" };
    for f in &l.files {
        o.push_str(&format!("<{of}>"));
        put(o, "Key", &name(&f.key));
        if kind == Kind::Versions {
            o.push_str("<VersionId>null</VersionId><IsLatest>true</IsLatest>");
        }
        put(o, "LastModified", &time(f.at));
        put(o, "ETag", &format!("\"{}\"", f.etag));
        put(o, "Size", &f.size.to_string());
        o.push_str("<StorageClass>STANDARD</StorageClass>");
        if owner {
            o.push_str(buckets::OWNER);
        }
        o.push_str(&format!("</{of}>"));
    }
    for g in &l.groups {
        o.push_str("<CommonPrefixes>");
        put(o, "Prefix", &name(g));
        o.push_str("</CommonPrefixes>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokens() {
        for last in ["", "a", "dir/ü $&+ \u{1}"] {
            assert_eq!(untoken("b", &token("b", last)).unwrap(), last);
        }
        assert!(["", "a", "YWJj", "!", &token("other", "a"), &token("b", "a")[1..]].iter().all(|t| untoken("b", t).is_err()));
    }
}

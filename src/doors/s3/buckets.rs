//! Buckets: making, deleting and listing them, and the settings that programs ask for.
use super::keys::Level;
use super::list::{most, token, untoken};
use super::no::{invalid, no, no_bucket, no_key, not_here, No};
use super::xml::{all as elements, body as rest, page, put};
use super::{cors, dates, events, lifecycle, list, objects, plain, public, tags, versions, Call};
use crate::doors::files::Card;
use crate::doors::web_server::{Answer, Method};

/// Everything belongs to the server: keys are no owners.
pub const OWNER: &str = "<Owner><ID>6b616c6b69646200000000000000000000000000000000000000000000000000</ID><DisplayName>kalkidb</DisplayName></Owner>";

/// All buckets are there.
const REGION: &str = "us-east-1";

/// As S3 wants names: 3 to 63 small letters, digits, dots and dashes.
pub fn is_name(b: &str) -> bool {
    let ends = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let fits = (3..=63).contains(&b.len()) && b.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-');
    fits && ends(b.bytes().next()) && ends(b.bytes().last()) && !b.contains("..") && b.parse::<std::net::Ipv4Addr>().is_err()
}
/// Files are only for those with a key. Whoever wants something else should not believe that it is so.
pub fn stays_private(c: &Call) -> Result<(), No> {
    let others = c.r.headers.iter().any(|(k, _)| k.starts_with("x-amz-grant-"));
    if others || !matches!(c.r.header("x-amz-acl"), None | Some("private" | "bucket-owner-full-control" | "bucket-owner-read")) {
        return Err(not_here("access for others than the keys"));
    }
    Ok(())
}
/// PUT /bucket
pub fn make(c: &mut Call) -> Result<Answer, No> {
    if !is_name(&c.bucket) {
        return Err(no("400 Bad Request", "InvalidBucketName", "A bucket's name has 3 to 63 small letters, digits, dots and dashes, and begins and ends with a letter or a digit."));
    }
    stays_private(c)?;
    if c.r.header("x-amz-bucket-object-lock-enabled").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return Err(not_here("locked files"));
    }
    if !matches!(c.r.header("x-amz-object-ownership"), None | Some("BucketOwnerEnforced")) {
        return Err(not_here("files that belong to others than the bucket's owner"));
    }
    if !matches!(c.r.header("x-amz-bucket-namespace"), None | Some("global")) {
        return Err(not_here("names of buckets for each account"));
    }
    // (it may name a region: we have only one)
    let body = rest(c)?;
    if !elements(&body, "Tag").is_empty() {
        return Err(not_here("tags for a bucket while it is made"));
    }
    if elements(&body, "Type").iter().any(|t| t.trim() == "Directory") {
        return Err(not_here("directory buckets"));
    }
    if !c.files.make_bucket(&c.bucket)? {
        return Err(no("409 Conflict", "BucketAlreadyOwnedByYou", "This bucket is there already."));
    }
    Ok(plain("200 OK", format!("Location: /{}\r\n", c.bucket)))
}
/// HEAD /bucket
pub fn head(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    rest(c)?;
    Ok(plain("200 OK", format!("x-amz-bucket-region: {REGION}\r\n")))
}
/// GET /: all buckets that this key may see
pub fn all(c: &mut Call) -> Result<Answer, No> {
    let (most, prefix) = (if c.q.has("max-buckets") { most(c, "max-buckets")? } else { usize::MAX }, c.q.get("prefix").unwrap_or(""));
    let after = c.q.get("continuation-token").map_or(Ok(String::new()), |t| untoken("", t))?;
    let here = c.q.get("bucket-region").is_none_or(|r| matches!(r, "" | REGION));
    let seen = |b: &(String, i64)| here && b.0.starts_with(prefix) && b.0 > after && c.signed.key.may(Some(&b.0), Level::Read);
    let mut all: Vec<_> = c.files.buckets()?.into_iter().filter(seen).collect();
    let more = all.len() > most;
    all.truncate(most);
    let mut o = format!("{OWNER}<Buckets>");
    for (name, at) in &all {
        o.push_str("<Bucket>");
        put(&mut o, "Name", name);
        put(&mut o, "CreationDate", &dates::iso(*at));
        o.push_str("</Bucket>");
    }
    o.push_str("</Buckets>");
    if let Some(last) = all.last().filter(|_| more) {
        put(&mut o, "ContinuationToken", &token("", &last.0));
    }
    rest(c)?;
    Ok(page("ListAllMyBucketsResult", &o))
}
/// DELETE /bucket
pub fn remove(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    rest(c)?;
    if !c.files.remove_bucket(&c.bucket)? {
        return Err(no("409 Conflict", "BucketNotEmpty", "There are files in this bucket."));
    }
    Ok(plain("204 No Content", String::new()))
}

/// Any request with a word like ?location, ?versioning, ?acl or ?tagging, for a bucket or for a file: the word is c.about
pub fn settings(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    if !c.key.is_empty() {
        return if c.about == "tagging" { tags::of_file(c) } else { of_file(c) };
    }
    match c.about {
        "versions" | "versioning" => versions::of_bucket(c),
        "lifecycle" => lifecycle::of_bucket(c),
        "tagging" => tags::of_bucket(c),
        "policy" | "policyStatus" | "publicAccessBlock" | "website" => public::of_bucket(c),
        "notification" => events::of_bucket(c),
        _ => usual(c),
    }
}
/// The settings that have no file of their own.
pub fn usual(c: &mut Call) -> Result<Answer, No> {
    match (c.r.method, c.about) {
        (Method::Get | Method::Head, "versions") => list::versions(c),
        (Method::Get | Method::Head, "cors") => cors::get_rules(c),
        (Method::Put, "cors") => cors::put(c),
        (Method::Delete, "cors") => cors::remove(c),
        (Method::Get | Method::Head, _) => {
            rest(c)?;
            setting(c.about)
        }
        (Method::Put, "acl") => acl(c),
        (Method::Put, "versioning") => {
            // (switching off what is off is no change)
            let body = rest(c)?;
            if elements(&body, "Status")[..] != ["Suspended"] {
                return Err(not_here("versions of files"));
            }
            Ok(plain("200 OK", String::new()))
        }
        (Method::Delete, "tagging" | "policy" | "lifecycle" | "website" | "encryption" | "replication" | "ownershipControls" | "publicAccessBlock") => nothing_to_delete(c),
        _ => Err(not_here(&format!("the setting {} of a bucket", c.about))),
    }
}
/// What S3 says of a setting that a bucket doesn't have: programs know these answers and go on.
fn setting(about: &str) -> Result<Answer, No> {
    let none = |code, why| Err(no("404 Not Found", code, why));
    match about {
        // (S3 names its first region with nothing)
        "location" => Ok(page("LocationConstraint", "")),
        "versioning" => Ok(page("VersioningConfiguration", "")),
        "logging" => Ok(page("BucketLoggingStatus", "")),
        "notification" => Ok(page("NotificationConfiguration", "")),
        "accelerate" => Ok(page("AccelerateConfiguration", "")),
        "requestPayment" => Ok(page("RequestPaymentConfiguration", "<Payer>BucketOwner</Payer>")),
        "acl" => Ok(page("AccessControlPolicy", &full_control())),
        "policy" | "policyStatus" => none("NoSuchBucketPolicy", "This bucket has no policy."),
        "lifecycle" => none("NoSuchLifecycleConfiguration", "This bucket has no lifecycle."),
        "website" => none("NoSuchWebsiteConfiguration", "This bucket is no website."),
        "encryption" => none("ServerSideEncryptionConfigurationNotFoundError", "This bucket has no encryption of its own."),
        "replication" => none("ReplicationConfigurationNotFoundError", "This bucket has no replication of its own."),
        "ownershipControls" => none("OwnershipControlsNotFoundError", "This bucket has no rules on who owns files."),
        "publicAccessBlock" => none("NoSuchPublicAccessBlockConfiguration", "This bucket has no such rules. Only keys can use it."),
        "object-lock" => none("ObjectLockConfigurationNotFoundError", "This bucket has no locked files."),
        "tagging" => none("NoSuchTagSet", "This bucket has no tags."),
        _ => Err(not_here(&format!("the setting {about} of a bucket"))),
    }
}
fn full_control() -> String {
    let who = OWNER.replace("<Owner>", "<Grantee xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xsi:type=\"CanonicalUser\">").replace("</Owner>", "</Grantee>");
    format!("{OWNER}<AccessControlList><Grant>{who}<Permission>FULL_CONTROL</Permission></Grant></AccessControlList>")
}
/// PUT ?acl: only what is so already.
fn acl(c: &mut Call) -> Result<Answer, No> {
    stays_private(c)?;
    let body = rest(c)?;
    let own = OWNER.split(['<', '>']).nth(4);
    let of_owner = elements(&body, "Grantee").iter().all(|g| elements(g, "ID").first().map(|i| i.trim()) == own && elements(g, "EmailAddress").is_empty() && elements(g, "URI").is_empty());
    if c.r.header("x-amz-acl").is_none() && (elements(&body, "Permission")[..] != ["FULL_CONTROL"] || !of_owner) {
        return Err(not_here("access for others than the keys"));
    }
    Ok(plain("200 OK", String::new()))
}
fn nothing_to_delete(c: &mut Call) -> Result<Answer, No> {
    rest(c)?;
    Ok(plain("204 No Content", String::new()))
}
/// The same for a file.
pub fn of_file(c: &mut Call) -> Result<Answer, No> {
    objects::no_versions(c.q.get("versionId"))?;
    let card = c.files.card(&c.bucket, &c.key)?.ok_or_else(no_key)?;
    match (c.r.method, c.about) {
        (Method::Get | Method::Head, about) => {
            rest(c)?;
            match about {
                "acl" => Ok(page("AccessControlPolicy", &full_control())),
                "tagging" => Ok(page("Tagging", "<TagSet></TagSet>")),
                "retention" | "legal-hold" => Err(no("404 Not Found", "NoSuchObjectLockConfiguration", "This file is not locked.")),
                "attributes" => attributes(c, &card),
                _ => Err(not_here(&format!("{about} of a file"))),
            }
        }
        (Method::Put, "acl") => acl(c),
        (Method::Delete, "tagging") => nothing_to_delete(c),
        (_, about) => Err(not_here(&format!("{about} of a file"))),
    }
}
/// GET ?attributes: what the header x-amz-object-attributes names.
fn attributes(c: &Call, card: &Card) -> Result<Answer, No> {
    // (several of them may come in one header or in several)
    let wanted: Vec<&str> = c.r.headers.iter().filter(|h| h.0 == "x-amz-object-attributes").flat_map(|h| h.1.split(',')).map(str::trim).filter(|w| !w.is_empty()).collect();
    if wanted.is_empty() {
        return Err(invalid("The header x-amz-object-attributes has to say which ones."));
    }
    let mut o = String::new();
    for w in wanted {
        match w {
            "ETag" => put(&mut o, "ETag", &card.etag),
            "StorageClass" => put(&mut o, "StorageClass", "STANDARD"),
            "ObjectSize" => put(&mut o, "ObjectSize", &card.size.to_string()),
            // (what is not known is left out, as S3 does)
            "Checksum" if card.sums.is_empty() => {}
            "Checksum" => {
                o.push_str("<Checksum>");
                card.sums.iter().for_each(|(k, v)| put(&mut o, &format!("Checksum{}", k.to_ascii_uppercase()), v));
                put(&mut o, "ChecksumType", objects::kind_of_sum(&card.sums[0].1));
                o.push_str("</Checksum>");
            }
            "ObjectParts" => parts(c, card, &mut o)?,
            _ => return Err(invalid(format!("There is no attribute \"{w}\": they are ETag, Checksum, ObjectParts, StorageClass and ObjectSize."))),
        }
    }
    let mut a = page("GetObjectAttributesResponse", &o);
    a.more = format!("Last-Modified: {}\r\n", dates::http(card.at));
    Ok(a)
}
/// The parts that a file came in, by the numbers with which `?partNumber=` gets them. (Their own checksums are not kept.)
fn parts(c: &Call, card: &Card, o: &mut String) -> Result<(), No> {
    let Some(all) = card.parts() else { return Ok(()) };
    let number = |h: &str, usual: usize| c.r.header(h).filter(|n| !n.is_empty()).map_or(Ok(usual), |n| n.parse::<u32>().map(|n| n as usize).map_err(|_| invalid(format!("{h} has to be a number."))));
    let (most, after) = (number("x-amz-max-parts", 1000)?.min(1000), number("x-amz-part-number-marker", 0)?);
    let some: Vec<_> = card.pieces.iter().enumerate().skip(after).take(most).collect();
    let last = some.last().map_or(after, |p| p.0 + 1);
    o.push_str("<ObjectParts>");
    for (name, n) in [("PartsCount", all), ("PartNumberMarker", after), ("NextPartNumberMarker", last), ("MaxParts", most)] {
        put(o, name, &n.to_string());
    }
    put(o, "IsTruncated", if last < all { "true" } else { "false" });
    for (i, p) in some {
        o.push_str(&format!("<Part><PartNumber>{}</PartNumber><Size>{}</Size></Part>", i + 1, p.len));
    }
    o.push_str("</ObjectParts>");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_name;
    #[test]
    fn names() {
        assert!(["abc", "a.b-c", "123", "a1.example.com"].iter().all(|b| is_name(b)));
        assert!(!["", "ab", "Abc", "-ab", "ab-", "a..b", "a_b", "10.0.0.1", "ü12"].iter().any(|b| is_name(b)));
    }
}

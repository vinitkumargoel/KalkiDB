//! Buckets: making, deleting and listing them, and the settings that programs ask for.
use super::incoming::Incoming;
use super::keys::Level;
use super::list::{most, time, token, untoken};
use super::no::{No, invalid, no, no_bucket, no_key, not_here};
use super::xml::{all as elements, page, put};
use super::{Call, cors, list, plain};
use crate::doors::web_server::{Answer, Method};
use std::io::Read;

/// Everything belongs to the server: keys are no owners.
pub const OWNER: &str = "<Owner><ID>6b616c6b69646200000000000000000000000000000000000000000000000000</ID><DisplayName>kalkidb</DisplayName></Owner>";
/// The longest settings that anyone sends. S3 has the same limit for the rules of CORS.
const LONGEST: u64 = 64 << 10;

/// As S3 wants names: 3 to 63 small letters, digits, dots and dashes.
fn is_name(b: &str) -> bool {
    let ends = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    let fits = (3..=63).contains(&b.len()) && b.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-');
    fits && ends(b.bytes().next()) && ends(b.bytes().last()) && !b.contains("..") && b.parse::<std::net::Ipv4Addr>().is_err()
}
/// Reads a short body to its end. Another request can follow on this connection then.
pub fn rest(c: &mut Call) -> Result<String, No> {
    let mut o = vec![];
    let mut body = Incoming::new(c.v, c.r, &c.signed)?;
    body.by_ref().take(LONGEST + 1).read_to_end(&mut o)?;
    if o.len() as u64 > LONGEST {
        return Err(no("400 Bad Request", "MaxMessageLengthExceeded", "This can have 64 KB."));
    }
    body.check()?;
    c.v.stay(!c.r.closes);
    String::from_utf8(o).map_err(|_| no("400 Bad Request", "MalformedXML", "The body is not UTF-8."))
}
/// Files are only for those with a key. Whoever wants something else should not believe that it is so.
fn stays_private(c: &Call) -> Result<(), No> {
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
    // (it may name a region: we have only one)
    rest(c)?;
    if !c.files.make_bucket(&c.bucket)? {
        return Err(no("409 Conflict", "BucketAlreadyOwnedByYou", "This bucket is there already."));
    }
    Ok(plain("200 OK", format!("Location: /{}\r\n", c.bucket)))
}
/// HEAD /bucket
pub fn head(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    rest(c)?;
    Ok(plain("200 OK", "x-amz-bucket-region: us-east-1\r\n".into()))
}
/// GET /: all buckets that this key may see
pub fn all(c: &mut Call) -> Result<Answer, No> {
    let (most, prefix) = (if c.q.has("max-buckets") { most(c, "max-buckets")? } else { usize::MAX }, c.q.get("prefix").unwrap_or(""));
    let after = c.q.get("continuation-token").map_or(Ok(String::new()), |t| untoken("", t))?;
    let seen = |b: &(String, i64)| b.0.starts_with(prefix) && b.0 > after && c.signed.key.may(Some(&b.0), Level::Read);
    let mut all: Vec<_> = c.files.buckets()?.into_iter().filter(seen).collect();
    let more = all.len() > most;
    all.truncate(most);
    let mut o = format!("{OWNER}<Buckets>");
    for (name, at) in &all {
        o.push_str("<Bucket>");
        put(&mut o, "Name", name);
        put(&mut o, "CreationDate", &time(*at));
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
        return of_file(c);
    }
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
    if c.r.header("x-amz-acl").is_none() && (elements(&body, "Permission")[..] != ["FULL_CONTROL"] || body.contains("<URI>")) {
        return Err(not_here("access for others than the keys"));
    }
    Ok(plain("200 OK", String::new()))
}
fn nothing_to_delete(c: &mut Call) -> Result<Answer, No> {
    rest(c)?;
    Ok(plain("204 No Content", String::new()))
}
/// The same for a file.
fn of_file(c: &mut Call) -> Result<Answer, No> {
    let card = c.files.card(&c.bucket, &c.key)?.ok_or_else(no_key)?;
    match (c.r.method, c.about) {
        (Method::Get | Method::Head, about) => {
            rest(c)?;
            match about {
                "acl" => Ok(page("AccessControlPolicy", &full_control())),
                "tagging" => Ok(page("Tagging", "<TagSet></TagSet>")),
                "retention" | "legal-hold" => Err(no("404 Not Found", "NoSuchObjectLockConfiguration", "This file is not locked.")),
                "attributes" => {
                    let wanted = c.r.header("x-amz-object-attributes").ok_or_else(|| invalid("The header x-amz-object-attributes has to say which ones."))?;
                    let mut o = String::new();
                    for w in wanted.split(',').map(str::trim) {
                        match w {
                            "ETag" => put(&mut o, "ETag", &card.etag),
                            "StorageClass" => put(&mut o, "StorageClass", "STANDARD"),
                            "ObjectSize" => put(&mut o, "ObjectSize", &card.size.to_string()),
                            // (programs take what is missing for not known)
                            _ => {}
                        }
                    }
                    let mut a = page("GetObjectAttributesResponse", &o);
                    a.more = format!("Last-Modified: {}\r\n", super::dates::http(card.at));
                    Ok(a)
                }
                _ => Err(not_here(&format!("{about} of a file"))),
            }
        }
        (Method::Put, "acl") => acl(c),
        (Method::Delete, "tagging") => nothing_to_delete(c),
        (_, about) => Err(not_here(&format!("{about} of a file"))),
    }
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

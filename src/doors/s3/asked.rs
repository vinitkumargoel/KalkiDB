//! What a request asks for beside its path. S3 has many words for the query and headers that change what a request does. A program that sends
//! one believes that it was heeded: that its file is encrypted, locked, public or renamed. So whatever changes something is done or refused,
//! and never passed over. What a part of S3 that is new here needs goes into the lists of this file.
use super::buckets;
use super::no::{invalid, no, not_here, No};
use super::sums::{Kind, Sums};
use super::{Call, Query};
use crate::doors::web_server::{Method, Request};

/// Parts of S3 with a word of their own in the query. Those that KalkiDB has are answered in buckets.rs.
pub const WORDS: [&str; 39] = [
    "acl",
    "tagging",
    "location",
    "versioning",
    "versions",
    "cors",
    "policy",
    "policyStatus",
    "lifecycle",
    "website",
    "logging",
    "notification",
    "encryption",
    "replication",
    "requestPayment",
    "accelerate",
    "ownershipControls",
    "publicAccessBlock",
    "object-lock",
    "retention",
    "legal-hold",
    "torrent",
    "attributes",
    "restore",
    "abac",
    "analytics",
    "annotation",
    "default-storage-class",
    "intelligent-tiering",
    "inventory",
    "metadataAnnotationTable",
    "metadataConfiguration",
    "metadataInventoryTable",
    "metadataJournalTable",
    "metadataTable",
    "metrics",
    "part",
    "select",
    "session",
];
/// What a request that only reads can have in its query. Others are passed over if they have a value, as S3 does: they are none of its own.
const READS: [&str; 24] = [
    "bucket-region",
    "continuation-token",
    "delimiter",
    "encoding-type",
    "fetch-owner",
    "id",
    "key-marker",
    "list-type",
    "marker",
    "max-buckets",
    "max-keys",
    "max-parts",
    "max-uploads",
    "part-number-marker",
    "partNumber",
    "prefix",
    "start-after",
    "upload-id-marker",
    "uploadId",
    "uploads",
    "version-id-marker",
    "versionId",
    "x-id",
    "select-type",
];
/// Words of the signature in a link.
const SIGNATURE: [&str; 8] = ["x-amz-algorithm", "x-amz-credential", "x-amz-date", "x-amz-expires", "x-amz-signedheaders", "x-amz-signature", "x-amz-security-token", "x-amz-content-sha256"];

/// Headers (behind `x-amz-`) that any request can have. They say how it is sent, or nothing that could be otherwise here: there is one owner of
/// all buckets, and nobody pays.
const ALWAYS: [&str; 15] = [
    "api-version",
    "cf-id",
    "content-sha256",
    "date",
    "decoded-content-length",
    "expected-bucket-owner",
    "id-2",
    "request-id",
    "request-payer",
    "sdk-checksum-algorithm",
    "security-token",
    "source-expected-bucket-owner",
    "te",
    "trailer",
    "user-agent",
];
/// The checksums themselves are compared in incoming.rs, which refuses those that it doesn't know.
const SUMS: [&str; 7] = ["checksum-crc32", "checksum-crc32c", "checksum-crc64nvme", "checksum-md5", "checksum-sha1", "checksum-sha256", "checksum-sha512"];
/// What a new file can have. It begins here, whatever class of storage it asks for: rules move it later.
const FILE: [&str; 4] = ["acl", "server-side-encryption", "server-side-encryption-bucket-key-enabled", "storage-class"];
/// How it is locked (locks.rs).
const LOCK: [&str; 3] = ["object-lock-legal-hold", "object-lock-mode", "object-lock-retain-until-date"];
/// The tags that a new file has from the beginning.
const TAGS: [&str; 1] = ["tagging"];
const SOURCE: [&str; 5] = ["copy-source", "copy-source-if-match", "copy-source-if-modified-since", "copy-source-if-none-match", "copy-source-if-unmodified-since"];

/// What a request that changes something can ask for.
pub struct Asks {
    /// Words in the query.
    words: &'static [&'static str],
    /// Headers, by their names behind `x-amz-`.
    headers: &'static [&'static [&'static str]],
}
pub const NOTHING: Asks = Asks { words: &[], headers: &[] };
pub const PUT: Asks = Asks { words: &[], headers: &[&FILE, &LOCK, &SUMS, &TAGS] };
/// (Which fields a form can have, form.rs says.)
pub const FORM: Asks = PUT;
pub const COPY: Asks = Asks { words: &[], headers: &[&FILE, &LOCK, &SOURCE, &TAGS, &["checksum-algorithm", "metadata-directive", "object-annotation-directive", "tagging-directive"]] };
pub const RENAME: Asks =
    Asks { words: &["renameObject"], headers: &[&["client-token", "rename-source", "rename-source-if-match", "rename-source-if-modified-since", "rename-source-if-none-match", "rename-source-if-unmodified-since"]] };
pub const BEGIN: Asks = Asks { words: &["uploads"], headers: &[&FILE, &LOCK, &TAGS, &["checksum-algorithm", "checksum-type", "metadata-directive"]] };
pub const PART: Asks = Asks { words: &["partNumber", "uploadId"], headers: &[&FILE, &SUMS] };
pub const PART_COPY: Asks = Asks { words: &["partNumber", "uploadId"], headers: &[&FILE, &SOURCE, &["copy-source-range"]] };
pub const FINISH: Asks = Asks { words: &["uploadId"], headers: &[&FILE, &SUMS, &["checksum-type", "mp-object-size"]] };
pub const ABORT: Asks = Asks { words: &["uploadId"], headers: &[&["if-match-initiated-time"]] };
/// (No bucket asks for a second proof of who deletes.)
pub const REMOVE: Asks = Asks { words: &["versionId"], headers: &[&["bypass-governance-retention", "if-match-last-modified-time", "if-match-size", "mfa"]] };
pub const REMOVE_MANY: Asks = Asks { words: &["delete"], headers: &[&SUMS, &["bypass-governance-retention", "mfa"]] };
pub const MAKE: Asks = Asks { words: &[], headers: &[&SUMS, &["acl", "bucket-namespace", "bucket-object-lock-enabled", "object-ownership"]] };
/// Any setting. Its own word is in the query too.
pub const SETTING: Asks =
    Asks { words: &["id", "versionId"], headers: &[&SUMS, &["acl", "bypass-governance-retention", "confirm-remove-self-bucket-access", "mfa", "skip-destination-validation", "transition-default-minimum-object-size"]] };

/// What a header asks for, for the refusal.
fn part_of(h: &str) -> &'static str {
    let known: [(&str, &'static str); 10] = [
        ("server-side-encryption-customer", "encryption with a key of the sender"),
        ("copy-source-server-side-encryption", "encryption with a key of the sender"),
        ("server-side-encryption", "encryption with a key of its own"),
        ("object-lock", "a lock in this kind of request"),
        ("grant-", "access for others than the keys"),
        ("tagging", "tags in the header of a file"),
        ("website-redirect-location", "files that lead to another address"),
        ("write-offset-bytes", "adding to a file"),
        ("copy-source", "a copy in this kind of request"),
        ("bucket-object-lock", "a lock in this kind of request"),
    ];
    known.iter().find(|k| h.starts_with(k.0)).map_or("a header", |k| k.1)
}
fn refused(h: &str) -> No {
    not_here(&format!("{} (x-amz-{h})", part_of(h)))
}
/// Refuses a request that asks for something that would be passed over. `asks`: None if it only reads.
pub fn check(c: &Call, asks: Option<&Asks>) -> Result<(), No> {
    if c.q.all().filter(|(k, _)| WORDS.contains(&&k[..])).count() > 1 {
        return Err(invalid("The query asks for several things at once."));
    }
    if c.bucket.is_empty() && (!c.about.is_empty() || c.q.has("max-directory-buckets")) {
        return Err(not_here("this list of buckets"));
    }
    for (k, v) in c.q.all().filter(|(k, _)| *k != c.about && k != "x-id" && !k.starts_with("response-") && !in_header(k) && !is_signature(k)) {
        let good = match asks {
            Some(a) => a.words.contains(&&k[..]),
            // (one without a value is a part of S3 that came later than this list)
            None => READS.contains(&&k[..]) || !v.is_empty() && !WORDS.contains(&&k[..]),
        };
        if !good {
            return Err(not_here(&format!("\"{}\" in the query of this kind of request", k.escape_default())));
        }
    }
    let Some(asks) = asks else { return check_read(c.r) };
    // (an empty one asks for nothing)
    for (h, v) in c.r.headers.iter().filter(|h| !h.1.is_empty()).filter_map(|(h, v)| Some((h.strip_prefix("x-amz-")?, v))) {
        let good = ALWAYS.contains(&h) || h.starts_with("meta-") || asks.headers.iter().any(|l| l.contains(&h));
        let nothing = h == "object-lock-legal-hold" && v == "OFF";
        if !good && !nothing {
            // (it says itself which ones there are)
            Kind::of(&format!("x-amz-{h}"))?;
            return Err(refused(h));
        }
    }
    check_values(c)
}
fn check_read(r: &Request) -> Result<(), No> {
    if r.headers.iter().any(|h| h.0.starts_with("x-amz-server-side-encryption-customer")) {
        return Err(no("400 Bad Request", "InvalidRequest", "This file is not encrypted with a key of its sender: ask for it without one."));
    }
    Ok(())
}
/// Headers of which some values can be done.
fn check_values(c: &Call) -> Result<(), No> {
    let r = c.r;
    // (what the disk is encrypted with is up to whoever runs the server. Many programs send this always, and the answer doesn't confirm it)
    if !matches!(r.header("x-amz-server-side-encryption"), None | Some("" | "AES256")) {
        return Err(refused("server-side-encryption"));
    }
    if r.header("x-amz-server-side-encryption-bucket-key-enabled").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return Err(refused("server-side-encryption-bucket-key-enabled"));
    }
    if c.about.is_empty() || c.about == "acl" {
        buckets::stays_private(c)?;
    // (some programs send it empty with every request, which asks for nothing)
    } else if r.header("x-amz-acl").is_some_and(|v| !v.is_empty()) {
        return Err(refused("acl"));
    }
    // (s3fs says it when it begins a copy in parts. The headers of this request are those of the new file, whichever it is)
    if !matches!(r.header("x-amz-metadata-directive"), None | Some("" | "COPY" | "REPLACE")) {
        return Err(invalid("x-amz-metadata-directive is COPY or REPLACE."));
    }
    if r.method == Method::Put && r.header("content-range").is_some() {
        return Err(not_here("writing a part of a file (Content-Range)"));
    }
    Ok(())
}

// ---- headers in a link ----

fn is_signature(word: &str) -> bool {
    SIGNATURE.iter().any(|s| s.eq_ignore_ascii_case(word))
}
/// Does this word in the query stand for a header?
fn in_header(word: &str) -> bool {
    word.get(..6).is_some_and(|b| b.eq_ignore_ascii_case("x-amz-")) && !is_signature(word)
}
/// Who opens a link can't add headers, so Amazon's kits write those that count into its query: `x-amz-acl=private`. Gives the request with
/// them in their place. None: it has none.
pub fn unfolded(r: &Request, q: &Query) -> Result<Option<Request>, No> {
    let mut new: Option<Request> = None;
    for (k, v) in q.all().filter(|p| in_header(&p.0)) {
        let h = k.to_ascii_lowercase();
        // (the kit for JavaScript reckons the checksum when it makes the link, while there is no content yet: it is that of nothing)
        if let Some(kind) = Kind::of(&h)? {
            let mut none = Sums::default();
            none.begin(kind);
            none.expect(kind, kind.read(v)?);
            if none.check().is_ok() {
                continue;
            }
        }
        match r.header(&h) {
            Some(x) if x == v => {}
            Some(_) => return Err(invalid(format!("The link and the header {h} say different things."))),
            None => new.get_or_insert_with(|| r.clone()).headers.push((h, v.clone())),
        }
    }
    Ok(new)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_have_headers() {
        let mut r = Request::default();
        r.headers = vec![("x-amz-acl".into(), "private".into())];
        let of = |s: &str| unfolded(&r, &Query::read(s).unwrap()).map(|n| n.map(|n| n.headers[1..].to_vec())).map_err(|e| e.code);
        assert_eq!(of("X-Amz-Date=1&x-id=PutObject&a=b&X-Amz-Signature=2&x-amz-acl=private"), Ok(None));
        assert_eq!(of("x-amz-checksum-crc32=AAAAAA%3D%3D"), Ok(None));
        assert_eq!(of("x-amz-checksum-crc32=AAAAAQ%3D%3D"), Ok(Some(vec![("x-amz-checksum-crc32".into(), "AAAAAQ==".into())])));
        assert_eq!(of("X-Amz-Meta-By=me&ü=1"), Ok(Some(vec![("x-amz-meta-by".into(), "me".into())])));
        assert_eq!(of("x-amz-acl=public-read"), Err("InvalidArgument"));
    }
}

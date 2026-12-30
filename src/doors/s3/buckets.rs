//! Buckets: making, deleting and listing them, and the settings that programs ask for.
use super::no::{No, no, no_bucket, not_here};
use super::{Call, plain};
use crate::doors::web_server::Answer;

/// As S3 wants names: 3 to 63 small letters, digits, dots and dashes.
pub fn is_name(b: &str) -> bool {
    (3..=63).contains(&b.len()) && b.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-') && b.as_bytes()[0].is_ascii_alphanumeric()
}
/// PUT /bucket
pub fn make(c: &mut Call) -> Result<Answer, No> {
    if !is_name(&c.bucket) {
        return Err(no("400 Bad Request", "InvalidBucketName", "A bucket's name has 3 to 63 small letters, digits, dots and dashes."));
    }
    if !c.files.make_bucket(&c.bucket)? {
        return Err(no("409 Conflict", "BucketAlreadyOwnedByYou", "This bucket is there already."));
    }
    Ok(plain("200 OK", format!("Location: /{}\r\n", c.bucket)))
}
/// HEAD /bucket
pub fn head(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    Ok(plain("200 OK", "x-amz-bucket-region: us-east-1\r\n".into()))
}
/// GET /: all buckets that this key may see
pub fn all(_c: &mut Call) -> Result<Answer, No> {
    // piece 11
    Err(not_here("buckets all"))
}
/// DELETE /bucket
pub fn remove(_c: &mut Call) -> Result<Answer, No> {
    // piece 11
    Err(not_here("buckets remove"))
}
/// Any request with a word like ?location, ?versioning, ?acl or ?tagging, for a bucket or for a file: the word is c.about
pub fn settings(_c: &mut Call) -> Result<Answer, No> {
    // piece 11
    Err(not_here("buckets settings"))
}

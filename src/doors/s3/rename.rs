//! RenameObject: PUT /bucket/new?renameObject, with the old name in x-amz-rename-source.
use super::conditions::{self, Conditions, Verdict};
use super::no::{invalid, no, no_bucket, no_key, not_here, No};
use super::{dates, plain, unescape, xml, Call};
use crate::base::err::WRITE_CONFLICT;
use crate::doors::files::{Card, Renamed};
use crate::doors::web_server::{Answer, Request};
use crate::types::bson::get;
use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// A program that didn't get its answer asks once more, with the same token. The file has its new name by then, and that is no error. This
/// is known for so long, for so many of them, and until the server ends.
const KNOWN: Duration = Duration::from_secs(900);
const MOST: usize = 10_000;
struct Done {
    at: Instant,
    /// The token, and the id of the key that sent it.
    token: (String, String),
    /// The bucket, the old name and the new one.
    what: [String; 3],
}
static DONE: Mutex<VecDeque<Done>> = Mutex::new(VecDeque::new());

/// The old name.
fn source(c: &Call) -> Result<String, No> {
    let wrong = || invalid("x-amz-rename-source has to be /bucket/key, URL encoded, with the bucket of the request.");
    let s = c.r.header("x-amz-rename-source").ok_or_else(wrong)?;
    let path = String::from_utf8(unescape(s)).map_err(|_| wrong())?;
    let (bucket, key) = path.strip_prefix('/').unwrap_or(&path).split_once('/').ok_or_else(wrong)?;
    if bucket != c.bucket || key.is_empty() || key.contains('\0') {
        Err(wrong())
    } else {
        Ok(key.into())
    }
}
/// Has this been done already? An error: the token was for something else.
fn known(token: &(String, String), what: &[String; 3]) -> Result<bool, No> {
    let mut all = DONE.lock().unwrap_or_else(PoisonError::into_inner);
    while all.len() > MOST || all.front().is_some_and(|d| d.at.elapsed() > KNOWN) {
        all.pop_front();
    }
    match all.iter().find(|d| d.token == *token) {
        Some(d) if d.what != *what => Err(no("400 Bad Request", "IdempotentParameterMismatch", "This x-amz-client-token was sent with another request.")),
        d => Ok(d.is_some()),
    }
}
/// Why it may not be done.
fn refusal(r: &Request, from: &Card, to: Option<&Card>) -> Option<No> {
    let good = Conditions::of(r, "x-amz-rename-source-if-").look(from) == Verdict::Good
        && match to {
            Some(card) => Conditions::of(r, "if-").look(card) == Verdict::Good,
            None => r.header("if-match").is_none(),
        };
    (!good).then(conditions::other)
}
pub fn rename(c: &mut Call) -> Result<Answer, No> {
    let bucket = c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let from = source(c)?;
    if from == c.key {
        return Err(invalid("The file has this name already."));
    }
    // (what of the old versions of both names? S3 has no answer either: it renames only in buckets that can't have any)
    if get(&bucket, b"versions").is_some() {
        return Err(not_here("another name for a file in a bucket that keeps versions. Copy it, and delete the old one"));
    }
    for h in ["if-modified-since", "if-unmodified-since", "x-amz-rename-source-if-modified-since", "x-amz-rename-source-if-unmodified-since"] {
        if c.r.header(h).is_some_and(|t| dates::from_http(t).is_none()) {
            return Err(invalid(format!("The time in {h} can't be read.")));
        }
    }
    xml::body(c)?;
    let token = c.r.header("x-amz-client-token").map(|t| (t.to_string(), c.signed.key.id.clone()));
    let what = [c.bucket.clone(), from.clone(), c.key.clone()];
    let done = || token.as_ref().map_or(Ok(false), |t| known(t, &what));
    let good = || Ok(plain("200 OK", String::new()));
    if done()? {
        return good();
    }
    let r = c.r;
    match c.files.rename(&c.bucket, &from, &c.key, |from, to| refusal(r, from, to)) {
        Err(e) if e.code == WRITE_CONFLICT => Err(no("409 Conflict", "OperationAborted", "Others change these files again and again. Try again.")),
        Err(e) => Err(e.into()),
        Ok(Renamed::Done(_held)) => {
            if let Some(token) = token {
                DONE.lock().unwrap_or_else(PoisonError::into_inner).push_back(Done { at: Instant::now(), token, what });
            }
            good()
        }
        // (the first of two may have done it while this one waited)
        Ok(Renamed::Gone) if done()? => good(),
        Ok(Renamed::Gone) => Err(no_key()),
        Ok(Renamed::Refused(no)) => Err(no),
    }
}

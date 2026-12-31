//! RenameObject: PUT /bucket/new?renameObject, with the old name in x-amz-rename-source.
use super::allow::{Act, need};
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

/// What the header says of the old name.
fn source(c: &Call) -> Result<String, No> {
    let wrong = || invalid("x-amz-rename-source has to be the key, or /bucket/key with the bucket of the request, URL encoded.");
    let s = c.r.header("x-amz-rename-source").ok_or_else(wrong)?;
    let path = String::from_utf8(unescape(s)).map_err(|_| wrong())?;
    if names(&path, &c.bucket).any(|k| k.is_empty()) || path.contains('\0') { Err(wrong()) } else { Ok(path) }
}
/// The keys that this can mean, the likeliest first. Amazon's examples have the key alone, /key, bucket/key and /bucket/key, and a folder can have
/// the name of the bucket: the second one counts where there is no file of the first name. Only with a slash in front is the bucket likelier.
fn names<'a>(said: &'a str, bucket: &str) -> impl Iterator<Item = &'a str> {
    let path = said.strip_prefix('/').unwrap_or(said);
    let short = path.strip_prefix(bucket).and_then(|p| p.strip_prefix('/'));
    let (first, second) = if said.starts_with('/') { (short, Some(path)) } else { (Some(path), short) };
    first.into_iter().chain(second)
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
    let said = source(c)?;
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
    let what = [c.bucket.clone(), said.clone(), c.key.clone()];
    let done = || token.as_ref().map_or(Ok(false), |t| known(t, &what));
    let good = || Ok(plain("200 OK", String::new()));
    if done()? {
        return good();
    }
    let mut from = said.clone();
    for name in names(&said, &c.bucket) {
        from = name.into();
        if c.files.card(&c.bucket, &from)?.is_some() {
            break;
        }
    }
    // (the file goes from its old place, and what it is can be read in the new one)
    c.allow(Act::GetObject, &c.bucket, &from)?;
    c.allow(Act::DeleteObject, &c.bucket, &from)?;
    c.only_while(vec![need(Act::PutObject, &c.bucket, &c.key), need(Act::GetObject, &c.bucket, &from), need(Act::DeleteObject, &c.bucket, &from)]);
    if from == c.key {
        return Err(invalid("The file has this name already."));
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

#[cfg(test)]
mod tests {
    #[test]
    fn names() {
        let all: [(&str, &[&str]); 8] =
            [("a.jpg", &["a.jpg"]), ("/a.jpg", &["a.jpg"]), ("/box/a.jpg", &["a.jpg", "box/a.jpg"]), ("box/a.jpg", &["box/a.jpg", "a.jpg"]), ("/box/box/a", &["box/a", "box/box/a"]), ("/boxes/a", &["boxes/a"]), ("x/a", &["x/a"]), ("/box/", &["", "box/"])];
        for (said, keys) in all {
            assert_eq!(super::names(said, "box").collect::<Vec<_>>(), keys, "{said}");
        }
    }
}

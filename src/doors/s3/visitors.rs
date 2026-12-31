//! Requests without a signature. They get what the settings of a bucket open for everyone (files/public.rs), read anew each time, and
//! nothing else: a request that asks for more is refused with the same words whether there is such a bucket or not.
//!
//! The functions that answer are those for keys. What they are given of the query is only what is named here, so that no word that they
//! learn later is open to everyone by mistake.
//!
//! All buckets have one address, so a page in one of them can do in a browser what a page of any other can. No cookie is ever used here,
//! so it reads nothing that a stranger can't. Only the pages of a bucket that was made a website may run scripts at all (objects.rs, `guard`).
use super::host::Place;
use super::no::{No, busy, denied};
use super::sign::Signed;
use super::allow::{Act, Facts, Rights};
use super::asked::WORDS;
use super::{Call, Query, buckets, lambda, list, objects, people, plain};
use crate::doors::files::Files;
use crate::doors::files::public::Public;
use crate::doors::web_server::{Answer, Method, Peer, Request, Visit, Who};

/// What a list may be asked for. (Whose files they are is not for strangers.)
const LISTS: [&str; 8] = ["list-type", "prefix", "delimiter", "marker", "start-after", "continuation-token", "max-keys", "encoding-type"];
const FILES: [&str; 1] = ["partNumber"];

/// The refusal of whoever shows no key.
pub fn unsigned() -> No {
    denied("Sign the request with a key. The dashboard's page \"Files\" makes them.")
}
/// Does a request say that it is signed, in whatever way? Then it is one of a key, and is refused if that is not right.
pub fn is_signed(r: &Request, q: &Query) -> bool {
    r.header("authorization").is_some() || q.all().any(|(k, _)| k == "AWSAccessKeyId" || begins(k, "x-amz-"))
}
fn begins(word: &str, with: &str) -> bool {
    word.get(..with.len()).is_some_and(|w| w.eq_ignore_ascii_case(with))
}
/// Does this word ask for something that is only for keys? Others that mean nothing are passed over: people put ?v=2 behind the names of
/// their files.
fn is_closed(word: &str) -> bool {
    // (a link could make a page of an image with these)
    if lambda::is_word(word) {
        return true;
    }
    let changes = begins(word, "response-") || begins(word, "x-amz-");
    changes || WORDS.contains(&word) || matches!(word, "versionId" | "uploads" | "uploadId" | "delete")
}
/// Answers a request that nobody has signed. That a file was deleted, and which versions there were, is not for strangers.
pub fn visit(v: &mut Visit, r: &Request, q: &Query, peer: Peer, proxied: bool, place: Place) -> Result<Answer, No> {
    look(v, r, q, peer, proxied, place).map_err(|no| if no.status.starts_with("404") { No { more: String::new(), ..no } } else { no })
}
/// `peer`: who sends it. `proxied`: through a web server whose word is believed.
fn look(v: &mut Visit, r: &Request, q: &Query, peer: Peer, proxied: bool, Place { bucket, key, hosted }: Place) -> Result<Answer, No> {
    let reads = matches!(r.method, Method::Get | Method::Head) && r.len == 0 && !r.chunked;
    if !reads || !buckets::is_name(&bucket) || q.all().any(|(k, _)| is_closed(k)) {
        return Err(unsigned());
    }
    let mut files = Files::new(v.server());
    let open = files.bucket(&bucket)?.map(|b| Public::of(&b)).filter(Public::is_open).ok_or_else(unsigned)?;
    if !v.known_as(Who::Guest(peer.client))? {
        return Err(busy());
    }
    let lists = LISTS.iter().any(|w| q.has(w));
    let known = if key.is_empty() { &LISTS[..] } else { &FILES };
    let q = Query(q.all().filter(|(k, _)| known.contains(&&k[..])).cloned().collect());
    let refused = people::named(&*v.server().db.catalog()?, "", String::new());
    let mut c = Call { files, signed: Signed::nobody(), v, peer, facts: Facts::default(), r, q, bucket, key, hosted, about: "" };
    c.facts = Facts::of(&c, proxied);
    let open = Open { all: open, refused };
    match &open.all.index {
        _ if c.key.is_empty() && (lists || open.all.index.is_none()) => match (open.lists(&c), r.method) {
            (false, _) => Err(unsigned()),
            (_, Method::Head) => buckets::head(&mut c),
            _ => list::files(&mut c),
        },
        Some(index) => site(&mut c, &open, index),
        None => file(&mut c, &open),
    }
}
/// What the bucket is opened for, and what its policy refuses to everyone all the same.
struct Open {
    all: Public,
    refused: Rights,
}
impl Open {
    fn lists(&self, c: &Call) -> bool {
        self.all.lists() && !self.refused.is_refused(Act::ListBucket, &c.bucket, "", &c.facts)
    }
    fn shows(&self, c: &Call, key: &str) -> bool {
        self.all.shows(key) && !self.refused.is_refused(Act::GetObject, &c.bucket, key, &c.facts)
    }
}
fn file(c: &mut Call, open: &Open) -> Result<Answer, No> {
    if open.shows(c, &c.key) { objects::get(c) } else { Err(unsigned()) }
}

// ---- websites ----

/// A page of a website. A folder shows its index page, and what is not there the error page.
fn site(c: &mut Call, open: &Open, index: &str) -> Result<Answer, No> {
    // (without the slash, the links of the page would lead elsewhere)
    if c.key.is_empty() && !c.r.path.ends_with('/') {
        return Ok(to_folder(c.r));
    }
    let folder = c.key.is_empty() || c.key.ends_with('/');
    if folder {
        c.key.push_str(index);
    }
    let no = match file(c, open) {
        Err(no) if matches!(no.code, "NoSuchKey" | "AccessDenied") => no,
        done => return done,
    };
    if !folder {
        let page = format!("{}/{index}", c.key);
        if open.shows(c, &page) && c.files.card(&c.bucket, &page)?.is_some() {
            return Ok(to_folder(c.r));
        }
    }
    match open.all.error.as_ref().filter(|e| open.shows(c, e)) {
        Some(e) => error_page(c, e, no),
        None => Err(no),
    }
}
/// The same address with a slash behind it. A browser takes two slashes at the beginning, or a backslash as the second, for another host. A
/// path begins so if the bucket is in the name of ours and the key begins with one, so that one is escaped.
fn to_folder(r: &Request) -> Answer {
    let query = if r.query.is_empty() { String::new() } else { format!("?{}", r.query) };
    let path = match r.path.as_bytes().get(1) {
        Some(c @ (b'/' | b'\\')) => format!("/%{c:02X}{}", &r.path[2..]),
        _ => r.path.clone(),
    };
    plain("302 Found", format!("Location: {path}/{query}\r\n"))
}
/// The error page, whole: what the request says of parts and conditions was meant for another file.
fn error_page(c: &mut Call, key: &str, no: No) -> Result<Answer, No> {
    for _ in 0..3 {
        let Some(card) = c.files.card(&c.bucket, key)? else { break };
        let content = if c.r.method == Method::Head { Some(Box::new(std::io::empty()) as _) } else { c.files.read(&card, 0, card.size) };
        // (it was replaced just now)
        let Some(content) = content else { continue };
        c.v.stream(card.size, content);
        c.v.stay(!c.r.closes);
        return Ok(plain(no.status, objects::about(&card)));
    }
    Err(no)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn words() {
        assert!(["acl", "versions", "versionId", "uploads", "policy", "response-content-type", "Response-Expires", "x-amz-anything", "X-Amz-Date", "lambdaArn", "lambdaarn"].iter().all(|w| is_closed(w)));
        assert!(!["v", "", "utm_source", "prefix", "partNumber", "ü-amz"].iter().any(|w| is_closed(w)));
    }
    #[test]
    fn stays_here() {
        let to = |path: &str| {
            let mut r = Request::default();
            (r.path, r.query) = (path.into(), "a=1".into());
            to_folder(&r).more
        };
        assert_eq!(to("/box/docs"), "Location: /box/docs/?a=1\r\n");
        assert_eq!(to("//evil.com/docs"), "Location: /%2Fevil.com/docs/?a=1\r\n");
        assert_eq!(to("/\\evil.com/docs"), "Location: /%5Cevil.com/docs/?a=1\r\n");
        assert_eq!(to(""), "Location: /?a=1\r\n");
    }
    #[test]
    fn signed_in_whatever_way() {
        let signed = |q: &str| is_signed(&Request::default(), &Query::read(q).unwrap());
        assert!(signed("X-Amz-Signature=1") && signed("a=1&x-amz-algorithm") && signed("AWSAccessKeyId=a") && !signed("") && !signed("v=1&list-type=2"));
        let mut r = Request::default();
        r.headers.push(("authorization".into(), String::new()));
        assert!(is_signed(&r, &Query::default()));
    }
}

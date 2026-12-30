//! Who sends a request: the signature of version 4, in the header Authorization or in the link itself.
use super::Query;
use super::dates::from_signature;
use super::keys::S3Key;
use super::no::{No, denied, no};
use crate::base::clock::now_ms;
use crate::base::hash::hex;
use crate::commands::cmd::Server;
use crate::doors::web_server::{Method, Request};
use aws_lc_rs::{constant_time, digest, hmac};

/// How far the clocks may be apart.
const APART: i64 = 15 * 60_000;

/// What the signature says of the body.
#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    /// Nothing.
    Unsigned,
    /// Its SHA-256 in hex.
    Sum(String),
    /// It comes in pieces of S3's own (chunked.rs). `trailer`: headers follow the last one.
    Pieces { signed: bool, trailer: bool },
}
/// A signature that is right.
pub struct Signed {
    pub key: S3Key,
    pub payload: Payload,
    /// For the signatures of the pieces: the key made from the secret, the time, the scope, and the signature of the head.
    pub made: [u8; 32],
    pub time: String,
    pub scope: String,
    pub first: String,
}
pub fn sha(p: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, p).as_ref())
}
pub fn mac(key: &[u8], p: &[u8]) -> [u8; 32] {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, key), p).as_ref().try_into().unwrap()
}
/// As signatures want a name or a value: all but letters, digits and -._~ as %XX.
pub fn escape(s: &[u8], slash: bool) -> String {
    let mut o = String::with_capacity(s.len());
    for &c in s {
        match c {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => o.push(c as char),
            b'/' if !slash => o.push('/'),
            _ => o.push_str(&format!("%{c:02X}")),
        }
    }
    o
}
/// What a request says of its signature.
struct Claim {
    id: String,
    scope: String,
    headers: Vec<String>,
    time: String,
    signature: String,
    /// For a link: how many seconds it holds.
    holds: Option<i64>,
}
fn claim(r: &Request, q: &Query) -> Result<Claim, No> {
    let broken = || no("400 Bad Request", "AuthorizationHeaderMalformed", "The signature of this request can't be read. It has to be of version 4.");
    let (credential, headers, signature, time, holds) = match r.header("authorization") {
        Some(a) => {
            let a = a.strip_prefix("AWS4-HMAC-SHA256").ok_or_else(broken)?;
            let part = |name: &str| a.split(',').find_map(|p| p.trim().strip_prefix(name)?.strip_prefix('=')).ok_or_else(broken);
            (part("Credential")?.to_string(), part("SignedHeaders")?.to_string(), part("Signature")?.to_string(), r.header("x-amz-date").ok_or_else(broken)?.to_string(), None)
        }
        None if q.get("X-Amz-Algorithm") == Some("AWS4-HMAC-SHA256") => {
            let part = |name: &str| q.get(name).map(String::from).ok_or_else(broken);
            let holds = part("X-Amz-Expires")?.parse::<i64>().ok().filter(|n| (1..=604_800).contains(n)).ok_or_else(broken)?;
            (part("X-Amz-Credential")?, part("X-Amz-SignedHeaders")?, part("X-Amz-Signature")?, part("X-Amz-Date")?, Some(holds))
        }
        None => return Err(denied("Sign the request with a key. The dashboard's page \"Files\" makes them.")),
    };
    let (id, scope) = credential.split_once('/').ok_or_else(broken)?;
    let s: Vec<&str> = scope.split('/').collect();
    if s.len() != 4 || s[2] != "s3" || s[3] != "aws4_request" || !time.starts_with(s[0]) {
        return Err(broken());
    }
    Ok(Claim { id: id.into(), scope: scope.into(), headers: headers.split(';').map(String::from).collect(), time, signature, holds })
}
/// Whose request this is, or why it isn't let in.
pub fn check(srv: &Server, r: &Request, q: &Query) -> Result<Signed, No> {
    let c = claim(r, q)?;
    let at = from_signature(&c.time).ok_or_else(|| denied("The time of the signature can't be read."))?;
    let now = now_ms();
    match c.holds {
        Some(s) if now > at + s * 1000 => return Err(denied("This link has expired.")),
        Some(_) if at > now + APART => return Err(denied("This link does not hold yet.")),
        None if (now - at).abs() > APART => return Err(no("403 Forbidden", "RequestTimeTooSkewed", "The clocks of the sender and the server are more than 15 minutes apart.")),
        _ => {}
    }
    let key = S3Key::find(srv, &c.id).ok_or_else(|| no("403 Forbidden", "InvalidAccessKeyId", "There is no key with this id."))?;
    let said = r.header("x-amz-content-sha256").unwrap_or("UNSIGNED-PAYLOAD");
    if !c.headers.iter().any(|h| h == "host") {
        return Err(denied("The signature has to cover the header Host."));
    }
    let made = made(&key.secret, &c.scope);
    let text = format!("AWS4-HMAC-SHA256\n{}\n{}\n{}", c.time, c.scope, sha(canonical(r, q, &c.headers, said).as_bytes()));
    if constant_time::verify_slices_are_equal(hex(&mac(&made, text.as_bytes())).as_bytes(), c.signature.as_bytes()).is_err() {
        return Err(no("403 Forbidden", "SignatureDoesNotMatch", "The signature is not that of this request. Look at the secret, and at what changes the request on its way."));
    }
    Ok(Signed { key, payload: payload(said)?, made, time: c.time, scope: c.scope, first: c.signature })
}
/// The key for one day, made from the secret.
fn made(secret: &str, scope: &str) -> [u8; 32] {
    let mut k = format!("AWS4{secret}").into_bytes();
    for part in scope.split('/') {
        k = mac(&k, part.as_bytes()).to_vec();
    }
    k.try_into().unwrap()
}
fn payload(said: &str) -> Result<Payload, No> {
    Ok(match said {
        "UNSIGNED-PAYLOAD" => Payload::Unsigned,
        "STREAMING-UNSIGNED-PAYLOAD-TRAILER" => Payload::Pieces { signed: false, trailer: true },
        "STREAMING-AWS4-HMAC-SHA256-PAYLOAD" => Payload::Pieces { signed: true, trailer: false },
        "STREAMING-AWS4-HMAC-SHA256-PAYLOAD-TRAILER" => Payload::Pieces { signed: true, trailer: true },
        s if s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()) => Payload::Sum(s.to_ascii_lowercase()),
        _ => return Err(no("400 Bad Request", "InvalidArgument", "x-amz-content-sha256 is not known.")),
    })
}
/// The request in the form that is signed.
fn canonical(r: &Request, q: &Query, headers: &[String], said: &str) -> String {
    let method = match r.method {
        Method::Get => "GET",
        Method::Head => "HEAD",
        Method::Post => "POST",
        Method::Delete => "DELETE",
        Method::Put => "PUT",
        Method::Options => "OPTIONS",
    };
    let mut query: Vec<(String, String)> = q.all().filter(|p| p.0 != "X-Amz-Signature").map(|(k, v)| (escape(k.as_bytes(), true), escape(v.as_bytes(), true))).collect();
    query.sort();
    let query: Vec<String> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut o = format!("{method}\n{}\n{}\n", escape(&super::unescape(&r.path), false), query.join("&"));
    for h in headers {
        let all: Vec<String> = r.headers.iter().filter(|x| x.0 == *h).map(|x| x.1.split_ascii_whitespace().collect::<Vec<_>>().join(" ")).collect();
        o.push_str(&format!("{h}:{}\n", all.join(",")));
    }
    format!("{o}\n{}\n{said}", headers.join(";"))
}

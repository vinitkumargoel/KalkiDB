//! GET /bucket/key?lambdaArn=arn:minio:s3-object-lambda::NAME:webhook: the file as a program of the user makes it, as MinIO's Object Lambda
//! does it. The program is asked with POST. It gets a link to the file and says in the body of its answer what the reader gets. Which
//! programs there are, an administrator says (doors/files/functions.rs).
//!
//! Whoever asks for a changed file must never get the file itself: he would believe that it was changed, and a page would show what was to
//! be hidden. So a request with this word is answered by the program or refused, whatever else it asks for. The word is part of what is
//! signed in a link, so nobody who has a link can take it out.
use super::links::signed;
use super::no::{No, busy, denied, invalid, no, not_here};
use super::objects::{KEPT, as_wanted, guard, line, meta};
use super::xml::escaped;
use super::{Call, Query, plain, versions};
use crate::base::clock::now_ms;
use crate::base::hash::hex;
use crate::doors::files::Card;
use crate::doors::files::functions::Function;
use crate::doors::web_server::{Answer, Method};
use crate::types::bson::random_bytes;
use crate::types::json_text::quote;
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::*};

const WORD: &str = "lambdaArn";
/// So many programs are asked at a time. Each reads the file with a request of its own, which needs a place too.
const MOST: usize = 64;
/// The link to the file holds so many seconds. Long enough to begin to read it: what is being read is read to its end.
const HOLDS: i64 = 600;
/// What of a request is not for the program: it could ask for other files with it.
const HIDDEN: [&str; 4] = ["authorization", "proxy-authorization", "cookie", "x-amz-security-token"];
const FORWARDED: &str = "x-amz-fwd-header-";

/// Where the door is, for the links.
static AT: OnceLock<SocketAddr> = OnceLock::new();
pub fn open_at(l: Option<&TcpListener>) {
    if let Some(at) = l.and_then(|l| l.local_addr().ok()) {
        AT.get_or_init(|| at);
    }
}
/// Whoever writes it otherwise means it all the same, and has to learn that.
pub fn is_word(word: &str) -> bool {
    word.eq_ignore_ascii_case(WORD)
}
pub fn is_asked(q: &Query) -> bool {
    q.all().any(|p| is_word(&p.0))
}
struct Busy;
static ASKED: AtomicUsize = AtomicUsize::new(0);
impl Busy {
    fn take() -> Option<Busy> {
        ASKED.try_update(AcqRel, Acquire, |n| (n < MOST).then_some(n + 1)).ok().map(|_| Busy)
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        ASKED.fetch_sub(1, AcqRel);
    }
}
/// The name in arn:minio:s3-object-lambda:<region>:<name>:webhook.
fn name_in(arn: &str) -> Option<&str> {
    match arn.split(':').collect::<Vec<_>>()[..] {
        ["arn", _, "s3-object-lambda", _, name, "webhook"] => Some(name),
        _ => None,
    }
}
pub fn arn(name: &str) -> String {
    format!("arn:minio:s3-object-lambda::{name}:webhook")
}
fn wrong(code: &'static str, why: impl Into<String>) -> No {
    no("400 Bad Request", code, why)
}

pub fn get(c: &mut Call) -> Result<Answer, No> {
    let also = c.q.all().find(|(k, _)| !is_word(k) && !matches!(&k[..], "versionId" | "x-id") && !k.starts_with("response-") && !k.get(..6).is_some_and(|b| b.eq_ignore_ascii_case("x-amz-")));
    if c.r.method != Method::Get || c.bucket.is_empty() || c.key.is_empty() || !c.about.is_empty() {
        return Err(not_here(&format!("{WORD} in this kind of request. A function changes a file that is read with GET")));
    }
    if let Some((k, _)) = also {
        return Err(not_here(&format!("\"{}\" together with {WORD}", k.escape_default())));
    }
    if c.r.header("service-worker").is_some() {
        return Err(denied("A service worker can only come from a bucket that is a website."));
    }
    let mut arns = c.q.all().filter(|p| is_word(&p.0)).map(|p| &p.1[..]);
    let (Some(name), None) = (arns.next().and_then(name_in), arns.next()) else {
        return Err(invalid(format!("{WORD} has to be arn:minio:s3-object-lambda::NAME:webhook, with the name of a function.")));
    };
    let f = Function::find(&mut c.files, name)?.filter(|f| f.on).ok_or_else(|| no("404 Not Found", "LambdaNotFound", "There is no function of this name, or it is switched off."))?;
    // (that a file is not here needs no program)
    versions::find(&mut c.files, &c.bucket, &c.key, c.q.get("versionId"))?;
    let busy = Busy::take().ok_or_else(busy)?;
    let needs = c.v.server().tls.as_ref().is_some_and(|t| t.mode() == 3);
    if f.server.is_empty() && needs {
        return Err(no("500 Internal Server Error", "LambdaInvalidEnvironment", "This server only takes encrypted connections. An administrator has to say with \"server\" by which name the function reaches it."));
    }
    let (route, token) = (hex(&random_bytes::<16>()), hex(&random_bytes::<32>()));
    let srv = c.v.server().clone();
    let reply = f.ask(&srv, |here| question(c, &f.server, here, &route, &token)).map_err(|why| no("503 Service Unavailable", "ServiceUnavailable", format!("The function gives no answer. {why}")))?;
    let same = |name, s: &str| reply.header(name).is_some_and(|h| aws_lc_rs::constant_time::verify_slices_are_equal(h.as_bytes(), s.as_bytes()).is_ok());
    if !(same("x-amz-request-route", &route) && same("x-amz-request-token", &token)) {
        return Err(match reply.code() {
            200..=299 => wrong("LambdaInvalidResponse", "The answer of the function has not the headers x-amz-request-route and x-amz-request-token that belong to this request."),
            n => wrong("LambdaRuntimeError", format!("The function answers with the status {n}.")),
        });
    }
    let code = match reply.header("x-amz-fwd-status") {
        Some(s) => s.parse().unwrap_or(0),
        None => reply.code(),
    };
    let Some(status) = status(code) else { return Err(wrong("LambdaInvalidResponse", format!("The function wants the status {code}, which a file can't have."))) };
    if code >= 400 {
        return Ok(refusal(status, reply.header("x-amz-fwd-error-code"), reply.header("x-amz-fwd-error-message")));
    }
    let more = headers(c, reply.headers())?;
    if code != 304 {
        let (len, content) = (reply.len(), Box::new(Held(reply, busy)));
        match len {
            Some(n) => c.v.stream(n, content),
            None => c.v.stream_open(content),
        }
    }
    c.v.stay(!c.r.closes);
    Ok(plain(status, more))
}
/// An answer that keeps its place until it has gone.
struct Held<R>(R, #[allow(dead_code)] Busy);
impl<R: Read> Read for Held<R> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}

// ---- what the program is asked ----

fn question(c: &Call, server: &str, here: Option<IpAddr>, route: &str, token: &str) -> Vec<u8> {
    let at = AT.get().copied().unwrap_or_else(|| (Ipv4Addr::LOCALHOST, 0).into());
    // (a door that is open everywhere is also where the program sees this machine)
    let ip = if at.ip().is_unspecified() { here.unwrap_or(Ipv4Addr::LOCALHOST.into()) } else { at.ip() };
    let own = format!("http://{}", SocketAddr::new(ip, at.port()));
    let server = if server.is_empty() { &own } else { server };
    // (the signature has the host as programs send it: without the port that is usual)
    let (scheme, host) = server.split_once("://").unwrap_or(("http", server));
    let host = host.strip_suffix(if scheme == "https" { ":443" } else { ":80" }).unwrap_or(host);
    let version = versions::wanted(c.q.get("versionId")).map(|v| ("versionId", v.to_string()));
    let link = format!("{scheme}://{host}{}", signed(&c.signed.key, host, "GET", &c.bucket, &c.key, now_ms(), HOLDS, version));
    let query: Vec<&str> = c.r.query.split('&').filter(|p| !p.get(..6).is_some_and(|b| b.eq_ignore_ascii_case("x-amz-"))).collect();
    let safe = c.v.encrypted() || c.r.header("x-forwarded-proto").is_some_and(|p| p.eq_ignore_ascii_case("https"));
    let url = format!("http{}://{}{}?{}", if safe { "s" } else { "" }, c.r.header("host").unwrap_or(""), c.r.path, query.join("&"));
    let headers = c.r.headers.iter().filter(|h| !HIDDEN.contains(&&h.0[..])).map(|(k, v)| (k.as_str(), v.as_str()));
    event(&link, route, token, &c.signed.key.id, &url, headers)
}
/// As MinIO writes it.
fn event<'a>(link: &str, route: &str, token: &str, key: &str, url: &str, headers: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<u8> {
    let mut o = vec![];
    let mut put = |before: &str, s: &str| {
        o.extend(before.as_bytes());
        quote(s.as_bytes(), &mut o);
    };
    put("{\"protocolVersion\":", "1.0");
    put(",\"getObjectContext\":{\"outputRoute\":", route);
    put(",\"outputToken\":", token);
    put(",\"inputS3Url\":", link);
    put("},\"userIdentity\":{\"type\":", "IAMUser");
    put(",\"principalId\":", key);
    put(",\"accessKeyId\":", key);
    put("},\"userRequest\":{\"url\":", url);
    // (a header may come more than once)
    let mut all: Vec<(String, Vec<&str>)> = vec![];
    for (k, v) in headers {
        let k = usual(k);
        match all.iter_mut().find(|h| h.0 == k) {
            Some(h) => h.1.push(v),
            None => all.push((k, vec![v])),
        }
    }
    let mut before = ",\"headers\":{".to_string();
    for (k, vs) in &all {
        put(&before, k);
        for (i, v) in vs.iter().enumerate() {
            put(if i == 0 { ":[" } else { "," }, v);
        }
        before = "],".into();
    }
    o.extend(if all.is_empty() { ",\"headers\":{}}}".as_bytes() } else { b"]}}}" });
    o
}
/// The name of a header as MinIO writes it, as programs look for it: User-Agent.
fn usual(name: &str) -> String {
    name.split('-').map(|w| w.get(..1).map_or(String::new(), |f| f.to_ascii_uppercase() + &w[1..])).collect::<Vec<_>>().join("-")
}

// ---- what the reader gets ----

fn status(code: u16) -> Option<&'static str> {
    Some(match code {
        200 => "200 OK",
        206 => "206 Partial Content",
        304 => "304 Not Modified",
        400 => "400 Bad Request",
        401 => "401 Unauthorized",
        403 => "403 Forbidden",
        404 => "404 Not Found",
        405 => "405 Method Not Allowed",
        409 => "409 Conflict",
        411 => "411 Length Required",
        412 => "412 Precondition Failed",
        416 => "416 Range Not Satisfiable",
        500 => "500 Internal Server Error",
        503 => "503 Service Unavailable",
        _ => return None,
    })
}
fn refusal(status: &'static str, code: Option<&str>, why: Option<&str>) -> Answer {
    let code = code.filter(|c| !c.is_empty()).unwrap_or("LambdaFunctionError");
    let why = why.unwrap_or("The function has refused this request.");
    let body = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{}</Code><Message>{}</Message></Error>", escaped(code), escaped(why));
    Answer { kind: "application/xml", body: body.into(), ..plain(status, String::new()) }
}
/// Only headers that say what a file is: the program is another one than this server, and has no say in what browsers may do here.
fn headers(c: &Call, all: &[(String, String)]) -> Result<String, No> {
    let sent = |name: &str| all.iter().find(|h| h.0.strip_prefix(FORWARDED) == Some(name)).map(|h| h.1.clone());
    // (many programs say of what kind their answer is only in the usual way)
    let own = |name: &str| all.iter().find(|h| h.0 == name).map(|h| h.1.clone());
    let mut card = Card { kind: sent("content-type").or_else(|| own("content-type")).unwrap_or("application/octet-stream".into()), ..Card::default() };
    let of_file = |h: &&str| Some((h.to_string(), sent(h).or_else(|| own(h).filter(|_| *h == "content-encoding"))?));
    card.headers = KEPT.iter().filter_map(of_file).collect();
    as_wanted(c, &mut card)?;
    let mut o = String::new();
    line(&mut o, "Content-Type", &card.kind);
    card.headers.iter().for_each(|(k, v)| line(&mut o, k, v));
    for name in ["ETag", "Last-Modified", "Accept-Ranges", "Content-Range"] {
        if let Some(v) = sent(&name.to_ascii_lowercase()) {
            line(&mut o, name, &v);
        }
    }
    for (k, v) in all.iter().filter_map(|(k, v)| Some((k.strip_prefix(FORWARDED)?.strip_prefix("x-amz-meta-")?, v))) {
        meta(&mut o, k, v);
    }
    Ok(o + &guard(c, &card, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        assert_eq!(name_in("arn:minio:s3-object-lambda::mask:webhook"), Some("mask"));
        assert_eq!(name_in("arn:kalkidb:s3-object-lambda:us-east-1:a-b:webhook"), Some("a-b"));
        for s in ["", "mask", "arn:aws:lambda:us-east-1:1:function:mask", "arn:minio:s3-object-lambda::mask:kafka", "arn:minio:s3-object-lambda::a:b:webhook"] {
            assert_eq!(name_in(s), None, "{s}");
        }
        assert!(is_asked(&Query::read("a=1&lambdaarn").unwrap()) && !is_asked(&Query::read("a=lambdaArn").unwrap()));
    }
    #[test]
    fn an_event() {
        let h = [("user-agent", "a\"b"), ("x", "1"), ("x", "2")];
        assert_eq!(
            String::from_utf8(event("l", "r", "t", "k", "u", h.into_iter())).unwrap(),
            r#"{"protocolVersion":"1.0","getObjectContext":{"outputRoute":"r","outputToken":"t","inputS3Url":"l"},"userIdentity":{"type":"IAMUser","principalId":"k","accessKeyId":"k"},"userRequest":{"url":"u","headers":{"User-Agent":["a\"b"],"X":["1","2"]}}}"#
        );
        assert!(event("", "", "", "", "", [].into_iter()).ends_with(b"\"headers\":{}}}"));
    }
}

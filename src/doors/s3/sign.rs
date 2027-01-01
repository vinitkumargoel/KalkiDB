//! Who sends a request: the signature of version 4, in the header Authorization or in the link itself.
use super::Query;
use super::dates::{from_http, from_signature};
use super::form::Rest;
use super::keys::S3Key;
use super::no::{No, denied, invalid, no};
use super::temp;
use super::visitors::unsigned;
use crate::base::clock::{civil, now_ms};
use crate::base::hash::hex;
use crate::commands::cmd::Server;
use crate::doors::files::copies::REPLICA;
use crate::doors::web_server::{Method, Request};
use crate::types::date::DAY;
use aws_lc_rs::{constant_time, digest, hmac};

/// Where the token of a temporary key is, in the head or in a form.
const TOKEN: &str = "x-amz-security-token";
/// How far the clocks may be apart.
const APART: i64 = 15 * 60_000;
/// The header that proxies change, and what programs for S3 send in it. Empty: they signed that there is none.
const ENCODINGS: &str = "accept-encoding";
const SENT: [&str; 8] = ["identity", "gzip", "", "gzip, deflate", "gzip, deflate, br", "gzip, deflate, br, zstd", "gzip,deflate", "*"];
/// So many headers can be signed.
const MOST_SIGNED: usize = 100;

/// What the signature says of the body.
#[derive(Clone, Debug, PartialEq)]
pub enum Payload {
    /// Nothing.
    Unsigned,
    /// Its SHA-256 in hex.
    Sum(String),
    /// It comes in pieces of S3's own (chunked.rs). `trailer`: headers follow the last one.
    Pieces { signed: bool, trailer: bool },
    /// It is a form, whose fields have been read. The signature covers its policy.
    Form(Rest),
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
impl Signed {
    /// For a request that nobody has signed: its key may do nothing. What it gets is decided in visitors.rs.
    pub fn nobody() -> Signed {
        Signed { key: S3Key::nobody(), payload: Payload::Unsigned, made: [0; 32], time: String::new(), scope: String::new(), first: String::new() }
    }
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
#[derive(Debug)]
struct Claim {
    id: String,
    scope: String,
    /// The names of the headers that are signed.
    headers: Vec<String>,
    time: String,
    signature: String,
    /// For a link: how many seconds it holds.
    holds: Option<i64>,
}
fn old() -> No {
    no(
        "400 Bad Request",
        "InvalidRequest",
        "KalkiDB takes signatures of version 4 only (AWS4-HMAC-SHA256). Tell your program to use it: in boto3 with Config(signature_version=\"s3v4\"), in s3cmd without --signature-v2.",
    )
}
fn claim(r: &Request, q: &Query) -> Result<Claim, No> {
    let c = match r.header("authorization") {
        Some(_) if q.has("X-Amz-Algorithm") || q.has("X-Amz-Signature") => return Err(invalid("The request has two signatures: one in the header Authorization and one in the link.")),
        Some(a) => in_header(r, a)?,
        None if q.has("X-Amz-Algorithm") => in_link(q)?,
        None if q.has("AWSAccessKeyId") && q.has("Signature") => return Err(old()),
        None => return Err(unsigned()),
    };
    in_scope(c, "s3")
}
/// Is the scope of the signature that of a request to this service?
fn in_scope(c: Claim, service: &str) -> Result<Claim, No> {
    // the day, the region, the service and a fixed word
    let s: Vec<&str> = c.scope.split('/').collect();
    if s.len() != 4 || s[0].len() != 8 || !c.time.starts_with(s[0]) || s[2] != service || s[3] != "aws4_request" {
        return Err(no("400 Bad Request", malformed(c.holds.is_some()), format!("The credential of the signature has to be <key>/<day>/<region>/{service}/aws4_request, with the day of the request.")));
    }
    // (all programs for S3 send them so)
    if c.headers.len() > MOST_SIGNED || c.headers.windows(2).any(|w| w[0] >= w[1]) || !c.headers.iter().all(|h| is_name(h)) {
        return Err(no("400 Bad Request", malformed(c.holds.is_some()), "SignedHeaders has to name up to 100 headers in small letters, sorted, each once."));
    }
    Ok(c)
}
/// Can a header have this name? In small letters, as signatures want it.
fn is_name(h: &str) -> bool {
    !h.is_empty() && h.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"!#$%&'*+-.^_`|~".contains(&c))
}
fn malformed(link: bool) -> &'static str {
    if link { "AuthorizationQueryParametersError" } else { "AuthorizationHeaderMalformed" }
}
fn in_header(r: &Request, a: &str) -> Result<Claim, No> {
    let broken = || no("400 Bad Request", malformed(false), "The header Authorization can't be read. It has to have Credential, SignedHeaders and Signature, and x-amz-date has to say the time.");
    let Some((kind, a)) = a.split_once(' ') else { return Err(broken()) };
    if kind != "AWS4-HMAC-SHA256" {
        return Err(old());
    }
    let part = |name: &str| a.split(',').find_map(|p| p.trim().strip_prefix(name)?.strip_prefix('=')).ok_or_else(broken);
    let (id, scope) = part("Credential")?.split_once('/').ok_or_else(broken)?;
    let time = match (r.header("x-amz-date"), r.header("date")) {
        (Some(t), _) => t.to_string(),
        (None, Some(t)) => from_http(t).map(for_signature).unwrap_or(t.to_string()),
        _ => return Err(broken()),
    };
    Ok(Claim { id: id.into(), scope: scope.into(), headers: part("SignedHeaders")?.split(';').map(String::from).collect(), time, signature: part("Signature")?.into(), holds: None })
}
fn in_link(q: &Query) -> Result<Claim, No> {
    let broken = |why: &str| no("400 Bad Request", malformed(true), format!("The signature in this link can't be read: {why}."));
    if q.get("X-Amz-Algorithm") != Some("AWS4-HMAC-SHA256") {
        return Err(old());
    }
    let part = |name: &str| q.get(name).ok_or_else(|| broken(&format!("{name} is missing")));
    let holds = part("X-Amz-Expires")?.parse().ok().filter(|n| (1..=604_800).contains(n)).ok_or_else(|| broken("X-Amz-Expires has to be from 1 to 604800 seconds"))?;
    let (id, scope) = part("X-Amz-Credential")?.split_once('/').ok_or_else(|| broken("X-Amz-Credential has no slash"))?;
    let headers = part("X-Amz-SignedHeaders")?.split(';').map(String::from).collect();
    Ok(Claim { id: id.into(), scope: scope.into(), headers, time: part("X-Amz-Date")?.into(), signature: part("X-Amz-Signature")?.into(), holds: Some(holds) })
}
/// Whose request this is, or why it isn't let in.
pub fn check(srv: &Server, r: &Request, q: &Query) -> Result<Signed, No> {
    let c = claim(r, q)?;
    in_time(&c, now_ms())?;
    let token = if c.holds.is_some() { q.get("X-Amz-Security-Token").or(r.header(TOKEN)) } else { r.header(TOKEN) };
    let key = temp::any(srv, &c.id, token)?;
    let (made, payload) = proven(&c, &key.secret, r, q)?;
    Ok(Signed { key, payload, made, time: c.time, scope: c.scope, first: c.signature })
}
/// The same for the form with which a program asks for a temporary key: it is signed for another service, and its body may be known from
/// that alone.
pub fn check_form(srv: &Server, r: &Request, q: &Query, body: &[u8]) -> Result<Signed, No> {
    let c = in_scope(in_header(r, r.header("authorization").ok_or_else(|| denied("Sign this request with a key."))?)?, "sts")?;
    in_time(&c, now_ms())?;
    let key = temp::any(srv, &c.id, r.header(TOKEN))?;
    let sum = sha(body);
    if r.header("x-amz-content-sha256").is_some_and(|s| !s.eq_ignore_ascii_case(&sum)) {
        return Err(no("400 Bad Request", "XAmzContentSHA256Mismatch", "The body is not the one that was signed."));
    }
    let (made, payload) = signed_as(&c, &key.secret, r, q, r.header("x-amz-content-sha256").unwrap_or(&sum))?;
    Ok(Signed { key, payload, made, time: c.time, scope: c.scope, first: c.signature })
}
/// The same for a form, which has the signature in its fields. It covers the policy alone, as it stands there, so all else is for the
/// policy to say. `field`: the value of the field with this name, which is in small letters.
pub fn of_form<'a>(srv: &Server, field: &dyn Fn(&str) -> Option<&'a str>) -> Result<Signed, No> {
    let policy = field("policy").ok_or_else(|| denied("The form has no policy. A program with a key has to make one, as generate_presigned_post of boto3 does."))?;
    if field("x-amz-algorithm").map_or(field("signature").is_some(), |a| a != "AWS4-HMAC-SHA256") {
        return Err(old());
    }
    let part = |name: &str| field(name).ok_or_else(|| invalid(format!("A form with a policy has to have the field {name}.")));
    let (id, scope) = part("x-amz-credential")?.split_once('/').ok_or_else(|| invalid("The field x-amz-credential has no slash."))?;
    // (a key for one day holds for a week, whatever the policy says)
    let c = in_scope(Claim { id: id.into(), scope: scope.into(), headers: vec![], time: part("x-amz-date")?.into(), signature: part("x-amz-signature")?.into(), holds: Some(604_800) }, "s3")?;
    in_time(&c, now_ms())?;
    let key = temp::any(srv, &c.id, field(TOKEN))?;
    let made = made(&key.secret, &c.scope);
    if constant_time::verify_slices_are_equal(hex(&mac(&made, policy.as_bytes())).as_bytes(), c.signature.as_bytes()).is_err() {
        return Err(no("403 Forbidden", "SignatureDoesNotMatch", "The signature is not that of the form's policy. Look at the secret, and whether the page sends the policy as it was made."));
    }
    Ok(Signed { key, payload: Payload::Unsigned, made, time: c.time, scope: c.scope, first: c.signature })
}
fn in_time(c: &Claim, now: i64) -> Result<(), No> {
    let at = from_signature(&c.time).ok_or_else(|| denied("The time of the signature can't be read."))?;
    match c.holds {
        Some(s) if now > at + s * 1000 => Err(denied("This link or form has expired.")),
        Some(_) if at > now + APART => Err(denied("This link or form does not hold yet.")),
        None if (now - at).abs() > APART => Err(no("403 Forbidden", "RequestTimeTooSkewed", "The clocks of the sender and the server are more than 15 minutes apart.")),
        _ => Ok(()),
    }
}
/// Is the signature made with this secret, and for this request? Gives the key of the day, and what is known of the body.
fn proven(c: &Claim, secret: &str, r: &Request, q: &Query) -> Result<([u8; 32], Payload), No> {
    let said = match r.header("x-amz-content-sha256") {
        Some(s) => s,
        None if c.holds.is_some() => q.get("X-Amz-Content-Sha256").unwrap_or("UNSIGNED-PAYLOAD"),
        None => return Err(no("400 Bad Request", "InvalidRequest", "The header x-amz-content-sha256 is missing.")),
    };
    signed_as(c, secret, r, q, said)
}
/// The same, where it is known what the signature says of the body.
fn signed_as(c: &Claim, secret: &str, r: &Request, q: &Query, said: &str) -> Result<([u8; 32], Payload), No> {
    let has = |h: &str| c.headers.iter().any(|x| x == h);
    if !has("host") {
        return Err(denied("The signature has to cover the header Host."));
    }
    // else whoever is in between could add one. The first two are in the signed text anyway, and the last is added by a proxy of Amazon's
    let free = ["x-amz-date", "x-amz-content-sha256", "x-amz-cf-id"];
    if let Some((h, _)) = r.headers.iter().find(|(h, _)| (h.starts_with("x-amz-") || h == REPLICA) && !has(h) && (c.holds.is_some() && h == "x-amz-date" || !free.contains(&&h[..]))) {
        return Err(denied(format!("The signature has to cover the header {h}.")));
    }
    let made = made(secret, &c.scope);
    let fits = |r: &Request| {
        let text = format!("AWS4-HMAC-SHA256\n{}\n{}\n{}", c.time, c.scope, sha(canonical(r, q, &c.headers, said).as_bytes()));
        constant_time::verify_slices_are_equal(hex(&mac(&made, text.as_bytes())).as_bytes(), c.signature.as_bytes()).is_ok()
    };
    if !fits(r) && !(has(ENCODINGS) && rewritten(r).any(|r| fits(&r))) {
        return Err(no("403 Forbidden", "SignatureDoesNotMatch", "The signature is not that of this request. Look at the secret, and at what changes the request on its way, as a proxy that sends another Host."));
    }
    Ok((made, payload(said)?))
}
/// What the request may have been before a proxy wrote an Accept-Encoding of its own into it, as Cloudflare does with every one. Some programs
/// sign that header, rclone and others made with Amazon's library for Go among them. Nothing here depends on what it says, so that it is
/// another one harms nobody, and all else has to be as it was signed.
fn rewritten(r: &Request) -> impl Iterator<Item = Request> {
    let mut bare = r.clone();
    bare.headers.retain(|h| h.0 != ENCODINGS);
    SENT.iter().map(move |v| {
        let mut r = bare.clone();
        r.headers.push((ENCODINGS.into(), v.to_string()));
        r
    })
}
/// A time as signatures have it.
fn for_signature(ms: i64) -> String {
    let ((y, m, d), s) = (civil(ms.div_euclid(DAY)), ms.rem_euclid(DAY) / 1000);
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", s / 3600, s / 60 % 60, s % 60)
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

#[cfg(test)]
pub mod tests {
    use super::super::chunked::Chain;
    use super::*;

    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const MAY_24: i64 = 1_369_353_600_000;

    /// For the pieces of a request in Amazon's documentation whose own signature is this one.
    pub fn example(first: &str) -> Chain {
        let scope = "20130524/us-east-1/s3/aws4_request";
        Chain::new(made(SECRET, scope), "20130524T000000Z", scope, first)
    }
    fn request(method: Method, target: &str, headers: &[(&str, &str)]) -> Request {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut r = Request::default();
        (r.method, r.path, r.query) = (method, path.into(), query.into());
        r.headers = headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        r
    }
    fn ask(r: &Request) -> Result<Payload, No> {
        let q = Query::read(&r.query).ok_or_else(|| invalid("query"))?;
        let c = claim(r, &q)?;
        in_time(&c, MAY_24)?;
        proven(&c, SECRET, r, &q).map(|p| p.1)
    }
    /// Signs a request in the way that Amazon describes, with these headers.
    fn sign(r: &mut Request, headers: &str, canonical: &str) {
        let scope = "20130524/us-east-1/s3/aws4_request";
        let text = format!("AWS4-HMAC-SHA256\n20130524T000000Z\n{scope}\n{}", sha(canonical.as_bytes()));
        let s = hex(&mac(&made(SECRET, scope), text.as_bytes()));
        r.headers.push(("authorization".into(), format!("AWS4-HMAC-SHA256 Credential=K/{scope}, SignedHeaders={headers}, Signature={s}")));
    }
    fn documented(method: Method, target: &str, more: &[(&str, &str)], sum: &str, signed: &str, signature: &str) -> Request {
        let a = format!("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20130524/us-east-1/s3/aws4_request,SignedHeaders={signed},Signature={signature}");
        let host = if sum.starts_with("STREAMING") { "s3.amazonaws.com" } else { "examplebucket.s3.amazonaws.com" };
        request(method, target, &[&[("host", host), ("x-amz-date", "20130524T000000Z"), ("x-amz-content-sha256", sum), ("authorization", &a)], more].concat())
    }
    /// The examples of Amazon's documentation.
    #[test]
    fn vectors() {
        let three = "host;x-amz-content-sha256;x-amz-date";
        let hello = sha(b"Welcome to Amazon S3.");
        let put = [("date", "Fri, 24 May 2013 00:00:00 GMT"), ("x-amz-storage-class", "REDUCED_REDUNDANCY")];
        let pieces = [("content-encoding", "aws-chunked"), ("x-amz-decoded-content-length", "66560"), ("content-length", "66824"), ("x-amz-storage-class", "REDUCED_REDUNDANCY")];
        for r in [
            documented(Method::Get, "/test.txt", &[("range", "bytes=0-9")], EMPTY, "host;range;x-amz-content-sha256;x-amz-date", "f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"),
            documented(Method::Put, "/test$file.text", &put, &hello, "date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class", "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"),
            documented(Method::Put, "/test%24file.text", &put, &hello, "date;host;x-amz-content-sha256;x-amz-date;x-amz-storage-class", "98ad721746da40c64f1a55b78f14c238d841ea1380cd77a1b5971af0ece108bd"),
            documented(Method::Get, "/?lifecycle", &[], EMPTY, three, "fea454ca298b7da1c68078a5d1bdbfbbe0d65c699e0f91ac7a200a0136783543"),
            documented(Method::Get, "/?prefix=J&max-keys=2", &[], EMPTY, three, "34b48302e7b5fa45bde8084f4b7868a86f0a534bc59db6670ed5711ef69dc6f7"),
            documented(
                Method::Put,
                "/examplebucket/chunkObject.txt",
                &pieces,
                "STREAMING-AWS4-HMAC-SHA256-PAYLOAD",
                "content-encoding;content-length;host;x-amz-content-sha256;x-amz-date;x-amz-decoded-content-length;x-amz-storage-class",
                "4f232c4386841ef735655705268965c44a0e4690baa4adea153f7db9fa80a0a9",
            ),
        ] {
            ask(&r).unwrap_or_else(|e| panic!("{} {}: {e:?}", r.path, r.query));
            // and none of it holds for something else
            let mut other = request(r.method, &format!("{}?{}", r.path, r.query), &[]);
            other.headers = r.headers.clone();
            other.path.push('x');
            assert_eq!(ask(&other).unwrap_err().code, "SignatureDoesNotMatch");
            (other.path, other.method) = (r.path.clone(), Method::Delete);
            assert_eq!(ask(&other).unwrap_err().code, "SignatureDoesNotMatch");
        }
    }
    const LINK: &str = "/test.txt?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential=AKIAIOSFODNN7EXAMPLE%2F20130524%2Fus-east-1%2Fs3%2Faws4_request&X-Amz-Date=20130524T000000Z&X-Amz-Expires=86400&X-Amz-SignedHeaders=host&X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404";
    #[test]
    fn links() {
        let host = ("host", "examplebucket.s3.amazonaws.com");
        assert_eq!(ask(&request(Method::Get, LINK, &[host])).unwrap(), Payload::Unsigned);
        let code = |target: &str, more: &[(&str, &str)]| ask(&request(Method::Get, target, &[&[host], more].concat())).unwrap_err().code;
        assert_eq!(code(&LINK.replace("86400", "86401"), &[]), "SignatureDoesNotMatch");
        assert_eq!(code(&format!("{LINK}&versionId=1"), &[]), "SignatureDoesNotMatch");
        assert_eq!(code(&LINK.replace("Expires=86400", "Expires=604801"), &[]), "AuthorizationQueryParametersError");
        assert_eq!(code(&LINK.replace("%2Fs3%2F", "%2Fec2%2F"), &[]), "AuthorizationQueryParametersError");
        assert_eq!(code(LINK, &[("x-amz-meta-by", "me")]), "AccessDenied");
        assert_eq!(code(LINK, &[("x-amz-date", "20130524T000000Z")]), "AccessDenied");
        assert_eq!(code(LINK, &[("authorization", "AWS4-HMAC-SHA256 x")]), "InvalidArgument");
        let c = claim(&request(Method::Get, LINK, &[]), &Query::read(LINK.split_once('?').unwrap().1).unwrap()).unwrap();
        assert!(in_time(&c, MAY_24 + 86_400_000).is_ok() && in_time(&c, MAY_24 - APART).is_ok());
        assert!(in_time(&c, MAY_24 + 86_400_001).unwrap_err().why.contains("expired") && in_time(&c, MAY_24 - APART - 1).is_err());
    }
    /// What is sent, and how it stands in the text that is signed.
    #[test]
    fn forms() {
        for (target, path, query) in [
            ("/b/a+b", "/b/a%2Bb", ""),
            ("/b/a%20b%2Fc//d/../e", "/b/a%20b/c//d/../e", ""),
            ("/b/%c3%bc(1)*'!~", "/b/%C3%BC%281%29%2A%27%21~", ""),
            ("/b/100%", "/b/100%25", ""),
            ("/b?acl", "/b", "acl="),
            ("/b?uploads=&prefix=a%2Fb+c%2Bd%20e&a", "/b", "a=&prefix=a%2Fb%20c%2Bd%20e&uploads="),
            ("/b?a-b=1&a=2&a=1&A=3", "/b", "A=3&a=1&a=2&a-b=1"),
        ] {
            let mut r = request(Method::Get, target, &[("host", "h"), ("x-amz-date", "20130524T000000Z"), ("x-amz-content-sha256", EMPTY)]);
            sign(&mut r, "host", &format!("GET\n{path}\n{query}\nhost:h\n\nhost\n{EMPTY}"));
            assert!(ask(&r).is_ok(), "{target}");
        }
        // several values, spaces, a header that is not there, and the time from Date alone
        let mut r = request(Method::Head, "/", &[("host", "h"), ("x-amz-meta-a", "1   2\t 3"), ("date", "Fri, 24 May 2013 00:00:00 GMT"), ("x-amz-meta-a", "\"b  c\""), ("x-amz-content-sha256", "UNSIGNED-PAYLOAD")]);
        sign(&mut r, "gone;host;x-amz-meta-a", "HEAD\n/\n\ngone:\nhost:h\nx-amz-meta-a:1 2 3,\"b c\"\n\ngone;host;x-amz-meta-a\nUNSIGNED-PAYLOAD");
        assert_eq!(ask(&r).unwrap(), Payload::Unsigned);
        r.headers.push(("x-amz-acl".into(), "public-read".into()));
        assert!(ask(&r).unwrap_err().why.contains("x-amz-acl"));
    }
    /// Cloudflare replaces Accept-Encoding in all that it passes on.
    #[test]
    fn another_accept_encoding() {
        let names = "accept-encoding;host;x-amz-date";
        let sent = |signed: &str, came: &str| {
            let mut r = request(Method::Get, "/b/a", &[("host", "h"), ("accept-encoding", came), ("x-amz-date", "20130524T000000Z"), ("x-amz-content-sha256", EMPTY)]);
            sign(&mut r, names, &format!("GET\n/b/a\n\naccept-encoding:{signed}\nhost:h\nx-amz-date:20130524T000000Z\n\n{names}\n{EMPTY}"));
            r
        };
        for signed in ["identity", "gzip", "", "gzip, deflate, br", "anything"] {
            assert!(ask(&sent(signed, signed)).is_ok(), "{signed}");
        }
        for signed in ["identity", "gzip", ""] {
            let mut r = sent(signed, "br, gzip");
            assert!(ask(&r).is_ok(), "{signed}");
            r.path = "/b/b".into();
            assert_eq!(ask(&r).unwrap_err().code, "SignatureDoesNotMatch");
        }
        assert_eq!(ask(&sent("anything", "br, gzip")).unwrap_err().code, "SignatureDoesNotMatch");
        // (the same for one that was not signed)
        let mut r = request(Method::Get, "/b/a", &[("host", "h2"), ("accept-encoding", "gzip"), ("x-amz-date", "20130524T000000Z"), ("x-amz-content-sha256", EMPTY)]);
        sign(&mut r, "host;x-amz-date", &format!("GET\n/b/a\n\nhost:h\nx-amz-date:20130524T000000Z\n\nhost;x-amz-date\n{EMPTY}"));
        assert_eq!(ask(&r).unwrap_err().code, "SignatureDoesNotMatch");
    }
    #[test]
    fn refusals() {
        let code = |target: &str, a: &str| {
            let e = ask(&request(Method::Get, target, &[("host", "h"), ("x-amz-date", "20130524T000000Z"), ("authorization", a)])).unwrap_err();
            (e.code, e.why.contains("s3v4"))
        };
        assert_eq!(code("/", "AWS AKIA:c2lnbmF0dXJl"), ("InvalidRequest", true));
        assert_eq!(code("/", "AWS4-ECDSA-P256-SHA256 Credential=a"), ("InvalidRequest", true));
        assert_eq!(code("/", "AWS4-HMAC-SHA256"), ("AuthorizationHeaderMalformed", false));
        assert_eq!(code("/", "AWS4-HMAC-SHA256 Credential=a/20130523/r/s3/aws4_request, SignedHeaders=host, Signature=x"), ("AuthorizationHeaderMalformed", false));
        assert_eq!(code("/", "AWS4-HMAC-SHA256 Credential=a/20130524/r/s3/aws4_request, SignedHeaders=host, Signature=x"), ("InvalidRequest", false));
        let e = ask(&request(Method::Get, "/a?AWSAccessKeyId=a&Signature=b&Expires=1", &[("host", "h")])).unwrap_err();
        assert!(e.code == "InvalidRequest" && e.why.contains("s3v4"));
        assert_eq!(ask(&request(Method::Get, "/", &[])).unwrap_err().code, "AccessDenied");
    }
    /// Requests with something changed, cut or put in anywhere: none may be let in or panic.
    #[test]
    fn noise() {
        let signed = "AWS4-HMAC-SHA256 Credential=A/20130524/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-date, Signature=00";
        let bits = ["", "%", "%f", "%FF", "=", "&", "/", ";", ",", " ", "ü", "-1", "99999999999999999999", "Signature=", "\0", "20130524T000000Z"];
        let mut x = 7u64;
        let mut next = |n: usize| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (x >> 33) as usize % n
        };
        for i in 0..30_000 {
            let mut all = [LINK.to_string(), signed.to_string(), "20130524T000000Z".into(), "Fri, 24 May 2013 00:00:00 GMT".into(), EMPTY.into()];
            for _ in 0..1 + i % 3 {
                let s = &mut all[next(5)];
                let mut at = || (0..).map(|_| next(s.len() + 1)).find(|n| s.is_char_boundary(*n)).unwrap();
                let (a, b) = (at(), at());
                let range = if i % 2 == 0 { a..a } else { a.min(b)..a.max(b).min(a.min(b) + 9) };
                if s.is_char_boundary(range.end) {
                    s.replace_range(range, bits[next(bits.len())]);
                }
            }
            let [link, a, time, date, sum] = &all;
            let mut h = vec![("host", "h"), ("date", date), ("x-amz-content-sha256", sum)];
            if i % 5 > 0 {
                h.push(("x-amz-date", time));
            }
            if i % 4 > 0 {
                h.push(("authorization", a));
            }
            let target = if i % 4 > 0 { "/b/k?a=1" } else { link };
            assert!(ask(&request(Method::Put, target, &h)).is_err());
        }
    }
}

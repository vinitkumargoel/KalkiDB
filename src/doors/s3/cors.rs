//! What programs in web pages of other addresses may do. A browser lets such a page have an answer only if a rule of the bucket names the
//! page's address. This is no lock: whoever has a key or a link needs no browser. It keeps pages from using what a visitor could reach.
use super::no::{No, no, no_bucket};
use super::xml::{all, body, malformed, page, put as element, unescaped};
use super::{Call, plain, unescape};
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::doors::files::Files;
use crate::doors::web_server::{Answer, Request};
use crate::types::bson::*;
use std::sync::Arc;

const METHODS: [&str; 5] = ["GET", "PUT", "POST", "DELETE", "HEAD"];
/// The most rules of a bucket, as in S3.
const MOST: usize = 100;
/// The longest text of them, as in S3.
const LONGEST: usize = 64 << 10;
const NEEDS: &str = "Each rule needs an AllowedOrigin and an AllowedMethod.";
/// The field in the document of the bucket.
const CORS: &str = "cors";

#[derive(Default, Debug, PartialEq)]
struct Rule {
    id: String,
    /// Each can have one star, for any text.
    origins: Vec<String>,
    methods: Vec<String>,
    /// What a page may send, with one star each.
    headers: Vec<String>,
    /// What it may read of an answer, beside what it always may.
    shown: Vec<String>,
    /// For so many seconds a browser need not ask again.
    age: Option<i32>,
}
/// Is it the pattern, which may have a star? Letters of ASCII are the same in both sizes: names of hosts and headers are so too.
fn fits(pattern: &str, s: &str) -> bool {
    let (p, s) = (pattern.to_ascii_lowercase(), s.to_ascii_lowercase());
    match p.split_once('*') {
        Some((a, b)) => s.len() >= a.len() + b.len() && s.starts_with(a) && s.ends_with(b),
        None => p == s,
    }
}
impl Rule {
    fn allows(&self, origin: &str, method: &str) -> bool {
        self.methods.iter().any(|m| m == method) && self.origins.iter().any(|o| fits(o, origin))
    }
    /// `headers`: those that a page wants to send, with commas between them.
    fn takes(&self, headers: &str) -> bool {
        headers.split(',').map(str::trim).filter(|h| !h.is_empty()).all(|h| self.headers.iter().any(|p| fits(p, h)))
    }
    /// The headers that tell a browser of this rule.
    fn tell(&self, origin: &str) -> String {
        // (a rule for everyone is no reason to let cookies through)
        let mut o = match self.origins.iter().any(|o| o == "*") {
            true => "Access-Control-Allow-Origin: *\r\n".to_string(),
            false => format!("Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Credentials: true\r\n"),
        };
        o.push_str(&format!("Access-Control-Allow-Methods: {}\r\n", self.methods.join(", ")));
        if !self.shown.is_empty() {
            o.push_str(&format!("Access-Control-Expose-Headers: {}\r\n", self.shown.join(", ")));
        }
        if let Some(a) = self.age {
            o.push_str(&format!("Access-Control-Max-Age: {a}\r\n"));
        }
        o
    }
    fn write(&self) -> Vec<u8> {
        doc(|o| {
            if !self.id.is_empty() {
                o.str("id", &self.id);
            }
            for (name, l) in [("origins", &self.origins), ("methods", &self.methods), ("headers", &self.headers), ("shown", &self.shown)] {
                o.raw(ARRAY, name.as_bytes(), &V::array(l.iter().map(|s| V::str(s))).b);
            }
            if let Some(a) = self.age {
                o.i32("age", a);
            }
        })
    }
    fn read(d: &[u8]) -> Rule {
        let list = |k: &str| get(d, k.as_bytes()).iter().flat_map(|l| l.items()).filter_map(|e| e.as_str().map(String::from)).collect();
        Rule {
            id: opt_str(d, "id").unwrap_or("").into(),
            origins: list("origins"),
            methods: list("methods"),
            headers: list("headers"),
            shown: list("shown"),
            age: get(d, b"age").and_then(|a| a.as_i64()).map(|a| a.clamp(-1, i32::MAX as i64) as i32),
        }
    }
    /// Reads what a program sends.
    fn sent(xml: &str) -> Result<Rule, No> {
        let list = |name: &str| all(xml, name).into_iter().map(|t| Some(unescaped(t)?.trim().to_string())).collect::<Option<Vec<_>>>().ok_or_else(malformed);
        let r = Rule {
            id: list("ID")?.pop().unwrap_or_default(),
            origins: list("AllowedOrigin")?,
            methods: list("AllowedMethod")?,
            headers: list("AllowedHeader")?,
            shown: list("ExposeHeader")?,
            age: list("MaxAgeSeconds")?.pop().map(|a| a.parse().ok().filter(|a| *a >= 0).ok_or_else(|| refused("MaxAgeSeconds is no number of seconds.".into()))).transpose()?,
        };
        if r.origins.is_empty() || r.methods.is_empty() {
            return Err(no("400 Bad Request", "MalformedXML", NEEDS));
        }
        r.wrong().map_or(Ok(r), |why| Err(refused(why)))
    }
    /// What is wrong with it, wherever it comes from.
    fn wrong(&self) -> Option<String> {
        if self.origins.is_empty() || self.methods.is_empty() {
            return Some(NEEDS.into());
        }
        if let Some(m) = self.methods.iter().find(|m| !METHODS.contains(&&m[..])) {
            return Some(format!("The method {m} is not possible: only GET, PUT, POST, DELETE and HEAD are."));
        }
        if let Some(s) = self.origins.iter().chain(&self.headers).find(|s| s.is_empty() || s.matches('*').count() > 1) {
            return Some(format!("\"{s}\" is empty or has more than one star."));
        }
        // (they go into the head of answers as they are)
        if let Some(h) = self.shown.iter().find(|h| h.is_empty() || !h.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))) {
            return Some(format!("\"{h}\" in ExposeHeader is no name of a header."));
        }
        None
    }
}
fn refused(why: String) -> No {
    no("400 Bad Request", "InvalidRequest", why)
}
/// The rules in the document of a bucket.
fn rules(bucket: &[u8]) -> Vec<Rule> {
    get(bucket, CORS.as_bytes()).iter().flat_map(|l| l.items()).map(|r| Rule::read(r.v)).collect()
}

/// GET ?cors
pub fn get_rules(c: &mut Call) -> Result<Answer, No> {
    body(c)?;
    let all = rules(&c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?);
    if all.is_empty() {
        return Err(no("404 Not Found", "NoSuchCORSConfiguration", "This bucket has no rules for pages of other addresses."));
    }
    let mut o = String::new();
    for r in &all {
        o.push_str("<CORSRule>");
        if !r.id.is_empty() {
            element(&mut o, "ID", &r.id);
        }
        for (name, l) in [("AllowedHeader", &r.headers), ("AllowedMethod", &r.methods), ("AllowedOrigin", &r.origins), ("ExposeHeader", &r.shown)] {
            l.iter().for_each(|s| element(&mut o, name, s));
        }
        if let Some(a) = r.age {
            element(&mut o, "MaxAgeSeconds", &a.to_string());
        }
        o.push_str("</CORSRule>");
    }
    Ok(page("CORSConfiguration", &o))
}
/// PUT ?cors
pub fn put(c: &mut Call) -> Result<Answer, No> {
    let sent = body(c)?;
    if sent.len() > LONGEST {
        return Err(no("400 Bad Request", "MaxMessageLengthExceeded", "The rules can have 64 KB."));
    }
    let new = all(&sent, "CORSRule").into_iter().map(Rule::sent).collect::<Result<Vec<_>, _>>()?;
    if new.is_empty() || new.len() > MOST {
        return Err(no("400 Bad Request", "MalformedXML", "There have to be 1 to 100 rules."));
    }
    set(c, Some(V::array(new.iter().map(|r| V::own(DOC, r.write())))))?;
    Ok(plain("200 OK", String::new()))
}
/// DELETE ?cors
pub fn remove(c: &mut Call) -> Result<Answer, No> {
    body(c)?;
    set(c, None)?;
    Ok(plain("204 No Content", String::new()))
}
/// Checks and stores the rules that the dashboard sends, in the form that they are kept in. None, or no rule at all, takes them away. False:
/// there is no such bucket.
pub fn set_rules(files: &mut Files, bucket: &str, to: Option<El>) -> Res<bool> {
    let new: Vec<Rule> = match &to {
        None => vec![],
        Some(l) if l.t == ARRAY && l.items().all(|r| r.t == DOC) => l.items().map(|r| Rule::read(r.v)).collect(),
        Some(_) => return bad("The rules have to be a list."),
    };
    if new.len() > MOST || to.is_some_and(|l| l.v.len() > LONGEST) {
        return bad("There can be 100 rules, with 64 KB in all.");
    }
    if let Some(why) = new.iter().find_map(|r| r.wrong().or_else(|| r.age.filter(|a| *a < 0).map(|_| "The seconds can't be less than 0.".into()))) {
        return bad(why);
    }
    files.set_bucket(bucket, CORS, (!new.is_empty()).then(|| V::array(new.iter().map(|r| V::own(DOC, r.write())))))
}
fn set(c: &mut Call, to: Option<V>) -> Result<(), No> {
    if c.files.set_bucket(&c.bucket, CORS, to)? { Ok(()) } else { Err(no_bucket()) }
}

/// OPTIONS: a browser asks before it sends. Nobody has signed this, so it tells no more than what a page may do.
pub fn asked(c: &mut Unsigned) -> Result<Answer, No> {
    let (Some(origin), Some(method)) = (&c.r.origin, c.r.header("access-control-request-method")) else {
        return Err(no("400 Bad Request", "BadRequest", "A browser that asks what a page may do sends Origin and Access-Control-Request-Method."));
    };
    let headers = c.r.header("access-control-request-headers").unwrap_or("");
    let all = c.files.bucket(&c.bucket)?.map_or(vec![], |b| rules(&b));
    let Some(r) = all.iter().find(|r| r.allows(origin, method) && r.takes(headers)) else {
        // (whether there is such a bucket is not for strangers)
        return Err(no("403 Forbidden", "AccessForbidden", "No rule of this bucket lets a page of this address do that."));
    };
    let mut more = r.tell(origin);
    if !headers.is_empty() {
        more.push_str(&format!("Access-Control-Allow-Headers: {headers}\r\n"));
    }
    more.push_str("Vary: Access-Control-Request-Headers, Access-Control-Request-Method\r\n");
    Ok(plain("200 OK", more))
}
/// What a request without a signature has: only cors.rs may answer it.
pub struct Unsigned<'a> {
    pub files: Files,
    pub bucket: String,
    pub r: &'a Request,
}
/// The headers that let a page read the answer to this request, be it a file or a refusal. Empty if it comes from no page, or no rule
/// is for it. (Every answer of the door has `Vary: Origin`, so that no cache gives one page what was meant for another.)
pub fn headers(srv: &Arc<Server>, r: &Request) -> String {
    // (an answer to OPTIONS has its own)
    let Some(method) = METHODS.iter().find(|m| m.eq_ignore_ascii_case(&format!("{:?}", r.method))) else { return String::new() };
    let Some(origin) = &r.origin else { return String::new() };
    let bucket = r.path[1..].split('/').next().unwrap_or("");
    let Ok(bucket) = String::from_utf8(unescape(bucket)) else { return String::new() };
    if bucket.is_empty() || bucket.contains('\0') {
        return String::new();
    }
    // (an answer without them is no worse than one that could not be given at all)
    let Ok(Some(b)) = Files::new(srv).bucket(&bucket) else { return String::new() };
    rules(&b).iter().find(|r| r.allows(origin, method)).map_or(String::new(), |r| r.tell(origin))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stars() {
        assert!(fits("*", "") && fits("http://*.a.com", "http://b.A.com") && fits("x-amz-*", "X-Amz-Date"));
        assert!(!fits("http://*.a.com", "http://a.com") && !fits("ab*ba", "aba") && !fits("http://a.com", "http://a.com.evil.com"));
    }
    #[test]
    fn rules_are_read_and_kept() {
        let xml = "<AllowedOrigin>http://a.com</AllowedOrigin><AllowedMethod>GET</AllowedMethod><AllowedMethod>PUT</AllowedMethod><AllowedHeader>x-*</AllowedHeader><ExposeHeader>ETag</ExposeHeader><MaxAgeSeconds>30</MaxAgeSeconds>";
        let r = Rule::sent(xml).unwrap();
        assert_eq!(Rule::read(&r.write()), r);
        assert!(r.allows("http://a.com", "PUT") && !r.allows("http://a.com", "DELETE") && !r.allows("https://a.com", "GET"));
        assert!(r.takes("X-Amz-Date, x-b") && r.takes("") && !r.takes("content-type"));
        for (a, b) in [("GET", "OPTIONS"), ("x-*", "x*-*"), ("ETag", "ETag\r\nSet-Cookie: a"), ("30", "-1"), ("http://a.com", "")] {
            assert!(Rule::sent(&xml.replacen(a, b, 1)).is_err(), "{b}");
        }
    }
}

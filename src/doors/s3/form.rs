//! Files from forms of web pages: POST /bucket with multipart/form-data, as `generate_presigned_post` of boto3 and `createPresignedPost`
//! of the JavaScript kit prepare it. The page needs no key: the form has a policy that says what may be sent, and its signature.
//!
//! The fields come first and the file last. Once they have been read and fit the policy, the form becomes a request like any other, with
//! the fields as its headers, and the file goes the way of all files. Nothing of it is stored before that.
mod parts;
mod policy;

use super::incoming::Sent;
use super::no::{No, invalid, no, not_here};
use super::sign::{self, Payload, Signed, escape};
use super::xml::{all, malformed, put as element, text};
use super::{Call, Query, host, objects, plain};
use crate::base::clock::now_ms;
use crate::doors::files::events;
use crate::doors::web_server::{Answer, Method, Request, Visit};
use parts::{Parts, one_file};
use policy::Fields;
use std::io::Read;
use std::ops::RangeInclusive;

/// What is replaced in the field "key" by the name of the file.
const NAME: &str = "${filename}";
/// Fields that are what the header of the same name is.
const HEADERS: [&str; 8] = ["cache-control", "content-disposition", "content-encoding", "content-language", "content-md5", "content-type", "expires", "if-none-match"];
/// Fields that say what the answer is to be. The last is the old name of the one before.
const ANSWERS: [&str; 3] = ["success_action_status", "success_action_redirect", "redirect"];

/// The request that a form stands for.
pub struct Form {
    pub r: Request,
    pub key: String,
    pub signed: Signed,
}
/// The rest of a form, from the content of its file on.
#[derive(Clone, Debug, PartialEq)]
pub struct Rest {
    parts: Parts,
    /// How long the file may be, and has been so far.
    len: RangeInclusive<u64>,
    seen: u64,
    over: bool,
}
impl Rest {
    /// Some bytes of the file. 0: it has ended, and all of the form has come and is right.
    pub fn read(&mut self, from: &mut dyn Read, b: &mut [u8]) -> Result<usize, No> {
        if self.over {
            return Ok(0);
        }
        let n = self.parts.content(from, b)?;
        self.seen += n as u64;
        if self.seen > *self.len.end() {
            return Err(no("400 Bad Request", "EntityTooLarge", format!("The file is larger than the {} bytes that the form allows.", self.len.end())));
        }
        if n == 0 {
            if self.seen < *self.len.start() {
                return Err(no("400 Bad Request", "EntityTooSmall", format!("The file has {} bytes, and the form wants at least {}.", self.seen, self.len.start())));
            }
            self.parts.finish(from)?;
            self.over = true;
        }
        Ok(n)
    }
}
/// Is this a form that a page sends? Whoever signs the request itself means something else.
pub fn is(r: &Request, q: &Query, bucket: &str, key: &str) -> bool {
    r.method == Method::Post && r.is("multipart/form-data") && !bucket.is_empty() && key.is_empty() && r.header("authorization").is_none() && !q.has("X-Amz-Algorithm")
}
/// Reads a form up to its file, and sees whether its signature and its policy allow it.
pub fn open(v: &mut Visit, r: &Request, bucket: &str) -> Result<Form, No> {
    if r.chunked {
        return Err(no("411 Length Required", "MissingContentLength", "A form has to say how long it is, in the header Content-Length."));
    }
    let mut parts = Parts::new(&r.kind)?;
    let (mut fields, file) = fields(&mut parts, &mut Sent(v.body_of(r)))?;
    let signed = sign::of_form(v.server(), &|name| fields.get(name))?;
    let key = fields.0.iter_mut().find(|f| f.0 == "key").ok_or_else(|| invalid("The form has to have the field key: the name that the file gets."))?;
    // (some browsers have sent the whole path)
    key.1 = key.1.replace(NAME, file.rsplit(['/', '\\']).next().unwrap_or(""));
    let key = key.1.clone();
    if key.is_empty() {
        return Err(no("400 Bad Request", "UserKeyMustBeSpecified", "The field key is empty, so the file has no name."));
    }
    let len = policy::check(fields.get("policy").unwrap_or(""), now_ms(), bucket, &fields)?;
    let mut new = Request::default();
    (new.method, new.path, new.closes, new.len) = (Method::Post, r.path.clone(), r.closes, r.len - parts.came);
    new.headers = headers(&fields)?;
    new.headers.extend(r.headers.iter().filter(|h| matches!(&h.0[..], "host" | "x-forwarded-proto")).cloned());
    // (the file ends somewhere in what is still to come: this is how long it can be)
    new.headers.push(("x-amz-decoded-content-length".into(), (parts.kept() + new.len).to_string()));
    Ok(Form { r: new, key, signed: Signed { payload: Payload::Form(Rest { parts, len, seen: 0, over: false }), ..signed } })
}
/// The fields before the file, and the name of the file.
fn fields(parts: &mut Parts, from: &mut dyn Read) -> Result<(Fields, String), No> {
    let mut all = Fields(vec![]);
    parts.short(from)?;
    while let Some(h) = parts.next(from)? {
        let name = h.name.to_ascii_lowercase();
        if name == "file" {
            return Ok((all, h.file.unwrap_or_default()));
        }
        let value = String::from_utf8(parts.short(from)?).map_err(|_| invalid(format!("The field {name} is not UTF-8.")))?;
        // (the policy might be compared with one, and the other used)
        if all.get(&name).is_some() {
            return Err(invalid(format!("The form has the field {name} twice.")));
        }
        all.0.push((name, value));
    }
    Err(one_file("This one has none."))
}
/// The fields as headers. What S3 has and we don't is refused, as whoever sends it believes that it is done.
fn headers(fields: &Fields) -> Result<Vec<(String, String)>, No> {
    let mut o = vec![];
    for (name, value) in &fields.0 {
        let (name, value) = match &name[..] {
            // (they have been used)
            "x-amz-algorithm" | "x-amz-credential" | "x-amz-date" | "x-amz-signature" | "x-amz-security-token" => continue,
            "acl" | "x-amz-acl" if matches!(&value[..], "" | "private" | "bucket-owner-full-control" | "bucket-owner-read") => continue,
            "acl" | "x-amz-acl" => return Err(not_here("access for others than the keys")),
            "tagging" => ("x-amz-tagging", tags(value)?),
            "x-amz-storage-class" | "x-amz-object-lock-mode" | "x-amz-object-lock-retain-until-date" | "x-amz-object-lock-legal-hold" => (&name[..], value.clone()),
            "x-amz-server-side-encryption" if value == "AES256" => (&name[..], value.clone()),
            n if n.starts_with("x-amz-meta-") || n.starts_with("x-amz-checksum-") => (n, value.clone()),
            n if n.starts_with("x-amz-") => return Err(not_here(&format!("the field {n} of a form"))),
            n if HEADERS.contains(&n) || ANSWERS.contains(&n) => (n, value.clone()),
            _ => continue,
        };
        if value.chars().any(|c| c.is_control() && c != '\t') || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)) {
            return Err(invalid(format!("The field {} has something that a header can't have.", name.escape_default())));
        }
        o.push((name.to_string(), value.trim().to_string()));
    }
    Ok(o)
}
/// A form has its tags as XML, and a header has them like the query of a link.
fn tags(xml: &str) -> Result<String, No> {
    let one = |t: &str| Some(format!("{}={}", escape(text(t, "Key")?.as_bytes(), true), escape(text(t, "Value")?.as_bytes(), true)));
    let list = *all(xml, "TagSet").first().ok_or_else(malformed)?;
    Ok(all(list, "Tag").into_iter().map(one).collect::<Option<Vec<_>>>().ok_or_else(malformed)?.join("&"))
}
/// Stores the file, and answers in the way that the form asks for.
pub fn store(c: &mut Call) -> Result<Answer, No> {
    let how = events::made_by(events::POST);
    let mut a = objects::put(c)?;
    drop(how);
    let etag = a.more.lines().find_map(|l| l.strip_prefix("ETag: ")).unwrap_or("").to_string();
    let field = |name| c.r.header(name);
    if let Some(to) = field("success_action_redirect").or(field("redirect")).and_then(|u| forward(u, &c.bucket, &c.key, &etag)) {
        a.more.push_str(&format!("Location: {to}\r\n"));
        return Ok(plain("303 See Other", a.more));
    }
    let at = host::address(c);
    a.more.push_str(&format!("Location: {at}\r\n"));
    Ok(match field("success_action_status") {
        Some("200") => plain("200 OK", a.more),
        Some("201") => {
            let mut o = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<PostResponse>");
            [("Location", &at), ("Bucket", &c.bucket), ("Key", &c.key), ("ETag", &etag)].iter().for_each(|(name, v)| element(&mut o, name, v));
            Answer { code: "201 Created", kind: "application/xml", more: a.more, body: (o + "</PostResponse>").into() }
        }
        // (so says S3 of any other value too)
        _ => plain("204 No Content", a.more),
    })
}
/// The page that the browser goes to, told what was stored. None: that is no address of one, and then the status counts, as in S3.
fn forward(url: &str, bucket: &str, key: &str, etag: &str) -> Option<String> {
    let host = url.split_once("://").filter(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))?.1;
    if host.is_empty() || host.starts_with(['/', '?', '#']) || url.contains(|c: char| c.is_control() || c == ' ') {
        return None;
    }
    let (page, place) = url.split_once('#').map_or((url, String::new()), |(p, at)| (p, format!("#{at}")));
    let sign = if page.contains('?') { '&' } else { '?' };
    let e = |s: &str| escape(s.as_bytes(), true);
    let all = format!("{page}{sign}bucket={}&key={}&etag={}{place}", e(bucket), e(key), e(etag));
    // (a header has ASCII only)
    Some(all.chars().map(|c| if c.is_ascii() { c.to_string() } else { e(&c.to_string()) }).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn where_to_go() {
        let to = |u: &str| forward(u, "box", "a b/ü", "\"1\"");
        let q = "bucket=box&key=a%20b%2F%C3%BC&etag=%221%22";
        assert_eq!(to("https://a.com/x").unwrap(), format!("https://a.com/x?{q}"));
        assert_eq!(to("HTTP://a.com/ü?x=1#end").unwrap(), format!("HTTP://a.com/%C3%BC?x=1&{q}#end"));
        for bad in ["", "/x", "javascript:alert(1)", "ftp://a", "http://", "http:///a", "http://a.com/ b", "http://a.com/\r\nSet-Cookie: a=b"] {
            assert_eq!(to(bad), None, "{bad:?}");
        }
    }
    #[test]
    fn what_becomes_a_header() {
        let of = |name: &str, value: &str| headers(&Fields(vec![(name.into(), value.into())])).map(|h| h.into_iter().next());
        let is = |a: &str, b: &str| Some((a.to_string(), b.to_string()));
        assert_eq!(of("content-type", " a/b").unwrap(), is("content-type", "a/b"));
        assert_eq!(of("x-amz-meta-a", "ü").unwrap(), is("x-amz-meta-a", "ü"));
        assert_eq!(of("tagging", "<Tagging><TagSet><Tag><Key>a b</Key><Value>&amp;</Value></Tag><Tag><Key>c</Key><Value></Value></Tag></TagSet></Tagging>").unwrap(), is("x-amz-tagging", "a%20b=%26&c="));
        // what would change the way in which the request is read
        for name in ["x-amz-copy-source", "x-amz-decoded-content-length", "x-amz-trailer", "x-amz-content-sha256", "x-amz-server-side-encryption-customer-key", "x-amz-bypass-governance-retention"] {
            assert_eq!(of(name, "1").unwrap_err().code, "NotImplemented", "{name}");
        }
        assert_eq!(of("acl", "public-read").unwrap_err().code, "NotImplemented");
        assert!(["host", "if-match", "range", "submit"].iter().all(|n| of(n, "x").unwrap().is_none()));
        assert!(of("content-type", "a\r\nb").is_err() && of("x-amz-meta-a b", "").is_err() && of("tagging", "a=b").is_err());
    }
}

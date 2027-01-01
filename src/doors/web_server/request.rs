//! The head of a request, taken apart. Whatever could be read in two ways is no request.
use std::net::IpAddr;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub enum Method {
    #[default]
    Get,
    /// It asks for the head of the answer only.
    Head,
    Post,
    Delete,
    /// Only programs that store files use these.
    Put,
    Options,
}
#[derive(Default, Clone)]
pub struct Request {
    pub method: Method,
    pub path: String,
    /// What follows the question mark, as it was sent.
    pub query: String,
    /// All headers in the order they came, names in small letters. Only for a service that takes files: else it is empty.
    pub headers: Vec<(String, String)>,
    pub(super) host: String,
    /// The website that sends it, if a browser says so.
    pub origin: Option<String>,
    pub site: String,
    /// The kind of its body.
    pub kind: String,
    /// The kinds of answer that the sender takes.
    pub accept: String,
    /// The client can unpack what is packed with zlib, which HTTP calls deflate.
    pub unpacks: bool,
    pub cookie: String,
    /// The version of the file that a browser has already.
    pub tag: String,
    /// The part of a file that is wanted, and of which version of it.
    pub range: String,
    pub if_range: String,
    pub len: usize,
    /// Another web server has passed it on, so that its sender may be anywhere.
    passed: bool,
    /// It is of HTTP/1.0.
    pub(super) old: bool,
    /// The sender wants no other answer on this connection, or doesn't say that it can take one.
    pub last: bool,
    /// The same, but not only because it was passed on.
    pub closes: bool,
    /// The body comes in pieces, each with its length.
    pub chunked: bool,
    /// The sender waits for a word before it sends the body.
    pub waits: bool,
    /// The addresses that it has come by, as the servers which passed it on say.
    pub via: String,
    /// What the last of them says that it came over: https or http.
    pub over: String,
    auth: String,
    /// The key of a program that was written for the Atlas Data API.
    pub key: String,
    pub agent: String,
    // what agents say of a request beside its body
    pub mcp_version: Option<String>,
    pub mcp_method: Option<String>,
    pub mcp_name: Option<String>,
}
impl Request {
    /// The name and port that it was sent to.
    pub fn host(&self) -> &str {
        &self.host
    }
    /// Browsers say which page sends a request: it has to be one of ours.
    pub fn from_own_page(&self) -> bool {
        self.origin.as_ref().is_none_or(|o| o.split_once("://").is_some_and(|(_, h)| h.eq_ignore_ascii_case(&self.host))) && matches!(&self.site[..], "" | "same-origin")
    }
    /// A website can give its own name the address of this machine. Only the name in the request tells the difference.
    pub fn means_this_machine(&self) -> bool {
        this_machine(&self.host) && !self.passed
    }
    /// The key that it shows.
    pub fn bearer(&self) -> Option<&str> {
        self.auth.split_once(' ').filter(|(k, _)| k.eq_ignore_ascii_case("bearer")).map(|(_, k)| k.trim())
    }
    /// The name and the password that it shows, as they were sent: in base64, with a colon between them.
    pub fn basic(&self) -> Option<&str> {
        self.auth.split_once(' ').filter(|(k, _)| k.eq_ignore_ascii_case("basic")).map(|(_, k)| k.trim())
    }
    /// The first header with this name, which is in small letters. For a service that takes files.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0 == name).map(|h| &h.1[..])
    }
    /// Is its body of this kind?
    pub fn is(&self, kind: &str) -> bool {
        self.kind.split(';').next().unwrap_or("").trim().eq_ignore_ascii_case(kind)
    }
}
/// Takes the head of a request apart. None: something in it is wrong, or means more than we know. `files`: for a service that takes files.
pub(super) fn read(head: &str, files: bool) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path, version) = (first.next()?, first.next()?, first.next()?);
    if first.next().is_some() || !matches!(version, "HTTP/1.1" | "HTTP/1.0") || !path.starts_with('/') || path.bytes().any(|c| c <= b' ' || c > b'~') {
        return None;
    }
    let method = match method {
        "GET" => Method::Get,
        "HEAD" => Method::Head,
        "POST" => Method::Post,
        "DELETE" => Method::Delete,
        "PUT" if files => Method::Put,
        "OPTIONS" if files => Method::Options,
        _ => return None,
    };
    let old = version == "HTTP/1.0";
    let mut r = Request { method, path: path.split('?').next()?.into(), query: path.split_once('?').map_or("", |p| p.1).into(), old, last: old, closes: old, ..Default::default() };
    let mut seen = Seen::default();
    for l in lines {
        let (name, v) = l.split_once(':')?;
        let v = v.trim_matches([' ', '\t']);
        // a stray line break or NUL would let one request pass for two
        if name.is_empty() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)) || v.bytes().any(|c| c < b' ' && c != b'\t') {
            return None;
        }
        seen.header(&mut r, name, v, old)?;
        if files {
            r.headers.push((name.to_ascii_lowercase(), v.into()));
        }
    }
    let named = seen.hosts == 1 && r.host.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_:[]".contains(&c));
    (named && seen.lens <= 1 && !(r.chunked && seen.lens > 0)).then_some(r)
}
/// How often those headers came that a request may have only once.
#[derive(Default)]
struct Seen {
    hosts: u32,
    lens: u32,
}
impl Seen {
    /// Takes one header. None: the request can't be trusted. `old`: it is of HTTP/1.0.
    fn header(&mut self, r: &mut Request, name: &str, v: &str, old: bool) -> Option<()> {
        match &name.to_ascii_lowercase()[..] {
            "host" => {
                self.hosts += 1;
                r.host = v.into();
            }
            "content-length" => {
                self.lens += 1;
                r.len = v.parse().ok().filter(|_| v.bytes().all(|c| c.is_ascii_digit()))?;
            }
            // one that names a length too could be read in two ways
            "transfer-encoding" if v.eq_ignore_ascii_case("chunked") && !r.chunked && !old => r.chunked = true,
            "transfer-encoding" => return None,
            "expect" => r.waits = v.eq_ignore_ascii_case("100-continue"),
            "accept" => r.accept = v.to_ascii_lowercase(),
            "accept-encoding" => r.unpacks |= unpacks(v),
            "origin" => r.origin = Some(v.into()),
            "sec-fetch-site" => r.site = v.into(),
            "content-type" => r.kind = v.into(),
            "cookie" => r.cookie = v.into(),
            "if-none-match" => r.tag = v.into(),
            "range" => r.range = v.into(),
            "if-range" => r.if_range = v.into(),
            // with two of them, a server before this one might have looked at the other
            "authorization" if !r.auth.is_empty() => return None,
            "authorization" => r.auth = v.into(),
            "apikey" | "api-key" if !r.key.is_empty() => return None,
            "apikey" | "api-key" => r.key = v.into(),
            "user-agent" => r.agent = v.into(),
            "mcp-protocol-version" => r.mcp_version = Some(v.into()),
            "mcp-method" => r.mcp_method = Some(v.into()),
            "mcp-name" => r.mcp_name = Some(v.into()),
            "connection" => {
                r.closes |= v.to_ascii_lowercase().contains("close");
                r.last |= r.closes;
            }
            // (what another server sends on one connection may come from many people)
            "forwarded" | "x-forwarded-for" | "x-real-ip" | "x-forwarded-host" | "x-forwarded-proto" | "via" => {
                (r.passed, r.last) = (true, true);
                if name.eq_ignore_ascii_case("x-forwarded-for") {
                    // several of these are one list
                    r.via = if r.via.is_empty() { v.into() } else { format!("{},{v}", r.via) };
                } else if name.eq_ignore_ascii_case("x-forwarded-proto") {
                    r.over = v.rsplit(',').next().unwrap_or("").trim().to_ascii_lowercase();
                }
            }
            _ => {}
        }
        Some(())
    }
}
/// Does this name, with or without a port, mean the machine itself?
fn this_machine(host: &str) -> bool {
    match host.strip_prefix('[') {
        Some(h) => h.split_once(']').is_some_and(|(ip, _)| ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())),
        None => {
            let name = host.split(':').next().unwrap_or("");
            name.eq_ignore_ascii_case("localhost") || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
        }
    }
}
/// Does an Accept-Encoding header allow deflate? Without one, as curl asks, a page is sent as it is.
fn unpacks(v: &str) -> bool {
    let allows = |name: &str| {
        v.split(',').find_map(|e| {
            let mut p = e.split(';').map(str::trim);
            let is = p.next()?.eq_ignore_ascii_case(name);
            let q = p.find_map(|p| p.strip_prefix("q=").or(p.strip_prefix("Q="))).map_or(1.0, |q| q.trim().parse::<f32>().unwrap_or(0.0));
            is.then_some(q > 0.0)
        })
    };
    allows("deflate").or_else(|| allows("*")).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_of_this_machine() {
        assert!(["localhost", "LOCALHOST:28017", "127.0.0.1:1", "127.9.9.9", "[::1]:28017", "[::1]"].iter().all(|h| this_machine(h)));
        assert!(!["", "localhost.evil.com", "evil.com:127", "127.0.0.1.nip.io", "0.0.0.0", "10.0.0.1", "[::2]:1", "2130706433", "[localhost"].iter().any(|h| this_machine(h)));
    }
    #[test]
    fn heads() {
        let head = |more: &str| read(&format!("POST /api/state?x HTTP/1.1\r\nHost: a:1\r\n{more}"), false);
        let r = head("Content-LENGTH: 12\r\nOrigin: http://a:1").unwrap();
        assert!(r.method == Method::Post && r.path == "/api/state" && r.host == "a:1" && r.len == 12 && !r.passed);
        for bad in [
            "Host: b",
            "Content-Length: +1",
            "Content-Length: 1\r\nContent-Length: 1",
            "Transfer-Encoding: gzip",
            "Transfer-Encoding: chunked\r\nContent-Length: 1",
            "Transfer-Encoding: chunked\r\nTransfer-Encoding: chunked",
            "Transfer-Encoding: gzip, chunked",
            "No colon",
            "Space : x",
            " folded: x",
            "X: a\nb",
            "X: a\0",
        ] {
            assert!(head(bad).is_none(), "{bad:?}");
        }
        for bad in ["1, 1", "", "1\r", "\x0b1", "\u{a0}1"] {
            assert!(head(&format!("Content-Length: {bad}")).is_none(), "{bad:?}");
        }
        assert!(head("X-Forwarded-For: 1.2.3.4").is_some_and(|r| r.passed && r.last && !r.closes));
        assert!(head("X-Forwarded-For: 1.1.1.1\r\nX-Forwarded-For: 2.2.2.2").is_some_and(|r| r.via == "1.1.1.1,2.2.2.2"));
        assert!(head("Transfer-Encoding: chunked").is_some_and(|r| r.chunked) && read("POST / HTTP/1.0\r\nHost: a\r\nTransfer-Encoding: chunked", false).is_none());
        assert!(!r.last && head("Connection: x, Close").unwrap().last && read("GET / HTTP/1.0\r\nHost: a", false).unwrap().last);
        for bad in ["GET / HTTP/1.1", "GET http://a/ HTTP/1.1\r\nHost: a", "PUT / HTTP/1.1\r\nHost: a", "GET /  HTTP/1.1\r\nHost: a", "GET / HTTP/2\r\nHost: a", "GET / HTTP/1.1\r\nHost: a/b"] {
            assert!(read(bad, false).is_none(), "{bad:?}");
        }
        let r = read("PUT /b/k?partNumber=1&uploadId=x HTTP/1.1\r\nHost: a\r\nX-Amz-Date: 1", true).unwrap();
        assert!(r.method == Method::Put && r.path == "/b/k" && r.query == "partNumber=1&uploadId=x" && r.header("x-amz-date") == Some("1"));
    }
}

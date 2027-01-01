//! Bodies and answers of files, on real connections to a service that keeps nothing.
use super::*;
use crate::storage::store::Db;
use std::io::{Read, Write};

const RULES: Rules = Rules { most: 64, most_idle: 64, idle_time: Duration::from_secs(5), head_time: Duration::from_secs(5), programs: Some(Programs { full: b"HTTP/1.1 503 Full\r\n\r\n", guests: 6 }) };
/// Gives this many bytes and then an error, or the end if `fine`.
struct Source {
    left: usize,
    fine: bool,
}
impl Read for Source {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 && !self.fine {
            return Err(ErrorKind::InvalidData.into());
        }
        let n = b.len().min(self.left);
        b[..n].fill(b'x');
        self.left -= n;
        Ok(n)
    }
}
/// PUT /read counts the body, and /3 reads it 3 bytes at a time. PUT /ignore doesn't look at it. GET /5 has 5 bytes, /half/5 half of them.
struct Files;
impl Service for Files {
    fn rules(&self) -> &'static Rules {
        &RULES
    }
    fn takes_files(&self) -> bool {
        true
    }
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        let Request { method, path, .. } = r;
        let number = path.rsplit('/').next().unwrap().parse::<usize>().ok();
        let code = match (method, &path[1..]) {
            (Method::Put, "ignore") => "403 Forbidden",
            (Method::Put, _) => {
                let (mut n, mut sum, mut b) = (0, 0u8, vec![0; number.unwrap_or(256 << 10)]);
                let mut body = v.body_of(r);
                loop {
                    match body.read(&mut b) {
                        Ok(0) => break,
                        Ok(k) if number.is_some() => (n, sum) = (n + k, b[..k].iter().fold(sum, |a, x| a.wrapping_add(*x))),
                        Ok(k) => n += k,
                        Err(_) => return Ok(refuse("400 Bad Request", "broken")),
                    }
                }
                assert!(body.is_over());
                return Ok(answer("text/plain", format!("{n} {sum}").into_bytes()));
            }
            (_, "none") => "204 No Content",
            (_, "same") => "304 Not Modified",
            (_, p) => {
                let n = number.unwrap();
                v.stream(n as u64, Box::new(if p.starts_with("half") { Source { left: n / 2, fine: false } } else { Source { left: n, fine: true } }));
                return Ok(answer("", vec![]));
            }
        };
        Ok(Answer { code, kind: "", more: String::new(), body: vec![] })
    }
}
/// The address of a server with this service, which stays until the tests end.
fn open(name: &str) -> SocketAddr {
    let dir = std::env::temp_dir().join(format!("kalkidb-web-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let db = Db::open(dir.to_str().unwrap(), false, None).unwrap();
    let srv = Arc::new(Server::new(db, None, false, 0, None, 1, None));
    let at = start(&srv, listen("127.0.0.1:0", false, "HTTP").unwrap(), "test", Files, |_, _| {}).unwrap();
    let _ = std::fs::remove_dir_all(&dir); // (what is open stays, and nothing is written)
    at
}
fn dial(at: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(at).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    s
}
/// The head of the next answer.
fn head(s: &mut TcpStream) -> String {
    let (mut o, mut b) = (vec![], [0]);
    while !o.ends_with(b"\r\n\r\n") {
        s.read_exact(&mut b).unwrap_or_else(|e| panic!("{e} after {:?}", String::from_utf8_lossy(&o)));
        o.push(b[0]);
    }
    String::from_utf8(o).unwrap()
}
/// The next answer, with a body as long as its head says.
fn whole(s: &mut TcpStream) -> (String, String) {
    let h = head(s);
    let n = h.split("Content-Length: ").nth(1).map_or(0, |l| l.split("\r\n").next().unwrap().parse().unwrap());
    let mut b = vec![0; n];
    s.read_exact(&mut b).unwrap();
    (h, String::from_utf8(b).unwrap())
}
fn ask(s: &mut TcpStream, what: &str) {
    s.write_all(what.as_bytes()).unwrap();
}
/// Nothing follows: the connection has ended.
fn ended(s: &mut TcpStream) -> bool {
    matches!(s.read(&mut [0; 9]), Ok(0))
}

#[test]
fn one_request_after_the_other() {
    let s = &mut dial(open("many"));
    for _ in 0..2 {
        ask(s, "PUT /read HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\n\r\nhello");
        assert_eq!(whole(s).1, "5 0");
        ask(s, "PUT /3 HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\nB\r\n and others\r\n0\r\nx-sum: 1\r\n\r\n");
        assert_eq!(whole(s).1, format!("16 {}", b"hello and others".iter().fold(0u8, |a, x| a.wrapping_add(*x))));
        ask(s, "GET /300000 HTTP/1.1\r\nHost: a\r\n\r\n");
        let (h, b) = whole(s);
        assert!(h.contains("Connection: keep-alive") && b == "x".repeat(300_000));
        ask(s, "HEAD /300000 HTTP/1.1\r\nHost: a\r\n\r\n");
        assert!(head(s).contains("Content-Length: 300000\r\n"));
        for (p, code) in [("none", "204"), ("same", "304")] {
            ask(s, &format!("GET /{p} HTTP/1.1\r\nHost: a\r\n\r\n"));
            let h = head(s);
            assert!(h.contains(code) && !h.contains("Content-Length"), "{h}");
        }
        ask(s, "GET /0 HTTP/1.1\r\nHost: a\r\n\r\n");
        assert_eq!(whole(s).1, "");
    }
    ask(s, "GET /10 HTTP/1.0\r\nHost: a\r\n\r\n");
    let (h, b) = whole(s);
    assert!(h.contains("Connection: close") && b.len() == 10 && ended(s));
}
#[test]
fn a_body_that_was_not_read_is_no_request() {
    let at = open("smuggle");
    for how in ["Content-Length: 40", "Transfer-Encoding: chunked", "Expect: 100-continue\r\nContent-Length: 40"] {
        let s = &mut dial(at);
        ask(s, &format!("PUT /ignore HTTP/1.1\r\nHost: a\r\n{how}\r\n\r\n"));
        let (h, _) = whole(s);
        assert!(h.starts_with("HTTP/1.1 403") && h.contains("Connection: close"), "{h}");
        ask(s, "GET /none HTTP/1.1\r\nHost: a\r\n\r\n");
        assert!(ended(s), "{how}");
    }
    for bad in ["5\r\nhelloX\r\n0\r\n\r\n", "-1\r\n", "123456789\r\n", "\r\n", "0x5\r\nhello\r\n"] {
        let s = &mut dial(at);
        ask(s, &format!("PUT /read HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n{bad}"));
        assert!(whole(s).0.contains(" 400 ") && ended(s), "{bad:?}");
    }
}
#[test]
fn the_word_to_go_on() {
    let at = open("expect");
    let s = &mut dial(at);
    ask(s, "PUT /read HTTP/1.1\r\nHost: a\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n");
    assert_eq!(head(s), "HTTP/1.1 100 Continue\r\n\r\n");
    ask(s, "ab");
    assert_eq!(whole(s).1, "2 0");
    // HTTP/1.0 has no such word
    let s = &mut dial(at);
    ask(s, "PUT /read HTTP/1.0\r\nHost: a\r\nExpect: 100-continue\r\nContent-Length: 2\r\n\r\n");
    ask(s, "ab");
    assert!(whole(s).0.starts_with("HTTP/1.1 200"));
}
#[test]
fn a_refusal_reaches_who_still_sends() {
    let at = open("refuse");
    let s = &mut dial(at);
    ask(s, "PUT /ignore HTTP/1.1\r\nHost: a\r\nContent-Length: 99999999\r\n\r\n");
    let part = vec![0; 1 << 20];
    // (more than fits in the buffers of both sides)
    for _ in 0..32 {
        s.write_all(&part).unwrap();
    }
    assert!(head(s).starts_with("HTTP/1.1 403") && ended(s));
}
#[test]
fn half_a_file_is_not_taken_for_all() {
    let at = open("half");
    for n in [10, 3_000_000] {
        let s = &mut dial(at);
        ask(s, &format!("GET /half/{n} HTTP/1.1\r\nHost: a\r\n\r\n"));
        let mut all = vec![];
        s.read_to_end(&mut all).unwrap();
        assert!(all.starts_with(b"HTTP/1.1 200") && all.iter().filter(|b| **b == b'x').count() <= n / 2 + 1); // (one is in the head)
    }
}
/// Run it alone, in a release build: cargo test --release -- --ignored --nocapture as_fast_as_the_line
#[test]
#[ignore]
fn as_fast_as_the_line() {
    const ALL: usize = 4 << 30;
    let s = &mut dial(open("speed"));
    let mut b = vec![0; 1 << 20];
    let t = Instant::now();
    ask(s, &format!("PUT /read HTTP/1.1\r\nHost: a\r\nContent-Length: {ALL}\r\n\r\n"));
    (0..ALL >> 20).for_each(|_| s.write_all(&b).unwrap());
    assert_eq!(whole(s).1, format!("{ALL} 0"));
    println!("up: {:.2} GB/s", ALL as f64 / 1e9 / t.elapsed().as_secs_f64());
    let t = Instant::now();
    ask(s, &format!("GET /{ALL} HTTP/1.1\r\nHost: a\r\n\r\n"));
    head(s);
    let mut left = ALL;
    while left > 0 {
        left -= s.read(&mut b).unwrap();
    }
    println!("down: {:.2} GB/s", ALL as f64 / 1e9 / t.elapsed().as_secs_f64());
}

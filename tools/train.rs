//! Gives a server the work that tools/tuned.sh tunes the program for, and stops it. Ends with 0 if every command succeeded.
//! usage: train <server binary>
//!
//! Most of it is what applications do all day: reads by _id, queries by an index, inserts and updates from many connections. The
//! rest runs each of the larger parts a few times, so that the compiler does not take them for code that is never used.
//! What it does decides how fast the program becomes, not what it answers.
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const DOCS: u64 = 200_000;
const CLIENTS: u64 = 16;
/// How long each kind of work goes on.
const EACH: Duration = Duration::from_secs(2);
static NEXT: AtomicU64 = AtomicU64::new(DOCS);

fn mix(mut x: u64) -> u64 {
    x = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ x >> 31
}
/// The _id of document i, as 24 hexadecimal digits.
fn id(i: u64) -> String {
    format!("{:016x}{:08x}", mix(i + 1), i as u32)
}
fn doc(i: u64) -> String {
    const WORDS: [&str; 8] = ["heron", "gull", "river", "stone", "lamp", "paper", "cloud", "glass"];
    let r = |n: u64| mix(i ^ n << 40);
    let word = |n: u64| WORDS[(r(n) % 8) as usize];
    let bio: String = (0..60).map(|n| (b'a' + (r(n + 100) % 26) as u8) as char).collect();
    format!(
        r#"{{"_id": {{"$oid": "{}"}}, "username": "user{i}", "email": "user{i}@example.com", "age": {}, "group": {}, "balance": {}.25, "created": {{"$date": {}}},
        "active": {}, "address": {{"city": "city{}", "zip": "560001"}}, "tags": ["{}", "{}"], "items": [{{"sku": {}, "count": {}}}, {{"sku": {}, "count": 2}}],
        "place": [{}.5, {}.5], "title": "{} {} {}", "bio": "{bio}"}}"#,
        id(i),
        18 + r(1) % 60,
        r(2) % 200,
        r(3) % 100_000,
        1_700_000_000_000 + i * 60_000,
        i % 2 == 0,
        r(4) % 500,
        word(5),
        word(6),
        r(7) % 99,
        r(8) % 9,
        r(9) % 99,
        r(10) % 90,
        r(11) % 60,
        word(12),
        word(13),
        word(14)
    )
}

/// Turns JSON into BSON, as far as this file needs it: no escapes in strings, and of the extended types only $oid and $date.
struct Json<'a>(&'a [u8]);
impl<'a> Json<'a> {
    fn peek(&mut self) -> u8 {
        self.0 = self.0.trim_ascii_start();
        *self.0.first().expect("the JSON ends too soon")
    }
    fn eat(&mut self, c: u8) -> bool {
        let is = self.peek() == c;
        if is {
            self.0 = &self.0[1..];
        }
        is
    }
    fn need(&mut self, c: u8) {
        assert!(self.eat(c), "expected {:?} before {:?}", c as char, String::from_utf8_lossy(&self.0[..self.0.len().min(40)]));
    }
    fn text(&mut self) -> &'a [u8] {
        self.need(b'"');
        let n = self.0.iter().position(|&c| c == b'"').expect("a string has no end");
        let (s, rest) = self.0.split_at(n);
        self.0 = &rest[1..];
        s
    }
    /// A document or an array, after its opening bracket.
    fn inside(&mut self, list: bool, out: &mut Vec<u8>) {
        let (start, end) = (out.len(), if list { b']' } else { b'}' });
        out.extend([0; 4]);
        for i in 0.. {
            if self.eat(end) {
                break;
            }
            if i > 0 {
                self.need(b',');
            }
            let at = out.len();
            out.push(0);
            if list {
                out.extend(i.to_string().bytes());
            } else {
                out.extend(self.text());
                self.need(b':');
            }
            out.push(0);
            out[at] = self.value(out);
        }
        out.push(0);
        let n = (out.len() - start) as u32;
        out[start..start + 4].copy_from_slice(&n.to_le_bytes());
    }
    /// Appends a value and gives its type.
    fn value(&mut self, out: &mut Vec<u8>) -> u8 {
        match self.peek() {
            b'"' => {
                let s = self.text();
                out.extend((s.len() as u32 + 1).to_le_bytes());
                out.extend(s);
                out.push(0);
                2
            }
            b'[' => {
                self.need(b'[');
                self.inside(true, out);
                4
            }
            b'{' => {
                self.need(b'{');
                let was = self.0;
                if self.peek() == b'"' {
                    match self.text() {
                        b"$oid" => {
                            self.need(b':');
                            let s = std::str::from_utf8(self.text()).unwrap();
                            out.extend((0..12).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()));
                            self.need(b'}');
                            return 7;
                        }
                        b"$date" => {
                            self.need(b':');
                            out.extend(self.word().parse::<i64>().unwrap().to_le_bytes());
                            self.need(b'}');
                            return 9;
                        }
                        _ => self.0 = was,
                    }
                }
                self.inside(false, out);
                3
            }
            _ => match self.word() {
                "null" => 10,
                w @ ("true" | "false") => {
                    out.push((w == "true") as u8);
                    8
                }
                w if w.contains('.') => {
                    out.extend(w.parse::<f64>().unwrap().to_le_bytes());
                    1
                }
                w => {
                    out.extend(w.parse::<i32>().unwrap().to_le_bytes());
                    16
                }
            },
        }
    }
    fn word(&mut self) -> &'a str {
        self.peek();
        let n = self.0.iter().position(|c| b",]} \n".contains(c)).unwrap_or(self.0.len());
        let (w, rest) = self.0.split_at(n);
        self.0 = rest;
        std::str::from_utf8(w).unwrap()
    }
}
fn bson(json: &str) -> Vec<u8> {
    let mut out = vec![];
    assert_eq!(Json(json.as_bytes()).value(&mut out), 3, "not a document: {json}");
    out
}

struct Client(TcpStream);
impl Client {
    fn new(port: u16) -> std::io::Result<Self> {
        let s = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        s.set_nodelay(true)?;
        s.set_read_timeout(Some(Duration::from_secs(120)))?;
        Ok(Client(s))
    }
    /// Sends the fields of a command, and beside them a list of documents, the way drivers send those of inserts, updates and deletes.
    fn run(&mut self, cmd: &str, list: Option<(&str, &[String])>) {
        let mut m = vec![0; 21];
        m[12..16].copy_from_slice(&2013u32.to_le_bytes());
        m.extend(bson(&format!(r#"{{{cmd}, "$db": "train"}}"#)));
        if let Some((name, docs)) = list {
            m.push(1);
            let at = m.len();
            m.extend([0; 4]);
            m.extend(name.bytes().chain([0]));
            docs.iter().for_each(|d| m.extend(bson(d)));
            let n = (m.len() - at) as u32;
            m[at..at + 4].copy_from_slice(&n.to_le_bytes());
        }
        let n = m.len() as u32;
        m[..4].copy_from_slice(&n.to_le_bytes());
        self.0.write_all(&m).expect("the server hung up");
        let mut size = [0; 4];
        self.0.read_exact(&mut size).expect("no answer");
        let mut r = vec![0; u32::from_le_bytes(size) as usize - 4];
        self.0.read_exact(&mut r).expect("half an answer");
        let has = |what: &[u8]| r.windows(what.len()).any(|w| w == what);
        assert!(has(b"\x01ok\0\0\0\0\0\0\0\xf0\x3f") && !has(b"writeErrors"), "{cmd}: {}", String::from_utf8_lossy(&r));
    }
}
/// What applications do most, by turns: `r` is a random number.
const DAILY: [fn(&mut Client, u64); 8] = [
    |c, r| c.run(&format!(r#""find": "docs", "filter": {{"_id": {{"$oid": "{}"}}}}, "limit": 1, "singleBatch": true"#, id(r % DOCS)), None),
    |c, r| c.run(&format!(r#""find": "docs", "filter": {{"group": {}}}, "sort": {{"created": -1}}, "limit": 20"#, r % 200), None),
    |c, _| c.run(r#""insert": "docs", "ordered": true"#, Some(("documents", &[doc(NEXT.fetch_add(1, Relaxed))]))),
    |c, r| c.run(r#""update": "docs", "ordered": true"#, Some(("updates", &[format!(r#"{{"q": {{"_id": {{"$oid": "{}"}}}}, "u": {{"$inc": {{"age": 1}}, "$set": {{"balance": {}.5}}}}}}"#, id(r % DOCS), r % 1000)]))),
    |c, r| c.run(&format!(r#""aggregate": "docs", "pipeline": [{{"$match": {{"group": {}}}}}, {{"$group": {{"_id": "$age", "total": {{"$sum": "$balance"}}}}}}], "cursor": {{}}"#, r % 200), None),
    |c, r| c.run(&format!(r#""find": "docs", "filter": {{"group": {}, "created": {{"$lt": {{"$date": {}}}}}}}, "sort": {{"created": -1}}, "limit": 20"#, r % 200, 1_700_000_000_000 + r % DOCS * 60_000), None),
    |c, r| {
        let ids: Vec<_> = (0..100).map(|i| format!(r#"{{"$oid": "{}"}}"#, id(mix(r + i) % DOCS))).collect();
        c.run(&format!(r#""find": "docs", "filter": {{"_id": {{"$in": [{}]}}}}, "batchSize": 200"#, ids.join(",")), None)
    },
    |c, r| {
        let all: Vec<_> = (0..100).map(|i| format!(r#"{{"q": {{"_id": {{"$oid": "{}"}}}}, "u": {{"$inc": {{"age": 1}}}}}}"#, id(mix(r + i) % DOCS))).collect();
        c.run(r#""update": "docs""#, Some(("updates", &all)))
    },
];
/// Everything else, with one connection.
const RARE: &[&str] = &[
    r#""ping": 1"#,
    r#""find": "docs", "filter": {"username": "nobody"}"#,
    r#""find": "docs", "filter": {"address.city": "city7", "active": true, "age": {"$gte": 30}}"#,
    r#""find": "docs", "filter": {"title": {"$regex": "^heron.*(lamp|glass)$"}}, "projection": {"title": 1}, "limit": 500"#,
    r#""find": "docs", "filter": {"items": {"$elemMatch": {"sku": 7, "count": {"$gt": 3}}}}, "projection": {"items": 1}, "limit": 500"#,
    r#""find": "docs", "filter": {"$or": [{"age": 20}, {"tags": {"$in": ["gull", "lamp"]}}], "bio": {"$ne": null}}, "sort": {"balance": -1}, "limit": 50"#,
    r#""find": "docs", "filter": {"address.city": "CITY9"}, "collation": {"locale": "en", "strength": 2}"#,
    r#""find": "docs", "sort": {"username": 1}, "projection": {"username": 1}, "skip": 1000, "limit": 10"#,
    r#""find": "docs", "filter": {"$text": {"$search": "heron stone"}}, "limit": 200"#,
    r#""find": "docs", "filter": {"place": {"$geoWithin": {"$centerSphere": [[40, 30], 0.05]}}}, "limit": 500"#,
    r#""find": "docs", "filter": {"group": 3, "$where": "this.age % 7 == 3"}"#,
    r#""aggregate": "docs", "pipeline": [{"$match": {"age": {"$gte": 30}}}, {"$count": "n"}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$match": {"$expr": {"$gt": ["$balance", {"$multiply": ["$age", 1000.5]}]}}}, {"$count": "n"}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$group": {"_id": "$address.city", "total": {"$sum": "$balance"}, "old": {"$max": "$age"}, "mean": {"$avg": "$age"}}}, {"$sort": {"total": -1}}, {"$limit": 5}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$group": {"_id": {"$dateToString": {"format": "%Y-%m", "date": "$created"}}, "n": {"$sum": 1}}}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$unwind": "$items"}, {"$group": {"_id": "$items.sku", "n": {"$sum": "$items.count"}}}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$project": {"name": {"$toUpper": {"$concat": ["$username", "-", "$address.city"]}}, "parts": {"$split": ["$title", " "]}, "kind": {"$cond": [{"$lt": ["$age", 40]}, "young", "old"]}}}, {"$match": {"name": "NOBODY"}}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$match": {"group": {"$lt": 20}}}, {"$setWindowFields": {"partitionBy": "$group", "sortBy": {"created": 1}, "output": {"sum": {"$sum": "$balance", "window": {"documents": [-3, 0]}}}}}, {"$limit": 100}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$match": {"group": 5}}, {"$limit": 100}, {"$lookup": {"from": "docs", "localField": "group", "foreignField": "age", "as": "same"}}, {"$project": {"n": {"$size": "$same"}}}], "cursor": {}"#,
    r#""aggregate": "docs", "pipeline": [{"$match": {"group": {"$lt": 20}}}, {"$facet": {"cities": [{"$sortByCount": "$address.city"}], "ages": [{"$bucketAuto": {"groupBy": "$age", "buckets": 5}}]}}], "cursor": {}"#,
    r#""distinct": "docs", "key": "address.city", "query": {"active": true}"#,
    r#""findAndModify": "docs", "query": {"group": 8}, "update": {"$push": {"tags": {"$each": ["new"], "$slice": -3}}}, "new": true"#,
    r#""update": "docs", "updates": [{"q": {"group": 9}, "u": {"$set": {"items.0.count": 3}, "$unset": {"bio": 1}, "$addToSet": {"tags": "seen"}}, "multi": true}]"#,
    r#""update": "docs", "updates": [{"q": {"group": 10}, "u": [{"$set": {"sum": {"$add": ["$age", "$balance"]}}}], "multi": true}]"#,
];

fn work(port: u16) {
    let mut c = Client::new(port).unwrap();
    std::thread::scope(|s| {
        for k in 0..4 {
            s.spawn(move || {
                let mut c = Client::new(port).unwrap();
                for at in (k * 500..DOCS).step_by(2000) {
                    c.run(r#""insert": "docs""#, Some(("documents", &(at..at + 500).map(doc).collect::<Vec<_>>())));
                }
            });
        }
    });
    c.run(r#""createIndexes": "docs", "indexes": [{"key": {"group": 1, "created": -1}, "name": "group"}, {"key": {"title": "text"}, "name": "title"}, {"key": {"place": "2dsphere"}, "name": "place"}]"#, None);
    for _ in 0..5 {
        RARE.iter().for_each(|x| c.run(x, None));
    }
    // these two are only for the queries above: most collections have none like them, and writes would be about nothing else
    c.run(r#""dropIndexes": "docs", "index": ["title", "place"]"#, None);
    // one connection at a time is served in another way than many
    for clients in [CLIENTS, 1] {
        let each = if clients == 1 { EACH / 8 } else { EACH };
        for job in DAILY {
            std::thread::scope(|s| {
                for k in 0..clients {
                    s.spawn(move || {
                        let (mut c, end) = (Client::new(port).unwrap(), Instant::now() + each);
                        for i in 0.. {
                            if Instant::now() > end {
                                break;
                            }
                            job(&mut c, mix(k << 32 | i));
                        }
                    });
                }
            });
        }
    }
    let gone: Vec<_> = (0..1000).map(|i| format!(r#"{{"q": {{"_id": {{"$oid": "{}"}}}}, "limit": 1}}"#, id(i))).collect();
    c.run(r#""delete": "docs""#, Some(("deletes", &gone)));
}

/// Stops the server also when something here fails.
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        _ = self.0.kill();
        _ = self.0.wait();
    }
}
fn main() {
    let binary = std::env::args().nth(1).expect("usage: train <server binary>");
    let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap().local_addr().unwrap().port();
    let dir = std::env::temp_dir().join(format!("kalkidb-train-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let args = ["--port", &port.to_string(), "--dashboard", "off", "--dbpath", dir.to_str().unwrap()];
    let mut server = Server(Command::new(binary).args(args).stdout(Stdio::null()).spawn().expect("the server does not start"));
    let end = Instant::now() + Duration::from_secs(30);
    while Client::new(port).is_err() {
        assert!(Instant::now() < end && server.0.try_wait().unwrap().is_none(), "the server does not answer");
        std::thread::sleep(Duration::from_millis(50));
    }
    let done = std::panic::catch_unwind(|| work(port));
    // asked to stop, and not killed: it writes down what it counted when it ends
    let asked = Command::new("sh").args(["-c", &format!("kill {}", server.0.id())]).status();
    let ended = done.is_ok() && asked.is_ok_and(|s| s.success()) && server.0.wait().is_ok_and(|s| s.success());
    drop(server);
    _ = std::fs::remove_dir_all(&dir);
    if !ended {
        eprintln!("the training failed");
        std::process::exit(1);
    }
}

//! The page "Files": buckets and the files in them (doors/files). Lists and small things go as BSON, like all else that the pages ask for.
//! The content of a file goes as it is, both ways, at /file?bucket=..&key=..
//!
//! Whoever may read the database of the cards sees files. To change them takes the right to write in every database, as root and
//! readWriteAnyDatabase have it: nobody can have a right to write to that database alone, since only the server does.
use crate::base::clock::now_ms;
use crate::base::cluster_part::{Part, part};
use crate::base::err::*;
use crate::base::hash::{Md5, hex};
use crate::base::report;
use crate::commands::cmd::{Server, Session};
use crate::commands::rights::On;
use crate::doors::files::room::What;
use crate::doors::files::{BUCKETS, Card, DB, Files, OBJECTS, Piece, Wanted};
use crate::doors::run;
use crate::doors::s3::{self, Query};
use crate::doors::web_server::{Answer, Request, Visit, refuse};
use crate::types::bson::*;
use std::io::{self, Read};
use std::sync::Arc;

/// Files and folders on a page.
const PAGE: usize = 200;
/// How many files can be asked about or deleted at a time.
const MOST_AT_ONCE: usize = 1000;
/// The largest file that the page takes, as in one request of S3.
const LARGEST: u64 = 5 << 30;
/// So much of a refused upload is still read: a browser that is sending doesn't look at an answer before it has sent all.
const DRAINED: u64 = 64 << 20;
/// A file goes in parts of this size.
const PART: usize = 256 << 10;

// ---- rights ----

fn check(srv: &Server, sess: &mut Session, body: &[u8], on: &[(On, &str)]) -> Res<()> {
    if part() != Part::None {
        return bad("Files can't be stored in a sharded cluster yet.");
    }
    run::with_rights(srv, sess, body, DB, |cx| on.iter().try_for_each(|(on, act)| if cx.may(on, act) { Ok(()) } else { err(UNAUTHORIZED, "Your user may not do this with files.") }))
}
pub(super) fn may_read(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<()> {
    check(srv, sess, body, &[(On::Ns(DB, OBJECTS), "find"), (On::Ns(DB, BUCKETS), "find")])
}
pub(super) fn may_write(srv: &Server, sess: &mut Session, body: &[u8]) -> Res<()> {
    may_read(srv, sess, body)?;
    check(srv, sess, body, &[(On::Db(""), "insert"), (On::Db(""), "update"), (On::Db(""), "remove")])
}

// ---- what the page asks for ----

/// `body.do` says what. `by`: the name of the user.
pub(super) fn manage(srv: &Arc<Server>, sess: &mut Session, by: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (what, bucket) = (text("do"), text("bucket"));
    match what {
        "buckets" | "list" | "card" | "there" => may_read(srv, sess, body)?,
        "link" => {
            may_read(srv, sess, body)?;
            // it is signed with a key, so it takes the right to see keys as well
            run::may_see_users(srv, sess, body)?;
        }
        _ => may_write(srv, sess, body)?,
    }
    let mut files = Files::new(srv);
    match what {
        "buckets" => {
            let writes = may_write(srv, sess, body).is_ok();
            buckets(&mut files, writes, o)
        }
        "list" => list(&mut files, bucket, text("prefix"), text("after"), opt_bool(body, "flat", false), o),
        "card" => {
            let Some(c) = files.card(bucket, text("key"))? else { return bad("This file is not there any more.") };
            o.doc("file", &shown(&c, true));
            Ok(())
        }
        "there" => {
            let mut there = vec![];
            for k in keys(body)? {
                if files.card(bucket, k)?.is_some() {
                    there.push(V::str(k));
                }
            }
            o.raw(ARRAY, b"keys", &V::array(there).b);
            Ok(())
        }
        "link" => link(srv, body, o),
        "make" => {
            if !s3::is_name(bucket) {
                return bad("A bucket's name has 3 to 63 small letters, digits, dots and dashes, and begins with a letter or a digit.");
            }
            if !files.make_bucket(bucket)? {
                return bad(format!("There is a bucket {bucket} already."));
            }
            tell(bucket, "made", by);
            Ok(())
        }
        "drop" => {
            if !files.remove_bucket(bucket)? {
                return bad("There are files in this bucket, or old versions of files. Delete them first.");
            }
            tell(bucket, "deleted", by);
            Ok(())
        }
        "remove" => {
            let mut n = 0;
            for k in keys(body)? {
                n += files.remove(bucket, k)?.is_some() as i32;
            }
            o.i32("n", n);
            Ok(())
        }
        _ => bad("The page asks for something that this server doesn't know."),
    }
}
pub(super) fn tell(bucket: &str, what: &str, by: &str) {
    // (without --auth there is no name)
    let by = if by.is_empty() { String::new() } else { format!(" by {by}") };
    report::say('I', "STORAGE", &format!("dashboard: bucket {bucket} {what}{by}"));
}
fn keys(body: &[u8]) -> Res<Vec<&str>> {
    let all: Vec<&str> = get(body, b"keys").filter(|k| k.t == ARRAY).iter().flat_map(|k| k.items()).filter_map(|k| k.as_str()).collect();
    if all.len() > MOST_AT_ONCE { bad(format!("At most {MOST_AT_ONCE} files at a time.")) } else { Ok(all) }
}
fn buckets(files: &mut Files, writes: bool, o: &mut Vec<u8>) -> Res<()> {
    let all = files.buckets()?;
    let one = |(name, at): &(String, i64)| {
        V::own(
            DOC,
            doc(|o| {
                o.str("name", name);
                o.date("at", *at);
            }),
        )
    };
    o.raw(ARRAY, b"buckets", &V::array(all.iter().map(one)).b);
    o.bool("writes", writes);
    let u = files.blobs().usage();
    o.i64("live", u.live as i64);
    o.i64("used", u.used as i64);
    Ok(())
}
/// A folder is what keys have in common up to a slash. `flat`: there are none, and what is in them comes too.
fn list(files: &mut Files, bucket: &str, prefix: &str, after: &str, flat: bool, o: &mut Vec<u8>) -> Res<()> {
    if files.bucket(bucket)?.is_none() {
        return bad("This bucket is not there any more.");
    }
    let l = files.list(bucket, &Wanted { prefix, delimiter: if flat { "" } else { "/" }, after, most: PAGE })?;
    o.raw(ARRAY, b"files", &V::array(l.files.iter().map(|c| V::own(DOC, shown(c, false)))).b);
    o.raw(ARRAY, b"folders", &V::array(l.groups.iter().map(|g| V::str(g))).b);
    if let Some(n) = &l.next {
        o.str("next", n);
    }
    Ok(())
}
/// What the page shows of a file. `all`: also what is rarely looked at.
fn shown(c: &Card, all: bool) -> Vec<u8> {
    let pairs = |o: &mut Vec<u8>, name: &str, all: &[(String, String)]| o.raw(ARRAY, name.as_bytes(), &V::array(all.iter().map(|(k, v)| V::array([V::str(k), V::str(v)]))).b);
    doc(|o| {
        o.str("key", &c.key);
        o.i64("size", c.size as i64);
        o.str("type", &c.kind);
        o.date("at", c.at);
        o.str("view", View::of(c).map_or("", |v| if v.is_pdf() { "pdf" } else { "image" }));
        if all {
            o.str("etag", &c.etag);
            pairs(o, "headers", &c.headers);
            pairs(o, "meta", &c.meta);
        }
    })
}
/// A link that holds for a while, signed with a key that the person has chosen.
fn link(srv: &Server, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let host = text("host");
    if host.is_empty() || !host.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_:[]".contains(&c)) {
        return bad("The address of the S3 door can't be read.");
    }
    let Some(key) = s3::S3Key::find(srv, text("id")) else { return bad("This key can't be used any more.") };
    match s3::link(&key, host, text("bucket"), text("key"), now_ms(), opt_int(body, "seconds", 3600)) {
        Some(l) => o.str("link", &l),
        None => return bad("This key may not read this bucket."),
    }
    Ok(())
}

// ---- content ----

/// How a file is shown in the browser. Only what can't run a script here, and always with a type that we choose: a page or an SVG could do
/// all that the person who looks at it may do.
struct View(&'static str);
impl View {
    const PDF: &'static str = "application/pdf";
    fn of(c: &Card) -> Option<View> {
        const KINDS: [(&str, &str); 9] =
            [("png", "image/png"), ("jpg", "image/jpeg"), ("jpeg", "image/jpeg"), ("gif", "image/gif"), ("webp", "image/webp"), ("avif", "image/avif"), ("bmp", "image/bmp"), ("ico", "image/x-icon"), ("pdf", View::PDF)];
        // (what an encoding has packed is no image as it lies here)
        if c.headers.iter().any(|h| h.0 == "content-encoding") {
            return None;
        }
        let kind = c.kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let end = c.key.rsplit_once('.').map_or(String::new(), |e| e.1.to_ascii_lowercase());
        // many programs send no type, and then only the name tells
        let unknown = kind.is_empty() || kind.ends_with("/octet-stream");
        KINDS.iter().find(|k| if unknown { k.0 == end } else { k.1 == kind }).map(|k| View(k.1))
    }
    fn is_pdf(&self) -> bool {
        self.0 == View::PDF
    }
}
/// GET /file?bucket=..&key=.. gives the file to keep, and with &view=1 to look at.
pub(super) fn send(v: &mut Visit, r: &Request, sess: &mut Session) -> Answer {
    let srv = v.server().clone();
    let Some((bucket, key, q)) = place(r) else { return refuse("400 Bad Request", "The name of this file can't be read.") };
    match may_read(&srv, sess, EMPTY).and_then(|_| open(&srv, &bucket, &key)) {
        Ok(Some((card, from))) => match give(&card, from, q.has("view")) {
            Ok((a, from)) => {
                v.stream(card.size, from);
                a
            }
            Err(a) => a,
        },
        Ok(None) => refuse("404 Not Found", "This file is not there any more."),
        Err(e) => refused(&e),
    }
}
type Content = Box<dyn Read + Send>;
fn open(srv: &Arc<Server>, bucket: &str, key: &str) -> Res<Option<(Card, Content)>> {
    let mut files = Files::new(srv);
    for _ in 0..5 {
        let Some(card) = files.card(bucket, key)? else { return Ok(None) };
        // (without its content if it has been replaced meanwhile: then there is a new card)
        if let Some(from) = files.read(&card, 0, card.size) {
            return Ok(Some((card, from)));
        }
    }
    bad("The content of this file is not here.")
}
/// The headers for a file. Those of all answers stand beside them, and forbid to guess the type and to load anything.
fn give(card: &Card, mut from: Content, look: bool) -> Result<(Answer, Content), Answer> {
    let view = View::of(card).filter(|_| look);
    if look && view.is_none() {
        return Err(refuse("403 Forbidden", "This kind of file can only be downloaded."));
    }
    let name = s3::escape(card.key.trim_end_matches('/').rsplit('/').next().unwrap_or("").as_bytes(), true);
    let how = if view.is_some() { "inline" } else { "attachment" };
    let mut more = format!("Content-Disposition: {how}; filename*=UTF-8''{name}\r\nCache-Control: private, no-store\r\n");
    let pdf = view.as_ref().is_some_and(View::is_pdf);
    if pdf {
        let mut head = vec![];
        if from.by_ref().take(5).read_to_end(&mut head).is_err() || head != b"%PDF-" {
            return Err(refuse("403 Forbidden", "This is no PDF, whatever its name says. It can only be downloaded."));
        }
        from = Box::new(io::Cursor::new(head).chain(from));
    } else {
        // (not every browser shows a PDF in a sandbox; its viewer gives the scripts of a PDF nothing of this page)
        more.push_str("Content-Security-Policy: sandbox; default-src 'none'\r\n");
    }
    Ok((Answer { code: "200 OK", kind: view.map_or("application/octet-stream", |v| v.0), more, body: vec![] }, from))
}
/// POST /file?bucket=..&key=..&type=.. stores the body as a file, in the place of the one that has this key.
pub(super) fn take(v: &mut Visit, r: &Request, sess: &mut Session) -> io::Result<Answer> {
    let srv = v.server().clone();
    let done = match place(r) {
        None => bad("A file's name is UTF-8, with at most 1024 bytes and no NUL."),
        Some(_) if r.len as u64 > LARGEST => bad("The dashboard takes files of up to 5 GB. Programs can send larger ones in parts through the S3 door."),
        Some((bucket, key, q)) => may_write(&srv, sess, EMPTY).and_then(|_| store(v, r, &srv, bucket, key, q.get("type").unwrap_or(""))),
    };
    let e = match done {
        Ok(()) => {
            v.stay(!r.last);
            return Ok(Answer { code: "200 OK", kind: "text/plain; charset=utf-8", more: String::new(), body: vec![] });
        }
        Err(e) => e,
    };
    if v.is_unread() && r.len as u64 <= DRAINED {
        io::copy(&mut v.body_of(r), &mut io::sink())?;
    }
    Ok(refused(&e))
}
fn store(v: &mut Visit, r: &Request, srv: &Arc<Server>, bucket: String, key: String, kind: &str) -> Res<()> {
    let mut files = Files::new(srv);
    if files.bucket(&bucket)?.is_none() {
        return bad("This bucket is not there any more.");
    }
    files.has_room(&bucket, What::File(&key), r.len as u64)?;
    let (mut blob, mut md5, mut b) = (files.blobs().begin(), Md5::new(), vec![0; PART]);
    let mut from = v.body_of(r);
    let stored = loop {
        match from.read(&mut b) {
            Ok(0) if from.is_over() => break Ok(()),
            Ok(0) => return bad("The upload ended too early."),
            Err(e) => return Err(e.into()),
            Ok(n) => {
                md5.add(&b[..n]);
                if let Err(e) = blob.add(&b[..n]) {
                    break Err(e);
                }
            }
        }
    };
    if let Err(e) = stored {
        // the disk is full, most likely, and the person should hear of it
        let _ = io::copy(&mut from.take(DRAINED), &mut io::sink());
        return Err(e.into());
    }
    let pieces = if blob.len() == 0 { vec![] } else { vec![blob.finish().map(|(id, len)| Piece { id, len })?] };
    // (it goes into a header later: anything but plain letters could end that)
    let kind = if kind.is_empty() || kind.len() > 200 || !kind.bytes().all(|c| (b' '..=b'~').contains(&c)) { "application/octet-stream" } else { kind };
    let size = pieces.iter().map(|p| p.len).sum();
    let card = Card { bucket, key, size, etag: hex(&md5.done()), kind: kind.into(), at: now_ms(), pieces, ..Card::default() };
    let r = files.put(&card);
    if r.is_err() {
        files.let_go_unless_unclear(&card);
    }
    r
}
fn refused(e: &Err) -> Answer {
    refuse(if e.code == UNAUTHORIZED { "403 Forbidden" } else { "400 Bad Request" }, &e.msg)
}
/// The bucket and the key that a request is about.
fn place(r: &Request) -> Option<(String, String, Query)> {
    let q = Query::read(&r.query)?;
    let (bucket, key) = (q.get("bucket")?.to_string(), q.get("key")?.to_string());
    (!key.is_empty() && key.len() <= 1024 && !key.contains('\0') && !bucket.contains('\0')).then_some((bucket, key, q))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn card(key: &str, kind: &str) -> Card {
        Card { key: key.into(), kind: kind.into(), ..Card::default() }
    }
    #[test]
    fn only_what_runs_no_script_is_shown() {
        let view = |key, kind| View::of(&card(key, kind)).map(|v| v.0);
        assert_eq!(view("a.PNG", "binary/octet-stream"), Some("image/png"));
        assert_eq!(view("a", "Image/JPEG; q=1"), Some("image/jpeg"));
        for (key, kind) in [("a.svg", ""), ("a.png", "image/svg+xml"), ("a.png", "text/html"), ("a.html", ""), ("a", "image/svg"), ("png", "")] {
            assert_eq!(view(key, kind), None, "{key} {kind}");
        }
        assert!(View::of(&Card { headers: vec![("content-encoding".into(), "gzip".into())], ..card("a.png", "") }).is_none());
    }
    #[test]
    fn headers_of_a_file() {
        let head = |c: &Card, content: &'static [u8], look| give(c, Box::new(content), look).map(|(a, mut f)| (a.kind, a.more, io::read_to_string(&mut f).unwrap())).map_err(|a| a.code);
        let (kind, more, _) = head(&card("a/b\r\nX: \"ü.html", "text/html"), b"x", false).unwrap();
        assert!(kind == "application/octet-stream" && more.starts_with("Content-Disposition: attachment; filename*=UTF-8''b%0D%0AX%3A%20%22%C3%BC.html\r\n") && more.contains("sandbox"));
        assert!(head(&card("a.html", "text/html"), b"x", true).is_err());
        let (kind, more, all) = head(&card("a.pdf", ""), b"%PDF-1.7", true).unwrap();
        assert!(kind == View::PDF && all == "%PDF-1.7" && !more.contains("sandbox"));
        assert!(head(&card("a.pdf", ""), b"<html>", true).is_err() && head(&card("a.pdf", ""), b"", true).is_err());
    }
}

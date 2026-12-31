//! The content of files, both ways, at /file?bucket=..&key=..
use super::who::May;
use super::{parts, zip};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::{Md5, hex};
use crate::commands::cmd::{Server, Session};
use crate::doors::files::room::What;
use crate::doors::files::{Card, Files, Piece};
use crate::doors::s3::allow::Act;
use crate::doors::s3::{self, Part, Query};
use crate::doors::web_server::{Answer, Request, Visit, refuse};
use std::io::{self, Read};
use std::sync::Arc;

/// The largest file, or part of one, that comes in one request, as with S3.
const LARGEST: u64 = 5 << 30;
/// So much of a refused upload is still read: a browser that is sending doesn't look at an answer before it has sent all.
const DRAINED: u64 = 64 << 20;
/// A file goes in parts of this size.
const PART: usize = 256 << 10;
/// So much of a text is shown.
pub(super) const SHOWN: u64 = 256 << 10;

/// How a file is shown in the browser. Only what can't run a script here, and always with a type that we choose: a page or an SVG could do
/// all that the person who looks at it may do. Those come as plain text, which a browser never takes for anything else.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct View(&'static str);
impl View {
    const PDF: View = View("application/pdf");
    const TEXT: View = View("text/plain; charset=utf-8");
    pub fn of(c: &Card) -> Option<View> {
        const KINDS: [(&str, &str); 27] = [
            ("png", "image/png"),
            ("jpg", "image/jpeg"),
            ("jpeg", "image/jpeg"),
            ("gif", "image/gif"),
            ("webp", "image/webp"),
            ("avif", "image/avif"),
            ("bmp", "image/bmp"),
            ("ico", "image/x-icon"),
            ("pdf", View::PDF.0),
            ("mp4", "video/mp4"),
            ("m4v", "video/mp4"),
            ("mov", "video/quicktime"),
            ("webm", "video/webm"),
            ("ogv", "video/ogg"),
            ("mp3", "audio/mpeg"),
            ("m4a", "audio/mp4"),
            ("aac", "audio/aac"),
            ("ogg", "audio/ogg"),
            ("oga", "audio/ogg"),
            ("opus", "audio/ogg"),
            ("wav", "audio/wav"),
            ("wav", "audio/x-wav"),
            ("wav", "audio/wave"),
            ("wav", "audio/vnd.wave"),
            ("flac", "audio/flac"),
            ("flac", "audio/x-flac"),
            ("weba", "audio/webm"),
        ];
        // (what an encoding has packed is no image as it lies here)
        if c.headers.iter().any(|h| h.0 == "content-encoding") {
            return None;
        }
        let kind = c.kind.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let end = c.key.rsplit_once('.').map_or(String::new(), |e| e.1.to_ascii_lowercase());
        // many programs send no type, and then only the name tells
        let unknown = kind.is_empty() || kind.ends_with("/octet-stream");
        KINDS.iter().find(|k| if unknown { k.0 == end } else { k.1 == kind }).map(|k| View(k.1)).or_else(|| View::is_text(&kind, &end, unknown).then_some(View::TEXT))
    }
    fn is_text(kind: &str, end: &str, unknown: bool) -> bool {
        const ENDS: [&str; 34] = [
            "txt", "md", "markdown", "csv", "tsv", "json", "jsonl", "ndjson", "geojson", "xml", "svg", "yaml", "yml", "toml", "ini", "conf", "cfg", "env", "log", "html", "htm", "css", "js", "mjs", "ts", "sql", "sh",
            "py", "rs", "go", "java", "c", "h", "srt",
        ];
        if unknown {
            return ENDS.contains(&end);
        }
        kind.starts_with("text/") || ["json", "xml", "yaml", "javascript", "toml", "sql", "x-sh"].iter().any(|k| kind.strip_suffix(k).is_some_and(|k| k.ends_with(['/', '+', '-'])))
    }
    /// What the page calls it.
    pub fn name(self) -> &'static str {
        match self {
            View::PDF => "pdf",
            View::TEXT => "text",
            View(k) if k.starts_with("video/") => "film",
            View(k) if k.starts_with("audio/") => "sound",
            _ => "image",
        }
    }
}

// ---- out ----

type Content = Box<dyn Read + Send>;
/// GET /file?bucket=..&key=.. gives the file to keep, or with &version=.. an older one. With &view=1 to look at, and with &view=text the beginning as plain text. A Range is
/// for films, and for a download that goes on.
pub fn send(v: &mut Visit, r: &Request, sess: &mut Session) -> Answer {
    let srv = v.server().clone();
    if let Some(q) = Query::read(&r.query).filter(|q| q.has("zip")) {
        return match May::of(&srv, sess) {
            Ok(may) => zip::send(v, &srv, may, sess.users.first().map_or("", |u| &u.0), q.get("zip").unwrap_or("")),
            Err(e) => refused(&e),
        };
    }
    let Some((bucket, key, q)) = place(r) else { return refuse("400 Bad Request", "The name of this file can't be read.") };
    let done = May::of(&srv, sess).and_then(|may| {
        may.need(if q.get("version").is_some_and(|v| !v.is_empty()) { Act::GetObjectVersion } else { Act::GetObject }, &bucket, &key)?;
        let mut files = Files::new(&srv);
        for _ in 0..5 {
            let card = match q.get("version") {
                None | Some("") => files.card(&bucket, &key)?,
                Some(v) => files.version(&bucket, &key, v)?.filter(|c| !c.gone),
            };
            let Some(card) = card else { return Ok(refuse("404 Not Found", "This file is not there any more.")) };
            // (without its content if it has been replaced meanwhile: then there is a new card)
            if let Some(a) = give(v, r, &files, &card, q.get("view")) {
                return Ok(a);
            }
        }
        bad("The content of this file is not here.")
    });
    done.unwrap_or_else(|e| refused(&e))
}
/// None: the content is not here.
fn give(v: &mut Visit, r: &Request, files: &Files, card: &Card, look: Option<&str>) -> Option<Answer> {
    if look == Some("text") {
        let mut b = vec![];
        let end = card.size.min(SHOWN);
        return Some(match files.read(card, 0, end)?.read_to_end(&mut b) {
            Ok(_) => as_text(b, end < card.size),
            Err(e) => refused(&e.into()),
        });
    }
    let view = View::of(card);
    if look.is_some() && view.is_none_or(|v| v == View::TEXT) {
        return Some(refuse("403 Forbidden", "This kind of file can only be downloaded, or shown as plain text."));
    }
    let view = view.filter(|_| look.is_some());
    // (the viewer of PDFs gets all of it, so that its beginning can be looked at)
    let part = if view == Some(View::PDF) { Part::All } else { wanted(r, card) };
    let (from, to) = match part {
        Part::All => (0, card.size),
        Part::Some(a, b) => (a, b),
        Part::None => {
            let more = format!("Content-Range: bytes */{}\r\n", card.size);
            return Some(Answer { more, ..refuse("416 Range Not Satisfiable", "The file has no such bytes.") });
        }
    };
    let content = files.read(card, from, to)?;
    let (a, content) = match head(card, content, view, part) {
        Ok(x) => x,
        Err(a) => return Some(a),
    };
    v.stream(to - from, content);
    Some(a)
}
/// Which bytes the browser wants. If it has some of the file already, then only while it is still the same.
fn wanted(r: &Request, card: &Card) -> Part {
    let same = r.if_range.is_empty() || r.if_range == tag(card);
    if r.range.is_empty() || !same { Part::All } else { s3::range(&r.range, card.size) }
}
fn tag(card: &Card) -> String {
    // (an ETag alone could be that of a file with the same content but another type)
    format!("\"{}-{:x}\"", card.etag.chars().filter(char::is_ascii_alphanumeric).collect::<String>(), card.at)
}
/// The headers for a file. Those of all answers stand beside them, and forbid to guess the type and to load anything.
fn head(card: &Card, mut from: Content, view: Option<View>, part: Part) -> Result<(Answer, Content), Answer> {
    let name = s3::escape(card.key.trim_end_matches('/').rsplit('/').next().unwrap_or("").as_bytes(), true);
    let how = if view.is_some() { "inline" } else { "attachment" };
    let mut more = format!("Content-Disposition: {how}; filename*=UTF-8''{name}\r\nCache-Control: private, no-store\r\n");
    if view == Some(View::PDF) {
        let mut head = vec![];
        if from.by_ref().take(5).read_to_end(&mut head).is_err() || head != b"%PDF-" {
            return Err(refuse("403 Forbidden", "This is no PDF, whatever its name says. It can only be downloaded."));
        }
        from = Box::new(io::Cursor::new(head).chain(from));
    } else {
        // (not every browser shows a PDF in a sandbox; its viewer gives the scripts of a PDF nothing of this page)
        more.push_str(BOXED);
        more.push_str(&format!("Accept-Ranges: bytes\r\nETag: {}\r\n", tag(card)));
    }
    let mut code = "200 OK";
    if let Part::Some(a, b) = part {
        code = "206 Partial Content";
        more.push_str(&format!("Content-Range: bytes {a}-{}/{}\r\n", b - 1, card.size));
    }
    Ok((Answer { code, kind: view.map_or("application/octet-stream", |v| v.0), more, body: vec![] }, from))
}
pub(super) const BOXED: &str = "Content-Security-Policy: sandbox; default-src 'none'\r\n";
/// The beginning of a file as text. `cut`: there is more of it.
fn as_text(mut b: Vec<u8>, cut: bool) -> Answer {
    let wide = |b: &[u8], unit: fn([u8; 2]) -> u16| String::from_utf16_lossy(&b[2..].as_chunks::<2>().0.iter().map(|c| unit(*c)).collect::<Vec<_>>());
    let text = match &b[..] {
        [0xff, 0xfe, ..] => wide(&b, u16::from_le_bytes),
        [0xfe, 0xff, ..] => wide(&b, u16::from_be_bytes),
        _ if b.contains(&0) => return refuse("403 Forbidden", "This is no text. It can only be downloaded."),
        _ => {
            // (a letter may have been cut in two)
            if let Err(e) = std::str::from_utf8(&b)
                && cut
                && e.error_len().is_none()
            {
                b.truncate(e.valid_up_to());
            }
            String::from_utf8_lossy(&b).into_owned()
        }
    };
    Answer { code: "200 OK", kind: View::TEXT.0, more: format!("Content-Disposition: inline\r\nCache-Control: private, no-store\r\n{BOXED}"), body: text.into_bytes() }
}

// ---- in ----

/// POST /file?bucket=..&key=..&type=.. stores the body as a file, in the place of the one that has this key. With &upload=..&part=.. it is
/// a part of a larger one.
pub fn take(v: &mut Visit, r: &Request, sess: &mut Session) -> io::Result<Answer> {
    let srv = v.server().clone();
    let done = match place(r) {
        None => bad("A file's name is UTF-8, with at most 1024 bytes and no NUL."),
        Some(_) if r.len as u64 > LARGEST => bad("One request can have 5 GB. Larger files come in parts."),
        Some((bucket, key, q)) => May::of(&srv, sess).and_then(|may| may.need(Act::PutObject, &bucket, &key)).and_then(|_| match q.get("upload") {
            Some(id) => parts::take(v, r, &srv, sess, &bucket, &key, id, q.get("part").unwrap_or("")),
            None => store(v, r, &srv, sess, bucket, key, q.get("type").unwrap_or("")),
        }),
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
/// The body of a request as a blob, and its MD5. An empty body has no blob.
pub(super) fn blob(v: &mut Visit, r: &Request, files: &Files) -> Res<(Vec<Piece>, [u8; 16])> {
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
    Ok((pieces, md5.done()))
}
fn store(v: &mut Visit, r: &Request, srv: &Arc<Server>, sess: &mut Session, bucket: String, key: String, kind: &str) -> Res<()> {
    let mut files = Files::new(srv);
    if files.bucket(&bucket)?.is_none() {
        return bad("This bucket is not there any more.");
    }
    let room = files.coming(&bucket, What::File(&key), r.len as u64)?;
    let (pieces, md5) = blob(v, r, &files)?;
    drop(room);
    still_may(srv, sess, &bucket, &key, &files, &pieces)?;
    let size = pieces.iter().map(|p| p.len).sum();
    // (if this fails, the card may be there all the same, only not confirmed by other members)
    let card = Card { bucket, key, size, etag: hex(&md5), kind: kind_of(kind).into(), at: now_ms(), pieces, ..Card::default() };
    files.put(&card).inspect_err(|_| files.let_go_unless_unclear(&card))
}
/// The content of a file took its time to come: may whoever sends it still store it? If not, it goes.
pub(super) fn still_may(srv: &Server, sess: &mut Session, bucket: &str, key: &str, files: &Files, pieces: &[Piece]) -> Res<()> {
    May::of(srv, sess).and_then(|m| m.need(Act::PutObject, bucket, key)).inspect_err(|_| files.drop_blobs(&pieces.iter().map(|p| p.id).collect::<Vec<_>>()))
}
/// The type of a file as a browser says it. It goes into a header later: anything but plain letters could end that.
pub(super) fn kind_of(kind: &str) -> &str {
    if is_kind(kind) { kind } else { "application/octet-stream" }
}
pub(super) fn is_kind(kind: &str) -> bool {
    !kind.is_empty() && kind.len() <= 200 && kind.bytes().all(|c| (b' '..=b'~').contains(&c))
}
pub(super) fn refused(e: &Err) -> Answer {
    refuse(if e.code == UNAUTHORIZED { "403 Forbidden" } else { "400 Bad Request" }, &e.msg)
}
/// Can a file have this name?
pub(super) fn is_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 1024 && !key.contains('\0')
}
/// The bucket and the key that a request is about.
fn place(r: &Request) -> Option<(String, String, Query)> {
    let q = Query::read(&r.query)?;
    let (bucket, key) = (q.get("bucket")?.to_string(), q.get("key")?.to_string());
    (is_key(&key) && !bucket.contains('\0')).then_some((bucket, key, q))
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
        assert_eq!(view("a.webm", ""), Some("video/webm"));
        // what could run one is text and nothing else
        for (key, kind) in [("a.svg", ""), ("a.png", "image/svg+xml"), ("a.png", "text/html"), ("a.html", ""), ("a.mp4", "application/xhtml+xml"), ("a.wav", "text/xml"), ("a", "application/javascript")] {
            assert_eq!(view(key, kind), Some("text/plain; charset=utf-8"), "{key} {kind}");
        }
        for (key, kind) in [("a", "image/svg"), ("png", ""), ("a.png", "application/x-shockwave-flash"), ("a.mp4", "multipart/x-mixed-replace"), ("a", "application/notjson")] {
            assert_eq!(view(key, kind), None, "{key} {kind}");
        }
        assert!(View::of(&Card { headers: vec![("content-encoding".into(), "gzip".into())], ..card("a.png", "") }).is_none());
    }
    #[test]
    fn headers_of_a_file() {
        let head =
            |c: &Card, content: &'static [u8], look: bool, part| head(c, Box::new(content), View::of(c).filter(|_| look), part).map(|(a, mut f)| (a.kind, a.more, io::read_to_string(&mut f).unwrap())).map_err(|a| a.code);
        let (kind, more, _) = head(&card("a/b\r\nX: \"ü.html", "text/html"), b"x", false, Part::All).unwrap();
        assert!(kind == "application/octet-stream" && more.starts_with("Content-Disposition: attachment; filename*=UTF-8''b%0D%0AX%3A%20%22%C3%BC.html\r\n") && more.contains("sandbox"));
        let (kind, more, all) = head(&card("a.pdf", ""), b"%PDF-1.7", true, Part::All).unwrap();
        assert!(kind == View::PDF.0 && all == "%PDF-1.7" && !more.contains("sandbox"));
        assert!(head(&card("a.pdf", ""), b"<html>", true, Part::All).is_err() && head(&card("a.pdf", ""), b"", true, Part::All).is_err());
        let (kind, more, _) = head(&Card { size: 9, etag: "a\"b-2".into(), at: 16, ..card("a.wav", "") }, b"x", true, Part::Some(2, 5)).unwrap();
        assert!(kind == "audio/wav" && more.contains("Content-Range: bytes 2-4/9\r\n") && more.contains("ETag: \"ab2-10\"\r\n") && more.contains("sandbox"));
    }
    #[test]
    fn texts() {
        let text = |b: &[u8], cut| String::from_utf8(as_text(b.to_vec(), cut).body).unwrap();
        assert_eq!(text("aü".as_bytes(), false), "aü");
        assert_eq!(text(&"aü".as_bytes()[..2], true), "a");
        assert_eq!(text(&"aü".as_bytes()[..2], false), "a\u{fffd}");
        assert_eq!(text(&[0xff, 0xfe, 0xfc, 0], false), "ü");
        assert_eq!(text(&[0xfe, 0xff, 0, 0xfc, 0], true), "ü");
        assert!(as_text(vec![b'a', 0], false).code.starts_with("403"));
        assert!(as_text(b"<script>".to_vec(), false).more.contains("sandbox"));
    }
}

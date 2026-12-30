//! Storing, reading and deleting a file.
use super::conditions::{self, Before, Conditions, Part, Verdict};
use super::incoming::Incoming;
use super::no::{invalid, no, no_bucket, no_key, not_here, No};
use super::{dates, plain, xml, Call};
use crate::base::base64::base64;
use crate::base::clock::now_ms;
use crate::base::hash::{hex, Md5};
use crate::doors::files::{Card, Piece};
use crate::doors::web_server::{Answer, Method, MAX_WASTE};
use std::io::Read;

/// The largest file that comes in one request. A larger one comes in parts.
pub const MOST: u64 = 5 << 30;
/// Headers that are kept and go back as they came.
const KEPT: [&str; 5] = ["cache-control", "content-disposition", "content-encoding", "content-language", "expires"];
/// A file is read from its sender in parts of this size.
const PART: usize = 256 << 10;
/// One request can delete so many files.
const MOST_KEYS: usize = 1000;

/// Content that has been stored, for a card or a part of an upload.
pub struct Stored {
    pub piece: Option<Piece>,
    pub md5: [u8; 16],
    pub sums: Vec<(String, String)>,
}
/// There are no versions of files. A request for one must not get, or delete, the file that is there now.
pub fn no_versions(version: Option<&str>) -> Result<(), No> {
    match version {
        None | Some("" | "null") => Ok(()),
        Some(_) => Err(no("404 Not Found", "NoSuchVersion", "There is no such version of this file: KalkiDB keeps the newest only.")),
    }
}
/// Takes the body of the request into the blob store.
pub fn store(c: &mut Call) -> Result<Stored, No> {
    if Incoming::len(c.r).is_some_and(|n| n > MOST) {
        return Err(no("400 Bad Request", "EntityTooLarge", "One request can have 5 GB. Send larger files in parts."));
    }
    let blobs = c.files.blobs().clone();
    let (mut blob, mut md5, mut b) = (blobs.begin(), Md5::new(), vec![0; Incoming::len(c.r).map_or(PART, |n| n.clamp(1, PART as u64) as usize)]);
    let mut from = Incoming::new(c.v, c.r, &c.signed)?;
    loop {
        let n = from.read(&mut b)?;
        if n == 0 {
            break;
        }
        md5.add(&b[..n]);
        blob.add(&b[..n])?;
        if blob.len() > MOST {
            return Err(no("400 Bad Request", "EntityTooLarge", "One request can have 5 GB. Send larger files in parts."));
        }
    }
    let sums = from.check()?;
    c.v.stay(!c.r.closes);
    let piece = if blob.len() == 0 { None } else { Some(blob.finish()?).map(|(id, len)| Piece { id, len }) };
    Ok(Stored { piece, md5: md5.done(), sums })
}
/// A card with all that the headers of a request say, and no content yet.
pub fn card_of(c: &Call) -> Card {
    // (what S3's own pieces are called is no property of the file)
    let kept = |h: &str, v: &str| match h {
        "content-encoding" => v.split(',').map(str::trim).filter(|e| *e != "aws-chunked").collect::<Vec<_>>().join(","),
        _ => v.to_string(),
    };
    let mut meta: Vec<(String, String)> = vec![];
    for (k, v) in c.r.headers.iter().filter_map(|(k, v)| Some((k.strip_prefix("x-amz-meta-")?, v))) {
        match meta.iter_mut().find(|m| m.0 == k) {
            Some(m) => m.1 = format!("{},{v}", m.1),
            None => meta.push((k.into(), v.clone())),
        }
    }
    Card {
        bucket: c.bucket.clone(),
        key: c.key.clone(),
        kind: c.r.header("content-type").filter(|t| !t.is_empty()).unwrap_or("binary/octet-stream").into(),
        headers: KEPT.iter().filter_map(|h| Some((h.to_string(), kept(h, c.r.header(h)?)))).filter(|h| !h.1.is_empty()).collect(),
        meta,
        at: now_ms(),
        ..Card::default()
    }
}
/// Writes this card, if the file that is there now is as the request wants it. Both are one step. The blobs of the card stay, also after
/// an error.
pub fn replace(c: &mut Call, card: &Card) -> Result<(), No> {
    let done = match Before::of(c.r)? {
        Before::Any => c.files.put(card).map(|()| true),
        Before::Nothing => c.files.put_new(card),
        Before::One(old) => c.files.put_if(card, &old),
    }?;
    if done {
        return Ok(());
    }
    // (without a file there is nothing that could be another one)
    let gone = c.r.header("if-match").is_some() && c.files.card(&card.bucket, &card.key)?.is_none();
    Err(if gone { no_key() } else { conditions::other() })
}
/// The same for a card with new content, which goes if the card was not written.
pub fn replace_or_drop(c: &mut Call, card: &Card) -> Result<(), No> {
    let r = replace(c, card);
    if r.is_err() {
        c.files.let_go_unless_unclear(card);
    }
    r
}
/// Can this file not be stored, as is known before its content has come? The answer is only sure when the card is written. (Whoever sends
/// much without waiting for a word would not read this answer, so he gets it afterwards.)
fn refused_early(c: &mut Call) -> Result<(), No> {
    let before = Before::of(c.r)?;
    if !c.r.waits && c.r.len > MAX_WASTE || matches!(before, Before::Any) {
        return Ok(());
    }
    match (before, c.files.card(&c.bucket, &c.key)?) {
        (Before::Nothing, Some(_)) => Err(conditions::other()),
        (Before::One(_), None) => Err(no_key()),
        (Before::One(_), Some(card)) if Conditions::of(c.r, "if-").look(&card) == Verdict::Other => Err(conditions::other()),
        _ => Ok(()),
    }
}
/// PUT /bucket/key
pub fn put(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    refused_early(c)?;
    let mut card = card_of(c);
    let s = store(c)?;
    (card.etag, card.sums) = (hex(&s.md5), s.sums);
    card.size = s.piece.as_ref().map_or(0, |p| p.len);
    card.pieces = s.piece.into_iter().collect();
    replace_or_drop(c, &card)?;
    Ok(plain("200 OK", format!("ETag: \"{}\"\r\n{}", card.etag, sums(&card))))
}

// ---- reading ----

/// A line of an answer's head. What could end the line, or is no name of a header, is left out: cards may have come another way.
fn line(o: &mut String, name: &str, value: &str) {
    if !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)) {
        o.extend([name, ": "].into_iter().chain(value.split(|c: char| c.is_control() && c != '\t')).chain(["\r\n"]));
    }
}
/// What a sender has said of a file. A header can't have other letters than those of ASCII for sure: S3 sends them as RFC 2047 has it.
fn meta(o: &mut String, name: &str, value: &str) {
    let name = format!("x-amz-meta-{name}");
    if value.is_ascii() {
        line(o, &name, value)
    } else {
        line(o, &name, &format!("=?UTF-8?B?{}?=", base64(value.as_bytes())))
    }
}
/// The checksums that are known of the whole file.
fn sums(card: &Card) -> String {
    let mut o = String::new();
    card.sums.iter().for_each(|(k, v)| line(&mut o, &format!("x-amz-checksum-{k}"), v));
    if let Some((_, v)) = card.sums.first() {
        // (that of an upload in parts may be one of the parts' checksums, with their number after it)
        line(&mut o, "x-amz-checksum-type", kind_of_sum(v));
    }
    o
}
pub fn kind_of_sum(v: &str) -> &'static str {
    if v.contains('-') {
        "COMPOSITE"
    } else {
        "FULL_OBJECT"
    }
}
/// The headers that say what a file is.
pub fn about(card: &Card) -> String {
    let mut o = same(card);
    line(&mut o, "Content-Type", &card.kind);
    line(&mut o, "Accept-Ranges", "bytes");
    card.headers.iter().filter(|(k, _)| !matches!(&k[..], "cache-control" | "expires")).for_each(|(k, v)| line(&mut o, k, v));
    card.meta.iter().for_each(|(k, v)| meta(&mut o, k, v));
    o
}
/// Those of them that go with the word that nothing has changed, too.
fn same(card: &Card) -> String {
    let mut o = String::new();
    line(&mut o, "ETag", &format!("\"{}\"", card.etag));
    line(&mut o, "Last-Modified", &dates::http(card.at));
    card.headers.iter().filter(|(k, _)| matches!(&k[..], "cache-control" | "expires")).for_each(|(k, v)| line(&mut o, k, v));
    o
}
/// A link can say with which headers its file comes, for example under which name it is to be saved.
fn as_wanted(c: &Call, card: &mut Card) -> Result<(), No> {
    for name in KEPT.iter().chain(&["content-type"]) {
        let Some(v) = c.q.get(&format!("response-{name}")) else { continue };
        if v.contains(|c: char| c.is_control()) {
            return Err(invalid(format!("response-{name} has something that a header can't have.")));
        }
        if *name == "content-type" {
            card.kind = v.into();
        } else {
            card.headers.retain(|h| h.0 != *name);
            card.headers.push((name.to_string(), v.into()));
        }
    }
    Ok(())
}
/// GET and HEAD /bucket/key
pub fn get(c: &mut Call) -> Result<Answer, No> {
    no_versions(c.q.get("versionId"))?;
    for _ in 0..5 {
        let Some(mut card) = c.files.card(&c.bucket, &c.key)? else {
            c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
            return Err(no_key());
        };
        as_wanted(c, &mut card)?;
        match Conditions::of(c.r, "if-").look(&card) {
            Verdict::Good => {}
            Verdict::Other => return Err(conditions::other()),
            Verdict::Known => {
                c.v.stay(!c.r.closes);
                return Ok(plain("304 Not Modified", same(&card)));
            }
        }
        let number = c.q.get("partNumber");
        let (mut code, mut more) = ("200 OK", about(&card));
        let (from, to) = match conditions::part(c.r, number, &card)? {
            Part::All => (0, card.size),
            Part::Some(from, to) => {
                code = "206 Partial Content";
                line(&mut more, "Content-Range", &format!("bytes {from}-{}/{}", to - 1, card.size));
                (from, to)
            }
            Part::None => {
                let more = format!("Content-Range: bytes */{}\r\n", card.size);
                return Err(No { more, ..no("416 Range Not Satisfiable", "InvalidRange", "The file has no such bytes.") });
            }
        };
        if let Some(n) = card.parts().filter(|_| number.is_some()) {
            line(&mut more, "x-amz-mp-parts-count", &n.to_string());
        }
        // (programs compare them with what they get, so they go with the whole file only)
        if code == "200 OK" && c.r.header("x-amz-checksum-mode").is_some_and(|m| m.eq_ignore_ascii_case("enabled")) {
            more.push_str(&sums(&card));
        }
        let content = if c.r.method == Method::Head { Some(Box::new(std::io::empty()) as _) } else { c.files.read(&card, from, to) };
        // (without its content if it has been replaced meanwhile: then there is a new card)
        let Some(content) = content else { continue };
        c.v.stream(to - from, content);
        c.v.stay(!c.r.closes);
        return Ok(plain(code, more));
    }
    Err(no("500 Internal Server Error", "InternalError", "The content of this file is not here."))
}

// ---- deleting ----

/// Deletes a file if its card has these fields. One that is not there is deleted already.
fn remove_one(c: &mut Call, key: &str, only: Option<&[u8]>) -> Result<bool, No> {
    let was = match only {
        Some(fields) => c.files.remove_if(&c.bucket, key, fields),
        None => c.files.remove(&c.bucket, key),
    }?
    .is_some();
    if !was && only.is_some() && c.files.card(&c.bucket, key)?.is_some() {
        return Err(conditions::other());
    }
    Ok(was)
}
/// DELETE /bucket/key
pub fn remove(c: &mut Call) -> Result<Answer, No> {
    no_versions(c.q.get("versionId"))?;
    let key = c.key.clone();
    if ["if-none-match", "if-modified-since", "if-unmodified-since"].iter().any(|h| c.r.header(h).is_some()) {
        return Err(not_here("deleting with other conditions than If-Match, x-amz-if-match-size and x-amz-if-match-last-modified-time"));
    }
    let only = conditions::only(c.r.header("if-match"), c.r.header("x-amz-if-match-last-modified-time"), c.r.header("x-amz-if-match-size"))?;
    if !remove_one(c, &key, only.as_deref())? {
        c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    }
    Ok(plain("204 No Content", String::new()))
}
/// POST /bucket?delete
pub fn remove_many(c: &mut Call) -> Result<Answer, No> {
    let x = xml::body(c)?;
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let whole = *xml::all(&x, "Delete").first().ok_or_else(xml::malformed)?;
    let files = xml::all(whole, "Object");
    if files.is_empty() || files.len() > MOST_KEYS {
        return Err(xml::malformed());
    }
    let keys = files.iter().map(|f| xml::text(f, "Key").filter(|k| !k.is_empty())).collect::<Option<Vec<_>>>().ok_or_else(xml::malformed)?;
    let mut done: Vec<Option<No>> = files.iter().map(|_| None).collect();
    let mut together = vec![];
    for (i, f) in files.iter().enumerate() {
        let text = |name: &str| xml::text(f, name);
        let only = no_versions(text("VersionId").as_deref()).and_then(|()| conditions::only(text("ETag").as_deref(), text("LastModifiedTime").as_deref(), text("Size").as_deref()));
        match only {
            Err(e) => done[i] = Some(e),
            Ok(None) => together.push(i),
            Ok(only) => done[i] = remove_one(c, &keys[i], only.as_deref()).err(),
        }
    }
    let errors = c.files.remove_many(&c.bucket, &together.iter().map(|i| &keys[*i][..]).collect::<Vec<_>>());
    together.iter().zip(errors).for_each(|(i, e)| done[*i] = e.map(No::from));
    let quiet = xml::text(&x, "Quiet").is_some_and(|q| q.trim() == "true");
    let mut o = String::new();
    for (key, e) in keys.iter().zip(done) {
        let mut one = String::new();
        xml::put(&mut one, "Key", key);
        match e {
            Some(e) => {
                xml::put(&mut one, "Code", e.code);
                xml::put(&mut one, "Message", &e.why);
                o.push_str(&format!("<Error>{one}</Error>"));
            }
            None if quiet => {}
            None => o.push_str(&format!("<Deleted>{one}</Deleted>")),
        }
    }
    Ok(xml::page("DeleteResult", &o))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nothing_breaks_into_the_head() {
        let pair = |a: &str, b: &str| vec![(a.to_string(), b.to_string())];
        let bad = "a\r\nSet-Cookie: x=1\0\u{85}";
        let c = Card { kind: bad.into(), etag: bad.into(), headers: pair("expires", bad), meta: [pair("a", bad), pair("b\r\nc", "1"), pair("d", "ü")].concat(), ..Card::default() };
        let head = about(&c);
        assert!(head.split_terminator("\r\n").all(|l| !l.starts_with("Set-Cookie") && !l.starts_with('c') && !l.contains(char::is_control)), "{head}");
        assert!(head.contains("x-amz-meta-d: =?UTF-8?B?w7w=?=\r\n"));
    }
}

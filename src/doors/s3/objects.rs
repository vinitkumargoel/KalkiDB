//! Storing, reading and deleting a file.
use super::allow::{Act, need};
use super::conditions::{self, Before, Conditions, Part, Verdict};
use super::incoming::Incoming;
use super::no::{No, denied, invalid, no, no_bucket, no_key, not_here};
use super::versions::{self, Removed};
use super::{Call, dates, lifecycle, locks, names_fit, plain, replication, tags, xml};
use crate::base::base64::base64;
use crate::base::clock::now_ms;
use crate::base::hash::{Md5, hex};
use crate::doors::files::public::Public;
use crate::doors::files::room::What;
use crate::doors::files::tiers::AWAY;
use crate::doors::files::{Card, Piece};
use crate::doors::web_server::{Answer, Method, MAX_WASTE};
use crate::storage::blobs::Id;
use std::io::Read;

/// The largest file that comes in one request. A larger one comes in parts.
pub const MOST: u64 = 5 << 30;
/// Headers that are kept and go back as they came.
pub const KEPT: [&str; 5] = crate::doors::files::HEADERS;
/// A file is read from its sender in parts of this size.
const PART: usize = 256 << 10;
/// When so much more has come than was said, it is asked whether the bucket has room for it.
const MORE: u64 = 8 << 20;
/// Names and values of what a sender says of a file can have so many bytes together, as in S3.
const MOST_META: usize = crate::doors::files::WORDS;
/// One request can delete so many files.
const MOST_KEYS: usize = 1000;

/// Content that has been stored, for a card or a part of an upload.
pub struct Stored {
    pub piece: Option<Piece>,
    pub md5: [u8; 16],
    pub sums: Vec<(String, String)>,
}
/// Takes the body of the request into the blob store. `part`: the upload and the number, if it is a part of one. The bucket has room for it.
pub fn store(c: &mut Call, part: Option<(&Id, i32)>) -> Result<Stored, No> {
    let large = || no("400 Bad Request", "EntityTooLarge", "One request can have 5 GB. Send larger files in parts.");
    let said = Incoming::len(c.r, &c.signed);
    if said.is_some_and(|n| n > MOST) {
        return Err(large());
    }
    let what = part.map_or(What::File(&c.key), |(id, n)| What::Part(id, n));
    let mut taken = said.unwrap_or(0);
    let mut room = c.files.coming(&c.bucket, what, taken)?;
    let blobs = c.files.blobs().clone();
    let (mut blob, mut md5, mut b) = (blobs.begin(), Md5::new(), vec![0; said.map_or(PART, |n| n.clamp(4 << 10, PART as u64) as usize)]);
    let mut from = Incoming::new(c.v, c.r, &c.signed)?;
    loop {
        let n = from.read(&mut b)?;
        if n == 0 {
            break;
        }
        md5.add(&b[..n]);
        blob.add(&b[..n])?;
        if blob.len() > MOST {
            return Err(large());
        }
        // (the sender doesn't always say how much it will be)
        if blob.len() > taken.max(MORE) {
            taken = blob.len() + MORE;
            c.files.came(&mut room, &c.bucket, what, blob.len())?;
        }
    }
    let sums = from.check()?;
    c.v.stay(!c.r.closes);
    let piece = if blob.len() == 0 { None } else { Some(blob.finish()?).map(|(id, len)| Piece { id, len }) };
    Ok(Stored { piece, md5: md5.done(), sums })
}
/// A card with all that the headers of a request say, and no content yet.
pub fn card_of(c: &Call) -> Result<Card, No> {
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
    if meta.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > MOST_META {
        return Err(no("400 Bad Request", "MetadataTooLarge", "The names and values in x-amz-meta-... can have 2 KB together."));
    }
    Ok(Card {
        bucket: c.bucket.clone(),
        key: c.key.clone(),
        kind: c.r.header("content-type").filter(|t| !t.is_empty()).unwrap_or("binary/octet-stream").into(),
        headers: KEPT.iter().filter_map(|h| Some((h.to_string(), kept(h, c.r.header(h)?)))).filter(|h| !h.1.is_empty()).collect(),
        meta,
        tags: tags::of_request(c)?,
        lock: locks::of_request(c)?,
        at: now_ms(),
        ..Card::default()
    })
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
    let bucket = c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    refused_early(c)?;
    let mut card = card_of(c)?;
    crate::doors::files::locks::fits(&bucket, &card)?;
    let s = store(c, None)?;
    (card.etag, card.sums) = (hex(&s.md5), s.sums);
    card.size = s.piece.as_ref().map_or(0, |p| p.len);
    card.pieces = s.piece.into_iter().collect();
    replace_or_drop(c, &card)?;
    let more = sums(&card) + &versions::made(&c.files) + &lifecycle::expiration(&mut c.files, &card);
    Ok(plain("200 OK", format!("ETag: \"{}\"\r\n{more}", card.etag)))
}

// ---- reading ----

/// A line of an answer's head. What could end the line, or is no name of a header, is left out: cards may have come another way.
pub fn line(o: &mut String, name: &str, value: &str) {
    if !name.is_empty() && name.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)) {
        o.extend([name, ": "].into_iter().chain(value.split(|c: char| c.is_control() && c != '\t')).chain(["\r\n"]));
    }
}
/// What a sender has said of a file. A header can't have other letters than those of ASCII for sure: S3 sends them as RFC 2047 has it.
pub fn meta(o: &mut String, name: &str, value: &str) {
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
    if !card.tags.is_empty() {
        line(&mut o, "x-amz-tagging-count", &card.tags.len().to_string());
    }
    // (S3 leaves it out for the usual one, too)
    if card.far.is_some() {
        line(&mut o, "x-amz-storage-class", card.class());
    }
    o
}
/// Those of them that go with the word that nothing has changed, too.
fn same(card: &Card) -> String {
    let mut o = String::new();
    line(&mut o, "ETag", &format!("\"{}\"", card.etag));
    line(&mut o, "Last-Modified", &dates::http(card.at));
    if card.order > 0 {
        line(&mut o, "x-amz-version-id", card.version_id());
    }
    card.headers.iter().filter(|(k, _)| matches!(&k[..], "cache-control" | "expires")).for_each(|(k, v)| line(&mut o, k, v));
    o
}
/// A link can say with which headers its file comes, for example under which name it is to be saved.
pub fn as_wanted(c: &Call, card: &mut Card) -> Result<(), No> {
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
/// What keeps a file from doing more in a browser than being shown. A file may come from anyone who can upload into the bucket, and all buckets
/// have one address. So only the pages of a bucket that was made a website may run scripts: any other is no part of this address, however it
/// was opened. That changes nothing for files that other pages use. (Browsers don't show a PDF then, and it can do nothing.)
pub fn guard(c: &Call, card: &Card, site: bool) -> String {
    let mut o = String::new();
    if !site && card.kind != "application/pdf" {
        line(&mut o, "Content-Security-Policy", "sandbox");
    }
    // (what is opened by a link looks to a cache like any page, and would still be there when the link has ended)
    let link = c.r.header("authorization").is_none() && !c.signed.key.id.is_empty();
    if link && !card.headers.iter().any(|h| h.0 == "cache-control") {
        line(&mut o, "Cache-Control", "private");
    }
    o
}
/// Content of which the first bytes have been read already.
struct Begun {
    first: Vec<u8>,
    at: usize,
    rest: Box<dyn Read + Send>,
}
impl Begun {
    fn new(mut from: Box<dyn Read + Send>, len: u64) -> std::io::Result<Begun> {
        let mut first = vec![0; len.min(PART as u64) as usize];
        from.read_exact(&mut first)?;
        Ok(Begun { first, at: 0, rest: from })
    }
}
impl Read for Begun {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.first.is_empty() {
            return self.rest.read(b);
        }
        let n = (&self.first[self.at..]).read(b)?;
        self.at += n;
        if self.at == self.first.len() {
            self.first = vec![]; // (whoever reads slowly should not hold it)
        }
        Ok(n)
    }
}
/// (The log and the command filesStatus tell the one whose server it is.)
fn hurt() -> No {
    no("500 Internal Server Error", "InternalError", "The content of this file is damaged on the server's disk.")
}
/// The storage that it was moved to has begun to answer, and then stopped.
fn away() -> No {
    no("503 Service Unavailable", "ServiceUnavailable", AWAY)
}
/// GET and HEAD /bucket/key
pub fn get(c: &mut Call) -> Result<Answer, No> {
    let bucket = c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    // (a page of a website is opened as anybody can open it. Through a link or with a key it is a file like any other)
    let site = Public::of(&bucket).index.is_some() && c.signed.key.id.is_empty();
    // (only websites have scripts)
    if !site && c.r.header("service-worker").is_some() {
        return Err(denied("A service worker can only come from a bucket that is a website."));
    }
    for _ in 0..5 {
        let mut card = versions::find(&mut c.files, &c.bucket, &c.key, c.q.get("versionId"))?;
        as_wanted(c, &mut card)?;
        match Conditions::of(c.r, "if-").look(&card) {
            Verdict::Good => {}
            Verdict::Other => return Err(conditions::other()),
            Verdict::Known => {
                c.v.stay(!c.r.closes);
                return Ok(plain("304 Not Modified", same(&card) + &guard(c, &card, site)));
            }
        }
        let number = c.q.get("partNumber");
        let (mut code, mut more) = ("200 OK", about(&card) + &locks::headers(c, &card) + &guard(c, &card, site));
        match versions::wanted(c.q.get("versionId")) {
            // (rules on files are for the one that is there now)
            None => more.push_str(&(lifecycle::expires(&bucket, &card) + &replication::status(&mut c.files, &bucket, &card))),
            Some(_) if card.order == 0 => line(&mut more, "x-amz-version-id", card.version_id()),
            Some(_) => {}
        }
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
        // (programs compare them with what they get, so they go with the whole file, or one of its parts gets its own)
        if c.r.header("x-amz-checksum-mode").is_some_and(|m| m.eq_ignore_ascii_case("enabled")) {
            let part = number.and_then(|n| n.parse::<usize>().ok()).filter(|_| card.parts().is_some());
            match part.map(|n| card.part_sum(n - 1)) {
                Some(Some((name, sum))) => {
                    line(&mut more, &format!("x-amz-checksum-{name}"), &base64(sum));
                    line(&mut more, "x-amz-checksum-type", card.sums.first().map_or("", |s| kind_of_sum(&s.1)));
                }
                None if code == "200 OK" || number.is_some() => more.push_str(&sums(&card)),
                _ => {}
            }
        }
        let content = if c.r.method == Method::Head { Some(Box::new(std::io::empty()) as _) } else { c.files.open(&card, from, to)? };
        // (without its content if it has been replaced meanwhile: then there is a new card)
        let Some(content) = content else { continue };
        // (so that damage right at the beginning still gets an answer that says so)
        let content: Box<dyn Read + Send> = if c.r.method == Method::Head { content } else { Box::new(Begun::new(content, to - from).map_err(|e| if card.far.is_some() { away() } else if e.kind() == std::io::ErrorKind::NotConnected { e.into() } else { hurt() })?) };
        c.v.stream(to - from, content);
        c.v.stay(!c.r.closes);
        return Ok(plain(code, more));
    }
    Err(no("500 Internal Server Error", "InternalError", "The content of this file is not here."))
}

// ---- deleting ----

/// What a deletion asks of the file that is there, by the header or the element of its list.
struct Only<'a> {
    tag: Option<&'a str>,
    time: Option<&'a str>,
    size: Option<&'a str>,
}
/// Deletes a file, or one version of it, if it is so. One that is not there is deleted already.
fn remove_one(c: &mut Call, key: &str, only: &Only, version: Option<&str>) -> Result<Removed, No> {
    let fields = conditions::only(only.tag, only.time, only.size)?;
    if let Some(v) = versions::wanted(version) {
        let past = locks::passes(c, key)?;
        return versions::remove(&mut c.files, &c.bucket, key, v, past, |card| conditions::is_only(card, only.tag, only.time, only.size));
    }
    let was = match &fields {
        Some(fields) => c.files.remove_if(&c.bucket, key, fields),
        None => c.files.remove(&c.bucket, key),
    }?
    .is_some();
    if !was && fields.is_some() && c.files.card(&c.bucket, key)?.is_some() {
        return Err(conditions::other());
    }
    Ok(Removed { version: None, mark: c.files.made.take() })
}
/// DELETE /bucket/key
pub fn remove(c: &mut Call) -> Result<Answer, No> {
    if ["if-none-match", "if-modified-since", "if-unmodified-since"].iter().any(|h| c.r.header(h).is_some()) {
        return Err(not_here("deleting with other conditions than If-Match, x-amz-if-match-size and x-amz-if-match-last-modified-time"));
    }
    let (key, version, r) = (c.key.clone(), c.q.get("versionId").map(String::from), c.r);
    let only = Only { tag: r.header("if-match"), time: r.header("x-amz-if-match-last-modified-time"), size: r.header("x-amz-if-match-size") };
    let done = remove_one(c, &key, &only, version.as_deref())?;
    Ok(plain("204 No Content", done.headers()))
}
/// POST /bucket?delete
pub fn remove_many(c: &mut Call) -> Result<Answer, No> {
    // (before the list has come, so that it can't be for another bucket that gets this name meanwhile)
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let x = xml::body(c)?;
    let whole = *xml::all(&x, "Delete").first().ok_or_else(xml::malformed)?;
    let files = xml::all(whole, "Object");
    if files.is_empty() || files.len() > MOST_KEYS {
        return Err(xml::malformed());
    }
    let keys = files.iter().map(|f| xml::text(f, "Key").filter(|k| !k.is_empty())).collect::<Option<Vec<_>>>().ok_or_else(xml::malformed)?;
    let mut done: Vec<Result<Removed, No>> = keys.iter().map(|k| names_fit("", k).map(|()| Removed::default())).collect();
    // (each file is asked for alone, and only those that may go are asked for again while others are deleted)
    let mut goes = vec![];
    for (i, f) in files.iter().enumerate() {
        let act = if versions::wanted(xml::text(f, "VersionId").as_deref()).is_some() { Act::DeleteObjectVersion } else { Act::DeleteObject };
        if done[i].is_err() {
            continue;
        }
        if c.allow(act, &c.bucket, &keys[i]).is_ok() {
            goes.push(need(act, &c.bucket, &keys[i]));
        } else if act == Act::DeleteObjectVersion {
            done[i] = Err(denied("This key may not delete versions of files in this bucket: that needs one that may manage it, or s3:DeleteObjectVersion in a policy."));
        } else {
            done[i] = Err(denied("This key may not delete this file."));
        }
    }
    c.only_while(goes);
    let mut together = vec![];
    for (i, f) in files.iter().enumerate().filter(|(i, _)| done[*i].is_ok()).collect::<Vec<_>>() {
        let text = |name: &str| xml::text(f, name);
        let (tag, time, size, version) = (text("ETag"), text("LastModifiedTime"), text("Size"), text("VersionId"));
        if tag.is_some() || time.is_some() || size.is_some() || versions::wanted(version.as_deref()).is_some() {
            let only = Only { tag: tag.as_deref(), time: time.as_deref(), size: size.as_deref() };
            done[i] = remove_one(c, &keys[i], &only, version.as_deref());
        } else {
            together.push(i);
        }
    }
    let results = c.files.remove_all(&c.bucket, &together.iter().map(|i| &keys[*i][..]).collect::<Vec<_>>());
    together.iter().zip(results).for_each(|(i, r)| done[*i] = r.map(|mark| Removed { version: None, mark }).map_err(No::from));
    let quiet = xml::text(&x, "Quiet").is_some_and(|q| q.trim() == "true");
    let mut o = String::new();
    for ((key, done), f) in keys.iter().zip(done).zip(&files) {
        let mut one = String::new();
        xml::put(&mut one, "Key", key);
        match done {
            Err(e) => {
                xml::put(&mut one, "Code", e.code);
                xml::put(&mut one, "Message", &e.why);
                xml::text(f, "VersionId").iter().for_each(|v| xml::put(&mut one, "VersionId", v));
                o.push_str(&format!("<Error>{one}</Error>"));
            }
            Ok(_) if quiet => {}
            Ok(r) => {
                r.put(&mut one);
                o.push_str(&format!("<Deleted>{one}</Deleted>"));
            }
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

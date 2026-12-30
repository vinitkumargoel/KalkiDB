//! Uploads in parts: a large file comes as up to 10,000 requests, in any order and several at a time, and one more makes the file.
use super::incoming::Incoming;
use super::no::{No, denied, invalid, no, no_bucket, no_key};
use super::objects::{MOST, card_of, store};
use super::sign::escape;
use super::whole::{known, whole};
use super::xml::{page, put};
use super::{Call, plain, unescape};
use crate::base::clock::now_ms;
use crate::base::hash::{Md5, hex, md5};
use crate::doors::files::uploads::{From, MOST_PARTS, Part, Upload, hold};
use crate::doors::files::{Card, Piece};
use crate::doors::web_server::Answer;
use crate::storage::blobs::Id;
use crate::types::bson::{Write, doc};
use crate::types::convert_bin::unhex;
use crate::types::date_format::iso;
use std::collections::{HashMap, HashSet};
use std::io::Read;

/// Each part but the last has to have so much.
const LEAST: u64 = 5 << 20;
/// The list of parts that ends an upload may have so many bytes: 10,000 parts, each with a long checksum.
const LIST: usize = 8 << 20;
/// So many entries a page of a list has at the most.
const PAGE: usize = 1000;

fn no_upload() -> No {
    no("404 Not Found", "NoSuchUpload", "There is no such upload. It may have ended, or been given up.")
}
fn bad(code: &'static str, why: impl Into<String>) -> No {
    no("400 Bad Request", code, why)
}
/// The upload that the request names.
fn id_of(c: &Call) -> Result<Id, No> {
    let (id, mut b) = (c.q.get("uploadId").unwrap_or(""), [0; 12]);
    if id.len() != 24 || unhex(id.as_bytes(), &mut b).is_err() {
        return Err(no_upload());
    }
    Ok(b)
}
fn number(c: &Call) -> Result<i32, No> {
    let n = c.q.get("partNumber").and_then(|n| n.parse().ok()).filter(|n| (1..=MOST_PARTS as i32).contains(n));
    n.ok_or_else(|| invalid("The number of a part is from 1 to 10000."))
}
/// A number in the query, up to PAGE.
fn page_size(c: &Call, name: &str) -> Result<usize, No> {
    match c.q.get(name).filter(|n| !n.is_empty()) {
        None => Ok(PAGE),
        Some(n) => n.parse::<u32>().map(|n| PAGE.min(n as usize)).map_err(|_| invalid(format!("{name} has to be a number."))),
    }
}
/// POST /bucket/key?uploads
pub fn begin(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let name = c.r.header("x-amz-checksum-algorithm").map(str::to_ascii_lowercase);
    let kind = c.r.header("x-amz-checksum-type").map(str::to_ascii_uppercase);
    let sum = match &name {
        None => None,
        Some(n) => {
            let can = known(n).ok_or_else(|| bad("InvalidRequest", "The checksums are CRC32, CRC32C, CRC64NVME, SHA1 and SHA256."))?;
            let full = match kind.as_deref() {
                None => n == "crc64nvme",
                Some("FULL_OBJECT") if can => true,
                Some("COMPOSITE") if n != "crc64nvme" => false,
                Some(_) => return Err(bad("InvalidRequest", "This checksum can't be of this type.")),
            };
            Some((&n[..], full))
        }
    };
    let id = c.files.begin_upload(&card_of(c), sum)?;
    let mut o = String::new();
    put(&mut o, "Bucket", &c.bucket);
    put(&mut o, "Key", &c.key);
    put(&mut o, "UploadId", &hex(&id));
    let mut a = page("InitiateMultipartUploadResult", &o);
    if let Some((n, full)) = sum {
        a.more = format!("x-amz-checksum-algorithm: {}\r\nx-amz-checksum-type: {}\r\n", n.to_ascii_uppercase(), type_of(full));
    }
    Ok(a)
}
fn type_of(full: bool) -> &'static str {
    if full { "FULL_OBJECT" } else { "COMPOSITE" }
}
/// PUT ?partNumber&uploadId
pub fn part(c: &mut Call) -> Result<Answer, No> {
    let (id, n) = (id_of(c)?, number(c)?);
    // (asked before the content comes, and once more when it is here)
    c.files.upload(&c.bucket, &c.key, &id)?.ok_or_else(no_upload)?;
    let s = store(c)?;
    let part = Part { n, size: s.piece.as_ref().map_or(0, |p| p.len), etag: hex(&s.md5), sums: s.sums, at: now_ms(), pieces: s.piece.into_iter().collect() };
    if !c.files.put_part(&c.bucket, &c.key, &id, &part)? {
        return Err(no_upload());
    }
    let mut more = format!("ETag: \"{}\"\r\n", part.etag);
    part.sums.iter().for_each(|(k, v)| more.push_str(&format!("x-amz-checksum-{k}: {v}\r\n")));
    Ok(plain("200 OK", more))
}

// ---- parts from other files ----

/// The file that x-amz-copy-source names, if the key may read it.
fn source(c: &mut Call) -> Result<Card, No> {
    let from = c.r.header("x-amz-copy-source").unwrap_or("");
    let (path, version) = from.split_once("?versionId=").unwrap_or((from, "null"));
    if version != "null" {
        return Err(bad("NoSuchVersion", "Files have no versions here."));
    }
    let path = String::from_utf8(unescape(path)).map_err(|_| invalid("x-amz-copy-source is not UTF-8."))?;
    let Some((bucket, key)) = path.strip_prefix('/').unwrap_or(&path).split_once('/').filter(|p| !p.0.is_empty() && !p.1.is_empty()) else {
        return Err(invalid("x-amz-copy-source has to be bucket/key."));
    };
    if !c.signed.key.may(Some(bucket), super::keys::Level::Read) {
        return Err(denied("This key may not read the file to copy."));
    }
    if let Some(card) = c.files.card(bucket, key)? {
        return Ok(card);
    }
    c.files.bucket(bucket)?.ok_or_else(no_bucket)?;
    Err(no_key())
}
/// Does a header with ETags, or a star, name this one?
fn names(list: &str, etag: &str) -> bool {
    list.split(',').map(|e| bare(e.trim().trim_start_matches("W/"))).any(|e| e == "*" || e == etag)
}
/// An ETag without its quotes.
fn bare(e: &str) -> &str {
    e.strip_prefix('"').and_then(|e| e.strip_suffix('"')).unwrap_or(e)
}
/// Is the source as the request wants it?
fn wanted(c: &Call, card: &Card) -> Result<(), No> {
    let head = |k: &str| c.r.header(&format!("x-amz-copy-source-if-{k}"));
    let time = |k: &str| head(k).and_then(super::dates::from_http);
    let second = card.at.div_euclid(1000) * 1000;
    let ok = match (head("match"), head("none-match")) {
        (Some(l), _) => names(l, &card.etag),
        (None, _) => time("unmodified-since").is_none_or(|t| second <= t),
    } && match head("none-match") {
        Some(l) => !names(l, &card.etag),
        None => time("modified-since").is_none_or(|t| second > t),
    };
    if ok { Ok(()) } else { Err(no("412 Precondition Failed", "PreconditionFailed", "The file to copy is not as the request wants it.")) }
}
/// The bytes from..to that "bytes=0-99" names. All of a file of `size` without it.
fn range(said: Option<&str>, size: u64) -> Result<(u64, u64), No> {
    let Some(said) = said else { return Ok((0, size)) };
    let pair = said.strip_prefix("bytes=").and_then(|r| r.split_once('-')).and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)));
    match pair {
        Some((a, b)) if a <= b && b < size => Ok((a, b + 1)),
        Some((a, b)) if a <= b => Err(no("416 Requested Range Not Satisfiable", "InvalidRange", format!("The file to copy has only {size} bytes."))),
        _ => Err(invalid("x-amz-copy-source-range has to be bytes=first-last.")),
    }
}
/// PUT ?partNumber&uploadId with x-amz-copy-source
pub fn part_copy(c: &mut Call) -> Result<Answer, No> {
    let (id, n) = (id_of(c)?, number(c)?);
    c.files.upload(&c.bucket, &c.key, &id)?.ok_or_else(no_upload)?;
    let mut tries = 0;
    let (from, len) = loop {
        let card = source(c)?;
        wanted(c, &card)?;
        let (a, b) = range(c.r.header("x-amz-copy-source-range"), card.size)?;
        if b - a > MOST {
            return Err(bad("EntityTooLarge", "A part can have 5 GB."));
        }
        // (without its content if it has been replaced meanwhile: then there is a new card)
        match c.files.read(&card, a, b) {
            Some(r) => break (r, b - a),
            None if tries < 5 => tries += 1,
            None => return Err(no("500 Internal Server Error", "InternalError", "The content of the file to copy is not here.")),
        }
    };
    let (piece, sum) = copied(c, from, len)?;
    let part = Part { n, size: len, etag: hex(&sum), at: now_ms(), pieces: piece.into_iter().collect(), sums: vec![] };
    if !c.files.put_part(&c.bucket, &c.key, &id, &part)? {
        return Err(no_upload());
    }
    c.v.stay(!c.r.closes);
    let mut o = String::new();
    put(&mut o, "LastModified", &time(part.at));
    put(&mut o, "ETag", &format!("\"{}\"", part.etag));
    Ok(page("CopyPartResult", &o))
}
/// Content that is here already, in a blob of its own: a blob belongs to one file.
fn copied(c: &Call, mut from: Box<dyn Read + Send>, len: u64) -> Result<(Option<Piece>, [u8; 16]), No> {
    let (mut blob, mut sum, mut b) = (c.files.blobs().begin(), Md5::new(), vec![0; 256 << 10]);
    loop {
        let n = from.read(&mut b).map_err(|e| no("500 Internal Server Error", "InternalError", format!("The file to copy can't be read: {e}")))?;
        if n == 0 {
            break;
        }
        sum.add(&b[..n]);
        blob.add(&b[..n])?;
    }
    if blob.len() != len {
        return Err(no("500 Internal Server Error", "InternalError", "The file to copy is not whole."));
    }
    let piece = if len == 0 { None } else { Some(blob.finish()?).map(|(id, len)| Piece { id, len }) };
    Ok((piece, sum.done()))
}

// ---- the end ----

/// A part as the sender names it at the end.
#[derive(Debug, PartialEq)]
struct Named {
    n: i32,
    etag: String,
    /// The checksums that it gives, by their names in small letters.
    sums: Vec<(String, String)>,
}
/// The texts between the tags of this name, which have no attributes.
fn all<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let (from, to) = (format!("<{name}>"), format!("</{name}>"));
    let (mut left, mut o) = (xml, vec![]);
    while let Some(i) = left.find(&from) {
        let rest = &left[i + from.len()..];
        let Some(j) = rest.find(&to) else { break };
        o.push(&rest[..j]);
        left = &rest[j + to.len()..];
    }
    o
}
/// The list that ends an upload.
fn list_of(xml: &str) -> Result<Vec<Named>, No> {
    let broken = || bad("MalformedXML", "The list of parts can't be read.");
    let one = |p: &str| {
        let text = |name: &str| all(p, name).first().map(|t| t.trim().replace("&quot;", "\"").replace("&#34;", "\""));
        let sums = ["CRC32", "CRC32C", "CRC64NVME", "SHA1", "SHA256"].iter().filter_map(|s| Some((s.to_ascii_lowercase(), text(&format!("Checksum{s}"))?)));
        Some(Named { n: text("PartNumber")?.parse().ok()?, etag: bare(&text("ETag")?).to_ascii_lowercase(), sums: sums.collect() })
    };
    let list: Vec<Named> = all(xml, "Part").into_iter().map(one).collect::<Option<_>>().ok_or_else(broken)?;
    if list.is_empty() || list.len() > MOST_PARTS {
        return Err(broken());
    }
    if list.windows(2).any(|w| w[0].n >= w[1].n) {
        return Err(bad("InvalidPartOrder", "The parts have to be in the order of their numbers."));
    }
    Ok(list)
}
/// The ETag of a file of these parts: the MD5 of their MD5s, and how many they are.
fn etag_of(list: &[Named]) -> Option<String> {
    let mut all = vec![0; list.len() * 16];
    for (p, o) in list.iter().zip(all.chunks_mut(16)) {
        if p.etag.len() != 32 || unhex(p.etag.as_bytes(), o).is_err() {
            return None;
        }
    }
    Some(format!("{}-{}", hex(&md5(&all)), list.len()))
}
/// The parts that the list names, if they are there as it says.
fn chosen<'a>(list: &[Named], parts: &'a [Part]) -> Result<Vec<&'a Part>, No> {
    let by: HashMap<i32, &Part> = parts.iter().map(|p| (p.n, p)).collect();
    let mut o = Vec::with_capacity(list.len());
    for l in list {
        let same = |p: &&&Part| p.etag == l.etag && l.sums.iter().all(|s| p.sums.iter().all(|x| x.0 != s.0 || x.1 == s.1));
        o.push(*by.get(&l.n).filter(same).ok_or_else(|| bad("InvalidPart", format!("Part {} is not there, or its ETag or checksum is another one.", l.n)))?);
    }
    if let Some(p) = o[..o.len() - 1].iter().find(|p| p.size < LEAST) {
        return Err(bad("EntityTooSmall", format!("Part {} has {} bytes. Each part but the last has to have 5 MB.", p.n, p.size)));
    }
    Ok(o)
}
/// The card of the file that these parts make, if it is what the request says of it.
fn made(c: &Call, up: &Upload, parts: &[&Part], etag: String) -> Result<Card, No> {
    let mut card = Card { size: parts.iter().map(|p| p.size).sum(), etag, at: now_ms(), pieces: parts.iter().flat_map(|p| p.pieces.clone()).collect(), ..up.card.clone() };
    if c.r.header("x-amz-mp-object-size").is_some_and(|n| n.parse() != Ok(card.size)) {
        return Err(bad("InvalidRequest", format!("The parts have {} bytes together, not what x-amz-mp-object-size says.", card.size)));
    }
    if let Some((name, full)) = &up.sum {
        let sums: Vec<_> = parts.iter().map(|p| (p.sums.iter().find(|s| s.0 == *name).map(|s| &s.1[..]), p.size)).collect();
        if let Some(sum) = whole(name, *full, &sums) {
            let said = c.r.header(&format!("x-amz-checksum-{name}"));
            if said.is_some_and(|s| s != sum && Some(s) != sum.split_once('-').map(|x| x.0)) {
                return Err(bad("BadDigest", "The checksum of the whole file is another one."));
            }
            card.sums = vec![(name.clone(), sum)];
        }
    }
    Ok(card)
}
/// Writes the card if the key's old file is as the request wants it.
fn stored(c: &mut Call, card: &Card) -> Result<(), No> {
    let ok = match (c.r.header("if-match"), c.r.header("if-none-match")) {
        (_, Some("*")) => c.files.put_new(card)?,
        (_, Some(_)) => return Err(invalid("If-None-Match can only be a star here.")),
        (Some("*"), _) => match c.files.card(&c.bucket, &c.key)? {
            Some(old) => c.files.put_if(card, &doc(|o| o.str("e", &old.etag)))?,
            None => return Err(no_key()),
        },
        (Some(e), _) => c.files.put_if(card, &doc(|o| o.str("e", bare(e))))?,
        _ => c.files.put(card).map(|_| true)?,
    };
    if ok { Ok(()) } else { Err(no("412 Precondition Failed", "PreconditionFailed", "The file of this key is not as the request wants it.")) }
}
/// POST ?uploadId
pub fn finish(c: &mut Call) -> Result<Answer, No> {
    let id = id_of(c)?;
    let list = list_of(&body(c)?)?;
    let etag = etag_of(&list).ok_or_else(|| bad("InvalidPart", "The ETag of a part can't be read."))?;
    let _alone = hold(&id, true);
    let now = c.files.card(&c.bucket, &c.key)?.filter(|n| n.etag == etag);
    let Some(up) = c.files.upload(&c.bucket, &c.key, &id)? else {
        // whoever didn't get the answer asks again
        return now.map(|card| finished(c, &card)).ok_or_else(no_upload);
    };
    let parts = c.files.parts(&id, 0, MOST_PARTS)?;
    let mine = chosen(&list, &parts);
    if let Some(card) = now {
        // Did a crash leave the documents of an upload whose file is there already? Then some may have gone, too.
        let named: HashSet<Id> = card.pieces.iter().map(|p| p.id).collect();
        if mine.as_ref().map_or(true, |m| m.iter().flat_map(|p| &p.pieces).any(|p| named.contains(&p.id))) {
            c.files.end_upload(&c.bucket, &c.key, &id, &parts)?;
            return Ok(finished(c, &card));
        }
    }
    let mine = mine?;
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    if !c.files.has_all(&mine) {
        return Err(bad("InvalidPart", "The content of a part is not here any more."));
    }
    let card = made(c, &up, &mine, etag)?;
    stored(c, &card)?;
    // The file is there. If this can't be done now, it is when the upload is given up.
    let _ = c.files.end_upload(&c.bucket, &c.key, &id, &parts);
    Ok(finished(c, &card))
}
fn finished(c: &Call, card: &Card) -> Answer {
    let mut o = String::new();
    put(&mut o, "Location", &format!("http://{}/{}/{}", c.r.header("host").unwrap_or(""), escape(c.bucket.as_bytes(), true), escape(c.key.as_bytes(), false)));
    put(&mut o, "Bucket", &c.bucket);
    put(&mut o, "Key", &c.key);
    put(&mut o, "ETag", &format!("\"{}\"", card.etag));
    for (k, v) in &card.sums {
        put(&mut o, &format!("Checksum{}", k.to_ascii_uppercase()), v);
        put(&mut o, "ChecksumType", type_of(!v.contains('-')));
    }
    page("CompleteMultipartUploadResult", &o)
}
/// The body of a request that is no file.
fn body(c: &mut Call) -> Result<String, No> {
    let mut b = vec![];
    let mut from = Incoming::new(c.v, c.r, &c.signed)?;
    (&mut from).take(LIST as u64 + 1).read_to_end(&mut b)?;
    if b.len() > LIST {
        return Err(bad("MaxMessageLengthExceeded", "The list of parts is too long."));
    }
    from.check()?;
    c.v.stay(!c.r.closes);
    String::from_utf8(b).map_err(|_| bad("MalformedXML", "The list of parts is not UTF-8."))
}
/// DELETE ?uploadId
pub fn abort(c: &mut Call) -> Result<Answer, No> {
    let id = id_of(c)?;
    if !c.files.abort_upload(&c.bucket, &c.key, &id)? {
        return Err(no_upload());
    }
    Ok(plain("204 No Content", String::new()))
}

// ---- lists ----

fn time(ms: i64) -> String {
    iso(ms, "Z").unwrap_or_default()
}
/// Who has begun an upload, and whose it is: programs only want it to be there.
fn put_owner(o: &mut String) {
    for who in ["Initiator", "Owner"] {
        o.push_str(&format!("<{who}><ID>kalkidb</ID><DisplayName>kalkidb</DisplayName></{who}>"));
    }
    put(o, "StorageClass", "STANDARD");
}
fn put_sum(o: &mut String, up: &Upload) {
    if let Some((name, full)) = &up.sum {
        put(o, "ChecksumAlgorithm", &name.to_ascii_uppercase());
        put(o, "ChecksumType", type_of(*full));
    }
}
/// GET ?uploadId: the parts so far
pub fn parts(c: &mut Call) -> Result<Answer, No> {
    let (id, most) = (id_of(c)?, page_size(c, "max-parts")?);
    let after = c.q.get("part-number-marker").filter(|n| !n.is_empty()).unwrap_or("0");
    let after: i32 = after.parse().ok().filter(|n| *n >= 0).ok_or_else(|| invalid("part-number-marker has to be a number."))?;
    let up = c.files.upload(&c.bucket, &c.key, &id)?.ok_or_else(no_upload)?;
    let mut all = if most == 0 { vec![] } else { c.files.parts(&id, after, most + 1)? };
    let more = all.len() > most;
    all.truncate(most);
    let mut o = String::new();
    put(&mut o, "Bucket", &c.bucket);
    put(&mut o, "Key", &c.key);
    put(&mut o, "UploadId", &hex(&id));
    put_owner(&mut o);
    put_sum(&mut o, &up);
    put(&mut o, "PartNumberMarker", &after.to_string());
    if let Some(p) = all.last() {
        put(&mut o, "NextPartNumberMarker", &p.n.to_string());
    }
    put(&mut o, "MaxParts", &most.to_string());
    put(&mut o, "IsTruncated", &more.to_string());
    for p in &all {
        o.push_str("<Part>");
        put(&mut o, "PartNumber", &p.n.to_string());
        put(&mut o, "LastModified", &time(p.at));
        put(&mut o, "ETag", &format!("\"{}\"", p.etag));
        put(&mut o, "Size", &p.size.to_string());
        p.sums.iter().for_each(|(k, v)| put(&mut o, &format!("Checksum{}", k.to_ascii_uppercase()), v));
        o.push_str("</Part>");
    }
    Ok(page("ListPartsResult", &o))
}
/// The first text behind all that begin with this one. None: there is none.
fn behind(s: &str) -> Option<String> {
    let mut s = s.to_string();
    while let Some(c) = s.pop() {
        let next = if c == '\u{D7FF}' { Some('\u{E000}') } else { char::from_u32(c as u32 + 1) };
        if let Some(c) = next {
            s.push(c);
            return Some(s);
        }
    }
    None
}
/// A page of a list: uploads, and the beginnings that several keys have in common.
#[derive(Default)]
struct Found {
    uploads: Vec<Upload>,
    groups: Vec<String>,
    /// The last entry, if more follow: its key, and the upload if it is one.
    next: Option<(String, String)>,
}
fn find(c: &mut Call, prefix: &str, delimiter: &str, most: usize) -> Result<Found, No> {
    let after = c.q.get("key-marker").unwrap_or("").to_string();
    let mut id = [0; 12];
    let marked = c.q.get("upload-id-marker").filter(|i| !i.is_empty() && !after.is_empty());
    if marked.is_some_and(|i| i.len() != 24 || unhex(i.as_bytes(), &mut id).is_err()) {
        return Err(invalid("upload-id-marker is not the id of an upload."));
    }
    let group = |k: &str| k[prefix.len()..].find(delimiter).filter(|_| !delimiter.is_empty()).map(|i| k[..prefix.len() + i + delimiter.len()].to_string());
    let mut from = if after.is_empty() || &after[..] < prefix {
        Some(From::Key(prefix.into()))
    } else if after.starts_with(prefix) && group(&after).is_some_and(|g| g == after) {
        behind(&after).map(From::Key) // the last page ended with this group
    } else if marked.is_some() {
        Some(From::Upload(after, id))
    } else {
        Some(From::Behind(after))
    };
    let (mut found, mut last) = (Found::default(), None);
    while let Some(at) = from.take().filter(|_| most > 0) {
        let want = most + 1 - found.uploads.len() - found.groups.len();
        let batch = c.files.uploads(&c.bucket, &at, want)?;
        let whole = batch.len() == want;
        for u in batch {
            let key = u.card.key.clone();
            if !key.starts_with(prefix) {
                return Ok(found);
            }
            if found.uploads.len() + found.groups.len() == most {
                found.next = last;
                return Ok(found);
            }
            if let Some(g) = group(&key) {
                from = behind(&g).map(From::Key);
                last = Some((g.clone(), String::new()));
                found.groups.push(g);
                break; // (over all that are in it)
            }
            last = Some((key.clone(), hex(&u.id)));
            from = Some(From::Upload(key, u.id)).filter(|_| whole);
            found.uploads.push(u);
        }
    }
    Ok(found)
}
/// GET /bucket?uploads
pub fn list(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let most = page_size(c, "max-uploads")?;
    let word = |c: &Call, k: &str| c.q.get(k).unwrap_or("").to_string();
    let (prefix, delimiter) = (word(c, "prefix"), word(c, "delimiter"));
    let encoded = match c.q.get("encoding-type") {
        None | Some("") => false,
        Some("url") => true,
        _ => return Err(invalid("encoding-type can only be url.")),
    };
    let found = find(c, &prefix, &delimiter, most)?;
    let name = |s: &str| if encoded { escape(s.as_bytes(), false) } else { s.to_string() };
    let mut o = String::new();
    put(&mut o, "Bucket", &c.bucket);
    put(&mut o, "KeyMarker", &name(&word(c, "key-marker")));
    put(&mut o, "UploadIdMarker", &word(c, "upload-id-marker"));
    if let Some((key, id)) = &found.next {
        put(&mut o, "NextKeyMarker", &name(key));
        put(&mut o, "NextUploadIdMarker", id);
    }
    put(&mut o, "Prefix", &name(&prefix));
    if !delimiter.is_empty() {
        put(&mut o, "Delimiter", &name(&delimiter));
    }
    if encoded {
        put(&mut o, "EncodingType", "url");
    }
    put(&mut o, "MaxUploads", &most.to_string());
    put(&mut o, "IsTruncated", &found.next.is_some().to_string());
    for u in &found.uploads {
        o.push_str("<Upload>");
        put(&mut o, "Key", &name(&u.card.key));
        put(&mut o, "UploadId", &hex(&u.id));
        put_owner(&mut o);
        put(&mut o, "Initiated", &time(u.card.at));
        put_sum(&mut o, u);
        o.push_str("</Upload>");
    }
    for g in &found.groups {
        o.push_str("<CommonPrefixes>");
        put(&mut o, "Prefix", &name(g));
        o.push_str("</CommonPrefixes>");
    }
    Ok(page("ListMultipartUploadsResult", &o))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn part(n: i32, size: u64) -> Part {
        Part { n, size, etag: hex(&[n as u8; 16]), ..Part::default() }
    }
    fn named(n: i32) -> Named {
        Named { n, etag: hex(&[n as u8; 16]), sums: vec![] }
    }
    #[test]
    fn lists_are_read() {
        let xml = |inside: &str| format!("<CompleteMultipartUpload xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{inside}</CompleteMultipartUpload>");
        let one = |n: i32, e: &str| format!("<Part>\n<ETag>{e}</ETag><ChecksumCRC32>AA==</ChecksumCRC32><PartNumber> {n} </PartNumber></Part>");
        let l = list_of(&xml(&(one(1, "&quot;AB&quot;") + &one(3, "\"cd\"") + &one(4, "&#34;ef&#34;")))).unwrap();
        assert_eq!(l.iter().map(|p| (p.n, &p.etag[..])).collect::<Vec<_>>(), [(1, "ab"), (3, "cd"), (4, "ef")]);
        assert_eq!(l[0].sums, [("crc32".to_string(), "AA==".to_string())]);
        let code = |x: &str| list_of(&xml(x)).unwrap_err().code;
        assert_eq!(code(""), "MalformedXML");
        assert_eq!(code("<Part><PartNumber>1</PartNumber></Part>"), "MalformedXML");
        assert_eq!(code("<Part><Part><PartNumber>1"), "MalformedXML");
        assert_eq!(code(&(one(2, "a") + &one(2, "a"))), "InvalidPartOrder");
    }
    #[test]
    fn parts_are_compared() {
        let all = [part(1, LEAST), part(2, 5), part(3, 1)];
        let code = |l: &[Named]| chosen(l, &all).unwrap_err().code;
        assert_eq!(chosen(&[named(1), named(3)], &all).unwrap(), [&all[0], &all[2]]);
        assert_eq!(code(&[named(1), named(2), named(3)]), "EntityTooSmall");
        assert_eq!(code(&[named(4)]), "InvalidPart");
        assert_eq!(code(&[Named { n: 1, ..named(2) }]), "InvalidPart");
        assert_eq!(etag_of(&[Named { n: 1, etag: "é".into(), sums: vec![] }]), None);
    }
    #[test]
    fn ranges_and_ends() {
        assert_eq!(range(None, 9).unwrap(), (0, 9));
        assert_eq!(range(Some("bytes=2-8"), 9).unwrap(), (2, 9));
        assert_eq!(range(Some("bytes=2-9"), 9).unwrap_err().code, "InvalidRange");
        assert!(["bytes=2-", "bytes=-2", "2-3", "bytes=3-2"].iter().all(|r| range(Some(r), 9).unwrap_err().code == "InvalidArgument"));
        assert_eq!(behind("a/").as_deref(), Some("a0"));
        assert_eq!(behind("a\u{10FFFF}").as_deref(), Some("b"));
        assert_eq!(behind("\u{10FFFF}"), None);
    }
}

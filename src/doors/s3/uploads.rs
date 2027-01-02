//! Uploads in parts: a large file comes as up to 10,000 requests, in any order and several at a time, and one more makes the file.
use super::copy::{copied, not_there, source};
use super::dates::{from_http, iso};
use super::lifecycle::expiration;
use super::no::{No, invalid, no, no_bucket};
use super::objects::{MOST, card_of, replace, store};
use super::sign::escape;
use super::sums::{Kind, Sums};
use super::whole::{known, whole};
use super::xml::{all, body, fits, malformed, page, put, text};
use super::{Call, host, plain, versions};
use crate::base::base64::unbase64;
use crate::base::clock::dated;
use crate::base::err::NO_MATCHING_DOCUMENT;
use crate::base::hash::{hex, md5};
use crate::doors::files::Card;
use crate::doors::files::room::What;
use crate::doors::files::uploads::{From, MOST_PARTS, Part, Upload, hold};
use crate::doors::web_server::Answer;
use crate::storage::blobs::Id;
use crate::types::convert_bin::unhex;
use std::collections::{HashMap, HashSet};

/// Each part but the last has to have so much.
const LEAST: u64 = 5 << 20;
/// So many entries a page of a list has at the most.
const PAGE: usize = 1000;

fn no_upload() -> No {
    no("404 Not Found", "NoSuchUpload", "There is no such upload. It may have ended, or been given up.")
}
fn bad(code: &'static str, why: impl Into<String>) -> No {
    no("400 Bad Request", code, why)
}
/// The key of the request, which whoever sent it knows. One with a character that XML can't have is left out: many programs could not read the
/// answer then, though all went well.
fn put_key(o: &mut String, key: &str) {
    if key.chars().all(fits) {
        put(o, "Key", key);
    }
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
    let id = c.files.begin_upload(&card_of(c)?, sum, &c.signed.key.id)?;
    let mut o = String::new();
    put(&mut o, "Bucket", &c.bucket);
    put_key(&mut o, &c.key);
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
    let s = store(c, Some((&id, n)))?;
    let part = Part { n, size: s.piece.as_ref().map_or(0, |p| p.len), etag: hex(&s.md5), sums: s.sums, at: dated(), pieces: s.piece.into_iter().collect() };
    if !c.files.put_part(&c.bucket, &c.key, &id, &part)? {
        return Err(no_upload());
    }
    let mut more = format!("ETag: \"{}\"\r\n", part.etag);
    part.sums.iter().for_each(|(k, v)| more.push_str(&format!("x-amz-checksum-{k}: {v}\r\n")));
    Ok(plain("200 OK", more))
}

// ---- parts from other files ----

/// An ETag without its quotes.
fn bare(e: &str) -> &str {
    e.strip_prefix('"').and_then(|e| e.strip_suffix('"')).unwrap_or(e)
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
    let up = c.files.upload(&c.bucket, &c.key, &id)?.ok_or_else(no_upload)?;
    // (nobody sends the checksum of such a part, so it is reckoned: the whole file gets none if a part has none)
    let kind = up.sum.as_ref().and_then(|s| Kind::named(&s.0));
    let mut last = None;
    let (pieces, sum, sums, size, more) = loop {
        let card = source(c)?;
        let (a, b) = range(c.r.header("x-amz-copy-source-range"), card.size)?;
        if b - a > MOST {
            return Err(bad("EntityTooLarge", "A part can have 5 GB."));
        }
        let _room = c.files.coming(&c.bucket, What::Part(&id, n), b - a)?;
        let mut sums = kind.map(Sums::of_own);
        let mut add = |b: &[u8]| sums.iter_mut().for_each(|s| s.add(b));
        let sees: Option<&mut dyn FnMut(&[u8])> = if kind.is_some() { Some(&mut add) } else { None };
        // (a part of what an older version has moved can't be compared with anything, unless it is asked for like this)
        let sure = if b - a < card.size { c.files.proven(&card) } else { Ok(card.clone()) };
        match sure.and_then(|card| c.files.copy_content(&card, a, b, sees)) {
            // (it has been replaced meanwhile: then there is a new card)
            Err(e) if e.code == NO_MATCHING_DOCUMENT => {
                if last.as_ref() == Some(&card) {
                    return Err(not_there());
                }
                last = Some(card);
            }
            r => {
                let (pieces, sum) = r?;
                break (pieces, sum, sums.map(Sums::done).unwrap_or_default(), b - a, copied(c, &card));
            }
        }
    };
    let part = Part { n, size, etag: hex(&sum), at: dated(), pieces, sums };
    if !c.files.put_part(&c.bucket, &c.key, &id, &part)? {
        return Err(no_upload());
    }
    c.v.stay(!c.r.closes);
    let mut o = String::new();
    put(&mut o, "LastModified", &iso(part.at));
    put(&mut o, "ETag", &format!("\"{}\"", part.etag));
    part.sums.iter().for_each(|(k, v)| put(&mut o, &format!("Checksum{}", k.to_ascii_uppercase()), v));
    let mut a = page("CopyPartResult", &o);
    a.more = more;
    Ok(a)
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
/// The list that ends an upload.
fn list_of(xml: &str) -> Result<Vec<Named>, No> {
    let one = |p: &str| {
        let text = |name: &str| text(p, name).map(|t| t.trim().to_string());
        let sums = ["CRC32", "CRC32C", "CRC64NVME", "SHA1", "SHA256"].iter().filter_map(|s| Some((s.to_ascii_lowercase(), text(&format!("Checksum{s}"))?)));
        Some(Named { n: text("PartNumber")?.parse().ok()?, etag: bare(&text("ETag")?).to_ascii_lowercase(), sums: sums.collect() })
    };
    let list: Vec<Named> = all(xml, "Part").into_iter().map(one).collect::<Option<_>>().ok_or_else(malformed)?;
    if list.is_empty() || list.len() > MOST_PARTS {
        return Err(malformed());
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
    let mut card = Card { size: parts.iter().map(|p| p.size).sum(), etag, at: dated(), pieces: parts.iter().flat_map(|p| p.pieces.clone()).collect(), ..up.card.clone() };
    if c.r.header("x-amz-mp-object-size").is_some_and(|n| n.parse() != Ok(card.size)) {
        return Err(bad("InvalidRequest", format!("The parts have {} bytes together, not what x-amz-mp-object-size says.", card.size)));
    }
    let of_other = |h: &str| h.strip_prefix("x-amz-checksum-").is_some_and(|k| k != "type" && k != "algorithm" && up.sum.as_ref().is_none_or(|s| s.0 != k));
    if let Some((h, _)) = c.r.headers.iter().find(|h| of_other(&h.0)) {
        return Err(bad("InvalidRequest", format!("The upload was not begun with the checksum in {h}, so it can't be compared.")));
    }
    if let Some((name, full)) = &up.sum {
        if c.r.header("x-amz-checksum-type").is_some_and(|t| !t.eq_ignore_ascii_case(type_of(*full))) {
            return Err(bad("InvalidRequest", "The upload was begun with another type of checksum."));
        }
        let sums: Vec<_> = parts.iter().map(|p| (p.sums.iter().find(|s| s.0 == *name).map(|s| &s.1[..]), p.size)).collect();
        if let Some(sum) = whole(name, *full, &sums) {
            let said = c.r.header(&format!("x-amz-checksum-{name}"));
            if said.is_some_and(|s| s != sum && Some(s) != sum.split_once('-').map(|x| x.0)) {
                return Err(bad("BadDigest", "The checksum of the whole file is another one."));
            }
            card.sums = vec![(name.clone(), sum)];
            // (an empty part has no piece, and then they can't be told apart)
            if card.pieces.len() == parts.len() {
                card.part_sums = sums.iter().filter_map(|s| unbase64(s.0?)).flatten().collect();
            }
        } else if c.r.header(&format!("x-amz-checksum-{name}")).is_some() {
            return Err(bad("InvalidRequest", "The checksum of the whole file can't be compared, as a part came without one."));
        }
    }
    Ok(card)
}
/// POST ?uploadId
pub fn finish(c: &mut Call) -> Result<Answer, No> {
    let id = id_of(c)?;
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let list = list_of(&body(c)?)?;
    let etag = etag_of(&list).ok_or_else(|| bad("InvalidPart", "The ETag of a part can't be read."))?;
    let _alone = hold(&id, true);
    let now = c.files.card(&c.bucket, &c.key)?.filter(|n| n.etag == etag);
    let Some(up) = c.files.upload(&c.bucket, &c.key, &id)? else {
        // whoever didn't get the answer asks again
        let card = now.ok_or_else(no_upload)?;
        c.files.confirm()?;
        return Ok(finished(c, &card));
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
    // The same, but the file has been replaced since, and is an old version now: it must not be made of the same parts once more.
    let all: Vec<_> = parts.iter().flat_map(|p| p.pieces.clone()).collect();
    if let Some(card) = c.files.version_of(&c.bucket, &c.key, &all)? {
        c.files.end_upload(&c.bucket, &c.key, &id, &parts)?;
        return Ok(finished(c, &card));
    }
    let mine = mine?;
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    if !c.files.has_all(&mine) {
        return Err(bad("InvalidPart", "The content of a part is not here any more."));
    }
    let card = made(c, &up, &mine, etag)?;
    replace(c, &card)?;
    // The file is there. If this can't be done now, it is when the upload is given up.
    let version = versions::made(&c.files);
    let _ = c.files.end_upload(&c.bucket, &c.key, &id, &parts);
    let mut a = finished(c, &card);
    a.more.push_str(&version);
    Ok(a)
}
fn finished(c: &mut Call, card: &Card) -> Answer {
    let mut o = String::new();
    put(&mut o, "Location", &host::address(c));
    put(&mut o, "Bucket", &c.bucket);
    put_key(&mut o, &c.key);
    put(&mut o, "ETag", &format!("\"{}\"", card.etag));
    for (k, v) in &card.sums {
        put(&mut o, &format!("Checksum{}", k.to_ascii_uppercase()), v);
        put(&mut o, "ChecksumType", type_of(!v.contains('-')));
    }
    let mut a = page("CompleteMultipartUploadResult", &o);
    a.more = expiration(&mut c.files, card);
    if card.order > 0 {
        a.more.push_str(&format!("x-amz-version-id: {}\r\n", card.version_id()));
    }
    a
}
/// DELETE ?uploadId
pub fn abort(c: &mut Call) -> Result<Answer, No> {
    let id = id_of(c)?;
    if let Some(t) = c.r.header("x-amz-if-match-initiated-time") {
        let at = from_http(t).ok_or_else(|| invalid("The time in x-amz-if-match-initiated-time can't be read."))?;
        let up = c.files.upload(&c.bucket, &c.key, &id)?.ok_or_else(no_upload)?;
        if up.card.at.div_euclid(1000) != at / 1000 {
            return Err(no("412 Precondition Failed", "PreconditionFailed", "The upload was begun at another time."));
        }
    }
    if !c.files.abort_upload(&c.bucket, &c.key, &id)? {
        return Err(no_upload());
    }
    Ok(plain("204 No Content", String::new()))
}

// ---- lists ----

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
    put_key(&mut o, &c.key);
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
        put(&mut o, "LastModified", &iso(p.at));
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
        put(&mut o, "Initiated", &iso(u.card.at));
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

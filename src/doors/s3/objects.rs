//! Storing, reading and deleting a file.
use super::incoming::Incoming;
use super::no::{No, no, no_bucket, no_key, not_here};
use super::{Call, dates, plain};
use crate::base::clock::now_ms;
use crate::base::hash::{Md5, hex};
use crate::doors::files::{Card, Piece};
use crate::doors::web_server::{Answer, Method};
use std::io::Read;

/// The largest file that comes in one request. A larger one comes in parts.
pub const MOST: u64 = 5 << 30;
/// Headers that are kept and go back as they came.
const KEPT: [&str; 5] = ["cache-control", "content-disposition", "content-encoding", "content-language", "expires"];
/// A file is read from its sender in parts of this size.
const PART: usize = 256 << 10;

/// Content that has been stored, for a card or a part of an upload.
pub struct Stored {
    pub piece: Option<Piece>,
    pub md5: [u8; 16],
    pub sums: Vec<(String, String)>,
}
/// Takes the body of the request into the blob store.
pub fn store(c: &mut Call) -> Result<Stored, No> {
    if Incoming::len(c.r).is_some_and(|n| n > MOST) {
        return Err(no("400 Bad Request", "EntityTooLarge", "One request can have 5 GB. Send larger files in parts."));
    }
    let blobs = c.files.blobs().clone();
    let (mut blob, mut md5, mut b) = (blobs.begin(), Md5::new(), vec![0; PART]);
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
    Card {
        bucket: c.bucket.clone(),
        key: c.key.clone(),
        kind: c.r.header("content-type").filter(|t| !t.is_empty()).unwrap_or("binary/octet-stream").into(),
        // (what S3's own pieces are called is no property of the file)
        headers: KEPT.iter().filter_map(|h| Some((h.to_string(), c.r.header(h)?.to_string()))).filter(|h| h.1 != "aws-chunked").collect(),
        meta: c.r.headers.iter().filter_map(|(k, v)| Some((k.strip_prefix("x-amz-meta-")?.to_string(), v.clone()))).collect(),
        at: now_ms(),
        ..Card::default()
    }
}
/// PUT /bucket/key
pub fn put(c: &mut Call) -> Result<Answer, No> {
    c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let mut card = card_of(c);
    let s = store(c)?;
    (card.etag, card.sums) = (hex(&s.md5), s.sums);
    card.size = s.piece.as_ref().map_or(0, |p| p.len);
    card.pieces = s.piece.into_iter().collect();
    if let Err(e) = c.files.put(&card) {
        // (the card may be there all the same, if only the other members didn't confirm it: then its content has to stay)
        return Err(e.into());
    }
    Ok(plain("200 OK", format!("ETag: \"{}\"\r\n", card.etag)))
}
/// The headers that say what a file is.
pub fn about(card: &Card) -> String {
    let mut o = format!("Content-Type: {}\r\nETag: \"{}\"\r\nLast-Modified: {}\r\nAccept-Ranges: bytes\r\n", card.kind, card.etag, dates::http(card.at));
    card.headers.iter().for_each(|(k, v)| o.push_str(&format!("{k}: {v}\r\n")));
    card.meta.iter().for_each(|(k, v)| o.push_str(&format!("x-amz-meta-{k}: {v}\r\n")));
    o
}
/// GET and HEAD /bucket/key
pub fn get(c: &mut Call) -> Result<Answer, No> {
    for _ in 0..5 {
        let Some(card) = c.files.card(&c.bucket, &c.key)? else {
            c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
            return Err(no_key());
        };
        // (without its content if it has been replaced meanwhile: then there is a new card)
        let Some(from) = c.files.read(&card, 0, card.size) else { continue };
        c.v.stream(card.size, if c.r.method == Method::Head { Box::new(std::io::empty()) } else { from });
        c.v.stay(!c.r.closes);
        return Ok(plain("200 OK", about(&card)));
    }
    Err(no("500 Internal Server Error", "InternalError", "The content of this file is not here."))
}
/// DELETE /bucket/key. One that is not there is deleted already.
pub fn remove(c: &mut Call) -> Result<Answer, No> {
    if c.files.remove(&c.bucket, &c.key)?.is_none() {
        c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    }
    Ok(plain("204 No Content", String::new()))
}
/// POST /bucket?delete
pub fn remove_many(_c: &mut Call) -> Result<Answer, No> {
    // piece 09
    Err(not_here("deleting many files at once"))
}

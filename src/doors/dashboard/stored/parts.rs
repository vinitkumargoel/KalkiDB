//! Large files come in parts, so that a line that breaks costs one part and not all of them. They are uploads as those of S3
//! (doors/files/uploads.rs): what is never ended is given up after some days, and other members of a replica set know them too.
use super::who::May;
use super::content::{blob, is_key, kind_of, still_may};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::{Md5, hex};
use crate::commands::cmd::{Server, Session};
use crate::doors::files::room::What;
use crate::doors::files::uploads::{MOST_PARTS, Part, hold};
use crate::doors::files::{Card, Files, Piece};
use crate::doors::s3::allow::Act;
use crate::doors::web_server::{Request, Visit};
use crate::storage::blobs::Id;
use crate::types::bson::*;
use crate::types::convert_bin::unhex;
use std::collections::HashSet;
use std::sync::Arc;

fn gone<T>() -> Res<T> {
    bad("This upload has ended, or was given up.")
}
fn id_of(s: &str) -> Res<Id> {
    let mut id = [0; 12];
    if s.len() == 24 && unhex(s.as_bytes(), &mut id).is_ok() { Ok(id) } else { bad("This is no upload.") }
}
pub(super) fn manage(files: &mut Files, may: &May, what: &str, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (bucket, key) = (text("bucket"), text("key"));
    may.need(
        match what {
            "parts" => Act::ListMultipartUploadParts,
            "giveUp" => Act::AbortMultipartUpload,
            _ => Act::PutObject,
        },
        bucket,
        key,
    )?;
    if what == "begin" {
        if files.bucket(bucket)?.is_none() {
            return bad("This bucket is not there any more.");
        }
        if !is_key(key) {
            return bad("A file's name is UTF-8, with at most 1024 bytes and no NUL.");
        }
        let card = Card { bucket: bucket.into(), key: key.into(), kind: kind_of(text("type")).into(), at: now_ms(), ..Card::default() };
        o.str("id", &hex(&files.begin_upload(&card, None, "dashboard")?));
        return Ok(());
    }
    let id = id_of(text("id"))?;
    match what {
        // what has come already, for one who goes on. No list: there is no such upload any more
        "parts" => {
            if files.upload(bucket, key, &id)?.is_some() {
                let one = |p: Part| {
                    V::own(
                        DOC,
                        doc(|o| {
                            o.i32("n", p.n);
                            o.i64("size", p.size as i64);
                        }),
                    )
                };
                o.raw(ARRAY, b"parts", &V::array(files.parts(&id, 0, MOST_PARTS)?.into_iter().map(one)).b);
            }
            Ok(())
        }
        "end" => end(files, bucket, key, &id, opt_int(body, "size", -1)),
        _ => files.abort_upload(bucket, key, &id).map(|_| ()),
    }
}
/// POST /file?bucket=..&key=..&upload=..&part=1
pub(super) fn take(v: &mut Visit, r: &Request, srv: &Arc<Server>, sess: &mut Session, bucket: &str, key: &str, id: &str, n: &str) -> Res<()> {
    let (mut files, id) = (Files::new(srv), id_of(id)?);
    let Some(n) = n.parse::<i32>().ok().filter(|n| (1..=MOST_PARTS as i32).contains(n)) else { return bad("A part has a number from 1 to 10000.") };
    if files.upload(bucket, key, &id)?.is_none() {
        return gone();
    }
    let room = files.coming(bucket, What::Part(&id, n), r.len as u64)?;
    let (pieces, md5) = blob(v, r, &files)?;
    drop(room);
    still_may(srv, sess, bucket, key, &files, &pieces)?;
    let part = Part { n, size: pieces.iter().map(|p| p.len).sum(), etag: hex(&md5), sums: vec![], at: now_ms(), pieces };
    if files.put_part(bucket, key, &id, &part)? { Ok(()) } else { gone() }
}
/// The ETag of a file that came in these parts, as S3 makes it.
fn etag_of(parts: &[Part]) -> Option<String> {
    let mut all = Md5::new();
    for p in parts {
        let mut b = [0; 16];
        unhex(p.etag.as_bytes(), &mut b).ok().filter(|_| p.etag.len() == 32)?;
        all.add(&b);
    }
    Some(format!("{}-{}", hex(&all.done()), parts.len()))
}
/// Makes the file of its parts, which have to be all there and have this size together.
fn end(files: &mut Files, bucket: &str, key: &str, id: &Id, size: i64) -> Res<()> {
    let _alone = hold(id, true);
    let now = files.card(bucket, key)?;
    let Some(up) = files.upload(bucket, key, id)? else {
        // (whoever didn't get the answer asks again)
        return if now.is_some_and(|c| c.parts().is_some() && c.size as i64 == size) { Ok(()) } else { gone() };
    };
    let parts = files.parts(id, 0, MOST_PARTS)?;
    // did a crash leave the documents of an upload whose file is there already?
    let named: HashSet<Id> = now.iter().flat_map(|c| &c.pieces).map(|p| p.id).collect();
    let all: Vec<Piece> = parts.iter().flat_map(|p| p.pieces.clone()).collect();
    // (or it has been replaced since, and is an older version)
    if all.iter().any(|p| named.contains(&p.id)) || files.version_of(bucket, key, &all)?.is_some() {
        return files.end_upload(bucket, key, id, &parts);
    }
    let whole = parts.iter().zip(1..).all(|(p, n)| p.n == n) && parts.iter().map(|p| p.size as i64).sum::<i64>() == size;
    let Some(etag) = etag_of(&parts).filter(|_| whole && !parts.is_empty()) else { return bad("Some parts of this file have not come.") };
    if !files.has_all(&parts.iter().collect::<Vec<_>>()) {
        return bad("The content of a part is not here any more. Upload the file once more.");
    }
    files.put(&Card { size: size as u64, etag, pieces: all, at: now_ms(), ..up.card })?;
    // The file is there. If this can't be done now, it is when the upload is given up.
    let _ = files.end_upload(bucket, key, id, &parts);
    Ok(())
}

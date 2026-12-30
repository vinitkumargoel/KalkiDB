//! The command filesStatus: how file storage is doing. The dashboard asks it, and scripts may.
use super::numbers::{Counted, counted};
use super::{BUCKETS, Card, DB, OBJECTS, own};
use crate::base::err::*;
use crate::base::sys;
use crate::commands::cmd::{Cx, Server, Session};
use crate::commands::rights::On;
use crate::doors::run;
use crate::doors::s3::traffic;
use crate::doors::web_server::lock;
use crate::replication::files as others;
use crate::storage::blobs::Id;
use crate::types::bson::*;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

/// So many damaged files are named.
const NAMED: usize = 100;
/// So many buckets are shown.
const MOST: i32 = 100_000;

/// {filesStatus: 1}, for whoever may read the database of the cards. It says nothing of what is in a key or a signature.
pub fn command(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    [OBJECTS, BUCKETS].iter().try_for_each(|c| cx.need(On::Ns(DB, c), "find"))?;
    let done = run::as_sender(cx, "filesStatus", |srv, _, o| show(srv, &mut own(srv), o))?;
    o.extend(done);
    Ok(())
}
fn show(srv: &Server, sess: &mut Session, o: &mut Vec<u8>) -> Res<()> {
    let u = srv.db.blobs.usage();
    for (k, n) in [("blobs", u.blobs), ("bytes", u.live), ("volumeBytes", u.used), ("deadBytes", u.dead), ("damaged", u.damaged)] {
        o.i64(k, n as i64);
    }
    if let Some((total, _, free)) = sys::disk(Path::new(&srv.db.dir)) {
        o.doc(
            "disk",
            &doc(|o| {
                o.i64("free", free as i64);
                o.i64("total", total as i64);
            }),
        );
    }
    let all = counted(srv)?;
    if all.is_none() {
        // (just after a start, with very many files: what follows lacks the numbers)
        o.bool("counting", true);
    }
    put_buckets(srv, sess, all.as_deref(), o)?;
    let (n, bytes) = all.as_ref().map_or((0, 0), |a| (a.uploads, a.upload_bytes));
    o.doc(
        "uploads",
        &doc(|o| {
            o.i64("count", n as i64);
            o.i64("bytes", bytes as i64);
        }),
    );
    o.raw(
        ARRAY,
        b"hurt",
        &V::array(hurt(srv, sess)?.iter().map(|(b, k)| {
            V::own(
                DOC,
                doc(|o| {
                    o.str("bucket", b);
                    o.str("key", k);
                }),
            )
        }))
        .b,
    );
    if let Some(n) = others::missing(srv) {
        o.i64("missing", n as i64);
    }
    traffic::put(srv, o);
    Ok(())
}
fn put_buckets(srv: &Server, sess: &mut Session, all: Option<&Counted>, o: &mut Vec<u8>) -> Res<()> {
    let r = super::ask(srv, sess, |o| {
        o.str("find", BUCKETS);
        o.doc("sort", &doc(|o| o.i32("_id", 1)));
        o.doc("projection", &doc(|o| ["at", "most"].iter().for_each(|k| o.i32(k, 1))));
        o.i32("limit", MOST);
        o.i32("batchSize", MOST);
        o.bool("singleBatch", true);
    })?;
    let one = |d: El| {
        let name = opt_str(d.v, "_id").unwrap_or("");
        doc(|o| {
            o.str("name", name);
            get(d.v, b"at").iter().for_each(|e| o.el(e));
            if let Some(all) = all {
                let n = all.buckets.get(name).copied().unwrap_or_default();
                o.i64("files", n.files as i64);
                o.i64("bytes", n.bytes as i64);
                for (k, n) in [("oldFiles", n.old_files), ("oldBytes", n.old_bytes), ("partBytes", n.part_bytes)].iter().filter(|x| x.1 > 0) {
                    o.i64(k, *n as i64);
                }
            }
            get(d.v, b"most").iter().for_each(|e| o.el(e));
        })
    };
    let buckets = get(opt_doc(&r, "cursor"), b"firstBatch");
    o.raw(ARRAY, b"buckets", &V::array(buckets.iter().flat_map(|b| b.items()).map(|d| V::own(DOC, one(d)))).b);
    Ok(())
}
type Names = Vec<(String, String)>;
/// The damaged contents that were looked for last, and the files that they belong to: finding these takes a look at all cards.
static HURT: Mutex<(Vec<Id>, Names)> = Mutex::new((vec![], vec![]));
/// Which files have damaged content, as far as it was found.
fn hurt(srv: &Server, sess: &mut Session) -> Res<Names> {
    let mut ids: Vec<Id> = srv.db.blobs.hurt().iter().map(|h| h.id).collect();
    if ids.is_empty() {
        return Ok(vec![]);
    }
    ids.sort();
    ids.truncate(NAMED);
    if let Some(names) = Some(lock(&HURT)).filter(|h| h.0 == ids).map(|h| h.1.clone()) {
        return Ok(names);
    }
    let named = doc(|o| o.doc("c.i", &doc(|o| o.raw(ARRAY, b"$in", &V::array(ids.iter().map(|i| V::new(OID, i))).b))));
    let mut names = vec![];
    for coll in [OBJECTS, super::numbers::VERSIONS] {
        let r = super::ask(srv, sess, |o| {
            o.str("find", coll);
            o.doc("filter", &named);
            o.i32("batchSize", NAMED as i32);
            o.i32("limit", NAMED as i32);
            o.bool("singleBatch", true);
        })?;
        let cards = get(opt_doc(&r, "cursor"), b"firstBatch");
        names.extend(cards.iter().flat_map(|b| b.items()).filter_map(|d| Card::read(d.v)).map(|c| (c.bucket, c.key)));
    }
    let mut seen = HashSet::new();
    names.retain(|n| seen.insert(n.clone()));
    *lock(&HURT) = (ids, names.clone());
    Ok(names)
}

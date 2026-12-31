//! Files with damaged content: has it mended (replication/files/mend.rs), and tells which files nobody has whole. Those have to be stored
//! again, or taken from a backup.
use super::{Card, Files, OBJECTS, PARTS, UPLOADS, VERSIONS};
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::replication::files as others;
use crate::storage::blobs::{Blobs, Id, Owner};
use crate::types::bson::*;
use std::collections::HashSet;
use std::sync::Arc;

/// The files with damaged content that no member has whole, and those whose content is not here at all, as bucket and key, each once. Reads no cards: `look` has done that.
pub(super) fn names(blobs: &Blobs) -> Vec<(String, String)> {
    let name = |o| if let Owner::File { bucket, key } = o { Some((bucket, key)) } else { None };
    let mut all: Vec<_> = blobs.hurt().into_iter().filter_map(|h| name(h.owner)).chain(blobs.lost()).collect();
    all.sort();
    all.dedup();
    all
}
/// Has what is damaged mended, and finds out whose the blobs are that can't be. Called every second. Costs nothing while all is well.
pub(super) fn look(srv: &Arc<Server>) -> Res<()> {
    let hurt = srv.db.blobs.hurt();
    if hurt.is_empty() {
        return Ok(());
    }
    let lost = others::mend(srv, &hurt);
    let mut unknown: HashSet<Id> = hurt.iter().filter(|h| h.owner == Owner::Unknown && lost.contains(&h.id)).map(|h| h.id).collect();
    if unknown.is_empty() {
        return Ok(());
    }
    let mut files = Files::new(srv);
    let mut named: Vec<(String, String)> = vec![];
    // (blobs move from parts to a card, and from a card to an old version: whoever has moved on is met in the next)
    for coll in [PARTS, OBJECTS, VERSIONS] {
        if !unknown.is_empty() {
            named.extend(owners(&mut files, coll, &mut unknown)?);
        }
    }
    for id in unknown {
        files.blobs().owned(&id, Owner::Nobody);
    }
    named.sort();
    named.dedup();
    let also = if srv.repl.is_some() { ", and no other member that can be reached has it whole" } else { "" };
    // (more people may read the log than the names of files, and what a name says can be private)
    for of in named.chunk_by(|a, b| a.0 == b.0) {
        let what = if of.len() == 1 { "the content of a file is".into() } else { format!("the content of {} files is", of.len()) };
        say('W', "STORAGE", &format!("{what} damaged in the bucket {:?}{also}. The dashboard and the command filesStatus name them. Store them again, or take them from a backup", of[0].0));
    }
    Ok(())
}
/// Goes through a collection once, and notes whose these blobs are. Takes those that it finds out of `ids`.
fn owners(files: &mut Files, coll: &str, ids: &mut HashSet<Id>) -> Res<Vec<(String, String)>> {
    let which = doc(|o| o.doc("c.i", &doc(|o| o.raw(ARRAY, b"$in", &V::array(ids.iter().map(|i| V::new(OID, i))).b))));
    let mut r = files.ask(|o| {
        o.str("find", coll);
        o.doc("filter", &which);
        o.doc("projection", &doc(|o| ["b", "k", "u", "c"].iter().for_each(|k| o.i32(k, 1))));
    })?;
    let mut all = vec![];
    loop {
        let cursor = opt_doc(&r, "cursor");
        for d in get(cursor, b"firstBatch").or_else(|| get(cursor, b"nextBatch")).iter().flat_map(|b| b.items()) {
            // a part of an upload names that, which names the file
            let upload = match get(d.v, b"u") {
                Some(u) => files.find_one(UPLOADS, &doc(|o| o.raw(u.t, b"_id", u.v)))?,
                None => None,
            };
            let card = upload.as_deref().unwrap_or(d.v);
            let (Some(bucket), Some(key)) = (opt_str(card, "b"), opt_str(card, "k")) else { continue };
            for p in Card::pieces_of(d.v).unwrap_or_default().iter().filter(|p| ids.remove(&p.id)) {
                files.blobs().owned(&p.id, Owner::File { bucket: bucket.into(), key: key.into() });
            }
            all.push((bucket.to_string(), key.to_string()));
        }
        let id = opt_int(cursor, "id", 0);
        if id == 0 {
            return Ok(all);
        }
        r = files.ask(|o| {
            o.i64("getMore", id);
            o.str("collection", coll);
        })?;
    }
}

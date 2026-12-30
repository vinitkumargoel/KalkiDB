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

/// The log names so many files at a time, and counts the others.
const NAMED: usize = 50;

impl Files {
    /// See `names`.
    pub fn hurt(&self) -> Vec<(String, String)> {
        names(self.blobs())
    }
}
/// The files with damaged content that no member has whole, as bucket and key, each once. Reads no cards: `look` has done that.
pub(super) fn names(blobs: &Blobs) -> Vec<(String, String)> {
    let name = |o| if let Owner::File { bucket, key } = o { Some((bucket, key)) } else { None };
    let mut all: Vec<_> = blobs.hurt().into_iter().filter_map(|h| name(h.owner)).collect();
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
    for (bucket, key) in named.iter().take(NAMED) {
        say('W', "STORAGE", &format!("the content of the file {key:?} in the bucket {bucket:?} is damaged{also}. Store it again, or take it from a backup"));
    }
    if named.len() > NAMED {
        say('W', "STORAGE", &format!("the same is so for {} more files", named.len() - NAMED));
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

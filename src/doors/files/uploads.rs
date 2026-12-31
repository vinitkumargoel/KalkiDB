//! Uploads in parts that have not ended. Each part has a document that names its blob, and the end of the upload is one write: a card
//! that names the blobs of all its parts. Nothing is copied.
//!
//! What can go wrong is a crash after that write, before the documents of the parts are gone: then a card and a part name the same
//! blob. So a blob of a part goes only if the card of its key doesn't name it, nor a version of it (versions.rs), and one of a card only if
//! no part does (`in_parts`).
use super::room::{self, What};
use super::which::Which;
use super::list::gate;
use super::{Card, Files, PARTS, locks, Piece, UPLOADS, place};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::sha256;
use crate::replication::files as others;
use crate::storage::blobs::Id;
use crate::types::bson::*;
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// So many parts an upload can have, and the highest number of one.
pub const MOST_PARTS: usize = 10_000;

/// A part of an upload.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub n: i32,
    pub size: u64,
    /// The MD5 of its content in hex.
    pub etag: String,
    /// As in a card.
    pub sums: Vec<(String, String)>,
    pub at: i64,
    /// One blob, or none if the part is empty.
    pub pieces: Vec<Piece>,
}
impl Part {
    fn write(&self, upload: &Id) -> Vec<u8> {
        // the fields that a card has too are written as it writes them
        let as_card = Card { size: self.size, etag: self.etag.clone(), sums: self.sums.clone(), at: self.at, pieces: self.pieces.clone(), ..Card::default() }.write();
        doc(|o| {
            o.raw(OID, b"u", upload);
            o.i32("n", self.n);
            o.i64("z", self.size as i64);
            iter(&as_card).filter(|e| matches!(e.key, b"e" | b"s" | b"at" | b"c")).for_each(|e| o.el(&e));
        })
    }
    fn read(d: &[u8]) -> Option<Part> {
        let pair = |e: El| {
            let mut i = e.items().map(|x| x.as_str().unwrap_or("").to_string());
            Some((i.next()?, i.next()?))
        };
        Some(Part {
            n: opt_int(d, "n", 0) as i32,
            size: opt_int(d, "z", -1).try_into().ok()?,
            etag: opt_str(d, "e")?.into(),
            sums: get(d, b"s").iter().flat_map(|l| l.items()).filter_map(pair).collect(),
            at: get(d, b"at").filter(|e| e.t == DATE)?.millis(),
            pieces: Card::pieces_of(d)?,
        })
    }
}
/// How an upload was begun.
#[derive(Clone, Debug)]
pub struct Upload {
    pub id: Id,
    /// What the file will be, still without content.
    pub card: Card,
    /// How the checksum of the whole is made: "crc32" and so on, and whether from the parts' checksums or as if it had come in one.
    pub sum: Option<(String, bool)>,
    /// The id of the key that began it. Empty: not known.
    pub by: String,
}
/// What has come of an upload so far.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Come {
    pub parts: i64,
    pub bytes: i64,
    /// When the last part came, in milliseconds. 0: none has.
    pub last: i64,
}
impl Upload {
    fn read(d: &[u8]) -> Option<Upload> {
        // (what a card has and an upload doesn't)
        let card = doc(|o| {
            iter(d).filter(|e| !matches!(e.key, b"_id" | b"x" | b"full" | b"by" | b"of")).for_each(|e| o.el(&e));
            o.i64("n", 0);
            o.str("e", "");
            o.raw(ARRAY, b"c", &V::array([]).b);
        });
        Some(Upload {
            id: get(d, b"_id").filter(|i| i.t == OID)?.v.try_into().ok()?,
            card: Card::read(&card)?,
            sum: opt_str(d, "x").map(|x| (x.into(), opt_bool(d, "full", false))),
            by: opt_str(d, "by").unwrap_or("").into(),
        })
    }
}
/// Where a list of uploads goes on. They are in the order of their keys, and those of one key in the order in which they began.
#[derive(Clone, Debug)]
pub enum From {
    /// With this key, or the first one behind it.
    Key(String),
    /// After all uploads of this key.
    Behind(String),
    /// After this one of the key.
    Upload(String, Id),
}

// ---- one at a time ----

/// Uploads that something is done to now: how many parts are written, or -1 while one is ended. All of it happens on the primary, so
/// this need not be known to others: a member that is primary no more can't write.
static BUSY: Mutex<Option<HashMap<Id, i32>>> = Mutex::new(None);
static FREE: Condvar = Condvar::new();

/// While it lives, the upload isn't ended by others. `alone`: and no part of it is written.
pub struct Held(Id);
fn busy() -> MutexGuard<'static, Option<HashMap<Id, i32>>> {
    BUSY.lock().unwrap_or_else(PoisonError::into_inner)
}
/// The same alone, but only if nobody holds it now.
fn hold_if_free(id: &Id) -> Option<Held> {
    let mut b = busy();
    let n = b.get_or_insert_default().entry(*id).or_insert(0);
    (*n == 0).then(|| {
        *n = -1;
        Held(*id)
    })
}
pub fn hold(id: &Id, alone: bool) -> Held {
    let mut b = busy();
    loop {
        let n = b.get_or_insert_default().entry(*id).or_insert(0);
        if *n == 0 || *n > 0 && !alone {
            *n = if alone { -1 } else { *n + 1 };
            return Held(*id);
        }
        b = FREE.wait(b).unwrap_or_else(PoisonError::into_inner);
    }
}
/// The same for the name of a file. `alone`: the file gets another name. Otherwise it keeps this one meanwhile. Whoever holds an upload too
/// takes that first, and whoever is alone waits for nobody else.
pub(super) fn hold_place(bucket: &str, key: &str, alone: bool) -> Held {
    let sum = sha256(format!("{bucket}/{key}").as_bytes());
    hold(sum.first_chunk().unwrap(), alone)
}
impl Drop for Held {
    fn drop(&mut self) {
        let mut b = busy();
        let all = b.get_or_insert_default();
        if let Some(n) = all.get_mut(&self.0) {
            *n = if *n < 0 { 0 } else { *n - 1 };
            if *n == 0 {
                all.remove(&self.0);
            }
        }
        drop(b);
        FREE.notify_all();
    }
}

// ---- their documents ----

/// The id of a new upload. It begins with the time, so that those of one key are in the order in which they began, and tells nothing else of
/// the server, as it goes to whoever began it.
fn new_id() -> Id {
    let (now, mut id) = (now_ms(), random_bytes::<12>());
    id[..4].copy_from_slice(&((now / 1000) as u32).to_be_bytes());
    id[4..6].copy_from_slice(&((now % 1000) as u16).to_be_bytes());
    id
}

fn of(upload: &Id) -> Vec<u8> {
    doc(|o| o.raw(OID, b"u", upload))
}
impl Files {
    fn find(&mut self, coll: &str, filter: &[u8], sort: &[&str], most: usize) -> Res<Vec<Vec<u8>>> {
        let r = self.ask(|o| {
            o.str("find", coll);
            o.doc("filter", filter);
            o.doc("sort", &doc(|o| sort.iter().for_each(|k| o.i32(k, 1))));
            o.i32("limit", most as i32);
            o.i32("batchSize", most as i32);
            o.bool("singleBatch", true);
        })?;
        Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect())
    }
    /// Begins an upload of the file that this card says, and gives its id. `sum` and `by`: see [Upload].
    pub fn begin_upload(&mut self, card: &Card, sum: Option<(&str, bool)>, by: &str) -> Res<Id> {
        // (while the bucket is held it can't go, and whoever deletes it finds this upload)
        let (_bucket, b) = self.enter(&card.bucket)?;
        locks::fits(&b, card)?;
        let id = new_id();
        let card = card.write();
        let new = doc(|o| {
            o.raw(OID, b"_id", &id);
            iter(&card).filter(|e| !matches!(e.key, b"n" | b"e" | b"s" | b"c")).for_each(|e| o.el(&e));
            if let Some((name, full)) = sum {
                o.str("x", name);
                o.bool("full", full);
            }
            o.str("by", by);
            Which::of(&b).put(o);
        });
        self.write(|o| {
            o.str("insert", UPLOADS);
            o.raw(ARRAY, b"documents", &V::array([V::own(DOC, new)]).b);
        })?;
        Ok(id)
    }
    /// The upload with this id, if it is one of this key and has not ended. One of an earlier bucket of this name is none.
    pub fn upload(&mut self, bucket: &str, key: &str, id: &Id) -> Res<Option<Upload>> {
        let Some(b) = self.bucket(bucket)? else { return Ok(None) };
        self.upload_if(bucket, key, id, &Which::of(&b).owns())
    }
    fn upload_if(&mut self, bucket: &str, key: &str, id: &Id, more: &[u8]) -> Res<Option<Upload>> {
        let one = doc(|o| {
            o.raw(OID, b"_id", id);
            o.str("b", bucket);
            o.str("k", key);
            iter(more).for_each(|e| o.el(&e));
        });
        let d = self.find_one(UPLOADS, &one)?;
        d.map(|d| Upload::read(&d).ok_or_else(|| fault(BAD_VALUE, "the document of this upload can't be read"))).transpose()
    }
    /// Uploads of a bucket that have not ended.
    pub fn uploads(&mut self, bucket: &str, from: &From, most: usize) -> Res<Vec<Upload>> {
        let Some(b) = self.bucket(bucket)? else { return Ok(vec![]) };
        let mine = Which::of(&b).owns();
        let than = |o: &mut Vec<u8>, k: &str, how: &str| o.doc("k", &doc(|o| o.str(how, k)));
        let filter = doc(|o| {
            o.str("b", bucket);
            o.raw(ARRAY, b"$and", &V::array([V::own(DOC, mine)]).b);
            match from {
                From::Key(k) => than(o, k, "$gte"),
                From::Behind(k) => than(o, k, "$gt"),
                From::Upload(k, id) => {
                    let same = doc(|o| {
                        o.str("k", k);
                        o.doc("_id", &doc(|o| o.raw(OID, b"$gt", id)));
                    });
                    o.raw(ARRAY, b"$or", &V::array([V::own(DOC, same), V::own(DOC, doc(|o| than(o, k, "$gt")))]).b);
                }
            }
        });
        Ok(self.find(UPLOADS, &filter, &["k", "_id"], most)?.iter().filter_map(|d| Upload::read(d)).collect())
    }
    /// Uploads whose bucket is not there any more, as when deleting it was cut off: bucket, key and id, not more than a thousand of each name.
    pub(super) fn uploads_of_none(&mut self) -> Res<Vec<(String, String, Id)>> {
        let r = self.ask(|o| {
            o.str("distinct", UPLOADS);
            o.str("key", "b");
        })?;
        let mut all = vec![];
        for name in get(&r, b"values").iter().flat_map(|v| v.items()).filter_map(|b| b.as_str()) {
            // (while this is held nobody begins one, so none of a bucket that has just been made is among them)
            let _alone = gate(name).write().unwrap_or_else(PoisonError::into_inner);
            let b = self.bucket(name)?;
            let filter = doc(|o| {
                o.str("b", name);
                if let Some(b) = &b {
                    o.raw(ARRAY, b"$nor", &V::array([V::own(DOC, Which::of(b).owns())]).b);
                }
            });
            let left = self.find(UPLOADS, &filter, &["k", "_id"], 1000)?;
            all.extend(left.iter().filter_map(|d| Some((name.to_string(), opt_str(d, "k")?.to_string(), get(d, b"_id")?.v.try_into().ok()?))));
        }
        Ok(all)
    }
    /// Parts of an upload with higher numbers than `after`, by number.
    pub fn parts(&mut self, upload: &Id, after: i32, most: usize) -> Res<Vec<Part>> {
        let filter = doc(|o| {
            o.raw(OID, b"u", upload);
            o.doc("n", &doc(|o| o.i32("$gt", after)));
        });
        let all = self.find(PARTS, &filter, &["n"], most)?;
        all.iter().map(|d| Part::read(d).ok_or_else(|| fault(BAD_VALUE, "the document of a part can't be read"))).collect()
    }
    /// How much has come of each of these uploads. One that has no parts is not among them.
    pub fn come(&mut self, uploads: &[Id]) -> Res<HashMap<Id, Come>> {
        let ids = V::array(uploads.iter().map(|i| V::new(OID, i)));
        let group = doc(|o| {
            o.str("_id", "$u");
            o.doc("parts", &doc(|o| o.i64("$sum", 1)));
            o.doc("bytes", &doc(|o| o.str("$sum", "$z")));
            o.doc("last", &doc(|o| o.str("$max", "$at")));
        });
        let stages = [doc(|o| o.doc("$match", &doc(|o| o.doc("u", &doc(|o| o.raw(ARRAY, b"$in", &ids.b)))))), doc(|o| o.doc("$group", &group))];
        let r = self.ask(|o| {
            o.str("aggregate", PARTS);
            o.raw(ARRAY, b"pipeline", &V::array(stages.into_iter().map(|s| V::own(DOC, s))).b);
            o.doc("cursor", &doc(|o| o.i32("batchSize", uploads.len() as i32 + 1)));
        })?;
        let one = |d: El| {
            let last = get(d.v, b"last").filter(|e| e.t == DATE).map_or(0, |e| e.millis());
            Some((get(d.v, b"_id")?.v.try_into().ok()?, Come { parts: opt_int(d.v, "parts", 0), bytes: opt_int(d.v, "bytes", 0), last }))
        };
        Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).filter_map(one).collect())
    }
    /// Puts a part, whose blob is whole, in the place of the one that had its number. False: there is no such upload (any more), and the
    /// blob has gone.
    pub fn put_part(&mut self, bucket: &str, key: &str, upload: &Id, part: &Part) -> Res<bool> {
        let ids: Vec<Id> = part.pieces.iter().map(|p| p.id).collect();
        let _room = self.take_room(bucket, What::Part(upload, part.n), part.size, None).inspect_err(|_| self.blobs().remove(&ids))?;
        others::spread(&self.srv, &ids)?;
        let _held = hold(upload, false);
        if self.may_go_on().and_then(|_| self.upload(bucket, key, upload)).inspect_err(|_| self.blobs().remove(&ids))?.is_none() {
            self.drop_blobs(&ids);
            return Ok(false);
        }
        let _name = hold_place(bucket, key, false);
        let new = part.write(upload);
        let mut tries = 0;
        let r = loop {
            let r = self.write(|o| {
                o.str("findAndModify", PARTS);
                o.doc(
                    "query",
                    &doc(|o| {
                        o.raw(OID, b"u", upload);
                        o.i32("n", part.n);
                    }),
                );
                o.doc("update", &new);
                o.bool("upsert", true);
            });
            tries += 1;
            match r {
                // (the same part has come twice at once: now there is one to replace)
                Err(e) if e.code == DUP && tries < 5 => continue,
                r => break r?,
            }
        };
        if let Some(old) = get(&r, b"value").filter(|v| v.t == DOC).and_then(|v| Part::read(v.v)) {
            self.drop_parts(bucket, key, &[old]);
        }
        Ok(true)
    }
    /// Is the content of these parts here, or can it be had from another member?
    pub fn has_all(&self, parts: &[&Part]) -> bool {
        parts.iter().flat_map(|p| &p.pieces).all(|p| self.blobs().len(&p.id).is_some() || others::read(&self.srv, &p.id, 0, p.len).is_some())
    }
    /// Forgets an upload, of which these are all parts, and lets go of what the file of its key doesn't need. Whoever calls this holds it
    /// alone.
    pub fn end_upload(&mut self, bucket: &str, key: &str, upload: &Id, parts: &[Part]) -> Res<()> {
        let _name = hold_place(bucket, key, false);
        // (the upload last: after a crash in between, whoever ends it once more finds what is left)
        self.delete(PARTS, &of(upload), 0)?;
        self.delete(UPLOADS, &doc(|o| o.raw(OID, b"_id", upload)), 1)?;
        room::freed(&self.srv, bucket);
        self.drop_parts(bucket, key, parts);
        Ok(())
    }
    /// Gives an upload up. False: there is none.
    pub fn abort_upload(&mut self, bucket: &str, key: &str, upload: &Id) -> Res<bool> {
        self.may_go_on()?;
        // (which bucket it is of doesn't change, so this needs no hold)
        if self.upload(bucket, key, upload)?.is_none() {
            return Ok(false);
        }
        self.drop_upload(bucket, key, upload)
    }
    /// The same, whether or not its bucket is still there.
    pub(super) fn drop_upload(&mut self, bucket: &str, key: &str, upload: &Id) -> Res<bool> {
        let _held = hold(upload, true);
        if self.upload_if(bucket, key, upload, EMPTY)?.is_none() {
            return Ok(false);
        }
        let parts = self.parts(upload, 0, MOST_PARTS)?;
        self.end_upload(bucket, key, upload, &parts)?;
        Ok(true)
    }
    /// Lets the blobs of parts go whose documents are gone, but for those that the card names, or a version. (If that can't be read they
    /// stay, for the sweep to find.)
    fn drop_parts(&mut self, bucket: &str, key: &str, parts: &[Part]) {
        let Ok(card) = self.card(bucket, key) else { return };
        let mut named: HashSet<Id> = card.iter().flat_map(|c| &c.pieces).map(|p| p.id).collect();
        let mut ids: Vec<Id> = parts.iter().flat_map(|p| &p.pieces).map(|p| p.id).filter(|i| !named.contains(i)).collect();
        if ids.is_empty() {
            return;
        }
        let Ok(old) = self.naming(bucket, key, &ids) else { return };
        named.extend(old.iter().flat_map(|c| &c.pieces).map(|p| p.id));
        ids.retain(|i| !named.contains(i));
        self.drop_blobs(&ids);
    }
    /// This card has just gone, and nothing else names its blobs any more. Can they go? If the upload that made it is still there, because
    /// what ended it was cut off, it goes first. Else whoever didn't get the answer would end it once more, and have the old content back in
    /// the place of what has come since. They stay (for the sweep to find) if somebody ends it right now, or if it can't go.
    pub(super) fn end_with(&mut self, card: &Card) -> bool {
        let Ok(all) = self.made_of(card) else { return false };
        all.iter().all(|id| {
            // (who holds an upload may wait for the bucket or the key, which are held here: so nobody is waited for)
            let Some(_alone) = hold_if_free(id) else { return false };
            self.delete(PARTS, &of(id), 0).and_then(|_| self.delete(UPLOADS, &doc(|o| o.raw(OID, b"_id", id)), 1)).is_ok()
        })
    }
    /// Do parts of an upload name blobs of this card?
    pub(super) fn in_parts(&mut self, card: &Card) -> bool {
        self.made_of(card).map_or(true, |all| !all.is_empty())
    }
    /// The uploads of its key whose parts name blobs of this card.
    fn made_of(&mut self, card: &Card) -> Res<Vec<Id>> {
        if !card.etag.contains('-') {
            return Ok(vec![]); // it has not come in parts
        }
        let ids: HashSet<Id> = card.pieces.iter().map(|p| p.id).collect();
        let mut all = vec![];
        for u in self.find(UPLOADS, &place(&card.bucket, &card.key), &["_id"], 1000)? {
            let Some(id) = get(&u, b"_id").and_then(|i| i.v.try_into().ok()) else { return bad("the id of an upload can't be read") };
            if self.parts(&id, 0, MOST_PARTS)?.iter().flat_map(|p| &p.pieces).any(|p| ids.contains(&p.id)) {
                all.push(id);
            }
        }
        Ok(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering::*};
    #[test]
    fn a_part_comes_back() {
        let p = Part { n: 10_000, size: 7, etag: "ab".into(), sums: vec![("crc32".into(), "AA==".into())], at: 5, pieces: vec![Piece { id: [3; 12], len: 7 }] };
        assert_eq!(Part::read(&p.write(&[1; 12])), Some(p));
        assert_eq!(Part::read(EMPTY), None);
    }
    #[test]
    fn who_ends_an_upload_is_alone() {
        let (id, ended) = ([9; 12], AtomicBool::new(false));
        let parts = (hold(&id, false), hold(&id, false));
        std::thread::scope(|s| {
            s.spawn(|| {
                let _alone = hold(&id, true);
                ended.store(true, SeqCst);
            });
            std::thread::sleep(std::time::Duration::from_millis(30));
            assert!(!ended.load(SeqCst));
            drop(hold(&[8; 12], true)); // another one
            drop(parts);
        });
        assert!(ended.load(SeqCst) && !busy().as_ref().unwrap().contains_key(&id));
    }
}

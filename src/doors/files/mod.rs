//! Files in buckets, as S3 has them, for the S3 door and the dashboard. The content of a file is in the blob store (storage/blobs). What
//! is known of it is its card, an ordinary document, so that all that keeps documents safe holds for files too.
//!
//! The order of steps is what makes it safe: the blobs of a file are on disk first, then one write puts its card in the place of the old
//! one, and only then the blobs of the old one go. Whoever reads sees the old file or the new one, never a mixture, and what a crash
//! leaves behind is a blob that no card names, which tend.rs finds.
mod card;
mod list;
mod tend;

pub use card::{Card, Piece};
pub use list::{Listing, Wanted};
pub use tend::tend;

use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::commands::auth;
use crate::commands::cmd::{Server, Session};
use crate::doors::run;
use crate::replication::files as others;
use crate::storage::blobs::{Blobs, Id};
use crate::types::bson::*;
use std::io::{self, Read};
use std::sync::Arc;

/// The database that the cards are in. Everyone with the right may read it, but only the server writes to it.
pub const DB: &str = "kalkidb_files";
/// Cards of files, unique by bucket `b` and key `k`.
pub const OBJECTS: &str = "objects";
/// {_id: name, at: when it was made} and the settings of the bucket.
pub const BUCKETS: &str = "buckets";
/// Uploads in parts that have not ended, and their parts.
pub const UPLOADS: &str = "uploads";
pub const PARTS: &str = "parts";

/// The files of a server, for one request: it has a session of its own.
pub struct Files {
    pub srv: Arc<Server>,
    sess: Session,
}
impl Files {
    pub fn new(srv: &Arc<Server>) -> Files {
        let mut sess = run::session(srv, "KalkiDB files", &run::here(), None);
        auth::be_member(&mut sess);
        Files { srv: srv.clone(), sess }
    }
    pub fn blobs(&self) -> &Arc<Blobs> {
        &self.srv.db.blobs
    }
    /// Runs a command on the database of the cards, and gives its reply if it says that all went well. `f` writes the command.
    pub fn ask(&mut self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let body = doc(|o| {
            f(o);
            // (a member that is not primary shows what it has, which may be a little old)
            o.doc("$readPreference", &doc(|o| o.str("mode", "primaryPreferred")));
            o.str("$db", DB);
        });
        run::ask(&self.srv, &mut self.sess, &body)
    }
    /// The same for a command that writes: it is safe on a majority of the members when this returns. Tells of the first document that
    /// could not be written, too.
    pub fn write(&mut self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let r = self.ask(|o| {
            f(o);
            o.doc(
                "writeConcern",
                &doc(|o| {
                    o.str("w", "majority");
                    o.bool("j", true);
                }),
            );
        })?;
        let wrong = get(&r, b"writeErrors").and_then(|e| e.items().next()).or_else(|| get(&r, b"writeConcernError"));
        match wrong {
            Some(e) => err(opt_int(e.v, "code", 1) as i32, opt_str(e.v, "errmsg").unwrap_or("")),
            None => Ok(r),
        }
    }
    /// The first document that fits.
    pub fn find_one(&mut self, coll: &str, filter: &[u8]) -> Res<Option<Vec<u8>>> {
        let r = self.ask(|o| {
            o.str("find", coll);
            o.doc("filter", filter);
            o.i32("limit", 1);
            o.bool("singleBatch", true);
        })?;
        Ok(get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().map(|d| d.v.to_vec())))
    }

    // ---- buckets ----

    /// Sees to it that the indexes are there. Without the first, two uploads of one key could make two files.
    fn prepare(&mut self) -> Res<()> {
        let index = |name: &str, keys: &[&str], unique: bool| {
            V::own(
                DOC,
                doc(|o| {
                    o.doc("key", &doc(|o| keys.iter().for_each(|k| o.i32(k, 1))));
                    o.str("name", name);
                    o.bool("unique", unique);
                }),
            )
        };
        for (coll, i) in [(OBJECTS, index("place", &["b", "k"], true)), (PARTS, index("place", &["u", "n"], true)), (UPLOADS, index("place", &["b", "k"], false))] {
            self.write(|o| {
                o.str("createIndexes", coll);
                o.raw(ARRAY, b"indexes", &V::array([i]).b);
            })?;
        }
        Ok(())
    }
    /// The document of a bucket, if there is one of this name.
    pub fn bucket(&mut self, name: &str) -> Res<Option<Vec<u8>>> {
        self.find_one(BUCKETS, &doc(|o| o.str("_id", name)))
    }
    /// Makes a bucket. False: it was there already.
    pub fn make_bucket(&mut self, name: &str) -> Res<bool> {
        self.prepare()?;
        let new = doc(|o| {
            o.str("_id", name);
            o.date("at", now_ms());
        });
        match self.write(|o| {
            o.str("insert", BUCKETS);
            o.raw(ARRAY, b"documents", &V::array([V::own(DOC, new)]).b);
        }) {
            Err(e) if e.code == DUP => Ok(false),
            r => r.map(|_| true),
        }
    }

    // ---- files ----

    pub fn card(&mut self, bucket: &str, key: &str) -> Res<Option<Card>> {
        let d = self.find_one(OBJECTS, &place(bucket, key))?;
        d.map(|d| Card::read(&d).ok_or_else(|| fault(BAD_VALUE, "the card of this file can't be read"))).transpose()
    }
    /// Puts this card in the place of the one that its key has, if it has one, and lets the content of the old one go. The blobs that
    /// the card names have to be whole already.
    pub fn put(&mut self, card: &Card) -> Res<()> {
        self.put_if(card, EMPTY).map(|_| ())
    }
    /// The same, but only if the old card has these fields too. False: it doesn't, and nothing was done. The blobs of the new card stay
    /// leftovers then: whoever has made them lets them go.
    pub fn put_if(&mut self, card: &Card, old: &[u8]) -> Res<bool> {
        others::spread(&self.srv, &card.pieces.iter().map(|p| p.id).collect::<Vec<_>>())?;
        let _bucket = self.hold_bucket(&card.bucket)?;
        let new = card.write();
        let mut filter = place(&card.bucket, &card.key);
        filter.pop();
        filter.extend_from_slice(&old[4..]);
        let n = filter.len() as u32;
        filter[..4].copy_from_slice(&n.to_le_bytes());
        for again in [true, true, true, false] {
            let r = self.write(|o| {
                o.str("findAndModify", OBJECTS);
                o.doc("query", &filter);
                o.doc("update", &new);
                o.bool("upsert", is_empty(old));
            });
            match r {
                // (two uploads have made the first file of this name at once: now there is one to replace)
                Err(e) if e.code == DUP && again => continue,
                Err(e) => return Err(e),
                Ok(r) => {
                    let was = get(&r, b"value").filter(|v| v.t == DOC).and_then(|v| Card::read(v.v));
                    if was.is_none() && !is_empty(old) {
                        return Ok(false);
                    }
                    self.let_go(was.as_ref());
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    /// Deletes a file. It is gone when this returns, and so is its content, but for whoever reads it just now.
    pub fn remove(&mut self, bucket: &str, key: &str) -> Res<Option<Card>> {
        let r = self.write(|o| {
            o.str("findAndModify", OBJECTS);
            o.doc("query", &place(bucket, key));
            o.bool("remove", true);
        })?;
        let was = get(&r, b"value").filter(|v| v.t == DOC).and_then(|v| Card::read(v.v));
        self.let_go(was.as_ref());
        Ok(was)
    }
    fn let_go(&self, card: Option<&Card>) {
        if let Some(c) = card {
            self.drop_blobs(&c.pieces.iter().map(|p| p.id).collect::<Vec<_>>());
        }
    }
    /// Lets blobs go that no card names any more. The other members find theirs themselves (tend.rs).
    ///
    /// In a replica set this may be done as soon as `write` has said that all went well: a majority has the change then, so no member
    /// that becomes primary can go back to a card that names them. After an error nobody knows that, and they have to stay.
    pub fn drop_blobs(&self, ids: &[Id]) {
        self.blobs().remove(ids);
    }
    /// The bytes from..to of a file. None: a part of it is not here. That happens when the file was replaced or deleted after its card
    /// was read, so whoever gets None reads the card once more.
    pub fn read(&self, card: &Card, from: u64, to: u64) -> Option<Box<dyn Read + Send>> {
        let (mut at, mut all) = (0, Vec::with_capacity(1));
        for p in &card.pieces {
            let end = at + p.len;
            if from < end && at < to {
                let (a, b) = (from.max(at) - at, to.min(end) - at);
                let here = self.blobs().read(&p.id, a, b).map(|r| Box::new(r) as Box<dyn Read + Send>);
                all.push(here.or_else(|| Some(Box::new(others::read(&self.srv, &p.id, a, b)?) as _))?);
            }
            at = end;
        }
        (to <= at).then(|| Box::new(InTurn(all.into())) as _)
    }
}
/// The filter for one file.
pub fn place(bucket: &str, key: &str) -> Vec<u8> {
    doc(|o| {
        o.str("b", bucket);
        o.str("k", key);
    })
}
/// Reads one after the other.
struct InTurn(std::collections::VecDeque<Box<dyn Read + Send>>);
impl Read for InTurn {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        while let Some(r) = self.0.front_mut() {
            match r.read(b)? {
                0 if !b.is_empty() => _ = self.0.pop_front(),
                n => return Ok(n),
            }
        }
        Ok(0)
    }
}

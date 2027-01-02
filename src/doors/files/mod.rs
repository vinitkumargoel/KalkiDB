//! Files in buckets, as S3 has them, for the S3 door and the dashboard. The content of a file is in the blob store (storage/blobs). What
//! is known of it is its card, an ordinary document, so that all that keeps documents safe holds for files too.
//!
//! The order of steps is what makes it safe: the blobs of a file are on disk first, then one write puts its card in the place of the old
//! one, and only then the blobs of the old one go. Whoever reads sees the old file or the new one, never a mixture, and what a crash
//! leaves behind is a blob that no card names, which tend.rs finds. A bucket may keep the files that are replaced and deleted: versions.rs.
mod card;
pub mod copies;
mod duplicate;
mod describe;
pub mod drives;
pub mod events;
mod hurt;
pub mod lend;
pub mod jobs;
mod list;
pub mod locks;
mod numbers;
pub mod public;
mod rename;
pub mod room;
pub mod rules;
pub mod functions;
pub mod sql;
pub mod status;
pub mod tags;
mod tend;
pub mod tiers;
pub mod uploads;
mod used;
mod versions;
mod which;

pub use card::{Card, Far, Piece};
pub use duplicate::Copied;
pub use describe::{HEADERS, WORDS};
pub use list::{Listing, Wanted};
pub use rename::Renamed;
pub use tend::tend;
pub use used::{unused, uses};
pub use versions::{Keep, Version, is_id};
pub use which::Still;

use crate::base::chance::random_u64;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::Md5;
use crate::base::work;
use crate::commands::auth;
use crate::commands::cmd::{Server, Session};
use crate::doors::{run, s3};
use crate::replication::files as others;
use crate::storage::blobs::{Blobs, Id};
use crate::types::bson::*;
use std::io::{self, Read};
use room::Most;
use std::sync::Arc;

/// The database that the cards are in. Everyone with the right may read it, but only the server writes to it.
pub const DB: &str = crate::commands::closed::FILES;
/// Cards of files, unique by bucket `b` and key `k`.
pub const OBJECTS: &str = "objects";
/// {_id: name, at: when it was made} and the settings of the bucket.
pub const BUCKETS: &str = "buckets";
/// What other programs have yet to be told (events.rs).
pub const TELLS: &str = "tells";
/// What other servers have yet to get (copies.rs).
pub const COPIES: &str = "copies";
/// Uploads in parts that have not ended, and their parts.
pub const UPLOADS: &str = "uploads";
pub const PARTS: &str = "parts";
/// Files that were replaced or deleted in buckets that keep them, unique by bucket, key and version `v`.
pub const VERSIONS: &str = "versions";

/// The index of files by their tags.
const TAGS: &str = "tags";
/// About so many pieces of content are deleted with one write.
const MOST_PIECES: usize = 50_000;
/// So long do the other members have to confirm a write, in milliseconds. Programs wait for an answer for a minute.
const CONFIRMED_IN: i32 = 30_000;
/// Content is copied in parts of this size.
const COPIED: usize = 1 << 20;

/// The files of a server, for one request: it has a session of its own.
pub struct Files {
    pub srv: Arc<Server>,
    sess: Session,
    /// The last write has failed, but may have been done all the same.
    unclear: bool,
    /// The version that the last file stored has, or that says that the last file deleted is gone, as S3 names it. None: its bucket has
    /// never kept versions.
    pub made: Option<String>,
    /// The room that the file which is being written takes in a bucket with a limit.
    room: Option<room::Held>,
    /// The bucket whose document was read last, if it has no limit.
    free: Option<String>,
    /// The buckets that were found so far, and which they are (which.rs).
    seen: Vec<(String, which::Which)>,
    /// It is not for one request, and none is noted there.
    lasts: bool,
    still: Option<Still>,
    /// What it changes comes from another server that keeps a copy here, and doesn't go on from here (copies.rs).
    pub replica: bool,
}
impl Files {
    pub fn new(srv: &Arc<Server>) -> Files {
        Files { srv: srv.clone(), sess: own(srv), unclear: false, made: None, room: None, free: None, seen: vec![], lasts: false, still: None, replica: false }
    }
    pub fn blobs(&self) -> &Arc<Blobs> {
        &self.srv.db.blobs
    }
    /// Runs a command on the database of the cards, and gives its reply if it says that all went well. `f` writes the command.
    pub fn ask(&mut self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        ask(&self.srv, &mut self.sess, f)
    }
    /// The same for a command that writes: it is safe on a majority of the members when this returns. Tells of the first document that
    /// could not be written, too.
    pub fn write(&mut self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        self.write_so(f, safe)
    }
    /// Waits until all that this member has is safe on a majority. Whoever finds that there is nothing to do any more does this before saying
    /// that it is done: what this member has may be a change that the others have not confirmed yet.
    pub fn confirm(&mut self) -> Res<()> {
        self.delete(OBJECTS, &doc(|o| o.raw(NULL, b"_id", &[])), 1)
    }
    /// The same, but it is not waited for: another write that is follows, and what is written first is safe first.
    fn write_first(&mut self, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let here = |o: &mut Vec<u8>| {
            o.i32("w", 1);
            o.bool("j", false);
        };
        self.write_so(f, |o| o.doc("writeConcern", &doc(here)))
    }
    fn write_so(&mut self, f: impl FnOnce(&mut Vec<u8>), concern: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
        let r = self.ask(|o| {
            f(o);
            concern(o);
        });
        cut();
        let not_done = |e: &Err| matches!(e.code, DUP | OUT_OF_DISK_SPACE | NOT_PRIMARY | UNAUTHORIZED | BAD_VALUE);
        self.unclear = r.as_ref().map_or_else(|e| !not_done(e), |r| get(r, b"writeConcernError").is_some());
        let r = r?;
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

    /// Sees to it that the indexes are there. Without the first, two uploads of one key could make two files. That of tags finds files
    /// by a tag, and has an entry only for each tag that a file has: most files have none, and cost nothing.
    fn prepare(&mut self) -> Res<()> {
        let index = |name: &str, keys: &[&str], unique: bool| {
            V::own(
                DOC,
                doc(|o| {
                    o.doc("key", &doc(|o| keys.iter().for_each(|k| o.i32(k, 1))));
                    o.str("name", name);
                    o.bool("unique", unique);
                    if name == TAGS {
                        o.doc("partialFilterExpression", &doc(|o| o.doc("g", &doc(|o| o.bool("$exists", true)))));
                    }
                }),
            )
        };
        for (coll, i) in [(OBJECTS, index("place", &["b", "k"], true)), (OBJECTS, index(TAGS, &["b", "g"], false)), (PARTS, index("place", &["u", "n"], true)), (UPLOADS, index("place", &["b", "k"], false))] {
            self.write(|o| {
                o.str("createIndexes", coll);
                o.raw(ARRAY, b"indexes", &V::array([i]).b);
            })?;
        }
        Ok(())
    }
    /// Makes a bucket. False: it was there already. `locks`: its files can be locked from the beginning, and it keeps versions.
    pub fn make_bucket_with(&mut self, name: &str, locks: bool) -> Res<bool> {
        self.prepare()?;
        if locks {
            self.prepare_versions()?;
        }
        self.may_go_on()?;
        self.forget(name);
        // (many programs make theirs each time. An insert that fails would be told of in the log)
        if self.bucket(name)?.is_some() {
            return Ok(false);
        }
        // (one that was deleted in another way than here has left it)
        s3::forget_policy(&self.srv, name)?;
        let new = doc(|o| {
            o.str("_id", name);
            o.raw(OID, b"id", &new_oid());
            o.date("at", now_ms());
            if locks {
                versions::put_new(o);
                locks::put_new(o);
            }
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
        self.card_if(bucket, key, EMPTY)
    }
    /// The same, if it has these fields too.
    fn card_if(&mut self, bucket: &str, key: &str, old: &[u8]) -> Res<Option<Card>> {
        let d = self.find_one(OBJECTS, &place_if(bucket, key, old))?;
        d.map(|d| Card::read(&d).ok_or_else(|| fault(BAD_VALUE, "the card of this file can't be read"))).transpose()
    }
    /// Puts this card in the place of the one that its key has, if it has one, and lets the content of the old one go. The blobs that
    /// the card names have to be whole already. They stay whatever happens: after an error see let_go_unless_unclear.
    pub fn put(&mut self, card: &Card) -> Res<()> {
        self.put_if(card, EMPTY).map(|_| ())
    }
    /// The same, but only if the old card has these fields too. False: it doesn't, or there is none, and nothing was done.
    pub fn put_if(&mut self, card: &Card, old: &[u8]) -> Res<bool> {
        self.spread(card)?;
        let (_bucket, keep, card) = self.enter_to_put(card)?;
        let card = &*card;
        if keep != Keep::Never {
            return self.put_version(card, Some(old), keep);
        }
        let _told = events::before(self, &card.bucket, &[(&card.key, Some(card))]);
        let (new, filter) = (card.write(), place_if(&card.bucket, &card.key, old));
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
                    let was = removed(&r);
                    if was.is_none() && !is_empty(old) {
                        return Ok(false);
                    }
                    self.changed(was.as_ref(), Some(card));
                    // (a file that only got new headers has kept its content)
                    self.let_go(was.map(|w| w.without(card)).as_ref());
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
    /// The same, but only if there is no file of this name. False: there is one, and nothing was done.
    pub fn put_new(&mut self, card: &Card) -> Res<bool> {
        self.spread(card)?;
        let (_bucket, keep, card) = self.enter_to_put(card)?;
        let card = &*card;
        if keep != Keep::Never {
            return self.put_version(card, None, keep);
        }
        let _told = events::before(self, &card.bucket, &[(&card.key, Some(card))]);
        match self.write(|o| {
            o.str("insert", OBJECTS);
            o.raw(ARRAY, b"documents", &V::array([V::own(DOC, card.write())]).b);
        }) {
            Err(e) if e.code == DUP => Ok(false),
            Err(e) => Err(e),
            Ok(_) => {
                self.changed(None, Some(card));
                Ok(true)
            }
        }
    }
    /// A file was stored, replaced or deleted, and that is confirmed. Called after each such write, once for each file.
    fn changed(&mut self, was: Option<&Card>, now: Option<&Card>) {
        numbers::changed(self, was, now);
        events::changed(self, was, now);
    }
    /// The last step before a card is written: is there room for it in its bucket, and do the other members have its content?
    fn spread(&mut self, card: &Card) -> Res<()> {
        (self.unclear, self.made) = (false, None);
        numbers::fits(self, card)?;
        others::spread(&self.srv, &card.ids())
    }
    /// After an error of put, put_if or put_new: lets the content of the new card go. But if the card may have been written all the same,
    /// as when other members have not confirmed it in time, it stays, and tend.rs sees later whether a card names it.
    pub fn let_go_unless_unclear(&mut self, new: &Card) {
        // (the parts of an upload stay when it could not be ended: it can be tried again)
        if !self.unclear && !self.in_parts(new) {
            self.let_go(Some(new));
        }
    }
    /// Deletes a file. It is gone when this returns, and so is its content, but for whoever reads it just now. In a bucket that keeps
    /// versions it becomes an old one.
    pub fn remove(&mut self, bucket: &str, key: &str) -> Res<Option<Card>> {
        self.remove_if(bucket, key, EMPTY)
    }
    /// The same, but only if its card has these fields too.
    pub fn remove_if(&mut self, bucket: &str, key: &str, old: &[u8]) -> Res<Option<Card>> {
        self.made = None;
        let (_bucket, keep) = self.enter_bucket(bucket)?;
        if keep != Keep::Never {
            let done = self.hide(bucket, &[key], old, keep)?.pop().flatten();
            return Ok(done.and_then(|(was, id)| {
                self.made = Some(id);
                was
            }));
        }
        let _told = events::before(self, bucket, &[(key, None)]);
        let r = self.write(|o| {
            o.str("findAndModify", OBJECTS);
            o.doc("query", &place_if(bucket, key, old));
            o.bool("remove", true);
        })?;
        let was = removed(&r);
        if was.is_some() {
            self.changed(was.as_ref(), None);
        }
        self.let_go(was.as_ref());
        Ok(was)
    }
    /// Deletes many files of a bucket with few writes, as each write waits for the disk. For each key the version that says that it is
    /// gone, if the bucket keeps versions, or why it could not be deleted. A file that was not there is gone too.
    pub fn remove_all(&mut self, bucket: &str, keys: &[&str]) -> Vec<Res<Option<String>>> {
        // (one that got another name after its card was read would lose its content)
        let _names: Vec<_> = keys.iter().map(|k| uploads::hold_place(bucket, k, false)).collect();
        let (_bucket, keep) = match self.enter_bucket(bucket) {
            Ok(b) => b,
            Err(e) => return keys.iter().map(|_| Err(e.clone())).collect(),
        };
        if keep != Keep::Never {
            return self.hide_all(bucket, keys, keep);
        }
        let mut all: Vec<Option<Err>> = keys.iter().map(|_| None).collect();
        let (mut i, mut nothing) = (0, vec![]);
        while i < keys.len() {
            // the cards of files with very many parts are large: fewer of them at a time
            let (mut some, mut pieces) = (vec![], 0);
            while i < keys.len() && pieces < MOST_PIECES {
                match self.card(bucket, keys[i]) {
                    Ok(Some(c)) => {
                        pieces += c.pieces.len();
                        some.push((i, c));
                    }
                    Ok(None) => nothing.push(i),
                    Err(e) => all[i] = Some(e),
                }
                i += 1;
            }
            self.remove_these(&some, &mut all);
        }
        if !nothing.is_empty()
            && let Err(e) = self.confirm()
        {
            nothing.into_iter().for_each(|i| all[i] = Some(e.clone()));
        }
        all.into_iter().map(|e| e.map_or(Ok(None), Err)).collect()
    }
    /// Deletes files with these cards in one write, if they still have this content. One that was replaced meanwhile was deleted before
    /// that, so to speak: its old content is gone, and the new one stays.
    fn remove_these(&mut self, some: &[(usize, Card)], all: &mut [Option<Err>]) {
        if some.is_empty() {
            return;
        }
        // (they are all of one bucket)
        let _told = events::before(self, &some[0].1.bucket, &some.iter().map(|(_, c)| (&c.key[..], None)).collect::<Vec<_>>());
        let one = |c: &Card| {
            let same = doc(|o| c.put_content(o));
            doc(|o| {
                o.doc("q", &place_if(&c.bucket, &c.key, &same));
                o.i32("limit", 1);
            })
        };
        let r = self.ask(|o| {
            o.str("delete", OBJECTS);
            o.raw(ARRAY, b"deletes", &V::array(some.iter().map(|(_, c)| V::own(DOC, one(c)))).b);
            o.bool("ordered", false);
            safe(o);
        });
        let fault_of = |e: &[u8]| fault(opt_int(e, "code", 1) as i32, opt_str(e, "errmsg").unwrap_or(""));
        // (what the other members haven't confirmed is told for each: it may come back)
        let whole = r.as_ref().map_or_else(|e| Some(e.clone()), |r| get(r, b"writeConcernError").map(|e| fault_of(e.v)));
        some.iter().for_each(|(i, _)| all[*i] = whole.clone());
        for e in r.iter().filter_map(|r| get(r, b"writeErrors")).flat_map(|e| e.items()) {
            if let Some((i, _)) = some.get(opt_int(e.v, "index", -1) as usize) {
                all[*i] = Some(fault_of(e.v));
            }
        }
        some.iter().filter(|(i, _)| all[*i].is_none()).for_each(|(_, c)| self.changed(Some(c), None));
        let gone: Vec<Id> = some.iter().filter(|(i, c)| all[*i].is_none() && self.end_with(c)).flat_map(|(_, c)| c.ids()).collect();
        self.drop_blobs(&gone);
        let far: Vec<&str> = some.iter().filter(|(i, _)| all[*i].is_none()).filter_map(|(_, c)| c.far.as_ref()).map(|f| &f.name[..]).collect();
        self.not_needed(&far);
    }
    fn let_go(&mut self, card: Option<&Card>) {
        // (what goes here may be an old version, which `changed` isn't told of)
        card.iter().for_each(|c| room::freed(&self.srv, &c.bucket));
        if let Some(c) = card.filter(|c| self.end_with(c)) {
            self.drop_blobs(&c.ids());
            self.not_needed(&c.far.iter().map(|f| &f.name[..]).collect::<Vec<_>>());
        }
    }
    /// Lets blobs go that no card names any more, here and on the other members.
    ///
    /// In a replica set this may be done as soon as `write` has said that all went well: a majority has the change then, so no member
    /// that becomes primary can go back to a card that names them. After an error nobody knows that, and they have to stay.
    pub fn drop_blobs(&self, ids: &[Id]) {
        // where changes are backed up, a member that was away still has to fetch what they name: the sweep takes these later
        if self.blobs().is_heir() && self.srv.repl.as_ref().is_some_and(|r| r.several()) {
            others::waiting::add(&self.srv, ids);
        } else {
            self.blobs().remove(ids);
        }
        others::dropped(&self.srv, ids);
    }
    /// The bytes from..to of a file. None: a part of it is not here. That happens when the file was replaced or deleted after its card
    /// was read, so whoever gets None reads the card once more. If it was moved, and the storage that it is in doesn't give it, the first
    /// read says so.
    pub fn read(&self, card: &Card, from: u64, to: u64) -> Option<Box<dyn Read + Send>> {
        self.open(card, from, to).unwrap_or_else(|e| Some(Box::new(Fails(e.msg.to_string()))))
    }
    /// The same, but an error says at once that the storage which the file was moved to doesn't give it.
    pub fn open(&self, card: &Card, from: u64, to: u64) -> Res<Option<Box<dyn Read + Send>>> {
        match &card.far {
            Some(_) if from >= to => Ok(Some(Box::new(io::empty()))),
            Some(f) => tiers::read(&self.srv, card, f, from, to),
            None => Ok(self.read_here(card, from, to)),
        }
    }
    fn read_here(&self, card: &Card, from: u64, to: u64) -> Option<Box<dyn Read + Send>> {
        let (mut at, mut all) = (0, Vec::with_capacity(1));
        for p in &card.pieces {
            let end = at + p.len;
            if from < end && at < to {
                let (a, b) = (from.max(at) - at, to.min(end) - at);
                all.push(Box::new(others::read(&self.srv, &p.id, a, b)?) as Box<dyn Read + Send>);
            }
            at = end;
        }
        (to <= at).then(|| Box::new(InTurn(all.into())) as _)
    }
    /// Copies the bytes from..to of a file into a blob of its own, since a blob belongs to one file. Its MD5, too. Nothing to copy: no
    /// blob. An error with the code NO_MATCHING_DOCUMENT: the file was replaced or deleted meanwhile, so read its card once more.
    /// `sees` gets all bytes on their way, for a checksum.
    pub fn copy_content(&self, card: &Card, from: u64, to: u64, mut sees: Option<&mut dyn FnMut(&[u8])>) -> Res<(Vec<Piece>, [u8; 16])> {
        // that of a whole file is known, and it takes longer to reckon than all else
        let known = card.md5().filter(|_| (from, to) == (0, card.size));
        if let (Some(md5), None, None, [p]) = (known, &sees, &card.far, &card.pieces[..])
            && p.len == card.size
            && let Some((id, len)) = self.blobs().copy(&p.id)?
        {
            return Ok((vec![Piece { id, len }], md5));
        }
        let mut source = self.open(card, from, to)?.ok_or_else(|| fault(NO_MATCHING_DOCUMENT, "the content of this file is not here"))?;
        let (mut blob, mut md5, mut b) = (self.blobs().begin(), Md5::new(), vec![0; COPIED.min((to - from) as usize)]);
        let mut left = to - from;
        while left > 0 {
            let most = b.len().min(left.min(1 << 30) as usize);
            let n = source.read(&mut b[..most])?;
            if n == 0 {
                return err(DAMAGED, "the content of this file is shorter than its card says");
            }
            if known.is_none() {
                md5.add(&b[..n]);
            }
            if let Some(f) = &mut sees {
                f(&b[..n]);
            }
            blob.add(&b[..n])?;
            left -= n as u64;
        }
        let pieces = if to == from { vec![] } else { vec![blob.finish().map(|(id, len)| Piece { id, len })?] };
        Ok((pieces, known.unwrap_or_else(|| md5.done())))
    }
}
/// For tests: a server that is told to dies after one of so many writes, so that all changes that take several are cut off everywhere.
fn cut() {
    if cfg!(debug_assertions)
        && let Some(n) = std::env::var("KALKIDB_FILES_CUT").ok().and_then(|n| n.parse::<u64>().ok())
        && random_u64().is_multiple_of(n.max(1))
    {
        std::process::abort();
    }
}
/// A session with the server's own rights.
fn own(srv: &Server) -> Session {
    let mut sess = run::session(srv, "KalkiDB files", &run::here(), None);
    auth::be_member(&mut sess);
    sess
}
/// See Files::ask.
fn ask(srv: &Server, sess: &mut Session, f: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<u8>> {
    let body = doc(|o| {
        f(o);
        // (a member that is not primary shows what it has, which may be a little old)
        o.doc("$readPreference", &doc(|o| o.str("mode", "primaryPreferred")));
        o.str("$db", DB);
    });
    // What a card says is stored again when it changes, and tells which content is still in use. One that is damaged can be replaced or deleted
    // all the same: it was asked for by its name.
    let _how = (work::Careful::on(), work::Named::is(true));
    run::ask(srv, sess, &body)
}
/// A write with this is on disk on a majority of the members when its reply comes, or the reply says that they haven't confirmed it.
fn safe(o: &mut Vec<u8>) {
    o.doc(
        "writeConcern",
        &doc(|o| {
            o.str("w", "majority");
            o.bool("j", true);
            o.i32("wtimeout", CONFIRMED_IN);
        }),
    );
}
/// The card that findAndModify has replaced or deleted.
fn removed(reply: &[u8]) -> Option<Card> {
    get(reply, b"value").filter(|v| v.t == DOC).and_then(|v| Card::read(v.v))
}
/// The filter for one file whose card has these fields, too.
fn place_if(bucket: &str, key: &str, old: &[u8]) -> Vec<u8> {
    let mut filter = place(bucket, key);
    filter.pop();
    filter.extend_from_slice(&old[4..]);
    let n = filter.len() as u32;
    filter[..4].copy_from_slice(&n.to_le_bytes());
    filter
}
/// The filter for one file.
pub fn place(bucket: &str, key: &str) -> Vec<u8> {
    doc(|o| {
        o.str("b", bucket);
        o.str("k", key);
    })
}
/// Content that can't be had, for this reason.
struct Fails(String);
impl Read for Fails {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other(self.0.clone()))
    }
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

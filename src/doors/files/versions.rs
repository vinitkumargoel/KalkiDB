//! Versions of files. In a bucket that keeps them, a file that is replaced or deleted goes to the collection VERSIONS, and its content stays.
//!
//! The file that is there now has its card in OBJECTS, as in any bucket. VERSIONS has the older ones, and marks: a card without content that
//! says that the file was deleted then. Each has a number, its order, that grows within a key.
//!
//! A change touches both collections, and can be cut off between any two writes. So one write decides, always one to the card in OBJECTS (or
//! to VERSIONS, where the key has no card), and what the others leave behind has no meaning, by these rules:
//! - Where a key has a card in OBJECTS, only versions with a lower order count, and none with the same id. The others are the double of that
//!   card, which was written before the card itself went, or a mark whose file has not been deleted after all.
//! - A version that is `ENDING` (x: 2) doesn't count at all. It is the double of a card that is being deleted for good.
//! - Where a key has no card in OBJECTS, its newest version is a mark.
//!
//! Before a key is changed, `settle` takes away what has no meaning. All changes of a key come one after the other (`hold_keys`). Only the
//! primary writes, so it is enough to see to that in this process.
//!
//! The double of a version that has become the current file again stays: tend.rs needs it.
use super::describe::changed;
use super::list::{FEW, MANY, Start, card as light, gate, range};
use super::locks::Lock;
use super::{BUCKETS, Card, DB, Far, Files, OBJECTS, Piece, VERSIONS, Wanted, copies, events, locks, place_if, removed, uploads};
use crate::base::chance::random_u64;
use crate::base::clock::dated;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::storage::blobs::Id;
use crate::types::bson::*;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The setting of a bucket.
const SETTING: &str = "versions";
/// The field x of a version. Its file has the id "null", and is about to be replaced by another one that has it.
const LEAVING: i32 = 1;
/// It is the double of a card that is deleted for good.
const ENDING: i32 = 2;
/// The field of a version that is the current file again.
pub(super) const DOUBLE: &str = "now";
/// So many files are deleted with one write.
const AT_ONCE: usize = 100;
/// So often is a change tried again when something else has changed the card in between.
const TRIES: usize = 20;
/// The same for a change of what is known of a file. It is short, so others get through as often.
const TRIES_TO_CHANGE: usize = 100;

/// Does a bucket keep files that are replaced and deleted?
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Keep {
    /// It never did.
    Never,
    On,
    /// Not any more. Those that it has stay. New files have the id "null", and replace the one that has it.
    Paused,
}
impl Keep {
    /// As the document of a bucket says.
    pub fn of(bucket: &[u8]) -> Keep {
        match opt_str(bucket, SETTING) {
            None => Keep::Never,
            Some("on") => Keep::On,
            Some(_) => Keep::Paused,
        }
    }
}
/// A file in a list of versions.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    /// Without what a list doesn't show, as in a Listing. If it is `gone`, it says that the file was deleted then.
    pub card: Card,
    /// It is the newest one of its key.
    pub latest: bool,
}
#[derive(Default, Debug)]
pub struct Versions {
    /// By key, and for each key the newest first.
    pub all: Vec<Version>,
    /// The beginnings that keys have in common, each once.
    pub groups: Vec<String>,
    /// There are more: what `after` has to be for them.
    pub next: Option<(String, String)>,
}

// ---- one at a time ----

static KEYS: [Mutex<()>; 256] = [const { Mutex::new(()) }; 256];
/// While this is held, nobody else changes these files, in a bucket that keeps versions. Whoever has a bucket too has it first.
fn hold_keys(bucket: &str, keys: &[&str]) -> Vec<MutexGuard<'static, ()>> {
    let seed = hash_bytes(0, bucket.as_bytes());
    let mut all: Vec<usize> = keys.iter().map(|k| hash_bytes(seed, k.as_bytes()) as usize % KEYS.len()).collect();
    // (all have the same order, so nobody waits for one who waits for him)
    all.sort_unstable();
    all.dedup();
    all.into_iter().map(|i| KEYS[i].lock().unwrap_or_else(PoisonError::into_inner)).collect()
}

// ---- its documents ----

/// A new id. It begins with the order, for lists that go on behind it.
fn new_id(order: i64) -> String {
    format!("{order:010x}{:016x}{:06x}", random_u64(), random_u64() >> 40)
}
/// Is this one of ours? Any other is no version of any file.
pub fn is_id(v: &str) -> bool {
    v.is_empty() || v == "null" || v.len() == 32 && v.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
/// As it stands in a document.
fn own(v: &str) -> &str {
    if v == "null" { "" } else { v }
}
fn less_than(order: i64) -> Vec<u8> {
    doc(|o| o.doc("o", &doc(|o| o.i64("$lt", order))))
}
fn with_id(v: &str) -> Vec<u8> {
    doc(|o| o.str("v", own(v)))
}
fn with_order(card: &Card) -> Vec<u8> {
    doc(|o| {
        o.str("v", &card.version);
        o.i64("o", card.order);
    })
}
/// The fields that only this card in OBJECTS has.
fn same(card: &Card) -> Vec<u8> {
    doc(|o| {
        o.str("e", &card.etag);
        o.date("at", card.at);
        card.put_content(o);
        if card.order != 0 {
            o.i64("o", card.order);
        }
    })
}
/// A card as it stands in VERSIONS: there `v` and `o` are always there.
fn as_version(card: &Card) -> Vec<u8> {
    let whole = card.write();
    doc(|o| {
        iter(&whole).filter(|e| !matches!(e.key, b"v" | b"o")).for_each(|e| o.el(&e));
        o.str("v", &card.version);
        o.i64("o", card.order);
        // when it was put here. So it is never the same as the document in its place, and other members see it come (replication/files.rs)
        o.date("put", dated());
    })
}
fn read(d: &[u8]) -> Res<Card> {
    Card::read(d).ok_or_else(|| fault(BAD_VALUE, "a version of this file can't be read"))
}
fn ends(d: &[u8]) -> bool {
    opt_int(d, "x", 0) == ENDING as i64
}
fn share(a: &Card, b: &Card) -> bool {
    a.pieces.iter().any(|p| b.pieces.iter().any(|q| q.id == p.id)) || a.far.as_ref().is_some_and(|f| b.far.as_ref().is_some_and(|g| g.name == f.name))
}
/// Does this version count beside the card that its key has in OBJECTS?
fn counts(v: &Card, now: Option<&Card>) -> bool {
    now.is_none_or(|n| v.order < n.order && v.version != n.version)
}

impl Files {
    /// Versions of one key that fit, the newest first.
    fn kept(&mut self, bucket: &str, key: &str, more: &[u8], most: usize) -> Res<Vec<Vec<u8>>> {
        self.find_versions(&place_if(bucket, key, more), false, most)
    }
    /// The same of any keys, in their order. `short`: without what a list doesn't show.
    fn find_versions(&mut self, filter: &[u8], short: bool, most: usize) -> Res<Vec<Vec<u8>>> {
        let r = self.ask(|o| {
            o.str("find", VERSIONS);
            o.doc("filter", filter);
            let newest_first = |o: &mut Vec<u8>| {
                o.i32("b", 1);
                o.i32("k", 1);
                o.i32("o", -1);
            };
            o.doc("sort", &doc(newest_first));
            if short {
                o.doc("projection", &doc(|o| ["h", "m", "s", "g", "c", "far.s"].iter().for_each(|k| o.i32(k, 0))));
            }
            o.i32("limit", most as i32);
            o.i32("batchSize", most as i32);
            o.bool("singleBatch", true);
        })?;
        Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect())
    }
    /// The newest version that counts, of a key without a card in OBJECTS, or with an order below this one.
    fn newest(&mut self, bucket: &str, key: &str, below: Option<i64>) -> Res<Option<Card>> {
        let more = below.map_or(EMPTY.to_vec(), less_than);
        self.kept(bucket, key, &more, 3)?.iter().find(|d| !ends(d)).map(|d| read(d)).transpose()
    }
    /// Puts these in the place of what has their ids. `last`: no other write follows that is waited for.
    fn put_kept(&mut self, all: &[Card], last: bool) -> Res<()> {
        if all.is_empty() {
            return Ok(());
        }
        let one = |c: &Card| {
            doc(|o| {
                o.doc("q", &place_if(&c.bucket, &c.key, &with_id(&c.version)));
                o.doc("u", &as_version(c));
                o.bool("upsert", true);
            })
        };
        let f = |o: &mut Vec<u8>| {
            o.str("update", VERSIONS);
            o.raw(ARRAY, b"updates", &V::array(all.iter().map(|c| V::own(DOC, one(c)))).b);
        };
        if last { self.write(f) } else { self.write_first(f) }.map(|_| ())
    }
    /// Sets the field x of a version.
    fn mark(&mut self, card: &Card, x: i32) -> Res<()> {
        let one = doc(|o| {
            o.doc("q", &place_if(&card.bucket, &card.key, &with_order(card)));
            o.doc("u", &doc(|o| o.doc("$set", &doc(|o| o.i32("x", x)))));
        });
        self.write_first(|o| {
            o.str("update", VERSIONS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })?;
        Ok(())
    }
    /// This version is the current file again. Its document stays as the double of the card, and whoever counts versions leaves it out
    /// (numbers.rs). `put_kept` takes that back when the card becomes an old version once more.
    fn is_double(&mut self, card: &Card) {
        let one = doc(|o| {
            o.doc("q", &place_if(&card.bucket, &card.key, &with_order(card)));
            o.doc("u", &doc(|o| o.doc("$set", &doc(|o| o.bool(DOUBLE, true)))));
        });
        // (if this fails, a count is too high for a while, and nothing else)
        _ = self.write(|o| {
            o.str("update", VERSIONS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        });
    }
    /// Deletes the document of a version, and lets its content go, but for what `now` needs.
    fn discard(&mut self, card: &Card, now: Option<&Card>) -> Res<()> {
        if let Some(n) = now.filter(|n| share(n, card)) {
            // (it got new headers only. The document stays, as that of a double: tend.rs may be on its way from the one to the other)
            self.put_kept(std::slice::from_ref(n), true)?;
            self.is_double(n);
            return Ok(());
        }
        self.delete(VERSIONS, &place_if(&card.bucket, &card.key, &with_order(card)), 1)?;
        self.let_go(Some(card));
        Ok(())
    }
    /// Takes away what a change that was cut off has left of a key, whose card in OBJECTS is `now`. Gives the order of the newest version.
    fn settle(&mut self, bucket: &str, key: &str, now: Option<&Card>) -> Res<i64> {
        let Some(now) = now else {
            loop {
                let Some(d) = self.kept(bucket, key, EMPTY, 1)?.pop() else { return Ok(0) };
                let c = read(&d)?;
                if ends(&d) {
                    self.discard(&c, None)?;
                } else if c.gone {
                    return Ok(c.order);
                } else {
                    // the file was deleted, but the mark that says so was not written any more (`hide`)
                    let mark = Card { version: new_id(c.order + 1), order: c.order + 1, ..mark_for(bucket, key) };
                    self.put_kept(&[mark], true)?;
                }
            }
        };
        let newer = doc(|o| o.doc("o", &doc(|o| o.i64("$gte", now.order))));
        let mut wrong = self.kept(bucket, key, &newer, MANY)?;
        if now.version.is_empty() {
            let older = doc(|o| {
                o.str("v", "");
                o.doc("o", &doc(|o| o.i64("$lt", now.order)));
            });
            wrong.extend(self.kept(bucket, key, &older, 1)?);
        }
        for d in wrong {
            let c = read(&d)?;
            if (c.order, &c.version) != (now.order, &now.version) {
                self.discard(&c, Some(now))?;
            }
        }
        Ok(now.order)
    }
    /// The same for a key that tend.rs has found a mark of.
    pub(super) fn heal(&mut self, bucket: &str, key: &str) -> Res<()> {
        let _key = hold_keys(bucket, &[key]);
        let now = self.card(bucket, key)?;
        self.settle(bucket, key, now.as_ref())?;
        // (what is still marked stays: nothing came of the change)
        let one = doc(|o| {
            o.doc("q", &place_if(bucket, key, &marked()));
            o.doc("u", &doc(|o| o.doc("$unset", &doc(|o| o.i32("x", 1)))));
            o.bool("multi", true);
        });
        self.write(|o| {
            o.str("update", VERSIONS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })?;
        Ok(())
    }
    /// The same for a bucket that is to be deleted, so that nothing without a meaning keeps it.
    pub(super) fn settle_bucket(&mut self, bucket: &str) -> Res<()> {
        let left = doc(|o| {
            o.str("b", bucket);
            o.i32("x", ENDING);
        });
        if self.find_one(OBJECTS, &doc(|o| o.str("b", bucket)))?.is_some() {
            return Ok(());
        }
        while let Some(d) = self.find_one(VERSIONS, &left)? {
            self.heal(bucket, opt_str(&d, "k").unwrap_or(""))?;
        }
        Ok(())
    }

    // ---- the setting ----

    /// Does this bucket keep versions? An error with NS_NOT_FOUND: there is no such bucket.
    pub fn keeps(&mut self, bucket: &str) -> Res<Keep> {
        self.bucket(bucket)?.map_or_else(|| err(NS_NOT_FOUND, "there is no bucket with this name"), |b| Ok(Keep::of(&b)))
    }

    /// An error if there is no collection of versions. Where a bucket keeps versions it was lost then, and nobody may write to it: that would
    /// make a new one, and the sweep, which stops for a missing one only, would take the content of all that the old one had.
    pub(super) fn versions_there(&self) -> Res<()> {
        match self.srv.db.coll(&format!("{DB}.{VERSIONS}"))? {
            Some(_) => Ok(()),
            None => err(INTERNAL_ERROR, &format!("{DB} lacks its collection {VERSIONS}, so no file of a bucket that keeps versions can be changed")),
        }
    }

    /// Sees to it that there is a place for versions, before the first bucket says that it keeps them.
    pub(super) fn prepare_versions(&mut self) -> Res<()> {
        let index = |name: &str, last: &str, way: i32, unique: bool| {
            let keys = |o: &mut Vec<u8>| {
                o.i32("b", 1);
                o.i32("k", 1);
                o.i32(last, way);
            };
            let whole = |o: &mut Vec<u8>| {
                o.doc("key", &doc(keys));
                o.str("name", name);
                o.bool("unique", unique);
            };
            V::own(DOC, doc(whole))
        };
        // (first the collection: a bucket with versions and no such collection means that it was lost, and then nothing is swept)
        if self.find_one(BUCKETS, &doc(|o| o.doc(SETTING, &doc(|o| o.bool("$exists", true)))))?.is_some() {
            self.versions_there()?;
        }
        self.write(|o| {
            o.str("createIndexes", VERSIONS);
            o.raw(ARRAY, b"indexes", &V::array([index("place", "v", 1, true), index("newest", "o", -1, false)]).b);
        })?;
        Ok(())
    }
    /// Has a bucket keep the files that are replaced and deleted from now on, or keep no more of them. False: there is no such bucket. An error
    /// with NEEDS_VERSIONS: it has locked files, and what they were would be lost.
    pub fn set_versions(&mut self, bucket: &str, on: bool) -> Res<bool> {
        self.prepare_versions()?;
        // whoever stores or deletes a file has the bucket until he is done, so nobody goes on as if nothing had changed
        let _alone = gate(bucket).write().unwrap_or_else(PoisonError::into_inner);
        if !on && self.bucket(bucket)?.is_some_and(|b| locks::has(&b)) {
            return err(locks::NEEDS_VERSIONS, "A bucket with locked files has to keep versions: they can't be paused.");
        }
        self.set_bucket(bucket, SETTING, Some(V::str(if on { "on" } else { "paused" })))
    }

    // ---- changes ----

    /// What put_if (`old`: the fields that the card there has to have) and put_new (None) do in a bucket that keeps versions.
    pub(super) fn put_version(&mut self, card: &Card, old: Option<&[u8]>, keep: Keep) -> Res<bool> {
        let (bucket, key) = (&card.bucket[..], &card.key[..]);
        let _key = hold_keys(bucket, &[key]);
        for _ in 0..TRIES {
            let now = self.card_if(bucket, key, old.unwrap_or(EMPTY))?;
            if if old.is_none() { now.is_some() } else { now.is_none() && !old.is_none_or(is_empty) } {
                return Ok(false);
            }
            let order = self.settle(bucket, key, now.as_ref())? + 1;
            let new = Card { order, version: if keep == Keep::On { new_id(order) } else { String::new() }, gone: false, ..card.clone() };
            let stays = now.as_ref().filter(|n| !(new.version.is_empty() && n.version.is_empty()));
            if stays.is_some_and(|n| share(n, card)) {
                return Ok(false); // two versions can't have the same content: whoever only wants new headers has to copy it
            }
            self.put_kept(stays.map(std::slice::from_ref).unwrap_or_default(), false)?;
            let null = if new.version.is_empty() { self.kept(bucket, key, &with_id(""), 1)?.pop().map(|d| read(&d)).transpose()? } else { None };
            // (a bucket with locks gives each file an id of its own, so neither of these can be locked. If it is, it stays)
            for c in null.iter().chain(now.iter().filter(|n| new.version.is_empty() && n.version.is_empty())) {
                locks::check(c, false)?;
            }
            if let Some(n) = &null {
                self.mark(n, LEAVING)?;
            }
            let _told = events::before(self, bucket, &[(key, Some(&new))]);
            // this decides. From here on there is no error: the file is stored
            if !self.replace(&new, now.as_ref())? {
                continue;
            }
            self.made = Some(new.version_id().into());
            self.changed(now.as_ref(), Some(&new));
            if let Some(n) = null {
                _ = self.discard(&n, Some(&new)); // (or `heal` does)
            }
            if let Some(was) = now.filter(|n| new.version.is_empty() && n.version.is_empty()) {
                self.let_go(Some(&was.without(&new)));
            }
            return Ok(true);
        }
        err(WRITE_CONFLICT, "The file was changed again and again meanwhile. Try again")
    }
    /// Puts a card in the place of the one that is there now, or where there is none. False: that has changed.
    fn replace(&mut self, new: &Card, now: Option<&Card>) -> Res<bool> {
        let doc_of = new.write();
        let r = match now {
            Some(n) => self.write(|o| {
                o.str("findAndModify", OBJECTS);
                o.doc("query", &place_if(&n.bucket, &n.key, &same(n)));
                o.doc("update", &doc_of);
            }),
            None => self.write(|o| {
                o.str("insert", OBJECTS);
                o.raw(ARRAY, b"documents", &V::array([V::own(DOC, doc_of.clone())]).b);
            }),
        };
        match r {
            Err(e) if e.code == DUP => Ok(false),
            Err(e) => Err(e),
            Ok(r) => Ok(now.is_none() || removed(&r).is_some()),
        }
    }
    /// What remove_all does in a bucket that keeps versions.
    pub(super) fn hide_all(&mut self, bucket: &str, keys: &[&str], keep: Keep) -> Vec<Res<Option<String>>> {
        let (mut all, mut i) = (Vec::with_capacity(keys.len()), 0);
        while i < keys.len() {
            // (a key that comes twice is deleted twice)
            let mut n = 1;
            while i + n < keys.len() && n < AT_ONCE && !keys[i..i + n].contains(&keys[i + n]) {
                n += 1;
            }
            match self.hide(bucket, &keys[i..i + n], EMPTY, keep) {
                Ok(done) => all.extend(done.into_iter().map(|d| Ok(d.map(|d| d.1)))),
                Err(e) => all.extend((0..n).map(|_| Err(e.clone()))),
            }
            i += n;
        }
        all
    }
    /// Deletes files, each key once, so that they become old versions. For each the card that was there, and the id of the mark that says
    /// that it is gone, which there is also for a file that was not there. None: it is not as `old` wants it, and nothing was done.
    pub(super) fn hide(&mut self, bucket: &str, keys: &[&str], old: &[u8], keep: Keep) -> Res<Vec<Option<(Option<Card>, String)>>> {
        let _keys = hold_keys(bucket, keys);
        let (mut all, mut put, mut late, mut go, mut going) = (vec![], vec![], vec![], vec![], vec![]);
        for key in keys {
            let now = self.card_if(bucket, key, old)?;
            if now.is_none() && !is_empty(old) {
                all.push(None);
                continue;
            }
            let order = self.settle(bucket, key, now.as_ref())? + 1;
            let version = if keep == Keep::On { new_id(order) } else { String::new() };
            let mark = Card { version, order, ..mark_for(bucket, key) };
            let mut double = false;
            if mark.version.is_empty()
                && let Some(d) = self.kept(bucket, key, &with_id(""), 1)?.pop()
            {
                let null = read(&d)?;
                locks::check(&null, false)?;
                // The mark takes its place. But the double of the card has to be there for as long as that is (tend.rs)
                double = now.as_ref().is_some_and(|n| n.version.is_empty());
                if double {
                    self.mark(&null, ENDING)?;
                }
                go.push(null);
            }
            if let Some(n) = &now {
                if mark.version.is_empty() && n.version.is_empty() {
                    locks::check(n, false)?;
                }
                going.push(place_if(bucket, key, &same(n)));
                if mark.version.is_empty() && n.version.is_empty() { &mut go } else { &mut put }.push(n.clone());
            }
            all.push(Some((now, mark.version_id().into())));
            if double { &mut late } else { &mut put }.push(mark);
        }
        let gone: Vec<_> = keys.iter().zip(&all).filter(|(_, a)| a.as_ref().is_some_and(|a| a.0.is_some())).map(|(k, _)| (*k, None)).collect();
        let _told = events::before(self, bucket, &gone);
        self.put_kept(&put, going.is_empty())?;
        if !going.is_empty() {
            let one = |q: &Vec<u8>| {
                doc(|o| {
                    o.doc("q", q);
                    o.i32("limit", 1);
                })
            };
            let r = self.write(|o| {
                o.str("delete", OBJECTS);
                o.raw(ARRAY, b"deletes", &V::array(going.iter().map(|q| V::own(DOC, one(q)))).b);
            })?;
            if opt_int(&r, "n", 0) != going.len() as i64 {
                return err(WRITE_CONFLICT, "A file was changed meanwhile. Try again");
            }
        }
        self.put_kept(&late, true)?;
        for (was, _) in all.iter().flatten() {
            if was.is_some() {
                self.changed(was.as_ref(), None);
            }
        }
        go.iter().for_each(|c| self.let_go(Some(c)));
        Ok(all)
    }
    /// Deletes one version for good, a file or a mark. Was it the newest, then the one before it is there again. None: there is no such version.
    /// `fits`: is it as whoever deletes it wants it? If not, nothing is done, and that is None too. It is asked when nobody else can change the
    /// file any more. An error with LOCKED: it is locked, and stays (locks.rs).
    pub fn remove_version(&mut self, bucket: &str, key: &str, v: &str, fits: &dyn Fn(&Card) -> bool) -> Res<Option<Card>> {
        self.remove_version_past(bucket, key, v, fits, false)
    }
    /// The same. `past`: also one with a lock of the mode governance. Only for who may do that, and has said that he means to.
    pub fn remove_version_past(&mut self, bucket: &str, key: &str, v: &str, fits: &dyn Fn(&Card) -> bool, past: bool) -> Res<Option<Card>> {
        self.made = None;
        let _bucket = self.hold_bucket(bucket)?;
        let _key = hold_keys(bucket, &[key]);
        for _ in 0..TRIES {
            let now = self.card(bucket, key)?;
            self.settle(bucket, key, now.as_ref())?;
            if let Some(n) = now.filter(|n| n.version == own(v)) {
                if !fits(&n) {
                    return Ok(None);
                }
                // (whoever locks it has the key, too: so it is still as it was read)
                locks::check(&n, past)?;
                if self.end_newest(&n)? {
                    return Ok(Some(n));
                }
                continue;
            }
            return self.end_kept(bucket, key, v, EMPTY, fits, past, true);
        }
        err(WRITE_CONFLICT, "The file was changed again and again meanwhile. Try again")
    }
    /// The same, but only for an old version, or a mark, whose document has these fields too. False: there is none, or it is locked, and nothing
    /// was done.
    pub fn remove_old(&mut self, bucket: &str, key: &str, v: &str, old: &[u8]) -> Res<bool> {
        self.made = None;
        let _bucket = self.hold_bucket(bucket)?;
        let _key = hold_keys(bucket, &[key]);
        let now = self.card(bucket, key)?;
        self.settle(bucket, key, now.as_ref())?;
        if now.is_some_and(|n| n.version == own(v)) {
            return Ok(false);
        }
        match self.end_kept(bucket, key, v, old, &|_| true, false, false) {
            Err(e) if e.code == locks::LOCKED => Ok(false),
            r => Ok(r?.is_some()),
        }
    }
    /// Deletes the file that is there now for good. False: it has changed meanwhile.
    fn end_newest(&mut self, now: &Card) -> Res<bool> {
        let next = self.newest(&now.bucket, &now.key, Some(now.order))?.filter(|n| !n.gone);
        // (its double, if it has one, must not become the newest version when the card is gone)
        let double = self.kept(&now.bucket, &now.key, &with_order(now), 1)?.pop().is_some();
        if double {
            self.mark(now, ENDING)?;
        }
        let _told = events::before_end(self, now, next.as_ref());
        // this decides
        let done = match &next {
            Some(n) => self.replace(n, Some(now))?,
            None => {
                let r = self.write(|o| {
                    o.str("findAndModify", OBJECTS);
                    o.doc("query", &place_if(&now.bucket, &now.key, &same(now)));
                    o.bool("remove", true);
                })?;
                removed(&r).is_some()
            }
        };
        if done {
            next.iter().for_each(|n| self.is_double(n));
            self.changed(Some(now), next.as_ref());
            if double {
                _ = self.discard(now, None);
            } else {
                self.let_go(Some(now));
            }
        }
        Ok(done)
    }
    /// Deletes an old version for good. The key is settled. `tell`: those that are told of deleted files hear of it (not for each that a rule
    /// deletes, as with S3: the file that is there now stays as it is). `past`: see `remove_version_past`.
    #[allow(clippy::too_many_arguments)]
    fn end_kept(&mut self, bucket: &str, key: &str, v: &str, old: &[u8], good: &dyn Fn(&Card) -> bool, past: bool, tell: bool) -> Res<Option<Card>> {
        let mut fits = with_id(v);
        fits.pop();
        fits.extend_from_slice(&old[4..]);
        let n = fits.len() as u32;
        fits[..4].copy_from_slice(&n.to_le_bytes());
        let Some(d) = self.kept(bucket, key, &fits, 1)?.pop() else {
            self.confirm()?;
            return Ok(None);
        };
        let c = read(&d)?;
        if !good(&c) {
            return Ok(None);
        }
        locks::check(&c, past)?;
        // was it the mark that hides the file before it? Then that one comes back, and this decides
        if c.gone
            && self.card(bucket, key)?.is_none()
            && self.newest(bucket, key, None)?.is_some_and(|n| n.order == c.order)
            && let Some(next) = self.newest(bucket, key, Some(c.order))?.filter(|n| !n.gone)
        {
            let _told = events::before(self, bucket, &[(key, Some(&next))]);
            if !self.replace(&next, None)? {
                return err(WRITE_CONFLICT, "The file was changed meanwhile. Try again");
            }
            self.is_double(&next);
            self.changed(None, Some(&next));
            _ = self.discard(&c, None); // (it doesn't count beside a card)
            return Ok(Some(c));
        }
        let _told = tell.then(|| events::before_end(self, &c, None));
        self.discard(&c, None)?;
        Ok(Some(c))
    }
    /// Changes what is known of a version, or without `v` of the file that is there now, but not its content nor its place: see `describe`.
    /// Gives the card as it is then. None: there is none, or it is a mark. The time of an older one stays.
    pub fn change_version(&mut self, bucket: &str, key: &str, v: Option<&str>, mut f: impl FnMut(&mut Card)) -> Res<Option<Card>> {
        self.change_card(bucket, key, v, &mut |c| changed(c, &mut f))
    }
    /// The same for anything that is known of it. `to` gives the card that it is to be, which has to have the same place and content.
    pub(super) fn change_card(&mut self, bucket: &str, key: &str, v: Option<&str>, to: &mut dyn FnMut(&Card) -> Res<Card>) -> Res<Option<Card>> {
        let _bucket = self.hold_bucket(bucket)?;
        let _key = hold_keys(bucket, &[key]);
        let d = self.bucket(bucket)?;
        let _copying = copies::before(self, d.as_deref(), bucket, [key].into_iter());
        // (only in a bucket that keeps no versions can anyone come between)
        for _ in 0..TRIES_TO_CHANGE {
            let now = self.card(bucket, key)?;
            self.settle(bucket, key, now.as_ref())?;
            if let Some(n) = now.filter(|n| v.is_none_or(|v| n.version == own(v))) {
                let new = to(&n)?;
                if n.lock.held && !new.lock.held {
                    copies::freed(self, d.as_deref(), key)?;
                }
                if self.write_difference(&n, &new)? {
                    return Ok(Some(new));
                }
                continue;
            }
            let Some(v) = v else { return Ok(None) };
            let Some(old) = self.kept(bucket, key, &with_id(v), 1)?.pop().map(|d| read(&d)).transpose()?.filter(|c| !c.gone) else { return Ok(None) };
            let new = Card { at: old.at, ..to(&old)? };
            self.put_kept(std::slice::from_ref(&new), true)?;
            return Ok(Some(new));
        }
        err(WRITE_CONFLICT, "The file was changed again and again meanwhile. Try again")
    }
    /// Says that the content of this file, or of this version of it, is in cheaper storage from now on (tiers/mover.rs), and changes nothing
    /// else. False: the file is gone or has other content now, and nothing was done. The old content stays, for the caller to let go. After
    /// an error it has to stay, too: something may still name it.
    pub(super) fn swap_content(&mut self, old: &Card, far: Far) -> Res<bool> {
        let (bucket, key) = (&old.bucket[..], &old.key[..]);
        // (whoever has read its card to delete it, or to give it another name, does that first)
        let _place = uploads::hold_place(bucket, key, true);
        let (_bucket, keep) = self.enter_bucket(bucket)?;
        let _key = hold_keys(bucket, &[key]);
        let is_it = |c: &Card| (&c.pieces, &c.far) == (&old.pieces, &old.far);
        let moved = |c: &Card| Card { pieces: vec![], far: Some(far.clone()), ..c.clone() };
        let now = self.card(bucket, key)?;
        if keep != Keep::Never {
            self.settle(bucket, key, now.as_ref())?;
        }
        if let Some(n) = now.filter(is_it) {
            let new = moved(&n);
            if !self.write_difference(&n, &new)? {
                return Ok(false);
            }
            if keep != Keep::Never && self.kept(bucket, key, &with_order(&n), 1)?.pop().is_some() {
                self.put_kept(std::slice::from_ref(&new), true)?;
                self.is_double(&new);
            }
            return Ok(true);
        }
        if keep == Keep::Never {
            return Ok(false);
        }
        let Some(v) = self.kept(bucket, key, &with_id(&old.version), 1)?.pop().map(|d| read(&d)).transpose()?.filter(|v| !v.gone && is_it(v)) else { return Ok(false) };
        self.put_kept(&[moved(&v)], true)?;
        Ok(true)
    }
    /// Makes an old version the newest one: a copy of it, as it stays where it is. None: there is no such file.
    pub fn bring_back(&mut self, bucket: &str, key: &str, v: &str) -> Res<Option<Card>> {
        for _ in 0..5 {
            let Some(old) = self.version(bucket, key, v)?.filter(|c| !c.gone) else { return Ok(None) };
            let (pieces, md5) = match self.copy_content(&old, 0, old.size, |_| {}) {
                Err(e) if e.code == NO_MATCHING_DOCUMENT => continue, // it has just been deleted
                r => r?,
            };
            // (one of the parts' checksums says nothing of a file in one part)
            let sums = old.sums.iter().filter(|s| !s.1.contains('-')).cloned().collect();
            let new = Card { at: dated(), etag: hex(&md5), sums, part_sums: vec![], pieces, far: None, lock: Lock::default(), ..old };
            return match self.put(&new) {
                Ok(()) => Ok(Some(Card { version: self.made.clone().map_or(String::new(), |v| own(&v).into()), ..new })),
                Err(e) => {
                    self.let_go_unless_unclear(&new);
                    Err(e)
                }
            };
        }
        err(WRITE_CONFLICT, "The file was changed again and again meanwhile. Try again")
    }

    // ---- looking ----

    /// One version of a file, also the one that is there now, and also a mark (`gone`). None: there is none with this id.
    pub fn version(&mut self, bucket: &str, key: &str, v: &str) -> Res<Option<Card>> {
        // (in this order, as in a list: a card goes to the versions before it leaves its place)
        let now = self.card(bucket, key)?;
        if now.as_ref().is_some_and(|n| n.version == own(v)) {
            return Ok(now);
        }
        let d = self.kept(bucket, key, &with_id(v), 1)?.pop().filter(|d| !ends(d));
        Ok(d.map(|d| read(&d)).transpose()?.filter(|c| counts(c, now.as_ref())))
    }
    /// The mark that says that this file, which is not there, was deleted. None: it never was there, or no versions of it are.
    pub fn mark_of(&mut self, bucket: &str, key: &str) -> Res<Option<Card>> {
        Ok(self.newest(bucket, key, None)?.filter(|c| c.gone))
    }
    /// The versions of this file that name one of these blobs, if there are any.
    pub(super) fn naming(&mut self, bucket: &str, key: &str, ids: &[Id]) -> Res<Vec<Card>> {
        let named = doc(|o| o.doc("c.i", &doc(|o| o.raw(ARRAY, b"$in", &V::array(ids.iter().map(|i| V::new(OID, i))).b))));
        self.kept(bucket, key, &named, MANY)?.iter().map(|d| read(d)).collect()
    }
    /// The version of this file that was made of one of these pieces.
    pub fn version_of(&mut self, bucket: &str, key: &str, pieces: &[Piece]) -> Res<Option<Card>> {
        let ids: Vec<Id> = pieces.iter().map(|p| p.id).collect();
        Ok(self.naming(bucket, key, &ids)?.into_iter().next())
    }
    /// All versions of the files with this prefix, those that are there now included, by key and then the newest first. `after`: a key, and
    /// the id of its version that came last, or nothing for "after all of this key".
    pub fn versions(&mut self, bucket: &str, prefix: &str, after: Option<(&str, &str)>, most: usize) -> Res<Versions> {
        let (key, v) = after.unwrap_or_default();
        self.versions_in(bucket, &Wanted { prefix, delimiter: "", after: key, most }, v)
    }
    /// The same with groups. `v`: the version of the key `w.after` that came last, if it was one of its versions.
    pub fn versions_in(&mut self, bucket: &str, w: &Wanted, v: &str) -> Res<Versions> {
        let mut o = Versions::default();
        let mut from = w.begin();
        // a key of which some were in the last page, and the order of the last one
        let mut inside = None;
        if !v.is_empty() && w.after >= w.prefix && w.group(w.after).is_none_or(|g| g != w.after) {
            inside = self.order_of(bucket, w.after, v)?.map(|n| (w.after.to_string(), n));
        }
        let mut size = if w.delimiter.is_empty() { MANY } else { FEW };
        while o.next.is_none() && w.most > 0 {
            if let Some((key, below)) = inside.take() {
                let now = self.card(bucket, &key)?;
                let some = self.find_versions(&place_if(bucket, &key, &less_than(below)), true, MANY)?;
                // (the last one of the page before may have gone since, and the one before it is the file that is there now)
                if let Some(c) = now.as_ref().filter(|c| c.order < below)
                    && !o.push(Version { card: c.clone(), latest: true }, w.most)
                {
                    return Ok(o);
                }
                for c in some.iter().filter(|d| !ends(d)).map(|d| light(d)) {
                    let c = c?;
                    if counts(&c, now.as_ref()) && !o.push(Version { card: c, latest: false }, w.most) {
                        return Ok(o);
                    }
                }
                match some.last().filter(|_| some.len() == MANY) {
                    Some(d) => inside = Some((key, opt_int(d, "o", 0))),
                    None => from = Start::After(key),
                }
                continue;
            }
            if matches!(from, Start::End) {
                break;
            }
            // First the files, then the versions up to the last of them: what moves from the one to the other in between is seen
            let r = self.cards(bucket, w.prefix, &from, size)?;
            let files: Vec<Card> = get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| light(d.v)).collect::<Res<_>>()?;
            let end = files.last().filter(|_| files.len() == size).map(|c| c.key.clone());
            let filter = doc(|o| {
                o.str("b", bucket);
                let mut k = range(w.prefix, &from);
                if let Some(end) = &end {
                    k = doc(|o| {
                        iter(&k).for_each(|e| o.el(&e));
                        o.str("$lte", end);
                    });
                }
                o.doc("k", &k);
            });
            let some = self.find_versions(&filter, true, size)?;
            let last = some.last().filter(|_| some.len() == size).map(|d| (opt_str(d, "k").unwrap_or("").to_string(), opt_int(d, "o", 0)));
            let old: Vec<Card> = some.iter().filter(|d| !ends(d)).map(|d| light(d)).collect::<Res<_>>()?;
            let Some(new) = o.merge(files, old, last.as_ref().map(|l| &l.0[..]), w) else { return Ok(o) };
            // where it goes on
            let stop = last.as_ref().map(|l| &l.0).or(end.as_ref());
            match stop.map(|k| (k, w.group(k))) {
                None => break,
                Some((_, Some(g))) => from = Start::past(g),
                Some((k, None)) if last.is_none() => from = Start::After(k.clone()),
                Some(_) => inside = last,
            }
            size = if new * 2 > size { (size * 4).min(MANY) } else { FEW };
        }
        Ok(o)
    }
    /// The order of a version, for a list that goes on after it.
    fn order_of(&mut self, bucket: &str, key: &str, v: &str) -> Res<Option<i64>> {
        // (ids begin with it, so it is known of one that has gone since, too)
        if v.len() == 32 && is_id(v) {
            return Ok(i64::from_str_radix(&v[..10], 16).ok());
        }
        Ok(self.version(bucket, key, v)?.map(|c| c.order))
    }
}
impl Versions {
    fn len(&self) -> usize {
        self.all.len() + self.groups.len()
    }
    /// Adds one. False: there is no room for it, and the list ends with the one before it.
    fn push(&mut self, v: Version, most: usize) -> bool {
        if self.len() == most {
            self.end();
            return false;
        }
        self.all.push(v);
        true
    }
    fn end(&mut self) {
        let last = self.all.last().map(|v| (v.card.key.clone(), v.card.version_id().to_string()));
        // (a group is the last entry if it comes behind the last key)
        let group = self.groups.last().filter(|g| last.as_ref().is_none_or(|l| **g > l.0)).map(|g| (g.clone(), String::new()));
        self.next = group.or(last);
    }
    /// Adds files and old versions, both in their order, up to the key `last`. Gives how many entries that made. None: the page is full.
    fn merge(&mut self, files: Vec<Card>, old: Vec<Card>, last: Option<&str>, w: &Wanted) -> Option<usize> {
        let before = self.len();
        let (mut files, mut old) = (files.into_iter().peekable(), old.into_iter().peekable());
        loop {
            let key = match (files.peek(), old.peek()) {
                (Some(f), Some(v)) => f.key.as_str().min(&v.key),
                (Some(f), None) => &f.key,
                (None, Some(v)) => &v.key,
                (None, None) => break,
            }
            .to_string();
            if last.is_some_and(|l| &key[..] > l) {
                break;
            }
            let now = files.next_if(|f| f.key == key);
            let of_key: Vec<Card> = std::iter::from_fn(|| old.next_if(|v| v.key == key)).filter(|v| counts(v, now.as_ref())).collect();
            if let Some(g) = w.group(&key) {
                if now.is_none() && of_key.is_empty() || self.groups.last().is_some_and(|l| l == g) {
                    continue;
                }
                if self.len() == w.most {
                    self.end();
                    return None;
                }
                self.groups.push(g.into());
                continue;
            }
            for (i, card) in now.into_iter().chain(of_key).enumerate() {
                if !self.push(Version { card, latest: i == 0 }, w.most) {
                    return None;
                }
            }
        }
        Some(self.len() - before)
    }
}
/// The field of a new bucket that keeps versions from the beginning.
pub(super) fn put_new(o: &mut Vec<u8>) {
    o.str(SETTING, "on");
}
/// A mark that says that this file is deleted now.
fn mark_for(bucket: &str, key: &str) -> Card {
    Card { bucket: bucket.into(), key: key.into(), at: dated(), gone: true, ..Card::default() }
}
/// The fields of a version that is marked.
fn marked() -> Vec<u8> {
    doc(|o| o.doc("x", &doc(|o| o.bool("$exists", true))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ids_tell_their_order() {
        let id = new_id(0x12345);
        assert!(id.starts_with("0000012345") && is_id(&id) && id != new_id(0x12345), "{id}");
        assert!(is_id("null") && !is_id("abc") && !is_id(&id.to_uppercase().replace('0', "G")));
    }
    #[test]
    fn what_has_no_meaning_is_left_out() {
        let card = |k: &str, order: i64, v: &str| Card { key: k.into(), order, version: v.into(), ..Card::default() };
        let mut o = Versions::default();
        // b was about to be deleted: its double and a mark are there already. c got a new "null"
        let files = vec![card("b", 3, "x"), card("c", 5, "")];
        let old = vec![card("a", 1, "q"), card("b", 4, "m"), card("b", 3, "x"), card("b", 2, "w"), card("c", 4, "y"), card("c", 2, "")];
        let w = Wanted { most: 9, ..Wanted::default() };
        assert_eq!(o.merge(files, old, None, &w), Some(5));
        let all: Vec<_> = o.all.iter().map(|v| (&v.card.key[..], v.card.order, v.latest)).collect();
        assert_eq!(all, [("a", 1, true), ("b", 3, true), ("b", 2, false), ("c", 5, true), ("c", 4, false)]);
    }
}

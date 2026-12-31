//! Giving a file another name. Its content stays where it is: only its card says something else, and it keeps its _id.
//!
//! If a file has the new name already, its card has to go in the same moment. That takes a transaction: whoever reads finds the old state or
//! the new one, and so does a start after a crash. At no time do two cards name the same content, so that the end of one can't take it from
//! the other.
//!
//! Others look for a card by its name before they let content go: whoever deletes many files at once, and an upload in parts at its end.
//! They hold the name meanwhile, and a file only gets another one when nobody does (`hold_place`).
use super::uploads::{hold, hold_place, Held, MOST_PARTS};
use super::{Card, Files, Keep, OBJECTS, UPLOADS, events, place, place_if, removed, safe};
use crate::base::err::*;
use crate::doors::run;
use crate::storage::blobs::Id;
use crate::types::bson::*;
use std::collections::HashSet;
use std::time::Duration;

/// So often is it tried while others change the same files.
const TRIES: u64 = 20;

/// What came of it.
pub enum Renamed<T> {
    /// It is done. Until this is dropped, nobody else can rename a file that has the old name.
    Done(Held),
    /// There is no such file.
    Gone,
    /// The caller did not want it.
    Refused(T),
}
/// One that passes: another change of the same files was faster, and nothing was done.
fn passes(e: &Err) -> bool {
    matches!(e.code, WRITE_CONFLICT | DUP | LOCK_TIMEOUT | SNAPSHOT_UNAVAILABLE | NO_SUCH_TRANSACTION)
}
impl Files {
    /// Gives a file another name in its bucket. `no`: gets its card and that of the file that would be replaced, and says why it can't be.
    pub fn rename<T>(&mut self, bucket: &str, from: &str, to: &str, no: impl Fn(&Card, Option<&Card>) -> Option<T>) -> Res<Renamed<T>> {
        for n in 1..=TRIES {
            let held = hold_place(bucket, from, true);
            let (bucket_held, keep) = self.enter_bucket(bucket)?;
            if keep != Keep::Never {
                // (the caller has seen to that, but the bucket has only just begun to keep them)
                return err(WRITE_CONFLICT, "a file in a bucket that keeps versions gets no other name");
            }
            let Some(card) = self.card(bucket, from)? else { return Ok(Renamed::Gone) };
            // An upload that made this file and hasn't ended yet, perhaps because of a crash, would not find it any more.
            if self.in_parts(&card) {
                drop((bucket_held, held));
                self.end_uploads_of(&card)?;
                continue;
            }
            let was = self.card(bucket, to)?;
            if let Some(no) = no(&card, was.as_ref()) {
                return Ok(Renamed::Refused(no));
            }
            let new = Card { key: to.into(), ..card.clone() };
            let told = events::before(self, bucket, &[(to, Some(&new)), (from, None)]);
            let r = match &was {
                None => self.move_card(&card, to),
                Some(was) => self.move_over(&card, was),
            };
            match r {
                Ok(true) => {
                    self.changed(was.as_ref(), Some(&new));
                    self.changed(Some(&card), None);
                    self.let_go(was.as_ref());
                    return Ok(Renamed::Done(held));
                }
                Ok(false) => {}
                Err(e) if passes(&e) => {}
                Err(e) => return Err(e),
            }
            drop((told, bucket_held, held));
            std::thread::sleep(Duration::from_millis(n));
        }
        err(WRITE_CONFLICT, "others change these files all the time")
    }
    /// To a name that no file has: one write. An error with DUP: one has it now. False: the file is another one now.
    fn move_card(&mut self, card: &Card, to: &str) -> Res<bool> {
        let one = doc(|o| {
            o.doc("q", &place_if(&card.bucket, &card.key, &card.same()));
            o.doc("u", &named(to));
        });
        let r = self.write(|o| {
            o.str("update", OBJECTS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })?;
        Ok(opt_int(&r, "n", 0) == 1)
    }
    /// In the place of the file that has the name now: a transaction. False: one of the two is another one now, and nothing was done.
    fn move_over(&mut self, card: &Card, was: &Card) -> Res<bool> {
        let id = doc(|o| o.bin("id", 4, &random_bytes::<16>()));
        let mut go = |first: bool, db: &str, f: &dyn Fn(&mut Vec<u8>)| {
            let body = doc(|o| {
                f(o);
                o.doc("lsid", &id);
                o.i64("txnNumber", 1);
                o.bool("autocommit", false);
                if first {
                    o.bool("startTransaction", true);
                }
                o.str("$db", db);
            });
            run::ask(&self.srv, &mut self.sess, &body)
        };
        let one = |o: &mut Vec<u8>, key: &str| {
            o.str("findAndModify", OBJECTS);
            o.doc("query", &place(&card.bucket, key));
        };
        // (each says what was there when it took hold of it, and nobody else can change that before the end)
        let gone = go(true, super::DB, &|o| {
            one(o, &was.key);
            o.bool("remove", true);
        });
        let r = gone.and_then(|r| {
            if removed(&r).as_ref() != Some(was) {
                return Ok(false);
            }
            let r = go(false, super::DB, &|o| {
                one(o, &card.key);
                o.doc("update", &named(&was.key));
            })?;
            if removed(&r).as_ref() != Some(card) {
                return Ok(false);
            }
            let r = go(false, "admin", &|o| {
                o.i32("commitTransaction", 1);
                safe(o);
            })?;
            match get(&r, b"writeConcernError") {
                Some(e) => err(opt_int(e.v, "code", 1) as i32, opt_str(e.v, "errmsg").unwrap_or("")),
                None => Ok(true),
            }
        });
        if !matches!(r, Ok(true)) {
            // (if it is done all the same, or has ended already, this changes nothing)
            let _ = go(false, "admin", &|o| o.i32("abortTransaction", 1));
        }
        let end = doc(|o| {
            o.raw(ARRAY, b"endSessions", &V::array([V::own(DOC, id.clone())]).b);
            o.str("$db", "admin");
        });
        let _ = run::ask(&self.srv, &mut self.sess, &end);
        r
    }
    /// Forgets the uploads whose file this is already.
    fn end_uploads_of(&mut self, card: &Card) -> Res<()> {
        let r = self.ask(|o| {
            o.str("find", UPLOADS);
            o.doc("filter", &place(&card.bucket, &card.key));
            o.doc("projection", &doc(|o| o.i32("_id", 1)));
            o.i32("limit", 1000);
            o.i32("batchSize", 1000);
            o.bool("singleBatch", true);
        })?;
        let ids: Vec<Id> = get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).filter_map(|u| get(u.v, b"_id")?.v.try_into().ok()).collect();
        for id in ids {
            let _alone = hold(&id, true);
            let parts = self.parts(&id, 0, MOST_PARTS)?;
            // (read now, when nobody else can end it)
            let Some(now) = self.card(&card.bucket, &card.key)? else { return Ok(()) };
            let named: HashSet<Id> = now.ids().into_iter().collect();
            if parts.iter().flat_map(|p| &p.pieces).any(|p| named.contains(&p.id)) {
                self.end_upload(&card.bucket, &card.key, &id, &parts)?;
            }
        }
        Ok(())
    }
}
fn named(to: &str) -> Vec<u8> {
    doc(|o| o.doc("$set", &doc(|o| o.str("k", to))))
}

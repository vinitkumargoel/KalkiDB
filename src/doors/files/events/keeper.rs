//! One thread that finds out which messages are true, marks them, and has senders at work where something waits (see events.rs).
use super::sender::{self, Lane};
use super::{End, NEWS, Note, STATE, State, TELLS, term, write};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::files::{Card, Files};
use crate::doors::web_server::lock;
use crate::storage::blobs::Id;
use crate::storage::gate;
use crate::types::bson::*;
use std::collections::VecDeque;
use std::sync::atomic::Ordering::*;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

/// So many messages are looked at or marked with one command.
const BATCH: usize = 1000;
/// Senders at work at a time.
const SENDERS: usize = 32;

/// How long a message is tried, in milliseconds, and how many may wait for one address. The oldest go first.
pub(super) fn limits() -> (i64, i64) {
    // (for tests: seconds, and a few)
    if cfg!(debug_assertions) && std::env::var_os("KALKIDB_FILES_HURRY").is_some() { (20_000, 300) } else { (86_400_000, 100_000) }
}
pub(super) fn start(srv: &Arc<Server>) {
    let srv = srv.clone();
    if let Err(e) = std::thread::Builder::new().name("file events".into()).stack_size(4 << 20).spawn(move || Keeper::new(srv).run()) {
        say('W', "STORAGE", &format!("no program will be told of new files before a restart: {e}"));
    }
}
struct Keeper {
    srv: Arc<Server>,
    files: Files,
    /// Taken from the state, and not yet worked through.
    todo: VecDeque<(Note, End)>,
    /// The term whose old messages have been looked at.
    looked: Option<i64>,
    /// After an error it waits until then.
    rest: Instant,
    told: String,
}
impl Keeper {
    fn new(srv: Arc<Server>) -> Keeper {
        Keeper { files: Files::lasting(&srv), srv, todo: VecDeque::new(), looked: None, rest: Instant::now(), told: String::new() }
    }
    fn run(&mut self) {
        while !self.srv.quit.load(Acquire) {
            {
                let s = lock(&STATE);
                let now = Instant::now();
                // the next sender, but once a second at least it looks whether this member is still primary
                let next = s.lanes.values().filter(|l| l.waits()).map(|l| l.due).min();
                let pause = next.map_or(Duration::from_secs(1), |t| t.saturating_duration_since(now)).max(self.rest.saturating_duration_since(now)).min(Duration::from_secs(1));
                if s.news.is_empty() || self.rest > now {
                    drop(NEWS.wait_timeout(s, pause.max(Duration::from_millis(1))).unwrap_or_else(PoisonError::into_inner));
                }
            }
            // (while somebody copies the data directory, it rests)
            if gate::shut() || self.rest > Instant::now() {
                continue;
            }
            if let Err(e) = self.look() {
                self.rest = Instant::now() + Duration::from_secs(1);
                if self.told != e.msg && !self.srv.quit.load(Acquire) && term(&self.srv).is_some() {
                    say('W', "STORAGE", &format!("telling programs of new files: {}. It is tried again", e.msg));
                    self.told = e.msg;
                }
            }
        }
    }
    fn look(&mut self) -> Res<()> {
        let now = term(&self.srv);
        if now.is_none() || self.looked != now {
            self.looked = None;
            let mut s = lock(&STATE);
            s.lanes.retain(|_, l| l.running);
            if now.is_none() {
                // whoever is primary now finds the messages in the collection
                self.todo.clear();
                s.news.clear();
                s.term = None;
                return Ok(());
            }
            s.begin(&mut self.files)?;
            let first = s.first;
            // (so does this member now. Uploads of this term may have been faster than this thread, and theirs stay)
            let stays = |n: &(Note, End)| n.0.id >= first || !n.0.kept;
            self.todo.retain(stays);
            s.news.retain(stays);
            drop(s);
            self.find_old(first)?;
            self.count()?;
            self.looked = now;
        }
        self.todo.extend(lock(&STATE).news.drain(..));
        self.work()?;
        self.trim()?;
        self.told.clear();
        self.send();
        Ok(())
    }

    // ---- which are true ----

    /// Messages of an earlier start or another primary that nobody has marked. Whoever wrote them can't write any more.
    fn find_old(&mut self, first: i64) -> Res<()> {
        let mut after = i64::MIN;
        loop {
            let some = find(&mut self.files, BATCH, |o| {
                o.doc(
                    "_id",
                    &doc(|o| {
                        o.i64("$gt", after);
                        o.i64("$lt", first);
                    }),
                );
                o.doc("ok", &doc(|o| o.bool("$exists", false)));
            })?;
            let Some(last) = some.last() else { return Ok(()) };
            after = opt_int(last, "_id", 0);
            self.todo.extend(some.into_iter().map(|d| (Note { id: opt_int(&d, "_id", 0), to: opt_str(&d, "t").unwrap_or("").into(), doc: d, kept: true }, End::Unclear)));
            self.work()?;
        }
    }
    /// Works through what is to do, in order. What an error leaves is done the next time.
    fn work(&mut self) -> Res<()> {
        let most = limits().1 as usize * 2;
        if self.todo.len() > most {
            // (the disk is full, most likely. Those in the collection are found again after a start)
            let n = self.todo.len() - most;
            self.todo.drain(..n);
            say('W', "STORAGE", &format!("telling programs of new files: {n} messages could not be written down in time and are dropped"));
        }
        while let Some((n, end)) = self.todo.front() {
            if *end == End::Unclear {
                let is_so = self.shows(n.doc.clone())?;
                self.todo[0].1 = if is_so { End::Done } else { End::Not };
            } else if n.kept {
                let end = *end;
                let run: Vec<_> = self.todo.iter().take(BATCH).take_while(|(n, e)| n.kept && *e == end).map(|(n, _)| (n.id, n.to.clone())).collect();
                self.mark(&run, end)?;
                self.todo.drain(..run.len());
            } else {
                if *end == End::Done {
                    self.keep_late()?;
                }
                self.todo.pop_front();
            }
        }
        Ok(())
    }
    /// Is the file as this message says?
    fn shows(&mut self, d: Vec<u8>) -> Res<bool> {
        let (bucket, key) = (opt_str(&d, "b").unwrap_or(""), opt_str(&d, "k").unwrap_or(""));
        if let (Some(v), None) = (opt_str(&d, "v"), get(&d, b"stored")) {
            // (a version was deleted for good. Another one may be there. The id "null" can come again, and that has a message of its own)
            return Ok(self.files.version(bucket, key, v)?.is_none());
        }
        let card = self.files.card(bucket, key)?;
        Ok(is_so(&d, card.as_ref()))
    }
    fn mark(&mut self, all: &[(i64, String)], end: End) -> Res<()> {
        let these = doc(|o| o.doc("_id", &doc(|o| o.raw(ARRAY, b"$in", &V::array(all.iter().map(|n| V::i64(n.0))).b))));
        if end != End::Done {
            return delete(&mut self.files, &these).map(|_| ());
        }
        let one = doc(|o| {
            o.doc("q", &these);
            o.doc("u", &doc(|o| o.doc("$set", &doc(|o| o.bool("ok", true)))));
            o.bool("multi", true);
        });
        write(&mut self.files, |o| {
            o.str("update", TELLS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })?;
        let mut s = lock(&STATE);
        all.iter().for_each(|n| s.lanes.entry(n.1.clone()).or_default().more(1));
        Ok(())
    }
    /// Writes a message that could not be written before its change was made.
    fn keep_late(&mut self) -> Res<()> {
        let (note, _) = &self.todo[0];
        let mut id = note.id;
        loop {
            let place = doc(|o| {
                o.i64("_id", id);
                o.str("t", &note.to);
            });
            let new = doc(|o| {
                o.i64("_id", id);
                iter(&note.doc).filter(|e| e.key != b"_id").for_each(|e| o.el(&e));
                o.bool("ok", true);
            });
            // (it may be there: then an error came after it was written)
            let one = doc(|o| {
                o.doc("q", &place);
                o.doc("u", &new);
                o.bool("upsert", true);
            });
            let r = write(&mut self.files, |o| {
                o.str("update", TELLS);
                o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
            });
            match r {
                Err(e) if e.code == DUP => id = lock(&STATE).number(),
                Err(e) => return Err(e),
                Ok(_) => break,
            }
        }
        lock(&STATE).lanes.entry(note.to.clone()).or_default().more(1);
        Ok(())
    }

    // ---- what waits ----

    /// How many messages wait for each address, after a start.
    fn count(&mut self) -> Res<()> {
        let group = doc(|o| {
            o.str("_id", "$t");
            o.doc("n", &doc(|o| o.i64("$sum", 1)));
        });
        let stages = [doc(|o| o.doc("$match", &doc(|o| o.bool("ok", true)))), doc(|o| o.doc("$group", &group))];
        let r = self.files.ask(|o| {
            o.str("aggregate", TELLS);
            o.raw(ARRAY, b"pipeline", &V::array(stages.into_iter().map(|s| V::own(DOC, s))).b);
            // (more addresses than any server has)
            o.doc("cursor", &doc(|o| o.i32("batchSize", 100_000)));
        })?;
        let mut s = lock(&STATE);
        s.lanes.values_mut().for_each(|l| l.waiting = 0);
        for d in get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()) {
            s.lanes.entry(opt_str(d.v, "_id").unwrap_or("").into()).or_default().more(opt_int(d.v, "n", 0));
        }
        Ok(())
    }
    /// Where far too many wait, the oldest go.
    fn trim(&mut self) -> Res<()> {
        let most = limits().1;
        let many: Vec<_> = lock(&STATE).lanes.iter().filter(|(_, l)| l.waiting > most + most / 20).map(|(t, l)| (t.clone(), l.waiting - most)).collect();
        for (to, n) in many {
            let r = self.files.ask(|o| {
                o.str("find", TELLS);
                o.doc("filter", &doc(|o| o.str("t", &to)));
                o.doc("sort", &doc(|o| o.i32("_id", 1)));
                o.i64("skip", n - 1);
                o.i32("limit", 1);
                o.bool("singleBatch", true);
            })?;
            let last = get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().map(|d| opt_int(d.v, "_id", 0)));
            let gone = match last {
                Some(last) => delete(
                    &mut self.files,
                    &doc(|o| {
                        o.str("t", &to);
                        o.doc("_id", &doc(|o| o.i64("$lte", last)));
                    }),
                )?,
                None => n,
            };
            if let Some(l) = lock(&STATE).lanes.get_mut(&to) {
                l.fewer(gone);
            }
            say('W', "STORAGE", &format!("telling programs of new files: more than {most} messages wait for one address, so the {gone} oldest are dropped"));
        }
        Ok(())
    }
    /// Has senders at work wherever one is due.
    fn send(&self) {
        let mut s = lock(&STATE);
        let State { lanes, term: Some(term), .. } = &mut *s else { return };
        // (what is known of an address that nobody has for long is of no use)
        lanes.retain(|_, l| !l.is_over());
        lanes.values_mut().for_each(Lane::rest);
        let now = Instant::now();
        let mut free = SENDERS.saturating_sub(lanes.values().filter(|l| l.running).count());
        let mut due: Vec<_> = lanes.iter_mut().filter(|(_, l)| l.waits() && l.due <= now).collect();
        // those that have waited longest go first
        due.sort_by_key(|(_, l)| l.due);
        for (to, l) in due {
            if free == 0 {
                break;
            }
            free -= 1;
            sender::begin(&self.srv, to.clone(), *term, l);
        }
    }
}
/// Is this what the message says?
fn is_so(d: &[u8], card: Option<&Card>) -> bool {
    match (get(d, b"stored").map(|t| t.millis()), card) {
        (None, None) => true,
        (Some(at), Some(c)) => {
            let first: Option<Id> = get(d, b"blob").and_then(|i| i.v.try_into().ok());
            c.at == at && Some(&c.etag[..]) == opt_str(d, "e") && c.pieces.first().map(|p| p.id) == first
        }
        _ => false,
    }
}
/// Messages in order.
pub(super) fn find(files: &mut Files, most: usize, filter: impl FnOnce(&mut Vec<u8>)) -> Res<Vec<Vec<u8>>> {
    let r = files.ask(|o| {
        o.str("find", TELLS);
        o.doc("filter", &doc(filter));
        o.doc("sort", &doc(|o| o.i32("_id", 1)));
        o.i32("limit", most as i32);
        o.i32("batchSize", most as i32);
        o.bool("singleBatch", true);
    })?;
    Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| d.v.to_vec()).collect())
}
/// Deletes the messages that fit, and says how many they were.
pub(super) fn delete(files: &mut Files, filter: &[u8]) -> Res<i64> {
    let one = doc(|o| {
        o.doc("q", filter);
        o.i32("limit", 0);
    });
    let r = write(files, |o| {
        o.str("delete", TELLS);
        o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
    })?;
    Ok(opt_int(&r, "n", 0))
}
/// For senders: does this member still tell in this term?
pub(super) fn goes_on(srv: &Server, in_term: i64) -> bool {
    !srv.quit.load(Acquire) && !gate::shut() && term(srv) == Some(in_term)
}
/// Since when messages are too old.
pub(super) fn too_old() -> i64 {
    now_ms() - limits().0
}
/// Changes what is known of an address.
pub(super) fn lane<T>(to: &str, f: impl FnOnce(&mut Lane) -> T) -> T {
    f(lock(&STATE).lanes.entry(to.into()).or_default())
}

#[cfg(test)]
mod tests {
    use super::super::{Ear, message, settings::Address};
    use super::*;
    use crate::doors::files::Piece;
    #[test]
    fn the_file_shows_what_is_true() {
        let c = Card { bucket: "b".into(), key: "k".into(), etag: "e".into(), at: 5, pieces: vec![Piece { id: [1; 12], len: 1 }], ..Card::default() };
        let of = |now: Option<&Card>| message(1, &Ear::Address(Address::default()), "b", "k", "", now);
        let (stored, deleted) = (of(Some(&c)), of(None));
        assert!(is_so(&stored, Some(&c)) && !is_so(&stored, None) && is_so(&deleted, None) && !is_so(&deleted, Some(&c)));
        for other in [Card { at: 6, ..c.clone() }, Card { etag: "f".into(), ..c.clone() }, Card { pieces: vec![], ..c.clone() }, Card { pieces: vec![Piece { id: [2; 12], len: 1 }], ..c.clone() }] {
            assert!(!is_so(&stored, Some(&other)));
        }
    }
}

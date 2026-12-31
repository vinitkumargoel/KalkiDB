//! How much a bucket may have, for buckets that have a limit. The others pay nothing for it.
//!
//! To refuse what is too much, the server has to know what is there and what comes in at this moment. So whoever stores something takes
//! room for it first. While the last count and all that was taken since are together below the limit, nobody counts. Where they are not,
//! the bucket is counted anew before anything is refused. What was taken is only forgotten by a count that began after its write had ended,
//! so whatever goes wrong here makes a sum too large until the next count, and never lets too much in.
//!
//! Only the primary writes, so it is enough to know this in the process.
use super::numbers::{Numbers, count};
use super::{Card, Files, Keep};
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::doors::web_server::lock;
use crate::storage::blobs::Id;
use crate::types::bson::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The code of the error that a bucket has all that it may have. (MongoDB's own service has this one for the same.)
pub const FULL: i32 = 8000;
/// A count is good for so long, or for twenty times as long as it took. (Another member may have been primary meanwhile.)
const GOOD: Duration = Duration::from_secs(5);
/// Before something is refused the bucket is counted if the last count is older than this, even if nothing is known to have gone.
const SURE: Duration = Duration::from_secs(1);
/// So long does a file wait for others that are stored at this moment, if it depends on them whether it fits.
const WAITS: Duration = Duration::from_secs(5);
/// An upload that ends is there twice for a moment, as a file and in parts. So long after the first count another one is made then.
const ENDS: Duration = Duration::from_millis(100);

/// How much a bucket may have. The bytes are those of all that takes room there: files, their older versions, and the parts of uploads that
/// have not ended. The files are those that are there now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Most {
    pub bytes: Option<u64>,
    pub files: Option<u64>,
}
impl Most {
    /// From the document of a bucket. None: it has no limit.
    pub fn of(bucket: &[u8]) -> Option<Most> {
        let d = get(bucket, b"most").filter(|m| m.t == DOC)?.v;
        let n = |k: &[u8]| get(d, k).and_then(|e| e.as_i64()).and_then(|n| u64::try_from(n).ok());
        Some(Most { bytes: n(b"bytes"), files: n(b"files") }).filter(|m| *m != Most::default())
    }
    fn write(&self) -> Vec<u8> {
        doc(|o| [("bytes", self.bytes), ("files", self.files)].iter().for_each(|(k, n)| n.iter().for_each(|n| o.i64(k, *n as i64))))
    }
}
/// Sets how much a bucket may have, or takes the limit away. What is there already stays, even if it is more. False: there is no such
/// bucket.
pub fn set(files: &mut Files, bucket: &str, most: Option<Most>) -> Res<bool> {
    let most = most.filter(|m| *m != Most::default());
    if most.is_some_and(|m| [m.bytes, m.files].iter().flatten().any(|n| !(1..=i64::MAX as u64).contains(n))) {
        return bad("A limit is a number from 1 on. Leave it out for none.");
    }
    files.set_bucket(bucket, "most", most.map(|m| V::own(DOC, m.write())))
}

/// What is stored: a file with this key, or the part of an upload that has this number.
#[derive(Clone, Copy)]
pub enum What<'a> {
    File(&'a str),
    Part(&'a Id, i32),
}
struct Taken {
    id: u64,
    bytes: i64,
    files: i64,
    /// When its write was over, whether or not it went well.
    ended: Option<Instant>,
}
struct Last {
    began: Instant,
    took: Duration,
    n: Numbers,
}
/// A bucket with a limit.
#[derive(Default)]
struct Room {
    last: Option<Last>,
    /// By those whose write has not ended, or not before the last count began.
    taken: Vec<Taken>,
    /// Something has gone since the last count.
    freed: bool,
}
type Rooms = HashMap<(usize, String), Arc<Mutex<Room>>>;
/// By server and name of the bucket.
static ROOMS: Mutex<Option<Rooms>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(0);

fn key(srv: &Server, bucket: &str) -> (usize, String) {
    (srv as *const Server as usize, bucket.into())
}
/// Something in this bucket was deleted.
pub(super) fn freed(srv: &Server, bucket: &str) {
    let room = lock(&ROOMS).as_ref().and_then(|all| all.get(&key(srv, bucket)).cloned());
    if let Some(r) = room {
        lock(&r).freed = true;
    }
}
/// While this lives, the room for a file that is being written is taken.
pub struct Held(Arc<Mutex<Room>>, u64);
impl Held {
    /// Nothing will be written.
    fn give_back(self) {
        lock(&self.0).taken.retain(|t| t.id != self.1);
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        lock(&self.0).taken.iter_mut().filter(|t| t.id == self.1).for_each(|t| t.ended = Some(Instant::now()));
    }
}
impl Room {
    /// Is there room for so many bytes and files more, beside what `others` have taken? What adds nothing is welcome, even where there is
    /// too much already.
    fn has(&self, most: &Most, (bytes, files): (i64, i64), others: bool) -> bool {
        let Some(Last { n, .. }) = &self.last else { return false };
        let taken = |f: fn(&Taken) -> i64| if others { self.taken.iter().map(f).sum() } else { 0 };
        let fits = |most: Option<u64>, now: u64, taken: i64, more: i64| more <= 0 || most.is_none_or(|m| (now as i64).saturating_add(taken).saturating_add(more) <= m as i64);
        fits(most.bytes, n.all_bytes(), taken(|t| t.bytes), bytes) && fits(most.files, n.files, taken(|t| t.files), files)
    }
    /// Might another count find less? `since`: a count that began after this is new enough.
    fn is_old(&self, since: Instant) -> bool {
        self.freed || self.taken.iter().any(|t| t.ended.is_some()) || self.last.as_ref().is_none_or(|l| l.began < since && l.began.elapsed() > SURE)
    }
    fn refusal(&self, bucket: &str, most: &Most, more: (i64, i64)) -> Err {
        let files = self.has(&Most { files: None, ..*most }, more, true);
        let (n, what) = if files { (most.files, "files") } else { (most.bytes, "bytes") };
        fault(FULL, format!("The bucket {bucket} may have {} {what}, and with this it would have more. Delete something there, or raise its limit.", n.unwrap_or(0)))
    }
}
/// Room for a file while it comes. When this is dropped nobody has it any more: the write of the card takes its own.
#[derive(Default)]
pub struct Coming(Option<Held>);
impl Drop for Coming {
    fn drop(&mut self) {
        self.0.take().into_iter().for_each(Held::give_back);
    }
}
impl Files {
    /// Takes room for so many bytes that come now, so that others who store something at the same time know of them. An error with the code
    /// FULL: there is none. `bytes`: 0 if nobody knows how many it will be. Then `came` has to be told.
    pub fn coming(&mut self, bucket: &str, what: What, bytes: u64) -> Res<Coming> {
        self.take_room(bucket, what, bytes, None).map(Coming)
    }
    /// More has come than there was room taken for: so many bytes in all.
    pub fn came(&mut self, room: &mut Coming, bucket: &str, what: What, bytes: u64) -> Res<()> {
        *room = Coming::default();
        *room = self.coming(bucket, what, bytes)?;
        Ok(())
    }
    /// Takes room in the bucket for so many bytes until the answer is dropped. An error with the code FULL: there is none. `card`: the one that will be written, if it is a file whose content is
    /// here. None: the bucket has no limit.
    pub(super) fn take_room(&mut self, bucket: &str, what: What, size: u64, card: Option<&Card>) -> Res<Option<Held>> {
        // (one more read for each file would be felt. A limit that was set since this request began holds from the next one on)
        if self.free.as_deref() == Some(bucket) {
            return Ok(None);
        }
        let Some(d) = self.bucket(bucket)? else { return Ok(None) };
        let Some(most) = Most::of(&d) else { return Ok(None) };
        let room = lock(&ROOMS).get_or_insert_default().entry(key(&self.srv, bucket)).or_default().clone();
        let (began, mut again) = (Instant::now(), false);
        let mut more = (size.min(i64::MAX as u64) as i64, matches!(what, What::File(_)) as i64);
        let mut r = lock(&room);
        if r.last.as_ref().is_some_and(|l| l.began.elapsed() > GOOD.max(l.took * 20)) {
            r.last = None;
        }
        if !r.has(&most, more, true) {
            // now it has to be exact
            more = self.added(bucket, what, more, card, Keep::of(&d))?;
            while !r.has(&most, more, true) {
                if r.is_old(began) {
                    self.recount(bucket, &mut r)?;
                    continue;
                }
                let pause = if r.has(&most, more, false) && began.elapsed() < WAITS {
                    // What others store now may be in the count already, or not be stored in the end: that is known when they are done.
                    Duration::from_millis(5)
                } else if !again && r.last.as_ref().is_some_and(|l| l.n.part_bytes > 0) {
                    again = true;
                    r.freed = true;
                    ENDS
                } else {
                    return Err(r.refusal(bucket, &most, more));
                };
                drop(r);
                std::thread::sleep(pause);
                r = lock(&room);
            }
        }
        let id = NEXT.fetch_add(1, Relaxed);
        r.taken.push(Taken { id, bytes: more.0.max(0), files: more.1.max(0), ended: None });
        drop(r);
        Ok(Some(Held(room, id)))
    }
    fn recount(&mut self, bucket: &str, r: &mut Room) -> Res<()> {
        let began = Instant::now();
        let n = count(&self.srv, &mut self.sess, Some(bucket))?.buckets.get(bucket).copied().unwrap_or_default();
        // (whoever deletes something says so after that, and waits for this lock)
        r.freed = false;
        r.taken.retain(|t| t.ended.is_none_or(|e| e >= began));
        r.last = Some(Last { began, took: began.elapsed(), n });
        Ok(())
    }
    /// How many bytes and files there will be more, as this may take the place of something. `keep`: may what is there become an old version?
    fn added(&mut self, bucket: &str, what: What, (size, one): (i64, i64), card: Option<&Card>, keep: Keep) -> Res<(i64, i64)> {
        match what {
            What::File(key) => {
                let was = self.card(bucket, key)?;
                let mut bytes = size;
                // (its parts are counted already)
                if card.is_some_and(|c| self.in_parts(c)) {
                    bytes = 0;
                }
                if let Some(w) = was.as_ref().filter(|w| keep == Keep::Never || keep == Keep::Paused && w.version.is_empty()) {
                    bytes -= w.size as i64;
                }
                Ok((bytes, if was.is_some() { 0 } else { one }))
            }
            What::Part(upload, n) => {
                let was = self.parts(upload, n - 1, 1)?.first().filter(|p| p.n == n).map_or(0, |p| p.size as i64);
                Ok((size - was, 0))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn room(bytes: u64, files: u64, taken: &[(i64, i64, bool)]) -> Room {
        let taken = taken.iter().map(|t| Taken { id: 0, bytes: t.0, files: t.1, ended: t.2.then(Instant::now) }).collect();
        Room { last: Some(Last { began: Instant::now(), took: Duration::ZERO, n: Numbers { bytes, files, ..Numbers::default() } }), taken, freed: false }
    }
    #[test]
    fn what_fits() {
        let most = Most { bytes: Some(100), files: Some(3) };
        let r = room(50, 1, &[(30, 1, false)]);
        assert!(r.has(&most, (20, 1), true) && !r.has(&most, (21, 1), true) && r.has(&most, (50, 1), false) && !r.has(&most, (1, 2), true));
        // what is too much already is no reason to refuse what adds nothing
        let r = room(500, 9, &[]);
        assert!(r.has(&most, (0, 0), true) && r.has(&most, (-5, 0), true) && !r.has(&most, (1, 0), true) && !r.has(&most, (0, 1), true));
        assert!(!Room::default().has(&most, (0, 0), true));
        assert!(r.refusal("b", &most, (1, 0)).msg.contains("100 bytes") && r.refusal("b", &most, (0, 1)).msg.contains("3 files"));
    }
    #[test]
    fn when_to_count() {
        let now = Instant::now();
        assert!(!room(1, 1, &[(1, 1, false)]).is_old(now) && room(1, 1, &[(1, 1, true)]).is_old(now) && Room::default().is_old(now));
        assert!(Room { freed: true, ..room(1, 1, &[]) }.is_old(now));
    }
    #[test]
    fn limits_come_back() {
        let of = |m: Most| Most::of(&doc(|o| o.doc("most", &m.write())));
        for m in [Most { bytes: Some(5), files: None }, Most { bytes: Some(1 << 40), files: Some(7) }] {
            assert_eq!(of(m), Some(m));
        }
        assert!(of(Most::default()).is_none() && Most::of(EMPTY).is_none());
    }
}

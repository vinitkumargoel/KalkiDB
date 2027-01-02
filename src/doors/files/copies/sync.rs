//! Makes one file at the other side what it is here: sends it, gives it other headers or tags, or deletes it. What is right already is
//! left alone, so it does no harm to look at a file for nothing.
use super::remote::{Body, Look, Remote, There, Wrong, about};
use super::settings::Target;
use super::{COPIES, FREE, FREED, STATE, events, id_of};
use crate::base::err::*;
use crate::base::hash::{Md5, hex, md5};
use crate::doors::files::locks::{self, Mode};
use crate::doors::files::{Card, Files};
use crate::doors::web_server::lock;
use crate::types::bson::*;
use crate::types::convert_bin::unhex;
use std::cell::Cell;
use std::io::{self, Read};
use std::sync::PoisonError;
use std::time::{Duration, Instant};

/// The largest file that can be sent in one request.
const MOST_IN_ONE: u64 = 5 << 30;
/// The parts of a larger one that came in one here. (S3 takes 10,000.)
const PART: u64 = 64 << 20;
const MOST_PARTS: u64 = 10_000;
/// A file that has only got new headers is sent again if it is smaller. A larger one is copied there onto itself.
const SMALL: u64 = 1 << 20;
/// So long a file may be held by those who change it before another one gets its turn.
const HELD: Duration = Duration::from_secs(5);

/// What a copier has done with a file.
#[derive(Debug, PartialEq)]
pub(super) enum Did {
    Sent(u64),
    Deleted,
    /// It was right already.
    Nothing,
    /// There is no mark any more.
    Gone,
}
/// One file, on its way to one place.
pub(super) struct Sync<'a> {
    pub(super) files: &'a mut Files,
    pub(super) to: &'a Target,
    pub(super) there: &'a Remote,
    pub(super) bucket: &'a str,
    pub(super) key: &'a str,
    /// May it go on?
    pub(super) goes_on: &'a dyn Fn() -> bool,
    /// Is this still the one who copies here? If not, not even what has been begun is sent to its end.
    pub(super) ours: &'a dyn Fn() -> bool,
    /// The other side is right now. May the mark go, or can an older request still change that? It gets the mark.
    pub(super) settled: &'a dyn Fn(&[u8]) -> bool,
    /// The hold of the file was taken off here since it was last right there.
    pub(super) freed: bool,
    /// How many bytes are over, of how many.
    pub(super) progress: &'a dyn Fn(u64, u64),
}
/// Errors of the database are no fault of the file, nor of the other side.
fn here(_: Err) -> Wrong {
    Wrong::Later
}
/// Which card it is, for the upload that was begun with it.
fn identity(c: &Card) -> String {
    format!("{}@{}", c.etag, c.at)
}
/// Where the parts of a file end that is sent in parts. None: it goes in one. The same parts as here, so that it has the same ETag there.
fn cuts(c: &Card) -> Option<Vec<u64>> {
    let sum = |at: &mut u64, n: u64| {
        *at += n;
        Some(*at)
    };
    if let Some(n) = c.etag.split_once('-').and_then(|(_, n)| n.parse::<usize>().ok())
        && let lens = c.lens()
        && n == lens.len()
        && n > 0
        && lens.iter().all(|n| *n <= MOST_IN_ONE)
    {
        return Some(lens.into_iter().scan(0, sum).collect());
    }
    (c.size > MOST_IN_ONE).then(|| {
        let part = PART.max(c.size.div_ceil(MOST_PARTS));
        (1..=c.size.div_ceil(part)).map(|i| (i * part).min(c.size)).collect()
    })
}
/// Has the file there the content of the one here?
pub(super) fn same_content(c: &Card, size: u64, etag: &str) -> bool {
    size == c.size && etag == c.etag
}

impl Sync<'_> {
    /// Works through the mark of the file, and takes it away.
    pub(super) fn run(&mut self) -> Result<Did, Wrong> {
        let mut did = Did::Nothing;
        loop {
            let Some(mark) = self.files.find_one(COPIES, &doc(|o| o.str("_id", &id_of(&self.to.id, self.key)))).map_err(here)? else { return Ok(if did == Did::Nothing { Did::Gone } else { did }) };
            if !(self.goes_on)() || !self.free() {
                return Err(Wrong::Later);
            }
            let card = self.card()?;
            self.freed = opt_bool(&mark, FREED, false);
            if let d @ (Did::Sent(_) | Did::Deleted) = self.bring(card.as_ref(), &mark)? {
                did = d;
            }
            if !(self.settled)(&mark) {
                return Ok(did);
            }
            let one = doc(|o| {
                o.doc(
                    "q",
                    &doc(|o| {
                        o.str("_id", &id_of(&self.to.id, self.key));
                        o.i64("n", opt_int(&mark, "n", 0));
                    }),
                );
                o.i32("limit", 1);
            });
            let r = events::write(self.files, |o| {
                o.str("delete", COPIES);
                o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
            });
            if opt_int(&r.map_err(here)?, "n", 0) > 0 {
                return Ok(did);
            }
            // (it has changed meanwhile, so once more)
        }
    }
    /// Waits until nobody changes the file any more.
    fn free(&self) -> bool {
        let (k, end) = ((self.bucket.to_string(), self.key.to_string()), Instant::now() + HELD);
        let mut s = lock(&STATE);
        while s.held.contains_key(&k) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            s = FREE.wait_timeout(s, left).unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }
    /// The file as it is now. In a replica set only what a majority has goes out: a primary that has been cut off may hold a change that
    /// will be taken back.
    fn card(&mut self) -> Result<Option<Card>, Wrong> {
        let now = self.files.card(self.bucket, self.key).map_err(here)?;
        if self.files.srv.repl.as_ref().is_some_and(|r| r.several()) {
            let r = self.files.ask(|o| {
                o.str("find", crate::doors::files::OBJECTS);
                o.doc("filter", &crate::doors::files::place(self.bucket, self.key));
                o.i32("limit", 1);
                o.bool("singleBatch", true);
                o.doc("readConcern", &doc(|o| o.str("level", "majority")));
                o.i32("maxTimeMS", 10_000);
            });
            let r = r.map_err(here)?;
            let all = get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().and_then(|d| Card::read(d.v)));
            if all != now {
                return Err(Wrong::Later);
            }
        }
        Ok(now)
    }
    fn bring(&mut self, card: Option<&Card>, mark: &[u8]) -> Result<Did, Wrong> {
        let begun = opt_str(mark, "up").filter(|u| !u.is_empty()).filter(|_| card.is_none_or(|c| opt_str(mark, "of") != Some(&identity(c))));
        if let Some(id) = begun {
            // (of a file that is not there any more)
            self.there.abort(self.key, id);
            self.begun("", "")?;
        }
        let Some(rule) = self.to.rule_for(self.key, card.map(|c| &c.tags[..])) else { return Ok(Did::Nothing) };
        let Some(c) = card else {
            if !rule.deletes {
                return Ok(Did::Nothing);
            }
            let was = self.there.look(self.key)?;
            return if matches!(was, Look::None) { Ok(Did::Nothing) } else { self.there.delete(self.key, &was).map(|()| Did::Deleted) };
        };
        let was = self.there.look(self.key)?;
        if let Look::There(t) = &was
            && same_content(c, t.size, &t.etag)
            && let Some(did) = self.describe(c, t, &was)?
        {
            return Ok(did);
        }
        match cuts(c) {
            None => {
                (self.progress)(0, c.size);
                self.there.put(c, &was, &Body { len: c.size, open: &|| self.part_of(c, 0, c.size) })?;
            }
            Some(ends) => {
                // (what an older version has moved is read in parts here, and none of those could be compared)
                let c = &self.files.proven(c).map_err(|e| if e.code == NO_MATCHING_DOCUMENT { Wrong::Later } else { Wrong::File(e.msg.to_string()) })?;
                let begun = opt_str(mark, "up").filter(|u| begun.is_none() && !u.is_empty());
                self.in_parts(c, &was, &ends, begun)?;
                // The upload was begun with the tags and the lock that the file had then. What is there now is what was sent, whatever ETag it has
                // (some have one of their own). If nobody can say how it is, the mark stays.
                if begun.is_some() {
                    match self.there.look(self.key)? {
                        Look::There(t) => _ = self.tags_and_lock(c, &t)?,
                        Look::None | Look::Unknown => return Err(Wrong::Down("The other side doesn't say whether the file has its tags and its lock.".into())),
                    }
                }
            }
        }
        Ok(Did::Sent(c.size))
    }
    /// The content is right there: is all else? None: the file has to be sent once more.
    fn describe(&self, c: &Card, t: &There, was: &Look) -> Result<Option<Did>, Wrong> {
        if about(c) == t.about {
            return Ok(Some(if self.tags_and_lock(c, t)? { Did::Sent(0) } else { Did::Nothing }));
        } else if c.size > SMALL && c.size <= MOST_IN_ONE && !c.etag.contains('-') {
            // (a file in parts would get another ETag by that)
            self.there.describe(c, was)?;
        } else {
            return Ok(None);
        }
        Ok(Some(Did::Sent(0)))
    }
    /// Gives it the tags and the lock that it has here. True: they were others.
    fn tags_and_lock(&self, c: &Card, t: &There) -> Result<bool, Wrong> {
        let locked = self.lock(c, t)?;
        let same = c.tags.len() == t.tags && (c.tags.is_empty() || {
            let (mut a, mut b) = (c.tags.clone(), self.there.tags(self.key)?);
            a.sort();
            b.sort();
            a == b
        });
        if !same {
            self.there.set_tags(self.key, &c.tags)?;
        }
        Ok(locked || !same)
    }
    /// Locks the file there at least as long and as firmly as here. A lock there that lasts longer stays: whoever set it may have meant that.
    /// So does a hold there, unless it was taken off here. (Some servers keep only whole seconds.) True: something was missing.
    fn lock(&self, c: &Card, t: &There) -> Result<bool, Wrong> {
        let missing = c.lock.until.filter(|u| u.1 > locks::now()).filter(|(mode, end)| t.lock.until.is_none_or(|(m, e)| e + 999 < *end || m == Mode::Governance && *mode == Mode::Compliance));
        if let Some((mode, end)) = missing {
            // (neither the mode nor the time goes back)
            let was = t.lock.until.filter(|u| u.1 > locks::now());
            let mode = if was.is_some_and(|w| w.0 == Mode::Compliance) { Mode::Compliance } else { mode };
            self.there.lock_until(self.key, (mode, was.map_or(end, |w| w.1.max(end))))?;
        }
        let hold = c.lock.held != t.lock.held && (c.lock.held || self.freed);
        if hold {
            self.there.hold(self.key, c.lock.held)?;
        }
        Ok(missing.is_some() || hold)
    }
    fn part_of(&self, c: &Card, from: u64, to: u64) -> Option<Box<dyn Read + '_>> {
        if from == to { Some(Box::new(std::io::empty())) } else { Some(Box::new(Ours { from: self.files.read(c, from, to)?, ours: self.ours })) }
    }
    /// Notes the upload that was begun, so that it goes on where it was after the other side was away or this server was started anew.
    fn begun(&mut self, id: &str, of: &str) -> Result<(), Wrong> {
        let set = doc(|o| {
            o.str("up", id);
            o.str("of", of);
        });
        let one = doc(|o| {
            o.doc("q", &doc(|o| o.str("_id", &id_of(&self.to.id, self.key))));
            o.doc("u", &doc(|o| o.doc("$set", &set)));
        });
        let r = events::write(self.files, |o| {
            o.str("update", COPIES);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        });
        r.map(|_| ()).map_err(here)
    }
    fn in_parts(&mut self, c: &Card, was: &Look, ends: &[u64], begun: Option<&str>) -> Result<(), Wrong> {
        let there = match begun {
            Some(id) => self.there.parts(self.key, id, self.goes_on)?.map(|all| (id.to_string(), all)),
            None => None,
        };
        let (id, has) = match there {
            Some(t) => t,
            None => {
                let id = self.there.begin(c)?;
                self.begun(&id, &identity(c))?;
                (id, Default::default())
            }
        };
        // What was sent before may have got lost there, or may be of an older version that couldn't compare it. Its ETags tell, if those of this
        // place are MD5s: where files are encrypted with keys of the owner they are not, which the parts show that are sent now.
        let (mut from, mut etags, mut sums, mut old, mut tells) = (0, vec![], vec![], false, None);
        for (i, to) in ends.iter().enumerate() {
            if !(self.goes_on)() {
                return Err(Wrong::Later);
            }
            (self.progress)(from, c.size);
            let n = i as u32 + 1;
            let md5_of = |etag: &str| {
                let (e, mut md5) = (etag.trim_matches('"'), [0; 16]);
                (e.len() == 32 && unhex(e.as_bytes(), &mut md5).is_ok()).then_some(md5)
            };
            let (etag, sum) = match has.get(&n).filter(|p| p.0 == to - from) {
                Some(p) => {
                    old = true;
                    (p.1.clone(), md5_of(&p.1))
                }
                None => {
                    let sum = Cell::new(None);
                    let etag = self.there.part(self.key, &id, n, &Body { len: to - from, open: &|| Some(Box::new(Summed { from: self.part_of(c, from, *to)?, left: to - from, md5: Md5::new(), sum: &sum })) })?;
                    tells = Some(tells != Some(false) && md5_of(&etag) == sum.get());
                    (etag, sum.get())
                }
            };
            etags.push(etag);
            sums.push(sum);
            from = *to;
        }
        let whole = sums.into_iter().collect::<Option<Vec<_>>>().filter(|_| !old || tells != Some(false));
        if let Some(all) = whole
            && c.etag.contains('-')
            && c.etag != format!("{}-{}", hex(&md5(&all.concat())), ends.len())
        {
            self.there.abort(self.key, &id);
            self.begun("", "")?;
            // (then all parts are sent in one go, and what they are is known for sure)
            return Err(if old { Wrong::Later } else { Wrong::File("What was sent is not what was stored here. It is sent anew when the file changes, or when all files are compared.".into()) });
        }
        self.there.finish(self.key, was, &id, &etags)
    }
}
/// A file that ends early when somebody else copies here now: half a request changes nothing at the other side.
struct Ours<'a, R> {
    from: R,
    ours: &'a dyn Fn() -> bool,
}
impl<R: Read> Read for Ours<'_, R> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if (self.ours)() { self.from.read(b) } else { Ok(0) }
    }
}
/// Reckons the MD5 of a part while it is read, and tells it once all has come.
struct Summed<'a> {
    from: Box<dyn Read + 'a>,
    left: u64,
    md5: Md5,
    sum: &'a Cell<Option<[u8; 16]>>,
}
impl Read for Summed<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(b)?;
        self.md5.add(&b[..n]);
        self.left = self.left.saturating_sub(n as u64);
        if self.left == 0 && n > 0 {
            self.sum.set(Some(std::mem::replace(&mut self.md5, Md5::new()).done()));
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doors::files::Piece;
    #[test]
    fn parts_stay_as_they_are() {
        let of = |etag: &str, all: &[u64]| Card { etag: etag.into(), size: all.iter().sum(), pieces: all.iter().map(|n| Piece { id: [0; 12], len: *n }).collect(), ..Card::default() };
        assert_eq!(cuts(&of("ab", &[7])), None);
        assert_eq!(cuts(&of("ab-3", &[5, 5, 2])), Some(vec![5, 10, 12]));
        // (a file in several blobs that came in one)
        assert_eq!(cuts(&of("ab", &[5, 5])), None);
        let large = cuts(&of("ab", &[MOST_IN_ONE + 1])).unwrap();
        assert_eq!((large.len(), large[0], *large.last().unwrap()), (81, PART, MOST_IN_ONE + 1));
        assert_eq!(cuts(&of("ab", &[5 << 40])).unwrap().len(), MOST_PARTS as usize);
    }
}

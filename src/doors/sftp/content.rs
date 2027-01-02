//! Reading and writing the content of a file.
//!
//! What is written goes into a blob of its own, and is a file when the program closes it: until then everybody sees the old one, and
//! a connection that breaks leaves nothing behind. So a file is written from its beginning to its end. A little may come out of order, as
//! programs send many messages without waiting for the answers.
use super::look::{TIME, of_card};
use super::talk::Talk;
use super::wire::{self, Attrs, Did, MOST_DATA, No, denied, failure, missing};
use crate::base::clock::{dated, now_ms};
use crate::base::hash::{Md5, hex};
use crate::doors::files::room::{Coming, What};
use crate::doors::files::{Card, Files, Piece, tiers};
use crate::doors::s3::allow::{Act, need};
use crate::doors::s3::traffic::{Sum, Trace};
use crate::doors::shares::Share;
use crate::doors::web_server::Sent;
use crate::doors::web_server::lock;
use crate::storage::blobs::{PIECE as PART, Writer};
use std::collections::{BTreeMap, HashMap};
use std::io::{self, Read};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

/// So much may wait for what belongs before it.
const WAITING: usize = 8 << 20;
/// What each part that waits takes beside its bytes.
const BESIDE: usize = 64;
/// Where a program leaves something out, as at the end of a file that it makes longer, there are zeros. More of them would only be there to
/// fill the disk. This is for all files of one key or user together, and comes back little by little in this time.
const ZEROS: u64 = 64 << 20;
const AGAIN: Duration = Duration::from_secs(3600);
/// What a connection to cheaper storage takes.
const LINE: usize = 1 << 17;
/// A file that nobody reads from for so long gives back the memory that made the next read faster.
const IDLE: Duration = Duration::from_secs(5);
/// A blob has so many bytes at the most, as when it comes over S3.
const PIECE: u64 = 5 << 30;
/// When so much more has come, it is asked whether the bucket has room for it.
const MORE: u64 = 8 << 20;

/// The zeros that each key or user has had written, and when that was counted.
static GAPS: LazyLock<Mutex<HashMap<String, (u64, Instant)>>> = LazyLock::new(Mutex::default);
/// So many more for this one. False: that is too much for now.
fn may_leave_out(all: &mut HashMap<String, (u64, Instant)>, who: &str, more: u64, now: Instant) -> bool {
    let left = |&(n, at): &(u64, Instant)| n.saturating_sub((ZEROS as u128 * now.saturating_duration_since(at).as_millis() / AGAIN.as_millis()) as u64);
    all.retain(|_, x| left(x) > 0);
    let sum = all.get(who).map_or(0, left).saturating_add(more);
    if sum > ZEROS {
        return false;
    }
    all.insert(who.into(), (sum, now));
    true
}

pub struct Reading {
    files: Files,
    card: Card,
    /// Where it goes on. It has the last piece of the file in memory, and maybe the next one.
    from: Option<(Box<dyn Read + Send>, u64)>,
    /// Of a file in cheaper storage: the block that was read last, which is right, and where it begins.
    block: Option<(u64, Vec<u8>)>,
    /// The block that was found right without being kept, for lack of room: where it begins.
    sure: Option<u64>,
    /// Its card is as `Files::proven` gives it.
    proven: bool,
    kept: Share,
    used: Instant,
    trace: Trace,
    sent: u64,
}
impl Reading {
    fn new(files: Files, card: Card, trace: Trace, who: String) -> Reading {
        Reading { files, card, from: None, block: None, sure: None, proven: false, kept: super::KEPT.of(who), used: Instant::now(), trace, sent: 0 }
    }
    /// Gives back what it has in memory, if it was not used just now.
    pub fn rest(&mut self) {
        if (self.from.is_some() || self.block.is_some()) && self.used.elapsed() > IDLE {
            (self.from, self.block) = (None, None);
            self.kept.set(0);
        }
    }
    pub fn attrs(&self) -> Attrs {
        of_card(&self.card)
    }
    pub fn key(&self) -> (&str, &str) {
        (&self.card.bucket, &self.card.key)
    }
    /// So many bytes from there, or as many as there are. None: that is behind the end.
    pub fn read(&mut self, at: u64, len: usize) -> Did<Option<Vec<u8>>> {
        if at >= self.card.size {
            return Ok(None);
        }
        let mut b = vec![0; (len.min(MOST_DATA) as u64).min(self.card.size - at) as usize];
        // (what comes from elsewhere isn't read in pieces)
        let holds = if self.card.far.is_some() { LINE } else { 2 * self.card.size.min(PART as u64) as usize };
        self.used = Instant::now();
        // (what comes back from there is known to be right at the end of a block, and a program may never read as far as that)
        if let Some(n) = tiers::block_of(&self.card) {
            if self.kept.set(holds + n as usize) {
                self.read_blocks(at, &mut b, n)?;
                self.sent += b.len() as u64;
                return Ok(Some(b));
            }
            self.block = None;
            self.make_sure(at, at + b.len() as u64, n)?;
        }
        let mut from = self.take(at)?;
        from.read_exact(&mut b)?;
        self.sent += b.len() as u64;
        // (without room for it, the next read finds its place anew)
        let end = at + b.len() as u64;
        if end < self.card.size && self.kept.set(holds) {
            self.from = Some((from, end));
        } else {
            self.kept.set(0);
        }
        Ok(Some(b))
    }
    /// The content from there on.
    fn take(&mut self, at: u64) -> Did<Box<dyn Read + Send>> {
        match self.from.take().filter(|f| f.1 == at) {
            Some((from, _)) => Ok(from),
            None => self.files.read(&self.card, at, self.card.size).map_or_else(|| failure("The file was replaced or deleted while it was read. Read it again."), Ok),
        }
    }
    /// Reads the blocks of this length that the bytes from..to are in, and keeps nothing of them: they are right, or this is an error.
    fn make_sure(&mut self, from: u64, to: u64, len: u64) -> Did<()> {
        for begin in (from / len * len..to).step_by(len as usize) {
            let end = (begin + len).min(self.card.size);
            if self.sure != Some(begin) {
                let Some(mut all) = self.files.read(&self.card, begin, end) else { return failure("The file was replaced or deleted while it was read. Read it again.") };
                if io::copy(&mut all, &mut io::sink())? < end - begin {
                    return failure("The file is shorter than it was.");
                }
                self.sure = Some(begin);
            }
        }
        Ok(())
    }
    /// Its bytes go into another file, so from now on each block of them can be compared.
    fn prove(&mut self) -> Did<()> {
        if !self.proven {
            (self.card, self.proven) = (self.files.proven(&self.card)?, true);
        }
        Ok(())
    }
    /// Fills `b` from whole blocks of this length.
    fn read_blocks(&mut self, mut at: u64, mut b: &mut [u8], len: u64) -> Did<()> {
        while !b.is_empty() {
            let begin = at / len * len;
            if self.block.as_ref().is_none_or(|x| x.0 != begin) {
                let (end, mut from) = ((begin + len).min(self.card.size), self.take(begin)?);
                let mut all = self.block.take().map_or(vec![], |x| x.1);
                all.resize((end - begin) as usize, 0);
                from.read_exact(&mut all)?;
                self.block = Some((begin, all));
                self.from = (end < self.card.size).then_some((from, end));
            }
            let Some((_, all)) = &self.block else { continue };
            let n = (&all[(at - begin) as usize..]).read(b)?;
            (at, b) = (at + n as u64, &mut b[n..]);
        }
        Ok(())
    }
}
impl Drop for Reading {
    fn drop(&mut self) {
        self.trace.sent(self.sent, Sent::Whole);
    }
}

/// How the file takes its place when it is closed.
#[derive(PartialEq)]
enum End {
    /// Whatever is there.
    Any,
    /// Only if there is none.
    New,
    /// Only if the old one, of which something is kept, is still the same.
    Same,
}
pub struct Writing {
    files: Files,
    bucket: String,
    key: String,
    end: End,
    /// The old file, whose content stays where nothing else is written, and how much of it counts.
    old: Option<Reading>,
    keep: u64,
    /// The size that the program has set.
    size: u64,
    /// All goes to the end.
    append: bool,
    /// So much is written, in these pieces and this blob.
    at: u64,
    pieces: Vec<Piece>,
    blob: Option<Writer>,
    md5: Md5,
    /// What has come too early, by its place.
    early: BTreeMap<u64, Vec<u8>>,
    waiting: usize,
    /// For that, and for the piece of the blob that isn't full yet.
    share: Share,
    /// How many zeros stand where nothing was sent, and how many of them were more than what was.
    zeros: u64,
    beyond: u64,
    who: String,
    /// Something is different from the old file.
    changed: bool,
    room: Coming,
    taken: u64,
    /// When the file was changed, as its sender says.
    time: Option<u32>,
    failed: Option<No>,
    trace: Trace,
    came: u64,
}
impl Writing {
    pub fn attrs(&self) -> Attrs {
        let size = self.at.max(self.keep).max(self.size).max(self.early.last_key_value().map_or(0, |(at, d)| at + d.len() as u64));
        Attrs::file(size, self.time.unwrap_or(wire::seconds(now_ms())))
    }
    pub fn key(&self) -> (&str, &str) {
        (&self.bucket, &self.key)
    }
    /// The old content, as long as nothing was written.
    pub fn read(&mut self, at: u64, len: usize) -> Did<Option<Vec<u8>>> {
        match &mut self.old {
            _ if self.changed => failure("What is being written can be read when the file is closed."),
            Some(old) => old.read(at, len),
            None => Ok(None),
        }
    }
    /// The old file is not read any more just now: see Reading::rest.
    pub fn rest(&mut self) {
        self.old.iter_mut().for_each(Reading::rest);
    }
    /// Counts the memory that it takes, with so much more that waits and comes into the blob. False: there is no room for it.
    fn counts(&mut self, waits: usize, comes: usize) -> bool {
        let parts = self.early.len() + (waits > 0) as usize;
        self.share.set(self.waiting + waits + parts * BESIDE + self.blob.as_ref().map_or(0, |b| b.holds_with(comes)))
    }
    /// After one error the file isn't stored any more, whatever else comes.
    fn lasting<T>(&mut self, f: impl FnOnce(&mut Writing) -> Did<T>) -> Did<T> {
        if let Some(no) = &self.failed {
            return Err(no.clone());
        }
        f(self).inspect_err(|no| {
            self.failed = Some(no.clone());
            (self.blob, self.early, self.waiting) = (None, BTreeMap::new(), 0);
            self.share.set(0);
            self.room = Coming::default();
        })
    }
    pub fn write(&mut self, at: u64, data: &[u8]) -> Did<()> {
        self.lasting(|w| {
            w.came += data.len() as u64;
            w.changed = true;
            let at = if w.append { w.at } else { at };
            if at.checked_add(data.len() as u64).is_none_or(|end| end > i64::MAX as u64) {
                return failure("No file is that long.");
            }
            if at < w.at {
                return failure("A file is written from its beginning to its end here. Write it anew as a whole.");
            }
            if at > w.at {
                if !w.counts(data.len(), 0) {
                    return failure("Too much of the files that are being written waits for what belongs before it. Write each from its beginning on.");
                }
                w.waiting += data.len();
                if let Some(old) = w.early.insert(at, data.to_vec()) {
                    w.waiting -= old.len();
                }
                // (each has its own room beside its bytes)
                if w.waiting + w.early.len() * BESIDE <= WAITING {
                    return Ok(());
                }
                // nothing came for the gap, so nothing is meant to
                let first = *w.early.first_key_value().unwrap().0;
                w.fill(first)?;
            } else {
                w.add(data)?;
            }
            w.take_early()
        })
    }
    fn take_early(&mut self) -> Did<()> {
        while let Some(e) = self.early.first_entry().filter(|e| *e.key() <= self.at) {
            let (at, data) = e.remove_entry();
            self.waiting -= data.len();
            if at < self.at {
                return failure("Two parts of this file overlap.");
            }
            self.add(&data)?;
        }
        self.counts(0, 0);
        Ok(())
    }
    fn add(&mut self, mut data: &[u8]) -> Did<()> {
        while !data.is_empty() {
            let len = self.blob.get_or_insert_with(|| self.files.blobs().begin()).len();
            let (a, b) = data.split_at((data.len() as u64).min(PIECE - len) as usize);
            if !self.counts(0, a.len()) {
                return failure("Too many files are being written at the same time for the memory that there is. Write fewer of them at a time.");
            }
            let Some(blob) = &mut self.blob else { return failure("This file is not written any more.") };
            blob.add(a)?;
            self.md5.add(a);
            (self.at, data) = (self.at + a.len() as u64, b);
            if blob.len() == PIECE {
                self.end_blob()?;
            }
        }
        if self.at > self.taken {
            self.taken = self.at + MORE;
            self.files.came(&mut self.room, &self.bucket, What::File(&self.key), self.at)?;
        }
        Ok(())
    }
    fn end_blob(&mut self) -> Did<()> {
        if let Some(b) = self.blob.take() {
            let (id, len) = b.finish()?;
            self.pieces.push(Piece { id, len });
        }
        Ok(())
    }
    /// Goes on up to there with what the old file has, and with zeros behind its end.
    fn fill(&mut self, to: u64) -> Did<()> {
        while self.at < to {
            let (at, kept) = (self.at, self.keep.min(to));
            if at < kept
                && let Some(old) = &mut self.old
            {
                old.prove()?;
                let Some(b) = old.read(at, (kept - at).min(MOST_DATA as u64) as usize)? else { return failure("The old file is shorter than it was.") };
                self.add(&b)?;
                continue;
            }
            // all gaps of a file count together, beside what was really sent for it
            let beyond = (self.zeros + to - at).saturating_sub(self.came);
            if beyond > self.beyond {
                if !may_leave_out(&mut lock(&GAPS), &self.who, beyond - self.beyond, Instant::now()) {
                    return failure("A file is written from its beginning to its end here, without large gaps.");
                }
                self.beyond = beyond;
            }
            if to > self.taken {
                // (none are written if the bucket has no room for all of them)
                self.taken = to + MORE;
                self.files.came(&mut self.room, &self.bucket, What::File(&self.key), to)?;
            }
            self.zeros += (to - at).min(MOST_DATA as u64);
            self.add(&vec![0; (to - at).min(MOST_DATA as u64) as usize])?;
        }
        Ok(())
    }
    /// Cuts the file there, or makes it so long.
    pub fn set_size(&mut self, size: u64) -> Did<()> {
        self.lasting(|w| {
            if size == 0 {
                (w.at, w.blob, w.md5, w.waiting) = (0, None, Md5::new(), 0);
                w.early.clear();
                w.share.set(0);
                let ids: Vec<_> = w.pieces.drain(..).map(|p| p.id).collect();
                w.files.drop_blobs(&ids);
            } else if size < w.attrs().size.unwrap_or(0) {
                // (all that has come early may be cut off by this)
                w.fill_early()?;
                if size < w.at {
                    return failure("What was written can't be cut off again. Write the file anew.");
                }
            }
            w.changed = true;
            (w.keep, w.size) = (w.keep.min(size), size);
            Ok(())
        })
    }
    fn fill_early(&mut self) -> Did<()> {
        while let Some((first, _)) = self.early.first_key_value() {
            let first = *first;
            self.fill(first)?;
            self.take_early()?;
        }
        Ok(())
    }
    pub fn set_time(&mut self, time: u32) {
        self.time = Some(time);
    }
    /// Stores the file.
    pub fn close(mut self) -> Did<()> {
        let done = self.lasting(Writing::store);
        let status = match &done {
            Ok(()) => ("200 OK", ""),
            Err(no) => super::talk::status(no),
        };
        self.trace.answered(status.0, self.came);
        self.trace.refused(status.1);
        done
    }
    fn store(&mut self) -> Did<()> {
        if !self.changed
            && let Some(old) = &self.old
        {
            return match self.time {
                Some(t) if old.attrs().time != Some(t) => set_time(&mut self.files, &self.bucket, &self.key, t),
                _ => Ok(()),
            };
        }
        self.fill_early()?;
        self.fill(self.keep.max(self.size))?;
        self.end_blob()?;
        let mut card = Card {
            bucket: self.bucket.clone(),
            key: self.key.clone(),
            size: self.at,
            etag: hex(&std::mem::replace(&mut self.md5, Md5::new()).done()),
            kind: kind(&self.key).into(),
            at: dated(),
            pieces: std::mem::take(&mut self.pieces),
            ..Card::default()
        };
        if let Some(old) = &self.old {
            (card.kind, card.headers, card.meta, card.tags) = (old.card.kind.clone(), old.card.headers.clone(), old.card.meta.clone(), old.card.tags.clone());
            card.meta.retain(|m| m.0 != TIME);
        }
        card.meta.extend(self.time.map(|t| (TIME.into(), t.to_string())));
        self.room = Coming::default();
        let done = match (&self.end, &self.old) {
            (End::New, _) => self.files.put_new(&card),
            (End::Same, Some(old)) => self.files.put_if(&card, &old.card.same()),
            _ => self.files.put(&card).map(|()| true),
        };
        if !matches!(done, Ok(true)) {
            self.files.let_go_unless_unclear(&card);
        }
        match (done?, &self.end) {
            (true, _) => Ok(()),
            (false, End::New) => failure("There is a file of this name already."),
            (false, _) => failure("The file was changed by somebody else meanwhile."),
        }
    }
}
impl Drop for Writing {
    fn drop(&mut self) {
        // (those that no card names)
        let ids: Vec<_> = self.pieces.drain(..).map(|p| p.id).collect();
        if !ids.is_empty() {
            self.files.drop_blobs(&ids);
        }
    }
}
/// Notes when the sender of a file says that it was changed.
pub fn set_time(files: &mut Files, bucket: &str, key: &str, time: u32) -> Did<()> {
    let set = |c: &mut Card| {
        c.meta.retain(|m| m.0 != TIME);
        c.meta.push((TIME.into(), time.to_string()));
    };
    if files.describe(bucket, key, set)?.is_some() { Ok(()) } else { missing() }
}
/// What kind of file this is, by the end of its name: SFTP has no word for it, and browsers ask for one.
fn kind(key: &str) -> &'static str {
    const KINDS: &[(&str, &str)] = &[
        ("html htm", "text/html; charset=utf-8"),
        ("css", "text/css; charset=utf-8"),
        ("js mjs", "text/javascript; charset=utf-8"),
        ("txt log", "text/plain; charset=utf-8"),
        ("md", "text/markdown; charset=utf-8"),
        ("csv", "text/csv; charset=utf-8"),
        ("json map", "application/json"),
        ("xml", "application/xml"),
        ("wasm", "application/wasm"),
        ("webmanifest", "application/manifest+json"),
        ("svg", "image/svg+xml"),
        ("png", "image/png"),
        ("jpg jpeg", "image/jpeg"),
        ("gif", "image/gif"),
        ("webp", "image/webp"),
        ("avif", "image/avif"),
        ("bmp", "image/bmp"),
        ("tif tiff", "image/tiff"),
        ("ico", "image/x-icon"),
        ("pdf", "application/pdf"),
        ("mp4 m4v", "video/mp4"),
        ("mov", "video/quicktime"),
        ("webm", "video/webm"),
        ("mp3", "audio/mpeg"),
        ("m4a", "audio/mp4"),
        ("ogg oga opus", "audio/ogg"),
        ("wav", "audio/wav"),
        ("flac", "audio/flac"),
        ("woff", "font/woff"),
        ("woff2", "font/woff2"),
        ("ttf", "font/ttf"),
        ("otf", "font/otf"),
        ("zip", "application/zip"),
        ("gz tgz", "application/gzip"),
        ("tar", "application/x-tar"),
        ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ];
    let end = key.rsplit('/').next().and_then(|name| name.rsplit_once('.')).map_or(String::new(), |e| e.1.to_ascii_lowercase());
    KINDS.iter().find(|k| !end.is_empty() && k.0.split(' ').any(|e| e == end)).map_or("binary/octet-stream", |k| k.1)
}

pub enum Opened {
    Reads(Reading),
    Writes(Box<Writing>),
}
impl Talk {
    /// `how`: the flags of the message.
    pub fn open(&mut self, bucket: &str, key: &str, how: u32) -> Did<Opened> {
        let now = self.guest.now()?;
        self.guest.may_show()?;
        let has = |f: u32| how & f != 0;
        let writes = has(wire::FOR_WRITE) || has(wire::APPEND);
        if !writes {
            // (whoever may only list learns from this that it is there, as from the list)
            now.may(Act::GetObject, bucket, key)?;
            let mut files = self.guest.files(vec![]);
            let found = if files.bucket(bucket)?.is_some() { files.card(bucket, key)? } else { None };
            let trace = self.trace("get", Some(Sum::Reads), bucket, key);
            return match found {
                Some(card) => Ok(Opened::Reads(Reading::new(files, card, trace, self.guest.id()))),
                None => self.absent(trace, &now, bucket, key),
            };
        }
        now.may(Act::PutObject, bucket, key)?;
        self.guest.may_change_here()?;
        let mut files = self.guest.files(vec![need(Act::PutObject, bucket, key)]);
        if files.bucket(bucket)?.is_none() {
            return missing();
        }
        // Without a word that the old content goes, what isn't written anew stays. Whoever can't read it can't have that.
        let fresh = has(wire::TRUNCATE) || has(wire::NEW);
        let reads = now.can(Act::GetObject, bucket, key);
        if !fresh && !reads {
            return denied();
        }
        let seen = reads || now.lists(bucket, super::look::folder_of(key));
        let there = if seen { files.card(bucket, key)? } else { None };
        if there.is_none() && seen && super::look::anything(&mut files, bucket, &format!("{key}/"))? {
            return failure("There is a folder of this name.");
        }
        if there.is_some() && has(wire::NEW) {
            return failure("There is a file of this name already.");
        }
        if there.is_none() && !has(wire::CREATE) {
            return if seen { missing() } else { denied() };
        }
        let trace = self.trace("put", Some(Sum::Writes), bucket, key);
        let old = there.filter(|_| !fresh).map(|c| Reading::new(self.guest.files(vec![]), c, Trace::none(), self.guest.id()));
        let end = match () {
            _ if has(wire::NEW) => End::New,
            _ if old.is_some() => End::Same,
            _ => End::Any,
        };
        let keep = old.as_ref().map_or(0, |o| o.card.size);
        let mut w = Writing {
            files,
            bucket: bucket.into(),
            key: key.into(),
            end,
            old,
            keep,
            size: 0,
            append: has(wire::APPEND),
            at: 0,
            pieces: vec![],
            blob: None,
            md5: Md5::new(),
            early: BTreeMap::new(),
            waiting: 0,
            share: super::HELD.of(self.guest.id()),
            zeros: 0,
            beyond: 0,
            who: self.guest.id(),
            changed: false,
            room: Coming::default(),
            taken: 0,
            time: None,
            failed: None,
            trace,
            came: 0,
        };
        if w.append && keep > 0 {
            w.fill(keep)?;
        }
        Ok(Opened::Writes(Box::new(w)))
    }
    fn absent(&self, mut trace: Trace, now: &super::guest::Now, bucket: &str, key: &str) -> Did<Opened> {
        let no = if now.lists(bucket, super::look::folder_of(key)) { missing() } else { denied() };
        if let Err(no) = &no {
            let (status, code) = super::talk::status(no);
            trace.answered(status, 0);
            trace.refused(code);
        }
        no
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gaps_of_all_files_together() {
        let (mut all, t) = (HashMap::new(), Instant::now());
        let mut ask = |who, n, s| may_leave_out(&mut all, who, n, t + Duration::from_secs(s));
        assert!(ask("a", ZEROS / 2, 0) && ask("a", ZEROS / 2, 0) && !ask("a", 1, 0) && ask("b", ZEROS, 0) && !ask("c", u64::MAX, 0));
        assert!(!ask("a", ZEROS / 2 + 1, 1800) && ask("a", ZEROS / 2, 1800) && ask("a", ZEROS, 3600 * 2));
        assert_eq!(all.len(), 1);
    }
    #[test]
    fn kinds_by_name() {
        assert_eq!([kind("a/b.PNG"), kind("a.b/c"), kind("x"), kind(".htm"), kind("a.")], ["image/png", "binary/octet-stream", "binary/octet-stream", "text/html; charset=utf-8", "binary/octet-stream"]);
    }
}

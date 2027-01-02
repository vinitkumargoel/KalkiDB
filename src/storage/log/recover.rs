//! Opening the data files: what has to be there, what is read back, and what a crash has left unfinished.
use super::RESTORE;
use super::packed;
use super::packed::Pack;
use crate::base::sys;
use crate::base::lock::Mutex;
use crate::base::sys::{FileExt, private};
use crate::types::bson::{hash_bytes, rd32, rd64};
use std::io;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use super::{CHUNK, FEATURES, FORMAT, Log, MAGIC, MAGIC_1, MARK, SEG, SHDR, SLOTS, shrink};
use super::history::{Point, Points};
use super::list::{UNSURE, drop_reached, list_sum, read_list, read_reached, slot_of};
use super::memory::{COLD, PIECE};
use super::append::NAMING;
use super::patch::{RESIZED, UNDOING};
use super::record::{NEVER, Rec, Stamp, chained, sum_before};
use std::sync::atomic::Ordering::*;

/// The segment files in a directory: slot, path.
pub(super) fn segments(dir: &Path) -> io::Result<Vec<(usize, PathBuf)>> {
    let mut all = vec![];
    for e in std::fs::read_dir(dir)? {
        let path = e?.path();
        if let Some(slot) = slot_of(&path) {
            all.push((slot, path));
        }
    }
    Ok(all)
}
/// A segment's header, or zeros when the file is too short for one.
pub(super) fn header(file: &File) -> io::Result<[u8; SHDR as usize]> {
    let mut h = [0; SHDR as usize];
    if file.metadata()?.len() >= SHDR {
        file.read_exact_at(&mut h, 0)?;
    }
    Ok(h)
}
pub(super) fn intact(h: &[u8]) -> bool {
    [MAGIC, MAGIC_1].iter().any(|m| h[..8] == m[..]) && hash_bytes(1, &h[8..32]) == rd64(&h[32..])
}
/// Refuses a directory with segments that only a newer program can read. Changes nothing, and must come before anything that does or
/// that reads another file there: those may be newer too. Damaged headers, and those the disk can't read, are left for open() to tell of. A file or directory that
/// isn't there is fine: another server may be at work in it, or none has been yet.
pub fn readable(dir: &Path) -> io::Result<()> {
    let there = |e: &io::Error| e.kind() != io::ErrorKind::NotFound;
    let all = match segments(dir) {
        Err(e) if !there(&e) => return Ok(()),
        r => r?,
    };
    for (_, path) in all {
        let start = Instant::now();
        let h = match File::open(&path) {
            Err(e) if !there(&e) => continue,
            f => header(&f?),
        };
        if packed::is_slow(start) {
            packed::FAR.store(true, Relaxed);
        }
        let Some(h) = h.ok().filter(|h| intact(h)) else { continue };
        let (format, unknown) = (h[25], rd32(&h[26..]) & !FEATURES);
        let what = match () {
            _ if format > FORMAT => format!("it has file format {format}, and this version reads formats up to {FORMAT}"),
            _ if unknown != 0 => format!("it uses features of the file format that this version does not know (bits {unknown:#x})"),
            _ => continue,
        };
        return Err(io::Error::other(format!(
            "{} was written by a newer version of KalkiDB: {what}. The data is not damaged and nothing was changed. Open it with the newer version",
            path.display()
        )));
    }
    Ok(())
}
/// Did a server stop here because it could not flush?
pub fn unsure(dir: &std::path::Path) -> bool {
    dir.join(UNSURE).exists()
}
/// Puts on disk what the files hold, after a flush has failed. The kernel may take what it could not write for written: it shows it
/// to readers, but no later flush would try again, and what is confirmed after it would be lost together with it. So everything
/// behind the place up to which the log was certainly on disk is written once more.
pub fn settle(dir: &std::path::Path) -> io::Result<()> {
    let sure = read_list(dir)?.map_or(0, |l| l.0.0); // ("reached" may speak of the flush that failed after all)
    let mut b = vec![0; 1 << 20];
    for e in std::fs::read_dir(dir)? {
        let path = e?.path();
        if path.extension().is_none_or(|x| x != "seg") {
            continue;
        }
        let file = File::options().read(true).write(true).open(&path)?;
        let len = file.metadata()?.len();
        let mut h = [0; 16];
        if len < SHDR || file.read_exact_at(&mut h, 0).is_ok() && [MAGIC, MAGIC_1].iter().any(|m| h[..8] == m[..]) && rd64(&h[8..]) < sure {
            continue;
        }
        let mut at = 0;
        while at < len {
            let part = &mut b[..(len - at).min(1 << 20) as usize];
            file.read_exact_at(part, at)?;
            if part.iter().any(|&x| x != 0) {
                file.write_all_at(part, at)?;
            }
            at += part.len() as u64;
        }
        file.sync_all()?;
    }
    sys::sync_dir(dir)?;
    if unsure(dir) { std::fs::remove_file(dir.join(UNSURE)) } else { Ok(()) }
}

/// What a segment's header says.
pub(super) struct Head {
    pub(super) seq: u64,
    /// Where the segment before it ends, and whether that one was safely on disk.
    pub(super) want: u64,
    pub(super) safe: bool,
    /// It starts inside a group.
    pub(super) inside: bool,
    /// The file "list" was there before it.
    pub(super) listed: bool,
    /// Where its records end, where the file is longer than that. 0: it isn't.
    pub(super) end: u64,
    /// The newest optime before it, in case all records that have one are cleaned away.
    pub(super) start: Stamp,
}
impl Head {
    /// None: this is no header, or a damaged one.
    pub(super) fn read(h: &[u8; SHDR as usize]) -> Option<Head> {
        if !intact(h) {
            return None;
        }
        let known = sum_before(h) == rd32(&h[60..]);
        let start = if known { Stamp { ts: rd64(&h[48..]), term: rd32(&h[56..]), ..NEVER } } else { NEVER };
        Some(Head { seq: rd64(&h[8..]), want: rd64(&h[16..]), safe: h[40] == 1, inside: h[24] == 1, listed: h[30] == 1, end: rd32(&h[44..]) as u64, start })
    }
}
/// A segment file whose records have not been read yet.
struct Unread {
    slot: usize,
    file: File,
    /// Its length, or that of its content where it is compressed.
    len: u64,
    head: Head,
}
/// The segments of a directory by their numbers, which slots have a file, and files that were created just before a crash and never used.
fn unread(dir: &Path, only: bool) -> io::Result<(BTreeMap<u64, Unread>, Vec<bool>, Vec<PathBuf>)> {
    let mut unused = vec![];
    let mut found = BTreeMap::new();
    let mut taken = vec![false; SLOTS];
    for (slot, path) in segments(dir)? {
        // we never give a file such a number: somebody else's, which is not ours to touch
        if slot >= SLOTS {
            continue;
        }
        let file = File::options().read(true).write(!only).open(&path)?;
        // no segment is longer, so what somebody has put behind it is not looked at
        let mut len = file.metadata()?.len().min(SEG);
        let h = header(&file)?;
        let Some(head) = Head::read(&h) else {
            if len > SHDR && !blank(&file, file.metadata()?.len())? {
                return Err(io::Error::other(format!("{} is not a KalkiDB segment, or its beginning is damaged. {RESTORE}", path.display())));
            }
            unused.push(path);
            continue;
        };
        if let Some(p) = Pack::of(&file, &h).map_err(|e| io::Error::other(format!("{}: {e}. {RESTORE}", path.display())))? {
            len = p.len;
        }
        taken[slot] = true;
        found.insert(head.seq, Unread { slot, file, len, head });
    }
    Ok((found, taken, unused))
}
/// Is there nothing but zeros in a file?
fn blank(file: &File, len: u64) -> io::Result<bool> {
    let (mut b, mut at) = (vec![0; 1 << 16], 0);
    while at < len {
        let part = &mut b[..(len - at).min(1 << 16) as usize];
        file.read_exact_at(part, at)?;
        if part.iter().any(|&x| x != 0) {
            return Ok(false);
        }
        at += part.len() as u64;
    }
    Ok(true)
}
/// The log while it is read from its files, oldest segment first.
struct Recovery {
    log: Log,
    /// Nothing may be changed in the directory.
    only: bool,
    /// Everything newer than this optime is to go.
    cut: Option<u64>,
    /// What is not read yet, by number.
    found: BTreeMap<u64, Unread>,
    /// Which slots have a file.
    taken: Vec<bool>,
    /// The number of a segment and the place in it that had certainly been written.
    end: (u64, u64),
    /// Bytes of the files that will not stay in memory.
    surplus: i64,
    /// The last segment read so far: slot, number, where its records end, and its file. Slots and numbers of those before it.
    last: Option<(usize, u64, u64, File)>,
    before: Vec<(usize, u64)>,
    /// The records of a group whose end has not been met.
    group: Vec<u64>,
    /// The optime of the last record that has one, and of the last that counts.
    seen: u64,
    newest: Stamp,
    /// See Log::marks, and the bytes since the last of them.
    marks: Vec<(u64, u64)>,
    unmarked: u64,
    /// From this record on everything is taken out.
    cut_at: Option<u64>,
    /// The points to look at, by segment, and which of them were right.
    asked: BTreeMap<u64, BTreeSet<(u32, u64)>>,
    met: HashSet<(u64, u32, u64)>,
}
impl Recovery {
    fn new(dir: PathBuf, only: bool, cut: Option<u64>, points: &[Points]) -> io::Result<Recovery> {
        let (found, taken, unused) = unread(&dir, only)?;
        let mut log = Log::blank(dir)?;
        if let Some(f) = found.values().find(|f| f.slot >= log.slots) {
            return Err(log.beyond(&log.path(f.slot)));
        }
        #[cfg(feature = "embed")]
        crate::base::fail::watch(log.base, SEG as usize * log.slots, super::unreadable);
        let list = read_list(&log.dir)?;
        if list.is_none() && found.values().any(|f| f.head.listed) {
            return Err(io::Error::other(format!("the file \"list\" is missing, which says what data files there have to be: some of those may be missing too. {RESTORE}")));
        }
        log.has_list.store(list.is_some(), Relaxed);
        log.list_sum.store(list_sum(&log.dir), Relaxed);
        let (end, listed) = list.unwrap_or_default();
        *log.listed.get_mut().unwrap() = end;
        if let Some(seq) = listed.iter().find(|&s| !found.contains_key(s)) {
            return Err(io::Error::other(format!("a data file, segment number {seq}, is missing or cut short. {RESTORE}")));
        }
        // a flush had got here: whatever is missing before that is damage, and no write cut short
        let end = read_reached(&log.dir).map_or(end, |r| r.max(end));
        if found.last_key_value().map_or(0, |f| *f.0) < end.0 {
            return Err(io::Error::other(format!("a data file, segment number {}, is missing or cut short. {RESTORE}", end.0)));
        }
        if !only {
            unused.iter().try_for_each(std::fs::remove_file)?;
        }
        let surplus = found.values().map(|f| f.len as i64).sum::<i64>() - log.roomy as i64;
        let mut asked: BTreeMap<u64, BTreeSet<(u32, u64)>> = BTreeMap::new();
        points.iter().flat_map(|p| p.from.iter().chain([&p.end])).for_each(|p| _ = asked.entry(p.seq).or_default().insert((p.pos, p.chain)));
        Ok(Recovery {
            log,
            only,
            cut,
            found,
            taken,
            end,
            surplus,
            last: None,
            before: vec![],
            group: vec![],
            seen: 0,
            newest: NEVER,
            marks: vec![],
            unmarked: 0,
            cut_at: None,
            asked,
            met: HashSet::new(),
        })
    }
    /// The records end here. Refuses that where more had been written.
    fn reached(&self, seq: u64, pos: u64) -> io::Result<()> {
        if (seq, pos) >= self.end {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "the data ends at byte {pos} of segment number {seq}, but byte {} of number {} had been written: a data file is cut short or damaged. {RESTORE}",
            self.end.1, self.end.0
        )))
    }
    /// Remembers the segment that was read last.
    fn keep(&mut self, slot: usize, seq: u64, pos: u64, file: File) {
        self.before.extend(self.last.take().map(|x| (x.0, x.1)));
        self.last = Some((slot, seq, pos, file));
    }
    /// Hands the records of a segment on, up to the first that is not intact, or that is to be cut off. Returns where that is.
    fn scan(&mut self, seq: u64, f: &Unread, replay: &mut impl FnMut(&Log, u64, &Rec)) -> io::Result<u64> {
        let (slot, len, log) = (f.slot, f.len, &self.log);
        log.mount(slot, &f.file)?;
        // read from one end to the other now, and the first to go when memory is full
        log.advise(slot, sys::Read::InOrder);
        log.segs[slot].seq.store(seq, Relaxed);
        if !f.head.inside {
            // of a group that goes on in here the end may be missing, and then it never happened
            if f.head.start.ts > self.newest.ts {
                self.newest = f.head.start;
            }
            // its end was in a segment that has been emptied and deleted
            self.group.drain(..).for_each(|off| replay(log, off, &log.rec(off)));
        }
        let mut pos = SHDR;
        let mut chain = 0;
        let mut ask = self.asked.remove(&seq).unwrap_or_default().into_iter().peekable();
        let mut asked = 0;
        loop {
            // well ahead, so that a disk that has to seek reads one long piece after the other
            if pos + 4 * PIECE > asked && asked < len {
                log.prefetch(slot as u64 * SEG + asked, (4 * PIECE).min(len - asked) as usize);
                asked += 4 * PIECE;
                // What will not stay in memory anyway makes room itself. Else the kernel looks for some with every page, and reads
                // less and less ahead.
                if self.surplus > 0 && asked >= 12 * PIECE {
                    self.surplus -= 4 * PIECE as i64;
                    log.forget(slot, &f.file, asked - 12 * PIECE, 4 * PIECE);
                }
            }
            let Some(r) = log.valid(slot, pos, len) else { break };
            let off = slot as u64 * SEG + pos;
            if let Some(s) = r.stamp() {
                if self.cut.is_some_and(|c| s.ts > c) {
                    self.cut_at = Some(self.group.first().copied().unwrap_or(off));
                    break;
                }
                if s.ts != self.seen {
                    self.seen = s.ts;
                    log.segs[slot].entries.fetch_add(1, Relaxed);
                }
                self.unmarked += r.size;
                if self.unmarked >= MARK && self.group.is_empty() {
                    self.unmarked = 0;
                    self.marks.push((s.ts, off));
                }
            }
            log.segs[slot].used.store((pos + r.size) as u32, Relaxed);
            pos += r.size;
            chain = chained(chain, log.sum(off));
            while let Some((at, c)) = ask.next_if(|a| a.0 as u64 <= pos) {
                if (at as u64, c) == (pos, chain) {
                    self.met.insert((seq, at, c));
                }
            }
            if r.part {
                self.group.push(off);
                continue;
            }
            self.group.drain(..).for_each(|off| replay(log, off, &log.rec(off)));
            replay(log, off, &r);
            self.newest = r.stamp().unwrap_or(self.newest);
        }
        log.segs[slot].chain.store(chain, Relaxed);
        Ok(pos)
    }
    /// Goes on from a segment whose records end at `pos`: is that where they should, and may the next one follow?
    fn settle(&mut self, seq: u64, f: Unread, pos: u64) -> io::Result<()> {
        let Unread { slot, mut file, len, head } = f;
        self.log.segs[slot].used.store(pos as u32, Relaxed);
        self.log.checked(slot);
        let is_last = self.found.is_empty();
        if is_last {
            self.reached(seq, pos)?;
        } else {
            let own = if head.end != 0 { head.end } else { len };
            let (want, safe) = self.found.get(&(seq + 1)).map_or((own, true), |n| (n.head.want, n.head.safe));
            if pos != want {
                if safe {
                    return Err(io::Error::other(format!("segment {slot:05}.seg is damaged at byte {pos} of {want}. {RESTORE}")));
                }
                self.reached(seq, pos)?;
                // Power was lost before this segment reached the disk: nothing after it was promised to anyone.
                eprintln!("recovery: dropping writes that had not reached the disk after segment {slot:05} byte {pos}");
                for n in std::mem::take(&mut self.found).into_values() {
                    if !self.only {
                        sys::remove(&self.log.path(n.slot))?;
                    }
                    self.taken[n.slot] = false;
                }
            }
        }
        if pos < len && !self.only {
            if is_last {
                self.torn(slot, pos, len)?;
            }
            file = self.log.own_file(slot, file, pos, false)?;
        }
        if let Some(n) = self.found.get(&(seq + 1)).filter(|n| !n.head.safe && !self.only) {
            // The process ended before it had flushed this segment. What is written from now on is confirmed on its own flush, so
            // a power cut must not take this one, and with it all that follows.
            file.sync_all()?;
            File::options().write(true).open(self.log.path(n.slot))?.write_all_at(&[1], 40)?;
        }
        self.keep(slot, seq, pos, file);
        Ok(())
    }
    /// Tells of what is behind the last record of the log, and saves it if that is more than a torn write.
    fn torn(&self, slot: usize, pos: u64, len: u64) -> io::Result<()> {
        let log = &self.log;
        if log.bytes(slot, pos, len).iter().all(|&b| b == 0) {
            return Ok(());
        }
        eprintln!("recovery: dropping a write cut short at segment {slot:05} byte {pos}");
        // Whole records behind it mean more than a torn last write: keep the bytes for someone to look at.
        // Half a document can be anything. Without the first look much of it would pass for the head of a record of many MB.
        if (pos + 8..len).step_by(8).any(|p| log.likely(slot, p, len) && log.valid(slot, p, len).is_some()) {
            let to = log.dir.join(format!("dropped-{slot:05}-{pos}"));
            private(&to)?.write_all(log.bytes(slot, pos, len))?;
            eprintln!("recovery: intact records followed it; they were not on disk when the server stopped, or the file was damaged later. Saved as {}", to.display());
        }
        Ok(())
    }
    /// Takes the record at `off` and all that follow out of the log, and hands them to `gone`.
    fn take_out(&mut self, off: u64, mut gone: impl FnMut(&Rec)) -> io::Result<()> {
        let log = &self.log;
        let (to, pos) = ((off / SEG) as usize, off % SEG);
        // every segment, oldest first; those from here on lose their records
        let read = std::mem::take(&mut self.before).into_iter().chain(self.last.take().map(|x| (x.0, x.1)));
        let mut all: Vec<(usize, u64)> = read.chain(self.found.iter().map(|(seq, x)| (x.slot, *seq))).collect();
        self.found.clear(); // a name that is taken away is only free again when nobody has the file open
        let rest = all.split_off(all.iter().position(|x| x.0 == to).unwrap());
        for &(slot, _) in &rest {
            let file = File::open(log.path(slot))?;
            let (mut p, end) = (if slot == to { pos } else { SHDR }, log.mount(slot, &file)?);
            while let Some(r) = log.valid(slot, p, end) {
                p += r.size;
                gone(&r);
            }
        }
        // the list of what must be there comes first: a log longer than it says is fine, a shorter one is not
        if self.end > (rest[0].1, pos) {
            drop_reached(&log.dir)?;
            sys::sync_dir(&log.dir)?;
            *log.listed.lock().unwrap() = (rest[0].1, pos);
            log.write_list(None)?;
        }
        // newest first: a crash in here leaves a log that merely ends later
        for &(slot, _) in rest[1..].iter().rev() {
            if sys::DIRECT {
                log.unmap(slot)?;
            }
            sys::remove(&log.path(slot))?;
            sys::sync_dir(&log.dir)?;
            self.taken[slot] = false;
            for a in [&log.segs[slot].used, &log.segs[slot].live, &log.segs[slot].tomb, &log.segs[slot].entries] {
                a.store(0, Relaxed);
            }
            log.segs[slot].seq.store(0, Relaxed);
            log.unmap(slot)?;
        }
        let file = log.own_file(to, File::options().read(true).write(true).open(log.path(to))?, pos, true)?;
        log.recount(to, pos);
        self.marks.retain(|m| if (m.1 / SEG) as usize == to { m.1 < off } else { self.taken[(m.1 / SEG) as usize] });
        self.last = Some((to, rest[0].1, pos, file));
        Ok(())
    }
    /// Empties the points that the log does not agree with.
    fn agree(&self, points: &mut [Points]) {
        // (what lies behind a cut is no longer there)
        let ends: HashMap<u64, u32> = self.log.segs.iter().map(|s| (s.seq.load(Relaxed), s.used.load(Relaxed))).filter(|s| s.0 != 0).collect();
        let holds = |p: &Point| self.met.contains(&(p.seq, p.pos, p.chain)) && ends.get(&p.seq).is_some_and(|e| p.pos <= *e);
        for p in points {
            // Segments may have been cleaned away: their records are elsewhere now. But none may have other content.
            p.from.retain(|p| ends.contains_key(&p.seq));
            if !holds(&p.end) || !p.from.iter().all(holds) {
                *p = Points::default();
            }
        }
    }
    /// The log, ready for new records behind the last one, unless it is only read.
    fn finish(self) -> io::Result<Log> {
        let Recovery { mut log, only, taken, last, newest, marks, .. } = self;
        if let Some((slot, seq, ..)) = &last {
            log.newest.store(seq * SLOTS as u64 + *slot as u64, Relaxed);
        }
        let last = last.filter(|_| !only).map(|(slot, seq, pos, file)| Ok::<_, io::Error>((slot, seq, pos, log.own_file(slot, file, pos, true)?))).transpose()?;
        if !only {
            _ = std::fs::remove_file(log.dir.join(shrink::NEW)); // half of one that was being compressed
            sys::remove_rest(&log.dir);
            log.packs.lenient.store(false, Relaxed);
        }
        log.marks = Mutex::new(marks);
        log.segs.iter().enumerate().filter(|(_, s)| s.seq.load(Relaxed) != 0).for_each(|(slot, _)| log.advise(slot, sys::Read::Usual));
        log.go_on(last, &taken, newest, None)?;
        Ok(log)
    }
}
impl Log {
    /// Opens the directory and hands every intact record, oldest first, to `replay`. With `cut`, everything from the first
    /// record newer than that optime on is taken out of the log and given to `gone` instead. `points` are left empty where the log
    /// doesn't agree with them.
    pub fn open(dir: &str, cut: Option<u64>, points: &mut [Points], replay: impl FnMut(&Log, u64, &Rec), gone: impl FnMut(&Rec)) -> io::Result<Log> {
        Log::read(dir, false, cut, points, replay, gone)
    }
    /// Opens the directory for reading, and changes nothing in it. A group cut short at the end is still there, but not counted
    /// in last(). Nothing may be written to this log.
    pub fn look(dir: &str) -> io::Result<Log> {
        readable(Path::new(dir))?;
        Log::read(dir, true, None, &mut [], |_, _, _| {}, |_| {})
    }
    pub(super) fn read(dir: &str, only: bool, cut: Option<u64>, points: &mut [Points], mut replay: impl FnMut(&Log, u64, &Rec), gone: impl FnMut(&Rec)) -> io::Result<Log> {
        let mut all = Recovery::new(PathBuf::from(dir), only, cut, points)?;
        while all.cut_at.is_none()
            && let Some((seq, file)) = all.found.pop_first()
        {
            let pos = all.scan(seq, &file, &mut replay)?;
            if all.cut_at.is_none() { all.settle(seq, file, pos)? } else { all.keep(file.slot, seq, pos, file.file) }
        }
        if all.cut_at.is_none() && !all.group.is_empty() && !only {
            eprintln!("recovery: dropping a transaction whose commit was cut short");
            all.cut_at = Some(all.group[0]);
        }
        if let Some(off) = all.cut_at {
            all.take_out(off, gone)?;
        }
        if all.last.is_none() {
            all.reached(0, 0)?;
        }
        all.agree(points);
        all.finish()
    }
    /// Notes how much a segment holds that ends at `pos` now. The records of a group that goes as a whole were counted before its
    /// end showed that it has to.
    fn recount(&self, slot: usize, pos: u64) {
        let (mut p, mut chain, mut entries, mut seen) = (SHDR, 0, 0, 0);
        while p < pos {
            let off = slot as u64 * SEG + p;
            chain = chained(chain, self.sum(off));
            let r = self.rec(off);
            if let Some(s) = r.stamp()
                && s.ts != seen
            {
                (seen, entries) = (s.ts, entries + 1);
            }
            p += r.size;
        }
        self.segs[slot].used.store(pos as u32, Relaxed);
        self.segs[slot].chain.store(chain, Relaxed);
        self.segs[slot].entries.store(entries, Relaxed);
    }
    /// Gets everything ready for new records, which go behind the last segment. `old`: everything is on disk, and whether that segment
    /// is of an older format.
    pub(super) fn go_on(&mut self, last: Option<(usize, u64, u64, File)>, taken: &[bool], newest: Stamp, old: Option<bool>) -> io::Result<()> {
        self.measure();
        self.cold.store(if self.wide.load(Relaxed) { COLD } else { 0 }, Relaxed);
        for a in [&self.ts, &self.safe_ts] {
            a.store(newest.ts, Relaxed);
        }
        crate::base::clock::logged(newest.ts);
        let t = self.tail.get_mut().unwrap();
        (t.last, t.since, t.clock, t.pushed_ts) = (newest, newest.ts, newest.ts, newest.ts);
        t.next_slot = taken.iter().rposition(|&x| x).map_or(0, |i| i + 1);
        t.free = (0..t.next_slot).filter(|&i| !taken[i]).map(|i| i as u32).collect();
        if let Some((slot, seq, pos, file)) = last {
            if newest.ts == 0
                && let Ok(Ok(d)) = file.metadata().and_then(|m| m.modified()).map(|t| t.duration_since(std::time::UNIX_EPOCH))
            {
                crate::base::clock::been(d.as_millis() as i64);
            }
            let room = if sys::DIRECT { pos } else { file.metadata()?.len().max(pos) }; // see own_file()
            (t.slot, t.seq, t.pos, t.alloc, t.file) = (slot, seq, pos, room, Arc::new(file));
            if old.is_none() {
                t.file.sync_all()?;
                sys::sync_dir(&self.dir)?;
            }
            let old = old.unwrap_or_else(|| self.format(slot) < FORMAT);
            if sys::DIRECT {
                let room = SEG.min((pos + 1).next_multiple_of(sys::GRAIN));
                self.unmap(slot)?;
                let t = self.tail.get_mut().unwrap();
                sys::reserve_room(&t.file, pos, room)?;
                // it is not full after all, if it once was
                t.file.write_all_at(&[0; 4], 44)?;
                (t.alloc, t.window, t.pushed, t.old) = (room, SEG, pos, old);
                let file = t.file.clone();
                self.map_to_write(slot, &file, 0, room)?;
                return Ok(());
            }
            // the window starts at the chunk the next record goes to, with what the file has of it
            let from = pos / CHUNK * CHUNK;
            let features = rd32(self.bytes(slot, 26, 30));
            let have = self.bytes(slot, from, pos).to_vec();
            if from < SEG {
                self.lay(slot, from, SEG.min(from + CHUNK))?; // else it is full, and there is nothing to lay
            }
            // SAFETY: just laid there, and nobody else has the log yet.
            unsafe { std::ptr::copy_nonoverlapping(have.as_ptr(), self.addr(slot as u64 * SEG + from), have.len()) };
            let t = self.tail.get_mut().unwrap();
            (t.window, t.pushed, t.old) = (SEG.min(from + CHUNK), pos, old);
            (t.patched, t.undoing.0, t.naming.0) = (features & RESIZED != 0, features & UNDOING != 0, features & NAMING != 0);
            self.segs.iter().enumerate().filter(|(i, s)| *i != slot && s.seq.load(Relaxed) != 0).for_each(|(_, s)| s.shown.store(true, Relaxed));
        }
        Ok(())
    }
}

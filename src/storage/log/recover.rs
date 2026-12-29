//! Opening the data files: what has to be there, what is read back, and what a crash has left unfinished.
use super::packed::Pack;
use super::*;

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
/// Puts on disk what the files hold, after a flush has failed. The kernel may take what it could not write for written: it shows it
/// to readers, but no later flush would try again, and what is confirmed after it would be lost together with it. So everything
/// behind the place up to which the log was certainly on disk is written once more.
pub fn settle(dir: &std::path::Path) -> io::Result<()> {
    let sure = read_list(dir)?.map_or(0, |l| l.0.0);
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
    sys::sync_dir(dir)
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
    pub(super) fn read(dir: &str, only: bool, cut: Option<u64>, points: &mut [Points], mut replay: impl FnMut(&Log, u64, &Rec), mut gone: impl FnMut(&Rec)) -> io::Result<Log> {
        let dir = PathBuf::from(dir);
        let mut found = BTreeMap::new();
        let mut taken = vec![false; SLOTS];
        for (slot, path) in segments(&dir)? {
            // we never give a file such a number: somebody else's, which is not ours to touch
            if slot >= SLOTS {
                continue;
            }
            let file = File::options().read(true).write(!only).open(&path)?;
            let mut len = file.metadata()?.len();
            let h = header(&file)?;
            let Some(head) = Head::read(&h) else {
                if len > SHDR && h.iter().any(|&b| b != 0) {
                    return Err(io::Error::other(format!("{} is not a KalkiDB segment, or its beginning is damaged. {RESTORE}", path.display())));
                }
                if !only {
                    std::fs::remove_file(&path)?; // created just before a crash, never used
                }
                continue;
            };
            if let Some(p) = Pack::of(&file, &h).map_err(|e| io::Error::other(format!("{}: {e}. {RESTORE}", path.display())))? {
                len = p.len;
            }
            taken[slot] = true;
            found.insert(head.seq, (slot, file, len, head));
        }
        let mut log = Log::blank(dir)?;
        if let Some(f) = found.values().find(|f| f.0 >= log.slots) {
            return Err(log.beyond(&log.path(f.0)));
        }
        #[cfg(feature = "embed")]
        fail::watch(log.base, SEG as usize * log.slots, unreadable);
        let list = read_list(&log.dir)?;
        if list.is_none() && found.values().any(|f| f.3.listed) {
            return Err(io::Error::other(format!("the file \"list\" is missing, which says what data files there have to be: some of those may be missing too. {RESTORE}")));
        }
        log.has_list.store(list.is_some(), Relaxed);
        let (end, listed) = list.unwrap_or_default();
        *log.listed.get_mut().unwrap() = end;
        if let Some(seq) = listed.iter().find(|&s| !found.contains_key(s)) {
            return Err(io::Error::other(format!("a data file, segment number {seq}, is missing or cut short. {RESTORE}")));
        }
        let reached = |seq: u64, pos: u64| {
            if (seq, pos) >= end {
                return Ok(());
            }
            Err(io::Error::other(format!(
                "the data ends at byte {pos} of segment number {seq}, but byte {} of number {} had been written: a data file is cut short or damaged. {RESTORE}",
                end.1, end.0
            )))
        };
        let seqs: Vec<u64> = found.keys().copied().collect();
        let mut surplus = found.values().map(|f| f.2 as i64).sum::<i64>() - log.roomy as i64;
        // The last segment read so far, and the records of a group whose end has not been met.
        let mut last = None;
        let mut before: Vec<(usize, u64)> = vec![];
        let mut group: Vec<u64> = vec![];
        let mut seen = 0;
        let (mut unmarked, mut marks, mut newest) = (0, vec![], NEVER);
        let mut cut_at = None;
        // the points to look at, by segment, and which of them were right
        let mut asked: BTreeMap<u64, BTreeSet<(u32, u64)>> = BTreeMap::new();
        points.iter().flat_map(|p| p.from.iter().chain([&p.end])).for_each(|p| _ = asked.entry(p.seq).or_default().insert((p.pos, p.chain)));
        let mut met: HashSet<(u64, u32, u64)> = HashSet::new();
        for (i, seq) in seqs.iter().enumerate() {
            let Some((slot, mut file, len, head)) = found.remove(seq) else { break };
            log.mount(slot, &file)?;
            // read from one end to the other now, and the first to go when memory is full
            log.advise(slot, sys::Read::InOrder);
            log.segs[slot].seq.store(*seq, Relaxed);
            if !head.inside {
                // of a group that goes on in here the end may be missing, and then it never happened
                if head.start.ts > newest.ts {
                    newest = head.start;
                }
                // its end was in a segment that has been emptied and deleted
                group.drain(..).for_each(|off| replay(&log, off, &log.rec(off)));
            }
            let mut pos = SHDR;
            let mut chain = 0;
            let mut ask = asked.remove(seq).unwrap_or_default().into_iter().peekable();
            let mut asked = 0;
            loop {
                // well ahead, so that a disk that has to seek reads one long piece after the other
                if pos + 4 * PIECE > asked && asked < len {
                    log.prefetch(slot as u64 * SEG + asked, (4 * PIECE).min(len - asked) as usize);
                    asked += 4 * PIECE;
                    // What will not stay in memory anyway makes room itself. Else the kernel looks for some with every page, and reads
                    // less and less ahead.
                    if surplus > 0 && asked >= 12 * PIECE {
                        surplus -= 4 * PIECE as i64;
                        log.forget(slot, &file, asked - 12 * PIECE, 4 * PIECE);
                    }
                }
                let Some(r) = log.valid(slot, pos, len) else { break };
                let off = slot as u64 * SEG + pos;
                if let Some(s) = r.stamp() {
                    if cut.is_some_and(|c| s.ts > c) {
                        cut_at = Some(group.first().copied().unwrap_or(off));
                        break;
                    }
                    if s.ts != seen {
                        seen = s.ts;
                        log.segs[slot].entries.fetch_add(1, Relaxed);
                    }
                    unmarked += r.size;
                    if unmarked >= MARK && group.is_empty() {
                        unmarked = 0;
                        marks.push((s.ts, off));
                    }
                }
                log.segs[slot].used.store((pos + r.size) as u32, Relaxed);
                pos += r.size;
                chain = chained(chain, log.sum(off));
                while let Some((at, c)) = ask.next_if(|a| a.0 as u64 <= pos) {
                    if (at as u64, c) == (pos, chain) {
                        met.insert((*seq, at, c));
                    }
                }
                if r.part {
                    group.push(off);
                    continue;
                }
                group.drain(..).for_each(|off| replay(&log, off, &log.rec(off)));
                replay(&log, off, &r);
                newest = r.stamp().unwrap_or(newest);
            }
            log.segs[slot].chain.store(chain, Relaxed);
            if cut_at.is_some() {
                // what follows is taken out below
                before.extend(last.take().map(|x: (usize, u64, u64, File)| (x.0, x.1)));
                last = Some((slot, *seq, pos, file));
                break;
            }
            log.segs[slot].used.store(pos as u32, Relaxed);
            log.checked(slot);
            let is_last = i + 1 == seqs.len();
            if !is_last {
                let next = found.get(&(seq + 1));
                let own = if head.end != 0 { head.end } else { len };
                let (want, safe) = next.map_or((own, true), |n| (n.3.want, n.3.safe));
                if pos != want {
                    if safe {
                        return Err(io::Error::other(format!("segment {slot:05}.seg is damaged at byte {pos} of {want}. {RESTORE}")));
                    }
                    reached(*seq, pos)?;
                    // Power was lost before this segment reached the disk: nothing after it was promised to anyone.
                    eprintln!("recovery: dropping writes that had not reached the disk after segment {slot:05} byte {pos}");
                    for (_, (s, ..)) in std::mem::take(&mut found) {
                        if !only {
                            sys::remove(&log.path(s))?;
                        }
                        taken[s] = false;
                    }
                }
            }
            if is_last {
                reached(*seq, pos)?;
            }
            if pos < len && !only {
                if is_last && log.bytes(slot, pos, len).iter().any(|&b| b != 0) {
                    eprintln!("recovery: dropping a write cut short at segment {slot:05} byte {pos}");
                    // Whole records behind it mean more than a torn last write: keep the bytes for someone to look at.
                    // Half a document can be anything. Without the first look much of it would pass for the head of a record of many MB.
                    if (pos + 8..len).step_by(8).any(|p| log.likely(slot, p, len) && log.valid(slot, p, len).is_some()) {
                        let to = log.dir.join(format!("dropped-{slot:05}-{pos}"));
                        private(&to)?.write_all(log.bytes(slot, pos, len))?;
                        eprintln!("recovery: intact records followed it; they were not on disk when the server stopped, or the file was damaged later. Saved as {}", to.display());
                    }
                }
                file = log.own_file(slot, file, pos, false)?;
            }
            if let Some(n) = found.get(&(seq + 1)).filter(|n| !n.3.safe && !only) {
                // The process ended before it had flushed this segment. What is written from now on is confirmed on its own flush, so
                // a power cut must not take this one, and with it all that follows.
                file.sync_all()?;
                File::options().write(true).open(log.path(n.0))?.write_all_at(&[1], 40)?;
            }
            before.extend(last.take().map(|x: (usize, u64, u64, File)| (x.0, x.1)));
            last = Some((slot, *seq, pos, file));
            if found.is_empty() {
                break;
            }
        }
        if cut_at.is_none() && !group.is_empty() && !only {
            eprintln!("recovery: dropping a transaction whose commit was cut short");
            cut_at = Some(group[0]);
        }
        if let Some(off) = cut_at {
            let (to, pos) = ((off / SEG) as usize, off % SEG);
            // every segment, oldest first; those from here on lose their records
            let mut all: Vec<(usize, u64)> = before.into_iter().chain(last.map(|x| (x.0, x.1))).chain(found.iter().map(|(seq, x)| (x.0, *seq))).collect();
            found.clear(); // a name that is taken away is only free again when nobody has the file open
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
            if end > (rest[0].1, pos) {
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
                taken[slot] = false;
                for a in [&log.segs[slot].used, &log.segs[slot].live, &log.segs[slot].tomb, &log.segs[slot].entries] {
                    a.store(0, Relaxed);
                }
                log.segs[slot].seq.store(0, Relaxed);
                log.unmap(slot)?;
            }
            let file = log.own_file(to, File::options().read(true).write(true).open(log.path(to))?, pos, true)?;
            log.segs[to].used.store(pos as u32, Relaxed);
            // those of a group that goes as a whole were counted before its end showed that it has to: so once more, what is left
            let (mut p, mut chain, mut entries, mut seen) = (SHDR, 0, 0, 0);
            while p < pos {
                let off = to as u64 * SEG + p;
                chain = chained(chain, log.sum(off));
                let r = log.rec(off);
                if let Some(s) = r.stamp()
                    && s.ts != seen
                {
                    (seen, entries) = (s.ts, entries + 1);
                }
                p += r.size;
            }
            log.segs[to].chain.store(chain, Relaxed);
            log.segs[to].entries.store(entries, Relaxed);
            marks.retain(|m| if (m.1 / SEG) as usize == to { m.1 < off } else { taken[(m.1 / SEG) as usize] });
            last = Some((to, rest[0].1, pos, file));
        }
        if last.is_none() {
            reached(0, 0)?;
        }
        if let Some((slot, seq, ..)) = &last {
            log.newest.store(seq * SLOTS as u64 + *slot as u64, Relaxed);
        }
        // new records go behind its last one
        let last = last.filter(|_| !only).map(|(slot, seq, pos, file)| Ok::<_, io::Error>((slot, seq, pos, log.own_file(slot, file, pos, true)?))).transpose()?;
        // (what lies behind a cut is no longer there)
        let ends: HashMap<u64, u32> = log.segs.iter().map(|s| (s.seq.load(Relaxed), s.used.load(Relaxed))).filter(|s| s.0 != 0).collect();
        let holds = |p: &Point| met.contains(&(p.seq, p.pos, p.chain)) && ends.get(&p.seq).is_some_and(|e| p.pos <= *e);
        for p in points {
            // Segments may have been cleaned away: their records are elsewhere now. But none may have other content.
            p.from.retain(|p| ends.contains_key(&p.seq));
            if !holds(&p.end) || !p.from.iter().all(holds) {
                *p = Points::default();
            }
        }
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
    /// Gets everything ready for new records, which go behind the last segment. `old`: everything is on disk, and whether that segment
    /// is of an older format.
    pub(super) fn go_on(&mut self, last: Option<(usize, u64, u64, File)>, taken: &[bool], newest: Stamp, old: Option<bool>) -> io::Result<()> {
        self.measure();
        self.cold.store(if self.wide.load(Relaxed) { COLD } else { 0 }, Relaxed);
        for a in [&self.ts, &self.safe_ts] {
            a.store(newest.ts, Relaxed);
        }
        let t = self.tail.get_mut().unwrap();
        (t.last, t.since, t.clock, t.pushed_ts) = (newest, newest.ts, newest.ts, newest.ts);
        t.next_slot = taken.iter().rposition(|&x| x).map_or(0, |i| i + 1);
        t.free = (0..t.next_slot).filter(|&i| !taken[i]).map(|i| i as u32).collect();
        if let Some((slot, seq, pos, file)) = last {
            (t.slot, t.seq, t.pos, t.alloc, t.file) = (slot, seq, pos, pos, Arc::new(file));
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
            let patched = rd32(self.bytes(slot, 26, 30)) & RESIZED != 0;
            let have = self.bytes(slot, from, pos).to_vec();
            if from < SEG {
                self.lay(slot, from, SEG.min(from + CHUNK))?; // else it is full, and there is nothing to lay
            }
            // SAFETY: just laid there, and nobody else has the log yet.
            unsafe { std::ptr::copy_nonoverlapping(have.as_ptr(), self.addr(slot as u64 * SEG + from), have.len()) };
            let t = self.tail.get_mut().unwrap();
            (t.window, t.pushed, t.old) = (SEG.min(from + CHUNK), pos, old);
            t.patched = patched;
            self.segs.iter().enumerate().filter(|(i, s)| *i != slot && s.seq.load(Relaxed) != 0).for_each(|(_, s)| s.shown.store(true, Relaxed));
        }
        Ok(())
    }
}

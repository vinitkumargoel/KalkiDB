//! Reads a log that open() refuses, and goes on behind what is damaged. The files are never written to.
use super::packed::Pack;
use crate::base::err::Res;
use crate::base::sys::FileExt;
use crate::types::bson::{rd32, rd64};
use std::io;
use std::fs::File;
use std::path::PathBuf;
use super::{DEL, Log, OP, PUT, RHDR, SEG, SHDR, SLOTS, STAMP};
use super::list::{read_list, read_reached, slot_of};
use super::record::{Rec, fold, fold_1, rec_size};
use super::recover::{Head, header};
use std::sync::atomic::Ordering::*;
use std::collections::{BTreeSet, HashMap};

/// What a walk through a damaged log comes across, in the order it was written.
pub enum Found<'a> {
    Good(u64, Rec<'a>),
    /// A record of a transaction whose end was never written: it did not happen.
    Undone,
    /// Bytes that hold no intact record.
    Bad(Bad<'a>),
}
pub struct Bad<'a> {
    pub off: u64,
    pub size: u64,
    /// The one record that seems to have been there, as it reads now.
    pub rec: Option<Rec<'a>>,
    /// The end of the log, which nobody was told is on disk: a write that a crash cut short.
    pub late: bool,
}
pub struct Salvage {
    pub log: Log,
    /// The intact stretches, in the order they were written.
    runs: Vec<(u64, u64)>,
    /// Which segment, counted from the oldest, each slot holds.
    order: HashMap<usize, usize>,
    /// What is wrong with whole files.
    pub said: Vec<String>,
}
struct Seg {
    slot: usize,
    len: u64,
    /// None when the header is damaged and nothing tells which segment it was.
    seq: Option<u64>,
    head: Option<Head>,
}

impl Salvage {
    /// Hands everything there is to `on`. Records of a transaction come once its end was met.
    pub fn read(dir: &str, mut on: impl FnMut(&Log, Found)) -> io::Result<Salvage> {
        let mut s = Salvage { log: Log::blank(dir.into())?, runs: vec![], order: HashMap::new(), said: vec![] };
        let list = read_list(&s.log.dir).unwrap_or_else(|e| {
            s.said.push(format!("list: the file cannot be read, so a missing data file would go unnoticed ({e})"));
            None
        });
        let missing = list.is_none() && s.said.is_empty();
        let (end, listed) = list.unwrap_or_default();
        let segs = s.segments(&listed)?;
        // a flush may have got further than the list says
        let end = read_reached(&s.log.dir).map_or(end, |r| r.max(end));
        if end.0 > 0 && !listed.contains(&end.0) && !segs.iter().any(|g| g.seq.is_none_or(|q| q >= end.0)) {
            s.said.push(format!("a data file, segment number {}, is missing, which held {} bytes", end.0, end.1));
        }
        // older versions wrote it when the first segment was full, at the latest
        if missing && segs.iter().any(|g| g.seq != Some(1) || g.head.as_ref().is_some_and(|h| h.listed)) {
            s.said.push("list: the file is missing, so another missing data file would go unnoticed".into());
        }
        let mut group: Vec<u64> = vec![];
        let mut torn = false; // something in or behind the open group was lost
        for (i, g) in segs.iter().enumerate() {
            s.order.insert(g.slot, i);
            s.load(g)?;
            let log = &s.log;
            if g.head.as_ref().is_none_or(|h| !h.inside) {
                // what was written after a group began means that the group was finished
                group.drain(..).for_each(|off| on(log, Found::Good(off, log.rec(off))));
            }
            let last = i + 1 == segs.len();
            let next = segs.get(i + 1).filter(|n| n.seq.is_some() && n.seq == g.seq.map(|q| q + 1)).and_then(|n| n.head.as_ref());
            // where the records of this file end, if that is known
            let want = match next {
                Some(h) => Some(h.want),
                None if last => (g.seq == Some(end.0)).then_some(end.1),
                None => Some(g.head.as_ref().map(|h| h.end).filter(|&e| e != 0).unwrap_or(g.len)),
            };
            let used = g.len - log.bytes(g.slot, 0, g.len).iter().rev().take_while(|&&b| b == 0).count() as u64;
            let used = used.next_multiple_of(8).clamp(SHDR, g.len);
            let stop = if last { want.unwrap_or(0).min(g.len).max(used) } else { want.unwrap().min(g.len) };
            let (mut pos, mut from) = (SHDR, SHDR);
            let at = |pos: u64| g.slot as u64 * SEG + pos;
            loop {
                if let Some(r) = log.valid(g.slot, pos, g.len) {
                    let off = at(pos);
                    pos += r.size;
                    if std::mem::take(&mut torn) && !group.is_empty() && !same_group(&log.rec(group[0]), &r) {
                        group.drain(..).for_each(|off| on(log, Found::Good(off, log.rec(off))));
                    }
                    if r.part {
                        group.push(off);
                        continue;
                    }
                    group.drain(..).for_each(|off| on(log, Found::Good(off, log.rec(off))));
                    on(log, Found::Good(off, r));
                    continue;
                }
                if from < pos {
                    s.runs.push((at(from), at(pos)));
                }
                if pos >= stop {
                    break;
                }
                let (to, rec, more) = log.behind(g.slot, pos, stop, g.len);
                let late = last && !more && want.is_none_or(|w| pos >= w);
                on(log, Found::Bad(Bad { off: at(pos), size: to - pos, rec, late }));
                torn = true;
                (pos, from) = (to, to);
            }
            if let Some(w) = want.filter(|&w| w > g.len) {
                s.said.push(format!("{:05}.seg: the file is cut short, its last {} bytes are missing", g.slot, w - g.len));
                torn = true;
            }
        }
        let log = &s.log;
        group.drain(..).for_each(|_| on(log, Found::Undone));
        Ok(s)
    }
    /// The intact records once more, those of unfinished transactions too.
    pub fn again(&self, mut f: impl FnMut(u64, Rec) -> Res<()>) -> Res<()> {
        for &(from, to) in &self.runs {
            let mut off = from;
            while off < to {
                let r = self.log.rec(off);
                let size = r.size;
                f(off, r)?;
                off += size;
            }
        }
        Ok(())
    }
    /// Puts places in the log into the order they were written in.
    pub fn age(&self, off: u64) -> (usize, u64) {
        (self.order[&((off / SEG) as usize)], off % SEG)
    }
    /// All segments that hold anything, oldest first.
    fn segments(&mut self, listed: &[u64]) -> io::Result<Vec<Seg>> {
        let mut segs: Vec<Seg> = vec![];
        let mut broken: Vec<(Seg, u64)> = vec![];
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&self.log.dir)?.map(|e| Ok(e?.path())).collect::<io::Result<_>>()?;
        paths.sort();
        for path in paths {
            let Some(slot) = slot_of(&path) else { continue };
            if slot >= SLOTS || path != self.log.path(slot) {
                self.said.push(format!("{}: no data file of ours has such a name; left out", path.display()));
                continue;
            }
            if slot >= self.log.slots {
                return Err(self.log.beyond(&path));
            }
            let mut len = std::fs::metadata(&path)?.len().min(SEG);
            let mut h = [0u8; SHDR as usize];
            if len >= SHDR {
                let _ = File::open(&path)?.read_exact_at(&mut h, 0); // what cannot be read stays 0
            }
            if len >= SHDR {
                match Pack::of(&File::open(&path)?, &h) {
                    Ok(p) => len = p.map_or(len, |p| p.len),
                    Err(e) => {
                        self.said.push(format!("{slot:05}.seg: {e}, so nothing in the file can be read"));
                        continue;
                    }
                }
            }
            let mut seg = Seg { slot, len, seq: None, head: Head::read(&h) };
            seg.seq = seg.head.as_ref().map(|h| h.seq);
            if seg.head.is_some() {
                segs.push(seg);
                continue;
            }
            if len <= SHDR {
                // (an empty one was made just before a crash)
                if len > 0 && (len < SHDR || h.iter().any(|&b| b != 0)) {
                    self.said.push(format!("{slot:05}.seg: the file is cut short, nothing is left of it"));
                }
                continue;
            }
            self.load(&seg)?;
            if self.log.bytes(slot, 0, len).iter().any(|&b| b != 0) {
                self.log.segs[slot].sums.store(self.log.sums(slot, len), Relaxed);
                broken.push((seg, rd64(&h[8..])));
            }
        }
        // two files that say they are the same segment: one is a copy
        segs.sort_by_key(|s| s.seq);
        let mut i = 1;
        while i < segs.len() {
            if segs[i - 1].seq != segs[i].seq {
                i += 1;
                continue;
            }
            self.load(&segs[i - 1])?;
            self.load(&segs[i])?;
            let copy = segs.remove(if self.intact(&segs[i]) > self.intact(&segs[i - 1]) { i - 1 } else { i });
            let kept = &segs[i - 1];
            self.said.push(format!("{:05}.seg: another copy of {:05}.seg, which holds as much or more; left out", copy.slot, kept.slot));
        }
        // a damaged header: the list says which segment it can have been
        let have: BTreeSet<u64> = segs.iter().filter_map(|s| s.seq).collect();
        let mut missing: Vec<u64> = listed.iter().copied().filter(|q| !have.contains(q)).collect();
        for (seg, reads) in &mut broken {
            if let Some(i) = missing.iter().position(|q| q == reads) {
                seg.seq = Some(missing.remove(i));
            }
        }
        let mut open = broken.iter_mut().filter(|b| b.0.seq.is_none());
        if let (Some(b), None, &[q]) = (open.next(), open.next(), &missing[..]) {
            b.0.seq = Some(q);
            missing.clear();
        }
        for (seg, _) in broken {
            self.said.push(match seg.seq {
                Some(_) => format!("{:05}.seg: the beginning of the file is damaged; its records were read all the same", seg.slot),
                None => format!(
                    "{:05}.seg: the beginning of the file is damaged, and nothing says when it was written. Where it and another file have the same document, the other one's version was taken, which may be the older one",
                    seg.slot
                ),
            });
            segs.push(seg);
        }
        for q in missing {
            self.said.push(format!("data file number {q} is missing, with everything in it"));
        }
        // None comes first: what has no place must not replace anything
        segs.sort_by_key(|s| s.seq);
        Ok(segs)
    }
    /// Lays the file into its slot. What the disk cannot read is zero there: a map of the file would end the process at it.
    fn load(&mut self, g: &Seg) -> io::Result<()> {
        self.log.segs[g.slot].used.store(g.len as u32, Release); // (no record goes beyond this)
        let file = File::open(self.log.path(g.slot))?;
        if let Some(p) = header(&file).ok().and_then(|h| Pack::of(&file, &h).transpose()) {
            p?;
            return self.log.mount(g.slot, &file).map(|_| ()); // a block that can't be read is all zeros
        }
        let mut buf = vec![0; 1 << 20];
        let mut fails = vec![];
        for at in (0..g.len).step_by(buf.len()) {
            let n = (g.len - at).min(buf.len() as u64) as usize;
            if file.read_exact_at(&mut buf[..n], at).is_err() {
                fails.push(at);
            }
        }
        if fails.is_empty() {
            return self.log.mount(g.slot, &file).map(|_| ());
        }
        self.log.packs.take_off(g.slot);
        self.log.lay(g.slot, 0, SEG)?;
        let mut lost = 0;
        for at in (0..g.len).step_by(4096) {
            let n = (g.len - at).min(4096) as usize;
            // SAFETY: just laid there, for this thread alone.
            let to = unsafe { std::slice::from_raw_parts_mut(self.log.addr(g.slot as u64 * SEG + at), n) };
            if file.read_exact_at(to, at).is_err() {
                to.fill(0);
                lost += n;
            }
        }
        let m = format!("{:05}.seg: the disk cannot read {lost} bytes of the file", g.slot);
        if !self.said.contains(&m) {
            self.said.push(m);
        }
        Ok(())
    }
    /// How far the records of a segment are intact.
    fn intact(&self, g: &Seg) -> u64 {
        let mut pos = SHDR;
        while let Some(r) = self.log.valid(g.slot, pos, g.len) {
            pos += r.size;
        }
        pos
    }
}
/// Can this be from the transaction that `first` began? All its records have the same time.
fn same_group(first: &Rec, r: &Rec) -> bool {
    matches!((first.stamp(), r.stamp()), (Some(a), Some(b)) if a.wall == b.wall && a.term == b.term && a.ts <= b.ts)
}
impl Log {
    /// Which checksum the records of a segment have whose header is damaged, as in SegInfo.
    fn sums(&self, slot: usize, len: u64) -> u8 {
        let fits = |fold, p| self.valid_by(fold, slot, p, len).is_some();
        (SHDR..len).step_by(8).filter(|&p| self.likely(slot, p, len)).find_map(|p| if fits(fold, p) { Some(2) } else { fits(fold_1, p).then_some(1) }).unwrap_or(2)
    }
    /// Does a record seem to begin here? Cheap, and seldom wrong: a document says its own length, and it has to be the record's.
    pub(super) fn likely(&self, slot: usize, pos: u64, len: u64) -> bool {
        if pos + RHDR as u64 > len {
            return false;
        }
        let h = self.bytes(slot, pos, pos + RHDR as u64);
        let (a, n) = (rd32(h) >> 28, (rd32(h) & 0xFFF_FFFF) as usize);
        if a & 3 == 0 || pos + rec_size(n) > len {
            return false;
        }
        if a == DEL {
            return n == 0;
        }
        let data = self.bytes(slot, pos + RHDR as u64, pos + RHDR as u64 + n as u64);
        let doc = if a & OP != 0 { n.checked_sub(STAMP) } else { Some(n) };
        doc.filter(|&n| n >= 5).is_some_and(|n| {
            let d = rd32(data) as usize;
            (5..=n).contains(&d) && (d == n || a & OP != 0) && data[d - 1] == 0
        })
    }
    /// Are there intact records within a damaged one that seems to go on up to `to`? A length that is too large would hide all that it reaches
    /// over, and may well lead to where another record begins. Only without a trailer a document's own length bears it out; with one, what may
    /// lie hidden begins behind the document.
    pub(super) fn hides(&self, slot: usize, pos: u64, to: u64, len: u64) -> bool {
        let (a, likely) = (rd32(self.bytes(slot, pos, pos + 4)) >> 28, self.likely(slot, pos, len));
        if likely && a & OP == 0 {
            return false;
        }
        let data = pos + RHDR as u64;
        let from = if likely { (data + rd32(self.bytes(slot, data, data + 4)) as u64).next_multiple_of(8) } else { pos + 8 };
        (from..to).step_by(8).any(|p| self.likely(slot, p, len) && self.valid(slot, p, len).is_some())
    }
    /// For a place without an intact record: where to go on, what seems to have been here, and whether intact records follow.
    fn behind(&self, slot: usize, pos: u64, stop: u64, len: u64) -> (u64, Option<Rec<'_>>, bool) {
        let off = slot as u64 * SEG + pos;
        let good = |p: u64| self.likely(slot, p, len) && self.valid(slot, p, len).is_some();
        if pos + RHDR as u64 <= stop {
            let a = rd32(self.bytes(slot, pos, pos + 4));
            let to = pos + rec_size((a & 0xFFF_FFFF) as usize);
            let likely = self.likely(slot, pos, stop);
            if a >> 28 & 3 != 0 && to <= stop && (likely || to == stop || good(to)) && !self.hides(slot, pos, to, len) {
                // rec() takes the first four bytes of a record with a trailer for the document's length: there have to be four
                let readable = a >> 28 & OP == 0 || a & 0xFFF_FFFF >= 4;
                return (to, readable.then(|| self.rec(off)), good(to));
            }
        }
        let next = (pos + 8..stop).step_by(8).find(|&p| good(p));
        let to = next.unwrap_or(stop);
        // the length may be all that is wrong
        let rec = (to >= pos + RHDR as u64 + 5).then(|| self.bytes(slot, pos, to)).and_then(|b| {
            let (h, data) = b.split_at(RHDR);
            let data = data.get(..rd32(data) as usize).filter(|d| d.len() >= 5 && d[d.len() - 1] == 0)?;
            Some(Rec { kind: PUT, coll: rd32(&h[4..]), rid: rd32(&h[8..]), data, size: to - pos, tail: &[], part: false })
        });
        (to, rec, next.is_some())
    }
}

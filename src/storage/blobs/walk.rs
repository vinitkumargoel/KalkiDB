//! Going through the records of a volume, also of a damaged one.
use super::volume::{HEAD, Head, Volume, sum};
use std::io::ErrorKind;
use std::sync::atomic::Ordering::*;

/// What there is in a volume.
#[derive(Debug, PartialEq)]
pub(super) enum Found {
    /// A record at this offset. Its content was only looked at if that was asked for.
    Good(u64, Head),
    /// One whose content is not what was written.
    Bad(u64, Head),
    /// From here to there is nothing that can be made out.
    Hole(u64, u64),
}
/// As much as a disk brings in one go, and for heads alone, of which a large file has few.
const LOT: usize = 256 << 10;
const FEW: usize = 32 << 10;
/// Where a disk has a bad place, so much is given up.
const PAGE: usize = 4096;

/// A part of the file, in memory.
struct Window<'a> {
    v: &'a Volume,
    lot: usize,
    from: u64,
    buf: Vec<u8>,
}
impl Window<'_> {
    /// So many bytes from `off` on. None: the file is shorter.
    fn get(&mut self, off: u64, n: usize) -> Option<&[u8]> {
        if off < self.from || off + n as u64 > self.from + self.buf.len() as u64 {
            self.from = off;
            self.buf.resize(n.max(self.lot), 0);
            let got = self.fill();
            self.buf.truncate(got);
        }
        let at = (off - self.from) as usize;
        self.buf.get(at..at + n)
    }
    /// Reads what can be read. What can't is zeros, which no checksum fits.
    fn fill(&mut self) -> usize {
        let mut at = 0;
        while at < self.buf.len() {
            match self.v.file.read_at(&mut self.buf[at..], self.from + at as u64) {
                Ok(0) => break,
                Ok(n) => at += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => at = self.page_by_page(at),
            }
        }
        at
    }
    /// The same for the next page alone, after an error. Returns where it ends.
    fn page_by_page(&mut self, at: usize) -> usize {
        let len = self.v.file.len().unwrap_or(0);
        let failed = || _ = self.v.unread.fetch_add(1, Relaxed);
        let left = len.saturating_sub(self.from + at as u64).min((self.buf.len() - at) as u64) as usize;
        // (on several drives it is one write that can't be read. What comes behind it may be well)
        let some = left.min(self.v.file.write_end(self.from + at as u64).map_or(PAGE, |end| (end - self.from) as usize - at));
        let page = &mut self.buf[at..at + some];
        if self.v.file.read_exact_at(page, self.from + at as u64).is_err() {
            page.fill(0);
            failed();
        }
        // (nothing left, but the file can't be read here: it ends)
        if left == 0 {
            failed();
            self.buf.truncate(at);
        }
        at + some
    }
}
impl Volume {
    /// Goes from record to record between two offsets, and behind a damaged head on to the next one that is intact. `whole`: compares
    /// contents with their checksums too. No record goes beyond `upto`. Ends early when `each` says false. Returns where the next record would be.
    pub(super) fn walk(&self, from: u64, upto: u64, whole: bool, each: &mut dyn FnMut(Found) -> bool) -> u64 {
        let mut w = Window { v: self, lot: if whole { LOT } else { FEW }, from, buf: vec![] };
        let (mut off, mut hole) = (from, None);
        while off + HEAD as u64 <= upto {
            let Some(b) = w.get(off, HEAD) else { break };
            let Some(h) = Head::read(b.try_into().unwrap(), self.born, off).filter(|h| off + h.size() <= upto) else {
                hole = hole.or(Some(off));
                off += 8;
                continue;
            };
            let good = !whole || w.get(off + HEAD as u64, h.len as usize).is_some_and(|c| sum(c) == h.sum);
            if let Some(from) = hole.take()
                && !each(Found::Hole(from, off))
            {
                return off;
            }
            let at = off;
            off += h.size();
            if !each(if good { Found::Good(at, h) } else { Found::Bad(at, h) }) {
                return off;
            }
        }
        if let Some(from) = hole.or((off < upto).then_some(off)) {
            each(Found::Hole(from, upto));
        }
        upto
    }
}

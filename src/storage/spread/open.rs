//! What a start finds of a volume on the drives, and when one comes back.
//!
//! A part with an index has everything. If no part has one, the volume was not ended: then each part is gone through, and what is in at least d
//! of them counts. A shard that is there in fewer was being written when the server stopped, or is damaged. Which of the two can't be told
//! here, so its place in the volume stays, and is zeros.
use super::code::Code;
use super::drive::Drive;
use super::part::*;
use super::place::Shard;
use super::pool::Drives;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::sync::Arc;

/// So many bytes of a part are looked at in one go.
const LOT: usize = 1 << 20;

/// A part that could be opened.
struct Found {
    held: Held,
    front: Front,
    /// Its front is damaged, and was made up from what the others say.
    scarred: bool,
    index: Option<Index>,
}
/// A shard that a part has.
struct Met {
    head: Head,
    good: bool,
}
/// The shards of a part, by where they begin, and whether the drive could read all of it.
type Walked = (BTreeMap<u32, Met>, bool);

/// None: there is nothing of it. An error: there is something, and what it is can't be told. Without a front: that is damaged, but the rest may be right.
fn look(p: &dyn super::Place, vol: u64, part: usize) -> io::Result<Option<(Arc<dyn Shard>, Option<Front>, Option<Index>, u64)>> {
    let Some(f) = p.open(&name(vol, part))? else { return Ok(None) };
    let first = f.read(0, FRONT)?;
    let front = Front::read(&first).filter(|x| x.vol == vol && x.part == part);
    // (one that was just begun when the server ended has nothing in it)
    if front.is_none() && f.len()? <= FRONT as u64 {
        return Ok(None);
    }
    let (index, len) = tail(&*f, vol)?;
    Ok(Some((f, front, index, len)))
}
/// The index at the end of a part, and how long it is.
pub(super) fn tail(f: &dyn Shard, vol: u64) -> io::Result<(Option<Index>, u64)> {
    let len = f.len()?;
    let index = if len >= (FRONT + TAIL) as u64 { Index::find(vol, &f.read(len - TAIL as u64, TAIL)?).filter(|x| x.at + (x.size() + TAIL) as u64 == len) } else { None };
    Ok((index, len))
}
/// A stretch of a part, in memory.
struct Window<'a> {
    f: &'a dyn Shard,
    len: u64,
    from: u64,
    buf: Vec<u8>,
    /// All of it could be read so far.
    read: bool,
}
impl Window<'_> {
    /// So many bytes from `off` on. None: it ends before.
    fn get(&mut self, off: u64, n: usize) -> Option<&[u8]> {
        if off < self.from || off + n as u64 > self.from + self.buf.len() as u64 {
            let n = n.max(LOT);
            (self.from, self.buf) = (off, self.f.read(off, n).unwrap_or_else(|_| self.page_by_page(off, n)));
        }
        let at = (off - self.from) as usize;
        self.buf.get(at..at + n)
    }
    /// The same after an error: one bad place costs no more than a page, which is zeros.
    fn page_by_page(&mut self, off: u64, n: usize) -> Vec<u8> {
        const PAGE: u64 = 4096;
        self.read = false;
        let end = self.len.min(off + n as u64);
        let mut b = vec![];
        while off + (b.len() as u64) < end {
            let at = off + b.len() as u64;
            let n = PAGE.min(end - at) as usize;
            b.extend(self.f.read(at, n).ok().filter(|p| p.len() == n).unwrap_or_else(|| vec![0; n]));
        }
        b
    }
}
/// Goes through a part from shard to shard, and behind a damaged head on to the next that is right.
fn walk(f: &dyn Shard, vol: u64, part: usize, len: u64) -> Walked {
    let mut met = BTreeMap::new();
    let mut w = Window { f, len, from: 0, buf: vec![], read: true };
    let mut off = FRONT as u64;
    while off + HEAD as u64 <= len {
        let Some(h) = w.get(off, HEAD) else { break };
        let Some(head) = Head::read(h, vol, part, off).filter(|h| h.n > 0) else {
            off += 8;
            continue;
        };
        let good = w.get(off + HEAD as u64, head.n as usize).is_some_and(|b| shard_sum(b) == head.sum);
        met.insert(off as u32, Met { head, good });
        off += HEAD as u64 + head.n as u64;
    }
    (met, w.read)
}
/// Was a volume with these parts only begun, and nothing was ever in it? The server ended in that moment then.
pub(super) fn only_begun(vol: u64, parts: &[(usize, Arc<Drive>)]) -> bool {
    parts.iter().all(|(n, d)| {
        let n = *n;
        d.ask_if(d.reads(), move |p| p.open(&name(vol, n))?.map_or(Ok(0), |f| f.len())).get().is_ok_and(|len| len <= FRONT as u64)
    })
}
impl Spread {
    /// Opens a volume of which these parts were found. None: there are too few of them.
    pub(super) fn open(all: &Arc<Drives>, vol: u64, parts: &[(usize, Arc<Drive>)]) -> io::Result<Option<Arc<Spread>>> {
        let asked: Vec<_> = parts
            .iter()
            .map(|(n, d)| {
                (n, d, {
                    let n = *n;
                    d.ask_if(d.reads(), move |p| look(p, vol, n))
                })
            })
            .collect();
        let (mut found, mut scarred, mut unasked): (Vec<(Found, u64)>, Vec<_>, bool) = (vec![], vec![], false);
        for (n, drive, r) in asked {
            match r.get() {
                Ok(Some((file, front, index, len))) => {
                    let held = Held { drive: drive.clone(), file, whole: false };
                    match front {
                        Some(front) => found.push((Found { held, front, scarred: false, index }, len)),
                        None => {
                            drive.misread(&io::Error::new(io::ErrorKind::InvalidData, "the beginning of a part is damaged"));
                            scarred.push((held, *n, index, len))
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    // (that says nothing of what it has, and the others may be from before it: nothing is made anew in its place on their word alone)
                    unasked = true;
                    // (its drive went away, or its machine was started anew)
                    if matches!(e.kind(), io::ErrorKind::NotConnected | io::ErrorKind::WouldBlock | io::ErrorKind::NotFound) || is_stale(&e) {
                        all.look_again();
                    }
                    drive.misread(&e)
                }
            }
        }
        // (all parts of a volume are of one kind; one that says otherwise is not believed)
        let kind = |f: &Front| (f.d, f.p, f.set);
        let Some(k) = found.iter().map(|f| kind(&f.0.front)).max_by_key(|k| found.iter().filter(|f| kind(&f.0.front) == *k).count()) else { return Ok(None) };
        found.retain(|f| kind(&f.0.front) == k);
        let (d, p) = (k.0, k.1);
        // (each shard says for itself whose it is, so what comes behind a damaged front still counts. The part is made anew all the same)
        for (held, part, index, len) in scarred.into_iter().filter(|s| s.1 < d + p) {
            found.push((Found { held, front: Front { d, p, part, vol, set: k.2 }, scarred: true, index }, len));
        }
        // of a part that is there twice, as when a drive comes back that was replaced, the one with an index counts
        found.sort_by_key(|f| (f.0.front.part, f.0.index.is_none(), f.0.scarred, u64::MAX - f.1));
        found.dedup_by_key(|f| f.0.front.part);
        if found.len() < d {
            return Ok(None);
        }
        let code = Code::new(d, p)?;
        let mut inner = Inner { parts: vec![None; d + p], ..Inner::default() };
        if !Self::by_index(vol, &found, &mut inner) {
            Self::by_shards(vol, &code, &found, (unasked || all.incomplete(), all.quiet), &mut inner);
        } else {
            inner.doubt |= unasked && inner.whole() < d;
        }
        for (f, _) in found {
            let whole = inner.parts[f.front.part].is_some();
            inner.parts[f.front.part] = Some(Held { whole, ..f.held });
        }
        Ok(Some(Spread::of(all.clone(), vol, code, inner)))
    }
    /// Takes the frames from an index, and notes in `parts` which parts have it. False: there is none that can be read.
    fn by_index(vol: u64, found: &[(Found, u64)], inner: &mut Inner) -> bool {
        for (f, _) in found {
            let Some(x) = &f.index else { continue };
            let (file, at, n) = (f.held.file.clone(), x.at, x.size());
            let Some((frames, dead)) = f.held.drive.ask(move |_| file.read(at, n)).get().ok().and_then(|b| x.frames(vol, &b)) else { continue };
            (inner.frames, inner.dead, inner.len, inner.phys, inner.sealed) = (frames, dead, x.len, x.at, Some(x.sum));
            for (f, _) in found.iter().filter(|f| !f.0.scarred && f.0.index.as_ref().is_some_and(|y| y.sum == x.sum && y.at == x.at)) {
                inner.parts[f.front.part] = Some(f.held.clone());
            }
            return true;
        }
        false
    }
    /// The same by going through all parts at once.
    fn by_shards(vol: u64, code: &Code, found: &[(Found, u64)], (incomplete, quiet): (bool, bool), inner: &mut Inner) {
        let asked: Vec<_> = found
            .iter()
            .map(|(f, len)| {
                let (file, part, len) = (f.held.file.clone(), f.front.part, *len);
                f.held.drive.ask(move |_| {
                    // (the server may have ended before it was on disk, and what is seen here counts from now on)
                    if !quiet {
                        file.sync()?;
                    }
                    Ok(walk(&*file, vol, part, len))
                })
            })
            .collect();
        let walked: Vec<(usize, Walked)> = asked.into_iter().zip(found).filter_map(|(r, (f, _))| Some((f.front.part, r.get().ok()?))).collect();
        // parts that can't tell what they have. (One that is on no drive will not come back once all drives are here.)
        let unseen = if incomplete { code.d + code.p - walked.iter().filter(|w| w.1.1).count() } else { found.len() - walked.iter().filter(|w| w.1.1).count() };
        // for each place the attempts there, and which parts have a shard of each
        let mut all: BTreeMap<u32, BTreeMap<u64, (Head, BTreeSet<usize>)>> = BTreeMap::new();
        for (part, (met, _)) in &walked {
            for (phys, m) in met {
                let e = all.entry(*phys).or_default().entry(m.head.try_).or_insert((m.head, BTreeSet::new()));
                if m.good {
                    e.1.insert(*part);
                }
            }
        }
        let mut have: BTreeSet<usize> = walked.iter().filter(|w| w.1.1).map(|w| w.0).collect();
        inner.phys = FRONT as u64;
        let mut fewer = BTreeMap::new();
        for (phys, tries) in all {
            let (head, parts) = tries.into_values().max_by_key(|t| t.1.len()).unwrap();
            if head.n as usize != code.shard(head.len as usize) {
                continue;
            }
            // what lies within another one is left over from an attempt that failed
            if (head.at as u64) < inner.len || (phys as u64) < inner.phys {
                if parts.len() >= code.d {
                    inner.doubt = true;
                }
                continue;
            }
            // a frame before this one, of which nothing is left
            if head.at as u64 > inner.len {
                inner.frames.push(Frame { at: inner.len as u32, phys: inner.phys as u32 });
                inner.dead.insert(inner.len as u32);
                inner.doubt |= unseen > 0;
            }
            if parts.len() >= code.d {
                have.retain(|p| parts.contains(p));
            } else if parts.len() + unseen >= code.d {
                inner.doubt = true;
            } else {
                inner.dead.insert(head.at);
            }
            if parts.len() < walked.len() {
                fewer.insert(head.at, parts.len());
            }
            inner.frames.push(Frame { at: head.at, phys });
            (inner.len, inner.phys) = (head.at as u64 + head.len as u64, phys as u64 + HEAD as u64 + head.n as u64);
        }
        inner.doubt |= unseen >= code.d;
        inner.had = Some((walked.len(), fewer));
        for (f, _) in found.iter().filter(|f| !f.0.scarred && have.contains(&f.0.front.part)) {
            inner.parts[f.front.part] = Some(f.held.clone());
        }
    }
}

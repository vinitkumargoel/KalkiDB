//! Writing parts anew that are missing or not whole, from those that are.
//!
//! A part is always made as a whole, in a file of its own that takes its place only when it is on disk. So whatever was wrong with the old one, a crash, a drive
//! that goes in the middle, or a flush that has failed, there is never a state in which less can be read than before.
use super::drive::Drive;
use super::part::*;
use super::place::Shard;
use super::pool::Drives;
use crate::base::sys;
use crate::storage::gate;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// So much stays free on a drive when parts are written to it anew: files that come in need it more.
const FREE: u64 = 64 << 20;
/// So many bytes of a volume between two rests.
const STEP: usize = 4 << 20;

/// A part that is to be made.
struct New {
    part: usize,
    drive: Arc<Drive>,
    file: Arc<dyn Shard>,
}
impl Spread {
    /// Which parts are to be made, and where: at the drive that has an old one, or at one that has none of this volume.
    fn lacking(&self) -> Vec<(usize, Arc<Drive>)> {
        let i = self.see();
        let used = self.all.used();
        // (one that leaves gives its part to one that has none)
        let stays = |h: &Held| h.whole && !self.all.leaves(h.drive.id);
        let mut free: Vec<&Arc<Drive>> = used.iter().filter(|d| d.writes() && !i.parts.iter().flatten().any(|h| h.drive.id == d.id)).collect();
        let mut all = vec![];
        for (n, h) in i.parts.iter().enumerate().filter(|(_, h)| !h.as_ref().is_some_and(stays)) {
            match h {
                Some(h) if h.drive.writes() && !self.all.leaves(h.drive.id) => all.push((n, h.drive.clone())),
                // (its drive may be well again soon)
                Some(h) if h.drive.reads() && !self.all.leaves(h.drive.id) => {}
                _ => all.extend(free.pop().map(|d| (n, d.clone()))),
            }
        }
        all
    }
    /// Does it have fewer whole parts than it should have?
    pub(super) fn is_hurt(&self) -> bool {
        let i = self.see();
        i.whole() < i.parts.len()
    }
    /// How many more drives may fail before something in it can't be read. None: that is so already.
    pub(super) fn spare_left(&self) -> Option<usize> {
        self.see().parts.iter().flatten().filter(|h| h.whole && h.drive.reads()).count().checked_sub(self.code.d)
    }
    /// Can parts of it be made now?
    pub(super) fn can_heal(&self) -> bool {
        !self.see().doubt && !self.lacking().is_empty()
    }
    /// Makes them. How many there are now that weren't.
    pub(super) fn heal(&self, gently: bool) -> io::Result<usize> {
        let _one = self.works();
        let want = self.lacking();
        let size = self.see().phys;
        let mut new: Vec<New> = vec![];
        for (part, drive) in want {
            if drive.room().is_none_or(|r| r.free < size + FREE) {
                continue;
            }
            let front = Front { d: self.code.d, p: self.code.p, part, vol: self.id, set: self.all.set() }.write();
            let file = temp(self.id, part);
            match drive.ask(move |p| { let f = p.create(&file)?; f.write(0, &front).map(|()| f) }).get() {
                Ok(file) => new.push(New { part, drive, file }),
                Err(e) => drive.failed(&e),
            }
        }
        if new.is_empty() {
            return Ok(0);
        }
        let r = self.fill(&mut new, gently).and_then(|()| self.put_in(&new));
        if r.is_err() {
            for n in &new {
                let file = temp(self.id, n.part);
                _ = n.drive.ask_if(n.drive.reads(), move |p| p.remove(&file)).get();
            }
        }
        r
    }
    /// Writes all shards of the new parts, and the index if there is one. Drives that fail meanwhile drop out.
    fn fill(&self, new: &mut Vec<New>, gently: bool) -> io::Result<()> {
        let (count, end) = {
            let i = self.see();
            (i.frames.len(), i.sealed.map(|_| (i.phys, index(self.id, &i))))
        };
        let (mut since, mut bytes) = (Instant::now(), 0);
        for k in 0..count {
            let (f, parts) = {
                let i = self.see();
                (i.frame(k), i.parts.clone())
            };
            if f.dead {
                continue;
            }
            let everything = 0..self.code.d + self.code.p;
            let Some((try_, shards)) = self.gather(&parts, &f, &everything)? else {
                // (none of its shards is right any more: the volume says so from now on)
                super::note(|| format!("heal {:x} finds dead {}", self.id, f.at));
                self.change().dead.insert(f.at);
                continue;
            };
            let phys = f.phys as u64;
            self.put(new, phys, &mut |part| {
                let s = shards[part].as_ref().unwrap();
                let head = Head { n: s.len() as u32, at: f.at, len: f.len, try_, sum: shard_sum(s) };
                [&head.write(self.id, part, phys)[..], s].concat()
            })?;
            bytes += f.len as usize;
            if bytes >= STEP {
                if self.all.stops() || gate::shut() {
                    return Err(io::Error::other("the server has something else to do"));
                }
                if gently {
                    std::thread::sleep(since.elapsed().min(Duration::from_millis(500)));
                }
                (since, bytes) = (Instant::now(), 0);
            }
        }
        // (as it was before this: it must be the same in all parts)
        end.map_or(Ok(()), |(phys, b)| self.put(new, phys, &mut |_| b.clone()))
    }
    fn put(&self, new: &mut Vec<New>, at: u64, what: &mut dyn FnMut(usize) -> Vec<u8>) -> io::Result<()> {
        let asked: Vec<_> = new.iter().map(|n| { let (b, f) = (what(n.part), n.file.clone()); n.drive.ask_if(n.drive.writes(), move |_| f.write(at, &b)) }).collect();
        let done: Vec<io::Result<()>> = asked.into_iter().map(|r| r.get()).collect();
        Self::sift(new, done, self.id)
    }
    /// Lets go of those that have failed. An error: none is left.
    fn sift(new: &mut Vec<New>, done: Vec<io::Result<()>>, vol: u64) -> io::Result<()> {
        let mut last = Ok(());
        let mut done = done.into_iter();
        new.retain(|n| match done.next().unwrap() {
            Ok(()) => true,
            Err(e) => {
                n.drive.failed(&e);
                let file = temp(vol, n.part);
                drop(n.drive.ask_if(n.drive.reads(), move |p| p.remove(&file)));
                last = Err(e);
                false
            }
        });
        if new.is_empty() { last } else { Ok(()) }
    }
    /// The new parts are flushed, get their names, and count from here on.
    fn put_in(&self, new: &[New]) -> io::Result<usize> {
        let vol = self.id;
        let asked: Vec<_> = new
            .iter()
            .map(|n| {
                let (f, part) = (n.file.clone(), n.part);
                n.drive.ask_if(n.drive.writes(), move |p| {
                    f.sync()?;
                    p.rename(&temp(vol, part), &name(vol, part))?;
                    p.sync()
                })
            })
            .collect();
        let mut made = 0;
        for (r, n) in asked.into_iter().zip(new) {
            if let Err(e) = r.get() {
                n.drive.failed(&e);
                let file = temp(vol, n.part);
                drop(n.drive.ask_if(n.drive.reads(), move |p| p.remove(&file)));
                continue;
            }
            let old = self.change().parts[n.part].replace(Held { drive: n.drive.clone(), file: n.file.clone(), whole: true });
            // (one on another drive, which leaves, is not needed any more)
            if let Some(o) = old.filter(|o| o.drive.id != n.drive.id) {
                let part = n.part;
                drop(o.drive.ask_if(o.drive.reads(), move |p| p.remove(&name(vol, part))));
            }
            made += 1;
        }
        super::note(|| format!("healed {vol:x} {:?}", new.iter().map(|n| n.part).collect::<Vec<_>>()));
        Ok(made)
    }
    /// Reads all shards of the frames between two places, also those that nobody reads while all is well.
    pub(in crate::storage) fn check(&self, from: u64, to: u64) {
        let (frames, parts) = {
            let i = self.see();
            let first = i.frames.partition_point(|f| (f.at as u64) < from);
            let last = i.frames.partition_point(|f| (f.at as u64) < to);
            ((first..last).map(|k| i.frame(k)).filter(|f| !f.dead).collect::<Vec<_>>(), i.parts.clone())
        };
        if from == 0 {
            self.check_ends(&parts);
        }
        // in runs, as many small ones lie beside each other
        for run in frames.chunk_by(|a, b| b.phys / RUN_OF == a.phys / RUN_OF) {
            let (first, last) = (run[0].phys as u64, run[run.len() - 1]);
            let n = (last.phys as u64 - first) as usize + HEAD + self.code.shard(last.len as usize);
            let asked: Vec<_> = parts.iter().enumerate().filter_map(|(p, h)| Some((p, h.as_ref().filter(|h| h.whole && h.drive.reads())?))).map(|(p, h)| { let f = h.file.clone(); (p, h, h.drive.ask(move |_| f.read(first, n))) }).collect();
            let mut tries: Vec<Option<u64>> = vec![None; run.len()];
            for (p, h, r) in asked {
                let b = r.get();
                let right = b.as_ref().is_ok_and(|b| run.iter().zip(&mut tries).all(|(f, t)| self.intact(p, f, b, (f.phys as u64 - first) as usize).is_some_and(|(x, _)| *t.get_or_insert(x.try_) == x.try_)));
                if !right {
                    super::note(|| format!("check {:x} part {p} bad", self.id));
                    h.drive.misread(&b.err().unwrap_or_else(wrong));
                    self.lacks(p, &h.file);
                }
            }
        }
    }
}
impl Spread {
    /// The first bytes of each part and its index, which only a start reads otherwise.
    fn check_ends(&self, parts: &[Option<Held>]) {
        let Some(sum) = self.see().sealed else { return };
        for (p, h) in parts.iter().enumerate().filter_map(|(p, h)| Some((p, h.as_ref().filter(|h| h.whole && h.drive.reads())?))) {
            let (f, vol) = (h.file.clone(), self.id);
            let right = h.drive.ask(move |_| {
                let Some(x) = super::open::tail(&*f, vol)?.0.filter(|x| x.sum == sum) else { return Ok(false) };
                let front = Front::read(&f.read(0, FRONT)?).is_some_and(|x| x.vol == vol && x.part == p);
                Ok(front && x.frames(vol, &f.read(x.at, x.size())?).is_some())
            });
            let r = right.get();
            if !matches!(r, Ok(true)) {
                super::note(|| format!("check ends {:x} part {p} bad", self.id));
                h.drive.misread(&r.err().unwrap_or_else(wrong));
                self.lacks(p, &h.file);
            }
        }
    }
}
fn wrong() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "what it gives is not what was written")
}
/// Shards whose places are within one of these are read together.
const RUN_OF: u32 = 1 << 20;
/// The name of a part while it is made.
pub(super) fn temp(vol: u64, part: usize) -> String {
    format!("{}.new", name(vol, part))
}
impl Drives {
    /// Makes parts of one volume anew, the one that is in the greatest danger. True: there may be more to do. `tail`: the volume that is still written to, which has
    /// to end first (`wants_end`).
    pub(in crate::storage) fn heal(&self, tail: Option<u64>) -> io::Result<bool> {
        let mut all: Vec<Arc<Spread>> = self.volumes().into_iter().filter(|s| Some(s.id) != tail && s.can_heal()).collect();
        all.retain(|s| !self.waits(s.id));
        let Some(worst) = all.iter().min_by_key(|s| (s.spare_left(), s.id)).cloned() else { return Ok(false) };
        let danger = worst.spare_left().is_none_or(|n| n == 0);
        match worst.heal(!danger) {
            Ok(n) if n > 0 => self.healed(n),
            // (another try has to wait, or it would go on without end)
            Ok(_) => self.wait(worst.id),
            Err(e) => {
                self.wait(worst.id);
                if !sys::is_disk_full(&e) {
                    return Err(e);
                }
            }
        }
        Ok(true)
    }
}

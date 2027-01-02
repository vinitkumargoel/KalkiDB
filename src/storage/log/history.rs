//! Where in time the log is: the newest entry, snapshots, and what lies where.
use crate::base::err::{INTERNAL_ERROR, Res, err};
use crate::types::bson::{rd32, rd64};
use std::collections::HashMap;
use std::sync::Arc;
use super::{Log, SEG, SHDR, SLOTS};
use super::record::{NEVER, Rec, Stamp};
use std::sync::atomic::Ordering::*;

/// For whoever copies something from memory: how far the log went when that began and when it ended. A document whose newest record
/// lies before `from` did not change after that. But the copy may say something newer of it, if a later record is gone: after
/// a power cut, a rollback, or when an older backup came back. So the log must also still have what was the end when the copy was
/// done. Everything older is there, too, then: only the newest records ever get lost.
#[derive(Clone, Default)]
pub struct Points {
    pub from: Vec<Point>,
    pub end: Point,
}
/// A place in a segment, and the chain there. Two logs that agree on it hold the same records up to it in that segment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub seq: u64,
    pub pos: u32,
    pub chain: u64,
}
/// Which records were there at some points, by slot: those before this position.
pub struct Known(Vec<u32>);
impl Known {
    #[inline]
    pub fn has(&self, off: u64) -> bool {
        ((off % SEG) as u32) < self.0[(off / SEG) as usize]
    }
}
/// An open snapshot. Versions that were current at its optime stay readable until it is dropped.
pub struct Snap {
    log: Arc<Log>,
    pub ts: u64,
}
impl Clone for Snap {
    fn clone(&self) -> Snap {
        *self.log.snaps.lock().unwrap().get_mut(&self.ts).unwrap() += 1;
        Snap { log: self.log.clone(), ts: self.ts }
    }
}
impl Drop for Snap {
    fn drop(&mut self) {
        let mut s = self.log.snaps.lock().unwrap();
        let n = s.get_mut(&self.ts).unwrap();
        *n -= 1;
        if *n == 0 {
            s.remove(&self.ts);
        }
        self.log.oldest.store(s.first_key_value().map_or(u64::MAX, |(k, _)| *k), Release);
    }
}
impl Log {
    /// How far the segments go now, oldest first, without those that have no records. Everything about a collection that is locked is
    /// in front of that.
    pub fn points(&self) -> Vec<Point> {
        let _t = self.tail.lock().unwrap();
        let all = self.segs.iter().map(|s| Point { seq: s.seq.load(Acquire), pos: s.used.load(Relaxed), chain: s.chain.load(Relaxed) });
        let mut all: Vec<Point> = all.filter(|p| p.seq != 0 && p.pos as u64 > SHDR).collect();
        all.sort_unstable_by_key(|p| p.seq);
        all
    }
    /// Is this segment still there, by its number?
    pub fn holds(&self, seq: u64) -> bool {
        self.segs.iter().any(|s| s.seq.load(Acquire) == seq)
    }
    /// What lies before these points, which open() has looked at.
    pub fn known(&self, points: &Points) -> Known {
        let at: HashMap<u64, u32> = points.from.iter().map(|p| (p.seq, p.pos)).collect();
        Known(self.segs.iter().map(|s| at.get(&s.seq.load(Relaxed)).copied().unwrap_or(0)).collect())
    }
    /// From now on records carry trailers.
    pub fn replicate(&self) {
        self.repl.store(true, Release);
    }
    pub fn replicated(&self) -> bool {
        self.repl.load(Relaxed)
    }
    /// May records tell only what is new in a document? Members of older versions would not understand them.
    pub fn small(&self) -> bool {
        self.small.load(Relaxed)
    }
    pub fn allow_small(&self, yes: bool) {
        self.small.store(yes, Relaxed);
    }
    /// May records say how to take a change back, in place of the document before it?
    pub fn undo(&self) -> bool {
        self.undo.load(Relaxed)
    }
    pub fn allow_undo(&self, yes: bool) {
        self.undo.store(yes, Relaxed);
    }
    /// May records say of users and roles only which have changed?
    pub fn named(&self) -> bool {
        self.named.load(Relaxed)
    }
    pub fn allow_named(&self, yes: bool) {
        self.named.store(yes, Relaxed);
    }
    /// Lets this member write in a term, or ends that. Once this returns, no write of the old kind is under way.
    pub fn allow(&self, term: Option<u32>) {
        self.tail.lock().unwrap().writing = term;
    }
    /// The term it writes in, if it may.
    pub fn writing(&self) -> Option<u32> {
        self.tail.lock().unwrap().writing
    }
    /// The newest record's optime and term.
    pub fn last(&self) -> Stamp {
        self.tail.lock().unwrap().last
    }
    /// The newest record that is on disk. Its term is 0 when that is not known: it is older than the newest one then.
    pub fn durable(&self) -> Stamp {
        let t = self.tail.lock().unwrap();
        let ts = self.safe_ts.load(Acquire);
        if ts >= t.last.ts {
            t.last
        } else {
            Stamp { ts, term: if ts >= t.since { t.last.term } else { 0 }, ..t.last }
        }
    }
    /// Lets an empty log begin behind an optime: what came before is copied in another way.
    pub fn begin_after(&self, s: Stamp) -> Res<()> {
        let mut t = self.tail.lock().unwrap();
        if t.seq != 0 {
            return err(INTERNAL_ERROR, "the log is not empty");
        }
        (t.last, t.since, t.clock, t.pushed_ts) = (s, s.ts, t.clock.max(s.ts), s.ts);
        crate::base::clock::logged(s.ts);
        self.ts.store(s.ts, Release);
        self.safe_ts.store(s.ts, Release);
        Ok(())
    }
    /// Are there no files yet?
    pub fn empty(&self) -> bool {
        self.tail.lock().unwrap().seq == 0
    }
    pub fn can_write(&self) -> bool {
        self.tail.lock().unwrap().writing.is_some()
    }
    /// The newest cluster time heard of.
    pub fn clock(&self) -> u64 {
        self.tail.lock().unwrap().clock
    }
    /// Moves the clock on by one, to a time that no record will have.
    pub fn tick(&self) -> u64 {
        let mut t = self.tail.lock().unwrap();
        t.clock = t.clock.saturating_add(1);
        t.clock
    }
    /// Moves the clock on to a time heard of elsewhere, so that later writes have later optimes. One that is too far ahead
    /// is not taken over, whoever says it.
    pub fn advance(&self, ts: u64) {
        let mut t = self.tail.lock().unwrap();
        if ts > t.clock && crate::base::clock::too_far(ts) {
            return;
        }
        t.clock = t.clock.max(ts);
    }
    /// The first optime that no record and no snapshot has had yet.
    pub fn ahead(&self) -> u64 {
        self.tail.lock().unwrap().last.ts + 1
    }
    /// Opens a snapshot of now, or of an earlier optime for which one is open already (or that is the newest).
    pub fn snapshot(self: &Arc<Log>, at: Option<u64>) -> Option<Snap> {
        let t = self.tail.lock().unwrap();
        let mut s = self.snaps.lock().unwrap();
        let ts = at.unwrap_or(t.last.ts);
        if ts < t.last.ts && s.first_key_value().is_none_or(|(o, _)| *o > ts) {
            return None; // versions that old are gone
        }
        *s.entry(ts).or_default() += 1;
        self.oldest.store(*s.first_key_value().unwrap().0, Release);
        Some(Snap { log: self.clone(), ts })
    }
    /// The same for an optime from before a start, when everything replaced since has been found in the log again.
    pub fn snapshot_again(self: &Arc<Log>, ts: u64) -> Snap {
        let mut s = self.snaps.lock().unwrap();
        *s.entry(ts).or_default() += 1;
        self.oldest.store(*s.first_key_value().unwrap().0, Release);
        Snap { log: self.clone(), ts }
    }
    /// Versions replaced at or before this optime are of no use to anyone.
    pub fn oldest(&self) -> u64 {
        self.oldest.load(Acquire).min(self.ts.load(Acquire))
    }
    /// Copies the records from `at` on into `f`, in the order they were written, until it says stop or the log ends. `at` is a
    /// segment's sequence number and a position in it, and is moved on. Hold `reading` meanwhile. False: the place is gone.
    pub fn walk(&self, at: &mut (u64, u64), f: &mut dyn FnMut(u64, &Rec) -> bool) -> bool {
        // most readers are at the end: only others look through all slots
        let find = |seq: u64| {
            let new = self.newest.load(Acquire);
            match new / SLOTS as u64 {
                n if n == seq && n > 0 => Some((new % SLOTS as u64) as usize),
                n if n < seq => None,
                _ => self.segs.iter().position(|s| s.seq.load(Acquire) == seq),
            }
        };
        let Some(mut slot) = find(at.0) else { return false };
        loop {
            // the segment after this one is looked for first: once it is there, this one no longer grows
            let next = find(at.0 + 1);
            let end = self.segs[slot].used.load(Acquire) as u64;
            while at.1 < end {
                let off = slot as u64 * SEG + at.1;
                let r = self.rec(off);
                if !f(off, &r) {
                    return true;
                }
                at.1 += r.size;
            }
            if let Some(n) = next {
                (*at, slot) = ((at.0 + 1, SHDR), n);
            } else if self.newest_seq() > at.0 {
                // later segments exist, but the next one has been emptied and deleted
                match self.segs.iter().enumerate().map(|(i, s)| (s.seq.load(Acquire), i)).filter(|x| x.0 > at.0).min() {
                    Some((q, _)) if q == at.0 + 1 => {} // it has just appeared
                    Some((q, n)) => (*at, slot) = ((q, SHDR), n),
                    None => return true,
                }
            } else {
                return true;
            }
        }
    }
    pub(super) fn newest_seq(&self) -> u64 {
        self.newest.load(Acquire) / SLOTS as u64
    }
    /// Where to start walking to meet every record newer than `ts`: a place at or before the first of them.
    pub fn seek(&self, ts: u64) -> (u64, u64) {
        let m = self.marks.lock().unwrap();
        let i = m.partition_point(|m| m.0 <= ts);
        match i.checked_sub(1).map(|i| m[i].1) {
            Some(off) => (self.info(off).seq.load(Acquire), off % SEG),
            None => (self.segs.iter().map(|s| s.seq.load(Acquire)).filter(|&q| q > 0).min().unwrap_or(0), SHDR),
        }
    }
    /// The oldest segment from which on none is missing, and the newest optime before it: the log is complete from there on.
    pub fn floor(&self) -> (u64, u64) {
        let (seq, s) = self.bottom();
        (seq, s.ts)
    }
    pub fn bottom(&self) -> (u64, Stamp) {
        let _still = self.reading.read().unwrap();
        let mut all: Vec<(u64, usize)> = self.segs.iter().enumerate().map(|(i, s)| (s.seq.load(Acquire), i)).filter(|x| x.0 > 0).collect();
        all.sort_unstable();
        let first = all.windows(2).rposition(|w| w[0].0 + 1 != w[1].0).map_or(0, |i| i + 1);
        let Some(&(seq, slot)) = all.get(first) else { return (0, NEVER) };
        // SAFETY: a segment with a number has its file mapped, header included.
        let h = unsafe { std::slice::from_raw_parts(self.addr(slot as u64 * SEG), SHDR as usize) };
        (seq, Stamp { ts: rd64(&h[48..]), term: rd32(&h[56..]), ..NEVER })
    }
    /// Does a segment begin inside a group of records?
    pub fn starts_inside(&self, seq: u64) -> bool {
        let Some(slot) = self.segs.iter().position(|s| s.seq.load(Acquire) == seq) else { return false };
        // SAFETY: a segment with a number has its file mapped, header included.
        unsafe { *self.addr(slot as u64 * SEG).add(24) == 1 }
    }
    /// Where a segment's records begin.
    pub fn first_of(&self, seq: u64) -> (u64, u64) {
        (seq, SHDR)
    }
    /// Optimes with some records between each two of them.
    pub fn mark_times(&self) -> Vec<u64> {
        self.marks.lock().unwrap().iter().map(|m| m.0).collect()
    }
    /// The end of the log, for walking on from there.
    pub fn here(&self) -> (u64, u64) {
        let t = self.tail.lock().unwrap();
        (t.seq, t.pos)
    }
    /// How many entries the oplog has.
    pub fn entries(&self) -> i64 {
        self.segs.iter().filter(|s| s.seq.load(Relaxed) != 0).map(|s| s.entries.load(Relaxed) as i64).sum()
    }
}

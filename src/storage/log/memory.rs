//! What of the data files is in memory, and reading ahead what will be needed from them.
use crate::base::sys;
use crate::types::bson::{hash_bytes, rd32};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::time::{Duration, Instant};
use super::{Log, RHDR, SEG, Want, packed};
use super::map::MAPPED;
pub(super) use sys::can_wait;
use sys::PAGE;

/// For so many seconds after a document was not in memory, all are looked for before they are read.
pub(super) const COLD: u32 = 30;
/// So many places tell whether the log is in memory: they find it out nearly always when one page in 300 is missing.
const PLACES: u64 = 1000;
/// The pages last found in memory: their number, and in the lower half the second in which that was. To ask the kernel takes longer
/// than to read a document, and most are read again and again.
pub(super) static FOUND: [AtomicU64; 1 << 15] = [const { AtomicU64::new(0) }; 1 << 15];
/// What is read from the disk in one go where documents next to each other are needed.
pub(super) const PIECE: u64 = 1 << 20;
/// So many of these a scan asks for ahead of its place.
pub(super) const AHEAD: u64 = 8;
/// The disk is behind when a flush takes longer than this.
pub(super) const BEHIND: u64 = 250;
/// How often this process had to wait for the disk where nobody had looked first, for the log or anything else.
pub(super) fn waited() -> i64 {
    sys::usage().waited
}
/// Milliseconds since the first call, and one more.
pub fn millis() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}
/// How long ago that was. 0 stands for nothing.
pub fn ago(t: &AtomicU64) -> std::time::Duration {
    let at = t.load(Relaxed);
    std::time::Duration::from_millis(if at == 0 { 0 } else { millis().saturating_sub(at) })
}
/// How many microseconds the disk takes lately to come up with a document. 0: not known yet.
pub(super) static PACE: AtomicU32 = AtomicU32::new(0);
/// A disk that takes longer than this has to move an arm.
pub(super) const SLOW: u32 = 2000;
/// What is read then around a document while memory has yet to fill: that takes hardly longer, and what is used together often lies together.
pub(super) const AROUND: u64 = 128 << 10;
/// How many documents were not there when somebody wanted them.
pub(super) static LACKED: AtomicU64 = AtomicU64::new(0);
/// So many read something from the disk now that somebody waits for, and that is a small part of what the background wants to read.
static URGENT: AtomicUsize = AtomicUsize::new(0);
/// While this lives, what is read ahead of time waits.
pub struct Urgent(());
pub fn urgent() -> Urgent {
    URGENT.fetch_add(1, Relaxed);
    Urgent(())
}
impl Drop for Urgent {
    fn drop(&mut self) {
        URGENT.fetch_sub(1, Relaxed);
    }
}
pub(super) fn is_urgent() -> bool {
    URGENT.load(Relaxed) > 0
}
/// Notes how long the disk took for one document.
pub fn paced(took: Duration) {
    let (us, was) = (took.as_micros().clamp(1, 1 << 20) as u32, PACE.load(Relaxed));
    PACE.store(if was == 0 { us } else { (was * 7 + us).div_ceil(8) }, Relaxed);
}
thread_local! {
    static MISSED: std::cell::Cell<Option<(usize, usize)>> = const { std::cell::Cell::new(None) };
}
/// Notes the part that a command on a network thread lacks, if it is only one and the disk so fast that another thread is not worth it.
pub fn miss(want: &Want) {
    if let [one] = want[..] && (1..SLOW).contains(&PACE.load(Relaxed)) && can_wait() {
        MISSED.set(Some(one));
    }
}
/// The part noted last. Only once.
pub fn missed() -> Option<(usize, usize)> {
    MISSED.take()
}
/// Has the disk begin with these parts. Hold no lock that says they stay: what is gone meanwhile is passed over.
pub fn ask(want: &mut Want) {
    packed::fit(want);
    want.sort_unstable();
    want.dedup_by(|b, a| {
        // a short gap takes less time than another request; no part goes on in the next segment
        // (MAPPED is of the newest log: in a process with several, a part of another may lie below it. A wrong guess costs a request)
        let near = b.0 <= a.0 + a.1 + (64 << 10) && b.0.wrapping_sub(MAPPED.load(Relaxed)) / SEG as usize == a.0.wrapping_sub(MAPPED.load(Relaxed)) / SEG as usize;
        if near {
            a.1 = a.1.max(b.0 + b.1 - a.0);
        }
        near
    });
    want.iter().for_each(|&(at, n)| soon(at, n));
}
/// Asks the kernel to begin reading this part of the map.
pub(super) fn soon(at: usize, n: usize) {
    // In small steps: of a longer part it reads only the beginning, as much as the disk takes in one request or its read_ahead_kb.
    const STEP: usize = 512 << 10;
    if packed::bring_soon(at, n) {
        return;
    }
    (0..n).step_by(STEP).for_each(|i| sys::advise((at + i) as *mut u8, STEP.min(n - i), sys::Read::Soon));
}
/// Reads these parts from the disk, all at once, and waits for them. With no lock held: that is the point of it.
pub fn fetch(want: &mut Want) {
    let (from, one) = (Instant::now(), want.len() == 1 && want[0].1 as u64 <= AROUND);
    ask(want);
    for (at, n) in want.drain(..) {
        packed::bring(at, n);
        if can_wait() {
            sys::read_in(at, n);
            if one {
                paced(from.elapsed());
            }
            continue;
        }
        // Its first page, that is: the end may lie behind that of the file. Whoever finds more missing comes again.
        let end = Instant::now() + Duration::from_millis(500);
        while !in_memory(at, 1) && Instant::now() < end {
            std::thread::sleep(Duration::from_micros(500));
        }
    }
}
/// Are these bytes of the map in memory? Also true when there is no telling.
pub fn in_memory(at: usize, n: usize) -> bool {
    let (mut a, end) = (at & !(PAGE - 1), at + n);
    let mut v = [0u8; 256];
    while a < end {
        let n = (end - a).div_ceil(PAGE).min(v.len());
        if !sys::resident(a, &mut v[..n]) {
            return true;
        }
        if v[..n].iter().any(|p| p & 1 == 0) {
            return false;
        }
        a += n * PAGE;
    }
    true
}
/// The megabytes of the log that a scan has had read ahead. After updates, documents next to each other lie far apart, and
/// asking again at every jump would cost more than reading them.
#[derive(Default)]
pub struct Asked {
    pieces: Vec<u64>,
    /// How far it has asked ahead of a scan that goes from one to the next.
    front: u64,
}
impl Asked {
    fn has(&self, piece: u64) -> bool {
        self.pieces.get((piece / 64) as usize).is_some_and(|w| w >> (piece % 64) & 1 != 0)
    }
    /// Asks for the megabyte with this place, once.
    #[inline]
    pub fn ask(&mut self, log: &Log, off: u64) {
        if !self.has(off / PIECE) {
            self.new(log, off);
        }
    }
    fn new(&mut self, log: &Log, off: u64) {
        let piece = off / PIECE;
        let word = (piece / 64) as usize;
        if word >= self.pieces.len() {
            self.pieces.resize(word + 1, 0);
        }
        self.pieces[word] |= 1 << (piece % 64);
        let all = |piece: u64| in_memory(log.addr(piece * PIECE) as usize, PIECE as usize);
        if !all(piece) {
            log.prefetch(piece * PIECE, PIECE as usize);
        }
        // Whoever goes from one to the next will need those after it, too. Several in one go, as others may need the disk in between,
        // and it has to come back each time.
        if piece == 0 || !self.has(piece - 1) {
            return;
        }
        if self.front < piece + AHEAD / 2 && piece % (SEG / PIECE) + AHEAD / 2 < SEG / PIECE || self.front > piece + AHEAD {
            let from = self.front.clamp(piece, piece + AHEAD);
            self.front = (from + AHEAD).min((piece / (SEG / PIECE) + 1) * (SEG / PIECE));
            if let Some(from) = (from..self.front).find(|p| !all(*p)) {
                log.prefetch(from * PIECE, ((self.front - from) * PIECE) as usize);
            }
        }
        if log.wide.load(Relaxed) {
            // What has been read makes room first, not what others read again and again. And the kernel reads ahead only as far as
            // room is found at once.
            sys::cool(log.addr((piece - 1) * PIECE), PIECE as usize);
        }
    }
    /// The same for a scan that can let go of its lock. True: the disk has yet to read it, and `want` says what to wait for.
    #[inline]
    pub fn lacks(&mut self, log: &Log, off: u64, want: &mut Want) -> bool {
        if self.has(off / PIECE) {
            return false;
        }
        let there = log.look_for(off);
        self.new(log, off);
        if !there {
            want.push((log.addr(off / PIECE * PIECE) as usize, PIECE as usize));
        }
        !there
    }
}

impl Log {
    /// Is some of the log missing from memory? Looks at places all over it, others each time. That the process had to wait for the disk
    /// does not say so: that may have been for a part of the program, or for something else of the application that this runs in.
    /// None: there is no telling now, as a segment is being deleted.
    pub(super) fn lacks_some(&self, seed: u64) -> Option<bool> {
        let _still = self.reading.try_read().ok()?;
        // (what is packed is mostly not unpacked, and nobody waits for the disk by touching it: see Packs::need)
        let full = self.segs.iter().enumerate().filter(|(i, s)| s.seq.load(Acquire) != 0 && s.used.load(Acquire) > 0 && !self.packs.is_packed(*i));
        let all: Vec<(u64, u64)> = full.map(|(i, s)| (i as u64 * SEG, s.used.load(Acquire) as u64)).collect();
        let lacks = |i: u64| {
            let h = hash_bytes(seed, &i.to_le_bytes());
            let (at, used) = all[(h >> 32) as usize % all.len()];
            !in_memory(self.addr(at + (h & 0xFFFF_FFFF) % used) as usize, 1)
        };
        Some(!all.is_empty() && (0..PLACES).any(lacks))
    }
    /// Is the record at off in memory? As long as nothing was missing lately, the answer is yes without a look.
    #[inline]
    pub fn there(&self, off: u64) -> bool {
        !self.is_cold() || self.look_for(off)
    }
    pub fn look_for(&self, off: u64) -> bool {
        #[cfg(feature = "tiny-segments")]
        {
            // The tests' data is always in memory. So that they try what happens when it is not, some of it is said to be missing.
            static N: AtomicU32 = AtomicU32::new(0);
            if N.fetch_add(1, Relaxed).wrapping_mul(2654435769) >> 28 == 0 {
                return false;
            }
        }
        if self.packs.is_away(off) && self.packs.aside(off, RHDR as u64, false).is_some_and(|p| {
            // SAFETY: the start of a record.
            let n = unsafe { rd32(std::slice::from_raw_parts(p, RHDR)) } & 0xFFF_FFFF;
            self.packs.aside(off, RHDR as u64 + n as u64, false).is_some()
        }) {
            return true;
        }
        let at = self.addr(off) as usize;
        let last = (at + RHDR - 1) / PAGE;
        let (note, now) = (&FOUND[last % FOUND.len()], (last as u64) << 32 | self.second.load(Relaxed) as u64);
        let there = (note.load(Relaxed) == now || in_memory(at, RHDR)) && {
            note.store(now, Relaxed);
            let (size, seen) = (self.rec(off).size as usize, (last + 1) * PAGE - at);
            size <= seen || in_memory(at + seen, size - seen)
        };
        if !there && self.cold.load(Relaxed) != COLD {
            self.cold.store(COLD, Relaxed);
        }
        there
    }
    /// The same, and if it is not there, `want` gets it. `size` is about that of a document.
    #[inline]
    pub fn lacks(&self, off: u64, size: usize, want: &mut Want) -> bool {
        let there = self.there(off);
        if !there {
            LACKED.fetch_add(1, Relaxed);
            let at = self.addr(off) as usize;
            let mut n = size.clamp(1, 1 << 20) + RHDR;
            if in_memory(at, RHDR) {
                n = n.max(self.rec(off).size as usize); // its beginning is there
            }
            if n as u64 <= AROUND / 2 && PACE.load(Relaxed) > SLOW && self.around.load(Relaxed) > 0 {
                self.around.fetch_sub(AROUND as i64, Relaxed);
                let from = (off & !(AROUND - 1)).min(SEG - AROUND + off / SEG * SEG);
                let n = (off - from) + (n as u64).next_multiple_of(PAGE as u64);
                want.push((self.addr(from) as usize, n.max(AROUND).min(SEG - from % SEG) as usize));
                return true;
            }
            want.push((at & !(PAGE - 1), n + at % PAGE));
        }
        !there
    }
    /// Have documents been missing from memory lately?
    pub fn is_cold(&self) -> bool {
        cfg!(feature = "tiny-segments") || self.cold.load(Relaxed) != 0
    }
    /// Is the disk so slow for what is written that a power cut would take more than the last moment? Then writes have to wait
    /// until they are on disk, which keeps the clients from getting ever farther ahead of it.
    pub fn lags(&self) -> bool {
        let t = self.flushing.load(Relaxed);
        t != 0 && millis().saturating_sub(t) >= BEHIND && self.synced() < self.written()
    }
    /// For how long the disk has been at the same write or flush. A disk that is gone without an error never ends it.
    pub fn stuck(&self) -> std::time::Duration {
        ago(&self.flushing).max(ago(&self.pushing)).max(self.blocked())
    }
    /// The same for what is done with the end of the log locked, so that nobody gets any further.
    pub fn blocked(&self) -> std::time::Duration {
        ago(&self.holding)
    }
    /// A part of the map that holds the records of a segment from `off` on, for fetch().
    pub fn part(&self, off: u64, len: u64) -> (usize, usize) {
        (self.addr(off) as usize & !(PAGE - 1), len.min(SEG - off % SEG) as usize + off as usize % PAGE)
    }
    /// Asks the kernel to read the pages from off on, for a scan about to reach them.
    pub fn prefetch(&self, off: u64, len: usize) {
        let a = off & !4095;
        let len = len.min((SEG - a % SEG) as usize);
        soon(self.addr(a) as usize, len);
    }
}

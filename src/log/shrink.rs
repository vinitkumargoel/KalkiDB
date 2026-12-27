//! `--compress`: has the file system compress the data files, which only btrfs can do. A segment is written as always, into space
//! that was reserved for it, and compressed once it is full and on disk: btrfs never compresses what is written to reserved space, and
//! without a reservation a full disk would end the server. Whoever reads the files sees the same bytes before, meanwhile and after.
//! The kernel writes a compressed copy and only then lets go of the old one, so a crash costs nothing.
use super::*;
use crate::server::say;
use std::ffi::{CStr, CString};

/// Notes on a file that its turn is over: the number of its segment, as a file can be used again.
const DONE: &CStr = c"user.sandpiperdb.compressed";
/// So much in one go. Others can use the disk in between.
const GO: u64 = SEG / 4;
/// Places looked at to tell whether compressing is worth it, and the size of each.
const LOOKS: u64 = 16;
const LOOK: usize = 16 << 10;
const PAUSE: Duration = Duration::from_secs(1);

/// struct btrfs_ioctl_defrag_range_args of linux/btrfs.h
#[repr(C)]
#[derive(Default)]
struct Range {
    start: u64,
    len: u64,
    flags: u64,
    extent_thresh: u32,
    compress_type: u32,
    unused: [u32; 4],
}
const ZSTD: u32 = 3;
const COMPRESS_AND_START: u64 = 1 | 2;
const DEFRAG_RANGE: u32 = 1 << 30 | (size_of::<Range>() as u32) << 16 | 0x94 << 8 | 16;
const COMMIT: u32 = 0x94 << 8 | 8;

/// Is this directory on btrfs?
pub fn on_btrfs(dir: &Path) -> bool {
    let Ok(p) = c_path(dir) else { return false };
    // SAFETY: a plain C struct filled in by the call.
    unsafe {
        let mut s: libc::statfs = std::mem::zeroed();
        libc::statfs(p.as_ptr(), &mut s) == 0 && s.f_type as u64 & 0xFFFF_FFFF == 0x9123_683E
    }
}
fn c_path(p: &Path) -> io::Result<CString> {
    use std::os::unix::ffi::OsStrExt;
    Ok(CString::new(p.as_os_str().as_bytes())?)
}
/// Has btrfs count what was written: until then it gives space for free that is not.
pub fn settle_space(dir: &Path) {
    if let Ok(d) = File::open(dir) {
        // SAFETY: takes no argument.
        unsafe { libc::ioctl(d.as_raw_fd(), COMMIT as _) };
    }
}

impl Log {
    /// Compresses full segments until the server stops.
    pub fn shrink_loop(&self) {
        let (mut done, mut told) = (HashSet::new(), false);
        while !self.stop.load(Relaxed) && !fail::failed() && !self.gone() {
            let Some((slot, seq)) = self.next_to_shrink(&done) else {
                std::thread::sleep(PAUSE);
                continue;
            };
            match self.shrink(slot, seq) {
                Ok(true) => _ = done.insert(seq),
                Ok(false) => {}
                // there is little left: it goes on when some is free
                Err(e) if matches!(e.raw_os_error(), Some(libc::ENOSPC | libc::EDQUOT)) => (0..10).for_each(|_| self.nap(PAUSE)),
                // the cleaner was faster
                Err(e) if e.kind() == io::ErrorKind::NotFound => std::thread::sleep(PAUSE),
                Err(e) => {
                    // nothing is lost: the file is as it was
                    if !std::mem::replace(&mut told, true) {
                        say('W', "STORAGE", &format!("a data file could not be compressed and stays as it is: {slot:05}.seg: {e}"));
                    }
                    done.insert(seq);
                }
            }
            if done.len() > 2 * SLOTS {
                done.retain(|s| self.holds(*s));
            }
        }
    }
    fn nap(&self, time: Duration) {
        if !self.stop.load(Relaxed) {
            std::thread::sleep(time);
        }
    }
    /// The oldest segment that is full, on disk and not about to be cleaned away.
    fn next_to_shrink(&self, done: &HashSet<u64>) -> Option<(usize, u64)> {
        let sure = self.listed.lock().unwrap().0;
        let all = self.segs.iter().enumerate().map(|(i, s)| (i, s, s.seq.load(Acquire)));
        let full = all.filter(|(_, s, seq)| *seq != 0 && *seq < sure && !done.contains(seq) && s.live.load(Relaxed) > s.used.load(Relaxed) / 2);
        full.min_by_key(|x| x.2).map(|(i, _, seq)| (i, seq))
    }
    /// False: the server stops.
    fn shrink(&self, slot: usize, seq: u64) -> io::Result<bool> {
        let file = File::options().read(true).write(true).open(self.path(slot))?;
        // from here on only this file counts, also when the cleaner deletes it
        if rd64(&header(&file)?[8..]) != seq || noted(&file) == Some(seq) {
            return Ok(true);
        }
        let len = file.metadata()?.len();
        let (mut away, mut size) = (0, 0);
        let mut out = vec![];
        for i in 0..LOOKS {
            let at = len / LOOKS * i;
            away += !in_memory(self.addr(slot as u64 * SEG + at) as usize, 1) as u64;
            let mut b = vec![0; LOOK.min((len - at) as usize)];
            std::os::unix::fs::FileExt::read_exact_at(&file, &mut b, at)?;
            out.clear();
            crate::compress::compress(crate::compress::ZSTD, &b, &mut out);
            size += out.len();
        }
        // pictures and the like would only be written once more
        if size < LOOKS as usize * LOOK / 100 * 85 {
            let _work = crate::waits::work(crate::waits::Work::Compress);
            for start in (0..len).step_by(GO as usize) {
                if self.stop.load(Relaxed) {
                    return Ok(false);
                }
                let begin = Instant::now();
                let r = Range { start, len: GO, flags: COMPRESS_AND_START, extent_thresh: u32::MAX, compress_type: ZSTD, ..Default::default() };
                // SAFETY: r is what this call reads, and it changes nothing that can be seen in the file.
                check(unsafe { libc::ioctl(file.as_raw_fd(), DEFRAG_RANGE as _, &r) })?;
                file.sync_data()?;
                if !self.tight() {
                    self.nap(begin.elapsed().min(PAUSE));
                }
            }
            if away > LOOKS / 2 && self.is_wide() {
                // It was not in memory before, and others need the room. While this lock is held the slot can't become the newest
                // segment, of which the memory is all there is.
                let _still = self.reading.read().unwrap();
                if self.segs[slot].seq.load(Acquire) == seq {
                    self.forget(slot, &file, 0, len);
                }
            }
            self.shrunk.fetch_add(1, Relaxed);
        }
        note(&file, seq)?;
        Ok(true)
    }
}
fn noted(file: &File) -> Option<u64> {
    let mut b = [0u8; 8];
    // SAFETY: b has room for as much as is asked for.
    let n = unsafe { libc::fgetxattr(file.as_raw_fd(), DONE.as_ptr(), b.as_mut_ptr().cast(), b.len()) };
    (n == 8).then_some(u64::from_le_bytes(b))
}
fn note(file: &File, seq: u64) -> io::Result<()> {
    let b = seq.to_le_bytes();
    // SAFETY: reads b.
    check(unsafe { libc::fsetxattr(file.as_raw_fd(), DONE.as_ptr(), b.as_ptr().cast(), b.len(), 0) })
}

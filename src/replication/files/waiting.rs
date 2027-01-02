//! Content that no card names any more, and that stays for a while for members that were away, and for the backup (`Files::drop_blobs` in doors/files). The
//! sweep takes it in an hour or two. Until then it takes room that no limit of a bucket counts. So there is an end to it: what is replaced
//! again and again must not fill the disk, and when the disk is nearly full none of it stays. Uploads are worth more then.
//!
//! What waits is also noted in a file beside the data: after a restart nothing else tells before the sweep does, and a server that is started a few times
//! would fill a small disk with it. The file is only added to, and not flushed: whatever it lacks is left to the sweep.
//!
//!   waiting-files        for each blob its id, and a u64 checksum of that
use crate::base::sys;
use crate::commands::cmd::Server;
use crate::storage::blobs::Id;
use crate::types::bson::{hash_bytes, rd64};
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// So much may wait whatever the size of the disk, and beyond that a tenth of the disk.
const MOST: u64 = if cfg!(feature = "tiny-segments") { 8 << 20 } else { 1 << 30 };
/// The sweep has taken those that are older.
const SWEPT: Duration = Duration::from_secs(3 * 3600);
const FILE: &str = "waiting-files";
/// Bytes of a blob in it.
const ONE: usize = 20;
/// It is written anew when it has twice as many as there are, and so many more.
const FEW: usize = 1000;

#[derive(Default)]
struct Waiting {
    /// The oldest first, with their sizes.
    all: VecDeque<(Id, u64, Instant)>,
    bytes: u64,
    /// The file has been read.
    read: bool,
    /// Those that are not in the file yet, and how many are in it. None: it has to be written anew.
    new: Vec<Id>,
    noted: Option<usize>,
}
impl Waiting {
    fn add(&mut self, id: Id, n: u64) {
        self.all.push_back((id, n, Instant::now()));
        self.bytes += n;
        self.new.push(id);
    }
    /// What an earlier run has noted goes before all that has come since. `len`: how long a blob is that is still there.
    fn bring_back(&mut self, ids: Vec<Id>, len: impl Fn(&Id) -> Option<u64>) {
        let now = Instant::now();
        for (id, n) in ids.into_iter().rev().filter_map(|id| Some((id, len(&id)?))) {
            self.all.push_front((id, n, now));
            self.bytes += n;
        }
    }
    /// What is to be done to the file: these bytes go to its end, or are all of it.
    fn to_note(&mut self) -> Option<(bool, Vec<u8>)> {
        let new = std::mem::take(&mut self.new);
        let anew = self.noted.is_none_or(|n| n + new.len() > 2 * self.all.len() + FEW);
        if !anew && new.is_empty() {
            return None;
        }
        let bytes: Vec<u8> = if anew { self.all.iter().flat_map(|x| record(&x.0)).collect() } else { new.iter().flat_map(record).collect() };
        self.noted = Some(if anew { 0 } else { self.noted.unwrap_or(0) } + bytes.len() / ONE);
        Some((anew, bytes))
    }
    /// Takes out the oldest, until no more than `most` bytes are left.
    fn take(&mut self, most: u64) -> Vec<Id> {
        let mut out = vec![];
        while self.bytes > most || self.all.front().is_some_and(|x| x.2.elapsed() > SWEPT) {
            let Some((id, n, _)) = self.all.pop_front() else { break };
            self.bytes -= n;
            out.push(id);
        }
        out
    }
}
fn record(id: &Id) -> [u8; ONE] {
    let mut r = [0; ONE];
    r[..12].copy_from_slice(id);
    r[12..].copy_from_slice(&hash_bytes(6, id).to_le_bytes());
    r
}
/// Those that the file has, without what a crash has left half written or damage has changed.
fn read(file: &Path) -> io::Result<Vec<Id>> {
    let b = match std::fs::read(file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        r => r?,
    };
    Ok(b.chunks_exact(ONE).filter(|r| hash_bytes(6, &r[..12]) == rd64(&r[12..])).map(|r| r[..12].try_into().unwrap()).collect())
}
fn write(file: &Path, anew: bool, b: &[u8]) -> io::Result<()> {
    if !anew {
        return sys::private_to_append(file)?.write_all(b);
    }
    if b.is_empty() {
        return match std::fs::remove_file(file) {
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            r => r,
        };
    }
    let part = file.with_extension("new");
    sys::private_to_write(&part)?.write_all(b)?;
    sys::replace(&part, file)
}
static WAITING: Mutex<Vec<(usize, Waiting)>> = Mutex::new(vec![]);

fn with<T>(srv: &Server, f: impl FnOnce(&mut Waiting) -> T) -> T {
    let (mut all, me) = (WAITING.lock().unwrap_or_else(|e| e.into_inner()), std::ptr::from_ref(srv) as usize);
    let at = all.iter().position(|w| w.0 == me).unwrap_or_else(|| {
        all.push((me, Waiting::default()));
        all.len() - 1
    });
    f(&mut all[at].1)
}
/// These could go by what a majority has.
pub fn add(srv: &Arc<Server>, ids: &[Id]) {
    let most = most(srv);
    let out = with(srv, |w| {
        for id in ids {
            w.add(*id, srv.db.blobs.len(id).unwrap_or(0));
        }
        w.take(most)
    });
    drop_now(srv, &out);
}
/// Looks whether the disk still has room for them, and notes which there are. Called every second or so, by one thread.
pub fn look(srv: &Arc<Server>) {
    let file = srv.db.dir.join(FILE);
    if !with(srv, |w| std::mem::replace(&mut w.read, true)) {
        // (what can't be read is left to the sweep)
        let old = read(&file).unwrap_or_default();
        with(srv, |w| w.bring_back(old, |id| srv.db.blobs.len(id)));
    }
    if let Some((anew, b)) = with(srv, Waiting::to_note)
        && write(&file, anew, &b).is_err()
    {
        with(srv, |w| w.noted = None);
    }
    if with(srv, |w| !w.all.is_empty()) {
        let most = most(srv);
        drop_now(srv, &with(srv, |w| w.take(most)));
    }
}
fn most(srv: &Server) -> u64 {
    if srv.db.blobs.tight() { 0 } else { srv.db.blobs.disk().ok().flatten().map_or(MOST, |d| (d.0 / 10).max(MOST)) }
}
fn drop_now(srv: &Arc<Server>, ids: &[Id]) {
    // (each member decides for itself: all were told when it began to wait, and have disks of their own)
    if !ids.is_empty() {
        srv.db.blobs.remove(ids);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_restart_forgets_none() {
        let dir = std::env::temp_dir().join(format!("kalkidb-waiting-{}", std::process::id()));
        _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join(FILE);
        let note = |w: &mut Waiting| {
            let (anew, b) = w.to_note().unwrap();
            write(&file, anew, &b).unwrap();
            anew
        };
        let ids = |w: &Waiting| w.all.iter().map(|x| x.0[0]).collect::<Vec<_>>();
        let mut w = Waiting::default();
        (1..=3).for_each(|i| w.add([i; 12], 10));
        assert!(note(&mut w) && w.to_note().is_none());
        w.add([4; 12], 10);
        assert!(!note(&mut w));
        // half a record at its end, one that is damaged, and one whose blob has gone
        let mut b = std::fs::read(&file).unwrap();
        b[ONE] ^= 1;
        b.extend([7; 9]);
        std::fs::write(&file, b).unwrap();
        let mut w = Waiting::default();
        w.add([5; 12], 10);
        w.bring_back(read(&file).unwrap(), |id| (id[0] != 3).then_some(10));
        assert_eq!((ids(&w), w.bytes), (vec![1, 4, 5], 30));
        assert!(note(&mut w) && read(&file).unwrap().len() == 3);
        // it doesn't grow for ever, and goes with the last of them
        for _ in 0..2 * FEW {
            w.add([6; 12], 10);
            w.take(30);
            _ = w.to_note().map(|(anew, b)| write(&file, anew, &b).unwrap());
        }
        assert!(std::fs::metadata(&file).unwrap().len() < (2 * FEW * ONE) as u64);
        w.take(0);
        w.noted = None;
        assert!(note(&mut w) && !file.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
    #[test]
    fn the_oldest_go_first() {
        let mut w = Waiting::default();
        for i in 1..=4u8 {
            w.all.push_back(([i; 12], 10, Instant::now()));
            w.bytes += 10;
        }
        assert_eq!(w.take(40).len(), 0);
        assert_eq!(w.take(25), [[1; 12], [2; 12]]);
        assert_eq!((w.take(0).len(), w.bytes, w.all.len()), (2, 0, 0));
    }
}

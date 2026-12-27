//! Replies that clients have not read yet. They have an allowance of their own, apart from what commands use. When all of them
//! together pass it, the connections of the slowest readers are closed until the rest fits, whichever reply was the last straw.
use std::collections::HashMap;
use std::net::{SocketAddr, TcpStream};
use std::os::fd::{AsRawFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The least that can be set: room for a few of the longest replies.
pub const LEAST_MB: usize = 64;
/// Whoever has kept a reply for this long is as slow as a reader can be. From there on only the size counts.
const PATIENCE: Duration = Duration::from_secs(10);

static LIMIT: AtomicUsize = AtomicUsize::new(0);
/// Connections were closed since the last tidy().
static CLOSED: AtomicBool = AtomicBool::new(false);
static ALL: Mutex<Option<All>> = Mutex::new(None);

#[derive(Default)]
struct All {
    /// By descriptor. An entry goes before its socket is closed, so the descriptor is still that connection's.
    kept: HashMap<RawFd, Kept>,
    bytes: usize,
}
struct Kept {
    bytes: usize,
    since: Instant,
    from: Option<SocketAddr>,
}
/// Sets the allowance, in bytes.
pub fn allow(n: usize) {
    LIMIT.store(n, Relaxed);
}
fn limit() -> usize {
    match LIMIT.load(Relaxed) {
        0 => {
            let all = crate::work::machine() as usize;
            (all / 6).max((LEAST_MB << 20).min(all / 4))
        }
        n => n,
    }
}
/// Hands the memory of closed connections back to the system, which the allocator would keep. Called once a second.
pub fn tidy() {
    if CLOSED.swap(false, Relaxed) {
        crate::net::trim();
    }
}
fn all() -> MutexGuard<'static, Option<All>> {
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}
/// How much a connection stands in the way of the others: the memory it keeps, times how long it has.
fn weight(bytes: usize, kept: Duration) -> u128 {
    bytes as u128 * kept.min(PATIENCE).as_micros()
}
impl All {
    fn remove(&mut self, fd: RawFd) -> Option<Kept> {
        let k = self.kept.remove(&fd)?;
        self.bytes -= k.bytes;
        Some(k)
    }
    /// Takes out the slowest readers until the rest fits. The last one may stay: a single reply is never too much.
    fn shrink(&mut self, limit: usize, now: Instant) -> Vec<(RawFd, Kept)> {
        let mut gone = vec![];
        while self.bytes > limit && self.kept.len() > 1 {
            let slowest = self.kept.iter().max_by_key(|(_, k)| (weight(k.bytes, now.saturating_duration_since(k.since)), k.bytes));
            let Some(fd) = slowest.map(|(fd, _)| *fd) else { break };
            gone.extend(self.remove(fd).map(|k| (fd, k)));
        }
        gone
    }
}

/// What one connection keeps. It has to go before the connection's socket does.
#[derive(Default)]
pub struct Unread(Option<RawFd>, usize);
impl Unread {
    /// The client did not take all of its replies, for which this much memory is in use. May close connections, this one too:
    /// their event loops are told by the sockets.
    pub fn keep(&mut self, sock: &TcpStream, bytes: usize) {
        if bytes == self.1 {
            return;
        }
        let (fd, now) = (sock.as_raw_fd(), Instant::now());
        (self.0, self.1) = (Some(fd), bytes);
        let most = limit();
        let mut g = all();
        let a = g.get_or_insert_default();
        let was = a.remove(fd);
        let (since, from) = was.map_or_else(|| (now, sock.peer_addr().ok()), |k| (k.since, k.from));
        a.kept.insert(fd, Kept { bytes, since, from });
        a.bytes += bytes;
        let gone = a.shrink(most, now);
        for (fd, _) in &gone {
            // SAFETY: a plain call. The descriptor is open, because its entry was there and the lock is still held.
            unsafe { libc::shutdown(*fd, libc::SHUT_RDWR) };
        }
        drop(g);
        for (_, k) in gone {
            CLOSED.store(true, Relaxed);
            let from = k.from.map_or("a client that has left".into(), |a| a.to_string());
            let (mb, secs) = (k.bytes as f64 / 1048576.0, now.saturating_duration_since(k.since).as_secs_f64());
            crate::server::say('W', "NETWORK", &format!("closed the connection from {from}, the slowest reader: {mb:.1} MB of replies waited for it for {secs:.1} s, and those of all clients passed {} MB (--replyMemory)", most >> 20));
        }
    }
    /// All has been sent, or never will be.
    pub fn done(&mut self) {
        if let Some(fd) = self.0.take() {
            if let Some(a) = &mut *all() {
                a.remove(fd);
            }
            crate::work::freed(self.1);
            self.1 = 0;
        }
    }
}
impl Drop for Unread {
    fn drop(&mut self) {
        self.done();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Connections by size in MB and age in milliseconds, and which go, in order, when only `limit` MB may stay.
    fn gone(list: &[(usize, u64)], limit: usize) -> Vec<usize> {
        let start = Instant::now();
        let now = start + Duration::from_secs(1000);
        let mut a = All::default();
        for (i, (mb, ms)) in list.iter().enumerate() {
            a.kept.insert(i as RawFd, Kept { bytes: mb << 20, since: now - Duration::from_millis(*ms), from: None });
            a.bytes += mb << 20;
        }
        let gone = a.shrink(limit << 20, now).into_iter().map(|(fd, _)| fd as usize).collect();
        assert_eq!(a.bytes, a.kept.values().map(|k| k.bytes).sum::<usize>());
        gone
    }
    #[test]
    fn slowest_goes_first() {
        // nothing happens within the limit
        assert_eq!(gone(&[(16, 60_000), (16, 0)], 32), []);
        // of equal ones the one that waits longest, not the last to come
        assert_eq!(gone(&[(16, 900), (16, 5000), (16, 0)], 40), [1]);
        // of equally old ones the largest, and no more than needed
        assert_eq!(gone(&[(4, 5000), (20, 5000), (16, 5000)], 25), [1]);
        assert_eq!(gone(&[(4, 0), (20, 0), (16, 0)], 25), [1]);
        // someone who has just got a long reply stays while many keep short ones
        assert_eq!(gone(&[(20, 5), (2, 9000), (2, 8000), (2, 7000)], 23), [1, 2]);
        // after ten seconds only the size counts
        assert_eq!(gone(&[(1, 900_000), (16, 11_000), (1, 800_000)], 10), [1]);
        // one alone is never too much
        assert_eq!(gone(&[(48, 60_000)], 10), []);
        assert_eq!(gone(&[(48, 60_000), (40, 10)], 10), [0]);
    }
}

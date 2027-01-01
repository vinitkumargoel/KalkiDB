//! Content that no card names any more, and that stays for a while for members that were away, and for the backup (`Files::drop_blobs`). The
//! sweep takes it in an hour or two. Until then it takes room that no limit of a bucket counts. So there is an end to it: what is replaced
//! again and again must not fill the disk, and when the disk is nearly full none of it stays. Uploads are worth more then.
use super::others; // (the other members)
use crate::commands::cmd::Server;
use crate::doors::web_server::lock;
use crate::storage::blobs::Id;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// So much may wait whatever the size of the disk, and beyond that a tenth of the disk.
const MOST: u64 = if cfg!(feature = "tiny-segments") { 8 << 20 } else { 1 << 30 };
/// The sweep has taken those that are older.
const SWEPT: Duration = Duration::from_secs(3 * 3600);

#[derive(Default)]
struct Waiting {
    /// The oldest first, with their sizes.
    all: VecDeque<(Id, u64, Instant)>,
    bytes: u64,
}
impl Waiting {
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
static WAITING: Mutex<Vec<(usize, Waiting)>> = Mutex::new(vec![]);

fn with<T>(srv: &Server, f: impl FnOnce(&mut Waiting) -> T) -> T {
    let (mut all, me) = (lock(&WAITING), std::ptr::from_ref(srv) as usize);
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
            let n = srv.db.blobs.len(id).unwrap_or(0);
            w.all.push_back((*id, n, Instant::now()));
            w.bytes += n;
        }
        w.take(most)
    });
    drop_now(srv, &out);
}
/// Looks whether the disk still has room for them. Called every few seconds.
pub(super) fn look(srv: &Arc<Server>) {
    if with(srv, |w| !w.all.is_empty()) {
        let most = most(srv);
        drop_now(srv, &with(srv, |w| w.take(most)));
    }
}
fn most(srv: &Server) -> u64 {
    if srv.db.blobs.tight() { 0 } else { srv.db.blobs.disk().ok().flatten().map_or(MOST, |d| (d.0 / 10).max(MOST)) }
}
fn drop_now(srv: &Arc<Server>, ids: &[Id]) {
    if !ids.is_empty() {
        srv.db.blobs.remove(ids);
        if srv.repl.as_ref().is_some_and(|r| r.primary()) {
            others::dropped(srv, ids);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

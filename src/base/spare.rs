//! Buffers of large messages and replies, kept for the next ones. The allocator gets memory for each from the system and hands it back, and
//! that the system has to clear all of its pages costs more than filling them.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};

/// From this size on the allocator does so.
const LARGE: usize = 128 << 10;
/// So many are kept at most.
const MOST: usize = 8;
/// What comes after the last document of a reply takes less.
const REST: usize = 1024;
static KEPT: Mutex<Vec<Vec<u8>>> = Mutex::new(vec![]);
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&KEPT, vec![]);
}
/// One was asked for since the last tidy().
static USED: AtomicBool = AtomicBool::new(false);

/// Makes room for `more` bytes in a buffer.
#[inline]
pub fn room(o: &mut Vec<u8>, more: usize) {
    if o.capacity() - o.len() < more && o.len() + more > LARGE {
        change(o, more);
    }
}
#[cold]
fn change(o: &mut Vec<u8>, more: usize) {
    let need = o.len() + more;
    USED.store(true, Relaxed);
    let found = {
        let mut k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        // the largest are in the front, and most replies that become long go on until a batch is full
        k.iter().position(|b| b.capacity() >= need).map(|i| k.remove(i))
    };
    match found {
        Some(mut b) => {
            b.extend_from_slice(o);
            put(std::mem::replace(o, b));
        }
        // Twice what is in it, not twice the room it has, and enough for what ends a reply. Else one with a single large document
        // would keep double its size in memory for as long as a slow client takes to read it.
        None => o.reserve_exact(more.max(o.len()) + REST),
    }
}
/// Makes room in an empty buffer for a message of `n` bytes: the smallest one kept that has it. True: it is one of these.
pub fn fit(o: &mut Vec<u8>, n: usize) -> bool {
    if o.capacity() < n && n > LARGE && o.is_empty() {
        USED.store(true, Relaxed);
        let mut k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = k.iter().rposition(|b| b.capacity() >= n) {
            *o = k.remove(i);
            return true;
        }
        drop(k);
        o.reserve_exact(n);
    }
    false
}
/// Takes a buffer that is no longer needed.
#[inline]
pub fn put(o: Vec<u8>) {
    if o.capacity() > LARGE {
        keep(o);
    }
}
#[cold]
fn keep(mut o: Vec<u8>) {
    o.clear();
    let mut k = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let at = k.partition_point(|b| b.capacity() >= o.capacity());
    let all: usize = k.iter().map(|b| b.capacity()).sum();
    if k.len() < MOST && all + o.capacity() <= (crate::base::work::machine() / 32) as usize {
        k.insert(at, o);
    } else if at < k.len() {
        // a larger one in place of the smallest, if that is enough
        let last = k.last().map_or(0, |b| b.capacity());
        if all - last + o.capacity() <= (crate::base::work::machine() / 32) as usize {
            k.pop();
            k.insert(at, o);
        }
    }
}
/// Gives them back when nobody has needed one for a while. Called once a second.
pub fn tidy() {
    if !USED.swap(false, Relaxed) {
        KEPT.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

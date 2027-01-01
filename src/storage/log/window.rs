//! The memory of the log's window, used again and again. The system clears each new page, and that takes longer than filling it.
use super::{CHUNK, SEG};
use crate::base::{sys, work};
use std::collections::HashMap;
use std::fs::File;
use std::io;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::*};

/// So much is kept at most while nothing is in it: 16 MB, and less on a small machine.
fn kept() -> usize {
    ((work::machine() / 32).min(16 << 20) / CHUNK).max(1) as usize
}

#[derive(Default)]
pub struct Window {
    all: Mutex<Frames>,
    /// Some were needed since the last tidy().
    used: AtomicBool,
}
/// Parts of a file that is only in memory, each as large as a [CHUNK]. Their numbers are their places in it.
#[derive(Default)]
struct Frames {
    /// None: not yet made, or the system can't.
    file: Option<File>,
    cannot: bool,
    /// Those that are laid somewhere, by the address.
    laid: HashMap<usize, u32>,
    /// Those that are not, with memory. The last one that got free comes first, as it may still be in the processor's cache.
    free: Vec<u32>,
    /// Those without.
    bare: Vec<u32>,
    count: u32,
}
impl Frames {
    fn take(&mut self) -> io::Result<u32> {
        if let Some(i) = self.free.pop() {
            return Ok(i);
        }
        if self.file.is_none() {
            self.file = Some(sys::memory_file(c"kalkidb-window")?);
        }
        let i = self.bare.pop().unwrap_or_else(|| {
            self.count += 1;
            self.count - 1
        });
        let from = i as u64 * CHUNK;
        // Its memory is there from now on: finding out later that there is none would end the process.
        let r = sys::reserve_room(self.file.as_ref().unwrap(), from, from + CHUNK);
        r.map(|()| work::window(CHUNK as isize)).map(|()| i).inspect_err(|_| self.bare.push(i))
    }
    fn give(&mut self, i: u32) {
        if self.free.len() < kept() { self.free.push(i) } else { self.empty(i) }
    }
    fn empty(&mut self, i: u32) {
        if let Some(f) = &self.file {
            sys::punch(f, i as u64 * CHUNK, CHUNK);
            work::window(-(CHUNK as isize));
        }
        self.bare.push(i);
    }
}
impl Drop for Frames {
    fn drop(&mut self) {
        work::window(-((self.laid.len() + self.free.len()) as isize * CHUNK as isize));
    }
}
impl Window {
    /// Lays memory over a part of a reservation. What was in it before may still be there.
    /// # Safety
    /// Nobody reads there yet, and it consists of whole chunks.
    pub unsafe fn lay(&self, at: *mut u8, n: usize) -> io::Result<()> {
        let mut a = self.all.lock().unwrap();
        self.used.store(true, Relaxed);
        for k in 0..n / CHUNK as usize {
            // SAFETY: inside the part.
            let at = unsafe { at.add(k * CHUNK as usize) };
            let i = if a.cannot { None } else { a.take().ok() };
            let r = match (i, &a.file) {
                // SAFETY: the caller sees to it.
                (Some(i), Some(f)) => unsafe { sys::map_to_write_now(at, CHUNK as usize, f, i as u64 * CHUNK) }.map(|()| Some(i)),
                _ => {
                    a.cannot = a.count == 0;
                    // SAFETY: the same.
                    unsafe { sys::lay_memory(at, CHUNK as usize) }.map(|()| None)
                }
            };
            if r.is_err() {
                i.into_iter().for_each(|i| a.give(i));
            }
            // what was there is gone in either case, if anything was
            let old = match r? {
                Some(i) => a.laid.insert(at as usize, i),
                None => a.laid.remove(&(at as usize)),
            };
            old.into_iter().for_each(|i| a.give(i));
        }
        Ok(())
    }
    /// Something else has been laid there instead.
    pub fn covered(&self, at: *mut u8, n: usize) {
        let mut a = self.all.lock().unwrap();
        if a.laid.is_empty() {
            return;
        }
        for k in 0..n / CHUNK as usize {
            if let Some(i) = a.laid.remove(&(at as usize + k * CHUNK as usize)) {
                a.give(i);
            }
        }
    }
    /// Gives back what is free when nobody has needed any for a while. Called once a second.
    pub fn tidy(&self) {
        if !self.used.swap(false, Relaxed) {
            let mut a = self.all.lock().unwrap();
            let free = std::mem::take(&mut a.free);
            free.into_iter().for_each(|i| a.empty(i));
        }
    }
}
const _: () = assert!(SEG % CHUNK == 0);

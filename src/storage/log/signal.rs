//! Who comes upon a block that is away gets a signal, and waits in its handler.
use super::SEG;
use super::packed::{AWAY, BLOCK, BLOCKS, Packs};
use crate::base::sys::{self, fault, fault::Fault};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::*};
use std::os::fd::OwnedFd;
use std::sync::Once;
use std::sync::atomic::{AtomicI32, AtomicPtr};
use std::ptr::null_mut;

/// Never freed, only used again, because the handler may look at them at any time.
struct Watched {
    base: AtomicUsize, // 0: none
    size: AtomicUsize,
    states: AtomicPtr<AtomicU8>,
    on: AtomicPtr<AtomicBool>,
    pipe: AtomicI32,
    next: *const Watched,
}
static FIRST: AtomicPtr<Watched> = AtomicPtr::new(null_mut());
static CHANGING: Mutex<()> = Mutex::new(());
/// See fork::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&CHANGING, ());
}
static FAULT: Fault = Fault::new(libc::SIGSEGV);

fn each() -> impl Iterator<Item = &'static Watched> {
    let mut p = FIRST.load(Acquire).cast_const();
    // SAFETY: null, or one that lives forever.
    std::iter::from_fn(move || unsafe { p.as_ref() }.inspect(|w| p = w.next))
}
pub fn watch(p: &Packs, pipe: OwnedFd) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| FAULT.handle(met, true));
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    let w = each().find(|w| w.base.load(Relaxed) == 0).unwrap_or_else(|| {
        let new = Watched { base: AtomicUsize::new(0), size: AtomicUsize::new(0), states: AtomicPtr::new(null_mut()), on: AtomicPtr::new(null_mut()), pipe: AtomicI32::new(-1), next: FIRST.load(Relaxed) };
        let w = Box::leak(Box::new(new));
        FIRST.store(w, Release);
        w
    });
    w.states.store(p.states.as_ptr().cast_mut(), Relaxed);
    w.on.store(p.on.as_ptr().cast_mut(), Relaxed);
    w.pipe.store(std::os::fd::IntoRawFd::into_raw_fd(pipe), Relaxed);
    w.size.store(p.on.len() * SEG as usize, Relaxed);
    w.base.store(p.base, Release);
}
/// Ends the thread at the other end of the pipe, too.
pub fn unwatch(base: usize) {
    let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
    for w in each().filter(|w| w.base.load(Relaxed) == base) {
        w.base.store(0, SeqCst);
        // SAFETY: the pipe that watch() was given, and which nobody uses after this.
        unsafe {
            let fd = w.pipe.swap(-1, SeqCst);
            libc::write(fd, [255u8; 8].as_ptr().cast(), 8);
            libc::close(fd);
        }
    }
}
extern "C" fn met(_: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: the kernel's arguments. Nothing here but system calls and atomics, so any thread can be interrupted anywhere.
    unsafe {
        let at = fault::address(info);
        for w in each() {
            let base = w.base.load(Acquire);
            if base == 0 || at < base || at - base >= w.size.load(Relaxed) {
                continue;
            }
            let b = (at - base) / BLOCK as usize;
            if !(*w.on.load(Relaxed).add(b / BLOCKS)).load(Acquire) {
                continue; // nothing may be read there
            }
            let errno = *sys::errno();
            // The access is tried again when this returns, so whatever is not as it should be yet comes back here.
            if (*w.states.load(Relaxed).add(b)).load(Acquire) == AWAY {
                let b = b as u64;
                libc::write(w.pipe.load(Relaxed), (&raw const b).cast(), 8);
            }
            libc::nanosleep(&libc::timespec { tv_sec: 0, tv_nsec: 50_000 }, null_mut());
            *sys::errno() = errno;
            return;
        }
        FAULT.pass(at, info, context); // not ours
    }
}

//! Who comes upon a block that is away gets a signal, and waits in its handler.
use super::SEG;
use super::packed::{AWAY, BLOCK, BLOCKS, Packs};
use crate::base::sys;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering::*};
use std::os::fd::OwnedFd;
use std::sync::Once;
use std::sync::atomic::{AtomicI32, AtomicPtr};
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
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
struct Before(UnsafeCell<MaybeUninit<libc::sigaction>>);
// SAFETY: written once, before the handler that reads it is there.
unsafe impl Sync for Before {}
static BEFORE: Before = Before(UnsafeCell::new(MaybeUninit::uninit()));

fn each() -> impl Iterator<Item = &'static Watched> {
    let mut p = FIRST.load(Acquire).cast_const();
    // SAFETY: null, or one that lives forever.
    std::iter::from_fn(move || unsafe { p.as_ref() }.inspect(|w| p = w.next))
}
pub fn watch(p: &Packs, pipe: OwnedFd) {
    static ONCE: Once = Once::new();
    ONCE.call_once(install);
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
fn install() {
    // SAFETY: plain calls. The old handler is read before the new one is in place.
    unsafe {
        if libc::sigaction(libc::SIGSEGV, std::ptr::null(), (*BEFORE.0.get()).as_mut_ptr()) != 0 {
            return;
        }
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = met as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) as usize;
        a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | libc::SA_NODEFER;
        libc::sigaction(libc::SIGSEGV, &a, null_mut());
    }
}
extern "C" fn met(sig: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
    // SAFETY: the kernel's arguments. Nothing here but system calls and atomics, so any thread can be interrupted anywhere.
    unsafe {
        // (a positive code: the kernel says so, and not another process)
        let at = if (*info).si_code > 0 { (*info).si_addr() as usize } else { 0 };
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
        // not ours: who was there before, or the end that the signal has without anyone
        let before = &*(*BEFORE.0.get()).as_ptr();
        match before.sa_sigaction {
            libc::SIG_DFL | libc::SIG_IGN => {
                let mut a: libc::sigaction = std::mem::zeroed();
                a.sa_sigaction = libc::SIG_DFL;
                libc::sigaction(sig, &a, null_mut());
                if at == 0 {
                    libc::raise(sig); // an access would be tried again by itself
                }
            }
            f if before.sa_flags & libc::SA_SIGINFO != 0 => std::mem::transmute::<usize, extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void)>(f)(sig, info, context),
            f => std::mem::transmute::<usize, extern "C" fn(i32)>(f)(sig),
        }
    }
}

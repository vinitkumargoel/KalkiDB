//! Signals that tell of memory which can't be read, for those who know what to do about it.
use std::cell::UnsafeCell;
use std::mem::MaybeUninit;
use std::ptr::{null, null_mut};

/// One such signal, and who handled it before us. A program has one of these for each signal, in a `static`.
pub struct Fault {
    signal: i32,
    before: UnsafeCell<MaybeUninit<libc::sigaction>>,
}
// SAFETY: `before` is written once, before the handler that reads it is there.
unsafe impl Sync for Fault {}
/// What the kernel gives to the handler of a signal.
pub type Handler = extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void);
impl Fault {
    pub const fn new(signal: i32) -> Fault {
        Fault { signal, before: UnsafeCell::new(MaybeUninit::uninit()) }
    }
    /// Has `f` called for the signal from now on. `nested`: also while it is at work already. To be called once.
    pub fn handle(&self, f: Handler, nested: bool) {
        // SAFETY: plain calls. The old handler is read before the new one is in place.
        unsafe {
            if libc::sigaction(self.signal, null(), (*self.before.get()).as_mut_ptr()) != 0 {
                return;
            }
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = f as usize;
            a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK | if nested { libc::SA_NODEFER } else { 0 };
            libc::sigemptyset(&mut a.sa_mask);
            libc::sigaction(self.signal, &a, null_mut());
        }
    }
    /// The memory is not ours: goes on with who was there before, or the end that the signal has without anyone. `at`: see address().
    ///
    /// SAFETY: only for the handler, with what the kernel gave it.
    pub unsafe fn pass(&self, at: usize, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
        // SAFETY: the handler is there, so `before` has been written, and holds what the system said of it.
        unsafe {
            let before = &*(*self.before.get()).as_ptr();
            match before.sa_sigaction {
                libc::SIG_IGN if at == 0 => {} // as if nobody had come between
                libc::SIG_DFL | libc::SIG_IGN => {
                    let mut a: libc::sigaction = std::mem::zeroed();
                    a.sa_sigaction = libc::SIG_DFL;
                    libc::sigaction(self.signal, &a, null_mut());
                    if at == 0 {
                        libc::raise(self.signal); // an access would be tried again by itself
                    }
                }
                f if before.sa_flags & libc::SA_SIGINFO != 0 => std::mem::transmute::<usize, Handler>(f)(self.signal, info, context),
                f => std::mem::transmute::<usize, extern "C" fn(i32)>(f)(self.signal),
            }
        }
    }
}
/// Which memory a signal is about. 0: none, as another process sent it.
///
/// SAFETY: `info` is what the kernel gave to a handler.
pub unsafe fn address(info: *mut libc::siginfo_t) -> usize {
    // (a positive code: the kernel says so)
    unsafe { if (*info).si_code > 0 { (*info).si_addr() as usize } else { 0 } }
}
/// Puts zeros in the place of a page that can't be read. A handler may call it.
///
/// SAFETY: nobody relies on what the page holds.
#[cfg(feature = "embed")]
pub unsafe fn blank(at: usize, page: usize) -> bool {
    let p = unsafe { libc::mmap((at / page * page) as *mut _, page, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED, -1, 0) };
    p != libc::MAP_FAILED
}

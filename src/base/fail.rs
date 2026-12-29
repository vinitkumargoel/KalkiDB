//! What cannot be undone in memory, but by reading the data files again: the disk failed, or a change broke off halfway.
//!
//! A server stops then, and a restart recovers. An application must not go down with its database. There only the database it
//! happened to has failed: whoever is at work on it unwinds or finds out at the next look, all commands get an error from then
//! on, those that read too, and nothing is written to its files any more. Once it is closed it can be opened again, which
//! recovers as a restart does.
//!
//! The order matters: a database counts as failed before any lock opens that was held when it happened. So whoever gets such a
//! lock afterwards knows, and nobody confirms what rests on something that was lost.
use crate::base::report;
use crate::base::err::*;
use crate::base::own::own;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};

/// Whether one database has failed, and why.
#[derive(Default)]
pub struct Own {
    failed: AtomicBool,
    why: OnceLock<String>,
    /// One more than the offset in the log at which a file could not be read. A signal handler sets it, which can do no more.
    unread: AtomicU64,
    /// Says that the log cannot be read at an offset. The log sets it, which knows its files.
    unreadable: OnceLock<fn(u64) -> String>,
    told: AtomicBool,
    /// Wakes the commands that wait for news.
    wake: OnceLock<Box<dyn Fn() + Send + Sync>>,
    /// The database failed when this process had it open before, see log::settle.
    again: AtomicBool,
}
impl Own {
    /// The log can't be read at this offset, and the thread that found out can't leave what it is doing.
    pub fn unread(&self, off: u64) {
        _ = self.unread.compare_exchange(0, off + 1, SeqCst, Relaxed);
        self.failed.store(true, SeqCst);
    }
    pub fn failed(&self) -> bool {
        cfg!(feature = "embed") && self.failed.load(SeqCst)
    }
}
/// What unwinds a thread whose database has failed. It is no bug, so no panic is reported.
struct Failed;

/// Has the running command's database failed? Never on a server, which is gone by then.
#[inline]
pub fn failed() -> bool {
    own().fail.failed()
}
/// Refuses to go on with a database that has failed.
#[inline]
pub fn check() -> Res<()> {
    if failed() { Err(error()) } else { Ok(()) }
}
#[cold]
pub fn error() -> Err {
    Err { code: FILE_STREAM_FAILED, msg: said(), extra: vec![] }
}
fn said() -> String {
    format!("the database has failed and has to be closed and opened again, which shows what of the latest changes is saved: {}", why())
}
fn why() -> String {
    let f = &own().fail;
    match (f.why.get(), f.unread.load(SeqCst)) {
        (Some(w), _) => w.clone(),
        (_, 0) => "it is not known why".into(),
        (_, at) => f.unreadable.get().map_or_else(|| format!("the log cannot be read at byte {}", at - 1), |say| say(at - 1)),
    }
}
/// Ends the process if it is a server. In an application, the database counts as failed from here on.
pub fn mark(why: std::fmt::Arguments) {
    if !cfg!(feature = "embed") || !report::is_inside() {
        eprintln!("fatal: {why}");
        std::process::abort();
    }
    let f = &own().fail;
    if !failed() {
        _ = f.why.set(why.to_string());
    }
    f.failed.store(true, SeqCst);
    tell();
}
/// Says once that the database has failed, and wakes who waits.
pub fn tell() {
    let f = &own().fail;
    if !f.told.swap(true, SeqCst) {
        eprintln!("fatal: {}", why());
    }
    f.wake.get().iter().for_each(|w| w());
}
/// The same as mark(), and the thread leaves what it was doing. It returns only when that is under way already.
pub fn leave(why: std::fmt::Arguments) {
    mark(why);
    unwind();
}
/// For places from which there is no way on.
pub fn stop(why: std::fmt::Arguments) -> ! {
    leave(why);
    std::process::abort() // a destructor came here while its thread was unwinding
}
fn unwind() {
    if !std::thread::panicking() {
        std::panic::resume_unwind(Box::new(Failed));
    }
}
/// Leaves if the database has failed. True: it has, but the thread is unwinding already, so the caller has to return.
#[inline]
pub fn over() -> bool {
    if failed() {
        unwind();
        return true;
    }
    false
}
/// Runs f and tells of a database that failed meanwhile. Any other panic goes on.
#[cfg(feature = "embed")]
pub fn caught<T>(f: impl FnOnce() -> T) -> Res<T> {
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
    match r {
        _ if failed() => {
            tell(); // a file that could not be read has been noted only
            Err(error())
        }
        Ok(r) => Ok(r),
        Err(p) => std::panic::resume_unwind(p),
    }
}
/// What is to be done when the running command's database fails.
#[cfg(feature = "embed")]
pub fn on_failure(f: impl Fn() + Send + Sync + 'static) {
    _ = own().fail.wake.set(Box::new(f));
}
/// Opens it with the care that a failure before calls for.
#[cfg(feature = "embed")]
pub fn set_again() {
    own().fail.again.store(true, Relaxed);
}
pub fn again() -> bool {
    cfg!(feature = "embed") && own().fail.again.load(Relaxed)
}
impl From<Err> for io::Error {
    fn from(e: Err) -> io::Error {
        io::Error::other(e.msg)
    }
}

// ---- files that cannot be read ----
//
// The files are read through a memory map, so the kernel has only a signal to say that it cannot get a page. In an application
// the handler marks the database as failed and puts a page of zeros there, with which the command comes to an end somehow. What it
// has made of them goes nowhere: replies are replaced by the error, and the log takes nothing more.

#[cfg(feature = "embed")]
pub use bus::{forked, unwatch, watch};
#[cfg(feature = "embed")]
mod bus {
    use crate::base::own::{Own, own};
    use std::cell::UnsafeCell;
    use std::ptr::null_mut;
    use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::*};
    use std::sync::{Mutex, Once};

    /// Address space of one log. These are never freed, only used again, because the handler may look at them at any time.
    struct Watched {
        base: AtomicUsize, // 0: none
        size: AtomicUsize,
        own: AtomicPtr<Own>,
        next: *const Watched,
    }
    static ALL: AtomicPtr<Watched> = AtomicPtr::new(null_mut());
    static CHANGING: Mutex<()> = Mutex::new(());
    /// See fork::renew. What it guards is changed in single steps.
    pub fn forked() {
        crate::base::fork::renew(&CHANGING, ());
    }
    static PAGE: AtomicUsize = AtomicUsize::new(4096);
    /// Who handled the signal before.
    struct Before(UnsafeCell<std::mem::MaybeUninit<libc::sigaction>>);
    // SAFETY: written once, before the handler that reads it is there.
    unsafe impl Sync for Before {}
    static BEFORE: Before = Before(UnsafeCell::new(std::mem::MaybeUninit::uninit()));

    fn each() -> impl Iterator<Item = &'static Watched> {
        let mut p = ALL.load(Acquire).cast_const();
        // SAFETY: null, or one that lives forever.
        std::iter::from_fn(move || unsafe { p.as_ref() }.inspect(|w| p = w.next))
    }
    /// A file that cannot be read in this address space makes the running command's database fail. `unreadable` says it for an offset.
    pub fn watch(base: *const u8, size: usize, unreadable: fn(u64) -> String) {
        _ = own().fail.unreadable.set(unreadable);
        static ONCE: Once = Once::new();
        ONCE.call_once(install);
        let _one = CHANGING.lock().unwrap_or_else(|e| e.into_inner());
        let w = each().find(|w| w.base.load(Relaxed) == 0).unwrap_or_else(|| {
            let w = Box::leak(Box::new(Watched { base: AtomicUsize::new(0), size: AtomicUsize::new(0), own: AtomicPtr::new(null_mut()), next: ALL.load(Relaxed) }));
            ALL.store(w, Release);
            w
        });
        w.own.store(std::ptr::from_ref(own()).cast_mut(), Relaxed);
        w.size.store(size, Relaxed);
        w.base.store(base as usize, Release);
    }
    /// Call before the address space is given back.
    pub fn unwatch(base: *const u8) {
        each().filter(|w| w.base.load(Relaxed) == base as usize).for_each(|w| w.base.store(0, Release));
    }
    fn install() {
        // SAFETY: plain calls. The old handler is read before the new one is in place.
        unsafe {
            PAGE.store(libc::sysconf(libc::_SC_PAGESIZE).max(4096) as usize, Relaxed);
            let before = (*BEFORE.0.get()).as_mut_ptr();
            if libc::sigaction(libc::SIGBUS, std::ptr::null(), before) != 0 {
                return;
            }
            let mut a: libc::sigaction = std::mem::zeroed();
            a.sa_sigaction = met as extern "C" fn(i32, *mut libc::siginfo_t, *mut libc::c_void) as usize;
            a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut a.sa_mask);
            libc::sigaction(libc::SIGBUS, &a, null_mut());
        }
    }
    extern "C" fn met(sig: i32, info: *mut libc::siginfo_t, context: *mut libc::c_void) {
        // SAFETY: the kernel's arguments. Nothing here but system calls and atomics, so any thread can be interrupted anywhere.
        unsafe {
            // (a positive code: the kernel says so, and not another process)
            let at = if (*info).si_code > 0 { (*info).si_addr() as usize } else { 0 };
            for w in each() {
                let (base, size) = (w.base.load(Acquire), w.size.load(Relaxed));
                if base == 0 || at < base || at - base >= size {
                    continue;
                }
                let f = &(*w.own.load(Relaxed)).fail;
                _ = f.unread.compare_exchange(0, (at - base) as u64 + 1, SeqCst, Relaxed);
                f.failed.store(true, SeqCst);
                let errno = *crate::base::sys::errno();
                let page = PAGE.load(Relaxed);
                let p = libc::mmap((at / page * page) as *mut _, page, libc::PROT_READ, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_FIXED, -1, 0);
                *crate::base::sys::errno() = errno;
                if p != libc::MAP_FAILED {
                    return;
                }
            }
            // not ours: the application's handler, or the end that the signal has without one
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
}

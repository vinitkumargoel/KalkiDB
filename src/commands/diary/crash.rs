//! The last lines of a process that a signal ends: which one, where, and what the thread was doing.
//!
//! These are written by the handler itself, which may take no memory and no lock. So everything here is numbers and one buffer. The functions stand there as places in the program, which `addr2line -e kalkidb <place>` turns into names.
use super::{NOTHING, RUNNING, Running, id};
use crate::types::bson::{STR, get, iter};
use std::fs::File;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering::*};

/// The file to write to, as the system knows it.
static TO: AtomicIsize = AtomicIsize::new(-1);
/// Where the program begins in memory.
static BASE: AtomicUsize = AtomicUsize::new(0);
/// Frames of the stack that are told.
const FRAMES: usize = 64;

pub fn to(f: &File) {
    TO.store(crate::base::sys::raw(f), SeqCst);
}
pub fn watch() {
    BASE.store(crate::base::sys::program_base(), Relaxed);
    #[cfg(unix)]
    signals::watch();
    #[cfg(windows)]
    crate::base::sys::on_crash(|code, addr, at| {
        if !mine() {
            return;
        }
        first(code as i64, "exception", addr, at);
        let mut all = [0; FRAMES];
        let n = crate::base::sys::places(&mut all);
        stack(&all[..n]);
    });
}

/// Meets with the misfortune that the command crashOnPurpose names, for tests/programs/logs.py. Only debug builds have it.
#[cfg(debug_assertions)]
pub fn on_purpose(body: &[u8]) {
    #[allow(unconditional_recursion)]
    fn deep(n: u64) -> u64 {
        std::hint::black_box(deep(std::hint::black_box(n + 1)) + 1)
    }
    match crate::types::bson::opt_str(body, "crashOnPurpose") {
        Some("panic") => panic!("on purpose, with \"a secret\""),
        // SAFETY: none, that is the purpose.
        Some("fault") => unsafe { _ = std::ptr::with_exposed_provenance::<u8>(4096).read_volatile() },
        Some("deep") => _ = deep(0),
        Some("abort") => std::process::abort(),
        Some("fatal") => crate::base::fail::mark(format_args!("on purpose")),
        _ => {}
    }
}
struct Line {
    b: &'static mut [u8; 2048],
    n: usize,
}
impl Line {
    fn new(id: i64, msg: &str) -> Line {
        // Not on the stack: a handler may have 8 KB of it, of which the registers of new processors take half
        static mut B: [u8; 2048] = [0; 2048];
        // SAFETY: only the thread that `mine` let through comes here, and the line before this one is written.
        let mut l = Line { b: unsafe { &mut *(&raw mut B) }, n: 0 };
        l.put("{\"t\":{\"$date\":\"");
        let ms = crate::base::sys::wall_ms();
        let (y, m, d) = crate::base::clock::civil(ms.div_euclid(86_400_000));
        let t = ms.rem_euclid(86_400_000);
        for (n, wide, end) in [(y, 4, "-"), (m, 2, "-"), (d, 2, "T"), (t / 3_600_000, 2, ":"), (t / 60_000 % 60, 2, ":"), (t / 1000 % 60, 2, "."), (t % 1000, 3, "+00:00\"},\"s\":\"F\",\"c\":\"CONTROL\",\"id\":")] {
            l.number(n as u64, 10, wide);
            l.put(end);
        }
        l.number(id as u64, 10, 1);
        l.put(",\"ctx\":\"crash\",\"msg\":\"");
        l.put(msg);
        l.put("\",\"attr\":{");
        l
    }
    fn put(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
    fn bytes(&mut self, s: &[u8]) {
        let n = s.len().min(self.b.len() - 4 - self.n);
        self.b[self.n..self.n + n].copy_from_slice(&s[..n]);
        self.n += n;
    }
    /// Text from elsewhere. What would need more than a byte is left out.
    fn text(&mut self, s: &[u8]) {
        s.iter().take(200).for_each(|c| self.bytes(&[if (b' '..127).contains(c) && !matches!(c, b'"' | b'\\') { *c } else { b'?' }]));
    }
    fn number(&mut self, mut n: u64, base: u64, wide: usize) {
        let mut b = [b'0'; 20];
        let mut i = b.len();
        while n > 0 {
            i -= 1;
            b[i] = b"0123456789abcdef"[(n % base) as usize];
            n /= base;
        }
        self.bytes(&b[i.min(b.len() - wide)..]);
    }
    fn write(&mut self) {
        // (there is always room for this)
        self.b[self.n..self.n + 3].copy_from_slice(b"}}\n");
        let to = TO.load(SeqCst);
        if to != -1 {
            crate::base::sys::write_raw(to, &self.b[..self.n + 3]);
        }
    }
}
/// Is this the first thread that crashes? What another one has begun to write has a moment to get done, as the process ends after this.
fn mine() -> bool {
    static BEGUN: AtomicUsize = AtomicUsize::new(0);
    // (something of its own that each thread has, at an address that is not 0)
    let me = RUNNING.try_with(|r| std::ptr::from_ref(r).addr()).unwrap_or(1);
    match BEGUN.compare_exchange(0, me, SeqCst, SeqCst) {
        Ok(_) => return true,
        Err(first) if first == me => {} // the same crash, seen again
        Err(_) => std::thread::sleep(std::time::Duration::from_millis(200)),
    }
    false
}
/// What happened, at which address, at which place in the program.
fn first(code: i64, name: &str, addr: usize, at: usize) {
    let mut l = Line::new(id::SIGNAL, "The server crashed");
    l.put("\"signal\":\"");
    l.put(name);
    l.put("\",\"number\":");
    l.number(code as u64, 10, 1);
    l.put(",\"address\":\"0x");
    l.number(addr as u64, 16, 1);
    if at > 0 {
        l.put("\",\"place\":\"0x");
        l.number(at.wrapping_sub(BASE.load(Relaxed)) as u64, 16, 1);
    }
    l.put("\"");
    if let Some((slot, at)) = crate::storage::log::place_of(addr) {
        l.put(",\"dataFile\":");
        l.number(slot as u64, 10, 1);
        l.put(",\"byte\":");
        l.number(at as u64, 10, 1);
    }
    let r: Running = RUNNING.try_with(|r| r.get()).unwrap_or(NOTHING);
    if !r.at.is_null() {
        // SAFETY: the thread is in the middle of the command, so its message is still there.
        let body = unsafe { std::slice::from_raw_parts(r.at, r.len) };
        if let Some(e) = iter(body).next() {
            l.put(",\"command\":\"");
            l.text(e.key);
            l.put("\",\"ns\":\"");
            l.text(get(body, b"$db").filter(|d| d.t == STR).map_or(b"", |d| d.str_bytes()));
            if e.t == STR {
                l.put(".");
                l.text(e.str_bytes());
            }
            l.put("\"");
        }
    }
    l.write();
}
fn stack(all: &[usize]) {
    let mut l = Line::new(id::STACK, "Where it was, the innermost first");
    l.put("\"stack\":[");
    for (i, a) in all.iter().enumerate() {
        l.put(if i == 0 { "\"0x" } else { ",\"0x" });
        l.number(a.wrapping_sub(BASE.load(Relaxed)) as u64, 16, 1);
        l.put("\"");
    }
    l.put("]");
    l.write();
}

#[cfg(unix)]
mod signals {
    use super::*;
    use libc::{SIGABRT, SIGBUS, SIGFPE, SIGILL, SIGSEGV, c_int, c_void, sigaction, siginfo_t};
    use std::cell::UnsafeCell;
    use std::mem::MaybeUninit;

    const ALL: [(c_int, &str); 5] = [(SIGSEGV, "SIGSEGV"), (SIGBUS, "SIGBUS"), (SIGABRT, "SIGABRT"), (SIGILL, "SIGILL"), (SIGFPE, "SIGFPE")];
    /// Who handled each signal before.
    struct Before(UnsafeCell<[MaybeUninit<sigaction>; ALL.len()]>);
    // SAFETY: written once for each signal, before the handler that reads it is there.
    unsafe impl Sync for Before {}
    static BEFORE: Before = Before(UnsafeCell::new([const { MaybeUninit::uninit() }; ALL.len()]));

    pub fn watch() {
        for (i, (sig, _)) in ALL.iter().enumerate() {
            // SAFETY: plain calls. The old handler is read before the new one is in place.
            unsafe {
                if sigaction(*sig, std::ptr::null(), (*BEFORE.0.get())[i].as_mut_ptr()) != 0 {
                    continue;
                }
                let mut a: sigaction = std::mem::zeroed();
                a.sa_sigaction = met as extern "C" fn(c_int, *mut siginfo_t, *mut c_void) as usize;
                // (the other stack is small, and only needed when the usual one may be at its end)
                a.sa_flags = libc::SA_SIGINFO | if *sig == SIGABRT { 0 } else { libc::SA_ONSTACK };
                sigaction(*sig, &a, std::ptr::null_mut());
            }
        }
    }
    unsafe extern "C" {
        fn _Unwind_Backtrace(f: extern "C" fn(*mut c_void, *mut c_void) -> c_int, to: *mut c_void) -> c_int;
        fn _Unwind_GetIP(at: *mut c_void) -> usize;
    }
    struct Trace {
        all: [usize; FRAMES],
        n: usize,
    }
    extern "C" fn frame(at: *mut c_void, to: *mut c_void) -> c_int {
        // SAFETY: called by _Unwind_Backtrace with what it was given.
        let (ip, t) = unsafe { (_Unwind_GetIP(at), &mut *to.cast::<Trace>()) };
        if t.n == FRAMES || ip == 0 {
            return 5; // the end
        }
        t.all[t.n] = ip;
        t.n += 1;
        0
    }
    extern "C" fn met(sig: c_int, info: *mut siginfo_t, _: *mut c_void) {
        let Some(i) = ALL.iter().position(|s| s.0 == sig) else { return };
        // SAFETY: the kernel's arguments, and system calls. From here on the signal goes to whom it went before, also when what
        // follows meets it again: looking through a broken stack may.
        unsafe {
            sigaction(sig, (*BEFORE.0.get())[i].as_ptr(), std::ptr::null_mut());
            let sent = (*info).si_code <= 0; // by a process, abort() too, and not by the kernel
            if mine() {
                first(sig as i64, ALL[i].1, if sent { 0 } else { (*info).si_addr() as usize }, 0);
                let mut t = Trace { all: [0; FRAMES], n: 0 };
                _Unwind_Backtrace(frame, (&raw mut t).cast());
                stack(&t.all[..t.n]);
            }
            if sent {
                // Comes when this returns. What the kernel sent happens again by itself, but this would not: the standard library's
                // handler waits for that, so it is passed over
                libc::signal(sig, libc::SIG_DFL);
                libc::raise(sig);
            }
        }
    }
}

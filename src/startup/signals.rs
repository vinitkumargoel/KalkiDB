//! The signals that end the server in good order, and those of a disk that fails under a mapped file.
#[cfg(windows)]
use crate::base::stop::stop;
use crate::base::sys;
use crate::storage::log;

#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    crate::base::stop::stop();
}
/// A page of a mapped file could not be read. Says which, and lets the signal end the process, as nobody can go on without it.
/// Only what a signal handler may do: no memory, no locks.
#[cfg(unix)]
extern "C" fn on_bad_page(_: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    use std::io::Write;
    let mut buf = [0u8; 256];
    let mut left = &mut buf[..];
    // SAFETY: the kernel hands over a valid siginfo_t.
    let addr = unsafe { (*info).si_addr() } as usize;
    let _ = match log::place_of(addr) {
        Some((slot, at)) => writeln!(left, "fatal: data file {slot:05}.seg can't be read at byte {at}: the disk failed there, or the file was cut short"),
        None => writeln!(left, "fatal: memory at {addr:#x} can't be read"),
    };
    let n = 256 - left.len();
    // SAFETY: plain system calls. The instruction runs again once this returns, and the signal then does what it does by default.
    unsafe {
        libc::write(2, buf.as_ptr().cast(), n);
        libc::signal(libc::SIGBUS, libc::SIG_DFL);
    }
}
/// Has the signals end the server in good order, and says how many files it may have open.
#[cfg(unix)]
pub fn handlers() -> u64 {
    // SAFETY: simple process settings; the handlers do only what they may.
    unsafe {
        for s in [libc::SIGTERM, libc::SIGINT] {
            libc::signal(s, on_signal as *const () as libc::sighandler_t);
        }
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = on_bad_page as *const () as libc::sighandler_t;
        a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        libc::sigaction(libc::SIGBUS, &a, std::ptr::null_mut());
    }
    sys::no_dumps();
    sys::raise_files()
}
#[cfg(windows)]
pub fn handlers() -> u64 {
    sys::on_stop(stop);
    sys::on_bad_page(|addr| match log::place_of(addr) {
        Some((slot, at)) => eprintln!("fatal: data file {slot:05}.seg can't be read at byte {at}: the disk failed there"),
        None => eprintln!("fatal: memory at {addr:#x} can't be read"),
    });
    sys::most_files()
}

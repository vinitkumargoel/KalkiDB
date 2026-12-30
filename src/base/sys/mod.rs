//! What the operating system does for the database: its calls stand here and nowhere else, except for the handlers of signals, which
//! stay beside what they guard (fail.rs, log/signal.rs, startup/signals.rs, diary/crash.rs). fault.rs has what the first two share.
//!
//! There is a file for each system, with the same functions. unix.rs has those that Linux and macOS share.
#[cfg(unix)]
pub mod fault;
#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
/// Can a page of a file that is shown become our own copy, and go back to showing the file?
#[cfg(target_os = "linux")]
pub const OWN_PAGES: bool = true;
#[cfg(not(target_os = "linux"))]
mod pages {
    //! macOS doesn't give such pages back, and its pages are of another size. Windows does neither.
    use std::{fs::File, io};
    pub const OWN_PAGES: bool = false;
    pub unsafe fn map_own(_: *mut u8, _: usize, _: &File, _: u64) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub unsafe fn map_own_with(_: *mut u8, _: usize, _: &File, _: u64, _: impl FnOnce(*mut u8)) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub unsafe fn disown(_: *mut u8, _: usize) {}
}
#[cfg(not(target_os = "linux"))]
pub use pages::*;
/// The terminal of `kalkidb shell`
#[cfg(not(feature = "embed"))]
pub mod terminal;
/// How much a thread for long commands gives way to the others, as nice(1) counts it: see patient().
pub const NICE: i32 = 5;
#[cfg(windows)]
/// What the system maps and reads at a time.
pub const PAGE: usize = 4096;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
compile_error!("KalkiDB needs Linux, macOS or Windows. On other systems it runs in a container: see docs/docker.md");

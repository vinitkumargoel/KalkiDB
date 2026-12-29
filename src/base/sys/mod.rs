//! What the operating system does for the database: its calls stand here and nowhere else, except for the handlers of signals, which
//! stay beside what they guard (fail.rs, log/signal.rs, main.rs), and fork (embed.rs).
//!
//! There is a file for each system, with the same functions. unix.rs has those that Linux and macOS share.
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
/// How much a thread of the pool, or one that works beside it, gives way to the others, see patient(), as nice(1) counts it.
pub const NICE: i32 = 5;
/// The terminal of `kalkidb shell`
#[cfg(not(feature = "embed"))]
pub mod terminal;
#[cfg(windows)]
/// What the system maps and reads at a time.
pub const PAGE: usize = 4096;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
compile_error!("KalkiDB needs Linux, macOS or Windows. On other systems it runs in a container: see docs/docker.md");

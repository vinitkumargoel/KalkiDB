//! What the operating system does for the database: its calls stand here and nowhere else, except for the handlers of signals, which
//! stay beside what they guard (fail.rs, log/packed.rs, main.rs), and fork (embed.rs).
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
#[cfg(not(target_os = "linux"))]
compile_error!("KalkiDB needs Linux. On other systems it runs in a container: see docs/docker.md");

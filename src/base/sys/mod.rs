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

/// See linux.rs. Elsewhere the space goes when the file is closed.
#[cfg(not(target_os = "linux"))]
pub fn let_go_slowly(_: std::fs::File) {}

/// The names of the programs that run on this machine, or in this container, as far as the system tells. On Linux they are cut after 15 bytes.
/// None: it doesn't show those of other users, or nothing at all.
pub fn programs() -> Option<Vec<String>> {
    if cfg!(target_os = "linux") {
        // (where /proc hides what others run, it hides the first program of all, which is root's nearly everywhere)
        if std::fs::read_to_string("/proc/1/stat").is_err() {
            return None;
        }
        let all = std::fs::read_dir("/proc").ok()?;
        let is = |f: &std::fs::DirEntry| f.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit());
        // (pid (name) state ...; one that has ended and whose parent has not asked for it yet is a Z)
        let name = |s: &String| s.split_once('(')?.1.rsplit_once(") ").filter(|(_, state)| !state.starts_with('Z')).map(|(name, _)| name.to_string());
        return Some(all.flatten().filter(is).filter_map(|f| std::fs::read_to_string(f.path().join("stat")).ok()).filter_map(|s| name(&s)).collect());
    }
    let (list, options) = if cfg!(windows) { ("tasklist", &["/fo", "csv", "/nh"][..]) } else { ("/bin/ps", &["-axco", "comm="][..]) };
    let Ok(said) = std::process::Command::new(list).args(options).stdin(std::process::Stdio::null()).output() else { return None };
    // (Windows puts quotes around each name, and more behind it)
    let all: Vec<String> = String::from_utf8_lossy(&said.stdout).lines().map(|l| l.trim().trim_start_matches('"').split('"').next().unwrap_or("").to_string()).collect();
    // (this one is there at least)
    (!all.is_empty()).then_some(all)
}
/// Makes a directory only this user can look into, and those above it. Their names are on the disk then: what is flushed in them can be found
/// after a power cut.
pub fn private_dirs(p: &std::path::Path) -> std::io::Result<()> {
    let new: Vec<_> = p.ancestors().take_while(|a| !a.as_os_str().is_empty() && !a.exists()).collect();
    make_dirs(p)?;
    new.into_iter().try_for_each(sync_above)
}
/// Has the name of a directory that was just made reach the disk.
pub fn sync_above(p: &std::path::Path) -> std::io::Result<()> {
    use std::io::ErrorKind::*;
    let above = p.parent().filter(|a| !a.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    match sync_dir(above) {
        // it can be somebody else's, or on a file system that can't do that
        Err(e) if matches!(e.kind(), PermissionDenied | InvalidInput | Unsupported) => Ok(()),
        r => r,
    }
}

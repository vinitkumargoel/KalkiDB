//! How the process ends: when it is asked to, and when it cannot go on.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::*};

/// Belongs to the process, as signals do. Only a signal handler sets it, which can do no more; nothing clears it.
static STOP: AtomicBool = AtomicBool::new(false);

/// Asks the process to end in good order. A signal handler may call it.
pub fn stop() {
    STOP.store(true, Relaxed);
}
/// Has the process been asked to stop?
pub fn stopped() -> bool {
    STOP.load(Relaxed)
}
/// What notes the reason before quit() ends the program. The start sets it, once.
static NOTES: OnceLock<fn(&str)> = OnceLock::new();
pub fn on_quit(note: fn(&str)) {
    _ = NOTES.set(note);
}
/// Says why the program can't go on, and ends it.
pub fn quit(m: impl std::fmt::Display) -> ! {
    let m = m.to_string();
    NOTES.get().inspect(|note| note(&m));
    eprintln!("kalkidb: {m}");
    std::process::exit(1)
}

//! The terminal, for `kalkidb shell`: keys as they are pressed, how wide it is, and Ctrl-C.
pub use system::*;

#[derive(Clone, Copy, PartialEq)]
pub enum Keys {
    /// One by one and not shown, Ctrl-C among them
    Each,
    /// A line at a time, but not shown
    Hidden,
}

#[cfg(unix)]
mod system {
    use super::Keys;
    use std::sync::{Mutex, OnceLock};

    /// How the terminal was
    static BEFORE: Mutex<Option<libc::termios>> = Mutex::new(None);
    static MET: OnceLock<fn()> = OnceLock::new();

    /// Says how keys come from now on. False if there is no terminal.
    pub fn keys(how: Keys) -> bool {
        // SAFETY: tcgetattr fills the structure in, and its content is used only if it says so.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) != 0 {
                return false;
            }
            BEFORE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(t);
            t.c_lflag &= !libc::ECHO;
            if how == Keys::Each {
                t.c_iflag &= !(libc::BRKINT | libc::ICRNL | libc::INPCK | libc::ISTRIP | libc::IXON);
                t.c_lflag &= !(libc::ICANON | libc::IEXTEN | libc::ISIG);
                (t.c_cc[libc::VMIN], t.c_cc[libc::VTIME]) = (1, 0);
            }
            libc::tcsetattr(0, libc::TCSADRAIN, &t) == 0
        }
    }
    /// Gives the terminal back as it was. False if nothing had changed.
    pub fn restore() -> bool {
        let t = BEFORE.lock().unwrap_or_else(|e| e.into_inner()).take();
        // SAFETY: the settings are those that tcgetattr gave.
        t.is_some_and(|t| unsafe { libc::tcsetattr(0, libc::TCSADRAIN, &t) } == 0)
    }
    /// 0 if nobody knows
    pub fn columns() -> usize {
        // SAFETY: the kernel fills the structure in.
        unsafe {
            let mut w: libc::winsize = std::mem::zeroed();
            if libc::ioctl(1, libc::TIOCGWINSZ, &mut w) == 0 { w.ws_col as usize } else { 0 }
        }
    }
    /// Has the terminal understand colours, if it has to be told.
    pub fn colors() {}
    /// Calls f at Ctrl-C, which then doesn't end the program. It may do no more than a handler of signals.
    pub fn on_interrupt(f: fn()) {
        extern "C" fn met(_: libc::c_int) {
            if let Some(f) = MET.get() {
                f();
            }
        }
        _ = MET.set(f);
        // SAFETY: the handler only calls f, which exists by now and keeps to what it may do.
        unsafe { libc::signal(libc::SIGINT, met as *const () as libc::sighandler_t) };
    }
}

#[cfg(windows)]
mod system {
    use super::Keys;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::Console::*;

    static BEFORE: Mutex<Option<u32>> = Mutex::new(None);
    static MET: OnceLock<fn()> = OnceLock::new();

    pub fn keys(how: Keys) -> bool {
        // SAFETY: the calls check the handle and fill in a number.
        unsafe {
            let (h, mut mode) = (GetStdHandle(STD_INPUT_HANDLE), 0);
            if GetConsoleMode(h, &mut mode) == 0 {
                return false;
            }
            BEFORE.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert(mode);
            mode &= !ENABLE_ECHO_INPUT;
            if how == Keys::Each {
                // arrows and the like then come as they do from other terminals
                mode = mode & !(ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT) | ENABLE_VIRTUAL_TERMINAL_INPUT;
            }
            SetConsoleMode(h, mode) != 0
        }
    }
    pub fn restore() -> bool {
        let mode = BEFORE.lock().unwrap_or_else(|e| e.into_inner()).take();
        // SAFETY: the call checks the handle.
        mode.is_some_and(|m| unsafe { SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), m) } != 0)
    }
    pub fn columns() -> usize {
        // SAFETY: the system fills the structure in.
        unsafe {
            let mut i: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
            if GetConsoleScreenBufferInfo(GetStdHandle(STD_OUTPUT_HANDLE), &mut i) != 0 { (i.srWindow.Right - i.srWindow.Left + 1).max(0) as usize } else { 0 }
        }
    }
    pub fn colors() {
        // SAFETY: the calls check the handle and fill in a number.
        unsafe {
            let (h, mut mode) = (GetStdHandle(STD_OUTPUT_HANDLE), 0);
            if GetConsoleMode(h, &mut mode) != 0 {
                SetConsoleMode(h, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
    pub fn on_interrupt(f: fn()) {
        unsafe extern "system" fn met(what: u32) -> i32 {
            if what != CTRL_C_EVENT {
                return 0;
            }
            MET.get().inspect(|f| f());
            1
        }
        _ = MET.set(f);
        // SAFETY: the handler runs in a thread of its own, so it may do anything.
        unsafe { SetConsoleCtrlHandler(Some(met), 1) };
    }
}

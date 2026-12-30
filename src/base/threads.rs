//! What all threads of the database have in common.
use crate::base::sys;
use std::cell::Cell;

/// Room for the calls of a thread that runs commands: regular expressions and nested documents recurse.
pub const STACK: usize = 16 << 20;
/// How much of it is kept free by what asks [deep]: enough for whatever runs between two such questions.
const RESERVE: usize = 5 << 20;
thread_local! {
    /// Where the reserve of the stack in use begins, or 0 while nobody has asked.
    static LOW: Cell<usize> = const { Cell::new(0) };
}
fn low(bottom: usize, size: usize) -> usize {
    bottom + RESERVE.min(size / 2)
}
/// Have the calls of this thread come so deep that no more of them may be made? A stack that runs over ends the process, with
/// everybody's connections. So what recurses as deeply as a client likes has to ask this: a count of its own is not enough where
/// a script can come in between and start another one.
#[inline]
pub fn deep() -> bool {
    let here = 0u8;
    let at = std::hint::black_box(&raw const here) as usize;
    let mut from = LOW.get();
    if from == 0 {
        let (bottom, size) = sys::stack();
        from = low(bottom, size);
        LOW.set(from);
    }
    at < from
}
/// Says that f runs on another stack than the thread's own.
#[cfg(feature = "embed")]
pub fn elsewhere<T>(bottom: usize, size: usize, f: impl FnOnce() -> T) -> T {
    let was = LOW.replace(low(bottom, size));
    let r = f();
    LOW.set(was);
    r
}
/// Ends the process when a thread it cannot do without ends in a panic. A restart recovers; half a server would not. In an
/// application the database fails.
pub struct Vital(pub &'static str);
impl Drop for Vital {
    fn drop(&mut self) {
        if std::thread::panicking() {
            crate::base::fail::mark(format_args!("the {} thread failed; stopping", self.0));
        }
    }
}

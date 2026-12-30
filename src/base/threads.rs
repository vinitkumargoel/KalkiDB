//! What all threads of the database have in common.

/// Room for the calls of a thread that runs commands: regular expressions and nested documents recurse.
pub const STACK: usize = 16 << 20;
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

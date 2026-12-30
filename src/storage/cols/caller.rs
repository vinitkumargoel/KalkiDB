//! Who wants columns, as far as it matters here.
use crate::base::err::*;
use crate::base::waits;
use crate::storage::log;
use std::sync::atomic::{AtomicBool, Ordering::*};
use super::wish::Wish;

/// What a command has asked of columns so far.
#[derive(Default)]
pub struct Asking {
    /// The collection whose documents have been counted for its columns, see `prepare`.
    pub(super) counted: Option<u32>,
    /// Columns that `prepare` has left to be made.
    pub wish: Option<Wish>,
    /// It was this command that had the columns made.
    pub(super) gave: bool,
}
impl Asking {
    /// For another thread that reads a part of the same documents: they are not to count again.
    pub fn shared(&self) -> Asking {
        Asking { counted: self.counted, ..Asking::default() }
    }
}
/// Whoever wants columns, as far as it matters here: a command, or the thread that makes them.
pub trait Caller {
    /// Has it looked at more than it may, or is it to end? Waits for what is not in memory.
    fn tick(&mut self, looked: i64) -> Res<()>;
    /// Moves work that is too long for a network thread to one of the pool.
    fn heavy(&mut self) -> Res<()>;
    /// Is there no other thread for it?
    fn stays(&self) -> bool;
    /// Does it read a snapshot, of which columns know nothing?
    fn reads_old(&self) -> bool;
    /// How many documents it has read.
    fn docs(&self) -> u64;
    /// Takes note of what was not in memory, for tick().
    fn cold(&mut self) -> &mut log::Want;
    fn asking(&self) -> &Asking;
    fn asking_mut(&mut self) -> &mut Asking;
}
/// The thread that makes columns. No command waits for it, and only the end of the server stops it.
pub(super) struct Alone<'a> {
    pub(super) over: &'a AtomicBool,
    pub(super) cold: log::Want,
    pub(super) asking: Asking,
}
impl Caller for Alone<'_> {
    fn tick(&mut self, _: i64) -> Res<()> {
        if !self.cold.is_empty() {
            let _wait = waits::wait(waits::Why::Read, 0, false);
            log::fetch(&mut self.cold);
        }
        if self.over.load(Relaxed) { err(INTERRUPTED, "operation was interrupted") } else { Ok(()) }
    }
    fn heavy(&mut self) -> Res<()> {
        self.tick(0)
    }
    fn stays(&self) -> bool {
        true
    }
    fn reads_old(&self) -> bool {
        false
    }
    fn docs(&self) -> u64 {
        0
    }
    fn cold(&mut self) -> &mut log::Want {
        &mut self.cold
    }
    fn asking(&self) -> &Asking {
        &self.asking
    }
    fn asking_mut(&mut self) -> &mut Asking {
        &mut self.asking
    }
}

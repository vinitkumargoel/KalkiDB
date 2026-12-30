//! Threads that help one long upload or download: they check, compress and write a piece, or read and unpack one, while the thread of the
//! connection goes on with the next. There are fewer of them than cores, for all connections together. Who gets none does the work itself.
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::thread::{Builder, JoinHandle};

static BUSY: AtomicUsize = AtomicUsize::new(0);

struct Hand;
impl Hand {
    fn free() -> Option<Hand> {
        static ALL: OnceLock<usize> = OnceLock::new();
        let all = *ALL.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()) - 1);
        // (one too many is let go at once)
        let (n, hand) = (BUSY.fetch_add(1, AcqRel), Hand);
        (n < all).then_some(hand)
    }
}
impl Drop for Hand {
    fn drop(&mut self) {
        BUSY.fetch_sub(1, AcqRel);
    }
}
/// Work that a helper does.
pub(super) struct Help<T>(JoinHandle<io::Result<T>>);
impl<T: Send + 'static> Help<T> {
    /// Has it done by a helper. None: there is none free just now, and nothing has begun.
    pub(super) fn ask(work: impl FnOnce() -> io::Result<T> + Send + 'static) -> Option<Help<T>> {
        let hand = Hand::free()?;
        let work = move || {
            let _hand = hand;
            work()
        };
        Builder::new().name("piece".into()).stack_size(512 << 10).spawn(work).ok().map(Help)
    }
    pub(super) fn is_done(&self) -> bool {
        self.0.is_finished()
    }
    /// Waits for it.
    pub(super) fn get(self) -> io::Result<T> {
        self.0.join().unwrap_or_else(|_| Err(io::Error::other("a thread that worked on a file failed")))
    }
}

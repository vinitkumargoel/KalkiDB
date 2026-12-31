//! What commands do with each collection, for top, $collStats and serverStatus.
use crate::base::lock::Mutex;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::*;

/// What a command does with a collection's documents.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Way {
    Reads,
    Writes,
    Other,
}
#[derive(Default)]
pub struct Uses {
    /// Commands that used a collection and the microseconds they took, two numbers for each of the kinds in USES,
    /// and how often they read all of it.
    pub n: [AtomicU64; 2 * USES.len() + 1],
    /// How many took how long: the shortest time of a step, see step(), what they do, and their number.
    pub took: Mutex<Vec<(u64, Way, u64)>>,
}
impl Uses {
    /// Only the thread these belong to may count.
    pub fn add(&self, i: usize, n: u64) {
        self.n[i].store(self.n[i].load(Relaxed) + n, Relaxed);
    }
    /// Counts `n` uses of a kind. When they were timed, with the microseconds and how many the time stands for.
    pub fn count(&self, kind: usize, n: u64, took: Option<(u64, u64)>) {
        self.add(2 * kind, n);
        let Some((micros, weight)) = took else { return };
        self.add(2 * kind + 1, micros * weight);
        let way = match kind {
            7.. => Way::Other,
            k if WRITES.contains(&k) => Way::Writes,
            _ => Way::Reads,
        };
        let (step, mut all) = (step(micros), self.took.lock().unwrap());
        match all.iter_mut().find(|t| t.0 == step && t.1 == way) {
            Some(t) => t.2 += weight,
            None => all.push((step, way, weight)),
        }
    }
}
/// Where the step of a histogram that this many microseconds are in begins: powers of two, and halfway between them from
/// 2048 to 2 seconds.
pub fn step(micros: u64) -> u64 {
    if micros < 2 {
        return 0;
    }
    let low = 1 << micros.ilog2().min(40);
    if (1 << 11..1 << 21).contains(&low) && micros >= low + low / 2 { low + low / 2 } else { low }
}
/// Kinds of use as the command top names them. The commands are those that read documents, those that write them, and
/// others: without a lock, with one for reading and with one for writing.
pub const USES: [&str; 10] = ["queries", "getmore", "insert", "update", "remove", "commands", "commands", "commands", "commands", "commands"];
/// Those of a kind of lock, as top and the latencies of $collStats see them.
pub const READS: [usize; 4] = [0, 1, 5, 8];
pub const WRITES: [usize; 5] = [2, 3, 4, 6, 9];
static COUNTERS: AtomicU64 = AtomicU64::new(0);
/// A number for counters that only one thread at a time adds to.
pub fn new_counter() -> u64 {
    COUNTERS.fetch_add(1, Relaxed)
}
thread_local! {
    /// The number under which this thread counts.
    pub static ME: std::cell::Cell<u64> = std::cell::Cell::new(new_counter());
    /// Where the running command counts for top: the first collection it looked up.
    pub static USED: std::cell::RefCell<Option<Arc<Uses>>> = const { std::cell::RefCell::new(None) };
}

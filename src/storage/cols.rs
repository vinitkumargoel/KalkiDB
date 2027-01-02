//! Columns: the values of single fields, side by side in memory, so that a query which goes through a whole collection need not
//! look at its documents. They are made for the fields that such queries ask for again and again, and hold nothing that the
//! documents don't: they can be dropped at any time, and are made anew after a start.
//!
//! A write only marks its record (`Marks`). The next query looks at the marked documents again before it uses the columns, all
//! under the collection's lock, so what it finds is what the documents say. Where a column can't tell (an array on the way to
//! the field, say), the document is asked.
mod beside;
mod caller;
mod column;
mod dict;
mod filter;
mod group;
mod lists;
mod maker;
mod marks;
mod memory;
mod num;
mod pick;
mod prepare;
mod simd;
mod table;
mod wish;
#[cfg(test)]
mod tests;

pub use caller::{Asking, Caller};
pub use column::hash32;
pub use dict::Order;
pub use filter::Told;
pub use group::{Field, Moments, Table};
pub use beside::{Wide, beside};
pub use lists::in_list;
pub use maker::{Maker, SEEDED, keep};
pub use marks::{Marks, Touched};
#[cfg(not(feature = "embed"))]
pub use memory::limit;
pub use memory::{READS, held, used};
pub use pick::{Pick, first, values};
pub use prepare::{Reads, Vain, blind, fickle, fields, off, parted, prepare};
pub use table::Store;
pub use wish::{Wish, early};

use column::Body;
use crate::language::query::{M, P};
use crate::storage::log::Log;
use crate::storage::store::Data;
use memory::{FULL, seconds};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::*};
use std::time::Duration;

/// Rows whose answers fit in one word.
const WORD: usize = 64;
/// Rows of a zone, for which a column of numbers knows the least and the greatest.
const ZONE: usize = 4096;
/// Words a filter looks at together. A zone has a whole number of these.
const BLOCK: usize = 16;
/// Collections with fewer documents are read as fast without this.
pub const LEAST: usize = if cfg!(feature = "tiny-segments") { 8 } else { 4096 };
/// So many times as many documents as there are have to be read for a field before it gets a column.
const ASKED: usize = if cfg!(feature = "tiny-segments") { 1 } else { 2 };
/// Documents to read under one lock while a column is made.
const STEP: usize = if cfg!(feature = "tiny-segments") { 16 } else { 2048 };
/// Rows that a query goes through under one lock at most, and at first.
pub const REGION: usize = if cfg!(feature = "tiny-segments") { 128 } else { 1 << 18 };
pub const PART: usize = if cfg!(feature = "tiny-segments") { 64 } else { 1 << 15 };
/// So long a writer may have to wait.
pub const BRIEF: Duration = Duration::from_millis(4);
/// Collections with more rows are for the pool's threads.
pub const QUICK: usize = 1 << 14;
/// Changed documents that a query looks at again while it has the lock.
const BEHIND: usize = 2 * STEP;
/// Documents of a region that a query looks at under one lock where the columns can't tell. With more it does without columns.
const UNSURE: usize = if cfg!(feature = "tiny-segments") { 48 } else { 2048 };
/// Different numbers from which on they are kept as such, and different values of any kind that are kept at all.
const FEW: usize = if cfg!(feature = "tiny-segments") { 24 } else { 4096 };
const MOST: usize = if cfg!(feature = "tiny-segments") { 60 } else { 60_000 };
/// Bytes of the different values of a column, and of one of them.
const ROOM: usize = 8 << 20;
const LONG: usize = 1 << 10;
/// Fields of a collection that are remembered for how often they were asked for.
const KNOWN: usize = 64;
/// Seconds that a column is kept without being used: as a rule, and when there is no room for others.
const IDLE: u64 = 900;
const IDLE_FULL: u64 = 30;

/// The columns of a collection.
#[derive(Default)]
pub struct Columns {
    store: RwLock<Store>,
    /// Held by who makes columns. Others go on without meanwhile.
    making: Mutex<()>,
    news: Arc<News>,
    pub vain: Vain,
}
/// What queries and the thread that makes columns tell each other without a lock.
#[derive(Default)]
struct News {
    /// How often that thread was done with some.
    turns: AtomicU64,
    /// How many queries wait for the lock. Whoever makes columns takes it again and again, and has to let them have it in between.
    queue: AtomicU32,
    /// So many nanoseconds of work are left for the thread, which has found that it shares a processor with others. 0: it has one for itself.
    left: AtomicU64,
    /// How many queries do nothing until it is done.
    wanted: AtomicU32,
}
impl News {
    /// Until nobody waits for the columns any more, though not for long. No lock may be held.
    fn give_way(&self) {
        for _ in 0..50 {
            if self.queue.load(Relaxed) == 0 {
                break;
            }
            std::thread::sleep(Duration::from_micros(20));
        }
    }
}
impl Columns {
    fn read(&self) -> Option<RwLockReadGuard<'_, Store>> {
        if let Ok(s) = self.store.try_read() {
            return Some(s);
        }
        self.news.queue.fetch_add(1, Relaxed);
        let s = self.store.read().ok();
        self.news.queue.fetch_sub(1, Relaxed);
        s
    }
    fn write(&self) -> Option<RwLockWriteGuard<'_, Store>> {
        self.news.queue.fetch_add(1, Relaxed);
        let s = self.store.write().ok();
        self.news.queue.fetch_sub(1, Relaxed);
        s
    }
    /// Forgets columns that nobody has asked for lately.
    pub fn rest(&self) {
        if self.read().is_some_and(|s| s.held == 0) {
            return;
        }
        // memory runs out, or the indexes want it
        let (used, most) = held();
        let idle = if used > most + most / 8 {
            0
        } else if seconds() < FULL.load(Relaxed) + 60 && FULL.load(Relaxed) > 0 {
            IDLE_FULL
        } else {
            IDLE
        };
        let Some(mut s) = self.write() else { return };
        s.cols.retain(|c| c.used.load(Relaxed) + idle > seconds());
        if s.cols.is_empty() {
            s.clear();
        }
        s.tally();
    }
    /// The columns as of the data that is locked. None: too much has changed.
    pub fn view(&self, d: &Data, log: &Log, paths: &[&str]) -> Option<RwLockReadGuard<'_, Store>> {
        for tries in 0..3 {
            let s = self.read()?;
            if s.fresh(d, paths) {
                READS.fetch_add(1, Relaxed);
                return Some(s);
            }
            if s.rows == 0 || tries == 2 {
                return None;
            }
            drop(s);
            let mut s = self.write()?;
            if s.lost(d) || !s.fresh(d, paths) && !s.follow(d, log, paths, BEHIND) {
                return None;
            }
        }
        None
    }
}
impl Columns {
    /// Can they say at once what a filter finds, and which values the first few of these fields have there? Not where they would first
    /// have to be made or to catch up, nor where a condition is asked for each number by itself, which takes about as long as an index.
    pub fn at_hand(&self, d: &Data, m: &M, paths: &[String], values: usize) -> bool {
        fn swift(s: &Store, m: &M) -> bool {
            match m {
                M::True => true,
                M::And(v) | M::Or(v) => v.iter().all(|m| swift(s, m)),
                M::Not(m) => swift(s, m),
                M::Path(p, x) => s.ready(&p.s).is_some_and(|i| match s.cols[i].body {
                    Body::Dict(_) => true,
                    Body::Num(_) => matches!(x, P::Cmp(..) | P::Exists),
                    Body::Hash(_) => false,
                }),
                _ => false,
            }
        }
        let Some(s) = self.read() else { return false };
        let names: Vec<&str> = paths.iter().map(|p| &p[..]).collect();
        s.rows > 0 && !s.lost(d) && s.behind(d, &names) <= BEHIND && names.iter().all(|p| s.ready(p).is_some()) && names[..values].iter().all(|p| s.field(p).is_some()) && swift(&s, m)
    }
}

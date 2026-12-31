//! What belongs to one open database, for code that reaches it from everywhere. A server has only one, and its threads need do
//! nothing; an application can have several open, and says on each thread which one it works for.
//!
//! What higher modules keep here is theirs alone: each declares a [Part], and nothing in here knows what is in it.
use crate::base::fail;
use crate::base::lock::Mutex;
use std::any::Any;
use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{LazyLock, OnceLock};

/// How many parts there can be.
const MOST: usize = 8;
#[derive(Default)]
pub struct Own {
    pub fail: fail::Own,
    /// The collections that $out is filling now.
    pub filling: Mutex<Vec<String>>,
    /// It was opened as one of a member of a replica set.
    pub in_a_set: AtomicBool,
    parts: [OnceLock<Box<dyn Any + Send + Sync>>; MOST],
}
static ONLY: LazyLock<Own> = LazyLock::new(Own::default);

thread_local! {
    /// Handing it through instead would take it to every place that can meet a file that fails.
    static HERE: Cell<Option<&'static Own>> = const { Cell::new(None) };
}
/// What the running command's database has.
#[inline]
pub fn own() -> &'static Own {
    HERE.get().unwrap_or_else(|| &ONLY)
}
/// Was this database opened as one of a member of a replica set?
pub fn in_a_set() -> bool {
    own().in_a_set.load(Relaxed)
}
/// From here on this thread works for that database.
#[inline]
pub fn enter(o: &'static Own) {
    HERE.set(Some(o));
}

/// What a module keeps for each database: a `static` of the module, which stands for a place in each [Own]. It begins with the default.
pub struct Part<T> {
    /// The number of its place, given at the first use.
    at: OnceLock<usize>,
    what: PhantomData<fn() -> T>,
}
impl<T: Default + Send + Sync + 'static> Part<T> {
    #[allow(clippy::new_without_default)]
    pub const fn new() -> Part<T> {
        Part { at: OnceLock::new(), what: PhantomData }
    }
    /// That of the running command's database.
    #[inline]
    pub fn here(&self) -> &'static T {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let at = *self.at.get_or_init(|| NEXT.fetch_add(1, Relaxed));
        own().parts[at].get_or_init(|| Box::new(T::default())).downcast_ref().expect("a place has one owner")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn each_database_has_its_own_parts() {
        static A: Part<AtomicUsize> = Part::new();
        static B: Part<AtomicBool> = Part::new();
        let [one, two]: [&'static Own; 2] = std::array::from_fn(|_| &*Box::leak(Box::default()));
        std::thread::spawn(move || {
            enter(one);
            A.here().store(1, Relaxed);
            B.here().store(true, Relaxed);
            enter(two);
            assert!(A.here().load(Relaxed) == 0 && !B.here().load(Relaxed));
            enter(one);
            assert!(A.here().load(Relaxed) == 1 && B.here().load(Relaxed));
        })
        .join()
        .unwrap();
    }
}

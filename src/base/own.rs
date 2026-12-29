//! What belongs to one open database, for code that reaches it from everywhere. A server has only one, and its threads need do
//! nothing; an application can have several open, and says on each thread which one it works for.
use crate::base::lock::Mutex;
use crate::{base::fail, storage::gate, commands::seen, commands::state};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::LazyLock;

#[derive(Default)]
pub struct Own {
    pub fail: fail::Own,
    pub state: state::Own,
    pub gate: gate::Own,
    pub seen: seen::Own,
    /// The collections that $out is filling now.
    pub filling: Mutex<Vec<String>>,
    /// It was opened as one of a member of a replica set.
    pub in_a_set: AtomicBool,
}
static ONLY: LazyLock<Own> = LazyLock::new(Own::default);

thread_local! {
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

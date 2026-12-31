//! What administrators have a say in: which indexes a query may use, and whether users may write. They set it with commands, which are
//! a higher layer, so the engine only says here what it asks of them.
use crate::engine::exec::query::Query;
use crate::engine::exec::run::Run;
use crate::storage::store::Coll;
use crate::types::bson::V;
use std::sync::{Arc, OnceLock};

/// Indexes, by their names or keys.
pub type Listed = Arc<Vec<V<'static>>>;

pub trait Rules: Sync {
    /// The indexes that an index filter leaves to a query.
    fn filtered(&self, c: &Coll, q: &Query) -> Option<Listed>;
    /// The mark of a query that several indexes could serve, if it is the first of its kind.
    fn first_of_kind(&self, c: &Coll, q: &Query) -> Option<u64>;
    /// Are the writes of users to this collection blocked at the moment?
    fn blocked(&self, ns: &str) -> bool;
}
/// Query settings that hold for a command.
pub trait Settings: Send + Sync {
    /// The indexes they allow for a collection.
    fn indexes(&self, ns: &str) -> Option<Listed>;
    /// As explain shows them.
    fn doc(&self) -> Vec<u8>;
}
/// Set once, when the first server is made. It is one for all databases of a process, because it holds nothing: each answer is about the
/// database that the thread works for.
static RULES: OnceLock<&'static dyn Rules> = OnceLock::new();

pub fn set_rules(r: &'static dyn Rules) {
    _ = RULES.set(r);
}
/// None: there is no server yet, and so nobody who could have set anything.
pub(super) fn rules() -> Option<&'static dyn Rules> {
    RULES.get().copied()
}

/// The only indexes that a query may use.
pub(super) struct Allowed {
    pub(super) indexes: Listed,
    /// If none of these will do, it may use all of them.
    pub(super) or_any: bool,
}
/// None: it may use any.
pub(super) fn allowed(c: &Coll, q: &Query, run: &mut Run) -> Option<Allowed> {
    if let Some(indexes) = run.settings.as_ref().and_then(|s| s.indexes(&c.ns)) {
        return Some(Allowed { indexes, or_any: true });
    }
    let indexes = rules()?.filtered(c, q)?;
    run.planned.filtered = true;
    Some(Allowed { indexes, or_any: false })
}

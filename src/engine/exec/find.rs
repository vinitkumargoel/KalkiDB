//! Finding the collection of a command, and small questions about filters.
use crate::base::err::*;
use crate::base::work;
use crate::engine::exec::run::Run;
use crate::language::query::M;
use crate::storage::mvcc::View;
use crate::storage::store::{Coll, Db};
use crate::types::bson::*;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;

/// Finds a collection for a command, which in a transaction may be one that others do not see yet.
pub fn find_coll(db: &Db, run: &Run, ns: &str) -> Res<Option<Arc<Coll>>> {
    match &run.view {
        None => db.coll(ns),
        Some(_) => find_any(db, run, ns)?.map(|c| db.no_view(c)).transpose(),
    }
}
/// The same, but it may be a view.
pub fn find_any(db: &Db, run: &Run, ns: &str) -> Res<Option<Arc<Coll>>> {
    match &run.view {
        None => db.any(ns),
        Some(View { txn: Some(t), snap, .. }) => t.coll(db, ns, snap.ts),
        Some(v) => db.coll_at(ns, v.snap.ts),
    }
}
pub fn matches(m: &M, doc: &[u8]) -> Res<bool> {
    if m.has_expr() {
        return m.check(doc);
    }
    let hit = m.matches(doc);
    work::check().map(|_| hit)
}
/// Refuses a collection that was dropped or renamed after it was looked up. Call with its lock held.
pub fn check_live(c: &Coll) -> Res<()> {
    if c.drop.load(Acquire) { err(MOVED, "the collection was dropped") } else { Ok(()) }
}
/// The one _id a filter asks for.
pub fn single_id(m: &M) -> Option<El<'_>> {
    use crate::language::query::{Cmp, P};
    if m.has_text() {
        return None;
    }
    m.conjuncts().iter().find_map(|m| match m {
        M::Path(p, P::Cmp(Cmp::Eq, v)) if p.s == "_id" && !matches!(v.t, ARRAY | REGEX) => Some(v.el()),
        _ => None,
    })
}

//! What administrators have a say in: which indexes a query may use, and whether users may write. They set it with commands, which are
//! a higher layer, so the engine only says here what it asks of them.
use crate::engine::exec::query::Query;
use crate::engine::exec::run::Run;
use crate::storage::store::Coll;
use crate::types::bson::{V, iter};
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
/// Fields of a collection that whoever runs a command may learn nothing of. An index that has one of them gives its documents in an order that
/// tells of it, so none of those is used.
pub struct Apart {
    pub fields: Vec<String>,
    /// The names are those of a view, which may have others than its collection: only the index on _id is known to tell nothing.
    pub renamed: bool,
}
impl Apart {
    fn fits(&self, i: &crate::storage::index::Index) -> bool {
        let within = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.is_empty() || r.starts_with('.'));
        // (the key of one for texts or for all fields does not name them)
        let plain = |k: &str| !k.starts_with("_fts") && !k.contains('$');
        // (a number behind a dot may be a position in an array, and the field is hidden in all items)
        let bare = |k: &str| k.split('.').enumerate().filter(|(n, p)| *n == 0 || !p.bytes().all(|c| c.is_ascii_digit())).map(|p| p.1).collect::<Vec<_>>().join(".");
        let hidden: Vec<String> = self.fields.iter().map(|f| bare(f)).collect();
        let names = || iter(&i.def.key_doc).map(|e| bare(&String::from_utf8_lossy(e.key)));
        i.def.name == "_id_" || !self.renamed && names().all(|k| plain(&k) && !hidden.iter().any(|f| within(f, &k) || within(&k, f)))
    }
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
    if let Some(a) = run.apart.clone() {
        let Ok(d) = c.look() else { return Some(Allowed { indexes: Arc::default(), or_any: false }) };
        let mut names: Vec<V<'static>> = d.idx.iter().filter(|i| a.fits(i)).map(|i| V::str(&i.def.name).owned()).collect();
        names.push(V::str("_id_").owned());
        return Some(Allowed { indexes: Arc::new(names), or_any: false });
    }
    if let Some(indexes) = run.settings.as_ref().and_then(|s| s.indexes(&c.ns)) {
        return Some(Allowed { indexes, or_any: true });
    }
    let indexes = rules()?.filtered(c, q)?;
    run.planned.filtered = true;
    Some(Allowed { indexes, or_any: false })
}

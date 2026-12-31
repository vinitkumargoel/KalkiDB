//! What is asked of a collection.
use crate::language::query::{M, Path};

pub struct Query {
    pub filter: M,
    pub sort: Vec<(Path, bool)>,
    pub skip: i64,
    pub limit: i64,            // 0: none
    pub hint: Option<Vec<u8>>, // {"": hint}
    /// Fields read by the caller, for index-only answers.
    pub fields: Option<Vec<String>>,
    /// The projection, while there are index filters.
    pub proj: Option<Vec<u8>>,
    /// Answers from an index alone show missing fields as null, as MongoDB's do.
    pub nulls: bool,
    /// Gives the index keys that were met in place of the documents.
    pub keys: bool,
    /// find's min and max; either may be empty.
    pub bounds: Option<Box<[Vec<u8>; 2]>>,
    /// What `$meta` wants to know of each document.
    pub asks: u8,
    /// The caller does not care which of the documents comes first, so a snapshot need not put them in the order of the index.
    pub unordered: bool,
}
impl Query {
    /// Does it leave all to the server: which documents, in what order and how to find them?
    pub fn any_order(&self) -> bool {
        matches!(self.filter, M::True) && self.sort.is_empty() && self.hint.is_none() && self.bounds.is_none()
    }
}
impl Query {
    pub(super) fn sorts_by_id(&self) -> bool {
        matches!(&self.sort[..], [(p, _)] if p.s == "_id")
    }
}
impl Default for Query {
    fn default() -> Query {
        Query { filter: M::True, sort: vec![], skip: 0, limit: 0, hint: None, fields: None, proj: None, nulls: false, keys: false, bounds: None, asks: 0, unordered: false }
    }
}

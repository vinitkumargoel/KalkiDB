//! Chooses how a query reaches its documents: by _id, through an index, or by reading the collection.
mod candidate;
mod choose;
mod compare;
mod conditions;
mod either;
mod geo;
mod hint;
mod hop;
mod reach;
mod shown;
mod size;
mod telling;
mod trim;
mod wild;

pub use crate::storage::index::bounds::{Range, Seek, after, tests, worded};
pub use choose::{FIRST, TRY, choose};
pub use conditions::{along_id, filter_fields, implies, ranges_of, values_of};
pub use geo::geo_field;
pub use shown::{Shown, shown};
pub use size::{all_legs, orderly};
pub use telling::telling;
use crate::engine::search::Search;
use crate::language::query::{M, Path};
use crate::types::bson::*;
use std::sync::atomic::AtomicBool;

/// notablescan: queries without an index fail. A parameter of the process, as in MongoDB, which `setParameter` stores here.
pub static NO_SCAN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug)]
pub enum Access {
    /// Straight to these _ids.
    Ids(Vec<V<'static>>),
    Scan {
        back: bool,
    },
    /// In place of a scan: the only records that can match, in its order. No plan has this, see `Join`.
    Records(Vec<u32>),
    Index {
        name: String,
        ranges: Vec<Range>,
        /// So many of the first fields have no condition: the ranges are those of what follows them in a key, and are read for
        /// each of their values.
        skip: usize,
        back: bool,
        /// Give each document once although several of its keys may match.
        dedup: bool,
        /// Everything needed is in the keys.
        covered: bool,
        /// Conditions that can be checked on the key, sparing the document.
        on_key: Option<Box<M>>,
        /// What the fields after those that make the ranges have to be, so that keys that can't match are passed over.
        seek: Option<Box<Seek>>,
        key_doc: Vec<u8>,
    },
    /// The documents a $text finds.
    Text(Box<Search>),
    /// One plan per $or branch.
    Or(Vec<Access>),
}
#[derive(Debug, Clone)]
pub struct Plan {
    pub access: Access,
    /// Documents come out in the order asked for.
    pub sorted: bool,
    /// For a $near: what the keys begin with before the place, when it can look at the index ring by ring; else empty.
    pub near: Option<Vec<Vec<u8>>>,
    /// Several indexes could have served.
    pub rivals: bool,
    /// The index gives at least this many of the first sort fields in order, read backwards or not.
    pub lead: Option<(usize, bool)>,
    /// What to do instead when the matches are not among the first keys of the index that gives the order.
    pub other: Option<Box<Other>>,
    /// It would go through a whole index if the branches of an $or did not say where in it to begin or end.
    pub trimmed: bool,
}
/// Another way to the documents.
#[derive(Debug, Clone)]
pub struct Other {
    pub access: Access,
    /// How many keys to look at before taking it, which is no more than takes about as long.
    pub after: usize,
    /// As in Plan.
    pub lead: Option<(usize, bool)>,
}
impl Plan {
    pub fn new(access: Access, sorted: bool) -> Plan {
        Plan { access, sorted, near: None, rivals: false, lead: None, other: None, trimmed: false }
    }
    /// Does it go through the whole collection, at most in the order of a sort?
    pub fn reads_all(&self, q: &crate::engine::exec::Query) -> bool {
        match &self.access {
            Access::Scan { .. } => true,
            Access::Index { skip: 0, .. } if self.trimmed => true,
            Access::Index { ranges, skip: 0, .. } => !q.sort.is_empty() && matches!(&ranges[..], [(lo, _)] if lo.is_empty()),
            _ => false,
        }
    }
}
pub enum Choice {
    Ready(Plan),
    /// The ordered _id index has to be built first.
    NeedById,
}

pub struct Want<'a> {
    pub filter: &'a M,
    pub sort: &'a [(Path, bool)],
    pub limit: i64,
    pub hint: Option<&'a El<'a>>,
    /// Fields the caller reads besides the filter's, when it can say.
    pub fields: Option<&'a [String]>,
    /// The only indexes an administrator allows. The hint does not count then.
    pub only: Option<&'a [V<'static>]>,
    /// Missing fields may be answered as null.
    pub nulls: bool,
    /// min and max of the hinted index.
    pub bounds: Option<&'a [Vec<u8>; 2]>,
    /// The caller wants to know the scores of a `$text`.
    pub scored: bool,
    /// An index may be used although its first fields have no condition.
    pub skips: bool,
    /// Any index is better than none, as documents can't be read without one.
    pub must: bool,
    /// An index may be read just until the first of the sort's fields change, see `Plan::lead`.
    pub leads: bool,
    /// The optime of the snapshot that is read. A hint can't name an index that is newer.
    pub at: Option<u64>,
}

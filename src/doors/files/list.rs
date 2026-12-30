//! Lists of buckets and of files, for the S3 door and the dashboard.
use super::{Card, Files};
use crate::base::err::*;

/// What a list of files should have.
#[derive(Default, Debug)]
pub struct Wanted<'a> {
    /// Only keys that begin with this.
    pub prefix: &'a str,
    /// Keys that have this after the prefix are one entry together, up to and with it. Empty: none are.
    pub delimiter: &'a str,
    /// Only keys, and groups, after this one.
    pub after: &'a str,
    /// So many files and groups at the most.
    pub most: usize,
}
#[derive(Default, Debug)]
pub struct Listing {
    pub files: Vec<Card>,
    /// The beginnings that keys have in common, each once.
    pub groups: Vec<String>,
    /// There are more: what `after` has to be for them.
    pub next: Option<String>,
}
impl Files {
    /// Files of a bucket in the order of their keys' bytes.
    pub fn list(&mut self, _bucket: &str, _w: &Wanted) -> Res<Listing> {
        // piece 11
        bad("lists of files are still to come")
    }
    /// All buckets, by name, and when each was made.
    pub fn buckets(&mut self) -> Res<Vec<(String, i64)>> {
        // piece 11
        bad("lists of buckets are still to come")
    }
    /// Deletes a bucket. False: there are files in it, and it stays.
    pub fn remove_bucket(&mut self, _name: &str) -> Res<bool> {
        // piece 11
        bad("deleting buckets is still to come")
    }
}

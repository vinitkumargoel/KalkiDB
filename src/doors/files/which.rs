//! Which bucket a name means, and whether whoever began something may still do it.
//!
//! A request can take long: its body comes slowly, or it copies much. Meanwhile the bucket can be deleted and its name given to a new one,
//! and the key that signed the request can be stopped. So what was found at the beginning is not enough. Every step that changes something
//! asks both once more, in the same moment in which it can't be deleted any more: the functions here are the only way to a bucket.
use super::{BUCKETS, Files};
use crate::base::err::*;
use crate::types::bson::*;
use std::sync::Arc;

/// Tells a bucket from all others that have had its name: the field `id` of its document, or, if an older version of the server has made it,
/// when it was made.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Which(u8, Vec<u8>);
impl Which {
    /// From the document of a bucket.
    pub fn of(bucket: &[u8]) -> Which {
        let e = get(bucket, b"id").filter(|i| i.t == OID).or_else(|| get(bucket, b"at").filter(|a| a.t == DATE));
        e.map_or(Which(NULL, vec![]), |e| Which(e.t, e.v.to_vec()))
    }
    /// The filter for its document.
    pub fn filter(&self, name: &str) -> Vec<u8> {
        doc(|o| {
            o.str("_id", name);
            o.raw(self.0, if self.0 == OID { b"id" } else { b"at" }, &self.1);
        })
    }
    /// Writes into the document of an upload that it is one of this bucket.
    pub fn put(&self, o: &mut Vec<u8>) {
        o.raw(self.0, b"of", &self.1);
    }
    /// The condition for uploads of this bucket. Those that an older version has begun don't say which they are of: they are if they began
    /// when it was there.
    pub fn owns(&self) -> Vec<u8> {
        let said = doc(|o| self.put(o));
        let later = doc(|o| {
            o.doc("of", &doc(|o| o.bool("$exists", false)));
            if self.0 == DATE {
                o.doc("at", &doc(|o| o.raw(DATE, b"$gte", &self.1)));
            }
        });
        doc(|o| o.raw(ARRAY, b"$or", &V::array([V::own(DOC, said), V::own(DOC, later)]).b))
    }
}
/// Says with an error that whoever began this may not go on with it.
pub type Still = Arc<dyn Fn() -> Res<()> + Send + Sync>;

impl Files {
    /// For what lasts longer than a request: a name means the bucket that has it now, each time anew.
    pub fn lasting(srv: &Arc<crate::commands::cmd::Server>) -> Files {
        Files { lasts: true, ..Files::new(srv) }
    }
    /// Each step that changes something asks this first from now on.
    pub fn only_while(&mut self, still: Still) {
        self.still = Some(still);
    }
    pub(super) fn may_go_on(&self) -> Res<()> {
        self.still.as_ref().map_or(Ok(()), |s| s())
    }
    /// The document of a bucket, if there is one of this name. Once it was found, a new one with the same name is another bucket, and not
    /// there.
    pub fn bucket(&mut self, name: &str) -> Res<Option<Vec<u8>>> {
        let d = self.find_one(BUCKETS, &doc(|o| o.str("_id", name)))?.filter(|d| self.is_same(name, Which::of(d)));
        self.free = d.as_ref().filter(|d| super::Most::of(d).is_none()).map(|_| name.into());
        Ok(d)
    }
    fn is_same(&mut self, name: &str, now: Which) -> bool {
        match self.seen.iter().find(|s| s.0 == name) {
            Some((_, first)) => *first == now,
            None => {
                if !self.lasts {
                    self.seen.push((name.into(), now));
                }
                true
            }
        }
    }
    /// Has this name mean this bucket and no other.
    pub(super) fn mean(&mut self, name: &str, which: &Which) {
        self.forget(name);
        self.seen.push((name.into(), which.clone()));
    }
    /// The bucket that has this name now is the one that is meant.
    pub(super) fn forget(&mut self, name: &str) {
        self.seen.retain(|s| s.0 != name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_name_means_one_bucket() {
        let of = |id: Option<[u8; 12]>, at: Option<i64>| {
            Which::of(&doc(|o| {
                o.str("_id", "b");
                id.iter().for_each(|i| o.raw(OID, b"id", i));
                at.iter().for_each(|a| o.date("at", *a));
            }))
        };
        assert_eq!(of(Some([1; 12]), Some(5)), of(Some([1; 12]), Some(6)));
        assert_ne!(of(Some([1; 12]), Some(5)), of(Some([2; 12]), Some(5)));
        assert_ne!(of(None, Some(5)), of(None, Some(6)));
        assert_ne!(of(None, Some(5)), of(None, None));
        let f = of(None, Some(5)).filter("b");
        assert!(opt_str(&f, "_id") == Some("b") && get(&f, b"at").is_some_and(|a| a.millis() == 5));
    }
}

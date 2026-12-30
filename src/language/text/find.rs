//! `$text` in a filter.
use super::{Query, Seen, Spec, terms};
use crate::base::err::*;
use crate::types::bson::*;
use std::sync::Arc;

/// A `$text` of a filter.
#[derive(Debug)]
pub struct Find {
    raw: V<'static>,
    /// What it means for the text index of the collection it is asked of.
    on: Option<(Arc<Spec>, Query)>,
}
impl Find {
    pub fn parse(e: &El) -> Res<Find> {
        Query::form(e)?;
        Ok(Find { raw: V::new(e.t, e.v), on: None })
    }
    /// A document's score, if it matches.
    pub fn score(&self, doc: &[u8]) -> Option<f64> {
        let (spec, q) = self.on.as_ref()?;
        let terms = terms(spec, doc).ok()?;
        let mut sum = None;
        for t in &q.lookup {
            if let Some((_, s)) = terms.iter().find(|x| x.0 == *t) {
                *sum.get_or_insert(0.0) += s;
            }
        }
        sum.filter(|_| q.matches(spec, doc, &mut Seen::default()))
    }
    pub fn query(&self) -> Option<&Query> {
        self.on.as_ref().map(|x| &x.1)
    }
    pub fn version(&self) -> i32 {
        self.on.as_ref().map_or(3, |x| x.0.version as i32)
    }
    pub fn spec(&self) -> Option<&Arc<Spec>> {
        self.on.as_ref().map(|x| &x.0)
    }
    /// Was it read for the index with this?
    pub fn meant_for(&self, spec: &Arc<Spec>) -> bool {
        self.spec().is_some_and(|s| Arc::ptr_eq(s, spec))
    }
    /// The same for the index with this.
    pub fn aimed(&self, spec: &Arc<Spec>) -> Res<Find> {
        Ok(Find { raw: self.raw.clone(), on: Some((spec.clone(), Query::parse(&self.raw.el(), spec)?)) })
    }
    /// Does a document that has some of the words meet the rest too?
    pub fn matches(&self, doc: &[u8], seen: &mut Seen) -> bool {
        self.on.as_ref().is_some_and(|(spec, q)| q.matches(spec, doc, seen))
    }
}

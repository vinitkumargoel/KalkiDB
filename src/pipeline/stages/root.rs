//! $replaceRoot and $replaceWith: an expression takes the place of the document.
use crate::base::err::*;
use crate::language::expr::Ex;
use crate::types::bson::*;
use crate::pipeline::docs::{made, shown};

/// Shows the fields that the expression reads of the document.
pub(in crate::pipeline) fn not_root(v: &V, what: &str, e: &Ex, doc: &[u8]) -> Res<bool> {
    let mut reads = vec![];
    if !e.deps(&mut reads) {
        return root(v, what, doc).map(|_| true);
    }
    let mut o = vec![];
    let d = o.begin();
    iter(doc).filter(|x| reads.iter().any(|r| r.split('.').next().is_some_and(|r| r.as_bytes() == x.key))).for_each(|x| o.el(&x));
    o.end(d);
    root(v, what, &o).map(|_| true)
}
/// Checks what is to take a document's place.
pub(in crate::pipeline) fn root(v: &V, what: &str, doc: &[u8]) -> Res<()> {
    if v.t == DOC {
        return made(&v.b);
    }
    let from = shown(&El { t: DOC, key: b"", v: doc });
    err(40228, format!("{what} must evaluate to an object, but resulting value was: {}. Type of resulting value: '{}'. Input document: {from}", shown(&v.el()), type_name(v.t)))
}

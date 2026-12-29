//! What a query can say of a document besides its fields: its index key, how near it is, how well it matches.
use crate::base::err::*;
use crate::engine::exec::planning::by_id;
use crate::engine::exec::query::Query;
use crate::engine::plan::Access;
use crate::language::project::Proj;
use crate::language::query::M;
use crate::storage::store::Data;
use crate::types::bson::*;

/// {_id: ..} of a document.
pub(super) fn only_id(doc: &[u8]) -> Vec<u8> {
    get(doc, b"_id").map_or_else(|| EMPTY.to_vec(), |e| crate::storage::mvcc::only_id(&e))
}
/// What `$meta` can say of a document a query found.
pub(super) fn told(q: &Query, met: Option<(&Data, &[Access])>, score: Option<f64>, rid: u32, doc: &[u8]) -> Res<Vec<u8>> {
    use crate::language::meta::{GEO, RECORD, SORT};
    let mut o = vec![];
    let at = o.begin();
    if let Some(s) = score {
        o.f64("textScore", s);
        o.f64("score", s);
    }
    if q.asks & GEO != 0
        && let Some((d, place)) = q.filter.near().and_then(|n| n.closest(doc))
    {
        o.f64("geoNearDistance", d);
        o.raw(place.t, b"geoNearPoint", place.v);
    }
    if let Some((d, a)) = met {
        // collections are kept in the order of _id, where MongoDB reads its index
        let by_id = matches!((a, &q.sort[..]), ([Access::Scan { .. }], [(p, _)]) if p.s == "_id");
        let key = match a {
            [Access::Ids(_)] => vec![],
            _ if by_id => only_id(doc),
            _ => key_met(d, q, a, doc),
        };
        if key.len() > EMPTY.len() {
            o.doc("indexKey", &key);
        }
    }
    if q.asks & RECORD != 0 {
        o.i64("recordId", rid as i64 + 1);
    }
    if q.asks & SORT != 0 && !q.sort.is_empty() {
        let mut key = vec![];
        let mut known = o.clone();
        known.end(at);
        crate::language::meta::with(known, || crate::language::meta::sort_values(doc, &q.sort, &mut key))?;
        o.extend_from_slice(&key);
    }
    o.end(at);
    Ok(o)
}
/// The key by which a plan meets a document.
pub(super) fn key_met(d: &Data, q: &Query, a: &[Access], doc: &[u8]) -> Vec<u8> {
    a.iter()
        .find_map(|a| match a {
            Access::Ids(_) => Some(only_id(doc)),
            Access::Index { name, ranges, skip, .. } => {
                let i = d.index(name)?;
                let k = i.keys(doc).ok()?.v.into_iter().find(|k| {
                    // here without a record id at its end
                    let from = if *skip > 0 { i.first_fields(&[&k[..], &[0; 4]].concat(), *skip).unwrap_or(0) } else { 0 };
                    ranges.iter().any(|(lo, hi)| k[from..] >= lo[..] && k[from..] < hi[..])
                })?;
                i.def.values_of(doc, &k)
            }
            _ => None,
        })
        // a scan that was chosen over a range of ids
        .unwrap_or_else(|| if q.hint.is_none() && (by_id(&q.filter) || q.sorts_by_id()) { only_id(doc) } else { EMPTY.to_vec() })
}
/// The projected document (or the whole one) appended to o.
#[inline]
pub fn emit(doc: &[u8], p: &Option<Proj>, m: &M, o: &mut Vec<u8>) -> Res<()> {
    match p {
        None => o.extend_from_slice(doc),
        Some(p) => p.apply(doc, m, o)?,
    }
    Ok(())
}

//! Indexes on places.
use crate::base::err::*;
use crate::engine::plan::Want;
use crate::storage::index::bounds::Iv;
use crate::engine::plan::candidate::{Cand, candidate};
use crate::engine::plan::conditions::Pred;
use crate::language::query::{M, P, Path};
use crate::storage::geokeys::{Geo, is_place};
use crate::storage::index::Index;
use crate::storage::store::Data;
use crate::types::bson::*;

pub(super) fn geo_candidate<'a>(i: &'a Index, g: &Geo, all: &[M], ps: &[Pred], sort: &[(Path, bool)]) -> Option<Cand<'a>> {
    let place = |p: &str| iter(&i.def.key_doc).any(|e| e.key == p.as_bytes() && is_place(&e));
    // documents without any place are not in the index, so there must be a condition on one
    if !i.def.key.iter().any(|(p, _)| place(&p.s) && places(g, p, all, ps).is_some()) {
        return None;
    }
    // nor does the order of the cells mean anything
    let mut c = candidate(i, &i.def.key, None, 0, all, ps, if sort.iter().any(|(p, _)| place(&p.s)) { &[] } else { sort })?;
    if sort.iter().any(|(p, _)| place(&p.s)) || g.flat() {
        c.sorted = sort.is_empty().then_some(false);
    }
    Some(c)
}
/// The keys that a place can have which meets the conditions on it.
pub(super) fn places(g: &Geo, path: &Path, all: &[M], ps: &[Pred]) -> Option<Vec<Iv>> {
    let iv = |v: Vec<[Vec<u8>; 2]>| v.into_iter().map(|[a, b]| Iv { lo: (a, true), hi: (b, true) }).collect();
    if let Some(v) = all.iter().find_map(M::near).filter(|n| n.path == *path).and_then(|n| g.around(n, n.max)) {
        return Some(iv(v));
    }
    ps.iter().filter(|p| p.path == path.s).find_map(|p| if let P::Geo(s, within) = p.p { g.cover(s, *within) } else { None }).map(iv)
}
/// The field a $geoNear without a key means, that of the only 2d index, or else of the only 2dsphere one.
pub fn geo_field(d: &Data, ns: &str) -> Res<Path> {
    for kind in ["2d", "2dsphere"] {
        let mut v = d.ready().filter(|i| !i.def.hidden).filter_map(|i| iter(&i.def.key_doc).find(|e| e.as_str() == Some(kind)));
        if let Some(e) = v.next() {
            if v.next().is_some() {
                return err(INDEX_NOT_FOUND, format!("There is more than one {kind} index on {ns}; unsure which to use for $geoNear"));
            }
            return Ok(Path::new(&String::from_utf8_lossy(e.key)));
        }
    }
    err(INDEX_NOT_FOUND, "$geoNear requires a 2d or 2dsphere index, but none were found")
}
pub(super) fn not_natural(w: &Want) -> Res<()> {
    let natural = |e: &El| e.t == DOC && get(e.v, b"$natural").is_some();
    if w.hint.is_some_and(natural) {
        return bad("geoNear expression not allowed with $natural hint");
    }
    if w.sort.first().is_some_and(|s| s.0.s == "$natural") {
        return bad("geoNear expression not allowed with $natural sort order");
    }
    Ok(())
}

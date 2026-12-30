//! Which index can answer a distinct by its keys alone.
use crate::engine::plan::Access;
use crate::engine::plan::candidate::{Cand, candidate};
use crate::engine::plan::conditions::preds;
use crate::engine::plan::shown::shown;
use crate::language::query::M;
use crate::storage::index::Index;
use crate::storage::index::bounds::Range;
use crate::storage::spec::Kind;
use crate::storage::store::Data;

/// Do the keys of this index stand for the documents, if there is a filter on them?
fn fits(i: &Index) -> bool {
    matches!(i.def.kind, Kind::Plain) && i.def.rule.is_none() && i.done() && !i.multikey && !i.def.key.iter().any(|(p, _)| p.numbered())
}
/// An index that has the field `key`, and of which the filter's ranges hold all that match and nothing else. `chosen` is how the
/// planner would read the documents. It weighs costs, which change with every write, and here the answer shows which index is read: so
/// another index only has to be one that serves the filter as well by its shape. `free`: it need not be the one that was chosen.
pub fn telling<'a>(d: &'a Data, filter: &M, key: &str, chosen: &Access, free: bool) -> Option<(&'a Index, Vec<Range>)> {
    let all = filter.conjuncts();
    let mut ps = vec![];
    preds(all, &mut ps);
    let of = |i: &'a Index| candidate(i, &i.def.key, None, 0, all, &ps, &[]);
    let tells = |i: &Index| {
        let shown = shown(i, filter, &i.def.key_doc, 0, &[]);
        fits(i) && i.def.key.iter().any(|(p, _)| p.s == key) && all.iter().all(|m| shown.sure(m))
    };
    let mut best: Option<Cand> = match chosen {
        Access::Scan { .. } => None,
        // it goes through all values of a first field that the filter says nothing of
        Access::Index { skip: 1.., .. } => None,
        Access::Index { name, .. } if d.clustered.is_some() && name == "_id_" => None,
        Access::Index { name, back: false, .. } => {
            let i = d.ready().find(|i| i.def.name == *name)?;
            if tells(i) {
                return of(i).map(|c| (i, c.ranges));
            }
            // (one read from end to end serves no filter)
            Some(of(i)?).filter(|c| c.bound > 0)
        }
        _ => return None,
    };
    if !free {
        return None;
    }
    let mut found = None;
    for c in d.ready().filter(|i| !i.def.hidden && tells(i)).filter_map(of).filter(|c| c.bound > 0) {
        let better = best.as_ref().is_none_or(|b| {
            let equal = found.is_none() && c.bound == b.bound && c.loose <= b.loose;
            c.i.def.key[0].0.s == b.i.def.key[0].0.s && (c.bound > b.bound || equal)
        });
        if better {
            found = Some((c.i, c.ranges.clone()));
            best = Some(c);
        }
    }
    found
}

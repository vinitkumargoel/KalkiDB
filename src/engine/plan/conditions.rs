//! What the conditions of a filter say of its paths.
use crate::storage::index::bounds::{Range, alone, both, bounds, worded};
use crate::language::query::{Cmp, M, P};
use crate::types::bson::*;

/// Does a filter compare strings?
pub(super) fn wordy(m: &M) -> bool {
    match m {
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(wordy),
        M::Not(m) => wordy(m),
        M::Path(_, P::Cmp(_, v)) => worded(v),
        M::Path(_, P::In(v, _)) => v.iter().any(worded),
        M::Path(_, P::Elem(m)) => wordy(m),
        M::Expr(_) => true,
        _ => false,
    }
}
/// Does `m` (a condition every result meets) guarantee `want`?
pub fn implies(all: &[M], want: &M) -> bool {
    match want {
        M::True => true,
        M::And(v) => v.iter().all(|w| implies(all, w)),
        M::Or(v) => v.iter().any(|w| implies(all, w)),
        M::Path(p, wp) => all.iter().any(|m| match m {
            M::And(v) => implies(v, want),
            M::Or(v) => !v.is_empty() && v.iter().all(|b| implies(b.conjuncts(), want)),
            M::Path(q, hp) if p.s == q.s => {
                let plain = |v: &V| !matches!(v.t, NULL | MISSING | UNDEF | ARRAY | REGEX);
                match (hp, wp) {
                    (P::Cmp(Cmp::Eq, h), _) if plain(h) => wp.test(&h.el()),
                    (P::In(h, r), _) if r.is_empty() && !h.is_empty() => h.iter().all(|h| plain(h) && wp.test(&h.el())),
                    (P::Exists, P::Exists) => true,
                    (P::Cmp(_, h), P::Exists) => plain(h) && !matches!(h.t, MINKEY | MAXKEY),
                    (P::Regex(..) | P::Size(_) | P::Elem(_) | P::Mod(..) | P::Type(_) | P::Geo(..), P::Exists) => true,
                    (P::Type(a), P::Type(b)) => a.iter().all(|t| b.contains(t)),
                    (P::Cmp(_, h), P::Type(b)) => plain(h) && class(h.t) != 10 && b.contains(&h.t),
                    (P::Regex(..), P::Type(b)) => b.contains(&STR),
                    // a narrower range on the same side
                    (P::Cmp(a, h), P::Cmp(b, w)) if plain(h) && class(h.t) == class(w.t) => {
                        let o = h.el().cmp(&w.el());
                        match (a, b) {
                            (Cmp::Gt, Cmp::Gt | Cmp::Gte) | (Cmp::Gte, Cmp::Gte) => o.is_ge(),
                            (Cmp::Gte, Cmp::Gt) => o.is_gt(),
                            (Cmp::Lt, Cmp::Lt | Cmp::Lte) | (Cmp::Lte, Cmp::Lte) => o.is_le(),
                            (Cmp::Lte, Cmp::Lt) => o.is_lt(),
                            _ => false,
                        }
                    }
                    _ => false,
                }
            }
            _ => false,
        }),
        M::Not(_) => all.iter().any(|m| format!("{m:?}") == format!("{want:?}")),
        _ => false,
    }
}

/// A condition on a path.
#[derive(Clone)]
pub(super) struct Pred<'a> {
    pub(super) path: String,
    pub(super) p: &'a P,
    /// The $elemMatch it stands in, if any, and how many steps lead to that one's array.
    pub(super) elem: Option<(*const M, usize)>,
}
static NOTHING: P = P::Cmp(Cmp::Eq, V::null());
/// Would an index on _id be used for this, if there were one?
pub fn along_id(m: &M) -> bool {
    let mut ps = vec![];
    preds(m.conjuncts(), &mut ps);
    ps.iter().any(|p| p.path == "_id" && bounds(p.p, None).is_some())
}
/// Every simple path condition, looking into nested $and and $elemMatch.
pub(super) fn preds<'a>(m: &'a [M], out: &mut Vec<Pred<'a>>) {
    for m in m {
        match m {
            M::And(v) => preds(v, out),
            M::Or(v) if v.len() == 1 => preds(&v[..1], out),
            // a place in an array gives the item there as one value, so its own items have no keys
            // no index has a field without a name, and inside $elemMatch it is not the item itself
            M::Path(p, _) if p.s.is_empty() && !p.segs.is_empty() => {}
            M::Path(p, P::Elem(_)) if p.segs.last().is_some_and(|s| crate::language::query::seg_index(s).is_some()) => {}
            M::Path(p, P::Elem(inner)) => {
                let mut sub = vec![];
                preds(inner.conjuncts(), &mut sub);
                // nor have those of an array in an array
                for x in sub.into_iter().filter(|x| !x.path.is_empty() || x.elem.is_none()) {
                    let path = if x.path.is_empty() { p.s.clone() } else { format!("{}.{}", p.s, x.path) };
                    if !(x.path.is_empty() && matches!(x.p, P::Type(_))) {
                        out.push(Pred { path, p: x.p, elem: Some(x.elem.map_or((m, p.segs.len()), |(m, d)| (m, d + p.segs.len()))) });
                    }
                }
            }
            M::Path(p, x) => out.push(Pred { path: p.s.clone(), p: x, elem: None }),
            // the key of a missing field is that of null
            M::Not(m) if let Some((p, P::Exists)) = alone(m) => out.push(Pred { path: p.s.clone(), p: &NOTHING, elem: None }),
            _ => {}
        }
    }
}
/// Fields a filter reads and whether an index key can answer it: keys do not tell null from missing.
pub fn filter_fields(m: &M, out: &mut Vec<String>) -> bool {
    match m {
        M::True | M::False => true,
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().fold(true, |all, m| filter_fields(m, out) && all),
        M::Not(m) => filter_fields(m, out),
        M::Path(p, x) => {
            out.push(p.s.clone());
            !matches!(x, P::Exists | P::Elem(_) | P::Size(_) | P::Geo(..)) && !matches!(x, P::Type(t) if t.contains(&NULL))
        }
        M::Near(n) => {
            out.push(n.path.s.clone());
            false
        }
        M::Expr(_) | M::Where(_) | M::Sample(_) | M::Schema(_) | M::Text(_) | M::Part(_) | M::Span(..) => false,
    }
}
/// Is there any condition that might narrow this field of an index?
pub(super) fn mentioned(all: &[M], ps: &[Pred], path: &str) -> bool {
    ps.iter().any(|p| p.path == path) || all.iter().any(|m| mentions(m, path))
}
pub(super) fn mentions(m: &M, path: &str) -> bool {
    match m {
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(|m| mentions(m, path)),
        M::Not(m) => mentions(m, path),
        M::Path(p, _) => p.s == path,
        _ => false,
    }
}
/// Does a filter look for null? The documents have to tell that from a missing field.
pub(super) fn null(m: &M) -> bool {
    match m {
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().any(null),
        M::Path(_, P::Cmp(_, v)) => v.t == NULL,
        M::Path(_, P::In(v, _)) => v.iter().any(|v| v.t == NULL),
        _ => false,
    }
}
/// The only values a filter allows a path to have. None: it says nothing of the kind.
pub fn values_of(m: &M, path: &str) -> Option<Vec<V<'static>>> {
    let mut ps = vec![];
    preds(m.conjuncts(), &mut ps);
    ps.iter().filter(|p| p.path == path && p.elem.is_none()).find_map(|p| match p.p {
        P::Cmp(Cmp::Eq, v) => Some(vec![v.clone().owned()]),
        P::In(v, r) if r.is_empty() => Some(v.iter().map(|v| v.clone().owned()).collect()),
        _ => None,
    })
}
/// The ranges, as keys, in which a filter allows a path's value to be, where that is no array.
pub fn ranges_of(m: &M, path: &str) -> Option<Vec<Range>> {
    let mut ps = vec![];
    preds(m.conjuncts(), &mut ps);
    let all = ps.iter().filter(|p| p.path == path && p.elem.is_none()).filter_map(|p| bounds(p.p, None)).reduce(|a, b| both(a, &b))?;
    Some(all.iter().map(|i| i.range(false)).collect())
}

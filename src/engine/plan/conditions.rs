//! What the conditions of a filter say of its paths.
use crate::storage::index::bounds::{Range, alone, both, bounds, is_nan, needs, worded};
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
/// Do the conditions `all`, which every result meets, guarantee `want`? A no is always safe, but costs: an index that holds only
/// some documents is then not used.
pub fn implies(all: &[M], want: &M) -> bool {
    match want {
        M::True => true,
        M::And(v) => v.iter().all(|w| implies(all, w)),
        M::Or(v) if v.iter().any(|w| implies(all, w)) => true,
        _ => all.iter().any(|m| match (m, want) {
            (M::And(v), _) => implies(v, want),
            (M::Or(v), _) if !v.is_empty() && v.iter().all(|b| implies(b.conjuncts(), want)) => true,
            (_, M::Path(p, P::Exists)) => needs(m).is_some_and(|q| q.s == p.s),
            (M::Path(q, have), M::Path(p, want)) => p.s == q.s && narrower(have, want),
            // whatever it is, it says the same
            _ => format!("{m:?}") == format!("{want:?}"),
        }),
    }
}
/// The types of numbers.
const NUM: [u8; 4] = [DOUBLE, I32, I64, DEC];
/// Does each value that meets `have` meet `want` too?
fn narrower(have: &P, want: &P) -> bool {
    // Is all that compares like a value of this type of one of these types? 5 is found as an int, a double and a decimal alike.
    let typed = |t: u8, b: &[u8]| if NUM.contains(&t) { NUM.iter().all(|n| b.contains(n)) } else { b.contains(&t) };
    // is a value equal to `h` always one that meets it?
    let value = |h: &V| match want {
        P::Type(b) if NUM.contains(&h.t) => typed(h.t, b),
        // (the test takes a list for one among its items too)
        _ if !matches!(h.t, NULL | MISSING | UNDEF | ARRAY | REGEX) => want.test(&h.el()),
        // these are met by more than themselves, null by what is missing, but by the same where they are asked for again
        P::Cmp(Cmp::Eq | Cmp::Gte | Cmp::Lte, w) => h.t == w.t && h.t != UNDEF && h.el().same(&w.el()),
        P::In(v, _) => v.iter().any(|w| h.t == w.t && h.t != UNDEF && h.el().same(&w.el())),
        _ => false,
    };
    // does it compare with values of its own type only?
    let plain = |v: &V| !matches!(v.t, NULL | MISSING | UNDEF | ARRAY | REGEX | MINKEY | MAXKEY);
    match (have, want) {
        (P::Cmp(Cmp::Eq, h), _) => value(h),
        (P::In(h, r), _) if r.is_empty() && !h.is_empty() => h.iter().all(value),
        (P::Type(a), P::Type(b)) => a.iter().all(|t| b.contains(t)),
        (P::Cmp(_, h), P::Type(b)) => plain(h) && typed(h.t, b),
        (P::Regex(..), P::Type(b)) => b.contains(&STR),
        // no number is above or below NaN, whatever its place in the order is
        (P::Cmp(a, h), P::Cmp(b, w)) if is_nan(&h.el()) || is_nan(&w.el()) => a == b && is_nan(&h.el()) && is_nan(&w.el()),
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
#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::bson::doc;

    fn of(m: M) -> M {
        M::And(vec![m]).tidy()
    }
    /// For every pair of conditions on a field, compares what is said about them with what they find among many documents: a yes has to be
    /// right, and where one says, in whatever words, that the field is there or null, a no would leave an index unused.
    #[test]
    fn an_index_of_some_documents_is_known_to_do() {
        let parse = |path: &str, op: &str, v: &dyn Fn(&mut Vec<u8>, &str)| {
            let cond = doc(|o| v(o, op));
            crate::language::query::parse_match(&doc(|o| o.doc(path, &cond))).unwrap_or_else(|e| panic!("{}", e.msg))
        };
        let null = |o: &mut Vec<u8>, k: &str| o.raw(NULL, k.as_bytes(), &[]);
        let not_null = |o: &mut Vec<u8>, k: &str| {
            let v = doc(|o| null(o, "$eq"));
            o.doc(k, &v);
        };
        let not_missing = |o: &mut Vec<u8>, k: &str| {
            let v = doc(|o| o.bool("$exists", false));
            o.doc(k, &v);
        };
        for path in ["a", "a.b"] {
            let all: Vec<(&str, M)> = vec![
                ("null", parse(path, "$eq", &null)),
                ("there", parse(path, "$exists", &|o, k| o.bool(k, true))),
                ("missing", parse(path, "$exists", &|o, k| o.bool(k, false))),
                ("not null", parse(path, "$ne", &null)),
                ("not null again", parse(path, "$not", &not_null)),
                ("not missing", parse(path, "$not", &not_missing)),
                ("one", parse(path, "$eq", &|o, k| o.i32(k, 1))),
                ("more than none", parse(path, "$gt", &|o, k| o.i32(k, 0))),
                ("not one", parse(path, "$ne", &|o, k| o.i32(k, 1))),
            ];
            let nil = doc(|o| null(o, "b"));
            let one = doc(|o| o.i32("b", 1));
            let docs = [
                doc(|_| {}),
                doc(|o| null(o, "a")),
                doc(|o| o.i32("a", 1)),
                doc(|o| o.str("a", "x")),
                doc(|o| o.raw(ARRAY, b"a", &doc(|_| {}))),
                doc(|o| o.raw(ARRAY, b"a", &doc(|o| null(o, "0")))),
                doc(|o| o.raw(ARRAY, b"a", &doc(|o| o.doc("0", &one)))),
                doc(|o| o.raw(ARRAY, b"a", &doc(|o| o.doc("0", &doc(|_| {}))))),
                doc(|o| o.doc("a", &nil)),
                doc(|o| o.doc("a", &one)),
                doc(|o| o.doc("a", &doc(|_| {}))),
            ];
            for (h, have) in &all {
                for (w, want) in &all {
                    let sure = docs.iter().all(|d| !have.matches(d) || want.matches(d));
                    let said = implies(of(have.clone()).conjuncts(), want);
                    assert!(sure || !said, "{path}: {h} does not mean {w}");
                    let named = ["null", "there", "missing"].contains(w) && !(*w == "null" && *h == "missing");
                    assert!(!sure || said || !named, "{path}: {h} means {w}");
                }
            }
        }
    }
}

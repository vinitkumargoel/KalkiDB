//! Sorting the items of an array, for $push, $sortArray, $topN and others like them. Equal items come out in the order
//! MongoDB gives them, see `heap`.
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{SortSpec, parse_sort};
use crate::base::heap;
use crate::language::query::key_str;
use std::cmp::Ordering;

/// Reads an order: 1 or -1 for the items themselves, or fields of theirs.
pub fn read(s: &El) -> Res<SortSpec> {
    let unit = |x: &El| x.is_num() && x.as_f64().abs() == 1.0;
    if s.is_num() {
        return if unit(s) { parse_sort(s) } else { bad("The $sort element value must be either 1 or -1") };
    }
    if s.t != DOC {
        return bad("The $sort is invalid: use 1/-1 to sort the whole element, or {field:1/-1} to sort embedded fields");
    }
    if is_empty(s.v) {
        return bad("The sort pattern is empty when it should be a set of fields.");
    }
    for x in iter(s.v) {
        let k = key_str(x.key)?;
        if !unit(&x) {
            return bad("The sort element value must be either 1 or -1");
        }
        if k.is_empty() {
            return bad("The sort field cannot be empty");
        }
        if k.split('.').any(str::is_empty) {
            return bad(format!("The sort field is a dotted field but has an empty part: {k}"));
        }
    }
    parse_sort(s)
}
/// The same with the errors of expressions.
pub fn sort_by(s: &El) -> Res<SortSpec> {
    read(s).map_err(|e| match e.code {
        BAD_VALUE if s.is_num() => Err { code: 2942506, ..e },
        BAD_VALUE if s.t != DOC => Err { code: 2942507, ..e },
        BAD_VALUE => Err { code: 2942505, msg: format!("BadValue: {}", e.msg), ..e },
        _ => e,
    })
}

/// What each item is ordered by, one after the other. Items of arrays inside have their places as names.
fn keys<'a>(items: &[El<'a>], spec: &SortSpec) -> Vec<El<'a>> {
    const NONE: El<'static> = El { t: NULL, key: b"", v: b"" };
    let key = |x: &El<'a>, path: &str| match x.t {
        _ if path.is_empty() => *x,
        DOC => get_path(x.v, path.as_bytes()).unwrap_or(NONE),
        _ => NONE,
    };
    items.iter().flat_map(|x| spec.iter().map(move |(p, _)| key(x, &p.s))).collect()
}
fn order(a: &[El], b: &[El], spec: &SortSpec) -> Ordering {
    let one = |((x, y), (_, down)): ((&El, &El), &(_, bool))| if *down { y.cmp(x) } else { x.cmp(y) };
    a.iter().zip(b).zip(spec).map(one).find(|o| o.is_ne()).unwrap_or(Ordering::Equal)
}

pub fn sorted<'a>(items: Vec<El<'a>>, spec: &SortSpec) -> Vec<El<'a>> {
    let (k, n) = (keys(&items, spec), spec.len());
    let at = |i: &u32| &k[*i as usize * n..][..n];
    let mut o: Vec<u32> = (0..items.len() as u32).collect();
    heap::sort(&mut o, &|a: &u32, b: &u32| order(at(a), at(b), spec).is_lt());
    o.into_iter().map(|i| items[i as usize]).collect()
}
/// The first or the last item in an order, the first one of those that are equal.
pub fn one<'a>(items: Vec<El<'a>>, spec: &SortSpec, last: bool) -> Option<El<'a>> {
    let (k, n) = (keys(&items, spec), spec.len());
    let at = |i: usize| &k[i * n..][..n];
    let better = if last { Ordering::Greater } else { Ordering::Less };
    let best = (1..items.len()).fold(0, |b, i| if order(at(i), at(b), spec) == better { i } else { b });
    items.get(best).copied()
}
/// The first or the last n items in an order.
pub fn best<'a>(items: Vec<El<'a>>, spec: &SortSpec, n: usize, last: bool) -> Vec<El<'a>> {
    let (k, width, n) = (keys(&items, spec), spec.len(), n.min(items.len()));
    let at = |i: &u32| &k[*i as usize * width..][..width];
    let mut o: Vec<u32> = (0..items.len() as u32).collect();
    if last {
        o.reverse();
        heap::partial(&mut o, n, &|a: &u32, b: &u32| order(at(a), at(b), spec).is_gt());
        o[..n].reverse();
    } else {
        heap::partial(&mut o, n, &|a: &u32, b: &u32| order(at(a), at(b), spec).is_lt());
    }
    o[..n].iter().map(|i| items[*i as usize]).collect()
}

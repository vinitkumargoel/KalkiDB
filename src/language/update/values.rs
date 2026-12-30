//! What each update operator makes of the value that is there.
use super::edit::{Cx, Way};
use super::{Op, shown, text};
use crate::base::err::*;
use crate::base::work;
use crate::language::expr::{self, SortSpec};
use crate::language::sets::Index;
use crate::language::sorting;
use crate::types::bson::*;
use crate::types::show;
use std::cmp::Ordering;
use std::collections::HashMap;

impl Op {
    /// Makes the field when it is missing.
    pub(super) fn creates(&self) -> bool {
        !matches!(self, Op::Unset | Op::Pull(..) | Op::PullAll(_) | Op::Pop(_) | Op::Rename(_))
    }
    /// Cannot go through a value that is no document or array.
    pub(super) fn strict(&self) -> bool {
        matches!(self, Op::Pull(..) | Op::PullAll(_) | Op::Pop(_))
    }
    /// Has it only put items at the end of the array `old`, so that the oplog tells no more than those? Says how many there were.
    pub(super) fn adds(&self, old: &El, new: &V) -> Option<usize> {
        let n = if old.t == ARRAY { iter(old.v).count() } else { return None };
        let end = match self {
            Op::AddToSet(_) => true,
            Op::Push { each, sort: None, pos, .. } => {
                // not when it fills an empty one, was told this very place, or $slice took items away
                n > 0 && pos.is_none_or(|p| p > n as i64) && iter(&new.b).count() == n + each.len()
            }
            _ => false,
        };
        end.then_some(n)
    }
    pub(super) fn apply(&self, cx: &Cx, old: Option<El>, way: &Way) -> Res<Option<V<'static>>> {
        Ok(Some(match self {
            Op::Set(v) => v.clone(),
            Op::Moved(v) => {
                cx.forced.set(true); // also when the field had this value
                v.clone()
            }
            Op::Unset | Op::Rename(_) => {
                cx.forced.set(true); // even a null in an array
                return Ok(None);
            }
            Op::Inc(v) => return reckon(true, v, cx, old),
            Op::Mul(v) => return reckon(false, v, cx, old),
            Op::Min(v) | Op::Max(v) => match old {
                Some(e) if (v.el().cmp(&e) == Ordering::Less) != matches!(self, Op::Min(_)) || v.el().same(&e) => return Ok(Some(V::new(e.t, e.v))),
                _ => v.clone(),
            },
            Op::Date(false) => {
                cx.forced.set(true); // counts as a change within the same millisecond too
                V::date(expr::now())
            }
            Op::Date(true) => V::new(TS, &expr::stamp()),
            Op::Bit(ops) => return bits(ops, cx, old),
            Op::Push { each, slice, sort, pos } => return push(each, *slice, sort.as_ref(), *pos, cx, old, way),
            Op::AddToSet(each) => return add_to_set(each, old, way),
            Op::Pull(m, items) => return pull(old, |x| m.takes(x, *items)),
            Op::PullAll(p) => return pull_all(p, old),
            Op::Pop(first) => {
                let Ok(mut v) = items_of(old) else {
                    return err(TYPE, format!("Path '{}' contains an element of non-array type '{}'", way.path(), type_name(old.unwrap().t)));
                };
                if !v.is_empty() {
                    v.remove(if *first { 0 } else { v.len() - 1 });
                }
                V::array(v.into_iter().map(V::of))
            }
        }))
    }
}
/// The items of an array, none of a field that is missing, or the type of what else is there.
fn items_of(old: Option<El<'_>>) -> Result<Vec<El<'_>>, &'static str> {
    match old {
        None => Ok(vec![]),
        Some(e) if e.t == ARRAY => Ok(iter(e.v).collect()),
        Some(e) => Err(type_name(e.t)),
    }
}
/// $inc, or else $mul.
fn reckon(inc: bool, v: &V<'static>, cx: &Cx, old: Option<El>) -> Res<Option<V<'static>>> {
    let name = if inc { "$inc" } else { "$mul" };
    Ok(Some(match old {
        None if inc => v.clone(),
        None => expr::multiply(&v.el(), &El { t: I32, key: b"", v: &[0; 4] }),
        Some(e) if e.is_num() => {
            let r = if inc { expr::add(&e, &v.el()) } else { expr::multiply(&e, &v.el()) };
            if r.t == DOUBLE && e.is_int() && v.el().is_int() {
                return bad(format!("Failed to apply {name} operations to current value ((Number{}){}) for document {}", if e.t == I32 { "Int" } else { "Long" }, show::json(&e), cx.id()));
            }
            // -0.0 and 1.0 stay as they are when nothing is added
            if r.t == e.t && (r.t == DOUBLE && r.el().as_f64() == e.as_f64() || r.t == DEC && !e.as_f64().is_nan() && r.el().cmp(&e).is_eq()) {
                return Ok(Some(V::new(e.t, e.v)));
            }
            if r.el().as_f64().is_nan() {
                cx.forced.set(true); // NaN is not even the same as itself
            }
            r
        }
        Some(e) => {
            return err(TYPE, format!("Cannot apply {name} to a value of non-numeric type. {} has the field '{}' of non-numeric type {}", cx.id(), text(e.key), type_name(e.t)));
        }
    }))
}
/// $bit.
fn bits(ops: &[(u8, i64, bool)], cx: &Cx, old: Option<El>) -> Res<Option<V<'static>>> {
    let (mut i, mut long) = match old {
        None => (0, false),
        Some(e) if e.is_int() => (e.as_i64().unwrap(), e.t == I64),
        Some(e) => {
            let id = get(cx.root, b"_id").map_or("INVALID-MUTABLE-ELEMENT".into(), |i| shown(&i));
            return bad(format!("Cannot apply $bit to a value of non-integral type.{id} has the field {} of non-integer type {}", text(e.key), type_name(e.t)));
        }
    };
    for (k, x, l) in ops {
        long |= l;
        i = match k {
            0 => i & x,
            1 => i | x,
            _ => i ^ x,
        };
    }
    Ok(Some(if long { V::i64(i) } else { V::i32(i as i32) }))
}
fn push(each: &[V<'static>], slice: Option<i64>, sort: Option<&SortSpec>, pos: Option<i64>, cx: &Cx, old: Option<El>, way: &Way) -> Res<Option<V<'static>>> {
    let mut v = match items_of(old) {
        Ok(v) => v,
        Err(t) => return bad(format!("The field '{}' must be an array but is of type {t} in document {}", way.path(), cx.id())),
    };
    if !each.is_empty() || sort.is_some() && !v.is_empty() {
        cx.forced.set(true);
    } else if sort.is_some() {
        cx.named.set(true); // sorting nothing is no change, but an update that also does something else tells of it
    }
    let at = match pos {
        None => v.len(),
        Some(p) if p < 0 => (v.len() as i64 + p).max(0) as usize,
        Some(p) => (p as usize).min(v.len()),
    };
    v.splice(at..at, each.iter().map(V::el));
    if let Some(s) = sort {
        v = sorting::sorted(v, s);
    }
    match slice {
        Some(n) if n >= 0 => v.truncate(n as usize),
        Some(n) => drop(v.drain(..v.len().saturating_sub(n.unsigned_abs() as usize))),
        None => {}
    }
    Ok(Some(V::array(v.into_iter().map(V::of))))
}
fn add_to_set(each: &[V<'static>], old: Option<El>, way: &Way) -> Res<Option<V<'static>>> {
    let mut v = match items_of(old) {
        Ok(v) => v,
        Err(t) => return bad(format!("Cannot apply $addToSet to non-array field. Field named '{}' has non-array type {t}", text(old.map_or(way.key, |e| e.key)))),
    };
    let n = v.len();
    if each.len() < 16 {
        for x in each {
            work::spend(v.len())?;
            if !v.iter().any(|y| y.same(&x.el())) {
                v.push(x.el());
            }
        }
    } else {
        work::spend(n + each.len())?;
        let mut seen: HashMap<u64, Vec<usize>> = HashMap::new();
        v.iter().enumerate().for_each(|(i, y)| seen.entry(y.hash()).or_default().push(i));
        for x in each {
            let same = seen.entry(x.el().hash()).or_default();
            if !same.iter().any(|&i| v[i].same(&x.el())) {
                same.push(v.len());
                v.push(x.el());
            }
        }
    }
    Ok(Some(match old {
        Some(e) if v.len() == n => V::new(e.t, e.v),
        _ => V::array(v.into_iter().map(V::of)),
    }))
}
/// The array without the items that `takes` names.
fn pull(old: Option<El>, takes: impl Fn(&El) -> bool) -> Res<Option<V<'static>>> {
    // an $unset of the same array item under another spelling (a.0, a.00) has taken it away
    let Some(e) = old else { return Ok(None) };
    let Ok(mut v) = items_of(old) else { return bad("Cannot apply $pull to a non-array value") };
    let n = v.len();
    v.retain(|x| !takes(x));
    Ok(Some(if v.len() == n { V::new(e.t, e.v) } else { V::array(v.into_iter().map(V::of)) }))
}
fn pull_all(list: &[V<'static>], old: Option<El>) -> Res<Option<V<'static>>> {
    if let Ok(items) = items_of(old) && old.is_some() {
        work::spend(items.len() + list.len())?;
    }
    let list = V::array(list.iter().map(|y| V::of(y.el())));
    let all = Index::of(&list.b);
    pull(old, |x| all.has(&list.b, x))
}

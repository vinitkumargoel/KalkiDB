//! A $group that needs no more than the first and the last document of each group, where an index has those side by side: it is given the
//! documents in the order of that index, and the cursor passes over all between (`Cursor::leap`).
use crate::base::err::*;
use crate::engine::{exec::{Query, in_order}, plan::{after, filter_fields, orderly}};
use crate::language::{acc::{AccDef, Op}, expr::{Ex, SortSpec}, query::{M, Path}};
use crate::pipeline::{env::Env, groups::Key, reads::ends_only, stage::Stage};
use crate::storage::{index::Index, spec::Kind, store::Coll};

/// An index is read from group to group only where there are so many times as many documents: to find the next one takes about as long as to
/// read so many of a column.
const EACH: usize = 1000;

/// The path of the field that the groups are made by.
fn path_of(key: &Key) -> Option<String> {
    let (Key::Ex(Ex::Path(None, p)) | Key::Field(_, Ex::Path(None, p))) = key else { return None };
    path(p)
}
fn path(p: &[Box<[u8]>]) -> Option<String> {
    let all = p.iter().map(|s| std::str::from_utf8(s).ok()).collect::<Option<Vec<_>>>()?;
    Some(all.join(".")).filter(|s| !s.is_empty())
}
/// This order for the groups, and in each of them the other one, or its reverse.
fn grouped(by: &str, down: bool, rest: &SortSpec, turned: bool) -> SortSpec {
    std::iter::once((Path::new(by), down)).chain(rest.iter().filter(|(p, _)| p.s != by).map(|(p, d)| (p.clone(), *d != turned))).collect()
}
fn plain(s: &SortSpec) -> bool {
    !s.iter().any(|(p, _)| p.s.starts_with('\0') || p.numbered())
}
/// May a filter be left to the ranges of an index that begins with this field?
fn about(m: &M, by: &str) -> bool {
    let mut all = vec![];
    !m.has_expr() && filter_fields(m, &mut all) && all.iter().all(|p| p == by)
}
/// May the documents be read in this order or its reverse, whichever there is, for groups by this field? Not with arrays, which stand by their
/// least item in one and by their greatest in the other. And not where equal values may look different, as the first one names the group.
fn turns(c: &Coll, by: &str, order: &SortSpec) -> Res<bool> {
    let d = c.look()?;
    let at = |i: &Index, p: &str| i.def.key.iter().position(|k| k.0.s == p);
    Ok(d.ready().any(|i| orderly(i, order) && order.iter().all(|(p, _)| at(i, &p.s).is_some()) && at(i, by).is_some_and(|n| i.readable(n, false).is_some())))
}
/// Are there many documents for each value of this field? An index that begins with it tells.
fn few_groups(c: &Coll, by: &str) -> Res<bool> {
    let d = c.look()?;
    let Some(i) = d.ready().find(|i| matches!(i.def.kind, Kind::Plain) && !i.cut && i.def.key[0].0.s == by) else { return Ok(false) };
    let (mut key, mut from) = (vec![], vec![]);
    for _ in 0..(i.tree.len / EACH).min(1000) {
        if !i.tree.read(i.tree.seek(&from), &mut key) {
            return Ok(true);
        }
        let Some(n) = i.first_fields(&key, 1) else { return Ok(false) };
        key.truncate(n);
        from = after(&key);
    }
    Ok(false)
}
/// Where a $sort asks for the documents of each group in an order that an index has only backwards, or for an order of all that only
/// counts within the groups: asks for what the index has. `$first` and `$last` change places then.
pub(super) fn turn(env: &mut Env, c: &Coll, stages: &mut [Stage], q: &mut Query) -> Res<()> {
    let Some(Stage::Group(key, accs)) = stages.first_mut() else { return Ok(()) };
    if q.sort.is_empty() || (q.skip, q.limit, q.asks) != (0, 0, 0) || !plain(&q.sort) || ends_only(key, accs).is_none() {
        return Ok(());
    }
    let Some(by) = path_of(key).filter(|p| about(&q.filter, p)) else { return Ok(()) };
    let leads = q.sort[0].0.s == by;
    let down = leads && q.sort[0].1;
    if Path::new(&by).numbered() || grouped(&by, down, &q.sort, false).len() < 2 || in_order(c, q, &q.sort, env.run)? || !leads && !few_groups(c, &by)? {
        return Ok(());
    }
    let same = grouped(&by, down, &q.sort, false);
    if in_order(c, q, &same, env.run)? {
        q.sort = same;
        return Ok(());
    }
    let turned = grouped(&by, down, &q.sort, true);
    let mut other = accs.clone();
    other.iter_mut().for_each(|a| a.op = if a.op == Op::First { Op::Last } else { Op::First });
    if ends_only(key, &other).is_some() && turns(c, &by, &turned)? && in_order(c, q, &turned, env.run)? {
        (q.sort, *accs) = (turned, other);
    }
    Ok(())
}
/// The order in which a $group without a $sort before it finds all it wants in the first and the last document of each group.
fn wants(c: &Coll, accs: &[AccDef]) -> Option<SortSpec> {
    let whole = |e: &Ex| matches!(e, Ex::Path(None, p) if p.is_empty());
    // (several fields are asked for as an array)
    let calm = |e: &Ex| match e {
        Ex::Arr(v) => v.iter().all(Ex::safe),
        e => e.safe() || whole(e),
    };
    let first = accs.first()?;
    if matches!(first.op, Op::Top | Op::Bottom) {
        let same = |a: &AccDef| a.op == first.op && a.sort.len() == first.sort.len() && a.sort.iter().zip(&first.sort).all(|(x, y)| x.0.s == y.0.s && x.1 == y.1);
        return accs.iter().all(|a| same(a) && calm(&a.arg)).then(|| first.sort.clone());
    }
    // every measurement has a time, and no two that are equal look different
    let time = c.options().series.as_ref()?.time.clone();
    let of_time = |a: &AccDef| matches!(a.op, Op::Min | Op::Max) && matches!(&a.arg, Ex::Path(None, p) if path(p).is_some_and(|p| p == time));
    accs.iter().all(of_time).then(|| vec![(Path::new(&time), false)])
}
/// Asks for the order of an index that has the groups one after another, each with what the $group wants at its ends. Gives the field
/// that the groups are made by.
pub(super) fn seek(env: &mut Env, c: &Coll, stages: &[Stage], q: &mut Query) -> Res<Option<String>> {
    let Some(Stage::Group(key, accs)) = stages.first() else { return Ok(None) };
    // (in a snapshot all documents are read for an order)
    if !q.sort.is_empty() || (q.skip, q.limit, q.asks) != (0, 0, 0) || env.run.view.is_some() {
        return Ok(None);
    }
    let Some(by) = path_of(key).filter(|p| about(&q.filter, p) && !Path::new(p).numbered()) else { return Ok(None) };
    let Some(order) = wants(c, accs).filter(plain) else { return Ok(None) };
    if grouped(&by, false, &order, false).len() < 2 || !few_groups(c, &by)? {
        return Ok(None);
    }
    for turned in [false, true] {
        let order = grouped(&by, false, &order, turned);
        if (!turned || turns(c, &by, &order)?) && in_order(c, q, &order, env.run)? {
            q.sort = order;
            return Ok(Some(by));
        }
    }
    Ok(None)
}

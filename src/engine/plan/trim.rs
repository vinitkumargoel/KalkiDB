//! Leaving out keys that no branch of an `$or` can match.
use crate::storage::index::bounds::{Iv, Range, both, bounds};
use crate::engine::plan::candidate::Cand;
use crate::engine::plan::conditions::{Pred, preds};
use crate::language::query::{M, P};
use crate::storage::index::MAX_KEY;
use crate::storage::spec::Kind;

/// Where the matches lie in an index that is read for its order, when each branch of an $or says something of the next field of
/// its keys, as in the usual way to ask for the next page: {$or: [{a: {$gt: x}}, {a: x, _id: {$gt: y}}]}. Gives that field, what
/// all branches together allow it to be, and the ranges. This only leaves out keys that no match has, so it changes no choice
/// between plans. Not for fields with arrays, whose items may meet different branches.
pub(super) fn trim(c: &Cand, all: &[M]) -> Option<(usize, Vec<Iv>, Vec<Range>)> {
    let i = c.i;
    if !matches!(i.def.kind, Kind::Plain) || i.cut || c.skip > 0 || c.ranges.is_empty() || !all.iter().any(|m| matches!(m, M::Or(_))) {
        return None;
    }
    let mut before = vec![];
    let mut n = 0;
    while let Some([x]) = c.fields.get(n)?.as_deref()
        && x.is_point()
    {
        before.extend(x.range(i.def.key[n].1).0);
        n += 1;
    }
    let (path, desc) = i.def.key.get(n)?;
    if c.bound > n + 1 || before.len() > MAX_KEY / 2 || i.arrays.get(n).is_some_and(|a| *a != 0) || path.numbered() {
        return None;
    }
    let few = |p: &Pred| !matches!(p.p, P::In(v, _) if v.len() > 100);
    let branch = |m: &M| {
        let mut ps = vec![];
        preds(m.conjuncts(), &mut ps);
        ps.iter().filter(|p| p.path == path.s && p.elem.is_none() && few(p)).filter_map(|p| bounds(p.p, i.def.rule)).reduce(|a, b| both(a, &b))
    };
    // A page is asked for with a few branches, and to look at very many would take longer than it may save. One $or will do: what
    // several allow together can be as many ranges as there are ways to take one branch of each.
    let ors = all.iter().filter_map(|m| if let M::Or(v) = m { Some(v) } else { None }).filter(|v| v.len() <= 100);
    let mut allowed = ors.filter_map(|v| {
        let mut iv = vec![];
        for b in v {
            iv.extend(branch(b)?);
            if iv.len() > 1000 {
                return None;
            }
        }
        Some(iv)
    });
    let allowed = allowed.next()?;
    let iv = match &c.fields[n] {
        Some(own) if own.len() * allowed.len() > 1000 => return None,
        Some(own) => both(own.clone(), &allowed),
        None => allowed,
    };
    if iv.is_empty() {
        return None;
    }
    let mut ranges: Vec<Range> = vec![];
    let mut each: Vec<Range> = iv.iter().map(|x| x.range(*desc)).collect();
    each.sort();
    for (lo, hi) in each {
        if lo.len().max(hi.len()) > MAX_KEY / 2 {
            return None; // longer ones would have to be cut as the keys are
        }
        let (lo, hi) = ([&before[..], &lo].concat(), [&before[..], &hi].concat());
        match ranges.last_mut() {
            Some(l) if lo <= l.1 => l.1 = hi.max(std::mem::take(&mut l.1)),
            _ => ranges.push((lo, hi)),
        }
    }
    Some((n, iv, ranges))
}

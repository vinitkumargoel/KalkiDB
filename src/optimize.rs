//! Moves and drops stages before a pipeline runs, so that less has to be done. What MongoDB leaves out makes no errors
//! either, so this also decides whether some mistakes in the data are noticed.
use crate::agg::{Key, Stage};
use crate::query::M;

pub fn optimize(v: &mut Vec<Stage>) {
    for s in v.iter_mut() {
        s.inner_mut().into_iter().for_each(optimize);
    }
    // each filter moves as far to the front as it can; the parts that cannot stay behind
    for i in 1..v.len() {
        let mut i = i;
        while i > 0 && matches!(v[i], Stage::Match(_)) && forward(v, i) {
            i -= 1;
        }
    }
    v.retain(|s| !matches!(s, Stage::Match(M::True)));
    unneeded(v);
}
/// Swaps the filter at i, or a part of it, with the stage before it. False when all of it has to stay.
fn forward(v: &mut Vec<Stage>, i: usize) -> bool {
    let Stage::Match(m) = &v[i] else { return false };
    let (go, stay): (Vec<M>, Vec<M>) = parts(m).into_iter().partition(|m| passes(m, &v[i - 1]));
    if go.is_empty() {
        return false;
    }
    let m = if go.len() == 1 { go.into_iter().next().unwrap_or(M::True) } else { M::And(go) };
    if let Stage::Union(_, p, far) = &mut v[i - 1] {
        if far.is_some() {
            return false; // that part goes to the shards as it was given
        }
        p.push(Stage::Match(m.clone()));
        optimize(p);
    }
    v[i] = Stage::Match(if stay.is_empty() { M::True } else { M::And(stay) });
    v.insert(i - 1, Stage::Match(m));
    // what is left of the filter is where the old one was; the stage in between has moved back
    if matches!(v[i + 1], Stage::Match(M::True)) {
        v.remove(i + 1);
    }
    true
}
fn parts(m: &M) -> Vec<M> {
    match m {
        M::And(v) => v.iter().flat_map(parts).collect(),
        m => vec![m.clone()],
    }
}
/// Is the filter's answer the same before the stage?
fn passes(m: &M, s: &Stage) -> bool {
    let mut paths = vec![];
    if !reads(m, &mut paths) {
        return matches!(s, Stage::Sort(_)) && !matches!(m, M::Near(_) | M::Sample(_));
    }
    // what is written below a field may replace an array or a value there, and with it all of its other fields
    let free = |written: &str| !paths.iter().any(|p| p.split('.').next() == written.split('.').next());
    match s {
        Stage::Sort(_) | Stage::Union(..) => true,
        Stage::Project(p) => paths.iter().all(|x| p.keeps(x)),
        Stage::Unwind { path, index, .. } => !paths.iter().any(|p| meet(p, &path.s)) && index.as_ref().is_none_or(|p| free(&p.s)),
        Stage::Lookup(l) => free(&l.to.s),
        Stage::Step(s) => s.writes().is_some_and(free),
        _ => false,
    }
}
/// Is one path the other or below it?
pub fn meet(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() < b.len() { (a, b) } else { (b, a) };
    long.strip_prefix(short).is_some_and(|r| r.is_empty() || r.starts_with('.'))
}
/// Adds the paths a filter reads. False: it may read others too.
fn reads(m: &M, out: &mut Vec<String>) -> bool {
    match m {
        M::True | M::False => true,
        M::And(v) | M::Or(v) => v.iter().all(|m| reads(m, out)),
        M::Not(m) => reads(m, out),
        M::Path(p, _) => {
            out.push(p.s.clone());
            true
        }
        M::Expr(e) => e.deps(out),
        _ => false,
    }
}
/// Drops what is computed for nobody.
fn unneeded(v: &mut Vec<Stage>) {
    let Some(end) = v.iter().position(|s| matches!(s, Stage::Count(_) | Stage::Group(..))) else { return };
    let mut need = vec![];
    match &v[end] {
        Stage::Group(k, a) if !(k.deps(&mut need) && a.iter().all(|a| a.deps(&mut need))) => return,
        Stage::Group(Key::Ex(_), _) | Stage::Count(_) if need.is_empty() => {
            // only the number of documents counts
            let from = v[..end].iter().rposition(|s| !matches!(s, Stage::Project(_) | Stage::Root(..) | Stage::Limit(_) | Stage::Skip(_))).map_or(0, |i| i + 1);
            for i in (from..end).rev() {
                if matches!(v[i], Stage::Project(_) | Stage::Root(..)) {
                    v.remove(i);
                }
            }
        }
        _ => {
            if let Some(Stage::Project(p)) = end.checked_sub(1).map(|i| &mut v[i]) {
                p.prune(&need);
            }
        }
    }
}

//! What a pipeline reads of the documents it is given, and whether their order matters to it.
use crate::base::err::*;
use crate::language::{acc::AccDef, expr::Ex, query::M};
use crate::pipeline::{groups::Key, pipe::most, stage::Stage, stages::{sample::Sample, unwind::Unwind, window::Window}};

/// Does a $sort take the documents straight from the collection? It may write what it has to disk, with no lock held.
pub(super) fn sorts(stages: &[Stage]) -> bool {
    // stages that take everything before they give anything give it when no lock is held any more
    let takes = |s: &Stage| matches!(s, Stage::Sort(_) | Stage::Group(..) | Stage::Count(_)) || s.step::<Window>().is_some() || s.step::<Sample>().is_some();
    stages.iter().position(takes).is_some_and(|i| matches!(stages[i], Stage::Sort(_)) && !(1..10_000).contains(&most(&stages[i + 1..])))
}
/// Fields the pipeline reads from the documents it is given; None when it may need them whole. With `unwind` it looks past
/// that stage too, which an index can't stand in for.
pub(super) fn deps(v: &[Stage], unwind: bool) -> Option<Vec<String>> {
    let mut o = vec![];
    for s in v {
        match s {
            Stage::Limit(_) | Stage::Skip(_) => {}
            Stage::Count(_) => return Some(o),
            Stage::Match(m) => {
                if !crate::engine::plan::filter_fields(m, &mut o) {
                    return None;
                }
            }
            Stage::Sort(s) => o.extend(s.iter().map(|x| x.0.s.clone())),
            Stage::Unwind(Unwind { path, .. }) if unwind => o.push(path.s.clone()),
            Stage::Project(p) => return p.deps(&mut o).then_some(o),
            Stage::Group(k, a) => {
                let ok = k.deps(&mut o);
                return (ok && a.iter().all(|a| a.deps(&mut o))).then_some(o);
            }
            Stage::Step(s) => return s.deps(&mut o).then_some(o),
            _ => return None,
        }
    }
    None
}
/// The names that documents have to keep for these stages, if not all.
pub(super) fn few(v: &[Stage]) -> Option<Vec<String>> {
    let v = deps(v, true).or_else(|| crate::pipeline::optimize::wanted_past_joins(v))?;
    Some(v.iter().map(|p| p.split('.').next().unwrap_or("").to_string()).collect())
}
/// Does some index have all of these fields?
pub(super) fn held_by_index(c: &crate::storage::store::Coll, fields: Option<Vec<String>>) -> Res<bool> {
    let Some(f) = fields else { return Ok(false) };
    Ok(c.look()?.idx.iter().any(|i| f.iter().all(|f| i.def.key.iter().any(|(p, _)| p.s == *f))))
}
/// For a $group by a field that only looks at the first document of each group, or at the first and the last: that field, and
/// whether the last one counts. What it reads of the others must not be an error, for they may be passed over.
pub(super) fn ends_only(key: &Key, accs: &[AccDef]) -> Option<(String, bool)> {
    use crate::language::acc::Op::{First, Last};
    let (Key::Ex(Ex::Path(None, p)) | Key::Field(_, Ex::Path(None, p))) = key else { return None };
    if p.is_empty() || !accs.iter().all(|a| a.op == First || a.op == Last && (a.arg.safe() || matches!(&a.arg, Ex::Path(None, p) if p.is_empty()))) {
        return None;
    }
    let path = p.iter().map(|s| std::str::from_utf8(s).ok()).collect::<Option<Vec<_>>>()?.join(".");
    Some((path, accs.iter().any(|a| a.op == Last)))
}
/// Is the result the same whatever the order of the documents is?
pub(super) fn any_order(v: &[Stage]) -> bool {
    for s in v {
        match s {
            Stage::Match(_) | Stage::Project(_) | Stage::Unwind(Unwind { index: None, .. }) => {}
            Stage::Count(_) => return true,
            Stage::Group(_, a) => return a.iter().all(|a| matches!(a.op, crate::language::acc::Op::Sum | crate::language::acc::Op::Avg | crate::language::acc::Op::Min | crate::language::acc::Op::Max)),
            _ => return false,
        }
    }
    false
}
/// Is there JavaScript in a filter?
pub(super) fn scripts(m: &M) -> bool {
    m.any(&|m| match m {
        M::Expr(e) => e.scripts(),
        M::Where(_) | M::Schema(_) | M::Text(_) | M::Near(_) => true,
        _ => false,
    })
}

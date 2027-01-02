//! Moves and drops stages before a pipeline runs, so that less has to be done. What MongoDB leaves out makes no errors
//! either, so this also decides whether some mistakes in the data are noticed.
use crate::pipeline::{groups::Key, stage::Stage, stages::{lookup::Lookup, union::Union, unwind::Unwind, window::Window}};
use crate::types::{bson::*, collation};
use crate::language::{expr::{Ex, SortSpec, updates}, logic::Rel, project::{Proj, keep_places}, query::{M, P, Path, meet}};

pub fn optimize(v: &mut Vec<Stage>) {
    for s in v.iter_mut() {
        s.inner_mut().into_iter().for_each(optimize);
        if let Stage::Match(m) = s {
            *m = std::mem::replace(m, M::True).tidy();
        }
    }
    // documents are put in order before arrays make more of them
    for i in 1..v.len() {
        let mut i = i;
        while let [rest @ .., Stage::Unwind(Unwind { path, index, .. }), Stage::Sort(by)] = &v[..=i]
            && !matches!(rest, [.., Stage::Lookup(l)] if l.to == *path) // those two are one stage in MongoDB, see order_after_joins
            && passes_unwind(by, path, index)
        {
            v.swap(i - 1, i);
            i -= 1;
        }
    }
    // each filter moves as far to the front as it can; the parts that cannot stay behind
    for i in 1..v.len() {
        advance(v, i);
    }
    ahead_of_copies(v);
    ahead_of_redact(v);
    v.retain(|s| !matches!(s, Stage::Match(M::True) | Stage::Skip(0)));
    let mut moved = false;
    for i in 1..v.len() {
        let mut i = i;
        while i > 0 && swaps(&v[i - 1], &v[i]) {
            v.swap(i - 1, i);
            i -= 1;
            moved = true;
        }
    }
    if moved {
        // what they stood in the way of
        for i in 1..v.len() {
            advance(v, i);
        }
        v.retain(|s| !matches!(s, Stage::Match(M::True)));
    }
    // an order that another one follows
    for i in (1..v.len()).rev() {
        let sorts = match &v[i] {
            Stage::Sort(_) => true,
            // for MongoDB, a computed partition is one more stage in between
            s => s.step().is_some_and(|w: &Window| matches!(w.by, Ex::Path(None, _)) || !w.sort.is_empty() && matches!(w.by, Ex::Const(_))),
        };
        if sorts && matches!(v[i - 1], Stage::Sort(_)) {
            v.remove(i - 1);
        }
    }
    unneeded(v);
    if !updates() {
        narrow(v);
    }
    places(v);
}
/// Fields that a stage takes away and a later one sets again come back where they were.
fn places(v: &mut [Stage]) {
    // a new document may have fields without a value too
    for i in 0..v.len() {
        let (here, after) = v.split_at_mut(i + 1);
        if let Stage::Root(Ex::Obj(f), _) = &mut here[i] {
            let mut set = vec![];
            after.iter().for_each(|s| if let Stage::Project(p) = s { _ = p.computed(&mut set) });
            if set.iter().any(|p| f.iter().any(|x| *x.0 == *head(p).as_bytes())) {
                here[i] = Stage::Project(Proj::made_of(std::mem::take(f)));
            }
        }
    }
    let (mut run, mut other) = (vec![], false);
    for s in v {
        match s {
            // What is hidden from somebody must not come back, and neither must the place where it was: that tells that it was there.
            Stage::Project(p) if p.hides() => {
                keep_places(&mut std::mem::take(&mut run));
                other = true;
            }
            Stage::Project(p) => run.push((std::mem::take(&mut other), p)),
            Stage::Match(_) | Stage::Sort(_) | Stage::Limit(_) | Stage::Skip(_) => {}
            Stage::Unwind(_) | Stage::Lookup(_) => other = true,
            s if s.step::<Window>().is_some() => other = true,
            Stage::Step(s) if s.writes().is_some() => other = true,
            Stage::Root(e, _) => other |= !matches!(e, Ex::Path(None, p) if p.is_empty()),
            // it makes documents of its own, or holds on to them
            _ => {
                keep_places(&mut std::mem::take(&mut run));
                other = true;
            }
        }
    }
    keep_places(&mut run);
}
/// May this order be made before the $unwind? Documents made of the same one stay together then, as it finds the same in each.
fn passes_unwind(by: &SortSpec, path: &Path, index: &Option<Path>) -> bool {
    !by.iter().any(|(p, _)| p.s.starts_with('\0') || p.placed() || meet(&p.s, &path.s) || index.as_ref().is_some_and(|x| head(&p.s) == head(&x.s)))
}
/// The order that a $limit takes the first documents of, and how many joins, some with the $unwind of what they add, stand before
/// it and nothing else. Made first by an index, only what the $limit wants is joined. MongoDB joins first, so nothing may be able
/// to fail that would then be done for fewer documents, or for more.
pub fn order_after_joins(v: &[Stage]) -> Option<(usize, &SortSpec)> {
    let at = v.iter().position(|s| matches!(s, Stage::Sort(_)))?;
    let Stage::Sort(by) = &v[at] else { return None };
    // two arrays cannot be sorted by, also in a document that a join drops; an _id is none
    let single = by.iter().filter(|(p, _)| p.s != "_id").count() <= 1;
    if !single || !matches!(v[at + 1..], [Stage::Limit(_), ..] | [Stage::Skip(_), Stage::Limit(_), ..]) {
        return None;
    }
    let (mut i, mut joined) = (at, false);
    while i > 0 {
        i -= match &v[..i] {
            [.., Stage::Lookup(l), Stage::Unwind(Unwind { path, index, .. })] if l.to == *path && passes_unwind(by, path, index) && passes_lookup(by, l) => {
                joined = true;
                2
            }
            [.., Stage::Unwind(Unwind { path, index, .. })] if passes_unwind(by, path, index) => 1,
            [.., Stage::Lookup(l)] if passes_lookup(by, l) => 1,
            _ => return None,
        };
    }
    joined.then_some((at, by))
}
fn passes_lookup(by: &SortSpec, l: &Lookup) -> bool {
    l.far.is_none() && sound(l) && !by.iter().any(|(p, _)| p.s.starts_with('\0') || head(&p.s) == head(&l.to.s))
}
/// Can a $lookup not fail because of what is in the documents?
fn sound(l: &Lookup) -> bool {
    let stage = |s: &Stage| match s {
        Stage::Match(m) => !m.any(&|m| match m {
            M::Expr(e) => !calm(e),
            M::Where(_) => true,
            _ => false,
        }),
        Stage::Project(p) => p.safe(),
        Stage::Sort(by) => by.len() == 1 && !by[0].0.placed(),
        Stage::Limit(_) | Stage::Skip(_) => true,
        _ => false,
    };
    l.lets.iter().map(|x| &x.1).chain(&l.spare).all(calm) && l.pipe.iter().all(stage)
}
/// Can it never fail? As `Ex::safe`, also with the variables that a $lookup gives.
fn calm(e: &Ex) -> bool {
    match e {
        Ex::Path(..) => true,
        Ex::Compare(..) | Ex::And(_) | Ex::Or(_) => e.parts().into_iter().all(calm),
        e => e.safe(),
    }
}
fn advance(v: &mut Vec<Stage>, mut i: usize) {
    while i > 0 && matches!(v[i], Stage::Match(_)) && forward(v, i) {
        i -= 1;
    }
}
/// Does it give one document for each it gets?
fn one_each(s: &Stage) -> bool {
    match s {
        Stage::Project(_) | Stage::Root(..) | Stage::Lookup(_) => true,
        Stage::Step(s) => s.writes().is_some(),
        _ => false,
    }
}
/// May the second of two stages go first? With an order, a skip or a limit in front there is less for the other to do.
fn swaps(first: &Stage, s: &Stage) -> bool {
    let to = match first {
        Stage::Lookup(l) => Some(&l.to.s[..]),
        Stage::Step(s) => s.writes(),
        _ => None,
    };
    match s {
        Stage::Skip(_) | Stage::Limit(_) => one_each(first),
        Stage::Sort(by) => to.is_some_and(|to| !by.iter().any(|(p, _)| p.s.starts_with('\0') || head(&p.s) == head(to))),
        _ => false,
    }
}
/// Lets the $sort and $limit behind the projections that a pipeline begins with go first. Not past fields whose computing can
/// fail: MongoDB does that for all documents, so an error in one that is not among the first ones counts too.
pub fn order_first(v: &mut [Stage]) -> bool {
    let i = v.iter().take_while(|s| matches!(s, Stage::Project(_))).count();
    let (by, n) = match &v[i..] {
        [Stage::Sort(by), Stage::Limit(_), ..] => (by, 2),
        [Stage::Sort(by), Stage::Skip(_), Stage::Limit(_), ..] => (by, 3),
        _ => return false,
    };
    let free = |s: &Stage| matches!(s, Stage::Project(p) if p.safe() && by.iter().all(|(k, _)| !k.s.starts_with('\0') && p.keeps(&k.s)));
    if i == 0 || !v[..i].iter().all(free) {
        return false;
    }
    v[..i + n].rotate_left(i);
    true
}
/// Swaps the filter at i, or a part of it, with the stage before it. False when all of it has to stay.
fn forward(v: &mut Vec<Stage>, i: usize) -> bool {
    // One filter right behind another: together they are one, so that what holds up the first does not hold up the second. The
    // place of the second stays, with nothing to do.
    if let [.., Stage::Match(a), Stage::Match(b)] = &mut v[..=i] {
        if a.has_text() || matches!(b, M::True) {
            return false;
        }
        let mut both = parts(a);
        both.retain(|m| !matches!(m, M::True));
        both.extend(parts(b));
        (*a, *b) = (all(both), M::True);
        return true;
    }
    if matches!(v[i], Stage::Match(M::True)) {
        return false;
    }
    if let Some(moved) = joins(v, i) {
        return moved;
    }
    let Stage::Match(m) = &v[i] else { return false };
    // no work to save before it, and no index has the documents that are an error
    if matches!(v[i - 1], Stage::Root(..)) && v[..i - 1].iter().all(|s| matches!(s, Stage::Match(_))) {
        return false;
    }
    // MongoDB leaves the whole filter behind the $group then
    if matches!(&v[i - 1], Stage::Group(k, _) if !matches!(k, Key::Ex(Ex::Obj(_)))) && !typeless(m) {
        return false;
    }
    let (mut go, mut stay) = (vec![], vec![]);
    for m in parts(m) {
        match before(&m, &v[i - 1]) {
            Some(m) => go.push(m),
            None => stay.push(m),
        }
    }
    if go.is_empty() {
        return false;
    }
    let m = all(go);
    if let Some(Union { pipe, far, .. }) = v[i - 1].step_mut() {
        if far.is_some() {
            return false; // that part goes to the shards as it was given
        }
        pipe.push(Stage::Match(m.clone()));
        optimize(pipe);
    }
    v[i] = Stage::Match(all(stay));
    v.insert(i - 1, Stage::Match(m));
    // what is left of the filter is where the old one was; the stage in between has moved back
    if matches!(v[i + 1], Stage::Match(M::True)) {
        v.remove(i + 1);
    }
    true
}
/// A filter on documents that a $lookup and an $unwind have just added goes into the pipeline of the $lookup. Tells whether the rest
/// of it went on. None: nothing of it is about those.
fn joins(v: &mut Vec<Stage>, i: usize) -> Option<bool> {
    let [.., Stage::Lookup(l), Stage::Unwind(Unwind { path, index: None, keep: false }), Stage::Match(m)] = &mut v[..=i] else { return None };
    // what other shards add goes to them as it was given
    if *path != l.to || matches!(m, M::True) || l.far.is_some() {
        return None;
    }
    let below = |p: &str| p.strip_prefix(&path.s).and_then(|p| p.strip_prefix('.')).map(str::to_string);
    let (mut go, mut stay) = (vec![], vec![]);
    for m in parts(m) {
        match m.renamed(&below).filter(|_| !m.has_expr()) {
            Some(m) => go.push(m),
            None => stay.push(m),
        }
    }
    if go.is_empty() {
        return None;
    }
    inside(l, all(go));
    v[i] = Stage::Match(all(stay));
    // the rest may go on, as nothing is left to move here
    Some(forward(v, i))
}
fn inside(l: &mut Lookup, m: M) {
    l.pipe.push(Stage::Match(m));
    optimize(&mut l.pipe);
}
fn all(mut v: Vec<M>) -> M {
    match v.len() {
        0 => M::True,
        1 => v.remove(0),
        _ => M::And(v),
    }
}
fn parts(m: &M) -> Vec<M> {
    match m {
        M::And(v) => v.iter().flat_map(parts).collect(),
        m => vec![m.clone()],
    }
}
/// The filter to put before the stage in place of this one after it, if there is one.
fn before(m: &M, s: &Stage) -> Option<M> {
    let mut paths = vec![];
    if !reads(m, &mut paths) {
        return (matches!(s, Stage::Sort(_)) && !matches!(m, M::Near(_) | M::Sample(_))).then(|| m.clone());
    }
    // what is written below a field may replace an array or a value there, and with it all of its other fields
    let free = |written: &str| !paths.iter().any(|p| head(p) == head(written));
    let passes = match s {
        Stage::Sort(_) => true,
        Stage::Project(p) if matches!(m, M::Expr(_)) => return m.renamed(&|x| p.source(x)),
        Stage::Project(p) => return m.renamed(&|x| p.origin(x)),
        Stage::Unwind(Unwind { path, index, .. }) => !paths.iter().any(|p| meet(p, &path.s)) && index.as_ref().is_none_or(|p| free(&p.s)),
        Stage::Lookup(l) => free(&l.to.s),
        Stage::Step(p) => s.step::<Union>().is_some() || p.writes().is_some_and(free),
        Stage::Group(k, _) if by_value(m, !matches!(k, Key::Ex(Ex::Obj(_)))) => return m.renamed(&|x| key_path(k, x)),
        Stage::Root(e, _) if !m.has_expr() => {
            // documents without such a field have to come through, for they are an error
            let k = field(e)?;
            let m = m.renamed(&|x| Some(format!("{k}.{x}")))?;
            let is = |t: u8| M::Path(Path::new(k), P::Type(vec![t]));
            return Some(M::Or(vec![m, M::Not(Box::new(is(DOC))), is(ARRAY)]));
        }
        _ => false,
    };
    passes.then(|| m.clone())
}
/// The name in an expression that is nothing but a field of the document.
fn field(e: &Ex) -> Option<&str> {
    let Ex::Path(None, p) = e else { return None };
    if let [k] = &p[..] { std::str::from_utf8(k).ok() } else { None }
}
/// Where a path into what a $group makes comes from.
fn key_path(k: &Key, path: &str) -> Option<String> {
    let mut rest = path.strip_prefix("_id")?;
    let mut next = || {
        let (name, left) = rest.strip_prefix('.').map(|r| r.split_at(r.find('.').unwrap_or(r.len())))?;
        rest = left;
        Some(name.as_bytes())
    };
    let mut e = match k {
        Key::Field(n, e) => Some(e).filter(|_| next() == Some(&**n))?,
        Key::Ex(e) => e,
        Key::Bucket(..) => return None,
    };
    while let Ex::Obj(f) = e {
        let name = next()?;
        e = &f.iter().find(|x| *x.0 == *name)?.1;
    }
    let from = field(e)?;
    (rest.is_empty() || rest.starts_with('.')).then(|| format!("{from}{rest}"))
}
/// Is the answer the same for all values that a $group takes for one? `whole`: null and a missing field are one to it.
fn by_value(m: &M, whole: bool) -> bool {
    let scalar = |x: &Ex| matches!(x, Ex::Const(v) if !matches!(v.t, NULL | UNDEF | MISSING | ARRAY | DOC));
    match m {
        M::False => true,
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().all(|m| by_value(m, whole)),
        M::Not(m) => by_value(m, whole),
        M::Path(_, P::Elem(m)) => by_value(m, whole),
        M::Path(_, P::Exists | P::Type(_)) => !whole,
        M::Path(_, P::Geo(..)) => false,
        // texts that a collation takes for one may differ to a regular expression
        M::Path(_, P::Regex(..)) => collation::current().is_none(),
        M::Path(_, P::In(_, r)) => r.is_empty() || collation::current().is_none(),
        M::Path(..) => true,
        M::Expr(e) => match &**e {
            Ex::Compare(Rel::Eq | Rel::Gt | Rel::Gte | Rel::Lt | Rel::Lte, x) => matches!((&x[0], &x[1]), (Ex::Path(None, _), c) | (c, Ex::Path(None, _)) if scalar(c)),
            _ => false,
        },
        _ => false,
    }
}
/// Is there no test in it for the type of a field or for having it?
fn typeless(m: &M) -> bool {
    match m {
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().all(typeless),
        M::Not(m) | M::Path(_, P::Elem(m)) => typeless(m),
        M::Path(_, P::Exists | P::Type(_)) => false,
        _ => true,
    }
}
/// A filter for simple values of a field that is a copy of one further down. What it finds has them there too, where there may be
/// an index. But others may be found there as well, so it stays where it is.
fn ahead_of_copies(v: &mut Vec<Stage>) {
    let mut i = 1;
    while i < v.len() {
        // one that can fail has to get all documents, as in MongoDB
        if let [.., Stage::Project(p), Stage::Match(m)] = &mut v[..=i]
            && p.safe()
        {
            let found = parts(m).into_iter().filter_map(|m| Some((of_copy(&m, p)?, format!("{m:?}"))));
            let (go, names): (Vec<M>, Vec<String>) = found.filter(|x| !p.led.contains(&x.1)).unzip();
            if !go.is_empty() {
                p.led.extend(names);
                v.insert(i - 1, Stage::Match(all(go)));
                let n = v.len();
                advance(v, i - 1);
                i += 1 + v.len() - n;
            }
        }
        i += 1;
    }
}
/// What a filter for simple values behind such a projection says of the documents before it.
fn of_copy(m: &M, p: &Proj) -> Option<M> {
    let sure = |v: &V| !matches!(v.t, DOC | ARRAY | NULL | UNDEF | MISSING | MINKEY | MAXKEY);
    match m {
        M::And(v) => {
            let v: Vec<M> = v.iter().filter_map(|m| of_copy(m, p)).collect();
            (!v.is_empty()).then(|| all(v))
        }
        M::Or(v) => v.iter().map(|m| of_copy(m, p)).collect::<Option<Vec<M>>>().map(M::Or),
        M::Path(at, x) if !at.placed() => {
            let simple = match x {
                P::Cmp(_, v) => sure(v),
                P::In(v, _) => v.iter().all(sure),
                P::Mod(..) | P::Regex(..) | P::Bits(_) => true,
                _ => false,
            };
            simple.then(|| p.source(&at.s)).flatten().map(|s| M::Path(Path::new(&s), x.clone()))
        }
        _ => None,
    }
}
/// A $redact can only take away. So whatever a filter after it wants to find has to be there before it as well, and most
/// documents may not even get to it.
fn ahead_of_redact(v: &mut Vec<Stage>) {
    let mut i = 1;
    while i < v.len() {
        if let (Stage::Step(s), Stage::Match(m)) = (&v[i - 1], &v[i])
            && s.takes_away()
            && let Some(m) = there(m)
        {
            v.insert(i - 1, Stage::Match(m));
            i += 1;
            let n = v.len();
            advance(v, i - 2);
            // a part may have stayed behind
            i += v.len() - n;
        }
        i += 1;
    }
}
/// The part of a filter that only holds for documents with certain values in them.
fn there(m: &M) -> Option<M> {
    let sure = |v: &V| !matches!(v.t, DOC | ARRAY | NULL | UNDEF | MISSING);
    let one = |m: &M| match m {
        M::Path(at, p) if !at.placed() => match p {
            P::Cmp(_, v) => sure(v).then(|| m.clone()),
            P::In(v, _) => v.iter().all(sure).then(|| m.clone()),
            P::Type(_) | P::Mod(..) | P::Regex(..) | P::Bits(_) => Some(m.clone()),
            _ => None,
        },
        _ => None,
    };
    match m {
        M::And(v) => {
            let v: Vec<M> = v.iter().filter_map(there).collect();
            (!v.is_empty()).then(|| all(v))
        }
        M::Or(v) => v.iter().map(there).collect::<Option<Vec<M>>>().map(M::Or),
        M::Path(p, P::Elem(x)) if !p.placed() => there(x).map(|x| M::Path(p.clone(), P::Elem(Box::new(x)))),
        m => one(m),
    }
}
fn head(path: &str) -> &str {
    path.split('.').next().unwrap_or_default()
}
/// Adds the paths a filter reads. False: it may read others too.
fn reads(m: &M, out: &mut Vec<String>) -> bool {
    match m {
        M::True | M::False => true,
        M::And(v) | M::Or(v) | M::Xor(v) => v.iter().all(|m| reads(m, out)),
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
    // MongoDB leaves out a single projection whose errors would be seen, and works out everything of several
    let lone = v[..end].iter().filter(|s| matches!(s, Stage::Project(_) | Stage::Root(..))).count() == 1;
    let mut need = vec![];
    match &v[end] {
        Stage::Group(k, a) if !(k.deps(&mut need) && a.iter().all(|a| a.deps(&mut need))) => return,
        Stage::Group(Key::Ex(_), _) | Stage::Count(_) if need.is_empty() => {
            // only the number of documents counts
            let from = v[..end].iter().rposition(|s| !matches!(s, Stage::Project(_) | Stage::Root(..) | Stage::Limit(_) | Stage::Skip(_))).map_or(0, |i| i + 1);
            for i in (from..end).rev() {
                let idle = match &v[i] {
                    Stage::Project(p) => p.safe() || lone && p.idle(),
                    // anything else may turn out to be no document
                    Stage::Root(e, _) => matches!(e, Ex::Obj(_)) && e.safe(),
                    _ => false,
                };
                if !idle {
                    break; // it is given the documents, and may name in an error what the stages before it take out
                }
                v.remove(i);
            }
        }
        _ => {
            if let Some(Stage::Project(p)) = end.checked_sub(1).map(|i| &mut v[i]) {
                // when it passes on unchanged all that is read, nothing of it is left
                p.prune(&need, lone && need.iter().all(|n| p.keeps(n)));
            }
        }
    }
}
/// Fields of the documents given to these stages that they read, as far as MongoDB finds that out: None for all of them.
pub fn wanted(v: &[Stage]) -> Option<Vec<String>> {
    fields_read(v, false, usize::MAX)
}
/// The same with a $lookup among them, for documents that are there already.
pub fn wanted_past_joins(v: &[Stage]) -> Option<Vec<String>> {
    fields_read(v, true, usize::MAX)
}
/// `joins`: it looks past a $lookup too, which an index can't stand in for. More than `most` fields are as good as all.
fn fields_read(v: &[Stage], joins: bool, most: usize) -> Option<Vec<String>> {
    let (mut o, mut made): (Vec<String>, Vec<String>) = (vec![], vec![]);
    let top = |p: &str| p.split('.').next().unwrap_or_default().to_string();
    for s in v {
        let (mut r, mut new, mut last) = (vec![], vec![], false);
        let known = match s {
            Stage::Limit(_) | Stage::Skip(_) => true,
            Stage::Match(m) => reads(m, &mut r),
            Stage::Sort(s) => {
                r.extend(s.iter().map(|x| x.0.s.clone()));
                !r.iter().any(|p| p.starts_with('\0'))
            }
            Stage::Unwind(Unwind { path, index, .. }) => {
                r.push(path.s.clone());
                new.extend(index.iter().map(|p| p.s.clone()));
                true
            }
            Stage::Lookup(l) if joins && l.far.is_none() => {
                r.extend(l.local.iter().map(|p| p.s.clone()));
                new.push(l.to.s.clone());
                // its pipeline sees of these documents what the variables hold
                l.lets.iter().map(|x| &x.1).chain(&l.spare).all(|x| x.deps(&mut r))
            }
            Stage::Project(p) => {
                last = p.includes();
                p.computed(&mut new) && if last { p.deps(&mut r) } else { p.reads(&mut r) }
            }
            s if let Some(Window { by, sort, out, .. }) = s.step() => {
                r.extend(sort.iter().map(|x| x.0.s.clone()));
                new.extend(out.iter().map(|w| w.to.s.clone()));
                by.deps(&mut r) && out.iter().all(|w| w.acc.deps(&mut r) && w.key.deps(&mut r))
            }
            Stage::Group(k, a) => {
                last = true;
                k.deps(&mut r) && a.iter().all(|a| a.deps(&mut r))
            }
            Stage::Count(_) => {
                last = true;
                true
            }
            _ => false,
        };
        if !known {
            return None;
        }
        // of a dotted path the rest is still that of the document; and a field that is there already keeps its place, which also
        // tells what is computed first
        r.extend(new.iter().filter(|p| joins || p.contains('.')).cloned());
        for p in r.into_iter().map(|p| top(&p)) {
            if !made.contains(&p) && !o.contains(&p) {
                o.push(p);
            }
            // each name is compared with those before it, and a pipeline can have very many
            if o.len() + made.len() > most {
                return None;
            }
        }
        if last {
            return Some(o);
        }
        made.extend(new);
    }
    None
}
/// The few fields that a $group or $count wants, if stages before it would copy all others of each document. Only then is it
/// the same without them, as documents that are shown also show the order of their fields.
pub fn few(v: &[Stage]) -> Option<Proj> {
    let end = v.iter().position(|s| matches!(s, Stage::Group(..) | Stage::Count(_)))?;
    // the documents for an $unwind are put aside first
    let copies = |s: &Stage| matches!(s, Stage::Project(_) | Stage::Lookup(_) | Stage::Unwind(_));
    let includes = |s: &Stage| matches!(s, Stage::Project(p) if p.includes());
    if !v[..end].iter().any(copies) || v[..end].iter().any(includes) {
        return None;
    }
    let mut want = fields_read(v, true, 100)?;
    for s in &v[..end] {
        let Stage::Project(p) = s else { continue };
        let mut new = vec![];
        p.computed(&mut new);
        // a document's own order says which of two fields is worked out first, and so which error is met
        if new.len() > 1 && !p.safe() {
            want.extend(new.iter().map(|p| head(p).to_string()));
        }
    }
    want.sort();
    want.dedup();
    // with more of them an inclusion takes longer than it saves
    (want.len() < 16).then(|| Proj::only(&want))
}
/// Tells computed fields that take the place of others nobody reads, for MongoDB doesn't get those out of the collection:
/// the new ones then come last. Before windows, which hold all documents, the fields that nobody reads are dropped.
fn narrow(v: &mut Vec<Stage>) {
    let Some(mut want) = wanted(v) else { return };
    for i in 0..v.len() {
        match &mut v[i] {
            Stage::Project(p) => {
                p.move_last(&want);
                // what one stage has made keeps its place when the next one makes it anew
                if p.includes() || !p.computed(&mut want) {
                    return;
                }
            }
            s if s.step::<Window>().is_some() => {
                want.iter_mut().for_each(|p| p.truncate(head(p).len()));
                v.insert(i, Stage::Project(Proj::only(&want)));
                return;
            }
            Stage::Unwind(Unwind { index, .. }) => want.extend(index.iter().map(|p| p.s.clone())),
            Stage::Match(_) | Stage::Sort(_) | Stage::Limit(_) | Stage::Skip(_) => {}
            _ => return,
        }
    }
}

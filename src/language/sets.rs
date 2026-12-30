//! Operators that take arrays as sets, in which each value counts once and its place does not matter.
use crate::types::build::EMPTY_ARRAY;
use crate::base::hash::ByHash;
use crate::types::bson::*;
use crate::types::collation;
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex, failed};
use crate::language::ops::{Call, List, MANY, Op, joined, list};
use crate::base::work;
use std::cmp::Ordering;
use std::collections::hash_map::Entry;

pub const OPS: &[Op] = &[
    Op::lazy("$setUnion", |o, e| joined(o, e, collation::current().is_none()), union),
    Op::lazy("$setIntersection", |o, e| joined(o, e, collation::current().is_none()), intersection),
    Op::list("$setDifference", 2, 2, difference),
    Op::lazy("$setEquals", read_equals, equals),
    Op::lazy("$setIsSubset", read_subset, subset),
    Op::list("$anyElementTrue", 1, 1, |_, a| Ok(V::bool(items(17041, "$anyElementTrue", &a[0])?.any(|x| x.truthy())))),
    Op::list("$allElementsTrue", 1, 1, |_, a| Ok(V::bool(items(17040, "$allElementsTrue", &a[0])?.all(|x| x.truthy())))),
];
fn items<'x>(code: i32, name: &str, v: &'x V) -> Res<Iter<'x>> {
    if v.t == ARRAY { Ok(iter(&v.b)) } else { err(code, format!("{name}'s argument must be an array, but is {}", type_name(v.t))) }
}

/// Finds values in an array, quickly also when it is long. It holds their places only: the array comes along each time.
pub struct Index {
    at: Vec<(u32, u32, u8)>,
    find: Option<ByHash>,
}
impl Index {
    pub fn of(a: &[u8]) -> Index {
        const FEW: usize = 12;
        let start = a.as_ptr() as usize;
        let at: Vec<_> = iter(a).map(|x| ((x.v.as_ptr() as usize - start) as u32, x.v.len() as u32, x.t)).collect();
        let mut i = Index { at, find: None };
        if i.at.len() > FEW {
            let mut m = ByHash::default();
            for n in 0..i.at.len() {
                if let Entry::Vacant(e) = m.entry(i.item(a, n).hash()) {
                    e.insert(n as u32);
                }
            }
            i.find = Some(m);
        }
        i
    }
    fn item<'x>(&self, a: &'x [u8], n: usize) -> El<'x> {
        let (from, len, t) = self.at[n];
        El { t, key: b"", v: &a[from as usize..][..len as usize] }
    }
    /// The first place of a value.
    pub fn place(&self, a: &[u8], x: &El) -> Option<usize> {
        let slow = || (0..self.at.len()).find(|n| self.item(a, *n).same(x));
        let Some(m) = &self.find else { return slow() };
        // two values with one hash are next to impossible, but must not be taken for one
        m.get(&x.hash()).map(|n| *n as usize).and_then(|n| if self.item(a, n).same(x) { Some(n) } else { slow() })
    }
    pub fn has(&self, a: &[u8], x: &El) -> bool {
        self.place(a, x).is_some()
    }
}
/// The values of an array in order, the first of those that are equal.
fn distinct(mut v: Vec<El>) -> Vec<El> {
    v.sort_by(|a, b| a.cmp(b));
    v.dedup_by(|b, a| a.same(b));
    v
}
fn written(v: &[El]) -> Res<V<'static>> {
    let size = v.iter().map(|x| x.v.len() + 4).sum();
    work::large(size)?;
    let mut o = List::new(size);
    v.iter().for_each(|x| o.push(x.t, x.v));
    Ok(o.done())
}
/// The arrays among the arguments; None as soon as there is null.
fn arrays<'a>(f: &'a Call, c: &Ctx<'a>, code: i32) -> Res<Option<Vec<V<'a>>>> {
    let mut o = Vec::with_capacity(f.args.len());
    let mut size = 0;
    for x in &f.args {
        let v = x.eval(c)?;
        if v.is_nullish() {
            return Ok(None);
        }
        if v.t != ARRAY && f.nullish(c) {
            return Ok(None);
        }
        if v.t != ARRAY {
            return err(code, format!("All operands of {} must be arrays. One argument is of type: {}", f.name(), type_name(v.t)));
        }
        size += v.b.len();
        work::spend(4 + v.b.len() / 8)?;
        work::large(size)?;
        o.push(v);
    }
    Ok(Some(o))
}
fn union<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    match arrays(f, c, 17043)? {
        None => Ok(V::null()),
        Some(v) => written(&distinct(v.iter().flat_map(|x| iter(&x.b)).collect())),
    }
}
fn intersection<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let Some(v) = arrays(f, c, 17047)? else { return Ok(V::null()) };
    let mut sets = v.iter().map(|x| distinct(iter(&x.b).collect()));
    let Some(mut o) = sets.next() else { return Ok(EMPTY_ARRAY) };
    for mut s in sets {
        // of equal values the one in the smaller set stays
        if o.len() > s.len() {
            std::mem::swap(&mut o, &mut s);
        }
        let mut rest = s.iter().peekable();
        o.retain(|x| {
            while rest.next_if(|y| y.cmp(x) == Ordering::Less).is_some() {}
            rest.peek().is_some_and(|y| y.same(x))
        });
    }
    written(&o)
}
fn difference<'a>(f: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    if a[0].is_nullish() || a[1].is_nullish() {
        return Ok(V::null());
    }
    for (x, code, place) in [(&a[0], 17048, "First"), (&a[1], 17049, "Second")] {
        if x.t != ARRAY {
            return err(code, format!("both operands of $setDifference must be arrays. {place} argument is of type: {}", type_name(x.t)));
        }
    }
    let (from, less) = (&*a[0].b, &*a[1].b);
    let made;
    let without = if f.constant(1).is_some() {
        f.keep(|| Index::of(less))
    } else {
        made = Index::of(less);
        &made
    };
    let once = Index::of(from);
    let mut o = List::new(from.len());
    for (i, x) in iter(from).enumerate() {
        if !without.has(less, &x) && once.place(from, &x) == Some(i) {
            o.push(x.t, x.v);
        }
    }
    Ok(o.done())
}

fn not_array(i: usize, t: u8) -> String {
    format!("All operands of $setEquals must be arrays. {}-th argument is of type: {}", i + 1, type_name(t))
}
fn read_equals(op: &'static Op, e: &El) -> Res<Ex> {
    let args = list(op.name, e, 0, MANY)?;
    if args.len() < 2 {
        return err(17045, format!("$setEquals needs at least two arguments had: {}", args.len()));
    }
    let wrong = args.iter().enumerate().find_map(|(i, x)| Some((i, x.constant()?.t)).filter(|x| x.1 != ARRAY));
    if let Some((i, t)) = wrong {
        failed(fault(5887502, not_array(i, t)));
        return Ok(Ex::Call(Box::new(Call::new(op, args))));
    }
    Ok(Call::new(op, args).fold())
}
fn equals<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    // for the constant ones, once for all documents
    let kept: &Vec<Option<Index>> = f.keep(|| f.args.iter().map(|x| x.constant().map(|x| Index::of(x.v))).collect());
    let one = |i: usize| -> Res<(V<'a>, Option<Index>)> {
        let v = f.args[i].eval(c)?;
        if v.t != ARRAY {
            return err(17044, not_array(i, v.t));
        }
        work::spend(4 + v.b.len() / 8)?;
        let made = if kept[i].is_none() { Some(Index::of(&v.b)) } else { None };
        Ok((v, made))
    };
    // all are compared with the first constant one
    let base = kept.iter().position(Option::is_some).unwrap_or(0);
    let (a, made) = one(base)?;
    let Some(p) = kept[base].as_ref().or(made.as_ref()) else { return Ok(V::bool(false)) };
    for i in (0..f.args.len()).filter(|i| *i != base) {
        let (b, made) = one(i)?;
        let q = kept[i].as_ref().or(made.as_ref());
        if !iter(&a.b).all(|x| q.is_some_and(|q| q.has(&b.b, &x))) || !iter(&b.b).all(|x| p.has(&a.b, &x)) {
            return Ok(V::bool(false));
        }
    }
    Ok(V::bool(true))
}
fn read_subset(op: &'static Op, e: &El) -> Res<Ex> {
    let args = list(op.name, e, 2, 2)?;
    if let (None, Some(x)) = (args[0].constant(), args[1].constant())
        && x.t != ARRAY
    {
        failed(fault(17311, format!("both operands of $setIsSubset must be arrays. Second argument is of type: {}", type_name(x.t))));
        return Ok(Ex::Call(Box::new(Call::new(op, args))));
    }
    Ok(Call::new(op, args).fold())
}
fn subset<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let wrong = |code: i32, place: &str, t: u8| err(code, format!("both operands of $setIsSubset must be arrays. {place} argument is of type: {}", type_name(t)));
    let a = f.args[0].eval(c)?;
    if a.t != ARRAY {
        return wrong(17046, "First", a.t);
    }
    let b = f.args[1].eval(c)?;
    if b.t != ARRAY {
        return wrong(17042, "Second", b.t);
    }
    work::spend(4 + (a.b.len() + b.b.len()) / 8)?;
    let has = |i: &Index| Ok(V::bool(iter(&a.b).all(|x| i.has(&b.b, &x))));
    if f.constant(1).is_some() { has(f.keep(|| Index::of(&b.b))) } else { has(&Index::of(&b.b)) }
}

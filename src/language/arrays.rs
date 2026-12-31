//! Operators that take arrays apart and put them together.
use crate::types::show::computed;
use crate::types::show::general;
use crate::language::acc;
use crate::language::acc_parse::few;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex, Item, failed, parse};
use crate::language::ops::{Call, List, Op, joined, list};
use crate::types::bson::key_str;
use crate::language::sets::Index;
use crate::base::work;

pub const OPS: &[Op] = &[
    Op::list("$isArray", 1, 1, |_, a| Ok(V::bool(a[0].t == ARRAY))),
    Op::list("$size", 1, 1, size),
    Op::turns("$arrayElemAt", 2, 2, elem_at),
    Op::list("$first", 1, 1, first),
    Op::list("$last", 1, 1, last),
    Op::lazy("$firstN", |o, e| read_few(o, e, acc::Op::FirstN), first_n),
    Op::lazy("$lastN", |o, e| read_few(o, e, acc::Op::LastN), last_n),
    Op::turns("$slice", 2, 3, slice),
    Op::lazy("$concatArrays", |o, e| joined(o, e, false), concat),
    Op::list("$reverseArray", 1, 1, reverse),
    Op::list("$in", 2, 2, is_in),
    Op::lazy("$indexOfArray", read_index_of, index_of),
    Op::turns("$range", 2, 3, range),
    Op::lazy("$zip", read_zip, zip),
];

fn size<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    if a[0].t != ARRAY {
        return err(17124, format!("The argument to $size must be an array, but was of type: {}", type_name(a[0].t)));
    }
    Ok(V::i32(iter(&a[0].b).count() as i32))
}
/// A number without a fraction that fits 32 bits.
pub fn small(e: &El) -> Option<i64> {
    e.as_i64().filter(|i| i32::try_from(*i).is_ok())
}

// ---- parts of an array ----

/// An array of at least so many bytes is worth remembering where its items are.
const LONG: usize = 256;
fn elem_at<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let (v, i) = (f.args[0].eval(c)?, f.args[1].eval(c)?);
    work::spend(v.b.len() / 16 + i.b.len() / 16 + 2)?;
    let i = i.el();
    if v.is_nullish() || i.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(28689, format!("$arrayElemAt's first argument must be an array, but is {}", type_name(v.t)));
    }
    if !i.is_num() {
        return err(28690, format!("$arrayElemAt's second argument must be a numeric value, but is {}", type_name(i.t)));
    }
    let Some(n) = small(&i) else {
        return err(28691, format!("$arrayElemAt's second argument must be representable as a 32-bit integer: {}", general(i.as_f64(), 6)));
    };
    if v.b.len() >= LONG
        && let Some(p) = c.places(&v)
    {
        let at = if n >= 0 { Some(n as usize) } else { p.len().checked_sub(-n as usize) };
        return Ok(at.and_then(|n| p.get(n)).map_or(V::missing(), |x| v.part(&item(&v, x))));
    }
    let mut it = iter(&v.b);
    let x = if n >= 0 { it.nth(n as usize) } else { it.clone().count().checked_sub(-n as usize).and_then(|n| it.nth(n)) };
    Ok(x.map_or(V::missing(), |x| v.part(&x)))
}
fn end<'a>(name: &str, v: &V<'a>, pick: for<'x> fn(Iter<'x>) -> Option<El<'x>>) -> Res<V<'a>> {
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(28689, format!("{name}'s argument must be an array, but is {}", type_name(v.t)));
    }
    Ok(pick(iter(&v.b)).map_or(V::missing(), |x| v.part(&x)))
}
fn first<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    end("$first", &a[0], |mut it| it.next())
}
fn last<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    end("$last", &a[0], |it| it.last())
}
fn item<'x>(v: &'x V, (from, n, t): &Item) -> El<'x> {
    El { t: *t, key: b"", v: &v.b[*from as usize..][..*n as usize] }
}
/// The items from one place to another as an array.
fn span(v: &V, from: usize, n: usize) -> V<'static> {
    let mut o = List::new(if n < 32 { n * 16 } else { v.b.len() });
    iter(&v.b).skip(from).take(n).for_each(|x| o.push(x.t, x.v));
    o.done()
}
fn read_few(op: &'static Op, e: &El, kind: acc::Op) -> Res<Ex> {
    let d = few("", op.name, kind, e)?;
    Ok(Ex::Call(Box::new(Call::new(op, d.n.into_iter().chain([d.arg]).collect()))))
}
fn take_few<'a>(f: &'a Call, c: &Ctx<'a>, last: bool) -> Res<V<'a>> {
    let n = acc::many(&f.args[0].eval(c)?.el())?;
    let v = f.args[1].eval(c)?;
    if v.t != ARRAY {
        return err(5788200, "Input must be an array");
    }
    work::spend(4 + v.b.len() / 16)?;
    Ok(span(&v, if last { iter(&v.b).count().saturating_sub(n) } else { 0 }, n))
}
fn first_n<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    take_few(f, c, false)
}
fn last_n<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    take_few(f, c, true)
}
fn slice<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let (v, at) = (f.args[0].eval(c)?, f.args[1].eval(c)?);
    if v.is_nullish() || at.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(28724, format!("First argument to $slice must be an array, but is of type: {}", type_name(v.t)));
    }
    if !at.el().is_num() {
        return err(28725, format!("Second argument to $slice must be a numeric value, but is of type: {}", type_name(at.t)));
    }
    let far = |x: &El| general(x.as_f64(), 6);
    let Some(at) = small(&at.el()) else {
        return err(28726, format!("Second argument to $slice can't be represented as a 32-bit integer: {}", far(&at.el())));
    };
    work::spend(4 + v.b.len() / 16)?;
    let known = if v.b.len() >= LONG { c.places(&v) } else { None };
    let back = |n: i64| known.as_ref().map_or_else(|| iter(&v.b).count(), |p| p.len()).saturating_sub(-n as usize);
    let span = |v: &V, from: usize, n: usize| {
        let Some(p) = &known else { return span(v, from, n) };
        let p = &p[from.min(p.len())..];
        let p = &p[..n.min(p.len())];
        let mut o = List::new(p.iter().map(|x| x.1 as usize + 8).sum());
        p.iter().map(|x| item(v, x)).for_each(|x| o.push(x.t, x.v));
        o.done()
    };
    let Some(n) = f.args.get(2) else {
        return Ok(if at >= 0 { span(&v, 0, at as usize) } else { span(&v, back(at), usize::MAX) });
    };
    let n = n.eval(c)?;
    if n.is_nullish() {
        return Ok(V::null());
    }
    if !n.el().is_num() {
        return err(28727, format!("Third argument to $slice must be numeric, but is of type: {}", type_name(n.t)));
    }
    match small(&n.el()) {
        None => err(28728, format!("Third argument to $slice can't be represented as a 32-bit integer: {}", far(&n.el()))),
        Some(n) if n <= 0 => err(28729, format!("Third argument to $slice must be positive: {n}")),
        Some(n) => Ok(span(&v, if at >= 0 { at as usize } else { back(at) }, n as usize)),
    }
}

// ---- arrays made of arrays ----

fn concat<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let mut o = List::new(64);
    for x in &f.args {
        if let Ex::Arr(v) = x {
            // no need to make the array first
            for x in v {
                o.eval(x, c)?;
            }
            continue;
        }
        let v = x.eval(c)?;
        if v.is_nullish() {
            return Ok(V::null());
        }
        if v.t != ARRAY && f.nullish(c) {
            return Ok(V::null());
        }
        if v.t != ARRAY {
            return err(28664, format!("$concatArrays only supports arrays, not {}", type_name(v.t)));
        }
        work::spend(4 + v.b.len() / 16)?;
        work::large(o.bytes().len() + v.b.len())?;
        o.bytes().reserve(v.b.len() + 8);
        iter(&v.b).for_each(|x| o.push(x.t, x.v));
    }
    Ok(o.done())
}
fn reverse<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let v = &a[0];
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(34435, format!("The argument to $reverseArray must be an array, but was of type: {}", type_name(v.t)));
    }
    let mut o = List::new(v.b.len());
    let items: Vec<El> = iter(&v.b).collect();
    items.iter().rev().for_each(|x| o.push(x.t, x.v));
    Ok(o.done())
}
/// Whole numbers from a start up to an end.
fn range<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let number = |v: V, codes: [i32; 2], which: &str, colon: &str| {
        let e = v.el();
        if !e.is_num() {
            return err(codes[0], format!("$range requires a numeric {which} value, found value of type:{colon}{}", type_name(e.t)));
        }
        let which = if which == "ending" { format!("an {which}") } else { format!("a {which}") };
        small(&e).map_or_else(|| err(codes[1], format!("$range requires {which} value that can be represented as a 32-bit integer, found value: {}", computed(&e))), Ok)
    };
    let (from, to) = (f.args[0].eval(c)?, f.args[1].eval(c)?);
    let (from, to) = (number(from, [34443, 34444], "starting", " ")?, number(to, [34445, 34446], "ending", " ")?);
    let step = match f.args.get(2) {
        Some(s) => number(s.eval(c)?, [34447, 34448], "step", "")?,
        None => 1,
    };
    if step == 0 {
        return err(34449, "$range requires a non-zero step value");
    }
    let n = if (to > from) == (step > 0) && to != from { ((to - from).abs() - 1) / step.abs() + 1 } else { 0 } as usize;
    const MAX: usize = 100 << 20;
    let size = if f.slots { n * 9 + 33 } else { n * 16 + 40 };
    if size > MAX {
        return err(EXCEEDED_MEMORY_LIMIT, format!("$range would use too much memory ({size} bytes) and cannot spill to disk. Memory limit: {MAX} bytes"));
    }
    work::spend(n)?;
    let mut o = List::new(n * 8);
    (0..n as i64).for_each(|i| o.push(I32, &((from + i * step) as i32).to_le_bytes()));
    Ok(o.done())
}

fn read_zip(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        return err(34460, format!("$zip only supports an object as an argument, found {}", type_name(e.t)));
    }
    let list = |x: &El| iter(x.v).map(|x| parse(&x)).collect::<Res<Vec<_>>>();
    let (mut inputs, mut defaults, mut longest) = (vec![], vec![], false);
    for x in iter(e.v) {
        match key_str(x.key)? {
            "inputs" if x.t == ARRAY => inputs = list(&x)?,
            "inputs" => return err(34461, format!("inputs must be an array of expressions, found {}", type_name(x.t))),
            "defaults" if x.t == ARRAY => defaults = list(&x)?,
            "defaults" => return err(34462, format!("defaults must be an array of expressions, found {}", type_name(x.t))),
            "useLongestLength" if x.t == BOOL => longest = x.truthy(),
            "useLongestLength" => return err(34463, "useLongestLength must be a bool, found object"),
            k => return err(34464, format!("$zip found an unknown argument: {k}")),
        }
    }
    if inputs.is_empty() {
        return err(34465, "$zip requires at least one input array");
    }
    if !defaults.is_empty() && !longest {
        return err(34466, "cannot specify defaults unless useLongestLength is true");
    }
    if !defaults.is_empty() && defaults.len() != inputs.len() {
        return err(34467, "defaults and inputs must have the same length");
    }
    let n = inputs.len();
    inputs.extend(defaults);
    Ok(Ex::Call(Box::new(Call::with(op, inputs, (n, longest)))))
}
/// The arguments are the arrays, then the defaults if there are any.
fn zip<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let (n, longest) = *f.keep(|| (f.args.len(), false));
    let (inputs, defaults) = f.args.split_at(n);
    let mut all = Vec::with_capacity(n);
    for x in inputs {
        let v = x.eval(c)?;
        if v.is_nullish() {
            return Ok(V::null());
        }
        if v.t != ARRAY && f.nullish(c) {
            return Ok(V::null());
        }
        if v.t != ARRAY {
            return err(34468, format!("$zip found a non-array expression in input: {}", computed(&v.el())));
        }
        work::spend(4 + v.b.len() / 8)?;
        all.push(v);
    }
    let size: usize = all.iter().map(|v| v.b.len()).sum();
    let count = |v: &V| iter(&v.b).count();
    // the defaults matter only if an array is shorter than another
    let least = all.iter().map(count).min().unwrap_or(0);
    let rows = if longest { all.iter().map(count).max().unwrap_or(0) } else { least };
    let spare = if rows > least { defaults.iter().map(|x| x.eval(c)).collect::<Res<Vec<_>>>()? } else { vec![] };
    let mut its: Vec<Iter> = all.iter().map(|v| iter(&v.b)).collect();
    let mut o = List::new(size + rows * 12);
    for _ in 0..rows {
        work::spend(4 + n)?;
        let row = o.open(ARRAY);
        let mut at = 0;
        for (k, it) in its.iter_mut().enumerate() {
            let (t, v) = match (it.next(), spare.get(k)) {
                (Some(x), _) => (x.t, x.v),
                (None, Some(v)) if v.t == MISSING => continue,
                (None, Some(v)) => (v.t, &*v.b),
                (None, None) => (NULL, &[][..]),
            };
            o.bytes().raw(t, &idx(at), v);
            at += 1;
        }
        o.close(row)?;
    }
    Ok(o.done())
}

// ---- looking for values ----

fn is_in<'a>(f: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let (x, v) = (a[0].el(), &a[1]);
    if v.t != ARRAY {
        return err(40081, format!("$in requires an array as a second argument, found: {}", type_name(v.t)));
    }
    Ok(V::bool(if f.constant(1).is_some() { f.keep(|| Index::of(&v.b)).has(&v.b, &x) } else { iter(&v.b).any(|y| y.same(&x)) }))
}
fn read_index_of(op: &'static Op, e: &El) -> Res<Ex> {
    let c = Call::new(op, list(op.name, e, 2, 4)?);
    if let Some(x) = c.constant(0).filter(|x| x.t != ARRAY && !x.is_nullish())
        && c.args.iter().any(|x| x.constant().is_none())
    {
        failed(fault(50809, format!("First operand of $indexOfArray must be an array. First argument is of type: {}", type_name(x.t))));
    }
    Ok(c.fold())
}
fn index_of<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(40090, format!("$indexOfArray requires an array as a first argument, found: {}", type_name(v.t)));
    }
    let place = |i: usize, which: &str| {
        let Some(x) = f.args.get(i) else { return Ok(None) };
        let v = x.eval(c)?;
        let e = v.el();
        match small(&e) {
            None => err(9711600, format!("$indexOfArrayrequires an integral {which} index, found a value of type: {}, with value: {}", type_name(e.t), computed(&e))),
            Some(n) if n < 0 => err(9711601, format!("$indexOfArray requires a nonnegative {which} index, found: {n}")),
            Some(n) => Ok(Some(n as usize)),
        }
    };
    let (from, to) = (place(2, "starting")?.unwrap_or(0), place(3, "ending")?.unwrap_or(usize::MAX));
    let x = f.args[1].eval(c)?;
    let x = x.el();
    work::spend(4 + v.b.len() / 16)?;
    let at = if f.args.len() == 2 && f.constant(0).is_some() {
        f.keep(|| Index::of(&v.b)).place(&v.b, &x)
    } else {
        iter(&v.b).take(to).enumerate().skip(from).find(|(_, y)| y.same(&x)).map(|(i, _)| i)
    };
    Ok(V::i32(at.map_or(-1, |i| i as i32)))
}

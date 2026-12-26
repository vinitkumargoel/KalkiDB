//! Operators that make one value of many numbers: $min, $max, $sum, $avg and others, which are accumulators too; and $rand.
use crate::acc::{AccDef, in_range, show};
use crate::acc_parse;
use crate::arith::{read, read_mixed};
use crate::bson::*;
use crate::err::*;
use crate::expr::{Ex, json};
use crate::heap;
use crate::ops::{Call, MANY, Op, Wrong, array, fault, named};
use crate::percentile::percentile;
use crate::sum::{Spread, Sum};
use crate::work;

pub const OPS: &[Op] = &[
    Op::own("$min", read_mixed, |_, a| best(a, |x, y| x.cmp(y).is_lt())),
    Op::own("$max", read_mixed, |_, a| best(a, |x, y| x.cmp(y).is_gt())),
    Op::own("$sum", read_mixed, |_, a| Ok(sum(a).total())),
    Op::own("$avg", |o, e| read(o, e, 0, MANY), |_, a| Ok(sum(a).mean(false))),
    Op::own("$stdDevPop", |o, e| read(o, e, 0, MANY), |_, a| Ok(spread(a).deviation(false))),
    Op::own("$stdDevSamp", |o, e| read(o, e, 0, MANY), |_, a| Ok(spread(a).deviation(true))),
    Op::own("$minN", read_few, |_, a| few(a, |x, y| x.cmp(y).is_lt())).impure(),
    Op::own("$maxN", read_few, |_, a| few(a, |x, y| x.cmp(y).is_gt())).impure(),
    Op::own("$median", read_ranks, ranks).impure(),
    Op::own("$percentile", read_ranks, ranks).impure(),
    Op::own("$rand", read_rand, |_, _| Ok(V::f64(crate::expr::random()))).impure(),
];

/// Calls f with each of the values, or with the items of a single one that is an array.
#[inline]
fn each<'x>(a: &'x [V], mut f: impl FnMut(El<'x>)) {
    match a {
        [x] if x.t == ARRAY => iter(&x.b).for_each(f),
        _ => a.iter().for_each(|x| f(x.el())),
    }
}
/// The first value that no other one is better than.
fn best<'a>(a: &mut [V<'a>], better: fn(&El, &El) -> bool) -> Res<V<'a>> {
    if let [x] = a
        && x.t == ARRAY
    {
        let items = iter(&x.b).filter(|e| !e.is_nullish());
        return Ok(items.reduce(|x, y| if better(&y, &x) { y } else { x }).map_or(V::null(), |e| x.part(&e)));
    }
    let mut at = None;
    for i in 0..a.len() {
        if !a[i].is_nullish() && at.is_none_or(|b: usize| better(&a[i].el(), &a[b].el())) {
            at = Some(i);
        }
    }
    Ok(at.map_or(V::null(), |i| std::mem::replace(&mut a[i], V::null())))
}
fn sum(a: &[V]) -> Sum {
    let mut s = Sum::ZERO;
    each(a, |e| _ = s.add(&e));
    s
}
fn spread(a: &[V]) -> Spread {
    let mut s = Spread::default();
    each(a, |e| {
        if e.is_num() {
            s.add(e.as_f64());
        }
    });
    s
}

fn read_few(op: &'static Op, e: &El) -> Res<Ex> {
    let wrong = |op: &'static str, w: Wrong| match w {
        Wrong::Shape(e) => fault(5787900, format!("specification must be an object; found {op}: {}", json(e))),
        Wrong::Unknown(k) => fault(5787901, format!("Unknown argument for 'n' operator: {k}")),
        Wrong::Missing("n") => fault(5787906, "Missing value for 'n'"),
        Wrong::Missing(_) => fault(5787907, "Missing value for 'input'"),
    };
    Ok(named(op, e, &["n", "input"], wrong)?.fold())
}
/// The best n items of an array, the best first.
fn few<'a>(a: &[V<'a>], better: fn(&El, &El) -> bool) -> Res<V<'a>> {
    let (n, input) = (a[0].el(), &a[1]);
    if !n.is_num() {
        return err(5787902, format!("Value for 'n' must be of integral type, but found {}", show(&n)));
    }
    in_range(&n)?;
    let n = match n.as_i64() {
        Some(n) if n > 0 => n as usize,
        Some(n) => return err(5787908, format!("'n' must be greater than 0, found {n}")),
        None => return err(5787903, format!("Value for 'n' must be of integral type, but found {}", show(&n))),
    };
    if input.t != ARRAY {
        return err(5788200, "Input must be an array");
    }
    let mut best: Vec<El> = vec![];
    for x in iter(&input.b).filter(|x| !x.is_nullish()) {
        work::spend(1)?;
        if best.len() < n {
            heap::push(&mut best, x, &better);
        } else if better(&x, &best[0]) {
            heap::replace(&mut best, x, &better);
        }
    }
    heap::unheap(&mut best, &better);
    array(best.into_iter().map(V::of))
}

fn read_ranks(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        let code = if op.name == "$median" { 7436201 } else { 7436200 };
        return err(code, format!("specification must be an object; found {}: {}", op.name, json(e)));
    }
    let Some(d) = acc_parse::operator("", e)? else { return err(1, "not an accumulator") };
    let AccDef { arg, ps, late, .. } = d;
    // the fractions are worked out for each document if they are in a variable
    Ok(match late {
        Some(p) => Call::new(op, vec![arg, p]),
        None => Call::with(op, vec![arg], ps),
    }
    .fold())
}
fn ranks<'a>(f: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let late;
    let ps: &[f64] = match a.get(1) {
        Some(p) => {
            late = acc_parse::ranks(p)?;
            &late
        }
        None => f.keep(Vec::<f64>::new),
    };
    let v = if a[0].el().is_num() {
        // NaN isn't left out if it is the only number
        Some(vec![a[0].el().as_f64(); ps.len()])
    } else {
        let mut v = vec![];
        each(&a[..1], |e| {
            if e.is_num() {
                v.push(e.as_f64());
            }
        });
        work::spend(v.len())?;
        percentile(v, ps)
    };
    Ok(match v {
        _ if f.name() == "$median" => v.map_or(V::null(), |v| V::f64(v[0])),
        Some(v) => V::array(v.into_iter().map(V::f64)),
        None => V::array(ps.iter().map(|_| V::null())),
    })
}

fn read_rand(op: &'static Op, e: &El) -> Res<Ex> {
    match e.t {
        DOC | ARRAY if is_empty(e.v) => Ok(Ex::Call(Box::new(Call::new(op, vec![])))),
        DOC | ARRAY => err(3040501, "$rand does not currently accept arguments"),
        _ => err(10065, "invalid parameter: expected an object ($rand)"),
    }
}

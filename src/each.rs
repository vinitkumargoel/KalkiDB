//! Operators that evaluate an expression for each item of an array: $map, $filter, $reduce; and $sortArray.
use crate::bson::*;
use crate::err::*;
use crate::expr::{Ctx, Ex, Scope, SortSpec, cmp_spec, parse, parse_sort, scoped, var_name};
use crate::ops::{Call, Op, array, fault};
use crate::show::json;
use crate::work;

pub const OPS: &[Op] = &[Op::lazy("$map", read_map, map), Op::lazy("$filter", read_filter, filter), Op::lazy("$reduce", read_reduce, reduce), Op::own("$sortArray", read_sort, sort_array)];

fn need(name: &str, e: &El, k: &str) -> Res<Ex> {
    match get(e.v, k.as_bytes()) {
        Some(x) if e.t == DOC => parse(&x),
        _ => Err(fault(PARSE, format!("Missing '{k}' parameter to {name}"))),
    }
}
/// The name for each item.
fn item(e: &El) -> Res<String> {
    match get(e.v, b"as") {
        None => Ok("this".into()),
        Some(x) => Ok(var_name(x.as_str().unwrap_or(""))?.into()),
    }
}
fn read_map(op: &'static Op, e: &El) -> Res<Ex> {
    let input = need(op.name, e, "input")?;
    let body = scoped(vec![item(e)?], || need(op.name, e, "in"))?;
    Ok(Call::new(op, vec![input, body]).fold())
}
fn map<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(16883, format!("input to $map must be an array not {}", type_name(v.t)));
    }
    let mut o = Vec::new();
    let at = o.begin();
    for (i, x) in iter(&v.b).enumerate() {
        work::spend(20)?;
        let vars = [V::of(x)];
        let scope = Scope::new(&vars, c);
        let y = f.args[1].eval(&c.with(&scope))?;
        work::room(o.len() + y.b.len())?;
        o.raw(if y.t == MISSING { NULL } else { y.t }, &idx(i), &y.b);
    }
    o.end(at);
    Ok(V::own(ARRAY, o))
}
fn read_filter(op: &'static Op, e: &El) -> Res<Ex> {
    let input = need(op.name, e, "input")?;
    let mut args = vec![input, scoped(vec![item(e)?], || need(op.name, e, "cond"))?];
    if let Some(l) = get(e.v, b"limit") {
        args.push(parse(&l)?);
    }
    Ok(Call::new(op, args).fold())
}
fn filter<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(28651, format!("input to $filter must be an array not {}", type_name(v.t)));
    }
    let max = match f.args.get(2) {
        Some(l) => l.eval(c)?.el().as_i64().unwrap_or(i64::MAX),
        None => i64::MAX,
    };
    let mut o = Vec::new();
    let at = o.begin();
    let mut n = 0;
    for x in iter(&v.b) {
        if n >= max {
            break;
        }
        work::spend(20)?;
        let vars = [V::of(x)];
        let scope = Scope::new(&vars, c);
        if f.args[1].eval(&c.with(&scope))?.el().truthy() {
            o.raw(x.t, &idx(n as usize), x.v);
            n += 1;
        }
    }
    o.end(at);
    Ok(V::own(ARRAY, o))
}
fn read_reduce(op: &'static Op, e: &El) -> Res<Ex> {
    let (input, start) = (need(op.name, e, "input")?, need(op.name, e, "initialValue")?);
    let body = scoped(vec!["value".into(), "this".into()], || need(op.name, e, "in"))?;
    Ok(Call::new(op, vec![input, start, body]).fold())
}
fn reduce<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(40080, format!("$reduce requires that 'input' be an array, found: {}", json(&v.el())));
    }
    let mut acc = f.args[1].eval(c)?.owned();
    for x in iter(&v.b) {
        work::spend(20 + acc.b.len() / 64)?;
        let vars = [acc, V::of(x)];
        let scope = Scope::new(&vars, c);
        let next = f.args[2].eval(&c.with(&scope))?.owned();
        if matches!(next.t, DOC | ARRAY) && too_deep(&next.b) {
            return err(15, "$reduce built a value that is nested too deeply");
        }
        acc = next;
    }
    Ok(acc)
}
fn read_sort(op: &'static Op, e: &El) -> Res<Ex> {
    match get(e.v, b"sortBy") {
        Some(s) if e.t == DOC => Ok(Call::with(op, vec![need(op.name, e, "input")?], parse_sort(&s)?).fold()),
        _ => err(2942502, "$sortArray requires 'sortBy' to be specified"),
    }
}
fn sort_array<'a>(f: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let v = &a[0];
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(2942504, format!("The input argument to $sortArray must be an array, but was of type: {}", type_name(v.t)));
    }
    let spec: &SortSpec = f.keep(Vec::new);
    let mut x: Vec<El> = iter(&v.b).collect();
    x.sort_by(|a, b| cmp_spec(a, b, spec));
    array(x.into_iter().map(V::of))
}

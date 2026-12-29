//! Operators that evaluate an expression for each item of an array: $map, $filter and $reduce; and those that put the
//! items in order: $sortArray, $top, $topN, $bottom and $bottomN.
use crate::types::show::computed;
use crate::language::arrays::small;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex, Places, Scope, SortSpec, parse, scoped, var_name};
use crate::language::ops::{Call, List, Op, fault, parts};
use crate::types::bson::key_str;
use crate::language::sorting;
use crate::base::work;

pub const OPS: &[Op] = &[
    Op::lazy("$map", read_map, map),
    Op::lazy("$filter", read_filter, filter),
    Op::lazy("$reduce", read_reduce, reduce),
    Op::lazy("$sortArray", read_sort, sort_array),
    Op::lazy("$top", read_best, best),
    Op::lazy("$topN", read_best, best),
    Op::lazy("$bottom", read_best, best),
    Op::lazy("$bottomN", read_best, best),
];

/// The name of a variable, or what it is called without one.
fn name(e: &Option<El>, default: &str) -> Res<String> {
    let Some(e) = e else { return Ok(default.into()) };
    Ok(var_name(if e.t == STR { key_str(e.str_bytes())? } else { "" })?.into())
}
/// Refuses arguments that are not in MongoDB's stable API.
fn stable(op: &str, given: &[(&str, &Option<El>)]) -> Res<()> {
    match given.iter().find(|x| x.1.is_some()) {
        Some((k, _)) => work::stable(&format!("{k} argument of {op} operator")),
        None => Ok(()),
    }
}
/// The names of an item and its place, for $map and $filter.
fn item(it: &Option<El>, place: &Option<El>, twice: i32) -> Res<Vec<String>> {
    let v = vec![name(it, "this")?, name(place, "IDX")?];
    if v[0] == v[1] { err(twice, "'as' and 'arrayIndexAs' cannot have the same name") } else { Ok(v) }
}
fn read_map(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        return err(16878, "$map only supports an object as its argument");
    }
    let [input, it, place, body] = parts(e, ["input", "as", "arrayIndexAs", "in"], |k| fault(16879, format!("Unrecognized parameter to $map: {k}")))?;
    let Some(input) = input else { return err(16880, "Missing 'input' parameter to $map") };
    let Some(body) = body else { return err(16882, "Missing 'in' parameter to $map") };
    stable("$map", &[("arrayIndexAs", &place)])?;
    let names = item(&it, &place, 9375801)?;
    Ok(Ex::Call(Box::new(Call::new(op, vec![parse(&input)?, scoped(names, || parse(&body))?]))))
}
fn map<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(16883, format!("input to $map must be an array not {}", type_name(v.t)));
    }
    let mut o = List::new(v.b.len());
    let places = Places::default();
    let c = &c.repeated(&places);
    for (i, x) in iter(&v.b).enumerate() {
        work::spend(20)?;
        let vars = [V::of(x), V::i32(i as i32)];
        o.eval(&f.args[1], &c.with(&Scope::new(&vars, c)))?;
    }
    Ok(o.done())
}
fn read_filter(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        return err(28646, "$filter only supports an object as its argument");
    }
    let [input, it, place, cond, limit] = parts(e, ["input", "as", "arrayIndexAs", "cond", "limit"], |k| fault(28647, format!("Unrecognized parameter to $filter: {k}")))?;
    let Some(input) = input else { return err(28648, "Missing 'input' parameter to $filter") };
    let Some(cond) = cond else { return err(28650, "Missing 'cond' parameter to $filter") };
    stable("$filter", &[("arrayIndexAs", &place)])?;
    let names = item(&it, &place, 9375802)?;
    let limit = limit.map(|x| parse(&x)).transpose()?;
    let cond = scoped(names, || parse(&cond))?;
    let input = parse(&input)?;
    Ok(Ex::Call(Box::new(Call::new(op, [input, cond].into_iter().chain(limit).collect()))))
}
fn filter<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(28651, format!("input to $filter must be an array not {}", type_name(v.t)));
    }
    let mut max = usize::MAX;
    if let Some(l) = f.args.get(2)
        && !is_empty(&v.b)
    {
        let l = l.eval(c)?;
        max = match small(&l.el()) {
            _ if l.is_nullish() => max,
            None => return err(327391, format!("$filter: limit must be represented as a 32-bit integral value: {}", computed(&l.el()))),
            Some(n) if n <= 0 => return err(327392, format!("$filter: limit must be greater than 0: {}", computed(&l.el()))),
            Some(n) => n as usize,
        };
    }
    let mut o = List::new(v.b.len());
    let places = Places::default();
    let c = &c.repeated(&places);
    for (i, x) in iter(&v.b).enumerate() {
        work::spend(20)?;
        let vars = [V::of(x), V::i32(i as i32)];
        if f.args[1].test(&c.with(&Scope::new(&vars, c)))? {
            o.push(x.t, x.v);
            if o.len() == max {
                break;
            }
        }
    }
    Ok(o.done())
}
fn read_reduce(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        return err(40075, format!("$reduce requires an object as an argument, found: {}", type_name(e.t)));
    }
    let known = ["input", "initialValue", "in", "as", "valueAs", "arrayIndexAs"];
    let [input, start, body, it, value, place] = parts(e, known, |k| fault(40076, format!("$reduce found an unknown argument: {k}")))?;
    stable("$reduce", &[("as", &it), ("valueAs", &value), ("arrayIndexAs", &place)])?;
    let Some(input) = input else { return err(40077, "$reduce requires 'input' to be specified") };
    let Some(start) = start else { return err(40078, "$reduce requires 'initialValue' to be specified") };
    let Some(body) = body else { return err(40079, "$reduce requires 'in' to be specified") };
    let names = vec![name(&it, "this")?, name(&value, "value")?, name(&place, "IDX")?];
    // a name of the user's own may be that of another variable, which is hidden then
    let given: Vec<&String> = names.iter().zip([&it, &value, &place]).filter(|x| x.1.is_some()).map(|x| x.0).collect();
    if let Some((_, n)) = given.iter().enumerate().find(|(i, n)| given[..*i].contains(n)) {
        return err(9298401, format!("Cannot define variables with the same name {n}"));
    }
    let (input, start) = (parse(&input)?, parse(&start)?);
    Ok(Ex::Call(Box::new(Call::new(op, vec![input, start, scoped(names, || parse(&body))?]))))
}
fn reduce<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(40080, format!("$reduce requires that 'input' be an array, found: {}", computed(&v.el())));
    }
    let mut acc = f.args[1].eval(c)?.owned();
    let places = Places::default();
    let c = &c.repeated(&places);
    for (i, x) in iter(&v.b).enumerate() {
        work::spend(20 + acc.b.len() / 64)?;
        let vars = [V::of(x), acc, V::i32(i as i32)];
        let next = f.args[2].eval(&c.with(&Scope::new(&vars, c)))?.owned();
        if matches!(next.t, DOC | ARRAY) && runs_deep(&next.b) {
            return err(OVERFLOW, "$reduce built a value that is nested too deeply");
        }
        acc = next;
    }
    Ok(acc)
}

// ---- order ----

fn read_sort(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        return err(2942500, format!("$sortArray requires an object as an argument, found: {}", type_name(e.t)));
    }
    let (mut input, mut by) = (None, None);
    for x in iter(e.v) {
        match key_str(x.key)? {
            "input" => input = Some(parse(&x)?),
            "sortBy" => by = Some(sorting::sort_by(&x)?),
            k => return err(2942501, format!("$sortArray found an unknown argument: {k}")),
        }
    }
    let Some(input) = input else { return err(2942502, "$sortArray requires 'input' to be specified") };
    let Some(by) = by else { return err(2942503, "$sortArray requires 'sortBy' to be specified") };
    Ok(Ex::Call(Box::new(Call::with(op, vec![input], by))))
}
fn sort_array<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(2942504, format!("The input argument to $sortArray must be an array, but was of type: {}", type_name(v.t)));
    }
    work::spend(4 + v.b.len() / 4)?;
    let spec: &SortSpec = f.keep(Vec::new);
    Ok(written(&sorting::sorted(iter(&v.b).collect(), spec), v.b.len()))
}
fn written(v: &[El], size: usize) -> V<'static> {
    let mut o = List::new(size);
    v.iter().for_each(|x| o.push(x.t, x.v));
    o.done()
}

/// The codes of the errors of $top, $topN, $bottom or $bottomN: not an object, an unknown name, no n, no input; then
/// those of wrong values: input, n, and an n below zero.
fn codes(name: &str) -> [i32; 7] {
    match name {
        "$top" => [7212113, 7212114, 0, 7212115, 721213, 0, 0],
        "$topN" => [721218, 721219, 7212110, 7212111, 721211, 721210, 721212],
        "$bottom" => [7212122, 7212123, 0, 7212124, 721217, 0, 0],
        _ => [7212117, 7212118, 7212119, 7212120, 721215, 721214, 721216],
    }
}
fn read_best(op: &'static Op, e: &El) -> Res<Ex> {
    let (name, codes, many) = (op.name, codes(op.name), op.name.ends_with('N'));
    if e.t != DOC {
        return err(codes[0], format!("{name} requires an object as an argument, found: {}", type_name(e.t)));
    }
    let (mut input, mut n, mut by) = (None, None, None);
    for x in iter(e.v) {
        match key_str(x.key)? {
            "input" => input = Some(parse(&x)?),
            "n" if many => n = Some(parse(&x)?),
            "sortBy" => by = Some(sorting::sort_by(&x)?),
            k => return err(codes[1], format!("{name} found an unknown argument: {k}")),
        }
    }
    if many && n.is_none() {
        return err(codes[2], format!("{name} requires 'n' to be specified"));
    }
    let Some(input) = input else { return err(codes[3], format!("{name} requires 'input' to be specified")) };
    let by = by.map_or_else(|| sorting::sort_by(&V::i32(1).el()), Ok)?;
    Ok(Ex::Call(Box::new(Call::with(op, [input].into_iter().chain(n).collect(), by))))
}
fn best<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let (name, last) = (f.name(), f.name().starts_with("$b"));
    let v = f.args[0].eval(c)?;
    let n = f.args.get(1).map(|n| n.eval(c)).transpose()?;
    if v.is_nullish() || n.as_ref().is_some_and(V::is_nullish) {
        return Ok(V::null());
    }
    let count = n.as_ref().map(|n| n.el().as_i64().ok_or(n.t));
    if let Some(Err(t)) = count {
        return err(codes(name)[5], format!("The 'n' argument to {name} must be an integer, but was of type: {}", type_name(t)));
    }
    if v.t != ARRAY {
        return err(codes(name)[4], format!("The input argument to {name} must be an array, but was of type: {}", type_name(v.t)));
    }
    work::spend(4 + v.b.len() / 8)?;
    let (items, spec) = (iter(&v.b).collect(), f.keep(Vec::new));
    let Some(Ok(n)) = count else { return Ok(sorting::one(items, spec, last).map_or(V::null(), |x| v.part(&x))) };
    let Ok(n) = usize::try_from(n) else { return err(codes(name)[6], format!("{name} requires 'n' to be non-negative")) };
    let o = sorting::best(items, spec, n, last);
    Ok(written(&o, o.iter().map(|x| x.v.len() + 4).sum()))
}

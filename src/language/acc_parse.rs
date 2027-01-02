//! Reading accumulators, as $group and windows write them.
use crate::types::show;
use crate::types::show::json;
use crate::language::acc::{AccDef, Op};
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, Ex, SortSpec};
use crate::language::js_use;
use crate::types::bson::key_str;

const OPS: &[(&str, Op)] = &[
    ("$sum", Op::Sum),
    ("$avg", Op::Avg),
    ("$_sumOf", Op::SumOf),
    ("$_avgOf", Op::AvgOf),
    ("$min", Op::Min),
    ("$max", Op::Max),
    ("$first", Op::First),
    ("$last", Op::Last),
    ("$push", Op::Push),
    ("$addToSet", Op::AddToSet),
    ("$setUnion", Op::SetUnion),
    ("$concatArrays", Op::Concat),
    ("$stdDevPop", Op::DevPop),
    ("$stdDevSamp", Op::DevSamp),
    ("$mergeObjects", Op::Merge),
    ("$accumulator", Op::Js),
    ("$firstN", Op::FirstN),
    ("$lastN", Op::LastN),
    ("$minN", Op::MinN),
    ("$maxN", Op::MaxN),
    ("$top", Op::Top),
    ("$topN", Op::TopN),
    ("$bottom", Op::Bottom),
    ("$bottomN", Op::BottomN),
    ("$median", Op::Median),
    ("$percentile", Op::Percentile),
];
pub fn name(op: Op) -> &'static str {
    OPS.iter().find(|x| x.1 == op).map_or("$count", |x| x.0)
}

/// Reads {field: {$accumulator: argument}, ...} of a $group.
pub fn accs(d: &[u8]) -> Res<Vec<AccDef>> {
    let mut v = fields(d, true)?;
    together(&mut v);
    Ok(v)
}
/// The same for a stage that MongoDB doesn't optimize like a $group.
pub fn plain_accs(d: &[u8]) -> Res<Vec<AccDef>> {
    fields(d, false)
}
fn fields(d: &[u8], early: bool) -> Res<Vec<AccDef>> {
    iter(d)
        .map(|e| {
            let n = key_str(e.key)?;
            if n.is_empty() {
                return err(12116300, "The field name '' cannot be an empty string");
            }
            let named = |x: El| x.key.starts_with(b"$");
            if e.t != DOC || iter(e.v).next().is_some_and(|x| !named(x)) {
                return err(40234, format!("The field '{n}' must be an accumulator object"));
            }
            if n.contains('.') {
                return err(40235, format!("The field name '{n}' cannot contain '.'"));
            }
            if n.starts_with('$') {
                return err(40236, format!("The field name '{n}' cannot be an operator name"));
            }
            of_group(n, &e, early)
        })
        .collect()
}
/// MongoDB computes $top and its like together when there are several with the same order and number, and gives them after
/// all other fields. Several such groups come in no particular order there.
fn together(v: &mut Vec<AccDef>) {
    // those that can be computed with others, each with its number if it has one; a number not known yet is like no other
    let mut some: Vec<(usize, Option<V>)> = v
        .iter()
        .enumerate()
        .filter(|(_, a)| matches!(a.op, Op::Top | Op::TopN | Op::Bottom | Op::BottomN))
        .filter_map(|(i, a)| match &a.n {
            None => Some((i, None)),
            Some(n) => Some((i, Some(Some(n).filter(|n| fixed(n))?.run(EMPTY).ok()?))),
        })
        .collect();
    let order = |a: &(usize, Option<V>), b: &(usize, Option<V>)| {
        let (x, y) = (&v[a.0], &v[b.0]);
        let sort = |x: &'_ AccDef, y: &'_ AccDef| x.sort.iter().map(|s| (&s.0.s, s.1)).cmp(y.sort.iter().map(|s| (&s.0.s, s.1)));
        let n = match (&a.1, &b.1) {
            (Some(x), Some(y)) => x.el().cmp(&y.el()),
            (x, y) => x.is_some().cmp(&y.is_some()),
        };
        (x.op as u8).cmp(&(y.op as u8)).then_with(|| sort(x, y)).then(n)
    };
    some.sort_by(order); // which keeps the first of each group in front
    let mut of = vec![0; v.len()];
    for group in some.chunk_by(|a, b| order(a, b).is_eq()).filter(|g| g.len() > 1) {
        group.iter().for_each(|x| of[x.0] = group[0].0 + 1);
    }
    let mut all: Vec<_> = std::mem::take(v).into_iter().zip(of).collect();
    all.sort_by_key(|x| x.1);
    v.extend(all.into_iter().map(|x| x.0));
}
fn of_group(field: &str, e: &El, early: bool) -> Res<AccDef> {
    let one = if e.t == DOC { iter(e.v).next() } else { None };
    let Some(a) = one else { return err(40234, format!("The field '{field}' must be an accumulator object")) };
    if iter(e.v).count() != 1 {
        return err(40238, format!("The field '{field}' must specify one accumulator: {field}: {}", show::json(e)));
    }
    let k = key_str(a.key)?;
    if k.starts_with('$') && a.t == ARRAY {
        return err(40237, format!("The {k} accumulator is a unary operator"));
    }
    if k == "$count" {
        if a.t != DOC || !is_empty(a.v) {
            return err(TYPE, "$count takes no arguments, i.e. $count:{}");
        }
        return Ok(AccDef::count(field));
    }
    match operator(field, &a)? {
        Some(mut d) => {
            if early {
                just_one(&mut d)?;
            }
            Ok(d)
        }
        None => err(15952, format!("unknown group operator '{k}'")),
    }
}
/// MongoDB looks early whether 'n' of these is one, and takes 1.5 for one as well.
fn just_one(d: &mut AccDef) -> Res<()> {
    let n = d.n.as_ref().filter(|_| matches!(d.op, Op::FirstN | Op::LastN | Op::TopN | Op::BottomN));
    let Some(e) = n.and_then(Ex::constant) else { return Ok(()) };
    if let Err(x) = crate::language::acc::in_range(&e) {
        return Err(Err { msg: format!("Failed to optimize pipeline :: caused by :: {}", x.msg), ..x });
    }
    let near = if e.t == DEC { e.as_f64().round_ties_even() } else { e.as_f64().trunc() };
    if e.is_num() && near == 1.0 {
        d.n = Some(Ex::Const(V::i32(1)));
    }
    Ok(())
}
thread_local!(static AMONG: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
/// Does what is read now come from another server, or from a router that has cut a pipeline? Then it may have what servers alone say to each other,
/// whose names begin with `$_`. For everybody else that does not exist.
pub fn among_servers(yes: bool) -> bool {
    AMONG.replace(yes)
}
/// Is this something that only servers say, and comes from somebody else?
pub fn unheard(name: &[u8]) -> bool {
    name.starts_with(b"$_") && !AMONG.get()
}
/// Reads {$accumulator: argument} for a field; None when there is no such accumulator.
pub fn operator(field: &str, a: &El) -> Res<Option<AccDef>> {
    if unheard(a.key) {
        return Ok(None);
    }
    if a.key == b"$_sum" {
        return Ok(Some(AccDef { part: true, ..AccDef::new(field, Op::Sum, expr::parse(a)?) }));
    }
    let Some(&(name, op)) = OPS.iter().find(|x| x.0.as_bytes() == a.key) else { return Ok(None) };
    match op {
        Op::Js => Ok(AccDef::new(field, op, Ex::Js(Box::new(js_use::Call::accumulator(a)?)))),
        Op::FirstN | Op::LastN | Op::MinN | Op::MaxN => few(field, name, op, a),
        Op::Top | Op::TopN | Op::Bottom | Op::BottomN => best(field, name, op, a),
        Op::Median | Op::Percentile => fractions(field, name, op, a),
        _ => Ok(AccDef::new(field, op, expr::parse(a)?)),
    }
    .map(Some)
}
pub fn few(field: &str, name: &str, op: Op, a: &El) -> Res<AccDef> {
    if a.t != DOC {
        return err(if matches!(op, Op::MinN | Op::MaxN) { 5787900 } else { 5787801 }, format!("specification must be an object; found {name}: {}", json(a)));
    }
    let (mut n, mut input) = (None, None);
    for x in iter(a.v) {
        match key_str(x.key)? {
            "n" => n = Some(expr::parse(&x)?),
            "input" => input = Some(expr::parse(&x)?),
            k => return err(5787901, format!("Unknown argument for 'n' operator: {k}")),
        }
    }
    let Some(n) = n else { return err(5787906, "Missing value for 'n'") };
    let Some(input) = input else { return err(5787907, "Missing value for 'input'") };
    Ok(AccDef { n: Some(n), ..AccDef::new(field, op, input) })
}
fn best(field: &str, name: &str, op: Op, a: &El) -> Res<AccDef> {
    if a.t != DOC {
        return err(5788001, format!("specification must be an object; found {name}: {}", json(a)));
    }
    let many = matches!(op, Op::TopN | Op::BottomN);
    let (mut n, mut output, mut sort) = (None, None, None);
    for x in iter(a.v) {
        match key_str(x.key)? {
            "n" if many => n = Some(expr::parse(&x)?),
            "output" => output = Some(expr::parse(&x)?),
            "sortBy" => sort = Some(order(&x)?),
            k => return err(5788002, format!("Unknown argument to {name} '{k}'")),
        }
    }
    if many && n.is_none() {
        return err(5788003, "Missing value for 'n'");
    }
    let Some(output) = output else { return err(5788004, "Missing value for 'output'") };
    let Some(sort) = sort else { return err(5788005, "Missing value for 'sortBy'") };
    Ok(AccDef { n, sort, ..AccDef::new(field, op, output) })
}
fn order(e: &El) -> Res<SortSpec> {
    match e.t {
        DOC | ARRAY if is_empty(e.v) => err(9657900, "Value for 'sortBy' must be a non-empty object"),
        DOC | ARRAY => crate::language::args::sort_spec(&El { t: DOC, ..*e }),
        _ => err(10065, "invalid parameter: expected an object (sortBy)"),
    }
}
fn fractions(field: &str, name: &str, op: Op, a: &El) -> Res<AccDef> {
    if a.t != DOC {
        return err(if op == Op::Median { 7436100 } else { 7429703 }, format!("specification must be an object; found {name}: {}", json(a)));
    }
    let (mut input, mut p, mut method) = (None, None, None);
    for x in iter(a.v) {
        let k = key_str(x.key)?;
        let twice = match k {
            "input" => input.replace(x).is_some(),
            "p" if op == Op::Percentile => p.replace(x).is_some(),
            "method" if x.t == NULL => false,
            "method" if x.t != STR => return err(TYPE, format!("BSON field '{name}.method' is the wrong type '{}', expected type 'string'", type_name(x.t))),
            "method" => method.replace(x).is_some(),
            _ => return err(IDL_UNKNOWN_FIELD, format!("BSON field '{name}.{k}' is an unknown field.")),
        };
        if twice {
            return err(IDL_DUPLICATE_FIELD, format!("BSON field '{name}.{k}' is a duplicate field"));
        }
    }
    let gone = |k: &str| fault(IDL_FAILED_TO_PARSE, format!("BSON field '{name}.{k}' is missing but a required field"));
    let input = input.ok_or_else(|| gone("input"))?;
    let method = method.ok_or_else(|| gone("method"))?;
    let half = V::array([V::f64(0.5)]);
    let p = if op == Op::Median { half.el() } else { p.ok_or_else(|| gone("p"))? };
    let mut d = AccDef::new(field, op, expr::parse(&input)?);
    d.ps = match constant(&p)? {
        Some(v) => ranks(&v)?,
        // a variable of the command, which has no value yet
        None if json(&p).contains("$$") && !json(&p).contains("$$ROOT") => {
            d.late = Some(expr::parse(&p)?);
            vec![]
        }
        None => return err(7750300, format!("The $percentile 'p' field must be an array of constant values, but found value: {}.", json(&p))),
    };
    if method.as_str() != Some("approximate") {
        return bad("Currently only 'approximate' can be used as a percentile 'method'.");
    }
    Ok(d)
}
/// The value of an expression that reads neither documents nor variables.
pub fn constant(e: &El) -> Res<Option<V<'static>>> {
    let x = expr::parse(e)?;
    if let Ex::Const(v) = x {
        return Ok(Some(v));
    }
    if fixed(&x) && !json(e).contains("$$") { x.run(EMPTY).map(Some) } else { Ok(None) }
}
/// Does an expression need no document?
pub fn fixed(x: &Ex) -> bool {
    let mut reads = vec![];
    x.deps(&mut reads) && reads.is_empty()
}
/// The fractions $percentile is asked for.
pub fn ranks(v: &V) -> Res<Vec<f64>> {
    let why = |code: i32, e: &El| fault(code, format!("The $percentile 'p' field must be an array of numbers from [0.0, 1.0], but found: {}", crate::types::show::computed(e)));
    if v.t != ARRAY || is_empty(&v.b) {
        return Err(why(7750301, &v.el()));
    }
    iter(&v.b)
        .map(|x| match x.as_f64() {
            _ if !x.is_num() => Err(why(7750302, &x)),
            p if (0.0..=1.0).contains(&p) => Ok(p),
            _ => Err(why(7750303, &x)),
        })
        .collect()
}

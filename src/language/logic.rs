//! Operators that choose between values or give them names: $cond, $ifNull, $switch, $let and $literal; and the comparisons.
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, Ctx, Ex, Named, Scope, parse, var_name};
use crate::language::ops::{Call, Op, list, named, values};
use crate::types::bson::key_str;
use std::cmp::Ordering;

pub const OPS: &[Op] = &[
    Op::own("$literal", |_, e| expr::constant(e), unused),
    Op::own("$const", |_, e| expr::constant(e), unused),
    Op::own("$expr", |_, e| parse(e), unused),
    Op::own("$and", and, unused),
    Op::own("$or", or, unused),
    Op::list("$not", 1, 1, |_, a| Ok(V::bool(!a[0].el().truthy()))),
    Op::own("$eq", |o, e| compare(o, e, Rel::Eq), unused),
    Op::own("$ne", |o, e| compare(o, e, Rel::Ne), unused),
    Op::own("$gt", |o, e| compare(o, e, Rel::Gt), unused),
    Op::own("$gte", |o, e| compare(o, e, Rel::Gte), unused),
    Op::own("$lt", |o, e| compare(o, e, Rel::Lt), unused),
    Op::own("$lte", |o, e| compare(o, e, Rel::Lte), unused),
    Op::own("$cmp", |o, e| compare(o, e, Rel::Cmp), unused),
    Op::lazy("$cond", read_cond, cond),
    Op::lazy("$ifNull", read_if_null, if_null),
    Op::lazy("$switch", read_switch, switch),
    Op::lazy("$let", read_let, run_let),
    Op::own("$function", |_, e| Ok(Ex::Js(Box::new(crate::language::js_use::Call::function(e)?))), unused),
    Op::own("$meta", |_, e| crate::language::meta::parse(e), unused),
];
/// For operators that become another kind of expression when they are read.
fn unused<'a>(c: &Call, _: &mut [V<'a>]) -> Res<V<'a>> {
    err(INTERNAL_ERROR, format!("{} cannot be called", c.name()))
}

// ---- comparing ----

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Rel {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
    Cmp,
}
impl Rel {
    /// Does it hold for values in this order? $cmp is true for what isn't equal.
    #[inline]
    pub fn holds(self, o: Ordering) -> bool {
        match self {
            Rel::Eq => o == Ordering::Equal,
            Rel::Ne | Rel::Cmp => o != Ordering::Equal,
            Rel::Gt => o == Ordering::Greater,
            Rel::Gte => o != Ordering::Less,
            Rel::Lt => o == Ordering::Less,
            Rel::Lte => o != Ordering::Greater,
        }
    }
}
fn compare(op: &'static Op, e: &El, r: Rel) -> Res<Ex> {
    let two: [Ex; 2] = list(op.name, e, 2, 2)?.try_into().unwrap();
    let fixed = matches!(two, [Ex::Const(_), Ex::Const(_)]);
    let x = Ex::Compare(r, Box::new(two));
    Ok(if fixed { x.settled() } else { x })
}

// ---- true and false ----

/// The arguments of $and and $or that matter: a constant can decide everything, or nothing.
fn and(op: &'static Op, e: &El) -> Res<Ex> {
    let v = list(op.name, e, 0, usize::MAX)?;
    Ok(deciding(v, false).map_or(Ex::Const(V::bool(false)), Ex::And))
}
fn or(op: &'static Op, e: &El) -> Res<Ex> {
    let v = list(op.name, e, 0, usize::MAX)?;
    Ok(deciding(v, true).map_or(Ex::Const(V::bool(true)), Ex::Or))
}
fn deciding(mut v: Vec<Ex>, by: bool) -> Option<Vec<Ex>> {
    if let Some(i) = v.iter().position(|x| x.constant().is_some_and(|c| c.truthy() == by)) {
        if !crate::language::context::ignores() || v[..i].iter().all(Ex::safe) {
            return None;
        }
        // in a validator, what stands before may still fail
        v.truncate(i + 1);
        return Some(v);
    }
    v.retain(|x| x.constant().is_none());
    Some(v)
}

// ---- choosing ----

fn read_cond(op: &'static Op, e: &El) -> Res<Ex> {
    let mut c = if e.t == DOC {
        named(op, e, &["if", "then", "else"], |_, w| {
            use crate::language::ops::{Wrong::*, fault};
            match w {
                Missing("if") => fault(17080, "Missing 'if' parameter to $cond"),
                Missing("then") => fault(17081, "Missing 'then' parameter to $cond"),
                Unknown(k) => fault(17083, format!("Unrecognized parameter to $cond: {k}")),
                _ => fault(17082, "Missing 'else' parameter to $cond"),
            }
        })?
    } else {
        Call::new(op, list(op.name, e, 3, 3)?)
    };
    Ok(match c.constant(0).map(|x| x.truthy()) {
        Some(yes) => c.args.swap_remove(if yes { 1 } else { 2 }),
        None => Ex::Call(Box::new(c)),
    })
}
fn cond<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let yes = f.args[0].test(c)?;
    f.args[if yes { 1 } else { 2 }].eval(c)
}

fn read_if_null(op: &'static Op, e: &El) -> Res<Ex> {
    let mut v = list(op.name, e, 0, usize::MAX)?;
    if v.len() < 2 {
        return err(1257300, format!("$ifNull needs at least two arguments, had: {}", v.len()));
    }
    let last = v.pop();
    v.retain(|x| x.constant().is_none_or(|c| !c.is_nullish()));
    v.extend(last);
    if let Some(i) = v.iter().position(|x| matches!(x, Ex::Const(_))) {
        v.truncate(i + 1);
    }
    if v.len() == 1 {
        return Ok(v.remove(0));
    }
    Ok(Ex::Call(Box::new(Call::new(op, v))))
}
fn if_null<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let (last, rest) = f.args.split_last().unwrap();
    for x in rest {
        let v = x.eval(c)?;
        if !v.is_nullish() {
            return Ok(v);
        }
    }
    last.eval(c)
}

fn read_branch(b: &El) -> Res<(Ex, Ex)> {
    if b.t != DOC {
        return err(40062, format!("$switch expected each branch to be an object, found: {}", type_name(b.t)));
    }
    let (mut case, mut then) = (None, None);
    for x in iter(b.v) {
        match x.key {
            b"case" => case = Some(parse(&x)?),
            b"then" => then = Some(parse(&x)?),
            k => return err(40063, format!("$switch found an unknown argument to a branch: {}", key_str(k)?)),
        }
    }
    let Some(case) = case else { return err(40064, "$switch requires each branch have a 'case' expression") };
    let Some(then) = then else { return err(40065, "$switch requires each branch have a 'then' expression.") };
    Ok((case, then))
}
/// The arguments become the case and the result of each branch, then the default if there is one.
fn read_switch(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        return err(40060, format!("$switch requires an object as an argument, found: {}", type_name(e.t)));
    }
    let (mut args, mut default, mut any, mut done) = (vec![], None, false, false);
    for x in iter(e.v) {
        match x.key {
            b"branches" if x.t == ARRAY => {
                for b in iter(x.v) {
                    any = true;
                    // nothing after a branch that is always taken counts, not even its errors
                    let ((case, then), wrong) = expr::trying(|| read_branch(&b))?;
                    let known = case.constant().map(|c| c.truthy());
                    // a branch that is never taken matters no more
                    if let Some(e) = wrong.filter(|_| !done && known != Some(false)) {
                        expr::failed(e);
                    }
                    match known {
                        _ if done => {}
                        Some(false) => {}
                        Some(true) => {
                            done = true;
                            args.push(then);
                        }
                        None => args.extend([case, then]),
                    }
                }
            }
            b"branches" => return err(40061, format!("$switch expected an array for 'branches', found: {}", type_name(x.t))),
            b"default" => default = Some(parse(&x)?),
            k => return err(40067, format!("$switch found an unknown argument: {}", key_str(k)?)),
        }
    }
    if !any {
        return err(40068, "$switch requires at least one branch");
    }
    if !done {
        args.extend(default);
    }
    Ok(match args.len() {
        0 => Ex::Call(Box::new(Call::new(op, args))).settled(),
        1 => args.remove(0),
        _ => Ex::Call(Box::new(Call::new(op, args))),
    })
}
fn switch<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    for b in f.args.chunks(2) {
        match b {
            [case, then] => {
                if case.test(c)? {
                    return then.eval(c);
                }
            }
            b => return b[0].eval(c),
        }
    }
    if f.args.is_empty() {
        return err(40069, "Cannot execute a switch statement where all the cases evaluate to false without a default");
    }
    err(40066, "$switch could not find a matching branch for an input, and no default was specified.")
}

/// The arguments become the values of the variables, then the body.
fn read_let(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC {
        return err(16874, "$let only supports an object as its argument");
    }
    if let Some(x) = iter(e.v).find(|x| !matches!(x.key, b"vars" | b"in")) {
        return err(16875, format!("Unrecognized parameter to $let: {}", key_str(x.key)?));
    }
    let Some(vars) = get(e.v, b"vars") else { return err(16876, "Missing 'vars' parameter to $let") };
    let Some(body) = get(e.v, b"in") else { return err(16877, "Missing 'in' parameter to $let") };
    if !matches!(vars.t, DOC | ARRAY) {
        return err(10065, "invalid parameter: expected an object (vars)");
    }
    let (mut names, mut args) = (vec![], vec![]);
    for x in iter(vars.v) {
        names.push(key_str(x.key)?.to_string());
        args.push(parse(&x)?);
    }
    names.iter().try_for_each(|n: &String| var_name(n).map(drop))?;
    let known = names.into_iter().zip(&args).map(|(name, x)| Named { name, value: x.constant().map(|c| V::new(c.t, c.v)), used: false });
    let (body, vars) = expr::within(known.collect(), || parse(&body));
    let body = body?;
    if let Ex::Const(_) = body {
        return Ok(body);
    }
    // what nothing asks for is not worked out
    for (x, _) in args.iter_mut().zip(vars).filter(|x| !x.1.used) {
        *x = Ex::Const(V::missing());
    }
    args.push(body);
    Ok(Ex::Call(Box::new(Call::new(op, args))))
}
fn run_let<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let (body, vars) = f.args.split_last().unwrap();
    let vals = values(vars, c)?;
    Ok(body.eval(&c.with(&Scope::new(&vals, c)))?.owned())
}

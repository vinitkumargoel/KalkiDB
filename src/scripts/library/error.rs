//! Errors for scripts.
use crate::scripts::library::{Class, Spec, What, def, f, getter, w};
use crate::scripts::vm::name::key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, CF, Kind, Trace, W};
use crate::scripts::vm::{Js, R};

pub(super) fn new_error(js: &mut Js, _: Val, a: &Args, name: &'static str) -> R<Val> {
    let all = [Class::Error, Class::TypeError, Class::RangeError, Class::ReferenceError, Class::SyntaxError, Class::EvalError, Class::URIError, Class::InternalError, Class::AggregateError];
    let c = all.into_iter().find(|c| def(*c).make.as_ref().is_some_and(|m| m.name == name)).unwrap();
    let (trace, p) = (js.trace(0), js.proto(c)?);
    let e = js.make(Kind::Error(Box::new(trace)), p)?;
    let skip = (c == Class::AggregateError) as usize;
    if a.at(js, skip) != Undef {
        let m = js.to_string(a.at(js, skip))?;
        js.define(e, key::MESSAGE, Str(m), W | CF)?;
    }
    if skip == 1 {
        let v = js.collect_iter(a.at(js, 0))?;
        let v = js.array(v)?;
        js.define(e, key::ERRORS, v, W | CF)?;
    }
    if let Obj(o) = a.at(js, skip + 1)
        && js.has(o, key::CAUSE)?
    {
        let v = js.get(Obj(o), key::CAUSE)?;
        js.define(e, key::CAUSE, v, W | CF)?;
    }
    Ok(Obj(e))
}
pub(super) static ERROR_PROTO: &[Spec] = &[
    w("name", What::Str("Error")),
    w("message", What::Str("")),
    f("toString", 0, |js, this, _| {
        let (n, m) = (js.get(this, key::NAME)?, js.get(this, key::MESSAGE)?);
        let n = if n == Undef { "Error".into() } else { js.display(n)? };
        let m = if m == Undef { String::new() } else { js.display(m)? };
        js.str(&if m.is_empty() {
            n
        } else if n.is_empty() {
            m
        } else {
            format!("{n}: {m}")
        })
    }),
    getter("stack", |js, this, _| match this {
        Obj(o) => match &js.o(o).kind {
            Kind::Error(t) => {
                let s = t.stack.clone();
                js.str(&s)
            }
            _ => Ok(Undef),
        },
        _ => Ok(Undef),
    }),
    getter("lineNumber", |js, this, _| place(js, this, |t| t.line)),
    getter("columnNumber", |js, this, _| place(js, this, |t| t.col)),
    w("fileName", What::Str("wasm:function")),
];
fn place(js: &Js, this: Val, f: fn(&Trace) -> u32) -> R<Val> {
    Ok(match this {
        Obj(o) => match &js.o(o).kind {
            Kind::Error(t) => Num(f(t) as f64),
            _ => Undef,
        },
        _ => Undef,
    })
}

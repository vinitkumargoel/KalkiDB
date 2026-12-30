//! $serializeEJSON and $deserializeEJSON. The format itself is in `types/ejson.rs`.
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex};
use crate::language::ops::{Call, Op, Wrong, fault, named};
use crate::types::bson::*;
use crate::types::ejson::{put, take};
use crate::types::show::computed;

pub const OPS: &[Op] = &[
    // these are never worked out in advance
    Op::lazy("$serializeEJSON", |o, e| read(o, e, &["input", "|", "relaxed", "onError"]), serialize),
    Op::lazy("$deserializeEJSON", |o, e| read(o, e, &["input", "|", "onError"]), deserialize),
];
fn read(op: &'static Op, e: &El, names: &[&'static str]) -> Res<Ex> {
    Ok(Ex::Call(Box::new(named(op, e, names, wrong)?)))
}
pub fn wrong(op: &'static str, w: Wrong) -> Err {
    fault(
        PARSE,
        match w {
            Wrong::Shape(e) => format!("{op} expects an object of named arguments but found: {}", type_name(e.t)),
            Wrong::Unknown(k) => format!("{op} found an unknown argument: {k}"),
            Wrong::Missing(k) => format!("Missing '{k}' parameter to {op}"),
        },
    )
}
fn serialize<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    let relaxed = if f.has(1) { f.args[1].eval(c)? } else { V::bool(true) };
    if relaxed.t != BOOL {
        return bad(format!("Unexpected value for relaxed: {}", computed(&relaxed.el())));
    }
    finish(f, c, 2, v, |e, o| put(e, relaxed.el().truthy(), o))
}
fn deserialize<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    finish(f, c, 1, f.args[0].eval(c)?, take)
}
/// What `change` writes for the value, or the argument at `on_error` if it has no other form.
fn finish<'a>(f: &'a Call, c: &Ctx<'a>, on_error: usize, v: V<'a>, change: impl FnOnce(&El, &mut Vec<u8>) -> Res<()>) -> Res<V<'a>> {
    if v.is_nullish() {
        return Ok(V::null());
    }
    let mut o = Vec::with_capacity(v.b.len() + 64);
    match change(&v.el(), &mut o) {
        Err(e) if e.code == CONVERSION_FAILURE && f.has(on_error) => return f.args[on_error].eval(c),
        r => r?,
    }
    // its type and an empty name stand before the value
    let t = o[0];
    o.drain(..2);
    Ok(V::own(t, o))
}

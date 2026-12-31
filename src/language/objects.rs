//! Operators on documents: $mergeObjects, $arrayToObject, $objectToArray, $getField, $setField and $unsetField.
use crate::types::show::computed;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{Ctx, Ex, ignored, parse};
use crate::language::ops::{Call, List, MANY, Op, Wrong, fault, named};
use crate::base::work;
use std::collections::HashMap;

pub const OPS: &[Op] = &[
    Op::turns("$mergeObjects", 0, MANY, merge),
    Op::list("$arrayToObject", 1, 1, from_array),
    Op::list("$objectToArray", 1, 1, to_array),
    Op::own("$getField", read_get, get_field),
    Op::lazy("$setField", read_set, set_field),
    Op::lazy("$unsetField", read_set, set_field),
];

/// The fields of a document being made. One that comes again keeps its place.
#[derive(Default)]
struct Fields<'a> {
    list: Vec<El<'a>>,
    /// Where they are, once there are too many to look through.
    find: Option<HashMap<&'a [u8], usize>>,
}
impl<'a> Fields<'a> {
    fn set(&mut self, e: El<'a>) {
        const FEW: usize = 24;
        let had = match &self.find {
            Some(f) => f.get(e.key).copied(),
            None => self.list.iter().position(|x| x.key == e.key),
        };
        if let Some(i) = had {
            self.list[i] = e;
            return;
        }
        self.list.push(e);
        let n = self.list.len();
        match &mut self.find {
            Some(f) => drop(f.insert(e.key, n - 1)),
            None if n > FEW => self.find = Some(self.list.iter().enumerate().map(|(i, x)| (x.key, i)).collect()),
            None => {}
        }
    }
    fn document(&self) -> Res<V<'static>> {
        let size = self.list.iter().map(|e| e.key.len() + e.v.len() + 2).sum();
        work::large(size)?;
        let mut o = Vec::with_capacity(size + 5);
        let d = o.begin();
        self.list.iter().for_each(|e| o.el(e));
        o.end(d);
        Ok(V::own(DOC, o))
    }
}

fn merge<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    fn check(x: &El) -> Res<()> {
        if x.t == DOC || x.is_nullish() {
            return Ok(());
        }
        err(40400, format!("$mergeObjects requires object inputs, but input {} is of type {}", computed(x), type_name(x.t)))
    }
    let one = f.args.len() == 1;
    let mut all = Vec::with_capacity(f.args.len());
    for x in &f.args {
        let v = x.eval(c)?;
        work::spend(4 + v.b.len() / 16)?;
        if !(one && v.t == ARRAY) {
            check(&v.el())?;
        }
        all.push(v);
    }
    let mut o = Fields::default();
    for v in &all {
        if v.t == ARRAY {
            for x in iter(&v.b) {
                check(&x)?;
                x.items().for_each(|e| o.set(e));
            }
        } else {
            v.el().items().for_each(|e| o.set(e));
        }
    }
    o.document()
}

fn from_array<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let v = &a[0];
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != ARRAY {
        return err(40386, format!("$arrayToObject requires an array input, found: {}", type_name(v.t)));
    }
    const MIXED: &str = "$arrayToObject requires a consistent input format. Elements mustall be arrays or all be objects.";
    let mut o = Fields::default();
    let mut kind = MISSING;
    for x in iter(&v.b) {
        let (k, v) = match (kind, x.t) {
            (MISSING | ARRAY, ARRAY) => pair(&x)?,
            (MISSING | DOC, DOC) => entry(&x)?,
            (ARRAY, t) => return err(40396, format!("{MIXED} Array was detected, now found: {}", type_name(t))),
            (DOC, t) => return err(40391, format!("{MIXED} Object was detected, now found: {}", type_name(t))),
            (_, t) => return err(40398, format!("Unrecognised input type format for $arrayToObject: {}", type_name(t))),
        };
        kind = x.t;
        if k.contains(&0) {
            return err(if kind == ARRAY { 4940400 } else { 4940401 }, "Key field cannot contain an embedded null byte");
        }
        o.set(El { key: k, ..v });
    }
    o.document()
}
/// Name and value from [name, value].
fn pair<'x>(x: &El<'x>) -> Res<(&'x [u8], El<'x>)> {
    let mut it = iter(x.v);
    let (Some(k), Some(v), None) = (it.next(), it.next(), it.next()) else {
        return err(40397, format!("$arrayToObject requires an array of size 2 arrays,found array of size: {}", iter(x.v).count()));
    };
    if k.t != STR {
        return err(40395, format!("$arrayToObject requires an array of key-value pairs, where the key must be of type string. Found key type: {}", type_name(k.t)));
    }
    Ok((k.str_bytes(), v))
}
/// Name and value from {k: name, v: value}.
fn entry<'x>(x: &El<'x>) -> Res<(&'x [u8], El<'x>)> {
    let n = iter(x.v).count();
    if n != 2 {
        return err(40392, format!("$arrayToObject requires an object keys of 'k' and 'v'. Found incorrect number of keys:{n}"));
    }
    let Some((k, v)) = get(x.v, b"k").zip(get(x.v, b"v")) else {
        return err(40393, format!("$arrayToObject requires an object with keys 'k' and 'v'. Missing either or both keys from: {}", computed(x)));
    };
    if k.t != STR {
        return err(40394, format!("$arrayToObject requires an object with keys 'k' and 'v', where the value of 'k' must be of type string. Found type: {}", type_name(k.t)));
    }
    Ok((k.str_bytes(), v))
}
fn to_array<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let v = &a[0];
    if v.is_nullish() {
        return Ok(V::null());
    }
    if v.t != DOC {
        return err(40390, format!("$objectToArray requires a document input, found: {}", type_name(v.t)));
    }
    let mut o = List::new(v.b.len() * 2);
    for x in iter(&v.b) {
        let d = o.open(DOC);
        let b = o.bytes();
        b.raw(STR, b"k", &(x.key.len() as u32 + 1).to_le_bytes());
        b.extend_from_slice(x.key);
        b.push(0);
        b.raw(x.t, b"v", x.v);
        o.close(d)?;
    }
    Ok(o.done())
}

// ---- one field ----

fn read_get(op: &'static Op, e: &El) -> Res<Ex> {
    // anything but a document with names is the field itself
    if e.t == DOC && iter(e.v).next().is_none_or(|x| !x.key.starts_with(b"$")) {
        // MongoDB works out constant parts of these three operators only when it gets to them
        let c = ignored(|| named(op, e, &["field", "input"], |_, w| match w {
            Wrong::Unknown(k) => fault(3041701, format!("$getField found an unknown argument: {k}")),
            Wrong::Missing("field") => fault(3041702, "$getField requires 'field' to be specified"),
            _ => fault(3041703, "$getField requires 'input' to be specified"),
        }))?;
        return Ok(Ex::Call(Box::new(c)));
    }
    let this = parse(&V::str("$$CURRENT").el())?;
    Ok(Ex::Call(Box::new(Call::new(op, vec![parse(e)?, this]))))
}
fn get_field<'a>(_: &Call, a: &mut [V<'a>]) -> Res<V<'a>> {
    let f = &a[0];
    if f.t != STR {
        return err(3041704, format!("$getField requires 'field' to evaluate to type String, but got {}", type_name(f.t)));
    }
    match a[1].t {
        DOC => Ok(get(&a[1].b, f.el().str_bytes()).map_or(V::missing(), |x| a[1].part(&x))),
        NULL | UNDEF => Ok(V::null()),
        _ => Ok(V::missing()),
    }
}

fn read_set(op: &'static Op, e: &El) -> Res<Ex> {
    let names: &[&str] = if op.name == "$setField" { &["field", "value", "input"] } else { &["field", "input"] };
    let mut c = ignored(|| named(op, e, names, |name, w| match w {
        Wrong::Shape(_) => fault(4161100, format!("{name} only supports an object as its argument")),
        Wrong::Unknown(k) => fault(4161101, format!("{name} found an unknown argument: {k}")),
        Wrong::Missing(k) => fault(if k == "field" { 4161102 } else if k == "value" { 4161103 } else { 4161109 }, format!("{name} requires '{k}' to be specified")),
    }))?;
    let field = iter(e.v).filter(|x| x.key == b"field").last().unwrap_or(El::MISSING);
    if let Some(s) = field.as_str().and_then(|s| s.strip_prefix('$')) {
        let s = s.strip_prefix('$').map_or_else(|| format!("$CURRENT.{s}"), |s| format!("${s}"));
        return err(4161108, format!("'{s}' is a field path reference which is not allowed in this context. Did you mean {{$literal: '{s}'}}?"));
    }
    let literal = match field.t {
        DOC => is_empty(field.v) || iter(field.v).next().is_some_and(|x| matches!(x.key, b"$literal" | b"$const")),
        t => t != ARRAY,
    };
    let Some(f) = c.constant(0).filter(|_| literal) else {
        return err(4161106, "$setField requires 'field' to evaluate to a constant, but got a non-constant argument");
    };
    if f.t != STR {
        return err(4161107, format!("$setField requires 'field' to evaluate to type String, but got {}", type_name(f.t)));
    }
    if f.str_bytes().contains(&0) {
        return err(9534700, "$setField: 'field' cannot contain an embedded null byte");
    }
    if names.len() == 2 {
        c.args.insert(1, Ex::Const(V::missing()));
    }
    Ok(Ex::Call(Box::new(c)))
}
/// Takes the name, the new value and the document. Without a value the field goes.
fn set_field<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let input = f.args[2].eval(c)?;
    if input.is_nullish() {
        return Ok(V::null());
    }
    if input.t != DOC {
        return err(4161105, "$setField requires 'input' to evaluate to type Object");
    }
    let v = f.args[1].eval(c)?;
    let Some(name) = f.constant(0).map(|n| n.str_bytes()) else { return Ok(V::null()) };
    let size = input.b.len() + name.len() + v.b.len() + 2;
    work::spend(4 + size / 64)?;
    work::large(size)?;
    let mut o = Vec::with_capacity(size);
    let d = o.begin();
    let mut done = v.t == MISSING;
    for x in iter(&input.b) {
        if x.key != name {
            o.el(&x);
        } else if !done {
            o.raw(v.t, name, &v.b);
            done = true;
        }
    }
    if !done {
        o.raw(v.t, name, &v.b);
    }
    o.end(d);
    Ok(V::own(DOC, o))
}

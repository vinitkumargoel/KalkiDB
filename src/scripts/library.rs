//! What scripts find built in, as tables: a name, how many arguments, and a function here or a few lines of JavaScript for
//! what is seldom used. Nothing of it exists in a Vm before a script asks for it.
use crate::scripts::compile::compile;
use crate::scripts::library::array::{ARRAY_PROTO, ARRAY_STATICS};
use crate::scripts::library::bigint::{big_radix, bits, to_big};
use crate::scripts::library::error::{ERROR_PROTO, new_error};
use crate::scripts::library::global::GLOBALS;
use crate::scripts::library::iterator::{GEN_PROTO, ITER_PROTO};
use crate::scripts::library::number::{NUMBER_PROTO, NUMBER_STATICS, radix};
use crate::scripts::library::object::{FUNCTION_PROTO, OBJECT_PROTO, OBJECT_STATICS};
use crate::scripts::library::string::{STRING_PROTO, STRING_STATICS};
use crate::scripts::library::symbol::{SYMBOL_PROTO, SYMBOL_STATICS};
use crate::scripts::library::table::{GROUP_MAP, MAP_PROTO, SET_PROTO, WEAK_MAP_PROTO, WEAK_SET_PROTO, new_table};
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::name::{Key, SYMBOLS, well_known};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{ACC, Args, CF, FIXED, KEEP, Kind, Native, Prop, W};
use crate::scripts::vm::{Js, R};
use std::sync::Arc;

pub mod array;
pub mod bigint;
mod buffer;
pub mod date;
mod document;
mod encode;
mod error;
pub mod global;
pub mod iterator;
mod json;
mod matching;
mod mongo;
pub mod number;
pub mod object;
mod pattern;
pub mod regexp;
mod string;
mod symbol;
mod table;
mod tojson;

pub enum What {
    Fn(Native),
    /// A property that calls the function when read.
    Get(Native),
    Js(&'static str),
    Num(f64),
    Str(&'static str),
    Bool(bool),
    Class(Class),
    /// An object with a table of its own.
    Obj(&'static [Spec]),
    Global,
    Undef,
}
pub struct Spec {
    pub name: &'static str,
    pub argc: u8,
    pub what: What,
}
pub const fn f(name: &'static str, argc: u8, n: Native) -> Spec {
    Spec { name, argc, what: What::Fn(n) }
}
pub const fn getter(name: &'static str, n: Native) -> Spec {
    Spec { name, argc: 0, what: What::Get(n) }
}
pub const fn js(name: &'static str, src: &'static str) -> Spec {
    Spec { name, argc: 0, what: What::Js(src) }
}
pub const fn w(name: &'static str, what: What) -> Spec {
    Spec { name, argc: 0, what }
}
const fn c(name: &'static str, k: Class) -> Spec {
    w(name, What::Class(k))
}
pub struct ClassDef {
    pub make: Option<Spec>,
    pub proto: &'static [Spec],
    pub statics: &'static [Spec],
    /// What its prototype inherits from.
    pub up: Option<Class>,
}
macro_rules! classes {
    ($($k:ident $make:expr, $proto:expr, $statics:expr, $up:expr;)*) => {
        #[derive(Clone, Copy, PartialEq, Debug)]
        pub enum Class { $($k),* }
        impl Class {
            pub const COUNT: usize = [$(Class::$k),*].len();
        }
        static CLASSES: [ClassDef; Class::COUNT] = [$(ClassDef { make: $make, proto: $proto, statics: $statics, up: $up }),*];
    };
}
const OBJECT: Option<Class> = Some(Class::Object);
macro_rules! error {
    ($n:expr, $up:expr) => {
        Some(f($n, 1, |js, this, a| new_error(js, this, a, $n)))
    };
}
classes! {
    Object Some(f("Object", 1, |js, _, a| match a.at(js, 0) {
        Undef | Null => js.plain().map(Obj),
        v => js.to_object(v).map(Obj)
    })), OBJECT_PROTO, OBJECT_STATICS, None;
    Function Some(f("Function", 1, |js, _, a| document::function(js, a))), FUNCTION_PROTO, &[], OBJECT;
    Array Some(f("Array", 1, |js, _, a| {
        if let (1, Num(n)) = (a.1, a.at(js, 0)) {
            let v = js.array(vec![])?;
            let Obj(o) = v else { unreachable!() };
            js.set_length(o, Num(n))?;
            return Ok(v);
        }
        let v = a.from(js, 0);
        js.array(v)
    })), ARRAY_PROTO, ARRAY_STATICS, OBJECT;
    String Some(f("String", 1, |js, this, a| {
        let v = a.at(js, 0);
        let s = match v {
            _ if a.1 == 0 => js.str("")?,
            Sym(k) if this != Hole => { let t = format!("Symbol({})", js.key_str(k)); js.str(&t)? }
            v => Str(js.to_string(v)?),
        };
        if this == Hole { js.to_object(s).map(Obj) } else { Ok(s) }
    })), STRING_PROTO, STRING_STATICS, OBJECT;
    Number Some(f("Number", 1, |js, this, a| {
        let v = a.at(js, 0);
        let p = js.primitive(v, "number")?;
        let d = match p {
            _ if a.1 == 0 => 0.0,
            Big(b) => js.big(b) as f64,
            p => js.to_number(p)?,
        };
        if this == Hole { js.to_object(Num(d)).map(Obj) } else { Ok(Num(d)) }
    })), NUMBER_PROTO, NUMBER_STATICS, OBJECT;
    Boolean Some(f("Boolean", 1, |js, this, a| {
        let b = Bool(js.truthy(a.at(js, 0)));
        if this == Hole { js.to_object(b).map(Obj) } else { Ok(b) }
    })), &[
        f("toString", 0, |js, this, _| { let v = unbox(js, this, "Boolean", "toString")?; js.to_string(v).map(Str) }),
        f("valueOf", 0, |js, this, _| unbox(js, this, "Boolean", "valueOf")),
    ], &[], OBJECT;
    Symbol Some(f("Symbol", 0, |js, this, a| {
        if this == Hole {
            return js.type_error("Symbol is not a constructor");
        }
        let t = match a.at(js, 0) {
            Undef => Text::new(""),
            v => { let s = js.to_string(v)?; js.flat(s).clone() }
        };
        Ok(Sym(js.symbol(t)))
    })), SYMBOL_PROTO, SYMBOL_STATICS, OBJECT;
    BigInt Some(f("BigInt", 1, |js, this, a| {
        if this == Hole {
            return js.type_error("BigInt is not a constructor");
        }
        let v = a.at(js, 0);
        to_big(js, v)
    })), &[
        f("toString", 0, |js, this, a| {
            let Big(b) = unbox(js, this, "BigInt", "toString")? else { unreachable!() };
            let r = radix(js, a)?;
            let n = js.big(b);
            let t = if r == 10 { n.to_string() } else { big_radix(n, r) };
            js.str(&t)
        }),
        f("valueOf", 0, |js, this, _| unbox(js, this, "BigInt", "valueOf")),
        w("@@toStringTag", What::Str("BigInt")),
    ], &[
        f("asIntN", 2, |js, _, a| { let (n, v) = bits(js, a)?; js.new_big(Some(if n == 0 { 0 } else if n >= 128 { v } else { v << (128 - n) >> (128 - n) })) }),
        f("asUintN", 2, |js, _, a| { let (n, v) = bits(js, a)?; js.new_big(if n >= 127 { Some(v).filter(|v| *v >= 0) } else { Some(v & ((1i128 << n) - 1)) }) }),
    ], OBJECT;
    Date Some(f("Date", 7, date::new_date)), date::DATE_PROTO, date::DATE_STATICS, OBJECT;
    RegExp Some(f("RegExp", 2, regexp::regexp)), regexp::REGEX_PROTO, regexp::REGEX_STATICS, OBJECT;
    Map Some(f("Map", 0, |js, this, a| new_table(js, this, a, Class::Map))), MAP_PROTO, &[js("groupBy", GROUP_MAP)], OBJECT;
    Set Some(f("Set", 0, |js, this, a| new_table(js, this, a, Class::Set))), SET_PROTO, &[], OBJECT;
    WeakMap Some(f("WeakMap", 0, |js, this, a| new_table(js, this, a, Class::WeakMap))), WEAK_MAP_PROTO, &[], OBJECT;
    WeakSet Some(f("WeakSet", 0, |js, this, a| new_table(js, this, a, Class::WeakSet))), WEAK_SET_PROTO, &[], OBJECT;
    Error error!("Error", OBJECT), ERROR_PROTO, &[], OBJECT;
    TypeError error!("TypeError", ERROR), &[w("name", What::Str("TypeError")), w("message", What::Str(""))], &[], ERROR;
    RangeError error!("RangeError", ERROR), &[w("name", What::Str("RangeError")), w("message", What::Str(""))], &[], ERROR;
    ReferenceError error!("ReferenceError", ERROR), &[w("name", What::Str("ReferenceError")), w("message", What::Str(""))], &[], ERROR;
    SyntaxError error!("SyntaxError", ERROR), &[w("name", What::Str("SyntaxError")), w("message", What::Str(""))], &[], ERROR;
    EvalError error!("EvalError", ERROR), &[w("name", What::Str("EvalError")), w("message", What::Str(""))], &[], ERROR;
    URIError error!("URIError", ERROR), &[w("name", What::Str("URIError")), w("message", What::Str(""))], &[], ERROR;
    InternalError error!("InternalError", ERROR), &[w("name", What::Str("InternalError")), w("message", What::Str(""))], &[], ERROR;
    AggregateError error!("AggregateError", ERROR), &[w("name", What::Str("AggregateError")), w("message", What::Str(""))], &[], ERROR;
    Iterator None, ITER_PROTO, &[], OBJECT;
    Generator None, GEN_PROTO, &[], Some(Class::Iterator);
    Bson None, mongo::BSON_PROTO, &[], OBJECT;
    ObjectId Some(f("ObjectId", 1, mongo::new_oid)), mongo::OID_PROTO, mongo::OID_STATICS, OBJECT;
    NumberLong Some(f("NumberLong", 1, mongo::new_long)), mongo::LONG_PROTO, &[], OBJECT;
    NumberInt Some(f("NumberInt", 1, mongo::new_int)), mongo::INT_PROTO, &[], OBJECT;
    NumberDecimal Some(f("NumberDecimal", 1, mongo::new_dec)), mongo::DEC_PROTO, &[], OBJECT;
    BinData Some(f("BinData", 2, mongo::new_bin)), mongo::BIN_PROTO, &[], OBJECT;
    Timestamp Some(f("Timestamp", 2, mongo::new_ts)), mongo::TS_PROTO, &[], OBJECT;
    MinKey Some(f("MinKey", 0, |js, _, _| js.ctor(Class::MinKey).map(Obj))), mongo::KEY_PROTO, mongo::MINKEY_STATICS, OBJECT;
    MaxKey Some(f("MaxKey", 0, |js, _, _| js.ctor(Class::MaxKey).map(Obj))), mongo::KEY_PROTO, mongo::MAXKEY_STATICS, OBJECT;
    DbRef Some(f("DBRef", 2, mongo::new_ref)), mongo::REF_PROTO, &[], OBJECT;
    DbPointer Some(f("DBPointer", 2, mongo::new_pointer)), mongo::POINTER_PROTO, &[], OBJECT;
    Code Some(f("Code", 2, mongo::new_code)), mongo::CODE_PROTO, &[], OBJECT;
}
const ERROR: Option<Class> = Some(Class::Error);

pub fn def(c: Class) -> &'static ClassDef {
    &CLASSES[c as usize]
}
/// The names in all tables, for the list of names.
pub fn all_names() -> Vec<&'static str> {
    fn walk(t: &'static [Spec], o: &mut Vec<&'static str>) {
        for s in t {
            o.push(s.name);
            if let What::Obj(t) = s.what {
                walk(t, o);
            }
        }
    }
    let mut o = vec![];
    walk(GLOBALS, &mut o);
    for c in &CLASSES {
        walk(c.proto, &mut o);
        walk(c.statics, &mut o);
    }
    o
}
/// Makes the property a table describes.
pub fn make(vm: &mut Js, s: &'static Spec, k: Key, global: bool) -> R<Prop> {
    let old = std::mem::replace(&mut vm.vm.in_native, true);
    let mark = vm.vm.temp.len();
    let r = make_val(vm, s);
    vm.vm.in_native = old;
    vm.vm.temp.truncate(mark);
    let val = r?;
    let fixed = !global || matches!(s.what, What::Undef | What::Num(_));
    Ok(Prop {
        key: k,
        flags: if let What::Get(_) = s.what {
            ACC
        } else if fixed {
            0
        } else {
            W | CF
        },
        val,
    })
}
fn make_val(js: &mut Js, s: &'static Spec) -> R<Val> {
    Ok(match &s.what {
        What::Fn(_) | What::Get(_) => {
            let p = js.proto(Class::Function)?;
            let o = js.make(Kind::Native(s, None), p)?;
            js.o_mut(o).flags |= FIXED | KEEP;
            if let What::Fn(_) = s.what {
                return Ok(Obj(o));
            }
            Obj(js.make(Kind::Pair(Obj(o), Undef), 0)?)
        }
        What::Js(src) => return snippet(js, src),
        What::Num(d) => Num(*d),
        What::Str(t) => match t.strip_prefix("Symbol.") {
            Some(n) => Sym(well_known(SYMBOLS.iter().position(|s| *s == n).unwrap_or(0))),
            None => js.str(t)?,
        },
        What::Bool(b) => Bool(*b),
        What::Class(c) => Obj(js.ctor(*c)?),
        What::Obj(t) => {
            let p = js.proto(Class::Object)?;
            Obj(js.lazy_obj(Kind::Plain, p, t)?)
        }
        What::Global => Obj(js.vm.global),
        What::Undef => Undef,
    })
}
/// Something the library has in JavaScript, compiled at its first use.
pub fn snippet(js: &mut Js, src: &'static str) -> R<Val> {
    let id = src.as_ptr() as usize;
    if let Some(v) = js.vm.made.get(&id) {
        return Ok(*v);
    }
    let (m, _) = compile(src, true).unwrap_or_else(|e| panic!("{} at {} in {src}", e.msg, e.pos));
    let m = js.load_module(&Arc::new(m))?;
    let v = js.evaluate(m)?;
    js.keep(v);
    // anything but a lone function has parts that must be found again
    js.vm.rooted |= !matches!(v, Obj(o) if matches!(&js.o(o).kind, Kind::Func(c) if c.ups.is_empty() && js.o(o).props.is_empty()));
    js.vm.made.insert(id, v);
    Ok(v)
}
/// The value a wrapper object holds.
fn unbox(js: &mut Js, v: Val, class: &str, name: &str) -> R<Val> {
    let p = if let Obj(o) = v
        && let Kind::Boxed(p) = js.o(o).kind
    {
        p
    } else {
        v
    };
    let t = js.type_of(p);
    if t.eq_ignore_ascii_case(class) {
        return Ok(p);
    }
    let t = if v == Null { "null" } else { js.type_of(v) };
    js.type_error(format!("{class}.prototype.{name} called on incompatible {t}"))
}
/// The function given as an argument.
pub fn func(js: &mut Js, a: &Args, i: usize, whose: &str) -> R<Val> {
    let v = a.at(js, i);
    if js.callable(v) {
        return Ok(v);
    }
    if a.1 <= i {
        return js.type_error(format!("missing argument {i} when calling function {whose}"));
    }
    let s = js.show(v);
    js.type_error(format!("{s} is not a function"))
}

//! What scripts find built in, as tables: a name, how many arguments, and a function here or a few lines of JavaScript for
//! what is seldom used. Nothing of it exists in a Vm before a script asks for it.
use crate::scripts::js_comp::compile;
use crate::scripts::js_num;
use crate::scripts::js_parse::Text;
use crate::scripts::js_run::Mode;
use crate::scripts::js_text;
use crate::scripts::js_types;
use crate::scripts::js_vm::{Val::*, *};
use std::sync::Arc;

#[path = "js_array.rs"]
mod array;
pub use array::*;
#[path = "js_prim.rs"]
mod prim;
pub(crate) use prim::text_of;
pub use prim::*;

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
    Function Some(f("Function", 1, |js, _, a| js_types::function(js, a))), FUNCTION_PROTO, &[], OBJECT;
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
    Date Some(f("Date", 7, js_types::new_date)), js_types::DATE_PROTO, js_types::DATE_STATICS, OBJECT;
    RegExp Some(f("RegExp", 2, js_text::regexp)), js_text::REGEX_PROTO, js_text::REGEX_STATICS, OBJECT;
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
    Bson None, js_types::BSON_PROTO, &[], OBJECT;
    ObjectId Some(f("ObjectId", 1, js_types::new_oid)), js_types::OID_PROTO, js_types::OID_STATICS, OBJECT;
    NumberLong Some(f("NumberLong", 1, js_types::new_long)), js_types::LONG_PROTO, &[], OBJECT;
    NumberInt Some(f("NumberInt", 1, js_types::new_int)), js_types::INT_PROTO, &[], OBJECT;
    NumberDecimal Some(f("NumberDecimal", 1, js_types::new_dec)), js_types::DEC_PROTO, &[], OBJECT;
    BinData Some(f("BinData", 2, js_types::new_bin)), js_types::BIN_PROTO, &[], OBJECT;
    Timestamp Some(f("Timestamp", 2, js_types::new_ts)), js_types::TS_PROTO, &[], OBJECT;
    MinKey Some(f("MinKey", 0, |js, _, _| js.ctor(Class::MinKey).map(Obj))), js_types::KEY_PROTO, js_types::MINKEY_STATICS, OBJECT;
    MaxKey Some(f("MaxKey", 0, |js, _, _| js.ctor(Class::MaxKey).map(Obj))), js_types::KEY_PROTO, js_types::MAXKEY_STATICS, OBJECT;
    DbRef Some(f("DBRef", 2, js_types::new_ref)), js_types::REF_PROTO, &[], OBJECT;
    DbPointer Some(f("DBPointer", 2, js_types::new_pointer)), js_types::POINTER_PROTO, &[], OBJECT;
    Code Some(f("Code", 2, js_types::new_code)), js_types::CODE_PROTO, &[], OBJECT;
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
pub fn pow(x: f64, y: f64) -> f64 {
    if y.is_nan() || x.abs() == 1.0 && y.is_infinite() { f64::NAN } else { x.powf(y) }
}
fn radix(js: &mut Js, a: &Args) -> R<u32> {
    let r = match a.at(js, 0) {
        Undef => 10.0,
        v => js.to_int(v)?,
    };
    if !(2.0..=36.0).contains(&r) {
        return js.range_error("radix must be an integer at least 2 and no greater than 36");
    }
    Ok(r as u32)
}

// ---- BigInt ----

/// A whole number written like 12, 0x1f or 12n.
pub fn read_big(s: &str) -> Option<i128> {
    let s = s.trim_matches(crate::scripts::js_parse::space);
    let (neg, t) = match s.strip_prefix('-') {
        Some(t) => (true, t),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    };
    let base = match t.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 10,
    };
    let digits = if base == 10 { t } else { &t[2..] };
    if digits.is_empty() {
        return s.is_empty().then_some(0);
    }
    if digits.starts_with(['+', '-']) {
        return None;
    }
    i128::from_str_radix(digits, base).ok().map(|n| if neg { -n } else { n })
}
fn to_big(js: &mut Js, v: Val) -> R<Val> {
    match js.primitive(v, "number")? {
        v @ Big(_) => Ok(v),
        Num(d) if d.fract() != 0.0 || !d.is_finite() => js.range_error(format!("{} can't be converted to BigInt because it isn't an integer", js_num::show(d))),
        Num(d) => js.new_big(Some(d as i128).filter(|_| d.abs() < 1.7e38)),
        Bool(b) => js.new_big(Some(b as i128)),
        Str(s) => {
            let t = js.string(s);
            match read_big(&t) {
                Some(n) => js.new_big(Some(n)),
                None => js.throw(Class::SyntaxError, "invalid BigInt syntax"),
            }
        }
        v => {
            let s = js.show(v);
            js.type_error(format!("can't convert {s} to BigInt"))
        }
    }
}
fn bits(js: &mut Js, a: &Args) -> R<(u32, i128)> {
    let n = js.to_int(a.at(js, 0))?;
    let v = a.at(js, 1);
    if let Num(d) = v {
        return js.type_error(format!("can't convert {} to BigInt", crate::scripts::js_num::show(d)));
    }
    let Big(b) = to_big(js, v)? else { unreachable!() };
    Ok((n.clamp(0.0, 1e6) as u32, js.big(b)))
}
fn big_radix(n: i128, r: u32) -> String {
    let (mut u, mut o) = (n.unsigned_abs(), vec![]);
    while u > 0 || o.is_empty() {
        o.push(char::from_digit((u % r as u128) as u32, r).unwrap());
        u /= r as u128;
    }
    if n < 0 {
        o.push('-');
    }
    o.iter().rev().collect()
}

// ---- Object and Function ----

static OBJECT_PROTO: &[Spec] = &[
    c("constructor", Class::Object),
    f("toString", 0, |js, this, _| {
        let t = tag_of(js, this)?;
        js.str(&t)
    }),
    f("toLocaleString", 0, |js, this, _| {
        let f = js.get(this, key::TO_STRING)?;
        js.call(f, this, &[])
    }),
    f("valueOf", 0, |js, this, _| js.to_object(this).map(Obj)),
    f("hasOwnProperty", 1, |js, this, a| {
        let k = js.to_key(a.at(js, 0))?;
        let o = js.to_object(this)?;
        Ok(Bool(js.own(o, k)?.is_some()))
    }),
    f("isPrototypeOf", 1, |js, this, a| {
        let (Obj(o), Obj(mut x)) = (this, a.at(js, 0)) else { return Ok(Bool(false)) };
        while x != 0 {
            x = js.o(x).proto;
            js.work(1)?;
            if x == o {
                return Ok(Bool(true));
            }
        }
        Ok(Bool(false))
    }),
    f("propertyIsEnumerable", 1, |js, this, a| {
        let k = js.to_key(a.at(js, 0))?;
        let o = js.to_object(this)?;
        Ok(Bool(js.own(o, k)?.is_some_and(|p| p.flags & EN != 0)))
    }),
    getter("__proto__", |js, this, _| {
        let o = js.to_object(this)?;
        Ok(proto_val(js, o))
    }),
    f("__defineGetter__", 2, |js, this, a| legacy(js, this, a, true)),
    f("__defineSetter__", 2, |js, this, a| legacy(js, this, a, false)),
    js("__lookupGetter__", "function(k){for(let o=this;o;o=Object.getPrototypeOf(o)){const d=Object.getOwnPropertyDescriptor(o,k);if(d)return d.get}}"),
    js("__lookupSetter__", "function(k){for(let o=this;o;o=Object.getPrototypeOf(o)){const d=Object.getOwnPropertyDescriptor(o,k);if(d)return d.set}}"),
    f("bsonsize", 1, js_types::bson_size),
];
fn legacy(js: &mut Js, this: Val, a: &Args, getter: bool) -> R<Val> {
    let (k, o) = (js.to_key(a.at(js, 0))?, js.to_object(this)?);
    let g = func(js, a, 1, "Object.prototype.__defineGetter__")?;
    js.define_accessor(o, k, g, getter, EN | CF)?;
    Ok(Undef)
}
fn proto_val(js: &Js, o: Id) -> Val {
    match js.o(o).proto {
        0 => Null,
        p => Obj(p),
    }
}
pub fn tag_of(js: &mut Js, v: Val) -> R<String> {
    let n = match v {
        Undef | Hole | Cell(_) => "Undefined",
        Null => "Null",
        v => {
            let o = js.to_object(v)?;
            if let Str(s) = js.get(Obj(o), TO_STRING_TAG)? {
                return Ok(format!("[object {}]", js.string(s)));
            }
            match &js.o(o).kind {
                Kind::Native(_, Some(Class::MinKey)) => "MinKey",
                Kind::Native(_, Some(Class::MaxKey)) => "MaxKey",
                Kind::Map(_) | Kind::Set(_) | Kind::Gen(_) => "Object",
                _ => js.class_name(o),
            }
        }
    };
    Ok(format!("[object {n}]"))
}
fn object(js: &mut Js, a: &Args, i: usize, whose: &str) -> R<Id> {
    match a.at(js, i) {
        Obj(o) => Ok(o),
        _ if a.1 <= i => js.type_error(format!("{whose} requires at least {} argument{}, but only {} passed", i + 1, if i == 0 { "" } else { "s" }, a.1)),
        v => {
            let s = js.show(v);
            js.type_error(format!("{s} is not a non-null object"))
        }
    }
}
/// Reads what defineProperty is given: which flags are named and set, the value, getter and setter.
fn descriptor(js: &mut Js, d: Val) -> R<(u8, u8, Option<Val>, Option<Val>, Option<Val>)> {
    let Obj(o) = d else {
        let s = js.show(d);
        return js.type_error(format!("{s} is not a non-null object"));
    };
    let (mut named, mut flags) = (0, 0);
    for (k, bit) in [(key::WRITABLE, W), (key::ENUMERABLE, EN), (key::CONFIGURABLE, CF)] {
        if js.has(o, k)? {
            named |= bit;
            let v = js.get(d, k)?;
            if js.truthy(v) {
                flags |= bit;
            }
        }
    }
    let mut read = |k| if js.has(o, k)? { js.get(d, k).map(Some) } else { Ok(None) };
    let (v, g, s) = (read(key::VALUE)?, read(key::GET)?, read(key::SET)?);
    for (x, name) in [(g, "getter"), (s, "setter")] {
        if x.is_some_and(|x| x != Undef && !js.callable(x)) {
            return js.type_error(format!("property descriptor's {name} field is neither undefined nor a function"));
        }
    }
    if (g.is_some() || s.is_some()) && (v.is_some() || named & W != 0) {
        return js.type_error("property descriptors must not specify a value or be writable when a getter or setter has been specified");
    }
    Ok((named, flags, v, g, s))
}
fn define_property(js: &mut Js, o: Id, k: Key, d: Val) -> R<()> {
    let (named, flags, v, g, s) = descriptor(js, d)?;
    let old = js.own(o, k)?;
    let is_acc = g.is_some() || s.is_some();
    match old {
        None if js.o(o).flags & FIXED != 0 => {
            let (n, c) = (js.key_str(k), js.class_name(o));
            return js.type_error(format!("can't define property \"{n}\": {c} is not extensible"));
        }
        Some(p) if p.flags & CF == 0 => {
            let same = !is_acc
                && p.flags & ACC == 0
                && match v {
                    Some(v) => js.strict_eq(v, p.val),
                    None => true,
                };
            if named & flags & CF != 0 || named & EN != 0 && (flags ^ p.flags) & EN != 0 || !same && p.flags & W == 0 {
                let n = js.key_str(k);
                return js.type_error(format!("can't redefine non-configurable property \"{n}\""));
            }
        }
        _ => {}
    }
    let keep = old.map_or(0, |p| p.flags & !named);
    let flags = keep & (W | EN | CF) | flags;
    if k == key::LENGTH && matches!(js.o(o).kind, Kind::Array(_)) {
        return match v {
            Some(v) => js.set_length(o, v),
            None => Ok(()),
        };
    }
    if is_acc {
        if let Some(g) = g {
            js.define_accessor(o, k, g, true, flags)?;
        }
        if let Some(s) = s {
            js.define_accessor(o, k, s, false, flags)?;
        }
        return Ok(());
    }
    // items of arrays have no flags of their own
    match old {
        Some(p) if p.flags & ACC != 0 && v.is_none() && named & W == 0 => js.define(o, k, p.val, flags & !W | ACC),
        _ => {
            let v = v.or(old.filter(|p| p.flags & ACC == 0).map(|p| p.val)).unwrap_or(Undef);
            js.define(o, k, v, flags)
        }
    }
}
fn describe(js: &mut Js, o: Id, k: Key) -> R<Val> {
    let Some(p) = js.own(o, k)? else { return Ok(Undef) };
    let d = js.plain()?;
    if p.flags & ACC != 0 {
        let Obj(x) = p.val else { return Ok(Undef) };
        let Kind::Pair(g, s) = js.o(x).kind else { return Ok(Undef) };
        js.define(d, key::GET, g, DATA)?;
        js.define(d, key::SET, s, DATA)?;
    } else {
        js.define(d, key::VALUE, p.val, DATA)?;
        js.define(d, key::WRITABLE, Bool(p.flags & W != 0), DATA)?;
    }
    js.define(d, key::ENUMERABLE, Bool(p.flags & EN != 0), DATA)?;
    js.define(d, key::CONFIGURABLE, Bool(p.flags & CF != 0), DATA)?;
    Ok(Obj(d))
}
fn lock(js: &mut Js, v: Val, freeze: bool) -> R<Val> {
    if let Obj(o) = v {
        js.fill(o)?;
        let ob = js.o_mut(o);
        ob.flags |= FIXED;
        if freeze && matches!(ob.kind, Kind::Array(_)) {
            ob.flags |= FROZEN;
        }
        for p in &mut ob.props {
            p.flags &= if freeze { !(W | CF) } else { !CF };
        }
    }
    Ok(v)
}
fn locked(js: &mut Js, v: Val, freeze: bool) -> R<Val> {
    let Obj(o) = v else { return Ok(Bool(true)) };
    js.fill(o)?;
    let ob = js.o(o);
    let items = !matches!(&ob.kind, Kind::Array(a) if !a.is_empty()) || ob.flags & FROZEN != 0;
    Ok(Bool(ob.flags & FIXED != 0 && items && ob.props.iter().all(|p| p.flags & CF == 0 && (!freeze || p.flags & (W | ACC) != W))))
}
/// Names, values, or both, of an object's own visible properties.
fn entries(js: &mut Js, v: Val, part: Part) -> R<Val> {
    let o = js.to_object(v)?;
    let r = js.array(vec![])?;
    let Obj(to) = r else { unreachable!() };
    for k in js.keys(o, false, false)? {
        let mark = js.vm.temp.len();
        let name = if part == Part::Values { Undef } else { js.key_val(k)? };
        let val = if part == Part::Keys { Undef } else { js.get(Obj(o), k)? };
        let e = match part {
            Part::Keys => name,
            Part::Values => val,
            _ => js.array(vec![name, val])?,
        };
        js.append(to, e)?;
        js.vm.temp.truncate(mark);
        js.work(4)?;
    }
    Ok(r)
}
static OBJECT_STATICS: &[Spec] = &[
    f("keys", 1, |js, _, a| entries(js, a.at(js, 0), Part::Keys)),
    f("values", 1, |js, _, a| entries(js, a.at(js, 0), Part::Values)),
    f("entries", 1, |js, _, a| entries(js, a.at(js, 0), Part::Both)),
    f("assign", 2, |js, _, a| {
        let o = js.to_object(a.at(js, 0))?;
        for i in 1..a.1 {
            let v = a.at(js, i);
            if matches!(v, Undef | Null) {
                continue;
            }
            let from = js.to_object(v)?;
            for k in js.keys(from, false, true)? {
                let v = js.get(Obj(from), k)?;
                js.set(Obj(o), k, v, true)?;
                js.work(2)?;
            }
        }
        Ok(Obj(o))
    }),
    f("freeze", 1, |js, _, a| lock(js, a.at(js, 0), true)),
    f("seal", 1, |js, _, a| lock(js, a.at(js, 0), false)),
    f("preventExtensions", 1, |js, _, a| {
        if let Obj(o) = a.at(js, 0) {
            js.fill(o)?;
            js.o_mut(o).flags |= FIXED;
        }
        Ok(a.at(js, 0))
    }),
    f("isFrozen", 1, |js, _, a| locked(js, a.at(js, 0), true)),
    f("isSealed", 1, |js, _, a| locked(js, a.at(js, 0), false)),
    f("isExtensible", 1, |js, _, a| Ok(Bool(matches!(a.at(js, 0), Obj(o) if js.o(o).flags & FIXED == 0)))),
    f("create", 2, |js, _, a| {
        let p = match a.at(js, 0) {
            Obj(o) => o,
            Null => 0,
            v => {
                let s = js.show(v);
                return js.type_error(format!("{s} is not an object or null"));
            }
        };
        let o = js.make(Kind::Plain, p)?;
        if a.at(js, 1) != Undef {
            define_all(js, o, a.at(js, 1))?;
        }
        Ok(Obj(o))
    }),
    f("getPrototypeOf", 1, |js, _, a| {
        let o = js.to_object(a.at(js, 0))?;
        Ok(proto_val(js, o))
    }),
    f("setPrototypeOf", 2, |js, _, a| {
        let p = a.at(js, 1);
        if !matches!(p, Obj(_) | Null) {
            let t = js.type_of(p);
            return js.type_error(format!("Object.setPrototypeOf: expected an object or null, got {t}"));
        }
        set_proto(js, a.at(js, 0), p)?;
        Ok(a.at(js, 0))
    }),
    f("defineProperty", 3, |js, _, a| {
        let o = object(js, a, 0, "Object.defineProperty")?;
        let k = js.to_key(a.at(js, 1))?;
        define_property(js, o, k, a.at(js, 2))?;
        Ok(Obj(o))
    }),
    f("defineProperties", 2, |js, _, a| {
        let o = object(js, a, 0, "Object.defineProperties")?;
        define_all(js, o, a.at(js, 1))?;
        Ok(Obj(o))
    }),
    f("getOwnPropertyNames", 1, |js, _, a| {
        let o = js.to_object(a.at(js, 0))?;
        let k = js.keys(o, true, false)?;
        let v = k.into_iter().map(|k| js.key_val(k)).collect::<R<Vec<_>>>()?;
        js.array(v)
    }),
    f("getOwnPropertySymbols", 1, |js, _, a| {
        let o = js.to_object(a.at(js, 0))?;
        let k = js.keys(o, true, true)?;
        js.array(k.into_iter().filter(|k| k.is_symbol()).map(Sym).collect())
    }),
    f("getOwnPropertyDescriptor", 2, |js, _, a| {
        let o = js.to_object(a.at(js, 0))?;
        let k = js.to_key(a.at(js, 1))?;
        describe(js, o, k)
    }),
    f("getOwnPropertyDescriptors", 1, |js, _, a| {
        let (o, r) = (js.to_object(a.at(js, 0))?, js.plain()?);
        for k in js.keys(o, true, true)? {
            let d = describe(js, o, k)?;
            js.define(r, k, d, DATA)?;
        }
        Ok(Obj(r))
    }),
    f("fromEntries", 1, |js, _, a| {
        let r = js.plain()?;
        for e in js.collect_iter(a.at(js, 0))? {
            if !matches!(e, Obj(_)) {
                return js.type_error("iterable for Object.fromEntries should have array-like objects");
            }
            let (k, v) = (js.get(e, Key::index(0))?, js.get(e, Key::index(1))?);
            let k = js.to_key(k)?;
            js.define(r, k, v, DATA)?;
        }
        Ok(Obj(r))
    }),
    f("is", 2, |js, _, a| {
        let (x, y) = (a.at(js, 0), a.at(js, 1));
        Ok(Bool(same_value(js, x, y)))
    }),
    f("hasOwn", 2, |js, _, a| {
        let o = js.to_object(a.at(js, 0))?;
        let k = js.to_key(a.at(js, 1))?;
        Ok(Bool(js.own(o, k)?.is_some()))
    }),
    js("groupBy", "function groupBy(items,fn){const r=Object.create(null);let i=0;for(const x of items){const k=fn(x,i++);if(Object.hasOwn(r,k))r[k].push(x);else r[k]=[x]}return r}"),
    js(
        "extend",
        "function(dst,src,deep){for(const k in src){let v=src[k];if(deep&&typeof v=='object'&&v!==null&&!(v instanceof ObjectId||v instanceof NumberLong||v instanceof Date))v=Object.extend(typeof v.length=='number'?[]:{},v,true);dst[k]=v}return dst}",
    ),
    js("merge", "function(a,b,deep){return Object.extend(Object.extend({},a,deep),b,deep)}"),
    js(
        "deepMerge",
        "function(...all){const r={},ob=x=>x&&typeof x=='object';for(const o of all)for(const k of Object.keys(o||{})){const p=r[k],n=o[k];r[k]=Array.isArray(p)&&Array.isArray(n)?p.concat(...n):ob(p)&&ob(n)?Object.deepMerge(p,n):n}return r}",
    ),
    js("keySet", "function(o){const r=[];for(const k in o)if(!(k in o.__proto__&&o[k]===o.__proto__[k]))r.push(k);return r}"),
    js("__lookupGetter__", "function(k){for(let o=this;o;o=Object.getPrototypeOf(o)){const d=Object.getOwnPropertyDescriptor(o,k);if(d)return d.get}}"),
    js("__lookupSetter__", "function(k){for(let o=this;o;o=Object.getPrototypeOf(o)){const d=Object.getOwnPropertyDescriptor(o,k);if(d)return d.set}}"),
    f("bsonsize", 1, js_types::bson_size),
];
pub fn set_proto(js: &mut Js, v: Val, p: Val) -> R<()> {
    let Obj(o) = v else { return Ok(()) };
    let p = if let Obj(p) = p { p } else { 0 };
    if js.o(o).proto == p {
        return Ok(());
    }
    if js.o(o).flags & FIXED != 0 {
        return js.type_error("can't set prototype of this object");
    }
    let mut x = p;
    while x != 0 {
        if x == o {
            return js.type_error("can't set prototype: it would cause a prototype chain cycle");
        }
        js.work(1)?;
        x = js.o(x).proto;
    }
    js.vm.rooted |= js.o(o).flags & KEEP != 0;
    js.o_mut(o).proto = p;
    Ok(())
}
fn define_all(js: &mut Js, o: Id, d: Val) -> R<()> {
    let from = js.to_object(d)?;
    for k in js.keys(from, false, true)? {
        let v = js.get(d, k)?;
        define_property(js, o, k, v)?;
    }
    Ok(())
}
fn same_value(js: &mut Js, x: Val, y: Val) -> bool {
    match (x, y) {
        (Num(a), Num(b)) => a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan(),
        _ => js.strict_eq(x, y),
    }
}
static FUNCTION_PROTO: &[Spec] = &[
    f("call", 1, |js, this, a| {
        let args = a.from(js, 1);
        js.call(this, a.at(js, 0), &args)
    }),
    f("apply", 2, |js, this, a| {
        let args = match a.at(js, 1) {
            Undef | Null => vec![],
            Obj(o) => items(js, o)?,
            _ => return js.type_error("second argument to Function.prototype.apply must be an array"),
        };
        js.call(this, a.at(js, 0), &args)
    }),
    f("bind", 1, |js, this, a| {
        if !js.callable(this) {
            return js.type_error("Function.prototype.bind called on incompatible target");
        }
        let (to, args) = (a.at(js, 0), a.from(js, 1));
        let p = js.proto(Class::Function)?;
        Ok(Obj(js.make(Kind::Bound(Box::new((this, to, args))), p)?))
    }),
    f("toString", 0, |js, this, _| match this {
        Obj(o) if js.callable(this) => {
            let t = js.fn_text(o);
            js.str(&t)
        }
        _ => js.type_error("Function.prototype.toString called on incompatible object"),
    }),
];

// ---- errors ----

fn new_error(js: &mut Js, _: Val, a: &Args, name: &'static str) -> R<Val> {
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
static ERROR_PROTO: &[Spec] = &[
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

// ---- symbols ----

static SYMBOL_PROTO: &[Spec] = &[
    f("toString", 0, |js, this, _| {
        let Sym(k) = unbox(js, this, "Symbol", "toString")? else { unreachable!() };
        let t = format!("Symbol({})", js.key_str(k));
        js.str(&t)
    }),
    f("valueOf", 0, |js, this, _| unbox(js, this, "Symbol", "valueOf")),
    getter("description", |js, this, _| {
        let Sym(k) = unbox(js, this, "Symbol", "description")? else { unreachable!() };
        let t = js.key_str(k);
        js.str(&t)
    }),
    w("@@toStringTag", What::Str("Symbol")),
    f("@@toPrimitive", 1, |js, this, _| unbox(js, this, "Symbol", "[Symbol.toPrimitive]")),
];
static SYMBOL_STATICS: &[Spec] = &[
    f("for", 1, |js, _, a| {
        let s = js.to_string(a.at(js, 0))?;
        let t = js.flat(s).clone();
        if let Some(k) = js.vm.registry.get(&t) {
            return Ok(Sym(*k));
        }
        let k = js.symbol(t.clone());
        js.vm.registry.insert(t, k);
        Ok(Sym(k))
    }),
    f("keyFor", 1, |js, _, a| match a.at(js, 0) {
        Sym(k) => match js.vm.registry.iter().find(|x| *x.1 == k).map(|x| x.0.clone()) {
            Some(t) => js.text(t).map(Str),
            None => Ok(Undef),
        },
        v => {
            let s = js.show(v);
            js.type_error(format!("{s} is not a symbol"))
        }
    }),
    w("iterator", What::Str("Symbol.iterator")),
    w("asyncIterator", What::Str("Symbol.asyncIterator")),
    w("hasInstance", What::Str("Symbol.hasInstance")),
    w("toPrimitive", What::Str("Symbol.toPrimitive")),
    w("toStringTag", What::Str("Symbol.toStringTag")),
    w("species", What::Str("Symbol.species")),
    w("isConcatSpreadable", What::Str("Symbol.isConcatSpreadable")),
    w("unscopables", What::Str("Symbol.unscopables")),
    w("match", What::Str("Symbol.match")),
    w("matchAll", What::Str("Symbol.matchAll")),
    w("replace", What::Str("Symbol.replace")),
    w("search", What::Str("Symbol.search")),
    w("split", What::Str("Symbol.split")),
];

// ---- Map and Set ----

fn map_key(js: &mut Js, v: Val) -> MapKey {
    match v {
        Str(s) => MapKey::S(js.flat(s).clone()),
        Num(d) if d.is_nan() => MapKey::N(f64::NAN.to_bits()),
        Num(d) => MapKey::N((d + 0.0).to_bits()),
        Big(b) => MapKey::B(js.big(b)),
        Bool(b) => MapKey::O(1, b as u32),
        Obj(o) => MapKey::O(2, o),
        Sym(k) => MapKey::O(3, k.0),
        Null => MapKey::O(4, 0),
        _ => MapKey::O(5, 0),
    }
}
fn new_table(js: &mut Js, this: Val, a: &Args, c: Class) -> R<Val> {
    let name = def(c).make.as_ref().unwrap().name;
    if this != Hole {
        return js.type_error(format!("calling a builtin {name} constructor without new is forbidden"));
    }
    let p = js.proto(c)?;
    let is_map = matches!(c, Class::Map | Class::WeakMap);
    let o = js.make(if is_map { Kind::Map(Box::default()) } else { Kind::Set(Box::default()) }, p)?;
    let v = a.at(js, 0);
    if matches!(v, Undef | Null) {
        return Ok(Obj(o));
    }
    let it = js.iter_of(v)?;
    while let Some(e) = js.iter_next(it)? {
        let mark = js.vm.temp.len();
        js.vm.temp.push(e);
        js.work(2)?;
        if is_map {
            if !matches!(e, Obj(_)) {
                return js.type_error(format!("iterable for {name} should have array-like objects"));
            }
            let (k, v) = (js.get(e, Key::index(0))?, js.get(e, Key::index(1))?);
            table_set(js, Obj(o), k, v, c)?;
        } else {
            table_set(js, Obj(o), e, e, c)?;
        }
        js.vm.temp.truncate(mark);
    }
    Ok(Obj(o))
}
fn table<'j>(js: &'j mut Js, this: Val, name: &str) -> R<&'j mut Table> {
    let ok = matches!(this, Obj(o) if matches!(js.o(o).kind, Kind::Map(_) | Kind::Set(_)));
    if !ok {
        let s = match this {
            Obj(o) => js.class_name(o),
            Null => "null",
            v => js.type_of(v),
        };
        return js.type_error(format!("{name} method called on incompatible {s}"));
    }
    let Obj(o) = this else { unreachable!() };
    match &mut js.o_mut(o).kind {
        Kind::Map(t) | Kind::Set(t) => Ok(t),
        _ => unreachable!(),
    }
}
fn table_set(js: &mut Js, this: Val, k: Val, v: Val, c: Class) -> R<Val> {
    if matches!(c, Class::WeakMap | Class::WeakSet) && !matches!(k, Obj(_) | Sym(_)) {
        let s = js.show(k);
        return js.type_error(if c == Class::WeakMap { format!("WeakMap key {s} must be an object or an unregistered symbol") } else { format!("WeakSet value {s} must be an object or an unregistered symbol") });
    }
    let mk = map_key(js, k);
    let k = if k == Num(-0.0) { Num(0.0) } else { k };
    let t = table(js, this, "set")?;
    if let Some(&i) = t.find.get(&mk) {
        t.list[i as usize].1 = v;
        return Ok(this);
    }
    let n = mk.bytes();
    t.find.insert(mk, t.list.len() as u32);
    t.list.push((k, v));
    t.bytes += n;
    js.grow(80 + n)?;
    Ok(this)
}
fn table_get(js: &mut Js, this: Val, a: &Args, name: &str) -> R<Option<Val>> {
    let k = map_key(js, a.at(js, 0));
    let t = table(js, this, name)?;
    Ok(t.find.get(&k).map(|i| t.list[*i as usize].1))
}
/// Drops the list of a table that has no entry left, with the gaps that walks would else step over for good.
fn start_over(t: &mut Table) {
    t.list.clear();
    t.walked = 0;
    t.round = t.round.wrapping_add(1);
}
fn table_delete(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    let k = map_key(js, a.at(js, 0));
    let t = table(js, this, "delete")?;
    let Some(i) = t.find.remove(&k) else { return Ok(Bool(false)) };
    t.bytes -= k.bytes();
    t.list[i as usize] = (Hole, Hole);
    if t.find.is_empty() {
        start_over(t);
        return Ok(Bool(true));
    }
    // gaps at the end can go, down to where walks have been
    while t.list.len() > t.walked as usize && t.list.last().is_some_and(|e| e.0 == Hole) {
        t.list.pop();
    }
    Ok(Bool(true))
}
fn table_each(js: &mut Js, this: Val, a: &Args, name: &str) -> R<Val> {
    let mut i = 0;
    let mut round = table(js, this, "forEach")?.round;
    let f = func(js, a, 0, name)?;
    let mark = js.vm.temp.len();
    loop {
        let t = table(js, this, "forEach")?;
        if t.round != round {
            (i, round) = (0, t.round);
        }
        let Some(&(k, v)) = t.list.get(i) else { break };
        i += 1;
        let t = table(js, this, "forEach")?;
        t.walked = t.walked.max(i as u32);
        if k != Hole {
            js.call(f, a.at(js, 1), &[v, k, this])?;
            js.vm.temp.truncate(mark);
        }
        js.work(1)?;
    }
    Ok(Undef)
}
fn table_iter(js: &mut Js, this: Val, part: Part, name: &str) -> R<Val> {
    table(js, this, name)?;
    js.new_iter(this, part).map(Obj)
}
fn table_clear(js: &mut Js, this: Val, _: &Args) -> R<Val> {
    let t = table(js, this, "clear")?;
    t.find.clear();
    t.bytes = 0;
    start_over(t);
    Ok(Undef)
}
static MAP_PROTO: &[Spec] = &[
    c("constructor", Class::Map),
    f("get", 1, |js, this, a| Ok(table_get(js, this, a, "get")?.unwrap_or(Undef))),
    f("set", 2, |js, this, a| table_set(js, this, a.at(js, 0), a.at(js, 1), Class::Map)),
    f("has", 1, |js, this, a| Ok(Bool(table_get(js, this, a, "has")?.is_some()))),
    f("delete", 1, table_delete),
    f("clear", 0, table_clear),
    getter("size", |js, this, _| table(js, this, "get size").map(|t| Num(t.find.len() as f64))),
    f("forEach", 1, |js, this, a| table_each(js, this, a, "Map.prototype.forEach")),
    f("keys", 0, |js, this, _| table_iter(js, this, Part::Keys, "keys")),
    f("values", 0, |js, this, _| table_iter(js, this, Part::Values, "values")),
    f("entries", 0, |js, this, _| table_iter(js, this, Part::Both, "entries")),
    f("@@iterator", 0, |js, this, _| table_iter(js, this, Part::Both, "entries")),
    w("@@toStringTag", What::Str("Map")),
];
const GROUP_MAP: &str = "function groupBy(items,fn){const r=new Map;let i=0;for(const x of items){const k=fn(x,i++);if(r.has(k))r.get(k).push(x);else r.set(k,[x])}return r}";
static SET_PROTO: &[Spec] = &[
    c("constructor", Class::Set),
    f("add", 1, |js, this, a| table_set(js, this, a.at(js, 0), a.at(js, 0), Class::Set)),
    f("has", 1, |js, this, a| Ok(Bool(table_get(js, this, a, "has")?.is_some()))),
    f("delete", 1, table_delete),
    f("clear", 0, table_clear),
    getter("size", |js, this, _| table(js, this, "get size").map(|t| Num(t.find.len() as f64))),
    f("forEach", 1, |js, this, a| table_each(js, this, a, "Set.prototype.forEach")),
    f("keys", 0, |js, this, _| table_iter(js, this, Part::Values, "keys")),
    f("values", 0, |js, this, _| table_iter(js, this, Part::Values, "values")),
    f("entries", 0, |js, this, _| table_iter(js, this, Part::Both, "entries")),
    f("@@iterator", 0, |js, this, _| table_iter(js, this, Part::Values, "values")),
    js("union", "function union(o){const r=new Set(this);for(const x of o.keys())r.add(x);return r}"),
    js("intersection", "function intersection(o){const r=new Set;for(const x of this)if(o.has(x))r.add(x);return r}"),
    js("difference", "function difference(o){const r=new Set;for(const x of this)if(!o.has(x))r.add(x);return r}"),
    js("symmetricDifference", "function symmetricDifference(o){const r=new Set(this);for(const x of o.keys())if(this.has(x))r.delete(x);else r.add(x);return r}"),
    js("isSubsetOf", "function isSubsetOf(o){for(const x of this)if(!o.has(x))return false;return true}"),
    js("isSupersetOf", "function isSupersetOf(o){for(const x of o.keys())if(!this.has(x))return false;return true}"),
    js("isDisjointFrom", "function isDisjointFrom(o){for(const x of this)if(o.has(x))return false;return true}"),
    w("@@toStringTag", What::Str("Set")),
];
static WEAK_MAP_PROTO: &[Spec] = &[
    f("get", 1, |js, this, a| Ok(table_get(js, this, a, "get")?.unwrap_or(Undef))),
    f("set", 2, |js, this, a| table_set(js, this, a.at(js, 0), a.at(js, 1), Class::WeakMap)),
    f("has", 1, |js, this, a| Ok(Bool(table_get(js, this, a, "has")?.is_some()))),
    f("delete", 1, table_delete),
    w("@@toStringTag", What::Str("WeakMap")),
];
static WEAK_SET_PROTO: &[Spec] = &[
    f("add", 1, |js, this, a| table_set(js, this, a.at(js, 0), a.at(js, 0), Class::WeakSet)),
    f("has", 1, |js, this, a| Ok(Bool(table_get(js, this, a, "has")?.is_some()))),
    f("delete", 1, table_delete),
    w("@@toStringTag", What::Str("WeakSet")),
];

// ---- iterators and promises ----

pub fn step(js: &mut Js, v: Val, done: bool) -> R<Val> {
    let o = js.plain()?;
    js.define(o, key::VALUE, v, DATA)?;
    js.define(o, key::DONE, Bool(done), DATA)?;
    Ok(Obj(o))
}
static ITER_PROTO: &[Spec] = &[
    f("next", 0, |js, this, _| {
        let Obj(o) = this else { return js.type_error("next method called on incompatible receiver") };
        if !matches!(js.o(o).kind, Kind::Iter(_)) {
            return js.type_error("next method called on incompatible Object");
        }
        let v = js.iter_next(o)?;
        step(js, v.unwrap_or(Undef), v.is_none())
    }),
    f("@@iterator", 0, |_, this, _| Ok(this)),
    getter("@@toStringTag", |js, this, _| {
        let of = match this {
            Obj(o) => match &js.o(o).kind {
                Kind::Iter(i) => i.of,
                _ => Undef,
            },
            _ => Undef,
        };
        let n = match of {
            Str(_) => "String Iterator".into(),
            Obj(o) => format!("{} Iterator", js.class_name(o)),
            _ => "Iterator".into(),
        };
        js.str(&n)
    }),
    js("map", "function map(f){const t=this;return function*(){let i=0;for(const x of t)yield f(x,i++)}()}"),
    js("filter", "function filter(f){const t=this;return function*(){let i=0;for(const x of t)if(f(x,i++))yield x}()}"),
    js("take", "function take(n){const t=this;return function*(){let i=0;if(n>0)for(const x of t){yield x;if(++i>=n)return}}()}"),
    js("drop", "function drop(n){const t=this;return function*(){let i=0;for(const x of t)if(i++>=n)yield x}()}"),
    js("flatMap", "function flatMap(f){const t=this;return function*(){let i=0;for(const x of t)yield* f(x,i++)}()}"),
    js("toArray", "function toArray(){return [...this]}"),
    js("forEach", "function forEach(f){let i=0;for(const x of this)f(x,i++)}"),
    js("some", "function some(f){let i=0;for(const x of this)if(f(x,i++))return true;return false}"),
    js("every", "function every(f){let i=0;for(const x of this)if(!f(x,i++))return false;return true}"),
    js("find", "function find(f){let i=0;for(const x of this)if(f(x,i++))return x}"),
    js(
        "reduce",
        "function reduce(f,...a){let i=0,has=a.length>0,r=a[0];for(const x of this){if(has)r=f(r,x,i);else{r=x;has=true}i++}if(!has)throw new TypeError('reduce of empty iterator with no initial value');return r}",
    ),
];
fn generate(js: &mut Js, this: Val, a: &Args, mode: Mode) -> R<Val> {
    let Obj(g) = this else { return js.type_error("next method called on incompatible receiver") };
    let v = js.resume(g, mode, a.at(js, 0))?;
    let done = js.gen_done(g);
    step(js, v, done)
}
static GEN_PROTO: &[Spec] = &[
    f("next", 1, |js, this, a| generate(js, this, a, Mode::Next)),
    f("return", 1, |js, this, a| generate(js, this, a, Mode::Return)),
    f("throw", 1, |js, this, a| generate(js, this, a, Mode::Throw)),
    w("@@toStringTag", What::Str("Generator")),
];
/// Runs an async function: a generator that gives out what it waits for.
pub fn run_async(js: &mut Js, g: Val) -> R<Val> {
    let f = snippet(js, "g=>new Promise((ok,no)=>{const go=(m,v)=>{let r;try{r=g[m](v)}catch(e){return no(e)}if(r.done)ok(r.value);else Promise.resolve(r.value).then(v=>go('next',v),e=>go('throw',e))};go('next')})")?;
    js.call(f, Undef, &[g])
}
const PROMISE: &str = "class Promise{
#s=0;#v;#w=[];
constructor(f){
 if(typeof f!='function')throw new TypeError('Argument 1 of Promise.constructor is not an object');
 let over=false;const once=g=>v=>{if(!over){over=true;g(v)}};
 const no=v=>this.#end(2,v),ok=v=>{
  if(v===this)return no(new TypeError('A promise cannot be resolved with itself.'));
  if(v!==null&&(typeof v=='object'||typeof v=='function')){
   let t;try{t=v.then}catch(e){return no(e)}
   if(typeof t=='function'){__job(()=>{let d=false;try{t.call(v,x=>{if(!d){d=true;ok(x)}},x=>{if(!d){d=true;no(x)}})}catch(e){if(!d){d=true;no(e)}}});return}
  }
  this.#end(1,v)};
 try{f(once(ok),once(no))}catch(e){once(no)(e)}
}
#end(s,v){if(this.#s)return;this.#s=s;this.#v=v;for(const w of this.#w)__job(w);this.#w=[]}
then(a,b){return new Promise((ok,no)=>{const run=()=>{const f=this.#s==1?a:b;if(typeof f!='function')return this.#s==1?ok(this.#v):no(this.#v);let r;try{r=f(this.#v)}catch(e){return no(e)}ok(r)};if(this.#s)__job(run);else this.#w.push(run)})}
catch(b){return this.then(undefined,b)}
finally(f){return this.then(v=>Promise.resolve(f()).then(()=>v),e=>Promise.resolve(f()).then(()=>{throw e}))}
get [Symbol.toStringTag](){return 'Promise'}
static resolve(v){return v instanceof Promise?v:new Promise(ok=>ok(v))}
static reject(v){return new Promise((ok,no)=>no(v))}
static all(l){return new Promise((ok,no)=>{const r=[];let n=0,i=0;for(const p of l){const j=i++;n++;Promise.resolve(p).then(v=>{r[j]=v;if(!--n)ok(r)},no)}if(!i)ok(r)})}
static allSettled(l){return Promise.all([...l].map(p=>Promise.resolve(p).then(value=>({status:'fulfilled',value}),reason=>({status:'rejected',reason}))))}
static race(l){return new Promise((ok,no)=>{for(const p of l)Promise.resolve(p).then(ok,no)})}
static any(l){return new Promise((ok,no)=>{const r=[];let n=0,i=0;for(const p of l){const j=i++;n++;Promise.resolve(p).then(ok,e=>{r[j]=e;if(!--n)no(new AggregateError(r,'No Promise in Promise.any was resolved'))})}if(!i)no(new AggregateError(r,'No Promise in Promise.any was resolved'))})}
static withResolvers(){let resolve,reject;const promise=new Promise((a,b)=>{resolve=a;reject=b});return {promise,resolve,reject}}
}";

// ---- global names ----

/// Makes the object of the global variables, if it is not there yet.
pub fn globals(js: &mut Js) -> R<()> {
    if js.vm.global == 0 {
        let p = js.proto(Class::Object)?;
        js.vm.global = js.lazy_obj(Kind::Plain, p, GLOBALS)?;
        js.vm.objs[js.vm.global as usize].flags &= !FIXED;
    }
    Ok(())
}

pub static GLOBALS: &[Spec] = &[
    w("undefined", What::Undef),
    w("NaN", What::Num(f64::NAN)),
    w("Infinity", What::Num(f64::INFINITY)),
    w("globalThis", What::Global),
    c("Object", Class::Object),
    c("Function", Class::Function),
    c("Array", Class::Array),
    c("String", Class::String),
    c("Number", Class::Number),
    c("Boolean", Class::Boolean),
    c("Symbol", Class::Symbol),
    c("BigInt", Class::BigInt),
    c("Date", Class::Date),
    c("RegExp", Class::RegExp),
    c("Map", Class::Map),
    c("Set", Class::Set),
    c("WeakMap", Class::WeakMap),
    c("WeakSet", Class::WeakSet),
    c("Error", Class::Error),
    c("TypeError", Class::TypeError),
    c("RangeError", Class::RangeError),
    c("ReferenceError", Class::ReferenceError),
    c("SyntaxError", Class::SyntaxError),
    c("EvalError", Class::EvalError),
    c("URIError", Class::URIError),
    c("InternalError", Class::InternalError),
    c("AggregateError", Class::AggregateError),
    js("Promise", PROMISE),
    w("Math", What::Obj(MATH)),
    w("JSON", What::Obj(js_text::JSON)),
    f("parseInt", 2, parse_int),
    f("parseFloat", 1, parse_float),
    f("isNaN", 1, |js, _, a| Ok(Bool(js.to_number(a.at(js, 0))?.is_nan()))),
    f("isFinite", 1, |js, _, a| Ok(Bool(js.to_number(a.at(js, 0))?.is_finite()))),
    f("eval", 1, |js, this, a| match a.at(js, 0) {
        Str(s) => {
            let t = js.string(s);
            crate::scripts::js::eval(js, this, &t)
        }
        v => Ok(v),
    }),
    f("encodeURIComponent", 1, |js, _, a| js_text::encode(js, a, "-_.!~*'()")),
    f("encodeURI", 1, |js, _, a| js_text::encode(js, a, "-_.!~*'();/?:@&=+$,#")),
    f("decodeURIComponent", 1, |js, _, a| js_text::decode(js, a, "")),
    f("decodeURI", 1, |js, _, a| js_text::decode(js, a, ";/?:@&=+$,#")),
    f("escape", 1, js_text::escape),
    f("unescape", 1, js_text::unescape),
    f("__job", 1, |js, _, a| {
        let j = [a.at(js, 0), a.at(js, 1)];
        js.grow(JOB)?;
        js.vm.jobs.push_back(j);
        Ok(Undef)
    }),
    c("ObjectId", Class::ObjectId),
    c("NumberLong", Class::NumberLong),
    c("NumberInt", Class::NumberInt),
    c("NumberDecimal", Class::NumberDecimal),
    c("BinData", Class::BinData),
    c("Timestamp", Class::Timestamp),
    c("MinKey", Class::MinKey),
    c("MaxKey", Class::MaxKey),
    c("DBRef", Class::DbRef),
    c("DBPointer", Class::DbPointer),
    c("Code", Class::Code),
    f("UUID", 1, js_types::uuid),
    f("HexData", 2, js_types::hex_data),
    f("MD5", 1, js_types::md5_data),
    f("hex_md5", 1, js_types::hex_md5),
    f("ISODate", 1, js_types::iso_date),
    f("tojson", 1, js_types::tojson),
    f("tojsonObject", 1, js_types::tojson),
    js("tojsononeline", "function(x){return tojson(x,' ',true)}"),
    js(
        "toJsonForLog",
        "function(x){const up=[];return JSON.stringify(x,function(k,v){if(v===undefined)return {$undefined:true};if(v instanceof Error)return {$error:v.message};if(v instanceof Map)return {$map:[...v]};if(v instanceof Set)return {$set:[...v]};if(this[k] instanceof Date)return {$date:this[k].toISOString().replace('Z','+00:00')};if(typeof v!='object'||v===null)return v;while(up.length&&up.at(-1)!==this)up.pop();if(up.includes(v))return '[recursive]';up.push(v);return v})}",
    ),
    f("print", 0, |_, _, _| Ok(Undef)),
    f("printjson", 1, |_, _, _| Ok(Undef)),
    f("gc", 0, |_, _, _| Ok(Undef)),
    f("sleep", 1, |js, _, a| {
        // on a thread of its own, as other clients would sleep too, and in small steps, so that it can be ended
        crate::base::work::pool()?;
        let ms = js.to_number(a.at(js, 0))?.clamp(0.0, 1e9);
        if ms > 0.0 && crate::base::work::movable() {
            crate::base::work::stop(crate::base::err::OFFLOAD); // never on a network thread, whose other clients would wait too
            crate::base::work::check()?;
        }
        let end = std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
        while std::time::Instant::now() < end {
            std::thread::sleep((end - std::time::Instant::now()).min(std::time::Duration::from_millis(5)));
            crate::base::work::look()?;
        }
        Ok(Undef)
    }),
    f("version", 0, |js, _, _| js.str("9.0.9")),
    js("buildInfo", "function buildInfo(){return {}}"),
    f("getJSHeapLimitMB", 0, |_, _, _| Ok(Num((MAX_HEAP >> 20) as f64))),
    f("bsonWoCompare", 2, |js, _, a| js_types::compare(js, a, false)),
    f("bsonUnorderedFieldsCompare", 2, |js, _, a| js_types::compare(js, a, true)),
    f("bsonBinaryEqual", 2, js_types::binary_equal),
    js("bsonObjToArray", "function bsonObjToArray(o){return Object.values(o)}"),
    f("bsonToBase64", 1, js_types::to_base64),
    js("bsonGetImmutable", "function bsonGetImmutable(o){return Object.freeze(o)}"),
    js("isString", "function(x){return typeof x=='string'}"),
    js("isNumber", "function(x){return typeof x=='number'}"),
    js("isObject", "function(x){return typeof x=='object'}"),
    js("_processMsg", "function _processMsg(m){if(typeof m=='function')m=m();return typeof m=='object'?tojson(m):m}"),
    js("doassert", "function doassert(m){throw Error(_processMsg(m))}"),
    js("formatErrorMsg", "function formatErrorMsg(m,a={},f=tojson){for(const [k,v] of Object.entries(a))m=m.replaceAll('{'+k+'}',f(v));return m}"),
    js("_buildAssertionMessage", "function _buildAssertionMessage(m,p){return (p||'')+(p&&m?' : ':'')+(m?_processMsg(m):'')}"),
    js("_doassert", "function _doassert(m,p,a){doassert(_buildAssertionMessage(m,formatErrorMsg(p,a,tojson)))}"),
    js("friendlyEqual", "function friendlyEqual(a,b){if(a==b)return true;const t=x=>tojson(x,false,true),c=s=>s.replace(/NumberInt\\((-?\\d+)\\)/g,'$1');a=t(a);b=t(b);return a==b||c(a)==c(b)}"),
    js("_isEq", "function _isEq(a,b){return a==b||a!=null&&b!=null&&friendlyEqual(a,b)}"),
    js(
        "assert",
        "(()=>{function assert(v,m,a){if(!v)_doassert(m,'assert failed',a)}
const add=(n,f)=>Object.defineProperty(assert,n,{value:f});
add('eq',(a,b,m,t)=>{if(!_isEq(a,b))_doassert(m,`[{a}] and [{b}] are not equal`,{a,b})});
add('neq',(a,b,m,t)=>{if(_isEq(a,b))_doassert(m,`[{a}] and [{b}] are equal`,{a,b})});
for(const [n,w,f] of [['lt','<',(a,b)=>a<b],['lte','<=',(a,b)=>a<=b],['gt','>',(a,b)=>a>b],['gte','>=',(a,b)=>a>=b]])add(n,(a,b,m)=>{if(!f(a,b))_doassert(m,`[{a}] is not ${n=='lt'?'less than':n=='lte'?'less than or eq':n=='gt'?'greater than':'greater than or eq'} [{b}]`,{a,b})});
add('contains',(x,l,m)=>{if(!l.some(y=>_isEq(x,y)))_doassert(m,`[{x}] was not in [{l}]`,{x,l})});
add('isnull',(x,m)=>{if(x!=null)_doassert(m,'supposed to be null but was {x}',{x})});
add('throws',(f,p,m)=>{let e;try{f.apply(null,p)}catch(x){e=x}if(!e)_doassert(m,'did not throw exception',{});return e});
add('doesNotThrow',(f,p,m)=>{try{return f.apply(null,p)}catch(e){_doassert(m,'threw unexpected exception: {e}',{e:''+e})}});
return assert})()",
    ),
    js("assertThrowsHelper", "function assertThrowsHelper(f,p){try{f.apply(null,p||[])}catch(e){return e}_doassert('did not throw exception')}"),
];

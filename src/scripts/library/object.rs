//! Object and Function for scripts.
use crate::scripts::library::array::items;
use crate::scripts::library::{Class, Spec, c, document, f, func, getter, js};
use crate::scripts::vm::name::{Key, TO_STRING_TAG, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{ACC, Args, CF, DATA, EN, FIXED, FROZEN, Id, KEEP, Kind, Part, W};
use crate::scripts::vm::{Js, R};

pub(super) static OBJECT_PROTO: &[Spec] = &[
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
    f("bsonsize", 1, document::bson_size),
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
                return Ok(format!("[object {}]", js.string(s)?));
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
pub(super) fn object(js: &mut Js, a: &Args, i: usize, whose: &str) -> R<Id> {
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
                    Some(v) => js.strict_eq(v, p.val)?,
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
pub(super) fn entries(js: &mut Js, v: Val, part: Part) -> R<Val> {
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
pub(super) static OBJECT_STATICS: &[Spec] = &[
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
        Ok(Bool(same_value(js, x, y)?))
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
    f("bsonsize", 1, document::bson_size),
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
fn same_value(js: &mut Js, x: Val, y: Val) -> R<bool> {
    match (x, y) {
        (Num(a), Num(b)) => Ok(a.to_bits() == b.to_bits() || a.is_nan() && b.is_nan()),
        _ => js.strict_eq(x, y),
    }
}
pub(super) static FUNCTION_PROTO: &[Spec] = &[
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

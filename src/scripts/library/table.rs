//! Map, Set and their weak relatives for scripts.
use crate::scripts::library::{Class, Spec, What, c, def, f, func, getter, js, w};
use crate::scripts::vm::name::Key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, Kind, MapKey, Part, Table};
use crate::scripts::vm::{Js, R};

fn map_key(js: &mut Js, v: Val) -> R<MapKey> {
    Ok(match v {
        Str(s) => MapKey::S(js.copy_of(s)?),
        Num(d) if d.is_nan() => MapKey::N(f64::NAN.to_bits()),
        Num(d) => MapKey::N((d + 0.0).to_bits()),
        Big(b) => MapKey::B(js.big(b)),
        Bool(b) => MapKey::O(1, b as u32),
        Obj(o) => MapKey::O(2, o),
        Sym(k) => MapKey::O(3, k.0),
        Null => MapKey::O(4, 0),
        _ => MapKey::O(5, 0),
    })
}
pub(super) fn new_table(js: &mut Js, this: Val, a: &Args, c: Class) -> R<Val> {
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
    let mk = map_key(js, k)?;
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
    let k = map_key(js, a.at(js, 0))?;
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
    let k = map_key(js, a.at(js, 0))?;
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
pub(super) static MAP_PROTO: &[Spec] = &[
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
pub(super) const GROUP_MAP: &str = "function groupBy(items,fn){const r=new Map;let i=0;for(const x of items){const k=fn(x,i++);if(r.has(k))r.get(k).push(x);else r.set(k,[x])}return r}";
pub(super) static SET_PROTO: &[Spec] = &[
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
pub(super) static WEAK_MAP_PROTO: &[Spec] = &[
    f("get", 1, |js, this, a| Ok(table_get(js, this, a, "get")?.unwrap_or(Undef))),
    f("set", 2, |js, this, a| table_set(js, this, a.at(js, 0), a.at(js, 1), Class::WeakMap)),
    f("has", 1, |js, this, a| Ok(Bool(table_get(js, this, a, "has")?.is_some()))),
    f("delete", 1, table_delete),
    w("@@toStringTag", What::Str("WeakMap")),
];
pub(super) static WEAK_SET_PROTO: &[Spec] = &[
    f("add", 1, |js, this, a| table_set(js, this, a.at(js, 0), a.at(js, 0), Class::WeakSet)),
    f("has", 1, |js, this, a| Ok(Bool(table_get(js, this, a, "has")?.is_some()))),
    f("delete", 1, table_delete),
    w("@@toStringTag", What::Str("WeakSet")),
];

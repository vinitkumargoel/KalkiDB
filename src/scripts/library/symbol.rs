//! Symbols for scripts.
use crate::scripts::library::{Spec, What, f, getter, unbox, w};
use crate::scripts::vm::value::Val::*;

pub(super) static SYMBOL_PROTO: &[Spec] = &[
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
pub(super) static SYMBOL_STATICS: &[Spec] = &[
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

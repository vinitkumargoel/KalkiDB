//! `tojson`: values as the shell of MongoDB shows them.
use crate::scripts::library::Class;
use crate::scripts::library::array::items;
use crate::scripts::library::buffer::Buf;
use crate::scripts::library::json::quote;
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::name::key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, Id, Kind};
use crate::scripts::vm::{Js, R, Stop};

struct Look {
    indent: String,
    /// Nothing said, on one line, or not.
    nolint: Option<bool>,
    sort: bool,
}
pub fn tojson(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    to_text(js, a, false)
}
/// Array.tojson: it never puts a short array on one line.
pub fn array_tojson(js: &mut Js, a: &Args) -> R<Val> {
    to_text(js, a, true)
}
fn to_text(js: &mut Js, a: &Args, array: bool) -> R<Val> {
    let i = a.at(js, 1);
    let indent = if js.truthy(i) { js.display(i)? } else { String::new() };
    let n = a.at(js, 2);
    let nolint = if matches!(n, Undef | Null) { None } else { Some(js.truthy(n)) };
    let depth = if a.at(js, 3) == Undef { 0.0 } else { js.to_int(a.at(js, 3))? };
    let look = Look { indent, nolint, sort: js.truthy(a.at(js, 4)) };
    let mut o = Buf::default();
    let depth = depth.clamp(0.0, 1000.0) as usize;
    match a.at(js, 0) {
        Obj(id) if array => inner(js, id, &look, depth, &mut o)?,
        v => write(js, v, &look, depth, &mut o)?,
    }
    js.text(o.done()).map(Str)
}
fn write(js: &mut Js, v: Val, look: &Look, depth: usize, o: &mut Buf) -> R<()> {
    js.work(4)?;
    js.deeper()?;
    o.check(js)?;
    let Obj(id) = v else {
        match v {
            Str(s) => {
                js.reads(s)?;
                quote(js.flat(s), o)
            }
            Sym(_) => return js.throw(Class::Error, "tojson can't handle type symbol"),
            Big(_) => return js.throw(Class::Error, "tojson can't handle type bigint"),
            v => o.str(&js.display(v)?),
        }
        return Ok(());
    };
    let own = js.get(v, key::TOJSON)?;
    if js.callable(v) && !(js.callable(own) && matches!(js.o(id).kind, Kind::Native(_, Some(Class::MinKey | Class::MaxKey)))) {
        o.str(&js.fn_text(id));
        return Ok(());
    }
    let mut b = Buf::default();
    if js.callable(own) && !matches!(own, Obj(f) if matches!(&js.o(f).kind, Kind::Native(s, _) if s.name == "tojson" && s.argc == 1)) {
        let i = js.str(&look.indent)?;
        let r = js.call(own, v, &[i, look.nolint.map_or(Undef, Bool), Num(depth as f64), Bool(look.sort)])?;
        let s = js.to_string(r)?;
        b.text(js.flat(s));
    } else {
        inner(js, id, look, depth, &mut b)?;
    }
    let t = b.done();
    if look.nolint != Some(false) && t.len() < 80 && look.indent.is_empty() {
        // short enough for one line
        let mut from = 0;
        for i in 0..t.len() {
            if matches!(t.at(i), 9 | 10 | 13) {
                o.part(&t, from, i);
                if i == 0 || !matches!(t.at(i - 1), 9 | 10 | 13) {
                    o.ascii(b" ");
                }
                from = i + 1;
            }
        }
        o.part(&t, from, t.len());
    } else {
        o.text(&t);
    }
    Ok(())
}
/// Writes what is not written as a list of its parts: maps, sets, errors, and objects whose class knows how to do it.
fn special(js: &mut Js, id: Id, look: &Look, depth: usize, o: &mut Buf) -> R<bool> {
    let v = Obj(id);
    match &js.o(id).kind {
        Kind::Map(t) | Kind::Set(t) => {
            let map = matches!(js.o(id).kind, Kind::Map(_));
            let e: Vec<_> = t.list.iter().filter(|e| e.0 != Hole).copied().collect();
            let items = e.into_iter().map(|(k, v)| if map { js.array(vec![k, v]) } else { Ok(v) }).collect::<R<Vec<_>>>()?;
            o.ascii(if map { b"new Map(" } else { b"new Set(" });
            let a = js.array(items)?;
            let Obj(a) = a else { unreachable!() };
            inner(js, a, look, depth, o)?;
            o.ascii(b")");
            return Ok(true);
        }
        Kind::Array(_) => return Ok(false),
        Kind::Error(_) => {
            let (n, m) = (js.get(v, key::NAME)?, js.get(v, key::MESSAGE)?);
            o.str(&format!("new {}(", js.display(n)?));
            let m = js.to_string(m)?;
            quote(js.flat(m), o);
            o.ascii(b")");
            return Ok(true);
        }
        _ => {}
    }
    // a class may know how to write its objects
    let c = js.get(v, key::CONSTRUCTOR)?;
    if let Obj(_) = c {
        let f = js.get(c, key::TOJSON)?;
        if js.callable(f) && matches!(f, Obj(f) if matches!(js.o(f).kind, Kind::Func(_))) {
            let i = js.str(&look.indent)?;
            let r = js.call(f, c, &[v, i, look.nolint.map_or(Undef, Bool), Num(depth as f64), Bool(look.sort)])?;
            let s = js.to_string(r)?;
            o.text(js.flat(s));
            return Ok(true);
        }
    }
    let s = js.get(v, key::TO_STRING)?;
    if !js.callable(s) {
        o.ascii(b"[Object]");
        return Ok(true);
    }
    Ok(false)
}
/// Writes an object or an array, whose own `tojson` has no say any more.
fn inner(js: &mut Js, id: Id, look: &Look, depth: usize, o: &mut Buf) -> R<()> {
    let v = Obj(id);
    if special(js, id, look, depth, o)? {
        return Ok(());
    }
    let list = if let Kind::Array(_) = js.o(id).kind { Some(items(js, id)?) } else { None };
    if depth > 100 {
        o.ascii(if list.is_some() { b"[Array]" } else { b"[Object]" });
        return Ok(());
    }
    let one_line = look.nolint == Some(true);
    let indent = if one_line {
        String::new()
    } else if look.indent.is_empty() {
        "\t".into()
    } else {
        look.indent.clone()
    };
    js.vm.fits((depth + 2) * indent.len())?;
    let pad = indent.repeat(depth);
    let below = Look { indent: indent.clone(), nolint: look.nolint, sort: look.sort };
    let gap: &[u8] = if one_line { b" " } else { b"\n" };
    let (open, close): (&[u8], &[u8]) = if list.is_some() { (b"[", b"]") } else { (b"{", b"}") };
    o.ascii(open);
    // the methods that write one part may take this object, or the items after it, out of what holds them
    js.vm.temp.push(v);
    js.vm.temp.extend(list.iter().flatten());
    let mark = js.vm.temp.len();
    let mut any = false;
    let mut add = |js: &mut Js, k: Option<Text>, x: Val| {
        o.ascii(if any { b"," } else { b"" });
        any = true;
        o.ascii(gap);
        o.str(&pad);
        o.str(&indent);
        if let Some(k) = k {
            o.ascii(b"\"");
            o.text(&k);
            o.ascii(b"\" : ");
        }
        let held = o.bytes() + pad.len() + 2 * indent.len();
        js.holding(held, |js| write(js, x, &below, depth + 1, o))?;
        js.vm.temp.truncate(mark);
        Ok::<(), Stop>(())
    };
    match list {
        Some(l) => l.into_iter().try_for_each(|x| add(js, None, x))?,
        None => {
            let mut keys = js.all_keys(v)?;
            if look.sort {
                keys.sort_by_key(|k| js.key_str(*k));
            }
            for k in keys {
                let x = js.get(v, k)?;
                if !matches!(x, Undef | Null) {
                    add(js, Some(js.name_of(k)), x)?;
                }
            }
        }
    }
    if any {
        o.ascii(gap);
        o.str(&pad);
    } else {
        o.ascii(b" ");
    }
    o.ascii(close);
    Ok(())
}

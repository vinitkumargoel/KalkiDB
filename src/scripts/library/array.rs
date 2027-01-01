//! Arrays for scripts.
use crate::scripts::library::{Class, Spec, buffer, c, f, func, js, tojson};
use crate::scripts::parse::tree::Text;
use crate::scripts::vm::name::{ITERATOR, Key, key};
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, FIXED, FROZEN, Id, Kind, Part};
use crate::scripts::vm::{Js, MAX_HEAP, R};

pub(super) fn len_of(js: &mut Js, o: Id) -> R<usize> {
    if let Kind::Array(a) = &js.o(o).kind {
        return Ok(a.len());
    }
    let v = js.get(Obj(o), key::LENGTH)?;
    Ok(js.to_int(v)?.clamp(0.0, 9007199254740991.0) as usize)
}
/// An item, or nothing where the array has a gap.
#[inline]
pub(super) fn item(js: &mut Js, o: Id, i: usize) -> R<Option<Val>> {
    if let Kind::Array(a) = &js.o(o).kind {
        return Ok(a.get(i).copied().filter(|v| *v != Hole));
    }
    if i >= 1 << 30 {
        return Ok(None);
    }
    let k = Key::index(i as u32);
    if js.has(o, k)? { js.get(Obj(o), k).map(Some) } else { Ok(None) }
}
/// The same items in an object of the class a static method was called on.
pub(super) fn as_made_by(js: &mut Js, this: Val, list: Val) -> R<Val> {
    let Obj(l) = list else { return Ok(list) };
    if !matches!(this, Obj(f) if matches!(js.o(f).kind, Kind::Func(_))) {
        return Ok(list);
    }
    let v = items(js, l)?;
    let r = js.construct(this, &[], this)?;
    for (i, x) in v.iter().enumerate() {
        js.set(r, Key::index(i as u32), *x, true)?;
    }
    js.set(r, key::LENGTH, Num(v.len() as f64), true)?;
    Ok(r)
}
/// All items, with undefined in the gaps.
pub fn items(js: &mut Js, o: Id) -> R<Vec<Val>> {
    if let Kind::Array(a) = &js.o(o).kind {
        let v = a.iter().map(|v| if *v == Hole { Undef } else { *v }).collect::<Vec<_>>();
        js.work(v.len() / 8)?;
        return Ok(v);
    }
    let n = len_of(js, o)?;
    if n * size_of::<Val>() > MAX_HEAP {
        return Err(js.full());
    }
    js.work(n)?;
    (0..n).map(|i| Ok(item(js, o, i)?.unwrap_or(Undef))).collect()
}
/// A place counted from the start, or from the end when negative.
pub(super) fn rel(js: &mut Js, v: Val, n: usize, other: usize) -> R<usize> {
    if v == Undef {
        return Ok(other);
    }
    let d = js.to_int(v)?;
    Ok(if d < 0.0 { (n as f64 + d).max(0.0) } else { d.min(n as f64) } as usize)
}
/// Changes the list of an array, or of something like one, by code that runs no scripts.
pub(super) fn edit(js: &mut Js, this: Val, f: impl FnOnce(&mut Vec<Val>) -> Val) -> R<Val> {
    let o = js.to_object(this)?;
    if js.o(o).flags & FIXED != 0 {
        return js.type_error(if js.o(o).flags & FROZEN != 0 { "can't define array index property past the end of an array with non-writable length" } else { "can't change an array that is not extensible" });
    }
    if let Kind::Array(a) = &mut js.o_mut(o).kind {
        let mut v = std::mem::take(a);
        let cap = v.capacity();
        let r = f(&mut v);
        let grown = v.capacity().saturating_sub(cap);
        js.o_mut(o).kind = Kind::Array(v);
        js.grow(grown * size_of::<Val>())?;
        return Ok(r);
    }
    let mut v = items(js, o)?;
    let old = v.len();
    let r = f(&mut v);
    for (i, x) in v.iter().enumerate() {
        js.set(Obj(o), Key::index(i as u32), *x, true)?;
    }
    for i in v.len()..old {
        js.delete(o, Key::index(i as u32))?;
    }
    js.set(Obj(o), key::LENGTH, Num(v.len() as f64), true)?;
    Ok(r)
}
/// Calls the function given as the first argument for every item. `each` gets the item, its place and the answer, and
/// ends the walk by giving the result.
pub(super) fn walk(js: &mut Js, this: Val, a: &Args, whose: &str, gaps: bool, back: bool, mut each: impl FnMut(&mut Js, Val, usize, Val) -> R<Option<Val>>) -> R<Option<Val>> {
    let o = js.to_object(this)?;
    let n = len_of(js, o)?;
    let f = func(js, a, 0, whose)?;
    let mark = js.vm.temp.len();
    for i in 0..n {
        let i = if back { n - 1 - i } else { i };
        js.work(1)?;
        let v = match item(js, o, i)? {
            Some(v) => v,
            None if gaps => Undef,
            None => continue,
        };
        // the function may take the item out of the list: it has to outlive the call all the same
        js.vm.temp.push(v);
        let r = js.call(f, a.at(js, 1), &[v, Num(i as f64), Obj(o)]).inspect_err(|_| js.vm.temp.truncate(mark))?;
        if let Some(r) = each(js, v, i, r)? {
            return Ok(Some(r));
        }
        js.vm.temp.truncate(mark);
    }
    Ok(None)
}
pub(super) fn reduce(js: &mut Js, this: Val, a: &Args, back: bool) -> R<Val> {
    let o = js.to_object(this)?;
    let n = len_of(js, o)?;
    let f = func(js, a, 0, if back { "Array.prototype.reduceRight" } else { "Array.prototype.reduce" })?;
    let mut so_far = (a.1 > 1).then(|| a.at(js, 1));
    let mark = js.vm.temp.len();
    for i in 0..n {
        let i = if back { n - 1 - i } else { i };
        js.work(1)?;
        let Some(v) = item(js, o, i)? else { continue };
        so_far = Some(match so_far {
            None => v,
            Some(x) => js.call(f, Undef, &[x, v, Num(i as f64), Obj(o)])?,
        });
        js.vm.temp.truncate(mark);
        js.vm.temp.extend(so_far);
    }
    match so_far {
        Some(v) => Ok(v),
        None => js.type_error("reduce of empty array with no initial value"),
    }
}
/// Sorts by a function of the script, or as text. Merges, so equal items keep their order.
pub(super) fn sorted(js: &mut Js, mut v: Vec<Val>, f: Val, msg: &str) -> R<Vec<Val>> {
    if f != Undef && !js.callable(f) {
        return js.type_error(msg);
    }
    js.work(v.len() * 2)?;
    v.retain(|x| *x != Undef);
    // a compare function or a toString may take items out of the list they came from: they have to stay
    js.vm.temp.extend_from_slice(&v);
    if f == Undef {
        let mut t = vec![];
        for x in &v {
            let s = js.to_string(*x)?;
            js.vm.temp.push(Str(s));
            js.reads(s)?;
            js.flat(s);
            t.push((s, *x));
        }
        v = merge(js, t, |js, a, b| Ok(js.cmp_text(a.0, b.0)?.is_le()))?.into_iter().map(|x| x.1).collect();
    } else {
        let mark = js.vm.temp.len();
        v = merge(js, v, |js, a, b| {
            let r = js.call(f, Undef, &[a, b])?;
            let d = js.to_number(r)?;
            js.vm.temp.truncate(mark);
            Ok(!(d > 0.0))
        })?;
    }
    Ok(v)
}
/// The standard library's sort can't end early, which a comparison may have to.
fn merge<T: Copy>(js: &mut Js, v: Vec<T>, mut stays: impl FnMut(&mut Js, T, T) -> R<bool>) -> R<Vec<T>> {
    let total = v.len();
    let (mut from, mut to) = (v.clone(), v);
    let mut width = 1;
    while width < total {
        for start in (0..total).step_by(width * 2) {
            let (mid, end) = ((start + width).min(total), (start + 2 * width).min(total));
            let (mut i, mut j) = (start, mid);
            for x in &mut to[start..end] {
                let left = if i < mid && j < end {
                    js.work(1)?;
                    stays(js, from[i], from[j])?
                } else {
                    i < mid
                };
                let at = if left { &mut i } else { &mut j };
                *x = from[*at];
                *at += 1;
            }
        }
        std::mem::swap(&mut from, &mut to);
        width *= 2;
    }
    Ok(from)
}
pub(super) fn sort(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    let o = js.to_object(this)?;
    let all = items(js, o)?;
    let gaps = if let Kind::Array(x) = &js.o(o).kind { x.iter().filter(|v| **v == Hole).count() } else { 0 };
    let n = all.len();
    let undef = all.iter().filter(|v| **v == Undef).count() - gaps;
    let mut v = sorted(js, all, a.at(js, 0), "invalid Array.prototype.sort argument")?;
    v.resize(v.len() + undef, Undef);
    v.resize(n, Hole);
    edit(js, this, |x| {
        *x = v;
        Undef
    })?;
    Ok(Obj(o))
}
pub(super) fn flatten(js: &mut Js, o: Id, depth: f64, to: Id, level: u32) -> R<()> {
    js.deeper()?;
    if level > 500 {
        return js.throw(Class::InternalError, "too much recursion");
    }
    for i in 0..len_of(js, o)? {
        js.work(1)?;
        match item(js, o, i)? {
            Some(Obj(x)) if depth >= 1.0 && js.is_array(Obj(x)) => flatten(js, x, depth - 1.0, to, level + 1)?,
            Some(v) => js.append(to, v)?,
            None => {}
        }
    }
    Ok(())
}
pub fn array_values(js: &mut Js) -> R<Val> {
    let p = js.proto(Class::Array)?;
    let v = js.own(p, ITERATOR)?;
    Ok(v.map_or(Undef, |p| p.val))
}
pub(super) fn iterate(js: &mut Js, this: Val, part: Part) -> R<Val> {
    let o = js.to_object(this)?;
    js.new_iter(Obj(o), part).map(Obj)
}
pub(super) fn index_of(js: &mut Js, this: Val, a: &Args, nan: bool) -> R<Option<usize>> {
    let o = js.to_object(this)?;
    let n = len_of(js, o)?;
    let from = rel(js, a.at(js, 1), n, 0)?;
    let x = a.at(js, 0);
    for i in from..n {
        if i & 15 == 0 {
            js.work(4)?;
        }
        match item(js, o, i)? {
            Some(v) => {
                js.vm.fits(0)?; // strings in pieces are put together to compare them
                if js.strict_eq(v, x)? || nan && matches!((v, x), (Num(p), Num(q)) if p.is_nan() && q.is_nan()) {
                    return Ok(Some(i));
                }
            }
            None if nan && x == Undef => return Ok(Some(i)),
            None => {}
        }
    }
    Ok(None)
}
pub(super) fn found(i: Option<usize>) -> Val {
    Num(i.map_or(-1.0, |i| i as f64))
}
pub fn join(js: &mut Js, this: Val, sep: Val) -> R<Val> {
    let o = js.to_object(this)?;
    let sep = if sep == Undef {
        Text::new(",")
    } else {
        let s = js.to_string(sep)?;
        js.copy_of(s)?
    };
    // an array that holds itself shows as nothing there
    if js.vm.joining.contains(&o) {
        return js.str("");
    }
    if js.vm.joining.len() > 500 {
        return js.throw(Class::InternalError, "too much recursion");
    }
    js.vm.joining.push(o);
    let r = join_items(js, o, &sep);
    js.vm.joining.pop();
    r
}
pub(super) fn join_items(js: &mut Js, o: Id, sep: &Text) -> R<Val> {
    let mut b = buffer::Buf::default();
    let mark = js.vm.temp.len();
    for i in 0..len_of(js, o)? {
        js.work(1)?;
        if i > 0 {
            b.text(sep);
        }
        if let Some(v) = item(js, o, i)?
            && !matches!(v, Undef | Null)
        {
            let s = js.holding(b.bytes(), |js| js.to_string(v))?;
            js.reads(s)?;
            b.text(js.flat(s));
        }
        b.check(js)?;
        js.vm.temp.truncate(mark);
    }
    let t = b.done();
    Ok(Str(js.text(t)?))
}
pub(super) fn copy_of(js: &mut Js, this: Val) -> R<Vec<Val>> {
    let o = js.to_object(this)?;
    items(js, o)
}
pub(super) static ARRAY_PROTO: &[Spec] = &[
    c("constructor", Class::Array),
    f("push", 1, |js, this, a| {
        if let Obj(o) = this
            && js.o(o).flags & FIXED == 0
            && matches!(js.o(o).kind, Kind::Array(_))
        {
            for i in 0..a.1 {
                js.append(o, a.at(js, i))?;
            }
            return Ok(Num(len_of(js, o)? as f64));
        }
        let v = a.from(js, 0);
        edit(js, this, |x| {
            x.extend(v);
            Num(x.len() as f64)
        })
    }),
    f("pop", 0, |js, this, _| edit(js, this, |x| x.pop().filter(|v| *v != Hole).unwrap_or(Undef))),
    f("shift", 0, |js, this, _| {
        if let Obj(o) = this
            && let Kind::Array(a) = &js.o(o).kind
        {
            let n = a.len() / 32;
            js.work(n)?;
        }
        edit(js, this, |x| if x.is_empty() { Undef } else { Some(x.remove(0)).filter(|v| *v != Hole).unwrap_or(Undef) })
    }),
    f("unshift", 1, |js, this, a| {
        let v = a.from(js, 0);
        js.work(4)?;
        edit(js, this, |x| {
            x.splice(0..0, v);
            Num(x.len() as f64)
        })
    }),
    f("splice", 2, |js, this, a| {
        let o = js.to_object(this)?;
        let n = len_of(js, o)?;
        let from = rel(js, a.at(js, 0), n, 0)?;
        let count = match a.1 {
            0 => 0,
            1 => n - from,
            _ => js.to_int(a.at(js, 1))?.clamp(0.0, (n - from) as f64) as usize,
        };
        let new = a.from(js, 2);
        js.work(n / 32)?;
        let mut out = vec![];
        edit(js, this, |x| {
            out = x.splice(from.min(x.len())..(from + count).min(x.len()), new).collect();
            Undef
        })?;
        js.array(out)
    }),
    f("slice", 2, |js, this, a| {
        let o = js.to_object(this)?;
        let n = len_of(js, o)?;
        let (from, to) = (rel(js, a.at(js, 0), n, 0)?, rel(js, a.at(js, 1), n, n)?);
        let v = if let Kind::Array(x) = &js.o(o).kind {
            x[from.min(x.len())..to.max(from).min(x.len())].to_vec()
        } else {
            let all = items(js, o)?;
            // its length may have changed since it was read above
            all[from.min(all.len())..to.max(from).min(all.len())].to_vec()
        };
        js.work(v.len() / 8)?;
        js.array(v)
    }),
    f("concat", 1, |js, this, a| {
        let r = js.array(vec![])?;
        let Obj(to) = r else { unreachable!() };
        let mut all = vec![Obj(js.to_object(this)?)];
        all.extend(a.from(js, 0));
        for v in all {
            if let Obj(o) = v
                && let Kind::Array(x) = &js.o(o).kind
            {
                let x = x.clone();
                js.grow(x.len() * size_of::<Val>())?;
                js.work(x.len() / 8)?;
                let Kind::Array(t) = &mut js.o_mut(to).kind else { unreachable!() };
                t.extend(x);
            } else {
                js.append(to, v)?;
            }
        }
        Ok(r)
    }),
    f("join", 1, |js, this, a| join(js, this, a.at(js, 0))),
    f("toString", 0, |js, this, _| join(js, this, Undef)),
    f("toLocaleString", 0, |js, this, _| {
        let o = js.to_object(this)?;
        let mut v = items(js, o)?;
        // a method may take the items that wait for their turn out of the list
        js.vm.temp.extend_from_slice(&v);
        for x in &mut v {
            if !matches!(x, Undef | Null) {
                let k = js.key_from("toLocaleString");
                let f = js.get(*x, k)?;
                *x = js.call(f, *x, &[])?;
                js.vm.temp.push(*x);
            }
        }
        let v = js.array(v)?;
        join(js, v, Undef)
    }),
    f("reverse", 0, |js, this, _| {
        let o = js.to_object(this)?;
        let n = len_of(js, o)?;
        js.work(n / 8)?;
        edit(js, this, |x| {
            x.reverse();
            Undef
        })?;
        Ok(this)
    }),
    f("sort", 1, sort),
    f("indexOf", 1, |js, this, a| index_of(js, this, a, false).map(found)),
    f("includes", 1, |js, this, a| Ok(Bool(index_of(js, this, a, true)?.is_some()))),
    f("lastIndexOf", 1, |js, this, a| {
        let o = js.to_object(this)?;
        let n = len_of(js, o)?;
        let mut to = n;
        if a.1 > 1 {
            let d = js.to_int(a.at(js, 1))?;
            to = if d < 0.0 { (n as f64 + d + 1.0).max(0.0) as usize } else { (d as usize).saturating_add(1).min(n) };
        }
        for i in (0..to).rev() {
            js.work(1)?;
            if let Some(v) = item(js, o, i)?
                && js.strict_eq(v, a.at(js, 0))?
            {
                return Ok(Num(i as f64));
            }
        }
        Ok(Num(-1.0))
    }),
    f("forEach", 1, |js, this, a| walk(js, this, a, "Array.prototype.forEach", false, false, |_, _, _, _| Ok(None)).map(|_| Undef)),
    f("map", 1, |js, this, a| {
        let o = js.to_object(this)?;
        let n = len_of(js, o)?;
        func(js, a, 0, "Array.prototype.map")?;
        let r = js.array(vec![])?;
        let Obj(to) = r else { unreachable!() };
        js.set_length(to, Num(n as f64))?;
        walk(js, this, a, "Array.prototype.map", false, false, |js, _, i, v| {
            if let Kind::Array(x) = &mut js.o_mut(to).kind {
                x[i] = v;
            }
            Ok(None)
        })?;
        Ok(r)
    }),
    f("filter", 1, |js, this, a| {
        let r = js.array(vec![])?;
        let Obj(to) = r else { unreachable!() };
        walk(js, this, a, "Array.prototype.filter", false, false, |js, x, _, v| {
            if js.truthy(v) {
                js.append(to, x)?;
            }
            Ok(None)
        })?;
        Ok(r)
    }),
    f("some", 1, |js, this, a| Ok(walk(js, this, a, "Array.prototype.some", false, false, |js, _, _, v| Ok(js.truthy(v).then_some(Bool(true))))?.unwrap_or(Bool(false)))),
    f("every", 1, |js, this, a| Ok(walk(js, this, a, "Array.prototype.every", false, false, |js, _, _, v| Ok((!js.truthy(v)).then_some(Bool(false))))?.unwrap_or(Bool(true)))),
    f("find", 1, |js, this, a| Ok(walk(js, this, a, "Array.prototype.find", true, false, |js, x, _, v| Ok(js.truthy(v).then_some(x)))?.unwrap_or(Undef))),
    f("findIndex", 1, |js, this, a| Ok(walk(js, this, a, "Array.prototype.findIndex", true, false, |js, _, i, v| Ok(js.truthy(v).then_some(Num(i as f64))))?.unwrap_or(Num(-1.0)))),
    f("findLast", 1, |js, this, a| Ok(walk(js, this, a, "Array.prototype.findLast", true, true, |js, x, _, v| Ok(js.truthy(v).then_some(x)))?.unwrap_or(Undef))),
    f("findLastIndex", 1, |js, this, a| Ok(walk(js, this, a, "Array.prototype.findLastIndex", true, true, |js, _, i, v| Ok(js.truthy(v).then_some(Num(i as f64))))?.unwrap_or(Num(-1.0)))),
    f("reduce", 1, |js, this, a| reduce(js, this, a, false)),
    f("reduceRight", 1, |js, this, a| reduce(js, this, a, true)),
    f("flat", 0, |js, this, a| {
        let d = if a.at(js, 0) == Undef { 1.0 } else { js.to_int(a.at(js, 0))? };
        let r = js.array(vec![])?;
        let (Obj(to), o) = (r, js.to_object(this)?) else { unreachable!() };
        flatten(js, o, d, to, 0)?;
        Ok(r)
    }),
    f("flatMap", 1, |js, this, a| {
        let r = js.array(vec![])?;
        let Obj(to) = r else { unreachable!() };
        walk(js, this, a, "Array.prototype.flatMap", false, false, |js, _, _, v| {
            match v {
                Obj(o) if js.is_array(v) => flatten(js, o, 0.0, to, 0)?,
                _ => js.append(to, v)?,
            }
            Ok(None)
        })?;
        Ok(r)
    }),
    f("fill", 1, |js, this, a| {
        let o = js.to_object(this)?;
        let n = len_of(js, o)?;
        let (from, to) = (rel(js, a.at(js, 1), n, 0)?, rel(js, a.at(js, 2), n, n)?);
        js.work(n / 16)?;
        let v = a.at(js, 0);
        edit(js, this, |x| {
            // reading the arguments may have made the list shorter
            let to = to.min(x.len());
            if from < to {
                x[from..to].fill(v);
            }
            Undef
        })?;
        Ok(this)
    }),
    f("copyWithin", 2, |js, this, a| {
        let o = js.to_object(this)?;
        let n = len_of(js, o)?;
        let to = rel(js, a.at(js, 0), n, 0)?;
        let (from, end) = (rel(js, a.at(js, 1), n, 0)?, rel(js, a.at(js, 2), n, n)?);
        js.work(n / 16)?;
        edit(js, this, |x| {
            // reading the arguments may have made the list shorter
            let len = end.min(x.len()).saturating_sub(from).min(x.len().saturating_sub(to));
            if len > 0 {
                x.copy_within(from..from + len, to);
            }
            Undef
        })?;
        Ok(this)
    }),
    f("at", 1, |js, this, a| {
        let o = js.to_object(this)?;
        let (n, i) = (len_of(js, o)? as f64, js.to_int(a.at(js, 0))?);
        let i = if i < 0.0 { n + i } else { i };
        if i < 0.0 || i >= n { Ok(Undef) } else { Ok(item(js, o, i as usize)?.unwrap_or(Undef)) }
    }),
    f("keys", 0, |js, this, _| iterate(js, this, Part::Keys)),
    f("values", 0, |js, this, _| iterate(js, this, Part::Values)),
    f("entries", 0, |js, this, _| iterate(js, this, Part::Both)),
    f("@@iterator", 0, |js, this, _| iterate(js, this, Part::Values)),
    f("toReversed", 0, |js, this, _| {
        let mut v = copy_of(js, this)?;
        v.reverse();
        js.array(v)
    }),
    f("toSorted", 1, |js, this, a| {
        let v = copy_of(js, this)?;
        let n = v.len();
        let mut v = sorted(js, v, a.at(js, 0), "non-function passed to Array.prototype.toSorted")?;
        v.resize(n, Undef);
        js.array(v)
    }),
    f("toSpliced", 2, |js, this, a| {
        let mut v = copy_of(js, this)?;
        let from = rel(js, a.at(js, 0), v.len(), 0)?;
        let n = v.len() - from;
        let count = if a.1 < 2 { if a.1 == 0 { 0 } else { n } } else { js.to_int(a.at(js, 1))?.clamp(0.0, n as f64) as usize };
        v.splice(from..from + count, a.from(js, 2));
        js.array(v)
    }),
    f("with", 2, |js, this, a| {
        let mut v = copy_of(js, this)?;
        let i = js.to_int(a.at(js, 0))?;
        let i = if i < 0.0 { v.len() as f64 + i } else { i };
        if i < 0.0 || i >= v.len() as f64 {
            return js.range_error("invalid or out-of-range index");
        }
        v[i as usize] = a.at(js, 1);
        js.array(v)
    }),
];
pub(super) const NEED_ARRAY: &str = "function(name,a){if(!Array.isArray(a))throw new Error('The first argument to Array.'+name+' must be an array');return a}";
pub(super) static ARRAY_STATICS: &[Spec] = &[
    f("isArray", 1, |js, _, a| Ok(Bool(js.is_array(a.at(js, 0))))),
    f("of", 0, |js, this, a| {
        let v = a.from(js, 0);
        let r = js.array(v)?;
        as_made_by(js, this, r)
    }),
    f("from", 1, |js, this, a| {
        let v = a.at(js, 0);
        if matches!(v, Undef | Null) {
            return js.type_error(format!("can't convert {} to object", if v == Null { "null" } else { "undefined" }));
        }
        let f = if a.at(js, 1) == Undef { Undef } else { func(js, a, 1, "Array.from")? };
        let walks = js.get(v, ITERATOR)?;
        let list = if walks != Undef {
            js.collect_iter(v)?
        } else {
            let o = js.to_object(v)?;
            items(js, o)?
        };
        let r = js.array(list)?;
        let Obj(o) = r else { unreachable!() };
        if f != Undef {
            let mark = js.vm.temp.len();
            for i in 0..len_of(js, o)? {
                let x = item(js, o, i)?.unwrap_or(Undef);
                let y = js.call(f, a.at(js, 2), &[x, Num(i as f64)])?;
                if let Kind::Array(a) = &mut js.o_mut(o).kind {
                    a[i] = y;
                }
                js.vm.temp.truncate(mark);
                js.work(1)?;
            }
        }
        as_made_by(js, this, r)
    }),
    js("__need", NEED_ARRAY),
    js("contains", "function(a,x){return Array.__need('contains',a).includes(x)}"),
    js("unique", "function(a){return [...new Set(Array.__need('unique',a))]}"),
    js("shuffle", "function(a){Array.__need('shuffle',a);for(let i=0;i<a.length-1;i++){const j=i+Math.floor(Math.random()*(a.length-i)),t=a[i];a[i]=a[j];a[j]=t}return a}"),
    js("sum", "function(a){Array.__need('sum',a);if(!a.length)return null;let s=a[0];for(let i=1;i<a.length;i++)s+=a[i];return s}"),
    js("avg", "function(a){Array.__need('avg',a);return a.length?Array.sum(a)/a.length:null}"),
    js("stdDev", "function(a){Array.__need('stdDev',a);const m=Array.avg(a);let s=0;for(let i=0;i<a.length;i++)s+=Math.pow(a[i]-m,2);return Math.sqrt(s/a.length)}"),
    f("tojson", 1, |js, _, a| {
        if !js.is_array(a.at(js, 0)) {
            return js.throw(Class::Error, "The first argument to Array.tojson must be an array");
        }
        tojson::array_tojson(js, a)
    }),
    js("fetchRefs", "function(a,c){return Array.__need('fetchRefs',a).filter(z=>!c||c==z.getCollection()).map(z=>z.fetch())}"),
];

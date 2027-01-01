//! What scripts give back, as BSON.
use crate::base::err::*;
use crate::base::work;
use crate::scripts::library::Class;
use crate::scripts::vm::name::key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Id, Kind};
use crate::scripts::vm::{Js, R, Stop};
use crate::types::bson::*;
use std::collections::HashMap;

/// Deepest nesting of what a script returns.
const DEEPEST: usize = 150;
/// Prefix of errors in values themselves; `run` puts the function in front.
pub const BAD: &str = "e-runtime message : '";

pub fn to_bson(js: &mut Js, v: Val) -> R<V<'static>> {
    to_bson_at(js, v, 0)
}
/// The same for a value that lies this deep in another.
fn to_bson_at(js: &mut Js, v: Val, depth: usize) -> R<V<'static>> {
    let mut o = vec![];
    write(js, b"", v, None, depth, &mut o)?;
    let t = o[0];
    if matches!(t, DBPTR | CODEWS) {
        let e: Stop = Err { code: 10206, msg: format!("can't append type from: {t}"), extra: vec![] }.into();
        return Err(e);
    }
    o.drain(..2);
    Ok(V::own(t, o))
}
fn cannot<T>(code: i32, msg: String) -> R<T> {
    Err(Err { code, msg: format!("{BAD}{msg}', file : 'none', line : 0, column : 0"), extra: vec![] }.into())
}
/// Adds a value as an element. `was`: what the field held before the script ran.
pub fn write(js: &mut Js, name: &[u8], v: Val, was: Option<&El>, depth: usize, o: &mut Vec<u8>) -> R<()> {
    js.work(1)?;
    js.deeper()?;
    work::room(o.len())?;
    let Obj(id) = v else { return simple(js, name, v, was, depth, o) };
    if depth + 1 >= DEEPEST {
        return cannot(17279, format!("Exceeded depth limit of {DEEPEST} when converting js object to BSON. Do you have a cycle?"));
    }
    match &js.o(id).kind {
        Kind::Array(a) => {
            let a = a.clone();
            let at = o.begin_el(ARRAY, name);
            for (i, v) in a.into_iter().enumerate() {
                write(js, &idx(i), v, None, depth + 1, o)?;
            }
            o.end(at);
        }
        Kind::Native(_, Some(c @ (Class::MinKey | Class::MaxKey))) => o.raw(if *c == Class::MinKey { MINKEY } else { MAXKEY }, name, &[]),
        Kind::Func(_) | Kind::Native(..) | Kind::Bound(_) => {
            let t = js.fn_text(id);
            js.goes_through(t.len())?;
            o.raw(CODE, name, &V::str(&t).b);
        }
        Kind::Date(d) => {
            let ms = *d as i64;
            o.raw(DATE, name, &ms.to_le_bytes());
        }
        Kind::Regex(r) => {
            if r.src.contains('\0') {
                return cannot(16985, "JavaScript regular expression contains a null char which is not allowed in BSON. ".into());
            }
            let flags: String = r.flags.chars().filter(|c| "imsu".contains(*c)).collect();
            let b = format!("{}\0{flags}\0", r.src);
            js.goes_through(b.len())?;
            o.raw(REGEX, name, b.as_bytes());
        }
        Kind::Mongo(t, b) => {
            let (t, b) = (*t, b.clone());
            js.goes_through(b.len())?;
            o.raw(t, name, &b);
        }
        Kind::Bson(b) => {
            let (full, d) = (b.full, js.bytes_of(b));
            let at = o.begin_el(DOC, name);
            if full {
                fields(js, id, Some(&d), depth, o)?;
            } else {
                for e in iter(&d) {
                    js.work(8 + e.key.len() / 16)?;
                    // a part the script has seen may have been changed
                    let k = js.key_from(&String::from_utf8_lossy(e.key));
                    match js.o(id).find(k).map(|i| js.o(id).props[i].val) {
                        Some(v @ Obj(_)) => write(js, e.key, v, None, depth + 1, o)?,
                        _ => copy(js, &e, false, o)?,
                    }
                }
            }
            o.end(at);
        }
        _ if js.o(id).proto == js.vm.protos[Class::Code as usize] && js.o(id).proto != 0 => code(js, name, v, depth, o)?,
        _ => {
            let at = o.begin_el(DOC, name);
            fields(js, id, None, depth, o)?;
            o.end(at);
        }
    }
    Ok(())
}
/// Writes a value that is no object.
fn simple(js: &mut Js, name: &[u8], v: Val, was: Option<&El>, depth: usize, o: &mut Vec<u8>) -> R<()> {
    match v {
        Undef | Null | Hole | Cell(_) => {
            o.raw(NULL, name, &[]);
        }
        Bool(b) => {
            o.raw(BOOL, name, &[b as u8]);
        }
        Num(d) => {
            // a field that held a 32 bit integer keeps its type
            let whole = d as i32 as f64 == d;
            if whole && (was.is_some_and(|w| w.t == I32) || js.vm.shell && !(d == 0.0 && d.is_sign_negative()) && was.is_none_or(|w| w.t != DOUBLE)) {
                o.raw(I32, name, &(d as i32).to_le_bytes());
            } else {
                o.raw(DOUBLE, name, &d.to_le_bytes());
            }
        }
        Str(s) => {
            let s = js.string(s)?;
            if s.len() > 16 << 20 {
                return Err(Err { code: BSON_OBJECT_TOO_LARGE, msg: format!("RCString too large. Size {} exceeds maximum 16777216", s.len()), extra: vec![] }.into());
            }
            o.raw(STR, name, &V::str(&s).b);
        }
        Big(b) if js.vm.shell && i64::try_from(js.big(b)).is_ok() => {
            o.raw(I64, name, &(js.big(b) as i64).to_le_bytes());
        }
        Sym(_) | Big(_) => {
            let n = if name.is_empty() && depth == 0 { "__returnValue".into() } else { String::from_utf8_lossy(name) };
            return cannot(16662, format!("unable to convert JavaScript property to mongo element {n}"));
        }
        Obj(_) => unreachable!(),
    }
    Ok(())
}
/// Writes a `Code` object, with its scope when it has one.
fn code(js: &mut Js, name: &[u8], v: Val, depth: usize, o: &mut Vec<u8>) -> R<()> {
    let (c, s) = (js.get(v, key::CODE)?, js.get(v, key::SCOPE)?);
    let c = js.display(c)?;
    let c = V::str(&c).b;
    if s == Undef {
        o.raw(CODE, name, &c);
    } else {
        let s = to_bson_at(js, s, depth + 1)?;
        if !matches!(s.t, DOC | ARRAY) {
            return cannot(BAD_VALUE, "JavaScript Code scope must be an object".into());
        }
        let mut b = ((4 + c.len() + s.b.len()) as u32).to_le_bytes().to_vec();
        b.extend_from_slice(&c);
        b.extend_from_slice(&s.b);
        o.raw(CODEWS, name, &b);
    }
    Ok(())
}
fn fields(js: &mut Js, id: Id, was: Option<&[u8]>, depth: usize, o: &mut Vec<u8>) -> R<()> {
    let keys = js.keys(id, false, false)?;
    // what each field held, where there are too many to look for it from the start each time
    let before = was.filter(|_| keys.len() > 32).map(|d| {
        let mut m = HashMap::new();
        iter(d).for_each(|e| {
            m.entry(e.key).or_insert(e);
        });
        m
    });
    for k in keys {
        js.work(8)?;
        let v = js.get(Obj(id), k)?;
        let n = js.key_str(k);
        if n.contains('\0') {
            return cannot(16985, "JavaScript property (name) contains a null char which is not allowed in BSON. ".into());
        }
        let was = if let Num(_) = v {
            match &before {
                Some(m) => m.get(n.as_bytes()).copied(),
                None => was.and_then(|d| get(d, n.as_bytes())),
            }
        } else {
            None
        };
        write(js, n.as_bytes(), v, was.as_ref(), depth + 1, o)?;
    }
    Ok(())
}
/// Copies a stored value the way it would have come back from the script.
fn copy(js: &mut Js, e: &El, listed: bool, o: &mut Vec<u8>) -> R<()> {
    match e.t {
        _ if js.vm.shell => {
            js.goes_through(e.v.len())?;
            o.el(e);
        }
        I32 if listed => o.raw(DOUBLE, e.key, &e.as_f64().to_le_bytes()),
        UNDEF => o.raw(NULL, e.key, &[]),
        SYMBOL => o.raw(STR, e.key, e.v),
        DOC | ARRAY => {
            js.work(e.v.len() / 32)?;
            let at = o.begin_el(e.t, e.key);
            for x in iter(e.v) {
                copy(js, &x, e.t == ARRAY, o)?;
            }
            o.end(at);
        }
        _ => {
            js.goes_through(e.v.len())?;
            o.el(e);
        }
    }
    Ok(())
}

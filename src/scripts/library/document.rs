//! Functions on documents that MongoDB's shell and server share.
use crate::scripts::program::value_of;
use crate::scripts::to_bson::to_bson;
use crate::scripts::vm::value::Args;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::{Js, R};
use crate::types::bson::*;

pub fn bson_size(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 1 {
        return js.mongo_error(2, "bsonsize needs 1 argument");
    }
    match a.at(js, 0) {
        Null => Ok(Num(0.0)),
        v @ Obj(_) => to_bson(js, v).map(|v| Num(v.b.len() as f64)),
        _ => js.mongo_error(2, "argument to bsonsize has to be an object"),
    }
}
pub(super) fn two(js: &mut Js, a: &Args, name: &str) -> R<(V<'static>, V<'static>)> {
    if a.1 != 2 {
        return js.mongo_error(2, format!("{name} needs 2 arguments"));
    }
    Ok((to_bson(js, a.at(js, 0))?, to_bson(js, a.at(js, 1))?))
}
/// How far two values are from each other, as MongoDB's comparison of BSON counts it.
fn distance(a: &El, b: &El) -> f64 {
    let class = |t: u8| match t {
        MINKEY => -1,
        UNDEF => 0,
        NULL => 5,
        DOUBLE | I32 | I64 | DEC => 10,
        STR | SYMBOL => 15,
        DOC => 20,
        ARRAY => 25,
        BIN => 30,
        OID => 35,
        BOOL => 40,
        DATE => 45,
        TS => 47,
        REGEX => 50,
        DBPTR => 55,
        CODE => 60,
        CODEWS => 65,
        _ => 127,
    };
    if class(a.t) != class(b.t) {
        return (class(a.t) - class(b.t)) as f64;
    }
    let bytes = |p: &[u8], q: &[u8]| p.iter().zip(q).find(|(p, q)| p != q).map_or(0.0, |(p, q)| *p as f64 - *q as f64);
    match a.t {
        DOC | ARRAY => {
            let (mut p, mut q) = (iter(a.v), iter(b.v));
            loop {
                let d = match (p.next(), q.next()) {
                    (None, None) => return 0.0,
                    (Some(_), None) => return 1.0,
                    (None, Some(_)) => return -1.0,
                    (Some(x), Some(y)) if class(x.t) == class(y.t) && x.key != y.key => return x.key.cmp(y.key) as i32 as f64,
                    (Some(x), Some(y)) => distance(&x, &y),
                };
                if d != 0.0 {
                    return d;
                }
            }
        }
        STR | SYMBOL => {
            // one that goes on is compared with the end of the other
            let end = |e: &El| [e.str_bytes(), &[0]].concat();
            bytes(&end(a), &end(b))
        }
        OID => bytes(a.v, b.v),
        _ => a.cmp(b) as i32 as f64,
    }
}
pub fn compare(js: &mut Js, a: &Args, any_order: bool) -> R<Val> {
    let (x, y) = two(js, a, if any_order { "bsonUnorderedFieldsCompare" } else { "bsonWoCompare" })?;
    fn ordered(v: &El) -> V<'static> {
        if v.t != DOC && v.t != ARRAY {
            return V::new(v.t, v.v);
        }
        let mut f: Vec<_> = iter(v.v).collect();
        if v.t == DOC {
            f.sort_by(|a, b| a.key.cmp(b.key));
        }
        let mut o = vec![];
        let at = o.begin();
        f.iter().for_each(|e| {
            let x = ordered(e);
            o.raw(x.t, e.key, &x.b);
        });
        o.end(at);
        V::own(v.t, o)
    }
    let (x, y) = if any_order { (ordered(&x.el()), ordered(&y.el())) } else { (x, y) };
    let (mut p, mut q) = (x.el(), y.el());
    for (i, e) in [&mut p, &mut q].into_iter().enumerate() {
        if a.at(js, i) == Undef {
            e.t = UNDEF;
        }
    }
    Ok(Num(distance(&p, &q)))
}
pub fn binary_equal(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let (x, y) = two(js, a, "bsonBinaryEqual")?;
    Ok(Bool(x.t == y.t && x.b == y.b))
}
pub fn to_base64(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let v = to_bson(js, a.at(js, 0))?;
    js.str(&crate::base::base64::base64(&v.b))
}
/// new Function(names.., body)
pub fn function(js: &mut Js, a: &Args) -> R<Val> {
    let (mut v, mut len) = (vec![], 0);
    for i in 0..a.1 {
        v.push(js.display(a.at(js, i))?);
        len += v[i].len();
        js.vm.fits(3 * len)?;
    }
    let body = v.pop().unwrap_or_default();
    value_of(js, &format!("(function anonymous({}\n) {{\n{body}\n}})", v.join(",")))
}

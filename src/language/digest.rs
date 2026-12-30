//! Operators that hash: $hash and $hexHash, and $toHashedIndexKey, the hash that MongoDB's hashed indexes hold.
use crate::types::show::computed;
use crate::types::bson::*;
use crate::types::dec::{Dec, Round};
use crate::base::err::*;
use crate::language::expr::{self, Ctx, Ex, parse};
use crate::base::hash::{md5, sha256, xxh64};
use crate::language::ops::{Call, Op, Read, Wrong, fault, named};
use crate::base::work;

pub const OPS: &[Op] = &[
    Op::lazy("$hash", read_hash, |f, c| Ok(hash(f, c)?.map_or(V::null(), |(b, n)| binary(&b[..n])))),
    Op::text("$hexHash", Read::Own(read_hash), hex_hash),
    Op::own("$toHashedIndexKey", read_index_hash, |_, a| Ok(V::i64(index_key(&a[0].el())))),
];

/// A wrong constant in it is an error only when it is needed.
fn read_index_hash(op: &'static Op, e: &El) -> Res<Ex> {
    let (e, _) = expr::trying(|| parse(e))?;
    Ok(Call::new(op, vec![e]).fold())
}
fn read_hash(op: &'static Op, e: &El) -> Res<Ex> {
    let c = named(op, e, &["input", "algorithm"], |op, w| {
        let m = match w {
            Wrong::Shape(e) => format!("{op} expects an object of named arguments but found: {}", type_name(e.t)),
            Wrong::Unknown(k) => format!("{op} found an unknown argument: {k}"),
            Wrong::Missing(k) => format!("Missing '{k}' parameter to {op}"),
        };
        fault(PARSE, m)
    })?;
    // wrong values are errors only for the documents that need them
    Ok(expr::ignored(|| c.fold()))
}
/// The hash, and how much of the buffer it fills. None: there is nothing to hash.
fn hash<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<Option<([u8; 32], usize)>> {
    let v = f.args[0].eval(c)?;
    if v.is_nullish() {
        return Ok(None);
    }
    let e = v.el();
    let data = match v.t {
        STR => e.str_bytes(),
        BIN => &e.v[5..],
        t => return err(10754000, format!("$hash requires that 'input' be a valid UTF-8 string or binData, found: {} with value {}", type_name(t), computed(&e))),
    };
    let how = f.args[1].eval(c)?;
    if how.t != STR {
        return err(10754001, format!("$hash requires that 'algorithm' be a string, found: {} with value {}", type_name(how.t), computed(&how.el())));
    }
    work::spend(data.len() / 4)?;
    let mut o = [0; 32];
    let mut put = |h: &[u8]| {
        o[..h.len()].copy_from_slice(h);
        h.len()
    };
    let n = match how.el().str_bytes() {
        b"md5" => put(&md5(data)),
        b"sha256" => put(&sha256(data)),
        b"xxh64" => put(&xxh64(data).to_be_bytes()),
        x => return err(10754002, format!("Currently, the only supported algorithms for $hash are 'md5', 'sha256' and 'xxh64', found: {}", String::from_utf8_lossy(x))),
    };
    Ok(Some((o, n)))
}
fn binary(h: &[u8]) -> V<'static> {
    let mut o = Vec::with_capacity(5 + h.len());
    o.extend_from_slice(&(h.len() as u32).to_le_bytes());
    o.push(0);
    o.extend_from_slice(h);
    V::own(BIN, o)
}
fn hex_hash<'a>(f: &'a Call, c: &Ctx<'a>, o: &mut Vec<u8>) -> Res<bool> {
    let Some((b, n)) = hash(f, c)? else { return Ok(false) };
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    o.extend(b[..n].iter().flat_map(|b| [HEX[*b as usize >> 4], HEX[*b as usize & 15]]));
    Ok(true)
}

// ---- the key of a hashed index ----

fn index_key(e: &El) -> i64 {
    let mut o = Vec::with_capacity(64 + e.v.len());
    o.extend_from_slice(&[0; 4]); // the seed
    describe(e, None, &mut o);
    _ = work::more(o.len() / 4);
    rd64(&md5(&o)) as i64
}
/// Numbers without their fraction, so that equal ones of any type hash alike.
fn whole(e: &El) -> i64 {
    match e.t {
        DOUBLE => {
            let d = e.as_f64();
            // 2^63 itself becomes the smallest number, which is an old mistake that stored indexes now depend on
            if d == 9223372036854775808.0 { i64::MIN } else { d as i64 }
        }
        DEC => match e.as_dec() {
            Dec::Num { .. } => e.as_dec().round(0, Round::Even).to_i64().map_or(if e.as_dec().is_neg() { i64::MIN } else { i64::MAX }, |x| x.0),
            _ => e.as_f64() as i64,
        },
        _ => e.as_i64().unwrap_or(0),
    }
}
fn describe(e: &El, name: Option<&[u8]>, o: &mut Vec<u8>) {
    let class: i32 = match e.t {
        MINKEY => -1,
        MISSING => 5, // as null
        UNDEF => 0,
        t => class(t) as i32,
    };
    o.extend_from_slice(&class.to_le_bytes());
    if let Some(n) = name {
        o.extend_from_slice(n);
        o.push(0);
    }
    let inside = match e.t {
        DOUBLE | I32 | I64 | DEC => return o.extend_from_slice(&whole(e).to_le_bytes()),
        DOC | ARRAY => e.v,
        // two lengths, the code and the scope; MongoDB takes the last two
        CODEWS => {
            let n = 8 + rd32(&e.v[4..]) as usize;
            o.extend_from_slice(&e.v[8..n]);
            &e.v[n..]
        }
        _ => return o.extend_from_slice(e.v),
    };
    iter(inside).for_each(|x| describe(&x, Some(x.key), o));
    // the end counts as an element without a name
    o.extend_from_slice(&[0; 4]);
}

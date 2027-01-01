//! MongoDB's own types for scripts.
use crate::base::hash::{hex, md5, uuid_text};
use crate::scripts::library::date::make_date;
use crate::scripts::library::{Class, Spec, What, f, getter, js, w};
use crate::scripts::number_text;
use crate::scripts::to_bson::to_bson;
use crate::scripts::vm::name::key;
use crate::scripts::vm::value::Val::{self, *};
use crate::scripts::vm::value::{Args, DATA, DBREF, Kind};
use crate::scripts::vm::{Js, R};
use crate::types::bson::*;
use crate::types::show;

pub static BSON_PROTO: &[Spec] = &[];

/// The type and bytes behind a value of MongoDB's.
fn inside(js: &mut Js, this: Val, t: u8, what: &str) -> R<Box<[u8]>> {
    if let Obj(o) = this
        && let Kind::Mongo(k, b) = &js.o(o).kind
        && *k == t
    {
        let b = b.clone();
        js.goes_through(b.len())?;
        return Ok(b);
    }
    js.type_error(format!("{what} called on incompatible object"))
}
fn shown(js: &mut Js, this: Val, _: &Args) -> R<Val> {
    let t = shell_text(js, this)?;
    js.str(&t)
}
/// toString: what `shown` gives, but in `kalkidb shell` only the value, as in mongosh.
fn as_text(js: &mut Js, this: Val, a: &Args) -> R<Val> {
    if !js.vm.shell {
        return shown(js, this, a);
    }
    let t = shell_text(js, this)?;
    let from = t.find('(').map_or(0, |i| i + 1);
    let bare = matches!(this, Obj(o) if matches!(js.o(o).kind, Kind::Mongo(OID | I64 | I32 | DEC, _))) || t.starts_with("UUID");
    js.str(if bare { t[from..t.len() - 1].trim_matches('"') } else { &t })
}
/// How the shell writes a value of these types.
pub fn shell_text(js: &mut Js, v: Val) -> R<String> {
    let Obj(o) = v else { return js.display(v) };
    let Kind::Mongo(t, b) = &js.o(o).kind else { return Ok("[object Object]".into()) };
    let (t, b) = (*t, b.clone());
    js.vm.fits(4 * b.len())?;
    js.goes_through(b.len())?;
    Ok(match t {
        I32 => format!("NumberInt({})", rd32(&b) as i32),
        I64 => {
            let n = rd64(&b) as i64;
            if n.unsigned_abs() < 1 << 31 { format!("NumberLong({n})") } else { format!("NumberLong(\"{n}\")") }
        }
        DEC => format!("NumberDecimal(\"{}\")", show::dec_string(&b)),
        OID => format!("ObjectId(\"{}\")", hex(&b)),
        TS => format!("Timestamp({}, {})", rd64(&b) >> 32, rd32(&b)),
        BIN if b[4] == 4 && b.len() == 21 => format!("UUID(\"{}\")", uuid_text(&b[5..])),
        BIN => format!("BinData({},\"{}\")", b[4], crate::base::base64::base64(&b[5..])),
        DBPTR => format!("DBPointer(\"{}\", ObjectId(\"{}\"))", String::from_utf8_lossy(&b[4..b.len() - 13]), hex(&b[b.len() - 12..])),
        _ => "[object Object]".into(),
    })
}
fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 > 0 || !s.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()).collect()
}
/// {name: text}, as JSON has these types.
fn tagged(js: &mut Js, list: &[(&str, &str)]) -> R<Val> {
    let o = js.plain()?;
    for (k, v) in list {
        let (k, v) = (js.key_from(k), js.str(v)?);
        js.define(o, k, v, DATA)?;
    }
    Ok(Obj(o))
}
/// Call it only when `this` is of the type whose text is cut apart here.
fn json_text(js: &mut Js, this: Val, tag: &str) -> R<Val> {
    let t = shell_text(js, this)?;
    let from = t.find('(').map_or(0, |i| i + 1);
    let t = t[from..t.len() - 1].trim_matches('"').to_string();
    tagged(js, &[(tag, &t)])
}

pub fn new_long(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let n = match a.1 {
        0 => 0,
        1 => match a.at(js, 0) {
            Str(s) => match js.string(s)?.parse::<i64>() {
                Ok(n) => n,
                Err(_) => return js.mongo_error(2, "could not convert string to long long"),
            },
            Obj(o) if matches!(js.o(o).kind, Kind::Mongo(I64, _)) => rd64(&inside(js, Obj(o), I64, "")?) as i64,
            v => {
                let mut d = js.to_number(v)?;
                if d.is_nan() && !matches!(v, Num(_)) {
                    d = 0.0;
                }
                if d.fract() != 0.0 || !(-9223372036854775808.0..9223372036854775808.0).contains(&d) {
                    return js.mongo_error(2, "number passed to NumberLong must be representable as an int64_t");
                }
                d as i64
            }
        },
        3 => {
            for (i, n) in ["floatApprox", "top", "bottom"].iter().enumerate() {
                if !matches!(a.at(js, i), Num(_)) {
                    return js.mongo_error(2, format!("{n} must be a number"));
                }
            }
            let (top, bottom) = (js.to_number(a.at(js, 1))?, js.to_number(a.at(js, 2))?);
            ((number_text::int32(top) as u32 as u64) << 32 | number_text::int32(bottom) as u32 as u64) as i64
        }
        _ => return js.mongo_error(2, "NumberLong needs 0, 1 or 3 arguments"),
    };
    js.mongo(I64, Box::new(n.to_le_bytes()), Class::NumberLong)
}
pub fn new_int(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 > 1 {
        return js.mongo_error(2, "NumberInt takes 0 or 1 arguments");
    }
    let n = if a.1 == 0 { 0 } else { number_text::int32(js.to_number(a.at(js, 0))?) };
    js.mongo(I32, Box::new(n.to_le_bytes()), Class::NumberInt)
}
pub fn new_dec(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 > 1 {
        return js.mongo_error(2, "NumberDecimal takes 0 or 1 arguments");
    }
    let s = match a.at(js, 0) {
        _ if a.1 == 0 => "0".into(),
        Num(d) if d == 0.0 => (if d.is_sign_negative() { "-0" } else { "0" }).into(),
        Num(d) => number_text::to_precision(d, 15).replace('e', "E"),
        Obj(o) => match &js.o(o).kind {
            Kind::Mongo(DEC, b) => {
                let b = b.clone();
                return js.mongo(DEC, b, Class::NumberDecimal);
            }
            Kind::Mongo(I64, b) => (rd64(b) as i64).to_string(),
            Kind::Mongo(I32, b) => (rd32(b) as i32).to_string(),
            _ => return js.mongo_error(2, "Unable to write Decimal128 value."),
        },
        v @ Str(_) => js.display(v)?,
        _ => return js.mongo_error(2, "Unable to write Decimal128 value."),
    };
    match crate::types::dec::Dec::parse(&s).map(crate::types::dec::Dec::bytes) {
        Some(b) => js.mongo(DEC, Box::new(b), Class::NumberDecimal),
        None => js.mongo_error(2, "Input is not a valid Decimal128 value."),
    }
}
pub fn new_oid(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let b: Box<[u8]> = if a.1 == 0 {
        Box::new(crate::types::bson::new_oid())
    } else {
        let s = js.display(a.at(js, 0))?;
        if s.len() != 24 {
            return js.mongo_error(10448, "invalid object id: length");
        }
        match unhex(&s) {
            Some(b) => b.into(),
            None => return js.mongo_error(10430, "invalid object id: not hex"),
        }
    };
    js.mongo(OID, b, Class::ObjectId)
}
fn bin(js: &mut Js, sub: u8, d: &[u8]) -> R<Val> {
    js.mongo(BIN, binary(sub, d).into(), Class::BinData)
}
pub fn new_bin(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 2 {
        return js.mongo_error(2, "BinData takes 2 arguments -- BinData(subtype,data)");
    }
    let t = a.at(js, 0);
    let sub = match t {
        Num(d) if (0.0..=255.0).contains(&d) => d as u8,
        _ => return js.mongo_error(2, "BinData subtype must be a Number between 0 and 255 inclusive"),
    };
    let s = js.display(a.at(js, 1))?;
    match crate::base::base64::unbase64(&s).filter(|_| s.len() % 4 == 0) {
        Some(b) => bin(js, sub, &b),
        None => js.mongo_error(10270, "invalid base64"),
    }
}
pub fn uuid(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 == 0 {
        return bin(js, 4, &new_uuid());
    }
    let s = js.display(a.at(js, 0))?;
    match unhex(&s.replace('-', "")).filter(|b| b.len() == 16) {
        // the server's engine writes them in the older subtype
        Some(b) => bin(js, if js.vm.shell { 4 } else { 3 }, &b),
        None => js.mongo_error(207, format!("Invalid UUID string: {s}")),
    }
}
pub fn hex_data(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 2 {
        return js.mongo_error(2, "HexData needs 2 arguments");
    }
    let (t, s) = (js.to_number(a.at(js, 0))?, js.display(a.at(js, 1))?);
    match unhex(&s) {
        Some(b) => bin(js, t as u8, &b),
        None => js.mongo_error(2, "HexData string must be hexadecimal and of even length"),
    }
}
pub fn md5_data(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let s = js.display(a.at(js, 0))?;
    if s.len() != 32 {
        return js.mongo_error(2, "MD5 string must have 32 characters");
    }
    match unhex(&s) {
        Some(b) => bin(js, 5, &b),
        None => js.mongo_error(2, "MD5 string must be hexadecimal"),
    }
}
pub fn hex_md5(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    // MongoDB's reads it like text without looking at its type
    let s = match a.at(js, 0) {
        Undef => return js.type_error("can't access property \"length\", s is undefined"),
        Null => return js.type_error("can't access property \"length\", s is null"),
        v @ Str(_) => js.display(v)?,
        v => {
            let n = js.get(v, key::LENGTH)?;
            if matches!(n, Num(n) if n > 0.0) {
                return js.type_error("s.charCodeAt is not a function");
            }
            String::new()
        }
    };
    js.work(s.len() / 4)?;
    js.str(&hex(&md5(s.as_bytes())))
}
pub fn new_ts(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    let mut v = [0u32; 2];
    match a.1 {
        0 => {}
        // as the shell shows it: Timestamp({ t: 1, i: 2 })
        1 if js.vm.shell => {
            for (x, k) in v.iter_mut().zip([key::T, key::I]) {
                let n = js.get(a.at(js, 0), k)?;
                *x = js.to_int(n)?.clamp(0.0, u32::MAX as f64) as u32;
            }
        }
        2 => {
            for (i, name) in ["time (seconds)", "increment"].iter().enumerate() {
                let x = a.at(js, i);
                let d = js.to_number(x)?;
                if d.is_nan() || !matches!(x, Num(_)) {
                    return js.mongo_error(2, format!("Timestamp {name} must be a number"));
                }
                if !(0.0..=4294967295.0).contains(&d) {
                    return js.mongo_error(2, format!("Timestamp {name} must be non-negative and not greater than 4294967295, got {}", number_text::show(d)));
                }
                v[i] = d as u32;
            }
        }
        _ => return js.mongo_error(2, "Timestamp needs 0 or 2 arguments"),
    }
    js.mongo(TS, Box::new(((v[0] as u64) << 32 | v[1] as u64).to_le_bytes()), Class::Timestamp)
}
pub fn new_ref(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if !(2..=3).contains(&a.1) {
        return js.mongo_error(2, "DBRef needs 2 or 3 arguments");
    }
    if !matches!(a.at(js, 0), Str(_)) {
        return js.mongo_error(2, "DBRef 1st parameter must be a string");
    }
    if a.1 == 3 && !matches!(a.at(js, 2), Str(_)) {
        return js.mongo_error(2, "DBRef 3rd parameter must be a string");
    }
    let p = js.proto(Class::DbRef)?;
    let o = js.make(Kind::Plain, p)?;
    js.o_mut(o).flags |= DBREF;
    for (i, k) in [key::REF, key::ID, key::DB].into_iter().enumerate().take(a.1) {
        js.define(o, k, a.at(js, i), DATA)?;
    }
    Ok(Obj(o))
}
pub fn new_pointer(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 != 2 {
        return js.mongo_error(2, "DBPointer needs 2 arguments");
    }
    if !matches!(a.at(js, 0), Str(_)) {
        return js.mongo_error(2, "DBPointer 1st parameter must be a string");
    }
    let id = a.at(js, 1);
    if !matches!(id, Obj(o) if matches!(js.o(o).kind, Kind::Mongo(OID, _))) {
        return js.mongo_error(2, "DBPointer 2nd parameter must be an ObjectId");
    }
    let id = inside(js, id, OID, "")?;
    let ns = js.display(a.at(js, 0))?;
    let mut b = V::str(&ns).b.into_owned();
    b.extend_from_slice(&id);
    js.mongo(DBPTR, b.into(), Class::DbPointer)
}
pub fn new_code(js: &mut Js, _: Val, a: &Args) -> R<Val> {
    if a.1 > 2 {
        return js.mongo_error(2, "Code needs 0, 1 or 2 arguments");
    }
    let c = if a.1 == 0 { String::new() } else { js.display(a.at(js, 0))? };
    let p = js.proto(Class::Code)?;
    let o = js.make(Kind::Plain, p)?;
    let c = js.str(&c)?;
    js.define(o, key::CODE, c, DATA)?;
    if a.1 == 2 {
        js.define(o, key::SCOPE, a.at(js, 1), DATA)?;
    }
    Ok(Obj(o))
}
fn int_of(js: &mut Js, this: Val) -> R<i64> {
    Ok(match this {
        Obj(o) => match &js.o(o).kind {
            Kind::Mongo(I64, b) => rd64(b) as i64,
            Kind::Mongo(I32, b) => rd32(b) as i32 as i64,
            _ => return js.type_error("not a NumberLong or NumberInt"),
        },
        _ => return js.type_error("not a NumberLong or NumberInt"),
    })
}
pub static LONG_PROTO: &[Spec] = &[
    f("toNumber", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("valueOf", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("toString", 0, as_text),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| {
        int_of(js, this)?;
        json_text(js, this, "$numberLong")
    }),
    f("compare", 1, |js, this, a| {
        let (x, y) = (int_of(js, this)?, int_of(js, a.at(js, 0))?);
        Ok(Num(x.cmp(&y) as i32 as f64))
    }),
    getter("floatApprox", |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    getter("top", |js, this, _| int_of(js, this).map(|n| Num((n >> 32) as f64))),
    getter("bottom", |js, this, _| int_of(js, this).map(|n| Num(n as u32 as f64))),
    getter("exactValueString", |js, this, _| {
        let n = int_of(js, this)?;
        js.str(&n.to_string())
    }),
];
pub static INT_PROTO: &[Spec] = &[
    f("toNumber", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("valueOf", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
    f("toString", 0, as_text),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| int_of(js, this).map(|n| Num(n as f64))),
];
pub static DEC_PROTO: &[Spec] = &[
    f("toString", 0, as_text),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| inside(js, this, DEC, "NumberDecimal method").and_then(|_| json_text(js, this, "$numberDecimal"))),
    js("equals", "function(o){return numberDecimalsEqual(this,o)}"),
];
fn oid_text(js: &mut Js, this: Val) -> R<Val> {
    let b = inside(js, this, OID, "ObjectId method")?;
    js.str(&hex(&b))
}
pub static OID_PROTO: &[Spec] = &[
    f("toString", 0, as_text),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| inside(js, this, OID, "ObjectId method").and_then(|_| json_text(js, this, "$oid"))),
    f("valueOf", 0, |js, this, _| oid_text(js, this)),
    getter("str", |js, this, _| oid_text(js, this)),
    w("isObjectId", What::Bool(true)),
    f("getTimestamp", 0, |js, this, _| {
        let b = inside(js, this, OID, "ObjectId method")?;
        make_date(js, u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as f64 * 1000.0)
    }),
    js("equals", "function(o){return this.str==o.str}"),
];
pub static OID_STATICS: &[Spec] = &[js(
    "fromDate",
    "function(d){if(!d)throw Error('date missing or undefined');if(!(d instanceof Date))throw Error('Cannot create ObjectId from '+typeof d+': '+tojson(d));return ObjectId(Math.floor(d.getTime()/1000).toString(16).pad(8,false,'0')+'0000000000000000')}",
)];
pub static BIN_PROTO: &[Spec] = &[
    f("toString", 0, as_text),
    f("tojson", 0, shown),
    f("toJSON", 0, |js, this, _| {
        let b = inside(js, this, BIN, "BinData method")?;
        tagged(js, &[("$binary", &crate::base::base64::base64(&b[5..])), ("$type", &hex(&b[4..5]))])
    }),
    f("base64", 0, |js, this, _| {
        let b = inside(js, this, BIN, "BinData method")?;
        js.str(&crate::base::base64::base64(&b[5..]))
    }),
    f("hex", 0, |js, this, _| {
        let b = inside(js, this, BIN, "BinData method")?;
        js.str(&hex(&b[5..]))
    }),
    f("subtype", 0, |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?[4] as f64))),
    f("length", 0, |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?.len() as f64 - 5.0))),
    getter("len", |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?.len() as f64 - 5.0))),
    getter("type", |js, this, _| Ok(Num(inside(js, this, BIN, "BinData method")?[4] as f64))),
];
fn ts_part(js: &mut Js, this: Val, i: usize) -> R<Val> {
    let b = inside(js, this, TS, "Timestamp method")?;
    Ok(Num(rd32(&b[i..]) as f64))
}
pub static TS_PROTO: &[Spec] = &[
    f("toString", 0, as_text),
    f("tojson", 0, shown),
    f("toStringIncomparable", 0, shown),
    f("toJSON", 0, |js, this, _| {
        let (t, i) = (ts_part(js, this, 4)?, ts_part(js, this, 0)?);
        let (o, x) = (js.plain()?, js.plain()?);
        js.define(x, key::T, t, DATA)?;
        js.define(x, key::I, i, DATA)?;
        let k = js.key_from("$timestamp");
        js.define(o, k, Obj(x), DATA)?;
        Ok(Obj(o))
    }),
    f("getTime", 0, |js, this, _| ts_part(js, this, 4)),
    f("getInc", 0, |js, this, _| ts_part(js, this, 0)),
];
pub static KEY_PROTO: &[Spec] = &[];
fn key_json(js: &mut Js, name: &str) -> R<Val> {
    let o = js.plain()?;
    let k = js.key_from(name);
    js.define(o, k, Num(1.0), DATA)?;
    Ok(Obj(o))
}
pub static MINKEY_STATICS: &[Spec] = &[f("toString", 0, |js, _, _| js.str("[object MinKey]")), f("tojson", 0, |js, _, _| js.str("{ \"$minKey\" : 1 }")), f("toJSON", 0, |js, _, _| key_json(js, "$minKey"))];
pub static MAXKEY_STATICS: &[Spec] = &[f("toString", 0, |js, _, _| js.str("[object MaxKey]")), f("tojson", 0, |js, _, _| js.str("{ \"$maxKey\" : 1 }")), f("toJSON", 0, |js, _, _| key_json(js, "$maxKey"))];
const REF_TEXT: &str = "function(){return 'DBRef('+tojson(this.$ref)+', '+tojson(this.$id)+(this.$db===undefined?'':', '+tojson(this.$db))+')'}";
pub static REF_PROTO: &[Spec] = &[
    js("toString", REF_TEXT),
    js("tojson", REF_TEXT),
    js("getDb", "function(){return this.$db||undefined}"),
    js("getCollection", "function(){return this.$ref}"),
    js("getRef", "function(){return this.$ref}"),
    js("getId", "function(){return this.$id}"),
];
pub static POINTER_PROTO: &[Spec] = &[
    f("toString", 0, as_text),
    f("tojson", 0, shown),
    f("getCollection", 0, |js, this, _| {
        let b = inside(js, this, DBPTR, "DBPointer method")?;
        js.str(&String::from_utf8_lossy(&b[4..b.len() - 13]))
    }),
    f("getId", 0, |js, this, _| {
        let b = inside(js, this, DBPTR, "DBPointer method")?;
        js.mongo(OID, b[b.len() - 12..].into(), Class::ObjectId)
    }),
    js("toJSON", "function(){return {ns:this.getCollection(),id:this.getId()}}"),
];
pub static CODE_PROTO: &[Spec] = &[f("toString", 0, |js, this, _| {
    let (c, s) = (js.get(this, key::CODE)?, js.get(this, key::SCOPE)?);
    let c = js.display(c)?;
    let s = if s == Undef { "{}".into() } else { show::json(&to_bson(js, s)?.el()) };
    js.str(&format!("Code({{\"code\":\"{c}\",\"scope\":{s}\"}})"))
})];

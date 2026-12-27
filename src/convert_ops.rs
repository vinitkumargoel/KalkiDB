//! Operators that convert values, tell their type, or make new ones.
use crate::acc::show;
use crate::bson::*;
use crate::convert::{FAILED, How, convert};
use crate::convert_bin::{Format, UUID, no_format, takes_subtype};
use crate::ejson::wrong;
use crate::err::*;
use crate::expr::{Ctx, Ex};
use crate::ops::{Call, Op, fault, list, named};
use std::cell::RefCell;
use std::time::{SystemTime, UNIX_EPOCH};

pub const OPS: &[Op] = &[
    Op::lazy("$convert", read_convert, run_convert),
    Op::own("$toString", one, |_, a| short(a, &How { format: Some(Format::Auto), ..How::to(STR) })),
    Op::own("$toInt", one, |_, a| short(a, &How::to(I32))),
    Op::own("$toLong", one, |_, a| short(a, &How::to(I64))),
    Op::own("$toDouble", one, |_, a| short(a, &How::to(DOUBLE))),
    Op::own("$toDecimal", one, |_, a| short(a, &How::to(DEC))),
    Op::own("$toBool", one, |_, a| short(a, &How::to(BOOL))),
    Op::own("$toDate", one, |_, a| short(a, &How::to(DATE))),
    Op::own("$toObjectId", one, |_, a| short(a, &How::to(OID))),
    Op::own("$toUUID", one, |_, a| short(a, &How { sub: UUID, format: Some(Format::Uuid), ..How::to(BIN) })),
    Op::own("$toArray", one, |_, a| short(a, &How::to(ARRAY))),
    Op::own("$toObject", one, |_, a| short(a, &How::to(DOC))),
    Op::list("$type", 1, 1, |_, a| Ok(type_text(a[0].t))),
    Op::list("$subtype", 1, 1, |_, a| match a[0].t {
        BIN => Ok(V::i32(a[0].b[4] as i32)),
        _ if a[0].is_nullish() => Ok(V::null()),
        _ => err(10389300, format!("Provided value: {}, does not have a subtype, but $subtype was used.", show(&a[0].el()))),
    }),
    Op::list("$tsSecond", 1, 1, |f, a| half(f, &a[0], 5687301, 32)),
    Op::list("$tsIncrement", 1, 1, |f, a| half(f, &a[0], 5687302, 0)),
    Op::own("$createObjectId", read_oid, |_, _| {
        crate::work::vary();
        Ok(V::new(OID, &crate::update::new_oid()))
    }).impure(),
    Op::own("$createUUID", |o, e| nothing(o, e, "$createUUID does not accept arguments", 10081901), |_, _| Ok(uuid())).impure(),
    Op::own("$currentDate", |o, e| nothing(o, e, "$currentDate does not currently accept arguments", 9428201), |_, _| {
        crate::work::vary();
        Ok(V::date(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)))
    })
    .impure(),
];

// ---- short forms ----

fn one(op: &'static Op, e: &El) -> Res<Ex> {
    let n = if e.t == ARRAY { iter(e.v).count() } else { 1 };
    if n != 1 {
        return err(50723, format!("{} requires a single argument, got {n}", op.name));
    }
    Ok(Call::new(op, list(op.name, e, 1, 1)?).fold())
}
#[inline]
fn short<'a>(a: &mut [V<'a>], how: &How) -> Res<V<'a>> {
    let v = std::mem::replace(&mut a[0], V::null());
    if v.is_nullish() {
        return Ok(V::null());
    }
    let v = convert(v, how)?;
    if v.t == STR && v.b.len() > MAX_TEXT + 5 { err(241, format!("Resulting string exceeds maximum size ({MAX_TEXT} bytes)")) } else { Ok(v) }
}
const MAX_TEXT: usize = 16 << 20;

// ---- $convert ----

const TO: usize = 1;
const ON_ERROR: usize = 2;
const ON_NULL: usize = 3;
const FORMAT: usize = 4;
const BASE: usize = 5;
const ORDER: usize = 6;

fn read_convert(op: &'static Op, e: &El) -> Res<Ex> {
    let f = named(op, e, &["input", "to", "|", "onError", "onNull", "format", "base", "byteOrder"], wrong)?;
    // an error here only matters if there is a value to convert
    let how = [TO, FORMAT, BASE, ORDER].iter().all(|i| f.constant(*i).is_some()).then(|| {
        let to = target(&f.constant(TO)?).ok()??;
        How { sub: to.subtype().ok()?, ..settings(to.t, |i| Ok(f.args[i].constant().map_or(V::missing(), V::of))).ok()? }.into()
    });
    f.keep(|| how.flatten());
    Ok(f.fold())
}
fn run_convert<'a>(f: &'a Call, c: &Ctx<'a>) -> Res<V<'a>> {
    let v = f.args[0].eval(c)?;
    let null = |i: usize| if f.has(i) { f.args[i].eval(c) } else { Ok(V::null()) };
    let how = match *f.keep(|| None::<How>) {
        Some(_) if v.is_nullish() => return null(ON_NULL),
        Some(how) => how,
        None => {
            let to = f.args[TO].eval(c)?;
            let to = to.el();
            let to = target(&to)?;
            if v.is_nullish() {
                return null(ON_NULL);
            }
            let Some(to) = to else { return Ok(V::null()) };
            let how = settings(to.t, |i| f.args[i].eval(c))?;
            if how.format.is_none() && matches!((v.t, to.t), (STR, BIN) | (BIN, STR)) {
                return no_format(v.t, to.t);
            }
            How { sub: if takes_subtype(&v.el()) { to.subtype()? } else { 0 }, ..how }
        }
    };
    match convert(v, &how) {
        Err(e) if e.code == FAILED && f.has(ON_ERROR) => f.args[ON_ERROR].eval(c),
        r => r,
    }
}
/// The type to convert to, and the subtype as it was given.
struct Target<'a> {
    t: u8,
    sub: Option<El<'a>>,
}
/// Reads "to", which is none if it is null.
fn target<'a>(e: &El<'a>) -> Res<Option<Target<'a>>> {
    let (e, sub) = if e.t == DOC { (get(e.v, b"type").unwrap_or(El::MISSING), get(e.v, b"subtype")) } else if e.is_nullish() { return Ok(None) } else { (*e, None) };
    let t = match e.t {
        STR => match e.as_str() {
            Some("missing") => MISSING,
            Some(s) if type_code(s).is_some() => type_code(s).unwrap_or(MISSING),
            _ => return bad(format!("Unknown type name: {}", e.text())),
        },
        _ if e.is_num() => match small(&e) {
            None => return err(PARSE, "In $convert, numeric 'to' argument is not an integer"),
            Some(-1) => MINKEY,
            Some(127) => MAXKEY,
            Some(i @ 0..=19) => i as u8,
            Some(i) => return err(PARSE, format!("In $convert, numeric value for 'to' does not correspond to a BSON type: {i}")),
        },
        t => return err(PARSE, format!("$convert's 'to' argument must be a string or number, but is {}", type_name(t))),
    };
    Ok(Some(Target { t, sub: sub.filter(|_| t == BIN) }))
}
fn small(e: &El) -> Option<i32> {
    e.as_i64().and_then(|i| i32::try_from(i).ok())
}
impl Target<'_> {
    fn subtype(&self) -> Res<u8> {
        let Some(e) = self.sub else { return Ok(0) };
        if !e.is_num() {
            return err(4341108, format!("For BinData, $convert's 'subtype' argument must be a number, but is {}", type_name(e.t)));
        }
        match small(&e) {
            None => err(4341106, "In $convert, numeric 'subtype' argument is not an integer"),
            Some(i @ (0..=9 | 128..=255)) => Ok(i as u8),
            Some(i) => err(4341107, format!("In $convert, numeric value for 'subtype' does not correspond to a BinData type: {i}")),
        }
    }
}
/// Reads the other arguments of $convert in MongoDB's order. `arg` gives their values.
fn settings<'a>(to: u8, arg: impl Fn(usize) -> Res<V<'a>>) -> Res<How> {
    let mut how = How::to(to);
    let given = |i: usize| arg(i).map(|v| (!v.is_nullish()).then_some(v));
    if let Some(v) = given(BASE)? {
        how.base = match small(&v.el()) {
            Some(b @ (2 | 8 | 10 | 16)) => Some(b as u32),
            Some(_) => return err(3501301, "In $convert, 'base' argument is not a valid base"),
            None => return err(3501300, "In $convert, 'base' argument is not an integer"),
        };
    }
    let text = |v: &V, name: &str, code: i32| match v.t {
        STR => Ok(v.el().text().into_owned()),
        t => err(code, format!("$convert requires that '{name}' be a string, found: {} with value {}", type_name(t), show(&v.el()))),
    };
    if let Some(v) = given(FORMAT)? {
        let s = text(&v, "format", 4341114)?;
        how.format = Some(Format::named(&s).ok_or_else(|| fault(4341125, format!("Invalid 'format' argument for $convert: {s}")))?);
    }
    if let Some(v) = given(ORDER)? {
        let s = text(&v, "byteOrder", 9130001)?;
        how.big = match &s[..] {
            "little" => false,
            "big" => true,
            _ => return err(9130002, format!("Invalid 'byteOrder' argument for $convert: {s}")),
        };
    }
    Ok(how)
}

// ---- types ----

/// The name of a type as a value, which need not be written for each document.
fn type_text(t: u8) -> V<'static> {
    static NAMES: std::sync::LazyLock<Vec<Vec<u8>>> = std::sync::LazyLock::new(|| (0..=255).map(|t| V::str(type_name(t)).b.into_owned()).collect());
    V { t: STR, b: Bytes::Borrowed(&NAMES[t as usize]) }
}
/// The upper or lower half of a timestamp.
fn half(f: &Call, v: &V, code: i32, shift: u32) -> Res<V<'static>> {
    match v.t {
        TS => Ok(V::i64((rd64(&v.b) >> shift) as u32 as i64)),
        _ if v.is_nullish() => Ok(V::null()),
        // the space is MongoDB's
        t => err(code, format!(" Argument to {} must be a timestamp, but is {}", f.name(), type_name(t))),
    }
}

// ---- new values ----

fn read_oid(op: &'static Op, e: &El) -> Res<Ex> {
    if e.t != DOC || !is_empty(e.v) {
        return err(PARSE, "$createObjectId only accepts the empty object as argument. To convert a value to an ObjectId, use $toObjectId.");
    }
    Ok(Call::new(op, vec![]).fold())
}
/// Reads the arguments of an operator that takes none.
fn nothing(op: &'static Op, e: &El, msg: &str, code: i32) -> Res<Ex> {
    if e.t != DOC && e.t != ARRAY {
        return err(10065, format!("invalid parameter: expected an object ({})", op.name));
    }
    if is_empty(e.v) { Ok(Call::new(op, vec![]).fold()) } else { err(code, msg) }
}
fn uuid() -> V<'static> {
    thread_local! {
        /// Random bytes for the next ones, as asking the system for few or for many takes about as long.
        static POOL: RefCell<([u8; 256], usize)> = const { RefCell::new(([0; 256], 256)) };
    }
    crate::work::vary();
    let mut b = POOL.with_borrow_mut(|(pool, used)| {
        if *used == pool.len() {
            (*pool, *used) = (random_bytes(), 0);
        }
        *used += 16;
        <[u8; 16]>::try_from(&pool[*used - 16..*used]).unwrap_or_default()
    });
    b[6] = b[6] & 0x0F | 0x40;
    b[8] = b[8] & 0x3F | 0x80;
    let mut o = vec![16, 0, 0, 0, UUID];
    o.extend_from_slice(&b);
    V::own(BIN, o)
}

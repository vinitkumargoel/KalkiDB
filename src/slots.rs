//! Which of MongoDB's two engines runs a $group. The newer one ("slots") takes the first $group of a pipeline when it can
//! also run all stages before it. The answers differ a little: see `acc`.
use crate::acc_parse::fixed;
use crate::agg::Stage;
use crate::bson::*;
use crate::err::*;
use std::cell::Cell;

/// Operators that keep an expression out of the newer engine, unless they have a constant value.
const OLD: &[&str] = &[
    "$toBool",
    "$toInt",
    "$toLong",
    "$toDouble",
    "$toDecimal",
    "$toString",
    "$toDate",
    "$type",
    "$bitNot",
    "$bitAnd",
    "$bitOr",
    "$bitXor",
    "$sum",
    "$avg",
    "$min",
    "$max",
    "$stdDevPop",
    "$stdDevSamp",
    "$split",
    "$replaceOne",
    "$replaceAll",
    "$arrayElemAt",
    "$first",
    "$last",
    "$firstN",
    "$lastN",
    "$minN",
    "$maxN",
    "$size",
    "$slice",
    "$indexOfArray",
    "$map",
    "$filter",
    "$reduce",
    "$allElementsTrue",
    "$mergeObjects",
    "$getField",
    "$setField",
    "$unsetField",
    "$convert",
    "$binarySize",
    "$median",
    "$percentile",
    "$toHashedIndexKey",
    "$function",
];

/// Does an expression read anything?
fn reads(e: &El) -> bool {
    match e.t {
        STR => e.str_bytes().starts_with(b"$"),
        DOC | ARRAY => e.items().any(|x| x.key != b"$literal" && reads(&x)),
        _ => false,
    }
}
fn new(e: &El) -> bool {
    let old = |x: &El| e.t == DOC && x.key.first() == Some(&b'$') && OLD.iter().any(|o| o.as_bytes() == x.key) && reads(x);
    !matches!(e.t, DOC | ARRAY) || e.items().all(|x| x.key == b"$literal" || !old(&x) && new(&x))
}
/// Only the expressions of a match matter.
fn new_match(e: &El) -> bool {
    e.items().all(|x| match x.key {
        b"$expr" => new(&x),
        b"$jsonSchema" => false,
        _ => !matches!(x.t, DOC | ARRAY) || new_match(&x),
    })
}
/// Is this $match a lookup of one document by its id?
fn by_id(e: &El) -> bool {
    let mut i = e.items();
    let first = i.next().filter(|x| x.key == b"_id");
    first.is_some_and(|x| x.t != REGEX && (x.t != DOC || iter(x.v).all(|y| y.key == b"$eq" || y.key.first() != Some(&b'$')))) && i.next().is_none()
}
fn new_accs<'a>(mut l: impl Iterator<Item = El<'a>>) -> bool {
    l.all(|f| f.items().all(|a| !matches!(a.key, b"$median" | b"$percentile" | b"$accumulator") && new(&a)))
}
/// Can the newer engine run the pipeline up to and including its first $group?
pub fn reaches(p: &El) -> bool {
    let mut sorts = true;
    for (i, s) in p.items().enumerate() {
        let Some(e) = s.items().next() else { return false };
        let ok = match e.key {
            b"$match" => new_match(&e) && !(i == 0 && by_id(&e)),
            b"$sort" => sorts,
            b"$limit" | b"$skip" | b"$project" | b"$addFields" | b"$set" | b"$unset" | b"$replaceRoot" | b"$replaceWith" => {
                sorts = false;
                new(&e)
            }
            b"$lookup" => {
                sorts = true;
                get(e.v, b"localField").is_some() && get(e.v, b"pipeline").is_none()
            }
            b"$group" => return e.items().next().is_some() && get(e.v, b"_id").is_some_and(|k| new(&k)) && new_accs(e.items().filter(|x| x.key != b"_id")),
            b"$bucket" => return get(e.v, b"groupBy").is_some_and(|k| new(&k)) && get(e.v, b"output").is_none_or(|o| new_accs(o.items())),
            b"$sortByCount" => return new(&e),
            b"$count" => return true,
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    false
}
thread_local!(static READING: Cell<bool> = const { Cell::new(false) });
/// Does the newer engine run the expression that is being read?
pub fn reading() -> bool {
    READING.get()
}
/// Reads a stage that the newer engine runs, or not.
pub fn stage<T>(slots: bool, f: impl FnOnce() -> T) -> T {
    let was = READING.replace(slots);
    let t = f();
    READING.set(was);
    t
}
/// Marks the accumulators of a parsed pipeline that the newer engine runs, and checks their constants as it does.
pub fn mark(p: &El, v: &mut [Stage]) -> Res<()> {
    let Some(Stage::Group(_, accs)) = v.iter_mut().find(|s| matches!(s, Stage::Group(..))) else { return Ok(()) };
    if !reaches(p) {
        return Ok(());
    }
    for a in accs {
        a.slots = true;
        if a.n.as_ref().is_some_and(fixed) {
            a.limit(&V::null())?;
        }
    }
    Ok(())
}
/// The error of an operator in the words of the newer engine. Those that both word alike stay as they are.
#[cold]
pub fn reworded(op: &str, e: Err) -> Err {
    let has = |s: &str| e.msg.contains(s);
    let (code, msg) = match (op, e.code) {
        ("$concat", 16702) => (7158201, "$concat supports only strings".into()),
        ("$strcasecmp", 16007) => (7158200, "$toUpper input type is not supported".into()),
        ("$toLower" | "$toUpper", 16007) => (7158200, format!("{op} input type is not supported")),
        ("$strLenCP", 34471) => (5155900, "$strLenCP requires a string argument".into()),
        ("$strLenBytes", 34473) => (5155800, "$strLenBytes requires a string argument".into()),
        ("$substrBytes", 16007) => (5155608, "$substrBytes: string expression could not be resolved to a string".into()),
        ("$substrBytes", 16034 | 50752) => (5155603, "Starting index must be non-negative numeric type".into()),
        ("$substrBytes", 16035) => (5155602, "Length must be a numeric type".into()),
        ("$substrBytes", 28656) => (5155604, "Invalid range: starting index is a UTF-8 continuation byte".into()),
        ("$substrBytes", 28657) => (5155605, "Invalid range: ending index is a UTF-8 continuation character".into()),
        ("$substrCP", 16007) => (5155708, "$substrCP: string expression could not be resolved to a string".into()),
        ("$substrCP", 34450 | 34451) => (5155700, "$substrCP: starting index must be numeric type representable as a 32-bit integral value".into()),
        ("$substrCP", 34452 | 34453) => (5155702, "$substrCP: length must be numeric type representable as a 32-bit integral value".into()),
        ("$substrCP", 34454) => (5155703, "$substrCP: length must be a non-negative integer".into()),
        ("$substrCP", 34455) => (5155701, "$substrCP: starting index must be a non-negative integer".into()),
        ("$indexOfBytes" | "$indexOfCP", 40091 | 40093) => (7158007, format!("{op} string must resolve to a string or null")),
        ("$indexOfBytes" | "$indexOfCP", 40092 | 40094) => (if has("found: null") || has("found: missing") { 7158008 } else { 7158009 }, format!("{op} substring must resolve to a string")),
        ("$indexOfBytes" | "$indexOfCP", 40096 | 40097) => {
            let (what, at) = if has("integral starting") || has("nonnegative starting") { ("start", 0) } else { ("end", 2) };
            let wrong = if e.code == 40096 { "resolve to a number" } else { "be positive" };
            (7158003 + at + (e.code - 40096), format!("{op} {what} index must {wrong}"))
        }
        ("$trim" | "$ltrim" | "$rtrim", 50699) => (5156302, format!("{op} input expression must be a string")),
        ("$trim" | "$ltrim" | "$rtrim", 50700) => (5156303, format!("{op} chars expression must be a string if provided")),
        ("$regexMatch" | "$regexFind" | "$regexFindAll", 51104) => (5073401, format!("{op}: input must be of type string")),
        ("$regexMatch" | "$regexFind" | "$regexFindAll", 51105) => (5126601, format!("{op}: regex pattern must have either string or BSON RegEx type")),
        ("$regexMatch" | "$regexFind" | "$regexFindAll", 51106) => (5126603, format!("{op}: regex flags must have either string or null type")),
        ("$regexMatch" | "$regexFind" | "$regexFindAll", 51107) => (5126605, format!("{op}: regex options cannot be specified in both BSON RegEx and 'options' field")),
        ("$regexMatch" | "$regexFind" | "$regexFindAll", 51111) => (5073402, e.msg.replacen(&format!(" in {op}"), "", 1)),
        ("$bsonSize", 31393) => (7158301, "$bsonSize requires a document input".into()),
        _ => return e,
    };
    Err { code, msg, ..e }
}

//! Which of MongoDB's two engines runs which part of a pipeline. The newer one ("slots") takes the first stages if there is
//! a $group or a simple $lookup among them. The answers differ a little: see `acc` for the accumulators. Expressions
//! give the same there, but their errors have other codes.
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
const GROUPS: &[&[u8]] = &[b"$group", b"$bucket", b"$sortByCount", b"$count"];
/// How many stages at the start of a pipeline the newer engine runs.
fn span(p: &El) -> usize {
    let (mut sorts, mut grouped, mut n) = (true, false, 0);
    for (i, s) in p.items().enumerate() {
        let Some(e) = s.items().next() else { return n };
        let ok = match e.key {
            b"$match" => new_match(&e) && !(i == 0 && by_id(&e)),
            b"$sort" | b"$limit" | b"$skip" if grouped => false,
            b"$sort" => sorts,
            b"$limit" | b"$skip" | b"$project" | b"$addFields" | b"$set" | b"$unset" | b"$replaceRoot" | b"$replaceWith" => {
                sorts = false;
                new(&e)
            }
            b"$lookup" => {
                sorts = true;
                get(e.v, b"localField").is_some() && get(e.v, b"pipeline").is_none()
            }
            b"$group" => e.items().next().is_some() && get(e.v, b"_id").is_some_and(|k| new(&k)) && new_accs(e.items().filter(|x| x.key != b"_id")),
            b"$bucket" => get(e.v, b"groupBy").is_some_and(|k| new(&k)) && get(e.v, b"output").is_none_or(|o| new_accs(o.items())),
            b"$sortByCount" => new(&e),
            b"$count" => true,
            _ => false,
        };
        if !ok {
            return n;
        }
        if GROUPS.contains(&e.key) || e.key == b"$lookup" {
            (n, grouped) = (i + 1, grouped || e.key != b"$lookup");
        } else if n > 0 {
            n = i + 1;
        }
        // these two end with a $sort
        if matches!(e.key, b"$bucket" | b"$sortByCount") {
            return n;
        }
    }
    n
}
/// Can the newer engine run the pipeline up to and including its first $group?
fn reaches(p: &El) -> bool {
    p.items().position(|s| s.items().next().is_some_and(|e| GROUPS.contains(&e.key))).is_some_and(|i| i < span(p))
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

thread_local! {
    /// Are the expressions being read those of a stage that the newer engine runs?
    static READING: Cell<bool> = const { Cell::new(false) };
}
/// Calls `read` with a place for the number of the stage that is being read; `can` says whether the newer engine may run it.
pub fn reading<T>(p: &El, can: bool, read: impl FnOnce(&dyn Fn(usize)) -> T) -> T {
    let n = if can { span(p) } else { 0 };
    let was = READING.get();
    let t = read(&|i| READING.set(i < n));
    READING.set(was);
    t
}
pub fn on() -> bool {
    READING.get()
}

/// Errors of expressions: the code in the older engine, and code and text in the newer one, where {} is the operator.
const ERRORS: &[(i32, i32, &str)] = &[
    (40386, 5153200, "$arrayToObject requires an array input"),
    (40398, 5153201, "Input to $arrayToObject should be either an array or object"),
    (40396, 5153202, "$arrayToObject requires a consistent input format. Expected an array"),
    (40395, 5153204, "$arrayToObject requires an array of key-value pairs, where the key must be of type string"),
    (40397, 5153206, "$arrayToObject requires an array of size 2 arrays"),
    (4940400, 5153207, "Key field cannot contain an embedded null byte"),
    (40391, 5153208, "$arrayToObject requires a consistent input format. Expected an object"),
    (40392, 5153211, "$arrayToObject requires an object keys of 'k' and 'v'. Found incorrect number of keys"),
    (40393, 5153212, "$arrayToObject requires an object with keys 'k' and 'v'."),
    (40394, 5153213, "$arrayToObject requires an object with keys 'k' and 'v', where the value of 'k' must be of type string"),
    (4940401, 5153214, "Key field cannot contain an embedded null byte"),
    (40390, 5153215, "$objectToArray requires an object input"),
    (34435, 7158002, "$reverseArray argument must be an array"),
    (40081, 5153700, "$in requires an array as a second argument"),
    (34443, 7157711, "$range only supports numeric types for start"),
    (34445, 7157712, "$range only supports numeric types for end"),
    (34447, 7157713, "$range only supports numeric types for step"),
    (34444, 7157714, "$range start argument cannot be represented as a 32-bit integer"),
    (34446, 7157715, "$range end argument cannot be represented as a 32-bit integer"),
    (34448, 7157716, "$range step argument cannot be represented as a 32-bit integer"),
    (34449, 7157717, "$range requires a non-zero step value"),
    (28664, 7158000, "$concatArrays only supports arrays"),
    (17043, 7158101, "All operands of {} must be arrays."),
    (17047, 7158101, "All operands of {} must be arrays."),
    (17048, 7158101, "All operands of {} must be arrays."),
    (17049, 7158101, "All operands of {} must be arrays."),
    (17044, 7158100, "All operands of {} must be arrays."),
    (17046, 7158100, "All operands of {} must be arrays."),
    (17042, 7158100, "All operands of {} must be arrays."),
    (17041, 7158300, "$anyElementTrue's argument must be an array"),
    (34468, 5156500, "All operands of $zip must be array expressions."),
    (2942504, 7158001, "$sortArray input argument must be an array"),
    (721213, 11274612, "{} input argument must be an array"),
    (721217, 11274612, "{} input argument must be an array"),
    (721211, 11274611, "{} input argument must be an array"),
    (721215, 11274611, "{} input argument must be an array"),
    (721210, 1127469, "{} requires 'n' to be an integer"),
    (721214, 1127469, "{} requires 'n' to be an integer"),
    (721212, 11274610, "{} requires a non-negative integer for the n argument"),
    (721216, 11274610, "{} requires a non-negative integer for the n argument"),
    (40066, 7158303, "$switch could not find a matching branch for an input, and no default was specified."),
];
/// An error of an operator as the newer engine words it.
#[cold]
pub fn reworded(op: &str, e: Err) -> Err {
    if let Some((code, msg)) = crate::date_slots::reworded(op, &e) {
        return Err { code, msg, ..e };
    }
    let Some((_, code, text)) = ERRORS.iter().find(|x| x.0 == e.code) else { return of_text(op, e) };
    // it looks at one part after the other, each with a code of its own
    let less = match (e.code, e.msg.rsplit(':').next().map(str::trim)) {
        (40397, Some("0")) => 3,
        (40397, Some("1")) => 1,
        (40392, Some("0")) => 2,
        (40392, Some("1")) => 1,
        _ => 0,
    };
    Err { code: code - less, msg: text.replace("{}", op), ..e }
}
/// The same for operators on text, some of which share a code. Those that both engines word alike stay as they are.
fn of_text(op: &str, e: Err) -> Err {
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
        _ => return of_numbers(op, e),
    };
    Err { code, msg, ..e }
}
/// The same for operators on numbers.
fn of_numbers(op: &str, e: Err) -> Err {
    let numeric = || format!("{op} only supports numeric types");
    let place = || format!("{op} requires \"place\" argument to be an integer between -20 and 100");
    let (code, msg) = match (op, e.code) {
        ("$abs", 28680) => (7157701, e.msg),
        ("$abs", 28765) => (7157700, numeric()),
        ("$ceil", 28765) => (7157702, numeric()),
        ("$floor", 28765) => (7157703, numeric()),
        ("$exp", 28765) => (7157704, numeric()),
        ("$ln", 28765) => (7157705, numeric()),
        ("$ln", 28766) => (7157706, format!("{op}'s argument must be a positive number")),
        ("$log10", 28765) => (7157707, numeric()),
        ("$log10", 28761) => (7157708, format!("{op}'s argument must be a positive number")),
        ("$sqrt", 28765) => (7157709, numeric()),
        ("$sqrt", 28714) => (7157710, e.msg),
        ("$sin" | "$cos" | "$tan" | "$asin" | "$acos" | "$acosh" | "$atanh", 28765) => (7157802, format!("{op} supports only numeric types")),
        ("$sin" | "$cos" | "$tan" | "$asin" | "$acos" | "$acosh" | "$atanh", 50989) => {
            let range = e.msg.rsplit(" in ").next().unwrap_or_default().replace(',', ", ");
            (7157803, format!("Cannot apply {op}, value must be in {range}"))
        }
        (_, 28765) => (7157800, format!("{op} supports only numeric types")),
        ("$atan2", 51044 | 51045) => (7157801, format!("{op} supports only numeric types")),
        ("$sigmoid" | "$multiply", 14) => (7157721, "only numbers are allowed in an $multiply expression".into()),
        ("$add", 14) => (7157723, "only numbers and dates are allowed in an $add expression".into()),
        ("$add", 16612) => (7157722, e.msg),
        ("$subtract", 14) => {
            let text = "Only numbers and dates are allowed in an $subtract expression. To subtract a number from a date, the date must be the first argument.";
            (7157720, text.into())
        }
        ("$divide", 2) => (4848401, e.msg),
        ("$divide", 14) => (7157719, numeric()),
        ("$mod", 16610 | 5733415) => (4848403, e.msg),
        ("$mod", 16611) => (7157718, numeric()),
        ("$pow", 28762 | 28763) => (5154200, numeric()),
        ("$pow", 28764) => (5154201, "$pow cannot raise 0 to a negative exponent".into()),
        ("$round" | "$trunc", 51081) => (5155300, numeric()),
        ("$round" | "$trunc", 51082 | 51083 | 31109 | 16004) => (5155301, place()),
        ("$round" | "$trunc", 51080) => (5155302, format!("Invalid conversion to long during {op}.")),
        _ => return e,
    };
    Err { code, msg, ..e }
}

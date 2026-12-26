//! Which of MongoDB's two engines runs a $group. The newer one ("slots") takes the first $group of a pipeline when it can
//! also run all stages before it. The answers differ a little: see `acc`.
use crate::acc_parse::fixed;
use crate::agg::Stage;
use crate::bson::*;
use crate::err::*;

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
fn reaches(p: &El) -> bool {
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
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    false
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

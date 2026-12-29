//! Reading filter documents, as commands give them, into the tree that is matched.
use crate::types::show;
use crate::types::bson::key_str;
use super::*;

thread_local! {
    /// May the filter being read have a $where? If not, why.
    static WHERE: Cell<Option<&'static str>> = const { Cell::new(Some(NO_WHERE)) };
}
/// How many names a path in a filter may have.
const MAX_PARTS: usize = 180;
pub const NO_WHERE: &str = "$where is not allowed in this context";
fn with_where<T>(why: Option<&'static str>, f: impl FnOnce() -> T) -> T {
    let old = WHERE.replace(why);
    let r = f();
    WHERE.set(old);
    r
}
fn where_of(e: &El) -> Res<Func> {
    if let Some(why) = WHERE.get() {
        return bad(why);
    }
    match e.t {
        STR | CODE if e.str_bytes().is_empty() => bad("code for $where cannot be empty"),
        STR | CODE => Func::predicate(key_str(e.str_bytes())?),
        CODEWS => err(4649201, "$where no longer supports deprecated BSON type CodeWScope"),
        _ => bad("$where got bad type"),
    }
}
/// The filter of a command that reads or changes one collection: the only kind that may have a $where.
pub fn parse_filter(f: &[u8]) -> Res<M> {
    with_where(None, || parse_query(f))
}
/// A filter for a place that cannot order documents by distance, and so takes no $near.
pub fn parse(f: &[u8]) -> Res<M> {
    let m = unordered(level(f, true)?)?;
    if m.has_text() { bad("$text is not allowed in this context") } else { Ok(m) }
}
pub fn unordered(m: M) -> Res<M> {
    orderless(&m).map(|_| m)
}
pub fn orderless(m: &M) -> Res<()> {
    if m.has_near() {
        return err(
            5626500,
            "$geoNear, $near, and $nearSphere are not allowed in this context, as these operators require sorting geospatial data. If you do not need sort, consider using $geoWithin instead. Check out https://dochub.mongodb.org/core/near-sort-operation and https://dochub.mongodb.org/core/nearSphere-sort-operationfor more details.",
        );
    }
    Ok(())
}
/// Refuses a $near.
pub fn unordered_too(m: &M) -> Res<()> {
    if m.has_near() { unordered(m.clone()).map(|_| ()) } else { Ok(()) }
}
/// The filter of a $match, which takes a $text.
pub fn parse_match(f: &[u8]) -> Res<M> {
    unordered(one_order(level(f, true)?, false)?)
}
/// The filter of a query, which may have one $near or one $text.
pub fn parse_query(f: &[u8]) -> Res<M> {
    one_order(level(f, true)?, true)
}
fn one_order(m: M, near: bool) -> Res<M> {
    /// Counts the $near that every result must meet; any other is an error.
    fn nears(m: &M) -> Res<usize> {
        match m {
            M::Near(_) => Ok(1),
            M::And(v) => v.iter().map(nears).sum(),
            M::Or(v) if v.len() == 1 => nears(&v[0]),
            m if m.has_near() => bad("geo $near must be top-level expr"),
            _ => Ok(0),
        }
    }
    if m.texts() > 1 {
        return bad("Too many text expressions");
    }
    if near && m.has_text() && m.has_near() {
        return bad("text and geoNear not allowed in same query");
    }
    if near && nears(&m)? > 1 { bad("Too many geoNear expressions") } else { Ok(m) }
}
/// Operators that stand where a field name could; $expr and others only work on whole documents.
const PLAIN: [&str; 12] = ["$and", "$or", "$nor", "$_internalSchemaXor", "$expr", "$comment", "$sampleRate", "$alwaysTrue", "$alwaysFalse", "$jsonSchema", "$where", "$text"];
fn level(f: &[u8], top: bool) -> Res<M> {
    let mut v = vec![];
    for e in iter(f) {
        let k = key_str(e.key)?;
        if !k.starts_with('$') || matches!(k, "$ref" | "$id" | "$db") {
            let path = Path::new(k);
            if path.segs.len() > MAX_PARTS {
                return err(5729100, "FieldPath is too long");
            }
            field(path, &e, &mut v)?;
            continue;
        }
        match k {
            "$expr" | "$sampleRate" | "$where" | "$text" if !top => return bad(format!("{k} can only be applied to the top-level document")),
            "$and" => v.extend(list(&e, top)?),
            "$or" => v.push(one_of(list(&e, top)?)),
            "$nor" => {
                let all = M::Or(list(&e, top)?);
                if all.has_text() {
                    return bad("text expression not allowed in nor");
                }
                v.push(M::Not(Box::new(all)));
            }
            // Mongoose passes it on
            "$_internalSchemaXor" => {
                let mut all = list(&e, top)?;
                v.push(if all.len() == 1 { all.remove(0) } else { M::Xor(all) });
            }
            "$expr" => v.push(M::Expr(Box::new(expr::folding("Failed to optimize expression", || expr::parse(&e))?))),
            "$comment" => {}
            "$sampleRate" => match e.as_f64() {
                _ if !e.is_num() => return bad("argument to $sampleRate must be a numeric type"),
                r if (0.0..=1.0).contains(&r) => v.push(M::Sample(r)),
                _ => return bad("numeric argument to $sampleRate must be in [0, 1]"),
            },
            "$alwaysTrue" | "$alwaysFalse" => {
                if whole(&e).or_else(|m| err(PARSE, m))? != 1 {
                    return err(PARSE, format!("{k} must be an integer value of 1"));
                }
                if k == "$alwaysFalse" {
                    v.push(M::False);
                }
            }
            "$jsonSchema" if e.t == DOC => v.push(M::Schema(Box::new(collation::under(None, || schema::parse(e.v, true))?))),
            "$jsonSchema" => return err(TYPE, "$jsonSchema must be an object"),
            "$where" => v.push(M::Where(where_of(&e)?)),
            "$text" => v.push(M::Text(std::sync::Arc::new(Find::parse(&e)?))),
            "$not" => return bad("unknown top level operator: $not. If you are trying to negate an entire expression, use $nor."),
            _ => return bad(format!("unknown top level operator: {k}. If you have a field name that starts with a '$' symbol, consider using $getField or $setField.")),
        }
    }
    Ok(match v.len() {
        0 => M::True,
        1 => v.pop().unwrap(),
        _ => M::And(v),
    })
}
/// An $or, which is an $in when it only lists values of one field.
fn one_of(v: Vec<M>) -> M {
    let value = |m: &M| match m {
        M::Path(_, P::Cmp(Cmp::Eq, v)) => v.t != ARRAY,
        M::Path(_, P::Regex(..)) => true,
        _ => false,
    };
    let same = |m: &M| matches!((m, &v[0]), (M::Path(p, _), M::Path(q, _)) if p == q);
    if v.len() < 2 || !v.iter().all(|m| value(m) && same(m)) {
        return M::Or(v);
    }
    let (mut vals, mut res, mut path) = (vec![], vec![], None);
    for m in v {
        match m {
            M::Path(p, P::Cmp(_, v)) => {
                vals.push(v);
                path = Some(p);
            }
            M::Path(p, P::Regex(r, v)) => {
                res.push(*r);
                vals.push(v);
                path = Some(p);
            }
            _ => {}
        }
    }
    M::Path(path.unwrap(), among(vals, res))
}
/// One of these values. They have to be in order, because many are searched by halves.
pub fn among(mut vals: Vec<V<'static>>, res: Vec<Regex>) -> P {
    vals.sort_by(|a, b| a.el().cmp(&b.el()));
    vals.dedup_by(|a, b| a.el().same(&b.el()));
    P::In(vals, res)
}
fn list(e: &El, top: bool) -> Res<Vec<M>> {
    let k = key_str(e.key)?;
    if e.t != ARRAY {
        return bad(format!("{k} argument must be an array"));
    }
    if is_empty(e.v) {
        return bad(format!("{k} argument must be a non-empty array"));
    }
    iter(e.v).map(|x| if x.t == DOC { level(x.v, top) } else { bad(format!("{k} argument's entries must be objects")) }).collect()
}
/// What a condition on a path can begin with.
const OPS: [&[u8]; 24] = [
    b"$eq",
    b"$lt",
    b"$lte",
    b"$gt",
    b"$gte",
    b"$ne",
    b"$in",
    b"$nin",
    b"$exists",
    b"$mod",
    b"$type",
    b"$size",
    b"$all",
    b"$elemMatch",
    b"$regex",
    b"$options",
    b"$bitsAllSet",
    b"$bitsAllClear",
    b"$bitsAnySet",
    b"$bitsAnyClear",
    b"$geoWithin",
    b"$geoIntersects",
    b"$near",
    b"$nearSphere",
];
/// Whether a document holds operators. One with $ref and $id is a reference, so a value.
pub fn is_ops(e: &El) -> bool {
    dollar(e) && !(get(e.v, b"$ref").is_some() && get(e.v, b"$id").is_some())
}
fn dollar(e: &El) -> bool {
    e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$"))
}
/// Where part of a reference is enough to be a value.
fn is_ops_loose(e: &El) -> bool {
    dollar(e) && !iter(e.v).any(|x| matches!(x.key, b"$ref" | b"$id" | b"$db"))
}
/// A regular expression, and the value itself.
pub fn regex_of(e: &El) -> Res<(Regex, V<'static>)> {
    let i = nul(e.v).unwrap();
    let (p, o) = (&e.v[..i], &e.v[i + 1..e.v.len() - 1]);
    let (p, o) = (key_str(p)?, key_str(o)?);
    if let Some(c) = o.chars().find(|c| !"imsux".contains(*c)) {
        return err(51108, format!(" invalid flag in regex options: {c}"));
    }
    let r = Regex::new(p, o).or_else(|m| err(51091, format!("Regular expression is invalid: {m}")))?;
    Ok((r, V::new(REGEX, e.v)))
}
/// The path holds the value, or something that matches it when it is a regular expression.
fn value(path: Path, e: &El, v: &mut Vec<M>) -> Res<()> {
    let p = if e.t == REGEX {
        let (r, val) = regex_of(e)?;
        P::Regex(Box::new(r), val)
    } else if e.t == UNDEF {
        return bad("cannot compare to undefined");
    } else {
        P::Cmp(Cmp::Eq, V::new(e.t, e.v))
    };
    v.push(M::Path(path, p));
    Ok(())
}
fn field(path: Path, e: &El, v: &mut Vec<M>) -> Res<()> {
    if !is_ops(e) {
        return value(path, e, v);
    }
    for x in iter(e.v) {
        let k = key_str(x.key)?;
        let cmp = |c| P::Cmp(c, V::new(x.t, x.v));
        let not = |p| M::Not(Box::new(M::Path(path.clone(), p)));
        let p = match k {
            "$eq" | "$ne" | "$gt" | "$gte" | "$lt" | "$lte" if x.t == UNDEF => return bad("cannot compare to undefined"),
            "$eq" => cmp(Cmp::Eq),
            "$gt" | "$gte" | "$lt" | "$lte" => {
                if x.t == REGEX {
                    return bad(format!("Can't have RegEx as arg to non-equality predicate over field '{}'.", path.s));
                }
                cmp(match k {
                    "$gt" => Cmp::Gt,
                    "$gte" => Cmp::Gte,
                    "$lt" => Cmp::Lt,
                    _ => Cmp::Lte,
                })
            }
            "$ne" => {
                if x.t == REGEX {
                    return bad("Can't have regex as arg to $ne.");
                }
                v.push(not(cmp(Cmp::Eq)));
                continue;
            }
            "$in" | "$nin" => {
                if x.t != ARRAY {
                    return bad(format!("{k} needs an array"));
                }
                if x.v.len() > 1 << 16 {
                    // the values, and what the plans make of them
                    work::keep(x.v.len() * 24);
                    work::check()?;
                }
                let (mut vals, mut res) = (vec![], vec![]);
                for i in iter(x.v) {
                    if i.t == REGEX {
                        let (r, val) = regex_of(&i)?;
                        res.push(r);
                        vals.push(val);
                    } else if is_ops(&i) {
                        return bad("cannot nest $ under $in");
                    } else if i.t == UNDEF {
                        return bad("Cannot insert undefined into InListData");
                    } else {
                        vals.push(V::new(i.t, i.v));
                    }
                }
                let p = among(vals, res);
                if k == "$nin" {
                    v.push(not(p));
                    continue;
                }
                p
            }
            "$exists" => {
                if !x.truthy() {
                    v.push(not(P::Exists));
                    continue;
                }
                P::Exists
            }
            "$type" => {
                let mut ts = vec![];
                let items: Vec<El> = if x.t == ARRAY { iter(x.v).collect() } else { vec![x] };
                for i in &items {
                    match i.as_str() {
                        Some("number") => ts.extend([DOUBLE, I32, I64, DEC]),
                        Some(s) => ts.push(type_code(s).map_or_else(|| bad(format!("Unknown type name alias: {s}")), Ok)?),
                        None if !i.is_num() => return err(TYPE, "type must be represented as a number or a string"),
                        None => match i.as_i64() {
                            Some(-1) => ts.push(MINKEY),
                            Some(n @ (1..=19 | 127)) => ts.push(n as u8),
                            Some(0) => return bad("Invalid numerical type code: 0. Instead use {$exists:false}."),
                            _ => return bad(format!("Invalid numerical type code: {}", show::general(i.as_f64(), 6))),
                        },
                    }
                }
                if ts.is_empty() {
                    return err(PARSE, format!("{} must match at least one type", path.s));
                }
                P::Type(ts)
            }
            "$size" => P::Size(count(&x).or_else(|m| bad(format!("Failed to parse $size. {m}")))?),
            "$mod" => {
                if x.t != ARRAY {
                    return bad("malformed mod, needs to be an array");
                }
                let mut v = [0; 2];
                let mut it = iter(x.v);
                for (n, w) in v.iter_mut().zip(["divisor", "remainder"]) {
                    let Some(e) = it.next() else { return bad("malformed mod, not enough elements") };
                    if !e.is_num() {
                        return bad(format!("malformed mod, {w} not a number"));
                    }
                    *n = truncated(&e).or_else(|m| bad(format!("malformed mod, {w} value is invalid :: caused by :: {m}")))?;
                }
                if it.next().is_some() {
                    return bad("malformed mod, too many elements");
                }
                let [d, r] = v;
                if d == 0 {
                    return bad("divisor cannot be 0");
                }
                P::Mod(d, r)
            }
            "$regex" => {
                let o = match get(e.v, b"$options") {
                    None => "",
                    Some(o) if o.t == STR => key_str(o.str_bytes())?,
                    _ => return bad("$options has to be a string"),
                };
                match x.t {
                    REGEX if get(e.v, b"$options").is_some() && x.v[x.v.len() - 2] != 0 => {
                        let first = iter(e.v).find(|x| matches!(x.key, b"$regex" | b"$options")).is_some_and(|x| x.key == b"$options");
                        return err(if first { 51074 } else { 51075 }, "options set in both $regex and $options");
                    }
                    REGEX if o.is_empty() => {
                        let (r, val) = regex_of(&x)?;
                        P::Regex(Box::new(r), val)
                    }
                    REGEX | STR => {
                        let src = if x.t == STR { x.str_bytes() } else { &x.v[..nul(x.v).unwrap()] };
                        let b = [src, b"\0", o.as_bytes(), b"\0"].concat();
                        if src.contains(&0) {
                            return bad("Regular expression cannot contain an embedded null byte");
                        }
                        let (r, val) = regex_of(&El { t: REGEX, key: b"", v: &b })?;
                        P::Regex(Box::new(r), val)
                    }
                    _ => return bad("$regex has to be a string"),
                }
            }
            "$options" => {
                if get(e.v, b"$regex").is_none() {
                    return bad("$options needs a $regex");
                }
                continue;
            }
            "$not" => {
                let mut inner = vec![];
                match x.t {
                    REGEX => field(path.clone(), &x, &mut inner)?,
                    DOC => match iter(x.v).next() {
                        None => return bad("$not argument must be a non-empty object"),
                        Some(y) if !dollar(&x) || matches!(y.key, b"$ref" | b"$id" | b"$db") => return bad(format!("unknown operator: {}", key_str(y.key)?)),
                        _ => field(path.clone(), &x, &mut inner)?,
                    },
                    _ => return bad("$not argument must be a regex or an object"),
                }
                v.push(M::Not(Box::new(M::And(inner))));
                continue;
            }
            "$all" => {
                if x.t != ARRAY {
                    return bad("$all needs an array");
                }
                if is_empty(x.v) {
                    v.push(M::False);
                }
                let deep = |i: &El| i.t == DOC && iter(i.v).next().is_some_and(|y| y.key == b"$elemMatch");
                let first = iter(x.v).next().is_some_and(|i| deep(&i));
                for i in iter(x.v) {
                    if first && !deep(&i) {
                        return bad("$all/$elemMatch has to be consistent");
                    }
                    if !first && is_ops_loose(&i) && iter(i.v).next().is_some_and(|y| OPS.contains(&y.key)) {
                        return bad("no $ expressions in $all");
                    }
                    match iter(i.v).next() {
                        Some(m) if first && m.t == DOC => v.push(M::Path(path.clone(), P::Elem(Box::new(elem(&m)?)))),
                        Some(_) if first => return bad("$elemMatch needs an Object"),
                        _ => value(path.clone(), &i, v)?,
                    }
                }
                continue;
            }
            "$elemMatch" => {
                if x.t != DOC {
                    return bad("$elemMatch needs an Object");
                }
                P::Elem(Box::new(elem(&x)?))
            }
            "$bitsAllSet" | "$bitsAllClear" | "$bitsAnySet" | "$bitsAnyClear" => P::Bits(Box::new(Bits { mask: Bits::mask(&path.s, &x)?, set: k.ends_with("Set"), all: k.starts_with("$bitsAll") })),
            "$geoWithin" | "$within" | "$geoIntersects" => {
                // alone among a field's operators
                let mut ops = iter(e.v);
                let other = if ops.next().is_some_and(|f| f.key == x.key) { ops.next() } else { Some(x) };
                let p = P::Geo(Box::new(geo::query(&x, k != "$geoIntersects")?), k != "$geoIntersects");
                if let Some(o) = other {
                    return bad(format!("can't parse extra field: {}: {}", key_str(o.key)?, show::json(&o)));
                }
                p
            }
            "$near" | "$nearSphere" | "$geoNear" => {
                v.push(M::Near(Box::new(Near::parse(path, e)?)));
                return Ok(());
            }
            "$where" => return bad("$where cannot be applied to a field"),
            _ => return bad(format!("unknown operator: {k}")),
        };
        v.push(M::Path(path.clone(), p));
    }
    Ok(())
}

/// A decimal that is a whole number of 64 bits.
pub(super) fn dec_whole(e: &El) -> Option<i64> {
    Dec::read(e.v).to_i64().filter(|x| x.1).map(|x| x.0)
}
/// A whole number that fits 64 bits, or why it is not one.
pub fn whole(e: &El) -> Result<i64, String> {
    let shown = || format!("{}: {}", String::from_utf8_lossy(e.key), show::json(e));
    let d = e.as_f64();
    match e.t {
        I32 | I64 => Ok(e.as_i64().unwrap_or(0)),
        DOUBLE if d.is_nan() => Err(format!("Expected an integer, but found NaN in: {}", shown())),
        DEC => dec_whole(e).ok_or_else(|| format!("Cannot represent as a 64-bit integer: {}", shown())),
        DOUBLE if truncated(e).is_err() => Err(format!("Cannot represent as a 64-bit integer: {}", shown())),
        DOUBLE if d.fract() != 0.0 => Err(format!("Expected an integer: {}", shown())),
        DOUBLE => Ok(d as i64),
        _ => Err(format!("Expected a number in: {}", shown())),
    }
}
/// A whole number from 0 to the largest of 32 bits.
pub(super) fn count(e: &El) -> Result<i64, String> {
    let n = whole(e)?;
    if i32::try_from(n).is_err() {
        return Err(format!("Cannot represent {}: {} in an int", String::from_utf8_lossy(e.key), show::json(e)));
    }
    natural(e, n)
}
pub(super) fn natural(e: &El, n: i64) -> Result<i64, String> {
    if n < 0 { Err(format!("Expected a non-negative number in: {}: {}", String::from_utf8_lossy(e.key), show::json(e))) } else { Ok(n) }
}
pub(super) fn truncated(e: &El) -> Result<i64, &'static str> {
    if e.is_int() {
        return Ok(e.as_i64().unwrap_or(0));
    }
    let d = e.as_f64();
    match d {
        _ if !d.is_finite() => Err("Unable to coerce NaN/Inf to integral type"),
        -9223372036854775808.0..9223372036854775808.0 => Ok(d as i64),
        _ => Err("Out of bounds coercing to integral value"),
    }
}

/// What $elemMatch asks of an item.
pub fn elem(x: &El) -> Res<M> {
    if iter(x.v).next().is_some_and(|f| is_ops_loose(x) && !PLAIN.iter().any(|p| p.as_bytes() == f.key)) {
        let mut inner = vec![];
        field(Path::this(), x, &mut inner)?;
        return Ok(M::And(inner));
    }
    Ok(M::And(vec![M::Path(Path::this(), P::Type(vec![DOC, ARRAY])), level(x.v, false)?]))
}

/// The same in a projection, where less is allowed.
pub fn elem_shown(x: &El) -> Res<M> {
    if iter(x.v).any(|f| f.key == b"$where") {
        return bad(NO_WHERE);
    }
    if iter(x.v).any(|f| f.key == b"$jsonSchema") {
        return err(QUERY_FEATURE_NOT_ALLOWED, "$jsonSchema is not allowed in this context");
    }
    unordered(elem(x)?)
}

/// What $pull takes: a value, a condition on the items (true: also on the items of those that are arrays), or one on
/// the fields of those that are documents.
pub fn item(e: &El) -> Res<(M, bool)> {
    if e.t == DOC && !iter(e.v).next().is_some_and(|f| OPS.contains(&f.key)) {
        plain(e)?;
        return Ok((M::And(vec![M::Path(Path::this(), P::Type(vec![DOC])), level(e.v, true)?]), false));
    }
    if e.t == UNDEF {
        // a filter can't look for one
        return Ok((M::Path(Path::this(), P::Cmp(Cmp::Eq, V::new(e.t, e.v))), false));
    }
    let mut v = vec![];
    field(Path::this(), e, &mut v)?;
    Ok((unordered(M::And(v))?, e.t == DOC || e.t == REGEX))
}
/// Refuses what cannot be asked about a part of a document.
pub fn plain(f: &El) -> Res<()> {
    for e in iter(f.v) {
        match e.key {
            b"$expr" | b"$jsonSchema" => return err(QUERY_FEATURE_NOT_ALLOWED, format!("{} is not allowed in this context", key_str(e.key)?)),
            b"$where" | b"$text" => return bad(format!("{} is not allowed in this context", key_str(e.key)?)),
            b"$and" | b"$or" | b"$nor" | b"$_internalSchemaXor" => iter(e.v).try_for_each(|x| plain(&x))?,
            _ => {}
        }
    }
    Ok(())
}

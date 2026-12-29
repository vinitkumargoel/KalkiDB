//! Errors of the operators on dates in the words of MongoDB's newer engine, see `slots`.
use crate::types::bson::*;
use crate::language::date_ops::check;
use crate::base::err::*;
use crate::language::expr::Ctx;
use crate::language::ops::Call;
use crate::language::slots;

/// Operators, the code in the older engine, text that must be in its message, and the code and message in the newer one.
/// {} is the operator, and {'} the argument that the older message names.
type Row = (&'static [&'static str], i32, &'static str, i32, &'static str);
const PARTS: &[&str] =
    &["$year", "$month", "$dayOfMonth", "$hour", "$minute", "$second", "$millisecond", "$dayOfWeek", "$dayOfYear", "$week", "$isoWeek", "$isoWeekYear", "$isoDayOfWeek"];
const ADDS: &[&str] = &["$dateAdd", "$dateSubtract"];
const ERRORS: &[Row] = &[
    (PARTS, 40517, "", 5157902, "{} parameter 'timezone' must be a string"),
    (&["$dateToString"], 16006, "", 4997901, "{} parameter 'date' must be coercible to date"),
    (&["$dateToString"], 18533, "", 4997903, "{} parameter 'format' must be a string"),
    (&["$dateToString"], 40517, "", 4997907, "{} parameter 'timezone' must be a string"),
    (&["$dateToString"], 40485, "", 4997908, "{} parameter 'timezone' must be a valid timezone"),
    (&["$dateToParts"], 16006, "", 7157915, "{} date must have the format of a date"),
    (&["$dateToParts"], 40517, "", 7157912, "{} timezone must be a string"),
    (&["$dateToParts"], 40485, "", 7157913, "{} timezone must be a valid timezone"),
    (&["$dateToParts"], 40521, "", 7157914, "{} iso8601 must be a boolean"),
    (&["$dateFromParts"], 40515, "", 7157917, "{'} must evaluate to an integer"),
    (&["$dateFromParts"], 40523, "", 7157916, "{'} must evaluate to an integer in the range 1 to 9999"),
    (&["$dateFromParts"], 31095, "", 7157916, "{'} must evaluate to an integer in the range 1 to 9999"),
    (&["$dateFromParts"], 31034, "", 7157916, "{'} must evaluate to a value in the range [-32768, 32767]"),
    (&["$dateFromParts"], 40517, "", 7157918, "'timezone' must evaluate to a string"),
    (&["$dateFromString"], 40684, "", 4997803, "{} requires that 'format' be a string"),
    (&["$dateFromString"], 40517, "", 4997807, "{} parameter 'timezone' must be a string"),
    (&["$dateFromString"], 40485, "", 4997808, "{} parameter 'timezone' must be a valid timezone"),
    (ADDS, 5166403, "", 7157904, "{} must have startDate argument convertable to date"),
    (ADDS, 5439013, "", 7157905, "{} expects unit argument of type string"),
    (ADDS, PARSE, "unknown time unit", 7157906, "{} expects a valid time unit"),
    (ADDS, 5166405, "", 7157907, "invalid {} 'amount' argument value"),
    (ADDS, 40517, "", 7157902, "{} expects timezone argument of type string"),
    (ADDS, 40485, "", 7157903, "{} expects a valid timezone"),
    (&["$dateDiff"], 40517, "", 7157919, "{} parameter 'timezone' must be a string"),
    (&["$dateDiff"], 40485, "", 7157920, "{} parameter 'timezone' must be a valid timezone"),
    (&["$dateDiff"], 5166307, "'startDate'", 7157921, "{} parameter 'startDate' must be coercible to date"),
    (&["$dateDiff"], 5166307, "", 7157922, "{} parameter 'endDate' must be coercible to date"),
    (&["$dateDiff"], 5439013, "", 7157923, "{} parameter 'unit' must be a string"),
    (&["$dateDiff"], PARSE, "unknown time unit", 7157924, "{} parameter 'unit' must be a valid time unit"),
    (&["$dateDiff"], 5439015, "", 7157925, "{} parameter 'startOfWeek' must be a string"),
    (&["$dateDiff"], 5439016, "", 7157926, "{} parameter 'startOfWeek' must be a valid day of the week"),
    (&["$dateTrunc"], 40517, "", 7157930, "{} parameter 'timezone' must be a string"),
    (&["$dateTrunc"], 40485, "", 7157931, "{} parameter 'timezone' must be a valid timezone"),
    (&["$dateTrunc"], 5166307, "", 7157932, "{} parameter 'date' must be coercible to date"),
    (&["$dateTrunc"], 5439013, "", 7157935, "{} parameter 'unit' must be a string"),
    (&["$dateTrunc"], PARSE, "unknown time unit", 7157936, "{} parameter 'unit' must be a valid time unit"),
    (&["$dateTrunc"], 5439015, "", 7157943, "{} parameter 'startOfWeek' must be a string"),
    (&["$dateTrunc"], 5439016, "", 7157944, "{} parameter 'startOfWeek' must be a valid day of the week"),
    (&["$dateTrunc"], 5439017, "", 7157940, "{} parameter 'binSize' must be coercible to a positive 64-bit integer"),
    (&["$dateTrunc"], 5439018, "", 7157940, "{} parameter 'binSize' must be coercible to a positive 64-bit integer"),
    (&["$tsSecond"], 5687301, "", 7157900, "{} expects argument of type timestamp"),
    (&["$tsIncrement"], 5687302, "", 7157901, "{} expects argument of type timestamp"),
];
/// The error of an operator in the other words, if it has some.
pub fn reworded(op: &str, e: &Err) -> Option<(i32, String)> {
    if e.code == 16006 && PARTS.contains(&op) {
        return Some((5157904, format!("{} parameter 'date' must be coercible to date", &op[1..])));
    }
    let row = ERRORS.iter().find(|r| r.1 == e.code && r.0.contains(&op) && e.msg.contains(r.2))?;
    let named = e.msg.split('\'').nth(1).unwrap_or("");
    Some((row.3, row.4.replace("{}", op).replace("{'}", &format!("'{named}'"))))
}

/// The order in which the newer engine looks at the arguments, after it saw that none is null.
const ORDER: &[(&[&str], &[usize])] = &[
    (PARTS, &[1, 0]),
    (&["$dateToString"], &[0, 2, 1]),
    (&["$dateToParts"], &[1, 2, 0]),
    (&["$dateFromString"], &[1, 2]),
    (ADDS, &[3, 0, 1, 2]),
    (&["$dateDiff"], &[3, 0, 1, 2, 4]),
    (&["$dateTrunc"], &[2, 0, 1, 4, 3]),
];
fn runs(f: &Call) -> bool {
    f.slots && !slots::on()
}
/// The newer engine takes an empty name of a time zone for UTC in these.
pub fn no_name_is_utc(f: &Call, v: &El) -> bool {
    runs(f) && v.t == STR && v.str_bytes().is_empty() && (PARTS.contains(&f.name()) || matches!(f.name(), "$dateToString" | "$dateFromParts" | "$dateTrunc"))
}
/// If something was wrong or null: what the newer engine makes of it, if it runs this.
#[inline]
pub fn settle<'a>(f: &'a Call, c: &Ctx<'a>, r: Res<V<'a>>) -> Res<V<'a>> {
    if !f.slots || r.as_ref().is_ok_and(|v| !v.is_nullish()) || !runs(f) { r } else { again(f, c, r) }
}
/// The value of an argument, if it was given.
fn given<'a>(f: &'a Call, c: &Ctx<'a>, i: usize) -> Res<Option<V<'a>>> {
    f.has(i).then(|| f.args[i].eval(c)).transpose()
}
#[cold]
fn again<'a>(f: &'a Call, c: &Ctx<'a>, r: Res<V<'a>>) -> Res<V<'a>> {
    let op = f.name();
    let Some((_, order)) = ORDER.iter().find(|o| o.0.contains(&op)) else { return again_parts(f, c, r) };
    let of = |i: usize| given(f, c, i);
    if PARTS.contains(&op) && f.has(1) && f.constant(1).is_some_and(|v| v.is_nullish()) {
        return err(5157900, format!("{op} parameter 'timezone' must be a string"));
    }
    if op == "$dateToParts" {
        for i in *order {
            match of(*i)? {
                Some(v) if v.is_nullish() => return Ok(V::null()),
                Some(v) => check(op, *i, &v.el())?,
                None => {}
            }
        }
        return r;
    }
    let texts = op == "$dateFromString";
    let date = of(0)?.unwrap_or(V::null());
    if date.is_nullish() && matches!(op, "$dateToString" | "$dateFromString") {
        return Ok(match of(if texts { 4 } else { 3 })? {
            Some(v) if v.t == MISSING && texts => of(3)?.unwrap_or(v),
            v => v.unwrap_or(V::null()),
        });
    }
    if texts && date.t != STR && f.has(3) {
        return f.args[3].eval(c);
    }
    let (unit, monday) = if op == "$dateDiff" { (2, 4) } else { (1, 3) };
    let weeks = matches!(op, "$dateDiff" | "$dateTrunc");
    for i in *order {
        if of(*i)?.is_some_and(|v| v.is_nullish()) && !(weeks && *i == monday) {
            return Ok(V::null());
        }
    }
    if weeks && of(monday)?.is_some_and(|v| v.is_nullish()) {
        // no first day of the week is only seen after the unit
        return check(op, unit, &of(unit)?.unwrap_or(V::null()).el()).map(|()| V::null());
    }
    let mut unknown = false;
    for i in *order {
        let Some(v) = of(*i)? else { continue };
        if no_name_is_utc(f, &v.el()) && *i == order[0] {
            continue;
        }
        match check(op, *i, &v.el()) {
            Err(e) if e.code == 40485 && PARTS.contains(&op) => unknown = true,
            Err(_) if unknown => return err(5157903, format!("{op} parameter 'timezone' must be a valid timezone")),
            Err(e) if op == "$dateToString" && *i == 1 => return format_error(f, e),
            r => r?,
        }
    }
    r
}
fn format_error<'a>(f: &Call, e: Err) -> Res<V<'a>> {
    match (f.constant(1).is_some(), e.code) {
        (true, 18533) => err(4997902, "$dateToString parameter 'format' must be a string"),
        (false, 18535 | 18536) => err(4997904, "$dateToString parameter 'format' must be a valid format"),
        _ => Err(e),
    }
}
/// $dateFromParts: the kinds of the parts, the kind of the zone, then what is null, and then the rest.
fn again_parts<'a>(f: &'a Call, c: &Ctx<'a>, r: Res<V<'a>>) -> Res<V<'a>> {
    let mut none = false;
    for i in 1..f.args.len() {
        match given(f, c, i)? {
            Some(v) if v.is_nullish() => none = true,
            Some(v) => check(f.name(), i, &v.el())?,
            None => {}
        }
    }
    match given(f, c, 0)? {
        Some(v) if v.t == MISSING => none = true,
        Some(v) if v.t != STR => return err(7157918, "'timezone' must evaluate to a string"),
        _ => {}
    }
    if none { Ok(V::null()) } else { r }
}

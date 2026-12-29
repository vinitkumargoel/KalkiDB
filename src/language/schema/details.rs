//! Why a document does not meet the conditions of a validator, of which $jsonSchema is one.
use super::explain::{Details, MAX_CONSIDERED, NEVER, always, array, considered, item, matching, strings, titles};
use super::parse;
use crate::base::err::*;
use crate::language::{expr, query};
use crate::types::bson::*;

/// One condition of a filter: its operator, the operand, the path if it is about a field, and the filter that is just this.
struct Part<'a> {
    op: &'a str,
    arg: El<'a>,
    path: &'a str,
    filter: Vec<u8>,
}
impl Part<'_> {
    fn holds(&self, d: &[u8]) -> bool {
        query::parse(&self.filter).is_ok_and(|m| m.matches(d))
    }
}
fn field_parts<'a>(path: &'a str, e: &El<'a>, v: &mut Vec<Part<'a>>) {
    if !query::is_ops(e) {
        v.push(Part { op: if e.t == REGEX { "$regex" } else { "$eq" }, arg: *e, path, filter: doc(|o| o.raw(e.t, path.as_bytes(), e.v)) });
        return;
    }
    for x in iter(e.v).filter(|x| !matches!(x.key, b"$options" | b"$comment")) {
        let filter = doc(|o| {
            let at = o.begin_el(DOC, path.as_bytes());
            iter(e.v).filter(|y| y.key == x.key || x.key == b"$regex" && y.key == b"$options").for_each(|y| o.el(&y));
            o.end(at);
        });
        v.push(Part { op: key_str(x.key).unwrap_or(""), arg: x, path, filter });
    }
}
fn parts(f: &[u8]) -> Vec<Part<'_>> {
    let mut v = vec![];
    for e in iter(f) {
        match key_str(e.key).unwrap_or("") {
            "$comment" => {}
            k if k.starts_with('$') => v.push(Part { op: k, arg: e, path: "", filter: doc(|o| o.el(&e)) }),
            k => field_parts(k, &e, &mut v),
        }
    }
    v
}
/// Explains several conditions that must all hold.
fn all(v: &[Part], d: &[u8], fits: bool, o: &mut Details) {
    match v {
        [p] => part(p, d, fits, o),
        _ => clauses("$and", v.len(), |i| v[i].holds(d) == fits, |i, o| part(&v[i], d, fits, o), fits, o),
    }
}
fn clauses(op: &str, n: usize, pick: impl Fn(usize) -> bool, f: impl Fn(usize, &mut Details), fits: bool, o: &mut Details) {
    o.str("operatorName", op);
    array(o, if fits { "clausesSatisfied" } else { "clausesNotSatisfied" }, |o, k| {
        for i in (0..n).filter(|&i| pick(i)) {
            item(o, k, |o| {
                o.i32("index", i as i32);
                let at = o.begin_el(DOC, b"details");
                f(i, o);
                o.end(at);
            });
        }
    });
}
/// Explains why a condition holds (fits) or not.
fn part(p: &Part, d: &[u8], fits: bool, o: &mut Details) {
    match p.op {
        "$and" | "$or" | "$nor" => {
            let v: Vec<&[u8]> = iter(p.arg.v).map(|x| x.v).collect();
            let want = fits != (p.op == "$nor");
            let holds = |i: usize| query::parse(v[i]).is_ok_and(|m| m.matches(d));
            clauses(p.op, v.len(), |i| holds(i) == want, |i, o| all(&parts(v[i]), d, want, o), want, o);
        }
        "$_internalSchemaXor" => {
            let v: Vec<&[u8]> = iter(p.arg.v).map(|x| x.v).collect();
            let hits: Vec<usize> = (0..v.len()).filter(|&i| query::parse(v[i]).is_ok_and(|m| m.matches(d))).collect();
            o.str("operatorName", p.op);
            match hits.len() {
                0 => array(o, "schemasNotSatisfied", |o, k| v.iter().for_each(|x| item(o, k, |o| all(&parts(x), d, false, o)))),
                1 => o.str("reason", "exactly one subschema matched"),
                _ => {
                    o.str("reason", "more than one subschema matched");
                    matching(o, hits.into_iter());
                }
            }
        }
        "$not" => {
            let mut v = vec![];
            field_parts(p.path, &p.arg, &mut v);
            o.str("operatorName", "$not");
            let at = o.begin_el(DOC, b"details");
            all(&v, d, !fits, o);
            o.end(at);
        }
        "$jsonSchema" => {
            let whole = El { t: DOC, key: b"", v: d };
            match parse(p.arg.v, true) {
                Ok(s) if s.never && !fits => always(p.arg.v, o),
                Ok(s) if !fits => {
                    o.str("operatorName", p.op);
                    titles(o, p.arg.v);
                    s.explain(p.arg.v, &whole, "schemaRulesNotSatisfied", o);
                }
                _ => {
                    o.str("operatorName", p.op);
                    o.str("reason", "schema matched");
                }
            }
        }
        "$expr" => {
            o.str("operatorName", p.op);
            specified(o, p);
            match expr::parse(&p.arg).and_then(|e| e.eval(&expr::Ctx::new(d)).map(V::owned)) {
                Ok(v) => {
                    o.str("reason", if fits { "expression did match" } else { "expression did not match" });
                    let t = if v.t == MISSING { NULL } else { v.t };
                    if o.keep(v.b.len()) {
                        o.raw(t, b"expressionResult", &v.b);
                    }
                }
                Err(e) => {
                    o.str("reason", "failed to evaluate aggregation expression");
                    let at = o.begin_el(DOC, b"details");
                    failure(&e, o);
                    o.end(at);
                }
            }
        }
        _ => leaf(p, d, fits, o),
    }
}
/// The condition as the validator has it.
fn specified(o: &mut Details, p: &Part) {
    if !o.bare && o.keep(p.filter.len()) {
        o.doc("specifiedAs", &p.filter);
    }
}
fn failure(e: &Err, o: &mut Details) {
    o.i32("code", e.code);
    o.str("codeName", &code_text(e.code));
    o.str("errmsg", &e.msg);
}
fn leaf(p: &Part, d: &[u8], fits: bool, o: &mut Details) {
    o.str("operatorName", p.op);
    specified(o, p);
    if p.op == "$exists" {
        o.str("reason", if fits == p.arg.truthy() { "path does exist" } else { "path does not exist" });
        return;
    }
    if p.op == "$all" && p.arg.t == ARRAY && is_empty(p.arg.v) {
        o.str("reason", NEVER);
        return;
    }
    // the values the condition looked at
    let whole = matches!(p.op, "$size" | "$all" | "$elemMatch");
    let (mut seen, mut many) = (vec![], false);
    query::Path::new(p.path).visit(d, &mut |e| {
        if e.t == ARRAY && !whole {
            many = true;
            seen.extend(iter(e.v).map(|x| V::new(x.t, x.v)));
        } else if e.t != MISSING {
            seen.push(V::new(e.t, e.v));
        }
    });
    if seen.is_empty() && !many {
        o.str("reason", "field was missing");
        return;
    }
    let mut kinds: Vec<&str> = seen.iter().map(|v| type_name(v.t)).collect();
    kinds.sort();
    kinds.dedup();
    let kinds = |o: &mut Details| match &kinds[..] {
        [] => {}
        [k] => o.str("consideredType", k),
        _ => strings(o, "consideredTypes", kinds.iter().map(|k| k.as_bytes())),
    };
    let expected: &[&str] = match p.op {
        "$mod" => &["decimal", "double", "int", "long"],
        "$regex" => &["regex", "string", "symbol"],
        "$size" | "$elemMatch" => &["array"],
        k if k.starts_with("$bits") => &["binData", "decimal", "double", "int", "long"],
        _ => &[],
    };
    let mistyped = !fits && !expected.is_empty() && !seen.iter().any(|v| expected.contains(&type_name(v.t)));
    if mistyped {
        o.str("reason", "type did not match");
        kinds(o);
        match expected {
            [k] => o.str("expectedType", k),
            _ => strings(o, "expectedTypes", expected.iter().map(|k| k.as_bytes())),
        }
    } else {
        let (yes, no) = match p.op {
            "$in" | "$nin" => ("matching value found in array", "no matching value found in array"),
            "$type" => ("type did match", "type did not match"),
            "$mod" => ("$mod did evaluate to expected remainder", "$mod did not evaluate to expected remainder"),
            "$regex" => ("regular expression did match", "regular expression did not match"),
            "$size" => ("array length was equal to given size", "array length was not equal to given size"),
            "$all" => ("array did contain all specified values", "array did not contain all specified values"),
            "$elemMatch" => ("array did satisfy the child predicate", "array did not satisfy the child predicate"),
            k if k.starts_with("$bits") => ("bitwise operator matched successfully", "bitwise operator failed to match"),
            _ => ("comparison succeeded", "comparison failed"),
        };
        o.str("reason", if fits != matches!(p.op, "$ne" | "$nin") { yes } else { no });
    }
    if many || seen.len() > 1 {
        if !o.bare {
            let cut = seen.len() > MAX_CONSIDERED;
            seen.truncate(MAX_CONSIDERED);
            if o.keep(seen.iter().map(|v| v.b.len() + 8).sum()) {
                o.raw(ARRAY, b"consideredValues", &V::array(seen).b);
            }
            if cut {
                o.bool("consideredValuesTruncated", true);
            }
        }
    } else {
        considered(o, &seen[0].el());
    }
    if p.op == "$type" {
        kinds(o);
    }
}

/// Why a document fails a validator, as MongoDB puts it into the `details` of error 121.
pub fn details(validator: &[u8], d: &[u8]) -> Vec<u8> {
    let parts = parts(validator);
    let whole = Details::write(false, |o| all(&parts, d, false, o));
    let less = || {
        Details::write(true, |o| {
            o.bool("truncated", true);
            all(&parts, d, false, o)
        })
    };
    whole.or_else(less).unwrap_or_else(|| doc(|o| o.str("note", "detailed error was too large")))
}

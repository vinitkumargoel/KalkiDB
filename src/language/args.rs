//! Reads the arguments that stages, accumulators and commands have in common.
use crate::base::err::*;
use crate::language::{expr::{self, Ex, SortSpec}, meta, project::names, query::Path};
use crate::types::{bson::*, show};

/// Checks the fields of a document a stage takes. Each is wanted as s text, o object, a array, b true or false, n number (with the
/// types as MongoDB lists them) or t anything; "!" after that says it must be there.
pub fn fields(at: &str, d: &[u8], want: &[(&str, &str)]) -> Res<()> {
    let name = |k: &str| if k.is_empty() { at.to_string() } else { format!("{at}.{k}") };
    for e in iter(d) {
        let k = key_str(e.key)?;
        let Some((_, t)) = want.iter().find(|w| w.0 == k) else { return err(IDL_UNKNOWN_FIELD, format!("BSON field '{}' is an unknown field.", name(k))) };
        single(&name(""), d, &e)?;
        let (ok, types) = match t.as_bytes()[0] {
            _ if matches!(e.t, NULL | UNDEF) => continue,
            b's' => (e.t == STR, " 'string'"),
            b'o' => (e.t == DOC, " 'object'"),
            b'a' => (e.t == ARRAY, " 'array'"),
            b'b' => (e.t == BOOL, " 'bool'"),
            b'n' => (e.is_num(), t[1..].trim_end_matches('!')),
            _ => continue,
        };
        if !ok {
            let types = if types.starts_with(' ') { types.to_string() } else { format!("s '[{types}]'") };
            return err(TYPE, format!("BSON field '{}' is the wrong type '{}', expected type{types}", name(k), type_name(e.t)));
        }
    }
    let there = |k: &str, t: &str| get(d, k.as_bytes()).is_some_and(|e| t.starts_with('t') || !matches!(e.t, NULL | UNDEF));
    match want.iter().find(|(k, t)| t.ends_with('!') && !there(k, t)) {
        Some((k, _)) => err(IDL_FAILED_TO_PARSE, format!("BSON field '{}' is missing but a required field", name(k))),
        None => Ok(()),
    }
}
/// Refuses a field that comes twice. A null doesn't count, it says the same as no field.
pub fn single(at: &str, d: &[u8], e: &El) -> Res<()> {
    let there = |x: &El| x.key == e.key && !matches!(x.t, NULL | UNDEF);
    if there(e) && iter(d).filter(there).count() > 1 { err(IDL_DUPLICATE_FIELD, format!("BSON field '{at}.{}' is a duplicate field", String::from_utf8_lossy(e.key))) } else { Ok(()) }
}
/// A list of texts. Nulls in it count as not there.
pub fn texts<'a>(at: &str, e: &El<'a>) -> Res<Vec<&'a str>> {
    let one = |x: El<'a>| x.as_str().map_or_else(|| err(TYPE, format!("BSON field '{at}.{}' is the wrong type '{}', expected type 'string'", String::from_utf8_lossy(x.key), type_name(x.t))), Ok);
    e.items().filter(|x| !matches!(x.t, NULL | UNDEF)).map(one).collect()
}
pub fn choice<'a>(at: &str, s: &'a str, all: &[&str]) -> Res<&'a str> {
    if all.contains(&s) { Ok(s) } else { bad(format!("Enumeration value '{s}' for field '{at}' is not a valid value.")) }
}
/// A path of field names.
pub fn path(s: &str) -> Res<Path> {
    names(s)?;
    Ok(Path::new(s))
}
/// The value of an expression that reads no document.
pub fn constant(e: &El) -> Res<Option<V<'static>>> {
    let x = expr::parse(e)?;
    if crate::language::acc_parse::fixed(&x) { x.run(EMPTY).map(Some) } else { Ok(None) }
}
/// Refuses a field to sort by that was there before.
pub fn once(v: &[(Path, bool)]) -> Res<()> {
    match v.split_last() {
        Some((n, before)) if before.iter().any(|b| b.0.s == n.0.s) => err(7472500, format!("$sort key must not contain duplicate keys (duplicate: '{}')", n.0.s)),
        _ => Ok(()),
    }
}
/// The fields to sort by.
pub fn sort_spec(e: &El) -> Res<SortSpec> {
    let mut v = vec![];
    for k in iter(e.v) {
        if k.t == DOC {
            let m = iter(k.v).next();
            let Some(m) = m.filter(|m| m.key == b"$meta") else { return err(17312, "$meta is the only expression supported by $sort right now") };
            if iter(k.v).count() > 1 {
                return err(PARSE, "Cannot have additional keys in a $meta sort specification");
            }
            v.push((meta::sort_path(&m)?, true));
            continue;
        }
        if k.key.starts_with(b"$_internal") {
            return err(5491300, format!("{}' is not allowed in user requests", key_str(k.key)?));
        }
        if !k.is_num() {
            return err(15974, format!("Illegal key in $sort specification: {}", shown_field(&k)));
        }
        let down = match k.whole() {
            1 => false,
            -1 => true,
            _ => return err(15975, "$sort key ordering must be 1 (for ascending) or -1 (for descending)"),
        };
        v.push((path(key_str(k.key)?)?, down));
        once(&v)?;
    }
    if v.len() > 32 {
        return err(13103, "too many compound keys");
    }
    Ok(v)
}
/// The variables a stage hands to a pipeline.
pub fn variables(e: Option<El>) -> Res<Vec<(String, Ex)>> {
    let one = |x: El| {
        let k = key_str(x.key)?;
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || !c.is_ascii();
        match k.chars().next() {
            None => return err(PARSE, "empty variable names are not allowed"),
            Some(c) if k != "CURRENT" && !c.is_ascii_lowercase() && c.is_ascii() => return err(PARSE, format!("'{k}' starts with an invalid character for a user variable name")),
            _ => {}
        }
        if let Some(c) = k.chars().find(|c| !word(*c)) {
            return err(PARSE, format!("'{k}' contains an invalid character for a variable name: '{c}'"));
        }
        Ok((k.to_string(), expr::parse(&x)?))
    };
    e.iter().flat_map(|l| l.items()).map(one).collect()
}
/// A field as messages show it.
pub fn shown_field(e: &El) -> String {
    format!("{}: {}", String::from_utf8_lossy(e.key), show::json(e))
}
/// Is this a path or an operator, and not just a value?
pub fn computed(e: &El) -> bool {
    e.as_str().is_some_and(|s| s.starts_with('$')) || e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$"))
}
/// A path a stage writes to.
pub fn place(p: &str) -> Res<Path> {
    Ok(Path { segs: expr::path_segs(p)?, s: p.into() })
}

//! $jsonSchema: its compiled form and matching, and the explanation of why a document fails a collection's validator.
use crate::bson::*;
use crate::dec::Dec;
use crate::err::*;
use crate::expr;
use crate::query::{self, Cmp, key_str};
use crate::regex::Regex;
use crate::work;

#[derive(Debug, Clone)]
pub struct Schema {
    /// Allowed types. A whole document has only one, which is then checked here already.
    types: Option<Vec<u8>>,
    /// At the top of a document: the types leave out "object".
    never: bool,
    rules: Vec<(&'static str, Rule)>,
}
#[derive(Debug, Clone)]
enum Rule {
    Cmp(Cmp, V<'static>),
    Multiple(V<'static>),
    Length(bool, i64),
    Pattern(Regex),
    Items(bool, i64),
    Unique,
    Each(Schema),
    List(Vec<Schema>),
    /// Items after the first n.
    Rest(usize, Option<Schema>),
    Fields(Vec<(Box<[u8]>, Schema)>),
    /// Patterns, names that `properties` has, and what the others must match.
    Other(Vec<(Regex, Schema)>, Vec<Box<[u8]>>, Option<Option<Schema>>),
    Required(Vec<Box<[u8]>>),
    Count(bool, i64),
    Needs(Vec<(Box<[u8]>, Need)>),
    All(Vec<Schema>),
    Any(Vec<Schema>),
    One(Vec<Schema>),
    Not(Schema),
    /// The values with fields in one order, encoded.
    Enum(Vec<Vec<u8>>),
    /// Encrypted, and of these types before.
    Encrypted(Option<Vec<u8>>),
}
/// Refuses names that no field can have.
fn whole_name(s: &[u8]) -> Res<()> {
    if s.contains(&0) { err(9867600, "Field name can't contain null bytes") } else { Ok(()) }
}
#[derive(Debug, Clone)]
enum Need {
    Names(Vec<Box<[u8]>>),
    Schema(Schema),
}

const NUM: &[u8] = &[DOUBLE, I32, I64, DEC];
/// Keywords in the order in which rules are read and reported; the types come last.
const KEYS: [&str; 31] = [
    "title",
    "description",
    "type",
    "bsonType",
    "encrypt",
    "encryptMetadata",
    "pattern",
    "maxLength",
    "minLength",
    "multipleOf",
    "maximum",
    "exclusiveMaximum",
    "minimum",
    "exclusiveMinimum",
    "minItems",
    "maxItems",
    "uniqueItems",
    "items",
    "additionalItems",
    "required",
    "properties",
    "patternProperties",
    "additionalProperties",
    "minProperties",
    "maxProperties",
    "dependencies",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "enum",
];

fn clip<'a>(s: &'a El) -> std::borrow::Cow<'a, str> {
    String::from_utf8_lossy(s.key)
}
fn wrong<T>(e: &El, what: &str) -> Res<T> {
    err(TYPE, format!("$jsonSchema keyword '{}' {what}", clip(e)))
}
fn unfit<T>(e: &El, what: &str) -> Res<T> {
    err(PARSE, format!("$jsonSchema keyword '{}' {what}", clip(e)))
}
/// Reads the types of `type` or `bsonType`.
fn types(e: &El) -> Res<Vec<u8>> {
    let one = [*e];
    let names: Vec<El> = match e.t {
        STR => one.to_vec(),
        ARRAY => iter(e.v).collect(),
        _ => return wrong(e, "must be either a string or an array of strings"),
    };
    if names.is_empty() {
        return unfit(e, "must name at least one type");
    }
    let mut out: Vec<u8> = vec![];
    for n in &names {
        if n.t != STR {
            return wrong(e, "array elements must be strings");
        }
        let s = n.as_str().unwrap_or("");
        let code = match (s, e.key) {
            ("number", _) => {
                out.extend(NUM);
                continue;
            }
            ("integer", _) => return err(PARSE, "$jsonSchema type 'integer' is not currently supported."),
            ("boolean", b"type") => Some(BOOL),
            (_, b"type") => type_code(s).filter(|t| matches!(*t, ARRAY | NULL | DOC | STR)),
            _ => type_code(s),
        };
        out.push(code.map_or_else(|| bad(format!("Unknown type name alias: {s}")), Ok)?);
    }
    for (i, n) in names.iter().enumerate() {
        if names.len() > 20 && i > 20 || names[..i].iter().any(|m| m.v == n.v) {
            return unfit(e, &format!("has duplicate value: {}", n.as_str().unwrap_or("")));
        }
    }
    Ok(out)
}
/// A length or a count.
fn size(e: &El) -> Res<i64> {
    let show = || format!("{}: {}", clip(e), if e.is_num() && e.as_f64().is_nan() { "nan".into() } else { expr::json(e) });
    if !e.is_num() {
        return err(PARSE, format!("Expected a number in: {}", show()));
    }
    let f = e.as_f64();
    if f.is_nan() {
        return err(PARSE, format!("Expected an integer, but found NaN in: {}", show()));
    }
    match e.as_i64() {
        Some(n) if n < 0 => err(PARSE, format!("Expected a non-negative number in: {}", show())),
        Some(n) => Ok(n),
        None if e.t == DOUBLE && f.abs() < 9.2e18 => err(PARSE, format!("Expected an integer: {}", show())),
        None => err(PARSE, format!("Cannot represent as a 64-bit integer: {}", show())),
    }
}
fn list(e: &El, top: bool) -> Res<Vec<Schema>> {
    if e.t != ARRAY {
        return wrong(e, "must be an array");
    }
    if is_empty(e.v) {
        return bad(format!("$jsonSchema keyword '{}' must be a non-empty array", clip(e)));
    }
    iter(e.v).map(|x| if x.t == DOC { parse(x.v, top) } else { wrong(e, &format!("must be an array of objects, but found an element of type {}", type_name(x.t))) }).collect()
}
/// The parts of `encrypt` and `encryptMetadata`. Returns the types the value had before.
fn encryption(e: &El) -> Res<Option<Vec<u8>>> {
    let k = clip(e);
    let mut had = None;
    for x in iter(e.v) {
        match x.key {
            b"bsonType" if e.key == b"encrypt" => had = Some(types(&x)?),
            b"algorithm" => match x.as_str() {
                Some("AEAD_AES_256_CBC_HMAC_SHA_512-Deterministic" | "AEAD_AES_256_CBC_HMAC_SHA_512-Random") => {}
                Some(s) => return bad(format!("Enumeration value '{s}' for field '{k}.algorithm' is not a valid value.")),
                None => return err(TYPE, format!("BSON field '{k}.algorithm' is the wrong type '{}', expected type 'string'", type_name(x.t))),
            },
            b"keyId" => match x.t {
                STR if x.str_bytes().starts_with(b"/") => {}
                STR => return err(51065, "JSONPointer must start with a '/'"),
                ARRAY => {
                    if let Some(y) = iter(x.v).find(|y| y.t != BIN) {
                        return err(51088, format!("Encryption schema 'keyId' array elements must have type BinData, found {}", type_name(y.t)));
                    }
                }
                _ => return err(51085, format!("Expected either string or array of UUID for EncryptSchemaKeyId, found {}", type_name(x.t))),
            },
            _ => return err(40415, format!("BSON field '{k}.{}' is an unknown field.", clip(&x))),
        }
    }
    Ok(had)
}
/// Distinct strings of a nonempty array.
fn names(e: &El) -> Vec<Box<[u8]>> {
    let mut v: Vec<Box<[u8]>> = iter(e.v).filter(|x| x.t == STR).map(|x| x.str_bytes().into()).collect();
    v.sort();
    v.dedup();
    v
}
/// A value's encoding with the fields of documents in one order, for comparisons that disregard it.
fn ordered(e: &El) -> Vec<u8> {
    fn sort(e: &El) -> V<'static> {
        if e.t != DOC && e.t != ARRAY {
            return V::new(e.t, e.v);
        }
        let mut v: Vec<El> = iter(e.v).collect();
        if e.t == DOC {
            v.sort_by_key(|x| x.key);
        }
        let mut o = vec![];
        let at = o.begin();
        for x in v {
            let y = sort(&x);
            o.raw(y.t, x.key, &y.b);
        }
        o.end(at);
        V::own(e.t, o)
    }
    let mut k = vec![];
    encode(&sort(e).el(), &mut k);
    k
}

/// Reads a schema. `top`: it is for whole documents, where rules on other types are not even read.
pub fn parse(d: &[u8], top: bool) -> Res<Schema> {
    let mut at: [Option<El>; KEYS.len()] = [None; KEYS.len()];
    for e in iter(d) {
        let k = key_str(e.key)?;
        match KEYS.iter().position(|x| *x == k && !k.is_empty()) {
            Some(i) if at[i].is_some() => return err(PARSE, format!("Duplicate $jsonSchema keyword: {k}")),
            Some(i) => at[i] = Some(e),
            None if matches!(k, "$ref" | "$schema" | "default" | "definitions" | "format" | "id") => return unfit(&e, "is not currently supported"),
            None => return err(PARSE, format!("Unknown $jsonSchema keyword: {k}")),
        }
    }
    let key = |k: &str| at[KEYS.iter().position(|x| *x == k).unwrap()];
    for k in ["title", "description"] {
        if let Some(e) = key(k).filter(|e| e.t != STR) {
            return wrong(&e, "must be of type string");
        }
    }
    if key("type").is_some() && key("bsonType").is_some() {
        return err(PARSE, "Cannot specify both $jsonSchema keywords 'type' and 'bsonType'");
    }
    let mut s = Schema { types: None, never: false, rules: vec![] };
    if let Some(e) = key("encrypt") {
        if e.t != DOC {
            return wrong(&e, "must be an object ");
        }
        if let Some(t) = key("type").or(key("bsonType")) {
            return unfit(&e, &format!("cannot be used in conjunction with '{}', 'encrypt' implies type 'bsonType::BinData'", clip(&t)));
        }
        s.types = Some(vec![BIN]);
        s.never = top;
    }
    if let Some(e) = key("encryptMetadata") {
        if e.t != DOC {
            return wrong(&e, "must be an object ");
        }
        if is_empty(e.v) {
            return unfit(&e, "cannot be an empty object ");
        }
        encryption(&e)?;
    }
    if let Some(e) = key("type").or(key("bsonType")) {
        let t = types(&e)?;
        s.never = top && !t.contains(&DOC);
        s.types = Some(t);
    }
    // Does a rule for these types matter here?
    let stated = s.types.clone().filter(|_| key("encrypt").is_none());
    let on = |t: &[u8]| !top && stated.as_ref().is_none_or(|s| s.iter().any(|x| t.contains(x)));
    let mut rules = vec![];
    let mut add = |yes: bool, k: &'static str, r: Rule| {
        if yes {
            rules.push((k, r));
        }
    };
    if let Some(e) = key("encrypt") {
        add(!top, "encrypt", Rule::Encrypted(encryption(&e)?));
    }
    if let Some(e) = key("pattern") {
        if e.t != STR {
            return wrong(&e, "must be a string");
        }
        if !top {
            if e.str_bytes().contains(&0) {
                return bad("Regular expression cannot contain an embedded null byte");
            }
            let r = Regex::new(key_str(e.str_bytes())?, "").or_else(|m| err(51091, format!("Regular expression is invalid: {m}")))?;
            add(on(&[STR]), "pattern", Rule::Pattern(r));
        }
    }
    for (k, max) in [("maxLength", true), ("minLength", false)] {
        if let Some(e) = key(k) {
            add(on(&[STR]), k, Rule::Length(max, size(&e)?));
        }
    }
    if let Some(e) = key("multipleOf") {
        if !e.is_num() {
            return wrong(&e, "must be a number");
        }
        if e.as_f64() <= 0.0 {
            return unfit(&e, "must have a positive value");
        }
        if !top && !e.as_f64().is_finite() {
            return bad(if e.as_f64().is_nan() { "divisor cannot be NaN" } else { "divisor cannot be infinite" });
        }
        add(on(NUM), "multipleOf", Rule::Multiple(V::new(e.t, e.v)));
    }
    for (k, x, open, shut) in [("maximum", "exclusiveMaximum", Cmp::Lt, Cmp::Lte), ("minimum", "exclusiveMinimum", Cmp::Gt, Cmp::Gte)] {
        let Some(e) = key(k) else {
            if key(x).is_some() {
                return err(PARSE, format!("$jsonSchema keyword '{k}' must be a present if {x} is present"));
            }
            continue;
        };
        if !e.is_num() {
            return wrong(&e, "must be a number");
        }
        let mut c = shut;
        if let Some(x) = key(x) {
            if x.t != BOOL {
                return wrong(&x, "must be a boolean");
            }
            c = if x.truthy() { open } else { shut };
        }
        add(on(NUM), k, Rule::Cmp(c, V::new(e.t, e.v)));
    }
    for (k, max) in [("minItems", false), ("maxItems", true)] {
        if let Some(e) = key(k) {
            add(on(&[ARRAY]), k, Rule::Items(max, size(&e)?));
        }
    }
    if let Some(e) = key("uniqueItems") {
        if e.t != BOOL {
            return wrong(&e, "must be a boolean");
        }
        add(on(&[ARRAY]) && e.truthy(), "uniqueItems", Rule::Unique);
    }
    let mut fixed = None;
    if let Some(e) = key("items") {
        match e.t {
            DOC => add(on(&[ARRAY]), "items", Rule::Each(parse(e.v, false)?)),
            ARRAY => {
                let one = |x: El| if x.t == DOC { parse(x.v, false) } else { wrong(&e, &format!("requires that each element of the array is an object, but found a {}", type_name(x.t))) };
                let v = iter(e.v).map(one).collect::<Res<Vec<_>>>()?;
                fixed = Some(v.len());
                add(on(&[ARRAY]), "items", Rule::List(v));
            }
            t => return wrong(&e, &format!("must be an array or an object, not {}", type_name(t))),
        }
    }
    if let Some(e) = key("additionalItems") {
        let s = match e.t {
            BOOL if e.truthy() => None,
            BOOL => Some(None),
            DOC => Some(Some(parse(e.v, false)?)),
            t => return wrong(&e, &format!("must be either an object or a boolean, but got a {}", type_name(t))),
        };
        if let (Some(n), Some(s)) = (fixed, s) {
            add(on(&[ARRAY]), "additionalItems", Rule::Rest(n, s));
        }
    }
    let on = |t: &[u8]| top || on(t);
    let required = match key("required") {
        None => vec![],
        Some(e) if e.t != ARRAY => return wrong(&e, &format!("must be an array, but found an element of type {}", type_name(e.t))),
        Some(e) if is_empty(e.v) => return unfit(&e, "cannot be an empty array"),
        Some(e) => {
            if let Some(x) = iter(e.v).find(|x| x.t != STR) {
                return wrong(&e, &format!("must be an array of strings, but found an element of type: {}", type_name(x.t)));
            }
            iter(e.v).try_for_each(|x| whole_name(x.str_bytes()))?;
            let v = names(&e);
            if v.len() != iter(e.v).count() {
                return unfit(&e, "array cannot contain duplicate values");
            }
            v
        }
    };
    let mut known = vec![];
    if let Some(e) = key("properties") {
        if e.t != DOC {
            return wrong(&e, "must be an object");
        }
        let mut v: Vec<(Box<[u8]>, Schema)> = vec![];
        for x in iter(e.v) {
            if x.t != DOC {
                return err(TYPE, format!("Nested schema for $jsonSchema property '{}' must be an object", clip(&x)));
            }
            v.push((x.key.into(), parse(x.v, false)?));
        }
        known = v.iter().map(|x| x.0.clone()).collect();
        known.sort();
        add(on(&[DOC]) && !v.is_empty(), "properties", Rule::Fields(v));
    }
    if key("patternProperties").is_some() || key("additionalProperties").is_some() {
        let mut v = vec![];
        if let Some(e) = key("patternProperties") {
            if e.t != DOC {
                return wrong(&e, "must be an object");
            }
            for x in iter(e.v) {
                if x.t != DOC {
                    return wrong(&e, &format!("has property '{}' which is not an object", clip(&x)));
                }
                let s = parse(x.v, false)?;
                v.push((Regex::new(key_str(x.key)?, "").or_else(|m| bad(format!("Invalid regular expression: {m}")))?, s));
            }
        }
        let other = match key("additionalProperties") {
            None => None,
            Some(e) if e.t == BOOL => (!e.truthy()).then_some(None),
            Some(e) if e.t == DOC => Some(Some(parse(e.v, false)?)),
            Some(e) => return wrong(&e, "must be an object or a boolean"),
        };
        add(on(&[DOC]) && (!v.is_empty() || other.is_some()), "patternProperties", Rule::Other(v, known, other));
    }
    add(on(&[DOC]) && !required.is_empty(), "required", Rule::Required(required));
    for (k, max) in [("minProperties", false), ("maxProperties", true)] {
        if let Some(e) = key(k) {
            add(on(&[DOC]), k, Rule::Count(max, size(&e)?));
        }
    }
    if let Some(e) = key("dependencies") {
        if e.t != DOC {
            return wrong(&e, "must be an object");
        }
        let mut v = vec![];
        for x in iter(e.v) {
            let name = clip(&x);
            let need = match x.t {
                DOC => Need::Schema(parse(x.v, top)?),
                ARRAY if is_empty(x.v) => return err(PARSE, format!("property '{name}' in $jsonSchema keyword 'dependencies' cannot be an empty array")),
                ARRAY => {
                    let mut seen: Vec<Box<[u8]>> = vec![];
                    let mut sorted = std::collections::HashSet::new();
                    for y in iter(x.v) {
                        if y.t != STR {
                            return err(TYPE, format!("array '{name}' in $jsonSchema keyword 'dependencies' can only contain strings, but found element of type: {}", type_name(y.t)));
                        }
                        whole_name(y.str_bytes())?;
                        if !sorted.insert(y.str_bytes()) {
                            return err(PARSE, format!("array '{name}' in $jsonSchema keyword 'dependencies' contains duplicate element: {}", y.as_str().unwrap_or("")));
                        }
                        seen.push(y.str_bytes().into());
                    }
                    Need::Names(seen)
                }
                _ => return err(TYPE, format!("property '{name}' in $jsonSchema keyword 'dependencies' must be either an object or an array")),
            };
            v.push((x.key.into(), need));
        }
        add(on(&[DOC]) && !v.is_empty(), "dependencies", Rule::Needs(v));
    }
    for (k, f) in [("allOf", Rule::All as fn(Vec<Schema>) -> Rule), ("anyOf", Rule::Any), ("oneOf", Rule::One)] {
        if let Some(e) = key(k) {
            add(true, k, f(list(&e, top)?));
        }
    }
    if let Some(e) = key("not") {
        if e.t != DOC {
            return wrong(&e, &format!("must be an object, but found an element of type {}", type_name(e.t)));
        }
        add(true, "not", Rule::Not(parse(e.v, top)?));
    }
    if let Some(e) = key("enum") {
        if e.t != ARRAY {
            return wrong(&e, &format!("must be an array, but found an element of type {}", type_name(e.t)));
        }
        if is_empty(e.v) {
            return unfit(&e, "cannot be an empty array");
        }
        let mut v: Vec<Vec<u8>> = iter(e.v).map(|x| ordered(&x)).collect();
        let n = v.len();
        v.sort();
        v.dedup();
        if v.len() < n {
            return unfit(&e, "array cannot contain duplicate values.");
        }
        add(true, "enum", Rule::Enum(v));
    }
    s.rules = rules;
    Ok(s)
}

/// Is a a multiple of b, both read as decimals?
fn multiple(a: &El, b: &El) -> bool {
    // digits and a power of ten; a double counts with 15 digits
    fn parts(e: &El) -> Option<(u128, i32)> {
        let f = e.as_f64();
        if !f.is_finite() {
            return None;
        }
        if e.is_int() {
            return Some((e.as_i64()?.unsigned_abs() as u128, 0));
        }
        if e.t == DEC {
            return match Dec::read(e.v) {
                Dec::Num { coef, exp, .. } => Some((coef, exp)),
                _ => None,
            };
        }
        let s = format!("{:.14e}", f.abs());
        let (m, x) = s.split_once('e')?;
        Some((m.replace('.', "").parse().ok()?, x.parse::<i32>().ok()? - 14))
    }
    let (Some((mut a, x)), Some((mut b, y))) = (parts(a), parts(b)) else { return false };
    if a == 0 || b == 0 {
        return a == 0 && b != 0;
    }
    for _ in x..y {
        // a multiple of b * 10^n has to end in n zeros
        if a % 10 != 0 {
            b = match b.checked_mul(10) {
                Some(b) => b,
                None => return false,
            };
        } else {
            a /= 10;
        }
    }
    a %= b;
    for _ in y..x {
        if a == 0 {
            break;
        }
        a = a * 10 % b;
    }
    a == 0
}
fn encrypted(e: &El, had: Option<&Vec<u8>>) -> bool {
    // subtype 6: a kind, 16 bytes of key id, the type the value had
    e.t == BIN && e.v[4] == 6 && had.is_none_or(|h| e.v.len() > 22 && matches!(e.v[5], 1 | 2) && h.contains(&e.v[22]))
}
fn long(e: &El) -> i64 {
    e.str_bytes().iter().filter(|b| **b & 0xC0 != 0x80).count() as i64
}
/// The first item equal to one before it.
fn twin<'a>(e: &El<'a>) -> Option<El<'a>> {
    let mut seen = std::collections::HashSet::new();
    iter(e.v).find(|x| !work::more(1 + x.v.len() / 16) || !seen.insert(ordered(x)))
}

impl Schema {
    /// Tests a value that is there.
    pub fn test(&self, e: &El) -> bool {
        !self.never && self.types.as_ref().is_none_or(|t| t.contains(&e.t)) && self.rules.iter().all(|r| r.1.test(e))
    }
    /// Roughly how many tests this makes.
    pub fn weight(&self) -> usize {
        1 + self
            .rules
            .iter()
            .map(|(_, r)| match r {
                Rule::Fields(v) => v.iter().map(|x| x.1.weight()).sum(),
                Rule::Each(s) | Rule::Not(s) => s.weight() * 2,
                Rule::All(v) | Rule::Any(v) | Rule::One(v) | Rule::List(v) => v.iter().map(Schema::weight).sum(),
                Rule::Rest(_, Some(s)) => s.weight() * 2,
                Rule::Other(v, _, other) => v.iter().map(|x| x.1.weight()).chain(other.iter().flatten().map(Schema::weight)).sum(),
                Rule::Needs(v) => v.iter().map(|x| if let Need::Schema(s) = &x.1 { s.weight() } else { 2 }).sum(),
                _ => 2,
            })
            .sum::<usize>()
    }
}
/// Finds a value below e that f accepts. A dot in a name leads into documents and the items of arrays.
fn reach<'a>(e: &El<'a>, name: &[u8], f: &mut dyn FnMut(&El<'a>) -> bool) -> Option<El<'a>> {
    let mut it = name.splitn(2, |&b| b == b'.');
    let (k, rest) = (it.next().unwrap_or(b""), it.next());
    let mut down = |x: El<'a>| match rest {
        None => f(&x).then_some(x),
        Some(rest) => reach(&x, rest, f),
    };
    if e.t == DOC || e.t == ARRAY && !k.is_empty() && k.iter().all(u8::is_ascii_digit) {
        if let Some(x) = get(e.v, k).and_then(&mut down) {
            return Some(x);
        }
    }
    if e.t == ARRAY { iter(e.v).filter(|x| x.t == DOC).find_map(|x| reach(&x, name, f)) } else { None }
}
fn has(e: &El, name: &[u8]) -> bool {
    if name.contains(&b'.') { reach(e, name, &mut |_| true).is_some() } else { get(e.v, name).is_some() }
}
/// The value of a field that is there and does not fit the schema.
fn misfit<'a>(e: &El<'a>, name: &[u8], s: &Schema) -> Option<El<'a>> {
    if !name.contains(&b'.') {
        return get(e.v, name).filter(|x| !s.test(x));
    }
    let x = reach(e, name, &mut |_| true)?;
    reach(e, name, &mut |x| s.test(x)).is_none().then_some(x)
}
impl Rule {
    /// The type of value a rule is about.
    fn about(&self, t: u8) -> bool {
        match self {
            Rule::Cmp(..) | Rule::Multiple(_) => NUM.contains(&t),
            Rule::Length(..) | Rule::Pattern(_) => t == STR,
            Rule::Items(..) | Rule::Unique | Rule::Each(_) | Rule::List(_) | Rule::Rest(..) => t == ARRAY,
            Rule::Fields(_) | Rule::Other(..) | Rule::Required(_) | Rule::Count(..) | Rule::Needs(_) => t == DOC,
            _ => true,
        }
    }
    fn test(&self, e: &El) -> bool {
        if !self.about(e.t) {
            return true;
        }
        if !work::more(1 + e.v.len() / 1024) {
            return false;
        }
        let within = |max: bool, n: i64, have: i64| if max { have <= n } else { have >= n };
        match self {
            Rule::Cmp(c, v) => query::cmp_ok(*c, e, &v.el()),
            Rule::Multiple(v) => multiple(e, &v.el()),
            Rule::Length(max, n) => within(*max, *n, long(e)),
            Rule::Pattern(r) => e.as_str().is_some_and(|s| r.is_match(s)),
            Rule::Items(max, n) | Rule::Count(max, n) => within(*max, *n, iter(e.v).count() as i64),
            Rule::Unique => twin(e).is_none(),
            Rule::Each(s) => iter(e.v).all(|x| s.test(&x)),
            Rule::List(v) => iter(e.v).zip(v).all(|(x, s)| s.test(&x)),
            Rule::Rest(n, s) => iter(e.v).skip(*n).all(|x| s.as_ref().is_some_and(|s| s.test(&x))),
            Rule::Fields(v) => v.iter().all(|(k, s)| misfit(e, k, s).is_none()),
            Rule::Other(..) => self.strange(e).is_none() && self.patterned(e, &mut |_, _| true),
            Rule::Required(v) => v.iter().all(|k| has(e, k)),
            Rule::Needs(v) => v.iter().all(|(k, n)| {
                !has(e, k)
                    || match n {
                        Need::Names(v) => v.iter().all(|k| has(e, k)),
                        Need::Schema(s) => s.test(e),
                    }
            }),
            Rule::All(v) => v.iter().all(|s| s.test(e)),
            Rule::Any(v) => v.iter().any(|s| s.test(e)),
            Rule::One(v) => v.iter().filter(|s| s.test(e)).take(2).count() == 1,
            Rule::Not(s) => !s.test(e),
            Rule::Enum(v) => v.binary_search(&ordered(e)).is_ok(),
            Rule::Encrypted(had) => encrypted(e, had.as_ref()),
        }
    }
    /// The first field that no name or pattern allows, or that fails the rule for such fields.
    fn strange<'a>(&self, e: &El<'a>) -> Option<El<'a>> {
        let Rule::Other(_, _, Some(s)) = self else { return None };
        self.others(e).find(|x| s.as_ref().is_none_or(|s| !s.test(x)))
    }
    fn others<'a, 'b>(&'b self, e: &El<'a>) -> impl Iterator<Item = El<'a>> + use<'a, 'b> {
        let (v, known) = if let Rule::Other(v, known, _) = self { (&v[..], &known[..]) } else { (&[][..], &[][..]) };
        let free = |x: &El| known.binary_search_by(|k| (**k).cmp(x.key)).is_err() && !v.iter().any(|(r, _)| std::str::from_utf8(x.key).is_ok_and(|k| r.is_match(k)));
        iter(e.v).filter(move |x| free(x))
    }
    /// Checks the fields that match patterns. For each pattern, bad gets its number and the first field that fails; it
    /// says whether to stop.
    fn patterned(&self, e: &El, bad: &mut dyn FnMut(usize, El) -> bool) -> bool {
        let Rule::Other(v, ..) = self else { return true };
        let mut ok = true;
        for (i, (r, s)) in v.iter().enumerate() {
            if let Some(x) = iter(e.v).find(|x| std::str::from_utf8(x.key).is_ok_and(|k| r.is_match(k)) && !s.test(x)) {
                ok = false;
                if bad(i, x) {
                    break;
                }
            }
        }
        ok
    }
}

// ---- explanations ----

const NEVER: &str = "expression always evaluates to false";
fn array(o: &mut Vec<u8>, key: &str, f: impl FnOnce(&mut Vec<u8>, &mut usize)) {
    let at = o.begin_el(ARRAY, key.as_bytes());
    f(o, &mut 0);
    o.end(at);
}
/// Adds a document to an array.
fn item(o: &mut Vec<u8>, n: &mut usize, f: impl FnOnce(&mut Vec<u8>)) {
    let at = o.begin_el(DOC, &idx(*n));
    f(o);
    o.end(at);
    *n += 1;
}
fn titles(o: &mut Vec<u8>, raw: &[u8]) {
    for k in [b"title".as_slice(), b"description"] {
        get(raw, k).into_iter().for_each(|e| o.el(&e));
    }
}
fn strings<'a>(o: &mut Vec<u8>, key: &str, v: impl Iterator<Item = &'a [u8]>) {
    array(o, key, |o, n| {
        for s in v {
            if !keep(s.len() + 16) {
                break;
            }
            let s = V::str_bytes(s);
            o.raw(STR, &idx(*n), &s.b);
            *n += 1;
        }
    });
}
fn value(o: &mut Vec<u8>, key: &str, e: &El) {
    if keep(e.v.len()) {
        o.raw(e.t, key.as_bytes(), e.v);
    }
}

impl Schema {
    /// What of the schema (raw is its source) e does not satisfy, as the field `details` of o.
    fn explain(&self, raw: &[u8], e: &El, key: &str, o: &mut Vec<u8>) {
        if self.never {
            let at = o.begin_el(DOC, key.as_bytes());
            always(raw, o);
            o.end(at);
            return;
        }
        array(o, key, |o, n| {
            for (k, r) in &self.rules {
                if !r.test(e) {
                    r.explain(k, raw, e, o, n);
                }
            }
            if self.types.as_ref().is_some_and(|t| !t.contains(&e.t))
                && let Some(t) = get(raw, b"type").or(get(raw, b"bsonType"))
            {
                item(o, n, |o| {
                    o.str("operatorName", key_str(t.key).unwrap_or(""));
                    let at = o.begin_el(DOC, b"specifiedAs");
                    o.el(&t);
                    o.end(at);
                    o.str("reason", "type did not match");
                    value(o, "consideredValue", e);
                    o.str("consideredType", type_name(e.t));
                });
            }
        });
    }
}
/// The most that the details of one document may come to, as in MongoDB. Larger ones leave out what grows with the
/// document and the validator, and if that is not enough, only say so.
const MAX_DETAILS: usize = 12 << 20;
/// MongoDB's most for `consideredValues`.
const MAX_CONSIDERED: usize = 10;
/// What the details that are being made may still take in.
#[derive(Clone, Copy)]
struct Room {
    left: usize,
    /// Something did not fit: what is made now is thrown away.
    over: bool,
    /// The second try, without `specifiedAs` and the considered values.
    bare: bool,
}
thread_local!(static ROOM: std::cell::Cell<Room> = const { std::cell::Cell::new(Room { left: MAX_DETAILS, over: false, bare: false }) });
/// May n more bytes go in? Asked before they are copied, so details that are too large are never built.
fn keep(n: usize) -> bool {
    let mut r = ROOM.get();
    r.over |= n > r.left;
    if !r.over {
        r.left -= n;
    }
    ROOM.set(r);
    !r.over
}
fn bare() -> bool {
    ROOM.get().bare
}
/// The keywords of a rule as the schema has them.
fn given(o: &mut Vec<u8>, raw: &[u8], keys: &[&str]) {
    if bare() {
        return;
    }
    let at = o.begin_el(DOC, b"specifiedAs");
    keys.iter().filter_map(|k| get(raw, k.as_bytes())).filter(|x| keep(x.v.len())).for_each(|x| o.el(&x));
    o.end(at);
}
/// The value that a condition looked at.
fn considered(o: &mut Vec<u8>, e: &El) {
    if !bare() {
        value(o, "consideredValue", e);
    }
}
fn always(raw: &[u8], o: &mut Vec<u8>) {
    o.str("operatorName", "$jsonSchema");
    if !bare() && keep(raw.len()) {
        let at = o.begin_el(DOC, b"specifiedAs");
        o.doc("$jsonSchema", raw);
        o.end(at);
    }
    o.str("reason", NEVER);
}
impl Rule {
    fn explain(&self, name: &str, raw: &[u8], e: &El, o: &mut Vec<u8>, n: &mut usize) {
        let src = |k: &str| get(raw, k.as_bytes()).map_or(EMPTY, |x| x.v);
        let nth = |k: &str, i: usize| iter(src(k)).nth(i).map_or(EMPTY, |x| x.v);
        if let Rule::Other(_, _, other) = self {
            if let Some(x) = self.strange(e) {
                item(o, n, |o| {
                    o.str("operatorName", "additionalProperties");
                    match other {
                        Some(Some(s)) => {
                            let raw = src("additionalProperties");
                            titles(o, raw);
                            o.str("reason", "at least one additional property did not match the subschema");
                            o.str("failingProperty", key_str(x.key).unwrap_or(""));
                            s.explain(raw, &x, "details", o);
                        }
                        _ => {
                            given(o, raw, &["additionalProperties"]);
                            strings(o, "additionalProperties", self.others(e).map(|x| x.key));
                        }
                    }
                });
            }
            let mut found = vec![];
            self.patterned(e, &mut |i, x| {
                let mut o = vec![];
                let (Rule::Other(v, ..), Some(p)) = (self, iter(src("patternProperties")).nth(i)) else { return true };
                o.str("propertyName", key_str(x.key).unwrap_or(""));
                titles(&mut o, p.v);
                o.str("regexMatched", key_str(p.key).unwrap_or(""));
                v[i].1.explain(p.v, &x, "details", &mut o);
                found.push(o);
                false
            });
            if !found.is_empty() {
                item(o, n, |o| {
                    o.str("operatorName", "patternProperties");
                    array(o, "details", |o, n| found.iter().for_each(|f| item(o, n, |o| o.extend_from_slice(f))));
                });
            }
            return;
        }
        let schemas = |o: &mut Vec<u8>, v: &[Schema]| {
            array(o, "schemasNotSatisfied", |o, n| {
                for (i, s) in v.iter().enumerate().filter(|(_, s)| !s.test(e)) {
                    let raw = nth(name, i);
                    item(o, n, |o| {
                        o.i32("index", i as i32);
                        if !s.never {
                            titles(o, raw);
                        }
                        s.explain(raw, e, "details", o);
                    });
                }
            });
        };
        item(o, n, |o| {
            o.str("operatorName", name);
            let simple = |o: &mut Vec<u8>, reason: &str| {
                given(o, raw, &[name]);
                o.str("reason", reason);
                considered(o, e);
            };
            match self {
                Rule::Cmp(..) => {
                    given(o, raw, if name == "maximum" { &["maximum", "exclusiveMaximum"] } else { &["minimum", "exclusiveMinimum"] });
                    o.str("reason", "comparison failed");
                    considered(o, e);
                }
                Rule::Multiple(_) => simple(o, "considered value is not a multiple of the specified value"),
                Rule::Length(..) => simple(o, "specified string length was not satisfied"),
                Rule::Pattern(_) => simple(o, "regular expression did not match"),
                Rule::Items(..) => {
                    simple(o, "array did not match specified length");
                    o.int("numberOfItems", iter(e.v).count() as i64);
                }
                Rule::Unique => {
                    simple(o, "found a duplicate item");
                    twin(e).into_iter().for_each(|x| value(o, "duplicatedValue", &x));
                }
                Rule::Each(s) => {
                    titles(o, src("items"));
                    o.str("reason", "At least one item did not match the sub-schema");
                    if let Some((i, x)) = iter(e.v).enumerate().find(|(_, x)| !s.test(x)) {
                        o.int("itemIndex", i as i64);
                        s.explain(src("items"), &x, "details", o);
                    }
                }
                Rule::List(v) => array(o, "details", |o, n| {
                    for (i, (x, s)) in iter(e.v).zip(v).enumerate().filter(|(_, (x, s))| !s.test(x)) {
                        item(o, n, |o| {
                            o.i64("itemIndex", i as i64);
                            s.explain(nth("items", i), &x, "details", o);
                        });
                    }
                }),
                Rule::Rest(from, None) => {
                    given(o, raw, &["additionalItems"]);
                    o.str("reason", "found additional items");
                    if keep(iter(e.v).skip(*from).map(|x| x.v.len() + 8).sum()) {
                        o.raw(ARRAY, b"additionalItems", &V::array(iter(e.v).skip(*from).map(V::of)).b);
                    }
                }
                Rule::Rest(from, Some(s)) => {
                    let raw = src("additionalItems");
                    titles(o, raw);
                    o.str("reason", "At least one additional item did not match the sub-schema");
                    if let Some((i, x)) = iter(e.v).enumerate().skip(*from).find(|(_, x)| !s.test(x)) {
                        o.int("itemIndex", i as i64);
                        s.explain(raw, &x, "details", o);
                    }
                }
                Rule::Fields(v) => array(o, "propertiesNotSatisfied", |o, n| {
                    for (i, (k, s)) in v.iter().enumerate() {
                        let Some(x) = misfit(e, k, s) else { continue };
                        let raw = nth("properties", i);
                        item(o, n, |o| {
                            o.str("propertyName", key_str(k).unwrap_or(""));
                            titles(o, raw);
                            s.explain(raw, &x, "details", o);
                        });
                    }
                }),
                Rule::Required(v) => {
                    given(o, raw, &["required"]);
                    strings(o, "missingProperties", v.iter().map(|k| &**k).filter(|k| !has(e, k)));
                }
                Rule::Count(..) => {
                    given(o, raw, &[name]);
                    o.str("reason", "specified number of properties was not satisfied");
                    o.int("numberOfProperties", iter(e.v).count() as i64);
                }
                Rule::Needs(v) => array(o, "failingDependencies", |o, n| {
                    for (i, (k, need)) in v.iter().enumerate().filter(|(_, (k, _))| has(e, k)) {
                        let mut d = vec![];
                        d.str("conditionalProperty", key_str(k).unwrap_or(""));
                        match need {
                            Need::Names(v) if v.iter().any(|k| !has(e, k)) => strings(&mut d, "missingProperties", v.iter().map(|k| &**k).filter(|k| !has(e, k))),
                            Need::Schema(s) if !s.test(e) => s.explain(nth("dependencies", i), e, "details", &mut d),
                            _ => continue,
                        }
                        item(o, n, |o| o.extend_from_slice(&d));
                    }
                }),
                Rule::One(v) if v.iter().any(|s| s.test(e)) => {
                    o.str("reason", "more than one subschema matched");
                    array(o, "matchingSchemaIndexes", |o, n| {
                        for (i, _) in v.iter().enumerate().filter(|(_, s)| s.test(e)) {
                            o.raw(I32, &idx(*n), &(i as i32).to_le_bytes());
                            *n += 1;
                        }
                    });
                }
                Rule::All(v) | Rule::Any(v) | Rule::One(v) => schemas(o, v),
                Rule::Not(_) => o.str("reason", "child expression matched"),
                // only a document can equal a whole document
                Rule::Enum(_) if e.t == DOC && e.key.is_empty() && !iter(src("enum")).any(|x| x.t == DOC) => {
                    given(o, raw, &["enum"]);
                    o.str("reason", NEVER);
                }
                Rule::Enum(_) => simple(o, "value was not found in enum"),
                Rule::Encrypted(_) => o.str("reason", if encrypted(e, None) { "encrypted value has wrong type" } else { "value was not encrypted" }),
                Rule::Other(..) => {}
            }
        });
    }
}

/// One condition of a filter: its operator, the operand, the path if it is about a field, and the filter that is just this.
struct Part<'a> {
    op: &'a str,
    arg: El<'a>,
    path: &'a str,
    filter: Vec<u8>,
}
fn doc(f: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    f(&mut o);
    o.end(at);
    o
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
fn all(v: &[Part], d: &[u8], fits: bool, o: &mut Vec<u8>) {
    match v {
        [p] => part(p, d, fits, o),
        _ => clauses("$and", v.len(), |i| v[i].holds(d) == fits, |i, o| part(&v[i], d, fits, o), fits, o),
    }
}
fn clauses(op: &str, n: usize, pick: impl Fn(usize) -> bool, f: impl Fn(usize, &mut Vec<u8>), fits: bool, o: &mut Vec<u8>) {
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
fn part(p: &Part, d: &[u8], fits: bool, o: &mut Vec<u8>) {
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
                    array(o, "matchingSchemaIndexes", |o, n| {
                        for i in hits {
                            o.raw(I32, &idx(*n), &(i as i32).to_le_bytes());
                            *n += 1;
                        }
                    });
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
                    if keep(v.b.len()) {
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
fn specified(o: &mut Vec<u8>, p: &Part) {
    if !bare() && keep(p.filter.len()) {
        o.doc("specifiedAs", &p.filter);
    }
}
fn failure(e: &Err, o: &mut Vec<u8>) {
    o.i32("code", e.code);
    let name = code_name(e.code);
    if name.is_empty() {
        o.str("codeName", &format!("Location{}", e.code))
    } else {
        o.str("codeName", name)
    }
    o.str("errmsg", &e.msg);
}
fn leaf(p: &Part, d: &[u8], fits: bool, o: &mut Vec<u8>) {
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
    let kinds = |o: &mut Vec<u8>| match &kinds[..] {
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
        if !bare() {
            let cut = seen.len() > MAX_CONSIDERED;
            seen.truncate(MAX_CONSIDERED);
            if keep(seen.iter().map(|v| v.b.len() + 8).sum()) {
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
    for bare in [false, true] {
        ROOM.set(Room { left: MAX_DETAILS, over: false, bare });
        let o = doc(|o| {
            if bare {
                o.bool("truncated", true);
            }
            all(&parts, d, false, o)
        });
        if !ROOM.get().over && o.len() <= MAX_DETAILS {
            ROOM.set(Room { left: MAX_DETAILS, over: false, bare: false });
            return o;
        }
    }
    ROOM.set(Room { left: MAX_DETAILS, over: false, bare: false });
    doc(|o| o.str("note", "detailed error was too large"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn decimal(bits: u128) -> Vec<u8> {
        doc(|o| o.raw(DEC, b"d", &bits.to_le_bytes()))
    }
    /// A coefficient of more than 34 digits counts as zero, so it is a multiple of anything but zero, and nothing is one of it.
    #[test]
    fn multiple_of_reads_a_decimal_as_it_counts() {
        let (large, seven) = (decimal(6176 << 113 | (10u128.pow(34) + 5)), decimal(6176 << 113 | 7));
        fn el(d: &[u8]) -> El<'_> {
            iter(d).next().unwrap()
        }
        assert!(multiple(&el(&large), &el(&seven)));
        assert!(!multiple(&el(&seven), &el(&large)));
        assert!(!multiple(&el(&seven), &el(&decimal(6176 << 113 | 2))));
        assert!(!multiple(&el(&decimal(6175 << 113 | 35)), &el(&seven)));
        assert!(multiple(&el(&decimal(6175 << 113 | 70)), &el(&seven)));
    }
    /// `{keyword: {name: {properties: {a: {}, b: {}, c: {}}}}}`, or without the name, as `additionalItems` has it.
    fn nested(keyword: &str, name: Option<&str>) -> Vec<u8> {
        let inner = |o: &mut Vec<u8>| {
            let at = o.begin_el(DOC, b"properties");
            for key in ["a", "b", "c"] {
                let at = o.begin_el(DOC, key.as_bytes());
                o.end(at);
            }
            o.end(at);
        };
        doc(|o| {
            if keyword == "additionalItems" {
                // it only counts behind a list of items
                let at = o.begin_el(ARRAY, b"items");
                o.end(at);
            }
            let at = o.begin_el(DOC, keyword.as_bytes());
            match name {
                Some(name) => {
                    let at = o.begin_el(DOC, name.as_bytes());
                    inner(o);
                    o.end(at);
                }
                None => inner(o),
            }
            o.end(at);
        })
    }
    #[test]
    fn every_subschema_counts_in_the_weight() {
        let plain = parse(&nested("properties", Some("x")), false).unwrap().weight();
        assert!(plain >= 5);
        for (keyword, name) in [("patternProperties", Some("x")), ("additionalProperties", None), ("dependencies", Some("x")), ("additionalItems", None)] {
            let w = parse(&nested(keyword, name), false).unwrap().weight();
            assert!(w >= plain - 1, "{keyword}: {w} against {plain}");
        }
    }
    /// `{$jsonSchema: {properties: {a: {maxLength: 1, pattern: "^x"}}, additionalProperties: false}}`
    fn short_a() -> Vec<u8> {
        doc(|o| {
            let top = o.begin_el(DOC, b"$jsonSchema");
            let properties = o.begin_el(DOC, b"properties");
            let a = o.begin_el(DOC, b"a");
            o.i32("maxLength", 1);
            o.str("pattern", "^x");
            o.end(a);
            o.end(properties);
            o.bool("additionalProperties", false);
            o.end(top);
        })
    }
    fn holds(d: &[u8], word: &str) -> bool {
        d.windows(word.len()).any(|w| w == word.as_bytes())
    }
    #[test]
    fn details_of_a_large_document_leave_out_its_values() {
        let small = details(&short_a(), &doc(|o| o.str("a", &"b".repeat(4 << 20))));
        assert!(holds(&small, "consideredValue") && !holds(&small, "truncated"));
        // two rules fail on 7 MB, which makes more than the 12 MB that one error may have
        let large = details(&short_a(), &doc(|o| o.str("a", &"b".repeat(7 << 20))));
        assert!(large.len() < 4096, "{} bytes", large.len());
        assert_eq!(get(&large, b"truncated").map(|e| e.truthy()), Some(true));
        assert!(holds(&large, "maxLength") && holds(&large, "regular expression did not match"));
        assert!(!holds(&large, "consideredValue") && !holds(&large, "specifiedAs"));
        // the name of a field that must not be there is not a value: it cannot be left out
        let named = details(&short_a(), &doc(|o| o.str(&"n".repeat(13 << 20), "")));
        assert!(named == doc(|o| o.str("note", "detailed error was too large")), "{} bytes", named.len());
    }
    #[test]
    fn details_show_ten_of_many_values() {
        let filter = doc(|o| {
            let a = o.begin_el(DOC, b"a");
            o.i32("$gt", 100);
            o.end(a);
        });
        for (n, cut) in [(10, false), (11, true)] {
            let d = doc(|o| {
                let a = o.begin_el(ARRAY, b"a");
                (0..n).for_each(|i| o.i32(&i.to_string(), i));
                o.end(a);
            });
            let e = details(&filter, &d);
            assert_eq!(iter(get(&e, b"consideredValues").unwrap().v).count(), 10);
            assert_eq!(get(&e, b"consideredValuesTruncated").is_some(), cut, "{n}");
        }
    }
}

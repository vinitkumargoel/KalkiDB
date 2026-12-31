//! Reading a $jsonSchema.
use super::{NUM, Need, Rule, Schema, ordered};
use crate::base::err::*;
use crate::language::query::Cmp;
use crate::regexes::Regex;
use crate::types::bson::*;
use crate::types::dec::Dec;
use crate::types::show;

/// Refuses names that no field can have.
fn whole_name(s: &[u8]) -> Res<()> {
    if s.contains(&0) { err(9867600, "Field name can't contain null bytes") } else { Ok(()) }
}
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
    let show = || format!("{}: {}", clip(e), if e.is_num() && e.as_f64().is_nan() { "nan".into() } else { show::json(e) });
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
            // of no type at all is allowed here: then nothing passes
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
            _ => return err(IDL_UNKNOWN_FIELD, format!("BSON field '{k}.{}' is an unknown field.", clip(&x))),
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

/// Does `type` or `bsonType` name one type? "number" is one.
fn single(e: &El) -> bool {
    let mut names = e.items();
    let first = names.next();
    e.t == STR || first.is_some_and(|f| names.all(|n| n.v == f.v))
}
/// Reads a schema. `top`: it is for whole documents, where rules on other types are not even read.
pub fn parse(d: &[u8], top: bool) -> Res<Schema> {
    let mut r = Reader { at: keywords(d)?, top, stated: None, rules: vec![] };
    let mut s = r.kinds()?;
    r.stated = s.types.clone().filter(|_| r.key("type").or(r.key("bsonType")).is_some_and(|e| single(&e)));
    // in the order of KEYS, in which the first error counts
    if let Some(e) = r.key("encrypt") {
        r.add(!top, "encrypt", Rule::Encrypted(encryption(&e)?));
    }
    r.texts()?;
    r.numbers()?;
    r.arrays()?;
    r.objects()?;
    r.dependencies()?;
    r.schemas()?;
    s.rules = r.rules;
    Ok(s)
}
type Keywords<'a> = [Option<El<'a>>; KEYS.len()];
fn keywords(d: &[u8]) -> Res<Keywords<'_>> {
    let mut at = [None; KEYS.len()];
    for e in iter(d) {
        let k = key_str(e.key)?;
        match KEYS.iter().position(|x| *x == k && !k.is_empty()) {
            Some(i) if at[i].is_some() => return err(PARSE, format!("Duplicate $jsonSchema keyword: {k}")),
            Some(i) => at[i] = Some(e),
            None if matches!(k, "$ref" | "$schema" | "default" | "definitions" | "format" | "id") => return unfit(&e, "is not currently supported"),
            None => return err(PARSE, format!("Unknown $jsonSchema keyword: {k}")),
        }
    }
    Ok(at)
}
/// A schema that is being read.
struct Reader<'a> {
    at: Keywords<'a>,
    top: bool,
    /// The type that the schema allows, if it names just one. MongoDB leaves out the rules for other types only then: under a list of
    /// types they stay, and are reported beside the wrong type.
    stated: Option<Vec<u8>>,
    rules: Vec<(&'static str, Rule)>,
}
impl<'a> Reader<'a> {
    fn key(&self, k: &str) -> Option<El<'a>> {
        self.at[KEYS.iter().position(|x| *x == k).unwrap()]
    }
    /// The value of a keyword that takes only this type.
    fn must(&self, k: &str, t: u8, what: &str) -> Res<Option<El<'a>>> {
        match self.key(k) {
            Some(e) if e.t != t => wrong(&e, what),
            e => Ok(e),
        }
    }
    fn add(&mut self, yes: bool, k: &'static str, r: Rule) {
        if yes {
            self.rules.push((k, r));
        }
    }
    /// Does a rule for these types matter here?
    fn on(&self, t: &[u8]) -> bool {
        !self.top && self.stated.as_ref().is_none_or(|s| s.iter().any(|x| t.contains(x)))
    }
    /// Does a rule for the fields of documents?
    fn on_fields(&self) -> bool {
        self.top || self.on(&[DOC])
    }
    /// Titles and types: a schema without rules yet.
    fn kinds(&self) -> Res<Schema> {
        for k in ["title", "description"] {
            self.must(k, STR, "must be of type string")?;
        }
        if self.key("type").is_some() && self.key("bsonType").is_some() {
            return err(PARSE, "Cannot specify both $jsonSchema keywords 'type' and 'bsonType'");
        }
        let kind = self.key("type").or(self.key("bsonType"));
        let mut s = Schema { types: None, never: false, rules: vec![] };
        if let Some(e) = self.must("encrypt", DOC, "must be an object ")? {
            if let Some(t) = kind {
                return unfit(&e, &format!("cannot be used in conjunction with '{}', 'encrypt' implies type 'bsonType::BinData'", clip(&t)));
            }
            s.types = Some(vec![BIN]);
            s.never = self.top;
        }
        if let Some(e) = self.must("encryptMetadata", DOC, "must be an object ")? {
            if is_empty(e.v) {
                return unfit(&e, "cannot be an empty object ");
            }
            encryption(&e)?;
        }
        if let Some(e) = kind {
            if e.t == ARRAY && is_empty(e.v) {
                return unfit(&e, "must name at least one type");
            }
            let t = types(&e)?;
            s.never = self.top && !t.contains(&DOC);
            s.types = Some(t);
        }
        Ok(s)
    }
    fn texts(&mut self) -> Res<()> {
        if let Some(e) = self.must("pattern", STR, "must be a string")?.filter(|_| !self.top) {
            if e.str_bytes().contains(&0) {
                return bad("Regular expression cannot contain an embedded null byte");
            }
            let r = Regex::new(key_str(e.str_bytes())?, "").or_else(|m| err(51091, format!("Regular expression is invalid: {m}")))?;
            self.add(self.on(&[STR]), "pattern", Rule::Pattern(r));
        }
        for (k, max) in [("maxLength", true), ("minLength", false)] {
            if let Some(e) = self.key(k) {
                self.add(self.on(&[STR]), k, Rule::Length(max, size(&e)?));
            }
        }
        Ok(())
    }
    fn numbers(&mut self) -> Res<()> {
        if let Some(e) = self.key("multipleOf") {
            if !e.is_num() {
                return wrong(&e, "must be a number");
            }
            // (as a double the largest decimals would be infinite, and the smallest zero)
            let (none, endless, nan) = match e.t {
                DEC => match Dec::read(e.v) {
                    Dec::Nan => (false, false, true),
                    Dec::Inf(neg) => (neg, true, false),
                    Dec::Num { neg, coef, .. } => (neg || coef == 0, false, false),
                },
                _ => (e.as_f64() <= 0.0, e.as_f64().is_infinite(), e.as_f64().is_nan()),
            };
            if none {
                return unfit(&e, "must have a positive value");
            }
            if !self.top && (endless || nan) {
                return bad(if nan { "divisor cannot be NaN" } else { "divisor cannot be infinite" });
            }
            self.add(self.on(NUM), "multipleOf", Rule::Multiple(V::new(e.t, e.v)));
        }
        for (k, x, open, shut) in [("maximum", "exclusiveMaximum", Cmp::Lt, Cmp::Lte), ("minimum", "exclusiveMinimum", Cmp::Gt, Cmp::Gte)] {
            let Some(e) = self.key(k) else {
                if self.key(x).is_some() {
                    return err(PARSE, format!("$jsonSchema keyword '{k}' must be a present if {x} is present"));
                }
                continue;
            };
            if !e.is_num() {
                return wrong(&e, "must be a number");
            }
            let cmp = if self.must(x, BOOL, "must be a boolean")?.is_some_and(|x| x.truthy()) { open } else { shut };
            self.add(self.on(NUM), k, Rule::Cmp(cmp, V::new(e.t, e.v)));
        }
        Ok(())
    }
    fn arrays(&mut self) -> Res<()> {
        let on = self.on(&[ARRAY]);
        for (k, max) in [("minItems", false), ("maxItems", true)] {
            if let Some(e) = self.key(k) {
                self.add(on, k, Rule::Items(max, size(&e)?));
            }
        }
        if let Some(e) = self.must("uniqueItems", BOOL, "must be a boolean")? {
            self.add(on && e.truthy(), "uniqueItems", Rule::Unique);
        }
        // how many items have a schema of their own
        let mut fixed = None;
        if let Some(e) = self.key("items") {
            match e.t {
                DOC => self.add(on, "items", Rule::Each(parse(e.v, false)?)),
                ARRAY => {
                    let one = |x: El| if x.t == DOC { parse(x.v, false) } else { wrong(&e, &format!("requires that each element of the array is an object, but found a {}", type_name(x.t))) };
                    let v = iter(e.v).map(one).collect::<Res<Vec<_>>>()?;
                    fixed = Some(v.len());
                    self.add(on, "items", Rule::List(v));
                }
                t => return wrong(&e, &format!("must be an array or an object, not {}", type_name(t))),
            }
        }
        if let Some(e) = self.key("additionalItems") {
            let s = match e.t {
                BOOL if e.truthy() => None,
                BOOL => Some(None),
                DOC => Some(Some(parse(e.v, false)?)),
                t => return wrong(&e, &format!("must be either an object or a boolean, but got a {}", type_name(t))),
            };
            if let (Some(n), Some(s)) = (fixed, s) {
                self.add(on, "additionalItems", Rule::Rest(n, s));
            }
        }
        Ok(())
    }
    fn objects(&mut self) -> Res<()> {
        let on = self.on_fields();
        // read before `properties`, but it comes after them
        let required = self.required()?;
        let mut known = vec![];
        if let Some(e) = self.must("properties", DOC, "must be an object")? {
            let mut v: Vec<(Box<[u8]>, Schema)> = vec![];
            for x in iter(e.v) {
                if x.t != DOC {
                    return err(TYPE, format!("Nested schema for $jsonSchema property '{}' must be an object", clip(&x)));
                }
                v.push((x.key.into(), parse(x.v, false)?));
            }
            known = v.iter().map(|x| x.0.clone()).collect();
            known.sort();
            self.add(on && !v.is_empty(), "properties", Rule::Fields(v));
        }
        let mut v = vec![];
        if let Some(e) = self.must("patternProperties", DOC, "must be an object")? {
            for x in iter(e.v) {
                if x.t != DOC {
                    return wrong(&e, &format!("has property '{}' which is not an object", clip(&x)));
                }
                let s = parse(x.v, false)?;
                v.push((Regex::new(key_str(x.key)?, "").or_else(|m| bad(format!("Invalid regular expression: {m}")))?, s));
            }
        }
        let other = match self.key("additionalProperties") {
            None => None,
            Some(e) if e.t == BOOL => (!e.truthy()).then_some(None),
            Some(e) if e.t == DOC => Some(Some(parse(e.v, false)?)),
            Some(e) => return wrong(&e, "must be an object or a boolean"),
        };
        self.add(on && (!v.is_empty() || other.is_some()), "patternProperties", Rule::Other(v, known, other));
        self.add(on && !required.is_empty(), "required", Rule::Required(required));
        for (k, max) in [("minProperties", false), ("maxProperties", true)] {
            if let Some(e) = self.key(k) {
                self.add(on, k, Rule::Count(max, size(&e)?));
            }
        }
        Ok(())
    }
    fn required(&self) -> Res<Vec<Box<[u8]>>> {
        let Some(e) = self.key("required") else { return Ok(vec![]) };
        if e.t != ARRAY {
            return wrong(&e, &format!("must be an array, but found an element of type {}", type_name(e.t)));
        }
        if is_empty(e.v) {
            return unfit(&e, "cannot be an empty array");
        }
        if let Some(x) = iter(e.v).find(|x| x.t != STR) {
            return wrong(&e, &format!("must be an array of strings, but found an element of type: {}", type_name(x.t)));
        }
        iter(e.v).try_for_each(|x| whole_name(x.str_bytes()))?;
        let v = names(&e);
        if v.len() != iter(e.v).count() { unfit(&e, "array cannot contain duplicate values") } else { Ok(v) }
    }
    fn dependencies(&mut self) -> Res<()> {
        let Some(e) = self.must("dependencies", DOC, "must be an object")? else { return Ok(()) };
        let mut v = vec![];
        for x in iter(e.v) {
            let name = clip(&x);
            let need = match x.t {
                DOC => Need::Schema(parse(x.v, self.top)?),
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
                // MongoDB takes these for the words that describe a schema, though here they are fields
                STR if matches!(x.key, b"title" | b"description") => continue,
                _ => return err(TYPE, format!("property '{name}' in $jsonSchema keyword 'dependencies' must be either an object or an array")),
            };
            v.push((x.key.into(), need));
        }
        // stays whatever type the schema names
        self.add(!v.is_empty(), "dependencies", Rule::Needs(v));
        Ok(())
    }
    /// The keywords for values of all types: other schemas, and lists of values.
    fn schemas(&mut self) -> Res<()> {
        for (k, f) in [("allOf", Rule::All as fn(Vec<Schema>) -> Rule), ("anyOf", Rule::Any), ("oneOf", Rule::One)] {
            if let Some(e) = self.key(k) {
                self.add(true, k, f(list(&e, self.top)?));
            }
        }
        if let Some(e) = self.key("not") {
            if e.t != DOC {
                return wrong(&e, &format!("must be an object, but found an element of type {}", type_name(e.t)));
            }
            self.add(true, "not", Rule::Not(parse(e.v, self.top)?));
        }
        let Some(e) = self.key("enum") else { return Ok(()) };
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
        self.add(true, "enum", Rule::Enum(v));
        Ok(())
    }
}

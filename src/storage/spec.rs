//! The kinds of index: what a specification may say, and the keys each kind gives a document.
use crate::types::bson::*;
use crate::types::collation;
use crate::base::err::*;
use crate::types::show::json;
use crate::storage::geokeys::{self, Geo};
use crate::storage::index::{too_large, Def, Keys, MAX_KEY, SEEN_OTHER, cut_key};
use crate::language::project::Proj;
use crate::language::query::{self, M, P, Path};
use crate::storage::sorted::Run;
use crate::language::text;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub enum Kind {
    #[default]
    Plain,
    /// Ordered by value like any other, as that serves what hashes serve; it takes no arrays, as in MongoDB.
    Hashed,
    Text(Box<Text>),
    Wild(Box<Wild>),
    Geo(Box<Geo>),
}
pub struct Text {
    pub spec: Arc<text::Spec>,
    /// How many plain fields stand before the text.
    pub before: usize,
    /// Remembers words from one document to the next.
    reader: Mutex<text::Reader>,
}
pub struct Wild {
    /// The place of the wildcard among the fields.
    pub at: usize,
    /// What it covers: a path, or everything when there is none.
    pub base: Vec<Box<[u8]>>,
    /// wildcardProjection, with what becomes of _id spelled out.
    pub proj: Option<(Vec<u8>, Proj)>,
}

const PLUGINS: [&str; 6] = ["text", "2d", "2dsphere", "hashed", "wildcard", "geoHaystack"];

fn refuse<T>(msg: impl Into<String>) -> Res<T> {
    err(CANNOT_CREATE_INDEX, msg)
}
pub fn shown(d: &[u8]) -> String {
    json(&El { t: DOC, key: b"", v: d })
}
/// The specification with the version it gets.
pub fn with_version(d: &[u8]) -> String {
    let s = shown(d);
    if get(d, b"v").is_some() { s } else { format!("{}, v: 2 }}", s[..s.len() - 1].trim_end()) }
}
/// Names the specification in an error, unless it does so already.
pub fn in_spec<T>(d: &[u8], r: Res<T>) -> Res<T> {
    r.map_err(|e| {
        if e.msg.starts_with("Error in specification") || e.msg.starts_with(". Index spec") {
            return e;
        }
        // MongoDB has filled in the version when it gets to these
        let d = if matches!(e.code, CANNOT_CREATE_INDEX | 6243700) && !e.msg.starts_with("The 'unique' field is required") { with_version(d) } else { shown(d) };
        Err { msg: format!("Error in specification {d} :: caused by :: {}", e.msg), ..e }
    })
}

/// The wildcard of a field name: "" for "$**", "a.b" for "a.b.$**".
fn wild(name: &str) -> Option<&str> {
    if name == "$**" { Some("") } else { name.strip_suffix(".$**") }
}
/// Reads the key pattern of an index specification.
pub fn fields(d: &[u8], k: &[u8]) -> Res<(Vec<(Path, bool)>, Kind)> {
    pattern(d, k).map_err(|e| {
        // MongoDB has filled in the version when it gets to what the kind of index asks for
        let late = ["text index ", "weight ", "default_language ", "language_override ", "bad textIndexVersion", "'text' fields ", "unsupported geo ", "Index type 'text' does not", "Invalid value for the geo ", "Invalid value for geo "];
        let d = if late.iter().any(|s| e.msg.starts_with(s)) { with_version(d) } else { shown(d) };
        Err { msg: format!("Error in specification {d} :: caused by :: {}", e.msg), ..e }
    })
}
fn pattern(d: &[u8], k: &[u8]) -> Res<(Vec<(Path, bool)>, Kind)> {
    let mut plugin: Option<&str> = None;
    for e in iter(k) {
        match e.t {
            STR => {
                let s = e.as_str().unwrap_or("");
                if s.is_empty() {
                    return refuse("Values in the index key pattern cannot be empty strings");
                }
                let Some(p) = PLUGINS.iter().find(|p| **p == s) else { return refuse(format!("Unknown index plugin '{s}'")) };
                if *p == "text" && crate::base::work::strict() {
                    return err(API_STRICT_ERROR, "text indexes cannot be created with apiStrict: true");
                }
                if plugin.replace(p).is_some_and(|q| q != *p) {
                    return refuse("Can't use more than one index plugin for a single index.");
                }
            }
            _ if !e.is_num() => return refuse(format!("Values in v:2 index key pattern cannot be of type {}. Only numbers > 0, numbers < 0, and strings are allowed.", type_name(e.t))),
            _ if e.as_f64().is_nan() => return refuse("Values in the index key pattern cannot be NaN."),
            _ if e.as_f64() == 0.0 => return refuse("Values in the index key pattern cannot be 0."),
            _ => {}
        }
    }
    let mut key = vec![];
    let mut wilds = vec![];
    for (i, e) in iter(k).enumerate() {
        let n = key_str(e.key)?;
        if n.is_empty() {
            return refuse("Index keys cannot be an empty field.");
        }
        if n.split('.').any(str::is_empty) {
            return refuse("Index keys cannot contain an empty field.");
        }
        let all = wild(n).filter(|b| e.is_num() || b.is_empty() && e.as_str() == Some("text"));
        let checked = all.unwrap_or(n);
        if checked.split('.').enumerate().any(|(i, s)| s.starts_with('$') && !(i > 0 && matches!(s, "$id" | "$ref" | "$db"))) {
            return refuse("Index key contains an illegal field name: field name starts with '$'.");
        }
        if all.is_some() && e.is_num() {
            wilds.push((i, checked));
        }
        if n == "_fts" && e.as_str() != Some("text") {
            return refuse("Index key contains an illegal field name: '_fts'");
        }
        if key.iter().any(|(p, _): &(Path, bool)| p.s == n) {
            return bad(format!("Field '{n}' appears more than once in the key pattern"));
        }
        key.push((Path::new(n), e.is_num() && e.as_f64() < 0.0));
    }
    let kind = match plugin {
        Some("hashed") if wilds.is_empty() => Kind::Hashed,
        Some("text") if wilds.is_empty() => {
            let spec = Arc::new(text::Spec::parse(d)?);
            let reader = Mutex::new(text::Reader::new(&spec));
            let before = spec.around().0.len();
            key = iter(&spec.key).map(|e| (Path::new(&String::from_utf8_lossy(e.key)), e.as_f64() < 0.0)).collect();
            Kind::Text(Box::new(Text { spec, before, reader }))
        }
        Some("wildcard") => return err(7246202, "No wildcard index field is specified for the wildcard index"),
        Some("geoHaystack") => return refuse("GeoHaystack indexes cannot be created in version 5.0 and above"),
        Some(_) if !wilds.is_empty() => return refuse("Can't use more than one index plugin for a single index."),
        Some(p) => Kind::Geo(Box::new(geokeys::parse(d, p)?)),
        None if wilds.is_empty() => Kind::Plain,
        None => Kind::Wild(Box::new(wildcard(d, &key, &wilds)?)),
    };
    if !matches!(kind, Kind::Wild(_)) && get(d, b"wildcardProjection").is_some() {
        return bad("The field 'wildcardProjection' is only allowed in 'wildcard' indexes");
    }
    Ok((key, kind))
}
fn under(path: &str, base: &str) -> bool {
    base.is_empty() || path == base || path.strip_prefix(base).is_some_and(|r| r.starts_with('.'))
}
fn wildcard(d: &[u8], key: &[(Path, bool)], wilds: &[(usize, &str)]) -> Res<Wild> {
    if wilds.len() > 1 {
        return err(7246201, "Index Key can contain only one wildcard index field");
    }
    if get(d, b"v").is_some_and(|v| v.as_i64() == Some(1)) {
        return refuse("Index type 'wildcard' is not allowed with index version v: 1");
    }
    let (at, base) = wilds[0];
    let given = get(d, b"wildcardProjection");
    let mut others = key.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, (p, _))| &p.s);
    if let Some(p) = &given {
        if p.t != DOC {
            return err(TYPE, format!("The field 'wildcardProjection' must be a non-empty object, but got {}", type_name(p.t)));
        }
        if !base.is_empty() {
            return err(PARSE, "The field 'wildcardProjection' is only allowed when 'key' is {\"$**\": ±1}");
        }
        if is_empty(p.v) {
            return err(PARSE, "The 'wildcardProjection' field can't be an empty object");
        }
    } else if key.len() > 1 && base.is_empty() {
        return refuse("Compound wildcard indexes on all fields must also specify 'wildcardProjection' option");
    } else if let Some(p) = others.clone().find(|p| under(p, base) || under(base, p)) {
        return err(7246204, format!("A wildcard index field should not overlap with and index key fields if wildcard projection is empty, however '{p}' is overlapping with the wildcard index field."));
    }
    let proj = match given {
        None if base.is_empty() => Some((vec![], projection(EMPTY)?)),
        None => None,
        Some(p) => {
            let x = no_computed(p.v).and_then(|_| projection(p.v)).map_err(|e| {
                let why = e.msg.strip_prefix("Invalid $project :: caused by :: ").unwrap_or(&e.msg);
                Err { msg: format!("Failed to parse projection: wildcardProjection :: caused by :: {why}"), ..e }
            });
            let paths: Vec<_> = iter(p.v).map(|e| String::from_utf8_lossy(e.key).into_owned()).collect();
            if key.len() > 1
                && x.as_ref().err().is_none_or(|e| matches!(e.code, 31249 | 31250))
                && let Some((a, b)) = paths.iter().enumerate().find_map(|(i, a)| paths.iter().skip(i + 1).find(|b| under(a, b) || under(b, a)).map(|b| (a, b)))
            {
                return err(7246200, format!("Fields in Wildcard Projection cannot overlap, however '{a}' is overlapped with '{b}"));
            }
            let x = x?;
            // the other fields must be left out of it
            let out = |n: &str| (covers(p.v, n) == Cover::None || includes(p.v) && covers(p.v, n) == Cover::Partly) && (!under(n, "_id") || get(p.v, b"_id").is_some() || get(p.v, b"_id").is_none() && includes(p.v));
            if let Some(n) = others.find(|n| !out(n)) {
                let paths = || iter(p.v).map(|e| String::from_utf8_lossy(e.key).into_owned()).filter(|p| p != "_id");
                if includes(p.v) {
                    let with = paths().find(|p| under(n, p) || under(p, n)).unwrap_or_default();
                    return err(7246208, format!("Index Key and Wildcard Projection cannot contain overlapping fields, however '{n}' index field is overlapping with '{with}' wildcardProjection path"));
                }
                return err(7246209, format!("wildcardProjection paths must exclude all regular index fields, however '{n}'is not excluded"));
            }
            Some((p.v.to_vec(), x))
        }
    };
    Ok(Wild { at, base: base.split('.').filter(|s| !s.is_empty()).map(|s| s.as_bytes().into()).collect(), proj })
}
/// Does the projection name what to keep, rather than what to leave out?
fn includes(p: &[u8]) -> bool {
    iter(p).filter(|e| e.key != b"_id").any(|e| if e.t == DOC { includes(e.v) } else { e.truthy() })
}
fn no_computed(p: &[u8]) -> Res<()> {
    for e in iter(p) {
        if e.key.ends_with(b".$") {
            return err(31324, "Cannot use positional projection in aggregation projection");
        }
        if e.t == DOC && get(e.v, b"$elemMatch").is_some() {
            return err(INVALID_PIPELINE_OPERATOR, "Cannot use $elemMatch in this context");
        }
        if e.t == DOC && is_empty(e.v) {
            return err(51270, format!("Invalid empty sub-projection: {}", String::from_utf8_lossy(e.key)));
        }
        if let Some(s) = e.key.split(|b| *b == b'.').find(|s| s.starts_with(b"$")) {
            return err(16410, format!("Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not start with '$', given '{}'.", String::from_utf8_lossy(s)));
        }
        if e.t == DOC && !is_empty(e.v) && iter(e.v).next().is_some_and(|f| !f.key.starts_with(b"$")) {
            no_computed(e.v)?;
        } else if !e.is_num() && e.t != BOOL {
            if e.t == DOC && crate::language::expr::parse(&e).is_err_and(|x| x.code == INVALID_PIPELINE_OPERATOR) {
                return err(31325, format!("Unknown expression {}", iter(e.v).next().map_or("".into(), |f| String::from_utf8_lossy(f.key))));
            }
            return err(51271, "Bad projection specification, cannot use computed fields when parsing a spec in kBanComputedFields mode");
        }
    }
    Ok(())
}
/// A wildcard's projection leaves _id out unless it names it.
fn projection(p: &[u8]) -> Res<Proj> {
    let mut o = vec![];
    let at = o.begin();
    iter(p).for_each(|e| o.el(&e));
    if get(p, b"_id").is_none() {
        o.i32("_id", 0);
    }
    o.end(at);
    Proj::parse(&o, false)
}
#[derive(PartialEq, Clone, Copy)]
pub enum Cover {
    None,
    /// Something inside the path may be left out.
    Partly,
    Full,
}
/// The paths that a projection names, in order, and whether it keeps them.
pub fn flat(proj: &[u8]) -> Vec<(String, bool)> {
    fn add(d: &[u8], pre: &str, out: &mut Vec<(String, bool)>) {
        for e in iter(d) {
            let p = format!("{pre}{}", String::from_utf8_lossy(e.key));
            if e.t == DOC { add(e.v, &format!("{p}."), out) } else { out.push((p, e.truthy())) }
        }
    }
    let mut all = vec![];
    add(proj, "", &mut all);
    all.sort();
    // it leaves _id out anyway
    if all.len() > 1 {
        all.retain(|x| x.1 || x.0 != "_id");
    }
    all
}
/// Are the values at a path among those that a wildcardProjection lets through?
fn covers(proj: &[u8], path: &str) -> Cover {
    let all = flat(proj);
    if under(path, "_id") {
        return if all.iter().any(|(p, yes)| *yes && (under(path, p) || p == "_id")) { Cover::Full } else { Cover::None };
    }
    let named = |(p, _): &&(String, bool)| p != "_id";
    let include = match all.iter().find(named) {
        Some((_, yes)) => *yes,
        None => all.iter().any(|(p, yes)| p == "_id" && *yes),
    };
    if all.iter().filter(named).any(|(p, _)| under(path, p)) {
        return if include { Cover::Full } else { Cover::None };
    }
    let inside = all.iter().filter(named).any(|(p, _)| under(p, path));
    match (include, inside) {
        (_, true) => Cover::Partly,
        (true, false) => Cover::None,
        (false, false) => Cover::Full,
    }
}
impl Wild {
    /// Does it have keys for the values at a path?
    pub fn has(&self, path: &str) -> Cover {
        let base = self.base.iter().map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join(".");
        if !under(path, &base) {
            return if under(&base, path) { Cover::Partly } else { Cover::None };
        }
        self.proj.as_ref().map_or(Cover::Full, |(p, _)| covers(p, path))
    }
}

/// Refuses what MongoDB refuses in a new index. Def::parse is laxer, as it also reads what is stored.
pub fn check(d: &[u8], def: &Def) -> Res<()> {
    match refused(d, def) {
        // these are only met when the index is made
        Err(e) if !matches!(e.code, INVALID_INDEX_SPECIFICATION_OPTION | 16764 | 31303 | 13103) && !["The index name", "The field 'key' for an _id"].iter().any(|s| e.msg.starts_with(s)) => in_spec(d, Err(e)),
        r => r,
    }
}
fn refused(d: &[u8], def: &Def) -> Res<()> {
    let k = opt_doc(d, "key");
    if matches!(def.kind, Kind::Text(_)) {
        // it has two fields of its own, whatever it was asked for with
        ttl(d, 2)?;
    }
    if let Some(e) = iter(k).next().filter(|e| iter(k).count() == 1 && e.key == b"_id" && e.t == DOUBLE && e.as_f64().trunc() != e.as_f64() && e.as_f64().trunc().abs() == 1.0) {
        return bad(format!("The field 'key' for an _id index must be {{_id: 1}}, but got {{ {} }}", format_args!("_id: {}", json(&e))));
    }
    let on_id = iter(k).count() == 1 && iter(k).next().is_some_and(|e| e.key == b"_id" && e.is_num() && e.as_f64().abs() == 1.0);
    let clustered = get(d, b"clustered");
    if let Some(e) = clustered {
        if !e.truthy() {
            return err(6492800, format!("Value '{}' for field 'clustered' is invalid", json(&e)));
        }
        if !def.unique {
            return refuse("The 'unique' field is required when 'clustered' is specified");
        }
        if let Some(e) = iter(d).find(|e| !matches!(e.key, b"key" | b"name" | b"v" | b"clustered" | b"unique" | b"expireAfterSeconds" | b"collation")) {
            return in_spec(d, err(INVALID_INDEX_SPECIFICATION_OPTION, format!("The field '{}' is not valid for a clustered index specification. Specification: {}", String::from_utf8_lossy(e.key), shown(d))));
        }
    } else if on_id {
        if let Some(e) = iter(d).find(|e| !matches!(e.key, b"key" | b"name" | b"v" | b"ns" | b"collation" | b"clustered" | b"originalSpec")) {
            return err(INVALID_INDEX_SPECIFICATION_OPTION, format!("The field '{}' is not valid for an _id index specification. Specification: {}", String::from_utf8_lossy(e.key), with_version(d)));
        }
    }
    if on_id && def.key[0].1 {
        return bad(format!("The field 'key' for an _id index must be {{_id: 1}}, but got {}", shown(k)));
    }
    if k.len() > 2048 {
        return refuse("Index key pattern too large.");
    }
    match get(d, b"name") {
        Some(n) if n.t != STR => return err(TYPE, format!("The field 'name' must be a string, but got {}", type_name(n.t))),
        Some(n) if n.str_bytes().contains(&0) => return refuse("index name cannot contain NUL bytes"),
        Some(n) if n.as_str() == Some("") => return refuse("index name cannot be empty"),
        Some(n) if n.as_str() == Some("*") => return bad("The index name '*' is not valid."),
        Some(n) if n.as_str() == Some("_id_") && !on_id => return bad(format!("The index name '_id_' is reserved for the _id index, which must have key pattern {{_id: 1}}, found key: {}", shown(k))),
        _ => {}
    }
    for o in ["unique", "sparse", "background", "prepareUnique", "dropDups"] {
        if let Some(e) = get(d, o.as_bytes()).filter(|e| !e.is_num() && e.t != BOOL) {
            return err(TYPE, format!("The field '{o} has value {o}: {}, which is not convertible to bool", json(&e)));
        }
    }
    match get(d, b"v") {
        Some(v) if !v.is_num() => return err(TYPE, format!("The field 'v' must be a number, but got {}", type_name(v.t))),
        Some(v) if v.as_f64() as i32 as f64 != v.as_f64() => return bad(format!("Index version must be representable as a 32-bit integer, but got {}", json(&v))),
        Some(v) if !matches!(v.as_i64(), Some(1 | 2)) => return refuse(format!("Invalid index specification {}; cannot create an index with v={}", shown(d), json(&v))),
        _ => {}
    }
    match get(d, b"storageEngine") {
        Some(s) if s.t != DOC => return refuse("\"storageEngine\" options must be a document if present"),
        Some(s) if iter(s.v).any(|e| e.key != b"wiredTiger") => {
            let n = iter(s.v).find(|e| e.key != b"wiredTiger").unwrap();
            return err(INVALID_OPTIONS, format!("{} is not a registered storage engine for this server", String::from_utf8_lossy(n.key)));
        }
        Some(s) if is_empty(s.v) => return refuse("Empty \"storageEngine\" options are invalid. Please remove the field or include valid options."),
        _ => {}
    }
    for o in ["bits", "min", "max", "2dsphereIndexVersion", "coarsestIndexedLevel", "finestIndexedLevel"] {
        if let Some(e) = get(d, o.as_bytes()).filter(|e| !e.is_num()) {
            return err(TYPE, format!("The field '{o}' must be a number, but got {}", type_name(e.t)));
        }
    }
    if let Some(e) = get(d, b"hidden").filter(|e| e.t != BOOL) {
        return err(TYPE, format!("The field 'hidden' must be a bool, but got {}", type_name(e.t)));
    }
    if def.unique && def.prepare {
        return refuse(format!("Invalid index specification {}; cannot create an index with the 'unique' option and the 'prepareUnique' option", shown(d)));
    }
    if get(d, b"weights").is_some() && !matches!(def.kind, Kind::Text(_)) {
        return refuse(format!("Invalid index specification {}; the field 'weights' can only be specified with text indexes", shown(d)));
    }
    if let Some((p, m)) = &def.partial {
        in_spec(d, partial(p, m))?;
    }
    match &def.kind {
        Kind::Hashed if def.unique => return err(16764, "Currently hashed indexes cannot guarantee uniqueness. Use a regular index."),
        Kind::Hashed if iter(k).filter(|e| e.t == STR).count() > 1 => {
            return err(31303, format!("A maximum of one index field is allowed to be hashed but found {} for 'key' {}", iter(k).filter(|e| e.t == STR).count(), shown(k)));
        }
        Kind::Wild(_) => {
            if let Some(o) = [("unique", def.unique), ("sparse", def.sparse), ("expireAfterSeconds", def.ttl.is_some())].iter().find(|o| o.1) {
                let why = if o.0 == "expireAfterSeconds" { "cannot make a TTL index :: caused by :: " } else { "" };
                return refuse(format!("{why}Index type 'wildcard' does not support the '{}' option", o.0));
            }
        }
        Kind::Text(_) | Kind::Geo(_) if def.rule.is_some() && iter(k).any(|e| matches!(e.as_str(), Some("text" | "2d"))) => {
            let kind = iter(k).find_map(|e| e.as_str().map(str::to_string)).unwrap_or_default();
            return refuse(format!("Index type '{kind}' does not support collation: {}", shown(&def.rule.unwrap().to_doc())));
        }
        _ => {}
    }
    if def.key.len() > 32 {
        return err(13103, "too many compound keys");
    }
    Ok(())
}
/// Refuses the filters of a partial index that MongoDB cannot tell apart from others.
fn partial(p: &[u8], m: &M) -> Res<()> {
    fn banned(p: &[u8]) -> Res<()> {
        for e in iter(p) {
            match e.key {
                b"$expr" | b"$jsonSchema" => return err(QUERY_FEATURE_NOT_ALLOWED, format!("{} is not allowed in this context", String::from_utf8_lossy(e.key))),
                b"$text" | b"$where" => return bad(format!("{} is not allowed in this context", String::from_utf8_lossy(e.key))),
                b"$alwaysTrue" | b"$alwaysFalse" => return refuse(format!("Expression not supported in partial index: {}: 1", String::from_utf8_lossy(e.key))),
                b"$and" | b"$or" | b"$nor" | b"$_internalSchemaXor" => e.items().try_for_each(|x| banned(x.v))?,
                _ => {}
            }
        }
        Ok(())
    }
    fn go(m: &M) -> Option<String> {
        match m {
            M::And(v) | M::Or(v) => v.iter().find_map(go),
            M::Xor(_) => Some("$_internalSchemaXor".into()),
            M::Not(m) if matches!(**m, M::Or(_)) => Some("$nor".into()),
            M::Not(_) => Some("$not".into()),
            M::Sample(_) => Some("$sampleRate".into()),
            M::Text(_) | M::Part(_) => Some("$text".into()),
            M::Path(p, x) => {
                let op = match x {
                    P::Mod(..) => "mod",
                    P::Regex(..) => "regex",
                    P::Elem(_) => "$elemMatch",
                    P::Size(_) => "$size",
                    P::Bits(..) => "$bits",
                    _ => return None,
                };
                Some(format!("{} {op}", p.s))
            }
            _ => None,
        }
    }
    banned(p)?;
    match go(m) {
        Some(what) => refuse(format!("Expression not supported in partial index: {what}")),
        None => Ok(()),
    }
}

// ---- keys ----

/// The value at a path, or None when an array is in the way.
fn plain<'a>(doc: &'a [u8], p: &Path) -> Option<El<'a>> {
    let mut e = El { t: DOC, key: b"", v: doc };
    for s in &p.segs {
        match e.t {
            DOC => e = get(e.v, s).unwrap_or(El::MISSING),
            ARRAY if s.iter().all(u8::is_ascii_digit) => e = get(e.v, s).unwrap_or(El::MISSING),
            ARRAY => return None,
            _ => return Some(El::MISSING),
        }
    }
    (e.t != ARRAY).then_some(e)
}
/// Shortens what came after `from`, so that the parts behind it keep their place in the key.
fn shorten(k: &mut Vec<u8>, from: usize, max: usize) {
    if k.len() - from > max {
        let mut tail = k.split_off(from);
        cut_key(&mut tail);
        let hash = tail.split_off(tail.len() - 16);
        k.extend_from_slice(&tail[..max - 16]);
        k.extend_from_slice(&hash);
    }
}
/// What a key of a text index starts with: the values of the fields before the text, then a term.
pub fn text_prefix<'a>(def: &Def, values: impl Iterator<Item = El<'a>>) -> Vec<u8> {
    let mut k = vec![];
    for (e, (_, desc)) in values.zip(&def.key) {
        encode_dir(&e, *desc, &mut k);
    }
    shorten(&mut k, 0, 400);
    k
}
pub fn text_term(k: &mut Vec<u8>, term: &str) {
    let from = k.len();
    k.extend_from_slice(term.as_bytes());
    shorten(k, from, 400);
    k.push(0);
}
/// The score that a key holds behind its term: larger ones come first.
pub fn text_score(k: &[u8]) -> f64 {
    k.first_chunk().map_or(0.0, |b| f64::from_bits(!u64::from_be_bytes(*b)))
}
impl Text {
    pub fn keys(&self, def: &Def, doc: &[u8], k: &mut Keys) -> Res<()> {
        k.seen.iter_mut().for_each(|s| *s = SEEN_OTHER);
        let (pre, tail) = self.around(def, doc)?;
        let mut size = 0;
        let mut add = |term: &str, score: f64| {
            let mut key = Vec::with_capacity(pre.len() + term.len() + 9 + tail.len());
            text_key(&mut key, &pre, term, score, &tail);
            if key.len() > MAX_KEY {
                cut_key(&mut key);
                k.cut = true;
            }
            size += key.len() + 24;
            k.v.push(key);
        };
        match self.reader.try_lock() {
            Ok(mut r) => r.each(&self.spec, doc, &mut add)?,
            Err(_) => text::Reader::new(&self.spec).each(&self.spec, doc, &mut add)?,
        }
        too_large(size, &def.name)?;
        k.multikey = k.v.len() > 1;
        Ok(())
    }
    /// What stands before the terms in the keys of a document, and behind their scores.
    fn around(&self, def: &Def, doc: &[u8]) -> Res<(Vec<u8>, Vec<u8>)> {
        let value = |(p, _): &(Path, bool)| match plain(doc, p) {
            Some(e) => Ok(e),
            None => err(CANNOT_BUILD_INDEX_KEYS, format!("Field '{}' of text index contains an array in document: {}", p.s, shown(doc))),
        };
        let before = def.key[..self.before].iter().map(value).collect::<Res<Vec<_>>>()?;
        let mut tail = vec![];
        for f in &def.key[self.before + 2..] {
            encode_dir(&value(f)?, f.1, &mut tail);
        }
        Ok((text_prefix(def, before.into_iter()), tail))
    }
    /// For the documents of a whole collection.
    pub fn reader(&self) -> text::Reader {
        text::Reader::large(&self.spec)
    }
    /// keys() for many documents, with a reader of its own.
    pub fn gather(&self, def: &Def, doc: &[u8], reader: &mut text::Reader, told: &mut Keys, run: &mut Run) -> Res<()> {
        told.seen.iter_mut().for_each(|s| *s = SEEN_OTHER);
        let (pre, tail) = self.around(def, doc)?;
        let mut r = Ok(());
        reader.each(&self.spec, doc, |term, score| {
            if r.is_ok() {
                r = run.add(&def.name, |o| text_key(o, &pre, term, score, &tail)).map(|cut| told.cut |= cut);
            }
        })?;
        told.multikey |= run.some() > 1;
        r
    }
}
fn text_key(o: &mut Vec<u8>, pre: &[u8], term: &str, score: f64, tail: &[u8]) {
    o.extend_from_slice(pre);
    text_term(o, term);
    o.extend_from_slice(&(!score.to_bits()).to_be_bytes());
    o.extend_from_slice(tail);
}
impl Text {
    /// The parts of a document's key, by the names of the fields.
    pub fn values_of(&self, def: &Def, doc: &[u8], key: &[u8]) -> Option<Vec<u8>> {
        let score = |term: &str| {
            let before = def.key[..self.before].iter().map(|(p, _)| plain(doc, p).unwrap_or(El::MISSING));
            let mut k = text_prefix(def, before);
            text_term(&mut k, term);
            key.strip_prefix(&k[..]).map(text_score)
        };
        let (term, score) = text::terms(&self.spec, doc).ok()?.into_iter().find_map(|(t, _)| score(&t).map(|s| (t, s)))?;
        let mut o = vec![];
        let at = o.begin();
        for (p, _) in &def.key {
            match &p.s[..] {
                "_fts" => o.str("_fts", &term),
                "_ftsx" => o.f64("_ftsx", score),
                s => match plain(doc, p).filter(|e| e.t != MISSING) {
                    Some(e) => o.raw(e.t, s.as_bytes(), e.v),
                    None => o.raw(NULL, s.as_bytes(), &[]),
                },
            }
        }
        o.end(at);
        Some(o)
    }
}
/// A path as it stands in the keys of a wildcard index; None is for documents that have no field there.
pub fn wild_path(path: Option<&[u8]>, o: &mut Vec<u8>) {
    o.push(path.is_some() as u8);
    o.extend_from_slice(path.unwrap_or(b""));
    o.push(0);
}
impl Wild {
    pub fn keys(&self, def: &Def, doc: &[u8], k: &mut Keys) -> Res<()> {
        self.find(def, doc, k, None).map(|_| ())
    }
    pub fn values_of(&self, def: &Def, doc: &[u8], key: &[u8]) -> Option<Vec<u8>> {
        let mut k = Keys::default();
        let part = self.find(def, doc, &mut k, Some(key)).ok()??;
        let mut o = vec![];
        let at = o.begin();
        for (i, (p, _)) in def.key.iter().enumerate() {
            if i == self.at {
                iter(&part).for_each(|e| o.el(&e));
            } else {
                let e = plain(doc, p).filter(|e| e.t != MISSING).unwrap_or(El { t: NULL, key: b"", v: b"" });
                o.raw(e.t, p.s.as_bytes(), e.v);
            }
        }
        o.end(at);
        Some(o)
    }
    /// keys() for many documents: goes through one that has no array. False: it has, or it lacks all fields.
    pub fn gather(&self, def: &Def, doc: &[u8], told: &mut Keys, run: &mut Run) -> Res<bool> {
        if self.proj.is_some() || def.key.len() > 1 {
            return Ok(false);
        }
        told.seen.iter_mut().for_each(|s| *s = SEEN_OTHER);
        let mut e = El { t: DOC, key: b"", v: doc };
        for s in &self.base {
            if e.t != DOC {
                return Ok(false);
            }
            let Some(x) = get(e.v, s) else { return Ok(true) };
            e = x;
        }
        let mut path = self.base.join(&b'.');
        if path.is_empty() || e.t == DOC && !is_empty(e.v) { flat_doc(def, e.v, &mut path, told, run) } else if e.t == ARRAY { Ok(false) } else { flat_leaf(def, &e, &path, told, run) }
    }
    fn find(&self, def: &Def, doc: &[u8], k: &mut Keys, want: Option<&[u8]>) -> Res<Option<Vec<u8>>> {
        k.seen.iter_mut().for_each(|s| *s = SEEN_OTHER);
        let (mut pre, mut post, mut any) = (vec![], vec![], false);
        for (i, (p, desc)) in def.key.iter().enumerate().filter(|(i, _)| *i != self.at) {
            let Some(e) = plain(doc, p) else { return err(7246301, format!("field {} cannot be indexed as an array (multikey)", p.s)) };
            any |= e.t != MISSING;
            encode_dir(&e, *desc, if i < self.at { &mut pre } else { &mut post });
        }
        let mut w = Leaves { want: want.map(|w| (w, vec![])), def, k, pre: &pre, post: &post, path: vec![], arrays: BTreeSet::new(), desc: def.key[self.at].1, size: 0 };
        let mut own = vec![];
        let mut e = El { t: DOC, key: b"", v: doc };
        if let Some((_, p)) = &self.proj {
            p.apply(doc, &M::True, &mut own)?;
            e.v = &own;
        }
        w.down(e, &self.base)?;
        w.k.paths = std::mem::take(&mut w.arrays).into_iter().collect();
        if w.k.v.is_empty() && any {
            let none = El { t: MINKEY, key: b"", v: b"" };
            w.add(None, &none)?;
        }
        Ok(w.want.map(|w| w.1).filter(|w| !w.is_empty()))
    }
}
/// Adds the key of one value in a wildcard index with no other field.
fn flat_leaf(def: &Def, e: &El, path: &[u8], told: &mut Keys, run: &mut Run) -> Res<bool> {
    let cut = run.add(&def.name, |o| {
        wild_path(Some(path), o);
        encode_dir(e, def.key[0].1, o);
    })?;
    told.cut |= cut;
    Ok(true)
}
/// The same for all values in a document. False: there is an array.
fn flat_doc(def: &Def, d: &[u8], path: &mut Vec<u8>, told: &mut Keys, run: &mut Run) -> Res<bool> {
    for e in iter(d).filter(|e| !e.key.contains(&b'.')) {
        let n = path.len();
        if n > 0 {
            path.push(b'.');
        }
        path.extend_from_slice(e.key);
        let went = match e.t {
            ARRAY => false,
            DOC if !is_empty(e.v) => flat_doc(def, e.v, path, told, run)?,
            _ => flat_leaf(def, &e, path, told, run)?,
        };
        path.truncate(n);
        if !went {
            return Ok(false);
        }
    }
    Ok(true)
}
/// Collects the values at the ends of all paths.
struct Leaves<'a> {
    /// A key to look out for, and what it stands for once found.
    want: Option<(&'a [u8], Vec<u8>)>,
    def: &'a Def,
    k: &'a mut Keys,
    pre: &'a [u8],
    post: &'a [u8],
    path: Vec<u8>,
    /// The paths that have an array. A set: a document may have very many.
    arrays: BTreeSet<Box<str>>,
    desc: bool,
    size: usize,
}
impl Leaves<'_> {
    fn add(&mut self, path: Option<&[u8]>, e: &El) -> Res<()> {
        let mut key = self.pre.to_vec();
        wild_path(path, &mut key);
        encode_dir(e, self.desc, &mut key);
        key.extend_from_slice(self.post);
        if key.len() > MAX_KEY {
            cut_key(&mut key);
            self.k.cut = true;
        }
        self.size += key.len() + 24;
        too_large(self.size, &self.def.name)?;
        if let Some((want, found)) = self.want.as_mut().filter(|w| w.0 == key && w.1.is_empty()) {
            let at = found.begin();
            let path = String::from_utf8_lossy(path.unwrap_or(b"")).into_owned();
            found.str("$_path", &path);
            found.raw(e.t, path.as_bytes(), e.v);
            found.end(at);
            *want = b"";
        }
        self.k.v.push(key);
        Ok(())
    }
    fn leaf(&mut self, e: &El) -> Res<()> {
        let path = std::mem::take(&mut self.path);
        let r = self.add(Some(&path), e);
        self.path = path;
        r
    }
    fn step(&mut self, name: &[u8]) -> usize {
        let n = self.path.len();
        if n > 0 {
            self.path.push(b'.');
        }
        self.path.extend_from_slice(name);
        n
    }
    /// Follows the fixed part of the path.
    fn down(&mut self, e: El, segs: &[Box<[u8]>]) -> Res<()> {
        let Some((s, rest)) = segs.split_first() else { return if self.path.is_empty() { self.doc(e.v) } else { self.value(&e) } };
        match e.t {
            DOC => {
                let Some(x) = get(e.v, s) else { return Ok(()) };
                let n = self.step(s);
                let r = self.down(x, rest);
                self.path.truncate(n);
                r
            }
            ARRAY => {
                self.array();
                iter(e.v).filter(|x| x.t == DOC).try_for_each(|x| self.down(x, segs))
            }
            _ => Ok(()),
        }
    }
    /// The path has an array in some document.
    fn array(&mut self) {
        self.k.multikey = true;
        let p = String::from_utf8_lossy(&self.path);
        if !self.arrays.contains(&*p) {
            self.arrays.insert(p.into());
        }
    }
    fn doc(&mut self, d: &[u8]) -> Res<()> {
        for e in iter(d).filter(|e| !e.key.contains(&b'.')) {
            let n = self.step(e.key);
            self.value(&e)?;
            self.path.truncate(n);
        }
        Ok(())
    }
    fn value(&mut self, e: &El) -> Res<()> {
        match e.t {
            DOC if !is_empty(e.v) => self.doc(e.v),
            ARRAY => {
                self.array();
                if is_empty(e.v) {
                    return self.leaf(&El { t: UNDEF, key: b"", v: b"" });
                }
                for x in iter(e.v) {
                    if x.t == DOC && !is_empty(x.v) { self.doc(x.v)? } else { self.leaf(&x)? }
                }
                Ok(())
            }
            _ => self.leaf(e),
        }
    }
}
/// Options that say nothing here but are listed as they were given.
pub fn extras(d: &[u8], text: bool) -> Vec<u8> {
    let mut o = vec![];
    let at = o.begin();
    for e in iter(d) {
        match e.key {
            b"background" => o.bool("background", e.truthy()),
            b"sparse" if !e.truthy() => o.bool("sparse", false),
            b"storageEngine" => o.el(&e),
            b"default_language" | b"language_override" if !text => o.el(&e),
            b"bucketSize" if e.is_num() => o.f64("bucketSize", e.as_f64()),
            _ => {}
        }
    }
    o.end(at);
    o
}
/// How many conditions stand inside each other, as they were written.
fn depth(d: &[u8]) -> usize {
    let (mut n, mut most) = (0, 0);
    for e in iter(d) {
        let (terms, deep) = match e.key {
            b"$and" | b"$or" | b"$nor" => (1, 1 + e.items().map(|x| depth(x.v)).max().unwrap_or(0)),
            _ if query::is_ops(&e) => (iter(e.v).count(), 1),
            _ => (1, 1),
        };
        (n, most) = (n + terms, most.max(deep));
    }
    most + (n > 1) as usize
}
/// The condition of a partial index, under its collation.
pub fn filter(d: &[u8], rule: collation::Rule) -> Res<Option<(Vec<u8>, M)>> {
    match get(d, b"partialFilterExpression") {
        None => Ok(None),
        Some(p) if p.t == DOC => {
            let m = collation::under(rule, || query::parse(p.v))?;
            if depth(p.v) > 4 { bad("partialFilterExpression depth may not exceed 4").map_err(|e| Err { code: CANNOT_CREATE_INDEX, ..e }) } else { Ok(Some((p.v.to_vec(), m))) }
        }
        Some(p) => err(TYPE, format!("The field 'partialFilterExpression' must be an object, but got {}", type_name(p.t))),
    }
}
pub fn ttl(d: &[u8], fields: usize) -> Res<Option<i64>> {
    ttl_of(d, fields).map_err(|e| if e.msg.contains("Index spec") { e } else { Err { msg: format!(". Index spec: {} :: caused by :: {}", shown(d), e.msg), ..e } })
}
fn ttl_of(d: &[u8], fields: usize) -> Res<Option<i64>> {
    let Some(t) = get(d, b"expireAfterSeconds") else { return Ok(None) };
    if !t.is_num() {
        return refuse(format!("TTL index 'expireAfterSeconds' option must be numeric, but received a type of '{}", type_name(t.t)));
    }
    let n = t.as_f64();
    if n.is_nan() {
        return refuse("TTL index 'expireAfterSeconds' option must not be NaN");
    }
    if n < 0.0 {
        return refuse("TTL index 'expireAfterSeconds' option cannot be less than 0");
    }
    if n > i32::MAX as f64 {
        return refuse("TTL index 'expireAfterSeconds' must be within the range of a 32-bit integer");
    }
    if fields > 1 {
        return refuse(format!("TTL indexes are single-field indexes, compound indexes do not support TTL. Index spec: {}", shown(d)));
    }
    Ok(Some(n as i64))
}
/// Can this index find the documents of a range of the shard key?
pub fn serves(ix: &[u8], key: &[u8]) -> bool {
    let k = opt_doc(ix, "key");
    iter(key).count() <= iter(k).count()
        && iter(key).zip(iter(k)).all(|(a, b)| a.key == b.key && (a.t == STR && a.v == b.v || a.is_num() && b.is_num() && b.as_f64().abs() == 1.0))
        && get(ix, b"partialFilterExpression").is_none()
        && !opt_bool(ix, "sparse", false)
        && get(ix, b"collation").is_none()
}

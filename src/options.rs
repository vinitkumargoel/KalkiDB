//! What a collection was created with: its limits, collation, validator, and whether it is really a view or a time series.
use crate::bson::*;
use crate::collation::{self, Rule};
use crate::err::*;
use crate::query::{self, M};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq)]
pub enum Level {
    Off,
    /// Documents that were already invalid may stay so.
    Moderate,
    Strict,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Error,
    Warn,
    ErrorAndLog,
}
impl Level {
    const NAMES: [(&'static str, Level); 3] = [("off", Level::Off), ("moderate", Level::Moderate), ("strict", Level::Strict)];
}
impl Action {
    const NAMES: [(&'static str, Action); 3] = [("error", Action::Error), ("warn", Action::Warn), ("errorAndLog", Action::ErrorAndLog)];
    pub fn name(self) -> &'static str {
        name_of(&Action::NAMES, &self)
    }
}
fn named<T: Copy>(cmd: &str, field: &str, of: &[(&'static str, T)], e: &El) -> Res<T> {
    let s = text(cmd, field, e)?;
    of.iter().find(|x| x.0 == s).map_or_else(|| bad(format!("Enumeration value '{s}' for field '{cmd}.{field}' is not a valid value.")), |x| Ok(x.1))
}
fn name_of<T: PartialEq>(of: &[(&'static str, T)], v: &T) -> &'static str {
    of.iter().find(|x| x.1 == *v).map_or("", |x| x.0)
}
pub fn wrong<T>(cmd: &str, field: &str, e: &El, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field '{cmd}.{field}' is the wrong type '{}', expected type '{want}'", type_name(e.t)))
}
fn text<'a>(cmd: &str, field: &str, e: &El<'a>) -> Res<&'a str> {
    e.as_str().filter(|_| e.t == STR).map_or_else(|| wrong(cmd, field, e, "string"), Ok)
}
fn object<'a>(cmd: &str, field: &str, e: &El<'a>) -> Res<&'a [u8]> {
    if e.t == DOC { Ok(e.v) } else { wrong(cmd, field, e, "object") }
}
fn number(cmd: &str, field: &str, e: &El) -> Res<i64> {
    match e.as_i64() {
        Some(i) if e.is_num() => Ok(i),
        _ if e.is_num() => Ok(e.as_f64() as i64),
        _ => err(TYPE, format!("BSON field '{cmd}.{field}' is the wrong type '{}', expected types '[long, int, decimal, double]'", type_name(e.t))),
    }
}
fn missing<T>(what: &str) -> Res<T> {
    err(40414, format!("BSON field '{what}' is missing but a required field"))
}
fn json(d: &[u8]) -> String {
    crate::expr::json(&El { t: DOC, key: b"", v: d })
}
pub fn invalid<T>(m: impl Into<String>) -> Res<T> {
    err(72, m)
}

/// A condition every document has to meet.
pub struct Check {
    pub doc: Vec<u8>,
    pub m: M,
}
impl Check {
    /// None for a validator that lets everything through.
    pub fn parse(d: &[u8], rule: Rule) -> Res<Option<Arc<Check>>> {
        if is_empty(d) {
            return Ok(None);
        }
        fn banned(d: &[u8]) -> Option<&'static str> {
            iter(d).find_map(|e| match e.key {
                b"$where" => Some("$where"),
                b"$text" => Some("$text"),
                b"$near" => Some("$near"),
                b"$nearSphere" => Some("$nearSphere"),
                b"$geoNear" => Some("$geoNear"),
                b"$and" | b"$or" | b"$nor" | b"$_internalSchemaXor" => e.items().filter(|x| x.t == DOC).find_map(|x| banned(x.v)),
                _ => None,
            })
        }
        if let Some(op) = banned(d) {
            return bad(format!("{op} is not allowed in this context"));
        }
        let m = collation::under(rule, || query::parse(d))?;
        repeats(d, false)?;
        Ok(Some(Arc::new(Check { doc: d.to_vec(), m })))
    }
}
/// Refuses what could judge the same document differently another time.
fn repeats(d: &[u8], computes: bool) -> Res<()> {
    for e in iter(d) {
        match e.key {
            b"$function" if computes => return err(4660800, "$function cannot be used inside a validator or profile filter."),
            b"$rand" if computes => return err(3040500, "$rand not allowed inside collection validators"),
            b"$sampleRate" if !computes => return err(3040500, "$rand not allowed inside collection validators"),
            b"$literal" => {}
            b"$expr" if !computes => {
                if matches!(e.t, DOC | ARRAY) {
                    repeats(e.v, true)?;
                }
            },
            _ if matches!(e.t, DOC | ARRAY) && (computes || matches!(e.key, b"$and" | b"$or" | b"$nor") || e.key.iter().all(u8::is_ascii_digit)) => repeats(e.v, computes)?,
            _ => {}
        }
    }
    Ok(())
}
/// A collection that holds measurements over time.
#[derive(Clone, PartialEq)]
pub struct Series {
    pub time: String,
    pub meta: Option<String>,
    /// None when the bucket sizes were given instead.
    granularity: Option<&'static str>,
    span: i64,
    /// The bucket sizes are still those it was created with.
    fixed: bool,
}
const SPANS: [(&str, i64); 3] = [("seconds", 3600), ("minutes", 86400), ("hours", 2592000)];
impl Series {
    pub fn parse(d: &[u8], ns: &str) -> Res<Series> {
        const AT: &str = "create.timeseries";
        let (mut time, mut meta, mut granularity, mut span, mut round, mut fixed) = (None, None, None, None, None, true);
        for e in iter(d) {
            match e.key {
                b"timeField" => time = Some(text(AT, "timeField", &e)?.to_string()),
                b"metaField" => meta = Some(text(AT, "metaField", &e)?.to_string()),
                b"granularity" => granularity = Some(named(AT, "granularity", &SPANS.map(|x| (x.0, x)), &e)?),
                b"bucketMaxSpanSeconds" => span = Some(number(AT, "bucketMaxSpanSeconds", &e)?),
                b"bucketRoundingSeconds" => round = Some(number(AT, "bucketRoundingSeconds", &e)?),
                b"fixedBucketing" => fixed = e.truthy(),
                k => return err(40415, format!("BSON field '{AT}.{}' is an unknown field.", String::from_utf8_lossy(k))),
            }
        }
        let Some(time) = time else { return missing("create.timeseries.timeField") };
        if [Some(&time), meta.as_ref()].into_iter().flatten().any(|f| f.starts_with('$')) {
            return bad("The 'timeField' or 'metaField' cannot start with '$'");
        }
        for (k, v) in [("timeField", Some(&time)), ("metaField", meta.as_ref())] {
            if v.is_some_and(|v| v.contains('.')) {
                return invalid(format!("{ns}: '{k}' must be a top-level field and not contain a '.'"));
            }
        }
        if meta.as_deref() == Some("_id") {
            return invalid("'metaField' cannot be \"_id\"");
        }
        if meta.as_ref() == Some(&time) {
            return invalid("'metaField' cannot be the same as 'timeField'");
        }
        for (k, v) in [("bucketMaxSpanSeconds", span), ("bucketRoundingSeconds", round)] {
            if let Some(v) = v.filter(|v| !(1..=31536000).contains(v)) {
                let (side, end) = if v < 1 { (">=", 1) } else { ("<=", 31536000) };
                return bad(format!("BSON field '{k}' value must be {side} {end}, actual value '{v}'"));
            }
        }
        // as the catalog keeps it: a granularity with the span that goes with it
        if granularity.is_some_and(|g| round.is_none() && span.is_none_or(|s| s == g.1)) || span.is_none() && round.is_none() {
            let g = granularity.unwrap_or(SPANS[0]);
            return Ok(Series { time, meta, granularity: Some(g.0), span: g.1, fixed });
        }
        if granularity.is_some_and(|g| g.0 != "seconds") {
            return invalid("Failed to create timeseries collection :: caused by :: Timeseries 'granularity' is not allowed with bucketing parameters");
        }
        if span != round {
            return invalid("Failed to create timeseries collection :: caused by :: Time-series 'bucketRoundingSeconds' must be equal to 'bucketMaxSpanSeconds'");
        }
        Ok(Series { time, meta, granularity: None, span: span.unwrap(), fixed })
    }
    /// The last time that expires now. MongoDB deletes whole buckets, and each only when the last time it could hold has expired.
    pub fn due(&self, secs: i64) -> i64 {
        let end = crate::exec::now_ms() / 1000 - secs - self.span;
        let round = match self.granularity {
            Some("seconds") => 60,
            Some("minutes") => 3600,
            Some(_) => 86400,
            None => self.span,
        };
        (end.div_euclid(round) + 1) * round * 1000 - 1
    }
    fn put(&self, o: &mut Vec<u8>) {
        let d = o.begin_el(DOC, b"timeseries");
        o.str("timeField", &self.time);
        if let Some(m) = &self.meta {
            o.str("metaField", m);
        }
        match self.granularity {
            Some(g) => o.str("granularity", g),
            None => o.int("bucketRoundingSeconds", self.span),
        }
        o.int("bucketMaxSpanSeconds", self.span);
        o.bool("fixedBucketing", self.fixed);
        o.end(d);
    }
    /// What collMod makes of it.
    pub fn change(&self, d: &[u8]) -> Res<Series> {
        const AT: &str = "collMod.timeseries";
        let (mut g, mut span, mut round) = (None, None, None);
        for e in iter(d) {
            match e.key {
                b"granularity" => g = Some(named(AT, "granularity", &SPANS.map(|x| (x.0, x)), &e)?),
                b"bucketMaxSpanSeconds" => span = Some(number(AT, "bucketMaxSpanSeconds", &e)?),
                b"bucketRoundingSeconds" => round = Some(number(AT, "bucketRoundingSeconds", &e)?),
                k => return err(40415, format!("BSON field '{AT}.{}' is an unknown field.", String::from_utf8_lossy(k))),
            }
        }
        if let Some(g) = g {
            let at = |n: &str| SPANS.iter().position(|x| x.0 == n);
            let have = self.granularity.and_then(at);
            if have.is_none_or(|h| at(g.0).unwrap() < h) || span.is_some_and(|s| s != g.1) {
                return invalid("Invalid transition for timeseries.granularity. Can only transition from 'seconds' to 'minutes' or 'minutes' to 'hours'.");
            }
            return Ok(Series { granularity: Some(g.0), span: g.1, fixed: self.fixed && g.1 == self.span, ..self.clone() });
        }
        if span.is_none() && round.is_none() {
            return Ok(self.clone());
        }
        if span != round {
            return invalid("Time-series 'bucketRoundingSeconds' must be equal to 'bucketMaxSpanSeconds'");
        }
        if span < Some(self.span) {
            return invalid("Timeseries 'bucketMaxSpanSeconds' needs to be equal or greater to transition to a larger bucket");
        }
        Ok(Series { granularity: None, span: span.unwrap(), fixed: self.fixed && span == Some(self.span), ..self.clone() })
    }
    /// For the $out that names these options.
    pub fn out(d: &[u8], ns: &str) -> Res<Series> {
        Series::parse(d, ns).map_err(|e| e.inside("Creation of temporary $out collection failed"))
    }
    /// Refuses to fill a series with documents meant for another kind.
    pub fn agrees(&self, given: &[u8], ns: &str) -> Res<()> {
        if Series::parse(given, ns).is_ok_and(|s| Series { fixed: self.fixed, ..s } == *self) {
            return Ok(());
        }
        let mut have = vec![];
        let at = have.begin();
        self.put(&mut have);
        have.end(at);
        let have = json(&have);
        err(7406103, format!("Time-series options inputted must match the existing time-series collection. Received: {}Found: {}", json(given), &have[2..have.len() - 2]))
    }
    /// The index MongoDB gives them.
    pub fn index(&self) -> Option<Vec<u8>> {
        let meta = self.meta.as_deref()?;
        let mut d = vec![];
        let a = d.begin();
        let k = d.begin_el(DOC, b"key");
        d.i32(meta, 1);
        d.i32(&self.time, 1);
        d.end(k);
        d.str("name", &format!("{meta}_1_{}_1", self.time));
        d.end(a);
        Some(d)
    }
    /// A measurement as it is stored: its time and what it belongs to come first.
    pub fn arrange(&self, d: &[u8]) -> Res<Vec<u8>> {
        let Some(t) = get(d, self.time.as_bytes()).filter(|t| t.t == DATE) else {
            return bad(format!("'{}' must be present and contain a valid BSON UTC datetime value", self.time));
        };
        let mut o = Vec::with_capacity(d.len());
        let a = o.begin();
        o.el(&t);
        let meta = self.meta.as_ref().map_or(&b""[..], |m| m.as_bytes());
        if let Some(m) = self.meta.as_ref().and_then(|m| get(d, m.as_bytes())) {
            sorted(&m, m.key, &mut o);
        }
        iter(d).filter(|e| e.key != t.key && (e.key != meta || self.meta.is_none())).for_each(|e| o.el(&e));
        o.end(a);
        Ok(o)
    }
    /// Does a filter or an update stay with what the measurements belong to?
    pub fn is_meta(&self, path: &str) -> bool {
        self.meta.as_ref().is_some_and(|m| path == m || path.strip_prefix(&m[..]).is_some_and(|r| r.starts_with('.')))
    }
}
/// Writes a value with the fields of its documents in alphabetical order: how measurements are told apart by what they belong to.
fn sorted(e: &El, key: &[u8], o: &mut Vec<u8>) {
    if e.t != DOC && e.t != ARRAY {
        return o.raw(e.t, key, e.v);
    }
    let mut v: Vec<El> = iter(e.v).collect();
    if e.t == DOC {
        v.sort_by(|a, b| a.key.cmp(b.key));
    }
    let d = o.begin_el(e.t, key);
    v.iter().for_each(|x| sorted(x, x.key, o));
    o.end(d);
}
#[derive(Clone, PartialEq)]
pub struct View {
    pub on: String,
    /// The stages, as an array.
    pub pipeline: Vec<u8>,
}
#[derive(Clone, Default)]
pub struct Options {
    /// Most bytes and documents a capped collection keeps.
    pub capped: Option<(i64, i64)>,
    /// Keep the documents from before and after each change for change streams.
    pub images: bool,
    /// Settings that are shown again and change nothing here.
    pub engine: Option<Vec<u8>>,
    pub defaults: Option<Vec<u8>>,
    pub check: Option<Arc<Check>>,
    pub level: Option<Level>,
    pub action: Option<Action>,
    pub rule: Rule,
    pub view: Option<View>,
    /// The name of the index the documents are kept in the order of.
    pub clustered: Option<String>,
    pub expire: Option<i64>,
    pub series: Option<Series>,
}
/// Longest time after which documents may expire.
pub fn expiry(e: &El, off: &str) -> Res<Option<i64>> {
    if let Some(s) = e.as_str() {
        if s == "off" {
            return Ok(None);
        }
        return invalid(format!("Invalid string value for the '{off}' option. Got: '{s}'. Accepted value is 'off'"));
    }
    let n = number("create", "expireAfterSeconds", e)?;
    if n < 0 {
        return invalid("TTL index 'expireAfterSeconds' option cannot be less than 0");
    }
    if n > i32::MAX as i64 {
        return invalid(format!("TTL index 'expireAfterSeconds' option must be within an acceptable range, try a lower number. Got: {n}"));
    }
    Ok(Some(n))
}
pub fn images(cmd: &str, e: &El) -> Res<bool> {
    let d = object(cmd, "changeStreamPreAndPostImages", e)?;
    let at = format!("{cmd}.changeStreamPreAndPostImages");
    for x in iter(d) {
        if x.key != b"enabled" {
            return err(40415, format!("BSON field '{at}.{}' is an unknown field.", String::from_utf8_lossy(x.key)));
        }
        if x.t != BOOL {
            return wrong(&at, "enabled", &x, "bool");
        }
    }
    get(d, b"enabled").map_or_else(|| missing(&format!("{at}.enabled")), |x| Ok(x.truthy()))
}
pub fn level(cmd: &str, e: &El) -> Res<Level> {
    named(cmd, "validationLevel", &Level::NAMES, e)
}
pub fn action(cmd: &str, e: &El) -> Res<Action> {
    named(cmd, "validationAction", &Action::NAMES, e)
}
pub fn view_on(cmd: &str, e: &El) -> Res<String> {
    match text(cmd, "viewOn", e)? {
        "" => bad("'viewOn' cannot be empty"),
        on => shown(on),
    }
}
/// The name of the collection that a view shows.
fn shown(on: &str) -> Res<String> {
    if on.contains('$') {
        return err(73, format!("invalid name for 'viewOn': {on}"));
    }
    if on.starts_with('.') {
        return err(73, format!("Collection names cannot start with '.': {on}"));
    }
    Ok(on.into())
}
/// The stages of a view, checked for those a view cannot have.
pub fn pipeline(cmd: &str, e: &El, ns: &str) -> Res<Vec<u8>> {
    if e.t != ARRAY {
        return wrong(cmd, "pipeline", e, "array");
    }
    if let Some(x) = iter(e.v).find(|x| x.t != DOC) {
        return wrong(&format!("{cmd}.pipeline"), &String::from_utf8_lossy(x.key), &x, "object");
    }
    fn writes(ns: &str, p: &El) -> Res<()> {
        for (i, s) in p.items().enumerate() {
            let Some(x) = s.items().next() else { continue };
            if matches!(x.key, b"$out" | b"$merge") {
                let k = String::from_utf8_lossy(x.key);
                return err(
                    167,
                    format!("Invalid pipeline for view {ns} :: caused by :: The aggregation stage {k} in location {i} of the pipeline cannot be used in the view definition of {ns} because it writes to disk"),
                );
            }
            if x.key == b"$changeStream" {
                return err(167, format!("Invalid pipeline for view {ns} :: caused by :: $changeStream cannot be used in a view definition"));
            }
        }
        Ok(())
    }
    writes(ns, e)?;
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    crate::stage::parse(e, &crate::stage::At { db, coll: Some(name) })?;
    Ok(e.v.to_vec())
}
impl Options {
    /// Reads the options of a create command, or what the catalog kept of them.
    pub fn parse(b: &[u8], ns: &str) -> Res<Options> {
        const C: &str = "create";
        let mut o = Options::default();
        let has = |k: &str| get(b, k.as_bytes()).filter(|e| e.t != NULL);
        o.rule = has("collation").map_or(Ok(None), |e| collation::of_collection(object(C, "collation", &e)?))?;
        let (mut capped, mut size, mut max, mut on, mut pipe) = (false, None, None, None, None);
        for e in iter(b).filter(|e| e.t != NULL) {
            match e.key {
                b"capped" if e.t != BOOL && !e.is_num() => return wrong(C, "capped", &e, "bool"),
                b"capped" => capped = e.truthy(),
                b"size" => {
                    let n = number(C, "size", &e)?;
                    if !(1..=1 << 50).contains(&n) {
                        let (side, end) = if n < 1 { (">=", 1) } else { ("<=", 1i64 << 50) };
                        return bad(format!("BSON field 'size' value must be {side} {end}, actual value '{n}'"));
                    }
                    size = Some(n);
                }
                b"max" => {
                    let n = number(C, "max", &e)?;
                    if n >= 1 << 31 {
                        return bad(format!("BSON field 'max' value must be < 2147483648, actual value '{n}'"));
                    }
                    max = Some(n);
                }
                b"validator" => o.check = Check::parse(object(C, "validator", &e)?, o.rule)?,
                b"validationLevel" => o.level = Some(level(C, &e)?),
                b"validationAction" => o.action = Some(action(C, &e)?),
                b"viewOn" => on = Some(shown(text(C, "viewOn", &e)?)?),
                b"pipeline" => pipe = Some(pipeline(C, &e, ns)?),
                b"timeseries" => o.series = Some(Series::parse(object(C, "timeseries", &e)?, ns)?),
                b"clusteredIndex" if (e.t == BOOL || e.is_num()) && !e.truthy() => {}
                b"clusteredIndex" => o.clustered = Some(clustered(&e)?),
                b"expireAfterSeconds" if !e.is_num() => {
                    return err(TYPE, format!("BSON field 'create.expireAfterSeconds' is the wrong type '{}', expected types '[double, decimal, long, int]'", type_name(e.t)));
                }
                b"expireAfterSeconds" => o.expire = expiry(&e, "expireAfterSeconds")?,
                b"changeStreamPreAndPostImages" => o.images = images(C, &e)?,
                b"storageEngine" => {
                    let d = object(C, "storageEngine", &e)?;
                    for x in iter(d) {
                        if x.t != DOC {
                            return bad(format!("'storageEngine.{}' has to be an embedded document.", String::from_utf8_lossy(x.key)));
                        }
                        if x.key != b"wiredTiger" {
                            return invalid(format!("{} is not a registered storage engine for this server", String::from_utf8_lossy(x.key)));
                        }
                    }
                    o.engine = Some(d.to_vec()).filter(|d| !is_empty(d));
                }
                b"indexOptionDefaults" => o.defaults = Some(object(C, "indexOptionDefaults", &e)?.to_vec()).filter(|d| !is_empty(d)),
                b"idIndex" => {
                    let d = object(C, "idIndex", &e)?;
                    if let Some(x) = iter(d).find(|x| !matches!(x.key, b"key" | b"name" | b"v" | b"ns" | b"collation")) {
                        return err(197, format!("The field '{}' is not valid for an index specification. Specification: {}", String::from_utf8_lossy(x.key), json(d)));
                    }
                    if get(d, b"key").is_none() {
                        return err(PARSE, "The 'key' field is a required property of an index specification");
                    }
                    let k = get(d, b"key").filter(|k| k.t == DOC);
                    if let Some(k) = k.filter(|k| !El { t: DOC, key: b"", v: &crate::store::id_key() }.same(k)) {
                        return bad(format!("The field 'key' for an _id index must be {{_id: 1}}, but got {}", json(k.v)));
                    }
                }
                b"temp" => return invalid("the 'temp' field is an invalid option"),
                b"encryptedFields" => return err(6346402, "Encrypted collections are not supported on standalone"),
                _ => {}
            }
        }
        if o.clustered.is_some() && size.is_some() {
            return err(6049200, "'size' field for capped collections is not allowed on clustered collections. Did you mean 'capped: true' with 'expireAfterSeconds'?");
        }
        if capped && o.clustered.is_some() {
            return err(6049200, "a clustered collection cannot be capped by its size");
        }
        match (capped, size) {
            (true, None) => return invalid("the 'size' field is required when 'capped' is true"),
            (true, Some(s)) => o.capped = Some((s, max.map_or(0, |m| if m <= 0 { i32::MAX as i64 } else { m }))),
            (false, None) if max.is_none() => {}
            _ => return invalid("the 'capped' field needs to be true when either the 'size' or 'max' fields are present"),
        }
        if let Some(on) = on {
            if on.is_empty() {
                return bad("'viewOn' cannot be empty");
            }
            o.capped = None; // MongoDB takes it and does nothing with it
            if o.clustered.is_some() {
                return err(6026500, "The 'clusteredIndex' option is not supported with views");
            }
            if o.images {
                return invalid("option not supported on a view: changeStreamPreAndPostImages");
            }
            o.view = Some(View { on, pipeline: pipe.take().unwrap_or(EMPTY.to_vec()) });
        }
        if pipe.is_some() {
            return invalid("'pipeline' requires 'viewOn' to also be specified");
        }
        if o.series.is_some() {
            let clash = [
                ("capped", o.capped.is_some()),
                ("viewOn", o.view.is_some()),
                ("validator", o.check.is_some()),
                ("validationLevel", o.level.is_some()),
                ("validationAction", o.action.is_some()),
                ("clusteredIndex", o.clustered.is_some()),
                ("changeStreamPreAndPostImages", o.images),
            ];
            if let Some((k, _)) = clash.iter().find(|x| x.1) {
                return invalid(format!("{ns}: 'timeseries' is not allowed with '{k}'"));
            }
        }
        if o.expire.is_some() && o.series.is_none() && o.clustered.is_none() {
            return invalid("'expireAfterSeconds' is only supported on time-series collections or when the 'clusteredIndex' option is specified");
        }
        Ok(o)
    }
    /// The options in the order listCollections gives them.
    pub fn put(&self, o: &mut Vec<u8>) {
        if let Some((s, m)) = self.capped {
            o.bool("capped", true);
            o.int("size", s);
            if m > 0 {
                o.int("max", m);
            }
        }
        if self.images {
            let d = o.begin_el(DOC, b"changeStreamPreAndPostImages");
            o.bool("enabled", true);
            o.end(d);
        }
        if let Some(e) = &self.engine {
            o.doc("storageEngine", e);
        }
        if let Some(e) = &self.defaults {
            o.doc("indexOptionDefaults", e);
        }
        if let Some(c) = &self.check {
            o.doc("validator", &c.doc);
        }
        if let Some(l) = &self.level {
            o.str("validationLevel", name_of(&Level::NAMES, l));
        }
        if let Some(a) = &self.action {
            o.str("validationAction", name_of(&Action::NAMES, a));
        }
        if let Some(v) = &self.view {
            o.str("viewOn", &v.on);
            o.raw(ARRAY, b"pipeline", &v.pipeline);
        }
        if let Some(c) = self.rule {
            o.doc("collation", &c.to_doc());
        }
        if let Some(n) = &self.clustered {
            let d = o.begin_el(DOC, b"clusteredIndex");
            o.i32("v", 2);
            o.doc("key", &crate::store::id_key());
            o.str("name", n);
            o.bool("unique", true);
            o.end(d);
        }
        if let Some(t) = self.expire {
            o.i64("expireAfterSeconds", t);
        }
        if let Some(s) = &self.series {
            s.put(o);
        }
    }
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        self.put(&mut o);
        o.end(d);
        o
    }
    pub fn kind(&self) -> &'static str {
        if self.view.is_some() {
            "view"
        } else if self.series.is_some() {
            "timeseries"
        } else {
            "collection"
        }
    }
    /// Checks a document about to be stored; `old` is the one it replaces.
    pub fn admit(&self, doc: &[u8], old: Option<&[u8]>, ns: &str) -> Res<()> {
        let Some(c) = &self.check else { return Ok(()) };
        let level = self.level.unwrap_or(Level::Strict);
        if level == Level::Off || collation::under(self.rule, || c.m.check(doc))? {
            return Ok(());
        }
        if level == Level::Moderate && old.is_some_and(|old| !collation::under(self.rule, || c.m.check(old)).unwrap_or(false)) {
            return Ok(());
        }
        let action = self.action.unwrap_or(Action::Error);
        if action != Action::Error {
            eprintln!("{ns}: a document would fail validation: _id {}", get(doc, b"_id").map_or(String::new(), |i| crate::expr::json(&i)));
        }
        if action == Action::Warn {
            return Ok(());
        }
        let mut extra = vec![];
        let d = extra.begin_el(DOC, b"errInfo");
        if let Some(id) = get(doc, b"_id") {
            extra.raw(id.t, b"failingDocumentId", id.v);
        }
        extra.doc("details", &crate::schema::details(&c.doc, doc));
        extra.end(d);
        Err(Err { code: 121, msg: "Document failed validation".into(), extra })
    }
}
fn clustered(e: &El) -> Res<String> {
    const AT: &str = "create.clusteredIndex";
    if e.t != DOC {
        if e.t != BOOL && !e.is_num() {
            return wrong("create", "clusteredIndex", e, "bool");
        }
        return err(5979703, "The 'clusteredIndex' legacy format {clusteredIndex: <bool>} is only supported for specific internal collections and vice versa");
    }
    let (mut v, mut key, mut name, mut unique) = (2, None, "_id_".to_string(), None);
    for x in iter(e.v) {
        match x.key {
            b"v" => v = number(AT, "v", &x)?,
            b"key" => key = Some(object(AT, "key", &x)?),
            b"name" => name = text(AT, "name", &x)?.to_string(),
            b"unique" if x.t != BOOL => return wrong(AT, "unique", &x, "bool"),
            b"unique" => unique = Some(x.truthy()),
            k => return err(40415, format!("BSON field '{AT}.{}' is an unknown field.", String::from_utf8_lossy(k))),
        }
    }
    let Some(key) = key else { return missing("create.clusteredIndex.key") };
    let Some(unique) = unique else { return missing("create.clusteredIndex.unique") };
    if !(El { t: DOC, key: b"", v: key }).same(&El { t: DOC, key: b"", v: &crate::store::id_key() }) {
        return err(197, "The clusteredIndex option is only supported for key: {_id: 1}");
    }
    if !unique {
        return err(5979700, "The clusteredIndex option requires unique: true to be specified");
    }
    if v != 2 {
        return err(5979704, format!("Invalid clusteredIndex specification {{ v: {v}, key: {{ _id: 1 }}, name: \"{name}\", unique: true }}; cannot create a clusteredIndex with v={v}"));
    }
    Ok(name)
}

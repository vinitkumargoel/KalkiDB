//! What a collection was created with: its limits, collation, validator, and whether it is really a view or a time series.
use crate::types::bson::*;
use crate::types::collation::{self, Rule};
use crate::base::err::*;
use crate::language::query::{self, M};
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
    if e.is_num() {
        return Ok(e.whole());
    }
    err(TYPE, format!("BSON field '{cmd}.{field}' is the wrong type '{}', expected types '[long, int, decimal, double]'", type_name(e.t)))
}
fn json(d: &[u8]) -> String {
    crate::types::show::json(&El { t: DOC, key: b"", v: d })
}
pub fn invalid<T>(m: impl Into<String>) -> Res<T> {
    err(INVALID_OPTIONS, m)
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
        // a condition that can't be worked out is one that documents do not meet
        let m = collation::under(rule, || crate::language::expr::ignored(|| crate::language::expr::to_store(|| query::parse(d))))?;
        repeats(d, false)?;
        Ok(Some(Arc::new(Check { doc: d.to_vec(), m })))
    }
    /// Does a document meet it? One for which it cannot be worked out does not.
    pub fn fits(&self, doc: &[u8], rule: Rule) -> Res<bool> {
        match collation::under(rule, || self.m.check_in_order(doc)) {
            Err(e) if !ends_all(&e) => Ok(false),
            r => r,
        }
    }
}
/// Refuses what could judge the same document differently another time.
fn repeats(d: &[u8], computes: bool) -> Res<()> {
    for e in iter(d) {
        match e.key {
            b"$function" if computes => return err(4660800, "$function cannot be used inside a validator or profile filter."),
            b"$rand" if computes => return err(3040500, "$rand not allowed inside collection validators"),
            b"$sampleRate" if !computes && !(e.is_num() && matches!(e.as_f64(), 0.0 | 1.0)) => return err(3040500, "$rand not allowed inside collection validators"),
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
/// Checks the bucket sizes of a time series.
fn in_range(span: Option<i64>, round: Option<i64>) -> Res<()> {
    for (k, v) in [("bucketMaxSpanSeconds", span), ("bucketRoundingSeconds", round)] {
        if let Some(v) = v.filter(|v| !(1..=31536000).contains(v)) {
            let (side, end) = if v < 1 { (">=", 1) } else { ("<=", 31536000) };
            return bad(format!("BSON field '{k}' value must be {side} {end}, actual value '{v}'"));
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
        for e in iter(d).filter(|e| e.t != NULL) {
            match e.key {
                b"timeField" => time = Some(text(AT, "timeField", &e)?.to_string()),
                b"metaField" => meta = Some(text(AT, "metaField", &e)?.to_string()),
                b"granularity" => granularity = Some(named(AT, "granularity", &SPANS.map(|x| (x.0, x)), &e)?),
                b"bucketMaxSpanSeconds" => span = Some(number(AT, "bucketMaxSpanSeconds", &e)?),
                b"bucketRoundingSeconds" => round = Some(number(AT, "bucketRoundingSeconds", &e)?),
                b"fixedBucketing" => fixed = e.truthy(),
                k => return crate::base::err::unknown_field(&format!("{AT}.{}", String::from_utf8_lossy(k))),
            }
        }
        let Some(time) = time else { return missing("create.timeseries.timeField") };
        if time.is_empty() && meta.is_some() {
            return err(CANNOT_CREATE_INDEX, "Failed to create timeseries collection :: caused by :: Index keys cannot contain an empty field.");
        }
        if [Some(&time), meta.as_ref()].into_iter().flatten().any(|f| f.starts_with('$')) {
            return bad("The 'timeField' or 'metaField' cannot start with '$'");
        }
        if [Some(&time), meta.as_ref()].into_iter().flatten().any(|f| f.contains('\0')) {
            return bad("The 'timeField' or the 'metaField' cannot contain embedded null bytes");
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
        in_range(span, round)?;
        const FAILED: &str = "Failed to create timeseries collection :: caused by ::";
        // as the catalog keeps it: a granularity with the span that goes with it
        if let Some(g) = granularity {
            if round.is_some() {
                return invalid(format!("{FAILED} Time-series 'bucketRoundingSeconds' cannot be set alongside the granularity parameter"));
            }
            if span.is_some_and(|s| s != g.1) {
                return invalid(format!("{FAILED} Time-series 'bucketMaxSpanSeconds' cannot be set to a value other than the default of {} for the provided granularity", g.1));
            }
        }
        if granularity.is_some() || span.is_none() && round.is_none() {
            let g = granularity.unwrap_or(SPANS[0]);
            return Ok(Series { time, meta, granularity: Some(g.0), span: g.1, fixed });
        }
        if span != round {
            return invalid(format!("{FAILED} Time-series 'bucketRoundingSeconds' must be equal to 'bucketMaxSpanSeconds'"));
        }
        Ok(Series { time, meta, granularity: None, span: span.unwrap(), fixed })
    }
    /// The last time that expires now. MongoDB deletes whole buckets, and each only when the last time it could hold has expired.
    pub fn due(&self, secs: i64) -> i64 {
        let end = crate::base::clock::as_logged() / 1000 - secs - self.span;
        let round = self.round();
        (end.div_euclid(round) + 1) * round * 1000 - 1
    }
    /// What the first time of a bucket is a multiple of, in seconds.
    pub fn round(&self) -> i64 {
        match self.granularity {
            Some("seconds") => 60,
            Some("minutes") => 3600,
            Some(_) => 86400,
            None => self.span,
        }
    }
    /// From the first to the last time of a bucket there are fewer seconds.
    pub fn span(&self) -> i64 {
        self.span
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
        for e in iter(d).filter(|e| e.t != NULL) {
            match e.key {
                b"granularity" => g = Some(named(AT, "granularity", &SPANS.map(|x| (x.0, x)), &e)?),
                b"bucketMaxSpanSeconds" => span = Some(number(AT, "bucketMaxSpanSeconds", &e)?),
                b"bucketRoundingSeconds" => round = Some(number(AT, "bucketRoundingSeconds", &e)?),
                k => return crate::base::err::unknown_field(&format!("{AT}.{}", String::from_utf8_lossy(k))),
            }
        }
        in_range(span, round)?;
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
        if span.is_none() || round.is_none() {
            return invalid("Timeseries 'bucketMaxSpanSeconds' and 'bucketRoundingSeconds' need to be set alongside each other");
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
        let meta = self.meta.as_deref().filter(|m| !m.is_empty())?;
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
    pub fn arrange(&self, d: &[u8], new: bool) -> Res<Vec<u8>> {
        let Some(t) = get(d, self.time.as_bytes()).filter(|t| t.t == DATE) else {
            return bad(format!("'{}' must be present and contain a valid BSON UTC datetime value", self.time));
        };
        let mut o = Vec::with_capacity(d.len());
        let a = o.begin();
        o.el(&t);
        let meta = self.meta.as_ref().map_or(&b""[..], |m| m.as_bytes());
        if let Some(m) = self.meta.as_ref().and_then(|m| get(d, m.as_bytes())) {
            if new { sorted(&m, m.key, &mut o) } else { o.el(&m) }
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
pub fn images(cmd: &str, e: &El, ns: &str) -> Res<bool> {
    let d = object(cmd, "changeStreamPreAndPostImages", e)?;
    let at = format!("{cmd}.changeStreamPreAndPostImages");
    for x in iter(d) {
        if x.key != b"enabled" {
            return crate::base::err::unknown_field(&format!("{at}.{}", String::from_utf8_lossy(x.key)));
        }
        if x.t != BOOL && x.t != NULL {
            return wrong(&at, "enabled", &x, "bool");
        }
    }
    get(d, b"enabled").filter(|x| x.t != NULL).map_or_else(|| missing(&format!("{at}.enabled")), |x| {
        let db = ns.split('.').next().unwrap_or(ns);
        if x.truthy() && crate::storage::store::internal_db(db) {
            return err(INVALID_OPTIONS, format!("changeStreamPreAndPostImages collection option is not supported on the {db} database"));
        }
        Ok(x.truthy())
    })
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
    if on.contains('\0') {
        return err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters");
    }
    if on.contains('$') {
        return err(INVALID_NAMESPACE, format!("invalid name for 'viewOn': {on}"));
    }
    if on.starts_with('.') {
        return err(INVALID_NAMESPACE, format!("Collection names cannot start with '.': {on}"));
    }
    Ok(on.into())
}
/// The stages of a view, checked for those a view cannot have. `stages` checks what each of them says, which is not known here.
pub fn pipeline(cmd: &str, e: &El, ns: &str, stages: impl Fn(&El, &str) -> Res<()>) -> Res<Vec<u8>> {
    if e.t != ARRAY {
        return wrong(cmd, "pipeline", e, "array");
    }
    if let Some(x) = iter(e.v).find(|x| x.t != DOC && x.t != NULL) {
        return wrong(&format!("{cmd}.pipeline"), &String::from_utf8_lossy(x.key), &x, "object");
    }
    fn writes(ns: &str, p: &El) -> Res<()> {
        for (i, s) in p.items().enumerate() {
            let Some(x) = s.items().next() else { continue };
            if matches!(x.key, b"$out" | b"$merge") {
                let k = String::from_utf8_lossy(x.key);
                return err(
                    OPTION_NOT_SUPPORTED_ON_VIEW,
                    format!("Invalid pipeline for view {ns} :: caused by :: The aggregation stage {k} in location {i} of the pipeline cannot be used in the view definition of {ns} because it writes to disk"),
                );
            }
            if x.key == b"$changeStream" && crate::base::own::in_a_set() {
                return err(OPTION_NOT_SUPPORTED_ON_VIEW, format!("Invalid pipeline for view {ns} :: caused by :: $changeStream cannot be used in a view definition"));
            }
        }
        Ok(())
    }
    let kept = V::array(e.items().filter(|x| x.t != NULL).map(V::of));
    let e = &kept.el();
    writes(ns, e)?;
    /// Stages that give scores are not for views, however deep they stand.
    fn scores(p: &El) -> Res<()> {
        for s in p.items().filter_map(|s| s.items().next()) {
            match s.key {
                b"$score" => return err(OPTION_NOT_SUPPORTED_ON_VIEW, "$score is currently unsupported in a view definition"),
                b"$rankFusion" | b"$scoreFusion" => return err(OPTION_NOT_SUPPORTED_ON_VIEW, "$rankFusion and $scoreFusion is currently unsupported in a view definition"),
                b"$lookup" | b"$unionWith" if s.t == DOC => get(s.v, b"pipeline").iter().filter(|p| p.t == ARRAY).try_for_each(scores)?,
                b"$facet" if s.t == DOC => s.items().filter(|p| p.t == ARRAY).try_for_each(|p| scores(&p))?,
                _ => {}
            }
        }
        Ok(())
    }
    stages(e, ns).map_err(|e| if matches!(e.code, 40323 | 40324 | 5491300) { e } else { e.inside(&format!("Invalid pipeline for view {ns}")) })?;
    scores(e)?;
    Ok(e.v.to_vec())
}
/// Checks the options of a storage engine, here or as defaults for indexes. MongoDB hands them to WiredTiger.
pub fn engine(d: &[u8], defaults: bool) -> Res<()> {
    for x in iter(d) {
        let name = String::from_utf8_lossy(x.key);
        if x.t != DOC {
            return bad(if defaults { format!("'storageEngine.{name}' must be an embedded document") } else { format!("'storageEngine.{name}' has to be an embedded document.") });
        }
        if name != "wiredTiger" {
            return invalid(format!("{name} is not a registered storage engine for this server"));
        }
    }
    for x in iter(d).flat_map(|x| x.items()) {
        if x.key != b"configString" {
            return invalid(format!("'{}' is not a supported option.", String::from_utf8_lossy(x.key)));
        }
        let Some(s) = x.as_str().filter(|_| x.t == STR) else { return err(TYPE, "'configString' must be a string.") };
        if s.contains('\0') {
            return err(PARSE, "malformed 'configString' value.");
        }
        settings(s)?;
    }
    Ok(())
}
/// Reads the names in a list like "a=1,b=(c=2,d)", for the check of unknown ones.
fn settings(s: &str) -> Res<()> {
    const TAKEN: &str = "allocation_size access_pattern_hint app_metadata assert block_allocation block_compressor block_manager cache_resident checksum colgroups collator columns \
        dictionary disaggregated encryption exclusive extractor format huffman_key huffman_value ignore_in_memory_cache_size immutable import in_memory internal_item_max internal_key_max \
        internal_key_truncate internal_page_max key_format key_gap leaf_item_max leaf_key_max leaf_page_max leaf_value_max log lsm memory_page_image_max memory_page_max os_cache_dirty_max \
        os_cache_max prefix_compression prefix_compression_min source split_deepen_min_child split_deepen_per_child split_pct tiered_storage type value_format verbose write_timestamp_usage";
    let wrong = |why: String| bad(format!("22: Invalid argument - wiredtiger_config_validate: {why}: Invalid argument."));
    let (mut depth, mut from) = (0, 0);
    for (i, c) in s.char_indices().chain([(s.len(), ',')]) {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 || i == s.len() => {
                if depth != 0 {
                    break;
                }
                let (name, value) = s[from..i].split_once('=').unwrap_or((&s[from..i], ""));
                let (name, value) = (name.trim().trim_matches('"'), value.trim());
                if !name.is_empty() && !TAKEN.split_whitespace().any(|t| t == name) {
                    return wrong(format!("unknown configuration key '{name}'"));
                }
                // dumps of other servers say how they were compressed: that is taken and changes nothing
                if name == "type" && value != "file" || name == "block_compressor" && !["", "none", "snappy", "zlib", "zstd"].contains(&value.trim_matches('"')) {
                    return err(ILLEGAL_OPERATION, format!("Configuration of the WiredTiger '{name}' option is not supported."));
                }
                from = i + 1;
            }
            _ => {}
        }
        if depth < 0 {
            break;
        }
    }
    if depth != 0 { wrong(format!("Error parsing '{s}': Unbalanced brackets")) } else { Ok(()) }
}
/// Checks the specification of the index on _id that a create command may bring.
fn id_index(d: &[u8], rule: Rule) -> Res<()> {
    for k in ["key", "name"] {
        if get(d, k.as_bytes()).is_none() {
            return err(PARSE, format!("The '{k}' field is a required property of an index specification"));
        }
    }
    let known = |k: &[u8]| matches!(k, b"key" | b"name" | b"v" | b"ns" | b"collation");
    for e in iter(d) {
        let (ok, want) = match e.key {
            b"key" | b"collation" => (e.t == DOC, "an object"),
            b"name" => (e.t == STR, "a string"),
            b"v" => (e.is_num(), "a number"),
            _ => (true, ""),
        };
        if !ok {
            return err(TYPE, format!("The field '{}' must be {want}, but got {}", String::from_utf8_lossy(e.key), type_name(e.t)));
        }
    }
    if let Some(v) = get(d, b"v").filter(|v| v.as_i64().is_none_or(|n| i32::try_from(n).is_err())) {
        return bad(format!("Index version must be representable as a 32-bit integer, but got {}", crate::types::show::json(&v)));
    }
    let key = opt_doc(d, "key");
    if is_empty(key) {
        return err(CANNOT_CREATE_INDEX, "Index keys cannot be empty.");
    }
    if opt_str(d, "name") == Some("") {
        return err(CANNOT_CREATE_INDEX, format!("Error in specification {} :: caused by :: index name cannot be empty", json(d)));
    }
    crate::storage::spec::fields(d, key).map_err(|e| Err { msg: e.msg.rsplit(" :: caused by :: ").next().unwrap_or("").into(), ..e })?;
    if let Some(v) = get(d, b"v").filter(|v| !matches!(v.as_i64(), Some(1 | 2))) {
        return err(CANNOT_CREATE_INDEX, format!("Invalid index specification {}; cannot create an index with v={}", json(d), crate::types::show::json(&v)));
    }
    if let Some(x) = iter(d).find(|x| !known(x.key)) {
        let own = matches!(x.key, b"unique" | b"sparse" | b"expireAfterSeconds" | b"partialFilterExpression" | b"hidden" | b"background" | b"prepareUnique" | b"storageEngine" | b"weights" | b"wildcardProjection");
        let (what, shown) = if own { ("_id index", crate::storage::spec::with_version(d)) } else { ("index", json(d)) };
        return err(INVALID_INDEX_SPECIFICATION_OPTION, format!("The field '{}' is not valid for an {what} specification. Specification: {shown}", String::from_utf8_lossy(x.key)));
    }
    if !(El { t: DOC, key: b"", v: &crate::storage::store::id_key() }).same(&El { t: DOC, key: b"", v: key }) {
        return bad(format!("The field 'key' for an _id index must be {{_id: 1}}, but got {}", json(key)));
    }
    let own = get(d, b"collation").map_or(Ok(rule), |c| collation::of_collection(c.v))?;
    if collation::same(own, rule) { Ok(()) } else { bad("'idIndex' must have the same collation as the collection.") }
}
/// Refuses what a new collection may not have. What the catalog holds was made earlier and is not looked at again.
pub fn fresh(b: &[u8], ns: &str) -> Res<()> {
    const C: &str = "create";
    let has = |k: &str| get(b, k.as_bytes()).filter(|e| e.t != NULL);
    if let Some(e) = get(b, b"clusteredIndex").filter(|e| e.t == NULL) {
        return clustered(&e).map(|_| ());
    }
    if let Some(e) = has("storageEngine") {
        engine(object(C, "storageEngine", &e)?, false)?;
    }
    if let Some(e) = has("indexOptionDefaults") {
        for x in iter(object(C, "indexOptionDefaults", &e)?).filter(|x| x.t != NULL) {
            if x.key != b"storageEngine" {
                return crate::base::err::unknown_field(&format!("create.indexOptionDefaults.{}", String::from_utf8_lossy(x.key)));
            }
            engine(object("create.indexOptionDefaults", "storageEngine", &x)?, true)?;
        }
    }
    let id = has("idIndex").map(|e| object(C, "idIndex", &e)).transpose()?;
    if has("timeseries").is_some() {
        if has("clusteredIndex").is_some_and(|e| e.t == BOOL && !e.truthy()) {
            return invalid("Invalid option 'clusteredIndex: false': clustered index can't be disabled for timeseries collection");
        }
        if let Some(k) = ["clusteredIndex", "idIndex", "validator", "changeStreamPreAndPostImages"].iter().find(|k| has(k).is_some()) {
            return invalid(format!("{ns}: 'timeseries' is not allowed with '{k}'"));
        }
    }
    if let Some(d) = id {
        if has("viewOn").is_some() {
            return invalid(format!("'idIndex' is not allowed with 'viewOn': {}", json(d)));
        }
        if has("clusteredIndex").is_some() {
            return invalid("The 'clusteredIndex' option is not supported with the 'idIndex' option");
        }
        id_index(d, has("collation").map_or(Ok(None), |e| collation::of_collection(object(C, "collation", &e)?))?)?;
    }
    if has("validator").is_some_and(|e| e.t == DOC && !is_empty(e.v)) {
        no_check(ns, None)?;
    }
    if let Some(n) = has("expireAfterSeconds").filter(|e| e.is_num()) {
        recent(n.whole()).map_err(|e| if has("timeseries").is_some() { e.inside("Failed to create timeseries collection") } else { e })?;
    }
    has("encryptedFields").map_or(Ok(()), |e| encrypted(b, &e))
}
/// An id with its dashes.
pub fn shown_uuid(u: &[u8; 16]) -> String {
    let mut o = vec![];
    crate::types::convert_bin::put_uuid(u, &mut o);
    String::from_utf8_lossy(&o).into_owned()
}
/// Collections of the system take no validator. One that is filled to replace another has that one's.
pub fn no_check(ns: &str, uuid: Option<&[u8; 16]>) -> Res<()> {
    let (db, name) = ns.split_once('.').unwrap_or((ns, ""));
    let with = uuid.map_or(String::new(), |u| format!(" with UUID {}", shown_uuid(u)));
    if crate::storage::store::internal_db(db) {
        return invalid(format!("Document validators are not allowed on collection {ns}{with} in the {db} internal database"));
    }
    if name.starts_with("system.") && !crate::storage::store::filling(name) { invalid(format!("Document validators not allowed on system collection {ns}{with}")) } else { Ok(()) }
}
/// Documents that expire by a date cannot be kept for longer than dates go back.
pub fn recent(n: i64) -> Res<()> {
    let now = crate::base::clock::now_ms() / 1000;
    if n > now && n <= i32::MAX as i64 {
        return invalid(format!("TTL index 'expireAfterSeconds' option cannot exceed time since last epoch ({now}s) found {n}"));
    }
    Ok(())
}
/// What encryptedFields says is checked as far as its fields, though there are no encrypted collections.
fn encrypted(b: &[u8], e: &El) -> Res<()> {
    const AT: &str = "create.encryptedFields.fields";
    let d = object("create", "encryptedFields", e)?;
    let has = |k: &str| get(b, k.as_bytes()).filter(|e| e.t != NULL);
    let Some(all) = get(d, b"fields").filter(|f| f.t != NULL) else { return missing("create.encryptedFields.fields") };
    if all.t != ARRAY {
        return wrong("create.encryptedFields", "fields", &all, "array");
    }
    let mut seen: Vec<&str> = vec![];
    for f in all.items().filter(|f| f.t != NULL) {
        let f = object(AT, &String::from_utf8_lossy(f.key), &f)?;
        let part = |k: &str| get(f, k.as_bytes()).filter(|e| e.t != NULL);
        let Some(p) = part("path") else { return missing(&format!("{AT}.path")) };
        let path = text(AT, "path", &p)?;
        let Some(id) = part("keyId") else { return missing(&format!("{AT}.keyId")) };
        if id.t != BIN {
            return wrong(AT, "keyId", &id, "binData");
        }
        uuid_checked(&id, &format!("{AT}.keyId"))?;
        let kind = part("bsonType").map(|t| text(AT, "bsonType", &t)).transpose()?;
        match path {
            "" => return err(6316402, "Encrypted field must have a non-empty path"),
            _ if path.contains('\0') => return err(9867600, "Encrypted field paths must not contain null bytes"),
            _ if path == "_id" || path.starts_with("_id.") => return err(6316403, "Encrypted fields must not be on _id or a subfield of it"),
            _ => {}
        }
        match kind {
            Some("null" | "undefined" | "minKey" | "maxKey") => return err(6338406, format!("Type '{}' is not a supported equality indexed Queryable Encryption data type", kind.unwrap_or(""))),
            Some(k) if type_code(k).is_none() => return bad(format!("Unknown type name: {k}")),
            _ => {}
        }
        if let Some(other) = seen.iter().find(|s| **s == path || path.starts_with(&format!("{s}.")) || s.starts_with(&format!("{path}."))) {
            return if *other == path { err(6338402, format!("Duplicate paths found: {path}")) } else { err(6338403, format!("Conflicting index paths found as one is a prefix of another: {other} and {path}")) };
        }
        seen.push(path);
    }
    if has("viewOn").is_some() || has("timeseries").is_some() {
        return err(6346401, "Encrypted fields cannot be used with views or timeseries collections");
    }
    if has("capped").is_some_and(|c| c.truthy()) { err(6367301, "Encrypted collections cannot be capped") } else { Ok(()) }
}
impl Options {
    /// Do writes have to look at the options?
    pub fn choosy(&self) -> bool {
        self.check.is_some() || self.series.is_some() || self.images
    }
    /// Those of a collection that is there already, whose view had its stages checked when it was made.
    pub fn stored(b: &[u8], ns: &str) -> Res<Options> {
        Options::parse(b, ns, |_, _| Ok(()))
    }
    /// Those that a command gives. `stages` checks the pipeline of a view on this namespace.
    pub fn parse(b: &[u8], ns: &str, stages: impl Fn(&El, &str) -> Res<()>) -> Res<Options> {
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
                b"pipeline" => pipe = Some(pipeline(C, &e, ns, &stages)?),
                b"timeseries" => o.series = Some(Series::parse(object(C, "timeseries", &e)?, ns)?),
                b"clusteredIndex" if (e.t == BOOL || e.is_num()) && !e.truthy() => {}
                b"clusteredIndex" => o.clustered = Some(clustered(&e)?),
                b"expireAfterSeconds" if !e.is_num() => {
                    return err(TYPE, format!("BSON field 'create.expireAfterSeconds' is the wrong type '{}', expected types '[double, decimal, long, int]'", type_name(e.t)));
                }
                b"expireAfterSeconds" => o.expire = expiry(&e, "expireAfterSeconds")?,
                b"changeStreamPreAndPostImages" => o.images = images(C, &e, ns)?,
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
                b"temp" => return invalid("the 'temp' field is an invalid option"),
                b"encryptedFields" => return err(6346402, "Encrypted collections are not supported on standalone"),
                _ => {}
            }
        }
        // refused for the word alone, whatever it says
        if get(b, b"clusteredIndex").is_some() && max.is_some() {
            return err(6049204, "'max' field for capped collections is not allowed on clustered collections. Did you mean 'capped: true' with 'expireAfterSeconds'?");
        }
        if get(b, b"clusteredIndex").is_some() && size.is_some() {
            return err(6049200, "'size' field for capped collections is not allowed on clustered collections. Did you mean 'capped: true' with 'expireAfterSeconds'?");
        }
        if capped && o.clustered.is_some() {
            return err(6127800, "Clustered capped collection only available with 'enableTestCommands' server parameter");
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
        o.agree(ns)?;
        Ok(o)
    }
    /// Refuses options that do not go together.
    fn agree(&self, ns: &str) -> Res<()> {
        if self.series.is_some() {
            let clash = [
                ("capped", self.capped.is_some()),
                ("viewOn", self.view.is_some()),
                ("validator", self.check.is_some()),
                ("validationLevel", self.level.is_some()),
                ("validationAction", self.action.is_some()),
                ("clusteredIndex", self.clustered.is_some()),
                ("changeStreamPreAndPostImages", self.images),
            ];
            if let Some((k, _)) = clash.iter().find(|x| x.1) {
                return invalid(format!("{ns}: 'timeseries' is not allowed with '{k}'"));
            }
        }
        self.veiled()?;
        if self.expire.is_some() && self.series.is_none() && self.clustered.is_none() {
            return invalid("'expireAfterSeconds' is only supported on time-series collections or when the 'clusteredIndex' option is specified");
        }
        Ok(())
    }
    /// A validator that asks for encrypted values has to be a strict one: what it let through would be stored unencrypted.
    pub fn veiled(&self) -> Res<()> {
        /// `names`: the keys are fields of the documents, not words of the schema.
        fn asks(d: &[u8], names: bool) -> bool {
            iter(d).any(|e| {
                !names && matches!(e.key, b"encrypt" | b"encryptMetadata") || matches!(e.t, DOC | ARRAY) && asks(e.v, !names && matches!(e.key, b"properties" | b"patternProperties"))
            })
        }
        let lax = matches!(self.level, Some(Level::Moderate)) || !matches!(self.action, None | Some(Action::Error));
        if lax && self.check.as_ref().is_some_and(|c| iter(&c.doc).any(|e| e.key == b"$jsonSchema" && asks(e.v, false))) {
            return err(QUERY_FEATURE_NOT_ALLOWED, "Encryption-related validator keywords are not allowed in this context");
        }
        Ok(())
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
            o.doc("key", &crate::storage::store::id_key());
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
    pub fn validates(&self) -> bool {
        self.check.is_some()
    }
    /// Checks a document about to be stored; `old` is the one it replaces.
    pub fn admit(&self, doc: &[u8], old: Option<&[u8]>, ns: &str) -> Res<()> {
        let Some(c) = &self.check else { return Ok(()) };
        let level = self.level.unwrap_or(Level::Strict);
        if level == Level::Off || c.fits(doc, self.rule)? {
            return Ok(());
        }
        if level == Level::Moderate && old.is_some_and(|old| !c.fits(old, self.rule).unwrap_or(false)) {
            return Ok(());
        }
        let action = self.action.unwrap_or(Action::Error);
        if action != Action::Error {
            let id = get(doc, b"_id").map_or(String::new(), |i| crate::types::show::json(&i));
            crate::base::report::tell_apart(&format!("{ns}: a document would fail validation"), &format!(": _id {id}"));
        }
        if action == Action::Warn {
            return Ok(());
        }
        let mut extra = vec![];
        let d = extra.begin_el(DOC, b"errInfo");
        if let Some(id) = get(doc, b"_id") {
            extra.raw(id.t, b"failingDocumentId", id.v);
        }
        extra.doc("details", &crate::language::schema::details(&c.doc, doc));
        extra.end(d);
        Err(Err { code: DOCUMENT_VALIDATION_FAILURE, msg: "Document failed validation".into(), extra })
    }
}
fn clustered(e: &El) -> Res<String> {
    const AT: &str = "create.clusteredIndex";
    if e.t != DOC {
        if e.t != BOOL && !e.is_num() {
            return err(TYPE, format!("BSON field 'create.clusteredIndex' is the wrong type '{}', expected types '[bool]'", type_name(e.t)));
        }
        return err(5979703, "The 'clusteredIndex' legacy format {clusteredIndex: <bool>} is only supported for specific internal collections and vice versa");
    }
    let (mut v, mut key, mut name, mut unique) = (2, None, "_id_".to_string(), None);
    for x in iter(e.v).filter(|x| x.t != NULL) {
        match x.key {
            b"v" => v = number(AT, "v", &x)?,
            b"key" => key = Some(object(AT, "key", &x)?),
            b"name" => name = text(AT, "name", &x)?.to_string(),
            b"unique" if x.t != BOOL && !x.is_num() => return err(TYPE, format!("BSON field '{AT}.unique' is the wrong type '{}', expected types '[double, decimal, bool, int, long]'", type_name(x.t))),
            b"unique" => unique = Some(x.truthy()),
            k => return crate::base::err::unknown_field(&format!("{AT}.{}", String::from_utf8_lossy(k))),
        }
    }
    let Some(key) = key else { return missing("create.clusteredIndex.key") };
    let Some(unique) = unique else { return missing("create.clusteredIndex.unique") };
    if !(El { t: DOC, key: b"", v: key }).same(&El { t: DOC, key: b"", v: &crate::storage::store::id_key() }) {
        return err(INVALID_INDEX_SPECIFICATION_OPTION, "The clusteredIndex option is only supported for key: {_id: 1}");
    }
    if !unique {
        return err(5979700, "The clusteredIndex option requires unique: true to be specified");
    }
    if name.is_empty() || name.contains('\0') {
        return err(CANNOT_CREATE_INDEX, if name.is_empty() { "The clusteredIndex name cannot be empty" } else { "The clusteredIndex name cannot contain NUL bytes" });
    }
    if v != 2 {
        return err(5979704, format!("Invalid clusteredIndex specification {{ v: {v}, key: {{ _id: 1 }}, name: \"{name}\", unique: true }}; cannot create a clusteredIndex with v={v}"));
    }
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn choosy_options() {
        assert!(!Options::default().choosy());
        assert!(Options { images: true, ..Default::default() }.choosy());
    }
}

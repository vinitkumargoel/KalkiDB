//! Reads pipelines: what each stage takes, and where it may stand.
use crate::types::show;
use crate::language::acc::AccDef;
use crate::language::acc_parse::accs;
use crate::pipeline::agg::{Key, Lookup, Need, Stage, far, fickle};
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, Ex, SortSpec};
use crate::pipeline::geonear::{self, GeoNear};
use crate::pipeline::optimize::optimize;
use crate::language::project::{Proj, USE, names};
use crate::language::query::{self, Path};
use crate::{pipeline::bucket_auto, pipeline::densify, pipeline::fusion, pipeline::graph, pipeline::info, pipeline::merge, language::meta, pipeline::out, pipeline::redact, language::slots, base::work};

/// Where a pipeline runs: its database, and its collection unless it runs on the database as a whole.
#[derive(Clone, Copy)]
pub struct At<'a> {
    pub db: &'a str,
    pub coll: Option<&'a str>,
}
/// The error for a search stage.
pub const NEEDS_ATLAS: i32 = 31082;

/// What a pipeline is part of.
#[derive(Clone, Copy, PartialEq)]
pub enum In {
    Top,
    Facet,
    Lookup,
    Union,
    /// A pipeline of $rankFusion or $scoreFusion, which checks itself what may be in it.
    Fusion,
}
impl In {
    fn refuse<T>(self, name: &str) -> Res<T> {
        match self {
            In::Facet => err(40600, format!("{name} is not allowed to be used within a $facet stage")),
            In::Lookup => err(51047, format!("{name} is not allowed within a $lookup's sub-pipeline")),
            _ => err(31441, format!("{name} is not allowed within a $unionWith's sub-pipeline")),
        }
    }
}
const MAX_STAGES: usize = 1000;
/// How many may wait for one another, pipelines within pipelines included.
const MAX_DEPTH: usize = 3000;
/// Stages that make their own documents, and so come first.
const FIRST: &[&str] = &["$collStats", "$indexStats", "$planCacheStats", "$currentOp", "$documents", "$listLocalSessions", "$listSessions", "$querySettings", "$queryStats", "$listClusterCatalog", "$listCatalog", "$changeStream"];
/// Those of them that no collection is needed for.
const ALONE: &[&str] = &["$currentOp", "$documents", "$listLocalSessions", "$listSessions", "$querySettings", "$queryStats", "$listClusterCatalog"];

/// The name MongoDB's messages use for a stage: some stand for others.
fn shown(name: &str) -> &str {
    match name {
        "$querySettings" => "$_internalListQuerySettings",
        "$listClusterCatalog" => "$_internalListCollections",
        "$unset" => "$project",
        "$count" | "$sortByCount" | "$bucket" => "$group",
        "$replaceWith" => "$replaceRoot",
        "$setWindowFields" | "$densify" | "$rankFusion" => "$sort",
        "$fill" => "$addFields",
        "$changeStream" => "$_internalChangeStreamOplogMatch",
        "$score" | "$scoreFusion" => "$setMetadata",
        n => n,
    }
}

/// The first stage that an update can't have, by the name of what it stands for.
pub fn beyond_update(p: &El) -> Option<String> {
    let mut all = iter(p.v).filter_map(|s| iter(s.v).next());
    let found = all.find_map(|e| {
        let k = e.key;
        let windows = || match get(e.v, b"output") {
            Some(o) if k == b"$fill" => iter(o.v).any(|x| get(x.v, b"method").is_some()),
            _ => true,
        };
        match k {
            b"$set" | b"$addFields" | b"$unset" | b"$project" | b"$replaceRoot" | b"$replaceWith" | b"$score" => None,
            b"$fill" | b"$setWindowFields" if !windows() => None,
            b"$fill" | b"$setWindowFields" if get(e.v, b"sortBy").or(get(e.v, b"partitionBy")).or(get(e.v, b"partitionByFields")).is_none() => Some("$_internalSetWindowFields".into()),
            b"$fill" => Some("$sort".into()),
            _ => Some(shown(&String::from_utf8_lossy(k)).to_string()),
        }
    });
    found
}
pub fn parse(p: &El, at: &At) -> Res<Vec<Stage>> {
    meta::knowing(meta::FRESH, || parse_rest(p, at))
}
/// The same for the end of a longer pipeline, whose documents carry what meta::known() says.
pub fn parse_rest(p: &El, at: &At) -> Res<Vec<Stage>> {
    let read = || parse_in(p, at, In::Top);
    let (mut v, asked) = expr::folding("Failed to optimize pipeline", || meta::asking(read))?;
    short(p, 7749501)?;
    if deep(&v) > crate::pipeline::agg::NESTED {
        return crate::pipeline::agg::too_deep();
    }
    // each stage calls the next, so their number is also a depth
    if count(&v) > MAX_DEPTH {
        return err(7749501, format!("Pipelines within pipelines may be no longer than {MAX_DEPTH} stages together."));
    }
    slots::mark(p, &mut v)?;
    optimize(&mut v);
    meta::place(&mut v, asked);
    Ok(v)
}
/// How far down pipelines go within one another; those of a $facet count as its own.
fn deep(v: &[Stage]) -> usize {
    v.iter().map(|s| s.inner().iter().map(|p| deep(p)).max().map_or(0, |n| n + usize::from(!matches!(s, Stage::Facet(_))))).max().unwrap_or(0)
}
fn count(v: &[Stage]) -> usize {
    v.len() + v.iter().flat_map(|s| s.inner()).map(|p| count(p)).max().unwrap_or(0)
}
/// Refuses a pipeline with too many stages.
pub fn short(p: &El, code: i32) -> Res<()> {
    if p.items().nth(MAX_STAGES).is_some() { err(code, format!("Pipeline length must be no longer than {MAX_STAGES} stages.")) } else { Ok(()) }
}
/// Refuses what is no list of documents.
pub fn listed(p: &El) -> Res<()> {
    if p.t != ARRAY {
        return err(TYPE, "A pipeline must be an array of objects");
    }
    if p.items().any(|s| s.t != DOC) { err(TYPE, "Each element of the 'pipeline' array must be an object") } else { Ok(()) }
}
/// The one field of each item of a pipeline.
fn items<'a>(p: &El<'a>) -> Res<Vec<El<'a>>> {
    if p.t != ARRAY {
        return err(TYPE, "A pipeline must be an array of objects");
    }
    let one = |s: El<'a>| {
        if s.t != DOC {
            return err(TYPE, "Each element of the 'pipeline' array must be an object");
        }
        let mut it = iter(s.v);
        match (it.next(), it.next()) {
            (Some(e), None) => Ok(e),
            _ => err(40323, "A pipeline stage specification object must contain exactly one field."),
        }
    };
    iter(p.v).map(one).collect()
}
/// Refuses stages that are not in MongoDB's stable API.
fn stable(name: &str, e: &El) -> Res<()> {
    const NOT: &[&str] = &[
        "$changeStreamSplitLargeEvent", "$currentOp", "$fill", "$indexStats", "$listCachedAndActiveUsers", "$listCatalog", "$listClusterCatalog", "$listLocalSessions", "$listSearchIndexes", "$listSessions", "$planCacheStats", "$querySettings", "$queryStats",
        "$rankFusion", "$score", "$scoreFusion", "$search", "$searchMeta", "$vectorSearch",
    ];
    match name {
        _ if NOT.contains(&name) => work::stable(name),
        "$collStats" if e.t == DOC && iter(e.v).any(|x| x.key != b"count") => err(API_STRICT_ERROR, "only the 'count' option to $collStats is supported in API Version 1"),
        _ => Ok(()),
    }
}
/// What `$meta` may ask for after a stage.
fn know(name: &str, s: Option<&Stage>) {
    use meta::*;
    let was = known();
    set_known(match name {
        "$match" if matches!(s, Some(Stage::Match(m)) if m.has_text()) => was | TEXT,
        "$match" => was,
        "$unionWith" => was,
        "$sort" | "$setWindowFields" => (was | SORT) & !FRESH,
        "$geoNear" => (was | GEO | SORT) & !FRESH,
        // the new documents have none of these, but asking is no error
        "$group" | "$count" | "$sortByCount" | "$bucket" | "$bucketAuto" | "$facet" => was & (TEXT | GEO) | SORT,
        _ => was & !FRESH,
    });
}
/// Reads stages, and gives their names too.
fn read_all<'a>(list: &[El<'a>], at: &At, at_stage: &dyn Fn(usize)) -> Res<(Vec<Stage>, Vec<&'a str>)> {
    let (mut v, mut all) = (vec![], vec![]);
    for (i, e) in list.iter().enumerate() {
        at_stage(i);
        let name = key_str(e.key)?;
        if work::strict() {
            stable(name, e)?;
        }
        crate::commands::status::stage(name);
        all.push(name);
        if name == "$match" {
            meta::knowing(0, || read(name, e, at, &mut v))?;
        } else {
            read(name, e, at, &mut v)?;
        }
        know(name, v.last());
    }
    Ok((v, all))
}
pub fn parse_in(p: &El, at: &At, part: In) -> Res<Vec<Stage>> {
    let list = items(p)?;
    if part != In::Top {
        short(p, if matches!(part, In::Lookup | In::Union) { 12788402 } else { 7749501 })?;
    }
    if part == In::Facet && at.coll == Some("") {
        // a stage for no collection has no complaint of its own here
        list.iter().try_for_each(|e| if ALONE.contains(&key_str(e.key)?) { part.refuse(shown(key_str(e.key)?)) } else { Ok(()) })?;
    }
    let (v, all) = crate::language::slots::reading(p, matches!(part, In::Top | In::Union), |at_stage| read_all(&list, at, at_stage))?;
    if part == In::Fusion {
        return Ok(v);
    }
    if part != In::Top
        && let Some(n) = all.iter().find(|n| matches!(**n, "$out" | "$merge") || part == In::Facet && (FIRST.contains(n) || matches!(**n, "$facet" | "$geoNear" | "$changeStreamSplitLargeEvent")) || matches!(part, In::Lookup | In::Union) && **n == "$changeStream")
    {
        return part.refuse(if FIRST.contains(n) { shown(n) } else { n });
    }
    if part == In::Facet {
        list.iter().try_for_each(within_facet)?;
    }
    placed(&all, at)?;
    let text = |s: &Stage| matches!(s, Stage::Match(m) if m.has_text());
    if v.iter().skip(1).any(text) {
        return err(17313, "$match with $text is only allowed as the first pipeline stage");
    }
    if part == In::Facet && v.first().is_some_and(text) {
        return err(40218, "query requires text score metadata, but it is not available");
    }
    geonear::placed(&v).map_err(|e| if part == In::Lookup { at.running(e) } else { e })?;
    Ok(v)
}
/// What a $facet can't hold, its $lookup and $unionWith can't either.
fn within_facet(e: &El) -> Res<()> {
    let of = key_str(e.key)?;
    if !matches!(of, "$lookup" | "$unionWith") || e.t != DOC {
        return Ok(());
    }
    for x in get(e.v, b"pipeline").iter().flat_map(|p| p.items()).flat_map(|s| iter(s.v)) {
        let n = key_str(x.key)?;
        if FIRST.contains(&n) || matches!(n, "$facet" | "$geoNear") {
            return In::Facet.refuse(&format!("{} inside of {of}", shown(n)));
        }
        within_facet(&x)?;
    }
    Ok(())
}
/// Checks what may come first and last.
fn placed(all: &[&str], at: &At) -> Res<()> {
    match (all.first(), at.coll) {
        (Some(&"$changeStream"), _) => {}
        (None, None) => return err(INVALID_NAMESPACE, "{aggregate: 1} is not valid for an empty pipeline."),
        (Some(n), None) if !ALONE.contains(n) && *n != "$listCatalog" => return err(INVALID_NAMESPACE, format!("{{aggregate: 1}} is not valid for '{}'; a collection is required.", shown(n))),
        (Some(n), Some(c)) if ALONE.contains(n) && !(*n == "$listSessions" && c == "system.sessions") => {
            return err(INVALID_NAMESPACE, format!("'{}' can only be run with database or cluster-level aggregation {{aggregate: 1}}", shown(n)));
        }
        _ => {}
    }
    for (i, n) in all.iter().enumerate() {
        if i > 0 && FIRST.contains(n) {
            return err(40602, format!("{} is only valid as the first stage in a pipeline", shown(n)));
        }
        if i > 0 && matches!(*n, "$rankFusion" | "$scoreFusion") {
            return err(10170100, "$rankFusion/$scoreFusion can only be the first stage of an aggregation pipeline.");
        }
        if i + 1 < all.len() && matches!(*n, "$out" | "$merge") {
            return err(40601, format!("{n} can only be the final stage in the pipeline"));
        }
    }
    match all.iter().find(|n| **n == "$changeStreamSplitLargeEvent") {
        Some(n) if all[0] != "$changeStream" => err(ILLEGAL_OPERATION, format!("{n} can only be used in a $changeStream pipeline")),
        _ => Ok(()),
    }
}
impl At<'_> {
    pub fn ns(&self) -> String {
        format!("{}.{}", self.db, self.coll.unwrap_or("$cmd.aggregate"))
    }
    /// Words an error as one met while the pipeline ran.
    pub fn running(&self, e: Err) -> Err {
        e.during("aggregate", &self.ns())
    }
}

/// The rights a pipeline needs: database, collection and action.
pub fn rights(v: &[Stage], at: &At, out: &mut Vec<Need>) {
    match (v.first(), at.coll) {
        (Some(s), _) if s.source() => {}
        (_, Some(c)) if !c.is_empty() => out.push((at.db.into(), c.into(), "find")),
        _ => {}
    }
    for s in v {
        match s {
            Stage::Lookup(l) => rights(&l.pipe, &At { coll: Some(&l.from), ..*at }, out),
            Stage::Union(from, p, _) => rights(p, &At { coll: Some(from), ..*at }, out),
            Stage::Facet(f) => f.iter().for_each(|x| rights(&x.1, &At { coll: None, ..*at }, out)),
            Stage::Step(s) => s.needs(at, out),
            _ => {}
        }
    }
}

/// The last stage of an aggregate command when that one writes.
pub fn stores(cmd: &[u8]) -> Option<&'static str> {
    let last = get(cmd, b"pipeline")?.items().last()?;
    match iter(last.v).next().filter(|_| last.t == DOC)?.key {
        b"$out" => Some("$out"),
        b"$merge" => Some("$merge"),
        _ => None,
    }
}

/// A stage that tells of this server alone, for which only a "local" read makes sense.
pub fn local_only(cmd: &[u8]) -> Option<&'static str> {
    const NAMES: [&str; 4] = ["$currentOp", "$listClusterCatalog", "$listLocalSessions", "$planCacheStats"];
    fn seek(p: El) -> Option<&'static str> {
        p.items().filter(|s| s.t == DOC).flat_map(|s| iter(s.v)).find_map(|e| match e.key {
            b"$facet" if e.t == DOC => iter(e.v).filter(|p| p.t == ARRAY).find_map(seek),
            k => NAMES.iter().find(|n| n.as_bytes() == k).copied(),
        })
    }
    get(cmd, b"pipeline").filter(|p| p.t == ARRAY).and_then(seek)
}

// ---- parts of a stage's argument ----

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
/// Reads a stage written with others.
pub fn written(at: &At, v: &mut Vec<Stage>, name: &str, arg: &[u8]) -> Res<()> {
    read(name, &El { t: DOC, key: name.as_bytes(), v: arg }, at, v)
}

// ---- the stages ----

/// Reads one stage and adds what it stands for.
fn read(name: &str, e: &El, at: &At, v: &mut Vec<Stage>) -> Res<()> {
    let s = match name {
        "$match" if e.t == DOC => Stage::Match(query::parse_match(e.v)?),
        "$match" => return err(15959, "the match filter must be an expression in an object"),
        "$project" if e.t == DOC => Stage::Project(Proj::parse(e.v, false)?),
        "$project" => return err(15969, "$project specification must be an object"),
        "$addFields" | "$set" => Stage::Project(Proj::add_fields(e, name)?),
        "$unset" => Stage::Project(Proj::unset(e)?),
        "$group" => group(e)?,
        "$sort" if e.t != DOC => return err(15973, "the $sort key specification must be an object"),
        "$sort" if is_empty(e.v) => return err(15976, "$sort stage must have at least one sort key"),
        "$sort" => Stage::Sort(sort_spec(e)?),
        "$limit" => match amount(e, name, 5107201)? {
            0 => return err(15958, "the limit must be positive"),
            n => Stage::Limit(n),
        },
        "$skip" => Stage::Skip(amount(e, name, 5107200)?),
        // they only say where MongoDB may not rearrange a pipeline or splits it between shards
        "$_internalInhibitOptimization" | "$_internalSplitPipeline" if e.t == DOC => Stage::Skip(0),
        "$_internalInhibitOptimization" | "$_internalSplitPipeline" => return err(TYPE, format!("{name} must take a nested object but found: {}", shown_field(e))),
        "$count" => Stage::Count(count_name(e)?),
        "$unwind" => unwind(e)?,
        "$replaceRoot" => {
            if e.t != DOC {
                return err(40229, format!("expected an object as specification for $replaceRoot stage, got {}", type_name(e.t)));
            }
            fields(name, e.v, &[("newRoot", "t!")])?;
            Stage::Root(expr::parse(&get(e.v, b"newRoot").unwrap_or(El::MISSING))?, "'newRoot' expression ")
        }
        "$replaceWith" => Stage::Root(expr::parse(e)?, "'replacement document' "),
        "$sortByCount" => {
            match e.as_str() {
                Some(s) if !s.starts_with('$') || s == "$" => return err(40148, "the sortByCount field must be defined as a $-prefixed path or an expression inside an object"),
                None if e.t != DOC => return err(40149, "the sortByCount field must be specified as a string or as an object"),
                None if !iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$")) => return err(40147, "the sortByCount field must be defined as a $-prefixed path or an expression inside an object"),
                _ => {}
            }
            v.push(Stage::Group(Key::Ex(expr::parse(e)?), vec![AccDef::count("count")]));
            Stage::Sort(vec![(Path::new("count"), true)])
        }
        "$bucket" => {
            v.push(bucket(e)?);
            Stage::Sort(vec![(Path::new("_id"), false)])
        }
        "$lookup" => lookup(e, at)?,
        "$facet" => facet(e, at)?,
        "$setWindowFields" => crate::pipeline::window_parse::stage(e)?,
        "$sample" => sample(e)?,
        "$geoNear" => Stage::GeoNear(Box::new(GeoNear::parse(e)?)),
        "$unionWith" => union(e, at)?,
        "$documents" => {
            let mut d = vec![];
            let a = d.begin();
            d.raw(e.t, b"_tempDocumentsField", e.v);
            d.end(a);
            Proj::parse(&d, false).map_err(|mut e| {
                e.msg = e.msg.replace("Invalid $project", "Invalid $documents");
                e
            })?;
            Stage::Step(Box::new(info::Documents(expr::parse(e)?)))
        }
        "$bucketAuto" => Stage::Step(Box::new(bucket_auto::BucketAuto::parse(e)?)),
        "$densify" => return densify::parse(e, v),
        "$fill" => return densify::fill(e, at, v),
        "$graphLookup" => Stage::Step(Box::new(graph::Graph::parse(e, at)?)),
        "$redact" => Stage::Step(Box::new(redact::Redact::parse(e)?)),
        "$out" => Stage::Step(Box::new(out::Out::parse(e, at)?)),
        "$merge" => Stage::Step(Box::new(merge::Merge::parse(e, at)?)),
        "$score" => fusion::score(e)?,
        "$rankFusion" | "$scoreFusion" => fusion::parse(name, e, at)?,
        _ => info::parse(name, e, at)?,
    };
    v.push(s);
    Ok(())
}
/// The number a $limit or $skip takes.
fn amount(e: &El, name: &str, code: i32) -> Res<i64> {
    let why = match e.as_i64() {
        _ if !e.is_num() => "Expected a number in",
        Some(n) if n >= 0 => return Ok(n),
        Some(_) => "Expected a non-negative number in",
        None if e.t == DOUBLE && e.as_f64().is_nan() => "Expected an integer, but found NaN in",
        None if e.t == DOUBLE && e.as_f64().abs() < 9.2e18 => "Expected an integer",
        None => "Cannot represent as a 64-bit integer",
    };
    err(code, format!("invalid argument to {name} stage: {why}: {}", shown_field(e)))
}
fn count_name(e: &El) -> Res<String> {
    let Some(s) = e.as_str() else { return err(40156, "the count field must be a non-empty string") };
    if s.is_empty() {
        return err(40157, "the count field must be a non-empty string");
    }
    if s.starts_with('$') {
        return err(40158, "the count field cannot be a $-prefixed path");
    }
    if s.contains('\0') {
        return err(40159, "the count field cannot contain a null byte");
    }
    if s.contains('.') {
        return err(40160, "the count field cannot contain '.'");
    }
    if s == "_id" {
        return err(9039800, "the count field cannot be '_id'");
    }
    Ok(s.into())
}
fn unwind(e: &El) -> Res<Stage> {
    let (mut from, mut index, mut keep) = (None, None, false);
    match e.t {
        STR => from = e.as_str(),
        DOC => {
            for x in iter(e.v) {
                match key_str(x.key)? {
                    "path" if x.t == STR => from = x.as_str(),
                    "path" => return err(28808, format!("expected a string as the path for $unwind stage, got {}", type_name(x.t))),
                    "preserveNullAndEmptyArrays" if x.t == BOOL => keep = x.truthy(),
                    "preserveNullAndEmptyArrays" => return err(28809, format!("expected a boolean for the preserveNullAndEmptyArrays option to $unwind stage, got {}", type_name(x.t))),
                    "includeArrayIndex" => match x.as_str() {
                        Some(s) if s.starts_with('$') => return err(28822, format!("includeArrayIndex option to $unwind stage should not be prefixed with a '$': {s}")),
                        Some(s) if !s.is_empty() => index = Some(path(s)?),
                        _ => return err(28810, format!("expected a non-empty string for the includeArrayIndex  option to $unwind stage, got {}", type_name(x.t))),
                    },
                    k => return err(28811, format!("unrecognized option to $unwind stage: {k}")),
                }
            }
        }
        _ => return err(15981, format!("expected either a string or an object as specification for $unwind stage, got {}", type_name(e.t))),
    }
    let Some(s) = from.filter(|s| !s.is_empty()) else { return err(28812, "no path specified to $unwind stage") };
    let Some(p) = s.strip_prefix('$') else { return err(28818, format!("path option to $unwind stage should be prefixed with a '$': {s}")) };
    if p.contains('\0') {
        return err(16419, "field path must not contain embedded null characters");
    }
    Ok(Stage::Unwind { path: path(p)?, index, keep })
}
fn group(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return err(15947, "a group's fields must be specified in an object");
    }
    let mut rest = vec![];
    let a = rest.begin();
    let mut key = None;
    for x in iter(e.v) {
        match x.key {
            b"_id" if key.is_some() => return err(15948, "a group's _id may only be specified once"),
            b"_id" => key = Some(group_key(&x)?),
            b"$doingMerge" => {}
            _ => rest.el(&x),
        }
    }
    rest.end(a);
    let out = accs(&rest)?;
    match key {
        Some(k) => Ok(Stage::Group(k, out)),
        None => err(15955, "a group specification must include an _id"),
    }
}
fn group_key(e: &El) -> Res<Key> {
    let made = e.t == DOC && !iter(e.v).next().is_none_or(|x| x.key.starts_with(b"$"));
    if made && iter(e.v).any(|x| x.is_num() || x.t == BOOL) {
        return err(17390, "$group does not support inclusion-style expressions");
    }
    let whole = Key::Ex(expr::parse(e)?);
    let mut fields = iter(if e.t == DOC { e.v } else { EMPTY });
    let (Some(x), None) = (fields.next(), fields.next()) else { return check_key(e, whole) };
    if x.key.starts_with(b"$") {
        return Ok(whole);
    }
    check_key(e, Key::Field(x.key.into(), expr::parse(&x)?))
}
/// Checks the names and values in a document that makes the group's _id.
fn check_key(e: &El, k: Key) -> Res<Key> {
    if e.t != DOC || iter(e.v).any(|x| x.key.starts_with(b"$")) {
        return Ok(k);
    }
    for x in iter(e.v) {
        let name = key_str(x.key)?;
        if name.contains('.') {
            return err(16412, format!("{USE} contain '.', given '{name}'."));
        }
        names(name)?;
    }
    Ok(k)
}
fn bucket(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return err(40201, format!("Argument to $bucket stage must be an object, but found type: {}.", type_name(e.t)));
    }
    let plain = |x: &El| show::json(&El { key: b"", ..*x });
    let (mut by, mut bounds, mut default) = (None, None::<Vec<V>>, None::<V>);
    let mut out = vec![AccDef::count("count")];
    for x in iter(e.v) {
        match key_str(x.key)? {
            "groupBy" => {
                if !computed(&x) {
                    return err(40202, format!("The $bucket 'groupBy' field must be defined as a $-prefixed path or an expression, but found: {}.", plain(&x)));
                }
                by = Some(expr::parse(&x)?);
            }
            "boundaries" => bounds = Some(boundaries(&x)?),
            "default" => match constant(&x)? {
                Some(v) => default = Some(as_default(&x, v)),
                None => return err(40195, format!("The $bucket 'default' field must be a constant expression, but found: {}.", plain(&x))),
            },
            "output" if x.t != DOC => return err(40196, format!("The $bucket 'output' field must be an object, but found type: {}.", type_name(x.t))),
            "output" => {
                if get(x.v, b"_id").is_some() {
                    return err(15948, "a group's _id may only be specified once");
                }
                out = accs(x.v)?;
            }
            k => return err(40197, format!("Unrecognized option to $bucket: {k}.")),
        }
    }
    let (Some(by), Some(bounds)) = (by, bounds) else { return err(40198, "$bucket requires 'groupBy' and 'boundaries' to be specified.") };
    if let (Some(d), [low, .., high]) = (&default, &bounds[..])
        && d.el().cmp(&low.el()).is_ge()
        && d.el().cmp(&high.el()).is_lt()
    {
        return err(40199, "The $bucket 'default' field must be less than the lowest boundary or greater than or equal to the highest boundary.");
    }
    Ok(Stage::Group(Key::Bucket(by, bounds, default), out))
}
/// MongoDB hands the default on in a form that turns code into text and wraps the lowest and highest value.
fn as_default(given: &El, v: V<'static>) -> V<'static> {
    match given.t {
        CODE => V::new(STR, given.v),
        MINKEY | MAXKEY => {
            let mut d = vec![];
            let a = d.begin();
            d.raw(given.t, b"", b"");
            d.end(a);
            V::new(DOC, &d)
        }
        _ => v,
    }
}
/// Is this a path or an operator, and not just a value?
pub fn computed(e: &El) -> bool {
    e.as_str().is_some_and(|s| s.starts_with('$')) || e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$"))
}
fn boundaries(e: &El) -> Res<Vec<V<'static>>> {
    if e.t != ARRAY {
        return err(40200, format!("The $bucket 'boundaries' field must be an array, but found type: {}.", type_name(e.t)));
    }
    let mut v: Vec<V> = vec![];
    for x in iter(e.v) {
        match constant(&x)? {
            Some(c) if !x.as_str().is_some_and(|s| s.starts_with("$$")) => v.push(c),
            _ => return err(40191, format!("The $bucket 'boundaries' field must be an array of constant values, but found value: {}.", show::json(&El { key: b"", ..x }))),
        }
    }
    if v.len() < 2 {
        return err(40192, format!("The $bucket 'boundaries' field must have at least 2 values, but found {} value(s).", v.len()));
    }
    for (i, w) in v.windows(2).enumerate() {
        let (a, b) = (w[0].el(), w[1].el());
        if class(a.t) != class(b.t) {
            return err(40193, format!("All values in the the 'boundaries' option to $bucket must have the same type. Found conflicting types {} and {}.", type_name(a.t), type_name(b.t)));
        }
        if a.cmp(&b).is_ge() {
            return err(40194, format!("The 'boundaries' option to $bucket must be sorted, but elements {i} and {} are not in ascending order ({} is not less than {}).", i + 1, show::json(&a), show::json(&b)));
        }
    }
    Ok(v)
}
fn sample(e: &El) -> Res<Stage> {
    if e.t != DOC {
        return err(28745, "the $sample stage specification must be an object");
    }
    let mut size = None;
    for x in iter(e.v) {
        match key_str(x.key)? {
            "size" if !x.is_num() => return err(28746, "size argument to $sample must be a number"),
            // fractions are cut off and what does not fit is the largest number
            "size" => size = Some(x.whole()),
            k => return err(28748, format!("unrecognized option to $sample: {k}")),
        }
    }
    match size {
        None => err(28749, "$sample stage must specify a size"),
        Some(n) if n > 0 => Ok(Stage::Sample(n as usize)),
        _ => err(28747, "size argument to $sample must be a positive integer"),
    }
}
/// The collection a stage names must be one: gives the database's name when there is none.
pub fn named<'a>(stage: &str, s: &'a str, at: &At) -> Res<&'a str> {
    match s {
        "" => err(INVALID_NAMESPACE, format!("invalid {stage} namespace: {}", at.db)),
        s if s.starts_with('.') => err(INVALID_NAMESPACE, format!("Collection names cannot start with '.': {s}")),
        s if s.contains('\0') => err(INVALID_NAMESPACE, "namespaces cannot have embedded null characters"),
        s => Ok(s),
    }
}
fn lookup(e: &El, at: &At) -> Res<Stage> {
    const NAME: &str = "$lookup";
    if e.t != DOC {
        return err(PARSE, format!("the {NAME} stage specification must be an object, but found {}", type_name(e.t)));
    }
    let d = e.v;
    fields(NAME, d, &[("from", "t"), ("as", "s!"), ("localField", "s"), ("foreignField", "s"), ("let", "o"), ("pipeline", "t")])?;
    let from = match get(d, b"from") {
        None => None,
        Some(f) if f.t == DOC => {
            fields("from", f.v, &[("db", "s"), ("coll", "s")])?;
            let part = |k| opt_str(f.v, k).unwrap_or("");
            return err(PARSE, format!("{NAME} with syntax {{from: {{db:<>, coll:<>}},..}} is not supported for db: {} and coll: {}", part("db"), part("coll")));
        }
        Some(f) => match f.as_str() {
            Some(s) => Some(named(NAME, s, at)?),
            None => return err(PARSE, format!("{NAME} 'from' field must be a string or an object, but found {}", type_name(f.t))),
        },
    };
    let to = path(opt_str(d, "as").unwrap_or(""))?;
    let part = |k| opt_str(d, k).filter(|s| !s.is_empty()).map(path).transpose();
    let (local, foreign) = (part("localField")?, part("foreignField")?);
    let given = get(d, b"pipeline");
    if from.is_none() && given.is_none() {
        return err(PARSE, "must specify 'pipeline' when 'from' is empty");
    }
    match &given {
        None if local.is_none() || foreign.is_none() => return err(PARSE, "$lookup requires either 'pipeline' or both 'localField' and 'foreignField' to be specified"),
        None if get(d, b"let").is_some() => return err(PARSE, "$lookup with a 'let' argument must also specify 'pipeline'"),
        Some(_) if local.is_some() != foreign.is_some() => return err(PARSE, "$lookup requires both or neither of 'localField' and 'foreignField' to be specified"),
        _ => {}
    }
    let lets = expr::ignored(|| variables(get(d, b"let")))?;
    // it is worked out for each document, so an error in a constant part shows only then
    let inner = |p| expr::giving(lets.iter().map(|l| &l.0[..]), || expr::ignored(|| nested(NAME, &p, from, at, In::Lookup)));
    let (mut pipe, asked) = given.map_or(Ok((vec![], 0)), |p| meta::asking(|| inner(p)))?;
    if local.is_some() && matches!(pipe.first(), Some(Stage::GeoNear(_))) {
        return err(40603, geonear::LATE); // the match on foreignField goes before it
    }
    meta::place(&mut pipe, asked);
    let far = far(given);
    let memo = far.as_ref().filter(|_| !given.is_some_and(|p| fickle(p.v))).map(|_| Default::default());
    Ok(Stage::Lookup(Box::new(Lookup { from: from.unwrap_or("").into(), local, foreign, lets, pipe, to, far, memo })))
}
/// A pipeline on another collection, which may only be left out when the pipeline brings its own documents.
fn nested(stage: &str, p: &El, from: Option<&str>, at: &At, part: In) -> Res<Vec<Stage>> {
    if from.is_none() && !items(p)?.first().is_some_and(|e| e.key == b"$documents") {
        return err(PARSE, format!("{stage} stage without explicit collection must have a pipeline with $documents as first stage"));
    }
    meta::knowing(0, || parse_in(p, &At { db: at.db, coll: from }, part))
}
fn union(e: &El, at: &At) -> Res<Stage> {
    const NAME: &str = "$unionWith";
    let (from, pipe) = match e.t {
        STR => (e.as_str(), None),
        DOC => {
            fields(NAME, e.v, &[("coll", "s"), ("pipeline", "t")])?;
            (opt_str(e.v, "coll"), get(e.v, b"pipeline"))
        }
        _ => return err(PARSE, format!("the {NAME} stage specification must be an object or string, but found {}", type_name(e.t))),
    };
    if from == Some("") {
        return err(INVALID_NAMESPACE, format!("Namespace {}is not a valid collection name", at.db)).map_err(|e| at.running(e));
    }
    if from.is_none() && pipe.is_none() {
        return err(PARSE, format!("{NAME} stage without explicit collection must have a pipeline with $documents as first stage"));
    }
    let from = from.map(|s| named(NAME, s, at)).transpose()?;
    let (mut stages, asked) = pipe.map_or(Ok((vec![], 0)), |p| meta::asking(|| nested(NAME, &p, from, at, In::Union)))?;
    if let Some(p) = &pipe {
        slots::mark(p, &mut stages)?;
    }
    meta::place(&mut stages, asked);
    Ok(Stage::Union(from.unwrap_or("").into(), stages, far(pipe)))
}
fn facet(e: &El, at: &At) -> Res<Stage> {
    if e.t != DOC || is_empty(e.v) {
        return err(40169, format!("the $facet specification must be a non-empty object, but found: {}", shown_field(e)));
    }
    for p in iter(e.v) {
        let name = key_str(p.key)?;
        plain_name("$facet", name)?;
        if p.t != ARRAY {
            return err(40170, format!("arguments to $facet must be arrays, {name} is type {}", type_name(p.t)));
        }
        if let Some(x) = iter(p.v).find(|x| x.t != DOC) {
            return err(40171, format!("elements of arrays in $facet spec must be non-empty objects, {name} argument contained an element of type {}: {}", type_name(x.t), shown_field(&x)));
        }
    }
    let one = |p: El| {
        let of = At { db: at.db, coll: at.coll.or(Some("")) };
        let read = || meta::knowing(meta::known() & !meta::FRESH, || parse_in(&p, &of, In::Facet));
        let (mut v, asked) = expr::folding("Failed to optimize pipeline", || meta::asking(read))?;
        meta::place(&mut v, asked & meta::SORT);
        meta::ask(asked & !meta::SORT);
        Ok((key_str(p.key)?.to_string(), v))
    };
    Ok(Stage::Facet(iter(e.v).map(one).collect::<Res<_>>()?))
}
/// Names of pipelines become fields of the result.
pub fn plain_name(stage: &str, name: &str) -> Res<()> {
    let bad = |code, why: String| err(code, format!("{stage} pipeline names must follow the naming rules of field path expressions. :: caused by :: FieldPath field names may not {why}"));
    match name {
        "" => bad(15998, "be empty strings.".into()),
        n if expr::bad_dollar(n) => bad(16410, format!("start with '$', given '{n}'.")),
        n if n.contains('.') => bad(16412, format!("contain '.', given '{n}'.")),
        _ => Ok(()),
    }
}

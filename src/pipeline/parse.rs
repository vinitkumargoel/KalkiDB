//! Reads pipelines: what each stage takes, and where it may stand.
use crate::base::{err::*, work};
use crate::language::{acc::AccDef, args::{fields, shown_field, sort_spec}, expr, meta, project::Proj, query::{self, Path}, slots};
use crate::types::bson::*;
use crate::pipeline::{env, groups::Key, optimize::optimize, stage::{Need, Stage}, stages::{bucket_auto, densify, fusion, graph, info, merge, out, redact, told}, stages::bucket::bucket, stages::facet::facet, stages::geonear::{self, GeoNear}, stages::group::group, stages::limit::{amount, count_name}, stages::lookup::lookup, stages::sample::sample, stages::union::union, stages::unwind::unwind, used};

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
pub(super) const MAX_STAGES: usize = 1000;
/// How many may wait for one another, pipelines within pipelines included.
pub(super) const MAX_DEPTH: usize = 3000;
/// Stages that make their own documents, and so come first.
pub(super) const FIRST: &[&str] = &["$collStats", "$indexStats", "$planCacheStats", "$currentOp", "$documents", "$listLocalSessions", "$listSessions", "$querySettings", "$queryStats", "$listClusterCatalog", "$listCatalog", "$changeStream"];
/// Those of them that no collection is needed for.
pub(super) const ALONE: &[&str] = &["$currentOp", "$documents", "$listLocalSessions", "$listSessions", "$querySettings", "$queryStats", "$listClusterCatalog"];
/// The name MongoDB's messages use for a stage: some stand for others.
pub(super) fn shown(name: &str) -> &str {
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
    if deep(&v) > env::NESTED {
        return env::too_deep();
    }
    // each stage calls the next, so their number is also a depth
    if count(&v) > MAX_DEPTH {
        return err(7749501, format!("Pipelines within pipelines may be no longer than {MAX_DEPTH} stages together."));
    }
    mark(p, &mut v)?;
    optimize(&mut v);
    told::place(&mut v, asked);
    Ok(v)
}
/// Tells the first $group whether MongoDB's newer engine would run it.
pub(super) fn mark(p: &El, v: &mut [Stage]) -> Res<()> {
    let first = v.iter_mut().find_map(|s| if let Stage::Group(_, accs) = s { Some(accs) } else { None });
    first.map_or(Ok(()), |accs| slots::mark(p, accs))
}
/// How far down pipelines go within one another; those of a $facet count as its own.
pub(super) fn deep(v: &[Stage]) -> usize {
    v.iter().map(|s| s.inner().iter().map(|p| deep(p)).max().map_or(0, |n| n + usize::from(!matches!(s, Stage::Facet(_))))).max().unwrap_or(0)
}
pub(super) fn count(v: &[Stage]) -> usize {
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
pub(super) fn items<'a>(p: &El<'a>) -> Res<Vec<El<'a>>> {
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
pub(super) fn stable(name: &str, e: &El) -> Res<()> {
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
pub(super) fn know(name: &str, s: Option<&Stage>) {
    use meta::*;
    let was = known();
    if was & UNTOLD != 0 && name != "$unionWith" {
        return;
    }
    set_known(match name {
        "$match" if matches!(s, Some(Stage::Match(m)) if m.has_text()) => was | TEXT,
        "$match" => was,
        "$unionWith" => was & !UNTOLD,
        n if ALONE.contains(&n) => UNTOLD,
        "$sort" | "$setWindowFields" => (was | SORT) & !FRESH,
        "$geoNear" => (was | GEO | SORT) & !FRESH,
        // the new documents have none of these, but asking is no error
        "$group" | "$count" | "$sortByCount" | "$bucket" | "$bucketAuto" | "$facet" => was & (TEXT | GEO) | SORT,
        _ => was & !FRESH,
    });
}
/// Reads stages, and gives their names too.
pub(super) fn read_all<'a>(list: &[El<'a>], at: &At, at_stage: &dyn Fn(usize)) -> Res<(Vec<Stage>, Vec<&'a str>)> {
    let (mut v, mut all) = (vec![], vec![]);
    for (i, e) in list.iter().enumerate() {
        at_stage(i);
        let name = key_str(e.key)?;
        if work::strict() {
            stable(name, e)?;
        }
        used::note(name);
        all.push(name);
        if name == "$match" {
            meta::knowing(0, || read(name, e, at, &mut v))?;
        } else {
            // only a projection is refused for asking for the key of a sort that is not there
            let was = meta::known();
            meta::set_known(if name == "$project" { was } else { was & !meta::FRESH });
            read(name, e, at, &mut v)?;
            meta::set_known(meta::known() | was & meta::FRESH);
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
pub(super) fn within_facet(e: &El) -> Res<()> {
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
pub(super) fn placed(all: &[&str], at: &At) -> Res<()> {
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
/// Reads a stage written with others.
pub fn written(at: &At, v: &mut Vec<Stage>, name: &str, arg: &[u8]) -> Res<()> {
    read(name, &El { t: DOC, key: name.as_bytes(), v: arg }, at, v)
}
/// Reads one stage and adds what it stands for.
pub(super) fn read(name: &str, e: &El, at: &At, v: &mut Vec<Stage>) -> Res<()> {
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
            Stage::Root(expr::parse(&get(e.v, b"newRoot").unwrap_or(El::MISSING))?, if slots::on() { "" } else { "'newRoot' expression " })
        }
        "$replaceWith" => Stage::Root(expr::parse(e)?, if slots::on() { "" } else { "'replacement document' " }),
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
        "$setWindowFields" => crate::pipeline::stages::window_parse::stage(e)?,
        "$sample" => sample(e)?,
        "$geoNear" => Stage::of(GeoNear::parse(e)?),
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
            Stage::of(info::Documents(expr::parse(e)?))
        }
        "$bucketAuto" => Stage::of(bucket_auto::BucketAuto::parse(e)?),
        "$densify" => return densify::parse(e, v),
        "$fill" => return densify::fill(e, at, v),
        "$graphLookup" => Stage::of(graph::Graph::parse(e, at)?),
        "$redact" => Stage::of(redact::Redact::parse(e)?),
        "$out" => Stage::of(out::Out::parse(e, at)?),
        "$merge" => Stage::of(merge::Merge::parse(e, at)?),
        "$score" => fusion::score(e)?,
        "$rankFusion" | "$scoreFusion" => fusion::parse(name, e, at)?,
        _ => info::parse(name, e, at)?,
    };
    v.push(s);
    Ok(())
}
/// A pipeline on another collection, which may only be left out when the pipeline brings its own documents.
pub(super) fn nested(stage: &str, p: &El, from: Option<&str>, at: &At, part: In) -> Res<Vec<Stage>> {
    if from.is_none() && !items(p)?.first().is_some_and(|e| e.key == b"$documents") {
        return err(PARSE, format!("{stage} stage without explicit collection must have a pipeline with $documents as first stage"));
    }
    meta::knowing(0, || parse_in(p, &At { db: at.db, coll: from }, part))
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

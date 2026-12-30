//! Pipelines of updates.
use crate::base::err::*;
use crate::language::{expr, meta, rewrite::Rewrite, update::{Update, array_filters}};
use crate::types::bson::*;
use crate::pipeline::{parse::{self, At, parse_rest}, stage::Stage};

/// Reads the `u` of an update statement, or a findAndModify's `update`: operators, a new document, or a pipeline.
pub fn read(u: &El, filters: Option<El>) -> Res<Update> {
    if u.t != ARRAY {
        return Update::parse(u, filters);
    }
    let filters = array_filters(filters)?;
    let p = rewrites(u)?;
    if filters.is_empty() { Ok(Update::Pipe(p)) } else { err(PARSE, "arrayFilters may not be specified for pipeline-style updates") }
}
/// Reads the pipeline of an update.
pub fn rewrites(u: &El) -> Res<Vec<Rewrite>> {
    let one = |s| match s {
        Stage::Project(p) => Some(Rewrite::Project(p)),
        Stage::Root(e, what) => Some(Rewrite::Root(e, what)),
        _ => None,
    };
    Ok(stages(u)?.into_iter().filter_map(one).collect())
}
fn stages(u: &El) -> Res<Vec<Stage>> {
    let v = expr::updating(|| expr::ignored(|| meta::knowing(meta::UNTOLD, || parse_rest(u, &At { db: "any", coll: Some("any") }))));
    if v.as_ref().is_err_and(|e| e.code != parse::NEEDS_ATLAS) {
        return v;
    }
    match parse::beyond_update(u) {
        Some(n) => err(INVALID_OPTIONS, format!("{n} is not allowed to be used within an update")),
        None => v,
    }
}
/// Was it met before any statement of the command is looked at? The names of stages are, and the arguments of those that may
/// read or write other collections.
pub fn early(e: &Err) -> bool {
    const STAGES: &[&str] = &["$lookup", "$graphLookup", "$out", "$merge", "$unionWith", "$rankFusion", "$scoreFusion", "$queryStats", "$listSessions", "$listLocalSessions", "$currentOp"];
    let about = || STAGES.iter().any(|s| e.msg.contains(s));
    match e.code {
        40323 | 40324 | 40169 | 40170 | 5447000 | 6188500 | 12109308 | 16990 | 51186 => true,
        16410 => e.msg.starts_with("$facet pipeline names"),
        BAD_VALUE => e.msg.contains("for field 'whenMatched'") || e.msg.contains("for field 'whenNotMatched'"),
        PARSE | TYPE | 40414 | 73 => about() && !e.msg.contains("{aggregate: 1}") && !e.msg.contains("may only be run against"),
        _ => false,
    }
}

//! How often each stage was asked for.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The stages of pipelines, counted by use.
const STAGES: &[&str] = &[
    "$addFields", "$bucket", "$bucketAuto", "$changeStream", "$changeStreamSplitLargeEvent", "$collStats", "$count", "$currentOp", "$densify", "$documents", "$facet", "$fill", "$geoNear", "$graphLookup", "$group", "$indexStats", "$limit", "$listCachedAndActiveUsers",
    "$listCatalog", "$listClusterCatalog", "$listLocalSessions", "$listSampledQueries", "$listSearchIndexes", "$listSessions", "$lookup", "$match", "$merge", "$out", "$planCacheStats", "$project", "$querySettings", "$queryStats", "$redact", "$replaceRoot", "$replaceWith",
    "$sample", "$search", "$searchMeta", "$set", "$setWindowFields", "$shardedDataDistribution", "$skip", "$sort", "$sortByCount", "$unionWith", "$unset", "$unwind", "$vectorSearch",
];
/// All databases of the process are counted together, as its status tells of the process.
static USED: [AtomicU64; STAGES.len()] = [const { AtomicU64::new(0) }; STAGES.len()];
/// Counts a stage that is read.
pub(super) fn note(name: &str) {
    if let Ok(i) = STAGES.binary_search(&name) {
        USED[i].fetch_add(1, Relaxed);
    }
}
pub fn counts() -> impl Iterator<Item = (&'static str, u64)> {
    STAGES.iter().zip(&USED).map(|(s, n)| (*s, n.load(Relaxed)))
}

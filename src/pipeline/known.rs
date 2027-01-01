//! What `$meta` can tell of the documents behind each stage: scores, distances, sort keys. This is the one place that says so for all of
//! them. A stage that isn't here can't be read, so whoever adds one has to decide.
//!
//! Three things make it work, and a stage has to keep to them:
//! - What is known of a document goes with it: a stage that holds documents back keeps it too (`meta::keep`, `meta::give`).
//! - A document that a stage makes has nothing known of it: it is handed on with `meta::unknown`, unless a stage in [`Behind::New`] does so
//!   at the end of its input, where nothing is known anyway.
//! - What has to be worked out where the documents are read is asked for there (`meta::asking`, `told::place`): each pipeline inside a stage
//!   needs that for itself.
use crate::base::err::*;
use crate::language::meta::*;
use crate::pipeline::{parse::ALONE, stage::Stage, stages::union::Union};
use crate::types::bson::*;

/// What becomes of the things known.
#[derive(Clone, Copy, PartialEq)]
enum Behind {
    /// Each document that comes out came in, or was made of one that did.
    Same,
    /// The same, and they come in an order.
    Sorted,
    /// The documents are new. To ask for what only the query knows is no error, but they have none of it.
    New,
}
fn behind(name: &str) -> Option<Behind> {
    Some(match name {
        "$match" | "$project" | "$addFields" | "$set" | "$unset" | "$_hide" | "$replaceRoot" | "$replaceWith" | "$unwind" | "$limit" | "$skip" | "$sample" | "$lookup" | "$graphLookup" | "$unionWith" | "$redact" | "$fill" | "$score" | "$out" | "$merge" => Behind::Same,
        "$_internalInhibitOptimization" | "$_internalSplitPipeline" | "$changeStreamSplitLargeEvent" => Behind::Same,
        "$sort" | "$setWindowFields" | "$densify" | "$geoNear" => Behind::Sorted,
        "$group" | "$count" | "$sortByCount" | "$bucket" | "$bucketAuto" | "$facet" => Behind::New,
        // they come first, where there is nothing yet
        "$rankFusion" | "$scoreFusion" | "$documents" | "$changeStream" | "$collStats" | "$indexStats" | "$planCacheStats" | "$currentOp" | "$listLocalSessions" | "$listSessions" | "$querySettings" | "$queryStats" | "$listClusterCatalog" | "$listCatalog" => Behind::Same,
        "$search" | "$searchMeta" | "$vectorSearch" | "$listSearchIndexes" | "$listCachedAndActiveUsers" | "$listSampledQueries" | "$shardedDataDistribution" => Behind::Same,
        _ => return None,
    })
}
/// Does MongoDB have the other pipeline of a `$unionWith` do this stage too, when it stands behind that? What it asks for is then looked for
/// in both, and refused if only one has it.
fn goes_into_union(name: &str, e: &El) -> bool {
    match name {
        "$match" | "$project" | "$addFields" | "$set" | "$unset" | "$_hide" | "$replaceRoot" | "$replaceWith" | "$score" => true,
        "$fill" => e.t == DOC && get(e.v, b"output").is_some_and(|o| o.items().all(|x| get(x.v, b"method").is_none())),
        _ => false,
    }
}
/// Reads the stages of one pipeline, in order, and sees to what is known between them.
#[derive(Default)]
pub(super) struct Track {
    /// The first of the `$unionWith` whose pipelines would do the stage that is read next.
    unions: Option<usize>,
    /// Do all stages so far belong to those that MongoDB's query engine looks at first? That words the errors of a `$sort` in its own way.
    first: Option<bool>,
}
impl Track {
    /// Reads a stage, which `f` puts behind the others in `v`.
    pub(super) fn read(&mut self, name: &str, e: &El, v: &mut Vec<Stage>, f: impl FnOnce(&mut Vec<Stage>) -> Res<()>) -> Res<()> {
        let into = goes_into_union(name, e);
        if !into && name != "$unionWith" {
            self.unions = None;
            set_joined(!0);
        }
        let was = known();
        let first = self.first.unwrap_or(was & FRESH != 0);
        // only these complain in other words where nothing came before
        match name {
            "$project" => {}
            "$sort" if first => set_known(was | FRESH),
            _ => set_known(was & !FRESH),
        }
        self.first = Some(first && matches!(name, "$match" | "$unwind" | "$sort"));
        let from = v.len();
        // a filter can't ask for any of it
        let ((), asked) = asking(|| if name == "$match" { knowing(0, || f(v)) } else { f(v) })?;
        ask(asked);
        let told = v[from..].iter().fold(0, |b, s| b | s.tells());
        let Some(behind) = behind(name) else { return err(INTERNAL_ERROR, format!("{name} has no rule for what $meta knows behind it")) };
        set_known(told | match behind {
            _ if name == "$unionWith" => was & !UNTOLD,
            _ if was & UNTOLD != 0 => was,
            _ if ALONE.contains(&name) => UNTOLD,
            Behind::Same if name == "$match" => was,
            Behind::Same => was & !FRESH,
            Behind::Sorted => (was | SORT) & !FRESH,
            Behind::New => was & (TEXT | GEO) | SORT,
        });
        if name == "$unionWith" {
            self.unions.get_or_insert(from);
            set_joined(joined() & v.last().and_then(Stage::step::<Union>).map_or(0, |u| u.gives));
        } else if let Some(first) = self.unions {
            let lacks = lacking();
            for s in &mut v[first..from] {
                let Some(u) = s.step_mut::<Union>() else { continue };
                also_asked(u, asked);
                u.lacks = u.lacks.or(lacks);
            }
            set_joined(joined() | told);
        }
        Ok(())
    }
}
/// A stage behind a `$unionWith` asks this of its documents too.
fn also_asked(u: &mut Union, asked: u8) {
    u.asks |= asked & (TEXT | GEO);
    if asked & SCORE != 0 {
        // it may be that of a text there
        u.asks |= TEXT & u.gives;
    }
    for s in u.pipe.iter_mut().rev() {
        match s {
            Stage::Match(_) | Stage::Project(_) | Stage::Root(..) => {}
            s => match s.step_mut::<Union>() {
                Some(u) => also_asked(u, asked),
                None => break,
            },
        }
    }
}

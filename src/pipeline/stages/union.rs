//! $unionWith: the documents of another collection behind those of this one.
use crate::base::err::*;
use crate::language::{meta, slots};
use crate::types::bson::*;
use crate::language::args::{fields};
use crate::pipeline::{parse::{At, In, named, nested}, stage::{Stage, far}};

pub(in crate::pipeline) fn union(e: &El, at: &At) -> Res<Stage> {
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

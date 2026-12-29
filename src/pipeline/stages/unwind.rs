//! $unwind: a document for each item of an array.
use crate::base::err::*;
use crate::types::bson::*;
use crate::language::args::{path};
use crate::pipeline::stage::Stage;

pub(in crate::pipeline) fn unwind(e: &El) -> Res<Stage> {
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

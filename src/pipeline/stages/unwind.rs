//! $unwind: a document for each item of an array.
use crate::base::{err::*, work};
use crate::types::bson::*;
use crate::language::{args::path, query::Path, rewrite::made};
use crate::pipeline::{docs::{cut, under}, stage::Stage};

#[derive(Clone)]
pub struct Unwind {
    pub path: Path,
    /// Where the item's place in the array goes.
    pub index: Option<Path>,
    /// Are documents given that have nothing there?
    pub keep: bool,
}
/// The only fields that later stages read, and room for a document with just those.
pub(in crate::pipeline) struct Few {
    names: Vec<String>,
    small: Vec<u8>,
}
impl Few {
    pub(in crate::pipeline) fn new(names: Vec<String>) -> Few {
        Few { names, small: vec![] }
    }
    fn of(&mut self, doc: &[u8], path: &Path) -> &[u8] {
        let Few { names, small } = self;
        small.clear();
        cut(doc, names, path, small);
        small
    }
}
impl Unwind {
    #[inline(always)]
    pub(in crate::pipeline) fn each(&self, few: Option<&mut Few>, doc: &[u8], buf: &mut Vec<u8>, mut sink: impl FnMut(&[u8]) -> Res<bool>) -> Res<bool> {
        let Unwind { path, index, keep } = self;
        let doc = few.map_or(doc, |f| f.of(doc, path));
        // the document with the item in place of the array, or without the field, or as it was
        let mut give = |x: Option<Option<&El>>, i: Option<i64>| {
            let mut one = |d: &[u8]| {
                work::spend(d.len() / 64)?;
                sink(d)
            };
            buf.clear();
            match x {
                Some(x) => set_path(doc, &path.segs, x, buf),
                None if index.is_none() => return one(doc),
                None => buf.extend_from_slice(doc),
            }
            if let Some(p) = index {
                let mut b = Vec::with_capacity(buf.len() + 16);
                set_path(buf, &p.segs, Some(&i.map_or(V::null(), V::i64).el()), &mut b);
                *buf = b;
                made(buf)?;
            }
            one(buf)
        };
        match under(doc, &path.segs) {
            Some(a) if a.t == ARRAY && !is_empty(a.v) => {
                for (i, x) in iter(a.v).enumerate() {
                    if !give(Some(Some(&x)), Some(i as i64))? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Some(a) if a.t == ARRAY && *keep => give(Some(None), None),
            Some(a) if a.t != ARRAY && !a.is_nullish() || *keep => give(None, None),
            None if *keep => give(None, None),
            _ => Ok(true),
        }
    }
}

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
    Ok(Stage::Unwind(Unwind { path: path(p)?, index, keep }))
}

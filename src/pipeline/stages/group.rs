//! $group: how its argument is read.
use crate::base::err::*;
use crate::language::{acc_parse::accs, expr::{self}, project::{USE, names}};
use crate::types::bson::*;
use crate::pipeline::{groups::Key, stage::Stage};

pub(in crate::pipeline) fn group(e: &El) -> Res<Stage> {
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
pub(in crate::pipeline) fn group_key(e: &El) -> Res<Key> {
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
pub(in crate::pipeline) fn check_key(e: &El, k: Key) -> Res<Key> {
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

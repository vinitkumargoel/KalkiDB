//! $facet: several pipelines on the same documents.
use crate::base::{err::*, work};
use crate::language::{args::shown_field, expr, meta, rewrite::made};
use crate::types::bson::*;
use crate::pipeline::{docs::each_doc, env::Env, parse::{At, In, parse_in, plain_name}, pipe::Pipe, stage::{Sink, Stage}, stages::told};

pub(in crate::pipeline) fn facet(e: &El, at: &At) -> Res<Stage> {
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
        told::place(&mut v, asked & meta::SORT);
        meta::ask(asked & !meta::SORT);
        Ok((key_str(p.key)?.to_string(), v))
    };
    Ok(Stage::Facet(iter(e.v).map(one).collect::<Res<_>>()?))
}
/// Gives the one document with what each pipeline has made.
pub(in crate::pipeline) fn give(names: &[(String, Vec<Stage>)], pipes: Vec<Pipe>, buf: &mut Vec<u8>, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
    buf.clear();
    let d = buf.begin();
    for ((name, _), mut p) in names.iter().zip(pipes) {
        p.finish(env)?;
        let a = buf.begin_el(ARRAY, name.as_bytes());
        each_doc(&p.out.buf, |i, d| buf.raw(DOC, &idx(i), d));
        buf.end(a);
        work::large(buf.len())?;
    }
    buf.end(d);
    made(buf)?;
    sink(buf, env)?;
    Ok(())
}

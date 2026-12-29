//! Stages that nobody writes: they have others know what `$meta` asks for later in the pipeline.
use crate::base::{err::*, work::Mem};
use crate::language::{expr::{Ex, SortSpec}, meta::{self, GEO, INDEX, RECORD, SORT, TEXT}};
use crate::pipeline::{env::Env, stage::{Sink, Stage, Step}};

/// The first of a pipeline's stages when others ask for things that only the query knows.
#[derive(Clone)]
pub struct Asks(pub u8);
impl Step for Asks {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        sink(doc, env)
    }
    fn asks(&self) -> u8 {
        self.0
    }
}
/// Comes last in the pipeline of a `$unionWith`.
#[derive(Clone)]
struct Foreign;
impl Step for Foreign {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        meta::also(meta::foreign, || sink(doc, env))
    }
}
/// Follows a sort when a later stage asks for its key.
#[derive(Clone)]
struct SortKey(SortSpec);
impl Step for SortKey {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let mut key = vec![];
        meta::sort_values(doc, &self.0, &mut key)?;
        meta::also(|o| o.extend_from_slice(&key), || sink(doc, env))
    }
}
/// Puts these stages in place.
pub fn place(v: &mut Vec<Stage>, asked: u8) {
    let near = matches!(v.first(), Some(Stage::GeoNear(_)));
    for s in v.iter_mut() {
        let Stage::Union(_, pipe, far) = s else { continue };
        far.iter_mut().for_each(|f| f.asks = asked & (RECORD | INDEX | GEO | TEXT));
        place(pipe, asked & (RECORD | INDEX));
        if asked & (GEO | TEXT) != 0 {
            pipe.push(Stage::Step(Box::new(Foreign)));
        }
    }
    // the first sort that MongoDB's query engine makes stays, and that of $geoNear is one
    if asked & SORT != 0 && !near {
        let mut i = 0;
        while i < v.len() {
            if let Stage::Sort(s) | Stage::Window { by: Ex::Const(_), sort: s, .. } = &v[i] {
                let key = SortKey(s.clone());
                i += 1;
                while matches!(v.get(i), Some(Stage::Limit(_) | Stage::Skip(_))) {
                    i += 1;
                }
                v.insert(i, Stage::Step(Box::new(key)));
            }
            i += 1;
        }
    }
    if asked & (GEO | SORT) != 0
        && let Some(Stage::GeoNear(g)) = v.first_mut()
    {
        g.tell = true;
    }
    if asked & (RECORD | INDEX | TEXT) != 0 && !v.first().is_some_and(Stage::source) {
        v.insert(0, Stage::Step(Box::new(Asks(asked & (RECORD | INDEX | TEXT)))));
    }
}

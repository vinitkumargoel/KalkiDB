//! $unionWith: the documents of another collection behind those of this one.
use crate::base::{err::*, work::Mem};
use crate::language::{args::fields, expr, meta};
use crate::types::bson::*;
use crate::pipeline::{agg::{Agg, nothing}, elsewhere::Given, env::{Deep, Env}, parse::{At, In, mark, named, nested, rights}, stage::{Need, Sink, Stage, Step, bind, far}, stages::told};

#[derive(Clone)]
pub struct Union {
    pub(in crate::pipeline) from: String,
    pub(in crate::pipeline) pipe: Vec<Stage>,
    pub(in crate::pipeline) far: Option<Box<Given>>,
    /// What is known of all its documents, what is asked of them, and what is asked for though they lack it: see `known.rs`.
    pub(in crate::pipeline) gives: u8,
    pub(in crate::pipeline) asks: u8,
    pub(in crate::pipeline) lacks: Option<&'static str>,
}
impl Step for Union {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn inner(&self) -> Option<&Vec<Stage>> {
        Some(&self.pipe)
    }
    fn inner_mut(&mut self) -> Option<&mut Vec<Stage>> {
        Some(&mut self.pipe)
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        bind(&mut self.pipe, vars);
        self.far.iter_mut().for_each(|f| f.vars.extend(vars.iter().cloned()));
    }
    fn aside(&self) -> bool {
        true
    }
    fn needs(&self, at: &At, out: &mut Vec<Need>) {
        rights(&self.pipe, &At { coll: Some(&self.from), ..*at }, out);
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        sink(doc, env)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        if let Some(what) = self.lacks {
            return meta::missing(what);
        }
        let _deep = Deep::enter()?;
        let e = env.as_mut().unwrap();
        if let Some(f) = &self.far {
            let mut a = f.open(e, &self.from)?;
            return a.run(e, &mut |d, e| sink(d, &mut Some(e.again())));
        }
        let mut a = Agg::open(e, Some(&self.from), self.pipe.clone(), None, &mut nothing)?;
        a.run(e, &mut |d, e| sink(d, &mut Some(e.again())))
    }
}

pub(in crate::pipeline) fn union(e: &El, at: &At) -> Res<Stage> {
    const NAME: &str = "$unionWith";
    // also within a $lookup or a view, where nobody who looks at the command alone finds it
    if expr::in_txn() {
        return err(OPERATION_NOT_SUPPORTED_IN_TRANSACTION, format!("Stage not supported inside of a multi-document transaction: {NAME}"));
    }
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
    let ((mut stages, gives), asked) = pipe.map_or(Ok(((vec![], 0), 0)), |p| meta::asking(|| nested(NAME, &p, from, at, In::Union)))?;
    if let Some(p) = &pipe {
        mark(p, &mut stages)?;
    }
    told::place(&mut stages, asked);
    Ok(Stage::of(Union { from: from.unwrap_or("").into(), pipe: stages, far: far(pipe), gives, asks: 0, lacks: None }))
}

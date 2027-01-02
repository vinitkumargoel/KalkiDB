//! The stages of a pipeline, as they are written: what each reads, writes and needs.
use crate::base::{cluster_part::{self, Part}, err::*, work::Mem};
use crate::language::{acc::AccDef, expr::{self, Ex, SortSpec}, meta, project::Proj, query::M};
use crate::types::bson::*;
use std::any::Any;
use crate::pipeline::{elsewhere::Given, env::Env, groups::Key, memo::Memo, parse::At, stages::lookup::Lookup, stages::unwind::Unwind};

#[derive(Clone)]
pub enum Stage {
    Match(M),
    Project(Proj),
    Group(Key, Vec<AccDef>),
    Sort(SortSpec),
    Limit(i64),
    Skip(i64),
    Count(String),
    Unwind(Unwind),
    /// $replaceRoot, and what messages call the new document: nothing in the newer engine, see `slots`.
    Root(Ex, &'static str),
    Lookup(Box<Lookup>),
    Facet(Vec<(String, Vec<Stage>)>),
    /// A first stage that makes its own documents from what the command knows: name and argument.
    Source(String, Vec<u8>),
    /// Any other. What the optimizer has to know of a certain one it asks for with `step`.
    Step(Box<dyn Step>),
}
/// A stage with a file of its own.
pub trait Step: Any + Send + Sync {
    fn copy(&self) -> Box<dyn Step>;
    /// The pipeline it holds.
    fn inner(&self) -> Option<&Vec<Stage>> {
        None
    }
    fn inner_mut(&mut self) -> Option<&mut Vec<Stage>> {
        None
    }
    /// Gives variables their values.
    fn bind(&mut self, _vars: &[(String, V<'static>)]) {}
    /// Takes a document. False: no more are wanted.
    fn each(&mut self, doc: &[u8], mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool>;
    /// Does it hold the documents it is given, and can write them to disk? See `spool`.
    fn spills(&self) -> bool {
        false
    }
    /// Such a stage: is it time to do that?
    fn full(&self, _mem: &mut Mem) -> bool {
        false
    }
    /// Lets go of what only the batch needed that has just ended.
    fn rest(&self) {}
    /// Gives out what is left at the end of the input.
    fn end(&mut self, _mem: &mut Mem, _sink: &mut Sink, _env: &mut Option<Env>) -> Res<()> {
        Ok(())
    }
    /// Does it make its own documents, instead of reading the collection's?
    fn source(&self) -> bool {
        false
    }
    /// Does it look for documents with an index of its own, as `$search` does?
    fn searches(&self) -> bool {
        false
    }
    /// Looks at what it will need, before anything is read.
    fn open(&mut self, _env: &mut Env) -> Res<()> {
        Ok(())
    }
    /// Does it change the database?
    fn stores(&self) -> bool {
        false
    }
    /// Tells it the collection it runs on.
    fn place(&mut self, _ns: &str) {}
    /// Must no lock be held on the collection being read?
    fn aside(&self) -> bool {
        false
    }
    /// Does it work out expressions, so that one document can take long?
    fn slow(&self) -> bool {
        true
    }
    /// Adds the fields it reads; false when it may need whole documents.
    fn deps(&self, _out: &mut Vec<String>) -> bool {
        false
    }
    /// What `$meta` in later stages wants to know of the documents.
    fn asks(&self) -> u8 {
        0
    }
    /// What `$meta` can tell of its documents that it could not before. What becomes of the rest is in `known.rs`.
    fn tells(&self) -> u8 {
        0
    }
    /// The rights it needs: database, collection and action.
    fn needs(&self, _at: &At, _out: &mut Vec<Need>) {}
    /// The one path it writes, when it gives every document it gets and changes nothing else.
    fn writes(&self) -> Option<&str> {
        None
    }
    /// Does it only leave out documents and fields?
    fn takes_away(&self) -> bool {
        false
    }
}
pub type Need = (String, String, &'static str);
impl Clone for Box<dyn Step> {
    fn clone(&self) -> Self {
        self.copy()
    }
}
/// At a router: the pipeline inside a stage, for the servers that have the collection.
pub fn far(p: Option<El>) -> Option<Box<Given>> {
    if cluster_part::part() != Part::Router || p.as_ref().and_then(|p| p.items().next()).is_some_and(|s| get(s.v, b"$documents").is_some()) {
        return None;
    }
    Some(Box::new(Given { pipe: p.iter().flat_map(|p| p.items()).map(|s| s.v.to_vec()).collect(), vars: vec![], asks: 0 }))
}
impl Stage {
    pub fn of(s: impl Step) -> Stage {
        Stage::Step(Box::new(s))
    }
    /// This stage, if it is one of that kind.
    pub fn step<T: Step>(&self) -> Option<&T> {
        let Stage::Step(s) = self else { return None };
        let s: &dyn Any = &**s;
        s.downcast_ref()
    }
    pub fn step_mut<T: Step>(&mut self) -> Option<&mut T> {
        let Stage::Step(s) = self else { return None };
        let s: &mut dyn Any = &mut **s;
        s.downcast_mut()
    }
    /// The pipelines it holds.
    pub fn inner(&self) -> Vec<&[Stage]> {
        match self {
            Stage::Lookup(l) => vec![&l.pipe],
            Stage::Step(s) => s.inner().into_iter().map(|p| &p[..]).collect(),
            Stage::Facet(f) => f.iter().map(|x| &x.1[..]).collect(),
            _ => vec![],
        }
    }
    pub fn inner_mut(&mut self) -> Vec<&mut Vec<Stage>> {
        match self {
            Stage::Lookup(l) => vec![&mut l.pipe],
            Stage::Step(s) => s.inner_mut().into_iter().collect(),
            Stage::Facet(f) => f.iter_mut().map(|x| &mut x.1).collect(),
            _ => vec![],
        }
    }
    /// Lets go of what only the batch needed that has just ended.
    pub(super) fn rest(&self) {
        match self {
            Stage::Lookup(l) => l.memo.iter().for_each(|m| *m.lock().unwrap() = Memo::default()),
            Stage::Step(s) => s.rest(),
            _ => {}
        }
        self.inner().into_iter().flatten().for_each(Stage::rest);
    }
    /// Does it make its own documents?
    pub fn source(&self) -> bool {
        matches!(self, Stage::Source(..)) || matches!(self, Stage::Step(s) if s.source())
    }
    pub(super) fn searches(&self) -> bool {
        matches!(self, Stage::Step(s) if s.searches())
    }
    /// What `$meta` can tell of its documents that it could not before.
    pub(super) fn tells(&self) -> u8 {
        match self {
            Stage::Match(m) => meta::of_filter(m),
            Stage::Step(s) => s.tells(),
            _ => 0,
        }
    }
    pub(super) fn bind(&mut self, vars: &[(String, V<'static>)]) {
        match self {
            Stage::Match(m) => m.bind(vars),
            Stage::Project(p) => p.bind(vars),
            Stage::Group(k, a) => {
                k.bind(vars);
                a.iter_mut().for_each(|a| a.bind(vars));
            }
            Stage::Root(e, _) => e.bind(vars),
            Stage::Step(s) => s.bind(vars),
            Stage::Lookup(l) => {
                l.lets.iter_mut().map(|x| &mut x.1).chain(&mut l.spare).for_each(|x| x.bind(vars));
                // names the inner stage defines itself hide the outer ones
                let left: Vec<_> = expr::unhidden(vars, l.lets.iter().map(|x| &x.0[..]));
                l.pipe.iter_mut().for_each(|s| s.bind(&left));
                l.far.iter_mut().for_each(|f| f.vars.extend(left.iter().cloned()));
            }
            Stage::Facet(f) => f.iter_mut().for_each(|x| x.1.iter_mut().for_each(|s| s.bind(vars))),
            _ => {}
        }
    }
    /// Is the number of documents all that it asks for?
    pub(super) fn counts(&self) -> bool {
        match self {
            Stage::Count(_) => true,
            Stage::Group(Key::Ex(Ex::Const(_)), acc) => acc.iter().all(|a| a.op == crate::language::acc::Op::Sum && matches!(&a.arg, Ex::Const(v) if v.el().is_int())),
            _ => false,
        }
    }
    /// What such a stage makes of so many documents.
    pub(super) fn count(&self, n: i64) -> Vec<u8> {
        crate::types::bson::doc(|d| match self {
            Stage::Count(f) => d.int(f, n),
            Stage::Group(Key::Ex(Ex::Const(id)), acc) => {
                d.raw(if id.t == MISSING { NULL } else { id.t }, b"_id", &id.b);
                for a in acc {
                    if let Ex::Const(v) = &a.arg {
                        let v = expr::multiply(&V::int(n).el(), &v.el());
                        d.raw(v.t, a.name.as_bytes(), &v.b);
                    }
                }
            }
            _ => {}
        })
    }
    fn needs_db(&self) -> bool {
        match self {
            Stage::Lookup(_) => true,
            Stage::Step(s) => s.aside(),
            Stage::Facet(f) => f.iter().any(|x| x.1.iter().any(Stage::needs_db)),
            _ => false,
        }
    }
    /// Must no lock be held on the collection being read? Either because others are read too, or because one document
    /// can lead to very much work.
    pub(super) fn aside(&self) -> bool {
        self.needs_db() || self.slow() || matches!(self, Stage::Unwind(_) | Stage::Facet(_))
    }
    /// Can its expressions take long for one document?
    fn slow(&self) -> bool {
        self.is_long(0)
    }
    /// The same for a document of this size.
    pub(super) fn is_long(&self, size: usize) -> bool {
        let long = |load| expr::is_long(load, size);
        match self {
            Stage::Match(m) => m.is_long(size),
            Stage::Project(p) => long(p.load()),
            Stage::Root(e, _) => long(e.load()),
            Stage::Group(k, a) => long(a.iter().fold(k.ex().load(), |n, a| n.saturating_add(a.arg.load()))),
            Stage::Step(s) => s.slow(),
            _ => false,
        }
    }
}
pub type Sink<'s> = dyn FnMut(&[u8], &mut Option<Env>) -> Res<bool> + 's;
pub fn bind(stages: &mut [Stage], vars: &[(String, V<'static>)]) {
    stages.iter_mut().for_each(|s| s.bind(vars));
}

//! The stages of a pipeline, as they are written: what each reads, writes and needs.
use crate::base::{err::*, work::Mem};
use crate::language::{acc::AccDef, expr::{self, Ex, SortSpec}, project::Proj, query::{M, Path}};
use crate::types::bson::*;
use crate::pipeline::{env::Env, groups::Key, memo::Memo, parse::At, stages::geonear::GeoNear, stages::lookup::Lookup, stages::window_parse::Win};

#[derive(Clone)]
pub enum Stage {
    Match(M),
    Project(Proj),
    Group(Key, Vec<AccDef>),
    Sort(SortSpec),
    Limit(i64),
    Skip(i64),
    Count(String),
    Unwind {
        path: Path,
        index: Option<Path>,
        keep: bool,
    },
    /// The expression, and what messages call it.
    Root(Ex, &'static str),
    Lookup(Box<Lookup>),
    Facet(Vec<(String, Vec<Stage>)>),
    Window {
        by: Ex,
        sort: SortSpec,
        out: Vec<Win>,
    },
    Sample(usize),
    GeoNear(Box<GeoNear>),
    Union(String, Vec<Stage>, Far),
    /// $changeStreamSplitLargeEvent; how many parts of the first event the client has already.
    Split(u32),
    /// A first stage that makes its own documents from what the command knows: name and argument.
    Source(String, Vec<u8>),
    Step(Box<dyn Step>),
}
/// A stage with a file of its own.
pub trait Step: Send + Sync {
    fn copy(&self) -> Box<dyn Step>;
    /// Gives variables their values.
    fn bind(&mut self, _vars: &[(String, V<'static>)]) {}
    /// Takes a document. False: no more are wanted.
    fn each(&mut self, doc: &[u8], mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool>;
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
    /// Adds the fields it reads; false when it may need whole documents.
    fn deps(&self, _out: &mut Vec<String>) -> bool {
        false
    }
    /// What `$meta` in later stages wants to know of the documents.
    fn asks(&self) -> u8 {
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
/// At a router: a pipeline as it was given, for the shards, the values of variables around it, and what `$meta` asks for behind it.
pub type Far = Option<Box<(Vec<Vec<u8>>, Vec<(String, V<'static>)>, u8)>>;
pub fn far(p: Option<El>) -> Far {
    if !crate::sharding::router::on() || p.as_ref().and_then(|p| p.items().next()).is_some_and(|s| get(s.v, b"$documents").is_some()) {
        return None;
    }
    Some(Box::new((p.iter().flat_map(|p| p.items()).map(|s| s.v.to_vec()).collect(), vec![], 0)))
}
impl Stage {
    /// The pipelines it holds.
    pub fn inner(&self) -> Vec<&[Stage]> {
        match self {
            Stage::Lookup(l) => vec![&l.pipe],
            Stage::Union(_, p, _) => vec![p],
            Stage::Facet(f) => f.iter().map(|x| &x.1[..]).collect(),
            _ => vec![],
        }
    }
    pub fn inner_mut(&mut self) -> Vec<&mut Vec<Stage>> {
        match self {
            Stage::Lookup(l) => vec![&mut l.pipe],
            Stage::Union(_, p, _) => vec![p],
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
    pub(super) fn bind(&mut self, vars: &[(String, V<'static>)]) {
        match self {
            Stage::Match(m) => m.bind(vars),
            Stage::Project(p) => p.bind(vars),
            Stage::Group(k, a) => {
                k.bind(vars);
                a.iter_mut().for_each(|a| a.bind(vars));
            }
            Stage::GeoNear(g) => g.bind(vars),
            Stage::Root(e, _) => e.bind(vars),
            Stage::Step(s) => s.bind(vars),
            Stage::Lookup(l) => {
                l.lets.iter_mut().for_each(|x| x.1.bind(vars));
                // names the inner stage defines itself hide the outer ones
                let left: Vec<_> = vars.iter().filter(|v| !l.lets.iter().any(|x| x.0 == v.0)).cloned().collect();
                l.pipe.iter_mut().for_each(|s| s.bind(&left));
                l.far.iter_mut().for_each(|f| f.1.extend(left.iter().cloned()));
            }
            Stage::Facet(f) => f.iter_mut().for_each(|x| x.1.iter_mut().for_each(|s| s.bind(vars))),
            Stage::Union(_, p, far) => {
                p.iter_mut().for_each(|s| s.bind(vars));
                far.iter_mut().for_each(|f| f.1.extend(vars.iter().cloned()));
            }
            Stage::Window { by, out, .. } => {
                by.bind(vars);
                out.iter_mut().for_each(|w| w.bind(vars));
            }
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
            Stage::Lookup(_) | Stage::Union(..) => true,
            Stage::Step(s) => s.aside(),
            Stage::Facet(f) => f.iter().any(|x| x.1.iter().any(Stage::needs_db)),
            _ => false,
        }
    }
    /// Must no lock be held on the collection being read? Either because others are read too, or because one document
    /// can lead to very much work.
    pub(super) fn aside(&self) -> bool {
        self.needs_db() || matches!(self, Stage::Unwind { .. } | Stage::Facet(_))
    }
}
pub type Sink<'s> = dyn FnMut(&[u8], &mut Option<Env>) -> Res<bool> + 's;
pub fn bind(stages: &mut [Stage], vars: &[(String, V<'static>)]) {
    stages.iter_mut().for_each(|s| s.bind(vars));
}

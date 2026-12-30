//! Aggregation pipelines. Documents are pushed through the stages one at a time.
use crate::types::show;
use crate::base::chance;
use crate::language::acc::AccDef;
use crate::types::bson::*;
use crate::storage::cols::Reads;
use crate::commands::cmd::Server;
use crate::base::err::*;
use crate::engine::exec::{Cursor, Query, Run, sort_key, values};
use crate::language::expr::{self, Ctx, Ex, SortSpec};
use crate::commands::follow::{Tap, Token};
use crate::engine::gather;
use crate::pipeline::geonear::GeoNear;
use crate::pipeline::groups::Groups;
use crate::pipeline::held::Fast;
use crate::engine::join::{self, Join, State};
use crate::base::crew::{self, Crew, Slice};
use crate::language::meta;
use crate::pipeline::part::{Listed, Part};
use crate::language::project::Proj;
use crate::language::query::{Cmp, M, P, Path, among};
use crate::base::runs::{self, Items, Runs};
use crate::engine::search::absent;
use crate::pipeline::stage::{self, At, parse};
use crate::storage::store::Db;
use crate::pipeline::window::windows;
use crate::pipeline::window_parse::Win;
use crate::base::work::{self, Mem};
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub enum Key {
    Ex(Ex),
    /// A document of one field, which is null when its value is missing. With more fields it is left out.
    Field(Box<[u8]>, Ex),
    Bucket(Ex, Vec<V<'static>>, Option<V<'static>>),
}
impl Key {
    pub fn deps(&self, out: &mut Vec<String>) -> bool {
        match self {
            Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e.deps(out),
        }
    }
    pub fn ex(&self) -> &Ex {
        match self {
            Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
        }
    }
    pub fn ex_mut(&mut self) -> &mut Ex {
        match self {
            Key::Ex(e) | Key::Bucket(e, ..) | Key::Field(_, e) => e,
        }
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.ex_mut().bind(vars);
    }
    #[inline(always)]
    pub fn of<'a>(&'a self, c: &Ctx<'a>) -> Res<V<'a>> {
        let v = match self {
            Key::Ex(e) => e.eval(c)?,
            Key::Field(k, e) => {
                let v = e.eval(c)?;
                let mut o = Vec::with_capacity(v.b.len() + k.len() + 8);
                let d = o.begin();
                o.raw(if v.t == MISSING { NULL } else { v.t }, k, &v.b);
                o.end(d);
                V::own(DOC, o)
            }
            Key::Bucket(e, bounds, default) => {
                let v = e.eval(c)?;
                let k = bounds.partition_point(|b| b.el().cmp(&v.el()).is_le());
                match default {
                    _ if v.t != MISSING && k > 0 && k < bounds.len() => bounds[k - 1].clone(),
                    Some(d) => d.clone(),
                    None => return err(7158303, "$switch could not find a matching branch for an input, and no default was specified."),
                }
            }
        };
        Ok(if v.t == MISSING { V::null() } else { v })
    }
}
#[derive(Clone)]
pub struct Lookup {
    pub from: String,
    pub local: Option<Path>,
    pub foreign: Option<Path>,
    pub lets: Vec<(String, Ex)>,
    pub pipe: Vec<Stage>,
    pub to: Path,
    pub far: Far,
    /// At a router, unless the pipeline may answer the same question in another way. Copies of the stage share it.
    pub memo: Option<Arc<Mutex<Memo>>>,
}
/// What the shards have answered since the batch began, by all that a document has to do with the answer.
#[derive(Default)]
pub struct Memo {
    list: HashMap<Vec<u8>, Vec<u8>>,
    mem: Mem,
    /// The command that asked: a client that asks for more sees what was written before.
    by: u64,
}
/// A memo that would take more starts over.
const MEMO: usize = 1 << 20;
impl Memo {
    pub fn get(&mut self, k: &[u8]) -> Res<Option<Vec<u8>>> {
        if self.by != work::serial() {
            *self = Memo { by: work::serial(), ..Memo::default() };
        }
        let Some(d) = self.list.get(k) else { return Ok(None) };
        work::spend(d.len() / 64)?;
        Ok(Some(d.clone()))
    }
    pub fn keep(&mut self, k: Vec<u8>, docs: &[u8]) {
        let n = k.len() + docs.len() + 100;
        if n > MEMO {
            return;
        }
        if self.mem.held() + n > MEMO {
            self.list.clear();
            let _ = self.mem.set(0);
        }
        if self.mem.add(n).is_ok() {
            self.list.insert(k, docs.to_vec());
        } else {
            *self = Memo::default();
        }
    }
}
/// Stages, operators and values that may be something else each time, with the zero that ends a name.
const FICKLE: [&str; 22] = [
    "$rand\0",
    "randVal\0",
    "$sample\0",
    "$sampleRate\0",
    "$createObjectId\0",
    "$createUUID\0",
    "$function\0",
    "$accumulator\0",
    "$where\0",
    "$out\0",
    "$merge\0",
    "$collStats\0",
    "$indexStats\0",
    "$planCacheStats\0",
    "$currentOp\0",
    "$queryStats\0",
    "$querySettings\0",
    "$listSessions\0",
    "$listLocalSessions\0",
    "$listCatalog\0",
    "$listClusterCatalog\0",
    "$shardedDataDistribution\0",
];
/// May a pipeline give something else when it runs again on the same documents? Views in it are not known here: who reads them
/// tells `work::vary`.
pub fn fickle(p: &[u8]) -> bool {
    FICKLE.iter().any(|w| p.windows(w.len()).any(|x| x == w.as_bytes()))
}
/// At a router: a pipeline as it was given, for the shards, the values of variables around it, and what `$meta` asks for behind it.
pub type Far = Option<Box<(Vec<Vec<u8>>, Vec<(String, V<'static>)>, u8)>>;
pub fn far(p: Option<El>) -> Far {
    if !crate::sharding::router::on() || p.as_ref().and_then(|p| p.items().next()).is_some_and(|s| get(s.v, b"$documents").is_some()) {
        return None;
    }
    Some(Box::new((p.iter().flat_map(|p| p.items()).map(|s| s.v.to_vec()).collect(), vec![], 0)))
}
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

/// A path a stage writes to.
pub fn place(p: &str) -> Res<Path> {
    Ok(Path { segs: expr::path_segs(p)?, s: p.into() })
}
// ---- running ----

enum Work {
    None,
    Left(i64),
    Groups(Groups),
    /// What a $group or $count in another thread has of the documents.
    Part(Box<Part>, Listed),
    /// Sort: `top` to keep, 0 for all, and what was sorted before and is on disk now.
    Sort {
        v: Items,
        n: u64,
        top: usize,
        runs: Option<Runs>,
    },
    Docs(Vec<Vec<u8>>, u64),
    Facet(Vec<Pipe>),
    /// $lookup: what it need not look for again.
    Join(Box<Join>),
    /// $unwind: the only fields later stages read, and room for a document with just those.
    Few(Vec<String>, Vec<u8>),
}
struct Op {
    s: Stage,
    w: Work,
    buf: Vec<u8>,
    mem: Mem,
    /// How to get from here through the next $group or $facet without making documents.
    fast: Option<Box<Fast>>,
}
/// Finished documents.
#[derive(Default)]
struct Out {
    buf: Vec<u8>,
    n: usize,
    mem: Mem,
    /// A $group has to write to disk, which it can't as long as a lock is held.
    full: bool,
    /// Is what `$meta` knows of each document to follow it?
    meta: bool,
}

#[derive(Default)]
struct Pipe {
    ops: Vec<Op>,
    out: Out,
    closed: bool,
    /// The only fields of large documents that the stages read, and room for a document with just those.
    few: Option<(Proj, Vec<u8>)>,
}
/// Smaller documents are copied whole as fast as in part.
const LARGE: usize = 1 << 10;
pub struct Env<'a> {
    pub srv: &'a Server,
    pub db: &'a Db,
    pub run: &'a mut Run,
    pub dbname: &'a str,
    /// For the pipeline that is opened next: what the $lookup it is for has kept.
    join: Option<&'a mut Join>,
}
impl<'a> Env<'a> {
    pub fn new(srv: &'a Server, run: &'a mut Run, dbname: &'a str) -> Env<'a> {
        Env { srv, db: &srv.db, run, dbname, join: None }
    }
    fn again(&mut self) -> Env<'_> {
        Env { srv: self.srv, db: self.db, run: self.run, dbname: self.dbname, join: None }
    }
}
/// Looks at a document that leaves the pipeline.
pub fn fits(doc: &[u8]) -> Res<()> {
    const MOST: usize = MAX_DOC + 16384;
    if doc.len() > MOST { err(BSON_OBJECT_TOO_LARGE, format!("Serializing Document failed :: caused by :: Size {} exceeds maximum {MOST}", doc.len())) } else { Ok(()) }
}
/// Looks at a document a stage made: later stages and clients must be able to handle it.
pub fn made(doc: &[u8]) -> Res<()> {
    work::spend(doc.len() / 64 + 1)?;
    work::room(doc.len())?;
    if runs_deep(doc) {
        return err(OVERFLOW, "cannot convert document to BSON because it exceeds the limit of 200 levels of nesting");
    }
    Ok(())
}

impl Pipe {
    /// What the $lookups in it have kept.
    fn joins(&mut self, f: &mut dyn FnMut(&mut Box<Join>)) {
        for o in &mut self.ops {
            if let Work::Join(j) = &mut o.w {
                f(j);
            }
        }
    }
    fn new(stages: Vec<Stage>) -> Pipe {
        let mut ops: Vec<Op> = vec![];
        let mut it = stages.into_iter();
        let mut fast = Fast::new(it.as_slice());
        while let Some(mut s) = it.next() {
            if let Stage::Match(m) = &mut s {
                m.quick_first();
            }
            let w = match &s {
                Stage::Limit(n) | Stage::Skip(n) => Work::Left(*n),
                Stage::Count(_) => Work::Left(0),
                Stage::Group(..) => Work::Groups(Groups::new()),
                Stage::Sort(_) => Work::Sort { v: Items::default(), n: 0, top: most(it.as_slice()), runs: None },
                Stage::Window { .. } | Stage::Sample(_) => Work::Docs(vec![], 0),
                Stage::Lookup(_) => Work::Join(Box::new(Join::giving(few(it.as_slice())))),
                Stage::Facet(f) => Work::Facet(f.iter().map(|x| Pipe::new(x.1.clone())).collect()),
                Stage::Unwind { .. } => match few(it.as_slice()) {
                    // without the other fields there is less to copy for each item
                    Some(v) => Work::Few(v, vec![]),
                    None => Work::None,
                },
                _ => Work::None,
            };
            let next = if matches!(s, Stage::Project(_)) { None } else { Fast::new(it.as_slice()) };
            let fast = std::mem::replace(&mut fast, next).map(Box::new);
            ops.push(Op { s, w, buf: vec![], mem: Mem::default(), fast });
        }
        Pipe { ops, ..Default::default() }
    }
    /// The command may write to disk: its sorts and groups do that when they hold more than their share.
    fn may_spill(&mut self) {
        for o in &mut self.ops {
            match (&o.s, &mut o.w) {
                // a single group would have to be read back whole
                (Stage::Group(Key::Ex(Ex::Const(_)), _), _) => {}
                (_, Work::Sort { .. } | Work::Groups(_)) => o.mem.share(),
                (_, Work::Facet(p)) => p.iter_mut().for_each(Pipe::may_spill),
                _ => {}
            }
        }
    }
    fn feed(&mut self, doc: &[u8], env: &mut Option<Env>) -> Res<bool> {
        let mut saves = true;
        let doc = match &mut self.few {
            Some((p, small)) if !self.closed && doc.len() >= LARGE => {
                small.clear();
                let new = p.changes(doc, &M::True, small)?;
                saves = new && small.len() < doc.len() / 2;
                if new { small } else { doc }
            }
            _ => doc,
        };
        if !self.closed && !feed(&mut self.ops, doc, &mut self.out, env)? {
            self.closed = true;
        }
        if !saves {
            // the next ones will be much the same, and this was one copy more
            self.few = None;
        }
        Ok(!self.closed)
    }
    fn finish(&mut self, env: &mut Option<Env>) -> Res<()> {
        for i in 0..self.ops.len() {
            let (a, rest) = self.ops.split_at_mut(i + 1);
            // what a $lookup keeps may be of use when the pipeline runs again
            if !matches!(a[i].w, Work::Join(_)) {
                a[i].flush(&mut |d, env| feed(rest, d, &mut self.out, env), env)?;
            }
            a[i].mem.set(0)?;
        }
        self.closed = true;
        Ok(())
    }
}
/// A copy of a document, with what is known of it.
fn held(doc: &[u8]) -> Vec<u8> {
    let mut o = doc.to_vec();
    meta::keep(&mut o);
    o
}
/// How many documents the stages after a $sort want from it; 0 for all.
fn most(rest: &[Stage]) -> usize {
    match rest {
        [Stage::Limit(n), ..] => *n as usize,
        [Stage::Skip(s), Stage::Limit(n), ..] => s.saturating_add(*n) as usize,
        _ => 0,
    }
}
/// Pushes one document into the stages. False: no more are wanted.
fn feed(ops: &mut [Op], doc: &[u8], out: &mut Out, env: &mut Option<Env>) -> Res<bool> {
    if ops.first().is_some_and(|o| o.fast.is_some()) && fed(ops, doc, out, env)? {
        return Ok(true);
    }
    let Some((op, rest)) = ops.split_first_mut() else {
        fits(doc)?;
        out.mem.grow(doc.len() as isize)?;
        out.buf.extend_from_slice(doc);
        if out.meta {
            meta::keep_apart(&mut out.buf);
        }
        out.n += 1;
        return Ok(true);
    };
    let Op { s, w, buf, mem, .. } = op;
    work::spend(1)?;
    match (s, w) {
        (Stage::Match(m), _) => {
            let hit = if m.has_expr() { m.check(doc)? } else { m.matches(doc) };
            if hit { feed(rest, doc, out, env) } else { Ok(true) }
        }
        (Stage::Split(skip), _) => {
            if doc.len() <= MAX_DOC {
                if *skip > 0 {
                    return err(CHANGE_STREAM_FATAL_ERROR, "Attempted to resume from a split event fragment, but the event in the resumed stream was not large enough to be split");
                }
                return feed(rest, doc, out, env);
            }
            for part in crate::commands::follow::split(doc, std::mem::take(skip))? {
                if !feed(rest, &part, out, env)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        (Stage::Project(p), _) => {
            buf.clear();
            let new = p.changes(doc, &M::True, buf)?;
            feed(rest, if new { buf } else { doc }, out, env)
        }
        (Stage::GeoNear(g), _) => {
            buf.clear();
            g.write(doc, buf);
            made(buf)?;
            g.telling(doc, || feed(rest, buf, out, env))
        }
        (Stage::Root(e, what), _) => {
            let v = e.eval(&Ctx::new(doc))?;
            if v.t != DOC {
                return not_root(&v, what, e, doc);
            }
            made(&v.b)?;
            meta::anew(|| feed(rest, &v.b, out, env))
        }
        (Stage::Skip(_), Work::Left(left)) => {
            if *left > 0 {
                *left -= 1;
                return Ok(true);
            }
            feed(rest, doc, out, env)
        }
        (Stage::Limit(_), Work::Left(left)) => {
            if *left == 0 {
                return Ok(false);
            }
            *left -= 1;
            let more = *left > 0;
            Ok(feed(rest, doc, out, env)? && more)
        }
        (Stage::Count(_), Work::Left(k)) => {
            *k += 1;
            Ok(true)
        }
        (Stage::Group(key, accs), Work::Groups(g)) => {
            let c = Ctx::new(doc);
            // a constant puts every document in the first group
            let id = if g.list.is_empty() || !matches!(key, Key::Ex(Ex::Const(_))) { Some(key.of(&c)?) } else { None };
            mem.grow(g.add(id, accs, &c, doc)?)?;
            out.full |= settle(g, mem, env)?;
            Ok(true)
        }
        (Stage::Group(key, accs), Work::Part(p, all)) => {
            let c = Ctx::new(doc);
            let id = if p.begun() && matches!(key, Key::Ex(Ex::Const(_))) { None } else { Some(key.of(&c)?) };
            p.add(id, accs, all, |k| accs[k].arg.eval(&c))?;
            Ok(true)
        }
        (Stage::Count(_), Work::Part(p, _)) => {
            p.count += 1;
            Ok(true)
        }
        (Stage::Sort(spec), Work::Sort { v, n, top, runs }) => {
            let mut k = vec![];
            order_key(doc, spec, &mut k)?;
            *n += 1;
            let had = v.size();
            v.push(&k, *n, doc, meta::keep);
            mem.grow((v.size() - had) as isize)?;
            if *top > 0 && v.len() >= top.saturating_mul(2).saturating_add(64) {
                v.keep(*top);
                mem.set(v.size())?;
            }
            if mem.full(runs::share())
                && let Some(e) = env
            {
                e.run.heavy()?;
                v.spill(runs, &e.db.log)?;
                mem.set(0)?;
            }
            Ok(true)
        }
        (Stage::Unwind { path, index, keep }, w) => {
            let doc = match w {
                Work::Few(names, small) => {
                    small.clear();
                    cut(doc, names, path, small);
                    &small[..]
                }
                _ => doc,
            };
            let v = under(doc, &path.segs);
            // the document with the item in place of the array, or without the field, or as it was
            let mut give = |x: Option<Option<&El>>, i: Option<i64>| {
                let mut one = |d: &[u8]| {
                    work::spend(d.len() / 64)?;
                    feed(rest, d, out, env)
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
            match v {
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
        (Stage::Step(s), _) => s.each(doc, mem, &mut |d, env| feed(rest, d, out, env), env),
        (Stage::Lookup(l), Work::Join(j)) if matches!(rest.first(), Some(Op { s: Stage::Unwind { path, index: None, .. }, .. }) if *path == l.to) => {
            // one after another, for the array would only be taken apart again
            let mut any = false;
            let small = j.cut(|names, o| cut(doc, names, &l.to, o));
            let (whole, doc) = (doc, small.as_deref().unwrap_or(doc));
            let mut one = |d: &[u8], env: &mut Option<Env>| {
                any = true;
                buf.clear();
                set_path(doc, &l.to.segs, Some(&El { t: DOC, key: b"", v: d }), buf);
                made(buf)?;
                feed(rest, buf, out, env)
            };
            let direct = l.direct(j, whole, env.as_mut().unwrap())?;
            let mut question = if direct.is_some() { None } else { l.question(j, whole, env.as_ref().unwrap())? };
            if let Some(all) = direct.as_deref().or_else(|| question.as_ref().and_then(|q| j.answer(q))) {
                work::spend(8)?;
                for d in iter(all) {
                    if !one(d.v, env)? {
                        return Ok(false);
                    }
                }
            } else if l.alone() && j.holds(env.as_ref().unwrap())? {
                let all = j.take();
                for d in iter(all.as_deref().unwrap_or(EMPTY)) {
                    if !one(d.v, env)? {
                        return Ok(false);
                    }
                }
                j.give_back(all);
            } else {
                let (mut a, key) = l.open(j, whole, env.as_mut().unwrap())?;
                let mut told = key.map(|k| (k, vec![]));
                // for a single document nothing more is held than that needs
                let mut all = (question.is_some() || l.alone() && j.again()).then(|| (EMPTY[..4].to_vec(), 0));
                let mut size = 0;
                loop {
                    // what comes after this stage waits for it, but does not lie in it
                    let deep = Deep::enter()?;
                    let Some(d) = j.watch(env.as_mut().unwrap(), |_, e| a.next(e, 100))? else { break };
                    drop(deep);
                    size += d.len() + 8;
                    if question.is_some() && size > ANSWER {
                        (all, question) = (None, None);
                    }
                    if !Join::fits(size) {
                        all = None;
                        j.never_keep();
                    }
                    if let Some((v, n)) = &mut all {
                        v.raw(DOC, &idx(*n), d);
                        *n += 1;
                    }
                    told = told.filter(|(_, v)| v.len() + d.len() <= MEMO);
                    if let Some((_, v)) = &mut told {
                        v.extend_from_slice(d);
                        mem.set(v.len())?;
                    }
                    if !one(d, env)? {
                        return Ok(false);
                    }
                    a.took();
                }
                j.rest(a.joins());
                if let Some((mut v, _)) = all {
                    v.end(0);
                    match question {
                        Some(q) => j.learn(q, &v, env.as_ref().unwrap())?,
                        None => j.keep(v),
                    }
                }
                mem.set(0)?;
                if let Some((k, v)) = told {
                    l.keep(k, &v);
                }
            }
            if any {
                return Ok(true);
            }
            buf.clear();
            set_path(doc, &l.to.segs, Some(&El { t: ARRAY, key: b"", v: EMPTY }), buf);
            feed(rest, buf, out, env)
        }
        (Stage::Lookup(l), Work::Join(j)) => {
            let small = j.cut(|names, o| cut(doc, names, &l.to, o));
            let found = l.find(j, doc, env.as_mut().unwrap())?;
            let doc = small.as_deref().unwrap_or(doc);
            buf.clear();
            set_path(doc, &l.to.segs, Some(&found.el()), buf);
            made(buf)?;
            feed(rest, buf, out, env)
        }
        (Stage::Facet(_), Work::Facet(p)) => {
            let mut more = false;
            for p in p {
                more |= p.feed(doc, env)?;
            }
            Ok(more)
        }
        (Stage::Window { .. }, Work::Docs(v, _)) => {
            mem.grow(doc.len() as isize + 64)?;
            v.push(held(doc));
            Ok(true)
        }
        (Stage::Sample(k), Work::Docs(v, seen)) => {
            *seen += 1;
            if v.len() < *k {
                mem.grow(doc.len() as isize + 24)?;
                v.push(held(doc));
            } else {
                let i = chance::random_u64() % *seen;
                if let Some(x) = v.get_mut(i as usize) {
                    mem.grow(doc.len() as isize - x.len() as isize)?;
                    *x = held(doc);
                }
            }
            Ok(true)
        }
        _ => feed(rest, doc, out, env),
    }
}
/// Lets a $group write to disk if its groups have become too large. True: it has to, but a lock is held.
#[inline(always)]
fn settle(g: &mut Groups, mem: &mut Mem, env: &mut Option<Env>) -> Res<bool> {
    if !g.full(mem) {
        return Ok(false);
    }
    let Some(e) = env else { return Ok(true) };
    g.spill(mem, e)?;
    Ok(false)
}
/// Takes a document through the projections and the $group or $facet that come first. False: that has to be done one by one.
fn fed(ops: &mut [Op], doc: &[u8], out: &mut Out, env: &mut Option<Env>) -> Res<bool> {
    let Some(f) = ops[0].fast.take() else { return Ok(false) };
    work::spend(1)?;
    let full = std::cell::Cell::new(false);
    let done = match ops.iter_mut().find(|o| !matches!(o.s, Stage::Project(_))) {
        Some(Op { w: Work::Part(p, all), .. }) => {
            let p = std::cell::RefCell::new(p);
            let first = |p: &Part| p.begun() && matches!(f.groups[0].0, Key::Ex(Ex::Const(_)));
            let mut one = |_: usize, id: V, c: &Ctx| {
                let (mut p, accs) = (p.borrow_mut(), &f.groups[0].1);
                let id = if first(&p) { None } else { Some(id) };
                p.add(id, accs, all, |k| accs[k].arg.eval(c))
            };
            f.each(doc, &mut one, &mut |_, value| {
                let mut p = p.borrow_mut();
                let id = if first(&p) { None } else { Some(value(0)).map(|v| if v.t == MISSING { V::null() } else { v }) };
                p.add(id, &f.groups[0].1, all, |k| Ok(value(k + 1)))
            })
        }
        Some(to) => {
            let to = std::cell::RefCell::new(to);
            // a constant puts every document in the first group
            let first = |g: &Groups, key: &Key| !g.list.is_empty() && matches!(key, Key::Ex(Ex::Const(_)));
            let give = |i: usize, f: &mut dyn FnMut(&mut Groups, &Key, &[AccDef]) -> Res<isize>, groups: &[(Key, Vec<AccDef>)]| {
                let mut to = to.borrow_mut();
                let to = if let Work::Facet(p) = &mut to.w { &mut p[i].ops[0] } else { &mut **to };
                let Op { w: Work::Groups(g), mem, .. } = to else { return Ok(()) };
                mem.grow(f(g, &groups[i].0, &groups[i].1)?)?;
                full.set(full.get() | g.full(mem));
                Ok(())
            };
            let mut one = |i: usize, id: V, c: &Ctx| {
                let mut id = Some(id);
                give(i, &mut |g, key, accs| g.add(if first(g, key) { None } else { id.take() }, accs, c, EMPTY), &f.groups)
            };
            f.each(doc, &mut one, &mut |i, value| {
                give(
                    i,
                    &mut |g, key, accs| {
                        let id = if first(g, key) { None } else { Some(value(0)).map(|v| if v.t == MISSING { V::null() } else { v }) };
                        g.add_values(id, accs, |n| value(n + 1))
                    },
                    &f.groups,
                )
            })
        }
        None => Ok(false),
    };
    ops[0].fast = Some(f);
    if full.get() {
        for o in ops.iter_mut() {
            match o {
                Op { w: Work::Groups(g), mem, .. } => out.full |= settle(g, mem, env)?,
                // no lock is held while there is a $facet
                Op { w: Work::Facet(p), .. } => {
                    for Op { w, mem, .. } in p.iter_mut().filter_map(|p| p.ops.first_mut()) {
                        if let Work::Groups(g) = w {
                            settle(g, mem, env)?;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    done
}
pub type Sink<'s> = dyn FnMut(&[u8], &mut Option<Env>) -> Res<bool> + 's;
impl Op {
    /// At the end of the input: gives out what a stage was holding.
    fn flush(&mut self, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let buf = &mut self.buf;
        match (&mut self.s, std::mem::replace(&mut self.w, Work::None)) {
            (Stage::Step(s), _) => s.end(&mut self.mem, sink, env)?,
            (Stage::Count(f), Work::Left(n)) if n > 0 => {
                buf.clear();
                let d = buf.begin();
                buf.int(f, n);
                buf.end(d);
                sink(buf, env)?;
            }
            (Stage::Group(_, accs), Work::Groups(g)) => {
                g.give(accs, &mut self.mem, env, &mut |list, env| {
                    for mut g in list {
                        buf.clear();
                        let d = buf.begin();
                        buf.raw(g.id.t, b"_id", &g.id.b);
                        for (a, s) in accs.iter().zip(&mut g.st) {
                            let v = a.finish(s)?;
                            buf.raw(v.t, a.name.as_bytes(), &v.b);
                            work::room(buf.len())?;
                        }
                        buf.end(d);
                        made(buf)?;
                        if !sink(buf, env)? {
                            return Ok(false);
                        }
                    }
                    Ok(true)
                })?;
            }
            (Stage::Sort(_), Work::Sort { mut v, top, mut runs, .. }) => {
                if let Some(e) = env {
                    e.run.sorts += 1;
                    if runs.is_some() {
                        v.spill(&mut runs, &e.db.log)?;
                        e.run.spills += runs.as_ref().map_or(0, Runs::count);
                    }
                }
                if let Some(r) = runs {
                    drop(v);
                    self.mem.set(0)?;
                    let mut given = 0;
                    return r.merge(&mut |_, doc| {
                        given += 1;
                        Ok(meta::give(doc, |d| sink(d, env))? && given != top)
                    });
                }
                self.mem.settle();
                v.sort();
                for x in v.docs().take(if top > 0 { top } else { usize::MAX }) {
                    if !meta::give(x, |d| sink(d, env))? {
                        break;
                    }
                }
            }
            (Stage::Facet(names), Work::Facet(mut p)) => {
                buf.clear();
                let d = buf.begin();
                for ((name, _), p) in names.iter().zip(&mut p) {
                    p.finish(env)?;
                    let a = buf.begin_el(ARRAY, name.as_bytes());
                    each_doc(&p.out.buf, |i, d| buf.raw(DOC, &idx(i), d));
                    buf.end(a);
                    p.out = Out::default();
                    work::room(buf.len())?;
                }
                buf.end(d);
                made(buf)?;
                sink(buf, env)?;
            }
            (Stage::Window { by, sort, out }, Work::Docs(docs, _)) => windows(docs, by, sort, out, sink, env)?,
            (Stage::Sample(_), Work::Docs(mut v, _)) => {
                for i in (1..v.len()).rev() {
                    v.swap(i, (chance::random_u64() % (i as u64 + 1)) as usize);
                }
                for x in v {
                    if !meta::give(&x, |d| sink(d, env))? {
                        break;
                    }
                }
            }
            (Stage::Union(from, pipe, far), _) => {
                let _deep = Deep::enter()?;
                let e = env.as_mut().unwrap();
                let mut a = match far {
                    Some(f) => {
                        let mut a = crate::sharding::router::other(e.dbname, from, f.0.clone(), &f.1, f.2)?;
                        return a.run(e, &mut |d, e| {
                            let mut e = Some(e.again());
                            if f.2 & (meta::GEO | meta::TEXT) != 0 { meta::also(meta::foreign, || sink(d, &mut e)) } else { sink(d, &mut e) }
                        });
                    }
                    None => Agg::open(e, Some(from), pipe.clone(), None, &mut nothing)?,
                };
                a.run(e, &mut |d, e| sink(d, &mut Some(e.again())))?;
            }
            _ => {}
        }
        Ok(())
    }
}
/// The value at a path, which arrays end.
pub fn under<'a>(doc: &'a [u8], segs: &[Box<[u8]>]) -> Option<El<'a>> {
    let (last, first) = segs.split_last()?;
    let d = first.iter().try_fold(doc, |d, s| get(d, s).filter(|e| e.t == DOC).map(|e| e.v))?;
    get(d, last)
}
/// A value as messages of running stages show it.
pub fn shown(e: &El) -> String {
    let list = |names: bool| {
        let one = |x: El| if names { format!("{}: {}", String::from_utf8_lossy(x.key), shown(&x)) } else { shown(&x) };
        iter(e.v).take(100).map(one).collect::<Vec<_>>().join(", ")
    };
    match e.t {
        MISSING => "MISSING".into(),
        CODEWS => {
            let (code, scope) = code_of(e);
            format!("CodeWScope(\"{}\", {})", String::from_utf8_lossy(code), shown(&scope))
        }
        DOC => format!("{{{}}}", list(true)),
        ARRAY => format!("[{}]", list(false)),
        DATE => crate::types::date_format::iso(e.millis(), "Z").unwrap_or_default(),
        _ => show::json(e),
    }
}
/// Shows the fields that the expression reads of the document.
fn not_root(v: &V, what: &str, e: &Ex, doc: &[u8]) -> Res<bool> {
    let mut reads = vec![];
    if !e.deps(&mut reads) {
        return root(v, what, doc).map(|_| true);
    }
    let mut o = vec![];
    let d = o.begin();
    iter(doc).filter(|x| reads.iter().any(|r| r.split('.').next().is_some_and(|r| r.as_bytes() == x.key))).for_each(|x| o.el(&x));
    o.end(d);
    root(v, what, &o).map(|_| true)
}
/// Checks what is to take a document's place.
fn root(v: &V, what: &str, doc: &[u8]) -> Res<()> {
    if v.t == DOC {
        return made(&v.b);
    }
    let from = shown(&El { t: DOC, key: b"", v: doc });
    err(40228, format!("{what} must evaluate to an object, but resulting value was: {}. Type of resulting value: '{}'. Input document: {from}", shown(&v.el()), type_name(v.t)))
}
/// The documents that follow one another.
pub fn docs(mut d: &[u8]) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || {
        let n = if d.is_empty() { return None } else { rd32(d) as usize };
        let (one, rest) = d.split_at(n);
        d = rest;
        Some(one)
    })
}
pub fn each_doc(mut d: &[u8], mut f: impl FnMut(usize, &[u8])) {
    let mut i = 0;
    while !d.is_empty() {
        let n = rd32(d) as usize;
        f(i, &d[..n]);
        d = &d[n..];
        i += 1;
    }
}
/// Copies doc into o with the field at a path set, or taken out.
pub fn set_path(doc: &[u8], segs: &[Box<[u8]>], v: Option<&El>, o: &mut Vec<u8>) {
    let d = o.begin();
    let mut done = false;
    for e in iter(doc) {
        if *e.key != *segs[0] {
            o.el(&e);
            continue;
        }
        done = true;
        if segs.len() == 1 {
            if let Some(v) = v {
                o.raw(v.t, e.key, v.v);
            }
        } else {
            o.raw(DOC, e.key, &[]);
            set_path(if e.t == DOC { e.v } else { EMPTY }, &segs[1..], v, o);
        }
    }
    if !done && let Some(v) = v {
        if segs.len() == 1 {
            o.raw(v.t, &segs[0], v.v);
        } else {
            o.raw(DOC, &segs[0], &[]);
            set_path(EMPTY, &segs[1..], Some(v), o);
        }
    }
    o.end(d);
}

/// How many pipelines may wait for one another.
pub const NESTED: usize = 20;
pub fn too_deep<T>() -> Res<T> {
    err(MAX_SUB_PIPELINE_DEPTH_EXCEEDED, format!("Maximum number of nested sub-pipelines exceeded. Limit is {NESTED}"))
}
/// Counts the pipelines that wait for one another on this thread: views may hold more of them than their text shows.
pub struct Deep;
thread_local! {
    static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
impl Deep {
    pub fn enter() -> Res<Deep> {
        if DEPTH.get() >= NESTED {
            return too_deep();
        }
        DEPTH.set(DEPTH.get() + 1);
        Ok(Deep)
    }
}
impl Drop for Deep {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get() - 1);
    }
}
/// Bytes up to which what a $lookup finds for one value is kept for others that ask for it.
const ANSWER: usize = 64 << 10;
/// The values of the localField that a $lookup looks for. Nothing there finds what has nothing or null.
fn local_values(doc: &[u8], local: &Path) -> Vec<V<'static>> {
    let mut v = vec![];
    values(&El { t: DOC, key: b"", v: doc }, &local.segs, &mut |x| match x.t {
        MISSING | UNDEF => {}
        _ => v.push(V::new(x.t, x.v)),
    });
    if v.is_empty() {
        v.push(V::null());
    }
    v
}
impl Lookup {
    /// Does it find the same for every document?
    fn alone(&self) -> bool {
        self.far.is_none() && self.lets.is_empty() && self.local.is_none()
    }
    /// Has it no more to do than to look for a value of the document in a field of the others?
    fn plain(&self) -> bool {
        self.far.is_none() && self.lets.is_empty() && self.pipe.is_empty()
    }
    /// What it finds by _id.
    fn direct(&self, j: &mut Join, doc: &[u8], env: &mut Env) -> Res<Option<Vec<u8>>> {
        match (&self.local, &self.foreign) {
            (Some(l), Some(f)) if f.s == "_id" && self.plain() => j.direct(&self.from, doc, l, env, |ns| crate::sharding::shard::all_here(ns).is_ok()),
            _ => Ok(None),
        }
    }
    /// What to keep the answer for this document under, if other documents may ask for the same.
    fn question(&self, j: &mut Join, doc: &[u8], env: &Env) -> Res<Option<Vec<u8>>> {
        match &self.local {
            Some(l) if self.plain() && self.foreign.is_some() => j.question(&self.from, doc, l, env),
            _ => Ok(None),
        }
    }
    /// The pipeline that finds the documents for this one, and under which key to keep them once all are there.
    fn open(&self, j: &mut Join, doc: &[u8], env: &mut Env) -> Res<(Agg, Option<Vec<u8>>)> {
        work::spend(200)?;
        if let Some(f) = &self.far {
            return self.open_far(f, doc, env);
        }
        let mut pipe = self.pipe.clone();
        if !self.lets.is_empty() {
            let vars = self.lets.iter().map(|(n, e)| Ok((n.clone(), e.run(doc)?))).collect::<Res<Vec<_>>>()?;
            pipe.iter_mut().for_each(|s| s.bind(&vars));
        }
        if let (Some(l), Some(f)) = (&self.local, &self.foreign) {
            let mut v = local_values(doc, l);
            let p = if v.len() == 1 && v[0].t != REGEX { P::Cmp(Cmp::Eq, v.pop().unwrap()) } else { among(v, vec![]) };
            // documents of the pipeline's own are there only after its first stage
            let at = pipe.first().is_some_and(Stage::source) as usize;
            pipe.insert(at, Stage::Match(M::Path(f.clone(), p)));
        }
        let mut a = j.watch(env, |j, e| Agg::open(&mut Env { join: Some(j), ..e.again() }, Some(&self.from), pipe, None, &mut nothing))?;
        let mut known = j.wake();
        a.pipe.joins(&mut |j| known.next().into_iter().for_each(|k| *j = k));
        Ok((a, None))
    }
    /// The same at a router, which has the shards look.
    fn open_far(&self, f: &(Vec<Vec<u8>>, Vec<(String, V<'static>)>, u8), doc: &[u8], env: &mut Env) -> Res<(Agg, Option<Vec<u8>>)> {
        let mut vars = f.1.clone();
        for (n, e) in &self.lets {
            vars.push((n.clone(), e.run(doc)?));
        }
        let v = self.local.as_ref().map_or_else(Vec::new, |l| local_values(doc, l));
        let mut key = None;
        if let Some(m) = self.memo.as_ref().filter(|_| !work::varied()) {
            let k = crate::types::bson::doc(|o| {
                vars.iter().for_each(|(n, x)| o.raw(x.t, n.as_bytes(), &x.b));
                v.iter().for_each(|x| o.raw(x.t, b"", &x.b));
            });
            if let Some(d) = m.lock().unwrap().get(&k)? {
                return Ok((Agg::over(d, vec![]), None));
            }
            key = Some(k);
        }
        let mut pipe = f.0.clone();
        if let Some(f) = self.foreign.as_ref().filter(|_| !v.is_empty()) {
            let eq = |x: &V| crate::types::bson::doc(|o| o.doc(&f.s, &crate::types::bson::doc(|o| o.raw(x.t, b"$eq", &x.b))));
            let m = match &v[..] {
                [x] => eq(x),
                // a regular expression among them stands for itself
                v if v.iter().any(|x| x.t == REGEX) => crate::types::bson::doc(|o| o.raw(ARRAY, b"$or", &V::array(v.iter().map(|x| V::own(DOC, eq(x)))).b)),
                v => crate::types::bson::doc(|o| o.doc(&f.s, &crate::types::bson::doc(|o| o.raw(ARRAY, b"$in", &V::array(v.iter().map(|x| V::new(x.t, &x.b))).b)))),
            };
            pipe.insert(0, crate::types::bson::doc(|o| o.doc("$match", &m)));
        }
        Ok((crate::sharding::router::other(env.dbname, &self.from, pipe, &vars, 0)?, key))
    }
    fn keep(&self, key: Vec<u8>, docs: &[u8]) {
        if let Some(m) = self.memo.as_ref().filter(|_| !work::varied()) {
            m.lock().unwrap().keep(key, docs);
        }
    }
    fn find<'j>(&self, j: &'j mut Join, doc: &[u8], env: &mut Env) -> Res<V<'j>> {
        let _deep = Deep::enter()?;
        if self.alone() && j.holds(env)? {
            return Ok(V { t: ARRAY, b: Bytes::Borrowed(j.kept()) });
        }
        if let Some(a) = self.direct(j, doc, env)? {
            return Ok(V::own(ARRAY, a));
        }
        let question = self.question(j, doc, env)?;
        // (asked twice, for the borrow checker does not see that the first answer is not kept)
        if let Some(q) = question.as_ref().filter(|q| j.answer(q).is_some()) {
            work::spend(8)?;
            return Ok(V { t: ARRAY, b: Bytes::Borrowed(j.answer(q).unwrap_or(EMPTY)) });
        }
        let (mut a, key) = self.open(j, doc, env)?;
        let mut o = vec![];
        j.watch(env, |_, e| a.all(e, &mut o))?;
        j.rest(a.joins());
        if let Some(k) = key {
            self.keep(k, &o);
        }
        let mut arr = Vec::with_capacity(o.len() + 16);
        let d = arr.begin();
        each_doc(&o, |i, x| arr.raw(DOC, &idx(i), x));
        arr.end(d);
        work::room(arr.len())?;
        if let Some(q) = question.filter(|_| arr.len() <= ANSWER) {
            j.learn(q, &arr, env)?;
        }
        if self.alone() && j.may_keep() && Join::fits(arr.capacity()) {
            return Ok(V { t: ARRAY, b: j.keep_or_give(arr) });
        }
        Ok(V::own(ARRAY, arr))
    }
}
/// Pipelines inside others have no stages that need the command.
fn nothing(_: &str, _: &El) -> Res<Vec<u8>> {
    Ok(vec![])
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
    fn rest(&self) {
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
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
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
    fn counts(&self) -> bool {
        match self {
            Stage::Count(_) => true,
            Stage::Group(Key::Ex(Ex::Const(_)), acc) => acc.iter().all(|a| a.op == crate::language::acc::Op::Sum && matches!(&a.arg, Ex::Const(v) if v.el().is_int())),
            _ => false,
        }
    }
    /// What such a stage makes of so many documents.
    fn count(&self, n: i64) -> Vec<u8> {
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
    fn aside(&self) -> bool {
        self.needs_db() || matches!(self, Stage::Unwind { .. } | Stage::Facet(_))
    }
}
/// Does a $sort take the documents straight from the collection? It may write what it has to disk, with no lock held.
fn sorts(stages: &[Stage]) -> bool {
    // stages that take everything before they give anything give it when no lock is held any more
    let takes = |s: &Stage| matches!(s, Stage::Sort(_) | Stage::Group(..) | Stage::Count(_) | Stage::Window { .. } | Stage::Sample(_));
    stages.iter().position(takes).is_some_and(|i| matches!(stages[i], Stage::Sort(_)) && !(1..10_000).contains(&most(&stages[i + 1..])))
}
/// The key a document has among others in a sort.
pub fn order_key(doc: &[u8], by: &[(Path, bool)], k: &mut Vec<u8>) -> Res<()> {
    match by {
        // an _id that is an array counts as a whole
        [(p, down)] if p.s == "_id" => encode_dir(&get(doc, b"_id").unwrap_or(El { t: NULL, key: b"", v: b"" }), *down, k),
        _ => sort_key(doc, by, k)?,
    }
    Ok(())
}
/// The names that documents have to keep for these stages, if not all.
fn few(v: &[Stage]) -> Option<Vec<String>> {
    let v = deps(v, true).or_else(|| crate::pipeline::optimize::wanted_past_joins(v))?;
    Some(v.iter().map(|p| p.split('.').next().unwrap_or("").to_string()).collect())
}
/// Just these fields of a document, and what `path` is in.
fn cut(doc: &[u8], names: &[String], path: &Path, o: &mut Vec<u8>) {
    let a = o.begin();
    iter(doc).filter(|e| names.iter().any(|n| n.as_bytes() == e.key) || path.s.as_bytes().starts_with(e.key)).for_each(|e| o.raw(e.t, e.key, e.v));
    o.end(a);
}
/// Fields the pipeline reads from the documents it is given; None when it may need them whole. With `unwind` it looks past
/// that stage too, which an index can't stand in for.
fn deps(v: &[Stage], unwind: bool) -> Option<Vec<String>> {
    let mut o = vec![];
    for s in v {
        match s {
            Stage::Limit(_) | Stage::Skip(_) => {}
            Stage::Count(_) => return Some(o),
            Stage::Match(m) => {
                if !crate::engine::plan::filter_fields(m, &mut o) {
                    return None;
                }
            }
            Stage::Sort(s) => o.extend(s.iter().map(|x| x.0.s.clone())),
            Stage::Unwind { path, .. } if unwind => o.push(path.s.clone()),
            Stage::Project(p) => return p.deps(&mut o).then_some(o),
            Stage::Group(k, a) => {
                let ok = k.deps(&mut o);
                return (ok && a.iter().all(|a| a.deps(&mut o))).then_some(o);
            }
            Stage::Step(s) => return s.deps(&mut o).then_some(o),
            _ => return None,
        }
    }
    None
}

/// Does some index have all of these fields?
fn held_by_index(c: &crate::storage::store::Coll, fields: Option<Vec<String>>) -> Res<bool> {
    let Some(f) = fields else { return Ok(false) };
    Ok(c.look()?.idx.iter().any(|i| f.iter().all(|f| i.def.key.iter().any(|(p, _)| p.s == *f))))
}
/// For a $group by a field that only looks at the first document of each group, or at the first and the last: that field, and
/// whether the last one counts. What it reads of the others must not be an error, for they may be passed over.
fn ends_only(key: &Key, accs: &[AccDef]) -> Option<(String, bool)> {
    use crate::language::acc::Op::{First, Last};
    let (Key::Ex(Ex::Path(None, p)) | Key::Field(_, Ex::Path(None, p))) = key else { return None };
    if p.is_empty() || !accs.iter().all(|a| a.op == First || a.op == Last && (a.arg.safe() || matches!(&a.arg, Ex::Path(None, p) if p.is_empty()))) {
        return None;
    }
    let path = p.iter().map(|s| std::str::from_utf8(s).ok()).collect::<Option<Vec<_>>>()?.join(".");
    Some((path, accs.iter().any(|a| a.op == Last)))
}
/// Is the result the same whatever the order of the documents is?
fn any_order(v: &[Stage]) -> bool {
    for s in v {
        match s {
            Stage::Match(_) | Stage::Project(_) | Stage::Unwind { index: None, .. } => {}
            Stage::Count(_) => return true,
            Stage::Group(_, a) => return a.iter().all(|a| matches!(a.op, crate::language::acc::Op::Sum | crate::language::acc::Op::Avg | crate::language::acc::Op::Min | crate::language::acc::Op::Max)),
            _ => return false,
        }
    }
    false
}

/// A pipeline being run.
pub struct Agg {
    pub cursor: Option<Cursor>,
    /// Where the documents come from when that is the log.
    tap: Option<Tap>,
    /// The log had no more to give for now.
    pub dry: bool,
    /// The point in the change stream that the client has reached.
    token: Option<Token>,
    /// That of the event which `next` showed and nobody took yet.
    next: Option<Token>,
    input: Vec<u8>, // documents from a source stage
    pipe: Pipe,
    aside: bool,
    pub covered: bool,
    /// How many documents the collection has, when that was all it had to know.
    pub counted: Option<i64>,
    /// Its $sort and $limit went before the projections in front of them.
    pub moved: bool,
    pos: usize,
    given: usize,
    done: bool,
    /// Its answer names the cursor before the documents, as MongoDB's does when a shard gave it.
    pub lead: bool,
    /// What is known of each document stays with it.
    pub tells: bool,
}
type Source<'s> = dyn FnMut(&str, &El) -> Res<Vec<u8>> + 's;

/// Places of a collection that one thread looks at before it takes others. Tests cut everything finely, to have something to share.
const SLICE: usize = if cfg!(feature = "tiny-segments") { 2 } else { 2048 };
/// Fewer are read faster by one thread than others are started.
const SHARED: usize = if cfg!(feature = "tiny-segments") { 4 } else { 8 * SLICE };
/// Reads a slice of a collection for the $group or $count at the end of a pipeline.
struct Reader<'a> {
    db: &'a Db,
    cu: Cursor,
    pipe: Pipe,
    run: Run,
    /// Is no lock to be held while a document goes through the stages?
    aside: bool,
    spare: &'a Mutex<Vec<Box<Part>>>,
}
impl Reader<'_> {
    fn read(&mut self, n: usize) -> Slice<Box<Part>> {
        loop {
            match self.cu.only(n * SLICE, (n + 1) * SLICE) {
                Ok(true) => {}
                Ok(false) => return Slice::End,
                Err(_) => return Slice::Odd,
            }
            let Some(Op { w: Work::Part(p, all), .. }) = self.pipe.ops.last_mut() else { return Slice::Odd };
            p.clear(Some(all));
            let looked = self.run.docs;
            let r = pour(self.db, &mut self.cu, &mut self.run, &mut self.pipe, self.aside);
            let Some(Op { w: Work::Part(p, _), .. }) = self.pipe.ops.last_mut() else { return Slice::Odd };
            if r.is_err() && p.again() {
                continue;
            }
            p.docs = self.run.docs - looked;
            if r.and_then(|_| p.full()).is_err() {
                return Slice::Odd;
            }
            let next = self.spare.lock().unwrap().pop().unwrap_or_default();
            return Slice::Done(std::mem::replace(p, next));
        }
    }
}
/// Sends all that the cursor finds through stages that need nothing else.
fn pour(db: &Db, cu: &mut Cursor, run: &mut Run, pipe: &mut Pipe, aside: bool) -> Res<()> {
    if !aside {
        return cu.each(db, run, &mut |_, d| pipe.feed(d, &mut None));
    }
    while !cu.done {
        let (mut some, mut n) = (vec![], 0);
        cu.each(db, run, &mut |_, d| {
            some.extend_from_slice(d);
            n += 1;
            Ok(n < 256 && some.len() < 1 << 20)
        })?;
        for d in docs(&some) {
            pipe.feed(d, &mut None)?;
        }
    }
    Ok(())
}
/// Reads a large collection with several threads, if all that is asked of the documents ends in a $group or $count. Others
/// work out what each document has for it, and the stage itself takes that in here, in the order of the collection. What the
/// cursor still has afterwards is for this thread alone, which keeps its place among the busy meanwhile.
fn together(cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env, soon: &mut Soon) -> Res<Option<Crew>> {
    let alone = |s: &Stage| match s {
        Stage::Match(m) => !scripts(m),
        Stage::Project(p) => !p.scripts(),
        Stage::Root(e, _) => !e.scripts(),
        Stage::Unwind { .. } => true,
        _ => false,
    };
    let Some(at) = pipe.ops.iter().position(|o| !alone(&o.s)) else { return Ok(None) };
    let accs = match &pipe.ops[at].s {
        Stage::Count(_) => vec![],
        // the variables of scripts live on from one document to the next, and some accumulators want whole documents
        Stage::Group(k, a) if !k.ex().scripts() && a.iter().all(|a| a.op != crate::language::acc::Op::Js && a.sort.is_empty() && !a.arg.scripts()) => a.clone(),
        _ => return Ok(None),
    };
    let places = cu.places(env.run)?.filter(|n| *n >= SHARED && !scripts(&cu.q.filter));
    let Some(places) = places else { return Ok(None) };
    if cfg!(feature = "tiny-segments") {
        env.run.heavy()?;
    }
    if !env.run.pooled() || work::movable() {
        return Ok(None);
    }
    let mut crew = Crew::new(places / SLICE - 1);
    if crew.helpers() == 0 {
        return Ok(Some(crew));
    }
    let stages: Vec<Stage> = pipe.ops[..=at].iter().map(|o| o.s.clone()).collect();
    let (aside, few) = (stages.iter().any(Stage::aside), pipe.few.clone());
    let (all, spare, stop) = (Listed::new(&accs), Mutex::new(vec![]), Arc::new(AtomicBool::new(false)));
    let (db, cursor) = (env.db, cu.again());
    let (deadline, flags) = (env.run.deadline, env.run.killed.iter().chain(&env.run.gone).cloned().collect::<Vec<_>>());
    // that this command reads the collection is noted once, not by each helper
    cu.aid(env.db, env.run, Reads::All)?;
    let columned = env.run.columned;
    let reader = || {
        let mut pipe = Pipe { few: few.clone(), ..Pipe::new(stages.clone()) };
        pipe.ops[at].w = Work::Part(Box::default(), all.clone());
        Reader { db, cu: cursor.again(), pipe, run: Run { deadline, killed: Some(stop.clone()), columned, ..Run::default() }, aside, spare: &spare }
    };
    let (own, rule, now, cluster) = (crate::base::own::own(), crate::types::collation::current(), expr::now(), expr::cluster_time());
    let helper = || {
        crate::base::own::enter(own);
        crate::types::collation::set(rule);
        expr::set_now(now);
        expr::set_cluster_time(cluster);
        work::begin(false, deadline, flags.iter().chain([&stop]).cloned().collect());
        let mut r = reader();
        Box::new(move |n| r.read(n)) as Box<dyn FnMut(usize) -> Slice<Box<Part>>>
    };
    let mut mine = reader();
    // slices that had to be read here because of what is in them
    let mut odd = 0;
    let mut take = |n: usize, p: Option<Box<Part>>| {
        if soon.rings() && soon.come(cu, pipe, env)? {
            return Ok(false);
        }
        let op = &mut pipe.ops[at];
        match p.filter(|p| p.current(&all)) {
            Some(mut p) => {
                env.run.docs += p.docs;
                match &mut op.w {
                    Work::Groups(g) => {
                        let place = |g: &mut Groups, id: V| g.place(Some(id), &accs);
                        op.mem.grow(p.give(&accs, &all, g, place, |g, i| &mut g.list[i].st)?)?;
                    }
                    Work::Left(k) => *k += p.count,
                    _ => {}
                }
                p.clear(None);
                spare.lock().unwrap().push(p);
            }
            None => {
                odd += 1;
                if cu.only(n * SLICE, (n + 1) * SLICE)? {
                    pour(db, cu, env.run, pipe, aside)?;
                }
                if let Work::Groups(g) = &pipe.ops[at].w {
                    g.list.iter().for_each(|x| all.look(&x.st));
                }
            }
        }
        if let Op { w: Work::Groups(g), mem, .. } = &mut pipe.ops[at] {
            settle(g, mem, &mut Some(env.again()))?;
            if g.spilled() {
                // what is to follow the groups on disk is there document by document
                return Ok(false);
            }
        }
        Ok(odd <= 8 + n / 4)
    };
    let left = crew::run(&mut crew, &stop, &helper, &mut |n| mine.read(n), &mut take)?;
    if soon.came {
        return Ok(Some(crew));
    }
    let more = left.map_or(Ok(false), |n| cu.only(n * SLICE, usize::MAX))?;
    cu.done = !more;
    Ok(Some(crew))
}
/// Which stage is the $group that columns could do: the first, or the second if what comes first only unwinds a list for it.
fn head(ops: &[Op]) -> Option<usize> {
    match ops {
        [Op { w: Work::Groups(_), .. }, ..] => Some(0),
        [Op { s: Stage::Unwind { index: None, keep: false, .. }, .. }, Op { w: Work::Groups(_), .. }, ..] => Some(1),
        _ => None,
    }
}
/// Has the $group that comes first take what it reads from columns, instead of the documents. If that can't be done, or not to
/// the end, nothing has happened.
fn by_columns(cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env) -> Res<()> {
    let Some(at) = head(&pipe.ops) else { return Ok(()) };
    // two of them that only count different pairs are done as one
    if at == 0
        && let [Op { s: Stage::Group(key, accs), w: Work::Groups(first), .. }, Op { s: Stage::Group(k, a), w: Work::Groups(g), mem, .. }, ..] = &mut pipe.ops[..]
        && first.list.is_empty()
        && gather::Pairs::fits(key, accs, (k, a))
    {
        gathered(cu, (key, accs), Some((k, a)), None, g, mem, env)?;
        if cu.done || env.run.wish.is_some() {
            return Ok(());
        }
    }
    let (before, rest) = pipe.ops.split_at_mut(at);
    let Some(Op { s: Stage::Group(key, accs), w: Work::Groups(g), mem, .. }) = rest.first_mut() else { return Ok(()) };
    let list = before.first().and_then(|o| if let Stage::Unwind { path, .. } = &o.s { Some(&path.s[..]) } else { None });
    gathered(cu, (key, accs), None, list, g, mem, env)
}
/// What takes the rows of columns into groups.
struct Taker<'a> {
    key: &'a Key,
    accs: &'a [AccDef],
    /// Another $group that counts the groups of the first.
    then: Option<(&'a Key, &'a [AccDef])>,
    /// The list whose items are to be taken in place of the documents.
    list: Option<&'a str>,
    g: &'a mut Groups,
    mem: &'a mut Mem,
    way: gather::Way,
    pairs: gather::Pairs,
}
impl Taker<'_> {
    fn take(&mut self, s: &crate::storage::cols::Store, feed: &mut dyn FnMut(&mut dyn FnMut(gather::Rows) -> Res<()>) -> Res<()>) -> Res<bool> {
        let (key, accs) = (self.key, self.accs);
        if let Some(then) = self.then {
            return self.pairs.take(s.all(), key, accs, then, self.g, self.mem, feed);
        }
        let Some(list) = self.list else { return gather::group(s.all(), key, accs, self.g, &mut self.way, self.mem, feed) };
        let Some(t) = s.unwound(list) else { return Ok(false) };
        let mut at = Vec::with_capacity(2 * gather::BATCH);
        gather::group(t, key, accs, self.g, &mut self.way, self.mem, &mut |f| {
            feed(&mut |rows| {
                if let gather::Rows::Span(from, n) = rows
                    && let Some((from, n)) = t.span(from, n)
                {
                    return (from..from + n).step_by(gather::BATCH).try_for_each(|i| f(gather::Rows::Span(i, gather::BATCH.min(from + n - i))));
                }
                at.clear();
                let mut one = |row: usize| -> Res<()> {
                    at.extend(t.items(row));
                    if at.len() >= gather::BATCH {
                        at.chunks(gather::BATCH).try_for_each(|l| f(gather::Rows::List(l)))?;
                        at.clear();
                    }
                    Ok(())
                };
                match rows {
                    gather::Rows::Span(from, n) => (from..from + n).try_for_each(&mut one)?,
                    gather::Rows::List(l) => l.iter().try_for_each(|r| one(*r as usize))?,
                }
                f(gather::Rows::List(&at))
            })
        })
    }
}
/// See `by_columns`. With `then`, the groups are those of that $group.
fn gathered(cu: &mut Cursor, (key, accs): (&Key, &[AccDef]), then: Option<(&Key, &[AccDef])>, list: Option<&str>, g: &mut Groups, mem: &mut Mem, env: &mut Env) -> Res<()> {
    let Some(mut names) = gather::fields(key, accs).filter(|_| g.list.is_empty() && env.run.view.is_none() && !crate::storage::cols::parted(&cu.q.filter) && !crate::storage::cols::fickle(&cu.q.filter)) else { return Ok(()) };
    if crate::storage::cols::off() {
        return Ok(());
    }
    if let Some(l) = list {
        // (an index that has the items has none of what they belong together with)
        let Some(all) = names.iter().map(|n| crate::storage::cols::in_list(l, n)).collect::<Option<Vec<_>>>().filter(|_| !cu.fills()) else { return Ok(()) };
        names = all;
    }
    let (docs, keys) = (env.run.docs, env.run.keys);
    // where an index is left aside, documents come in another order: not for $first or $push
    let any_order = accs.iter().all(|a| matches!(a.op, crate::language::acc::Op::Sum | crate::language::acc::Op::Avg | crate::language::acc::Op::Min | crate::language::acc::Op::Max));
    let scan = cu.places(env.run)?.is_some();
    // A field in a document that is missing in it as a whole would need more care, but to add up or compare such fields as they are does
    // not: null and nothing count alike there.
    let dotted = |deps: &dyn Fn(&mut Vec<String>) -> bool| {
        let mut o = vec![];
        !deps(&mut o) || o.iter().any(|n| n.contains('.'))
    };
    let deep = cu.fills() && (dotted(&|o| key.deps(o)) || accs.iter().any(|a| !matches!(a.arg, crate::language::expr::Ex::Path(None, _)) && dotted(&|o| a.deps(o))));
    let whole = scan || any_order && !deep && cu.broad(env.run, &names)?;
    let (Key::Ex(by) | Key::Bucket(by, ..) | Key::Field(_, by)) = &*key;
    let kind = std::mem::discriminant(&*key);
    let args: Vec<_> = accs.iter().map(|a| (a.op, &a.arg)).collect();
    let query = |cu: &Cursor| hash_secret(0, format!("{kind:?}{by:?}{args:?}{:?}{whole}{list:?}{}", cu.q.filter, then.is_some()).as_bytes());
    if cu.c.look()?.cols.vain.has(|| query(cu)) {
        return Ok(());
    }
    if whole {
        let values = names.len();
        crate::storage::cols::fields(&cu.q.filter, &mut names);
        // An index reads fewer documents. But to take what is asked for out of its keys, one by one, takes about as long as to scan
        // so many documents for each: a few of these reports pay for the columns.
        const KEY: usize = 8;
        let each = if scan || cu.records(&*cu.c.look()?, env.run, &mut Some((0, vec![])), 0, &mut vec![]) { 1 } else { KEY };
        let reads = if scan { Reads::All } else { cu.tally(env.run)?.map_or(Reads::All, |n| Reads::Some(n as usize * each)) };
        env.run.keys = keys;
        if !crate::storage::cols::prepare(&cu.c, env.db, &names, values, reads, env.run)? {
            if let Some(w) = &mut env.run.wish {
                w.sure = then.is_some() || gather::easy(key, accs);
            }
            return Ok(());
        }
    }
    let mut t = Taker { key, accs, then, list, g, mem, way: gather::Way::new(cu.fills()), pairs: gather::Pairs::default() };
    let done = if whole { grouped_by_scan(cu, &names, &mut t, env) } else { grouped_by_index(cu, &names, &mut t, env) };
    let Taker { g, mem, mut way, pairs, .. } = t;
    let rows = way.rows + pairs.rows;
    match done {
        Ok(true) => {
            cu.done = true;
            match then {
                Some((_, accs)) => mem.grow(pairs.end(accs, g))?,
                None => {
                    let grew = way.end(accs, g);
                    mem.grow(grew - way.held as isize)?;
                }
            }
        }
        Err(e) if matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED) => return Err(e),
        // the usual way finds the error that comes first, if it was one
        _ => {
            (*g, env.run.docs, env.run.keys) = (Groups::new(), docs, keys);
            mem.set(0)?;
            if rows > 0 {
                cu.c.look()?.cols.vain.add(query(cu));
            }
        }
    }
    Ok(())
}
/// A $group that reads the documents while its columns are still being made.
struct Soon {
    wish: Option<crate::storage::cols::Wish>,
    /// Documents and keys that were read before it, and how many documents there are, or keys where it goes by an index.
    read: (u64, u64, u64),
    /// Begins again from the start, with the same plan. Only for one that goes by an index.
    start: Option<Cursor>,
    /// It has been done with the columns.
    came: bool,
}
impl Soon {
    /// Call when by_columns() could do nothing.
    fn new(cu: &Cursor, pipe: &Pipe, run: &mut Run) -> Res<Soon> {
        let wish = run.wish.take().filter(|_| !cu.done && head(&pipe.ops).is_some());
        let (docs, keys) = (run.docs, run.keys);
        let (mut n, mut start) = (if wish.is_some() { cu.places(run)?.map(|n| n as u64) } else { None }, None);
        // by_columns() has seen to it that the order does not matter
        if wish.is_some() && n.is_none() {
            n = cu.span(run)?;
            start = n.map(|_| cu.anew());
        }
        Ok(Soon { wish: wish.filter(|_| n.is_some()), read: (docs, keys, n.unwrap_or(0)), start, came: false })
    }
    #[inline]
    fn rings(&self) -> bool {
        self.wish.as_ref().is_some_and(|w| w.rings())
    }
    /// Tries it with the columns, if they are there now. False: go on as before, nothing has happened.
    fn come(&mut self, cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env) -> Res<bool> {
        let (docs, keys, all) = self.read;
        let done = if self.start.is_some() { env.run.keys - keys } else { env.run.docs - docs };
        let Some(mut wish) = self.wish.take().filter(|_| !cu.done && crate::storage::cols::early(done, all)) else { return Ok(false) };
        wish.wait(done, all, env.run)?;
        if !wish.came(&*cu.c.look()?) {
            self.wish = Some(wish);
            return Ok(false);
        }
        let Some(at) = head(&pipe.ops) else { return Ok(false) };
        let Op { w: Work::Groups(g), mem, .. } = &mut pipe.ops[at] else { return Ok(false) };
        if g.spilled() {
            return Ok(false);
        }
        let was = (std::mem::replace(g, Groups::new()), std::mem::take(mem), env.run.docs, env.run.keys);
        if env.run.on_disk && !crate::sharding::router::on() {
            pipe.may_spill();
        }
        let mut other = self.start.take().unwrap_or_else(|| cu.again());
        (env.run.docs, env.run.keys) = (docs, keys);
        by_columns(&mut other, pipe, env)?;
        env.run.wish = None;
        if other.done {
            (cu.done, self.came) = (true, true);
            return Ok(true);
        }
        if let Op { w: Work::Groups(g), mem, .. } = &mut pipe.ops[at] {
            (*g, *mem, env.run.docs, env.run.keys) = was;
        }
        Ok(false)
    }
}
/// Groups what a scan of the whole collection finds. False: it can't be done.
fn grouped_by_scan(cu: &Cursor, names: &[String], t: &mut Taker, env: &mut Env) -> Res<bool> {
    cu.over_columns(env.db, env.run, names, &mut |p, part, run| {
        let mut rids = Vec::with_capacity(gather::BATCH + 64);
        t.take(p.s, &mut |f| {
            for at in part.clone().step_by(gather::BATCH) {
                let end = part.end.min(at + gather::BATCH);
                if p.all(at, end) {
                    run.docs += (end - at) as u64;
                    f(gather::Rows::Span(at, end - at))?;
                    continue;
                }
                rids.clear();
                run.docs += p.list(at, end, &mut rids)?;
                f(gather::Rows::List(&rids))?;
            }
            Ok(())
        })
    })
}
/// The same for the documents that an index finds by its keys alone. False: it can't be done.
fn grouped_by_index(cu: &Cursor, names: &[String], t: &mut Taker, env: &mut Env) -> Res<bool> {
    /// Keys to read under one lock.
    const PART: usize = 1 << 13;
    let (mut at, mut rids) = (Some((0, vec![])), vec![]);
    let can = cu.records(&*cu.c.look()?, env.run, &mut Some((0, vec![])), 0, &mut rids);
    let Some(n) = (if can { cu.tally(env.run)? } else { None }) else { return Ok(false) };
    if !crate::storage::cols::prepare(&cu.c, env.db, names, names.len(), Reads::Some(n as usize), env.run)? {
        return Ok(false);
    }
    env.run.keys -= n as u64;
    let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
    while at.is_some() {
        rids.clear();
        let d = cu.c.look()?;
        let Some(s) = d.cols.view(&d, &env.db.log, &names) else { return Ok(false) };
        if !cu.records(&d, env.run, &mut at, PART, &mut rids) || !rids.iter().all(|r| s.there(*r as usize)) {
            return Ok(false);
        }
        if !t.take(&s, &mut |f| rids.chunks(gather::BATCH).try_for_each(|l| f(gather::Rows::List(l))))? {
            return Ok(false);
        }
        env.run.docs += rids.len() as u64;
        drop(s);
        drop(d);
        env.run.tick(rids.len() as i64 / 4)?;
    }
    Ok(true)
}
/// Is there JavaScript in a filter?
fn scripts(m: &M) -> bool {
    m.any(&|m| match m {
        M::Expr(e) => e.scripts(),
        M::Where(_) | M::Schema(_) | M::Text(_) | M::Near(_) => true,
        _ => false,
    })
}

/// How many documents to get ready: every one.
const ALL: usize = usize::MAX;
/// How much a change stream reads ahead at once.
const STEP: usize = 1 << 20;
/// What a waiting cursor may keep of the memory for its results without a look at how much of it is in use.
const KEPT: usize = 64 << 10;
impl Agg {
    /// Runs stages over what comes out of the log.
    pub fn follow(tap: Tap, mut stages: Vec<Stage>) -> Res<Agg> {
        let token = tap.token();
        let part = token.map_or(0, |t| t.fragment);
        match stages.last_mut() {
            Some(Stage::Split(n)) => *n = part,
            _ if part > 0 => return err(CHANGE_STREAM_FATAL_ERROR, "To resume from a split event, the $changeStream pipeline must include a $changeStreamSplitLargeEvent stage"),
            _ => {}
        }
        Ok(Agg { cursor: None, token, next: None, tap: Some(tap), dry: false, input: vec![], aside: false, pipe: Pipe::new(stages), covered: false, counted: None, moved: false, pos: 0, given: 0, done: false, lead: false, tells: false })
    }
    /// Runs more stages after its own.
    pub fn then(mut self, more: Vec<Stage>, env: &mut Env) -> Res<Agg> {
        let mut p = Pipe::new(more);
        if let Some(Op { s: Stage::Step(s), .. }) = p.ops.last_mut() {
            s.open(env)?;
        }
        self.pipe.ops.append(&mut p.ops);
        self.aside = true;
        Ok(self)
    }
    /// Does it go on for ever? With the lookups of a change stream, a batch takes longer.
    pub fn tails(&self) -> bool {
        self.tap.as_ref().is_some_and(Tap::waits)
    }
    pub fn token(&self) -> Option<Token> {
        self.token
    }
    pub fn invalidated(&self) -> bool {
        match &self.tap {
            Some(Tap::Stream(s)) => s.ended,
            Some(Tap::Flow(f)) => f.ended,
            _ => false,
        }
    }
    /// The place where something has to happen before there is more, if it is a change stream.
    pub fn watches(&self) -> Option<(&str, u64)> {
        if let Some(Tap::Stream(s)) = &self.tap { s.watches() } else { None }
    }
    /// Is an empty batch news for the router that waits for it?
    pub fn tells(&mut self, sent: bool) -> bool {
        if let Some(Tap::Stream(s)) = &mut self.tap { s.tells(sent) } else { false }
    }
    /// `from`: the collection's name, or None for a pipeline on the whole database.
    pub fn open(env: &mut Env, from: Option<&str>, mut stages: Vec<Stage>, hint: Option<Vec<u8>>, source: &mut Source) -> Res<Agg> {
        let mut a = Agg { cursor: None, tap: None, dry: false, token: None, next: None, input: vec![], pipe: Pipe::default(), aside: stages.iter().any(Stage::aside), covered: false, counted: None, moved: false, pos: 0, given: 0, done: false, lead: false, tells: false };
        let known = env.join.take();
        if let Some(Stage::Step(s)) = stages.last_mut() {
            s.open(env)?;
        }
        if stages.first().is_some_and(Stage::source) {
            work::chance();
            if let Some(Stage::Source(n, e)) = stages.first() {
                a.input = source(n, &get(e, b"").unwrap_or(El::MISSING))?;
                stages.remove(0);
            }
            if let Some(Stage::Step(s)) = stages.first_mut() {
                s.place(&format!("{}.{}", env.dbname, from.unwrap_or("$cmd.aggregate")));
            }
            a.pipe = Pipe::new(stages);
            return Ok(a);
        }
        let find = |env: &mut Env, n: &str| {
            let ns = format!("{}.{n}", env.dbname);
            crate::sharding::shard::all_here(&ns)?;
            let c = crate::engine::exec::find_any(env.db, env.run, &ns)?;
            if env.run.reads.is_some() {
                let was = c.as_ref().map(|c| State::of(c, env.run)).transpose()?;
                env.run.reads.iter_mut().for_each(|r| join::note(r, (ns.clone(), was.clone())));
            }
            Ok::<_, Err>(c)
        };
        let mut coll = from.map(|n| find(env, n)).transpose()?.flatten();
        let mut asks = asked(&mut stages);
        if let (Some(Stage::Match(m)), Some(n)) = (stages.first(), from) {
            if m.has_text() && coll.as_ref().is_some_and(|c| c.is_view()) {
                return err(17313, "$match with $text is only allowed as the first pipeline stage");
            }
            absent(m, coll.as_ref().filter(|c| !c.is_view()), &format!("{}.{n}", env.dbname))?;
            if m.has_text() && coll.as_ref().is_some_and(|c| c.series) {
                return err(12093200, "$text is unsupported for timeseries collections");
            }
        }
        let mut depth = 0;
        while let Some(v) = coll.as_ref().filter(|c| c.is_view()).and_then(|c| c.options().view.clone()) {
            // what the view shows, then what is asked of it
            depth += 1;
            if depth >= 20 {
                return err(VIEW_DEPTH_LIMIT_EXCEEDED, "View depth too deep or view cycle detected; maximum depth is 20");
            }
            let p = El { t: ARRAY, key: b"", v: &v.pipeline };
            if fickle(p.v) {
                work::vary();
            }
            crate::sharding::shard::reads(env.dbname, &p)?;
            let mut all = parse(&p, &At { db: env.dbname, coll: Some(&v.on) })?;
            all.append(&mut stages);
            stages = all;
            crate::pipeline::optimize::optimize(&mut stages);
            a.aside = stages.iter().any(Stage::aside);
            coll = find(env, &v.on)?;
        }
        // What the query engine can do itself: filter, order, skip and limit.
        asks |= asked(&mut stages);
        let mut q = Query { hint, asks, ..Default::default() };
        let mut f = vec![];
        while let Some(Stage::Match(_)) = stages.first() {
            let Stage::Match(m) = stages.remove(0) else { unreachable!() };
            match m {
                M::And(v) => f.extend(v),
                M::True => {}
                m => f.push(m),
            }
        }
        q.filter = if f.is_empty() { M::True } else { M::And(f) };
        if let Some(Stage::GeoNear(g)) = stages.first_mut() {
            let d = coll.as_ref().map(|c| c.look()).transpose()?;
            let o = coll.as_ref().map(|c| c.options());
            q.filter = g.open(d.as_deref(), o.as_ref().and_then(|o| o.series.as_ref()), &format!("{}.{}", env.dbname, from.unwrap_or("")))?;
            if let Some(Stage::Limit(n)) = stages.get(1) {
                q.limit = *n;
            }
        }
        let Some(c) = coll else {
            if from.is_none() {
                return err(INVALID_NAMESPACE, "{aggregate: 1} is not valid for this pipeline; a collection name is needed");
            }
            a.pipe = Pipe::new(stages);
            return Ok(a);
        };
        // counting everything needs no documents
        if stages.first().is_some_and(Stage::counts)
            && let Some(n) = crate::engine::exec::whole(env.db, &c, &q, env.run)?
        {
            a.counted = Some(n);
            a.input = if n > 0 { stages[0].count(n) } else { vec![] };
            stages.remove(0);
            a.pipe = Pipe::new(stages);
            return Ok(a);
        }
        // With the order first, only the documents that it wants are projected, and an index may give them. An index that could
        // stand in for the documents shows null for missing fields, so what it is asked for must not change then.
        if matches!(q.filter, M::True) && q.hint.is_none() || !held_by_index(&c, deps(&stages, false).or_else(|| crate::pipeline::optimize::wanted(&stages)))? {
            a.moved = crate::pipeline::optimize::order_first(&mut stages);
        }
        if let Some(Stage::Sort(s)) = stages.first() {
            q.sort = s.clone();
            stages.remove(0);
        }
        loop {
            match stages.first() {
                Some(Stage::Skip(n)) if q.limit == 0 => q.skip = q.skip.saturating_add(*n),
                Some(Stage::Limit(n)) => q.limit = if q.limit == 0 { *n } else { q.limit.min(*n) },
                _ => break,
            }
            stages.remove(0);
        }
        // Equalities on computed constants inside $expr can use an index too.
        q.filter = q.filter.with_expr_hints();
        // Only where an index gives the order: without one a $sort would hold all documents, and behind the joins just the few that
        // the $limit wants. The same if it comes to that anyway, so there must be a disk for them.
        if env.run.on_disk
            && q.sort.is_empty()
            && (q.skip, q.limit) == (0, 0)
            && let Some((at, by)) = crate::pipeline::optimize::order_after_joins(&stages)
            && crate::engine::exec::in_order(&c, &q, by, env.run)?
        {
            q.sort = by.clone();
            stages.remove(at);
        }
        q.fields = deps(&stages, false).or_else(|| crate::pipeline::optimize::wanted(&stages));
        if a.moved {
            q.fields = None;
        } else if q.any_order() {
            // MongoDB reads the documents then: an index may only be read in their place where nobody can see it
            q.fields = q.fields.filter(|_| any_order(&stages));
        } else {
            // what an index alone answers has null for missing fields, as in MongoDB
            q.nulls = true;
        }
        a.aside |= sorts(&stages);
        // what `$meta` knows belongs to the document as it was read
        let few = if q.asks == 0 { crate::pipeline::optimize::few(&stages) } else { None };
        a.pipe = Pipe::new(stages);
        // some need no copies
        if a.pipe.ops.iter().find(|o| !matches!(o.s, Stage::Match(_) | Stage::Limit(_) | Stage::Skip(_))).is_some_and(|o| o.fast.is_none()) {
            a.pipe.few = few.map(|p| (p, vec![]));
        }
        // a few of many: the stage gets a random part of the collection in place of all of it
        if let Some(Op { s: Stage::Sample(k), .. }) = a.pipe.ops.first()
            && q.any_order()
            && (q.skip, q.limit, q.asks) == (0, 0, 0)
            && let Some(cu) = Cursor::some(&c, *k, env.run)?
        {
            a.cursor = Some(cu);
            return Ok(a);
        }
        let mut cu = Cursor::joined(env.db, c, q, env.run, known)?;
        if let Some(Op { s: Stage::Group(key, accs), .. }) = a.pipe.ops.first()
            && let Some((path, last)) = ends_only(key, accs)
        {
            cu.leap(&path, last, env.run)?;
        }
        a.covered = matches!(cu.plan.access, crate::engine::plan::Access::Index { covered: true, .. });
        a.cursor = Some(cu);
        Ok(a)
    }
    pub fn leading(self, lead: bool) -> Agg {
        Agg { lead, ..self }
    }
    /// Runs stages on these documents.
    pub fn over(input: Vec<u8>, stages: Vec<Stage>) -> Agg {
        Agg { cursor: None, tap: None, dry: false, token: None, next: None, input, pipe: Pipe::new(stages), aside: true, covered: false, counted: None, moved: false, pos: 0, given: 0, done: false, lead: false, tells: false }
    }
    /// Reads input until at least `want` more documents are ready or all is read.
    fn fill(&mut self, env: &mut Env, want: usize) -> Res<()> {
        let Agg { cursor, tap, pipe, aside, input, .. } = self;
        if env.run.on_disk && !crate::sharding::router::on() {
            pipe.may_spill();
        }
        let target = pipe.out.n.saturating_add(want);
        // a batch is 16 MB at most, so there is no point in holding much more. What a batch leaves stays with the cursor, and
        // streams wait for long, so theirs is filled in small steps.
        let most = if tap.is_some() { STEP } else { MAX_DOC };
        let more = move |o: &Out| o.n < target && (want == ALL || o.buf.len() < most);
        let mut end = true;
        if !input.is_empty() {
            let docs = std::mem::take(input);
            let mut o = 0;
            let mut e = Some(env.again());
            while o < docs.len() {
                let n = rd32(&docs[o..]) as usize;
                if !pipe.feed(&docs[o..o + n], &mut e)? {
                    break;
                }
                o += n;
            }
        }
        if let Some(tap) = tap {
            end = pipe.closed;
            while !end && more(&pipe.out) {
                let mut part = vec![];
                let step = tap.fill(env, &mut part)?;
                let tagged = matches!(tap, Tap::Far(m) if m.tagged());
                let mut o = 0;
                let mut e = Some(env.again());
                while o < part.len() && !pipe.closed {
                    let mut n = rd32(&part[o..]) as usize;
                    if tagged {
                        n += rd32(&part[o + n..]) as usize;
                        meta::give(&part[o..o + n], |d| pipe.feed(d, &mut e))?;
                    } else {
                        pipe.feed(&part[o..o + n], &mut e)?;
                    }
                    o += n;
                }
                match step {
                    crate::commands::follow::Step::More => end = pipe.closed,
                    crate::commands::follow::Step::End => end = true,
                    crate::commands::follow::Step::Dry => {
                        self.dry = true;
                        break;
                    }
                }
            }
        }
        if let Some(cu) = cursor {
            if !pipe.closed
                && pipe.ops.first().is_some_and(|o| o.s.counts())
                && let Some(n) = match cu.tally(env.run)? {
                    Some(n) => Some(n),
                    None => cu.reckon(env.db, env.run)?,
                }
            {
                cu.done = true;
                if n > 0 {
                    // what the first stage would make of them goes to the next
                    let doc = pipe.ops[0].s.count(n);
                    pipe.closed = !feed(&mut pipe.ops[1..], &doc, &mut pipe.out, &mut Some(env.again()))?;
                }
            }
            if !cu.done && !pipe.closed {
                by_columns(cu, pipe, env)?;
            }
            let mut soon = Soon::new(cu, pipe, env.run)?;
            let _place = if cu.done || pipe.closed { None } else { together(cu, pipe, env, &mut soon)? };
            if !*aside {
                loop {
                    cu.each(env.db, env.run, &mut |_, d| Ok(pipe.feed(d, &mut None)? && more(&pipe.out) && !pipe.out.full && !soon.rings()))?;
                    if !soon.rings() || soon.come(cu, pipe, env)? {
                        break;
                    }
                }
                *aside = pipe.out.full;
            }
            if *aside {
                // other collections are read with no lock held on this one
                while !cu.done && !pipe.closed && more(&pipe.out) {
                    if soon.rings() && soon.come(cu, pipe, env)? {
                        break;
                    }
                    let mut part = vec![];
                    let mut n = 0;
                    let told = cu.tells();
                    cu.each(env.db, env.run, &mut |_, d| {
                        part.extend_from_slice(d);
                        if told {
                            meta::keep_apart(&mut part);
                        }
                        n += 1;
                        Ok(n < 256 && part.len() < 1 << 20)
                    })?;
                    let mut o = 0;
                    while o < part.len() {
                        let mut n = rd32(&part[o..]) as usize;
                        if told {
                            n += rd32(&part[o + n..]) as usize;
                        }
                        let mut e = Some(env.again());
                        let one = &part[o..o + n];
                        if !(if told { meta::give(one, |d| pipe.feed(d, &mut e)) } else { pipe.feed(one, &mut e) })? {
                            break;
                        }
                        o += n;
                    }
                }
            }
            end = cu.done || pipe.closed;
        }
        if end {
            let mut e = Some(env.again());
            pipe.finish(&mut e)?;
            self.done = true;
            self.cursor = None;
        }
        Ok(())
    }
    fn joins(&mut self) -> Vec<Box<Join>> {
        let mut all = vec![];
        self.pipe.joins(&mut |j| all.push(std::mem::take(j)));
        all
    }
    /// Gives back what the results so far took, before the cursor waits for its client.
    pub fn rest(&mut self) {
        self.pipe.ops.iter().for_each(|o| o.s.rest());
        if self.done {
            self.joins();
        }
        let out = &mut self.pipe.out;
        if out.buf.capacity() > KEPT && self.pos > out.buf.len() / 2 {
            out.buf = out.buf.split_off(self.pos);
            self.pos = 0;
            let _ = out.mem.set(out.buf.len()); // it only gets less
        }
    }
    /// The next result, or None at the end.
    pub fn next(&mut self, env: &mut Env, ahead: usize) -> Res<Option<&[u8]>> {
        self.dry = false;
        self.pipe.out.meta = self.tells;
        while self.pos >= self.pipe.out.buf.len() {
            if self.done || self.dry {
                // the end of the oplog may be the last event's own time, which stands before the event
                self.token = self.tap.as_ref().and_then(Tap::token).max(self.token.take());
                return Ok(None);
            }
            self.pipe.out.buf.clear();
            self.pipe.out.mem.set(0)?;
            self.pos = 0;
            self.fill(env, ahead.clamp(1, ALL - 1))?; // ALL would read on for as long as there is something
        }
        let d = &self.pipe.out.buf[self.pos..];
        let d = &d[..rd32(d) as usize];
        if self.token.is_some() {
            let Some(t) = Token::of(d) else {
                return err(
                    CHANGE_STREAM_FATAL_ERROR,
                    format!(
                        "Encountered an event whose _id field, which contains the resume token, was modified by the pipeline. Modifying the _id field of an event makes it impossible to resume the stream from that point. Only transformations that retain the unmodified _id field are allowed. Found: {}",
                        get(d, b"_id").map_or("no _id".into(), |e| show::json(&e))
                    ),
                );
            };
            self.next = Some(t);
        }
        Ok(Some(d))
    }
    /// What is known of the document that next() gave.
    pub fn known(&self) -> &[u8] {
        let d = &self.pipe.out.buf[self.pos..];
        let m = &d[rd32(d) as usize..];
        let m = &m[..rd32(m) as usize];
        if is_empty(m) { &[] } else { m }
    }
    /// Moves past what next() gave.
    pub fn took(&mut self) {
        // not before: a batch that has no room for the event must not tell the driver to go on after it
        self.token = self.next.take().or(self.token.take());
        self.pos += rd32(&self.pipe.out.buf[self.pos..]) as usize;
        if self.tells {
            self.pos += rd32(&self.pipe.out.buf[self.pos..]) as usize;
        }
        self.given += 1;
    }
    pub fn all(&mut self, env: &mut Env, o: &mut Vec<u8>) -> Res<()> {
        while !self.done {
            self.fill(env, ALL)?;
        }
        *o = std::mem::take(&mut self.pipe.out.buf);
        Ok(())
    }
    /// Gives each result to `f`, which returns false when it wants no more, and lets `$meta` know what it did where the
    /// document was made.
    pub fn run(&mut self, env: &mut Env, f: &mut dyn FnMut(&[u8], &mut Env) -> Res<bool>) -> Res<()> {
        self.pipe.out.meta = true;
        loop {
            if !self.done {
                self.fill(env, 1000)?;
            }
            let given = std::mem::take(&mut self.pipe.out.buf);
            let mut rest = &given[..];
            while !rest.is_empty() {
                let n = rd32(rest) as usize;
                let (one, more) = rest.split_at(n + rd32(&rest[n..]) as usize);
                if !meta::give(one, |d| f(d, env))? {
                    return Ok(());
                }
                rest = more;
            }
            self.pipe.out.mem.set(0)?;
            if self.done {
                return Ok(());
            }
        }
    }
    /// True when nothing is left to give.
    pub fn finished(&self) -> bool {
        self.done && self.pos >= self.pipe.out.buf.len()
    }
}

// ---- update pipelines ----

pub fn parse_update(u: &El) -> Res<Vec<Stage>> {
    let v = expr::ignored(|| parse(u, &At { db: "any", coll: Some("any") }));
    if v.as_ref().is_err_and(|e| e.code != stage::NEEDS_ATLAS) {
        return v;
    }
    match stage::beyond_update(u) {
        Some(n) => err(INVALID_OPTIONS, format!("{n} is not allowed to be used within an update")),
        None => v,
    }
}
/// Was it met before any statement of the command is looked at? The names of stages are, and the arguments of those that may
/// read or write other collections.
pub fn early(e: &Err) -> bool {
    const STAGES: &[&str] = &["$lookup", "$graphLookup", "$out", "$merge", "$unionWith", "$rankFusion", "$scoreFusion", "$queryStats", "$listSessions", "$listLocalSessions", "$currentOp"];
    let about = || STAGES.iter().any(|s| e.msg.contains(s));
    match e.code {
        40323 | 40324 | 40169 | 40170 | 5447000 | 6188500 | 12109308 | 16990 | 51186 => true,
        16410 => e.msg.starts_with("$facet pipeline names"),
        BAD_VALUE => e.msg.contains("for field 'whenMatched'") || e.msg.contains("for field 'whenNotMatched'"),
        PARSE | TYPE | 40414 | 73 => about() && !e.msg.contains("{aggregate: 1}") && !e.msg.contains("may only be run against"),
        _ => false,
    }
}
/// The document that the stages make, without an _id if they drop it.
pub fn apply_update(p: &[Stage], old: &[u8]) -> Res<Vec<u8>> {
    let mut d = old.to_vec();
    for s in p {
        let mut o = Vec::with_capacity(d.len() + 64);
        match s {
            Stage::Project(p) => p.apply(&d, &M::True, &mut o)?,
            Stage::Root(e, what) => {
                let v = e.run(&d)?;
                root(&v, what, &d)?;
                o = v.b.into_owned();
            }
            _ => continue,
        }
        d = o;
    }
    Ok(d)
}
pub fn bind(stages: &mut [Stage], vars: &[(String, V<'static>)]) {
    stages.iter_mut().for_each(|s| s.bind(vars));
}

/// Takes out the stages that only say what `$meta` asks for, and gives that.
fn asked(stages: &mut Vec<Stage>) -> u8 {
    let mut all = 0;
    stages.retain(|s| {
        let asks = if let Stage::Step(s) = s { s.asks() } else { 0 };
        all |= asks;
        asks == 0
    });
    all
}

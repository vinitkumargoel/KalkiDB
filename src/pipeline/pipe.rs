//! Pushes documents through the stages, one at a time.
use crate::base::{err::*, work::{self, Mem}};
use crate::engine::join::Join;
use crate::language::{acc::AccDef, expr::{Ctx, Ex}, meta, project::Proj, query::M, rewrite::{self, made}};
use crate::types::bson::*;
use crate::pipeline::{docs::{cut, fits}, env::Env, groups::{Groups, Key}, held::Fast, part::{Listed, Part}, reads::few, stage::{Sink, Stage}, stages::{facet, group, sort::Sorting, unwind::{Few, Unwind}}};

pub(super) enum Work {
    None,
    Left(i64),
    Groups(Groups),
    /// What a $group or $count in another thread has of the documents.
    Part(Box<Part>, Listed),
    Sort(Sorting),
    Facet(Vec<Pipe>),
    /// $lookup: what it need not look for again.
    Join(Box<Join>),
    Few(Few),
}
pub(super) struct Op {
    pub(super) s: Stage,
    pub(super) w: Work,
    pub(super) buf: Vec<u8>,
    pub(super) mem: Mem,
    /// How to get from here through the next $group or $facet without making documents.
    pub(super) fast: Option<Box<Fast>>,
}
/// Finished documents.
#[derive(Default)]
pub(super) struct Out {
    pub(super) buf: Vec<u8>,
    pub(super) n: usize,
    pub(super) mem: Mem,
    /// A stage has to write to disk, which it can't as long as a lock is held.
    pub(super) full: bool,
    /// Is what `$meta` knows of each document to follow it?
    pub(super) meta: bool,
}
#[derive(Default)]
pub(super) struct Pipe {
    pub(super) ops: Vec<Op>,
    pub(super) out: Out,
    pub(super) closed: bool,
    /// The only fields of large documents that the stages read, and room for a document with just those.
    pub(super) few: Option<(Proj, Vec<u8>)>,
}
/// The document with no more than the stages read, if that is known and it is large. Else `saves` says that it was in vain.
fn lean<'a>(few: &'a mut Option<(Proj, Vec<u8>)>, doc: &'a [u8], saves: &mut bool) -> Res<&'a [u8]> {
    let Some((p, small)) = few.as_mut().filter(|_| doc.len() >= LARGE) else { return Ok(doc) };
    small.clear();
    let new = p.changes(doc, &M::True, small)?;
    *saves = new && small.len() < doc.len() / 2;
    Ok(if new { small } else { doc })
}
/// Smaller documents are copied whole as fast as in part.
pub(super) const LARGE: usize = 1 << 10;
impl Pipe {
    /// What the $lookups in it have kept.
    pub(super) fn joins(&mut self, f: &mut dyn FnMut(&mut Box<Join>)) {
        for o in &mut self.ops {
            if let Work::Join(j) = &mut o.w {
                f(j);
            }
        }
    }
    pub(super) fn new(stages: Vec<Stage>) -> Pipe {
        let mut ops: Vec<Op> = vec![];
        let mut it = stages.into_iter();
        let (mut fast, mut past) = (Fast::new(it.as_slice()), false);
        while let Some(mut s) = it.next() {
            if let Stage::Match(m) = &mut s {
                m.quick_first();
            }
            let w = match &s {
                Stage::Limit(n) | Stage::Skip(n) => Work::Left(*n),
                Stage::Count(_) => Work::Left(0),
                Stage::Group(..) => Work::Groups(Groups::new()),
                Stage::Sort(_) => Work::Sort(Sorting::new(most(it.as_slice()))),
                Stage::Lookup(_) => Work::Join(Box::new(Join::giving(few(it.as_slice())))),
                Stage::Facet(f) => Work::Facet(f.iter().map(|x| Pipe::new(x.1.clone())).collect()),
                // without the other fields there is less to copy for each item
                Stage::Unwind(_) => few(it.as_slice()).map_or(Work::None, |v| Work::Few(Few::new(v))),
                _ => Work::None,
            };
            // one that stands before projections and filters takes documents past all of them
            past = match &s {
                Stage::Project(_) | Stage::Match(_) => past || fast.is_some(),
                _ => false,
            };
            let next = if past || matches!(s, Stage::Project(_)) { None } else { Fast::new(it.as_slice()) };
            let fast = std::mem::replace(&mut fast, next).map(Box::new);
            ops.push(Op { s, w, buf: vec![], mem: Mem::default(), fast });
        }
        Pipe { ops, ..Default::default() }
    }
    /// The command may write to disk: the stages that can do that when they hold more than their share.
    pub(super) fn may_spill(&mut self) {
        for o in &mut self.ops {
            match (&o.s, &mut o.w) {
                // a single group would have to be read back whole
                (Stage::Group(Key::Ex(Ex::Const(_)), _), _) => {}
                (_, Work::Sort(_) | Work::Groups(_)) => o.mem.share(),
                (Stage::Step(s), _) if s.spills() => o.mem.share(),
                (_, Work::Facet(p)) => {
                    // A stage counts what it holds in steps of this size, and each pipeline has such a stage. (If that is too much already, the first
                    // of them that grows is refused.)
                    _ = o.mem.set(p.len() << 16);
                    p.iter_mut().for_each(Pipe::may_spill);
                }
                _ => {}
            }
        }
    }
    /// Puts a document aside that feed() is to get later.
    pub(super) fn keep(&mut self, doc: &[u8], to: &mut Vec<u8>) -> Res<()> {
        let mut saves = true;
        to.extend_from_slice(lean(&mut self.few, doc, &mut saves)?);
        if !saves {
            self.few = None;
        }
        Ok(())
    }
    pub(super) fn feed(&mut self, doc: &[u8], env: &mut Option<Env>) -> Res<bool> {
        let mut saves = true;
        let doc = if self.closed { doc } else { lean(&mut self.few, doc, &mut saves)? };
        if !self.closed && !feed(&mut self.ops, doc, &mut self.out, env)? {
            self.closed = true;
        }
        if !saves {
            // the next ones will be much the same, and this was one copy more
            self.few = None;
        }
        Ok(!self.closed)
    }
    pub(super) fn finish(&mut self, env: &mut Option<Env>) -> Res<()> {
        // what stands before a $limit that has all it wants need not go on, and may fail
        let full = self.ops.iter().rposition(|o| matches!((&o.s, &o.w), (Stage::Limit(_), Work::Left(0)))).map_or(0, |i| i + 1);
        for o in &mut self.ops[..full] {
            if !matches!(o.w, Work::Join(_)) {
                o.w = Work::None;
            }
            o.mem.set(0)?;
        }
        for i in full..self.ops.len() {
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
/// How many documents the stages after a $sort want from it; 0 for all.
pub(super) fn most(rest: &[Stage]) -> usize {
    match rest {
        [Stage::Limit(n), ..] => *n as usize,
        [Stage::Skip(s), Stage::Limit(n), ..] => s.saturating_add(*n) as usize,
        _ => 0,
    }
}
/// Pushes one document into the stages. False: no more are wanted.
pub(super) fn feed(ops: &mut [Op], doc: &[u8], out: &mut Out, env: &mut Option<Env>) -> Res<bool> {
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
        (Stage::Project(p), _) => {
            buf.clear();
            let new = p.changes(doc, &M::True, buf)?;
            feed(rest, if new { buf } else { doc }, out, env)
        }
        (Stage::Root(e, what), _) => {
            let v = rewrite::evaluated(e, what, doc)?;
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
            g.take(key, accs, doc, mem)?;
            out.full |= settle(g, mem, env)?;
            Ok(true)
        }
        (Stage::Group(key, accs), Work::Part(p, all)) => p.take(key, accs, all, doc),
        (Stage::Count(_), Work::Part(p, _)) => {
            p.count += 1;
            Ok(true)
        }
        (Stage::Sort(by), Work::Sort(s)) => s.take(by, doc, mem, env),
        (Stage::Unwind(u), w) => u.each(if let Work::Few(few) = w { Some(few) } else { None }, doc, buf, |d| feed(rest, d, out, env)),
        (Stage::Step(s), _) => {
            let more = s.each(doc, mem, &mut |d, env| feed(rest, d, out, env), env)?;
            out.full |= env.is_none() && s.spills() && s.full(mem);
            Ok(more)
        }
        (Stage::Lookup(l), Work::Join(j)) if matches!(rest.first(), Some(Op { s: Stage::Unwind(Unwind { path, index: None, .. }), .. }) if *path == l.to) => {
            // one after another, for the array would only be taken apart again
            l.each(j, doc, buf, mem, env, |d, env| feed(rest, d, out, env))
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
        _ => feed(rest, doc, out, env),
    }
}
/// Lets a $group write to disk if its groups have become too large. True: it has to, but a lock is held.
#[inline(always)]
pub(super) fn settle(g: &mut Groups, mem: &mut Mem, env: &mut Option<Env>) -> Res<bool> {
    if !g.full(mem) {
        return Ok(false);
    }
    let Some(e) = env else { return Ok(true) };
    g.spill(mem, e)?;
    Ok(false)
}
/// Takes a document through the projections and filters and the $group or $facet that come first. False: that has to be done one by one.
pub(super) fn fed(ops: &mut [Op], doc: &[u8], out: &mut Out, env: &mut Option<Env>) -> Res<bool> {
    let Some(f) = ops[0].fast.take() else { return Ok(false) };
    work::spend(1)?;
    let full = std::cell::Cell::new(false);
    let done = match ops.iter_mut().find(|o| !matches!(o.s, Stage::Project(_) | Stage::Match(_))) {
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
            (Stage::Group(_, accs), Work::Groups(g)) => group::give(accs, g, buf, &mut self.mem, sink, env)?,
            (Stage::Sort(_), Work::Sort(s)) => {
                env.iter_mut().for_each(|e| e.run.count.sorts += 1);
                s.give(&mut self.mem, sink, env)?;
            }
            (Stage::Facet(names), Work::Facet(p)) => facet::give(names, p, buf, sink, env)?,
            _ => {}
        }
        Ok(())
    }
}

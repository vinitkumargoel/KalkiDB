//! Pushes documents through the stages, one at a time.
use crate::base::{chance, err::*, runs::{self, Items, Runs}, work::{self, Mem}};
use crate::engine::join::Join;
use crate::language::{acc::AccDef, expr::{Ctx, Ex}, meta, project::Proj, query::M};
use crate::types::bson::*;
use crate::pipeline::{agg::{Agg, nothing}, docs::{cut, each_doc, fits, held, made, order_key, under}, env::{Deep, Env}, groups::{Groups, Key}, held::Fast, memo::MEMO, part::{Listed, Part}, reads::few, stage::{Sink, Stage}, stages::lookup::ANSWER, stages::root::not_root, stages::split::split, stages::window::windows};

pub(super) enum Work {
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
    /// A $group has to write to disk, which it can't as long as a lock is held.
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
    pub(super) fn may_spill(&mut self) {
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
    pub(super) fn feed(&mut self, doc: &[u8], env: &mut Option<Env>) -> Res<bool> {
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
    pub(super) fn finish(&mut self, env: &mut Option<Env>) -> Res<()> {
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
        (Stage::Split(skip), _) => {
            if doc.len() <= MAX_DOC {
                if *skip > 0 {
                    return err(CHANGE_STREAM_FATAL_ERROR, "Attempted to resume from a split event fragment, but the event in the resumed stream was not large enough to be split");
                }
                return feed(rest, doc, out, env);
            }
            for part in split(doc, std::mem::take(skip))? {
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
            let holds = |j: &mut Join, env: &Option<Env>| {
                let e = env.as_ref().unwrap();
                j.holds(e.db, e.run)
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
            } else if l.alone() && holds(j, env)? {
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
                    let Some(d) = j.watch(env.as_mut().unwrap(), |e| e.run, |_, e| a.next(e, 100))? else { break };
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
                        Some(q) => {
                            let e = env.as_ref().unwrap();
                            j.learn(q, &v, e.db, e.run)?;
                        }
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
pub(super) fn settle(g: &mut Groups, mem: &mut Mem, env: &mut Option<Env>) -> Res<bool> {
    if !g.full(mem) {
        return Ok(false);
    }
    let Some(e) = env else { return Ok(true) };
    g.spill(mem, e)?;
    Ok(false)
}
/// Takes a document through the projections and the $group or $facet that come first. False: that has to be done one by one.
pub(super) fn fed(ops: &mut [Op], doc: &[u8], out: &mut Out, env: &mut Option<Env>) -> Res<bool> {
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
                        let mut a = f.open(e, from)?;
                        return a.run(e, &mut |d, e| {
                            let mut e = Some(e.again());
                            if f.scored() { meta::also(meta::foreign, || sink(d, &mut e)) } else { sink(d, &mut e) }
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

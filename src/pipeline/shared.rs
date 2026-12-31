//! Several threads read a large collection for one pipeline.
use crate::base::{crew::{self, Crew, Slice}, err::*, work};
use crate::engine::exec::{Cursor, Limits, Run};
use crate::language::{acc::{self, AccDef}, expr};
use crate::storage::{cols::{Reads}, store::Db};
use crate::types::bson::*;
use crate::pipeline::{columns::Soon, docs::docs, env::Env, groups::Groups, part::{Listed, Part}, pipe::{Op, Pipe, Work, settle}, reads::scripts, stage::Stage};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

/// Places of a collection that one thread looks at before it takes others. Tests cut everything finely, to have something to share.
pub(in crate::pipeline) const SLICE: usize = if cfg!(feature = "tiny-segments") { 2 } else { 2048 };
/// Fewer are read faster by one thread than others are started.
pub(in crate::pipeline) const SHARED: usize = if cfg!(feature = "tiny-segments") { 4 } else { 8 * SLICE };
/// Reads a slice of a collection for the $group or $count at the end of a pipeline.
pub(super) struct Reader<'a> {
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
            let looked = self.run.count.docs;
            let r = pour(self.db, &mut self.cu, &mut self.run, &mut self.pipe, self.aside);
            let Some(Op { w: Work::Part(p, _), .. }) = self.pipe.ops.last_mut() else { return Slice::Odd };
            if r.is_err() && p.again() {
                continue;
            }
            p.docs = self.run.count.docs - looked;
            if r.and_then(|_| p.full()).is_err() {
                return Slice::Odd;
            }
            let next = self.spare.lock().unwrap().pop().unwrap_or_default();
            return Slice::Done(std::mem::replace(p, next));
        }
    }
}
/// Sends all that the cursor finds through stages that need nothing else.
pub(super) fn pour(db: &Db, cu: &mut Cursor, run: &mut Run, pipe: &mut Pipe, aside: bool) -> Res<()> {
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
/// Which stage is the $group or $count that others can help with, and its accumulators.
fn shareable(pipe: &Pipe) -> Option<(usize, Vec<AccDef>)> {
    let alone = |s: &Stage| match s {
        Stage::Match(m) => !scripts(m),
        Stage::Project(p) => !p.scripts(),
        Stage::Root(e, _) => !e.scripts(),
        Stage::Unwind(_) => true,
        _ => false,
    };
    let at = pipe.ops.iter().position(|o| !alone(&o.s))?;
    match &pipe.ops[at].s {
        Stage::Count(_) => Some((at, vec![])),
        // the variables of scripts live on from one document to the next, and some accumulators want whole documents
        Stage::Group(k, a) if !k.ex().scripts() && a.iter().all(|a| a.op != acc::Op::Js && a.sort.is_empty() && !a.arg.scripts()) => Some((at, a.clone())),
        _ => None,
    }
}
/// Has the stage itself take in what a helper made of a slice.
fn receive(op: &mut Op, p: &Part, accs: &[AccDef], all: &Listed) -> Res<()> {
    match &mut op.w {
        Work::Groups(g) => {
            let place = |g: &mut Groups, id: V| g.place(Some(id), accs);
            op.mem.grow(p.give(accs, all, g, place, |g, i| &mut g.list[i].st)?)?;
        }
        Work::Left(k) => *k += p.count,
        _ => {}
    }
    Ok(())
}
/// Reads a large collection with several threads, if all that is asked of the documents ends in a $group or $count. Others
/// work out what each document has for it, and the stage itself takes that in here, in the order of the collection. What the
/// cursor still has afterwards is for this thread alone, which keeps its place among the busy meanwhile.
pub(super) fn together(cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env, soon: &mut Soon) -> Res<Option<Crew>> {
    let Some((at, accs)) = shareable(pipe) else { return Ok(None) };
    let places = cu.places(env.run)?.filter(|n| *n >= SHARED && env.run.view.is_none() && !scripts(&cu.q.filter));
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
    let (deadline, flags) = (env.run.limits.deadline, env.run.limits.killed.iter().chain(&env.run.limits.gone).cloned().collect::<Vec<_>>());
    // that this command reads the collection is noted once, not by each helper
    cu.aid(env.db, env.run, Reads::All)?;
    let columns = env.run.columns.shared();
    let reader = || {
        let mut pipe = Pipe { few: few.clone(), ..Pipe::new(stages.clone()) };
        pipe.ops[at].w = Work::Part(Box::default(), all.clone());
        Reader { db, cu: cursor.again(), pipe, run: Run { limits: Limits { deadline, killed: Some(stop.clone()), ..Limits::default() }, columns: columns.shared(), ..Run::default() }, aside, spare: &spare }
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
                env.run.count.docs += p.docs;
                receive(op, &p, &accs, &all)?;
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

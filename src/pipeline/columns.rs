//! A pipeline that begins with a $group takes what it reads from columns, when they are there or worth making.
use crate::base::{err::*, work::Mem};
use crate::engine::exec::{Cursor, Run};
use crate::language::acc::AccDef;
use crate::storage::cols::Reads;
use crate::types::bson::*;
use crate::pipeline::{env::Env, gather, groups::{Groups, Key}, pipe::{Op, Pipe, Work}, stage::Stage};

/// Has the $group that comes first take what it reads from columns, instead of the documents. If that can't be done, or not to
/// the end, nothing has happened.
pub(super) fn by_columns(cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env) -> Res<()> {
    let Some(Op { s: Stage::Group(key, accs), w: Work::Groups(g), mem, .. }) = pipe.ops.first_mut() else { return Ok(()) };
    let Some(mut names) = gather::fields(key, accs).filter(|_| g.list.is_empty() && env.run.view.is_none() && !crate::storage::cols::parted(&cu.q.filter) && !crate::storage::cols::fickle(&cu.q.filter)) else { return Ok(()) };
    if crate::storage::cols::off() {
        return Ok(());
    }
    let (docs, keys) = (env.run.count.docs, env.run.count.keys);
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
    let query = |cu: &Cursor| hash_secret(0, format!("{kind:?}{by:?}{args:?}{:?}{whole}", cu.q.filter).as_bytes());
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
        env.run.count.keys = keys;
        if !crate::storage::cols::prepare(&cu.c, env.db, &names, values, reads, env.run)? {
            if let Some(w) = &mut env.run.columns.wish {
                w.sure = gather::easy(key, accs);
            }
            return Ok(());
        }
    }
    let mut way = gather::Way::new(cu.fills());
    let done = if whole { grouped_by_scan(cu, &names, (key, accs), g, &mut way, mem, env) } else { grouped_by_index(cu, &names, (key, accs), g, &mut way, mem, env) };
    match done {
        Ok(true) => {
            cu.done = true;
            let grew = way.end(accs, g);
            mem.grow(grew - way.held as isize)?;
        }
        Err(e) if matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED) => return Err(e),
        // the usual way finds the error that comes first, if it was one
        _ => {
            (*g, env.run.count.docs, env.run.count.keys) = (Groups::new(), docs, keys);
            mem.set(0)?;
            if way.rows > 0 {
                cu.c.look()?.cols.vain.add(query(cu));
            }
        }
    }
    Ok(())
}
/// A $group that reads the documents while its columns are still being made.
pub(super) struct Soon {
    pub(super) wish: Option<crate::storage::cols::Wish>,
    /// Documents and keys that were read before it, and how many documents there are, or keys where it goes by an index.
    pub(super) read: (u64, u64, u64),
    /// Begins again from the start, with the same plan. Only for one that goes by an index.
    pub(super) start: Option<Cursor>,
    /// It has been done with the columns.
    pub(super) came: bool,
}
impl Soon {
    /// Call when by_columns() could do nothing.
    pub(super) fn new(cu: &Cursor, pipe: &Pipe, run: &mut Run) -> Res<Soon> {
        let wish = run.columns.wish.take().filter(|_| !cu.done && matches!(pipe.ops.first(), Some(Op { w: Work::Groups(_), .. })));
        let (docs, keys) = (run.count.docs, run.count.keys);
        let (mut n, mut start) = (if wish.is_some() { cu.places(run)?.map(|n| n as u64) } else { None }, None);
        // by_columns() has seen to it that the order does not matter
        if wish.is_some() && n.is_none() {
            n = cu.span(run)?;
            start = n.map(|_| cu.anew());
        }
        Ok(Soon { wish: wish.filter(|_| n.is_some()), read: (docs, keys, n.unwrap_or(0)), start, came: false })
    }
    #[inline]
    pub(super) fn rings(&self) -> bool {
        self.wish.as_ref().is_some_and(|w| w.rings())
    }
    /// Tries it with the columns, if they are there now. False: go on as before, nothing has happened.
    pub(super) fn come(&mut self, cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env) -> Res<bool> {
        let (docs, keys, all) = self.read;
        let done = if self.start.is_some() { env.run.count.keys - keys } else { env.run.count.docs - docs };
        let Some(mut wish) = self.wish.take().filter(|_| !cu.done && crate::storage::cols::early(done, all)) else { return Ok(false) };
        wish.wait(done, all, env.run)?;
        if !wish.came(&*cu.c.look()?) {
            self.wish = Some(wish);
            return Ok(false);
        }
        let Some(Op { w: Work::Groups(g), mem, .. }) = pipe.ops.first_mut() else { return Ok(false) };
        if g.spilled() {
            return Ok(false);
        }
        let was = (std::mem::replace(g, Groups::new()), std::mem::take(mem), env.run.count.docs, env.run.count.keys);
        if env.run.on_disk && env.reader().is_none() {
            pipe.may_spill();
        }
        let mut other = self.start.take().unwrap_or_else(|| cu.again());
        (env.run.count.docs, env.run.count.keys) = (docs, keys);
        by_columns(&mut other, pipe, env)?;
        env.run.columns.wish = None;
        if other.done {
            (cu.done, self.came) = (true, true);
            return Ok(true);
        }
        if let Some(Op { w: Work::Groups(g), mem, .. }) = pipe.ops.first_mut() {
            (*g, *mem, env.run.count.docs, env.run.count.keys) = was;
        }
        Ok(false)
    }
}
/// Groups what a scan of the whole collection finds. False: it can't be done.
pub(super) fn grouped_by_scan(cu: &Cursor, names: &[String], (key, accs): (&Key, &[AccDef]), g: &mut Groups, way: &mut gather::Way, mem: &mut Mem, env: &mut Env) -> Res<bool> {
    cu.over_columns(env.db, env.run, names, &mut |p, part, run| {
        let mut rids = Vec::with_capacity(gather::BATCH + 64);
        gather::group(p.s, key, accs, g, way, mem, &mut |f| {
            for at in part.clone().step_by(gather::BATCH) {
                let end = part.end.min(at + gather::BATCH);
                if p.all(at, end) {
                    run.count.docs += (end - at) as u64;
                    f(gather::Rows::Span(at, end - at))?;
                    continue;
                }
                rids.clear();
                run.count.docs += p.list(at, end, &mut rids)?;
                f(gather::Rows::List(&rids))?;
            }
            Ok(())
        })
    })
}
/// The same for the documents that an index finds by its keys alone. False: it can't be done.
pub(super) fn grouped_by_index(cu: &Cursor, names: &[String], (key, accs): (&Key, &[AccDef]), g: &mut Groups, way: &mut gather::Way, mem: &mut Mem, env: &mut Env) -> Res<bool> {
    /// Keys to read under one lock.
    const PART: usize = 1 << 13;
    let (mut at, mut rids) = (Some((0, vec![])), vec![]);
    let can = cu.records(&*cu.c.look()?, env.run, &mut Some((0, vec![])), 0, &mut rids);
    let Some(n) = (if can { cu.tally(env.run)? } else { None }) else { return Ok(false) };
    if !crate::storage::cols::prepare(&cu.c, env.db, names, names.len(), Reads::Some(n as usize), env.run)? {
        return Ok(false);
    }
    env.run.count.keys -= n as u64;
    let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
    while at.is_some() {
        rids.clear();
        let d = cu.c.look()?;
        let Some(s) = d.cols.view(&d, &env.db.log, &names) else { return Ok(false) };
        if !cu.records(&d, env.run, &mut at, PART, &mut rids) || !rids.iter().all(|r| s.there(*r as usize)) {
            return Ok(false);
        }
        if !gather::group(&s, key, accs, g, way, mem, &mut |f| rids.chunks(gather::BATCH).try_for_each(|l| f(gather::Rows::List(l))))? {
            return Ok(false);
        }
        env.run.count.docs += rids.len() as u64;
        drop(s);
        drop(d);
        env.run.tick(rids.len() as i64 / 4)?;
    }
    Ok(true)
}

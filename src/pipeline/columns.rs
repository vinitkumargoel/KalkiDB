//! A pipeline that begins with a $group takes what it reads from columns, when they are there or worth making.
mod crowd;
mod facet;

use crate::base::{err::*, work::Mem};
use crate::engine::exec::{Cursor, Run};
use crate::language::{acc::{self, AccDef}, expr::Ex};
use crate::storage::cols::{self, Reads};
use crate::types::bson::*;
use crate::pipeline::{env::Env, gather::{self, BATCH, Feed, Rows}, groups::{Groups, Key}, pipe::{Op, Pipe, Work}, stage::Stage, stages::unwind::Unwind};

/// Which stage is the $group that columns could do: the first, or the second if what comes first only unwinds a list for it.
fn head(ops: &[Op]) -> Option<usize> {
    match ops {
        [Op { w: Work::Groups(_), .. }, ..] => Some(0),
        [Op { s: Stage::Unwind(Unwind { index: None, keep: false, .. }), .. }, Op { w: Work::Groups(_), .. }, ..] => Some(1),
        _ => None,
    }
}
/// Has the $group that comes first take what it reads from columns, instead of the documents. If that can't be done, or not to
/// the end, nothing has happened.
pub(super) fn by_columns(cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env) -> Res<()> {
    if let Some(Op { s: Stage::Facet(names), w: Work::Facet(pipes), .. }) = pipe.ops.first_mut() {
        return facet::by_columns(cu, names, pipes, env);
    }
    let Some(at) = head(&pipe.ops) else { return Ok(()) };
    // two of them that only count different pairs are done as one
    if at == 0
        && let [Op { s: Stage::Group(key, accs), w: Work::Groups(first), .. }, Op { s: Stage::Group(k, a), w: Work::Groups(g), mem, .. }, ..] = &mut pipe.ops[..]
        && first.list.is_empty()
        && gather::Pairs::fits(key, accs, (k, a))
    {
        gathered(cu, (key, accs), Some((k, a)), None, g, mem, env)?;
        if cu.done || env.run.columns.wish.is_some() {
            return Ok(());
        }
    }
    if at == 0 {
        crowd::by_columns(cu, pipe, env)?;
        if cu.done || env.run.columns.wish.is_some() {
            return Ok(());
        }
    }
    let (before, rest) = pipe.ops.split_at_mut(at);
    let Some(Op { s: Stage::Group(key, accs), w: Work::Groups(g), mem, .. }) = rest.first_mut() else { return Ok(()) };
    let list = before.first().and_then(|o| if let Stage::Unwind(u) = &o.s { Some(&u.path.s[..]) } else { None });
    gathered(cu, (key, accs), None, list, g, mem, env)
}
/// What takes rows of columns in.
trait Takes {
    /// Takes in what `feed` gives, in the same order as the documents would come. `doc` has the documents of these rows. False: it can't be done.
    fn take<'d>(&mut self, s: &cols::Store, doc: &dyn Fn(u32) -> Option<&'d [u8]>, feed: &mut Feed) -> Res<bool>;
    /// How many rows it has taken in.
    fn rows(&self) -> usize;
}
/// What takes them into groups.
struct Intake<'a> {
    key: &'a Key,
    accs: &'a [AccDef],
    /// Another $group that counts the groups of the first.
    then: Option<(&'a Key, &'a [AccDef])>,
    /// The list whose items are to be taken in place of the documents, and the fields beside it that are asked for.
    list: Option<(&'a str, Vec<String>)>,
    g: &'a mut Groups,
    mem: &'a mut Mem,
    way: gather::Way,
    pairs: gather::Pairs,
}
impl<'a> Intake<'a> {
    fn new(cu: &Cursor, (key, accs): (&'a Key, &'a [AccDef]), then: Option<(&'a Key, &'a [AccDef])>, list: Option<&'a str>, g: &'a mut Groups, mem: &'a mut Mem) -> Intake<'a> {
        let others = |l: &str| gather::fields(key, accs).unwrap_or_default().into_iter().filter(|n| cols::beside(l, n)).collect();
        Intake { key, accs, then, list: list.map(|l| (l, others(l))), g, mem, way: gather::Way::new(cu.fills()), pairs: gather::Pairs::default() }
    }
    /// All rows have come.
    fn end(self) -> Res<()> {
        let Intake { accs, then, g, mem, mut way, pairs, .. } = self;
        match then {
            Some((_, accs)) => mem.grow(pairs.end(accs, g)),
            None => {
                let grew = way.end(accs, g);
                mem.grow(grew - way.held as isize)
            }
        }
    }
}
impl Takes for Intake<'_> {
    fn rows(&self) -> usize {
        self.way.rows + self.pairs.rows
    }
    fn take<'d>(&mut self, s: &cols::Store, _: &dyn Fn(u32) -> Option<&'d [u8]>, feed: &mut Feed) -> Res<bool> {
        let (key, accs) = (self.key, self.accs);
        if let Some(then) = self.then {
            return self.pairs.take(s.all(), key, accs, then, self.g, self.mem, feed);
        }
        let Some((list, others)) = &self.list else { return gather::group(s.all(), key, accs, self.g, &mut self.way, self.mem, feed) };
        let Some(t) = s.unwound(list) else { return Ok(false) };
        if others.is_empty() {
            return gather::group(t, key, accs, self.g, &mut self.way, self.mem, &mut |f| feed(&mut |rows| items(&t, rows, f)));
        }
        let (mut all, mut n) = (vec![], 0);
        feed(&mut |rows| {
            rows.each(|r| {
                n += t.items(r).len();
                all.push(r as u32);
            });
            Ok(())
        })?;
        let Some(wide) = cols::Wide::new(&t, others, &all) else { return Ok(false) };
        let held = (wide.held(n) + all.capacity() * 4) as isize;
        self.mem.grow(held)?;
        let done = gather::group(t.with(&wide), key, accs, self.g, &mut self.way, self.mem, &mut |f| all.chunks(BATCH).try_for_each(|l| items(&t, Rows::List(l), f)));
        self.mem.grow(-held)?;
        done
    }
}
/// Gives the items that these rows have in their lists, some at a time.
fn items(t: &cols::Table, rows: Rows, f: &mut dyn FnMut(Rows) -> Res<()>) -> Res<()> {
    if let Rows::Span(from, n) = rows
        && let Some((from, n)) = t.span(from, n)
    {
        return (from..from + n).step_by(BATCH).try_for_each(|i| f(Rows::Span(i, BATCH.min(from + n - i))));
    }
    let mut at = Vec::with_capacity(2 * BATCH);
    let mut one = |row: usize| -> Res<()> {
        at.extend(t.items(row));
        if at.len() >= BATCH {
            at.chunks(BATCH).try_for_each(|l| f(Rows::List(l)))?;
            at.clear();
        }
        Ok(())
    };
    match rows {
        Rows::Span(from, n) => (from..from + n).try_for_each(&mut one)?,
        Rows::List(l) => l.iter().try_for_each(|r| one(*r as usize))?,
    }
    f(Rows::List(&at))
}
/// What is to be read from columns.
#[derive(Default)]
struct Wants {
    /// The fields whose values are needed. After `plan` also those of the filter.
    names: Vec<String>,
    /// The documents may come in any order.
    any_order: bool,
    /// An index that stands in for the documents could not tell all that is asked.
    deep: bool,
    /// Columns are nearly sure to be faster.
    sure: bool,
    /// How many pipelines besides the first want something of each document, which takes that much longer to read.
    more: usize,
    /// What else tells this query from others.
    says: String,
}
/// What a $group needs of the columns, or of those of a list's items. None: they don't do for it.
fn wants(cu: &Cursor, (key, accs): (&Key, &[AccDef]), list: Option<&str>) -> Option<Wants> {
    let mut names = gather::fields(key, accs)?;
    if let Some(l) = list {
        // (an index that has the items has none of what they belong together with)
        names = names.iter().map(|n| cols::in_list(l, n).or_else(|| cols::beside(l, n).then(|| n.clone()))).collect::<Option<Vec<_>>>().filter(|_| !cu.fills())?;
    }
    // A field in a document that is missing in it as a whole would need more care, but to add up or compare such fields as they are does
    // not: null and nothing count alike there.
    let dotted = |deps: &dyn Fn(&mut Vec<String>) -> bool| {
        let mut o = vec![];
        !deps(&mut o) || o.iter().any(|n| n.contains('.'))
    };
    let deep = cu.fills() && (dotted(&|o| key.deps(o)) || accs.iter().any(|a| !matches!(a.arg, Ex::Path(None, _)) && dotted(&|o| a.deps(o))));
    let (Key::Ex(by) | Key::Bucket(by, ..) | Key::Field(_, by)) = key;
    let args: Vec<_> = accs.iter().map(|a| (a.op, &a.arg)).collect();
    Some(Wants {
        names,
        // where an index is left aside, documents come in another order: not for $first or $push
        any_order: accs.iter().all(|a| matches!(a.op, acc::Op::Sum | acc::Op::Avg | acc::Op::Min | acc::Op::Max)),
        deep,
        sure: gather::easy(key, accs),
        more: 0,
        says: format!("{:?}{by:?}{args:?}{list:?}", std::mem::discriminant(key)),
    })
}
/// Can this cursor's documents be had from columns at all?
fn able(cu: &Cursor) -> bool {
    !cols::parted(&cu.q.filter) && !cols::fickle(&cu.q.filter) && !cols::off()
}
/// See `by_columns`. With `then`, the groups are those of that $group.
fn gathered(cu: &mut Cursor, of: (&Key, &[AccDef]), then: Option<(&Key, &[AccDef])>, list: Option<&str>, g: &mut Groups, mem: &mut Mem, env: &mut Env) -> Res<()> {
    if !g.list.is_empty() || !able(cu) {
        return Ok(());
    }
    let Some(mut w) = wants(cu, of, list).filter(|w| !w.names.is_empty()) else { return Ok(()) };
    w.sure |= then.is_some();
    w.says.push(if then.is_some() { '2' } else { '1' });
    let mut t = Intake::new(cu, of, then, list, g, mem);
    match read(cu, w, &mut t, env)? {
        Some(true) => t.end()?,
        Some(false) => {
            *g = Groups::new();
            mem.set(0)?;
        }
        None => {}
    }
    Ok(())
}
/// Has `t` take in what the cursor finds. None: nothing has happened. False: it could not be done to the end, and what `t` has is of no
/// use. True: it has all, and the cursor is done.
fn read(cu: &mut Cursor, w: Wants, t: &mut dyn Takes, env: &mut Env) -> Res<Option<bool>> {
    let Wants { mut names, any_order, deep, sure, more, says } = w;
    let (docs, keys) = (env.run.count.docs, env.run.count.keys);
    let scan = cu.places(env.run)?.is_some();
    let whole = scan || any_order && !deep && cu.broad(env.run, &names)?;
    let query = |cu: &Cursor| hash_secret(0, format!("{says}{:?}{whole}", cu.q.filter).as_bytes());
    if cu.c.look()?.cols.vain.has(|| query(cu)) {
        return Ok(None);
    }
    if whole {
        let values = names.len();
        cols::fields(&cu.q.filter, &mut names);
        // An index reads fewer documents. But to take what is asked for out of its keys, one by one, takes about as long as to scan
        // so many documents for each: a few of these reports pay for the columns.
        const KEY: usize = 8;
        let each = if scan || cu.records(&*cu.c.look()?, env.run, &mut Some((0, vec![])), 0, &mut vec![]) { 1 } else { KEY };
        let reads = if scan { Reads::All } else { cu.tally(env.run)?.map_or(Reads::All, |n| Reads::Some(n as usize * each * (1 + more))) };
        env.run.count.keys = keys;
        if !cols::prepare(&cu.c, env.db, &names, values, reads, env.run)? {
            if let Some(w) = &mut env.run.columns.wish {
                w.sure = sure;
            }
            return Ok(None);
        }
    }
    match if whole { by_scan(cu, &names, t, env) } else { by_index(cu, &names, 1 + more, t, env) } {
        Ok(true) => {
            cu.done = true;
            Ok(Some(true))
        }
        Err(e) if matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED) => Err(e),
        // the usual way finds the error that comes first, if it was one
        _ => {
            (env.run.count.docs, env.run.count.keys) = (docs, keys);
            // (in a snapshot it may be that others have written meanwhile, which says nothing about the next time)
            if t.rows() > 0 && env.run.view.is_none() {
                cu.c.look()?.cols.vain.add(query(cu));
            }
            Ok(Some(false))
        }
    }
}
/// A $group that reads the documents while its columns are still being made.
pub(super) struct Soon {
    pub(super) wish: Option<cols::Wish>,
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
        let wish = run.columns.wish.take().filter(|_| !cu.done && head(&pipe.ops).is_some());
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
        let Some(mut wish) = self.wish.take().filter(|_| !cu.done && cols::early(done, all)) else { return Ok(false) };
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
        if let Op { w: Work::Groups(g), mem, .. } = &mut pipe.ops[at] {
            (*g, *mem, env.run.count.docs, env.run.count.keys) = was;
        }
        Ok(false)
    }
}
/// Takes in what a scan of the whole collection finds. False: it can't be done.
fn by_scan(cu: &Cursor, names: &[String], t: &mut dyn Takes, env: &mut Env) -> Res<bool> {
    cu.over_columns(env.db, env.run, names, &mut |p, part, run| {
        let mut rids = Vec::with_capacity(BATCH + 64);
        t.take(p.s, &|r| p.doc(r), &mut |f| {
            for at in part.clone().step_by(BATCH) {
                let end = part.end.min(at + BATCH);
                if p.all(at, end) {
                    run.count.docs += (end - at) as u64;
                    f(Rows::Span(at, end - at))?;
                    continue;
                }
                rids.clear();
                run.count.docs += p.list(at, end, &mut rids)?;
                f(Rows::List(&rids))?;
            }
            Ok(())
        })
    })
}
/// The same for the documents that an index finds by its keys alone. To read these costs as much as so many `times`. False: it can't be done.
fn by_index(cu: &Cursor, names: &[String], times: usize, t: &mut dyn Takes, env: &mut Env) -> Res<bool> {
    /// Keys to read under one lock.
    const PART: usize = 1 << 13;
    let (mut at, mut rids) = (Some((0, vec![])), vec![]);
    let can = cu.records(&*cu.c.look()?, env.run, &mut Some((0, vec![])), 0, &mut rids);
    let Some(n) = (if can { cu.tally(env.run)? } else { None }) else { return Ok(false) };
    if !cols::prepare(&cu.c, env.db, names, names.len(), Reads::Some(n as usize * times), env.run)? {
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
        if !t.take(&s, &|r| d.doc(&env.db.log, r), &mut |f| rids.chunks(BATCH).try_for_each(|l| f(Rows::List(l))))? {
            return Ok(false);
        }
        env.run.count.docs += rids.len() as u64;
        drop(s);
        drop(d);
        env.run.tick(rids.len() as i64 / 4)?;
    }
    Ok(true)
}

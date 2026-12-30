//! A $group with very many groups, of which the next stage wants few, over columns: see `gather::Crowd`.
use crate::base::{err::*, work::Mem};
use crate::engine::exec::Cursor;
use crate::language::acc::AccDef;
use crate::storage::cols;
use crate::pipeline::{env::Env, gather::{Crowd, Feed, Then}, groups::{Groups, Key}, pipe::{Op, Pipe, Work, most}, stage::Stage};
use super::{Takes, able, facet::TOP, read, wants};

struct Intake<'a> {
    of: (&'a Key, &'a [AccDef]),
    g: &'a mut Groups,
    mem: &'a mut Mem,
    crowd: Crowd,
}
impl Takes for Intake<'_> {
    fn rows(&self) -> usize {
        self.crowd.rows
    }
    fn take<'d>(&mut self, s: &cols::Store, _: &dyn Fn(u32) -> Option<&'d [u8]>, feed: &mut Feed) -> Res<bool> {
        self.crowd.take(s.all(), self.of.0, self.of.1, self.g, self.mem, feed)
    }
}
/// Does the first $group and, if that one looks at counts only, the second. If it can't be done, nothing has happened.
pub(super) fn by_columns(cu: &mut Cursor, pipe: &mut Pipe, env: &mut Env) -> Res<()> {
    let [Op { s: Stage::Group(key, accs), w: Work::Groups(first), mem, .. }, rest @ ..] = &mut pipe.ops[..] else { return Ok(()) };
    if !first.list.is_empty() || cu.fills() || !able(cu, env.run) {
        return Ok(());
    }
    let limit = most(&rest.iter().skip(1).take(2).map(|o| o.s.clone()).collect::<Vec<_>>());
    let (then, g, mem) = match rest {
        [Op { s: Stage::Sort(by), .. }, ..] if (1..=TOP).contains(&limit) => {
            let (path, down) = &by[0];
            let by = accs.iter().position(|a| *a.name == *path.s);
            if by.is_none() && path.s != "_id" {
                return Ok(());
            }
            (Then::Best { by, down: *down, most: limit }, first, mem)
        }
        [Op { s: Stage::Group(k, a), w: Work::Groups(g), mem, .. }, ..] => (Then::Counts(k, a), g, mem),
        _ => return Ok(()),
    };
    if !Crowd::fits(key, accs, then) {
        return Ok(());
    }
    let Some(mut w) = wants(cu, (key, accs), None) else { return Ok(()) };
    w.sure = true;
    w.says.push('3');
    let count = (env.run.count.docs, env.run.count.keys);
    let mut t = Intake { of: (key, accs), g, mem, crowd: Crowd::default() };
    let Some(mut done) = read(cu, w, &mut t, env)? else { return Ok(()) };
    let Intake { g, mem, crowd, .. } = t;
    if done {
        done = match crowd.end(accs, then, g, mem) {
            Err(e) if matches!(e.code, OFFLOAD | TIMEOUT | INTERRUPTED) => return Err(e),
            // the usual way finds the error that comes first
            r => r.unwrap_or(false),
        };
    }
    if !done {
        cu.done = false;
        (env.run.count.docs, env.run.count.keys) = count;
        *g = Groups::new();
        mem.set(0)?;
    }
    Ok(())
}

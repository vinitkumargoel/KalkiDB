//! A $group by a whole number, such as a customer's, that may have very many groups, of which the next stage wants only a few or only
//! what their counts are.
use crate::base::{err::*, work::{self, Mem}};
use crate::language::{acc::{AccDef, Op, St}, expr::{Ctx, Ex}};
use crate::pipeline::{gather::{Feed, From, Rows, SPACE, add, leaders::{leaders, order}, named}, groups::{Groups, Key}};
use crate::storage::cols::Table;
use crate::types::{bson::*, sum::Sum};
use std::collections::HashMap;

/// What comes after the $group.
#[derive(Clone, Copy)]
pub enum Then<'a> {
    /// Another one, which looks at counts only.
    Counts(&'a Key, &'a [AccDef]),
    /// A $sort that wants so many of the groups. By which accumulator it sorts first, or by the _id, and if the greatest come first.
    Best { by: Option<usize>, down: bool, most: usize },
}
/// The groups have a number each, in the order they came, and what they add up lies in lists. To make them, with their ids, a place
/// by hash and a document, takes several times as long as to go through the rows.
#[derive(Default)]
pub struct Crowd {
    /// For each key from `least` on the number of its group and 1, or 0.
    at: Vec<u32>,
    least: i64,
    long: bool,
    keys: Vec<i64>,
    count: Vec<u64>,
    /// For each accumulator that is no count.
    sums: Vec<Vec<Sum>>,
    held: usize,
    pub rows: usize,
}
/// The number that is added for each document, if it is always the same one, and whether it is a long.
fn fixed(a: &AccDef) -> Option<(i64, bool)> {
    match &a.arg {
        Ex::Const(v) if a.op == Op::Sum && matches!(v.t, I32 | I64) => Some((v.el().as_i64()?, v.t == I64)),
        _ => None,
    }
}
fn bare(e: &Ex) -> bool {
    matches!(e, Ex::Path(None, _))
}
impl Crowd {
    pub fn fits(key: &Key, accs: &[AccDef], then: Then) -> bool {
        let Key::Ex(k) = key else { return false };
        let sums = |a: &AccDef| fixed(a).is_some() || matches!(a.op, Op::Sum | Op::Avg) && bare(&a.arg);
        bare(k) && match then {
            Then::Best { .. } => accs.iter().all(sums),
            Then::Counts(key, then) => {
                let mut o = vec![];
                let ok = |a: &AccDef| match a.op {
                    Op::Sum | Op::Avg | Op::Min | Op::Max => bare(&a.arg) || matches!(&a.arg, Ex::Const(v) if matches!(v.t, I32 | I64)),
                    _ => false,
                };
                accs.iter().all(|a| fixed(a).is_some())
                    && key.ex().steady()
                    && key.deps(&mut o)
                    && then.iter().all(|a| ok(a) && a.sort.is_empty() && a.deps(&mut o))
                    && o.iter().all(|n| accs.iter().any(|a| a.name == **n))
            }
        }
    }
    /// Takes rows in. False: it can't be done.
    pub fn take(&mut self, s: Table, key: &Key, accs: &[AccDef], g: &mut Groups, mem: &mut Mem, feed: &mut Feed) -> Res<bool> {
        work::check()?;
        let Some(f) = s.field(&named(key.ex())[0]) else { return Ok(false) };
        let (Some((keys, long)), Some((lo, hi))) = (f.wholes(), f.range()) else { return Ok(false) };
        if self.at.is_empty() {
            let n = hi as i128 - lo as i128;
            if n >= SPACE.min(4 * s.rows()) as i128 {
                return Ok(false);
            }
            // new ones are mostly greater
            (self.least, self.long, self.at) = (lo, long, vec![0; n as usize + n as usize / 8 + 1024]);
        }
        if long != self.long || lo < self.least || hi as i128 - self.least as i128 >= self.at.len() as i128 {
            return Ok(false);
        }
        let mut from = vec![];
        for (k, a) in accs.iter().enumerate().filter(|a| fixed(a.1).is_none()) {
            let Some(f) = s.field(&named(&a.arg)[0]).filter(|f| f.reals().is_some() || f.wholes().is_some()) else { return Ok(false) };
            from.push((k, From::Field(f)));
        }
        self.sums.resize_with(accs.len(), Vec::new);
        let (mut gs, mut reals, mut over) = (vec![], vec![], false);
        feed(&mut |rows| {
            if over || rows.len() == 0 {
                return Ok(());
            }
            work::spend(rows.len() / 32 * (1 + from.len()))?;
            self.number(rows, keys, &mut gs);
            for (k, f) in &from {
                let t = &mut self.sums[*k];
                t.resize(self.keys.len(), Sum::ZERO);
                add(f, None, rows, &gs, &mut reals, t);
            }
            self.rows += rows.len();
            let held = self.at.capacity() * 4 + self.keys.capacity() * 16 + self.sums.iter().map(|t| t.capacity() * std::mem::size_of::<Sum>()).sum::<usize>();
            mem.grow(held as isize - std::mem::replace(&mut self.held, held) as isize)?;
            over |= g.full(mem);
            Ok(())
        })?;
        Ok(!over)
    }
    /// Finds the group of each row, and counts these.
    #[inline(never)]
    fn number(&mut self, rows: Rows, keys: &[u64], gs: &mut Vec<u32>) {
        let (at, count, least) = (&mut self.at[..], &mut self.count, self.least);
        rows.copy(keys, gs, |k| {
            let i = &mut at[(k as i64).wrapping_sub(least) as usize];
            if *i == 0 {
                self.keys.push(k as i64);
                count.push(0);
                *i = count.len() as u32;
            }
            count[*i as usize - 1] += 1;
            *i - 1
        });
    }
    /// Makes the groups that are wanted: some of this $group, or those of the one after it. False: it can't be done, and `g` is of no use.
    pub fn end(self, accs: &[AccDef], then: Then, g: &mut Groups, mem: &mut Mem) -> Res<bool> {
        mem.grow(-(self.held as isize))?;
        match then {
            Then::Counts(key, then) => self.counts(accs, key, then, g, mem),
            Then::Best { by, down, most } => self.best(accs, by, down, most, g, mem),
        }
    }
    fn best(self, accs: &[AccDef], by: Option<usize>, down: bool, most: usize, g: &mut Groups, mem: &mut Mem) -> Res<bool> {
        let n = self.keys.len();
        let of: Vec<i64> = match by.map(|k| (&accs[k], &self.sums[k])) {
            None => self.keys.clone(),
            Some((a, t)) => match fixed(a) {
                Some((x, _)) => {
                    let all = self.count.iter().map(|n| i64::try_from(x as i128 * *n as i128).ok());
                    let Some(l) = all.collect::<Option<_>>() else { return Ok(false) };
                    l
                }
                None if a.op == Op::Avg => t.iter().map(|s| order(s.mean(a.slots).el().as_f64())).collect(),
                None => t.iter().map(|s| order(s.f64())).collect(),
            },
        };
        let wanted = leaders(std::iter::once(Rows::Span(0, n)), down, most, |i| of[i]).unwrap_or_else(|| (0..n as u32).collect());
        for i in wanted {
            let i = i as usize;
            let id = if self.long { V::i64(self.keys[i]) } else { V::int(self.keys[i]) };
            let (at, grew) = g.place(Some(id), accs);
            mem.grow(grew)?;
            for (k, a) in accs.iter().enumerate() {
                let St::Sum(s) = &mut g.list[at].st[k] else { return Ok(false) };
                match fixed(a) {
                    Some((x, long)) => s.add_times(x, long, self.count[i]),
                    None => *s = self.sums[k][i].clone(),
                }
            }
        }
        Ok(true)
    }
    fn counts(self, accs: &[AccDef], key: &Key, then: &[AccDef], g: &mut Groups, mem: &mut Mem) -> Res<bool> {
        // groups with the same count look the same to what comes after: how many there are, in the order they came
        let (mut find, mut each): (HashMap<u64, usize>, Vec<(u64, u64)>) = Default::default();
        let mut low = vec![usize::MAX; 1 << 12];
        for n in &self.count {
            let new = each.len();
            let i = match low.get_mut(*n as usize) {
                Some(i) => {
                    *i = (*i).min(new);
                    *i
                }
                None => *find.entry(*n).or_insert(new),
            };
            if i == new {
                each.push((*n, 0));
            }
            each[i].1 += 1;
        }
        for (n, times) in each {
            let mut d = vec![];
            let o = d.begin();
            for a in accs {
                let (Some((x, long)), mut s) = (fixed(a), Sum::ZERO) else { return Ok(false) };
                s.add_times(x, long, n);
                let v = s.total();
                d.raw(v.t, a.name.as_bytes(), &v.b);
            }
            d.end(o);
            work::spend(8)?;
            let c = Ctx::new(&d);
            let (at, mut grew) = g.place(Some(key.of(&c)?), then);
            for (a, st) in then.iter().zip(&mut g.list[at].st) {
                let v = a.arg.eval(&c)?;
                match st {
                    St::Sum(s) => {
                        let (I32 | I64, Some(x)) = (v.t, v.el().as_i64()) else { return Ok(false) };
                        s.add_times(x, v.t == I64, times);
                        // (or else the order would matter)
                        if !s.exact() {
                            return Ok(false);
                        }
                    }
                    _ => grew += a.take(st, || Ok(v), EMPTY)?,
                }
            }
            mem.grow(grew)?;
        }
        Ok(true)
    }
}

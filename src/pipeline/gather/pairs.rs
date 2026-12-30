//! Two $group in a row that only count different pairs, done as one.
use crate::base::{err::*, work::{self, Mem}};
use crate::language::{acc::{AccDef, Op}, expr::{Ctx, Ex}};
use crate::pipeline::{gather::{Count, Feed, SPACE, kinds::{Kinds, Memo}, named, times}, groups::{Groups, Key}};
use crate::storage::cols::Table;
use crate::types::bson::*;

/// For a $group that only makes pairs, such as of a month and a customer, and one after it that counts them by a part of them: how many
/// different ones there are is told from one bit for each pair, without making the groups of the first.
#[derive(Default)]
pub struct Pairs {
    key: Memo,
    /// What the keys of the first are without the field of whole numbers, and for each its group in the second.
    parts: Option<Groups>,
    of: Vec<usize>,
    /// For each of these which numbers were met, from `least` on, and how many.
    met: Vec<(Vec<u64>, u64)>,
    least: i64,
    /// Words for the numbers of one part.
    words: usize,
    /// The bytes of these bits.
    held: usize,
    pub rows: usize,
}
/// Bytes for the bits of all pairs.
const BITS: usize = 32 << 20;
/// The fields of a first key that are taken as they are and for nothing else, so that they might hold whole numbers.
fn alone(key: &Key) -> Vec<(&[u8], String)> {
    let Key::Ex(Ex::Obj(v)) = key else { return vec![] };
    let names: Vec<Vec<String>> = v.iter().map(|x| named(&x.1)).collect();
    let once = |i: usize| matches!(v[i].1, Ex::Path(None, _)) && names.iter().enumerate().all(|(j, n)| i == j || !n.contains(&names[i][0]));
    (0..v.len()).filter(|i| once(*i)).map(|i| (&v[i].0[..], names[i][0].clone())).collect()
}
/// Does it give equal values for equal ones? 1 and 1.0 are the same part of a key, and which of them stands for both can differ between
/// pairs, but $type for one tells them apart.
fn alike(e: &Ex) -> bool {
    match e {
        Ex::Const(_) | Ex::Path(None, _) => true,
        Ex::Obj(v) => v.iter().all(|x| alike(&x.1)),
        _ => false,
    }
}
/// Which field that could be: one that the second $group does not look at.
fn wide<'a>(key: &'a Key, accs: &[AccDef], then: (&Key, &[AccDef])) -> Vec<(&'a [u8], String)> {
    let mut o = vec![];
    let ints = |a: &AccDef| a.op == Op::Sum && matches!(&a.arg, Ex::Const(v) if matches!(v.t, I32 | I64));
    if !accs.is_empty() || matches!(then.0, Key::Bucket(..)) || !alike(then.0.ex()) || !then.0.deps(&mut o) || !then.1.iter().all(ints) {
        return vec![];
    }
    // it looks at parts of the first key and nothing else
    let Some(o) = o.iter().map(|p| p.strip_prefix("_id.").map(|p| p.split('.').next().unwrap().as_bytes().to_vec())).collect::<Option<Vec<_>>>() else { return vec![] };
    alone(key).into_iter().filter(|x| !o.iter().any(|p| p == x.0)).collect()
}
impl Pairs {
    pub fn fits(key: &Key, accs: &[AccDef], then: (&Key, &[AccDef])) -> bool {
        !wide(key, accs, then).is_empty()
    }
    /// Takes rows in, as `group` does. The groups of the second are complete only after `end`.
    pub fn take(&mut self, s: Table, key: &Key, accs: &[AccDef], then: (&Key, &[AccDef]), g: &mut Groups, mem: &mut Mem, feed: &mut Feed) -> Res<bool> {
        work::check()?;
        // of several fields the one with the most different numbers
        let span = |n: &str| s.field(n).and_then(|f| f.wholes().zip(f.range())).map(|((v, _), (lo, hi))| (hi as i128 - lo as i128, lo, hi, v));
        let best = wide(key, accs, then).into_iter().filter_map(|(_, n)| span(&n).map(|x| (x.0, x, n))).max_by_key(|x| x.0);
        let Some((_, (n, lo, hi, vals), name)) = best else { return Ok(false) };
        if self.words == 0 {
            if n > SPACE.min(16 * s.rows()) as i128 {
                return Ok(false);
            }
            // new ones are mostly greater
            (self.least, self.words) = (lo, (n as usize + n as usize / 8) / 64 + 16);
        }
        if lo < self.least || hi as i128 - self.least as i128 >= self.words as i128 * 64 {
            return Ok(false);
        }
        let Some(mut kinds) = Kinds::but(key.ex(), s, std::mem::take(&mut self.key), None, Some(&name)) else { return Ok(false) };
        if kinds.many() {
            return Ok(false);
        }
        let (mut gs, mut over, mut grew, mut bits) = (vec![], false, 0, 0);
        feed(&mut |rows| {
            if over || rows.len() == 0 {
                return Ok(());
            }
            work::spend(rows.len() / 32)?;
            let (parts, of, met, words) = (self.parts.get_or_insert_with(Groups::new), &mut self.of, &mut self.met, self.words);
            kinds.each(rows, &mut gs, |k, row| {
                let v = key.of(&Ctx::new(&k.doc(row)))?.owned();
                let (at, n) = parts.place(Some(V::of(v.el())), &[]);
                if at < of.len() {
                    return Ok(at as u32);
                }
                grew += n;
                if parts.list.len() * words * 8 > BITS {
                    k.over = true;
                    return Ok(0);
                }
                let mut d = vec![];
                let o = d.begin();
                d.raw(v.t, b"_id", &v.b);
                d.end(o);
                let (i, n) = g.place(Some(then.0.of(&Ctx::new(&d))?), then.1);
                grew += n;
                bits += words * 8;
                of.push(i);
                met.push((vec![0; words], 0));
                Ok(at as u32)
            })?;
            self.rows += rows.len();
            over |= kinds.over;
            if over {
                return Ok(());
            }
            self.held += bits;
            mem.grow(std::mem::take(&mut grew) + std::mem::take(&mut bits) as isize)?;
            over |= g.full(mem);
            let least = self.least;
            rows.with(vals, &gs, |p, x| {
                let n = (x as i64).wrapping_sub(least) as usize;
                let (has, count) = &mut met[p as usize];
                let (w, bit) = (&mut has[n / 64], 1 << (n % 64));
                *count += (*w & bit == 0) as u64;
                *w |= bit;
            });
            Ok(())
        })?;
        self.key = kinds.memo();
        work::check()?;
        Ok(!over)
    }
    /// Gives the second its counts. The bits are of no more use, which `mem` has to be told.
    pub fn end(self, accs: &[AccDef], g: &mut Groups) -> isize {
        for (k, a) in accs.iter().enumerate() {
            let mut count = vec![Count::default(); g.list.len()];
            self.of.iter().zip(&self.met).for_each(|(i, m)| count[*i].n += m.1);
            times(&mut g.list, k, a, &count);
        }
        -(self.held as isize)
    }
}

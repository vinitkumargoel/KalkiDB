//! What a helper makes of some documents for a $group: their keys, and what the accumulators are to get. The stage then takes
//! that in as if it had read the documents itself, one after the other, down to the last digit of a sum.
use crate::language::{acc::{AccDef, Op, St}, expr::{Ctx, Ex}};
use crate::pipeline::groups::Key;
use crate::base::{err::*, hash::ByHash, work::Mem};
use crate::types::{bson::*, sum::Few};
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// What a part may hold. Documents that need more are for the stage itself.
const MOST: usize = 4 << 20;

/// Which accumulators have to see each value, in the order of the documents. For the others a part has one value for each
/// group. A sum changes sides for good when it meets something else than whole numbers, or large ones: the last digit of such
/// sums depends on the order.
#[derive(Clone)]
pub struct Listed(Arc<[AtomicBool]>);
impl Listed {
    pub fn new(accs: &[AccDef]) -> Listed {
        Listed(accs.iter().map(|a| AtomicBool::new(!matches!(a.op, Op::Sum | Op::Avg | Op::Min | Op::Max | Op::First | Op::Last))).collect())
    }
    fn get(&self, k: usize) -> bool {
        self.0[k].load(Relaxed)
    }
    fn set(&self, k: usize) {
        self.0[k].store(true, Relaxed);
    }
    /// Looks at a group that has taken documents itself.
    pub fn look(&self, states: &[St]) {
        for (k, s) in states.iter().enumerate() {
            if matches!(s, St::Sum(s) if !s.exact()) {
                self.set(k);
            }
        }
    }
}
/// A value among the bytes of a part.
#[derive(Clone, Copy)]
struct Val {
    t: u8,
    at: u32,
    len: u32,
}
enum Has {
    Sum(Few),
    /// The first, last, least or greatest.
    One(St),
    Listed,
}
#[derive(Default)]
pub struct Part {
    find: ByHash,
    /// The key of each group, and the next one with the same hash.
    ids: Vec<(Val, u32)>,
    /// What each group has for each accumulator, one group after the other.
    has: Vec<Has>,
    /// The group of each document, and the values for the accumulators that are listed, if any are.
    rows: Vec<u32>,
    list: Vec<Val>,
    bytes: Vec<u8>,
    /// Bytes that are held elsewhere.
    held: isize,
    listed: Vec<bool>,
    /// An accumulator turned out to be one that has to be listed.
    again: bool,
    mem: Mem,
    /// Documents, for a $count.
    pub count: i64,
    /// What was looked at for this.
    pub docs: u64,
}
fn odd<T>() -> Res<T> {
    err(INTERNAL_ERROR, "")
}
impl Part {
    /// Makes it empty, for these accumulators.
    pub fn clear(&mut self, l: Option<&Listed>) {
        self.find.clear();
        self.ids.clear();
        self.has.clear();
        self.rows.clear();
        self.list.clear();
        self.bytes.clear();
        self.listed.clear();
        self.listed.extend(l.iter().flat_map(|l| l.0.iter().map(|x| x.load(Relaxed))));
        (self.held, self.again, self.count, self.docs) = (0, false, 0, 0);
    }
    /// Is it worth another try after an error?
    pub fn again(&self) -> bool {
        self.again
    }
    /// Counts what it holds while it waits.
    pub fn full(&mut self) -> Res<()> {
        self.mem.set(self.bytes.len() + self.held.max(0) as usize + self.ids.len() * 64 + self.has.len() * size_of::<Has>() + self.list.len() * size_of::<Val>())
    }
    fn keep(&mut self, v: &V) -> Res<Val> {
        let at = self.bytes.len();
        if at + v.b.len() > MOST {
            return odd();
        }
        self.bytes.extend_from_slice(&v.b);
        Ok(Val { t: v.t, at: at as u32, len: v.b.len() as u32 })
    }
    fn el(&self, v: Val) -> El<'_> {
        El { t: v.t, key: b"", v: &self.bytes[v.at as usize..][..v.len as usize] }
    }
    fn group(&mut self, id: V) -> Res<usize> {
        let new = self.ids.len() as u32;
        let next = match self.find.entry(id.el().hash()) {
            Entry::Vacant(e) => {
                e.insert(new);
                u32::MAX
            }
            Entry::Occupied(mut e) => {
                let mut i = *e.get();
                while i != u32::MAX {
                    let (v, next) = self.ids[i as usize];
                    if (El { t: v.t, key: b"", v: &self.bytes[v.at as usize..][..v.len as usize] }).same(&id.el()) {
                        return Ok(i as usize);
                    }
                    i = next;
                }
                e.insert(new)
            }
        };
        let v = self.keep(&id)?;
        self.ids.push((v, next));
        Ok(new as usize)
    }
    /// Takes a document that comes to the stage by itself.
    #[inline(always)]
    pub(super) fn take(&mut self, key: &Key, accs: &[AccDef], all: &Listed, doc: &[u8]) -> Res<bool> {
        let c = Ctx::new(doc);
        let id = if self.begun() && matches!(key, Key::Ex(Ex::Const(_))) { None } else { Some(key.of(&c)?) };
        self.add(id, accs, all, |k| accs[k].arg.eval(&c))?;
        Ok(true)
    }
    /// Takes in a document: its key, or None when all have the same one and it is there already, and what each accumulator
    /// reads. After an error the part is of no use.
    #[inline]
    pub fn add<'v>(&mut self, id: Option<V>, accs: &[AccDef], all: &Listed, mut value: impl FnMut(usize) -> Res<V<'v>>) -> Res<()> {
        let g = match id {
            Some(id) => self.group(id)?,
            None => 0,
        };
        let from = g * accs.len();
        if from == self.has.len() {
            self.has.extend(accs.iter().zip(&self.listed).map(|(a, listed)| match a.op {
                _ if *listed => Has::Listed,
                Op::Sum | Op::Avg => Has::Sum(Few::default()),
                _ => Has::One(St::One(None)),
            }));
        }
        let mut lists = false;
        for (k, a) in accs.iter().enumerate() {
            match &mut self.has[from + k] {
                Has::Sum(s) => {
                    if !s.add(&value(k)?.el()) {
                        all.set(k);
                        self.again = true;
                        return odd();
                    }
                }
                Has::One(s) => {
                    self.held += a.take(s, || value(k), EMPTY)?;
                    if self.held > MOST as isize {
                        return odd();
                    }
                }
                Has::Listed => {
                    let v = self.keep(&value(k)?)?;
                    self.list.push(v);
                    lists = true;
                }
            }
        }
        if lists {
            self.rows.push(g as u32);
        }
        Ok(())
    }
    /// Is there a group already?
    pub fn begun(&self) -> bool {
        !self.ids.is_empty()
    }
    /// Can `give` be used, or has an accumulator become one that must be listed since?
    pub fn current(&self, all: &Listed) -> bool {
        self.listed.iter().enumerate().all(|(k, l)| *l == all.get(k))
    }
    /// Gives everything to a stage: `place` finds or makes a group, `states` are those of a group, and both tell what the
    /// memory grew by.
    pub fn give<G>(&self, accs: &[AccDef], all: &Listed, to: &mut G, place: impl Fn(&mut G, V) -> (usize, isize), states: impl Fn(&mut G, usize) -> &mut [St]) -> Res<isize> {
        let mut grew = 0;
        let mut at = Vec::with_capacity(self.ids.len());
        for (i, (id, _)) in self.ids.iter().enumerate() {
            let (g, new) = place(to, V::of(self.el(*id)));
            grew += new;
            at.push(g);
            for (k, ((a, s), has)) in accs.iter().zip(states(to, g)).zip(&self.has[i * accs.len()..]).enumerate() {
                match (has, s) {
                    (Has::Sum(f), St::Sum(s)) => {
                        s.join(f);
                        if !s.exact() {
                            all.set(k);
                        }
                    }
                    (Has::One(St::One(Some(v))), s) => grew += a.take(s, || Ok(V::of(v.el())), EMPTY)?,
                    _ => {}
                }
            }
        }
        let mut list = self.list.iter();
        for g in &self.rows {
            crate::base::work::spend(1)?;
            let states = states(to, at[*g as usize]);
            for (k, a) in accs.iter().enumerate().filter(|x| self.listed[x.0]) {
                let Some(v) = list.next() else { return Ok(grew) };
                grew += a.take(&mut states[k], || Ok(V::of(self.el(*v))), EMPTY)?;
            }
        }
        Ok(grew)
    }
}

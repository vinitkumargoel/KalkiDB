//! Leaves packed from keys in order: to build a tree at once, to write it into a file and to read it from there.
use super::{NONE, MAX_BYTES, Node, Keys, Tree, common};
use crate::base::work::Share;
use crate::storage::lazy::Table;
use std::sync::Arc;

/// Is a node as full as one that is packed gets, with one more key? `n` keys take `size` bytes with it, and it has `p` in common with
/// the first.
pub(super) fn full(n: usize, size: usize, p: usize) -> bool {
    n > 2 && size.saturating_sub(n * p) + 2 * (n - 1) > MAX_BYTES * 9 / 10
}
/// Packed leaves with keys in order, to become part of a tree.
#[derive(Default)]
pub struct Leaves {
    pub(super) nodes: Vec<Node>,
    /// What separates each leaf from the one before it, but for the first.
    pub(super) seps: Keys,
    pub(super) last: Vec<u8>,
    pub(super) len: usize,
    pub(super) bytes: usize,
    share: Share,
}
impl Leaves {
    pub(super) fn push(&mut self, n: Node, before: &[u8], first: &[u8]) {
        self.seps.push(if self.nodes.is_empty() { &[] } else { &first[..(common(before, first) + 1).min(first.len())] }, 0);
        self.nodes.push(n);
    }
    /// The first and the last key.
    pub fn ends(&self) -> Option<(Vec<u8>, Vec<u8>)> {
        self.nodes.first().map(|n| (n.full(0), self.last.clone()))
    }
    pub fn packed(self) -> impl Iterator<Item = Packed> {
        self.nodes.into_iter().map(|n| Packed(Arc::new(n)))
    }
}
/// Packs sorted, distinct keys.
pub fn leaves<'a>(keys: &mut dyn Iterator<Item = &'a [u8]>) -> Leaves {
    let mut l = Leaves::default();
    let (mut batch, mut size): (Vec<&[u8]>, usize) = (vec![], 0);
    let mut before: &[u8] = &[];
    let mut held = 0;
    let mut close = |batch: &mut Vec<&'a [u8]>, l: &mut Leaves| {
        let mut n = Node { leaf: true, prev: NONE, next: NONE, ..Default::default() };
        n.fill(batch.iter().copied());
        held += n.mem() + std::mem::size_of::<Node>();
        l.push(n, before, batch[0]);
        before = batch[batch.len() - 1];
        batch.clear();
    };
    for k in keys {
        l.len += 1;
        l.bytes += k.len();
        if batch.len() >= 2 && full(batch.len() + 1, size + k.len(), common(batch[0], k)) {
            close(&mut batch, &mut l);
            size = 0;
        }
        size += k.len();
        batch.push(k);
    }
    if !batch.is_empty() {
        close(&mut batch, &mut l);
    }
    l.last = before.to_vec();
    l.share.now(held);
    l
}
/// The same for keys that come one by one and don't stay.
#[derive(Default)]
pub struct Pack {
    out: Leaves,
    buf: Vec<u8>,
    ends: Vec<usize>,
    held: usize,
}
impl Pack {
    pub fn add(&mut self, k: &[u8]) {
        let n = self.ends.len();
        if n >= 2 && full(n + 1, self.buf.len() + k.len(), common(&self.buf[..self.ends[0]], k)) {
            self.close();
        }
        (self.out.len, self.out.bytes) = (self.out.len + 1, self.out.bytes + k.len());
        self.buf.extend_from_slice(k);
        self.ends.push(self.buf.len());
    }
    pub(super) fn close(&mut self) {
        let mut n = Node { leaf: true, prev: NONE, next: NONE, ..Default::default() };
        let key = |i: usize| &self.buf[if i == 0 { 0 } else { self.ends[i - 1] }..self.ends[i]];
        n.fill((0..self.ends.len()).map(key));
        self.held += n.mem() + std::mem::size_of::<Node>();
        let before = std::mem::replace(&mut self.out.last, key(self.ends.len() - 1).to_vec());
        self.out.push(n, &before, key(0));
        self.out.share.now(self.held);
        self.buf.clear();
        self.ends.clear();
    }
    pub fn done(mut self) -> Leaves {
        if !self.ends.is_empty() {
            self.close();
        }
        self.out
    }
}
/// A leaf that several threads may read.
#[derive(Clone)]
pub struct Packed(Arc<Node>);
impl Packed {
    pub fn first(&self) -> Vec<u8> {
        self.0.full(0)
    }
    pub fn last(&self) -> Vec<u8> {
        self.0.full(self.0.n() - 1)
    }
    pub fn mem(&self) -> usize {
        self.0.mem() + std::mem::size_of::<Node>()
    }
    /// What all its keys begin with, and what follows in each.
    pub fn keys(&self) -> (&[u8], impl ExactSizeIterator<Item = &[u8]>) {
        (&self.0.prefix, (0..self.0.n()).map(|i| self.0.tail(i)))
    }
}
/// Goes through the keys of leaves in order, and lets go of each leaf behind it.
pub struct Walk {
    left: std::vec::IntoIter<Packed>,
    at: Option<Packed>,
    i: usize,
}
impl Walk {
    /// Begins at the first key that is not below `from`.
    pub fn new(leaves: Vec<Packed>, from: Option<&[u8]>) -> Walk {
        let mut left = leaves.into_iter();
        let mut at = left.next();
        let mut i = 0;
        while let (Some(l), Some(from)) = (&at, from) {
            i = l.0.lower(from);
            if i < l.0.n() {
                break;
            }
            (at, i) = (left.next(), 0);
        }
        Walk { left, at, i }
    }
    /// Copies the next key into `out`. False: there is none.
    pub fn next(&mut self, out: &mut Vec<u8>) -> bool {
        let Some(l) = &self.at else { return false };
        out.clear();
        out.extend_from_slice(&l.0.prefix);
        out.extend_from_slice(l.0.tail(self.i));
        self.i += 1;
        if self.i == l.0.n() {
            (self.at, self.i) = (self.left.next(), 0);
        }
        true
    }
}
/// Makes a tree of what leaves() copied.
pub struct Loader {
    t: Tree,
    level: Keys,
    last: Vec<u8>,
}
impl Loader {
    pub fn new() -> Loader {
        Loader { t: Tree { nodes: Table::default(), ..Tree::default() }, level: Keys::default(), last: vec![] }
    }
    /// Takes in the leaves in `b`. `good` says which record ids to keep; the keys of others go into `bad`, for removing them from the
    /// finished tree. None: this is not what leaves() makes.
    pub fn add(&mut self, mut b: &[u8], good: impl Fn(u32) -> bool, bad: &mut Vec<Vec<u8>>) -> Option<()> {
        while !b.is_empty() {
            let mut num = || Some(u32::from_le_bytes(*b.split_off(..4)?.first_chunk()?) as usize);
            let (n, prefix, data) = (num()?, num()?, num()?);
            let ends: Vec<u16> = b.split_off(..2 * n)?.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect();
            let node = Node { leaf: true, prev: NONE, next: NONE, prefix: b.split_off(..prefix)?.to_vec(), ends, data: b.split_off(..data)?.to_vec() };
            let mut at = 0;
            for (i, e) in node.ends.iter().map(|e| *e as usize).enumerate() {
                // part of the id may be in the prefix
                let whole = |k: &[u8]| k.last_chunk().map(|r| u32::from_be_bytes(*r));
                let rid = whole(node.data.get(at..e)?).or_else(|| whole(&node.full(i)))?;
                if !good(rid) {
                    bad.push(node.full(i));
                }
                at = e;
            }
            if n == 0 || at != data {
                return None;
            }
            let first = node.full(0);
            if !self.level.is_empty() && first <= self.last {
                return None;
            }
            let last = node.full(n - 1);
            self.t.len += n;
            self.t.bytes += n * prefix + data;
            self.t.append(node, &mut self.level, Some(&self.last), &first);
            self.last = last;
        }
        Some(())
    }
    pub fn done(mut self) -> Tree {
        if self.level.is_empty() {
            return Tree::default();
        }
        self.t.crown(self.level);
        self.t
    }
}

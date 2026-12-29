//! In-memory B+tree of byte strings, packed for size. Every key ends in a 4-byte payload: the record id in a leaf,
//! the child node in an inner node. A node stores the prefix its keys share once, then the key tails back to back.
use crate::storage::lazy::{self, Item, Out, Pages, Table};
use crate::storage::tight::Kind;
use crate::base::work::Share;
use std::cmp::Ordering;
use std::sync::Arc;

const MAX_BYTES: usize = 3072;
const MIN_BYTES: usize = 700;
const NONE: u32 = u32::MAX;

#[derive(Default)]
struct Node {
    leaf: bool,
    prev: u32,
    next: u32,
    prefix: Vec<u8>,
    ends: Vec<u16>,
    data: Vec<u8>,
}
fn grow<T>(v: &mut Vec<T>, more: usize) {
    if v.capacity() - v.len() < more {
        v.reserve_exact(more + (v.len() + more) / 8);
    }
}
/// How many bytes two keys have in common at their beginnings.
#[inline]
pub fn common(a: &[u8], b: &[u8]) -> usize {
    let mut n = 0;
    while let (Some(x), Some(y)) = (a.get(n..n + 8), b.get(n..n + 8)) {
        let d = u64::from_le_bytes(x.try_into().unwrap()) ^ u64::from_le_bytes(y.try_into().unwrap());
        if d != 0 {
            return n + d.trailing_zeros() as usize / 8;
        }
        n += 8;
    }
    n + a[n..].iter().zip(&b[n..]).take_while(|(x, y)| x == y).count()
}

/// Many short keys in one piece of memory. While a tree is built, one beside each node would leave a hole there afterwards.
#[derive(Default)]
struct Keys {
    data: Vec<u8>,
    ends: Vec<usize>,
}
impl Keys {
    /// Adds a key that ends in the number of a node.
    fn push(&mut self, sep: &[u8], id: u32) {
        self.data.extend_from_slice(sep);
        self.data.extend_from_slice(&id.to_be_bytes());
        self.ends.push(self.data.len());
    }
    fn len(&self) -> usize {
        self.ends.len()
    }
    fn is_empty(&self) -> bool {
        self.ends.is_empty()
    }
    fn iter(&self) -> impl Iterator<Item = &[u8]> {
        let mut from = 0;
        self.ends.iter().map(move |&e| &self.data[std::mem::replace(&mut from, e)..e])
    }
}

/// Nodes in a piece of the file. Those made one after the other lie next to each other in the tree, too.
const NEAR: usize = 16;
impl Item for Node {
    const KIND: Kind = Kind::Nodes;
    fn write(&self, o: &mut Vec<u8>) {
        o.push(self.leaf as u8);
        for x in [self.prev, self.next, self.prefix.len() as u32, self.ends.len() as u32] {
            o.extend_from_slice(&x.to_le_bytes());
        }
        o.extend_from_slice(&self.prefix);
        self.ends.iter().for_each(|e| o.extend_from_slice(&e.to_le_bytes()));
        o.extend_from_slice(&self.data);
    }
    fn read(b: &mut &[u8]) -> Option<Node> {
        let leaf = *b.split_off_first()? == 1;
        let [prev, next, prefix, n] = [(); 4].map(|_| lazy::num(b));
        let prefix = b.split_off(..prefix? as usize)?.to_vec();
        let ends: Vec<u16> = b.split_off(..2 * n? as usize)?.chunks_exact(2).map(|x| u16::from_le_bytes([x[0], x[1]])).collect();
        let data = b.split_off(..ends.last().map_or(0, |e| *e as usize))?.to_vec();
        ends.is_sorted().then_some(Node { leaf, prev: prev?, next: next?, prefix, ends, data })
    }
}

impl Node {
    fn n(&self) -> usize {
        self.ends.len()
    }
    fn start(&self, i: usize) -> usize {
        if i == 0 { 0 } else { self.ends[i - 1] as usize }
    }
    fn tail(&self, i: usize) -> &[u8] {
        &self.data[self.start(i)..self.ends[i] as usize]
    }
    fn child(&self, i: usize) -> u32 {
        let t = self.tail(i);
        u32::from_be_bytes(t[t.len() - 4..].try_into().unwrap())
    }
    fn bytes(&self) -> usize {
        self.data.len() + 2 * self.n()
    }
    /// Memory held outside of the list of nodes.
    fn mem(&self) -> usize {
        self.data.capacity() + 2 * self.ends.capacity() + self.prefix.capacity()
    }
    /// First entry not below key. Inner entries are compared without their payload.
    fn lower(&self, key: &[u8]) -> usize {
        let p = self.prefix.len();
        match key[..key.len().min(p)].cmp(&self.prefix[..key.len().min(p)]) {
            Ordering::Less => return 0,
            Ordering::Greater => return self.n(),
            Ordering::Equal if key.len() < p => return 0,
            _ => {}
        }
        let k = &key[p..];
        let cut = if self.leaf { 0 } else { 4 };
        let (mut lo, mut hi) = (0, self.n());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let t = self.tail(mid);
            if &t[..t.len() - cut] < k { lo = mid + 1 } else { hi = mid }
        }
        lo
    }
    fn full(&self, i: usize) -> Vec<u8> {
        [&self.prefix[..], self.tail(i)].concat()
    }
    /// Shortens the shared prefix to n bytes.
    fn shrink_prefix(&mut self, n: usize) {
        let moved = self.prefix[n..].to_vec();
        let mut data = Vec::with_capacity(self.data.len() + (moved.len() + 8) * (self.n() + 1));
        let mut ends = Vec::with_capacity(self.n() + 4);
        for i in 0..self.n() {
            data.extend_from_slice(&moved);
            data.extend_from_slice(self.tail(i));
            ends.push(data.len() as u16);
        }
        self.prefix.truncate(n);
        self.data = data;
        self.ends = ends;
    }
    fn insert(&mut self, i: usize, key: &[u8]) {
        if self.n() == 0 {
            // leave the payload out of the prefix
            self.prefix = key[..key.len() - 4].to_vec();
        }
        let c = common(&self.prefix, &key[..key.len() - 4]);
        if c < self.prefix.len() {
            self.shrink_prefix(c);
        }
        let k = &key[self.prefix.len()..];
        let (at, old) = (self.start(i), self.data.len());
        grow(&mut self.data, k.len());
        self.data.resize(old + k.len(), 0);
        self.data.copy_within(at..old, at + k.len());
        self.data[at..at + k.len()].copy_from_slice(k);
        grow(&mut self.ends, 1);
        self.ends.insert(i, at as u16);
        for e in &mut self.ends[i..] {
            *e += k.len() as u16;
        }
        assert!(self.data.len() <= u16::MAX as usize, "index node too large");
    }
    fn remove(&mut self, i: usize) {
        let (a, b) = (self.start(i), self.ends[i] as usize);
        self.data.drain(a..b);
        self.ends.remove(i);
        for e in &mut self.ends[i..] {
            *e -= (b - a) as u16;
        }
        // what many deletes leave behind is of use to others
        if self.data.capacity() > 256 && self.data.len() < self.data.capacity() / 4 * 3 {
            self.data.shrink_to(self.data.len() + self.data.len() / 8);
            self.ends.shrink_to(self.ends.len() + self.ends.len() / 8);
        }
    }
    /// Rebuilds from full keys with the longest shared prefix.
    fn fill<'a>(&mut self, keys: impl Iterator<Item = &'a [u8]> + Clone) {
        let (first, last) = (keys.clone().next().unwrap(), keys.clone().last().unwrap());
        let p = common(&first[..first.len() - 4], &last[..last.len() - 4]);
        self.prefix = first[..p].to_vec();
        let (mut n, mut len) = (0, 0);
        for k in keys.clone() {
            n += 1;
            len += k.len() - p;
        }
        self.data = Vec::with_capacity(len);
        self.ends = Vec::with_capacity(n);
        for k in keys {
            self.data.extend_from_slice(&k[p..]);
            self.ends.push(self.data.len() as u16);
        }
        assert!(self.data.len() <= u16::MAX as usize, "index node too large");
    }
    fn all(&self) -> Vec<Vec<u8>> {
        (0..self.n()).map(|i| self.full(i)).collect()
    }
    /// The bytes() of a node with the entries of both, neither of which is empty. In an inner node the first of `r` has `sep` as its
    /// separator then.
    fn joined(l: &Node, r: &Node, sep: &[u8]) -> usize {
        let whole = |n: &Node| n.data.len() + n.n() * n.prefix.len();
        let (first, mut last, mut len) = (l.full(0), r.full(r.n() - 1), whole(l) + whole(r));
        if !l.leaf {
            len = len + sep.len() + 4 - r.prefix.len() - r.tail(0).len();
            if r.n() == 1 {
                last = [sep, &[0; 4]].concat();
            }
        }
        let n = l.n() + r.n();
        len + 2 * n - n * common(&first[..first.len() - 4], &last[..last.len() - 4])
    }
}

pub struct Tree {
    nodes: Table<Node>,
    free: Vec<u32>,
    root: u32,
    pub len: usize,
    pub bytes: usize,
    /// What the nodes hold, all together.
    held: usize,
    share: Share,
}

/// A place in the tree, valid while the tree is unchanged.
#[derive(Clone, Copy, PartialEq)]
pub struct Pos {
    node: u32,
    i: usize,
}

impl Pos {
    pub const END: Pos = Pos { node: NONE, i: 0 };
}
impl Default for Tree {
    fn default() -> Tree {
        Tree { nodes: vec![Node { leaf: true, prev: NONE, next: NONE, ..Default::default() }].into(), free: vec![], root: 0, len: 0, bytes: 0, held: 0, share: Share::default() }
    }
}

impl Tree {
    /// Changes a node and counts what it holds.
    fn edit<T>(&mut self, at: u32, f: impl FnOnce(&mut Node) -> T) -> T {
        let n = self.nodes.at_mut(at as usize);
        let was = n.mem();
        let r = f(n);
        self.held = self.held + n.mem() - was;
        r
    }
    fn alloc(&mut self, n: Node) -> u32 {
        self.held += n.mem();
        match self.free.pop() {
            Some(i) => {
                *self.nodes.at_mut(i as usize) = n;
                i
            }
            None => {
                self.nodes.push(n);
                self.nodes.len() as u32 - 1
            }
        }
    }
    /// Child entry to follow for key: the last whose separator is at or below it.
    fn descend(n: &Node, key: &[u8]) -> usize {
        let i = n.lower(key);
        // equal separators belong to the right side
        if i < n.n() {
            let t = n.tail(i);
            let p = n.prefix.len();
            if key.len() >= p && key[..p] == n.prefix[..] && key[p..] == t[..t.len() - 4] {
                return i;
            }
        }
        i.saturating_sub(1)
    }
    /// The path of (node, child entry) from the root down to the leaf for key.
    fn path(&self, key: &[u8]) -> (Vec<(u32, usize)>, u32) {
        let mut up = Vec::new();
        let mut at = self.root;
        loop {
            let n = self.nodes.at(at as usize);
            if n.leaf {
                return (up, at);
            }
            let i = Self::descend(n, key);
            up.push((at, i));
            at = n.child(i);
        }
    }
    /// Adds a key (which must be new).
    pub fn insert(&mut self, key: &[u8]) {
        self.add(key);
        self.share.now(self.mem());
    }
    fn add(&mut self, key: &[u8]) {
        let (mut up, leaf) = self.path(key);
        self.len += 1;
        self.bytes += key.len();
        let mut at = leaf;
        let mut key = key.to_vec();
        loop {
            let n = self.nodes.at(at as usize);
            let mut i = n.lower(if n.leaf { &key } else { &key[..key.len() - 4] });
            // The first child also holds what lies below its separator (it took over the range of a dropped
            // neighbour). When that part splits off, give the child a separator below the new one.
            let mut low = None;
            if !n.leaf && i == 0 {
                low = Some([&key[..key.len() - 5], &n.child(0).to_be_bytes()[..]].concat());
                i = 1;
            }
            let need = key.len() + 2;
            let fits = n.bytes() + need <= MAX_BYTES || n.n() < 3;
            // a key that would undo a long shared prefix may overflow the node: split first
            let c = common(&n.prefix, &key[..key.len() - 4]);
            let blown = n.bytes() + need + low.as_ref().map_or(0, |l| l.len()) + (n.prefix.len() - c) * n.n();
            if (fits && blown <= 2 * MAX_BYTES) || (n.n() < 3 && blown < 60_000) || n.n() == 0 {
                self.edit(at, |n| {
                    if let Some(l) = &low {
                        n.remove(0);
                        n.insert(0, l);
                    }
                    n.insert(i, &key);
                });
                return;
            }
            // Split. Keys arriving in order leave full nodes behind.
            let append = i == n.n() && n.next == NONE;
            let mut keys = n.all();
            if let Some(l) = low.clone() {
                keys[0] = l;
            }
            keys.insert(i, key);
            let cut = if append {
                keys.len() - 1
            } else if blown > 2 * MAX_BYTES && (i == 0 || low.is_some()) {
                i + 1 // apart from the others, which would not fit in half a node without their prefix
            } else if blown > 2 * MAX_BYTES && i + 1 == keys.len() {
                i
            } else {
                let total: usize = keys.iter().map(|k| k.len()).sum();
                let mut acc = 0;
                keys.iter()
                    .position(|k| {
                        acc += k.len();
                        acc * 2 >= total
                    })
                    .unwrap()
                    .clamp(1, keys.len() - 1)
            };
            let (leafy, next) = (n.leaf, n.next);
            self.edit(at, |n| n.fill(keys[..cut].iter().map(|k| &k[..])));
            let mut right = Node { leaf: leafy, prev: at, next, ..Default::default() };
            right.fill(keys[cut..].iter().map(|k| &k[..]));
            let r = self.alloc(right);
            self.nodes.at_mut(at as usize).next = r;
            if next != NONE {
                self.nodes.at_mut(next as usize).prev = r;
            }
            // Shortest separator: above the left's last key, at or below the right's first.
            let (a, b) = (&keys[cut - 1], &keys[cut]);
            let mut sep = if leafy { b[..(common(a, b) + 1).min(b.len())].to_vec() } else { b[..b.len() - 4].to_vec() };
            sep.extend_from_slice(&r.to_be_bytes());
            match up.pop() {
                Some((p, _)) => {
                    at = p;
                    key = sep;
                }
                None => {
                    let mut root = Node { leaf: false, prev: NONE, next: NONE, ..Default::default() };
                    let first = at.to_be_bytes().to_vec(); // empty separator: below everything
                    root.fill([&first[..], &sep[..]].into_iter());
                    self.root = self.alloc(root);
                    return;
                }
            }
        }
    }
    fn unlink(&mut self, id: u32) {
        let (p, x) = (self.nodes.at(id as usize).prev, self.nodes.at(id as usize).next);
        if p != NONE {
            self.nodes.at_mut(p as usize).next = x;
        }
        if x != NONE {
            self.nodes.at_mut(x as usize).prev = p;
        }
        self.edit(id, |n| *n = Node::default());
        self.free.push(id);
    }
    pub fn remove(&mut self, key: &[u8]) -> bool {
        let r = self.take(key);
        self.share.now(self.mem());
        r
    }
    fn take(&mut self, key: &[u8]) -> bool {
        let (mut up, leaf) = self.path(key);
        let n = self.nodes.at(leaf as usize);
        let i = n.lower(key);
        if i >= n.n() || key.strip_prefix(&n.prefix[..]) != Some(n.tail(i)) {
            return false;
        }
        self.edit(leaf, |n| n.remove(i));
        self.len -= 1;
        self.bytes -= key.len();
        let mut at = leaf;
        while let Some((p, pi)) = up.pop() {
            let small = self.nodes.at(at as usize).bytes() < MIN_BYTES;
            if !small {
                return true;
            }
            if self.nodes.at(at as usize).n() == 0 {
                self.drop_child(p, pi);
                self.unlink(at);
            } else {
                // merge with a neighbour under the same parent when both fit in one node
                let pn = self.nodes.at(p as usize);
                let li = if pi > 0 { pi - 1 } else { pi };
                if li + 1 >= pn.n() {
                    return true;
                }
                let (l, r) = (pn.child(li), pn.child(li + 1));
                // an inner node's first separator may be empty: give it the one its parent holds
                let sep = pn.full(li + 1);
                let (ln, rn) = (self.nodes.at(l as usize), self.nodes.at(r as usize));
                // (a small node beside a full one comes here with each delete, so its keys are not copied to find that out)
                if Node::joined(ln, rn, &sep[..sep.len() - 4]) > MAX_BYTES * 3 / 4 {
                    return true;
                }
                let (mut keys, mut rk) = (ln.all(), rn.all());
                if !ln.leaf {
                    let c = rk[0][rk[0].len() - 4..].to_vec();
                    rk[0] = [&sep[..sep.len() - 4], &c[..]].concat();
                }
                keys.append(&mut rk);
                self.edit(l, |n| n.fill(keys.iter().map(|k| &k[..])));
                self.drop_child(p, li + 1);
                self.unlink(r);
            }
            at = p;
        }
        // the root: collapse a single-child inner node, reset an empty one
        while !self.nodes.at(self.root as usize).leaf {
            let r = self.nodes.at(self.root as usize);
            match r.n() {
                0 => {
                    self.edit(self.root, |n| *n = Node { leaf: true, prev: NONE, next: NONE, ..Default::default() });
                }
                1 => {
                    let c = r.child(0);
                    let old = self.root;
                    self.root = c;
                    self.edit(old, |n| *n = Node::default());
                    self.free.push(old);
                }
                _ => break,
            }
        }
        true
    }
    /// Removes child entry i of node p, keeping the first separator below everything the node covers.
    fn drop_child(&mut self, p: u32, i: usize) {
        self.edit(p, |n| {
            if i == 0 && n.n() > 1 {
                let mut keys = n.all();
                let c = keys[1][keys[1].len() - 4..].to_vec();
                let l = keys[0].len() - 4;
                keys[0].truncate(l);
                keys[0].extend_from_slice(&c);
                keys.remove(1);
                n.fill(keys.iter().map(|k| &k[..]));
            } else {
                n.remove(i);
            }
        });
    }

    /// First entry at or above key.
    pub fn seek(&self, key: &[u8]) -> Pos {
        let mut at = self.root;
        loop {
            let n = self.nodes.at(at as usize);
            if n.leaf {
                return self.settle(Pos { node: at, i: n.lower(key) });
            }
            at = n.child(Self::descend(n, key));
        }
    }
    /// Entries from lo up to hi. Stops once there are `most`.
    pub fn count(&self, lo: &[u8], hi: &[u8], most: usize) -> usize {
        if lo >= hi {
            return 0;
        }
        let a = self.seek(lo);
        // most often both ends are in one leaf
        if let Some(l) = self.nodes.get(a.node as usize) {
            let end = l.lower(hi);
            if end < l.n() {
                return end.saturating_sub(a.i).min(most);
            }
        }
        let b = self.seek(hi);
        let (mut at, mut from, mut n) = (a.node, a.i, 0);
        while at != NONE && at != b.node && n < most {
            let l = self.nodes.at(at as usize);
            n += l.n() - from;
            (at, from) = (l.next, 0);
        }
        if at != NONE && at == b.node {
            n += b.i - from;
        }
        n.min(most)
    }
    /// The same by whole leaves: once there are `most` or more it stops, and gives the key to go on from if some are left.
    pub fn count_on(&self, lo: &[u8], hi: &[u8], most: usize) -> (usize, Option<Vec<u8>>) {
        if lo >= hi {
            return (0, None);
        }
        let (mut p, end, mut n) = (self.seek(lo), self.seek(hi), 0);
        while p.node != NONE && p.node != end.node {
            if n >= most {
                let mut key = vec![];
                self.read(p, &mut key);
                return (n, Some(key));
            }
            let all = self.nodes.at(p.node as usize).n();
            n += all - p.i;
            p = self.settle(Pos { node: p.node, i: all });
        }
        (if p.node == NONE { n } else { n + end.i - p.i }, None)
    }
    /// The record ids of the entries from lo up to hi, until there are `most` in the list. Gives the key to go on from if some are left.
    pub fn rids(&self, lo: &[u8], hi: &[u8], most: usize, out: &mut Vec<u32>) -> Option<Vec<u8>> {
        if lo >= hi {
            return None;
        }
        let (mut p, end) = (self.seek(lo), self.seek(hi));
        while p.node != NONE && p != end {
            if out.len() >= most {
                let mut key = vec![];
                self.read(p, &mut key);
                return Some(key);
            }
            let last = if p.node == end.node { end.i } else { self.nodes.at(p.node as usize).n() }.min(p.i + most - out.len());
            out.extend((p.i..last).map(|i| self.rid_at(Pos { node: p.node, i })));
            p = self.settle(Pos { node: p.node, i: last });
        }
        None
    }
    /// Goes past up to `most` entries, from p on and not to `end` or past it, by whole leaves. Gives how many these were, and the last.
    pub fn pass(&self, mut p: Pos, end: Pos, back: bool, most: usize) -> (usize, Pos) {
        let (mut n, mut last) = (0, p);
        while p.node != NONE && p != end && n < most {
            // what is left of this leaf, or of what comes before the end in it
            let here = match (back, p.node == end.node) {
                (false, true) => end.i - p.i,
                (false, false) => self.nodes.at(p.node as usize).n() - p.i,
                (true, true) => p.i - end.i,
                (true, false) => p.i + 1,
            };
            let some = here.min(most - n);
            n += some;
            last = Pos { node: p.node, i: if back { p.i + 1 - some } else { p.i + some - 1 } };
            p = if back { self.prev(last) } else { self.next(last) };
        }
        (n, last)
    }
    /// Roughly how many entries there are from lo up to hi, from the nodes on the way down to both.
    pub fn guess(&self, lo: &[u8], hi: &[u8]) -> usize {
        if lo >= hi {
            return 0;
        }
        // what lies under one entry of a node on each level, judged by those in the middle: the last ones may be nearly empty
        let (mut under, mut at) = (vec![], self.root);
        loop {
            let n = self.nodes.at(at as usize);
            under.push(n.n().max(1) as f64);
            if n.leaf {
                break;
            }
            at = n.child((n.n() - 1) / 2);
        }
        let mut all = 1.0;
        for u in under.iter_mut().rev() {
            (*u, all) = (all, all * *u);
        }
        let (mut a, mut b, mut sum) = (self.root, self.root, 0.0);
        for u in &under {
            let (l, r) = (self.nodes.at(a as usize), self.nodes.at(b as usize));
            if l.leaf {
                sum += if a == b { r.lower(hi) as f64 - l.lower(lo) as f64 } else { (l.n() - l.lower(lo) + r.lower(hi)) as f64 };
                break;
            }
            let (i, j) = (Self::descend(l, lo), Self::descend(r, hi));
            let between = if a == b { j.saturating_sub(i + 1) } else { l.n() - 1 - i + j };
            sum += between as f64 * u * (self.len as f64 / all);
            (a, b) = (l.child(i), r.child(j));
        }
        (sum as usize).min(self.len)
    }
    fn settle(&self, mut p: Pos) -> Pos {
        while p.i >= self.nodes.at(p.node as usize).n() {
            let next = self.nodes.at(p.node as usize).next;
            if next == NONE {
                return Pos { node: NONE, i: 0 };
            }
            p = Pos { node: next, i: 0 };
        }
        p
    }
    /// Is this key there?
    pub fn has(&self, key: &[u8]) -> bool {
        let mut k = vec![];
        self.read(self.seek(key), &mut k) && k == key
    }
    pub fn next(&self, p: Pos) -> Pos {
        self.settle(Pos { node: p.node, i: p.i + 1 })
    }
    /// Last entry below key.
    pub fn seek_back(&self, key: &[u8]) -> Pos {
        let mut at = self.root;
        loop {
            let n = self.nodes.at(at as usize);
            if n.leaf {
                return self.prev(Pos { node: at, i: n.lower(key) });
            }
            at = n.child(Self::descend(n, key));
        }
    }
    pub fn prev(&self, mut p: Pos) -> Pos {
        while p.i == 0 {
            let prev = self.nodes.at(p.node as usize).prev;
            if prev == NONE {
                return Pos { node: NONE, i: 0 };
            }
            p = Pos { node: prev, i: self.nodes.at(prev as usize).n() };
        }
        Pos { node: p.node, i: p.i - 1 }
    }
    /// Copies the key at p into out. False at the end.
    #[inline]
    pub fn read(&self, p: Pos, out: &mut Vec<u8>) -> bool {
        if p.node == NONE {
            return false;
        }
        let n = self.nodes.at(p.node as usize);
        out.clear();
        out.extend_from_slice(&n.prefix);
        out.extend_from_slice(n.tail(p.i));
        true
    }
    /// The record id at the end of the key at p.
    #[inline]
    pub fn rid(&self, p: Pos) -> Option<u32> {
        let n = self.nodes.get(p.node as usize)?;
        // None when part of the id is in the leaf's common prefix
        n.tail(p.i).last_chunk().map(|b| u32::from_be_bytes(*b))
    }
    /// The same, wherever the id is. Not for the end.
    #[inline]
    pub fn rid_at(&self, p: Pos) -> u32 {
        self.rid(p).unwrap_or_else(|| {
            let mut k = vec![];
            self.read(p, &mut k);
            u32::from_be_bytes(k[k.len() - 4..].try_into().unwrap())
        })
    }
    /// Memory held, roughly.
    pub fn mem(&self) -> usize {
        self.held + self.nodes.len() * std::mem::size_of::<Node>()
    }
    /// Builds from sorted, distinct keys: packed leaves, no splits.
    #[cfg(test)]
    pub fn build(keys: &mut dyn Iterator<Item = &[u8]>) -> Tree {
        Tree::of([leaves(keys)])
    }
    /// Puts leaves side by side. The keys of each part come after those of the part before.
    pub fn of(parts: impl IntoIterator<Item = Leaves>) -> Tree {
        let mut t = Tree { nodes: Table::default(), ..Tree::default() };
        let mut level = Keys::default(); // separator + child of each finished node
        let mut last: Vec<u8> = vec![];
        for p in parts {
            t.len += p.len;
            t.bytes += p.bytes;
            for (i, (n, sep)) in p.nodes.into_iter().zip(p.seps.iter()).enumerate() {
                if i == 0 {
                    let first = n.full(0);
                    t.append(n, &mut level, Some(&last), &first);
                } else {
                    t.link(n, &mut level, &sep[..sep.len() - 4]);
                }
            }
            if !p.last.is_empty() {
                last = p.last;
            }
        }
        if level.is_empty() {
            return Tree::default();
        }
        t.crown(level);
        t
    }
    /// The next node of a level above the leaves, from the keys in `batch`. `level` gets what the level above has to say of it.
    fn close<'a>(&mut self, batch: &mut Vec<&'a [u8]>, level: &mut Keys, last: &mut Option<&'a [u8]>) {
        let mut n = Node { leaf: false, prev: NONE, next: NONE, ..Default::default() };
        n.fill(batch.iter().copied());
        self.append(n, level, *last, batch[0]);
        *last = batch.last().copied();
        batch.clear();
    }
    /// Puts a node behind the others of its level. `last`: the key before its first one, which is `b`, if there is one.
    fn append(&mut self, n: Node, level: &mut Keys, last: Option<&[u8]>, b: &[u8]) {
        let sep = match last.filter(|_| !level.is_empty()) {
            None => &[],
            Some(a) if n.leaf => &b[..(common(a, b) + 1).min(b.len())],
            Some(_) => &b[..b.len() - 4],
        };
        self.link(n, level, sep);
    }
    /// The same with the separator that goes before it.
    fn link(&mut self, mut n: Node, level: &mut Keys, sep: &[u8]) {
        let id = self.nodes.len() as u32;
        if !level.is_empty() {
            n.prev = id - 1;
            self.nodes.at_mut(id as usize - 1).next = id;
        }
        self.held += n.mem();
        self.nodes.push(n);
        level.push(sep, id);
    }
    /// Builds the levels above the leaves.
    fn crown(&mut self, mut level: Keys) {
        while level.len() > 1 {
            let below = std::mem::take(&mut level);
            let mut batch: Vec<&[u8]> = Vec::new();
            let mut last: Option<&[u8]> = None;
            let mut size = 0;
            for k in below.iter() {
                if batch.len() >= 2 && size + k.len() + 2 > MAX_BYTES * 9 / 10 {
                    self.close(&mut batch, &mut level, &mut last);
                    size = 0;
                }
                size += k.len() + 2;
                batch.push(k);
            }
            self.close(&mut batch, &mut level, &mut last);
        }
        self.root = self.nodes.len() as u32 - 1;
        self.share.now(self.mem());
    }

    // ---- saving and loading ----

    /// Writes all nodes as they are, and into `o` what open() needs to find them again.
    pub fn save(&self, to: &mut Out, o: &mut Vec<u8>) -> std::io::Result<()> {
        let all = self.nodes.save(NEAR, to)?;
        for x in [self.nodes.len(), self.root as usize, self.free.len()] {
            o.extend_from_slice(&(x as u32).to_le_bytes());
        }
        self.free.iter().for_each(|f| o.extend_from_slice(&f.to_le_bytes()));
        for x in [self.len, self.bytes, self.held] {
            o.extend_from_slice(&(x as u64).to_le_bytes());
        }
        lazy::put_list(&all, o);
        Ok(())
    }
    /// A tree that save() wrote. Its nodes stay in the file until somebody needs them.
    pub fn open(from: &std::sync::Arc<Pages>, b: &mut &[u8]) -> Option<Tree> {
        let (n, root, free) = (lazy::num(b)? as usize, lazy::num(b)?, lazy::num(b)? as usize);
        let free: Vec<u32> = (0..free).map(|_| lazy::num(b)).collect::<Option<_>>()?;
        let [len, bytes, held] = [(); 3].map(|_| lazy::long(b).map(|x| x as usize));
        let nodes = Table::open(from, lazy::get_list(b)?, NEAR, n)?;
        let mut t = Tree { nodes, free, root, len: len?, bytes: bytes?, held: held?, share: Share::default() };
        if root as usize >= n || t.free.iter().any(|f| *f as usize >= n) {
            return None;
        }
        t.share.now(t.mem());
        Some(t)
    }
    /// Reads all that is still in the file, if that has it.
    pub fn fill(&self) -> std::io::Result<()> {
        self.nodes.fill()
    }
    /// What may still be in the file.
    pub fn table(&self) -> &dyn lazy::Fetch {
        &self.nodes
    }
    /// See Table::same().
    pub fn same(&self, from: &std::sync::Arc<Pages>) -> [u64; 2] {
        self.nodes.same(from)
    }

    /// Copies whole leaves in order, beginning behind the key `from`, until `most` bytes are there. `from` becomes the last key
    /// copied. False: that was the end.
    pub fn leaves(&self, from: &mut Vec<u8>, most: usize, out: &mut Vec<u8>) -> bool {
        let mut p = self.seek(from);
        // (keys are record ids behind something, so none is empty)
        let mut k = vec![];
        if self.read(p, &mut k) && k == *from {
            p = self.next(p);
        }
        while p != Pos::END {
            let n = self.nodes.at(p.node as usize);
            let at = n.start(p.i);
            for x in [n.n() - p.i, n.prefix.len(), n.data.len() - at] {
                out.extend_from_slice(&(x as u32).to_le_bytes());
            }
            n.ends[p.i..].iter().for_each(|e| out.extend_from_slice(&(e - at as u16).to_le_bytes()));
            out.extend_from_slice(&n.prefix);
            out.extend_from_slice(&n.data[at..]);
            if out.len() >= most {
                *from = n.full(n.n() - 1);
                return true;
            }
            p = self.settle(Pos { node: p.node, i: n.n() });
        }
        false
    }
}
/// Is a node as full as one that is packed gets, with one more key? `n` keys take `size` bytes with it, and it has `p` in common with
/// the first.
fn full(n: usize, size: usize, p: usize) -> bool {
    n > 2 && size.saturating_sub(n * p) + 2 * (n - 1) > MAX_BYTES * 9 / 10
}
/// Packed leaves with keys in order, to become part of a tree.
#[derive(Default)]
pub struct Leaves {
    nodes: Vec<Node>,
    /// What separates each leaf from the one before it, but for the first.
    seps: Keys,
    last: Vec<u8>,
    len: usize,
    bytes: usize,
    share: Share,
}
impl Leaves {
    fn push(&mut self, n: Node, before: &[u8], first: &[u8]) {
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
    fn close(&mut self) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    fn key(r: &mut u64, mode: u32) -> Vec<u8> {
        *r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        let x = (*r >> 33) as u32;
        let mut k = match mode {
            0 => format!("user{:08}", x % 5000).into_bytes(),
            1 => x.to_be_bytes().to_vec(),
            2 => vec![b'a'; (x % 700) as usize],
            // long keys that differ at the very start and the very end
            4 => [&[(x % 9) as u8 + 1][..], &[b'x'; 1000], &(x / 9 % 3000).to_be_bytes()].concat(),
            _ => format!("{}{}", "p".repeat((x % 3) as usize * 40), x % 900).into_bytes(),
        };
        k.extend_from_slice(&[0, 0]); // prefix-free
        k.extend_from_slice(&(x % 7).to_be_bytes());
        k
    }
    /// Every node's entries lie in the range its parent sends there, in order.
    fn sound(t: &Tree, at: u32, lo: &[u8], hi: Option<&[u8]>) {
        let n = t.nodes.at(at as usize);
        let cut = if n.leaf { 0 } else { 4 };
        let k: Vec<Vec<u8>> = n.all().into_iter().map(|k| k[..k.len() - cut].to_vec()).collect();
        assert!(k.is_sorted_by(|a, b| a < b), "order");
        // an inner node's first separator only has to be below the second
        assert!(k.get(!n.leaf as usize).is_none_or(|a| &a[..] >= lo), "below its range");
        assert!(k.last().is_none_or(|b| hi.is_none_or(|h| &b[..] < h)), "above its range");
        if !n.leaf {
            for i in 0..n.n() {
                sound(t, n.child(i), if i == 0 { lo } else { &k[i] }, k.get(i + 1).map_or(hi, |x| Some(x)));
            }
        }
    }
    fn all(t: &Tree) -> Vec<u8> {
        let (mut from, mut o) = (vec![], vec![]);
        while t.leaves(&mut from, 1 << 20, &mut o) {}
        o
    }
    /// A tree from a file is the one that was saved, and goes on like it, also in the same file.
    #[test]
    fn saved_as_it_is() {
        for mode in 0..5 {
            let (mut t, mut r) = (Tree::default(), 9 + mode as u64);
            let mut had = BTreeSet::new();
            let mut last = None;
            for n in [0, 1, 3000, 100, 9000] {
                for _ in 0..n {
                    let k = key(&mut r, mode);
                    if !had.insert(k.clone()) {
                        had.remove(&k);
                        assert!(t.remove(&k));
                    } else {
                        t.insert(&k);
                    }
                }
                let mut b = vec![];
                let f = lazy::try_out(last.as_ref(), |o| t.save(o, &mut b).unwrap());
                let u = Tree::open(&f, &mut &b[..]).unwrap();
                assert_eq!((u.len, u.bytes, u.held), (had.len(), t.bytes, t.held));
                assert!(had.iter().step_by(50).all(|k| {
                    let mut b = vec![];
                    u.read(u.seek(k), &mut b) && b == *k
                }));
                assert_eq!(all(&u), all(&t));
                sound(&u, u.root, b"", None);
                assert!(Tree::open(&f, &mut &b[..b.len() - 1]).is_none());
                // the next round goes on with one of which little has been read
                t = Tree::open(&f, &mut &b[..]).unwrap();
                last = Some(f);
            }
        }
    }
    /// The size that take() goes by is that of the node it makes.
    #[test]
    fn knows_the_size_of_joined_nodes() {
        for mode in 0..5 {
            let (mut t, mut r) = (Tree::default(), 3 + mode as u64);
            let mut had = BTreeSet::new();
            for _ in 0..20_000 {
                let k = key(&mut r, mode);
                if had.insert(k.clone()) {
                    t.insert(&k);
                }
            }
            for p in t.nodes.there().filter(|n| !n.leaf) {
                for i in 1..p.n() {
                    let (l, r, sep) = (t.nodes.at(p.child(i - 1) as usize), t.nodes.at(p.child(i) as usize), p.full(i));
                    let sep = &sep[..sep.len() - 4];
                    let mut keys = r.all();
                    if !l.leaf {
                        keys[0] = [sep, &r.child(0).to_be_bytes()].concat();
                    }
                    let keys = [l.all(), keys].concat();
                    // (a node of more than 64 KB can't be made)
                    if Node::joined(l, r, sep) < 60_000 {
                        let mut n = Node::default();
                        n.fill(keys.iter().map(|k| &k[..]));
                        assert_eq!(Node::joined(l, r, sep), n.bytes());
                    }
                }
            }
        }
    }
    fn same(t: &Tree, m: &BTreeSet<Vec<u8>>) {
        assert_eq!(t.len, m.len());
        assert_eq!(t.held, t.nodes.there().map(Node::mem).sum::<usize>(), "memory is counted wrong");
        let (mut p, mut b) = (t.seek(&[]), Vec::new());
        for k in m {
            assert!(t.read(p, &mut b));
            assert_eq!(&b, k);
            p = t.next(p);
        }
        assert!(!t.read(p, &mut b));
        let mut p = t.seek_back(&[0xFF; 40]);
        for k in m.iter().rev() {
            assert!(t.read(p, &mut b));
            assert_eq!(&b, k);
            p = t.prev(p);
        }
        assert!(!t.read(p, &mut b));
    }
    /// What is saved, copied in pieces while others write, has every key that stays, and makes a sound tree.
    #[test]
    fn copied_while_it_changes() {
        for mode in 0..5 {
            for n in [0, 1, 40, 20_000] {
                let (mut t, mut m, mut r) = (Tree::default(), BTreeSet::new(), 5 + mode as u64);
                for _ in 0..n {
                    let k = key(&mut r, mode);
                    if m.insert(k.clone()) {
                        t.insert(&k);
                    }
                }
                let goes = |k: &[u8]| k[k.len() - 1] % 2 == 0;
                let stay: BTreeSet<Vec<u8>> = m.iter().filter(|k| !goes(k)).cloned().collect();
                let (mut l, mut bad, mut from, mut more) = (Loader::new(), vec![], vec![], true);
                while more {
                    let mut b = vec![];
                    more = t.leaves(&mut from, 5000, &mut b);
                    l.add(&b, |rid| rid % 2 != 0, &mut bad).unwrap();
                    for _ in 0..200.min(n) {
                        let k = key(&mut r, mode);
                        if goes(&k) {
                            if m.remove(&k) {
                                assert!(t.remove(&k));
                            } else {
                                m.insert(k.clone());
                                t.insert(&k);
                            }
                        }
                    }
                }
                let mut u = l.done();
                sound(&u, u.root, &[], None);
                assert_eq!(u.len, stay.len() + bad.len());
                for k in &bad {
                    assert!(u.remove(k));
                }
                sound(&u, u.root, &[], None);
                same(&u, &stay);
                assert_eq!(u.bytes, stay.iter().map(Vec::len).sum::<usize>());
                for k in m.iter().filter(|k| goes(k)) {
                    u.insert(k);
                }
                sound(&u, u.root, &[], None);
                same(&u, &m);
            }
        }
    }
    #[test]
    fn behaves_like_a_sorted_set() {
        for mode in 0..5 {
            let (mut t, mut m, mut r) = (Tree::default(), BTreeSet::new(), 9 + mode as u64);
            for step in 0..60_000 {
                if step % 16 == 0 {
                    sound(&t, t.root, &[], None);
                }
                let k = key(&mut r, mode);
                // grow, then shrink to nothing
                if (r >> 20) % 10 < if step < 30_000 { 7 } else { 2 } {
                    if m.insert(k.clone()) {
                        t.insert(&k);
                    }
                } else {
                    assert_eq!(t.remove(&k), m.remove(&k));
                    if step > 30_000
                        && let Some(k) = m.range(k..).next().cloned()
                    {
                        m.remove(&k);
                        assert!(t.remove(&k));
                    }
                }
                if step % 5000 == 0 {
                    same(&t, &m);
                }
                if step % 50 == 0 {
                    let k = key(&mut r, mode);
                    let mut b = vec![];
                    let got = t.read(t.seek(&k), &mut b).then_some(b);
                    assert_eq!(got.as_ref(), m.range(k.clone()..).next());
                    let mut b = vec![];
                    let got = t.read(t.seek_back(&k), &mut b).then_some(b);
                    assert_eq!(got.as_ref(), m.range(..k.clone()).next_back());
                    let to = key(&mut r, mode);
                    let want = if k < to { m.range(k.clone()..to.clone()).count() } else { 0 };
                    assert_eq!((t.count(&k, &to, usize::MAX), t.count(&k, &to, 300)), (want, want.min(300)));
                    let (mut on, mut n) = (Some(k.clone()), 0);
                    while let Some(at) = on {
                        let (some, next) = t.count_on(&at, &to, 300);
                        assert!(next.as_ref().is_none_or(|x| some >= 300 && m.contains(x)));
                        (on, n) = (next, n + some);
                    }
                    assert_eq!((n, t.count_on(&k, &to, usize::MAX)), (want, (want, None)));
                    // the same number of keys is passed as going one by one does, both ways
                    if k < to {
                        for most in [1, 7, 300, usize::MAX] {
                            for back in [false, true] {
                                let (from, end) = if back { (t.seek_back(&to), t.seek_back(&k)) } else { (t.seek(&k), t.seek(&to)) };
                                let (mut p, mut one) = (from, (0, from));
                                while p != end && one.0 < most {
                                    one = (one.0 + 1, p);
                                    p = if back { t.prev(p) } else { t.next(p) };
                                }
                                assert!(t.pass(from, end, back, most) == one, "passed another number");
                            }
                        }
                    }
                }
            }
            same(&t, &m);
            let mut t2 = Tree::build(&mut m.iter().map(|k| &k[..]));
            same(&t2, &m);
            for k in m.clone() {
                assert!(t2.remove(&k));
                m.remove(&k);
            }
            same(&t2, &m);
            assert!(t2.nodes.len() - t2.free.len() <= 1, "nodes leak");
        }
    }
    #[test]
    fn guesses_how_many_there_are() {
        let key = |n: u32| [&(n / 7).to_be_bytes()[..], &n.to_be_bytes()].concat();
        let check = |t: &Tree, from: u32, to: u32| {
            for (a, b) in [(0, 1), (0, 1000), (1, 2), (300, 301), (300, 330), (300, 600), (900, 1000), (990, 1000), (999, 1000)] {
                let at = |x: u32| key(from + (to - from) / 1000 * x);
                let (real, got) = (t.count(&at(a), &at(b), usize::MAX), t.guess(&at(a), &at(b)));
                assert!(got <= real * 5 / 2 + 300 && real <= got * 5 / 2 + 300, "{got} for {real}, {a} to {b} of {from} to {to}");
            }
            assert_eq!((t.guess(&at_end(), &key(0)), t.guess(&key(5), &key(5))), (0, 0));
        };
        fn at_end() -> Vec<u8> {
            vec![255; 8]
        }
        for n in [0, 5, 1000, 20_000, 100_000, 300_000] {
            let keys: Vec<Vec<u8>> = (0..n).map(key).collect();
            check(&Tree::build(&mut keys.iter().map(|k| &k[..])), 0, n.max(1000));
            // in another order, and then without those at the front, as in a queue
            let mut t = Tree::default();
            (0..n).for_each(|i| {
                t.insert(&key((i as u64 * 7919 % n as u64) as u32));
            });
            check(&t, 0, n.max(1000));
            if n >= 20_000 {
                (0..n / 2).for_each(|i| assert!(t.remove(&key(i))));
                check(&t, n / 2, n);
                check(&t, 0, n);
            }
        }
    }
}

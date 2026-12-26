//! In-memory B+tree of byte strings, packed for size. Every key ends in a 4-byte payload: the record id in a leaf,
//! the child node in an inner node. A node stores the prefix its keys share once, then the key tails back to back.
use crate::work::Share;
use std::cmp::Ordering;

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
fn common(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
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
}

pub struct Tree {
    nodes: Vec<Node>,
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
        Tree { nodes: vec![Node { leaf: true, prev: NONE, next: NONE, ..Default::default() }], free: vec![], root: 0, len: 0, bytes: 0, held: 0, share: Share::default() }
    }
}

impl Tree {
    /// Changes a node and counts what it holds.
    fn edit<T>(&mut self, at: u32, f: impl FnOnce(&mut Node) -> T) -> T {
        let n = &mut self.nodes[at as usize];
        let was = n.mem();
        let r = f(n);
        self.held = self.held + n.mem() - was;
        r
    }
    fn alloc(&mut self, n: Node) -> u32 {
        self.held += n.mem();
        match self.free.pop() {
            Some(i) => {
                self.nodes[i as usize] = n;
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
            let n = &self.nodes[at as usize];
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
            let n = &self.nodes[at as usize];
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
            self.nodes[at as usize].next = r;
            if next != NONE {
                self.nodes[next as usize].prev = r;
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
        let (p, x) = (self.nodes[id as usize].prev, self.nodes[id as usize].next);
        if p != NONE {
            self.nodes[p as usize].next = x;
        }
        if x != NONE {
            self.nodes[x as usize].prev = p;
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
        let n = &self.nodes[leaf as usize];
        let i = n.lower(key);
        if i >= n.n() || key.strip_prefix(&n.prefix[..]) != Some(n.tail(i)) {
            return false;
        }
        self.edit(leaf, |n| n.remove(i));
        self.len -= 1;
        self.bytes -= key.len();
        let mut at = leaf;
        while let Some((p, pi)) = up.pop() {
            let small = self.nodes[at as usize].bytes() < MIN_BYTES;
            if !small {
                return true;
            }
            if self.nodes[at as usize].n() == 0 {
                self.drop_child(p, pi);
                self.unlink(at);
            } else {
                // merge with a neighbour under the same parent when both fit in one node
                let pn = &self.nodes[p as usize];
                let li = if pi > 0 { pi - 1 } else { pi };
                if li + 1 >= pn.n() {
                    return true;
                }
                let (l, r) = (pn.child(li), pn.child(li + 1));
                // an inner node's first separator may be empty: give it the one its parent holds
                let sep = pn.full(li + 1);
                let mut keys = self.nodes[l as usize].all();
                let mut rk = self.nodes[r as usize].all();
                if !self.nodes[l as usize].leaf {
                    let c = rk[0][rk[0].len() - 4..].to_vec();
                    rk[0] = [&sep[..sep.len() - 4], &c[..]].concat();
                }
                keys.append(&mut rk);
                let p0 = common(&keys[0][..keys[0].len() - 4], &keys[keys.len() - 1][..keys[keys.len() - 1].len() - 4]);
                if keys.iter().map(|k| k.len() - p0 + 2).sum::<usize>() > MAX_BYTES * 3 / 4 {
                    return true;
                }
                self.edit(l, |n| n.fill(keys.iter().map(|k| &k[..])));
                self.drop_child(p, li + 1);
                self.unlink(r);
            }
            at = p;
        }
        // the root: collapse a single-child inner node, reset an empty one
        while !self.nodes[self.root as usize].leaf {
            let r = &self.nodes[self.root as usize];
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
            let n = &self.nodes[at as usize];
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
            let l = &self.nodes[at as usize];
            n += l.n() - from;
            (at, from) = (l.next, 0);
        }
        if at != NONE && at == b.node {
            n += b.i - from;
        }
        n.min(most)
    }
    /// Roughly how many entries there are from lo up to hi, from the nodes on the way down to both.
    pub fn guess(&self, lo: &[u8], hi: &[u8]) -> usize {
        if lo >= hi {
            return 0;
        }
        // what lies under one entry of a node on each level, judged by those in the middle: the last ones may be nearly empty
        let (mut under, mut at) = (vec![], self.root);
        loop {
            let n = &self.nodes[at as usize];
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
            let (l, r) = (&self.nodes[a as usize], &self.nodes[b as usize]);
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
        while p.i >= self.nodes[p.node as usize].n() {
            let next = self.nodes[p.node as usize].next;
            if next == NONE {
                return Pos { node: NONE, i: 0 };
            }
            p = Pos { node: next, i: 0 };
        }
        p
    }
    pub fn next(&self, p: Pos) -> Pos {
        self.settle(Pos { node: p.node, i: p.i + 1 })
    }
    /// Last entry below key.
    pub fn seek_back(&self, key: &[u8]) -> Pos {
        let mut at = self.root;
        loop {
            let n = &self.nodes[at as usize];
            if n.leaf {
                return self.prev(Pos { node: at, i: n.lower(key) });
            }
            at = n.child(Self::descend(n, key));
        }
    }
    pub fn prev(&self, mut p: Pos) -> Pos {
        while p.i == 0 {
            let prev = self.nodes[p.node as usize].prev;
            if prev == NONE {
                return Pos { node: NONE, i: 0 };
            }
            p = Pos { node: prev, i: self.nodes[prev as usize].n() };
        }
        Pos { node: p.node, i: p.i - 1 }
    }
    /// Copies the key at p into out. False at the end.
    #[inline]
    pub fn read(&self, p: Pos, out: &mut Vec<u8>) -> bool {
        if p.node == NONE {
            return false;
        }
        let n = &self.nodes[p.node as usize];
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
        self.held + self.nodes.capacity() * std::mem::size_of::<Node>()
    }
    /// Builds from sorted, distinct keys: packed leaves, no splits.
    pub fn build(keys: &mut dyn Iterator<Item = &[u8]>) -> Tree {
        let mut t = Tree::default();
        let mut batch: Vec<&[u8]> = Vec::new();
        let mut size = 0;
        let mut level: Vec<Vec<u8>> = Vec::new(); // separator + child of each finished node
        let mut last: Option<&[u8]> = None;
        t.nodes.clear();
        fn flush<'a>(t: &mut Tree, batch: &mut Vec<&'a [u8]>, level: &mut Vec<Vec<u8>>, last: &mut Option<&'a [u8]>, leaf: bool) {
            let mut n = Node { leaf, prev: NONE, next: NONE, ..Default::default() };
            n.fill(batch.iter().copied());
            let id = t.nodes.len() as u32;
            if !level.is_empty() {
                n.prev = id - 1;
                t.nodes[id as usize - 1].next = id;
            }
            t.held += n.mem();
            t.nodes.push(n);
            let b = batch[0];
            let mut sep = match *last {
                None => vec![],
                Some(a) if leaf => b[..(common(a, b) + 1).min(b.len())].to_vec(),
                Some(_) => b[..b.len() - 4].to_vec(),
            };
            sep.extend_from_slice(&id.to_be_bytes());
            level.push(sep);
            *last = batch.last().copied();
            batch.clear();
        }
        for k in keys {
            t.len += 1;
            t.bytes += k.len();
            if batch.len() >= 2 {
                let p = common(batch[0], k);
                if (size + k.len()).saturating_sub((batch.len() + 1) * p) + 2 * batch.len() > MAX_BYTES * 9 / 10 {
                    flush(&mut t, &mut batch, &mut level, &mut last, true);
                    size = 0;
                }
            }
            size += k.len();
            batch.push(k);
        }
        if batch.is_empty() && level.is_empty() {
            return Tree::default();
        }
        if !batch.is_empty() {
            flush(&mut t, &mut batch, &mut level, &mut last, true);
        }
        while level.len() > 1 {
            let below = std::mem::take(&mut level);
            let mut batch: Vec<&[u8]> = Vec::new();
            let mut last: Option<&[u8]> = None;
            let mut size = 0;
            for k in &below {
                if batch.len() >= 2 && size + k.len() + 2 > MAX_BYTES * 9 / 10 {
                    flush(&mut t, &mut batch, &mut level, &mut last, false);
                    size = 0;
                }
                size += k.len() + 2;
                batch.push(k);
            }
            flush(&mut t, &mut batch, &mut level, &mut last, false);
        }
        t.root = t.nodes.len() as u32 - 1;
        t.share.now(t.mem());
        t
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
        let n = &t.nodes[at as usize];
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
    fn same(t: &Tree, m: &BTreeSet<Vec<u8>>) {
        assert_eq!(t.len, m.len());
        assert_eq!(t.held, t.nodes.iter().map(Node::mem).sum::<usize>(), "memory is counted wrong");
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

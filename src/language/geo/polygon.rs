//! Lines, loops, polygons and circles on the sphere.
use crate::base::work;
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI};
use super::P3;
use super::cells::Leaf;
use super::shape::close;
use super::sphere::{Crosser, GROUP, Lng, Rect, Tree, Wedge, add, angle, arc_box, ccw, cross, dot, edge_distance, lat, lng, mul, nearest_on, norm2, normal, ordered, ortho, sub, unit, vertex_crossing, wedge, wedge_holds, wedge_meets};

/// A closed chain of edges and the part of the sphere on its left.
#[derive(Clone, Debug)]
pub(super) struct Loop {
    pub(super) v: Vec<P3>,
    /// Is ORIGIN inside?
    pub(super) origin: bool,
    pub(super) bound: Rect,
    pub(super) tree: Option<Tree>,
}
pub(super) fn origin() -> &'static P3 {
    static O: std::sync::LazyLock<P3> = std::sync::LazyLock::new(|| unit(&[0.00457, 1.0, 0.0321]));
    &O
}
impl Loop {
    pub(super) fn new(v: Vec<P3>) -> Loop {
        let tree = (v.len() > 4 * GROUP).then(|| Tree::new(&v));
        let mut l = Loop { v, origin: false, bound: Rect::FULL, tree };
        let inside = ordered(&ortho(l.at(1)), l.at(0), l.at(2), l.at(1));
        l.origin = inside != l.has(l.at(1));
        l.set_bound();
        l
    }
    pub(super) fn set_bound(&mut self) {
        let mut b = Rect::of(self.v.iter().chain([&self.v[0]]));
        self.bound = Rect::FULL;
        if self.has(&[0.0, 0.0, 1.0]) {
            b = Rect { lo: b.lo, hi: FRAC_PI_2, lng: Lng::FULL };
        }
        if b.lng.full() && self.has(&[0.0, 0.0, -1.0]) {
            b.lo = -FRAC_PI_2;
        }
        self.bound = b;
    }
    #[inline]
    pub(super) fn at(&self, i: usize) -> &P3 {
        &self.v[if i < self.v.len() { i } else { i % self.v.len() }]
    }
    pub(super) fn find(&self, p: &P3) -> Option<usize> {
        // counted from 1, so that a neighbour on both sides has a number
        (1..=self.v.len()).find(|&i| self.at(i) == p)
    }
    pub(super) fn has(&self, p: &P3) -> bool {
        if !self.bound.has(p) {
            return false;
        }
        let n = self.v.len();
        let mut c = Crosser::new(origin(), p, &self.v[0]);
        let Some(t) = &self.tree else {
            work::more(n / 4);
            return (1..=n).fold(self.origin, |s, i| s ^ c.odd(self.at(i)));
        };
        let mut inside = self.origin;
        t.along(&cross(origin(), p), &mut |s| {
            c.at(self.at(s));
            (s..(s + GROUP).min(n)).for_each(|i| inside ^= c.odd(self.at(i + 1)));
            false
        });
        inside
    }
    /// Can the smallest cell around p reach the border?
    pub(super) fn beside(&self, p: &P3) -> bool {
        let n = self.v.len();
        match &self.tree {
            Some(t) => t.near(&[p.map(|x| x - 1e-7), p.map(|x| x + 1e-7)], &mut |s| (s..(s + GROUP).min(n)).any(|i| close(&[*self.at(i), *self.at(i + 1)], p))),
            None => close(&self.v, p) || close(&[self.v[n - 1], self.v[0]], p),
        }
    }
    pub(super) fn turning(&self) -> f64 {
        let n = self.v.len();
        // from one canonical corner and direction, so that rotating or reversing the loop gives the same sum
        let first = (1..n).fold(0, |f, i| if self.v[i] < self.v[f] { i } else { f });
        let up = self.at(first + 1) < self.at(first + n - 1);
        let corner = |k: usize| {
            let at = |k: usize| self.at(if up { first + k } else { first + n * 2 - k });
            let (a, b, c) = (at(k + n - 1), at(k), at(k + 1));
            let t = angle(&normal(b, a), &normal(c, b));
            if ccw(a, b, c) > 0 { t } else { -t }
        };
        let sum: f64 = (1..n).fold(corner(0), |s, k| s + corner(k));
        if up { sum } else { -sum }
    }
    /// Covers half the sphere at most?
    pub(super) fn small(&self) -> bool {
        self.bound.lng.len() < PI || self.turning() >= -1e-14
    }
    pub(super) fn invert(&mut self) {
        self.v.reverse();
        self.tree = self.tree.as_ref().map(|_| Tree::new(&self.v));
        self.origin ^= true;
        if self.bound.lo > -FRAC_PI_2 && self.bound.hi < FRAC_PI_2 {
            self.bound = Rect::FULL;
        } else {
            self.set_bound();
        }
    }
    /// Runs `f` on each edge of this loop near the edge a-b: whether it crosses, and its number.
    pub(super) fn against<'a>(&'a self, a: &'a P3, b: &'a P3, from: usize, f: &mut dyn FnMut(i32, usize) -> bool) -> bool {
        let n = self.v.len();
        let mut c = Crosser::new(a, b, &self.v[0]);
        let mut run = |s: usize, e: usize| {
            c.at(self.at(s));
            (s..e).any(|i| {
                let x = c.next(self.at(i + 1));
                x >= 0 && f(x, i)
            })
        };
        match &self.tree {
            Some(t) => t.near(&arc_box(a, b), &mut |s| from < s + GROUP && run(s.max(from), (s + GROUP).min(n))),
            None => work::more(n / 4) && from < n && run(from, n),
        }
    }
    /// Do the borders cross? `f` sees the corners that meet and can end the search by returning true.
    pub(super) fn crosses(&self, b: &Loop, f: &mut dyn FnMut(&P3, &P3, &P3, &P3, &P3) -> bool) -> bool {
        let mut hit = false;
        for j in 0..b.v.len() {
            let stop = self.against(b.at(j), b.at(j + 1), 0, &mut |x, i| {
                hit = x > 0;
                hit || self.at(i + 1) == b.at(j + 1) && f(self.at(i), self.at(i + 1), self.at(i + 2), b.at(j), b.at(j + 2))
            });
            if stop || !work::more(1) {
                return hit;
            }
        }
        false
    }
    pub(super) fn holds(&self, b: &Loop) -> bool {
        if !self.bound.holds(&b.bound) || !self.has(b.at(0)) && self.find(b.at(0)).is_none() {
            return false;
        }
        let mut out = false;
        if self.crosses(b, &mut |a0, o, a2, b0, b2| {
            out = !wedge_holds(a0, o, a2, b0, b2);
            out
        }) || out
        {
            return false;
        }
        !(self.bound.union(&b.bound).full() && b.has(self.at(0)) && b.find(self.at(0)).is_none())
    }
    pub(super) fn meets(&self, b: &Loop) -> bool {
        if b.v.len() > self.v.len() {
            return b.meets(self);
        }
        if !self.bound.meets(&b.bound) {
            return false;
        }
        if self.has(b.at(0)) && self.find(b.at(0)).is_none() {
            return true;
        }
        let mut hit = false;
        self.crosses(b, &mut |a0, o, a2, b0, b2| {
            hit = wedge_meets(a0, o, a2, b0, b2);
            hit
        }) || hit
            || b.bound.holds(&self.bound) && b.has(self.at(0)) && b.find(self.at(0)).is_none()
    }
    /// 1: holds b. 0: does not. -1: the borders cross.
    pub(super) fn holds_or_crosses(&self, b: &Loop) -> i32 {
        if !self.bound.meets(&b.bound) {
            return 0;
        }
        let (mut cross, mut a_more, mut b_more, mut split) = (false, false, false, false);
        if self.crosses(b, &mut |a0, o, a2, b0, b2| {
            let w = wedge(a0, o, a2, b0, b2);
            a_more |= w == Wedge::Holds;
            b_more |= w == Wedge::Held;
            split |= w == Wedge::Apart;
            cross = w == Wedge::Overlap || a_more && b_more;
            cross
        }) || cross
        {
            return -1;
        }
        (!split && !b_more && self.bound.holds(&b.bound) && (self.has(b.at(0)) || self.find(b.at(0)).is_some())) as i32
    }
    /// Holds a loop that is known not to cross this one?
    pub(super) fn encloses(&self, b: &Loop) -> bool {
        self.bound.holds(&b.bound)
            && match self.find(b.at(1)) {
                None => self.has(b.at(1)),
                Some(m) => wedge_holds(self.at(m - 1), self.at(m), self.at(m + 1), b.at(0), b.at(2)),
            }
    }
    /// What is wrong with this as the border of an area?
    pub(super) fn fault(&self) -> Option<String> {
        if let Some(i) = self.v.iter().position(|p| (norm2(p) - 1.0).abs() > 1e-15) {
            return Some(format!("Vertex {i} is not unit length"));
        }
        let n = self.v.len();
        let mut seen: HashMap<[u64; 3], usize> = HashMap::with_capacity(n);
        for (i, p) in self.v.iter().enumerate() {
            if let Some(j) = seen.insert(p.map(bits), i) {
                return Some(format!("Duplicate vertices: {j} and {i}"));
            }
        }
        for i in 0..n {
            let mut hit = None;
            self.against(self.at(i), self.at(i + 1), i + 2, &mut |x, j| {
                hit = (x > 0).then_some(j);
                x > 0
            });
            if let Some(j) = hit {
                let at = |i| format!("[{:.7}, {:.7}]", lat(self.at(i)) * (180.0 / PI), lng(self.at(i)) * (180.0 / PI));
                return Some(format!("Edges {i} and {j} cross. Edge locations in degrees: {}-{} and {}-{}", at(i), at(i + 1), at(j), at(j + 1)));
            }
            if !work::more(1) {
                break;
            }
        }
        None
    }
}
/// Equal numbers give equal bits: there are two zeros.
pub(super) fn bits(x: f64) -> u64 {
    (x + 0.0).to_bits()
}

/// An outer loop with holes, each covering less than half the sphere.
#[derive(Clone, Debug)]
pub struct Polygon(pub(super) Vec<Loop>);
impl Polygon {
    pub(super) fn has(&self, p: &P3) -> bool {
        self.0.len() == 1 && self.0[0].has(p) || self.0.len() > 1 && self.0[0].bound.has(p) && self.0.iter().fold(false, |s, l| s ^ l.has(p))
    }
    /// 1 when b lies in the outer loop and in no hole.
    pub(super) fn loop_in(&self, b: &Loop) -> i32 {
        let mut inside = false;
        for l in &self.0 {
            match l.holds_or_crosses(b) {
                -1 => return -1,
                r => inside ^= r > 0,
            }
        }
        inside as i32
    }
    pub(super) fn holds(&self, b: &Polygon) -> bool {
        if self.0.len() == 1 && b.0.len() == 1 {
            return self.0[0].holds(&b.0[0]);
        }
        let (x, y) = (&self.0[0].bound, &b.0[0].bound);
        if !x.holds(y) && !x.lng.union(y.lng).full() {
            return false;
        }
        self.loop_in(&b.0[0]) > 0 && self.0[1..].iter().all(|h| b.loop_in(h) == 0)
    }
    pub(super) fn meets(&self, b: &Polygon) -> bool {
        if self.0.len() == 1 && b.0.len() == 1 {
            return self.0[0].meets(&b.0[0]);
        }
        let shell = |a: &Polygon, b: &Loop| {
            let mut inside = false;
            for l in &a.0 {
                if l.holds(b) {
                    inside ^= true;
                } else if !b.holds(l) && l.meets(b) {
                    return true;
                }
            }
            inside
        };
        self.0[0].bound.meets(&b.0[0].bound) && (shell(self, &b.0[0]) || shell(b, &self.0[0]))
    }
    /// Edges with the inside on their left.
    pub(super) fn edges(&self) -> impl Iterator<Item = (&P3, &P3)> {
        self.0.iter().enumerate().flat_map(|(k, l)| {
            let n = l.v.len();
            (0..n).map(move |i| if k > 0 { (l.at(2 * n - 1 - i), l.at(2 * n - 2 - i)) } else { (l.at(i), l.at(i + 1)) })
        })
    }
    pub(super) fn distance(&self, x: &P3) -> f64 {
        if self.has(x) {
            return 0.0;
        }
        nearest(x, self.edges())
    }
    /// The parts of a line inside (or, inverted, outside): how many, and whether one covers all of the line.
    pub(super) fn clip(&self, line: &[P3], invert: bool) -> (usize, bool) {
        const MERGE: f64 = 1.5e-15;
        let mut inside = self.has(&line[0]) ^ invert;
        let mut cuts: Vec<(f64, P3)> = vec![];
        let (mut parts, mut whole) = (0, true);
        let mut wide = false; // a part of no length covers nothing, not even a line like it
        let mut last: Option<(P3, usize)> = None; // where the last part ended, on which edge
        let tol = 1e-10 * (PI / 180.0);
        for j in 0..line.len() - 1 {
            let (a, b) = (&line[j], &line[j + 1]);
            let range = arc_box(a, b);
            let mut one = |c: &P3, d: &P3| {
                let mut x = Crosser::new(a, b, c);
                match x.next(d) {
                    1 => {
                        let p = meeting(a, b, c, d);
                        let (d0, d1) = (angle(&p, a), angle(&p, b));
                        cuts.push((d0 / (d0 + d1), p));
                    }
                    0 if vertex_crossing(a, b, c, d) => cuts.push(if a == c || a == d { (0.0, *a) } else { (1.0, *b) }),
                    _ => {}
                }
            };
            for (k, l) in self.0.iter().enumerate() {
                let n = l.v.len();
                let mut run = |s: usize, e: usize| {
                    for i in s..e {
                        let (p, q) = (l.at(i), l.at(i + 1));
                        if k > 0 { one(q, p) } else { one(p, q) }
                    }
                };
                match &l.tree {
                    Some(t) => _ = t.near(&range, &mut |s| (run(s, (s + GROUP).min(n)), false).1),
                    None => run(0, n),
                }
                work::more(n.min(200));
            }
            if inside {
                cuts.push((0.0, *a));
            }
            inside = cuts.len() % 2 == 1;
            if inside {
                cuts.push((1.0, *b));
            }
            cuts.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
            for c in cuts.chunks_exact(2).filter(|c| c[0] != c[1]) {
                let (v0, v1) = (&c[0].1, &c[1].1);
                match last {
                    Some((e, k)) if angle(&e, v0) <= MERGE => whole &= line[k + 1..=j].iter().all(|p| angle(p, &e) <= tol),
                    _ => {
                        parts += 1;
                        whole &= last.is_none() && line[..=j].iter().all(|p| angle(p, v0) <= tol);
                    }
                }
                wide |= angle(v0, v1) > MERGE;
                last = Some((*v1, j));
            }
            cuts.clear();
        }
        whole &= last.is_some_and(|(e, k)| line[k + 1..].iter().all(|p| angle(p, &e) <= tol));
        (parts, whole && wide && parts == 1)
    }
}
/// Where two crossing edges meet.
pub(super) fn meeting(a0: &P3, a1: &P3, b0: &P3, b1: &P3) -> P3 {
    let (na, nb) = (unit(&normal(a0, a1)), unit(&normal(b0, b1)));
    let mut x = unit(&normal(&na, &nb));
    if dot(&x, &add(&add(a0, a1), &add(b0, b1))) < 0.0 {
        x = mul(-1.0, &x);
    }
    if ordered(a0, &x, a1, &na) && ordered(b0, &x, b1, &nb) {
        return x;
    }
    // nearly parallel edges: one of the end points then
    let mut best = (10.0, x);
    for (p, q0, q1, n) in [(a0, b0, b1, &nb), (a1, b0, b1, &nb), (b0, a0, a1, &na), (b1, a0, a1, &na)] {
        let d = norm2(&sub(&x, p));
        if ordered(q0, p, q1, n) && (d < best.0 || d == best.0 && *p < best.1) {
            best = (d, *p);
        }
    }
    best.1
}
/// The distance to the nearest place on the nearest edge, which rounds otherwise than the distance to that edge.
pub(super) fn nearest<'a>(x: &P3, edges: impl Iterator<Item = (&'a P3, &'a P3)>) -> f64 {
    let mut best = 10.0;
    let mut at = None;
    for (a, b) in edges {
        let d = edge_distance(x, a, b);
        if d < best {
            best = d;
            at = Some((a, b));
        }
    }
    // seen from the pole of an edge's great circle no place is the nearest, and the one found can be anywhere
    // (MongoDB takes it all the same, and then loses the document)
    at.map(|(a, b)| angle(x, &nearest_on(x, a, b))).filter(|d| (d - best).abs() < 1e-7).unwrap_or(best)
}
pub(super) fn line_distance(l: &[P3], x: &P3) -> f64 {
    if l.len() == 1 { angle(x, &l[0]) } else { nearest(x, l.windows(2).map(|w| (&w[0], &w[1]))) }
}
pub(super) fn lines_meet(a: &[P3], b: &[P3]) -> bool {
    Rect::of(a.iter()).meets(&Rect::of(b.iter()))
        && a.windows(2).any(|e| {
            let mut c = Crosser::new(&e[0], &e[1], &b[0]);
            work::more(b.len() / 4) && b[1..].iter().any(|d| c.next(d) >= 0)
        })
}

/// A polygon that means what lies on the left of its border, however large.
#[derive(Clone, Debug)]
pub struct Strict {
    pub(super) all: Loop,
    /// The side of the border that is smaller, and whether that is the inside.
    pub(super) half: Polygon,
    pub(super) same: bool,
}
impl Strict {
    pub(super) fn new(l: Loop) -> Strict {
        let same = l.small();
        let mut h = l.clone();
        if !same {
            h.invert();
        }
        Strict { all: l, half: Polygon(vec![h]), same }
    }
    pub(super) fn holds(&self, b: &Polygon) -> bool {
        if self.same { self.half.holds(b) } else { !self.half.meets(b) }
    }
    /// Does a line reach the border, even at a corner only?
    pub(super) fn touches(&self, l: &[P3]) -> bool {
        let v = &self.all.v;
        l.windows(2).any(|e| {
            let mut c = Crosser::new(&e[0], &e[1], &v[0]);
            work::more(v.len() / 4) && v[1..].iter().chain(&v[..1]).any(|d| c.next(d) >= 0)
        })
    }
    pub(super) fn meets(&self, b: &Polygon) -> bool {
        if self.same { self.half.meets(b) } else { !self.half.holds(b) }
    }
}

/// A circle on the sphere: its axis and the height of the part it cuts off.
#[derive(Clone, Copy, Debug)]
pub struct Round {
    pub(super) axis: P3,
    pub(super) height: f64,
}
impl Round {
    /// `radius` in radians.
    pub fn new(axis: P3, radius: f64) -> Round {
        let s = (0.5 * radius).sin();
        Round { axis, height: if radius >= PI { 2.0 } else { 2.0 * s * s } }
    }
    pub(super) fn radius(&self) -> f64 {
        if self.height < 0.0 { -1.0 } else { 2.0 * (0.5 * self.height).sqrt().asin() }
    }
    pub(super) fn has(&self, p: &P3) -> bool {
        norm2(&sub(&self.axis, p)) <= 2.0 * self.height
    }
    /// The rest of the sphere, as its axis and radius.
    pub(super) fn rest(&self) -> (P3, f64) {
        (mul(-1.0, &self.axis), Round { axis: self.axis, height: if self.height >= 2.0 { -1.0 } else { 2.0 - self.height.max(0.0) } }.radius())
    }
    pub(super) fn meets(&self, c: &Leaf) -> bool {
        let v = c.corners();
        if v.iter().any(|p| self.has(p)) {
            return true;
        }
        if self.height >= 1.0 || self.height < 0.0 {
            return false;
        }
        if c.has(&self.axis) {
            return true;
        }
        let sin2 = self.height * (2.0 - self.height);
        for k in 0..4 {
            let e = c.side(k);
            let d = dot(&self.axis, &e);
            if d > 0.0 {
                continue;
            }
            if d * d > sin2 * norm2(&e) {
                return false;
            }
            let dir = cross(&e, &self.axis);
            if dot(&dir, &v[k]) < 0.0 && dot(&dir, &v[(k + 1) & 3]) > 0.0 {
                return true;
            }
        }
        false
    }
}

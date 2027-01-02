//! The numbers of cells, which an index can hold, and which cells a shape needs.
use super::shape::Shape::*;
use crate::base::work;
use std::f64::consts::{FRAC_PI_2, PI};
use super::{P2, P3};
use super::polygon::Round;
use super::shape::{Shape, flat_distance, in_flat};
use super::sphere::{Lng, Rect, edge_distance, lat, lng, major, mul, unit};

// ---- cells ----

/// Face of the cube around the sphere that a point is on, and where on it.
pub(super) fn face_uv(p: &P3) -> (usize, P2) {
    let m = major(p);
    let f = if p[m] < 0.0 { m + 3 } else { m };
    (f, on_face(f, p))
}
pub(super) fn on_face(f: usize, p: &P3) -> P2 {
    match f {
        0 => [p[1] / p[0], p[2] / p[0]],
        1 => [-p[0] / p[1], p[2] / p[1]],
        2 => [-p[0] / p[2], -p[1] / p[2]],
        3 => [p[2] / p[0], p[1] / p[0]],
        4 => [p[2] / p[1], -p[0] / p[1]],
        _ => [-p[1] / p[2], -p[0] / p[2]],
    }
}
pub(super) fn from_face(f: usize, [u, v]: P2) -> P3 {
    match f {
        0 => [1.0, u, v],
        1 => [-u, 1.0, v],
        2 => [-u, -v, 1.0],
        3 => [-1.0, -v, -u],
        4 => [v, -1.0, -u],
        _ => [v, u, -1.0],
    }
}
/// Cells of a level are to be about equally large, so places on a face are bent.
pub(super) fn bend(s: f64) -> f64 {
    if s >= 0.5 { (1.0 / 3.0) * (4.0 * s * s - 1.0) } else { (1.0 / 3.0) * (1.0 - 4.0 * (1.0 - s) * (1.0 - s)) }
}
pub(super) fn unbend(u: f64) -> f64 {
    if u >= 0.0 { 0.5 * (1.0 + 3.0 * u).sqrt() } else { 1.0 - 0.5 * (1.0 - 3.0 * u).sqrt() }
}
pub(super) const LEVELS: u32 = 30;
pub(super) const SIDE: i64 = 1 << LEVELS;
pub(super) fn face_ij(p: &P3) -> (usize, [i64; 2]) {
    let (f, uv) = face_uv(p);
    (f, uv.map(|u| ((SIDE as f64 * unbend(u) - 0.5).round_ties_even() as i64).clamp(0, SIDE - 1)))
}
/// Order of a cell's quarters along the curve, for each way the curve can run, and how it runs in each quarter.
pub(super) const QUARTER: [[u8; 4]; 4] = [[0, 1, 3, 2], [0, 2, 3, 1], [3, 2, 0, 1], [3, 1, 0, 2]];
pub(super) const RUNS: [u8; 4] = [1, 0, 0, 3];
/// Five steps along the curve at once: for each way it can run and the five bits of i and of j, the ten bits of the number, and how the
/// curve runs then in the two above them.
pub(super) static STEPS: [[u16; 1024]; 4] = {
    let mut t = [[0; 1024]; 4];
    let mut at = 0;
    while at < 4 * 1024 {
        let (mut id, mut run, mut b) = (0, at / 1024, 5);
        while b > 0 {
            b -= 1;
            let q = ((at >> (5 + b) & 1) << 1 | (at >> b & 1)) as u8;
            let mut k = 0;
            while QUARTER[run][k] != q {
                k += 1;
            }
            id = id << 2 | k;
            run ^= RUNS[k] as usize;
        }
        t[at / 1024][at % 1024] = (run << 10 | id) as u16;
        at += 1;
    }
    t
};
pub(super) fn cell_id(f: usize, [i, j]: [i64; 2]) -> u64 {
    let (mut id, mut run) = (f as u64, f & 1);
    for b in (0..LEVELS / 5).rev() {
        let five = |x: i64| (x >> (5 * b) & 31) as usize;
        let k = STEPS[run][five(i) << 5 | five(j)];
        id = id << 10 | (k & 1023) as u64;
        run = (k >> 10) as usize;
    }
    id << 1 | 1
}
/// The smallest cell around a point. Everything is measured against it, so shapes match points a centimetre away.
pub(super) struct Leaf {
    pub(super) f: usize,
    pub(super) uv: [P2; 2],
}
impl Leaf {
    pub(super) fn new(p: &P3) -> Leaf {
        let (f, ij) = face_ij(p);
        let at = |i: i64| bend((1.0 / SIDE as f64) * i as f64);
        Leaf { f, uv: ij.map(|i| [at(i), at(i + 1)]) }
    }
    pub(super) fn raw(&self, i: usize, j: usize) -> P3 {
        from_face(self.f, [self.uv[0][i], self.uv[1][j]])
    }
    pub(super) fn corners(&self) -> [P3; 4] {
        [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(i, j)| unit(&self.raw(i, j)))
    }
    /// Inward normal of a side.
    pub(super) fn side(&self, k: usize) -> P3 {
        let [u, v] = self.uv;
        let un = |u: f64| [[u, -1.0, 0.0], [1.0, u, 0.0], [1.0, 0.0, u], [-u, 0.0, 1.0], [0.0, -u, 1.0], [0.0, -1.0, -u]][self.f];
        let vn = |v: f64| [[-v, 0.0, 1.0], [0.0, -v, 1.0], [0.0, -1.0, -v], [v, -1.0, 0.0], [1.0, v, 0.0], [1.0, 0.0, v]][self.f];
        match k {
            0 => vn(v[0]),
            1 => un(u[1]),
            2 => mul(-1.0, &vn(v[1])),
            _ => mul(-1.0, &un(u[0])),
        }
    }
    pub(super) fn has(&self, p: &P3) -> bool {
        let front = if self.f < 3 { p[self.f] > 0.0 } else { p[self.f - 3] < 0.0 };
        front && (0..2).all(|d| (self.uv[d][0]..=self.uv[d][1]).contains(&on_face(self.f, p)[d]))
    }
    pub(super) fn bound(&self) -> Rect {
        let [u, v] = self.uv.map(|x| x[0] + x[1]);
        // the corners furthest north and south, east and west
        let i = if matches!(self.f, 0 | 1 | 2 | 5) { u < 0.0 } else { u > 0.0 } as usize;
        let j = if matches!(self.f, 0 | 1) { v > 0.0 } else { v < 0.0 } as usize;
        const ERR: f64 = 1.0 / (1u64 << 51) as f64;
        let (a, b) = (lat(&self.raw(i, j)), lat(&self.raw(1 - i, 1 - j)));
        let (lo, hi) = ((a.min(b) - ERR).max(-FRAC_PI_2), (a.max(b) + ERR).min(FRAC_PI_2));
        if lo == -FRAC_PI_2 || hi == FRAC_PI_2 {
            return Rect { lo, hi, lng: Lng::FULL };
        }
        Rect { lo, hi, lng: Lng::pair(lng(&self.raw(i, 1 - j)), lng(&self.raw(1 - i, j))).wider(ERR) }
    }
}

// ---- cells for indexes ----
//
// The sphere is split into six faces of a cube, and each face into quarters, thirty times over. A cell's number holds the
// quarters taken, along a curve that keeps neighbours together, and then a 1; all cells inside a cell lie in one range of
// numbers around it. A document gets the number of each of `cells`, and a query reads the ranges of `cover`.

/// How far from a shape a point may lie and still match it: the size of the smallest cells, with room to spare.
pub(super) const SLACK: f64 = 8e-9;
/// Finest level for shapes that are not points, whose cells are still wider than the slack.
pub(super) const FINEST: u32 = 24;

#[derive(Clone, Copy)]
pub(super) struct Cell {
    pub(super) f: usize,
    pub(super) level: u32,
    pub(super) ij: [i64; 2],
}
impl Cell {
    pub(super) fn quarters(self) -> [Cell; 4] {
        [0, 1, 2, 3].map(|q| Cell { level: self.level + 1, ij: [self.ij[0] * 2 + (q >> 1), self.ij[1] * 2 + (q & 1)], ..self })
    }
    pub(super) fn uv(self) -> [P2; 2] {
        let w = 1.0 / (1i64 << self.level) as f64;
        self.ij.map(|i| [bend(i as f64 * w), bend((i + 1) as f64 * w)])
    }
    pub(super) fn centre(self) -> P3 {
        let w = 1.0 / (1i64 << self.level) as f64;
        unit(&from_face(self.f, self.ij.map(|i| bend((i as f64 + 0.5) * w))))
    }
    pub(super) fn id(self) -> u64 {
        let up = LEVELS - self.level;
        let low = 1u64 << (2 * up);
        cell_id(self.f, self.ij.map(|i| i << up)) & !(low * 2 - 1) | low
    }
    /// Does the edge pass within the slack? On the plane of a face edges are straight, and so are cells.
    pub(super) fn touches(self, a: &P3, b: &P3) -> bool {
        let split = |p: &P3| match self.f {
            0 => [p[0], p[1], p[2]],
            1 => [p[1], -p[0], p[2]],
            2 => [p[2], -p[0], -p[1]],
            3 => [-p[0], -p[2], -p[1]],
            4 => [-p[1], -p[2], p[0]],
            _ => [-p[2], p[1], p[0]],
        };
        let [u, v] = self.uv();
        let sides = |p: &P3| {
            let [w, x, y] = split(p);
            [w, x - u[0] * w, u[1] * w - x, y - v[0] * w, v[1] * w - y]
        };
        let (a, b) = (sides(a), sides(b));
        clip(a.iter().zip(&b).map(|(a, b)| (a + SLACK, b + SLACK)))
    }
    pub(super) fn distance(self, x: &P3) -> f64 {
        if self.touches(x, x) {
            return 0.0;
        }
        let [u, v] = self.uv();
        let c = [[u[0], v[0]], [u[1], v[0]], [u[1], v[1]], [u[0], v[1]]].map(|p| unit(&from_face(self.f, p)));
        (0..4).map(|k| edge_distance(x, &c[k], &c[(k + 1) & 3])).fold(f64::MAX, f64::min)
    }
}
/// Is there a point on a segment where every one of these values, given at its ends, is positive?
pub(super) fn clip(sides: impl Iterator<Item = (f64, f64)>) -> bool {
    let (mut from, mut to) = (0.0f64, 1.0f64);
    for (a, b) in sides {
        if a < 0.0 && b < 0.0 {
            return false;
        }
        if a < 0.0 {
            from = from.max(a / (a - b));
        } else if b < 0.0 {
            to = to.min(a / (a - b));
        }
    }
    from <= to + 1e-12
}
pub(super) fn edges(s: &Shape, o: &mut Vec<(P3, P3)>) {
    match s {
        Point(p) => o.extend(p.on.map(|p| (p, p))),
        Line(l) => o.extend(l.windows(2).map(|w| (w[0], w[1]))),
        Poly(p) => o.extend(p.edges().map(|(a, b)| (*a, *b))),
        Big(b) => o.extend(b.half.edges().map(|(a, b)| (*a, *b))),
        Many(v) => v.iter().for_each(|s| edges(s, o)),
        _ => {}
    }
}
pub(super) fn area_has(s: &Shape, p: &P3) -> bool {
    match s {
        Poly(a) => a.has(p),
        Big(a) => a.all.has(p),
        Many(v) => v.iter().any(|s| area_has(s, p)),
        _ => false,
    }
}
/// A cell yet to be split, and the edges that come near it.
pub(super) type Open = (Cell, Vec<u32>);
pub(super) fn covering(s: &Shape, max: usize) -> Vec<Cell> {
    let mut all = vec![];
    edges(s, &mut all);
    let look = |c: Cell, from: &[u32]| -> Option<(Open, bool)> {
        if let Cap(a) = s {
            if c.distance(&a.axis) > a.radius() + SLACK {
                return None;
            }
            let (x, r) = a.rest();
            return Some(((c, vec![]), c.distance(&x) > r + SLACK));
        }
        work::more(from.len() / 2 + 1);
        let e: Vec<u32> = from.iter().copied().filter(|&i| c.touches(&all[i as usize].0, &all[i as usize].1)).collect();
        // with no edge near, the cell is all inside or all outside
        let whole = e.is_empty();
        (!whole || area_has(s, &c.centre())).then_some(((c, e), whole))
    };
    let mut out = vec![];
    let mut open = std::collections::VecDeque::new();
    let every: Vec<u32> = (0..all.len() as u32).collect();
    let add = |x: Option<(Open, bool)>, out: &mut Vec<Cell>, open: &mut std::collections::VecDeque<Open>| match x {
        Some((o, true)) => out.push(o.0),
        Some((o, false)) => open.push_back(o),
        None => {}
    };
    for f in 0..6 {
        add(look(Cell { f, level: 0, ij: [0, 0] }, &every), &mut out, &mut open);
    }
    // the largest first
    while let Some((c, e)) = open.pop_front() {
        let parts: Vec<_> = if c.level < FINEST && work::more(1) { c.quarters().into_iter().filter_map(|q| look(q, &e)).collect() } else { vec![] };
        if parts.is_empty() || parts.len() > 1 && out.len() + open.len() + parts.len() > max {
            out.push(c);
        } else {
            parts.into_iter().for_each(|p| add(Some(p), &mut out, &mut open));
        }
    }
    out
}
/// The smallest cell at a point of the sphere.
pub fn cell(p: &P3) -> u64 {
    let (f, ij) = face_ij(p);
    cell_id(f, ij)
}
/// The cells an index holds for a stored shape: one per point, and at most about `max` for anything else.
pub fn cells(s: &Shape, max: usize) -> Vec<u64> {
    let mut v = match s {
        Point(p) => p.on.iter().map(cell).collect(),
        Many(m) if m.iter().all(|s| matches!(s, Point(_))) => m.iter().flat_map(|s| cells(s, 1)).collect(),
        _ => covering(s, max).into_iter().map(Cell::id).collect::<Vec<_>>(),
    };
    v.sort_unstable();
    v.dedup();
    v
}
/// Ranges (both ends included, sorted, apart) with the numbers of every cell that a shape matching s can have: the cells
/// in at most about `max` cells around s, and single numbers for the larger cells around those.
pub fn cover(s: &Shape, max: usize) -> Vec<(u64, u64)> {
    let mut v = vec![];
    for c in covering(s, max.max(1)) {
        let id = c.id();
        let low = id & id.wrapping_neg();
        v.push((id - (low - 1), id + (low - 1)));
        for level in 0..c.level {
            let id = Cell { level, ij: c.ij.map(|i| i >> (c.level - level)), ..c }.id();
            v.push((id, id));
        }
    }
    // numbers are odd or cells of their own level
    join(v, 2)
}
/// Sorts ranges and makes one of those that start no more than `gap` after the one before ends.
pub(super) fn join(mut v: Vec<(u64, u64)>, gap: u64) -> Vec<(u64, u64)> {
    v.sort_unstable();
    let mut o: Vec<(u64, u64)> = vec![];
    for (a, b) in v {
        match o.last_mut() {
            Some(l) if a <= l.1.saturating_add(gap) => l.1 = l.1.max(b),
            _ => o.push((a, b)),
        }
    }
    o
}

/// The cells of a 2d index: a square of the plane, halved `bits` times each way.
#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub bits: u32,
    pub min: f64,
    pub max: f64,
}
impl Default for Grid {
    fn default() -> Grid {
        Grid { bits: 26, min: -180.0, max: 180.0 }
    }
}
impl Grid {
    pub(super) fn ij(&self, p: P2) -> Option<[u64; 2]> {
        let n = (1u64 << self.bits) as f64;
        // the upper end belongs to the last cell
        p.iter().all(|x| (self.min..=self.max).contains(x)).then(|| p.map(|x| (((x - self.min) / (self.max - self.min) * n) as u64).min((1 << self.bits) - 1)))
    }
    pub(super) fn number(&self, ij: [u64; 2], level: u32) -> u64 {
        // puts a zero before each of the lowest 32 bits
        let apart = |x: u64| {
            let x = (x | x << 16) & 0x0000_FFFF_0000_FFFF;
            let x = (x | x << 8) & 0x00FF_00FF_00FF_00FF;
            let x = (x | x << 4) & 0x0F0F_0F0F_0F0F_0F0F;
            let x = (x | x << 2) & 0x3333_3333_3333_3333;
            (x | x << 1) & 0x5555_5555_5555_5555
        };
        let low = |x: u64| apart(x & ((1 << level) - 1));
        (low(ij[0]) << 1 | low(ij[1])) << (2 * (self.bits - level))
    }
    /// The number of a point's cell, or None outside the square.
    pub fn cell(&self, p: P2) -> Option<u64> {
        self.ij(p).map(|ij| self.number(ij, self.bits))
    }
    /// Ranges (both ends included, sorted, apart) with the cell of every point that can be in s. Shapes on the sphere other
    /// than circles are not narrowed.
    pub fn cover(&self, s: &Shape, max: usize) -> Vec<(u64, u64)> {
        let size = self.max - self.min;
        // (what lies far from zero is known less well)
        let slack = size * 1e-12 + self.min.abs().max(self.max.abs()) * 16.0 * f64::EPSILON;
        let rects = if let Cap(c) = s { degrees(c) } else { vec![] };
        // 0: apart, 1: touching, 2: the square is all inside
        let look = |lo: P2, hi: P2| -> u8 {
            let (lo, hi) = (lo.map(|x| x - slack), hi.map(|x| x + slack));
            let rect = |a: &P2, b: &P2| {
                if (0..2).any(|i| a[i] > hi[i] || b[i] < lo[i]) {
                    0
                } else if (0..2).all(|i| a[i] <= lo[i] && b[i] >= hi[i]) {
                    2
                } else {
                    1
                }
            };
            match s {
                Frame(a, b) => rect(a, b),
                Cap(_) => rects.iter().map(|(a, b)| rect(a, b)).max().unwrap_or(0),
                Circle(c, r) => {
                    let near: P2 = std::array::from_fn(|i| c[i].clamp(lo[i], hi[i]));
                    let far: P2 = std::array::from_fn(|i| if (c[i] - lo[i]).abs() > (hi[i] - c[i]).abs() { lo[i] } else { hi[i] });
                    let r = (r * (1.0 + 1e-12) + slack, r * (1.0 - 1e-12) - slack);
                    if flat_distance(*c, near) > r.0 { 0 } else { 1 + (flat_distance(*c, far) < r.1) as u8 }
                }
                Flat(v) => {
                    work::more(v.len());
                    let sides = |p: P2| [p[0] - lo[0], hi[0] - p[0], p[1] - lo[1], hi[1] - p[1]];
                    if (0..v.len()).any(|i| clip(sides(v[i]).into_iter().zip(sides(v[(i + 1) % v.len()])))) { 1 } else { 2 * in_flat(v, [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0]) as u8 }
                }
                _ => 2,
            }
        };
        let mut out = vec![];
        let mut open = std::collections::VecDeque::from([([0u64; 2], 0u32)]);
        while let Some((ij, level)) = open.pop_front() {
            let w = size / (1u64 << (level + 1).min(63)) as f64;
            let mut parts = vec![];
            if level < self.bits && work::more(1) {
                for q in 0..4u64 {
                    let c = [ij[0] * 2 + (q >> 1), ij[1] * 2 + (q & 1)];
                    let lo = c.map(|i| self.min + i as f64 * w);
                    match look(lo, lo.map(|x| x + w)) {
                        0 => {}
                        k => parts.push((c, k == 2)),
                    }
                }
                if parts.is_empty() {
                    continue;
                }
            }
            if parts.is_empty() || parts.len() > 1 && out.len() + open.len() + parts.len() > max.max(1) {
                let n = self.number(ij, level);
                out.push((n, n | ((1u64 << (2 * (self.bits - level))) - 1)));
                continue;
            }
            for (c, whole) in parts {
                if whole {
                    let n = self.number(c, level + 1);
                    out.push((n, n | ((1u64 << (2 * (self.bits - level - 1))) - 1)));
                } else {
                    open.push_back((c, level + 1));
                }
            }
        }
        join(out, 1)
    }
}
/// Rectangles of longitude and latitude around a circle on the sphere; two when it lies over 180 degrees.
pub(super) fn degrees(c: &Round) -> Vec<(P2, P2)> {
    const D: f64 = 180.0 / PI;
    let (y, x, r) = (lat(&c.axis), lng(&c.axis), c.radius() + SLACK);
    let (lo, hi) = ((y - r) * D, (y + r) * D);
    let wide = r.sin() / y.cos();
    if lo <= -90.0 || hi >= 90.0 || r >= FRAC_PI_2 || !(wide < 1.0) {
        return vec![([-180.0, lo.max(-90.0)], [180.0, hi.min(90.0)])];
    }
    let w = wide.asin() * D + 1e-9;
    let (a, b) = (x * D - w, x * D + w);
    let mut v = vec![([a.max(-180.0), lo], [b.min(180.0), hi])];
    if a <= -180.0 {
        v.push(([a + 360.0, lo], [180.0, hi]));
    }
    if b >= 180.0 {
        v.push(([-180.0, lo], [b - 360.0, hi]));
    }
    v
}

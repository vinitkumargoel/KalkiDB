//! What lies in what, for all kinds of shapes.
use crate::base::work;
use super::{P2, P3};
use super::cells::{Leaf, face_ij};
use super::polygon::{Loop, Polygon, Round, Strict, line_distance, lines_meet};
use super::sphere::{Crosser, angle, cross, dot, norm2};

#[derive(Clone, Copy, Debug)]
pub struct Pt {
    pub xy: P2,
    /// Its place on the sphere, when it has one and was asked for.
    pub on: Option<P3>,
}
#[derive(Clone, Debug)]
pub enum Shape {
    Point(Pt),
    Line(Vec<P3>),
    Poly(Polygon),
    Big(Box<Strict>),
    Many(Vec<Shape>),
    Cap(Round),
    // in the plane
    Frame(P2, P2),
    Flat(Vec<P2>),
    Circle(P2, f64),
}
use Shape::*;

impl Shape {
    /// Does it lie in the plane, where only points can be in it?
    pub fn flat(&self) -> bool {
        matches!(self, Frame(..) | Flat(_) | Circle(..))
    }
    /// Can other shapes be within it?
    pub fn is_area(&self) -> bool {
        match self {
            Point(_) | Line(_) => false,
            Many(v) => v.iter().any(Shape::is_area),
            _ => true,
        }
    }
    /// Can $geoIntersects take it?
    pub fn is_round(&self) -> bool {
        match self {
            Point(p) => p.on.is_some(),
            _ => !self.flat(), // it does take a circle, which then meets nothing
        }
    }
    /// Is o wholly in this area? Borders belong to it, as far as rounding lets them.
    pub fn holds(&self, o: &Shape) -> bool {
        match (self, o) {
            (_, Many(_)) if self.flat() => false,
            (_, Many(v)) => v.iter().all(|o| self.holds(o)),
            (Many(v), _) => v.iter().any(|s| s.holds(o)),
            (Frame(a, b), Point(p)) => (0..2).all(|i| p.xy[i] >= a[i] && p.xy[i] <= b[i]),
            (Circle(c, r), Point(p)) => in_circle(*c, *r, p.xy),
            (Flat(v), Point(p)) => in_flat(v, p.xy),
            (Poly(a), Point(p)) => p.on.is_some_and(|p| a.has(&p) || poly_at(a, &p)),
            (Big(a), Point(p)) => p.on.is_some_and(|p| a.all.has(&p) || loop_at(&a.all, &p)),
            (Cap(a), Point(p)) => p.on.is_some_and(|p| a.meets(&Leaf::new(&p))),
            (Poly(a), Line(l)) => a.clip(l, false).1,
            (Big(a), Line(l)) => a.half.clip(l, a.same).0 == 0,
            (Cap(a), Line(l)) => {
                let (x, r) = a.rest();
                line_distance(l, &x) >= r
            }
            (Poly(a), Poly(b)) => a.holds(b),
            (Big(a), Poly(b)) => a.holds(b),
            (Cap(a), Poly(b)) => {
                let (x, r) = a.rest();
                b.distance(&x) >= r
            }
            _ => false,
        }
    }
    /// Do the two have a point in common? For shapes on the sphere.
    pub fn meets(&self, o: &Shape) -> bool {
        match (self, o) {
            (_, Many(v)) => v.iter().any(|o| self.meets(o)),
            (Many(v), _) => v.iter().any(|s| s.meets(o)),
            (Point(a), Point(b)) => a.on.zip(b.on).is_some_and(|(a, b)| face_ij(&a) == face_ij(&b)),
            (Point(p), x) | (x, Point(p)) => p.on.is_some_and(|p| match x {
                Line(l) => line_at(l, &p),
                Poly(a) => poly_at(a, &p),
                Big(a) => loop_at(&a.all, &p),
                _ => false,
            }),
            (Line(a), Line(b)) => lines_meet(a, b),
            (Line(l), Poly(a)) | (Poly(a), Line(l)) => a.clip(l, false).0 > 0,
            (Line(l), Big(a)) | (Big(a), Line(l)) => a.all.has(&l[0]) || a.touches(l),
            (Poly(a), Poly(b)) => a.meets(b),
            (Big(a), Poly(b)) | (Poly(b), Big(a)) => a.meets(b),
            _ => false,
        }
    }
    /// Distance from a place on the sphere, in radians.
    pub fn distance(&self, x: &P3) -> Option<f64> {
        match self {
            Point(p) => p.on.map(|p| angle(x, &p)),
            Line(l) => Some(line_distance(l, x)),
            Poly(p) => Some(p.distance(x)),
            Many(v) => v.iter().filter_map(|s| s.distance(x)).min_by(f64::total_cmp),
            _ => None,
        }
    }
}
/// Does the smallest cell around the point meet the loop? Far from the border that is so when the point is inside.
pub(super) fn loop_at(l: &Loop, p: &P3) -> bool {
    if l.beside(p) { at_leaf(l, p).is_some_and(|c| c.meets(l)) } else { l.has(p) }
}
pub(super) fn at_leaf(l: &Loop, p: &P3) -> Option<Loop> {
    let c = Leaf::new(p);
    l.bound.meets(&c.bound()).then(|| Loop::new(c.corners().to_vec()))
}
pub(super) fn poly_at(a: &Polygon, p: &P3) -> bool {
    if a.0.len() == 1 {
        return loop_at(&a.0[0], p);
    }
    if a.0.iter().any(|l| l.beside(p)) { at_leaf(&a.0[0], p).is_some_and(|c| a.meets(&Polygon(vec![c]))) } else { a.has(p) }
}
/// Can the smallest cell around p reach an edge of the chain? Saves the exact test nearly always.
pub(super) fn close(v: &[P3], p: &P3) -> bool {
    let test = |a: &P3, b: &P3| {
        let n = cross(a, b);
        let (d, m) = (dot(&n, p), norm2(&n));
        m < 1e-12 || d * d <= 1e-16 * m
    };
    v.windows(2).any(|e| test(&e[0], &e[1]))
}
pub(super) fn line_at(l: &[P3], p: &P3) -> bool {
    if !close(l, p) {
        return false;
    }
    let c = Leaf::new(p);
    let v = c.corners();
    l.iter().any(|p| c.has(p))
        || (0..4).any(|j| {
            let mut x = Crosser::new(&v[j], &v[(j + 1) & 3], &l[0]);
            l[1..].iter().any(|d| x.next(d) >= 0)
        })
}
pub(super) fn flat_distance(a: P2, b: P2) -> f64 {
    let (x, y) = (a[0] - b[0], a[1] - b[1]);
    (x * x + y * y).sqrt()
}
pub(super) fn in_circle(c: P2, r: f64, p: P2) -> bool {
    // straight above or beside the centre no root is taken, which rounds differently
    match (0..2).find(|&i| c[i] == p[i]) {
        Some(i) => c[1 - i].max(p[1 - i]) <= c[1 - i].min(p[1 - i]) + r,
        None => flat_distance(c, p) <= r,
    }
}
/// Counts the edges to the right of p.
pub(super) fn in_flat(v: &[P2], p: P2) -> bool {
    work::more(v.len() / 4);
    let mut odd = false;
    let mut a = v[0];
    for i in 1..=v.len() {
        let b = v[i % v.len()];
        // corners and level edges are inside
        if p == a || p == b || a[1] == b[1] && p[1] == a[1] && (a[0].min(b[0])..=a[0].max(b[0])).contains(&p[0]) {
            return true;
        }
        if p[1] > a[1].min(b[1]) && p[1] <= a[1].max(b[1]) && p[0] <= a[0].max(b[0]) && a[1] != b[1] {
            let x = (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]) + a[0];
            if a[0] == b[0] && p[0] == a[0] {
                return true; // and so are upright ones
            }
            odd ^= a[0] == b[0] || p[0] <= x;
        }
        a = b;
    }
    odd
}

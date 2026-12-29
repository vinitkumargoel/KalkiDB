//! Shapes on the sphere and in the plane: reading them from documents, what lies in what, how far apart things are, and
//! cells that an index can hold. The sphere's arithmetic follows Google's S2 geometry library (Apache 2.0) operation by
//! operation, as MongoDB uses it, because answers at borders depend on every rounding.
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::json;
use crate::types::show::general;
use crate::base::work;
use std::collections::HashMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// The earth's radius in metres, as MongoDB has it.
pub const EARTH: f64 = 6378100.0;
pub type P2 = [f64; 2];
pub type P3 = [f64; 3];

// ---- vectors ----

fn add(a: &P3, b: &P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
fn sub(a: &P3, b: &P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn mul(k: f64, a: &P3) -> P3 {
    [k * a[0], k * a[1], k * a[2]]
}
#[inline]
fn dot(a: &P3, b: &P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn cross(a: &P3, b: &P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm2(a: &P3) -> f64 {
    dot(a, a)
}
fn unit(a: &P3) -> P3 {
    let n = norm2(a).sqrt();
    mul(if n != 0.0 { 1.0 / n } else { n }, a)
}
fn angle(a: &P3, b: &P3) -> f64 {
    norm2(&cross(a, b)).sqrt().atan2(dot(a, b))
}
/// The largest component by size.
fn major(a: &P3) -> usize {
    let [x, y, z] = a.map(f64::abs);
    if x > y {
        if x > z { 0 } else { 2 }
    } else if y > z {
        1
    } else {
        2
    }
}
/// Some direction at right angles to a.
fn ortho(a: &P3) -> P3 {
    let mut t = [0.012, 0.0053, 0.00457];
    t[(major(a) + 2) % 3] = 1.0;
    unit(&cross(a, &t))
}
/// A cross product that is never zero.
fn normal(a: &P3, b: &P3) -> P3 {
    let x = cross(&add(b, a), &sub(b, a));
    if x != [0.0; 3] { x } else { ortho(a) }
}
/// The point of a longitude and latitude in degrees, or None when they are out of range.
pub fn sphere(p: P2) -> Option<P3> {
    if !(p[0].abs() <= 180.0 && p[1].abs() <= 90.0) {
        return None;
    }
    Some(point((p[1] * (PI / 180.0)).clamp(-FRAC_PI_2, FRAC_PI_2), wrap(p[0] * (PI / 180.0))))
}
fn point(lat: f64, lng: f64) -> P3 {
    let c = lat.cos();
    [lng.cos() * c, lng.sin() * c, lat.sin()]
}
/// An angle brought to [-pi, pi].
fn wrap(a: f64) -> f64 {
    a - TAU * (a / TAU).round_ties_even()
}
fn lat(p: &P3) -> f64 {
    p[2].atan2((p[0] * p[0] + p[1] * p[1]).sqrt())
}
fn lng(p: &P3) -> f64 {
    p[1].atan2(p[0])
}

// ---- orientation ----

fn sign(x: f64) -> i32 {
    (x > 0.0) as i32 - (x < 0.0) as i32
}
/// Are a, b, c counterclockwise (1) or clockwise (-1) seen from outside? 0 only when two are the same point.
fn ccw(a: &P3, b: &P3, c: &P3) -> i32 {
    turn(a, b, c, &cross(a, b))
}
#[inline]
fn turn(a: &P3, b: &P3, c: &P3, ab: &P3) -> i32 {
    let det = dot(ab, c);
    if det > 0.8e-15 {
        1
    } else if det < -0.8e-15 {
        -1
    } else {
        close_turn(a, b, c)
    }
}
/// Points so close to one great circle that the plain determinant says nothing: takes the shortest edges, then moves the
/// points apart by a symbolic amount, so that every caller gets one consistent answer.
#[cold]
fn close_turn(a: &P3, b: &P3, c: &P3) -> i32 {
    if a == b || b == c || c == a {
        return 0;
    }
    let toward = |p: &P3, q: &P3| if dot(p, q) > 0.0 { -1.0 } else { 1.0 };
    let (sab, sbc, sca) = (toward(a, b), toward(b, c), toward(c, a));
    let (ab, bc, ca) = (add(a, &mul(sab, b)), add(b, &mul(sbc, c)), add(c, &mul(sca, a)));
    let (dab, dbc, dca) = (norm2(&ab), norm2(&bc), norm2(&ca));
    let s = if dca < dbc || dca == dbc && a < b {
        if dab < dbc || dab == dbc && a < c { dot(&cross(&ab, &ca), a) * sab } else { dot(&cross(&ca, &bc), c) * sca }
    } else if dab < dca || dab == dca && b < c {
        dot(&cross(&bc, &ab), b) * sbc
    } else {
        dot(&cross(&ca, &bc), c) * sca
    };
    if s != 0.0 {
        return sign(s);
    }
    [(1, 2), (2, 0), (0, 1)].iter().map(|&(i, j)| around([a[i], a[j]], [b[i], b[j]], [c[i], c[j]])).find(|&t| t != 0).unwrap_or(0)
}
/// Do three points go around the origin of a plane?
fn around(a: P2, b: P2, c: P2) -> i32 {
    fn two(a: P2, b: P2) -> i32 {
        let s = if a[0] * b[0] + a[1] * b[1] > 0.0 { -1.0 } else { 1.0 };
        let ab = [a[0] + s * b[0], a[1] + s * b[1]];
        let (da, db) = (a[0] * a[0] + a[1] * a[1], b[0] * b[0] + b[1] * b[1]);
        sign(if da < db || da == db && a < b { (a[0] * ab[1] - a[1] * ab[0]) * s } else { ab[0] * b[1] - ab[1] * b[0] })
    }
    (two(a, b) + two(b, c) + two(c, a)).signum()
}
/// Is the turn around o from a to b to c counterclockwise, b lying between? Equal directions count as in order.
fn ordered(a: &P3, b: &P3, c: &P3, o: &P3) -> bool {
    (ccw(b, o, a) >= 0) as u8 + (ccw(c, o, b) >= 0) as u8 + (ccw(a, o, c) > 0) as u8 >= 2
}

/// Tests a chain of edges against one edge.
struct Crosser<'a> {
    a: &'a P3,
    b: &'a P3,
    ab: P3,
    c: &'a P3,
    acb: i32,
}
impl<'a> Crosser<'a> {
    fn new(a: &'a P3, b: &'a P3, c: &'a P3) -> Crosser<'a> {
        let mut x = Crosser { a, b, ab: cross(a, b), c, acb: 0 };
        x.at(c);
        x
    }
    fn at(&mut self, c: &'a P3) {
        self.c = c;
        self.acb = -turn(self.a, self.b, c, &self.ab);
    }
    /// The edge from the last point to d: 1 crosses, 0 shares an end point, -1 neither.
    #[inline]
    fn next(&mut self, d: &'a P3) -> i32 {
        let bda = turn(self.a, self.b, d, &self.ab);
        let r = if bda == -self.acb && bda != 0 {
            -1
        } else if bda & self.acb == 0 {
            0
        } else {
            let cd = cross(self.c, d);
            if -turn(self.c, d, self.b, &cd) == self.acb && turn(self.c, d, self.a, &cd) == self.acb { 1 } else { -1 }
        };
        self.c = d;
        self.acb = -bda;
        r
    }
    /// Counts crossings so that a chain passing through an end point counts once.
    fn odd(&mut self, d: &'a P3) -> bool {
        let c = self.c;
        match self.next(d) {
            0 => vertex_crossing(self.a, self.b, c, d),
            r => r > 0,
        }
    }
}
fn vertex_crossing(a: &P3, b: &P3, c: &P3, d: &P3) -> bool {
    if a == b || c == d {
        false
    } else if a == d {
        ordered(&ortho(a), c, b, a)
    } else if b == c {
        ordered(&ortho(b), d, a, b)
    } else if a == c {
        ordered(&ortho(a), d, b, a)
    } else {
        b == d && ordered(&ortho(b), c, a, b)
    }
}
/// How the corner b0-o-b2 lies to the corner a0-o-a2, both taken on the left of their edges.
#[derive(PartialEq)]
enum Wedge {
    Equal,
    Holds,
    Held,
    Overlap,
    Apart,
}
fn wedge(a0: &P3, o: &P3, a2: &P3, b0: &P3, b2: &P3) -> Wedge {
    if a0 == b0 && a2 == b2 {
        return Wedge::Equal;
    }
    if ordered(a0, a2, b2, o) {
        return if ordered(b2, b0, a0, o) {
            Wedge::Holds
        } else if a2 == b2 {
            Wedge::Held
        } else {
            Wedge::Overlap
        };
    }
    if ordered(a0, b0, b2, o) {
        Wedge::Held
    } else if ordered(a0, b0, a2, o) {
        Wedge::Apart
    } else {
        Wedge::Overlap
    }
}
fn wedge_holds(a0: &P3, o: &P3, a2: &P3, b0: &P3, b2: &P3) -> bool {
    ordered(a2, b2, b0, o) && ordered(b0, a0, a2, o)
}
fn wedge_meets(a0: &P3, o: &P3, a2: &P3, b0: &P3, b2: &P3) -> bool {
    !(ordered(a0, b2, b0, o) && ordered(b0, a2, a0, o))
}

// ---- distances ----

/// Is x beside the edge, so that the nearest point is between its ends?
fn beside(x: &P3, a: &P3, b: &P3, ab: &P3) -> bool {
    dot(&cross(x, ab), a) > 0.0 && dot(&cross(ab, x), b) > 0.0
}
fn edge_distance(x: &P3, a: &P3, b: &P3) -> f64 {
    let ab = normal(a, b);
    if beside(x, a, b, &ab) {
        let s = dot(x, &ab).abs() / norm2(&ab).sqrt();
        return s.min(1.0).asin();
    }
    let d = norm2(&sub(x, a)).min(norm2(&sub(x, b)));
    2.0 * (0.5 * d.sqrt()).min(1.0).asin()
}
fn nearest_on(x: &P3, a: &P3, b: &P3) -> P3 {
    let ab = normal(a, b);
    let p = sub(x, &mul(dot(x, &ab) / norm2(&ab), &ab));
    if beside(&p, a, b, &ab) {
        unit(&p)
    } else if norm2(&sub(x, a)) <= norm2(&sub(x, b)) {
        *a
    } else {
        *b
    }
}

// ---- rectangles of latitude and longitude ----

/// A range of longitudes, running east from lo to hi and possibly over 180 degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lng(f64, f64);
fn west(a: f64, b: f64) -> f64 {
    let d = b - a;
    if d >= 0.0 { d } else { (b + PI) - (a - PI) }
}
impl Lng {
    const FULL: Lng = Lng(-PI, PI);
    const EMPTY: Lng = Lng(PI, -PI);
    fn pair(a: f64, b: f64) -> Lng {
        let fix = |x: f64| if x == -PI { PI } else { x };
        let (a, b) = (fix(a), fix(b));
        if west(a, b) <= PI { Lng(a, b) } else { Lng(b, a) }
    }
    fn full(self) -> bool {
        self.1 - self.0 == TAU
    }
    fn empty(self) -> bool {
        self.0 - self.1 == TAU
    }
    fn len(self) -> f64 {
        let l = self.1 - self.0;
        if l >= 0.0 {
            l
        } else if l + TAU > 0.0 {
            l + TAU
        } else {
            -1.0
        }
    }
    fn has(self, p: f64) -> bool {
        if self.0 > self.1 { (p >= self.0 || p <= self.1) && !self.empty() } else { p >= self.0 && p <= self.1 }
    }
    fn holds(self, y: Lng) -> bool {
        match (self.0 > self.1, y.0 > y.1) {
            (true, true) => y.0 >= self.0 && y.1 <= self.1,
            (true, false) => (y.0 >= self.0 || y.1 <= self.1) && !self.empty(),
            (false, true) => self.full() || y.empty(),
            _ => y.0 >= self.0 && y.1 <= self.1,
        }
    }
    fn meets(self, y: Lng) -> bool {
        if self.empty() || y.empty() {
            return false;
        }
        match (self.0 > self.1, y.0 > y.1) {
            (true, true) => true,
            (false, false) => y.0 <= self.1 && y.1 >= self.0,
            _ => y.0 <= self.1 || y.1 >= self.0,
        }
    }
    fn union(self, y: Lng) -> Lng {
        if y.empty() {
            return self;
        }
        if self.has(y.0) {
            if self.has(y.1) {
                return if self.holds(y) { self } else { Lng::FULL };
            }
            return Lng(self.0, y.1);
        }
        if self.has(y.1) {
            return Lng(y.0, self.1);
        }
        if self.empty() || y.has(self.0) {
            return y;
        }
        if west(y.1, self.0) < west(self.1, y.0) { Lng(y.0, self.1) } else { Lng(self.0, y.1) }
    }
    fn wider(self, r: f64) -> Lng {
        if self.empty() {
            return self;
        }
        if self.len() + 2.0 * r >= TAU - 1e-15 {
            return Lng::FULL;
        }
        let lo = wrap(self.0 - r);
        Lng(if lo <= -PI { PI } else { lo }, wrap(self.1 + r))
    }
}
#[derive(Clone, Copy, Debug)]
struct Rect {
    lo: f64,
    hi: f64,
    lng: Lng,
}
impl Rect {
    const FULL: Rect = Rect { lo: -FRAC_PI_2, hi: FRAC_PI_2, lng: Lng::FULL };
    const EMPTY: Rect = Rect { lo: 1.0, hi: 0.0, lng: Lng::EMPTY };
    fn has(&self, p: &P3) -> bool {
        if self.lng == Lng::FULL && self.lo <= -FRAC_PI_2 && self.hi >= FRAC_PI_2 {
            return true;
        }
        let (a, mut b) = (lat(p), lng(p));
        if b == -PI {
            b = PI;
        }
        a >= self.lo && a <= self.hi && self.lng.has(b)
    }
    fn holds(&self, o: &Rect) -> bool {
        (o.lo > o.hi || o.lo >= self.lo && o.hi <= self.hi) && self.lng.holds(o.lng)
    }
    fn meets(&self, o: &Rect) -> bool {
        (if self.lo <= o.lo { o.lo <= self.hi && o.lo <= o.hi } else { self.lo <= o.hi && self.lo <= self.hi }) && self.lng.meets(o.lng)
    }
    fn union(&self, o: &Rect) -> Rect {
        let (lo, hi) = if self.lo > self.hi {
            (o.lo, o.hi)
        } else if o.lo > o.hi {
            (self.lo, self.hi)
        } else {
            (self.lo.min(o.lo), self.hi.max(o.hi))
        };
        Rect { lo, hi, lng: self.lng.union(o.lng) }
    }
    fn full(&self) -> bool {
        self.lng.full() && self.lo <= -FRAC_PI_2 && self.hi >= FRAC_PI_2
    }
    /// Around a chain of edges.
    fn of<'a>(chain: impl Iterator<Item = &'a P3>) -> Rect {
        let mut r = Rect::EMPTY;
        let mut last: Option<(&P3, f64, f64)> = None;
        for b in chain {
            let (y, x) = (lat(b), lng(b));
            match last {
                None => {
                    let x = if x == -PI { PI } else { x };
                    r = Rect { lo: y, hi: y, lng: Lng(x, x) };
                }
                Some((a, ay, ax)) => {
                    r = r.union(&Rect { lo: y.min(ay), hi: y.max(ay), lng: Lng::pair(ax, x) });
                    // an edge can reach further north or south between its ends
                    let ab = normal(a, b);
                    let dir = cross(&ab, &[0.0, 0.0, 1.0]);
                    let da = dot(&dir, a);
                    if da * dot(&dir, b) < 0.0 {
                        let top = (ab[2] / norm2(&ab).sqrt()).abs().acos();
                        if da < 0.0 {
                            r.hi = r.hi.max(top);
                        } else {
                            r.lo = r.lo.min(-top);
                        }
                        if top >= FRAC_PI_2 - 1e-15 {
                            r.lng = Lng::FULL;
                        }
                    }
                }
            }
            last = Some((b, y, x));
        }
        r
    }
}

// ---- boxes over many edges ----

/// Boxes in space around groups of a chain's edges, group around group, so that long chains need not be compared edge by edge.
#[derive(Clone, Debug, Default)]
struct Tree {
    /// Level by level from the finest; level k has a box per GROUP << k edges.
    levels: Vec<Vec<[P3; 2]>>,
}
const GROUP: usize = 16;
fn hull(a: &[P3; 2], b: &[P3; 2]) -> [P3; 2] {
    [std::array::from_fn(|i| a[0][i].min(b[0][i])), std::array::from_fn(|i| a[1][i].max(b[1][i]))]
}
fn apart(a: &[P3; 2], b: &[P3; 2]) -> bool {
    (0..3).any(|i| a[0][i] > b[1][i] || b[0][i] > a[1][i])
}
/// A box around an arc: it bulges past its chord by less than a quarter of the chord's square.
fn arc_box(a: &P3, b: &P3) -> [P3; 2] {
    let m = norm2(&sub(a, b)) / 4.0 + 1e-14;
    [std::array::from_fn(|i| a[i].min(b[i]) - m), std::array::from_fn(|i| a[i].max(b[i]) + m)]
}
impl Tree {
    fn new(v: &[P3]) -> Tree {
        let n = v.len();
        let mut levels: Vec<Vec<[P3; 2]>> = vec![(0..n).step_by(GROUP).map(|s| (s..(s + GROUP).min(n)).map(|i| arc_box(&v[i], &v[(i + 1) % n])).reduce(|a, b| hull(&a, &b)).unwrap()).collect()];
        while levels.last().unwrap().len() > 1 {
            levels.push(levels.last().unwrap().chunks(2).map(|c| if c.len() == 2 { hull(&c[0], &c[1]) } else { c[0] }).collect());
        }
        Tree { levels }
    }
    /// Calls f with the first edge of each group whose box passes a test, in order, until it returns true.
    fn find(&self, test: &impl Fn(&[P3; 2]) -> bool, f: &mut impl FnMut(usize) -> bool) -> bool {
        fn go(t: &Tree, l: usize, i: usize, test: &impl Fn(&[P3; 2]) -> bool, f: &mut impl FnMut(usize) -> bool) -> bool {
            let Some(x) = t.levels[l].get(i) else { return false };
            if !test(x) || !work::more(1) {
                return false;
            }
            if l == 0 { f(i * GROUP) } else { go(t, l - 1, 2 * i, test, f) || go(t, l - 1, 2 * i + 1, test, f) }
        }
        go(self, self.levels.len() - 1, 0, test, f)
    }
    /// The groups that may touch a box.
    fn near(&self, b: &[P3; 2], f: &mut impl FnMut(usize) -> bool) -> bool {
        self.find(&|x| !apart(x, b), f)
    }
    /// The groups that are not wholly on one side of a plane.
    fn along(&self, n: &P3, f: &mut impl FnMut(usize) -> bool) -> bool {
        let far = |x: &[P3; 2], up: usize| (0..3).map(|i| n[i] * x[(n[i] > 0.0) as usize ^ up][i]).sum::<f64>();
        self.find(&|x| far(x, 0) > -1e-14 && far(x, 1) < 1e-14, f)
    }
}

// ---- loops and polygons ----

/// A closed chain of edges and the part of the sphere on its left.
#[derive(Clone, Debug)]
struct Loop {
    v: Vec<P3>,
    /// Is ORIGIN inside?
    origin: bool,
    bound: Rect,
    tree: Option<Tree>,
}
fn origin() -> &'static P3 {
    static O: std::sync::LazyLock<P3> = std::sync::LazyLock::new(|| unit(&[0.00457, 1.0, 0.0321]));
    &O
}
impl Loop {
    fn new(v: Vec<P3>) -> Loop {
        let tree = (v.len() > 4 * GROUP).then(|| Tree::new(&v));
        let mut l = Loop { v, origin: false, bound: Rect::FULL, tree };
        let inside = ordered(&ortho(l.at(1)), l.at(0), l.at(2), l.at(1));
        l.origin = inside != l.has(l.at(1));
        l.set_bound();
        l
    }
    fn set_bound(&mut self) {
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
    fn at(&self, i: usize) -> &P3 {
        &self.v[if i < self.v.len() { i } else { i % self.v.len() }]
    }
    fn find(&self, p: &P3) -> Option<usize> {
        // counted from 1, so that a neighbour on both sides has a number
        (1..=self.v.len()).find(|&i| self.at(i) == p)
    }
    fn has(&self, p: &P3) -> bool {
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
    fn beside(&self, p: &P3) -> bool {
        let n = self.v.len();
        match &self.tree {
            Some(t) => t.near(&[p.map(|x| x - 1e-7), p.map(|x| x + 1e-7)], &mut |s| (s..(s + GROUP).min(n)).any(|i| close(&[*self.at(i), *self.at(i + 1)], p))),
            None => close(&self.v, p) || close(&[self.v[n - 1], self.v[0]], p),
        }
    }
    fn turning(&self) -> f64 {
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
    fn small(&self) -> bool {
        self.bound.lng.len() < PI || self.turning() >= -1e-14
    }
    fn invert(&mut self) {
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
    fn against<'a>(&'a self, a: &'a P3, b: &'a P3, from: usize, f: &mut dyn FnMut(i32, usize) -> bool) -> bool {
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
    fn crosses(&self, b: &Loop, f: &mut dyn FnMut(&P3, &P3, &P3, &P3, &P3) -> bool) -> bool {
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
    fn holds(&self, b: &Loop) -> bool {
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
    fn meets(&self, b: &Loop) -> bool {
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
    fn holds_or_crosses(&self, b: &Loop) -> i32 {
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
    fn encloses(&self, b: &Loop) -> bool {
        self.bound.holds(&b.bound)
            && match self.find(b.at(1)) {
                None => self.has(b.at(1)),
                Some(m) => wedge_holds(self.at(m - 1), self.at(m), self.at(m + 1), b.at(0), b.at(2)),
            }
    }
    /// What is wrong with this as the border of an area?
    fn fault(&self) -> Option<String> {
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
fn bits(x: f64) -> u64 {
    (x + 0.0).to_bits()
}

/// An outer loop with holes, each covering less than half the sphere.
#[derive(Clone, Debug)]
pub struct Polygon(Vec<Loop>);
impl Polygon {
    fn has(&self, p: &P3) -> bool {
        self.0.len() == 1 && self.0[0].has(p) || self.0.len() > 1 && self.0[0].bound.has(p) && self.0.iter().fold(false, |s, l| s ^ l.has(p))
    }
    /// 1 when b lies in the outer loop and in no hole.
    fn loop_in(&self, b: &Loop) -> i32 {
        let mut inside = false;
        for l in &self.0 {
            match l.holds_or_crosses(b) {
                -1 => return -1,
                r => inside ^= r > 0,
            }
        }
        inside as i32
    }
    fn holds(&self, b: &Polygon) -> bool {
        if self.0.len() == 1 && b.0.len() == 1 {
            return self.0[0].holds(&b.0[0]);
        }
        let (x, y) = (&self.0[0].bound, &b.0[0].bound);
        if !x.holds(y) && !x.lng.union(y.lng).full() {
            return false;
        }
        self.loop_in(&b.0[0]) > 0 && self.0[1..].iter().all(|h| b.loop_in(h) == 0)
    }
    fn meets(&self, b: &Polygon) -> bool {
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
    fn edges(&self) -> impl Iterator<Item = (&P3, &P3)> {
        self.0.iter().enumerate().flat_map(|(k, l)| {
            let n = l.v.len();
            (0..n).map(move |i| if k > 0 { (l.at(2 * n - 1 - i), l.at(2 * n - 2 - i)) } else { (l.at(i), l.at(i + 1)) })
        })
    }
    fn distance(&self, x: &P3) -> f64 {
        if self.has(x) {
            return 0.0;
        }
        nearest(x, self.edges())
    }
    /// The parts of a line inside (or, inverted, outside): how many, and whether one covers all of the line.
    fn clip(&self, line: &[P3], invert: bool) -> (usize, bool) {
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
fn meeting(a0: &P3, a1: &P3, b0: &P3, b1: &P3) -> P3 {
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
fn nearest<'a>(x: &P3, edges: impl Iterator<Item = (&'a P3, &'a P3)>) -> f64 {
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
fn line_distance(l: &[P3], x: &P3) -> f64 {
    if l.len() == 1 { angle(x, &l[0]) } else { nearest(x, l.windows(2).map(|w| (&w[0], &w[1]))) }
}
fn lines_meet(a: &[P3], b: &[P3]) -> bool {
    Rect::of(a.iter()).meets(&Rect::of(b.iter()))
        && a.windows(2).any(|e| {
            let mut c = Crosser::new(&e[0], &e[1], &b[0]);
            work::more(b.len() / 4) && b[1..].iter().any(|d| c.next(d) >= 0)
        })
}

/// A polygon that means what lies on the left of its border, however large.
#[derive(Clone, Debug)]
pub struct Strict {
    all: Loop,
    /// The side of the border that is smaller, and whether that is the inside.
    half: Polygon,
    same: bool,
}
impl Strict {
    fn new(l: Loop) -> Strict {
        let same = l.small();
        let mut h = l.clone();
        if !same {
            h.invert();
        }
        Strict { all: l, half: Polygon(vec![h]), same }
    }
    fn holds(&self, b: &Polygon) -> bool {
        if self.same { self.half.holds(b) } else { !self.half.meets(b) }
    }
    /// Does a line reach the border, even at a corner only?
    fn touches(&self, l: &[P3]) -> bool {
        let v = &self.all.v;
        l.windows(2).any(|e| {
            let mut c = Crosser::new(&e[0], &e[1], &v[0]);
            work::more(v.len() / 4) && v[1..].iter().chain(&v[..1]).any(|d| c.next(d) >= 0)
        })
    }
    fn meets(&self, b: &Polygon) -> bool {
        if self.same { self.half.meets(b) } else { !self.half.holds(b) }
    }
}

/// A circle on the sphere: its axis and the height of the part it cuts off.
#[derive(Clone, Copy, Debug)]
pub struct Round {
    axis: P3,
    height: f64,
}
impl Round {
    /// `radius` in radians.
    pub fn new(axis: P3, radius: f64) -> Round {
        let s = (0.5 * radius).sin();
        Round { axis, height: if radius >= PI { 2.0 } else { 2.0 * s * s } }
    }
    fn radius(&self) -> f64 {
        if self.height < 0.0 { -1.0 } else { 2.0 * (0.5 * self.height).sqrt().asin() }
    }
    fn has(&self, p: &P3) -> bool {
        norm2(&sub(&self.axis, p)) <= 2.0 * self.height
    }
    /// The rest of the sphere, as its axis and radius.
    fn rest(&self) -> (P3, f64) {
        (mul(-1.0, &self.axis), Round { axis: self.axis, height: if self.height >= 2.0 { -1.0 } else { 2.0 - self.height.max(0.0) } }.radius())
    }
    fn meets(&self, c: &Leaf) -> bool {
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

// ---- cells ----

/// Face of the cube around the sphere that a point is on, and where on it.
fn face_uv(p: &P3) -> (usize, P2) {
    let m = major(p);
    let f = if p[m] < 0.0 { m + 3 } else { m };
    (f, on_face(f, p))
}
fn on_face(f: usize, p: &P3) -> P2 {
    match f {
        0 => [p[1] / p[0], p[2] / p[0]],
        1 => [-p[0] / p[1], p[2] / p[1]],
        2 => [-p[0] / p[2], -p[1] / p[2]],
        3 => [p[2] / p[0], p[1] / p[0]],
        4 => [p[2] / p[1], -p[0] / p[1]],
        _ => [-p[1] / p[2], -p[0] / p[2]],
    }
}
fn from_face(f: usize, [u, v]: P2) -> P3 {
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
fn bend(s: f64) -> f64 {
    if s >= 0.5 { (1.0 / 3.0) * (4.0 * s * s - 1.0) } else { (1.0 / 3.0) * (1.0 - 4.0 * (1.0 - s) * (1.0 - s)) }
}
fn unbend(u: f64) -> f64 {
    if u >= 0.0 { 0.5 * (1.0 + 3.0 * u).sqrt() } else { 1.0 - 0.5 * (1.0 - 3.0 * u).sqrt() }
}
const LEVELS: u32 = 30;
const SIDE: i64 = 1 << LEVELS;
fn face_ij(p: &P3) -> (usize, [i64; 2]) {
    let (f, uv) = face_uv(p);
    (f, uv.map(|u| ((SIDE as f64 * unbend(u) - 0.5).round_ties_even() as i64).clamp(0, SIDE - 1)))
}
/// Order of a cell's quarters along the curve, for each way the curve can run, and how it runs in each quarter.
const QUARTER: [[u8; 4]; 4] = [[0, 1, 3, 2], [0, 2, 3, 1], [3, 2, 0, 1], [3, 1, 0, 2]];
const RUNS: [u8; 4] = [1, 0, 0, 3];
/// Five steps along the curve at once: for each way it can run and the five bits of i and of j, the ten bits of the number, and how the
/// curve runs then in the two above them.
static STEPS: [[u16; 1024]; 4] = {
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
fn cell_id(f: usize, [i, j]: [i64; 2]) -> u64 {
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
struct Leaf {
    f: usize,
    ij: [i64; 2],
    uv: [P2; 2],
}
impl Leaf {
    fn new(p: &P3) -> Leaf {
        let (f, ij) = face_ij(p);
        let at = |i: i64| bend((1.0 / SIDE as f64) * i as f64);
        Leaf { f, ij, uv: ij.map(|i| [at(i), at(i + 1)]) }
    }
    fn raw(&self, i: usize, j: usize) -> P3 {
        from_face(self.f, [self.uv[0][i], self.uv[1][j]])
    }
    fn corners(&self) -> [P3; 4] {
        [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(i, j)| unit(&self.raw(i, j)))
    }
    /// Inward normal of a side.
    fn side(&self, k: usize) -> P3 {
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
    fn has(&self, p: &P3) -> bool {
        let front = if self.f < 3 { p[self.f] > 0.0 } else { p[self.f - 3] < 0.0 };
        front && (0..2).all(|d| (self.uv[d][0]..=self.uv[d][1]).contains(&on_face(self.f, p)[d]))
    }
    fn bound(&self) -> Rect {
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

// ---- shapes ----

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
fn loop_at(l: &Loop, p: &P3) -> bool {
    if l.beside(p) { at_leaf(l, p).is_some_and(|c| c.meets(l)) } else { l.has(p) }
}
fn at_leaf(l: &Loop, p: &P3) -> Option<Loop> {
    let c = Leaf::new(p);
    l.bound.meets(&c.bound()).then(|| Loop::new(c.corners().to_vec()))
}
fn poly_at(a: &Polygon, p: &P3) -> bool {
    if a.0.len() == 1 {
        return loop_at(&a.0[0], p);
    }
    if a.0.iter().any(|l| l.beside(p)) { at_leaf(&a.0[0], p).is_some_and(|c| a.meets(&Polygon(vec![c]))) } else { a.has(p) }
}
/// Can the smallest cell around p reach an edge of the chain? Saves the exact test nearly always.
fn close(v: &[P3], p: &P3) -> bool {
    let test = |a: &P3, b: &P3| {
        let n = cross(a, b);
        let (d, m) = (dot(&n, p), norm2(&n));
        m < 1e-12 || d * d <= 1e-16 * m
    };
    v.windows(2).any(|e| test(&e[0], &e[1]))
}
fn line_at(l: &[P3], p: &P3) -> bool {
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
fn flat_distance(a: P2, b: P2) -> f64 {
    let (x, y) = (a[0] - b[0], a[1] - b[1]);
    (x * x + y * y).sqrt()
}
fn in_circle(c: P2, r: f64, p: P2) -> bool {
    // straight above or beside the centre no root is taken, which rounds differently
    match (0..2).find(|&i| c[i] == p[i]) {
        Some(i) => c[1 - i].max(p[1 - i]) <= c[1 - i].min(p[1 - i]) + r,
        None => flat_distance(c, p) <= r,
    }
}
/// Counts the edges to the right of p.
fn in_flat(v: &[P2], p: P2) -> bool {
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

// ---- reading ----

fn is_obj(e: &El) -> bool {
    matches!(e.t, DOC | ARRAY)
}
/// An element as MongoDB's messages show it.
fn show(e: &El) -> String {
    match e.t {
        MISSING => "EOO".into(),
        DOUBLE if e.as_f64().is_nan() => "nan".into(),
        _ => json(e),
    }
}
fn kind(e: &El) -> &'static str {
    type_name(e.t)
}
/// Two numbers, of an array or of fields with any names. `more`: may other values follow?
fn flat_point(e: &El, more: bool) -> Res<P2> {
    if !is_obj(e) {
        return bad(format!("Point must be an array or object, instead got type {}", kind(e)));
    }
    let mut it = iter(e.v);
    let mut p = [0.0; 2];
    for x in &mut p {
        let e = it.next().unwrap_or(El::MISSING);
        if !e.is_num() {
            return bad(format!("Point must only contain numeric elements, instead got type {}", kind(&e)));
        }
        *x = e.as_f64();
    }
    if !more && it.next().is_some() {
        return bad("Point must only contain two numeric elements");
    }
    if p.iter().any(|x| !x.is_finite()) {
        return bad("Point coordinates must be finite numbers");
    }
    Ok(p)
}
fn on_sphere(p: P2) -> Res<P3> {
    sphere(p).map_or_else(|| bad(format!("Longitude/latitude is out of bounds, lng: {} lat: {}", general(p[0], 6), general(p[1], 6))), Ok)
}
fn coords(e: &El) -> Res<Vec<P3>> {
    if e.t != ARRAY {
        return bad(format!("GeoJSON coordinates must be an array of coordinates, instead got type {}", kind(e)));
    }
    iter(e.v)
        .map(|x| {
            work::spend(10)?;
            if x.t != ARRAY {
                return bad(format!("GeoJSON coordinates must be an array, instead got type {}", kind(&x)));
            }
            on_sphere(flat_point(&x, true)?)
        })
        .collect()
}
fn line(e: &El) -> Res<Shape> {
    let mut v = coords(e)?;
    v.dedup();
    if v.len() < 2 {
        return bad(format!("GeoJSON LineString must have at least 2 vertices, instead got {} vertices: {}", v.len(), show(e)));
    }
    if let Some(i) = v.windows(2).position(|w| w[0] == mul(-1.0, &w[1])) {
        return bad(format!("GeoJSON LineString is not valid: Vertices {i} and {} are identical or antipodal {}", i + 1, show(e)));
    }
    Ok(Line(v))
}
/// `e` is the loop, `all` what messages show.
fn ring(e: &El, all: &El) -> Res<Loop> {
    let mut v = coords(e)?;
    if v.is_empty() {
        return bad(format!("Loop has no vertices: {}", show(e)));
    }
    if v[0] != v[v.len() - 1] {
        return bad(format!("Loop is not closed, first vertex does not equal last vertex: {}", show(e)));
    }
    v.dedup();
    v.pop();
    if v.len() < 3 {
        return bad(format!("Loop must have at least 3 different vertices, {} unique vertices were provided: {}", v.len(), show(all)));
    }
    let l = Loop::new(v);
    let fault = l.fault();
    work::check()?;
    match fault {
        Some(m) => bad(format!("Loop is not valid: {} {m}", show(all))),
        None => Ok(l),
    }
}
fn poly(e: &El) -> Res<Shape> {
    if e.t != ARRAY {
        return bad(format!("Polygon coordinates must be an array, instead got type {}", kind(e)));
    }
    let mut v: Vec<Loop> = vec![];
    for x in iter(e.v) {
        let mut l = ring(&x, &x)?;
        if !l.small() {
            l.invert();
        }
        if v.first().is_some_and(|f| !f.holds(&l)) {
            return bad(format!("Secondary loops not contained by first exterior loop - secondary loops must be holes: {} first loop: {}", show(&x), show(&iter(e.v).next().unwrap())));
        }
        v.push(l);
    }
    let Some((outer, holes)) = v.split_first() else { return bad("Polygon has no loops.") };
    if holes.is_empty() {
        return Ok(Poly(Polygon(v)));
    }
    let wrong = |m: String| bad(format!("Polygon isn't valid: {m} {}", show(e)));
    let mut seen = HashMap::new();
    for (i, l) in v.iter().enumerate() {
        for j in 0..l.v.len() {
            let (a, b) = (l.at(j).map(bits), l.at(j + 1).map(bits));
            for k in [(a, b), (b, a)] {
                if let Some((oi, oj)) = seen.insert(k, (i, j)) {
                    return wrong(format!("Duplicate edge: loop {i}, edge {j} and loop {oi}, edge {oj}"));
                }
            }
        }
    }
    for (i, l) in v.iter().enumerate() {
        if !l.small() {
            return wrong(format!("Loop {i} encloses more than half the sphere"));
        }
        for (j, m) in v.iter().enumerate().skip(i + 1) {
            work::spend(10)?;
            if l.holds_or_crosses(m) < 0 {
                return wrong(format!("Loop {i} crosses loop {j}"));
            }
        }
    }
    let corners: std::collections::HashSet<[u64; 3]> = outer.v.iter().map(|p| p.map(bits)).collect();
    for (i, l) in holes.iter().enumerate() {
        if l.v.iter().filter(|p| corners.contains(&p.map(bits))).count() > 1 {
            return bad(format!("Loop {} shares more than one vertex with its parent loop 0: {}", i + 1, show(e)));
        }
    }
    for (i, l) in holes.iter().enumerate() {
        for (j, m) in holes.iter().enumerate() {
            work::spend(10)?;
            if i != j && l.encloses(m) {
                return bad(format!("Polygon interior loops cannot be nested: {}", show(e)));
            }
        }
    }
    work::check()?;
    Ok(Poly(Polygon(v)))
}
fn big(e: &El) -> Res<Shape> {
    if e.t != ARRAY {
        return bad(format!("Coordinates of polygon must be an array, instead got type {}", kind(e)));
    }
    let n = iter(e.v).count();
    if n != 1 {
        return bad(format!("Only one simple loop is allowed in a big polygon, instead provided {n} loops: {}", show(e)));
    }
    Ok(Big(Box::new(Strict::new(ring(&iter(e.v).next().unwrap(), e)?))))
}
/// Checks "crs". True: the polygon is the side on the left of its border.
fn strict(d: &[u8], poly: bool) -> Res<bool> {
    let Some(c) = get(d, b"crs") else { return Ok(false) };
    if !is_obj(&c) {
        return bad(format!("GeoJSON CRS must be an object, instead got type {}", kind(&c)));
    }
    if opt_str(c.v, "type") != Some("name") {
        return bad("GeoJSON CRS must have field \"type\": \"name\"");
    }
    let p = get(c.v, b"properties").unwrap_or(El::MISSING);
    if !is_obj(&p) {
        return bad(format!("CRS must have field \"properties\" which is an object, instead got type {}", kind(&p)));
    }
    let n = get(p.v, b"name").unwrap_or(El::MISSING);
    match n.as_str() {
        Some("urn:ogc:def:crs:OGC:1.3:CRS84" | "EPSG:4326") => Ok(false),
        Some("urn:x-mongodb:crs:strictwinding:EPSG:4326") if poly => Ok(true),
        Some("urn:x-mongodb:crs:strictwinding:EPSG:4326") => bad("Strict winding order CRS is only supported by polygon"),
        Some(n) => bad(format!("Unknown CRS name: {n}")),
        None => bad(format!("In CRS, \"properties.name\" must be a string, instead got type {}", kind(&n))),
    }
}
const TYPES: [&str; 7] = ["Point", "LineString", "Polygon", "MultiPoint", "MultiLineString", "MultiPolygon", "GeometryCollection"];
fn known(d: &[u8]) -> Option<&str> {
    opt_str(d, "type").filter(|t| TYPES.contains(t))
}
fn many(name: &str, e: &El, one: fn(&El) -> Res<Shape>) -> Res<Shape> {
    if e.t != ARRAY {
        return bad(format!("{name} must be an array, instead got type {}", kind(e)));
    }
    if is_empty(e.v) {
        return bad(format!("{name} must have at least 1 element"));
    }
    Ok(Many(iter(e.v).map(|x| one(&x)).collect::<Res<_>>()?))
}
/// A GeoJSON object of a known type.
fn geojson(d: &[u8], t: &str) -> Res<Shape> {
    let c = get(d, b"coordinates").unwrap_or(El::MISSING);
    if t == "GeometryCollection" {
        let g = get(d, b"geometries").unwrap_or(El::MISSING);
        let mut v = vec![];
        if g.t == ARRAY {
            for (i, x) in iter(g.v).enumerate() {
                if x.t != DOC {
                    return bad(format!("Element {i} of \"geometries\" must be an object, instead got type {}: {}", kind(&x), show(&x)));
                }
                match known(x.v) {
                    None => return bad(format!("Unknown GeoJSON type: {}", show(&x))),
                    Some("GeometryCollection") => return bad(format!("GeometryCollections cannot be nested: {}", show(&x))),
                    Some(t) => v.push(geojson(x.v, t)?),
                }
            }
            if v.iter().any(|s| matches!(s, Big(_))) {
                return bad("strict winding order CRS is only supported for a standalone Polygon query geometry");
            }
        }
        return many("GeometryCollection geometries", &g, |_| Ok(Many(vec![]))).map(|_| Many(v));
    }
    let strict = strict(d, t == "Polygon")?;
    match t {
        "Point" => {
            let xy = flat_point(&c, true)?;
            Ok(Point(Pt { xy, on: Some(on_sphere(xy)?) }))
        }
        "LineString" => line(&c),
        "Polygon" if strict => big(&c),
        "Polygon" => poly(&c),
        "MultiPoint" => {
            let v = coords(&c)?;
            if v.is_empty() {
                return bad("MultiPoint coordinates must have at least 1 element");
            }
            Ok(Many(iter(c.v).zip(v).map(|(x, p)| Point(Pt { xy: flat_point(&x, true).unwrap_or_default(), on: Some(p) })).collect()))
        }
        "MultiLineString" => many("MultiLineString coordinates", &c, line),
        _ => many("MultiPolygon coordinates", &c, poly),
    }
}
fn is_legacy(e: &El) -> bool {
    e.t == ARRAY || iter(e.v).next().is_some_and(|x| x.is_num())
}
/// What a document holds at some path, or None when that is no shape. `round`: places on the sphere are wanted.
pub fn stored(e: &El, round: bool) -> Option<Shape> {
    if !is_obj(e) {
        return None;
    }
    if e.t == DOC
        && let Some(t) = known(e.v)
    {
        if t == "Point" && !round {
            if let Some(Ok(xy)) = get(e.v, b"coordinates").map(|c| flat_point(&c, true))
                && strict(e.v, false).is_ok()
                && xy[0].abs() <= 180.0
                && xy[1].abs() <= 90.0
            {
                return Some(Point(Pt { xy, on: None }));
            }
        } else if let Ok(s) = geojson(e.v, t) {
            return (!matches!(s, Big(_))).then_some(s);
        }
    }
    if !is_legacy(e) {
        return None;
    }
    let xy = flat_point(e, true).ok()?;
    Some(Point(Pt { xy, on: if round { sphere(xy) } else { None } }))
}
/// Reads a place for a 2dsphere index, which takes no other value.
/// `least`: how many numbers make a document a point, which newer versions of the index are stricter about.
pub fn indexed(e: &El, least: usize) -> Res<Shape> {
    if !is_obj(e) {
        return bad(format!("geo element must be an array or object, got {}", kind(e)));
    }
    if e.t == DOC {
        if let Some(t) = known(e.v) {
            return geojson(e.v, t);
        }
        let mut it = iter(e.v);
        if !(0..least).all(|_| it.next().is_some_and(|x| x.is_num())) {
            return match get(e.v, b"type").as_ref().and_then(|t| t.as_str()) {
                Some(t) => bad(format!("unknown GeoJSON type '{t}'")),
                None => bad("unknown GeoJSON type (type field missing or not a string)"),
            };
        }
    }
    let xy = flat_point(e, true)?;
    match sphere(xy) {
        Some(p) => Ok(Point(Pt { xy, on: Some(p) })),
        None => bad("can't project geometry from FLAT CRS into spherical CRS"),
    }
}

// ---- queries ----

/// Reads the argument of $geoWithin (`within`) or $geoIntersects; `x` is that operator's element.
pub fn query(x: &El, within: bool) -> Res<Shape> {
    if x.t != DOC {
        return bad("geometry must be an object");
    }
    let whole = |x: &El| format!("{}: {}", String::from_utf8_lossy(x.key), show(x));
    let mut shape = None;
    for e in iter(x.v) {
        if shape.is_some() && x.key == b"$geoWithin" {
            return bad(format!("$geoWithin doesn't accept multiple shapes {}", whole(x)));
        }
        if e.key == b"$uniqueDocs" {
            continue; // of old, and without meaning
        }
        shape = Some(match e.key {
            b"$geometry" if is_obj(&e) => geometry(&e)?,
            b"$box" if is_obj(&e) => {
                let mut it = iter(e.v);
                let mut corner = || flat_point(&it.next().unwrap_or(El::MISSING), false);
                let (a, b) = (corner()?, corner()?);
                Frame([a[0].min(b[0]), a[1].min(b[1])], [a[0].max(b[0]), a[1].max(b[1])])
            }
            b"$polygon" if is_obj(&e) => {
                let v: Vec<P2> = iter(e.v).map(|p| flat_point(&p, false)).collect::<Res<_>>()?;
                if v.len() < 3 {
                    return bad(format!("Polygon must have at least 3 points, instead got {} vertices", v.len()));
                }
                Flat(v)
            }
            b"$center" | b"$centerSphere" if is_obj(&e) => {
                let mut it = iter(e.v);
                let c = flat_point(&it.next().unwrap_or(El::MISSING), false)?;
                let on = if e.key == b"$center" { None } else { Some(on_sphere(c)?) };
                let r = it.next().unwrap_or(El::MISSING);
                if !r.is_num() || !(r.as_f64() >= 0.0) {
                    return bad(format!("Radius must be a non-negative number: {}", show(&r)));
                }
                if it.next().is_some() {
                    return bad("Only 2 fields allowed for circular region, but more were provided");
                }
                on.map_or_else(|| Circle(c, r.as_f64()), |c| Cap(Round::new(c, r.as_f64())))
            }
            _ => return bad(format!("unknown geo specifier: {}", whole(&e))),
        });
    }
    let Some(s) = shape else { return bad("geo query doesn't have any geometry") };
    if if within { s.is_area() } else { s.is_round() } { Ok(s) } else { bad(format!("${} not supported with provided geometry: {{ {} }}", if within { "within" } else { "geoIntersect" }, whole(x))) }
}
/// The value of $geometry.
fn geometry(e: &El) -> Res<Shape> {
    if is_legacy(e) {
        let xy = flat_point(e, false)?;
        return Ok(Point(Pt { xy, on: sphere(xy) }));
    }
    match (known(e.v), opt_str(e.v, "type")) {
        (Some(t), _) => geojson(e.v, t),
        (_, Some(t)) => bad(format!("unknown GeoJSON type '{t}'")),
        _ => bad("unknown GeoJSON type (type field missing or not a string)"),
    }
}

/// $near, $nearSphere and $geoNear: which documents are close enough, and their order.
#[derive(Clone, Debug)]
pub struct Near {
    pub path: crate::language::query::Path,
    pub centre: Pt,
    /// Measure on the sphere? (else in the plane, which needs a 2d index)
    pub spherical: bool,
    /// The centre was given as [x, y]: distances are radians on the sphere, not metres.
    pub legacy: bool,
    pub min: f64,
    pub max: f64,
    /// Works without an index too.
    pub free: bool,
}
impl Near {
    /// Reads a field's operators, of which one is a $near. `d` is the whole {$near: ..., $maxDistance: ...}.
    pub fn parse(path: crate::language::query::Path, d: &El) -> Res<Near> {
        // of several in a row the last one counts
        let mut all = iter(d.v).peekable();
        let mut over = 0;
        while all.next().is_some_and(|e| is_near(e.key) && is_obj(&e)) && all.peek().is_some_and(|x| is_near(x.key)) {
            over += 1;
        }
        let rest = if over > 0 { crate::storage::oplog::doc(|o| iter(d.v).skip(over).for_each(|e| o.el(&e))) } else { vec![] };
        let d = &El { v: if over > 0 { &rest } else { d.v }, ..*d };
        let e = iter(d.v).next().filter(|e| is_near(e.key) && is_obj(e));
        let Some(e) = e else { return bad(format!("near must be first in: {}", show(d))) };
        let sphere_op = e.key == b"$nearSphere";
        if let Some(_) = get(e.v, b"$geometry") {
            if let Some(x) = iter(d.v).nth(1) {
                if !matches!(x.key, b"$minDistance" | b"$maxDistance") {
                    return err(34413, format!("invalid argument in geo near query: {}", String::from_utf8_lossy(x.key)));
                }
                return bad(format!("geo near accepts just one argument when querying for a GeoJSON point. Extra field found: {}: {}", String::from_utf8_lossy(x.key), show(&x)));
            }
            // two numbers are a point whatever their names are, for which there is no index here
            if !sphere_op && is_legacy(&e) && iter(e.v).nth(1).is_some() {
                return err(291, "error enumerating plans for query: planner returned error :: caused by :: unable to find index for $geoNear query");
            }
            let mut n = None;
            let (mut min, mut max) = (0.0, f64::MAX);
            for x in iter(e.v) {
                match x.key {
                    b"$geometry" if is_obj(&x) => {
                        let p = centre(&x, false).or_else(|m| bad(format!("invalid point in geo near query $geometry argument: {}  {}", text(&x), m.msg)))?;
                        if p.1 {
                            return bad(format!("$near requires geojson point, given {}", text(&x)));
                        }
                        n = Some(p.0);
                    }
                    b"$geometry" => {}
                    b"$minDistance" => min = far(&x, [BAD_VALUE; 2]).and_then(|v| if v.is_finite() { Ok(v) } else { bad("$minDistance must be non-negative") })?,
                    b"$maxDistance" => max = far(&x, [BAD_VALUE; 2]).and_then(|v| if v.is_finite() { Ok(v) } else { bad("$maxDistance must be non-negative") })?,
                    k => return bad(format!("invalid argument in geo near query: {}", String::from_utf8_lossy(k))),
                }
            }
            let Some(centre) = n else { return bad("$geometry is required for geo near query") };
            return Ok(Near { path, centre, spherical: true, legacy: false, min, max, free: false });
        }
        let mut n = Near::around(path, &e, sphere_op)?;
        for x in iter(d.v).skip(1) {
            match x.key {
                b"$minDistance" => n.min = far(&x, [16893, 16894])?,
                b"$maxDistance" => n.max = far(&x, [16895, 16896])?,
                b"$uniqueDocs" => {}
                k => return err(34413, format!("invalid argument in geo near query: {}", String::from_utf8_lossy(k))),
            }
        }
        Ok(n)
    }
    /// Near a bare point: [x, y], [x, y, max distance] or a GeoJSON point.
    pub fn around(path: crate::language::query::Path, e: &El, spherical: bool) -> Res<Near> {
        let wrong = |_| bad(format!("invalid point provided to geo near query: {}", text(e)));
        let (mut e, mut max) = (*e, f64::MAX);
        let mut v = iter(e.v);
        let mut two = vec![];
        if is_legacy(&e)
            && let Some(m) = v.by_ref().nth(2).filter(|m| m.is_num() && v.next().is_none())
        {
            let a = two.begin();
            iter(e.v).take(2).for_each(|x| two.el(&x));
            two.end(a);
            e.v = &two;
            max = m.as_f64();
        }
        let (centre, legacy) = centre(&e, false).or_else(wrong)?;
        if !(max >= 0.0) {
            return err(18522, "max distance must be non-negative");
        }
        if legacy && spherical && centre.on.is_none() {
            return bad("Legacy point is out of bounds for spherical query");
        }
        Ok(Near { path, centre, spherical: spherical || !legacy, legacy, min: 0.0, max, free: false })
    }
    /// Distance to one shape: metres, or for legacy centres radians on the sphere and plain units in the plane.
    pub fn to(&self, s: &Shape) -> Option<f64> {
        if !self.spherical {
            return if let Point(p) = s { Some(flat_distance(self.centre.xy, p.xy)) } else { None };
        }
        let d = s.distance(&self.centre.on?)?;
        // also radians are metres first, as the last digit shows
        Some(if self.legacy { d * EARTH / EARTH } else { d * EARTH })
    }
    /// The smallest distance over all shapes the path reaches in a document, and the nearest shape as it is stored.
    pub fn closest<'a>(&self, doc: &'a [u8]) -> Option<(f64, El<'a>)> {
        // the distance, the value the path led to and the shape in it
        let mut best: Option<(f64, El<'a>, El<'a>)> = None;
        reach(El { t: DOC, key: b"", v: doc }, &self.path.segs, &mut |v| {
            let mut one = |e: El<'a>| {
                if let Some(d) = stored(&e, self.spherical).and_then(|s| self.to(&s))
                    && best.is_none_or(|b| d < b.0 || d == b.0 && v.cmp(&b.1).is_lt())
                {
                    best = Some((d, v, e));
                }
            };
            match v.t {
                ARRAY if iter(v.v).next().is_some_and(|x| is_obj(&x)) => iter(v.v).for_each(one),
                _ => one(v),
            }
        });
        best.map(|(d, _, e)| (d, e))
    }
    pub fn distance(&self, doc: &[u8]) -> Option<f64> {
        self.closest(doc).map(|x| x.0)
    }
    /// The places at most `far` away, or None when that is all of them.
    pub fn circle(&self, far: f64) -> Option<Shape> {
        // distances are rounded in other ways than circles are
        let far = far * (1.0 + 1e-9);
        if !self.spherical {
            return (far < f64::MAX / 4.0).then(|| Circle(self.centre.xy, far + 1e-12));
        }
        let far = if self.legacy { far } else { far / EARTH };
        (far < PI).then(|| Some(Cap(Round::new(self.centre.on?, far + 1e-12))))?
    }
    /// The distance, when it is within the bounds.
    pub fn wanted(&self, doc: &[u8]) -> Option<f64> {
        self.distance(doc).filter(|d| (self.min..=self.max).contains(d))
    }
    /// Appends what a sort by distance compares.
    pub fn sort_key(&self, doc: &[u8], o: &mut Vec<u8>) {
        // distances are never negative, so their bits order as they do
        o.extend_from_slice(&self.distance(doc).unwrap_or(f64::INFINITY).to_bits().to_be_bytes());
    }
}
pub fn is_near(op: &[u8]) -> bool {
    matches!(op, b"$near" | b"$nearSphere" | b"$geoNear")
}
/// {name: value, ...} even for an array, as messages about $near show it.
fn text(e: &El) -> String {
    show(&El { t: DOC, ..*e })
}
/// A centre, and whether it is a legacy point.
fn centre(e: &El, more: bool) -> Res<(Pt, bool)> {
    if is_legacy(e) {
        let xy = flat_point(e, more)?;
        return Ok((Pt { xy, on: sphere(xy) }, true));
    }
    strict(e.v, false)?;
    let c = get(e.v, b"coordinates").unwrap_or(El::MISSING);
    match opt_str(e.v, "type") {
        Some("Point") => {}
        Some(t) => {
            let t = if TYPES.contains(&t) { t } else { "unknown" };
            return bad(format!("Expected geojson geometry with type Point, but got type {t}"));
        }
        None if get(e.v, b"type").is_some_and(|t| !t.is_num()) => return bad("Expected geojson geometry with type Point, but got type unknown"),
        None => {}
    }
    let xy = flat_point(&c, true)?;
    Ok((Pt { xy, on: Some(on_sphere(xy)?) }, false))
}
/// A distance bound; the codes are for something else than a number, and for a negative one.
fn far(e: &El, codes: [i32; 2]) -> Res<f64> {
    let k = String::from_utf8_lossy(e.key);
    if !e.is_num() {
        return err(codes[0], format!("{k} must be a number"));
    }
    if e.as_f64() >= 0.0 { Ok(e.as_f64()) } else { err(codes[1], format!("{k} must be non-negative")) }
}
/// Calls f with each value a path reaches, as a geo index sees them: a shape or an array of shapes.
pub fn reach<'a>(v: El<'a>, segs: &[Box<[u8]>], f: &mut dyn FnMut(El<'a>)) {
    if !work::more(1) {
        return;
    }
    match (segs.split_first(), v.t) {
        (None, _) => f(v),
        (Some((s, rest)), DOC) => {
            if let Some(e) = get(v.v, s) {
                reach(e, rest, f);
            }
        }
        (Some((s, rest)), ARRAY) => {
            if let Some(e) = crate::language::query::seg_index(s).and_then(|i| iter(v.v).nth(i)) {
                reach(e, rest, f);
            }
            iter(v.v).filter(|x| x.t == DOC).for_each(|x| reach(x, segs, f));
        }
        _ => {}
    }
}

// ---- cells for indexes ----
//
// The sphere is split into six faces of a cube, and each face into quarters, thirty times over. A cell's number holds the
// quarters taken, along a curve that keeps neighbours together, and then a 1; all cells inside a cell lie in one range of
// numbers around it. A document gets the number of each of `cells`, and a query reads the ranges of `cover`.

/// How far from a shape a point may lie and still match it: the size of the smallest cells, with room to spare.
const SLACK: f64 = 8e-9;
/// Finest level for shapes that are not points, whose cells are still wider than the slack.
const FINEST: u32 = 24;

#[derive(Clone, Copy)]
struct Cell {
    f: usize,
    level: u32,
    ij: [i64; 2],
}
impl Cell {
    fn quarters(self) -> [Cell; 4] {
        [0, 1, 2, 3].map(|q| Cell { level: self.level + 1, ij: [self.ij[0] * 2 + (q >> 1), self.ij[1] * 2 + (q & 1)], ..self })
    }
    fn uv(self) -> [P2; 2] {
        let w = 1.0 / (1i64 << self.level) as f64;
        self.ij.map(|i| [bend(i as f64 * w), bend((i + 1) as f64 * w)])
    }
    fn centre(self) -> P3 {
        let w = 1.0 / (1i64 << self.level) as f64;
        unit(&from_face(self.f, self.ij.map(|i| bend((i as f64 + 0.5) * w))))
    }
    fn id(self) -> u64 {
        let up = LEVELS - self.level;
        let low = 1u64 << (2 * up);
        cell_id(self.f, self.ij.map(|i| i << up)) & !(low * 2 - 1) | low
    }
    /// Does the edge pass within the slack? On the plane of a face edges are straight, and so are cells.
    fn touches(self, a: &P3, b: &P3) -> bool {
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
    fn distance(self, x: &P3) -> f64 {
        if self.touches(x, x) {
            return 0.0;
        }
        let [u, v] = self.uv();
        let c = [[u[0], v[0]], [u[1], v[0]], [u[1], v[1]], [u[0], v[1]]].map(|p| unit(&from_face(self.f, p)));
        (0..4).map(|k| edge_distance(x, &c[k], &c[(k + 1) & 3])).fold(f64::MAX, f64::min)
    }
}
/// Is there a point on a segment where every one of these values, given at its ends, is positive?
fn clip(sides: impl Iterator<Item = (f64, f64)>) -> bool {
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
fn edges(s: &Shape, o: &mut Vec<(P3, P3)>) {
    match s {
        Point(p) => o.extend(p.on.map(|p| (p, p))),
        Line(l) => o.extend(l.windows(2).map(|w| (w[0], w[1]))),
        Poly(p) => o.extend(p.edges().map(|(a, b)| (*a, *b))),
        Big(b) => o.extend(b.half.edges().map(|(a, b)| (*a, *b))),
        Many(v) => v.iter().for_each(|s| edges(s, o)),
        _ => {}
    }
}
fn area_has(s: &Shape, p: &P3) -> bool {
    match s {
        Poly(a) => a.has(p),
        Big(a) => a.all.has(p),
        Many(v) => v.iter().any(|s| area_has(s, p)),
        _ => false,
    }
}
/// A cell yet to be split, and the edges that come near it.
type Open = (Cell, Vec<u32>);
fn covering(s: &Shape, max: usize) -> Vec<Cell> {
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
fn join(mut v: Vec<(u64, u64)>, gap: u64) -> Vec<(u64, u64)> {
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
    fn ij(&self, p: P2) -> Option<[u64; 2]> {
        let n = (1u64 << self.bits) as f64;
        // the upper end belongs to the last cell
        p.iter().all(|x| (self.min..=self.max).contains(x)).then(|| p.map(|x| (((x - self.min) / (self.max - self.min) * n) as u64).min((1 << self.bits) - 1)))
    }
    fn number(&self, ij: [u64; 2], level: u32) -> u64 {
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
        let slack = size * 1e-12;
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
                    let r = (r * (1.0 + 1e-12), r * (1.0 - 1e-12));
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
fn degrees(c: &Round) -> Vec<(P2, P2)> {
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

#[cfg(test)]
mod tests {
    use super::*;
    /// The numbers of cells as they are defined, bit by bit. They are in files, so they must never change.
    #[test]
    fn numbers_of_cells() {
        let mut r = 1u64;
        let mut next = || {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            r >> 20
        };
        for n in 0..20_000 {
            let (f, i, j) = (n % 6, next() as i64 % SIDE, next() as i64 % SIDE);
            let (mut id, mut run) = (f as u64, f & 1);
            for b in (0..LEVELS).rev() {
                let q = ((i >> b & 1) << 1 | (j >> b & 1)) as u8;
                let k = QUARTER[run].iter().position(|&x| x == q).unwrap();
                id = id << 2 | k as u64;
                run ^= RUNS[k] as usize;
            }
            assert_eq!(cell_id(f, [i, j]), id << 1 | 1);
            let g = Grid { bits: 1 + n as u32 % 32, ..Default::default() };
            for level in [1, g.bits.div_ceil(2), g.bits] {
                let ij = [next() % (1 << level), next() % (1 << level)];
                let want = (0..level).rev().fold(0, |v, b| v << 2 | (ij[0] >> b & 1) << 1 | ij[1] >> b & 1) << (2 * (g.bits - level));
                assert_eq!(g.number(ij, level), want);
            }
        }
    }
    struct Rand(u64);
    impl Rand {
        fn unit(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        fn upto(&mut self, n: usize) -> usize {
            (self.unit() * n as f64) as usize
        }
        fn size(&mut self) -> f64 {
            [1e-8, 1e-5, 0.01, 0.3, 1.0][self.upto(5)] * self.unit()
        }
        /// Often one of a few difficult places, so that shapes meet.
        fn place(&mut self) -> P3 {
            let c = [[0.0, 0.0], [45.0, 0.0], [45.0, 35.264389682754654], [180.0, 10.0], [0.0, 90.0], [13.4, 52.5]][self.upto(6)];
            let r = self.size();
            let c = sphere(c).unwrap();
            unit(&add(&c, &mul(r, &[self.unit() - 0.5, self.unit() - 0.5, self.unit() - 0.5])))
        }
        fn ring(&mut self) -> Vec<P3> {
            let c = self.place();
            let (r, n) = (self.size() + 1e-9, 3 + self.upto(9));
            let x = ortho(&c);
            let y = cross(&c, &x);
            (0..n)
                .map(|i| {
                    let a = (i as f64 + 0.8 * self.unit()) / n as f64 * TAU;
                    let d = r * (0.3 + 0.7 * self.unit());
                    unit(&add(&c, &add(&mul(d * a.cos(), &x), &mul(d * a.sin(), &y))))
                })
                .collect()
        }
        fn shape(&mut self, query: bool) -> Shape {
            match self.upto(if query { 7 } else { 5 }) {
                0 | 1 => Point(at(self.place())),
                2 => Line(self.ring()),
                3 => Poly(Polygon(vec![Loop::new(self.ring())])),
                4 => Many(vec![Point(at(self.place())), Poly(Polygon(vec![Loop::new(self.ring())])), Line(self.ring())]),
                5 => {
                    let mut v = self.ring();
                    if self.unit() < 0.5 {
                        v.reverse();
                    }
                    Big(Box::new(Strict::new(Loop::new(v))))
                }
                _ => Cap(Round::new(self.place(), self.size() * 3.3)),
            }
        }
    }
    fn at(p: P3) -> Pt {
        Pt { xy: [lng(&p) * 180.0 / PI, lat(&p) * 180.0 / PI], on: Some(p) }
    }
    fn hit(r: &[(u64, u64)], c: u64) -> bool {
        r.iter().any(|r| (r.0..=r.1).contains(&c))
    }
    /// Whatever matches is found through its cells, with covers of any size.
    #[test]
    fn covers_miss_nothing() {
        let mut r = Rand(0x9e3779b97f4a7c15);
        let mut hits = 0;
        for _ in 0..1500 {
            let q = r.shape(true);
            let ranges = cover(&q, [1, 8, 20, 100][r.upto(4)]);
            assert!(ranges.windows(2).all(|w| w[0].1 < w[1].0));
            for _ in 0..12 {
                let mut o = r.shape(false);
                if r.unit() < 0.3 {
                    // a corner of the one on the other's border
                    let mut e = vec![];
                    edges(&q, &mut e);
                    if let Some(e) = e.first() {
                        o = Point(at(unit(&add(&e.0, &e.1))));
                    }
                }
                if q.is_area() && q.holds(&o) || q.meets(&o) {
                    hits += 1;
                    assert!(cells(&o, 8).iter().any(|&c| hit(&ranges, c)), "{q:?} {o:?}");
                }
            }
        }
        assert!(hits > 2000, "{hits}");
    }
    /// Documents nearer than some distance are all in the circle of that size.
    #[test]
    fn circles_reach_every_distance() {
        let mut r = Rand(77);
        for _ in 0..4000 {
            let (x, o) = (r.place(), r.shape(false));
            let d = o.distance(&x).unwrap();
            let ranges = cover(&Cap(Round::new(x, d * (1.0 + 1e-12) + 1e-15)), 20);
            assert!(cells(&o, 8).iter().any(|&c| hit(&ranges, c)), "{x:?} {o:?} {d}");
        }
    }
    #[test]
    fn grids_miss_nothing() {
        let mut r = Rand(5);
        let mut hits = 0;
        for _ in 0..4000 {
            let g = Grid { bits: 1 + r.upto(32) as u32, ..Default::default() };
            let mut p = |w: f64| [(r.unit() - 0.5) * w, (r.unit() - 0.5) * w];
            let (a, b, w) = (p(360.0), p(20.0), 10.0);
            let q = match (b[0].abs() * 4.0) as u32 % 4 {
                0 => Frame([a[0], a[1]], [a[0] + b[0].abs(), a[1] + b[1].abs()]),
                1 => Circle(a, b[1].abs()),
                2 => Flat((0..5).map(|_| p(w)).map(|p| [p[0] + a[0], p[1] + a[1]]).collect()),
                _ => Cap(Round::new(sphere([a[0], a[1] / 2.0]).unwrap(), b[1].abs() / 57.0)),
            };
            let ranges = g.cover(&q, 1 + hits % 40);
            for _ in 0..20 {
                let d = p(w * 2.0);
                let d = [(a[0] + d[0]).clamp(-180.0, 180.0), (a[1] + d[1]).clamp(-90.0, 90.0)];
                if q.holds(&Point(Pt { xy: d, on: sphere(d) })) {
                    hits += 1;
                    assert!(hit(&ranges, g.cell(d).unwrap()), "{g:?} {q:?} {d:?}");
                }
            }
        }
        assert!(hits > 5000, "{hits}");
    }
    /// Boxes over the edges of long loops only save time.
    #[test]
    fn long_loops_answer_as_short_ones() {
        let mut r = Rand(3);
        for _ in 0..200 {
            let c = r.place();
            let (x, d) = (ortho(&c), r.size() + 1e-9);
            let y = cross(&c, &x);
            let ring = (0..300).map(|i| (TAU * i as f64 / 300.0, d * (0.5 + 0.5 * r.unit()))).map(|(a, d)| unit(&add(&c, &add(&mul(d * a.cos(), &x), &mul(d * a.sin(), &y)))));
            let l = Loop::new(ring.collect());
            let plain = Loop { tree: None, ..l.clone() };
            for i in 0..300 {
                let p = if i % 2 == 0 { unit(&add(&c, &mul(d * 2.0 * r.unit(), &sub(&r.place(), &c)))) } else { unit(&add(l.at(i), l.at(i + 1))) };
                assert_eq!((l.has(&p), loop_at(&l, &p)), (plain.has(&p), loop_at(&plain, &p)));
            }
        }
    }
    #[test]
    fn far_from_an_edge_on_every_side() {
        let v = [[-1.0, -4.0], [2.0, -4.0], [2.0, 0.0], [-1.0, 0.0]].map(|p| sphere(p).unwrap());
        let s = Poly(Polygon(vec![Loop::new(v.to_vec())]));
        assert!((s.distance(&[0.0, 0.0, 1.0]).unwrap() - FRAC_PI_2).abs() < 1e-9);
    }
    #[test]
    fn grid_ends() {
        let g = Grid { bits: 2, min: 0.0, max: 4.0 };
        assert_eq!([[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [4.0, 4.0]].map(|p| g.cell(p)), [Some(0), Some(1), Some(2), Some(15)]);
        assert_eq!(g.cell([4.1, 0.0]), None);
        assert_eq!(g.cover(&Frame([0.0, 0.0], [4.0, 4.0]), 9), vec![(0, 15)]);
    }
    /// Results come by distance, nearest first, whatever the shapes.
    #[test]
    fn near_orders_documents() {
        let doc = |x: f64, y: f64| {
            let mut o = Vec::new();
            let d = o.begin();
            o.raw(ARRAY, b"g", &[]);
            let a = o.begin();
            o.f64("0", x);
            o.f64("1", y);
            o.end(a);
            o.end(d);
            o
        };
        let c = doc(1.0, 2.0);
        let near = Near::around(crate::language::query::Path::new("g"), &get(&c, b"g").unwrap(), true).unwrap();
        let key = |d: &[u8]| {
            let mut k = vec![];
            near.sort_key(d, &mut k);
            k
        };
        assert_eq!(near.distance(&c), Some(0.0));
        let docs = [doc(1.0, 2.1), doc(1.0, 1.8), doc(-3.0, 2.0), doc(179.0, -2.0)];
        assert!(docs.windows(2).all(|w| near.distance(&w[0]) < near.distance(&w[1]) && key(&w[0]) < key(&w[1])));
        assert!((near.distance(&docs[3]).unwrap() - PI * 178.0 / 180.0).abs() < 0.01);
    }
    #[test]
    fn places_out_of_bounds_are_written_as_c_writes_them() {
        let text = |x, y| on_sphere([x, y]).unwrap_err().msg.to_string();
        assert_eq!(text(1234.567, 0.0), "Longitude/latitude is out of bounds, lng: 1234.57 lat: 0");
        assert_eq!(text(999999.7, -100.5), "Longitude/latitude is out of bounds, lng: 1e+06 lat: -100.5");
        assert_eq!(text(-0.00001, 91.0), "Longitude/latitude is out of bounds, lng: -1e-05 lat: 91");
    }
}

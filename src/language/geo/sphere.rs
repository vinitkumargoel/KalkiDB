//! Points, turns, distances and boxes on the sphere.
use crate::base::work;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use super::{P2, P3};

// ---- vectors ----

pub(super) fn add(a: &P3, b: &P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub(super) fn sub(a: &P3, b: &P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub(super) fn mul(k: f64, a: &P3) -> P3 {
    [k * a[0], k * a[1], k * a[2]]
}
#[inline]
pub(super) fn dot(a: &P3, b: &P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
pub(super) fn cross(a: &P3, b: &P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
pub(super) fn norm2(a: &P3) -> f64 {
    dot(a, a)
}
pub(super) fn unit(a: &P3) -> P3 {
    let n = norm2(a).sqrt();
    mul(if n != 0.0 { 1.0 / n } else { n }, a)
}
pub(super) fn angle(a: &P3, b: &P3) -> f64 {
    norm2(&cross(a, b)).sqrt().atan2(dot(a, b))
}
/// The largest component by size.
pub(super) fn major(a: &P3) -> usize {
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
pub(super) fn ortho(a: &P3) -> P3 {
    let mut t = [0.012, 0.0053, 0.00457];
    t[(major(a) + 2) % 3] = 1.0;
    unit(&cross(a, &t))
}
/// A cross product that is never zero.
pub(super) fn normal(a: &P3, b: &P3) -> P3 {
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
pub(super) fn point(lat: f64, lng: f64) -> P3 {
    let c = lat.cos();
    [lng.cos() * c, lng.sin() * c, lat.sin()]
}
/// An angle brought to [-pi, pi].
pub(super) fn wrap(a: f64) -> f64 {
    a - TAU * (a / TAU).round_ties_even()
}
pub(super) fn lat(p: &P3) -> f64 {
    p[2].atan2((p[0] * p[0] + p[1] * p[1]).sqrt())
}
pub(super) fn lng(p: &P3) -> f64 {
    p[1].atan2(p[0])
}

// ---- orientation ----

pub(super) fn sign(x: f64) -> i32 {
    (x > 0.0) as i32 - (x < 0.0) as i32
}
/// Are a, b, c counterclockwise (1) or clockwise (-1) seen from outside? 0 only when two are the same point.
pub(super) fn ccw(a: &P3, b: &P3, c: &P3) -> i32 {
    turn(a, b, c, &cross(a, b))
}
#[inline]
pub(super) fn turn(a: &P3, b: &P3, c: &P3, ab: &P3) -> i32 {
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
pub(super) fn close_turn(a: &P3, b: &P3, c: &P3) -> i32 {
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
pub(super) fn around(a: P2, b: P2, c: P2) -> i32 {
    fn two(a: P2, b: P2) -> i32 {
        let s = if a[0] * b[0] + a[1] * b[1] > 0.0 { -1.0 } else { 1.0 };
        let ab = [a[0] + s * b[0], a[1] + s * b[1]];
        let (da, db) = (a[0] * a[0] + a[1] * a[1], b[0] * b[0] + b[1] * b[1]);
        sign(if da < db || da == db && a < b { (a[0] * ab[1] - a[1] * ab[0]) * s } else { ab[0] * b[1] - ab[1] * b[0] })
    }
    (two(a, b) + two(b, c) + two(c, a)).signum()
}
/// Is the turn around o from a to b to c counterclockwise, b lying between? Equal directions count as in order.
pub(super) fn ordered(a: &P3, b: &P3, c: &P3, o: &P3) -> bool {
    (ccw(b, o, a) >= 0) as u8 + (ccw(c, o, b) >= 0) as u8 + (ccw(a, o, c) > 0) as u8 >= 2
}

/// Tests a chain of edges against one edge.
pub(super) struct Crosser<'a> {
    pub(super) a: &'a P3,
    pub(super) b: &'a P3,
    pub(super) ab: P3,
    pub(super) c: &'a P3,
    pub(super) acb: i32,
}
impl<'a> Crosser<'a> {
    pub(super) fn new(a: &'a P3, b: &'a P3, c: &'a P3) -> Crosser<'a> {
        let mut x = Crosser { a, b, ab: cross(a, b), c, acb: 0 };
        x.at(c);
        x
    }
    pub(super) fn at(&mut self, c: &'a P3) {
        self.c = c;
        self.acb = -turn(self.a, self.b, c, &self.ab);
    }
    /// The edge from the last point to d: 1 crosses, 0 shares an end point, -1 neither.
    #[inline]
    pub(super) fn next(&mut self, d: &'a P3) -> i32 {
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
    pub(super) fn odd(&mut self, d: &'a P3) -> bool {
        let c = self.c;
        match self.next(d) {
            0 => vertex_crossing(self.a, self.b, c, d),
            r => r > 0,
        }
    }
}
pub(super) fn vertex_crossing(a: &P3, b: &P3, c: &P3, d: &P3) -> bool {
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
pub(super) enum Wedge {
    Equal,
    Holds,
    Held,
    Overlap,
    Apart,
}
pub(super) fn wedge(a0: &P3, o: &P3, a2: &P3, b0: &P3, b2: &P3) -> Wedge {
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
pub(super) fn wedge_holds(a0: &P3, o: &P3, a2: &P3, b0: &P3, b2: &P3) -> bool {
    ordered(a2, b2, b0, o) && ordered(b0, a0, a2, o)
}
pub(super) fn wedge_meets(a0: &P3, o: &P3, a2: &P3, b0: &P3, b2: &P3) -> bool {
    !(ordered(a0, b2, b0, o) && ordered(b0, a2, a0, o))
}

// ---- distances ----

/// Is x beside the edge, so that the nearest point is between its ends?
pub(super) fn beside(x: &P3, a: &P3, b: &P3, ab: &P3) -> bool {
    dot(&cross(x, ab), a) > 0.0 && dot(&cross(ab, x), b) > 0.0
}
pub(super) fn edge_distance(x: &P3, a: &P3, b: &P3) -> f64 {
    let ab = normal(a, b);
    if beside(x, a, b, &ab) {
        let s = dot(x, &ab).abs() / norm2(&ab).sqrt();
        return s.min(1.0).asin();
    }
    let d = norm2(&sub(x, a)).min(norm2(&sub(x, b)));
    2.0 * (0.5 * d.sqrt()).min(1.0).asin()
}
pub(super) fn nearest_on(x: &P3, a: &P3, b: &P3) -> P3 {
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
pub(super) struct Lng(pub(super) f64, pub(super) f64);
pub(super) fn west(a: f64, b: f64) -> f64 {
    let d = b - a;
    if d >= 0.0 { d } else { (b + PI) - (a - PI) }
}
impl Lng {
    pub(super) const FULL: Lng = Lng(-PI, PI);
    const EMPTY: Lng = Lng(PI, -PI);
    pub(super) fn pair(a: f64, b: f64) -> Lng {
        let fix = |x: f64| if x == -PI { PI } else { x };
        let (a, b) = (fix(a), fix(b));
        if west(a, b) <= PI { Lng(a, b) } else { Lng(b, a) }
    }
    pub(super) fn full(self) -> bool {
        self.1 - self.0 == TAU
    }
    pub(super) fn empty(self) -> bool {
        self.0 - self.1 == TAU
    }
    pub(super) fn len(self) -> f64 {
        let l = self.1 - self.0;
        if l >= 0.0 {
            l
        } else if l + TAU > 0.0 {
            l + TAU
        } else {
            -1.0
        }
    }
    pub(super) fn has(self, p: f64) -> bool {
        if self.0 > self.1 { (p >= self.0 || p <= self.1) && !self.empty() } else { p >= self.0 && p <= self.1 }
    }
    pub(super) fn holds(self, y: Lng) -> bool {
        match (self.0 > self.1, y.0 > y.1) {
            (true, true) => y.0 >= self.0 && y.1 <= self.1,
            (true, false) => (y.0 >= self.0 || y.1 <= self.1) && !self.empty(),
            (false, true) => self.full() || y.empty(),
            _ => y.0 >= self.0 && y.1 <= self.1,
        }
    }
    pub(super) fn meets(self, y: Lng) -> bool {
        if self.empty() || y.empty() {
            return false;
        }
        match (self.0 > self.1, y.0 > y.1) {
            (true, true) => true,
            (false, false) => y.0 <= self.1 && y.1 >= self.0,
            _ => y.0 <= self.1 || y.1 >= self.0,
        }
    }
    pub(super) fn union(self, y: Lng) -> Lng {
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
    pub(super) fn wider(self, r: f64) -> Lng {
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
pub(super) struct Rect {
    pub(super) lo: f64,
    pub(super) hi: f64,
    pub(super) lng: Lng,
}
impl Rect {
    pub(super) const FULL: Rect = Rect { lo: -FRAC_PI_2, hi: FRAC_PI_2, lng: Lng::FULL };
    const EMPTY: Rect = Rect { lo: 1.0, hi: 0.0, lng: Lng::EMPTY };
    pub(super) fn has(&self, p: &P3) -> bool {
        if self.lng == Lng::FULL && self.lo <= -FRAC_PI_2 && self.hi >= FRAC_PI_2 {
            return true;
        }
        let (a, mut b) = (lat(p), lng(p));
        if b == -PI {
            b = PI;
        }
        a >= self.lo && a <= self.hi && self.lng.has(b)
    }
    pub(super) fn holds(&self, o: &Rect) -> bool {
        (o.lo > o.hi || o.lo >= self.lo && o.hi <= self.hi) && self.lng.holds(o.lng)
    }
    pub(super) fn meets(&self, o: &Rect) -> bool {
        (if self.lo <= o.lo { o.lo <= self.hi && o.lo <= o.hi } else { self.lo <= o.hi && self.lo <= self.hi }) && self.lng.meets(o.lng)
    }
    pub(super) fn union(&self, o: &Rect) -> Rect {
        let (lo, hi) = if self.lo > self.hi {
            (o.lo, o.hi)
        } else if o.lo > o.hi {
            (self.lo, self.hi)
        } else {
            (self.lo.min(o.lo), self.hi.max(o.hi))
        };
        Rect { lo, hi, lng: self.lng.union(o.lng) }
    }
    pub(super) fn full(&self) -> bool {
        self.lng.full() && self.lo <= -FRAC_PI_2 && self.hi >= FRAC_PI_2
    }
    /// Around a chain of edges.
    pub(super) fn of<'a>(chain: impl Iterator<Item = &'a P3>) -> Rect {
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
pub(super) struct Tree {
    /// Level by level from the finest; level k has a box per GROUP << k edges.
    pub(super) levels: Vec<Vec<[P3; 2]>>,
}
pub(super) const GROUP: usize = 16;
pub(super) fn hull(a: &[P3; 2], b: &[P3; 2]) -> [P3; 2] {
    [std::array::from_fn(|i| a[0][i].min(b[0][i])), std::array::from_fn(|i| a[1][i].max(b[1][i]))]
}
pub(super) fn apart(a: &[P3; 2], b: &[P3; 2]) -> bool {
    (0..3).any(|i| a[0][i] > b[1][i] || b[0][i] > a[1][i])
}
/// A box around an arc: it bulges past its chord by less than a quarter of the chord's square.
pub(super) fn arc_box(a: &P3, b: &P3) -> [P3; 2] {
    let m = norm2(&sub(a, b)) / 4.0 + 1e-14;
    [std::array::from_fn(|i| a[i].min(b[i]) - m), std::array::from_fn(|i| a[i].max(b[i]) + m)]
}
impl Tree {
    pub(super) fn new(v: &[P3]) -> Tree {
        let n = v.len();
        let mut levels: Vec<Vec<[P3; 2]>> = vec![(0..n).step_by(GROUP).map(|s| (s..(s + GROUP).min(n)).map(|i| arc_box(&v[i], &v[(i + 1) % n])).reduce(|a, b| hull(&a, &b)).unwrap()).collect()];
        while levels.last().unwrap().len() > 1 {
            levels.push(levels.last().unwrap().chunks(2).map(|c| if c.len() == 2 { hull(&c[0], &c[1]) } else { c[0] }).collect());
        }
        Tree { levels }
    }
    /// Calls f with the first edge of each group whose box passes a test, in order, until it returns true.
    pub(super) fn find(&self, test: &impl Fn(&[P3; 2]) -> bool, f: &mut impl FnMut(usize) -> bool) -> bool {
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
    pub(super) fn near(&self, b: &[P3; 2], f: &mut impl FnMut(usize) -> bool) -> bool {
        self.find(&|x| !apart(x, b), f)
    }
    /// The groups that are not wholly on one side of a plane.
    pub(super) fn along(&self, n: &P3, f: &mut impl FnMut(usize) -> bool) -> bool {
        let far = |x: &[P3; 2], up: usize| (0..3).map(|i| n[i] * x[(n[i] > 0.0) as usize ^ up][i]).sum::<f64>();
        self.find(&|x| far(x, 0) > -1e-14 && far(x, 1) < 1e-14, f)
    }
}

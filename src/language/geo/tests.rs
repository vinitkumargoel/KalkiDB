use super::cells::*;
use super::near::*;
use super::polygon::*;
use super::read::*;
use super::shape::Shape::*;
use super::shape::*;
use super::sphere::*;
use super::*;
use crate::types::bson::*;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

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

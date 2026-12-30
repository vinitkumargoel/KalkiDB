//! Queries that order documents by their distance.
use crate::base::err::*;
use crate::types::bson::*;
use super::shape::Shape::*;
use crate::base::work;
use std::f64::consts::PI;
use super::EARTH;
use super::polygon::Round;
use super::read::{TYPES, flat_point, is_legacy, is_obj, on_sphere, show, stored, strict};
use super::shape::{Pt, Shape, flat_distance};
use super::sphere::sphere;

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
        let rest = if over > 0 { crate::types::bson::doc(|o| iter(d.v).skip(over).for_each(|e| o.el(&e))) } else { vec![] };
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
                return err(NO_QUERY_EXECUTION_PLANS, "error enumerating plans for query: planner returned error :: caused by :: unable to find index for $geoNear query");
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
pub(super) fn text(e: &El) -> String {
    show(&El { t: DOC, ..*e })
}
/// A centre, and whether it is a legacy point.
pub(super) fn centre(e: &El, more: bool) -> Res<(Pt, bool)> {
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
pub(super) fn far(e: &El, codes: [i32; 2]) -> Res<f64> {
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

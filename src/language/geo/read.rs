//! Reading shapes from documents and from queries.
use crate::base::err::*;
use crate::types::bson::*;
use super::shape::Shape::*;
use crate::base::work;
use crate::types::show::{general, json};
use std::collections::HashMap;
use super::{P2, P3};
use super::polygon::{Loop, Polygon, Round, Strict, bits};
use super::shape::{Pt, Shape};
use super::sphere::{mul, sphere};

pub(super) fn is_obj(e: &El) -> bool {
    matches!(e.t, DOC | ARRAY)
}
/// An element as MongoDB's messages show it.
pub(super) fn show(e: &El) -> String {
    match e.t {
        MISSING => "EOO".into(),
        DOUBLE if e.as_f64().is_nan() => "nan".into(),
        _ => json(e),
    }
}
pub(super) fn kind(e: &El) -> &'static str {
    type_name(e.t)
}
/// Two numbers, of an array or of fields with any names. `more`: may other values follow?
pub(super) fn flat_point(e: &El, more: bool) -> Res<P2> {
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
pub(super) fn on_sphere(p: P2) -> Res<P3> {
    sphere(p).map_or_else(|| bad(format!("Longitude/latitude is out of bounds, lng: {} lat: {}", general(p[0], 6), general(p[1], 6))), Ok)
}
pub(super) fn coords(e: &El) -> Res<Vec<P3>> {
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
pub(super) fn line(e: &El) -> Res<Shape> {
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
pub(super) fn ring(e: &El, all: &El) -> Res<Loop> {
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
pub(super) fn poly(e: &El) -> Res<Shape> {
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
pub(super) fn big(e: &El) -> Res<Shape> {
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
pub(super) fn strict(d: &[u8], poly: bool) -> Res<bool> {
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
pub(super) const TYPES: [&str; 7] = ["Point", "LineString", "Polygon", "MultiPoint", "MultiLineString", "MultiPolygon", "GeometryCollection"];
pub(super) fn known(d: &[u8]) -> Option<&str> {
    opt_str(d, "type").filter(|t| TYPES.contains(t))
}
pub(super) fn many(name: &str, e: &El, one: fn(&El) -> Res<Shape>) -> Res<Shape> {
    if e.t != ARRAY {
        return bad(format!("{name} must be an array, instead got type {}", kind(e)));
    }
    if is_empty(e.v) {
        return bad(format!("{name} must have at least 1 element"));
    }
    Ok(Many(iter(e.v).map(|x| one(&x)).collect::<Res<_>>()?))
}
/// A GeoJSON object of a known type.
pub(super) fn geojson(d: &[u8], t: &str) -> Res<Shape> {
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
pub(super) fn is_legacy(e: &El) -> bool {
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
pub(super) fn geometry(e: &El) -> Res<Shape> {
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

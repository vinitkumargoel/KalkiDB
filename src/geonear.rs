//! The $geoNear stage: documents by distance from a point, with the distance written into each. The query engine finds and
//! orders them, as it does for $near; this stage reads the options and adds the fields.
use crate::agg::{Stage, set_path};
use crate::bson::*;
use crate::err::*;
use crate::expr::{self, Ex};
use crate::geo::Near;
use crate::meta;
use crate::options::Series;
use crate::plan;
use crate::query::{self, M, Path, key_str};
use crate::store::Data;

#[derive(Clone)]
pub struct GeoNear {
    near: Ex,
    min: Option<Ex>,
    max: Option<Ex>,
    query: M,
    distance: Option<Path>,
    shape: Option<Path>,
    times: f64,
    key: Option<Path>,
    spherical: bool,
    /// Does a later stage ask for the distance with `$meta`?
    pub tell: bool,
    /// What `open` made of it.
    found: Option<Near>,
}
/// An expression that needs no document.
fn constant(e: &El) -> Option<Res<Ex>> {
    let x = match expr::parse(e) {
        Ok(x) => x,
        e => return Some(e),
    };
    let mut reads = vec![];
    (x.deps(&mut reads) && reads.is_empty()).then_some(Ok(x))
}
fn number(e: &El) -> Res<Ex> {
    let k = key_str(e.key)?;
    let Some(x) = constant(e) else { return err(if k == "minDistance" { 7555701 } else { 7555702 }, format!("$geoNear requires ${k} to evaluate to a constant number")) };
    let x = x?;
    if let Ex::Const(_) = x {
        bound(&x, k)?;
    }
    Ok(x)
}
fn bound(x: &Ex, k: &str) -> Res<f64> {
    let v = x.run(EMPTY)?;
    if !v.el().is_num() {
        return err(TYPE, format!("$geoNear requires ${k} to evaluate to a number"));
    }
    let v = v.el().as_f64();
    if v >= 0.0 { Ok(v) } else { bad(format!("{k} must be nonnegative")) }
}
fn place(e: &El, code: i32) -> Res<Path> {
    let Some(s) = e.as_str() else { return err(code, format!("$geoNear requires that {}'{}' option is a String", if code == 16606 { "the " } else { "" }, key_str(e.key)?)) };
    if s.is_empty() {
        return err(40352, "FieldPath cannot be constructed with empty string");
    }
    Ok(Path { segs: expr::path_segs(s)?, s: s.into() })
}
fn centre(v: &V, spherical: bool) -> Res<Near> {
    let e = v.el();
    if !matches!(e.t, DOC | ARRAY) {
        return err(5860401, "$geoNear requires near argument to be a GeoJSON object or a legacy point(array)");
    }
    Near::around(Path::this(), &e, spherical)
}
impl GeoNear {
    pub fn parse(d: &El) -> Res<GeoNear> {
        if !matches!(d.t, DOC | ARRAY) {
            return err(10065, "invalid parameter: expected an object ($geoNear)");
        }
        if get(d.v, b"near").is_none() && ![&b"limit"[..], b"num", b"start"].iter().any(|k| get(d.v, k).is_some()) {
            return err(5860400, "$geoNear requires a 'near' argument");
        }
        let (mut near, mut least, mut most) = (None, None, None);
        let mut g = GeoNear { near: Ex::Now, min: None, max: None, query: M::True, distance: None, shape: None, times: 1.0, key: None, spherical: false, tell: false, found: None };
        for e in iter(d.v) {
            match key_str(e.key)? {
                "near" => {
                    let Some(x) = constant(&e) else { return err(5860402, "$geoNear requires a constant near argument") };
                    near = Some(x?);
                }
                "distanceField" => g.distance = Some(place(&e, 16606)?),
                "includeLocs" => g.shape = Some(place(&e, 16607)?),
                "minDistance" => least = Some(e),
                "maxDistance" => most = Some(e),
                "spherical" => g.spherical = expr::truthy(&e),
                "query" if e.t == DOC => g.query = query::parse(e.v)?,
                "query" => return err(TYPE, "query must be an object"),
                "distanceMultiplier" if !e.is_num() => return err(TYPE, "distanceMultiplier must be a number"),
                "distanceMultiplier" if !(e.as_f64() >= 0.0) => return bad("distanceMultiplier must be nonnegative"),
                "distanceMultiplier" => g.times = e.as_f64(),
                "key" => match e.as_str() {
                    Some("") => return bad("$geoNear parameter 'key' cannot be the empty string"),
                    Some(s) => g.key = Some(Path { segs: expr::path_segs(s)?, s: s.into() }),
                    None => return err(TYPE, format!("$geoNear parameter 'key' must be of type string but found type: {}", type_name(e.t))),
                },
                "uniqueDocs" => {}
                k @ ("limit" | "num") => return err(if k == "num" { 50857 } else { 50858 }, format!("$geoNear no longer supports the '{k}' parameter. Use a $limit stage instead.")),
                "start" => return err(50856, "$geoNear no longer supports the 'start' argument."),
                k => return bad(format!("Unknown argument to $geoNear: {k}")),
            }
        }
        g.near = near.unwrap_or(Ex::Now);
        g.min = least.map(|e| number(&e)).transpose()?;
        g.max = most.map(|e| number(&e)).transpose()?;
        if let Ex::Const(v) = &g.near {
            centre(v, g.spherical)?;
        }
        Ok(g)
    }
    /// Works out what to look for, once variables have their values, and in which field.
    pub fn open(&mut self, d: Option<&Data>, series: Option<&Series>, ns: &str) -> Res<M> {
        let Some(d) = d else { return err(26, format!("$geoNear needs a collection to run, but {ns} does not exist")) };
        let mut n = centre(&self.near.run(EMPTY)?, self.spherical)?;
        if let Some(x) = &self.min {
            n.min = bound(x, "minDistance")?;
        }
        if let Some(x) = &self.max {
            n.max = bound(x, "maxDistance")?; // and not what the point says
        }
        if let Some(s) = series {
            // it need not have an index on what was measured
            match &self.key {
                None => return err(5892921, "Failed to optimize pipeline :: caused by :: Must specify 'key' option for $geoNear on a time-series collection"),
                Some(k) => n.free = !s.is_meta(&k.s),
            }
            if !matches!(&self.query, M::True) && !matches!(&self.query, M::And(v) if v.is_empty()) {
                return err(1938439, "Failed to optimize pipeline :: caused by :: Must not specify 'query' for $geoNear on a time-series collection; use $match instead");
            }
        }
        n.path = match &self.key {
            Some(k) => k.clone(),
            None => plan::geo_field(d, ns)?,
        };
        self.found = Some(n.clone());
        Ok(M::And(vec![M::Near(Box::new(n)), self.query.clone()]))
    }
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        [Some(&mut self.near), self.min.as_mut(), self.max.as_mut()].into_iter().flatten().for_each(|x| x.bind(vars));
        self.query.bind(vars);
    }
    /// Runs the later stages with what `$meta` has for a document.
    pub fn telling<T>(&self, doc: &[u8], f: impl FnOnce() -> T) -> T {
        if !self.tell {
            return f();
        }
        let Some((d, place)) = self.found.as_ref().and_then(|n| n.closest(doc)) else { return f() };
        let more = |o: &mut Vec<u8>| {
            o.f64("geoNearDistance", d);
            o.raw(place.t, b"geoNearPoint", place.v);
            let a = o.begin_el(ARRAY, b"sortKey");
            o.f64("0", d * self.times);
            o.end(a);
        };
        meta::also(more, f)
    }
    /// Copies a document into o with the distance and the place it was measured to.
    pub fn write(&self, doc: &[u8], o: &mut Vec<u8>) {
        let hit = self.found.as_ref().and_then(|n| n.closest(doc));
        let Some((d, shape)) = hit else { return o.extend_from_slice(doc) };
        let d = V::f64(d * self.times);
        let mut last = doc.to_vec();
        for (p, v) in [(&self.distance, d.el()), (&self.shape, shape)] {
            if let Some(p) = p {
                let mut o = vec![];
                set_path(&last, &p.segs, Some(&v), &mut o);
                last = o;
            }
        }
        o.extend_from_slice(&last);
    }
}
pub const LATE: &str = "$geoNear was not the first stage in the pipeline after optimization. Is optimization disabled or inhibited?";
/// $geoNear can only come first.
pub fn placed(v: &[Stage]) -> Res<()> {
    let first = v.iter().position(|s| !matches!(s, Stage::Match(M::True)) && !matches!(s, Stage::Match(M::And(v)) if v.is_empty()));
    if v.iter().enumerate().any(|(i, s)| matches!(s, Stage::GeoNear(_)) && Some(i) != first) {
        return err(40603, LATE);
    }
    Ok(())
}

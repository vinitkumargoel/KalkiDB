//! The keys of 2dsphere and 2d indexes, and which of them a condition on a place can meet.
//!
//! A place is kept as the number of its cell, 8 bytes behind the class of numbers, so that a range of cells is a range of
//! keys. A document has a key for every combination of a cell and a value of each other field.
use crate::types::bson::*;
use crate::base::err::*;
use crate::types::show::json;
use crate::language::geo::{self, Grid, Near, Shape};
use crate::storage::index::{too_large, Def, Keys, MAX_KEY, SEEN_OTHER, cut_key};
use crate::language::query::Path;

/// Cells for a shape that is no point.
const CELLS: usize = 20;
/// Cells around what a query looks for.
const COVER: usize = 20;

pub enum Geo {
    /// "2dsphere", with the options that were given: its version and the sizes of cells, which change nothing here.
    Sphere([Option<i64>; 3]),
    /// "2d"
    Flat {
        grid: Grid,
        given: [Option<f64>; 3],
    },
}
use Geo::*;

fn refuse<T>(msg: String) -> Res<T> {
    err(CANNOT_CREATE_INDEX, msg)
}
/// Is this field of a key pattern a place?
pub fn is_place(e: &El) -> bool {
    matches!(e.as_str(), Some("2d" | "2dsphere"))
}
/// Reads an index specification with a key of the kind `plugin`.
pub fn parse(d: &[u8], plugin: &str) -> Res<Geo> {
    let num = |k: &str| get(d, k.as_bytes()).filter(|e| e.is_num());
    if plugin == "2dsphere" {
        let v = num("2dsphereIndexVersion");
        if let Some(e) = v.filter(|e| e.as_f64().fract() == 0.0 && !(1.0..=4.0).contains(&e.as_f64())) {
            let how = if e.as_f64() < 1.0 { "Invalid value for" } else { "unsupported" };
            return refuse(format!("{how} geo index version {{ 2dsphereIndexVersion : 2dsphereIndexVersion: {} }}, only versions: [1,2,3,4] are supported", json(&e)));
        }
        return Ok(Sphere(["2dsphereIndexVersion", "coarsestIndexedLevel", "finestIndexedLevel"].map(|k| num(k).map(|e| e.as_f64() as i64))));
    }
    let given = ["bits", "min", "max"].map(|k| num(k).map(|e| e.as_f64()));
    let or = Grid::default();
    let bits = given[0].unwrap_or(or.bits as f64);
    let grid = Grid { bits: if (1.0..33.0).contains(&bits) { bits as u32 } else { 0 }, min: given[1].unwrap_or(or.min), max: given[2].unwrap_or(or.max) };
    Ok(Flat { grid, given })
}
/// Refuses options that don't go together. MongoDB finds these when it builds the index.
pub fn check(g: &Geo, d: &[u8], k: &[u8]) -> Res<()> {
    match g {
        Sphere([_, coarse, fine]) => {
            if let Some(e) = get(d, b"2dsphereIndexVersion").filter(|e| e.as_f64().fract() != 0.0) {
                return bad(format!("Expected field \"2dsphereIndexVersion\" to have a value exactly representable as a 64-bit integer, but found 2dsphereIndexVersion: {}", json(&e)));
            }
            let (c, f) = (coarse.unwrap_or(0), fine.unwrap_or(16));
            if c < 0 {
                return err(16747, "coarsestIndexedLevel must be >= 0");
            }
            if f > 30 {
                return err(16748, "finestIndexedLevel must be <= 30");
            }
            if f < c {
                return err(16749, "finestIndexedLevel must be >= coarsestIndexedLevel");
            }
        }
        Flat { grid, given } => {
            if iter(k).filter(is_place).count() > 1 {
                return err(16800, "can't have 2 geo fields");
            }
            if !iter(k).next().is_some_and(|e| is_place(&e)) {
                return err(16801, "2d has to be first in index");
            }
            if grid.bits == 0 {
                return err(INVALID_OPTIONS, format!("bits for hash must be > 0 and <= 32, but {} bits were specified", given[0].unwrap_or(0.0) as i64));
            }
            let (min, max) = (crate::types::show::general(grid.min, 6), crate::types::show::general(grid.max, 6));
            if !(grid.max > grid.min) || !grid.min.is_finite() || grid.max.is_infinite() {
                return err(INVALID_OPTIONS, format!("region for hash must be valid and have positive area, but [{min}, {max}] was specified"));
            }
            let scale = 2f64.powi(32) / (grid.max - grid.min);
            if !scale.is_finite() || scale <= 0.0 {
                return err(INVALID_OPTIONS, format!("range [{min}, {max}] is either extremely small or large."));
            }
        }
    }
    Ok(())
}
/// Adds the options to an index's listing.
pub fn write(g: &Geo, o: &mut Vec<u8>) {
    match g {
        Sphere([v, coarse, fine]) => {
            o.i32("2dsphereIndexVersion", v.unwrap_or(4) as i32);
            for (k, v) in [("coarsestIndexedLevel", coarse), ("finestIndexedLevel", fine)] {
                v.iter().for_each(|v| o.i32(k, *v as i32));
            }
        }
        Flat { given, .. } => {
            given[0].iter().for_each(|b| o.i32("bits", *b as i32));
            for (k, v) in ["min", "max"].iter().zip(&given[1..]) {
                v.iter().for_each(|v| o.f64(k, *v));
            }
        }
    }
}

// ---- keys ----

/// The key of a cell. The numbers of a sphere's cells are signed in MongoDB, and order so.
pub fn key_of(cell: u64, o: &mut Vec<u8>) {
    o.push(class(I64));
    o.extend_from_slice(&(cell ^ 1 << 63).to_be_bytes());
}
/// One value of a field: its bytes in the key, and itself.
type Part<'a> = (Vec<u8>, V<'a>);

/// The values of a field as an index has them. `arrays` learns after how many steps there was one.
fn values<'a>(e: El<'a>, segs: &[Box<[u8]>], step: usize, arrays: &mut u64, f: &mut dyn FnMut(El<'a>)) {
    match (segs.split_first(), e.t) {
        (None, ARRAY) => {
            *arrays |= 1 << step.min(63);
            if is_empty(e.v) {
                f(El { t: UNDEF, key: b"", v: b"" });
            }
            iter(e.v).for_each(f);
        }
        (None, _) => f(e),
        (Some((s, rest)), DOC) => values(get(e.v, s).unwrap_or(El::MISSING), rest, step + 1, arrays, f),
        (Some((s, rest)), ARRAY) => {
            if let Some(x) = crate::language::query::seg_index(s).and_then(|i| iter(e.v).nth(i)) {
                return values(x, rest, step + 1, arrays, f);
            }
            *arrays |= 1 << step.min(63);
            let mut none = true;
            for x in iter(e.v) {
                none = false;
                values(if x.t == DOC { x } else { El::MISSING }, segs, step, arrays, f);
            }
            if none {
                f(El::MISSING);
            }
        }
        _ => f(El::MISSING),
    }
}
/// The points of a value under a 2d index.
fn points(e: &El, doc: &[u8], grid: &Grid, f: &mut dyn FnMut(u64)) -> Res<()> {
    let shown = || json(&El { t: DOC, key: b"", v: doc });
    let mut one = |v: &[u8]| {
        let mut it = iter(v);
        let (Some(x), Some(y)) = (it.next(), it.next()) else { return err(13068, format!("geo field only has 1 element :: caused by :: {}", shown())) };
        if !x.is_num() || !y.is_num() {
            return err(13026, format!("geo values must be 'legacy coordinate pairs' for 2d indexes :: caused by :: {}", shown()));
        }
        match grid.cell([x.as_f64(), y.as_f64()]) {
            Some(c) => f(c),
            None => return err(13027, format!("point not in interval of [ {}, {} ] :: caused by :: {}", grid.min, grid.max, shown())),
        }
        Ok(())
    };
    if !matches!(e.t, DOC | ARRAY) || is_empty(e.v) {
        return Ok(());
    }
    if iter(e.v).next().is_some_and(|x| x.is_num()) {
        return one(e.v);
    }
    for x in iter(e.v) {
        if !matches!(x.t, DOC | ARRAY) {
            return err(16804, "location object expected, location array not in correct format");
        }
        if !is_empty(x.v) {
            one(x.v)?;
        }
    }
    Ok(())
}
impl Geo {
    /// Everything a field of the index holds of a document.
    fn field<'a>(&self, doc: &'a [u8], path: &Path, desc: bool, place: bool, arrays: &mut u64) -> Res<Vec<Part<'a>>> {
        let root = El { t: DOC, key: b"", v: doc };
        let mut out: Vec<Part> = vec![];
        if !place {
            let mut add = |e: &El<'a>| {
                let mut k = vec![];
                encode_dir(e, desc, &mut k);
                out.push((k, V { t: e.t, b: e.v.into() }));
            };
            if let Sphere(_) = self {
                values(root, &path.segs, 0, arrays, &mut |e| add(&e));
                return Ok(out);
            }
            // several values are one array here
            let mut all = vec![];
            values(root, &path.segs, 0, &mut 0, &mut |e| all.push(e));
            all.retain(|e| !matches!(e.t, MISSING | UNDEF));
            if all.len() < 2 {
                add(all.first().unwrap_or(&El { t: NULL, key: b"", v: b"" }));
                return Ok(out);
            }
            let mut o = vec![];
            let at = o.begin();
            all.iter().enumerate().for_each(|(i, e)| o.raw(e.t, i.to_string().as_bytes(), e.v));
            o.end(at);
            let mut k = vec![];
            encode_dir(&El { t: ARRAY, key: b"", v: &o }, desc, &mut k);
            return Ok(vec![(k, V { t: ARRAY, b: o.into() })]);
        }
        let mut cells = vec![];
        let mut r = Ok(());
        let mut many = false;
        let old = matches!(self, Sphere([Some(1), ..]));
        if !self.flat() {
            // the numbers of a place are no list of values
            let mut a = 0;
            values(root, &path.segs, 0, &mut a, &mut |_| {});
            *arrays |= a & !(1 << path.segs.len().min(63));
        }
        geo::reach(root, &path.segs, &mut |e| {
            if r.is_err() {
                return;
            }
            r = match self {
                Flat { grid, .. } => points(&e, doc, grid, &mut |c| cells.push(c)),
                Sphere(version) => {
                    if !old && (matches!(e.t, NULL | UNDEF) || matches!(e.t, DOC | ARRAY) && is_empty(e.v)) {
                        return;
                    }
                    let one = |s: Shape| {
                        if matches!(s, Shape::Big(_)) {
                            return err(BAD_VALUE, "can't index geometry with strict winding order");
                        }
                        if old && matches!(s, Shape::Many(_)) {
                            return err(BAD_VALUE, "given geometry can't be indexed in the old index format");
                        }
                        let c = geo::cells(&s, CELLS);
                        many |= c.len() > 1;
                        cells.extend(c);
                        Ok(())
                    };
                    geo::indexed(&e, if version[0].is_some_and(|v| v < 4) { 1 } else { 2 }).and_then(one).map_err(|x| Err {
                        code: GEO_KEY_EXTRACTION_FAILED,
                        extra: failing(&path.s, &x, &e),
                        msg: format!("Could not extract geo keys at path '{}' for document with _id {}: {}", path.s, get(doc, b"_id").map_or("{}".into(), |e| json(&e)), x.msg),
                    })
                }
            };
        });
        r?;
        if many {
            *arrays |= 1 << path.segs.len().min(63);
        }
        for c in cells {
            let mut k = vec![];
            key_of(c, &mut k);
            out.push((k, cell_value(c, self.bits(), 0)));
        }
        Ok(out)
    }
    /// Calls f with the values that make up each key of a document.
    fn each(&self, def: &Def, doc: &[u8], arrays: &mut Vec<u64>, f: &mut dyn FnMut(&[&Part]) -> Res<()>) -> Res<()> {
        arrays.resize(def.key.len(), 0);
        let mut fields = vec![];
        let mut any = false;
        for ((path, desc), (e, a)) in def.key.iter().zip(iter(&def.key_doc).zip(arrays)) {
            let place = is_place(&e);
            let mut v = self.field(doc, path, *desc, place, a)?;
            if place {
                any |= !v.is_empty();
                if v.is_empty() {
                    v.push((vec![class(NULL)], V { t: NULL, b: Bytes::Borrowed(b"") }));
                }
            }
            fields.push(v);
        }
        // a document without a place is left out
        if !any && !matches!(self, Sphere([Some(1), ..])) {
            return Ok(());
        }
        let mut at = vec![0; fields.len()];
        loop {
            let parts: Vec<&Part> = fields.iter().zip(&at).map(|(v, i)| &v[*i]).collect();
            f(&parts)?;
            let Some(n) = (0..at.len()).rev().find(|n| at[*n] + 1 < fields[*n].len()) else { return Ok(()) };
            at[n] += 1;
            at[n + 1..].fill(0);
        }
    }
    /// The cell of a value that is one point, which most are. None: it is something else, or can't be indexed.
    pub fn one(&self, e: &El) -> Option<u64> {
        if !matches!(e.t, DOC | ARRAY) || is_empty(e.v) {
            return None;
        }
        match self {
            Flat { grid, .. } => {
                let mut it = iter(e.v);
                let (x, y) = (it.next().filter(El::is_num)?, it.next().filter(El::is_num)?);
                grid.cell([x.as_f64(), y.as_f64()])
            }
            Sphere(version) => match geo::indexed(e, if version[0].is_some_and(|v| v < 4) { 1 } else { 2 }).ok()? {
                Shape::Point(p) => p.on.as_ref().map(geo::cell),
                _ => None,
            },
        }
    }
    pub fn keys(&self, def: &Def, doc: &[u8], k: &mut Keys) -> Res<()> {
        k.seen.iter_mut().for_each(|s| *s = SEEN_OTHER);
        let (mut size, mut v, mut cut) = (0, vec![], false);
        let mut arrays = vec![];
        self.each(def, doc, &mut arrays, &mut |p| {
            let (key, long) = joined(p);
            cut |= long;
            size += key.len() + 24;
            too_large(size, &def.name)?;
            v.push(key);
            Ok(())
        })?;
        k.multikey = v.len() > 1 || arrays.iter().any(|a| *a != 0);
        if k.multikey {
            k.arrays = arrays;
        }
        (k.v, k.cut) = (v, cut);
        Ok(())
    }
    /// The parts of a document's key, by the names of the fields.
    pub fn values_of(&self, def: &Def, doc: &[u8], key: &[u8]) -> Option<Vec<u8>> {
        let mut o = vec![];
        self.each(def, doc, &mut vec![], &mut |p| {
            if o.is_empty() && joined(p).0 == key {
                let at = o.begin();
                for ((_, v), (path, _)) in p.iter().zip(&def.key) {
                    o.raw(if v.t == MISSING { NULL } else { v.t }, path.s.as_bytes(), &v.b);
                }
                o.end(at);
            }
            Ok(())
        })
        .ok()?;
        (!o.is_empty()).then_some(o)
    }
    /// The keys that a place matching a condition can have, both ends included, or None when this kind of index does not
    /// serve it.
    pub fn cover(&self, s: &Shape, within: bool) -> Option<Vec<[Vec<u8>; 2]>> {
        let v = match self {
            Sphere(_) if !s.flat() => signed(geo::cover(s, COVER)),
            Flat { grid, .. } if within && (s.flat() || matches!(s, Shape::Cap(_))) => signed(grid.cover(s, COVER)),
            _ => return None,
        };
        Some(v.into_iter().map(|(a, b)| [a, b].map(|c| {
            let mut k = vec![];
            key_of(c, &mut k);
            k
        })).collect())
    }
    /// The same for a circle around the centre of a $near.
    pub fn around(&self, n: &Near, far: f64) -> Option<Vec<[Vec<u8>; 2]>> {
        if !self.serves(n) {
            return None;
        }
        match n.circle(far) {
            Some(s) => self.cover(&s, true),
            None => Some(vec![[vec![class(I64)], vec![class(I64)]]]),
        }
    }
    /// How many bits of a coordinate a 2d index keeps.
    pub fn bits(&self) -> Option<u32> {
        if let Flat { grid, .. } = self { Some(grid.bits) } else { None }
    }
    /// Refuses a centre that lies outside of what a 2d index covers.
    pub fn holds(&self, n: &Near) -> Res<()> {
        if let Flat { grid, .. } = self
            && grid.cell(n.centre.xy).is_none()
        {
            let point: Vec<u8> = crate::types::bson::doc(|o| n.centre.xy.iter().enumerate().for_each(|(i, v)| o.f64(if i == 0 { "0" } else { "1" }, *v)));
            return err(16433, format!("point not in interval of [ {}, {} ] :: caused by :: {}", grid.min, grid.max, json(&El { t: DOC, key: b"", v: &point })));
        }
        Ok(())
    }
    pub fn flat(&self) -> bool {
        matches!(self, Flat { .. })
    }
    fn serves(&self, n: &Near) -> bool {
        match self {
            Sphere(_) => n.spherical,
            Flat { .. } => n.legacy,
        }
    }
    /// The key of the cell that the centre of a $near lies in.
    pub fn centre(&self, n: &Near) -> Option<Vec<u8>> {
        let c = match self {
            Sphere(_) => geo::cell(&n.centre.on?),
            Flat { grid, .. } => grid.cell(n.centre.xy)?,
        };
        let mut k = vec![];
        key_of(c, &mut k);
        Some(k)
    }
    /// About how far apart, in the unit of a $near, places can be whose keys have as much in common as these two.
    pub fn apart(&self, n: &Near, a: &[u8], b: &[u8]) -> Option<f64> {
        let id = |k: &[u8]| k.get(1..9).map(|k| u64::from_be_bytes(k.try_into().unwrap()));
        let same = (id(a)? ^ id(b)?).leading_zeros();
        Some(match self {
            Sphere(_) => {
                let r = std::f64::consts::FRAC_PI_2 / (1u64 << (same.saturating_sub(3) / 2)) as f64;
                if n.legacy { r } else { r * geo::EARTH }
            }
            Flat { grid, .. } => {
                let r = (grid.max - grid.min) / (1u64 << (same.saturating_sub(64 - 2 * grid.bits) / 2)) as f64;
                if n.spherical { r.to_radians() } else { r }
            }
        })
    }
}
/// A cell as MongoDB shows it: a number, or in a 2d index 8 bytes, which `end` fills up.
pub fn cell_value(c: u64, bits: Option<u32>, end: u64) -> V<'static> {
    let Some(bits) = bits else { return V::own(I64, c.to_le_bytes().to_vec()) };
    let mut b = 8u32.to_le_bytes().to_vec();
    b.push(128);
    let pad = 64 - 2 * bits;
    b.extend_from_slice(&(c << pad | end & ((1 << pad) - 1)).to_be_bytes());
    V::own(BIN, b)
}
fn joined(p: &[&Part]) -> (Vec<u8>, bool) {
    let mut key = Vec::with_capacity(p.iter().map(|p| p.0.len()).sum::<usize>() + 4);
    p.iter().for_each(|p| key.extend_from_slice(&p.0));
    let long = key.len() > MAX_KEY;
    if long {
        cut_key(&mut key);
    }
    (key, long)
}
/// Ranges of unsigned numbers, none of which goes over the middle.
fn signed(v: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    const HALF: u64 = 1 << 63;
    v.into_iter().flat_map(|(a, b)| if a < HALF && b >= HALF { vec![(a, HALF - 1), (HALF, b)] } else { vec![(a, b)] }).collect()
}
/// What is wrong with a shape, for programs to read.
#[cold]
fn failing(path: &str, x: &Err, e: &El) -> Vec<u8> {
    let mut o = vec![];
    let info = o.begin_el(DOC, b"errInfo");
    o.str("failingPath", path);
    o.i32("underlyingCode", x.code);
    o.str("underlyingReason", &x.msg);
    if e.t == DOC {
        o.raw(DOC, b"failingElement", e.v);
    } else {
        let d = o.begin_el(DOC, b"failingElement");
        o.raw(e.t, b"element", e.v);
        o.end(d);
    }
    o.end(info);
    o
}

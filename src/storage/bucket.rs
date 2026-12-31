//! Buckets: how MongoDB stores a time series, and what its tools read and write with `rawData`. Here every reading is a document of
//! its own, so buckets are made when somebody asks for them, and are taken apart when they come.
use crate::base::err::*;
use crate::storage::options::Series;
use crate::types::{bson::*, collation, column};

/// The most readings and bytes of them in a bucket, as in MongoDB.
pub const MOST: usize = 1000;
pub const MOST_BYTES: usize = 125 << 10;
/// The most bytes that the readings of a bucket may take when they are taken apart.
const MOST_APART: usize = 4 * MAX_DOC;
/// Readings whose fields have other types than those before them go into another bucket. So many are looked at.
const KINDS: usize = 8;

/// The buckets that a collection was given. They are no more once they are taken apart, so this is how one is known when it comes again.
pub struct Given {
    /// The collection had nothing before the first of them.
    from_empty: bool,
    ids: std::collections::HashSet<u64>,
}
/// So many are remembered.
const GIVEN: usize = 1 << 20;
impl Given {
    pub fn new(from_empty: bool) -> Given {
        Given { from_empty, ids: Default::default() }
    }
    /// Notes the bucket with this _id. True: its readings can't be there, whatever they look like.
    pub fn is_new(&mut self, id: &[u8]) -> bool {
        if self.ids.len() >= GIVEN {
            (self.from_empty, self.ids) = (false, Default::default());
        }
        self.ids.insert(hash_bytes(0, id)) && self.from_empty
    }
}

/// The least and the largest value of a field, and for documents and arrays those of what is in them.
struct Range<'a> {
    key: &'a [u8],
    /// Numbers of all types are alike.
    class: u8,
    min: El<'a>,
    max: El<'a>,
    inner: Vec<Range<'a>>,
}
/// Finds a field, which mostly is where it was in the last document.
fn at(all: &[Range], key: &[u8], i: usize) -> Option<usize> {
    if all.get(i).is_some_and(|r| r.key == key) { Some(i) } else { all.iter().position(|r| r.key == key) }
}
/// Has each of these fields the type it had so far?
fn alike<'a>(all: &[Range], fields: impl Iterator<Item = El<'a>>) -> bool {
    fields.enumerate().all(|(i, e)| at(all, e.key, i).is_none_or(|n| all[n].class == class(e.t) && (!matches!(e.t, DOC | ARRAY) || alike(&all[n].inner, iter(e.v)))))
}
fn widen<'a>(all: &mut Vec<Range<'a>>, fields: impl Iterator<Item = El<'a>>) {
    for (i, e) in fields.enumerate() {
        let n = at(all, e.key, i).unwrap_or_else(|| {
            all.push(Range { key: e.key, class: class(e.t), min: e, max: e, inner: vec![] });
            all.len() - 1
        });
        let r = &mut all[n];
        if matches!(e.t, DOC | ARRAY) {
            widen(&mut r.inner, iter(e.v));
            continue;
        }
        if e.cmp(&r.min).is_lt() {
            r.min = e;
        }
        if e.cmp(&r.max).is_gt() {
            r.max = e;
        }
    }
}
fn put(all: &[Range], max: bool, o: &mut Vec<u8>) {
    for r in all {
        if matches!(r.min.t, DOC | ARRAY) {
            let d = o.begin_el(r.min.t, r.key);
            put(&r.inner, max, o);
            o.end(d);
        } else {
            o.el(if max { &r.max } else { &r.min });
        }
    }
}
/// Readings that share a bucket.
#[derive(Default)]
struct Part<'a> {
    ranges: Vec<Range<'a>>,
    /// By field, with the number of the reading.
    columns: Vec<(&'a [u8], Vec<(usize, El<'a>)>)>,
    n: usize,
}
impl Series {
    /// Readings with the same number here may share a bucket, if they belong to the same.
    pub fn window(&self, d: &[u8]) -> i64 {
        get(d, self.time.as_bytes()).map_or(0, |t| t.millis()).div_euclid(self.span() * 1000)
    }
    /// What a reading belongs to.
    pub fn meta_of<'a>(&self, d: &'a [u8]) -> Option<El<'a>> {
        self.meta.as_ref().and_then(|m| get(d, m.as_bytes()))
    }
    /// Makes buckets of these readings, which follow each other. They are of one window and belong to the same. `id` makes the last 8
    /// bytes of a bucket's _id of its first reading.
    pub fn buckets(&self, readings: &[u8], rule: collation::Rule, id: &mut dyn FnMut(&[u8]) -> u64, out: &mut Vec<u8>) -> Res<()> {
        let mut parts: Vec<Part> = vec![];
        let mut rest = readings;
        let meta = self.meta.as_ref().map(|m| m.as_bytes());
        while rest.len() > 4 {
            let (d, more) = rest.split_at(rd32(rest) as usize);
            rest = more;
            let fields = || iter(d).filter(|e| Some(e.key) != meta);
            let from = parts.len().saturating_sub(KINDS);
            let n = parts[from..].iter().position(|p| alike(&p.ranges, fields())).map_or_else(
                || {
                    parts.push(Part::default());
                    parts.len() - 1
                },
                |n| from + n,
            );
            let p = &mut parts[n];
            collation::under(rule, || widen(&mut p.ranges, fields()));
            for (i, e) in fields().enumerate() {
                let c = if p.columns.get(i).is_some_and(|c| c.0 == e.key) { Some(i) } else { p.columns.iter().position(|c| c.0 == e.key) };
                match c {
                    // of a name that is there twice, the first one counts
                    Some(c) if p.columns[c].1.last().is_some_and(|l| l.0 == p.n) => {}
                    Some(c) => p.columns[c].1.push((p.n, e)),
                    None => p.columns.push((e.key, vec![(p.n, e)])),
                }
            }
            p.n += 1;
        }
        let meta = self.meta_of(readings);
        parts.iter().try_for_each(|p| self.bucket(p, meta, id, out))
    }
    fn bucket(&self, p: &Part, meta: Option<El>, id: &mut dyn FnMut(&[u8]) -> u64, out: &mut Vec<u8>) -> Res<()> {
        let first = p.ranges.iter().find(|r| r.key == self.time.as_bytes()).map_or(0, |r| r.min.millis());
        let start = first.div_euclid(self.round() * 1000) * self.round();
        let time = (start * 1000).to_le_bytes();
        let mut own = vec![];
        p.columns.iter().filter_map(|c| c.1.first()).for_each(|(_, e)| own.el(e));
        meta.iter().for_each(|m| own.el(m));
        let mut oid = [0; 12];
        // beyond the years an ObjectId knows, the first bit is set
        let far = if (0..1 << 31).contains(&start) { 0 } else { 1 << 31 };
        oid[..4].copy_from_slice(&(start as u32 | far).to_be_bytes());
        oid[4..].copy_from_slice(&id(&own).to_be_bytes());
        let from = out.len();
        let b = out.begin();
        out.raw(OID, b"_id", &oid);
        let c = out.begin_el(DOC, b"control");
        out.i32("version", 2);
        for (name, max) in [("min", false), ("max", true)] {
            let d = out.begin_el(DOC, name.as_bytes());
            for r in &p.ranges {
                if r.key == self.time.as_bytes() && !max { out.raw(DATE, r.key, &time) } else { put(std::slice::from_ref(r), max, out) }
            }
            out.end(d);
        }
        out.i32("count", p.n as i32);
        // MongoDB adds no readings to such a bucket. It could to others, but expects that it packed them itself, and to the last bit
        out.bool("closed", true);
        out.end(c);
        if let Some(m) = meta {
            out.raw(m.t, b"meta", m.v);
        }
        let d = out.begin_el(DOC, b"data");
        for (name, vals) in &p.columns {
            out.raw(BIN, name, &binary(7, &column::write(p.n, vals)));
        }
        out.end(d);
        out.end(b);
        if out.len() - from > MAX_DOC {
            return err(BSON_OBJECT_TOO_LARGE, format!("A reading of this time series is too large for a bucket, which has room for {MAX_DOC} bytes. A plain find gives it."));
        }
        Ok(())
    }
    /// The readings in a bucket.
    pub fn readings(&self, bucket: &[u8]) -> Res<Vec<Vec<u8>>> {
        let id = get(bucket, b"_id").unwrap_or(El::MISSING);
        self.taken_apart(bucket, &id).map_err(|e| {
            let mut extra = vec![];
            extra.doc("errInfo", bucket);
            let which = match e.code {
                BAD_VALUE => "BadValue".into(),
                n => format!("Location{n}"),
            };
            let id = if id.t == OID { crate::base::hash::hex(id.v) } else { crate::types::show::json(&id) };
            Err { code: DOCUMENT_VALIDATION_FAILURE, msg: format!("{which}: Bucket _id: {id} :: caused by :: {}", e.msg), extra }
        })
    }
    fn taken_apart(&self, bucket: &[u8], id: &El) -> Res<Vec<Vec<u8>>> {
        let within = |d: &'_ [u8], k: &str| get(d, k.as_bytes()).map(|e| (e.t, e.v.as_ptr() as usize - d.as_ptr() as usize, e.v.len()));
        let inner = |d: &'_ [u8], k: &str| match within(d, k) {
            Some((DOC, at, n)) => Ok(at..at + n),
            None => err(10065, "invalid parameter: expected an object ()"),
            Some(_) => err(10065, format!("invalid parameter: expected an object ({k})")),
        };
        let control = &bucket[inner(bucket, "control")?];
        let (min, max) = (&control[inner(control, "min")?], &control[inner(control, "max")?]);
        let data = &bucket[inner(bucket, "data")?];
        if id.t != OID {
            return err(13111, format!("wrong type for field (_id) {} != objectId", type_name(id.t)));
        }
        let time = self.time.as_bytes();
        let date = |d: &[u8]| match get(d, time) {
            Some(t) if t.t == DATE => Ok(t.millis()),
            Some(t) => err(13111, format!("wrong type for field ({}) {} != date", self.time, type_name(t.t))),
            None => err(13111, "field not found, expected type date"),
        };
        let (first, last) = (date(min)?, date(max)?);
        let said = u32::from_be_bytes([id.v[0], id.v[1], id.v[2], id.v[3]]);
        if (0..1 << 31).contains(&first.div_euclid(1000)) && said != first.div_euclid(1000) as u32 {
            let iso = crate::base::clock::iso;
            let msg = "Mismatch between the embedded timestamp";
            return bad(format!("{msg} {} in the time-series bucket '_id' field and the timestamp {} in 'control.min' field.", iso(said as i64 * 1000), iso(first)));
        }
        let version = get(control, b"version").and_then(|v| v.as_i64()).unwrap_or(i32::MIN as i64);
        if !(1..=3).contains(&version) {
            return bad(format!("Invalid value for 'control.version'. Expected 1, 2, or 3, but got {version}."));
        }
        if last.saturating_sub(first) > self.span() * 1000 {
            let msg = "Time span of measurements in the bucket is too large. The difference between control.max and control.min is";
            return bad(format!("{msg} {} ms, but the maximum allowed span is {} seconds.", last.saturating_sub(first), self.span()));
        }
        let fields = [min, max, data].map(|d| iter(d).count());
        if fields[0] != fields[2] || fields[1] != fields[2] {
            return bad(format!(
                "Mismatch between the number of time-series control fields and the number of data fields. Control had {} min fields and {} max fields, but observed data had {} fields.",
                fields[0], fields[1], fields[2]
            ));
        }
        let meta = get(bucket, b"meta");
        if meta.is_some() && self.meta.is_none() {
            return bad("The bucket has a 'meta' field, but its collection has no 'metaField'");
        }
        // a small bucket can stand for very many readings
        let mut room = column::Room { count: get(control, b"count").and_then(|c| c.as_i64()).unwrap_or(0).max(0) as usize, left: MOST_APART };
        let mut columns = vec![];
        for e in iter(data) {
            let c = match (version, e.t) {
                (1, DOC) => {
                    let mut v: Vec<_> = iter(e.v).map(|x| (std::str::from_utf8(x.key).ok().and_then(|k| k.parse().ok()).unwrap_or(usize::MAX), x)).collect();
                    // they are in order, unless somebody else made this bucket. The first of two for one reading counts
                    v.sort_by_key(|x| x.0);
                    Column::Plain(v)
                }
                (2 | 3, BIN) if e.v[4] == 7 => match column::read(&e.v[5..], &mut room) {
                    Some(v) => Column::Packed(v),
                    None => return bad(format!("Invalid BSON column in field '{}', or it has more values than the bucket says or there is room for", String::from_utf8_lossy(e.key))),
                },
                _ => return bad(format!("The data of field '{}' is no column", String::from_utf8_lossy(e.key))),
            };
            columns.push((e.key, c));
        }
        // First the time, as every reading has one. Then the _id: so they are stored, and a reading that is there already is found
        columns.sort_by_key(|c| if c.0 == time { 0 } else { 1 + (c.0 != b"_id") as u8 });
        let Some((_, times)) = columns.first().filter(|c| c.0 == time) else { return err(13111, "field not found, expected type date") };
        let n = match times {
            Column::Plain(v) => v.len(),
            Column::Packed(v) => v.len(),
        };
        for (name, c) in &columns {
            let (want, have) = match c {
                Column::Packed(v) => (get(control, b"count").and_then(|c| c.as_i64()).unwrap_or(0), v.len()),
                Column::Plain(v) => (n as i64, if v.iter().all(|x| x.0 < n) { n } else { v.len() }),
            };
            if want != have as i64 {
                return bad(format!("Incorrect column data count for field '{}'. Expected {want}, but found {have}.", String::from_utf8_lossy(name)));
            }
        }
        let mut places = vec![0; columns.len()];
        let mut size = 0;
        (0..n)
            .map(|i| {
                let mut o = vec![];
                let d = o.begin();
                for (nth, (key, c)) in columns.iter().enumerate() {
                    let v = match c {
                        Column::Packed(v) => v.get(i),
                        Column::Plain(v) => {
                            let p = &mut places[nth];
                            *p += v[*p..].iter().take_while(|x| x.0 < i).count();
                            v.get(*p).filter(|x| x.0 == i).map(|x| x.1)
                        }
                    };
                    match v {
                        Some(v) => o.el(&El { key, ..v }),
                        None if nth == 0 => return bad(format!("A reading has no '{}'", self.time)),
                        None => {}
                    }
                    if nth == 0
                        && let (Some(m), Some(name)) = (&meta, &self.meta)
                    {
                        o.el(&El { key: name.as_bytes(), ..*m });
                    }
                }
                if !columns.iter().any(|c| c.0 == b"_id") {
                    // always the same one, so that it is known when the bucket comes again
                    let mut own = id.v.to_vec();
                    own[4..].copy_from_slice(&hash_bytes(i as u64, id.v).to_be_bytes());
                    o.raw(OID, b"_id", &own);
                }
                o.end(d);
                size += o.len();
                if size > MOST_APART {
                    return bad(format!("The measurements of the bucket take more than {MOST_APART} bytes"));
                }
                // whatever a column can say, only documents as a client may send them are stored
                if validate_sent(&o).is_err() {
                    return bad("A measurement in the bucket is no valid document");
                }
                Ok(o)
            })
            .collect()
    }
}
enum Column<'a> {
    /// Each value with the number of its reading.
    Plain(Vec<(usize, El<'a>)>),
    Packed(column::Values),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series() -> Series {
        let d = doc(|o| {
            o.str("timeField", "t");
            o.str("metaField", "m");
        });
        Series::parse(&d, "a.b").unwrap_or_else(|e| panic!("{}", e.msg))
    }
    #[test]
    fn readings_come_back() {
        let s = series();
        let reading = |i: i64| {
            doc(|o| {
                o.date("t", 1_780_000_000_000 + i * 1000);
                o.str("m", "sensor");
                o.i64("_id", i);
                match i % 7 {
                    0 => o.str("v", "none"),
                    1 => {}
                    _ => o.f64("v", i as f64 / 10.0),
                }
                o.doc("in", &doc(|o| o.int("x", i % 5)));
            })
        };
        let all: Vec<Vec<u8>> = (0..500).map(reading).collect();
        let mut out = vec![];
        s.buckets(&all.concat(), None, &mut |b| hash_bytes(0, b), &mut out).ok().unwrap();
        let (mut rest, mut back, mut n) = (&out[..], vec![], 0);
        while !rest.is_empty() {
            let (b, more) = rest.split_at(rd32(rest) as usize);
            assert!(validate_sent(b).is_ok());
            back.extend(s.readings(b).unwrap_or_else(|e| panic!("{}", e.msg)));
            (rest, n) = (more, n + 1);
        }
        assert_eq!(n, 2); // text and numbers don't share one
        back.sort_by_key(|d| opt_int(d, "_id", 0));
        assert!(back == all);
    }
}

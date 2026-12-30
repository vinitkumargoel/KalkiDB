//! $densify: adds the documents that are missing in a regular series of numbers or times. And $fill, which gives values to
//! fields that have none; it is made of other stages.
use crate::pipeline::{docs::under, env::Env, parse::{At, written}, stage::{Sink, Stage, Step}};
use crate::types::{bson::*, date::{self, Unit}, zone::Zone};
use crate::base::{err::*, work::Mem};
use crate::language::{args::{computed, fields, path, sort_spec, texts}, expr::{self, resolve_v}, meta, query::{Path, meet}, rewrite::made};
use std::collections::HashMap;

/// Most documents one stage may add.
const MOST: usize = 500_000;

#[derive(Clone)]
struct Densify {
    field: Path,
    by: Vec<Path>,
    step: V<'static>,
    unit: Option<Unit>,
    bounds: Bounds,
    parts: Vec<Part>,
    find: HashMap<u64, Vec<usize>>,
    /// The first and the last value of all, for the bounds "full".
    ends: Option<(V<'static>, V<'static>)>,
    added: usize,
}
#[derive(Clone)]
enum Bounds {
    Full,
    Partition,
    From(V<'static>, V<'static>),
}
/// Documents with the same values in the fields to partition by.
#[derive(Clone)]
struct Part {
    /// These values, as the document that new ones start with.
    id: Vec<u8>,
    /// The next number of the series; what is below it is there or was added.
    next: V<'static>,
    /// Nothing was added yet, though its first document was a step from the start.
    waits: bool,
}

pub fn parse(e: &El, v: &mut Vec<Stage>) -> Res<()> {
    const NAME: &str = "$densify";
    if e.t != DOC {
        return err(PARSE, format!("The $densify stage specification must be an object, found {}", type_name(e.t)));
    }
    fields(NAME, e.v, &[("field", "s!"), ("partitionByFields", "a"), ("range", "o!")])?;
    let (r, name) = (opt_doc(e.v, "range"), opt_str(e.v, "field").unwrap_or(""));
    fields("$densify.range", r, &[("bounds", "t!"), ("step", "nint, double, decimal, long!"), ("unit", "s")])?;
    let by = get(e.v, b"partitionByFields").filter(|l| l.t == ARRAY).map_or(Ok(vec![]), |l| texts("$densify.partitionByFields", &l))?;
    let step = get(r, b"step").unwrap_or(El::MISSING);
    let unit = opt_str(r, "unit");
    let bounds = bounds(&step, unit, &get(r, b"bounds").unwrap_or(El::MISSING), by.is_empty())?;
    for p in &by {
        if *p == name || name.is_empty() || p.len() > name.len() && meet(p, name) {
            return err(8993000, format!("partitionByFields '{p}' cannot include field '{name}' that is being densified."));
        }
        if p.is_empty() || meet(p, name) {
            return err(9554500, format!("field '{name}' that is being densified cannot include partitionByFields '{p}'."));
        }
    }
    let field = path(name)?;
    let by = by.into_iter().map(path).collect::<Res<Vec<_>>>()?;
    // the partitions may only stay together when each has a series of its own
    let first = if matches!(bounds, Bounds::Full) { &[] } else { &by[..] };
    v.push(Stage::Sort(first.iter().chain([&field]).map(|p| (p.clone(), false)).collect()));
    let step = V::of(step).owned();
    v.push(Stage::of(Densify { field, by, step, unit: unit.map(Unit::parse).transpose()?, bounds, parts: vec![], find: HashMap::new(), ends: None, added: 0 }));
    Ok(())
}
fn bounds(step: &El, unit: Option<&str>, b: &El, whole: bool) -> Res<Bounds> {
    if !(step.as_f64() > 0.0) {
        return err(5733401, "The step parameter in a range statement must be a strictly positive numeric value");
    }
    if let Some(u) = unit {
        if step.as_i64().is_none() {
            return err(6586400, "The step parameter in a range statement must be a whole number when densifying a date range");
        }
        Unit::parse(u)?;
    }
    if let Some(s) = b.as_str() {
        return match s {
            "full" => Ok(Bounds::Full),
            "partition" if whole => err(5733408, "One cannot specify the bounds as 'partition' without specifying a non-empty array of partitionByFields. You may have meant to specify 'full' bounds."),
            "partition" => Ok(Bounds::Partition),
            _ => err(5946802, "Bounds string must either be 'full' or 'partition'"),
        };
    }
    if b.t != ARRAY {
        return err(5733404, "The bounds in a range statement must be the string 'full', 'partition', or an ascending array of two numbers or two dates");
    }
    let list: Vec<El> = iter(b.v).collect();
    let [low, high] = list[..] else { return err(5733403, "A bounding array in a range statement must have exactly two elements") };
    if low.cmp(&high).is_gt() {
        return err(5733402, "A bounding array must be an ascending array of either two dates or two numbers");
    }
    const MIXED: &str = "A bounding array must contain either both dates or both numeric types";
    match low.t {
        DATE if high.t != DATE => return err(5733406, MIXED),
        DATE if unit.is_none() => return err(5733410, "A bounding array of dates must specify a unit"),
        DATE => {}
        _ if !low.is_num() => return err(5946800, "Explicit bounds must be numeric or dates"),
        _ if unit.is_some() => return err(5733409, "Numeric bounds may not have unit parameter"),
        _ if !high.is_num() => return err(5733406, MIXED),
        _ if low.t != high.t || low.t != step.t => return err(5876900, "Upper bound, lower bound, and step must all have the same type"),
        _ => {}
    }
    Ok(Bounds::From(V::of(low).owned(), V::of(high).owned()))
}
impl Densify {
    /// The value some steps from another.
    fn away(&self, v: &V, steps: i64) -> Res<V<'static>> {
        match self.unit {
            Some(u) => {
                let n = self.step.el().as_i64().unwrap_or(1).saturating_mul(steps);
                Ok(V::date(date::add(v.el().millis(), u, n, &Zone::Utc)?))
            }
            None if steps == 1 => Ok(expr::add(&v.el(), &self.step.el())),
            None => Ok(expr::add(&v.el(), &expr::multiply(&self.step.el(), &V::int(steps).el()).el())),
        }
    }
    fn after(&self, v: &V) -> Res<V<'static>> {
        self.away(v, 1)
    }
    /// The place of a document's partition, which is new when it equals the number of them.
    fn part(&self, doc: &[u8]) -> (u64, Vec<u8>, usize) {
        let mut id = EMPTY.to_vec();
        for p in &self.by {
            // as an expression reads it: through arrays, all their items' values
            let v = resolve_v(V::new(DOC, doc), &p.segs);
            // where it is missing, the documents it would be in are there all the same
            let (segs, v) = if v.t == MISSING { (&p.segs[..p.segs.len() - 1], V::new(DOC, EMPTY)) } else { (&p.segs[..], v) };
            if !segs.is_empty() && (v.b.len() > EMPTY.len() || v.t != DOC || under(&id, segs).is_none()) {
                let mut o = vec![];
                set_path(&id, segs, Some(&v.el()), &mut o);
                id = o;
            }
        }
        let whole = |d| El { t: DOC, key: b"", v: d };
        let h = whole(&id).hash();
        let i = self.find.get(&h).and_then(|l| l.iter().find(|i| whole(&self.parts[**i].id).same(&whole(&id)))).copied();
        (h, id, i.unwrap_or(self.parts.len()))
    }
    /// Adds what is missing in partition `i` before `end`, or up to it. False: no more are wanted.
    fn fill(&mut self, i: usize, end: &V, with: bool, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        // the document that shows what is missing has a score, but not these
        meta::unknown(|| self.filled(i, end, with, sink, env))
    }
    fn filled(&mut self, i: usize, end: &V, with: bool, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let mut o = vec![];
        loop {
            let next = &self.parts[i].next;
            let c = next.el().cmp(&end.el());
            if c.is_gt() || !with && c.is_eq() {
                return Ok(true);
            }
            o.clear();
            match &self.field.segs[..] {
                [name] if is_empty(&self.parts[i].id) => {
                    let d = o.begin();
                    o.raw(next.t, name, &next.b);
                    o.end(d);
                }
                segs => set_path(&self.parts[i].id, segs, Some(&next.el()), &mut o),
            }
            self.parts[i].next = self.after(next)?;
            self.added += 1;
            if self.added > MOST {
                return err(
                    5897900,
                    format!("Generated {} documents in $densify, which is over the limit of {MOST}. Increase the 'internalQueryMaxAllowedDensifyDocs' parameter to allow more generated documents", self.added),
                );
            }
            made(&o)?;
            if !sink(&o, env)? {
                return Ok(false);
            }
        }
    }
    fn check(&self, v: &El) -> Res<()> {
        const WHY: &str = "densify value in collection when step";
        match v.t {
            DATE if self.unit.is_none() => err(6053600, format!("Encountered date {WHY} does not have a date unit.")),
            _ if v.is_num() && self.unit.is_some() => err(6053600, format!("Encountered numeric {WHY} has a date unit.")),
            t if t == DATE || v.is_num() => Ok(()),
            _ => err(5733201, "Densify field type must be numeric or a date"),
        }
    }
}
impl Step for Densify {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let Some(v) = under(doc, &self.field.segs).filter(|v| !v.is_nullish()) else { return sink(doc, env) };
        self.check(&v)?;
        let v = V::of(v);
        let (h, mut id, i) = self.part(doc);
        let known = i < self.parts.len();
        if matches!(self.bounds, Bounds::Full) {
            let min = self.ends.take().map_or_else(|| v.clone().owned(), |e| e.0);
            self.ends = Some((min, v.clone().owned()));
        }
        if i == self.parts.len() {
            let next = match (&self.bounds, &self.ends) {
                (Bounds::From(low, _), _) => low.clone(),
                (Bounds::Full, Some((min, _))) => min.clone(),
                _ => v.clone().owned(),
            };
            mem.grow((id.len() + next.b.len() + 120) as isize)?;
            let full = matches!(self.bounds, Bounds::Full) && v.el().cmp(&next.el()).is_gt();
            let near = full && v.el().cmp(&self.after(&next)?.el()).is_le();
            self.parts.push(Part { id: std::mem::take(&mut id), next, waits: full });
            self.find.entry(h).or_default().push(i);
            if near {
                return sink(doc, env);
            }
        }
        if std::mem::take(&mut self.parts[i].waits) {
            // a step back and one forward can give another type, or another day of the month
            self.parts[i].next = self.after(&self.away(&self.parts[i].next, -1)?)?;
        }
        let end = match &self.bounds {
            Bounds::From(_, high) if high.el().cmp(&v.el()).is_lt() => high.clone(),
            _ => v.clone().owned(),
        };
        // under a collation, new documents spell the partition as the document after them does
        if known {
            std::mem::swap(&mut self.parts[i].id, &mut id);
        }
        let more = self.fill(i, &end, false, sink, env)?;
        if known {
            std::mem::swap(&mut self.parts[i].id, &mut id);
        }
        if !more {
            return Ok(false);
        }
        let below = !matches!(&self.bounds, Bounds::From(_, high) if self.parts[i].next.el().cmp(&high.el()).is_ge());
        if below && self.parts[i].next.el().cmp(&v.el()).is_eq() {
            self.parts[i].next = self.after(&v)?;
        }
        sink(doc, env)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let (end, with) = match (&self.bounds, &self.ends) {
            (Bounds::From(low, high), _) => {
                if self.by.is_empty() && self.parts.is_empty() {
                    self.parts.push(Part { id: EMPTY.to_vec(), next: low.clone(), waits: false });
                }
                (high.clone(), false)
            }
            (Bounds::Full, Some((_, max))) => (max.clone(), true),
            _ => return Ok(()),
        };
        for i in 0..self.parts.len() {
            if !self.fill(i, &end, with, sink, env)? {
                break;
            }
        }
        Ok(())
    }
}

// ---- $fill ----

pub fn fill(e: &El, at: &At, v: &mut Vec<Stage>) -> Res<()> {
    const NAME: &str = "$fill";
    if e.t != DOC {
        return err(PARSE, format!("The $fill stage specification must be an object, found {}", type_name(e.t)));
    }
    fields(NAME, e.v, &[("partitionBy", "t"), ("partitionByFields", "a"), ("sortBy", "o"), ("output", "o!")])?;
    let out = opt_doc(e.v, "output");
    let names = get(e.v, b"partitionByFields").filter(|l| l.t == ARRAY);
    let names = names.map(|l| texts("$fill.partitionByFields", &l)).transpose()?;
    if is_empty(out) {
        return err(6050203, "The output field in '$fill' must contain an object with at least one element");
    }
    let by = get(e.v, b"partitionBy");
    if let Some(b) = by.filter(|b| !matches!(b.t, STR | DOC)) {
        return err(TYPE, format!("BSON field '$fill.partitionBy' is the wrong type '{}', expected types '[object, string]'", type_name(b.t)));
    }
    if by.is_some() && names.is_some() {
        return err(6050204, "Maximum one of 'partitionBy' and 'partitionByFields can be specified in '$fill'");
    }
    let (methods, values) = outputs(out)?;
    let sort = get(e.v, b"sortBy").filter(|s| s.t == DOC);
    if let Some(s) = &sort {
        sort_spec(s)?;
    }
    if let Some(b) = by.filter(|b| computed(b)) {
        expr::parse(&b)?;
    }
    // any constant is one partition for the windows, but without them it is read as a path
    if let Some(s) = by.and_then(|b| b.as_str()).filter(|s| is_empty(&methods) && !s.starts_with('$')) {
        return err(16873, format!("FieldPath '{s}' doesn't start with $"));
    }
    let mut id = EMPTY.to_vec();
    for n in names.iter().flatten() {
        let mut o = vec![];
        set_path(&id, &path(n)?.segs, Some(&V::str(&format!("${n}")).el()), &mut o);
        id = o;
    }
    if !is_empty(&methods) {
        let mut o = vec![];
        let d = o.begin();
        match by {
            Some(b) => o.raw(b.t, b"partitionBy", b.v),
            None if is_empty(&id) => {}
            None => o.doc("partitionBy", &id),
        }
        if let Some(s) = sort {
            o.doc("sortBy", s.v);
        }
        o.doc("output", &methods);
        o.end(d);
        written(at, v, "$setWindowFields", &o)?;
    }
    if is_empty(&values) { Ok(()) } else { written(at, v, "$addFields", &values) }
}
/// The windows and the added fields that an output stands for.
fn outputs(out: &[u8]) -> Res<(Vec<u8>, Vec<u8>)> {
    let (mut windows, mut values) = (vec![], vec![]);
    let (w, a) = (windows.begin(), values.begin());
    for x in iter(out) {
        if x.t != DOC {
            return err(6050200, "Each fill output specification must be an object with exactly one field");
        }
        fields("$fill", x.v, &[("value", "t"), ("method", "s")])?;
        if get(x.v, b"method").is_some() && get(x.v, b"value").is_some() {
            return err(6050201, "Each fill output specification must have exactly one of 'method' or 'value' fields, not both");
        }
        let own = format!("${}", String::from_utf8_lossy(x.key));
        let op = |o: &mut Vec<u8>, name: &str| {
            let d = o.begin_el(DOC, x.key);
            o.str(name, &own);
            o.end(d);
        };
        match opt_str(x.v, "method") {
            Some("linear") => op(&mut windows, "$linearFill"),
            Some("locf") => op(&mut windows, "$locf"),
            Some(_) => return err(6050202, "Method must be either locf or linear"),
            None => {
                let same = V::str(&own); // with no value either, the field stays as it is
                let value = get(x.v, b"value").unwrap_or(same.el());
                let d = values.begin_el(DOC, x.key);
                let l = values.begin_el(ARRAY, b"$ifNull");
                values.str("0", &own);
                values.raw(value.t, b"1", value.v);
                values.end(l);
                values.end(d);
            }
        }
    }
    windows.end(w);
    values.end(a);
    Ok((windows, values))
}

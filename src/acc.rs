//! Accumulators: what $group, $bucket and the windows of $setWindowFields make of many values.
use crate::bson::*;
use crate::dec::Dec;
use crate::err::*;
use crate::exec::sort_key;
use crate::expr::{self, Ctx, Ex, SortSpec};
use crate::js_use;
use crate::query::key_str;
use crate::work;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;

#[derive(Clone)]
pub struct AccDef {
    pub name: String,
    pub op: &'static str,
    pub arg: Ex,
    pub n: Option<Ex>,
    pub sort: SortSpec,
}
const ACCS: &[&str] = &[
    "$sum",
    "$avg",
    "$min",
    "$max",
    "$first",
    "$last",
    "$push",
    "$addToSet",
    "$stdDevPop",
    "$stdDevSamp",
    "$mergeObjects",
    "$count",
    "$firstN",
    "$lastN",
    "$minN",
    "$maxN",
    "$top",
    "$bottom",
    "$topN",
    "$bottomN",
    "$accumulator",
];

pub fn acc(name: &str, e: &El) -> Res<AccDef> {
    let one = if e.t == DOC { iter(e.v).next() } else { None };
    let Some(a) = one else { return err(40234, format!("The field '{name}' must be an accumulator object")) };
    if iter(e.v).count() != 1 {
        return err(40238, format!("The field '{name}' must specify one accumulator"));
    }
    let k = key_str(a.key)?;
    let Some(op) = ACCS.iter().find(|x| **x == k) else { return err(15952, format!("unknown group operator '{k}'")) };
    let mut d = AccDef { name: name.into(), op, arg: Ex::Const(V::null()), n: None, sort: vec![] };
    let part = |f: &str| match get(a.v, f.as_bytes()) {
        Some(x) if a.t == DOC => expr::parse(&x),
        _ => err(5787900, format!("Missing value for '{f}' in {k}")),
    };
    match *op {
        "$count" => {
            if a.t != DOC || !is_empty(a.v) {
                return err(15955, "$count takes no arguments, i.e. $count:{}");
            }
            d.op = "$sum";
            d.arg = Ex::Const(V::i32(1));
        }
        "$accumulator" => d.arg = Ex::Js(Box::new(js_use::Call::accumulator(&a)?)),
        "$firstN" | "$lastN" | "$minN" | "$maxN" => {
            d.arg = part("input")?;
            d.n = Some(part("n")?);
        }
        "$top" | "$bottom" | "$topN" | "$bottomN" => {
            d.arg = part("output")?;
            if op.ends_with('N') {
                d.n = Some(part("n")?);
            }
            d.sort = match get(a.v, b"sortBy") {
                Some(s) => expr::parse_sort(&s)?,
                None => return err(5788005, format!("Missing value for 'sortBy' in {k}")),
            };
        }
        _ => {
            if a.t == ARRAY && iter(a.v).count() != 1 {
                return err(40237, format!("The {k} accumulator is a unary operator"));
            }
            d.arg = expr::parse(&if a.t == ARRAY { iter(a.v).next().unwrap() } else { a })?;
        }
    }
    Ok(d)
}
pub fn accs(d: &[u8], skip: &[u8]) -> Res<Vec<AccDef>> {
    iter(d)
        .filter(|e| e.key != skip)
        .map(|e| {
            let n = key_str(e.key)?;
            if n.contains('.') {
                return err(40235, format!("The field name '{n}' cannot contain '.'"));
            }
            if n.starts_with('$') {
                return err(40236, format!("The field name '{n}' cannot be an operator name"));
            }
            acc(n, &e)
        })
        .collect()
}

pub enum St {
    /// Whole numbers, doubles and decimals are summed apart.
    Num { i: i64, f: f64, err: f64, dec: Option<Dec>, kind: u8, n: u64 },
    One(Option<V<'static>>),
    List(Vec<V<'static>>),
    Set(Vec<V<'static>>, HashMap<u64, u32>),
    Dev(Vec<f64>),
    Doc(Vec<u8>),
    Top(Vec<(Vec<u8>, V<'static>)>, u64),
    Js(RefCell<js_use::State>),
}
impl AccDef {
    /// The accumulator that counts documents.
    pub fn count(name: &str) -> AccDef {
        AccDef { name: name.into(), op: "$sum", arg: Ex::Const(V::i32(1)), n: None, sort: vec![] }
    }
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.arg.bind(vars);
        if let Some(n) = &mut self.n {
            n.bind(vars);
        }
    }
    /// Adds the fields it reads; false when it may need whole documents.
    pub fn deps(&self, o: &mut Vec<String>) -> bool {
        o.extend(self.sort.iter().map(|s| s.0.s.clone()));
        self.arg.deps(o)
    }
    pub fn start(&self, id: &V) -> St {
        match self.op {
            "$sum" | "$avg" => St::Num { i: 0, f: 0.0, err: 0.0, dec: None, kind: I32, n: 0 },
            "$accumulator" => St::Js(RefCell::new(self.js().start(id))),
            "$min" | "$max" | "$first" | "$last" => St::One(None),
            "$addToSet" => St::Set(vec![], HashMap::new()),
            "$stdDevPop" | "$stdDevSamp" => St::Dev(vec![]),
            "$mergeObjects" => St::Doc(EMPTY.to_vec()),
            "$top" | "$bottom" | "$topN" | "$bottomN" => St::Top(vec![], 0),
            _ => St::List(vec![]),
        }
    }
    fn js(&self) -> &js_use::Call {
        let Ex::Js(f) = &self.arg else { unreachable!() };
        f
    }
    fn limit(&self) -> Res<usize> {
        let Some(n) = &self.n else { return Ok(1) };
        let v = n.run(EMPTY)?;
        match v.el().as_i64() {
            Some(n) if n > 0 => Ok(n as usize),
            _ => err(5787908, format!("'n' must be greater than 0, found {}", expr::json(&v.el()))),
        }
    }
    /// Takes in one document. Gives how much more memory that holds.
    pub fn add(&self, s: &mut St, c: &Ctx, doc: &[u8]) -> Res<isize> {
        if let St::One(Some(_)) = s
            && self.op == "$first"
        {
            return Ok(0);
        }
        let v = self.arg.eval(c)?;
        self.value(s, v, doc)
    }
    fn value(&self, s: &mut St, v: V, doc: &[u8]) -> Res<isize> {
        const EACH: isize = 64;
        let size = |v: &V| v.b.len() as isize + EACH;
        let mut grew = 0;
        match s {
            St::Num { i, f, err, dec, kind, n } => {
                let e = v.el();
                match e.t {
                    I32 | I64 => {
                        let x = e.as_i64().unwrap();
                        match i.checked_add(x) {
                            Some(r) => *i = r,
                            None => {
                                *f += *i as f64 + x as f64;
                                *i = 0;
                                *kind = DOUBLE;
                            }
                        }
                        if e.t == I64 && *kind == I32 {
                            *kind = I64;
                        }
                    }
                    DEC => *dec = Some(dec.unwrap_or(Dec::int(0)).add(e.as_dec())),
                    DOUBLE => {
                        // compensated, so that long sums keep their last digits
                        let x = e.as_f64();
                        let t = *f + x;
                        if t.is_finite() {
                            *err += if f.abs() >= x.abs() { (*f - t) + x } else { (x - t) + *f };
                        }
                        *f = t;
                        *kind = DOUBLE;
                    }
                    _ => return Ok(0),
                }
                *n += 1;
            }
            St::One(o) => {
                let better = match (self.op, &*o) {
                    ("$min" | "$max", _) if v.is_nullish() => false,
                    ("$min", Some(x)) => v.el().cmp(&x.el()) == Ordering::Less,
                    ("$max", Some(x)) => v.el().cmp(&x.el()) == Ordering::Greater,
                    ("$first", Some(_)) => false,
                    _ => true,
                };
                if better {
                    grew = size(&v) - o.as_ref().map_or(0, size);
                    *o = Some(v.owned());
                }
            }
            St::Set(l, h) => {
                if v.t != MISSING {
                    let k = v.el().hash();
                    let seen = match h.get(&k) {
                        // two values with one hash are next to impossible, but must not be taken for one
                        Some(&i) => l[i as usize].el().same(&v.el()) || l.iter().any(|x| x.el().same(&v.el())),
                        None => false,
                    };
                    if !seen {
                        h.insert(k, l.len() as u32);
                        grew = size(&v);
                        l.push(v.owned());
                    }
                }
            }
            St::Dev(l) => {
                if v.el().is_num() {
                    l.push(v.el().as_f64());
                    grew = 8;
                }
            }
            St::Doc(d) => match v.t {
                DOC => {
                    work::spend((d.len() + v.b.len()) / 64)?;
                    let new = expr::merge(d, &v.b);
                    work::room(new.len())?;
                    grew = new.len() as isize - d.len() as isize;
                    *d = new;
                }
                NULL | MISSING | UNDEF => {}
                _ => return err(40400, format!("$mergeObjects requires object inputs, but input {} is of type {}", expr::json(&v.el()), type_name(v.t))),
            },
            St::Top(l, seq) => {
                let mut k = vec![];
                sort_key(doc, &self.sort, &mut k)?;
                *seq += 1;
                k.extend_from_slice(&seq.to_be_bytes());
                let n = self.limit()?;
                let at = l.partition_point(|x| x.0 < k);
                work::spend(l.len() / 8)?;
                let held = |x: &(Vec<u8>, V)| x.0.len() as isize + size(&x.1);
                let v = if v.t == MISSING { V::null() } else { v.owned() };
                if self.op.starts_with("$top") {
                    if at < n {
                        l.insert(at, (k, v));
                        grew = held(&l[at]) - l.get(n).map_or(0, held);
                        l.truncate(n);
                    }
                } else if at > 0 || l.len() < n {
                    l.insert(at, (k, v));
                    grew = held(&l[at]);
                    if l.len() > n {
                        grew -= held(&l[0]);
                        l.remove(0);
                    }
                }
            }
            St::Js(s) => grew = self.js().add(s.get_mut(), v)?,
            St::List(l) => {
                let v = if v.t != MISSING {
                    v.owned()
                } else if self.op == "$push" {
                    return Ok(0);
                } else {
                    V::null()
                };
                grew = size(&v);
                match self.op {
                    "$push" => l.push(v),
                    "$firstN" => {
                        if l.len() < self.limit()? {
                            l.push(v);
                        } else {
                            grew = 0;
                        }
                    }
                    "$lastN" => {
                        if l.len() == self.limit()? {
                            work::spend(l.len() / 8)?;
                            grew -= size(&l[0]);
                            l.remove(0);
                        }
                        l.push(v);
                    }
                    _ => {
                        if v.is_nullish() {
                            return Ok(0);
                        }
                        work::spend(l.len() / 8)?;
                        let min = self.op == "$minN";
                        let at = l.partition_point(|x| (x.el().cmp(&v.el()) == Ordering::Greater) != min || x.el().same(&v.el()));
                        l.insert(at, v);
                        let n = self.limit()?;
                        grew -= l.get(n).map_or(0, size);
                        l.truncate(n);
                    }
                }
            }
        }
        Ok(grew)
    }
    pub fn finish(&self, s: &St) -> Res<V<'static>> {
        Ok(match s {
            St::Js(s) => self.js().finish(&mut s.borrow_mut())?,
            St::Num { i, f, err, dec, kind, n } => {
                let total = *f + *err + *i as f64;
                if let Some(d) = dec {
                    let mut d = d.add(Dec::int(*i));
                    if *kind == DOUBLE {
                        d = d.add(Dec::from_f64_full(*f)).add(Dec::from_f64_full(*err));
                    }
                    return Ok(V::dec(if self.op == "$avg" { d.div(Dec::int(*n as i64)) } else { d }));
                }
                match (self.op, *kind) {
                    ("$avg", _) if *n == 0 => V::null(),
                    ("$avg", _) => V::f64(total / *n as f64),
                    (_, DOUBLE) => V::f64(total),
                    (_, I64) => V::i64(*i),
                    _ => V::int(*i),
                }
            }
            St::One(v) => v.clone().filter(|v| v.t != MISSING).unwrap_or(V::null()),
            St::List(l) | St::Set(l, _) => V::array(l.iter().map(|v| V::of(v.el()))),
            St::Dev(l) => expr::std_dev(l, self.op == "$stdDevSamp").map_or(V::null(), V::f64),
            St::Doc(d) => V::new(DOC, d),
            St::Top(l, _) if self.n.is_some() => V::array(l.iter().map(|v| V::of(v.1.el()))),
            St::Top(l, _) => l.first().map_or(V::null(), |v| v.1.clone()),
        })
    }
}

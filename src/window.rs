//! $setWindowFields: functions over the rows around each row of a sorted partition.
use crate::acc::{AccDef, acc};
use crate::agg::{Env, Sink, made, place, set_path, want_doc};
use crate::bson::*;
use crate::err::*;
use crate::exec::sort_key;
use crate::expr::{self, Ctx, Ex, SortSpec};
use crate::query::{Path, key_str};
use crate::work::{self, Mem};

#[derive(Clone)]
pub struct Win {
    to: Path,
    pub acc: AccDef,
    /// Rows relative to the current one; None is unbounded.
    lo: Option<f64>,
    hi: Option<f64>,
    range: Option<i64>, // bounds are values of the sort field, in this unit
    shift: Option<(i64, Ex)>,
}

impl Win {
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.acc.bind(vars);
        if let Some((_, default)) = &mut self.shift {
            default.bind(vars);
        }
    }
}
pub fn window(e: &El, sort: &SortSpec) -> Res<Win> {
    let to = place(key_str(e.key)?)?;
    let d = want_doc("window function", e)?;
    let win = get(d, b"window");
    let Some(f) = iter(d).find(|x| x.key != b"window") else { return err(PARSE, format!("Expected a $-prefixed window function for {}", to.s)) };
    let k = key_str(f.key)?;
    let mut w = Win { to, acc: AccDef { name: String::new(), op: "$sum", arg: Ex::Const(V::null()), n: None, sort: vec![] }, lo: None, hi: None, range: None, shift: None };
    if let Some(op) = ["$rank", "$denseRank", "$documentNumber"].iter().find(|n| **n == k) {
        if sort.len() != 1 {
            return err(5371602, format!("{k} must be specified with a top level sortBy expression with exactly one element"));
        }
        w.acc.op = op;
        return Ok(w);
    }
    if k == "$shift" {
        let Some(o) = get(f.v, b"output") else { return err(PARSE, "$shift requires an 'output' expression.") };
        let def = get(f.v, b"default").map_or(Ok(Ex::Const(V::null())), |x| expr::parse(&x))?;
        w.acc.arg = expr::parse(&o)?;
        w.shift = Some((opt_int(f.v, "by", 0), def));
        return Ok(w);
    }
    if k == "$accumulator" {
        return err(PARSE, "Unrecognized window function, $accumulator");
    }
    let mut one = Vec::new();
    let a = one.begin();
    one.el(&f);
    one.end(a);
    w.acc = acc("w", &El { t: DOC, key: b"", v: &one })?;
    if let Some(x) = win {
        let docs = get(x.v, b"documents");
        let Some(b) = docs.or(get(x.v, b"range")).filter(|b| b.t == ARRAY && iter(b.v).count() == 2) else { return err(PARSE, "Window bounds must be a 2-element array") };
        let mut b = iter(b.v).map(|b| match b.as_str() {
            Some("unbounded") => Ok(None),
            Some("current") => Ok(Some(0.0)),
            _ if b.is_num() => Ok(Some(b.as_f64())),
            _ => err(PARSE, "Window bounds must be 'unbounded', 'current' or a number"),
        });
        w.lo = b.next().unwrap()?;
        w.hi = b.next().unwrap()?;
        if docs.is_none() {
            if sort.len() != 1 {
                return err(5339902, "Range-based bounds require sortBy a single field");
            }
            w.range = Some(match opt_str(x.v, "unit") {
                None => 1,
                Some("millisecond") => 1,
                Some("second") => 1000,
                Some("minute") => 60_000,
                Some("hour") => 3_600_000,
                Some("day") => 86_400_000,
                Some("week") => 604_800_000,
                Some(u) => return bad(format!("window unit '{u}' is not supported")),
            });
        }
    }
    Ok(w)
}

pub fn windows(docs: Vec<Vec<u8>>, by: &Ex, sort: &SortSpec, out: &[Win], sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
    let mut mem = Mem::default();
    let mut rows: Vec<(Vec<u8>, Vec<u8>, usize)> = vec![];
    for (i, d) in docs.iter().enumerate() {
        let (mut p, mut k) = (vec![], vec![]);
        let v = by.eval(&Ctx::new(d))?;
        encode(&if v.t == MISSING { El { t: NULL, key: b"", v: b"" } } else { v.el() }, &mut p);
        sort_key(d, sort, &mut k)?;
        work::spend(d.len() / 64 + 1)?;
        mem.grow((p.len() + k.len() + 80) as isize)?;
        rows.push((p, k, i));
    }
    rows.sort();
    let mut from = 0;
    while from < rows.len() {
        let len = rows[from..].iter().take_while(|r| r.0 == rows[from].0).count();
        let part = &rows[from..from + len];
        from += len;
        let doc = |i: usize| &docs[part[i].2][..];
        let mut cols: Vec<Vec<V>> = vec![];
        let mut kept = Mem::default();
        for w in out {
            let mut col = vec![];
            let at: Vec<f64> = match w.range {
                Some(unit) => (0..len).map(|i| get_path(doc(i), sort[0].0.s.as_bytes()).map_or(f64::NAN, |e| if e.t == DATE { e.millis() as f64 } else { e.as_f64() } / unit as f64)).collect(),
                None => vec![],
            };
            let (mut a, mut b, mut st) = (0, 0, w.acc.start(&V::null()));
            let (mut rank, mut dense) = (0, 0);
            for i in 0..len {
                work::spend(1)?;
                if i == 0 || part[i].1 != part[i - 1].1 {
                    rank = i as i64 + 1;
                    dense += 1;
                }
                match w.acc.op {
                    "$documentNumber" => col.push(V::int(i as i64 + 1)),
                    "$rank" => col.push(V::int(rank)),
                    "$denseRank" => col.push(V::int(dense)),
                    _ => {}
                }
                if w.acc.op.ends_with("ank") || w.acc.op == "$documentNumber" {
                    continue;
                }
                if let Some((by, default)) = &w.shift {
                    let j = (i as i64).saturating_add(*by);
                    let v = if (0..len as i64).contains(&j) { w.acc.arg.run(doc(j as usize))? } else { default.run(EMPTY)? };
                    kept.grow(v.b.len() as isize + 32)?;
                    col.push(if v.t == MISSING { V::null() } else { v });
                    continue;
                }
                // rows [lo, hi) of the window
                let (lo, hi) = if w.range.is_some() {
                    let down = if sort[0].1 { -1.0 } else { 1.0 };
                    let x = at[i] * down;
                    (w.lo.map_or(0, |l| at.partition_point(|y| y * down < x + l)), w.hi.map_or(len, |h| at.partition_point(|y| y * down <= x + h)))
                } else {
                    let lim = |x: f64| (i as f64 + x).clamp(0.0, len as f64) as usize;
                    (w.lo.map_or(0, lim), w.hi.map_or(len, |h| lim(h + 1.0)))
                };
                if lo != a || hi < b {
                    (a, b, st) = (lo, lo, w.acc.start(&V::null()));
                }
                while b < hi {
                    let d = doc(b);
                    w.acc.add(&mut st, &Ctx::new(d), d)?;
                    work::spend(1)?;
                    b += 1;
                }
                let v = w.acc.finish(&st)?;
                work::spend(v.b.len() / 16)?;
                work::room(v.b.len())?;
                kept.grow(v.b.len() as isize + 32)?;
                col.push(v);
            }
            cols.push(col);
        }
        for i in 0..len {
            let mut d = doc(i).to_vec();
            for (w, c) in out.iter().zip(&cols) {
                let mut o = vec![];
                set_path(&d, &w.to.segs, Some(&c[i].el()), &mut o);
                d = o;
            }
            made(&d)?;
            if !sink(&d, env)? {
                return Ok(());
            }
        }
    }
    Ok(())
}

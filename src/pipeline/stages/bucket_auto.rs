//! $bucketAuto: as many groups of about the same size as asked for, by the order of a value.
use crate::types::{bson::{*, key_str}, round::Rounder, show};
use crate::language::{acc::AccDef, acc_parse::{fixed, plain_accs}, args::computed, expr::{self, Ctx, Ex}, meta, rewrite::made};
use crate::pipeline::{env::Env, spool::Spool, stage::{Sink, Step}};
use crate::storage::runs::{Row, group_share};
use crate::base::{err::*, work::{self, Mem}};

#[derive(Clone)]
pub struct BucketAuto {
    by: Ex,
    buckets: usize,
    out: Vec<AccDef>,
    round: Option<Rounder>,
    /// The fields the output reads; None for whole documents.
    reads: Option<Vec<String>>,
    /// By their values. Each is two documents that follow one another: its value under "" and what the output needs of it.
    held: Spool,
    /// The output asks for what `$meta` knows, which is held after each document.
    asks: bool,
}
fn value<'a>(r: &Row<'a>) -> El<'a> {
    iter(r.doc()).next().unwrap_or(El::MISSING)
}
impl BucketAuto {
    pub fn parse(e: &El) -> Res<BucketAuto> {
        if e.t != DOC {
            return err(40240, format!("The argument to $bucketAuto must be an object, but found type: {}", type_name(e.t)));
        }
        let plain = |x: &El| show::json(&El { key: b"", ..*x });
        let (mut by, mut buckets, mut round) = (None, None, None);
        let mut out = vec![AccDef::count("count")];
        for x in iter(e.v) {
            match key_str(x.key)? {
                "groupBy" if !computed(&x) || x.as_str() == Some("$") => return err(40239, format!("The $bucketAuto 'groupBy' field must be defined as a $-prefixed path or an expression object, but found: {}", plain(&x))),
                "groupBy" => by = Some(expr::parse(&x)?),
                "buckets" if !x.is_num() => return err(40241, format!("The $bucketAuto 'buckets' field must be a numeric value, but found type: {}", type_name(x.t))),
                "buckets" => match x.as_i64().and_then(|n| i32::try_from(n).ok()) {
                    None => return err(40242, format!("The $bucketAuto 'buckets' field must be representable as a 32-bit integer, but found {}", show::general(x.as_f64(), 6))),
                    Some(n) if n <= 0 => return err(40243, format!("The $bucketAuto 'buckets' field must be greater than 0, but found: {n}")),
                    Some(n) => buckets = Some(n as usize),
                },
                "output" if x.t != DOC => return err(40244, format!("The $bucketAuto 'output' field must be an object, but found type: {}", type_name(x.t))),
                "output" if is_empty(x.v) => {}
                "output" => out = plain_accs(x.v)?,
                "granularity" => match x.as_str() {
                    Some(s) => round = Some(Rounder::named(s)?),
                    None => return err(40261, format!("The $bucketAuto 'granularity' field must be a string, but found type: {}", type_name(x.t))),
                },
                k => return err(40245, format!("Unrecognized option to $bucketAuto: {k}")),
            }
        }
        let (Some(by), Some(buckets)) = (by, buckets) else { return err(40246, "$bucketAuto requires 'groupBy' and 'buckets' to be specified") };
        // what is asked of a group as a whole can't depend on it: its limits are known last
        if out.iter().filter_map(|a| a.n.as_ref()).any(|n| !fixed(n)) {
            return err(4544714, "Can't refer to the group key in $bucketAuto");
        }
        let mut reads = vec![];
        let part = out.iter().all(|a| a.deps(&mut reads));
        Ok(BucketAuto { by, buckets, out, round, reads: part.then_some(reads), held: Spool::new(group_share()), asks: e.v.windows(5).any(|w| w == b"$meta") })
    }
    /// The next bucket from row `at`, and where the one after it starts.
    fn bucket(&self, rows: &[Row], at: usize, last: bool, before: Option<&V<'static>>, o: &mut Vec<u8>) -> Res<(usize, V<'static>)> {
        let size = ((rows.len() as f64 / self.buckets as f64).round() as usize).max(1);
        let mut end = if last { rows.len() } else { (at + size).min(rows.len()) };
        let first = value(&rows[at]);
        let mut max = V::of(value(&rows[end - 1])).owned();
        let min = match (&self.round, before) {
            (Some(_), Some(b)) => b.clone(),
            (Some(r), None) => r.down(&first)?,
            _ => V::of(first).owned(),
        };
        let key = |i: usize| rows.get(i).map(value);
        if let Some(r) = &self.round {
            max = r.up(&max.el())?;
            let zero = max.el().as_f64() == 0.0;
            while key(end).map(|k| k.cmp(&max.el())).is_some_and(|c| c.is_lt() || zero && c.is_eq()) {
                end += 1;
            }
            // only zeros so far: the bucket reaches up to the next one
            if let Some(k) = key(end).filter(|_| zero) {
                max = r.down(&k)?;
            }
        } else {
            while key(end).is_some_and(|k| k.cmp(&max.el()).is_eq()) {
                end += 1;
            }
            max = V::of(value(&rows[end.min(rows.len() - 1)])).owned();
        }
        o.clear();
        let d = o.begin();
        let id = o.begin_el(DOC, b"_id");
        o.raw(min.t, b"min", &min.b);
        o.raw(max.t, b"max", &max.b);
        o.end(id);
        // the documents of a bucket count in the order they came in
        let mut inside = rows[at..end].to_vec();
        inside.sort_unstable_by_key(|r| r.n);
        for a in &self.out {
            let mut s = a.start(&V::null());
            for r in &inside {
                work::spend(1)?;
                let (_, rest) = first_of(r.doc());
                let (doc, what) = first_of(rest);
                if self.asks {
                    meta::with(if is_empty(what) { vec![] } else { what.to_vec() }, || a.add(&mut s, &Ctx::new(doc), doc))?;
                } else {
                    a.add(&mut s, &Ctx::new(doc), doc)?;
                }
            }
            let v = a.finish(&mut s)?;
            o.raw(v.t, a.name.as_bytes(), &v.b);
        }
        o.end(d);
        made(o)?;
        Ok((end, max))
    }
}
/// The first of documents that follow one another, and the rest.
fn first_of(all: &[u8]) -> (&[u8], &[u8]) {
    all.split_at(rd32(all) as usize)
}
impl Step for BucketAuto {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.by.bind(vars);
        self.out.iter_mut().for_each(|a| a.bind(vars));
    }
    fn deps(&self, out: &mut Vec<String>) -> bool {
        out.extend(self.reads.iter().flatten().cloned());
        self.reads.is_some() && self.by.deps(out)
    }
    fn spills(&self) -> bool {
        true
    }
    fn full(&self, mem: &mut Mem) -> bool {
        self.held.full(mem)
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let v = self.by.eval(&Ctx::new(doc))?;
        if self.round.is_some() {
            Rounder::check(&v.el())?;
        }
        let v = if v.t == MISSING { V::null() } else { v };
        let (mut key, mut first) = (vec![], vec![]);
        encode(&v.el(), &mut key);
        let d = first.begin();
        first.raw(v.t, b"", &v.b);
        first.end(d);
        let (reads, asks) = (&self.reads, self.asks);
        let rest = |o: &mut Vec<u8>| {
            match reads {
                None => o.extend_from_slice(doc),
                Some(names) => {
                    let wanted = |k: &[u8]| names.iter().any(|n| n.split('.').next().is_some_and(|n| n.as_bytes() == k));
                    let d = o.begin();
                    iter(doc).filter(|e| wanted(e.key)).for_each(|e| o.el(&e));
                    o.end(d);
                }
            }
            if asks {
                meta::keep_apart(o);
            }
        };
        self.held.add(&key, &first, rest, mem)?;
        self.held.relieve(mem, env)?;
        Ok(true)
    }
    fn end(&mut self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let held = std::mem::replace(&mut self.held, Spool::new(group_share()));
        // where one bucket ends depends on how many documents there are, so all of them are one part
        held.parts(true, |_| 0, mem, env, &mut |rows, env| {
            let (mut at, mut n, mut before, mut o) = (0, 1, None, vec![]);
            while at < rows.len() {
                let (next, max) = self.bucket(rows, at, n == self.buckets, before.as_ref(), &mut o)?;
                (at, n, before) = (next, n + 1, Some(max));
                if !sink(&o, env)? {
                    return Ok(false);
                }
            }
            Ok(true)
        })
    }
}

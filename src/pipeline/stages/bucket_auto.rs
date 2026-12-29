//! $bucketAuto: as many groups of about the same size as asked for, by the order of a value.
use crate::types::show;
use crate::language::acc::AccDef;
use crate::language::acc_parse::{fixed, plain_accs};
use crate::pipeline::{docs::made, env::Env, stage::{Sink, Step}};
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::meta;
use crate::language::expr::{self, Ctx, Ex};
use crate::base::heap;
use crate::types::bson::key_str;
use crate::types::round::Rounder;
use crate::language::args::computed;
use crate::base::work::{self, Mem};

#[derive(Clone)]
pub struct BucketAuto {
    by: Ex,
    buckets: usize,
    out: Vec<AccDef>,
    round: Option<Rounder>,
    /// The fields the output reads; None for whole documents.
    reads: Option<Vec<String>>,
    /// For each document two that follow one another: its value under "" and what the output needs of it.
    held: Vec<u8>,
    /// The output asks for what `$meta` knows, which is held after each document.
    asks: bool,
    rows: Vec<usize>,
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
        Ok(BucketAuto { by, buckets, out, round, reads: part.then_some(reads), held: vec![], asks: e.v.windows(5).any(|w| w == b"$meta"), rows: vec![] })
    }
    fn key(&self, row: usize) -> El<'_> {
        iter(doc_at(&self.held, row)).next().unwrap_or(El::MISSING)
    }
    fn doc(&self, row: usize) -> &[u8] {
        doc_at(&self.held, row + rd32(&self.held[row..]) as usize)
    }
    /// The next bucket from row `at`, and where the one after it starts.
    fn bucket(&self, at: usize, last: bool, before: Option<&V<'static>>, o: &mut Vec<u8>) -> Res<(usize, V<'static>)> {
        let size = ((self.rows.len() as f64 / self.buckets as f64).round() as usize).max(1);
        let mut end = if last { self.rows.len() } else { (at + size).min(self.rows.len()) };
        let first = self.key(self.rows[at]);
        let mut max = V::of(self.key(self.rows[end - 1])).owned();
        let min = match (&self.round, before) {
            (Some(_), Some(b)) => b.clone(),
            (Some(r), None) => r.down(&first)?,
            _ => V::of(first).owned(),
        };
        let key = |i: usize| self.rows.get(i).map(|r| self.key(*r));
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
            max = V::of(self.key(self.rows[end.min(self.rows.len() - 1)])).owned();
        }
        o.clear();
        let d = o.begin();
        let id = o.begin_el(DOC, b"_id");
        o.raw(min.t, b"min", &min.b);
        o.raw(max.t, b"max", &max.b);
        o.end(id);
        // the documents of a bucket count in the order they came in
        let mut inside = self.rows[at..end].to_vec();
        inside.sort_unstable();
        for a in &self.out {
            let mut s = a.start(&V::null());
            for r in &inside {
                work::spend(1)?;
                let doc = self.doc(*r);
                if self.asks {
                    let what = doc_at(&self.held, r + rd32(&self.held[*r..]) as usize + doc.len());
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
fn doc_at(held: &[u8], at: usize) -> &[u8] {
    &held[at..at + rd32(&held[at..]) as usize]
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
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, _: &mut Option<Env>) -> Res<bool> {
        let v = self.by.eval(&Ctx::new(doc))?;
        if self.round.is_some() {
            Rounder::check(&v.el())?;
        }
        let had = self.held.len();
        self.rows.push(had);
        let d = self.held.begin();
        self.held.raw(if v.t == MISSING { NULL } else { v.t }, b"", &v.b);
        self.held.end(d);
        match &self.reads {
            None => self.held.extend_from_slice(doc),
            Some(names) => {
                let wanted = |k: &[u8]| names.iter().any(|n| n.split('.').next().is_some_and(|n| n.as_bytes() == k));
                let d = self.held.begin();
                iter(doc).filter(|e| wanted(e.key)).for_each(|e| self.held.el(&e));
                self.held.end(d);
            }
        }
        if self.asks {
            meta::keep_apart(&mut self.held);
        }
        mem.grow((self.held.len() - had + 8) as isize)?;
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let mut rows = std::mem::take(&mut self.rows);
        heap::sort(&mut rows, &|a: &usize, b: &usize| {
            work::more(1);
            self.key(*a).cmp(&self.key(*b)).is_lt()
        });
        work::check()?;
        self.rows = rows;
        let (mut at, mut n, mut before, mut o) = (0, 1, None, vec![]);
        while at < self.rows.len() {
            let (next, max) = self.bucket(at, n == self.buckets, before.as_ref(), &mut o)?;
            (at, n, before) = (next, n + 1, Some(max));
            if !sink(&o, env)? {
                break;
            }
        }
        Ok(())
    }
}

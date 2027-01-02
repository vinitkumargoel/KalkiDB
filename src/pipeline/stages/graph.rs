//! $graphLookup: follows links from document to document and collects all it reaches.
use crate::types::{bson::*, show};
use crate::pipeline::{agg::Agg, docs::self, elsewhere, env::{Deep, Env}, memo::Memo, parse::{At, named}, stage::{Need, Sink, Stage, Step}};
use crate::base::{err::*, work::{self, Mem}};
use crate::engine::{exec::{Cursor, Query, find_any}, join::State, plan::Access};
use crate::language::{args::path, expr::{self, Ex}, query::{self, M, Path}, rewrite::made, sort_key::values};
use crate::storage::{mvcc::Seen, store::Coll};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

const NAME: &str = "$graphLookup";

pub struct Graph {
    from: String,
    start: Ex,
    /// The field that holds the links, and the one they lead to.
    out: Path,
    to: Path,
    into: Path,
    depth: Option<Path>,
    max: i64,
    only: M,
    /// With what the collection was like when the table was begun.
    table: Option<(State, Table)>,
    /// A batch has ended, so the collection may have changed since the table was made.
    stale: AtomicBool,
    /// At a router: what the shards have answered since the batch began, by the links they were asked about.
    memo: Mutex<Memo>,
}
/// Where each value of the field links lead to is found, for when no index knows it: half of the value's hash, then the
/// record, in order. Eight bytes for each, whatever the values are.
struct Table(Vec<u64>, #[allow(dead_code)] Mem);

/// What one document has reached so far.
#[derive(Default)]
struct Walk {
    found: Vec<u8>,
    n: usize,
    mem: Mem,
    /// Records reached, and values that were looked for.
    seen: HashSet<u32>,
    asked: HashSet<Vec<u8>>,
    /// At a router and for a view: a number for each _id, in place of the record's.
    ids: HashMap<Vec<u8>, u32>,
    next: Vec<V<'static>>,
    /// Each _id that the depth was written to or into.
    made: HashSet<Vec<u8>>,
}

impl Graph {
    pub fn parse(e: &El, at: &At) -> Res<Graph> {
        if e.t != DOC {
            return err(PARSE, format!("the {NAME} stage specification must be an object, but found {}", type_name(e.t)));
        }
        let mut from = None;
        let (mut start, mut out, mut to, mut into, mut depth) = (None, None, None, None, None);
        let (mut max, mut only) = (i64::MAX, M::True);
        for x in iter(e.v) {
            match key_str(x.key)? {
                "from" => from = Some(x),
                "startWith" => start = Some(expr::parse(&x)?),
                "maxDepth" => max = levels(&x)?,
                "restrictSearchWithMatch" => only = restrict(&x)?,
                k @ ("connectFromField" | "connectToField" | "as" | "depthField") => {
                    let Some(s) = x.as_str() else { return err(12109311, format!("{NAME} '{k}' field must be a string, but found {}", type_name(x.t))) };
                    let p = Some(path(s)?);
                    match k {
                        "connectFromField" => out = p,
                        "connectToField" => to = p,
                        "as" => into = p,
                        _ => depth = p,
                    }
                }
                k => return err(12109312, format!("unknown argument to {NAME}: BSON field '{NAME}.{k}' is an unknown field.")),
            }
        }
        let Some(from) = from else {
            return err(PARSE, format!("missing 'from' option to {NAME} stage specification: {}", show::json(e)));
        };
        let Some(s) = from.as_str() else { return err(PARSE, format!("{NAME} 'from' field must be a string, but found {}", type_name(from.t))) };
        let from = named(NAME, s, at)?.to_string();
        let lacks = [("as", into.is_none()), ("startWith", start.is_none()), ("connectFromField", out.is_none()), ("connectToField", to.is_none())];
        let lacks: Vec<String> = lacks.iter().filter(|l| l.1).map(|l| format!("'{}'", l.0)).collect();
        let (Some(start), Some(out), Some(to), Some(into)) = (start, out, to, into) else {
            return err(12109300, format!("{NAME} is missing required field(s): {}", lacks.join(", ")));
        };
        Ok(Graph { from, start, out, to, into, depth, max, only, table: None, stale: Default::default(), memo: Default::default() })
    }
    /// Takes a document that a link leads to.
    fn reach(&self, w: &mut Walk, rid: u32, doc: &[u8], level: i64) -> Res<()> {
        if !w.seen.insert(rid) {
            return Ok(());
        }
        let k = idx(w.n);
        let mut from = 0;
        w.n += 1;
        match &self.depth {
            None => w.found.raw(DOC, &k, doc),
            Some(p) => {
                w.found.raw(DOC, &k, &[]);
                from = w.found.len();
                set_path(doc, &p.segs, Some(&V::i64(level).el()), &mut w.found);
                // it tells the documents apart by what is their _id then
                if &*p.segs[0] == b"_id" && !w.made.insert(key_of(&w.found[from..])) {
                    return err(2398003, "duplicate keys are not supported in SpillableDocumentMapImpl");
                }
            }
        }
        work::spend(doc.len() / 64 + 4)?;
        work::large(w.found.len())?;
        if level < self.max {
            // (the depth may stand where the links were)
            let mut links = vec![];
            let doc = if self.depth.is_some() { &w.found[from..] } else { doc };
            values(&El { t: DOC, key: b"", v: doc }, &self.out.segs, &mut |x| links.push(V::new(x.t, x.v)));
            links.iter().for_each(|x| w.look_for(&x.el()));
        }
        w.mem.set(w.found.len() + w.seen.len() * 8 + w.asked.len() * 48)
    }
    /// Gives every value the field links lead to holds: arrays whole and by item, as a filter does. A field that is
    /// not there holds null only when it is there in another item of the same array.
    fn held(&self, doc: &[u8], f: &mut dyn FnMut(&El)) {
        let (mut there, mut gap) = (false, false);
        self.to.reach(doc, &mut |x, items| {
            if x.t == MISSING {
                gap = true;
                return;
            }
            there = true;
            if x.t != UNDEF {
                f(x);
            }
            if x.t == ARRAY && items {
                iter(x.v).for_each(|x| f(&x));
            }
        });
        if there && gap {
            f(&El { t: NULL, key: b"", v: &[] });
        }
    }
    fn holds(&self, doc: &[u8], v: &El) -> bool {
        let mut hit = false;
        self.held(doc, &mut |x| hit |= x.same(v));
        hit
    }
    /// Goes one level on through an index. False when there is none, and nothing was done.
    fn indexed(&self, c: &Arc<Coll>, links: &[V<'static>], w: &mut Walk, level: i64, env: &mut Env) -> Res<bool> {
        // an expression also leads to the texts it matches
        let some = !links.iter().any(|v| v.t == REGEX);
        let filter = self.leads(links)?;
        let mut cu = Cursor::open(env.db, c.clone(), Query { filter, ..Default::default() }, env.run)?;
        if some && matches!(cu.plan.access, Access::Scan { .. }) {
            return Ok(false);
        }
        if self.only.is_long(c.look()?.largest) {
            cu.used_slowly();
        }
        // the query finds documents without the field for null
        let null = links.iter().any(|v| v.t == NULL);
        cu.each(env.db, env.run, &mut |rid, doc| {
            if self.only.check(doc)? && (!null || links.iter().any(|v| self.holds(doc, &v.el()))) {
                self.reach(w, rid, doc, level)?;
            }
            Ok(true)
        })?;
        Ok(true)
    }
    fn build(&self, c: &Arc<Coll>, env: &mut Env) -> Res<Table> {
        let mut t = Table(vec![], Mem::default());
        let q = Query { filter: self.only.clone(), ..Default::default() };
        Cursor::open(env.db, c.clone(), q, env.run)?.each(env.db, env.run, &mut |rid, doc| {
            self.held(doc, &mut |x| t.0.push(x.hash() & !0xffff_ffff | rid as u64));
            t.1.set(t.0.capacity() * 8)?;
            Ok(true)
        })?;
        t.0.sort_unstable();
        t.0.dedup();
        Ok(t)
    }
    /// Goes one level on through the table. Documents may have changed since it was made, so each is looked at again.
    fn hashed(&self, c: &Coll, links: &[V<'static>], w: &mut Walk, level: i64, env: &mut Env) -> Res<()> {
        let Some((_, Table(t, _))) = &self.table else { return Ok(()) };
        // the records are read as the transaction or snapshot has them, which is how the table was made
        let view = env.run.view.clone();
        let over = view.as_ref().and_then(|v| v.txn.as_ref()?.over(c.id));
        // (nobody who writes there waits for what takes long)
        let slow = self.only.is_long(c.look()?.largest);
        for v in links {
            let mut later = vec![];
            let v = v.el();
            let h = v.hash() >> 32;
            let d = c.look()?;
            let from = t.partition_point(|x| x >> 32 < h);
            for rid in t[from..].iter().take_while(|x| *x >> 32 == h).map(|x| *x as u32) {
                work::spend(2)?;
                if !w.seen.contains(&rid)
                    && let Some(doc) = match &view {
                        None => d.doc(&env.db.log, rid),
                        Some(v) => Seen { d: &d, log: &env.db.log, ts: v.snap.ts, over: over.as_deref() }.doc(rid),
                    }
                    && self.holds(doc, &v)
                    && (slow || self.only.check(doc)?)
                {
                    if slow {
                        later.push((rid, doc.to_vec()));
                        continue;
                    }
                    env.run.count.docs += 1;
                    self.reach(w, rid, doc, level)?;
                }
            }
            drop(d);
            for (rid, doc) in later {
                if !w.seen.contains(&rid) && self.only.check(&doc)? {
                    env.run.count.docs += 1;
                    self.reach(w, rid, &doc, level)?;
                }
            }
            env.run.tick(1)?;
        }
        Ok(())
    }
    fn start(&self, doc: &[u8], w: &mut Walk) -> Res<()> {
        let v = self.start.run(doc)?;
        let v = v.el();
        if v.t == ARRAY { iter(v.v).for_each(|x| w.look_for(&x)) } else { w.look_for(&v) }
        Ok(())
    }
    /// The filter for the documents some links lead to. It also finds those without the field, for null.
    fn leads(&self, links: &[V<'static>]) -> Res<M> {
        let exprs = links.iter().filter(|v| v.t == REGEX).map(|v| Ok(query::regex_of(&v.el())?.0)).collect::<Res<Vec<_>>>()?;
        Ok(M::Path(self.to.clone(), query::among(links.to_vec(), exprs)))
    }
    /// Asks a view for each level.
    fn through(&self, doc: &[u8], w: &mut Walk, env: &mut Env) -> Res<()> {
        self.start(doc, w)?;
        let ns = format!("{}.{}", env.dbname, self.from);
        let mut level = 0;
        let _deep = Deep::enter()?;
        while !w.next.is_empty() {
            let links = std::mem::take(&mut w.next);
            let null = links.iter().any(|v| v.t == NULL);
            let stages = vec![Stage::Match(self.leads(&links)?), Stage::Match(self.only.clone())];
            let mut found = Agg::open(env, Some(&self.from), stages, None, &mut |_, _| Ok(vec![]))?;
            found.run(env, &mut |d, _| {
                if !null || links.iter().any(|v| self.holds(d, &v.el())) {
                    if get(d, b"_id").is_none() {
                        return err(40271, format!("Documents in the '{ns}' namespace must contain an _id for de-duplication in {NAME}"));
                    }
                    let id = w.number(d);
                    self.reach(w, id, d, level)?;
                }
                Ok(true)
            })?;
            level += 1;
        }
        Ok(())
    }
    /// Has the shards look for each level.
    fn from_afar(&self, doc: &[u8], w: &mut Walk, env: &mut Env) -> Res<()> {
        self.start(doc, w)?;
        let mut level = 0;
        while !w.next.is_empty() {
            let links = std::mem::take(&mut w.next);
            let null = links.iter().any(|v| v.t == NULL);
            let found = self.linked(&links, env)?;
            for d in docs::docs(&found) {
                if self.only.check(d)? && (!null || links.iter().any(|v| self.holds(d, &v.el()))) {
                    let id = w.number(d);
                    self.reach(w, id, d, level)?;
                }
            }
            level += 1;
        }
        Ok(())
    }
    /// The documents that the shards find for some links.
    fn linked(&self, links: &[V<'static>], env: &mut Env) -> Res<Vec<u8>> {
        let k = crate::types::bson::doc(|o| links.iter().for_each(|x| o.raw(x.t, b"", &x.b)));
        if !work::varied()
            && let Some(d) = self.memo.lock().unwrap().get(&k)?
        {
            return Ok(d);
        }
        let found = elsewhere::linked(env, &self.from, &self.to.s, links)?;
        // (only the answer tells whether a view may give another one next time)
        if !work::varied() {
            self.memo.lock().unwrap().keep(k, &found);
        }
        Ok(found)
    }
    /// The array of all that a document leads to.
    fn walk(&mut self, doc: &[u8], env: &mut Env) -> Res<Vec<u8>> {
        let mut w = Walk::default();
        let whole = w.found.begin();
        if env.reader().is_some() {
            self.from_afar(doc, &mut w, env)?;
        } else if let Some(c) = find_any(env.db, env.run, &format!("{}.{}", env.dbname, self.from))? {
            if c.is_view() {
                self.through(doc, &mut w, env)?;
                w.found.end(whole);
                return Ok(w.found);
            }
            // as $lookup does: a table made before others wrote does not know what they added
            if self.stale.swap(false, Relaxed)
                && let Some((was, _)) = &self.table
                && !was.is(&State::of(&c, env.run)?)
            {
                self.table = None;
            }
            self.start(doc, &mut w)?;
            let mut level = 0;
            while !w.next.is_empty() {
                let links = std::mem::take(&mut w.next);
                let exprs = links.iter().any(|v| v.t == REGEX);
                if (self.table.is_none() || exprs) && !self.indexed(&c, &links, &mut w, level, env)? {
                    let of = State::of(&c, env.run)?;
                    self.table = Some((of, self.build(&c, env)?));
                }
                self.hashed(&c, &links, &mut w, level, env)?;
                level += 1;
            }
        }
        w.found.end(whole);
        Ok(w.found)
    }
}
impl Walk {
    /// What stands for a document that has no record here.
    fn number(&mut self, d: &[u8]) -> u32 {
        let next = self.ids.len() as u32;
        *self.ids.entry(key_of(d)).or_insert(next)
    }
    /// Notes a link to follow, unless that was done before.
    fn look_for(&mut self, x: &El) {
        if matches!(x.t, MISSING | UNDEF) {
            return;
        }
        let mut k = vec![];
        encode(x, &mut k);
        if self.asked.insert(k) {
            self.next.push(V::new(x.t, x.v));
        }
    }
}
/// The _id of a document in a form to compare.
fn key_of(d: &[u8]) -> Vec<u8> {
    let mut k = vec![];
    encode(&get(d, b"_id").unwrap_or(El::MISSING), &mut k);
    k
}
fn levels(x: &El) -> Res<i64> {
    if !x.is_num() {
        return err(12109307, format!("{NAME} 'maxDepth' must be numeric, but found type: {}", type_name(x.t)));
    }
    let shown = show::json(x);
    match query::whole(x) {
        Ok(n) if n < 0 => err(12109308, format!("{NAME} 'maxDepth' must be nonnegative, but found: {shown}")),
        Ok(n) => Ok(n),
        Err(_) => err(12109309, format!("{NAME} 'maxDepth' must be an integer representable as a long long, but found: {shown}")),
    }
}
fn restrict(x: &El) -> Res<M> {
    if x.t != DOC {
        return err(12109310, format!("{NAME} 'restrictSearchWithMatch' must be an object, but found {}", type_name(x.t)));
    }
    query::parse(x.v).map_err(|e| e.inside(&format!("Failed to parse 'restrictSearchWithMatch' option to {NAME}")))
}
impl Step for Graph {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(Graph {
            from: self.from.clone(),
            start: self.start.clone(),
            out: self.out.clone(),
            to: self.to.clone(),
            into: self.into.clone(),
            depth: self.depth.clone(),
            max: self.max,
            only: self.only.clone(),
            table: None,
            stale: Default::default(),
            memo: Default::default(),
        })
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.start.bind(vars);
        self.only.bind(vars);
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let Some(e) = env else { return Ok(true) };
        crate::base::work::chance(); // nobody notes which collections it reads
        let found = self.walk(doc, e)?;
        let mut o = Vec::with_capacity(doc.len() + found.len() + 32);
        set_path(doc, &self.into.segs, Some(&El { t: ARRAY, key: b"", v: &found }), &mut o);
        drop(found);
        made(&o)?;
        sink(&o, env)
    }
    fn rest(&self) {
        self.stale.store(true, Relaxed);
        *self.memo.lock().unwrap() = Memo::default();
    }
    fn aside(&self) -> bool {
        true
    }
    fn needs(&self, at: &At, out: &mut Vec<Need>) {
        out.push((at.db.into(), self.from.clone(), "find"));
    }
    fn writes(&self) -> Option<&str> {
        Some(&self.into.s)
    }
}

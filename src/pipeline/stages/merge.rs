//! $merge: puts the documents into a collection, each joined with the one there that has the same values in some fields.
use crate::pipeline::{docs::{self, fits}, elsewhere::{self, Elsewhere}, env::Env, parse::{At, named}, stage::{Need, Sink, Step}, stages::out::check_target, update};
use crate::types::{bson::*, collation::{self, Rule}};
use crate::storage::{admit::{How, fit, ready}, index::Index, log::Log, oplog, options::Options, store::{Coll, Data, valid_db}};
use crate::base::{err::*, work::{self, Mem}};
use crate::language::{args::{choice, fields, path, variables}, expr::{self, Ex}, query::{M, Path}, rewrite::Rewrite, update::{Changed, Update}};
use std::{collections::HashMap, sync::Arc};


const NAME: &str = "$merge";
/// Most bytes and documents read before they are written, and documents written each time the collection is locked.
/// An error while reading leaves nothing of its batch behind, so these are MongoDB's.
const BATCH: usize = 16 << 20;
const COUNT: usize = 100_000;
const MANY: usize = 64;

#[derive(Clone)]
enum Matched {
    Replace,
    Merge,
    Keep,
    Fail,
    /// The pipeline as it was written: MongoDB finds most mistakes in it only when the first document comes.
    Pipe(Vec<u8>),
}
#[derive(Clone, Copy, PartialEq)]
enum Missed {
    Insert,
    Discard,
    Fail,
}
#[derive(Clone)]
struct Rules {
    db: String,
    coll: String,
    on: Vec<Path>,
    matched: Matched,
    missed: Missed,
    lets: Vec<(String, Ex)>,
    /// The command's own variables.
    vars: Vec<(String, V<'static>)>,
    /// May a field of `on` be null or not there? Unless said otherwise, when the index holds such documents.
    nulls: Option<bool>,
    /// Was `on` given? Otherwise it is what names a document in the collection.
    named: bool,
    /// At a router: has the collection been looked at?
    seen: bool,
    /// The collations of the indexes that keep the fields unique, or of a sharded collection. That of the pipeline has to be one
    /// of them, and may be known only when documents come.
    rules: Vec<Rule>,
    /// At a router: must each document be looked for and then added, as one update can't do both?
    lone: bool,
    /// Was the collection not there at first? Then its rule for comparing text doesn't matter, as on MongoDB.
    new: bool,
}
pub struct Merge {
    r: Rules,
    pipe: Option<Vec<Rewrite>>,
    /// Documents to write, each followed by the values of its variables if there are any.
    batch: Vec<u8>,
    n: usize,
}

impl Merge {
    pub fn parse(e: &El, at: &At) -> Res<Merge> {
        let mut r = Rules { db: at.db.into(), coll: String::new(), on: vec![Path::new("_id")], matched: Matched::Merge, missed: Missed::Insert, lets: vec![], vars: vec![], nulls: None, named: false, seen: false, lone: false, rules: vec![], new: false };
        match e.t {
            STR => {
                r.coll = named(NAME, e.as_str().unwrap_or(""), at).map_err(|x| if e.as_str() == Some("") { Err { msg: format!("Invalid {NAME} target namespace: '{}'", at.db), ..x } } else { x })?.into();
                check_target("Cannot $merge", (31319, 31320), &r.db, &r.coll)?;
            }
            DOC => r.read(e.v, at)?,
            t => return err(TYPE, format!("{NAME} requires a string or object argument, but found {}", type_name(t))),
        }
        Ok(Merge { r, pipe: None, batch: vec![], n: 0 })
    }
    /// Writes the batch. A document that cannot be written does not stop the others; the first error is given at the end.
    fn write(&mut self, env: &mut Env) -> Res<()> {
        if self.n == 0 {
            return Ok(());
        }
        work::intact()?;
        if work::movable() {
            return err(OFFLOAD, "");
        }
        if let (Matched::Pipe(raw), None) = (&self.r.matched, &self.pipe) {
            let names = ["new"].into_iter().chain(self.r.lets.iter().map(|l| &l.0[..])).chain(self.r.vars.iter().map(|v| &v.0[..]));
            let mut p = expr::giving(names, || update::rewrites(&El { t: ARRAY, key: b"", v: raw }))?;
            p.iter_mut().for_each(|r| r.bind(&self.r.vars));
            self.pipe = Some(p);
        }
        if let Some(e) = env.writer() {
            return self.write_far(&**e);
        }
        env.run.free(&self.r.ns())?;
        let (mut first, mut alone) = (None, false);
        let mut docs = docs::docs(&self.batch).peekable();
        let mut again = None; // a transaction was in its way
        let mut apart = Apart::default();
        while again.is_some() || docs.peek().is_some() {
            self.r.any_fit(env, &self.batch)?;
            let Some(c) = self.r.target(env)? else {
                self.r.all_known(&self.batch)?;
                alone = true;
                break;
            };
            let mut d = c.change()?;
            if c.is_dropped() {
                continue; // it was dropped meanwhile, which is as if it never was
            }
            let which = self.r.index(Some(&c), &d)?;
            for _ in 0..MANY {
                let (doc, vars) = match again.take() {
                    Some(x) => x,
                    None => {
                        let Some(doc) = docs.next() else { break };
                        (doc, if self.r.lets.is_empty() { None } else { docs.next() })
                    }
                };
                match self.r.put(env, &c, &mut d, which, self.pipe.as_deref(), doc, vars, &mut apart) {
                    Ok(true) => env.run.writes.changes += 1,
                    Ok(false) => alone = true,
                    Err(e) if e.code == WAIT => {
                        again = Some((doc, vars));
                        break;
                    }
                    Err(_) if apart.asked => {
                        again = Some((doc, vars));
                        break;
                    }
                    Err(e) if e.code <= 0 || matches!(e.code, TIMEOUT | INTERRUPTED) => return Err(e),
                    Err(e) => first = first.or(Some(e)),
                }
            }
            drop(d);
            if apart.asked {
                apart.make()?;
            } else if again.is_some() {
                env.db.wait()?;
            }
            env.run.tick(0)?;
        }
        drop(docs);
        self.batch.clear();
        self.n = 0;
        match first {
            Some(e) => Err(e),
            None if alone && self.r.missed == Missed::Fail => err(MERGE_STAGE_NO_MATCHING_DOCUMENT, format!("{NAME} could not find a matching document in the target collection for at least one document in the source collection")),
            None => Ok(()),
        }
    }
}
impl Merge {
    /// The same at a router, as commands to the shards.
    fn write_far(&mut self, at: &dyn Elsewhere) -> Res<()> {
        let r = &self.r;
        let rule = collation::current();
        if !r.rules.is_empty() && !r.rules.iter().any(|x| collation::same(*x, rule)) {
            return if r.named { err(51183, "Cannot find index to verify that join fields will be unique") } else { err(11749300, "$merge aggregation pipeline collation does not match destination collection collation") };
        }
        r.all_known(&self.batch)?;
        let mut docs = docs::docs(&self.batch).peekable();
        let (mut first, mut alone) = (None, false);
        let up = r.missed == Missed::Insert;
        while docs.peek().is_some() {
            work::look()?;
            let (mut all, mut size) = (vec![], 0);
            let pipe = matches!(r.matched, Matched::Pipe(_));
            let (mut lone, mut one) = (false, vec![]);
            while all.len() < 500 && size < 8 << 20 && !lone {
                let next = docs.peek().is_some_and(|d| up && if pipe { r.lone } else { r.unlike(d) });
                if next && !all.is_empty() {
                    break; // after these
                }
                lone = next;
                let Some(d) = docs.next() else { break };
                let vars = if r.lets.is_empty() { None } else { docs.next() };
                // null would find another one, and be the _id of what is added
                let made = (r.on.iter().any(|p| p.s == "_id") && get(d, b"_id").is_none()).then(|| {
                    doc(|o| {
                        o.raw(OID, b"_id", &new_oid());
                        iter(d).for_each(|e| o.el(&e));
                    })
                });
                let d = made.as_deref().unwrap_or(d);
                if lone {
                    one = d.to_vec();
                }
                let v = if matches!(r.matched, Matched::Fail) { V::new(DOC, d) } else { V::own(DOC, r.statement(d, vars, up && !lone)) };
                size += v.b.len();
                all.push(v);
            }
            let n = all.len() as i64;
            let fails = matches!(r.matched, Matched::Fail);
            // a document that has its _id, or something else that there may be once only, is one that exists
            let there = |e: &Err| e.code == DUP && matches!(r.matched, Matched::Keep);
            let again = lone.then(|| all[0].clone());
            let (mut did, mut e) = elsewhere::write(at, &r.db, &r.coll, fails, all, &there)?;
            while let Some(s) = again.as_ref().filter(|_| did == 0 && e.is_none()) {
                // it is added as it is, and not as the pipeline would make it
                (did, e) = elsewhere::write(at, &r.db, &r.coll, true, vec![V::new(DOC, &one)], &there)?;
                if e.as_ref().is_some_and(|e| e.code == DUP) {
                    let (n, x) = elsewhere::write(at, &r.db, &r.coll, false, vec![s.clone()], &there)?;
                    if n > 0 || x.is_some() {
                        (did, e) = (n, x);
                    }
                    break;
                }
            }
            alone |= e.is_none() && did < n;
            first = first.or(e.map(|e| r.failed(e)));
        }
        drop(docs);
        self.batch.clear();
        self.n = 0;
        match first {
            Some(e) => Err(e),
            None if alone && self.r.missed == Missed::Fail => err(MERGE_STAGE_NO_MATCHING_DOCUMENT, format!("{NAME} could not find a matching document in the target collection for at least one document in the source collection")),
            None => Ok(()),
        }
    }
}
/// A pipeline that can take long for one document makes the new one while the target is not locked.
#[derive(Default)]
struct Apart {
    /// There is one to be made.
    asked: bool,
    /// The document that it is made of, and how. Then what came of it.
    of: Option<(Vec<u8>, Update, bool)>,
    made: Option<(Vec<u8>, Res<Changed>)>,
    /// How often others have changed the document meanwhile.
    tries: usize,
}
impl Apart {
    /// What the update makes of a document, if that is known or will not take long. Otherwise it is noted, for `make`.
    fn change(&mut self, u: Update, old: &[u8], tells: bool) -> Res<Changed> {
        if let Some((of, made)) = self.made.take()
            && of == old
        {
            self.tries = 0;
            return made;
        }
        let load = u.load();
        if (load < expr::MUCH && load.saturating_mul(old.len()) < 4 << 20) || self.tries >= 20 {
            self.tries = 0;
            return u.change(old, &M::True, tells);
        }
        (self.asked, self.of) = (true, Some((old.to_vec(), u, tells)));
        err(OFFLOAD, "")
    }
    fn make(&mut self) -> Res<()> {
        self.asked = false;
        self.tries += 1;
        let Some((old, u, tells)) = self.of.take() else { return Ok(()) };
        let made = u.change(&old, &M::True, tells);
        if let Err(e) = &made
            && (e.code <= 0 || matches!(e.code, TIMEOUT | INTERRUPTED))
        {
            return Err(e.clone());
        }
        self.made = Some((old, made));
        Ok(())
    }
}
/// The first of these variables that a pipeline refers to, by its number.
fn uses(e: &El, of: &HashMap<&str, usize>) -> Option<usize> {
    let own = e.as_str().and_then(|s| s.strip_prefix("$$")).and_then(|s| of.get(s.split('.').next().unwrap_or(s)).copied());
    own.into_iter().chain(e.items().filter_map(|x| uses(&x, of))).min()
}
impl Rules {
    /// Looks at the target through the router: what names its documents, and whether an index keeps the fields unique.
    fn look_far(&mut self, at: &dyn Elsewhere) -> Res<()> {
        if self.seen {
            return Ok(());
        }
        self.seen = true;
        let sharded = at.sharded(&self.ns())?;
        let key = sharded.as_ref().map(|s| &s.0);
        let has = |k: &[u8]| self.on.iter().any(|p| p.s.as_bytes() == k);
        self.lone = self.on.iter().any(|p| p.s.starts_with("_id.")) || key.as_ref().is_some_and(|k| iter(k).any(|e| e.key.starts_with(b"_id.") || self.named && !has(e.key)));
        if !self.named {
            if let Some((k, rule)) = &sharded {
                self.rules = vec![*rule];
                self.on = iter(k).map(|e| path(std::str::from_utf8(e.key).unwrap_or(""))).collect::<Res<_>>()?;
                if !self.on.iter().any(|p| p.s == "_id") {
                    self.on.push(Path::new("_id"));
                }
            }
            self.nulls = self.nulls.or(Some(true));
            return Ok(());
        }
        if self.on.len() == 1 && self.on[0].s == "_id" {
            self.nulls = self.nulls.or(Some(true));
            return Ok(());
        }
        let all = elsewhere::indexes(at, &self.db, &self.coll)?.unwrap_or_default();
        let fits = |d: &&Vec<u8>| {
            let k = opt_doc(d, "key");
            opt_bool(d, "unique", false) && get(d, b"partialFilterExpression").is_none() && iter(k).count() == self.on.len() && self.on.iter().all(|p| get(k, p.s.as_bytes()).is_some_and(|e| e.is_num()))
        };
        self.rules = all.iter().filter(fits).map(|i| collation::in_options(opt_doc(i, "collation"))).collect::<Res<_>>()?;
        let Some(i) = all.iter().find(fits) else { return err(51183, "Cannot find index to verify that join fields will be unique") };
        self.nulls = self.nulls.or(Some(!opt_bool(i, "sparse", false)));
        Ok(())
    }
    /// The update that merges a document.
    fn statement(&self, d: &[u8], vars: Option<&[u8]>, up: bool) -> Vec<u8> {
        crate::types::bson::doc(|o| {
            let q = o.begin_el(DOC, b"q");
            for p in &self.on {
                let e = docs::under(d, &p.segs).unwrap_or(El::MISSING);
                let x = o.begin_el(DOC, p.s.as_bytes());
                o.raw(if matches!(e.t, MISSING | UNDEF) { NULL } else { e.t }, b"$eq", e.v);
                o.end(x);
            }
            o.end(q);
            let with = |o: &mut Vec<u8>, op: &str| o.doc("u", &crate::types::bson::doc(|o| o.doc(op, d)));
            match &self.matched {
                Matched::Replace | Matched::Fail => o.doc("u", d),
                Matched::Merge => with(o, "$set"),
                Matched::Keep => with(o, "$setOnInsert"),
                Matched::Pipe(p) => {
                    o.raw(ARRAY, b"u", p);
                    let c = o.begin_el(DOC, b"c");
                    o.doc("new", d);
                    vars.iter().flat_map(|v| iter(v)).for_each(|e| o.el(&e));
                    self.vars.iter().for_each(|(n, v)| o.raw(v.t, n.as_bytes(), &v.b));
                    o.end(c);
                    if up {
                        o.bool("upsertSupplied", true); // it is added as it is, and not as the pipeline would make it
                    }
                }
            }
            o.bool("upsert", up);
            // the pipeline's; but an _id that nobody named is compared as the collection does, if at least one of them has a rule
            let rule = collation::current();
            if self.named || rule.is_none() {
                o.doc("collation", &collation::spelled(rule));
            }
        })
    }
    /// Would the update that looks for this document make another one than this? A part of _id can't be given in this way, and of
    /// a missing field it would make null.
    fn unlike(&self, d: &[u8]) -> bool {
        !matches!(self.matched, Matched::Fail) && self.on.iter().any(|p| p.s.starts_with("_id.") || p.s != "_id" && crate::types::bson::get_path(d, p.s.as_bytes()).is_none())
    }
    fn ns(&self) -> String {
        format!("{}.{}", self.db, self.coll)
    }
    fn read(&mut self, d: &[u8], at: &At) -> Res<()> {
        fields(NAME, d, &[("into", "t!"), ("on", "t"), ("let", "o"), ("whenMatched", "t"), ("whenNotMatched", "s"), ("targetCollectionVersion", "t"), ("allowMergeOnNullishValues", "b")])?;
        self.into(&get(d, b"into").unwrap_or(El::MISSING), at)?;
        if get(d, b"targetCollectionVersion").is_some() {
            return err(10065, "invalid parameter: expected an object (targetCollectionVersion)");
        }
        if let Some(on) = get(d, b"on") {
            self.on = joined_on(&on)?;
            self.named = true;
        }
        if let Some(m) = get(d, b"whenMatched") {
            self.matched = when_matched(&m)?;
        }
        self.missed = match opt_str(d, "whenNotMatched") {
            None => Missed::Insert,
            Some(s) => match choice("$merge.whenNotMatched", s, &["insert", "discard", "fail"])? {
                "insert" => Missed::Insert,
                "discard" => Missed::Discard,
                _ => Missed::Fail,
            },
        };
        self.nulls = get(d, b"allowMergeOnNullishValues").filter(|e| e.t == BOOL).map(|e| e.truthy());
        let mode = match &self.matched {
            Matched::Replace => "replace",
            Matched::Merge => "merge",
            Matched::Keep => "keepExisting",
            Matched::Fail => "fail",
            Matched::Pipe(_) => "pipeline",
        };
        if self.missed != Missed::Insert && matches!(self.matched, Matched::Keep | Matched::Fail) {
            let missed = if self.missed == Missed::Fail { "fail" } else { "discard" };
            return err(51181, format!("Combination of {NAME} modes 'whenMatched: {mode}' and 'whenNotMatched: {missed}' is not supported"));
        }
        let Some(l) = get(d, b"let").filter(|l| l.t == DOC) else { return Ok(()) };
        if mode != "pipeline" {
            return err(51199, format!("Cannot use 'let' variables with 'whenMatched: {mode}' mode"));
        }
        if get(l.v, b"new").is_some_and(|e| e.as_str() != Some("$$ROOT")) {
            return err(51273, "'let' may not define a value for the reserved 'new' variable other than '$$ROOT'");
        }
        self.lets = variables(Some(l))?;
        self.lets.retain(|l| l.0 != "new");
        Ok(())
    }
    fn into(&mut self, e: &El, at: &At) -> Res<()> {
        match e.t {
            STR => self.coll = e.as_str().unwrap_or("").into(),
            DOC => {
                fields("into", e.v, &[("db", "s"), ("coll", "s")])?;
                self.coll = opt_str(e.v, "coll").unwrap_or("").into();
                if self.coll.is_empty() {
                    return err(5786801, format!("{NAME} 'into' field must specify a 'coll' that is not empty, null or undefined"));
                }
                if let Some(db) = opt_str(e.v, "db").filter(|s| !s.is_empty()) {
                    self.db = db.into();
                }
            }
            t => return err(51178, format!("{NAME} 'into' field  must be either a string or an object, but found {}", type_name(t))),
        }
        if self.coll.is_empty() {
            return err(5786800, format!("{NAME} 'into' field cannot be an empty string"));
        }
        if self.db.contains('.') {
            return err(INVALID_NAMESPACE, format!("'.' is an invalid character in a db name: {}", self.db));
        }
        if !valid_db(&self.db) {
            return err(INVALID_NAMESPACE, format!("Invalid namespace specified '{}'", self.ns()));
        }
        named(NAME, &self.coll, at)?;
        check_target("Cannot $merge", (31319, 31320), &self.db, &self.coll)
    }
    /// Refuses documents of which none can be stored, before a collection is made for them.
    fn any_fit(&self, env: &Env, batch: &[u8]) -> Res<()> {
        if env.db.coll(&self.ns())?.is_some() {
            return Ok(());
        }
        let (mut first, mut buf) = (Ok(()), vec![]);
        for doc in docs::docs(batch).step_by(if self.lets.is_empty() { 1 } else { 2 }) {
            buf.clear();
            match ready(doc, How::USUAL, &mut buf) {
                Ok(_) => return Ok(()),
                Err(e) => first = first.and(Err(e)),
            }
        }
        first
    }
    /// The collection to write to, made if there is something to insert.
    fn target(&self, env: &Env) -> Res<Option<Arc<Coll>>> {
        let ns = self.ns();
        match env.db.coll(&ns)? {
            None if self.missed == Missed::Insert => env.db.create(&ns, Options::default()).map(Some),
            c => Ok(c),
        }
    }
    /// The index that keeps the fields unique; None for the one on _id, which is always there.
    fn index(&self, c: Option<&Arc<Coll>>, d: &Data) -> Res<Option<usize>> {
        if c.is_some_and(|c| c.series) {
            return err(1074330, "Cannot find index to verify that join fields will be unique: Timeseries collections cannot have unique indexes ");
        }
        let rule = collation::current();
        if let [p] = &self.on[..]
            && p.s == "_id"
            && (self.new || c.is_none_or(|c| collation::same(c.rule, rule)))
        {
            return Ok(None);
        }
        let fits = |i: &Index| i.done() && i.def.unique && matches!(i.def.kind, crate::storage::spec::Kind::Plain) && collation::same(i.def.rule, rule) && i.def.partial.is_none() && i.def.key.len() == self.on.len() && self.on.iter().all(|p| i.def.key.iter().any(|k| k.0 == *p));
        d.idx.iter().position(fits).map_or_else(|| err(51183, "Cannot find index to verify that join fields will be unique"), |i| Ok(Some(i)))
    }
    /// Can the document be looked for? No value may be an array.
    fn check(&self, doc: &[u8]) -> Res<()> {
        for p in &self.on {
            let mut e = El { t: DOC, key: b"", v: doc };
            for s in &p.segs {
                e = if e.t == DOC { get(e.v, s).unwrap_or(El::MISSING) } else { El::MISSING };
                if e.t == ARRAY {
                    return err(51185, format!("{NAME} write error: 'on' field '{}' is an array", p.s));
                }
            }
            // a missing _id is made up when the document is inserted
            if matches!(e.t, MISSING | UNDEF | NULL) && self.nulls == Some(false) && !(e.t == MISSING && p.s == "_id") {
                return err(51132, format!("{NAME} write error: 'on' field '{}' cannot be missing, null or undefined if supporting index is sparse", p.s));
            }
        }
        Ok(())
    }
    fn find(&self, env: &Env, d: &Data, which: Option<usize>, doc: &[u8]) -> Res<Option<u32>> {
        let Some(i) = which.and_then(|i| d.idx.get(i)) else {
            return Ok(get(doc, b"_id").and_then(|id| d.find_id(&env.db.log, &id)));
        };
        if get(doc, b"_id").is_none() && self.on.iter().any(|p| p.s == "_id") {
            return Ok(None);
        }
        let keys = i.keys(doc)?;
        let Some(k) = keys.v.first() else { return Ok(None) };
        let mut b = vec![];
        let hit = i.tree.read(i.tree.seek(k), &mut b) && b.len() == k.len() + 4 && b.starts_with(k);
        Ok(hit.then(|| u32::from_be_bytes([b[k.len()], b[k.len() + 1], b[k.len() + 2], b[k.len() + 3]])))
    }
    /// Has the pipeline all variables that it uses?
    fn known(&self, vars: Option<&[u8]>) -> Res<()> {
        let Matched::Pipe(p) = &self.matched else { return Ok(()) };
        work::spend(self.lets.len())?;
        let mut none = HashMap::new();
        for (i, (n, _)) in self.given(vars).enumerate().filter(|(_, (_, v))| v.is_none()) {
            none.entry(n).or_insert(i);
        }
        if none.is_empty() {
            return Ok(());
        }
        work::spend(p.len() / 8)?;
        match uses(&El { t: ARRAY, key: b"", v: p }, &none) {
            Some(i) => err(17276, format!("Invalid $set :: caused by :: Use of undefined variable: {}", self.lets[i].0)),
            None => Ok(()),
        }
    }
    /// The variables with what they are for one document. Those that are nothing were left out as it was written, and the
    /// others are in their order: so one way through both is enough, however many there are.
    fn given<'a>(&'a self, vars: Option<&'a [u8]>) -> impl Iterator<Item = (&'a str, Option<El<'a>>)> {
        let mut there = vars.into_iter().flat_map(iter).peekable();
        self.lets.iter().map(move |(n, _)| (&n[..], there.next_if(|e| e.key == n.as_bytes())))
    }
    /// The same for all documents that are waiting, each with its variables behind it.
    fn all_known(&self, batch: &[u8]) -> Res<()> {
        if self.lets.is_empty() { Ok(()) } else { docs::docs(batch).skip(1).step_by(2).try_for_each(|vars| self.known(Some(vars))) }
    }
    /// Writes one document. False: there was none to match it, which only matters when that is refused.
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    fn put(&self, env: &mut Env, c: &Coll, d: &mut Data, which: Option<usize>, pipe: Option<&[Rewrite]>, doc: &[u8], vars: Option<&[u8]>, apart: &mut Apart) -> Res<bool> {
        let log = &env.db.log;
        env.run.writes.stored.get_or_insert(0);
        self.known(vars)?;
        // written as an insert that may find a document, so that neither validationLevel "moderate" nor what is there
        // already excuses the new one
        let whole = self.missed == Missed::Insert && matches!(self.matched, Matched::Replace | Matched::Merge | Matched::Keep);
        let fits_in = |d: &[u8]| if whole { fit(c, d, None, env.run.writes.unchecked).map(drop).map_err(|e| self.failed(e)) } else { Ok(()) };
        let Some(rid) = self.find(env, d, which, doc)? else {
            if self.missed != Missed::Insert {
                return Ok(false);
            }
            let mut buf = vec![];
            match store(c, d, log, None, ready(doc, How::USUAL, &mut buf)?, env.run.writes.unchecked) {
                // another one has its _id, or something else that there may be once only
                Err(e) if e.code == DUP && matches!(self.matched, Matched::Keep) => return Ok(true),
                r => r.map_err(|e| self.failed(e))?,
            };
            *env.run.writes.stored.get_or_insert(0) += 1;
            return Ok(true);
        };
        if let Some(id) = get(doc, b"_id").filter(|id| matches!(id.t, ARRAY | REGEX | UNDEF) && matches!(self.matched, Matched::Replace | Matched::Merge)) {
            return err(INVALID_ID_FIELD, format!("The '_id' value cannot be of type {}", type_name(id.t)));
        }
        let u = match (&self.matched, pipe) {
            (Matched::Fail, _) => {
                let mut buf = vec![];
                return store(c, d, log, None, ready(doc, How::USUAL, &mut buf)?, env.run.writes.unchecked).map_err(|e| self.failed(e));
            }
            (Matched::Keep, _) => return fits_in(doc).map(|()| true),
            (Matched::Replace, _) => Update::Replace(doc.to_vec(), true),
            (Matched::Merge, _) => {
                let mut o = Vec::with_capacity(doc.len() + 16);
                let a = o.begin();
                o.doc("$set", doc);
                o.end(a);
                Update::parse(&El { t: DOC, key: b"", v: &o }, None)?
            }
            (Matched::Pipe(_), p) => {
                let mut p = p.unwrap_or_default().to_vec();
                let mut all = vec![("new".to_string(), V::new(DOC, doc))];
                all.extend(self.given(vars).map(|(n, v)| (n.to_string(), v.map_or(V::new(MISSING, b""), |e| V::new(e.t, e.v)))));
                p.iter_mut().for_each(|r| r.bind(&all));
                Update::Pipe(p)
            }
        };
        let Some(old) = d.doc(log, rid) else { return Ok(false) };
        if !matches!(u, Update::Replace(..)) {
            d.sound(log, rid)?;
        }
        let replaces = u.replaces(old);
        let Changed { doc: new, told, .. } = apart.change(u, old, log.replicated()).map_err(|e| self.failed(e))?;
        fits_in(&new)?;
        // (one that is replaced by the same without its _id in front is written again, and change streams tell of it)
        if new != old || replaces {
            oplog::told(told);
            store(c, d, log, Some((rid, old)), &new, env.run.writes.unchecked).map_err(|e| self.failed(e))?;
        }
        Ok(true)
    }
    /// Words an error met while writing.
    fn failed(&self, e: Err) -> Err {
        let on = |e: &Err| (Iter { rest: &e.extra }).find(|x| x.key == b"keyPattern").is_some_and(|k| k.items().count() == self.on.len() && k.items().all(|k| self.on.iter().any(|p| p.s.as_bytes() == k.key)));
        let fails = matches!(self.matched, Matched::Fail);
        let what = match e.code {
            DUP if fails && on(&e) => "$merge with whenMatched: fail found an existing document with the same values for the 'on' fields",
            DUP => "$merge failed due to a DuplicateKey error",
            66 => "$merge failed to update the matching document, did you attempt to modify the _id or the shard key?",
            _ => "",
        };
        let whole = e.code == DOCUMENT_VALIDATION_FAILURE && self.missed == Missed::Insert && matches!(self.matched, Matched::Replace | Matched::Merge | Matched::Keep);
        let e = if fails || whole || e.msg.starts_with("Plan executor error during update") { e } else { e.writing("update") };
        if what.is_empty() { e } else { e.inside(what) }
    }
}
/// Stores a document the way its collection wants it, in place of an old one or as a new one.
fn store(c: &Coll, d: &mut Data, log: &Log, old: Option<(u32, &[u8])>, doc: &[u8], unchecked: bool) -> Res<bool> {
    let new = fit(c, doc, old.map(|o| o.1), unchecked)?;
    match old {
        Some((rid, _)) => d.replace(log, c, rid, &new)?,
        None => _ = d.insert(log, c, &new)?,
    }
    Ok(true)
}
fn joined_on(e: &El) -> Res<Vec<Path>> {
    let mut v: Vec<Path> = vec![];
    match e.t {
        STR => v.push(path(e.as_str().unwrap_or(""))?),
        ARRAY if is_empty(e.v) => return err(51187, format!("If explicitly specifying {NAME} 'on', must include at least one field")),
        ARRAY => {
            for x in iter(e.v) {
                let Some(s) = x.as_str() else { return err(51134, format!("{NAME} 'on' array elements must be strings, but found {}", type_name(x.t))) };
                if v.iter().any(|p| p.s == s) {
                    return err(31465, format!("Found a duplicate field '{s}'"));
                }
                v.push(path(s)?);
            }
        }
        t => return err(51186, format!("{NAME} 'on' field  must be either a string or an array of strings, but found {}", type_name(t))),
    }
    Ok(v)
}
fn when_matched(e: &El) -> Res<Matched> {
    match e.t {
        STR => Ok(match choice("whenMatched", e.as_str().unwrap_or(""), &["replace", "merge", "keepExisting", "fail"])? {
            "replace" => Matched::Replace,
            "merge" => Matched::Merge,
            "keepExisting" => Matched::Keep,
            _ => Matched::Fail,
        }),
        ARRAY => match update::rewrites(e) {
            Err(x) if matches!(x.code, 40323 | 40324) || x.msg.starts_with("Each element of the 'pipeline'") => Err(x), // no pipeline at all
            _ => Ok(Matched::Pipe(e.v.to_vec())),
        },
        t => err(51191, format!("{NAME} 'whenMatched' field  must be either a string or an array, but found {}", type_name(t))),
    }
}
impl Step for Merge {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(Merge { r: self.r.clone(), pipe: None, batch: vec![], n: 0 })
    }
    fn bind(&mut self, vars: &[(String, V<'static>)]) {
        self.r.lets.iter_mut().for_each(|l| l.1.bind(vars));
        self.r.vars.extend(expr::unhidden(vars, self.r.lets.iter().map(|l| &l.0[..]).chain(["new"])));
    }
    fn open(&mut self, env: &mut Env) -> Res<()> {
        if let Some(e) = env.writer() {
            return self.r.look_far(&**e);
        }
        let c = env.db.coll(&self.r.ns())?;
        let none = Data::default();
        let d = c.as_ref().map(|c| c.look()).transpose()?;
        let d = d.as_deref().unwrap_or(&none);
        self.r.new = c.is_none();
        let i = self.r.index(c.as_ref(), d)?;
        self.r.nulls = self.r.nulls.or(Some(!i.and_then(|i| d.idx.get(i)).is_some_and(|i| i.def.sparse)));
        Ok(())
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        let Some(env) = env else { return Ok(true) };
        if !self.r.seen
            && let Some(e) = env.writer()
        {
            self.r.look_far(&**e)?;
        }
        self.r.check(doc)?;
        fits(doc)?;
        if self.n > 0 && (self.batch.len() + doc.len() > BATCH || self.n >= COUNT) {
            self.write(env)?;
        }
        self.batch.extend_from_slice(doc);
        if !self.r.lets.is_empty() {
            let a = self.batch.begin();
            for (n, e) in &self.r.lets {
                let v = e.run(doc)?;
                if v.t != MISSING {
                    self.batch.raw(v.t, n.as_bytes(), &v.b);
                }
            }
            self.batch.end(a);
        }
        self.n += 1;
        mem.set(self.batch.capacity())?;
        Ok(true)
    }
    fn end(&mut self, _: &mut Mem, _: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        env.as_mut().map_or(Ok(()), |env| self.write(env))
    }
    fn aside(&self) -> bool {
        true
    }
    fn stores(&self) -> bool {
        true
    }
    fn needs(&self, _: &At, out: &mut Vec<Need>) {
        let mut need = |a| out.push((self.r.db.clone(), self.r.coll.clone(), a));
        if self.r.missed == Missed::Insert {
            need("insert");
        }
        if !matches!(self.r.matched, Matched::Fail) {
            need("update");
        }
    }
}

//! The mapReduce command: a pipeline of $match, $sort and $limit, then a stage that runs the scripts, then perhaps $out or
//! $merge.
use crate::base::hash::ByHash;
use crate::language::rewrite::made;
use crate::pipeline::{agg::Agg, docs, elsewhere::listed, env::Env, parse::{self, At}, stage::{Sink, Stage, Step, bind}};
use crate::types::bson::*;
use crate::commands::check;
use crate::types::collation;
use crate::commands::cmd::{Cx, collate};
use crate::base::err::*;
use crate::engine::exec::find_any;
use crate::scripts::function::Func;
use crate::commands::rights::On;
use crate::base::work::Mem;

/// Once the values take this much, each key's are reduced to one.
const FULL: usize = 32 << 20;

/// A script and the function made of it, once something calls it.
#[derive(Clone)]
struct Script(String, Option<Func>);
impl Script {
    fn get(&mut self, scope: &[u8]) -> Res<Func> {
        if self.1.is_none() {
            self.1 = Some(Func::scoped(&self.0, scope)?);
        }
        Ok(self.1.clone().unwrap())
    }
}
struct Group {
    key: V<'static>,
    vals: Vec<V<'static>>,
    /// The next one with the same hash.
    next: u32,
}
struct Reduce {
    map: Script,
    reduce: Script,
    finalize: Option<Script>,
    scope: Vec<u8>,
    find: ByHash,
    groups: Vec<Group>,
    /// What the groups take.
    size: usize,
}
fn add(find: &mut ByHash, groups: &mut Vec<Group>, key: V<'static>, val: V<'static>) {
    let (h, new) = (key.el().hash(), groups.len() as u32);
    let first = find.get(&h).copied();
    let mut i = first.unwrap_or(u32::MAX);
    while let Some(g) = groups.get_mut(i as usize) {
        if g.key.el().same(&key.el()) {
            return g.vals.push(val);
        }
        i = g.next;
    }
    groups.push(Group { key, vals: vec![val], next: first.unwrap_or(u32::MAX) });
    find.insert(h, new);
}
impl Reduce {
    fn copy(&self) -> Reduce {
        Reduce { map: self.map.clone(), reduce: self.reduce.clone(), finalize: self.finalize.clone(), scope: self.scope.clone(), find: Default::default(), groups: vec![], size: 0 }
    }
    fn reduced(&mut self, i: usize) -> Res<V<'static>> {
        let f = self.reduce.get(&self.scope)?;
        // the last one comes first, as in MongoDB
        let all = V::array(std::mem::take(&mut self.groups[i].vals).into_iter().rev());
        f.call(None, &[self.groups[i].key.el(), all.el()])
    }
}
impl Step for Reduce {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(Reduce::copy(self))
    }
    fn each(&mut self, doc: &[u8], mem: &mut Mem, _: &mut Sink, _: &mut Option<Env>) -> Res<bool> {
        let f = self.map.get(&self.scope)?;
        let (find, groups) = (&mut self.find, &mut self.groups);
        let size = &mut self.size;
        f.call_emit(Some(&El { t: DOC, key: b"", v: doc }), &[], &mut |k, v| {
            let n = k.b.len() + v.b.len() + 2 * std::mem::size_of::<V>();
            *size += n;
            mem.grow(n as isize)?;
            add(find, groups, k, v);
            Ok(())
        })?;
        if self.size > FULL && self.groups.iter().any(|g| g.vals.len() > 1) {
            let mut left = 0;
            for i in 0..self.groups.len() {
                if self.groups[i].vals.len() > 1 {
                    let v = self.reduced(i)?;
                    self.groups[i].vals = vec![v];
                }
                let g = &self.groups[i];
                left += g.key.b.len() + g.vals[0].b.len() + std::mem::size_of::<Group>();
            }
            // as far again before the next time, if most of it is keys
            self.size = left / 2;
            mem.set(left)?;
        }
        Ok(true)
    }
    fn end(&mut self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        for i in 0..self.groups.len() {
            let mut v = self.reduced(i)?;
            if let Some(f) = &mut self.finalize {
                v = f.get(&self.scope)?.call(None, &[self.groups[i].key.el(), v.el()])?;
            }
            let mut o = Vec::with_capacity(v.b.len() + 32);
            let d = o.begin();
            let k = std::mem::replace(&mut self.groups[i].key, V::null());
            o.raw(k.t, b"_id", &k.b);
            o.raw(v.t, b"value", &v.b);
            o.end(d);
            made(&o)?;
            if !sink(&o, env)? {
                break;
            }
        }
        (self.find, self.groups) = Default::default();
        mem.set(0)
    }
}

#[derive(PartialEq)]
enum Mode {
    Inline,
    Replace,
    Merge,
    Reduce,
}
/// Where the results go.
struct Target<'a> {
    mode: Mode,
    db: &'a str,
    /// Was the database named?
    other: bool,
    coll: &'a str,
}
/// Reads `out`.
fn target<'a>(e: &El<'a>, db: &'a str) -> Res<Target<'a>> {
    let mut t = Target { mode: Mode::Replace, db, other: false, coll: "" };
    match e.t {
        STR => t.coll = e.as_str().unwrap_or(""),
        DOC => {
            let Some(first) = iter(e.v).find(|x| !matches!(x.key, b"db" | b"sharded" | b"nonAtomic")) else { return bad("'out' requires 'replace', 'merge' or 'reduce'") };
            if first.key == b"inline" {
                if !first.is_num() || first.as_f64() != 1.0 {
                    return bad("'inline' takes only numeric '1'");
                }
                if iter(e.v).count() > 1 {
                    return err(INVALID_OPTIONS, "'inline' must be specified alone");
                }
                t.mode = Mode::Inline;
                return Ok(t);
            }
            for x in iter(e.v) {
                match x.key {
                    b"db" => {
                        let Some(s) = x.as_str() else { return bad("db field value must be string") };
                        (t.db, t.other) = (s, true);
                    }
                    k @ (b"sharded" | b"nonAtomic") => {
                        if x.t != BOOL || !x.truthy() {
                            return bad(format!("{} field value must be true", String::from_utf8_lossy(k)));
                        }
                    }
                    k => {
                        let mode = match k {
                            b"replace" => Mode::Replace,
                            b"merge" => Mode::Merge,
                            b"reduce" => Mode::Reduce,
                            _ => return bad("'out' requires 'replace', 'merge' or 'reduce'"),
                        };
                        if k != first.key {
                            return bad("'out' supports only output type with collection name, optional 'sharded' and optional 'db'");
                        }
                        let Some(s) = x.as_str() else { return bad(format!("'{}' supports only string consisting of output collection name", String::from_utf8_lossy(k))) };
                        (t.mode, t.coll) = (mode, s);
                    }
                }
            }
            if t.other && crate::storage::store::internal_db(t.db) {
                return err(COMMAND_NOT_SUPPORTED, "cannot target internal database as output");
            }
        }
        _ => return bad("'out' must be either a string or an object"),
    }
    if t.coll.is_empty() {
        return err(INVALID_NAMESPACE, format!("Namespace {}is not a valid collection name", t.db));
    }
    Ok(t)
}
fn script(e: &El, what: &str) -> Res<Script> {
    match e.t {
        STR | CODE => Ok(Script(String::from_utf8_lossy(e.str_bytes()).into_owned(), None)),
        _ => bad(format!("'{what}' must be of string or code type")),
    }
}
/// {name: value}
fn doc(name: &str, e: &El) -> Vec<u8> {
    let mut o = vec![];
    let d = o.begin();
    o.raw(e.t, name.as_bytes(), e.v);
    o.end(d);
    o
}
/// $function on a script.
fn call(o: &mut Vec<u8>, name: &str, body: &str, scope: &[u8], args: impl FnOnce(&mut Vec<u8>)) {
    let v = o.begin_el(DOC, name.as_bytes());
    let f = o.begin_el(DOC, b"$function");
    o.str("body", body);
    let a = o.begin_el(ARRAY, b"args");
    args(o);
    o.end(a);
    o.str("lang", "js");
    if !is_empty(scope) {
        o.doc("_scope", scope);
    }
    o.end(f);
    o.end(v);
}
/// The stage that stores the results, as a document.
fn store(t: &Target, reduce: &str, finalize: Option<&str>, scope: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    let all = o.begin();
    if t.mode == Mode::Replace {
        let d = o.begin_el(DOC, b"$out");
        o.str("coll", t.coll);
        o.str("db", t.db);
        o.end(d);
    } else {
        let d = o.begin_el(DOC, b"$merge");
        let i = o.begin_el(DOC, b"into");
        o.str("db", t.db);
        o.str("coll", t.coll);
        o.end(i);
        if t.mode == Mode::Merge {
            o.str("whenMatched", "replace");
        } else {
            let a = o.begin_el(ARRAY, b"whenMatched");
            let s = o.begin_el(DOC, b"0");
            let p = o.begin_el(DOC, b"$project");
            call(&mut o, "value", reduce, scope, |o| {
                o.str("0", "$_id");
                let v = o.begin_el(ARRAY, b"1");
                o.str("0", "$value");
                o.str("1", "$$new.value");
                o.end(v);
            });
            o.end(p);
            o.end(s);
            if let Some(f) = finalize {
                let s = o.begin_el(DOC, b"1");
                let p = o.begin_el(DOC, b"$project");
                call(&mut o, "value", f, scope, |o| {
                    o.str("0", "$_id");
                    o.str("1", "$value");
                });
                o.end(p);
                o.end(s);
            }
            o.end(a);
        }
        o.str("whenNotMatched", "insert");
        o.end(d);
    }
    o.end(all);
    o
}

/// A command made ready to run.
pub struct Job {
    pub agg: Agg,
    /// The pipeline, as explain shows it.
    pub stages: Vec<Vec<u8>>,
    inline: bool,
    /// What the reply calls the output.
    result: V<'static>,
}
const INTERNAL: &str = "MapReduce internal error";
/// `dry`: nothing is to be stored.
pub fn open(cx: &mut Cx, body: &[u8], from: &El, dry: bool) -> Res<Job> {
    for k in ["map", "out", "reduce"] {
        if get(body, k.as_bytes()).is_none() {
            return check::absent(&format!("mapReduce.{k}"));
        }
    }
    let field = |k: &str| get(body, k.as_bytes()).unwrap_or(El::MISSING);
    let given = |k: &str| get(body, k.as_bytes()).filter(|e| e.t != NULL);
    let (map, reduce) = (script(&field("map"), "map")?, script(&field("reduce"), "reduce")?);
    let finalize = given("finalize").map(|e| script(&e, "finalize")).transpose()?;
    let mut scope = match given("scope") {
        Some(e) if e.t == DOC => e.v.to_vec(),
        Some(_) => return bad("'scope' must be an object"),
        None => EMPTY.to_vec(),
    };
    let to = target(&field("out"), cx.db)?;
    let Some(coll) = from.as_str() else { return err(INVALID_NAMESPACE, format!("Collection name has invalid type {}", type_name(from.t))) };
    match coll {
        "" => return err(INVALID_NAMESPACE, format!("Invalid namespace specified: {}", cx.db)),
        _ => parse::named("mapReduce", coll, &At { db: cx.db, coll: None })?,
    };
    // before any answer that tells what is behind the name
    cx.need(On::Ns(cx.db, coll), "find")?;
    let ns = format!("{}.{coll}", cx.db);
    let c = find_any(&cx.srv.db, &cx.run, &ns)?;
    let far = cx.srv.reader().map(|e| listed(&**e, cx.db, coll)).transpose()?.flatten();
    if c.as_ref().is_some_and(|c| c.is_view()) || far.as_ref().is_some_and(|d| opt_str(d, "type") == Some("view")) {
        return err(COMMAND_NOT_SUPPORTED_ON_VIEW, "mapReduce on a view is not supported");
    }
    if c.as_ref().is_some_and(|c| c.series) {
        return err(11574100, "mapReduce on a timeseries collection is not supported");
    }
    let all = cx.stored().map_err(|e| e.during("MapReduce", &ns))?;
    if !is_empty(&all) {
        // what is stored wins over what was given
        let mut o = vec![];
        let d = o.begin();
        iter(&scope).chain(iter(&all)).for_each(|e| o.el(&e));
        o.end(d);
        scope = o;
    }
    let limit = given("limit").map(|e| e.as_f64() as i64);
    if limit.is_some_and(|n| n <= 0) {
        return err(15958, "The limit specified to mapReduce must be positive");
    }
    let inline = to.mode == Mode::Inline;
    if !inline {
        allowed(cx, &to, &field("out"))?;
        crate::commands::spread::copied(cx.srv, &[(cx.db.into(), coll.into())], (to.db, to.coll), false)?;
    }
    collate("mapReduce", body, c.as_deref())?;
    if let Some(r) = far.as_ref().and_then(|d| get(opt_doc(d, "options"), b"collation")).filter(|_| get(body, b"collation").is_none()) {
        collation::set(collation::of_collection(r.v)?);
    }
    let at = At { db: cx.db, coll: Some(coll) };
    let mut stages: Vec<Vec<u8>> = vec![];
    stages.extend(given("query").filter(|e| !is_empty(e.v)).map(|e| doc("$match", &e)));
    stages.extend(given("sort").filter(|e| !is_empty(e.v)).map(|e| doc("$sort", &e)));
    stages.extend(limit.map(|n| doc("$limit", &V::i64(n).el())));
    let parse = |v: &[Vec<u8>]| parse::parse(&V::array(v.iter().map(|s| V::new(DOC, s))).el(), &at);
    let before = stages.len();
    let mut run = parse(&stages).map_err(|e| e.inside(INTERNAL))?;
    let own = run.len();
    stages.extend(shown(&map.0, &reduce.0, finalize.as_ref().map(|f| &f.0[..])));
    let store = |scope: &[u8]| (!inline).then(|| store(&to, &reduce.0, finalize.as_ref().map(|f| &f.0[..]), scope));
    let (last, plain) = (store(&scope), store(EMPTY));
    run.push(Stage::of(Reduce { map, reduce, finalize, scope, find: Default::default(), groups: vec![], size: 0 }));
    if let Some(l) = last {
        let end = parse(std::slice::from_ref(&l)).map_err(|e| if e.code == INVALID_NAMESPACE { e } else { e.inside(INTERNAL) })?;
        run.extend(end.into_iter().filter(|_| !dry));
        stages.extend(plain);
    }
    bind(&mut run, &[]);
    let mut env = cx.srv.env(&mut cx.run, cx.db);
    let agg = if let Some(e) = env.reader() {
        stages.truncate(before);
        e.open(&mut env, coll, std::mem::take(&mut stages), &[], 0)?.then(run.split_off(own), &mut env)?
    } else {
        Agg::open(&mut env, Some(coll), run, None, &mut |_, _| Ok(vec![]))?
    };
    let mut o = vec![];
    if to.other {
        let d = o.begin();
        o.str("db", to.db);
        o.str("collection", to.coll);
        o.end(d);
    }
    Ok(Job { agg, stages, inline, result: if to.other { V::own(DOC, o) } else { V::str(to.coll).owned() } })
}
/// At a router: the rights that explaining this one takes, for its shards ask no further.
pub fn may_explain(cx: &mut Cx, b: &[u8]) -> Res<()> {
    let out = get(b, b"out").unwrap_or(El::MISSING);
    let to = target(&out, cx.db)?;
    if to.mode == Mode::Inline { Ok(()) } else { allowed(cx, &to, &out) }
}
/// May the results go where they are to go?
fn allowed(cx: &mut Cx, to: &Target, out: &El) -> Res<()> {
    let sharded = to.mode != Mode::Replace && cx.srv.reader().map(|e| e.sharded(&format!("{}.{}", to.db, to.coll))).transpose()?.flatten().is_some();
    if out.t == DOC && get(out.v, b"sharded").is_some() && !sharded {
        let why = if to.mode == Mode::Replace {
            "Combination of 'out.sharded' and 'replace' output mode is not supported. Cannot replace an existing sharded collection or create a new sharded collection. Please create the sharded collection first and use a different output mode or consider using an unsharded collection."
        } else {
            "Cannot use mapReduce to create a new sharded collection. Please create and shard the target collection before proceeding."
        };
        return err(INVALID_OPTIONS, why).map_err(|e: Err| e.inside(INTERNAL));
    }
    if to.coll.starts_with("system.") {
        return err(17385, format!("Can't output mapReduce results to special collection {}", to.coll));
    }
    if crate::storage::store::internal_db(to.db) {
        return err(if to.mode == Mode::Replace { 31321 } else { 31320 }, format!("Can't output mapReduce results to internal DB {}", to.db));
    }
    for act in ["insert", if to.mode == Mode::Replace { "remove" } else { "update" }] {
        cx.need(On::Ns(to.db, to.coll), act)?;
    }
    if opt_bool(cx.body, "bypassDocumentValidation", false) {
        cx.need(On::Ns(to.db, to.coll), "bypassDocumentValidation")?;
    }
    let ns = format!("{}.{}", to.db, to.coll);
    let far = cx.srv.reader().map(|e| listed(&**e, to.db, to.coll)).transpose()?.flatten();
    let far = far.is_some_and(|d| opt_str(&d, "type") == Some("view"));
    if far || find_any(&cx.srv.db, &cx.run, &ns)?.is_some_and(|c| c.is_view()) {
        return err(COMMAND_NOT_SUPPORTED_ON_VIEW, format!("Namespace {ns} is a view, not a collection"));
    }
    Ok(())
}
/// The stages that MongoDB makes of the scripts.
fn shown(map: &str, reduce: &str, finalize: Option<&str>) -> Vec<Vec<u8>> {
    let make = |name: &str, f: &dyn Fn(&mut Vec<u8>)| {
        let mut o = vec![];
        let d = o.begin();
        let s = o.begin_el(DOC, name.as_bytes());
        f(&mut o);
        o.end(s);
        o.end(d);
        o
    };
    let mut v = vec![
        make("$project", &|o| {
            let e = o.begin_el(DOC, b"emits");
            let j = o.begin_el(DOC, b"$_internalJsEmit");
            o.str("eval", map);
            o.str("this", "$$ROOT");
            o.end(j);
            o.end(e);
            o.bool("_id", false);
        }),
        make("$unwind", &|o| o.str("path", "$emits")),
        make("$group", &|o| {
            o.str("_id", "$emits.k");
            let e = o.begin_el(DOC, b"value");
            let j = o.begin_el(DOC, b"$_internalJsReduce");
            o.str("data", "$emits");
            o.str("eval", reduce);
            o.end(j);
            o.end(e);
            o.bool("$willBeMerged", false);
        }),
    ];
    v.extend(finalize.map(|f| {
        make("$project", &|o| {
            o.bool("_id", true);
            call(o, "value", f, EMPTY, |o| {
                o.str("0", "$_id");
                o.str("1", "$value");
            });
        })
    }));
    v
}
pub fn run(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let ns = format!("{}.{}", cx.db, cx.arg.as_str().unwrap_or(""));
    let (body, arg) = (cx.body, cx.arg);
    let mut job = open(cx, body, &arg, false)?;
    let mut all = vec![];
    let mut env = cx.srv.env(&mut cx.run, cx.db);
    job.agg.all(&mut env, &mut all).map_err(|e| e.during("MapReduce", &ns))?;
    if !job.inline {
        o.raw(job.result.t, b"result", &job.result.b);
        return Ok(());
    }
    let a = o.begin_el(ARRAY, b"results");
    for (i, d) in docs::docs(&all).enumerate() {
        o.raw(DOC, &idx(i), d);
        if o.len() > crate::types::bson::MAX_DOC {
            return err(BSON_OBJECT_TOO_LARGE, "BSONObj size: the results of an inline mapReduce exceed the maximum of 16793600 bytes. Use another output option.");
        }
    }
    o.end(a);
    Ok(())
}

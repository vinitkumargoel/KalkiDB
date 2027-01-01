//! $lookup: adds to each document those that it finds in another collection.
use crate::base::{err::*, work::{self, Mem}};
use crate::engine::join::{Asking, Join};
use crate::language::sort_key::values;
use crate::language::{args::{fields, path, variables}, expr::{self, Ex}, meta, query::{Cmp, M, P, Path, among}, rewrite::made};
use crate::types::bson::*;
use crate::pipeline::{agg::{self, Agg, nothing}, docs::{cut, each_doc}, elsewhere::{self, Given}, env::{Deep, Env}, memo::{MEMO, Memo, fickle}, parse::{At, In, named, nested}, stage::{Stage, far}, stages::{geonear::{self, GeoNear}, told}};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct Lookup {
    pub from: String,
    pub local: Option<Path>,
    pub foreign: Option<Path>,
    pub lets: Vec<(String, Ex)>,
    /// The values of variables that nothing in the pipeline reads. MongoDB works them out too, so they may fail.
    pub spare: Vec<Ex>,
    pub pipe: Vec<Stage>,
    pub to: Path,
    pub far: Option<Box<Given>>,
    /// At a router, unless the pipeline may answer the same question in another way. Copies of the stage share it.
    pub memo: Option<Arc<Mutex<Memo>>>,
}
/// Bytes up to which what a $lookup finds for one value is kept for others that ask for it.
const ANSWER: usize = 64 << 10;
/// The values of the localField that a $lookup looks for. Nothing there finds what has nothing or null.
pub(in crate::pipeline) fn local_values(doc: &[u8], local: &Path) -> Vec<V<'static>> {
    let mut v = vec![];
    values(&El { t: DOC, key: b"", v: doc }, &local.segs, &mut |x| match x.t {
        MISSING | UNDEF => {}
        _ => v.push(V::new(x.t, x.v)),
    });
    if v.is_empty() {
        v.push(V::null());
    }
    v
}
/// The names that stand after $$ in there.
fn named_in(b: &[u8], names: &mut std::collections::HashSet<String>) {
    let mut left = b;
    while let Some(i) = left.windows(2).position(|w| w == b"$$") {
        left = &left[i + 2..];
        let n = left.iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || !c.is_ascii()).count();
        names.insert(String::from_utf8_lossy(&left[..n]).into_owned());
    }
}
impl Lookup {
    fn spare(&self, doc: &[u8]) -> Res<()> {
        self.spare.iter().try_for_each(|e| e.run(doc).map(|_| ()))
    }
    /// Sets apart the variables that nothing reads.
    pub(in crate::pipeline) fn sort_out(&mut self) {
        let far = &self.far;
        let used = |n: &str| {
            let vars = [(n.to_string(), V::null())];
            let name = format!("$${n}");
            expr::binds(|| self.pipe.clone().iter_mut().for_each(|s| s.bind(&vars))) || far.as_ref().is_some_and(|f| f.pipe.iter().any(|s| s.windows(name.len()).any(|w| w == name.as_bytes())))
        };
        let read: Vec<bool> = if self.lets.len() <= 16 {
            self.lets.iter().map(|l| used(&l.0)).collect()
        } else {
            // all at once, where some inner variables of the same name may count as well
            let mut names = expr::wanted(|| self.pipe.clone().iter_mut().for_each(|s| s.bind(&[])));
            far.iter().flat_map(|f| &f.pipe).for_each(|s| named_in(s, &mut names));
            self.lets.iter().map(|l| names.contains(&l.0)).collect()
        };
        for (l, read) in std::mem::take(&mut self.lets).into_iter().zip(read) {
            if read { self.lets.push(l) } else { self.spare.push(l.1) }
        }
        self.spare.retain(|e| !matches!(e, Ex::Path(..) | Ex::Const(_)));
    }
    /// Does it find the same for every document?
    fn alone(&self) -> bool {
        self.far.is_none() && self.lets.is_empty() && self.local.is_none()
    }
    /// Has it no more to do than to look for a value of the document in a field of the others?
    fn plain(&self) -> bool {
        self.far.is_none() && self.lets.is_empty() && self.pipe.is_empty()
    }
    /// What it finds by _id.
    fn direct(&self, j: &mut Join, doc: &[u8], env: &mut Env) -> Res<Option<Vec<u8>>> {
        match (&self.local, &self.foreign) {
            (Some(local), Some(f)) if f.s == "_id" && self.plain() => {
                let elsewhere = env.elsewhere;
                j.direct(&Asking { dbname: env.dbname, from: &self.from, doc, local }, env.db, env.run, |ns| elsewhere.is_none_or(|e| e.whole(ns).is_ok()))
            }
            _ => Ok(None),
        }
    }
    /// What to keep the answer for this document under, if other documents may ask for the same.
    fn question(&self, j: &mut Join, doc: &[u8], env: &Env) -> Res<Option<Vec<u8>>> {
        match &self.local {
            Some(local) if self.plain() && self.foreign.is_some() => j.question(&Asking { dbname: env.dbname, from: &self.from, doc, local }, env.db, env.run),
            _ => Ok(None),
        }
    }
    /// The pipeline that finds the documents for this one, and under which key to keep them once all are there.
    fn open(&self, j: &mut Join, doc: &[u8], env: &mut Env) -> Res<(Agg, Option<Vec<u8>>)> {
        work::spend(200)?;
        self.spare(doc)?;
        if let Some(f) = &self.far {
            return self.open_far(f, doc, env);
        }
        let mut pipe = self.pipe.clone();
        if !self.lets.is_empty() {
            let vars = self.lets.iter().map(|(n, e)| Ok((n.clone(), e.run(doc)?))).collect::<Res<Vec<_>>>()?;
            if self.local.is_none()
                && let Some(a) = self.behind(j, &vars, env)?
            {
                return Ok((a, None));
            }
            pipe.iter_mut().for_each(|s| s.bind(&vars));
        }
        if let (Some(l), Some(f)) = (&self.local, &self.foreign) {
            let mut v = local_values(doc, l);
            let p = if v.len() == 1 && v[0].t != REGEX { P::Cmp(Cmp::Eq, v.pop().unwrap()) } else { among(v, vec![]) };
            // documents of the pipeline's own are there only after its first stage
            let at = pipe.first().is_some_and(Stage::source) as usize;
            pipe.insert(at, Stage::Match(M::Path(f.clone(), p)));
        }
        let mut a = j.watch(env, |e| e.run, |j, e| Agg::open(&mut Env { join: Some(j), ..e.again() }, Some(&self.from), pipe, None, &mut nothing))?;
        let mut known = j.wake();
        a.pipe.joins(&mut |j| known.next().into_iter().for_each(|k| *j = k));
        Ok((a, None))
    }
    /// The pipeline without its first stages, if those read no variables, over what they gave before. Like the whole of one that reads
    /// none, that is kept from the second time on.
    fn behind(&self, j: &mut Join, vars: &[(String, V<'static>)], env: &mut Env) -> Res<Option<Agg>> {
        if !j.holds(env.db, env.run)? && !j.again() {
            j.part(false);
            return Ok(None);
        }
        let mut pipe = self.pipe.clone();
        let from = j.watch(env, |e| e.run, |_, e| agg::unfolded(e, &self.from, &mut pipe))?;
        let n = pipe.iter_mut().position(|s| expr::binds(|| s.bind(vars))).unwrap_or(pipe.len());
        let Some(from) = from.filter(|_| n > 0) else {
            j.part(false);
            return Ok(None);
        };
        let mut rest = pipe.split_off(n);
        j.part(true);
        let all = match j.front() {
            Some(all) => all,
            None => {
                let mut o = vec![];
                j.watch(env, |e| e.run, |_, e| {
                    let mut a = Agg::open(e, Some(&from), pipe, None, &mut nothing)?;
                    while Join::fits(o.len())
                        && let Some(d) = a.next(e, 100)?
                    {
                        o.extend_from_slice(d);
                        a.took();
                    }
                    Ok(())
                })?;
                if Join::fits(o.len()) { j.keep_front(o) } else { j.never_keep() }
                let Some(all) = j.front().filter(|_| j.may_keep()) else {
                    j.part(false);
                    return Ok(None);
                };
                all
            }
        };
        // (the first of them has its variables already)
        rest.iter_mut().skip(1).for_each(|s| s.bind(vars));
        let mut a = Agg::over_kept(all, rest);
        let mut known = j.wake();
        a.pipe.joins(&mut |j| known.next().into_iter().for_each(|k| *j = k));
        Ok(Some(a))
    }
    /// The same at a router, which has the shards look.
    fn open_far(&self, f: &Given, doc: &[u8], env: &mut Env) -> Res<(Agg, Option<Vec<u8>>)> {
        let mut vars = f.vars.clone();
        for (n, e) in &self.lets {
            vars.push((n.clone(), e.run(doc)?));
        }
        let v = self.local.as_ref().map_or_else(Vec::new, |l| local_values(doc, l));
        let mut key = None;
        if let Some(m) = self.memo.as_ref().filter(|_| !work::varied()) {
            let k = crate::types::bson::doc(|o| {
                vars.iter().for_each(|(n, x)| o.raw(x.t, n.as_bytes(), &x.b));
                v.iter().for_each(|x| o.raw(x.t, b"", &x.b));
            });
            if let Some(d) = m.lock().unwrap().get(&k)? {
                return Ok((Agg::over(d, vec![]), None));
            }
            key = Some(k);
        }
        let mut pipe = f.pipe.clone();
        if let Some(f) = self.foreign.as_ref().filter(|_| !v.is_empty()) {
            let eq = |x: &V| crate::types::bson::doc(|o| o.doc(&f.s, &crate::types::bson::doc(|o| o.raw(x.t, b"$eq", &x.b))));
            let m = match &v[..] {
                [x] => eq(x),
                // a regular expression among them stands for itself
                v if v.iter().any(|x| x.t == REGEX) => crate::types::bson::doc(|o| o.raw(ARRAY, b"$or", &V::array(v.iter().map(|x| V::own(DOC, eq(x)))).b)),
                v => crate::types::bson::doc(|o| o.doc(&f.s, &crate::types::bson::doc(|o| o.raw(ARRAY, b"$in", &V::array(v.iter().map(|x| V::new(x.t, &x.b))).b)))),
            };
            pipe.insert(0, crate::types::bson::doc(|o| o.doc("$match", &m)));
        }
        Ok((elsewhere::open(env, &self.from, pipe, &vars, 0)?, key))
    }
    /// For an $unwind that follows: gives the document once with each that is found.
    pub(in crate::pipeline) fn each(&self, j: &mut Join, doc: &[u8], buf: &mut Vec<u8>, mem: &mut Mem, env: &mut Option<Env>, mut sink: impl FnMut(&[u8], &mut Option<Env>) -> Res<bool>) -> Res<bool> {
        let mut any = false;
        let small = j.cut(|names, o| cut(doc, names, &self.to, o));
        let (whole, doc) = (doc, small.as_deref().unwrap_or(doc));
        let mut one = |d: &[u8], env: &mut Option<Env>| {
            any = true;
            buf.clear();
            set_path(doc, &self.to.segs, Some(&El { t: DOC, key: b"", v: d }), buf);
            made(buf)?;
            sink(buf, env)
        };
        let direct = self.direct(j, whole, env.as_mut().unwrap())?;
        let question = if direct.is_some() { None } else { self.question(j, whole, env.as_ref().unwrap())? };
        let holds = |j: &mut Join, env: &mut Option<Env>| env.as_mut().map_or(Ok(false), |e| j.holds(e.db, e.run));
        if let Some(all) = direct.as_deref().or_else(|| question.as_ref().and_then(|q| j.answer(q))) {
            work::spend(8)?;
            for d in iter(all) {
                if !one(d.v, env)? {
                    return Ok(false);
                }
            }
        } else if self.alone() && holds(j, env)? {
            self.spare(whole)?;
            let all = j.take();
            for d in iter(all.as_deref().unwrap_or(EMPTY)) {
                if !one(d.v, env)? {
                    return Ok(false);
                }
            }
            j.give_back(all);
        } else if !self.look(j, whole, question, mem, env, one)? {
            return Ok(false);
        }
        if any {
            return Ok(true);
        }
        buf.clear();
        set_path(doc, &self.to.segs, Some(&El { t: ARRAY, key: b"", v: EMPTY }), buf);
        sink(buf, env)
    }
    /// Gives each document that is found while it looks, and keeps them all if they may be of use again: as the answer to the `question`,
    /// if there is one.
    fn look(&self, j: &mut Join, doc: &[u8], mut question: Option<Vec<u8>>, mem: &mut Mem, env: &mut Option<Env>, mut one: impl FnMut(&[u8], &mut Option<Env>) -> Res<bool>) -> Res<bool> {
        let (mut a, key) = self.open(j, doc, env.as_mut().unwrap())?;
        let mut told = key.map(|k| (k, vec![]));
        // for a single document nothing more is held than that needs
        let mut all = (question.is_some() || self.alone() && j.again()).then(|| (EMPTY[..4].to_vec(), 0));
        let mut size = 0;
        loop {
            // what comes after this stage waits for it, but does not lie in it
            let deep = Deep::enter()?;
            let Some(d) = j.watch(env.as_mut().unwrap(), |e| e.run, |_, e| a.next(e, 100))? else { break };
            drop(deep);
            size += d.len() + 8;
            if question.is_some() && size > ANSWER {
                (all, question) = (None, None);
            }
            if !Join::fits(size) {
                all = None;
                j.never_keep();
            }
            if let Some((v, n)) = &mut all {
                v.raw(DOC, &idx(*n), d);
                *n += 1;
            }
            told = told.filter(|(_, v)| v.len() + d.len() <= MEMO);
            if let Some((_, v)) = &mut told {
                v.extend_from_slice(d);
                mem.set(v.len())?;
            }
            if !one(d, env)? {
                return Ok(false);
            }
            a.took();
        }
        j.rest(a.joins());
        if let Some((mut v, _)) = all {
            v.end(0);
            match question {
                Some(q) => {
                    let e = env.as_ref().unwrap();
                    j.learn(q, &v, e.db, e.run)?;
                }
                None => j.keep(v),
            }
        }
        mem.set(0)?;
        if let Some((k, v)) = told {
            self.keep(k, &v);
        }
        Ok(true)
    }
    fn keep(&self, key: Vec<u8>, docs: &[u8]) {
        if let Some(m) = self.memo.as_ref().filter(|_| !work::varied()) {
            m.lock().unwrap().keep(key, docs);
        }
    }
    pub(in crate::pipeline) fn find<'j>(&self, j: &'j mut Join, doc: &[u8], env: &mut Env) -> Res<V<'j>> {
        let _deep = Deep::enter()?;
        if self.alone() && j.holds(env.db, env.run)? {
            self.spare(doc)?;
            return Ok(V { t: ARRAY, b: Bytes::Borrowed(j.kept()) });
        }
        if let Some(a) = self.direct(j, doc, env)? {
            return Ok(V::own(ARRAY, a));
        }
        let question = self.question(j, doc, env)?;
        // (asked twice, for the borrow checker does not see that the first answer is not kept)
        if let Some(q) = question.as_ref().filter(|q| j.answer(q).is_some()) {
            work::spend(8)?;
            return Ok(V { t: ARRAY, b: Bytes::Borrowed(j.answer(q).unwrap_or(EMPTY)) });
        }
        let (mut a, key) = self.open(j, doc, env)?;
        let mut o = vec![];
        j.watch(env, |e| e.run, |_, e| a.all(e, &mut o))?;
        j.rest(a.joins());
        if let Some(k) = key {
            self.keep(k, &o);
        }
        let mut arr = Vec::with_capacity(o.len() + 16);
        let d = arr.begin();
        each_doc(&o, |i, x| arr.raw(DOC, &idx(i), x));
        arr.end(d);
        work::large(arr.len())?;
        if let Some(q) = question.filter(|_| arr.len() <= ANSWER) {
            j.learn(q, &arr, env.db, env.run)?;
        }
        if self.alone() && j.may_keep() && Join::fits(arr.capacity()) {
            return Ok(V { t: ARRAY, b: j.keep_or_give(arr) });
        }
        Ok(V::own(ARRAY, arr))
    }
}
pub(in crate::pipeline) fn lookup(e: &El, at: &At) -> Res<Stage> {
    const NAME: &str = "$lookup";
    if e.t != DOC {
        return err(PARSE, format!("the {NAME} stage specification must be an object, but found {}", type_name(e.t)));
    }
    let d = e.v;
    fields(NAME, d, &[("from", "t"), ("as", "s!"), ("localField", "s"), ("foreignField", "s"), ("let", "o"), ("pipeline", "t")])?;
    let from = match get(d, b"from") {
        None => None,
        Some(f) if f.t == DOC => {
            fields("from", f.v, &[("db", "s"), ("coll", "s")])?;
            let part = |k| opt_str(f.v, k).unwrap_or("");
            return err(PARSE, format!("{NAME} with syntax {{from: {{db:<>, coll:<>}},..}} is not supported for db: {} and coll: {}", part("db"), part("coll")));
        }
        Some(f) => match f.as_str() {
            Some(s) => Some(named(NAME, s, at)?),
            None => return err(PARSE, format!("{NAME} 'from' field must be a string or an object, but found {}", type_name(f.t))),
        },
    };
    let to = path(opt_str(d, "as").unwrap_or(""))?;
    let part = |k| opt_str(d, k).filter(|s| !s.is_empty()).map(path).transpose();
    let (local, foreign) = (part("localField")?, part("foreignField")?);
    let given = get(d, b"pipeline");
    if from.is_none() && given.is_none() {
        return err(PARSE, "must specify 'pipeline' when 'from' is empty");
    }
    match &given {
        None if local.is_none() || foreign.is_none() => return err(PARSE, "$lookup requires either 'pipeline' or both 'localField' and 'foreignField' to be specified"),
        None if get(d, b"let").is_some() => return err(PARSE, "$lookup with a 'let' argument must also specify 'pipeline'"),
        Some(_) if local.is_some() != foreign.is_some() => return err(PARSE, "$lookup requires both or neither of 'localField' and 'foreignField' to be specified"),
        _ => {}
    }
    let lets = expr::ignored(|| variables(get(d, b"let")))?;
    // it is worked out for each document, so an error in a constant part shows only then
    let inner = |p| expr::giving(lets.iter().map(|l| &l.0[..]), || expr::ignored(|| nested(NAME, &p, from, at, In::Lookup)));
    let ((mut pipe, _), asked) = given.map_or(Ok(((vec![], 0), 0)), |p| meta::asking(|| inner(p)))?;
    if local.is_some() && pipe.first().is_some_and(|s| s.step::<GeoNear>().is_some()) {
        return err(40603, geonear::LATE); // the match on foreignField goes before it
    }
    if local.is_some() && pipe.first().is_some_and(|s| s.step::<crate::pipeline::stages::search::Search>().is_some()) {
        return bad("$lookup can't have localField and foreignField with a search in its pipeline: match with let and $expr behind the search");
    }
    told::place(&mut pipe, asked);
    let far = far(given);
    let memo = far.as_ref().filter(|_| !given.is_some_and(|p| fickle(p.v))).map(|_| Default::default());
    let mut l = Lookup { from: from.unwrap_or("").into(), local, foreign, lets, spare: vec![], pipe, to, far, memo };
    l.sort_out();
    Ok(Stage::Lookup(Box::new(l)))
}

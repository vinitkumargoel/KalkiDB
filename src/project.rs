//! Projections: find's, $project, $addFields and $unset.
use crate::bson::*;
use crate::err::*;
use crate::expr::{self, Ctx, Ex};
use crate::query::{self, M, key_str};
use crate::work;

#[derive(Debug, Clone)]
enum Child {
    Keep,
    Drop,
    Sub(Node),
    Expr(Ex),
    Slice(i64, Option<i64>),
    Elem(M),
    First, // a.$
}
type Node = Vec<(Box<[u8]>, Child)>;
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Include,
    Exclude,
    Add,
}
#[derive(Debug, Clone)]
pub struct Proj {
    mode: Mode,
    n: Node,
    /// `a.$`: the array path whose matched item is kept
    first: Option<String>,
}

fn put(n: &mut Node, path: &str, c: Child) -> Res<()> {
    if path.len() > 400 && path.split('.').count() > 200 {
        return err(15, "FieldPath is too deep");
    }
    let (s, rest) = path.split_once('.').map_or((path, None), |(a, b)| (a, Some(b)));
    if s.is_empty() || rest == Some("") {
        return err(40353, "FieldPath must not end with a '.'.");
    }
    let clash = || err(31249, format!("Path collision at {path}"));
    work::spend(1 + n.len() / 4)?;
    let i = n.iter().position(|x| *x.0 == *s.as_bytes());
    match (i, rest) {
        (None, None) => n.push((s.as_bytes().into(), c)),
        (Some(_), None) => return clash(),
        (None, Some(r)) => {
            let mut sub = vec![];
            put(&mut sub, r, c)?;
            n.push((s.as_bytes().into(), Child::Sub(sub)));
        }
        (Some(i), Some(r)) => match &mut n[i].1 {
            Child::Sub(sub) => put(sub, r, c)?,
            _ => return clash(),
        },
    }
    Ok(())
}

impl Proj {
    pub fn add_fields(d: &El) -> Res<Proj> {
        if d.t != DOC {
            return err(40272, format!("$addFields specification stage must be an object, got {}", type_name(d.t)));
        }
        let mut n = vec![];
        fn go(d: &[u8], pre: &str, n: &mut Node) -> Res<()> {
            for e in iter(d) {
                let p = format!("{pre}{}", key_str(e.key)?);
                if e.t == DOC && !is_empty(e.v) && !iter(e.v).next().unwrap().key.starts_with(b"$") {
                    go(e.v, &format!("{p}."), n)?;
                } else {
                    put(n, &p, Child::Expr(expr::parse(&e)?))?;
                }
            }
            Ok(())
        }
        go(d.v, "", &mut n)?;
        Ok(Proj { mode: Mode::Add, n, first: None })
    }
    pub fn unset(e: &El) -> Res<Proj> {
        let mut n = vec![];
        let one = [*e];
        let v: Vec<El> = if e.t == ARRAY { iter(e.v).collect() } else { one.to_vec() };
        for x in v {
            match x.as_str() {
                Some(s) => put(&mut n, s, Child::Drop)?,
                None => return err(31002, "$unset specification must be a string or an array containing only string values"),
            }
        }
        Ok(Proj { mode: Mode::Exclude, n, first: None })
    }
    /// `find` allows $slice, $elemMatch and positional projections.
    pub fn parse(d: &[u8], find: bool) -> Res<Proj> {
        if is_empty(d) && !find {
            return err(51272, "Invalid $project :: caused by :: projection specification must have at least one field");
        }
        let mut n = vec![];
        let (mut inc, mut exc, mut id, mut first, mut computed) = (None::<String>, None::<String>, None, None, false);
        #[allow(clippy::too_many_arguments)]
        fn go(d: &[u8], pre: &str, find: bool, n: &mut Node, inc: &mut Option<String>, exc: &mut Option<String>, id: &mut Option<bool>, first: &mut Option<String>, computed: &mut bool) -> Res<()> {
            for e in iter(d) {
                let k = key_str(e.key)?;
                let p = format!("{pre}{k}");
                if k.starts_with('$') {
                    return err(16410, format!("FieldPath field names may not start with '$'. Consider using $getField or $setField. Field: {k}"));
                }
                if e.is_num() || e.t == BOOL {
                    let yes = e.truthy();
                    if p == "_id" {
                        *id = Some(yes);
                        continue;
                    }
                    if let (true, Some(a)) = (find, p.strip_suffix(".$")) {
                        *first = Some(a.into());
                        inc.get_or_insert(p.clone());
                        put(n, a, Child::First)?;
                        continue;
                    }
                    let other = if yes { &exc } else { &inc };
                    if other.is_some() || !yes && *computed && !find {
                        return err(if yes { 31253 } else { 31254 }, format!("Cannot do {} on field {p} in {} projection", if yes { "inclusion" } else { "exclusion" }, if yes { "exclusion" } else { "inclusion" }));
                    }
                    if yes { &mut *inc } else { &mut *exc }.get_or_insert(p.clone());
                    put(n, &p, if yes { Child::Keep } else { Child::Drop })?;
                    continue;
                }
                if e.t == DOC && !is_empty(e.v) {
                    let f = iter(e.v).next().unwrap();
                    if find && f.key == b"$slice" && (f.t != ARRAY || iter(f.v).next().is_some_and(|x| x.is_num())) {
                        let c = match (f.as_i64(), f.t) {
                            (Some(i), _) => Child::Slice(i, None),
                            (_, ARRAY) => {
                                let v: Vec<i64> = iter(f.v).filter_map(|x| x.as_i64()).collect();
                                if v.len() != 2 || v[1] <= 0 {
                                    return err(28724, "$slice limit must be positive");
                                }
                                Child::Slice(v[0], Some(v[1]))
                            }
                            _ => return err(28667, "Invalid $slice syntax. The given syntax did not match the find() syntax"),
                        };
                        put(n, &p, c)?;
                        continue;
                    }
                    if find && f.key == b"$elemMatch" {
                        let m = query::item(&if f.t == DOC { f } else { return err(31274, "elemMatch: Invalid argument, object required") })?;
                        inc.get_or_insert(p.clone());
                        put(n, &p, Child::Elem(m))?;
                        continue;
                    }
                    if !f.key.starts_with(b"$") {
                        go(e.v, &format!("{p}."), find, n, inc, exc, id, first, computed)?;
                        continue;
                    }
                }
                if let Some(x) = &exc {
                    return err(31252, format!("Cannot use an expression {p} in exclusion projection with {x}"));
                }
                *computed = true;
                put(n, &p, Child::Expr(expr::parse(&e)?))?;
            }
            Ok(())
        }
        go(d, "", find, &mut n, &mut inc, &mut exc, &mut id, &mut first, &mut computed)?;
        let slices = n.iter().any(|x| matches!(x.1, Child::Slice(..)));
        let mode = if inc.is_some() || computed || exc.is_none() && id == Some(true) && !slices { Mode::Include } else { Mode::Exclude };
        let has_id = n.iter().any(|x| &*x.0 == b"_id");
        match mode {
            Mode::Include if id != Some(false) && !has_id => n.insert(0, (b"_id"[..].into(), Child::Keep)),
            Mode::Exclude if id == Some(false) => n.push((b"_id"[..].into(), Child::Drop)),
            _ => {}
        }
        Ok(Proj { mode, n, first })
    }
    /// Projects doc into o as a complete document. `m` is the query, for positional projections.
    pub fn apply(&self, doc: &[u8], m: &M, o: &mut Vec<u8>) -> Res<()> {
        let at = match &self.first {
            Some(p) => match m.position(doc, p) {
                Some(i) => i,
                None if get_path(doc, p.as_bytes()).is_some_and(|a| a.t == ARRAY) => {
                    return err(51246, "Executor error during find command :: caused by :: positional operator '.$' couldn't find a matching element in the array");
                }
                None => 0,
            },
            None => 0,
        };
        let from = o.len();
        self.node(&self.n, doc, &Ctx::new(doc), at, o)?;
        if too_deep(&o[from..]) {
            return err(15, "the projection makes a document that is nested too deeply");
        }
        work::check()
    }
    fn node(&self, n: &Node, doc: &[u8], c: &Ctx, at: usize, o: &mut Vec<u8>) -> Res<()> {
        let start = o.begin();
        let mut left = n.len();
        for e in iter(doc) {
            if left == 0 && self.mode == Mode::Include {
                break;
            }
            if n.len() > 16 {
                work::spend(n.len() / 8)?;
            }
            let Some((_, ch)) = n.iter().find(|x| *x.0 == *e.key) else {
                if self.mode != Mode::Include {
                    o.el(&e);
                }
                continue;
            };
            left = left.saturating_sub(1); // a name can be there twice
            match ch {
                Child::Keep => o.el(&e),
                Child::Drop => {}
                Child::Expr(x) => {
                    if self.mode == Mode::Add || &*e.key == b"_id" {
                        let v = x.eval(c)?;
                        if v.t != MISSING {
                            o.raw(v.t, e.key, &v.b);
                        }
                    }
                }
                Child::Sub(s) => {
                    let len = o.len();
                    o.raw(e.t, e.key, &[]);
                    if !self.sub(s, &e, c, at, len, o)? {
                        o.truncate(len);
                    }
                }
                Child::Slice(a, b) => {
                    if e.t != ARRAY {
                        o.el(&e);
                        continue;
                    }
                    let len = iter(e.v).count() as i64;
                    let (skip, n) = match b {
                        None if *a < 0 => ((len + a).max(0), len),
                        None => (0, *a),
                        Some(n) => (if *a < 0 { (len + a).max(0) } else { *a }, *n),
                    };
                    o.raw(ARRAY, e.key, &V::array(iter(e.v).skip(skip as usize).take(n as usize).map(V::of)).b);
                }
                Child::Elem(_) => {}
                Child::First => {
                    if e.t == ARRAY {
                        o.raw(ARRAY, e.key, &V::array(iter(e.v).skip(at).take(1).map(V::of)).b);
                    } else {
                        o.el(&e);
                    }
                }
            }
        }
        // computed fields that were not already there
        for (k, ch) in n {
            if !matches!(ch, Child::Keep | Child::Drop) {
                work::spend(4 + doc.len() / 256)?;
            }
            match ch {
                Child::Expr(x) if &**k != b"_id" && self.mode == Mode::Include || matches!(ch, Child::Expr(_)) && get(doc, k).is_none() => {
                    let v = x.eval(c)?;
                    if v.t != MISSING {
                        o.raw(v.t, k, &v.b);
                    }
                }
                Child::Elem(m) => {
                    if let Some(e) = get(doc, k)
                        && e.t == ARRAY
                        && let Some(x) = iter(e.v).find(|x| m.matches_value(x))
                    {
                        o.raw(ARRAY, k, &V::array([V::of(x)]).b);
                    }
                }
                Child::Sub(s) if computes(s) && get(doc, k).is_none() => {
                    o.raw(DOC, k, &[]);
                    self.node(s, EMPTY, c, at, o)?;
                }
                _ => {}
            }
        }
        o.end(start);
        Ok(())
    }
    /// Writes the value of a field that has rules below it. False when nothing is left of it.
    fn sub(&self, s: &Node, e: &El, c: &Ctx, at: usize, tag: usize, o: &mut Vec<u8>) -> Res<bool> {
        match e.t {
            DOC => self.node(s, e.v, c, at, o)?,
            ARRAY => {
                let a = o.begin();
                let mut i = 0;
                for x in iter(e.v) {
                    let len = o.len();
                    o.raw(x.t, &idx(i), &[]);
                    if self.sub(s, &x, c, at, len, o)? {
                        i += 1;
                    } else {
                        o.truncate(len);
                    }
                }
                o.end(a);
            }
            _ if self.mode != Mode::Exclude && computes(s) => {
                // a plain value makes way for the computed document
                o[tag] = DOC;
                self.node(s, EMPTY, c, at, o)?;
            }
            _ if self.mode == Mode::Exclude => o.extend_from_slice(e.v),
            _ => return Ok(false),
        }
        Ok(true)
    }
    /// The top-level-or-dotted fields this reads, when an index could supply them all; None otherwise.
    pub fn covered_fields(&self) -> Option<Vec<String>> {
        if self.mode != Mode::Include {
            return None;
        }
        self.n.iter().map(|(k, c)| if matches!(c, Child::Keep) { String::from_utf8(k.to_vec()).ok() } else { None }).collect()
    }
    /// Fields an inclusion (computed fields included) reads.
    pub fn deps(&self, out: &mut Vec<String>) -> bool {
        fn go(n: &Node, pre: &str, out: &mut Vec<String>) -> bool {
            n.iter().all(|(k, c)| {
                let p = format!("{pre}{}", String::from_utf8_lossy(k));
                match c {
                    Child::Keep => {
                        out.push(p);
                        true
                    }
                    Child::Expr(x) => x.deps(out),
                    Child::Sub(s) => go(s, &format!("{p}."), out),
                    _ => false,
                }
            })
        }
        self.mode == Mode::Include && go(&self.n, "", out)
    }
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        fn go(n: &mut Node, vars: &[(String, V<'static>)]) {
            for (_, c) in n {
                match c {
                    Child::Expr(x) => x.bind(vars),
                    Child::Sub(s) => go(s, vars),
                    _ => {}
                }
            }
        }
        go(&mut self.n, vars);
    }
}
fn computes(n: &Node) -> bool {
    n.iter().any(|(_, c)| match c {
        Child::Expr(_) => true,
        Child::Sub(s) => computes(s),
        _ => false,
    })
}

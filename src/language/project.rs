//! Projections: find's, $project, $addFields and $unset.
use crate::types::show;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, Ctx, Ex};
use crate::language::query::meet;
use crate::language::query::{self, M};
use crate::base::work;
use std::collections::{HashMap, HashSet};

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
/// Where a positional projection's item is: None when no array waits for it, Some(None) when the filter found none.
type At = Option<Option<usize>>;
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mode {
    Include,
    Exclude,
    Add,
}
/// What a projection does with a field of the document itself.
pub enum Top<'a> {
    Keep,
    Drop,
    Compute(&'a Ex),
}
#[derive(Debug, Clone)]
pub struct Proj {
    mode: Mode,
    n: Node,
    /// There is a `a.$`: the first array on that path keeps only the item that matched.
    pub first: bool,
    /// Computed fields that come last even if the document has them, see move_last.
    last: Vec<Box<[u8]>>,
    places: Places,
    /// See keep_places.
    leaves: bool,
    /// What it takes out is for nobody to see, so a field whose own name has dots and reads like the path goes too.
    whole: bool,
    /// The filters behind it of which a part stands in front of it already.
    pub led: Vec<String>,
}
/// What becomes of the places of fields without a value, see `holes`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Places {
    /// Nothing before it has kept one, and nothing after it could use one.
    None,
    Keep,
    /// It takes them all out, for it is the last that sets a field which an earlier one may have taken away.
    Fill,
}
/// Has projections that follow each other, with nothing between them that makes other documents, keep the places of fields that a
/// later one sets again. Each comes with whether the documents are changed by something else before it: a field that is only left out
/// loses its place in documents that are as they were stored, and keeps it in others.
pub fn keep_places(all: &mut [(bool, &mut Proj)]) {
    let (mut last, mut gone, mut changed) = (0, HashSet::new(), false);
    for (i, (other, p)) in all.iter_mut().enumerate() {
        changed |= *other;
        p.leaves = changed;
        let mut paths = vec![];
        p.computed(&mut paths);
        let mut tops: HashSet<Box<[u8]>> = paths.iter().map(|p| p.split('.').next().unwrap_or_default().as_bytes().into()).collect();
        if tops.iter().any(|t| gone.contains(t)) {
            last = i;
        }
        if changed && p.mode == Mode::Exclude {
            tops.extend(p.n.iter().map(|x| x.0.clone()));
        }
        changed |= !paths.is_empty();
        gone.extend(tops);
    }
    if last > 0 {
        all[..last].iter_mut().for_each(|p| p.1.places = Places::Keep);
        all[last].1.places = Places::Fill;
    }
}

fn put(n: &mut Node, path: &str, c: Child) -> Res<()> {
    names(path)?;
    let (whole, mut n, mut p) = (path, n, path);
    let c = loop {
        let (s, rest) = p.split_once('.').map_or((p, None), |(a, b)| (a, Some(b)));
        work::spend(1 + n.len() / 4)?;
        let i = n.iter().position(|x| *x.0 == *s.as_bytes());
        match (i, rest) {
            (None, None) => break c,
            (Some(_), None) => return err(31250, format!("Path collision at {whole}")),
            (None, Some(_)) => n.push((s.as_bytes().into(), Child::Sub(vec![]))),
            _ => {}
        }
        let i = i.unwrap_or(n.len() - 1);
        let Child::Sub(sub) = &mut n[i].1 else {
            return err(31249, format!("Path collision at {whole} remaining portion {}", whole.split_once('.').map_or("", |x| x.1)));
        };
        (n, p) = (sub, rest.unwrap_or(""));
    };
    n.push((p.as_bytes().into(), c));
    Ok(())
}
/// Says that an error is about a stage's argument.
fn invalid(stage: &str, mut e: Err) -> Err {
    // what documents carry is looked at when the whole pipeline is known
    if !matches!(e.code, 40218 | 6347902 | 10071200) && !e.msg.ends_with(crate::language::meta::UNSORTED) {
        e.msg.insert_str(0, &format!("Invalid {stage} :: caused by :: "));
    }
    e
}
/// Collects the paths $addFields sets, with their values.
fn added<'a>(d: &'a [u8], pre: &str, whole: &El, out: &mut Vec<(String, El<'a>)>) -> Res<()> {
    for e in iter(d) {
        let k = key_str(e.key)?;
        let nested = !pre.is_empty();
        if nested && k.contains('.') {
            return err(40183, format!("cannot use dotted field name '{k}' in a sub object: {}", show::json(&El { key: b"", ..*whole })));
        }
        let p = format!("{pre}{k}");
        names(&p)?;
        let fields = if e.t == DOC { iter(e.v).count() } else { 0 };
        let computes = fields > 0 && iter(e.v).any(|x| x.key.starts_with(b"$"));
        if computes && fields > 1 {
            let of = |e: &El| show::json(&El { key: b"", ..*e });
            return err(40181, format!("an expression specification must contain exactly one field, the name of the expression. Found {fields} fields in {}, while parsing object {}", of(&e), of(whole)));
        }
        if fields > 0 && !computes {
            added(e.v, &format!("{p}."), whole, out)?;
            continue;
        }
        work::spend(1 + out.len() / 8)?;
        if let Some((q, _)) = out.iter().find(|(q, _)| meet(&p, q)) {
            let whole = show::json(&El { key: b"", ..*whole });
            return err(40176, format!("specification contains two conflicting paths. Cannot specify both '{p}' and '{q}': {whole}"));
        }
        out.push((p, e));
    }
    Ok(())
}
/// What is said about names that cannot be in a path.
pub const USE: &str = "Consider using $getField or $setField for a field path with '.' or '$'. :: caused by :: FieldPath field names may not";
/// Refuses a `$` in the middle of a path, which only projections have an answer of their own for.
fn positional(path: &str) -> Res<()> {
    if path.contains(".$.") {
        return err(
            31394,
            "As of 4.4, it's illegal to specify positional operator in the middle of a path.Positional projection may only be used at the end, for example: a.b.$. If the query previously used a form like a.b.$.d, remove the parts following the '$' and the results will be equivalent.",
        );
    }
    Ok(())
}
/// Checks the names in a path.
pub fn names(path: &str) -> Res<()> {
    if path.is_empty() {
        return err(40352, "FieldPath cannot be constructed with empty string");
    }
    if path.ends_with('.') {
        return err(40353, "FieldPath must not end with a '.'.");
    }
    if path.len() > 400 && path.split('.').count() > 200 {
        return err(OVERFLOW, "FieldPath is too long");
    }
    match path.split('.').find(|s| s.is_empty() || expr::bad_dollar(s) || s.contains('\0')) {
        Some("") => err(15998, format!("{USE} be empty strings.")),
        Some(s) if s.contains('\0') => err(16411, format!("{USE} contain '{s}'.")),
        Some(s) => err(16410, format!("{USE} start with '$', given '{s}'.")),
        None => Ok(()),
    }
}

/// A projection while it is read: what kinds of rules it has so far.
#[derive(Default)]
struct Spec {
    n: Node,
    find: bool,
    including: bool,
    excluding: bool,
    id: Option<bool>,
    first: bool,
    elem: bool,
    slice: bool,
    /// $meta goes with either kind.
    meta: bool,
}
impl Spec {
    fn doc(&mut self, d: &[u8], pre: &str) -> Res<()> {
        for e in iter(d) {
            let k = key_str(e.key)?;
            let p = format!("{pre}{k}");
            if self.find || !p.ends_with(".$") {
                positional(&p)?;
            }
            if self.find
                && let Some(path) = p.strip_suffix(".$").filter(|_| k.len() > 1)
            {
                self.first(&e, k, path)?;
                continue;
            }
            if !self.find && k.ends_with(".$") {
                return err(31324, "Cannot use positional projection in aggregation projection");
            }
            names(k)?;
            match e.t {
                DOC => self.rule(&e, k, &p)?,
                BOOL => self.plain(&e, k, &p)?,
                _ if e.is_num() => self.plain(&e, k, &p)?,
                _ if self.excluding => return err(31310, format!("Cannot use an expression {k}: {} in an exclusion projection", show::json(&e))),
                _ => {
                    self.including = true;
                    self.put(k, &p, Child::Expr(expr::parse(&e)?))?;
                }
            }
        }
        Ok(())
    }
    /// Refuses rules below a path that has one of its own, and with `whole` also a rule for all of a path that has some below.
    fn free(&self, k: &str, p: &str, whole: bool) -> Res<()> {
        let mut n = &self.n;
        let mut segs = p.split('.').peekable();
        while let Some(s) = segs.next() {
            match n.iter().find(|x| *x.0 == *s.as_bytes()) {
                None => return Ok(()),
                Some((_, Child::Sub(sub))) if !whole || segs.peek().is_some() => n = sub,
                Some(_) if segs.peek().is_none() => return err(31250, format!("Path collision at {k}")),
                Some(_) => return err(31249, format!("Path collision at {k} remaining portion {}", segs.collect::<Vec<_>>().join("."))),
            }
        }
        Ok(())
    }
    /// Messages name the path as far as the document it stands in gives it.
    fn put(&mut self, k: &str, p: &str, c: Child) -> Res<()> {
        put(&mut self.n, p, c).map_err(|mut e| {
            e.msg = if e.code == 31250 {
                format!("Path collision at {k}")
            } else if e.code == 31249 {
                let own = if k.len() < p.len() { p.split_once('.').map_or("", |x| x.1) } else { k.split_once('.').map_or("", |x| x.1) };
                format!("Path collision at {k} remaining portion {own}")
            } else {
                e.msg
            };
            e
        })
    }
    fn plain(&mut self, e: &El, k: &str, p: &str) -> Res<()> {
        let yes = e.truthy();
        if p == "_id" {
            self.id = Some(yes);
        } else {
            if if yes { self.excluding } else { self.including } {
                // two rules for one path are the first thing that is wrong
                self.free(k, p, true)?;
            }
            self.mode(yes, k)?;
        }
        self.put(k, p, if yes { Child::Keep } else { Child::Drop })
    }
    fn mode(&mut self, yes: bool, k: &str) -> Res<()> {
        let (code, what, other) = if yes { (31253, "inclusion", "exclusion") } else { (31254, "exclusion", "inclusion") };
        if if yes { self.excluding } else { self.including } {
            return err(code, format!("Cannot do {what} on field {k} in {other} projection"));
        }
        *if yes { &mut self.including } else { &mut self.excluding } = true;
        Ok(())
    }
    /// `path.$`
    fn first(&mut self, e: &El, k: &str, path: &str) -> Res<()> {
        if path.is_empty() {
            return err(5392900, format!("Projection on field {k} is invalid"));
        }
        match e.t {
            DOC => return err(31271, "positional projection cannot be used with an expression or sub object"),
            BOOL => {}
            _ if !e.is_num() => return err(31308, "positional projection cannot be used with a literal"),
            _ => {}
        }
        if !e.truthy() {
            return err(31395, "positional projection cannot be used with exclusion");
        }
        self.mode(true, k)?;
        if self.first {
            return err(31276, "Cannot specify more than one positional projection per query.");
        }
        if self.elem {
            return err(31256, "Cannot specify positional operator and $elemMatch.");
        }
        self.first = true;
        self.put(k.strip_suffix(".$").unwrap_or(k), path, Child::First)
    }
    /// A document: rules for the fields below, or one operator.
    fn rule(&mut self, e: &El, k: &str, p: &str) -> Res<()> {
        let mut it = iter(e.v);
        let Some(f) = it.next() else { return err(51270, format!("Invalid empty sub-projection: {k}")) };
        if !f.key.starts_with(b"$") || it.next().is_some() {
            self.free(k, p, false)?;
            return self.doc(e.v, &format!("{p}."));
        }
        // the parts of a reference to a document are fields, not operators
        if matches!(f.key, b"$ref" | b"$id" | b"$db") {
            return self.doc(e.v, &format!("{p}."));
        }
        if self.find && f.key == b"$slice" {
            return self.slice(e, &f, k, p);
        }
        if self.find && f.key == b"$elemMatch" {
            if p.contains('.') {
                return err(31275, "Cannot use $elemMatch projection on a nested field.");
            }
            if f.t != DOC {
                return err(31274, format!("elemMatch: Invalid argument, object required, but got {}", type_name(f.t)));
            }
            if self.first {
                return err(31255, "Cannot specify positional operator and $elemMatch.");
            }
            self.elem = true;
            return self.put(k, p, Child::Elem(query::elem_shown(&f)?));
        }
        if f.key == b"$elemMatch" {
            return err(INVALID_PIPELINE_OPERATOR, "Cannot use $elemMatch in this context");
        }
        let name = key_str(f.key)?;
        if name == "$meta" {
            self.meta = true;
        } else if self.excluding {
            return err(31252, "Cannot use expression other than $meta in exclusion projection");
        } else {
            self.including = true;
        }
        let x = expr::parse(e).or_else(|e| if e.code == INVALID_PIPELINE_OPERATOR && e.msg == format!("Unrecognized expression '{name}'") { err(31325, format!("Unknown expression {name}")) } else { Err(e) })?;
        self.put(k, p, Child::Expr(x))
    }
    fn slice(&mut self, e: &El, f: &El, k: &str, p: &str) -> Res<()> {
        // doubles lose their fraction and what does not fit becomes the nearest number that does
        let int = |x: &El| {
            if x.is_int() {
                x.as_i64().unwrap_or(0)
            } else if x.t == DEC {
                x.as_f64().round_ties_even() as i64
            } else {
                x.as_f64() as i64
            }
        };
        let args: Vec<El> = f.items().collect();
        let c = match (f.t, &args[..]) {
            _ if f.is_num() => Ok(Child::Slice(int(f), None)),
            (ARRAY, [skip, n]) if skip.is_num() && n.is_num() && int(n) > 0 => Ok(Child::Slice(int(skip), Some(int(n)))),
            (ARRAY, [_, n]) if !n.is_num() => Err(format!("Location31258: $slice expects the limit argument to be a number, got {}", type_name(n.t))),
            (ARRAY, [_, _]) => Err("Location28724: $slice limit must be positive".into()),
            (ARRAY, _) => Err("Location31272: $slice array argument should be of form [skip, limit]".into()),
            _ => Err("Location31273: $slice only supports numbers and [skip, limit] arrays".into()),
        };
        let why = match c {
            Ok(c) => match self.put(k, p, c) {
                Ok(()) => {
                    self.slice = true;
                    return Ok(());
                }
                Err(x) => format!("Location{}: {}", x.code, x.msg),
            },
            Err(m) => m,
        };
        // not find's $slice, so the aggregation operator's
        let n = if f.t == ARRAY { args.len() } else { 1 };
        let both = |code, m: &str| {
            err::<Ex>(
                code,
                format!(
                    "Invalid $slice syntax. The given syntax {} did not match the find() syntax because :: {why} :: The given syntax did not match the expression $slice syntax. :: caused by :: {m}",
                    show::json(&El { key: b"", ..*e })
                ),
            )
        };
        if !(2..=3).contains(&n) {
            return both(28667, &format!("Expression $slice takes at least 2 arguments, and at most 3, but {n} were passed in.")).map(drop);
        }
        let x = expr::parse(e).or_else(|e| both(e.code, &e.msg))?;
        if let Some(a) = args.first().filter(|a| !matches!(a.t, DOC | ARRAY | NULL | UNDEF) && !a.as_str().is_some_and(|s| s.starts_with('$'))) {
            return err(28724, format!("First argument to $slice must be an array, but is of type: {}", type_name(a.t)));
        }
        if self.excluding {
            return err(31252, "Cannot use expression other than $meta in exclusion projection");
        }
        self.including = true;
        self.put(k, p, Child::Expr(x))
    }
}

impl Proj {
    /// `stage` is the name to use in messages.
    pub fn add_fields(d: &El, stage: &str) -> Res<Proj> {
        if d.t != DOC {
            return err(40272, format!("{stage} specification stage must be an object, got {}", type_name(d.t)));
        }
        let mut all = vec![];
        let mut n = vec![];
        added(d.v, "", d, &mut all).and_then(|_| all.iter().try_for_each(|(p, e)| put(&mut n, p, Child::Expr(expr::parse(e)?)))).map_err(|e| invalid(stage, e))?;
        Ok(Proj { mode: Mode::Add, n, first: false, last: vec![], places: Places::None, leaves: false, whole: false, led: vec![] })
    }
    pub fn unset(e: &El) -> Res<Proj> {
        const WANT: &str = "$unset specification must be a string or an array";
        let v = match e.t {
            STR => vec![*e],
            ARRAY if is_empty(e.v) => return err(31119, format!("{WANT} with at least one field")),
            ARRAY => iter(e.v).collect(),
            _ => return err(31002, WANT),
        };
        if v.iter().any(|x| x.t != STR) {
            return err(31120, format!("{WANT} containing only string values"));
        }
        if v.iter().any(|x| x.str_bytes().contains(&0)) {
            return err(9527900, "illegal embedded NUL byte");
        }
        let mut n = vec![];
        let mut drop = |k: &str| positional(k).and_then(|_| put(&mut n, k, Child::Drop));
        v.iter().try_for_each(|x| drop(key_str(x.str_bytes())?)).map_err(|e| invalid("$unset", e))?;
        Ok(Proj { mode: Mode::Exclude, n, first: false, last: vec![], places: Places::None, leaves: false, whole: false, led: vec![] })
    }
    /// For fields that are hidden from whoever asks.
    pub fn hide(e: &El) -> Res<Proj> {
        Ok(Proj { whole: true, ..Proj::unset(e)? })
    }
    /// The rule for a field whose name is several steps of a path in one.
    fn joined<'n>(&self, n: &'n Node, key: &[u8]) -> Option<&'n Child> {
        let at = key.iter().position(|b| *b == b'.')?;
        match n.iter().find(|x| *x.0 == key[..at]) {
            Some((_, Child::Drop)) => Some(&Child::Drop),
            Some((_, Child::Sub(s))) => {
                let rest = &key[at + 1..];
                s.iter().find(|x| *x.0 == *rest).map(|x| &x.1).or_else(|| self.joined(s, rest))
            }
            _ => None,
        }
    }
    /// `find` allows $slice, $elemMatch and positional projections.
    pub fn parse(d: &[u8], find: bool) -> Res<Proj> {
        if is_empty(d) && !find {
            return err(51272, "Invalid $project :: caused by :: projection specification must have at least one field");
        }
        let mut c = Spec { find, ..Default::default() };
        c.doc(d, "").map_err(|e| {
            if find { e } else { invalid("$project", e) }
        })?;
        let include = c.including || !c.excluding && (c.id == Some(true) || c.elem && !c.slice || c.meta && !find);
        let mut n = c.n;
        if let Some(i) = n.iter().position(|x| &*x.0 == b"_id" && matches!((&x.1, include), (Child::Keep, false) | (Child::Drop, true))) {
            n.remove(i);
        }
        if include && c.id.is_none() && !n.iter().any(|x| &*x.0 == b"_id") {
            n.insert(0, (b"_id"[..].into(), Child::Keep));
        }
        Ok(Proj { mode: if include { Mode::Include } else { Mode::Exclude }, n, first: c.first, last: vec![], places: Places::None, leaves: false, whole: false, led: vec![] })
    }
    pub fn positional(&self) -> bool {
        self.first
    }
    /// Projects doc into o as a complete document. `m` is the query, for positional projections.
    pub fn apply(&self, doc: &[u8], m: &M, o: &mut Vec<u8>) -> Res<()> {
        if !self.changes(doc, m, o)? {
            o.extend_from_slice(doc);
        }
        Ok(())
    }
    /// The same, but false, and nothing in o, for a document that stays as it is, where that is found on the way.
    pub fn changes(&self, doc: &[u8], m: &M, o: &mut Vec<u8>) -> Res<bool> {
        if self.places == Places::None && self.mode == Mode::Include && self.n.len() <= 16 && self.n.iter().all(|x| matches!(x.1, Child::Keep)) {
            work::check()?;
            return Ok(self.keep(doc, o));
        }
        let at = self.first.then(|| m.position(doc));
        let from = o.len();
        self.node(&self.n, doc, &Ctx::new(doc), at, o)?;
        if self.places == Places::Fill {
            holes::fill(o, from);
        }
        if runs_deep(&o[from..]) {
            return err(OVERFLOW, "cannot convert document to BSON because it exceeds the limit of 200 levels of nesting");
        }
        work::check().map(|_| true)
    }
    /// An inclusion of a few whole fields: those that stand together are copied at once.
    fn keep(&self, doc: &[u8], o: &mut Vec<u8>) -> bool {
        let mut fields = iter(doc);
        let (mut run, mut left, mut met, mut start) = (fields.rest, self.n.len(), 0u32, None);
        while left > 0 {
            let here = fields.rest;
            let Some(e) = fields.next() else { break };
            if let Some(i) = self.n.iter().position(|x| *x.0 == *e.key) {
                left -= usize::from(met & 1 << i == 0); // a name can be there twice
                met |= 1 << i;
            } else {
                start.get_or_insert_with(|| o.begin());
                o.extend_from_slice(&run[..run.len() - here.len()]);
                run = fields.rest;
            }
        }
        if start.is_none() && fields.rest.is_empty() {
            return false;
        }
        let start = start.unwrap_or_else(|| o.begin());
        o.extend_from_slice(&run[..run.len() - fields.rest.len()]);
        o.end(start);
        true
    }
    fn node(&self, n: &Node, doc: &[u8], c: &Ctx, at: At, o: &mut Vec<u8>) -> Res<()> {
        let start = o.begin();
        // fields that are only computed come after the others, wherever the document has them
        let computed = |x: &(Box<[u8]>, Child)| self.mode == Mode::Include && matches!(x.1, Child::Expr(_) | Child::Elem(_));
        let last = |k: &[u8]| !self.last.is_empty() && self.last.iter().any(|l| **l == *k) && std::ptr::eq(n, &self.n);
        let mut left = n.iter().filter(|x| !computed(x)).count();
        let mut met = 0u64;
        // how many fields it went through, and what the levels below wrote
        let (mut seen, mut below) = (0, 0);
        let mut fields = iter(doc);
        // with many of them a search through the list for each field of the document would take long
        let table: Option<HashMap<&[u8], (usize, &Child)>> = (n.len() > 32).then(|| n.iter().enumerate().rev().filter(|(_, x)| !computed(x)).map(|(i, x)| (&*x.0, (i, &x.1))).collect());
        while (left > 0 || self.mode != Mode::Include)
            && let Some(e) = if self.places == Places::None { fields.next() } else { fields.next_or_hole() }
        {
            seen += 1;
            let found = match &table {
                Some(t) => {
                    work::spend(1)?;
                    t.get(e.key).copied()
                }
                None => n.iter().enumerate().find(|(_, x)| *x.0 == *e.key && !computed(x)).map(|(i, x)| (i, &x.1)),
            };
            let found = match found {
                None if self.whole => self.joined(n, e.key).map(|c| (64, c)), // (none of the numbers that count)
                f => f,
            };
            let Some((i, ch)) = found else {
                if self.mode != Mode::Include {
                    o.el(&e);
                }
                continue;
            };
            // a name can be there twice; with more rules than bits it reads to the end
            let bit = 1u64.checked_shl(i as u32).unwrap_or(0);
            left -= usize::from(met & bit < bit);
            met |= bit;
            if e.t == HOLE {
                match ch {
                    _ if self.mode == Mode::Include => continue,
                    Child::Sub(s) if !computes(s) => {
                        o.el(&e);
                        continue;
                    }
                    _ => {}
                }
            }
            match ch {
                Child::Keep => o.el(&e),
                Child::Drop => {
                    if self.leaves && self.places == Places::Keep {
                        holes::keep(o, e.key);
                    }
                }
                Child::Expr(x) => {
                    if self.mode != Mode::Include && !last(e.key) {
                        self.set(x, c, e.key, o)?;
                    }
                }
                Child::Sub(s) => {
                    let len = o.len();
                    o.raw(e.t, e.key, &[]);
                    if !self.sub(s, &e, c, at, len, o)? {
                        o.truncate(len);
                    }
                    below += o.len() - len;
                }
                Child::Slice(a, b) => slice(&e, *a, *b, o),
                Child::Elem(m) => {
                    if self.mode == Mode::Exclude {
                        matching(&e, m, o);
                    }
                }
                Child::First => match at {
                    Some(at) if e.t == ARRAY => o.raw(ARRAY, e.key, &V::array([V::of(matched(&e, at)?)]).b),
                    _ => o.el(&e),
                },
            }
        }
        // Each level pays for what it did itself. What it only stepped over costs nothing, however large it is.
        let own = (seen + (o.len() - start - below) / 256).min(doc.len() / 256);
        if !std::ptr::eq(n, &self.n) {
            work::spend(own)?;
        }
        // computed fields that were not already there
        let there = |k: &[u8]| if self.places == Places::None || self.mode == Mode::Include { get(doc, k).is_some() } else { holes::placed(doc, k) };
        for (k, ch) in n {
            match ch {
                Child::Keep | Child::Drop => {}
                Child::Sub(_) => work::spend(4 + own)?,
                _ => work::spend(4 + doc.len() / 256)?,
            }
            match ch {
                Child::Expr(x) if self.mode == Mode::Include || !there(k) || last(k) => self.set(x, c, k, o)?,
                Child::Elem(m) if self.mode == Mode::Include => {
                    if let Some(e) = get(doc, k) {
                        matching(&e, m, o);
                    }
                }
                Child::Sub(s) if computes(s) && !there(k) => {
                    o.raw(DOC, k, &[]);
                    self.node(s, EMPTY, c, at, o)?;
                }
                _ => {}
            }
        }
        o.end(start);
        Ok(())
    }
    /// Writes a computed field.
    fn set<'a>(&'a self, x: &'a Ex, c: &Ctx<'a>, k: &[u8], o: &mut Vec<u8>) -> Res<()> {
        if self.places == Places::Keep { x.place(c, k, o) } else { x.put(c, k, o) }
    }
    /// Writes the value of a field that has rules below it. False when nothing is left of it.
    fn sub(&self, s: &Node, e: &El, c: &Ctx, at: At, tag: usize, o: &mut Vec<u8>) -> Res<bool> {
        match e.t {
            DOC => self.node(s, e.v, c, at, o)?,
            ARRAY => {
                let a = o.begin();
                let (mut i, mut seen) = (0, 0);
                // the first array on a positional path keeps one item
                let (one, at) = match at {
                    Some(at) if firsts(s) => (Some(at), None),
                    _ => (None, at),
                };
                let still = slices(s);
                let uncut = if still { whole(s, self.mode) } else { vec![] };
                for x in iter(e.v) {
                    seen += 1;
                    let len = o.len();
                    o.raw(x.t, &idx(i), &[]);
                    if self.sub(if still && x.t == ARRAY { &uncut } else { s }, &x, c, at, len, o)? {
                        i += 1;
                    } else {
                        o.truncate(len);
                    }
                }
                o.end(a);
                work::spend(seen.min(e.v.len() / 256))?;
                if let Some(at) = one {
                    // MongoDB counts among the items that the projection has left, not among those of the document
                    let left = o.split_off(a);
                    let item = matched(&El { t: ARRAY, key: b"", v: &left }, at)?;
                    let a = o.begin();
                    o.raw(item.t, b"0", item.v);
                    o.end(a);
                }
            }
            _ if computes(s) => {
                // a plain value makes way for the computed document
                o[tag] = DOC;
                self.node(s, EMPTY, c, at, o)?;
            }
            _ if self.mode == Mode::Exclude => {
                work::spend(e.v.len() / 256)?;
                o.extend_from_slice(e.v);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
    /// The fields and dotted paths this reads, when an index could supply them all; None otherwise.
    pub fn covered_fields(&self) -> Option<Vec<String>> {
        if self.mode != Mode::Include {
            return None;
        }
        fn go(n: &Node, pre: &str, out: &mut Vec<String>) -> Option<()> {
            n.iter().try_for_each(|(k, c)| {
                let p = format!("{pre}{}", std::str::from_utf8(k).ok()?);
                match c {
                    Child::Keep => out.push(p),
                    Child::Sub(s) => go(s, &format!("{p}."), out)?,
                    _ => return None,
                }
                Some(())
            })
        }
        let mut v = vec![];
        go(&self.n, "", &mut v).map(|()| v)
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
                    // what it computes inside of a field depends on whether an array is there
                    Child::Sub(s) if computes(s) => {
                        let ok = go(s, &format!("{p}."), out);
                        out.push(p);
                        ok
                    }
                    Child::Sub(s) => go(s, &format!("{p}."), out),
                    _ => false,
                }
            })
        }
        self.mode == Mode::Include && go(&self.n, "", out)
    }
    /// What of a document an inclusion can tell from its absence: what it reads, and the fields inside which it computes others.
    pub fn all_deps(&self) -> Option<Vec<String>> {
        let (mut v, mut new) = (vec![], vec![]);
        (self.deps(&mut v) && self.computed(&mut new)).then(|| {
            v.extend(new.into_iter().filter(|p| p.contains('.')));
            v
        })
    }
    /// Its rules, if none is about what is inside a field. Where the fields then stand it doesn't tell.
    pub fn top(&self) -> Option<Vec<(&[u8], Top<'_>)>> {
        if self.whole {
            return None;
        }
        let rule = |c| match c {
            &Child::Keep => Some(Top::Keep),
            &Child::Drop => Some(Top::Drop),
            Child::Expr(x) => Some(Top::Compute(x)),
            _ => None,
        };
        self.n.iter().map(|(k, c)| Some((&**k, rule(c)?))).collect()
    }
    /// Is it an inclusion, which keeps nothing else?
    pub fn includes(&self) -> bool {
        self.mode == Mode::Include
    }
    /// What makes a document of nothing but these fields.
    pub fn made_of(f: Vec<(Box<[u8]>, Ex)>) -> Proj {
        Proj { mode: Mode::Include, n: f.into_iter().map(|(k, x)| (k, Child::Expr(x))).collect(), first: false, last: vec![], places: Places::None, leaves: false, whole: false, led: vec![] }
    }
    /// An inclusion of these fields and _id.
    pub fn only(names: &[String]) -> Proj {
        let id = Some("_id").filter(|i| !names.iter().any(|n| n == i));
        let n = id.into_iter().chain(names.iter().map(String::as_str)).map(|k| (k.as_bytes().into(), Child::Keep)).collect();
        Proj { mode: Mode::Include, n, first: false, last: vec![], places: Places::None, leaves: false, whole: false, led: vec![] }
    }
    /// Adds the paths it computes. False: it is a kind of projection that only a find has.
    pub fn computed(&self, out: &mut Vec<String>) -> bool {
        fn go(n: &Node, pre: &str, out: &mut Vec<String>) -> bool {
            n.iter().all(|(k, c)| {
                let p = format!("{pre}{}", String::from_utf8_lossy(k));
                match c {
                    Child::Expr(_) => {
                        out.push(p);
                        true
                    }
                    Child::Sub(s) => go(s, &format!("{p}."), out),
                    Child::Keep | Child::Drop => true,
                    _ => false,
                }
            })
        }
        go(&self.n, "", out)
    }
    /// Adds the fields that its expressions read.
    pub fn reads(&self, out: &mut Vec<String>) -> bool {
        fn go(n: &Node, out: &mut Vec<String>) -> bool {
            n.iter().all(|(_, c)| match c {
                Child::Expr(x) => x.deps(out),
                Child::Sub(s) => go(s, out),
                _ => true,
            })
        }
        go(&self.n, out)
    }
    /// Does it hide fields from whoever asks? See `hide`.
    pub fn hides(&self) -> bool {
        self.whole
    }
    /// See `Ex::load`.
    pub fn load(&self) -> usize {
        fn go(n: &Node) -> usize {
            n.iter().fold(0usize, |all, (_, c)| {
                all.saturating_add(match c {
                    Child::Expr(x) => x.load(),
                    Child::Sub(s) => go(s),
                    _ => 0,
                })
            })
        }
        go(&self.n)
    }
    /// Is there JavaScript in it?
    pub fn scripts(&self) -> bool {
        fn go(n: &Node) -> bool {
            n.iter().any(|(_, c)| match c {
                Child::Expr(x) => x.scripts(),
                Child::Sub(s) => go(s),
                _ => false,
            })
        }
        go(&self.n)
    }
    /// Computed fields other than these come after all others, also where the document has them.
    pub fn move_last(&mut self, but: &[String]) {
        if self.mode == Mode::Add {
            let last = self.n.iter().filter(|(k, c)| matches!(c, Child::Expr(_)) && &**k != b"_id" && !but.iter().any(|b| b.as_bytes() == &**k));
            self.last = last.map(|x| x.0.clone()).collect();
        }
    }
    /// The path that the value at a path after this projection has before it, if it is only a copy.
    pub fn origin(&self, path: &str) -> Option<String> {
        let (top, rest) = path.split_at(path.find('.').unwrap_or(path.len()));
        match self.n.iter().find(|x| *x.0 == *top.as_bytes()) {
            Some((_, Child::Expr(Ex::Path(None, p)))) if p.len() == 1 => std::str::from_utf8(&p[0]).ok().map(|k| format!("{k}{rest}")),
            _ => self.keeps(path).then(|| path.to_string()),
        }
    }
    /// The same for a path that an expression reads, or one of which a filter asks for a simple value. A copy of a field that is not at
    /// the top has the values of all items of the arrays on the way as one array, which nothing but those can tell.
    pub fn source(&self, path: &str) -> Option<String> {
        let (top, rest) = path.split_at(path.find('.').unwrap_or(path.len()));
        match self.n.iter().find(|x| *x.0 == *top.as_bytes()) {
            Some((_, Child::Expr(Ex::Path(None, p)))) if p.len() > 1 => {
                let p = p.iter().map(|k| std::str::from_utf8(k)).collect::<Result<Vec<_>, _>>().ok()?;
                Some(format!("{}{rest}", p.join(".")))
            }
            _ => self.origin(path),
        }
    }
    /// Can it never fail, whatever is in a document? A field computed inside another may lie too deep.
    pub fn safe(&self) -> bool {
        fn plain(n: &[(Box<[u8]>, Child)]) -> bool {
            n.iter().all(|(_, c)| match c {
                Child::Keep | Child::Drop => true,
                Child::Sub(s) => plain(s),
                _ => false,
            })
        }
        self.n.iter().all(|x| if let Child::Expr(e) = &x.1 { e.safe() } else { plain(std::slice::from_ref(x)) })
    }
    /// May what it computes be left out when nobody reads it? See `Ex::idle`.
    pub fn idle(&self) -> bool {
        fn go(n: &[(Box<[u8]>, Child)]) -> bool {
            n.iter().all(|(_, c)| match c {
                Child::Expr(e) => e.idle(),
                Child::Sub(s) => go(s),
                _ => true,
            })
        }
        go(&self.n)
    }
    /// Is the value at a path the same after this projection?
    pub fn keeps(&self, path: &str) -> bool {
        let (mut n, mut top) = (&self.n, true);
        for s in path.split('.') {
            match n.iter().find(|x| *x.0 == *s.as_bytes()) {
                None if top => return self.mode != Mode::Include,
                // items that are no documents become documents
                None if self.mode == Mode::Add => return false,
                // a number may be a place in an array, where the items change
                None => return self.mode == Mode::Exclude && crate::language::query::seg_index(s.as_bytes()).is_none(),
                Some((_, Child::Keep)) => return self.mode == Mode::Include && top,
                Some((_, Child::Sub(x))) => (n, top) = (x, false),
                _ => return false,
            }
        }
        false
    }
    /// Leaves out the computed fields of an inclusion that nobody reads, and those that may fail too if `all`.
    pub fn prune(&mut self, read: &[String], all: bool) {
        if self.mode == Mode::Include {
            let wanted = |k: &[u8]| read.iter().any(|r| r.split('.').next().is_some_and(|r| r.as_bytes() == k));
            self.n.retain(|(k, c)| !matches!(c, Child::Expr(e) if e.safe() || all && e.idle()) || wanted(k));
        }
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
/// $slice: `n` items after the first `from`, which counts from the end when it is negative. Alone, `from` is the number of items.
fn slice(e: &El, from: i64, n: Option<i64>, o: &mut Vec<u8>) {
    if e.t != ARRAY {
        return o.el(e);
    }
    let len = iter(e.v).count() as i64;
    let (skip, n) = match n {
        None if from < 0 => ((len + from).max(0), len),
        None => (0, from),
        Some(n) => (if from < 0 { (len + from).max(0) } else { from }, n),
    };
    o.raw(ARRAY, e.key, &V::array(iter(e.v).skip(skip as usize).take(n as usize).map(V::of)).b);
}
/// Adds the first item of an array that the filter accepts, as an array.
fn matching(e: &El, m: &M, o: &mut Vec<u8>) {
    if e.t == ARRAY
        && let Some(x) = iter(e.v).find(|x| m.matches_item(x))
    {
        o.raw(ARRAY, e.key, &V::array([V::of(x)]).b);
    }
}
fn matched<'a>(e: &El<'a>, at: Option<usize>) -> Res<El<'a>> {
    let Some(at) = at else { return err(51246, "positional operator '.$' couldn't find a matching element in the array") };
    iter(e.v).nth(at).map_or_else(|| err(51247, "positional operator '.$' element mismatch"), Ok)
}
fn firsts(n: &Node) -> bool {
    n.iter().any(|(_, c)| match c {
        Child::First => true,
        Child::Sub(s) => firsts(s),
        _ => false,
    })
}
/// Is there a $slice below? It does not look into arrays that stand in arrays.
fn slices(n: &Node) -> bool {
    n.iter().any(|(_, c)| match c {
        Child::Slice(..) => true,
        Child::Sub(s) => slices(s),
        _ => false,
    })
}
/// The same fields, but not cut.
fn whole(n: &Node, mode: Mode) -> Node {
    let uncut = |c: &Child| match c {
        Child::Sub(s) => Some(Child::Sub(whole(s, mode))),
        Child::Slice(..) => (mode == Mode::Include).then_some(Child::Keep),
        c => Some(c.clone()),
    };
    n.iter().filter_map(|(k, c)| Some((k.clone(), uncut(c)?))).collect()
}
fn computes(n: &Node) -> bool {
    n.iter().any(|(_, c)| match c {
        Child::Expr(_) => true,
        Child::Sub(s) => computes(s),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    /// What a projection costs, in units of work.
    fn cost(rule: (&str, i32), doc: &[u8]) -> i64 {
        let p = Proj::parse(&crate::types::bson::doc(|o| o.i32(rule.0, rule.1)), true).unwrap();
        work::begin(false, None, vec![]);
        p.apply(doc, &M::True, &mut vec![]).unwrap();
        work::done()
    }
    #[test]
    fn a_nested_field_costs_no_more_for_what_stands_beside_it() {
        let nested = |size: usize| {
            let level = |below: Option<&[u8]>| {
                crate::types::bson::doc(|o| {
                    o.str("text", &"x".repeat(size));
                    o.i32("v", 1);
                    if let Some(d) = below {
                        o.doc("next", d);
                    }
                })
            };
            (0..10).fold(level(None), |d, _| level(Some(&d)))
        };
        let path = "next.".repeat(10) + "v";
        let (small, large) = (cost((&path, 1), &nested(1000)), cost((&path, 1), &nested(1_000_000)));
        assert!(large < 200 && large <= 2 * small.max(50), "{small} {large}");
        // what is copied counts, once
        let all = cost((&path, 0), &nested(1_000_000));
        assert!((11_000_000 / 256..2 * 11_000_000 / 256).contains(&all), "{all}");
        let text = cost((&("next.".repeat(10) + "text"), 1), &nested(1_000_000));
        assert!((1_000_000 / 256..2 * 1_000_000 / 256).contains(&text), "{text}");
    }
    #[test]
    fn what_a_nested_field_is_looked_for_in_counts() {
        const N: usize = 200_000;
        let numbers = crate::types::bson::doc(|o| (0..N).for_each(|i| o.i32(&i.to_string(), 1)));
        let items = crate::types::bson::doc(|o| (0..N).for_each(|i| o.doc(&i.to_string(), &crate::types::bson::doc(|o| o.i32("x", 1)))));
        let under = |t: u8, v: &[u8]| crate::types::bson::doc(|o| o.raw(t, b"a", v));
        for d in [under(DOC, &numbers), under(ARRAY, &numbers), under(ARRAY, &items)] {
            let n = cost(("a.y", 1), &d);
            assert!(n >= d.len() as i64 / 256, "{n} of {}", d.len());
        }
    }
    #[test]
    fn a_field_that_is_there_twice_hides_no_other() {
        let of = |names: &[&str]| crate::types::bson::doc(|o| names.iter().enumerate().for_each(|(i, n)| o.i32(n, i as i32)));
        let kept = |rules: &[&str], names: &[&str]| {
            let mut o = vec![];
            Proj::parse(&crate::types::bson::doc(|o| rules.iter().for_each(|n| o.i32(n, 1))), true).unwrap().apply(&of(names), &M::True, &mut o).unwrap();
            iter(&o).map(|e| key_str(e.key).unwrap().to_string()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(kept(&["a", "g"], &["_id", "a", "a", "g", "x"]), "_id a a g");
        assert_eq!(kept(&["a", "g"], &["a", "a", "a", "x", "g", "_id"]), "a a a g _id");
        assert_eq!(kept(&["a", "g"], &["x", "a", "y", "y", "a", "g", "a"]), "a a g a");
        // more fields than there are bits, and fewer
        let many: Vec<String> = (0..70).map(|i| format!("f{i}")).collect();
        let many: Vec<&str> = many.iter().map(|s| &s[..]).collect();
        let twice = [&many[69..], &many[..]].concat();
        assert_eq!(kept(&many, &twice), twice.join(" "));
        assert_eq!(kept(&many[..20], &twice), many[..20].join(" "));
        assert_eq!(kept(&many[..20], &[&many[3..4], &many[..]].concat()), [&many[3..4], &many[..20]].concat().join(" "));
    }
}

//! Update documents: operators, replacements and pipelines.
use crate::types::show;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, SortSpec};
use crate::language::query::{self, M, Path, seg_index};
use crate::language::rewrite::{Rewrite, rewritten};
use crate::language::sorting;
use crate::types::bson::MAX_DOC;
use crate::base::work;
use std::cmp::Ordering;
use std::collections::HashMap;

mod edit;
mod small;
pub mod told;
mod values;
use edit::{Cx, edit};
use told::{Deed, Told, put_deeds};

#[derive(Clone)]
enum Op {
    Set(V<'static>),
    Unset,
    Inc(V<'static>),
    Mul(V<'static>),
    Min(V<'static>),
    Max(V<'static>),
    Push {
        each: Vec<V<'static>>,
        slice: Option<i64>,
        sort: Option<SortSpec>,
        pos: Option<i64>,
    },
    AddToSet(Vec<V<'static>>),
    Pull(M, bool),
    PullAll(Vec<V<'static>>),
    Pop(bool),
    Date(bool),
    /// The operation, its number and whether that is a long.
    Bit(Vec<(u8, i64, bool)>),
    Rename(Path),
    /// What $rename does at the new name.
    Moved(V<'static>),
}
type Segs = Vec<Box<[u8]>>;
#[derive(Clone)]
pub struct Item {
    segs: Segs,
    op: Op,
    insert_only: bool,
}
pub enum Update {
    Ops { items: Vec<Item>, positional: bool, filters: Vec<(String, M)> },
    /// A whole new document. Empty timestamps in it get the time, unless the command says not to.
    Replace(Vec<u8>, bool),
    /// A pipeline. `pipeline::update` reads it.
    Pipe(Vec<Rewrite>),
}

/// Fields are handled in this order: numbers by size, between the names that sort before and after them.
fn seg_cmp(a: &[u8], b: &[u8]) -> Ordering {
    let n = |s| seg_index(s).filter(|i| *i > 0);
    match (n(a), n(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) if b < &b"1"[..] => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => seg_cmp(b, a).reverse(),
        _ => a.cmp(b),
    }
}
fn path_cmp(a: &[Box<[u8]>], b: &[Box<[u8]>]) -> Ordering {
    a.iter().zip(b).map(|(x, y)| seg_cmp(x, y)).find(|o| *o != Ordering::Equal).unwrap_or(a.len().cmp(&b.len()))
}
/// The name in "$[name]", empty for all items.
fn filter_of(s: &[u8]) -> Option<&[u8]> {
    s.strip_prefix(b"$[")?.strip_suffix(b"]")
}
/// The item a part of a path means in an array; unlike a filter's, it may start with zeros.
fn place(s: &[u8]) -> Option<usize> {
    if s.is_empty() || !s.iter().all(u8::is_ascii_digit) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse::<u32>().ok().map(|i| i as usize)
}
fn split(path: &str) -> Segs {
    path.split('.').map(|s| s.as_bytes().into()).collect()
}
fn text(b: &[u8]) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(b)
}
fn joined(segs: &[Box<[u8]>]) -> String {
    segs.iter().map(|s| text(s)).collect::<Vec<_>>().join(".")
}
fn shown(e: &El) -> String {
    format!("{}: {}", text(e.key), show::json(e))
}
/// The parts of a dotted path that is going to be written.
fn segments(path: &str) -> Res<Segs> {
    if path.is_empty() {
        return err(EMPTY_FIELD_NAME, "An empty update path is not valid.");
    }
    if path.bytes().filter(|b| *b == b'.').count() > 255 {
        return err(10396001, "Field paths cannot contain more than 255 '.'");
    }
    if path.split('.').any(str::is_empty) {
        return err(EMPTY_FIELD_NAME, format!("The update path '{path}' contains an empty field name, which is not allowed."));
    }
    if path.contains('\0') {
        return err(9867600, "Field name can't contain null bytes");
    }
    let v = split(path);
    if v.len() > 255 {
        return err(10396001, "Field paths cannot contain more than 255 '.'");
    }
    Ok(v)
}
/// Refuses "$" where it cannot stand for an item.
fn positional(path: &str, segs: &Segs) -> Res<()> {
    if &*segs[0] == b"$" {
        return bad(format!("Cannot have positional (i.e. '$') element in the first position in path '{path}'"));
    }
    if segs.iter().filter(|s| &***s == b"$").count() > 1 {
        return bad(format!("Too many positional (i.e. '$') elements found in path '{path}'"));
    }
    Ok(())
}
/// How many parts two paths share where they cannot both be updated: one leads through the other, or one takes an
/// array's items by a filter and the other by name.
fn clash(a: &[Box<[u8]>], b: &[Box<[u8]>]) -> Option<usize> {
    let n = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    (n == a.len() || n == b.len() || filter_of(&a[n]).is_some() != filter_of(&b[n]).is_some()).then_some(n)
}
fn conflicts(items: &[Item]) -> Res<()> {
    if items.len() < 2 && !items.iter().any(|i| matches!(i.op, Op::Rename(_))) {
        return Ok(());
    }
    let all: Vec<&Segs> = items.iter().flat_map(paths).collect();
    let mut sorted = all.clone();
    // sorted, a path comes right before those that lead through it, so neighbours show every clash
    sorted.sort_by(|a, b| path_cmp(a, b));
    if !sorted.windows(2).any(|w| clash(w[0], w[1]).is_some()) {
        return Ok(());
    }
    for (k, p) in all.iter().enumerate() {
        work::spend(k)?;
        if let Some(n) = all[..k].iter().filter_map(|q| clash(q, p)).min() {
            return err(CONFLICTING_UPDATE_OPERATORS, format!("Updating the path '{}' would create a conflict at '{}'", joined(p), joined(&p[..n])));
        }
    }
    Ok(())
}
/// The conditions of arrayFilters, by the name they are about.
pub fn array_filters(list: Option<El>) -> Res<Vec<(String, M)>> {
    let mut out: Vec<(String, M)> = vec![];
    for f in list.iter().flat_map(|f| f.items()).filter(|f| f.t == DOC) {
        work::spend(1 + out.len())?;
        let within = |mut e: Err| {
            e.msg.insert_str(0, "Error parsing array filter :: caused by :: ");
            e
        };
        query::plain(&f).map_err(within)?;
        let m = query::parse(f.v).map_err(within)?;
        let mut name = None;
        top_name(&f, &mut name).map_err(within)?;
        let Some(name) = name else { return err(PARSE, "Cannot use an expression without a top-level field name in arrayFilters") };
        if !name.starts_with(|c: char| c.is_ascii_lowercase()) || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return bad(format!("Error parsing array filter :: caused by :: The top-level field name must be an alphanumeric string beginning with a lowercase letter, found '{name}'"));
        }
        if out.iter().any(|x| x.0 == name) {
            return err(PARSE, format!("Found multiple array filters with the same top-level field name {name}"));
        }
        out.push((name.into(), m));
    }
    Ok(out)
}
/// `$all: []` matches nothing, whatever field it stands at, and so MongoDB forgets the field.
fn names_nothing(e: &El) -> bool {
    let nothing = |x: El| x.key == b"$all" && x.t == ARRAY && is_empty(x.v) || x.key == b"$not" && names_nothing(&x);
    e.t == DOC && !is_empty(e.v) && iter(e.v).all(nothing)
}
fn top_name<'a>(f: &El<'a>, name: &mut Option<&'a str>) -> Res<()> {
    for e in iter(f.v) {
        let k = key_str(e.key)?;
        if k.starts_with('$') {
            if matches!(k, "$and" | "$or" | "$nor") {
                iter(e.v).try_for_each(|x| top_name(&x, name))?;
            }
            continue;
        }
        if names_nothing(&e) {
            continue;
        }
        let k = k.split('.').next().unwrap();
        match *name {
            Some(n) if n != k => return err(PARSE, format!("Expected a single top-level field name, found '{n}' and '{k}'")),
            _ => *name = Some(k),
        }
    }
    Ok(())
}

/// What an update makes of a document.
pub struct Changed {
    pub doc: Vec<u8>,
    /// It counts as a change even if the document is the same.
    pub wrote: bool,
    pub told: Told,
}
impl Update {
    /// Gives a pipeline its variables.
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        if let Update::Pipe(p) = self {
            p.iter_mut().for_each(|r| r.bind(vars));
        }
    }
    /// How much it may make of one document, see `Ex::load`. Of the operators only those count that look at each item of an array.
    pub fn load(&self) -> usize {
        match self {
            Update::Pipe(p) => p.iter().fold(0, |n, r| n.saturating_add(r.load())),
            Update::Ops { items, filters, .. } => {
                let each = |i: &Item| match &i.op {
                    Op::Pull(m, _) => m.weight().saturating_add(2),
                    Op::AddToSet(_) | Op::PullAll(_) | Op::Push { sort: Some(_), .. } => 4,
                    _ => 0,
                };
                let all = |s: &Segs| s.iter().filter_map(|s| filter_of(s)).fold(0usize, |n, f| n.saturating_add(filters.iter().find(|x| x.0.as_bytes() == f).map_or(2, |x| x.1.weight().saturating_add(2))));
                items.iter().fold(0, |n, i| n.saturating_add(each(i)).saturating_add(all(&i.segs)))
            }
            Update::Replace(..) => 0,
        }
    }
    /// Reads an update that is no pipeline.
    pub fn parse(u: &El, filters: Option<El>) -> Res<Update> {
        let filters = array_filters(filters)?;
        if u.t != DOC {
            return err(PARSE, "Update argument must be either an object or an array");
        }
        if !iter(u.v).next().is_some_and(|e| e.key.starts_with(b"$")) {
            return Ok(Update::Replace(u.v.to_vec(), true));
        }
        let mut items: Vec<Item> = vec![];
        let r = Self::ops(u, &filters, &mut items);
        conflicts(&items)?; // found among the fields before the first other mistake
        r?;
        if !filters.is_empty() {
            let used: std::collections::HashSet<&[u8]> = items.iter().flat_map(|i| i.segs.iter().filter_map(|s| filter_of(s))).collect();
            if let Some(f) = filters.iter().find(|f| !used.contains(f.0.as_bytes())) {
                return err(PARSE, format!("The array filter for identifier '{}' was not used in the update {}", f.0, show::json(u)));
            }
        }
        items.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
        let positional = items.iter().any(|i| i.segs.iter().any(|s| &**s == b"$"));
        Ok(Update::Ops { items, positional, filters })
    }
    fn ops(u: &El, filters: &[(String, M)], items: &mut Vec<Item>) -> Res<()> {
        for op in iter(u.v) {
            let name = key_str(op.key)?;
            if name == "$v" {
                return err(PARSE, "The $v update field is only recognized internally");
            }
            if !matches!(name, "$set" | "$setOnInsert" | "$unset" | "$inc" | "$mul" | "$min" | "$max" | "$currentDate" | "$rename" | "$push" | "$addToSet" | "$pull" | "$pullAll" | "$pop" | "$bit") {
                return err(PARSE, format!("Unknown modifier: {name}. Expected a valid update modifier or pipeline-style update specified as an array"));
            }
            if op.t != DOC {
                return err(PARSE, format!("Modifiers operate on fields but we found type {} instead. For example: {{$mod: {{<field>: ...}}}} not {{{}}}", type_name(op.t), shown(&op)));
            }
            for e in iter(op.v) {
                let path = key_str(e.key)?;
                let segs = segments(path)?;
                if path.contains('$') {
                    if &*segs[0] == b"$" {
                        return positional(path, &segs);
                    }
                    if filter_of(&segs[0]).is_some() {
                        return bad(format!("Cannot have array filter identifier (i.e. '$[<id>]') element in the first position in path '{path}'"));
                    }
                    positional(path, &segs)?;
                    if let Some(f) = segs.iter().filter_map(|s| filter_of(s)).find(|f| !f.is_empty() && !filters.iter().any(|x| x.0.as_bytes() == *f)) {
                        return bad(format!("No array filter found for identifier '{}' in path '{path}'", text(f)));
                    }
                }
                match Self::op(name, path, &segs, &e) {
                    Ok(op) => items.push(Item { segs, op, insert_only: name == "$setOnInsert" }),
                    Err(why) => {
                        // where a rename takes from is known before anything is wrong with where it leads
                        if name == "$rename" {
                            items.push(Item { segs, op: Op::Unset, insert_only: false });
                        }
                        return Err(why);
                    }
                }
            }
        }
        Ok(())
    }
    fn op(name: &str, path: &str, segs: &Segs, e: &El) -> Res<Op> {
        let own = || V::new(e.t, e.v);
        let num = |w: &str| if e.is_num() { Ok(own()) } else { err(TYPE, format!("Cannot {w} with non-numeric argument: {{{}}}", shown(e))) };
        Ok(match name {
            "$set" | "$setOnInsert" => Op::Set(own()),
            "$unset" => Op::Unset,
            "$inc" => Op::Inc(num("increment")?),
            "$mul" => Op::Mul(num("multiply")?),
            "$min" => Op::Min(own()),
            "$max" => Op::Max(own()),
            "$currentDate" => match e.t {
                BOOL => Op::Date(false),
                DOC => {
                    let mut stamp = None;
                    for x in iter(e.v) {
                        if x.key != b"$type" {
                            return bad(format!("Unrecognized $currentDate option: {}", key_str(x.key)?));
                        }
                        stamp = match x.as_str() {
                            Some("date") => Some(false),
                            Some("timestamp") => Some(true),
                            _ => None,
                        };
                    }
                    match stamp {
                        Some(s) => Op::Date(s),
                        None => return bad("The '$type' string field is required to be 'date' or 'timestamp': {$currentDate: {field : {$type: 'date'}}}"),
                    }
                }
                t => return bad(format!("{} is not valid type for $currentDate. Please use a boolean ('true') or a $type expression ({{$type: 'timestamp/date'}}).", type_name(t))),
            },
            "$rename" => {
                let Some(to) = e.as_str() else { return bad(format!("The 'to' field for $rename must be a string: {}", shown(e))) };
                let t = segments(to)?;
                positional(to, &t)?;
                if t == *segs {
                    return bad(format!("The source and target field for $rename must differ: {}", shown(e)));
                }
                if t.starts_with(segs) || segs.starts_with(&t) {
                    return bad(format!("The source and target field for $rename must not be on the same path: {}", shown(e)));
                }
                for (w, p, s) in [("source", path, segs), ("destination", to, &t)] {
                    if s.iter().any(|s| &**s == b"$" || filter_of(s).is_some()) {
                        return bad(format!("The {w} field for $rename may not be dynamic: {p}"));
                    }
                }
                Op::Rename(Path { s: to.into(), segs: t })
            }
            "$push" | "$addToSet" => Self::push(name, e)?,
            "$pull" => {
                let (m, items) = query::item(e)?;
                Op::Pull(m, items)
            }
            "$pullAll" => {
                if e.t != ARRAY {
                    return bad(format!("$pullAll requires an array argument but was given a {}", type_name(e.t)));
                }
                Op::PullAll(iter(e.v).map(|x| V::new(x.t, x.v)).collect())
            }
            "$pop" => match query::whole(e) {
                Ok(1) => Op::Pop(false),
                Ok(-1) => Op::Pop(true),
                Ok(n) => return err(PARSE, format!("$pop expects 1 or -1, found: {n}")),
                Err(m) => return err(PARSE, m),
            },
            _ => {
                const FORM: &str = "{$bit: {field: {and/or/xor: #}}";
                if e.t != DOC {
                    return bad(format!("The $bit modifier is not compatible with a {}. You must pass in an embedded document: {FORM}", type_name(e.t)));
                }
                let mut b = vec![];
                for x in iter(e.v) {
                    let k = match x.key {
                        b"and" => 0,
                        b"or" => 1,
                        b"xor" => 2,
                        k => return bad(format!("The $bit modifier only supports 'and', 'or', and 'xor', not '{}' which is an unknown operator: {{{}}}", text(k), shown(&x))),
                    };
                    match x.as_i64() {
                        Some(i) if x.is_int() => b.push((k, i, x.t == I64)),
                        _ => return bad(format!("The $bit modifier field must be an Integer(32/64 bit); a '{}' is not supported here: {{{}}}", type_name(x.t), shown(&x))),
                    }
                }
                if b.is_empty() {
                    return bad(format!("You must pass in at least one bitwise operation. The format is: {FORM}"));
                }
                Op::Bit(b)
            }
        })
    }
    fn push(name: &str, e: &El) -> Res<Op> {
        let push = name == "$push";
        let first = if e.t == DOC { iter(e.v).next() } else { None };
        // $push looks for $each anywhere, $addToSet only at the start
        let each = if push && first.is_some() { get(e.v, b"$each") } else { first.filter(|x| x.key == b"$each") };
        let Some(each) = each else {
            let v = vec![V::new(e.t, e.v)];
            return Ok(if push { Op::Push { each: v, slice: None, sort: None, pos: None } } else { Op::AddToSet(v) });
        };
        let array = || {
            if each.t == ARRAY {
                Ok(())
            } else {
                err(if push { BAD_VALUE } else { TYPE }, format!("The argument to $each in {name} must be an array but it was of type{} {}", if push { ":" } else { "" }, type_name(each.t)))
            }
        };
        let vals = || iter(each.v).map(|x| V::new(x.t, x.v)).collect();
        if !push {
            array()?;
            if iter(e.v).nth(1).is_some() {
                return bad(format!("Found unexpected fields after $each in $addToSet: {}", show::json(e)));
            }
            return Ok(Op::AddToSet(vals()));
        }
        if let Some(x) = iter(e.v).find(|x| !matches!(x.key, b"$each" | b"$slice" | b"$sort" | b"$position")) {
            return bad(format!("Unrecognized clause in $push: {}", key_str(x.key)?));
        }
        array()?;
        let int = |k: &str, text: &str| match get(e.v, k.as_bytes()) {
            None => Ok(None),
            Some(x) => query::whole(&x).map(Some).or_else(|_| bad(format!("The value for {k} must be an integer value{text} type: {}", type_name(x.t)))),
        };
        let slice = int("$slice", " but was given")?;
        let sort = get(e.v, b"$sort").map(|s| sorting::read(&s)).transpose()?;
        Ok(Op::Push { each: vals(), slice, sort, pos: int("$position", ", not of")? })
    }

    /// Does it give the whole document, without computing it, and in other words than the old one?
    pub fn replaces(&self, old: &[u8]) -> bool {
        matches!(self, Update::Replace(u, _) if u[..] != *old)
    }
    /// The document after the update, and whether that counts as a change even if it is the same. `insert` is set
    /// when an upsert is making a new one.
    pub fn apply(&self, old: &[u8], filter: &M, insert: bool) -> Res<(Vec<u8>, bool)> {
        self.changed(old, filter, insert, false).map(|x| (x.doc, x.wrote))
    }
    /// The same, for a document that is there. `tells`: the oplog will want to know what was done.
    pub fn change(&self, old: &[u8], filter: &M, tells: bool) -> Res<Changed> {
        self.changed(old, filter, false, tells)
    }
    fn changed(&self, old: &[u8], filter: &M, insert: bool, tells: bool) -> Res<Changed> {
        work::spend(old.len() / 8)?; // it is copied several times
        let mut told = Told::Unsaid;
        let (new, forced) = match self {
            Update::Replace(u, stamp) => {
                self.one_id()?;
                told = Told::Whole;
                // MongoDB compares before it puts _id in its place
                (replaced(old, u, *stamp), iter(u).next().is_some_and(|e| e.key != b"_id"))
            }
            Update::Pipe(p) => {
                let new = rewritten(p, old)?;
                if tells {
                    told = Told::pipeline(old, &new);
                }
                id_first(new, old)
            }
            Update::Ops { items, positional, filters } => {
                let (there, wrong) = if *positional { placed(items, if insert { None } else { filter.position(old) }) } else { (vec![], None) };
                operated((if *positional { &there } else { items }, wrong), filters, old, insert, tells.then_some(&mut told))?
            }
        };
        self.check_id(old, &new, insert)?;
        if matches!(self, Update::Replace(..)) && !insert {
            dollars(&new, None)?;
        }
        work::check()?;
        if too_deep(&new) {
            return err(OVERFLOW, format!("Document exceeds maximum nesting depth of {MAX_DEPTH}"));
        }
        if new.len() > MAX_DOC {
            return err(BSON_OBJECT_TOO_LARGE, format!("Resulting document after update is larger than {MAX_DOC}"));
        }
        Ok(Changed { doc: new, wrote: forced, told })
    }
    /// Refuses a new document with another _id, or with one that no document can have. Operators that change a document have looked at it
    /// already.
    fn check_id(&self, old: &[u8], new: &[u8], insert: bool) -> Res<()> {
        let operators = matches!(self, Update::Ops { .. });
        if operators && !insert {
            return Ok(());
        }
        let was = get(old, b"_id");
        let Some(id) = get(new, b"_id").filter(|id| insert || !was.is_some_and(|w| (w.t, w.v) == (id.t, id.v))) else { return Ok(()) };
        if insert && id.t == ARRAY && !operators && (new != old || matches!(self, Update::Replace(..))) {
            return err(NOT_SINGLE_VALUE_FIELD, "After applying the update to the document, the (immutable) field '_id' was found to be an array or array descendant.");
        }
        if matches!(id.t, ARRAY | REGEX | UNDEF) {
            return err(INVALID_ID_FIELD, format!("The '_id' value cannot be of type {}", type_name(id.t)));
        }
        inner_dollars(&id, "_id")?;
        if was.is_some_and(|w| !w.same(&id)) {
            return err(IMMUTABLE_FIELD, format!("After applying the update, the (immutable) field '_id' was found to have been altered to {}", shown(&id)));
        }
        Ok(())
    }
    /// Refuses a new document with more than one _id.
    fn one_id(&self) -> Res<()> {
        match self {
            Update::Replace(d, _) if iter(d).filter(|e| e.key == b"_id").nth(1).is_some() => bad("Can't have multiple _id fields in one document"),
            _ => Ok(()),
        }
    }
    /// The document an upsert inserts. `given`: see `query::given`.
    pub fn upsert(&self, filter: &M, given: &[(String, V<'static>)]) -> Res<Vec<u8>> {
        self.one_id()?;
        let mut eq = given.to_vec();
        if matches!(self, Update::Replace(..)) {
            if let Some(e) = eq.iter().find(|e| e.0.starts_with("_id.")) {
                return err(NOT_EXACT_VALUE_FIELD, format!("field at '_id' must be exactly specified, field at sub-path '{}'found", e.0));
            }
            eq.retain(|e| e.0 == "_id");
        }
        if eq.iter().any(|e| e.0.is_empty()) {
            return err(ILLEGAL_OPERATION, "Cannot call setValue on the root object");
        }
        let items: Vec<Item> = eq.into_iter().map(|(p, v)| Item { segs: split(&p), op: Op::Set(v), insert_only: false }).collect();
        let mut order: Vec<&Item> = items.iter().collect();
        order.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
        single(order.iter().map(|i| &i.segs))?;
        let mut start = Vec::new();
        edit(&Cx::new(EMPTY, &[], true, false), None, EMPTY, false, &order, 0, &mut start)?;
        let new = self.apply(&start, filter, true)?.0;
        // _id first, made here when nothing gave one
        let mut o = Vec::with_capacity(new.len() + 20);
        let d = o.begin();
        match get(&new, b"_id") {
            Some(id) => o.el(&id),
            None => o.raw(OID, b"_id", &new_oid()),
        }
        iter(&new).filter(|e| e.key != b"_id").for_each(|e| o.el(&e));
        o.end(d);
        Ok(o)
    }
}
/// Refuses fields of a filter of which one is the other, or inside it. They come in the order of `path_cmp`.
fn single<'a>(paths: impl Iterator<Item = &'a Segs>) -> Res<()> {
    let all: Vec<&Segs> = paths.collect();
    let Some(w) = all.windows(2).find(|w| w[1].starts_with(w[0])) else { return Ok(()) };
    let (a, b) = (joined(w[0]), joined(w[1]));
    err(NOT_SINGLE_VALUE_FIELD, if a == b { format!("cannot infer query fields to set, path '{a}' is matched twice") } else { format!("cannot infer query fields to set, both paths '{b}' and '{a}' are matched") })
}
/// Could an upsert take its fields from what a filter gives?
pub fn inferable(given: &[(String, V<'static>)]) -> Res<()> {
    let mut all: Vec<Segs> = given.iter().map(|g| split(&g.0)).collect();
    all.sort_by(|a, b| path_cmp(a, b));
    single(all.iter())
}
const NO_ITEM: &str = "The positional operator did not find the match needed from the query.";
/// A path that an update cannot go to, and why. What is wrong at a path before it is told in its place.
type Wrong = (Segs, Err);
/// The operators with the place of the item that the filter found for each "$" in their paths, and what is wrong with them: there is no
/// such item, or two paths have become one.
fn placed(items: &[Item], at: Option<usize>) -> (Vec<Item>, Option<Wrong>) {
    let Some(at) = at else {
        // (whether one behind an array filter is reached shows only in the document: see Cx::lost)
        let to_match = |p: &Segs| p.iter().take_while(|s| filter_of(s).is_none()).position(|s| &**s == b"$").map(|k| p[..=k].to_vec());
        let first = items.iter().flat_map(paths).filter_map(to_match).min_by(|a, b| path_cmp(a, b));
        return (items.to_vec(), first.map(|p| (p, fault(BAD_VALUE, NO_ITEM))));
    };
    let at: Box<[u8]> = at.to_string().into_bytes().into();
    let place = |s: &Box<[u8]>| if &**s == b"$" { at.clone() } else { s.clone() };
    let mut v: Vec<Item> = items.iter().map(|i| Item { segs: i.segs.iter().map(place).collect(), op: i.op.clone(), insert_only: i.insert_only }).collect();
    v.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
    // (those that do nothing in this document count too)
    let mut all: Vec<&Segs> = v.iter().flat_map(paths).collect();
    all.sort_by(|a, b| path_cmp(a, b));
    // (behind an array filter that shows only in the document, as in edit())
    let plain = |p: &Segs| !p.iter().any(|s| filter_of(s).is_some());
    let one = all.windows(2).filter_map(|w| clash(w[0], w[1]).map(|n| w[1][..n].to_vec())).find(plain);
    let one = one.map(|p| (p.clone(), fault(CONFLICTING_UPDATE_OPERATORS, format!("Update created a conflict at '{}'", joined(&p)))));
    (v, one)
}
/// The paths an operator is about: two for a rename.
fn paths(i: &Item) -> impl Iterator<Item = &Segs> {
    let to = if let Op::Rename(to) = &i.op { Some(&to.segs) } else { None };
    [&i.segs].into_iter().chain(to)
}
/// What the operators make of a document, and whether that counts as a change even if it is the same. `told` gets what they did.
fn operated((items, wrong): (&[Item], Option<Wrong>), filters: &[(String, M)], old: &[u8], insert: bool, told: Option<&mut Told>) -> Res<(Vec<u8>, bool)> {
    let mut list: Vec<&Item> = items.iter().filter(|i| insert || !i.insert_only || i.segs.iter().any(|s| filter_of(s).is_some())).collect();
    let mut cx = Cx::new(old, filters, insert, told.is_some());
    cx.lost = list.iter().any(|i| i.segs.iter().any(|s| &**s == b"$"));
    let mut wrong = Vec::from_iter(wrong);
    // a rename is an unset and a set, or nothing
    let mut extra = vec![];
    if list.iter().any(|i| matches!(i.op, Op::Rename(_))) {
        // the renames that cannot be done, by where they lead
        let mut kept = vec![];
        for i in list {
            if let Op::Rename(to) = &i.op {
                let v = moved(old, &i.segs, to).and_then(|v| match v {
                    Some(_) if to.s == "_id" && !insert => err(IMMUTABLE_FIELD, "Performing an update on the path '_id' would modify the immutable field '_id'"),
                    v => Ok(v),
                });
                match v {
                    Ok(None) => continue,
                    Ok(Some(v)) => {
                        extra.push(Item { segs: to.segs.clone(), op: Op::Moved(v), insert_only: false });
                        if &*i.segs[0] == b"_id" && !insert {
                            // (this shows only once it is at its new place)
                            let after = to.segs.iter().cloned().chain([Box::default()]).collect();
                            wrong.push((after, fault(IMMUTABLE_FIELD, format!("Performing an update on the path '{}' would modify the immutable field '_id'", joined(&i.segs)))));
                            continue;
                        }
                    }
                    Err(e) => {
                        wrong.push((to.segs.clone(), e));
                        continue;
                    }
                }
            }
            kept.push(i);
        }
        list = kept;
        list.extend(&extra);
        list.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
    }
    if let Some((at, e)) = wrong.into_iter().min_by(|a, b| path_cmp(&a.0, &b.0)) {
        list.retain(|i| path_cmp(&i.segs, &at) == Ordering::Less);
        return Err(first_error(&cx, old, &list).unwrap_or(e));
    }
    match changed(&cx, old, &list) {
        Ok((o, deeds)) => {
            if let (Some(t), Some(deeds)) = (told, deeds) {
                let mut b = vec![];
                put_deeds(&deeds, false, &o, &mut b);
                *t = Told::Diff(b);
            }
            Ok((o, cx.forced.get()))
        }
        Err(e) if list.len() < 2 => Err(e),
        Err(e) => Err(first_error(&cx, old, &list).unwrap_or(e)),
    }
}
/// The document with the items applied, if it can be stored so.
fn changed<'a>(cx: &Cx, old: &'a [u8], list: &[&'a Item]) -> Res<(Vec<u8>, Option<Vec<Deed<'a>>>)> {
    let mut o = Vec::with_capacity(old.len() + 64);
    let deeds = edit(cx, None, old, false, list, 0, &mut o)?;
    // a field that is there may change inside
    if list.iter().any(|i| i.segs[0].starts_with(b"$") && (i.segs.len() == 1 || get(old, &i.segs[0]).is_none())) && !cx.insert {
        dollars(&o, Some(old))?;
    }
    if let Some(id) = get(old, b"_id")
        && get(&o, b"_id").is_none_or(|x| (x.t, x.v) != (id.t, id.v))
    {
        return fixed_id(old, &o, list);
    }
    Ok((o, deeds))
}
/// Which mistake of an update that failed to tell: MongoDB goes by the order of the paths, while a document is changed in the order of
/// its own fields, which needs only one pass. So this looks again, one field after the other, but only when there is a mistake.
fn first_error(cx: &Cx, old: &[u8], list: &[&Item]) -> Option<Err> {
    for (small, group) in apart(old, list, 0) {
        // these two are also checked as a whole
        let whole = group[0].segs[0].starts_with(b"$") || &*group[0].segs[0] == b"_id";
        cx.ordered.set(!whole);
        if let Err(e) = changed(cx, if whole { old } else { &small }, group) {
            return Some(e);
        }
    }
    None
}
/// The items, which share segs[..d], by their next name, each time with a document of just that field.
fn apart<'a>(old: &'a [u8], items: &'a [&'a Item], d: usize) -> impl Iterator<Item = (Vec<u8>, &'a [&'a Item])> {
    let mut fields: HashMap<&[u8], El> = HashMap::new();
    iter(old).for_each(|e| {
        fields.entry(e.key).or_insert(e);
    });
    items.chunk_by(move |a, b| a.segs[d] == b.segs[d]).map(move |g| (doc(|o| fields.get(&*g[0].segs[d]).into_iter().for_each(|e| o.el(e))), g))
}
/// What a pipeline made of `old`, with its _id first, and whether that had to be moved or brought back.
pub fn id_first(new: Vec<u8>, old: &[u8]) -> (Vec<u8>, bool) {
    match get(&new, b"_id").or(get(old, b"_id")) {
        Some(id) if iter(&new).next().is_none_or(|e| e.key != b"_id") => {
            let mut o = Vec::with_capacity(new.len() + 24);
            let d = o.begin();
            o.el(&id);
            iter(&new).filter(|e| e.key != b"_id").for_each(|e| o.el(&e));
            o.end(d);
            // also when nothing but the place of its _id was other
            (o, !is_empty(&new))
        }
        _ => (new, false),
    }
}
/// The replacement with an _id first, the old one if it brings none, and the time in empty timestamps.
fn replaced(old: &[u8], u: &[u8], stamp: bool) -> Vec<u8> {
    let mut o = Vec::with_capacity(u.len() + 20);
    let d = o.begin();
    if let Some(id) = get(u, b"_id").or(get(old, b"_id")) {
        o.el(&id);
    }
    for e in iter(u).filter(|e| e.key != b"_id") {
        if stamp && e.t == TS && e.v == [0; 8] { o.raw(TS, e.key, &expr::stamp()) } else { o.el(&e) }
    }
    o.end(d);
    o
}
/// How the change of _id is refused: the path that would change it.
fn fixed_id<T>(old: &[u8], new: &[u8], list: &[&Item]) -> Res<T> {
    let find = |mut d: &'_ [u8], segs: &[Box<[u8]>]| -> Option<V<'static>> {
        for (k, s) in segs.iter().enumerate() {
            let e = get(d, s)?;
            if k + 1 == segs.len() {
                return Some(V::new(e.t, e.v));
            }
            if e.t != DOC && e.t != ARRAY {
                return None;
            }
            d = e.v;
        }
        None
    };
    for i in list.iter().filter(|i| &*i.segs[0] == b"_id") {
        let (a, b) = (find(old, &i.segs), find(new, &i.segs));
        if a.as_ref().is_some_and(|a| b.as_ref().is_none_or(|b| (a.t, &a.b) != (b.t, &b.b))) {
            return err(IMMUTABLE_FIELD, format!("Performing an update on the path '{}' would modify the immutable field '_id'", joined(&i.segs)));
        }
        if a.is_none() && b.is_some() {
            let n = (1..i.segs.len()).rev().find(|n| find(old, &i.segs[..*n]).is_some()).unwrap_or(1);
            let v = find(new, &i.segs[..n]).unwrap_or(V::null());
            let e = El { key: &i.segs[n - 1], ..v.el() };
            return err(IMMUTABLE_FIELD, format!("Updating the path '{}' to {} would modify the immutable field '_id'", joined(&i.segs[..n]), shown(&e)));
        }
    }
    err(IMMUTABLE_FIELD, "Performing an update on the path '_id' would modify the immutable field '_id'")
}
/// Refuses top-level names that start with "$", but for a reference's fields and those `old` has the same.
fn dollars(d: &[u8], old: Option<&[u8]>) -> Res<()> {
    let mut prev: Option<El> = None;
    let mut fields = iter(d).peekable();
    while let Some(e) = fields.next() {
        if e.key.starts_with(b"$") && !old.and_then(|o| get(o, e.key)).is_some_and(|x| (x.t, x.v) == (e.t, e.v)) {
            dollar(&e, prev.map(|p| p.key), fields.peek().map(|n| n.key), &text(e.key))?;
        }
        prev = Some(e);
    }
    Ok(())
}
fn dollar(e: &El, prev: Option<&[u8]>, next: Option<&[u8]>, path: &str) -> Res<()> {
    let string = || if e.t == STR { Ok(()) } else { err(INVALID_DB_REF, format!("The DBRef {} field must be a String, not a {}", text(e.key), type_name(e.t))) };
    match e.key {
        b"$ref" => {
            string()?;
            if next == Some(b"$id") { Ok(()) } else { err(INVALID_DB_REF, "The DBRef $ref field must be followed by a $id field") }
        }
        b"$id" if prev == Some(b"$ref") => Ok(()),
        b"$id" => err(INVALID_DB_REF, "Found $id field without a $ref before it, which is invalid."),
        b"$db" => {
            string()?;
            if prev == Some(b"$id") { Ok(()) } else { err(INVALID_DB_REF, "Found $db field without a $id before it, which is invalid.") }
        }
        k => err(DOLLAR_PREFIXED_FIELD_NAME, format!("The dollar ($) prefixed field '{}' in '{path}' is not allowed in the context of an update's replacement document. Consider using an aggregation pipeline with $replaceWith.", text(k))),
    }
}
/// The same for every name inside _id. A document nested too deeply was refused before.
fn inner_dollars(e: &El, path: &str) -> Res<()> {
    if e.t != DOC && e.t != ARRAY {
        return Ok(());
    }
    let mut prev: Option<El> = None;
    let mut fields = iter(e.v).peekable();
    while let Some(x) = fields.next() {
        if x.key.starts_with(b"$") || x.t == DOC || x.t == ARRAY {
            let path = format!("{path}.{}", text(x.key));
            if e.t == DOC && x.key.starts_with(b"$") {
                dollar(&x, prev.map(|p| p.key), fields.peek().map(|n| n.key), &path)?;
            }
            inner_dollars(&x, &path)?;
        }
        prev = Some(x);
    }
    Ok(())
}
/// The value a rename moves, if it is there. Neither end may be an array's item.
fn moved(root: &[u8], from: &Segs, to: &Path) -> Res<Option<V<'static>>> {
    let array = |w: &str, segs: &Segs, name: &[u8]| {
        let id = get(root, b"_id").map_or("no id".into(), |i| shown(&i));
        bad(format!("The {w} field cannot be an array element, '{}' in doc with {id} has an array field called '{}'", joined(segs), text(name)))
    };
    // the value, or the last one on the way there, and the innermost array on that way
    fn walk<'a>(root: &'a [u8], segs: &Segs) -> (usize, Option<El<'a>>, Option<&'a [u8]>) {
        let (mut last, mut inside) = (El { t: DOC, key: b"", v: root }, None);
        for (k, s) in segs.iter().enumerate() {
            let next = match last.t {
                DOC => get(last.v, s),
                ARRAY => {
                    inside = Some(last.key);
                    place(s).and_then(|i| iter(last.v).nth(i))
                }
                _ => None,
            };
            let Some(e) = next else { return (k, Some(last).filter(|_| k > 0), inside) };
            last = e;
        }
        (segs.len(), Some(last), inside)
    }
    let (n, e, inside) = walk(root, from);
    let Some(e) = e else { return Ok(None) };
    if n < from.len() {
        if e.t == DOC || e.t == ARRAY && place(&from[n]).is_some() {
            return Ok(None);
        }
        return err(PATH_NOT_VIABLE, format!("cannot use the part ({} of {}) to traverse the element ({{{}}})", text(&from[n - 1]), joined(from), shown(&e)));
    }
    if let Some(a) = inside {
        return array("source", from, a);
    }
    if let (_, _, Some(a)) = walk(root, &to.segs) {
        return array("destination", &to.segs, a);
    }
    Ok(Some(V::new(e.t, e.v)))
}

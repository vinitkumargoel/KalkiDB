//! Update documents: operators, replacements and pipelines.
use std::collections::HashMap;
use crate::pipeline::agg;
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::expr::{self, SortSpec};
use crate::storage::log::{Edit, splice};
use crate::language::query::{self, M, Path, key_str, seg_index};
use crate::language::sorting;
use crate::storage::store::MAX_DOC;
use crate::base::work;
use std::cell::Cell;
use std::cmp::Ordering;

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
}
type Segs = Vec<Box<[u8]>>;
pub struct Item {
    segs: Segs,
    op: Op,
    insert_only: bool,
}
pub enum Update {
    Ops { items: Vec<Item>, positional: bool, filters: Vec<(String, M)> },
    /// A whole new document. Empty timestamps in it get the time, unless the command says not to.
    Replace(Vec<u8>, bool),
    Pipe(Vec<agg::Stage>),
}

/// Fields are handled in this order: numbers by size, between the names that sort before and after them.
pub fn seg_cmp(a: &[u8], b: &[u8]) -> Ordering {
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
    format!("{}: {}", text(e.key), expr::json(e))
}
/// The parts of a dotted path that is going to be written.
fn segments(path: &str) -> Res<Segs> {
    if path.is_empty() {
        return err(56, "An empty update path is not valid.");
    }
    if path.bytes().filter(|b| *b == b'.').count() > 255 {
        return err(10396001, "Field paths cannot contain more than 255 '.'");
    }
    if path.split('.').any(str::is_empty) {
        return err(56, format!("The update path '{path}' contains an empty field name, which is not allowed."));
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
    let mut all: Vec<&Segs> = vec![];
    for i in items {
        all.push(&i.segs);
        if let Op::Rename(to) = &i.op {
            all.push(&to.segs);
        }
    }
    let mut sorted = all.clone();
    // sorted, a path comes right before those that lead through it, so neighbours show every clash
    sorted.sort_by(|a, b| path_cmp(a, b));
    if !sorted.windows(2).any(|w| clash(w[0], w[1]).is_some()) {
        return Ok(());
    }
    for (k, p) in all.iter().enumerate() {
        work::spend(k)?;
        if let Some(n) = all[..k].iter().filter_map(|q| clash(q, p)).min() {
            return err(40, format!("Updating the path '{}' would create a conflict at '{}'", joined(p), joined(&p[..n])));
        }
    }
    Ok(())
}
/// The conditions of arrayFilters, by the name they are about.
fn array_filters(list: Option<El>) -> Res<Vec<(String, M)>> {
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
fn top_name<'a>(f: &El<'a>, name: &mut Option<&'a str>) -> Res<()> {
    for e in iter(f.v) {
        let k = key_str(e.key)?;
        if k.starts_with('$') {
            if matches!(k, "$and" | "$or" | "$nor") {
                iter(e.v).try_for_each(|x| top_name(&x, name))?;
            }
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

/// A path that an update by operators writes to, and whether it only adds to an array there.
pub type Touched = (Segs, Adds);
/// Which elements a path's operator can add to an array, for which the oplog tells no more than those.
#[derive(Clone, Copy, PartialEq)]
pub enum Adds {
    No,
    /// $addToSet, at the end
    Set,
    /// $push without $sort, and its $position
    Push(Option<i64>),
}
impl Update {
    /// The paths it writes to, as written: with $ and $[] in them.
    pub fn touched(&self) -> Vec<Touched> {
        let Update::Ops { items, .. } = self else { return vec![] };
        let to = |i: &Item| if let Op::Rename(to) = &i.op { Some((to.segs.clone(), Adds::No)) } else { None };
        let adds = |op: &Op| match op {
            Op::AddToSet(_) => Adds::Set,
            Op::Push { sort: None, pos, .. } => Adds::Push(*pos),
            _ => Adds::No,
        };
        items.iter().flat_map(|i| [Some((i.segs.clone(), adds(&i.op))), to(i)]).flatten().collect()
    }
    /// Gives a pipeline its variables.
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        if let Update::Pipe(p) = self {
            agg::bind(p, vars);
        }
    }
    /// Reads the `u` of an update statement, or a findAndModify's `update`.
    pub fn parse(u: &El, filters: Option<El>) -> Res<Update> {
        let filters = array_filters(filters)?;
        if u.t == ARRAY {
            let p = agg::parse_update(u)?;
            return if filters.is_empty() { Ok(Update::Pipe(p)) } else { err(PARSE, "arrayFilters may not be specified for pipeline-style updates") };
        }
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
                return err(PARSE, format!("The array filter for identifier '{}' was not used in the update {}", f.0, expr::json(u)));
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
                        return bad(format!("Cannot have positional (i.e. '$') element in the first position in path '{path}'"));
                    }
                    if filter_of(&segs[0]).is_some() {
                        return bad(format!("Cannot have array filter identifier (i.e. '$[<id>]') element in the first position in path '{path}'"));
                    }
                    if segs.iter().filter(|s| &***s == b"$").count() > 1 {
                        return bad(format!("Too many positional (i.e. '$') elements found in path '{path}'"));
                    }
                    if let Some(f) = segs.iter().filter_map(|s| filter_of(s)).find(|f| !f.is_empty() && !filters.iter().any(|x| x.0.as_bytes() == *f)) {
                        return bad(format!("No array filter found for identifier '{}' in path '{path}'", text(f)));
                    }
                }
                let op = Self::op(name, path, &segs, &e)?;
                items.push(Item { segs, op, insert_only: name == "$setOnInsert" });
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
                return bad(format!("Found unexpected fields after $each in $addToSet: {}", expr::json(e)));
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
        work::spend(old.len() / 8)?; // it is copied several times
        let mut forced;
        let new = match self {
            Update::Replace(u, stamp) => {
                self.one_id()?;
                // MongoDB compares before it puts _id in its place
                forced = iter(u).next().is_some_and(|e| e.key != b"_id");
                replaced(old, u, *stamp)
            }
            Update::Pipe(p) => {
                let new = agg::apply_update(p, old)?;
                forced = !is_empty(&new); // also when nothing but the place of its _id was other
                match get(&new, b"_id").or(get(old, b"_id")) {
                    Some(id) if iter(&new).next().is_none_or(|e| e.key != b"_id") => {
                        let mut o = Vec::with_capacity(new.len() + 24);
                        let d = o.begin();
                        o.el(&id);
                        iter(&new).filter(|e| e.key != b"_id").for_each(|e| o.el(&e));
                        o.end(d);
                        o
                    }
                    _ => {
                        forced = false;
                        new
                    }
                }
            }
            Update::Ops { items, positional, filters } => {
                let mut fixed: Vec<Item> = vec![];
                if *positional {
                    let at = if insert { None } else { filter.position(old) };
                    let Some(at) = at else {
                        return bad("The positional operator did not find the match needed from the query.");
                    };
                    let at: Box<[u8]> = at.to_string().into_bytes().into();
                    for i in items {
                        let segs = i.segs.iter().map(|s| if &**s == b"$" { at.clone() } else { s.clone() }).collect();
                        fixed.push(Item { segs, op: i.op.clone(), insert_only: i.insert_only });
                    }
                    fixed.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
                }
                let mut list: Vec<&Item> = if *positional { &fixed } else { items }.iter().filter(|i| insert || !i.insert_only || i.segs.iter().any(|s| filter_of(s).is_some())).collect();
                // a rename is an unset and a set, or nothing
                let mut extra = vec![];
                if list.iter().any(|i| matches!(i.op, Op::Rename(_))) {
                    let mut kept = vec![];
                    for i in list {
                        if let Op::Rename(to) = &i.op {
                            let Some(v) = moved(old, &i.segs, to)? else { continue };
                            if to.s == "_id" && !insert {
                                return err(66, "Performing an update on the path '_id' would modify the immutable field '_id'");
                            }
                            extra.push(Item { segs: to.segs.clone(), op: Op::Set(v), insert_only: false });
                        }
                        kept.push(i);
                    }
                    list = kept;
                    list.extend(&extra);
                    list.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
                }
                let mut o = Vec::with_capacity(old.len() + 64);
                let cx = Cx { root: old, filters, insert, forced: Cell::new(false) };
                edit(&cx, None, old, false, &list, 0, &mut o)?;
                forced = cx.forced.get();
                // a field that is there may change inside
                if list.iter().any(|i| i.segs[0].starts_with(b"$") && (i.segs.len() == 1 || get(old, &i.segs[0]).is_none())) && !insert {
                    dollars(&o, Some(old))?;
                }
                if let Some(id) = get(old, b"_id")
                    && get(&o, b"_id").is_none_or(|x| (x.t, x.v) != (id.t, id.v))
                {
                    return fixed_id(old, &o, &list);
                }
                o
            }
        };
        let checked = !insert && matches!(self, Update::Ops { .. });
        let (was, id) = if checked { (None, None) } else { (get(old, b"_id"), get(&new, b"_id")) };
        if let Some(id) = id
            && !was.is_some_and(|w| (w.t, w.v) == (id.t, id.v) && !insert)
        {
            if insert && id.t == ARRAY && !matches!(self, Update::Ops { .. }) && (new != old || matches!(self, Update::Replace(..))) {
                return err(54, "After applying the update to the document, the (immutable) field '_id' was found to be an array or array descendant.");
            }
            if matches!(id.t, ARRAY | REGEX | UNDEF) {
                return err(53, format!("The '_id' value cannot be of type {}", type_name(id.t)));
            }
            inner_dollars(&id, "_id")?;
            if was.is_some_and(|w| !w.same(&id)) {
                return err(66, format!("After applying the update, the (immutable) field '_id' was found to have been altered to {}", shown(&id)));
            }
        }
        if matches!(self, Update::Replace(..)) && !insert {
            dollars(&new, None)?;
        }
        work::check()?;
        if too_deep(&new) {
            return err(15, format!("Document exceeds maximum nesting depth of {MAX_DEPTH}"));
        }
        if new.len() > MAX_DOC {
            return err(10334, format!("Resulting document after update is larger than {MAX_DOC}"));
        }
        Ok((new, forced))
    }
    /// For an update of a few fields: what to put in the place of what in the document, in order, the paths of all fields it is about,
    /// and whether it counts as a change even if there is nothing to do. None: it does more than that, or may fail.
    #[allow(clippy::type_complexity)]
    pub fn edits(&self, old: &[u8]) -> Option<(Vec<Edit>, Vec<&[Box<[u8]>]>, bool)> {
        let Update::Ops { items, positional: false, filters } = self else { return None };
        if items.len() > 16 || !filters.is_empty() {
            return None;
        }
        let place = |b: &[u8]| (b.as_ptr() as usize - old.as_ptr() as usize) as u32;
        let cx = Cx { root: old, filters, insert: false, forced: Cell::new(false) };
        let (mut edits, mut paths) = (vec![], vec![]);
        // the documents and arrays that get longer or shorter, and by how much
        let mut sizes: Vec<(u32, u32, i64)> = vec![];
        for i in items.iter().filter(|i| !i.insert_only) {
            if &*i.segs[0] == b"_id" || matches!(i.op, Op::Rename(_)) || i.segs.iter().any(|s| s.is_empty() || s[0] == b'$') {
                return None;
            }
            paths.push(&i.segs[..]);
            let (mut d, mut array, mut by) = (old, false, 0);
            // what the way there leads through
            let mut through = vec![old];
            for (n, s) in i.segs.iter().enumerate() {
                let last = n + 1 == i.segs.len();
                // (a field may be there twice, and then both change)
                let mut there = iter(d).filter(|e| e.key == &**s);
                let (e, None) = (there.next(), if array { None } else { there.next() }) else { return None };
                let way = Way { up: None, key: s };
                let Some(e) = e else {
                    if array {
                        return None;
                    }
                    if !i.op.creates() {
                        break;
                    }
                    if !last {
                        return None;
                    }
                    let Some(new) = i.op.apply(&cx, None, &way).ok()? else { break };
                    let mut b = Vec::with_capacity(s.len() + new.b.len() + 2);
                    b.raw(new.t, s, &new.b);
                    if new.b.len() / 7 + i.segs.len() >= MAX_DEPTH && deeper(&b[s.len() + 2..], MAX_DEPTH - i.segs.len()) && matches!(new.t, DOC | ARRAY) {
                        return None;
                    }
                    by = b.len() as i64;
                    edits.push(Edit { at: place(d) + d.len() as u32 - 1, out: 0, new: b });
                    break;
                };
                if !last {
                    if !matches!(e.t, DOC | ARRAY) {
                        return None;
                    }
                    (d, array) = (e.v, e.t == ARRAY);
                    through.push(d);
                    continue;
                }
                let end = place(e.v) + e.v.len() as u32;
                // at the end of an array, the most frequent change of all, nothing has to be read but how many there are
                if let Op::Push { each, slice: None, sort: None, pos: None } = &i.op
                    && e.t == ARRAY
                {
                    if each.iter().any(|v| matches!(v.t, DOC | ARRAY) && deeper(&v.b, MAX_DEPTH.saturating_sub(i.segs.len() + 1))) {
                        return None;
                    }
                    if !each.is_empty() {
                        let (mut b, n) = (vec![], iter(e.v).count());
                        each.iter().enumerate().for_each(|(k, v)| b.raw(v.t, &idx(n + k), &v.b));
                        by = b.len() as i64;
                        through.push(e.v);
                        edits.push(Edit { at: end - 1, out: 0, new: b });
                        cx.forced.set(true);
                    }
                    break;
                }
                let new = match i.op.apply(&cx, Some(e), &way).ok()? {
                    None if array => V::new(NULL, &[]),
                    None => {
                        let from = place(e.key) - 1;
                        by = from as i64 - end as i64;
                        edits.push(Edit { at: from, out: end - from, new: vec![] });
                        break;
                    }
                    Some(v) => v,
                };
                if new.t == e.t && new.b[..] == *e.v {
                    break;
                }
                by = new.b.len() as i64 - e.v.len() as i64;
                if matches!(new.t, DOC | ARRAY) {
                    if deeper(&new.b, MAX_DEPTH.saturating_sub(i.segs.len())) {
                        return None;
                    }
                    if new.t == e.t {
                        let at = place(e.v);
                        edits.extend(splice::between(e.v, &new.b, old.len() / 4)?.into_iter().map(|x| Edit { at: x.at + at, ..x }));
                        break;
                    }
                }
                if new.t == e.t {
                    edits.push(Edit { at: place(e.v), out: e.v.len() as u32, new: new.b.to_vec() });
                } else {
                    let mut b = Vec::with_capacity(e.key.len() + new.b.len() + 2);
                    b.raw(new.t, e.key, &new.b);
                    let from = place(e.key) - 1;
                    edits.push(Edit { at: from, out: end - from, new: b });
                }
            }
            if by != 0 {
                for d in through {
                    match sizes.iter_mut().find(|x| x.0 == place(d)) {
                        Some(x) => x.2 += by,
                        None => sizes.push((place(d), d.len() as u32, by)),
                    }
                }
            }
        }
        if sizes.first().is_some_and(|s| s.1 as i64 + s.2 > MAX_DOC as i64) {
            return None;
        }
        edits.extend(sizes.iter().filter(|s| s.2 != 0).map(|s| Edit { at: s.0, out: 4, new: ((s.1 as i64 + s.2) as u32).to_le_bytes().to_vec() }));
        edits.sort_by_key(|e| e.at); // (what comes at one place stays in its order)
        // "a.0" and "a.00" may be one place, but only the first is looked up here
        edits.windows(2).all(|w| w[0].at + w[0].out <= w[1].at).then_some((edits, paths, cx.forced.get()))
    }
    /// Refuses a new document with more than one _id.
    fn one_id(&self) -> Res<()> {
        match self {
            Update::Replace(d, _) if iter(d).filter(|e| e.key == b"_id").nth(1).is_some() => bad("Can't have multiple _id fields in one document"),
            _ => Ok(()),
        }
    }
    /// The document an upsert inserts.
    pub fn upsert(&self, filter: &M) -> Res<Vec<u8>> {
        self.one_id()?;
        let mut eq = vec![];
        if !filter.never() {
            filter.equalities(&mut eq);
        }
        if matches!(self, Update::Replace(..)) {
            if let Some(e) = eq.iter().find(|e| e.0.starts_with("_id.")) {
                return err(111, format!("field at '_id' must be exactly specified, field at sub-path '{}'found", e.0));
            }
            eq.retain(|e| e.0 == "_id");
        }
        if eq.iter().any(|e| e.0.is_empty()) {
            return err(20, "Cannot call setValue on the root object");
        }
        let items: Vec<Item> = eq.into_iter().map(|(p, v)| Item { segs: split(&p), op: Op::Set(v), insert_only: false }).collect();
        let mut order: Vec<&Item> = items.iter().collect();
        order.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
        if let Some(w) = order.windows(2).find(|w| w[1].segs.starts_with(&w[0].segs)) {
            let (a, b) = (joined(&w[0].segs), joined(&w[1].segs));
            return err(54, if a == b { format!("cannot infer query fields to set, path '{a}' is matched twice") } else { format!("cannot infer query fields to set, both paths '{b}' and '{a}' are matched") });
        }
        let mut start = Vec::new();
        edit(&Cx { root: EMPTY, filters: &[], insert: true, forced: Cell::new(false) }, None, EMPTY, false, &order, 0, &mut start)?;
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
            return err(66, format!("Performing an update on the path '{}' would modify the immutable field '_id'", joined(&i.segs)));
        }
        if a.is_none() && b.is_some() {
            let n = (1..i.segs.len()).rev().find(|n| find(old, &i.segs[..*n]).is_some()).unwrap_or(1);
            let v = find(new, &i.segs[..n]).unwrap_or(V::null());
            let e = El { key: &i.segs[n - 1], ..v.el() };
            return err(66, format!("Updating the path '{}' to {} would modify the immutable field '_id'", joined(&i.segs[..n]), shown(&e)));
        }
    }
    err(66, "Performing an update on the path '_id' would modify the immutable field '_id'")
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
    let string = || if e.t == STR { Ok(()) } else { err(55, format!("The DBRef {} field must be a String, not a {}", text(e.key), type_name(e.t))) };
    match e.key {
        b"$ref" => {
            string()?;
            if next == Some(b"$id") { Ok(()) } else { err(55, "The DBRef $ref field must be followed by a $id field") }
        }
        b"$id" if prev == Some(b"$ref") => Ok(()),
        b"$id" => err(55, "Found $id field without a $ref before it, which is invalid."),
        b"$db" => {
            string()?;
            if prev == Some(b"$id") { Ok(()) } else { err(55, "Found $db field without a $id before it, which is invalid.") }
        }
        k => err(52, format!("The dollar ($) prefixed field '{}' in '{path}' is not allowed in the context of an update's replacement document. Consider using an aggregation pipeline with $replaceWith.", text(k))),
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
        return err(28, format!("cannot use the part ({} of {}) to traverse the element ({{{}}})", text(&from[n - 1]), joined(from), shown(&e)));
    }
    if let Some(a) = inside {
        return array("source", from, a);
    }
    if let (_, _, Some(a)) = walk(root, &to.segs) {
        return array("destination", &to.segs, a);
    }
    Ok(Some(V::new(e.t, e.v)))
}

pub fn new_oid() -> [u8; 12] {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static N: AtomicU32 = AtomicU32::new(0);
    static R: OnceLock<u64> = OnceLock::new();
    let r = R.get_or_init(expr::random_u64);
    let mut o = [0u8; 12];
    let now = (crate::engine::exec::now_ms() / 1000) as u32;
    o[..4].copy_from_slice(&now.to_be_bytes());
    o[4..9].copy_from_slice(&r.to_le_bytes()[..5]);
    o[9..].copy_from_slice(&N.fetch_add(1, Relaxed).to_be_bytes()[1..]);
    o
}

/// What the parts of an edit share.
struct Cx<'a> {
    root: &'a [u8],
    filters: &'a [(String, M)],
    insert: bool,
    /// Something counts as changed whatever its value is.
    forced: Cell<bool>,
}
impl Cx<'_> {
    /// The item makes the field when it is missing.
    fn creates(&self, i: &Item) -> bool {
        i.op.creates() && (self.insert || !i.insert_only)
    }
    fn id(&self) -> String {
        get(self.root, b"_id").map_or("{no id}".into(), |i| format!("{{{}}}", shown(&i)))
    }
}
/// The names on the way to where an edit is, for messages.
#[derive(Clone, Copy)]
struct Way<'a> {
    up: Option<&'a Way<'a>>,
    key: &'a [u8],
}
impl Way<'_> {
    fn path(&self) -> String {
        match self.up {
            Some(u) => format!("{}.{}", u.path(), text(self.key)),
            None => text(self.key).into(),
        }
    }
}
fn on(way: Option<&Way>, segs: &[Box<[u8]>]) -> String {
    match way {
        Some(w) if segs.is_empty() => w.path(),
        Some(w) => format!("{}.{}", w.path(), joined(segs)),
        None => joined(segs),
    }
}
/// Why the items, which go on from segs[d], cannot go through a value that is no document or array, or is missing.
fn blocked(cx: &Cx, e: Option<&El>, way: &Way, items: &[&Item], d: usize) -> Res<()> {
    for i in items {
        let rest = &i.segs[d..];
        if let Some(k) = rest.iter().position(|s| filter_of(s).is_some()) {
            return bad(match e {
                Some(e) if k == 0 => format!("Cannot apply array updates to non-array element {}", shown(e)),
                _ => format!("The path '{}' must exist in the document in order to apply array updates.", on(Some(way), &rest[..k])),
            });
        }
        let Some(e) = e else { continue };
        if cx.creates(i) {
            return err(28, format!("Cannot create field '{}' in element {{{}}}", text(&rest[0]), shown(e)));
        }
        if i.op.strict() {
            return err(28, format!("Cannot use the part ({}) of ({}) to traverse the element ({{{}}})", text(&rest[0]), on(Some(way), rest), shown(e)));
        }
    }
    Ok(())
}

/// Copies a document or array into o with the items (which share segs[..d]) applied.
fn edit(cx: &Cx, way: Option<&Way>, old: &[u8], array: bool, items: &[&Item], d: usize, o: &mut Vec<u8>) -> Res<()> {
    let start = o.begin();
    let mut used = vec![false; items.len()];
    let mut n = 0;
    // many fields of a document are looked up by their names
    let named = (!array && items.len() > 16).then(|| {
        let mut m: HashMap<&[u8], Vec<usize>> = HashMap::new();
        items.iter().enumerate().for_each(|(k, i)| m.entry(&i.segs[d]).or_default().push(k));
        m
    });
    for e in iter(old) {
        let near = named.as_ref().map(|m| m.get(e.key).map_or(&[][..], |v| v));
        let count = near.map_or(items.len(), <[usize]>::len);
        work::spend(1 + count)?;
        let mut mine: Vec<&Item> = vec![];
        let mut by_filter = false;
        for k in (0..count).map(|k| near.map_or(k, |v| v[k])) {
            let i = items[k];
            let s = &i.segs[d];
            let hit = if &**s == e.key {
                true
            } else if !array {
                false
            } else if let Some(name) = filter_of(s) {
                by_filter = true;
                used[k] = true;
                name.is_empty()
                    || cx.filters.iter().find(|f| f.0.as_bytes() == name).is_some_and(|(_, f)| {
                        let mut w = Vec::new();
                        let a = w.begin();
                        w.raw(e.t, name, e.v);
                        w.end(a);
                        f.matches(&w)
                    })
            } else {
                s[0] == b'0' && place(s) == Some(n)
            };
            if hit {
                used[k] = true;
                mine.push(i);
            }
        }
        n += 1;
        if mine.is_empty() {
            o.el(&e);
            continue;
        }
        let here = Way { up: way, key: if by_filter { e.key } else { &mine[0].segs[d] } };
        // "a.0" and "a.$[]" only turn out to be one place here
        if mine.len() > 1 {
            // but "a.0" and "a.00" are two, one after the other
            let apart = !by_filter && mine.windows(2).all(|w| w[0].segs[d] != w[1].segs[d]) && mine.iter().all(|i| i.segs.len() == d + 1);
            if !apart && mine.iter().any(|i| i.segs.len() == d + 1) {
                return err(40, format!("Update created a conflict at '{}'", here.path()));
            }
            if by_filter {
                mine.sort_by(|a, b| path_cmp(&a.segs[d + 1..], &b.segs[d + 1..]));
            }
        }
        if mine[0].segs.len() == d + 1 {
            let does = |i: &Item| cx.insert || !i.insert_only;
            let mut now = if does(mine[0]) { mine[0].op.apply(cx, Some(e), &here)? } else { Some(V::of(e)) };
            for i in mine[1..].iter().filter(|i| does(i)) {
                now = i.op.apply(cx, now.as_ref().map(|v| El { key: e.key, ..v.el() }), &here)?;
            }
            match now {
                Some(v) => o.raw(v.t, e.key, &v.b),
                None if array => o.raw(NULL, e.key, &[]),
                None => {}
            }
        } else if e.t == ARRAY || e.t == DOC && filter_of(&mine[0].segs[d + 1]).is_none() {
            o.raw(e.t, e.key, &[]);
            edit(cx, Some(&here), e.v, e.t == ARRAY, &mine, d + 1, o)?;
        } else {
            blocked(cx, Some(&e), &here, &mine, d + 1)?;
            o.el(&e);
        }
    }
    let mut k = 0;
    while k < items.len() {
        let s = &items[k].segs[d];
        if used[k] || array && filter_of(s).is_some() {
            k += 1;
            continue;
        }
        let end = (k..items.len()).find(|&j| items[j].segs[d] != *s).unwrap_or(items.len());
        let group = &items[k..end];
        work::spend(1 + (end - k))?;
        if o.len() > 2 * MAX_DOC {
            return err(10334, format!("Resulting document after update is larger than {MAX_DOC}"));
        }
        k = end;
        let here = Way { up: way, key: s };
        blocked(cx, None, &here, group, d + 1)?;
        let i = if array { place(s) } else { None };
        if let (true, None, Some(way)) = (array, i, way) {
            blocked(cx, Some(&El { t: ARRAY, key: way.key, v: old }), way, group, d)?;
        }
        if !group.iter().any(|i| cx.creates(i)) {
            continue;
        }
        if group.len() > 1 && group.iter().any(|i| i.segs.len() == d + 1) || i.is_some_and(|i| i < n) {
            return err(40, format!("Update created a conflict at '{}'", here.path()));
        }
        let at;
        let mut key: &[u8] = s;
        if let Some(i) = i {
            if i > n + 1_500_000 {
                return err(34, "can't backfill more than 1500000 elements");
            }
            while n < i {
                o.raw(NULL, &idx(n), &[]);
                n += 1;
            }
            at = idx(n);
            key = &at;
            n += 1;
        }
        if group[0].segs.len() == d + 1 {
            if let Some(v) = group[0].op.apply(cx, None, &here)? {
                o.raw(v.t, key, &v.b);
            }
        } else {
            o.raw(DOC, key, &[]);
            edit(cx, Some(&here), EMPTY, false, group, d + 1, o)?;
        }
    }
    o.end(start);
    Ok(())
}

impl Op {
    /// Makes the field when it is missing.
    fn creates(&self) -> bool {
        !matches!(self, Op::Unset | Op::Pull(..) | Op::PullAll(_) | Op::Pop(_) | Op::Rename(_))
    }
    /// Cannot go through a value that is no document or array.
    fn strict(&self) -> bool {
        matches!(self, Op::Pull(..) | Op::PullAll(_) | Op::Pop(_))
    }
    fn apply(&self, cx: &Cx, old: Option<El>, way: &Way) -> Res<Option<V<'static>>> {
        let same = |e: El| Ok(Some(V::new(e.t, e.v)));
        let array = || match old {
            None => Ok(vec![]),
            Some(e) if e.t == ARRAY => Ok(iter(e.v).collect::<Vec<El>>()),
            Some(e) => Err(type_name(e.t)),
        };
        Ok(Some(match self {
            Op::Set(v) => v.clone(),
            Op::Unset | Op::Rename(_) => {
                cx.forced.set(true); // even a null in an array
                return Ok(None);
            }
            Op::Inc(v) | Op::Mul(v) => {
                let inc = matches!(self, Op::Inc(_));
                let name = if inc { "$inc" } else { "$mul" };
                match old {
                    None if inc => v.clone(),
                    None => expr::multiply(&v.el(), &El { t: I32, key: b"", v: &[0; 4] }),
                    Some(e) if e.is_num() => {
                        let r = if inc { expr::add(&e, &v.el()) } else { expr::multiply(&e, &v.el()) };
                        if r.t == DOUBLE && e.is_int() && v.el().is_int() {
                            return bad(format!("Failed to apply {name} operations to current value ((Number{}){}) for document {}", if e.t == I32 { "Int" } else { "Long" }, expr::json(&e), cx.id()));
                        }
                        // -0.0 and 1.0 stay as they are when nothing is added
                        if r.t == e.t && (r.t == DOUBLE && r.el().as_f64() == e.as_f64() || r.t == DEC && !e.as_f64().is_nan() && r.el().cmp(&e).is_eq()) {
                            return same(e);
                        }
                        if r.el().as_f64().is_nan() {
                            cx.forced.set(true); // NaN is not even the same as itself
                        }
                        r
                    }
                    Some(e) => {
                        return err(TYPE, format!("Cannot apply {name} to a value of non-numeric type. {} has the field '{}' of non-numeric type {}", cx.id(), text(e.key), type_name(e.t)));
                    }
                }
            }
            Op::Min(v) | Op::Max(v) => match old {
                Some(e) if (v.el().cmp(&e) == Ordering::Less) != matches!(self, Op::Min(_)) || v.el().same(&e) => return same(e),
                _ => v.clone(),
            },
            Op::Date(false) => {
                cx.forced.set(true); // counts as a change within the same millisecond too
                V::date(expr::now())
            }
            Op::Date(true) => V::new(TS, &expr::stamp()),
            Op::Bit(ops) => {
                let (mut i, mut long) = match old {
                    None => (0, false),
                    Some(e) if e.is_int() => (e.as_i64().unwrap(), e.t == I64),
                    Some(e) => {
                        let id = get(cx.root, b"_id").map_or("INVALID-MUTABLE-ELEMENT".into(), |i| shown(&i));
                        return bad(format!("Cannot apply $bit to a value of non-integral type.{id} has the field {} of non-integer type {}", text(e.key), type_name(e.t)));
                    }
                };
                for (k, x, l) in ops {
                    long |= l;
                    i = match k {
                        0 => i & x,
                        1 => i | x,
                        _ => i ^ x,
                    };
                }
                if long { V::i64(i) } else { V::i32(i as i32) }
            }
            Op::Push { each, slice, sort, pos } => {
                let mut v = match array() {
                    Ok(v) => v,
                    Err(t) => return bad(format!("The field '{}' must be an array but is of type {t} in document {}", way.path(), cx.id())),
                };
                if !each.is_empty() || sort.is_some() && !v.is_empty() {
                    cx.forced.set(true);
                }
                let at = match pos {
                    None => v.len(),
                    Some(p) if *p < 0 => (v.len() as i64 + p).max(0) as usize,
                    Some(p) => (*p as usize).min(v.len()),
                };
                v.splice(at..at, each.iter().map(V::el));
                if let Some(s) = sort {
                    v = sorting::sorted(v, s);
                }
                match slice {
                    Some(n) if *n >= 0 => v.truncate(*n as usize),
                    Some(n) => drop(v.drain(..v.len().saturating_sub(n.unsigned_abs() as usize))),
                    None => {}
                }
                V::array(v.into_iter().map(V::of))
            }
            Op::AddToSet(each) => {
                let mut v = match array() {
                    Ok(v) => v,
                    Err(t) => return bad(format!("Cannot apply $addToSet to non-array field. Field named '{}' has non-array type {t}", text(old.map_or(way.key, |e| e.key)))),
                };
                let n = v.len();
                if each.len() < 16 {
                    for x in each {
                        work::spend(v.len())?;
                        if !v.iter().any(|y| y.same(&x.el())) {
                            v.push(x.el());
                        }
                    }
                } else {
                    work::spend(n + each.len())?;
                    let mut seen: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
                    v.iter().enumerate().for_each(|(i, y)| seen.entry(y.hash()).or_default().push(i));
                    for x in each {
                        let same = seen.entry(x.el().hash()).or_default();
                        if !same.iter().any(|&i| v[i].same(&x.el())) {
                            same.push(v.len());
                            v.push(x.el());
                        }
                    }
                }
                match old {
                    Some(e) if v.len() == n => return same(e),
                    _ => V::array(v.into_iter().map(V::of)),
                }
            }
            Op::Pull(..) | Op::PullAll(_) => {
                // an $unset of the same array item under another spelling (a.0, a.00) has taken it away
                let Some(e) = old else { return Ok(None) };
                let mut v = match array() {
                    Ok(v) => v,
                    Err(_) => return bad("Cannot apply $pull to a non-array value"),
                };
                let n = v.len();
                match self {
                    Op::Pull(m, items) => v.retain(|x| !m.takes(x, *items)),
                    Op::PullAll(p) => {
                        work::spend(n + p.len())?;
                        let p = V::array(p.iter().map(|y| V::of(y.el())));
                        let all = crate::language::sets::Index::of(&p.b);
                        v.retain(|x| !all.has(&p.b, x));
                    }
                    _ => {}
                }
                if v.len() == n {
                    return same(e);
                }
                V::array(v.into_iter().map(V::of))
            }
            Op::Pop(first) => {
                let Ok(mut v) = array() else {
                    return err(TYPE, format!("Path '{}' contains an element of non-array type '{}'", way.path(), type_name(old.unwrap().t)));
                };
                if !v.is_empty() {
                    v.remove(if *first { 0 } else { v.len() - 1 });
                }
                V::array(v.into_iter().map(V::of))
            }
        }))
    }
}

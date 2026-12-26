//! Update documents: operators, replacements and pipelines.
use crate::agg;
use crate::bson::*;
use crate::err::*;
use crate::expr::{self, SortSpec};
use crate::query::{self, M, key_str, seg_index};
use crate::work;
use std::cmp::Ordering;

const MAX_DOC: usize = 16_777_216;

enum Op {
    Set(V<'static>),
    Unset,
    Inc(V<'static>),
    Mul(V<'static>),
    Min(V<'static>),
    Max(V<'static>),
    Push { each: Vec<V<'static>>, slice: Option<i64>, sort: Option<SortSpec>, pos: Option<i64> },
    AddToSet(Vec<V<'static>>),
    /// The flag: a condition, not a value to be equal to.
    Pull(M, bool),
    PullAll(Vec<V<'static>>),
    Pop(bool),
    Date(bool),
    Bit(Vec<(u8, i64, bool)>),
    Rename(String),
}
pub struct Item {
    path: String,
    segs: Vec<Box<[u8]>>,
    op: Op,
    insert_only: bool,
}
pub enum Update {
    Ops { items: Vec<Item>, positional: bool, filters: Vec<(String, M)> },
    Replace(Vec<u8>),
    Pipe(Vec<agg::Stage>),
}

pub fn seg_cmp(a: &[u8], b: &[u8]) -> Ordering {
    match (seg_index(a), seg_index(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => a.cmp(b),
    }
}
fn path_cmp(a: &[Box<[u8]>], b: &[Box<[u8]>]) -> Ordering {
    a.iter().zip(b).map(|(x, y)| seg_cmp(x, y)).find(|o| *o != Ordering::Equal).unwrap_or(a.len().cmp(&b.len()))
}
/// The parts of a dotted path that is going to be written.
fn segments(path: &str) -> Res<Vec<Box<[u8]>>> {
    if path.is_empty() || path.split('.').any(str::is_empty) {
        return err(56, format!("The update path '{path}' contains an empty field name, which is not allowed."));
    }
    if path.contains('\0') {
        return bad("Field names cannot contain null bytes");
    }
    let v: Vec<Box<[u8]>> = path.split('.').map(|s| s.as_bytes().into()).collect();
    if v.len() > MAX_DEPTH {
        return err(15, "the update path is nested too deeply");
    }
    if let Some(s) = v.iter().find(|s| s.starts_with(b"$[") && !s.ends_with(b"]")) {
        return bad(format!("Cannot use '{}' in the path '{path}': the array filter's name has no closing bracket", String::from_utf8_lossy(s)));
    }
    Ok(v)
}

const OPERATORS: [&str; 15] = ["$set", "$setOnInsert", "$unset", "$inc", "$mul", "$min", "$max", "$currentDate", "$rename", "$push", "$addToSet", "$pull", "$pullAll", "$pop", "$bit"];
fn altered<T>(id: &El) -> Res<T> {
    err(66, format!("After applying the update, the (immutable) field '_id' was found to have been altered to _id: {}", expr::json(id)))
}
/// A path that an update by operators writes to, and whether it only adds to an array there.
pub type Touched = (Vec<Box<[u8]>>, bool);
impl Update {
    /// The paths it writes to, as written: with $ and $[] in them.
    pub fn touched(&self) -> Vec<Touched> {
        let Update::Ops { items, .. } = self else { return vec![] };
        let to = |i: &Item| if let Op::Rename(to) = &i.op { Some((to.split('.').map(|s| s.as_bytes().into()).collect(), false)) } else { None };
        items.iter().flat_map(|i| [Some((i.segs.clone(), matches!(i.op, Op::Push { .. } | Op::AddToSet(_)))), to(i)]).flatten().collect()
    }
    /// Reads the `u` of an update statement, or a findAndModify's `update`.
    pub fn parse(u: &El, filters: Option<El>) -> Res<Update> {
        if u.t == ARRAY {
            if filters.is_some_and(|f| !is_empty(f.v)) {
                return err(PARSE, "arrayFilters may not be specified for pipeline-style updates");
            }
            return Ok(Update::Pipe(agg::parse_update(u)?));
        }
        if u.t != DOC {
            return err(PARSE, "Update argument must be either an object or an array");
        }
        if !iter(u.v).next().is_some_and(|e| e.key.starts_with(b"$")) {
            if let Some(e) = iter(u.v).find(|e| e.key.starts_with(b"$")) {
                return err(
                    52,
                    format!("The dollar ($) prefixed field '{}' is not allowed in the context of an update's replacement document. Consider using an aggregation pipeline with $replaceWith.", key_str(e.key)?),
                );
            }
            return Ok(Update::Replace(u.v.to_vec()));
        }
        let mut items: Vec<Item> = vec![];
        for op in iter(u.v) {
            let name = key_str(op.key)?;
            if !OPERATORS.contains(&name) {
                return err(PARSE, format!("Unknown modifier: {name}. Expected a valid update modifier or pipeline-style update specified as an array"));
            }
            if op.t != DOC {
                return err(PARSE, format!("Modifiers operate on fields but we found type {} instead. For example: {{$mod: {{<field>: ...}}}} not {{{name}: {}}}", type_name(op.t), expr::json(&op)));
            }
            for e in iter(op.v) {
                let path = key_str(e.key)?;
                let segs = segments(path)?;
                if &*segs[0] == b"$" {
                    return bad(format!("Cannot have positional (i.e. '$') element in the first position in path '{path}'"));
                }
                let own = || V::new(e.t, e.v);
                let num = |w: &str| if e.is_num() { Ok(own()) } else { err(TYPE, format!("Cannot {w} with non-numeric argument: {{{path}: {}}}", expr::json(&e))) };
                let o = match name {
                    "$set" | "$setOnInsert" => Op::Set(own()),
                    "$unset" => Op::Unset,
                    "$inc" => Op::Inc(num("increment")?),
                    "$mul" => Op::Mul(num("multiply")?),
                    "$min" => Op::Min(own()),
                    "$max" => Op::Max(own()),
                    "$currentDate" => match e.t {
                        BOOL => Op::Date(false),
                        DOC if opt_str(e.v, "$type") == Some("date") => Op::Date(false),
                        DOC if opt_str(e.v, "$type") == Some("timestamp") => Op::Date(true),
                        _ => return bad("The '$type' string field is required to be 'date' or 'timestamp'"),
                    },
                    "$rename" => match e.as_str() {
                        Some(to) => {
                            if segments(to)?.iter().chain(&segs).any(|s| &**s == b"$" || s.starts_with(b"$[")) {
                                return bad(format!("The source and destination fields for $rename may not be dynamic: {path}: {}", expr::json(&e)));
                            }
                            Op::Rename(to.into())
                        }
                        None => return bad(format!("The 'to' field for $rename must be a string: {path}: {}", expr::json(&e))),
                    },
                    "$push" | "$addToSet" => Self::push(name, &e)?,
                    "$pull" => Op::Pull(query::item(&e)?, e.t == REGEX || query::is_ops(&e)),
                    "$pullAll" => {
                        if e.t != ARRAY {
                            return bad(format!("$pullAll requires an array argument but was given a {}", type_name(e.t)));
                        }
                        Op::PullAll(iter(e.v).map(|x| V::new(x.t, x.v)).collect())
                    }
                    "$pop" => match e.as_i64() {
                        Some(1) => Op::Pop(false),
                        Some(-1) => Op::Pop(true),
                        _ => return err(PARSE, format!("$pop expects 1 or -1, found: {}", expr::json(&e))),
                    },
                    "$bit" => {
                        let mut b = vec![];
                        for x in e.items() {
                            let k = match x.key {
                                b"and" => 0,
                                b"or" => 1,
                                b"xor" => 2,
                                _ => return bad("The $bit modifier only supports 'and', 'or', and 'xor'"),
                            };
                            match x.as_i64() {
                                Some(i) if x.is_int() => b.push((k, i, x.t == I64)),
                                _ => return bad("The $bit modifier field must be an Integer(32/64 bit)"),
                            }
                        }
                        Op::Bit(b)
                    }
                    _ => unreachable!("not in OPERATORS"),
                };
                items.push(Item { path: path.into(), segs, op: o, insert_only: name == "$setOnInsert" });
            }
        }
        // Fields are handled in name order, numbers as numbers.
        items.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
        // In this order a path comes right before those that lead through it, so neighbours show every clash.
        for w in items.windows(2) {
            if w[1].segs.starts_with(&w[0].segs) {
                return err(40, format!("Updating the path '{}' would create a conflict at '{}'", w[1].path, w[0].path));
            }
        }
        if items.iter().any(|i| matches!(i.op, Op::Rename(_))) {
            let mut all: Vec<(Vec<Box<[u8]>>, Option<&str>)> = items.iter().map(|i| (i.segs.clone(), None)).collect();
            for i in &items {
                if let Op::Rename(to) = &i.op {
                    all.push((segments(to)?, Some(to)));
                }
            }
            all.sort_by(|a, b| path_cmp(&a.0, &b.0));
            if let Some(w) = all.windows(2).find(|w| w[1].0.starts_with(&w[0].0)) {
                let to = w[0].1.or(w[1].1).unwrap_or("");
                return err(40, format!("Updating the path '{to}' would create a conflict at '{to}'"));
            }
        }
        let positional = items.iter().any(|i| i.segs.iter().any(|s| &**s == b"$"));
        let mut fs = vec![];
        for f in filters.iter().flat_map(|f| f.items()) {
            let Some(first) = f.items().next() else { return err(PARSE, "Cannot use an expression without a top-level field name in arrayFilters") };
            let name = key_str(first.key)?.split('.').next().unwrap().to_string();
            if fs.iter().any(|f: &(String, M)| f.0 == name) {
                return err(PARSE, format!("Found multiple array filters with the same top-level field name {name}"));
            }
            fs.push((name, query::parse(f.v)?));
        }
        for i in &items {
            for s in &i.segs {
                if let Some(n) = s.strip_prefix(b"$[").and_then(|s| s.strip_suffix(b"]")).filter(|n| !n.is_empty() && !fs.iter().any(|f| f.0.as_bytes() == *n)) {
                    return bad(format!("No array filter found for identifier '{}' in path '{}'", String::from_utf8_lossy(n), i.path));
                }
            }
        }
        let used = |n: &str| items.iter().any(|i| i.segs.iter().any(|s| s.strip_prefix(b"$[").and_then(|s| s.strip_suffix(b"]")) == Some(n.as_bytes())));
        if let Some((name, _)) = fs.iter().find(|f| !used(&f.0)) {
            return err(PARSE, format!("The array filter for identifier '{name}' was not used in the update {}", expr::json(u)));
        }
        Ok(Update::Ops { items, positional, filters: fs })
    }
    /// Gives a pipeline its variables.
    pub fn bind(&mut self, vars: &[(String, V<'static>)]) {
        if let Update::Pipe(p) = self {
            agg::bind(p, vars);
        }
    }
    fn push(name: &str, e: &El) -> Res<Op> {
        let each = if e.t == DOC { get(e.v, b"$each") } else { None };
        let Some(each) = each else {
            let v = vec![V::new(e.t, e.v)];
            return Ok(if name == "$push" { Op::Push { each: v, slice: None, sort: None, pos: None } } else { Op::AddToSet(v) });
        };
        if each.t != ARRAY {
            return bad(format!("The argument to $each in {name} must be an array but it was of type: {}", type_name(each.t)));
        }
        let vals = iter(each.v).map(|x| V::new(x.t, x.v)).collect();
        if name == "$addToSet" {
            return Ok(Op::AddToSet(vals));
        }
        let int = |k: &str| match get(e.v, k.as_bytes()) {
            None => Ok(None),
            Some(x) => x.as_i64().map_or_else(|| bad(format!("The value for {k} must be an integer value but was given type: {}", type_name(x.t))), |i| Ok(Some(i))),
        };
        if let Some(x) = iter(e.v).find(|x| !matches!(x.key, b"$each" | b"$slice" | b"$sort" | b"$position")) {
            return bad(format!("Unrecognized clause in $push: {}", key_str(x.key)?));
        }
        let sort = get(e.v, b"$sort").map(|s| expr::parse_sort(&s)).transpose()?;
        Ok(Op::Push { each: vals, slice: int("$slice")?, sort, pos: int("$position")? })
    }

    /// The document after the update, and whether an operator wrote to it, maybe what was there before. `insert` is set when
    /// an upsert is making a new one.
    pub fn apply(&self, old: &[u8], filter: &M, insert: bool) -> Res<(Vec<u8>, bool)> {
        let mut wrote = false;
        let new = match self {
            Update::Replace(u) => {
                let id = get(old, b"_id");
                let mut o = Vec::with_capacity(u.len() + 20);
                let d = o.begin();
                if let Some(id) = id.or(get(u, b"_id")) {
                    if get(u, b"_id").is_some_and(|x| !x.same(&id)) {
                        return altered(&get(u, b"_id").unwrap());
                    }
                    o.el(&get(u, b"_id").unwrap_or(id));
                }
                iter(u).filter(|e| e.key != b"_id").for_each(|e| if e.t == TS && e.v == [0; 8] { o.raw(TS, e.key, &expr::stamp()) } else { o.el(&e) });
                o.end(d);
                o
            }
            Update::Pipe(p) => {
                let new = agg::apply_update(p, old, &mut wrote)?;
                if let Some((a, b)) = get(old, b"_id").zip(get(&new, b"_id")).filter(|(a, b)| !a.same(b)) {
                    return if a.t == ARRAY || b.t == ARRAY && !insert { err(53, "The '_id' value cannot be of type array") } else { altered(&b) };
                }
                new
            }
            Update::Ops { items, positional, filters } => {
                let fixed: Vec<Item>;
                let mut list: Vec<&Item> = items.iter().filter(|i| insert || !i.insert_only).collect();
                if *positional {
                    let mut v = vec![];
                    for i in items {
                        let mut segs = i.segs.clone();
                        while let Some(k) = segs.iter().position(|s| &**s == b"$") {
                            let pre = segs[..k].iter().map(|s| String::from_utf8_lossy(s)).collect::<Vec<_>>().join(".");
                            let Some(n) = filter.position(old, &pre) else {
                                return bad("The positional operator did not find the match needed from the query.");
                            };
                            segs[k] = n.to_string().into_bytes().into();
                        }
                        v.push(segs);
                    }
                    fixed = items.iter().zip(v).map(|(i, segs)| Item { path: i.path.clone(), segs, op: i.op.copy(), insert_only: i.insert_only }).collect();
                    list = fixed.iter().filter(|i| insert || !i.insert_only).collect();
                }
                // a rename is an unset and a set
                let mut extra = vec![];
                for i in &list {
                    if let Op::Rename(to) = &i.op {
                        check_rename(old, i, to)?;
                        if let Some(v) = get_path(old, i.path.as_bytes()) {
                            if to == "_id" && !insert {
                                return err(66, "Performing an update on the path '_id' would modify the immutable field '_id'");
                            }
                            extra.push(Item { path: to.clone(), segs: to.split('.').map(|s| s.as_bytes().into()).collect(), op: Op::Set(V::new(v.t, v.v)), insert_only: false });
                        }
                    }
                }
                list.extend(&extra);
                for i in &list {
                    match &*i.segs[0] {
                        b"$id" if !matches!(i.op, Op::Unset) => return err(55, "Found $id field without a $ref before it, which is invalid."),
                        s if s.starts_with(b"$") && !matches!(i.op, Op::Unset | Op::Rename(_)) => {
                            let s = String::from_utf8_lossy(s);
                            return err(52, format!("The dollar ($) prefixed field '{s}' in '{s}' is not allowed in the context of an update's replacement document. Consider using an aggregation pipeline with $replaceWith."));
                        }
                        _ => {}
                    }
                }
                let mut o = Vec::with_capacity(old.len() + 64);
                edit(old, false, &list, 0, filters, &mut o, &mut wrote)?;
                o
            }
        };
        // operators may not even change the type of a number
        let kept = |a: El, b: El| a.t == b.t && a.v == b.v || !matches!(self, Update::Ops { .. }) && a.same(&b);
        let id = get(old, b"_id");
        if !(insert && id.is_none()) && !id.zip(get(&new, b"_id")).is_some_and(|(a, b)| kept(a, b)) {
            return err(66, "Performing an update on the path '_id' would modify the immutable field '_id'");
        }
        work::check()?;
        if too_deep(&new) {
            return err(15, "the update makes a document that is nested too deeply");
        }
        if new.len() > MAX_DOC {
            return err(10334, format!("Resulting document after update is larger than {MAX_DOC}"));
        }
        Ok((new, wrote))
    }
    /// The document an upsert inserts.
    pub fn upsert(&self, filter: &M) -> Res<Vec<u8>> {
        let mut eq = vec![];
        filter.equalities(&mut eq);
        let base = match self {
            Update::Replace(_) => eq.into_iter().filter(|e| e.0 == "_id").collect(),
            _ => eq,
        };
        let items = base.into_iter().map(|(p, v)| Ok(Item { segs: segments(&p)?, path: p, op: Op::Set(v), insert_only: false })).collect::<Res<Vec<_>>>()?;
        let mut order: Vec<&Item> = items.iter().collect();
        order.sort_by(|a, b| path_cmp(&a.segs, &b.segs));
        if let Some(w) = order.windows(2).find(|w| w[1].segs.starts_with(&w[0].segs)) {
            return err(54, format!("cannot infer query fields to set, path '{}' is matched twice", w[1].path));
        }
        // fields in the order they were met, with those of one parent together
        let place = |i: &Item| (1..=i.segs.len()).map(|n| items.iter().position(|x| x.segs.starts_with(&i.segs[..n]))).collect::<Vec<_>>();
        order.sort_by_cached_key(|i| place(i));
        let mut start = Vec::new();
        edit(EMPTY, false, &order, 0, &[], &mut start, &mut false)?;
        let (new, _) = self.apply(&start, filter, true)?;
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

pub fn new_oid() -> [u8; 12] {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static N: AtomicU32 = AtomicU32::new(0);
    static R: OnceLock<u64> = OnceLock::new();
    let r = R.get_or_init(expr::random_u64);
    let mut o = [0u8; 12];
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as u32;
    o[..4].copy_from_slice(&now.to_be_bytes());
    o[4..9].copy_from_slice(&r.to_le_bytes()[..5]);
    o[9..].copy_from_slice(&N.fetch_add(1, Relaxed).to_be_bytes()[1..]);
    o
}

/// Copies a document or array into o with the items (which share segs[..d]) applied.
fn edit(old: &[u8], array: bool, items: &[&Item], d: usize, filters: &[(String, M)], o: &mut Vec<u8>, wrote: &mut bool) -> Res<()> {
    let at = o.begin();
    let mut used = vec![false; items.len()];
    let mut n = 0;
    for e in iter(old) {
        work::spend(1 + items.len())?;
        let mut mine: Vec<&Item> = vec![];
        for (k, i) in items.iter().enumerate() {
            let s = &i.segs[d];
            let hit = if &**s == e.key {
                true
            } else if array && s.starts_with(b"$[") {
                used[k] = true;
                &s[..] == b"$[]" || {
                    let name = std::str::from_utf8(&s[2..s.len() - 1]).unwrap_or("");
                    let Some((_, f)) = filters.iter().find(|f| f.0 == name) else {
                        return bad(format!("No array filter found for identifier '{name}' in path '{}'", i.path));
                    };
                    let mut w = Vec::new();
                    let a = w.begin();
                    w.raw(e.t, name.as_bytes(), e.v);
                    w.end(a);
                    f.matches(&w)
                }
            } else {
                false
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
        // "a.0" and "a.$[]" only turn out to be one place here
        if mine.len() > 1 && let Some(i) = mine.iter().find(|i| i.segs.len() == d + 1) {
            return err(40, format!("Update created a conflict at '{}'", i.path));
        }
        if mine[0].segs.len() == d + 1 {
            match mine[0].op.apply(Some(e), &mine[0].path, wrote)? {
                Some(v) => o.raw(v.t, e.key, &v.b),
                None if array => o.raw(NULL, e.key, &[]),
                None => {}
            }
        } else if e.t == DOC || e.t == ARRAY {
            o.raw(e.t, e.key, &[]);
            edit(e.v, e.t == ARRAY, &mine, d + 1, filters, o, wrote)?;
        } else {
            if let Some(i) = mine.iter().find(|i| i.op.creates()) {
                return err(28, format!("Cannot create field '{}' in element {{{}: {}}}", String::from_utf8_lossy(&i.segs[d + 1]), String::from_utf8_lossy(e.key), expr::json(&e)));
            }
            if let Some(i) = mine.iter().find(|i| i.op.shrinks()) {
                return i.stuck(d + 1, &e);
            }
            o.el(&e);
        }
    }
    let mut k = 0;
    while k < items.len() {
        let s = &items[k].segs[d];
        let end = (k..items.len()).find(|&j| items[j].segs[d] != *s).unwrap_or(items.len());
        let group = &items[k..end];
        work::spend(1 + (end - k))?;
        if o.len() > 2 * MAX_DOC {
            return err(10334, format!("Resulting document after update is larger than {MAX_DOC}"));
        }
        let skip = used[k];
        k = end;
        if array && !skip && !s.starts_with(b"$[") && seg_index(s).is_none() && let Some(i) = group.iter().find(|i| i.op.shrinks()) {
            return i.stuck(d, &El { t: ARRAY, key: if d > 0 { &i.segs[d - 1] } else { b"" }, v: old });
        }
        if skip || !group.iter().any(|i| i.op.creates()) {
            continue;
        }
        if s.starts_with(b"$[") {
            if array {
                continue; // an empty one
            }
            return bad(format!("The path '{}' must exist in the document in order to apply array updates.", group[0].path));
        }
        if array {
            let Some(i) = seg_index(s) else {
                return err(
                    28,
                    format!(
                        "Cannot create field '{}' in element {{{}: {}}}",
                        String::from_utf8_lossy(s),
                        if d > 0 { String::from_utf8_lossy(&items[0].segs[d - 1]) } else { "".into() },
                        expr::json(&El { t: ARRAY, key: b"", v: old })
                    ),
                );
            };
            if i > n + 1_500_000 {
                return err(28, "can't backfill more than 1500000 elements");
            }
            while n < i {
                o.raw(NULL, &idx(n), &[]);
                n += 1;
            }
            n += 1;
        }
        if group[0].segs.len() == d + 1 {
            if let Some(v) = group[0].op.apply(None, &group[0].path, wrote)? {
                o.raw(v.t, s, &v.b);
            }
        } else {
            o.raw(DOC, s, &[]);
            edit(EMPTY, false, group, d + 1, filters, o, wrote)?;
        }
    }
    o.end(at);
    Ok(())
}

impl Item {
    /// The path leads on where there are no fields.
    fn stuck<T>(&self, d: usize, e: &El) -> Res<T> {
        err(28, format!("Cannot use the part ({}) of ({}) to traverse the element ({{{}: {}}})", String::from_utf8_lossy(&self.segs[d]), self.path, String::from_utf8_lossy(e.key), expr::json(e)))
    }
}
/// Refuses to rename from or to a place in an array, or from behind a plain value.
fn check_rename(old: &[u8], from: &Item, to: &str) -> Res<()> {
    let to: Vec<&[u8]> = to.split('.').map(str::as_bytes).collect();
    let from_segs: Vec<&[u8]> = from.segs.iter().map(|s| &**s).collect();
    let id = || get(old, b"_id").map_or("no _id".into(), |i| format!("_id: {}", expr::json(&i)));
    for (what, path, segs) in [("source", &from.path[..], from_segs), ("destination", &String::from_utf8_lossy(&to.join(&b'.')), to)] {
        let mut at = El { t: DOC, key: b"", v: old };
        let mut list = None;
        for (d, s) in segs.iter().enumerate() {
            let next = match at.t {
                DOC => get(at.v, s),
                ARRAY if what == "destination" => {
                    list = Some(at.key);
                    break;
                }
                ARRAY if seg_index(s).is_some() => {
                    list = Some(at.key);
                    get(at.v, s)
                }
                _ if what == "destination" => break, // said when the field is made
                _ => return err(28, format!("cannot use the part ({} of {path}) to traverse the element ({{{}: {}}})", String::from_utf8_lossy(segs[d - 1]), String::from_utf8_lossy(at.key), expr::json(&at))),
            };
            match next {
                Some(e) => at = e,
                None if what == "source" => return Ok(()),
                None => break,
            }
        }
        if let Some(l) = list {
            return bad(format!("The {what} field cannot be an array element, '{path}' in doc with {} has an array field called '{}'", id(), String::from_utf8_lossy(l)));
        }
    }
    Ok(())
}

impl Op {
    fn copy(&self) -> Op {
        match self {
            Op::Set(v) => Op::Set(v.clone()),
            Op::Unset => Op::Unset,
            Op::Inc(v) => Op::Inc(v.clone()),
            Op::Mul(v) => Op::Mul(v.clone()),
            Op::Min(v) => Op::Min(v.clone()),
            Op::Max(v) => Op::Max(v.clone()),
            Op::Push { each, slice, sort, pos } => Op::Push { each: each.clone(), slice: *slice, sort: sort.clone(), pos: *pos },
            Op::AddToSet(v) => Op::AddToSet(v.clone()),
            Op::Pull(m, c) => Op::Pull(m.clone(), *c),
            Op::PullAll(v) => Op::PullAll(v.clone()),
            Op::Pop(b) => Op::Pop(*b),
            Op::Date(b) => Op::Date(*b),
            Op::Bit(b) => Op::Bit(b.clone()),
            Op::Rename(s) => Op::Rename(s.clone()),
        }
    }
    /// Does nothing when the field is missing, but wants to be able to get there.
    fn shrinks(&self) -> bool {
        matches!(self, Op::Pull(..) | Op::PullAll(_) | Op::Pop(_))
    }
    /// Makes the field when it is missing.
    fn creates(&self) -> bool {
        !matches!(self, Op::Unset | Op::Pull(..) | Op::PullAll(_) | Op::Pop(_) | Op::Rename(_))
    }
    fn apply(&self, old: Option<El>, path: &str, wrote: &mut bool) -> Res<Option<V<'static>>> {
        let same = |e: El| Ok(Some(V::new(e.t, e.v)));
        let array = |w: &str| -> Res<Vec<El>> {
            match old {
                None => Ok(vec![]),
                Some(e) if e.t == ARRAY => Ok(iter(e.v).collect()),
                Some(e) => bad(format!("{w} '{path}' must be an array but is of type {}", type_name(e.t))),
            }
        };
        Ok(Some(match self {
            Op::Set(v) => v.clone(),
            Op::Unset | Op::Rename(_) => return Ok(None),
            Op::Inc(v) | Op::Mul(v) => {
                let inc = matches!(self, Op::Inc(_));
                match old {
                    None if inc => v.clone(),
                    None => expr::multiply(&v.el(), &El { t: I32, key: b"", v: &[0; 4] }),
                    Some(e) if e.is_num() => {
                        let r = if inc { expr::add(&e, &v.el()) } else { expr::multiply(&e, &v.el()) };
                        if r.t == DOUBLE && e.is_int() && v.el().is_int() {
                            return bad(format!("Failed to apply {} operations to current value ({}) for document", if inc { "$inc" } else { "$mul" }, expr::json(&e)));
                        }
                        // an equal number stays as it was written; NaN equals nothing
                        if r.t == e.t && r.el().cmp(&e) == Ordering::Equal && !(e.as_f64().is_nan()) {
                            return same(e);
                        }
                        *wrote = true;
                        r
                    }
                    Some(e) => {
                        return err(
                            TYPE,
                            format!("Cannot apply {} to a value of non-numeric type. {{{path}: {}}} has the field '{path}' of non-numeric type {}", if inc { "$inc" } else { "$mul" }, expr::json(&e), type_name(e.t)),
                        );
                    }
                }
            }
            Op::Min(v) | Op::Max(v) => match old {
                Some(e) if (v.el().cmp(&e) == Ordering::Less) != matches!(self, Op::Min(_)) || v.el().same(&e) => return same(e),
                _ => v.clone(),
            },
            Op::Date(false) => V::date(expr::now()),
            Op::Date(true) => V::new(TS, &expr::stamp()),
            Op::Bit(ops) => {
                let (mut i, mut long) = match old {
                    None => (0, false),
                    Some(e) if e.is_int() => (e.as_i64().unwrap(), e.t == I64),
                    Some(e) => return bad(format!("Cannot apply $bit to a value of non-integral type {}", type_name(e.t))),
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
                let mut v = array("The field")?;
                *wrote |= !each.is_empty() || sort.is_some(); // cutting shows by itself
                let at = match pos {
                    None => v.len(),
                    Some(p) if *p < 0 => (v.len() as i64 + p).max(0) as usize,
                    Some(p) => (*p as usize).min(v.len()),
                };
                v.splice(at..at, each.iter().map(V::el));
                if let Some(s) = sort {
                    v.sort_by(|a, b| expr::cmp_spec(a, b, s));
                }
                match slice {
                    Some(n) if *n >= 0 => v.truncate(*n as usize),
                    Some(n) => drop(v.drain(..v.len().saturating_sub(n.unsigned_abs() as usize))),
                    None => {}
                }
                V::array(v.into_iter().map(V::of))
            }
            Op::AddToSet(each) => {
                let mut v = array("Cannot apply $addToSet to non-array field. Field named")?;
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
                let e = old.unwrap();
                let mut v = match array("") {
                    Ok(v) => v,
                    Err(_) => return bad("Cannot apply $pull to a non-array value"),
                };
                let n = v.len();
                if let Op::PullAll(p) = self {
                    work::spend(n * p.len() / 4)?;
                }
                match self {
                    Op::Pull(m, c) => v.retain(|x| !(if *c { m.matches_field(x) } else { m.matches_value(x) })),
                    Op::PullAll(p) => v.retain(|x| !p.iter().any(|y| y.el().same(x))),
                    _ => {}
                }
                if v.len() == n {
                    return same(e);
                }
                V::array(v.into_iter().map(V::of))
            }
            Op::Pop(first) => {
                let Ok(mut v) = array("") else {
                    return err(TYPE, format!("Path '{path}' contains an element of non-array type '{}'", type_name(old.unwrap().t)));
                };
                if !v.is_empty() {
                    v.remove(if *first { 0 } else { v.len() - 1 });
                }
                V::array(v.into_iter().map(V::of))
            }
        }))
    }
}

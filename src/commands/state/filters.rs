//! Index filters, and the shapes of queries that they and query settings go by.
use crate::types::bson::*;
use crate::commands::cmd::{Cx, sort};
use crate::types::collation;
use crate::base::err::*;
use crate::engine::exec::{Query, Run};
use crate::language::expr::Ex;
use crate::language::query::{M, P};
use crate::base::own::own;
use crate::storage::store::Coll;
use std::fmt::Write as _;
use std::sync::Arc;
use super::{FILTERS, in_use, set_use};

// Shapes

/// Writes a filter down without its values, the same for all filters that differ only there or in the order of their fields.
fn shape(m: &M, types: bool, o: &mut String) {
    let list = |v: &[M]| {
        let mut all: Vec<String> = v.iter().map(|m| filter_shape(m, types)).collect();
        all.sort_unstable();
        all.join(",")
    };
    // how a value counts: not at all, or by its type
    let value = |t: u8| match t {
        _ if !types => 'v',
        I32 | I64 | DOUBLE | DEC => 'n',
        t => t as char,
    };
    let _ = match m {
        M::True | M::And(_) => write!(o, "{}", list(m.conjuncts())),
        M::False => write!(o, "false"),
        M::Or(v) => write!(o, "or({})", list(v)),
        M::Xor(v) => write!(o, "xor({})", list(v)),
        M::Not(m) => write!(o, "not({})", filter_shape(m, types)),
        M::Sample(_) => write!(o, "sample"),
        M::Text(_) | M::Part(_) => write!(o, "text"),
        // only a comparison with a constant can use an index, so only that says more
        M::Expr(e) if !types => match &**e {
            Ex::Compare(rel, x) if matches!(&**x, [Ex::Path(None, _), Ex::Const(_)] | [Ex::Const(_), Ex::Path(None, _)]) => write!(o, "expr {rel:?} {}", without_values(&format!("{x:?}"), false)),
            _ => write!(o, "expr"),
        },
        M::Expr(e) => write!(o, "expr({})", without_values(&format!("{e:?}"), types)),
        M::Where(_) => write!(o, "where"),
        M::Span(p, c, _) => write!(o, "{:?}:in $expr {c:?}", p.s),
        M::Schema(s) => write!(o, "schema({})", without_values(&format!("{s:?}"), types)),
        M::Near(n) => write!(o, "{:?}:near {} {}", n.path.s, n.spherical, n.legacy),
        M::Path(p, x) => {
            let _ = write!(o, "{:?}:", p.s);
            match x {
                P::Cmp(c, v) => write!(o, "{c:?} {}", value(v.t)),
                P::In(v, r) if v.len() == 1 && r.is_empty() => write!(o, "{:?} {}", crate::language::query::Cmp::Eq, value(v[0].t)),
                P::In(..) => write!(o, "in"),
                P::Exists => write!(o, "exists"),
                P::Type(_) => write!(o, "type"),
                P::Size(_) => write!(o, "size"),
                P::Mod(..) => write!(o, "mod"),
                P::Regex(..) => write!(o, "regex"),
                P::Elem(m) => write!(o, "elem({})", filter_shape(m, types)),
                P::Bits(b) => write!(o, "bits {} {}", b.set, b.all),
                P::Geo(s, within) => write!(o, "geo {within} {}", s.flat()),
            }
        }
    };
}
fn filter_shape(m: &M, types: bool) -> String {
    let mut o = String::new();
    shape(m, types, &mut o);
    o
}
/// Something as Rust shows it, with the bytes of each constant (`V { t: 2, b: [..] }`) cut out.
fn without_values(all: &str, types: bool) -> String {
    let mut parts = all.split("V { t: ");
    let mut o = parts.next().unwrap_or("").to_string();
    for p in parts {
        let (t, rest) = p.split_once(", b: [").unwrap_or(("", p));
        if types {
            o += t;
        }
        o += rest.split_once(']').map_or("", |r| r.1);
    }
    o
}

/// A value in full, where numbers of different types are the same. Unlike in messages nothing is cut off.
fn whole(e: &El) -> String {
    match e.t {
        DOC | ARRAY => iter(e.v).fold(String::from(if e.t == DOC { "{" } else { "[" }), |o, x| o + &format!("{:?}:{},", String::from_utf8_lossy(x.key), whole(&x))) + "}",
        BOOL => format!("{}", e.truthy() as u8),
        I32 | I64 | DOUBLE => format!("{}", e.as_f64()),
        STR => format!("{:?}", String::from_utf8_lossy(e.str_bytes())),
        t => format!("{t} {}", crate::base::hash::hex(e.v)),
    }
}

// Index filters

/// An index filter: for one shape of query, the indexes that may answer it.
pub(super) struct Filter {
    shape: String,
    /// The query, sort, projection and collation it was set with, as they are listed.
    about: Vec<u8>,
    indexes: Arc<Vec<V<'static>>>,
}
/// The shape of a query without the values in it.
pub fn query_shape(filter: &M, sort: &[(crate::language::query::Path, bool)], proj: Option<&[u8]>, collation: &[u8]) -> String {
    let text = |d: &[u8]| if is_empty(d) { String::new() } else { whole(&El { t: DOC, key: b"", v: d }) };
    let mut o = filter_shape(filter, false);
    for (p, down) in sort {
        let _ = write!(o, "|{}{:?}", if *down { '-' } else { '+' }, p.s);
    }
    o + "|" + &needed(proj.unwrap_or(EMPTY)) + "|" + &text(collation)
}
/// The fields a projection asks for, in one order. One that leaves fields out needs the whole document, like none at all.
fn needed(proj: &[u8]) -> String {
    let plain = |e: &El| e.is_num() || e.t == BOOL;
    if iter(proj).all(|e| plain(&e) && (!e.truthy() || e.key == b"_id")) && !iter(proj).any(|e| e.key == b"_id" && e.truthy()) {
        return String::new();
    }
    let id = El { t: BOOL, key: b"_id", v: &[1] };
    let id = Some(id).filter(|_| get(proj, b"_id").is_none());
    let mut all: Vec<String> = iter(proj).chain(id).filter(|e| !plain(e) || e.truthy()).map(|e| format!("{:?}{}", String::from_utf8_lossy(e.key), if plain(&e) { String::new() } else { crate::commands::seen::without_constants(&e) })).collect();
    all.sort_unstable();
    all.join(",")
}
/// The same, of its parts as a command gives them.
pub fn shape_of(filter: &M, order: &[u8], proj: &[u8], collation: &[u8]) -> String {
    let order: Vec<_> = iter(order).filter_map(|e| Some((crate::language::query::Path::new(&String::from_utf8_lossy(e.key)), e.as_f64() < 0.0))).collect();
    query_shape(filter, &order, Some(proj), collation)
}
/// Do the indexes an administrator allows include this one?
pub fn allows(list: &[V], name: &str, key: &[u8]) -> bool {
    list.iter().any(|v| v.el().as_str() == Some(name) || v.t == DOC && v.el().same(&El { t: DOC, key: b"", v: key }))
}
/// Is there a projection to remember, which an index filter's shape has?
pub fn projection(b: &[u8]) -> Option<Vec<u8>> {
    get(b, b"projection").filter(|p| in_use(FILTERS) && p.t == DOC).map(|p| p.v.to_vec())
}
/// The indexes a query may use, when that is restricted, and whether it may go back to all of them if none of these will do.
pub fn allowed(c: &Coll, q: &Query, run: &mut Run) -> Option<(Arc<Vec<V<'static>>>, bool)> {
    if let Some(s) = &run.settings
        && let Some(h) = s.hints.iter().find(|h| h.0 == c.ns)
    {
        return Some((h.1.clone(), true));
    }
    if !in_use(FILTERS) {
        return None;
    }
    let all = own().state.filters.read().unwrap();
    let mine = all.get(&c.id)?;
    let s = query_shape(&q.filter, &q.sort, q.proj.as_deref(), &collation::current().map_or(EMPTY.to_vec(), |r| r.to_doc()));
    let f = mine.iter().find(|f| f.shape == s)?;
    run.filtered = true;
    Some((f.indexes.clone(), false))
}
/// The collection a plan cache command names.
fn coll_of(cx: &Cx) -> Res<Option<Arc<Coll>>> {
    match cx.arg.as_str() {
        None => err(INVALID_NAMESPACE, format!("Collection name has invalid type {}", type_name(cx.arg.t))),
        Some("") if cx.name != "planCacheClear" => err(INVALID_NAMESPACE, format!("Invalid namespace specified '{}'", cx.db)),
        Some("") => err(INVALID_NAMESPACE, format!("Invalid namespace specified: {}", cx.db)),
        Some(_) => cx.srv.db.coll(&cx.ns()?),
    }
}
/// The shape a command describes with query, sort, projection and collation, and those as they are listed.
fn described(cx: &Cx) -> Res<Option<(String, Vec<u8>)>> {
    let given = |k: &str| get(cx.body, k.as_bytes()).filter(|e| cx.name != "planCacheClear" || !e.is_nullish());
    let Some(q) = given("query") else {
        if ["sort", "projection", "collation"].iter().any(|k| given(k).is_some()) {
            return bad("sort, projection, or collation provided without query");
        }
        return Ok(None);
    };
    if !matches!(q.t, DOC | ARRAY) {
        return bad("required field query must be an object");
    }
    let q = El { t: DOC, ..q };
    for k in ["sort", "projection", "collation"] {
        match given(k) {
            // an array is a document too, with its places for names
            Some(e) if !matches!(e.t, DOC | ARRAY) => return bad(format!("optional field {k} must be an object")),
            Some(e) if k == "collation" && is_empty(e.v) => return bad("optional field collation cannot be an empty object"),
            _ => {}
        }
    }
    let (order, proj, coll) = (opt_doc(cx.body, "sort"), opt_doc(cx.body, "projection"), opt_doc(cx.body, "collation"));
    let rule = if is_empty(coll) { coll_of(cx)?.and_then(|c| c.rule) } else { collation::read(coll)? };
    crate::commands::cmd::projection(cx.body, &[])?;
    let s = query_shape(&cx.filter(Some(q))?, &sort(cx.body, "sort")?, Some(proj), &rule.map_or(EMPTY.to_vec(), |r| r.to_doc()));
    let mut o = vec![];
    o.doc("query", q.v);
    o.doc("sort", order);
    o.doc("projection", proj);
    if let Some(r) = rule.filter(|_| !is_empty(coll)) {
        o.doc("collation", &r.to_doc());
    }
    Ok(Some((s, o)))
}
/// There is no cache of plans here (each query is planned anew, which costs little), only a list of what was planned.
pub(super) fn clear_plans(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let c = coll_of(cx)?;
    cx.fields(&[("query", "o"), ("sort", "o"), ("projection", "o"), ("collation", "o")])?;
    let Some(c) = c else { return Ok(()) };
    let one = described(cx)?;
    crate::commands::seen::forget(&c, one.as_ref().map(|x| &x.0[..]));
    Ok(())
}
pub(super) fn set_filter(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let c = coll_of(cx)?;
    let Some(c) = c else { return bad("no such collection") };
    let list = match get(cx.body, b"indexes") {
        None => return bad("required field indexes missing"),
        Some(e) if e.t != ARRAY => return bad("required field indexes must be an array"),
        Some(e) if e.items().next().is_none() => return bad("required field indexes must contain at least one index"),
        Some(e) => e,
    };
    let mut indexes = vec![];
    for e in list.items() {
        match e.t {
            DOC if is_empty(e.v) => return bad("index specification cannot be empty"),
            DOC | STR => indexes.push(V::new(e.t, e.v)),
            _ => return bad("each item in indexes must be an object or string"),
        }
    }
    let Some((shape, about)) = described(cx)? else { return bad("required field query missing") };
    // listed as MongoDB does: patterns, then names, each once and in order
    indexes.sort_by(|a, b| a.el().cmp(&b.el()));
    indexes.sort_by_key(|v| v.t == STR);
    indexes.dedup_by(|a, b| a.el().same(&b.el()));
    let live = |id: &u32| cx.srv.db.catalog().is_ok_and(|cat| cat.colls.values().any(|c| c.id == *id));
    let mut all = own().state.filters.write().unwrap();
    all.retain(|id, _| live(id));
    let mine = all.entry(c.id).or_default();
    mine.retain(|f| f.shape != shape);
    mine.push(Filter { shape, about, indexes: Arc::new(indexes) });
    set_use(FILTERS, true);
    Ok(())
}
pub(super) fn list_filters(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let c = coll_of(cx)?;
    let all = own().state.filters.read().unwrap();
    let a = o.begin_el(ARRAY, b"filters");
    for (i, f) in c.and_then(|c| all.get(&c.id)).into_iter().flatten().enumerate() {
        let d = o.begin_el(DOC, &idx(i));
        o.extend_from_slice(&f.about);
        let x = o.begin_el(ARRAY, b"indexes");
        f.indexes.iter().enumerate().for_each(|(i, v)| o.raw(v.t, &idx(i), &v.b));
        o.end(x);
        o.end(d);
    }
    o.end(a);
    Ok(())
}
pub(super) fn clear_filters(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    let Some(c) = coll_of(cx)? else { return Ok(()) };
    let one = described(cx)?;
    let mut all = own().state.filters.write().unwrap();
    match one {
        None => drop(all.remove(&c.id)),
        Some((shape, _)) => all.entry(c.id).or_default().retain(|f| f.shape != shape),
    }
    all.retain(|_, f| !f.is_empty());
    set_use(FILTERS, !all.is_empty());
    Ok(())
}

//! An aggregation over several shards: what they do, and what is left to do here.
use crate::base::err::*;
use crate::base::work;
use crate::commands::cmd;
use crate::language::expr::SortSpec;
use crate::language::meta;
use crate::language::query::{M, Path};
use crate::pipeline::agg::Agg;
use crate::pipeline::memo;
use crate::pipeline::parse::{self, At};
use crate::pipeline::stage::{self, Stage};
use crate::sharding::mesh::{self, Mesh};
use crate::types::bson::*;
use crate::types::collation;
use super::merge::{By, HERE, open, put_asks};
use super::send::{placed, repeat, rule_at};
use super::session::{options, options_of};

// ---- pipelines ----

pub(super) fn stage_of(s: &[u8]) -> (&str, El<'_>) {
    iter(s).next().map_or(("", El::MISSING), |e| (std::str::from_utf8(e.key).unwrap_or(""), e))
}
pub(super) fn parsed(db: &str, coll: &str, all: &[Vec<u8>]) -> Res<Vec<Stage>> {
    // the whole was checked before it was cut, so a part may ask for anything
    meta::knowing(meta::AFAR, || parse::parse_rest(&V::array(all.iter().map(|s| V::new(DOC, s))).el(), &At { db, coll: Some(coll) }))
}
/// What these stages ask for with `$meta`.
pub(super) fn wants(db: &str, coll: &str, p: &[Vec<u8>]) -> Res<u8> {
    if !p.iter().any(|s| s.windows(5).any(|w| w == b"$meta")) {
        return Ok(0);
    }
    let p = V::array(p.iter().map(|s| V::new(DOC, s)));
    meta::asking(|| meta::knowing(meta::AFAR, || parse::parse_in(&p.el(), &At { db, coll: Some(coll) }, parse::In::Top))).map(|x| x.1)
}
/// Stages that look at one document at a time and read nothing else.
pub(super) fn alone(name: &str) -> bool {
    matches!(name, "$match" | "$project" | "$addFields" | "$set" | "$unset" | "$_hide" | "$replaceRoot" | "$replaceWith" | "$unwind" | "$redact")
}
/// How many documents these stages need at most, in the order that they run in: there a limit already stands before the stages
/// that give one document for each.
pub(super) fn most(v: &[Stage]) -> Option<i64> {
    let mut skip = 0i64;
    for s in v {
        match s {
            Stage::Skip(n) => skip = skip.saturating_add(*n),
            Stage::Limit(n) => return Some(n.saturating_add(skip)),
            _ => return None,
        }
    }
    None
}
/// How a pipeline is divided: what the shards do, how their results are ordered, and what is left to do here.
pub(super) type Split = (Vec<Vec<u8>>, SortSpec, Vec<Stage>);
pub(super) fn split(db: &str, coll: &str, p: &[Vec<u8>]) -> Res<Split> {
    let mut i = 0;
    while i < p.len() && alone(stage_of(&p[i]).0) {
        i += 1;
    }
    let mut there = p[..i].to_vec();
    let Some(s) = p.get(i) else { return Ok((there, vec![], vec![])) };
    let (name, arg) = stage_of(s);
    match name {
        "$sort" => {
            there.push(s.clone());
            let Some(Stage::Sort(sort)) = parsed(db, coll, &p[i..=i])?.pop() else { return Ok((there, vec![], vec![])) };
            if sort.iter().any(|s| s.0.s.starts_with('$')) {
                there.truncate(i);
                return Ok((there, vec![], parsed(db, coll, &p[i..])?));
            }
            Ok((there, sort, parsed(db, coll, &p[i + 1..])?))
        }
        "$geoNear" => {
            let by = |f: &str| vec![(Path::new(f), false)];
            match opt_str(arg.v, "distanceField") {
                Some(f) => {
                    there.push(s.clone());
                    Ok((there, by(f), parsed(db, coll, &p[i + 1..])?))
                }
                None => {
                    // it is told for the order alone
                    let f = "how far away this is";
                    there.push(doc(|o| {
                        let g = o.begin_el(DOC, b"$geoNear");
                        iter(arg.v).for_each(|e| o.el(&e));
                        o.str("distanceField", f);
                        o.end(g);
                    }));
                    let mut here = vec![doc(|o| o.str("$unset", f))];
                    here.extend_from_slice(&p[i + 1..]);
                    Ok((there, by(f), parsed(db, coll, &here)?))
                }
            }
        }
        "$limit" | "$skip" | "$sample" => {
            if name == "$sample" {
                there.push(s.clone());
            }
            Ok((there, vec![], parsed(db, coll, &p[i..])?))
        }
        "$count" => {
            there.push(s.clone());
            let f = arg.as_str().unwrap_or("");
            let mut here = vec![
                doc(|o| {
                    let g = o.begin_el(DOC, b"$group");
                    o.raw(NULL, b"_id", b"");
                    let s = o.begin_el(DOC, f.as_bytes());
                    o.str("$sum", &format!("${f}"));
                    o.end(s);
                    o.end(g);
                }),
                doc(|o| o.doc("$project", &doc(|o| o.i32("_id", 0)))),
            ];
            here.extend_from_slice(&p[i + 1..]);
            Ok((there, vec![], parsed(db, coll, &here)?))
        }
        "$group" | "$sortByCount" => match halves(name, &arg) {
            Some((a, b)) => {
                there.push(a);
                let mut here = b;
                here.extend_from_slice(&p[i + 1..]);
                Ok((there, vec![], parsed(db, coll, &here)?))
            }
            None => Ok((there, vec![], parsed(db, coll, &p[i..])?)),
        },
        _ => Ok((there, vec![], parsed(db, coll, &p[i..])?)),
    }
}
/// An inclusion of the whole fields in which these paths and those of a sort begin.
pub(super) fn only(v: Vec<String>, sort: &SortSpec) -> Option<Vec<u8>> {
    let mut v: Vec<&str> = v.iter().chain(sort.iter().map(|s| &s.0.s)).map(|p| p.split('.').next().unwrap_or_default()).collect();
    v.push("_id"); // without any field it would be an exclusion
    v.sort();
    v.dedup();
    // what a sort by $meta is called
    (!v.iter().any(|n| n.starts_with(['\0', '$']))).then(|| doc(|o| v.iter().for_each(|n| o.i32(n, 1))))
}
/// A $project of the fields that a $group, $bucketAuto or $facet of such here reads, or a $project that nothing but $skip and
/// $limit stand before, where the shards would send whole documents. Of any other stage the order of the fields could show.
pub(super) fn needed(there: &[Vec<u8>], sort: &SortSpec, here: &[Stage]) -> Option<Vec<u8>> {
    if there.last().is_some_and(|s| matches!(stage_of(s).0, "$group" | "$count")) {
        return None;
    }
    // documents show the order of their fields, which stays only where nothing has computed any
    let stored = there.iter().all(|s| matches!(stage_of(s).0, "$match" | "$sort" | "$limit"));
    let v = match here.iter().find(|s| !matches!(s, Stage::Skip(_) | Stage::Limit(_)))? {
        Stage::Project(p) if stored => p.all_deps()?,
        // whole documents were sent for the others behind a $skip or $limit
        _ if matches!(here[0], Stage::Skip(_) | Stage::Limit(_)) => return None,
        Stage::Group(..) => crate::pipeline::optimize::wanted(here)?,
        Stage::Facet(f) => {
            let shows = |v: &[Stage]| match v.iter().find(|s| !matches!(s, Stage::Match(_) | Stage::Sort(_) | Stage::Limit(_) | Stage::Skip(_))) {
                Some(Stage::Project(p)) if p.includes() => !stored,
                _ => v
                    .iter()
                    .find_map(|s| match s {
                        Stage::Group(..) | Stage::Count(_) => Some(false),
                        Stage::Project(p) if p.includes() => Some(true),
                        _ => None,
                    })
                    .unwrap_or(true),
            };
            if f.iter().any(|x| shows(&x.1)) {
                return None;
            }
            f.iter().map(|x| crate::pipeline::optimize::wanted(&x.1)).collect::<Option<Vec<_>>>()?.concat()
        }
        Stage::Step(s) => {
            let mut v = vec![];
            s.deps(&mut v).then_some(())?;
            v.iter().map(|p| p.split('.').next().unwrap_or_default().to_string()).collect()
        }
        _ => return None,
    };
    only(v, sort).map(|p| doc(|o| o.doc("$project", &p)))
}
/// A $group as one that each shard does and one that puts their groups together.
pub(super) fn halves(name: &str, arg: &El) -> Option<(Vec<u8>, Vec<Vec<u8>>)> {
    let one = |o: &mut Vec<u8>, f: &str, op: &str, e: &El| {
        let d = o.begin_el(DOC, f.as_bytes());
        o.raw(e.t, op.as_bytes(), e.v);
        o.end(d);
    };
    if name == "$sortByCount" {
        let first = doc(|o| {
            let g = o.begin_el(DOC, b"$group");
            o.raw(arg.t, b"_id", arg.v);
            one(o, "count", "$sum", &V::i32(1).el());
            o.end(g);
        });
        let second = doc(|o| {
            let g = o.begin_el(DOC, b"$group");
            o.str("_id", "$_id");
            one(o, "count", "$sum", &V::str("$count").el());
            o.end(g);
        });
        return Some((first, vec![second, doc(|o| o.doc("$sort", &doc(|o| o.i32("count", -1))))]));
    }
    if arg.t != DOC {
        return None;
    }
    let (mut a, mut b, mut c) = (vec![], vec![], vec![]);
    let mut again = false;
    for e in iter(arg.v) {
        let f = std::str::from_utf8(e.key).ok()?;
        if f == "_id" {
            a.el(&e);
            b.str("_id", "$_id");
            continue;
        }
        let x = e.items().next().filter(|_| e.t == DOC)?;
        let path = |s: &str| V::str(&format!("${f}{s}"));
        match x.key {
            b"$sum" if x.t != ARRAY => {
                a.el(&e);
                one(&mut b, f, "$sum", &path("").el());
                c.i32(f, 1);
            }
            b"$count" => {
                a.el(&e);
                one(&mut b, f, "$sum", &path("").el());
                c.i32(f, 1);
            }
            b"$min" | b"$max" if x.t != ARRAY => {
                a.el(&e);
                one(&mut b, f, std::str::from_utf8(x.key).ok()?, &path("").el());
                c.i32(f, 1);
            }
            b"$avg" if x.t != ARRAY => {
                again = true;
                let (s, n) = (format!("{f}__s"), format!("{f}__n"));
                one(&mut a, &s, "$sum", &x);
                let counts = doc(|o| {
                    let l = o.begin_el(ARRAY, b"$cond");
                    one(o, "0", "$isNumber", &x);
                    o.i32("1", 1);
                    o.i32("2", 0);
                    o.end(l);
                });
                one(&mut a, &n, "$sum", &El { t: DOC, key: b"", v: &counts });
                one(&mut b, &s, "$sum", &path("__s").el());
                one(&mut b, &n, "$sum", &path("__n").el());
                let d = c.begin_el(DOC, f.as_bytes());
                let l = c.begin_el(ARRAY, b"$cond");
                c.str("0", &format!("${n}"));
                let q = c.begin_el(DOC, b"1");
                c.raw(ARRAY, b"$divide", &V::array([V::str(&format!("${s}")), V::str(&format!("${n}"))]).b);
                c.end(q);
                c.raw(NULL, b"2", b"");
                c.end(l);
                c.end(d);
            }
            _ => return None,
        }
    }
    let wrap = |k: &str, v: &[u8]| {
        doc(|o| {
            let d = o.begin_el(DOC, k.as_bytes());
            o.extend_from_slice(v);
            o.end(d);
        })
    };
    let mut here = vec![wrap("$group", &b)];
    if again {
        here.push(wrap("$project", &c));
    }
    Some((wrap("$group", &a), here))
}
/// A pipeline on a collection of the cluster, or on a view. `rest`: the command's other fields; `vars`: variables that the
/// stages may use.
pub fn far(srv: &cmd::Server, db: &str, coll: &str, mut p: Vec<Vec<u8>>, rest: &[u8], vars: &[(String, V<'static>)], asks: u8) -> Res<Agg> {
    let m = srv.cluster();
    let safe = options_of("autocommit").is_none();
    let named = coll.to_string();
    let mut rest = std::borrow::Cow::Borrowed(rest);
    let mut coll = coll.to_string();
    let mut depth = 0;
    // what is written goes to its own place
    let mut apart = p.last().is_some_and(|s| matches!(stage_of(s).0, "$out" | "$merge"));
    loop {
        let ns = format!("{db}.{coll}");
        let raw = V::array(p.iter().map(|s| V::new(DOC, s)));
        let mut names = vec![];
        crate::pipeline::elsewhere::others(&raw.el(), &mut names);
        let others: Vec<String> = names.iter().map(|n| format!("{db}.{n}")).collect();
        let mut all: Vec<&str> = others.iter().map(|s| &s[..]).collect();
        all.push(&ns);
        let go = || once(m, db, &coll, &named, &ns, &others, &p, &rest, vars, asks, apart);
        // the stages are read here once more, and may use the variables of a $lookup
        let r = repeat(m, &all, safe, || crate::language::expr::giving(vars.iter().map(|v| &v.0[..]), go));
        match r {
            Err(e) if e.code == COMMAND_ON_SHARDED_VIEW_NOT_SUPPORTED_ON_MONGOD => {
                depth += 1;
                if depth > 20 {
                    return err(VIEW_DEPTH_LIMIT_EXCEEDED, "View depth too deep or view cycle detected; maximum depth is 20");
                }
                let d = doc(|o| o.extend_from_slice(&e.extra));
                match get(&d, b"resolvedView").filter(|v| v.t == DOC) {
                    Some(v) => {
                        coll = opt_str(v.v, "ns").and_then(|n| n.split_once('.')).map_or("", |x| x.1).into();
                        if let Some(c) = get(v.v, b"collation").filter(|c| c.t == DOC) {
                            // the view's, whatever the collection behind it has
                            rest = doc(|o| iter(&rest).filter(|e| e.key != c.key).chain([c]).for_each(|e| o.el(&e))).into();
                        }
                        let mut all: Vec<Vec<u8>> = get(v.v, b"pipeline").iter().flat_map(|a| a.items()).map(|e| e.v.to_vec()).collect();
                        if all.iter().any(|s| memo::fickle(s)) {
                            work::vary();
                        }
                        all.append(&mut p);
                        p = all;
                    }
                    None => apart = true,
                }
            }
            r => return r,
        }
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn once(m: &Mesh, db: &str, at: &str, coll: &str, ns: &str, others: &[String], p: &[Vec<u8>], rest: &[u8], vars: &[(String, V<'static>)], asks: u8, apart: bool) -> Res<Agg> {
    let r = placed(m, ns)?;
    let named = cmd::collation("aggregate", rest)?;
    collation::set(named.unwrap_or(r.rule()));
    if r.home.is_none() {
        let mut s = parsed(db, coll, p)?;
        stage::bind(&mut s, vars);
        return Ok(Agg::over(vec![], s));
    }
    let lets = |o: &mut Vec<u8>| {
        copy_rest(o, rest, vars);
        elements(&options()).filter(|e| e.key != b"writeConcern").for_each(|e| o.el(&e));
        mesh::put_left(o);
    };
    let asks = asks | wants(db, coll, p)?;
    let body = |p: &[Vec<u8>]| {
        doc(|o| {
            o.str("aggregate", at);
            o.raw(ARRAY, b"pipeline", &V::array(p.iter().map(|s| V::new(DOC, s))).b);
            o.doc("cursor", EMPTY);
            put_asks(o, asks);
            lets(o);
            r.stamp(o);
            m.put_common(o, db);
        })
    };
    let to: Vec<String> = match r.sharded() {
        None => vec![r.seat().into()],
        Some(t) => {
            let mut f = vec![];
            for s in p {
                match stage_of(s) {
                    ("$match", e) if e.t == DOC => f.push(crate::language::query::parse_filter(e.v)?),
                    _ => break,
                }
            }
            let mut f = M::And(f);
            f.bind(vars);
            t.aim(&f).iter().map(|s| s.to_string()).collect()
        }
    };
    // one shard may have all that it takes
    if to.len() == 1 && !apart {
        let mut all = true;
        for n in others {
            let x = placed(m, n)?;
            all &= x.home.is_none() || x.sharded().is_none() && x.seat() == to[0] && r.table.is_none() && x.table.is_none();
        }
        if all {
            let g = open(m, &[(&to[0], body(p))], By { asks: asks & !HERE, ..By::default() }, 0, 0, false)?;
            return Ok(Agg::follow(Box::new(g), vec![])?.leading(true));
        }
    }
    let cut = || -> Res<Split> {
        let (there, sort, mut here) = if matches!(stage_of(p.first().map_or(EMPTY, |s| s)).0, "$collStats" | "$indexStats" | "$planCacheStats" | "$listCatalog") { (p[..1].to_vec(), vec![], parsed(db, coll, &p[1..])?) } else { split(db, coll, p)? };
        stage::bind(&mut here, vars);
        Ok((there, sort, here))
    };
    let (mut there, sort, mut here) = cut()?;
    let unknown = named.is_none() && r.sharded().is_none();
    if let Some(Stage::Step(s)) = here.first_mut()
        && there.is_empty()
        && s.source()
    {
        // it reads what it needs by itself
        if unknown {
            collation::set(rule_at(m, r.seat(), ns)?);
            here = cut()?.2;
        }
        if let Some(Stage::Step(s)) = here.first_mut() {
            s.place(ns);
        }
        return Ok(Agg::over(vec![], here).leading(true));
    }
    there.extend(most(&here).map(|n| doc(|o| o.i64("$limit", n))));
    // an index alone, which has null for missing fields, answers for no sharded collection
    if r.sharded().is_some() {
        there.extend(needed(&there, &sort, &here));
    }
    let b = body(&there);
    let g = open(m, &to.iter().map(|s| (&s[..], b.clone())).collect::<Vec<_>>(), By { sort, near: None, asks }, 0, 0, false)?;
    if unknown && !collation::same(g.rule, collation::current()) {
        // the shard has said what the collection's own is, so what is left to do is read again by that
        collation::set(g.rule);
        here = cut()?.2;
    }
    // MongoDB has a shard do the last half of these, which orders the fields of the answer in another way
    let lead = p.iter().any(|s| matches!(stage_of(s).0, "$out" | "$merge" | "$unionWith"));
    Ok(Agg::follow(Box::new(g), here)?.leading(lead))
}
/// The options of an aggregate, with variables as constants.
pub(super) fn copy_rest(o: &mut Vec<u8>, rest: &[u8], vars: &[(String, V<'static>)]) {
    for e in iter(rest).filter(|e| e.key != b"let" || vars.is_empty()) {
        o.el(&e);
    }
    if !vars.is_empty() {
        let l = o.begin_el(DOC, b"let");
        let known: std::collections::HashSet<&[u8]> = vars.iter().map(|v| v.0.as_bytes()).collect();
        for e in get(rest, b"let").iter().flat_map(|l| l.items()).filter(|e| !known.contains(e.key)) {
            o.el(&e);
        }
        for (n, v) in vars {
            if v.t == MISSING {
                o.str(n, "$$REMOVE");
                continue;
            }
            let d = o.begin_el(DOC, n.as_bytes());
            o.raw(v.t, b"$literal", &v.b);
            o.end(d);
        }
        o.end(l);
    }
}
/// What a stage such as $lookup reads of another collection: by the collation of the pipeline, not that one's own.
pub fn other(srv: &cmd::Server, db: &str, coll: &str, p: Vec<Vec<u8>>, vars: &[(String, V<'static>)], asks: u8) -> Res<Agg> {
    let rest = doc(|o| o.doc("collation", &collation::spelled(collation::current())));
    far(srv, db, coll, p, &rest, vars, asks)
}

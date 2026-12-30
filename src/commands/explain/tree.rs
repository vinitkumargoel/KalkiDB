//! The stages of a plan as explain shows them, from the one that finds the documents outwards.
use super::normal::{NONE, Part, TEXT};
use crate::engine::exec::Run;
use crate::engine::plan::{self, Access, Plan, Shown};
use crate::engine::search::Search;
use crate::language::expr::SortSpec;
use crate::language::geo::Near;
use crate::language::query::{self, M};
use crate::storage::store::{Coll, id_key};
use crate::types::bson::*;
use crate::base::err::Err;

/// Longer bounds are left out.
const MAX_SHOWN: usize = 10 << 20;
/// What the command does with the documents that a plan finds.
#[derive(Default)]
pub(super) struct Shape {
    pub(super) name: &'static str,
    pub(super) filter: Part,
    pub(super) sort: SortSpec,
    pub(super) limit: i64,
    pub(super) skip: i64,
    /// The projection as it was given, and whether it only names whole fields.
    pub(super) proj: Option<(Vec<u8>, bool)>,
    /// The fields that the stages after an aggregate's plan read, if that is known.
    pub(super) needs: Option<Vec<u8>>,
    /// find's returnKey.
    pub(super) keys: bool,
    /// find's min or max.
    pub(super) bounded: bool,
    pub(super) hinted: bool,
    /// Only the first key of each value is looked at.
    pub(super) leaps: bool,
    /// It changes a document and answers with it.
    pub(super) gives: bool,
    /// What stopped the run, and whether that was in the projection.
    pub(super) failed: Option<(Err, bool)>,
}
impl Shape {
    fn writes(&self) -> bool {
        matches!(self.name, "UPDATE" | "DELETE" | "BATCHED_DELETE")
    }
}
/// What the run came to: documents given, and its counters.
pub(super) type Ran<'a> = Option<(i64, &'a Run)>;

pub(super) struct Tree<'a> {
    pub(super) s: &'a Shape,
    pub(super) c: &'a Coll,
    pub(super) ran: Ran<'a>,
}
impl Tree<'_> {
    /// A stage. `given`: documents or keys it passes on, `seen`: how many it looks at.
    fn stage(&self, name: &str, filter: &Part, (given, seen): (i64, i64), more: &mut dyn FnMut(&mut Vec<u8>), input: Option<Vec<u8>>) -> Vec<u8> {
        let mut o = vec![];
        let d = o.begin();
        o.str("stage", name);
        if !filter.always() {
            o.doc("filter", &filter.doc());
        }
        if self.ran.is_some() {
            let works = match (name, &input) {
                // it takes its input whole, and then gives it out
                ("SORT", Some(i)) => opt_int(i, "works", 0) + given + 1,
                ("COUNT", Some(i)) => opt_int(i, "works", 0),
                ("COUNT_SCAN", _) => seen,
                _ => given.max(seen) + 1,
            };
            o.int("nReturned", given);
            o.int("executionTimeMillisEstimate", 0);
            for (k, n) in [("works", works), ("advanced", given), ("needTime", (works - given - 1).max(0)), ("needYield", 0), ("saveState", 0), ("restoreState", 0)] {
                o.int(k, n);
            }
            let failed = self.s.failed.as_ref().is_some_and(|(_, late)| !late || name.starts_with("PROJECTION"));
            if failed {
                o.bool("failed", true);
            }
            o.int("isEOF", self.s.failed.is_none() as i64);
        }
        more(&mut o);
        if let Some(i) = input {
            o.doc("inputStage", &i);
        }
        o.end(d);
        o
    }
    fn counts(&self) -> (i64, i64, i64) {
        self.ran.map_or((0, 0, 0), |(n, r)| (n, r.count.keys as i64, r.count.docs as i64))
    }
    fn plain(&self, name: &str, more: &mut dyn FnMut(&mut Vec<u8>), input: Vec<u8>) -> Vec<u8> {
        let n = self.counts().0;
        self.stage(name, &NONE, (n, n), more, Some(input))
    }
    fn index(&self, o: &mut Vec<u8>, name: &str, key: &[u8]) {
        o.str("nss", &self.c.ns);
        o.doc("keyPattern", key);
        o.str("indexName", name);
        let d = self.c.read();
        let i = d.idx.iter().find(|i| i.def.name == name);
        o.bool("isMultiKey", i.is_some_and(|i| i.multikey));
        if let Some(i) = i.filter(|i| match &i.def.kind {
            crate::storage::spec::Kind::Plain | crate::storage::spec::Kind::Wild(_) => true,
            crate::storage::spec::Kind::Geo(g) => !g.flat(),
            _ => false,
        }) {
            let p = o.begin_el(DOC, b"multiKeyPaths");
            for (n, e) in iter(key).enumerate() {
                let path = String::from_utf8_lossy(e.key).into_owned();
                let steps: Vec<&str> = path.split('.').collect();
                let bits = i.arrays.get(n).copied().unwrap_or(0);
                let wild = |s: &str| i.paths.iter().any(|p| **p == *s);
                let at = (1..=steps.len()).map(|k| (k, steps[..k].join("."))).filter(|(k, s)| if i.paths.is_empty() { bits >> k.min(&63) & 1 != 0 } else { wild(s) });
                o.raw(ARRAY, e.key, &V::array(at.map(|(_, s)| V::str(&s))).b);
            }
            o.end(p);
        }
        o.bool("isUnique", i.map_or(name == "_id_", |i| i.def.unique));
        o.bool("isSparse", i.is_some_and(|i| i.def.sparse));
        o.bool("isPartial", i.is_some_and(|i| i.def.partial.is_some()));
        o.i32("indexVersion", 2);
    }
    fn scan(&self, name: &str, key: &[u8], back: bool, bounds: &[u8], filter: &Part) -> Vec<u8> {
        let (_, keys, _) = self.counts();
        let mut more = |o: &mut Vec<u8>| {
            self.index(o, name, key);
            if self.s.leaps {
                o.bool("isShardFiltering", false);
                o.bool("isFetching", false);
            }
            o.str("direction", if back { "backward" } else { "forward" });
            if bounds.len() > MAX_SHOWN {
                o.str("warning", "index bounds omitted due to BSON size limit for explain");
            } else {
                o.doc("indexBounds", bounds);
            }
            if self.ran.is_some() && self.s.leaps {
                [("keysExamined", keys), ("docsExamined", 0), ("chunkSkips", 0), ("orphanChunkSkips", 0)].iter().for_each(|(k, n)| o.int(k, *n));
            } else if self.ran.is_some() {
                for (k, n) in [("keysExamined", keys), ("seeks", 1), ("dupsTested", 0), ("dupsDropped", 0)] {
                    o.int(k, n);
                }
            }
        };
        self.stage(if self.s.leaps { "DISTINCT_SCAN" } else { "IXSCAN" }, filter, (keys, keys), &mut more, None)
    }
    fn fetch(&self, filter: &Part, input: Vec<u8>) -> Vec<u8> {
        let (n, _, docs) = self.counts();
        let mut more = |o: &mut Vec<u8>| {
            o.str("nss", &self.c.ns);
            if self.ran.is_some() {
                o.int("docsExamined", docs);
                o.int("alreadyHasObj", 0);
            }
        };
        self.stage("FETCH", filter, (n, docs), &mut more, Some(input))
    }
    fn shown(&self, name: &str, key: &[u8], skip: usize, ranges: &[crate::storage::index::bounds::Range], filter: &Part) -> Option<Shown> {
        let d = self.c.read();
        let i = d.index(name)?;
        Some(plan::shown(i, &query::parse_filter(&filter.plain().doc()).unwrap_or(M::True).with_expr_hints(), key, skip, ranges))
    }
    fn ids(&self, v: &[V], filter: &Part) -> (Vec<u8>, Part) {
        let all = V::array(v.iter().map(|v| {
            let t = crate::types::show::json(&v.el());
            V::str(&format!("[{t}, {t}]"))
        }));
        let left = filter.left(&|m| matches!(m, M::Path(p, _) if p.s == "_id") && v.iter().all(|v| m.matches(&doc_of("_id", v.t, &v.b))));
        (self.scan("_id_", &id_key(), false, &doc_of("_id", ARRAY, &all.b), &NONE), left)
    }
    /// The stages that find the documents.
    fn access(&self, a: &Access, filter: &Part, covered: bool) -> Vec<u8> {
        let clustered = self.c.options().clustered.is_some();
        match a {
            Access::Index { name, back, ranges, .. } if clustered && name == "_id_" => self.direct(if matches!(&ranges[..], [(lo, _)] if lo.is_empty()) { "COLLSCAN" } else { "CLUSTERED_IXSCAN" }, *back, filter),
            Access::Ids(v) if clustered => self.direct(if v.len() == 1 { "EXPRESS_CLUSTERED_IXSCAN" } else { "CLUSTERED_IXSCAN" }, false, filter),
            Access::Scan { back } => self.direct("COLLSCAN", *back, filter),
            Access::Records(_) => self.direct("COLLSCAN", false, filter),
            Access::Ids(v) => {
                let (scan, left) = self.ids(v, filter);
                self.fetch(&left, scan)
            }
            Access::Index { name, back, key_doc, skip, ranges, .. } => self.by_index(name, key_doc, (*skip, ranges), *back, filter, covered),
            Access::Text(t) => self.text(t, filter),
            Access::Or(v) => self.any_of(v, filter),
        }
    }
    /// Reads the collection itself.
    fn direct(&self, name: &str, back: bool, filter: &Part) -> Vec<u8> {
        let (n, _, docs) = self.counts();
        let mut more = |o: &mut Vec<u8>| {
            o.str("nss", &self.c.ns);
            o.str("direction", if back { "backward" } else { "forward" });
            if self.ran.is_some() {
                o.int("docsExamined", docs);
                o.int("seeks", 0);
            }
        };
        self.stage(name, &filter.plain(), (n, docs), &mut more, None)
    }
    fn by_index(&self, name: &str, key_doc: &[u8], (skip, ranges): (usize, &[crate::storage::index::bounds::Range]), back: bool, filter: &Part, covered: bool) -> Vec<u8> {
        let shown = self.shown(name, key_doc, skip, ranges, filter);
        let bounds = if self.s.bounded { EMPTY.to_vec() } else { shown.as_ref().map_or(EMPTY.to_vec(), |s| s.bounds(back)) };
        let left = filter.left(&|m| shown.as_ref().is_some_and(|s| s.sure(m)));
        if let Some(n) = left.each().iter().find_map(near_of) {
            return self.near(name, key_doc, &n, &bounds, &left);
        }
        if covered {
            return self.scan(name, key_doc, back, &bounds, &left);
        }
        // what the key can answer is tested on the key
        let on_key = |p: &Part| {
            let (mut f, d) = (vec![], self.c.read());
            let Some(i) = d.idx.iter().find(|i| i.def.name == name).filter(|i| !i.multikey && matches!(i.def.kind, crate::storage::spec::Kind::Plain)) else { return false };
            query::parse(&p.doc()).is_ok_and(|m| plan::filter_fields(&m, &mut f)) && f.iter().all(|f| i.def.key.iter().any(|(p, _)| p.s == *f)) && !p.null()
        };
        let (key, rest): (Vec<Part>, Vec<Part>) = left.each().into_iter().partition(on_key);
        self.fetch(&Part::list(rest, true), self.scan(name, key_doc, back, &bounds, &Part::list(key, true)))
    }
    /// The documents around a point, nearest first.
    fn near(&self, name: &str, key_doc: &[u8], n: &Near, bounds: &[u8], left: &Part) -> Vec<u8> {
        let (given, _, docs) = self.counts();
        let rest = Part::list(left.each().into_iter().filter(|p| near_of(p).is_none()).collect(), true);
        let input = self.fetch(&NONE, self.scan(name, key_doc, false, bounds, &NONE));
        let mut more = |o: &mut Vec<u8>| {
            o.str("nss", &self.c.ns);
            o.doc("keyPattern", key_doc);
            o.str("indexName", name);
            o.i32("indexVersion", 2);
            if self.ran.is_some() {
                let mut one = vec![];
                let d = one.begin();
                one.f64("minDistance", n.min);
                one.f64("maxDistance", n.max);
                one.bool("maxInclusive", true);
                one.int("nBuffered", docs);
                one.int("nReturned", given);
                one.end(d);
                o.raw(ARRAY, b"searchIntervals", &V::array([V::own(DOC, one)]).b);
                o.bool("usedDisk", false);
                o.int("spills", 0);
            }
        };
        let flat = iter(key_doc).any(|e| e.as_str() == Some("2d"));
        let x = self.stage(if flat { "GEO_NEAR_2D" } else { "GEO_NEAR_2DSPHERE" }, &NONE, (given, docs), &mut more, self.ran.is_some().then_some(input));
        if rest.always() { x } else { self.fetch(&rest, x) }
    }
    fn text(&self, t: &Search, filter: &Part) -> Vec<u8> {
        let (n, _, docs) = self.counts();
        let left = Part::list(filter.each().into_iter().filter(|p| p.rank() != TEXT).collect(), true);
        let terms = t.find.query().map_or(0, |q| q.lookup.len());
        let scan = || self.scan(&t.name, &t.key_doc, true, EMPTY, &NONE);
        let none = || self.stage("EOF", &NONE, (0, 0), &mut |o| o.str("type", "predicateEvalsToFalse"), None);
        let input = if terms < 2 && !t.scored {
            self.fetch(&NONE, if terms == 0 { none() } else { scan() })
        } else {
            let mut more = |o: &mut Vec<u8>| {
                if self.ran.is_some() {
                    o.int(if t.scored { "docsExamined" } else { "dupsTested" }, docs);
                    if !t.scored {
                        o.int("dupsDropped", 0);
                    }
                }
                match terms {
                    0 => o.raw(DOC, b"inputStage", &none()),
                    1 => o.raw(DOC, b"inputStage", &scan()),
                    _ => o.raw(ARRAY, b"inputStages", &V::array((0..terms).map(|_| V::own(DOC, scan()))).b),
                }
            };
            if t.scored {
                self.stage("TEXT_OR", &NONE, (docs, docs), &mut more, None)
            } else {
                self.fetch(&NONE, self.stage("OR", &NONE, (docs, docs), &mut more, None))
            }
        };
        let mut more = |o: &mut Vec<u8>| {
            o.str("nss", &self.c.ns);
            o.doc("indexPrefix", &t.prefix);
            o.str("indexName", &t.name);
            if let Some(q) = t.find.query() {
                o.doc("parsedTextQuery", &q.explain());
            }
            o.i32("textIndexVersion", t.find.version());
            if self.ran.is_some() {
                o.int("docsRejected", 0);
            }
        };
        let found = self.stage("TEXT_MATCH", &NONE, (n, docs), &mut more, Some(input));
        if left.always() { found } else { self.fetch(&left, found) }
    }
    /// The branches of an $or, each with an index of its own.
    fn any_of(&self, v: &[Access], filter: &Part) -> Vec<u8> {
        let docs = self.counts().2;
        let all = filter.each();
        let Some(branches) = all.iter().find_map(|p| if let Part::Or(b) = p { Some(b.clone()) } else { None }) else { return self.direct("OR", false, filter) };
        let rest: Vec<Part> = all.iter().filter(|p| !matches!(p, Part::Or(_))).cloned().collect();
        let mut free = branches;
        let list = v.iter().map(|a| {
            let at = free.iter().position(|b| self.fits(a, b, &rest));
            let own = at.map_or(NONE, |i| free.remove(i));
            // conditions of the whole are left to the stage above
            let full = self.access(a, &own, false);
            let inner = get(&full, b"inputStage").filter(|_| get(&full, b"stage").is_some_and(|s| s.as_str() == Some("FETCH")) && get(&full, b"filter").is_none());
            V::own(DOC, inner.map_or(full.clone(), |i| i.v.to_vec()))
        });
        let list = V::array(list.collect::<Vec<_>>());
        let mut more = |o: &mut Vec<u8>| {
            if self.ran.is_some() {
                o.int("dupsTested", docs);
                o.int("dupsDropped", 0);
            }
            o.raw(ARRAY, b"inputStages", &list.b);
        };
        let or = self.stage("OR", &NONE, (docs, docs), &mut more, None);
        self.fetch(&Part::list(rest.clone(), true), or)
    }
    /// Is `b` the branch of the $or that this access was planned for? `rest`: what holds for all branches.
    fn fits(&self, a: &Access, b: &Part, rest: &[Part]) -> bool {
        match a {
            Access::Index { name, key_doc, ranges, .. } => self.shown(name, key_doc, 0, ranges, &Part::list([b.clone()].into_iter().chain(rest.iter().cloned()).collect(), true)).is_some_and(|s| s.ranges == *ranges),
            Access::Ids(v) => {
                let ids = |m: &M| v.iter().all(|v| m.matches(&doc_of("_id", v.t, &v.b)));
                b.each().iter().any(|p| p.path() == "_id" && query::parse(&p.doc()).is_ok_and(|m| ids(&m)))
            }
            Access::Text(_) => b.each().iter().any(|p| p.rank() == TEXT),
            _ => false,
        }
    }
    /// The whole plan, outermost stage first.
    pub(super) fn plan(&self, p: &Plan) -> Vec<u8> {
        let s = self.s;
        let (n, keys, docs) = self.counts();
        let covered = matches!(p.access, Access::Index { covered: true, .. });
        let writes = s.writes();
        if let Some(o) = self.express(p, covered) {
            return o;
        }
        let whole = matches!(s.filter, Part::Or(_));
        let mut x = match &p.access {
            Access::Ids(v) if v.len() == 1 && self.is_one("_id") && (s.name == "COUNT" || s.keys) => self.stage(
                "IDHACK",
                &NONE,
                (n, docs),
                &mut |o| {
                    if self.ran.is_some() {
                        o.int("keysExamined", keys);
                        o.int("docsExamined", docs);
                    }
                },
                None,
            ),
            Access::Index { name, key_doc, back, skip, ranges, .. } if covered && s.name == "COUNT" => {
                self.count_scan(name, key_doc, (*skip, ranges), *back)
            }
            a => self.access(a, &s.filter, covered),
        };
        if s.keys && get(&x, b"stage").is_some_and(|s| s.as_str() == Some("FETCH")) && get(&x, b"filter").is_none() {
            x = get(&x, b"inputStage").map_or(x.clone(), |i| i.v.to_vec());
        }
        if !p.sorted {
            x = self.sorted(x);
        }
        if s.skip > 0 && s.name != "COUNT" {
            x = self.skipped(p, x);
        }
        if s.keys {
            x = self.plain("RETURN_KEY", &mut |_| {}, x);
        }
        if writes {
            x = self.written(x);
        }
        if let Some((doc, simple)) = s.proj.as_ref().filter(|_| s.name != "COUNT") {
            let name = if covered && !(s.leaps && iter(doc).any(|e| e.key.contains(&b'.'))) {
                "PROJECTION_COVERED"
            } else if *simple && !writes {
                "PROJECTION_SIMPLE"
            } else {
                "PROJECTION_DEFAULT"
            };
            x = self.plain(name, &mut |o| o.doc("transformBy", doc), x);
        }
        if s.limit > 0 && p.sorted && s.name != "COUNT" {
            x = self.plain("LIMIT", &mut |o| o.int("limitAmount", s.limit), x);
        }
        if whole {
            x = self.plain("SUBPLAN", &mut |_| {}, x);
        }
        if s.name == "COUNT" { self.counted(n, Some(x), "COUNT") } else { x }
    }
    /// Does the filter ask for one value of this field, and for nothing else?
    fn is_one(&self, path: &str) -> bool {
        matches!(&self.s.filter, Part::Test(p, _, "$eq", t, _) if p == path && !matches!(*t, NULL | ARRAY))
    }
    /// The short way for one key, if this plan is one.
    fn express(&self, p: &Plan, covered: bool) -> Option<Vec<u8>> {
        let s = self.s;
        let (n, keys, docs) = self.counts();
        let writes = s.writes();
        let (name, key) = match &p.access {
            _ if s.hinted || s.skip > 0 || s.keys || s.bounded || !matches!(s.name, "" | "UPDATE" | "DELETE") => return None,
            Access::Ids(v) if v.len() == 1 && self.is_one("_id") && self.c.options().clustered.is_none() => ("_id_", id_key()),
            Access::Index { name, key_doc, .. } if s.name.is_empty() && s.limit == 1 && s.sort.is_empty() && iter(key_doc).next().is_some_and(|e| self.is_one(&String::from_utf8_lossy(e.key))) => (&name[..], key_doc.clone()),
            _ => return None,
        };
        let mut o = vec![];
        let d = o.begin();
        o.str("stage", match s.name {
            "" => "EXPRESS_IXSCAN",
            "UPDATE" => "EXPRESS_UPDATE",
            _ => "EXPRESS_DELETE",
        });
        o.doc("keyPattern", &key);
        o.str("indexName", name);
        if let Some((doc, _)) = &s.proj {
            o.doc("projection", doc);
            o.bool("projectionCovered", covered);
        }
        if self.ran.is_some() {
            for (k, x) in [("nReturned", if writes && !s.gives { 0 } else { n }), ("executionTimeMillisEstimate", 0), ("keysExamined", keys), ("docsExamined", docs)] {
                o.int(k, x);
            }
            if writes {
                o.int("nWouldModify", if s.name == "UPDATE" { n } else { 0 });
                o.int("nWouldDelete", if s.name == "UPDATE" { 0 } else { n });
            }
        }
        o.end(d);
        Some(o)
    }
    /// Counts the keys between two ends, or scans them where that is not all that is asked.
    fn count_scan(&self, name: &str, key_doc: &[u8], (skip, ranges): (usize, &[crate::storage::index::bounds::Range]), back: bool) -> Vec<u8> {
        let s = self.s;
        let (n, keys, _) = self.counts();
        let shown = self.shown(name, key_doc, skip, ranges, &s.filter);
        let left = s.filter.left(&|m| shown.as_ref().is_some_and(|s| s.sure(m)) || matches!(m, M::Path(_, query::P::Cmp(query::Cmp::Eq, v)) if v.t == NULL));
        match shown.as_ref().and_then(Shown::ends_of_all).filter(|_| left.always()) {
            Some([(a, x), (b, y)]) => {
                let mut more = |o: &mut Vec<u8>| {
                    if self.ran.is_some() {
                        o.int("keysExamined", keys);
                    }
                    self.index(o, name, key_doc);
                    let d = o.begin_el(DOC, b"indexBounds");
                    o.doc("startKey", &a);
                    o.bool("startKeyInclusive", x);
                    o.doc("endKey", &b);
                    o.bool("endKeyInclusive", y);
                    o.end(d);
                };
                self.stage("COUNT_SCAN", &NONE, (n, keys), &mut more, None)
            }
            None => self.scan(name, key_doc, back, &shown.map_or(EMPTY.to_vec(), |s| s.bounds(back)), &left),
        }
    }
    fn sorted(&self, x: Vec<u8>) -> Vec<u8> {
        let s = self.s;
        let writes = s.writes();
        let mut more = |o: &mut Vec<u8>| {
            let d = o.begin_el(DOC, b"sortPattern");
            s.sort.iter().enumerate().for_each(|(i, (p, d))| match p.s.strip_prefix('\0') {
                Some(meta) => {
                    let d = o.begin_el(DOC, format!("$computed{i}").as_bytes());
                    o.str("$meta", meta);
                    o.end(d);
                }
                None => o.i32(&p.s, if *d { -1 } else { 1 }),
            });
            o.end(d);
            o.i32("memLimit", 100 << 20);
            if s.limit > 0 || writes {
                o.int("limitAmount", s.limit.max(1).saturating_add(s.skip));
            }
            o.str("type", if writes || s.sort.iter().any(|(p, _)| p.s.starts_with('\0')) { "default" } else { "simple" });
            if let Some((_, r)) = self.ran {
                o.bool("usedDisk", r.count.spills > 0);
                o.int("spills", r.count.spills as i64);
            }
        };
        self.plain("SORT", &mut more, x)
    }
    fn skipped(&self, p: &Plan, x: Vec<u8>) -> Vec<u8> {
        let s = self.s;
        // where the keys of an index tell which documents these are, only those after them are read
        let by_keys = p.sorted && matches!(p.access, Access::Index { skip: 0, .. }) && get(&x, b"stage").is_some_and(|s| s.as_str() == Some("FETCH")) && get(&x, b"filter").is_none();
        let scan = get(&x, b"inputStage").filter(|i| by_keys && get(i.v, b"stage").is_some_and(|s| s.as_str() == Some("IXSCAN"))).map(|i| i.v.to_vec());
        let skip = |x| self.plain("SKIP", &mut |o| o.int("skipAmount", s.skip), x);
        match scan {
            Some(scan) => self.fetch(&NONE, skip(scan)),
            None => skip(x),
        }
    }
    /// The stage that changes or removes what was found. An explained one never does.
    fn written(&self, x: Vec<u8>) -> Vec<u8> {
        let s = self.s;
        let (n, _, docs) = self.counts();
        let more = &mut |o: &mut Vec<u8>| {
            if self.ran.is_some() {
                match s.name {
                    "UPDATE" => [("nMatched", n), ("nWouldModify", n), ("nWouldUpsert", 0)].iter().for_each(|(k, n)| o.int(k, *n)),
                    _ => o.int("nWouldDelete", n),
                }
            }
        };
        self.stage(s.name, &NONE, (if s.gives { n } else { 0 }, docs), more, Some(x))
    }
    pub(super) fn counted(&self, n: i64, input: Option<Vec<u8>>, name: &str) -> Vec<u8> {
        let mut more = |o: &mut Vec<u8>| {
            if self.ran.is_some() {
                o.int("nCounted", n);
                o.int("nSkipped", self.s.skip.min(n));
            }
        };
        self.stage(name, &NONE, (0, if input.is_some() { self.counts().2 } else { 0 }), &mut more, input)
    }
}
/// The place that this part of a filter asks to be near.
fn near_of(p: &Part) -> Option<Near> {
    query::parse_filter(&p.doc()).ok().and_then(|m| m.near().cloned())
}

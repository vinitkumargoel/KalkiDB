//! The stages `$search`, `$searchMeta`, `$vectorSearch` and `$listSearchIndexes`. Each makes its own documents: it reads the collection
//! through a pipeline of its own, ranks what it finds, and hands that on in order.
use crate::base::err::*;
use crate::base::work::{self, Mem};
use crate::language::{meta, query};
use crate::pipeline::{agg::Agg, env::Env, parse::At, stage::{Need, Sink, Stage, Step}};
use crate::base::cluster_part::{self, Part};
use crate::search::{def::{SearchDef, VectorDef}, text::{self, Marks, Node, Stats}, vector};
use crate::storage::search_defs::{self as defs, Info};
use crate::types::bson::*;
use std::cmp::Ordering;
use std::collections::HashMap;

/// A router has no collections, and a shard has only a part of one, so neither could rank the results of a whole.
pub fn here() -> bool {
    cluster_part::part() == Part::None
}
pub fn elsewhere<T>() -> Res<T> {
    err(crate::pipeline::parse::NEEDS_ATLAS, "Search indexes, $search and $vectorSearch are not supported in a sharded cluster")
}
/// The most results of a `$vectorSearch`, and candidates.
const MOST_CANDIDATES: i64 = 10_000;

#[derive(Clone)]
enum Kind {
    /// The argument of `$search` or `$searchMeta`.
    Search(Vec<u8>),
    Meta(Vec<u8>),
    Vector(Vec<u8>),
    List(Vec<u8>),
}
#[derive(Clone)]
pub struct Search {
    kind: Kind,
    ns: String,
    /// So many results are all that the stages behind want; 0: all of them.
    pub top: usize,
}
pub fn parse(name: &str, e: &El) -> Res<Stage> {
    if !here() {
        return elsewhere();
    }
    if e.t != DOC {
        return err(TYPE, format!("the {name} stage specification must be an object"));
    }
    let arg = e.v.to_vec();
    let kind = match name {
        "$search" => Kind::Search(arg),
        "$searchMeta" => Kind::Meta(arg),
        "$vectorSearch" => Kind::Vector(arg),
        _ => Kind::List(arg),
    };
    // what is wrong with the query is told before anything is read
    match &kind {
        Kind::Search(a) | Kind::Meta(a) => drop(Asked::parse(a, matches!(kind, Kind::Meta(_)))?),
        Kind::Vector(a) => drop(Nearest::parse(a)?),
        Kind::List(a) => {
            if let Some(x) = iter(a).find(|x| !matches!(x.key, b"name" | b"id") || x.t != STR) {
                return bad(format!("$listSearchIndexes: '{}' is not an option", String::from_utf8_lossy(x.key)));
            }
        }
    }
    if matches!(kind, Kind::Search(_) | Kind::Vector(_)) {
        meta::set_searched();
    }
    Ok(Stage::of(Search { kind, ns: String::new(), top: 0 }))
}
/// Tells a `$search` how many of its results the stages behind it want, so that it keeps no more.
pub fn bound(v: &mut [Stage]) {
    let wanted = match v.get(1..) {
        Some([Stage::Limit(n), ..]) => *n as usize,
        Some([Stage::Skip(s), Stage::Limit(n), ..]) => s.saturating_add(*n) as usize,
        _ => return,
    };
    if let Some(s) = v.first_mut().and_then(Stage::step_mut::<Search>) {
        s.top = wanted;
    }
}
impl Step for Search {
    fn copy(&self) -> Box<dyn Step> {
        Box::new(self.clone())
    }
    fn source(&self) -> bool {
        true
    }
    fn aside(&self) -> bool {
        true
    }
    fn place(&mut self, ns: &str) {
        self.ns = ns.into();
    }
    fn tells(&self) -> u8 {
        match self.kind {
            Kind::Search(_) | Kind::Vector(_) => meta::SCORE,
            _ => 0,
        }
    }
    fn needs(&self, at: &At, out: &mut Vec<Need>) {
        let action = if matches!(self.kind, Kind::List(_)) { "listSearchIndexes" } else { "find" };
        out.push((at.db.into(), at.coll.unwrap_or("").into(), action));
    }
    fn each(&mut self, doc: &[u8], _: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<bool> {
        sink(doc, env)
    }
    fn end(&mut self, mem: &mut Mem, sink: &mut Sink, env: &mut Option<Env>) -> Res<()> {
        let Some(e) = env.as_mut() else { return err(INTERNAL_ERROR, "a search has nothing to run on") };
        let coll = self.ns.split_once('.').map_or("", |x| x.1).to_string();
        let found = e.db.any(&self.ns)?;
        let indexes = match &found {
            Some(c) => defs::list(e.db, c)?,
            None => vec![],
        };
        match &self.kind {
            Kind::List(a) => {
                let (name, id) = (opt_str(a, "name"), opt_str(a, "id"));
                for i in indexes.iter().filter(|i| name.is_none_or(|n| n == i.name) && id.is_none_or(|x| x == i.id)) {
                    if !sink(&i.shown(), &mut Some(e.again()))? {
                        break;
                    }
                }
                Ok(())
            }
            // a collection that isn't there holds nothing
            _ if found.is_none() => match &self.kind {
                Kind::Meta(_) => sink(&doc(|o| counted(o, 0, false)), env).map(drop),
                _ => Ok(()),
            },
            Kind::Vector(a) => {
                let q = Nearest::parse(a)?;
                q.run(e, &coll, index(&indexes, &q.index, true, &self.ns)?, mem, sink)
            }
            Kind::Search(a) | Kind::Meta(a) => {
                let meta = matches!(self.kind, Kind::Meta(_));
                let q = Asked::parse(a, meta)?;
                let i = index(&indexes, &q.index, false, &self.ns)?;
                let def = SearchDef::parse(&i.definition)?;
                if meta { q.summary(e, &coll, &def, mem, sink) } else { q.run(e, &coll, &def, self.top, mem, sink) }
            }
        }
    }
}
fn index<'a>(all: &'a [Info], name: &str, vector: bool, ns: &str) -> Res<&'a Info> {
    let kind = if vector { "vectorSearch" } else { "search" };
    match all.iter().find(|i| i.name == name) {
        Some(i) if i.vector == vector => Ok(i),
        Some(_) => bad(format!("The search index '{name}' on {ns} is not of type {kind}")),
        None => err(INDEX_NOT_FOUND, format!("There is no {kind} index named '{name}' on {ns}. Create it with createSearchIndexes.")),
    }
}
/// Gives each document of the collection that passes `filter` to `f`.
fn scan(env: &mut Env, coll: &str, filter: Option<&[u8]>, f: &mut dyn FnMut(&[u8]) -> Res<()>) -> Res<()> {
    let stages = match filter {
        Some(m) => vec![Stage::Match(query::parse_match(m)?)],
        None => vec![],
    };
    let mut a = Agg::open(env, Some(coll), stages, None, &mut |_, _| Ok(vec![]))?;
    a.run(env, &mut |doc, _| {
        f(doc)?;
        Ok(true)
    })
}
struct Hit {
    score: f64,
    /// The values the results are sorted by, when that was asked for.
    by: Vec<V<'static>>,
    /// Its place in the order of reading, which decides between equals.
    at: u64,
    doc: Vec<u8>,
    marks: Option<Vec<u8>>,
}
/// The best hits so far.
struct Best {
    hits: Vec<Hit>,
    most: usize,
    /// For each key: the field, or None for the score, and whether it goes down.
    sort: Vec<(Option<String>, bool)>,
    /// Once there are `most`, a hit has to score above this to be among them.
    floor: f64,
}
impl Best {
    fn new(most: usize, sort: Vec<(Option<String>, bool)>) -> Best {
        Best { hits: vec![], most, sort, floor: f64::NEG_INFINITY }
    }
    fn order(sort: &[(Option<String>, bool)], a: &Hit, b: &Hit) -> Ordering {
        let mut by = a.by.iter().zip(&b.by);
        for (field, down) in sort {
            let o = match field {
                None => a.score.total_cmp(&b.score),
                Some(_) => by.next().map_or(Ordering::Equal, |(x, y)| x.el().cmp(&y.el())),
            };
            if o != Ordering::Equal {
                return if *down { o.reverse() } else { o };
            }
        }
        if sort.is_empty() {
            return b.score.total_cmp(&a.score).then(a.at.cmp(&b.at));
        }
        a.at.cmp(&b.at)
    }
    fn add(&mut self, score: f64, at: u64, doc: &[u8], marks: Option<Vec<u8>>, mem: &mut Mem) -> Res<()> {
        let by = self.sort.iter().filter_map(|s| s.0.as_deref()).map(|p| text::values(doc, p).first().map_or(V::new(NULL, b""), |e| V::of(*e).owned())).collect();
        let size = doc.len() + marks.as_ref().map_or(0, Vec::len) + size_of::<Hit>();
        self.hits.push(Hit { score, by, at, doc: doc.to_vec(), marks });
        mem.grow(size as isize)?;
        if self.most > 0 && self.hits.len() >= self.most.saturating_mul(2).max(64) {
            self.cut(mem)?;
        }
        Ok(())
    }
    fn cut(&mut self, mem: &mut Mem) -> Res<()> {
        let sort = &self.sort;
        self.hits.sort_by(|a, b| Best::order(sort, a, b));
        if self.most > 0 && self.hits.len() > self.most {
            let gone: usize = self.hits.drain(self.most..).map(|h| h.doc.len() + h.marks.map_or(0, |m| m.len()) + size_of::<Hit>()).sum();
            mem.grow(-(gone as isize))?;
            self.floor = self.hits.last().map_or(f64::NEG_INFINITY, |h| h.score);
        }
        Ok(())
    }
    /// Hands them on, the best first, with what `$meta` can ask of each.
    fn give(mut self, name: &str, env: &mut Env, mem: &mut Mem, sink: &mut Sink) -> Res<()> {
        self.cut(mem)?;
        for h in self.hits {
            work::check()?;
            let more = |o: &mut Vec<u8>| {
                o.f64("score", h.score);
                o.f64(name, h.score);
                if let Some(m) = &h.marks {
                    o.raw(ARRAY, b"searchHighlights", m);
                }
            };
            if !meta::also(more, || sink(&h.doc, &mut Some(env.again())))? {
                break;
            }
        }
        Ok(())
    }
}

// ---- $search and $searchMeta ----

struct Facet {
    name: String,
    path: String,
    /// The values that part the buckets, for numbers and dates; none for strings.
    boundaries: Vec<V<'static>>,
    other: Option<String>,
    most: usize,
}
struct Asked {
    index: String,
    node: Node,
    highlight: Vec<String>,
    sort: Vec<(Option<String>, bool)>,
    total: bool,
    counted: bool,
    facets: Vec<Facet>,
}
impl Asked {
    fn parse(a: &[u8], meta: bool) -> Res<Asked> {
        let name = if meta { "$searchMeta" } else { "$search" };
        let mut q = Asked { index: "default".into(), node: Node::all(), highlight: vec![], sort: vec![], total: false, counted: false, facets: vec![] };
        let mut operators = 0;
        for e in iter(a) {
            let key = key_str(e.key)?;
            match key {
                "index" => q.index = e.as_str().map_or_else(|| bad(format!("{name}: 'index' must be a string")), |s| Ok(s.into()))?,
                "count" if e.t == DOC => {
                    q.counted = true;
                    q.total = match opt_str(e.v, "type").unwrap_or("lowerBound") {
                        "total" => true,
                        "lowerBound" => false,
                        _ => return bad(format!("{name}: count.type must be total or lowerBound")),
                    };
                }
                "highlight" if e.t == DOC && !meta => q.highlight = text::paths(e.v, "highlight")?.iter().map(|p| p.pattern().to_string()).collect(),
                "sort" if e.t == DOC && !meta => {
                    for s in iter(e.v) {
                        let field = key_str(s.key)?;
                        let by_score = s.t == DOC && opt_str(opt_doc(s.v, "score"), "$meta").or(opt_str(s.v, "$meta")) == Some("searchScore");
                        let order = if s.t == DOC { opt_int(s.v, "order", -1) } else { s.whole() };
                        if !(by_score || s.is_num()) || !matches!(order, 1 | -1) {
                            return bad("$search: each key of 'sort' must be 1, -1 or {score: {$meta: \"searchScore\"}}");
                        }
                        q.sort.push(((!by_score).then(|| field.to_string()), order < 0));
                    }
                }
                "concurrent" | "scoreDetails" if e.t == BOOL && !e.truthy() => {}
                "concurrent" => {}
                "facet" if meta && e.t == DOC => {
                    operators += 1;
                    if let Some(o) = get(e.v, b"operator") {
                        let mut all = iter(if o.t == DOC { o.v } else { EMPTY });
                        let (Some(x), None) = (all.next(), all.next()) else { return bad("$searchMeta: facet.operator must hold one operator") };
                        q.node = text::compile(key_str(x.key)?, &x, 0)?;
                    }
                    q.facets = iter(opt_doc(e.v, "facets")).map(|f| Facet::parse(key_str(f.key)?, f.v)).collect::<Res<_>>()?;
                    if q.facets.is_empty() {
                        return bad("$searchMeta: facet.facets must name at least one facet");
                    }
                }
                _ => {
                    q.node = text::compile(key, &e, 0)?;
                    operators += 1;
                }
            }
        }
        if operators != 1 && !(meta && operators == 0) {
            return bad(format!("{name} needs exactly one operator, such as text or compound"));
        }
        Ok(q)
    }
    /// Reads the collection once to count, if any score needs that.
    fn stats(&self, env: &mut Env, coll: &str, def: &SearchDef) -> Res<Stats> {
        let mut stats = Stats::default();
        if text::counts(&self.node) {
            scan(env, coll, None, &mut |d| text::count(def, &self.node, d, &mut stats))?;
        }
        Ok(stats)
    }
    fn run(&self, env: &mut Env, coll: &str, def: &SearchDef, top: usize, mem: &mut Mem, sink: &mut Sink) -> Res<()> {
        let stats = self.stats(env, coll, def)?;
        let mut best = Best::new(top, self.sort.clone());
        let mut at = 0;
        scan(env, coll, None, &mut |d| {
            let mut marks = (!self.highlight.is_empty()).then(Marks::new);
            if let Some(score) = text::score(def, &self.node, d, &stats, &mut marks)? {
                let marks = marks.map(|m| highlights(d, m, &self.highlight));
                best.add(score, at, d, marks, mem)?;
                at += 1;
            }
            Ok(())
        })?;
        best.give("searchScore", env, mem, sink)
    }
    /// The one document of `$searchMeta`: how many there are, and in which facets.
    fn summary(&self, env: &mut Env, coll: &str, def: &SearchDef, mem: &mut Mem, sink: &mut Sink) -> Res<()> {
        let stats = Stats::default();
        let mut n = 0;
        let mut tallies: Vec<HashMap<Vec<u8>, (V<'static>, u64)>> = self.facets.iter().map(|_| HashMap::new()).collect();
        scan(env, coll, None, &mut |d| {
            if text::score(def, &self.node, d, &stats, &mut None)?.is_none() {
                return Ok(());
            }
            n += 1;
            for (f, tally) in self.facets.iter().zip(&mut tallies) {
                // a document counts once in each bucket
                let mut seen: Vec<Vec<u8>> = vec![];
                for v in text::values(d, &f.path) {
                    let Some(id) = f.bucket(&v) else { continue };
                    let mut key = vec![id.t];
                    key.extend_from_slice(&id.b);
                    if !seen.contains(&key) {
                        if !tally.contains_key(&key) {
                            mem.grow((key.len() * 2 + 64) as isize)?;
                        }
                        tally.entry(key.clone()).or_insert((id, 0)).1 += 1;
                        seen.push(key);
                    }
                }
            }
            Ok(())
        })?;
        let out = doc(|o| {
            counted(o, n, self.total);
            if self.facets.is_empty() {
                return;
            }
            let all = o.begin_el(DOC, b"facet");
            for (f, tally) in self.facets.iter().zip(tallies) {
                let mut buckets: Vec<(V, u64)> = tally.into_values().collect();
                if f.boundaries.is_empty() {
                    buckets.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.el().cmp(&b.0.el())));
                    buckets.truncate(f.most);
                } else {
                    // in the order of the boundaries, with the empty ones, and the rest last
                    let count = |id: &V| buckets.iter().find(|b| b.0.t == id.t && b.0.b == id.b).map_or(0, |b| b.1);
                    let mut all: Vec<(V, u64)> = f.boundaries[..f.boundaries.len() - 1].iter().map(|b| (b.clone(), count(b))).collect();
                    if let Some(name) = &f.other {
                        all.push((V::str(name), count(&V::str(name))));
                    }
                    buckets = all;
                }
                let x = o.begin_el(DOC, f.name.as_bytes());
                let a = o.begin_el(ARRAY, b"buckets");
                for (i, (id, count)) in buckets.iter().enumerate() {
                    let b = o.begin_el(DOC, &idx(i));
                    o.raw(id.t, b"_id", &id.b);
                    o.i64("count", *count as i64);
                    o.end(b);
                }
                o.end(a);
                o.end(x);
            }
            o.end(all);
        });
        sink(&out, &mut Some(env.again())).map(drop)
    }
}
fn counted(o: &mut Vec<u8>, n: u64, total: bool) {
    let c = o.begin_el(DOC, b"count");
    o.i64(if total { "total" } else { "lowerBound" }, n as i64);
    o.end(c);
}
impl Facet {
    fn parse(name: &str, d: &[u8]) -> Res<Facet> {
        let kind = opt_str(d, "type").unwrap_or("");
        let Some(path) = opt_str(d, "path") else { return bad(format!("$searchMeta: facet '{name}' needs a 'path'")) };
        let boundaries: Vec<V<'static>> = get(d, b"boundaries").iter().flat_map(|b| b.items()).map(|b| V::of(b).owned()).collect();
        let fits = |v: &V| if kind == "date" { v.t == DATE } else { v.el().is_num() };
        match kind {
            "string" => {}
            "number" | "date" => {
                if boundaries.len() < 2 || !boundaries.iter().all(fits) || !boundaries.windows(2).all(|w| w[0].el().cmp(&w[1].el()).is_lt()) {
                    return bad(format!("$searchMeta: facet '{name}' needs two or more 'boundaries' of its type, each above the one before"));
                }
            }
            _ => return bad(format!("$searchMeta: the type of facet '{name}' must be string, number or date")),
        }
        let most = opt_int(d, "numBuckets", 10).clamp(1, 1000) as usize;
        Ok(Facet { name: name.into(), path: path.into(), boundaries: if kind == "string" { vec![] } else { boundaries }, other: opt_str(d, "default").map(str::to_string), most })
    }
    /// The bucket a value goes in.
    fn bucket(&self, v: &El) -> Option<V<'static>> {
        if self.boundaries.is_empty() {
            return (v.t == STR).then(|| V::of(*v).owned());
        }
        let first = self.boundaries[0].el();
        let comparable = if first.t == DATE { v.t == DATE } else { v.is_num() };
        let inside = comparable && v.cmp(&first).is_ge() && v.cmp(&self.boundaries[self.boundaries.len() - 1].el()).is_lt();
        if inside { self.boundaries.iter().rev().find(|b| v.cmp(&b.el()).is_ge()).cloned() } else { self.other.as_deref().map(V::str) }
    }
}
/// The value of `searchHighlights`: for each string with words that were found, a piece of it around them, cut into hits and the rest.
fn highlights(doc: &[u8], mut marks: Marks, wanted: &[String]) -> Vec<u8> {
    const AROUND: usize = 100;
    marks.retain(|m| wanted.iter().any(|w| w == &m.0 || w.strip_suffix('*').is_some_and(|p| m.0.starts_with(p))));
    marks.sort();
    marks.dedup();
    let mut o = vec![];
    let a = o.begin();
    let mut n = 0;
    for group in marks.chunk_by(|a, b| a.0 == b.0 && a.1 == b.1) {
        let strings: Vec<&str> = text::values(doc, &group[0].0).iter().filter_map(|e| e.as_str()).collect();
        let Some(s) = strings.get(group[0].1) else { continue };
        let floor = |mut i: usize| {
            while !s.is_char_boundary(i) {
                i -= 1;
            }
            i
        };
        // from a little before the first hit to a little behind the last one that is near
        let start = floor(group[0].2.saturating_sub(AROUND));
        let near = group.iter().take_while(|m| m.3 <= group[0].3 + AROUND * 2).map(|m| m.3).max().unwrap_or(group[0].3);
        let end = floor((near + AROUND).min(s.len()));
        let d = o.begin_el(DOC, &idx(n));
        n += 1;
        o.str("path", &group[0].0);
        o.f64("score", group.len() as f64);
        let texts = o.begin_el(ARRAY, b"texts");
        let (mut at, mut k) = (start, 0);
        let mut piece = |o: &mut Vec<u8>, value: &str, kind: &str| {
            if !value.is_empty() {
                let x = o.begin_el(DOC, &idx(k));
                o.str("value", value);
                o.str("type", kind);
                o.end(x);
                k += 1;
            }
        };
        for m in group.iter().filter(|m| m.3 <= end) {
            if m.2 < at {
                continue;
            }
            piece(&mut o, &s[at..m.2], "text");
            piece(&mut o, &s[m.2..m.3], "hit");
            at = m.3;
        }
        piece(&mut o, &s[at..end], "text");
        o.end(texts);
        o.end(d);
    }
    o.end(a);
    o
}

// ---- $vectorSearch ----

struct Nearest {
    index: String,
    path: String,
    query: Vec<u8>,
    limit: usize,
    filter: Option<Vec<u8>>,
}
impl Nearest {
    fn parse(a: &[u8]) -> Res<Nearest> {
        if let Some(x) = iter(a).find(|x| ![&b"index"[..], b"path", b"queryVector", b"numCandidates", b"limit", b"filter", b"exact"].contains(&x.key)) {
            return bad(format!("$vectorSearch: '{}' is not supported", String::from_utf8_lossy(x.key)));
        }
        let text = |k: &str| opt_str(a, k).map_or_else(|| bad(format!("$vectorSearch needs '{k}', a string")), |s| Ok(s.to_string()));
        let exact = opt_bool(a, "exact", false);
        let limit = opt_int(a, "limit", 0);
        if !(1..=MOST_CANDIDATES).contains(&limit) {
            return bad(format!("$vectorSearch: 'limit' must be from 1 to {MOST_CANDIDATES}"));
        }
        // every vector is compared, so this only has to make sense
        match get(a, b"numCandidates") {
            Some(n) if !exact && (!n.is_num() || !(limit..=MOST_CANDIDATES).contains(&n.whole())) => return bad(format!("$vectorSearch: 'numCandidates' must be from 'limit' to {MOST_CANDIDATES}")),
            None if !exact => return bad("$vectorSearch needs 'numCandidates', or exact: true"),
            _ => {}
        }
        let Some(q) = get(a, b"queryVector") else { return bad("$vectorSearch needs 'queryVector'") };
        let query = doc(|o| o.raw(q.t, b"v", q.v));
        let filter = match get(a, b"filter") {
            None => None,
            Some(f) if f.t == DOC => Some(f.v.to_vec()),
            Some(_) => return bad("$vectorSearch: 'filter' must be a document"),
        };
        Ok(Nearest { index: text("index")?, path: text("path")?, query, limit: limit as usize, filter })
    }
    fn run(&self, env: &mut Env, coll: &str, index: &Info, mem: &mut Mem, sink: &mut Sink) -> Res<()> {
        let def = VectorDef::parse(&index.definition)?;
        let Some(&(_, dims, similarity)) = def.vectors.iter().find(|v| v.0 == self.path) else {
            return bad(format!("$vectorSearch: '{}' is not a vector field of the index '{}'", self.path, self.index));
        };
        let q = vector::query(&get(&self.query, b"v").unwrap_or(El::MISSING), dims, similarity)?;
        let filter = self.filter.as_deref().filter(|f| !is_empty(f));
        if let Some(f) = filter {
            allowed(f, &def.filters)?;
        }
        let mut best = Best::new(self.limit, vec![]);
        let (mut at, mut v) = (0, vec![]);
        scan(env, coll, filter, &mut |d| {
            work::spend(1 + dims / 64)?;
            for x in text::values_of(d, &self.path) {
                if vector::read(&x, dims, &mut v)
                    && let Some(score) = vector::score(&q, &v, similarity)
                {
                    // only what may still be among the best is worth a copy
                    if score > best.floor {
                        best.add(score, at, d, None, mem)?;
                        at += 1;
                    }
                }
            }
            Ok(())
        })?;
        best.give("vectorSearchScore", env, mem, sink)
    }
}
/// A filter of a `$vectorSearch` may only look at the fields its index has for that, in a few ways.
fn allowed(filter: &[u8], fields: &[String]) -> Res<()> {
    for e in iter(filter) {
        match e.key {
            b"$and" | b"$or" | b"$nor" => e.items().filter(|x| x.t == DOC).try_for_each(|x| allowed(x.v, fields))?,
            k => {
                let k = String::from_utf8_lossy(k);
                if !fields.iter().any(|f| *f == k) {
                    return bad(format!("$vectorSearch: the path '{k}' needs to be indexed as a filter field"));
                }
                if e.t == DOC && iter(e.v).next().is_some_and(|x| x.key.starts_with(b"$")) {
                    let ok = |x: El| matches!(x.key, b"$eq" | b"$ne" | b"$gt" | b"$gte" | b"$lt" | b"$lte" | b"$in" | b"$nin" | b"$exists" | b"$not");
                    if !iter(e.v).all(ok) {
                        return bad(format!("$vectorSearch: only $eq, $ne, $gt, $gte, $lt, $lte, $in, $nin, $exists and $not may filter '{k}'"));
                    }
                }
            }
        }
    }
    Ok(())
}

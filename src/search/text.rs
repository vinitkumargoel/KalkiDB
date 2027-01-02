//! The operators of `$search`: what each finds in a document, and its score. Scores are those of BM25, as Lucene works them out, from
//! how often the words are in all documents, which a first reading of the collection counts.
use crate::base::err::*;
use crate::base::work;
use crate::regexes::Regex;
use crate::search::analyze::{Analyzer, Token, fold};
use crate::search::def::{Field, SearchDef};
use crate::types::bson::*;
use std::cmp::Ordering;
use std::collections::HashMap;

const K1: f64 = 1.2;
const B: f64 = 0.75;
/// The places between the strings of an array, so that no phrase spans two.
const GAP: u32 = 100;
const MOST_WORDS: usize = 1024;

pub enum Modify {
    None,
    Boost(f64),
    Constant(f64),
}
pub struct PathSpec {
    name: String,
    multi: Option<String>,
    wildcard: bool,
}
#[derive(Clone, Copy)]
pub struct Fuzzy {
    edits: usize,
    prefix: usize,
}
pub enum Kind {
    /// The words of the query, any of which may match.
    Text { paths: Vec<PathSpec>, queries: Vec<String>, fuzzy: Option<Fuzzy> },
    Phrase { paths: Vec<PathSpec>, queries: Vec<String>, slop: u32 },
    Auto { paths: Vec<PathSpec>, queries: Vec<String>, ordered: bool, fuzzy: Option<Fuzzy> },
    /// wildcard and regex
    Pattern { paths: Vec<PathSpec>, patterns: Vec<Regex>, analyzed: bool },
    /// equals and in
    Equals { paths: Vec<PathSpec>, values: Vec<V<'static>> },
    Range { paths: Vec<PathSpec>, ends: [Option<V<'static>>; 4] },
    Near { paths: Vec<PathSpec>, origin: f64, pivot: f64, date: bool },
    Exists { path: String },
    Compound { must: Vec<Node>, not: Vec<Node>, should: Vec<Node>, filter: Vec<Node>, least: usize },
}
pub struct Node {
    pub kind: Kind,
    modify: Modify,
}
impl Node {
    /// What finds every document.
    pub fn all() -> Node {
        Node { kind: Kind::Compound { must: vec![], not: vec![], should: vec![], filter: vec![], least: 0 }, modify: Modify::None }
    }
}
impl PathSpec {
    pub fn pattern(&self) -> &str {
        &self.name
    }
}
pub const OPERATORS: [&str; 11] = ["autocomplete", "compound", "equals", "exists", "in", "near", "phrase", "range", "regex", "text", "wildcard"];

fn strings(d: &[u8], key: &str, op: &str) -> Res<Vec<String>> {
    let all: Option<Vec<String>> = match get(d, key.as_bytes()) {
        Some(e) if e.t == STR => e.as_str().map(|s| vec![s.to_string()]),
        Some(e) if e.t == ARRAY => e.items().map(|x| x.as_str().map(str::to_string)).collect(),
        _ => None,
    };
    let all = all.filter(|a| !a.is_empty() && a.iter().all(|s| !s.is_empty()));
    let all = all.map_or_else(|| bad(format!("$search {op}: '{key}' must be a non-empty string or an array of them")), Ok)?;
    if all.iter().map(|s| s.len()).sum::<usize>() > 16 * MOST_WORDS {
        return bad(format!("$search {op}: '{key}' is too long"));
    }
    Ok(all)
}
pub fn paths(d: &[u8], op: &str) -> Res<Vec<PathSpec>> {
    let one = |e: El| -> Res<PathSpec> {
        let plain = |s: &str| PathSpec { name: s.into(), multi: None, wildcard: false };
        match e.t {
            STR => Ok(plain(e.as_str().unwrap_or(""))),
            DOC if let Some(w) = opt_str(e.v, "wildcard") => Ok(PathSpec { wildcard: true, ..plain(w) }),
            DOC if let Some(v) = opt_str(e.v, "value") => Ok(PathSpec { multi: opt_str(e.v, "multi").map(str::to_string), ..plain(v) }),
            _ => bad(format!("$search {op}: 'path' must be a string, {{value, multi}} or {{wildcard}}")),
        }
    };
    match get(d, b"path") {
        Some(e) if e.t == ARRAY && e.items().next().is_some() => e.items().map(one).collect(),
        Some(e) if e.t != ARRAY => Ok(vec![one(e)?]),
        _ => bad(format!("$search {op} needs a 'path'")),
    }
}
fn known(d: &[u8], keys: &[&str], op: &str) -> Res<()> {
    match iter(d).find(|e| e.key != b"score" && !keys.iter().any(|k| k.as_bytes() == e.key)) {
        Some(e) => bad(format!("$search {op}: '{}' is not supported", String::from_utf8_lossy(e.key))),
        None => Ok(()),
    }
}
/// A whole number that may be left out. Anything else is refused: taken as if it was not there, it would only surprise.
fn natural(d: &[u8], key: &str, default: i64, what: &str) -> Res<i64> {
    match get(d, key.as_bytes()) {
        None => Ok(default),
        Some(e) if e.is_num() && e.as_f64() >= 0.0 && e.as_f64().fract() == 0.0 => Ok(e.whole()),
        Some(_) => bad(format!("$search {what} must be a whole number that is not negative")),
    }
}
fn fuzzy(d: &[u8]) -> Res<Option<Fuzzy>> {
    let Some(f) = get(d, b"fuzzy") else { return Ok(None) };
    if f.t != DOC {
        return bad("$search: 'fuzzy' must be a document");
    }
    let edits = natural(f.v, "maxEdits", 2, "fuzzy.maxEdits")?;
    if !(1..=2).contains(&edits) {
        return bad("$search: fuzzy.maxEdits must be 1 or 2");
    }
    Ok(Some(Fuzzy { edits: edits as usize, prefix: natural(f.v, "prefixLength", 0, "fuzzy.prefixLength")? as usize }))
}
fn modify(d: &[u8]) -> Res<Modify> {
    let Some(s) = get(d, b"score") else { return Ok(Modify::None) };
    let value = |m: &[u8]| get(m, b"value").filter(|v| v.is_num() && v.as_f64() > 0.0 && v.as_f64().is_finite()).map(|v| v.as_f64());
    let mut all = iter(if s.t == DOC { s.v } else { EMPTY });
    match (all.next(), all.next()) {
        (Some(e), None) if e.key == b"boost" && e.t == DOC => value(e.v).map(Modify::Boost).map_or_else(|| bad("$search: score.boost needs a 'value' above 0"), Ok),
        (Some(e), None) if e.key == b"constant" && e.t == DOC => value(e.v).map(Modify::Constant).map_or_else(|| bad("$search: score.constant needs a 'value' above 0"), Ok),
        _ => bad("$search: 'score' must be {boost: {value}} or {constant: {value}}; function scores are not supported"),
    }
}
fn scalar(e: &El) -> bool {
    matches!(e.t, BOOL | OID | DOUBLE | I32 | I64 | DEC | DATE | STR | NULL | BIN)
}
/// Which operator does a document hold, beside the options of the stage?
pub fn compile(name: &str, e: &El, depth: usize) -> Res<Node> {
    if !OPERATORS.contains(&name) {
        return bad(format!("$search: '{name}' is not a supported operator or option. Supported operators: {}", OPERATORS.join(", ")));
    }
    if e.t != DOC {
        return bad(format!("$search {name} must be a document"));
    }
    if depth > 10 {
        return bad("$search: compound operators are nested too deeply");
    }
    let d = e.v;
    let kind = match name {
        "text" => {
            known(d, &["query", "path", "fuzzy"], name)?;
            Kind::Text { paths: paths(d, name)?, queries: strings(d, "query", name)?, fuzzy: fuzzy(d)? }
        }
        "phrase" => {
            known(d, &["query", "path", "slop"], name)?;
            Kind::Phrase { paths: paths(d, name)?, queries: strings(d, "query", name)?, slop: natural(d, "slop", 0, "phrase: 'slop'")?.min(1000) as u32 }
        }
        "autocomplete" => {
            known(d, &["query", "path", "fuzzy", "tokenOrder"], name)?;
            let ordered = match opt_str(d, "tokenOrder").unwrap_or("any") {
                "any" => false,
                "sequential" => true,
                _ => return bad("$search autocomplete: tokenOrder must be any or sequential"),
            };
            Kind::Auto { paths: paths(d, name)?, queries: strings(d, "query", name)?, ordered, fuzzy: fuzzy(d)? }
        }
        "wildcard" | "regex" => {
            known(d, &["query", "path", "allowAnalyzedField"], name)?;
            let patterns = strings(d, "query", name)?
                .iter()
                .map(|q| {
                    let p = if name == "regex" { q.clone() } else { glob(q) };
                    Regex::new(&format!(r"\A(?:{p})\z"), "s").map_or_else(|_| bad(format!("$search {name}: invalid pattern '{q}'")), Ok)
                })
                .collect::<Res<_>>()?;
            Kind::Pattern { paths: paths(d, name)?, patterns, analyzed: opt_bool(d, "allowAnalyzedField", false) }
        }
        "equals" | "in" => {
            known(d, &["path", "value"], name)?;
            let v = get(d, b"value").unwrap_or(El::MISSING);
            let values: Vec<V<'static>> = match v.t {
                ARRAY if name == "in" => v.items().map(|x| scalar(&x).then(|| V::of(x).owned())).collect::<Option<_>>().unwrap_or_default(),
                _ if scalar(&v) => vec![V::of(v).owned()],
                _ => vec![],
            };
            if values.is_empty() {
                return bad(format!("$search {name}: 'value' must be a boolean, id, number, date, string or null{}", if name == "in" { ", or an array of them" } else { "" }));
            }
            Kind::Equals { paths: paths(d, name)?, values }
        }
        "range" => {
            known(d, &["path", "gt", "gte", "lt", "lte"], name)?;
            let ends = ["gt", "gte", "lt", "lte"].map(|k| get(d, k.as_bytes()).map(|e| V::of(e).owned()));
            let ok = |v: &V| v.el().is_num() && !v.el().as_f64().is_nan() || matches!(v.t, DATE | STR);
            if ends.iter().all(Option::is_none) || !ends.iter().flatten().all(ok) {
                return bad("$search range needs gt, gte, lt or lte with numbers, dates or strings");
            }
            Kind::Range { paths: paths(d, name)?, ends }
        }
        "near" => {
            known(d, &["path", "origin", "pivot"], name)?;
            let (origin, pivot) = (get(d, b"origin").unwrap_or(El::MISSING), get(d, b"pivot").unwrap_or(El::MISSING));
            if !(origin.is_num() && origin.as_f64().is_finite() || origin.t == DATE) || !pivot.is_num() || !(pivot.as_f64() > 0.0 && pivot.as_f64().is_finite()) {
                return bad("$search near needs an 'origin' that is a number or a date, and a 'pivot' above 0");
            }
            let date = origin.t == DATE;
            Kind::Near { paths: paths(d, name)?, origin: if date { rd64(origin.v) as i64 as f64 } else { origin.as_f64() }, pivot: pivot.as_f64(), date }
        }
        "exists" => {
            known(d, &["path"], name)?;
            match opt_str(d, "path") {
                Some(p) => Kind::Exists { path: p.into() },
                None => return bad("$search exists: 'path' must be a string"),
            }
        }
        _ => {
            known(d, &["must", "mustNot", "should", "filter", "minimumShouldMatch"], name)?;
            let clause = |k: &str| -> Res<Vec<Node>> {
                let one = |c: El| {
                    let mut all = iter(if c.t == DOC { c.v } else { EMPTY });
                    match (all.next(), all.next()) {
                        (Some(x), None) => compile(key_str(x.key)?, &x, depth + 1),
                        _ => bad(format!("$search compound.{k}: each clause must be a document with one operator")),
                    }
                };
                match get(d, k.as_bytes()) {
                    None => Ok(vec![]),
                    Some(c) if c.t == ARRAY => c.items().map(one).collect(),
                    Some(c) => Ok(vec![one(c)?]),
                }
            };
            let (must, not, should, filter) = (clause("must")?, clause("mustNot")?, clause("should")?, clause("filter")?);
            let least = opt_int(d, "minimumShouldMatch", i64::from(must.is_empty() && filter.is_empty() && !should.is_empty()));
            if least < 0 || least as usize > should.len() {
                return bad("$search compound: minimumShouldMatch can't be more than the number of should clauses");
            }
            Kind::Compound { must, not, should, filter, least: least as usize }
        }
    };
    Ok(Node { kind, modify: modify(d)? })
}
/// A wildcard as a regular expression: * is any text, ? any character, and \ takes the next one as it is.
fn glob(q: &str) -> String {
    let mut out = String::new();
    let mut chars = q.chars();
    let plain = |c: char, out: &mut String| {
        if !c.is_alphanumeric() && c.is_ascii() {
            out.push('\\');
        }
        out.push(c);
    };
    while let Some(c) = chars.next() {
        match c {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            '\\' => plain(chars.next().unwrap_or('\\'), &mut out),
            c => plain(c, &mut out),
        }
    }
    out
}

// ---- what a document holds ----

/// The values at a path, those of arrays one by one.
pub fn values<'a>(doc: &'a [u8], path: &str) -> Vec<El<'a>> {
    fn go<'a>(e: El<'a>, rest: Option<&str>, out: &mut Vec<El<'a>>) {
        match (e.t, rest) {
            (ARRAY, _) => e.items().for_each(|x| go(x, rest, out)),
            (_, None) => out.push(e),
            (DOC, Some(p)) => {
                let (first, more) = p.split_once('.').map_or((p, None), |(a, b)| (a, Some(b)));
                if let Some(x) = get(e.v, first.as_bytes()) {
                    go(x, more, out);
                }
            }
            _ => {}
        }
    }
    let mut out = vec![];
    go(El { t: DOC, key: b"", v: doc }, Some(path), &mut out);
    out
}
/// Gives the value at a path, which may be an array, as a vector is: only arrays on the way there are gone through. `f` gets None for an item
/// of these that has none, as a document can have a million of them, and ends it all with false.
pub fn values_of<'a>(doc: &'a [u8], path: &str, f: &mut dyn FnMut(Option<El<'a>>) -> bool) -> bool {
    let (first, rest) = path.split_once('.').map_or((path, None), |(a, b)| (a, Some(b)));
    match (get(doc, first.as_bytes()), rest) {
        (Some(e), None) => f(Some(e)),
        (Some(e), Some(rest)) if e.t == DOC => values_of(e.v, rest, f),
        (Some(e), Some(rest)) if e.t == ARRAY => e.items().all(|x| if x.t == DOC { values_of(x.v, rest, f) } else { f(None) }),
        _ => f(None),
    }
}
/// The values of a field, as values() gives them, and what it takes to find them is counted.
pub fn values_at<'a>(doc: &'a [u8], path: &str) -> Res<Vec<El<'a>>> {
    work::spend(1 + (doc.len() >> 10))?;
    let v = values(doc, path);
    work::spend(v.len() / 8)?;
    Ok(v)
}
/// Every path of a document that ends in something other than a document, with the values there.
fn leaves<'a>(e: El<'a>, at: &mut String, out: &mut HashMap<String, Vec<El<'a>>>) -> Res<()> {
    work::spend(1 + at.len() / 16)?;
    match e.t {
        DOC => {
            for x in iter(e.v) {
                let was = at.len();
                if was > 0 {
                    at.push('.');
                }
                at.push_str(&String::from_utf8_lossy(x.key));
                if x.t == ARRAY {
                    out.entry(at.clone()).or_default(); // also when it is empty
                }
                leaves(x, at, out)?;
                at.truncate(was);
            }
            Ok(())
        }
        ARRAY => e.items().try_for_each(|x| leaves(x, at, out)),
        _ => {
            match out.get_mut(at.as_str()) {
                Some(v) => v.push(e),
                None => _ = out.insert(at.clone(), vec![e]),
            }
            Ok(())
        }
    }
}
/// The fields that are meant, each with its values. All of them are found in one go, as a document may have a great many.
fn concrete<'a>(doc: &'a [u8], spec: &PathSpec) -> Res<Vec<(String, Vec<El<'a>>)>> {
    if !spec.wildcard {
        return Ok(vec![(spec.name.clone(), values_at(doc, &spec.name)?)]);
    }
    let parts: Vec<&str> = spec.name.split('*').collect();
    let fits = |p: &str| {
        if parts.len() == 1 {
            return p == parts[0];
        }
        let Some(mut rest) = p.strip_prefix(parts[0]) else { return false };
        for part in &parts[1..parts.len() - 1] {
            match rest.find(part) {
                Some(i) => rest = &rest[i + part.len()..],
                None => return false,
            }
        }
        rest.ends_with(parts[parts.len() - 1])
    };
    let mut all = HashMap::new();
    leaves(El { t: DOC, key: b"", v: doc }, &mut String::new(), &mut all)?;
    let mut all: Vec<(String, Vec<El>)> = all.into_iter().filter(|x| fits(&x.0)).collect();
    all.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    work::spend(all.len())?;
    Ok(all)
}
/// The strings of a field, as one list of words.
struct Words<'a> {
    strings: Vec<&'a str>,
    /// With the number of the string each is in.
    tokens: Vec<(usize, Token)>,
}
fn words<'a>(values: &[El<'a>], analyzer: Analyzer, folded: bool) -> Res<Words<'a>> {
    let strings: Vec<&str> = values.iter().filter_map(|e| e.as_str()).collect();
    let (mut tokens, mut base) = (vec![], 0);
    for (n, s) in strings.iter().enumerate() {
        work::spend(1 + s.len() / 8)?;
        let mut last = 0;
        for mut t in analyzer.tokens(s) {
            last = t.place;
            t.place += base;
            if folded {
                t.word = fold(&t.word);
            }
            tokens.push((n, t));
        }
        base += last + GAP;
    }
    Ok(Words { strings, tokens })
}
/// How the strings at a path are cut, and how a query for them is.
fn textual(def: &SearchDef, path: &str, multi: Option<&str>) -> Option<(Analyzer, Analyzer)> {
    def.at(path).into_iter().find_map(|f| match f {
        Field::Text { analyzer, search, multi: all } => match multi {
            None => Some((analyzer, search)),
            Some(m) => all.into_iter().find(|x| x.0 == m).map(|x| (x.1, x.2)),
        },
        _ => None,
    })
}
/// How many of the two words' letters have to change to make one the other, if at most `most`.
fn near_enough(a: &str, b: &str, most: usize) -> Option<usize> {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > most || a.len() > 100 {
        return None;
    }
    let mut rows = vec![(0..=b.len()).collect::<Vec<_>>()];
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let above = &rows[i - 1];
            let mut n = (above[j] + 1).min(row[j - 1] + 1).min(above[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            // two letters that changed places count as one change
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                n = n.min(rows[i - 2][j - 2] + 1);
            }
            row[j] = n;
        }
        rows.push(row);
    }
    Some(rows[a.len()][b.len()]).filter(|n| *n <= most)
}
/// How alike a word of a document is to one of the query: 1 for the same, less for one with changes, 0 for neither.
fn alike(word: &str, wanted: &str, fuzzy: Option<Fuzzy>) -> f64 {
    if word == wanted {
        return 1.0;
    }
    let Some(f) = fuzzy else { return 0.0 };
    if f.prefix > 0 && !word.chars().take(f.prefix).eq(wanted.chars().take(f.prefix)) {
        return 0.0;
    }
    let len = wanted.chars().count().min(word.chars().count()).max(1);
    near_enough(word, wanted, f.edits).map_or(0.0, |n| (1.0 - n as f64 / len as f64).max(0.0))
}

// ---- finding and scoring ----

/// What the first reading counts: for each path, the documents that have it and their words, and for each word the documents with it.
#[derive(Default)]
pub struct Stats {
    fields: HashMap<String, (u64, u64)>,
    words: HashMap<(String, String), u64>,
    /// About how many bytes both take.
    pub size: usize,
}
impl Stats {
    fn idf(&self, path: &str, word: &str) -> f64 {
        let n = self.fields.get(path).map_or(1, |f| f.0).max(1) as f64;
        let df = (self.words.get(&(path.to_string(), word.to_string())).copied().unwrap_or(1).max(1) as f64).min(n);
        (1.0 + (n - df + 0.5) / (df + 0.5)).ln()
    }
    fn weigh(&self, path: &str, freq: f64, len: usize) -> f64 {
        let (docs, words) = self.fields.get(path).copied().unwrap_or((1, len as u64));
        let average = (words as f64 / docs.max(1) as f64).max(1.0);
        freq / (freq + K1 * (1.0 - B + B * len as f64 / average))
    }
}
/// Where in a document words were found: the path, the number of its string, and the bytes.
pub type Marks = Vec<(String, usize, usize, usize)>;

/// What a leaf of the tree sees of one path of a document.
struct Seen {
    path: String,
    /// The words asked for, each with how often it was found, or 0.
    found: Vec<(String, f64)>,
    len: usize,
    /// For a phrase: how often all of it was found.
    phrase: Option<f64>,
    marks: Marks,
}
/// Counts what it takes to compare a word of a document with one of the query, so that a long text and a long query together end in time.
fn compares(word: &str, wanted: &str, fuzzy: Option<Fuzzy>) -> Res<()> {
    let near = fuzzy.is_some_and(|f| word.len().abs_diff(wanted.len()) <= 4 * (f.edits + 1) && word.len() <= 400);
    work::spend(1 + word.len() / 64 + if near { word.len() * wanted.len() / 8 } else { 0 })
}
/// The fields of some paths, each with its path as it was asked for.
fn fields<'a, 'p>(doc: &'a [u8], paths: &'p [PathSpec]) -> Res<Vec<(&'p PathSpec, (String, Vec<El<'a>>))>> {
    let mut all = vec![];
    for s in paths {
        all.extend(concrete(doc, s)?.into_iter().map(|f| (s, f)));
    }
    Ok(all)
}
/// More places than these are not shown, and cost memory.
const MOST_MARKS: usize = 1 << 17;
/// The words that a leaf looks for in a document. None: it is no leaf that scores words.
fn look(def: &SearchDef, node: &Node, doc: &[u8], mark: bool) -> Res<Option<Vec<Seen>>> {
    let mut out: Vec<Seen> = vec![];
    match &node.kind {
        Kind::Text { paths, queries, fuzzy } => {
            // the words asked for, as the fields of a document cut them: nearly always in the same way
            let mut cut: Vec<(Analyzer, Vec<String>)> = vec![];
            for (spec, (path, values)) in fields(doc, paths)? {
                let Some((index, search)) = textual(def, &path, spec.multi.as_deref()) else { continue };
                let field = words(&values, index, false)?;
                if field.strings.is_empty() {
                    continue;
                }
                if !cut.iter().any(|c| c.0 == search) {
                    let mut wanted = vec![];
                    for q in queries {
                        work::spend(1 + q.len() / 8)?;
                        wanted.extend(search.words(q).into_iter().take(MOST_WORDS - wanted.len()));
                    }
                    wanted.sort();
                    wanted.dedup();
                    cut.push((search, wanted));
                }
                let wanted = cut.iter().find(|c| c.0 == search).map_or(vec![], |c| c.1.clone());
                work::spend(wanted.len())?;
                let mut marks = vec![];
                let found = wanted
                    .into_iter()
                    .map(|w| {
                        let mut freq = 0.0;
                        for (n, t) in &field.tokens {
                            compares(&t.word, &w, *fuzzy)?;
                            let a = alike(&t.word, &w, *fuzzy);
                            if a > 0.0 {
                                freq += a;
                                if mark && marks.len() < MOST_MARKS {
                                    marks.push((path.clone(), *n, t.from, t.to));
                                }
                            }
                        }
                        Ok((w, freq))
                    })
                    .collect::<Res<_>>()?;
                out.push(Seen { len: field.tokens.len(), path: key(&path, spec), found, phrase: None, marks });
            }
        }
        Kind::Phrase { paths, queries, slop } => {
            for (spec, (path, values)) in fields(doc, paths)? {
                let Some((index, search)) = textual(def, &path, spec.multi.as_deref()) else { continue };
                let field = words(&values, index, false)?;
                if field.strings.is_empty() {
                    continue;
                }
                let mut places: HashMap<&str, Vec<usize>> = HashMap::new();
                work::spend(field.tokens.len() / 4)?;
                field.tokens.iter().enumerate().for_each(|(i, (_, t))| places.entry(&t.word).or_default().push(i));
                for q in queries {
                    work::spend(1 + q.len() / 8)?;
                    let wanted = search.tokens(q);
                    let Some(first) = wanted.first() else { continue };
                    let (mut freq, mut marks) = (0.0, vec![]);
                    for &start in places.get(first.word.as_str()).into_iter().flatten() {
                        let origin = field.tokens[start].1.place as i64 - first.place as i64;
                        let (mut off, mut hits) = (0u64, vec![start]);
                        for t in wanted.iter().skip(1) {
                            work::spend(1 + hits.len() / 8)?;
                            let at = origin + t.place as i64;
                            let all = places.get(t.word.as_str()).map_or(&[][..], |v| v);
                            match nearest(all, at, |i| field.tokens[i].1.place as i64, &hits) {
                                Some((d, i)) => {
                                    off += d;
                                    hits.push(i);
                                }
                                None => off = u64::MAX,
                            }
                            if off > *slop as u64 {
                                break;
                            }
                        }
                        if off <= *slop as u64 {
                            freq += 1.0 / (1.0 + off as f64);
                            if mark && marks.len() < MOST_MARKS {
                                marks.extend(hits.iter().map(|&i| (path.clone(), field.tokens[i].0, field.tokens[i].1.from, field.tokens[i].1.to)));
                            }
                        }
                    }
                    let found = wanted.iter().map(|t| (t.word.clone(), if places.contains_key(t.word.as_str()) { 1.0 } else { 0.0 })).collect();
                    out.push(Seen { len: field.tokens.len(), path: key(&path, spec), found, phrase: Some(freq), marks });
                }
            }
        }
        Kind::Auto { paths, queries, ordered, fuzzy } => {
            for (spec, (path, values)) in fields(doc, paths)? {
                let Some(Field::Auto { analyzer, least, most, nth, fold: folded }) = def.at(&path).into_iter().find(|f| matches!(f, Field::Auto { .. })) else { continue };
                let field = words(&values, analyzer, folded)?;
                if field.strings.is_empty() {
                    continue;
                }
                for q in queries {
                    work::spend(1 + q.len() / 8)?;
                    let mut wanted: Vec<String> = analyzer.words(q).into_iter().take(MOST_WORDS).collect();
                    if folded {
                        wanted = wanted.iter().map(|w| fold(w)).collect();
                    }
                    // only the last word may still be being typed, so only it may be shorter than the grams
                    if wanted.iter().all(|w| w.chars().count() < least) {
                        continue;
                    }
                    let begins = |word: &str, w: &str| -> Res<f64> {
                        compares(word, w, *fuzzy)?;
                        let w: String = w.chars().take(most).collect();
                        if if nth { word.contains(&w) } else { word.starts_with(&w) } {
                            return Ok(1.0);
                        }
                        let n = w.chars().count();
                        Ok(match fuzzy {
                            Some(f) => (n.saturating_sub(f.edits)..=n + f.edits).map(|n| alike(&word.chars().take(n).collect::<String>(), &w, Some(*f))).fold(0.0, f64::max),
                            None => 0.0,
                        })
                    };
                    let mut marks = vec![];
                    let found: Vec<(String, f64)> = wanted
                        .iter()
                        .map(|w| {
                            let mut freq = 0.0;
                            for (n, t) in &field.tokens {
                                let a = begins(&t.word, w)?;
                                if a > 0.0 {
                                    freq += a;
                                    if mark && marks.len() < MOST_MARKS {
                                        marks.push((path.clone(), *n, t.from, t.to));
                                    }
                                }
                            }
                            Ok((w.clone(), freq))
                        })
                        .collect::<Res<_>>()?;
                    // every word has to be there, and in this order when that was asked for
                    let mut all = found.iter().all(|f| f.1 > 0.0);
                    if all && *ordered {
                        all = false;
                        'runs: for run in field.tokens.windows(wanted.len().max(1)) {
                            for (t, w) in run.iter().zip(&wanted) {
                                if begins(&t.1.word, w)? <= 0.0 {
                                    continue 'runs;
                                }
                            }
                            all = true;
                            break;
                        }
                    }
                    if all {
                        out.push(Seen { len: field.tokens.len(), path: key(&path, spec), found, phrase: None, marks });
                    } else {
                        // it still counts towards how common the words are
                        out.push(Seen { len: field.tokens.len(), path: key(&path, spec), found, phrase: Some(0.0), marks: vec![] });
                    }
                }
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(out))
}
/// Which of these tokens, in the order of their places, stands nearest to a place and is not taken? With how far away it is.
fn nearest(all: &[usize], at: i64, place: impl Fn(usize) -> i64, taken: &[usize]) -> Option<(u64, usize)> {
    let mut right = all.partition_point(|&i| place(i) < at);
    let mut left = right;
    loop {
        let off = |k: Option<&usize>| k.map(|&i| ((place(i) - at).unsigned_abs(), i));
        let (a, b) = (off(left.checked_sub(1).and_then(|k| all.get(k))), off(all.get(right)));
        let first = match (a, b) {
            (Some(a), Some(b)) => a.0 <= b.0,
            (a, b) => a.is_some() && b.is_none(),
        };
        let best = if first { a? } else { b? };
        if !taken.contains(&best.1) {
            return Some(best);
        }
        if first { left -= 1 } else { right += 1 }
    }
}
/// The name the counts of a path go by, which the analyzer of a multi changes.
fn key(path: &str, spec: &PathSpec) -> String {
    match &spec.multi {
        Some(m) => format!("{path}\0{m}"),
        None => path.into(),
    }
}
/// Counts what one document adds to the statistics.
pub fn count(def: &SearchDef, node: &Node, doc: &[u8], stats: &mut Stats) -> Res<()> {
    if let Kind::Compound { must, should, .. } = &node.kind {
        // filters and mustNot don't score
        return must.iter().chain(should).try_for_each(|n| count(def, n, doc, stats));
    }
    let Some(all) = look(def, node, doc, false)? else { return Ok(()) };
    work::spend(all.iter().map(|s| 1 + s.len / 8).sum())?;
    for s in all {
        if !stats.fields.contains_key(&s.path) {
            stats.size += s.path.len() + 100;
        }
        let f = stats.fields.entry(s.path.clone()).or_default();
        f.0 += 1;
        f.1 += s.len as u64;
        for (word, freq) in s.found {
            if freq > 0.0 {
                let more = s.path.len() + word.len() + 140;
                let n = stats.words.entry((s.path.clone(), word)).or_default();
                stats.size += if *n == 0 { more } else { 0 };
                *n += 1;
            }
        }
    }
    Ok(())
}
/// Does anything in the tree need the statistics?
pub fn counts(node: &Node) -> bool {
    match &node.kind {
        Kind::Text { .. } | Kind::Phrase { .. } | Kind::Auto { .. } => !matches!(node.modify, Modify::Constant(_)),
        Kind::Compound { must, should, .. } => must.iter().chain(should).any(counts),
        _ => false,
    }
}
fn ordered(a: &El, b: &El) -> Option<Ordering> {
    let same = a.is_num() && b.is_num() || a.t == b.t && matches!(a.t, STR | DATE | OID | BOOL | NULL | BIN);
    same.then(|| a.cmp(b))
}
/// The values of a path that a mapping for their type has indexed, with strings as their tokens hold them.
fn indexed(def: &SearchDef, doc: &[u8], spec: &PathSpec) -> Res<Vec<V<'static>>> {
    let mut out = vec![];
    for (path, values) in concrete(doc, spec)? {
        let types = def.at(&path);
        for v in values {
            work::spend(1 + v.v.len() / 64)?;
            let found = types.iter().find_map(|f| match (f, v.t) {
                (Field::Token { lower: true }, STR) => v.as_str().map(|s| V::str(&s.to_lowercase())),
                (Field::Token { lower: false }, STR) | (Field::Number, DOUBLE | I32 | I64 | DEC) | (Field::Date, DATE) | (Field::Boolean, BOOL) | (Field::Id, OID) | (Field::Uuid, BIN) => Some(V::of(v).owned()),
                (_, NULL) => Some(V::of(v).owned()),
                _ => None,
            });
            out.extend(found);
        }
    }
    Ok(out)
}
/// Is there such a value in one of the fields?
fn any_indexed(def: &SearchDef, doc: &[u8], paths: &[PathSpec], is: impl Fn(&V) -> Res<bool>) -> Res<bool> {
    for p in paths {
        for v in indexed(def, doc, p)? {
            if is(&v)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}
/// The score of a document, or None if the operator doesn't find it.
pub fn score(def: &SearchDef, node: &Node, doc: &[u8], stats: &Stats, marks: &mut Option<Marks>) -> Res<Option<f64>> {
    work::spend(1)?;
    let raw = match &node.kind {
        Kind::Text { .. } | Kind::Phrase { .. } | Kind::Auto { .. } => {
            let mut sum = None;
            for s in look(def, node, doc, marks.is_some())?.unwrap_or_default() {
                let part = match s.phrase {
                    Some(freq) if freq > 0.0 => s.found.iter().map(|f| stats.idf(&s.path, &f.0)).sum::<f64>() * stats.weigh(&s.path, freq, s.len),
                    Some(_) => continue,
                    None if s.found.iter().all(|f| f.1 == 0.0) => continue,
                    None => s.found.iter().filter(|f| f.1 > 0.0).map(|f| stats.idf(&s.path, &f.0) * stats.weigh(&s.path, f.1, s.len)).sum(),
                };
                *sum.get_or_insert(0.0) += part;
                if let Some(m) = marks.as_mut().filter(|m| m.len() < MOST_MARKS) {
                    m.extend(s.marks);
                }
            }
            sum
        }
        Kind::Pattern { paths, patterns, analyzed } => {
            let mut hit = false;
            for spec in paths {
                for (path, values) in concrete(doc, spec)? {
                    let types = def.at(&path);
                    let token = types.iter().find_map(|f| if let Field::Token { lower } = f { Some(*lower) } else { None });
                    let text = textual(def, &path, spec.multi.as_deref());
                    for s in values.iter().filter_map(|e| e.as_str()) {
                        work::spend(1 + s.len() / 8 * patterns.len())?;
                        let fits = |w: &str| patterns.iter().any(|p| p.is_match(w));
                        hit |= match (token, text) {
                            (Some(lower), _) => fits(&if lower { s.to_lowercase() } else { s.to_string() }),
                            (None, Some((Analyzer::Keyword, _))) => fits(s),
                            (None, Some((a, _))) if *analyzed => a.words(s).iter().any(|w| fits(w)),
                            (None, Some(_)) => return bad(format!("$search: the field '{path}' is analyzed; set allowAnalyzedField to true to match its words")),
                            (None, None) => false,
                        };
                    }
                }
            }
            hit.then_some(1.0)
        }
        Kind::Equals { paths, values: wanted } => {
            let is = |v: &V| {
                work::spend(wanted.len() / 2)?;
                Ok(wanted.iter().any(|w| ordered(&v.el(), &w.el()) == Some(Ordering::Equal)))
            };
            any_indexed(def, doc, paths, is)?.then_some(1.0)
        }
        Kind::Range { paths, ends } => {
            let inside = |v: &V| {
                let is = |end: &Option<V>, ok: fn(Ordering) -> bool| end.as_ref().is_none_or(|e| ordered(&v.el(), &e.el()).is_some_and(ok));
                is(&ends[0], |o| o.is_gt()) && is(&ends[1], |o| o.is_ge()) && is(&ends[2], |o| o.is_lt()) && is(&ends[3], |o| o.is_le())
            };
            any_indexed(def, doc, paths, |v| Ok(inside(v)))?.then_some(1.0)
        }
        Kind::Near { paths, origin, pivot, date } => {
            let away = |v: &V| {
                let x = match v.t {
                    DATE if *date => rd64(&v.b) as i64 as f64,
                    _ if !*date && v.el().is_num() => v.el().as_f64(),
                    _ => return None,
                };
                Some((x - origin).abs())
            };
            let mut all = vec![];
            for p in paths {
                all.extend(indexed(def, doc, p)?.iter().filter_map(away));
            }
            all.into_iter().min_by(f64::total_cmp).map(|d| pivot / (pivot + d))
        }
        Kind::Exists { path } => (!def.at(path).is_empty() && !values_at(doc, path)?.is_empty()).then_some(1.0),
        Kind::Compound { must, not, should, filter, least } => {
            let mut sum = 0.0;
            for n in filter {
                if score(def, n, doc, stats, &mut None)?.is_none() {
                    return Ok(None);
                }
            }
            for n in not {
                if score(def, n, doc, stats, &mut None)?.is_some() {
                    return Ok(None);
                }
            }
            for n in must {
                match score(def, n, doc, stats, marks)? {
                    Some(s) => sum += s,
                    None => return Ok(None),
                }
            }
            let mut any = 0;
            for n in should {
                if let Some(s) = score(def, n, doc, stats, marks)? {
                    sum += s;
                    any += 1;
                }
            }
            // a compound with nothing but mustNot finds all the others
            let empty = must.is_empty() && filter.is_empty() && any == 0 && !should.is_empty() && *least > 0;
            (any >= *least && !empty).then_some(sum)
        }
    };
    Ok(raw.map(|s| match node.modify {
        Modify::None => s.min(f64::MAX),
        Modify::Boost(b) => (s * b).min(f64::MAX),
        Modify::Constant(c) => c,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closeness() {
        assert_eq!(near_enough("kitten", "sitten", 1), Some(1));
        assert_eq!(near_enough("form", "from", 1), Some(1));
        assert_eq!(near_enough("cat", "dog", 2), None);
        assert_eq!(glob("a*b?.c\\*"), r"a.*b.\.c\*");
    }
}

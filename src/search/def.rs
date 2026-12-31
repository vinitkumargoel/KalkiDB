//! What a search index is made of, as it is written in a definition. They are kept by storage/search_defs.rs.
use crate::base::err::*;
use crate::search::analyze::Analyzer;
use crate::types::bson::*;

// ---- search ----

#[derive(Clone, Debug)]
pub enum Field {
    Text { analyzer: Analyzer, search: Analyzer, multi: Vec<(String, Analyzer, Analyzer)> },
    Auto { analyzer: Analyzer, least: usize, most: usize, nth: bool, fold: bool },
    Token { lower: bool },
    Number,
    Date,
    Boolean,
    Id,
    Uuid,
    Document(Mapping),
}
#[derive(Clone, Debug, Default)]
pub struct Mapping {
    pub dynamic: bool,
    pub fields: Vec<(String, Vec<Field>)>,
}
#[derive(Clone, Debug)]
pub struct SearchDef {
    pub analyzer: Analyzer,
    pub search: Analyzer,
    pub root: Mapping,
}
fn refused<T>(what: impl std::fmt::Display) -> Res<T> {
    bad(format!("Invalid search index definition: {what}"))
}
fn analyzer(d: &[u8], key: &str, default: Analyzer) -> Res<Analyzer> {
    match get(d, key.as_bytes()) {
        None => Ok(default),
        Some(e) => match e.as_str().and_then(Analyzer::named) {
            Some(a) => Ok(a),
            None => refused(format!("'{key}' must be one of lucene.standard, lucene.simple, lucene.whitespace, lucene.keyword or lucene.<language>; custom analyzers are not supported")),
        },
    }
}
fn only(d: &[u8], known: &[&str], at: &str) -> Res<()> {
    match iter(d).find(|e| !known.iter().any(|k| k.as_bytes() == e.key)) {
        Some(e) => refused(format!("'{at}{}' is not supported", String::from_utf8_lossy(e.key))),
        None => Ok(()),
    }
}
impl SearchDef {
    pub fn parse(d: &[u8]) -> Res<SearchDef> {
        only(d, &["mappings", "analyzer", "searchAnalyzer"], "")?;
        let a = analyzer(d, "analyzer", Analyzer::Standard)?;
        let s = analyzer(d, "searchAnalyzer", a)?;
        let Some(m) = get(d, b"mappings").filter(|m| m.t == DOC) else { return refused("'mappings' is required") };
        let root = mapping(m.v, a, s, 0)?;
        if !root.dynamic && root.fields.is_empty() {
            return refused("'mappings' must be dynamic or name fields");
        }
        Ok(SearchDef { analyzer: a, search: s, root })
    }
    /// How a field at a path is indexed. Without an entry of its own, a field under a dynamic document takes what its value is.
    pub fn at(&self, path: &str) -> Vec<Field> {
        let mut m = &self.root;
        let mut parts = path.split('.').peekable();
        while let Some(p) = parts.next() {
            let Some((_, types)) = m.fields.iter().find(|f| f.0 == p) else { break };
            if parts.peek().is_none() {
                return types.clone();
            }
            match types.iter().find_map(|t| if let Field::Document(m) = t { Some(m) } else { None }) {
                Some(inner) => m = inner,
                None => return vec![],
            }
        }
        if !m.dynamic {
            return vec![];
        }
        vec![Field::Text { analyzer: self.analyzer, search: self.search, multi: vec![] }, Field::Number, Field::Date, Field::Boolean, Field::Id, Field::Uuid]
    }
}
fn mapping(d: &[u8], a: Analyzer, s: Analyzer, depth: usize) -> Res<Mapping> {
    only(d, &["dynamic", "fields"], "mappings.")?;
    if depth > 20 {
        return refused("fields are nested too deeply");
    }
    let mut m = Mapping { dynamic: opt_bool(d, "dynamic", false), fields: vec![] };
    for f in iter(opt_doc(d, "fields")) {
        let name = key_str(f.key)?.to_string();
        let types = match f.t {
            DOC => vec![field(f.v, a, s, depth)?],
            ARRAY => f.items().map(|x| field(x.v, a, s, depth)).collect::<Res<_>>()?,
            _ => return refused(format!("the mapping of '{name}' must be a document or an array")),
        };
        m.fields.push((name, types));
    }
    Ok(m)
}
fn field(d: &[u8], a: Analyzer, s: Analyzer, depth: usize) -> Res<Field> {
    let kind = opt_str(d, "type").unwrap_or("");
    Ok(match kind {
        "string" => {
            only(d, &["type", "analyzer", "searchAnalyzer", "multi", "indexOptions", "store", "norms", "ignoreAbove"], "")?;
            let own = analyzer(d, "analyzer", a)?;
            let multi = iter(opt_doc(d, "multi"))
                .map(|m| {
                    let x = analyzer(m.v, "analyzer", own)?;
                    Ok((key_str(m.key)?.to_string(), x, analyzer(m.v, "searchAnalyzer", x)?))
                })
                .collect::<Res<_>>()?;
            Field::Text { analyzer: own, search: analyzer(d, "searchAnalyzer", if get(d, b"analyzer").is_some() { own } else { s })?, multi }
        }
        "autocomplete" => {
            only(d, &["type", "analyzer", "tokenization", "minGrams", "maxGrams", "foldDiacritics"], "")?;
            let nth = match opt_str(d, "tokenization").unwrap_or("edgeGram") {
                "edgeGram" | "rightEdgeGram" => false,
                "nGram" => true,
                t => return refused(format!("unknown tokenization '{t}'")),
            };
            let (least, most) = (opt_int(d, "minGrams", 2), opt_int(d, "maxGrams", 15));
            if least < 1 || most < least || most > 100 {
                return refused("minGrams and maxGrams must be between 1 and 100, in that order");
            }
            Field::Auto { analyzer: analyzer(d, "analyzer", Analyzer::Standard)?, least: least as usize, most: most as usize, nth, fold: opt_bool(d, "foldDiacritics", true) }
        }
        "token" => {
            only(d, &["type", "normalizer"], "")?;
            Field::Token {
                lower: match opt_str(d, "normalizer").unwrap_or("none") {
                    "none" => false,
                    "lowercase" => true,
                    n => return refused(format!("unknown normalizer '{n}'")),
                },
            }
        }
        "number" | "numberFacet" => Field::Number,
        "date" | "dateFacet" => Field::Date,
        "boolean" => Field::Boolean,
        "objectId" => Field::Id,
        "uuid" => Field::Uuid,
        // a facet on strings needs their whole values
        "stringFacet" => Field::Token { lower: false },
        "document" => Field::Document(mapping(&doc(|o| iter(d).filter(|e| e.key != b"type").for_each(|e| o.el(&e))), a, s, depth + 1)?),
        k => return refused(format!("field type '{k}' is not supported")),
    })
}

// ---- vectors ----

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Similarity {
    Cosine,
    Euclidean,
    Dot,
}
#[derive(Debug)]
pub struct VectorDef {
    /// Path, dimensions, similarity.
    pub vectors: Vec<(String, usize, Similarity)>,
    pub filters: Vec<String>,
}
pub const MOST_DIMENSIONS: i64 = 8192;
impl VectorDef {
    pub fn parse(d: &[u8]) -> Res<VectorDef> {
        only(d, &["fields"], "")?;
        let Some(fields) = get(d, b"fields").filter(|f| f.t == ARRAY) else { return refused("'fields' must be an array") };
        let mut v = VectorDef { vectors: vec![], filters: vec![] };
        for f in fields.items() {
            if f.t != DOC {
                return refused("each of 'fields' must be a document");
            }
            let Some(path) = opt_str(f.v, "path").filter(|p| !p.is_empty() && !p.starts_with('$')) else { return refused("each field needs a 'path'") };
            match opt_str(f.v, "type") {
                Some("filter") => {
                    only(f.v, &["type", "path"], "fields.")?;
                    v.filters.push(path.into());
                }
                Some("vector") => {
                    // vectors are kept and compared as they are, so what would only shrink an index changes nothing
                    only(f.v, &["type", "path", "numDimensions", "similarity", "quantization", "indexingMethod", "hnswOptions"], "fields.")?;
                    let n = opt_int(f.v, "numDimensions", 0);
                    if !(1..=MOST_DIMENSIONS).contains(&n) {
                        return refused(format!("numDimensions must be from 1 to {MOST_DIMENSIONS}"));
                    }
                    let similarity = match opt_str(f.v, "similarity") {
                        Some("cosine") => Similarity::Cosine,
                        Some("euclidean") => Similarity::Euclidean,
                        Some("dotProduct") => Similarity::Dot,
                        _ => return refused("similarity must be cosine, euclidean or dotProduct"),
                    };
                    v.vectors.push((path.into(), n as usize, similarity));
                }
                _ => return refused("the type of a field must be vector or filter"),
            }
        }
        if v.vectors.is_empty() {
            return refused("at least one field of type vector is required");
        }
        Ok(v)
    }
}

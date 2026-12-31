//! What of a $jsonSchema a value does not satisfy.
use super::{Need, Rule, Schema, encrypted, has, misfit, twin};
use crate::regexes::Regex;
use crate::types::bson::*;

pub(super) const NEVER: &str = "expression always evaluates to false";
pub(super) fn array(o: &mut Details, key: &str, f: impl FnOnce(&mut Details, &mut usize)) {
    let at = o.begin_el(ARRAY, key.as_bytes());
    f(o, &mut 0);
    o.end(at);
}
/// Adds a document to an array.
pub(super) fn item(o: &mut Details, n: &mut usize, f: impl FnOnce(&mut Details)) {
    let at = o.begin_el(DOC, &idx(*n));
    f(o);
    o.end(at);
    *n += 1;
}
pub(super) fn titles(o: &mut Details, raw: &[u8]) {
    for k in [b"title".as_slice(), b"description"] {
        get(raw, k).into_iter().for_each(|e| o.el(&e));
    }
}
pub(super) fn strings<'a>(o: &mut Details, key: &str, v: impl Iterator<Item = &'a [u8]>) {
    array(o, key, |o, n| {
        for s in v {
            if !o.keep(s.len() + 16) {
                break;
            }
            let s = V::str_bytes(s);
            o.raw(STR, &idx(*n), &s.b);
            *n += 1;
        }
    });
}
fn value(o: &mut Details, key: &str, e: &El) {
    if o.keep(e.v.len()) {
        o.raw(e.t, key.as_bytes(), e.v);
    }
}

impl Schema {
    /// What of the schema (raw is its source) e does not satisfy, as the field `details` of o.
    pub(super) fn explain(&self, raw: &[u8], e: &El, key: &str, o: &mut Details) {
        if self.never {
            let at = o.begin_el(DOC, key.as_bytes());
            always(raw, o);
            o.end(at);
            return;
        }
        array(o, key, |o, n| {
            let need = self.rules.iter().find_map(|(_, r)| if let Rule::Required(v) = r { Some(&v[..]) } else { None }).unwrap_or(&[]);
            for (k, r) in &self.rules {
                if if e.t == MISSING { r.joins() && !r.test(e) } else { !r.test(e) || r.lacks(e, need).next().is_some() } {
                    Broken { rule: r, name: k, raw, e, need }.explain(o, n);
                }
            }
            if e.t != MISSING
                && self.types.as_ref().is_some_and(|t| !t.contains(&e.t))
                && let Some(t) = get(raw, b"type").or(get(raw, b"bsonType"))
            {
                item(o, n, |o| {
                    o.str("operatorName", key_str(t.key).unwrap_or(""));
                    let at = o.begin_el(DOC, b"specifiedAs");
                    o.el(&t);
                    o.end(at);
                    o.str("reason", "type did not match");
                    value(o, "consideredValue", e);
                    o.str("consideredType", type_name(e.t));
                });
            }
        });
    }
}
impl Rule {
    /// Is it made of other schemas for the same value?
    fn joins(&self) -> bool {
        matches!(self, Rule::All(_) | Rule::Any(_) | Rule::One(_) | Rule::Not(_))
    }
    /// The properties that have to be there and are not, and whose schema has such a rule that nothing at all does not satisfy.
    /// MongoDB explains these, besides saying that the property is missing.
    fn lacks<'a>(&'a self, e: &'a El, need: &'a [Box<[u8]>]) -> impl Iterator<Item = usize> + 'a {
        let v = if let Rule::Fields(v) = self { &v[..] } else { &[] };
        let fails = |s: &Schema| s.never || s.rules.iter().any(|(_, r)| r.joins() && !r.test(&El::MISSING));
        v.iter().enumerate().filter(move |(_, (k, s))| e.t == DOC && need.contains(k) && !has(e, k) && fails(s)).map(|x| x.0)
    }
}
/// The most that the details of one document may come to, as in MongoDB. Larger ones leave out what grows with the
/// document and the validator, and if that is not enough, only say so.
const MAX_DETAILS: usize = 12 << 20;
/// MongoDB's most for `consideredValues`.
pub(super) const MAX_CONSIDERED: usize = 10;
/// The details of one document, while they are written.
pub(super) struct Details {
    o: Vec<u8>,
    /// How many bytes may still go in.
    left: usize,
    /// Something did not fit: what is made now is thrown away.
    over: bool,
    /// The second try, without `specifiedAs` and the considered values.
    pub(super) bare: bool,
}
impl Details {
    /// Writes details with `f`, unless they become too large.
    pub(super) fn write(bare: bool, f: impl FnOnce(&mut Details)) -> Option<Vec<u8>> {
        let mut o = Details { o: vec![], left: MAX_DETAILS, over: false, bare };
        let at = o.begin();
        f(&mut o);
        o.end(at);
        (!o.over && o.len() <= MAX_DETAILS).then_some(o.o)
    }
    /// May n more bytes go in? Asked before they are copied, so details that are too large are never built.
    pub(super) fn keep(&mut self, n: usize) -> bool {
        self.over |= n > self.left;
        if !self.over {
            self.left -= n;
        }
        !self.over
    }
}
impl std::ops::Deref for Details {
    type Target = Vec<u8>;
    fn deref(&self) -> &Vec<u8> {
        &self.o
    }
}
impl std::ops::DerefMut for Details {
    fn deref_mut(&mut self) -> &mut Vec<u8> {
        &mut self.o
    }
}
/// The keywords of a rule as the schema has them.
fn given(o: &mut Details, raw: &[u8], keys: &[&str]) {
    if o.bare {
        return;
    }
    let at = o.begin_el(DOC, b"specifiedAs");
    for x in keys.iter().filter_map(|k| get(raw, k.as_bytes())) {
        if o.keep(x.v.len()) {
            o.el(&x);
        }
    }
    o.end(at);
}
/// The value that a condition looked at.
pub(super) fn considered(o: &mut Details, e: &El) {
    if !o.bare {
        value(o, "consideredValue", e);
    }
}
pub(super) fn always(raw: &[u8], o: &mut Details) {
    o.str("operatorName", "$jsonSchema");
    if !o.bare && o.keep(raw.len()) {
        let at = o.begin_el(DOC, b"specifiedAs");
        o.doc("$jsonSchema", raw);
        o.end(at);
    }
    o.str("reason", NEVER);
}
/// A rule that a value does not satisfy.
struct Broken<'a> {
    rule: &'a Rule,
    name: &'a str,
    /// The source of the schema that the rule is from.
    raw: &'a [u8],
    e: &'a El<'a>,
    /// The properties that the schema requires.
    need: &'a [Box<[u8]>],
}
impl<'a> Broken<'a> {
    fn src(&self, k: &str) -> &'a [u8] {
        get(self.raw, k.as_bytes()).map_or(EMPTY, |x| x.v)
    }
    fn nth(&self, k: &str, i: usize) -> &'a [u8] {
        iter(self.src(k)).nth(i).map_or(EMPTY, |x| x.v)
    }
    fn explain(&self, o: &mut Details, n: &mut usize) {
        if let Rule::Other(v, _, other) = self.rule {
            return self.names(v, other, o, n);
        }
        item(o, n, |o| {
            o.str("operatorName", self.name);
            match self.rule {
                Rule::Cmp(..) | Rule::Multiple(_) | Rule::Length(..) | Rule::Pattern(_) | Rule::Items(..) | Rule::Unique | Rule::Enum(_) => self.value(o),
                Rule::Each(_) | Rule::List(_) | Rule::Rest(..) => self.items(o),
                Rule::Fields(_) | Rule::Required(_) | Rule::Count(..) | Rule::Needs(_) => self.fields(o),
                Rule::One(v) if v.iter().any(|s| s.test(self.e)) => {
                    o.str("reason", "more than one subschema matched");
                    matching(o, v.iter().enumerate().filter(|(_, s)| s.test(self.e)).map(|x| x.0));
                }
                Rule::All(v) | Rule::Any(v) | Rule::One(v) => self.schemas(v, o),
                Rule::Not(_) => o.str("reason", "child expression matched"),
                Rule::Encrypted(_) => o.str("reason", if encrypted(self.e, None) { "encrypted value has wrong type" } else { "value was not encrypted" }),
                Rule::Other(..) => {}
            }
        });
    }
    fn simple(&self, o: &mut Details, keys: &[&str], reason: &str) {
        given(o, self.raw, keys);
        o.str("reason", reason);
        considered(o, self.e);
    }
    /// Rules that look at the value itself.
    fn value(&self, o: &mut Details) {
        let own = [self.name];
        match self.rule {
            Rule::Cmp(..) => {
                let both: [&str; 2] = if self.name == "maximum" { ["maximum", "exclusiveMaximum"] } else { ["minimum", "exclusiveMinimum"] };
                // (one that is false is not told)
                let open = get(self.raw, both[1].as_bytes()).is_some_and(|x| x.truthy());
                self.simple(o, if open { &both } else { &both[..1] }, "comparison failed");
            }
            Rule::Multiple(_) => self.simple(o, &own, "considered value is not a multiple of the specified value"),
            Rule::Length(..) => self.simple(o, &own, "specified string length was not satisfied"),
            Rule::Pattern(_) => self.simple(o, &own, "regular expression did not match"),
            Rule::Items(..) => {
                self.simple(o, &own, "array did not match specified length");
                o.int("numberOfItems", iter(self.e.v).count() as i64);
            }
            Rule::Unique => {
                self.simple(o, &own, "found a duplicate item");
                twin(self.e).into_iter().for_each(|x| value(o, "duplicatedValue", &x));
            }
            // only a document can equal a whole document
            Rule::Enum(_) if self.e.t == DOC && self.e.key.is_empty() && !iter(self.src("enum")).any(|x| x.t == DOC) => {
                given(o, self.raw, &own);
                o.str("reason", NEVER);
            }
            _ => self.simple(o, &own, "value was not found in enum"),
        }
    }
    /// The first item from `from` on that does not match a schema for all of them.
    fn first_item(&self, from: usize, s: &Schema, key: &str, reason: &str, o: &mut Details) {
        let raw = self.src(key);
        titles(o, raw);
        o.str("reason", reason);
        if let Some((i, x)) = iter(self.e.v).enumerate().skip(from).find(|(_, x)| !s.test(x)) {
            o.int("itemIndex", i as i64);
            s.explain(raw, &x, "details", o);
        }
    }
    fn items(&self, o: &mut Details) {
        match self.rule {
            Rule::Each(s) => self.first_item(0, s, "items", "At least one item did not match the sub-schema", o),
            Rule::Rest(from, Some(s)) => self.first_item(*from, s, "additionalItems", "At least one additional item did not match the sub-schema", o),
            Rule::Rest(from, None) => {
                given(o, self.raw, &["additionalItems"]);
                o.str("reason", "found additional items");
                let more = || iter(self.e.v).skip(*from);
                if o.keep(more().map(|x| x.v.len() + 8).sum()) {
                    o.raw(ARRAY, b"additionalItems", &V::array(more().map(V::of)).b);
                }
            }
            Rule::List(v) => array(o, "details", |o, n| {
                for (i, (x, s)) in iter(self.e.v).zip(v).enumerate().filter(|(_, (x, s))| !s.test(x)) {
                    item(o, n, |o| {
                        o.i64("itemIndex", i as i64);
                        s.explain(self.nth("items", i), &x, "details", o);
                    });
                }
            }),
            _ => {}
        }
    }
    fn fields(&self, o: &mut Details) {
        let missing = |v: &'a [Box<[u8]>]| v.iter().map(|k| &**k).filter(|k| !has(self.e, k));
        match self.rule {
            Rule::Fields(v) => array(o, "propertiesNotSatisfied", |o, n| {
                let lacks: Vec<usize> = self.rule.lacks(self.e, self.need).collect();
                for (i, (k, s)) in v.iter().enumerate() {
                    let Some(x) = misfit(self.e, k, s).or(lacks.contains(&i).then_some(El::MISSING)) else { continue };
                    let raw = self.nth("properties", i);
                    item(o, n, |o| {
                        o.str("propertyName", key_str(k).unwrap_or(""));
                        titles(o, raw);
                        s.explain(raw, &x, "details", o);
                    });
                }
            }),
            Rule::Required(v) => {
                given(o, self.raw, &["required"]);
                strings(o, "missingProperties", missing(v));
            }
            Rule::Count(..) => {
                given(o, self.raw, &[self.name]);
                o.str("reason", "specified number of properties was not satisfied");
                o.int("numberOfProperties", iter(self.e.v).count() as i64);
            }
            Rule::Needs(v) => array(o, "failingDependencies", |o, n| {
                for (i, (k, need)) in v.iter().enumerate().filter(|(_, (k, _))| has(self.e, k)) {
                    let met = match need {
                        Need::Names(v) => missing(v).next().is_none(),
                        Need::Schema(s) => s.test(self.e),
                    };
                    if met {
                        continue;
                    }
                    item(o, n, |o| {
                        o.str("conditionalProperty", key_str(k).unwrap_or(""));
                        match need {
                            Need::Names(v) => strings(o, "missingProperties", missing(v)),
                            Need::Schema(s) => s.explain(self.nth("dependencies", i), self.e, "details", o),
                        }
                    });
                }
            }),
            _ => {}
        }
    }
    fn schemas(&self, v: &[Schema], o: &mut Details) {
        array(o, "schemasNotSatisfied", |o, n| {
            for (i, s) in v.iter().enumerate().filter(|(_, s)| !s.test(self.e)) {
                let raw = self.nth(self.name, i);
                item(o, n, |o| {
                    o.i32("index", i as i32);
                    if !s.never {
                        titles(o, raw);
                    }
                    s.explain(raw, self.e, "details", o);
                });
            }
        });
    }
    /// Fields that no property names: those that match a pattern, and all others.
    fn names(&self, patterns: &[(Regex, Schema)], other: &Option<Option<Schema>>, o: &mut Details, n: &mut usize) {
        if let Some(x) = self.rule.strange(self.e) {
            item(o, n, |o| {
                o.str("operatorName", "additionalProperties");
                match other {
                    Some(Some(s)) => {
                        let raw = self.src("additionalProperties");
                        titles(o, raw);
                        o.str("reason", "at least one additional property did not match the subschema");
                        o.str("failingProperty", key_str(x.key).unwrap_or(""));
                        s.explain(raw, &x, "details", o);
                    }
                    _ => {
                        given(o, self.raw, &["additionalProperties"]);
                        strings(o, "additionalProperties", self.rule.others(self.e).map(|x| x.key));
                    }
                }
            });
        }
        let mut failing = vec![];
        self.rule.patterned(self.e, &mut |i, x| {
            failing.push((i, x));
            false
        });
        failing.retain(|(i, _)| iter(self.src("patternProperties")).nth(*i).is_some());
        if failing.is_empty() {
            return;
        }
        item(o, n, |o| {
            o.str("operatorName", "patternProperties");
            array(o, "details", |o, n| {
                for (i, x) in &failing {
                    let Some(p) = iter(self.src("patternProperties")).nth(*i) else { continue };
                    item(o, n, |o| {
                        o.str("propertyName", key_str(x.key).unwrap_or(""));
                        titles(o, p.v);
                        o.str("regexMatched", key_str(p.key).unwrap_or(""));
                        patterns[*i].1.explain(p.v, x, "details", o);
                    });
                }
            });
        });
    }
}
/// The places of schemas that all match, where only one should.
pub(super) fn matching(o: &mut Details, all: impl Iterator<Item = usize>) {
    array(o, "matchingSchemaIndexes", |o, n| {
        for i in all {
            o.raw(I32, &idx(*n), &(i as i32).to_le_bytes());
            *n += 1;
        }
    });
}

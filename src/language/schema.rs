//! $jsonSchema: its compiled form and matching, and the explanation of why a document fails a collection's validator.
use crate::types::bson::*;
use crate::types::dec::Dec;
use crate::language::query::{self, Cmp};
use crate::regexes::Regex;
use crate::base::work;

mod details;
mod explain;
mod parse;
pub use details::details;
pub use parse::parse;

#[derive(Debug, Clone)]
pub struct Schema {
    /// Allowed types. A whole document has only one, which is then checked here already.
    types: Option<Vec<u8>>,
    /// At the top of a document: the types leave out "object".
    never: bool,
    rules: Vec<(&'static str, Rule)>,
}
#[derive(Debug, Clone)]
enum Rule {
    Cmp(Cmp, V<'static>),
    Multiple(V<'static>),
    Length(bool, i64),
    Pattern(Regex),
    Items(bool, i64),
    Unique,
    Each(Schema),
    List(Vec<Schema>),
    /// Items after the first n.
    Rest(usize, Option<Schema>),
    Fields(Vec<(Box<[u8]>, Schema)>),
    /// Patterns, names that `properties` has, and what the others must match.
    Other(Vec<(Regex, Schema)>, Vec<Box<[u8]>>, Option<Option<Schema>>),
    Required(Vec<Box<[u8]>>),
    Count(bool, i64),
    Needs(Vec<(Box<[u8]>, Need)>),
    All(Vec<Schema>),
    Any(Vec<Schema>),
    One(Vec<Schema>),
    Not(Schema),
    /// The values with fields in one order, encoded.
    Enum(Vec<Vec<u8>>),
    /// Encrypted, and of these types before.
    Encrypted(Option<Vec<u8>>),
}
#[derive(Debug, Clone)]
enum Need {
    Names(Vec<Box<[u8]>>),
    Schema(Schema),
}

const NUM: &[u8] = &[DOUBLE, I32, I64, DEC];
/// A value's encoding with the fields of documents in one order, for comparisons that disregard it.
fn ordered(e: &El) -> Vec<u8> {
    fn sort(e: &El) -> V<'static> {
        if e.t != DOC && e.t != ARRAY {
            return V::new(e.t, e.v);
        }
        let mut v: Vec<El> = iter(e.v).collect();
        if e.t == DOC {
            v.sort_by_key(|x| x.key);
        }
        let mut o = vec![];
        let at = o.begin();
        for x in v {
            let y = sort(&x);
            o.raw(y.t, x.key, &y.b);
        }
        o.end(at);
        V::own(e.t, o)
    }
    let mut k = vec![];
    encode(&sort(e).el(), &mut k);
    k
}
/// Is a a multiple of b, both read as decimals?
fn multiple(a: &El, b: &El) -> bool {
    // digits and a power of ten; a double counts with 15 digits
    fn parts(e: &El) -> Option<(u128, i32)> {
        if e.is_int() {
            return Some((e.as_i64()?.unsigned_abs() as u128, 0));
        }
        // before anything looks at it as a double: that has no room for the largest and smallest decimals
        if e.t == DEC {
            return match Dec::read(e.v) {
                Dec::Num { coef, exp, .. } => Some((coef, exp)),
                _ => None,
            };
        }
        let f = e.as_f64();
        if !f.is_finite() {
            return None;
        }
        let s = format!("{:.14e}", f.abs());
        let (m, x) = s.split_once('e')?;
        Some((m.replace('.', "").parse().ok()?, x.parse::<i32>().ok()? - 14))
    }
    let (Some((mut a, x)), Some((mut b, y))) = (parts(a), parts(b)) else { return false };
    if a == 0 || b == 0 {
        return a == 0 && b != 0;
    }
    for _ in x..y {
        // a multiple of b * 10^n has to end in n zeros
        if a % 10 != 0 {
            b = match b.checked_mul(10) {
                Some(b) => b,
                None => return false,
            };
        } else {
            a /= 10;
        }
    }
    a %= b;
    for _ in y..x {
        if a == 0 {
            break;
        }
        a = a * 10 % b;
    }
    a == 0
}
/// Is it what a client's encryption makes? The server can't look inside, but what is too short for it, or of a kind that holds the value as it is, was
/// not encrypted.
fn encrypted(e: &El, had: Option<&Vec<u8>>) -> bool {
    if e.t != BIN || e.v[4] != 6 {
        return false;
    }
    // a kind, 16 bytes of key id, the type the value had, and then the start, at least a block and the check of AES-256-CBC with HMAC-SHA-512
    let (kind, sound) = (e.v.get(5), e.v.len() >= 23 + 16 + 16 + 32 && (e.v.len() - 23) % 16 == 0);
    match kind {
        Some(1 | 2) => sound && had.is_none_or(|h| h.contains(&e.v[22])),
        // the kinds of queryable encryption that are stored: the key's id and more. 0 and 3 are notes of a client to itself, with the value in them
        Some(4..) => had.is_none() && e.v.len() > 22 + 16,
        _ => false,
    }
}
fn long(e: &El) -> i64 {
    e.str_bytes().iter().filter(|b| **b & 0xC0 != 0x80).count() as i64
}
/// The first item equal to one before it.
fn twin<'a>(e: &El<'a>) -> Option<El<'a>> {
    let mut seen = std::collections::HashSet::new();
    iter(e.v).find(|x| !work::more(1 + x.v.len() / 16) || !seen.insert(ordered(x)))
}

impl Schema {
    /// Tests a value that is there.
    pub fn test(&self, e: &El) -> bool {
        !self.never && self.types.as_ref().is_none_or(|t| t.contains(&e.t)) && self.rules.iter().all(|r| r.1.test(e))
    }
    /// Roughly how many tests this makes.
    pub fn weight(&self) -> usize {
        1 + self
            .rules
            .iter()
            .map(|(_, r)| match r {
                Rule::Fields(v) => v.iter().map(|x| x.1.weight()).sum(),
                Rule::Each(s) | Rule::Not(s) => s.weight() * 2,
                Rule::All(v) | Rule::Any(v) | Rule::One(v) | Rule::List(v) => v.iter().map(Schema::weight).sum(),
                Rule::Rest(_, Some(s)) => s.weight() * 2,
                Rule::Other(v, _, other) => v.iter().map(|x| x.1.weight()).chain(other.iter().flatten().map(Schema::weight)).sum(),
                Rule::Needs(v) => v.iter().map(|x| if let Need::Schema(s) = &x.1 { s.weight() } else { 2 }).sum(),
                _ => 2,
            })
            .sum::<usize>()
    }
}
/// Finds a value below e that f accepts. A dot in a name leads into documents and the items of arrays.
fn reach<'a>(e: &El<'a>, name: &[u8], f: &mut dyn FnMut(&El<'a>) -> bool) -> Option<El<'a>> {
    let mut it = name.splitn(2, |&b| b == b'.');
    let (k, rest) = (it.next().unwrap_or(b""), it.next());
    let mut down = |x: El<'a>| match rest {
        None => f(&x).then_some(x),
        Some(rest) => reach(&x, rest, f),
    };
    if e.t == DOC || e.t == ARRAY && !k.is_empty() && k.iter().all(u8::is_ascii_digit) {
        if let Some(x) = get(e.v, k).and_then(&mut down) {
            return Some(x);
        }
    }
    if e.t == ARRAY { iter(e.v).filter(|x| x.t == DOC).find_map(|x| reach(&x, name, f)) } else { None }
}
fn has(e: &El, name: &[u8]) -> bool {
    if name.contains(&b'.') { reach(e, name, &mut |_| true).is_some() } else { get(e.v, name).is_some() }
}
/// The value of a field that is there and does not fit the schema.
fn misfit<'a>(e: &El<'a>, name: &[u8], s: &Schema) -> Option<El<'a>> {
    if !name.contains(&b'.') {
        return get(e.v, name).filter(|x| !s.test(x));
    }
    let x = reach(e, name, &mut |_| true)?;
    reach(e, name, &mut |x| s.test(x)).is_none().then_some(x)
}
impl Rule {
    /// The type of value a rule is about.
    fn about(&self, t: u8) -> bool {
        match self {
            Rule::Cmp(..) | Rule::Multiple(_) => NUM.contains(&t),
            Rule::Length(..) | Rule::Pattern(_) => t == STR,
            Rule::Items(..) | Rule::Unique | Rule::Each(_) | Rule::List(_) | Rule::Rest(..) => t == ARRAY,
            Rule::Fields(_) | Rule::Other(..) | Rule::Required(_) | Rule::Count(..) | Rule::Needs(_) => t == DOC,
            _ => true,
        }
    }
    fn test(&self, e: &El) -> bool {
        if !self.about(e.t) {
            return true;
        }
        if !work::more(1 + e.v.len() / 1024) {
            return false;
        }
        let within = |max: bool, n: i64, have: i64| if max { have <= n } else { have >= n };
        match self {
            Rule::Cmp(c, v) => query::cmp_ok(*c, e, &v.el()),
            Rule::Multiple(v) => multiple(e, &v.el()),
            Rule::Length(max, n) => within(*max, *n, long(e)),
            Rule::Pattern(r) => e.as_str().is_some_and(|s| r.is_match(s)),
            Rule::Items(max, n) | Rule::Count(max, n) => within(*max, *n, iter(e.v).count() as i64),
            Rule::Unique => twin(e).is_none(),
            Rule::Each(s) => iter(e.v).all(|x| s.test(&x)),
            Rule::List(v) => iter(e.v).zip(v).all(|(x, s)| s.test(&x)),
            Rule::Rest(n, s) => iter(e.v).skip(*n).all(|x| s.as_ref().is_some_and(|s| s.test(&x))),
            Rule::Fields(v) => v.iter().all(|(k, s)| misfit(e, k, s).is_none()),
            Rule::Other(..) => self.strange(e).is_none() && self.patterned(e, &mut |_, _| true),
            Rule::Required(v) => v.iter().all(|k| has(e, k)),
            Rule::Needs(v) => v.iter().all(|(k, n)| {
                !has(e, k)
                    || match n {
                        Need::Names(v) => v.iter().all(|k| has(e, k)),
                        Need::Schema(s) => s.test(e),
                    }
            }),
            Rule::All(v) => v.iter().all(|s| s.test(e)),
            Rule::Any(v) => v.iter().any(|s| s.test(e)),
            Rule::One(v) => v.iter().filter(|s| s.test(e)).take(2).count() == 1,
            Rule::Not(s) => !s.test(e),
            Rule::Enum(v) => v.binary_search(&ordered(e)).is_ok(),
            Rule::Encrypted(had) => encrypted(e, had.as_ref()),
        }
    }
    /// The first field that no name or pattern allows, or that fails the rule for such fields.
    fn strange<'a>(&self, e: &El<'a>) -> Option<El<'a>> {
        let Rule::Other(_, _, Some(s)) = self else { return None };
        self.others(e).find(|x| s.as_ref().is_none_or(|s| !s.test(x)))
    }
    fn others<'a, 'b>(&'b self, e: &El<'a>) -> impl Iterator<Item = El<'a>> + use<'a, 'b> {
        let (v, known) = if let Rule::Other(v, known, _) = self { (&v[..], &known[..]) } else { (&[][..], &[][..]) };
        let free = |x: &El| known.binary_search_by(|k| (**k).cmp(x.key)).is_err() && !v.iter().any(|(r, _)| std::str::from_utf8(x.key).is_ok_and(|k| r.is_match(k)));
        iter(e.v).filter(move |x| free(x))
    }
    /// Checks the fields that match patterns. For each pattern, bad gets its number and the first field that fails; it
    /// says whether to stop.
    fn patterned<'a>(&self, e: &El<'a>, bad: &mut dyn FnMut(usize, El<'a>) -> bool) -> bool {
        let Rule::Other(v, ..) = self else { return true };
        let mut ok = true;
        for (i, (r, s)) in v.iter().enumerate() {
            if let Some(x) = iter(e.v).find(|x| std::str::from_utf8(x.key).is_ok_and(|k| r.is_match(k)) && !s.test(x)) {
                ok = false;
                if bad(i, x) {
                    break;
                }
            }
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn decimal(bits: u128) -> Vec<u8> {
        doc(|o| o.raw(DEC, b"d", &bits.to_le_bytes()))
    }
    /// A coefficient of more than 34 digits counts as zero, so it is a multiple of anything but zero, and nothing is one of it.
    #[test]
    fn multiple_of_reads_a_decimal_as_it_counts() {
        let (large, seven) = (decimal(6176 << 113 | (10u128.pow(34) + 5)), decimal(6176 << 113 | 7));
        fn el(d: &[u8]) -> El<'_> {
            iter(d).next().unwrap()
        }
        assert!(multiple(&el(&large), &el(&seven)));
        assert!(!multiple(&el(&seven), &el(&large)));
        assert!(!multiple(&el(&seven), &el(&decimal(6176 << 113 | 2))));
        assert!(!multiple(&el(&decimal(6175 << 113 | 35)), &el(&seven)));
        assert!(multiple(&el(&decimal(6175 << 113 | 70)), &el(&seven)));
    }
    /// `{keyword: {name: {properties: {a: {}, b: {}, c: {}}}}}`, or without the name, as `additionalItems` has it.
    fn nested(keyword: &str, name: Option<&str>) -> Vec<u8> {
        let inner = |o: &mut Vec<u8>| {
            let at = o.begin_el(DOC, b"properties");
            for key in ["a", "b", "c"] {
                let at = o.begin_el(DOC, key.as_bytes());
                o.end(at);
            }
            o.end(at);
        };
        doc(|o| {
            if keyword == "additionalItems" {
                // it only counts behind a list of items
                let at = o.begin_el(ARRAY, b"items");
                o.end(at);
            }
            let at = o.begin_el(DOC, keyword.as_bytes());
            match name {
                Some(name) => {
                    let at = o.begin_el(DOC, name.as_bytes());
                    inner(o);
                    o.end(at);
                }
                None => inner(o),
            }
            o.end(at);
        })
    }
    #[test]
    fn every_subschema_counts_in_the_weight() {
        let plain = parse(&nested("properties", Some("x")), false).unwrap().weight();
        assert!(plain >= 5);
        for (keyword, name) in [("patternProperties", Some("x")), ("additionalProperties", None), ("dependencies", Some("x")), ("additionalItems", None)] {
            let w = parse(&nested(keyword, name), false).unwrap().weight();
            assert!(w >= plain - 1, "{keyword}: {w} against {plain}");
        }
    }
    /// `{$jsonSchema: {properties: {a: {maxLength: 1, pattern: "^x"}}, additionalProperties: false}}`
    fn short_a() -> Vec<u8> {
        doc(|o| {
            let top = o.begin_el(DOC, b"$jsonSchema");
            let properties = o.begin_el(DOC, b"properties");
            let a = o.begin_el(DOC, b"a");
            o.i32("maxLength", 1);
            o.str("pattern", "^x");
            o.end(a);
            o.end(properties);
            o.bool("additionalProperties", false);
            o.end(top);
        })
    }
    fn holds(d: &[u8], word: &str) -> bool {
        d.windows(word.len()).any(|w| w == word.as_bytes())
    }
    #[test]
    fn details_of_a_large_document_leave_out_its_values() {
        let small = details(&short_a(), &doc(|o| o.str("a", &"b".repeat(4 << 20))));
        assert!(holds(&small, "consideredValue") && !holds(&small, "truncated"));
        // two rules fail on 7 MB, which makes more than the 12 MB that one error may have
        let large = details(&short_a(), &doc(|o| o.str("a", &"b".repeat(7 << 20))));
        assert!(large.len() < 4096, "{} bytes", large.len());
        assert_eq!(get(&large, b"truncated").map(|e| e.truthy()), Some(true));
        assert!(holds(&large, "maxLength") && holds(&large, "regular expression did not match"));
        assert!(!holds(&large, "consideredValue") && !holds(&large, "specifiedAs"));
        // the name of a field that must not be there is not a value: it cannot be left out
        let named = details(&short_a(), &doc(|o| o.str(&"n".repeat(13 << 20), "")));
        assert!(named == doc(|o| o.str("note", "detailed error was too large")), "{} bytes", named.len());
    }
    #[test]
    fn details_show_ten_of_many_values() {
        let filter = doc(|o| {
            let a = o.begin_el(DOC, b"a");
            o.i32("$gt", 100);
            o.end(a);
        });
        for (n, cut) in [(10, false), (11, true)] {
            let d = doc(|o| {
                let a = o.begin_el(ARRAY, b"a");
                (0..n).for_each(|i| o.i32(&i.to_string(), i));
                o.end(a);
            });
            let e = details(&filter, &d);
            assert_eq!(iter(get(&e, b"consideredValues").unwrap().v).count(), 10);
            assert_eq!(get(&e, b"consideredValuesTruncated").is_some(), cut, "{n}");
        }
    }
}

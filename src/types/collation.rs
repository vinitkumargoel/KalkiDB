//! Language-sensitive string order: MongoDB's collations, down to the bytes of ICU 57.1's sort keys.
//!
//! The method is ICU's (its collation iterator, sort key writer and locale fallback, rewritten here), and the tables in
//! collation.bin come from ICU 57.1's data files by way of tools/collation.py. ICU is
//! Copyright (c) 1995-2016 International Business Machines Corporation and others, and the Unicode data in it is
//! Copyright (c) 1991-2016 Unicode, Inc.; the terms of both are in collation-LICENSE.txt.
//!
//! Every character maps to a 32-bit code ("CE32") that holds its weights or says where to find them. The tables are read
//! where they lie in the program: a list of blocks per collation, then two levels of indexes shared by all collations,
//! then packed leaves of 32 characters. A collation holds what it does not change as FALLBACK, which means "as the root has it".
use crate::types::bson::*;
use crate::base::err::*;
use std::cell::Cell;
use std::sync::Mutex;

mod elements;
mod key;
mod normal;
mod options;

static DATA: &[u8] = include_bytes!("collation.bin");

/// Where a part of the file starts; the order is the one in tools/collation.py.
const fn part(i: usize) -> usize {
    word(4 * i) as usize
}
const FIXED: usize = part(0);
const NAMES: usize = part(1);
const REC_INDEX: usize = part(2);
const RECORDS: usize = part(3);
const TOPS: usize = part(4);
const MIDS: usize = part(5);
const DIR: usize = part(6);
const LEAVES: usize = part(7);
const WORDS: usize = part(8);
const CE32S: usize = part(9);
const LOWS: usize = part(10);
const CES: usize = part(11);
const BIG: usize = part(12);
const NODES: usize = part(13);
const DECOMPS: usize = part(14);
const N_BIG: usize = (NODES - BIG) / 4;

const fn word(at: usize) -> u32 {
    u32::from_le_bytes([DATA[at], DATA[at + 1], DATA[at + 2], DATA[at + 3]])
}
const fn half(at: usize) -> u16 {
    u16::from_le_bytes([DATA[at], DATA[at + 1]])
}
/// Number i of those packed w bits wide from byte `at` on.
#[inline]
fn bits(at: usize, w: usize, i: usize) -> u32 {
    let bit = w * i;
    let v: [u8; 8] = DATA[at + bit / 8..][..8].try_into().unwrap();
    (u64::from_le_bytes(v) >> (bit % 8) & ((1 << w) - 1)) as u32
}

const FALLBACK: u32 = 0xC0;
const IMPLICIT: u32 = u32::MAX;
/// The end of the text, and the weights of "nothing special".
const NO_CE: u64 = 0x1_0100_0100;
const COMMON: u64 = 0x0500_0500;
const NUMERIC_PRIMARY: u32 = 0x0F00_0000;
/// Primary weight of U+FFFE, which separates parts that sort on their own.
const MERGE: u32 = 0x0200_0000;

/// First index level: 1024 characters each up to U+2FFFF, then one for all others, then the block at U+E0000.
type Top = [u16; 194];
const fn top(at: usize) -> Top {
    let at = TOPS + 2 * at;
    let mut t = [half(at + 2); 194];
    let mut i = 0;
    while i < half(at) as usize {
        t[half(at + 4 + 4 * i) as usize] = half(at + 6 + 4 * i);
        i += 1;
    }
    t
}
static ROOT: Top = top(half(RECORDS + 4) as usize);
/// Combining classes and decompositions, in tables of the same form.
static NORM: Top = top(word(FIXED + 40) as usize);

fn lookup(t: &Top, c: u32) -> u32 {
    let block = match c >> 10 {
        b if b < 192 => b,
        0x380 => 193,
        _ => 192,
    };
    let leaf = half(MIDS + 2 * (32 * t[block as usize] as usize + (c >> 5 & 31) as usize)) as usize;
    let d = word(DIR + 4 * leaf);
    let (mut at, w, kind) = (LEAVES + (d & 0xF_FFFF) as usize, (d >> 20 & 63) as usize, d >> 29 & 3);
    let mut n = c & 31;
    if kind > 0 {
        let present = word(at);
        if present >> n & 1 == 0 {
            return [0, FALLBACK, IMPLICIT, 0][kind as usize];
        }
        n = (present & ((1 << n) - 1)).count_ones();
        at += 4;
    }
    let base = word(at);
    let x = if d >> 31 == 1 {
        // runs of consecutive numbers: only the jumps between them are stored
        let (jumps, low) = (word(at + 4), word(at + 8));
        let before = (jumps & ((2u64 << n) - 1) as u32).count_ones() as usize;
        (0..before).fold(n, |x, i| x.wrapping_add(low).wrapping_add(bits(at + 12, w, i)))
    } else {
        bits(at + 4, w, n as usize)
    };
    match d >> 26 & 7 {
        k @ 0..=3 => base.wrapping_add(x << [0, 8, 13, 16][k as usize]),
        4 => {
            // a Han character by its place in the root order
            let x = base.wrapping_add(x);
            ((x / 127 / 254 + 0xFB) << 24) | ((x / 127 % 254 + 2) << 16) | ((x % 127 * 2 + 2) << 8) | 0xC1
        }
        _ => {
            let x = base.wrapping_add(x);
            (x & 0xFF_FFFF) << 8 | 0xC7 | (x >> 24) << 4
        }
    }
}
/// Combining classes of the first and the last character of c's decomposition, in a byte each.
#[inline]
fn classes(c: char) -> u32 {
    if (c as u32) < 0xC0 { 0 } else { lookup(&NORM, c as u32) & 0xFFFF }
}

/// One of the lists of codes behind expansions, digits and Hangul letters.
#[inline]
fn listed(i: usize) -> u32 {
    word(WORDS + 4 * half(CE32S + 2 * i) as usize)
}
/// The weights in a code that holds them itself: 32 bits primary, 16 secondary, 16 case and tertiary.
#[inline]
fn simple(v: u32) -> u64 {
    match v & 0xFF {
        t @ 0..=0xBF => ((v & 0xFFFF_0000) as u64) << 32 | ((v & 0xFF00) as u64) << 16 | (t as u64) << 8,
        0xC1 => ((v & !0xFF) as u64) << 32 | COMMON,
        _ => (v & !0xFF) as u64,
    }
}
#[inline]
fn is_special(v: u32) -> bool {
    v & 0xC0 == 0xC0
}
/// Primary weight of characters without one of their own, in code point order.
fn unassigned(c: u32) -> u64 {
    let c = c + 1;
    let p = 0xFE00_0000 | (4 + c / 18 / 254 % 251) << 16 | (2 + c / 18 % 254) << 8 | (2 + c % 18 * 14);
    (p as u64) << 32 | COMMON
}

/// A place in the tree of what may follow (or precede) a character.
#[derive(Clone, Copy, Default)]
struct Place {
    /// Zero after a mismatch or at a leaf: nothing matches from there.
    node: u32,
    value: Option<u32>,
    more: bool,
}
impl Place {
    fn at(node: u32) -> Place {
        let head = half(NODES + 2 * node as usize);
        Place { node, value: (head & 1 != 0).then(|| word(NODES + 2 * node as usize + 2)), more: head >> 2 != 0 }
    }
    fn step(self, c: char) -> Place {
        if self.node == 0 {
            return Place::default();
        }
        let mut key = c as u32;
        if key > 0xFFFF {
            // the few that occur are numbered in place of the surrogates
            let (mut lo, mut hi) = (0, N_BIG);
            while lo < hi {
                let m = (lo + hi) / 2;
                if word(BIG + 4 * m) < key { lo = m + 1 } else { hi = m }
            }
            if lo == N_BIG || word(BIG + 4 * lo) != key {
                return Place::default();
            }
            key = 0xD800 + lo as u32;
        }
        let at = NODES + 2 * self.node as usize;
        let head = half(at);
        let (at, n) = (at + 2 + 4 * (head & 1) as usize, (head >> 2) as usize);
        let (mut lo, mut hi) = (0, n);
        while lo < hi {
            let m = (lo + hi) / 2;
            if (half(at + 2 * m) as u32) < key { lo = m + 1 } else { hi = m }
        }
        if lo == n || half(at + 2 * lo) as u32 != key {
            Place::default()
        } else if head & 2 != 0 {
            Place { node: 0, value: Some(word(at + 2 * n + 4 * lo)), more: false }
        } else {
            Place::at(half(at + 2 * n + 2 * lo) as u32)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum CaseFirst {
    Off,
    Lower,
    Upper,
}

pub struct Collation {
    locale: String,
    strength: u8,
    case_level: bool,
    case_first: CaseFirst,
    numeric: bool,
    shifted: bool,
    /// maxVariable is "space", not "punct".
    space: bool,
    normalization: bool,
    backwards: bool,
    /// What the locale changes; None when that is nothing but settings.
    top: Option<Box<Top>>,
    /// Where the codes of the Hangul letters are listed.
    jamo: usize,
    /// Codes of the ASCII characters, looked up already.
    ascii: Box<[u32; 128]>,
    /// ASCII characters that may belong to what comes before them.
    inner: u128,
    /// ASCII characters that add nothing to a key but one or two bytes of primary weight.
    quick: u128,
    /// Primary and tertiary weights settle the order of texts that have no others.
    flat: bool,
    /// Primary weights up to here are ignored, or moved behind the other levels.
    variable: u32,
    reorder: Option<Box<Reorder>>,
}
/// Moves whole scripts: a new lead byte for each primary weight's, or 0 when that depends on the next bytes too.
struct Reorder {
    lead: [u8; 256],
    /// (limit, how far to move the lead byte) for the weights below the limit.
    split: Vec<(u32, u32)>,
}
impl Reorder {
    fn new(ranges: &[u32]) -> Reorder {
        let mut lead: [u8; 256] = std::array::from_fn(|b| b as u8);
        let mut b = 0;
        for r in ranges {
            let limit = (r >> 24) as usize;
            for x in lead.iter_mut().take(limit).skip(b) {
                *x = x.wrapping_add(*r as u8);
            }
            b = b.max(limit);
            if r & 0xFF_0000 != 0 {
                lead[limit] = 0;
                b = limit + 1;
            }
        }
        Reorder { lead, split: ranges.iter().map(|r| (r & 0xFFFF_0000, r << 24)).collect() }
    }
    fn apply(&self, p: u32) -> u32 {
        match self.lead[(p >> 24) as usize] {
            0 if p > 1 => p.wrapping_add(self.split.iter().find(|r| p < r.0).map_or(0, |r| r.1)),
            b => (b as u32) << 24 | p & 0xFF_FFFF,
        }
    }
}

/// A collation in force; None compares strings by their bytes.
pub type Rule = Option<&'static Collation>;
thread_local! {
    /// Comparing values is `Ord`, and that takes no further argument. `set` begins a command and `under` is the only other one that changes it.
    static NOW: Cell<Rule> = const { Cell::new(None) };
}
/// The collation comparisons on this thread follow. A command sets it when it starts.
#[inline]
pub fn current() -> Rule {
    NOW.get()
}
pub fn set(r: Rule) {
    NOW.set(r);
}
/// Runs f with comparisons following r, whatever collation the command has: indexes and _ids have their own.
#[inline]
pub fn under<T>(r: Rule, f: impl FnOnce() -> T) -> T {
    struct Back(Rule);
    impl Drop for Back {
        fn drop(&mut self) {
            NOW.set(self.0);
        }
    }
    let _back = Back(NOW.replace(r));
    f()
}
/// Do two collations order all strings the same way?
#[inline]
pub fn same(a: Rule, b: Rule) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => std::ptr::eq(a, b),
        _ => false,
    }
}
/// Every collation in use, each one once and for as long as the process runs, so that comparing two of them compares addresses.
static ALL: Mutex<Vec<&'static Collation>> = Mutex::new(vec![]);
/// See embed::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    crate::base::fork::renew(&ALL, vec![]);
}
/// The collation a BSON document describes. Each one is kept for good, as there are only so many, so that comparing two is
/// comparing addresses.
pub fn read(doc: &[u8]) -> Res<Rule> {
    let Some(c) = Collation::parse(doc)? else { return Ok(None) };
    let mut all = ALL.lock().unwrap();
    if let Some(x) = all.iter().find(|x| ***x == c) {
        return Ok(Some(x));
    }
    let c: &'static Collation = Box::leak(Box::new(c));
    all.push(c);
    Ok(Some(c))
}
/// The collation in the options of a collection or index, which have none when it is the simple one.
pub fn in_options(doc: &[u8]) -> Res<Rule> {
    if is_empty(doc) { Ok(None) } else { of_collection(doc) }
}
/// A collation as a command names it, also the simple one.
pub fn spelled(r: Rule) -> Vec<u8> {
    r.map_or_else(|| crate::types::bson::doc(|o| o.str("locale", "simple")), |r| r.to_doc())
}

/// What a new collection's collation is: what is not given is as in English, not as the language has it.
pub fn of_collection(doc: &[u8]) -> Res<Rule> {
    if opt_str(doc, "locale").is_none_or(|l| l == "simple") {
        return read(doc);
    }
    let mut o = Vec::with_capacity(200);
    let d = o.begin();
    let given = |k: &str| get(doc, k.as_bytes()).filter(|e| !e.is_nullish());
    let known = ["locale", "caseLevel", "caseFirst", "strength", "numericOrdering", "alternate", "maxVariable", "normalization"];
    for k in known {
        match (given(k), k) {
            (Some(e), _) => o.el(&e),
            (None, "caseFirst") => o.str(k, "off"),
            (None, "strength") => o.i32(k, 3),
            (None, "alternate") => o.str(k, "non-ignorable"),
            (None, "maxVariable") => o.str(k, "punct"),
            _ => o.bool(k, false),
        }
    }
    iter(doc).filter(|e| !known.iter().any(|k| k.as_bytes() == e.key)).for_each(|e| o.el(&e));
    o.end(d);
    read(&o)
}

#[cfg(test)]
mod tests {
    use super::options::locale_line;
    use super::*;

    fn parse(locale: &str, f: impl Fn(&mut Vec<u8>)) -> Res<Option<Collation>> {
        let mut o = vec![];
        let d = o.begin();
        o.str("locale", locale);
        f(&mut o);
        o.end(d);
        Collation::parse(&o)
    }
    fn key(c: &Collation, s: &str) -> Vec<u8> {
        let mut k = vec![];
        c.key(s, &mut k);
        k
    }
    /// Checks an order recorded from MongoDB 9.0.9: groups of equal strings, by the keys and by comparing.
    fn order(locale: &str, f: impl Fn(&mut Vec<u8>), want: &[&[&str]]) {
        let c = parse(locale, f).unwrap().unwrap();
        let all: Vec<(usize, &str)> = want.iter().enumerate().flat_map(|(i, g)| g.iter().map(move |s| (i, *s))).collect();
        for (i, a) in &all {
            for (j, b) in &all {
                assert_eq!(key(&c, a).cmp(&key(&c, b)), i.cmp(j), "keys of {a:?} and {b:?} in {c:?}");
                assert_eq!(c.cmp(a, b), i.cmp(j), "{a:?} and {b:?} in {c:?}");
            }
        }
    }

    #[test]
    fn options() {
        let level = |n| move |o: &mut Vec<u8>| o.i32("strength", n);
        order("en", |_| (), &[&[""], &["_x"], &["😀"], &["10"], &["9"], &["a"], &["A"], &["á"], &["a b"], &["ab"], &["resume"], &["Resume"], &["résumé"], &["Ⅷ"], &["東京"]]);
        order("en", level(1), &[&["cafe"], &["côte"], &["resume", "Résumé"]]);
        order("en", level(5), &[&["e"], &["é", "e\u{301}"], &["가", "\u{1100}\u{1161}"]]);
        order("en", |o| (o.i32("strength", 1), o.bool("caseLevel", true)).0, &[&["resume"], &["Résumé", "Resume"]]);
        order("en", |o| o.str("caseFirst", "upper"), &[&["AB"], &["Ab"], &["aB"], &["ab"]]);
        order("en", |o| o.bool("numericOrdering", true), &[&["v"], &["v٣"], &["v9"], &["v10"], &["v010b"], &["v99999"], &["v1234567890123"]]);
        order("en", |o| (o.str("alternate", "shifted"), o.i32("strength", 4)).0, &[&["co op"], &["co-op"], &["co-op!"], &["coop"], &["CO-OP"]]);
        order("en", |o| (o.str("alternate", "shifted"), o.str("maxVariable", "space")).0, &[&["co-op"], &["coop", "co op"]]);
        // marks out of order are put right only on request
        order("en", |_| (), &[&["q\u{307}\u{323}"], &["q\u{323}"], &["q\u{323}\u{307}"]]);
        order("en", |o| o.bool("normalization", true), &[&["q\u{323}"], &["q\u{307}\u{323}", "q\u{323}\u{307}"]]);
    }

    #[test]
    fn locales() {
        for (locale, want) in [
            ("fr", "cote coté côte côté"),
            ("fr_CA", "cote côte coté côté"),
            ("da", "Abe abe Zoo Ærø Øst Aarhus"),
            ("sv", "aa zebra ångström ärlig öl"),
            ("de", "Mufti Muller Müller Mutter"),
            ("de@collation=phonebook", "Müller Mufti Muller Mutter"),
            ("cs", "c cihla česko hrad ch chata"),
            ("es@collation=traditional", "cuna chico lobo luz llama nu ñu"),
            ("th", "ก-ก กา เกม แกะ ขา"),
            ("ru", "елка ёлка жук я abc"),
            ("zh", "阿 北京 重庆 上海 中文 abc"),
            ("zh_Hant", "一 上海 中文 北京 龍"),
            ("ja", "カー カア ｶﾀ データ ハハ=はは ばば パパ 亜 漢字"),
            ("ko", "가 家 각 나 한국 韓國"),
            ("vi", "da dạ đa tuan tuân tuấn"),
        ] {
            let groups: Vec<Vec<&str>> = want.split(' ').map(|g| g.split('=').collect()).collect();
            order(locale, |_| (), &groups.iter().map(|g| &g[..]).collect::<Vec<_>>());
        }
    }

    #[test]
    fn keys_are_icus() {
        let c = parse("da", |o| (o.i32("strength", 5), o.str("alternate", "shifted")).0).unwrap().unwrap();
        let hex = |s: &str| key(&c, s).iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex("Hello, Wörld 42"), "37313f3f45555c6f034b3f2f1a1601404609011c88208a0120060420041d0179969d9da05d5188a0d4c12e1c9d95516563");
        assert_eq!(hex("日本語"), "fbbdd6fbc81efcd57201070187011e01fc69ca21abe689");
        assert_eq!(hex("\0a"), "2901050185011c013192");
    }

    /// Every collation there is reads its tables without a slip, and comparing agrees with the keys.
    #[test]
    fn all_locales() {
        let root = locale_line("root").unwrap();
        let mut n = 0;
        for l in std::str::from_utf8(&DATA[NAMES..REC_INDEX]).unwrap().lines().filter(|l| !l.starts_with("root ")) {
            let mut w = l.split(' ');
            let (name, default) = (w.next().unwrap(), w.next().unwrap());
            for (ty, _) in w.chain(root.split(' ').skip(1)).filter_map(|t| t.split_once('=')).filter(|t| t.1 != "255") {
                let locale = if ty == default { name.into() } else { format!("{name}@collation={ty}") };
                if locale == "zh@collation=stroke" {
                    assert!(parse(&locale, |_| ()).is_err()); // its name is zh_Hant
                    continue;
                }
                let c = parse(&locale, |_| ()).unwrap().unwrap();
                let texts = ["ch", "cH", "c\u{327}h", "ll", "aa", "dž", "가힣", "ㄱ", "ー", "ナー", "\u{f71}\u{301}\u{f72}", "ក្ក", "l·l", "👩\u{200d}👧", "中", "\u{fdd0}A", "\u{10ffff}", "a\0b", "ffi", "عربي"];
                for a in texts {
                    assert!(!key(&c, a).contains(&0));
                    for b in texts {
                        assert_eq!(c.cmp(a, b), key(&c, a).cmp(&key(&c, b)), "{a:?} and {b:?} in {locale}");
                    }
                }
                n += 1;
            }
        }
        assert!(n > 400);
    }

    #[test]
    fn documents() {
        let c = parse("th", |o| o.f64("strength", 2.9)).unwrap().unwrap();
        let mut o = vec![];
        let d = o.begin();
        o.str("locale", "th");
        o.bool("caseLevel", false);
        o.str("caseFirst", "off");
        o.i32("strength", 2);
        o.bool("numericOrdering", false);
        o.str("alternate", "shifted");
        o.str("maxVariable", "punct");
        o.bool("normalization", true);
        o.bool("backwards", false);
        o.str("version", "57.1");
        o.end(d);
        assert_eq!(c.to_doc(), o);
        assert!(Collation::parse(&o).unwrap().unwrap() == c);
        assert!(parse("simple", |o| o.i32("strength", 1)).unwrap().is_none());

        let fails = |locale: &str, f: &dyn Fn(&mut Vec<u8>)| parse(locale, f).err().map(|e| (e.code, e.msg)).unwrap();
        let none = &|_: &mut Vec<u8>| ();
        assert_eq!(Collation::parse(EMPTY).unwrap_err().code, 40414);
        assert_eq!(fails("en", &|o| o.i32("foo", 1)), (40415, "BSON field 'collation.foo' is an unknown field.".into()));
        assert_eq!(fails("en", &|o| o.i32("strength", 6)), (2, "BSON field 'strength' value must be <= 5, actual value '6'".into()));
        assert_eq!(fails("en", &|o| o.i32("caseLevel", 1)), (14, "BSON field 'collation.caseLevel' is the wrong type 'int', expected type 'bool'".into()));
        assert_eq!(fails("en", &|o| o.str("caseFirst", "x")), (2, "Enumeration value 'x' for field 'collation.caseFirst' is not a valid value.".into()));
        assert_eq!(fails("xx", none), (2, "Field 'locale' is invalid in: { locale: \"xx\" }".into()));
        assert_eq!(fails("eng-us", none), (2, "Field 'locale' is invalid in: { locale: \"eng-us\" }. Did you mean 'en_US'?".into()));
        assert_eq!(fails("da", &|o| o.i32("strength", 1)).1, "'caseFirst' is invalid unless 'caseLevel' is on or 'strength' is greater than 2 in: { locale: \"da\", strength: 1 }");
        assert_eq!(fails("fr_CA", &|o| o.i32("strength", 1)).1, "'backwards' is invalid with 'strength' of 1 in: { locale: \"fr_CA\", strength: 1 }");
        assert_eq!(fails("en", &|o| o.str("version", "58")).0, 161);
    }
}

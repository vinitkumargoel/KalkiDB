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
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::sync::Mutex;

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
use CaseFirst::*;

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

// ---- reading and writing the collation document ----

/// Three-letter language codes that ICU knows by two letters, for the suggestion in the message.
const LONG_CODES: &str = "afraf amham araar asmas azeaz belbe benbn bodbo bosbs bulbg catca cescs cymcy danda deude dzodz ellel engen epoeo estet eweee faofo fasfa finfi \
    frafr glega glggl gujgu hauha hebhe hinhi hrvhr hunhu hyehy iboig indid islis itait jpnja kalkl kankn katka kazkk khmkm kirky korko laolo lavlv linln litlt ltzlb malml \
    marmr mkdmk mltmt monmn msams myamy nepne nldnl nnonn nobnb orior ormom panpa polpl porpt pusps ronro rusru sinsi slksk slvsl smese spaes sqisq srpsr swasw swesv tamta \
    telte thath tonto turtr uigug ukruk urdur vievi yidyi yoryo zhozh zulzu";

/// The line of a locale: its default type, then type=record pairs; the root's hold for all.
fn locale_line(name: &str) -> Option<&'static str> {
    std::str::from_utf8(&DATA[NAMES..REC_INDEX]).unwrap().lines().find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
}
fn typed(line: &str, ty: &str) -> Option<usize> {
    line.split(' ').find_map(|x| x.strip_prefix(ty)?.strip_prefix('=')?.parse().ok())
}
enum Found {
    /// The locale's name as ICU writes it, empty for the root, and the number of its record.
    Record(String, usize),
    /// ICU finds no such locale's name well formed.
    Malformed,
    Failed(&'static str),
}
/// Finds the collation ICU would open for a locale: the nearest one it has data for.
fn find_locale(name: &str) -> Found {
    let (base, words) = match name.split_once('@') {
        Some((b, w)) if w.contains('=') => (b, w),
        _ => (name, ""),
    };
    let mut segs: Vec<&str> = base.split(['_', '-']).collect();
    if segs[0].split(['.', '@']).next().unwrap().len() > 11 {
        return Found::Malformed;
    }
    if name.len() >= 157 {
        return Found::Failed("U_ILLEGAL_ARGUMENT_ERROR");
    }
    let mut ty = String::new();
    for w in words.split(';').filter(|w| !w.is_empty()) {
        let (k, v) = w.split_once('=').unwrap_or((w, ""));
        if v.trim().is_empty() {
            return Found::Malformed;
        }
        if k.trim().eq_ignore_ascii_case("collation") {
            ty = v.trim().to_ascii_lowercase();
        }
    }
    if ty.len() > 14 {
        return Found::Failed("U_ILLEGAL_ARGUMENT_ERROR");
    }
    // what follows a dot or a lone @ names an encoding
    if let Some(i) = segs.iter().position(|s| s.contains(['.', '@'])) {
        segs.truncate(i);
    }
    let mut parts: Vec<String> = segs
        .iter()
        .enumerate()
        .map(|(i, s)| match (i, s.len()) {
            (0, _) => {
                let l = s.to_ascii_lowercase();
                LONG_CODES.split_whitespace().find_map(|x| x.strip_prefix(&l[..]).filter(|x| x.len() == 2)).map_or(l, |x| x.into())
            }
            (1, 4) if s.is_ascii() => s[..1].to_ascii_uppercase() + &s[1..].to_ascii_lowercase(),
            _ => s.to_ascii_uppercase(),
        })
        .collect();
    let line = loop {
        if parts.is_empty() {
            return Found::Record(String::new(), 0);
        }
        match locale_line(&parts.join("_")).filter(|_| parts[0] != "root") {
            Some(l) => break l,
            None => drop(parts.pop()),
        }
    };
    let root = locale_line("root").unwrap();
    let default = line.split(' ').next().unwrap();
    let record = |t: &str| typed(line, t).or_else(|| typed(root, t));
    let mut found = parts.join("_");
    let ty = [&ty[..], if ty.starts_with("search") { "search" } else { "" }, default].into_iter().find(|t| !t.is_empty() && record(t).is_some()).unwrap();
    if found == "zh" && ty == "stroke" {
        found = "zh_Hant".into(); // whose own order it is
    } else if ty != default {
        found = format!("{found}@collation={ty}");
    }
    match record(ty).unwrap() {
        // rules that only other collations are made of
        255 => Found::Failed("U_MISSING_RESOURCE_ERROR"),
        r => Found::Record(found, r),
    }
}

/// The document as MongoDB prints it in messages.
fn shown(doc: &[u8]) -> String {
    let fields: Vec<String> = iter(doc)
        .map(|e| {
            let v = match e.as_str() {
                Some(s) if s.len() >= 160 => format!("\"{}...\"", &s[..(0..=150).rev().find(|&i| s.is_char_boundary(i)).unwrap()]),
                Some(s) => format!("\"{s}\""),
                None => crate::types::show::json(&e),
            };
            format!("{}: {v}", String::from_utf8_lossy(e.key))
        })
        .collect();
    format!("{{ {} }}", fields.join(", "))
}
fn wrong_type<T>(e: &El, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field 'collation.{}' is the wrong type '{}', expected {want}", String::from_utf8_lossy(e.key), type_name(e.t)))
}
fn not_valid<T>(v: &str, field: &str) -> Res<T> {
    bad(format!("Enumeration value '{v}' for field 'collation.{field}' is not a valid value."))
}

/// A collation in force; None compares strings by their bytes.
pub type Rule = Option<&'static Collation>;
thread_local! {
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

impl Collation {
    /// Reads a collation document. None is the "simple" collation: plain byte order.
    pub fn parse(doc: &[u8]) -> Res<Option<Collation>> {
        let (mut locale, mut version, mut strength, mut case_first) = (None, None, None, None);
        let (mut case_level, mut numeric, mut shifted, mut space, mut normalization, mut backwards) = (None, None, None, None, None, None);
        let mut seen: Vec<&[u8]> = vec![];
        for e in iter(doc) {
            let known: [&[u8]; 10] = [b"locale", b"caseLevel", b"caseFirst", b"strength", b"numericOrdering", b"alternate", b"maxVariable", b"normalization", b"backwards", b"version"];
            let key = String::from_utf8_lossy(e.key);
            if !known.contains(&e.key) {
                return err(IDL_UNKNOWN_FIELD, format!("BSON field 'collation.{key}' is an unknown field."));
            }
            if seen.contains(&e.key) {
                return err(IDL_DUPLICATE_FIELD, format!("BSON field 'collation.{key}' is a duplicate field"));
            }
            seen.push(e.key);
            if e.key == b"backwards" {
                if e.t != BOOL {
                    return err(TYPE, format!("Field 'backwards' should be a boolean value, but found: {}", type_name(e.t)));
                }
                backwards = Some(e.v[0] != 0);
                continue;
            }
            if e.is_nullish() {
                continue;
            }
            match e.key {
                b"caseLevel" | b"numericOrdering" | b"normalization" => {
                    if e.t != BOOL {
                        return wrong_type(&e, "type 'bool'");
                    }
                    let to = if e.key == b"caseLevel" { &mut case_level } else { if e.key == b"normalization" { &mut normalization } else { &mut numeric } };
                    *to = Some(e.v[0] != 0);
                }
                b"strength" => {
                    if !e.is_num() {
                        return wrong_type(&e, "types '[int, double, decimal, long]'");
                    }
                    // whole and within an int, as MongoDB reads it: decimals round, doubles are cut
                    let n = match e.t {
                        DEC if !e.as_f64().is_nan() => e.as_dec().round(0, crate::types::dec::Round::Even).to_i64().map_or(e.as_f64() as i32, |x| x.0.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
                        I64 => e.as_i64().unwrap().clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                        _ => e.as_f64() as i32,
                    };
                    match n {
                        1..=5 => strength = Some(n as u8),
                        0 => return not_valid("0", "strength"),
                        6.. => return bad(format!("BSON field 'strength' value must be <= 5, actual value '{n}'")),
                        _ => return bad(format!("BSON field 'strength' value must be >= 0, actual value '{n}'")),
                    }
                }
                _ => {
                    let Some(s) = e.as_str().filter(|_| e.t == STR) else {
                        return wrong_type(&e, "type 'string'");
                    };
                    match (e.key, s) {
                        (b"locale", _) => locale = Some(s),
                        (b"version", _) => version = Some(s),
                        (b"caseFirst", "off") => case_first = Some(Off),
                        (b"caseFirst", "lower") => case_first = Some(Lower),
                        (b"caseFirst", "upper") => case_first = Some(Upper),
                        (b"alternate", "shifted" | "non-ignorable") => shifted = Some(s == "shifted"),
                        (b"maxVariable", "space" | "punct") => space = Some(s == "space"),
                        _ => return not_valid(s, &key),
                    }
                }
            }
        }
        let Some(locale) = locale else {
            return err(IDL_FAILED_TO_PARSE, "BSON field 'collation.locale' is missing but a required field");
        };
        if locale == "simple" {
            return Ok(None);
        }
        if locale.is_empty() {
            return bad(format!("Field 'locale' cannot be the empty string in: {}", shown(doc)));
        }
        if locale.contains('\0') {
            return bad(format!("Field 'locale' cannot contain null byte. Collation spec: {}", shown(doc)));
        }
        let record = match find_locale(locale) {
            Found::Record(name, r) if name == locale => r,
            Found::Record(name, _) => {
                let hint = if name.is_empty() { String::new() } else { format!(". Did you mean '{name}'?") };
                return bad(format!("Field 'locale' is invalid in: {}{hint}", shown(doc)));
            }
            Found::Malformed => return bad(format!("Field 'locale' is not valid in: {}", shown(doc))),
            Found::Failed(why) => return err(OPERATION_FAILED, format!("Failed to create collator: {why}. Collation spec: {}", shown(doc))),
        };
        if let Some(v) = version.filter(|v| *v != VERSION) {
            return err(INCOMPATIBLE_COLLATION_VERSION, format!("Requested collation version {v} but the only available collator version was {VERSION}. Requested collation spec: {}", shown(doc)));
        }
        // what is not given is as the locale has it
        let at = RECORDS + half(REC_INDEX + 2 * record) as usize;
        let options = half(at);
        let on = |bit: u16| options & bit != 0;
        let space = space.unwrap_or(options >> 4 & 7 == 0);
        let own = half(at + 4);
        let ranges: Vec<u32> = (0..half(at + 6) as usize).map(|i| word(at + 24 + 4 * i)).collect();
        let mut c = Collation {
            locale: locale.into(),
            strength: strength.unwrap_or((options >> 12) as u8 + 1),
            case_level: case_level.unwrap_or(on(0x400)),
            case_first: case_first.unwrap_or(if on(0x100) { Upper } else { if on(0x200) { Lower } else { Off } }),
            numeric: numeric.unwrap_or(on(2)),
            shifted: shifted.unwrap_or(on(4)),
            space,
            normalization: normalization.unwrap_or(on(1)),
            backwards: backwards.unwrap_or(on(0x800)),
            top: (own != 0xFFFF && record != 0).then(|| Box::new(top(own as usize))),
            jamo: half(if half(at + 2) == 0xFFFF { RECORDS + 2 } else { at + 2 }) as usize,
            ascii: Box::new([0; 128]),
            inner: u128::from_le_bytes(DATA[at + 8..at + 24].try_into().unwrap()),
            quick: 0,
            flat: false,
            variable: 0,
            reorder: (!ranges.is_empty()).then(|| Box::new(Reorder::new(&ranges))),
        };
        if c.backwards && c.strength == 1 {
            return bad(format!("'backwards' is invalid with 'strength' of 1 in: {}", shown(doc)));
        }
        if c.case_first != Off && !c.case_level && c.strength < 3 {
            return bad(format!("'caseFirst' is invalid unless 'caseLevel' is on or 'strength' is greater than 2 in: {}", shown(doc)));
        }
        if c.shifted {
            c.variable = word(FIXED + if space { 32 } else { 36 });
        }
        for b in 0..128u8 {
            let mut v = c.code(b as u32);
            if v & 0xCF == 0xCA {
                if c.numeric {
                    c.inner |= 1 << b;
                } else {
                    v = listed(v as usize >> 13);
                }
            }
            c.ascii[b as usize] = v;
        }
        c.quick = (0..128).filter(|&b| matches!(c.ascii[b], v if v & 0xFFFF == 0x0505 && v & 0xFFFF_0000 > c.variable && !compressible(v))).fold(0, |q, b| q | 1 << b);
        c.flat = c.strength < 5 && !c.case_level && !c.shifted;
        Ok(Some(c))
    }

    /// The document with every option filled in, as listIndexes shows it.
    pub fn to_doc(&self) -> Vec<u8> {
        let mut o = Vec::with_capacity(200);
        let d = o.begin();
        o.str("locale", &self.locale);
        o.bool("caseLevel", self.case_level);
        o.str("caseFirst", ["off", "lower", "upper"][self.case_first as usize]);
        o.i32("strength", self.strength as i32);
        o.bool("numericOrdering", self.numeric);
        o.str("alternate", if self.shifted { "shifted" } else { "non-ignorable" });
        o.str("maxVariable", if self.space { "space" } else { "punct" });
        o.bool("normalization", self.normalization);
        o.bool("backwards", self.backwards);
        o.str("version", VERSION);
        o.end(d);
        o
    }

    /// The code of a character, the root's when the locale leaves it alone.
    #[inline]
    fn code(&self, c: u32) -> u32 {
        match self.top.as_ref().map_or(FALLBACK, |t| lookup(t, c)) {
            FALLBACK => lookup(&ROOT, c),
            v => v,
        }
    }
    #[inline]
    fn code_of(&self, c: char) -> u32 {
        if (c as u32) < 128 { self.ascii[c as usize] } else { self.code(c as u32) }
    }
    #[inline]
    fn reordered(&self, p: u32) -> u32 {
        self.reorder.as_ref().map_or(p, |r| r.apply(p))
    }
}
const VERSION: &str = "57.1";

impl PartialEq for Collation {
    /// The locale settles the tables, so the options say all.
    fn eq(&self, o: &Collation) -> bool {
        let options = |c: &Collation| (c.strength, c.case_level, c.case_first, c.numeric, c.shifted, c.space, c.normalization, c.backwards);
        self.locale == o.locale && options(self) == options(o)
    }
}
impl std::fmt::Debug for Collation {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&shown(&self.to_doc()))
    }
}

// ---- from text to weights ----

/// Combining marks passed over while matching a contraction whose parts do not stand together.
#[derive(Default)]
struct Skipped {
    /// Passed over in matches already made; they are read again from here.
    old: Vec<char>,
    /// Passed over in the match under way.
    new: Vec<char>,
    /// Reading position in `old`; past its end it counts the characters read from the text.
    pos: usize,
    /// Length of `new` at the last match.
    matched: usize,
    place: Place,
}

/// Walks over a text's collation elements.
struct Elements<'a> {
    c: &'a Collation,
    s: &'a str,
    at: usize,
    /// The next elements, when one character gave several.
    first: [u64; 6],
    more: Vec<u64>,
    n: usize,
    i: usize,
    skipped: Skipped,
}

impl<'a> Elements<'a> {
    fn new(c: &'a Collation, s: &'a str, at: usize) -> Elements<'a> {
        Elements { c, s, at, first: [0; 6], more: vec![], n: 0, i: 0, skipped: Skipped::default() }
    }
    #[inline]
    fn push(&mut self, ce: u64) {
        match self.first.get_mut(self.n) {
            Some(x) => *x = ce,
            None => self.more.push(ce),
        }
        self.n += 1;
    }
    /// The next element, NO_CE at the end.
    #[inline]
    fn next(&mut self) -> u64 {
        if self.i < self.n {
            return self.queued();
        }
        let code = match self.s.as_bytes().get(self.at) {
            None => return NO_CE,
            Some(&b) if b < 128 => {
                self.at += 1;
                let v = self.c.ascii[b as usize];
                if !is_special(v) {
                    return simple(v);
                }
                (b as char, v)
            }
            Some(_) => {
                let c = self.forward().unwrap();
                (c, self.c.code(c as u32))
            }
        };
        if !is_special(code.1) {
            return simple(code.1);
        }
        (self.n, self.i) = (0, 0);
        self.more.clear();
        self.append(Some(code.0), code.1);
        self.queued()
    }
    fn queued(&mut self) -> u64 {
        self.i += 1;
        self.first.get(self.i - 1).copied().unwrap_or_else(|| self.more[self.i - 1 - self.first.len()])
    }
    /// The next primary weight that counts, 1 at the end.
    #[inline]
    fn primary(&mut self) -> u32 {
        loop {
            let p = (self.next() >> 32) as u32;
            if p != 0 && (p > self.c.variable || p <= MERGE) {
                return self.c.reordered(p);
            }
        }
    }

    fn forward(&mut self) -> Option<char> {
        let c = self.s[self.at..].chars().next()?;
        self.at += c.len_utf8();
        Some(c)
    }
    fn backward(&mut self) -> Option<char> {
        let c = self.s[..self.at].chars().next_back()?;
        self.at -= c.len_utf8();
        Some(c)
    }
    fn back(&mut self, n: usize) {
        for _ in 0..n {
            self.backward();
        }
    }
    /// The next character, of the skipped marks first.
    fn next_skipped(&mut self) -> Option<char> {
        let k = &mut self.skipped;
        if k.pos < k.old.len() {
            k.pos += 1;
            return Some(k.old[k.pos - 1]);
        }
        let c = self.forward()?;
        if !self.skipped.old.is_empty() {
            self.skipped.pos += 1;
        }
        Some(c)
    }
    fn back_skipped(&mut self, n: usize) {
        let k = &mut self.skipped;
        if k.old.is_empty() {
            return self.back(n);
        }
        let beyond = k.pos.saturating_sub(k.old.len());
        k.pos = k.pos.saturating_sub(n);
        self.back(beyond.min(n));
    }

    /// Queues what a special code stands for.
    fn append(&mut self, c: Option<char>, mut v: u32) {
        while is_special(v) {
            let i = v as usize >> 13;
            match v & 15 {
                1 | 2 => break,
                4 => {
                    // two short ones: a letter and its accent
                    self.push(((v & 0xFF00_0000) as u64) << 32 | 0x0500_0000 | (v >> 8 & 0xFF00) as u64);
                    return self.push(((v & 0xFF00) as u64) << 16 | 0x0500);
                }
                5 => return (i..i + (v >> 8 & 31) as usize).for_each(|i| self.push(simple(listed(i)))),
                6 => {
                    for i in i..i + (v >> 8 & 31) as usize {
                        let at = CES + 5 * i;
                        self.push((word(at) as u64) << 32 | word(LOWS + 4 * DATA[at + 4] as usize) as u64);
                    }
                    return;
                }
                7 => return self.append_hanja(v),
                8 => {
                    // depends on what comes before
                    self.back(1);
                    v = self.after_prefix(i as u32);
                    self.forward();
                }
                9 => match self.contraction(v) {
                    Some(x) => v = x,
                    None => return,
                },
                10 if self.c.numeric => return self.append_number(v),
                10 => v = listed(i),
                12 => {
                    let s = c.unwrap() as u32 - 0xAC00;
                    let j = self.c.jamo;
                    self.append(None, listed(j + (s / 588) as usize));
                    self.append(None, listed(j + 19 + (s / 28 % 21) as usize));
                    if s % 28 == 0 {
                        return;
                    }
                    v = listed(j + 39 + (s % 28) as usize);
                }
                _ => return self.push(c.map_or(0, |c| unassigned(c as u32))),
            }
        }
        self.push(simple(v));
    }
    /// A Hanja sorts as the Hangul syllable it is read as, with a secondary weight of its own.
    fn append_hanja(&mut self, v: u32) {
        let x = v >> 8 | (v >> 4 & 3) << 24;
        let (syllable, second) = ((x >> 11) as usize, x & 2047);
        let second = if second < 57 { (0x46 + second) << 8 } else { (0x79 + (second - 57) / 255) << 8 | (1 + (second - 57) % 255) };
        let root = half(RECORDS + 2) as usize;
        let tail = syllable % 28;
        self.push(simple(listed(root + syllable / 588)));
        let mut last = simple(listed(root + 19 + syllable / 28 % 21));
        if tail > 0 {
            self.push(last);
            last = simple(listed(root + 39 + tail));
        }
        self.push(last & !0xFFFF_0000 | (second as u64) << 16);
    }
    fn after_prefix(&mut self, node: u32) -> u32 {
        let start = self.at;
        let mut p = Place::at(node);
        let mut v = p.value.unwrap();
        while p.more {
            let Some(c) = self.backward() else { break };
            p = p.step(c);
            v = p.value.unwrap_or(v);
        }
        self.at = start;
        v
    }

    /// Matches what follows against the character's contractions. None when the elements are queued already.
    fn contraction(&mut self, code: u32) -> Option<u32> {
        let node = code >> 13;
        let default = Place::at(node).value.unwrap();
        let Some(c) = self.next_skipped() else { return Some(default) };
        // flag: every contraction goes on with a combining mark
        if code & 0x200 != 0 && classes(c) >> 8 == 0 {
            self.back_skipped(1);
            return Some(default);
        }
        self.longest(code, node, default, c)
    }
    fn longest(&mut self, code: u32, node: u32, mut v: u32, mut c: char) -> Option<u32> {
        // characters read after the first one, and those since the last match
        let (mut ahead, mut since) = (1, 1);
        let mut place = Place::at(node);
        if !self.skipped.old.is_empty() {
            self.skipped.place = place;
        }
        loop {
            let p = place.step(c);
            let mut next = None;
            if let Some(x) = p.value {
                v = x;
                if !p.more {
                    return Some(v);
                }
                let Some(n) = self.next_skipped() else { return Some(v) };
                c = n;
                if !self.skipped.old.is_empty() {
                    self.skipped.place = p;
                }
                since = 1;
            } else {
                if p.more {
                    next = self.next_skipped();
                }
                match next {
                    Some(n) => {
                        c = n;
                        since += 1;
                    }
                    None => {
                        // flags: some contraction ends with a combining mark; the character alone is no match
                        if code & 0x400 != 0 && (code & 0x100 == 0 || since < ahead) {
                            if since > 1 {
                                self.back_skipped(since);
                                c = self.next_skipped().unwrap();
                                ahead -= since - 1;
                                since = 1;
                            }
                            if classes(c) > 0xFF {
                                return self.discontiguous(node, v, ahead, c);
                            }
                        }
                        break;
                    }
                }
            }
            place = p;
            ahead += 1;
        }
        self.back_skipped(since);
        Some(v)
    }
    /// Goes on past combining marks that do not take part, when they could be reordered out of the way.
    fn discontiguous(&mut self, node: u32, mut v: u32, ahead: usize, mut c: char) -> Option<u32> {
        let mut cc = classes(c);
        let Some(n) = self.next_skipped() else {
            self.back_skipped(1);
            return Some(v);
        };
        let ahead = ahead + 1;
        let mut previous = cc & 0xFF;
        cc = classes(n);
        if cc <= 0xFF {
            self.back_skipped(2);
            return Some(v);
        }
        let mut place = Place::at(node);
        if self.skipped.old.is_empty() {
            if ahead > 2 {
                // replay the match so far
                self.back(ahead);
                for _ in 2..ahead {
                    place = place.step(self.forward().unwrap());
                }
                self.forward();
                self.forward();
            }
            self.skipped.place = place;
        } else {
            place = self.skipped.place;
        }
        self.skipped.matched = 0;
        self.skipped.new.clear();
        self.skipped.new.push(c);
        let mut since = 2;
        c = n;
        // a text of nothing but marks makes this quadratic, so it counts as work and can be stopped
        while crate::base::work::more(8) {
            let p = if previous < cc >> 8 { place.step(c) } else { Place::default() };
            if let Some(x) = p.value {
                v = x;
                since = 0;
                self.skipped.matched = self.skipped.new.len();
                if !p.more {
                    break;
                }
                self.skipped.place = p;
                place = p;
            } else {
                self.skipped.new.push(c);
                previous = cc & 0xFF;
            }
            let Some(n) = self.next_skipped() else { break };
            c = n;
            since += 1;
            cc = classes(c);
            if cc <= 0xFF {
                break;
            }
        }
        self.back_skipped(since);
        let k = &mut self.skipped;
        let outermost = k.old.is_empty();
        // the marks read are replaced by the ones passed over
        k.old.drain(..k.pos.min(k.old.len()));
        k.old.splice(..0, k.new.drain(..).take(k.matched));
        k.pos = 0;
        if !outermost || k.old.is_empty() {
            return Some(v);
        }
        let mut c = None;
        loop {
            self.append(c, v);
            let k = &mut self.skipped;
            if k.pos >= k.old.len() {
                break;
            }
            k.pos += 1;
            let m = k.old[k.pos - 1];
            c = Some(m);
            v = self.c.code_of(m);
        }
        self.skipped.old.clear();
        self.skipped.pos = 0;
        None
    }

    /// Digits that count as one number.
    fn append_number(&mut self, mut v: u32) {
        let mut digits: Vec<u8> = vec![];
        loop {
            digits.push((v >> 8 & 15) as u8);
            let Some(c) = self.forward() else { break };
            v = self.c.code_of(c);
            if v & 0xCF != 0xCA {
                self.back(1);
                break;
            }
        }
        let mut d = &digits[..];
        while !d.is_empty() {
            // no leading zeros, and at most 254 digits at a time
            d = &d[d.iter().position(|&x| x != 0).unwrap_or(d.len() - 1)..];
            let (part, rest) = d.split_at(d.len().min(254));
            self.append_digits(part);
            d = rest;
        }
    }
    fn append_digits(&mut self, mut d: &[u8]) {
        let mut push = |p: u32| self.push(((NUMERIC_PRIMARY | p) as u64) << 32 | COMMON);
        if d.len() <= 7 {
            let mut n = d.iter().fold(0, |n, &x| n * 10 + x as u32);
            if n < 74 {
                return push((2 + n) << 16);
            }
            n -= 74;
            if n < 40 * 254 {
                return push((76 + n / 254) << 16 | (2 + n % 254) << 8);
            }
            n -= 40 * 254;
            if n < 16 * 254 * 254 {
                return push((116 + n / 254 / 254) << 16 | (2 + n / 254 % 254) << 8 | (2 + n % 254));
            }
        }
        // how many pairs of digits, then the pairs without trailing zeros
        let mut p = (132 - 4 + d.len().div_ceil(2) as u32) << 16;
        while let [rest @ .., 0, 0] = d {
            d = rest;
        }
        let odd = d.len() % 2;
        let mut pair = 11 + 2 * d[..2 - odd].iter().fold(0, |n, &x| n * 10 + x as u32);
        let mut shift = 8;
        for x in d[2 - odd..].chunks_exact(2) {
            if shift == 0 {
                push(p | pair);
                p = 0;
                shift = 16;
            } else {
                p |= pair << shift;
                shift -= 8;
            }
            pair = 11 + 2 * (x[0] as u32 * 10 + x[1] as u32);
        }
        push(p | (pair - 1) << shift);
    }
}

// ---- normalization ----

/// Appends c's full canonical decomposition.
fn decompose(c: char, o: &mut Vec<char>) {
    let u = c as u32;
    if u < 0xC0 {
        return o.push(c);
    }
    if let s @ 0..11172 = u.wrapping_sub(0xAC00) {
        let jamo = [0x1100 + s / 588, 0x1161 + s / 28 % 21, 0x11A7 + s % 28];
        return o.extend(jamo[..if s % 28 == 0 { 2 } else { 3 }].iter().map(|&j| char::from_u32(j).unwrap()));
    }
    match lookup(&NORM, u) >> 16 {
        0 => o.push(c),
        at => {
            let at = DECOMPS + at as usize;
            o.extend(std::str::from_utf8(&DATA[at + 1..at + 1 + DATA[at] as usize]).unwrap().chars());
        }
    }
}
/// The canonical decomposition of a text (NFD).
fn decomposed(s: &str) -> Vec<char> {
    let mut o = Vec::with_capacity(s.len());
    s.chars().for_each(|c| decompose(c, &mut o));
    // marks go in the order of their classes
    let mut i = 0;
    while i < o.len() {
        let n = o[i..].iter().take_while(|&&c| classes(c) != 0).count();
        if n > 1 {
            o[i..i + n].sort_by_key(|&c| classes(c));
        }
        i += n + 1;
    }
    o
}
/// Puts the stretches of a text into canonical order that are not. Elsewhere the tables match composed characters as well.
fn ordered(s: &str) -> Cow<'_, str> {
    let (mut o, mut done, mut i) = (String::new(), 0, 0);
    while i < s.len() {
        let start = i;
        if s.as_bytes()[i] < 0xC3 {
            i += 1;
            continue;
        }
        let mut previous = 0;
        let mut good = true;
        for c in s[start..].chars() {
            let cc = classes(c);
            let lead = cc >> 8;
            if lead == 0 && i != start {
                break;
            }
            // two classes that only the Tibetan vowel signs made of others have
            good &= lead == 0 || previous <= lead && cc != 0x8182 && cc != 0x8184;
            i += c.len_utf8();
            previous = cc & 0xFF;
            if previous == 0 && good {
                break;
            }
        }
        if !good {
            o.push_str(&s[done..start]);
            o.extend(decomposed(&s[start..i]));
            done = i;
        }
    }
    if done == 0 {
        return Cow::Borrowed(s);
    }
    o.push_str(&s[done..]);
    Cow::Owned(o)
}

// ---- sort keys ----

/// The bytes of one level after the first. Short ones, which is most, need no allocation.
struct Level {
    first: [u8; 32],
    n: usize,
    more: Vec<u8>,
    /// Common weights not written yet: runs of them become one byte.
    common: u32,
}
impl Level {
    fn new() -> Level {
        Level { first: [0; 32], n: 0, more: vec![], common: 0 }
    }
    #[inline]
    fn push(&mut self, b: u32) {
        if self.more.is_empty() {
            if let Some(x) = self.first.get_mut(self.n) {
                *x = b as u8;
                self.n += 1;
                return;
            }
            self.more.extend_from_slice(&self.first);
        }
        self.more.push(b as u8);
    }
    fn bytes(&mut self) -> &mut [u8] {
        if self.more.is_empty() { &mut self.first[..self.n] } else { &mut self.more }
    }
    fn weight(&mut self, w: u32) {
        self.push(w >> 8);
        if w & 0xFF != 0 {
            self.push(w & 0xFF);
        }
    }
    /// Writes the pending common weights: from `low` up when a lower weight follows, else from `high` down, `max` of them at a time.
    fn flush(&mut self, up: bool, low: u32, high: u32, middle: u32, max: u32) {
        if self.common > 0 {
            let mut n = self.common - 1;
            while n >= max {
                self.push(middle);
                n -= max;
            }
            self.push(if up { low + n } else { high - n });
            self.common = 0;
        }
    }
}

/// Do primary weights with this one's first byte write it once when they follow each other?
fn compressible(p: u32) -> bool {
    DATA[FIXED + (p >> 27) as usize] >> (p >> 24 & 7) & 1 == 1
}
const SEP: u8 = 1;
const CASES: usize = 1;

impl Collation {
    /// Appends a sort key: keys compare byte by byte as the strings do, and have no zero byte.
    pub fn key(&self, s: &str, out: &mut Vec<u8>) {
        let text = if self.normalization && !s.is_ascii() { ordered(s) } else { Cow::Borrowed(s) };
        out.reserve(s.len() + 8);
        self.levels(&text, out);
        if self.strength == 5 {
            out.push(SEP);
            identical(s, out);
        }
    }

    fn levels(&self, s: &str, out: &mut Vec<u8>) {
        let mut it = Elements::new(self, s, 0);
        let (with_second, with_third, with_fourth) = (self.strength > 1, self.strength > 2, self.strength > 3);
        let (mut second, mut cases, mut third, mut fourth) = (Level::new(), Level::new(), Level::new(), Level::new());
        // case bits take part in the tertiary weights when they have no level of their own
        let with_case = self.case_first != Off && !self.case_level;
        let third_mask = if with_case { 0xFF3F } else { 0x3F3F };
        // the last lead byte of the primary weights, when it stands for the next ones too
        let mut lead = 0;
        let (mut second_before, mut segment) = (0, 0);
        loop {
            if it.i == it.n && lead == 0 {
                // letters without accents or capitals, the bulk of most texts
                let from = it.at;
                while let Some(&b) = s.as_bytes().get(it.at).filter(|&&b| b < 128 && self.quick >> b & 1 == 1) {
                    let q = self.reordered(self.ascii[b as usize] & 0xFFFF_0000);
                    out.push((q >> 24) as u8);
                    if q & 0xFF_0000 != 0 {
                        out.push((q >> 16) as u8);
                    }
                    it.at += 1;
                }
                let n = (it.at - from) as u32;
                second.common += if with_second { n } else { 0 };
                cases.common += if self.case_level { n } else { 0 };
                third.common += if with_third { n } else { 0 };
                fourth.common += if with_fourth { n } else { 0 };
            }
            let mut ce = it.next();
            let mut p = (ce >> 32) as u32;
            if p <= self.variable && p > MERGE {
                fourth.flush(true, 0x1C, 0, 0x8C, 0x71);
                while p <= self.variable && p > MERGE {
                    if with_fourth {
                        let p = self.reordered(p);
                        if p >> 24 >= 0x1B {
                            fourth.push(0x1B);
                        }
                        p.to_be_bytes().iter().take_while(|&&b| b != 0).for_each(|&b| fourth.push(b as u32));
                    }
                    // what follows without a primary weight goes the same way
                    loop {
                        ce = it.next();
                        p = (ce >> 32) as u32;
                        if p != 0 {
                            break;
                        }
                    }
                }
            }
            if p > 1 {
                let compressible = compressible(p);
                let q = self.reordered(p);
                if !compressible || q >> 24 != lead >> 24 {
                    if lead != 0 {
                        if q >= lead {
                            out.push(0xFF);
                        } else if q >> 24 > 2 {
                            out.push(3);
                        }
                    }
                    out.push((q >> 24) as u8);
                    lead = if compressible { q } else { 0 };
                }
                let b = q.to_be_bytes();
                if b[1] != 0 {
                    out.extend_from_slice(if b[2] == 0 { &b[1..2] } else { if b[3] == 0 { &b[1..3] } else { &b[1..4] } });
                }
            }
            let low = ce as u32;
            if low == 0 {
                continue;
            }
            if with_second {
                let w = low >> 16;
                if w == 0x500 && !(self.backwards && p == MERGE) {
                    second.common += 1;
                } else if w != 0 && !self.backwards {
                    second.flush(w < 0x500, 5, 0x45, 0x25, 0x21);
                    second.weight(w);
                } else if w != 0 {
                    // written from the end to the start, and turned around at the end of each part
                    if second.common > 0 {
                        let (n, middles) = ((second.common - 1) % 0x21, (second.common - 1) / 0x21);
                        second.push(if second_before < 0x500 { 5 + n } else { 0x45 - n });
                        (0..middles).for_each(|_| second.push(0x25));
                        second.common = 0;
                    }
                    if p > 0 && p <= MERGE {
                        second.bytes()[segment..].reverse();
                        second.push(if p == 1 { 1 } else { 2 });
                        second_before = 0;
                        segment = second.bytes().len();
                    } else {
                        if w & 0xFF != 0 {
                            second.push(w & 0xFF);
                        }
                        second.push(w >> 8);
                        second_before = w;
                    }
                }
            }
            if self.case_level && if self.strength == 1 { p != 0 } else { low > 0xFFFF } {
                let c = low >> 8 & 0xFF;
                if c & 0xC0 == 0 && c > 1 {
                    cases.common += 1;
                } else if self.case_first != Upper {
                    // half bytes: lowercase runs 1 to 13, mixed 14, upper 15; nothing at all when there is only lowercase
                    if c > 1 || cases.n > 0 {
                        cases.flush(c <= 1, 1, 13, 7, 7);
                    }
                    cases.push(if c > 1 { 13 + (c >> 6) } else { 0 });
                } else {
                    cases.flush(true, 3, 0, 3, 13);
                    cases.push(if c > 1 { 3 - (c >> 6) } else { 0 });
                }
            }
            if with_third {
                let mut t = low & third_mask;
                if t == 0x500 {
                    third.common += 1;
                } else {
                    if !with_case {
                        third.flush(t < 0x500, 5, 0xC5, 0x65, 0x61);
                        t += if t > 0x500 { 0xC000 } else { 0 };
                    } else if self.case_first == Lower {
                        third.flush(t < 0x500, 5, 0x45, 0x25, 0x21);
                        t += if t > 0x500 { 0x4000 } else { 0 };
                    } else {
                        if t > 0x100 {
                            if low > 0xFFFF {
                                t ^= 0xC000;
                                t -= if t < 0xC500 { 0x4000 } else { 0 };
                            } else {
                                t += 0x4000;
                            }
                        }
                        third.flush(t < 0x8500, 0x85, 0xC5, 0xA5, 0x21);
                    }
                    third.weight(t);
                }
            }
            if with_fourth {
                let q = low & 0xFFFF;
                if q & 0xC0 == 0 && q > 0x100 {
                    fourth.common += 1;
                } else if q == 0x100 && !self.shifted && fourth.n == 0 {
                    // nothing but common weights: as many as on the level before, so they say nothing
                    fourth.push(1);
                } else {
                    let q = if q == 0x100 { 1 } else { 0xFC + (q >> 6 & 3) };
                    fourth.flush(q < 0x1C, 0x1C, 0xFC, 0x8C, 0x71);
                    fourth.push(q);
                }
            }
            if ce == NO_CE {
                break;
            }
        }
        // each level ends with a mark that only served to end its last run
        for (i, (level, on)) in [(&mut second, with_second), (&mut cases, self.case_level), (&mut third, with_third), (&mut fourth, with_fourth)].into_iter().enumerate() {
            if on {
                out.push(SEP);
                let b = level.bytes();
                let b = &b[..b.len() - 1];
                match i {
                    CASES => out.extend(b.chunks(2).map(|x| x[0] << 4 | x.get(1).unwrap_or(&0))),
                    _ => out.extend_from_slice(b),
                }
            }
        }
    }

    /// Orders two strings as their keys would.
    pub fn cmp(&self, a: &str, b: &str) -> Ordering {
        let (x, y) = (a.as_bytes(), b.as_bytes());
        let mut at = x.iter().zip(y).take_while(|(a, b)| a == b).count();
        if at == x.len() && at == y.len() {
            return Ordering::Equal;
        }
        let ascii = a.is_ascii() && b.is_ascii();
        let (mut a, mut b) = (Cow::Borrowed(a), Cow::Borrowed(b));
        if self.normalization && !ascii {
            (a, b) = match (a, b) {
                (Cow::Borrowed(a), Cow::Borrowed(b)) => (ordered(a), ordered(b)),
                x => x,
            };
            at = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
        }
        // The start they share weighs the same in both, up to a character that has no part in what comes before it.
        // (The root has contractions with ASCII characters too, but only after U+FDD1.)
        let alone = |s: &[u8], i: usize| s.get(i).is_none_or(|&b| b < 128 && self.inner >> b & 1 == 0) && (i == 0 || s[i - 1] < 128);
        while at > 0 && !(alone(a.as_bytes(), at) && alone(b.as_bytes(), at)) {
            at -= 1;
        }
        let (mut i, mut j) = (Elements::new(self, &a, at), Elements::new(self, &b, at));
        loop {
            let (p, q) = (i.primary(), j.primary());
            if p != q {
                return p.cmp(&q);
            }
            if p == 1 {
                break;
            }
        }
        if self.flat
            && ascii
            && let Some(r) = self.cmp_case(&a.as_bytes()[at..], &b.as_bytes()[at..])
        {
            return r;
        }
        if self.strength == 1 && !self.case_level {
            return Ordering::Equal;
        }
        thread_local!(static KEYS: RefCell<(Vec<u8>, Vec<u8>)> = const { RefCell::new((vec![], vec![])) });
        KEYS.with_borrow_mut(|(k, l)| {
            k.clear();
            l.clear();
            self.key(&a, k);
            self.key(&b, l);
            let r = k.cmp(&l);
            // one long string is no reason to hold on to its memory
            k.shrink_to(1 << 12);
            l.shrink_to(1 << 12);
            r
        })
    }
    /// Orders ASCII texts of equal primary weights by case. None when a character has other weights to look at.
    fn cmp_case(&self, a: &[u8], b: &[u8]) -> Option<Ordering> {
        let plain = |&b: &u8| matches!(self.ascii[b as usize], v if v == 0 || !is_special(v) && v >> 16 != 0 && v >> 8 & 0xFF == 5);
        if !(a.iter().all(plain) && b.iter().all(plain)) {
            return None;
        }
        if self.strength < 3 {
            return Some(Ordering::Equal);
        }
        let mask = if self.case_first == Off { 0x3F } else { 0xFF };
        let turn = if self.case_first == Upper { 0xC0 } else { 0 };
        let weight = |b: &u8| Some(self.ascii[*b as usize]).filter(|&v| v != 0).map(|v| (v & mask) ^ turn);
        Some(a.iter().filter_map(weight).cmp(b.iter().filter_map(weight)))
    }
}

/// Appends the decomposed text itself, each character as its distance from the last one's neighbourhood, larger ones for later characters.
fn identical(s: &str, out: &mut Vec<u8>) {
    let mut previous = 0i32;
    for c in decomposed(s) {
        let c = c as i32;
        previous = if (0x4E00..0xA000).contains(&previous) { 0x9FFF - 10667 } else { (previous & !0x7F) + 80 };
        if c == 0xFFFE {
            out.push(2);
            previous = 0;
            continue;
        }
        let d = c - previous;
        previous = c;
        // 1 to 4 bytes from 3 up; the lead byte tells how many
        let (lead, n) = match d {
            -80..=80 => (0x81, 0),
            81..=10667 => (0xD2, 1),
            10668..=192785 => (0xFC, 2),
            192786.. => (0xFF, 3),
            -10668..=-81 => (0x31, 1),
            -192786..=-10669 => (0x07, 2),
            _ => (3 + 1, 3),
        };
        let unit = 253i32.pow(n);
        out.push((lead + d.div_euclid(unit)) as u8);
        (0..n).rev().for_each(|k| out.push((3 + d.div_euclid(253i32.pow(k)).rem_euclid(253)) as u8));
    }
}

#[cfg(test)]
mod tests {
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

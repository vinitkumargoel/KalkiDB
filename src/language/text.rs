//! The language side of text indexes, as MongoDB 9.0 does it: an index's options, the terms of a document with their
//! scores, and the searches of `$text`. Terms are words in small letters without accents, cut to their stem, and without
//! the words that are too common to be of use.
//!
//! The lists of common words come from the Snowball project (BSD license, see src/language/stem/LICENSE) and other public lists,
//! with MongoDB's additions and misspellings, found by asking the server about each word.
use crate::types::bson::*;
use crate::base::err::*;
use crate::language::stem::{self, Stemmer};
use std::borrow::Cow;

mod find;
mod unicode;
pub use find::Find;

const NO: usize = usize::MAX;
const PORTER: usize = 15;
/// The codes of stem::LANGUAGES: MongoDB's two letters, then those only indexes of version 1 know.
const CODES: [&str; 15] = ["da dan", "nl dut nld", "en eng", "fi fin", "fr fre fra", "de ger deu", "hu hun", "it ita", "nb no nor", "pt por", "ro rum ron", "ru rus", "es esl spa", "sv swe", "tr tur"];
/// Names of the version 1 languages above that have no stemmer there.
const PLAIN: &str = "nb";

/// Per language, a line with its common words sorted by size.
const STOP: &str = include_str!("text/stop.txt");
/// Where the words of each size start in STOP.
static STOP_AT: [[u16; 16]; 15] = stop_places(STOP.as_bytes());

const fn stop_places(s: &[u8]) -> [[u16; 16]; 15] {
    let (mut out, mut i, mut lang) = ([[0; 16]; 15], 0, 0);
    while lang < 15 {
        while s[i] != b' ' {
            i += 1;
        }
        i += 1;
        let (mut size, mut start, mut end) = (0, i, false);
        while !end {
            while s[i] != b' ' && s[i] != b'\n' {
                i += 1;
            }
            // this word is the first of its size and of the sizes that have none
            while size <= i - start {
                out[lang][size] = start as u16;
                size += 1;
            }
            end = s[i] == b'\n';
            i += 1;
            start = i;
        }
        while size < 16 {
            out[lang][size] = i as u16;
            size += 1;
        }
        lang += 1;
    }
    out
}
fn common(lang: usize, word: &str) -> bool {
    let n = word.len();
    if lang >= STOP_AT.len() || n == 0 || n > 14 {
        return false;
    }
    let at = |size: usize| STOP_AT[lang][size] as usize;
    let words = &STOP.as_bytes()[at(n)..at(n + 1)];
    let (mut a, mut z) = (0, words.len() / (n + 1));
    while a < z {
        let m = (a + z) / 2;
        match words[m * (n + 1)..][..n].cmp(word.as_bytes()) {
            std::cmp::Ordering::Equal => return true,
            std::cmp::Ordering::Less => a = m + 1,
            _ => z = m,
        }
    }
    false
}

/// How to treat words in one language: places in stem::LANGUAGES or NO.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Lang {
    stem: usize,
    stop: usize,
}
impl Lang {
    /// A language by name or code, for indexes of a version. Version 1 takes any name, and looks at its case.
    pub fn find(name: &str, version: u8) -> Option<Lang> {
        if version == 1 {
            let stem = if name == "porter" { PORTER } else { Lang::place(|l, codes| l == name || name != PLAIN && codes.split(' ').any(|c| c == name)) };
            return Some(Lang { stem, stop: Lang::place(|l, _| l == name) });
        }
        let at = Lang::place(|l, codes| l.eq_ignore_ascii_case(name) || codes[..2].eq_ignore_ascii_case(name));
        (at != NO || name.eq_ignore_ascii_case("none")).then_some(Lang { stem: at, stop: at })
    }
    fn place(f: impl Fn(&str, &str) -> bool) -> usize {
        CODES.iter().zip(stem::LANGUAGES).position(|(codes, l)| f(l, codes)).unwrap_or(NO)
    }
    /// What MongoDB calls the language that an index names so.
    fn name(self, version: u8, given: &str) -> &str {
        if self.stem == NO {
            "none"
        } else if version == 1 {
            given
        } else {
            stem::LANGUAGES[self.stem]
        }
    }
    /// Is an apostrophe part of words?
    fn english(self) -> bool {
        self.stop != NO && stem::LANGUAGES[self.stop] == "english"
    }
    /// Has I a small letter without a dot?
    fn dotless(self) -> bool {
        self.stop != NO && stem::LANGUAGES[self.stop] == "turkish"
    }
}

/// A text index's options.
#[derive(Clone, Debug)]
pub struct Spec {
    /// The key as listIndexes shows it, with _fts and _ftsx in place of the text fields.
    pub key: Vec<u8>,
    /// Paths of the indexed fields and their weights, by name; `$**` is among them.
    pub weights: Vec<(String, f64)>,
    pub default_language: String,
    pub language_override: String,
    pub version: u8,
    language: Lang,
    /// All fields are indexed. Those without a weight of their own count 1, whatever weight `$**` has.
    pub wildcard: bool,
}
fn refuse<T>(msg: impl Into<String>) -> Res<T> {
    err(CANNOT_CREATE_INDEX, msg)
}
/// Whole part of a number, held to the range of an int.
fn int(e: &El) -> i32 {
    e.as_i64().map_or(e.as_f64() as i32, |i| i.clamp(i32::MIN as i64, i32::MAX as i64) as i32)
}
impl Spec {
    /// Have the options the right types? MongoDB asks that of every index, also of one that has no use for them.
    pub fn typed(index: &[u8]) -> Res<()> {
        for (name, want) in [("weights", "an object"), ("default_language", "a string"), ("language_override", "a string"), ("textIndexVersion", "a number"), ("bucketSize", "a number")] {
            if let Some(e) = get(index, name.as_bytes())
                && !match want {
                    "an object" => matches!(e.t, DOC | ARRAY | STR),
                    "a string" => e.t == STR,
                    _ => e.is_num(),
                }
            {
                return err(TYPE, format!("The field '{name}' must be {want}, but got {}", type_name(e.t)));
            }
        }
        Ok(())
    }
    /// Reads an index specification, as a client sends it or as listIndexes shows it. Errors are what MongoDB says
    /// behind "Error in specification {...} :: caused by :: ".
    pub fn parse(index: &[u8]) -> Res<Spec> {
        Spec::typed(index)?;
        let mut weights = vec![];
        let key = read_key(opt_doc(index, "key"), &mut weights)?;
        if let Some(e) = get(index, b"weights") {
            if e.as_str() == Some("$**") {
                weights.push(("$**".into(), 1));
            } else if e.t != DOC {
                return refuse("text index option 'weights' must be an object");
            }
            for w in iter(e.v) {
                if !w.is_num() {
                    return refuse("weight for text index needs numeric type");
                }
                let name = String::from_utf8_lossy(w.key).into_owned();
                match weights.iter_mut().find(|x| x.0 == name) {
                    Some(x) => x.1 = int(&w),
                    None => weights.push((name, int(&w))),
                }
            }
        }
        weights.sort();
        if weights.is_empty() {
            return refuse("text index option 'weights' must specify fields or the wildcard");
        }
        for (name, w) in &weights {
            check_weight(name, *w)?;
        }
        let version = get(index, b"textIndexVersion").map_or(3, |e| int(&e));
        if !(1..=3).contains(&version) {
            return refuse(format!("bad textIndexVersion: {version}"));
        }
        let default_language = opt_str(index, "default_language").unwrap_or("english").to_string();
        let Some(language) = Lang::find(&default_language, version as u8) else { return refuse("default_language is not valid") };
        let language_override = opt_str(index, "language_override").unwrap_or("language").to_string();
        if language_override.is_empty() || language_override.starts_with('$') || language_override.contains('.') {
            return refuse("language_override is not valid");
        }
        let weights: Vec<_> = weights.into_iter().map(|(n, w)| (n, w as f64)).collect();
        let wildcard = weights.iter().any(|w| w.0 == "$**");
        Ok(Spec { key, weights, default_language, language_override, version: version as u8, language, wildcard })
    }
    /// Writes the options behind the name of an index, as listIndexes shows them.
    pub fn write(&self, o: &mut Vec<u8>) {
        let at = o.begin_el(DOC, b"weights");
        self.weights.iter().for_each(|(n, w)| o.i32(n, *w as i32));
        o.end(at);
        o.str("default_language", &self.default_language);
        o.str("language_override", &self.language_override);
        o.i32("textIndexVersion", self.version as i32);
    }
    /// The plain fields before the text ones, which a query must give values for, and those behind: elements of `key`.
    pub fn around(&self) -> (Vec<El<'_>>, Vec<El<'_>>) {
        (iter(&self.key).take_while(|e| e.key != b"_fts").collect(), iter(&self.key).skip_while(|e| e.key != b"_ftsx").skip(1).collect())
    }
}
/// Puts _fts and _ftsx in place of the text fields of a key, which go to weights.
fn read_key(key: &[u8], weights: &mut Vec<(String, i32)>) -> Res<Vec<u8>> {
    let mut o = vec![];
    let at = o.begin();
    let mut texts = 0; // 1 while among the text fields, 2 behind them
    let mut it = iter(key);
    while let Some(e) = it.next() {
        let text = e.as_str() == Some("text");
        if text && texts == 2 {
            return refuse("'text' fields in index must all be adjacent");
        }
        if e.key == b"_fts" && text && texts == 0 {
            match it.next() {
                Some(x) if x.key == b"_ftsx" && x.is_num() && x.as_f64() == 1.0 => {}
                Some(x) if x.key == b"_ftsx" => return refuse("expecting _ftsx:1"),
                _ => return refuse("expected _ftsx after _fts"),
            }
            texts = 2;
        } else if e.key == b"_fts" || e.key == b"_ftsx" {
            return refuse("text index with reserved fields _fts/_ftsx not allowed");
        } else if text {
            let name = String::from_utf8_lossy(e.key).into_owned();
            if !weights.iter().any(|w| w.0 == name) {
                weights.push((name, 1));
            }
            texts += (texts == 0) as i32;
            if texts == 1 && it.clone().next().is_some_and(|n| n.as_str() == Some("text")) {
                continue;
            }
            texts = 2;
        } else {
            if e.t == STR || e.key == b"$**" {
                return refuse("Can't use more than one index plugin for a single index.");
            }
            if !e.is_num() || int(&e).abs() != 1 {
                return refuse("expected value 1 or -1 for non-text key in compound index");
            }
            o.el(&e);
            continue;
        }
        o.str("_fts", "text");
        o.i32("_ftsx", 1);
    }
    o.end(at);
    Ok(o)
}
fn check_weight(name: &str, w: i32) -> Res<()> {
    if w <= 0 || w >= 100_000 {
        return refuse(format!("text index weight must be in the exclusive interval (0,100000) but found: {w}"));
    }
    if name.is_empty() {
        return refuse("weight cannot be on an empty field");
    }
    if name == "$**" {
        return Ok(());
    }
    for part in name.split('.') {
        if part.is_empty() {
            return refuse("weight cannot have empty path component");
        }
        if part.starts_with('$') {
            return refuse("weight cannot have path component with $ prefix");
        }
    }
    Ok(())
}

/// One string to index: its text, the weight of its field and its language.
struct Field<'a> {
    text: &'a [u8],
    weight: f64,
    lang: Lang,
}
/// Calls f with each string of a document that the index covers, in order, until it returns false.
struct Walk<'s, F> {
    spec: &'s Spec,
    path: String,
    f: F,
}
impl<'a, F: FnMut(Field<'a>) -> Res<bool>> Walk<'_, F> {
    fn doc(&mut self, doc: &'a [u8], outer: Lang) -> Res<bool> {
        let lang = self.language(doc, outer)?;
        let base = self.path.len();
        for e in iter(doc) {
            // names that look like paths or operators are passed over, as no path leads there
            if !matches!(e.t, STR | DOC | ARRAY) || e.key.contains(&b'.') || e.key.starts_with(b"$") || self.spec.wildcard && e.key == self.spec.language_override.as_bytes() {
                continue;
            }
            if base > 0 {
                self.path.push('.');
            }
            if base == 0 && !self.spec.wildcard && e.key.is_ascii() && !self.spec.weights.iter().any(|w| w.0.as_bytes().starts_with(e.key)) {
                continue; // nothing in it can be wanted
            }
            self.path.push_str(&String::from_utf8_lossy(e.key));
            let go = self.value(&e, lang, false);
            self.path.truncate(base);
            if !go? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// The language a document names for itself, or the one around it.
    fn language(&self, doc: &[u8], outer: Lang) -> Res<Lang> {
        let Some(e) = get(doc, self.spec.language_override.as_bytes()) else { return Ok(outer) };
        if e.t != STR {
            return err(17261, "found language override field in document with non-string type");
        }
        let name = String::from_utf8_lossy(e.str_bytes());
        match Lang::find(&name, self.spec.version) {
            Some(l) => Ok(l),
            None => err(17262, format!("language override unsupported: {name}")),
        }
    }
    fn value(&mut self, e: &El<'a>, lang: Lang, in_array: bool) -> Res<bool> {
        let spec = self.spec;
        let exact = spec.weights.iter().find(|w| w.0 == self.path).map(|w| w.1);
        match e.t {
            STR => match exact.or(spec.wildcard.then_some(1.0)) {
                Some(weight) => (self.f)(Field { text: e.str_bytes(), weight, lang }),
                None => Ok(true),
            },
            DOC => {
                let inside = |w: &(String, f64)| w.0.strip_prefix(&self.path[..]).is_some_and(|r| r.starts_with('.'));
                if spec.wildcard || spec.weights.iter().any(inside) { self.doc(e.v, lang) } else { Ok(true) }
            }
            ARRAY if !in_array || spec.wildcard => {
                for x in iter(e.v) {
                    if !self.value(&x, lang, true)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(true),
        }
    }
}
fn walk<'a>(spec: &Spec, doc: &'a [u8], mut f: impl FnMut(Field<'a>) -> Res<bool>) -> Res<bool> {
    if spec.version == 1 {
        return walk_old(spec, doc, &mut f);
    }
    Walk { spec, path: String::new(), f }.doc(doc, spec.language)
}

/// The strings of a document for an index of version 1: only the document itself names a language, a path leads through
/// documents only, and with `$**` a weight is for fields of that name anywhere.
fn walk_old<'a>(spec: &Spec, doc: &'a [u8], f: &mut impl FnMut(Field<'a>) -> Res<bool>) -> Res<bool> {
    fn all<'a>(spec: &Spec, doc: &'a [u8], f: &mut impl FnMut(&El<'a>, f64) -> Res<bool>) -> Res<bool> {
        for e in iter(doc).filter(|e| e.key != spec.language_override.as_bytes()) {
            let weight = spec.weights.iter().find(|w| w.0.as_bytes() == e.key).map_or(1.0, |w| w.1);
            if !(if e.t == STR { f(&e, weight)? } else { all(spec, if matches!(e.t, DOC | ARRAY) { e.v } else { EMPTY }, f)? }) {
                return Ok(false);
            }
        }
        Ok(true)
    }
    let lang = opt_str(doc, &spec.language_override).and_then(|l| Lang::find(l, 1)).unwrap_or(spec.language);
    let mut give = |e: &El<'a>, weight: f64| f(Field { text: e.str_bytes(), weight, lang });
    if spec.wildcard {
        return all(spec, doc, &mut give);
    }
    for (path, weight) in &spec.weights {
        let Some(e) = get_path(doc, path.as_bytes()) else { continue };
        let one = (e.t == STR).then_some(e);
        let last = path.rsplit('.').next().unwrap_or(path).as_bytes();
        // odd but so: in a list of documents, those with a field of the path's last name count as well
        let inside = |x: El<'a>| if x.t == DOC { get(x.v, last) } else { Some(x) };
        for x in one.into_iter().chain(if e.t == ARRAY { iter(e.v) } else { iter(EMPTY) }).filter_map(inside).filter(|x| x.t == STR) {
            if !give(&x, *weight)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// The part of a string MongoDB reads: since version 2, all before the first NUL.
fn read_part(text: &[u8], version: u8) -> &[u8] {
    if version == 1 { text } else { &text[..nul(text).unwrap_or(text.len())] }
}
fn text_of(text: &[u8], version: u8) -> Res<Cow<'_, str>> {
    match String::from_utf8_lossy(read_part(text, version)) {
        Cow::Owned(_) if version == 3 => err(28755, "text contains invalid UTF-8"),
        s => Ok(s),
    }
}
/// Leaves out byte order marks, which count for nothing in version 3.
fn clean(s: Cow<'_, str>, version: u8) -> Cow<'_, str> {
    if version == 3 && !s.is_ascii() && s.contains('\u{FEFF}') { Cow::Owned(s.replace('\u{FEFF}', "")) } else { s }
}

const PART: u8 = 1; // parts words
const LARGE: u8 = 2;
const WIDE: u8 = 4; // not ASCII
const QUOTE: u8 = 8; // parts words except in English
static CLASS: [u8; 256] = {
    let (mut t, mut i) = ([0; 256], 0);
    while i < 256 {
        let b = i as u8;
        t[i] = match b {
            b'\'' => QUOTE,
            b'_' => 0,
            b'\t'..=b'\r' | b' ' => PART,
            b'A'..=b'Z' => LARGE,
            128.. => WIDE,
            _ if b.is_ascii_punctuation() => PART,
            _ => 0,
        };
        i += 1;
    }
    t
};
/// Cuts a string into words.
struct Words<'a> {
    s: &'a str,
    at: usize,
    unicode: bool,
    parts: u8,
}
impl<'a> Words<'a> {
    fn new(s: &'a str, lang: Lang, version: u8) -> Words<'a> {
        Words { s, at: 0, unicode: version == 3, parts: if lang.english() { PART } else { PART | QUOTE } }
    }
    /// The next word, and what is known of its letters: LARGE and WIDE.
    #[inline]
    fn next(&mut self) -> Option<(&'a str, u8)> {
        let b = self.s.as_bytes();
        let (mut from, mut seen) = (self.at, 0);
        let mut i = from;
        while let Some(&c) = b.get(i) {
            let class = CLASS[c as usize];
            let mut size = 1;
            let part = if class == WIDE && self.unicode {
                let c = self.s[i..].chars().next().unwrap_or(' ');
                size = c.len_utf8();
                unicode::delimiter(c)
            } else {
                class & self.parts != 0
            };
            if part {
                if i > from {
                    break;
                }
                from = i + size;
            }
            seen |= class;
            i += size;
        }
        self.at = i;
        (i > from).then(|| (&self.s[from..i], seen))
    }
}

/// Adds s to o in small letters.
fn lower(s: &str, version: u8, lang: Lang, o: &mut String) {
    if version == 3 && lang.dotless() {
        o.extend(s.chars().map(|c| match c {
            'I' => 'ı',
            'İ' => 'i',
            _ => unicode::small(c),
        }));
    } else if version < 3 || s.is_ascii() {
        let at = o.len();
        o.push_str(s);
        o[at..].make_ascii_lowercase();
    } else {
        o.extend(s.chars().map(unicode::small));
    }
}
/// Adds s to o without its accents.
fn plain(s: &str, version: u8, o: &mut String) {
    if version < 3 || s.is_ascii() { o.push_str(s) } else { o.extend(s.chars().filter_map(unicode::plain)) }
}

/// Makes terms of words.
struct Maker {
    version: u8,
    case: bool,
    accents: bool,
    lang: Lang,
    stemmer: Option<Stemmer>,
    low: String,
    out: String,
}
impl Maker {
    fn new(version: u8, lang: Lang, case: bool, accents: bool) -> Maker {
        Maker { version, case, accents, lang, stemmer: Maker::stemmer(lang), low: String::new(), out: String::new() }
    }
    fn stemmer(lang: Lang) -> Option<Stemmer> {
        (lang.stem != NO).then(|| Stemmer::new(lang.stem))
    }
    fn set(&mut self, lang: Lang) {
        if lang != self.lang {
            (self.lang, self.stemmer) = (lang, Maker::stemmer(lang));
        }
    }
    /// The term for a word, or None for a common one.
    fn term(&mut self, word: &str) -> Option<&str> {
        self.low.clear();
        lower(word, self.version, self.lang, &mut self.low);
        if common(self.lang.stop, &self.low) { None } else { Some(self.cut(word)) }
    }
    /// The term for a word, common or not.
    fn any_term(&mut self, word: &str) -> &str {
        self.low.clear();
        lower(word, self.version, self.lang, &mut self.low);
        self.cut(word)
    }
    fn cut(&mut self, word: &str) -> &str {
        let w = if self.case { word } else { &self.low };
        let w = match &mut self.stemmer {
            Some(s) => s.stem(w),
            None => w,
        };
        self.out.clear();
        if self.accents {
            self.out.push_str(w)
        } else {
            plain(w, self.version, &mut self.out)
        }
        &self.out
    }
}

/// Numbers strings in the order they first come.
#[derive(Default)]
struct Names {
    text: String,
    /// Where each starts, and its hash.
    pub list: Vec<(u32, u32)>,
    /// Numbers plus one by hash; a power of two of them, at most three quarters full.
    slots: Vec<u32>,
}
impl Names {
    fn get(&self, i: usize) -> &str {
        let end = self.list.get(i + 1).map_or(self.text.len(), |x| x.0 as usize);
        &self.text[self.list[i].0 as usize..end]
    }
    /// The number of s, and whether it is new.
    fn number(&mut self, s: &str) -> (usize, bool) {
        if self.list.len() * 4 >= self.slots.len() * 3 {
            self.grow();
        }
        let h = hash_secret(0, s.as_bytes()) as u32;
        let mask = self.slots.len() - 1;
        let mut i = h as usize & mask;
        while self.slots[i] != 0 {
            let n = self.slots[i] as usize - 1;
            if self.list[n].1 == h && self.get(n) == s {
                return (n, false);
            }
            i = (i + 1) & mask;
        }
        self.list.push((self.text.len() as u32, h));
        self.text.push_str(s);
        self.slots[i] = self.list.len() as u32;
        (self.list.len() - 1, true)
    }
    fn grow(&mut self) {
        let n = (self.slots.len() * 4).max(64);
        self.slots.clear();
        self.slots.resize(n, 0);
        for (k, x) in self.list.iter().enumerate() {
            let mut i = x.1 as usize & (n - 1);
            while self.slots[i] != 0 {
                i = (i + 1) & (n - 1);
            }
            self.slots[i] = k as u32 + 1;
        }
    }
    fn clear(&mut self) {
        // A table that many words made large is dropped, not filled with zeros: a document that changes language at
        // every string would pay for the whole of it each time.
        if self.slots.len() > 8 * self.list.len().max(64) {
            self.slots = vec![];
        } else {
            self.slots.fill(0);
        }
        self.text.clear();
        self.list.clear();
    }
}
/// A term's score so far, and its count in the string being read.
#[derive(Clone, Default)]
struct Tally {
    score: f64,
    count: u32,
    /// The first time counts 1, the next 1/2, then 1/4...
    freq: f64,
    next: f64,
}
/// Bytes of words and terms a Reader remembers from one document to the next, and one that reads a whole collection.
const REMEMBER: usize = 1 << 16;
const REMEMBER_MORE: usize = 1 << 21;
/// Reads documents for a text index. One for many documents is several times as fast as one for each, as it remembers
/// the terms of the words it has seen; it may grow to some 300 KB.
pub struct Reader {
    maker: Maker,
    /// Words seen in this language, each with the number of its term plus one, or 0 for a common word.
    words: Names,
    term_of: Vec<u32>,
    terms: Names,
    tally: Vec<Tally>,
    /// Terms in the string being read, and in the document.
    here: Vec<u32>,
    all: Vec<u32>,
    low: String,
    most: usize,
}
impl Reader {
    pub fn new(spec: &Spec) -> Reader {
        let maker = Maker::new(spec.version, spec.language, false, false);
        Reader { maker, words: Names::default(), term_of: vec![], terms: Names::default(), tally: vec![], here: vec![], all: vec![], low: String::new(), most: REMEMBER }
    }
    /// The same for a whole collection.
    pub fn large(spec: &Spec) -> Reader {
        Reader { most: REMEMBER_MORE, ..Reader::new(spec) }
    }
    /// Calls f with each term of a document and its score, each term once. The spec is the one of `new`. A document in a
    /// language nobody knows is an error.
    pub fn each(&mut self, spec: &Spec, doc: &[u8], mut f: impl FnMut(&str, f64)) -> Res<()> {
        if self.words.text.len() + self.terms.text.len() > self.most {
            *self = Reader { most: self.most, ..Reader::new(spec) };
        }
        if let Err(e) = walk(spec, doc, |x| self.add(&x).map(|_| true)) {
            *self = Reader { most: self.most, ..Reader::new(spec) };
            return Err(e);
        }
        for t in self.all.drain(..) {
            f(self.terms.get(t as usize), std::mem::take(&mut self.tally[t as usize].score));
        }
        Ok(())
    }
    /// Finds the term of a word not seen yet.
    fn learn(&mut self, word: &str) {
        let term = self.maker.term(word).map_or(0, |t| self.terms.number(t).0 as u32 + 1);
        self.term_of.push(term);
        if self.tally.len() < self.terms.list.len() {
            self.tally.push(Tally::default());
        }
    }
    fn add(&mut self, f: &Field) -> Res<()> {
        if f.lang != self.maker.lang {
            self.maker.set(f.lang);
            self.words.clear();
            self.term_of.clear();
        }
        let version = self.maker.version;
        let text = text_of(f.text, version)?;
        let whole = text.clone();
        let text = clean(text, version);
        let mut cut = Words::new(&text, f.lang, version);
        let mut total = 0u32;
        while let Some((mut word, seen)) = cut.next() {
            let mut low = std::mem::take(&mut self.low);
            if seen & LARGE != 0 && seen & WIDE == 0 && !f.lang.dotless() {
                low.clear();
                low.push_str(word);
                low.make_ascii_lowercase();
                word = &low;
            }
            let (n, new) = self.words.number(word);
            if new {
                self.learn(word);
            }
            self.low = low;
            let Some(t) = self.term_of[n].checked_sub(1) else { continue };
            total += 1;
            let x = &mut self.tally[t as usize];
            if x.count == 0 {
                (x.freq, x.next) = (0.0, 1.0);
                self.here.push(t);
            }
            x.count += 1;
            x.freq += x.next;
            x.next *= 0.5;
        }
        for t in self.here.drain(..) {
            let x = &mut self.tally[t as usize];
            let share = 0.5 * x.count as f64 / total as f64 + 0.5;
            // a string that is nothing but the term counts for more
            let term = self.terms.get(t as usize);
            let alone = if term.eq_ignore_ascii_case(&whole) { 1.1 } else { 1.0 };
            if x.score == 0.0 {
                self.all.push(t);
            }
            x.score += f.weight * x.freq * share * alone;
            x.count = 0;
        }
        Ok(())
    }
}
/// The terms of a document with their scores, each once, in the order they come up.
pub fn terms(spec: &Spec, doc: &[u8]) -> Res<Vec<(String, f64)>> {
    let mut v = vec![];
    Reader::new(spec).each(spec, doc, |t, s| v.push((t.to_string(), s)))?;
    Ok(v)
}

/// What a search has found out about the words of documents. They use the same ones over and over, and a stem takes far longer
/// to make than a word to look up.
#[derive(Default)]
pub struct Seen {
    maker: Option<Maker>,
    words: Names,
    /// Of each word: NO_WORD if no document may have it, SOUGHT if it is one of the terms.
    what: Vec<u8>,
}
const NO_WORD: u8 = 1;
const SOUGHT: u8 = 2;
impl Seen {
    /// Prepares for a string in this language.
    fn set(&mut self, q: &Query, version: u8, lang: Lang) {
        let new = self.maker.as_ref().is_none_or(|m| m.lang != lang);
        if new || self.words.text.len() > REMEMBER {
            self.words.clear();
            self.what.clear();
        }
        self.maker.get_or_insert_with(|| Maker::new(version, lang, q.case_sensitive, q.diacritic_sensitive)).set(lang);
    }
    /// What this word is to the search.
    fn of(&mut self, q: &Query, word: &str) -> u8 {
        let (n, new) = self.words.number(word);
        if new {
            let has = |list: &[String], t: &str| list.binary_search_by(|x| x[..].cmp(t)).is_ok();
            let t = self.maker.as_mut().map_or("", |m| m.any_term(word));
            self.what.push(if has(&q.negated_terms, t) { NO_WORD } else { 0 } | if has(&q.terms, t) { SOUGHT } else { 0 });
        }
        self.what[n]
    }
}

/// What a `$text` asks for. Lists of terms are sorted, each term once.
#[derive(Clone, Debug)]
pub struct Query {
    pub search: String,
    pub language: String,
    pub case_sensitive: bool,
    pub diacritic_sensitive: bool,
    /// Terms to look up in the index. A document's score is the sum of theirs in this order.
    pub lookup: Vec<String>,
    /// What explain shows. Terms keep their capitals and accents when the search asks for that.
    pub terms: Vec<String>,
    pub negated_terms: Vec<String>,
    pub phrases: Vec<String>,
    pub negated_phrases: Vec<String>,
    lang: Lang,
}
impl Query {
    /// Checks the form of a `$text` and gives its options: the search, the language, and whether case and accents count.
    pub fn form<'a>(e: &El<'a>) -> Res<(El<'a>, Option<El<'a>>, bool, bool)> {
        if e.t != DOC {
            return bad("$text expects an object");
        }
        let field = |name: &str, t: u8| match get(e.v, name.as_bytes()) {
            Some(x) if x.t != t => err(TYPE, format!("\"{name}\" had the wrong type. Expected {}, found {}", type_name(t), type_name(x.t))),
            x => Ok(x),
        };
        let Some(search) = field("$search", STR)? else { return err(NO_SUCH_KEY, "Missing expected field \"$search\"") };
        let language = field("$language", STR)?;
        let case = field("$caseSensitive", BOOL)?;
        let accents = field("$diacriticSensitive", BOOL)?;
        if iter(e.v).count() != 1 + language.is_some() as usize + case.is_some() as usize + accents.is_some() as usize {
            return bad("extra fields in $text");
        }
        Ok((search, language, case.is_some_and(|x| x.truthy()), accents.is_some_and(|x| x.truthy())))
    }
    /// Reads a `$text` for an index.
    pub fn parse(e: &El, spec: &Spec) -> Res<Query> {
        let (search, language, case_sensitive, diacritic_sensitive) = Query::form(e)?;
        let version = spec.version;
        let default = spec.language.name(version, &spec.default_language);
        let language = language.map(|l| String::from_utf8_lossy(l.str_bytes()).into_owned()).filter(|l| !l.is_empty()).unwrap_or(default.into());
        let Some(lang) = Lang::find(&language, version) else { return bad(format!("unsupported language: \"{language}\" for text index version {version}")) };
        let mut q = Query {
            search: String::from_utf8_lossy(search.str_bytes()).into_owned(),
            language,
            case_sensitive,
            diacritic_sensitive,
            lookup: vec![],
            terms: vec![],
            negated_terms: vec![],
            phrases: vec![],
            negated_phrases: vec![],
            lang,
        };
        q.read(search.str_bytes(), version)?;
        Ok(q)
    }
    /// Takes the search apart. A minus behind a space turns against everything up to the next space, and what stands in
    /// quotes is a phrase, whose words are looked up too.
    fn read(&mut self, search: &[u8], version: u8) -> Res<()> {
        let lang = self.lang;
        let text = text_of(search, version)?;
        let (mut from, mut quoted, mut not, mut spaced) = (0, false, false, true);
        let (mut yes, mut no) = (vec![], vec![]);
        let mut take = |s: &str, not: bool| {
            let s = clean(Cow::Borrowed(s), version);
            let mut words = Words::new(&s, lang, version);
            while let Some((w, _)) = words.next() {
                if not { no.push(w.to_string()) } else { yes.push(w.to_string()) }
            }
        };
        for (i, b) in text.bytes().enumerate() {
            let space = matches!(b, b' ' | b'\n'..=b'\r');
            match b {
                b'"' if quoted => {
                    let list = if not { &mut self.negated_phrases } else { &mut self.phrases };
                    list.push(text[from..i].to_string());
                    if !not {
                        take(&text[from..i], false);
                    }
                    (from, quoted) = (i + 1, false);
                }
                b'"' => {
                    take(&text[from..i], not);
                    (from, quoted) = (i + 1, true);
                }
                _ if quoted => {}
                b'-' if spaced => {
                    take(&text[from..i], not);
                    (from, not) = (i, true);
                }
                _ if space && not => {
                    take(&text[from..i], not);
                    (from, not) = (i, false);
                }
                _ => {}
            }
            spaced = space;
        }
        if !quoted || !not {
            take(&text[from..], not);
        }
        let list = |words: &[String], case: bool, accents: bool| {
            let mut m = Maker::new(version, lang, case, accents);
            let mut v: Vec<String> = words.iter().filter_map(|w| m.term(w).map(String::from)).collect();
            v.sort();
            v.dedup();
            v
        };
        self.lookup = list(&yes, false, false);
        self.terms = list(&yes, self.case_sensitive, self.diacritic_sensitive);
        self.negated_terms = list(&no, self.case_sensitive, self.diacritic_sensitive);
        Ok(())
    }
    /// Does the index alone tell which documents match?
    pub fn index_only(&self) -> bool {
        !self.case_sensitive && !self.diacritic_sensitive && self.negated_terms.is_empty() && self.phrases.is_empty() && self.negated_phrases.is_empty()
    }
    /// Does a document found through the index match the rest of the search? Common words count here, as they
    /// are common in the document's language, not always in the search's. `seen` is for this search alone.
    pub fn matches(&self, spec: &Spec, doc: &[u8], seen: &mut Seen) -> bool {
        if self.index_only() {
            return true;
        }
        let v = spec.version;
        let fold = |s: &str, lang: Lang| {
            let mut o = String::new();
            // Turkish has its own small letters, and MongoDB always uses them in phrases
            if self.case_sensitive && (v < 3 || !lang.dotless()) {
                o.push_str(s)
            } else {
                lower(s, v, lang, &mut o)
            }
            if self.diacritic_sensitive || v < 3 || o.is_ascii() {
                return o;
            }
            let mut p = String::with_capacity(o.len());
            plain(&o, v, &mut p);
            p
        };
        let quotes = !self.phrases.is_empty() || !self.negated_phrases.is_empty();
        let mut texts: Vec<(Lang, String)> = vec![];
        // with neither option the index has shown that a term is there
        let mut term = !self.case_sensitive && !self.diacritic_sensitive;
        let fine = Walk {
            spec,
            path: String::new(),
            f: |f: Field| {
                let raw = text_of(read_part(f.text, 2), v)?;
                if !term || !self.negated_terms.is_empty() {
                    seen.set(self, v, f.lang);
                    let text = clean(raw.clone(), v);
                    let mut words = Words::new(&text, f.lang, v);
                    while let Some((w, _)) = words.next() {
                        let what = seen.of(self, w);
                        if what & NO_WORD != 0 {
                            return Ok(false);
                        }
                        term |= what & SOUGHT != 0;
                    }
                }
                if quotes {
                    texts.push((f.lang, fold(&raw, f.lang)));
                }
                Ok(true)
            },
        }
        .doc(doc, spec.language);
        // one phrase after the other, as there may be thousands and most documents lack the first
        let said = |p: &String| {
            let mut last: Option<(bool, String)> = None;
            texts.iter().any(|(lang, text)| {
                if last.as_ref().is_none_or(|l| l.0 != lang.dotless()) {
                    last = Some((lang.dotless(), fold(p, *lang)));
                }
                crate::base::work::more(1 + (p.len() + text.len()) / 64) && text.contains(&last.as_ref().unwrap().1[..])
            })
        };
        fine.is_ok_and(|y| y) && term && self.phrases.iter().all(said) && !self.negated_phrases.iter().any(said)
    }
    /// The search as explain shows it under parsedQuery.
    pub fn write(&self, o: &mut Vec<u8>) {
        let at = o.begin_el(DOC, b"$text");
        o.str("$search", &self.search);
        o.str("$language", &self.language);
        o.bool("$caseSensitive", self.case_sensitive);
        o.bool("$diacriticSensitive", self.diacritic_sensitive);
        o.end(at);
    }
    /// explain's parsedTextQuery.
    pub fn explain(&self) -> Vec<u8> {
        let mut o = vec![];
        let at = o.begin();
        for (name, list) in [("terms", &self.terms), ("negatedTerms", &self.negated_terms), ("phrases", &self.phrases), ("negatedPhrases", &self.negated_phrases)] {
            o.raw(ARRAY, name.as_bytes(), &V::array(list.iter().map(|s| V::str(s))).b);
        }
        o.end(at);
        o
    }
}
#[cfg(test)]
mod tests;

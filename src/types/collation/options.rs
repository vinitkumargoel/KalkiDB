//! Reading and writing the document that describes a collation.
use crate::base::err::*;
use crate::types::bson::*;
use super::CaseFirst::*;
use super::{CaseFirst, Collation, DATA, FALLBACK, FIXED, NAMES, RECORDS, REC_INDEX, ROOT, Reorder, half, listed, lookup, top, word};
use super::key::compressible;

/// Three-letter language codes that ICU knows by two letters, for the suggestion in the message.
pub(super) const LONG_CODES: &str = "afraf amham araar asmas azeaz belbe benbn bodbo bosbs bulbg catca cescs cymcy danda deude dzodz ellel engen epoeo estet eweee faofo fasfa finfi \
    frafr glega glggl gujgu hauha hebhe hinhi hrvhr hunhu hyehy iboig indid islis itait jpnja kalkl kankn katka kazkk khmkm kirky korko laolo lavlv linln litlt ltzlb malml \
    marmr mkdmk mltmt monmn msams myamy nepne nldnl nnonn nobnb orior ormom panpa polpl porpt pusps ronro rusru sinsi slksk slvsl smese spaes sqisq srpsr swasw swesv tamta \
    telte thath tonto turtr uigug ukruk urdur vievi yidyi yoryo zhozh zulzu";

/// The line of a locale: its default type, then type=record pairs; the root's hold for all.
pub(super) fn locale_line(name: &str) -> Option<&'static str> {
    // (with a space it could be the beginning of a line and more than a name)
    std::str::from_utf8(&DATA[NAMES..REC_INDEX]).unwrap().lines().filter(|_| !name.contains(' ')).find_map(|l| l.strip_prefix(name)?.strip_prefix(' '))
}
pub(super) fn typed(line: &str, ty: &str) -> Option<usize> {
    line.split(' ').find_map(|x| x.strip_prefix(ty)?.strip_prefix('=')?.parse().ok())
}
pub(super) enum Found {
    /// The locale's name as ICU writes it, empty for the root, and the number of its record.
    Record(String, usize),
    /// ICU finds no such locale's name well formed.
    Malformed,
    Failed(&'static str),
}
/// Finds the collation ICU would open for a locale: the nearest one it has data for.
pub(super) fn find_locale(name: &str) -> Found {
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
    if ty != default {
        found = format!("{found}@collation={ty}");
    }
    match record(ty).unwrap() {
        // rules that only other collations are made of
        255 => Found::Failed("U_MISSING_RESOURCE_ERROR"),
        r => Found::Record(found, r),
    }
}

/// The document as MongoDB prints it in messages.
pub(super) fn shown(doc: &[u8]) -> String {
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
pub(super) fn wrong_type<T>(e: &El, want: &str) -> Res<T> {
    err(TYPE, format!("BSON field 'collation.{}' is the wrong type '{}', expected {want}", String::from_utf8_lossy(e.key), type_name(e.t)))
}
pub(super) fn not_valid<T>(v: &str, field: &str) -> Res<T> {
    bad(format!("Enumeration value '{v}' for field 'collation.{field}' is not a valid value."))
}

/// The options of a collation document. What it leaves out is as the locale has it.
#[derive(Default)]
struct Asked<'a> {
    locale: Option<&'a str>,
    version: Option<&'a str>,
    strength: Option<u8>,
    case_first: Option<CaseFirst>,
    case_level: Option<bool>,
    numeric: Option<bool>,
    shifted: Option<bool>,
    /// Only spaces are ignored, and not also punctuation.
    space: Option<bool>,
    normalization: Option<bool>,
    backwards: Option<bool>,
}
impl<'a> Asked<'a> {
    fn read(doc: &'a [u8]) -> Res<Asked<'a>> {
        let mut asked = Asked::default();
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
            asked.option(&e, &key)?;
        }
        Ok(asked)
    }
    fn option(&mut self, e: &El<'a>, key: &str) -> Res<()> {
        if e.key == b"backwards" {
            if e.t != BOOL {
                return err(TYPE, format!("Field 'backwards' should be a boolean value, but found: {}", type_name(e.t)));
            }
            self.backwards = Some(e.v[0] != 0);
            return Ok(());
        }
        if e.is_nullish() {
            return Ok(());
        }
        match e.key {
            b"caseLevel" | b"numericOrdering" | b"normalization" => {
                if e.t != BOOL {
                    return wrong_type(e, "type 'bool'");
                }
                let to = if e.key == b"caseLevel" { &mut self.case_level } else { if e.key == b"normalization" { &mut self.normalization } else { &mut self.numeric } };
                *to = Some(e.v[0] != 0);
            }
            b"strength" => {
                if !e.is_num() {
                    return wrong_type(e, "types '[int, double, decimal, long]'");
                }
                // whole and within an int, as MongoDB reads it: decimals round, doubles are cut
                let n = match e.t {
                    DEC if !e.as_f64().is_nan() => e.as_dec().round(0, crate::types::dec::Round::Even).to_i64().map_or(e.as_f64() as i32, |x| x.0.clamp(i32::MIN as i64, i32::MAX as i64) as i32),
                    I64 => e.as_i64().unwrap().clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    _ => e.as_f64() as i32,
                };
                match n {
                    1..=5 => self.strength = Some(n as u8),
                    0 => return not_valid("0", "strength"),
                    6.. => return bad(format!("BSON field 'strength' value must be <= 5, actual value '{n}'")),
                    _ => return bad(format!("BSON field 'strength' value must be >= 0, actual value '{n}'")),
                }
            }
            _ => {
                let Some(s) = e.as_str().filter(|_| e.t == STR) else {
                    return wrong_type(e, "type 'string'");
                };
                match (e.key, s) {
                    (b"locale", _) => self.locale = Some(s),
                    (b"version", _) => self.version = Some(s),
                    (b"caseFirst", "off") => self.case_first = Some(Off),
                    (b"caseFirst", "lower") => self.case_first = Some(Lower),
                    (b"caseFirst", "upper") => self.case_first = Some(Upper),
                    (b"alternate", "shifted" | "non-ignorable") => self.shifted = Some(s == "shifted"),
                    (b"maxVariable", "space" | "punct") => self.space = Some(s == "space"),
                    _ => return not_valid(s, key),
                }
            }
        }
        Ok(())
    }
}
impl Collation {
    /// Reads a collation document. None is the "simple" collation: plain byte order.
    pub fn parse(doc: &[u8]) -> Res<Option<Collation>> {
        let asked = Asked::read(doc)?;
        let Some(locale) = asked.locale else {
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
        if let Some(v) = asked.version.filter(|v| *v != VERSION) {
            return err(INCOMPATIBLE_COLLATION_VERSION, format!("Requested collation version {v} but the only available collator version was {VERSION}. Requested collation spec: {}", shown(doc)));
        }
        let c = Collation::of(locale, record, &asked);
        if c.backwards && c.strength == 1 {
            return bad(format!("'backwards' is invalid with 'strength' of 1 in: {}", shown(doc)));
        }
        if c.case_first != Off && !c.case_level && c.strength < 3 {
            return bad(format!("'caseFirst' is invalid unless 'caseLevel' is on or 'strength' is greater than 2 in: {}", shown(doc)));
        }
        Ok(Some(c))
    }
    /// The rules of a locale with the options that were asked for.
    fn of(locale: &str, record: usize, asked: &Asked) -> Collation {
        // what is not given is as the locale has it
        let at = RECORDS + half(REC_INDEX + 2 * record) as usize;
        let options = half(at);
        let on = |bit: u16| options & bit != 0;
        let space = asked.space.unwrap_or(options >> 4 & 7 == 0);
        let own = half(at + 4);
        let ranges: Vec<u32> = (0..half(at + 6) as usize).map(|i| word(at + 24 + 4 * i)).collect();
        let mut c = Collation {
            locale: locale.into(),
            strength: asked.strength.unwrap_or((options >> 12) as u8 + 1),
            case_level: asked.case_level.unwrap_or(on(0x400)),
            case_first: asked.case_first.unwrap_or(if on(0x100) { Upper } else { if on(0x200) { Lower } else { Off } }),
            numeric: asked.numeric.unwrap_or(on(2)),
            shifted: asked.shifted.unwrap_or(on(4)),
            space,
            normalization: asked.normalization.unwrap_or(on(1)),
            backwards: asked.backwards.unwrap_or(on(0x800)),
            top: (own != 0xFFFF && record != 0).then(|| Box::new(top(own as usize))),
            jamo: half(if half(at + 2) == 0xFFFF { RECORDS + 2 } else { at + 2 }) as usize,
            ascii: Box::new([0; 128]),
            inner: u128::from_le_bytes(DATA[at + 8..at + 24].try_into().unwrap()),
            quick: 0,
            flat: false,
            variable: 0,
            reorder: (!ranges.is_empty()).then(|| Box::new(Reorder::new(&ranges))),
        };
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
        c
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
    pub(super) fn code(&self, c: u32) -> u32 {
        match self.top.as_ref().map_or(FALLBACK, |t| lookup(t, c)) {
            FALLBACK => lookup(&ROOT, c),
            v => v,
        }
    }
    #[inline]
    pub(super) fn code_of(&self, c: char) -> u32 {
        if (c as u32) < 128 { self.ascii[c as usize] } else { self.code(c as u32) }
    }
    #[inline]
    pub(super) fn reordered(&self, p: u32) -> u32 {
        self.reorder.as_ref().map_or(p, |r| r.apply(p))
    }
}
pub(super) const VERSION: &str = "57.1";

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

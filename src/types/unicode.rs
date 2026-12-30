//! Character data for regular expressions: properties, scripts and case, unpacked from unicode.bin when a pattern asks.
//! tools/unicode.mjs makes that file and describes it. A set of characters is the sorted list of points where membership flips.
use std::sync::OnceLock;

static DATA: &[u8] = include_bytes!("unicode.bin");
const UNIONS: [&[u8]; 8] = [&[0, 1, 2, 3, 29], &[4, 5, 6, 7, 8], &[9, 10, 11], &[12, 13, 14], &[15, 16, 17, 18, 19, 20, 21], &[22, 23, 24, 25], &[26, 27, 28], &[4, 7, 8]];
const SCRIPTS: usize = 38;
const EXTENDED: usize = SCRIPTS + 162;
const PROPS: usize = EXTENDED + 162;
const BIDI: usize = PROPS + 52;
const BREAKS: usize = BIDI + 23;
pub const LETTER: usize = 31;
const NUMBER: usize = 33;
pub const DIGIT: usize = 12;
pub const LOWER: usize = 4;
pub const UPPER: usize = 8;
pub const CONTROL: usize = 0;
pub type Points = Vec<u32>;

fn part(i: usize) -> &'static [u8] {
    let at = |i: usize| crate::types::bson::rd32(&DATA[i * 4..]) as usize;
    &DATA[if i == 0 { 16 } else { at(i - 1) }..at(i)]
}
fn num(p: &mut &[u8]) -> u32 {
    let (mut n, mut shift) = (0, 0);
    loop {
        let b = p[0];
        *p = &p[1..];
        n |= (b as u32 & 127) << shift;
        shift += 7;
        if b < 128 {
            return n;
        }
    }
}
/// Characters in exactly one of two sets.
pub fn xor(a: &[u32], b: &[u32]) -> Points {
    let (mut o, mut i, mut j) = (Vec::with_capacity(a.len() + b.len()), 0, 0);
    while i < a.len() || j < b.len() {
        match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) if x == y => (i, j) = (i + 1, j + 1),
            (Some(&x), y) if y.is_none_or(|&y| x < y) => (o.push(x), i += 1).1,
            _ => (o.push(b[j]), j += 1).1,
        }
    }
    o
}
/// Characters in either set.
pub fn or(a: &[u32], b: &[u32]) -> Points {
    let (mut o, mut i, mut j) = (Vec::with_capacity(a.len() + b.len()), 0, 0);
    while i < a.len() || j < b.len() {
        let c = a.get(i).copied().unwrap_or(u32::MAX).min(b.get(j).copied().unwrap_or(u32::MAX));
        let was = i & 1 == 1 || j & 1 == 1;
        i += (a.get(i) == Some(&c)) as usize;
        j += (b.get(j) == Some(&c)) as usize;
        if was != (i & 1 == 1 || j & 1 == 1) {
            o.push(c);
        }
    }
    o
}
pub fn has(s: &[u32], c: u32) -> bool {
    s.partition_point(|&p| p <= c) & 1 == 1
}
/// Reads set `id`, numbered as in tools/unicode.mjs.
pub fn set(id: usize) -> Points {
    let one = [id as u8];
    if id < SCRIPTS {
        let want = if id < 30 { &one[..] } else { UNIONS[id - 30] };
        let (mut p, mut c, mut on, mut o) = (part(0), 0, false, vec![]);
        while !p.is_empty() {
            let n = num(&mut p);
            let is = want.contains(&((n & 31) as u8));
            if is != on {
                o.push(c);
                on = is;
            }
            c += n >> 5;
        }
        return o;
    }
    let mut p = part(1);
    for _ in SCRIPTS..id {
        let n = num(&mut p) as usize;
        p = &p[n..];
    }
    let n = num(&mut p) as usize;
    let mut p = &p[..n];
    let bases: Vec<usize> = (0..num(&mut p)).map(|_| num(&mut p) as usize).collect();
    let (mut o, mut c) = (vec![], 0);
    while !p.is_empty() {
        c += num(&mut p);
        o.push(c);
    }
    bases.into_iter().fold(o, |o, b| xor(&o, &set(b)))
}
/// What \X looks at: control, extend, prepend, spacing mark, L, V, T, pictographs, regional indicators.
pub fn breaks() -> &'static [Points; 9] {
    static B: OnceLock<[Points; 9]> = OnceLock::new();
    B.get_or_init(|| [0, 1, 2, 3, 4, 5, 6].map(|i| set(BREAKS + i)).into_iter().chain([set(PROPS + 30), set(PROPS + 45)]).collect::<Vec<_>>().try_into().unwrap())
}
/// The set a name in \p{} stands for. The name is in lower case, without spaces, hyphens and underscores.
pub fn property(name: &str) -> Option<Points> {
    let (kind, name) = match name.split_once([':', '=']) {
        None => ("", name),
        Some(("bc" | "bidiclass", n)) => ("bidi", n),
        Some(("sc" | "script", n)) => ("sc", n),
        Some(("scx" | "scriptextensions", n)) => ("scx", n),
        Some(_) => return None,
    };
    let find = |line: usize, name: &str| std::str::from_utf8(part(2)).unwrap().split('\n').nth(line)?.split(';').position(|e| e.split(',').any(|n| n == name));
    if kind.starts_with("sc") {
        return find(1, name).map(|i| set(i + if kind == "sc" { SCRIPTS } else { EXTENDED }));
    }
    let bidi = |n| find(3, n).map(|i| set(BIDI + i));
    if kind == "bidi" {
        return bidi(name);
    }
    let space = || or(&[9, 14, 32, 33, 0x85, 0x86, 0x180E, 0x180F], &set(36));
    Some(match name {
        "any" => vec![0],
        "xan" => word(false),
        "xwd" => word(true),
        "xsp" | "xps" => space(),
        "xuc" => vec![0x24, 0x25, 0x40, 0x41, 0x60, 0x61, 0xA0, 0xD800, 0xE000],
        _ => match (find(0, name), find(1, name), find(2, name)) {
            (Some(i), ..) => set(i),
            (_, Some(i), _) => set(EXTENDED + i),
            (.., Some(i)) => set(PROPS + i),
            _ => return bidi(name.strip_prefix("bidi")?),
        },
    })
}
/// Each script's characters, and the same with those that it shares with other scripts. In the order of `script_id`.
pub fn scripts() -> impl Iterator<Item = (Points, Points)> {
    (0..EXTENDED - SCRIPTS).map(|i| (set(SCRIPTS + i), set(EXTENDED + i)))
}
pub fn script_id(name: &str) -> Option<usize> {
    std::str::from_utf8(part(2)).unwrap().split('\n').nth(1)?.split(';').position(|e| e.split(',').any(|n| n == name))
}
/// Letters and digits, and the underscore if asked.
pub fn word(underscore: bool) -> Points {
    let w = or(&set(LETTER), &set(NUMBER));
    if underscore { or(&w, &[95, 96]) } else { w }
}

/// The same with the underscore, for tests of single characters.
pub fn words() -> &'static Points {
    static W: OnceLock<Points> = OnceLock::new();
    W.get_or_init(|| word(true))
}

/// Pairs of a character's folded form and the character, forms themselves included: in order, and by character.
struct Folds(Vec<(u32, u32)>, Vec<(u32, u32)>);
fn folds() -> &'static Folds {
    static F: OnceLock<Folds> = OnceLock::new();
    F.get_or_init(|| {
        let (mut p, mut c, mut o) = (part(3), 0, Vec::with_capacity(3000));
        while !p.is_empty() {
            c += num(&mut p);
            let (n, d) = (num(&mut p), num(&mut p));
            for i in 0..n >> 1 {
                c += if i > 0 { (n & 1) + 1 } else { 0 };
                let f = c.wrapping_add((d >> 1) ^ (d & 1).wrapping_neg());
                o.extend([(f, c), (f, f)]);
            }
        }
        o.sort_unstable();
        o.dedup();
        let mut by: Vec<(u32, u32)> = o.iter().map(|x| (x.1, x.0)).collect();
        by.sort_unstable();
        Folds(o, by)
    })
}
fn folded(c: u32) -> Option<u32> {
    let by = &folds().1;
    by.binary_search_by_key(&c, |x| x.0).ok().map(|i| by[i].1)
}
/// The character that stands for all that differ from c in case only.
pub fn fold(c: char) -> char {
    if c.is_ascii() { c.to_ascii_lowercase() } else { folded(c as u32).and_then(char::from_u32).unwrap_or(c) }
}
/// Is there another character that differs from c in case only?
pub fn has_case(c: char) -> bool {
    if c.is_ascii() { c.is_ascii_alphabetic() } else { folded(c as u32).is_some() }
}
/// A character with those that differ from it in case only.
pub fn cases(c: char) -> Points {
    if c.is_ascii() {
        return caseless(&[c as u32, c as u32 + 1]);
    }
    let Some(f) = folded(c as u32) else { return vec![c as u32, c as u32 + 1] };
    let by = &folds().0;
    join(by[by.partition_point(|x| x.0 < f)..].iter().take_while(|x| x.0 == f).map(|x| x.1))
}
/// The set of some characters, which come in order.
fn join(v: impl Iterator<Item = u32>) -> Points {
    let mut o: Points = vec![];
    for c in v {
        if o.last() == Some(&c) { *o.last_mut().unwrap() += 1 } else { o.extend([c, c + 1]) }
    }
    o
}
/// Adds to a set whatever differs from its members in case only.
pub fn caseless(s: &[u32]) -> Points {
    let mut more = vec![];
    if s.last().is_none_or(|&e| e <= 128) && s.len() & 1 == 0 {
        // ASCII only, so the table can stay packed
        for c in b'a'..=b'z' {
            let (l, u) = (c as u32, c as u32 - 32);
            if has(s, l) || has(s, u) {
                more.extend([l, u]);
                more.extend([(b'k', 0x212A), (b's', 0x17F)].iter().filter(|x| x.0 == c).map(|x| x.1));
            }
        }
    } else {
        for class in folds().0.chunk_by(|a, b| a.0 == b.0) {
            if class.iter().any(|f| has(s, f.1)) {
                more.extend(class.iter().map(|f| f.1));
            }
        }
    }
    more.sort_unstable();
    or(s, &join(more.into_iter()))
}

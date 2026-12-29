//! English by hand, as most text is in English: the same as the rules of english.sbl for words in ASCII, only faster.
type Pairs = &'static [(&'static [u8], &'static [u8])];

const fn set(s: &[u8]) -> u128 {
    let (mut m, mut i) = (0, 0);
    while i < s.len() {
        m |= 1 << s[i];
        i += 1;
    }
    m
}
const V: u128 = set(b"aeiouy");
const V_WXY: u128 = set(b"aeiouywxY");
const BEFORE_LI: u128 = set(b"cdeghkmnrt");
fn is(set: u128, b: u8) -> bool {
    set >> b & 1 == 1
}

/// Whole words with stems of their own.
fn special(p: &[u8]) -> Option<&'static [u8]> {
    if !(3..=6).contains(&p.len()) || !is(set(b"abcdeghilnostu"), p[0]) {
        return None;
    }
    Some(match p {
        b"skis" => b"ski",
        b"skies" => b"sky",
        b"dying" => b"die",
        b"lying" => b"lie",
        b"tying" => b"tie",
        b"idly" => b"idl",
        b"gently" => b"gentl",
        b"ugly" => b"ugli",
        b"early" => b"earli",
        b"only" => b"onli",
        b"singly" => b"singl",
        b"sky" => b"sky",
        b"news" => b"news",
        b"howe" => b"howe",
        b"atlas" => b"atlas",
        b"cosmos" => b"cosmos",
        b"bias" => b"bias",
        b"andes" => b"andes",
        _ => return None,
    })
}
/// The place behind the first letter outside the set V that follows one inside it.
fn region(p: &[u8], from: usize) -> usize {
    let Some(v) = p[from..].iter().position(|&b| is(V, b)) else { return p.len() };
    let v = from + v + 1;
    p[v..].iter().position(|&b| !is(V, b)).map_or(p.len(), |i| v + i + 1)
}
/// Does p end in a short syllable?
fn short(p: &[u8]) -> bool {
    match *p {
        [.., a, b, c] if !is(V_WXY, c) && is(V, b) && !is(V, a) => true,
        [b, c] => !is(V, c) && is(V, b),
        _ => false,
    }
}
fn longest(p: &[u8], list: Pairs) -> Option<(usize, &'static [u8])> {
    list.iter().find(|x| p.ends_with(x.0)).map(|x| (p.len() - x.0.len(), x.1))
}
fn end(p: &mut Vec<u8>, at: usize, s: &[u8]) {
    p.truncate(at);
    p.extend_from_slice(s);
}

/// Cuts p, all ASCII, to its stem.
pub fn stem(p: &mut Vec<u8>) {
    if let Some(s) = special(p) {
        return end(p, 0, s);
    }
    if p.len() < 3 {
        return;
    }
    if p[0] == b'\'' {
        p.remove(0);
    }
    // a y that is no vowel is Y for now
    let mut found = p[0] == b'y';
    if found {
        p[0] = b'Y';
    }
    for i in 1..p.len() {
        if p[i] == b'y' && is(V, p[i - 1]) {
            (p[i], found) = (b'Y', true);
        }
    }
    let p1 = [&b"gener"[..], b"commun", b"arsen"].iter().find(|x| p.starts_with(x)).map_or_else(|| region(p, 0), |x| x.len());
    let p2 = region(p, p1);
    plural(p);
    if !matches!(&p[..], b"inning" | b"outing" | b"canning" | b"herring" | b"earring" | b"proceed" | b"exceed" | b"succeed") {
        past(p, p1);
        if let [_, .., b, c @ (b'y' | b'Y')] = &mut p[..]
            && !is(V, *b)
        {
            *c = b'i';
        }
        derived(p, p1);
        derived_more(p, p1, p2);
        ending(p, p2);
        last(p, p1, p2);
    }
    if found {
        p.iter_mut().filter(|b| **b == b'Y').for_each(|b| *b = b'y');
    }
}
/// Step 1a.
fn plural(p: &mut Vec<u8>) {
    if let Some((at, _)) = longest(p, &[(b"'s'", b""), (b"'s", b""), (b"'", b"")]) {
        p.truncate(at);
    }
    let n = p.len();
    if p.ends_with(b"sses") {
        p.truncate(n - 2);
    } else if p.ends_with(b"ied") || p.ends_with(b"ies") {
        p.truncate(if n >= 5 { n - 2 } else { n - 1 });
    } else if n > 2 && p[n - 1] == b's' && !matches!(p[n - 2], b'u' | b's') && p[..n - 2].iter().any(|&b| is(V, b)) {
        p.truncate(n - 1);
    }
}
/// Step 1b.
fn past(p: &mut Vec<u8>, p1: usize) {
    let list: Pairs = match p.last() {
        Some(b'd') => &[(b"eed", b"ee"), (b"ed", b"")],
        Some(b'g') => &[(b"ing", b"")],
        Some(b'y') => &[(b"eedly", b"ee"), (b"ingly", b""), (b"edly", b"")],
        _ => return,
    };
    let Some((at, s)) = longest(p, list) else { return };
    if !s.is_empty() {
        if at >= p1 {
            end(p, at, s);
        }
        return;
    }
    if !p[..at].iter().any(|&b| is(V, b)) {
        return;
    }
    p.truncate(at);
    match p[..] {
        [.., b'a', b't'] | [.., b'b', b'l'] | [.., b'i', b'z'] => p.push(b'e'),
        [.., a, b] if a == b && is(set(b"bdfgmnprt"), a) => p.truncate(at - 1),
        _ if at == p1 && short(p) => p.push(b'e'),
        _ => {}
    }
}
/// Step 2.
fn derived(p: &mut Vec<u8>, p1: usize) {
    let [.., b, c] = p[..] else { return };
    let list: Pairs = match (b, c) {
        (b'a', b'l') => &[(b"ational", b"ate"), (b"tional", b"tion")],
        (b'c', b'i') => &[(b"enci", b"ence"), (b"anci", b"ance")],
        (b'l', b'i') => &[(b"entli", b"ent"), (b"ousli", b"ous"), (b"fulli", b"ful"), (b"lessli", b"less"), (b"abli", b"able"), (b"alli", b"al"), (b"bli", b"ble"), (b"li", b"")],
        (b'e', b'r') => &[(b"izer", b"ize")],
        (b'o', b'n') => &[(b"ization", b"ize"), (b"ation", b"ate")],
        (b'o', b'r') => &[(b"ator", b"ate")],
        (b's', b'm') => &[(b"alism", b"al")],
        (b't', b'i') => &[(b"biliti", b"ble"), (b"aliti", b"al"), (b"iviti", b"ive")],
        (b's', b's') => &[(b"fulness", b"ful"), (b"ousness", b"ous"), (b"iveness", b"ive")],
        (b'g', b'i') => &[(b"ogi", b"og")],
        _ => return,
    };
    if let Some((at, s)) = longest(p, list)
        && at >= p1
        && match s {
            b"og" => at > 0 && p[at - 1] == b'l',
            b"" => at > 0 && is(BEFORE_LI, p[at - 1]),
            _ => true,
        }
    {
        end(p, at, s);
    }
}
/// Step 3.
fn derived_more(p: &mut Vec<u8>, p1: usize, p2: usize) {
    let list: Pairs = match p.last() {
        Some(b'l') => &[(b"ational", b"ate"), (b"tional", b"tion"), (b"ical", b"ic"), (b"ful", b"")],
        Some(b'e') => &[(b"alize", b"al"), (b"icate", b"ic"), (b"ative", b"")],
        Some(b'i') => &[(b"iciti", b"ic")],
        Some(b's') => &[(b"ness", b"")],
        _ => return,
    };
    if let Some((at, s)) = longest(p, list)
        && at >= if p.ends_with(b"ative") { p1.max(p2) } else { p1 }
    {
        end(p, at, s);
    }
}
/// Step 4.
fn ending(p: &mut Vec<u8>, p2: usize) {
    let [.., b, c] = p[..] else { return };
    let list: &[&[u8]] = match (b, c) {
        (b'a', b'l') => &[b"al"],
        (b'c', b'e') => &[b"ance", b"ence"],
        (b'e', b'r') => &[b"er"],
        (b'i', b'c') => &[b"ic"],
        (b'l', b'e') => &[b"able", b"ible"],
        (b'n', b't') => &[b"ement", b"ment", b"ant", b"ent"],
        (b's', b'm') => &[b"ism"],
        (b't', b'e') => &[b"ate"],
        (b't', b'i') => &[b"iti"],
        (b'u', b's') => &[b"ous"],
        (b'v', b'e') => &[b"ive"],
        (b'z', b'e') => &[b"ize"],
        (b'o', b'n') if p.ends_with(b"sion") || p.ends_with(b"tion") => &[b"ion"],
        _ => return,
    };
    if let Some(s) = list.iter().find(|s| p.ends_with(s))
        && p.len() - s.len() >= p2
    {
        p.truncate(p.len() - s.len());
    }
}
/// Step 5.
fn last(p: &mut Vec<u8>, p1: usize, p2: usize) {
    let Some(at) = p.len().checked_sub(1) else { return };
    if match p[at] {
        b'e' => at >= p2 || at >= p1 && !short(&p[..at]),
        b'l' => at >= p2 && at > 0 && p[at - 1] == b'l',
        _ => false,
    } {
        p.truncate(at);
    }
}

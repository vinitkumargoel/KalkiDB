//! Characters taken apart, and marks in their canonical order.
use std::borrow::Cow;
use super::{DATA, DECOMPS, NORM, classes, lookup};

/// Appends c's full canonical decomposition.
pub(super) fn decompose(c: char, o: &mut Vec<char>) {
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
pub(super) fn decomposed(s: &str) -> Vec<char> {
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
pub(super) fn ordered(s: &str) -> Cow<'_, str> {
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

//! Finds text in text.
use crate::base::sys;
use crate::types::bson::memchr;

/// Where `s` is first found in `t`. Looks for the byte of `s` that is likely the rarest, which skips most of the text at
/// once; where that one turns out to be common, the system's search does the rest without ever becoming slow.
pub fn find(t: &[u8], s: &[u8]) -> Option<usize> {
    let common = |b: u8| match b {
        b' ' | b'a' | b'e' | b'i' | b'n' | b'o' | b'r' | b's' | b't' => 3,
        b'j' | b'k' | b'q' | b'v' | b'w' | b'x' | b'y' | b'z' | b'A'..=b'Z' => 0,
        b'a'..=b'z' | b'0'..=b'9' | 128.. => 2,
        _ => 1,
    };
    let at = match s.len() {
        0 => return Some(0),
        1 => return memchr(s[0], t),
        n => (0..n.min(16)).min_by_key(|&i| common(s[i]))?,
    };
    let (mut i, mut wrong) = (at, 0);
    while let Some(n) = memchr(s[at], t.get(i..)?) {
        let begin = i + n - at;
        if t[begin..].starts_with(s) {
            return Some(begin);
        }
        i += n + 1;
        wrong += 1;
        if wrong * 32 > i {
            let rest = &t[begin + 1..];
            return sys::find_bytes(rest, s).map(|i| begin + 1 + i);
        }
    }
    None
}

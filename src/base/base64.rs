//! Bytes as letters, in base64.

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
/// The form for URLs has two other characters, and nothing to fill the last group.
pub fn put_base64(b: &[u8], url: bool, o: &mut Vec<u8>) {
    let letter = |x: u32| match LETTERS[(x & 63) as usize] {
        b'+' if url => b'-',
        b'/' if url => b'_',
        c => c,
    };
    o.reserve(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let x = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        let mut four = [letter(x >> 18), letter(x >> 12), letter(x >> 6), letter(x)];
        four[c.len() + 1..].fill(b'=');
        o.extend_from_slice(if url { &four[..c.len() + 1] } else { &four });
    }
}
pub fn read_base64(s: &[u8], url: bool, o: &mut Vec<u8>) -> Result<(), &'static str> {
    const WRONG: &str = "Invalid base64 character";
    // only the form for URLs may leave out what fills the last group
    if s.len() % 4 == 1 || !url && s.len() % 4 > 0 {
        return Err("invalid base64");
    }
    let value = |c: u8| match c {
        b'A'..=b'Z' => Ok(c - b'A'),
        b'a'..=b'z' => Ok(c - b'a' + 26),
        b'0'..=b'9' => Ok(c - b'0' + 52),
        b'+' if !url => Ok(62),
        b'/' if !url => Ok(63),
        b'-' if url => Ok(62),
        b'_' if url => Ok(63),
        _ => Err(WRONG),
    };
    let fill = s.iter().rev().take(2).take_while(|c| **c == b'=').count();
    let s = &s[..s.len() - fill];
    if s.len() % 4 == 1 || fill > 0 && s.len() % 4 == 0 {
        return Err(WRONG);
    }
    o.reserve(s.len() / 4 * 3 + 2);
    for c in s.chunks(4) {
        let mut x = 0;
        for i in 0..4 {
            x = x << 6 | c.get(i).map_or(Ok(0), |c| value(*c))? as u32;
        }
        o.extend_from_slice(&x.to_be_bytes()[1..c.len()]);
    }
    Ok(())
}
pub fn base64(p: &[u8]) -> String {
    let mut o = Vec::new();
    put_base64(p, false, &mut o);
    o.into_iter().map(char::from).collect()
}
/// Takes missing and excess padding, as stored credentials and other clients' messages may have it: unlike read_base64().
pub fn unbase64(s: &str) -> Option<Vec<u8>> {
    let mut o = vec![];
    let (mut x, mut n) = (0u32, 0);
    for b in s.trim_end_matches('=').bytes() {
        x = x << 6 | LETTERS.iter().position(|&c| c == b)? as u32;
        n += 6;
        if n >= 8 {
            n -= 8;
            o.push((x >> n) as u8);
        }
    }
    Some(o)
}

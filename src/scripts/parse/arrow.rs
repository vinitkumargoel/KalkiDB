//! Tells from the text ahead whether parentheses are the parameters of an arrow function.
use crate::scripts::parse::lex::{comment, space};

/// The text past blanks and comments.
pub(super) fn past(mut s: &str) -> &str {
    loop {
        s = s.trim_start_matches(space);
        match comment(s) {
            0 => return s,
            n => s = &s[n..],
        }
    }
}
/// Does an arrow follow the parentheses this starts with? Parentheses in comments, strings and patterns don't count.
/// `more` is asked for leave to go on, so that a long script stays within its time.
pub(super) fn arrow_after(s: &str, mut more: impl FnMut(usize) -> bool) -> bool {
    let b = s.as_bytes();
    let (mut depth, mut i, mut before, mut asked) = (0, 0, b' ', 0);
    // Where each of " ' ` / and /* was last looked for in vain: up to there it is not looked for again, or many that
    // open and never close would each be read to the end.
    let mut open = [0; 5];
    while i < b.len() {
        if i >= asked {
            if !more(512) {
                return false;
            }
            asked = i + 4096;
        }
        let block = b[i..].starts_with(b"/*");
        let n = if block && i < open[4] { 0 } else { comment(s.get(i..).unwrap_or("")) };
        if n > 0 {
            i += n;
            continue;
        }
        if block {
            open[4] = b.len();
        }
        match b[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return past(&s[i + 1..]).starts_with("=>");
                }
            }
            // a slash where a value is wanted starts a pattern
            q @ (b'"' | b'\'' | b'`' | b'/') if q != b'/' || matches!(before, b'(' | b',' | b'=' | b':' | b'[' | b'?' | b'&' | b'|' | b'!') => {
                let k = match q {
                    b'"' => 0,
                    b'\'' => 1,
                    b'`' => 2,
                    _ => 3,
                };
                if i >= open[k] {
                    match closing(b, i, q) {
                        Ok(end) => i = end,
                        Err(end) => open[k] = end,
                    }
                }
            }
            _ => {}
        }
        if let Some(c) = b.get(i).filter(|c| !c.is_ascii_whitespace()) {
            before = *c;
        }
        i += 1;
    }
    false
}
/// Where the string or pattern that opens at `i` closes, or else how far it was read in vain.
fn closing(b: &[u8], i: usize, q: u8) -> Result<usize, usize> {
    let (mut j, mut class) = (i + 1, false);
    while j < b.len() {
        match b[j] {
            b'\\' => j += 1,
            b'[' if q == b'/' => class = true,
            b']' => class = false,
            b'\n' | b'\r' if q != b'`' => return Err(j),
            c if c == q && !class => return Ok(j),
            _ => {}
        }
        j += 1;
    }
    Err(b.len())
}

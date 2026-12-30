//! The little XML that S3 has: writing answers, and reading what programs send.
use crate::doors::web_server::{Answer, answer};

/// Text for between two tags. What XML can't have, a control character, becomes a question mark: lists send keys with `encoding-type=url`.
pub fn escaped(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\r' => o.push_str("&#13;"),
            '\t' | '\n' => o.push(c),
            c if c < ' ' => o.push('?'),
            c => o.push(c),
        }
    }
    o
}
/// An element with text in it.
pub fn put(o: &mut String, name: &str, text: &str) {
    o.push_str(&format!("<{name}>{}</{name}>", escaped(text)));
}
/// A whole answer. `name`: that of the outermost element.
pub fn page(name: &str, inside: &str) -> Answer {
    answer("application/xml", format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{name} xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{inside}</{name}>").into())
}

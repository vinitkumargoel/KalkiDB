//! The little XML that S3 has: writing answers, and reading what programs send.
use super::Call;
use super::incoming::Incoming;
use super::no::{No, busy, no};
use crate::doors::web_server::{Answer, Method, answer};
use crate::base::sys;
use std::io::Read;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering::*};

/// Can this stand in XML as it is? A name of a file can have others.
pub fn fits(c: char) -> bool {
    !matches!(c, '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}')
}
/// Text for between two tags. What XML can't have is written as its number, as S3 does it: many readers of XML refuse that, but none takes the
/// name for that of another file. Programs that can have such names ask for lists with `encoding-type=url`.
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
            c if !fits(c) => o.push_str(&format!("&#{};", c as u32)),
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

// ---- reading ----

/// What a program may send as XML: a list of 10,000 parts has about 1 MB, one of 1,000 keys with 1,024 bytes each up to 6 MB.
const MOST: u64 = 8 << 20;
/// A thousand rules for old files.
const MOST_RULES: u64 = 2 << 20;
/// All other settings.
const MOST_SETTING: u64 = 256 << 10;
/// What only reads needs no body. Some programs send an empty one.
const MOST_TO_READ: u64 = 64 << 10;
fn most(c: &Call) -> u64 {
    match c.r.method {
        Method::Get | Method::Head => MOST_TO_READ,
        Method::Post => MOST,
        _ if c.about == "lifecycle" => MOST_RULES,
        _ => MOST_SETTING,
    }
}

pub fn malformed() -> No {
    no("400 Bad Request", "MalformedXML", "The XML in this request can't be read, or is not what this kind of request has.")
}
/// The bodies that are in memory now, but for the first bytes of each.
static HELD: AtomicU64 = AtomicU64::new(0);
/// All together may have so much: a part of the memory of this machine.
static MOST_HELD: LazyLock<u64> = LazyLock::new(|| (sys::memory() / 32).clamp(32 << 20, 256 << 20));
/// The room of one of them.
struct Share(u64);
impl Share {
    /// One that has so many bytes now. (Small ones take none, so that large ones can't keep them out.)
    fn grow(&mut self, len: usize) -> bool {
        let more = (len as u64).saturating_sub(MOST_TO_READ).saturating_sub(self.0);
        self.0 += more;
        more == 0 || HELD.fetch_add(more, Relaxed) + more <= *MOST_HELD
    }
}
impl Drop for Share {
    fn drop(&mut self) {
        HELD.fetch_sub(self.0, Relaxed);
    }
}
/// The body of a request as text.
pub struct Text(String, #[allow(unused)] Share);
impl std::ops::Deref for Text {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}
/// The body of a request as text, once it has been compared with what the sender says of it.
pub fn body(c: &mut Call) -> Result<Text, No> {
    let most = most(c);
    let large = || no("400 Bad Request", "MaxMessageLengthExceeded", "The XML in this request is too long.");
    if Incoming::len(c.r, &c.signed).is_some_and(|n| n > most) {
        return Err(large());
    }
    let mut from = Incoming::new(c.v, c.r, &c.signed)?;
    let (mut b, mut share, mut part) = (vec![], Share(0), vec![0; 16 << 10]);
    loop {
        let n = from.read(&mut part)?;
        if n == 0 {
            break;
        }
        // (as much as has come, not as was announced)
        if !share.grow(b.len() + n) {
            return Err(busy());
        }
        b.extend_from_slice(&part[..n]);
        if b.len() as u64 > most {
            return Err(large());
        }
    }
    from.check()?;
    c.v.stay(!c.r.closes);
    // (what is no XML could name another file than its sender means)
    String::from_utf8(b).ok().filter(|s| s.chars().all(fits)).map(|s| Text(s, share)).ok_or_else(malformed)
}
/// What is between the tags of each element with this name, in order, as it stands there: ask again for the elements inside, and take
/// text through unescaped(). Prefixes of names and attributes mean nothing to us. One inside another of the same name is a part of it.
/// An element that doesn't end is left out. There are no entities of a document's own, so nothing can grow or be fetched.
pub fn all<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let (mut found, mut i, mut depth, mut start) = (vec![], 0, 0, 0);
    while let Some(at) = xml[i..].find('<').map(|n| i + n) {
        let rest = &xml[at..];
        let end = ["<!--", "<![CDATA[", "<?"].iter().zip(["-->", "]]>", "?>"]).find(|(b, _)| rest.starts_with(**b)).map_or(">", |(_, e)| e);
        // (an attribute with > in it is not written by any program for S3)
        let Some(n) = rest.find(end) else { break };
        i = at + n + end.len();
        let Some(tag) = rest[1..n].split_ascii_whitespace().next().filter(|_| end == ">") else { continue };
        let (closes, tag) = tag.strip_prefix('/').map_or((false, tag), |t| (true, t));
        let tag = tag.trim_end_matches('/');
        if tag.rsplit(':').next() != Some(name) {
            continue;
        }
        if closes {
            if depth == 1 {
                found.push(&xml[start..at]);
            }
            depth = i32::max(depth - 1, 0);
        } else if !rest[..n].ends_with('/') {
            depth += 1;
            if depth == 1 {
                start = i;
            }
        } else if depth == 0 {
            found.push("");
        }
    }
    found
}
/// The text of the first element with this name. None: there is none, or it is no text.
pub fn text(xml: &str, name: &str) -> Option<String> {
    unescaped(all(xml, name).first()?)
}
/// The text that XML stands for. None: it has elements, or an entity that XML itself doesn't have.
pub fn unescaped(s: &str) -> Option<String> {
    let (mut o, mut s) = (String::with_capacity(s.len()), s);
    while let Some(i) = s.find(['&', '<']) {
        o.push_str(&s[..i]);
        s = &s[i..];
        if let Some(t) = s.strip_prefix("<![CDATA[") {
            let (t, rest) = t.split_once("]]>")?;
            o.push_str(t);
            s = rest;
            continue;
        }
        let (name, rest) = s.strip_prefix('&')?.split_once(';')?;
        let code = |n: &str, base| u32::from_str_radix(n, base).ok().and_then(char::from_u32);
        o.push(match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            n => n.strip_prefix("#x").map_or_else(|| code(n.strip_prefix('#')?, 10), |n| code(n, 16))?,
        });
        s = rest;
    }
    o.push_str(s);
    Some(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn elements() {
        let x = "<?xml version=\"1.0\"?><!-- <Key>no</Key> --><Delete xmlns=\"http://a/\"><Object><Key>a&amp;b</Key></Object><s:Object ><Key/></s:Object>\
            <Object><Key><![CDATA[</Key>]]></Key></Object><Keys>x</Keys><Quiet>true</Quiet><Object><Key>open";
        let all_of: Vec<_> = all(x, "Object").iter().map(|o| text(o, "Key").unwrap()).collect();
        assert_eq!(all_of, ["a&b", "", "</Key>"]);
        assert_eq!(text(x, "Quiet").as_deref(), Some("true"));
        assert_eq!(all("<a>1<a>2</a>3</a><a>4</a></a>", "a"), ["1<a>2</a>3", "4"]);
        for broken in ["", "<", "<a", "</a>", "<a>", "<>", "< >", "</", "<//>", "<!--", "ü<ü", "<a><!-- </a>"] {
            assert!(all(broken, "a").is_empty(), "{broken}");
        }
    }
    #[test]
    fn text_comes_back() {
        for t in ["", "a b", "<&>\"'\r\n\t", "ü😀]]>"] {
            assert_eq!(unescaped(&escaped(t)).as_deref(), Some(t));
        }
        // what XML can't have keeps apart
        assert_eq!(escaped("a\u{1}b\u{ffff}?"), "a&#1;b&#65535;?");
        assert_eq!(unescaped(&escaped("a\u{1}b\u{fffe}")).as_deref(), Some("a\u{1}b\u{fffe}"));
        assert_eq!(unescaped("&#252;&#xFC;&apos;").as_deref(), Some("üü'"));
        for broken in ["&", "&amp", "&x;", "&#;", "&#xD800;", "&#99999999999;", "<b/>", "<![CDATA["] {
            assert_eq!(unescaped(broken), None, "{broken}");
        }
    }
}

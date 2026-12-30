//! What a request makes its answer depend on: the file that is there now, and which part of it is wanted.
use super::dates;
use super::no::{No, invalid, no, not_here};
use crate::doors::files::Card;
use crate::doors::web_server::Request;
use crate::types::bson::*;

/// How a file has to be for a request to be carried out, by the headers with one beginning: "if-", or for the source of a copy
/// "x-amz-copy-source-if-".
pub struct Conditions<'a> {
    fits: Option<&'a str>,
    fits_not: Option<&'a str>,
    /// In seconds.
    changed_since: Option<i64>,
    unchanged_since: Option<i64>,
}
#[derive(PartialEq, Debug)]
pub enum Verdict {
    Good,
    /// The sender has this file already.
    Known,
    /// The file is another one than the sender thinks.
    Other,
}
pub fn other() -> No {
    no("412 Precondition Failed", "PreconditionFailed", "The file is not as the conditions of this request want it.")
}
/// The tags in such a header. None: any will do. Programs leave the quotes away at times.
fn tags(list: &str) -> Option<Vec<&str>> {
    (list != "*").then(|| list.split(',').map(|t| t.trim()).map(|t| t.strip_prefix("W/").unwrap_or(t).trim_matches('"')).collect())
}
pub fn is_one(list: &str, etag: &str) -> bool {
    tags(list).is_none_or(|t| t.contains(&etag))
}
impl<'a> Conditions<'a> {
    pub fn of(r: &'a Request, beginning: &str) -> Conditions<'a> {
        let header = |name: &str| r.header(&format!("{beginning}{name}"));
        // (a time that can't be read is no condition)
        let time = |name: &str| header(name).and_then(dates::from_http).map(|ms| ms / 1000);
        Conditions { fits: header("match"), fits_not: header("none-match"), changed_since: time("modified-since"), unchanged_since: time("unmodified-since") }
    }
    /// In the order that RFC 9110 has in 13.2.2: a tag counts more than a time.
    pub fn look(&self, card: &Card) -> Verdict {
        let at = card.at.div_euclid(1000);
        let as_wanted = match (self.fits, self.unchanged_since) {
            (Some(list), _) => is_one(list, &card.etag),
            (None, Some(t)) => at <= t,
            _ => true,
        };
        let is_new = match (self.fits_not, self.changed_since) {
            (Some(list), _) => !is_one(list, &card.etag),
            (None, Some(t)) => at > t,
            _ => true,
        };
        match (as_wanted, is_new) {
            (false, _) => Verdict::Other,
            (_, false) => Verdict::Known,
            _ => Verdict::Good,
        }
    }
}

/// What has to be there for a file to be stored or deleted.
pub enum Before {
    /// Nothing or anything.
    Any,
    /// No file with this key.
    Nothing,
    /// One whose card has these fields.
    One(Vec<u8>),
}
impl Before {
    pub fn of(r: &Request) -> Result<Before, No> {
        if r.header("if-modified-since").or(r.header("if-unmodified-since")).is_some() {
            return Err(not_here("storing a file with a condition on its time"));
        }
        match (r.header("if-match"), r.header("if-none-match")) {
            (None, None) => Ok(Before::Any),
            (None, Some("*")) => Ok(Before::Nothing),
            (Some(list), None) => Ok(Before::One(Before::with_tag(list))),
            _ => Err(no("501 Not Implemented", "NotImplemented", "Files are stored with If-Match, or with If-None-Match: *.")),
        }
    }
    /// The fields of a card with one of these tags.
    pub fn with_tag(list: &str) -> Vec<u8> {
        doc(|o| match tags(list) {
            Some(t) => o.doc("e", &doc(|o| o.raw(ARRAY, b"$in", &V::array(t.into_iter().map(V::str)).b))),
            None => o.doc("n", &doc(|o| o.i64("$gte", 0))),
        })
    }
}
/// Is this card as a deletion wants it? The same as `only`, which has read time and size already.
pub fn is_only(card: &Card, tag: Option<&str>, time: Option<&str>, size: Option<&str>) -> bool {
    let at = time.and_then(|t| dates::from_http(t.trim()));
    let size = size.and_then(|n| n.trim().parse::<u64>().ok());
    tag.is_none_or(|t| is_one(t, &card.etag)) && at.is_none_or(|t| card.at.div_euclid(1000) == t.div_euclid(1000)) && size.is_none_or(|n| card.size == n)
}

/// What a file has to be for it to be deleted, as fields of its card: one of these tags, the second in which it was stored, and its size.
/// None: whatever it is.
pub fn only(tag: Option<&str>, time: Option<&str>, size: Option<&str>) -> Result<Option<Vec<u8>>, No> {
    let at = time.map(|t| dates::from_http(t.trim()).ok_or_else(|| invalid("The time that the file should have can't be read."))).transpose()?;
    let size = size.map(|n| n.trim().parse::<i64>().map_err(|_| invalid("The size that the file should have is no number."))).transpose()?;
    if tag.is_none() && at.is_none() && size.is_none() {
        return Ok(None);
    }
    Ok(Some(doc(|o| {
        let tag = tag.map(Before::with_tag).unwrap_or(EMPTY.to_vec());
        // (that of any tag asks for a size, which another one replaces)
        iter(&tag).filter(|e| e.key != b"n" || size.is_none()).for_each(|e| o.el(&e));
        if let Some(n) = size {
            o.i64("n", n);
        }
        if let Some(ms) = at {
            let second = doc(|o| {
                o.date("$gte", ms);
                o.date("$lt", ms + 1000);
            });
            o.doc("at", &second);
        }
    })))
}

/// Which bytes of a file are wanted.
#[derive(PartialEq, Debug)]
pub enum Part {
    All,
    /// from..to
    Some(u64, u64),
    /// The file has none of them.
    None,
}
/// Reads `bytes=0-99`, `bytes=100-` or `bytes=-100`. What is something else, or several of them, means the whole file.
pub fn range(header: &str, size: u64) -> Part {
    // (a number too large for us is larger than any file)
    let number = |s: &str| (!s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.parse().unwrap_or(u64::MAX));
    let Some((from, to)) = header.trim().strip_prefix("bytes=").and_then(|r| r.trim().split_once('-')) else { return Part::All };
    match (number(from), number(to)) {
        (None, Some(n)) if from.is_empty() && n > 0 && size > 0 => Part::Some(size - n.min(size), size),
        (None, Some(_)) if from.is_empty() => Part::None,
        (Some(a), b) if b.map_or(to.is_empty(), |b| a <= b) => {
            if a < size {
                Part::Some(a, b.map_or(size, |b| b.min(size - 1) + 1))
            } else {
                Part::None
            }
        }
        _ => Part::All,
    }
}
/// The part of a file that a request wants: some bytes, or one of the parts that it was uploaded in.
pub fn part(r: &Request, number: Option<&str>, card: &Card) -> Result<Part, No> {
    let wanted = r.header("range");
    let Some(n) = number else {
        // (whoever goes on with a file wants the rest of it only if it is still the same)
        let same = r.header("if-range").is_none_or(|v| v.trim_matches('"') == card.etag || dates::from_http(v).is_some_and(|ms| ms / 1000 == card.at.div_euclid(1000)));
        return Ok(wanted.filter(|_| same).map_or(Part::All, |w| range(w, card.size)));
    };
    if wanted.is_some() {
        return Err(no("400 Bad Request", "InvalidRequest", "Ask for a range or for a part, not for both."));
    }
    let n = n.parse::<usize>().ok().filter(|n| (1..=10_000).contains(n)).ok_or_else(|| invalid("A part has a number from 1 to 10000."))?;
    if n == 1 && card.pieces.len() < 2 {
        return Ok(if card.size == 0 { Part::All } else { Part::Some(0, card.size) });
    }
    let of = card.parts().and_then(|_| card.pieces.get(n - 1)).ok_or_else(|| no("416 Range Not Satisfiable", "InvalidPartNumber", "The file was not uploaded in so many parts."))?;
    let from = card.pieces[..n - 1].iter().map(|p| p.len).sum();
    Ok(Part::Some(from, from + of.len))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ranges() {
        for (h, size, part) in [
            ("bytes=0-0", 10, Part::Some(0, 1)),
            ("bytes=2-", 10, Part::Some(2, 10)),
            ("bytes=2-99999999999999999999999", 10, Part::Some(2, 10)),
            ("bytes=-3", 10, Part::Some(7, 10)),
            ("bytes=-30", 10, Part::Some(0, 10)),
            ("bytes=9-9", 10, Part::Some(9, 10)),
            ("bytes=10-", 10, Part::None),
            ("bytes=10-12", 10, Part::None),
            ("bytes=99999999999999999999999-", 10, Part::None),
            ("bytes=-0", 10, Part::None),
            ("bytes=0-", 0, Part::None),
            ("bytes=-1", 0, Part::None),
            ("bytes=3-2", 10, Part::All),
            ("bytes=0-1,3-4", 10, Part::All),
            ("bytes=-", 10, Part::All),
            ("bytes=a-", 10, Part::All),
            ("bytes=1-b", 10, Part::All),
            ("bytes=--1", 10, Part::All),
            ("bytes=+1-2", 10, Part::All),
            ("lines=1-2", 10, Part::All),
            ("", 10, Part::All),
        ] {
            assert_eq!(range(h, size), part, "{h}");
        }
    }
    #[test]
    fn conditions() {
        let card = Card { etag: "ab".into(), at: 1_369_353_600_900, ..Card::default() };
        let (now, before) = ("Fri, 24 May 2013 00:00:00 GMT", "Thu, 23 May 2013 00:00:00 GMT");
        let look = |h: &[(&str, &str)]| {
            let mut r = Request::default();
            r.headers = h.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
            Conditions::of(&r, "if-").look(&card)
        };
        for (h, v) in [
            (&[][..], Verdict::Good),
            (&[("if-match", "\"x\", \"ab\"")], Verdict::Good),
            (&[("if-match", "*")], Verdict::Good),
            (&[("if-match", "\"x\"")], Verdict::Other),
            (&[("if-none-match", "W/\"ab\"")], Verdict::Known),
            (&[("if-none-match", "ab")], Verdict::Known),
            (&[("if-none-match", "\"x\"")], Verdict::Good),
            (&[("if-modified-since", now)], Verdict::Known),
            (&[("if-modified-since", before)], Verdict::Good),
            (&[("if-modified-since", "yesterday")], Verdict::Good),
            (&[("if-unmodified-since", now)], Verdict::Good),
            (&[("if-unmodified-since", before)], Verdict::Other),
            (&[("if-match", "ab"), ("if-unmodified-since", before)], Verdict::Good),
            (&[("if-none-match", "x"), ("if-modified-since", now)], Verdict::Good),
            (&[("if-none-match", "ab"), ("if-unmodified-since", before)], Verdict::Other),
        ] {
            assert_eq!(look(h), v, "{h:?}");
        }
    }
}

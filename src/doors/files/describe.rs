//! Changes what is known of a file and leaves its content where it is: its type, headers, own words and tags.
use super::{Card, Files, OBJECTS, locks, place_if, tags};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::types::bson::*;

/// Headers that are kept with a file and go back as they came.
pub const HEADERS: [&str; 5] = ["cache-control", "content-disposition", "content-encoding", "content-language", "expires"];
/// The most that a file's own words can have, names and values together, as in S3.
pub const WORDS: usize = 2 << 10;
/// The same for its type and its headers, so that every program can read the head of an answer.
const HEAD: usize = 4 << 10;

impl Files {
    /// Changes `kind`, `headers`, `meta` and `tags` of the file that has this key now, in one write, and gives its card as it is then.
    /// None: there is no such file. All else that `change` does to the card counts for nothing.
    ///
    /// It is called with the card as it is, and once more if that was changed meanwhile, so nothing that others do at the same time is
    /// lost. New tags leave the time of the file alone, everything else sets it, as a copy of the file onto itself does in S3: caches
    /// ask for what has changed since a time. An error with BAD_VALUE says what can't be so. An older version: `change_version`.
    pub fn describe(&mut self, bucket: &str, key: &str, change: impl FnMut(&mut Card)) -> Res<Option<Card>> {
        self.change_version(bucket, key, None, change)
    }
    /// Makes one card in OBJECTS of the other. False: it is not there any more as it was.
    pub(super) fn write_difference(&mut self, old: &Card, new: &Card) -> Res<bool> {
        if new == old {
            self.confirm()?;
            return Ok(true);
        }
        let r = self.write(|o| {
            o.str("findAndModify", OBJECTS);
            o.doc("query", &place_if(&old.bucket, &old.key, &old.same()));
            o.doc("update", &difference(old, new));
            // (the card of a large file is long)
            o.doc("fields", &doc(|o| o.i32("_id", 1)));
        })?;
        Ok(get(&r, b"value").is_some_and(|v| v.t == DOC))
    }
}
/// The card with the four fields as `change` makes them, if they can be so.
pub(super) fn changed(old: &Card, change: &mut impl FnMut(&mut Card)) -> Res<Card> {
    let mut to = old.clone();
    change(&mut to);
    let mut new = Card { kind: to.kind, headers: to.headers, meta: to.meta, tags: to.tags, ..old.clone() };
    check(old, &new)?;
    if (&new.kind, &new.headers, &new.meta) != (&old.kind, &old.headers, &old.meta) {
        // (its tags are no part of what a lock keeps, as in S3)
        locks::check(old, false)?;
        new.at = now_ms();
    }
    Ok(new)
}
/// The update that makes one card of the other: only what differs, as a card can name very many blobs.
fn difference(old: &Card, new: &Card) -> Vec<u8> {
    let (old, new) = (old.write(), new.write());
    let set = doc(|o| iter(&new).filter(|e| get(&old, e.key).is_none_or(|w| w.v != e.v)).for_each(|e| o.el(&e)));
    let unset = doc(|o| iter(&old).filter(|e| get(&new, e.key).is_none()).for_each(|e| o.raw(BOOL, e.key, &[1])));
    doc(|o| {
        for (how, what) in [("$set", set), ("$unset", unset)] {
            if !is_empty(&what) {
                o.doc(how, &what);
            }
        }
    })
}
/// What is new has to be right. (What was there before has come with the file, and is no reason to refuse something else.)
fn check(old: &Card, new: &Card) -> Res<()> {
    let bad = |why: String| err(BAD_VALUE, why);
    let breaks = |s: &str| s.contains(char::is_control);
    if new.tags != old.tags {
        tags::check(&new.tags, tags::OF_FILE)?;
    }
    if new.kind != old.kind && (new.kind.is_empty() || !new.kind.is_ascii() || breaks(&new.kind)) {
        return bad("The type of a file is something like image/png.".into());
    }
    if new.headers != old.headers {
        for (i, (k, v)) in new.headers.iter().enumerate() {
            if !HEADERS.contains(&&k[..]) || new.headers[..i].iter().any(|h| h.0 == *k) {
                return bad(format!("A file has each of these headers once at most: {}. Not {k:?}.", HEADERS.join(", ")));
            }
            if v.is_empty() || breaks(v) {
                return bad(format!("The header {k} is empty, or has something that a header can't have."));
            }
        }
    }
    let len = |all: &[(String, String)]| all.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>();
    if (&new.kind, &new.headers) != (&old.kind, &old.headers) && new.kind.len() + len(&new.headers) > HEAD {
        return bad(format!("The type and the headers of a file can have {HEAD} bytes together."));
    }
    if new.meta != old.meta {
        for (i, (k, v)) in new.meta.iter().enumerate() {
            let is_name = !k.is_empty() && k.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"!#$%&'*+-.^_`|~".contains(&c));
            if !is_name || new.meta[..i].iter().any(|m| m.0 == *k) {
                return bad(format!("{k:?} is there twice, or is no name: it goes into a header, so it has small letters from a to z, digits, dashes and dots."));
            }
            if breaks(v) {
                return bad(format!("The value of {k} has something that a header can't have."));
            }
        }
        if len(&new.meta) > WORDS {
            return bad(format!("A file's own words can have {WORDS} bytes together, names and values."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::cmd::Server;
    use crate::doors::files::Piece;
    use crate::storage::store::Db;
    use std::io::Read;
    use std::sync::Arc;
    fn pair(a: &str, b: &str) -> Vec<(String, String)> {
        vec![(a.to_string(), b.to_string())]
    }
    #[test]
    fn what_can_be_said_of_a_file() {
        let old = Card { kind: "a\n".into(), headers: pair("x", "\n"), meta: pair("X", "\n"), tags: pair("*", ""), ..Card::default() };
        assert!(check(&old, &old).is_ok() && check(&old, &Card { tags: vec![], ..old.clone() }).is_ok());
        let ok = |c: Card| check(&Card::default(), &c).is_ok();
        assert!(ok(Card { kind: "text/plain; charset=utf-8".into(), headers: pair("expires", "0"), meta: pair("by", "ü"), tags: pair("a", "b"), ..Card::default() }));
        for kind in ["ü", "a\r\nb: c"] {
            assert!(!ok(Card { kind: kind.into(), ..Card::default() }));
        }
        for headers in [pair("etag", "a"), pair("expires", ""), pair("expires", "a\nb"), pair("expires", &"a".repeat(HEAD)), [pair("expires", "1"), pair("expires", "2")].concat()] {
            assert!(!ok(Card { headers, ..Card::default() }));
        }
        for meta in [pair("", "a"), pair("A", "a"), pair("a b", ""), pair("a", "\0"), pair("a", &"b".repeat(WORDS)), [pair("a", "1"), pair("a", "2")].concat()] {
            assert!(!ok(Card { meta, ..Card::default() }));
        }
        assert!(!ok(Card { tags: pair("*", ""), ..Card::default() }));
    }
    #[test]
    fn a_file_is_described_anew() {
        crate::sharding::bring_for_tests();
        let dir = std::env::temp_dir().join(format!("kalkidb-describe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let srv = Arc::new(Server::new(Db::open(dir.to_str().unwrap(), false, None).unwrap(), None, false, 0, None, 1, None));
        let mut files = Files::new(&srv);
        files.make_bucket_with("box", false).unwrap();
        let mut blob = files.blobs().begin();
        blob.add(b"content").unwrap();
        let (id, len) = blob.finish().unwrap();
        let was = Card { bucket: "box".into(), key: "a".into(), kind: "a/b".into(), size: len, etag: "x".into(), meta: pair("a", "1"), at: 5, pieces: vec![Piece { id, len }], ..Card::default() };
        files.put(&was).unwrap();
        // tags leave the time alone
        let tagged = files.describe("box", "a", |c| c.tags = pair("t", "1")).unwrap().unwrap();
        assert_eq!(tagged, Card { tags: pair("t", "1"), ..was.clone() });
        // everything else sets it, and nothing but these four fields can be changed
        let change = |c: &mut Card| (c.kind, c.headers, c.meta, c.etag, c.pieces) = ("c/d".into(), pair("expires", "0"), vec![], "y".into(), vec![]);
        let new = files.describe("box", "a", change).unwrap().unwrap();
        assert!(new.at > was.at);
        assert_eq!(new, Card { kind: "c/d".into(), headers: pair("expires", "0"), meta: vec![], at: new.at, ..tagged });
        assert_eq!(files.card("box", "a").unwrap(), Some(new.clone()));
        let mut content = String::new();
        files.read(&new, 0, len).unwrap().read_to_string(&mut content).unwrap();
        assert_eq!(content, "content");
        // what others do between the look and the write is not lost
        let (mut others, mut n) = (Files::new(&srv), 0);
        let last = files.describe("box", "a", |c| {
            n += 1;
            if n == 1 {
                others.put(&Card { tags: pair("t", "2"), ..c.clone() }).unwrap();
            }
            c.meta = pair("b", "2");
        });
        let last = last.unwrap().unwrap();
        assert_eq!((n, &last.tags, &last.meta), (2, &pair("t", "2"), &pair("b", "2")));
        assert_eq!(files.describe("box", "a", |c| c.kind = String::new()).unwrap_err().code, BAD_VALUE);
        assert_eq!(files.card("box", "a").unwrap(), Some(last));
        assert_eq!(files.describe("box", "none", |_| ()).unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn only_what_differs_is_written() {
        let old = Card { kind: "a".into(), headers: pair("expires", "0"), tags: pair("a", "b"), ..Card::default() };
        let d = difference(&old, &Card { headers: vec![], tags: pair("a", "c"), ..old.clone() });
        let names = |how: &str| iter(opt_doc(&d, how)).map(|e| e.key.to_vec()).collect::<Vec<_>>();
        assert_eq!((names("$set"), names("$unset")), (vec![b"g".to_vec()], vec![b"h".to_vec()]));
    }
}

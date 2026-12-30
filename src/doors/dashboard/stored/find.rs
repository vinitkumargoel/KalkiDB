//! Finding files: by a part of the name, the kind, the size and the time, in a whole bucket or a folder, and in the order of the name, the
//! size or the time.
use super::{put_keep, shown};
use crate::base::err::*;
use crate::doors::files::{Card, Files, OBJECTS};
use crate::types::bson::*;
use std::time::{Duration, Instant};

/// Files on a page.
const PAGE: usize = super::PAGE;
/// In the order of names, so many are looked at with one question. Between two of them the search can end, and go on from there later.
const WINDOW: i32 = 20_000;
/// A search by name ends after this time with what it has.
const LONG: Duration = Duration::from_secs(4);
/// Any other order needs all of the bucket: that takes this long at the most, in milliseconds.
const LONGEST: i32 = 10_000;
const TOO_LONG: i32 = 50;

/// Kinds that a person can choose: how their types begin or read, and how names end if the sender has given no type.
const KINDS: [(&str, &str, &str); 7] = [
    ("image", "^image/", "png|jpe?g|gif|webp|avif|bmp|ico|svg|tiff?|heic"),
    ("film", "^video/", "mp4|m4v|mov|webm|mkv|avi|mpe?g|ogv"),
    ("sound", "^audio/", "mp3|m4a|aac|ogg|oga|opus|wav|flac"),
    ("pdf", "^application/pdf", "pdf"),
    ("text", "^text/|json|xml$|xml;|yaml|javascript", "txt|md|csv|tsv|json|xml|ya?ml|log|html?|css|js|ts|sql|ini|toml|conf"),
    ("office", r"^application/(msword|rtf|vnd\.(ms-|openxmlformats|oasis))", "docx?|xlsx?|pptx?|od[tsp]|rtf"),
    ("archive", "zip|x-tar|x-7z|x-rar|x-bzip|x-xz|zstd", "zip|gz|tar|tgz|7z|rar|zst|bz2|xz"),
];

/// The order of a list: its field, and whether it goes down.
#[derive(Clone, Copy, PartialEq)]
enum By {
    Name,
    Size,
    Time,
}
impl By {
    fn field(self) -> &'static str {
        match self {
            By::Name => "k",
            By::Size => "n",
            By::Time => "at",
        }
    }
}
struct Search<'a> {
    bucket: &'a str,
    prefix: &'a str,
    by: By,
    down: bool,
    /// What a file has to have besides.
    wants: Vec<Vec<u8>>,
    /// The last file of the page before: its key, and its value in the order.
    after: Option<(&'a str, Option<El<'a>>)>,
}
fn like(o: &mut Vec<u8>, field: &str, regex: &str) {
    o.doc(
        field,
        &doc(|o| {
            o.str("$regex", regex);
            o.str("$options", "i");
        }),
    );
}
/// A regex that finds this text as it is.
fn literally(s: &str) -> String {
    s.chars().fold(String::new(), |mut o, c| {
        if c.is_ascii() && !c.is_ascii_alphanumeric() && c != ' ' {
            o.push('\\');
        }
        o.push(c);
        o
    })
}
fn of_kind(kind: &str) -> Res<Vec<u8>> {
    let Some((_, types, ends)) = KINDS.iter().find(|k| k.0 == kind) else { return bad("There is no such kind of file.") };
    let by_type = doc(|o| like(o, "t", types));
    let by_name = doc(|o| {
        like(o, "t", "^$|/octet-stream");
        like(o, "k", &format!(r"\.({ends})$"));
    });
    Ok(doc(|o| o.raw(ARRAY, b"$or", &V::array([V::own(DOC, by_type), V::own(DOC, by_name)]).b)))
}
impl<'a> Search<'a> {
    fn read(body: &'a [u8]) -> Res<Search<'a>> {
        let text = |k| opt_str(body, k).unwrap_or("");
        let mut wants = vec![];
        if !text("text").is_empty() {
            wants.push(doc(|o| like(o, "k", &literally(text("text")))));
        }
        if !text("kind").is_empty() {
            wants.push(of_kind(text("kind"))?);
        }
        for (name, field, how) in [("least", "n", "$gte"), ("most", "n", "$lte"), ("since", "at", "$gte"), ("until", "at", "$lt")] {
            let Some(e) = get(body, name.as_bytes()) else { continue };
            wants.push(match field {
                "n" => doc(|o| o.doc(field, &doc(|o| o.i64(how, opt_int(body, name, 0))))),
                _ if e.t == DATE => doc(|o| o.doc(field, &doc(|o| o.date(how, e.millis())))),
                _ => return bad("A time can't be read."),
            });
        }
        let by = match text("sort") {
            "" | "name" => By::Name,
            "size" => By::Size,
            "time" => By::Time,
            _ => return bad("There is no such order."),
        };
        let after = get(body, b"after").filter(|a| a.t == DOC).and_then(|a| Some((opt_str(a.v, "key")?, get(a.v, b"is"))));
        Ok(Search { bucket: text("bucket"), prefix: text("prefix"), by, down: opt_bool(body, "down", false), wants, after })
    }
    /// The keys to look at, behind `after` and up to and with `upto` in the order of names.
    fn keys(&self, after: Option<&str>, upto: Option<&str>) -> Vec<u8> {
        let (over, till) = if self.down { ("$lt", "$gte") } else { ("$gt", "$lte") };
        let mut all = vec![doc(|o| o.str("$gte", self.prefix))];
        // (no key has this character, which is the last of all)
        all.push(doc(|o| o.str("$lte", &format!("{}\u{10ffff}", self.prefix))));
        all.extend(after.map(|k| doc(|o| o.str(over, k))));
        all.extend(upto.map(|k| doc(|o| o.str(till, k))));
        doc(|o| {
            o.str("b", self.bucket);
            o.raw(ARRAY, b"$and", &V::array(all.into_iter().map(|r| V::own(DOC, doc(|o| o.doc("k", &r))))).b);
        })
    }
    fn way(&self) -> i32 {
        if self.down { -1 } else { 1 }
    }
    /// Asks for cards. `more`: conditions beside those of the person.
    fn ask(&self, files: &mut Files, keys: Vec<u8>, more: Vec<u8>, most: usize) -> Res<Vec<Card>> {
        let filter = doc(|o| o.raw(ARRAY, b"$and", &V::array([keys, more].into_iter().chain(self.wants.iter().cloned()).map(|w| V::own(DOC, w))).b));
        let r = files.ask(|o| {
            o.str("find", OBJECTS);
            o.doc("filter", &filter);
            o.doc(
                "sort",
                &doc(|o| {
                    if self.by == By::Name {
                        o.i32("b", self.way());
                    }
                    o.i32(self.by.field(), self.way());
                    if self.by != By::Name {
                        o.i32("k", 1);
                    }
                }),
            );
            o.doc("projection", &doc(|o| ["k", "n", "t", "at"].iter().for_each(|k| o.i32(k, 1))));
            o.i32("limit", most as i32);
            o.i32("batchSize", most as i32);
            o.bool("singleBatch", true);
            o.i32("maxTimeMS", LONGEST);
        })?;
        Ok(get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).filter_map(|d| read(d.v)).collect())
    }
    /// The key that is WINDOW keys further on. None: there are not so many.
    fn further(&self, files: &mut Files, after: Option<&str>) -> Res<Option<String>> {
        let r = files.ask(|o| {
            o.str("find", OBJECTS);
            o.doc("filter", &self.keys(after, None));
            o.doc("sort", &doc(|o| ["b", "k"].iter().for_each(|k| o.i32(k, self.way()))));
            o.doc(
                "projection",
                &doc(|o| {
                    o.i32("_id", 0);
                    o.i32("k", 1);
                }),
            );
            o.i32("skip", WINDOW - 1);
            o.i32("limit", 1);
            o.bool("singleBatch", true);
            o.i32("maxTimeMS", LONGEST);
        })?;
        Ok(get(opt_doc(&r, "cursor"), b"firstBatch").and_then(|b| b.items().next().and_then(|d| opt_str(d.v, "k").map(String::from))))
    }
    /// In the order of names: the files, and the key after which a search goes on that had no time to look at all.
    fn by_name(&self, files: &mut Files) -> Res<(Vec<Card>, Option<String>)> {
        let (since, mut found, mut after) = (Instant::now(), vec![], self.after.map(|a| a.0.to_string()));
        loop {
            // (without conditions the first question fills the page)
            let upto = if self.wants.is_empty() { None } else { self.further(files, after.as_deref())? };
            found.extend(self.ask(files, self.keys(after.as_deref(), upto.as_deref()), EMPTY.to_vec(), PAGE + 1 - found.len())?);
            if found.len() > PAGE || upto.is_none() {
                return Ok((found, None));
            }
            if since.elapsed() > LONG {
                return Ok((found, upto));
            }
            after = upto;
        }
    }
    /// In another order. All files that could be meant are looked at each time.
    fn by_value(&self, files: &mut Files) -> Res<Vec<Card>> {
        let field = self.by.field();
        let behind = match self.after {
            Some((key, Some(is))) => {
                let further = doc(|o| o.doc(field, &doc(|o| o.raw(is.t, if self.down { b"$lt" } else { b"$gt" }, is.v))));
                let same = doc(|o| {
                    o.raw(is.t, field.as_bytes(), is.v);
                    o.doc("k", &doc(|o| o.str("$gt", key)));
                });
                doc(|o| o.raw(ARRAY, b"$or", &V::array([V::own(DOC, further), V::own(DOC, same)]).b))
            }
            _ => EMPTY.to_vec(),
        };
        self.ask(files, self.keys(None, None), behind, PAGE + 1)
    }
}
/// A card with what a list shows.
fn read(d: &[u8]) -> Option<Card> {
    let at = get(d, b"at").filter(|e| e.t == DATE)?.millis();
    Some(Card { key: opt_str(d, "k")?.into(), size: opt_int(d, "n", 0).max(0) as u64, kind: opt_str(d, "t").unwrap_or("").into(), at, ..Card::default() })
}
/// `files`: a page of them. `after`: what the next question has to have, if there may be more. `early`: the search has not looked at all yet.
pub(super) fn find(files: &mut Files, body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let s = Search::read(body)?;
    let Some(b) = files.bucket(s.bucket)? else { return bad("This bucket is not there any more.") };
    put_keep(o, &b);
    let r = if s.by == By::Name { s.by_name(files) } else { s.by_value(files).map(|f| (f, None)) };
    let (mut found, early) = match r {
        Err(e) if e.code == TOO_LONG => return bad("This took longer than 10 seconds and was stopped. Look in one folder, or sort by name: then it can go on from page to page."),
        r => r?,
    };
    let more = found.len() > PAGE;
    found.truncate(PAGE);
    o.raw(ARRAY, b"files", &V::array(found.iter().map(|c| V::own(DOC, shown(c, false)))).b);
    let last = if more { found.last() } else { None };
    if let Some(key) = early.as_deref().or(last.map(|c| &c.key[..])) {
        o.doc(
            "after",
            &doc(|o| {
                o.str("key", key);
                match (s.by, last) {
                    (By::Size, Some(c)) => o.i64("is", c.size as i64),
                    (By::Time, Some(c)) => o.date("is", c.at),
                    _ => {}
                }
            }),
        );
    }
    o.bool("early", early.is_some());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_name_is_no_pattern() {
        assert_eq!(literally("a.b (1)* ü\\"), r"a\.b \(1\)\* ü\\");
    }
}

//! Changing files that are there: what is said of them, and where they are.
use super::content::{is_key, is_kind};
use super::who::May;
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::hash::hex;
use crate::doors::files::{Card, Files, HEADERS, Keep, Renamed, Wanted, tags};
use crate::doors::s3::allow::Act;
use crate::types::bson::*;
use std::cell::Cell;
use std::time::{Duration, Instant};

/// After this time an answer goes back with what is done, and the page asks for the rest: so it can show how far it is, and stop.
const LONG: Duration = Duration::from_secs(2);
/// All words of its own that a file can have, names and values together, as with S3.
const MOST_WORDS: usize = 2048;

fn other<T>() -> Res<T> {
    bad("This file was changed meanwhile. Open it again, and look at what is there now.")
}
/// What tells this card from the one before and the one after it.
fn same(c: &Card) -> Vec<u8> {
    doc(|o| {
        o.str("e", &c.etag);
        o.date("at", c.at);
        match c.pieces.first() {
            Some(p) => o.raw(OID, b"c.0.i", &p.id),
            None => o.i64("n", 0),
        }
    })
}

// ---- what is said of a file ----

type Pairs = Vec<(String, String)>;
/// Pairs as the page sends them. None: it says nothing of these.
fn pairs(body: &[u8], name: &str) -> Res<Option<Pairs>> {
    let Some(all) = get(body, name.as_bytes()).filter(|e| e.t == ARRAY) else { return Ok(None) };
    let one = |e: El| {
        let mut i = e.items().map(|x| x.as_str().map(|s| s.trim().to_string()));
        Some((i.next()??, i.next()??))
    };
    let all: Pairs = all.items().map(one).collect::<Option<_>>().ok_or_else(|| fault(BAD_VALUE, "What the page sends can't be read."))?;
    match all.iter().enumerate().find(|(i, p)| all[..*i].iter().any(|q| q.0 == p.0)) {
        Some((_, p)) => bad(format!("{} is there twice.", p.0)),
        None => Ok(Some(all)),
    }
}
fn check_headers(all: &Pairs) -> Res<()> {
    for (k, v) in all {
        if !HEADERS.contains(&&k[..]) {
            return bad(format!("A file can't have the header {k}."));
        }
        if !is_kind(v) && (v.len() > 1024 || v.is_empty() || !v.bytes().all(|c| (b' '..=b'~').contains(&c))) {
            return bad(format!("{k} can only have plain letters, digits and signs, 1024 at most."));
        }
    }
    Ok(())
}
fn check_words(all: &Pairs) -> Res<()> {
    for (k, v) in all {
        // (they are sent as names of headers)
        if k.is_empty() || !k.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c)) {
            return bad(format!("\"{k}\" can't be the name of a word: it has small letters, digits, dashes, dots and underscores."));
        }
        if v.chars().any(char::is_control) {
            return bad(format!("The value of {k} has something in it that can't be sent."));
        }
    }
    if all.iter().map(|(k, v)| k.len() + v.len()).sum::<usize>() > MOST_WORDS { bad("All own words of a file have 2 KB together at the most.") } else { Ok(()) }
}
/// Changes the type, the headers, the own words and the tags of a file, those that the page sends. Its content stays where it is.
pub(super) fn describe(files: &mut Files, may: &May, body: &[u8]) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (kind, headers, meta, all) = (opt_str(body, "type").map(str::trim), pairs(body, "headers")?, pairs(body, "meta")?, pairs(body, "tags")?);
    if kind.is_some_and(|k| !is_kind(k)) {
        return bad("A type is like image/png or text/plain; charset=utf-8.");
    }
    headers.as_ref().map_or(Ok(()), check_headers)?;
    meta.as_ref().map_or(Ok(()), check_words)?;
    all.as_ref().map_or(Ok(()), |t| tags::check(t, tags::OF_FILE))?;
    // (with S3 this is a copy of the file onto itself)
    [Act::GetObject, Act::PutObject].iter().chain(all.is_some().then_some(&Act::PutObjectTagging)).try_for_each(|a| may.need(*a, text("bucket"), text("key")))?;
    let Some(old) = files.card(text("bucket"), text("key"))? else { return bad("This file is not there any more.") };
    // (the person has seen this one)
    if opt_str(body, "etag").is_some_and(|e| e != old.etag) {
        return other();
    }
    let done = Cell::new(false);
    files.describe(&old.bucket, &old.key, |c| {
        // (the same content, or it is another file by now)
        done.set((&c.etag, c.at, &c.pieces) == (&old.etag, old.at, &old.pieces));
        if done.get() {
            kind.iter().for_each(|k| c.kind = k.to_string());
            headers.iter().for_each(|h| c.headers.clone_from(h));
            meta.iter().for_each(|m| c.meta.clone_from(m));
            all.iter().for_each(|t| c.tags.clone_from(t));
        }
    })?;
    if done.get() { Ok(()) } else { other() }
}

// ---- where it is ----

struct Way<'a> {
    may: &'a May,
    bucket: &'a str,
    /// What the names have in common that does not go along, and what they get in place of it.
    base: &'a str,
    to_bucket: &'a str,
    to: &'a str,
    /// The files go, and are not only copied.
    moves: bool,
    /// Files that are there already are replaced. Else they stay, and so do those that would have come in their place.
    over: bool,
}
/// Files that have come to their new place, and those that have not because there was one.
#[derive(Default)]
struct Done {
    files: i64,
    bytes: i64,
    stayed: Vec<String>,
}
impl Way<'_> {
    fn target(&self, key: &str) -> Res<String> {
        let to = format!("{}{}", self.to, &key[self.base.len()..]);
        if !is_key(&to) { bad("A file's name has at most 1024 bytes, and no NUL.") } else { Ok(to) }
    }
    fn carry(&self, files: &mut Files, key: &str, done: &mut Done) -> Res<()> {
        let to = self.target(key)?;
        if self.bucket == self.to_bucket && key == to {
            return bad("This is where it is already.");
        }
        self.may.need(Act::GetObject, self.bucket, key)?;
        self.may.need(Act::PutObject, self.to_bucket, &to)?;
        if self.moves {
            self.may.need(Act::DeleteObject, self.bucket, key)?;
        }
        // (its tags go along, for whoever may do that)
        if !(self.may.does(Act::GetObjectTagging, self.bucket, key) && self.may.does(Act::PutObjectTagging, self.to_bucket, &to)) && files.card(self.bucket, key)?.is_some_and(|c| !c.tags.is_empty()) {
            self.may.need(Act::GetObjectTagging, self.bucket, key)?;
            self.may.need(Act::PutObjectTagging, self.to_bucket, &to)?;
        }
        // (in the same bucket only its card changes, however large it is. Where versions are kept the old name keeps its own)
        if self.moves && self.bucket == self.to_bucket && files.keeps(self.bucket)? == Keep::Never {
            let size = Cell::new(0);
            let no = |c: &Card, there: Option<&Card>| {
                size.set(c.size as i64);
                (there.is_some() && !self.over).then_some(())
            };
            match files.rename(self.bucket, key, &to, no)? {
                Renamed::Done(_) => (done.files, done.bytes) = (done.files + 1, done.bytes + size.get()),
                Renamed::Refused(()) => done.stayed.push(key.into()),
                Renamed::Gone => {}
            }
            return Ok(());
        }
        for _ in 0..5 {
            // (deleted meanwhile: there is nothing to do)
            let Some(old) = files.card(self.bucket, key)? else { return Ok(()) };
            if !self.over && files.card(self.to_bucket, &to)?.is_some() {
                done.stayed.push(key.into());
                return Ok(());
            }
            let (pieces, md5) = match files.copy_content(&old, 0, old.size, |_| {}) {
                Err(e) if e.code == NO_MATCHING_DOCUMENT => continue, // replaced meanwhile
                r => r?,
            };
            // (a checksum of the parts says nothing of a file in one part)
            let sums = old.sums.iter().filter(|s| !s.1.contains('-')).cloned().collect();
            let new = Card { bucket: self.to_bucket.into(), key: to.clone(), etag: hex(&md5), at: now_ms(), version: String::new(), order: 0, sums, part_sums: vec![], pieces, lock: Default::default(), ..old.clone() };
            let put = if self.over { files.put(&new).map(|_| true) } else { files.put_new(&new) };
            if !matches!(put, Ok(true)) {
                files.let_go_unless_unclear(&new);
            }
            if !put? {
                done.stayed.push(key.into());
                return Ok(());
            }
            if self.moves && files.remove_if(self.bucket, key, &same(&old))?.is_none() && files.card(self.bucket, key)?.is_some() {
                return bad("This file was changed while it was moved. What it was is in the new place, and what it is now stays in the old one.");
            }
            done.files += 1;
            done.bytes += old.size as i64;
            return Ok(());
        }
        bad("This file was replaced again and again while it was copied. Try again.")
    }
}
/// Copies or moves files: those in `keys`, or all whose names begin with `prefix`. `n`, or `next`, in the answer say where to go on.
pub(super) fn carry(files: &mut Files, may: &May, keys: &[&str], body: &[u8], o: &mut Vec<u8>) -> Res<()> {
    let text = |k| opt_str(body, k).unwrap_or("");
    let (prefix, begun) = (text("prefix"), Instant::now());
    let way = Way { may, bucket: text("bucket"), base: text("base"), to_bucket: text("toBucket"), to: text("to"), moves: opt_bool(body, "moves", false), over: opt_bool(body, "over", false) };
    if [way.bucket, way.to_bucket].iter().any(|b| !matches!(files.bucket(b), Ok(Some(_)))) {
        return bad("This bucket is not there any more.");
    }
    if !prefix.starts_with(way.base) && keys.is_empty() || keys.iter().any(|k| !k.starts_with(way.base)) {
        return bad("The page asks for something that can't be.");
    }
    let mut done = Done::default();
    let named = |key: &str, e: Err| Err { msg: format!("{key}: {}", e.msg), ..e };
    if keys.is_empty() {
        if prefix.is_empty() {
            return bad("Choose what to copy.");
        }
        may.need_list(Act::ListBucket, way.bucket, prefix)?;
        // (files that come to a place which is still to be gone through would be taken once more, and again)
        let target = way.target(prefix)?;
        if way.bucket == way.to_bucket && (target.starts_with(prefix) || prefix.starts_with(&target)) {
            return bad(if target == prefix { "This is where it is already." } else { "A folder can't go into itself, or take the place of one that it is in." });
        }
        let mut after = text("after").to_string();
        loop {
            let l = files.list(way.bucket, &Wanted { prefix, delimiter: "", after: &after, most: 100 })?;
            for c in &l.files {
                way.carry(files, &c.key, &mut done).map_err(|e| named(&c.key, e))?;
                after.clone_from(&c.key);
                if begun.elapsed() > LONG {
                    break;
                }
            }
            if l.files.last().is_none_or(|c| c.key == after) && l.next.is_none() {
                break;
            }
            if begun.elapsed() > LONG {
                o.str("next", &after);
                break;
            }
        }
    } else {
        let mut n = 0;
        for key in keys {
            way.carry(files, key, &mut done).map_err(|e| named(key, e))?;
            n += 1;
            if begun.elapsed() > LONG {
                break;
            }
        }
        o.i32("n", n);
    }
    o.i64("files", done.files);
    o.i64("bytes", done.bytes);
    o.raw(ARRAY, b"stayed", &V::array(done.stayed.iter().map(|k| V::str(k))).b);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_can_be_said() {
        let of = |k: &str, v: &str| vec![(k.to_string(), v.to_string())];
        assert!(check_headers(&of("cache-control", "max-age=60")).is_ok() && check_headers(&of("set-cookie", "a")).is_err() && check_headers(&of("expires", "a\r\nb: c")).is_err());
        assert!(check_words(&of("a.b-c", "ü")).is_ok() && check_words(&of("A", "")).is_err() && check_words(&of("a", "x\ny")).is_err() && check_words(&of("a", &"x".repeat(2048))).is_err());
    }
}

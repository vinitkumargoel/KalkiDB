//! Lists of buckets and of files, for the S3 door and the dashboard, and deleting a bucket, which has to know that no file is in it.
use super::uploads::From;
use super::which::Which;
use super::{BUCKETS, Card, Files, Keep, OBJECTS, VERSIONS};
use crate::base::err::*;
use crate::doors::s3;
use crate::types::bson::*;
use std::sync::{RwLock, RwLockReadGuard};

/// What a list of files should have.
#[derive(Default, Debug)]
pub struct Wanted<'a> {
    /// Only keys that begin with this.
    pub prefix: &'a str,
    /// Keys that have this after the prefix are one entry together, up to and with it. Empty: none are.
    pub delimiter: &'a str,
    /// Only keys, and groups, after this one.
    pub after: &'a str,
    /// So many files and groups at the most.
    pub most: usize,
}
#[derive(Default, Debug)]
pub struct Listing {
    /// Without what a list doesn't show, so that a page stays small: `headers`, `meta`, `sums`, `tags` and `pieces` are empty. `Files::card`
    /// gives all of a file.
    pub files: Vec<Card>,
    /// The beginnings that keys have in common, each once.
    pub groups: Vec<String>,
    /// There are more: what `after` has to be for them.
    pub next: Option<String>,
}
/// Cards are read so many at a time: the fewest, while each is likely to be in another group, and the most.
pub(super) const FEW: usize = 16;
pub(super) const MANY: usize = 1001;

/// Held by whoever puts a file into a bucket, and alone by whoever deletes the bucket: without it, a file could come between the look
/// for files and the end of the bucket, and would be in no bucket. A bucket always has the same one of them. Only the primary writes, so
/// it is enough to have them in this process.
static GATES: [RwLock<()>; 16] = [const { RwLock::new(()) }; 16];
pub(super) fn gate(bucket: &str) -> &'static RwLock<()> {
    &GATES[hash_bytes(0, bucket.as_bytes()) as usize % GATES.len()]
}

/// The first text after all those that begin with this. None: there is none.
pub(super) fn past(s: &str) -> Option<String> {
    let mut o = s.to_string();
    while let Some(c) = o.pop() {
        // (the numbers between these two are no characters)
        let next = if c == '\u{d7ff}' { Some('\u{e000}') } else { char::from_u32(c as u32 + 1) };
        if let Some(n) = next {
            o.push(n);
            return Some(o);
        }
    }
    None
}
/// Where to go on in the index.
pub(super) enum Start {
    /// At this key, or the first after it.
    At(String),
    After(String),
    End,
}
impl Start {
    pub(super) fn past(group: &str) -> Start {
        past(group).map_or(Start::End, Start::At)
    }
}
impl Wanted<'_> {
    /// The group that a key is in. It has to begin with the prefix.
    pub(super) fn group<'k>(&self, key: &'k str) -> Option<&'k str> {
        if self.delimiter.is_empty() {
            return None;
        }
        let at = self.prefix.len() + key[self.prefix.len()..].find(self.delimiter)?;
        Some(&key[..at + self.delimiter.len()])
    }
    pub(super) fn begin(&self) -> Start {
        if self.after < self.prefix || self.after.is_empty() {
            return Start::At(self.prefix.into());
        }
        // (a group comes before the keys in it, so if one of these was the last, the group was there already)
        match self.after.strip_prefix(self.prefix).and_then(|_| self.group(self.after)) {
            Some(g) => Start::past(g),
            None => Start::After(self.after.into()),
        }
    }
}
/// The condition for keys with this prefix from there on.
pub(super) fn range(prefix: &str, from: &Start) -> Vec<u8> {
    doc(|o| {
        match from {
            Start::At(k) => o.str("$gte", k),
            Start::After(k) => o.str("$gt", k),
            Start::End => {}
        }
        if let Some(end) = past(prefix) {
            o.str("$lt", &end);
        }
    })
}
impl Files {
    /// Files of a bucket in the order of their keys' bytes.
    pub fn list(&mut self, bucket: &str, w: &Wanted) -> Res<Listing> {
        let mut o = Listing::default();
        let (mut from, mut last) = (w.begin(), String::new());
        let mut size = if w.delimiter.is_empty() { MANY } else { FEW };
        while w.most > 0 && !matches!(from, Start::End) {
            // (one more than there is room for tells whether there are more)
            let size_now = size.min(w.most - o.files.len() - o.groups.len() + 1);
            let r = self.cards(bucket, w.prefix, &from, size_now)?;
            let (mut n, mut new, mut key) = (0, 0, "");
            for d in get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()) {
                (n, key) = (n + 1, opt_str(d.v, "k").unwrap_or(""));
                let group = w.group(key);
                if group.is_some() && o.groups.last().map(|g| &g[..]) == group {
                    continue;
                }
                if o.files.len() + o.groups.len() == w.most {
                    o.next = Some(last);
                    return Ok(o);
                }
                new += 1;
                last = group.unwrap_or(key).into();
                match group {
                    Some(g) => o.groups.push(g.into()),
                    None => o.files.push(card(d.v)?),
                }
            }
            if n < size_now {
                break;
            }
            from = match w.group(key) {
                Some(g) => Start::past(g),
                None => Start::After(key.into()),
            };
            // in large groups all but the first card is read for nothing
            size = if new * 2 > n { (size * 4).min(MANY) } else { FEW };
        }
        Ok(o)
    }
    /// The next cards in the order of the index, without what a list doesn't show: the content of a large file is a long list too.
    pub(super) fn cards(&mut self, bucket: &str, prefix: &str, from: &Start, most: usize) -> Res<Vec<u8>> {
        self.ask(|o| {
            o.str("find", OBJECTS);
            let filter = doc(|o| {
                o.str("b", bucket);
                o.doc("k", &range(prefix, from));
            });
            o.doc("filter", &filter);
            o.doc("sort", &doc(|o| ["b", "k"].iter().for_each(|k| o.i32(k, 1))));
            o.doc("projection", &doc(|o| ["h", "m", "s", "g", "c", "far.s"].iter().for_each(|k| o.i32(k, 0))));
            o.i32("limit", most as i32);
            o.i32("batchSize", most as i32);
            o.bool("singleBatch", true);
        })
    }
    /// The same as cards, with their tags. The last one says where to go on, if there were as many as asked for.
    pub(super) fn cards_with_tags(&mut self, bucket: &str, prefix: &str, from: &Start, most: usize) -> Res<Vec<Card>> {
        let r = self.ask(|o| {
            o.str("find", OBJECTS);
            let filter = doc(|o| {
                o.str("b", bucket);
                o.doc("k", &range(prefix, from));
            });
            o.doc("filter", &filter);
            o.doc("sort", &doc(|o| ["b", "k"].iter().for_each(|k| o.i32(k, 1))));
            o.doc("projection", &doc(|o| ["h", "m", "s", "cs", "c", "far.s"].iter().for_each(|k| o.i32(k, 0))));
            o.i32("limit", most as i32);
            o.i32("batchSize", most as i32);
            o.bool("singleBatch", true);
        })?;
        get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).map(|d| card(d.v)).collect()
    }
    /// All buckets, by name, and when each was made.
    pub fn buckets(&mut self) -> Res<Vec<(String, i64)>> {
        let (mut all, mut last) = (vec![], String::new());
        loop {
            let r = self.ask(|o| {
                o.str("find", BUCKETS);
                o.doc("filter", &doc(|o| o.doc("_id", &doc(|o| o.str("$gt", &last)))));
                o.doc("sort", &doc(|o| o.i32("_id", 1)));
                o.doc("projection", &doc(|o| o.i32("at", 1)));
                o.i32("limit", MANY as i32);
                o.i32("batchSize", MANY as i32);
                o.bool("singleBatch", true);
            })?;
            let was = all.len();
            for d in get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()) {
                all.push((opt_str(d.v, "_id").unwrap_or("").to_string(), get(d.v, b"at").filter(|e| e.t == DATE).map_or(0, |e| e.millis())));
            }
            if all.len() - was < MANY {
                return Ok(all);
            }
            last = all[all.len() - 1].0.clone();
        }
    }
    /// Changes a setting in the document of a bucket. None takes it away. False: there is no such bucket.
    pub fn set_bucket(&mut self, name: &str, setting: &str, to: Option<V>) -> Res<bool> {
        let change = doc(|o| {
            let (how, v) = to.map_or(("$unset", V::i32(1)), |v| ("$set", v));
            o.doc(how, &doc(|o| o.raw(v.t, setting.as_bytes(), &v.b)));
        });
        self.may_go_on()?;
        let Some(b) = self.bucket(name)? else { return Ok(false) };
        let one = doc(|o| {
            o.doc("q", &Which::of(&b).filter(name));
            o.doc("u", &change);
        });
        let r = self.write(|o| {
            o.str("update", BUCKETS);
            o.raw(ARRAY, b"updates", &V::array([V::own(DOC, one)]).b);
        })?;
        Ok(opt_int(&r, "n", 0) > 0)
    }
    /// Deletes a bucket, and what was begun to be uploaded into it. False: there are files in it, or versions of files, and it stays.
    pub fn remove_bucket(&mut self, name: &str) -> Res<bool> {
        let alone = gate(name).write().unwrap_or_else(|e| e.into_inner());
        self.may_go_on()?;
        let Some(b) = self.bucket(name)? else {
            self.confirm()?;
            return Ok(true);
        };
        let in_it = doc(|o| o.str("b", name));
        self.settle_bucket(name)?;
        if self.find_one(OBJECTS, &in_it)?.is_some() || self.find_one(VERSIONS, &in_it)?.is_some() {
            return Ok(false);
        }
        let begun = self.uploads(name, &From::Key(String::new()), usize::MAX >> 33)?;
        self.delete(BUCKETS, &Which::of(&b).filter(name), 1)?;
        // (if this can't be done now, it is before there is a bucket with this name again)
        let _ = s3::forget_policy(&self.srv, name);
        // (not before: whoever ends an upload holds it, and waits for the gate. What is left if this fails is given up in time)
        drop(alone);
        for u in begun {
            self.drop_upload(name, &u.card.key, &u.id)?;
        }
        Ok(true)
    }
    /// Deletes documents that fit: all of them with a limit of 0.
    pub(super) fn delete(&mut self, coll: &str, filter: &[u8], limit: i32) -> Res<()> {
        let one = doc(|o| {
            o.doc("q", filter);
            o.i32("limit", limit);
        });
        self.write(|o| {
            o.str("delete", coll);
            o.raw(ARRAY, b"deletes", &V::array([V::own(DOC, one)]).b);
        })?;
        Ok(())
    }
    /// While this is held, the bucket can't be deleted. Whoever puts a card has it. An error with NS_NOT_FOUND: there is no such bucket.
    pub(super) fn hold_bucket(&mut self, name: &str) -> Res<RwLockReadGuard<'static, ()>> {
        self.enter_bucket(name).map(|b| b.0)
    }
    /// The same, and whether the bucket keeps versions, which nobody changes meanwhile either.
    pub(super) fn enter_bucket(&mut self, name: &str) -> Res<(RwLockReadGuard<'static, ()>, Keep)> {
        let (held, b) = self.enter(name)?;
        let keep = Keep::of(&b);
        if keep != Keep::Never {
            self.versions_there()?;
        }
        Ok((held, keep))
    }
    /// The same, and gives the document of the bucket. All that changes something in a bucket comes through here: whether it is still the one
    /// that was meant at first, and whether who asks may still do that, is known when this returns (which.rs).
    pub(super) fn enter(&mut self, name: &str) -> Res<(RwLockReadGuard<'static, ()>, Vec<u8>)> {
        let held = gate(name).read().unwrap_or_else(|e| e.into_inner());
        self.may_go_on()?;
        match self.bucket(name)? {
            Some(b) => Ok((held, b)),
            None => err(NS_NOT_FOUND, "there is no bucket with this name"),
        }
    }
}
/// Reads a card that has come without its content.
pub(super) fn card(d: &[u8]) -> Res<Card> {
    let mut d = d.to_vec();
    d.pop();
    d.raw(ARRAY, b"c", &V::array([]).b);
    d.push(0);
    let n = d.len() as u32;
    d[..4].copy_from_slice(&n.to_le_bytes());
    Card::read(&d).ok_or_else(|| fault(BAD_VALUE, "the card of a file can't be read"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_comes_after() {
        assert_eq!(past("a/").as_deref(), Some("a0"));
        assert_eq!(past("a\u{d7ff}").as_deref(), Some("a\u{e000}"));
        assert_eq!(past("a\u{10ffff}\u{10ffff}").as_deref(), Some("b"));
        assert!(past("").is_none() && past("\u{10ffff}").is_none());
        // (one more byte than the last of two)
        assert_eq!(past("\u{7f}").as_deref(), Some("\u{80}"));
    }
}

//! Looking around: what is said of a file or a folder, and the names in one.
//!
//! A bucket knows only keys. Folders are what keys have in common up to a slash, or an empty file whose key ends with one, which keeps a
//! folder without files. Where a file and a folder have the same name, which S3 allows, the file is shown.
use super::guest::Now;
use super::path::{self, Place, can_be_named};
use super::talk::Talk;
use super::wire::{Attrs, Did, denied, failure, missing, seconds};
use crate::doors::files::{Card, Files, OBJECTS, Wanted};
use crate::doors::s3::allow::Act;
use crate::types::bson::*;
use crate::doors::shares::Share;
use std::collections::{HashMap, VecDeque};

/// So many names go in one answer, and so many are read at a time, if there is memory to keep the others.
const ANSWER: usize = 100;
const PAGE: usize = 1000;
/// A name can have so many bytes, as keys have.
const LONGEST: usize = path::MOST;
/// What a file's own time is called among the words of its sender, in seconds. rclone and others that use S3 have the same.
pub const TIME: &str = "mtime";

/// When a file was changed, in seconds: as its sender has said, or else when it was stored.
fn time(meta: Option<&str>, at: i64) -> u32 {
    let said = meta.and_then(|m| m.split('.').next()?.parse::<u32>().ok());
    said.unwrap_or(seconds(at))
}
pub fn of_card(c: &Card) -> Attrs {
    Attrs::file(c.size, time(c.meta.iter().find(|m| m.0 == TIME).map(|m| &m.1[..]), c.at))
}
/// The folder that this key is in, as keys in it begin.
pub fn folder_of(key: &str) -> &str {
    key.rfind('/').map_or("", |i| &key[..=i])
}
/// Is there anything whose key begins so?
pub fn anything(files: &mut Files, bucket: &str, begin: &str) -> Did<bool> {
    let l = files.list(bucket, &Wanted { prefix: begin, most: 1, ..Wanted::default() })?;
    Ok(!l.files.is_empty())
}
/// When a bucket was made. An error: there is none.
pub fn made(files: &mut Files, bucket: &str) -> Did<i64> {
    let Some(b) = files.bucket(bucket)? else { return missing() };
    Ok(get(&b, b"at").filter(|a| a.t == DATE).map_or(0, |a| a.millis()))
}

/// The names in a folder, while they are read.
pub struct Listed {
    place: Place,
    names: VecDeque<(String, Attrs)>,
    /// For those names.
    kept: Share,
    /// Where to go on. None: that was all.
    after: Option<String>,
    /// Only folders on the way to what this person may use.
    way: bool,
    made: i64,
}
impl Talk {
    pub fn stat(&mut self, place: &Place) -> Did<Attrs> {
        let now = self.guest.now()?;
        self.guest.may_show()?;
        let mut files = self.guest.files(vec![]);
        match place {
            Place::Root => Ok(Attrs::folder(self.since)),
            Place::Bucket(b) if now.sees(b) => Ok(Attrs::folder(made(&mut files, b)?)),
            Place::Bucket(_) => denied(),
            Place::In(b, k) => {
                // (some programs look at a file while they still write it, and it is only there when they have closed it)
                if let Some(a) = self.written(b, k) {
                    return Ok(a);
                }
                let listed = now.lists(b, folder_of(k));
                if !now.sees(b) {
                    return denied();
                }
                let at = made(&mut files, b)?;
                if (listed || now.can(Act::GetObject, b, k))
                    && let Some(c) = files.card(b, k)?
                {
                    return Ok(of_card(&c));
                }
                let inside = format!("{k}/");
                if now.passes(b, k) || (listed || now.lists(b, &inside)) && self.is_folder(&mut files, place)? {
                    return Ok(Attrs::folder(at));
                }
                if listed { missing() } else { denied() }
            }
        }
    }
    /// Is this a folder? One that this session has just emptied still counts: programs that delete a folder with all that is in it want to
    /// delete it at the end.
    pub fn is_folder(&self, files: &mut Files, place: &Place) -> Did<bool> {
        let Some((bucket, inside)) = place.inside() else { return Ok(true) };
        Ok(matches!(place, Place::Bucket(_)) || self.emptied.contains(place) || anything(files, bucket, &inside)?)
    }
    pub fn open_folder(&mut self, place: Place) -> Did<Listed> {
        let now = self.guest.now()?;
        self.guest.may_show()?;
        let mut files = self.guest.files(vec![]);
        let dots = |at: i64| VecDeque::from([(".".to_string(), Attrs::folder(at)), ("..".to_string(), Attrs::folder(at))]);
        let Some((bucket, inside)) = place.inside() else {
            return Ok(Listed { names: dots(self.since), kept: super::KEPT.of(self.guest.id()), after: Some(String::new()), place, way: false, made: self.since });
        };
        let way = !now.lists(bucket, &inside);
        if way && !now.leads_on(bucket, &inside) {
            return denied();
        }
        let made = made(&mut files, bucket)?;
        if !way && !self.is_folder(&mut files, &place)? {
            let Place::In(b, k) = &place else { return missing() };
            return if files.card(b, k)?.is_some() { failure("This is a file, not a folder.") } else { missing() };
        }
        Ok(Listed { names: dots(made), kept: super::KEPT.of(self.guest.id()), after: Some(String::new()), place, way, made })
    }
    /// The next names. None: that was all.
    pub fn next_names(&self, l: &mut Listed) -> Did<Option<Vec<(String, Attrs)>>> {
        // (a page may have nothing that can be shown)
        while l.names.is_empty()
            && let Some(after) = l.after.take()
        {
            let now = self.guest.now()?;
            self.guest.may_show()?;
            // (otherwise only what goes out at once)
            let most = if l.kept.set(PAGE * (LONGEST + size_of::<(String, Attrs)>())) { PAGE } else { ANSWER };
            let r = self.page(&now, l, &after, most);
            l.names.shrink_to_fit();
            l.kept.set(if most == PAGE { l.names.iter().map(|n| n.0.capacity() + size_of_val(n)).sum() } else { 0 });
            r?;
        }
        let n = l.names.len().min(ANSWER);
        let some: Vec<_> = l.names.drain(..n).collect();
        if l.names.is_empty() {
            l.names = VecDeque::new();
            l.kept.set(0);
        }
        Ok((n > 0).then_some(some))
    }
    fn page(&self, now: &Now, l: &mut Listed, after: &str, most: usize) -> Did<()> {
        let Some((bucket, inside)) = l.place.inside() else {
            let mut all = self.guest.files(vec![]).buckets()?;
            all.retain(|(b, _)| &b[..] > after && now.sees(b));
            if all.len() > most {
                all.truncate(most);
                l.after = all.last().map(|b| b.0.clone());
            }
            l.names.extend(all.into_iter().map(|(b, at)| (b, Attrs::folder(at))));
            return Ok(());
        };
        if !l.way && !now.lists(bucket, &inside) || l.way && !now.leads_on(bucket, &inside) {
            return denied();
        }
        let mut files = self.guest.files(vec![]);
        let found = files.list(bucket, &Wanted { prefix: &inside, delimiter: "/", after, most })?;
        l.after = found.next;
        let name = |key: &str| Some(key.strip_prefix(&inside[..])?.trim_end_matches('/').to_string()).filter(|n| can_be_named(n));
        let folders: Vec<&str> = found.groups.iter().filter_map(|g| g.strip_suffix('/')).filter(|g| name(g).is_some()).collect();
        if l.way {
            l.names.extend(folders.iter().filter(|g| now.passes(bucket, g)).filter_map(|g| Some((name(g)?, Attrs::folder(l.made)))));
            return Ok(());
        }
        let known = said(&mut files, bucket, folders.iter().copied().chain(found.files.iter().map(|c| &c.key[..])))?;
        l.names.extend(folders.iter().filter(|g| !known.contains_key(**g)).filter_map(|g| Some((name(g)?, Attrs::folder(l.made)))));
        l.names.extend(found.files.iter().filter(|c| !c.key.ends_with('/')).filter_map(|c| {
            let said = known.get(&c.key).and_then(|m| m.as_deref());
            Some((name(&c.key)?, Attrs::file(c.size, time(said, c.at))))
        }));
        Ok(())
    }
}
/// Which of these keys have a file, and its own time if somebody has said it. A list of files leaves out what their senders said of them.
fn said<'k>(files: &mut Files, bucket: &str, keys: impl Iterator<Item = &'k str>) -> Did<HashMap<String, Option<String>>> {
    let keys: Vec<V> = keys.map(V::str).collect();
    if keys.is_empty() {
        return Ok(HashMap::new());
    }
    let n = keys.len() as i32;
    let r = files.ask(|o| {
        o.str("find", OBJECTS);
        o.doc(
            "filter",
            &doc(|o| {
                o.str("b", bucket);
                o.doc("k", &doc(|o| o.raw(ARRAY, b"$in", &V::array(keys).b)));
            }),
        );
        o.doc("projection", &doc(|o| ["k", "m"].iter().for_each(|k| o.i32(k, 1))));
        o.i32("limit", n);
        o.i32("batchSize", n);
        o.bool("singleBatch", true);
    })?;
    let time_of = |d: &[u8]| {
        let of = |e: El| e.items().next().is_some_and(|k| k.as_str() == Some(TIME)).then(|| e.items().nth(1)?.as_str().map(String::from)).flatten();
        get(d, b"m").iter().flat_map(|m| m.items()).find_map(of)
    };
    let all = get(opt_doc(&r, "cursor"), b"firstBatch").iter().flat_map(|b| b.items()).filter_map(|d| Some((opt_str(d.v, "k")?.to_string(), time_of(d.v)))).collect();
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times_of_files() {
        // rclone has nine digits after the point
        assert_eq!([time(Some("1733011200.123456789"), 5000), time(Some("7"), 5000), time(None, 5000)], [1_733_011_200, 7, 5]);
        assert_eq!([time(Some("-1"), 5000), time(Some("2026-01-01"), 5000), time(Some(""), -1)], [5, 5, 0]);
        assert_eq!([folder_of("a/b/c"), folder_of("a")], ["a/b/", ""]);
    }
}

//! Which files anyone may read, without a key: the field `public` of a bucket. It is not there for most, and then nobody may. The S3 door
//! and the dashboard both change it with `change`, so that what is checked is the same, and the log says who has opened a bucket.
use super::Files;
use crate::base::err::*;
use crate::base::report;
use crate::doors::web_server::lock;
use crate::types::bson::*;
use std::sync::Mutex;

const FIELD: &str = "public";
/// The most beginnings of names, and the longest text of a policy, as in S3.
const MOST: usize = 100;
pub const LONGEST: usize = 20 << 10;
const LONGEST_NAME: usize = 1024;

/// What the bucket's document says of it.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Public {
    /// Anyone may read files whose names begin with one of these. An empty one stands for all files.
    pub read: Vec<String>,
    /// Anyone may list the names of all files.
    pub list: bool,
    /// The bucket is a website: the file that stands for a folder, as "index.html", and the one that is shown when something isn't there.
    pub index: Option<String>,
    pub error: Option<String>,
    pub bars: Bars,
    /// The policy as a program has sent it. It counts for nothing: s3/public.rs gives it back while it says the same as the fields above.
    pub policy: Option<String>,
}
/// What keeps a bucket from being opened by mistake: S3's "public access block".
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Bars {
    /// The first two are about access lists, which can open nothing here. They are kept, as programs look whether they are.
    pub lists: bool,
    pub ignores_lists: bool,
    /// Nobody can open the bucket, or change for whom it is open.
    pub opening: bool,
    /// It is closed for all without a key, whatever else is set.
    pub reading: bool,
}
impl Bars {
    fn names(&mut self) -> [(&'static str, &mut bool); 4] {
        [("lists", &mut self.lists), ("ignoresLists", &mut self.ignores_lists), ("opening", &mut self.opening), ("reading", &mut self.reading)]
    }
}
impl Public {
    /// From the document of a bucket. Whatever is not as it should be opens nothing.
    pub fn of(bucket: &[u8]) -> Public {
        let d = opt_doc(bucket, FIELD);
        let text = |k: &str| opt_str(d, k).filter(|s| !s.is_empty()).map(String::from);
        let read = get(d, b"read").filter(|l| l.t == ARRAY).iter().flat_map(|l| l.items()).filter_map(|e| e.as_str().map(String::from)).collect();
        let mut bars = Bars::default();
        for (name, to) in bars.names() {
            *to = opt_bool(opt_doc(d, "bars"), name, false);
        }
        let list = get(d, b"list").is_some_and(|l| l.t == BOOL && l.truthy());
        Public { read, list, index: text("index"), error: text("error"), bars, policy: text("policy") }
    }
    fn write(&self) -> Vec<u8> {
        doc(|o| {
            o.raw(ARRAY, b"read", &V::array(self.read.iter().map(|s| V::str(s))).b);
            o.bool("list", self.list);
            for (name, v) in [("index", &self.index), ("error", &self.error), ("policy", &self.policy)] {
                if let Some(v) = v {
                    o.str(name, v);
                }
            }
            let mut bars = self.bars;
            if bars != Bars::default() {
                o.doc("bars", &doc(|o| bars.names().into_iter().filter(|b| *b.1).for_each(|b| o.bool(b.0, true))));
            }
        })
    }
    /// Is anything open for people without a key?
    pub fn is_open(&self) -> bool {
        !self.bars.reading && self.opens()
    }
    fn opens(&self) -> bool {
        self.list || !self.read.is_empty()
    }
    /// May anyone read the file with this name?
    pub fn shows(&self, key: &str) -> bool {
        !self.bars.reading && self.read.iter().any(|p| key.starts_with(&p[..]))
    }
    /// May anyone list the bucket?
    pub fn lists(&self) -> bool {
        !self.bars.reading && self.list
    }
    /// May people without a key do anything after this that they may not before, now or once someone lifts what bars it?
    fn is_wider(&self, was: &Public) -> bool {
        let reads = self.read.iter().any(|new| !was.read.iter().any(|old| new.starts_with(&old[..])));
        let lifted = was.bars.reading && !self.bars.reading || was.bars.opening && !self.bars.opening;
        // (the pages of a website may run scripts, and no other files)
        reads || lifted || self.list && !was.list || self.index.is_some() && was.index.is_none()
    }
    fn check(&self) -> Res<()> {
        if self.read.len() > MOST {
            return bad(format!("There can be {MOST} beginnings of names that anyone may read."));
        }
        if self.read.iter().chain(&self.error).chain(&self.index).any(|s| s.len() > LONGEST_NAME || s.contains('\0')) {
            return bad("A name has up to 1024 bytes, and none of them is NUL.");
        }
        if self.index.as_ref().is_some_and(|i| i.is_empty() || i.contains('/')) {
            return bad("The index page is the name of a file without a slash, as index.html: each folder has its own.");
        }
        if self.error.as_ref().is_some_and(|e| e.is_empty()) || self.error.is_some() && self.index.is_none() {
            return bad("Only a website has an error page, and that needs an index page too.");
        }
        if self.policy.as_ref().is_some_and(|p| p.len() > LONGEST) {
            return bad("A policy can have 20 KB.");
        }
        Ok(())
    }
    /// What is open, in words for the log.
    fn said(&self) -> String {
        let all = self.read.iter().any(|p| p.is_empty());
        let read = match self.read.len() {
            0 => None,
            _ if all => Some("read all its files".to_string()),
            // (names can have anything in them: the log shows it on one line)
            _ => Some(format!("read files that begin with {:?}", self.read)),
        };
        let list = self.list.then(|| "list it".to_string());
        read.into_iter().chain(list).collect::<Vec<_>>().join(" and ")
    }
}

/// One change at a time, since it is read, changed and written. Only the primary writes, so it is enough to have this in the process.
static ONE: Mutex<()> = Mutex::new(());

/// Changes what anyone may do in a bucket: `f` gets what is set now. `by`: who does it, for the log. False: there is no such bucket.
/// An error with BAD_VALUE: it can't be so; with UNAUTHORIZED: the bucket is barred from being opened. It holds from the next request on.
pub fn change(files: &mut Files, bucket: &str, by: &str, opens: bool, f: impl FnOnce(&mut Public)) -> Res<bool> {
    let _one = lock(&ONE);
    let Some(d) = files.bucket(bucket)? else { return Ok(false) };
    let was = Public::of(&d);
    let mut new = was.clone();
    f(&mut new);
    new.read.sort();
    new.read.dedup();
    new.check()?;
    if !opens && new.is_wider(&was) {
        return err(UNAUTHORIZED, "To open a bucket for everyone takes a user who also manages the database kalkidb_files, such as one with the role dbAdmin there or root.");
    }
    let other = (&new.read, new.list) != (&was.read, was.list);
    if other && new.opens() && new.bars.opening {
        return err(UNAUTHORIZED, "This bucket is barred from being opened for everyone. Take its public access block away first.");
    }
    let to = (new != Public::default()).then(|| V::own(DOC, new.write()));
    let done = files.set_bucket(bucket, FIELD, to);
    // (after an error it may be so all the same, and the log should rather say too much)
    let unsure = if done.is_err() { " (this could not be confirmed)" } else { "" };
    if new.is_open() && (other || !was.is_open()) {
        report::say('W', "ACCESS", &format!("s3: anyone may {} in the bucket {bucket}, without a key. Set by {by}{unsure}", new.said()));
    } else if was.is_open() && !new.is_open() {
        report::say('I', "ACCESS", &format!("s3: the bucket {bucket} is private again. Set by {by}{unsure}"));
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bucket(p: &[u8]) -> Vec<u8> {
        doc(|o| o.doc(FIELD, p))
    }
    #[test]
    fn it_comes_back() {
        let text = |s: &str| Some(s.to_string());
        let p = Public { read: vec!["a/".into(), "".into()], list: true, index: text("i"), error: text("e/x"), bars: Bars { opening: true, ..Bars::default() }, policy: text("{}") };
        assert_eq!(Public::of(&bucket(&p.write())), p);
        assert_eq!(Public::of(EMPTY), Public::default());
    }
    #[test]
    fn what_is_open() {
        let mut p = Public { read: vec!["a/".into()], ..Public::default() };
        assert!(p.is_open() && p.shows("a/") && p.shows("a/../b") && !p.lists());
        assert!(!["", "a", "b", "A/x", "/a/x", "b/a/", "%61/x"].iter().any(|k| p.shows(k)));
        p.bars.reading = true;
        p.list = true;
        assert!(!p.is_open() && !p.shows("a/x") && !p.lists());
        assert!(!Public::default().is_open() && !Public::default().shows(""));
    }
    #[test]
    fn mistakes_open_nothing() {
        for d in
            [doc(|o| o.str("read", "")), doc(|o| o.doc("read", &doc(|o| o.str("0", "")))), doc(|o| o.raw(ARRAY, b"read", &V::array([V::null(), V::i32(0)]).b)), doc(|o| o.i32("list", 1)), doc(|o| o.str("list", "false"))]
        {
            assert!(!Public::of(&bucket(&d)).is_open());
        }
        assert!(!Public::of(&doc(|o| o.bool(FIELD, true))).is_open());
    }
    #[test]
    fn checks() {
        let fits = |f: fn(&mut Public)| {
            let mut p = Public::default();
            f(&mut p);
            p.check().is_ok()
        };
        assert!(fits(|p| p.read = vec![String::new()]) && fits(|p| (p.index, p.error) = (Some("i".into()), Some("a/e".into()))));
        assert!(!fits(|p| p.index = Some("a/b".into())) && !fits(|p| p.index = Some("".into())) && !fits(|p| p.error = Some("e".into())));
        assert!(!fits(|p| p.read = vec!["a".into(); 101]) && !fits(|p| p.read = vec!["a".repeat(1025)]) && !fits(|p| p.read = vec!["\0".into()]));
    }
}

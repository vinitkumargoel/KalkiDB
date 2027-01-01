//! What a path means: /bucket/folder/file. Nothing here is a link, so ".." only ever leaves out the name before it, and no path leads
//! out of the root.
use super::wire::{Code, Did, no};

/// A key can have so many bytes, as in S3.
pub const MOST: usize = 1024;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Place {
    /// Where the buckets are.
    Root,
    Bucket(String),
    /// A file, or a folder without the slash at its end: a bucket and what comes after it.
    In(String, String),
}
impl Place {
    pub fn of(path: &str) -> Did<Place> {
        if path.contains('\0') {
            return no(Code::NoSuchFile, "A name can't have a NUL byte.");
        }
        let mut names: Vec<&str> = vec![];
        for n in path.split('/') {
            match n {
                "" | "." => {}
                ".." => _ = names.pop(),
                n => names.push(n),
            }
        }
        Ok(match &names[..] {
            [] => Place::Root,
            [b] => Place::Bucket(b.to_string()),
            [b, rest @ ..] => {
                let key = rest.join("/");
                if key.len() > MOST {
                    return no(Code::Failure, "A path can have 1024 bytes after the name of the bucket.");
                }
                Place::In(b.to_string(), key)
            }
        })
    }
    /// The path once more, without its detours.
    pub fn shown(&self) -> String {
        match self {
            Place::Root => "/".into(),
            Place::Bucket(b) => format!("/{b}"),
            Place::In(b, k) => format!("/{b}/{k}"),
        }
    }
    /// The folder that it is in.
    pub fn above(&self) -> Place {
        match self {
            Place::Root | Place::Bucket(_) => Place::Root,
            Place::In(b, k) => k.rsplit_once('/').map_or(Place::Bucket(b.clone()), |(up, _)| Place::In(b.clone(), up.into())),
        }
    }
    /// If it is a folder: its bucket, and what the keys in it begin with.
    pub fn inside(&self) -> Option<(&str, String)> {
        match self {
            Place::Root => None,
            Place::Bucket(b) => Some((b, String::new())),
            Place::In(b, k) => Some((b, format!("{k}/"))),
        }
    }
}
/// Can a path name this? Keys may have empty parts, or dots for a name, and then a path means something else. Such a file is there for S3 alone.
pub fn can_be_named(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\0'])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_way_out() {
        let of = |p: &str| Place::of(p).unwrap().shown();
        for (path, means) in [
            ("", "/"),
            (".", "/"),
            ("/", "/"),
            ("//", "/"),
            ("/../../..", "/"),
            ("b", "/b"),
            ("/b/", "/b"),
            ("/b/..", "/"),
            ("/b/../c/k", "/c/k"),
            ("/b/a/../../c", "/c"),
            ("/b//a/./k/", "/b/a/k"),
            ("/b/...", "/b/..."),
            ("/b/..k", "/b/..k"),
            ("/b/a\\..\\k", "/b/a\\..\\k"),
            ("/b/%2e%2e/k", "/b/%2e%2e/k"),
        ] {
            assert_eq!(of(path), means, "{path}");
        }
        assert!(Place::of("/b/\0").is_err() && Place::of(&format!("/b/{}", "k".repeat(1025))).is_err() && Place::of(&format!("/b/{}", "k".repeat(1024))).is_ok());
        assert!(["", ".", "..", "a/b", "a\0"].iter().all(|n| !can_be_named(n)) && can_be_named("..."));
    }
    #[test]
    fn what_is_above() {
        let up = |p: &str| Place::of(p).unwrap().above().shown();
        assert_eq!([up("/b/a/k"), up("/b/a"), up("/b"), up("/")], ["/b/a", "/b", "/", "/"]);
        assert_eq!(Place::of("/b/a").unwrap().inside(), Some(("b", "a/".into())));
    }
}

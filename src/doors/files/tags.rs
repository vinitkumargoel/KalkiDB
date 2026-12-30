//! Tags: words with a value each, that say to whom or to what a file or a bucket belongs. They can be changed at any time without
//! touching the file. Those of a file are in its card (`g`), those of a bucket in its document (`tags`).
use super::Files;
use crate::base::err::*;
use crate::types::bson::*;
use std::collections::HashSet;

/// Each with its value.
pub type Tags = Vec<(String, String)>;
/// The most that a file can have, and a bucket, and the longest name and value in letters: as in S3.
pub const OF_FILE: usize = 10;
pub const OF_BUCKET: usize = 50;
const NAME: usize = 128;
const VALUE: usize = 256;
/// The field in the document of the bucket.
const FIELD: &str = "tags";

/// Can a file or a bucket that may have so many have these? An error with BAD_VALUE says why not.
pub fn check(tags: &[(String, String)], most: usize) -> Res<()> {
    let bad = |why: String| err(BAD_VALUE, why);
    if tags.len() > most {
        return bad(format!("There can be {most} tags, not {}.", tags.len()));
    }
    // (S3 counts as Java does)
    let len = |s: &str| s.encode_utf16().count();
    let fits = |s: &str| s.chars().all(|c| c.is_alphanumeric() || c.is_whitespace() && !c.is_control() || "+-=._:/@".contains(c));
    let mut names = HashSet::new();
    for (name, value) in tags {
        if name.is_empty() || len(name) > NAME {
            return bad(format!("The name of a tag has 1 to {NAME} letters."));
        }
        if len(value) > VALUE {
            return bad(format!("The value of the tag \"{name}\" is longer than {VALUE} letters."));
        }
        if !fits(name) || !fits(value) {
            return bad(format!("The tag {name:?} has something else than letters, digits, spaces and + - = . _ : / @"));
        }
        if name.starts_with("aws:") {
            return bad("Names of tags that begin with aws: belong to Amazon.".into());
        }
        if !names.insert(name) {
            return bad(format!("The tag \"{name}\" is there twice."));
        }
    }
    Ok(())
}
/// Those in the document of a bucket.
pub fn of_bucket(bucket: &[u8]) -> Tags {
    let one = |e: El| {
        let mut i = e.items().map(|x| x.as_str().unwrap_or("").to_string());
        Some((i.next()?, i.next()?))
    };
    get(bucket, FIELD.as_bytes()).iter().flat_map(|l| l.items()).filter_map(one).collect()
}
/// Gives a bucket these instead of those that it has. None, or none in the list: it has none any more. False: there is no such bucket.
pub fn set(files: &mut Files, bucket: &str, to: Option<&[(String, String)]>) -> Res<bool> {
    let to = to.filter(|t| !t.is_empty());
    check(to.unwrap_or(&[]), OF_BUCKET)?;
    files.set_bucket(bucket, FIELD, to.map(|t| V::array(t.iter().map(|(k, v)| V::array([V::str(k), V::str(v)])))))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_a_tag_can_be() {
        let ok = |k: &str, v: &str| check(&[(k.into(), v.into())], 1).is_ok();
        assert!(ok("a", "") && ok("Größe 1", "a+b-c=d.e_f:g/h@i") && ok("項目", "١") && ok(&"ü".repeat(128), &"ü".repeat(256)) && ok("AWS:x", "aws:y"));
        assert!(!ok("", "a") && !ok(&"a".repeat(129), "") && !ok("a", &"b".repeat(257)) && !ok("aws:x", ""));
        for c in ["*", "&", "\n", "\t", "\0", "😀", "\u{85}", "\"", "<", "%", "$"] {
            assert!(!ok(c, "") && !ok("a", c), "{c:?}");
        }
        let many = |n: usize| (0..n).map(|i| (i.to_string(), "x".into())).collect::<Tags>();
        assert!(check(&many(10), 10).is_ok() && check(&many(11), 10).is_err());
        assert!(check(&[many(1), many(1)].concat(), 10).is_err());
    }
}

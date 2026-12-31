//! The rules of a bucket that name a target of the server (targets): S3's own setting ?notification, which doors/s3/events.rs reads and
//! writes, and manageFileEvents with "target". What is set in one way shows in the other. The web addresses of a bucket are not among them:
//! they have no name that S3 could say, and a program that replaces all rules leaves them alone.
use super::targets;
use crate::base::err::*;
use crate::doors::files::Files;
use crate::doors::keys::Changing;
use crate::types::bson::*;

/// The field in the document of a bucket.
pub(super) const FIELD: &str = "sends";
/// As in S3.
pub const MOST: usize = 100;
/// The names of what can be told. S3 has more, for things that aren't here.
pub const NAMES: [&str; 8] = [
    "s3:ObjectCreated:*",
    "s3:ObjectCreated:Put",
    "s3:ObjectCreated:Post",
    "s3:ObjectCreated:Copy",
    "s3:ObjectCreated:CompleteMultipartUpload",
    "s3:ObjectRemoved:*",
    "s3:ObjectRemoved:Delete",
    "s3:ObjectRemoved:DeleteMarkerCreated",
];

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Rule {
    pub id: String,
    /// The name of the target.
    pub target: String,
    /// The target as the program that made this rule wrote it.
    pub arn: String,
    pub events: Vec<String>,
    /// Only files whose keys begin and end so.
    pub prefix: String,
    pub suffix: String,
}
/// Do two names of events have one in common?
fn meet(a: &str, b: &str) -> bool {
    match (a.strip_suffix('*'), b.strip_suffix('*')) {
        (Some(a), _) if b.starts_with(a) => true,
        (_, Some(b)) => a.starts_with(b),
        _ => a == b,
    }
}
impl Rule {
    fn read(d: &[u8]) -> Rule {
        let text = |k| opt_str(d, k).unwrap_or("").to_string();
        let events = get(d, b"events").iter().flat_map(|e| e.items()).filter_map(|e| e.as_str().map(String::from)).collect();
        Rule { id: text("id"), target: text("target"), arn: text("arn"), events, prefix: text("prefix"), suffix: text("suffix") }
    }
    pub(super) fn write(&self, o: &mut Vec<u8>) {
        for (k, v) in [("id", &self.id), ("target", &self.target), ("arn", &self.arn)] {
            o.str(k, v);
        }
        o.raw(ARRAY, b"events", &V::array(self.events.iter().map(|e| V::str(e))).b);
        for (k, v) in [("prefix", &self.prefix), ("suffix", &self.suffix)] {
            if !v.is_empty() {
                o.str(k, v);
            }
        }
    }
    /// `what`: the name of the event without "s3:".
    pub(super) fn wants(&self, key: &str, what: &str) -> bool {
        key.starts_with(&self.prefix) && key.ends_with(&self.suffix) && self.events.iter().any(|e| e.strip_prefix("s3:").is_some_and(|e| meet(e, what)))
    }
    /// Would both send the same change to the same target?
    fn meets(&self, other: &Rule) -> bool {
        let nested = |a: &str, b: &str, f: fn(&str, &str) -> bool| f(a, b) || f(b, a);
        self.target == other.target
            && nested(&self.prefix, &other.prefix, |a, b| a.starts_with(b))
            && nested(&self.suffix, &other.suffix, |a, b| a.ends_with(b))
            && self.events.iter().any(|a| other.events.iter().any(|b| meet(a, b)))
    }
    /// Takes the names of events as S3 has them, and "stored" and "deleted" as manageFileEvents does.
    pub(super) fn set_events<'a>(&mut self, all: impl Iterator<Item = &'a str>) {
        let name = |e: &'a str| match e {
            "stored" => NAMES[0],
            "deleted" => NAMES[5],
            e => e,
        };
        self.events = all.map(|e| name(e).to_string()).collect();
        self.events.dedup();
    }
}
/// The rules in the document of a bucket.
pub fn of(bucket: &[u8]) -> Vec<Rule> {
    get(bucket, FIELD.as_bytes()).filter(|l| l.t == ARRAY).iter().flat_map(|l| l.items()).map(|r| Rule::read(r.v)).collect()
}
/// What is wrong with them, whoever sends them.
fn wrong(all: &[Rule]) -> Option<String> {
    if all.len() > MOST {
        return Some(format!("A bucket can have {MOST} rules for events."));
    }
    for (i, r) in all.iter().enumerate() {
        if r.events.is_empty() {
            return Some("Each rule has to name an event.".into());
        }
        if let Some(e) = r.events.iter().find(|e| !NAMES.contains(&&e[..])) {
            return Some(format!("The event \"{e}\" can't be told. These can: {}.", NAMES.join(", ")));
        }
        if r.prefix.len().max(r.suffix.len()) > 1024 {
            return Some("A key has at most 1024 bytes, and so has its beginning or end.".into());
        }
        if r.id.is_empty() || r.id.len() > 255 {
            return Some("The id of a rule has 1 to 255 bytes.".into());
        }
        if all[..i].iter().any(|o| o.id == r.id) {
            return Some(format!("Two rules have the id \"{}\".", r.id));
        }
        if let Some(o) = all[..i].iter().find(|o| o.meets(r)) {
            return Some(format!("The rules \"{}\" and \"{}\" overlap: both would send the same event of the same file to {}.", o.id, r.id, r.target));
        }
    }
    None
}
/// Changes the rules of a bucket. An error with the code BAD_VALUE says what is wrong with the new ones. False: there is no such bucket.
pub fn change(files: &mut Files, bucket: &str, f: impl FnOnce(&mut Vec<Rule>) -> Res<()>) -> Res<bool> {
    let _alone = Changing::begin(&format!("events of {bucket}"))?;
    // (no target goes while a rule for it comes)
    let _targets = Changing::begin(targets::CHANGING)?;
    let Some(b) = files.bucket(bucket)? else { return Ok(false) };
    let mut all = of(&b);
    f(&mut all)?;
    if let Some(why) = wrong(&all) {
        return bad(why);
    }
    let there = targets::all(&files.srv)?;
    if let Some(r) = all.iter().find(|r| !there.iter().any(|t| t.name == r.target)) {
        return bad(format!("There is no target \"{}\". The command manageFileTargets makes one, and so does the dashboard.", r.target));
    }
    // (what S3's own form says of the kind has to be so)
    if let Some(r) = all.iter().find(|r| targets::of_arn(&r.arn).is_none_or(|(n, k)| n != r.target || !there.iter().any(|t| t.name == n && t.kind().name == k))) {
        return bad(format!("The target \"{}\" is of another kind than {} says.", r.target, r.arn));
    }
    super::settings::prepare(files)?;
    let list = (!all.is_empty()).then(|| V::own(ARRAY, V::array(all.iter().map(|r| V::own(DOC, doc(|o| r.write(o))))).b.into_owned()));
    files.set_bucket(bucket, FIELD, list)
}
/// An id for a rule that came without one.
pub fn new_id() -> String {
    crate::base::hash::hex(&random_bytes::<6>())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rule(id: &str, target: &str, events: &[&str], prefix: &str, suffix: &str) -> Rule {
        let mut r = Rule { id: id.into(), target: target.into(), arn: format!("arn:kalkidb:sqs::{target}:kafka"), prefix: prefix.into(), suffix: suffix.into(), ..Rule::default() };
        r.set_events(events.iter().copied());
        r
    }
    #[test]
    fn a_rule_wants_what_it_names() {
        let r = rule("a", "q", &["s3:ObjectCreated:Copy", "deleted"], "in/", ".png");
        assert!(r.wants("in/a.png", "ObjectCreated:Copy") && r.wants("in/a.png", "ObjectRemoved:DeleteMarkerCreated"));
        assert!(!r.wants("in/a.png", "ObjectCreated:Put") && !r.wants("a.png", "ObjectCreated:Copy") && !r.wants("in/a.jpg", "ObjectCreated:Copy"));
        assert_eq!(Rule::read(&doc(|o| r.write(o))), r);
    }
    #[test]
    fn rules_that_overlap_are_wrong() {
        let a = rule("a", "q", &["stored"], "in/", "");
        let with = |b| wrong(&[a.clone(), b]).is_some();
        assert!(with(rule("b", "q", &["s3:ObjectCreated:Put"], "", ".png")) && with(rule("b", "q", &["stored"], "in/a", "")) && with(rule("a", "p", &["stored"], "", "")));
        assert!(!with(rule("b", "q", &["deleted"], "", "")) && !with(rule("b", "q", &["stored"], "out/", "")) && !with(rule("b", "p", &["stored"], "in/", "")));
        assert!(wrong(&[rule("a", "q", &["s3:ObjectRestore:*"], "", "")]).is_some() && wrong(&[rule("a", "q", &[], "", "")]).is_some());
    }
}

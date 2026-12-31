//! Live copies of a bucket on another server: ?replication, and the header that says how far a file is. What the rules do is in
//! files/copies.rs, and here is how S3 writes them.
//!
//! This setting only names a place, by its ARN. Where that is, and with which key, S3 has no form for: the command manageBucketCopies or
//! the dashboard adds places, as MinIO does it with its remote targets.
use super::Call;
use super::lifecycle::{number, parts, text};
use super::no::{No, invalid, no, no_bucket, not_here};
use super::plain;
use super::xml::{body, escaped, malformed, page, put};
use crate::base::err::BAD_VALUE;
use crate::doors::files::Card;
use crate::doors::files::Files;
use crate::doors::files::copies::{self, Rule, Target};
use crate::doors::web_server::{Answer, Method};

/// GET, PUT and DELETE ?replication
pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    let sent = body(c)?;
    let bucket = c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
    let all = copies::targets(&bucket);
    match c.r.method {
        Method::Get | Method::Head => {
            let rules = copies::rules_of(&all);
            if rules.is_empty() {
                return Err(no("404 Not Found", "ReplicationConfigurationNotFoundError", "This bucket has no replication of its own."));
            }
            let mut o = String::new();
            put(&mut o, "Role", all.iter().map(|t| &t.role[..]).find(|r| !r.is_empty()).unwrap_or(""));
            rules.iter().for_each(|(t, r)| o.push_str(&write(t, r)));
            Ok(page("ReplicationConfiguration", &o))
        }
        Method::Put => {
            let (role, rules) = read(&sent, &all)?;
            set(c, &role, rules)?;
            Ok(plain("200 OK", String::new()))
        }
        Method::Delete => {
            if !all.is_empty() {
                set(c, "", vec![])?;
            }
            Ok(plain("204 No Content", String::new()))
        }
        _ => Err(not_here("this kind of request for copies of a bucket")),
    }
}
fn set(c: &mut Call, role: &str, rules: Vec<(String, Rule)>) -> Result<(), No> {
    copies::set_rules(&mut c.files, &c.bucket, role, rules).map_err(|e| if e.code == BAD_VALUE { refused(e.msg) } else { e.into() })
}
fn refused(why: impl Into<String>) -> No {
    no("400 Bad Request", "InvalidRequest", why)
}
/// The header that says how far the copies of a file are, if it has some. `bucket`: the document of its bucket.
pub fn status(files: &mut Files, bucket: &[u8], card: &Card) -> String {
    copies::status(files, bucket, card).map_or(String::new(), |s| format!("x-amz-replication-status: {s}\r\n"))
}

// ---- writing ----

fn on(b: bool) -> &'static str {
    if b { "Enabled" } else { "Disabled" }
}
fn write(t: &Target, r: &Rule) -> String {
    let mut o = String::new();
    put(&mut o, "ID", &r.id);
    put(&mut o, "Priority", &r.priority.to_string());
    let tags: String = r.tags.iter().map(|(k, v)| format!("<Tag><Key>{}</Key><Value>{}</Value></Tag>", escaped(k), escaped(v))).collect();
    let prefix = format!("<Prefix>{}</Prefix>", escaped(&r.prefix));
    o.push_str(&match (r.tags.len(), r.prefix.is_empty()) {
        (0, _) => format!("<Filter>{prefix}</Filter>"),
        (1, true) => format!("<Filter>{tags}</Filter>"),
        _ => format!("<Filter><And>{prefix}{tags}</And></Filter>"),
    });
    put(&mut o, "Status", on(r.on));
    for (name, is) in [("ExistingObjectReplication", r.existing), ("DeleteMarkerReplication", r.deletes)] {
        o.push_str(&format!("<{name}><Status>{}</Status></{name}>", on(is)));
    }
    let place = if r.named.is_empty() { t.arn() } else { r.named.clone() };
    o.push_str(&format!("<Destination><Bucket>{}</Bucket></Destination>", escaped(&place)));
    format!("<Rule>{o}</Rule>")
}

// ---- reading ----

fn is_on(x: &str) -> Result<bool, No> {
    match text(x)?.trim() {
        "Enabled" => Ok(true),
        "Disabled" => Ok(false),
        _ => Err(malformed()),
    }
}
/// The Status in an element that has nothing else.
fn status_in(x: &str) -> Result<bool, No> {
    match parts(x)?[..] {
        [("Status", s)] => is_on(s),
        _ => Err(malformed()),
    }
}
/// Reads what a program sends: the role, and the rules, each with the id of its place.
fn read(xml: &str, all: &[Target]) -> Result<(String, Vec<(String, Rule)>), No> {
    let xml = xml.trim_start_matches('\u{feff}').trim_start();
    let xml = if xml.starts_with("<?xml") { xml.split_once("?>").ok_or_else(malformed)?.1 } else { xml };
    let whole = parts(xml)?;
    let [("ReplicationConfiguration", inside)] = whole[..] else { return Err(malformed()) };
    let (mut role, mut rules) = (String::new(), vec![]);
    for (name, x) in parts(inside)? {
        match name {
            "Role" => role = text(x)?.trim().into(),
            "Rule" => rules.push(rule(x, all, rules.len())?),
            _ => return Err(unknown(name)),
        }
    }
    if rules.is_empty() {
        return Err(malformed());
    }
    // (two with the same number could both hold for a file, and nobody would know which)
    for (i, (to, r)) in rules.iter().enumerate() {
        if rules[..i].iter().any(|(t, x)| t == to && x.priority == r.priority) {
            return Err(refused("Two rules for the same destination can't have the same Priority."));
        }
    }
    Ok((role, rules))
}
fn unknown(name: &str) -> No {
    no("400 Bad Request", "MalformedXML", format!("A rule for copies can't have {name} here."))
}
fn rule(xml: &str, all: &[Target], n: usize) -> Result<(String, Rule), No> {
    let (mut r, mut status, mut place, mut filter_there, mut deletes) = (Rule::default(), None, None, false, None);
    for (name, x) in parts(xml)? {
        match name {
            "ID" => r.id = text(x)?.trim().into(),
            "Priority" => r.priority = number(name, x)?.unwrap_or(0),
            "Status" => status = Some(is_on(x)?),
            // (the first version of this setting has no filter)
            "Prefix" => r.prefix = text(x)?,
            "Filter" => {
                filter_there = true;
                filter(x, &mut r)?;
            }
            "DeleteMarkerReplication" => deletes = Some(status_in(x)?),
            // (a version that is deleted for good stays there, as S3 has it unless this is asked for)
            "DeleteReplication" if status_in(x)? => return Err(not_here("copying the end of old versions")),
            "DeleteReplication" => {}
            "ExistingObjectReplication" => r.existing = status_in(x)?,
            "SourceSelectionCriteria" => {
                for (name, x) in parts(x)? {
                    match name {
                        "ReplicaModifications" | "SseKmsEncryptedObjects" if !status_in(x)? => {}
                        // (what is changed at the other side goes back if that one has a rule of its own)
                        "ReplicaModifications" => return Err(not_here("passing on copies that came from another server")),
                        "SseKmsEncryptedObjects" => return Err(not_here("encryption with a key of its own")),
                        _ => return Err(unknown(name)),
                    }
                }
            }
            "Destination" => place = Some(destination(x)?),
            _ => return Err(unknown(name)),
        }
    }
    r.on = status.ok_or_else(malformed)?;
    r.deletes = deletes.unwrap_or(!filter_there);
    if r.id.is_empty() {
        r.id = format!("rule-{}", n + 1);
    }
    let place = place.ok_or_else(malformed)?;
    let named: Vec<&Target> = all.iter().filter(|t| t.arn() == place).collect();
    if let [t] = named[..] {
        return Ok((t.id.clone(), r));
    }
    // Amazon's own form names only the bucket
    let named: Vec<&Target> = all.iter().filter(|t| place.strip_prefix("arn:aws:s3:::") == Some(&t.to[..])).collect();
    let [t] = named[..] else {
        let why = "KalkiDB doesn't know the destination of a rule. Add the other server first, with db.adminCommand({manageBucketCopies: \"create\", bucket, url, to, accessKey, secretKey}) or in the bucket's settings on the dashboard, and name it by the arn that this gives.";
        return Err(no("400 Bad Request", "ReplicationDestinationNotFoundError", why));
    };
    r.named = place;
    Ok((t.id.clone(), r))
}
/// The ARN of the place.
fn destination(xml: &str) -> Result<String, No> {
    let mut place = None;
    for (name, x) in parts(xml)? {
        match name {
            "Bucket" => place = Some(text(x)?.trim().to_string()),
            "StorageClass" if matches!(text(x)?.trim(), "" | "STANDARD") => {}
            "StorageClass" => return Err(not_here("another storage class for copies")),
            // (nothing is counted for Amazon's monitoring, and this only asks for that)
            "Metrics" | "Account" => {}
            "ReplicationTime" => return Err(not_here("a promise of when a copy is there")),
            "AccessControlTranslation" => return Err(not_here("files that belong to others than the bucket's owner")),
            "EncryptionConfiguration" => return Err(not_here("encryption with a key of its own")),
            _ => return Err(unknown(name)),
        }
    }
    place.filter(|p| !p.is_empty()).ok_or_else(malformed)
}
/// One condition, or several in And.
fn filter(xml: &str, r: &mut Rule) -> Result<(), No> {
    let mut one = |name: &str, x: &str| -> Result<(), No> {
        match name {
            "Prefix" => r.prefix = text(x)?,
            "Tag" => {
                let all = parts(x)?;
                let of = |name| all.iter().find(|p| p.0 == name).ok_or_else(malformed).and_then(|p| text(p.1));
                r.tags.push((of("Key")?, of("Value")?));
            }
            _ => return Err(unknown(name)),
        }
        Ok(())
    };
    match parts(xml)?[..] {
        [] => Ok(()),
        [("And", all)] => parts(all)?.into_iter().try_for_each(|(name, x)| one(name, x)),
        [(name, x)] => one(name, x),
        _ => Err(invalid("A Filter has one condition, or several in And.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn place(id: &str, to: &str) -> Target {
        Target { id: id.into(), to: to.into(), ..Target::default() }
    }
    fn whole(rules: &str) -> String {
        format!("<?xml version=\"1.0\"?><ReplicationConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Role>r</Role>{rules}</ReplicationConfiguration>")
    }
    fn code(r: Result<(String, Vec<(String, Rule)>), No>) -> &'static str {
        r.err().map_or("", |e| e.code)
    }
    const TO: &str = "<Destination><Bucket>arn:aws:s3:::copy</Bucket></Destination>";
    #[test]
    fn rules_come_back() {
        let all = [place("7", "copy"), place("8", "other")];
        let tags = vec![("a&".to_string(), "1".to_string()), ("b".to_string(), "".to_string())];
        let r = Rule { id: "x<y".into(), priority: 3, on: true, prefix: "in/ü ".into(), tags, existing: true, ..Rule::default() };
        for r in [r.clone(), Rule { tags: vec![r.tags[0].clone()], prefix: String::new(), on: false, ..r.clone() }, Rule { tags: vec![], deletes: true, named: "arn:aws:s3:::other".into(), ..r }] {
            let (role, back) = read(&whole(&write(&all[1], &r)), &all).unwrap_or_else(|e| panic!("{}", e.code));
            assert_eq!((&role[..], &back[..]), ("r", &[("8".to_string(), r)][..]));
        }
    }
    #[test]
    fn what_is_not_understood_is_refused() {
        let all = [place("7", "copy")];
        let of = |inside: &str| read(&whole(&format!("<Rule><Status>Enabled</Status>{inside}</Rule>")), &all);
        // the first version of the setting copies deletes unless it is told not to
        assert!(of(&format!("<Prefix>a</Prefix>{TO}")).is_ok_and(|r| r.1[0].1.deletes && r.1[0].1.prefix == "a" && r.1[0].1.id == "rule-1"));
        assert!(of(&format!("<Filter/>{TO}")).is_ok_and(|r| !r.1[0].1.deletes));
        assert_eq!(code(of("")), "MalformedXML");
        assert_eq!(code(of("<Destination><Bucket>arn:aws:s3:::none</Bucket></Destination>")), "ReplicationDestinationNotFoundError");
        assert_eq!(code(of(&format!("<Shape>x</Shape>{TO}"))), "MalformedXML");
        assert_eq!(code(of(&format!("<DeleteReplication><Status>Enabled</Status></DeleteReplication>{TO}"))), "NotImplemented");
        assert_eq!(code(of("<Destination><Bucket>arn:aws:s3:::copy</Bucket><StorageClass>GLACIER</StorageClass></Destination>")), "NotImplemented");
        let twice = format!("<Rule><Status>Enabled</Status>{TO}</Rule>").repeat(2);
        assert_eq!(code(read(&whole(&twice), &all)), "InvalidRequest");
        assert_eq!(code(read(&whole(""), &all)), "MalformedXML");
        assert_eq!(code(read("<x/>", &all)), "MalformedXML");
    }
}

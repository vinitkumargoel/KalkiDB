//! Rules by which old files go: ?lifecycle of a bucket. What they mean is in files/rules.rs, and here is how S3 writes them.
//!
//! What is not understood is refused, wherever it stands: a condition that was passed over would delete files that it should keep.
use super::no::{No, no, no_bucket, not_here};
use super::xml::{body, malformed, page, put as element, unescaped};
use super::{Call, dates, escape, plain};
use crate::doors::files::rules::{self, Move, Rule};
use crate::doors::files::tiers;
use crate::doors::files::{Card, Files};
use crate::doors::web_server::{Answer, Method};
use crate::types::date::{DAY, days};

/// Files below 128 KB stay where they are, unless a rule says something of sizes (files/rules.rs). Programs look for this word.
const SMALLEST: &str = "x-amz-transition-default-minimum-object-size: all_storage_classes_128K\r\n";

/// GET, PUT and DELETE ?lifecycle
pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    let sent = body(c)?;
    match c.r.method {
        Method::Get | Method::Head => {
            let bucket = c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
            let all = rules::of(&bucket)?;
            if all.is_empty() {
                return Err(no("404 Not Found", "NoSuchLifecycleConfiguration", "This bucket has no rules for old files."));
            }
            let mut a = page("LifecycleConfiguration", &all.iter().map(write).collect::<String>());
            a.more = SMALLEST.into();
            Ok(a)
        }
        Method::Put => {
            let all = read(&sent)?;
            rules::check(&all).map_err(refused)?;
            if c.r.header("x-amz-transition-default-minimum-object-size").is_some_and(|s| s != "all_storage_classes_128K") {
                return Err(not_here("another size from which on files are moved: say it in the rule, with ObjectSizeGreaterThan"));
            }
            let there = tiers::all(&c.files.srv)?;
            if let Some(t) = rules::tiers_of(&all).find(|t| there.iter().all(|x| x.name != *t)) {
                let names: Vec<_> = there.iter().map(|t| &t.name[..]).collect();
                let has = if names.is_empty() { "has none yet: an administrator adds it".to_string() } else { format!("has {}", names.join(", ")) };
                return Err(no("400 Bad Request", "InvalidStorageClass", format!("There is no cheaper storage {t} that files could be moved to. This server {has}.")));
            }
            if !rules::set(&mut c.files, &c.bucket, Some(all))? {
                return Err(no_bucket());
            }
            Ok(plain("200 OK", SMALLEST.into()))
        }
        Method::Delete => {
            if !rules::set(&mut c.files, &c.bucket, None)? {
                return Err(no_bucket());
            }
            Ok(plain("204 No Content", String::new()))
        }
        _ => Err(not_here("this kind of request for rules on old files")),
    }
}
/// The header that says when a file goes, if a rule of its bucket says so.
pub fn expiration(files: &mut Files, card: &Card) -> String {
    // (an answer without it is no worse than one that could not be given)
    files.bucket(&card.bucket).ok().flatten().map_or(String::new(), |b| expires(&b, card))
}
/// The same with the document of the bucket.
pub fn expires(bucket: &[u8], card: &Card) -> String {
    let all = rules::of(bucket).unwrap_or_default();
    rules::end_of(&all, card).map_or(String::new(), |(at, id)| format!("x-amz-expiration: expiry-date=\"{}\", rule-id=\"{}\"\r\n", dates::http(at), escape(id.as_bytes(), true)))
}
fn refused(why: impl Into<String>) -> No {
    no("400 Bad Request", "InvalidRequest", why)
}

// ---- writing ----

fn write(r: &Rule) -> String {
    let mut o = String::new();
    let days = |o: &mut String, name: &str, n: Option<i64>| {
        if let Some(n) = n {
            element(o, name, &n.to_string());
        }
    };
    element(&mut o, "ID", &r.id);
    // each condition stands alone, or several in And
    let mut all: Vec<String> = vec![];
    if !r.prefix.is_empty() {
        all.push(format!("<Prefix>{}</Prefix>", super::xml::escaped(&r.prefix)));
    }
    for (k, v) in &r.tags {
        let mut t = String::new();
        element(&mut t, "Key", k);
        element(&mut t, "Value", v);
        all.push(format!("<Tag>{t}</Tag>"));
    }
    for (name, n) in [("ObjectSizeGreaterThan", r.over), ("ObjectSizeLessThan", r.under)] {
        all.extend(n.map(|n| format!("<{name}>{n}</{name}>")));
    }
    o.push_str(&match all.len() {
        0 => "<Filter><Prefix></Prefix></Filter>".to_string(),
        1 => format!("<Filter>{}</Filter>", all[0]),
        _ => format!("<Filter><And>{}</And></Filter>", all.concat()),
    });
    element(&mut o, "Status", if r.on { "Enabled" } else { "Disabled" });
    if r.days.is_some() || r.date.is_some() || r.markers {
        o.push_str("<Expiration>");
        days(&mut o, "Days", r.days);
        if let Some(d) = r.date {
            element(&mut o, "Date", &dates::iso(d));
        }
        if r.markers {
            element(&mut o, "ExpiredObjectDeleteMarker", "true");
        }
        o.push_str("</Expiration>");
    }
    for m in &r.moves {
        o.push_str("<Transition>");
        days(&mut o, "Days", m.days);
        if let Some(d) = m.date {
            element(&mut o, "Date", &dates::iso(d));
        }
        element(&mut o, "StorageClass", &m.to);
        o.push_str("</Transition>");
    }
    for m in &r.old_moves {
        o.push_str("<NoncurrentVersionTransition>");
        days(&mut o, "NoncurrentDays", m.days);
        days(&mut o, "NewerNoncurrentVersions", m.kept);
        element(&mut o, "StorageClass", &m.to);
        o.push_str("</NoncurrentVersionTransition>");
    }
    if r.old_days.is_some() {
        o.push_str("<NoncurrentVersionExpiration>");
        days(&mut o, "NoncurrentDays", r.old_days);
        days(&mut o, "NewerNoncurrentVersions", r.old_kept);
        o.push_str("</NoncurrentVersionExpiration>");
    }
    if r.parts_days.is_some() {
        o.push_str("<AbortIncompleteMultipartUpload>");
        days(&mut o, "DaysAfterInitiation", r.parts_days);
        o.push_str("</AbortIncompleteMultipartUpload>");
    }
    format!("<Rule>{o}</Rule>")
}

// ---- reading ----

/// An element has at most so many others in it.
const MOST_INSIDE: usize = 20;

/// The elements in this one, by their names without prefixes, and what is in each. An error: there is something else, too. (Also for
/// replication.rs and batch.rs, which have the same form.)
pub(super) fn inside(xml: &str) -> Result<Vec<(&str, &str)>, No> {
    let (mut all, mut left, mut others) = (vec![], xml.trim_start(), 0);
    while !left.is_empty() {
        if let Some(r) = left.strip_prefix("<!--") {
            left = r.split_once("-->").ok_or_else(malformed)?.1.trim_start();
            continue;
        }
        let (tag, rest) = left.strip_prefix('<').and_then(|l| l.split_once('>')).ok_or_else(malformed)?;
        let (open, empty) = tag.strip_suffix('/').map_or((tag, false), |t| (t, true));
        let name = open.split_ascii_whitespace().next().filter(|n| !n.starts_with(['/', '!', '?'])).ok_or_else(malformed)?;
        let short = name.rsplit(':').next().unwrap_or(name);
        // (rules and tags are counted where they are checked, and of all else no element has nearly so many)
        others += !matches!(short, "Rule" | "Tag" | "Transition" | "NoncurrentVersionTransition") as usize;
        if others > MOST_INSIDE {
            return Err(unknown(short));
        }
        if empty {
            all.push((short, ""));
            left = rest.trim_start();
            continue;
        }
        // (none of the elements here has one of its own name in it, but one whose name only begins so, as Report has a ReportScope)
        let is_end = |at: &usize| rest[at + 2 + name.len()..].split_once('>').is_some_and(|t| t.0.trim().is_empty());
        let end = rest.match_indices(&format!("</{name}")).map(|m| m.0).find(is_end).ok_or_else(malformed)?;
        let (_, behind) = rest[end..].split_once('>').ok_or_else(malformed)?;
        all.push((short, &rest[..end]));
        left = behind.trim_start();
    }
    Ok(all)
}
/// The text of an element, with the spaces around it: they can be a part of a prefix or a tag.
pub(super) fn text(s: &str) -> Result<String, No> {
    unescaped(s).ok_or_else(malformed)
}
pub(super) fn number(name: &str, s: &str) -> Result<Option<i64>, No> {
    let n = text(s)?.trim().parse::<i64>().ok().filter(|n| *n >= 0);
    n.map(Some).ok_or_else(|| no("400 Bad Request", "InvalidArgument", format!("{name} has to be a whole number.")))
}
/// What there can be several of.
const MANY: [&str; 4] = ["Tag", "Rule", "Transition", "NoncurrentVersionTransition"];
/// A word that must not be there twice, or it is not clear which one holds.
fn once(all: &[(&str, &str)]) -> Result<(), No> {
    let twice = all.iter().enumerate().any(|(i, (n, _))| !MANY.contains(n) && all[..i].iter().any(|(m, _)| m == n));
    if twice { Err(malformed()) } else { Ok(()) }
}
/// The elements in this one, each once.
pub(super) fn parts(xml: &str) -> Result<Vec<(&str, &str)>, No> {
    let all = inside(xml)?;
    once(&all)?;
    Ok(all)
}
fn unknown(name: &str) -> No {
    no("400 Bad Request", "MalformedXML", format!("There can't be {name} here."))
}
/// Reads what a program sends.
fn read(xml: &str) -> Result<Vec<Rule>, No> {
    let xml = xml.trim_start_matches('\u{feff}').trim_start();
    let xml = if xml.starts_with("<?xml") { xml.split_once("?>").ok_or_else(malformed)?.1 } else { xml };
    let whole = inside(xml)?;
    // (LifecycleConfiguration is its name, and BucketLifecycleConfiguration that in some descriptions)
    let [("LifecycleConfiguration" | "BucketLifecycleConfiguration", all)] = whole[..] else { return Err(malformed()) };
    parts(all)?.into_iter().map(|(name, r)| if name == "Rule" { rule(r) } else { Err(unknown(name)) }).collect()
}
fn rule(xml: &str) -> Result<Rule, No> {
    let (mut r, mut on, mut which) = (Rule::default(), None, 0);
    for (name, x) in parts(xml)? {
        match name {
            "ID" => r.id = text(x)?.trim().into(),
            "Status" => {
                on = match text(x)?.trim() {
                    "Enabled" => Some(true),
                    "Disabled" => Some(false),
                    _ => return Err(malformed()),
                }
            }
            // (without a filter, as it was in the beginning)
            "Prefix" => (r.prefix, which) = (text(x)?, which + 1),
            "Filter" => {
                which += 1;
                filter(x, &mut r)?;
            }
            "Expiration" => {
                for (name, x) in parts(x)? {
                    match name {
                        "Days" => r.days = number(name, x)?,
                        "Date" => r.date = Some(date(&text(x)?)?),
                        "ExpiredObjectDeleteMarker" => r.markers = yes(x)?,
                        _ => return Err(unknown(name)),
                    }
                }
            }
            "NoncurrentVersionExpiration" => {
                for (name, x) in parts(x)? {
                    match name {
                        "NoncurrentDays" => r.old_days = number(name, x)?,
                        "NewerNoncurrentVersions" => r.old_kept = number(name, x)?,
                        _ => return Err(unknown(name)),
                    }
                }
            }
            "AbortIncompleteMultipartUpload" => {
                for (name, x) in parts(x)? {
                    match name {
                        "DaysAfterInitiation" => r.parts_days = number(name, x)?,
                        _ => return Err(unknown(name)),
                    }
                }
            }
            "Transition" => r.moves.push(moves(x, "Days", "Date", "")?),
            "NoncurrentVersionTransition" => r.old_moves.push(moves(x, "NoncurrentDays", "", "NewerNoncurrentVersions")?),
            _ => return Err(unknown(name)),
        }
    }
    // (one that says for which files it is in no way, or in two, would be for all)
    if which != 1 {
        return Err(no("400 Bad Request", "MalformedXML", "A rule needs a Filter, which may be empty: then it is for all files."));
    }
    r.on = on.ok_or_else(malformed)?;
    Ok(r)
}
/// When files are moved, and where to. The names of what it can have.
fn moves(xml: &str, days: &str, day: &str, kept: &str) -> Result<Move, No> {
    let mut m = Move::default();
    for (name, x) in parts(xml)? {
        match name {
            "StorageClass" => m.to = text(x)?.trim().into(),
            n if n == days => m.days = number(name, x)?,
            n if n == day => m.date = Some(date(&text(x)?)?),
            n if n == kept => m.kept = number(name, x)?,
            _ => return Err(unknown(name)),
        }
    }
    Ok(m)
}
/// One condition, or several in And.
fn filter(xml: &str, r: &mut Rule) -> Result<(), No> {
    match parts(xml)?[..] {
        [] => Ok(()),
        [("And", all)] => {
            let all = parts(all)?;
            if all.is_empty() {
                return Err(malformed());
            }
            all.into_iter().try_for_each(|(name, x)| condition(name, x, r))
        }
        [(name, x)] => condition(name, x, r),
        _ => Err(no("400 Bad Request", "MalformedXML", "A Filter has one condition, or several in And.")),
    }
}
fn condition(name: &str, x: &str, r: &mut Rule) -> Result<(), No> {
    match name {
        "Prefix" => r.prefix = text(x)?,
        "Tag" => {
            let all = parts(x)?;
            let one = |name| all.iter().find(|p| p.0 == name).ok_or_else(malformed).and_then(|p| text(p.1));
            if all.len() != 2 {
                return Err(malformed());
            }
            r.tags.push((one("Key")?, one("Value")?));
        }
        "ObjectSizeGreaterThan" => r.over = number(name, x)?,
        "ObjectSizeLessThan" => r.under = number(name, x)?,
        _ => return Err(unknown(name)),
    }
    Ok(())
}
pub(super) fn yes(x: &str) -> Result<bool, No> {
    match text(x)?.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(malformed()),
    }
}
/// A day: 2026-12-30, with or without the midnight that it begins with.
fn date(s: &str) -> Result<i64, No> {
    let wrong = || no("400 Bad Request", "InvalidArgument", "Date has to be a midnight in UTC, as 2026-12-30T00:00:00Z.");
    let s = s.trim();
    let (day, time) = s.split_at_checked(10).ok_or_else(wrong)?;
    let zeros = |t: &str| t.strip_prefix("T00:00:00").is_some_and(|t| t.strip_prefix('.').map_or(t, |f| f.trim_start_matches('0')).trim_start_matches(['Z']).is_empty() || t == "+00:00");
    let n: Vec<i64> = day.split('-').filter(|p| p.bytes().all(|c| c.is_ascii_digit())).filter_map(|p| p.parse().ok()).collect();
    let ([y, m, d], true) = (&n[..], time.is_empty() || zeros(time)) else { return Err(wrong()) };
    if !(1970..=9999).contains(y) || !(1..=12).contains(m) || !(1..=31).contains(d) {
        return Err(wrong());
    }
    let at = days(*y, *m, *d) * DAY;
    // (31 February is no day)
    if dates::iso(at).starts_with(day) { Ok(at) } else { Err(wrong()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn whole(rules: &str) -> String {
        format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<LifecycleConfiguration xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\">{rules}</LifecycleConfiguration>\n")
    }
    fn one(inside: &str) -> Result<Rule, No> {
        let all = read(&whole(&format!("<Rule>{inside}</Rule>")))?;
        rules::check(&all).map_err(refused)?;
        Ok(all[0].clone())
    }
    const REST: &str = "<Status>Enabled</Status><Expiration><Days>3</Days></Expiration>";
    #[test]
    fn rules_come_back() {
        let all = [
            Rule { id: "a & <b>".into(), on: true, days: Some(3), ..Rule::default() },
            Rule { id: "b".into(), prefix: "logs/ü ".into(), date: Some(20_000 * DAY), parts_days: Some(2), ..Rule::default() },
            Rule { id: "c".into(), on: true, over: Some(0), old_days: Some(4), old_kept: Some(5), ..Rule::default() },
            Rule { id: "d".into(), on: true, tags: vec![("a".into(), "".into()), ("b".into(), "&".into())], under: Some(9), days: Some(1), ..Rule::default() },
            Rule { id: "e".into(), on: true, prefix: "x".into(), markers: true, ..Rule::default() },
            Rule {
                id: "f".into(),
                on: true,
                moves: vec![Move { days: Some(0), to: "WARM".into(), ..Move::default() }, Move { days: Some(30), to: "COLD".into(), ..Move::default() }],
                old_moves: vec![Move { days: Some(2), kept: Some(3), to: "COLD".into(), ..Move::default() }],
                ..Rule::default()
            },
            Rule { id: "g".into(), on: true, moves: vec![Move { date: Some(20_000 * DAY), to: "COLD".into(), ..Move::default() }], ..Rule::default() },
        ];
        assert_eq!(read(&whole(&all.iter().map(write).collect::<String>())).unwrap(), all);
    }
    #[test]
    fn conditions_are_not_passed_over() {
        let with = |filter: &str| one(&format!("{filter}{REST}"));
        assert_eq!(with("<Filter/>").unwrap().prefix, "");
        assert_eq!(with("<Prefix>a</Prefix>").unwrap().prefix, "a");
        assert_eq!(with("<Filter >\n <Prefix>a/</Prefix> <!-- c -->\n</Filter>").unwrap().prefix, "a/");
        assert_eq!(with("<x:Filter><x:Prefix>a</x:Prefix></x:Filter>").unwrap().prefix, "a");
        for bad in [
            "",
            "<Prefix>a</Prefix><Filter/>",
            "<Filter><prefix>a</prefix></Filter>",
            "<Filter><Suffix>a</Suffix></Filter>",
            "<Filter>a</Filter>",
            "<Filter><Prefix>a</Prefix><Tag><Key>k</Key><Value>v</Value></Tag></Filter>",
            "<Filter><Prefix>a</Prefix><Prefix>b</Prefix></Filter>",
            "<Filter><And></And></Filter>",
            "<Filter><And><Prefix>a</Prefix><Other>1</Other></And></Filter>",
            "<Filter><And><Prefix>a</Prefix></And><Prefix>b</Prefix></Filter>",
            "<Filter><Tag><Key>k</Key></Tag></Filter>",
            "<Filter><Prefix><b>a</b></Prefix></Filter>",
            "<Filter><Prefix>a</Filter>",
            "<Filter><ObjectSizeLessThan>-1</ObjectSizeLessThan></Filter>",
            "<Filter><ObjectSizeGreaterThan></ObjectSizeGreaterThan></Filter>",
            "<Filter/><Filter/>",
            "<Filter/><Note>x</Note>",
        ] {
            assert!(with(bad).is_err(), "{bad}");
        }
        let code = |x: &str| one(&format!("<Filter/><Status>Enabled</Status>{x}")).unwrap_err().code;
        assert_eq!(one("<Filter/><Status>Enabled</Status><Transition><Days>1</Days><StorageClass>COLD</StorageClass></Transition>").unwrap().moves[0].to, "COLD");
        assert_eq!(code("<Transition><Days>1</Days></Transition>"), "InvalidRequest");
        assert_eq!(code("<NoncurrentVersionTransition/>"), "InvalidRequest");
        assert_eq!(code("<Transition><Days>1</Days><Hours>1</Hours><StorageClass>COLD</StorageClass></Transition>"), "MalformedXML");
        assert_eq!(code("<Transition><Days>5</Days><StorageClass>COLD</StorageClass></Transition><Expiration><Days>5</Days></Expiration>"), "InvalidRequest");
        assert_eq!(code(""), "InvalidRequest");
        assert_eq!(code("<Expiration><Days>0</Days></Expiration>"), "InvalidRequest");
        assert_eq!(code("<Expiration><Days>1.5</Days></Expiration>"), "InvalidArgument");
        assert_eq!(code("<Expiration><Hours>1</Hours></Expiration>"), "MalformedXML");
        assert!(one("<Filter/><Status>enabled</Status><Expiration><Days>1</Days></Expiration>").is_err());
        for broken in ["", "<", "<a", "<LifecycleConfiguration>", "<LifecycleConfiguration/><x/>", "<LifecycleConfiguration><Rule></LifecycleConfiguration>", "x<LifecycleConfiguration/>", "<Rule/>"] {
            assert!(read(broken).is_err(), "{broken}");
        }
    }
    #[test]
    fn days_of_the_year() {
        for good in ["2026-12-30", "2026-12-30T00:00:00Z", "2026-12-30T00:00:00.000Z", "2026-12-30T00:00:00+00:00", " 2026-12-30T00:00:00 "] {
            assert_eq!(date(good).ok(), Some(20_817 * DAY), "{good}");
        }
        for bad in ["", "2026-12-30T01:00:00Z", "2026-02-31", "2026-13-01", "26-12-30", "2026-12-3", "2026-12-30T00:00:00+01:00", "2026-12-30T00:00:00.5Z", "+026-12-30", "é026-12-30"] {
            assert!(date(bad).is_err(), "{bad}");
        }
    }
}

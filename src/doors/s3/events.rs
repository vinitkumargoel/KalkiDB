//! Whom the server tells of changes: ?notification of a bucket, S3's own setting. It names targets of the server (doors/files/events/targets),
//! each as a queue: `arn:kalkidb:sqs::<name>:<kind>`, or as MinIO writes it. The web addresses that a bucket has of its own, which are set
//! with the command manageFileEvents, don't show here, and stay whatever a program sets.
use super::allow::Act;
use super::no::{No, denied, no, no_bucket, not_here};
use super::xml::{all, body, malformed, page, put as element, unescaped};
use super::{Call, plain};
use crate::base::err::BAD_VALUE;
use crate::doors::files::events::rules::{self, Rule, new_id};
use crate::doors::files::events::targets;
use crate::doors::web_server::{Answer, Method};

/// Those that only Amazon has.
const SERVICES: [&str; 4] = ["TopicConfiguration", "CloudFunctionConfiguration", "LambdaFunctionConfiguration", "EventBridgeConfiguration"];

pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    match c.r.method {
        Method::Get | Method::Head => show(c),
        Method::Put => set(c),
        _ => Err(not_here("the setting notification of a bucket")),
    }
}
fn show(c: &mut Call) -> Result<Answer, No> {
    body(c)?;
    let all = rules::of(&c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?);
    // (where they go is for whoever sets them. That there are none, any key may know, as programs ask for all settings)
    if !all.is_empty() && c.allow(Act::PutBucketNotification, &c.bucket, "").is_err() {
        return Err(denied("This key may not see whom this bucket tells of its files."));
    }
    let mut o = String::new();
    for r in &all {
        o.push_str("<QueueConfiguration>");
        element(&mut o, "Id", &r.id);
        element(&mut o, "Queue", &r.arn);
        r.events.iter().for_each(|e| element(&mut o, "Event", e));
        if !r.prefix.is_empty() || !r.suffix.is_empty() {
            o.push_str("<Filter><S3Key>");
            for (k, v) in [("prefix", &r.prefix), ("suffix", &r.suffix)].iter().filter(|p| !p.1.is_empty()) {
                o.push_str("<FilterRule>");
                element(&mut o, "Name", k);
                element(&mut o, "Value", v);
                o.push_str("</FilterRule>");
            }
            o.push_str("</S3Key></Filter>");
        }
        o.push_str("</QueueConfiguration>");
    }
    Ok(page("NotificationConfiguration", &o))
}
fn refused(why: impl Into<String>) -> No {
    no("400 Bad Request", "InvalidArgument", why)
}
/// Reads one QueueConfiguration.
fn sent(xml: &str) -> Result<Rule, No> {
    let list = |xml: &str, name: &str| all(xml, name).into_iter().map(unescaped).collect::<Option<Vec<_>>>().ok_or_else(malformed);
    let arns = list(xml, "Queue")?;
    let [arn] = &arns[..] else { return Err(malformed()) };
    let arn = arn.trim();
    let Some((target, _)) = targets::of_arn(arn) else {
        return Err(if arn.starts_with("arn:aws") { amazon() } else { refused(format!("\"{arn}\" names no target. One looks like arn:kalkidb:sqs::<name>:<kind>.")) });
    };
    let id = list(xml, "Id")?.pop().filter(|i| !i.is_empty()).unwrap_or_else(new_id);
    let events = list(xml, "Event")?.iter().map(|e| e.trim().to_string()).collect();
    let mut r = Rule { id, target: target.into(), arn: arn.into(), events, ..Rule::default() };
    for f in all(xml, "FilterRule") {
        let (names, values) = (list(f, "Name")?, list(f, "Value")?);
        let ([name], [value]) = (&names[..], &values[..]) else { return Err(malformed()) };
        let to = match &name.trim().to_ascii_lowercase()[..] {
            "prefix" => &mut r.prefix,
            "suffix" => &mut r.suffix,
            _ => return Err(refused("The name of a filter rule is prefix or suffix.")),
        };
        if !to.is_empty() {
            return Err(refused("A filter has one prefix and one suffix at most."));
        }
        *to = value.clone();
    }
    Ok(r)
}
fn amazon() -> No {
    let why = "KalkiDB can't reach Amazon's queues, topics and functions. Make a target with db.adminCommand({manageFileTargets: \"create\", …}) or on the dashboard, and name it in a QueueConfiguration as arn:kalkidb:sqs::<name>:<kind>. \
        For a web address of one bucket there is also manageFileEvents.";
    no("501 Not Implemented", "NotImplemented", why)
}
fn set(c: &mut Call) -> Result<Answer, No> {
    let b = body(c)?;
    let Some(inside) = all(&b, "NotificationConfiguration").first().copied() else { return Err(malformed()) };
    if SERVICES.iter().any(|s| !all(inside, s).is_empty()) {
        return Err(amazon());
    }
    let new = all(inside, "QueueConfiguration").into_iter().map(sent).collect::<Result<Vec<_>, _>>()?;
    // (it replaces all of them; many programs send none to a bucket that has none)
    if new.is_empty() && rules::of(&c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?).is_empty() {
        return Ok(plain("200 OK", String::new()));
    }
    let done = rules::change(&mut c.files, &c.bucket, |all| {
        *all = new;
        Ok(())
    });
    match done {
        Ok(true) => Ok(plain("200 OK", String::new())),
        Ok(false) => Err(no_bucket()),
        Err(e) if e.code == BAD_VALUE => Err(refused(e.msg)),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_configuration_is_read() {
        let xml = "<Id>a</Id><Queue>arn:minio:sqs::main:kafka</Queue><Event>s3:ObjectCreated:*</Event><Event>s3:ObjectRemoved:Delete</Event>\
            <Filter><S3Key><FilterRule><Name>Prefix</Name><Value>in &amp; out/</Value></FilterRule><FilterRule><Name>suffix</Name><Value>.png</Value></FilterRule></S3Key></Filter>";
        let r = sent(xml).unwrap_or_else(|_| panic!());
        assert_eq!((&r.id[..], &r.target[..], &r.prefix[..], &r.suffix[..], r.events.len()), ("a", "main", "in & out/", ".png", 2));
        for (a, b) in [("Prefix", "infix"), ("suffix", "prefix"), ("arn:minio:sqs::main:kafka", "main"), ("arn:minio", "arn:aws"), ("<Queue>", "<Queue>x</Queue><Queue>")] {
            assert!(sent(&xml.replacen(a, b, 1)).is_err(), "{b}");
        }
    }
}

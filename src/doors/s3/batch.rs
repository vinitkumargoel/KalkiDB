//! Jobs that copy many files, as programs for S3 Batch Operations make them: POST, GET /v20180820/jobs, and what is below it. This is another
//! part of S3 with an address of its own ("S3 Control"), and each of its requests names an account, which no other request does. What a job is
//! and who carries it out, files/jobs says.
//!
//! Of the things that such a job can do, KalkiDB has the copy. All others are refused, and so is what a copy could have beside it.
use super::keys::Level;
use super::lifecycle::{inside, number, parts, text, yes};
use super::no::{No, denied, invalid, no, no_bucket, not_here};
use super::xml::{body, malformed, put};
use super::{Call, dates};
use crate::base::err::DUP;
use crate::base::hash::{hex, sha256};
use crate::doors::files::jobs::{self, Job, Manifest, State, Target, Who};
use crate::doors::web_server::{Answer, Method, Peer, answer as of_kind};
use crate::replication::files::elsewhere;

const ROOT: &str = "v20180820";
const LIST: &str = "S3BatchOperations_CSV_20180820";

pub fn is_one(c: &Call) -> bool {
    path(c).is_some()
}
/// What comes behind the version in the path. None: it is no request of this kind.
fn path(c: &Call) -> Option<String> {
    let account = c.r.header("x-amz-account-id")?;
    // (programs put the account before the name of the host, where it looks like the name of a bucket)
    let rest = if c.hosted && c.bucket == account { c.key.strip_prefix(ROOT)?.strip_prefix('/')? } else { Some(&c.key[..]).filter(|_| c.bucket == ROOT)? };
    Some(rest.trim_end_matches('/').into())
}
fn page(name: &str, inside: &str) -> Answer {
    of_kind("application/xml", format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{name} xmlns=\"http://awss3control.amazonaws.com/doc/2018-08-20/\">{inside}</{name}>").into())
}
fn bad(why: &str) -> No {
    no("400 Bad Request", "BadRequestException", why)
}
/// `from`: who asks.
pub fn answer(c: &mut Call, from: &Peer) -> Result<Answer, No> {
    if !matches!(c.r.method, Method::Get)
        && let Some(host) = elsewhere(&c.files.srv)
    {
        return Err(no("503 Service Unavailable", "ServiceUnavailable", format!("This member of the replica set only reads. The primary is {host}.")));
    }
    let path = path(c).unwrap_or_default();
    match (c.r.method, &path.split('/').collect::<Vec<_>>()[..]) {
        (Method::Post, ["jobs"]) => create(c, from),
        (Method::Get, ["jobs"]) => list(c),
        (Method::Get, ["jobs", id]) => describe(c, id),
        (Method::Post, ["jobs", id, "status"]) => set_status(c, id),
        (Method::Post, ["jobs", id, "priority"]) => set_priority(c, id),
        _ => Err(not_here("S3 Control, but for jobs that copy files")),
    }
}
/// What is in the outermost element of a body.
fn whole<'a>(xml: &'a str, name: &str) -> Result<&'a str, No> {
    let xml = xml.trim_start_matches('\u{feff}').trim_start();
    let xml = if xml.starts_with("<?xml") { xml.split_once("?>").ok_or_else(malformed)?.1 } else { xml };
    match inside(xml)?[..] {
        [(n, x)] if n == name => Ok(x),
        _ => Err(malformed()),
    }
}
/// The bucket and the key in arn:aws:s3:::bucket/key.
fn arn(s: &str) -> Result<(String, String), No> {
    let s = text(s)?;
    let rest = s.trim().strip_prefix("arn:").and_then(|r| r.split_once(":s3:::")).map(|r| r.1).filter(|r| !r.is_empty()).ok_or_else(|| bad("A bucket or a file is named as arn:aws:s3:::bucket/key here."))?;
    let (b, k) = rest.split_once('/').unwrap_or((rest, ""));
    Ok((b.into(), k.into()))
}
fn create(c: &mut Call, from: &Peer) -> Result<Answer, No> {
    let sent = body(c)?;
    let who = Who::Key(c.signed.key.id.clone(), from.client, from.server);
    let (mut job, mut to, mut token) = (Job::new(who), None, String::new());
    for (name, x) in parts(whole(&sent, "CreateJobRequest")?)? {
        match name {
            "ConfirmationRequired" => job.state = if yes(x)? { State::Asks } else { State::Waits },
            "Operation" => to = Some(copy(x)?),
            "Report" => {
                if parts(x)?.iter().any(|p| *p == ("Enabled", "true")) {
                    return Err(not_here("reports of jobs as files. Send Enabled: false: manageFileJobs: \"get\" and the dashboard name each file that failed"));
                }
            }
            "ClientRequestToken" => token = text(x)?,
            "Manifest" => job.list = Some(manifest(x)?),
            "ManifestGenerator" => generator(x, &mut job)?,
            "Description" => job.label = text(x)?,
            "Priority" => job.priority = number(name, x)?.unwrap_or(0),
            // (there are no roles: a job has the rights of the key that makes it)
            "RoleArn" => {}
            _ => return Err(not_here(&format!("{name} of a job"))),
        }
    }
    let (bucket, prefix) = to.ok_or_else(|| bad("The job says nothing of what is to be done (Operation)."))?;
    let may = |c: &Call, b: &str, l: Level| if c.signed.key.may(Some(b), l) { Ok(()) } else { Err(denied(format!("This key may not {} the bucket {b}.", if l == Level::Read { "read" } else { "write to" }))) };
    if let Some(l) = &mut job.list {
        may(c, &l.bucket, Level::Read)?;
        c.files.bucket(&l.bucket)?.ok_or_else(no_bucket)?;
        let card = c.files.card(&l.bucket, &l.key)?.filter(|f| f.etag == l.etag).ok_or_else(|| bad("The manifest is not there, or has another ETag."))?;
        let content = c.files.open(&card, 0, card.size)?.ok_or_else(|| bad("The manifest can't be read."))?;
        job.bucket = jobs::bucket_of(content)?.ok_or_else(|| bad("The manifest is empty."))?;
    } else if job.bucket.is_empty() {
        return Err(bad("The job says nothing of the files that it is for (Manifest, ManifestGenerator)."));
    }
    may(c, &job.bucket, Level::Read)?;
    may(c, &bucket, Level::Write)?;
    // (the whole key stays, and what is asked for comes before it)
    let before = if prefix.is_empty() { String::new() } else { format!("{prefix}/") };
    job.to = Some(Target { bucket, prefix: format!("{before}{}", job.prefix), over: true });
    // whoever didn't get the answer sends the same once more, with the same word
    if !token.is_empty() {
        let b = hex(&sha256(format!("{}\n{token}", c.signed.key.id).as_bytes()));
        job.id = [&b[..8], &b[8..12], &b[12..16], &b[16..20], &b[20..32]].join("-");
    }
    let id = job.id.clone();
    match jobs::make(&mut c.files, job) {
        Err(e) if e.code != DUP => return Err(if e.code == crate::base::err::BAD_VALUE { bad(&e.msg) } else { e.into() }),
        _ => {}
    }
    let mut o = String::new();
    put(&mut o, "JobId", &id);
    Ok(page("CreateJobResult", &o))
}
/// The bucket that copies go to, and what comes before their keys.
fn copy(x: &str) -> Result<(String, String), No> {
    let all = parts(x)?;
    let [("S3PutObjectCopy", x)] = all[..] else {
        let name = all.first().map_or("nothing", |a| a.0);
        return Err(not_here(&format!("jobs that do {name}: they can copy (S3PutObjectCopy), and manageFileJobs can have files expire")));
    };
    let (mut to, mut prefix) = (None, String::new());
    for (name, x) in parts(x)? {
        let is = |all: &[&str]| text(x).is_ok_and(|t| all.contains(&t.trim()));
        match name {
            "TargetResource" => to = Some(arn(x)?.0),
            "TargetKeyPrefix" => prefix = text(x)?.trim_end_matches('/').into(),
            "MetadataDirective" if is(&["COPY"]) => {}
            "StorageClass" if is(&["STANDARD"]) => {}
            "CannedAccessControlList" if is(&["private", "bucket-owner-full-control"]) => {}
            "BucketKeyEnabled" if is(&["false"]) => {}
            _ => return Err(not_here(&format!("{name} of a job that copies, or not with this value"))),
        }
    }
    Ok((to.ok_or_else(|| bad("The copy has no TargetResource."))?, prefix))
}
fn manifest(x: &str) -> Result<Manifest, No> {
    let mut m = Manifest::default();
    for (name, x) in parts(x)? {
        match name {
            "Spec" => {
                for (name, x) in parts(x)? {
                    match name {
                        "Format" if text(x)?.trim() == LIST => {}
                        "Fields" => {
                            let all: Vec<_> = inside(x)?.iter().map(|f| f.1.trim()).collect();
                            if !matches!(all[..], ["Bucket", "Key"] | ["Bucket", "Key", "VersionId"]) {
                                return Err(not_here("a manifest with other fields than Bucket, Key and VersionId, in this order"));
                            }
                        }
                        _ => return Err(not_here(&format!("a manifest that is no {LIST}"))),
                    }
                }
            }
            "Location" => {
                for (name, x) in parts(x)? {
                    match name {
                        "ObjectArn" => (m.bucket, m.key) = arn(x)?,
                        "ETag" => m.etag = text(x)?.trim().trim_matches('"').into(),
                        _ => return Err(not_here(&format!("{name} of a manifest"))),
                    }
                }
            }
            _ => return Err(malformed()),
        }
    }
    Ok(m)
}
fn generator(x: &str, job: &mut Job) -> Result<(), No> {
    let [("S3JobManifestGenerator", x)] = parts(x)?[..] else { return Err(malformed()) };
    for (name, x) in parts(x)? {
        match name {
            "SourceBucket" => job.bucket = arn(x)?.0,
            "ExpectedBucketOwner" => {}
            "EnableManifestOutput" if !yes(x)? => {}
            "Filter" => {
                for (name, x) in parts(x)? {
                    match name {
                        "ObjectSizeGreaterThanBytes" => job.over = number(name, x)?,
                        "ObjectSizeLessThanBytes" => job.under = number(name, x)?,
                        "KeyNameConstraint" => match parts(x)?[..] {
                            [("MatchAnyPrefix", x)] => match inside(x)?[..] {
                                [(_, p)] => job.prefix = text(p)?,
                                _ => return Err(not_here("a job for several prefixes: make one for each")),
                            },
                            _ => return Err(not_here("a job for keys that end with something, or have it in them")),
                        },
                        _ => return Err(not_here(&format!("{name} as a filter of a job"))),
                    }
                }
            }
            _ => return Err(not_here(&format!("{name} of a job"))),
        }
    }
    Ok(())
}

// ---- looking ----

fn word(j: &Job) -> &'static str {
    match j.state {
        State::Asks => "Suspended",
        State::Waits => "Ready",
        State::Runs if j.counts.all < 0 => "Preparing",
        State::Runs => "Active",
        State::Done => "Complete",
        State::Failed => "Failed",
        State::Stopped => "Cancelled",
    }
}
/// Whoever has made a job sees it, and whoever manages the bucket that it is for.
fn may_see(c: &Call, j: &Job) -> bool {
    matches!(&j.who, Who::Key(id, ..) if *id == c.signed.key.id) || c.signed.key.may(Some(&j.bucket), Level::Manage)
}
fn find(c: &mut Call, id: &str) -> Result<Job, No> {
    let j = jobs::one(&mut c.files, id)?;
    j.filter(|j| may_see(c, j)).ok_or_else(|| no("404 Not Found", "NoSuchJob", "There is no such job."))
}
fn progress(j: &Job) -> String {
    let (mut o, n) = (String::new(), &j.counts);
    put(&mut o, "TotalNumberOfTasks", &n.all.max(0).to_string());
    put(&mut o, "NumberOfTasksSucceeded", &(n.done + n.passed).to_string());
    put(&mut o, "NumberOfTasksFailed", &n.failed.to_string());
    format!("<ProgressSummary>{o}</ProgressSummary>")
}
/// What a list says of a job, and its description too.
fn about(j: &Job) -> String {
    let mut o = String::new();
    put(&mut o, "JobId", &j.id);
    if !j.label.is_empty() {
        put(&mut o, "Description", &j.label);
    }
    put(&mut o, "Priority", &j.priority.to_string());
    put(&mut o, "Status", word(j));
    put(&mut o, "CreationTime", &dates::iso(j.at));
    if j.ended > 0 {
        put(&mut o, "TerminationDate", &dates::iso(j.ended));
    }
    o + &progress(j)
}
fn describe(c: &mut Call, id: &str) -> Result<Answer, No> {
    let j = find(c, id)?;
    let mut o = about(&j);
    put(&mut o, "ConfirmationRequired", if j.state == State::Asks { "true" } else { "false" });
    put(&mut o, "JobArn", &format!("arn:aws:s3:us-east-1:{}:job/{}", c.r.header("x-amz-account-id").unwrap_or(""), j.id));
    if !j.why.is_empty() {
        put(&mut o, "StatusUpdateReason", &j.why);
        if j.state == State::Failed {
            let mut f = String::new();
            put(&mut f, "FailureCode", "Failed");
            put(&mut f, "FailureReason", &j.why);
            o.push_str(&format!("<FailureReasons><member>{f}</member></FailureReasons>"));
        }
    }
    if let Some(t) = &j.to {
        let mut x = String::new();
        put(&mut x, "TargetResource", &format!("arn:aws:s3:::{}", t.bucket));
        let before = t.prefix.strip_suffix(&j.prefix[..]).unwrap_or(&t.prefix).trim_end_matches('/');
        if !before.is_empty() {
            put(&mut x, "TargetKeyPrefix", before);
        }
        o.push_str(&format!("<Operation><S3PutObjectCopy>{x}</S3PutObjectCopy></Operation>"));
    }
    if let Some(l) = &j.list {
        let mut x = String::new();
        put(&mut x, "ObjectArn", &format!("arn:aws:s3:::{}/{}", l.bucket, l.key));
        put(&mut x, "ETag", &l.etag);
        o.push_str(&format!("<Manifest><Spec><Format>{LIST}</Format></Spec><Location>{x}</Location></Manifest>"));
    }
    o.push_str("<Report><Enabled>false</Enabled></Report>");
    Ok(page("DescribeJobResult", &format!("<Job>{o}</Job>")))
}
/// The values that a word of the query has.
fn asked(c: &Call, name: &str) -> Vec<String> {
    c.q.all().filter(|p| p.0 == name).map(|p| p.1.clone()).collect()
}
fn list(c: &mut Call) -> Result<Answer, No> {
    let wanted = asked(c, "jobStatuses");
    let most = asked(c, "maxResults").first().map_or(Ok(1000), |n| n.parse::<usize>()).map_err(|_| invalid("maxResults has to be a number."))?.clamp(1, 1000);
    let after = asked(c, "nextToken").pop();
    let all = jobs::all(&mut c.files, &[])?;
    let mine: Vec<&Job> = all.iter().filter(|j| may_see(c, j) && (wanted.is_empty() || wanted.iter().any(|w| w == word(j)))).collect();
    let from = after.and_then(|a| mine.iter().position(|j| j.id == a)).map_or(0, |i| i + 1);
    let mut o = String::new();
    if from + most < mine.len() {
        put(&mut o, "NextToken", &mine[from + most - 1].id);
    }
    let one = |j: &&Job| format!("<member>{}<Operation>{}</Operation></member>", about(j), if j.to.is_some() { "S3PutObjectCopy" } else { "S3ExpireObject" });
    o.push_str(&format!("<Jobs>{}</Jobs>", mine.iter().skip(from).take(most).map(one).collect::<String>()));
    Ok(page("ListJobsResult", &o))
}

// ---- changing ----

fn set_status(c: &mut Call, id: &str) -> Result<Answer, No> {
    let j = find(c, id)?;
    let by = c.signed.key.id.clone();
    let done = match asked(c, "requestedJobStatus").first().map(|s| &s[..]) {
        Some("Cancelled") => jobs::stop(&mut c.files, &j.id, &by)?,
        Some("Ready") => jobs::begin(&mut c.files, &j.id)?,
        _ => return Err(bad("requestedJobStatus is Ready or Cancelled.")),
    };
    if !done {
        return Err(no("400 Bad Request", "JobStatusException", format!("The job is {} and can't be changed so.", word(&j))));
    }
    let now = find(c, id)?;
    let mut o = String::new();
    put(&mut o, "JobId", &now.id);
    put(&mut o, "Status", word(&now));
    put(&mut o, "StatusUpdateReason", &now.why);
    Ok(page("UpdateJobStatusResult", &o))
}
fn set_priority(c: &mut Call, id: &str) -> Result<Answer, No> {
    let j = find(c, id)?;
    let n = asked(c, "priority").first().and_then(|n| n.parse::<i64>().ok()).filter(|n| (0..=i32::MAX as i64).contains(n)).ok_or_else(|| bad("priority is a number."))?;
    if !jobs::set_priority(&mut c.files, &j.id, n)? {
        return Err(no("400 Bad Request", "JobStatusException", "The job has ended."));
    }
    let mut o = String::new();
    put(&mut o, "JobId", &j.id);
    put(&mut o, "Priority", &n.to_string());
    Ok(page("UpdateJobPriorityResult", &o))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_a_job_can_say() {
        assert_eq!(arn("arn:aws:s3:::box/a/b").unwrap(), ("box".into(), "a/b".into()));
        assert!(arn("box/a").is_err() && arn("arn:aws:s3:::").is_err());
        let of = |x: &str| copy(&format!("<S3PutObjectCopy><TargetResource>arn:aws:s3:::to</TargetResource>{x}</S3PutObjectCopy>"));
        assert_eq!(of("<TargetKeyPrefix>x/</TargetKeyPrefix><MetadataDirective>COPY</MetadataDirective>").unwrap(), ("to".into(), "x".into()));
        for bad in ["<MetadataDirective>REPLACE</MetadataDirective>", "<StorageClass>GLACIER</StorageClass>", "<NewObjectTagging/>", "<Other>1</Other>"] {
            assert_eq!(of(bad).unwrap_err().code, "NotImplemented", "{bad}");
        }
        assert_eq!(copy("<LambdaInvoke/>").unwrap_err().code, "NotImplemented");
        let m = "<Spec><Format>S3BatchOperations_CSV_20180820</Format><Fields><member>Bucket</member><member>Key</member></Fields></Spec><Location><ObjectArn>arn:aws:s3:::b/l.csv</ObjectArn><ETag>\"x\"</ETag></Location>";
        assert_eq!(manifest(m).unwrap(), Manifest { bucket: "b".into(), key: "l.csv".into(), etag: "x".into() });
        assert!(manifest(&m.replace("CSV", "XML")).is_err() && manifest(&m.replace(">Key<", ">Size<")).is_err());
        let mut j = Job::new(Who::Anyone);
        generator("<S3JobManifestGenerator><SourceBucket>arn:aws:s3:::b</SourceBucket><Filter><KeyNameConstraint><MatchAnyPrefix><member>a/</member></MatchAnyPrefix></KeyNameConstraint></Filter><EnableManifestOutput>false</EnableManifestOutput></S3JobManifestGenerator>", &mut j).unwrap();
        assert_eq!((&j.bucket[..], &j.prefix[..]), ("b", "a/"));
        assert!(generator("<S3JobManifestGenerator><EnableManifestOutput>true</EnableManifestOutput></S3JobManifestGenerator>", &mut j).is_err());
    }
}

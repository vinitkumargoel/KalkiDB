//! Whom the server tells of changes: ?notification of a bucket. S3 names services of Amazon for that, which are not here. Addresses are
//! set with the command manageFileEvents instead (doors/files/events), and don't show here, as they have no form in this setting.
use super::no::{No, no};
use super::xml::{all, body, malformed};
use super::{Call, buckets, plain};
use crate::doors::web_server::{Answer, Method};

const SERVICES: [&str; 5] = ["QueueConfiguration", "TopicConfiguration", "CloudFunctionConfiguration", "LambdaFunctionConfiguration", "EventBridgeConfiguration"];

pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    if c.r.method != Method::Put {
        return buckets::usual(c);
    }
    let b = body(c)?;
    let Some(inside) = all(&b, "NotificationConfiguration").first().copied() else { return Err(malformed()) };
    if SERVICES.iter().any(|s| !all(inside, s).is_empty()) {
        let why = "KalkiDB can't reach Amazon's queues, topics and functions. It tells any web address of new files instead: db.adminCommand({manageFileEvents: \"create\", bucket, url}), or the bucket's settings on the dashboard.";
        return Err(no("501 Not Implemented", "NotImplemented", why));
    }
    // (none: programs send this to take away what they have set, and there is nothing)
    Ok(plain("200 OK", String::new()))
}

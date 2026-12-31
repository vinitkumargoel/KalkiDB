//! Links that let whoever has them get one file for a while, or store it, without a key of their own: the signature is in the link. The
//! dashboard makes them.
use super::allow::{Act, Facts};
use super::keys::S3Key;
use super::lambda;
use super::sign::{escape, mac, sha};
use crate::base::clock::civil;
use crate::base::hash::hex;
use crate::types::date::DAY;

/// The longest that a link may hold: a week, as in S3.
pub const LONGEST: i64 = 7 * 86_400;

/// The path and the query of a link to a file, for the door at `host` (with its port, as the browser will name it). It holds so many
/// seconds from `now`, and not longer than the key does that signs it. `stores`: it is for sending the file with PUT. None: this key may not
/// do that with this file. `function`: the file comes as this one makes it (lambda.rs).
#[allow(clippy::too_many_arguments)]
pub fn link(key: &S3Key, host: &str, bucket: &str, file: &str, now: i64, seconds: i64, stores: bool, function: Option<&str>) -> Option<String> {
    let (method, act) = if stores { ("PUT", Act::PutObject) } else { ("GET", Act::GetObject) };
    key.rights.allows(act, bucket, file, &Facts::unknown()).then(|| signed(key, host, method, bucket, file, now, seconds, function.map(|f| ("lambdaArn", lambda::arn(f)))))
}
/// The same for any method, and with one more word in the query, whose name comes after "X-Amz-". Whether the key may do that is for whoever calls.
#[allow(clippy::too_many_arguments)]
pub fn signed(key: &S3Key, host: &str, method: &str, bucket: &str, file: &str, now: i64, seconds: i64, more: Option<(&str, String)>) -> String {
    let time = stamp(now);
    let scope = format!("{}/us-east-1/s3/aws4_request", &time[..8]);
    let path = format!("/{}/{}", escape(bucket.as_bytes(), true), escape(file.as_bytes(), false));
    // (in the order of their names, as the signature wants them)
    let token = key.temp.as_ref().map_or(String::new(), |t| format!("&X-Amz-Security-Token={}", escape(t.token.as_bytes(), true)));
    let mut query = format!(
        "X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={}&X-Amz-Date={time}&X-Amz-Expires={}{token}&X-Amz-SignedHeaders=host",
        escape(format!("{}/{scope}", key.id).as_bytes(), true),
        seconds.clamp(1, LONGEST)
    );
    if let Some((k, v)) = more {
        query.push_str(&format!("&{k}={}", escape(v.as_bytes(), true)));
    }
    let asked = format!("{method}\n{path}\n{query}\nhost:{host}\n\nhost\nUNSIGNED-PAYLOAD");
    let text = format!("AWS4-HMAC-SHA256\n{time}\n{scope}\n{}", sha(asked.as_bytes()));
    let made = scope.split('/').fold(format!("AWS4{}", key.secret).into_bytes(), |k, part| mac(&k, part.as_bytes()).to_vec());
    format!("{path}?{query}&X-Amz-Signature={}", hex(&mac(&made, text.as_bytes())))
}
/// A time as signatures have it: 20261230T132000Z.
fn stamp(ms: i64) -> String {
    let ((y, m, d), s) = (civil(ms.div_euclid(DAY)), ms.rem_euclid(DAY) / 1000);
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn times() {
        assert_eq!(stamp(1_369_353_661_000), "20130524T000101Z");
    }
}

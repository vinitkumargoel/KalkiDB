//! What the signer of a form allows: until when, and what may stand in its fields. It is JSON, and the form has it in base64.
use super::super::dates::from_iso;
use super::super::no::{No, denied, no};
use crate::base::base64::unbase64;
use crate::types::bson::*;
use crate::types::json_text;
use std::ops::RangeInclusive;

/// Fields that no condition has to name. All others are refused without one, so that nobody adds to what was signed.
const FREE: [&str; 3] = ["x-amz-signature", "policy", "file"];
/// The same for names that begin so: they are for the page's own use.
const IGNORED: &str = "x-ignore-";

/// The fields of a form, by their names in small letters.
pub struct Fields(pub Vec<(String, String)>);
impl Fields {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|f| f.0 == name).map(|f| &f.1[..])
    }
}
fn broken(why: &str) -> No {
    no("400 Bad Request", "InvalidPolicyDocument", format!("Invalid Policy: {why}."))
}
fn against(why: String) -> No {
    denied(format!("Invalid according to Policy: {why}"))
}
/// Text, or a number as text: some programs write one where S3 has the other.
fn text(e: &El) -> Option<String> {
    e.as_str().map(String::from).or_else(|| e.as_i64().map(|n| n.to_string()))
}
/// One thing that has to be so.
enum Condition {
    /// The field, and what it is or, if true, begins with.
    Field(String, String, bool),
    /// How long the file may be.
    Length(u64, u64),
}
impl Condition {
    fn read(e: &El) -> Option<Vec<Condition>> {
        if e.t == DOC {
            let one = |f: El| Some(Condition::Field(std::str::from_utf8(f.key).ok()?.to_ascii_lowercase(), text(&f)?, false));
            return iter(e.v).map(one).collect::<Option<Vec<_>>>().filter(|l| !l.is_empty());
        }
        let l: Vec<String> = e.items().map(|x| text(&x)).collect::<Option<_>>()?;
        let [what, a, b] = &l[..] else { return None };
        let field = |begins| Some(Condition::Field(a.strip_prefix('$')?.to_ascii_lowercase(), b.clone(), begins));
        let one = match &what.to_ascii_lowercase()[..] {
            "eq" => field(false)?,
            "starts-with" => field(true)?,
            "content-length-range" => Condition::Length(a.parse().ok()?, b.parse().ok()?),
            _ => return None,
        };
        Some(vec![one])
    }
}
/// Does the policy allow this form, for this bucket? Gives how long the file may be. The signature has to be right already.
pub fn check(policy: &str, now: i64, bucket: &str, fields: &Fields) -> Result<RangeInclusive<u64>, No> {
    let json: String = policy.split_ascii_whitespace().collect();
    let json = unbase64(&json).ok_or_else(|| broken("it is not in base64"))?;
    let all = json_text::read(&json, DOC).map_err(|_| broken("it is not JSON"))?;
    if let Some(e) = iter(&all.b).find(|e| !matches!(e.key, b"expiration" | b"conditions")) {
        return Err(broken(&format!("unexpected: '{}'", String::from_utf8_lossy(e.key))));
    }
    let end = opt_str(&all.b, "expiration").and_then(from_iso).ok_or_else(|| broken("it needs an expiration, as 2030-01-31T12:00:00.000Z"))?;
    if now >= end {
        return Err(against("Policy expired.".into()));
    }
    let list = get(&all.b, b"conditions").filter(|c| c.t == ARRAY).ok_or_else(|| broken("it needs a list of conditions"))?;
    let (mut named, mut least, mut most) = (vec![], 0, u64::MAX);
    for e in list.items() {
        for c in Condition::read(&e)
            .ok_or_else(|| broken("a condition can't be read. There are {\"field\": \"value\"}, [\"eq\", \"$field\", \"value\"], [\"starts-with\", \"$field\", \"value\"] and [\"content-length-range\", least, most]"))?
        {
            match c {
                Condition::Length(a, b) => (least, most) = (least.max(a), most.min(b)),
                Condition::Field(name, wanted, begins) => {
                    let is = if name == "bucket" { bucket } else { fields.get(&name).unwrap_or("") };
                    if !fits(&name, is, &wanted, begins) {
                        let (word, value) = (if begins { "starts-with" } else { "eq" }, format!("\"${name}\", \"{wanted}\""));
                        return Err(against(format!("Policy Condition failed: [\"{word}\", {value}]")));
                    }
                    named.push(name);
                }
            }
        }
    }
    // (without the bucket in it, the form would be good for all buckets that the key may write to)
    let there = fields.0.iter().map(|f| &f.0[..]).chain(["bucket"]);
    let extra: Vec<&str> = there.filter(|f| !FREE.contains(f) && !f.starts_with(IGNORED) && !named.iter().any(|n| n == f)).collect();
    if !extra.is_empty() {
        return Err(against(format!("Extra input fields: {}. Each field needs a condition, and so does the bucket.", extra.join(", "))));
    }
    if fields.get("bucket").is_some_and(|b| b != bucket) {
        return Err(against("the field bucket is not the bucket that the form was sent to.".into()));
    }
    Ok(least..=most)
}
fn fits(name: &str, is: &str, wanted: &str, begins: bool) -> bool {
    match begins {
        // (a list of kinds has to fit with each of them, or text/html could hide behind an image)
        true if name == "content-type" && is.contains(',') => is.split(',').all(|k| k.trim().starts_with(wanted)),
        true => is.starts_with(wanted),
        false => is == wanted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::base64::base64;
    fn ask(policy: &str, fields: &[(&str, &str)]) -> Result<(u64, u64), No> {
        let fields = Fields(fields.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect());
        check(&base64(policy.as_bytes()), 1_900_000_000_000, "box", &fields).map(|r| r.into_inner())
    }
    fn with(conditions: &str, fields: &[(&str, &str)]) -> Result<(u64, u64), No> {
        ask(&format!(r#"{{"expiration": "2030-12-01T12:00:00.000Z", "conditions": [{{"bucket": "box"}}, {conditions}]}}"#), fields)
    }
    #[test]
    fn conditions() {
        let key = [("key", "user/a.png")];
        for good in [r#"{"key": "user/a.png"}"#, r#"["eq", "$KEY", "user/a.png"]"#, r#"["Starts-With", "$key", "user/"]"#, r#"["starts-with", "$key", ""]"#] {
            assert_eq!(with(good, &key).unwrap(), (0, u64::MAX), "{good}");
        }
        for bad in [r#"{"key": "user/a.pn"}"#, r#"{"key": "user/A.png"}"#, r#"["starts-with", "$key", "users/"]"#, r#"["starts-with", "$key", ""], {"acl": "private"}"#] {
            let e = with(bad, &key).unwrap_err();
            assert!(e.code == "AccessDenied" && e.why.contains("Policy Condition failed"), "{bad}");
        }
        assert_eq!(with(r#"{"key": "a"}, ["content-length-range", 5, 100], ["content-length-range", "1", "50"]"#, &[("key", "a")]).unwrap(), (5, 50));
        assert!(with(r#"{"key": "a"}, {"success_action_status": 201}"#, &[("key", "a"), ("success_action_status", "201")]).is_ok());
        let kind = |k| with(r#"["starts-with", "$Content-Type", "image/"]"#, &[("content-type", k)]).is_ok();
        assert!(kind("image/png") && kind("image/png, image/gif") && !kind("image/png,text/html") && !kind("text/html"));
    }
    #[test]
    fn what_no_condition_names() {
        let e = with(r#"{"key": "a"}"#, &[("key", "a"), ("content-type", "text/html"), ("x-ignore-me", ""), ("policy", ""), ("x-amz-signature", "")]).unwrap_err();
        assert!(e.code == "AccessDenied" && e.why.contains("Extra input fields: content-type."), "{e:?}");
        let e = ask(r#"{"expiration": "2030-12-01T12:00:00Z", "conditions": [{"key": "a"}]}"#, &[("key", "a")]).unwrap_err();
        assert!(e.why.contains("Extra input fields: bucket."), "{e:?}");
        assert!(with(r#"{"key": "a"}"#, &[("key", "a"), ("bucket", "box")]).is_ok() && with(r#"{"key": "a"}"#, &[("key", "a"), ("bucket", "other")]).is_err());
    }
    #[test]
    fn documents() {
        assert!(ask(r#"{"expiration": "2030-01-01T00:00:00Z", "conditions": []}"#, &[]).unwrap_err().why.contains("expired"));
        for bad in [
            "",
            "[]",
            "{",
            r#"{"conditions": []}"#,
            r#"{"expiration": "soon", "conditions": []}"#,
            r#"{"expiration": 1, "conditions": []}"#,
            r#"{"expiration": "2030-12-01T12:00:00Z"}"#,
            r#"{"expiration": "2030-12-01T12:00:00Z", "conditions": {}}"#,
            r#"{"expiration": "2030-12-01T12:00:00Z", "conditions": [], "more": 1}"#,
        ] {
            assert_eq!(ask(bad, &[]).unwrap_err().code, "InvalidPolicyDocument", "{bad}");
        }
        for bad in
            ["1", "{}", "[]", r#"["eq", "key", "a"]"#, r#"["is", "$key", "a"]"#, r#"["eq", "$key"]"#, r#"{"key": true}"#, r#"{"key": ["a"]}"#, r#"["content-length-range", -1, 5]"#, r#"["content-length-range", 1.5, 5]"#]
        {
            assert_eq!(with(bad, &[]).unwrap_err().code, "InvalidPolicyDocument", "{bad}");
        }
    }
}

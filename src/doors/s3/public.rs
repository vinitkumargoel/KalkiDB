//! Files that anyone may read: ?policy, ?policyStatus, ?publicAccessBlock and ?website of a bucket. What comes of it is in visitors.rs.
//!
//! A policy has two kinds of Statements. Those that open files, or the list of them, for everyone are kept with the bucket, where the
//! dashboard sets the same. The others allow something to keys and users that they name, or refuse something, also to everyone: people.rs
//! keeps them, and allow.rs asks them. Whoever sends anything else has something in mind that would not come true, so the whole is refused
//! then, and nothing is changed.
use super::no::{No, denied, invalid, no, no_bucket, not_here};
use super::xml::{all, body, malformed, page, put as element, text};
use super::policy::Policy;
use super::{Call, people, plain};
use crate::base::err::*;
use crate::commands::cmd::Server;
use crate::doors::files::Files;
use crate::doors::files::public::{Bars, LONGEST, Public, change};
use crate::doors::web_server::{Answer, Method, answer};
use crate::types::bson::*;
use crate::types::json_text;

/// What anyone may read, by the beginnings of names, and whether they may list.
type Opened = (Vec<String>, bool);
/// The same, and a policy of all other Statements if there are any.
type Said = (Vec<String>, bool, Option<String>);

pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    let sent = body(c)?;
    let now = Public::of(&c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?);
    match (c.r.method, c.about) {
        (Method::Get | Method::Head, "policy") => {
            let text = policy(&c.bucket, &now, people::of_bucket(&c.files.srv, &c.bucket)?.as_deref()).ok_or_else(no_policy)?;
            Ok(answer("application/json", text.into()))
        }
        (Method::Get | Method::Head, "policyStatus") => {
            policy(&c.bucket, &now, people::of_bucket(&c.files.srv, &c.bucket)?.as_deref()).ok_or_else(no_policy)?;
            Ok(page("PolicyStatus", &format!("<IsPublic>{}</IsPublic>", now.list || !now.read.is_empty())))
        }
        (Method::Get | Method::Head, "publicAccessBlock") => bars(&now),
        (Method::Get | Method::Head, "website") => website(&now),
        (Method::Put, "policy") => {
            let by = by(c);
            set_policy(&mut c.files, &c.bucket, Some(&sent), &by, true)?;
            Ok(plain("204 No Content", String::new()))
        }
        (Method::Put, "publicAccessBlock") => {
            let new = read_bars(&sent)?;
            set(c, |p| p.bars = new)?;
            Ok(plain("200 OK", String::new()))
        }
        (Method::Put, "website") => {
            let (index, error) = read_website(&sent)?;
            set(c, |p| (p.index, p.error) = (Some(index), error))?;
            Ok(plain("200 OK", String::new()))
        }
        (Method::Delete, "policy") => {
            let by = by(c);
            set_policy(&mut c.files, &c.bucket, None, &by, true)?;
            Ok(plain("204 No Content", String::new()))
        }
        (Method::Delete, about @ ("publicAccessBlock" | "website")) => {
            set(c, |p| match about {
                "website" => (p.index, p.error) = (None, None),
                _ => p.bars = Bars::default(),
            })?;
            Ok(plain("204 No Content", String::new()))
        }
        _ => Err(not_here(&format!("this kind of request for {}", c.about))),
    }
}
fn by(c: &Call) -> String {
    format!("the S3 key {}", c.signed.key.id)
}
fn set(c: &mut Call, f: impl FnOnce(&mut Public)) -> Result<(), No> {
    let by = by(c);
    done(change(&mut c.files, &c.bucket, &by, true, f))
}
fn done(r: Res<bool>) -> Result<(), No> {
    match r {
        Ok(true) => Ok(()),
        Ok(false) => Err(no_bucket()),
        Err(e) if e.code == BAD_VALUE => Err(invalid(e.msg)),
        Err(e) if e.code == UNAUTHORIZED => Err(denied(e.msg)),
        Err(e) => Err(e.into()),
    }
}

// ---- policies ----

fn no_policy() -> No {
    no("404 Not Found", "NoSuchBucketPolicy", "This bucket has no policy.")
}
fn wrong(why: impl Into<String>) -> No {
    no("400 Bad Request", "MalformedPolicy", why)
}
/// The policy of a bucket as it is now, for the dashboard.
pub fn policy_of(files: &mut Files, bucket: &str) -> Res<Option<String>> {
    let Some(d) = files.bucket(bucket)? else { return Ok(None) };
    Ok(policy(bucket, &Public::of(&d), people::of_bucket(&files.srv, bucket)?.as_deref()))
}
/// Sets it, or takes it away. `opens`: whoever wants this may open the bucket to everyone.
pub fn set_policy(files: &mut Files, bucket: &str, sent: Option<&str>, by: &str, opens: bool) -> Result<(), No> {
    if sent.is_some_and(|s| s.len() > LONGEST) {
        return Err(wrong("A policy can have 20 KB."));
    }
    let (read, list, more) = sent.map_or(Ok((vec![], false, None)), |s| opened(s, bucket))?;
    files.may_go_on()?;
    let srv = files.srv.clone();
    let was = people::of_bucket(&srv, bucket)?;
    let put = |more: Option<&str>| people::set_of_bucket(&srv, bucket, more, by).map_err(|e| if e.code == BAD_VALUE { wrong(e.msg) } else { e.into() });
    // What it refuses counts before anything is opened, and is let go after that is closed. If the second step fails, there is what was.
    if more.is_some() {
        put(more.as_deref())?;
    }
    let r = done(change(files, bucket, by, opens, |p| (p.read, p.list, p.policy) = (read, list, sent.map(String::from))));
    if r.is_ok() && more.is_none() {
        put(None)?;
    } else if r.is_err() && more.is_some() {
        put(was.as_deref())?;
    }
    r
}
/// A bucket that is gone has no policy, and a new one with its name begins without.
pub fn forget_policy(srv: &Server, bucket: &str) -> Res<()> {
    people::set_of_bucket(srv, bucket, None, "whoever deleted the bucket")
}
/// The policy that says what is set: the one that a program has sent, if it is still true, as some compare it with theirs.
fn policy(bucket: &str, p: &Public, more: Option<&str>) -> Option<String> {
    if p.read.is_empty() && !p.list && more.is_none() {
        return None;
    }
    let same = |t: &&String| opened(t, bucket).is_ok_and(|(read, list, m)| read == p.read && list == p.list && m.as_deref() == more);
    Some(p.policy.as_ref().filter(same).cloned().unwrap_or_else(|| written(bucket, p, more)))
}
fn written(bucket: &str, p: &Public, more: Option<&str>) -> String {
    let quoted = |s: String| {
        let mut o = vec![];
        json_text::quote(s.as_bytes(), &mut o);
        String::from_utf8(o).unwrap_or_default()
    };
    let one = |action: &str, on: String| format!("{{\"Effect\":\"Allow\",\"Principal\":\"*\",\"Action\":\"s3:{action}\",\"Resource\":{on}}}");
    let mut all = vec![];
    if !p.read.is_empty() {
        let on: Vec<String> = p.read.iter().map(|r| quoted(format!("arn:aws:s3:::{bucket}/{r}*"))).collect();
        all.push(one("GetObject", format!("[{}]", on.join(","))));
    }
    if p.list {
        all.push(one("ListBucket", quoted(format!("arn:aws:s3:::{bucket}"))));
    }
    // (as `opened` has made it)
    all.extend(more.and_then(|m| m.strip_prefix(BEGIN)?.strip_suffix(END)).map(String::from));
    format!("{BEGIN}{}{END}", all.join(","))
}
const BEGIN: &str = "{\"Version\":\"2012-10-17\",\"Statement\":[";
const END: &str = "]}";
/// What a policy opens, and what else it says, if we can do all of it.
fn opened(policy: &str, bucket: &str) -> Result<Said, No> {
    let broken = || wrong("The policy is no JSON.");
    let d = json_text::read_most(policy.as_bytes(), DOC, 8 * LONGEST).map_err(|_| broken())?;
    // (of two values with one name the reader keeps the last: whoever has sent both may have meant the first)
    if colons(policy) != names(&El { t: DOC, key: b"", v: &d.b }) {
        return Err(wrong("A name stands twice in one place of the policy."));
    }
    let mut statements = vec![];
    for e in iter(&d.b) {
        match (e.key, e.as_str()) {
            (b"Version", Some("2012-10-17" | "2008-10-17")) | (b"Id", Some(_)) => {}
            (b"Statement", _) if e.t == DOC => statements.push(e.v),
            (b"Statement", _) if e.t == ARRAY && e.items().all(|s| s.t == DOC) => statements.extend(e.items().map(|s| s.v)),
            (k, _) => return Err(wrong(format!("The policy has a {} that means nothing.", String::from_utf8_lossy(k)))),
        }
    }
    if statements.is_empty() {
        return Err(wrong("The policy has no Statement."));
    }
    let (mut read, mut list, mut more) = (vec![], false, vec![]);
    for s in statements {
        if !is_for_all(s) {
            let mut o = vec![];
            json_text::write(&El { t: DOC, key: b"", v: s }, &mut o)?;
            more.push(String::from_utf8(o).map_err(|_| broken())?);
            continue;
        }
        let (r, l) = statement(s, bucket)?;
        read.extend(r);
        list |= l;
    }
    read.sort();
    read.dedup();
    let more = (!more.is_empty()).then(|| format!("{BEGIN}{}{END}", more.join(",")));
    if let Some(m) = &more {
        Policy::of_bucket(m, bucket).map_err(wrong)?;
    }
    Ok((read, list, more))
}
/// Does this Statement open something for everyone? Then it can say no more than what a bucket can be opened for.
fn is_for_all(s: &[u8]) -> bool {
    let who = get(s, b"Principal");
    let all = who.is_some_and(|w| if w.t == DOC { get(w.v, b"AWS").and_then(|a| texts(&a)).is_some_and(|a| a.iter().any(|x| x == "*")) } else { w.as_str() == Some("*") });
    all && get(s, b"Effect").is_some_and(|e| e.as_str() == Some("Allow"))
}
fn statement(s: &[u8], bucket: &str) -> Result<Opened, No> {
    if let Some(e) = iter(s).find(|e| !matches!(e.key, b"Sid" | b"Effect" | b"Principal" | b"Action" | b"Resource")) {
        return Err(not_here(&format!("{} where a policy allows something to everyone", String::from_utf8_lossy(e.key))));
    }
    let part = |name: &str| get(s, name.as_bytes()).ok_or_else(|| wrong(format!("A Statement of the policy has no {name}.")));
    let list_of = |name: &str| texts(&part(name)?).ok_or_else(|| wrong(format!("The {name} in a Statement has to be a text, or a list of them.")));
    match part("Effect")?.as_str() {
        Some("Allow") => {}
        _ => return Err(wrong("The Effect in a Statement has to be Allow.")),
    }
    let who = part("Principal")?;
    let everyone = match who.t {
        DOC => iter(who.v).count() == 1 && get(who.v, b"AWS").and_then(|a| texts(&a)).is_some_and(|a| a == ["*"]),
        _ => who.as_str() == Some("*"),
    };
    if !everyone {
        return Err(not_here("everyone beside others in one Principal"));
    }
    let (mut reads, mut lists) = (false, false);
    for a in list_of("Action")? {
        match &a.to_ascii_lowercase()[..] {
            "s3:getobject" => reads = true,
            "s3:listbucket" => lists = true,
            _ => return Err(not_here(&format!("the action {a} in a policy. Everyone can be allowed s3:GetObject and s3:ListBucket, and more only keys and users that the Principal names"))),
        }
    }
    let (itself, inside) = (format!("arn:aws:s3:::{bucket}"), format!("arn:aws:s3:::{bucket}/"));
    let (mut whole, mut files) = (false, vec![]);
    for r in list_of("Resource")? {
        if r == itself {
            whole = true;
            continue;
        }
        let name = r.strip_prefix(&inside).ok_or_else(|| wrong(format!("The resource {r} is not in this bucket: it has to begin with {itself}.")))?;
        match name.strip_suffix('*') {
            Some(p) if !p.contains(['*', '?']) && !p.contains("${") => files.push(p.to_string()),
            _ => return Err(not_here(&format!("the resource {r} in a policy. It has to be the beginning of names with one star at its end"))),
        }
    }
    // (S3 says so too: it is a mistake that would open nothing)
    if reads && files.is_empty() || lists && !whole {
        return Err(wrong(format!("An action does not go with its resource: s3:GetObject needs {inside}*, and s3:ListBucket {itself}.")));
    }
    Ok((if reads { files } else { vec![] }, lists))
}
/// A text, or a list of them that has at least one.
pub(super) fn texts(e: &El) -> Option<Vec<String>> {
    match e.t {
        ARRAY => e.items().map(|x| x.as_str().map(String::from)).collect::<Option<Vec<_>>>().filter(|l| !l.is_empty()),
        _ => e.as_str().map(|s| vec![s.into()]),
    }
}
/// How many names of fields a JSON text has: each has a colon after it, outside of quotes.
pub(super) fn colons(json: &str) -> usize {
    let (mut n, mut quoted, mut escaped) = (0, false, false);
    for c in json.bytes() {
        match c {
            _ if escaped => escaped = false,
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b':' if !quoted => n += 1,
            _ => {}
        }
    }
    n
}
/// How many of them were read.
pub(super) fn names(e: &El) -> usize {
    match e.t {
        DOC => e.items().map(|x| 1 + names(&x)).sum(),
        ARRAY => e.items().map(|x| names(&x)).sum(),
        _ => 0,
    }
}

// ---- the public access block ----

const BARS: [&str; 4] = ["BlockPublicAcls", "IgnorePublicAcls", "BlockPublicPolicy", "RestrictPublicBuckets"];

fn bars(p: &Public) -> Result<Answer, No> {
    if p.bars == Bars::default() {
        return Err(no("404 Not Found", "NoSuchPublicAccessBlockConfiguration", "This bucket has no public access block."));
    }
    let mut o = String::new();
    for (name, on) in BARS.iter().zip([p.bars.lists, p.bars.ignores_lists, p.bars.opening, p.bars.reading]) {
        element(&mut o, name, if on { "true" } else { "false" });
    }
    Ok(page("PublicAccessBlockConfiguration", &o))
}
fn read_bars(xml: &str) -> Result<Bars, No> {
    let whole = *all(xml, "PublicAccessBlockConfiguration").first().ok_or_else(malformed)?;
    let mut on = [false; 4];
    for (name, on) in BARS.iter().zip(&mut on) {
        *on = match all(whole, name)[..] {
            [] => false,
            [v] if v.trim().eq_ignore_ascii_case("true") => true,
            [v] if v.trim().eq_ignore_ascii_case("false") => false,
            _ => return Err(malformed()),
        };
    }
    let [lists, ignores_lists, opening, reading] = on;
    Ok(Bars { lists, ignores_lists, opening, reading })
}

// ---- websites ----

fn website(p: &Public) -> Result<Answer, No> {
    let index = p.index.as_ref().ok_or_else(|| no("404 Not Found", "NoSuchWebsiteConfiguration", "This bucket is no website."))?;
    let mut o = String::from("<IndexDocument>");
    element(&mut o, "Suffix", index);
    o.push_str("</IndexDocument>");
    if let Some(e) = &p.error {
        o.push_str("<ErrorDocument>");
        element(&mut o, "Key", e);
        o.push_str("</ErrorDocument>");
    }
    Ok(page("WebsiteConfiguration", &o))
}
/// The index page and the error page.
fn read_website(xml: &str) -> Result<(String, Option<String>), No> {
    let whole = *all(xml, "WebsiteConfiguration").first().ok_or_else(malformed)?;
    if let Some(w) = ["RedirectAllRequestsTo", "RoutingRules"].iter().find(|w| !all(whole, w).is_empty()) {
        return Err(not_here(&format!("{w} of a website")));
    }
    let name = |of: &str, name: &str| all(whole, of).first().map(|e| text(e, name).ok_or_else(malformed)).transpose();
    Ok((name("IndexDocument", "Suffix")?.ok_or_else(malformed)?, name("ErrorDocument", "Key")?))
}

#[cfg(test)]
mod tests {
    use super::*;
    const MORE: &str = r#"{"Statement":[{"Effect":"Deny","Principal":"*","Action":"s3:*","Resource":["arn:aws:s3:::box","arn:aws:s3:::box/*"],"Condition":{"Bool":{"aws:SecureTransport":"false"}}}]}"#;
    const GOOD: &str = r#"{"Version":"2012-10-17","Statement":[{"Sid":"x","Effect":"Allow","Principal":"*","Action":["s3:GetObject","s3:ListBucket"],"Resource":["arn:aws:s3:::box/a/*","arn:aws:s3:::box"]}]}"#;
    fn code(p: &str) -> &'static str {
        opened(p, "box").map_or_else(|e| e.code, |_| "ok")
    }
    #[test]
    fn good_policies() {
        assert_eq!(opened(GOOD, "box").unwrap(), (vec!["a/".to_string()], true, None));
        let one = r#"{"Statement":{"Effect":"Allow","Principal":{"AWS":["*"]},"Action":"S3:getobject","Resource":"arn:aws:s3:::box/*"}}"#;
        assert_eq!(opened(one, "box").unwrap(), (vec![String::new()], false, None));
        // a bucket beside the files gives nothing to who may only read files
        assert_eq!(opened(&GOOD.replace(r#","s3:ListBucket""#, ""), "box").unwrap(), (vec!["a/".to_string()], false, None));
    }
    #[test]
    fn what_is_written_says_the_same() {
        for (read, list) in [(vec!["".to_string()], false), (vec!["a\"\\\n/".into(), "ü".into()], true), (vec![], true)] {
            let p = Public { read, list, ..Public::default() };
            assert_eq!(opened(&written("box", &p, None), "box").unwrap(), (p.read.clone(), p.list, None));
            let more = opened(MORE, "box").unwrap().2;
            assert_eq!(opened(&written("box", &p, more.as_deref()), "box").unwrap(), (p.read.clone(), p.list, more));
            // one that is no longer true is not given back
            assert_eq!(policy("box", &Public { policy: Some(GOOD.into()), ..p.clone() }, None).unwrap(), written("box", &p, None));
        }
        let (read, list, _) = opened(GOOD, "box").unwrap();
        assert_eq!(policy("box", &Public { read, list, policy: Some(GOOD.into()), ..Public::default() }, None).unwrap(), GOOD);
        assert!(policy("box", &Public { policy: Some(GOOD.into()), ..Public::default() }, None).is_none());
    }
    /// Each says something that we can't do, or nothing at all.
    #[test]
    fn nothing_is_half_taken() {
        for (from, to, why) in [
            (r#""Allow""#, r#""allow""#, "MalformedPolicy"),
            (r#""Allow""#, r#""Deny","Effect":"Allow""#, "MalformedPolicy"),
            (r#""Sid":"x""#, r#""Condition":{"IpAddress":{"aws:SourceIp":"10.0.0.0/8"}}"#, "NotImplemented"),
            (r#""Principal""#, r#""NotPrincipal""#, "MalformedPolicy"),
            (r#""Principal":"*""#, r#""Principal":{"AWS":"arn:aws:iam::1:root"}"#, "MalformedPolicy"),
            (r#""Principal":"*""#, r#""Principal":{"AWS":["*","1"]}"#, "NotImplemented"),
            (r#""Principal":"*""#, r#""Principal":{"AWS":"*","Service":"a"}"#, "NotImplemented"),
            (r#""Principal":"*","#, "", "MalformedPolicy"),
            ("s3:ListBucket", "s3:PutObject", "NotImplemented"),
            ("s3:ListBucket", "s3:*", "NotImplemented"),
            ("s3:ListBucket", "*", "NotImplemented"),
            ("s3:GetObject", "s3:GetObjectVersion", "NotImplemented"),
            (r#"["s3:GetObject","s3:ListBucket"]"#, "[]", "MalformedPolicy"),
            ("box/a/*", "other/a/*", "MalformedPolicy"),
            ("box/a/*", "box*", "MalformedPolicy"),
            ("arn:aws:s3:::box/a/*", "*", "MalformedPolicy"),
            ("box/a/*", "box/a", "NotImplemented"),
            ("box/a/*", "box/*.jpg", "NotImplemented"),
            ("box/a/*", "box/*/a*", "NotImplemented"),
            ("box/a/*", "box/a?*", "NotImplemented"),
            ("box/a/*", "box/${aws:username}/*", "NotImplemented"),
            (r#""arn:aws:s3:::box/a/*","#, "", "MalformedPolicy"),
            (r#","arn:aws:s3:::box""#, "", "MalformedPolicy"),
            ("2012-10-17", "2020-01-01", "MalformedPolicy"),
            ("}]}", "}]", "MalformedPolicy"),
            ("}]}", "}]}x", "MalformedPolicy"),
            ("}]}", "}]}\0", "MalformedPolicy"),
        ] {
            assert!(GOOD.contains(from), "{from}");
            assert_eq!(code(&GOOD.replacen(from, to, 1)), why, "{to}");
        }
        assert!(["", "{}", "[]", "null", "{\"Statement\":[]}", "{\"Statement\":[1]}"].iter().all(|p| code(p) == "MalformedPolicy"));
    }
    #[test]
    fn xml() {
        let bars = |x: &str| read_bars(&format!("<PublicAccessBlockConfiguration>{x}</PublicAccessBlockConfiguration>"));
        assert_eq!(bars("<BlockPublicPolicy>TRUE</BlockPublicPolicy><BlockPublicAcls>false</BlockPublicAcls>").unwrap(), Bars { opening: true, ..Bars::default() });
        assert!(bars("<BlockPublicPolicy>yes</BlockPublicPolicy>").is_err() && read_bars("").is_err());
        let site = |x: &str| read_website(&format!("<WebsiteConfiguration>{x}</WebsiteConfiguration>")).map_err(|e| e.code);
        let index = "<IndexDocument><Suffix>i.html</Suffix></IndexDocument>";
        assert_eq!(site(index), Ok(("i.html".into(), None)));
        assert_eq!(site(&format!("{index}<ErrorDocument><Key>a/&amp;</Key></ErrorDocument>")), Ok(("i.html".into(), Some("a/&".into()))));
        assert_eq!(site(&format!("{index}<RoutingRules/>")), Err("NotImplemented"));
        assert_eq!(site(""), Err("MalformedXML"));
    }
}

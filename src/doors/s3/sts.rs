//! The requests with which programs get a temporary key (temp.rs), in the form of Amazon's Security Token Service, which MinIO answers
//! at the address of its files too: a form sent with POST to "/". AssumeRole is signed with a lasting key. AssumeRoleWithWebIdentity
//! brings a token of the provider that single sign-on is set to, and no signature.
//!
//! What a program asks for and we can't do is refused, as everywhere at this door. Only RoleArn is passed over, as in MinIO: there are no
//! roles to choose from, but the tools of Amazon can't leave it out.
use super::dates::iso;
use super::incoming::Sent;
use super::no::{No, busy, denied, no};
use super::temp::{self, Made, Parent, Wish};
use super::xml::put;
use super::{Query, keys, plain, sign};
use crate::commands::admin::refused;
use crate::base::cluster_part::{Part, part};
use crate::doors::dashboard::sso::{Refused, Sso};
use crate::doors::web_server::{Answer, Method, Peer, Request, Visit, Who};
use std::io::Read;
use std::sync::LazyLock;

/// The longest form: a token, a policy, and room.
const MOST: usize = 64 << 10;
const FORM: &str = "application/x-www-form-urlencoded";
const VERSION: &str = "2011-06-15";
const SIGNED: &str = "AssumeRole";
const WITH_TOKEN: &str = "AssumeRoleWithWebIdentity";
/// The provider whose tokens are taken. (The door may be open where the dashboard is not.)
static SSO: LazyLock<Option<Sso>> = LazyLock::new(|| Sso::from_environment(0));

/// Is this a request for a temporary key? `at_root`: it names no bucket and no file.
pub fn is(r: &Request, q: &Query, at_root: bool) -> bool {
    at_root && (r.method == Method::Post && (r.is(FORM) || q.has("Action")) || r.method == Method::Options && r.header("access-control-request-method") == Some("POST"))
}
fn bad(code: &'static str, why: impl Into<String>) -> No {
    no("400 Bad Request", code, why)
}
/// The error in the form that programs expect here.
pub fn refusal(no: No, id: &str) -> Answer {
    let mut o = String::from("<ErrorResponse xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><Error>");
    put(&mut o, "Type", if no.status.starts_with('4') { "Sender" } else { "Receiver" });
    put(&mut o, "Code", no.code);
    put(&mut o, "Message", &no.why);
    o.push_str(&format!("</Error><RequestId>{id}</RequestId></ErrorResponse>"));
    Answer { code: no.status, kind: "text/xml", more: no.more, body: o.into() }
}

/// The fields of the form and of the query, which MinIO takes too. Each once, as one of two could be checked and the other used.
fn fields(q: &Query, body: &[u8]) -> Result<Query, No> {
    let unread = || bad("MalformedInput", "The form is not UTF-8.");
    let mut all = Query::read(std::str::from_utf8(body).map_err(|_| unread())?).ok_or_else(unread)?;
    all.0.extend(q.all().cloned());
    for (i, (name, _)) in all.0.iter().enumerate() {
        if all.0[..i].iter().any(|f| f.0 == *name) {
            return Err(bad("MalformedInput", format!("The field {} comes twice.", name.escape_default())));
        }
    }
    Ok(all)
}
/// Refuses what would be passed over.
fn known(f: &Query, more: &[&str]) -> Result<(), No> {
    match f.all().find(|(k, v)| !v.is_empty() && !["Action", "Version", "DurationSeconds", "Policy", "RoleArn", "RoleSessionName"].contains(&&k[..]) && !more.contains(&&k[..])) {
        Some((k, _)) => Err(bad("InvalidParameterValue", format!("KalkiDB doesn't have the field {} of this request.", k.escape_default()))),
        None => Ok(()),
    }
}
/// What the form asks for. `usual`: the name, if it has none.
fn wish<'a>(f: &'a Query, usual: &'a str) -> Result<Wish<'a>, No> {
    let text = |k| f.get(k).filter(|v| !v.is_empty());
    let name = text("RoleSessionName").unwrap_or(usual);
    if text("RoleSessionName").is_some_and(|n| !(2..=64).contains(&n.len()) || !n.bytes().all(|c| c.is_ascii_alphanumeric() || b"_+=,.@-".contains(&c))) {
        return Err(bad("ValidationError", "RoleSessionName has 2 to 64 letters, digits and _+=,.@-"));
    }
    let seconds = text("DurationSeconds").map_or(Ok(temp::USUAL), str::parse).map_err(|_| bad("ValidationError", "DurationSeconds is no number."))?;
    Ok(Wish { name, seconds, policy: text("Policy") })
}
fn answer(action: &str, m: &Made, name: &str, more: &str) -> Answer {
    let mut o = format!("<{action}Response xmlns=\"https://sts.amazonaws.com/doc/2011-06-15/\"><{action}Result><Credentials>");
    put(&mut o, "AccessKeyId", &m.id);
    put(&mut o, "SecretAccessKey", &m.secret);
    put(&mut o, "SessionToken", &m.token);
    put(&mut o, "Expiration", &iso(m.ends));
    o.push_str("</Credentials><AssumedRoleUser>");
    put(&mut o, "AssumedRoleId", &format!("{}:{name}", m.id));
    put(&mut o, "Arn", &format!("arn:aws:sts:::assumed-role/kalkidb/{name}"));
    o.push_str(&format!("</AssumedRoleUser>{more}</{action}Result></{action}Response>"));
    Answer { code: "200 OK", kind: "text/xml", more: "Cache-Control: no-store\r\n".into(), body: o.into() }
}
/// `peer`: who sends it, behind all proxies that are believed.
pub fn enter(v: &mut Visit, r: &Request, q: &Query, peer: &Peer) -> Result<Answer, No> {
    // Any page may ask with a token, and has the answer: the token is all that counts, and no browser adds that by itself.
    const PAGES: &str = "Access-Control-Allow-Origin: *\r\n";
    if r.method == Method::Options {
        return Ok(plain("204 No Content", format!("{PAGES}Access-Control-Allow-Methods: POST\r\nAccess-Control-Allow-Headers: *\r\nAccess-Control-Max-Age: 3600\r\n")));
    }
    if part() != Part::None {
        return Err(bad("InvalidAction", "Temporary keys can't be used with a sharded cluster yet."));
    }
    if r.chunked {
        return Err(no("411 Length Required", "MissingContentLength", "The form has to say how long it is, in the header Content-Length."));
    }
    if r.len > MOST {
        return Err(no("413 Content Too Large", "RequestEntityTooLarge", "The form is too long."));
    }
    if !v.known_as(Who::Guest(peer.client))? {
        return Err(busy());
    }
    let mut body = vec![];
    Sent(v.body_of(r)).read_to_end(&mut body)?;
    v.stay(!r.closes);
    let f = fields(q, &body)?;
    if f.get("Version") != Some(VERSION) {
        return Err(bad("MissingParameter", format!("Version has to be {VERSION}.")));
    }
    match f.get("Action").unwrap_or("") {
        SIGNED => with_key(v, r, q, &f, &body, peer),
        WITH_TOKEN => match with_token(v, &f, peer) {
            Ok(a) => Ok(Answer { more: a.more + PAGES, ..a }),
            Err(no) => Err(No { more: no.more + PAGES, ..no }),
        },
        _ => Err(bad("InvalidAction", format!("Action can be {SIGNED} or {WITH_TOKEN}."))),
    }
}
fn with_key(v: &Visit, r: &Request, q: &Query, f: &Query, body: &[u8], peer: &Peer) -> Result<Answer, No> {
    let srv = v.server();
    let key = sign::check_form(srv, r, q, body).map_err(|no| keys::refused(no, peer))?.key;
    key.enter(srv, peer)?;
    known(f, &[])?;
    let w = wish(f, "program")?;
    let m = temp::from_key(srv, &key, &w)?;
    temp::tell(&m, w.name, &Parent::Key(key.id), peer.client);
    Ok(answer(SIGNED, &m, w.name, ""))
}
fn with_token(v: &Visit, f: &Query, peer: &Peer) -> Result<Answer, No> {
    let srv = v.server();
    known(f, &["WebIdentityToken"])?;
    let Some(sso) = SSO.as_ref().filter(|_| srv.auth) else {
        return Err(bad("InvalidIdentityToken", "This server knows no provider of sign-ins. KALKIDB_SSO_ISSUER and KALKIDB_SSO_CLIENT_ID set one, for the dashboard and for this."));
    };
    let token = f.get("WebIdentityToken").filter(|t| !t.is_empty()).ok_or_else(|| bad("MissingParameter", "WebIdentityToken is missing."))?;
    let from = peer.client.to_string();
    let note = |who: &str, why: &str| refused::note(who, &from, "s3, with a token", why);
    let who = sso.bearer(token).map_err(|e| {
        match &e {
            Refused::Ended => note("", "the token has expired"),
            Refused::Wrong(why) => note("", why),
            Refused::Away => {}
        }
        let no = match e {
            Refused::Ended => bad("ExpiredTokenException", "The token of the provider has expired. Get a new one there."),
            Refused::Wrong(why) => bad("InvalidIdentityToken", why),
            Refused::Away => No { more: "Retry-After: 5\r\n".into(), ..bad("IDPCommunicationError", "The provider can't be reached. The server's log says why.") },
        };
        keys::refused(no, peer)
    })?;
    // (what is locked is let go before the secret is written, if there is none yet)
    let user = sso.user(&*srv.db.catalog()?, &who).cloned();
    let user = user.ok_or_else(|| {
        note(&who.name, "there is no such user");
        denied(format!("There is no user {} in this database. Ask your administrator to create one.", who.name))
    })?;
    if !crate::commands::auth::admits(&*srv.db.catalog()?, &user, peer.client, peer.server) {
        note(&who.name, "not from this address");
        return Err(denied("This user may not sign in from this address."));
    }
    let usual: String = who.name.chars().map(|c| if c.is_ascii_alphanumeric() || "_+=,.@-".contains(c) { c } else { '-' }).take(64).collect();
    let w = wish(f, &usual)?;
    let m = temp::from_user(srv, &user, &w)?;
    temp::tell(&m, w.name, &Parent::User(user.name.clone(), user.db.clone()), peer.client);
    let mut more = String::new();
    put(&mut more, "SubjectFromWebIdentityToken", &who.subject);
    put(&mut more, "Audience", &who.audience);
    put(&mut more, "Provider", sso.issuer());
    Ok(answer(WITH_TOKEN, &m, w.name, &more))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forms() {
        let q = |s: &str| Query::read(s).unwrap();
        let f = fields(&q("Version=1"), b"Action=AssumeRole&Policy=%7B%7D+x&RoleArn=a").unwrap();
        assert!(f.get("Version") == Some("1") && f.get("Policy") == Some("{} x") && known(&f, &[]).is_ok());
        for (q1, body) in [("Action=a", &b"Action=b"[..]), ("", b"a=1&a=1"), ("", b"a=\xff"), ("", b"a=%ff")] {
            assert!(fields(&q(q1), body).is_err());
        }
        for more in ["PolicyArns.member.1.arn=a", "ExternalId=1", "SerialNumber=1", "TokenCode=1", "Tags.member.1.Key=a", "WebIdentityToken=a"] {
            assert_eq!(known(&q(more), &[]).unwrap_err().code, "InvalidParameterValue", "{more}");
        }
        assert!(known(&q("ExternalId="), &[]).is_ok());
        let w = |s: &str| wish(&q(s), "me").map(|w| (w.name.to_string(), w.seconds, w.policy.is_some())).ok();
        assert_eq!(w(""), Some(("me".into(), 3600, false)));
        assert_eq!(w("RoleSessionName=phone-7&DurationSeconds=900&Policy=x"), Some(("phone-7".into(), 900, true)));
        assert!(["RoleSessionName=a", "RoleSessionName=a%20b", "RoleSessionName=%C3%BC%C3%BC", "DurationSeconds=x", "DurationSeconds=1.5"].iter().all(|s| w(s).is_none()));
    }
}

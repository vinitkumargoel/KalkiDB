//! Locked files as S3 has them: ?object-lock of a bucket, ?retention and ?legal-hold of a file, and the headers with which a file is stored
//! locked. What a lock keeps is decided in doors/files/locks.rs.
use super::allow::Act;
use super::no::{No, invalid, no, no_bucket, no_key, not_here};
use super::xml::{all, body, malformed, page, put, text};
use super::{Call, dates, plain, versions};
use crate::doors::files::Card;
use crate::doors::files::locks::{self, Lock, Locks, Mode, Span};
use crate::doors::web_server::{Answer, Method};

fn no_locks() -> No {
    no("400 Bad Request", "InvalidRequest", "Bucket is missing Object Lock Configuration")
}
fn mode_of(s: &str) -> Option<Mode> {
    [Mode::Governance, Mode::Compliance].into_iter().find(|m| m.name().to_ascii_uppercase() == s)
}
/// What a key has to be allowed beside `act`, for the locks that the headers ask for.
pub fn needs(c: &Call, act: Act) -> Vec<Act> {
    let has = |name: &str, v: &str| c.r.header(name).is_some_and(|h| h.trim().eq_ignore_ascii_case(v));
    let mut all = vec![];
    if act == Act::PutObject && c.r.header("x-amz-object-lock-mode").is_some_and(|m| !m.trim().is_empty()) {
        all.push(Act::PutObjectRetention);
    }
    if act == Act::PutObject && has("x-amz-object-lock-legal-hold", "ON") {
        all.push(Act::PutObjectLegalHold);
    }
    if act == Act::CreateBucket && has("x-amz-bucket-object-lock-enabled", "true") {
        all.extend([Act::PutBucketObjectLockConfiguration, Act::PutBucketVersioning]);
    }
    all
}
/// Does this request want to pass by locks of the mode governance? An error: its key may not, for this file.
pub fn passes(c: &Call, key: &str) -> Result<bool, No> {
    if !c.r.header("x-amz-bypass-governance-retention").is_some_and(|v| v.eq_ignore_ascii_case("true")) {
        return Ok(false);
    }
    c.allow(Act::BypassGovernanceRetention, &c.bucket, key)?;
    Ok(true)
}

// ---- a bucket ----

/// ?object-lock
pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    match c.r.method {
        Method::Get | Method::Head => {
            body(c)?;
            let b = c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?;
            let l = Locks::of(&b)?.ok_or_else(|| no("404 Not Found", "ObjectLockConfigurationNotFoundError", "This bucket has no locked files."))?;
            Ok(page("ObjectLockConfiguration", &written(&l)))
        }
        Method::Put => {
            let to = read(&body(c)?)?;
            to.check().map_err(|e| invalid(e.msg))?;
            if c.files.set_locks(&c.bucket, &to)? { Ok(plain("200 OK", String::new())) } else { Err(no_bucket()) }
        }
        _ => Err(not_here("this kind of request for locks. A bucket that has them keeps them")),
    }
}
fn written(l: &Locks) -> String {
    let mut o = String::from("<ObjectLockEnabled>Enabled</ObjectLockEnabled>");
    if let Some((mode, span)) = l.usual {
        o.push_str("<Rule><DefaultRetention>");
        put(&mut o, "Mode", &mode.name().to_ascii_uppercase());
        match span {
            Span::Days(n) => put(&mut o, "Days", &n.to_string()),
            Span::Years(n) => put(&mut o, "Years", &n.to_string()),
        }
        o.push_str("</DefaultRetention></Rule>");
    }
    o
}
fn read(xml: &str) -> Result<Locks, No> {
    let whole = *all(xml, "ObjectLockConfiguration").first().ok_or_else(malformed)?;
    if text(whole, "ObjectLockEnabled").as_deref().map(str::trim) != Some("Enabled") {
        return Err(malformed());
    }
    let rules = all(whole, "Rule");
    let Some(rule) = rules.first() else { return Ok(Locks::default()) };
    let usual = *all(rule, "DefaultRetention").first().filter(|_| rules.len() == 1).ok_or_else(malformed)?;
    let mode = text(usual, "Mode").and_then(|m| mode_of(m.trim())).ok_or_else(malformed)?;
    // (None: it isn't there. One that is no number is an error, and not a bucket without a time)
    let n = |name: &str| if all(usual, name).is_empty() { Ok(None) } else { text(usual, name).and_then(|t| t.trim().parse::<i32>().ok()).map(|n| Some(n as i64)).ok_or_else(malformed) };
    match (n("Days")?, n("Years")?) {
        (Some(n), None) => Ok(Locks { usual: Some((mode, Span::Days(n))) }),
        (None, Some(n)) => Ok(Locks { usual: Some((mode, Span::Years(n))) }),
        _ => Err(malformed()),
    }
}

// ---- a file ----

/// ?retention and ?legal-hold
pub fn of_file(c: &mut Call) -> Result<Answer, No> {
    let hold = c.about == "legal-hold";
    match c.r.method {
        Method::Get | Method::Head => {
            body(c)?;
            let card = versions::find(&mut c.files, &c.bucket, &c.key, c.q.get("versionId"))?;
            if !locks::has(&c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?) {
                return Err(no_locks());
            }
            let none = || no("404 Not Found", "NoSuchObjectLockConfiguration", "This file has no such lock.");
            let mut o = String::new();
            if hold {
                if !card.lock.held {
                    return Err(none());
                }
                put(&mut o, "Status", "ON");
                return Ok(page("LegalHold", &o));
            }
            let (mode, until) = card.lock.until.ok_or_else(none)?;
            put(&mut o, "Mode", &mode.name().to_ascii_uppercase());
            put(&mut o, "RetainUntilDate", &dates::iso(until));
            Ok(page("Retention", &o))
        }
        Method::Put => {
            let past = passes(c, &c.key)?;
            let sent = body(c)?;
            let v = c.q.get("versionId").map(String::from);
            // (this knows why there is none)
            versions::find(&mut c.files, &c.bucket, &c.key, v.as_deref())?;
            let v = versions::wanted(v.as_deref());
            let card = if hold {
                c.files.hold_version(&c.bucket, &c.key, v, held(&sent)?)?
            } else {
                c.files.lock_until(&c.bucket, &c.key, v, until(&sent)?, past).map_err(refused)?
            }
            .ok_or_else(no_key)?;
            Ok(plain("200 OK", format!("x-amz-version-id: {}\r\n", card.version_id())))
        }
        _ => Err(not_here("this kind of request for locks")),
    }
}
/// A time that has passed is a mistake of the sender.
fn refused(e: crate::base::err::Err) -> No {
    if e.code == crate::base::err::BAD_VALUE { invalid(e.msg) } else { e.into() }
}
fn held(xml: &str) -> Result<bool, No> {
    let whole = *all(xml, "LegalHold").first().ok_or_else(malformed)?;
    match text(whole, "Status").as_deref().map(str::trim) {
        Some("ON") => Ok(true),
        Some("OFF") => Ok(false),
        _ => Err(malformed()),
    }
}
/// None: the lock is to end.
fn until(xml: &str) -> Result<Option<(Mode, i64)>, No> {
    let whole = *all(xml, "Retention").first().ok_or_else(malformed)?;
    match (all(whole, "Mode").first(), all(whole, "RetainUntilDate").first()) {
        (None, None) if whole.trim().is_empty() => Ok(None),
        (Some(m), Some(t)) => Ok(Some((mode_of(m.trim()).ok_or_else(malformed)?, time(t.trim()).ok_or_else(malformed)?))),
        _ => Err(malformed()),
    }
}
/// A time as programs write it: with Z at the end, or with how far their clock is from it, as boto3 and others do.
pub fn time(t: &str) -> Option<i64> {
    if t.ends_with('Z') {
        return dates::from_iso(t);
    }
    let (t, zone) = t.split_at_checked(t.len().checked_sub(6)?)?;
    let (h, m) = zone.get(1..)?.split_once(':')?;
    let digits = |s: &str| s.len() == 2 && s.bytes().all(|c| c.is_ascii_digit());
    let by = (digits(h) && digits(m)).then(|| Some((h.parse::<i64>().ok()? * 60 + m.parse::<i64>().ok()?) * 60_000))??;
    let at = dates::from_iso(&format!("{t}Z"))?;
    match zone.as_bytes()[0] {
        b'+' => Some(at - by),
        b'-' => Some(at + by),
        _ => None,
    }
}

// ---- headers ----

/// The lock with which a file is to be stored.
pub fn of_request(c: &Call) -> Result<Lock, No> {
    let h = |name: &str| c.r.header(name).map(str::trim).filter(|v| !v.is_empty());
    let until = match (h("x-amz-object-lock-mode"), h("x-amz-object-lock-retain-until-date")) {
        (None, None) => None,
        (Some(m), Some(t)) => {
            let mode = mode_of(m).ok_or_else(|| invalid("x-amz-object-lock-mode is GOVERNANCE or COMPLIANCE."))?;
            let t = time(t).ok_or_else(|| invalid("The time in x-amz-object-lock-retain-until-date can't be read. It is like 2027-01-31T12:00:00Z."))?;
            let lock = Lock { until: Some((mode, t)), held: false };
            if !lock.is_on() {
                return Err(invalid("The time in x-amz-object-lock-retain-until-date has to be still to come."));
            }
            lock.until
        }
        _ => return Err(invalid("x-amz-object-lock-mode and x-amz-object-lock-retain-until-date go together.")),
    };
    let held = match h("x-amz-object-lock-legal-hold") {
        None | Some("OFF") => false,
        Some("ON") => true,
        Some(_) => return Err(invalid("x-amz-object-lock-legal-hold is ON or OFF.")),
    };
    Ok(Lock { until, held })
}
/// The headers that say how a file is locked, for who may ask for that.
pub fn headers(c: &Call, card: &Card) -> String {
    let mut o = String::new();
    let may = |act| !c.signed.key.id.is_empty() && c.signed.key.rights.allows(act, &c.bucket, &c.key, &c.facts);
    if let Some((mode, t)) = card.lock.until.filter(|_| may(Act::GetObjectRetention)) {
        o.push_str(&format!("x-amz-object-lock-mode: {}\r\nx-amz-object-lock-retain-until-date: {}\r\n", mode.name().to_ascii_uppercase(), dates::iso(t)));
    }
    if card.lock.held && may(Act::GetObjectLegalHold) {
        o.push_str("x-amz-object-lock-legal-hold: ON\r\n");
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn settings_are_read() {
        let xml = |inside: &str| read(&format!("<ObjectLockConfiguration xmlns=\"x\">{inside}</ObjectLockConfiguration>")).map_err(|e| e.code);
        let on = "<ObjectLockEnabled>Enabled</ObjectLockEnabled>";
        let rule = |inside: &str| xml(&format!("{on}<Rule><DefaultRetention>{inside}</DefaultRetention></Rule>"));
        assert_eq!(xml(on), Ok(Locks::default()));
        assert_eq!(rule("<Mode>GOVERNANCE</Mode><Days>30</Days>"), Ok(Locks { usual: Some((Mode::Governance, Span::Days(30))) }));
        assert_eq!(rule("<Years>1</Years><Mode>COMPLIANCE</Mode>"), Ok(Locks { usual: Some((Mode::Compliance, Span::Years(1))) }));
        for wrong in ["", "<Mode>GOVERNANCE</Mode>", "<Days>1</Days>", "<Mode>governance</Mode><Days>1</Days>", "<Mode>GOVERNANCE</Mode><Days>1</Days><Years>1</Years>", "<Mode>GOVERNANCE</Mode><Days>x</Days>"] {
            assert_eq!(rule(wrong), Err("MalformedXML"), "{wrong}");
        }
        assert!(xml("").is_err() && xml("<ObjectLockEnabled>Disabled</ObjectLockEnabled>").is_err() && xml(&format!("{on}<Rule></Rule>")).is_err() && read("").is_err());
        let l = Locks { usual: Some((Mode::Compliance, Span::Years(7))) };
        assert_eq!(xml(&written(&l)), Ok(l));
    }
    #[test]
    fn locks_of_files_are_read() {
        let r = |inside: &str| until(&format!("<Retention>{inside}</Retention>")).map_err(|e| e.code);
        assert_eq!(r("<Mode>GOVERNANCE</Mode><RetainUntilDate>2013-05-24T00:00:01Z</RetainUntilDate>"), Ok(Some((Mode::Governance, 1_369_353_601_000))));
        assert_eq!((r(""), until("<Retention/>").map_err(|e| e.code)), (Ok(None), Ok(None)));
        for wrong in ["<Mode>GOVERNANCE</Mode>", "<RetainUntilDate>2013-05-24T00:00:01Z</RetainUntilDate>", "<Mode>X</Mode><RetainUntilDate>2013-05-24T00:00:01Z</RetainUntilDate>", "<Mode>GOVERNANCE</Mode><RetainUntilDate>soon</RetainUntilDate>", "x"] {
            assert!(r(wrong).is_err(), "{wrong}");
        }
        assert!(held("<LegalHold><Status>ON</Status></LegalHold>").unwrap() && !held("<LegalHold><Status>OFF</Status></LegalHold>").unwrap() && held("<LegalHold/>").is_err());
        // zones
        assert_eq!(time("2013-05-24T02:00:01.000+02:00"), Some(1_369_353_601_000));
        assert_eq!(time("2013-05-23T18:30:01-05:30"), Some(1_369_353_601_000));
        assert!(["", "ü", "+02:00", "2013-05-24T02:00:01", "2013-05-24T02:00:01+2:00", "2013-05-24T02:00:01+-1:00", "2013-05-24T02:00:01üü00"].iter().all(|t| time(t).is_none()));
    }
}

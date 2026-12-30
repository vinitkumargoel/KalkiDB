//! Tags: ?tagging of a bucket and of a file, and the header x-amz-tagging with which a file comes with them.
use super::no::{No, invalid, no, no_bucket, no_key, not_here};
use super::xml::{all, body, malformed, page, put, text};
use super::{Call, objects, plain, unescape};
use crate::base::err::*;
use crate::doors::files::Card;
use crate::doors::files::tags::{self, OF_BUCKET, OF_FILE, Tags};
use crate::doors::web_server::{Answer, Method};

/// ?tagging of a bucket
pub fn of_bucket(c: &mut Call) -> Result<Answer, No> {
    match c.r.method {
        Method::Get | Method::Head => {
            body(c)?;
            let all = tags::of_bucket(&c.files.bucket(&c.bucket)?.ok_or_else(no_bucket)?);
            if all.is_empty() {
                return Err(no("404 Not Found", "NoSuchTagSet", "This bucket has no tags."));
            }
            Ok(shown(&all))
        }
        Method::Put | Method::Delete => {
            let new = wanted(c, OF_BUCKET)?;
            if !tags::set(&mut c.files, &c.bucket, Some(&new))? {
                return Err(no_bucket());
            }
            Ok(plain("204 No Content", String::new()))
        }
        _ => Err(not_here("this kind of request for tags")),
    }
}
/// ?tagging of a file
pub fn of_file(c: &mut Call) -> Result<Answer, No> {
    // (an older version, once there are any, has a card of its own, and this is where to look for it)
    objects::no_versions(c.q.get("versionId"))?;
    let done = match c.r.method {
        Method::Get | Method::Head => {
            body(c)?;
            let card = c.files.card(&c.bucket, &c.key)?.ok_or_else(no_key)?;
            return Ok(Answer { more: version(&card), ..shown(&card.tags) });
        }
        Method::Put => "200 OK",
        Method::Delete => "204 No Content",
        _ => return Err(not_here("this kind of request for tags")),
    };
    let new = wanted(c, OF_FILE)?;
    match c.files.describe(&c.bucket, &c.key, |card| card.tags = new.clone()) {
        Ok(card) => Ok(plain(done, version(&card.ok_or_else(no_key)?))),
        Err(e) if e.code == WRITE_CONFLICT => Err(no("409 Conflict", "OperationAborted", "The file was changed again and again meanwhile. Try again.")),
        Err(e) => Err(e.into()),
    }
}
fn version(card: &Card) -> String {
    if card.version.is_empty() { String::new() } else { format!("x-amz-version-id: {}\r\n", card.version) }
}
fn shown(all: &Tags) -> Answer {
    let mut o = String::from("<TagSet>");
    for (name, value) in all {
        o.push_str("<Tag>");
        put(&mut o, "Key", name);
        put(&mut o, "Value", value);
        o.push_str("</Tag>");
    }
    page("Tagging", &(o + "</TagSet>"))
}
/// The tags that there should be after this request: none after a DELETE.
fn wanted(c: &mut Call, most: usize) -> Result<Tags, No> {
    let sent = body(c)?;
    if c.r.method == Method::Delete { Ok(vec![]) } else { checked(sent_as_xml(&sent)?, most) }
}
fn sent_as_xml(xml: &str) -> Result<Tags, No> {
    let whole = *all(xml, "Tagging").first().ok_or_else(malformed)?;
    let set = *all(whole, "TagSet").first().ok_or_else(malformed)?;
    all(set, "Tag").into_iter().map(|t| Some((text(t, "Key")?, text(t, "Value")?))).collect::<Option<_>>().ok_or_else(malformed)
}
fn checked(tags: Tags, most: usize) -> Result<Tags, No> {
    let code = if tags.len() > most { "BadRequest" } else { "InvalidTag" };
    tags::check(&tags, most).map_err(|e| no("400 Bad Request", code, e.msg))?;
    Ok(tags)
}
/// Those with which a file is to be stored. They come as in the query of an address: a=1&b=2
pub fn of_request(c: &Call) -> Result<Tags, No> {
    // (Amazon's kit for JavaScript puts the header into the query of a link)
    let sent = c.r.header("x-amz-tagging").or_else(|| c.q.get("x-amz-tagging")).unwrap_or("");
    checked(sent_as_query(sent).ok_or_else(|| invalid("x-amz-tagging has to be URL encoded UTF-8, as a=1&b=2."))?, OF_FILE)
}
fn sent_as_query(s: &str) -> Option<Tags> {
    // (a space may come as a plus sign, as in forms)
    let text = |s: &str| String::from_utf8(unescape(&s.replace('+', " "))).ok();
    let pair = |p: &str| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        Some((text(k)?, text(v)?))
    };
    s.split('&').filter(|p| !p.is_empty()).map(pair).collect()
}
/// Does a copy get the tags of this request instead of those of its source?
pub fn anew(c: &Call) -> Result<bool, No> {
    match c.r.header("x-amz-tagging-directive") {
        None | Some("COPY") => Ok(false),
        Some("REPLACE") => Ok(true),
        Some(_) => Err(invalid("x-amz-tagging-directive is COPY or REPLACE.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sent_in_both_ways() {
        let tags = |all: &[(&str, &str)]| Some(all.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Tags>());
        assert_eq!(sent_as_query("a=1&b=&c&d+e=f%2Bg%20h&=x&i=j=k"), tags(&[("a", "1"), ("b", ""), ("c", ""), ("d e", "f+g h"), ("", "x"), ("i", "j=k")]));
        assert_eq!((sent_as_query(""), sent_as_query("a=%FF")), (tags(&[]), None));
        let xml = |inside: &str| sent_as_xml(&format!("<Tagging xmlns=\"x\">{inside}</Tagging>")).ok();
        assert_eq!(xml("<TagSet><Tag><Key> a&amp;</Key><Value/></Tag><Tag><Value>2</Value><Key>b</Key></Tag></TagSet>"), tags(&[(" a&", ""), ("b", "2")]));
        assert_eq!(xml("<TagSet/>"), tags(&[]));
        for broken in ["", "<TagSet>", "<TagSet><Tag><Key>a</Key></Tag></TagSet>", "<TagSet><Tag><Value>a</Value></Tag></TagSet>"] {
            assert_eq!(xml(broken), None, "{broken}");
        }
    }
}

//! Tags: ?tagging of a bucket and of a file, and the header x-amz-tagging with which a file comes with them.
use super::no::{No, invalid, no, no_bucket, no_key, not_here};
use super::xml::{all, body, malformed, page, put, text};
use super::{Call, plain, unescape, versions};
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
    let done = match c.r.method {
        Method::Get | Method::Head => {
            body(c)?;
            let card = versions::find(&mut c.files, &c.bucket, &c.key, c.q.get("versionId"))?;
            return Ok(Answer { more: version(c, &card), ..shown(&card.tags) });
        }
        Method::Put => "200 OK",
        Method::Delete => "204 No Content",
        _ => return Err(not_here("this kind of request for tags")),
    };
    let new = wanted(c, OF_FILE)?;
    // (this knows why there is none)
    let v = c.q.get("versionId").map(String::from);
    versions::find(&mut c.files, &c.bucket, &c.key, v.as_deref())?;
    let card = c.files.change_version(&c.bucket, &c.key, versions::wanted(v.as_deref()), |card| card.tags = new.clone())?;
    Ok(plain(done, version(c, &card.ok_or_else(no_key)?)))
}
/// The header with the version, if the bucket keeps them or one was asked for.
fn version(c: &Call, card: &Card) -> String {
    let named = card.order > 0 || versions::wanted(c.q.get("versionId")).is_some();
    if named { format!("x-amz-version-id: {}\r\n", card.version_id()) } else { String::new() }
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
/// Those that a bucket is made with.
pub fn of_new_bucket(xml: &str) -> Result<Tags, No> {
    checked(all(xml, "Tag").into_iter().map(|t| Some((text(t, "Key")?, text(t, "Value")?))).collect::<Option<_>>().ok_or_else(malformed)?, OF_BUCKET)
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

//! What is Azure's own: requests are signed with the key of the storage account, and a large file goes in blocks, which a list then makes one
//! of. Blocks that no list names are deleted there after a week.
use super::cloud::{Ask, Cloud, PART, part_of};
use crate::backups::vault::s3::escape;
use crate::base::base64::{base64, unbase64};
use crate::base::clock::now_ms;
use crate::base::hash::md5;
use crate::doors::s3::dates;
use aws_lc_rs::hmac;
use std::io;

/// The version of the service that these requests are written for. (The class "Cold" came with 2021-12-02.)
const VERSION: &str = "2023-11-03";

/// The headers of a request with its signature ("Shared Key").
pub(super) fn signed(cloud: &Cloud, q: &Ask, path: &str) -> io::Result<Vec<(String, String)>> {
    let key = unbase64(&cloud.tier.secret).ok_or_else(|| io::Error::other("the key of the storage account can't be read"))?;
    let mut h: Vec<(String, String)> = q.headers.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    h.push(("x-ms-date".into(), dates::http(now_ms())));
    h.push(("x-ms-version".into(), VERSION.into()));
    h.sort();
    let sum = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, &key), text(&cloud.tier.id, q, &h, path).as_bytes());
    h.push(("authorization".into(), format!("SharedKey {}:{}", cloud.tier.id, base64(sum.as_ref()))));
    h.push(("host".into(), cloud.host.header()));
    Ok(h)
}
/// What is signed. `h`: the headers, in order.
fn text(account: &str, q: &Ask, h: &[(String, String)], path: &str) -> String {
    let one = |name: &str| h.iter().find(|x| x.0 == name).map_or("", |x| &x.1[..]);
    let len = if q.body.is_empty() { String::new() } else { q.body.len().to_string() };
    let lines = ["content-encoding", "content-language", "", "content-md5", "content-type", "date", "if-modified-since", "if-match", "if-none-match", "if-unmodified-since", "range"];
    let mut o = format!("{}\n", q.method);
    lines.iter().for_each(|n| o.push_str(&format!("{}\n", if n.is_empty() { &len } else { one(n) })));
    h.iter().filter(|x| x.0.starts_with("x-ms-")).for_each(|(k, v)| o.push_str(&format!("{k}:{v}\n")));
    o.push_str(&format!("/{account}{path}"));
    // (each one decoded: of ours only the ids of blocks have anything to decode)
    let query = |p: &str| p.split_once('=').map(|(k, v)| format!("\n{k}:{}", v.replace("%3D", "=").replace("%2B", "+").replace("%2F", "/")));
    q.query.split('&').filter_map(query).for_each(|l| o.push_str(&l));
    o
}
pub(super) fn put(cloud: &Cloud, name: &str, size: u64, part: &mut dyn FnMut(u64, u64) -> io::Result<Vec<u8>>) -> io::Result<()> {
    if size <= PART {
        let b = part(0, size)?;
        let mut headers = cloud.class();
        headers.extend([("x-ms-blob-type", "BlockBlob".to_string()), ("content-md5", base64(&md5(&b)))]);
        return cloud.text(&Ask { headers, body: &b, ..Ask::new("PUT", name) }).map(|_| ());
    }
    let (mut at, mut n, mut list) = (0, 0, String::new());
    while at < size {
        // (all ids have one length)
        let id = base64(format!("{n:09}").as_bytes());
        let to = size.min(at + part_of(size));
        let b = part(at, to)?;
        cloud.text(&Ask { query: format!("blockid={}&comp=block", escape(&id, false)), headers: vec![("content-md5", base64(&md5(&b)))], body: &b, ..Ask::new("PUT", name) })?;
        list.push_str(&format!("<Latest>{id}</Latest>"));
        (at, n) = (to, n + 1);
    }
    let list = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?><BlockList>{list}</BlockList>");
    let mut headers = cloud.class();
    // (this one is of the list, and not of the file)
    headers.retain(|h| h.0 != "content-type");
    headers.extend([("x-ms-blob-content-type", "application/octet-stream".to_string()), ("content-md5", base64(&md5(list.as_bytes())))]);
    cloud.text(&Ask { query: "comp=blocklist".into(), headers, body: list.as_bytes(), ..Ask::new("PUT", name) }).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn what_is_signed() {
        // (the example in Azure's documentation of "Authorize with Shared Key", with a block for the query)
        let h: Vec<_> = [("content-md5", "abc="), ("x-ms-date", "Fri, 26 Jun 2015 23:39:12 GMT"), ("x-ms-version", "2015-02-21")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        let q = Ask { query: "blockid=MDA%3D&comp=block".into(), body: b"12", ..Ask::new("PUT", "x") };
        assert_eq!(text("me", &q, &h, "/box/x"), "PUT\n\n\n2\nabc=\n\n\n\n\n\n\n\nx-ms-date:Fri, 26 Jun 2015 23:39:12 GMT\nx-ms-version:2015-02-21\n/me/box/x\nblockid:MDA=\ncomp:block");
    }
}

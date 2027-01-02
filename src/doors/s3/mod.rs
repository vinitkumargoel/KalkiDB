//! The door for programs that speak S3's protocol. This is where a request comes in: whose it is, what it wants, and which function does
//! it. The files themselves are doors/files.
pub mod allow;
mod asked;
mod batch;
mod buckets;
mod chunked;
mod conditions;
mod copy;
mod cors;
pub(in crate::doors) mod dates;
mod events;
mod form;
mod host;
mod incoming;
mod keys;
mod lambda;
mod lifecycle;
mod links;
mod list;
mod locks;
mod no;
mod objects;
mod people;
pub mod policy;
mod public;
mod rename;
mod replication;
mod select;
mod sign;
mod sts;
mod sums;
mod tags;
mod temp;
pub mod traffic;
mod uploads;
mod versions;
mod visitors;
mod whole;
mod xml;

use allow::{Act, Facts, Need, need};
use asked::Asks;
pub use buckets::is_name;
pub use conditions::{Part, range};
pub use cors::set_rules as set_cors;
pub use host::Domains;
pub use keys::S3Key;
pub use temp::command::command as temporary;
pub use links::link;
pub use locks::time as time_of_lock;
pub use sign::escape;
pub use sums::crc32;

use crate::base::hash::hex;
use crate::base::report;
use crate::commands::cmd::Server;
use crate::commands::history::{Change, History};
use crate::doors::files::Files;
use crate::doors::files::copies::REPLICA;
use crate::network::proxies::Proxies;
use crate::doors::web_server::{self, Answer, Method, Peer, Programs, Request, Rules, Service, Visit, Who};
use crate::replication::files;
use crate::types::bson::random_bytes;
use host::Place;
pub use keys::command;
pub use people::{command as access, of_name as rights_of};
pub use public::{forget_policy, policy_of, set_policy};
use no::{No, busy, invalid, no, not_here};
use sign::{Payload, Signed};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;
use traffic::Trace;

const RULES: Rules = Rules { most: 256, most_idle: 256, idle_time: Duration::from_secs(100), head_time: Duration::from_secs(5), programs: Some(Programs { full: FULL, guests: 128 }) };
const FULL: &[u8] = b"HTTP/1.1 503 Slow Down\r\nConnection: close\r\nRetry-After: 1\r\nContent-Type: application/xml\r\nContent-Length: 105\r\n\r\n\
    <Error><Code>SlowDown</Code><Message>The server has too many requests at a time. Again.</Message></Error>";

/// Lets programs in from now on, at the address that it returns and the others. `proxies`: web servers in front of it, whose word on where
/// requests come from is believed. `domains`: names under which the buckets are.
pub fn open(srv: &Arc<Server>, all: Vec<TcpListener>, proxies: Proxies, domains: Domains) -> io::Result<SocketAddr> {
    lambda::open_at(all.first());
    web_server::start(srv, all, "s3", Door { proxies, domains }, |at, url| {
        report::say('I', "CONTROL", &format!("programs can store files at {url} with S3's protocol"));
        web_server::warn_if_open(srv, at, "s3", "programs");
    })
}
struct Door {
    proxies: Proxies,
    domains: Domains,
}
/// A request whose signature is right.
pub struct Call<'a> {
    pub files: Files,
    pub signed: Signed,
    pub v: &'a mut Visit,
    /// Who sends it, also behind a proxy.
    pub peer: Peer,
    /// What conditions of policies look at.
    pub facts: Facts,
    pub r: &'a Request,
    pub q: Query,
    /// Empty: the request is about all buckets.
    pub bucket: String,
    /// Empty: it is about the bucket.
    pub key: String,
    /// The bucket is in the name of the host, not in the path.
    pub hosted: bool,
    /// The word in the query that says which setting it is about, as "acl".
    pub about: &'static str,
}
/// What follows the question mark, taken apart.
#[derive(Default, Debug)]
pub struct Query(Vec<(String, String)>);
impl Query {
    /// None: it has something that is no text. A plus sign is a space here, as S3 takes it and as `URLSearchParams` of JavaScript writes it:
    /// links by aws4fetch come so. Who means a plus sign sends %2B.
    pub fn read(s: &str) -> Option<Query> {
        let text = |s: &str| String::from_utf8(unescape(&s.replace('+', " "))).ok();
        let pair = |p: &str| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            Some((text(k)?, text(v)?))
        };
        s.split('&').filter(|p| !p.is_empty()).map(pair).collect::<Option<_>>().map(Query)
    }
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.iter().find(|p| p.0 == name).map(|p| &p.1[..])
    }
    pub fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
    pub fn all(&self) -> impl Iterator<Item = &(String, String)> {
        self.0.iter()
    }
}
/// Takes %XX back. A plus sign is a plus sign, as in the path; only the query has it for a space (`Query::read`).
pub fn unescape(s: &str) -> Vec<u8> {
    let (b, mut o, mut i) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    let digit = |i: usize| b.get(i).and_then(|c| (*c as char).to_digit(16));
    while i < b.len() {
        match (b[i], digit(i + 1), digit(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                o.push((h * 16 + l) as u8);
                i += 3;
            }
            (c, ..) => {
                o.push(c);
                i += 1;
            }
        }
    }
    o
}
/// An answer without a body.
pub fn plain(code: &'static str, more: String) -> Answer {
    Answer { code, kind: "", more, body: vec![] }
}

type Work = fn(&mut Call) -> Result<Answer, No>;
/// What a request asks for, the action that its key has to be allowed (`needs` has what goes with it), and what else it may ask for if it
/// changes something.
fn work(c: &Call) -> Result<(Work, Act, Option<Asks>), No> {
    use Method::*;
    let copies = c.r.header("x-amz-copy-source").is_some();
    let has = |w: &str| c.q.has(w);
    let of_key = !c.key.is_empty();
    let old = versions::wanted(c.q.get("versionId")).is_some();
    let read = |w: Work, act: Act| (w, act, None);
    let write = |w: Work, act: Act, a: Asks| (w, act, Some(a));
    Ok(match c.r.method {
        // (an address that begins with two slashes must not pass for the list of buckets: a program would save that as the file)
        _ if c.bucket.is_empty() && !c.key.is_empty() => return Err(no("400 Bad Request", "InvalidBucketName", "The address names no bucket. Does it begin with two slashes?")),
        // (whatever it is: nobody who asks for a changed file may get the file itself, or believe that it was changed)
        _ if lambda::is_asked(&c.q) => read(lambda::get, if old { Act::GetObjectVersion } else { Act::GetObject }),
        Get if c.bucket.is_empty() => read(buckets::all, Act::ListAllMyBuckets),
        Post if matches!(c.signed.payload, Payload::Form(_)) => write(form::store, Act::PutObject, asked::FORM),
        _ if c.bucket.is_empty() => return Err(no("405 Method Not Allowed", "MethodNotAllowed", "This is only for a bucket.")),
        // (it comes with POST, as the question is its body, and only reads)
        Post if of_key && c.about == "select" => read(select::select, if old { Act::GetObjectVersion } else { Act::GetObject }),
        m if !c.about.is_empty() => {
            let reads = matches!(m, Get | Head);
            let act = Act::of_setting(c.about, of_key, reads, m == Delete);
            (buckets::settings, if old { act.of_version() } else { act }, (!reads).then_some(asked::SETTING))
        }
        Get if of_key && has("uploadId") => read(uploads::parts, Act::ListMultipartUploadParts),
        Get | Head if of_key => read(objects::get, if old { Act::GetObjectVersion } else { Act::GetObject }),
        Put if of_key && has("renameObject") => write(rename::rename, Act::PutObject, asked::RENAME),
        Put if of_key && has("uploadId") && copies => write(uploads::part_copy, Act::PutObject, asked::PART_COPY),
        Put if of_key && has("uploadId") => write(uploads::part, Act::PutObject, asked::PART),
        Put if of_key && copies => write(copy::copy, Act::PutObject, asked::COPY),
        Put if of_key => write(objects::put, Act::PutObject, asked::PUT),
        Post if of_key && has("uploads") => write(uploads::begin, Act::PutObject, asked::BEGIN),
        Post if of_key && has("uploadId") => write(uploads::finish, Act::PutObject, asked::FINISH),
        Delete if of_key && has("uploadId") => write(uploads::abort, Act::AbortMultipartUpload, asked::ABORT),
        // (what is deleted by its version is gone for good, also from a bucket that keeps them: a key that only stores files can't do that)
        Delete if of_key => write(objects::remove, if old { Act::DeleteObjectVersion } else { Act::DeleteObject }, asked::REMOVE),
        Get if has("uploads") => read(uploads::list, Act::ListBucketMultipartUploads),
        Get => read(list::files, Act::ListBucket),
        Head => read(buckets::head, Act::HeadBucket),
        Put => write(buckets::make, Act::CreateBucket, asked::MAKE),
        Delete => write(buckets::remove, Act::DeleteBucket, asked::NOTHING),
        Post if has("delete") => write(objects::remove_many, Act::DeleteObject, asked::REMOVE_MANY),
        _ => return Err(not_here("this kind of request")),
    })
}
/// All that a request with this action does, as far as it is known before its body has come. (Copies and new names say later what they
/// take, and a list of files to delete which ones.)
fn needs(c: &Call, act: Act) -> Vec<Need> {
    if act.kind() == allow::Kind::File && c.key.is_empty() {
        let all = [act, Act::ReplicateObject];
        return all[..1 + usize::from(c.files.replica)].iter().map(|&act| Need { act, bucket: c.bucket.clone(), key: None }).collect();
    }
    let mut all = vec![need(act, &c.bucket, &c.key)];
    if c.files.replica && act.kind() == allow::Kind::File {
        all.push(need(Act::ReplicateObject, &c.bucket, &c.key));
    }
    if act == Act::PutObject && c.r.header("x-amz-tagging").is_some_and(|t| !t.is_empty()) {
        all.push(need(Act::PutObjectTagging, &c.bucket, &c.key));
    }
    all.extend(locks::needs(c, act).into_iter().map(|a| need(a, &c.bucket, &c.key)));
    all
}
impl Service for Door {
    fn rules(&self) -> &'static Rules {
        &RULES
    }
    fn trusts(&self, ip: IpAddr) -> bool {
        self.proxies.has(ip)
    }
    fn takes_files(&self) -> bool {
        true
    }
    fn headers(&self) -> &'static str {
        // a file may be a page: nothing in it may be taken for more than its kind says
        "Server: KalkiDB\r\nX-Content-Type-Options: nosniff\r\nVary: Origin\r\n"
    }
    fn answer(&self, v: &mut Visit, r: &Request) -> io::Result<Answer> {
        let (mut trace, used) = (Trace::begin(v.peer().client), v.used());
        // (programs write it to their logs)
        let id = hex(&random_bytes::<8>()).to_ascii_uppercase();
        let place = Place::of(r, &self.domains);
        let for_key = Query::read(&r.query).is_some_and(|q| sts::is(r, &q, place.as_ref().is_some_and(|p| p.bucket.is_empty() && p.key.is_empty())));
        let bucket = place.as_ref().filter(|p| !p.bucket.contains('\0')).map_or(String::new(), |p| p.bucket.clone());
        let done = place.ok_or_else(|| invalid("This name is not UTF-8.")).and_then(|p| self.enter(v, r, p, &mut trace));
        let mut a = done.unwrap_or_else(|no| {
            // (whoever still sends may never read the answer)
            if !r.chunked && !r.waits && r.len <= web_server::MAX_WASTE && v.is_unread() && v.waste(r) {
                v.stay(!r.closes);
            }
            trace.refused(no.code);
            if for_key { sts::refusal(no, &id) } else { no.answer(&r.path, &id) }
        });
        a.more.push_str(&format!("x-amz-request-id: {id}\r\n"));
        a.more.push_str(&cors::headers(v.server(), r, &bucket));
        a.more.push_str(unkept(&a.more, r));
        trace.answered(a.code, v.used().saturating_sub(used));
        v.when_sent(move |bytes, how| trace.sent(bytes, how));
        Ok(a)
    }
}
/// What keeps caches in between from holding an answer back for others, and from showing a file after it was deleted, replaced or closed.
/// Cloudflare keeps pictures, films and the like for two hours if nothing is said, and a 404 for some minutes. What someone signed for is for
/// them alone: that is said to caches only, as programs take Cache-Control for the file's own. Anyone else gets the file's own, if it has one.
fn unkept(said: &str, r: &Request) -> &'static str {
    let signed = r.header("authorization").is_some() || Query::read(&r.query).is_some_and(|q| q.has("X-Amz-Signature"));
    let own = |name: &str| said.lines().any(|l| l.split_once(':').is_some_and(|(k, _)| k.eq_ignore_ascii_case(name)));
    match () {
        _ if signed => "CDN-Cache-Control: no-store\r\n",
        _ if own("cache-control") || own("expires") => "",
        _ => "Cache-Control: no-cache\r\n",
    }
}
fn names_fit(bucket: &str, key: &str) -> Result<(), No> {
    if key.len() > 1024 {
        return Err(no("400 Bad Request", "KeyTooLongError", "A key can have 1024 bytes."));
    }
    if key.contains('\0') || bucket.contains('\0') {
        return Err(invalid("A name can't have a NUL byte."));
    }
    // (however it was written)
    if bucket.contains('/') {
        return Err(no("400 Bad Request", "InvalidBucketName", "The name of a bucket can't have a slash."));
    }
    Ok(())
}
impl Door {
    fn enter(&self, v: &mut Visit, r: &Request, Place { bucket, key, hosted }: Place, trace: &mut Trace) -> Result<Answer, No> {
        let srv = v.server().clone();
        names_fit(&bucket, &key)?;
        let q = Query::read(&r.query).ok_or_else(|| invalid("The query is not UTF-8."))?;
        let about = asked::WORDS.iter().find(|w| q.has(w)).copied().unwrap_or("");
        trace.about(r, &q, &bucket, &key, about);
        let for_key = sts::is(r, &q, bucket.is_empty() && key.is_empty());
        if r.method == Method::Options && !for_key {
            return cors::asked(&mut cors::Unsigned { files: Files::new(&srv), bucket, r });
        }
        // (a key may have been deleted, or a file closed or replaced, and this member doesn't know of it)
        if files::too_old(&srv) {
            let who = "This member of the replica set has not had the newest files and keys for a while. Ask another one.";
            return Err(No { more: "Retry-After: 1\r\n".into(), ..no("503 Service Unavailable", "ServiceUnavailable", who) });
        }
        let from = v.peer().clone();
        let proxied = self.proxies.has(from.client);
        let peer = Peer { client: self.proxies.sender(&r.via, from.client), ..from };
        trace.from(peer.client);
        if for_key {
            return sts::enter(v, r, &q, &peer);
        }
        let of_form;
        let (r, q, key, signed) = if form::is(r, &q, &bucket, &key) {
            let f = form::open(v, r, &bucket).map_err(|no| keys::refused(no, &peer))?;
            names_fit(&bucket, &f.key)?;
            trace.about(r, &q, &bucket, &f.key, about);
            of_form = f.r;
            (&of_form, Query::default(), f.key, f.signed)
        } else {
            if !visitors::is_signed(r, &q) {
                return visitors::visit(v, r, &q, peer, proxied, Place { bucket, key, hosted });
            }
            let signed = sign::check(&srv, r, &q).map_err(|no| keys::refused(no, &peer))?;
            (r, q, key, signed)
        };
        trace.key(&signed.key);
        signed.key.enter(&srv, &peer)?;
        // (a form is signed by a key and sent by anyone, as a link is)
        let id = signed.key.behind();
        let who = if r.header("authorization").is_some() { Who::Key(id) } else { Who::Link(id, peer.client) };
        if !v.known_as(who)? {
            return Err(busy());
        }
        let own = asked::unfolded(r, &q)?;
        let r = own.as_ref().unwrap_or(r);
        let mut c = Call { files: Files::new(&srv), signed, v, peer, facts: Facts::default(), r, q, bucket, key, hosted, about };
        // (a form is sent by someone without a key, whose headers nobody has signed)
        c.files.replica = r.header(REPLICA).is_some() && r.header("authorization").is_some();
        c.facts = Facts::of(&c, proxied);
        if batch::is_one(&c) {
            let a = batch::answer(&mut c)?;
            if c.r.method != Method::Get {
                c.note();
            }
            return Ok(a);
        }
        let (work, act, asks) = work(&c)?;
        let mut needs = needs(&c, act);
        if let Some(n) = needs.iter().find(|n| !c.signed.key.rights.has(n, &c.facts)) {
            return Err(allow::refusal(n.act));
        }
        // (before its body is read, which would be in vain)
        if asks.is_some()
            && let Some(host) = files::elsewhere(&srv)
        {
            let who = if host.is_empty() { "No member of the replica set is primary now.".into() } else { format!("This member of the replica set only reads. The primary is {host}.") };
            return Err(No { more: "Retry-After: 1\r\n".into(), ..no("503 Service Unavailable", "ServiceUnavailable", who) });
        }
        asked::check(&c, asks.as_ref())?;
        if asks.is_some() {
            // Its body can take hours, and the key can be stopped meanwhile. A copy has to be allowed to read all the while, too.
            needs.extend(copy::from(&c));
            c.only_while(needs);
        }
        let a = work(&mut c)?;
        // what changes a bucket, and not only the files in it, belongs into the change log wherever it was done
        if asks.is_some() && c.key.is_empty() && !matches!(act, Act::PutObject | Act::DeleteObject | Act::DeleteObjectVersion) {
            c.note();
        }
        Ok(a)
    }
}
impl Call<'_> {
    fn note(&self) {
        let Some(h) = self.v.server().history.get() else { return };
        let does = match self.r.method {
            Method::Put => "put",
            Method::Delete => "delete",
            _ => "change",
        };
        if batch::is_one(self) {
            // (each has an address of its own, and what it does is in the list of jobs)
            return self.note_as(h, format!("batch job: {}", self.key.trim_end_matches('/').rsplit("jobs").next().filter(|r| !r.is_empty()).map_or("create".into(), |r| format!("change {}", r.trim_matches('/')))));
        }
        let did = if self.about.is_empty() { format!("bucket: {does}") } else { format!("bucket: {does} {}", self.about) };
        self.note_as(h, did)
    }
    fn note_as(&self, h: &History, did: String) {
        h.add(&Change { by: self.signed.key.label(), from: &self.peer.client.to_string(), via: "S3", did: &did, on: &self.bucket, what: &self.signed.key.id, n: None });
    }
}

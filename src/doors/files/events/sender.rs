//! Sends the messages of one address, the oldest first, and deletes them when they were taken.
//!
//! When nobody answers there, all of them wait, longer each time. When the program is there and refuses a message, only those of the same
//! file wait behind it: one that it can't cope with must not hold up the others, and the messages of a file stay in order.
use super::NEWS;
use super::keeper::{delete, find, goes_on, lane, too_old};
use super::post::{self, Fate, Line, REFUSED};
use super::settings::{self, Address};
use crate::base::clock::now_ms;
use crate::base::err::*;
use crate::base::report::say;
use crate::commands::cmd::Server;
use crate::doors::files::Files;
use crate::types::bson::*;
use crate::types::date_format::iso;
use crate::types::json_text::quote;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Messages that go in one request, if many wait.
const TOGETHER: usize = 50;
/// Messages that are read at a time.
const PAGE: usize = 200;
/// After so long a sender lets others have its place.
const TURN: Duration = Duration::from_secs(10);
/// The longest pause.
const PAUSE: u64 = 900;
/// If so many files wait because of refusals, the program as a whole is in trouble.
const REFUSALS: usize = 20;

/// What is known of the messages of an address, on the primary and in memory only.
pub(super) struct Lane {
    pub(super) waiting: i64,
    /// A sender is at work.
    pub(super) running: bool,
    /// When the next one is to begin.
    pub(super) due: Instant,
    /// How often it has failed in a row.
    tries: u32,
    failing: Option<(i64, &'static str)>,
    told: Option<i64>,
    seen: Instant,
    /// Its settings were changed while a sender was at work.
    renewed: bool,
    sending: Sending,
}
#[derive(Default)]
struct Sending {
    line: Option<Line>,
    /// Files with a refused message: how often, and when it is tried again.
    hurt: HashMap<String, (u32, Instant)>,
    /// Up to this message each goes alone, as they were refused together.
    alone: i64,
}
/// For the list of addresses.
#[derive(Default)]
pub(super) struct About {
    pub(super) waiting: i64,
    pub(super) told: Option<i64>,
    pub(super) failing: Option<(i64, &'static str)>,
}
impl Default for Lane {
    fn default() -> Lane {
        Lane { waiting: 0, running: false, due: Instant::now(), tries: 0, failing: None, told: None, seen: Instant::now(), renewed: false, sending: Sending::default() }
    }
}
impl Lane {
    pub(super) fn waits(&self) -> bool {
        self.waiting > 0 && !self.running
    }
    pub(super) fn more(&mut self, n: i64) {
        self.waiting += n;
        self.seen = Instant::now();
    }
    pub(super) fn fewer(&mut self, n: i64) {
        self.waiting = (self.waiting - n).max(0);
    }
    /// It has other settings: what has failed may work now.
    pub(super) fn renew(&mut self) {
        (self.due, self.tries, self.renewed) = (Instant::now(), 0, self.running);
        self.sending.hurt.clear();
        self.failing = None;
    }
    /// (an address that was taken away leaves this behind)
    pub(super) fn is_over(&self) -> bool {
        self.waiting == 0 && !self.running && self.seen.elapsed() > Duration::from_secs(7 * 86_400)
    }
    pub(super) fn about(&self) -> About {
        About { waiting: self.waiting, told: self.told, failing: self.failing }
    }
}
/// The pause after so many failures.
fn pause(tries: u32) -> Duration {
    Duration::from_secs((1 << tries.saturating_sub(1).min(20)).min(PAUSE))
}

/// Has a thread send what waits there. The state is locked.
pub(super) fn begin(srv: &Arc<Server>, to: String, term: i64, l: &mut Lane) {
    let (srv, sending) = (srv.clone(), std::mem::take(&mut l.sending));
    (l.running, l.renewed) = (true, false);
    let run = move || {
        // (whatever happens, the lane is free again)
        let mut left = Left { to: to.clone(), sending: Some(sending), next: Next::Later(Duration::from_secs(5)) };
        let sender = Sender { files: Files::lasting(&srv), srv, to, term };
        left.next = sender.run(left.sending.as_mut().unwrap());
    };
    if std::thread::Builder::new().name("file sender".into()).stack_size(4 << 20).spawn(run).is_err() {
        (l.running, l.due) = (false, Instant::now() + Duration::from_secs(1));
    }
}
/// When a lane goes on.
enum Next {
    Now,
    /// It is no failure: it is switched off, say, or a file waits.
    Later(Duration),
    /// It has failed, for this reason and at this address.
    Failed(&'static str, String),
}
struct Left {
    to: String,
    sending: Option<Sending>,
    next: Next,
}
impl Drop for Left {
    fn drop(&mut self) {
        let sending = self.sending.take().unwrap_or_default();
        let mut news = None;
        lane(&self.to, |l| {
            l.running = false;
            if l.renewed {
                (l.due, l.renewed) = (Instant::now(), false);
                return;
            }
            l.sending = sending;
            match &self.next {
                Next::Now => l.due = Instant::now(),
                Next::Later(d) => l.due = Instant::now() + *d,
                Next::Failed(why, at) => {
                    l.tries += 1;
                    l.due = Instant::now() + pause(l.tries);
                    if l.tries == 1 && l.failing.is_none() {
                        news = Some(format!("{at} can't be told of files: {why} It is tried again for a day"));
                    }
                    l.failing = Some((l.failing.map_or(now_ms(), |f| f.0), why));
                }
            }
        });
        if let Some(n) = news {
            say('W', "STORAGE", &n);
        }
        NEWS.notify_all();
    }
}
struct Sender {
    files: Files,
    srv: Arc<Server>,
    to: String,
    term: i64,
}
impl Sender {
    fn run(mut self, s: &mut Sending) -> Next {
        let start = Instant::now();
        while start.elapsed() < TURN {
            if !goes_on(&self.srv, self.term) {
                return Next::Later(Duration::from_secs(1));
            }
            match self.step(s) {
                Ok(None) => {}
                Ok(Some(n)) => return n,
                // (the keeper tells of a database in trouble)
                Err(_) => return Next::Later(Duration::from_secs(2)),
            }
        }
        Next::Now
    }
    /// Sends one request. None: there may be more to do.
    fn step(&mut self, s: &mut Sending) -> Res<Option<Next>> {
        let before = lane(&self.to, |l| l.waiting);
        let Some(first) = find(&mut self.files, 1, |o| self::of(o, &self.to, i64::MIN))?.pop() else {
            // all is sent (what came meanwhile is counted, but not in `before`)
            lane(&self.to, |l| l.fewer(before));
            return Ok(Some(Next::Now));
        };
        let bucket = opt_str(&first, "b").unwrap_or("").to_string();
        let b = self.files.bucket(&bucket)?;
        let Some(a) = b.and_then(|b| settings::addresses(&b).into_iter().find(|a| a.id == self.to)) else {
            // nobody wants them any more
            let n = delete(&mut self.files, &doc(|o| o.str("t", &self.to)))?;
            lane(&self.to, |l| l.fewer(n));
            return Ok(None);
        };
        if get(&first, b"at").is_some_and(|t| t.millis() < too_old()) {
            self.drop_old(&a)?;
            return Ok(None);
        }
        if !a.on {
            return Ok(Some(Next::Later(Duration::from_secs(60))));
        }
        let some = match self.pick(s)? {
            Ok(some) => some,
            Err(due) => return Ok(Some(Next::Later(due.saturating_duration_since(Instant::now())))),
        };
        let Some(secret) = a.secret(&self.srv) else { return Ok(Some(Next::Failed("What its messages are signed with is lost. Renew its secret.", host(&a.url)))) };
        let fate = post::post(&a.url, &secret, &id_of(&some[0]).to_string(), &body(&some), settings::allowed(), &mut s.line);
        self.after(s, &a, &some, fate)
    }
    fn after(&mut self, s: &mut Sending, a: &Address, some: &[Vec<u8>], fate: Fate) -> Res<Option<Next>> {
        let key = opt_str(&some[0], "k").unwrap_or("");
        match fate {
            Fate::Taken => {
                let ids = V::array(some.iter().map(|d| V::i64(id_of(d))));
                let n = delete(&mut self.files, &doc(|o| o.doc("_id", &doc(|o| o.raw(ARRAY, b"$in", &ids.b)))))?;
                s.hurt.remove(key);
                let back = lane(&self.to, |l| {
                    l.fewer(n);
                    (l.tries, l.told) = (0, Some(now_ms()));
                    s.hurt.is_empty() && l.failing.take().is_some()
                });
                if back {
                    say('I', "STORAGE", &format!("{} can be told of files again", host(&a.url)));
                }
                Ok(None)
            }
            Fate::Refused if some.len() > 1 => {
                s.alone = id_of(&some[some.len() - 1]);
                Ok(None)
            }
            Fate::Refused => {
                let tries = s.hurt.get(key).map_or(1, |h| h.0 + 1);
                s.hurt.insert(key.into(), (tries, Instant::now() + pause(tries)));
                if s.hurt.len() >= REFUSALS {
                    return Ok(Some(Next::Failed(REFUSED, host(&a.url))));
                }
                let first = lane(&self.to, |l| l.failing.replace(l.failing.unwrap_or((now_ms(), REFUSED))).is_none());
                if first {
                    say('W', "STORAGE", &format!("{} refuses to be told of a file in the bucket {}. It is tried again for a day", host(&a.url), opt_str(&some[0], "b").unwrap_or("")));
                }
                Ok(None)
            }
            Fate::Down(why) => Ok(Some(Next::Failed(why, host(&a.url)))),
        }
    }
    /// The next messages that may go, all of which fit into one request. Otherwise when the next one may.
    fn pick(&mut self, s: &mut Sending) -> Res<Result<Vec<Vec<u8>>, Instant>> {
        let now = Instant::now();
        let (mut some, mut waits, mut after, mut next) = (vec![], HashSet::new(), i64::MIN, None::<Instant>);
        loop {
            let page = find(&mut self.files, PAGE, |o| self::of(o, &self.to, after))?;
            let Some(last) = page.last() else { break };
            after = id_of(last);
            for d in page {
                let key = opt_str(&d, "k").unwrap_or("").to_string();
                if waits.contains(&key) {
                    continue;
                }
                let hurt = s.hurt.get(&key);
                if let Some((_, due)) = hurt.filter(|h| h.1 > now) {
                    next = Some(next.map_or(*due, |n| n.min(*due)));
                    waits.insert(key);
                    continue;
                }
                if hurt.is_some() || id_of(&d) <= s.alone {
                    if some.is_empty() {
                        some.push(d);
                    }
                    return Ok(Ok(some));
                }
                some.push(d);
                if some.len() == TOGETHER {
                    return Ok(Ok(some));
                }
            }
            if !some.is_empty() {
                break;
            }
        }
        // (a file whose messages are gone waits for nothing)
        s.hurt.retain(|k, _| waits.contains(k));
        Ok(if some.is_empty() { Err(next.unwrap_or(now)) } else { Ok(some) })
    }
    fn drop_old(&mut self, a: &Address) -> Res<()> {
        let old = doc(|o| {
            o.str("t", &self.to);
            o.doc("at", &doc(|o| o.date("$lt", too_old())));
        });
        let n = delete(&mut self.files, &old)?;
        lane(&self.to, |l| l.fewer(n));
        if n > 0 {
            say('W', "STORAGE", &format!("{} was not told of {n} changes of files: it could not be done for a day, and they are dropped", host(&a.url)));
        }
        Ok(())
    }
}
/// The filter for the messages of an address that are true and come after this one.
fn of(o: &mut Vec<u8>, to: &str, after: i64) {
    o.str("t", to);
    o.doc("_id", &doc(|o| o.i64("$gt", after)));
    o.bool("ok", true);
}
fn id_of(d: &[u8]) -> i64 {
    opt_int(d, "_id", 0)
}
/// What the log may have of an address: what follows the name can be a secret.
fn host(url: &str) -> String {
    let end = url.find("://").map_or(0, |i| i + 3);
    url[end..].find(['/', '?']).map_or(url, |i| &url[..end + i]).into()
}
/// Sends a message that tells of nothing, at once, and says whether it was taken.
pub(super) fn test(srv: &Arc<Server>, bucket: &str, a: &Address, o: &mut Vec<u8>) -> Res<()> {
    let Some(secret) = a.secret(srv) else { return bad("What its messages are signed with is lost. Renew its secret.") };
    let mut b = br#"{"Service":"Amazon S3","Event":"s3:TestEvent","Time":""#.to_vec();
    b.extend_from_slice(iso(now_ms(), "Z").unwrap_or_default().as_bytes());
    b.extend_from_slice(b"\",\"Bucket\":");
    quote(bucket.as_bytes(), &mut b);
    b.push(b'}');
    let why = match post::post(&a.url, &secret, "test", &b, settings::allowed(), &mut None) {
        Fate::Taken => None,
        Fate::Refused => Some(REFUSED),
        Fate::Down(why) => Some(why),
    };
    o.bool("told", why.is_none());
    if let Some(w) = why {
        o.str("why", w);
    }
    Ok(())
}

// ---- what a message says ----

/// As S3 writes keys there: as in a form, with + for a space.
fn escaped(key: &str) -> String {
    let mut o = String::with_capacity(key.len());
    for b in key.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'*' | b'/' => o.push(b as char),
            b' ' => o.push('+'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}
/// The body of a request, in the form of S3's event messages.
fn body(all: &[Vec<u8>]) -> Vec<u8> {
    let mut o = b"{\"Records\":[".to_vec();
    for (i, d) in all.iter().enumerate() {
        if i > 0 {
            o.push(b',');
        }
        record(d, &mut o);
    }
    o.extend_from_slice(b"]}");
    o
}
fn record(d: &[u8], o: &mut Vec<u8>) {
    let text = |k| opt_str(d, k).unwrap_or("");
    let mut put = |before: &str, s: &str| {
        o.extend_from_slice(before.as_bytes());
        quote(s.as_bytes(), o);
    };
    put("{\"eventVersion\":\"2.1\",\"eventSource\":\"aws:s3\",\"awsRegion\":\"us-east-1\",\"eventTime\":", &iso(get(d, b"at").map_or(0, |t| t.millis()), "Z").unwrap_or_default());
    put(",\"eventName\":", text("what"));
    put(",\"userIdentity\":{\"principalId\":\"kalkidb\"},\"requestParameters\":{},\"responseElements\":{},\"s3\":{\"s3SchemaVersion\":\"1.0\",\"configurationId\":", text("t"));
    put(",\"bucket\":{\"name\":", text("b"));
    put(",\"ownerIdentity\":{\"principalId\":\"kalkidb\"},\"arn\":", &format!("arn:aws:s3:::{}", text("b")));
    put("},\"object\":{\"key\":", &escaped(text("k")));
    if let Some(e) = opt_str(d, "e") {
        put(&format!(",\"size\":{},\"eTag\":", opt_int(d, "n", 0)), e);
    }
    if let Some(v) = opt_str(d, "v") {
        put(",\"versionId\":", v);
    }
    // of two messages of a file, the later one has the greater one as text
    put(",\"sequencer\":", &format!("{:016X}", id_of(d)));
    o.extend_from_slice(b"}}}");
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_message_has_the_form_of_s3() {
        let d = doc(|o| {
            o.i64("_id", 255);
            o.str("t", "7");
            o.str("b", "photos");
            o.str("k", "a b/\u{fc}+\".jpg");
            o.str("what", "ObjectCreated:Put");
            o.date("at", 0);
            o.i64("n", 5);
            o.str("e", "abc");
        });
        let text = String::from_utf8(body(&[d.clone(), d])).unwrap();
        let one = r#"{"eventVersion":"2.1","eventSource":"aws:s3","awsRegion":"us-east-1","eventTime":"1970-01-01T00:00:00.000Z","eventName":"ObjectCreated:Put","userIdentity":{"principalId":"kalkidb"},"requestParameters":{},"responseElements":{},"s3":{"s3SchemaVersion":"1.0","configurationId":"7","bucket":{"name":"photos","ownerIdentity":{"principalId":"kalkidb"},"arn":"arn:aws:s3:::photos"},"object":{"key":"a+b/%C3%BC%2B%22.jpg","size":5,"eTag":"abc","sequencer":"00000000000000FF"}}}"#;
        assert_eq!(text, format!("{{\"Records\":[{one},{one}]}}"));
    }
    #[test]
    fn pauses_grow() {
        assert_eq!([1, 2, 5, 11, 90].map(|n| pause(n).as_secs()), [1, 2, 16, 900, 900]);
        assert_eq!((&host("https://a:1/b/c")[..], &host("http://a")[..]), ("https://a:1", "http://a"));
    }
}

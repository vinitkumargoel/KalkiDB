//! The messages of the protocol: taking one apart, running what it holds, and framing and compressing the reply.
use crate::base::{compress, fail, work};
use crate::base::err::*;
use crate::base::hash::crc32c;
use crate::commands::cmd::connection::Session;
use crate::commands::cmd::dispatch::{self, Outcome, Ran, Sent};
use crate::commands::cmd::instance::Server;
use crate::commands::cmd::reply::write_error;
use crate::commands::status::{self, Stats};
use crate::commands::table::{self, NO_DISK, READS, RETRYABLE};
use crate::types::show;
use crate::types::bson::*;
use std::time::Instant;
/// Longest message taken from a client that has yet to sign in.
pub const MAX_STRANGER: usize = 64 << 10;
/// Handles one complete message, adding any reply to o.
/// `until`: the command has waited, and may do so until then.
pub fn handle(srv: &Server, sess: &mut Session, stats: &Stats, m: &[u8], pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    if rd32(&m[12..]) == compress::OP { packed(srv, sess, stats, m, pooled, until, o) } else { plain(srv, sess, stats, m, pooled, until, o) }
}
/// Compressed messages that hold more than this are left to the pool, and so is compressing such replies.
pub const LARGE: usize = 256 << 10;
/// The same for documents to insert, which take less work for their size.
const LARGE_INSERT: usize = 4 << 20;
/// Is it so large that reading it alone takes long?
pub fn large(m: &[u8]) -> bool {
    m.len() > LARGE && (m.len() > LARGE_INSERT || !m.get(20..32).is_some_and(|h| h[0] == 0 && &h[6..] == b"insert"))
}
/// The name of the command in a message, if it is where drivers put it.
pub fn name_of(m: &[u8]) -> &[u8] {
    let name = m.get(26..).unwrap_or_default();
    &name[..name.iter().take(16).position(|&b| b == 0).unwrap_or(0)]
}
/// Common commands that write nothing, or only as an exception.
pub fn only_reads(name: &[u8]) -> bool {
    std::str::from_utf8(name).ok().and_then(table::named).is_some_and(|c| c.has(NO_DISK))
}
/// Batches of documents that are only copied are left to the pool from here on. Less than this takes no longer than the way there
/// and back.
pub(super) const LONG: usize = 1 << 20;
/// The same for a compressed message, which gets a compressed reply.
fn packed(srv: &Server, sess: &mut Session, stats: &Stats, m: &[u8], pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    let Some((h, data)) = m.split_at_checked(16 + compress::HEAD) else { return Outcome::Close };
    let (op, size, kind) = (rd32(&h[16..]), rd32(&h[20..]) as usize, h[24]);
    let most = if srv.auth && sess.users.is_empty() { MAX_STRANGER } else { MAX_MSG };
    if op == compress::OP || size > most - 16 || !compress::takes(kind) {
        return Outcome::Close;
    }
    if size > LARGE && !pooled {
        return Outcome::Offload;
    }
    let mut whole = Vec::with_capacity(16 + size);
    whole.extend_from_slice(&(16 + size as u32).to_le_bytes());
    whole.extend_from_slice(&h[4..12]);
    whole.extend_from_slice(&op.to_le_bytes());
    if !compress::expand(kind, data, size, &mut whole) {
        return Outcome::Close;
    }
    let start = o.len();
    let r = plain(srv, sess, stats, &whole, pooled, until, o);
    if matches!(r, Outcome::Done(_) | Outcome::Owes(..)) {
        compress::count(kind, false, data.len(), size);
    }
    // a reply that is not finished goes as it is; it is short
    match r {
        Outcome::Done(lsn) if !pooled && o.len() - start > LARGE => return Outcome::Packs(lsn, kind),
        Outcome::Done(_) if o.len() > start => pack(kind, start, o),
        _ => {}
    }
    r
}
/// Compresses the reply that begins at `start`.
pub fn pack(kind: u8, start: usize, o: &mut Vec<u8>) {
    let reply = o.split_off(start + 16);
    o.extend_from_slice(&o[start + 12..start + 16].to_vec());
    o.extend_from_slice(&(reply.len() as u32).to_le_bytes());
    o.push(kind);
    let at = o.len();
    compress::compress(kind, &reply, o);
    compress::count(kind, true, reply.len(), o.len() - at);
    let n = (o.len() - start) as u32;
    o[start..start + 4].copy_from_slice(&n.to_le_bytes());
    o[start + 12..start + 16].copy_from_slice(&compress::OP.to_le_bytes());
}
fn plain(srv: &Server, sess: &mut Session, stats: &Stats, m: &[u8], pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    if !pooled && large(m) {
        return Outcome::Offload;
    }
    let op = rd32(&m[12..]);
    let start = o.len();
    let parsed = parse_message(op, m);
    let parsed = match parsed {
        Err(None) => return Outcome::Close,
        Err(Some(e)) => Err(e),
        Ok(p) => Ok(p),
    };
    // the sender wants no reply
    let quiet = op == 2013 && rd32(&m[16..]) & MORE_TO_COME != 0;
    sess.exhaust = op == 2013 && !quiet && rd32(&m[16..]) & EXHAUST != 0;
    o.extend_from_slice(&[0; 4]);
    o.extend_from_slice(&(srv.ops.next() as u32).to_le_bytes());
    o.extend_from_slice(&m[4..8]);
    if op == 2013 {
        o.extend_from_slice(&2013u32.to_le_bytes());
        o.extend_from_slice(&[0; 5]);
    } else {
        o.extend_from_slice(&1u32.to_le_bytes());
        o.extend_from_slice(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0]);
    }
    let at = o.begin();
    if let Ok((body, _)) = &parsed {
        crate::commands::diary::before(body);
    }
    let bug = |sess: &Session| crate::commands::diary::broke(sess, parsed.as_ref().ok().map(|p| &p.0[..]));
    let name = parsed.as_ref().ok().map(|p| first_name(p.0));
    let r = guarded(srv, sess, name, &bug, o, |sess, o| match &parsed {
        Ok((body, seqs)) => {
            #[cfg(debug_assertions)]
            crate::commands::diary::crash::on_purpose(body);
            dispatch::run(srv, sess, stats, &Sent { body, seqs, pooled, strict: op == 2013, until }, o)
        }
        Err(f) if f.code == RETIRED => {
            // as those messages were answered
            o[start + 16] = 2;
            o.str("$err", &f.msg);
            o.i32("code", RETIRED);
            o.f64("ok", 0.0);
            Ran::Done(0)
        }
        Err(f) => {
            write_error(f, o);
            Ran::Done(0)
        }
    });
    crate::commands::diary::after(sess, parsed.as_ref().ok().map(|p| (&p.0[..], &p.1[..])), matches!(r, Ran::Moves | Ran::Waits(..)));
    let mut owes = None;
    let lsn = match r {
        Ran::Done(lsn) => lsn,
        Ran::Owes(lsn, w) => {
            owes = Some(w);
            lsn
        }
        Ran::Moves => {
            o.truncate(start);
            return Outcome::Offload;
        }
        Ran::Waits(t, news) => {
            o.truncate(start);
            return Outcome::Later(t, news);
        }
        Ran::Closes => {
            o.truncate(start);
            return Outcome::Close;
        }
    };
    o.end(at);
    if let (true, Ok((body, _))) = (sess.exhaust, &parsed) {
        sess.next = once_more(body, &o[start..]);
        o[start + 16] |= (MORE_TO_COME * sess.next.is_some() as u32) as u8;
    }
    stats.add(status::REQUESTS, 1);
    stats.add(status::BYTES_IN, m.len() as u64);
    if quiet {
        o.truncate(start);
        owes = None;
    } else {
        let n = (o.len() - start) as u32;
        o[start..start + 4].copy_from_slice(&n.to_le_bytes());
        stats.add(status::BYTES_OUT, n as u64);
    }
    match owes {
        Some(mut w) => {
            (w.at, w.doc) = (start, at);
            Outcome::Owes(lsn, w)
        }
        None => Outcome::Done(lsn),
    }
}
/// A bug in one command must not take the others down: it fails alone, unless it was changing data, when the collection's
/// lock refuses to go on (see Coll::write).
fn guarded(srv: &Server, sess: &mut Session, name: Option<&str>, bug: &dyn Fn(&Session), o: &mut Vec<u8>, f: impl FnOnce(&mut Session, &mut Vec<u8>) -> Ran) -> Ran {
    let mark = o.len();
    let _own = work::Careful::is(work::careful()); // (a command may set that for itself)
    work::hurt(); // (what background work on this thread has met)
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(sess, o))).unwrap_or_else(|_| {
        bug(sess);
        if !fail::failed() && !srv.db.log.sound() {
            fail::mark(format_args!("a command failed while it changed shared data; stopping, a restart recovers"));
        }
        work::end();
        o.truncate(mark);
        if fail::failed() {
            write_error(&fail::error(), o);
            return Ran::Done(0);
        }
        write_error(&Err { code: INTERNAL_ERROR, msg: "internal error; the server's log says more".into(), extra: vec![] }, o);
        Ran::Done(0)
    });
    let Some(off) = work::hurt() else { return r };
    srv.db.found_hurt(off);
    let reads = name.and_then(table::named).is_some_and(|c| c.name == "getMore" || c.has(READS) && !c.has(RETRYABLE));
    if !reads || matches!(r, Ran::Moves | Ran::Waits(..) | Ran::Closes) {
        return r; // (a change has been made, or the command runs once more)
    }
    o.truncate(mark);
    write_error(&Err { code: DAMAGED, msg: srv.db.told(off), extra: vec![] }, o);
    Ran::Done(0)
}
/// The name of the command in a message that parse_message() has taken.
fn first_name(body: &[u8]) -> &str {
    iter(body).next().and_then(|e| std::str::from_utf8(e.key).ok()).unwrap_or("")
}
/// The name of a command that comes from the application itself, and a list that belongs into it, once both are checked.
#[cfg(feature = "embed")]
pub fn sent<'a>(body: &'a [u8], list: Option<(&str, &[u8])>) -> Res<&'a str> {
    let bad = |e: Option<Err>| e.unwrap_or_else(|| Err { code: INVALID_BSON, msg: "the command is not valid BSON".into(), extra: vec![] });
    if taken(body).map_err(bad)?.len() != body.len() {
        return Err(bad(None));
    }
    if let Some((name, mut docs)) = list {
        while !docs.is_empty() {
            docs = &docs[taken(docs).map_err(bad)?.len()..];
        }
        if get(body, name.as_bytes()).is_some() {
            return err(PARSE, format!("'{name}' is given twice, in the command and beside it"));
        }
    }
    Ok(iter(body).next().and_then(|e| std::str::from_utf8(e.key).ok()).unwrap_or(""))
}
/// Handles a command that sent() has checked, adding the reply to o: a document, without a message around it.
#[cfg(feature = "embed")]
#[allow(clippy::too_many_arguments)]
pub fn direct(srv: &Server, sess: &mut Session, stats: &Stats, body: &[u8], list: Option<(&str, &[u8])>, pooled: bool, until: Option<Instant>, o: &mut Vec<u8>) -> Outcome {
    let at = o.begin();
    let r = guarded(srv, sess, Some(first_name(body)), &|_| {}, o, |sess, o| dispatch::run(srv, sess, stats, &Sent { body, seqs: list.as_slice(), pooled, strict: true, until }, o));
    let r = match r {
        Ran::Done(lsn) => Outcome::Done(lsn),
        Ran::Owes(lsn, w) => Outcome::Owes(lsn, w),
        Ran::Moves => Outcome::Offload,
        Ran::Waits(t, news) => Outcome::Later(t, news),
        Ran::Closes => Outcome::Close,
    };
    if matches!(r, Outcome::Offload | Outcome::Later(..) | Outcome::Close) {
        o.truncate(at);
    } else {
        o.end(at);
        stats.add(status::REQUESTS, 1);
    }
    r
}
type Parsed<'a> = (&'a [u8], Vec<(&'a str, &'a [u8])>);
const CHECKSUM: u32 = 1;
pub const MORE_TO_COME: u32 = 2;
pub const EXHAUST: u32 = 1 << 16;
/// Flags in the lower half change what a message means, so one we don't know can't be passed over.
const REQUIRED: u32 = 0xFFFF;

/// The message that a client would send after this reply, when it is one that goes on without asking: the next getMore of a cursor
/// that has more, or, after a hello that waits for news, one that knows this reply's topology version. Another member that waits for
/// records goes on waiting when all it got is a newer commit point: a write that comes next then finds it here.
fn once_more(body: &[u8], reply: &[u8]) -> Option<Vec<u8>> {
    let more = iter(body).next().is_some_and(|e| e.key == b"getMore") && get_path(&reply[21..], b"cursor.id").is_some_and(|e| e.as_i64() != Some(0));
    // (an error can have one too, and whatever failed would only do so again, for ever)
    let asks = iter(body).next().is_some_and(|e| matches!(e.key, b"hello" | b"isMaster" | b"ismaster"));
    let seen = get(&reply[21..], b"topologyVersion").filter(|_| asks && opt_int(body, "maxAwaitTimeMS", 0) > 0 && get(&reply[21..], b"ok").is_some_and(|k| k.truthy()));
    let safe = crate::replication::serve::only_news(body, &reply[21..]).map(|s| V::i64(s as i64));
    let safe = safe.as_ref().map(|v| El { key: b"known", ..v.el() });
    let seen = if more { None } else { Some(seen.or(safe)?) };
    let mut m = [&[0; 4], &reply[4..8], &[0; 4], &2013u32.to_le_bytes(), &EXHAUST.to_le_bytes()].concat();
    m.push(0);
    let d = m.begin();
    iter(body).filter(|e| seen.is_none_or(|s| s.key != e.key)).for_each(|e| m.el(&e));
    // (also where the last message did not have it: it would get the same answer for ever)
    seen.iter().for_each(|s| m.el(s));
    m.end(d);
    let n = m.len() as u32;
    m[..4].copy_from_slice(&n.to_le_bytes());
    Some(m)
}
/// Checks a document in a message.
pub(super) fn taken(p: &[u8]) -> Result<&[u8], Option<Err>> {
    validate_sent(p).map_err(|f| {
        let (code, what, path) = match f {
            Fault::Broken => return None,
            Fault::Deep(p) => (15, "BSONObj exceeds maximum nested object depth", p),
            Fault::Column(p) => (378, "Invalid BSON column", p),
        };
        let whose = match get(p, b"_id") {
            Some(id) => format!("object with _id: {}", show::json(&id).replace('"', "\\\"")),
            None => "object with unknown _id".into(),
        };
        Some(Err { code, msg: format!("{what} in element with field name '{path}' in {whose}"), extra: vec![] })
    })
}
const UPGRADE: &str = "The client driver may require an upgrade. For more details see https://dochub.mongodb.org/core/legacy-opcode-removal";
/// The commands that may still come in the old query message: what a client says before it knows how old the server is.
const OPENING: [&str; 9] = ["hello", "isMaster", "ismaster", "saslStart", "saslContinue", "authenticate", "buildInfo", "buildinfo", "_isSelf"];
const RETIRED: i32 = 5739101;
fn retired(op: &str) -> Option<Err> {
    Some(Err { code: RETIRED, msg: format!("{op} is no longer supported. {UPGRADE}"), extra: vec![] })
}
/// Takes a message apart. None: it breaks the protocol, and nothing after it on the connection can be trusted.
/// A message with more lists of documents than this is no command's.
const MOST_LISTS: usize = 8;
fn parse_message(op: u32, m: &[u8]) -> Result<Parsed<'_>, Option<Err>> {
    #[allow(non_upper_case_globals)]
    const Broken: Option<Err> = None;
    // only a server answers something, and it doesn't do so to another
    if rd32(&m[8..]) != 0 {
        return Err(Broken);
    }
    match op {
        2013 => {
            let flags = m.get(16..20).map(rd32).ok_or(Broken)?;
            if flags & REQUIRED & !(CHECKSUM | MORE_TO_COME) != 0 {
                return Err(Broken);
            }
            let mut end = m.len();
            if flags & CHECKSUM != 0 {
                end = end.checked_sub(4).filter(|&e| e >= 20 && crc32c(&m[..e]) == rd32(&m[e..])).ok_or(Broken)?;
            }
            let mut p = &m[20..end];
            let (mut body, mut seqs) = (None, vec![]);
            while let Some((&k, rest)) = p.split_first() {
                if k == 0 {
                    let d = taken(rest)?;
                    if body.replace(d).is_some() {
                        return Err(Broken);
                    }
                    p = &rest[d.len()..];
                } else if k == 1 {
                    let n = rest.get(..4).map(rd32).ok_or(Broken)? as usize;
                    let s = rest.get(4..n).ok_or(Broken)?;
                    let z = nul(s).ok_or(Broken)?;
                    let name = std::str::from_utf8(&s[..z]).map_err(|_| Broken)?;
                    let docs = &s[z + 1..];
                    let mut d = docs;
                    while !d.is_empty() {
                        d = &d[taken(d)?.len()..];
                    }
                    // (no command has more than two)
                    if seqs.len() == MOST_LISTS || seqs.iter().any(|s: &(&str, _)| s.0 == name) {
                        return Err(Broken);
                    }
                    seqs.push((name, docs));
                    p = &rest[n..];
                } else {
                    return Err(Broken);
                }
            }
            let body = body.ok_or(Broken)?;
            if seqs.iter().any(|s| get(body, s.0.as_bytes()).is_some()) {
                return Err(Broken); // given twice, and which one counts?
            }
            Ok((body, seqs))
        }
        2004 => {
            // the old query message, which clients still open with
            let p = m.get(20..).ok_or(Broken)?;
            let z = nul(p).ok_or(Broken)?;
            let body = taken(p.get(z + 9..).ok_or(Broken)?)?;
            if !p[..z].ends_with(b".$cmd") {
                return Err(retired("OP_QUERY"));
            }
            let name = iter(body).next().map_or("$db".into(), |e| String::from_utf8_lossy(e.key));
            if !OPENING.contains(&&*name) {
                return Err(Some(Err { code: 352, msg: format!("Unsupported OP_QUERY command: {name}. {UPGRADE}"), extra: vec![] }));
            }
            Ok((body, vec![]))
        }
        2005 => Err(retired("OP_GET_MORE")),
        _ => Err(Broken),
    }
}

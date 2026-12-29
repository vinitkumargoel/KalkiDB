//! Builds the events of a change stream: their head, what an update changed, and the splitting of one too large.
use crate::types::bson::doc;
use crate::types::bson::*;
use crate::base::err::*;
use crate::storage::oplog::{self, *};
use super::Place;
use super::entry::put_session;
use super::token::Token;

/// Cuts an event that is too large for one document between its fields, leaving out the first parts.
pub fn split(event: &[u8], skip: u32) -> Res<Vec<Vec<u8>>> {
    let Some(token) = Token::of(event) else { return err(CHANGE_STREAM_FATAL_ERROR, "the event has no resume token") };
    let mut parts: Vec<Vec<El>> = vec![vec![]];
    let mut size = 0;
    let mut all: Vec<El> = iter(event).filter(|e| e.key != b"_id").collect();
    all.sort_by_key(|e| (e.key.len() + e.v.len(), e.key)); // small fields first, as MongoDB does
    for e in all {
        let n = e.key.len() + e.v.len() + 2;
        if size + n > crate::types::bson::MAX_DOC - 512 && !parts.last().unwrap().is_empty() {
            parts.push(vec![]);
            size = 0;
        }
        size += n;
        parts.last_mut().unwrap().push(e);
    }
    let of = parts.len();
    let make = |(i, p): (usize, &Vec<El>)| {
        doc(|o| {
            Token { fragment: i as u32 + 1, ..token }.put("_id", o);
            let d = o.begin_el(DOC, b"splitEvent");
            o.i32("fragment", i as i32 + 1);
            o.i32("of", of as i32);
            o.end(d);
            p.iter().for_each(|e| o.el(e));
        })
    };
    Ok(parts.iter().enumerate().skip(skip as usize).map(make).collect())
}
pub(super) fn no_image<T>(field: &str, what: &str, ns: &str, id: &El) -> Res<T> {
    err(NO_MATCHING_DOCUMENT, format!("Change stream was configured to require a {what} for all update, delete and replace events ({field}), but the {what} was not found for event on {ns} with _id {}", crate::types::show::json(id)))
}
pub(super) fn o_session(o: &mut Vec<u8>, s: &SessionPart) {
    let mut x = vec![];
    let d = x.begin();
    put_session(&mut x, s);
    x.end(d);
    let e: Vec<El> = iter(&x).collect();
    e.iter().rev().for_each(|e| o.el(e));
}
pub(super) fn head(o: &mut Vec<u8>, t: &Token, name: &str, ts: u64, wall: i64, uuid: Option<&[u8; 16]>) {
    t.put("_id", o);
    o.str("operationType", name);
    o.raw(TS, b"clusterTime", &ts.to_le_bytes());
    if let Some(u) = uuid {
        oplog::uuid(o, "collectionUUID", u);
    }
    o.date("wallTime", wall);
}
pub(super) fn put_ns(o: &mut Vec<u8>, key: &str, p: &Place) {
    let d = o.begin_el(DOC, key.as_bytes());
    o.str("db", p.db);
    if let Some(c) = p.coll {
        o.str("coll", c);
    }
    o.end(d);
}
/// What only streams with showExpandedEvents are told about a command.
pub(super) fn expand(name: &str, cmd: &[u8], o2: &[u8], to: Option<&Place>, o: &mut Vec<u8>) {
    let rest = |o: &mut Vec<u8>| iter(cmd).skip(1).for_each(|e| o.el(&e));
    match name {
        "create" => {
            let d = o.begin_el(DOC, b"operationDescription");
            rest(o);
            o.end(d);
            o.str(
                "nsType",
                if get(cmd, b"viewOn").is_some() {
                    "view"
                } else if get(cmd, b"timeseries").is_some() {
                    "timeseries"
                } else {
                    "collection"
                },
            );
        }
        "createIndexes" | "dropIndexes" => {
            let d = o.begin_el(DOC, b"operationDescription");
            let a = o.begin_el(ARRAY, b"indexes");
            let x = o.begin_el(DOC, b"0");
            if name == "dropIndexes" {
                iter(o2).for_each(|e| o.el(&e))
            } else {
                rest(o)
            }
            o.end(x);
            o.end(a);
            o.end(d);
        }
        "modify" => {
            let d = o.begin_el(DOC, b"operationDescription");
            rest(o);
            o.end(d);
            if get(cmd, b"viewOn").is_some() {
                return;
            }
            let d = o.begin_el(DOC, b"stateBeforeChange");
            for e in iter(o2) {
                let k = e.key.strip_suffix(b"_old").unwrap_or(e.key);
                o.raw(e.t, k, e.v);
            }
            o.end(d);
        }
        "rename" => {
            let d = o.begin_el(DOC, b"operationDescription");
            to.iter().for_each(|t| put_ns(o, "to", t));
            iter(cmd).filter(|e| e.key == b"dropTarget" && e.t == BIN).for_each(|e| o.el(&e));
            o.end(d);
        }
        _ => {}
    }
}

/// One step of a path: a field, or an element of an array.
#[derive(Clone)]
enum Step1 {
    Field(Vec<u8>),
    At(i32),
}
#[derive(Default)]
struct Changes {
    set: Vec<(Vec<Step1>, u8, Vec<u8>)>,
    gone: Vec<Vec<Step1>>,
    cut: Vec<(Vec<Step1>, i32)>,
}
impl Changes {
    fn take(&mut self, diff: &[u8], at: &mut Vec<Step1>) {
        if get(diff, b"a").is_some_and(|e| e.t == BOOL && e.truthy()) {
            for e in iter(diff) {
                match (e.key.first(), e.key) {
                    (_, b"a") => {}
                    (_, b"l") => self.cut.push((at.clone(), e.as_i64().unwrap_or(0) as i32)),
                    (Some(k), key) => {
                        let i = std::str::from_utf8(&key[1..]).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
                        at.push(Step1::At(i));
                        if *k == b's' {
                            self.take(e.v, at)
                        } else {
                            self.set.push((at.clone(), e.t, e.v.to_vec()))
                        }
                        at.pop();
                    }
                    _ => {}
                }
            }
            return;
        }
        for e in iter(diff) {
            match e.key.first() {
                Some(b'd') if e.key.len() == 1 => {
                    for x in iter(e.v) {
                        self.gone.push([&at[..], &[Step1::Field(x.key.to_vec())]].concat());
                    }
                }
                Some(b'u' | b'i') if e.key.len() == 1 => {
                    for x in iter(e.v) {
                        self.set.push(([&at[..], &[Step1::Field(x.key.to_vec())]].concat(), x.t, x.v.to_vec()));
                    }
                }
                Some(b's') => {
                    at.push(Step1::Field(e.key[1..].to_vec()));
                    self.take(e.v, at);
                    at.pop();
                }
                _ => {}
            }
        }
    }
}
fn joined(p: &[Step1]) -> Vec<u8> {
    let each: Vec<Vec<u8>> = p
        .iter()
        .map(|s| {
            if let Step1::Field(f) = s {
                f.clone()
            } else if let Step1::At(i) = s {
                i.to_string().into_bytes()
            } else {
                vec![]
            }
        })
        .collect();
    each.join(&b'.')
}
/// The updateDescription of an event.
pub(super) fn describe(diff: &[u8], expanded: bool, o: &mut Vec<u8>) {
    let mut c = Changes::default();
    c.take(diff, &mut vec![]);
    let d = o.begin_el(DOC, b"updateDescription");
    let x = o.begin_el(DOC, b"updatedFields");
    c.set.iter().for_each(|(p, t, v)| o.raw(*t, &joined(p), v));
    o.end(x);
    let x = o.begin_el(ARRAY, b"removedFields");
    c.gone.iter().enumerate().for_each(|(i, p)| {
        let p = joined(p);
        o.raw(STR, &idx(i), &[&(p.len() as u32 + 1).to_le_bytes()[..], &p, &[0]].concat());
    });
    o.end(x);
    let x = o.begin_el(ARRAY, b"truncatedArrays");
    for (i, (p, n)) in c.cut.iter().enumerate() {
        let y = o.begin_el(DOC, &idx(i));
        o.str("field", &String::from_utf8_lossy(&joined(p)));
        o.i32("newSize", *n);
        o.end(y);
    }
    o.end(x);
    if expanded {
        // paths that could be read in another way: a name that looks like a number or has a dot in it
        let x = o.begin_el(DOC, b"disambiguatedPaths");
        for p in c.set.iter().map(|s| &s.0).chain(&c.gone).chain(c.cut.iter().map(|c| &c.0)) {
            let odd = |(i, s): (usize, &Step1)| matches!(s, Step1::Field(f) if f.contains(&b'.') || i > 0 && !f.is_empty() && f.iter().all(u8::is_ascii_digit) && (f.len() == 1 || f[0] != b'0'));
            if !p.iter().enumerate().any(odd) {
                continue;
            }
            let a = o.begin_el(ARRAY, &joined(p));
            for (i, s) in p.iter().enumerate() {
                match s {
                    Step1::Field(f) => o.str(std::str::from_utf8(&idx(i)).unwrap(), &String::from_utf8_lossy(f)),
                    Step1::At(n) => o.i32(std::str::from_utf8(&idx(i)).unwrap(), *n),
                }
            }
            o.end(a);
        }
        o.end(x);
    }
    o.end(d);
}

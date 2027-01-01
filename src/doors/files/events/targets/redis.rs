//! Redis, and what speaks its language, as Valkey: a list, a stream or a hash.
use super::pipe::{ODD, Pipe, UNSAFE, down, said};
use super::settings::Target;
use super::{Is, Note, Sent, Talk, Trouble};
use crate::network::proxies::Proxies;
use std::collections::BTreeMap;

pub(super) struct Redis {
    p: Pipe,
    key: String,
    /// "list", "stream" or "hash".
    format: String,
}
fn command(o: &mut Vec<u8>, all: &[&[u8]]) {
    o.extend_from_slice(format!("*{}\r\n", all.len()).as_bytes());
    for a in all {
        o.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
        o.extend_from_slice(a);
        o.extend_from_slice(b"\r\n");
    }
}
impl Redis {
    pub(super) fn open(t: &Target, allowed: &Proxies) -> Result<Redis, Trouble> {
        let p = Pipe::open(&t.host(), t.tls, allowed, |_| Ok(()))?;
        let mut r = Redis { p, key: t.get("key").into(), format: t.get("format").into() };
        if !t.password.is_empty() {
            if !r.p.safe {
                return Err(down(UNSAFE));
            }
            let (user, password) = (t.get("user").as_bytes(), t.password.as_bytes());
            r.ask(&if user.is_empty() { vec![b"AUTH", password] } else { vec![b"AUTH", user, password] })?;
        }
        if t.get("database") != "0" {
            r.ask(&[b"SELECT", t.get("database").as_bytes()])?;
        }
        Ok(r)
    }
    fn ask(&mut self, all: &[&[u8]]) -> Result<Vec<u8>, Trouble> {
        let mut o = vec![];
        command(&mut o, all);
        self.p.say(&o)?;
        self.answer(0)
    }
    /// The text of an answer, or of what is in it. An error if it is one, or has one in it.
    fn answer(&mut self, depth: usize) -> Result<Vec<u8>, Trouble> {
        let l = self.p.line()?;
        let (kind, rest) = l.split_first().ok_or_else(|| down(ODD))?;
        let n = || std::str::from_utf8(rest).ok().and_then(|n| n.parse::<i64>().ok()).ok_or_else(|| down(ODD));
        match kind {
            b'+' | b':' => Ok(rest.to_vec()),
            b'-' => Err(down(format!("Redis says no: {}", said(rest)))),
            b'$' => match n()? {
                n if n < 0 => Ok(vec![]),
                n => {
                    let mut b = self.p.hear(n as usize + 2)?;
                    b.truncate(n as usize);
                    Ok(b)
                }
            },
            b'*' if depth < 4 => {
                // (all of it is read, also after an error)
                let mut all = Ok(vec![]);
                for _ in 0..n()? {
                    match self.answer(depth + 1) {
                        Ok(b) if all.is_ok() => all = Ok(b),
                        Ok(_) => {}
                        Err(e) => all = all.and(Err(e)),
                    }
                }
                all
            }
            _ => Err(down(ODD)),
        }
    }
    /// All of them or none.
    fn put(&mut self, all: &[&Note]) -> Result<(), Trouble> {
        let mut o = vec![];
        let mut n = 0;
        let mut add = |all: &[&[u8]]| {
            command(&mut o, all);
            n += 1;
        };
        let key = self.key.as_bytes();
        add(&[b"MULTI"]);
        match &self.format[..] {
            "stream" => all.iter().for_each(|m| add(&[b"XADD", key, b"*", b"event", &m.json])),
            "hash" => {
                // (of several changes of a file the last one counts)
                let last: BTreeMap<&str, &Note> = all.iter().filter(|m| m.is != Is::Same).map(|m| (&m.file[..], *m)).collect();
                for m in last.values() {
                    if m.is == Is::There { add(&[b"HSET", key, m.file.as_bytes(), &m.json]) } else { add(&[b"HDEL", key, m.file.as_bytes()]) }
                }
            }
            _ => {
                let mut c: Vec<&[u8]> = vec![b"RPUSH", key];
                c.extend(all.iter().map(|m| &m.json[..]));
                add(&c);
            }
        }
        add(&[b"EXEC"]);
        self.p.say(&o)?;
        // (the first error says why: that of EXEC only that there was one)
        let mut all = Ok(());
        for _ in 0..n {
            let r = self.answer(0).map(|_| ());
            all = all.and(r);
        }
        all
    }
}
impl Talk for Redis {
    fn send(&mut self, all: &[&Note]) -> Sent {
        self.p.begin();
        let r = self.put(all);
        Sent::all(all.len(), r)
    }
    fn test(&mut self, note: &Note) -> Result<(), Trouble> {
        if self.format != "hash" {
            return self.put(&[note]);
        }
        // (a hash has files only)
        let key = self.key.clone();
        match &self.ask(&[b"TYPE", key.as_bytes()])?[..] {
            b"hash" | b"none" => Ok(()),
            other => Err(down(format!("The key {key} holds a {}, not a hash.", String::from_utf8_lossy(other)))),
        }
    }
}

//! PostgreSQL, and what speaks its language: a table with a row for each event ("log"), or with one for each file that is there ("mirror").
use super::pipe::{ODD, Pipe, Reader, UNSAFE, down, said};
use super::scram::{Hash, Scram};
use super::settings::Target;
use super::{Is, Note, Sent, Talk, Trouble};
use crate::base::clock::iso;
use crate::base::hash::{hex, md5};
use crate::doors::files::events::post::AWAY;
use crate::network::proxies::Proxies;
use std::io::{Read, Write};

pub(super) struct Postgres {
    p: Pipe,
    /// As it stands in SQL.
    table: String,
    mirror: bool,
    /// The table was there, or has been made.
    ready: bool,
}
fn message(kind: u8, body: &[u8], o: &mut Vec<u8>) {
    o.push(kind);
    o.extend_from_slice(&(body.len() as u32 + 4).to_be_bytes());
    o.extend_from_slice(body);
}
fn texts(all: &[&str]) -> Vec<u8> {
    all.iter().flat_map(|s| s.bytes().chain([0])).collect()
}
/// A statement with its values, for the one after it to follow at once.
fn statement(sql: &str, values: &[&[u8]], o: &mut Vec<u8>) {
    message(b'P', &[&texts(&["", sql])[..], &[0, 0]].concat(), o);
    let mut b = texts(&["", ""]);
    b.extend_from_slice(&[0, 0]);
    b.extend_from_slice(&(values.len() as u16).to_be_bytes());
    for v in values {
        b.extend_from_slice(&(v.len() as u32).to_be_bytes());
        b.extend_from_slice(v);
    }
    b.extend_from_slice(&[0, 0]);
    message(b'B', &b, o);
    message(b'E', &[0, 0, 0, 0, 0], o);
}
/// An error of the server. Those about the values are about one message; all others are about the place.
fn error(b: &[u8]) -> Trouble {
    let field = |k: u8| b.split(|c| *c == 0).find(|f| f.first() == Some(&k)).map_or(&b""[..], |f| &f[1..]);
    let why = format!("PostgreSQL says no: {}", said(field(b'M')));
    if matches!(field(b'C').get(..2), Some(b"22" | b"23" | b"54")) { Trouble::Refused(why) } else { down(why) }
}
impl Postgres {
    pub(super) fn open(t: &Target, allowed: &Proxies) -> Result<Postgres, Trouble> {
        let p = Pipe::open(&t.host(), t.tls, allowed, |s| {
            if !t.tls {
                return Ok(());
            }
            let mut c = [0];
            s.write_all(&[0, 0, 0, 8, 4, 210, 22, 47]).and_then(|()| s.read_exact(&mut c)).map_err(|_| down(AWAY))?;
            match c[0] {
                b'S' => Ok(()),
                b'N' => Err(down("PostgreSQL has no encryption there. Switch it on in its settings (ssl), or switch TLS off here.")),
                _ => Err(down(ODD)),
            }
        })?;
        let table = t.get("table").split('.').map(|p| format!("\"{p}\"")).collect::<Vec<_>>().join(".");
        let mut c = Postgres { p, table, mirror: t.mirrors(), ready: false };
        c.sign_in(t.get("user"), &t.password, t.get("database"))?;
        Ok(c)
    }
    fn hear(&mut self) -> Result<(u8, Vec<u8>), Trouble> {
        let kind = self.p.hear(1)?[0];
        let n = self.p.number()?;
        Ok((kind, self.p.hear(n.checked_sub(4).ok_or_else(|| down(ODD))?)?))
    }
    fn sign_in(&mut self, user: &str, password: &str, database: &str) -> Result<(), Trouble> {
        let mut b = vec![0, 0, 0, 0, 0, 3, 0, 0];
        b.extend(texts(&["user", user, "database", database, "application_name", "kalkidb", "client_encoding", "UTF8", ""]));
        let n = b.len() as u32;
        b[..4].copy_from_slice(&n.to_be_bytes());
        self.p.say(&b)?;
        let mut scram = None::<Scram>;
        let mut proved = true;
        let safe = self.p.safe;
        loop {
            let (kind, b) = self.hear()?;
            let mut answer = |b: &[u8]| {
                let mut o = vec![];
                message(b'p', b, &mut o);
                self.p.say(&o)
            };
            let mut r = Reader(&b);
            match (kind, if kind == b'R' { r.i32() } else { 0 }) {
                // (a server that doesn't know the password can't say that this one was right)
                (b'R', 0) if !proved => return Err(down(ODD)),
                (b'R', 0) | (b'S' | b'K' | b'N', _) => {}
                (b'R', 3) if !safe => return Err(down(UNSAFE)),
                (b'R', 3) => answer(&texts(&[password]))?,
                (b'R', 5) => {
                    let inner = hex(&md5(format!("{password}{user}").as_bytes()));
                    answer(&texts(&[&format!("md5{}", hex(&md5(&[inner.as_bytes(), r.take(4)].concat())))]))?;
                }
                (b'R', 10) => {
                    if !r.0.split(|c| *c == 0).any(|m| m == b"SCRAM-SHA-256") {
                        return Err(down("PostgreSQL asks for a way to sign in that KalkiDB doesn't have."));
                    }
                    let s = Scram::new(Hash::Sha256, "", password);
                    let first = s.first();
                    answer(&[&texts(&["SCRAM-SHA-256"])[..], &(first.len() as u32).to_be_bytes(), first.as_bytes()].concat())?;
                    (scram, proved) = (Some(s), false);
                }
                (b'R', 11) => {
                    let last = scram.as_mut().and_then(|s| s.answer(std::str::from_utf8(r.0).ok()?)).ok_or_else(|| down(ODD))?;
                    answer(last.as_bytes())?;
                }
                (b'R', 12) => proved = scram.as_ref().is_some_and(|s| !s.proof.is_empty() && s.proof.as_bytes() == r.0),
                (b'R', _) => return Err(down("PostgreSQL asks for a way to sign in that KalkiDB doesn't have.")),
                (b'E', _) => return Err(error(&b)),
                (b'Z', _) => return Ok(()),
                _ => return Err(down(ODD)),
            }
        }
    }
    /// Has these done, all or none, and gives the first value of the last row.
    fn run(&mut self, mut o: Vec<u8>) -> Result<Option<Vec<u8>>, Trouble> {
        message(b'S', b"", &mut o);
        self.p.say(&o)?;
        let (mut row, mut wrong) = (None, None);
        loop {
            let (kind, b) = self.hear()?;
            match kind {
                b'E' => wrong = wrong.or(Some(error(&b))),
                b'D' => {
                    let mut r = Reader(&b);
                    let (_, n) = (r.i16(), r.i32());
                    row = (n >= 0).then(|| r.take(n as usize).to_vec());
                }
                b'Z' => return wrong.map_or(Ok(row), Err),
                _ => {}
            }
        }
    }
    fn prepare(&mut self) -> Result<(), Trouble> {
        if self.ready {
            return Ok(());
        }
        let mut o = vec![];
        statement("SELECT to_regclass($1::text)::text", &[self.table.as_bytes()], &mut o);
        if self.run(o)?.is_none() {
            let columns = if self.mirror { "key text PRIMARY KEY, value jsonb NOT NULL" } else { "key text NOT NULL, sequencer text NOT NULL, event_time timestamptz NOT NULL, event_data jsonb NOT NULL, PRIMARY KEY (key, sequencer)" };
            let mut o = vec![];
            statement(&format!("CREATE TABLE IF NOT EXISTS {} ({columns})", self.table), &[], &mut o);
            self.run(o)?;
        }
        self.ready = true;
        Ok(())
    }
    fn put(&self, m: &Note, o: &mut Vec<u8>) {
        let (t, file) = (&self.table, m.file.as_bytes());
        match m.is {
            // (one that comes twice is there already)
            _ if !self.mirror => statement(
                &format!("INSERT INTO {t} (key, sequencer, event_time, event_data) VALUES ($1::text, $2::text, $3::timestamptz, $4::jsonb) ON CONFLICT DO NOTHING"),
                &[file, m.order.as_bytes(), iso(m.at).as_bytes(), &m.json],
                o,
            ),
            Is::There => statement(&format!("INSERT INTO {t} (key, value) VALUES ($1::text, $2::jsonb) ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value"), &[file, &m.json], o),
            Is::Gone => statement(&format!("DELETE FROM {t} WHERE key = $1::text"), &[file], o),
            Is::Same => {}
        }
    }
}
impl Talk for Postgres {
    fn send(&mut self, all: &[&Note]) -> Sent {
        self.p.begin();
        let mut o = vec![];
        all.iter().for_each(|m| self.put(m, &mut o));
        let r = self.prepare().and_then(|()| self.run(o)).map(|_| ());
        Sent::all(all.len(), r)
    }
    fn test(&mut self, note: &Note) -> Result<(), Trouble> {
        self.prepare()?;
        let mut o = vec![];
        statement("BEGIN", &[], &mut o);
        self.put(note, &mut o);
        statement("ROLLBACK", &[], &mut o);
        self.run(o).map(|_| ())
    }
}

//! Kafka, from version 0.11, and what speaks its language, as Redpanda. A message has the bucket and the key as its key, and goes to the
//! part of the topic that Java's clients would choose, so those of one file stay in order. All replicas that are in step have to have it.
use super::pipe::{ODD, Pipe, Reader, UNSAFE, down, said};
use super::scram::{Hash, Scram};
use super::settings::Target;
use super::{Note, Sent, Talk, Trouble};
use crate::base::hash::crc32c;
use crate::network::proxies::Proxies;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

const PRODUCE: (i16, i16) = (0, 3);
const METADATA: (i16, i16) = (3, 4);
const HANDSHAKE: (i16, i16) = (17, 1);
const VERSIONS: (i16, i16) = (18, 0);
const AUTHENTICATE: (i16, i16) = (36, 0);

const CHOOSING: &str = "Kafka is choosing another leader for the topic.";

struct Broker {
    p: Pipe,
    asked: i32,
}
pub(super) struct Kafka {
    t: Target,
    allowed: &'static Proxies,
    brokers: HashMap<i32, (String, u16)>,
    open: HashMap<i32, Broker>,
    /// The leader of each part of the topic.
    parts: Vec<i32>,
}

fn text(s: &str, o: &mut Vec<u8>) {
    o.extend_from_slice(&(s.len() as i16).to_be_bytes());
    o.extend_from_slice(s.as_bytes());
}
fn bytes(b: &[u8], o: &mut Vec<u8>) {
    o.extend_from_slice(&(b.len() as i32).to_be_bytes());
    o.extend_from_slice(b);
}
/// One that is null reads as empty.
fn read_text<'a>(r: &mut Reader<'a>) -> &'a [u8] {
    let n = r.i16();
    r.take(n.max(0) as usize)
}
/// How many things follow. (Each has a byte at least.)
fn count(r: &mut Reader) -> usize {
    (r.i32().max(0) as usize).min(r.0.len())
}
fn varint(n: i64, o: &mut Vec<u8>) {
    let mut n = ((n << 1) ^ (n >> 63)) as u64;
    while n > 0x7f {
        o.push(n as u8 | 0x80);
        n >>= 7;
    }
    o.push(n as u8);
}
/// What an answer's number means. None: all is well.
fn wrong(code: i16, topic: &str) -> Option<Trouble> {
    Some(match code {
        0 => return None,
        3 => down(format!("Kafka has no topic {topic}, and makes none by itself.")),
        5 | 6 => down(CHOOSING),
        10 | 18 | 87 => Trouble::Refused("Kafka refuses a message as too large or damaged.".into()),
        17 => down(format!("Kafka takes no topic of the name {topic}.")),
        19 | 20 => down("Too few of Kafka's replicas are in step."),
        29 => down(format!("The user may not write to the topic {topic}.")),
        31 => down("The user may not use this Kafka cluster."),
        n => down(format!("Kafka says no, with the error {n}.")),
    })
}
impl Broker {
    fn ask(&mut self, (api, version): (i16, i16), body: &[u8]) -> Result<Vec<u8>, Trouble> {
        self.asked += 1;
        let mut o = vec![0; 4];
        o.extend_from_slice(&api.to_be_bytes());
        o.extend_from_slice(&version.to_be_bytes());
        o.extend_from_slice(&self.asked.to_be_bytes());
        text("kalkidb", &mut o);
        o.extend_from_slice(body);
        let n = o.len() as i32 - 4;
        o[..4].copy_from_slice(&n.to_be_bytes());
        self.p.say(&o)?;
        let n = self.p.number()?;
        let mut b = self.p.hear(n)?;
        if b.len() < 4 || b[..4] != self.asked.to_be_bytes() {
            return Err(down(ODD));
        }
        Ok(b.split_off(4))
    }
    fn open(t: &Target, host: &(String, u16), allowed: &Proxies) -> Result<Broker, Trouble> {
        let mut b = Broker { p: Pipe::open(host, t.tls, allowed, |_| Ok(()))?, asked: 0 };
        // which versions of the requests does it know?
        let a = b.ask(VERSIONS, &[])?;
        let mut r = Reader(&a);
        let (code, n) = (r.i16(), count(&mut r));
        let known: Vec<_> = (0..n).map(|_| (r.i16(), r.i16(), r.i16())).collect();
        let knows = |(api, v)| known.iter().any(|k| k.0 == api && (k.1..=k.2).contains(&v));
        if code != 0 || !knows(PRODUCE) || !knows(METADATA) {
            return Err(down("This version of Kafka can't be spoken to. It has to be 0.11 or later."));
        }
        if !t.password.is_empty() {
            b.sign_in(t)?;
        }
        Ok(b)
    }
    fn sign_in(&mut self, t: &Target) -> Result<(), Trouble> {
        let how = t.get("mechanism");
        let mut o = vec![];
        text(how, &mut o);
        let a = self.ask(HANDSHAKE, &o)?;
        let mut r = Reader(&a);
        if r.i16() != 0 {
            let all: Vec<_> = (0..count(&mut r)).map(|_| String::from_utf8_lossy(read_text(&mut r)).into_owned()).collect();
            return Err(down(format!("Kafka doesn't let anyone sign in with {how} at this port. {}", if all.is_empty() { String::new() } else { format!("It takes {}.", said(all.join(", ").as_bytes()).trim_end_matches('.')) }).trim_end().to_string()));
        }
        let user = t.get("user");
        let hash = match how {
            "SCRAM-SHA-256" => Hash::Sha256,
            "SCRAM-SHA-512" => Hash::Sha512,
            _ if !self.p.safe => return Err(down(UNSAFE)),
            _ => return self.prove(format!("\0{user}\0{}", t.password).as_bytes()).map(|_| ()),
        };
        let mut s = Scram::new(hash, user, &t.password);
        let first = self.prove(s.first().as_bytes())?;
        let last = s.answer(&String::from_utf8_lossy(&first)).ok_or_else(|| down(ODD))?;
        if self.prove(last.as_bytes())? == s.proof.as_bytes() { Ok(()) } else { Err(down(ODD)) }
    }
    fn prove(&mut self, b: &[u8]) -> Result<Vec<u8>, Trouble> {
        let mut o = vec![];
        bytes(b, &mut o);
        let a = self.ask(AUTHENTICATE, &o)?;
        let mut r = Reader(&a);
        let (code, why) = (r.i16(), read_text(&mut r));
        if code != 0 {
            return Err(down(format!("Kafka doesn't let the user in. {}", said(why)).trim_end().to_string()));
        }
        let n = count(&mut r);
        Ok(r.take(n).to_vec())
    }
}
impl Kafka {
    pub(super) fn open(t: &Target, allowed: &'static Proxies) -> Result<Kafka, Trouble> {
        let mut why = down(ODD);
        for h in t.hosts() {
            match Broker::open(t, &h, allowed) {
                Ok(mut b) => {
                    // (a topic that has just been made has no leaders for a moment)
                    for _ in 0..10 {
                        match Kafka::with(t, allowed, &mut b)? {
                            Some(k) => return Ok(k),
                            None => std::thread::sleep(Duration::from_millis(200)),
                        }
                    }
                    return Err(down(CHOOSING));
                }
                Err(e) => why = e,
            }
        }
        Err(why)
    }
    /// Asks the first broker for all of them. None: some part of the topic has no leader now.
    fn with(t: &Target, allowed: &'static Proxies, b: &mut Broker) -> Result<Option<Kafka>, Trouble> {
        let topic = t.get("topic");
        let mut o = 1i32.to_be_bytes().to_vec();
        text(topic, &mut o);
        o.push(1); // (it makes the topic if it does that for others, too)
        let a = b.ask(METADATA, &o)?;
        let r = &mut Reader(&a);
        r.i32();
        let mut k = Kafka { t: t.clone(), allowed, brokers: HashMap::new(), open: HashMap::new(), parts: vec![] };
        for _ in 0..count(r) {
            let (id, host, port) = (r.i32(), String::from_utf8_lossy(read_text(r)).into_owned(), r.i32());
            read_text(r);
            k.brokers.insert(id, (host, port as u16));
        }
        read_text(r);
        r.i32();
        count(r);
        match r.i16() {
            5 => return Ok(None),
            code => wrong(code, topic).map_or(Ok(()), Err)?,
        }
        read_text(r);
        r.uint(1);
        let n = count(r);
        k.parts = vec![-1; n];
        for _ in 0..n {
            let (_, i, leader) = (r.i16(), r.i32(), r.i32());
            for _ in 0..2 {
                let n = count(r);
                r.take(4 * n);
            }
            if let Some(p) = k.parts.get_mut(i as usize) {
                *p = leader;
            }
        }
        if n == 0 { Err(down(ODD)) } else { Ok((!k.parts.contains(&-1)).then_some(k)) }
    }
    /// Sends the messages of the parts that one broker leads. `Ok`: what became of each part.
    fn produce(&mut self, broker: i32, parts: &[(usize, Vec<&Note>)]) -> Result<Vec<Option<Trouble>>, Trouble> {
        let b = match self.open.entry(broker) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let host = self.brokers.get(&broker).ok_or_else(|| down(CHOOSING))?;
                let b = Broker::open(&self.t, host, self.allowed).map_err(|w| match w {
                    Trouble::Down(w) => down(format!("Kafka names {}:{} as the broker to write to. {w}", said(host.0.as_bytes()).trim_end_matches('.'), host.1)),
                    w => w,
                })?;
                e.insert(b)
            }
        };
        let topic = self.t.get("topic");
        // (no transaction; all replicas in step; within 8 seconds)
        let mut o = [&(-1i16).to_be_bytes()[..], &(-1i16).to_be_bytes(), &8000i32.to_be_bytes(), &1i32.to_be_bytes()].concat();
        text(topic, &mut o);
        o.extend_from_slice(&(parts.len() as i32).to_be_bytes());
        for (i, all) in parts {
            o.extend_from_slice(&(*i as i32).to_be_bytes());
            bytes(&batch(all), &mut o);
        }
        b.p.begin();
        let a = b.ask(PRODUCE, &o)?;
        let r = &mut Reader(&a);
        count(r);
        read_text(r);
        let mut codes = HashMap::new();
        for _ in 0..count(r) {
            codes.insert(r.i32() as usize, r.i16());
            r.take(16);
        }
        Ok(parts.iter().map(|(i, _)| codes.get(i).map_or(Some(down(ODD)), |c| wrong(*c, topic))).collect())
    }
}
/// Messages for one part of the topic, as Kafka keeps them (version 2).
fn batch(all: &[&Note]) -> Vec<u8> {
    let (first, last) = (all.iter().map(|m| m.at).min().unwrap_or(0), all.iter().map(|m| m.at).max().unwrap_or(0));
    // what the sum is of
    let mut b = vec![0, 0];
    b.extend_from_slice(&(all.len() as i32 - 1).to_be_bytes());
    b.extend_from_slice(&first.to_be_bytes());
    b.extend_from_slice(&last.to_be_bytes());
    // (no producer of its own, whose messages would be counted)
    b.extend_from_slice(&[0xff; 14]);
    b.extend_from_slice(&(all.len() as i32).to_be_bytes());
    for (i, m) in all.iter().enumerate() {
        let mut r = vec![0];
        varint(m.at - first, &mut r);
        varint(i as i64, &mut r);
        for t in [m.file.as_bytes(), &m.json] {
            varint(t.len() as i64, &mut r);
            r.extend_from_slice(t);
        }
        varint(0, &mut r);
        varint(r.len() as i64, &mut b);
        b.extend_from_slice(&r);
    }
    let mut o = vec![0; 8];
    o.extend_from_slice(&(b.len() as i32 + 9).to_be_bytes());
    o.extend_from_slice(&(-1i32).to_be_bytes());
    o.push(2);
    o.extend_from_slice(&crc32c(&b).to_be_bytes());
    o.extend_from_slice(&b);
    o
}
/// MurmurHash2, by which Java's clients choose the part of a topic.
fn murmur2(b: &[u8]) -> u32 {
    const M: u32 = 0x5bd1_e995;
    let mut h = 0x9747_b28c ^ b.len() as u32;
    let mut all = b.chunks_exact(4);
    for c in &mut all {
        let mut k = u32::from_le_bytes(c.try_into().unwrap()).wrapping_mul(M);
        k ^= k >> 24;
        h = h.wrapping_mul(M) ^ k.wrapping_mul(M);
    }
    let rest = all.remainder();
    if !rest.is_empty() {
        rest.iter().enumerate().for_each(|(i, c)| h ^= (*c as u32) << (8 * i));
        h = h.wrapping_mul(M);
    }
    h ^= h >> 13;
    h = h.wrapping_mul(M);
    h ^ h >> 15
}
impl Talk for Kafka {
    fn send(&mut self, all: &[&Note]) -> Sent {
        // by broker, and by part
        let mut to: BTreeMap<i32, BTreeMap<usize, Vec<usize>>> = BTreeMap::new();
        for (n, m) in all.iter().enumerate() {
            let part = (murmur2(m.file.as_bytes()) & 0x7fff_ffff) as usize % self.parts.len();
            to.entry(self.parts[part]).or_default().entry(part).or_default().push(n);
        }
        let mut sent = Sent { taken: vec![false; all.len()], trouble: None };
        for (broker, parts) in to {
            let notes: Vec<_> = parts.iter().map(|(i, at)| (*i, at.iter().map(|n| all[*n]).collect())).collect();
            match self.produce(broker, &notes) {
                Ok(done) => {
                    for (w, at) in done.into_iter().zip(parts.values()) {
                        match w {
                            None => at.iter().for_each(|n| sent.taken[*n] = true),
                            // (one that is too large must not hide that a broker is away)
                            Some(w) if sent.trouble.is_none() || matches!(w, Trouble::Down(_)) => sent.trouble = Some(w),
                            Some(_) => {}
                        }
                    }
                }
                Err(w) => sent.trouble = Some(w),
            }
        }
        sent
    }
    fn test(&mut self, note: &Note) -> Result<(), Trouble> {
        // (nor does every broker know at once of a new topic that it leads it)
        for _ in 0..5 {
            match self.send(&[note]).trouble {
                None => return Ok(()),
                Some(Trouble::Down(why)) if why == CHOOSING => std::thread::sleep(Duration::from_millis(300)),
                Some(why) => return Err(why),
            }
        }
        Err(down(CHOOSING))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parts_are_those_of_java() {
        // (from the tests of Kafka itself)
        for (s, h) in [("21", -973932308i32), ("foobar", -790332482), ("a-little-bit-long-string", -985981536), ("a-little-bit-longer-string", -1486304829), ("abc", 479470107)] {
            assert_eq!(murmur2(s.as_bytes()) as i32, h, "{s}");
        }
        let mut o = vec![];
        [0, -1, 1, 300, i64::MIN].iter().for_each(|n| varint(*n, &mut o));
        assert_eq!(o[..5], [0, 1, 2, 0xd8, 4]);
    }
}

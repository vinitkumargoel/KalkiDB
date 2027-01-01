//! RabbitMQ, and what speaks AMQP 0-9-1 as it does. A message counts as taken when the broker confirms it, and one that no queue gets is
//! an error, as it would be lost.
use super::pipe::{ODD, Pipe, Reader, UNSAFE, down, said};
use super::settings::Target;
use super::{Note, Sent, Talk, Trouble};
use crate::network::proxies::Proxies;

pub(super) struct Rabbit {
    p: Pipe,
    exchange: String,
    key: String,
    /// The largest frame.
    most: usize,
    /// How many messages this connection has sent.
    sent: u64,
}
fn short(s: &str, o: &mut Vec<u8>) {
    o.push(s.len() as u8);
    o.extend_from_slice(s.as_bytes());
}
fn long(b: &[u8], o: &mut Vec<u8>) {
    o.extend_from_slice(&(b.len() as u32).to_be_bytes());
    o.extend_from_slice(b);
}
fn frame(kind: u8, channel: u16, b: &[u8], o: &mut Vec<u8>) {
    o.push(kind);
    o.extend_from_slice(&channel.to_be_bytes());
    long(b, o);
    o.push(0xce);
}
fn method(channel: u16, class: u16, number: u16, args: &[u8], o: &mut Vec<u8>) {
    frame(1, channel, &[&class.to_be_bytes(), &number.to_be_bytes(), args].concat(), o);
}
impl Rabbit {
    pub(super) fn open(t: &Target, allowed: &Proxies) -> Result<Rabbit, Trouble> {
        let p = Pipe::open(&t.host(), t.tls, allowed, |_| Ok(()))?;
        if !p.safe {
            return Err(down(UNSAFE));
        }
        let mut r = Rabbit { p, exchange: t.get("exchange").into(), key: t.get("routingKey").into(), most: 0, sent: 0 };
        r.p.say(b"AMQP\0\0\x09\x01")?;
        r.wait(10, 10)?;
        // (what we can do: be told why a sign-in fails)
        let mut able = vec![];
        short("authentication_failure_close", &mut able);
        able.extend_from_slice(b"t\x01");
        let mut about = vec![];
        for (k, v) in [("product", "KalkiDB")] {
            short(k, &mut about);
            about.push(b'S');
            long(v.as_bytes(), &mut about);
        }
        short("capabilities", &mut about);
        about.push(b'F');
        long(&able, &mut about);
        let mut a = vec![];
        long(&about, &mut a);
        short("PLAIN", &mut a);
        long(format!("\0{}\0{}", t.get("user"), t.password).as_bytes(), &mut a);
        short("en_US", &mut a);
        r.tell(0, 10, 11, &a)?;
        let tune = r.wait(10, 30)?;
        let mut b = Reader(&tune);
        let (_, most) = (b.i16(), b.i32() as usize);
        r.most = if most == 0 { 128 << 10 } else { most.clamp(4096, 128 << 10) };
        // (no heartbeats: a connection that isn't used is closed soon)
        r.tell(0, 10, 31, &[&1u16.to_be_bytes()[..], &(r.most as u32).to_be_bytes(), &[0, 0]].concat())?;
        let mut a = vec![];
        short(t.get("vhost"), &mut a);
        a.extend_from_slice(&[0, 0]);
        r.tell(0, 10, 40, &a)?;
        r.wait(10, 41)?;
        r.tell(1, 20, 10, &[0])?;
        r.wait(20, 11)?;
        r.tell(1, 85, 10, &[0])?;
        r.wait(85, 11)?;
        Ok(r)
    }
    fn tell(&mut self, channel: u16, class: u16, number: u16, args: &[u8]) -> Result<(), Trouble> {
        let mut o = vec![];
        method(channel, class, number, args, &mut o);
        self.p.say(&o)
    }
    /// The next word of the broker: its class, its number and the rest.
    fn hear(&mut self) -> Result<(u16, u16, Vec<u8>), Trouble> {
        loop {
            let kind = self.p.hear(3)?[0];
            let n = self.p.number()?;
            let mut b = self.p.hear(n)?;
            if self.p.hear(1)? != [0xce] {
                return Err(down(ODD));
            }
            // (others belong to messages that came back, or say that it is alive)
            if kind != 1 || b.len() < 4 {
                continue;
            }
            let rest = b.split_off(4);
            let r = &mut Reader(&b);
            let (class, number) = (r.i16() as u16, r.i16() as u16);
            if let (10, 50) | (20, 40) = (class, number) {
                let r = &mut Reader(&rest);
                r.i16();
                let n = r.uint(1) as usize;
                return Err(down(format!("RabbitMQ says no: {}", said(r.take(n)))));
            }
            return Ok((class, number, rest));
        }
    }
    fn wait(&mut self, class: u16, number: u16) -> Result<Vec<u8>, Trouble> {
        loop {
            let (c, n, rest) = self.hear()?;
            if (c, n) == (class, number) {
                return Ok(rest);
            }
        }
    }
    fn put(&mut self, all: &[&Note], taken: &mut [bool]) -> Result<(), Trouble> {
        let mut o = vec![];
        for m in all {
            // (it comes back if no queue gets it)
            let mut a = vec![0, 0];
            short(&self.exchange, &mut a);
            short(&self.key, &mut a);
            a.push(1);
            method(1, 60, 40, &a, &mut o);
            // what kind it is, that it is to be kept on disk, its id and its time
            let mut h = [&60u16.to_be_bytes()[..], &[0, 0], &(m.json.len() as u64).to_be_bytes(), &0x90c0u16.to_be_bytes()].concat();
            short("application/json", &mut h);
            h.push(2);
            short(&m.order, &mut h);
            h.extend_from_slice(&(m.at / 1000).to_be_bytes());
            frame(2, 1, &h, &mut o);
            m.json.chunks(self.most - 8).for_each(|c| frame(3, 1, c, &mut o));
        }
        self.p.say(&o)?;
        let first = self.sent + 1;
        self.sent += all.len() as u64;
        // what is known of each: None as long as nothing is
        let mut known: Vec<Option<bool>> = vec![None; all.len()];
        let mut lost = false;
        while known.iter().any(Option::is_none) {
            let (class, number, rest) = self.hear()?;
            match (class, number) {
                (60, 50) => lost = true,
                (60, 80 | 120) => {
                    let r = &mut Reader(&rest);
                    let (at, many) = (r.uint(8), r.uint(1) & 1 == 1);
                    for (i, k) in known.iter_mut().enumerate() {
                        let id = first + i as u64;
                        if id == at || many && (id < at || at == 0) {
                            k.get_or_insert(number == 80);
                        }
                    }
                }
                // (it holds back whoever sends, for want of memory or disk)
                (10, 60) => return Err(down("RabbitMQ takes no messages now, for want of memory or disk.")),
                _ => {}
            }
        }
        if lost {
            let to = if self.exchange.is_empty() { format!("There is no queue {}", self.key) } else { format!("No queue is bound to the exchange {} for the routing key \"{}\"", self.exchange, self.key) };
            return Err(down(format!("{to}, so messages would be lost.")));
        }
        known.iter().zip(taken).for_each(|(k, t)| *t = *k == Some(true));
        if known.contains(&Some(false)) { Err(down("RabbitMQ doesn't take the messages. The queue may be full.")) } else { Ok(()) }
    }
}
impl Talk for Rabbit {
    fn send(&mut self, all: &[&Note]) -> Sent {
        self.p.begin();
        let mut taken = vec![false; all.len()];
        let r = self.put(all, &mut taken);
        Sent { taken, trouble: r.err() }
    }
    fn test(&mut self, note: &Note) -> Result<(), Trouble> {
        self.put(&[note], &mut [false])
    }
}

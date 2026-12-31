//! Just enough of SMTP to hand one short message to a mail server: STARTTLS or TLS from the start, and a sign-in with PLAIN or LOGIN.
use super::send::{self, Message, Timed};
use super::settings::Channel;
use crate::base::base64::base64;
use crate::base::clock::{civil, iso, now_ms};
use crate::base::hash::hex;
use crate::network::tls;
use crate::types::bson::random_bytes;
use rustls::{ClientConnection, StreamOwned};
use std::io::{Read, Write};
use std::net::IpAddr;

trait Wire: Read + Write {}
impl<T: Read + Write> Wire for T {}

struct Talk {
    w: Box<dyn Wire>,
}
impl Talk {
    /// One line, read byte by byte: nothing may be taken that comes after it, where the encryption begins.
    fn line(&mut self) -> Result<String, String> {
        let mut s = vec![];
        let mut c = [0];
        while c[0] != b'\n' {
            match self.w.read(&mut c) {
                Ok(1) if s.len() < 1000 => s.push(c[0]),
                _ => return Err("The mail server cut the conversation off, or took too long.".into()),
            }
        }
        Ok(String::from_utf8_lossy(&s).trim_end().into())
    }
    /// An answer, which may have several lines. An error unless its code begins with `want`.
    fn hear(&mut self, want: char, at: &str) -> Result<Vec<String>, String> {
        let mut all = vec![];
        loop {
            let l = self.line()?;
            let more = l.as_bytes().get(3) == Some(&b'-');
            all.push(l);
            if !more || all.len() > 100 {
                break;
            }
        }
        let last = all.last().map_or("", |l| l);
        if last.starts_with(want) { Ok(all) } else { Err(format!("The mail server said no to {at}: {}", last.chars().filter(|c| !c.is_control()).take(200).collect::<String>())) }
    }
    fn say(&mut self, text: &str, want: char, at: &str) -> Result<Vec<String>, String> {
        self.w.write_all(format!("{text}\r\n").as_bytes()).and_then(|()| self.w.flush()).map_err(|_| "The mail server cut the conversation off, or took too long.".to_string())?;
        self.hear(want, at)
    }
}
fn encrypt(s: impl Read + Write + 'static, name: &str) -> Result<Box<dyn Wire>, String> {
    let name = rustls::pki_types::ServerName::try_from(name.trim_matches(['[', ']']).to_string()).map_err(|_| "The server's name is no name for a certificate.".to_string())?;
    let c = ClientConnection::new(tls::outside()?, name).map_err(|e| e.to_string())?;
    let mut s = StreamOwned::new(c, s);
    s.conn.complete_io(&mut s.sock).map_err(|e| format!("No encrypted connection comes about: {e}"))?;
    Ok(Box::new(s))
}

/// A header's value in letters of ASCII, or as RFC 2047 writes others.
fn header(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).take(200).collect();
    if s.is_ascii() {
        return s;
    }
    let mut words = vec![];
    let mut part = String::new();
    for c in s.chars() {
        if part.len() + c.len_utf8() > 45 {
            words.push(format!("=?utf-8?B?{}?=", base64(part.as_bytes())));
            part.clear();
        }
        part.push(c);
    }
    words.push(format!("=?utf-8?B?{}?=", base64(part.as_bytes())));
    words.join("\r\n ")
}
fn date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (y, m, d) = civil(days);
    let t = ms.rem_euclid(86_400_000) / 1000;
    let week = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let month = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize];
    format!("{week}, {d:02} {month} {y} {:02}:{:02}:{:02} +0000", t / 3600, t / 60 % 60, t % 60)
}
fn mail(c: &Channel, m: &Message) -> String {
    let text = format!("{}\r\n\r\nServer: {}\r\nTime: {}\r\n", m.text, m.server, iso(m.at));
    let encoded = base64(text.as_bytes());
    let body: Vec<&str> = encoded.as_bytes().chunks(76).map(|l| std::str::from_utf8(l).unwrap_or("")).collect();
    let domain = c.from.split_once('@').map_or("localhost", |a| a.1);
    format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nDate: {}\r\nMessage-ID: <{}@{domain}>\r\nAuto-Submitted: auto-generated\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n.",
        c.from,
        c.to.join(",\r\n "),
        header(&format!("[KalkiDB] {} ({})", m.title, m.server)),
        date(now_ms()),
        hex(&random_bytes::<16>()),
        body.join("\r\n")
    )
}

pub(super) fn send(c: &Channel, m: &Message) -> Result<(), String> {
    let conn: Timed = send::connect(&c.host, c.port)?;
    let inner = c.host.trim_matches(['[', ']']);
    let here = inner.eq_ignore_ascii_case("localhost") || inner.parse::<IpAddr>().is_ok_and(|ip| ip.to_canonical().is_loopback());
    if !c.user.is_empty() && c.security == "none" && !here {
        return Err("A password is not sent without encryption to another machine. Choose STARTTLS or TLS.".into());
    }
    // (STARTTLS needs the connection back, and a box does not give it)
    let conn = std::rc::Rc::new(std::cell::RefCell::new(conn));
    let mut t = Talk { w: if c.security == "tls" { encrypt(Shared(conn.clone()), &c.host)? } else { Box::new(Shared(conn.clone())) } };
    t.hear('2', "the connection")?;
    let mut able = t.say("EHLO kalkidb", '2', "EHLO")?;
    if c.security == "starttls" {
        t.say("STARTTLS", '2', "STARTTLS")?;
        t = Talk { w: encrypt(Shared(conn), &c.host)? };
        able = t.say("EHLO kalkidb", '2', "EHLO")?;
    }
    if !c.user.is_empty() {
        let ways: Vec<String> = able.iter().filter_map(|l| l.get(4..)).map(str::to_uppercase).filter(|l| l.starts_with("AUTH")).flat_map(|l| l.split([' ', '=']).skip(1).map(str::to_string).collect::<Vec<_>>()).collect();
        if ways.iter().any(|w| w == "PLAIN") || !ways.iter().any(|w| w == "LOGIN") {
            let secret = format!("\0{}\0{}", c.user, c.password);
            t.say(&format!("AUTH PLAIN {}", base64(secret.as_bytes())), '2', "the sign-in")?;
        } else {
            t.say("AUTH LOGIN", '3', "the sign-in")?;
            t.say(&base64(c.user.as_bytes()), '3', "the user")?;
            t.say(&base64(c.password.as_bytes()), '2', "the sign-in")?;
        }
    }
    t.say(&format!("MAIL FROM:<{}>", c.from), '2', "the sender")?;
    for to in &c.to {
        t.say(&format!("RCPT TO:<{to}>"), '2', to)?;
    }
    t.say("DATA", '3', "DATA")?;
    t.say(&mail(c, m), '2', "the message")?;
    // (the message is taken by now)
    let _ = t.say("QUIT", '2', "QUIT");
    Ok(())
}
struct Shared(std::rc::Rc<std::cell::RefCell<Timed>>);
impl Read for Shared {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().read(b)
    }
}
impl Write for Shared {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.borrow_mut().write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.borrow_mut().flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_date_and_a_header() {
        assert_eq!(date(0), "Thu, 01 Jan 1970 00:00:00 +0000");
        assert_eq!(date(1_798_716_710_000), "Thu, 31 Dec 2026 11:31:50 +0000");
        assert_eq!(header("Disk\r\nBcc: x"), "DiskBcc: x");
        assert!(header("Größe").starts_with("=?utf-8?B?"));
    }
}

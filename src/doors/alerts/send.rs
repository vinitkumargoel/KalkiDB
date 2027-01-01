//! Gets one message to one channel. Only an administrator of the cluster can say where, who can have the server connect to other
//! machines anyway, so private networks are open: a mail relay or a chat of one's own is there. Addresses that belong to the machine
//! a cloud runs on, which hand out its keys, never are.
use super::settings::Channel;
use super::smtp;
use crate::backups::vault::s3::{Host, Wire, ask};
use crate::base::clock::iso;
use crate::base::hash::hex;
use aws_lc_rs::hmac;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// So long a delivery may take, all in all.
const PATIENCE: Duration = Duration::from_secs(20);

pub(super) struct Message {
    pub(super) server: String,
    pub(super) alert: String,
    /// "firing", "resolved" or "test".
    pub(super) state: &'static str,
    pub(super) title: String,
    pub(super) text: String,
    pub(super) at: i64,
}
impl Message {
    pub(super) fn test(server: String, by: &str) -> Message {
        let by = if by.is_empty() { String::new() } else { format!(" {by} asked for it.") };
        Message { server, alert: "test".into(), state: "test", title: "Test alert".into(), text: format!("This is a test. Alerts of this server arrive here.{by}"), at: crate::base::clock::now_ms() }
    }
}

pub(super) fn send(c: &Channel, m: &Message) -> Result<(), String> {
    match &c.kind[..] {
        "email" => smtp::send(c, m),
        "slack" => post(&c.url, &slack(m), &[]),
        _ => {
            let body = webhook(m);
            let signature = signature(&c.secret, crate::base::clock::now_ms() / 1000, body.as_bytes());
            post(&c.url, &body, &[("x-kalkidb-signature", signature)])
        }
    }
}
/// Mattermost and others take this too.
fn slack(m: &Message) -> String {
    let safe = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let text = format!("*{}*\n{}\n_{}_", safe(&m.title), safe(&m.text), safe(&m.server));
    object(&[("text", &text)])
}
fn webhook(m: &Message) -> String {
    object(&[("source", "KalkiDB"), ("server", &m.server), ("alert", &m.alert), ("state", m.state), ("title", &m.title), ("message", &m.text), ("at", &iso(m.at))])
}
/// JSON of names and texts.
fn object(all: &[(&str, &str)]) -> String {
    let quoted = |s: &str| {
        let mut o = String::from("\"");
        for c in s.chars() {
            match c {
                '"' | '\\' => o.extend(['\\', c]),
                c if c < ' ' => o.push_str(&format!("\\u{:04x}", c as u32)),
                c => o.push(c),
            }
        }
        o + "\""
    };
    let fields: Vec<String> = all.iter().map(|(k, v)| format!("{}:{}", quoted(k), quoted(v))).collect();
    format!("{{{}}}", fields.join(","))
}
/// "t=<seconds since 1970>,v1=<hex>": HMAC-SHA256 with the secret over "<seconds>.<body>", as messages about files are signed.
fn signature(secret: &str, seconds: i64, body: &[u8]) -> String {
    let mut c = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()));
    c.update(format!("{seconds}.").as_bytes());
    c.update(body);
    format!("t={seconds},v1={}", hex(c.sign().as_ref()))
}

fn may(ip: IpAddr) -> bool {
    // (what clouds have beside their machines: Azure, Alibaba and Oracle)
    const BESIDE: [[u8; 4]; 3] = [[168, 63, 129, 16], [100, 100, 100, 200], [192, 0, 0, 192]];
    let four = |a: Ipv4Addr| !(a.is_link_local() || a.is_unspecified() || a.is_multicast() || a.is_broadcast() || BESIDE.contains(&a.octets()));
    match ip.to_canonical() {
        IpAddr::V4(a) => four(a),
        IpAddr::V6(a) => {
            let (s, o) = (a.segments(), a.octets());
            // other ways to write an address of IPv4: as networks translate it, which have only IPv6, and two older ones
            let inner = match s {
                [0x64, 0xff9b, 0 | 1, ..] | [0, 0, 0, 0, 0, 0, _, _] | [0, 0, 0, 0, 0xffff, 0, ..] => Some([o[12], o[13], o[14], o[15]]),
                [0x2002, ..] => Some([o[2], o[3], o[4], o[5]]),
                _ => None,
            };
            // (fd00:ec2:: is where Amazon has the same)
            !(a.is_unspecified() || a.is_multicast() || s[0] & 0xffc0 == 0xfe80 || s[..2] == [0xfd00, 0xec2]) && inner.is_none_or(|i| four(i.into()))
        }
    }
}
pub(super) fn check_host(name: &str) -> Result<(), String> {
    let inner = name.strip_prefix('[').and_then(|n| n.strip_suffix(']')).unwrap_or(name);
    let fits = !inner.is_empty() && inner.len() <= 253 && inner.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_:".contains(&c));
    if !fits {
        return Err("The server's name looks like smtp.example.com, without a port.".into());
    }
    if inner.parse::<IpAddr>().is_ok_and(|ip| !may(ip)) {
        return Err("This address can't be told anything.".into());
    }
    Ok(())
}
pub(super) fn check_url(url: &str) -> Result<(), String> {
    if url.len() > 2000 || !url.bytes().all(|c| c.is_ascii_graphic()) {
        return Err("An address has at most 2000 letters, digits and signs of ASCII. Others are written as %XX.".into());
    }
    let (host, path) = Host::read(url).map_err(|_| "An address looks like https://example.com/path.".to_string())?;
    if host.port == 0 || path.contains('#') || host.name.contains('@') {
        return Err("An address looks like https://example.com/path. A name and a password have no place in it.".into());
    }
    check_host(&host.name)
}
/// The beginning of an address, without what makes it a secret.
pub(super) fn start_of(url: &str) -> String {
    Host::read(url).map_or(String::new(), |(h, _)| format!("{}://{}/…", url.split(':').next().unwrap_or(""), h.header()))
}
pub(super) fn is_mail(a: &str) -> bool {
    let ok = |c: u8| c.is_ascii_graphic() && !b"<>(),;:\"\\[]".contains(&c);
    a.len() <= 254 && a.split_once('@').is_some_and(|(l, d)| !l.is_empty() && !d.is_empty() && !d.contains('@') && l.bytes().chain(d.bytes()).all(ok))
}

/// A connection that ends at a moment, whatever the other end does: one that sends a byte now and then would hold it for ever.
pub(super) struct Timed {
    s: TcpStream,
    until: Instant,
}
impl Timed {
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.until.saturating_duration_since(Instant::now());
        if left.is_zero() { Err(ErrorKind::TimedOut.into()) } else { Ok(Some(left)) }
    }
}
impl Read for Timed {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.s.set_read_timeout(self.left()?)?;
        self.s.read(b)
    }
}
impl Wire for Timed {}
impl Write for Timed {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.s.set_write_timeout(self.left()?)?;
        self.s.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.s.flush()
    }
}
/// The name is looked up here, and the connection goes to the very address that has been looked at.
pub(super) fn connect(name: &str, port: u16) -> Result<Timed, String> {
    let until = Instant::now() + PATIENCE;
    let name = name.trim_matches(['[', ']']);
    let all: Vec<SocketAddr> = (name, port).to_socket_addrs().map_err(|_| format!("The name {name} can't be resolved."))?.collect();
    for a in all.iter().filter(|a| may(a.ip())).take(4) {
        if let Ok(s) = TcpStream::connect_timeout(a, Duration::from_secs(5)) {
            let _ = s.set_nodelay(true);
            return Ok(Timed { s, until });
        }
    }
    Err(format!("{name}:{port} can't be reached."))
}
fn post(url: &str, body: &str, more: &[(&str, String)]) -> Result<(), String> {
    let (host, path) = Host::read(url).map_err(|_| "The address can't be read.".to_string())?;
    let path = if path.starts_with('/') { path } else { "/" };
    let conn = host.over(connect(&host.name, host.port)?).map_err(|e| format!("No encrypted connection comes about: {e}"))?;
    let mut headers = vec![("host".to_string(), host.header()), ("user-agent".into(), "KalkiDB".into()), ("content-type".into(), "application/json".into())];
    headers.extend(more.iter().map(|(k, v)| (k.to_string(), v.clone())));
    match ask(conn, "POST", path, &headers, body.as_bytes()) {
        Ok(a) if (200..300).contains(&a.code) => Ok(()),
        Ok(a) => Err(format!("It answered with status {}. Only 200 to 299 count, and redirects are not followed.", a.code)),
        Err(e) if e.kind() == ErrorKind::InvalidData => Err(format!("No encrypted connection comes about: {e}")),
        Err(_) => Err("It doesn't answer in time, or cuts the connection off.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn addresses() {
        for ok in ["http://127.0.0.1:9/x", "https://hooks.slack.com/services/T/B/x", "http://10.0.0.1/", "http://[::1]:80/"] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for bad in ["", "example.com", "ftp://a/", "http://169.254.169.254/latest", "http://[fe80::1]/", "http://[fd00:ec2::254]/", "http://[::ffff:169.254.169.254]/", "http://a b/", "http://u@h/", "http://h/#x"] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
        assert_eq!(start_of("https://hooks.slack.com/services/T/B/x"), "https://hooks.slack.com/…");
        assert!(is_mail("a.b+c@example.com") && !is_mail("a@b@c") && !is_mail("a\r\n@b") && !is_mail("<a@b>") && !is_mail("a"));
    }
}

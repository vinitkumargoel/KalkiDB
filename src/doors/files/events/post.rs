//! Sends one message to one address, as somebody else's choice of where: the server must not become a way into the network that it stands
//! in. So the name is resolved here, each address that comes out is looked at, and the connection goes to that very address. Nothing leads
//! further from there, and of the answer nobody learns more than whether it was a yes.
use crate::backups::vault::s3::{Answer, Conn, Host, Wire, ask};
use crate::base::hash::hex;
use crate::network::proxies::Proxies;
use aws_lc_rs::hmac;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::time::{Duration, Instant};

/// So long an address may take to answer, all in all.
const PATIENCE: Duration = Duration::from_secs(10);
/// A connection that nobody has used for so long may have been closed at the other end.
const IDLE: Duration = Duration::from_secs(4);
/// So much of an answer is read, for the connection to be of use again.
const ANSWER: u64 = 16 << 10;
const LONGEST: usize = 2000;

/// What became of a message.
#[derive(Debug, PartialEq, Clone, Copy)]
pub(super) enum Fate {
    Taken,
    /// The program is there, and doesn't want this message now.
    Refused,
    /// Nothing can be told there now, for this reason.
    Down(&'static str),
}
pub(super) const REFUSED: &str = "It doesn't answer with a status from 200 to 299. Redirects are not followed.";
const FORBIDDEN: &str = "Its name leads to this machine or into a private network. The server has to be started with --fileEventsTo to allow that.";
const NO_NAME: &str = "Its name can't be resolved.";
pub(super) const AWAY: &str = "It can't be reached, or doesn't answer in time.";
pub(super) const NO_TLS: &str = "No encrypted connection comes about: its certificate may not hold.";

const OPTION: &str = "--fileEventsTo and the addresses that may be told";

/// Checks an address that someone wants to have told. An error says what is wrong with it.
pub fn check(url: &str, allowed: &Proxies) -> Result<(), String> {
    check_for(url, allowed, OPTION)
}
/// The same for something else than messages. `option`: what allows other addresses.
pub(in crate::doors::files) fn check_for(url: &str, allowed: &Proxies, option: &str) -> Result<(), String> {
    if url.len() > LONGEST || !url.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(format!("An address has at most {LONGEST} letters, digits and signs of ASCII. Others are written as %XX."));
    }
    let (host, path) = Host::read(url)?;
    let name = host.name.strip_prefix('[').and_then(|n| n.strip_suffix(']'));
    let fits = match name {
        Some(n) => n.parse::<std::net::Ipv6Addr>().is_ok(),
        None => host.name.bytes().all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)),
    };
    if !fits || host.port == 0 || path.contains('#') {
        return Err("An address looks like https://example.com/path. A name and a password have no place in it.".into());
    }
    check_name_for(&host.name, allowed, option)
}
/// An error if this is the name of a machine that may not be told. (Names are looked at when they are used: what they lead to can change.)
pub(super) fn check_name(name: &str, allowed: &Proxies) -> Result<(), String> {
    check_name_for(name, allowed, OPTION)
}
fn check_name_for(name: &str, allowed: &Proxies, option: &str) -> Result<(), String> {
    let ip = name.trim_matches(['[', ']']).parse::<IpAddr>().ok().or_else(|| name.eq_ignore_ascii_case("localhost").then_some(Ipv4Addr::LOCALHOST.into()));
    if ip.is_some_and(|ip| !may(ip, allowed)) {
        return Err(format!("This address leads to the server's own machine or into a private network. To allow that, start the server with {option}."));
    }
    Ok(())
}
pub fn may(ip: IpAddr, allowed: &Proxies) -> bool {
    let ip = ip.to_canonical();
    allowed.has(ip) || is_public(ip) && !is_own(ip)
}
/// Is it an address on the open internet? Whatever is set aside for something else is not.
fn is_public(ip: IpAddr) -> bool {
    const NOT: [&str; 27] = [
        "0.0.0.0/8",
        "10.0.0.0/8",
        "100.64.0.0/10",
        "127.0.0.0/8",
        // (a service that machines at Azure have beside them)
        "168.63.129.16/32",
        "169.254.0.0/16",
        "172.16.0.0/12",
        "192.0.0.0/24",
        "192.0.2.0/24",
        "192.88.99.0/24",
        "192.168.0.0/16",
        "198.18.0.0/15",
        "198.51.100.0/24",
        "203.0.113.0/24",
        "224.0.0.0/3",
        // of IPv6 only 2000::/3 is given out, and in that some lead to addresses of IPv4 or are for tests
        "::/3",
        "4000::/2",
        "8000::/1",
        "2001::/23",
        "2001:db8::/32",
        "2002::/16",
        "3fff::/20",
        "5f00::/16",
        "fc00::/7",
        "fe80::/10",
        "fec0::/10",
        "ff00::/8",
    ];
    // (the translation of addresses of IPv4, on networks that have only IPv6)
    if let IpAddr::V6(a) = ip
        && a.octets()[..12] == [0, 0x64, 0xff, 0x9b, 0, 0, 0, 0, 0, 0, 0, 0]
    {
        let o = a.octets();
        return is_public(Ipv4Addr::new(o[12], o[13], o[14], o[15]).into());
    }
    !NOT.iter().any(|n| crate::commands::auth::within(ip, n))
}
/// Does this machine itself have this address? Then the system would speak from it, too. (Nothing is sent for that.)
fn is_own(ip: IpAddr) -> bool {
    let any: SocketAddr = if ip.is_ipv4() { "0.0.0.0:0".parse().unwrap() } else { "[::]:0".parse().unwrap() };
    let from = UdpSocket::bind(any).and_then(|s| s.connect((ip, 9)).and_then(|()| s.local_addr()));
    from.is_ok_and(|a| a.ip().to_canonical() == ip)
}

/// A connection that ends at a moment, whatever the other end does: one that sends a byte now and then would hold it for ever.
pub(super) struct Timed {
    s: TcpStream,
    until: Until,
    /// Whoever runs the server has named this address with --fileEventsTo.
    pub(super) named: bool,
}
/// When the connection ends, for whoever has given it away.
#[derive(Clone)]
pub(super) struct Until {
    /// In milliseconds since `from`.
    at: Arc<AtomicU64>,
    from: Instant,
}
impl Until {
    /// From now on there is all the time again.
    pub(super) fn renew(&self) {
        self.set(PATIENCE, Duration::MAX);
    }
    /// From now on there is so much time, but not beyond `end`, which counts from the beginning of the connection.
    fn set(&self, left: Duration, end: Duration) {
        self.at.store((self.from.elapsed() + left).min(end).as_millis() as u64, Relaxed);
    }
}
impl Timed {
    pub(super) fn until(&self) -> Until {
        self.until.clone()
    }
    fn left(&self) -> io::Result<Option<Duration>> {
        let left = self.until.at.load(Relaxed).saturating_sub(self.until.from.elapsed().as_millis() as u64);
        if left == 0 { Err(ErrorKind::TimedOut.into()) } else { Ok(Some(Duration::from_millis(left))) }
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
/// A connection to an address that is kept for the next message.
pub(in crate::doors::files) struct Line {
    url: String,
    conn: Conn,
    until: Until,
    used: Instant,
    /// Our end of it.
    here: Option<IpAddr>,
}
/// The addresses that a name leads to now and that may be used. None: it leads to none at all.
pub(in crate::doors::files) fn resolve(name: &str, port: u16, allowed: &Proxies) -> Option<Vec<SocketAddr>> {
    let all: Vec<SocketAddr> = (name.trim_matches(['[', ']']), port).to_socket_addrs().ok()?.collect();
    (!all.is_empty()).then(|| all.into_iter().filter(|a| may(a.ip(), allowed)).collect())
}
/// Connects to the first address behind this name that may be told and answers.
pub(super) fn open(name: &str, port: u16, allowed: &Proxies) -> Result<Timed, &'static str> {
    let open = resolve(name, port, allowed).ok_or(NO_NAME)?;
    if open.is_empty() {
        return Err(FORBIDDEN);
    }
    let from = Instant::now();
    for a in &open {
        let left = PATIENCE.saturating_sub(from.elapsed()) / 2;
        if left.is_zero() {
            break;
        }
        if let Ok(s) = TcpStream::connect_timeout(a, left) {
            let _ = s.set_nodelay(true);
            let until = Until { at: Arc::new(AtomicU64::new(PATIENCE.as_millis() as u64)), from };
            return Ok(Timed { s, until, named: allowed.has(a.ip().to_canonical()) });
        }
    }
    Err(AWAY)
}
fn connect(url: &str, host: &Host, allowed: &Proxies) -> Result<Line, &'static str> {
    let s = open(&host.name, host.port, allowed)?;
    let (until, here) = (s.until(), s.s.local_addr().ok().map(|a| a.ip().to_canonical()));
    Ok(Line { url: url.into(), conn: host.over(s).map_err(|_| NO_TLS)?, until, used: Instant::now(), here })
}
/// "t=<seconds since 1970>,v1=<hex>": HMAC-SHA256 with the secret over "<seconds>.<body>". With the time in it, nobody can send an old
/// message once more much later.
pub(super) fn signature(secret: &str, seconds: i64, body: &[u8]) -> String {
    let mut c = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()));
    c.update(format!("{seconds}.").as_bytes());
    c.update(body);
    format!("t={seconds},v1={}", hex(c.sign().as_ref()))
}
/// Sends a message there. `line`: the connection of the last time, which is used again if it still stands. `id`: the same each time that
/// this message is sent.
pub(super) fn post(url: &str, secret: &str, id: &str, body: &[u8], allowed: &Proxies, line: &mut Option<Line>) -> Fate {
    let Ok((host, path)) = Host::read(url) else { return Fate::Down(NO_NAME) };
    let path = if path.starts_with('/') { path } else { "/" };
    let seconds = crate::base::clock::now_ms() / 1000;
    let headers = [("host", host.header()), ("user-agent", "KalkiDB".into()), ("content-type", "application/json".into()), ("x-kalkidb-message", id.into()), ("x-kalkidb-signature", signature(secret, seconds, body))]
        .map(|(k, v)| (k.to_string(), v));
    loop {
        let (l, old) = match line.take().filter(|l| l.url == url && l.used.elapsed() < IDLE) {
            Some(l) => (l, true),
            None => match connect(url, &host, allowed) {
                Ok(l) => (l, false),
                Err(why) => return Fate::Down(why),
            },
        };
        let until = l.until;
        until.renew();
        match ask(l.conn, "POST", path, &headers, body) {
            Ok(mut a) => {
                let fate = match a.code {
                    200..=299 => Fate::Taken,
                    // (there, but too busy, or a proxy in front of a program that is not there)
                    429 | 502 | 503 | 504 => Fate::Down(REFUSED),
                    _ => Fate::Refused,
                };
                // (this only decides whether the connection is of use again)
                if io::copy(&mut a.by_ref().take(ANSWER), &mut io::sink()).is_ok()
                    && let Some(conn) = a.spare()
                {
                    *line = Some(Line { url: url.into(), conn, until, used: Instant::now(), here: None });
                }
                return fate;
            }
            // one that the other end has just closed says nothing about a new one
            Err(_) if old => continue,
            Err(e) => return Fate::Down(if e.kind() == ErrorKind::InvalidData { NO_TLS } else { AWAY }),
        }
    }
}

// ---- a program whose answer is wanted (doors/files/functions.rs) ----

/// A connection to a program that is about to be asked something.
pub(in crate::doors::files) fn call(url: &str, allowed: &Proxies) -> Result<Line, &'static str> {
    let (host, _) = Host::read(url).map_err(|_| NO_NAME)?;
    connect(url, &host, allowed)
}
/// Its answer, as it comes. It may be silent for so long, and take so long in all.
pub struct Reply {
    answer: Answer,
    until: Until,
    silence: Duration,
    end: Duration,
}
impl Line {
    /// The address of this machine that the other end sees, if nothing between them changes it.
    pub(in crate::doors::files) fn here(&self) -> Option<IpAddr> {
        self.here
    }
    /// Sends the question, and waits for the beginning of the answer.
    pub(in crate::doors::files) fn ask(self, secret: &str, body: &[u8], silence: Duration, all: Duration) -> Result<Reply, &'static str> {
        let (host, path) = Host::read(&self.url).map_err(|_| NO_NAME)?;
        let path = if path.starts_with('/') { path } else { "/" };
        let seconds = crate::base::clock::now_ms() / 1000;
        let headers = [("host", host.header()), ("user-agent", "KalkiDB".into()), ("content-type", "application/json".into()), ("x-kalkidb-signature", signature(secret, seconds, body))].map(|(k, v)| (k.to_string(), v));
        let until = self.until;
        let end = until.from.elapsed() + all;
        until.set(silence, end);
        match ask(self.conn, "POST", path, &headers, body) {
            Ok(answer) => Ok(Reply { answer, until, silence, end }),
            Err(e) => Err(if e.kind() == ErrorKind::InvalidData { NO_TLS } else { AWAY }),
        }
    }
}
impl Reply {
    pub(in crate::doors) fn code(&self) -> u16 {
        self.answer.code
    }
    pub(in crate::doors) fn headers(&self) -> &[(String, String)] {
        &self.answer.headers
    }
    pub(in crate::doors) fn header(&self, name: &str) -> Option<&str> {
        self.answer.header(name)
    }
    /// How long it is. None: its end will show.
    pub(in crate::doors) fn len(&self) -> Option<u64> {
        self.answer.len()
    }
}
impl Read for Reply {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.until.set(self.silence, self.end);
        self.answer.read(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_public_addresses() {
        let public = |s: &str| is_public(s.parse::<IpAddr>().unwrap().to_canonical());
        for a in ["1.1.1.1", "8.8.8.8", "172.32.0.1", "100.128.0.1", "192.0.1.1", "223.255.255.255", "2606:4700::1111", "2a00:1450::1", "::ffff:8.8.8.8", "64:ff9b::808:808"] {
            assert!(public(a), "{a}");
        }
        for a in [
            "0.0.0.0",
            "127.0.0.1",
            "127.9.9.9",
            "10.1.1.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "240.0.0.1",
            "198.19.0.1",
            "::",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "fd00::1",
            "fe80::1",
            "ff02::1",
            "2002:7f00:1::",
            "2001::1",
            "64:ff9b::7f00:1",
            "64:ff9b:1::1",
            "fec0::1",
        ] {
            assert!(!public(a), "{a}");
        }
        assert!(is_own("127.0.0.1".parse().unwrap()));
    }
    #[test]
    fn addresses_are_checked() {
        let (none, some) = (Proxies::default(), Proxies::read("127.0.0.1,10.0.0.0/8").unwrap());
        let ok = |u: &str, a| check(u, a).is_ok();
        assert!(ok("https://example.com", &none) && ok("http://example.com:8080/a?b=c", &none) && ok("http://8.8.8.8/", &none) && ok("https://[2606:4700::1111]/", &none));
        for bad in [
            "",
            "example.com",
            "ftp://example.com",
            "https://",
            "https://a@b/",
            "https://a:b@c/",
            "https://a b/",
            "https://a/\r\nx: y",
            "https://ü/",
            "https://a?b",
            "https://a/#b",
            "https://[x]/",
            "http://a:0/",
            "http://a:99999/",
        ] {
            assert!(!ok(bad, &none), "{bad}");
        }
        for own in ["http://127.0.0.1/", "http://localhost:80/", "http://10.0.0.1/", "http://[::1]/", "http://[::ffff:10.0.0.1]/", "http://169.254.169.254/latest"] {
            assert!(!ok(own, &none), "{own}");
        }
        assert!(ok("http://127.0.0.1:9/", &some) && ok("http://localhost/", &some) && ok("http://10.9.9.9/", &some) && ok("http://[::ffff:10.0.0.1]/", &some) && !ok("http://192.168.0.1/", &some));
    }
    #[test]
    fn a_signature() {
        // printf '5.{}' | openssl dgst -sha256 -hmac hush
        assert_eq!(signature("hush", 5, b"{}"), format!("t=5,v1={}", hex(hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, b"hush"), b"5.{}").as_ref())));
    }
    #[test]
    fn names_that_lead_home_are_refused() {
        // (numbers are names too, for the system)
        for url in ["http://127.1:9/", "http://2130706433:9/", "http://0:9/"] {
            assert!(matches!(post(url, "", "", b"", &Proxies::default(), &mut None), Fate::Down(FORBIDDEN | NO_NAME)), "{url}");
        }
    }
}

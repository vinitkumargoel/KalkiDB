//! Encrypted connections: the settings, the certificates and the names in clients' certificates. The rustls library does
//! the protocol and the cryptography.
use crate::cmd::Server;
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, CertificateRevocationListDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, Error, RootCertStore, ServerConfig, ServerConnection, SignatureScheme, StreamOwned, SupportedProtocolVersion};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering::*};
use std::sync::{Arc, RwLock};

/// What the command line asks for.
#[derive(Default, Clone)]
pub struct Options {
    /// disabled, allowTLS, preferTLS or requireTLS
    pub mode: String,
    /// PEM file with the server's certificate chain and private key
    pub cert: String,
    pub ca: String,
    pub crl: String,
    /// Clients may come without a certificate.
    pub optional: bool,
    /// Clients may come with a certificate that does not hold, but cannot sign in with it.
    pub invalid: bool,
    pub no_12: bool,
    pub no_13: bool,
}
pub struct Tls {
    pub opts: Options,
    now: RwLock<Loaded>,
    /// Handshakes finished with TLS 1.2 and 1.3.
    pub done: [AtomicU64; 2],
}
#[derive(Clone)]
struct Loaded {
    config: Arc<ServerConfig>,
    /// For connections this server opens, to other members of its replica set.
    out: Arc<ClientConfig>,
    check: Arc<dyn ClientCertVerifier>,
    subject: String,
    expires: i64,
}

/// Lets in certificates that fail the check, when the server is told to. Whoever comes with one still has to hold its key.
#[derive(Debug)]
struct Lenient(Arc<dyn ClientCertVerifier>);
impl ClientCertVerifier for Lenient {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        self.0.root_hint_subjects()
    }
    fn client_auth_mandatory(&self) -> bool {
        self.0.client_auth_mandatory()
    }
    fn verify_client_cert(&self, _: &CertificateDer, _: &[CertificateDer], _: UnixTime) -> Result<ClientCertVerified, Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls12_signature(m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls13_signature(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}

/// The same for the certificates of other members.
#[derive(Debug)]
struct Trusting(Arc<WebPkiServerVerifier>);
impl ServerCertVerifier for Trusting {
    fn verify_server_cert(&self, _: &CertificateDer, _: &[CertificateDer], _: &ServerName, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls12_signature(m, c, d)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, Error> {
        self.0.verify_tls13_signature(m, c, d)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.supported_verify_schemes()
    }
}
/// How this server encrypts the connections it opens. Not set: it does not.
static OUT: RwLock<Option<Arc<ClientConfig>>> = RwLock::new(None);
pub type Line = StreamOwned<ClientConnection, TcpStream>;
/// Encrypts a connection to another member, if the settings say so. The handshake comes with the first message.
pub fn dial(host: &str, sock: TcpStream) -> Result<Result<Line, TcpStream>, String> {
    let Some(c) = OUT.read().unwrap().clone() else { return Ok(Err(sock)) };
    let name = ServerName::try_from(host.to_string()).map_err(|e| format!("{host}: {e}"))?;
    Ok(Ok(StreamOwned::new(ClientConnection::new(c, name).map_err(|e| e.to_string())?, sock)))
}

fn certs(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let v = CertificateDer::pem_file_iter(path).and_then(|i| i.collect::<Result<Vec<_>, _>>()).map_err(|e| format!("{path}: {e}"))?;
    if v.is_empty() { Err(format!("{path}: no certificate in this file")) } else { Ok(v) }
}
fn load(o: &Options) -> Result<Loaded, String> {
    let provider: Arc<CryptoProvider> = Arc::new(aws_lc_rs::default_provider());
    let chain = certs(&o.cert)?;
    let key = PrivateKeyDer::from_pem_file(&o.cert).map_err(|e| match std::fs::read_to_string(&o.cert) {
        Ok(t) if t.contains("ENCRYPTED") => format!("{}: keys protected by a password are not supported; remove it with: openssl pkey -in <file> -out <file>", o.cert),
        _ => format!("{}: private key: {e}", o.cert),
    })?;
    let mut roots = RootCertStore::empty();
    for c in certs(&o.ca)? {
        roots.add(c).map_err(|e| format!("{}: {e}", o.ca))?;
    }
    let roots = Arc::new(roots);
    let mut check = WebPkiClientVerifier::builder_with_provider(roots.clone(), provider.clone());
    let mut others = WebPkiServerVerifier::builder_with_provider(roots, provider.clone());
    if !o.crl.is_empty() {
        let v = CertificateRevocationListDer::pem_file_iter(&o.crl).and_then(|i| i.collect::<Result<Vec<_>, _>>()).map_err(|e| format!("{}: {e}", o.crl))?;
        check = check.with_crls(v.clone());
        others = others.with_crls(v);
    }
    if o.optional {
        check = check.allow_unauthenticated();
    }
    let check = check.build().map_err(|e| format!("{}: {e}", if o.crl.is_empty() { &o.ca } else { &o.crl }))?;
    let mut versions: Vec<&'static SupportedProtocolVersion> = vec![];
    if !o.no_13 {
        versions.push(&rustls::version::TLS13);
    }
    if !o.no_12 {
        versions.push(&rustls::version::TLS12);
    }
    let (subject, expires) = describe(&chain[0]).ok_or_else(|| format!("{}: the certificate cannot be read", o.cert))?;
    let asked: Arc<dyn ClientCertVerifier> = if o.invalid { Arc::new(Lenient(check.clone())) } else { check.clone() };
    let others = others.build().map_err(|e| e.to_string())?;
    let others: Arc<dyn ServerCertVerifier> = if o.invalid { Arc::new(Trusting(others)) } else { others };
    let out = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&versions)
        .map_err(|e| format!("--tlsDisabledProtocols: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(others)
        .with_client_auth_cert(chain.clone(), key.clone_key())
        .map_err(|e| format!("{}: {e}", o.cert))?;
    let config = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&versions)
        .map_err(|e| format!("--tlsDisabledProtocols: {e}"))?
        .with_client_cert_verifier(asked)
        .with_single_cert(chain, key)
        .map_err(|e| format!("{}: {e}", o.cert))?;
    Ok(Loaded { config: Arc::new(config), out: Arc::new(out), check, subject, expires })
}
impl Tls {
    /// None when connections are not to be encrypted.
    pub fn new(opts: Options) -> Result<Option<Tls>, String> {
        match &opts.mode[..] {
            "" | "disabled" if opts.cert.is_empty() && opts.ca.is_empty() => return Ok(None),
            "" => return Err("--tlsMode is required when a certificate is given".into()),
            "disabled" => return Ok(None),
            "allowTLS" | "preferTLS" | "requireTLS" => {}
            m => return Err(format!("--tlsMode does not know '{m}'; use disabled, allowTLS, preferTLS or requireTLS")),
        }
        if opts.cert.is_empty() {
            return Err("--tlsMode needs --tlsCertificateKeyFile".into());
        }
        if opts.ca.is_empty() {
            return Err("--tlsMode needs --tlsCAFile: without it there is nothing to check clients' certificates against".into());
        }
        let now = RwLock::new(load(&opts)?);
        if opts.mode != "allowTLS" {
            *OUT.write().unwrap() = Some(now.read().unwrap().out.clone());
        }
        Ok(Some(Tls { opts, now, done: Default::default() }))
    }
    /// Reads the files again, for new connections. Keeps what it has when they do not hold.
    pub fn reload(&self) -> Result<(), String> {
        let l = load(&self.opts)?;
        if self.opts.mode != "allowTLS" {
            *OUT.write().unwrap() = Some(l.out.clone());
        }
        *self.now.write().unwrap() = l;
        Ok(())
    }
    /// The server certificate's name and when it ends, in milliseconds since 1970.
    pub fn about(&self) -> (String, i64) {
        let n = self.now.read().unwrap();
        (n.subject.clone(), n.expires)
    }
    pub fn mode(&self) -> &str {
        &self.opts.mode
    }
    pub fn required(&self) -> bool {
        self.opts.mode == "requireTLS"
    }
}

/// The encrypted side of one connection.
pub struct Secure {
    conn: ServerConnection,
    check: Arc<dyn ClientCertVerifier>,
    /// The handshake's end was seen.
    ready: bool,
}
/// Bytes encrypted before the socket is asked to take them.
const CHUNK: usize = 256 << 10;
impl Secure {
    pub fn new(t: &Tls) -> io::Result<Secure> {
        let n = t.now.read().unwrap().clone();
        let mut conn = ServerConnection::new(n.config).map_err(io::Error::other)?;
        conn.set_buffer_limit(Some(CHUNK));
        Ok(Secure { conn, check: n.check, ready: false })
    }
    /// Takes in what came from the socket and adds what it says to `out`. Gives the client's name once, when its
    /// certificate has been checked.
    pub fn take(&mut self, sock: &TcpStream, mut p: &[u8], t: &Tls, out: &mut Vec<u8>) -> io::Result<Option<String>> {
        while !p.is_empty() {
            self.conn.read_tls(&mut p)?;
            let r = self.conn.process_new_packets();
            if let Err(e) = r {
                let _ = self.push(sock); // tells the client why
                return Err(io::Error::other(e));
            }
            let n = r.unwrap().plaintext_bytes_to_read();
            if n > 0 {
                let at = out.len();
                out.resize(at + n, 0);
                self.conn.reader().read_exact(&mut out[at..])?;
            }
        }
        match self.push(sock) {
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
            _ => {}
        }
        if self.ready || self.conn.is_handshaking() {
            return Ok(None);
        }
        self.ready = true;
        t.done[(self.conn.protocol_version() == Some(rustls::ProtocolVersion::TLSv1_3)) as usize].fetch_add(1, Relaxed);
        let Some([me, rest @ ..]) = self.conn.peer_certificates() else { return Ok(None) };
        // one that was let in without holding is no proof of anything
        let holds = !t.opts.invalid || self.check.verify_client_cert(me, rest, UnixTime::now()).is_ok();
        Ok(describe(me).filter(|_| holds).map(|x| x.0))
    }
    /// Sends what is encrypted already.
    fn push(&mut self, mut sock: &TcpStream) -> io::Result<()> {
        while self.conn.wants_write() {
            match self.conn.write_tls(&mut sock) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
    /// Takes as much of p as there is room for. What the socket does not take at once stays here: see unsent.
    pub fn send(&mut self, sock: &TcpStream, p: &[u8]) -> io::Result<usize> {
        self.push(sock)?;
        let mut n = 0;
        while n < p.len() {
            n += self.conn.writer().write(&p[n..])?;
            match self.push(sock) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                r => r?,
            }
        }
        Ok(n)
    }
    pub fn unsent(&self) -> bool {
        self.conn.wants_write()
    }
    /// Tells the client that the connection ends here on purpose.
    pub fn bye(&mut self, sock: &TcpStream) {
        self.conn.send_close_notify();
        let _ = self.push(sock);
    }
}
/// Does a connection that starts like this want to be encrypted? A plain message starts with its length, and no first
/// message is as long as these bytes would make it.
pub fn hello(first: &[u8]) -> bool {
    match first {
        [0x16, 3, v, ..] => (1..=4).contains(v),
        [0x16] | [0x16, 3] => true,
        _ => false,
    }
}

/// rotateCertificates
pub fn rotate(srv: &Server) -> crate::err::Res<()> {
    let Some(t) = &srv.tls else { return Ok(()) };
    t.reload().or_else(|e| crate::err::err(140, e))
}

// ---- names in certificates ----

/// The next element of DER data: its tag, its content and what follows.
fn der(p: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, p) = p.split_first()?;
    let (&n, mut p) = p.split_first()?;
    let mut len = n as usize;
    if n & 0x80 != 0 {
        let k = (n & 0x7F) as usize;
        if k == 0 || k > 4 {
            return None;
        }
        len = p.get(..k)?.iter().fold(0, |a, b| a << 8 | *b as usize);
        p = &p[k..];
    }
    Some((tag, p.get(..len)?, &p[len..]))
}
fn oid(p: &[u8]) -> String {
    let mut parts = vec![];
    let mut x = 0u64;
    for &b in p {
        x = x << 7 | (b & 0x7F) as u64;
        if b & 0x80 == 0 {
            parts.push(x);
            x = 0;
        }
    }
    if let Some(f) = parts.first().copied() {
        let a = (f / 40).min(2);
        parts.splice(..1, [a, f - a * 40]);
    }
    parts.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}
fn text(tag: u8, v: &[u8]) -> Option<String> {
    match tag {
        0x0C | 0x12 | 0x13 | 0x16 | 0x1A => Some(String::from_utf8_lossy(v).into()),
        0x14 => Some(v.iter().map(|&b| b as char).collect()),
        0x1E => Some(String::from_utf16_lossy(&v.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>())),
        _ => None,
    }
}
/// A name as RFC 2253 writes it: the last part first, special characters escaped.
fn name(mut p: &[u8]) -> Option<String> {
    let mut parts: Vec<(usize, String)> = vec![];
    let mut n = 0;
    while !p.is_empty() {
        let (_, mut set, rest) = der(p)?;
        p = rest;
        while !set.is_empty() {
            let (_, one, more) = der(set)?;
            set = more;
            let (_, id, v) = der(one)?;
            let (tag, val, _) = der(v)?;
            let id = oid(id);
            let short = match &id[..] {
                "2.5.4.3" => "CN",
                "2.5.4.4" => "SN",
                "2.5.4.5" => "serialNumber",
                "2.5.4.6" => "C",
                "2.5.4.7" => "L",
                "2.5.4.8" => "ST",
                "2.5.4.9" => "street",
                "2.5.4.10" => "O",
                "2.5.4.11" => "OU",
                "2.5.4.12" => "title",
                "2.5.4.13" => "description",
                "2.5.4.15" => "businessCategory",
                "2.5.4.17" => "postalCode",
                "2.5.4.41" => "name",
                "2.5.4.42" => "GN",
                "2.5.4.43" => "initials",
                "2.5.4.44" => "generationQualifier",
                "2.5.4.46" => "dnQualifier",
                "2.5.4.65" => "pseudonym",
                "2.5.4.97" => "organizationIdentifier",
                "0.9.2342.19200300.100.1.1" => "UID",
                "0.9.2342.19200300.100.1.25" => "DC",
                "1.2.840.113549.1.9.1" => "emailAddress",
                _ => "",
            };
            parts.push((
                n,
                match text(tag, val).filter(|_| !short.is_empty()) {
                    Some(t) => format!("{short}={}", escape(&t)),
                    None => format!("{}=#{}", if short.is_empty() { &id } else { short }, v.iter().map(|b| format!("{b:02X}")).collect::<String>()),
                },
            ));
        }
        n += 1;
    }
    let mut o = String::new();
    let mut last = None;
    for (n, s) in parts.iter().rev() {
        if let Some(l) = last {
            o.push(if l == n { '+' } else { ',' });
        }
        last = Some(n);
        o.push_str(s);
    }
    Some(o)
}
fn escape(t: &str) -> String {
    let mut o = String::new();
    for (i, &b) in t.as_bytes().iter().enumerate() {
        match b {
            b',' | b'+' | b'"' | b'\\' | b'<' | b'>' | b';' => o.extend(['\\', b as char]),
            b'#' if i == 0 => o.push_str("\\#"),
            b' ' if i == 0 || i == t.len() - 1 => o.push_str("\\ "),
            0..0x20 | 0x7F.. => o.push_str(&format!("\\{b:02X}")),
            _ => o.push(b as char),
        }
    }
    o
}
/// A certificate's subject and its last moment, in milliseconds since 1970.
fn describe(cert: &[u8]) -> Option<(String, i64)> {
    let (_, cert, _) = der(cert)?;
    let (_, mut p, _) = der(cert)?;
    if p.first() == Some(&0xA0) {
        p = der(p)?.2; // the version
    }
    let mut parts = [&[][..]; 5]; // serial number, algorithm, issuer, validity, subject
    for x in &mut parts {
        (_, *x, p) = der(p)?;
    }
    let (_, _, end) = der(parts[3])?;
    let (tag, end, _) = der(end)?;
    let digits: Vec<i64> = end.iter().filter(|b| b.is_ascii_digit()).map(|b| (b - b'0') as i64).collect();
    let (year, rest) = digits.split_at_checked(if tag == 0x17 { 2 } else { 4 })?;
    let year = year.iter().fold(0, |a, b| a * 10 + b);
    let year = if tag != 0x17 { year } else if year < 50 { year + 2000 } else { year + 1900 };
    let two = |i: usize| Some(rest.get(i * 2)? * 10 + rest.get(i * 2 + 1)?);
    let days = crate::date::days(year, two(0)?, two(1)?);
    Some((name(parts[4])?, (((days * 24 + two(2)?) * 60 + two(3)?) * 60 + two(4)?) * 1000))
}

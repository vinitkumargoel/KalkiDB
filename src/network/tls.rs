//! Encrypted connections: the settings, the certificates and the names in clients' certificates. The rustls library does
//! the protocol and the cryptography.
use crate::base::flags::look_at;
use crate::commands::params::{OLD_TLS_MODES as OLD_MODES, TLS_MODES as MODES};
use rustls::client::WebPkiServerVerifier;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, CertificateRevocationListDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::server::Acceptor;
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, DistinguishedName, Error, HandshakeKind, NamedGroup, ProtocolVersion, ServerConfig, ServerConnection, SignatureScheme, StreamOwned, SupportedProtocolVersion};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::*};
use std::sync::{Arc, Mutex, RwLock};

mod authorities;
use authorities::{Each, List, Listed, Roots};

const VERSIONS: [&str; 4] = ["TLS1_0", "TLS1_1", "TLS1_2", "TLS1_3"];

/// What the command line asks for.
#[derive(Default, Clone, PartialEq)]
pub struct Options {
    /// One of MODES
    pub mode: String,
    /// PEM file with the server's certificate chain and private key
    pub cert: String,
    /// What the private key is locked with
    pub password: String,
    pub ca: String,
    pub crl: String,
    /// The files that the passwords came from, if not from the command line: a new key may have a new one.
    pub password_from: String,
    pub member_password_from: String,
    /// The certificate for other members and who signs theirs. A client is checked against that authority when there is one.
    pub member: String,
    pub member_password: String,
    pub member_ca: String,
    /// Clients may come without a certificate.
    pub optional: bool,
    /// Clients may come with a certificate that does not hold, but cannot sign in with it.
    pub invalid: bool,
    /// The certificates of other members may be for another host name.
    pub hosts: bool,
    /// Lists of VERSIONS: switched off, and noted in the log
    pub off: Option<String>,
    pub log: Option<String>,
}
/// The name of an option about encryption: each has an older one that says ssl. Any other option as it is.
pub fn option_name(k: &str) -> String {
    match k.strip_prefix("--ssl") {
        Some("PEMKeyFile") => "--tlsCertificateKeyFile".into(),
        Some("PEMKeyPassword") => "--tlsCertificateKeyFilePassword".into(),
        // these never were called that
        Some("CertificateKeyFile" | "CertificateKeyFilePassword" | "LogVersions") => k.into(),
        Some(rest) => format!("--tls{rest}"),
        None => k.into(),
    }
}
/// Does it take no value?
pub fn is_flag(k: &str) -> bool {
    matches!(&option_name(k)[..], "--tlsAllowConnectionsWithoutCertificates" | "--tlsAllowInvalidCertificates" | "--tlsAllowInvalidHostnames")
}
/// A password out of a file.
fn locked_with(k: &str, file: &str) -> Result<String, String> {
    look_at(file, "the password of a private key");
    let p = std::fs::read_to_string(file).map_err(|e| format!("{k} {file}: {e}"))?;
    let p = p.trim_end_matches(['\r', '\n']);
    if p.is_empty() { Err(format!("{k} {file}: there is no password in it")) } else { Ok(p.into()) }
}
impl Options {
    /// Does nobody get in but who has a certificate? The authorities that the system trusts give one to anyone.
    pub fn guards(&self) -> bool {
        self.mode == "requireTLS" && !self.optional && !self.invalid && !self.ca.is_empty()
    }
    /// Takes one option of the command line. None: it is not about encryption.
    pub fn set(&mut self, k: &str, val: &mut dyn FnMut() -> String) -> Option<Result<(), String>> {
        let (old, full) = (k.starts_with("--ssl"), option_name(k));
        match full.strip_prefix("--tls")? {
            "Mode" => {
                let v = val();
                let names = if old { &OLD_MODES } else { &MODES };
                match names.iter().position(|m| *m == v) {
                    Some(i) => self.mode = MODES[i].into(),
                    None => return Some(Err(format!("--{}Mode does not know '{v}'; use {}", if old { "ssl" } else { "tls" }, names.join(", ")))),
                }
            }
            "CertificateKeyFile" => self.cert = val(),
            "CertificateKeyFilePassword" if self.password.is_empty() => self.password = val(),
            "ClusterPassword" if self.member_password.is_empty() => self.member_password = val(),
            "CertificateKeyFilePasswordFile" | "ClusterPasswordFile" if !old => {
                let (to, from) = if full.starts_with("--tlsCl") { (&mut self.member_password, &mut self.member_password_from) } else { (&mut self.password, &mut self.password_from) };
                if !to.is_empty() {
                    return Some(Err(format!("{k} and the password itself are given")));
                }
                *from = val();
                match locked_with(k, from) {
                    Ok(p) => *to = p,
                    Err(e) => return Some(Err(e)),
                }
            }
            "CertificateKeyFilePassword" | "ClusterPassword" => return Some(Err(format!("{k} and a file with it are given"))),
            "CAFile" => self.ca = val(),
            "CRLFile" => self.crl = val(),
            "ClusterFile" => self.member = val(),
            "ClusterCAFile" => self.member_ca = val(),
            "AllowConnectionsWithoutCertificates" => self.optional = true,
            "AllowInvalidCertificates" => self.invalid = true,
            "AllowInvalidHostnames" => self.hosts = true,
            "DisabledProtocols" => self.off = Some(val()),
            "LogVersions" => self.log = Some(val()),
            _ => return None,
        }
        Some(Ok(()))
    }
    /// The options as MongoDB's configuration file names them, without the passwords.
    pub fn shown(&self, o: &mut Vec<u8>) {
        use crate::types::bson::Write;
        let hidden = |s: &str| if s.is_empty() { "" } else { "<password>" }.to_string();
        let text = [
            ("CAFile", self.ca.clone()),
            ("CRLFile", self.crl.clone()),
            ("certificateKeyFile", self.cert.clone()),
            ("certificateKeyFilePassword", hidden(&self.password)),
            ("clusterCAFile", self.member_ca.clone()),
            ("clusterFile", self.member.clone()),
            ("clusterPassword", hidden(&self.member_password)),
            ("disabledProtocols", self.off.clone().unwrap_or_default()),
            ("logVersions", self.log.clone().unwrap_or_default()),
            ("mode", self.mode.clone()),
        ];
        text[..2].iter().filter(|x| !x.1.is_empty()).for_each(|(k, v)| o.str(k, v));
        [("allowConnectionsWithoutCertificates", self.optional), ("allowInvalidCertificates", self.invalid), ("allowInvalidHostnames", self.hosts)].iter().filter(|x| x.1).for_each(|(k, _)| o.bool(k, true));
        text[2..].iter().filter(|x| !x.1.is_empty()).for_each(|(k, v)| o.str(k, v));
    }
    fn is_off(&self, version: &str) -> bool {
        self.off.as_ref().is_some_and(|l| l.split(',').any(|x| x == version))
    }
}
pub struct Tls {
    pub opts: Options,
    /// Which of MODES holds now
    mode: AtomicU8,
    now: RwLock<Loaded>,
    /// Held while the files are read again: whoever began later has the last word, as he may know of something newer.
    reads: Mutex<()>,
    /// Handshakes finished with TLS 1.2 and 1.3.
    pub done: [AtomicU64; 2],
}
/// The settings twice, the second time without secp384r1. The library prefers that group to X25519 and P-256, whatever the
/// order: a client that guessed one of those would have to greet twice. See quick.
type Pair = [Arc<ServerConfig>; 2];
#[derive(Clone)]
struct Loaded {
    config: Pair,
    /// The same for browsers, which are not asked for a certificate.
    web: Pair,
    /// For connections this server opens, to other members of its replica set.
    out: Arc<ClientConfig>,
    check: Arc<dyn ClientCertVerifier>,
    subject: String,
    expires: i64,
    /// Would other members take the certificate that this server shows them, when it is a server to them and when it is a client? Or why not.
    fits: [Result<(), String>; 2],
    /// What ends one day, with when it began and when it ends.
    ends: Vec<(String, i64, i64)>,
    /// What else is worth a word.
    odd: Vec<String>,
    /// The names and keys of authorities that have a list of revoked certificates.
    listed: Vec<Listed>,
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

/// The same for the certificates of other members: all of them, or only those that are for another host name.
#[derive(Debug)]
struct Trusting(Arc<dyn ServerCertVerifier>, bool);
impl ServerCertVerifier for Trusting {
    fn verify_server_cert(&self, c: &CertificateDer, rest: &[CertificateDer], name: &ServerName, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, Error> {
        use rustls::CertificateError::*;
        match self.0.verify_server_cert(c, rest, name, ocsp, now) {
            Err(Error::InvalidCertificate(NotValidForName | NotValidForNameContext { .. })) => Ok(ServerCertVerified::assertion()),
            Err(_) if self.1 => Ok(ServerCertVerified::assertion()),
            r => r,
        }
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
/// The certificates of clients. The first field does all that no authority is needed for.
#[derive(Debug)]
struct Clients(Arc<dyn ClientCertVerifier>, Each<dyn ClientCertVerifier>);
impl ClientCertVerifier for Clients {
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        self.0.root_hint_subjects()
    }
    fn client_auth_mandatory(&self) -> bool {
        self.0.client_auth_mandatory()
    }
    fn verify_client_cert(&self, c: &CertificateDer, rest: &[CertificateDer], now: UnixTime) -> Result<ClientCertVerified, Error> {
        self.1.ask(c, rest, now, true, |v, rest| v.verify_client_cert(c, rest, now))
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
/// The same for those of servers.
#[derive(Debug)]
struct Servers(Arc<WebPkiServerVerifier>, Each<WebPkiServerVerifier>);
impl ServerCertVerifier for Servers {
    fn verify_server_cert(&self, c: &CertificateDer, rest: &[CertificateDer], name: &ServerName, ocsp: &[u8], now: UnixTime) -> Result<ServerCertVerified, Error> {
        self.1.ask(c, rest, now, false, |v, rest| v.verify_server_cert(c, rest, name, ocsp, now))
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
/// How this server encrypts the connections it opens, and whether it does: not with allowTLS.
static OUT: RwLock<Option<Arc<ClientConfig>>> = RwLock::new(None);
static ENCRYPTS: AtomicBool = AtomicBool::new(false);
pub type Line = StreamOwned<ClientConnection, TcpStream>;
/// Encrypts a connection to another member, if the settings say so. The handshake comes with the first message.
pub fn dial(host: &str, sock: TcpStream) -> Result<Result<Line, TcpStream>, String> {
    let Some(c) = OUT.read().unwrap().clone().filter(|_| ENCRYPTS.load(Relaxed)) else { return Ok(Err(sock)) };
    let name = ServerName::try_from(host.to_string()).map_err(|e| format!("{host}: {e}"))?;
    Ok(Ok(StreamOwned::new(ClientConnection::new(c, name).map_err(|e| e.to_string())?, sock)))
}
/// What only the two ends of one encrypted connection know (RFC 9266), by which a sign-in is tied to it.
const BOUND: &[u8] = b"EXPORTER-Channel-Binding";
/// That of a connection to another member. It finishes the handshake for this.
pub fn bound_out(l: &mut Line) -> io::Result<[u8; 32]> {
    while l.conn.is_handshaking() {
        l.conn.complete_io(&mut l.sock)?;
    }
    l.conn.export_keying_material([0; 32], BOUND, None).map_err(io::Error::other)
}
/// What a program that connects to a server asks for.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Asks {
    /// Who may sign the server's certificate; without it, whom this machine trusts
    pub ca: String,
    /// PEM file with the certificate and the private key to show, and what the key is locked with
    pub cert: String,
    pub password: String,
    /// The certificate need not hold, or may be for another host name.
    pub invalid: bool,
    pub hosts: bool,
}
/// How a program encrypts its connection to a server.
pub fn client(o: &Asks) -> Result<Arc<ClientConfig>, String> {
    let provider: Arc<CryptoProvider> = Arc::new(aws_lc_rs::default_provider());
    let roots = if o.ca.is_empty() {
        Roots::system(&system_ca().map_err(|_| "this system has no list of authorities: --tlsCAFile is needed")?, &provider)?
    } else {
        Roots::named(&o.ca, true, &provider)?
    };
    let check: Arc<dyn ServerCertVerifier> = Arc::new(roots.servers(&provider)?);
    let check: Arc<dyn ServerCertVerifier> = if o.invalid || o.hosts { Arc::new(Trusting(check, o.invalid)) } else { check };
    let b = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
        .map_err(|e| e.to_string())?
        .dangerous()
        .with_custom_certificate_verifier(check);
    if o.cert.is_empty() {
        return Ok(Arc::new(b.with_no_client_auth()));
    }
    b.with_client_auth_cert(certs(&o.cert)?, key(&o.cert, &o.password)?).map(Arc::new).map_err(|e| format!("{}: {e}", o.cert))
}
pub fn line(c: Arc<ClientConfig>, host: &str, sock: TcpStream) -> Result<Line, String> {
    let name = ServerName::try_from(host.to_string()).map_err(|e| format!("{host}: {e}"))?;
    Ok(StreamOwned::new(ClientConnection::new(c, name).map_err(|e| e.to_string())?, sock))
}

/// All blocks of a kind in a PEM file. The library passes over what doesn't begin on a line of its own, as when a file without an end of its last
/// line was joined with another one, or an editor has put a mark in front of the first. So each gets its line, and if one is not read all the same
/// that is an error: what it says would go unheard.
fn blocks<T: PemObject>(path: &str, kind: &str) -> Result<Vec<T>, String> {
    let b = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let b = apart(&b);
    let v = T::pem_slice_iter(&b).collect::<Result<Vec<_>, _>>().map_err(|e| format!("{path}: {e}"))?;
    // (the line that begins it can be what is lost)
    let lines = |which: &str| format!("-----{which} {kind}-----").into_bytes();
    let count = |l: Vec<u8>| b.windows(l.len()).filter(|w| *w == l).count();
    let n = count(lines("BEGIN")).max(count(lines("END")));
    if v.len() < n { Err(format!("{path}: only {} of the {n} blocks \"{kind}\" in it can be read", v.len())) } else { Ok(v) }
}
/// The same text with each block on lines of its own.
fn apart(b: &[u8]) -> Vec<u8> {
    const BEGIN: &[u8] = b"-----BEGIN ";
    let mut o = Vec::with_capacity(b.len() + 16);
    for (i, x) in b.iter().enumerate() {
        if i > 0 && b[i..].starts_with(BEGIN) && !matches!(b[i - 1], b'\n' | b'\r') {
            o.push(b'\n');
        }
        o.push(*x);
    }
    o
}
fn certs(path: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let v: Vec<CertificateDer> = blocks(path, "CERTIFICATE")?;
    if v.is_empty() { Err(format!("{path}: no certificate in this file")) } else { Ok(v) }
}
/// The private key in a file.
fn key(path: &str, password: &str) -> Result<PrivateKeyDer<'static>, String> {
    let pem = apart(&std::fs::read(path).map_err(|e| format!("{path}: {e}"))?);
    let e = match PrivateKeyDer::from_pem_slice(&pem) {
        Ok(k) => return Ok(k),
        Err(e) => e,
    };
    if !String::from_utf8_lossy(&pem).contains("ENCRYPTED") {
        return Err(format!("{path}: private key: {e}"));
    }
    if password.is_empty() {
        return Err(format!("{path}: the key is locked: --tlsCertificateKeyFilePassword is needed"));
    }
    unlock(&pem, password).ok_or_else(|| format!("{path}: the password does not open the key"))
}
/// Opens a private key that is locked with a password. The TLS library does not read those, but the one below it does.
fn unlock(pem: &[u8], password: &str) -> Option<PrivateKeyDer<'static>> {
    use aws_lc_sys::*;
    let password = std::ffi::CString::new(password).ok()?;
    let (mut data, mut len) = (std::ptr::null_mut(), 0);
    // SAFETY: every pointer is checked or allowed to be null, and what was made here is freed here. Without a callback the
    // password is read as text that ends with a zero.
    unsafe {
        let file = BIO_new_mem_buf(pem.as_ptr().cast(), pem.len() as _);
        let key = PEM_read_bio_PrivateKey(file, std::ptr::null_mut(), None, password.as_ptr().cast_mut().cast());
        BIO_free(file);
        if key.is_null() {
            return None;
        }
        let mut out = std::mem::zeroed();
        CBB_init(&mut out, 0);
        if EVP_marshal_private_key(&mut out, key) != 1 || CBB_finish(&mut out, &mut data, &mut len) != 1 {
            CBB_cleanup(&mut out);
        }
        EVP_PKEY_free(key);
        if data.is_null() {
            return None;
        }
        let der = std::slice::from_raw_parts(data, len).to_vec();
        OPENSSL_free(data.cast());
        Some(PrivateKeyDer::Pkcs8(der.into()))
    }
}
/// The authorities that this machine trusts.
fn system_ca() -> Result<String, String> {
    let given = std::env::var("SSL_CERT_FILE").ok();
    let places = ["/etc/ssl/certs/ca-certificates.crt", "/etc/pki/tls/certs/ca-bundle.crt", "/etc/ssl/ca-bundle.pem", "/etc/ssl/cert.pem"];
    given.into_iter().chain(places.map(String::from)).find(|p| std::path::Path::new(p).exists()).ok_or("tlsUseSystemCA: this system has no list of authorities".into())
}
/// For connections to services of others, whose certificates come from authorities that this machine trusts.
pub fn outside() -> Result<Arc<ClientConfig>, String> {
    static ONE: std::sync::OnceLock<Result<Arc<ClientConfig>, String>> = std::sync::OnceLock::new();
    ONE.get_or_init(|| {
        let provider = Arc::new(aws_lc_rs::default_provider());
        let roots = Roots::system(&system_ca().map_err(|_| "this system has no list of authorities that it trusts: SSL_CERT_FILE can name one")?, &provider)?;
        // (which looks at each connection whether an authority counts that day)
        let check = Arc::new(roots.servers(&provider)?);
        let c = ClientConfig::builder_with_provider(provider).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
        Ok(Arc::new(c.dangerous().with_custom_certificate_verifier(check).with_no_client_auth()))
    })
    .clone()
}
/// `had`: the authorities that have a list of revoked certificates now. With that, what is there goes on, so files that are out of date or lack
/// something are refused.
fn load(o: &Options, had: Option<&[Listed]>) -> Result<Loaded, String> {
    let (fresh, had) = (had.is_some(), had.unwrap_or_default());
    let provider: Arc<CryptoProvider> = Arc::new(aws_lc_rs::default_provider());
    // (the key in the file may be locked with another one by now)
    let again = |from: &str, k: &str, had: &str| if from.is_empty() || !fresh { Ok(had.to_string()) } else { locked_with(k, from) };
    let password = again(&o.password_from, "--tlsCertificateKeyFilePasswordFile", &o.password)?;
    let member_password = again(&o.member_password_from, "--tlsClusterPasswordFile", &o.member_password)?;
    let chain = certs(&o.cert)?;
    let own = key(&o.cert, &password)?;
    let about = describe(&chain[0]).ok_or_else(|| format!("{}: the certificate cannot be read", o.cert))?;
    in_time(&o.cert, &about)?;
    let mut ends = vec![(format!("the server's certificate in {}", o.cert), about.start, about.end)];
    if !o.member.is_empty() {
        let c = describe(&certs(&o.member)?[0]).ok_or_else(|| format!("{}: the certificate cannot be read", o.member))?;
        in_time(&o.member, &c)?;
        ends.push((format!("the certificate for other members in {}", o.member), c.start, c.end));
    }
    let (shown, shown_key) = if o.member.is_empty() { (chain.clone(), own.clone_key()) } else { (certs(&o.member)?, key(&o.member, &member_password)?) };
    let ca = if !o.member_ca.is_empty() { o.member_ca.clone() } else if !o.ca.is_empty() { o.ca.clone() } else { system_ca()? };
    let mut roots = if o.ca.is_empty() && o.member_ca.is_empty() { Roots::system(&ca, &provider)? } else { Roots::named(&ca, fresh, &provider)? };
    // the certificates of other members are checked against the general one, as they are servers then
    let mut apart = if !o.member_ca.is_empty() && !o.ca.is_empty() { Some(Roots::named(&o.ca, fresh, &provider)?) } else { None };
    let mut crls = vec![];
    if !o.crl.is_empty() {
        let v: Vec<CertificateRevocationListDer> = blocks(&o.crl, "X509 CRL")?;
        if v.is_empty() {
            return Err(format!("{}: no list of revoked certificates in this file", o.crl));
        }
        let now = crate::base::clock::now_ms();
        for (c, about) in newest(v) {
            if let Some(a) = about {
                if fresh && a.end < now {
                    return Err(format!("{}: the list of revoked certificates of {} was to be replaced by {}, and with it nobody who has a certificate of that authority would get in", o.crl, a.name, crate::base::clock::iso(a.end)));
                }
                ends.push((format!("the list of revoked certificates of {} in {}", a.name, o.crl), a.start, a.end));
            }
            crls.push(c);
        }
    }
    // (the library knows best what a list may look like)
    if !crls.is_empty() {
        let old = |e: &dyn std::fmt::Display| if e.to_string().contains("ParseError") { ". Only lists of version 2 can be read here. With openssl ca -gencrl, the setting crl_extensions makes one" } else { "" };
        WebPkiServerVerifier::builder_with_provider(roots.all.clone(), provider.clone()).with_crls(crls.clone()).build().map_err(|e| format!("{}: {e}{}", o.crl, old(&e)))?;
    }
    let crls: Option<Vec<List>> = crls.into_iter().map(List::read).collect();
    let crls = Arc::new(crls.ok_or_else(|| format!("{}: a list of revoked certificates cannot be read", o.crl))?);
    let (mut odd, mut listed) = (vec![], vec![]);
    for r in [Some(&mut roots), apart.as_mut()].into_iter().flatten() {
        if !crls.is_empty() {
            r.see_lists(&crls, &o.crl, !(o.ca.is_empty() && o.member_ca.is_empty()));
            if let Some(who) = r.lost_list(had) {
                return Err(format!("{}: the list of revoked certificates of {who} is missing, which was there before, and without it nobody who has a certificate of that authority would get in", o.crl));
            }
            listed.append(&mut r.with_list());
        }
        odd.append(&mut r.odd);
        ends.append(&mut r.ends);
    }
    let check: Arc<dyn ClientCertVerifier> = Arc::new(roots.clients(&provider, o.optional).map_err(|e| format!("{ca}: {e}"))?);
    let mut versions: Vec<&'static SupportedProtocolVersion> = vec![];
    if !o.is_off("TLS1_3") {
        versions.push(&rustls::version::TLS13);
    }
    if !o.is_off("TLS1_2") {
        versions.push(&rustls::version::TLS12);
    }
    let asked: Arc<dyn ClientCertVerifier> = if o.invalid { Arc::new(Lenient(check.clone())) } else { check.clone() };
    let others: Arc<dyn ServerCertVerifier> = Arc::new(apart.as_ref().unwrap_or(&roots).servers(&provider)?);
    let (now, mine) = (UnixTime::now(), ServerName::try_from("localhost").unwrap());
    let fits = [
        // (the name is for the others to compare)
        Trusting(others.clone(), false).verify_server_cert(&chain[0], &chain[1..], &mine, &[], now).map(|_| ()).map_err(|e| format!("{}: {e}", o.cert)),
        check.verify_client_cert(&shown[0], &shown[1..], now).map(|_| ()).map_err(|e| format!("{}: {e}", if o.member.is_empty() { &o.cert } else { &o.member })),
    ];
    let others: Arc<dyn ServerCertVerifier> = if o.invalid || o.hosts { Arc::new(Trusting(others, o.invalid)) } else { others };
    let out = ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&versions)
        .map_err(|e| format!("--tlsDisabledProtocols: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(others)
        .with_client_auth_cert(shown, shown_key)
        .map_err(|e| format!("{}: {e}", if o.member.is_empty() { &o.cert } else { &o.member }))?;
    let web = ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&versions)
        .map_err(|e| format!("--tlsDisabledProtocols: {e}"))?
        .with_no_client_auth()
        .with_single_cert(chain.clone(), own.clone_key())
        .map_err(|e| format!("{}: {e}", o.cert))?;
    let config = ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&versions)
        .map_err(|e| format!("--tlsDisabledProtocols: {e}"))?
        .with_client_cert_verifier(asked.clone())
        .with_single_cert(chain, own)
        .map_err(|e| format!("{}: {e}", o.cert))?;
    let mut fewer = CryptoProvider::clone(&provider);
    fewer.kx_groups.retain(|g| g.name() != NamedGroup::secp384r1);
    let fewer = Arc::new(fewer);
    // the certificate and the sessions are shared: a client may come back with other groups
    let pair = |full: ServerConfig, asked: Option<Arc<dyn ClientCertVerifier>>| -> Result<Pair, String> {
        let b = ServerConfig::builder_with_provider(fewer.clone()).with_protocol_versions(&versions).map_err(|e| format!("--tlsDisabledProtocols: {e}"))?;
        let b = if let Some(v) = asked { b.with_client_cert_verifier(v) } else { b.with_no_client_auth() };
        let mut c = b.with_cert_resolver(full.cert_resolver.clone());
        (c.session_storage, c.ticketer) = (full.session_storage.clone(), full.ticketer.clone());
        Ok([Arc::new(full), Arc::new(c)])
    };
    Ok(Loaded { config: pair(config, Some(asked))?, web: pair(web, None)?, out: Arc::new(out), check, subject: about.name, expires: about.end, fits, ends, odd, listed })
}
/// Lists of revoked certificates, the newest first, and what they say of themselves: the library takes the first one that is of the right
/// authority. Only the first of each authority and part of its certificates is described.
fn newest(all: Vec<CertificateRevocationListDer<'static>>) -> Vec<(CertificateRevocationListDer<'static>, Option<Cert>)> {
    let mut v: Vec<_> = all.into_iter().map(|c| (issued(&c), c)).collect();
    // (of two that were made in the same second, the one that was added later. One whose time has not come doesn't hide one that counts today)
    v.reverse();
    let now = crate::base::clock::now_ms();
    v.sort_by_key(|(a, _)| std::cmp::Reverse(a.as_ref().map_or((false, i64::MIN, 0), |a| (a.start <= now, a.start, a.end))));
    let mut seen = std::collections::HashSet::new();
    let mut one = |a: Cert, c: &CertificateRevocationListDer| seen.insert((a.name.clone(), authorities::kind_of(c))).then_some(a);
    v.into_iter().map(|(a, c)| (a.and_then(|a| one(a, &c)), c)).map(|(a, c)| (c, a)).collect()
}
/// Whose list this is, when it was made and when the next one was to come.
fn issued(list: &[u8]) -> Option<Cert> {
    let (_, list, _) = der(list)?;
    let (_, mut p, _) = der(list)?;
    if p.first() == Some(&2) {
        p = der(p)?.2; // the version
    }
    let (_, _, p) = der(p)?;
    let (_, issuer, p) = der(p)?;
    let (tag, start, p) = der(p)?;
    let start = moment(tag, start)?;
    let (tag, end, _) = der(p)?;
    Some(Cert { name: name(issuer)?, start, end: if matches!(tag, 0x17 | 0x18) { moment(tag, end)? } else { i64::MAX }, roles: vec![] })
}
fn in_time(path: &str, c: &Cert) -> Result<(), String> {
    let now = crate::base::clock::now_ms();
    if now < c.start || now > c.end { Err(format!("{path}: the certificate {}", if now > c.end { "has expired" } else { "does not count yet" })) } else { Ok(()) }
}
impl Tls {
    /// None when connections are not to be encrypted.
    pub fn new(opts: Options) -> Result<Option<Tls>, String> {
        for (k, l) in [("--tlsDisabledProtocols", &opts.off), ("--tlsLogVersions", &opts.log)] {
            let l = l.as_deref().unwrap_or("");
            if let Some(x) = l.split(',').find(|x| !l.is_empty() && !(l == "none" && k == "--tlsDisabledProtocols") && !VERSIONS.contains(x)) {
                return Err(format!("{k} does not know '{x}'; use {}", VERSIONS.join(", ")));
            }
        }
        let files = [&opts.cert, &opts.ca, &opts.crl, &opts.member, &opts.member_ca];
        match &opts.mode[..] {
            "" if opts == Options::default() => return Ok(None),
            "" => return Err("--tlsMode is required when a certificate or anything else about encrypted connections is given: without it none are encrypted".into()),
            "disabled" => {
                for f in files.into_iter().filter(|f| !f.is_empty()) {
                    std::fs::File::open(f).map_err(|e| format!("{f}: {e}"))?;
                }
                return Ok(None);
            }
            _ => {}
        }
        if opts.cert.is_empty() {
            return Err("--tlsMode needs --tlsCertificateKeyFile".into());
        }
        if opts.ca.is_empty() && !crate::commands::params::on("tlsUseSystemCA") {
            return Err("--tlsMode needs --tlsCAFile: without it there is nothing to check clients' certificates against".into());
        }
        for f in [&opts.cert, &opts.member].into_iter().filter(|f| !f.is_empty()) {
            look_at(f, "a private key");
        }
        let now = RwLock::new(load(&opts, None)?);
        *OUT.write().unwrap() = Some(now.read().unwrap().out.clone());
        let mode = AtomicU8::new(MODES.iter().position(|m| *m == opts.mode).unwrap_or(0) as u8);
        ENCRYPTS.store(mode.load(Relaxed) > 1, Relaxed);
        Ok(Some(Tls { opts, mode, now, reads: Mutex::new(()), done: Default::default() }))
    }
    /// Says in the log what ends soon: nothing else tells of it before connections fail.
    pub fn warn(&self) {
        self.now.read().unwrap().odd.iter().for_each(|m| crate::base::report::say('W', "NETWORK", m));
        let now = crate::base::clock::now_ms();
        let most = crate::commands::params::int("tlsX509ExpirationWarningThresholdDays").max(0) * 86_400_000;
        for (what, start, end) in &self.now.read().unwrap().ends {
            // (what never lasts long is replaced late, too)
            if end - now < most.min((end - start) / 4) {
                let when = if *end < now { "has ended, so it lets nobody in any more" } else { "ends soon, and from then on it lets nobody in" };
                crate::base::report::say('W', "NETWORK", &format!("{what} {when}: {}. Replace the file, then run rotateCertificates", crate::base::clock::iso(*end)));
            }
        }
    }
    /// Why the other servers of its set or cluster would turn this one away, if they have the same files.
    pub fn misfit(&self) -> Option<String> {
        self.now.read().unwrap().fits.iter().find_map(|f| f.as_ref().err().cloned()).filter(|_| !self.opts.invalid)
    }
    /// Reads the files again, for new connections. Keeps what it has when they do not hold. `others`: there are other servers that this one
    /// belongs together with.
    pub fn reload(&self, others: bool) -> Result<(), String> {
        let _one = self.reads.lock().unwrap_or_else(|e| e.into_inner());
        let had = self.now.read().unwrap().listed.clone();
        let l = load(&self.opts, Some(&had))?;
        if others && !self.opts.invalid {
            let had = self.now.read().unwrap().fits.clone();
            if let Some(why) = l.fits.iter().zip(&had).find_map(|(new, old)| new.as_ref().err().filter(|_| old.is_ok())) {
                return Err(format!("the other servers would refuse this certificate: {why}"));
            }
        }
        *OUT.write().unwrap() = Some(l.out.clone());
        *self.now.write().unwrap() = l;
        self.warn();
        Ok(())
    }
    /// The server certificate's name and when it ends, in milliseconds since 1970.
    pub fn about(&self) -> (String, i64) {
        let n = self.now.read().unwrap();
        (n.subject.clone(), n.expires)
    }
    /// The place of the current mode in MODES.
    pub fn mode(&self) -> usize {
        self.mode.load(Relaxed) as usize
    }
    pub fn set_mode(&self, m: usize) {
        self.mode.store(m as u8, Relaxed);
        ENCRYPTS.store(m > 1, Relaxed);
    }
    /// Would a member of the server's own cluster have this name? They share its organization, unit and domain.
    pub fn is_member(&self, name: &str) -> bool {
        let part = |n: &str| -> Vec<String> { parts(n).into_iter().filter(|p| ["O=", "OU=", "DC="].iter().any(|k| p.starts_with(k))).collect() };
        let (own, theirs) = (part(&self.now.read().unwrap().subject), part(name));
        !own.is_empty() && own.iter().all(|p| theirs.contains(p))
    }
}

/// What the handshake has told of a client.
pub struct Met {
    pub cert: Option<Box<Cert>>,
    pub bound: Option<[u8; 32]>,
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
    /// `first`: what has arrived so far, which take still has to get.
    pub fn new(t: &Tls, first: &[u8]) -> io::Result<Secure> {
        Secure::with(t, first, |l| &l.config)
    }
    /// For a browser, which needs no certificate of its own.
    pub fn web(t: &Tls, first: &[u8]) -> io::Result<Secure> {
        Secure::with(t, first, |l| &l.web)
    }
    fn with(t: &Tls, first: &[u8], which: fn(&Loaded) -> &Pair) -> io::Result<Secure> {
        let n = t.now.read().unwrap().clone();
        let [full, fewer] = which(&n);
        let mut conn = ServerConnection::new(if quick(full, first) { fewer } else { full }.clone()).map_err(io::Error::other)?;
        conn.set_buffer_limit(Some(CHUNK));
        Ok(Secure { conn, check: n.check, ready: false })
    }
    /// Takes in what came from the socket and adds what it says to `out`. Says once, when the
    /// handshake is over, who the client is.
    pub fn take(&mut self, sock: &TcpStream, mut p: &[u8], t: &Tls, out: &mut Vec<u8>) -> io::Result<Option<Met>> {
        while !p.is_empty() {
            if self.conn.read_tls(&mut p)? == 0 {
                // the client has said that nothing more comes, but went on
                return Err(io::ErrorKind::InvalidData.into());
            }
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
        let v = (self.conn.protocol_version() == Some(ProtocolVersion::TLSv1_3)) as usize;
        t.done[v].fetch_add(1, Relaxed);
        if t.opts.log.as_ref().is_some_and(|l| l.split(',').any(|x| x == VERSIONS[v + 2])) {
            let from = sock.peer_addr().map_or("a client that has left".into(), |a| a.to_string());
            crate::base::report::say('I', "NETWORK", &format!("connection from {from} uses {}", VERSIONS[v + 2]));
        }
        let bound = self.conn.export_keying_material([0; 32], BOUND, None).ok();
        let Some([me, rest @ ..]) = self.conn.peer_certificates() else { return Ok(Some(Met { cert: None, bound })) };
        // One that was let in without holding is no proof of anything. And who takes up an earlier session shows no certificate again: that
        // one was checked then, and may have run out or been revoked since.
        let again = self.conn.handshake_kind() == Some(HandshakeKind::Resumed);
        let holds = !(t.opts.invalid || again) || self.check.verify_client_cert(me, rest, UnixTime::now()).is_ok();
        if !holds && !t.opts.invalid {
            return Err(io::Error::other("the client's certificate does not hold any more"));
        }
        Ok(Some(Met { cert: describe(me).filter(|_| holds).map(Box::new), bound }))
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
    /// The two are still greeting each other, which takes a thousand times as long as a small command.
    pub fn greets(&self) -> bool {
        !self.ready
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
/// Does the client like X25519 or P-256 better than secp384r1? No when it cannot be told: the greeting is broken, or not all
/// here. Groups that TLS 1.2 lacks do not count: they are post-quantum, which both settings prefer, and may come to nothing.
fn quick(full: &ServerConfig, mut first: &[u8]) -> bool {
    let mut a = Acceptor::default();
    let Ok(Ok(Some(a))) = a.read_tls(&mut first).map(|_| a.accept()) else { return false };
    let known = |n: &&NamedGroup| full.crypto_provider().kx_groups.iter().any(|g| g.name() == **n && g.usable_for_version(ProtocolVersion::TLSv1_2));
    a.client_hello().named_groups().and_then(|l| l.iter().find(known)).is_some_and(|g| *g != NamedGroup::secp384r1)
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
/// An object's number as text. One that is not written as it has to be, or is too large, gives its bytes: it must not pass for another.
fn oid(p: &[u8]) -> String {
    let raw = || format!("#{}", p.iter().map(|b| format!("{b:02X}")).collect::<String>());
    let mut parts = vec![];
    let (mut x, mut first) = (0u128, true);
    for &b in p {
        if first && b == 0x80 || x >> 121 != 0 {
            return raw();
        }
        x = x << 7 | (b & 0x7F) as u128;
        first = b & 0x80 == 0;
        if first {
            parts.push(x);
            x = 0;
        }
    }
    if !first {
        return raw();
    }
    if let Some(f) = parts.first().copied() {
        let a = (f / 40).min(2);
        parts.splice(..1, [a, f - a * 40]);
    }
    parts.iter().map(u128::to_string).collect::<Vec<_>>().join(".")
}
/// A text. None: it is none, or not written as it has to be, and two that differ must not become the same.
fn text(tag: u8, v: &[u8]) -> Option<String> {
    match tag {
        0x0C | 0x12 | 0x13 | 0x16 | 0x1A => std::str::from_utf8(v).ok().map(String::from),
        0x14 => Some(v.iter().map(|&b| b as char).collect()),
        0x1E if v.len() % 2 == 0 => String::from_utf16(&v.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect::<Vec<_>>()).ok(),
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
/// The parts of a name written like that, without the spaces around them.
fn parts(name: &str) -> Vec<String> {
    let (mut v, mut quoted) = (vec![String::new()], false);
    for c in name.chars() {
        match c {
            ',' if !quoted => v.push(String::new()),
            _ => v.last_mut().unwrap().push(c),
        }
        quoted = c == '\\' && !quoted;
    }
    v.iter().map(|p| p.trim().to_string()).collect()
}
/// What counts of a certificate.
#[derive(Clone)]
pub struct Cert {
    pub name: String,
    /// When it counts, in milliseconds since 1970
    start: i64,
    end: i64,
    /// The roles that the authority has written into it: (name, database)
    pub roles: Vec<(String, String)>,
}
/// Where MongoDB looks for roles: 1.3.6.1.4.1.34601.2.1.1
const ROLES: &str = "1.3.6.1.4.1.34601.2.1.1";
fn describe(cert: &[u8]) -> Option<Cert> {
    let (_, cert, _) = der(cert)?;
    let (_, mut p, _) = der(cert)?;
    if p.first() == Some(&0xA0) {
        p = der(p)?.2; // the version
    }
    let mut parts = [&[][..]; 6]; // serial number, algorithm, issuer, validity, subject, key
    for x in &mut parts {
        (_, *x, p) = der(p)?;
    }
    let (tag, start, rest) = der(parts[3])?;
    let start = moment(tag, start)?;
    let (tag, end, _) = der(rest)?;
    let mut c = Cert { name: name(parts[4])?, start, end: moment(tag, end)?, roles: vec![] };
    while !p.is_empty() {
        let (tag, x, rest) = der(p)?;
        p = rest;
        if tag == 0xA3 {
            c.roles = roles(der(x)?.1)?;
        }
    }
    Some(c)
}
/// The roles in a certificate's extensions: a set of pairs of texts.
fn roles(mut all: &[u8]) -> Option<Vec<(String, String)>> {
    let mut v = vec![];
    while !all.is_empty() {
        let (_, one, rest) = der(all)?;
        all = rest;
        let (_, id, mut value) = der(one)?;
        if oid(id) != ROLES {
            continue;
        }
        if value.first() == Some(&1) {
            value = der(value)?.2; // whether it is critical
        }
        let mut set = der(der(value)?.1)?.1;
        while !set.is_empty() {
            let (_, pair, rest) = der(set)?;
            set = rest;
            let (a, role, more) = der(pair)?;
            let (b, db, _) = der(more)?;
            v.push((text(a, role)?, text(b, db)?));
        }
    }
    Some(v)
}
/// A time in a certificate, in milliseconds since 1970.
fn moment(tag: u8, t: &[u8]) -> Option<i64> {
    let digits: Vec<i64> = t.iter().filter(|b| b.is_ascii_digit()).map(|b| (b - b'0') as i64).collect();
    let (year, rest) = digits.split_at_checked(if tag == 0x17 { 2 } else { 4 })?;
    let year = year.iter().fold(0, |a, b| a * 10 + b);
    let year = if tag != 0x17 { year } else if year < 50 { year + 2000 } else { year + 1900 };
    let two = |i: usize| Some(rest.get(i * 2)? * 10 + rest.get(i * 2 + 1)?);
    let days = crate::types::date::days(year, two(0)?, two(1)?);
    Some((((days * 24 + two(2)?) * 60 + two(3)?) * 60 + two(4)?) * 1000)
}

//! What a program needs to talk to a server: the options and addresses that say where it is and who asks, and a connection that
//! signs in, finds the primary of a replica set, and comes back after it was lost. `kalkidb shell` is made on it.
use crate::base::err::*;
use crate::base::flags::is_on;
use crate::commands::auth::{self, Mech};
use crate::network::peer::{Peer, host_port};
use crate::network::tls;
use crate::types::bson::*;
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

/// The options that `Options::take` knows, for the help of programs.
pub const USAGE: &str = "  --host <host>      the server (default: localhost), or <set>/<host:port>,<host:port> for a replica set
  --port <n>         its port (default: 27017)
  -u, --username <name>
  -p, --password [<text>]             asked for when it is left out. Others on the machine can see what stands on a command line, so
                     KALKIDB_PASSWORD in the environment, or --passwordFile <file>, are better places for scripts
  --authenticationDatabase <name>     where the user was made (default: admin)
  --authenticationMechanism <name>    SCRAM-SHA-256, SCRAM-SHA-1 or MONGODB-X509 (default: the best that the user has)
  --tls              encrypt the connection
  --tlsCAFile <file>                  who may have signed the server's certificate (default: whom this machine trusts)
  --tlsCertificateKeyFile <file>      a certificate and private key of your own (PEM)
  --tlsCertificateKeyFilePassword <text>
  --tlsAllowInvalidHostnames, --tlsAllowInvalidCertificates
  KALKIDB_URI in the environment is the address when none is given";

#[derive(Clone, Debug)]
pub struct Options {
    /// host:port, one or several members of a set
    pub hosts: Vec<String>,
    /// The name of the replica set. With it, or with several hosts, the primary is looked for.
    pub set: Option<String>,
    /// Talk to this very server, whatever it is.
    pub direct: Option<bool>,
    /// The database that the address names
    pub db: Option<String>,
    pub user: Option<String>,
    pub password: Option<String>,
    /// --password stands there without one.
    pub ask: bool,
    pub source: Option<String>,
    pub mech: Option<String>,
    pub tls: bool,
    /// What was said about that, if anything was.
    encrypts: Option<bool>,
    pub cert: tls::Asks,
    /// How long to wait for a connection, and for a set to have a primary
    pub patience: Duration,
    pub wait: Duration,
    /// What the server lists the connection as
    pub app: String,
    /// From the address: readPreference, readConcernLevel, and w, journal and wtimeoutMS as a write concern
    pub read: Option<String>,
    pub level: Option<String>,
    pub concern: Option<Vec<u8>>,
    /// Was a host given, by an option or an address?
    placed: bool,
    port: Option<u16>,
}
impl Default for Options {
    fn default() -> Options {
        Options {
            hosts: vec!["localhost".into()],
            set: None,
            direct: None,
            db: None,
            user: None,
            password: None,
            ask: false,
            source: None,
            mech: None,
            tls: false,
            encrypts: None,
            cert: Default::default(),
            patience: Duration::from_secs(10),
            wait: Duration::from_secs(30),
            app: "kalkidb".into(),
            read: None,
            level: None,
            concern: None,
            placed: false,
            port: None,
        }
    }
}
/// %41 and the like. None: it is not text.
fn plain(s: &str) -> Option<String> {
    let (b, mut o, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        if b[i] == b'%' {
            o.push(u8::from_str_radix(s.get(i + 1..i + 3).filter(|h| h.bytes().all(|c| c.is_ascii_hexdigit()))?, 16).ok()?);
            i += 3;
        } else {
            o.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(o).ok()
}
fn flag(k: &str, v: &str) -> Result<bool, String> {
    match v {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(format!("{k} in the address has to be true or false")),
    }
}
/// What is said of an address whose password seems to have a ? in it, in place of what stands there.
const UNESCAPED: &str = "the address has an @ after a ?. In a user name and a password, ? is written as %3F, / as %2F and @ as %40";
/// A part of an address with its %25 and the like read.
fn unescaped(s: &str, what: &str) -> Result<String, String> {
    plain(s).ok_or(format!("the {what} in the address is not escaped properly: a % is written as %25"))
}
impl Options {
    /// Takes the options about the connection out of `args` and leaves the others there, in their order. An address that starts with
    /// mongodb:// is one of them wherever it stands; other forms have to be handed to `address`.
    pub fn take(args: &mut Vec<String>) -> Result<Options, String> {
        let mut o = Options::default();
        let (mut left, mut seen) = (vec![], None);
        let mut it = std::mem::take(args).into_iter().peekable();
        let (mut host, mut own, mut encrypts) = (None, Options::default(), None);
        while let Some(a) = it.next() {
            if a.starts_with("mongodb://") || a.starts_with("mongodb+srv://") {
                if seen.replace(a).is_some() {
                    return Err("two addresses are given".into());
                }
                continue;
            }
            let (k, v) = match a.split_once('=') {
                Some((k, v)) if k.starts_with("--") => (k, Some(v.to_string())),
                _ => (&a[..], None),
            };
            let mut val = || v.clone().or_else(|| it.next()).ok_or(format!("{k} needs a value"));
            match k {
                "--host" => host = Some(val()?),
                "--port" => own.port = Some(val()?.parse().ok().filter(|n| *n > 0).ok_or("--port needs a number up to 65535")?),
                "--username" | "-u" => own.user = Some(val()?),
                "--password" | "-p" => {
                    own.password = v.clone().or_else(|| it.next_if(|n| !n.starts_with('-') && !n.starts_with("mongodb://")));
                    own.ask = own.password.is_none();
                }
                "--passwordFile" => {
                    let f = val()?;
                    own.password = Some(std::fs::read_to_string(&f).map_err(|e| format!("--passwordFile {f}: {e}"))?.trim_end_matches(['\r', '\n']).into());
                }
                "--authenticationDatabase" => own.source = Some(val()?),
                "--authenticationMechanism" => own.mech = Some(val()?),
                "--tls" | "--ssl" => encrypts = Some(is_on(k, v.as_deref())?),
                "--tlsCAFile" => own.cert.ca = val()?,
                "--tlsCertificateKeyFile" => own.cert.cert = val()?,
                "--tlsCertificateKeyFilePassword" => own.cert.password = val()?,
                "--tlsAllowInvalidCertificates" => own.cert.invalid = is_on(k, v.as_deref())?,
                "--tlsAllowInvalidHostnames" => own.cert.hosts = is_on(k, v.as_deref())?,
                _ => left.push(a),
            }
        }
        if let Some(a) = seen {
            o.address(&a)?;
        }
        o.port = own.port;
        if let Some(h) = host {
            if o.placed {
                return Err("--host and an address can't be given together".into());
            }
            o.placed = true;
            let (set, list) = h.split_once('/').map_or((None, &h[..]), |(s, l)| (Some(s.to_string()), l));
            o.set = set;
            o.hosts = list.split(',').map(String::from).collect();
        }
        // what stands on its own counts more than what an address says
        macro_rules! over { ($($f:ident),*) => { $(if own.$f.is_some() { o.$f = own.$f; })* } }
        over!(user, password, source, mech);
        o.ask = own.ask;
        o.encrypts = encrypts.or(o.encrypts);
        for (to, from) in [(&mut o.cert.ca, own.cert.ca), (&mut o.cert.cert, own.cert.cert), (&mut o.cert.password, own.cert.password)] {
            if !from.is_empty() {
                *to = from;
            }
        }
        o.cert.invalid |= own.cert.invalid;
        o.cert.hosts |= own.cert.hosts;
        *args = left;
        Ok(o)
    }
    /// Whoever says how a server is to prove who it is wants an encrypted connection, wherever that is said.
    fn settle(&mut self) -> Result<(), String> {
        let asked = self.cert != Default::default();
        if asked && self.encrypts == Some(false) {
            return Err("tls=false goes with no other setting for encrypted connections".into());
        }
        self.tls = self.encrypts.unwrap_or(asked);
        Ok(())
    }
    /// Reads an address: mongodb://.., or as mongosh also takes it: shop, localhost:27018, localhost/shop.
    pub fn address(&mut self, a: &str) -> Result<(), String> {
        if a.starts_with("mongodb+srv://") {
            return Err("addresses with mongodb+srv:// can't be used yet: they need a look into the DNS. Use mongodb:// with the names of the servers".into());
        }
        let Some(rest) = a.strip_prefix("mongodb://") else {
            return self.short_address(a);
        };
        if self.placed {
            return Err("two addresses are given".into());
        }
        let (rest, opts) = rest.split_once('?').unwrap_or((rest, ""));
        // a password with a ? ends where the options would begin: say so, and not what it is
        let port = rest.split('/').next().and_then(|h| h.rsplit_once(':')).is_none_or(|(_, p)| p.ends_with(']') || p.parse::<u16>().is_ok());
        if opts.contains('@') && !rest.contains('@') && (!port || opts.split('&').any(|o| o.split('=').next().is_some_and(|k| k.contains('@')))) {
            return Err(UNESCAPED.into());
        }
        // a password that is not escaped can hold an @
        let (who, rest) = rest.rsplit_once('@').map_or((None, rest), |(w, r)| (Some(w), r));
        let (hosts, db) = rest.split_once('/').unwrap_or((rest, ""));
        if let Some(w) = who {
            let (u, p) = w.split_once(':').map_or((w, None), |(u, p)| (u, Some(p)));
            self.user = Some(unescaped(u, "user name")?).filter(|u| !u.is_empty());
            self.password = p.map(|p| unescaped(p, "password")).transpose()?.filter(|p| !p.is_empty());
        }
        if hosts.is_empty() || hosts.split(',').any(str::is_empty) {
            return Err("the address names no host".into());
        }
        if hosts.contains("%2F") || hosts.contains("%2f") {
            return Err("sockets in the file system can't be used: give a host and a port".into());
        }
        (self.hosts, self.placed) = (hosts.split(',').map(String::from).collect(), true);
        self.db = Some(unescaped(db, "database")?).filter(|d| !d.is_empty());
        self.address_options(opts)?;
        if self.source.is_none() {
            // as MongoDB's drivers read it
            self.source = self.db.clone();
        }
        Ok(())
    }
    /// An address without mongodb://.
    fn short_address(&mut self, a: &str) -> Result<(), String> {
        let (host, db) = match a.split_once('/') {
            Some((h, d)) => (h, d),
            None if a.contains([':', '.']) => (a, ""),
            None => ("", a),
        };
        if !host.is_empty() {
            if self.placed {
                return Err("two addresses are given".into());
            }
            (self.hosts, self.placed) = (vec![host.into()], true);
        }
        if !db.is_empty() {
            self.db = Some(db.into());
        }
        Ok(())
    }
    /// What follows the ? of an address.
    fn address_options(&mut self, opts: &str) -> Result<(), String> {
        let mut concern: Vec<(String, V<'static>)> = vec![];
        for kv in opts.split('&').filter(|x| !x.is_empty()) {
            let (k, v) = kv.split_once('=').ok_or_else(|| if opts.contains('@') { UNESCAPED.into() } else { format!("{kv} in the address has no value") })?;
            let v = unescaped(v, k)?;
            let ms = || v.parse().ok().filter(|n| *n > 0).map(Duration::from_millis).ok_or(format!("{k} in the address has to be a number"));
            // upper and lower case are the same here
            match &k.to_ascii_lowercase()[..] {
                "authsource" => self.source = Some(v),
                "authmechanism" => self.mech = Some(v),
                "replicaset" => self.set = Some(v),
                "directconnection" => self.direct = Some(flag(k, &v)?),
                "tls" | "ssl" => self.encrypts = Some(flag(k, &v)?),
                "tlscafile" => self.cert.ca = v,
                "tlscertificatekeyfile" => self.cert.cert = v,
                "tlscertificatekeyfilepassword" => self.cert.password = v,
                "tlsinsecure" | "tlsallowinvalidcertificates" => self.cert.invalid = flag(k, &v)?,
                "tlsallowinvalidhostnames" => self.cert.hosts = flag(k, &v)?,
                "connecttimeoutms" => self.patience = ms()?,
                "serverselectiontimeoutms" => self.wait = ms()?,
                "appname" => self.app = v,
                "readpreference" => {
                    if !["primary", "primaryPreferred", "secondary", "secondaryPreferred", "nearest"].contains(&&v[..]) {
                        return Err(format!("readPreference in the address can't be {v}"));
                    }
                    self.read = Some(v)
                }
                "readconcernlevel" => self.level = Some(v),
                "w" => concern.push(("w".into(), v.parse().map_or_else(|_| V::str(&v), V::i32))),
                "journal" => concern.push(("j".into(), V::bool(flag(k, &v)?))),
                "wtimeoutms" => concern.push(("wtimeout".into(), V::int(ms()?.as_millis() as i64))),
                // what only matters to drivers, which keep many connections and repeat things on their own
                "retrywrites"
                | "retryreads"
                | "maxpoolsize"
                | "minpoolsize"
                | "maxidletimems"
                | "maxconnecting"
                | "waitqueuetimeoutms"
                | "sockettimeoutms"
                | "compressors"
                | "zlibcompressionlevel"
                | "heartbeatfrequencyms"
                | "localthresholdms"
                | "loadbalanced"
                | "uuidrepresentation"
                | "readpreferencetags"
                | "maxstalenessseconds"
                | "servermonitoringmode"
                | "timeoutms" => {}
                _ if opts.contains('@') => return Err(UNESCAPED.into()), // (it may be a part of the password)
                _ => return Err(format!("{k} in the address is not an option that is known")),
            }
        }
        if !concern.is_empty() {
            self.concern = Some(doc(|o| concern.iter().for_each(|(k, v)| o.raw(v.t, k.as_bytes(), &v.b))));
        }
        Ok(())
    }
    /// Once all is given: looks into the environment, puts ports to the hosts and sees whether it fits together.
    pub fn done(&mut self) -> Result<(), String> {
        self.done_in(&|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
    }
    fn done_in(&mut self, env: &dyn Fn(&str) -> Option<String>) -> Result<(), String> {
        if !self.placed
            && let Some(a) = env("KALKIDB_URI")
        {
            // the command line counts more
            let mut o = Options::default();
            o.address(&a).map_err(|e| format!("KALKIDB_URI: {e}"))?;
            let was = std::mem::replace(self, o);
            macro_rules! over { ($($f:ident),*) => { $(if was.$f.is_some() { self.$f = was.$f; })* } }
            over!(db, user, password, source, mech, port);
            (self.ask, self.encrypts) = (was.ask, was.encrypts.or(self.encrypts));
            if was.cert != Default::default() {
                self.cert = was.cert;
            }
        }
        self.settle()?;
        for h in &mut self.hosts {
            // an IPv6 address on its own
            if h.matches(':').count() > 1 && !h.starts_with('[') {
                *h = format!("[{h}]");
            }
            let (n, p) = host_port(h).map_err(|e| e.msg)?;
            let has_port = h.rsplit_once(':').is_some_and(|(_, p)| !p.ends_with(']'));
            if has_port && self.port.is_some_and(|x| x != p) {
                return Err("--port doesn't go with an address that has a port of its own".into());
            }
            *h = name(&n, self.port.unwrap_or(p));
        }
        if self.user.is_some() && self.password.is_none() && !self.ask {
            self.password = env("KALKIDB_PASSWORD");
        }
        if self.direct == Some(true) && self.hosts.len() > 1 {
            return Err("directConnection goes with one host only".into());
        }
        if let Some(m) = &self.mech
            && !auth::WAYS.contains(&&m[..])
        {
            return Err(format!("{m} is not a way to sign in; use {}", auth::WAYS.join(", ")));
        }
        Ok(())
    }
    /// Is there a user whose password is not known yet?
    pub fn needs_password(&self) -> bool {
        self.user.is_some() && self.password.is_none() && self.mech.as_deref() != Some(auth::X509)
    }
    /// Is the primary of a set looked for?
    fn follows(&self) -> bool {
        self.direct.map_or(self.set.is_some() || self.hosts.len() > 1, |d| !d)
    }
    /// The address without the password, to be shown.
    pub fn shown(&self) -> String {
        let who = self.user.as_ref().map_or(String::new(), |u| format!("{u}@"));
        let more: Vec<String> = [self.set.as_ref().map(|s| format!("replicaSet={s}")), self.tls.then(|| "tls=true".into())].into_iter().flatten().collect();
        format!("mongodb://{who}{}/{}{}", self.hosts.join(","), self.db.as_deref().unwrap_or(""), if more.is_empty() { String::new() } else { format!("?{}", more.join("&")) })
    }
}
/// A host and its port in one.
fn name(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

/// A user who has signed in, to do it again on the next connection.
#[derive(Clone)]
struct Login {
    user: String,
    db: String,
    password: String,
    mech: Option<String>,
}
pub struct Client {
    pub opts: Options,
    /// The connection, unless it was lost.
    peer: Option<Peer>,
    /// The server it is with
    pub host: String,
    /// What that server says about itself
    pub hello: Vec<u8>,
    login: Option<Login>,
    /// Is it worth waiting on? While a command runs this is asked all the time.
    pub go: fn() -> bool,
}
/// How long to try while not one server of a set can be reached
const NO_ONE: Duration = Duration::from_secs(3);
/// A command may take as long as it likes.
const FOREVER: Duration = Duration::from_secs(365 * 86_400);
fn lost<T>(msg: impl Into<String>) -> Res<T> {
    err(HOST_UNREACHABLE, msg)
}
impl Client {
    /// Connects and signs in. The options have to be `done`.
    pub fn connect(opts: Options) -> Res<Client> {
        let login = match (&opts.user, &opts.password) {
            (Some(u), p) => {
                let x509 = opts.mech.as_deref() == Some(auth::X509);
                let db = if x509 { "$external".into() } else { opts.source.clone().unwrap_or("admin".into()) };
                Some(Login { user: u.clone(), db, password: p.clone().unwrap_or_default(), mech: opts.mech.clone() })
            }
            (None, _) if opts.mech.as_deref() == Some(auth::X509) => Some(Login { user: String::new(), db: "$external".into(), password: String::new(), mech: opts.mech.clone() }),
            _ => None,
        };
        let mut c = Client { opts, peer: None, host: String::new(), hello: vec![], login, go: || true };
        c.open()?;
        Ok(c)
    }
    /// Sends a command to a database and gives back the whole answer, also when that says "ok: 0". An error means that there is none:
    /// the server can't be reached, or the connection was lost. The next command tries to connect again.
    pub fn run(&mut self, db: &str, cmd: &[u8]) -> Res<Vec<u8>> {
        if self.peer.as_mut().is_none_or(|p| !p.quiet()) {
            self.open()?;
        }
        let r = self.send(db, cmd)?;
        // another member is the primary now, and this one has done nothing
        if self.opts.follows() && !opt_bool(&r, "ok", true) && matches!(opt_int(&r, "code", 0), 10107 | 13435) {
            self.open()?;
            return self.send(db, cmd);
        }
        Ok(r)
    }
    fn send(&mut self, db: &str, cmd: &[u8]) -> Res<Vec<u8>> {
        let secondary = !self.opts.follows() && opt_bool(&self.hello, "secondary", false);
        let body = doc(|o| {
            iter(cmd).filter(|e| e.key != b"$db").for_each(|e| o.el(&e));
            o.str("$db", db);
            // a secondary that was asked for by name is meant to answer
            let read = self.opts.read.as_deref().or(secondary.then_some("primaryPreferred"));
            if let Some(m) = read.filter(|m| *m != "primary" && get(cmd, b"$readPreference").is_none() && get(cmd, b"startTransaction").is_none() && get(cmd, b"autocommit").is_none()) {
                o.doc("$readPreference", &doc(|o| o.str("mode", m)));
            }
        });
        let Some(p) = &mut self.peer else { return lost("not connected") };
        let r = p.send(&body, &[], FOREVER).and_then(|_| p.recv(Instant::now() + FOREVER, &self.go));
        if let Err(e) = &r {
            self.peer = None;
            return lost(format!("the connection to {} was lost: {}", self.host, e.msg));
        }
        r
    }
    /// Signs in as another user.
    pub fn sign_in(&mut self, user: &str, db: &str, password: &str, mech: Option<String>) -> Res<()> {
        // on a new connection: a server doesn't take a second user on one
        let l = Login { user: user.into(), db: db.into(), password: password.into(), mech };
        let was = (self.login.replace(l), self.peer.take());
        self.open().inspect_err(|_| (self.login, self.peer) = was)
    }
    /// The user is not to be signed in again.
    pub fn forget(&mut self) {
        self.login = None;
    }
    fn greeting(&self, l: Option<&Login>) -> Vec<u8> {
        doc(|o| {
            o.i32("hello", 1);
            if let Some(l) = l.filter(|l| l.mech.is_none()) {
                o.str("saslSupportedMechs", &format!("{}.{}", l.db, l.user));
            }
            if self.peer.is_none() {
                o.doc(
                    "client",
                    &doc(|o| {
                        o.doc("application", &doc(|o| o.str("name", &self.opts.app.chars().take(32).collect::<String>())));
                        o.doc(
                            "driver",
                            &doc(|o| {
                                o.str("name", "kalkidb");
                                o.str("version", env!("CARGO_PKG_VERSION"));
                            }),
                        );
                        o.doc("os", &doc(|o| o.str("type", std::env::consts::OS)));
                    }),
                );
            }
            o.str("$db", "admin");
        })
    }
    /// Connects to one server, without signing in. Gives the connection and what the server says about itself.
    fn dial(&self, host: &str) -> Res<(Peer, Vec<u8>)> {
        let (h, p) = host_port(host)?;
        let most = self.opts.patience;
        let config = if self.opts.tls { Some(tls::client(&self.opts.cert).or_else(lost)?) } else { None };
        let mut last = format!("no address for {h}");
        for a in (&h[..], p).to_socket_addrs().or_else(|e| lost(format!("can't connect to {host}: {e}")))? {
            let sock = match TcpStream::connect_timeout(&a, most) {
                Ok(s) => s,
                Err(e) => {
                    last = e.to_string();
                    continue;
                }
            };
            let _ = sock.set_nodelay(true);
            let mut p = Peer::over(sock, config.clone().map(|c| (c, &h[..])))?;
            return match p.call(&self.greeting(self.login.as_ref()), most) {
                Ok(d) => Ok((p, d)),
                Err(e) if e.code != HOST_UNREACHABLE => Err(e),
                Err(e) if self.opts.tls => lost(format!("can't connect to {host}: {}", e.msg)),
                Err(e) => lost(format!("can't connect to {host}: {}. If the server encrypts its connections, --tls is needed", e.msg)),
            };
        }
        lost(format!("can't connect to {host}: {last}"))
    }
    /// Makes a new connection, to the primary if there is a set to follow.
    fn open(&mut self) -> Res<()> {
        self.peer = None;
        let (mut p, d, host) = if self.opts.follows() {
            self.primary()?
        } else {
            let h = self.opts.hosts[0].clone();
            let (p, d) = self.dial(&h)?;
            (p, d, h)
        };
        if let Some(l) = &self.login {
            enter(&mut p, l, &d, self.opts.patience)?;
        }
        (self.peer, self.hello, self.host) = (Some(p), d, host);
        Ok(())
    }
    fn primary(&self) -> Res<(Peer, Vec<u8>, String)> {
        let start = Instant::now();
        loop {
            let (mut todo, mut done) = (self.opts.hosts.clone(), vec![]);
            let (mut last, mut reached) = (None, false);
            while let Some(h) = todo.pop() {
                done.push(h.clone());
                match self.dial(&h) {
                    Ok((p, d)) => {
                        reached = true;
                        let set = opt_str(&d, "setName");
                        if let Some(want) = self.opts.set.as_deref().filter(|w| set != Some(w)) {
                            last = Some(fault(HOST_UNREACHABLE, format!("{h} is {}, not of {want}", set.map_or("in no replica set".into(), |s| format!("of the replica set {s}")))));
                            continue;
                        }
                        if opt_bool(&d, "isWritablePrimary", false) {
                            return Ok((p, d, h));
                        }
                        // the others, and first whom this one takes for the primary
                        let hosts = get(&d, b"hosts").map(|a| iter(a.v).filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default();
                        for x in hosts.into_iter().chain(opt_str(&d, "primary").map(String::from)) {
                            if !done.contains(&x) {
                                todo.retain(|t| *t != x);
                                todo.push(x);
                            }
                        }
                    }
                    Err(e) => last = last.or(Some(e)),
                }
            }
            // a member closes its connections when it joins or steps down. When there is none at all it is more likely the wrong address
            let most = if reached { self.opts.wait } else { self.opts.wait.min(NO_ONE) };
            if start.elapsed() >= most || !(self.go)() {
                return lost(match last {
                    Some(e) if !reached => e.msg,
                    Some(e) => format!("the replica set has no primary that can be reached: {}", e.msg),
                    None => "the replica set has no primary".into(),
                });
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
}
/// Signs in on a connection whose server has answered `hello`.
fn enter(p: &mut Peer, l: &Login, hello: &[u8], most: Duration) -> Res<()> {
    if l.mech.as_deref() == Some(auth::X509) {
        let d = doc(|o| {
            o.i32("authenticate", 1);
            o.str("mechanism", auth::X509);
            if !l.user.is_empty() {
                o.str("user", &l.user);
            }
            o.str("$db", "$external");
        });
        return p.call(&d, most).map(|_| ());
    }
    let has = |m: Mech| get(hello, b"saslSupportedMechs").is_some_and(|a| iter(a.v).any(|x| x.as_str() == Some(m.name())));
    let m = match &l.mech {
        Some(m) => Mech::of(m).ok_or_else(|| fault(BAD_VALUE, format!("{m} is not a way to sign in")))?,
        // a user that is not there gets the same as any other
        None if has(Mech::Sha1) && !has(Mech::Sha256) => Mech::Sha1,
        None => Mech::Sha256,
    };
    auth::sign_in(m, &l.user, &l.db, &l.password, &mut |b| p.call(b, most))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(args: &[&str]) -> Result<(Options, Vec<String>), String> {
        let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let mut o = Options::take(&mut a)?;
        for x in std::mem::take(&mut a) {
            if x.starts_with('-') { a.push(x) } else { o.address(&x)? }
        }
        o.done_in(&|k| (k == "KALKIDB_URI" && args.contains(&"--eval")).then(|| "mongodb://env".into()))?;
        Ok((o, a))
    }
    #[test]
    fn addresses() {
        for (args, want) in [
            (&[][..], "mongodb://localhost:27017/"),
            (&["shop"], "mongodb://localhost:27017/shop"),
            (&["db.example.com"], "mongodb://db.example.com:27017/"),
            (&["localhost:27018/shop"], "mongodb://localhost:27018/shop"),
            (&["--port", "27018", "shop"], "mongodb://localhost:27018/shop"),
            (&["--host", "::1", "--port=5"], "mongodb://[::1]:5/"),
            (&["--host", "rs0/a:1,b"], "mongodb://a:1,b:27017/?replicaSet=rs0"),
            (&["mongodb://eve:p%40ss@a,b:5/shop?replicaSet=r&TLS=true"], "mongodb://eve@a:27017,b:5/shop?replicaSet=r&tls=true"),
            (&["mongodb://[::1]", "-u", "ann", "-p", "x"], "mongodb://ann@[::1]:27017/"),
        ] {
            assert_eq!(read(args).unwrap().0.shown(), want, "{args:?}");
        }
        let (o, rest) = read(&["--eval", "1", "mongodb://eve:p%40s:s@a", "--quiet"]).unwrap();
        assert_eq!((o.password.as_deref(), &rest[..]), (Some("p@s:s"), &["--eval".to_string(), "--quiet".into()][..]));
        // the environment counts when there is no host, and a database on its own is none
        assert_eq!(read(&["--eval", "shop", "-u", "ann", "-p", "x"]).unwrap().0.shown(), "mongodb://ann@env:27017/shop");
    }
    #[test]
    fn passwords_that_are_asked_for() {
        for (args, ask) in [(&["-u", "a", "-p"][..], true), (&["-u", "a", "-p", "mongodb://a"], true), (&["-u", "a", "-p", "x"], false), (&["-u", "a"], true), (&["mongodb://a:b@c"], false), (&[], false)] {
            assert_eq!(read(args).unwrap().0.needs_password(), ask, "{args:?}");
        }
    }
    #[test]
    fn wrong_ones() {
        for args in [
            &["mongodb://"][..],
            &["mongodb://a,"],
            &["mongodb://a?tls=maybe"],
            &["mongodb://a?nope=1"],
            &["mongodb://u:%zz@a"],
            &["mongodb+srv://a"],
            &["mongodb://a", "--host", "b"],
            &["mongodb://a", "mongodb://b"],
            &["mongodb://a:1", "--port", "2"],
            &["--port", "0"],
            &["--host"],
            &["mongodb://a,b/?directConnection=true"],
        ] {
            assert!(read(args).is_err(), "{args:?}");
        }
    }
    #[test]
    fn no_error_shows_a_password() {
        for a in ["se?cr@h", "se?cr=t@h", "12?cr=t@h", "12?cr@h", "se?cr/t@h/db", "se?a=b&cr@h:1/db?tls=true"] {
            let e = read(&[&format!("mongodb://ada:{a}")]).unwrap_err();
            assert!(e == UNESCAPED, "{a}: {e}");
        }
        for a in ["mongodb://h:1/?appName=a@b", "mongodb://[::1]?appName=a@b", "mongodb://u:p@h/?appName=a@b"] {
            assert!(read(&[a]).is_ok(), "{a}");
        }
    }
}

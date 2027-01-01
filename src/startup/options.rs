//! What the command line and the environment ask of the server: read once, checked, and handed to the start as a whole.
use crate::base::cluster_part::Part;
use crate::backups::{keeper, vault};
use crate::base::stop::quit;
use crate::base::{compress, sys};
use crate::commands::{admin, auth, params};
use crate::doors::{http, s3::Domains};
use crate::network::{proxies::Proxies, tls, unread};
use crate::sharding::mesh;
use crate::types::bson::{DOC, Write, random_bytes};
use crate::base::flags::{is_on, look_at};
use crate::base::hash::hex;
use std::collections::HashSet;
use std::sync::Arc;

/// The program and what it was built from: a commit, or without one a number for the source, which is the same for the same source.
pub const NAME: &str = concat!("kalkidb ", env!("CARGO_PKG_VERSION"), " (", env!("KALKIDB_BUILD"), ")");
const USAGE: &str = "kalkidb: a small, fast database that speaks MongoDB's protocol

  kalkidb shell [<address>]     type commands to a server, as in mongosh (docs/shell.md); kalkidb shell --help says more
  kalkidb logs                  put the log of a time frame into one file, to send it to someone (docs/logs.md)
  kalkidb help                  the operations on a running server, such as find and insert, for AI agents and scripts (docs/cli.md)

The server:
  --dbpath <dir>     where the data is kept (default: ./data)
  --port <n>         port to listen on (default: 27017)
  --bind_ip <addr>   addresses to listen on, separated by commas (default: 127.0.0.1; 0.0.0.0 for every one)
  --threads <n>      event loops (default: one per core, but at least 4). With 2 cores or more, no more than one
                     per core is at work, and the others step in when the disk holds one up
  --maxConns <n>     most clients at a time (default: 80% of the open files allowed, up to 65536)
  --memoryLimit <n>  megabytes that indexes may take before new documents are refused, 0 for any amount (default: three
                     quarters of the machine's or container's memory, less if that is small)
  --columnMemory <n>  megabytes for columns: copies of the fields that queries over whole collections ask for, which make these many
                     times as fast (docs/columns.md). 0 for none (default: an eighth of the memory)
  --compress         have full data files compressed in the background, and files stored through S3 (docs/compression.md)
  --no-compress      don't, not even those of time series, so that older versions can open them
  --noscripting      run no JavaScript of clients: $where, $function, $accumulator and mapReduce are refused
  --auth             require users to sign in
  --noAuth           let everyone in without a sign-in, also from other machines. Without this or --auth, --bind_ip only takes
                     addresses of this machine
  --dashboard <address:port>  where the web dashboard is (default: 127.0.0.1, 1000 above --port: http://localhost:28017), or off;
                     opening it to other machines needs --auth
  --mcp <address:port>        let AI agents in, over the Model Context Protocol at /mcp (default: off); needs --auth.
                     The dashboard's page Agents makes their keys and says what each may do
  --http <address:port>       let programs send commands over HTTP, at /v1/command (default: off); needs --auth.
                     The dashboard's page API keys and the command manageApiKeys make their keys (docs/http.md)
  --s3 <address:port>         let programs store files with S3's protocol (default: off); needs --auth.
                     The dashboard's page Buckets and the command manageS3Keys make their keys (docs/files.md)
  --sftp <address:port>       let programs such as FileZilla, WinSCP, scp and rclone use the same files over SFTP (default: off); needs
                     --auth. They sign in with a key for files, or as a user (docs/sftp.md)
  --metrics <address:port>    let Prometheus read the server's numbers at /metrics, and load balancers ask at /health whether it can be
                     used (default: off). With --auth, /metrics asks for a user with the role clusterMonitor (docs/metrics.md)
  --httpProxy <addresses>     web servers in front of --http, as 127.0.0.1,10.0.0.0/8: they are believed where a request comes from
  --s3Proxy <addresses>       the same for --s3
  --mcpProxy <addresses>      the same for --mcp
  --metricsProxy <addresses>  the same for --metrics
  --dashboardProxy <addresses>  the same for the dashboard, and where they say that a browser uses https, it counts as encrypted
  --sftpProxy <addresses>     tunnels and load balancers in front of --sftp. Each of their connections has to begin with a header of the PROXY
                     protocol, as `tailscale serve --proxy-protocol=2` writes it, which is believed (docs/tunnels.md)
  --proxy <addresses>         the same for --port, where the header may be missing. With an address of this machine among them, nobody can make
                     the first user over the network
  --s3Domain <names>          domains below which each bucket has a name of its own, separated by commas: with files.example.com,
                     photos.files.example.com is the bucket photos (docs/files.md)
  --filesOn <directories>     spread stored files over these directories, each on a drive of its own, separated by commas: some of the drives may
                     fail, and no file is lost (docs/drives.md). off: back to --dbpath
  --filesSpare <n>            so many of them may fail (default: 1 of 2 or 3, 2 of 4 to 7, 3 of 8 to 11, 4 of 12 to 16)
  --filesLend <directories>   lets other servers with the same --keyFile spread their files over these directories of this machine. There they are
                     named <this host>:<port>/<directory>
  --fileEventsTo <addresses>  addresses of this machine and of private networks that may be told of new files, by web or as
                     Kafka, Redis, PostgreSQL and RabbitMQ, or change files as they are read,
                     or take old ones as cheaper storage, as 127.0.0.1,10.0.0.0/8;
                     without this only public ones may (docs/files.md, docs/event-targets.md)
  --bucketCopiesTo <addresses>  the same for servers that get a live copy of a bucket (docs/files.md)
  --s3Log            write a line to the log files for each request at --s3 (docs/logs.md)
  --agentHistory <days>       how long it is kept what agents have changed, 0 for ever (default: 365)
  --replyMemory <n>  megabytes of replies that may wait for clients that read slowly, at least 64 (default: a sixth of the memory);
                     past that the slowest readers are disconnected
  --networkMessageCompressors <names>  how messages may be compressed for clients that ask for it (default: snappy,zstd,zlib), or disabled
  --repairTo <dir>   save what can be read of a damaged database in --dbpath to this new directory, say what could not be saved,
                     and end. The damaged one is not changed
  --logDir <dir>     where the log files go (default: logs in --dbpath; a router has none without this), or off. They hold errors, crashes and
                     slow operations, but no values of documents (docs/logs.md)
  --logSize <n>      megabytes that they may take together before the oldest are deleted (default: 200, less on a small disk)
  --slowms <n>       milliseconds from which on an operation is noted as slow (default: 100)
  --setParameter <name>=<value>  set a parameter, such as cursorTimeoutMillis; getParameter lists them

Backups (docs/backups.md):
  --backupTo <place> keep a copy of the data in another place: every change within seconds, and full backups. A directory on
                     another disk or machine, which has to be there, or s3://bucket/prefix, with the keys in the environment
                     (docs/backups.md). All members of a replica set can have the same one
  --backupKey <file> encrypt it with the secret in this file
  --backupEvery <n>  seconds between two looks for changes (default: 10)
  --backupFull <n>   hours between two full backups (default: 24)
  --backupKeep <n>   days in which any moment can be brought back (default: 7)
  kalkidb backup list --from <place>    shows what can be brought back
  kalkidb backup verify --from <place>  reads all of it to see that nothing is damaged
  kalkidb restore --from <place> --dbpath <new dir> [--before <moment>]
                     makes a data directory with the newest data, or as it was just before a moment
  kalkidb restore --backup <dir> --changes <dir> --before <moment> --dbpath <new dir>
                     makes a new data directory out of a backup and the changes that a later one holds, up to a moment

Replica sets (transactions and change streams need one, if only of one member):
  --replSet <name>   be a member of the replica set with this name; replSetInitiate starts it
  --keyFile <file>   the secret by which the members know each other, the same for all; turns on --auth
  --oplogSize <n>    megabytes of changes kept for other members and change streams (default: 990)

Sharded clusters (each shard and the config servers are replica sets; clients talk to a router):
  --shardsvr         with --replSet: this set is to be a shard, which addShard makes it
  --configsvr        with --replSet: this set keeps what the cluster knows about itself
  --configdb <set/host:port,...>  be a router, for the cluster that these config servers belong to; it keeps no data

Encrypted connections:
  --tlsMode <mode>   disabled, allowTLS, preferTLS (both: plain and encrypted ones) or requireTLS (default: disabled)
  --tlsCertificateKeyFile <file>            the server's certificate and private key (PEM)
  --tlsCertificateKeyFilePasswordFile <file>  what the private key is locked with. With --tlsCertificateKeyFilePassword <text>
                                            instead, others on this machine can see it
  --tlsCAFile <file>                        who may sign the clients' certificates (PEM);
                                            --setParameter tlsUseSystemCA=true for those the system trusts
  --tlsCRLFile <file>                       certificates that no longer count (PEM)
  --tlsClusterFile, --tlsClusterPasswordFile, --tlsClusterCAFile
                                            the same for members of a cluster; clients are checked against that authority too
  --tlsAllowConnectionsWithoutCertificates  clients need no certificate of their own
  --tlsAllowInvalidCertificates             let in clients whose certificate does not hold
  --tlsDisabledProtocols <list>             TLS1_2 or TLS1_3; older ones are always off
  --tlsLogVersions <list>                   note clients that use TLS1_2 or TLS1_3 in the log
  The older names of these options (--sslMode requireSSL, --sslPEMKeyFile and so on) work too.

Environment:
  KALKIDB_ROOT_USERNAME, KALKIDB_ROOT_PASSWORD
                     turn on --auth, and make this user, who may do everything, when there are no users yet;
                     KALKIDB_ROOT_PASSWORD_FILE names a file with the password instead";


/// So many event loops there are on the smallest machine: one that waits for a disk that stands still leaves the others to go on.
/// On a single core they take turns ([crate::base::baton]). On two or three only as many are at work, and the others are spare ([crate::network::net]).
const LOOPS: usize = 4;
/// Options that take no value.
const FLAGS: [&str; 11] = ["--auth", "--noscripting", "--noAuth", "--compress", "--no-compress", "--shardsvr", "--configsvr", "--s3Log", "--help", "-h", "--version"];
/// The most megabytes that an option for memory takes.
const MOST_MB: u64 = 1 << 40;

pub struct Options {
    pub dir: String,
    pub port: u16,
    pub bind: String,
    pub threads: usize,
    /// Most clients at a time.
    pub clients: Option<i64>,
    pub auth: bool,
    /// It may be open to other machines without a sign-in.
    open: bool,
    /// The first user and the password, as the environment names them.
    pub root: Option<Result<(String, String), String>>,
    pub tls: tls::Options,
    /// Full data files are compressed in the background.
    pub compress: bool,
    /// Not even those of time series are.
    pub plain: bool,
    /// In bytes, as the next two.
    pub column_memory: Option<u64>,
    pub index_memory: Option<u64>,
    pub reply_memory: Option<usize>,
    /// Where to save what can be read of a damaged database. Nothing else is done then.
    pub repair_to: Option<String>,
    /// Where the log files go, or "off".
    pub log_dir: Option<String>,
    /// The most megabytes that they take together.
    pub log_mb: Option<u64>,
    /// Milliseconds from which on an operation is noted as slow.
    pub slow_ms: i64,
    /// The addresses of the dashboard, the door for agents and the one for HTTP.
    pub dashboard: Option<String>,
    pub mcp: Option<String>,
    pub http: Option<String>,
    pub s3: Option<String>,
    pub sftp: Option<String>,
    /// Where Prometheus reads the numbers.
    pub metrics: Option<String>,
    /// The web servers in front of --s3 that are believed.
    pub s3_proxies: Option<Proxies>,
    pub dashboard_proxies: Option<Proxies>,
    pub mcp_proxies: Option<Proxies>,
    pub metrics_proxies: Option<Proxies>,
    /// What passes on connections to --sftp and to the port for drivers, and says so with the PROXY protocol.
    pub sftp_proxies: Option<Proxies>,
    pub proxies: Option<Proxies>,
    /// Where buckets are in the name of the host.
    pub s3_domains: Option<Domains>,
    /// Where events of files may go beside public addresses.
    pub events_to: Option<Proxies>,
    /// The drives that stored files are spread over, and how many may fail. None: as it was. An empty list: over none any more.
    pub files_on: Option<Vec<String>>,
    pub files_spare: Option<usize>,
    /// Directories that other servers may use as drives.
    pub files_lent: Vec<String>,
    pub copies_to: Option<Proxies>,
    /// The log gets a line for each request there.
    pub s3_log: bool,
    /// What --http lets in, and the web servers in front of it that are believed.
    pub apps: Arc<http::Door>,
    /// Days for which it is kept what agents have changed.
    pub agent_history: Option<i64>,
    /// The replica set that this server is a member of.
    pub set: Option<String>,
    pub oplog_mb: u64,
    /// The members of the set know each other by a secret, which --keyFile has read.
    key_file: bool,
    pub part: Part,
    /// The config servers of a router's cluster.
    pub config: Option<String>,
    /// None without --backupTo.
    pub backup: Option<keeper::Plan>,
    /// The names of all options that were given.
    pub(super) given: HashSet<String>,
}
impl Options {
    /// Reads the command line and the environment. Ends the process when they can't be used, or only ask for help.
    /// What has a module of its own to check it is set there at once: parameters, the key file and compressors.
    pub fn read(args: impl Iterator<Item = String>) -> Options {
        let root = root_user();
        let mut o = Options {
            dir: "data".into(),
            port: 27017,
            bind: "127.0.0.1".into(),
            threads: std::thread::available_parallelism().map_or(1, |n| n.get()).max(LOOPS),
            clients: None,
            auth: root.is_some(),
            open: false,
            root,
            tls: tls::Options::default(),
            compress: false,
            plain: false,
            column_memory: None,
            index_memory: None,
            reply_memory: None,
            repair_to: None,
            log_dir: None,
            log_mb: None,
            slow_ms: 100,
            dashboard: None,
            mcp: None,
            http: None,
            s3: None,
            sftp: None,
            metrics: None,
            s3_proxies: None,
            dashboard_proxies: None,
            mcp_proxies: None,
            metrics_proxies: None,
            sftp_proxies: None,
            proxies: None,
            s3_domains: None,
            events_to: None,
            files_on: None,
            files_spare: None,
            files_lent: vec![],
            copies_to: None,
            s3_log: false,
            apps: Arc::new(http::Door::new("").unwrap_or_else(|e| quit(e))),
            agent_history: None,
            set: None,
            oplog_mb: 990,
            key_file: false,
            part: Part::None,
            config: None,
            backup: None,
            given: HashSet::new(),
        };
        let (mut save, mut plan) = (None, keeper::Plan { to: String::new(), key: None, every: 10, full: 24.0, keep: 7.0 });
        let mut args = args;
        while let Some(a) = args.next() {
            let (k, v) = a.split_once('=').map_or((a.clone(), None), |(k, v)| (k.into(), Some(v.to_string())));
            if FLAGS.contains(&&k[..]) || tls::is_flag(&k) {
                if !is_on(&k, v.as_deref()).unwrap_or_else(|e| quit(e)) {
                    o.once(tls::option_name(&k), &k);
                    continue;
                }
            }
            let mut val = || {
                let v = v.clone().or_else(|| args.next()).unwrap_or_else(|| quit(format!("{k} needs a value")));
                // as from a script whose variable is not set
                if v.is_empty() { quit(format!("the value of {k} is empty: give it one, or leave the option out")) } else { v }
            };
            if k == "--setParameter" {
                let v = val();
                o.once(format!("{k} {}", v.split('=').next().unwrap_or("")), &k);
                params::startup(&v).unwrap_or_else(|e| quit(e));
                continue;
            }
            // under whichever of its names
            o.once(tls::option_name(&k), &k);
            match &k[..] {
                "--backupTo" => save = Some(val()),
                "--backupKey" => plan.key = Some(vault::Key::read(&val()).unwrap_or_else(|e| quit(e))),
                "--backupEvery" => plan.every = number(&val(), |n| (1..=3600).contains(n), "--backupEvery needs a number of seconds from 1 to 3600"),
                "--backupFull" => plan.full = number(&val(), |n| (0.001..=8760.0).contains(n), "--backupFull needs a number of hours, up to 8760"),
                "--backupKeep" => plan.keep = number(&val(), |n| (0.0..=36_500.0).contains(n), "--backupKeep needs a number of days, up to 36500"),
                _ => o.take(&k, &mut val),
            }
        }
        // a directory may be named from where the server is started, as --dbpath may
        let whole = |to: String| if to.contains("://") { to } else { std::path::absolute(&to).ok().and_then(|p| p.to_str().map(Into::into)).unwrap_or(to) };
        o.backup = save.map(|to| keeper::Plan { to: whole(to), ..plan });
        o.check();
        // browsers bring no certificate, so where that is what keeps strangers out, the dashboard would let them in
        if !o.auth && o.tls.guards() {
            if o.dashboard.as_deref().is_some_and(|d| d != "off") {
                quit("--dashboard needs --auth when clients have to have a certificate: browsers are not asked for one, so anyone who reaches the dashboard could do everything");
            }
            o.dashboard = Some("off".into());
        }
        if o.part == Part::Router {
            // its few files are gone when it ends
            // (a name that nobody can guess, or somebody else could be there first)
            let name = format!("kalkidb-router-{}-{}-{}", std::process::id(), o.port, hex(&random_bytes::<8>()));
            o.dir = std::env::temp_dir().join(name).to_string_lossy().into_owned();
        }
        o
    }
    /// Does the command line set this setting of the dashboard?
    pub fn names(&self, setting: &str) -> bool {
        self.given.contains("--slowms") && setting == "slowms" || self.given.contains(&format!("--setParameter {setting}"))
    }
    /// Notes that an option was given, which happens once: with two, one of them would be ignored.
    fn once(&mut self, name: String, said: &str) {
        if !self.given.insert(name.clone()) {
            quit(format!("{} is given twice", if name.starts_with("--setParameter") { &name } else { said }));
        }
    }
    /// One option. `val` gives its value.
    fn take(&mut self, k: &str, val: &mut dyn FnMut() -> String) {
        match k {
            "--dbpath" => self.dir = val(),
            "--repairTo" => self.repair_to = Some(val()),
            "--port" => self.port = number(&val(), |_| true, "--port needs a number"),
            "--bind_ip" => self.bind = val(),
            "--threads" => self.threads = number(&val(), |n| (1..=1024).contains(n), "--threads needs a number from 1"),
            "--maxConns" => self.clients = Some(number(&val(), |n| *n > 0, "--maxConns needs a number from 1")),
            "--columnMemory" => self.column_memory = Some(number(&val(), |n: &u64| *n < MOST_MB, "--columnMemory needs a number of megabytes") << 20),
            "--memoryLimit" => self.index_memory = Some(number(&val(), |n: &u64| *n < MOST_MB, "--memoryLimit needs a number of megabytes") << 20),
            "--replyMemory" => {
                let least = unread::LEAST_MB;
                self.reply_memory = Some(number(&val(), |n: &usize| (least..1 << 30).contains(n), &format!("--replyMemory needs a number of megabytes from {least}")) << 20)
            }
            "--networkMessageCompressors" => {
                if !compress::choose(&val()) {
                    quit("--networkMessageCompressors takes snappy, zstd and zlib, separated by commas, or disabled");
                }
            }
            "--auth" => self.auth = true,
            "--noAuth" => self.open = true,
            "--compress" => self.compress = true,
            "--no-compress" => self.plain = true,
            "--noscripting" => crate::scripts::function::OFF.store(true, std::sync::atomic::Ordering::Relaxed),
            "--logDir" => self.log_dir = Some(val()),
            "--logSize" => self.log_mb = Some(number(&val(), |n| (10..1 << 20).contains(n), "--logSize needs a number of megabytes from 10")),
            "--slowms" => self.slow_ms = number(&val(), |n| (0..=3_600_000).contains(n), "--slowms needs a number of milliseconds up to 3600000"),
            "--dashboard" => self.dashboard = Some(val()),
            "--mcp" => self.mcp = Some(val()),
            "--http" => self.http = Some(val()),
            "--s3" => self.s3 = Some(val()),
            "--sftp" => self.sftp = Some(val()),
            "--metrics" => self.metrics = Some(val()),
            "--s3Log" => self.s3_log = true,
            "--filesOn" => {
                let v = val();
                self.files_on = Some(if v == "off" { vec![] } else { directories(&v) });
            }
            "--filesLend" => self.files_lent = directories(&val()),
            "--filesSpare" => self.files_spare = Some(number(&val(), |n| *n > 0, "--filesSpare needs a number from 1")),
            "--s3Proxy" => self.s3_proxies = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--s3Proxy: {e}")))),
            "--s3Domain" => self.s3_domains = Some(Domains::read(&val()).unwrap_or_else(|e| quit(format!("--s3Domain: {e}")))),
            "--dashboardProxy" => self.dashboard_proxies = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--dashboardProxy: {e}")))),
            "--mcpProxy" => self.mcp_proxies = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--mcpProxy: {e}")))),
            "--metricsProxy" => self.metrics_proxies = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--metricsProxy: {e}")))),
            "--sftpProxy" => self.sftp_proxies = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--sftpProxy: {e}")))),
            "--proxy" => self.proxies = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--proxy: {e}")))),
            "--fileEventsTo" => self.events_to = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--fileEventsTo: {e}")))),
            "--bucketCopiesTo" => self.copies_to = Some(Proxies::read(&val()).unwrap_or_else(|e| quit(format!("--bucketCopiesTo: {e}")))),
            "--httpProxy" => self.apps = Arc::new(http::Door::new(&val()).unwrap_or_else(|e| quit(format!("--httpProxy: {e}")))),
            "--agentHistory" => self.agent_history = Some(number(&val(), |n| (0..=36_500).contains(n), "--agentHistory needs a number of days from 0 to 36500")),
            "--shardsvr" => self.be(Part::Shard),
            "--configsvr" => self.be(Part::Config),
            "--configdb" => {
                self.be(Part::Router);
                let at = val();
                mesh::Set::read(&at).unwrap_or_else(|e| quit(format!("--configdb {}", e.msg)));
                self.config = Some(at);
            }
            "--keyFile" => {
                auth::read_key(&val()).unwrap_or_else(|e| quit(e));
                (self.auth, self.key_file) = (true, true);
                params::members_prove_by("keyFile");
            }
            "--replSet" => self.set = Some(val()),
            "--oplogSize" => self.oplog_mb = number(&val(), |n| (1..MOST_MB).contains(n), "--oplogSize needs a number of megabytes"),
            "--help" | "-h" => {
                println!("{USAGE}");
                std::process::exit(0)
            }
            "--version" => {
                println!("{NAME}, MongoDB {} protocol", admin::VERSION);
                std::process::exit(0)
            }
            _ => self.tls.set(k, val).unwrap_or_else(|| Err(format!("unknown option {k}\n\n{USAGE}"))).unwrap_or_else(|e| quit(e)),
        }
    }
    fn be(&mut self, part: Part) {
        if std::mem::replace(&mut self.part, part) != Part::None {
            quit("only one of --shardsvr, --configsvr and --configdb can be given")
        }
    }
    /// Ends the process when options don't go together.
    fn check(&self) {
        let router = self.part == Part::Router;
        if self.repair_to.is_some() {
            if let Some(k) = self.given.iter().find(|k| !["--dbpath", "--repairTo", "--keyFile"].contains(&&k[..]) && !k.starts_with("--tls")) {
                quit(format!("--repairTo goes with --dbpath only, and with --keyFile and the --tls options for stored files on drives of other machines, not with {k}"));
            }
            return;
        }
        if self.auth && self.set.is_some() && !self.key_file {
            quit("--keyFile is required when --auth is used with --replSet: with it, the members of the set sign in to each other");
        }
        self.check_doors();
        if self.auth && self.open {
            quit("--noAuth goes neither with --auth nor with what turns it on, --keyFile and KALKIDB_ROOT_USERNAME");
        }
        let far = |a: &str| !matches!(a.trim(), "localhost" | "") && !a.trim().trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|a| a.to_canonical().is_loopback());
        if !self.auth && !self.open && !self.tls.guards()
            && let Some(a) = self.bind.split(',').find(|a| far(a))
        {
            quit(format!("--bind_ip {a} opens this server to other machines, and without --auth everyone there can read and change everything. Add --auth (docs/security.md), or --noAuth if that is how it is meant to be"));
        }
        if self.backup.is_none()
            && let Some(k) = ["--backupKey", "--backupEvery", "--backupFull", "--backupKeep"].iter().find(|k| self.given.contains(**k))
        {
            quit(format!("{k} goes with --backupTo"));
        }
        if self.backup.is_some() && router {
            quit("--configdb and --backupTo cannot be given together: a router keeps no data");
        }
        if matches!(self.part, Part::Shard | Part::Config) && self.set.is_none() {
            quit("--shardsvr and --configsvr need --replSet");
        }
        if router && self.set.is_some() {
            quit("--configdb and --replSet cannot be given together: a router keeps no data");
        }
        if router && self.compress {
            quit("--configdb and --compress cannot be given together: a router keeps no data");
        }
        if router && self.files_on.is_some() {
            quit("--configdb and --filesOn cannot be given together: a router keeps no files");
        }
        if self.files_spare.is_some() && self.files_on.as_ref().is_none_or(|d| d.is_empty()) {
            quit("--filesSpare goes with --filesOn");
        }
        if !self.files_lent.is_empty() && !self.given.contains("--keyFile") {
            quit("--filesLend needs --keyFile: only a server with the same one may use the drives");
        }
        if self.compress && self.plain {
            quit("--compress and --no-compress cannot be given together");
        }
        if self.compress && !sys::COMPRESSES {
            quit("--compress is not available on this system yet");
        }
        if router && self.given.contains("--dbpath") {
            quit("--configdb and --dbpath cannot be given together: a router keeps no data");
        }
    }
    fn check_doors(&self) {
        let in_cluster = self.part != Part::None;
        if self.mcp.is_some() && !self.auth {
            quit("--mcp needs --auth: agents may do what the dashboard allows them, and without a sign-in anyone may do everything");
        }
        if self.mcp.is_some() && in_cluster {
            quit("--mcp can't be used with --shardsvr, --configsvr or --configdb yet");
        }
        if self.http.is_some() && !self.auth {
            quit("--http needs --auth: without a sign-in, anyone who reaches the port may do everything");
        }
        if self.http.is_some() && in_cluster {
            quit("--http can't be used with --shardsvr, --configsvr or --configdb yet");
        }
        if self.s3.is_some() && !self.auth {
            quit("--s3 needs --auth: without a sign-in, anyone who reaches the port may do everything");
        }
        if self.s3.is_some() && in_cluster {
            quit("--s3 can't be used with --shardsvr, --configsvr or --configdb yet");
        }
        if self.sftp.is_some() && !self.auth {
            quit("--sftp needs --auth: without a sign-in, anyone who reaches the port may do everything");
        }
        if self.sftp.is_some() && in_cluster {
            quit("--sftp can't be used with --shardsvr, --configsvr or --configdb yet");
        }
        for (door, its) in [(&self.http, "--http"), (&self.mcp, "--mcp"), (&self.sftp, "--sftp"), (&self.metrics, "--metrics")] {
            if door.is_none() && self.given.contains(&format!("{its}Proxy")) {
                quit(format!("{its}Proxy goes with {its}"));
            }
        }
        if self.dashboard.as_deref() == Some("off") && self.given.contains("--dashboardProxy") {
            quit("--dashboardProxy goes with the dashboard, which is off");
        }
        if let Some(o) = ["--s3Proxy", "--s3Log", "--s3Domain"].iter().find(|o| self.s3.is_none() && self.given.contains(**o)) {
            quit(format!("{o} goes with --s3"));
        }
    }
    /// The options in the form of MongoDB's configuration file.
    pub fn shown(&self) -> Vec<u8> {
        let mut o = vec![];
        let all = o.begin();
        let net = o.begin_el(DOC, b"net");
        o.str("bindIp", &self.bind);
        o.i32("port", self.port as i32);
        if !self.tls.mode.is_empty() {
            let t = o.begin_el(DOC, b"tls");
            self.tls.shown(&mut o);
            o.end(t);
        }
        o.end(net);
        if self.auth {
            let s = o.begin_el(DOC, b"security");
            o.str("authorization", "enabled");
            o.end(s);
        }
        let set = params::given();
        if set.len() > 5 {
            o.doc("setParameter", &set);
        }
        let s = o.begin_el(DOC, b"storage");
        o.str("dbPath", &self.dir);
        o.end(s);
        o.end(all);
        o
    }
}
/// Several directories, separated by commas.
fn directories(v: &str) -> Vec<String> {
    let all: Vec<String> = v.split(',').map(|d| d.trim().trim_end_matches('/').to_string()).filter(|d| !d.is_empty()).collect();
    // as from a script whose variables are not set: it must not pass for "none"
    if all.is_empty() { quit(format!("there is no directory in {v:?}")) } else { all }
}
/// The value of an option that is a number for which `fits` holds. Otherwise the process ends with `wrong`.
fn number<T: std::str::FromStr>(v: &str, fits: impl Fn(&T) -> bool, wrong: &str) -> T {
    v.parse().ok().filter(fits).unwrap_or_else(|| quit(wrong))
}
/// The first user, as the environment names them, or what is wrong with that. It only matters while there are no users: the file of the password
/// may be gone or empty after the first start.
fn root_user() -> Option<Result<(String, String), String>> {
    const KNOWN: [&str; 3] = ["USERNAME", "PASSWORD", "PASSWORD_FILE"];
    let read = || -> Result<Option<(String, String)>, String> {
        // a mistake here must not come out as a server without a sign-in
        for (k, v) in std::env::vars_os().filter_map(|(k, v)| Some((k.to_str()?.strip_prefix("KALKIDB_ROOT_")?.to_string(), v))) {
            if !KNOWN.contains(&&k[..]) {
                return Err(format!("the environment has KALKIDB_ROOT_{k}, which means nothing. The names are KALKIDB_ROOT_USERNAME, KALKIDB_ROOT_PASSWORD and KALKIDB_ROOT_PASSWORD_FILE"));
            }
            if v.is_empty() {
                return Err(format!("KALKIDB_ROOT_{k} is empty: give it a value, or take it out of the environment"));
            }
        }
        let get = |k: &str| std::env::var(format!("KALKIDB_ROOT_{k}")).ok();
        let file = match get("PASSWORD_FILE") {
            Some(f) => {
                look_at(&f, "the first user's password");
                Some(std::fs::read_to_string(&f).map_err(|e| format!("KALKIDB_ROOT_PASSWORD_FILE {f}: {e}"))?.trim_end_matches(['\r', '\n']).to_string())
            }
            None => None,
        };
        if file.as_ref().is_some_and(|p| p.is_empty()) {
            return Err("KALKIDB_ROOT_PASSWORD_FILE: there is no password in it".into());
        }
        if file.is_some() && get("PASSWORD").is_some() {
            return Err("KALKIDB_ROOT_PASSWORD and KALKIDB_ROOT_PASSWORD_FILE cannot be given together: only one of them can hold the password".into());
        }
        match (get("USERNAME"), get("PASSWORD").or(file)) {
            (Some(n), Some(p)) => Ok(Some((n, p))),
            (None, None) => Ok(None),
            _ => Err("KALKIDB_ROOT_USERNAME and KALKIDB_ROOT_PASSWORD have to be set together".into()),
        }
    };
    read().transpose()
}

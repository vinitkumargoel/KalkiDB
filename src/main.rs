#![allow(dead_code)]
/// What the database has to say goes to the log. `server::tell` knows where that is.
macro_rules! eprintln {
    ($($x:tt)*) => { $crate::server::tell(format_args!($($x)*)) };
}
mod acc;
mod across;
mod afar;
mod acc_parse;
mod admin;
mod agents;
mod agg;
mod analyze;
mod apply;
mod apps;
mod archive;
mod arith;
mod arrays;
mod auth;
mod backup;
mod balance;
mod baton;
mod bson;
mod btree;
mod bucket_auto;
mod bulk;
mod calculus;
mod changes;
mod check;
#[cfg(not(feature = "embed"))]
mod cli;
#[cfg(not(feature = "embed"))]
mod client;
mod cluster;
mod cmd;
mod collation;
mod cols;
mod gather;
mod compress;
mod config;
mod convert;
mod convert_bin;
mod convert_ops;
mod date;
mod date_format;
mod date_grammar;
mod date_ops;
mod date_slots;
mod date_text;
mod dec;
mod dec_math;
mod crew;
mod densify;
mod diary;
mod digest;
mod distinct;
mod each;
mod ejson;
// The program is also the root of the library, which is built from it as a crate of its own (library/, packages/rust/engine/):
// the compiler makes slower code of what is spread over two.
#[cfg(feature = "c")]
#[allow(clippy::missing_safety_doc)] // kalkidb.h says what the callers must see to
pub mod c;
#[cfg(feature = "embed")]
pub mod embed;
mod err;
mod exec;
mod expire;
mod explain;
mod fail;
mod failpoint;
mod expr;
mod flow;
mod follow;
mod fusion;
mod gate;
mod geo;
mod geokeys;
mod geonear;
mod graph;
mod groups;
mod guard;
mod hash;
mod heap;
mod held;
mod data_api;
mod http;
mod hyperbolic;
mod ids;
mod index;
mod info;
mod join;
mod js;
mod js_comp;
mod js_lib;
mod js_num;
mod js_parse;
mod js_run;
mod js_text;
mod js_types;
mod js_use;
mod js_vm;
mod json_text;
mod lock;
mod lazy;
mod log;
mod logic;
mod many;
mod mapreduce;
mod mcp;
mod member;
mod merge;
mod mesh;
mod meta;
mod moving;
mod mvcc;
mod net;
mod news;
mod num;
mod objects;
mod oplog;
mod ops;
mod optimize;
mod options;
mod out;
mod own;
mod pack;
mod params;
mod part;
mod pattern;
mod peer;
mod percentile;
mod plan;
mod prepare;
mod project;
mod pull;
mod quad;
mod quad_fn;
mod query;
mod rebuild;
mod recent;
mod redact;
mod regex;
mod repl;
mod replay;
mod restore;
mod rights;
mod round;
mod route;
mod router;
mod runs;
mod saved;
mod schema;
mod seen;
mod search;
mod server;
mod session;
mod sets;
mod shape;
#[cfg(not(feature = "embed"))]
mod shell;
mod shard;
mod show;
mod shred;
mod slide;
mod slots;
mod sorted;
mod sorting;
mod spare;
mod spec;
mod squeeze;
mod stage;
mod state;
mod status;
mod stem;
mod store;
mod string;
mod sum;
mod sys;
mod text;
mod tls;
mod tools;
mod turns;
mod txn;
mod unicode;
mod unread;
mod update;
mod upkeep;
mod users;
mod vault;
mod vector;
mod waits;
mod web;
mod whole;
mod window;
mod window_parse;
mod work;
mod zone;

use std::sync::Arc;
// (an application that has the database inside it chooses for itself)
#[cfg(all(target_env = "musl", not(feature = "embed")))]
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;
use std::sync::atomic::{AtomicBool, Ordering::*};

/// The program and what it was built from: a commit, or without one a number for the source, which is the same for the same source.
const NAME: &str = concat!("kalkidb ", env!("CARGO_PKG_VERSION"), " (", env!("KALKIDB_BUILD"), ")");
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
  --compress         have full data files compressed in the background (docs/compression.md)
  --auth             require users to sign in
  --dashboard <address:port>  where the web dashboard is (default: 127.0.0.1, 1000 above --port: http://localhost:28017), or off;
                     opening it to other machines needs --auth
  --mcp <address:port>        let AI agents in, over the Model Context Protocol at /mcp (default: off); needs --auth.
                     The dashboard's page Agents makes their keys and says what each may do
  --http <address:port>       let programs send commands over HTTP, at /v1/command (default: off); needs --auth.
                     The dashboard's page API keys and the command manageApiKeys make their keys (docs/http.md)
  --httpProxy <addresses>     web servers in front of --http, as 127.0.0.1,10.0.0.0/8: they are believed where a request comes from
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
  --tlsCertificateKeyFilePassword <text>    what the private key is locked with
  --tlsCAFile <file>                        who may sign the clients' certificates (PEM);
                                            --setParameter tlsUseSystemCA=true for those the system trusts
  --tlsCRLFile <file>                       certificates that no longer count (PEM)
  --tlsClusterFile, --tlsClusterPassword, --tlsClusterCAFile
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
/// On a single core they take turns ([baton]). On two or three only as many are at work, and the others are spare ([net]).
const LOOPS: usize = 4;
static STOP: AtomicBool = AtomicBool::new(false);
#[cfg(unix)]
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Relaxed);
}
/// A page of a mapped file could not be read. Says which, and lets the signal end the process, as nobody can go on without it.
/// Only what a signal handler may do: no memory, no locks.
#[cfg(unix)]
extern "C" fn on_bad_page(_: libc::c_int, info: *mut libc::siginfo_t, _: *mut libc::c_void) {
    use std::io::Write;
    let mut buf = [0u8; 256];
    let mut left = &mut buf[..];
    // SAFETY: the kernel hands over a valid siginfo_t.
    let addr = unsafe { (*info).si_addr() } as usize;
    let _ = match log::place_of(addr) {
        Some((slot, at)) => writeln!(left, "fatal: data file {slot:05}.seg can't be read at byte {at}: the disk failed there, or the file was cut short"),
        None => writeln!(left, "fatal: memory at {addr:#x} can't be read"),
    };
    let n = 256 - left.len();
    // SAFETY: plain system calls. The instruction runs again once this returns, and the signal then does what it does by default.
    unsafe {
        libc::write(2, buf.as_ptr().cast(), n);
        libc::signal(libc::SIGBUS, libc::SIG_DFL);
    }
}
/// Has the process been asked to stop?
pub fn stopped() -> bool {
    STOP.load(Relaxed)
}
fn fail(m: impl std::fmt::Display) -> ! {
    let m = m.to_string();
    if diary::on() {
        diary::gave_up(&m);
    } else {
        diary::tool(std::env::args().nth(1).as_deref().filter(|a| !a.starts_with('-')).unwrap_or("server"), &m);
    }
    diary::never();
    eprintln!("kalkidb: {m}");
    std::process::exit(1)
}
/// The options in the form of MongoDB's configuration file.
fn parsed(dir: &str, port: u16, bind: &str, auth: bool, tls: &tls::Options) -> Vec<u8> {
    use bson::{DOC, Write};
    let mut o = vec![];
    let all = o.begin();
    let net = o.begin_el(DOC, b"net");
    o.str("bindIp", bind);
    o.i32("port", port as i32);
    if !tls.mode.is_empty() {
        let t = o.begin_el(DOC, b"tls");
        tls.shown(&mut o);
        o.end(t);
    }
    o.end(net);
    if auth {
        let s = o.begin_el(DOC, b"security");
        o.str("authorization", "enabled");
        o.end(s);
    }
    let set = params::given();
    if set.len() > 5 {
        o.doc("setParameter", &set);
    }
    let s = o.begin_el(DOC, b"storage");
    o.str("dbPath", dir);
    o.end(s);
    o.end(all);
    o
}
/// The first user, as the environment names them.
fn root_user() -> Option<(String, String)> {
    let get = |k: &str| std::env::var(format!("KALKIDB_ROOT_{k}")).ok().filter(|v| !v.is_empty());
    let file = get("PASSWORD_FILE").map(|f| std::fs::read_to_string(&f).unwrap_or_else(|e| fail(format!("KALKIDB_ROOT_PASSWORD_FILE {f}: {e}"))).trim_end_matches(['\r', '\n']).to_string());
    match (get("USERNAME"), get("PASSWORD").or(file)) {
        (Some(n), Some(p)) => Some((n, p)),
        (None, None) => None,
        _ => fail("KALKIDB_ROOT_USERNAME and KALKIDB_ROOT_PASSWORD have to be set together"),
    }
}
/// Saves what can be read of a damaged database, and ends: with 0 when nothing was lost, with 2 when something was.
fn repair(from: &str, to: &str) -> ! {
    /// So many lines of a list are shown; all of them are in the file.
    const SHOWN: usize = 50;
    let done = store::repair::repair(from, to, |step| println!("{step}")).unwrap_or_else(|e| fail(format!("the repair failed: {}", e.msg)));
    println!("saved {} documents in {} collections to {to}", done.docs, done.colls);
    for (head, list) in [("Lost, or to be checked:", &done.lost), ("Good to know:", &done.notes)] {
        if !list.is_empty() {
            println!("\n{head}");
            list.iter().take(SHOWN).for_each(|l| println!("- {l}"));
            if list.len() > SHOWN {
                println!("- and {} more", list.len() - SHOWN);
            }
        }
    }
    println!("\nThe whole report is in {}", std::path::Path::new(to).join(store::repair::REPORT).display());
    std::process::exit(if done.lost.is_empty() { 0 } else { 2 })
}
/// Has the signals end the server in good order, and says how many files it may have open.
#[cfg(unix)]
fn handlers() -> u64 {
    // SAFETY: simple process settings; the handlers do only what they may.
    unsafe {
        for s in [libc::SIGTERM, libc::SIGINT] {
            libc::signal(s, on_signal as *const () as libc::sighandler_t);
        }
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        let mut a: libc::sigaction = std::mem::zeroed();
        a.sa_sigaction = on_bad_page as *const () as libc::sighandler_t;
        a.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
        libc::sigaction(libc::SIGBUS, &a, std::ptr::null_mut());
    }
    sys::raise_files()
}
#[cfg(windows)]
fn handlers() -> u64 {
    sys::on_stop(|| STOP.store(true, Relaxed));
    sys::on_bad_page(|addr| match log::place_of(addr) {
        Some((slot, at)) => eprintln!("fatal: data file {slot:05}.seg can't be read at byte {at}: the disk failed there"),
        None => eprintln!("fatal: memory at {addr:#x} can't be read"),
    });
    sys::most_files()
}
fn main() {
    if std::env::args().nth(1).as_deref() == Some("restore") {
        return restore::command(std::env::args().skip(2));
    }
    if std::env::args().nth(1).as_deref() == Some("backup") {
        return archive::command(std::env::args().skip(2));
    }
    if std::env::args().nth(1).as_deref() == Some("logs") {
        return diary::export::command(std::env::args().skip(2));
    }
    #[cfg(not(feature = "embed"))]
    if std::env::args().nth(1).as_deref() == Some("shell") {
        return shell::command(std::env::args().skip(2));
    }
    #[cfg(not(feature = "embed"))]
    if let Some(name) = std::env::args().nth(1).filter(|a| cli::is(a)) {
        cli::command(&name, std::env::args().skip(2))
    }
    // only a member of a set starts over, see pull::start_over
    #[cfg(windows)]
    if std::env::args().any(|a| a.split('=').next() == Some("--replSet")) {
        sys::keep();
    }
    let (mut dir, mut port, mut bind, mut auth) = ("data".to_string(), 27017u16, "127.0.0.1".to_string(), false);
    let root = root_user();
    auth |= root.is_some();
    let (mut dash, mut door) = (None, None);
    let (mut http, mut proxy) = (None, None);
    let (mut key, mut shrink) = (false, false);
    let mut max = None;
    let mut tls = tls::Options::default();
    let (mut set, mut oplog) = (None, 990u64);
    let mut fixed = None;
    let (mut role, mut config) = (mesh::Part::None, None);
    let (mut save, mut secret) = (None, None);
    let (mut logs, mut most, mut slow) = (None, None, 100);
    let mut plan = archive::Plan { to: String::new(), key: None, every: 10, full: 24.0, keep: 7.0 };
    let mut threads = std::thread::available_parallelism().map_or(1, |n| n.get()).max(LOOPS);
    let mut seen = std::collections::HashSet::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let (k, v) = a.split_once('=').map_or((a.clone(), None), |(k, v)| (k.into(), Some(v.to_string())));
        if k != "--setParameter" && !seen.insert(k.clone()) {
            fail(format!("{k} is given twice"));
        }
        let mut part = |p| {
            if std::mem::replace(&mut role, p) != mesh::Part::None {
                fail("only one of --shardsvr, --configsvr and --configdb can be given")
            }
        };
        let mut val = || v.clone().or_else(|| args.next()).unwrap_or_else(|| fail(format!("{k} needs a value")));
        match &k[..] {
            "--dbpath" => dir = val(),
            "--repairTo" => fixed = Some(val()),
            "--port" => port = val().parse().unwrap_or_else(|_| fail("--port needs a number")),
            "--bind_ip" => bind = val(),
            "--threads" => threads = val().parse().ok().filter(|n| (1..=1024).contains(n)).unwrap_or_else(|| fail("--threads needs a number from 1")),
            "--maxConns" => max = Some(val().parse::<i64>().ok().filter(|n| *n > 0).unwrap_or_else(|| fail("--maxConns needs a number from 1"))),
            "--columnMemory" => cols::limit(val().parse::<u64>().ok().filter(|n| *n < 1 << 40).unwrap_or_else(|| fail("--columnMemory needs a number of megabytes")) << 20),
            "--memoryLimit" => work::limit_indexes(val().parse::<u64>().ok().filter(|n| *n < 1 << 40).unwrap_or_else(|| fail("--memoryLimit needs a number of megabytes")) << 20),
            "--networkMessageCompressors" => {
                if !compress::choose(&val()) {
                    fail("--networkMessageCompressors takes snappy, zstd and zlib, separated by commas, or disabled");
                }
            }
            "--auth" => auth = true,
            "--compress" => shrink = true,
            "--backupTo" => save = Some(val()),
            "--backupKey" => secret = Some(vault::Key::read(&val()).unwrap_or_else(|e| fail(e))),
            "--backupEvery" => plan.every = val().parse().ok().filter(|n| (1..=3600).contains(n)).unwrap_or_else(|| fail("--backupEvery needs a number of seconds from 1 to 3600")),
            "--backupFull" => plan.full = val().parse().ok().filter(|n| (0.001..=8760.0).contains(n)).unwrap_or_else(|| fail("--backupFull needs a number of hours, up to 8760")),
            "--backupKeep" => plan.keep = val().parse().ok().filter(|n| (0.0..=36_500.0).contains(n)).unwrap_or_else(|| fail("--backupKeep needs a number of days, up to 36500")),
            "--replyMemory" => {
                let least = unread::LEAST_MB;
                unread::allow(val().parse::<usize>().ok().filter(|n| (least..1 << 30).contains(n)).unwrap_or_else(|| fail(format!("--replyMemory needs a number of megabytes from {least}"))) << 20)
            }
            "--logDir" => logs = Some(val()),
            "--logSize" => most = Some(val().parse::<u64>().ok().filter(|n| (10..1 << 20).contains(n)).unwrap_or_else(|| fail("--logSize needs a number of megabytes from 10"))),
            "--slowms" => slow = val().parse::<i64>().ok().filter(|n| (0..=3_600_000).contains(n)).unwrap_or_else(|| fail("--slowms needs a number of milliseconds up to 3600000")),
            "--dashboard" => dash = Some(val()),
            "--mcp" => door = Some(val()),
            "--http" => http = Some(val()),
            "--httpProxy" => proxy = Some(val()),
            "--agentHistory" => {
                let days = val().parse().ok().filter(|n| (0..=36_500).contains(n)).unwrap_or_else(|| fail("--agentHistory needs a number of days from 0 to 36500"));
                changes::DAYS.store(days, std::sync::atomic::Ordering::Relaxed);
            }
            "--shardsvr" => part(mesh::Part::Shard),
            "--configsvr" => part(mesh::Part::Config),
            "--configdb" => {
                part(mesh::Part::Router);
                config = Some(mesh::Set::new("config", &val()).unwrap_or_else(|e| fail(format!("--configdb {}", e.msg))));
            }
            "--keyFile" => {
                auth::read_key(&val()).unwrap_or_else(|e| fail(e));
                (auth, key) = (true, true);
            }
            "--replSet" => set = Some(val()).filter(|s| !s.is_empty()),
            "--oplogSize" => oplog = val().parse().ok().filter(|n| *n > 0).unwrap_or_else(|| fail("--oplogSize needs a number of megabytes")),
            "--setParameter" => params::startup(&val()).unwrap_or_else(|e| fail(e)),
            "--help" | "-h" => return println!("{USAGE}"),
            "--version" => return println!("{NAME}, MongoDB {} protocol", admin::VERSION),
            _ => tls.set(&k, &mut val).unwrap_or_else(|| Err(format!("unknown option {k}\n\n{USAGE}"))).unwrap_or_else(|e| fail(e)),
        }
    }
    if let Some(to) = fixed {
        if let Some(k) = seen.iter().find(|k| !["--dbpath", "--repairTo"].contains(&&k[..])) {
            fail(format!("--repairTo goes with --dbpath only, not with {k}"));
        }
        repair(&dir, &to)
    }
    if auth && set.is_some() && !key {
        fail("--keyFile is required when --auth is used with --replSet: with it, the members of the set sign in to each other");
    }
    if door.is_some() && !auth {
        fail("--mcp needs --auth: agents may do what the dashboard allows them, and without a sign-in anyone may do everything");
    }
    if door.is_some() && role != mesh::Part::None {
        fail("--mcp can't be used with --shardsvr, --configsvr or --configdb yet");
    }
    if http.is_some() && !auth {
        fail("--http needs --auth: without a sign-in, anyone who reaches the port may do everything");
    }
    if http.is_some() && role != mesh::Part::None {
        fail("--http can't be used with --shardsvr, --configsvr or --configdb yet");
    }
    if http.is_none() && proxy.is_some() {
        fail("--httpProxy goes with --http");
    }
    if save.is_none()
        && let Some(k) = ["--backupKey", "--backupEvery", "--backupFull", "--backupKeep"].iter().find(|k| seen.contains(**k))
    {
        fail(format!("{k} goes with --backupTo"));
    }
    if save.is_some() && role == mesh::Part::Router {
        fail("--configdb and --backupTo cannot be given together: a router keeps no data");
    }
    let apps = Arc::new(http::Door::new(proxy.as_deref().unwrap_or("")).unwrap_or_else(|e| fail(format!("--httpProxy: {e}"))));
    match role {
        mesh::Part::Shard | mesh::Part::Config if set.is_none() => fail("--shardsvr and --configsvr need --replSet"),
        mesh::Part::Router if set.is_some() => fail("--configdb and --replSet cannot be given together: a router keeps no data"),
        mesh::Part::Router if shrink => fail("--configdb and --compress cannot be given together: a router keeps no data"),
        _ if shrink && !sys::COMPRESSES => fail("--compress is not available on this system yet"),
        mesh::Part::Router if seen.contains("--dbpath") => fail("--configdb and --dbpath cannot be given together: a router keeps no data"),
        _ => {}
    }
    let mut own_dir = None;
    if role == mesh::Part::Router {
        // its few files are gone when it ends
        dir = std::env::temp_dir().join(format!("kalkidb-router-{}-{port}", std::process::id())).to_string_lossy().into_owned();
        own_dir = Some(dir.clone());
        let _ = std::fs::remove_dir_all(&dir);
    }
    if logs.as_deref() != Some("off") && (logs.is_some() || role != mesh::Part::Router) {
        diary::expect();
    }
    sys::set_up_memory();
    let files = handlers();
    mesh::be(role);
    let parsed = parsed(&dir, port, &bind, auth, &tls);
    server::say('I', "CONTROL", &format!("starting: process {}, data in {dir}, {threads} threads, {} MB of memory", std::process::id(), work::machine() >> 20));
    server::say('I', "CONTROL", &format!("options: {}", expr::json(&bson::El { t: bson::DOC, key: b"", v: &parsed })));
    let there = std::fs::read_dir(&dir).map(|d| d.flatten().any(|f| f.file_name() == "catalog" || f.path().extension().is_some_and(|x| x == "seg")));
    if diary::on() {
        let to = logs.map_or_else(|| std::path::Path::new(&dir).join(diary::DIR), Into::into);
        match diary::start(&to, most, &parsed) {
            Ok(mb) => server::say('I', "CONTROL", &format!("log files: {}, up to {mb} MB. kalkidb logs --help says how to send a time frame of them", to.display())),
            Err(e) => {
                diary::never();
                server::say('W', "CONTROL", &format!("there will be no log files: {}: {e}", to.display()));
            }
        }
    }
    let tls = tls::Tls::new(tls).unwrap_or_else(|e| fail(e));
    let start = std::time::Instant::now();
    let bad = |e: std::io::Error| -> ! { fail(format!("{dir}: {e}")) };
    let (repl, cut) = match set.map(|s| repl::Repl::load(&dir, &s).unwrap_or_else(|e| bad(e))) {
        Some((r, cut)) => (Some(Arc::new(r)), cut),
        None => (None, None),
    };
    let what = match there {
        Ok(true) => None,
        Ok(false) => Some("holds no data"),
        Err(_) => Some("does not exist"),
    };
    // (a router has none)
    if let Some(what) = what.filter(|_| role != mesh::Part::Router) {
        server::say('W', "STORAGE", &format!("{dir} {what}: starting without any. If there should be some, look for the folder or the disk it is on"));
    }
    let db = store::Db::open(&dir, repl.is_some(), cut).unwrap_or_else(|e| match &repl {
        Some(r) if log::is_damage(&e) && params::on("resyncAutomatically") && r.several() => {
            server::say('E', "STORAGE", &format!("{dir}: {e}"));
            let why = r.rescue(std::path::Path::new(&dir));
            fail(format!("{dir}: {e}. This member could not get the data from the others either: {why}"))
        }
        _ => bad(e),
    });
    diary::opened();
    if cut.is_some() {
        repl.as_ref().unwrap().was_cut().unwrap_or_else(|e| bad(e));
    }
    db.oplog.store(oplog << 20, Release);
    repl.iter().for_each(|r| r.limit(&db));
    state::load(&db).unwrap_or_else(|e| fail(format!("{dir}: {}", e.msg)));
    if repl.is_none() {
        out::sweep(&db);
    }
    let srv = Arc::new(cmd::Server::new(db, repl, auth, port, tls, max.unwrap_or(i64::MAX).min((files / 5 * 4).min(65536) as i64), (role != mesh::Part::None).then(|| mesh::Mesh::new(role, config))));
    if role != mesh::Part::None {
        mesh::meet(&srv);
    }
    let (n, docs) = {
        let c = srv.db.catalog().unwrap();
        (c.colls.len(), c.colls.values().map(|c| c.read().ids.count).sum::<usize>())
    };
    if let Some((name, pw)) = root.filter(|_| !srv.settled.load(Relaxed)) {
        if srv.repl.is_some() {
            fail("KALKIDB_ROOT_USERNAME can't make a user in a replica set: run rs.initiate() from this machine, then create the user");
        }
        web::make_root(&srv, &name, &pw).unwrap_or_else(|e| fail(format!("KALKIDB_ROOT_USERNAME: {}", e.msg)));
        server::say('I', "ACCESS", &format!("made the first user, {name}"));
    }
    if shrink {
        let at = srv.clone();
        std::thread::Builder::new().name("compress".into()).stack_size(1 << 20).spawn(move || at.db.log.shrink_loop()).unwrap_or_else(|e| bad(e));
    }
    if role != mesh::Part::Router && srv.db.log.narrow() {
        server::say('I', "STORAGE", &format!("this system gives a program less address space than others, so the data files can grow to {} GB here, not to 512", srv.db.log.most() >> 30));
    }
    let open = net::open(&bind, port).unwrap_or_else(|e| fail(e));
    let saving = save.map(|to| archive::start(&srv, archive::Plan { to, key: secret, ..plan }).unwrap_or_else(|e| bad(e)));
    recent::watch(slow);
    let mut doors = web::Doors::default();
    if let Some(at) = door {
        let all = web::listen(&at, auth).and_then(|l| {
            doors.agents = Some(l[0].local_addr()?);
            web::start(&srv, l, web::Kind::Agents(mcp::Door::default()))
        });
        all.unwrap_or_else(|e| fail(format!("--mcp {at}: {e}")));
    }
    if let Some(at) = http {
        let all = web::listen(&at, auth).and_then(|l| {
            let _ = http::DOOR.set(apps.clone());
            doors.apps = Some((l[0].local_addr()?, apps.clone()));
            web::start(&srv, l, web::Kind::Apps(apps))
        });
        all.unwrap_or_else(|e| fail(format!("--http {at}: {e}")));
    }
    let given = dash.is_some();
    // (a server in a sharded cluster has none unless it is asked for)
    let at = dash.or_else(|| port.checked_add(1000).filter(|_| role == mesh::Part::None).map(|p| format!("127.0.0.1:{p}"))).filter(|a| a != "off");
    if let Some(at) = at {
        match web::listen(&at, auth).and_then(|l| web::start(&srv, l, web::Kind::Pages(doors))) {
            Err(e) if given => fail(format!("--dashboard {at}: {e}")),
            Err(e) => server::say('I', "CONTROL", &format!("no dashboard: {at}: {e}. --dashboard names another address")),
            Ok(()) => {}
        }
    }
    let ready = || {
        let msg = format!(
            "{NAME}: {docs} documents in {n} collections, ready in {} ms on {bind}:{port} with {threads} threads{}",
            start.elapsed().as_millis(),
            if auth { "" } else { ", no sign-in required" }
        );
        server::say('I', "CONTROL", &msg);
    };
    let end = net::serve(srv.clone(), open, threads, parsed, ready);
    if let Some(s) = saving {
        srv.repl.iter().for_each(|r| r.commit(&srv)); // the last flush has just been made
        archive::finish(s);
    }
    if end.is_ok() {
        diary::stop("stopped");
    }
    own_dir.iter().for_each(|d| _ = std::fs::remove_dir_all(d));
    if let Err(e) = end {
        if sys::no_more_threads(&e) {
            fail("no more threads can be started: allow this user or container more of them (ulimit -u, TasksMax, pids limit)");
        }
        fail(format!("{bind}:{port}: {e}"));
    }
    server::say('I', "CONTROL", "stopped cleanly");
}

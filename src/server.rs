//! Commands about the server itself rather than its data.
use crate::admin::VERSION;
use crate::bson::*;
use crate::cmd::{self, Cx, Need, Spec};
use crate::err::*;
use crate::exec::now_ms;
use crate::store::{READS, USES, WRITES};
use crate::{params, status};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::*};
use std::sync::{LazyLock, Mutex, OnceLock};
use std::time::Duration;

pub fn spec(name: &str) -> Option<Spec> {
    use Need::*;
    Some(match name {
        "listCommands" => Spec(list_commands, None, false),
        "buildInfo" | "buildinfo" => Spec(build_info, Signed, false),
        "features" => Spec(features, Signed, false),
        "hostInfo" => Spec(host_info, Cluster("hostInfo"), false),
        "getCmdLineOpts" => Spec(cmd_line, Cluster("getCmdLineOpts"), false),
        "serverStatus" => Spec(status::server_status, Cluster("serverStatus"), true),
        "connPoolStats" => Spec(status::conn_pool_stats, Cluster("connPoolStats"), false),
        "dropConnections" => Spec(drop_connections, Cluster("dropConnections"), false),
        "top" => Spec(top, Cluster("top"), false),
        "lockInfo" => Spec(lock_info, Cluster("serverStatus"), false),
        "getLog" => Spec(get_log, Cluster("getLog"), false),
        "logRotate" => Spec(log_rotate, Cluster("logRotate"), false),
        "getParameter" => Spec(params::get_parameter, Cluster("getParameter"), false),
        "setParameter" => Spec(params::set_parameter, Cluster("setParameter"), false),
        "setFeatureCompatibilityVersion" => Spec(set_version, Cluster("setFeatureCompatibilityVersion"), false),
        "shutdown" => Spec(shutdown, Cluster("shutdown"), true),
        "createSearchIndexes" => Spec(search_indexes, Ns("createSearchIndexes"), false),
        "updateSearchIndex" => Spec(search_indexes, Ns("updateSearchIndex"), false),
        "dropSearchIndex" => Spec(search_indexes, Ns("dropSearchIndex"), false),
        "listSearchIndexes" => Spec(search_indexes, Ns("listSearchIndexes"), false),
        _ => return Option::None,
    })
}
/// The options of these commands, for the check of unknown ones.
pub fn options(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "buildInfo" | "buildinfo" | "hostInfo" | "getCmdLineOpts" | "lockInfo" | "getLog" | "logRotate" => &[],
        "features" => &["oidReset"],
        "dropConnections" => &["hostAndPort"],
        "setFeatureCompatibilityVersion" => &["confirm", "fromConfigServer", "dryRun", "downgradeOnDiskChanges", "phase", "timestamp"],
        "shutdown" => &["force", "timeoutSecs"],
        "createSearchIndexes" => &["indexes"],
        "updateSearchIndex" => &["id", "name", "definition"],
        "dropSearchIndex" | "listSearchIndexes" => &["id", "name"],
        _ => return None,
    })
}

/// What stands where MongoDB has the commit it was built from.
pub const BUILD: &str = concat!("kalkidb-", env!("CARGO_PKG_VERSION"));
/// What MongoDB says about its commands: a name, letters for what holds of it, and the help text.
const TABLE: &str = include_str!("commands.txt");

/// The names of all commands of MongoDB, in order.
pub fn names() -> &'static [&'static str] {
    static NAMES: LazyLock<Vec<&str>> = LazyLock::new(|| TABLE.lines().filter_map(|l| l.split(' ').next()).collect());
    &NAMES
}
/// Where a command stands among those names.
pub fn place(name: &str) -> Option<usize> {
    names().binary_search(&name).ok()
}
/// The same, without a search for the most frequent ones.
pub fn hot(name: &str) -> Option<usize> {
    static HOT: LazyLock<[Option<usize>; 5]> = LazyLock::new(|| ["find", "insert", "update", "delete", "getMore"].map(place));
    match name {
        "find" => HOT[0],
        "insert" => HOT[1],
        "update" => HOT[2],
        "delete" => HOT[3],
        "getMore" => HOT[4],
        _ => place(name),
    }
}
/// Is this a command for the admin database alone?
pub fn admin_only(name: &str) -> bool {
    static NAMES: LazyLock<Vec<bool>> = LazyLock::new(|| TABLE.lines().map(|l| l.split_once(' ').is_some_and(|(_, r)| r.starts_with('a'))).collect());
    matches!(name, "createBackup" | "manageApiKeys") || place(name).is_some_and(|i| NAMES[i])
}
/// The commands about Atlas Search, which only Atlas has.
fn search_indexes(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.ns()?;
    let name = cx.name;
    let missing = |f: &str| crate::err::missing(&format!("{name}.{f}"));
    match name {
        "createSearchIndexes" => {
            let Some(l) = get(cx.body, b"indexes") else { return missing("indexes") };
            if l.t != ARRAY {
                return err(TYPE, format!("BSON field '{name}.indexes' is the wrong type '{}', expected type 'array'", type_name(l.t)));
            }
            if iter(l.v).any(|i| i.t == DOC && get(i.v, b"definition").is_none()) {
                return missing("indexes.definition");
            }
        }
        "updateSearchIndex" if get(cx.body, b"definition").is_none() => return missing("definition"),
        _ => {}
    }
    err(crate::stage::NEEDS_ATLAS, crate::info::no_search_indexes())
}
fn list_commands(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let d = o.begin_el(DOC, b"commands");
    for l in TABLE.lines() {
        let mut w = l.splitn(3, ' ');
        let (name, traits, help) = (w.next().unwrap_or(""), w.next().unwrap_or(""), w.next().unwrap_or(""));
        if cmd::spec(name).is_none() {
            continue;
        }
        let is = |c: char| traits.contains(c);
        let x = o.begin_el(DOC, name.as_bytes());
        o.str("help", &help.replace("\\n", "\n"));
        o.bool("requiresAuth", is('r'));
        o.bool("requiresAuthzChecks", is('z'));
        o.bool("secondaryOk", is('s'));
        o.bool("adminOnly", is('a'));
        if is('o') {
            o.bool("secondaryOverrideOk", true);
        }
        let api = |c| V::array(is(c).then(|| V::str("1"))).b;
        o.raw(ARRAY, b"apiVersions", &api('1'));
        o.raw(ARRAY, b"deprecatedApiVersions", &api('d'));
        o.end(x);
    }
    o.end(d);
    Ok(())
}

// ---- the log ----

/// The last lines of the log, and the warnings of the start.
static LOG: Mutex<(u64, VecDeque<String>, Vec<String>)> = Mutex::new((0, VecDeque::new(), Vec::new()));

static INSIDE: AtomicBool = AtomicBool::new(false);
type Hears = Box<dyn Fn(&str) + Send>;
static HEARS: Mutex<Option<Hears>> = Mutex::new(None);
/// From here on the log goes to the application that the database runs in, if that wants it, and not to standard error.
pub fn inside() {
    INSIDE.store(true, Relaxed);
}
/// Does the database run inside an application?
pub fn is_inside() -> bool {
    INSIDE.load(Relaxed)
}
/// Why something cannot be had without a replica set: in MongoDB's words, or for an application.
pub fn no_set(theirs: &'static str) -> &'static str {
    if INSIDE.load(Relaxed) { "transactions, retryable writes and change streams need a database that is opened with the option for transactions" } else { theirs }
}
/// Somebody hears the log, or is about to.
static HEARD: AtomicBool = AtomicBool::new(false);
/// Commands that run while nobody does.
static UNHEARD: AtomicUsize = AtomicUsize::new(0);
/// Changing who hears, one at a time.
static ONE: Mutex<()> = Mutex::new(());
/// See embed::renew.
#[cfg(feature = "embed")]
pub fn forked() {
    use crate::embed::renew;
    renew(&LOG, (0, VecDeque::new(), vec![]));
    renew(&MACHINE, None);
    renew(&ONE, ());
    renew(&HEARS, None);
    UNHEARD.store(0, SeqCst); // those commands are not in this process
}
/// Who gets the lines of the log.
pub fn hear(f: Option<Hears>) {
    inside();
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let some = f.is_some();
    if some {
        HEARD.store(true, SeqCst);
        while UNHEARD.load(SeqCst) > 0 {
            std::thread::sleep(Duration::from_micros(20));
        }
    }
    *HEARS.lock().unwrap_or_else(|e| e.into_inner()) = f;
    HEARD.store(some, SeqCst);
}
/// Runs a command whose caller has what a hearer may wait for, such as the lock of Python's interpreter. Any lock in here may
/// belong to a thread that is telling a line, so nobody may hear it before the command has ended. None: somebody does already.
pub fn unheard<T>(f: impl FnOnce() -> T) -> Option<T> {
    UNHEARD.fetch_add(1, SeqCst);
    let r = (!HEARD.load(SeqCst)).then(f);
    UNHEARD.fetch_sub(1, SeqCst);
    r
}
/// Writes a line where the operator sees it.
pub fn tell(line: std::fmt::Arguments) {
    if !INSIDE.load(Relaxed) {
        return std::eprintln!("{line}");
    }
    match &*HEARS.lock().unwrap_or_else(|e| e.into_inner()) {
        Some(f) => f(&line.to_string()),
        // the database has failed, and somebody will ask why
        None if line.to_string().starts_with("fatal") => std::eprintln!("kalkidb: {line}"),
        None => {}
    }
}
/// Writes to the log: the severity (I, W, E), the part of the server that speaks, and what it has to say.
pub fn say(severity: char, part: &str, msg: &str) {
    eprintln!("{}{msg}", if severity == 'W' { "WARNING: " } else { "" });
    let mut text = String::new();
    for c in msg.chars() {
        match c {
            '"' | '\\' => text.extend(['\\', c]),
            c if c < ' ' => text.push_str(&format!("\\u{:04x}", c as u32)),
            c => text.push(c),
        }
    }
    let at = crate::date_format::iso(now_ms(), "+00:00").unwrap_or_default();
    let ctx = std::thread::current().name().unwrap_or("main").to_string();
    let line = format!(r#"{{"t":{{"$date":"{at}"}},"s":"{severity}","c":"{part}","id":0,"ctx":"{ctx}","msg":"{text}"}}"#);
    let mut log = LOG.lock().unwrap_or_else(|e| e.into_inner());
    // an application never reads a command line, so PARSED stays unset there: hence the limit
    if severity == 'W' && PARSED.get().is_none() && log.2.len() < 1024 {
        log.2.push(line.clone());
    }
    log.0 += 1;
    log.1.push_back(line);
    if log.1.len() > 1024 {
        log.1.pop_front();
    }
}
fn get_log(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("getLog", "s!")])?;
    let name = cx.arg.as_str().unwrap_or("");
    let log = LOG.lock().unwrap();
    let (all, lines): (u64, Vec<&String>) = match name {
        "*" => {
            o.raw(ARRAY, b"names", &V::array([V::str("global"), V::str("startupWarnings")]).b);
            return Ok(());
        }
        "global" => (log.0, log.1.iter().collect()),
        "startupWarnings" => (log.2.len() as u64, log.2.iter().collect()),
        _ => return err(96, format!("No log named '{name}'")),
    };
    o.int("totalLinesWritten", all as i64);
    o.raw(ARRAY, b"log", &V::array(lines.into_iter().map(|l| V::str(l))).b);
    Ok(())
}
/// The log goes to standard error, so there is no file to start anew.
fn log_rotate(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    match cx.arg.as_str() {
        Some("server") => Ok(()),
        Some(_) => err(4, "Log rotation failed due to one or more errors"),
        None if cx.arg.is_num() || cx.arg.t == BOOL => Ok(()),
        None => err(TYPE, format!("BSON field 'logRotate.logRotate' is the wrong type '{}', expected types '[bool, string]'", type_name(cx.arg.t))),
    }
}

// ---- what the server is ----

fn build_info(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.str("version", VERSION);
    o.raw(ARRAY, b"versionArray", &V::array(VERSION.split('.').map(|x| V::i32(x.parse().unwrap_or(0))).chain([V::i32(0)])).b);
    o.str("gitVersion", BUILD);
    o.raw(ARRAY, b"modules", EMPTY);
    o.str("allocator", "system");
    o.str("javascriptEngine", "kalkidb");
    o.str("sysinfo", "deprecated");
    let d = o.begin_el(DOC, b"openssl");
    o.str("running", "rustls");
    o.str("compiled", "rustls");
    o.end(d);
    let d = o.begin_el(DOC, b"buildEnvironment");
    o.str("distarch", std::env::consts::ARCH);
    o.str("target_arch", std::env::consts::ARCH);
    o.str("target_os", std::env::consts::OS);
    o.end(d);
    o.i32("bits", 64);
    o.bool("debug", cfg!(debug_assertions));
    o.i64("maxBsonObjectSize", crate::store::MAX_DOC as i64);
    o.raw(ARRAY, b"storageEngines", &V::array([V::str("kalkidb")]).b);
    o.bool("opentelemetry", false);
    Ok(())
}
static MACHINE: Mutex<Option<i32>> = Mutex::new(None);
fn features(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let new = || (crate::expr::random_u64() >> 33) as i32;
    let mut m = MACHINE.lock().unwrap();
    let old = *m.get_or_insert_with(new);
    let d = o.begin_el(DOC, b"js");
    o.bool("utf8", true);
    o.end(d);
    if get(cx.body, b"oidReset").is_some_and(|e| e.truthy()) {
        o.i32("oidMachineOld", old);
        *m = Some(new());
    }
    o.i32("oidMachine", m.unwrap_or(old));
    Ok(())
}
/// A number, in most cases of kilobytes, from a file with lines such as "MemTotal: 1 kB".
pub fn proc_kb(file: &str, key: &str) -> i64 {
    let t = std::fs::read_to_string(file).unwrap_or_default();
    t.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse().ok()).unwrap_or(0)
}
fn host_info(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let read = |f: &str| std::fs::read_to_string(f).unwrap_or_default().trim().to_string();
    let cpus = read("/proc/cpuinfo");
    let of = |k: &str| cpus.lines().filter_map(|l| l.split_once(':')).find(|(n, _)| n.trim() == k).map_or("", |x| x.1.trim()).to_string();
    let different = |k: &str| {
        let mut v: Vec<&str> = cpus.lines().filter_map(|l| l.split_once(':')).filter(|(n, _)| n.trim() == k).map(|x| x.1).collect();
        v.sort_unstable();
        v.dedup();
        v.len().max(1) as i64
    };
    // SAFETY: plain queries.
    let (cores, page, pages) = unsafe { (libc::sysconf(libc::_SC_NPROCESSORS_ONLN), libc::sysconf(libc::_SC_PAGESIZE), libc::sysconf(libc::_SC_PHYS_PAGES)) };
    let sockets = different("physical id");
    let nodes = std::fs::read_dir("/sys/devices/system/node").map_or(1, |d| d.flatten().filter(|e| e.file_name().to_string_lossy().strip_prefix("node").is_some_and(|n| n.parse::<u32>().is_ok())).count().max(1));
    let d = o.begin_el(DOC, b"system");
    o.date("currentTime", now_ms());
    o.str("hostname", &cx.srv.host());
    o.i32("cpuAddrSize", 64);
    o.i64("memSizeMB", (pages * page) >> 20);
    o.i64("memLimitMB", (crate::work::machine() >> 20) as i64);
    o.i32("numCores", cores as i32);
    o.i32("numCoresAvailableToProcess", std::thread::available_parallelism().map_or(1, |n| n.get()) as i32);
    o.int("numPhysicalCores", sockets * of("cpu cores").parse().unwrap_or(cores / sockets));
    o.int("numCpuSockets", sockets);
    o.str("cpuArch", std::env::consts::ARCH);
    o.bool("numaEnabled", nodes > 1);
    o.int("numNumaNodes", nodes as i64);
    o.end(d);
    let release = read("/etc/os-release");
    let about = |k: &str| release.lines().find_map(|l| l.strip_prefix(k)).map(|v| v.trim_matches('"').to_string());
    let d = o.begin_el(DOC, b"os");
    o.str("type", "Linux");
    o.str("name", &about("NAME=").unwrap_or("Linux".into()));
    o.str("version", &about("VERSION_ID=").unwrap_or(read("/proc/sys/kernel/osrelease")));
    o.end(d);
    let d = o.begin_el(DOC, b"extra");
    o.str("versionString", &read("/proc/version"));
    // SAFETY: both are fixed texts, or absent.
    let (libc, rseq) = unsafe { (std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()), libc::dlsym(libc::RTLD_DEFAULT, c"__rseq_size".as_ptr()) as *const u32) };
    o.str("libcVersion", &libc.to_string_lossy());
    o.str("kernelVersion", &read("/proc/sys/kernel/osrelease"));
    o.str("cpuString", &of("model name"));
    o.str("cpuFrequencyMHz", &of("cpu MHz"));
    o.str("cpuFeatures", &of("flags"));
    o.i64("pageSize", page);
    o.int("numPages", pages);
    o.int("maxOpenFiles", proc_limit());
    // which of the values between spaces is in brackets
    let set = |f: &str| read(&format!("/sys/kernel/mm/transparent_hugepage/{f}")).split(['[', ']']).nth(1).unwrap_or("").to_string();
    o.str("thp_enabled", &set("enabled"));
    o.str("thp_defrag", &set("defrag"));
    o.str("thp_max_ptes_none", &read("/sys/kernel/mm/transparent_hugepage/khugepaged/max_ptes_none"));
    o.str("overcommit_memory", &read("/proc/sys/vm/overcommit_memory"));
    // SAFETY: the C library keeps this number for as long as the program runs.
    o.bool("glibc_rseq_present", !rseq.is_null() && unsafe { *rseq } > 0);
    o.bool("glibc_pthread_rseq_disabled", std::env::var("GLIBC_TUNABLES").is_ok_and(|t| t.contains("glibc.pthread.rseq=0")));
    let a = o.begin_el(ARRAY, b"mountInfo");
    for (i, l) in read("/proc/self/mountinfo").lines().enumerate() {
        // the number of further fields varies, and a dash ends them
        let (l, rest) = l.split_once(" - ").unwrap_or((l, ""));
        let (f, g): (Vec<&str>, Vec<&str>) = (l.splitn(7, ' ').collect(), rest.split(' ').collect());
        let (f, g) = (|i: usize| f.get(i).copied().unwrap_or(""), |i: usize| g.get(i).copied().unwrap_or(""));
        let (major, minor) = f(2).split_once(':').unwrap_or_default();
        let d = o.begin_el(DOC, &idx(i));
        for (k, v) in [("mountId", f(0)), ("parentId", f(1)), ("major", major), ("minor", minor)] {
            o.i32(k, v.parse().unwrap_or(0));
        }
        for (k, v) in [("root", f(3)), ("mountPoint", f(4)), ("options", f(5)), ("fields", f(6)), ("type", g(0)), ("source", g(1)), ("superOpt", g(2))] {
            o.str(k, v);
        }
        o.end(d);
    }
    o.end(a);
    o.end(d);
    Ok(())
}
fn proc_limit() -> i64 {
    // SAFETY: a plain query into a zeroed record.
    unsafe {
        let mut r: libc::rlimit = std::mem::zeroed();
        libc::getrlimit(libc::RLIMIT_NOFILE, &mut r);
        r.rlim_cur.min(i64::MAX as u64) as i64
    }
}
/// The command line as a document, as getCmdLineOpts shows it. Set once the server is ready.
pub static PARSED: OnceLock<Vec<u8>> = OnceLock::new();
/// The arguments of this process. Passwords are left out.
fn arguments() -> Vec<String> {
    const SECRET: [&str; 4] = ["--tlsCertificateKeyFilePassword", "--tlsClusterPassword", "--sslPEMKeyPassword", "--sslClusterPassword"];
    let (mut v, mut hide) = (vec![], false);
    for a in std::env::args() {
        let secret = a.split_once('=').filter(|(k, _)| SECRET.contains(k)).map(|(k, _)| format!("{k}=<password>"));
        let next = SECRET.contains(&&a[..]);
        v.push(if hide { "<password>".into() } else { secret.unwrap_or(a) });
        hide = next && !hide;
    }
    v
}
fn cmd_line(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.raw(ARRAY, b"argv", &V::array(arguments().iter().map(|a| V::str(a))).b);
    o.doc("parsed", PARSED.get().map_or(EMPTY, |p| p));
    Ok(())
}

// ---- small ones ----

/// Commands here take no locks that others could wait for long.
fn lock_info(_: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    o.raw(ARRAY, b"lockInfo", EMPTY);
    Ok(())
}
/// Closes the server's own connections to others, of which there are none.
fn drop_connections(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("hostAndPort", "a!")])?;
    for (i, h) in get(cx.body, b"hostAndPort").iter().flat_map(|a| a.items()).enumerate() {
        if h.is_nullish() {
            continue;
        }
        let Some(s) = h.as_str() else { return err(TYPE, format!("BSON field 'dropConnections.hostAndPort.{i}' is the wrong type '{}', expected type 'string'", type_name(h.t))) };
        // [::1]:27017 has colons of its own
        let (name, port) = match s.rfind(']') {
            Some(i) => (&s[..=i], s[i + 1..].strip_prefix(':')),
            None => s.split_once(':').map_or((s, None), |(h, p)| (h, Some(p))),
        };
        if name.is_empty() {
            return err(PARSE, format!("Empty host component parsing HostAndPort from \"{s}\""));
        }
        if port.is_some_and(|p| !p.parse::<u16>().is_ok_and(|n| n > 0)) {
            return err(PARSE, format!("Bad digit or port number out of range parsing HostAndPort from \"{s}\""));
        }
    }
    Ok(())
}
/// Data files have one format, so all there is to do is to agree.
fn set_version(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    if let Some(e) = get(cx.body, b"confirm").filter(|e| !e.is_nullish() && e.t != BOOL && !e.is_num()) {
        return err(TYPE, format!("BSON field 'setFeatureCompatibilityVersion.confirm' is the wrong type '{}', expected types '[double, decimal, bool, int, long]'", type_name(e.t)));
    }
    cx.fields(&[("setFeatureCompatibilityVersion", "s!")])?;
    let v = cx.arg.as_str().unwrap_or("");
    if !matches!(v, crate::admin::FCV | "8.3" | "8.0") {
        return err(4926900, format!("Invalid feature compatibility version value '{v}'. Expected one of the following versions: ''9.0', '8.3', '8.0'."));
    }
    if !get(cx.body, b"confirm").is_some_and(|c| c.truthy()) {
        return err(7369100, "To proceed with the FCV downgrade, please re-run this command with 'confirm: true'.");
    }
    if v != crate::admin::FCV {
        return err(20, "this server always works as version 9.0");
    }
    Ok(())
}
fn shutdown(cx: &mut Cx, _: &mut Vec<u8>) -> Res<()> {
    cx.fields(&[("force", "f"), ("timeoutSecs", "n")])?;
    say('I', "COMMAND", "asked to stop");
    cx.srv.repl.iter().for_each(|r| r.leave(cx.srv));
    cx.srv.quit.store(true, Release);
    Ok(())
}

/// How often and for how long commands used each collection.
fn top(cx: &mut Cx, o: &mut Vec<u8>) -> Res<()> {
    let all: Vec<_> = cx.srv.db.catalog()?.colls.values().map(|c| (c.ns.clone(), c.used())).filter(|c| c.1.iter().any(|n| *n > 0)).collect();
    let t = o.begin_el(DOC, b"totals");
    o.str("note", "all times in microseconds");
    for (ns, n) in all {
        let kinds = |pick: &[usize]| [0, 1].map(|i| pick.iter().map(|k| n[2 * k + i]).sum::<u64>());
        let c = o.begin_el(DOC, ns.as_bytes());
        for (name, pick) in [("total", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9][..]), ("readLock", &READS), ("writeLock", &WRITES), (USES[0], &[0]), (USES[1], &[1]), (USES[2], &[2]), (USES[3], &[3]), (USES[4], &[4]), (USES[5], &[5, 6, 7, 8, 9])] {
            let [count, time] = kinds(pick);
            let x = o.begin_el(DOC, name.as_bytes());
            o.int("time", time as i64);
            o.int("count", count as i64);
            o.end(x);
        }
        o.end(c);
    }
    o.end(t);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An application never reads a command line, so what it warns about must not pile up for as long as it runs.
    #[test]
    fn startup_warnings_have_an_end() {
        for i in 0..1100 {
            say('W', "CONTROL", &format!("warning {i}"));
        }
        assert!(LOG.lock().unwrap().2.len() <= 1024);
    }
}

//! The program: which part of it is asked for, and how a server starts, runs and ends.
mod jobs;
mod options;
mod signals;

use crate::commands::history;
use crate::commands::table;
use crate::types::show;
use crate::base::cluster_part;
use crate::base::cluster_part::Part;
use crate::backups::{self, keeper, restore, tool};
use crate::base::stop::{on_quit, quit};
use crate::base::{sys, work};
use crate::base::report::say;
use crate::commands::{cmd::Server, diary, kept, params, recent, state};
use crate::doors::{self, agents, dashboard, files, http, metrics, s3, sftp, web_server};
use crate::network::{net, tls::Tls, unread};
use crate::pipeline::stages::out;
use crate::replication::{self, repl::Repl};
use crate::sharding::{afar, analyze, cluster, mesh, prepare, router, shard};
use crate::storage::{cols, log, store, store::Db};
use crate::terminal::{cli, shell};
use crate::types::bson::{DOC, El};
use options::{NAME, Options};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering::*;
use std::time::Instant;

/// Most clients at a time on a machine that lets a program open any number of files.
const MOST_CLIENTS: u64 = 65536;

pub fn main() {
    on_quit(note_quit);
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("restore") => restore::command(args),
        // (what restoreBackup starts, to read a backup in a process of its own)
        Some("restore-stream") => {
            bring_commands();
            backups::online::stream()
        }
        Some("backup") => tool::command(args),
        Some("logs") => diary::export::command(args),
        Some("shell") => shell::command(args),
        Some(name) if cli::is(name) => cli::command(name, args),
        _ => serve(),
    }
}
/// Has the log files say why the program ends: those of the server, or the one of the shell and the other tools.
fn note_quit(m: &str) {
    if diary::on() {
        diary::gave_up(m);
    } else {
        diary::tool(std::env::args().nth(1).as_deref().filter(|a| !a.starts_with('-')).unwrap_or("server"), m);
    }
    diary::never();
}
/// Saves what can be read of a damaged database, and ends: with 0 when nothing was lost, with 2 when something was.
fn repair(from: &str, to: &str) -> ! {
    /// So many lines of a list are shown; all of them are in the file.
    const SHOWN: usize = 50;
    let done = store::repair::repair(from, to, |step| println!("{step}")).unwrap_or_else(|e| quit(format!("the repair failed: {}", e.msg)));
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
fn serve() {
    // only a member of a set starts over, see pull::start_over
    #[cfg(windows)]
    if std::env::args().any(|a| a.split('=').next() == Some("--replSet")) {
        sys::keep();
    }
    let mut o = Options::read(std::env::args().skip(1));
    if let Some(to) = o.repair_to.take() {
        // stored files may lie on drives of other machines
        _ = Tls::new(std::mem::take(&mut o.tls)).unwrap_or_else(|e| quit(e));
        bring_commands();
        crate::doors::files::lend::ready(&[]);
        repair(&o.dir, &to)
    }
    apply(&o);
    bring_commands();
    crate::doors::files::lend::ready(&o.files_lent);
    if o.part == Part::Router {
        // a new one, or none: what is there already is somebody else's
        sys::new_private_dir(std::path::Path::new(&o.dir)).unwrap_or_else(|e| quit(format!("{}: {e}", o.dir)));
    }
    if o.log_dir.as_deref() != Some("off") && (o.log_dir.is_some() || o.part != Part::Router) {
        diary::expect();
    }
    sys::set_up_memory();
    let files = signals::handlers();
    cluster_part::be(o.part);
    let shown = o.shown();
    say('I', "CONTROL", &format!("starting: process {}, data in {}, {} threads, {} MB of memory", std::process::id(), o.dir, o.threads, work::machine() >> 20));
    say('I', "CONTROL", &format!("options: {}", show::json(&El { t: DOC, key: b"", v: &shown })));
    if crate::commands::params::on("enableTestCommands") {
        say('W', "CONTROL", "enableTestCommands is on: this server is for tests only. Whoever may set parameters can make its commands fail");
    }
    warn_of(&o);
    let there = holds_data(&o.dir);
    start_logs(&o, &shown);
    let tls = Tls::new(std::mem::take(&mut o.tls)).unwrap_or_else(|e| quit(e));
    tls.iter().for_each(|t| t.warn());
    if (o.set.is_some() || o.part != Part::None)
        && let Some(why) = tls.as_ref().and_then(|t| t.misfit())
    {
        say('E', "NETWORK", &format!("the other servers of this set or cluster turn this one away if they have the same files, and it can't connect to them: {why}. See docs/security.md, \"The network\""));
    }
    let start = Instant::now();
    let (db, repl) = open(&o, there);
    if !o.auth && o.part != Part::Router
        && let Some(u) = db.catalog().ok().and_then(|c| Some(format!("{} users, such as {}", c.users.len(), c.users.first()?.name)))
    {
        say('W', "ACCESS", &format!("this database has {u}, but anyone who can reach the server can do everything without signing in: start it with --auth"));
    }
    let clients = o.clients.unwrap_or(i64::MAX).min((files / 5 * 4).min(MOST_CLIENTS) as i64);
    let mesh = (o.part != Part::None).then(|| mesh::Mesh::new(o.part, o.config.as_deref(), &db).unwrap_or_else(|e| quit(format!("--configdb {}", e.msg))));
    let srv = Arc::new(Server::new(db, repl, o.auth, o.port, tls, clients, mesh));
    if o.part != Part::None {
        mesh::meet(&srv);
    }
    afar::meet(&srv);
    match history::History::open(&Path::new(&o.dir).join(history::DIR)) {
        Ok(h) => _ = srv.history.set(h),
        Err(e) => say('W', "CONTROL", &format!("there will be no change log: {e}")),
    }
    if o.part == Part::Shard {
        srv.repl.iter().for_each(|r| r.take_up_with(prepare::reopen));
    }
    let all = srv.db.colls();
    let (colls, docs) = (all.len(), all.iter().map(|c| c.read().ids.count).sum::<usize>());
    make_root(&o, &srv);
    if let Some(p) = o.proxies.take() {
        net::believe(p);
    }
    if o.auth && srv.repl.is_none() && !srv.settled.load(Relaxed) {
        crate::commands::first::tell();
    }
    files_in_background(&o, &srv);
    let listeners = net::open(&o.bind, o.port).unwrap_or_else(|e| quit(e));
    if o.port == 0 {
        // (the system has chosen one)
        o.port = listeners[0].local_addr().map_or(0, |a| a.port());
    }
    backups::online::tidy(&srv.db.dir);
    let saving = o.backup.take().map(|plan| keeper::start(&srv, plan).unwrap_or_else(|e| bad(&o, e)));
    recent::watch(o.slow_ms);
    // (a router's folder is gone when it ends)
    if o.part != Part::Router {
        kept::load(Path::new(&o.dir), |name| o.names(name));
    }
    open_doors(&mut o, &srv);
    let ready = || {
        let free = if o.auth { "" } else { ", no sign-in required" };
        let took = start.elapsed().as_millis();
        say('I', "CONTROL", &format!("{NAME}: {docs} documents in {colls} collections, ready in {took} ms on {}:{} with {} threads{free}", o.bind, o.port, o.threads));
    };
    let end = net::serve(srv.clone(), listeners, o.threads, shown, jobs::of(&srv), ready);
    srv.db.blobs.stop_drives();
    if let Some(s) = saving {
        srv.repl.iter().for_each(|r| r.commit(&srv)); // the last flush has just been made
        s.finish();
    }
    if end.is_ok() {
        diary::stop("stopped");
    }
    if o.part == Part::Router {
        let _ = std::fs::remove_dir_all(&o.dir);
    }
    if let Err(e) = end {
        if sys::no_more_threads(&e) {
            quit("no more threads can be started: allow this user or container more of them (ulimit -u, TasksMax, pids limit)");
        }
        quit(format!("{}:{}: {e}", o.bind, o.port));
    }
    say('I', "CONTROL", "stopped cleanly");
}
fn bring_commands() {
    table::bring(&[replication::COMMANDS, backups::COMMANDS, analyze::COMMANDS, cluster::COMMANDS, shard::COMMANDS, router::COMMANDS, doors::COMMANDS]);
    crate::commands::spread::set_keeper(agents::KEEPER);
}
/// Something is wrong with the data directory.
fn bad(o: &Options, e: impl std::fmt::Display) -> ! {
    quit(format!("{}: {e}", o.dir))
}
/// Hands the limits to the modules that keep them.
fn apply(o: &Options) {
    o.column_memory.into_iter().for_each(cols::limit);
    o.index_memory.into_iter().for_each(work::limit_indexes);
    o.reply_memory.into_iter().for_each(unread::allow);
    o.agent_history.into_iter().for_each(|days| agents::keep_days(days));
}
/// Options that work, and that whoever gave them may take for more than they are.
fn warn_of(o: &Options) {
    if ["--tlsCertificateKeyFilePassword", "--tlsClusterPassword"].iter().any(|k| o.given.contains(*k)) {
        say('W', "ACCESS", "the password of a private key is on the command line, where other users of this machine can read it: put it in a file, and name that with --tlsCertificateKeyFilePasswordFile or --tlsClusterPasswordFile");
    }
    let doors = [("--dashboard", &o.dashboard), ("--http", &o.http), ("--s3", &o.s3), ("--mcp", &o.mcp), ("--metrics", &o.metrics), ("--sftp", &o.sftp)];
    let open: Vec<&str> = doors.iter().filter(|d| d.1.as_deref().is_some_and(|a| a != "off")).map(|d| d.0).collect();
    if o.tls.guards() && !open.is_empty() {
        say('W', "ACCESS", &format!("clients of the database need a certificate, but those of {} do not: there a password or a key is enough", open.join(", ")));
    }
}
/// Is there a database in this directory?
fn holds_data(dir: &str) -> io::Result<bool> {
    Ok(std::fs::read_dir(dir)?.flatten().any(|f| f.file_name() == "catalog" || f.path().extension().is_some_and(|x| x == "seg")))
}
/// Opens the log files, if there are to be any. A server without them runs all the same.
fn start_logs(o: &Options, shown: &[u8]) {
    if !diary::on() {
        return;
    }
    let to = o.log_dir.as_ref().map_or_else(|| Path::new(&o.dir).join(diary::DIR), Into::into);
    match diary::start(&to, o.log_mb, shown) {
        Ok(mb) => say('I', "CONTROL", &format!("log files: {}, up to {mb} MB. kalkidb logs --help says how to send a time frame of them", to.display())),
        Err(e) => {
            diary::never();
            say('W', "CONTROL", &format!("there will be no log files: {}: {e}", to.display()));
        }
    }
}
/// Opens the database, and what it knows of its replica set.
fn open(o: &Options, there: io::Result<bool>) -> (Arc<Db>, Option<Arc<Repl>>) {
    let (repl, cut) = match o.set.as_ref().map(|s| Repl::load(&o.dir, s).unwrap_or_else(|e| bad(o, e))) {
        Some((r, cut)) => (Some(Arc::new(r)), cut),
        None => (None, None),
    };
    let what = match there {
        Ok(true) => None,
        Ok(false) => Some("holds no data"),
        Err(_) => Some("does not exist"),
    };
    // (a router has none)
    if let Some(what) = what.filter(|_| o.part != Part::Router) {
        say('W', "STORAGE", &format!("{} {what}: starting without any. If there should be some, look for the folder or the disk it is on", o.dir));
    }
    let db = Db::open(&o.dir, repl.is_some(), cut).unwrap_or_else(|e| match &repl {
        Some(r) if log::is_damage(&e) && params::on("resyncAutomatically") && r.several() => {
            say('E', "STORAGE", &format!("{}: {e}", o.dir));
            let why = r.rescue(Path::new(&o.dir));
            bad(o, format!("{e}. This member could not get the data from the others either: {why}"))
        }
        _ => bad(o, e),
    });
    diary::opened();
    if cut.is_some() {
        repl.as_ref().unwrap().was_cut().unwrap_or_else(|e| bad(o, e));
    }
    db.keep_oplog(o.oplog_mb << 20);
    repl.iter().for_each(|r| r.limit(&db));
    state::load(&db).unwrap_or_else(|e| bad(o, e.msg));
    if repl.is_none() {
        out::sweep(&db);
    }
    (db, repl)
}
/// Makes the user that the environment names, if there are no users yet.
fn make_root(o: &Options, srv: &Arc<Server>) {
    let (name, pw) = match &o.root {
        None => return,
        Some(Err(e)) if srv.settled.load(Relaxed) => return say('W', "ACCESS", &format!("{e}. There are users already, so it makes no difference")),
        Some(_) if srv.settled.load(Relaxed) => return,
        Some(r) => r.as_ref().unwrap_or_else(|e| quit(e.clone())),
    };
    if srv.repl.is_some() {
        quit("KALKIDB_ROOT_USERNAME can't make a user in a replica set: run rs.initiate() from this machine, then create the user");
    }
    dashboard::make_root(srv, name, pw).unwrap_or_else(|e| quit(format!("KALKIDB_ROOT_USERNAME: {}", e.msg)));
    say('I', "ACCESS", &format!("made the first user, {name}"));
}
/// Has the data files compressed, all of them if that is asked for (and stored files too) and else those of time series, and says how large they can grow where that is less than elsewhere.
fn files_in_background(o: &Options, srv: &Arc<Server>) {
    if let Some(on) = &o.files_on {
        srv.db.blobs.spread_over(on, o.files_spare).unwrap_or_else(|e| quit(format!("--filesOn: {e}")));
    }
    if let Some(s) = srv.db.blobs.shown_drives().filter(|s| s.on) {
        say('I', "STORAGE", &format!("stored files are spread over {} drives. {}", s.drives.iter().filter(|d| !d.leaves).count(), crate::doors::files::drives::summary(&s).1));
        if s.share_a_disk() {
            say('W', "STORAGE", "some of the directories of --filesOn are on one disk. If that fails, all of them do");
        }
        let used: Vec<_> = s.drives.iter().filter(|d| !d.leaves).filter_map(|d| crate::doors::files::lend::machine(&d.place)).collect();
        if let Some(m) = used.iter().find(|m| used.iter().filter(|x| x == m).count() > s.spare) {
            say('W', "STORAGE", &format!("{m} lends more of the drives than may fail. While it is away, files can't be read"));
        }
    }
    if o.compress {
        srv.db.blobs.compress();
        let at = srv.clone();
        std::thread::Builder::new().name("compress".into()).stack_size(1 << 20).spawn(move || at.db.log.shrink_loop(None)).unwrap_or_else(|e| bad(o, e));
    } else if o.part != Part::Router {
        let packs = sys::COMPRESSES && !o.plain;
        let spawn = |name: &str, run: fn(&log::Log, Option<log::Which>)| {
            let at = srv.clone();
            let work = move || {
                let series = || at.db.catalog().map(|all| all.colls.values().filter(|c| c.series).map(|c| c.id).collect()).unwrap_or_default();
                run(&at.db.log, packs.then_some(&series));
            };
            _ = std::thread::Builder::new().name(name.into()).stack_size(1 << 20).spawn(work);
        };
        if packs {
            spawn("compress", log::Log::shrink_loop);
        }
        spawn("copies", log::Log::copy_loop);
    }
    if o.part != Part::Router && srv.db.log.narrow() {
        say('I', "STORAGE", &format!("this system gives a program less address space than others, so the data files can grow to {} GB here, not to 512", srv.db.log.most() >> 30));
    }
}
/// Opens the addresses for agents, for HTTP, for files and for the dashboard, which shows where the others are.
fn open_doors(o: &mut Options, srv: &Arc<Server>) {
    let auth = o.auth;
    let listen = |at: &str, what| web_server::listen(at, auth, what);
    let mut others = dashboard::Others { console: Some(Box::new(crate::terminal::shell::console::Consoles::default())), ..Default::default() };
    if let Some(at) = &o.mcp {
        let first = listen(at, "the door for agents").and_then(|l| agents::open(srv, l, o.mcp_proxies.take().unwrap_or_default()));
        others.agents = Some(first.unwrap_or_else(|e| quit(format!("--mcp {at}: {e}"))));
    }
    if let Some(at) = &o.http {
        let first = listen(at, "the door for programs").and_then(|l| http::open(srv, l, o.apps.clone()));
        others.apps = Some((first.unwrap_or_else(|e| quit(format!("--http {at}: {e}"))), o.apps.clone()));
    }
    if let Some(at) = &o.s3 {
        if o.s3_log {
            s3::traffic::log();
        }
        let first = listen(at, "the door for files").and_then(|l| s3::open(srv, l, o.s3_proxies.take().unwrap_or_default(), o.s3_domains.take().unwrap_or_default()));
        others.s3 = Some(first.unwrap_or_else(|e| quit(format!("--s3 {at}: {e}"))));
    }
    if let Some(at) = &o.sftp {
        let first = listen(at, "the door for SFTP").and_then(|l| sftp::open(srv, l, o.sftp_proxies.take().unwrap_or_default()));
        others.sftp = Some(first.unwrap_or_else(|e| quit(format!("--sftp {at}: {e}"))));
    }
    if let Some(at) = &o.metrics {
        let first = listen(at, "the door for Prometheus").and_then(|l| metrics::open(srv, l, o.metrics_proxies.take().unwrap_or_default()));
        others.metrics = Some(first.unwrap_or_else(|e| quit(format!("--metrics {at}: {e}"))));
    }
    files::tend(srv);
    files::tiers::start(srv);
    files::jobs::start(srv);
    files::events::start(srv, o.events_to.take().unwrap_or_default());
    files::copies::start(srv, o.copies_to.take().unwrap_or_default());
    crate::doors::watch_alerts(srv);
    // (a server in a sharded cluster has none unless it is asked for)
    let usual = || {
        let at = o.port.checked_add(1000).map(|p| format!("127.0.0.1:{p}"));
        if at.is_none() && o.part == Part::None {
            say('I', "CONTROL", "no dashboard: there is no port 1000 above this one. --dashboard names an address for it");
        }
        at.filter(|_| o.part == Part::None)
    };
    let Some(at) = o.dashboard.clone().or_else(usual).filter(|a| a != "off") else { return };
    let proxies = o.dashboard_proxies.take().unwrap_or_default();
    match listen(&at, "the dashboard").and_then(|l| dashboard::open(srv, l, others, proxies)) {
        Err(e) if o.dashboard.is_some() => quit(format!("--dashboard {at}: {e}")),
        Err(e) => say('I', "CONTROL", &format!("no dashboard: {at}: {e}. --dashboard names another address")),
        Ok(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_change_log_knows_what_to_do_with_every_command() {
        for c in table::all().iter().chain([replication::COMMANDS, backups::COMMANDS, analyze::COMMANDS, cluster::COMMANDS, shard::COMMANDS, router::COMMANDS, doors::COMMANDS].into_iter().flatten()) {
            assert!(history::is_settled(c.name), "{} has to stand in ALWAYS or in NEVER, in commands/history.rs", c.name);
        }
    }
}
